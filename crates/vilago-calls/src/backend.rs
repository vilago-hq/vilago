//! **The call-backend seam** (#2216 PR 2): where the agent's voice comes from.
//!
//! A call has two halves. **Above the seam**, shared by every backend: the
//! phone leg, greeting gating (`when_heard`), goodbye and playout, tool
//! dispatch, the opening context, the cost lines and the #905 rule that a
//! call's words are never logged. **Below it**, one backend: OpenAI's realtime
//! API today (`peer::openai_realtime`), GPT-Live, Gemini Live later
//! (#2220). Each is a different protocol -- endpoints, session shape, event
//! names, how a tool's result goes back -- and the harness speaks to all of
//! them in the words here:
//!
//! - a backend reports what it [`Heard`]: whole lines or timed fragments, a
//!   tool call, a reply finished, what it spent, that it closed;
//! - the harness answers with what to [`Say`]: the opening, "speak now", a
//!   tool's result, the camera;
//! - each backend declares its [`Capabilities`]: which video it takes, and how
//!   media moves.
//!
//! **Nothing here assumes WebRTC pass-through.** It is how OpenAI's backends
//! take audio ([`Media::OpusPassThrough`]); one that wants PCM over a socket
//! adds its own [`Media`], and a decode stage on base with it.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Instant;

use webrtc::track::track_local::track_local_static_sample::TrackLocalStaticSample;

/// A future a backend or the harness hands across the seam.
pub(crate) type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Which side of the call said it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Who {
    Caller,
    Agent,
}

/// **What a backend reports, in the words every backend shares.**
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Heard {
    /// **A whole line**: the realtime path's, from the
    /// `…input_audio_transcription.completed` and
    /// `…output_audio_transcript.done` events it already gets. `item` is the
    /// backend's own id for it, where it has one. Everything above the seam
    /// reads lines only.
    Utterance {
        who: Who,
        text: String,
        #[allow(dead_code, reason = "kept for the record's order in PR 3")]
        item: Option<String>,
    },
    /// **A piece of a line, on its stream's clock** (GPT-Live): no item id
    /// and no "done". `Grouper` makes [`Heard::Utterance`]s of these,
    /// with a per-stream offset, since input and output may not share a
    /// clock.
    Fragment {
        who: Who,
        text: String,
        start_ms: u64,
        end_ms: u64,
    },
    /// **The model asks for a tool**: its call's id, the tool, and the
    /// arguments as the backend sent them.
    ToolCall {
        id: String,
        name: String,
        args: String,
    },
    /// **The agent finished a reply**: generated, not yet heard. A goodbye
    /// ends the call once `Playout` says it has been heard.
    ReplyDone,
    /// **What the call has spent**, as the backend counts it.
    Usage(Usage),
    /// **The backend ended the session**, and its reason.
    Closed { reason: String },
    /// **The backend reported an error**: its own message, logged as the
    /// realtime path always logged it.
    Error(String),
}

/// **What a call spent, numbers only** (#905, #2216 PR 1).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Usage {
    /// Billed voice seconds, where the backend bills by time (GPT-Live).
    pub voice_seconds: Option<f64>,
    /// Tokens in and out: the realtime model's, or a delegated backend
    /// model's.
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Already included in tokens_in.
    pub cached_tokens: u64,
    /// A completion we couldn't count reliably.
    pub incomplete: bool,
    /// The duration came with the acknowledgement.
    pub final_snapshot: bool,
    /// The backend's own breakdown of them, for the log.
    pub detail: String,
}

/// **What the harness tells a backend.**
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Say {
    /// **The opening context**, before the agent's first word: what was going
    /// on before the call, and the note that it starts now.
    Opening(Opening),
    /// **Speak now**: the greeting, whose words are in the instructions
    /// (`None`), or a note from the phone system to act on aloud, such as the
    /// wrap-up warning.
    Now(Option<String>),
    /// **A tool's result.** `resume`: whether the model is asked to go on
    /// (the realtime path's `response.create`), or the result is only handed
    /// over -- a `jot` asks for no reply of its own (#1882 §1).
    ToolResult {
        id: String,
        output: String,
        resume: bool,
    },
    /// The caller's camera flag, and when an enabled camera has no frames.
    Camera(bool),
    CameraMissing,
}

/// **A call's opening context, built above the seam** (`peer::opening`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Opening {
    /// What happened before the call, oldest first.
    pub prior: Vec<Turn>,
    /// The note that this is a call, starting now, and which side rang. Always
    /// the last thing the model is told before it speaks.
    pub marker: &'static str,
}

/// One line of the opening context, by whose it reads as.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Turn {
    /// Something the person said.
    Person(String),
    /// Something the agent said.
    Agent(String),
    /// A note nobody said, framed as one: the agent's own notes from an
    /// earlier call, or the phone system's.
    Note(String),
}

/// **What a backend takes, declared.**
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Capabilities {
    /// The caller's video codecs it takes, best first. An empty list keeps
    /// the usual phone negotiation and discards any video locally.
    pub video: &'static [&'static str],
    /// How the call's audio reaches it.
    pub media: Media,
}

/// **How a call's audio moves between the phone leg and a backend.**
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Media {
    /// Opus RTP payloads, forwarded untouched both ways, on a WebRTC leg of
    /// the backend's own. Nothing is decoded on base.
    OpusPassThrough,
}

/// **The phone leg's side of the media**, as a backend's [`Media`] wants it.
pub(crate) enum MediaIo {
    OpusPassThrough {
        audio: Audio,
        camera: Option<Arc<crate::peer::video::Camera>>,
    },
}

/// The two tracks the legs forward into (`peer::Tracks`), and the playout
/// counter.
pub(crate) struct Audio {
    /// The caller's voice: the backend sends this track on its leg.
    pub from_caller: Arc<TrackLocalStaticSample>,
    /// The agent's voice: the backend writes what it receives here.
    pub to_caller: Arc<TrackLocalStaticSample>,
    /// Microseconds of the agent's audio handed to the phone (`Playout`).
    pub sent_us: Arc<AtomicU64>,
}

/// **What a backend needs to open its side of a call.**
pub(crate) struct Setup<'a> {
    pub ringing: &'a vilago_core::Ringing,
    pub tools: &'a [vilago_core::ToolDef],
    pub media: MediaIo,
    /// Above the seam: what the harness does with what the backend hears.
    pub listener: Arc<dyn Listener>,
}

/// **A backend's leg, whatever it is.** Dropping it ends that side of the
/// call (#951).
pub(crate) type Leg = Box<dyn vilago_core::Hold>;

/// **A backend's side of a call, open.**
pub(crate) struct Opened {
    /// This session opened on voice after the Live offer was refused.
    pub voice_fallback: bool,
    /// Only known price keys. Never trust a vendor's model string.
    pub model: Option<vilago_core::calls::CallModel>,
    pub backend_model: Option<vilago_core::calls::CallModel>,
    pub leg: Leg,
    pub session: Arc<dyn Session>,
    /// Context still to send on the control channel. A backend that
    /// included it in the initial offer leaves this empty.
    pub pending_opening: Option<Opening>,
    /// Fires once the backend can be told things, before the greeting.
    pub ready: tokio::sync::oneshot::Receiver<()>,
}

/// **A call backend**: OpenAI's realtime API, GPT-Live, Gemini Live.
pub(crate) trait Backend: Send + Sync {
    fn capabilities(&self) -> Capabilities;
    /// Open the backend's side of the call.
    fn open<'a>(&'a self, call: Setup<'a>) -> Boxed<'a, anyhow::Result<Opened>>;
}

/// **The harness's side of the seam**: what it does with each thing heard.
pub(crate) trait Listener: Send + Sync {
    /// One thing heard, and what to say back, in order. **A backend reads its
    /// next event only once this is done and its answer is sent**, so a
    /// tool's result reaches the model before whatever followed the call --
    /// the order the realtime path's jot rule depends on (#1882 §1).
    fn heard(&self, e: Heard) -> Boxed<'_, Vec<Say>>;
}

/// **A backend's open session**: what the harness says to it, and what its
/// heartbeat reads.
pub(crate) trait Session: Send + Sync {
    /// Whether this backend handled the command. An unsupported command
    /// must not be reported as a greeting or warning sent.
    fn say(&self, what: Say) -> Boxed<'_, bool>;
    /// Log the backend leg's states as they change, on the call's clock.
    fn watch_states(&self, t0: Instant);
    /// What the heartbeat reads, holding the leg only weakly (#951).
    fn pulse(&self) -> Box<dyn Pulse>;
}

/// **The heartbeat's view of a backend's leg** (#951): weak, so it never
/// keeps a call alive.
pub(crate) trait Pulse: Send + Sync {
    /// Whether the leg has ended; `None` once it is gone.
    fn ended(&self) -> Option<bool>;
    /// Its part of the heartbeat's line; `None` once it is gone.
    fn line(&self) -> Boxed<'_, Option<String>>;
}
