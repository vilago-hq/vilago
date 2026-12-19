//! **A voice message, as the words it contains.**
//!
//! A person sends a voice note; the harness turns it into text before the turn,
//! and the agent answers the words. It never sees the audio — which is the
//! point. An agent told "there is a voice message here" can do nothing with it;
//! an agent told what was said can answer.
//!
//! ## No ffmpeg, and the format is why that is possible
//!
//! n-way shells out to ffmpeg for this. MEASURED 2026-09-18, on a real voice
//! note from Delta Chat into a live room:
//!
//! ```text
//! voice-messsage_2026-09-18_17-22-20.m4a    12,557 bytes
//! ftyp mp42 / isom mp42                     ISO Media, MP4 v2
//! mp4a                                      AAC, 44,100 Hz
//! ```
//!
//! AAC in MP4, not Opus — which matters, because Opus is the one container
//! symphonia does not decode in pure Rust. So `isomp4` + `aac` cover what
//! arrives here, and the whole path is Rust: no process to spawn, no sandbox
//! grant, no version skew with a binary on the host.
//!
//! **That is a claim about one client's recording, not about the format.** The
//! sender's app chooses; dc-core only requires an audio part with a
//! `Chat-Voice-Message` header. A note that arrives as something else is
//! refused by name rather than silently producing nothing — see [`Heard`].

use anyhow::{Context, Result};
use std::path::Path;

/// What whisper wants: 16 kHz, mono, f32.
pub const WANTED_HZ: u32 = 16_000;

/// **What marks a transcript as one.**
///
/// A transcript is not a quotation. It came through a model that mishears
/// names, drops the end of a sentence somebody trailed off, and punctuates by
/// guess -- and everything downstream reads it as though it were typed. The
/// mark is for both readers: a person checking the harness heard them right,
/// and an agent deciding how literally to take a word.
///
/// One character, in front, so it survives every renderer here without any of
/// them knowing about it.
pub const SPOKEN: &str = "🎤";

/// A transcript, labelled with who spoke it.
///
/// **The name is in the text, not only in the event's actor.** A transcript is
/// echoed back into the chat as its own message, and there it arrives from an
/// agent's account -- so without the name the room sees an agent apparently
/// saying the words somebody else spoke. It also reaches an agent as part of
/// the message rather than as metadata, which is the half a model actually
/// reads.
///
/// First name alone, because that is what the room calls people and a
/// transcript is a spoken thing.
pub fn as_spoken_by(who: &str, words: &str) -> String {
    let first = who.split_whitespace().next().unwrap_or(who).trim();
    if first.is_empty() {
        return format!("{SPOKEN} {words}");
    }
    format!("{SPOKEN} {first} said — {words}")
}

/// A decoded voice message, ready for a model.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    /// Mono f32 samples at [`WANTED_HZ`].
    pub samples: Vec<f32>,
    /// How long it is, in seconds. From the sample count, not from the
    /// container's own header — a phone's `mvhd` is not always sane and the
    /// samples are the thing that was actually decoded.
    pub seconds: f32,
}

/// Decode a voice message to what a model can read.
///
/// **Refuses by name rather than returning nothing.** A format we cannot
/// decode is an operator fact — somebody's phone records Opus — and the room
/// needs to be told that rather than told the note was silent. n-way's
/// transcriber was wired in, unit-tested, and never fired on a real voice note;
/// the agent said "there isn't one available to me" while the harness held a
/// working transcriber. Silence is the failure mode to design against.
pub fn decode(path: &Path) -> Result<Heard> {
    heard_of(to_mono_f32(path)?)
}

/// **A recording held in memory, decoded without touching the disk**
/// (#1023): a Pebble ring's audio is kept only as long as its words take
/// to hear, and never stored. `ext` is the container's hint, as a file's
/// extension is.
pub fn decode_bytes(bytes: Vec<u8>, ext: Option<&str>) -> Result<Heard> {
    decode_bytes_within(bytes, ext, MAX_SECS)
}

/// [`decode_bytes`], refusing anything past `max_secs`.
pub fn decode_bytes_within(bytes: Vec<u8>, ext: Option<&str>, max_secs: u32) -> Result<Heard> {
    use symphonia::core::io::MediaSourceStream;
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    heard_of(mono_from(mss, ext, "the recording", max_secs)?)
}

/// **The longest recording decoded** (#1023, the final review's I2): ten
/// minutes, past what a ring or a voice note holds. A file of tiny frames
/// could otherwise decode to gigabytes of samples.
pub const MAX_SECS: u32 = 600;

/// **Refused as too long**, by name, so a caller can say so.
#[derive(Debug)]
pub struct TooLong;

impl std::fmt::Display for TooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the recording is longer than {} minutes", MAX_SECS / 60)
    }
}

impl std::error::Error for TooLong {}

/// Whether `samples` at `hz` is past `max_secs` -- or `hz` is not a rate a
/// recording has.
fn too_long(samples: usize, hz: u32, max_secs: u32) -> bool {
    // **48 kHz at most** (deploy's security review of #1108, M2): a phone
    // records 44.1 or 48; a crafted rate multiplies what ten minutes holds.
    hz == 0 || hz > 48_000 || samples as u64 > u64::from(hz) * u64::from(max_secs)
}

fn heard_of(pcm: Pcm) -> Result<Heard> {
    let samples = resample(&pcm.samples, pcm.hz, WANTED_HZ)?;
    let seconds = samples.len() as f32 / WANTED_HZ as f32;
    Ok(Heard { samples, seconds })
}

/// Everything decoded, mixed to mono, at whatever rate it was recorded.
struct Pcm {
    samples: Vec<f32>,
    hz: u32,
}

fn to_mono_f32(path: &Path) -> Result<Pcm> {
    use symphonia::core::io::MediaSourceStream;

    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    mono_from(
        mss,
        path.extension().and_then(|e| e.to_str()),
        &path.display().to_string(),
        MAX_SECS,
    )
}

/// Everything in `mss` decoded and mixed to mono; `what` names it in an
/// error.
fn mono_from(
    mss: symphonia::core::io::MediaSourceStream,
    ext: Option<&str>,
    what: &str,
    max_secs: u32,
) -> Result<Pcm> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::meta::MetadataOptions;

    let mut hint = Hint::new();
    if let Some(ext) = ext {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .with_context(|| {
            format!(
                "{what} is not an audio format this harness can read. Delta Chat voice notes \
                 arrive as AAC in MP4; this is something else."
            )
        })?;
    let track = format
        .default_track(symphonia::core::formats::TrackType::Audio)
        .context("the recording has no audio track")?
        .clone();
    let params = track
        .codec_params
        .clone()
        .and_then(|p| p.audio().cloned())
        .context("the recording does not describe its audio")?;
    let hz = params
        .sample_rate
        .context("the recording does not say what rate it was made at")?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .context("no decoder for this recording")?;

    let mut samples: Vec<f32> = Vec::new();
    let mut frame: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            // The end, in the shape symphonia reports it.
            Ok(None) => break,
            Err(symphonia::core::errors::Error::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break
            }
            Err(e) => return Err(e).context("reading the recording"),
        };
        if packet.track_id != track.id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            // **A bad packet is skipped, not fatal.** A voice note that lost
            // one frame in transit is still worth transcribing, and refusing
            // the whole thing would turn a slightly damaged message into no
            // message at all.
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(e).context("decoding the recording"),
        };
        let channels = decoded.spec().channels().count().max(1);
        frame.clear();
        decoded.copy_to_vec_interleaved(&mut frame);
        // **Mixed down, not first-channel-only.** A phone records mono and a
        // desktop may not; taking one channel of a stereo recording halves a
        // voice that was panned and loses one that was not centred.
        for f in frame.chunks(channels) {
            samples.push(f.iter().sum::<f32>() / channels as f32);
        }
        if too_long(samples.len(), hz, max_secs) {
            return Err(TooLong.into());
        }
    }
    if samples.is_empty() {
        anyhow::bail!("{what} decoded to no audio at all");
    }
    Ok(Pcm { samples, hz })
}

/// To 16 kHz, which is the only rate whisper is trained on.
fn resample(input: &[f32], from: u32, to: u32) -> Result<Vec<f32>> {
    if from == to {
        return Ok(input.to_vec());
    }
    use rubato::{
        Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
    };
    let params = SincInterpolationParameters {
        sinc_len: 256,
        f_cutoff: 0.95,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 256,
        window: WindowFunction::BlackmanHarris2,
    };
    // **In fixed chunks** (deploy's security review of #1108, M2): the
    // whole recording as one chunk made the resampler copy all of it, and a
    // second buffer as long beside it.
    const CHUNK: usize = 4096;
    let ratio = to as f64 / from as f64;
    let mut r =
        SincFixedIn::<f32>::new(ratio, 2.0, params, CHUNK, 1).context("building the resampler")?;
    let delay = r.output_delay();
    let want = (input.len() as f64 * ratio).round() as usize;
    let mut out = Vec::with_capacity(want + delay + CHUNK);
    let (chunks, tail) = input.as_chunks::<CHUNK>();
    for c in chunks {
        out.extend_from_slice(&r.process(&[&c[..]], None).context("resampling to 16 kHz")?[0]);
    }
    if !tail.is_empty() {
        out.extend_from_slice(
            &r.process_partial(Some(&[tail]), None)
                .context("resampling to 16 kHz")?[0],
        );
    }
    // The resampler holds back `delay` frames; flush them, then drop as many
    // from the front, so the words start where they did.
    while out.len() < want + delay {
        let more = r
            .process_partial::<&[f32]>(None, None)
            .context("resampling to 16 kHz")?;
        if more[0].is_empty() {
            break;
        }
        out.extend_from_slice(&more[0]);
    }
    out.drain(..delay.min(out.len()));
    out.truncate(want);
    Ok(out)
}

#[cfg(test)]
mod hearing_a_real_voice_note {
    use super::*;

    /// **A real voice note from the live room, or nothing.**
    ///
    /// Set `VILAGO_VOICE_FIXTURE` to a `.m4a` Delta Chat actually produced.
    /// A synthetic fixture would prove the decoder decodes what we encoded,
    /// which is the tautology this whole module exists to avoid: n-way's
    /// transcriber was wired in, unit-tested, and never fired on a real note.
    fn fixture() -> Option<std::path::PathBuf> {
        std::env::var("VILAGO_VOICE_FIXTURE").ok().map(Into::into)
    }

    #[test]
    #[ignore = "live: needs VILAGO_VOICE_FIXTURE, a real .m4a voice note"]
    fn a_delta_chat_voice_note_decodes_to_16khz_mono() {
        let p = fixture().expect(
            "this live test was run without VILAGO_VOICE_FIXTURE: set it to a real .m4a voice note",
        );
        let heard = decode(&p).expect("a voice note must decode");
        assert!(!heard.samples.is_empty(), "decoded to nothing");
        assert!(
            heard.seconds > 0.2,
            "suspiciously short: {}s from {} samples",
            heard.seconds,
            heard.samples.len()
        );
        // **Loudness, not just length.** A decoder that produces the right
        // NUMBER of zeroes looks identical to one that works, and whisper on
        // silence returns plausible-sounding nothing.
        let peak = heard.samples.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.01, "decoded to near-silence: peak {peak}");
        eprintln!(
            "MEASURED: {} samples, {:.2}s at {}Hz, peak {:.3}",
            heard.samples.len(),
            heard.seconds,
            WANTED_HZ,
            peak
        );
    }

    /// A file that is not audio is refused BY NAME. Silence is the failure
    /// mode this whole module is designed against.
    #[test]
    fn something_that_is_not_audio_says_so() {
        let p = vilago_core::test_support::scratch_root().join("vilago-not-audio.m4a");
        std::fs::write(&p, b"this is not an mp4").unwrap();
        let e = decode(&p).unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("not an audio format"), "{m}");
        let _ = std::fs::remove_file(&p);
    }

    /// **No recording longer than the cap is decoded** (#1023, the final
    /// review's I2): a hostile file of tiny frames could otherwise decode to
    /// gigabytes.
    #[test]
    fn the_cap_is_counted_in_seconds_of_samples() {
        assert!(!too_long(16_000 * 600, 16_000, 600));
        assert!(too_long(16_000 * 600 + 1, 16_000, 600));
        assert!(too_long(1, 0, 600), "a rate of nothing");
        assert!(too_long(1, 400_000, 600), "a rate no recording has");
        // **Nothing above 48 kHz** (deploy's security review of #1108, M2):
        // a crafted rate multiplies what ten minutes holds.
        assert!(too_long(1, 96_000, 600), "96 kHz");
        assert!(!too_long(48_000 * 600, 48_000, 600));
    }

    /// **Resampled in chunks, to the same samples** (M2): no whole copy of
    /// a long recording is made to resample it.
    #[test]
    fn a_long_recording_is_resampled_in_chunks() {
        let hz = 48_000;
        let input: Vec<f32> = (0..hz * 7 + 123)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / hz as f32).sin() * 0.5)
            .collect();
        let out = resample(&input, hz as u32, WANTED_HZ).unwrap();
        let want = (input.len() as u64 * u64::from(WANTED_HZ) / hz as u64) as usize;
        assert!(
            out.len().abs_diff(want) <= 2,
            "{} against {want}",
            out.len()
        );
        let peak = out[out.len() / 4..out.len() * 3 / 4]
            .iter()
            .fold(0f32, |m, x| m.max(x.abs()));
        assert!(
            (0.4..0.6).contains(&peak),
            "the tone came through at {peak}"
        );
    }

    /// **A real voice note past a tiny cap is refused as too long.**
    #[test]
    #[ignore = "live: needs VILAGO_VOICE_FIXTURE, a real .m4a voice note"]
    fn a_real_note_past_the_cap_is_refused() {
        let p = fixture().expect(
            "this live test was run without VILAGO_VOICE_FIXTURE: set it to a real .m4a voice note",
        );
        let e = decode_bytes_within(std::fs::read(&p).unwrap(), Some("m4a"), 0).unwrap_err();
        assert!(e.downcast_ref::<TooLong>().is_some(), "{e:#}");
    }

    /// **Bytes are refused as a file is** (#1023): a ring's recording is
    /// decoded in memory, never written, and something that is not audio
    /// still says so by name.
    #[test]
    fn bytes_that_are_not_audio_say_so() {
        let e = decode_bytes(b"this is not an mp4".to_vec(), Some("m4a")).unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("not an audio format"), "{m}");
    }

    /// **A real voice note decodes the same from its bytes as from its
    /// file** (#1023).
    #[test]
    #[ignore = "live: needs VILAGO_VOICE_FIXTURE, a real .m4a voice note"]
    fn bytes_decode_as_the_file_does() {
        let p = fixture().expect(
            "this live test was run without VILAGO_VOICE_FIXTURE: set it to a real .m4a voice note",
        );
        let from_file = decode(&p).unwrap();
        let from_bytes = decode_bytes(std::fs::read(&p).unwrap(), Some("m4a")).unwrap();
        assert_eq!(from_file, from_bytes);
    }
}

/// **The model, and where it comes from.**
///
/// `base` for the size: `tiny` mishears names, and a name is exactly what
/// matters when somebody says "tell j1 to...". `small` is 488 MB for an
/// accuracy nobody in a chat will notice. 148 MB is a real cost and it is paid
/// once.
///
/// **Multilingual, not `base.en`.** The English-only weights were here first
/// and the `.en` is literal: given Spanish they do not fail, they produce
/// confident English-sounding nonsense. That is the worst shape a defect can
/// take here -- a transcript is read by every agent as though somebody typed
/// it, and there is nothing in the output that says it is wrong.
///
/// The multilingual model is the same architecture at the same size and covers
/// 99 languages. It is a little worse on English than `.en` is, which is the
/// trade: slightly less accurate on one language, against not being silently
/// wrong on the other 98. MEASURED 2026-09-18 on the same live note either way
/// -- see `actually_hearing_it`.
pub const MODEL: &str = "ggml-base.bin";

/// Where whisper.cpp's own models are published. The GGML format is
/// whisper.cpp's, so this is upstream's file for upstream's loader rather than
/// a conversion anybody here has to keep working.
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin";

/// Refuse anything implausibly small. A captive portal, a 404 page or a
/// truncated body would otherwise be written to disk as a model file, and the
/// failure would surface later as a corrupt load rather than a failed fetch.
const SMALLEST_PLAUSIBLE_MODEL: u64 = 50 << 20;

/// A loaded whisper, ready to listen.
pub struct Ears {
    ctx: whisper_rs::WhisperContext,
}

impl Ears {
    /// Load the model, **fetching it on first use**.
    ///
    /// Cached under the harness's own directory, which is mode 700 and already
    /// holds the account databases -- so a 148 MB download happens once per
    /// install rather than once per turn.
    ///
    /// **Downloaded rather than vendored** because 148 MB does not belong in a
    /// git repository, and rather than required-in-advance because an operator
    /// who has never been sent a voice note should not pay for one. The cost is
    /// that the FIRST voice note in an install waits for it, and that is said
    /// out loud rather than looking like a slow turn.
    pub fn ready(home: &Path) -> Result<Self> {
        let path = home.join("models").join(MODEL);
        if !path.exists() {
            fetch_model(&path)?;
        }
        let ctx = whisper_rs::WhisperContext::new_with_params(
            path.to_str().context("the model path is not valid UTF-8")?,
            whisper_rs::WhisperContextParameters::default(),
        )
        .with_context(|| format!("loading {}", path.display()))?;
        Ok(Self { ctx })
    }

    /// The words in a voice message.
    ///
    /// **Empty is a real answer.** A note that is two seconds of room noise
    /// transcribes to nothing, and the caller must say "a voice message I could
    /// not make out" rather than putting an empty string in front of an agent
    /// as though somebody had said it.
    pub fn hear(&self, heard: &Heard) -> Result<String> {
        use whisper_rs::{FullParams, SamplingStrategy};
        let mut state = self
            .ctx
            .create_state()
            .context("starting a transcription")?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        // Nothing here wants whisper's own chatter on stdout: the harness's log
        // is a record a person reads.
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        // A voice note is one person talking. Timestamps and token-level detail
        // are for subtitles, and every one of them is text an agent would have
        // to ignore.
        params.set_token_timestamps(false);
        state.full(params, &heard.samples).context("transcribing")?;
        let mut out = String::new();
        for i in 0..state.full_n_segments() {
            if let Some(seg) = state.get_segment(i) {
                if let Ok(t) = seg.to_str() {
                    out.push_str(t);
                }
            }
        }
        Ok(out.trim().to_string())
    }
}

/// Fetch the model once, **atomically**.
///
/// Written to a temporary name and renamed, so a download interrupted halfway
/// leaves no file rather than a corrupt one that every later load would trip
/// over. The same reason `write_file` and the definition edits do it.
fn fetch_model(path: &Path) -> Result<()> {
    let dir = path.parent().context("the model has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
    println!("vilago: fetching {MODEL} — about 148 MB, once for this install");
    let resp = reqwest::blocking::Client::builder()
        // A big file on a slow link is ordinary; a stalled one is not.
        .timeout(std::time::Duration::from_secs(900))
        .build()
        .context("building the HTTP client")?
        .get(MODEL_URL)
        .send()
        .with_context(|| format!("fetching {MODEL_URL}"))?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("{MODEL_URL} returned {status}");
    }
    let bytes = resp.bytes().context("reading the model")?;
    if (bytes.len() as u64) < SMALLEST_PLAUSIBLE_MODEL {
        anyhow::bail!(
            "{MODEL_URL} returned {} bytes, which is too small to be the model — \
             a captive portal or an error page, not {MODEL}",
            bytes.len()
        );
    }
    // Through `atomic` (#356): a synced temporary renamed into place, removed
    // on failure -- a truncated file beside the model is exactly what
    // `SMALLEST_PLAUSIBLE_MODEL` above exists to refuse.
    vilago_core::atomic::replace(path, &bytes, None)
        .with_context(|| format!("installing {}", path.display()))?;
    println!("vilago: {MODEL} is here ({} MB)", bytes.len() >> 20);
    Ok(())
}

/// **The whole path, on a real voice note.**
///
/// Gated on `VILAGO_VOICE_MODEL_HOME` because the first run downloads 148 MB.
/// It is the acceptance test and not a unit test on purpose: n-way's
/// transcriber was wired in, unit-tested, and never fired on a real voice note
/// -- the agent told its owner "there isn't one available to me" while the
/// harness held a working transcriber. A decoder tested only against audio we
/// synthesised proves we can read what we wrote.
#[cfg(test)]
mod actually_hearing_it {
    use super::*;

    #[test]
    #[ignore = "live: needs VILAGO_VOICE_MODEL_HOME and VILAGO_VOICE_FIXTURE (fetches ~148 MB)"]
    fn a_real_voice_note_becomes_the_words_in_it() {
        let (Ok(home), Ok(fixture)) = (
            std::env::var("VILAGO_VOICE_MODEL_HOME"),
            std::env::var("VILAGO_VOICE_FIXTURE"),
        ) else {
            panic!(
                "this live test was run without VILAGO_VOICE_MODEL_HOME and VILAGO_VOICE_FIXTURE: \
                 set both (the first run fetches ~148 MB)"
            );
        };
        let heard = decode(std::path::Path::new(&fixture)).expect("decode");
        let ears = Ears::ready(std::path::Path::new(&home)).expect("load the model");
        let words = ears.hear(&heard).expect("transcribe");
        eprintln!("MEASURED: {:.2}s -> {words:?}", heard.seconds);
        assert!(
            !words.is_empty(),
            "a real voice note transcribed to nothing at all"
        );
    }
}

#[cfg(test)]
mod labelling_a_transcript {
    use super::*;

    /// The room calls people by their first name, and a transcript is a spoken
    /// thing.
    #[test]
    fn it_names_who_spoke() {
        assert_eq!(
            as_spoken_by("Yuki Tanaka", "tell me a joke"),
            "🎤 Yuki said — tell me a joke"
        );
        assert_eq!(as_spoken_by("Yuki", "hi"), "🎤 Yuki said — hi");
    }

    /// **Somebody nobody has introduced still gets a transcript.** The words
    /// are the point; the naming is the part that can fail. An address is left
    /// whole rather than cut at the first space, because half an address
    /// identifies nobody.
    #[test]
    fn an_unknown_speaker_is_still_heard() {
        assert_eq!(
            as_spoken_by("nobody@elsewhere.example", "hello"),
            "🎤 nobody@elsewhere.example said — hello"
        );
        assert_eq!(as_spoken_by("", "hello"), "🎤 hello");
        assert_eq!(as_spoken_by("   ", "hello"), "🎤 hello");
    }
}

/// **Which weights, and why not the English ones.**
#[cfg(test)]
mod the_model_we_chose {
    use super::*;

    /// **`.en` weights fail silently.** Given Spanish they do not refuse, they
    /// produce confident English-sounding nonsense -- and a transcript is read
    /// by every agent as though somebody typed it, with nothing in the output
    /// saying it is wrong. That is the worst shape a defect takes here, which
    /// is why this is pinned rather than left to whoever next tunes the size.
    ///
    /// MEASURED 2026-09-18 on the same live note both ways: `base.en` and
    /// `base` both returned "This is a voice note." So the English accuracy
    /// this trades away did not show up on the one real sample we have.
    #[test]
    fn the_weights_are_multilingual() {
        assert!(
            !MODEL.contains(".en"),
            "{MODEL} is English-only; a note in any other language would come \
             back as confident nonsense"
        );
        assert!(
            MODEL_URL.ends_with(MODEL),
            "the URL and the file must agree"
        );
    }

    /// `base`, not `tiny`: a name is exactly what matters when somebody says
    /// "tell j1 to...", and `tiny` is where names go wrong.
    #[test]
    fn it_is_the_size_that_gets_names_right() {
        assert!(MODEL.contains("base"), "{MODEL}");
    }
}
