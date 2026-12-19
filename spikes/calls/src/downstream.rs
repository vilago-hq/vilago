//! The agent's voice, encoded — the half that makes the caller *hear* it.
//!
//! The mirror of [`crate::upstream`]. The vendor's WebSocket sends **PCM16 at
//! 24 kHz**; Delta Chat's peer connection wants **Opus at 48 kHz** in 20 ms
//! frames. So:
//!
//! ```text
//! base64 PCM16 24 kHz → f32 → resample → 48 kHz → opus encode → 20 ms frames
//! ```
//!
//! **Frames come out whole or not at all.** Opus encodes a fixed frame size, so
//! partial audio is held until it completes one: 960 samples at 48 kHz, which
//! is the 20 ms every WebRTC stack expects. Emitting a short frame would be a
//! click.

use anyhow::{Context as _, Result};

/// 20 ms at 48 kHz — one Opus frame, and one RTP packet.
const FRAME_48: usize = 960;
/// 20 ms at 24 kHz — one resampler chunk in.
const CHUNK_24: usize = 480;

pub struct Agent {
    encoder: ropus::Encoder,
    resampler: rubato::SincFixedIn<f32>,
    /// Vendor audio at 24 kHz that has not filled a resampler chunk.
    pending24: Vec<f32>,
    /// Resampled 48 kHz that has not filled an Opus frame.
    pending48: Vec<f32>,
    frames: u64,
    /// Everything at 48 kHz, kept only so it can be written out and listened
    /// to: the encoder's input is the last thing in this path that has never
    /// been checked by ear.
    tapped: Vec<i16>,
}

impl Agent {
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
            // VOIP rather than AUDIO: this is speech over a phone call, and the
            // mode changes how the encoder spends bits.
            encoder: ropus::Encoder::builder(
                crate::upstream::OPUS_HZ,
                ropus::Channels::Mono,
                ropus::Application::Voip,
            )
            .build()
            .map_err(|e| anyhow::anyhow!("{e:?}"))
            .context("building the opus encoder")?,
            resampler: rubato::SincFixedIn::<f32>::new(
                crate::upstream::OPUS_HZ as f64 / crate::upstream::VENDOR_HZ as f64,
                2.0,
                params,
                CHUNK_24,
                1,
            )
            .context("building the resampler")?,
            pending24: Vec::new(),
            pending48: Vec::new(),
            frames: 0,
            tapped: Vec::new(),
        })
    }

    /// Feed one chunk of vendor PCM; get back whole Opus frames.
    pub fn push(&mut self, pcm24: &[i16]) -> Vec<Vec<u8>> {
        self.pending24
            .extend(pcm24.iter().map(|s| *s as f32 / i16::MAX as f32));

        use rubato::Resampler;
        while self.pending24.len() >= CHUNK_24 {
            let chunk: Vec<f32> = self.pending24.drain(..CHUNK_24).collect();
            if let Ok(out) = self.resampler.process(&[chunk], None) {
                if let Some(ch) = out.into_iter().next() {
                    self.pending48.extend(ch);
                }
            }
        }

        let mut frames = vec![];
        while self.pending48.len() >= FRAME_48 {
            let frame: Vec<i16> = self
                .pending48
                .drain(..FRAME_48)
                .map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                .collect();
            self.tapped.extend_from_slice(&frame);
            let mut out = vec![0u8; 1275]; // the largest an Opus packet can be
            match self.encoder.encode(&frame, &mut out) {
                Ok(n) if n > 0 => {
                    out.truncate(n);
                    frames.push(out);
                    self.frames += 1;
                }
                _ => {}
            }
        }
        frames
    }

    pub fn tapped(&self) -> &[i16] {
        &self.tapped
    }
}
