//! What one agent can see of its own working life, **across every conversation
//! it is in**.
//!
//! An agent is a separate instance in every room it belongs to, and without
//! this it knows only the room it is currently answering in. A person's
//! reasonable assumption is the opposite — *"the human thinks this developer
//! has been working with me"* — and the gap between those two is what the
//! continuity series exists to close.
//!
//! **Facts, and a room's words only under the crossing rule.** This used to
//! say a room's text must never move into another room's context, because that
//! would be a disclosure decision made by a convenience feature. It still must
//! not be made HERE: [`Digest::build_seen`] quotes the newest line of another
//! conversation only when the harness has decided -- `vilago_core::crossing`,
//! #296 -- that everybody who will read it was there when it was said, and
//! hands the cutoff in. [`Digest::summary`], which a voice call reads for its
//! own room, still carries no text at all. #297; design §6, §7.
//!
//! **Bounded, and it says what it dropped.** A summary is a judgement and this
//! one grows with every conversation an agent joins; unbounded it becomes a
//! second context window with none of the first one's protections. When it
//! trims, it says so — a digest that quietly went thin is worse than a short
//! one, because nothing tells the reader they are looking at part of it.

#[cfg(test)]
use crate::attach::Copied;
use crate::event::{Actor, Event, EventKind};
use crate::ids::{ConvId, InstanceKey};
use crate::task::{Party, Tasks};
use crate::timeline::{Narrow, Timeline};
use anyhow::Result;
use std::path::Path;

/// How many rooms a digest describes before it starts trimming.
pub const MAX_ROOMS: usize = 12;

/// One conversation to describe, and what the harness decided about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub conv: ConvId,
    /// What a person calls it.
    pub name: String,
    /// A one-to-one rather than a group.
    pub direct: bool,
    /// Who is in it, by the names people use -- for "(group: Yuki, Sam)".
    pub people: Vec<String>,
    /// **Only what was said after this may be quoted or counted** (#296,
    /// `crossing::after_cutoff`). `None` for a conversation read from inside
    /// itself, where everything is fair.
    pub cutoff: Option<i64>,
    /// The highest `seq` this agent's answer conversation there has been sent
    /// (#295), for how much is new. `None` when that is not known.
    pub shown: Option<u64>,
}

/// One room, as this agent sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct RoomDigest {
    pub conv: ConvId,
    /// What a person calls it. The grpid is legible to nobody.
    pub name: String,
    pub direct: bool,
    pub people: Vec<String>,
    /// **When something was last SAID or a row last moved here** -- not the
    /// newest event of any kind. Every tool call writes a `Decision`, which is
    /// the miscount #15 measured (*"17 decisions, 2 said"* in one 20-entry
    /// tail), and a room an agent merely used a tool in would otherwise read
    /// as changed on every turn (#297).
    pub last_active: u64,
    /// Work this agent is on the hook for **in this room**.
    pub open_here: usize,
    /// How this agent's last turn here ended. `None` if it has not taken one —
    /// which is itself the answer to *"are you prepped on this?"* After the
    /// cutoff only, like everything else here.
    pub last_turn: Option<TurnEnd>,
    /// Conversational events after this agent's shown cursor here, not its
    /// own. `None` when there is no cursor to count from, or the cursor is
    /// from before the cutoff.
    pub unseen: Option<usize>,
    /// The newest thing a person said here that may be quoted.
    pub last_person: Option<Event>,
    /// `last_person`'s Message-ID -> what landed after it, when the
    /// attachment has since arrived ([`crate::event::arrived`]); empty
    /// otherwise. A `Said` keeps the
    /// readiness it had on receipt, so without this an attachment that landed
    /// a minute later reads as not downloaded for ever. #832 carries the copy
    /// with it, so the quote can name the path.
    pub arrived: std::collections::BTreeMap<String, crate::event::Landed>,
    /// This agent's own newest reply here that may be quoted.
    pub last_mine: Option<Event>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnEnd {
    Ok,
    Failed,
}

/// Everything one agent can say about its own working life.
#[derive(Clone, Debug, PartialEq)]
pub struct Digest {
    pub instance: InstanceKey,
    /// Rooms, newest activity first. Bounded by [`MAX_ROOMS`] from
    /// [`Digest::build`]; every one from [`Digest::build_seen`], whose caller
    /// filters before it bounds.
    pub rooms: Vec<RoomDigest>,
    /// How many rooms were left out. **Said out loud**, because every count in
    /// a trimmed digest is otherwise a count of what the reader was handed.
    pub rooms_omitted: usize,
    /// Work this agent holds **anywhere**, including rooms not listed above and
    /// rooms it is not even in — which is the point of tasks living outside
    /// conversations.
    pub open_everywhere: usize,
}

impl Digest {
    /// Builds the digest for `instance` over `convs`, each read in full.
    ///
    /// `convs` is **supplied by the caller**, because which conversations an
    /// agent is in is dc-core's answer and not ours to keep a second copy of.
    /// Pass the rooms its account is a member of, with the names people use.
    ///
    /// `seat` is that agent's own conversation with its owner, where its work
    /// turns are recorded. `None` is tolerated -- an agent whose owner cannot
    /// be resolved has no seat -- and costs only the work half of
    /// [`RoomDigest::last_turn`].
    pub fn build(
        root: &Path,
        tasks: &Tasks,
        instance: &InstanceKey,
        convs: &[(ConvId, String)],
        seat: Option<&ConvId>,
    ) -> Result<Digest> {
        let seen: Vec<Seen> = convs
            .iter()
            .map(|(conv, name)| Seen {
                conv: conv.clone(),
                name: name.clone(),
                direct: conv.is_direct(),
                people: Vec::new(),
                cutoff: None,
                shown: None,
            })
            .collect();
        let mut d = Self::build_seen(root, tasks, instance, &seen, seat)?;
        d.rooms_omitted = d.rooms.len().saturating_sub(MAX_ROOMS);
        d.rooms.truncate(MAX_ROOMS);
        Ok(d)
    }

    /// Builds the digest over conversations the harness has already decided
    /// about (#297): each with the cutoff before which nothing of it may be
    /// quoted or counted, and this agent's shown cursor there.
    ///
    /// **Every conversation, not bounded.** The awareness block drops the ones
    /// that have not changed and then bounds what is left; bounding here first
    /// made its "+N more" count conversations it would have dropped anyway
    /// (`deploy`, reviewing #318).
    pub fn build_seen(
        root: &Path,
        tasks: &Tasks,
        instance: &InstanceKey,
        convs: &[Seen],
        seat: Option<&ConvId>,
    ) -> Result<Digest> {
        Self::build_seen_since(root, tasks, instance, convs, seat, None)
    }

    /// [`Digest::build_seen`], **not reading a room nothing was written to
    /// after `changed_after`** (#362).
    ///
    /// The awareness block keeps only rooms whose `last_active` is after its
    /// `since_at`, and it read every listed room's whole timeline on every
    /// answer turn to learn that most were not. An event's `at` is the second
    /// it was appended, so a room whose newest entry is at or before
    /// `changed_after` holds nothing later (#1043 PR 3: by the newest entry,
    /// from the database, where it was the file's mtime): its `last_active`
    /// cannot pass the filter, and the room is left out unread.
    /// A room changed later is read and judged exactly as before.
    pub fn build_seen_since(
        root: &Path,
        tasks: &Tasks,
        instance: &InstanceKey,
        convs: &[Seen],
        seat: Option<&ConvId>,
        changed_after: Option<u64>,
    ) -> Result<Digest> {
        let me = Party::Agent {
            instance: instance.clone(),
        };
        let mine = tasks.for_party(&me)?;

        // **Work turns are not in the room's timeline**, so the room alone can
        // no longer answer "has this agent done anything here". They are
        // recorded where the agent is reached -- its chat with its owner --
        // and carry the row they were about, which is what makes this a join
        // rather than a correlation by timestamp.
        //
        // Read once, not once per room: a seat holds every room's work.
        let worked: Vec<(crate::task::TaskId, bool, u64)> = match seat {
            Some(s) => Timeline::open(root, s)?
                .oldest(&Narrow {
                    kinds: &["work_outcome"],
                    instance: Some(instance),
                    ..Narrow::default()
                })?
                .into_iter()
                .filter_map(|e| match e.kind {
                    EventKind::WorkOutcome {
                        instance: ref who,
                        ref task,
                        ok,
                        ..
                    } if who == instance => Some((task.clone(), ok, e.at)),
                    _ => None,
                })
                .collect(),
            None => Vec::new(),
        };

        // Once, not once per room: the join below asks which room each worked
        // row belongs to, and every room asks which rows touched it. This used
        // to call `tasks.all()` inside the loop (#297).
        let all_rows = tasks.rows_raw()?;
        let all_moves = tasks.all_raw()?;

        let mut rooms: Vec<RoomDigest> = Vec::new();
        for s in convs {
            let conv = &s.conv;
            let tl = Timeline::open(root, conv)?;
            // **Left unread when nothing was written after `changed_after`**
            // (#362), by its newest entry's `at`: from the database since
            // #1043 PR 3, where it was the file's mtime. Entries are stamped
            // as they're appended, so the newest is the room's last change.
            // **When it can't tell, it reads the room** (#1043 PR 3's review,
            // M2): a room none of whose lines this build can read refuses
            // `tail`, and failing here dropped the awareness block for every
            // room, every turn. Read, it finds nothing and isn't shown.
            if let Some(t) = changed_after {
                match tl.tail(1) {
                    Ok(v) if v.last().is_none_or(|e| e.at <= t) => continue,
                    Ok(_) => {}
                    // Said, not dropped (#1043 PR 4's review): the room can't
                    // tell what it holds, which an operator should hear of.
                    Err(e) => eprintln!(
                        "vilago: the newest entry of {} can't be read ({e:#}); the digest reads the room",
                        conv.0
                    ),
                }
            }
            // **The room's corrections whole, then only what each fact
            // needs** (#1043 PR 3, spec §3). A retraction or an arrival lands
            // after what it changes, so those are read first, in full; each
            // fact below is then read narrowly, and judged by its rule as it
            // was over the whole timeline.
            let fixes = tl.corrections()?;
            let gone = crate::event::retracted(&fixes);
            let here = crate::event::arrived(&fixes);
            let fair = |at: u64| {
                s.cutoff
                    .is_none_or(|c| crate::crossing::after_cutoff(at as i64, c))
            };
            let visible = |e: &Event| !gone.contains(&e.seq) && fair(e.at);

            // The newest visible conversation or task entry. Entries are
            // stamped in seq order, so its `at` is the latest (the plan's
            // ruling 3).
            let active = |e: &Event| {
                visible(e) && (e.kind.is_conversation() || matches!(e.kind, EventKind::Task { .. }))
            };
            let last_active = tl
                .newest(
                    &Narrow {
                        kinds: &["task"],
                        conversation: true,
                        ..Narrow::default()
                    },
                    |e| active(e),
                )?
                .last()
                .filter(|e| active(e))
                .map_or(0, |e| e.at);
            let is_mine = |e: &Event| match (&e.actor, &e.kind) {
                (_, EventKind::TurnOutcome { instance: who, .. }) => who == instance,
                (Actor::Agent { instance: who }, _) => who == instance,
                _ => false,
            };
            // **Only a cursor from after the cutoff** (`deploy`, reviewing
            // #318). That this agent was shown the conversation at all before
            // everybody here was in it is itself something from before the
            // cutoff, and "nothing new since your last turn there" would say it.
            let cursor_fair = match s.shown {
                Some(from) => {
                    s.cutoff.is_none()
                        || tl
                            .oldest(&Narrow {
                                after: Some(from.saturating_sub(1)),
                                before: Some(from.saturating_add(1)),
                                ..Narrow::default()
                            })?
                            .iter()
                            .any(|e| e.seq == from && fair(e.at))
                }
                None => false,
            };
            let unseen = match s.shown {
                Some(from) if cursor_fair => Some(
                    tl.oldest(&Narrow {
                        conversation: true,
                        after: Some(from),
                        ..Narrow::default()
                    })?
                    .iter()
                    .filter(|e| {
                        visible(e) && e.seq > from && e.kind.is_conversation() && !is_mine(e)
                    })
                    .count(),
                ),
                _ => None,
            };
            let person = |e: &Event| {
                visible(e)
                    && matches!(e.kind, EventKind::Said { .. })
                    && matches!(e.actor, Actor::Person { .. })
            };
            let last_person = tl
                .newest(
                    &Narrow {
                        kinds: &["said"],
                        ..Narrow::default()
                    },
                    |e| person(e),
                )?
                .pop()
                .filter(|e| person(e));
            let arrived: std::collections::BTreeMap<String, crate::event::Landed> = last_person
                .as_ref()
                .and_then(|e| match &e.kind {
                    EventKind::Said { msg: Some(m), .. } => {
                        here.get(&m.rfc724).map(|c| (m.rfc724.clone(), c.clone()))
                    }
                    _ => None,
                })
                .into_iter()
                .collect();
            // This agent's turn outcomes here, newest first, down to its
            // newest visible reply: `last_mine` is that reply, and `said` the
            // newest visible outcome, which is no older.
            let replied = |e: &Event| {
                matches!(&e.kind, EventKind::TurnOutcome { instance: who, reply: Some(r), .. }
                    if who == instance && !r.trim().is_empty())
            };
            let outcomes = tl.newest(
                &Narrow {
                    kinds: &["turn_outcome"],
                    instance: Some(instance),
                    // An agent in many rooms has replied in few: walked, each
                    // other room was scanned to its first line (#1043 PR 4).
                    sparse: true,
                    ..Narrow::default()
                },
                |e| visible(e) && replied(e),
            )?;
            let last_mine = outcomes
                .last()
                .filter(|e| visible(e) && replied(e))
                .cloned();

            // Talking in the room, and working on the room's rows. Both are
            // "has this agent taken a turn here"; only the first is in this
            // timeline. **After the cutoff, though they are the agent's own**
            // (`deploy`, reviewing #318): whether it spoke there before
            // everybody here was in it is itself something from before the
            // cutoff, and "you have not spoken there" would say it.
            let said = outcomes.iter().find_map(|e| match &e.kind {
                EventKind::TurnOutcome {
                    instance: who, ok, ..
                } if who == instance && visible(e) => {
                    Some(if *ok { TurnEnd::Ok } else { TurnEnd::Failed })
                }
                _ => None,
            });
            let last_turn = said.or_else(|| {
                worked
                    .iter()
                    .rev()
                    .filter(|(_, _, at)| fair(*at))
                    .find(|(task, _, _)| {
                        all_rows.iter().any(|r| r.id == *task && r.origin == *conv)
                    })
                    .map(|(_, ok, _)| if *ok { TurnEnd::Ok } else { TurnEnd::Failed })
            });

            // Open work of this agent's, in this room. Counted from the task
            // store rather than the room, because a row can be created here and
            // moved elsewhere and still be this agent's.
            let touched: std::collections::BTreeSet<_> = all_moves
                .iter()
                .filter(|t| &t.conv == conv)
                .map(|t| t.id.clone())
                .collect();
            let open_here = mine
                .iter()
                .filter(|r| !r.state.is_terminal() && touched.contains(&r.id))
                .count();

            rooms.push(RoomDigest {
                conv: conv.clone(),
                name: s.name.clone(),
                direct: s.direct,
                people: s.people.clone(),
                last_active,
                open_here,
                last_turn,
                unseen,
                last_person,
                arrived,
                last_mine,
            });
        }

        rooms.sort_by_key(|r| std::cmp::Reverse(r.last_active));

        Ok(Digest {
            instance: instance.clone(),
            rooms,
            rooms_omitted: 0,
            open_everywhere: mine.iter().filter(|r| !r.state.is_terminal()).count(),
        })
    }

    /// What an agent would say if asked *"what are you working on?"*
    ///
    /// **Derived, never declared.** An agent asserting it is across something,
    /// with nothing behind the claim, is the unverifiable assertion this whole
    /// area exists to remove. **Facts only**: no room's words.
    pub fn summary(&self) -> String {
        if self.rooms.is_empty() {
            return format!("{}: no rooms yet", self.instance);
        }
        let mut out = Vec::new();
        for r in &self.rooms {
            let mut bits = vec![r.name.clone()];
            if r.open_here > 0 {
                bits.push(format!("{} open", r.open_here));
            }
            match r.last_turn {
                None => bits.push("not spoken here yet".into()),
                Some(TurnEnd::Failed) => bits.push("last turn failed".into()),
                Some(TurnEnd::Ok) => {}
            }
            out.push(bits.join(" — "));
        }
        if self.rooms_omitted > 0 {
            // Never let a trimmed digest look whole.
            out.push(format!("(+{} more rooms not shown)", self.rooms_omitted));
        }
        out.join("\n")
    }
}

/// **The digest as it was read before #1043 PR 3**: every room's whole
/// timeline, and the file's mtime. Kept as the reference the narrowed
/// digest is tested and timed against (spec §5).
#[cfg(test)]
pub(crate) fn build_seen_since_whole(
    root: &Path,
    tasks: &Tasks,
    instance: &InstanceKey,
    convs: &[Seen],
    seat: Option<&ConvId>,
    changed_after: Option<u64>,
) -> Result<Digest> {
    let me = Party::Agent {
        instance: instance.clone(),
    };
    let mine = tasks.for_party(&me)?;

    // **Work turns are not in the room's timeline**, so the room alone can
    // no longer answer "has this agent done anything here". They are
    // recorded where the agent is reached -- its chat with its owner --
    // and carry the row they were about, which is what makes this a join
    // rather than a correlation by timestamp.
    //
    // Read once, not once per room: a seat holds every room's work.
    let worked: Vec<(crate::task::TaskId, bool, u64)> = match seat {
        Some(s) => Timeline::open(root, s)?
            .read_all()?
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::WorkOutcome {
                    instance: ref who,
                    ref task,
                    ok,
                    ..
                } if who == instance => Some((task.clone(), ok, e.at)),
                _ => None,
            })
            .collect(),
        None => Vec::new(),
    };

    // Once, not once per room: the join below asks which room each worked
    // row belongs to, and every room asks which rows touched it. This used
    // to call `tasks.all()` inside the loop (#297).
    let all_rows = tasks.rows_raw()?;
    let all_moves = tasks.all_raw()?;

    let mut rooms: Vec<RoomDigest> = Vec::new();
    for s in convs {
        let conv = &s.conv;
        let tl = Timeline::open(root, conv)?;
        if let Some(t) = changed_after {
            if modified_secs(tl.path()).is_some_and(|m| m <= t) {
                continue;
            }
        }
        let events = tl.read_all()?;
        let gone = crate::event::retracted(&events);
        let fair = |at: u64| {
            s.cutoff
                .is_none_or(|c| crate::crossing::after_cutoff(at as i64, c))
        };
        let visible: Vec<&Event> = events
            .iter()
            .filter(|e| !gone.contains(&e.seq))
            .filter(|e| fair(e.at))
            .collect();

        let last_active = visible
            .iter()
            .filter(|e| e.kind.is_conversation() || matches!(e.kind, EventKind::Task { .. }))
            .map(|e| e.at)
            .max()
            .unwrap_or(0);
        let is_mine = |e: &Event| match (&e.actor, &e.kind) {
            (_, EventKind::TurnOutcome { instance: who, .. }) => who == instance,
            (Actor::Agent { instance: who }, _) => who == instance,
            _ => false,
        };
        // **Only a cursor from after the cutoff** (`deploy`, reviewing
        // #318). That this agent was shown the conversation at all before
        // everybody here was in it is itself something from before the
        // cutoff, and "nothing new since your last turn there" would say it.
        let unseen = s
            .shown
            .filter(|from| {
                s.cutoff.is_none() || events.iter().any(|e| e.seq == *from && fair(e.at))
            })
            .map(|from| {
                visible
                    .iter()
                    .filter(|e| e.seq > from && e.kind.is_conversation() && !is_mine(e))
                    .count()
            });
        let last_person = visible
            .iter()
            .rev()
            .find(|e| {
                matches!(e.kind, EventKind::Said { .. }) && matches!(e.actor, Actor::Person { .. })
            })
            .map(|e| (*e).clone());
        let here = crate::event::arrived(&events);
        let arrived: std::collections::BTreeMap<String, crate::event::Landed> = last_person
            .as_ref()
            .and_then(|e| match &e.kind {
                EventKind::Said { msg: Some(m), .. } => {
                    here.get(&m.rfc724).map(|c| (m.rfc724.clone(), c.clone()))
                }
                _ => None,
            })
            .into_iter()
            .collect();
        let last_mine = visible
            .iter()
            .rev()
            .find(|e| {
                matches!(&e.kind, EventKind::TurnOutcome { instance: who, reply: Some(r), .. }
                    if who == instance && !r.trim().is_empty())
            })
            .map(|e| (*e).clone());

        // Talking in the room, and working on the room's rows. Both are
        // "has this agent taken a turn here"; only the first is in this
        // timeline. **After the cutoff, though they are the agent's own**
        // (`deploy`, reviewing #318): whether it spoke there before
        // everybody here was in it is itself something from before the
        // cutoff, and "you have not spoken there" would say it.
        let said = visible.iter().rev().find_map(|e| match &e.kind {
            EventKind::TurnOutcome {
                instance: who, ok, ..
            } if who == instance => Some(if *ok { TurnEnd::Ok } else { TurnEnd::Failed }),
            _ => None,
        });
        let last_turn = said.or_else(|| {
            worked
                .iter()
                .rev()
                .filter(|(_, _, at)| fair(*at))
                .find(|(task, _, _)| all_rows.iter().any(|r| r.id == *task && r.origin == *conv))
                .map(|(_, ok, _)| if *ok { TurnEnd::Ok } else { TurnEnd::Failed })
        });

        // Open work of this agent's, in this room. Counted from the task
        // store rather than the room, because a row can be created here and
        // moved elsewhere and still be this agent's.
        let touched: std::collections::BTreeSet<_> = all_moves
            .iter()
            .filter(|t| &t.conv == conv)
            .map(|t| t.id.clone())
            .collect();
        let open_here = mine
            .iter()
            .filter(|r| !r.state.is_terminal() && touched.contains(&r.id))
            .count();

        rooms.push(RoomDigest {
            conv: conv.clone(),
            name: s.name.clone(),
            direct: s.direct,
            people: s.people.clone(),
            last_active,
            open_here,
            last_turn,
            unseen,
            last_person,
            arrived,
            last_mine,
        });
    }

    rooms.sort_by_key(|r| std::cmp::Reverse(r.last_active));

    Ok(Digest {
        instance: instance.clone(),
        rooms,
        rooms_omitted: 0,
        open_everywhere: mine.iter().filter(|r| !r.state.is_terminal()).count(),
    })
}

/// Seconds since the epoch at which `path` was last modified, if it can be
/// said.
#[cfg(test)]
fn modified_secs(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Actor, Part};
    use crate::task::{NewRow, Pointer, TaskAct, TaskId, Verb};

    fn tmp() -> std::path::PathBuf {
        crate::test_support::scratch("vilagodig")
    }

    fn j2() -> InstanceKey {
        InstanceKey::new("yuki", "j2")
    }
    fn yuki() -> Actor {
        Actor::Person {
            address: "yuki@x".into(),
            key: None,
        }
    }
    fn said(s: &str) -> EventKind {
        EventKind::Said {
            parts: vec![Part::text(s)],
            msg: None,
            via: None,
        }
    }
    fn create(to: Party) -> TaskAct {
        TaskAct::Created {
            follows: Vec::new(),
            within: None,
            approval: None,
            title: None,
            verb: Verb::Do,
            pointer: Pointer::new("issue/1").unwrap(),
            to,
            note: None,
            after: Vec::new(),
            for_whom: None,
            asked: false,
            opens: None,
            choices: None,
            due: None,
            notes: None,
            repeat: None,
            repeats: None,
            parent: None,
            titled_by: None,
            raised_from: None,
            from_their_words: false,
            tags: Vec::new(),
        }
    }

    #[test]
    fn an_agent_sees_every_room_it_is_in() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let convs = vec![
            (ConvId("a".into()), "planning".to_string()),
            (ConvId("b".into()), "review".to_string()),
        ];
        for (c, _) in &convs {
            Timeline::open(&root, c)
                .unwrap()
                .append(yuki(), None, said("hi"))
                .unwrap();
        }
        let d = Digest::build(&root, &tasks, &j2(), &convs, None).unwrap();
        assert_eq!(d.rooms.len(), 2);
        assert!(d.summary().contains("planning") && d.summary().contains("review"));
    }

    #[test]
    fn it_counts_work_from_rooms_the_agent_is_not_even_in() {
        // Tasks live outside conversations, so an agent's load includes work
        // given to it from a room it has never been in. A per-room count could
        // never see that.
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let elsewhere = ConvId("somewhere-else".into());
        tasks
            .append(
                &TaskId("t1".into()),
                &elsewhere,
                None,
                create(Party::Agent { instance: j2() }),
            )
            .unwrap();

        let convs = vec![(ConvId("a".into()), "planning".to_string())];
        Timeline::open(&root, &convs[0].0)
            .unwrap()
            .append(yuki(), None, said("hi"))
            .unwrap();

        let d = Digest::build(&root, &tasks, &j2(), &convs, None).unwrap();
        assert_eq!(d.open_everywhere, 1, "the row exists and is j2's");
        assert_eq!(d.rooms[0].open_here, 0, "but not in this room");
    }

    #[test]
    fn not_having_spoken_in_a_room_is_itself_the_answer() {
        // "Are you prepped on this?" -- silence is a fact worth reporting, not
        // an absence to paper over.
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        Timeline::open(&root, &conv)
            .unwrap()
            .append(yuki(), None, said("hi"))
            .unwrap();
        let d = Digest::build(&root, &tasks, &j2(), &[(conv, "planning".into())], None).unwrap();
        assert_eq!(d.rooms[0].last_turn, None);
        assert!(d.summary().contains("not spoken here yet"));
    }

    /// **Work is a turn too, and it is no longer in the room's timeline.**
    ///
    /// An agent that did every piece of work a room asked for and never spoke
    /// there would otherwise report "has not taken a turn here" -- the exact
    /// opposite of the truth, and silently, because nothing reads this yet.
    #[test]
    fn work_done_on_a_rooms_row_counts_as_a_turn_in_that_room() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        let seat = ConvId::direct("j2@x", "yuki@x");

        // A row belonging to the room, worked by j2 and closed.
        let tr = tasks
            .create(NewRow {
                conv: conv.clone(),
                by: Some(Party::Human {
                    human: crate::ids::HumanId("yuki".into()),
                }),
                verb: crate::task::Verb::Do,
                pointer: crate::task::Pointer::new("src/x.rs").unwrap(),
                to: Party::Agent { instance: j2() },
                ..Default::default()
            })
            .unwrap();
        Timeline::open(&root, &conv)
            .unwrap()
            .append(yuki(), None, said("please do the thing"))
            .unwrap();
        // The record lands in the SEAT, which is the whole point.
        Timeline::open(&root, &seat)
            .unwrap()
            .append(
                Actor::Agent { instance: j2() },
                None,
                EventKind::WorkOutcome {
                    instance: j2(),
                    task: tr.id.clone(),
                    reply: Some("done".into()),
                    ok: true,
                    note: None,
                    usage: None,
                },
            )
            .unwrap();

        let without = Digest::build(
            &root,
            &tasks,
            &j2(),
            &[(conv.clone(), "planning".into())],
            None,
        )
        .unwrap();
        assert_eq!(
            without.rooms[0].last_turn, None,
            "the room's own timeline holds nothing: that is the premise"
        );

        let with = Digest::build(
            &root,
            &tasks,
            &j2(),
            &[(conv, "planning".into())],
            Some(&seat),
        )
        .unwrap();
        assert_eq!(
            with.rooms[0].last_turn,
            Some(TurnEnd::Ok),
            "and the join through the seat finds it"
        );
    }

    /// Work on ANOTHER room's row is not a turn in this one -- the join is on
    /// the row's origin, not on the agent having worked at all.
    #[test]
    fn work_on_another_rooms_row_is_not_a_turn_here() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let (here, elsewhere) = (ConvId("a".into()), ConvId("b".into()));
        let seat = ConvId::direct("j2@x", "yuki@x");
        let tr = tasks
            .create(NewRow {
                conv: elsewhere.clone(),
                by: Some(Party::Human {
                    human: crate::ids::HumanId("yuki".into()),
                }),
                verb: crate::task::Verb::Do,
                pointer: crate::task::Pointer::new("src/x.rs").unwrap(),
                to: Party::Agent { instance: j2() },
                ..Default::default()
            })
            .unwrap();
        Timeline::open(&root, &here)
            .unwrap()
            .append(yuki(), None, said("hi"))
            .unwrap();
        Timeline::open(&root, &seat)
            .unwrap()
            .append(
                Actor::Agent { instance: j2() },
                None,
                EventKind::WorkOutcome {
                    instance: j2(),
                    task: tr.id,
                    reply: Some("done".into()),
                    ok: true,
                    note: None,
                    usage: None,
                },
            )
            .unwrap();
        let d = Digest::build(
            &root,
            &tasks,
            &j2(),
            &[(here, "planning".into())],
            Some(&seat),
        )
        .unwrap();
        assert_eq!(d.rooms[0].last_turn, None);
    }

    #[test]
    fn a_failed_last_turn_is_reported() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        let tl = Timeline::open(&root, &conv).unwrap();
        tl.append(yuki(), None, said("hi")).unwrap();
        tl.append(
            Actor::Agent { instance: j2() },
            None,
            EventKind::TurnOutcome {
                instance: j2(),
                reply: None,
                ok: false,
                note: Some("spawn failed".into()),
                usage: None,
            },
        )
        .unwrap();
        let d = Digest::build(&root, &tasks, &j2(), &[(conv, "planning".into())], None).unwrap();
        assert_eq!(d.rooms[0].last_turn, Some(TurnEnd::Failed));
    }

    #[test]
    fn another_agents_turn_is_not_mine() {
        // The shared-timeline projection tax: every agent's outcomes are in the
        // same record, and reading the last one blindly reports somebody else's.
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        let j1 = InstanceKey::new("yuki", "j1");
        let tl = Timeline::open(&root, &conv).unwrap();
        tl.append(
            Actor::Agent {
                instance: j1.clone(),
            },
            None,
            EventKind::TurnOutcome {
                instance: j1,
                reply: Some("hi".into()),
                ok: true,
                note: None,
                usage: None,
            },
        )
        .unwrap();
        let d = Digest::build(&root, &tasks, &j2(), &[(conv, "planning".into())], None).unwrap();
        assert_eq!(d.rooms[0].last_turn, None, "the PA's turn is not j2's");
    }

    #[test]
    fn it_is_bounded_and_says_what_it_dropped() {
        // A digest that quietly went thin is worse than a short one: nothing
        // tells the reader they are looking at part of it.
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let convs: Vec<_> = (0..MAX_ROOMS + 3)
            .map(|i| (ConvId(format!("c{i}")), format!("room{i}")))
            .collect();
        for (c, _) in &convs {
            Timeline::open(&root, c)
                .unwrap()
                .append(yuki(), None, said("hi"))
                .unwrap();
        }
        let d = Digest::build(&root, &tasks, &j2(), &convs, None).unwrap();
        assert_eq!(d.rooms.len(), MAX_ROOMS);
        assert_eq!(d.rooms_omitted, 3);
        assert!(d.summary().contains("+3 more rooms not shown"));
    }

    fn seen(conv: &ConvId, cutoff: Option<i64>, shown: Option<u64>) -> Seen {
        Seen {
            conv: conv.clone(),
            name: "planning".into(),
            direct: false,
            people: vec!["Yuki".into()],
            cutoff,
            shown,
        }
    }

    fn reply(who: &InstanceKey, text: &str) -> EventKind {
        EventKind::TurnOutcome {
            instance: who.clone(),
            reply: Some(text.into()),
            ok: true,
            note: None,
            usage: None,
        }
    }

    fn text_of(e: &Option<Event>) -> String {
        match e.as_ref().map(|e| &e.kind) {
            Some(EventKind::Said { parts, .. }) => crate::event::what_was_said_knowing(parts, None),
            Some(EventKind::TurnOutcome { reply, .. }) => reply.clone().unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// Every tool call writes a `Decision`; a room an agent only used a tool in
    /// has not changed (#297).
    #[test]
    fn a_decision_is_not_activity() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        Timeline::open(&root, &conv)
            .unwrap()
            .append(
                Actor::Harness,
                None,
                EventKind::Decision {
                    what: "ran a tool".into(),
                    reason: "asked to".into(),
                },
            )
            .unwrap();
        let d = Digest::build_seen(&root, &tasks, &j2(), &[seen(&conv, None, None)], None).unwrap();
        assert_eq!(d.rooms[0].last_active, 0);
    }

    #[test]
    fn it_quotes_the_newest_person_line_and_this_agents_own_newest_reply() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        let tl = Timeline::open(&root, &conv).unwrap();
        tl.append(yuki(), None, said("first")).unwrap();
        tl.append(Actor::Agent { instance: j2() }, None, reply(&j2(), "mine"))
            .unwrap();
        let j1 = InstanceKey::new("yuki", "j1");
        tl.append(
            Actor::Agent {
                instance: j1.clone(),
            },
            None,
            reply(&j1, "not mine"),
        )
        .unwrap();
        tl.append(yuki(), None, said("newest")).unwrap();
        let d = Digest::build_seen(&root, &tasks, &j2(), &[seen(&conv, None, None)], None).unwrap();
        assert_eq!(text_of(&d.rooms[0].last_person), "newest");
        assert_eq!(text_of(&d.rooms[0].last_mine), "mine");
        assert!(d.rooms[0].last_active > 0);
    }

    #[test]
    fn what_is_new_counts_from_the_shown_cursor_and_not_its_own_replies() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        let tl = Timeline::open(&root, &conv).unwrap();
        let shown = tl.append(yuki(), None, said("seen")).unwrap().seq;
        tl.append(Actor::Agent { instance: j2() }, None, reply(&j2(), "mine"))
            .unwrap();
        tl.append(yuki(), None, said("new one")).unwrap();
        let d = Digest::build_seen(
            &root,
            &tasks,
            &j2(),
            &[seen(&conv, None, Some(shown))],
            None,
        )
        .unwrap();
        assert_eq!(d.rooms[0].unseen, Some(1));
        let none =
            Digest::build_seen(&root, &tasks, &j2(), &[seen(&conv, None, None)], None).unwrap();
        assert_eq!(none.rooms[0].unseen, None, "no cursor is not zero");
    }

    /// Before the cutoff nothing is quoted, counted or dated -- the crossing
    /// rule's second half (#296), applied where the facts are read.
    #[test]
    fn nothing_before_the_cutoff_is_quoted_or_counted() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        let tl = Timeline::open(&root, &conv).unwrap();
        tl.append(yuki(), None, said("the door code is 1234"))
            .unwrap();
        tl.append(Actor::Agent { instance: j2() }, None, reply(&j2(), "noted"))
            .unwrap();
        let future = i64::MAX / 2;
        let d = Digest::build_seen(
            &root,
            &tasks,
            &j2(),
            &[seen(&conv, Some(future), Some(0))],
            None,
        )
        .unwrap();
        let r = &d.rooms[0];
        assert_eq!(r.last_person, None);
        assert_eq!(r.last_mine, None);
        assert_eq!(
            r.unseen, None,
            "a cursor from before the cutoff is not a count"
        );
        assert_eq!(r.last_turn, None, "nor is a turn taken before it");
        assert_eq!(r.last_active, 0);
    }

    #[test]
    fn a_retracted_line_is_never_quoted() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        let tl = Timeline::open(&root, &conv).unwrap();
        tl.append(yuki(), None, said("kept")).unwrap();
        let oops = tl.append(yuki(), None, said("unsent")).unwrap().seq;
        tl.append(
            Actor::Harness,
            None,
            EventKind::Retracted {
                from: oops,
                to: oops,
                reason: "unsent".into(),
            },
        )
        .unwrap();
        let d = Digest::build_seen(&root, &tasks, &j2(), &[seen(&conv, None, None)], None).unwrap();
        assert_eq!(text_of(&d.rooms[0].last_person), "kept");
    }

    /// **Work from before the cutoff is not a turn either** (`deploy`,
    /// reviewing #318). The join through the seat reads the agent's own
    /// record, and it is still a fact about the room from before everybody
    /// here was in it.
    #[test]
    fn work_before_the_cutoff_is_not_a_turn_there() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        let seat = ConvId::direct("j2@x", "yuki@x");
        let tr = tasks
            .create(NewRow {
                conv: conv.clone(),
                verb: crate::task::Verb::Do,
                pointer: crate::task::Pointer::new("src/x.rs").unwrap(),
                to: Party::Agent { instance: j2() },
                ..Default::default()
            })
            .unwrap();
        Timeline::open(&root, &seat)
            .unwrap()
            .append(
                Actor::Agent { instance: j2() },
                None,
                EventKind::WorkOutcome {
                    instance: j2(),
                    task: tr.id,
                    reply: Some("done".into()),
                    ok: true,
                    note: None,
                    usage: None,
                },
            )
            .unwrap();
        let at = |cutoff| {
            Digest::build_seen(
                &root,
                &tasks,
                &j2(),
                &[seen(&conv, cutoff, None)],
                Some(&seat),
            )
            .unwrap()
            .rooms[0]
                .last_turn
        };
        assert_eq!(
            at(None),
            Some(TurnEnd::Ok),
            "the premise: the join finds it"
        );
        assert_eq!(at(Some(i64::MAX / 2)), None);
    }

    /// A cursor from after the cutoff counts as before.
    #[test]
    fn a_cursor_from_after_the_cutoff_is_counted() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        let tl = Timeline::open(&root, &conv).unwrap();
        let shown = tl.append(yuki(), None, said("seen")).unwrap().seq;
        tl.append(yuki(), None, said("new one")).unwrap();
        let long_ago = -crate::crossing::MARGIN_SECS;
        let d = Digest::build_seen(
            &root,
            &tasks,
            &j2(),
            &[seen(&conv, Some(long_ago), Some(shown))],
            None,
        )
        .unwrap();
        assert_eq!(d.rooms[0].unseen, Some(1));
    }

    /// **Whether the quoted line's attachment has since arrived**, so it is
    /// not read as still coming for ever.
    #[test]
    fn it_knows_whether_the_quoted_attachment_has_arrived() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        let tl = Timeline::open(&root, &conv).unwrap();
        let photo = |id: &str| EventKind::Said {
            parts: vec![Part::Media {
                kind: crate::event::MediaKind::Image,
                name: Some("plan.jpg".into()),
                bytes: None,
                readiness: crate::event::Readiness::AwaitingDownload,
                copied: Copied::NotTried,
            }],
            msg: Some(crate::event::MsgRef {
                rfc724: id.into(),
                seen_at: crate::ids::ChatKey::new(crate::ids::AccountId(1), 7),
                local_id: 1,
            }),
            via: None,
        };
        tl.append(yuki(), None, photo("<p@x>")).unwrap();
        let build = || {
            Digest::build_seen(&root, &tasks, &j2(), &[seen(&conv, None, None)], None)
                .unwrap()
                .rooms[0]
                .arrived
                .clone()
        };
        assert!(build().is_empty(), "not yet");
        tl.append(
            Actor::Harness,
            None,
            EventKind::Arrived {
                rfc724: "<p@x>".into(),
                copied: Copied::NotTried,
                words: None,
            },
        )
        .unwrap();
        assert_eq!(
            build().into_iter().collect::<Vec<_>>(),
            vec![("<p@x>".into(), crate::event::Landed::default())]
        );
    }

    /// **A room nothing was written to after the cutoff is not read**
    /// (#362), and it is one the caller's filter would drop anyway.
    #[test]
    fn a_room_unchanged_since_the_cutoff_is_left_unread() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let now = crate::now();
        let (old, fresh) = (ConvId("old".into()), ConvId("fresh".into()));
        // An old room as it would really be: its events stamped long ago and
        // its file last written then.
        let tl = Timeline::open(&root, &old).unwrap();
        crate::jsonl::Appender::<Event>::new(tl.path().to_path_buf())
            .append(|seq| Event {
                seq,
                at: now - 1_000,
                conv: old.clone(),
                actor: yuki(),
                cause: None,
                kind: said("from long ago"),
            })
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(tl.path())
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(now - 1_000))
            .unwrap();
        Timeline::open(&root, &fresh)
            .unwrap()
            .append(yuki(), None, said("just now"))
            .unwrap();
        let convs = [seen(&old, None, None), seen(&fresh, None, None)];
        let cutoff = now - 500;

        let d = Digest::build_seen_since(&root, &tasks, &j2(), &convs, None, Some(cutoff)).unwrap();
        let rooms: Vec<&str> = d.rooms.iter().map(|r| r.conv.0.as_str()).collect();
        assert_eq!(rooms, ["fresh"], "the unchanged room is not read");

        // And it is one the caller would have dropped: read in full, its
        // last activity is not after the cutoff.
        let all = Digest::build_seen(&root, &tasks, &j2(), &convs, None).unwrap();
        let old_room = all
            .rooms
            .iter()
            .find(|r| r.conv == old)
            .expect("read without a cutoff");
        assert!(old_room.last_active <= cutoff);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `build_seen` leaves the bounding to its caller, which filters first.
    #[test]
    fn build_seen_is_not_bounded() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let convs: Vec<Seen> = (0..MAX_ROOMS + 3)
            .map(|i| seen(&ConvId(format!("c{i}")), None, None))
            .collect();
        for s in &convs {
            Timeline::open(&root, &s.conv)
                .unwrap()
                .append(yuki(), None, said("hi"))
                .unwrap();
        }
        let d = Digest::build_seen(&root, &tasks, &j2(), &convs, None).unwrap();
        assert_eq!(d.rooms.len(), MAX_ROOMS + 3);
        assert_eq!(d.rooms_omitted, 0);
    }

    #[test]
    fn it_carries_no_transcript() {
        // Facts, not text. Moving one room's words into another room's context
        // is a disclosure decision, not a convenience.
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let conv = ConvId("a".into());
        Timeline::open(&root, &conv)
            .unwrap()
            .append(yuki(), None, said("the door code is 1234"))
            .unwrap();
        let d = Digest::build(&root, &tasks, &j2(), &[(conv, "planning".into())], None).unwrap();
        assert!(!d.summary().contains("1234"), "no room's words leave it");
    }

    /// **The digest read narrowly is the digest read from everything** (#1043
    /// PR 3; spec §3): every room's facts, for each agent, with and without
    /// a cutoff and a shown cursor, and a seat holding work turns.
    #[test]
    fn the_digest_read_narrowly_is_the_digest_read_from_everything() {
        use crate::test_support::{synthetic_timeline, write_timeline, Mix, SYNTHETIC_START};
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let mut convs = Vec::new();
        for (i, n) in [40usize, 400, 1500].into_iter().enumerate() {
            let conv = format!("room-{i}");
            write_timeline(
                &root,
                &conv,
                &synthetic_timeline(&conv, n, i as u64 + 20, Mix::default()),
                false,
            );
            let third = (SYNTHETIC_START + n as u64 / 3) as i64;
            for (cutoff, shown) in [
                (None, None),
                (None, Some(n as u64 / 2)),
                (Some(third), Some(n as u64 - 5)),
                (Some(third), Some(1)),
            ] {
                convs.push(seen(&ConvId(conv.clone()), cutoff, shown));
            }
        }
        let seat = ConvId("seat".into());
        write_timeline(
            &root,
            "seat",
            &synthetic_timeline("seat", 600, 99, Mix::default()),
            false,
        );
        for agent in ["j1", "j2", "j3"] {
            let me = InstanceKey::new("yuki", agent);
            assert_eq!(
                Digest::build_seen_since(&root, &tasks, &me, &convs, Some(&seat), None).unwrap(),
                build_seen_since_whole(&root, &tasks, &me, &convs, Some(&seat), None).unwrap(),
                "{agent}"
            );
        }
    }

    /// **A quiet room is left unread by its newest entry, not its file's
    /// mtime** (#362; #1043 PR 3). A file can be touched, or copied over, with
    /// nothing new in it.
    #[test]
    fn a_quiet_room_is_left_unread_by_its_newest_entry_not_its_mtime() {
        use crate::test_support::{synthetic_timeline, write_timeline, Mix, SYNTHETIC_START};
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let (quiet, busy) = (ConvId("quiet".into()), ConvId("busy".into()));
        // Written just now, so its mtime is now; its entries are all old.
        write_timeline(
            &root,
            "quiet",
            &synthetic_timeline("quiet", 50, 3, Mix::default()),
            false,
        );
        Timeline::open(&root, &busy)
            .unwrap()
            .append(yuki(), None, said("just now"))
            .unwrap();
        let convs = [seen(&quiet, None, None), seen(&busy, None, None)];
        let d = Digest::build_seen_since(
            &root,
            &tasks,
            &j2(),
            &convs,
            None,
            Some(SYNTHETIC_START + 1000),
        )
        .unwrap();
        let rooms: Vec<&str> = d.rooms.iter().map(|r| r.conv.0.as_str()).collect();
        assert_eq!(rooms, ["busy"]);
    }

    /// **A room this build can read no line of doesn't drop the others**
    /// (#1043 PR 3's review, M2): its newest entry can't be told, so it's read
    /// and finds nothing, where the quiet check failed the whole awareness
    /// block, every turn.
    #[test]
    fn a_room_this_build_can_read_no_line_of_leaves_the_others_shown() {
        let root = tmp();
        let tasks = Tasks::open(&root).unwrap();
        let (newer, busy) = (ConvId("newer".into()), ConvId("busy".into()));
        let only_newer = Timeline::open(&root, &newer).unwrap();
        std::fs::write(
            only_newer.path(),
            "{\"seq\":1,\"at\":1,\"conv\":\"newer\",\"actor\":{\"origin\":\"harness\"},\"cause\":null,\"kind\":\"from_a_newer_build\"}\n",
        )
        .unwrap();
        Timeline::open(&root, &busy)
            .unwrap()
            .append(yuki(), None, said("just now"))
            .unwrap();
        let convs = [seen(&newer, None, None), seen(&busy, None, None)];
        let d = Digest::build_seen_since(
            &root,
            &tasks,
            &j2(),
            &convs,
            None,
            Some(crate::test_support::SYNTHETIC_START),
        )
        .unwrap();
        assert!(d.rooms.iter().any(|r| r.conv == busy), "{:?}", d.rooms);
        assert!(
            d.rooms
                .iter()
                .filter(|r| r.conv == newer)
                .all(|r| r.last_active == 0),
            "{:?}",
            d.rooms
        );
    }
}
