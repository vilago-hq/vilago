//! The acts a tap or a tool builds.

use super::model::{check_note, title, Change, DueDate, Party, Row, TaskAct, DAY_FORMAT};

/// [`act_from`], **with the web links a close carries** (#1022 PR 8): https
/// only ([`crate::results::check_links`]), on a close or a decision and
/// nothing else.
pub fn act_with_links(
    action: &str,
    note: Option<String>,
    to: Option<Party>,
    files: Vec<String>,
    links: Vec<String>,
) -> Result<TaskAct, String> {
    let act = act_from(action, note, to, files)?;
    if links.is_empty() {
        return Ok(act);
    }
    crate::results::check_links(&links)?;
    match (action, act) {
        (
            "close" | "decide",
            TaskAct::Closed {
                note,
                files,
                decided,
                ..
            },
        ) => Ok(TaskAct::Closed {
            note,
            files,
            decided,
            links,
        }),
        _ => Err("only a close carries links".into()),
    }
}

/// Builds the transition for an action name, once [`authorize`] has passed.
pub fn act_from(
    action: &str,
    note: Option<String>,
    to: Option<Party>,
    files: Vec<String>,
) -> Result<TaskAct, String> {
    check_note(note.as_deref())?;
    // **A decision and a failure say why** (#534): "decided" with nothing
    // after it tells the room nothing, and neither does "could not do it".
    let noted = |refusal: &str| {
        note.as_deref()
            .is_some_and(|n| !n.trim().is_empty())
            .then_some(())
            .ok_or_else(|| refusal.to_string())
    };
    Ok(match action {
        "claim" => TaskAct::Claimed,
        "close" => TaskAct::Closed {
            note,
            files,
            decided: false,
            links: Vec::new(),
        },
        "decide" => {
            noted("a decision needs a note saying what was decided")?;
            TaskAct::Closed {
                note,
                files,
                decided: true,
                links: Vec::new(),
            }
        }
        "decline" => TaskAct::Declined {
            note,
            files,
            dropped: false,
        },
        "delete" => TaskAct::Declined {
            note,
            files,
            dropped: true,
        },
        "restore" => TaskAct::Reopened { note },
        "answer" => {
            noted("an answer says what was answered")?;
            // **The person's words, and nothing else** (deploy's M3 on
            // #1034): files would be credited to them on the card and the
            // room's line.
            if !files.is_empty() {
                return Err("an answer is its person's words; it carries no files".into());
            }
            TaskAct::Closed {
                note,
                files,
                decided: true,
                links: Vec::new(),
            }
        }
        "fail" => {
            noted("a fail needs a note saying what stopped it")?;
            TaskAct::Failed { note, files }
        }
        "cancel" => TaskAct::cancelled(note),
        // **A stop is its agent's** (#1296, step 5), made by `task_act`'s
        // own `stop`, which builds the act itself: never a card's tap.
        "stop" => return Err("a stop is made by the agent working it, not here".to_string()),
        // **A wait is its agent's too** (#1337), made by `task_act`'s own
        // `wait`, which knows whom it waits for.
        "wait" => return Err("a wait is made by the agent working it, not here".to_string()),
        "reopen" => TaskAct::Reopened { note },
        // **A comment is a note** (#1022 PR 7; #1070): an older card's or
        // session's word for one. Nothing writes a new `Commented`.
        "comment" => {
            noted("a comment says something")?;
            TaskAct::Noted {
                text: note.unwrap_or_default(),
            }
        }
        // **A note** (#1071) says something: 1 to NOTE_MAX characters.
        "note" => {
            noted("a note says something")?;
            TaskAct::Noted {
                text: note.unwrap_or_default(),
            }
        }
        "reassign" => TaskAct::Reassigned {
            to: to.ok_or_else(|| "a reassign needs somebody to reassign to".to_string())?,
        },
        "now" => TaskAct::BroughtBack,
        // **A mark says whose word it is** (#1649), which [`mark`] is given.
        "urgent" | "stat" | "not_urgent" => {
            return Err(format!("{action} is built with whose word it is"))
        }
        // Built by the harness, from the row and the person's own day.
        "when" | "later" | "notes" => {
            return Err(format!(
                "{action} is built by the harness from the row and the person's day"
            ))
        }
        other => return Err(format!("unknown act {other:?}")),
    })
}

/// **The next Later** (#1022 PR 4, LLD Proposed 2 and 3) from `today`, a day
/// in the person's zone: one step on from the row's, at most Someday.
/// 1 is tomorrow, 2 the first Monday after today, 3 the 1st of next month,
/// 4 Someday.
pub fn put_off(row: &Row, today: chrono::NaiveDate) -> TaskAct {
    use chrono::Datelike;
    let step = row.later.as_ref().map_or(1, |l| (l.step + 1).min(4));
    let until = match step {
        1 => today.succ_opt(),
        2 => today.checked_add_days(chrono::Days::new(
            7 - u64::from(today.weekday().num_days_from_monday()),
        )),
        3 => {
            let (y, m) = if today.month() == 12 {
                (today.year() + 1, 1)
            } else {
                (today.year(), today.month() + 1)
            };
            chrono::NaiveDate::from_ymd_opt(y, m, 1)
        }
        _ => None,
    };
    TaskAct::PutOff {
        step,
        until: until.map(|d| d.format(DAY_FORMAT).to_string()),
    }
}

/// **The card's When** (#1022 PR 4): a date set, or cleared with `None`.
pub fn when(due: Option<DueDate>) -> TaskAct {
    TaskAct::Edited {
        due: Some(match due {
            Some(to) => Change::Set { to },
            None => Change::Clear,
        }),
        repeat: None,
        notes: None,
        title: None,
    }
}

/// **Urgent, stat, or neither** (#1649), on `word`, a person's: the act
/// for `action`, one of [`Action::Urgent`], [`Action::Stat`] and
/// [`Action::NotUrgent`].
pub fn mark(action: super::Action, word: crate::ids::HumanId) -> Result<TaskAct, String> {
    use super::model::Urgency;
    let level = match action {
        super::Action::Urgent => Some(Urgency::Urgent),
        super::Action::Stat => Some(Urgency::Stat),
        super::Action::NotUrgent => None,
        other => return Err(format!("{other} isn't a mark")),
    };
    Ok(TaskAct::Marked { level, word })
}

/// **A new title** (#1070, LLD §1): checked as a title is ([`title`]).
pub fn retitle(s: &str) -> Result<TaskAct, String> {
    Ok(TaskAct::Edited {
        due: None,
        repeat: None,
        notes: None,
        title: Some(Change::Set { to: title(s)? }),
    })
}
