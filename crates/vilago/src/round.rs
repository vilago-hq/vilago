//! **What a round has settled so far, and what each step of its walk does
//! next** (#685, stage 3).
//!
//! `walk_the_room` offers the round's candidates one at a time, and five
//! things one turn settles change what the next turn does: whether the round
//! asks everyone, whether it has one answer, where the chorus takes over, who
//! has answered and on which message, and whether the message's rows are up.
//! They are kept here, with the rules that read and write them, so each rule
//! is a unit test. Everything that touches an account -- the hand-off, the
//! marks, the turns, the sends, the timeline -- stays in the walk.

use crate::pass::opens_with;
use crate::pass::triage_declined;
use crate::pass::EVERYONE_TOKEN;
use vilago_core::AgentId;
use vilago_core::Instance;

/// One round's walk, as plain data.
pub(crate) struct Round {
    /// How many candidates the round was offered to.
    count: usize,
    /// A one-to-one: the agent in it answers, and triage has nothing to ask.
    direct: bool,
    /// No per-agent triage: a one-to-one, or the reading routed the round.
    routed: bool,
    /// **Settled by a triage that answered EVERYONE.** See `OPENING_QUESTION`.
    /// Once the round asks each agent for its OWN answer, asking the rest
    /// whether it is theirs is a model call apiece to reach a conclusion
    /// already reached. MEASURED on "everyone tell me a joke": four triage
    /// calls took 52.3s of a 78.2s round and not one declined, while n-way
    /// answered the same request in 60s with no triage phase at all.
    everyone: bool,
    /// **Known to have one answer**, which is not the same as "not known to ask
    /// everyone". Set only when the opening triage TOOK its turn without saying
    /// EVERYONE -- it read the question and chose not to. An opening agent that
    /// PASSES never answers the question at all, so the round stays unclassified
    /// and the rest of the walk gets the general rule: telling a later agent
    /// "this has one answer" on the strength of a classification nobody made
    /// would silence a joke round.
    one_answer: bool,
    /// Where the chorus takes over: the index AFTER the agent whose triage said
    /// EVERYONE, or 0 when the reading said everyone. Never an agent the ring
    /// has already walked, which is why it is a position and not a flag: the
    /// word appears in the pass rule too, so a later agent can say it
    /// spontaneously, and the chorus must not re-run the ones already done.
    chorus_from: Option<usize>,
    /// Everyone who answered, in the order they did. A list rather than the
    /// first, because the walk does not stop at one.
    accepted: Vec<AgentId>,
    /// The last message the round put in the room: where the next agent's mark
    /// goes, and where the closing marks go.
    closed_on: Option<String>,
    /// Whether the message's rows are up: once per message, by the first agent
    /// to answer it. See `raise_the_rows`.
    rows_raised: bool,
}

/// What a candidate's triage is.
#[derive(Debug, PartialEq)]
pub(crate) enum Triage {
    /// No call: the agent takes its turn whatever it would have said, for this
    /// reason.
    Skip(&'static str),
    /// Asked, with what `Phase::Triage` is told.
    Ask {
        /// One candidate: nobody to fall through to.
        alone: bool,
        /// The first of several: asked what kind of message this is.
        opening: bool,
        /// Who has already answered a round with one answer, so the agent can
        /// check what it was about to say against what they said.
        answered: Option<Vec<AgentId>>,
    },
}

/// What a triage reply settled.
#[derive(Debug, PartialEq)]
pub(crate) enum Triaged {
    /// Not this agent's: its turn ends here.
    Pass,
    /// It takes its turn. `asks_everyone` when its reply opened with
    /// EVERYONE, which hands the rest of the round to the chorus.
    Take { asks_everyone: bool },
}

impl Round {
    pub(crate) fn new(
        count: usize,
        direct: bool,
        routed: bool,
        chorus_start: Option<usize>,
    ) -> Self {
        Round {
            count,
            direct,
            routed,
            everyone: false,
            one_answer: false,
            chorus_from: chorus_start,
            accepted: Vec::new(),
            closed_on: None,
            rows_raised: false,
        }
    }

    /// Whether the `nth` candidate is walked, rather than left to the chorus.
    pub(crate) fn walks(&self, nth: usize) -> bool {
        !self.chorus_from.is_some_and(|from| nth >= from)
    }

    /// What the `nth` candidate's triage is.
    pub(crate) fn triage(&self, nth: usize) -> Triage {
        if self.everyone || self.routed {
            return Triage::Skip(if self.direct {
                "a one-to-one has only this agent in it"
            } else if self.routed {
                "the reading routed it here"
            } else {
                "the round asks everyone"
            });
        }
        Triage::Ask {
            alone: self.count < 2,
            opening: nth == 0 && self.count > 1,
            answered: (self.one_answer && !self.accepted.is_empty()).then(|| self.accepted.clone()),
        }
    }

    /// What the `nth` candidate's triage settled. `reply` is `None` when the
    /// call failed, which is not a pass: the agent is given the turn, as it
    /// would have been had triage said nothing. A skipped triage is `Some("")`.
    pub(crate) fn triaged(&mut self, nth: usize, reply: Option<&str>) -> Triaged {
        let asks_everyone = reply.is_some_and(|r| opens_with(r, EVERYONE_TOKEN));
        let declined = reply.is_some_and(triage_declined);
        if nth == 0 && reply.is_some() && !declined {
            self.one_answer = !asks_everyone;
        }
        if asks_everyone {
            self.everyone = true;
            self.chorus_from = Some(nth + 1);
        }
        if declined {
            Triaged::Pass
        } else {
            Triaged::Take { asks_everyone }
        }
    }

    /// `agent`'s answer reached the room as `on`, its Message-ID. Empty when
    /// it could not be read back, and then the round's last message is
    /// unchanged.
    pub(crate) fn delivered(&mut self, agent: &AgentId, on: String) {
        self.accepted.push(agent.clone());
        if !on.is_empty() {
            self.closed_on = Some(on);
        }
    }

    /// **Whether this agent raises the message's rows now**: it took the turn
    /// (`answered`, whether or not its reply reached the room) and nobody has
    /// raised them. Once per message.
    pub(crate) fn raises_rows(&mut self, answered: bool) -> bool {
        let now = answered && !self.rows_raised;
        self.rows_raised |= now;
        now
    }

    /// Where the chorus takes over, if it does.
    pub(crate) fn chorus_from(&self) -> Option<usize> {
        self.chorus_from
    }

    /// **The chorus's answers**, `sung[i]` for `rest[i]`: each that answered,
    /// with the Message-ID it went out as. Recorded in RING order, not the
    /// order they finished: the pointer lands past the LAST to answer, and
    /// "last" has to mean something stable or the next round opens wherever
    /// the providers happened to finish. Returns the first that answered when
    /// the rows are still to raise -- it raises them and starts its work.
    pub(crate) fn chorus_sang<'a>(
        &mut self,
        rest: &'a [Instance],
        sung: Vec<Option<String>>,
    ) -> Option<&'a Instance> {
        let mut first = None;
        for (a, on) in rest.iter().zip(sung) {
            if let Some(on) = on {
                self.accepted.push(a.agent.clone());
                self.closed_on = Some(on);
                first.get_or_insert(a);
            }
        }
        first.filter(|_| !self.rows_raised)
    }

    /// Everyone who answered, in order.
    pub(crate) fn accepted(&self) -> &[AgentId] {
        &self.accepted
    }

    /// The last message the round put in the room.
    pub(crate) fn closed_on(&self) -> Option<&str> {
        self.closed_on.as_deref()
    }
}

/// **The window a triage call reads: the last `messages` things said in
/// `tail`**, with everything between them.
///
/// Counted in MESSAGES, not entries, which is `conversation_tail`'s own rule:
/// the timeline is mostly `Decision` records, the prompt renders only `Said`,
/// and slicing raw entries would hand triage three messages in a room where a
/// work turn just made nine tool calls. Cut from the answer's own tail, so the
/// two windows cannot land on different tips mid-round.
pub(crate) fn triage_window(tail: &[vilago_core::Event], messages: usize) -> &[vilago_core::Event] {
    let from = tail
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e.kind, vilago_core::EventKind::Said { .. }))
        .map(|(i, _)| i)
        .rev()
        .nth(messages.saturating_sub(1))
        .unwrap_or(0);
    &tail[from..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::general_tests::fixtures::an_instance;
    use crate::pass::PASS_TOKEN;

    fn a(s: &str) -> AgentId {
        AgentId(s.into())
    }

    fn group(count: usize) -> Round {
        Round::new(count, false, false, None)
    }

    #[test]
    fn a_routed_round_skips_triage_and_says_why() {
        assert_eq!(
            Round::new(1, true, true, None).triage(0),
            Triage::Skip("a one-to-one has only this agent in it")
        );
        assert_eq!(
            Round::new(3, false, true, None).triage(1),
            Triage::Skip("the reading routed it here")
        );
        let mut r = group(3);
        assert!(matches!(r.triage(0), Triage::Ask { .. }));
        r.triaged(0, Some(EVERYONE_TOKEN));
        assert_eq!(r.triage(1), Triage::Skip("the round asks everyone"));
    }

    #[test]
    fn only_the_first_of_several_is_asked_what_kind_of_message_it_is() {
        let r = group(3);
        assert_eq!(
            r.triage(0),
            Triage::Ask {
                alone: false,
                opening: true,
                answered: None
            }
        );
        assert_eq!(
            r.triage(1),
            Triage::Ask {
                alone: false,
                opening: false,
                answered: None
            }
        );
        assert_eq!(
            group(1).triage(0),
            Triage::Ask {
                alone: true,
                opening: false,
                answered: None
            }
        );
    }

    /// **The opening triage that takes its turn settles a one-answer
    /// round**, and later agents are told who has answered it.
    #[test]
    fn a_one_answer_round_tells_later_agents_who_answered() {
        let mut r = group(3);
        assert_eq!(
            r.triaged(0, Some("")),
            Triaged::Take {
                asks_everyone: false
            }
        );
        r.delivered(&a("j1"), "m1@x".into());
        assert!(
            matches!(r.triage(1), Triage::Ask { answered: Some(ref who), .. } if who == &[a("j1")])
        );
    }

    /// **An opening pass classifies nothing**, so nobody later is told the
    /// round has one answer; a failed triage is not a pass, and classifies
    /// nothing either.
    #[test]
    fn a_pass_or_a_failure_at_the_opening_classifies_nothing() {
        for opening in [Some(PASS_TOKEN), None] {
            let mut r = group(3);
            let got = r.triaged(0, opening);
            assert_eq!(
                got,
                if opening.is_some() {
                    Triaged::Pass
                } else {
                    Triaged::Take {
                        asks_everyone: false,
                    }
                }
            );
            r.triaged(1, Some(""));
            r.delivered(&a("j2"), "m2@x".into());
            assert!(
                matches!(r.triage(2), Triage::Ask { answered: None, .. }),
                "{opening:?}"
            );
        }
    }

    /// **EVERYONE hands the rest to the chorus**, from the agent AFTER the one
    /// that said it, wherever in the walk it was said.
    #[test]
    fn everyone_hands_the_rest_of_the_round_to_the_chorus() {
        let mut r = group(4);
        r.triaged(0, Some(""));
        assert_eq!(
            r.triaged(1, Some(&format!("{EVERYONE_TOKEN} a joke each"))),
            Triaged::Take {
                asks_everyone: true
            }
        );
        assert_eq!(r.chorus_from(), Some(2));
        assert!(r.walks(1) && !r.walks(2) && !r.walks(3));
        assert!(Round::new(3, false, true, Some(0)).chorus_from() == Some(0));
        assert!(!Round::new(3, false, true, Some(0)).walks(0));
    }

    /// **The rows go up once, after the first answer**, whether or not its
    /// reply reached the room.
    #[test]
    fn the_rows_are_raised_once_by_the_first_to_answer() {
        let mut r = group(3);
        assert!(!r.raises_rows(false), "a pass or a failure raises nothing");
        assert!(r.raises_rows(true));
        assert!(!r.raises_rows(true), "once per message");
    }

    #[test]
    fn an_answer_is_recorded_and_the_last_message_moves_only_when_known() {
        let mut r = group(3);
        r.delivered(&a("j1"), "m1@x".into());
        r.delivered(&a("j2"), String::new());
        assert_eq!(r.accepted(), [a("j1"), a("j2")]);
        assert_eq!(r.closed_on(), Some("m1@x"));
    }

    /// **The chorus is recorded in ring order**, and its first answerer raises
    /// the rows only when the walk has not.
    #[test]
    fn the_chorus_is_recorded_in_ring_order_and_its_first_raises_the_rows() {
        let rest = [
            an_instance("yuki", "j2"),
            an_instance("yuki", "j3"),
            an_instance("yuki", "j4"),
        ];
        let mut r = Round::new(4, false, true, Some(1));
        let first = r.chorus_sang(&rest, vec![None, Some("m3@x".into()), Some("m4@x".into())]);
        assert_eq!(first.map(|i| i.agent.0.as_str()), Some("j3"));
        assert_eq!(r.accepted(), [a("j3"), a("j4")]);
        assert_eq!(r.closed_on(), Some("m4@x"));

        let mut r = group(4);
        assert!(r.raises_rows(true));
        assert!(
            r.chorus_sang(&rest, vec![Some("m2@x".into()), None, None])
                .is_none(),
            "the walk already raised them"
        );
    }

    fn said(n: u64) -> vilago_core::Event {
        vilago_core::Event {
            seq: n,
            at: 0,
            conv: vilago_core::ConvId("crew".into()),
            actor: vilago_core::Actor::Harness,
            cause: None,
            kind: vilago_core::EventKind::Said {
                parts: vec![vilago_core::event::Part::text("hi")],
                msg: None,
                via: None,
            },
        }
    }

    fn noted(n: u64) -> vilago_core::Event {
        vilago_core::Event {
            kind: vilago_core::EventKind::Decision {
                what: "noted".into(),
                reason: String::new(),
            },
            ..said(n)
        }
    }

    /// **Counted in messages, not entries**: two messages with records
    /// between and after them are the last two messages and everything after.
    #[test]
    fn the_triage_window_counts_messages_not_entries() {
        let tail = [
            said(1),
            noted(2),
            said(3),
            noted(4),
            noted(5),
            said(6),
            noted(7),
        ];
        let got: Vec<u64> = triage_window(&tail, 2).iter().map(|e| e.seq).collect();
        assert_eq!(got, [3, 4, 5, 6, 7]);
        assert_eq!(
            triage_window(&tail, 10).len(),
            tail.len(),
            "fewer than asked"
        );
    }
}
