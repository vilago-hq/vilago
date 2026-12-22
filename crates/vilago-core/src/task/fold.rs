//! The fold: one move applied to a row, and every row folded from its moves.

use super::model::{
    Change, ForWhom, Later, Mark, Offer, Output, Party, Row, RowKind, RowNote, Stopped, TaskAct,
    TaskId, Wait,
};
use super::store::Transition;
use super::tags::{add_tag, remove_tag, tag_of};

impl Row {
    /// **One move, applied to this row** (#1022 PR 5): what [`Row::fold`]
    /// does for every transition after the `Created`. A card's batch of taps
    /// applies each one it writes, so the next tap in the batch sees it
    /// (deploy's review of #1041).
    pub fn step(&mut self, t: &Transition) {
        let r = self;
        let (seq, act) = (t.seq, &t.act);
        // **A tag that changes nothing is nothing** (#2080, §2): a duplicate,
        // a sixth, one that isn't there to take off, or a word that isn't a
        // tag. So a stale card's second tap moves nothing, not even when the
        // row last moved.
        let tagged = match act {
            TaskAct::Tagged { tag } | TaskAct::Untagged { tag } => {
                let mut tags = r.tags.clone();
                let changed = if matches!(act, TaskAct::Tagged { .. }) {
                    add_tag(&mut tags, tag)
                } else {
                    remove_tag(&mut tags, tag)
                };
                if !changed {
                    return;
                }
                Some((tags, tag_of(tag).unwrap_or_default()))
            }
            _ => None,
        };
        // **The person's own act clears "unattended"** (#915):
        // they are present for what follows on this row.
        if let (
            Some(Party::Human { human: by }),
            Some(ForWhom::Person {
                human, unattended, ..
            }),
        ) = (&t.by, &mut r.for_whom)
        {
            if by == human {
                *unattended = false;
            }
        }
        let was_over = r.state.is_terminal();
        if let Some(s) = act.state() {
            r.state = s;
        }
        // **How it ended, and who handed it on** (#1070): an end sets it,
        // a reopen clears it, and a hand-on says by whom and when.
        match act {
            TaskAct::Closed { .. }
            | TaskAct::Failed { .. }
            | TaskAct::Declined { .. }
            | TaskAct::Cancelled { .. } => {
                r.ended_by = t.by.clone();
                r.ended_at = t.at;
            }
            TaskAct::Reassigned { .. } => {
                r.handed_by = t.by.clone();
                r.handed_at = t.at;
                r.handed_seq = seq;
            }
            _ => {}
        }
        // **A wait lasts until its reply, or until the row moves** (#1337):
        // a close, a hand-on or a cancel ends it as surely as a reply does.
        // A note, a date or an offer leaves it waiting.
        match act {
            TaskAct::Waiting { on, what, since } => {
                r.waiting = Some(Wait {
                    on: on.clone(),
                    what: what.clone(),
                    since: *since,
                    at: t.at,
                });
                r.answered = None;
            }
            TaskAct::Replied { .. } => r.answered = r.waiting.take(),
            _ if act.state().is_some() => {
                r.waiting = None;
                r.answered = None;
            }
            _ => {}
        }
        // **Marked, and paused for a stat** (#1649), or held while its agent
        // is paused (#2256 PR 6). A mark stands until it is changed; a pause
        // or a hold until the row moves again, and it says so in the row's
        // notes, which its next turn reads.
        match act {
            TaskAct::Reassigned {
                reason: Some(reason),
                ..
            } => {
                r.mark = r.mark.take().and_then(|mut m| {
                    m.level = reason.level?;
                    Some(m)
                });
                r.notes.push(RowNote {
                    by: t.by.clone(),
                    act: act.said(),
                    at: t.at,
                    seq,
                    text: reason.line.clone(),
                });
            }
            TaskAct::Marked { level, word } => {
                r.mark = level.map(|level| Mark {
                    level,
                    word: word.clone(),
                    seq,
                })
            }
            TaskAct::Paused { for_task } => {
                r.paused = Some(for_task.clone());
                r.notes.push(RowNote {
                    by: t.by.clone(),
                    act: act.said(),
                    at: t.at,
                    seq,
                    text: format!("for the stat task {}", for_task.0),
                });
            }
            // **Held while its agent is paused** (#2256 PR 6), as a pause
            // for a stat is: until the row moves again, with a note.
            TaskAct::Held { why } => {
                r.held = Some(why.clone());
                r.notes.push(RowNote {
                    by: t.by.clone(),
                    act: act.said(),
                    at: t.at,
                    seq,
                    text: format!("its agent was {why}"),
                });
            }
            _ if act.state().is_some() => {
                r.paused = None;
                r.held = None;
            }
            _ => {}
        }
        // **Stopped for its person, or ended another way** (#1296, step 5),
        // as it ends. **An end after an end keeps it** (deploy's review of
        // #1324, H2): a stale card's Withdraw on a stopped row would else
        // free what waits on its replacement. Only a reopen clears it, below.
        if !was_over && act.state().is_some_and(|s| s.is_terminal()) {
            r.stopped = match act {
                TaskAct::Cancelled {
                    stopped_for: Some(p),
                    replaced_by,
                    ..
                } => Some(Stopped {
                    for_whom: p.clone(),
                    replaced_by: replaced_by.clone(),
                }),
                _ => None,
            };
        }
        // **Live again, by a reopen or a hand-on** (the final review's I4):
        // it has ended for nobody.
        if !r.state.is_terminal() {
            r.ended_by = None;
            r.ended_at = 0;
            r.stopped = None;
        }
        match act {
            TaskAct::Declined { dropped, .. } => r.dropped = *dropped,
            TaskAct::Reopened { .. } => r.dropped = false,
            // **Handed on, it's live** (deploy's review of #1082, I1): a gift
            // its holder deleted, given on by its giver, is its new holder's
            // to do -- never open and deleted at once.
            TaskAct::Reassigned { .. } => r.dropped = false,
            // **A date brings it back** (#1022 PR 4): the person
            // has just said when, and the step starts again.
            TaskAct::Edited {
                due,
                repeat,
                notes,
                title,
            } => {
                if let Some(c) = due {
                    r.due = c.applied();
                    r.later = None;
                }
                // A repeat and notes leave Later as it is.
                if let Some(c) = repeat {
                    r.repeat = c.applied();
                }
                if let Some(c) = notes {
                    r.person_notes = c.applied();
                }
                // **A new title is whose words it is now** (#1070): never
                // cleared -- a Clear, which nothing writes, changes nothing.
                if let Some(Change::Set { to }) = title {
                    r.title = Some(to.clone());
                    r.titled_by = t.by.clone();
                }
            }
            TaskAct::PutOff { step, until } => {
                r.later = Some(Later {
                    step: *step,
                    until: until.clone(),
                })
            }
            TaskAct::BroughtBack => r.later = None,
            // **An offer, one per agent** (#1022 PR 7): the newest stands.
            TaskAct::Offered { note } => {
                if let Some(by) = &t.by {
                    r.offers.retain(|o| o.by != *by);
                    r.offers.push(Offer {
                        by: by.clone(),
                        note: note.clone(),
                        at: t.at,
                    });
                }
            }
            TaskAct::OfferAnswered { of, .. } => r.offers.retain(|o| o.by != *of),
            // **A comment, or a note, is a line on the row, and no result**
            // (#1022 PR 7; #1071): the outcome note stays what came of it.
            TaskAct::Commented { text } | TaskAct::Noted { text } => r.notes.push(RowNote {
                by: t.by.clone(),
                act: act.said(),
                at: t.at,
                seq,
                text: text.clone(),
            }),
            // **A tag added or taken off** (#2080, §2), with a note saying
            // who: "tagged" or "untagged", and the tag.
            TaskAct::Tagged { .. } | TaskAct::Untagged { .. } => {
                if let Some((tags, tag)) = tagged {
                    r.tags = tags;
                    r.notes.push(RowNote {
                        by: t.by.clone(),
                        act: act.said(),
                        at: t.at,
                        seq,
                        text: tag,
                    });
                }
            }
            _ => {}
        }
        r.last_moved = seq;
        r.moved_at = t.at;
        r.conv = t.conv.clone();
        if let TaskAct::Reassigned { to, reason, .. } = act {
            r.addressee = to.clone();
            // **Its kind follows** (deploy's M1 on #1034): handed
            // to an agent it is that agent's work, handed to a
            // person it is theirs -- and the seat-only rule and
            // Delete go by whose it is now.
            r.kind = RowKind::of(r.verb, &r.addressee);
            // **And its Later** (deploy's review of #1041): an
            // agent's row has none, and nothing could clear it.
            r.later = None;
            // **And its person's own notes, which were theirs, as Later is**
            // (PR 5's final review, I1). **Not its repeat** (#1072, LLD
            // proposed 13): a repeat is the task's, as New task for someone
            // else keeps one.
            // A child can only move between this same person's agents.
            // Its instructions still belong to that person.
            if reason.is_none() || r.parent.is_none() {
                r.person_notes = None;
            }
        }
        if let Some(n) = act.note() {
            r.outcome_note = Some(n.to_string());
            r.notes.push(RowNote {
                by: t.by.clone(),
                act: act.said(),
                at: t.at,
                seq,
                text: n.to_string(),
            });
        }
        // ACCUMULATED, not replaced. A row that was declined with a
        // half-written file and then closed with a finished one has
        // produced both, and the successor's work is not erased by
        // finishing it. Deduplicated because writing a file twice
        // is ordinary.
        for f in act.produced() {
            if !r.produced.contains(f) {
                r.produced.push(f.clone());
            }
            r.produced_in.insert(
                f.clone(),
                crate::results::Place {
                    room: t.conv.clone(),
                    by: t.by.clone(),
                    at: t.at,
                },
            );
        }
        for l in act.links() {
            if !r.links.contains(l) {
                r.links.push(l.clone());
            }
        }
        if !act.produced().is_empty() || !act.links().is_empty() {
            r.outputs.push(Output {
                seq,
                by: t.by.clone(),
                files: act.produced().to_vec(),
                links: act.links().to_vec(),
            });
        }
    }
}

// ---------------------------------------------------------------------------

/// Rows folded from `all`, newest **activity** first.
pub(crate) fn fold_rows(all: &[Transition]) -> Vec<Row> {
    use std::collections::BTreeMap;
    let mut by_task: BTreeMap<TaskId, Vec<&Transition>> = BTreeMap::new();
    for t in all {
        by_task.entry(t.id.clone()).or_default().push(t);
    }
    let mut rows: Vec<Row> = by_task
        .iter()
        .filter_map(|(id, ts)| Row::fold(ts.iter().copied(), id))
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.last_moved));
    rows
}
