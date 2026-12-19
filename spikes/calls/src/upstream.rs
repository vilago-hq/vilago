//! The caller's Opus, decoded — the half that makes a call *hear* you.
//!
//! [ADR 0007](../../../docs/adr/0007-calls.md) §1, after leg B moved off
//! WebRTC. The vendor's WebSocket transport wants **PCM16 at 24 kHz**, and the
//! caller sends **Opus at 48 kHz** in RTP. So the bridge stops being a packet
//! copy and becomes a pipeline:
//!
//! ```text
//! RTP payload → opus decode → 48 kHz f32 → resample → 24 kHz → i16 LE → base64
//! ```
//!
//! **Decoded to mono deliberately.** libopus will downmix a stereo stream, and
//! the vendor wants one channel: doing it in the decoder avoids a second mixing
//! step whose only job would be to undo the first.
//!
//! The resampler is `rubato`, pinned to the version `vilago-voice` already uses
//! for whisper — the same crate, the same parameters, a different rate pair.
//! Sharing it is the point: a second resampler in one binary is two things to
//! be wrong about how audio is filtered.

use anyhow::{Context as _, Result};

/// What the vendor's WebSocket transport wants.
pub const VENDOR_HZ: u32 = 24_000;
/// What Opus in WebRTC always is.
pub const OPUS_HZ: u32 = 48_000;

/// One call's worth of decoding state.
///
/// Held across packets because an Opus decoder is **stateful** — it carries the
/// previous frame for prediction and packet-loss concealment, so decoding each
/// packet with a fresh decoder produces audio that is subtly and permanently
/// wrong rather than obviously broken. The resampler is stateful for the same
/// reason: its filter has history, and rebuilding it per chunk puts a seam at
/// every boundary.
///
/// **It resamples as it goes, and writes as it goes.** Doing either at the end
/// loses everything when a call does not end cleanly — MEASURED 2026-09-18: the
/// first version wrote the wav when the caller's track closed, the process
/// exited on `CallEnded` first, and sixty seconds of correctly decoded audio
/// went with it. Same shape as *a fact attached to a turn is lost when that
/// turn does not happen*.
pub struct Caller {
    decoder: ropus::Decoder,
    resampler: rubato::SincFixedIn<f32>,
    /// Decoded 48 kHz mono that has not filled a resampler chunk yet.
    pending48: Vec<f32>,
    /// Everything resampled so far, at the rate the vendor wants.
    pcm24: Vec<i16>,
    packets: u64,
    lost: u64,
    /// The previous packet's RTP timestamp, to measure the gap to this one.
    last_ts: Option<u32>,
    /// Where the sender's clock says we should be, in 48 kHz samples.
    expected48: u64,
    /// Where we actually are: samples handed to the resampler so far.
    produced48: u64,
    /// Silence inserted to close those gaps, in 48 kHz samples.
    filled48: u64,
    /// How many separate gaps that took.
    gaps: u64,
}

/// One resampler chunk: 20 ms at 48 kHz, which is exactly one Opus frame.
const CHUNK: usize = 960;

impl Caller {
    pub fn new() -> Result<Self> {
        use rubato::{SincInterpolationParameters, SincInterpolationType, WindowFunction};
        let params = SincInterpolationParameters {
            sinc_len: 256,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 256,
            window: WindowFunction::BlackmanHarris2,
        };
        Ok(Self {
            decoder: ropus::Decoder::new(OPUS_HZ, ropus::Channels::Mono)
                .map_err(|e| anyhow::anyhow!("{e:?}"))
                .context("creating the opus decoder")?,
            resampler: rubato::SincFixedIn::<f32>::new(
                VENDOR_HZ as f64 / OPUS_HZ as f64,
                2.0,
                params,
                CHUNK,
                1,
            )
            .context("building the resampler")?,
            pending48: Vec::new(),
            pcm24: Vec::new(),
            packets: 0,
            lost: 0,
            last_ts: None,
            expected48: 0,
            produced48: 0,
            filled48: 0,
            gaps: 0,
        })
    }

    /// Decode one RTP packet and resample whatever full chunks it completes.
    ///
    /// **`ts` is the packet's RTP timestamp and it is not decoration.** Opus in
    /// WebRTC uses DTX: while the caller is silent the phone stops sending
    /// packets altogether, and a lost packet looks the same. Appending each
    /// payload onto the previous one therefore DELETES every silence from the
    /// stream, so what reaches the vendor is shorter than the call and has
    /// words spoken seconds apart glued together with no pause between them.
    ///
    /// MEASURED 2026-09-18: with the gaps deleted, the vendor's server VAD --
    /// which ends a turn after `silence_duration_ms` of quiet -- never saw any
    /// quiet, and transcription of the caller degraded from correct
    /// (`"Tell me a story."`) to nonsense (`"\u{e42}\u{e1f}\u{e01}..."`)
    /// within a minute, while every counter here read healthy.
    ///
    /// So the sender's clock decides where audio goes. The gap between this
    /// packet's timestamp and the last one is filled with silence before this
    /// packet is decoded into place.
    ///
    /// A payload that will not decode is counted and skipped rather than
    /// failing the call: one bad packet in a stream is a thing to survive, and
    /// the count is what says whether it was one packet or all of them.
    pub fn push(&mut self, payload: &[u8], ts: u32) {
        // Where the sender says this packet belongs.
        match self.last_ts {
            None => self.expected48 = self.produced48,
            Some(prev) => {
                // Signed, so a reordered packet moves us backwards rather than
                // forwards by four billion samples.
                let delta = ts.wrapping_sub(prev) as i32;
                if delta > 0 {
                    self.expected48 += delta as u64;
                }
            }
        }
        self.last_ts = Some(ts);

        if self.expected48 > self.produced48 {
            // Capped: a clock that jumps by an hour is a bug somewhere else,
            // and filling it would hand the vendor an hour of silence.
            const MAX_FILL: u64 = OPUS_HZ as u64 * 3;
            let missing = (self.expected48 - self.produced48).min(MAX_FILL);
            self.pending48
                .extend(std::iter::repeat_n(0f32, missing as usize));
            self.produced48 += missing;
            self.filled48 += missing;
            self.gaps += 1;
            // Whatever we could not fill is a gap we have chosen to close, so
            // stop carrying it forward as a permanent deficit.
            self.produced48 = self.produced48.max(self.expected48);
        }

        let mut out = vec![0f32; 5760]; // 120 ms, the largest Opus frame
        match self
            .decoder
            .decode_float(payload, &mut out, ropus::DecodeMode::Normal)
        {
            Ok(n) => {
                self.packets += 1;
                self.pending48.extend_from_slice(&out[..n]);
                self.produced48 += n as u64;
            }
            Err(_) => {
                self.lost += 1;
                return;
            }
        }
        use rubato::Resampler;
        while self.pending48.len() >= CHUNK {
            let chunk: Vec<f32> = self.pending48.drain(..CHUNK).collect();
            match self.resampler.process(&[chunk], None) {
                Ok(out) => {
                    if let Some(ch) = out.into_iter().next() {
                        self.pcm24.extend(ch.iter().map(to_i16));
                    }
                }
                Err(_) => self.lost += 1,
            }
        }
    }

    /// `(decoded, undecodable, gaps filled, seconds of silence inserted)`
    pub fn stats(&self) -> (u64, u64, u64, f32) {
        (
            self.packets,
            self.lost,
            self.gaps,
            self.filled48 as f32 / OPUS_HZ as f32,
        )
    }

    /// Take everything resampled so far, leaving the buffer empty.
    ///
    /// Used by the live path, which ships audio onward per packet rather than
    /// accumulating a recording.
    pub fn drain24(&mut self) -> Vec<i16> {
        std::mem::take(&mut self.pcm24)
    }
}

/// f32 in [-1, 1] to signed 16-bit, clamped.
///
/// Clamped rather than wrapped: an Opus decoder can produce a sample slightly
/// outside the range, and wrapping turns a quiet overshoot into a loud click.
fn to_i16(s: &f32) -> i16 {
    (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
}

/// Write PCM16 mono as a WAV, so a person can listen to it.
///
/// **The instrument.** Every other check on an audio pipeline is a number that
/// looks plausible whether or not the audio is right; a file you can play is
/// the one that cannot be fooled. It found the decode direction correct, and it
/// is what should have been reached for on the encode side before three rounds
/// of changing the pacing blind.
pub fn write_wav(path: &std::path::Path, pcm: &[i16], hz: u32) -> Result<()> {
    let data_len = (pcm.len() * 2) as u32;
    let mut w: Vec<u8> = Vec::with_capacity(44 + data_len as usize);
    w.extend(b"RIFF");
    w.extend((36 + data_len).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(hz.to_le_bytes());
    w.extend((hz * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(data_len.to_le_bytes());
    for s in pcm {
        w.extend(s.to_le_bytes());
    }
    std::fs::write(path, w).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}
