//! A call, which is a session and not a turn.
//!
//! [ADR 0007](../../../docs/adr/0007-calls.md) §2. [`crate::Runtime`] takes a
//! rendered conversation and returns one answer; a call is minutes long,
//! produces many utterances, and is driven by the far end. Widening `Ask` to
//! describe that would make every existing adapter carry a shape it cannot
//! satisfy, so calls get their own trait beside it.
//!
//! What it must not assume, from the ADR:
//!
//! - that the harness composes each message — the far end speaks whenever it
//!   likes;
//! - that there is one reply — there are many, and some are interrupted;
//! - that the harness holds the conversation during the session — it does not.
//!
//! What it *does* share is the tool surface. [`crate::ToolSurface::call`] is
//! already transport-agnostic and lands in the registry, so ADR 0001 §7's
//! authority checks hold on this path with no new code — which is the whole
//! reason the registry sits below the transport split.

use anyhow::Result;

/// The call protocol. A configured backend is authoritative, even for a
/// gateway whose model names look like another vendor's (#2216).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CallBackend {
    OpenaiRealtime,
    OpenaiLive,
}

impl CallBackend {
    pub fn select(configured: Option<Self>, model: &str) -> Self {
        configured.unwrap_or(if model.starts_with("gpt-live-") {
            Self::OpenaiLive
        } else {
            Self::OpenaiRealtime
        })
    }
}

/// **The call tool that asks for no reply of its own** (#1882 §1): the voice
/// agent's `jot`, written down without the model speaking again unless the
/// response that called it said nothing. Here so the vendor adapter
/// (`vilago-calls`) and the tool (`vilago-tools`) name it the same.
pub const JOT_TOOL: &str = "jot";

/// A relay, exactly as dc-core hands it over at call time.
///
/// Its own type rather than the vendor's: `vilago-core` carries no WebRTC
/// stack, and an agent's relay list is not a thing to describe in a media
/// library's vocabulary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IceServer {
    pub urls: Vec<String>,
    pub username: String,
    /// The relay password. [`Secret`](crate::Secret) rather than `String`
    /// because this struct derives `Debug` and `Ringing` -- which holds a
    /// `Vec` of these and crosses three crates -- derives it too, so a single
    /// `{:?}` anywhere on the call path would have printed every TURN
    /// credential in the list.
    pub credential: crate::Secret,
}

/// Everything a call needs to start.
#[derive(Clone, Debug)]
pub struct Ringing {
    /// Which agent is answering, by serial or chosen name.
    ///
    /// **The identity, not a rendering of it.** A vendor may need it for
    /// something the harness cannot decide for it -- picking a voice, say --
    /// and handing over a display name would make that depend on how the room
    /// happens to label the agent today.
    pub agent: String,
    /// The caller's SDP offer, read out of the Delta Chat message's param.
    pub offer: String,
    /// Relays from dc-core. **Empty at startup and populated at call time** —
    /// the TURN credentials arrive over IMAP METADATA asynchronously, so a
    /// list fetched at boot is a list of nothing.
    pub ice: Vec<IceServer>,
    /// What this agent is, in its own words: the same `system_prompt` a chat
    /// turn gets. ADR 0007 §3 — the realtime model **is** the agent for the
    /// duration, so its persona comes from the definition and not from a
    /// second description written for voice.
    pub instructions: String,
    /// Byte range of the optional room digest in `instructions`. A backend
    /// with a smaller budget can omit it without guessing where rules start.
    pub digest: Option<std::ops::Range<usize>>,
    /// What was already going on, oldest first.
    ///
    /// ADR 0007 §5: the room's digest plus the last few exchanges. Not the
    /// whole history — the harness owns the **record** of a call and not its
    /// loop, and a session that cannot be resumed on another vendor is a real
    /// limit of this transport rather than a gap to be closed by sending more.
    pub seed: Vec<Prior>,
    /// Said before anything else, once per person. ADR 0007 §8: the media goes
    /// to a model vendor and the agent says so, because a call feels more
    /// private than a chat message and here one end of it is somebody's server.
    pub opening: Option<String>,
    /// **Who rang** (#935): `false` when the person rang the agent, `true`
    /// when the agent rang its person. The model is told which, because "the
    /// phone is ringing and you are picking it up" is false of a call it
    /// placed, and an agent reasoning from it asks what the person needs.
    pub outgoing: bool,
    /// **How long the call may last**, when the harness caps it (#935): the
    /// agent is told to wrap up a minute before, and the harness hangs up at
    /// it. `None` leaves only the harness's own ceiling.
    pub limit: Option<std::time::Duration>,
}

/// A line of prior context, put into the session before the call starts.
///
/// **Alternating real turns, not a summary pasted into the instructions.**
/// MEASURED 2026-09-19 against `gpt-realtime-2.1`: `conversation.item.create`
/// with `role: "assistant"` is accepted before the first response --
/// `conversation.item.added`, `conversation.item.done`, no error -- and the
/// model's opening line acted on the seeded exchange. ADR 0007 §5 left this
/// open, because user-role items are documented and assistant-role ones are
/// not, with instructions as the fallback if they were refused. They are not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prior {
    /// The person said it.
    Person(String),
    /// The agent said it.
    Agent(String),
    /// **A note this agent wrote after an earlier call**, not a turn anybody
    /// took. ADR 0008 derives one at hangup and it is the durable, citable
    /// record of that call -- and until now the one surface that could not see
    /// it was the next call, because a call is seeded from room EVENTS and a
    /// note is a file.
    ///
    /// Its own variant rather than folding into [`Prior::Agent`]: an agent
    /// reading its own note back as something it *said* would quote it aloud,
    /// and reading it as [`Prior::Person`] would have the caller saying it.
    /// Neither is true, and the adapter needs to know which it is to frame it.
    Note(String),
}

/// Only recognized price keys can leave a call (#905).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum CallModel {
    #[serde(rename = "gpt-live-1.2")]
    Live,
    #[serde(rename = "gpt-6-luna")]
    Luna,
    #[serde(rename = "gpt-6-sol")]
    Sol,
    #[serde(rename = "gpt-realtime-2.1")]
    Realtime,
}

/// One call, with no room for speech, account names or event ids.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct CallUsage {
    pub model: Option<CallModel>,
    pub backend_model: Option<CallModel>,
    /// Latest cumulative Live reading. None on token-billed Realtime.
    pub voice_seconds: Option<f64>,
    /// Our clock while the negotiated camera was enabled.
    pub video_seconds: f64,
    /// Delegated Responses on Live, direct replies on Realtime.
    pub responses: u64,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    /// No final billed duration, even if we have an interim snapshot.
    pub unconfirmed: bool,
    /// Some delegated response had no usable id or counts.
    pub incomplete: bool,
}

/// Something a call produced, as it happened.
///
/// Not a transcript: a transcript is what these become once the call has ended
/// and somebody writes them down. ADR 0007 §4 says where that goes.
#[derive(Clone, Debug, PartialEq)]
pub enum Utterance {
    /// For install accounting only. Never part of a conversation.
    Usage(CallUsage),
    /// The agent spoke. May be cut off mid-sentence — the caller can interrupt,
    /// and an interrupted reply is what the caller actually heard.
    Agent(String),
    /// The caller spoke, as the vendor transcribed it.
    ///
    /// **Only as good as the vendor's transcription**, which is a different
    /// claim from what was said. Recorded as the record because no audio is
    /// kept (ADR 0007 §4), so this is the only account there will ever be.
    Caller(String),
    /// The call ended, with whatever the transport said about why.
    Ended(String),
}

/// Holding this holds the call open; dropping it ends the call.
///
/// Opaque on purpose. The harness's job is to keep a call alive for as long as
/// it should live and then stop, and everything about *how* — peer connections,
/// sockets, codec state — belongs to the implementation.
pub trait Hold: Send + Sync {
    /// Some protocols need a bounded exchange before hangup. Keep the
    /// legs alive for it and drain any last utterances before dropping.
    fn finish(&self) -> Option<Finishing<'_>> {
        None
    }
}

/// The final exchange on a call, when the backend has one.
pub type Finishing<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>>;

/// A call that has been answered.
pub struct Taken {
    /// Live was unavailable and this call opened on the voice-only model.
    pub voice_fallback: bool,
    /// The SDP answer, to hand to dc-core's `accept_incoming_call`. Empty for
    /// a call this side placed ([`Dialled`]), which sent an offer instead.
    pub answer: String,
    /// Utterances as they complete. Closes when the call ends.
    pub said: tokio::sync::mpsc::UnboundedReceiver<Utterance>,
    /// Keep this for the life of the call. Drop it to hang up.
    pub hold: Box<dyn Hold>,
    /// **When the caller could first hear the agent**: the moment the phone
    /// leg first connected, `None` while it hasn't (#1157). Still `None` at
    /// hangup, the call was never heard, whatever was said into it (#1322).
    pub heard: tokio::sync::watch::Receiver<Option<std::time::Instant>>,
}

/// The future [`Calls::take`] returns.
///
/// **Spelled out rather than reaching for `async_trait`.** `vilago-core`
/// deliberately carries no I/O and almost no dependencies, and a boxed future
/// is a type rather than a macro crate.
pub type Taking<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Taken>> + Send + 'a>>;

/// **A call this side placed, ringing and not yet answered** (#935).
///
/// Two steps where taking a call is one, because the answer comes back by
/// mail: dc-core's `place_outgoing_call` sends [`Dialled::offer`], and the
/// callee's SDP answer arrives later in `OutgoingCallAccepted`, or never.
pub struct Dialled {
    /// Our SDP offer, for dc-core's `place_outgoing_call`. Non-trickle: it
    /// carries every candidate it will have, since it travels by mail.
    pub offer: String,
    /// Finish the call with the callee's SDP answer. Dropped unanswered, it
    /// ends the call without the voice model ever being reached.
    pub answered: Box<dyn FnOnce(String) -> Taking<'static> + Send>,
}

/// The future [`Calls::dial`] returns.
pub type Dialling<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Dialled>> + Send + 'a>>;

/// Who can answer a phone.
///
/// **Async where [`crate::Runtime`] is not**, and the difference is not
/// stylistic: `ask` blocks its caller for the length of a turn, which is fine
/// on a worker, while answering a call does an SDP exchange and ICE gathering
/// on the harness's shared event loop. Blocking that for a second or two
/// stalls every agent, and the ring window is 120 seconds for everybody at
/// once.
pub trait Calls: Send + Sync {
    /// For logs and for the timeline: which vendor answered.
    ///
    /// ADR 0007 §3 makes this load-bearing rather than decorative. Persona
    /// survives a model swap and capability does not, so a person on a call
    /// hears the same name and the same manner with no way to tell a different
    /// model is behind it. Recording which one answered is what gives "why was
    /// it worse on the phone" an answer that is not a guess.
    fn name(&self) -> &str;

    /// Answer, and hold the call until the far end or the harness ends it.
    ///
    /// **`tools` is the same surface a chat turn uses, narrowed by the
    /// caller.** ADR 0007 §2: what a call shares with a turn is the tool
    /// surface, because [`ToolSurface::call`] is already transport-agnostic and
    /// lands in the registry — so ADR 0001 §7's authority checks hold on this
    /// path with no new code. That is not an optimisation; it is the reason the
    /// registry sits below the transport split, and a call is the third
    /// transport proving it.
    ///
    /// Narrowing is the caller's policy and not this trait's business. What a
    /// call may do is a decision about latency and blast radius that the
    /// harness owns.
    fn take(&self, ringing: Ringing, tools: std::sync::Arc<dyn crate::ToolSurface>) -> Taking<'_>;

    /// **Ring the person instead** (#935): our offer now, and the rest of the
    /// call once their answer arrives. `ringing.offer` is unused.
    ///
    /// A default that refuses, so a vendor that can only answer says so
    /// rather than failing to compile.
    fn dial(
        &self,
        ringing: Ringing,
        tools: std::sync::Arc<dyn crate::ToolSurface>,
    ) -> Dialling<'_> {
        let _ = (ringing, tools);
        Box::pin(async { anyhow::bail!("{} cannot place a call", self.name()) })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn live_dispatch_honours_the_backend_before_the_model() {
        use super::CallBackend::{self, OpenaiLive, OpenaiRealtime};
        assert_eq!(CallBackend::select(Some(OpenaiLive), "gateway"), OpenaiLive);
        assert_eq!(
            CallBackend::select(Some(OpenaiRealtime), "gpt-live-1.2"),
            OpenaiRealtime
        );
        assert_eq!(CallBackend::select(None, "gpt-live-1.2"), OpenaiLive);
        assert_eq!(
            CallBackend::select(None, "gpt-realtime-2.1"),
            OpenaiRealtime
        );
        assert_eq!(CallBackend::select(None, "other"), OpenaiRealtime);
    }

    use super::*;

    /// The trait is object-safe, because the harness picks an implementation at
    /// runtime from config the same way it picks a [`crate::Runtime`].
    #[test]
    fn calls_can_be_a_trait_object() {
        fn takes_one(_: &dyn Calls) {}
        struct Never;
        impl Calls for Never {
            fn name(&self) -> &str {
                "never"
            }
            fn take(&self, _: Ringing, _: std::sync::Arc<dyn crate::ToolSurface>) -> Taking<'_> {
                Box::pin(async { anyhow::bail!("this phone does not ring") })
            }
        }
        takes_one(&Never);
    }

    /// An interrupted reply is still what the caller heard, so it is still an
    /// utterance. This is the case a "one reply per turn" shape cannot carry,
    /// and the reason this trait exists beside `Runtime` at all.
    #[test]
    fn an_interrupted_reply_is_an_utterance() {
        let cut_off = Utterance::Agent("A little library book kept getting ret".into());
        assert!(matches!(cut_off, Utterance::Agent(_)));
    }
}
