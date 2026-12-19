//! **Initiative**: whose turn it is to speak, and in what order the room is
//! offered a message.
//!
//! Ported from n-way's `internal/rotation`, which is the design this repo's
//! feature map lists as PORT. The rules below each cost n-way a production
//! incident; none of them is a preference.
//!
//! The shape is an **offer ring, not a broadcast**. A message is offered to
//! candidates in order, each may decline, and a decline is cheap. Three
//! properties follow, and all three are the point:
//!
//! - **Turns are rationed.** A broadcast spends N model calls on every message
//!   and puts N replies in front of a person, which is the opposite of the
//!   thesis.
//! - **Initiative rotates.** The pointer moves, so the same agent does not get
//!   first bite at every message. Without it the first-listed agent answers
//!   everything and the rest are decorative.
//! - **Several agents may still speak.** Addressing several names offers to
//!   several, and the ring itself keeps walking after a decline. "One answer
//!   per message" is not a rule here -- what is rationed is who is ASKED, not
//!   how many may reply.
//!
//! What this module does NOT decide is whether an agent actually wants the
//! turn. That is the agent's own judgement, made from the whole message --
//! text, images, a card, a voice note awaiting transcription -- and this module
//! only decides who is asked and in what order.

use crate::ids::AgentId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// One conversation's initiative state.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ring {
    /// Every agent in the room, in a stable order.
    pub order: Vec<AgentId>,
    /// Who gets the first offer next time nobody is named.
    pub pointer: usize,
    /// Which walk this is. Correlation only -- nothing decides on it -- so that
    /// one round is nameable in a log, a disclosure and a timeline entry.

    /// Accepted agent turns since a PERSON last spoke.
    ///
    /// **The bound on a room nobody is watching.** Reset only by a person: a
    /// schedule firing is a real event but says nothing about whether anybody
    /// is there, and letting it reset this would let a room run untended
    /// forever.
    pub turns_since_human: u32,
    /// Consecutive rounds where the ring came all the way round and NOBODY
    /// accepted, since a person last spoke.
    ///
    /// Needed because `turns_since_human` counts ACCEPTED turns, so a runaway
    /// made entirely of declines never moves it. MEASURED in n-way: a group ran
    /// forty minutes unattended, three agents woken every ~7s, 89 passes
    /// against 74 answers, and the unattended check logged nothing at all.
    ///
    /// Rounds, not declines: a round where a person speaks and everyone
    /// declines is NORMAL -- a pass is the rotation working. What is never
    /// normal is a RUN of them with no person involved.
    pub silent_rounds: u32,
    /// Who has already spoken since a person did.
    ///
    /// The roster-size skip: an agent-to-agent chain stops once everyone has
    /// had a say, rather than circling until an airbag fires.
    pub spoken_since_human: BTreeSet<AgentId>,
}

/// Why a message is being offered to whom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// A token named these agents. Addressing jumps the queue.
    Addressed,
    /// Nobody was named, so the ring decides, starting at the pointer.
    Pointer,
    /// A token named a PERSON. Nobody takes the turn -- answering for somebody
    /// who was asked directly is how a room stops being theirs (ADR 0002 H4).
    NamedAPerson,
    /// Nobody is eligible.
    Nobody,
}

/// The offer order for one message.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// Who to offer it to, in order. Empty means nobody.
    pub offer_to: Vec<AgentId>,
    pub why: Why,
    /// Said plainly, for the timeline. Silence needs a reason more than an
    /// answer does.
    pub note: String,
    /// Who the per-agent bound passed over: they had already spoken since a
    /// person last did.
    ///
    /// Only meaningful when [`Plan::offer_to`] is empty. **"They had nothing to
    /// add" and "they were never asked" are the same observation to everybody
    /// watching** — n-way #969. In a room of five that silence is invisible and
    /// harmless; in a room of two it is the whole interaction.
    pub skipped: Vec<AgentId>,
}

/// What the harness knows about the message being offered.
pub struct Incoming<'a> {
    /// Agent names the message addresses, already resolved by the caller.
    pub named_agents: &'a [AgentId],
    /// True if the message names a PERSON.
    pub named_a_person: bool,
    /// The agent that WROTE this, if an agent did.
    ///
    /// Excluded from addressing: an agent must not be picked by its own token.
    /// MEASURED in n-way -- every agent introduces itself as "@NN here", so
    /// every such reply matched its own token and handed the turn on, turning
    /// one "say hi" into five model calls.
    pub author: Option<&'a AgentId>,
    /// True if a PERSON sent it.
    pub from_a_person: bool,
    /// True if the sender is somebody the registry knows.
    pub sender_known: bool,
    /// The agent whose message this one QUOTES, if a person quoted an agent.
    ///
    /// **A quote addresses.** It is the one unambiguous way to aim a follow-up
    /// at an agent without typing its name, and it costs no inference: the
    /// person chose a specific message and replied to it. n-way resolves it the
    /// same way (#622), through `QuotedAuthor`.
    ///
    /// Note what this deliberately is NOT: resolving a bare "you" from whoever
    /// spoke last. n-way rules that out by name -- *"`you` is deliberately NOT
    /// resolved here... 'can you look at this' addressed to a room is the most
    /// ordinary message there is"* -- and narrowing half a room's ordinary
    /// messages to one agent is a worse failure than the one it would fix.
    pub quoted: Option<&'a AgentId>,
    /// The agent this person has been going back and forth with, if one.
    ///
    /// **A bias on where the walk STARTS, never a restriction on who it
    /// reaches.** A follow-up that names nobody is still offered to everybody;
    /// it is simply offered to the agent already in the exchange first.
    ///
    /// The failure it removes, MEASURED: a person answered j1's message with
    /// "you still have one live task", named nobody, and the ring opened at j2.
    /// j1 was LAST in the order and replied three and a half minutes later,
    /// after three other agents had each independently checked the board and
    /// told the person they had nothing.
    ///
    /// Deliberately weaker than addressing. It cannot silence anyone, so a
    /// wrong guess costs one cheap triage call rather than an unanswered
    /// message -- which is why it is safe to infer where resolving a bare
    /// "you" into an addressee would not be.
    pub exchange: Option<&'a AgentId>,
    /// **Who may be offered it, when not anyone** (#971 §4.4): a visitor's
    /// message, the group's envoys. `None`: anyone here.
    ///
    /// Addressing keeps to it, and so does the walk: a visitor who names or
    /// quotes another agent is answered by these instead, and the agents
    /// outside it aren't marked as passed over -- they were never asked.
    pub only: Option<&'a [AgentId]>,
}

impl Ring {
    pub fn new(order: Vec<AgentId>) -> Self {
        Self {
            order,
            ..Default::default()
        }
    }

    /// Who the pointer currently means.
    ///
    /// A name, not an index: an index stops meaning the same agent the moment
    /// the roster changes under it.
    pub fn holder(&self) -> Option<&AgentId> {
        self.order.get(self.pointer % self.order.len().max(1))
    }

    /// **The room in the order a round with nobody named offers it**, from
    /// the pointer, without moving it (#884 PR 2). A next-step round asks the
    /// room in this order, and is not a turn at speaking.
    pub fn from_the_pointer(&self) -> Vec<AgentId> {
        let n = self.order.len();
        (0..n)
            .map(|i| self.order[(self.pointer + i) % n].clone())
            .collect()
    }

    /// The offer order for one message.
    pub fn plan(&self, msg: &Incoming<'_>) -> Plan {
        // **An unknown sender is declined.** Not answered by a default agent:
        // a room's agents act for the people in it, and somebody nobody has
        // introduced has not earned a turn. It is a refusal with a reason, not
        // silence.
        if !msg.sender_known {
            return Plan {
                offer_to: Vec::new(),
                why: Why::Nobody,
                note: "the sender is not somebody this room knows".into(),
                skipped: Vec::new(),
            };
        }

        // Addressing jumps the queue, and an agent cannot address itself.
        //
        // A quote counts as naming: replying to an agent's message aims at that
        // agent as plainly as typing its name, and only a PERSON's quote does
        // -- our conventions tell agents to quote what they are answering, so
        // counting theirs would have them handing each other turns for
        // following the rules (n-way #622's asymmetry).
        let quoted = msg
            .quoted
            .filter(|_| msg.from_a_person)
            .filter(|a| Some(*a) != msg.author)
            .filter(|a| self.order.contains(a));
        // **Only those it may be offered to** (#971 §4.4): anyone, unless a
        // visitor sent it.
        let may = |a: &AgentId| msg.only.is_none_or(|o| o.contains(a));
        // ORDER IS THE PERSON'S, so this dedupes in place rather than through a
        // set: `@j3 @j2` offers to wiki first because that is how they
        // wrote it, and sorting would silently reorder two deliberate requests.
        let mut named: Vec<AgentId> = Vec::new();
        for a in msg.named_agents.iter().chain(quoted) {
            if Some(a) == msg.author || !self.order.contains(a) || named.contains(a) || !may(a) {
                continue;
            }
            named.push(a.clone());
        }
        if !named.is_empty() {
            return Plan {
                note: format!(
                    "addressed to {}",
                    named
                        .iter()
                        .map(|a| a.0.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                offer_to: named,
                why: Why::Addressed,
                // Nobody was skipped: the person named who they wanted.
                skipped: Vec::new(),
            };
        }

        // A person was named and no agent was: the turn is theirs to take.
        if msg.named_a_person {
            return Plan {
                offer_to: Vec::new(),
                // NOT branched on by the harness, and that is correct rather
                // than an oversight: naming a person and finding nobody free
                // both mean "offer to nobody", and only the REASON differs --
                // which `note` carries into the room's record. The variant is
                // the typed form of the same fact, for a caller that needs to
                // tell them apart without reading prose.
                why: Why::NamedAPerson,
                note: "a person was named, so nobody answers for them".into(),
                skipped: Vec::new(),
            };
        }

        // Nobody named: walk the ring from the pointer. The author never gets
        // its own message, and anybody who has already spoken since a person
        // did is skipped -- that is what ends an agent-to-agent chain rather
        // than leaving it to an airbag.
        let n = self.order.len();
        // Where the walk opens. The pointer, unless this person is mid-exchange
        // with one agent -- see `Incoming::exchange`. A bias, not a filter:
        // every eligible agent is still walked, starting somewhere else.
        let start = msg
            .exchange
            .filter(|a| self.order.contains(a))
            .and_then(|a| self.order.iter().position(|o| o == a))
            .unwrap_or(self.pointer);
        let mut walk = Vec::with_capacity(n);
        let mut skipped = Vec::new();
        for i in 0..n {
            let a = &self.order[(start + i) % n];
            if Some(a) == msg.author {
                // Not skipped: it wrote this. Marking it would say it declined
                // its own message.
                continue;
            }
            // Nor one it may not be offered: it was never asked.
            if !may(a) {
                continue;
            }
            if self.spoken_since_human.contains(a) {
                skipped.push(a.clone());
                continue;
            }
            walk.push(a.clone());
        }
        if walk.is_empty() && skipped.is_empty() && msg.only.is_some() {
            return Plan {
                offer_to: Vec::new(),
                why: Why::Nobody,
                note: "only envoys answer a visitor, and none takes turns here".into(),
                skipped,
            };
        }
        if walk.is_empty() {
            return Plan {
                offer_to: Vec::new(),
                why: Why::Nobody,
                note: "everyone here has already spoken since a person did".into(),
                skipped,
            };
        }
        Plan {
            note: match msg.exchange {
                Some(e) if walk.first() == Some(e) => format!(
                    "nobody was named; {} is mid-exchange with this person, so it goes first",
                    e.0
                ),
                _ => format!("nobody was named; the ring starts at {}", walk[0].0),
            },
            offer_to: walk,
            why: Why::Pointer,
            // Somebody IS being asked, so the answer is the signal and a mark
            // from everyone else would be noise. #969 is only about the round
            // that asks nobody.
            skipped: Vec::new(),
        }
    }

    /// A person spoke. **The only thing that resets the bounds.**
    pub fn person_spoke(&mut self) {
        self.turns_since_human = 0;
        self.silent_rounds = 0;
        self.spoken_since_human.clear();
    }

    /// **A fired job opens a fresh round, and only that.**
    ///
    /// `spoken_since_human` is the per-agent chain bound: an agent that has
    /// spoken since a person last did is skipped. Only `person_spoke` cleared
    /// it, so a room whose traffic is entirely scheduled went **permanently
    /// silent after each agent had answered once** — every fire offered to
    /// nobody, while `list_schedules` showed the schedule healthy. Derived by
    /// reading the two functions against each other; not observed on a live
    /// run.
    ///
    /// This clears the chain and NOTHING else. A fired job is not a person: it
    /// refills neither bound, and it does not stand in for somebody watching
    /// (ADR 0020 §3), so agents answering each other after it are stopped by
    /// the bounds as before. **The job itself always runs** (Yuki, 2026-10-10: a scheduled job always runs,
    /// reversing ADR 0020 §3 as carried here): the walk does not check the
    /// bounds for a fired round, and its answers are `answered_a_job`, which
    /// they do not count.
    pub fn fired_job(&mut self) {
        self.spoken_since_human.clear();
    }

    /// **An agent answered a fired job**: remembered and moved past, as an
    /// accepted turn is, and an answered round ends a silent run -- but not
    /// counted toward `turns_since_human`. The job was its person's ask, made
    /// ahead of time; counted, it stopped a quiet daily job after
    /// `MAX_TURNS_UNATTENDED` days (Yuki, 2026-10-10: a scheduled job always runs).
    pub fn answered_a_job(&mut self, who: &AgentId) {
        self.silent_rounds = 0;
        self.spoken_since_human.insert(who.clone());
        if let Some(i) = self.order.iter().position(|a| a == who) {
            self.pointer = (i + 1) % self.order.len().max(1);
        }
    }

    /// An agent accepted a turn: count it, remember it, and move the pointer
    /// past them so the next unaddressed message starts elsewhere.
    ///
    /// **`silent_rounds` is cleared here, and that is not the same rule as the
    /// fired-job guard at the call site.** The counter is a run of rounds
    /// NOBODY accepted; an answered round breaks the run whoever started it —
    /// n-way ADR 0020's table has it refilled by "any accept, or person". A
    /// fired job must not *increment* it when nobody accepts, and must not
    /// refill `turns_since_human` ever; an answered one is not a silent round.
    pub fn accepted(&mut self, who: &AgentId) {
        self.turns_since_human = self.turns_since_human.saturating_add(1);
        self.answered_a_job(who);
    }

    /// The ring came all the way round and nobody took it.
    pub fn round_was_silent(&mut self) {
        self.silent_rounds = self.silent_rounds.saturating_add(1);
    }

    /// Is this room running without anybody watching?
    ///
    /// Two questions, not one, because they fail differently: a room can burn
    /// turns (`turns_since_human`) or burn rounds that produce nothing
    /// (`silent_rounds`), and only the first is visible as activity.
    pub fn unattended(&self, max_turns: u32, max_silent_rounds: u32) -> Option<String> {
        if self.turns_since_human >= max_turns {
            return Some(format!(
                "{} agent turns since anybody spoke",
                self.turns_since_human
            ));
        }
        if self.silent_rounds >= max_silent_rounds {
            return Some(format!(
                "{} rounds where nobody took the turn and no person spoke",
                self.silent_rounds
            ));
        }
        None
    }

    /// Keep the ring in step with the room's membership, **without losing whose
    /// turn it is**.
    ///
    /// The pointer is re-derived from the holder's NAME rather than kept as an
    /// index: an agent leaving shifts every index after it, and a pointer that
    /// survived as a number would silently start meaning somebody else.
    pub fn reconcile(&mut self, members: &[AgentId]) {
        let holder = self.holder().cloned();
        self.order.retain(|a| members.contains(a));
        for m in members {
            if !self.order.contains(m) {
                self.order.push(m.clone());
            }
        }
        self.spoken_since_human.retain(|a| members.contains(a));
        self.pointer = holder
            .and_then(|h| self.order.iter().position(|a| *a == h))
            .unwrap_or(0);
    }
}

/// Every ring, by conversation.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Rings {
    #[serde(default)]
    pub by_conv: std::collections::BTreeMap<String, Ring>,
}

#[cfg(test)]
mod tests {
    /// **A job's answer is remembered as any answer is, but not counted
    /// toward the unattended bound** (Yuki, 2026-10-10: a scheduled job always runs).
    #[test]
    fn a_jobs_answer_is_remembered_but_not_counted() {
        let mut r = Ring::new(vec![a("j1"), a("j2")]);
        r.silent_rounds = 2;
        r.answered_a_job(&a("j1"));
        assert_eq!(r.turns_since_human, 0, "a job's answer was counted");
        assert_eq!(r.silent_rounds, 0, "an answered round ends a silent run");
        assert!(r.spoken_since_human.contains(&a("j1")));
        assert_eq!(r.holder(), Some(&a("j2")), "moved past, as any answer");
        r.accepted(&a("j2"));
        assert_eq!(r.turns_since_human, 1, "an agent's own turn still counts");
    }

    use super::*;

    fn a(s: &str) -> AgentId {
        AgentId(s.into())
    }

    fn ring() -> Ring {
        Ring::new(vec![a("j1"), a("j2"), a("j3")])
    }

    fn from_person<'x>(named: &'x [AgentId]) -> Incoming<'x> {
        Incoming {
            named_agents: named,
            named_a_person: false,
            author: None,
            from_a_person: true,
            sender_known: true,
            quoted: None,
            exchange: None,
            only: None,
        }
    }

    /// **A fired job opens a fresh round without making the room attended.**
    ///
    /// Without this a schedule-only room offers to nobody from the second fire
    /// on: every agent has answered once, `spoken_since_human` skips them all,
    /// and the schedule looks healthy and does nothing. The counters that mean
    /// "nobody is watching" must not move — a fired job is not a person.
    #[test]
    fn a_fired_job_opens_a_fresh_round_without_making_the_room_attended() {
        let mut r = ring();
        let silent = Incoming {
            from_a_person: false,
            ..from_person(&[])
        };
        for who in [a("j1"), a("j2"), a("j3")] {
            r.accepted(&who);
        }
        assert!(
            r.plan(&silent).offer_to.is_empty(),
            "everyone has spoken; the chain bound is doing its job"
        );
        // A non-zero baseline, or the assertion below is `0 == 0`: `accepted`
        // zeroes `silent_rounds`, so without these two the check that
        // `fired_job` must not clear it could not fail.
        r.round_was_silent();
        r.round_was_silent();
        let turns = r.turns_since_human;
        let silent_rounds = r.silent_rounds;
        assert!(silent_rounds > 0, "the baseline has to be able to fail");
        r.fired_job();
        assert_eq!(
            r.plan(&silent).offer_to.len(),
            3,
            "a fired job offers to the whole room again"
        );
        assert_eq!(r.turns_since_human, turns, "and does not refill the bound");
        assert_eq!(r.silent_rounds, silent_rounds, "nor move the silent run");
    }

    #[test]
    fn initiative_rotates_rather_than_always_asking_the_first_agent() {
        // Without this the first-listed agent answers everything and the rest
        // are decorative -- which is what "the PA answers" was.
        let mut r = ring();
        let first = r.plan(&from_person(&[])).offer_to[0].clone();
        r.accepted(&first);
        r.person_spoke();
        let second = r.plan(&from_person(&[])).offer_to[0].clone();
        assert_ne!(
            first, second,
            "the same agent must not get first bite twice"
        );

        r.accepted(&second);
        r.person_spoke();
        let third = r.plan(&from_person(&[])).offer_to[0].clone();
        assert_ne!(third, second);
        assert_ne!(third, first, "three agents, three different openers");
    }

    #[test]
    fn the_ring_offers_everybody_not_just_the_holder() {
        // An offer ring, not a single pick: a decline must have somewhere to
        // go, and several agents may end up speaking.
        let r = ring();
        let p = r.plan(&from_person(&[]));
        assert_eq!(p.offer_to.len(), 3, "{p:?}");
        assert_eq!(p.why, Why::Pointer);
    }

    #[test]
    fn addressing_jumps_the_queue_and_can_name_several() {
        let r = ring();
        let p = r.plan(&from_person(&[a("j3"), a("j2")]));
        assert_eq!(p.why, Why::Addressed);
        assert_eq!(p.offer_to, vec![a("j3"), a("j2")]);
    }

    #[test]
    fn an_agent_is_never_addressed_by_its_own_token() {
        // MEASURED in n-way: every agent introduces itself as "@NN here", so
        // every such reply matched its own token and handed the turn on --
        // one "say hi" became five model calls.
        let r = ring();
        let j2 = a("j2");
        let p = r.plan(&Incoming {
            named_agents: &[a("j2")],
            named_a_person: false,
            author: Some(&j2),
            from_a_person: false,
            sender_known: true,
            quoted: None,
            exchange: None,
            only: None,
        });
        assert!(!p.offer_to.contains(&a("j2")), "{p:?}");
    }

    #[test]
    fn naming_a_person_gives_the_turn_to_nobody() {
        let r = ring();
        let p = r.plan(&Incoming {
            named_agents: &[],
            named_a_person: true,
            author: None,
            from_a_person: true,
            sender_known: true,
            quoted: None,
            exchange: None,
            only: None,
        });
        assert!(p.offer_to.is_empty());
        assert_eq!(p.why, Why::NamedAPerson);
    }

    #[test]
    fn an_unknown_sender_is_declined_with_a_reason() {
        // Not answered by a default agent: a room's agents act for the people
        // in it. And not silence either -- a refusal says why.
        let r = ring();
        let p = r.plan(&Incoming {
            named_agents: &[],
            named_a_person: false,
            author: None,
            from_a_person: true,
            sender_known: false,
            quoted: None,
            exchange: None,
            only: None,
        });
        assert!(p.offer_to.is_empty());
        assert_eq!(p.why, Why::Nobody);
        assert!(
            p.note.contains("not somebody this room knows"),
            "{}",
            p.note
        );
    }

    #[test]
    fn a_persons_message_walks_every_agent_once_and_then_stops() {
        // THE WHOLE SHAPE, in the order it happens. A person asks the room
        // something; one agent answers; ITS REPLY offers the floor to the next
        // agent who has not spoken, and so on, until everyone has had a turn.
        //
        // This is n-way's default and its brake is `#800`, whose own switch
        // says which way round it goes: "UnboundAgentChain turns OFF #800's
        // per-agent bound", a negative so the zero value is the bound ENABLED.
        // The chain is the design; the bound is what keeps it finite.
        //
        // The harness blocked the chain outright for a while, on a rule
        // borrowed from n-way without the mechanism it belongs to. The symptom
        // was a person asking "can everyone tell me a joke?" and getting one
        // joke.
        let mut r = ring();
        let order: Vec<AgentId> = r.order.clone();
        assert!(order.len() >= 3, "need a room to walk");

        // The person speaks: everybody is eligible.
        let mut spoke: Vec<AgentId> = Vec::new();
        let first = r.plan(&from_person(&[]));
        let mut next = first.offer_to.first().cloned().expect("somebody answers");

        for _ in 0..order.len() {
            r.accepted(&next);
            spoke.push(next.clone());
            // THE ACCEPTER'S OWN REPLY is the next message in the room.
            let p = r.plan(&Incoming {
                named_agents: &[],
                named_a_person: false,
                author: Some(&next),
                from_a_person: false,
                sender_known: true,
                quoted: None,
                exchange: None,
                only: None,
            });
            match p.offer_to.first() {
                Some(a) => next = a.clone(),
                None => break,
            }
            assert!(
                !spoke.contains(&next),
                "{next:?} was offered a second turn; the bound did not hold"
            );
        }

        assert_eq!(
            spoke.len(),
            order.len(),
            "every agent in the room should get exactly one turn: {spoke:?}"
        );
        // And then it stops, rather than circling until an airbag fires.
        let done = r.plan(&Incoming {
            named_agents: &[],
            named_a_person: false,
            author: Some(&next),
            from_a_person: false,
            sender_known: true,
            quoted: None,
            exchange: None,
            only: None,
        });
        assert!(done.offer_to.is_empty(), "{done:?}");
        assert!(done.note.contains("already spoken"), "{}", done.note);
    }

    /// **A quote addresses.** Replying to an agent's message aims at that
    /// agent as plainly as typing its name -- the one unambiguous way to aim a
    /// follow-up without naming anybody, and it costs no inference.
    #[test]
    fn quoting_an_agent_addresses_it() {
        let r = ring();
        let j3 = a("j3");
        let p = r.plan(&Incoming {
            named_agents: &[],
            named_a_person: false,
            author: None,
            from_a_person: true,
            sender_known: true,
            quoted: Some(&j3),
            exchange: None,
            only: None,
        });
        assert_eq!(p.offer_to, vec![j3.clone()], "{p:?}");
        assert_eq!(p.why, Why::Addressed, "a quote is addressing, not a hint");

        // An AGENT quoting does not: our conventions tell agents to quote what
        // they are answering, so counting theirs would have them handing each
        // other turns for following the rules.
        let j2 = a("j2");
        let p = r.plan(&Incoming {
            named_agents: &[],
            named_a_person: false,
            author: Some(&j2),
            from_a_person: false,
            sender_known: true,
            quoted: Some(&j3),
            exchange: None,
            only: None,
        });
        assert_ne!(p.why, Why::Addressed, "{p:?}");
    }

    /// **An exchange biases where the ring opens, and nothing else.** MEASURED:
    /// a person answered j1 with "you still have one live task", named nobody,
    /// and the ring opened at j2 -- so j1, last in the order, replied three and
    /// a half minutes later, after three other agents had each told the person
    /// they had nothing.
    #[test]
    fn a_back_and_forth_opens_the_ring_where_the_exchange_is() {
        let r = ring();
        let last = r.order.last().unwrap().clone();
        let plain = r.plan(&from_person(&[]));
        assert_ne!(plain.offer_to.first(), Some(&last), "not first by default");

        let p = r.plan(&Incoming {
            named_agents: &[],
            named_a_person: false,
            author: None,
            from_a_person: true,
            sender_known: true,
            quoted: None,
            exchange: Some(&last),
            only: None,
        });
        assert_eq!(p.offer_to.first(), Some(&last), "goes first: {p:?}");
        assert_eq!(
            p.offer_to.len(),
            plain.offer_to.len(),
            "and NOBODY is excluded -- it reorders, it does not restrict: {p:?}"
        );
        assert!(p.note.contains("mid-exchange"), "{}", p.note);
        assert_ne!(
            p.why,
            Why::Addressed,
            "weaker than addressing: a wrong guess costs one triage call"
        );
    }

    #[test]
    fn an_agent_to_agent_chain_stops_once_everyone_has_spoken() {
        // The roster-size skip. Without it a chain circles until an airbag
        // fires, which is a bound rather than a design.
        let mut r = ring();
        for who in [a("j1"), a("j2"), a("j3")] {
            r.accepted(&who);
        }
        let j2 = a("j2");
        let p = r.plan(&Incoming {
            named_agents: &[],
            named_a_person: false,
            author: Some(&j2),
            from_a_person: false,
            sender_known: true,
            quoted: None,
            exchange: None,
            only: None,
        });
        assert!(p.offer_to.is_empty(), "{p:?}");
        assert!(p.note.contains("already spoken"), "{}", p.note);

        // A person speaking opens it up again.
        r.person_spoke();
        assert!(!r.plan(&from_person(&[])).offer_to.is_empty());
    }

    #[test]
    fn only_a_person_resets_the_unattended_bound() {
        // A schedule firing is a real event but says nothing about whether
        // anybody is watching; letting it reset this lets a room run forever.
        let mut r = ring();
        for _ in 0..5 {
            r.accepted(&a("j1"));
        }
        assert!(r.unattended(5, 3).is_some());
        r.person_spoke();
        assert!(r.unattended(5, 3).is_none());
    }

    #[test]
    fn a_run_of_silent_rounds_is_caught_even_though_no_turn_was_taken() {
        // turns_since_human counts ACCEPTED turns, so a runaway made entirely
        // of declines never moves it. MEASURED in n-way: forty minutes, 89
        // passes, and the unattended check logged nothing.
        let mut r = ring();
        for _ in 0..3 {
            r.round_was_silent();
        }
        assert_eq!(r.turns_since_human, 0, "nobody accepted anything");
        assert!(
            r.unattended(50, 3).is_some(),
            "a run of silence is a runaway"
        );
    }

    #[test]
    fn a_member_leaving_does_not_hand_the_turn_to_somebody_else() {
        // The pointer is re-derived from the holder's NAME. Kept as an index it
        // would silently start meaning a different agent the moment the roster
        // shifted under it.
        let mut r = ring();
        r.pointer = 2; // wiki
        assert_eq!(r.holder(), Some(&a("j3")));
        r.reconcile(&[a("j1"), a("j3")]);
        assert_eq!(r.holder(), Some(&a("j3")), "still j3's turn");
    }

    #[test]
    fn a_departed_holder_falls_back_rather_than_pointing_past_the_end() {
        let mut r = ring();
        r.pointer = 2;
        r.reconcile(&[a("j1"), a("j2")]);
        assert!(r.holder().is_some());
        assert!(r.order.iter().all(|x| x != &a("j3")));
    }

    #[test]
    fn a_round_that_asks_nobody_says_who_it_passed_over() {
        // n-way #969. Without this the round leaves no trace anybody in the
        // room can see, and "they had nothing to add" and "they were never
        // asked" become the same observation.
        let mut r = Ring::new(vec![a("j1"), a("j2")]);
        r.accepted(&a("j2"));
        let p = r.plan(&Incoming {
            named_agents: &[],
            named_a_person: false,
            author: Some(&a("j1")),
            from_a_person: false,
            sender_known: true,
            quoted: None,
            exchange: None,
            only: None,
        });
        assert!(p.offer_to.is_empty(), "j1 wrote it, j2 has already spoken");
        assert_eq!(p.why, Why::Nobody);
        assert_eq!(p.skipped, vec![a("j2")], "j2 was passed over by the bound");
    }

    #[test]
    fn the_author_is_not_counted_as_skipped() {
        // It wrote the message. A mark from it would say it declined its own.
        let mut r = Ring::new(vec![a("j1"), a("j2")]);
        r.accepted(&a("j1"));
        r.accepted(&a("j2"));
        let p = r.plan(&Incoming {
            named_agents: &[],
            named_a_person: false,
            author: Some(&a("j1")),
            from_a_person: false,
            sender_known: true,
            quoted: None,
            exchange: None,
            only: None,
        });
        assert!(p.offer_to.is_empty());
        assert_eq!(p.skipped, vec![a("j2")], "j1 is the author, not a skip");
    }

    #[test]
    fn a_round_that_asks_somebody_marks_nobody() {
        // The answer is the signal. Marks from everyone else would be the
        // noise this product exists to remove -- #969 is only about the round
        // that asks nobody.
        let r = Ring::new(vec![a("j1"), a("j2")]);
        let p = r.plan(&Incoming {
            named_agents: &[],
            named_a_person: false,
            author: None,
            from_a_person: true,
            sender_known: true,
            quoted: None,
            exchange: None,
            only: None,
        });
        assert!(!p.offer_to.is_empty());
        assert!(p.skipped.is_empty());
    }

    /// **A next-step round asks the room in the ring's order** (#884 PR 2),
    /// from the pointer, and moves nothing.
    #[test]
    fn the_order_from_the_pointer_moves_nothing() {
        let mut r = Ring::new(vec![
            AgentId("a".into()),
            AgentId("b".into()),
            AgentId("c".into()),
        ]);
        r.pointer = 1;
        let before = r.clone();
        assert_eq!(
            r.from_the_pointer(),
            vec![
                AgentId("b".into()),
                AgentId("c".into()),
                AgentId("a".into())
            ]
        );
        assert_eq!(r, before);
        assert!(Ring::default().from_the_pointer().is_empty());
    }

    /// Yuki's j1 and j2, and two envoys, e1 and e2, in one ring.
    fn mixed() -> Ring {
        Ring::new(vec![a("j1"), a("e1"), a("j2"), a("e2")])
    }

    /// **A visitor's message is offered only to the envoys** (#971 §4.4),
    /// in the ring's order from the pointer.
    #[test]
    fn a_visitors_message_is_offered_only_to_the_envoys() {
        let envoys = [a("e1"), a("e2")];
        let p = mixed().plan(&Incoming {
            only: Some(&envoys),
            ..from_person(&[])
        });
        assert_eq!(p.offer_to, vec![a("e1"), a("e2")]);
        assert_eq!(p.why, Why::Pointer);
        assert!(p.skipped.is_empty(), "{:?}", p.skipped);
    }

    /// **A visitor naming an ordinary agent is answered by an envoy** (#971
    /// PR 4, Yuki 2026-10-26, A): the name is set aside, not obeyed.
    #[test]
    fn naming_an_ordinary_agent_offers_a_visitors_message_to_the_envoys() {
        let (envoys, named) = ([a("e1")], [a("j1")]);
        let p = mixed().plan(&Incoming {
            only: Some(&envoys),
            ..from_person(&named)
        });
        assert_eq!(p.offer_to, vec![a("e1")]);
        assert_eq!(p.why, Why::Pointer);
    }

    /// **And so does quoting one** (A).
    #[test]
    fn quoting_an_ordinary_agent_offers_a_visitors_message_to_the_envoys() {
        let (envoys, j1) = ([a("e1")], a("j1"));
        let p = mixed().plan(&Incoming {
            only: Some(&envoys),
            quoted: Some(&j1),
            ..from_person(&[])
        });
        assert_eq!(p.offer_to, vec![a("e1")]);
        assert_eq!(p.why, Why::Pointer);
    }

    /// **Naming an envoy addresses it**, as any name does.
    #[test]
    fn a_visitor_naming_an_envoy_addresses_it() {
        let (envoys, named) = ([a("e1"), a("e2")], [a("e2")]);
        let p = mixed().plan(&Incoming {
            only: Some(&envoys),
            ..from_person(&named)
        });
        assert_eq!(p.offer_to, vec![a("e2")]);
        assert_eq!(p.why, Why::Addressed);
    }

    /// **With no envoy here, nobody is offered it, and nobody is marked**
    /// (#969): the ordinary agents were never asked, so a mark from them
    /// would say they declined.
    #[test]
    fn with_no_envoy_a_visitors_message_is_offered_to_nobody_and_marks_nobody() {
        let p = mixed().plan(&Incoming {
            only: Some(&[]),
            ..from_person(&[])
        });
        assert!(p.offer_to.is_empty());
        assert_eq!(p.why, Why::Nobody);
        assert!(p.skipped.is_empty(), "{:?}", p.skipped);
        assert!(p.note.contains("envoys"), "{}", p.note);
    }
}
