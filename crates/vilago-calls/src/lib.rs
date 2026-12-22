//! Answering a Delta Chat call with a realtime voice model.
//!
//! [ADR 0007](../../../docs/adr/0007-calls.md) §1. **The harness terminates
//! WebRTC and holds both legs:**
//!
//! ```text
//! phone ── leg A (WebRTC) ── harness ── leg B (WebRTC) ── vendor
//!   dc-core messages                    POST /v1/realtime/calls
//!   iceTrickling id 1                   oai-events
//!   mutedState   id 3
//!   Opus payloads ─────── forwarded ─────── Opus payloads
//! ```
//!
//! A relay cannot carry the call. Delta Chat opens `iceTrickling` and
//! `mutedState` with `negotiated: true` on fixed ids and never announces them
//! in band, so a peer that waits to be told about them waits for ever — and the
//! caller's late ICE candidates, which arrive on one of those channels after
//! the answer, have nowhere to go.
//!
//! **Audio is forwarded as Opus payloads and never decoded.** Both legs are
//! Opus/48000, so a packet read off one leg is written to the other with its
//! payload untouched — no codec here, no resampler, no jitter buffer. The
//! headers are ours, not relayed: `TrackLocalStaticSample` packetises with leg
//! B's own sequence numbers, timestamps and extension mapping, because leg A's
//! extension ids mean something else on leg B.
//!
//! Live camera video travels as H.264 from the phone to the vendor.
//! A compatible phone can also receive the agent's cached VP8 icon
//! in the audio stream's media group. Only the phone sees that track.
//!
//! Requires `webrtc 0.17`. Earlier versions do not send RFC 7675 consent checks
//! while media is flowing, and the vendor — which answers `a=ice-lite` — ends
//! the call at thirty seconds. See
//! [the spike](../../../docs/spikes/2026-09-19-thirty-seconds.md).

mod backend;
mod peer;

pub use peer::glow::Glow;

/// **When the greeting says it is still waiting for the phone leg** (#1322),
/// and how long a call never heard must last before its caller is told
/// (#1344's review, N1).
pub use peer::GREET_AT_LATEST;

use vilago_core::{Calls, Ringing, Taking};

/// **Whether a call's event trace is printed** (#905): `VILAGO_CALL_TRACE=1`,
/// read once. Off by default. The log keeps a call's operational facts --
/// answered, ended and why, errors, sizes -- and the packet counters, RTCP,
/// ICE and per-utterance lines are for debugging a call, on purpose. What was
/// said is never printed, traced or not: it is in the conversation's
/// timeline, which is where a person's words belong.
pub fn trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VILAGO_CALL_TRACE").is_ok_and(|v| v == "1"))
}

/// `println!`, only when [`trace_on`].
#[macro_export]
macro_rules! call_trace {
    ($($arg:tt)*) => {
        if $crate::trace_on() {
            println!($($arg)*);
        }
    };
}

/// **One utterance as the trace shows it: who, and how long -- never the
/// words** (#905). The one place an utterance becomes a log line, so a
/// change that put the words back would have to be made here, where
/// `an_utterance_is_traced_by_its_size_never_its_words` sees it.
pub fn spoke_line(who: &str, said: &str) -> String {
    format!("  {who} spoke ({} chars)", said.chars().count())
}

#[cfg(test)]
mod the_log {
    /// **The transcript marker** (#905): an utterance's words are not in its
    /// trace line.
    #[test]
    fn an_utterance_is_traced_by_its_size_never_its_words() {
        let line = super::spoke_line("caller", "TRANSCRIPTMARKER my card is 4111");
        assert!(!line.contains("TRANSCRIPTMARKER"), "{line}");
        assert!(!line.contains("4111"), "{line}");
        assert_eq!(line, "  caller spoke (32 chars)");
    }
}

/// A vendor that can hold a live voice session.
///
/// The endpoint is configuration rather than a constant: the harness resolves
/// it from `[realtime]`, which exists so an install whose agents chat through
/// one vendor can still answer the phone through another.
///
/// The configured protocol takes precedence over the model prefix.
pub struct Realtime {
    model: String,
    backend: std::sync::Arc<dyn backend::Backend>,
    glow: Option<std::sync::Arc<Glow>>,
}

impl Realtime {
    pub fn supports_video(&self) -> bool {
        !self.backend.capabilities().video.is_empty()
    }

    pub fn with_glow(mut self, glow: std::sync::Arc<Glow>) -> Self {
        self.glow = Some(glow);
        self
    }

    pub fn new(
        base_url: impl Into<String>,
        key: impl Into<vilago_core::openai_key::Key>,
        model: impl Into<String>,
    ) -> Self {
        let model = model.into();
        let backend = vilago_core::calls::CallBackend::select(None, &model);
        Self::with_backend(base_url, key, model, backend)
    }

    pub fn with_backend(
        base_url: impl Into<String>,
        key: impl Into<vilago_core::openai_key::Key>,
        model: String,
        backend: vilago_core::calls::CallBackend,
    ) -> Self {
        Self::with_backend_model(base_url, key, model, backend, None)
    }

    /// The voice model selects the protocol unless explicitly configured.
    /// Only Live has a second model for delegated work.
    pub fn with_backend_model(
        base_url: impl Into<String>,
        key: impl Into<vilago_core::openai_key::Key>,
        model: String,
        backend: vilago_core::calls::CallBackend,
        backend_model: Option<&str>,
    ) -> Self {
        use std::sync::Arc;
        use vilago_core::calls::CallBackend;
        let backend: Arc<dyn backend::Backend> =
            match backend {
                CallBackend::OpenaiRealtime => Arc::new(
                    peer::openai_realtime::OpenAiRealtime::new(base_url, key, model.clone()),
                ),
                CallBackend::OpenaiLive => Arc::new(peer::openai_live::OpenAiLive::new(
                    base_url,
                    key,
                    model.clone(),
                    backend_model,
                )),
            };
        Self {
            model,
            backend,
            glow: None,
        }
    }
}

impl Calls for Realtime {
    fn name(&self) -> &str {
        &self.model
    }

    fn take(
        &self,
        ringing: Ringing,
        tools: std::sync::Arc<dyn vilago_core::ToolSurface>,
    ) -> Taking<'_> {
        Box::pin(
            async move { peer::bridge(ringing, tools, &*self.backend, self.glow.clone()).await },
        )
    }

    fn dial(
        &self,
        ringing: Ringing,
        tools: std::sync::Arc<dyn vilago_core::ToolSurface>,
    ) -> vilago_core::Dialling<'_> {
        Box::pin(async move {
            peer::dial(
                ringing,
                tools,
                std::sync::Arc::clone(&self.backend),
                self.glow.clone(),
            )
            .await
        })
    }
}

/// **What the agent says first on a call it placed** (#935): who it is and
/// why it rang, then what it rang to say -- not "what do you need?", which is
/// the answer to somebody else ringing.
///
/// The same discipline as [`greeting`]: a rule about the first line, not a
/// claim about the present moment, since this is folded into the session
/// instructions and asserted again on every turn of the call. `about` is the
/// one line the agent gave for calling and `brief` what it is to tell them;
/// quotes are taken out of `about`, which sits inside a quoted line.
pub fn calling(agent: &str, human: Option<&str>, about: &str, brief: &str) -> String {
    let hello = match human {
        Some(h) => format!("Hi {h}, {agent} here"),
        None => format!("Hi, {agent} here"),
    };
    let about = about.replace('"', "");
    let about = about.trim().trim_end_matches('.');
    format!(
        "You placed this call; they did not ring you. Your first line on this \
         call, before anything else and whatever the earlier messages were \
         about, is exactly this and nothing more: \"{hello}, calling about \
         {about}.\" Then tell them what you rang to tell them, in a few short \
         sentences, and answer what they ask. What you rang to tell them:\n\n{brief}"
    )
}

/// What the agent says when it picks up.
///
/// **Short, because it is a telephone.** The first version read a whole
/// sentence of disclosure before asking what the caller wanted, and a person
/// ringing their own agent already knows who they rang.
///
/// **It used to carry a disclosure, and no longer does** (owner, 2026-09-20).
/// ADR 0007 §8 had the first call to each person say that the audio goes to a
/// model vendor, on the reasoning that a call feels more private than a chat
/// message and here one end of it is somebody's server. What that argument
/// missed is who is on the line: `why_not_now` refuses anybody but the agent's
/// own person, so the only caller who could ever hear it is the person who
/// configured that vendor and holds the key. Telling them is a notice to the
/// author of the arrangement.
///
/// **It comes back if calls ever open past the owner.** dc-core's
/// `WhoCanCallMe` has `Contacts` and `Everybody` beside `Nobody`, and the
/// moment a call can be answered from somebody who did not set this up, the
/// §8 argument is sound again and this greeting is wrong. That is the
/// condition to watch, and it is a change in `why_not_now`, not here.
///
/// **What did not change: it still must not claim the call is unrecorded.**
/// Every utterance goes to the room's timeline as it is spoken and the
/// transcript into the agent's own history. Saying less is fine; saying
/// something false is not, and #66 shipped "nothing is recorded" on exactly
/// this line.
pub fn greeting(agent: &str, human: Option<&str>) -> String {
    let hello = match human {
        Some(h) => format!("Hi {h}, {agent} here"),
        None => format!("Hi, {agent} here"),
    };
    // **A rule about the first line, not a claim about the present moment.**
    // `session` folds this into the session `instructions`, there is no
    // `session.update` in this crate, and the `response.create` after a tool
    // call carries no override -- so every word here is re-asserted on every
    // later turn of the call. "You have just picked up the phone" would be
    // false from the second turn on, and a model reasoning correctly from it
    // greets the caller again after looking something up.
    format!(
        "Your first line on this call, before anything else and whatever the \
         earlier messages were about, is exactly this and nothing more: \
         \"{hello}, what do you need?\""
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spoken(g: &str) -> String {
        g.split('"').nth(1).expect("the words to say").to_string()
    }

    #[test]
    fn a_greeting_names_the_person_and_the_agent() {
        let g = greeting("j1", Some("Yuki"));
        assert!(g.contains("Hi Yuki, j1 here"), "{g}");
        assert!(g.contains("what do you need?"), "{g}");
    }

    /// No name is better than an empty one or an address read aloud.
    #[test]
    fn a_greeting_without_a_name_still_reads_as_a_greeting() {
        let g = greeting("j1", None);
        assert!(g.contains("Hi, j1 here"), "{g}");
        assert!(!g.contains("Hi ,"), "no hole where a name should be: {g}");
    }

    /// **Short enough to hear before you speak.**
    #[test]
    fn an_ordinary_greeting_is_one_short_line() {
        let s = spoken(&greeting("j1", Some("Yuki")));
        assert!(s.len() < 60, "one breath, not a paragraph: {s:?}");
        assert!(!s.contains("vendor"), "not on every call: {s:?}");
    }

    /// **It must not claim the call is unrecorded, because it is recorded.**
    /// Since utterances go to the room's timeline and the transcript to the
    /// agent's history, "nothing is recorded" is false. Only the audio is
    /// discarded. An earlier version of this test rejected only DENIALS —
    /// "this call is recorded" — and said nothing about the affirmative false
    /// claim, which is the one that shipped in #66.
    ///
    /// **The positive assertion at the end is the guarantee.** The blocklist
    /// is a courtesy: "we keep no record", "nothing's saved" and any other
    /// phrasing of the same untruth would pass it, and enumerating them is a
    /// game with no end. Pinning the true sentence is what holds the line, so
    /// do not read a green suite as licence to delete it and keep the list.
    #[test]
    fn no_greeting_claims_the_call_is_unrecorded() {
        let s = spoken(&greeting("j1", Some("Yuki"))).to_lowercase();
        for lie in [
            "nothing is recorded",
            "nothing is kept",
            "no audio is kept",
            "this is not recorded",
            "this call is recorded",
            "being recorded",
        ] {
            assert!(!s.contains(lie), "{lie:?} is not true of this call: {s}");
        }
        // **The greeting says nothing about recording at all now**, which is
        // the only position that cannot be false: the call IS recorded as
        // text, so a denial is a lie, and there is no longer a disclosure to
        // qualify it. The list above is a courtesy; this is the guarantee.
        assert!(!s.contains("record"), "it makes no claim either way: {s}");
    }

    /// **The instruction has to stay true on turn ten.**
    ///
    /// `session` folds this into the session `instructions`, there is no
    /// `session.update` anywhere in the crate, and the `response.create` sent
    /// after a tool call carries no override. So every word here is asserted
    /// again on every later turn of the call. A sentence like "you have just
    /// picked up the phone and nothing has been said yet" is true once and
    /// false for the rest of the call, and a model reasoning correctly from it
    /// greets the caller a second time after looking something up.
    ///
    /// That is the mirror of the bug this greeting exists to fix -- correct
    /// reasoning from a false premise -- moved from the seed into the standing
    /// instructions, and no other test in this file can see it.
    ///
    /// **The positive assertion is the guarantee; the list is a courtesy.**
    /// "you are answering now", "the call has just started" and any other
    /// phrasing of a present-moment claim would pass the list, and enumerating
    /// them is a game with no end. What holds the line is that the frame
    /// states a rule about the first line, so do not read a green suite as
    /// licence to delete that check and keep the list.
    #[test]
    fn the_greeting_instruction_does_not_expire_partway_through_the_call() {
        // **No loop over "is this the first turn".** An earlier version of
        // this ran the assertions twice over `[true, false]` and used the
        // variable for nothing, because `greeting` takes no turn: it returns
        // the same text every time. That is exactly why the text must not
        // claim the call has just started -- there is one string and it is
        // re-asserted on every turn.
        {
            let g = greeting("j1", Some("Yuki"));
            let frame = g.split('"').next().expect("the instruction").to_lowercase();
            for stale in [
                "just picked up",
                "nothing has been said",
                "when the call opens",
                "has just started",
                "you are answering now",
            ] {
                assert!(
                    !frame.contains(stale),
                    "{stale:?} is false after the first turn, and this text is \
                     re-asserted on every turn: {frame}"
                );
            }
            assert!(
                frame.contains("first line"),
                "it has to say WHICH line, or it is not a rule about one: {frame}"
            );
        }
    }

    /// **A placed call opens with why it rang** (#935), names both ends, and
    /// says it placed the call -- not "what do you need?".
    #[test]
    fn a_placed_call_opens_with_why_it_rang() {
        let c = calling(
            "Tri",
            Some("Yuki"),
            "today's Owl Hours episode",
            "It is up: 14 minutes.",
        );
        let s = spoken(&c);
        assert!(
            s.contains("Hi Yuki, Tri here, calling about today's Owl Hours episode."),
            "{s}"
        );
        assert!(!s.contains("what do you need"), "{s}");
        assert!(c.contains("You placed this call"), "{c}");
        assert!(
            c.contains("It is up: 14 minutes."),
            "the brief is what it says next: {c}"
        );
    }

    /// **A quote in the reason cannot end the line early** (#935): the first
    /// line is quoted, and the reason sits inside it.
    #[test]
    fn a_quote_in_the_reason_does_not_break_the_first_line() {
        let c = calling("Tri", Some("Yuki"), "the \"green\" build", "Done.");
        assert!(spoken(&c).contains("calling about the green build."), "{c}");
    }

    /// **The same rule as the greeting**: it says which line, and makes no
    /// claim that is false from the second turn on.
    #[test]
    fn the_calling_instruction_does_not_expire_partway_through_the_call() {
        let c = calling("Tri", Some("Yuki"), "x", "y").to_lowercase();
        assert!(c.contains("first line"), "{c}");
        for stale in [
            "just picked up",
            "has just started",
            "you are answering now",
        ] {
            assert!(!c.contains(stale), "{stale:?}: {c}");
        }
    }

    /// The endpoint's normalising is the backend's now
    /// (`openai_realtime`'s test of the same name).
    #[test]
    fn a_call_vendor_is_named_by_its_model() {
        let r = Realtime::new("https://api.openai.com/v1/", "k", "gpt-realtime-2.1");
        assert_eq!(r.name(), "gpt-realtime-2.1");
    }
}
