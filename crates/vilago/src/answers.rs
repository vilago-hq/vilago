//! **The answers our agents sent that @-name another agent, by Message-ID**
//! (#775).
//!
//! An agent's answer reaches every other agent's account as a message from
//! that agent, and so does everything else the harness sends through the
//! agent's account: a transcript echo, a failure notice, "this waits", a card,
//! a file. Only an answer that @-names another agent starts a round (Yuki,
//! 2026-10-03), so the walk that sends an answer records here whom it named,
//! and `on_message` looks the arriving copy up. Anything not recorded here is
//! not an answer, whatever its text says.
//!
//! **Whom it named is read from the whole reply, when it is sent.** A long
//! reply goes out as a file whose message text is only its lead line, so the
//! arriving copy's text would not show an `@` further down.

use serde::Deserialize;
use serde::Serialize;
use std::path::Path;
use vilago_core::json;
use vilago_core::AgentId;

/// Oldest first, as `Dedupe` keeps its claims: a copy arrives within seconds
/// of the send, or within the nine minutes the chatmail server has been
/// MEASURED to defer one, and 512 answers that name somebody is far more than
/// any room sends in that time.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Answers {
    #[serde(default)]
    pub(crate) order: std::collections::VecDeque<(String, Vec<AgentId>)>,
}

pub(crate) const ANSWERS_MAX: usize = 512;

impl Answers {
    /// Record that the answer sent as `rfc724` @-named `named`. An answer that
    /// names nobody is not recorded: it starts no round.
    pub(crate) fn record(&mut self, rfc724: String, named: Vec<AgentId>) {
        if rfc724.is_empty() || named.is_empty() {
            return;
        }
        self.order.push_back((rfc724, named));
        while self.order.len() > ANSWERS_MAX {
            self.order.pop_front();
        }
    }

    /// Whom the answer sent as `rfc724` @-named. Empty when it is not one of
    /// our agents' answers, or named nobody.
    pub(crate) fn named_by(&self, rfc724: &str) -> Vec<AgentId> {
        self.order
            .iter()
            .find(|(id, _)| id == rfc724)
            .map(|(_, named)| named.clone())
            .unwrap_or_default()
    }
}

/// The answers recorded in this home.
pub(crate) fn answers(home: &Path) -> json::Store<Answers> {
    json::Store::new(home.join("answers.json")).compact()
}

/// **Whether an arriving message starts a walk.** A person's or an app's
/// message, as `Event::can_prompt_a_turn` says; or one of our agents' answers
/// that @-named another agent (`requested` non-empty). An agent's message on
/// its own still prompts nobody: that is what `requested` is checked against.
pub(crate) fn starts_a_round(ev: &vilago_core::Event, requested: &[AgentId]) -> bool {
    ev.can_prompt_a_turn()
        || (matches!(ev.actor, vilago_core::Actor::Agent { .. }) && !requested.is_empty())
}

/// **Whom `reply`, written by `author`, asks to answer it**: the agents it
/// @-names, in the order written, other than its author. An agent naming
/// itself asks nobody.
pub(crate) fn named_in(
    reply: &str,
    author: &AgentId,
    registry: &vilago_core::Humans,
) -> Vec<AgentId> {
    crate::reading::addressed(reply, registry)
        .into_iter()
        .filter(|a| a != author)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> AgentId {
        AgentId(s.into())
    }

    fn registry() -> vilago_core::Humans {
        let mut h = vilago_core::Humans::default();
        let yuki = h.add_human("yuki", "Yuki", "yuki@x");
        for (n, serial) in ["j1", "j2", "j3"].iter().enumerate() {
            h.add_instance(&yuki, serial, n as u32 + 1, &format!("{serial}@x"));
        }
        h
    }

    fn ev(actor: vilago_core::Actor, kind: vilago_core::EventKind) -> vilago_core::Event {
        vilago_core::Event {
            seq: 1,
            at: 0,
            conv: vilago_core::ConvId("crew".into()),
            actor,
            cause: None,
            kind,
        }
    }

    fn said(actor: vilago_core::Actor) -> vilago_core::Event {
        ev(
            actor,
            vilago_core::EventKind::Said {
                parts: vec![vilago_core::event::Part::text("@j2 can you check?")],
                msg: None,
                via: None,
            },
        )
    }

    fn agent() -> vilago_core::Actor {
        vilago_core::Actor::Agent {
            instance: vilago_core::InstanceKey::new("yuki", "j1"),
        }
    }

    /// **Only a recorded answer that names somebody lets an agent's message
    /// through**, whatever the arriving text says; a person's message is
    /// unchanged.
    #[test]
    fn an_agents_message_starts_a_round_only_as_an_answer_that_names_somebody() {
        let person = vilago_core::Actor::Person {
            address: "yuki@x".into(),
            key: None,
        };
        assert!(starts_a_round(&said(person.clone()), &[]));
        assert!(starts_a_round(&said(agent()), &[a("j2")]));
        assert!(
            !starts_a_round(&said(agent()), &[]),
            "an agent's message that is not a recorded answer"
        );
        let mark = ev(
            agent(),
            vilago_core::EventKind::Reacted {
                emoji: "😶".into(),
                target: vilago_core::MsgRef {
                    rfc724: "m@x".into(),
                    seen_at: vilago_core::ChatKey::new(vilago_core::AccountId(1), 1),
                    local_id: 1,
                },
            },
        );
        assert!(!starts_a_round(&mark, &[]), "an agent's reaction");
        let harness = said(vilago_core::Actor::Harness);
        assert!(
            !starts_a_round(&harness, &[a("j2")]),
            "only an agent's answer, not the harness's own record"
        );
    }

    #[test]
    fn an_answer_asks_the_agents_it_names_and_never_its_author() {
        let r = registry();
        assert_eq!(named_in("@j2 can you check this?", &a("j1"), &r), [a("j2")]);
        assert_eq!(
            named_in("@j3 and @j2, thoughts?", &a("j1"), &r),
            [a("j3"), a("j2")]
        );
        assert!(named_in("@j1 note to self", &a("j1"), &r).is_empty());
        assert!(named_in("j2 was right", &a("j1"), &r).is_empty());
    }

    #[test]
    fn only_an_answer_that_names_somebody_is_recorded() {
        let mut s = Answers::default();
        s.record("m1@x".into(), vec![a("j2")]);
        s.record("m2@x".into(), vec![]);
        s.record(String::new(), vec![a("j2")]);
        assert_eq!(s.named_by("m1@x"), [a("j2")]);
        assert!(s.named_by("m2@x").is_empty());
        assert!(s.named_by("m3@x").is_empty(), "not an answer of ours");
        assert_eq!(s.order.len(), 1);
    }

    #[test]
    fn the_oldest_answer_goes_when_the_store_is_full() {
        let mut s = Answers::default();
        for n in 0..=ANSWERS_MAX {
            s.record(format!("m{n}@x"), vec![a("j2")]);
        }
        assert_eq!(s.order.len(), ANSWERS_MAX);
        assert!(s.named_by("m0@x").is_empty());
        assert_eq!(s.named_by(&format!("m{ANSWERS_MAX}@x")), [a("j2")]);
    }
}
