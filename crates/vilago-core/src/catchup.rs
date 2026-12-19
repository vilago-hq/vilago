//! **What a conversation said between two points**, picked and bounded the
//! way every catch-up sends it.
//!
//! Two callers, one rule. The rows step is handed what was said since the last
//! time rows were raised in a conversation (#293), and an answer turn is handed
//! what was said since that agent last answered there (#295). Both exist for
//! the same measured reason: a burst is coalesced so only its newest message
//! drives a turn, and the ones before it reached no model call that could act
//! on them. MEASURED 2026-09-24: seq 48 of j2's 1:1, the first of two messages
//! typed together, never reached its stored conversation. Design:
//! `docs/designs/2026-09-24-memory-and-awareness-lld.md` §4.
//!
//! **The filters are the ones `conversation_tail` and `history_for` already
//! apply, and no others**, so what a catch-up leaves out is what the window
//! leaves out: at most one fired job, at most [`CALL_UTTERANCES`] things said
//! on a call, nothing retracted, and an agent's reply counted once rather than
//! again when its mail copy comes back.

use crate::event::{Actor, Event, EventKind};
use crate::ids::InstanceKey;

/// At most this many lines are sent.
pub const MAX_LINES: usize = 30;
/// And at most this many characters in all.
pub const MAX_CHARS: usize = 6_000;
/// And no single line longer than this, or one pasted log would leave room for
/// nothing else.
pub const LINE_CHARS: usize = 600;
/// Things said on a call, the same bound `conversation_tail` keeps
/// (`CALL_IN_TAIL`): a call is dozens of short utterances.
pub const CALL_UTTERANCES: usize = 6;

/// The conversational events strictly after `after` and strictly before
/// `before`, oldest first.
///
/// `events` should be the conversation's whole timeline, or at least
/// everything from `after` on, because a retraction written after `before`
/// still covers what it names.
///
/// `me`, when given, leaves out that agent's own replies: they are already in
/// the conversation it keeps.
pub fn between(events: &[Event], after: u64, before: u64, me: Option<&InstanceKey>) -> Vec<Event> {
    let gone = crate::event::retracted(events);
    let here = crate::event::arrived(events);
    let mut spoken: std::collections::HashSet<(InstanceKey, String)> =
        std::collections::HashSet::new();
    let mut picked: Vec<Event> = Vec::new();
    for e in events {
        // An agent's reply is recorded as it is made; its mail copy arrives
        // later as a `Said`. The reply may be older than `after`, and its copy
        // inside the range, so every reply is noted, not only the picked ones.
        if let EventKind::TurnOutcome {
            instance,
            reply: Some(r),
            ok: true,
            ..
        } = &e.kind
        {
            spoken.insert((instance.clone(), r.clone()));
        }
        if e.seq <= after || e.seq >= before || gone.contains(&e.seq) {
            continue;
        }
        if !e.kind.is_conversation() {
            continue;
        }
        if let Some(me) = me {
            let mine = match (&e.actor, &e.kind) {
                (_, EventKind::TurnOutcome { instance, .. }) => instance == me,
                (Actor::Agent { instance }, _) => instance == me,
                _ => false,
            };
            if mine {
                continue;
            }
        }
        // Only a `Said` against an earlier reply from the SAME agent, never
        // against another `Said`: a person or an agent legitimately says the
        // same thing twice, and dropping that deletes conversation.
        if let (Actor::Agent { instance }, EventKind::Said { parts, msg, .. }) = (&e.actor, &e.kind)
        {
            let said = crate::event::what_was_said_knowing(
                parts,
                msg.as_ref().and_then(|m| here.get(&m.rfc724)),
            );
            if spoken.contains(&(instance.clone(), said)) {
                continue;
            }
        }
        picked.push(e.clone());
    }

    // At most the newest fired job, and the newest few call utterances --
    // counted from the newest end, so what is kept is the most recent.
    let mut fired = 0usize;
    let mut call = 0usize;
    let mut keep = vec![true; picked.len()];
    for (i, e) in picked.iter().enumerate().rev() {
        if e.is_call_utterance() {
            call += 1;
            keep[i] = call <= CALL_UTTERANCES;
            continue;
        }
        if matches!(e.kind, EventKind::Fired { .. }) {
            fired += 1;
            keep[i] = fired <= 1;
        }
    }
    picked
        .into_iter()
        .zip(keep)
        .filter_map(|(e, k)| k.then_some(e))
        .collect()
}

/// Lines within the bounds, and what was left out to fit.
#[derive(Clone, Debug, PartialEq)]
pub struct Capped {
    /// Oldest first, each at most [`LINE_CHARS`].
    pub lines: Vec<String>,
    /// How many older lines were left out.
    pub dropped: usize,
    /// When the left-out lines were said, oldest and newest.
    pub dropped_span: Option<(u64, u64)>,
}

impl Capped {
    /// Nothing to send.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.dropped == 0
    }

    /// **Never let a trimmed catch-up look whole** -- the sentence that says
    /// what was left out, and when, or `None` when nothing was. `when` formats a
    /// timeline `at`.
    pub fn dropped_notice(&self, when: impl Fn(u64) -> String) -> Option<String> {
        let (from, to) = self.dropped_span?;
        let span = if when(from) == when(to) {
            when(from)
        } else {
            format!("{}–{}", when(from), when(to))
        };
        let (s, verb) = if self.dropped == 1 {
            ("", "is")
        } else {
            ("s", "are")
        };
        Some(format!(
            "[{} earlier message{s} here {verb} not shown, {span} -- search_room finds them]",
            self.dropped
        ))
    }
}

/// Keeps the newest `(at, line)` pairs that fit [`MAX_LINES`] and
/// [`MAX_CHARS`], each clipped to [`LINE_CHARS`]. `lines` is oldest first.
pub fn cap(lines: Vec<(u64, String)>) -> Capped {
    let clipped: Vec<(u64, String)> = lines
        .into_iter()
        .map(|(at, l)| (at, crate::text::clip(&l, LINE_CHARS)))
        .collect();
    let mut total = 0usize;
    let mut first_kept = clipped.len();
    for (i, (_, l)) in clipped.iter().enumerate().rev() {
        let n = l.chars().count() + 1;
        if clipped.len() - i > MAX_LINES || total + n > MAX_CHARS {
            break;
        }
        total += n;
        first_kept = i;
    }
    let (dropped, kept) = clipped.split_at(first_kept);
    Capped {
        lines: kept.iter().map(|(_, l)| l.clone()).collect(),
        dropped: dropped.len(),
        dropped_span: match (dropped.first(), dropped.last()) {
            (Some(a), Some(b)) => Some((a.0, b.0)),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{MsgRef, Part};
    use crate::ids::{AccountId, ChatKey, ConvId};

    fn ev(seq: u64, actor: Actor, kind: EventKind) -> Event {
        Event {
            seq,
            at: 1_000 + seq,
            conv: ConvId("c".into()),
            actor,
            cause: None,
            kind,
        }
    }
    fn yuki() -> Actor {
        Actor::Person {
            address: "yuki@x".into(),
            key: None,
        }
    }
    fn ann() -> Actor {
        Actor::Person {
            address: "ann@x".into(),
            key: None,
        }
    }
    fn j1() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }
    fn said(s: &str) -> EventKind {
        EventKind::Said {
            parts: vec![Part::text(s)],
            msg: Some(MsgRef {
                rfc724: format!("<{s}@x>"),
                seen_at: ChatKey::new(AccountId(1), 7),
                local_id: 1,
            }),
            via: None,
        }
    }
    fn uttered(s: &str) -> EventKind {
        EventKind::Said {
            parts: vec![Part::text(s)],
            msg: None,
            via: None,
        }
    }
    fn text_of(e: &Event) -> String {
        match &e.kind {
            EventKind::Said { parts, .. } => crate::event::what_was_said_knowing(parts, None),
            EventKind::TurnOutcome { reply, .. } => reply.clone().unwrap_or_default(),
            EventKind::Fired { prompt, .. } => prompt.clone(),
            _ => String::new(),
        }
    }
    fn texts(v: &[Event]) -> Vec<String> {
        v.iter().map(text_of).collect()
    }

    /// **The measured shape**: two messages typed together, the second drove
    /// the turn. The first is the one that reached nothing.
    #[test]
    fn the_first_message_of_a_burst_is_between_the_cursor_and_the_one_that_drove() {
        let log = vec![
            ev(46, yuki(), said("as a test can you run cargo --version")),
            ev(
                48,
                yuki(),
                said("and then cargo metadata in the vilago repo?"),
            ),
            ev(49, yuki(), said("can you also clone deltachat-core-rust")),
        ];
        assert_eq!(
            texts(&between(&log, 46, 49, None)),
            vec!["and then cargo metadata in the vilago repo?"]
        );
    }

    #[test]
    fn the_bounds_are_exclusive_at_both_ends() {
        let log = vec![
            ev(1, yuki(), said("a")),
            ev(2, yuki(), said("b")),
            ev(3, yuki(), said("c")),
        ];
        assert_eq!(texts(&between(&log, 1, 3, None)), vec!["b"]);
        assert!(between(&log, 2, 3, None).is_empty());
    }

    #[test]
    fn what_is_not_conversation_is_left_out() {
        let log = vec![
            ev(
                2,
                Actor::Harness,
                EventKind::Decision {
                    what: "ran a tool".into(),
                    reason: "because".into(),
                },
            ),
            ev(3, ann(), said("real")),
        ];
        assert_eq!(texts(&between(&log, 0, 10, None)), vec!["real"]);
    }

    /// Unsent is unsent: a retraction written AFTER the range still covers
    /// what it names.
    #[test]
    fn a_retracted_message_is_not_sent_even_when_the_retraction_is_later() {
        let log = vec![
            ev(2, yuki(), said("oops, wrong chat")),
            ev(3, ann(), said("kept")),
            ev(
                9,
                Actor::Harness,
                EventKind::Retracted {
                    from: 2,
                    to: 2,
                    reason: "unsent".into(),
                },
            ),
        ];
        assert_eq!(texts(&between(&log, 0, 5, None)), vec!["kept"]);
    }

    /// `history_for`'s rule, and not `turn_text`'s: Ann's "ok" does not hide
    /// Bob's, because two people saying the same thing is conversation.
    #[test]
    fn two_people_saying_the_same_thing_are_both_kept() {
        let bob = Actor::Person {
            address: "bob@x".into(),
            key: None,
        };
        let log = vec![ev(2, ann(), said("ok")), ev(3, bob, said("ok"))];
        assert_eq!(texts(&between(&log, 0, 10, None)), vec!["ok", "ok"]);
    }

    /// An agent's reply and its mail copy are one thing said, counted once --
    /// even when the reply itself is older than the range.
    #[test]
    fn an_agents_mail_copy_is_dropped_against_its_own_reply() {
        let j2 = InstanceKey::new("yuki", "j2");
        let log = vec![
            ev(
                2,
                Actor::Agent {
                    instance: j2.clone(),
                },
                EventKind::TurnOutcome {
                    instance: j2.clone(),
                    reply: Some("504".into()),
                    ok: true,
                    note: None,
                    usage: None,
                },
            ),
            ev(5, Actor::Agent { instance: j2 }, said("504")),
            ev(6, yuki(), said("thanks")),
        ];
        assert_eq!(texts(&between(&log, 3, 10, None)), vec!["thanks"]);
    }

    #[test]
    fn an_agents_own_replies_are_left_out_when_it_is_named() {
        let log = vec![
            ev(
                2,
                Actor::Agent { instance: j1() },
                EventKind::TurnOutcome {
                    instance: j1(),
                    reply: Some("mine".into()),
                    ok: true,
                    note: None,
                    usage: None,
                },
            ),
            ev(3, yuki(), said("theirs")),
        ];
        assert_eq!(texts(&between(&log, 0, 10, Some(&j1()))), vec!["theirs"]);
        assert_eq!(
            texts(&between(&log, 0, 10, None)),
            vec!["mine", "theirs"],
            "and kept when nobody is named, which is the rows step's case"
        );
    }

    #[test]
    fn only_the_newest_fired_job_is_kept() {
        let fired = |p: &str| EventKind::Fired {
            schedule: crate::schedule::ScheduleId("s1".into()),
            prompt: p.into(),
        };
        let log = vec![
            ev(2, Actor::Harness, fired("old")),
            ev(3, Actor::Harness, fired("new")),
        ];
        assert_eq!(texts(&between(&log, 0, 10, None)), vec!["new"]);
    }

    #[test]
    fn only_the_newest_call_utterances_are_kept() {
        let log: Vec<Event> = (1..=10)
            .map(|i| ev(i, yuki(), uttered(&format!("u{i}"))))
            .collect();
        let got = texts(&between(&log, 0, 100, None));
        assert_eq!(got.len(), CALL_UTTERANCES);
        assert_eq!(got.first().map(String::as_str), Some("u5"));
        assert_eq!(got.last().map(String::as_str), Some("u10"));
    }

    #[test]
    fn cap_keeps_the_newest_lines_and_says_what_it_dropped() {
        let lines: Vec<(u64, String)> = (0..40).map(|i| (100 + i, format!("line {i}"))).collect();
        let c = cap(lines);
        assert_eq!(c.lines.len(), MAX_LINES);
        assert_eq!(c.lines.last().map(String::as_str), Some("line 39"));
        assert_eq!(c.dropped, 10);
        assert_eq!(c.dropped_span, Some((100, 109)));
        assert_eq!(
            c.dropped_notice(|at| format!("t{at}")).as_deref(),
            Some("[10 earlier messages here are not shown, t100–t109 -- search_room finds them]")
        );
    }

    #[test]
    fn cap_binds_on_characters_before_lines() {
        let long = "x".repeat(LINE_CHARS - 1);
        let lines: Vec<(u64, String)> = (0..20).map(|i| (i, long.clone())).collect();
        let c = cap(lines);
        assert!(c.lines.iter().map(|l| l.chars().count() + 1).sum::<usize>() <= MAX_CHARS);
        assert_eq!(c.lines.len(), MAX_CHARS / LINE_CHARS);
        assert!(c.dropped > 0);
    }

    /// One huge message would otherwise leave no lines at all.
    #[test]
    fn a_line_longer_than_the_bound_is_clipped_not_dropped() {
        let c = cap(vec![(1, "y".repeat(MAX_CHARS * 2))]);
        assert_eq!(c.lines.len(), 1);
        assert_eq!(c.lines[0].chars().count(), LINE_CHARS);
        assert!(c.lines[0].ends_with('…'));
        assert_eq!(c.dropped, 0);
        assert_eq!(c.dropped_notice(|at| at.to_string()), None);
    }

    #[test]
    fn nothing_between_is_empty() {
        assert!(cap(Vec::new()).is_empty());
    }
}
