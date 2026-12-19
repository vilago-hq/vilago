//! Schedules: a cron expression, a prompt, and the conversation it fires in.
//!
//! A schedule is a standing instruction the owner created. When it comes due,
//! the harness appends a `Fired` event to that conversation's timeline and runs
//! the same walk a message runs, with the prompt as what the room is answering.
//! The design is [`docs/designs/2026-09-19-scheduled-jobs.md`](../../../docs/designs/2026-09-19-scheduled-jobs.md);
//! this module is the store and the time arithmetic, and nothing here knows
//! about dc-core or a turn.
//!
//! **Acts, folded.** `schedules.jsonl` is append-only like the task store, and
//! the live set is a fold over it. A whole-file store was the alternative and
//! n-way's `schedulesLive` guard is the reason it is not this one: a save that
//! runs before the file is loaded writes an empty list back and every schedule
//! is erased. Nothing here can erase anything.
//!
//! **The id is the append sequence, `s<seq>`.** The design said eight hex
//! characters; the store's own sequence number is the same idea with no random
//! source and no collision window, exactly as `TaskId` is `t<seq>`. The id is
//! read by people in a chat, so short matters.
//!
//! **Due is a cursor, not a policy.** The caller keeps the time it last
//! examined; a recurring schedule is due when its next match after that cursor
//! is at or before now. That skips every slot missed while the process was down
//! by construction, and makes the tick interval a latency knob rather than a
//! correctness one. Only one-shots need anything else, and they store an
//! absolute time.

use crate::ids::{ConvId, HumanId};
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, LocalResult, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A schedule's identity. Minted from the store's append sequence.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ScheduleId(pub String);

/// One standing instruction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: ScheduleId,
    /// The conversation it was created in and fires into. For a group this is
    /// dc-core's `grpid`; for a 1:1 the ordered pair of addresses. **A job
    /// set on a work turn is bound to its agent's own one-to-one with its
    /// person** (#1372), not the chat the row was raised in: see
    /// [`Schedule::agent`].
    pub conv: ConvId,
    /// As written by the owner. Always the five-field minutes-first dialect.
    pub cron: String,
    pub prompt: String,
    /// False for a one-shot, whose `fire_at` is the whole of its timing.
    pub recurring: bool,
    pub created_at: u64,
    /// The owner. A schedule has no other author — `schedule_job` is
    /// `OwnerOnly`, so the requester at creation is always a person. Their
    /// envoy may set it up for them, which [`Schedule::envoy`] records, or for
    /// a visitor who asked it, which [`Schedule::visitor`] records (#971 PR
    /// 4b); either way the job is recorded as the envoy's person's.
    pub created_by: HumanId,
    pub expires_at: Option<u64>,
    /// One-shot only: the absolute instant it fires, stored rather than
    /// recomputed from the cron. `next()` on a date-specific expression can
    /// return a future date for a "past" one, so "has it passed?" cannot be
    /// asked of the cron.
    pub fire_at: Option<u64>,
    /// When it last fired, kept for the operator. Informational: due is decided
    /// by the cursor, not by this.
    pub last_fired: Option<u64>,
    /// **Set when a fire was refused and the room was told; cleared by the next
    /// fire.** A recurring job in an unattended room is refused on every slot,
    /// and saying so every time is a message every five minutes for ever. Once
    /// per run of refusals reaches the owner without becoming the noise the
    /// notice is meant to prevent.
    #[serde(default)]
    pub told_refused: bool,
    /// **Its person asked to be rung for this job** (#935 1b). **No longer
    /// read** (#1045; Yuki, 2026-10-13: "drop it for jobs"): any turn one of
    /// their own jobs fires may ring them, under the same guard, and its
    /// prompt says whether to. `schedule_job` writes it false. Kept so an
    /// older build reads the store, and gates on it again after a rollback.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub may_call: bool,
    /// **A ring note set it up** (#1023, Yuki 2026-10-18): each turn it
    /// fires runs with the ring's reduced grant (`ToolCtx::reduced`), as the
    /// note did. Absent, and false, on every job made otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reduced: bool,
    /// **The envoy that set it up** (#971 M5; Yuki, 2026-10-23): each turn
    /// it fires is nobody's request, not its person's, since an envoy reads
    /// people who aren't theirs. Absent on every job made otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envoy: Option<crate::ids::InstanceKey>,
    /// **The visitor who asked for it** (#971 PR 4b; Yuki, 2026-10-27): an
    /// envoy set it up when they asked, and each turn it fires is theirs --
    /// nobody's on this install, offered only to envoys. Kept when their
    /// visit ends. Absent on every job made otherwise. **A build without it**
    /// (before #971 PR 4b) reads the line and fires the job as its envoy's:
    /// nobody's, but offered to ordinary agents too, and once the visit has
    /// ended with nothing visitor-specific in the way. Delete visitors' jobs
    /// before rolling back past it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visitor: Option<crate::task::AskedBy>,
    /// **Its timing, as its person set it on the Board** (#1045): when
    /// present, it and not `cron` says when a recurring job runs. A timing
    /// of `Once` comes with `recurring: false` and its instant in `fire_at`,
    /// so a one-time job is a one-shot to everything that reads one. Absent
    /// on every job nobody has edited. **A build without it** (before #1045)
    /// reads the line and runs the job on its `cron`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Timing>,
    /// **When its person last edited it on the Board** (#1045): no slot
    /// before then is fired for, as none before it was created is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<u64>,
    /// **The agent that set it up on a work turn** (#1372): it fires on that
    /// agent's account and no other, in the agent's own one-to-one with its
    /// person, which is where it is bound. A row can be raised in another
    /// agent's one-to-one: j9 raised j2's review rows in Yuki's chat with j9
    /// (2026-10-31), so j2's merge jobs s252 to s256 were bound there and the
    /// first fired as a j9 turn. Absent on every job made otherwise. **A
    /// build without it** reads the line and fires the job on whichever of
    /// its person's agents is in its chat, which in that agent's one-to-one
    /// is the same agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<crate::ids::InstanceKey>,
    /// **A quiet job** (#1933, `docs/designs/2026-11-23-quiet-jobs.md`):
    /// its runs post nothing unless they find news, which [`Schedule::news`]
    /// says. Absent, and false, on every job made otherwise, which reads as
    /// ordinary: its runs post their replies, as before. **A build without
    /// it** reads the line and fires the job as an ordinary one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// **What counts as news, for a quiet job**, in its person's words, as
    /// `schedule_job` was given it. At most [`NEWS_MAX`] characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub news: Option<String>,
    /// **What its last run found** (#1933), folded from the newest
    /// [`ScheduleAct::Noted`]: kept for its next run, and never posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_note: Option<JobNote>,
    /// **What it last told its person** (#1933), folded from the newest
    /// [`ScheduleAct::Told`]: so a run can tell news from what was said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_told: Option<JobNote>,
    /// **Its runs are failing, since when** (#1933), folded from
    /// [`ScheduleAct::Failing`]: said once when it starts, and cleared when a
    /// run works again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_since: Option<u64>,
    /// **When its failing was last said** (#1933, step 3): when it started,
    /// or the last day's reminder, folded from the newest failing
    /// [`ScheduleAct::Failing`]. One reminder a day goes while it lasts
    /// (Yuki, 23 Nov), and working again clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_said: Option<u64>,
    /// **It ended itself, when and with what line** (#1933), folded from
    /// [`ScheduleAct::Ended`]. An ended job isn't live; [`Schedules::get`]
    /// still has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<JobNote>,
    /// **A quiet job woken by mail, not by a clock** (#1933, step 4; Yuki's
    /// pick 5): a new mail in its person's own mail from one of these
    /// addresses, with these words in its subject if any, wakes its run.
    /// Such a job has no `cron` and no `fire_at`, and isn't `recurring`, so
    /// no clock fires it, this build's or an older one's. **A build without
    /// it** reads the line as a one-shot with no time, which it never fires
    /// and never reaps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_mail: Option<MailWake>,
    /// **The mail it has seen** (#1933, step 4), by message id, the newest
    /// [`MAIL_SEEN_KEPT`] of them, folded from [`ScheduleAct::Looked`]: what
    /// was there when it was first looked at, and what has woken it since. A
    /// mail wakes it once, and one there before it was looked at never does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mail_seen: Vec<String>,
    /// **When its mail was first looked at** (#1933, step 4; j2 on #1975):
    /// the baseline. Until then nothing wakes it: the first look keeps what
    /// is already there as seen. After it, any new mail from its addresses
    /// wakes it, whatever its own date says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_baseline: Option<u64>,
    /// **When mail last woke a run of it** (#1933, step 4; j2 on #1975): the
    /// next waits [`QUIET_FLOOR_SECS`], as a quiet job on a clock does, and
    /// takes the mail that came meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mail_woke_at: Option<u64>,
}

/// **What wakes a mail-woken quiet job** (#1933, step 4): who the mail is
/// from, and words its subject has, all of them, if any.
///
/// **Or any mail** (#1932 step 1, #2019): `any` wakes it for any of its
/// person's mail that may ask them something, and `from` is empty. Before any
/// model runs the harness drops bulk mail, no-reply and notification senders
/// and the person's own ([`crate::mailfilter`]); `hours` is when it may wake,
/// in the person's zone, and mail that came outside them wakes one run when
/// they open.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailWake {
    pub from: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subject: Vec<String>,
    /// Any mail that may ask the person something, not a named sender's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub any: bool,
    /// When it may wake, in the person's zone. `None` is all day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hours: Option<Hours>,
}

/// **A window of the day**, in minutes from midnight: `from` up to but not
/// including `to`. In the person's own zone, never the server's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hours {
    pub from: u16,
    pub to: u16,
}

impl Hours {
    /// **The window Yuki chose for mail** (#2019, answer 6): 8am to 8pm.
    pub const MAIL: Hours = Hours {
        from: 8 * 60,
        to: 20 * 60,
    };

    /// `08:00-20:00` (a hyphen or an en dash), `from` before `to`.
    pub fn parse(s: &str) -> Option<Hours> {
        let (a, b) = s.split_once(['-', '\u{2013}'])?;
        let minutes = |t: &str| -> Option<u16> {
            let (h, m) = t.trim().split_once(':')?;
            let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?);
            (h < 24 && m < 60).then_some(h * 60 + m)
        };
        let (from, to) = (minutes(a)?, minutes(b)?);
        (from < to).then_some(Hours { from, to })
    }

    /// Whether `minute` (from midnight) is in the window.
    pub fn contains(&self, minute: u16) -> bool {
        minute >= self.from && minute < self.to
    }

    /// `8:00 to 20:00`, as the Board's Jobs tab says it.
    pub fn said_plain(&self) -> String {
        format!(
            "{}:{:02} to {}:{:02}",
            self.from / 60,
            self.from % 60,
            self.to / 60,
            self.to % 60
        )
    }

    /// `08:00-20:00`.
    pub fn said(&self) -> String {
        format!(
            "{:02}:{:02}-{:02}:{:02}",
            self.from / 60,
            self.from % 60,
            self.to / 60,
            self.to % 60
        )
    }
}

impl MailWake {
    /// Whether a mail from `from`, with `subject`, is one: its address is
    /// one of [`MailWake::from`], whatever the case, as is a display name
    /// around it (`Ana <ana@example.org>`), and its subject has every word.
    pub fn matches(&self, from: &str, subject: &str) -> bool {
        let from = from.to_lowercase();
        let address = match (from.rfind('<'), from.rfind('>')) {
            (Some(a), Some(b)) if a < b => from[a + 1..b].trim().to_string(),
            _ => from.trim().to_string(),
        };
        let subject = subject.to_lowercase();
        (self.any || self.from.iter().any(|f| f.trim().to_lowercase() == address))
            && self
                .subject
                .iter()
                .all(|w| subject.contains(&w.trim().to_lowercase()))
    }

    /// In words, as a job's timing is said: "when mail from ana@example.org
    /// arrives", with "about \"Thursday\"" for subject words.
    pub fn said(&self) -> String {
        let about = if self.subject.is_empty() {
            String::new()
        } else {
            format!(" about \"{}\"", self.subject.join(" "))
        };
        if self.any {
            let hours = self
                .hours
                .map(|h| format!(", {}", h.said_plain()))
                .unwrap_or_default();
            return format!("when new mail comes{about}{hours}");
        }
        format!("when mail from {}{about} arrives", self.from.join(" or "))
    }
}

/// **The first line of the prompt of the job Setup's question makes** (#2019,
/// step 3): a job has no title of its own, so its first line is it. The Board
/// shows this one as "Draft replies to mail", with "Turn it off".
pub const MAIL_REPLIES_TITLE: &str = "Draft replies to mail";

/// **How many mails a mail-woken job remembers waking it** (#1933, step 4).
pub const MAIL_SEEN_KEPT: usize = 600;

/// **The most addresses a mail-woken job wakes for** (#1933, step 4).
pub const MAIL_FROM_MAX: usize = 5;

/// **The most mails an any-mail run is woken by** (#2019): the newest, and
/// the rest wake the next run.
pub const ANY_MAIL_WOKEN_AT_MOST: usize = 20;

/// **A dated line kept with a job** (#1933): its last run's note, what it
/// last told its person, or the line it ended with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobNote {
    pub at: u64,
    pub text: String,
}

/// **The most of a quiet job's news that is kept** (#1933), in characters.
pub const NEWS_MAX: usize = 500;

/// **The most of a run's note that is kept** (#1933), in characters.
pub const NOTE_MAX: usize = 1_000;

/// **The most of what a run told, or ended with, that is kept** (#1933), in
/// characters: `job_speaks`'s own limit.
pub const TOLD_MAX: usize = 500;

/// **The shortest gap between a quiet job's runs** (#1933, the design's
/// question 6): a model turn a run, so at most one every 10 minutes.
pub const QUIET_FLOOR_SECS: u64 = 10 * 60;

/// **How often the harness asks mxr to sync each person's mail, in
/// minutes** (#2022; Yuki, 25 Nov: every 15 minutes, from every minute).
/// The one number: [`MAIL_SYNC_EVERY_SECS`] is made from it, and so is
/// every word an agent reads about it -- `schedule_job`'s, the mail note,
/// a woken job's -- inside `concat!` too, so none says another. A sign-in
/// code's wait syncs every 30 s whatever this is, and a search or a read
/// syncs first when the last sync is over a minute old.
#[macro_export]
macro_rules! mail_sync_minutes {
    () => {
        15
    };
}

/// [`mail_sync_minutes!`] in seconds.
pub const MAIL_SYNC_EVERY_SECS: u64 = crate::mail_sync_minutes!() * 60;

// Its words say "minutes".
const _: () = assert!(crate::mail_sync_minutes!() > 1);

/// One act on a schedule. The store is the fold of these.
///
/// `Created` is the largest variant, and more so since it records the
/// visitor who asked (#971 PR 4b). A line of the store, read and folded
/// whole: boxing it would buy nothing a file read notices, as the task
/// store's `TaskAct` says.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum ScheduleAct {
    Created {
        seq: u64,
        at: u64,
        schedule: Schedule,
    },
    /// The slot was consumed: the harness held the conversation's lane and the
    /// walk was run. A one-shot is done at this point, and any earlier refusal
    /// notice is spent — a later run of refusals is said again.
    Fired { seq: u64, at: u64, id: ScheduleId },
    /// A fire the harness refused to offer — the room is unattended. **The
    /// schedule is still live**: this records that the refusal was said, not
    /// that the job is done.
    Refused { seq: u64, at: u64, id: ScheduleId },
    /// A schedule that will never be delivered — a one-shot whose time passed
    /// while the harness was down, or a row whose expression this build cannot
    /// read. The reason is what the room is told.
    Missed {
        seq: u64,
        at: u64,
        id: ScheduleId,
        why: String,
    },
    Deleted {
        seq: u64,
        at: u64,
        id: ScheduleId,
        /// **Who deleted it, when a person did from their own card** (#965,
        /// the Board's Scheduled Jobs). Absent for a delete through the
        /// `delete_schedule` tool and on every act written before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<HumanId>,
    },
    /// **Its person edited it on the Board** (#1045): what it does, its
    /// timing, or both. The fold applies it over `Created`. **A build
    /// without it** skips the line, and runs the job on its original cron
    /// with its original prompt.
    Edited {
        seq: u64,
        at: u64,
        id: ScheduleId,
        by: HumanId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timing: Option<Retimed>,
    },
    /// **What a quiet job's run found** (#1933), kept for its next run.
    /// **A build without it** skips the line.
    Noted {
        seq: u64,
        at: u64,
        id: ScheduleId,
        text: String,
    },
    /// **What a quiet job's run told its person** (#1933). **A build without
    /// it** skips the line.
    Told {
        seq: u64,
        at: u64,
        id: ScheduleId,
        text: String,
    },
    /// **A job's runs started failing, or work again, and that was said**
    /// (#1933). **A build without it** skips the line.
    Failing {
        seq: u64,
        at: u64,
        id: ScheduleId,
        failing: bool,
    },
    /// **A quiet job ended itself** (#1933), with the line it said: it's no
    /// longer live. **A build without it** skips the line, and fires the job
    /// on: a rollback past this restarts ended jobs.
    Ended {
        seq: u64,
        at: u64,
        id: ScheduleId,
        line: String,
    },
    /// **A mail-woken job's mail, looked at** (#1933, step 4), by message
    /// id: none of them wakes it again. `woke` when they woke a run; else
    /// the first look's baseline, what was there already. **A build without
    /// it** skips the line.
    Looked {
        seq: u64,
        at: u64,
        id: ScheduleId,
        seen: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        woke: bool,
    },
}

/// **A new timing, and what it decides of the job** (#1045): whether it
/// repeats, when a one-time job runs, and when one that ends stops --
/// worked out on its person's clock when it was saved, so the fold needs no
/// clock ([`crate::zones::Wall::retimed`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retimed {
    pub timing: Timing,
    /// A one-time job's instant; absent on one that repeats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_at: Option<u64>,
    /// The start of the day after its last; absent on one that doesn't end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

/// **The longest a job's prompt is saved from the Board** (#1045), and the
/// most of one its card is sent, so one it can edit is shown whole.
pub const PROMPT_MAX: usize = 2_000;

/// Why `prompt` can't be what a job does, or `Ok` (#1045).
pub fn check_prompt(prompt: &str) -> Result<(), String> {
    let n = prompt.chars().count();
    if prompt.trim().is_empty() {
        Err("what it does can't be empty".into())
    } else if n > PROMPT_MAX {
        Err(format!("what it does is at most 2,000 characters, not {n}"))
    } else {
        Ok(())
    }
}

/// **What a quiet job's runs keep, applied to `s`** (#1933): its note, what
/// it told, whether it's failing, and how it ended. Any other act is left.
fn kept(s: &mut Schedule, act: ScheduleAct) {
    match act {
        ScheduleAct::Noted { at, text, .. } => s.last_note = Some(JobNote { at, text }),
        ScheduleAct::Told { at, text, .. } => s.last_told = Some(JobNote { at, text }),
        ScheduleAct::Failing { at, failing, .. } => {
            s.failing_since = if failing {
                s.failing_since.or(Some(at))
            } else {
                None
            };
            s.failing_said = failing.then_some(at);
        }
        ScheduleAct::Ended { at, line, .. } => s.ended = Some(JobNote { at, text: line }),
        ScheduleAct::Looked { at, seen, woke, .. } => {
            s.mail_baseline = s.mail_baseline.or(Some(at));
            if woke {
                s.mail_woke_at = Some(at);
            }
            for m in seen {
                if !s.mail_seen.contains(&m) {
                    s.mail_seen.push(m);
                }
            }
            let over = s.mail_seen.len().saturating_sub(MAIL_SEEN_KEPT);
            s.mail_seen.drain(..over);
        }
        _ => {}
    }
}

/// **The job an act of [`kept`]'s is about**, or `None` for any other act.
fn kept_for(a: &ScheduleAct) -> Option<&ScheduleId> {
    match a {
        ScheduleAct::Noted { id, .. }
        | ScheduleAct::Told { id, .. }
        | ScheduleAct::Failing { id, .. }
        | ScheduleAct::Ended { id, .. }
        | ScheduleAct::Looked { id, .. } => Some(id),
        _ => None,
    }
}

/// `text` trimmed, and at most `max` characters of it.
fn capped(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

/// `edit`'s changes, applied to `s`.
fn apply_edit(s: &mut Schedule, at: u64, prompt: Option<String>, timing: Option<Retimed>) {
    if let Some(p) = prompt {
        s.prompt = p;
    }
    if let Some(r) = timing {
        s.recurring = !matches!(r.timing, Timing::Once { .. });
        s.fire_at = r.fire_at;
        s.expires_at = r.expires_at;
        s.timing = Some(r.timing);
        // A new timing is a new run of slots: a refusal is said again.
        s.told_refused = false;
    }
    s.edited_at = Some(at);
}

impl crate::jsonl::Seq for ScheduleAct {
    fn seq(&self) -> u64 {
        match self {
            Self::Created { seq, .. }
            | Self::Fired { seq, .. }
            | Self::Refused { seq, .. }
            | Self::Missed { seq, .. }
            | Self::Deleted { seq, .. }
            | Self::Edited { seq, .. }
            | Self::Noted { seq, .. }
            | Self::Told { seq, .. }
            | Self::Failing { seq, .. }
            | Self::Ended { seq, .. }
            | Self::Looked { seq, .. } => *seq,
        }
    }
}

/// **The folds [`Schedules::folded`] remembers, by the store's file**, as
/// before: the install's (#1669, step 4 of #1661).
#[derive(Default)]
#[allow(clippy::type_complexity)]
struct Folded(
    std::sync::Mutex<std::collections::HashMap<PathBuf, (u64, BTreeMap<ScheduleId, Schedule>)>>,
);

/// The store, one per install beside `tasks.jsonl`.
pub struct Schedules {
    entries: crate::jsonl::Appender<ScheduleAct>,
}

impl Schedules {
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: crate::jsonl::Appender::new(root.join("schedules.jsonl")),
        })
    }

    pub fn path(&self) -> &Path {
        self.entries.path()
    }

    /// Every act, oldest first.
    pub fn all(&self) -> Result<Vec<ScheduleAct>> {
        self.entries.read_all()
    }

    /// Post a schedule. The id is minted here, from the append sequence.
    ///
    /// `fire_at` is computed by the caller, because computing it needs a
    /// timezone and a clock and this store has neither — see [`one_shot_time`].
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &self,
        conv: ConvId,
        cron: String,
        prompt: String,
        recurring: bool,
        created_by: HumanId,
        expires_at: Option<u64>,
        fire_at: Option<u64>,
        may_call: bool,
        now: u64,
    ) -> Result<Schedule> {
        self.create_with(
            conv, cron, prompt, recurring, created_by, expires_at, fire_at, may_call, false, now,
        )
    }

    /// [`Schedules::create`], and whether a ring note set it up (#1023):
    /// see [`Schedule::reduced`].
    #[allow(clippy::too_many_arguments)]
    pub fn create_with(
        &self,
        conv: ConvId,
        cron: String,
        prompt: String,
        recurring: bool,
        created_by: HumanId,
        expires_at: Option<u64>,
        fire_at: Option<u64>,
        may_call: bool,
        reduced: bool,
        now: u64,
    ) -> Result<Schedule> {
        self.create_as(
            conv, cron, prompt, recurring, created_by, expires_at, fire_at, may_call, reduced,
            None, now,
        )
    }

    /// [`Schedules::create_with`], and the envoy that set it up (#971 M5):
    /// see [`Schedule::envoy`].
    #[allow(clippy::too_many_arguments)]
    pub fn create_as(
        &self,
        conv: ConvId,
        cron: String,
        prompt: String,
        recurring: bool,
        created_by: HumanId,
        expires_at: Option<u64>,
        fire_at: Option<u64>,
        may_call: bool,
        reduced: bool,
        envoy: Option<crate::ids::InstanceKey>,
        now: u64,
    ) -> Result<Schedule> {
        self.create_any(
            conv, cron, prompt, recurring, created_by, expires_at, fire_at, may_call, reduced,
            envoy, None, None, None, None, now,
        )
    }

    /// **A quiet job** (#1933): made as [`Schedules::create_as`],
    /// [`Schedules::create_for_a_visitor`] or
    /// [`Schedules::create_for_its_agent`] would make it, from the same
    /// `envoy`, `visitor` and `agent`, and marked quiet with `news`, in the
    /// one `Created` act: a job is never there ordinary first and quiet
    /// after. `news` is refused when empty, and kept to [`NEWS_MAX`].
    #[allow(clippy::too_many_arguments)]
    pub fn create_quiet(
        &self,
        conv: ConvId,
        cron: String,
        prompt: String,
        recurring: bool,
        created_by: HumanId,
        expires_at: Option<u64>,
        fire_at: Option<u64>,
        reduced: bool,
        envoy: Option<crate::ids::InstanceKey>,
        visitor: Option<crate::task::AskedBy>,
        agent: Option<crate::ids::InstanceKey>,
        news: &str,
        now: u64,
    ) -> Result<Schedule> {
        let news: String = news.trim().chars().take(NEWS_MAX).collect();
        if news.is_empty() {
            bail!("a quiet job needs what counts as news");
        }
        self.create_any(
            conv,
            cron,
            prompt,
            recurring,
            created_by,
            expires_at,
            fire_at,
            false,
            reduced,
            envoy,
            visitor,
            agent,
            Some(news),
            None,
            now,
        )
    }

    /// **A quiet job woken by mail** (#1933, step 4): no clock, so no
    /// `cron` and no `fire_at`. Only its person's own, in their one-to-one
    /// with `agent`'s person's agent, which `schedule_job` makes sure of: no
    /// envoy, visitor or ring note. `on_mail` needs an address, at most
    /// [`MAIL_FROM_MAX`].
    #[allow(clippy::too_many_arguments)]
    pub fn create_on_mail(
        &self,
        conv: ConvId,
        prompt: String,
        created_by: HumanId,
        expires_at: Option<u64>,
        agent: Option<crate::ids::InstanceKey>,
        news: &str,
        on_mail: MailWake,
        now: u64,
    ) -> Result<Schedule> {
        let news: String = news.trim().chars().take(NEWS_MAX).collect();
        if news.is_empty() {
            bail!("a quiet job needs what counts as news");
        }
        if on_mail.any {
            if !on_mail.from.is_empty() {
                bail!("a job woken by any mail names no addresses");
            }
        } else if on_mail.from.is_empty() || on_mail.from.len() > MAIL_FROM_MAX {
            bail!("a job woken by mail needs one to {MAIL_FROM_MAX} addresses");
        }
        if on_mail.hours.is_some() && !on_mail.any {
            bail!("hours are for a job woken by any mail");
        }
        self.create_any(
            conv,
            String::new(),
            prompt,
            false,
            created_by,
            expires_at,
            None,
            false,
            false,
            None,
            None,
            agent,
            Some(news),
            Some(on_mail),
            now,
        )
    }

    /// **Mail of `id`'s, looked at** (#1933, step 4): none wakes it again.
    /// `woke` when they woke a run, else the first look's baseline.
    pub fn looked(&self, id: &ScheduleId, at: u64, seen: &[String], woke: bool) -> Result<()> {
        self.entries.append(|seq| ScheduleAct::Looked {
            seq,
            at,
            id: id.clone(),
            seen: seen.to_vec(),
            woke,
        })?;
        Ok(())
    }

    /// **A job a visitor asked an envoy for** (#971 PR 4b): see
    /// [`Schedule::visitor`]. Never rung for, never reduced.
    #[allow(clippy::too_many_arguments)]
    pub fn create_for_a_visitor(
        &self,
        conv: ConvId,
        cron: String,
        prompt: String,
        recurring: bool,
        created_by: HumanId,
        expires_at: Option<u64>,
        fire_at: Option<u64>,
        envoy: crate::ids::InstanceKey,
        visitor: crate::task::AskedBy,
        now: u64,
    ) -> Result<Schedule> {
        self.create_any(
            conv,
            cron,
            prompt,
            recurring,
            created_by,
            expires_at,
            fire_at,
            false,
            false,
            Some(envoy),
            Some(visitor),
            None,
            None,
            None,
            now,
        )
    }

    /// **A job an agent set on a work turn** (#1372): bound to `conv`, the
    /// agent's own one-to-one with its person, and fired on `agent`'s account
    /// only. See [`Schedule::agent`]. Never rung for.
    #[allow(clippy::too_many_arguments)]
    pub fn create_for_its_agent(
        &self,
        conv: ConvId,
        cron: String,
        prompt: String,
        recurring: bool,
        created_by: HumanId,
        expires_at: Option<u64>,
        fire_at: Option<u64>,
        reduced: bool,
        agent: crate::ids::InstanceKey,
        now: u64,
    ) -> Result<Schedule> {
        self.create_any(
            conv,
            cron,
            prompt,
            recurring,
            created_by,
            expires_at,
            fire_at,
            false,
            reduced,
            None,
            None,
            Some(agent),
            None,
            None,
            now,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_any(
        &self,
        conv: ConvId,
        cron: String,
        prompt: String,
        recurring: bool,
        created_by: HumanId,
        expires_at: Option<u64>,
        fire_at: Option<u64>,
        may_call: bool,
        reduced: bool,
        envoy: Option<crate::ids::InstanceKey>,
        visitor: Option<crate::task::AskedBy>,
        agent: Option<crate::ids::InstanceKey>,
        news: Option<String>,
        on_mail: Option<MailWake>,
        now: u64,
    ) -> Result<Schedule> {
        if !recurring && fire_at.is_none() && on_mail.is_none() {
            bail!("a one-shot with no computed fire time is not a schedule");
        }
        let act = self.entries.append(|seq| ScheduleAct::Created {
            seq,
            at: now,
            schedule: Schedule {
                id: ScheduleId(format!("s{seq}")),
                conv: conv.clone(),
                cron: cron.clone(),
                prompt: prompt.clone(),
                recurring,
                created_at: now,
                created_by: created_by.clone(),
                expires_at,
                fire_at,
                last_fired: None,
                told_refused: false,
                may_call,
                reduced,
                envoy,
                visitor,
                timing: None,
                edited_at: None,
                agent,
                quiet: news.is_some(),
                news,
                last_note: None,
                last_told: None,
                failing_since: None,
                failing_said: None,
                ended: None,
                on_mail,
                mail_seen: Vec::new(),
                mail_baseline: None,
                mail_woke_at: None,
            },
        })?;
        match act {
            ScheduleAct::Created { schedule, .. } => Ok(schedule),
            _ => unreachable!("append built the act it was given"),
        }
    }

    /// **The job `id`, as it was set up** (#935 1b), and as its person has
    /// edited it since (#1045), whatever else has happened to it: a one-shot
    /// is no longer `live` once it has fired, and the turn it fired still
    /// needs to know what its person asked of it.
    pub fn get(&self, id: &ScheduleId) -> Result<Option<Schedule>> {
        let mut out: Option<Schedule> = None;
        for a in self.all()? {
            match a {
                ScheduleAct::Created { schedule, .. } if schedule.id == *id => out = Some(schedule),
                ScheduleAct::Edited {
                    id: e,
                    at,
                    prompt,
                    timing,
                    ..
                } if e == *id => {
                    if let Some(s) = out.as_mut() {
                        apply_edit(s, at, prompt, timing);
                    }
                }
                // **And what its runs kept** (#1933).
                a if kept_for(&a) == Some(id) => {
                    if let Some(s) = out.as_mut() {
                        kept(s, a);
                    }
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// **Its person's edit of a live job** (#1045): what it does, its
    /// timing, or both, checked here as anywhere; the job as it now is.
    pub fn edit(
        &self,
        id: &ScheduleId,
        by: &HumanId,
        prompt: Option<String>,
        timing: Option<Retimed>,
        now: u64,
    ) -> Result<Schedule> {
        if prompt.is_none() && timing.is_none() {
            bail!("there is nothing to change");
        }
        let Some(mut job) = self.live(now)?.into_iter().find(|s| s.id == *id) else {
            bail!("{} is not scheduled any more", id.0);
        };
        if let Some(p) = &prompt {
            check_prompt(p).map_err(|e| anyhow!(e))?;
        }
        if let Some(r) = &timing {
            r.timing.check().map_err(|e| anyhow!(e))?;
            if matches!(r.timing, Timing::Once { .. }) && r.fire_at.is_none() {
                bail!("a one-time job with no computed time is not a schedule");
            }
        }
        self.entries.append(|seq| ScheduleAct::Edited {
            seq,
            at: now,
            id: id.clone(),
            by: by.clone(),
            prompt: prompt.clone(),
            timing: timing.clone(),
        })?;
        apply_edit(&mut job, now, prompt, timing);
        Ok(job)
    }

    pub fn fired(&self, id: &ScheduleId, at: u64) -> Result<()> {
        self.entries.append(|seq| ScheduleAct::Fired {
            seq,
            at,
            id: id.clone(),
        })?;
        Ok(())
    }

    pub fn missed(&self, id: &ScheduleId, at: u64, why: &str) -> Result<()> {
        self.entries.append(|seq| ScheduleAct::Missed {
            seq,
            at,
            id: id.clone(),
            why: why.to_string(),
        })?;
        Ok(())
    }

    /// **What a quiet job's run found** (#1933), kept for its next run: at
    /// most [`NOTE_MAX`] characters. An empty note isn't kept.
    pub fn noted(&self, id: &ScheduleId, at: u64, text: &str) -> Result<()> {
        let text = capped(text, NOTE_MAX);
        if text.is_empty() {
            return Ok(());
        }
        self.entries.append(|seq| ScheduleAct::Noted {
            seq,
            at,
            id: id.clone(),
            text: text.clone(),
        })?;
        Ok(())
    }

    /// **What a quiet job's run told its person** (#1933): at most
    /// [`TOLD_MAX`] characters.
    pub fn told(&self, id: &ScheduleId, at: u64, text: &str) -> Result<()> {
        let text = capped(text, TOLD_MAX);
        self.entries.append(|seq| ScheduleAct::Told {
            seq,
            at,
            id: id.clone(),
            text: text.clone(),
        })?;
        Ok(())
    }

    /// **A job's runs started failing, or work again, and that was said**
    /// (#1933).
    pub fn failing(&self, id: &ScheduleId, at: u64, failing: bool) -> Result<()> {
        self.entries.append(|seq| ScheduleAct::Failing {
            seq,
            at,
            id: id.clone(),
            failing,
        })?;
        Ok(())
    }

    /// **A quiet job ended itself, with `line`** (#1933): it's no longer
    /// live.
    pub fn ended(&self, id: &ScheduleId, at: u64, line: &str) -> Result<()> {
        let line = capped(line, TOLD_MAX);
        self.entries.append(|seq| ScheduleAct::Ended {
            seq,
            at,
            id: id.clone(),
            line: line.clone(),
        })?;
        Ok(())
    }

    /// Record that a refusal was said in the room. The schedule stays live.
    pub fn refused(&self, id: &ScheduleId, at: u64) -> Result<()> {
        self.entries.append(|seq| ScheduleAct::Refused {
            seq,
            at,
            id: id.clone(),
        })?;
        Ok(())
    }

    pub fn delete(&self, id: &ScheduleId, at: u64) -> Result<()> {
        self.entries.append(|seq| ScheduleAct::Deleted {
            seq,
            at,
            id: id.clone(),
            by: None,
        })?;
        Ok(())
    }

    /// **Deleted by `by` themselves**, from their own card (#965): the same
    /// act, saying who. Only future fires stop; a run already going finishes,
    /// because the scheduler hands each run its own copy of the job.
    pub fn delete_by(&self, id: &ScheduleId, at: u64, by: &HumanId) -> Result<()> {
        self.entries.append(|seq| ScheduleAct::Deleted {
            seq,
            at,
            id: id.clone(),
            by: Some(by.clone()),
        })?;
        Ok(())
    }

    /// **Whether `id` was deleted** (#957 PR 2): a job held for its
    /// provider's limit runs at the reset only if it still stands.
    pub fn deleted(&self, id: &ScheduleId) -> Result<bool> {
        Ok(self
            .all()?
            .iter()
            .any(|a| matches!(a, ScheduleAct::Deleted { id: d, .. } if d == id)))
    }

    /// The schedules that are still live, oldest first.
    ///
    /// A one-shot leaves on `Fired` or `Missed`; a recurring one leaves on
    /// `Deleted`; an expired one is filtered here rather than by an act,
    /// because expiry is a function of a stored field and the clock.
    pub fn live(&self, now: u64) -> Result<Vec<Schedule>> {
        let live = self.folded()?;
        let mut out: Vec<Schedule> = live
            .into_values()
            .filter(|s| s.expires_at.is_none_or(|e| e > now))
            .collect();
        // Oldest first **by the clock and then by the append sequence**. The id
        // is `s<seq>`, and the string form does not sort: `s10` before `s2`.
        // `created_at` ties for schedules raised in the same second — one agent
        // turn asking for several, a seeding script, a test — so the tie-break
        // is the part that has to mean something.
        out.sort_by_key(|s| (s.created_at, schedule_seq(&s.id)));
        Ok(out)
    }

    /// **Every act folded into the schedules still standing, remembered while
    /// the file's length is unchanged** (#363).
    ///
    /// The scheduler asks every 30 s, and each recurring fire appends a line
    /// that is never removed -- 288 a day for a `*/5` job -- so folding the
    /// whole file each tick grew without bound. Every change to the store is
    /// an append, so an unchanged length is an unchanged fold. Expiry is not
    /// in the fold: it depends on the clock, and `live` applies it each time.
    fn folded(&self) -> Result<BTreeMap<ScheduleId, Schedule>> {
        let path = self.entries.path().to_path_buf();
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        // **The install's** (#1669, step 4 of #1661): the home the store is in.
        let folds = &crate::install::Install::of(path.parent().unwrap_or(path.as_path()))
            .get::<Folded>()
            .0;
        if let Some((l, live)) = folds.lock().unwrap_or_else(|e| e.into_inner()).get(&path) {
            if *l == len {
                return Ok(live.clone());
            }
        }
        let mut live: BTreeMap<ScheduleId, Schedule> = BTreeMap::new();
        for act in self.all()? {
            match act {
                ScheduleAct::Created { schedule, .. } => {
                    live.insert(schedule.id.clone(), schedule);
                }
                ScheduleAct::Fired { id, at, .. } => {
                    if let Some(s) = live.get_mut(&id) {
                        s.last_fired = Some(at);
                        // A successful fire spends any refusal notice, so a
                        // later run of refusals is said again.
                        s.told_refused = false;
                        if !s.recurring {
                            live.remove(&id);
                        }
                    }
                }
                ScheduleAct::Refused { id, .. } => {
                    if let Some(s) = live.get_mut(&id) {
                        s.told_refused = true;
                    }
                }
                ScheduleAct::Missed { id, .. }
                | ScheduleAct::Deleted { id, .. }
                | ScheduleAct::Ended { id, .. } => {
                    live.remove(&id);
                }
                ScheduleAct::Noted { ref id, .. }
                | ScheduleAct::Told { ref id, .. }
                | ScheduleAct::Failing { ref id, .. }
                | ScheduleAct::Looked { ref id, .. } => {
                    if let Some(s) = live.get_mut(id) {
                        kept(s, act.clone());
                    }
                }
                ScheduleAct::Edited {
                    id,
                    at,
                    prompt,
                    timing,
                    ..
                } => {
                    if let Some(s) = live.get_mut(&id) {
                        apply_edit(s, at, prompt, timing);
                    }
                }
            }
        }
        folds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path, (len, live.clone()));
        Ok(live)
    }

    /// What one pass found: the schedules whose slot has come, and the rows
    /// this build cannot read.
    ///
    /// `cursor` is the last instant examined; a recurring schedule is due when
    /// the first match after `max(cursor, created_at)` is at or before `now`.
    /// The `created_at` floor stops a job created at 09:05:01 firing at once
    /// for the 09:05 slot of a `*/5` schedule, which elapsed before it existed.
    pub fn due<Z: TimeZone>(&self, cursor: u64, now: u64, tz: &Z) -> Result<Due> {
        self.due_by(
            cursor,
            now,
            |_, parsed, floor| next_match(parsed, floor, tz),
            |_, timing, floor| timing.next_after(floor, tz),
        )
    }

    /// [`due`](Self::due), each schedule against **its owner's** wall clock
    /// (#825): the zone they said, or the machine's when they have not. This is
    /// what production calls.
    pub fn due_in(&self, cursor: u64, now: u64, zones: &crate::zones::Zones) -> Result<Due> {
        let wall_of = zones.walls();
        self.due_by(
            cursor,
            now,
            |s, parsed, floor| wall_of(&s.created_by).next_match(parsed, floor),
            |s, timing, floor| wall_of(&s.created_by).next_timed(timing, floor),
        )
    }

    fn due_by(
        &self,
        cursor: u64,
        now: u64,
        next: impl Fn(&Schedule, &Cron, u64) -> Option<u64>,
        timed: impl Fn(&Schedule, &Timing, u64) -> Option<u64>,
    ) -> Result<Due> {
        let mut due = Vec::new();
        let mut unreadable = Vec::new();
        for s in self.live(now)? {
            if let (true, Some(timing)) = (s.recurring, &s.timing) {
                // **On its timing, not its cron** (#1045): its person set it
                // on the Board, and the cron is the one it replaced.
                if timed(&s, timing, floor_of(&s, cursor)).is_some_and(|next| next <= now) {
                    due.push(s);
                }
            } else if s.recurring {
                let parsed = match parse(&s.cron) {
                    Ok(p) => p,
                    Err(e) => {
                        // **Skipped, not fatal.** A `?` here made one bad row
                        // stop every schedule in every room for every later
                        // tick — the caller logged "could not read the
                        // schedules" and moved on.
                        unreadable.push((s, e.to_string()));
                        continue;
                    }
                };
                let floor = floor_of(&s, cursor);
                if next(&s, &parsed, floor).is_some_and(|next| next <= now) {
                    due.push(s);
                }
            } else if s.fire_at.is_some_and(|fire| fire <= now) {
                due.push(s);
            }
        }
        Ok(Due { due, unreadable })
    }
}

/// **Where a job's next slot is looked for from**: the cursor, and never
/// before it was created or last edited (#1045).
fn floor_of(s: &Schedule, cursor: u64) -> u64 {
    cursor.max(s.created_at).max(s.edited_at.unwrap_or(0))
}

/// One pass over the store.
pub struct Due {
    /// The schedules whose slot has come.
    pub due: Vec<Schedule>,
    /// Rows this build cannot read, with the reason. **Named rather than
    /// dropped**: a row that can never fire should be visible to whoever owns
    /// it, and the caller says so in the room — stderr is not where the owner
    /// looks.
    pub unreadable: Vec<(Schedule, String)>,
}

/// The append sequence inside an id (`s12` -> 12), for ordering.
fn schedule_seq(id: &ScheduleId) -> u64 {
    id.0.strip_prefix('s')
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Parse an expression in **the dialect a person writes: five fields, minutes
/// first** — `0 9 * * 1-5` is 09:00, Monday to Friday.
///
/// The `cron` crate parses six or seven fields with **seconds first**, which is
/// not what n-way, dc-claude-channel or a person typing in a chat means. So a
/// five-field expression gets a `0 ` seconds field prepended and the crate
/// parses that; six- and seven-field expressions are refused rather than
/// reinterpreted, because the same string means a different time in the two
/// grammars and the failure would be a job at the wrong hour.
///
/// The TS `cron-parser` extensions (`L`, `#`, `?`) are refused by name for the
/// same reason. The `@daily` and friends shorthands are accepted as written:
/// they are unambiguous.
///
/// **Days of the month or days of the week** (#1354): when an expression
/// names both, it runs on either, as POSIX `crontab` and Vixie cron say, so
/// `0 9 1 * 1` is 09:00 on the 1st of every month and on every Monday. The
/// crate runs only days that match both, which put that job on a Monday that
/// is the 1st, about twice a year. Which it is goes by how the fields are
/// written, as in Vixie cron and cronie: either if neither starts with `*`,
/// both if one does, so `0 9 */2 * 1` stays Mondays on odd days. See [`Cron`].
pub fn parse(expression: &str) -> Result<Cron> {
    use std::str::FromStr as _;
    let e = expression.trim();
    if e.is_empty() {
        bail!("a cron expression is required");
    }
    if e.starts_with('@') {
        return cron::Schedule::from_str(e)
            .map(|one| Cron { either: vec![one] })
            .map_err(|err| anyhow!("{e:?} is not a cron shorthand this harness knows: {err}"));
    }
    let fields: Vec<&str> = e.split_whitespace().collect();
    if fields.iter().any(|f| uses_ts_extension(f)) {
        bail!(
            "{e:?} uses one of L, W, # or ?, which are the TS cron-parser extensions \
             and are not part of this harness's cron dialect. Write a five-field \
             expression."
        );
    }
    match fields.len() {
        5 => {
            let days = crate_weekdays(fields[4]).map_err(|why| {
                anyhow!("{e:?} is not a cron expression this harness accepts: {why}")
            })?;
            let [minute, hour, of_month, month, of_week] = fields[..] else {
                unreachable!("five fields")
            };
            let crate_schedule = |of_month: &str, days: &str| {
                cron::Schedule::from_str(&format!("0 {minute} {hour} {of_month} {month} {days}"))
                    .map_err(|err| {
                        anyhow!("{e:?} is not a cron expression this harness accepts: {err}")
                    })
            };
            let either = if of_month.starts_with('*') || of_week.starts_with('*') {
                vec![crate_schedule(of_month, &days)?]
            } else {
                vec![crate_schedule(of_month, "*")?, crate_schedule("*", &days)?]
            };
            Ok(Cron { either })
        }
        6 | 7 => bail!(
            "{e:?} has {} fields. Six- and seven-field cron expressions put SECONDS \
             first, which is not the dialect here: write five fields, minutes first \
             (0 9 * * 1-5 is 09:00, Monday to Friday).",
            fields.len()
        ),
        n => bail!(
            "{e:?} has {n} fields. A cron expression has five: minute, hour, \
             day-of-month, month, day-of-week."
        ),
    }
}

/// **A cron expression as this harness runs it**: what [`parse`] makes of
/// one, for [`next_match`] and [`fires_in_the_next_week`].
///
/// One schedule of the `cron` crate, or two when the expression names both
/// days of the month and days of the week (#1354): one with the days of the
/// month and every day of the week, and one the other way round. A minute
/// matches when either schedule has it. The crate has no "or" between the
/// two fields: it filters the days of the month by the days of the week.
#[derive(Debug, Clone)]
pub struct Cron {
    either: Vec<cron::Schedule>,
}

/// Whether an expression names a time of day or a date, and so means a
/// different moment on every wall clock (#825).
///
/// `*/5 * * * *` fires at the same instants in every zone, so it needs no
/// zone; `0 9 * * *`, `@daily` and `0 * * * 1` (every hour on Mondays --
/// whose Monday?) do. **So does `0 * * * *`** (review of #844): India is
/// UTC+05:30 and Nepal +05:45, so "on the hour" is a different minute there.
/// Every real offset is a multiple of 15 minutes, so a minute field is free
/// only when it is `*` or `*/n` with `n` dividing 15; `@hourly` is `0 * * * *`
/// and pinned with it. An expression this does not understand is treated as
/// pinned, which asks a question rather than storing a guess.
pub fn pins_a_wall_time(expression: &str) -> bool {
    let e = expression.trim();
    if e.starts_with('@') {
        return true;
    }
    let fields: Vec<&str> = e.split_whitespace().collect();
    let [minute, rest @ ..] = fields.as_slice() else {
        return true;
    };
    if rest.len() != 4 || rest.iter().any(|f| *f != "*") {
        return true;
    }
    let free = *minute == "*"
        || minute
            .strip_prefix("*/")
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| n > 0 && 15 % n == 0);
    !free
}

/// **The day-of-week field as the `cron` crate reads it** (#1349). The
/// dialect a person writes counts Sunday as 0 (or 7) and Monday as 1; the
/// crate counts Sunday as 1 and Saturday as 7, so `1-5`, Monday to Friday,
/// ran Sunday to Thursday, and `0` was refused. Numbers, names, ranges,
/// lists and steps are read here and handed over as the crate's numbers.
fn crate_weekdays(field: &str) -> Result<String, String> {
    const NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let day = |s: &str| -> Result<usize, String> {
        let l = s.to_ascii_lowercase();
        NAMES
            .iter()
            .position(|n| *n == l)
            .or_else(|| l.parse::<usize>().ok().filter(|n| *n <= 7))
            .ok_or_else(|| format!("{s:?} is not a day of the week: write 0-7 or sun-sat"))
    };
    let mut on = [false; 7];
    for part in field.split(',') {
        let (span, step) = match part.split_once('/') {
            Some((span, step)) => (
                span,
                step.parse::<usize>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| format!("{part:?} has no step a day of the week can take"))?,
            ),
            None => (part, 1),
        };
        let (from, to) = match span.split_once('-') {
            _ if span == "*" => (0, 6),
            Some((a, b)) => (day(a)?, day(b)?),
            None if step > 1 => (day(span)?, 6),
            None => (day(span)?, day(span)?),
        };
        if from > to {
            return Err(format!(
                "{span:?} runs backwards: write the earlier day first"
            ));
        }
        for d in (from..=to).step_by(step) {
            on[d % 7] = true;
        }
    }
    if on.iter().all(|d| *d) {
        return Ok("*".into());
    }
    Ok(on
        .iter()
        .enumerate()
        .filter(|(_, d)| **d)
        .map(|(d, _)| (d + 1).to_string())
        .collect::<Vec<_>>()
        .join(","))
}

/// Whether one field uses a TS `cron-parser` extension.
///
/// **Anchored, not a substring scan.** `JUL` and `JULY` are month names that
/// contain an `L`, and the scan refused them as extensions — then told the
/// owner to "write a five-field expression" about an expression that already
/// had five. `L` is only an extension as a whole token or a numeric suffix
/// (`L`, `5L`, `15L`, `LW`); `#` and `?` are extensions anywhere.
fn uses_ts_extension(field: &str) -> bool {
    if field.contains('#') || field.contains('?') {
        return true;
    }
    let digits_then =
        |prefix: &str| !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit());
    field.split([',', '-', '/']).any(|t| {
        t.eq_ignore_ascii_case("L")
            || t.eq_ignore_ascii_case("LW")
            || t.strip_suffix(['L', 'l']).is_some_and(digits_then)
            // **`W` is an extension in its own right too** (`15W`, the nearest
            // weekday). Recognising only `LW` sent a bare `15W` into the
            // five-field arm, where the crate failed with a parser message
            // instead of naming the dialect as the problem.
            || t.strip_suffix(['W', 'w']).is_some_and(digits_then)
    })
}

/// A unix instant as a local `DateTime`, taking the first of an ambiguous pair.
///
/// The cursor is an absolute instant, so the ambiguous case is the cursor
/// landing inside a repeated hour; either reading is that instant, and the
/// cron crate's own iteration handles the fold from there.
fn at<Z: TimeZone>(tz: &Z, secs: u64) -> Option<DateTime<Z>> {
    match tz.timestamp_opt(secs as i64, 0) {
        LocalResult::Single(d) => Some(d),
        LocalResult::Ambiguous(first, _) => Some(first),
        LocalResult::None => None,
    }
}

/// The first instant the expression matches **strictly after** `after`, in
/// `tz`.
///
/// The search starts one second *before* `after` and filters, rather than
/// asking the crate for the matches after `after` directly. MEASURED: a fresh
/// iterator starting exactly on the first occurrence of a repeated local hour
/// skips the second occurrence — the crate defers it for a later call to
/// `next()` on the *same* iterator, and a fresh one returns the next day
/// instead. Starting before the fold puts both occurrences in one iterator,
/// where the fold handling works.
///
/// Of a [`Cron`] with two schedules (#1354), the earlier of their next
/// matches.
pub fn next_match<Z: TimeZone>(sched: &Cron, after: u64, tz: &Z) -> Option<u64> {
    let from = at(tz, after.saturating_sub(1))?;
    sched
        .either
        .iter()
        .filter_map(|one| {
            one.after(&from)
                .map(|d| d.timestamp().max(0) as u64)
                .find(|t| *t > after)
        })
        .min()
}

/// When a one-shot created now should fire: its first match after `now`.
///
/// `None` means the expression has no future match at all, which is a refusal
/// at creation rather than a schedule that fires next year.
pub fn one_shot_time<Z: TimeZone>(sched: &Cron, now: u64, tz: &Z) -> Option<u64> {
    next_match(sched, now, tz)
}

/// How many times an expression fires in the seven days from `now`, counting no
/// further than 31.
///
/// The count is for a warning, not a refusal: n-way warns above 30 fires in
/// seven days, and the warning matters more here — a fired job is an external
/// beat, so a `*/5` schedule is also a standing reason the room's agents keep
/// running. Capped because a `* * * * *` expression has 10,080 matches in a
/// week and nothing needs the exact number.
///
/// Of a [`Cron`] with two schedules (#1354), a minute both have counts once.
pub fn fires_in_the_next_week<Z: TimeZone>(sched: &Cron, now: u64, tz: &Z) -> usize {
    let Some(from) = at(tz, now.saturating_sub(1)) else {
        return 0;
    };
    let until = now.saturating_add(7 * 24 * 60 * 60);
    let mut fires = std::collections::BTreeSet::new();
    for one in &sched.either {
        fires.extend(
            one.after(&from)
                .map(|d| d.timestamp().max(0) as u64)
                .filter(|t| *t > now)
                .take(31)
                .take_while(|t| *t <= until),
        );
    }
    fires.len().min(31)
}

/// **The shortest gap between two of `sched`'s matches in the next week**
/// (#1933): what a quiet job's [`QUIET_FLOOR_SECS`] is checked against.
/// `None` for one that matches fewer than twice in it.
pub fn shortest_gap<Z: TimeZone>(sched: &Cron, now: u64, tz: &Z) -> Option<u64> {
    let from = at(tz, now.saturating_sub(1))?;
    let until = now.saturating_add(7 * 24 * 60 * 60);
    let mut fires = std::collections::BTreeSet::new();
    for one in &sched.either {
        fires.extend(
            one.after(&from)
                .map(|d| d.timestamp().max(0) as u64)
                .filter(|t| *t > now)
                .take_while(|t| *t <= until)
                .take(2_100),
        );
    }
    let fires: Vec<u64> = fires.into_iter().collect();
    fires.windows(2).map(|w| w[1] - w[0]).min()
}

/// The wall clock, in unix seconds.
/// **A job's timing in words** (#965), for the Board's Scheduled Jobs tab:
/// the common shapes said as a person would -- "every day at 8:00 and 17:00",
/// "Fridays at 17:00", "every 5 minutes" -- and the five fields as written for
/// anything else, never a guess at what they mean.
pub fn describe(cron: &str) -> String {
    let raw = || format!("on the schedule \"{}\"", cron.trim());
    let f: Vec<&str> = cron.split_whitespace().collect();
    let [min, hour, dom, mon, dow] = f[..] else {
        return raw();
    };
    let num = |s: &str, max: u32| s.parse::<u32>().ok().filter(|n| *n <= max);
    let every = |s: &str| {
        s.strip_prefix("*/")
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| *n > 0)
    };
    if mon != "*" {
        return raw();
    }
    if hour == "*" && dom == "*" && dow == "*" {
        return match (min, every(min), num(min, 59)) {
            ("*", _, _) | (_, Some(1), _) => "every minute".into(),
            (_, Some(n), _) => format!("every {n} minutes"),
            (_, None, Some(m)) => format!("every hour at :{m:02}"),
            _ => raw(),
        };
    }
    let Some(m) = num(min, 59) else {
        return raw();
    };
    if dom == "*" && dow == "*" {
        if let Some(n) = every(hour) {
            return if n == 1 {
                format!("every hour at :{m:02}")
            } else {
                format!("every {n} hours")
            };
        }
    }
    let hours: Option<Vec<u32>> = hour.split(',').map(|h| num(h, 23)).collect();
    let Some(hours) = hours.filter(|h| !h.is_empty()) else {
        return raw();
    };
    let at = and_list(hours.iter().map(|h| format!("{h}:{m:02}")).collect());
    match (dom, dow) {
        ("*", "*") => format!("every day at {at}"),
        ("*", d) => match weekdays(d) {
            Some(days) => format!("{days} at {at}"),
            None => raw(),
        },
        (d, "*") => match num(d, 31).filter(|n| *n >= 1) {
            Some(n) => format!("on the {} of every month at {at}", ordinal(n)),
            None => raw(),
        },
        _ => raw(),
    }
}

/// "a", "a and b", "a, b and c".
fn and_list(items: Vec<String>) -> String {
    match items.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

/// The day-of-week field in words: "weekdays", "weekends", or the days by
/// name ("Mondays and Thursdays"). `None` for a shape it does not say.
fn weekdays(d: &str) -> Option<String> {
    const NAMES: [&str; 7] = [
        "Sundays",
        "Mondays",
        "Tuesdays",
        "Wednesdays",
        "Thursdays",
        "Fridays",
        "Saturdays",
    ];
    const SHORT: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
    let day = |s: &str| -> Option<usize> {
        let up = s.to_ascii_uppercase();
        SHORT
            .iter()
            .position(|n| *n == up)
            .or_else(|| s.parse::<usize>().ok().filter(|n| *n <= 7).map(|n| n % 7))
    };
    if let Some((a, b)) = d.split_once('-') {
        return match (day(a)?, day(b)?) {
            (1, 5) => Some("weekdays".into()),
            _ => None,
        };
    }
    let mut days: Vec<usize> = d.split(',').map(day).collect::<Option<_>>()?;
    days.sort_unstable();
    days.dedup();
    if days == [0, 6] {
        return Some("weekends".into());
    }
    Some(and_list(
        days.iter().map(|n| NAMES[*n].to_string()).collect(),
    ))
}

/// 1st, 2nd, 3rd, 4th ... 11th, 12th, 13th ... 21st.
fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// **No `_local` helpers any more** (#825). They said `Local` was right because
// "every weekday at 9 means the clock on the wall where the harness runs" --
// but the harness runs in a container with no `TZ`, and 9 means the clock on
// the wall where the PERSON is. The clock is now the owner's
// [`crate::zones::Wall`], which falls back to `Local` only when they have not
// said.

/// An RFC3339 instant as unix seconds.
///
/// The error names the shape it wants rather than only the parse failure: an
/// agent writing "tomorrow at 5" gets told what to write instead.
pub fn parse_time(s: &str) -> Result<u64> {
    let dt = chrono::DateTime::parse_from_rfc3339(s.trim())
        .with_context(|| format!("{s:?} is not an RFC3339 time like 2026-09-30T09:00:00-07:00"))?;
    Ok(dt.timestamp().max(0) as u64)
}

/// **A job's timing, as the Board's editor sets it** (#1045; Yuki approved its
/// mockups on 2026-10-30): a repeat at times of day, every few minutes or
/// hours, or once. Read on its person's clock, as a cron is (#825).
///
/// **A rule rather than a cron**: cron can't say "every 2 weeks", "every 3
/// days" or "the second Tuesday", which the task repeat editor can, so the
/// task's [`crate::task::Repeat`] is reused as it is, with its checks and its
/// words. A job with no timing runs on its `cron` as before -- one an agent
/// set up keeps it until its person first edits it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Timing {
    /// On the days `repeat` gives, at each of `times` (`HH:MM`). `from` is
    /// the day it was set, `YYYY-MM-DD` on its person's clock: what "every
    /// 2 weeks" and "every 3 days" count from, and the first day it may run.
    Repeat {
        repeat: crate::task::Repeat,
        times: Vec<String>,
        from: String,
    },
    /// Every `every_min` minutes -- 5, 10, 15 or 30, or whole hours -- from
    /// midnight, or only `between` two times; each day until `until`.
    Hourly {
        every_min: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        between: Option<Between>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
    },
    /// Once, on `day` at `at`.
    Once { day: String, at: String },
}

/// An hourly job's part of the day: from one time to another, `HH:MM`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Between {
    pub from: String,
    pub to: String,
}

/// The most times of day a job runs at (#1045).
pub const TIMES_MAX: usize = 6;

/// **An hourly job's steps under an hour** (Yuki, 2026-10-13: hourly for jobs
/// only, "with a 5-minute minimum"). Above them, whole hours, 1 to 23.
pub const HOURLY_MINUTES: [u16; 4] = [5, 10, 15, 30];

/// How far ahead a repeat's next day is looked for: its longest step, every
/// 99 months, is about 3,015 days.
const LOOK_AHEAD_DAYS: u64 = 3_100;

/// `YYYY-MM-DD`, written that one way.
pub(crate) fn day_of(s: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(s, crate::task::DAY_FORMAT)
        .ok()
        .filter(|d| d.format(crate::task::DAY_FORMAT).to_string() == s)
}

/// `HH:MM`, 24-hour, written that one way.
fn time_of(s: &str) -> Option<chrono::NaiveTime> {
    chrono::NaiveTime::parse_from_str(s, "%H:%M")
        .ok()
        .filter(|t| t.format("%H:%M").to_string() == s)
}

/// A time as a person reads it: `7:00`, `12:30`.
fn time_said(t: chrono::NaiveTime) -> String {
    t.format("%-H:%M").to_string()
}

/// The day it is at `secs` on `tz`'s clock.
fn day_on<Z: TimeZone>(tz: &Z, secs: u64) -> Option<chrono::NaiveDate> {
    at(tz, secs).map(|d| d.date_naive())
}

/// **`day` at `time` on `tz`'s clock, as an instant.** A time the clocks
/// skip -- 2:30 the night they go forward -- is an hour later; one they pass
/// twice is the first.
fn day_at<Z: TimeZone>(tz: &Z, day: chrono::NaiveDate, time: chrono::NaiveTime) -> Option<u64> {
    let local = day.and_time(time);
    let instant = match tz.from_local_datetime(&local) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => t,
        LocalResult::None => tz
            .from_local_datetime(&(local + chrono::Duration::hours(1)))
            .earliest()?,
    };
    u64::try_from(instant.timestamp()).ok()
}

/// **Whether `rule`, counted from `from`, gives `day`.** Days count from
/// `from`, weeks from its week's Monday, months from its month.
fn occurs(rule: &crate::task::Rule, from: chrono::NaiveDate, day: chrono::NaiveDate) -> bool {
    use crate::task::Rule;
    use chrono::Datelike;
    if day < from {
        return false;
    }
    match rule {
        Rule::Daily { every } => (day - from).num_days() % i64::from((*every).max(1)) == 0,
        Rule::Weekly { every, days } => {
            let monday = |d: chrono::NaiveDate| {
                d.checked_sub_days(chrono::Days::new(u64::from(
                    d.weekday().num_days_from_monday(),
                )))
                .unwrap_or(d)
            };
            days.contains(&crate::task::Weekday::of(day))
                && ((monday(day) - monday(from)).num_days() / 7) % i64::from((*every).max(1)) == 0
        }
        Rule::Monthly { every, on } => {
            let months = (day.year() - from.year()) * 12 + day.month() as i32 - from.month() as i32;
            months % i32::from((*every).max(1)) == 0
                && on.days_in(day.year(), day.month()).contains(&day)
        }
    }
}

/// ", until 30 Jun 2027", or nothing.
fn until_said(until: Option<&str>) -> String {
    until
        .and_then(day_of)
        .map(|d| format!(", until {}", d.format("%-d %b %Y")))
        .unwrap_or_default()
}

impl Timing {
    /// **Why this timing can't be kept, or `Ok`** (#1045): a real day and
    /// times written one way; 1 to [`TIMES_MAX`] times a day, each once; a
    /// repeat's own checks ([`crate::task::Repeat::check`]), counted from
    /// `from`; an hourly step of 5, 10, 15 or 30 minutes or 1 to 23 hours,
    /// and a Between that starts before it ends.
    pub fn check(&self) -> Result<(), String> {
        let bad_day = |d: &str| format!("{d:?} is not a day: write it as 2026-10-16");
        let bad_time = |t: &str| format!("{t:?} is not a time: write it as 07:30");
        match self {
            Timing::Once { day, at } => {
                day_of(day).ok_or_else(|| bad_day(day))?;
                time_of(at).ok_or_else(|| bad_time(at))?;
                Ok(())
            }
            Timing::Repeat {
                repeat,
                times,
                from,
            } => {
                day_of(from).ok_or_else(|| bad_day(from))?;
                if times.is_empty() || times.len() > TIMES_MAX {
                    return Err(format!(
                        "a job runs at 1 to {TIMES_MAX} times a day, not {}",
                        times.len()
                    ));
                }
                let mut seen = std::collections::BTreeSet::new();
                for t in times {
                    let read = time_of(t).ok_or_else(|| bad_time(t))?;
                    if !seen.insert(read) {
                        return Err(format!("{} is given twice", time_said(read)));
                    }
                }
                repeat.check(Some(&crate::task::DueDate {
                    day: from.clone(),
                    at: None,
                    zone: String::new(),
                }))
            }
            Timing::Hourly {
                every_min,
                between,
                until,
            } => {
                let m = *every_min;
                if !(HOURLY_MINUTES.contains(&m) || (m % 60 == 0 && (60..=23 * 60).contains(&m))) {
                    return Err(format!(
                        "an hourly job runs every 5, 10, 15 or 30 minutes, or every 1 to 23 hours, \
                         not every {m} minutes"
                    ));
                }
                if let Some(b) = between {
                    let from = time_of(&b.from).ok_or_else(|| bad_time(&b.from))?;
                    let to = time_of(&b.to).ok_or_else(|| bad_time(&b.to))?;
                    if from >= to {
                        return Err(format!(
                            "between {} and {}: it starts before it ends",
                            time_said(from),
                            time_said(to)
                        ));
                    }
                }
                if let Some(u) = until {
                    day_of(u).ok_or_else(|| bad_day(u))?;
                }
                Ok(())
            }
        }
    }

    /// **The timing in words** (#1045): the task repeat's own summary with
    /// its times, "Every week on Mon, Wed and Fri at 7:00", "Every 30
    /// minutes, between 7:00 and 22:00", "Once, on Thu 5 Nov at 8:30"; and
    /// ", until 30 Jun 2027" where it ends.
    pub fn said(&self) -> String {
        match self {
            Timing::Repeat { repeat, times, .. } => {
                let mut at: Vec<chrono::NaiveTime> =
                    times.iter().filter_map(|t| time_of(t)).collect();
                at.sort();
                at.dedup();
                let rule = crate::task::Repeat {
                    rule: repeat.rule.clone(),
                    until: None,
                }
                .said();
                // "Every month on the 1st", as the mockups Yuki approved say
                // it; a task's repeat says "Monthly on the 1st".
                let rule = match rule.strip_prefix("Monthly ") {
                    Some(rest) => format!("Every month {rest}"),
                    None => rule,
                };
                format!(
                    "{rule} at {}{}",
                    and_list(at.into_iter().map(time_said).collect()),
                    until_said(repeat.until.as_deref())
                )
            }
            Timing::Hourly {
                every_min,
                between,
                until,
            } => {
                let every = match *every_min {
                    60 => "Every hour".to_string(),
                    m if m % 60 == 0 => format!("Every {} hours", m / 60),
                    m => format!("Every {m} minutes"),
                };
                let between = between
                    .as_ref()
                    .and_then(|b| {
                        Some(format!(
                            ", between {} and {}",
                            time_said(time_of(&b.from)?),
                            time_said(time_of(&b.to)?)
                        ))
                    })
                    .unwrap_or_default();
                format!("{every}{between}{}", until_said(until.as_deref()))
            }
            Timing::Once { day, at } => match (day_of(day), time_of(at)) {
                (Some(d), Some(t)) => {
                    format!("Once, on {} at {}", d.format("%a %-d %b"), time_said(t))
                }
                _ => format!("Once, on {day} at {at}"),
            },
        }
    }

    /// **When it next runs after `after`, on `tz`'s clock** (#1045), or
    /// `None` when it never will again: a one-time job past its time, a
    /// repeat past its last day.
    pub fn next_after<Z: TimeZone>(&self, after: u64, tz: &Z) -> Option<u64> {
        let today = day_on(tz, after)?;
        match self {
            Timing::Once { day, at } => {
                day_at(tz, day_of(day)?, time_of(at)?).filter(|t| *t > after)
            }
            Timing::Repeat {
                repeat,
                times,
                from,
            } => {
                let from = day_of(from)?;
                let until = repeat.until.as_deref().and_then(day_of);
                let at: Vec<chrono::NaiveTime> = times.iter().filter_map(|t| time_of(t)).collect();
                let start = today.max(from);
                (0..LOOK_AHEAD_DAYS)
                    .map_while(|i| start.checked_add_days(chrono::Days::new(i)))
                    .take_while(|d| until.is_none_or(|u| *d <= u))
                    .filter(|d| occurs(&repeat.rule, from, *d))
                    .find_map(|d| {
                        at.iter()
                            .filter_map(|t| day_at(tz, d, *t))
                            .filter(|i| *i > after)
                            .min()
                    })
            }
            Timing::Hourly {
                every_min,
                between,
                until,
            } => {
                use chrono::Timelike;
                let step = usize::from((*every_min).max(5));
                let (first, last) = match between {
                    Some(b) => (time_of(&b.from)?, time_of(&b.to)?),
                    None => (
                        chrono::NaiveTime::MIN,
                        chrono::NaiveTime::from_hms_opt(23, 59, 0)?,
                    ),
                };
                let (first, last) = (
                    first.num_seconds_from_midnight() / 60,
                    last.num_seconds_from_midnight() / 60,
                );
                let until = until.as_deref().and_then(day_of);
                // Today's times, else tomorrow's first: a day ahead to spare.
                (0..3)
                    .map_while(|i| today.checked_add_days(chrono::Days::new(i)))
                    .take_while(|d| until.is_none_or(|u| *d <= u))
                    .find_map(|d| {
                        (first..=last)
                            .step_by(step)
                            .filter_map(|m| chrono::NaiveTime::from_hms_opt(m / 60, m % 60, 0))
                            .filter_map(|t| day_at(tz, d, t))
                            .filter(|i| *i > after)
                            .min()
                    })
            }
        }
    }
}

impl Schedule {
    /// **The job Setup's question makes** (#2019, step 3): a quiet job woken by
    /// any mail, whose prompt's first line is [`MAIL_REPLIES_TITLE`]. The Board
    /// says "Turn it off" for it, and shows what it does without that line.
    pub fn is_mail_replies(&self) -> bool {
        self.quiet
            && self.on_mail.as_ref().is_some_and(|m| m.any)
            && self.prompt.lines().next().map(str::trim) == Some(MAIL_REPLIES_TITLE)
    }

    /// **When it runs, in words** (#1045): its timing's, else its cron's as
    /// before ([`describe`]), or "once" for a one-shot.
    pub fn when_said(&self) -> String {
        match (&self.timing, &self.on_mail) {
            (Some(t), _) => t.said(),
            // **Woken by mail** (#1933, step 4): it has no clock to say.
            (None, Some(m)) => m.said(),
            (None, None) if self.recurring => describe(&self.cron),
            (None, None) => "once".into(),
        }
    }
}

/// **A cron as the Board's editor shows it, when it can** (#1045): `None`
/// for one it can't, which stays as it is until its person picks a new
/// timing. Shown means the same slots: every few minutes or hours, all day
/// or between two hours; or at one minute past one to six hours, every day,
/// on days of the week or on days of the month. `from` is the day it was
/// set, which a repeat counts from.
pub fn timing_of_cron(cron: &str, from: &str) -> Option<Timing> {
    let expression = match cron.trim() {
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        e => e,
    };
    let fields: Vec<&str> = expression.split_whitespace().collect();
    let [min, hour, dom, mon, dow] = fields.as_slice() else {
        return None;
    };
    if *mon != "*" {
        return None;
    }
    let num = |s: &str, max: u32| s.parse::<u32>().ok().filter(|n| *n <= max);
    let hours = |s: &str| -> Option<(u32, u32)> {
        let (a, b) = s.split_once('-')?;
        Some((num(a, 23)?, num(b, 23)?)).filter(|(a, b)| a < b)
    };
    let timing = if *dom == "*" && *dow == "*" && min.starts_with("*/") {
        // Every 5, 10, 15 or 30 minutes, all day or between two hours.
        let step = u16::try_from(num(&min[2..], 59)?).ok()?;
        let between = match *hour {
            "*" => None,
            h => {
                let (a, b) = hours(h)?;
                Some(Between {
                    from: format!("{a:02}:00"),
                    to: format!("{b:02}:{:02}", 60 - u32::from(step)),
                })
            }
        };
        Timing::Hourly {
            every_min: step,
            between,
            until: None,
        }
    } else if *dom == "*" && *dow == "*" && *min == "0" && (hour.contains(['*', '-'])) {
        // On the hour, every hour or every few, all day or between two.
        match *hour {
            "*" => Timing::Hourly {
                every_min: 60,
                between: None,
                until: None,
            },
            h if h.starts_with("*/") => Timing::Hourly {
                every_min: u16::try_from(num(&h[2..], 23)? * 60).ok()?,
                between: None,
                until: None,
            },
            h => {
                let (a, b) = hours(h)?;
                Timing::Hourly {
                    every_min: 60,
                    between: Some(Between {
                        from: format!("{a:02}:00"),
                        to: format!("{b:02}:00"),
                    }),
                    until: None,
                }
            }
        }
    } else {
        // At one minute past one to six hours, on some days.
        let m = num(min, 59)?;
        let times = hour
            .split(',')
            .map(|h| num(h, 23).map(|h| format!("{h:02}:{m:02}")))
            .collect::<Option<Vec<String>>>()?;
        let rule = match (*dom, *dow) {
            ("*", "*") => crate::task::Rule::Daily { every: 1 },
            ("*", days) => crate::task::Rule::Weekly {
                every: 1,
                days: cron_weekdays(days)?,
            },
            (days, "*") => crate::task::Rule::Monthly {
                every: 1,
                on: crate::task::MonthlyOn::Each(cron_days_of_month(days)?),
            },
            _ => return None,
        };
        let mut times = times;
        times.sort();
        Timing::Repeat {
            repeat: crate::task::Repeat { rule, until: None },
            times,
            from: from.to_string(),
        }
    };
    timing.check().ok().map(|()| timing)
}

/// A cron's day-of-week field as days, Monday first: numbers (0 and 7 are
/// Sunday), names, ranges and lists; `None` for steps or anything else.
fn cron_weekdays(field: &str) -> Option<Vec<crate::task::Weekday>> {
    use crate::task::Weekday::*;
    const BY_NUMBER: [crate::task::Weekday; 8] = [Sun, Mon, Tue, Wed, Thu, Fri, Sat, Sun];
    const NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let one = |s: &str| -> Option<usize> {
        let s = s.to_ascii_lowercase();
        NAMES
            .iter()
            .position(|n| *n == s)
            .or_else(|| s.parse::<usize>().ok().filter(|n| *n <= 7))
    };
    let mut days = Vec::new();
    for part in field.split(',') {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (one(a)?, one(b)?),
            None => (one(part)?, one(part)?),
        };
        if a > b {
            return None;
        }
        days.extend((a..=b).map(|n| BY_NUMBER[n]));
    }
    days.sort();
    days.dedup();
    Some(days)
}

/// A cron's day-of-month field as days: numbers, ranges and lists. **The
/// 1st to the 28th only** (j2's N1 on #1351): cron skips a month without a
/// 29th to 31st, where the editor's day falls on the month's last.
fn cron_days_of_month(field: &str) -> Option<Vec<u8>> {
    let one = |s: &str| s.parse::<u8>().ok().filter(|n| (1..=28).contains(n));
    let mut days = Vec::new();
    for part in field.split(',') {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (one(a)?, one(b)?),
            None => (one(part)?, one(part)?),
        };
        if a > b {
            return None;
        }
        days.extend(a..=b);
    }
    days.sort();
    days.dedup();
    Some(days)
}

#[cfg(test)]
mod tests {

    /// **A job's timing in words** (#965): the common shapes, and the rest
    /// as written.
    #[test]
    fn a_jobs_timing_is_said_in_words() {
        for (cron, words) in [
            ("* * * * *", "every minute"),
            ("*/1 * * * *", "every minute"),
            ("*/5 * * * *", "every 5 minutes"),
            ("15 * * * *", "every hour at :15"),
            ("0 */2 * * *", "every 2 hours"),
            ("30 */1 * * *", "every hour at :30"),
            ("0 8 * * *", "every day at 8:00"),
            ("0 8,17 * * *", "every day at 8:00 and 17:00"),
            ("5 7,12,19 * * *", "every day at 7:05, 12:05 and 19:05"),
            ("0 17 * * 5", "Fridays at 17:00"),
            ("0 17 * * FRI", "Fridays at 17:00"),
            ("40 7 * * 1-5", "weekdays at 7:40"),
            ("0 10 * * 0,6", "weekends at 10:00"),
            ("0 10 * * 6,7", "weekends at 10:00"),
            ("0 9 * * 1,4", "Mondays and Thursdays at 9:00"),
            ("0 9 1 * *", "on the 1st of every month at 9:00"),
            ("0 9 22 * *", "on the 22nd of every month at 9:00"),
            ("0 9 13 * *", "on the 13th of every month at 9:00"),
        ] {
            assert_eq!(describe(cron), words, "{cron}");
        }
        for cron in [
            "0 9 1,15 * *",
            "0 9 * 1 *",
            "0 9 1 * 1",
            "*/7 9-17 * * *",
            "0 9 * * 2-4",
            "x",
        ] {
            assert_eq!(
                describe(cron),
                format!("on the schedule \"{cron}\""),
                "{cron}"
            );
        }
    }

    /// **A delete by a person says who** (#965); one through the tool says
    /// nobody, as every delete before did, and reads back the same.
    #[test]
    fn a_delete_from_a_card_says_who() {
        let dir = crate::test_support::scratch("schedule-delete-by");
        let store = Schedules::open(&dir).unwrap();
        let yuki = HumanId("yuki".into());
        let a = store
            .create(
                ConvId("c".into()),
                "0 9 * * *".into(),
                "standup".into(),
                true,
                yuki.clone(),
                None,
                None,
                false,
                1,
            )
            .unwrap();
        let b = store
            .create(
                ConvId("c".into()),
                "0 9 * * *".into(),
                "retro".into(),
                true,
                yuki.clone(),
                None,
                None,
                false,
                1,
            )
            .unwrap();
        store.delete_by(&a.id, 2, &yuki).unwrap();
        store.delete(&b.id, 2).unwrap();
        assert!(store.live(3).unwrap().is_empty());
        let bys: Vec<Option<HumanId>> = store
            .all()
            .unwrap()
            .into_iter()
            .filter_map(|act| match act {
                ScheduleAct::Deleted { by, .. } => Some(by),
                _ => None,
            })
            .collect();
        assert_eq!(bys, vec![Some(yuki), None]);
        let text = std::fs::read_to_string(store.path()).unwrap();
        assert_eq!(
            text.matches("\"by\"").count(),
            1,
            "absent when nobody: {text}"
        );
    }
    use super::*;
    use chrono::{Datelike, Timelike};

    fn utc() -> chrono::Utc {
        chrono::Utc
    }

    /// 2026-09-14 08:00:00 UTC, a Monday.
    const MONDAY_8AM: u64 = 1_789_372_800;

    fn secs(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> u64 {
        chrono::NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
            .and_utc()
            .timestamp() as u64
    }

    fn tmp() -> std::path::PathBuf {
        crate::test_support::scratch("vilagosched")
    }

    /// **A job a ring note made reads back reduced** (#1023, Yuki
    /// 2026-10-18), and any other job doesn't -- nor says so on the wire.
    #[test]
    fn a_job_made_on_a_ring_note_reads_back_reduced() {
        let store = Schedules::open(&crate::test_support::scratch("schedule-reduced")).unwrap();
        let ring = store
            .create_with(
                ConvId("d".into()),
                "0 9 * * *".into(),
                "call me".into(),
                true,
                HumanId("yuki".into()),
                None,
                None,
                true,
                true,
                100,
            )
            .unwrap();
        assert!(ring.reduced);
        assert!(store.get(&ring.id).unwrap().unwrap().reduced);
        let plain = a_schedule(&store, "0 9 * * *", true, 100);
        assert!(!plain.reduced);
        assert!(!serde_json::to_string(&plain).unwrap().contains("reduced"));
    }

    /// **A visitor's job keeps who asked** (#971 PR 4b): set by an envoy,
    /// read back with them; any other job is written as before.
    #[test]
    fn a_visitors_job_keeps_who_asked() {
        let store = Schedules::open(&crate::test_support::scratch("sched-visitor")).unwrap();
        let ann = crate::task::AskedBy {
            key: "AAAA1111".into(),
            name: "Ann".into(),
        };
        let e1 = crate::ids::InstanceKey::new("yuki", "e1");
        let s = store
            .create_for_a_visitor(
                ConvId("family".into()),
                "0 9 * * *".into(),
                "the pool's hours".into(),
                true,
                HumanId("yuki".into()),
                None,
                None,
                e1.clone(),
                ann.clone(),
                1,
            )
            .unwrap();
        let back = store
            .live(2)
            .unwrap()
            .into_iter()
            .find(|x| x.id == s.id)
            .unwrap();
        assert_eq!(back.visitor, Some(ann));
        assert_eq!(back.envoy, Some(e1));
        let plain = a_schedule(&store, "0 9 * * *", true, 1);
        assert!(!serde_json::to_string(&plain).unwrap().contains("visitor"));
    }

    fn a_schedule(store: &Schedules, cron: &str, recurring: bool, now: u64) -> Schedule {
        let parsed = parse(cron).unwrap();
        let fire_at = (!recurring).then(|| one_shot_time(&parsed, now, &utc()).unwrap());
        store
            .create(
                ConvId("g1".into()),
                cron.into(),
                "look at the board".into(),
                recurring,
                HumanId("yuki".into()),
                None,
                fire_at,
                false,
                now,
            )
            .unwrap()
    }

    /// **The remembered fold follows every change to the store** (#363): a
    /// schedule created, fired or deleted after `live` has been asked is in
    /// the next answer, and a store opened afresh answers the same.
    #[test]
    fn what_is_live_follows_every_change_after_it_was_asked() {
        let d = tmp();
        let store = Schedules::open(&d).unwrap();
        let ids = |v: Vec<Schedule>| v.into_iter().map(|s| s.id.0).collect::<Vec<_>>();
        let a = a_schedule(&store, "*/5 * * * *", true, MONDAY_8AM);
        assert_eq!(ids(store.live(MONDAY_8AM).unwrap()), [a.id.0.as_str()]);
        let b = a_schedule(&store, "0 9 * * *", false, MONDAY_8AM);
        assert_eq!(
            ids(store.live(MONDAY_8AM).unwrap()),
            [a.id.0.as_str(), b.id.0.as_str()],
            "created after the last ask"
        );
        store.fired(&b.id, MONDAY_8AM + 3600).unwrap();
        assert_eq!(
            ids(store.live(MONDAY_8AM).unwrap()),
            [a.id.0.as_str()],
            "a one-shot that fired"
        );
        store.delete(&a.id, MONDAY_8AM + 7200).unwrap();
        assert!(
            store.live(MONDAY_8AM).unwrap().is_empty(),
            "deleted after the last ask"
        );
        assert!(Schedules::open(&d)
            .unwrap()
            .live(MONDAY_8AM)
            .unwrap()
            .is_empty());
    }

    /// **The day of the week counts Sunday as 0** (#1349): `1-5` is Monday
    /// to Friday, as the dialect says and `describe` reads it. The `cron`
    /// crate counts Sunday as 1, so `1-5` ran Sunday to Thursday, and `0`
    /// was refused.
    #[test]
    fn the_days_of_the_week_count_sunday_as_0() {
        use chrono::Weekday::*;
        let days = |cron: &str| -> Vec<chrono::Weekday> {
            let s = parse(cron).unwrap_or_else(|e| panic!("{cron}: {e}"));
            let mut at = MONDAY_8AM;
            (0..7)
                .map(|_| {
                    at = next_match(&s, at, &utc()).unwrap();
                    utc().timestamp_opt(at as i64, 0).unwrap().weekday()
                })
                .collect()
        };
        assert_eq!(days("0 9 * * 1-5"), [Mon, Tue, Wed, Thu, Fri, Mon, Tue]);
        assert_eq!(days("0 9 * * 0"), [Sun; 7]);
        assert_eq!(days("0 9 * * 7"), [Sun; 7]);
        assert_eq!(days("0 9 * * 6,0"), [Sat, Sun, Sat, Sun, Sat, Sun, Sat]);
        assert_eq!(days("0 9 * * 5-7"), [Fri, Sat, Sun, Fri, Sat, Sun, Fri]);
        assert_eq!(days("0 9 * * */2"), [Tue, Thu, Sat, Sun, Tue, Thu, Sat]);
        assert_eq!(days("0 9 * * 1-5/2"), [Mon, Wed, Fri, Mon, Wed, Fri, Mon]);
        assert_eq!(days("0 9 * * mon,WED"), [Mon, Wed, Mon, Wed, Mon, Wed, Mon]);
        assert_eq!(days("0 9 * * 0-6"), [Mon, Tue, Wed, Thu, Fri, Sat, Sun]);
        for refused in ["0 9 * * 8", "0 9 * * 5-1", "0 9 * * 1/0", "0 9 * * funday"] {
            assert!(parse(refused).is_err(), "{refused}");
        }
        assert_eq!(describe("0 9 * * 1-5"), "weekdays at 9:00");
    }

    /// **Days of the month or days of the week** (#1354): a cron naming
    /// both runs on either, as POSIX and Vixie cron say, and on a day that is
    /// both, once. Either goes by how the fields are written: one starting
    /// with `*` makes it both, as in Vixie cron. The month holds for both.
    #[test]
    fn a_cron_naming_days_of_the_month_and_of_the_week_runs_on_either() {
        use chrono::Weekday::*;
        let ymd = |y: i32, mo: u32, d: u32| utc().with_ymd_and_hms(y, mo, d, 0, 0, 0).unwrap();
        let runs = |cron: &str, from: u64, n: usize| -> Vec<(u32, u32, chrono::Weekday)> {
            let s = parse(cron).unwrap_or_else(|e| panic!("{cron}: {e}"));
            let mut at = from;
            (0..n)
                .map(|_| {
                    at = next_match(&s, at, &utc()).unwrap();
                    let d = utc().timestamp_opt(at as i64, 0).unwrap();
                    assert_eq!((d.hour(), d.minute()), (9, 0), "{cron}");
                    (d.month(), d.day(), d.weekday())
                })
                .collect()
        };
        // From Monday 2026-09-14: the Mondays, and Thursday the 1st.
        assert_eq!(
            runs("0 9 1 * 1", MONDAY_8AM, 6),
            [
                (9, 14, Mon),
                (9, 21, Mon),
                (9, 28, Mon),
                (10, 1, Thu),
                (10, 5, Mon),
                (10, 12, Mon)
            ]
        );
        // Monday 2027-02-01 is both, and runs once.
        let jan_31 = ymd(2027, 1, 31).timestamp() as u64;
        assert_eq!(runs("0 9 1 * mon", jan_31, 2), [(2, 1, Mon), (2, 8, Mon)]);
        // Lists on both sides.
        assert_eq!(
            runs("0 9 1,15 * 6,0", MONDAY_8AM, 5),
            [
                (9, 15, Tue),
                (9, 19, Sat),
                (9, 20, Sun),
                (9, 26, Sat),
                (9, 27, Sun)
            ]
        );
        // The month holds for both: in June, the 1st (a Tuesday) and Mondays.
        assert_eq!(
            runs("0 9 1 6 1", MONDAY_8AM, 3),
            [(6, 1, Tue), (6, 7, Mon), (6, 14, Mon)]
        );
        // A field starting with `*` makes it both: Mondays on odd days, and
        // the 1st when it is a Sunday, Tuesday, Thursday or Saturday.
        assert_eq!(
            runs("0 9 */2 * 1", MONDAY_8AM, 3),
            [(9, 21, Mon), (10, 5, Mon), (10, 19, Mon)]
        );
        assert_eq!(
            runs("0 9 1 * */2", MONDAY_8AM, 3),
            [(10, 1, Thu), (11, 1, Sun), (12, 1, Tue)]
        );
        // Only one of them restricted: as before.
        assert_eq!(
            runs("0 9 1 * *", MONDAY_8AM, 2),
            [(10, 1, Thu), (11, 1, Sun)]
        );
        assert_eq!(
            runs("0 9 * * 1", MONDAY_8AM, 2),
            [(9, 14, Mon), (9, 21, Mon)]
        );
        // A week's fires count a day that is both once.
        let week =
            |cron: &str, from: u64| fires_in_the_next_week(&parse(cron).unwrap(), from, &utc());
        assert_eq!(week("0 9 1 * 1", ymd(2026, 9, 28).timestamp() as u64), 2);
        assert_eq!(week("0 9 1 * 1", jan_31), 1);
        assert_eq!(week("0 9 1-31 * 1", MONDAY_8AM), 7);
    }

    #[test]
    fn a_five_field_expression_is_minutes_first() {
        let s = parse("0 9 * * 1-5").unwrap();
        let next = next_match(&s, MONDAY_8AM, &utc()).unwrap();
        assert_eq!(next, MONDAY_8AM + 3600, "09:00 on the same Monday");
        let d = utc().timestamp_opt(next as i64, 0).unwrap();
        assert_eq!((d.hour(), d.minute()), (9, 0));
        assert_eq!(d.weekday(), chrono::Weekday::Mon);
    }

    #[test]
    fn six_and_seven_field_expressions_are_refused_by_name() {
        for e in ["0 0 9 * * 1-5", "0 0 9 * * 1-5 2026"] {
            let err = parse(e).unwrap_err().to_string();
            assert!(err.contains("SECONDS"), "{e}: {err}");
        }
    }

    #[test]
    fn the_ts_extensions_are_refused_by_name() {
        for e in ["0 9 L * *", "0 9 * * 5#2", "0 9 ? * *"] {
            let err = parse(e).unwrap_err().to_string();
            assert!(err.contains("L, W, # or ?"), "{e}: {err}");
        }
    }

    /// **`JUL` and `JULY` are month names, not extensions.** The check was an
    /// unanchored substring scan for `L`, so a valid five-field expression was
    /// refused — and the refusal told the owner to write a five-field
    /// expression about an expression that already had five.
    #[test]
    fn a_month_name_ending_in_l_is_not_an_extension() {
        for e in ["0 9 1 JUL *", "0 9 1 jul *", "0 9 1 JULY *"] {
            assert!(parse(e).is_ok(), "{e}: {}", parse(e).unwrap_err());
        }
        // The extensions themselves are still refused, suffix included.
        for e in ["0 9 L * *", "0 9 15L * *", "0 9 15W * *", "0 9 * * LW"] {
            let err = parse(e).unwrap_err().to_string();
            assert!(err.contains("L, W, # or ?"), "{e}: {err}");
        }
    }

    #[test]
    fn a_four_field_expression_says_how_many_fields_it_has() {
        let err = parse("9 * * 1-5").unwrap_err().to_string();
        assert!(err.contains("has 4 fields"), "{err}");
    }

    #[test]
    fn a_shorthand_is_accepted() {
        assert!(parse("@daily").is_ok());
    }

    #[test]
    fn a_recurring_slot_missed_while_down_is_not_caught_up() {
        let store = Schedules::open(&tmp()).unwrap();
        a_schedule(&store, "0 9 * * *", true, MONDAY_8AM - 48 * 3600);
        // The process was down over Tuesday 09:00. The cursor starts at now.
        let tuesday_10 = secs(2026, 9, 15, 10, 0);
        assert!(store
            .due(tuesday_10, tuesday_10, &utc())
            .unwrap()
            .due
            .is_empty());
        // And the next slot arms.
        let wednesday_9 = secs(2026, 9, 16, 9, 0);
        assert_eq!(
            store
                .due(tuesday_10, wednesday_9, &utc())
                .unwrap()
                .due
                .len(),
            1
        );
    }

    /// **One bad row must not stop every schedule in every room.** The parse
    /// error used `?` inside the loop, so a single expression in a dialect this
    /// build does not know disabled scheduling globally — the caller logged
    /// "could not read the schedules" and no schedule fired again.
    #[test]
    fn one_unreadable_row_does_not_stop_the_others() {
        let store = Schedules::open(&tmp()).unwrap();
        // As if written under another dialect: the store takes it, the tool
        // would have refused it.
        store
            .create(
                ConvId("g1".into()),
                "0 0 9 * * 1-5".into(),
                "seconds first".into(),
                true,
                HumanId("yuki".into()),
                None,
                None,
                false,
                MONDAY_8AM,
            )
            .unwrap();
        let good = a_schedule(&store, "0 9 * * *", true, MONDAY_8AM - 86400);
        let found = store
            .due(secs(2026, 9, 14, 8, 59), secs(2026, 9, 14, 9, 0), &utc())
            .unwrap();
        assert_eq!(found.due.len(), 1, "the readable row is still due");
        assert_eq!(found.due[0].id, good.id);
        assert_eq!(found.unreadable.len(), 1, "and the bad one is named");
        assert_eq!(found.unreadable[0].0.id.0, "s1");
        assert!(
            found.unreadable[0].1.contains("SECONDS"),
            "{}",
            found.unreadable[0].1
        );
    }

    #[test]
    fn a_schedule_cannot_fire_for_a_slot_before_it_existed() {
        let store = Schedules::open(&tmp()).unwrap();
        // Created at 09:05:01, cursor last left at 09:04:59.
        a_schedule(&store, "*/5 * * * *", true, secs(2026, 9, 15, 9, 5) + 1);
        let due = store
            .due(
                secs(2026, 9, 15, 9, 4) + 59,
                secs(2026, 9, 15, 9, 5) + 59,
                &utc(),
            )
            .unwrap();
        assert!(due.due.is_empty(), "the 09:05 slot predates the schedule");
        // 09:10 is the first slot it can have.
        assert_eq!(
            store
                .due(
                    secs(2026, 9, 15, 9, 4) + 59,
                    secs(2026, 9, 15, 9, 10),
                    &utc()
                )
                .unwrap()
                .due
                .len(),
            1
        );
    }

    #[test]
    fn an_expired_schedule_is_not_live_and_not_due() {
        let store = Schedules::open(&tmp()).unwrap();
        let parsed = parse("0 9 * * *").unwrap();
        let now = MONDAY_8AM;
        store
            .create(
                ConvId("g1".into()),
                "0 9 * * *".into(),
                "standup".into(),
                true,
                HumanId("yuki".into()),
                Some(now + 3600),
                None,
                false,
                now,
            )
            .unwrap();
        assert_eq!(store.live(now).unwrap().len(), 1);
        assert_eq!(store.live(now + 7200).unwrap().len(), 0);
        assert!(store
            .due(now - 86400, now + 7200, &utc())
            .unwrap()
            .due
            .is_empty());
        let _ = parsed;
    }

    #[test]
    fn a_one_shot_fires_once_and_the_fold_drops_it() {
        let store = Schedules::open(&tmp()).unwrap();
        let now = MONDAY_8AM;
        let s = a_schedule(&store, "0 17 18 9 *", false, now);
        assert!(s.fire_at.is_some());
        let fire = s.fire_at.unwrap();
        assert!(store
            .due(fire - 1, fire - 1, &utc())
            .unwrap()
            .due
            .is_empty());
        assert_eq!(store.due(fire - 1, fire, &utc()).unwrap().due.len(), 1);
        store.fired(&s.id, fire).unwrap();
        assert!(store.live(fire).unwrap().is_empty(), "consumed");
    }

    #[test]
    fn a_missed_one_shot_leaves_the_live_set() {
        let store = Schedules::open(&tmp()).unwrap();
        let now = MONDAY_8AM;
        let s = a_schedule(&store, "0 17 18 9 *", false, now);
        store
            .missed(&s.id, now + 7200, "the harness was down")
            .unwrap();
        assert!(store.live(now + 7200).unwrap().is_empty());
    }

    #[test]
    fn a_recurring_schedule_stays_live_after_firing() {
        let store = Schedules::open(&tmp()).unwrap();
        let now = MONDAY_8AM;
        let s = a_schedule(&store, "0 9 * * *", true, now);
        store.fired(&s.id, MONDAY_8AM + 3600).unwrap();
        let live = store.live(MONDAY_8AM + 3600).unwrap();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].last_fired, Some(MONDAY_8AM + 3600));
    }

    #[test]
    fn a_deleted_schedule_is_gone() {
        let store = Schedules::open(&tmp()).unwrap();
        let s = a_schedule(&store, "0 9 * * *", true, MONDAY_8AM);
        store.delete(&s.id, MONDAY_8AM + 60).unwrap();
        assert!(store.live(MONDAY_8AM + 60).unwrap().is_empty());
    }

    /// **A refusal notice is spent by the next fire.** Saying it once per run
    /// of refusals is the point; saying it on every refused slot would be a
    /// message every five minutes for ever.
    #[test]
    fn a_refusal_notice_is_spent_by_the_next_fire() {
        let store = Schedules::open(&tmp()).unwrap();
        let s = a_schedule(&store, "0 9 * * *", true, MONDAY_8AM);
        assert!(!s.told_refused);
        store.refused(&s.id, MONDAY_8AM + 1).unwrap();
        assert!(
            store.live(MONDAY_8AM + 1).unwrap()[0].told_refused,
            "the refusal was said"
        );
        store.fired(&s.id, MONDAY_8AM + 3600).unwrap();
        assert!(
            !store.live(MONDAY_8AM + 3600).unwrap()[0].told_refused,
            "and a later run of refusals is said again"
        );
    }

    #[test]
    fn ids_are_unique_without_a_clock_or_a_random_source() {
        let store = Schedules::open(&tmp()).unwrap();
        let a = a_schedule(&store, "0 9 * * *", true, MONDAY_8AM);
        let b = a_schedule(&store, "0 10 * * *", true, MONDAY_8AM);
        assert_ne!(a.id, b.id);
        assert_eq!(a.id.0, "s1");
        assert_eq!(b.id.0, "s2");
    }

    /// **`live()` promises oldest first and returned the ids as strings**:
    /// `s1, s10, s2`. The order is what `list_schedules` shows.
    #[test]
    fn live_is_oldest_first_even_at_ten() {
        let store = Schedules::open(&tmp()).unwrap();
        // **The same second for all ten**, which is the realistic burst:
        // one agent turn raising several jobs ties on `created_at`.
        for _ in 0..10 {
            a_schedule(&store, "0 9 * * *", true, MONDAY_8AM);
        }
        let ids: Vec<String> = store
            .live(MONDAY_8AM + 100)
            .unwrap()
            .iter()
            .map(|s| s.id.0.clone())
            .collect();
        let want: Vec<String> = (1..=10).map(|n| format!("s{n}")).collect();
        assert_eq!(ids, want);
    }

    #[test]
    fn the_week_count_caps_rather_than_counting_forever() {
        let every_minute = parse("* * * * *").unwrap();
        assert_eq!(
            fires_in_the_next_week(&every_minute, MONDAY_8AM, &utc()),
            31
        );
        let daily = parse("0 9 * * *").unwrap();
        assert_eq!(fires_in_the_next_week(&daily, MONDAY_8AM, &utc()), 7);
    }

    /// **The fall-back hour repeats and the job fires in both.** The `cron`
    /// crate's own iteration emits both occurrences of an ambiguous local time,
    /// and the design keeps that: the wall clock repeated, so the job does.
    #[test]
    fn a_repeated_local_hour_fires_twice() {
        let tz = chrono_tz::America::New_York;
        let s = parse("0 1 * * *").unwrap();
        // 2025-11-02: clocks go back at 02:00 EDT, so 01:00 occurs twice.
        let before = chrono::NaiveDate::from_ymd_opt(2025, 11, 2)
            .unwrap()
            .and_hms_opt(0, 30, 0)
            .unwrap()
            .and_local_timezone(tz)
            .unwrap()
            .timestamp() as u64;
        let first = next_match(&s, before, &tz).unwrap();
        let second = next_match(&s, first, &tz).unwrap();
        assert_ne!(first, second, "two distinct instants");
        assert_eq!(second - first, 3600, "an hour apart, both at 01:00");
        for t in [first, second] {
            let d = tz.timestamp_opt(t as i64, 0).unwrap();
            assert_eq!((d.hour(), d.minute()), (1, 0));
        }
    }

    /// **A time the clock skips does not fire.** 2025-03-09 02:00 does not
    /// exist in New York, so the next match after the 8th is the 10th.
    #[test]
    fn a_skipped_local_time_fires_the_next_day() {
        let tz = chrono_tz::America::New_York;
        let s = parse("0 2 * * *").unwrap();
        let after = chrono::NaiveDate::from_ymd_opt(2025, 3, 8)
            .unwrap()
            .and_hms_opt(3, 0, 0)
            .unwrap()
            .and_local_timezone(tz)
            .unwrap()
            .timestamp() as u64;
        let next = next_match(&s, after, &tz).unwrap();
        let d = tz.timestamp_opt(next as i64, 0).unwrap();
        assert_eq!((d.year(), d.month(), d.day(), d.hour()), (2025, 3, 10, 2));
    }

    #[test]
    fn a_time_of_day_or_a_date_pins_an_expression_to_a_clock() {
        for pinned in [
            "0 9 * * *",
            "30 8 * * 1-5",
            "0 * * * 1",
            "0 0 1 * *",
            "*/5 * * JAN *",
            "@daily",
            "@weekly",
            "@midnight",
            "@hourly",
            "0 * * * *",
            "15,45 * * * *",
            "*/10 * * * *",
            "nonsense",
        ] {
            assert!(pins_a_wall_time(pinned), "{pinned}");
        }
        for free in ["* * * * *", "*/5 * * * *", "*/15 * * * *", "*/3 * * * *"] {
            assert!(!pins_a_wall_time(free), "{free}");
        }
    }

    /// A Los Angeles wall-clock time as unix seconds.
    fn la(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> u64 {
        chrono::NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
            .and_local_timezone(chrono_tz::America::Los_Angeles)
            .earliest()
            .unwrap()
            .timestamp() as u64
    }

    /// **A person's stored zone decides when their schedule is due** (#825), and
    /// another person's does not. Yuki's `0 9 * * *` is due at 09:00 in Los
    /// Angeles, which is 16:00 UTC in September -- not at 09:00 UTC, which is
    /// what an install with no `TZ` did.
    #[test]
    fn a_persons_zone_decides_when_their_schedule_is_due() {
        let d = tmp();
        let store = Schedules::open(&d).unwrap();
        let zones = crate::zones::Zones::open(&d);
        zones
            .set(&HumanId("yuki".into()), "America/Los_Angeles", MONDAY_8AM)
            .unwrap();
        a_schedule(&store, "0 9 * * *", true, MONDAY_8AM);
        let nine_utc = secs(2026, 9, 14, 9, 0);
        assert!(
            store
                .due_in(nine_utc - 60, nine_utc, &zones)
                .unwrap()
                .due
                .is_empty(),
            "fired at 09:00 UTC, the machine's clock"
        );
        let nine_la = la(2026, 9, 14, 9, 0);
        assert_eq!(nine_la, secs(2026, 9, 14, 16, 0));
        assert_eq!(
            store
                .due_in(nine_la - 60, nine_la, &zones)
                .unwrap()
                .due
                .len(),
            1
        );
    }

    /// **Nobody said is today's behaviour, exactly**: the same answer as the
    /// machine's own clock at every minute of a day.
    #[test]
    fn with_no_zone_stored_a_schedule_is_due_when_it_always_was() {
        let d = tmp();
        let store = Schedules::open(&d).unwrap();
        let zones = crate::zones::Zones::open(&d);
        a_schedule(&store, "30 9 * * *", true, MONDAY_8AM);
        for m in (0..24 * 60).step_by(15) {
            let now = MONDAY_8AM + 3600 + m * 60;
            let ours = store.due_in(now - 900, now, &zones).unwrap().due.len();
            let machine = store.due(now - 900, now, &chrono::Local).unwrap().due.len();
            assert_eq!(ours, machine, "at {now}");
        }
    }

    /// **Across both 2026-27 Los Angeles transitions, 09:00 stays 09:00 on the
    /// person's wall** -- which is the whole reason a zone is stored rather
    /// than an offset. 2026-11-01 falls back (UTC-7 to UTC-8) and 2027-03-14
    /// springs forward (UTC-8 to UTC-7), so the UTC instant moves an hour each
    /// time and the local time does not.
    #[test]
    fn nine_in_los_angeles_stays_nine_across_daylight_saving() {
        let tz = crate::zones::Wall::Person(chrono_tz::America::Los_Angeles);
        let s = parse("0 9 * * *").unwrap();
        for (day, utc_hour) in [
            ((2026, 10, 31), 16),
            ((2026, 11, 1), 17),
            ((2026, 11, 2), 17),
            ((2027, 3, 13), 17),
            ((2027, 3, 14), 16),
            ((2027, 3, 15), 16),
        ] {
            let (y, mo, d) = day;
            let next = tz.next_match(&s, la(y, mo, d, 0, 0)).unwrap();
            assert_eq!(next, secs(y, mo, d, utc_hour, 0), "{day:?}");
        }
    }

    /// The hours the transitions repeat and skip, on a person's clock: 01:30 on
    /// 2026-11-01 happens twice and fires twice; 02:30 on 2027-03-14 does not
    /// happen and fires the next day.
    #[test]
    fn los_angeles_repeated_and_skipped_hours_on_a_persons_clock() {
        let tz = crate::zones::Wall::Person(chrono_tz::America::Los_Angeles);
        let repeated = parse("30 1 * * *").unwrap();
        let first = tz.next_match(&repeated, la(2026, 11, 1, 0, 0)).unwrap();
        let second = tz.next_match(&repeated, first).unwrap();
        assert_eq!(first, secs(2026, 11, 1, 8, 30));
        assert_eq!(second, secs(2026, 11, 1, 9, 30));
        let skipped = parse("30 2 * * *").unwrap();
        let next = tz.next_match(&skipped, la(2027, 3, 14, 0, 0)).unwrap();
        assert_eq!(next, secs(2027, 3, 15, 9, 30));
    }

    #[test]
    fn a_deleted_job_says_so_and_a_fired_one_does_not() {
        let home = crate::test_support::scratch("sched-deleted");
        let store = Schedules::open(&home).unwrap();
        let s = store
            .create(
                crate::ConvId("g".into()),
                "*/5 * * * *".into(),
                "Weather: today's forecast".into(),
                true,
                crate::HumanId("yuki".into()),
                None,
                None,
                false,
                1,
            )
            .unwrap();
        assert!(!store.deleted(&s.id).unwrap());
        store.fired(&s.id, 10).unwrap();
        assert!(!store.deleted(&s.id).unwrap(), "a fire is not a delete");
        store.delete(&s.id, 20).unwrap();
        assert!(store.deleted(&s.id).unwrap());
    }

    /// **A job's timing, as the Board's editor sets it** (#1045), held to
    /// the mockups Yuki approved on 2026-10-30, on his clock.
    mod a_jobs_timing {
        use super::*;
        use crate::task::{MonthlyOn, Nth, OnWhat, Repeat, Rule, Weekday};

        fn la() -> chrono_tz::Tz {
            chrono_tz::America::Los_Angeles
        }

        /// `y-mo-d h:mi` on Yuki's clock, as an instant.
        fn la_at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> u64 {
            la().with_ymd_and_hms(y, mo, d, h, mi, 0)
                .earliest()
                .unwrap()
                .timestamp() as u64
        }

        fn repeat(rule: Rule, times: &[&str], from: &str, until: Option<&str>) -> Timing {
            Timing::Repeat {
                repeat: Repeat {
                    rule,
                    until: until.map(Into::into),
                },
                times: times.iter().map(|t| t.to_string()).collect(),
                from: from.into(),
            }
        }

        fn weekdays() -> Rule {
            use Weekday::*;
            Rule::Weekly {
                every: 1,
                days: vec![Mon, Tue, Wed, Thu, Fri],
            }
        }

        fn hourly(every_min: u16, between: Option<(&str, &str)>, until: Option<&str>) -> Timing {
            Timing::Hourly {
                every_min,
                between: between.map(|(from, to)| Between {
                    from: from.into(),
                    to: to.into(),
                }),
                until: until.map(Into::into),
            }
        }

        fn once(day: &str, at: &str) -> Timing {
            Timing::Once {
                day: day.into(),
                at: at.into(),
            }
        }

        /// **Said as the mockups say it** (jobs-1, jobs-3): the task
        /// repeat's words, its times, and where it ends.
        #[test]
        fn it_is_said_as_the_mockups_say_it() {
            let from = "2026-10-30";
            assert_eq!(
                repeat(weekdays(), &["07:00"], from, None).said(),
                "Every week on Mon, Tue, Wed, Thu and Fri at 7:00"
            );
            assert_eq!(
                repeat(
                    Rule::Daily { every: 1 },
                    &["17:00", "08:00", "12:30"],
                    from,
                    None
                )
                .said(),
                "Every day at 8:00, 12:30 and 17:00"
            );
            assert_eq!(
                repeat(
                    Rule::Monthly {
                        every: 1,
                        on: MonthlyOn::Each(vec![15, 1])
                    },
                    &["09:00"],
                    from,
                    None
                )
                .said(),
                "Every month on the 1st and 15th at 9:00"
            );
            assert_eq!(
                repeat(
                    Rule::Monthly {
                        every: 1,
                        on: MonthlyOn::The {
                            nth: Nth::Second,
                            what: OnWhat::Day(Weekday::Tue)
                        }
                    },
                    &["18:00"],
                    from,
                    Some("2027-06-30")
                )
                .said(),
                "Every month on the second Tuesday at 18:00, until 30 Jun 2027"
            );
            assert_eq!(
                hourly(30, Some(("07:00", "22:00")), Some("2026-12-18")).said(),
                "Every 30 minutes, between 7:00 and 22:00, until 18 Dec 2026"
            );
            assert_eq!(
                once("2026-11-05", "08:30").said(),
                "Once, on Thu 5 Nov at 8:30"
            );
            // And the rest of what the editor sets.
            assert_eq!(
                repeat(
                    Rule::Weekly {
                        every: 2,
                        days: vec![Weekday::Mon]
                    },
                    &["09:00"],
                    from,
                    None
                )
                .said(),
                "Every 2 weeks on Monday at 9:00"
            );
            assert_eq!(
                repeat(Rule::Daily { every: 3 }, &["06:15"], from, None).said(),
                "Every 3 days at 6:15"
            );
            assert_eq!(hourly(60, None, None).said(), "Every hour");
            assert_eq!(hourly(120, None, None).said(), "Every 2 hours");
            assert_eq!(hourly(5, None, None).said(), "Every 5 minutes");
        }

        /// **When it next runs, on Yuki's clock** (#1045): from Friday 30
        /// October 2026 at 20:00, two days before the clocks go back.
        #[test]
        fn it_next_runs_on_the_persons_clock() {
            let fri_8pm = la_at(2026, 10, 30, 20, 0);
            let from = "2026-10-30";
            let next = |t: &Timing, after: u64| t.next_after(after, &la());

            // Weekdays at 7:00: Monday, after the clocks went back, so 15:00
            // UTC rather than 14:00.
            let weekday_7 = repeat(weekdays(), &["07:00"], from, None);
            assert_eq!(next(&weekday_7, fri_8pm), Some(la_at(2026, 11, 2, 7, 0)));
            assert_eq!(la_at(2026, 11, 2, 7, 0), secs(2026, 11, 2, 15, 0));

            // Every 2 days from Friday: Sunday, not Saturday.
            let every_2_days = repeat(Rule::Daily { every: 2 }, &["08:00"], from, None);
            assert_eq!(next(&every_2_days, fri_8pm), Some(la_at(2026, 11, 1, 8, 0)));

            // Several times a day, each strictly after.
            let three = repeat(
                Rule::Daily { every: 1 },
                &["08:00", "12:30", "17:00"],
                from,
                None,
            );
            assert_eq!(
                next(&three, la_at(2026, 10, 30, 12, 29)),
                Some(la_at(2026, 10, 30, 12, 30))
            );
            assert_eq!(
                next(&three, la_at(2026, 10, 30, 12, 30)),
                Some(la_at(2026, 10, 30, 17, 0))
            );
            assert_eq!(next(&three, fri_8pm), Some(la_at(2026, 10, 31, 8, 0)));

            // A day November doesn't have falls on its last.
            let the_31st = repeat(
                Rule::Monthly {
                    every: 1,
                    on: MonthlyOn::Each(vec![31]),
                },
                &["09:00"],
                "2026-11-01",
                None,
            );
            assert_eq!(
                next(&the_31st, la_at(2026, 11, 1, 0, 0)),
                Some(la_at(2026, 11, 30, 9, 0))
            );

            // The second Tuesday.
            let second_tuesday = repeat(
                Rule::Monthly {
                    every: 1,
                    on: MonthlyOn::The {
                        nth: Nth::Second,
                        what: OnWhat::Day(Weekday::Tue),
                    },
                },
                &["18:00"],
                from,
                None,
            );
            assert_eq!(
                next(&second_tuesday, fri_8pm),
                Some(la_at(2026, 11, 10, 18, 0))
            );

            // Every 2 months, counted from October: December, not November.
            let every_2_months = repeat(
                Rule::Monthly {
                    every: 2,
                    on: MonthlyOn::Each(vec![1]),
                },
                &["09:00"],
                from,
                None,
            );
            assert_eq!(
                next(&every_2_months, fri_8pm),
                Some(la_at(2026, 12, 1, 9, 0))
            );

            // Every 2 weeks on Monday, counted from this week: the 9th.
            let fortnightly = repeat(
                Rule::Weekly {
                    every: 2,
                    days: vec![Weekday::Mon],
                },
                &["09:00"],
                from,
                None,
            );
            assert_eq!(next(&fortnightly, fri_8pm), Some(la_at(2026, 11, 9, 9, 0)));

            // Until its last day, and not after.
            let until_sat = repeat(
                Rule::Daily { every: 1 },
                &["08:00"],
                from,
                Some("2026-10-31"),
            );
            assert_eq!(next(&until_sat, fri_8pm), Some(la_at(2026, 10, 31, 8, 0)));
            let until_fri = repeat(Rule::Daily { every: 1 }, &["08:00"], from, Some(from));
            assert_eq!(next(&until_fri, fri_8pm), None);

            // Not before the day it was set from.
            let from_thu = repeat(Rule::Daily { every: 1 }, &["08:00"], "2026-11-05", None);
            assert_eq!(next(&from_thu, fri_8pm), Some(la_at(2026, 11, 5, 8, 0)));
        }

        /// **Every few minutes or hours, only between two times** (#1045;
        /// Yuki, 2026-10-13: "with a 5-minute minimum").
        #[test]
        fn an_hourly_job_runs_between_its_times() {
            let next = |t: &Timing, after: u64| t.next_after(after, &la());
            let half_hourly = hourly(30, Some(("07:00", "22:00")), None);
            assert_eq!(
                next(&half_hourly, la_at(2026, 10, 30, 7, 10)),
                Some(la_at(2026, 10, 30, 7, 30))
            );
            assert_eq!(
                next(&half_hourly, la_at(2026, 10, 30, 21, 45)),
                Some(la_at(2026, 10, 30, 22, 0)),
                "the last time counts"
            );
            assert_eq!(
                next(&half_hourly, la_at(2026, 10, 30, 22, 0)),
                Some(la_at(2026, 10, 31, 7, 0)),
                "then tomorrow's first"
            );
            let ended = hourly(30, Some(("07:00", "22:00")), Some("2026-10-30"));
            assert_eq!(next(&ended, la_at(2026, 10, 30, 22, 0)), None);

            let every_5 = hourly(5, None, None);
            assert_eq!(
                next(&every_5, la_at(2026, 10, 30, 20, 2)),
                Some(la_at(2026, 10, 30, 20, 5))
            );
            assert_eq!(
                next(&every_5, la_at(2026, 10, 30, 23, 58)),
                Some(la_at(2026, 10, 31, 0, 0))
            );

            let two_hourly = hourly(120, Some(("07:00", "22:00")), None);
            assert_eq!(
                next(&two_hourly, la_at(2026, 10, 30, 7, 0)),
                Some(la_at(2026, 10, 30, 9, 0))
            );
            assert_eq!(
                next(&two_hourly, la_at(2026, 10, 30, 21, 0)),
                Some(la_at(2026, 10, 31, 7, 0)),
                "7, 9, ... 21: 23:00 is past 22:00"
            );
        }

        /// **Once, then never again.**
        #[test]
        fn a_one_time_job_runs_once() {
            let t = once("2026-11-05", "08:30");
            let at = la_at(2026, 11, 5, 8, 30);
            assert_eq!(t.next_after(la_at(2026, 10, 30, 20, 0), &la()), Some(at));
            assert_eq!(t.next_after(at, &la()), None);
        }

        /// **The nights the clocks change**: a time they skip is an hour
        /// later, and one they pass twice runs the first time.
        #[test]
        fn the_nights_the_clocks_change() {
            let at_2_30 = repeat(Rule::Daily { every: 1 }, &["02:30"], "2027-03-13", None);
            assert_eq!(
                at_2_30.next_after(la_at(2027, 3, 14, 0, 0), &la()),
                Some(secs(2027, 3, 14, 10, 30)),
                "3:30 PDT"
            );
            let at_1_30 = repeat(Rule::Daily { every: 1 }, &["01:30"], "2026-10-31", None);
            let first = secs(2026, 11, 1, 8, 30);
            assert_eq!(
                at_1_30.next_after(la_at(2026, 11, 1, 0, 0), &la()),
                Some(first),
                "1:30 PDT"
            );
            assert_eq!(
                at_1_30.next_after(first, &la()),
                Some(secs(2026, 11, 2, 9, 30)),
                "not 1:30 PST the same night"
            );
        }

        /// **What the editor can't set is refused, with why** (#1045).
        #[test]
        fn a_timing_the_editor_cant_set_is_refused() {
            let from = "2026-10-30";
            let daily = |times: &[&str]| repeat(Rule::Daily { every: 1 }, times, from, None);
            for ok in [
                repeat(weekdays(), &["07:00"], from, None),
                daily(&["08:00", "12:30", "17:00"]),
                daily(&["01:00", "02:00", "03:00", "04:00", "05:00", "06:00"]),
                hourly(5, None, None),
                hourly(30, Some(("07:00", "22:00")), Some("2026-12-18")),
                hourly(120, None, None),
                hourly(23 * 60, None, None),
                once("2026-11-05", "08:30"),
            ] {
                assert_eq!(ok.check(), Ok(()), "{ok:?}");
            }
            let refused = |t: Timing, why: &str| {
                let e = t.check().expect_err(why);
                assert!(e.contains(why), "{t:?}: {e}");
            };
            refused(daily(&[]), "1 to 6 times a day");
            refused(
                daily(&[
                    "01:00", "02:00", "03:00", "04:00", "05:00", "06:00", "07:00",
                ]),
                "1 to 6 times a day",
            );
            refused(daily(&["7:00"]), "is not a time");
            refused(daily(&["07:00", "07:00"]), "7:00 is given twice");
            refused(
                repeat(Rule::Daily { every: 1 }, &["07:00"], "2026-10-32", None),
                "is not a day",
            );
            refused(
                repeat(Rule::Daily { every: 0 }, &["07:00"], from, None),
                "every 1 to 99",
            );
            refused(
                repeat(
                    Rule::Weekly {
                        every: 1,
                        days: vec![],
                    },
                    &["07:00"],
                    from,
                    None,
                ),
                "at least one day",
            );
            refused(
                repeat(
                    Rule::Daily { every: 1 },
                    &["07:00"],
                    from,
                    Some("2026-10-29"),
                ),
                "can't end before its first day",
            );
            for m in [0, 1, 20, 45, 90, 24 * 60] {
                refused(hourly(m, None, None), "every 5, 10, 15 or 30 minutes");
            }
            refused(
                hourly(30, Some(("22:00", "07:00")), None),
                "starts before it ends",
            );
            refused(
                hourly(30, Some(("07:00", "07:00")), None),
                "starts before it ends",
            );
            refused(hourly(30, None, Some("soon")), "is not a day");
            refused(once("2026-11-31", "08:30"), "is not a day");
            refused(once("2026-11-05", "8:30"), "is not a time");
        }

        /// **On the wire, and absent on every other job** (#1045): a build
        /// without it reads the line and runs the job on its cron.
        #[test]
        fn it_is_written_only_on_a_timed_job() {
            let t = hourly(30, Some(("07:00", "22:00")), None);
            assert_eq!(
                serde_json::to_value(&t).unwrap(),
                serde_json::json!({"kind": "hourly", "every_min": 30,
                    "between": {"from": "07:00", "to": "22:00"}})
            );
            assert_eq!(
                serde_json::to_value(repeat(weekdays(), &["07:00"], "2026-10-30", None)).unwrap(),
                serde_json::json!({"kind": "repeat",
                    "repeat": {"rule": {"type": "weekly", "every": 1,
                        "days": ["mon", "tue", "wed", "thu", "fri"]}},
                    "times": ["07:00"], "from": "2026-10-30"})
            );
            let store = Schedules::open(&tmp()).unwrap();
            let plain = a_schedule(&store, "0 9 * * *", true, MONDAY_8AM);
            assert_eq!(plain.timing, None);
            assert!(!serde_json::to_string(&plain).unwrap().contains("timing"));
            let timed = a_timed(&store, t.clone(), MONDAY_8AM);
            let back = store.get(&timed.id).unwrap().unwrap();
            assert_eq!(back.timing, Some(t));
            assert_eq!(back.when_said(), "Every 30 minutes, between 7:00 and 22:00");
            assert_eq!(
                plain.when_said(),
                "every day at 9:00",
                "a cron's, as before"
            );
        }

        /// A job its person timed, written as the editor's save will write
        /// it, over a cron the timing replaces.
        fn a_timed(store: &Schedules, timing: Timing, now: u64) -> Schedule {
            let template = a_schedule(&Schedules::open(&tmp()).unwrap(), "0 9 * * *", true, now);
            let act = store
                .entries
                .append(|seq| ScheduleAct::Created {
                    seq,
                    at: now,
                    schedule: Schedule {
                        id: ScheduleId(format!("s{seq}")),
                        timing: Some(timing),
                        ..template
                    },
                })
                .unwrap();
            match act {
                ScheduleAct::Created { schedule, .. } => schedule,
                _ => unreachable!(),
            }
        }

        /// **A timed job is due on its timing, not its cron** (#1045); a
        /// job nobody timed is due on its cron as before.
        #[test]
        fn a_timed_job_is_due_on_its_timing() {
            let store = Schedules::open(&tmp()).unwrap();
            let sun_noon = secs(2026, 9, 13, 12, 0);
            let cron_9 = a_schedule(&store, "0 9 * * *", true, sun_noon);
            let weekday_7 = a_timed(
                &store,
                repeat(weekdays(), &["07:00"], "2026-09-13", None),
                sun_noon,
            );
            let due = |cursor: u64, now: u64| {
                let d = store.due(cursor, now, &utc()).unwrap();
                assert!(d.unreadable.is_empty());
                d.due.into_iter().map(|s| s.id).collect::<Vec<_>>()
            };
            let mon = |h: u32, m: u32| secs(2026, 9, 14, h, m);
            assert_eq!(
                due(mon(6, 59), mon(7, 0)),
                std::slice::from_ref(&weekday_7.id)
            );
            assert_eq!(due(mon(7, 0), mon(8, 0)), Vec::<ScheduleId>::new());
            assert_eq!(due(mon(8, 59), mon(9, 0)), std::slice::from_ref(&cron_9.id));
            assert_eq!(
                due(secs(2026, 9, 13, 12, 0), secs(2026, 9, 13, 23, 0)),
                Vec::<ScheduleId>::new(),
                "not on Sunday"
            );
        }

        /// **When a job next runs, on its person's clock** (#1045): its
        /// timing's, a one-shot's time, or its cron's; a cron this build
        /// can't read says why.
        #[test]
        fn when_a_job_next_runs() {
            let wall = crate::zones::Wall::Person(la());
            let store = Schedules::open(&tmp()).unwrap();
            let fri_8pm = la_at(2026, 10, 30, 20, 0);
            let timed = a_timed(
                &store,
                repeat(weekdays(), &["07:00"], "2026-10-30", None),
                fri_8pm,
            );
            assert_eq!(
                wall.next_timed(timed.timing.as_ref().unwrap(), fri_8pm),
                Some(la_at(2026, 11, 2, 7, 0))
            );
            assert_eq!(
                wall.next_run(&timed, fri_8pm),
                Ok(Some(la_at(2026, 11, 2, 7, 0)))
            );
            let cron = a_schedule(&store, "0 9 * * *", true, fri_8pm);
            assert_eq!(
                wall.next_run(&cron, fri_8pm),
                Ok(Some(la_at(2026, 10, 31, 9, 0)))
            );
            let one_shot = Schedule {
                recurring: false,
                fire_at: Some(fri_8pm + 60),
                ..cron.clone()
            };
            assert_eq!(wall.next_run(&one_shot, fri_8pm), Ok(Some(fri_8pm + 60)));
            let unreadable = Schedule {
                cron: "0 9 * * * *".into(),
                ..cron
            };
            assert!(wall.next_run(&unreadable, fri_8pm).is_err());
        }
    }

    /// **A job its person edits on the Board** (#1045): the Edited act, its
    /// fold, its checks, and the cron the editor shows.
    mod an_edited_job {
        use super::*;
        use crate::task::{MonthlyOn, Repeat, Rule, Weekday};

        fn la() -> chrono_tz::Tz {
            chrono_tz::America::Los_Angeles
        }

        fn yuki() -> HumanId {
            HumanId("yuki".into())
        }

        fn daily(times: &[&str]) -> Timing {
            Timing::Repeat {
                repeat: Repeat {
                    rule: Rule::Daily { every: 1 },
                    until: None,
                },
                times: times.iter().map(|t| t.to_string()).collect(),
                from: "2026-09-14".into(),
            }
        }

        fn kept(timing: Timing) -> Retimed {
            Retimed {
                timing,
                fire_at: None,
                expires_at: None,
            }
        }

        /// **What it does, then when** (#1045): each edit is folded over the
        /// job as it was set up, `get` reads it the same, and a one-time job
        /// it becomes is a one-shot, gone once it has run.
        #[test]
        fn an_edit_changes_what_it_does_and_when() {
            let store = Schedules::open(&tmp()).unwrap();
            let s = a_schedule(&store, "0 9 * * *", true, MONDAY_8AM);
            let after = store
                .edit(
                    &s.id,
                    &yuki(),
                    Some("look at the inbox".into()),
                    None,
                    MONDAY_8AM + 10,
                )
                .unwrap();
            assert_eq!(after.prompt, "look at the inbox");
            assert_eq!(after.edited_at, Some(MONDAY_8AM + 10));
            let live = store.live(MONDAY_8AM + 20).unwrap();
            assert_eq!(live[0].prompt, "look at the inbox");
            assert_eq!(live[0].cron, "0 9 * * *", "the cron stays");
            assert_eq!(live[0].timing, None);
            assert_eq!(
                store.get(&s.id).unwrap().unwrap().prompt,
                "look at the inbox"
            );

            store
                .edit(
                    &s.id,
                    &yuki(),
                    None,
                    Some(kept(daily(&["07:00", "17:00"]))),
                    MONDAY_8AM + 30,
                )
                .unwrap();
            let live = store.live(MONDAY_8AM + 40).unwrap();
            assert_eq!(live[0].timing, Some(daily(&["07:00", "17:00"])));
            assert_eq!(live[0].prompt, "look at the inbox", "what it does stays");
            assert!(live[0].recurring);
            assert_eq!(live[0].when_said(), "Every day at 7:00 and 17:00");

            let once = Timing::Once {
                day: "2026-09-15".into(),
                at: "08:30".into(),
            };
            let at = secs(2026, 9, 15, 8, 30);
            store
                .edit(
                    &s.id,
                    &yuki(),
                    None,
                    Some(Retimed {
                        timing: once.clone(),
                        fire_at: Some(at),
                        expires_at: None,
                    }),
                    MONDAY_8AM + 50,
                )
                .unwrap();
            let got = store.get(&s.id).unwrap().unwrap();
            assert!(!got.recurring, "a one-time job is a one-shot");
            assert_eq!((got.fire_at, got.timing), (Some(at), Some(once)));
            let due = store.due(at - 30, at, &utc()).unwrap().due;
            assert_eq!(due.len(), 1, "due at its time");
            store.fired(&s.id, at).unwrap();
            assert!(store.live(at + 1).unwrap().is_empty(), "gone once it ran");
        }

        /// **What can't be saved isn't** (#1045), and nothing is written.
        #[test]
        fn an_edit_is_refused_with_why() {
            let store = Schedules::open(&tmp()).unwrap();
            let s = a_schedule(&store, "0 9 * * *", true, MONDAY_8AM);
            let lines = || {
                std::fs::read_to_string(store.path())
                    .unwrap()
                    .lines()
                    .count()
            };
            let before = lines();
            let refused = |prompt: Option<&str>, timing: Option<Retimed>, why: &str| {
                let e = store
                    .edit(
                        &s.id,
                        &yuki(),
                        prompt.map(Into::into),
                        timing,
                        MONDAY_8AM + 10,
                    )
                    .expect_err(why)
                    .to_string();
                assert!(e.contains(why), "{e}");
            };
            refused(None, None, "nothing to change");
            refused(Some("  "), None, "can't be empty");
            refused(
                Some(&"x".repeat(PROMPT_MAX + 1)),
                None,
                "at most 2,000 characters",
            );
            refused(None, Some(kept(daily(&[]))), "1 to 6 times a day");
            refused(
                None,
                Some(kept(Timing::Once {
                    day: "2026-09-15".into(),
                    at: "08:30".into(),
                })),
                "no computed time",
            );
            assert_eq!(lines(), before, "nothing written");
            assert!(store
                .edit(
                    &s.id,
                    &yuki(),
                    Some(&"x".repeat(PROMPT_MAX)).cloned(),
                    None,
                    MONDAY_8AM + 10
                )
                .is_ok());
            store.delete_by(&s.id, MONDAY_8AM + 20, &yuki()).unwrap();
            refused(Some("again"), None, "not scheduled any more");
        }

        /// **A slot before the edit isn't fired for** (#1045), as one before
        /// the job was created isn't.
        #[test]
        fn a_slot_before_an_edit_isnt_fired() {
            let store = Schedules::open(&tmp()).unwrap();
            let s = a_schedule(&store, "0 9 * * *", true, MONDAY_8AM);
            let nine = secs(2026, 9, 14, 9, 0);
            assert_eq!(
                store.due(nine - 30, nine + 30, &utc()).unwrap().due.len(),
                1
            );
            store
                .edit(&s.id, &yuki(), Some("later".into()), None, nine + 10)
                .unwrap();
            assert!(
                store
                    .due(nine - 30, nine + 30, &utc())
                    .unwrap()
                    .due
                    .is_empty(),
                "edited after 9:00's slot"
            );
        }

        /// **On the wire** (#1045): only what changed, and who.
        #[test]
        fn an_edit_is_written_as_what_changed() {
            let store = Schedules::open(&tmp()).unwrap();
            let s = a_schedule(&store, "0 9 * * *", true, MONDAY_8AM);
            store
                .edit(&s.id, &yuki(), Some("later".into()), None, MONDAY_8AM + 10)
                .unwrap();
            let text = std::fs::read_to_string(store.path()).unwrap();
            let last: serde_json::Value =
                serde_json::from_str(text.lines().last().unwrap()).unwrap();
            assert_eq!(
                last,
                serde_json::json!({"act": "edited", "seq": last["seq"], "at": MONDAY_8AM + 10,
                    "id": s.id.0, "by": "yuki", "prompt": "later"})
            );
        }

        /// **A cron is shown in the editor when it means the same slots**
        /// (#1045), and isn't when it doesn't.
        #[test]
        fn a_cron_is_shown_when_the_editor_can() {
            use Weekday::*;
            let from = "2026-09-14";
            let weekly = |days: Vec<Weekday>, times: &[&str]| Timing::Repeat {
                repeat: Repeat {
                    rule: Rule::Weekly { every: 1, days },
                    until: None,
                },
                times: times.iter().map(|t| t.to_string()).collect(),
                from: from.into(),
            };
            let hourly = |every_min: u16, between: Option<(&str, &str)>| Timing::Hourly {
                every_min,
                between: between.map(|(f, t)| Between {
                    from: f.into(),
                    to: t.into(),
                }),
                until: None,
            };
            let shown = [
                (
                    "0 7 * * 1-5",
                    weekly(vec![Mon, Tue, Wed, Thu, Fri], &["07:00"]),
                ),
                ("0 9 * * sat,SUN", weekly(vec![Sat, Sun], &["09:00"])),
                ("0 9 * * 0", weekly(vec![Sun], &["09:00"])),
                ("0 9 * * 5-7", weekly(vec![Fri, Sat, Sun], &["09:00"])),
                ("0 17,8,12 * * *", daily(&["08:00", "12:00", "17:00"])),
                ("@daily", daily(&["00:00"])),
                (
                    "0 9 1,15 * *",
                    Timing::Repeat {
                        repeat: Repeat {
                            rule: Rule::Monthly {
                                every: 1,
                                on: MonthlyOn::Each(vec![1, 15]),
                            },
                            until: None,
                        },
                        times: vec!["09:00".into()],
                        from: from.into(),
                    },
                ),
                (
                    "0 9 28 * *",
                    Timing::Repeat {
                        repeat: Repeat {
                            rule: Rule::Monthly {
                                every: 1,
                                on: MonthlyOn::Each(vec![28]),
                            },
                            until: None,
                        },
                        times: vec!["09:00".into()],
                        from: from.into(),
                    },
                ),
                ("*/5 * * * *", hourly(5, None)),
                ("*/30 7-21 * * *", hourly(30, Some(("07:00", "21:30")))),
                ("0 * * * *", hourly(60, None)),
                ("@hourly", hourly(60, None)),
                ("0 */5 * * *", hourly(300, None)),
                ("0 9-17 * * *", hourly(60, Some(("09:00", "17:00")))),
            ];
            let start = secs(2026, 9, 14, 8, 0);
            for (cron, timing) in shown {
                assert_eq!(timing_of_cron(cron, from), Some(timing.clone()), "{cron}");
                // **The same slots**: forty in a row, on Yuki's clock.
                let parsed = parse(cron).unwrap();
                let (mut a, mut b) = (start, start);
                for n in 0..40 {
                    a = next_match(&parsed, a, &la()).unwrap();
                    b = timing.next_after(b, &la()).unwrap();
                    assert_eq!(a, b, "{cron}, slot {n}");
                }
            }
            for cron in [
                "0 9-17 * * 1-5",
                "0 9 1 * 1",
                "0 9 */2 * *",
                "*/7 * * * *",
                "0 9 * 1 *",
                "15 */2 * * *",
                "* * * * *",
                "0 1,2,3,4,5,6,7 * * *",
                "*/30 */2 * * *",
                "0 9 * * 1/2",
                "@yearly",
                // **Days 29 to 31 aren't in every month** (j2's N1 on
                // #1351): cron skips a month without one, where the editor's
                // day falls on the month's last.
                "0 9 31 * *",
                "0 9 1,30 * *",
                "0 9 29 * *",
            ] {
                assert_eq!(timing_of_cron(cron, from), None, "{cron}");
            }
        }

        /// **What the editor opens a job with, on its person's clock**
        /// (#1045), and what a saved timing decides of it.
        #[test]
        fn the_editor_opens_a_job_with_its_timing_and_a_save_decides_the_rest() {
            let wall = crate::zones::Wall::Person(la());
            let store = Schedules::open(&tmp()).unwrap();
            let fri_8pm = la()
                .with_ymd_and_hms(2026, 10, 30, 20, 0, 0)
                .unwrap()
                .timestamp() as u64;
            let cron = a_schedule(&store, "0 7 * * 1-5", true, fri_8pm);
            let cron_job = cron.clone();
            assert_eq!(
                wall.editor_timing(&cron),
                timing_of_cron("0 7 * * 1-5", "2026-10-30"),
                "counted from the day it was set, on Yuki's clock"
            );
            let odd = Schedule {
                cron: "0 9-17 * * 1-5".into(),
                ..cron.clone()
            };
            assert_eq!(wall.editor_timing(&odd), None);
            let one_shot = Schedule {
                recurring: false,
                fire_at: Some(fri_8pm + 3600),
                ..cron.clone()
            };
            assert_eq!(
                wall.editor_timing(&one_shot),
                Some(Timing::Once {
                    day: "2026-10-30".into(),
                    at: "21:00".into()
                })
            );
            // **An end an agent set is the timing's last day** (j2's M1 on
            // #1351): the day it falls in, or the day before when it falls
            // at the start of one, so a save keeps it.
            let la_at = |d: u32, h: u32| {
                la().with_ymd_and_hms(2026, 12, d, h, 0, 0)
                    .unwrap()
                    .timestamp() as u64
            };
            let ending = |cron: &str, end: u64| {
                let s = Schedule {
                    cron: cron.into(),
                    expires_at: Some(end),
                    ..cron_job.clone()
                };
                wall.editor_timing(&s)
            };
            let until_of = |t: Option<Timing>| match t {
                Some(Timing::Repeat { repeat, .. }) => repeat.until,
                Some(Timing::Hourly { until, .. }) => until,
                _ => None,
            };
            assert_eq!(
                until_of(ending("0 7 * * 1-5", la_at(18, 15))),
                Some("2026-12-18".into())
            );
            assert_eq!(
                until_of(ending("0 7 * * 1-5", la_at(19, 0))),
                Some("2026-12-18".into())
            );
            assert_eq!(
                until_of(ending("*/30 7-21 * * *", la_at(19, 0))),
                Some("2026-12-18".into())
            );
            assert_eq!(
                ending("0 9-17 * * 1-5", la_at(19, 0)),
                None,
                "still can't show"
            );
            let timed = Schedule {
                timing: Some(daily(&["06:00"])),
                ..cron
            };
            assert_eq!(wall.editor_timing(&timed), Some(daily(&["06:00"])));

            // A one-time job runs at its time; one in the past isn't saved.
            let once = |day: &str, at: &str| Timing::Once {
                day: day.into(),
                at: at.into(),
            };
            let r = wall.retimed(once("2026-11-05", "08:30"), fri_8pm).unwrap();
            assert_eq!(
                r.fire_at,
                Some(
                    la().with_ymd_and_hms(2026, 11, 5, 8, 30, 0)
                        .unwrap()
                        .timestamp() as u64
                )
            );
            assert_eq!(
                wall.retimed(once("2026-10-30", "08:30"), fri_8pm),
                Err("that time has passed".into())
            );
            // One that ends stops at the start of the day after its last.
            let until = Timing::Repeat {
                repeat: Repeat {
                    rule: Rule::Daily { every: 1 },
                    until: Some("2026-12-18".into()),
                },
                times: vec!["09:00".into()],
                from: "2026-10-30".into(),
            };
            let r = wall.retimed(until, fri_8pm).unwrap();
            assert_eq!(r.fire_at, None);
            assert_eq!(
                r.expires_at,
                Some(
                    la().with_ymd_and_hms(2026, 12, 19, 0, 0, 0)
                        .unwrap()
                        .timestamp() as u64
                )
            );
            let over = Timing::Hourly {
                every_min: 30,
                between: None,
                until: Some("2026-10-29".into()),
            };
            assert_eq!(
                wall.retimed(over, fri_8pm),
                Err("it would never run: its last day has passed".into())
            );
            assert!(wall.retimed(daily(&[]), fri_8pm).is_err());
        }
    }
}

/// **Quiet jobs in the store** (#1933, step 1 of
/// `docs/designs/2026-11-23-quiet-jobs.md`).
#[cfg(test)]
mod quiet_jobs {
    use super::*;

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn quiet(store: &Schedules, news: &str) -> Result<Schedule> {
        store.create_quiet(
            ConvId("c".into()),
            "*/15 * * * *".into(),
            "check UA 123".into(),
            true,
            yuki(),
            None,
            None,
            false,
            None,
            None,
            None,
            news,
            100,
        )
    }

    fn ana(subject: &[&str]) -> MailWake {
        MailWake {
            from: vec!["ana@example.org".into()],
            subject: subject.iter().map(|w| w.to_string()).collect(),
            ..MailWake::default()
        }
    }

    /// **A job woken by mail has no clock, and a mail wakes it once**
    /// (#1933, step 4): made with no cron or time and never due, by this
    /// build's clock or by the fold an older one reads; the mails that woke
    /// it are kept, each once, the newest [`MAIL_SEEN_KEPT`]; it's said as
    /// woken by mail; and one with no address, or too many, isn't made.
    #[test]
    fn a_job_woken_by_mail_has_no_clock_and_keeps_what_woke_it() {
        let store = Schedules::open(&crate::test_support::scratch("quiet-on-mail")).unwrap();
        let made = store
            .create_on_mail(
                ConvId("d:j2@x|yuki@x".into()),
                "tell me when Ana emails".into(),
                yuki(),
                None,
                None,
                "a mail from Ana",
                ana(&["Thursday"]),
                100,
            )
            .unwrap();
        assert!(made.quiet && !made.recurring && made.fire_at.is_none() && made.cron.is_empty());
        assert_eq!(
            made.when_said(),
            "when mail from ana@example.org about \"Thursday\" arrives"
        );
        let due = store.due(0, 100 + 400 * 86_400, &chrono::Utc).unwrap();
        assert!(
            due.due.is_empty() && due.unreadable.is_empty(),
            "the clock fired or folded it"
        );
        assert_eq!((made.mail_baseline, made.mail_woke_at), (None, None));
        store
            .looked(&made.id, 200, &["<m1@x>".into(), "<m2@x>".into()], false)
            .unwrap();
        store
            .looked(&made.id, 300, &["<m2@x>".into(), "<m3@x>".into()], true)
            .unwrap();
        let live = store.live(400).unwrap();
        assert_eq!(live[0].mail_seen, ["<m1@x>", "<m2@x>", "<m3@x>"]);
        assert_eq!(
            (live[0].mail_baseline, live[0].mail_woke_at),
            (Some(200), Some(300)),
            "the first look's baseline, and the run's wake"
        );
        let many: Vec<String> = (0..MAIL_SEEN_KEPT + 5)
            .map(|n| format!("<n{n}@x>"))
            .collect();
        store.looked(&made.id, 500, &many, true).unwrap();
        let got = store.get(&made.id).unwrap().unwrap();
        assert_eq!(got.mail_seen.len(), MAIL_SEEN_KEPT);
        assert_eq!(got.mail_seen.last(), many.last(), "the newest kept");
        for from in [
            vec![],
            (0..=MAIL_FROM_MAX).map(|n| format!("a{n}@x")).collect(),
        ] {
            let wake = MailWake {
                from,
                ..MailWake::default()
            };
            assert!(store
                .create_on_mail(
                    ConvId("c".into()),
                    "p".into(),
                    yuki(),
                    None,
                    None,
                    "n",
                    wake,
                    100
                )
                .is_err());
        }
    }

    /// **Which mail is one** (#1933, step 4): its address, whatever the case
    /// and with a name around it, and every subject word.
    #[test]
    fn a_mail_wake_matches_its_sender_and_every_subject_word() {
        let w = ana(&["thursday", "Lunch"]);
        assert!(w.matches("Ana Ruiz <Ana@Example.org>", "Re: lunch on Thursday?"));
        assert!(
            !w.matches("Ana Ruiz <ana@example.org>", "Thursday"),
            "a word missing"
        );
        assert!(!w.matches("bob@example.org", "lunch thursday"));
        assert!(!w.matches("ana@example.org.evil.test", "lunch thursday"));
        assert!(ana(&[]).matches("ana@example.org", "anything"));
    }

    /// **A quiet job round-trips, with what its runs keep**: marked in its
    /// `Created` act; its note, what it told and since when it's been failing
    /// folded in, each capped; working again clears the failing; ending it
    /// takes it out of the live jobs, and `get` still has it, ended.
    #[test]
    fn a_quiet_job_round_trips_with_what_its_runs_keep() {
        let store = Schedules::open(&crate::test_support::scratch("quiet-round-trip")).unwrap();
        let made = quiet(&store, "  the time, gate or status changes  ").unwrap();
        assert!(made.quiet);
        assert_eq!(
            made.news.as_deref(),
            Some("the time, gate or status changes")
        );
        let live = || {
            store
                .live(200)
                .unwrap()
                .into_iter()
                .find(|s| s.id == made.id)
        };
        let s = live().expect("live");
        assert!(s.quiet && s.last_note.is_none() && s.failing_since.is_none());

        store
            .noted(&made.id, 110, &"n".repeat(NOTE_MAX + 50))
            .unwrap();
        store.noted(&made.id, 120, "on time, gate B9").unwrap();
        store
            .told(&made.id, 130, "UA 123 now leaves at 3:10 pm")
            .unwrap();
        store.failing(&made.id, 140, true).unwrap();
        store.failing(&made.id, 150, true).unwrap();
        let s = live().expect("live");
        assert_eq!(
            s.last_note,
            Some(JobNote {
                at: 120,
                text: "on time, gate B9".into()
            })
        );
        assert_eq!(s.last_told.as_ref().map(|t| t.at), Some(130));
        assert_eq!(s.failing_since, Some(140), "since the first failure");
        assert_eq!(s.failing_said, Some(150), "said last at the reminder");
        store.failing(&made.id, 160, false).unwrap();
        let s = live().expect("live");
        assert_eq!(
            (s.failing_since, s.failing_said),
            (None, None),
            "works again"
        );

        store
            .ended(&made.id, 170, "UA 123 landed at 5:32 pm.")
            .unwrap();
        assert!(live().is_none(), "an ended job isn't live");
        let got = store.get(&made.id).unwrap().expect("get has it");
        assert_eq!(
            got.ended.map(|e| e.text),
            Some("UA 123 landed at 5:32 pm.".into())
        );
        assert_eq!(got.last_note.map(|n| n.at), Some(120));

        // A note is capped; another job's acts aren't this one's.
        let other = quiet(&store, "anything").unwrap();
        store
            .noted(&other.id, 180, &"x".repeat(NOTE_MAX + 50))
            .unwrap();
        let o = store
            .live(200)
            .unwrap()
            .into_iter()
            .find(|s| s.id == other.id)
            .unwrap();
        assert_eq!(o.last_note.unwrap().text.chars().count(), NOTE_MAX);
        assert_eq!(
            store
                .get(&made.id)
                .unwrap()
                .unwrap()
                .last_note
                .map(|n| n.at),
            Some(120)
        );
    }

    /// **A quiet job needs its news**: one with none isn't made.
    #[test]
    fn a_quiet_job_with_no_news_isnt_made() {
        let store = Schedules::open(&crate::test_support::scratch("quiet-no-news")).unwrap();
        assert!(quiet(&store, "   ").is_err());
        assert!(store.live(200).unwrap().is_empty());
    }

    /// **A record from before quiet jobs reads as ordinary**: no `quiet`, no
    /// news, nothing kept. And an ordinary job writes none of the new fields,
    /// so an older build reads it as it did.
    #[test]
    fn an_older_record_reads_as_ordinary() {
        let line = r#"{"act":"created","seq":1,"at":5,"schedule":{"id":"s1","conv":"c","cron":"0 9 * * *","prompt":"p","recurring":true,"created_at":5,"created_by":"yuki","expires_at":null,"fire_at":null,"last_fired":null}}"#;
        let act: ScheduleAct = serde_json::from_str(line).unwrap();
        let ScheduleAct::Created { schedule, .. } = act else {
            panic!("not a Created");
        };
        assert!(!schedule.quiet);
        assert_eq!(schedule.news, None);
        assert!(schedule.last_note.is_none() && schedule.ended.is_none());

        let store = Schedules::open(&crate::test_support::scratch("quiet-older")).unwrap();
        store
            .create(
                ConvId("c".into()),
                "0 9 * * *".into(),
                "p".into(),
                true,
                yuki(),
                None,
                None,
                false,
                5,
            )
            .unwrap();
        let written = std::fs::read_to_string(store.path()).unwrap();
        for field in [
            "quiet",
            "news",
            "last_note",
            "last_told",
            "failing_since",
            "failing_said",
            "ended",
        ] {
            assert!(
                !written.contains(&format!("\"{field}\"")),
                "{field}: {written}"
            );
        }
    }

    /// **The shortest gap a quiet job's floor is checked against**: every 5
    /// minutes is 300 s; every 10, 600; once a day, a day; and two runs 5
    /// minutes apart once a day, 300.
    #[test]
    fn the_shortest_gap_between_runs() {
        let gap = |cron: &str| shortest_gap(&parse(cron).unwrap(), 1_790_000_000, &chrono::Utc);
        assert_eq!(gap("*/5 * * * *"), Some(300));
        assert_eq!(gap("*/10 * * * *"), Some(600));
        assert_eq!(gap("0 9 * * *"), Some(86_400));
        assert_eq!(gap("0,5 9 * * *"), Some(300));
    }
}

/// **Any mail, and its hours** (#1932 step 1, #2019).
#[cfg(test)]
mod any_mail {
    use super::*;

    fn any(hours: Option<Hours>) -> MailWake {
        MailWake {
            any: true,
            hours,
            ..MailWake::default()
        }
    }

    /// **The window is read, and held, as the person's own clock**: `08:00-20:00`
    /// in either dash, `from` before `to`, the end not in it.
    #[test]
    fn hours_are_read_and_held() {
        assert_eq!(Hours::parse("08:00-20:00"), Some(Hours::MAIL));
        assert_eq!(
            Hours::parse("8:30\u{2013}20:15"),
            Some(Hours {
                from: 510,
                to: 1215
            })
        );
        for bad in [
            "",
            "8-20",
            "20:00-08:00",
            "08:00-08:00",
            "24:00-25:00",
            "08:60-09:00",
            "a-b",
        ] {
            assert_eq!(Hours::parse(bad), None, "{bad}");
        }
        let h = Hours::MAIL;
        assert!(!h.contains(7 * 60 + 59));
        assert!(h.contains(8 * 60) && h.contains(19 * 60 + 59));
        assert!(!h.contains(20 * 60));
        assert_eq!(h.said(), "08:00-20:00");
    }

    /// **An any-mail wake matches every sender**, and a subject word still
    /// narrows it; a named one doesn't match everyone.
    #[test]
    fn an_any_mail_wake_matches_any_sender() {
        let w = any(Some(Hours::MAIL));
        assert!(w.matches("Ana <ana@example.org>", "Dinner Friday?"));
        assert!(w.matches("someone@else.example", ""));
        let named = MailWake {
            from: vec!["ana@example.org".into()],
            ..MailWake::default()
        };
        assert!(!named.matches("someone@else.example", ""));
        assert_eq!(w.said(), "when new mail comes, 8:00 to 20:00");
        assert_eq!(any(None).said(), "when new mail comes");
    }

    /// **An any-mail job needs no sender and can't name one; hours are for it
    /// alone**; and it round-trips through the store, with an older line (no
    /// `any`, no `hours`) reading as before.
    #[test]
    fn an_any_mail_job_is_made_without_senders_and_kept() {
        let root = crate::test_support::scratch("schedule-any-mail");
        let store = Schedules::open(&root).unwrap();
        let make = |w: MailWake| {
            store.create_on_mail(
                ConvId("c".into()),
                "look".into(),
                HumanId("yuki".into()),
                None,
                None,
                "a mail that asks something",
                w,
                1_000,
            )
        };
        let s = make(any(Some(Hours::MAIL))).unwrap();
        assert!(s.quiet && s.timing.is_none() && !s.recurring);
        let kept = store.live(1_001).unwrap();
        let w = kept[0].on_mail.clone().unwrap();
        assert!(w.any && w.from.is_empty());
        assert_eq!(w.hours, Some(Hours::MAIL));
        // Not both, and not hours on a named one.
        assert!(make(MailWake {
            any: true,
            from: vec!["ana@example.org".into()],
            ..MailWake::default()
        })
        .is_err());
        assert!(make(MailWake {
            from: vec!["ana@example.org".into()],
            hours: Some(Hours::MAIL),
            ..MailWake::default()
        })
        .is_err());
        assert!(make(any(None)).is_ok());
        // A line from before: no `any`, no `hours`.
        let old: MailWake = serde_json::from_str(r#"{"from":["ana@example.org"]}"#).unwrap();
        assert!(!old.any && old.hours.is_none() && old.subject.is_empty());
    }
}
