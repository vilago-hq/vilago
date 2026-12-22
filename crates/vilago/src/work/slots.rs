//! **Turn slots, counted** (#2256 PR 1 and PR 2; D2 and D3 of
//! `docs/designs/2026-12-20-several-work-turns.md`).
//!
//! A turn slot is one running work turn: a row's, or a next step's
//! (`|next`). [`Slots`] records every one the dispatcher starts
//! (`work::dispatch`), and [`admit_held`] says whether a queued one starts
//! now, and if not, why: its holds and `after` first, then [`admit`]'s
//! rules.
//!
//! **At `"slots"`, the default since PR 5**: each agent runs up to
//! [`AT_ONCE`] turns across its chats, several in one chat too, within the
//! install's cap and each login's, and fewer during the taper (D7). **At
//! `"per-chat"`, the rollback**: one turn at a time per (agent, chat), with
//! no cross-chat cap, no install cap and no login cap, as the lanes were.
//! [`Slots::take`] asks [`admit`] again as it records, and **the two must
//! agree**: a broken rule fails a test ([`broke`]), and is a line in the log
//! in production.
//!
//! **What isn't counted:** a turn a test runs by calling `work_turn`
//! itself.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use vilago_core::{ConvId, InstanceKey, TaskId};

use crate::config::{WorkMode, WorkSection};

/// **Each agent's cap** (Q1): 3, across its chats. **Nobody sets it** (the
/// owner, 20 Dec 22:57 PT): it's the same for every agent, and `[work]` has
/// no `at_once` or `agents`.
pub(crate) const AT_ONCE: u8 = 3;
/// **The login cap when nobody set one** (the owner, 20 Dec: 6, not 4).
pub(crate) const LOGIN_AT_ONCE: u32 = 6;
/// **The install cap's bounds** when it comes from memory (D2).
const INSTALL_FLOOR: u32 = 2;
const INSTALL_CEILING: u32 = 8;
/// **What one work turn is budgeted** (D2): a CLI measured at about 0.2 GB,
/// and room for what its tools start. In MB.
const PER_TURN_MB: u64 = 512;
/// **During the taper** (D7): each agent's cap counts as this, and the
/// install's as [`TAPER_INSTALL`].
const TAPER_AGENT: u8 = 1;
const TAPER_INSTALL: u32 = 2;
/// **The taper when `[work]` names none** (D7): 02:00 to 03:45, the run-up
/// to the nightly update and its window, in minutes after midnight in the
/// time of the person who runs the install ([`minute_now`]).
pub(crate) const TAPER: (u16, u16) = (120, 225);

/// **The install cap from memory** (D2): a third of the machine's memory,
/// at [`PER_TURN_MB`] a turn, between 2 and 8. `mem_total_kb` is
/// `/proc/meminfo`'s `MemTotal`.
pub(crate) fn install_default(mem_total_kb: u64) -> u32 {
    let turns = mem_total_kb / 1024 / 3 / PER_TURN_MB;
    u32::try_from(turns)
        .unwrap_or(u32::MAX)
        .clamp(INSTALL_FLOOR, INSTALL_CEILING)
}

/// `MemTotal`, in kB, from `/proc/meminfo`'s text.
fn mem_total_kb(meminfo: &str) -> Option<u64> {
    meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))
        .and_then(|v| v.split_whitespace().next())
        .and_then(|n| n.parse().ok())
}

/// **The `[work]` settings, with every default filled in** (D2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    pub(crate) mode: WorkMode,
    pub(crate) install_at_once: u32,
    pub(crate) login_at_once: u32,
    /// From and to, in minutes after the install's local midnight.
    pub(crate) taper: Option<(u16, u16)>,
}

impl Settings {
    /// From `[work]`, or none, with the install cap from `mem_total_kb`.
    pub(crate) fn from_section(work: Option<&WorkSection>, mem_total_kb: u64) -> Self {
        let w = work.cloned().unwrap_or_default();
        Settings {
            mode: w.mode,
            install_at_once: w
                .install_at_once
                .unwrap_or_else(|| install_default(mem_total_kb)),
            login_at_once: w.login_at_once.unwrap_or(LOGIN_AT_ONCE),
            // `Config::validate` refused a taper it can't read.
            taper: match w.taper.as_deref() {
                None => Some(TAPER),
                Some(crate::config::NO_TAPER) => None,
                Some(t) => crate::config::taper_minutes(t).ok(),
            },
        }
    }

    /// **The install's settings now** (#2256 PR 5): `"slots"` with every
    /// default when `[work]` says nothing. **A home with no `config.toml`
    /// that loads reads `"per-chat"`**, the lanes' rules, as it did before:
    /// every install has one (setup writes it, and boot refuses one that
    /// doesn't load), so that's a test's home, and the lane tests keep their
    /// one row per chat. A test at `"slots"` writes a config that loads.
    pub(crate) fn read(home: &Path) -> Self {
        let cfg = crate::providers::load_config(home).ok();
        let kb = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|m| mem_total_kb(&m))
            .unwrap_or(0);
        match cfg {
            Some(c) => Self::from_section(c.work.as_ref(), kb),
            None => Settings {
                mode: WorkMode::PerChat,
                ..Self::from_section(None, kb)
            },
        }
    }

    /// Whether `minute` (after local midnight) is in the taper.
    fn tapered(&self, minute: u16) -> bool {
        match self.taper {
            Some((from, to)) if from <= to => (from..to).contains(&minute),
            // Across midnight, as "23:30-00:30" is.
            Some((from, to)) => minute >= from || minute < to,
            None => false,
        }
    }
}

/// **One running work turn**, as [`Slots`] keeps it: a row's, or a next
/// step's, whose `row` is `dispatcher::step_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Running {
    pub(crate) row: TaskId,
    pub(crate) agent: InstanceKey,
    /// Its room: the row's origin, or the next step's room.
    pub(crate) room: ConvId,
    /// The row's pointer as the same-work rule compares it
    /// (`Pointer::work`), if it has one: none for a next step.
    pub(crate) pointer: Option<String>,
    /// The provider entry it runs on, `"<whose>/<name>"`, if known.
    pub(crate) login: Option<String>,
}

/// **Why a row would wait** (D3), the first rule that holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Wait {
    /// An update waits to be installed (`updating`): nothing new starts.
    Update,
    /// Its agent is going, or gone: the row isn't worked at all.
    Gone,
    /// Its agent is paused (`paused`).
    Paused,
    /// Its provider entry is held until its reset (`holds.rs`).
    Held,
    /// A row it comes after is still live (`after`).
    After,
    /// This agent is running this row already.
    Row,
    /// This agent is running this row's pointer, on that row.
    SameWork(TaskId),
    /// `"per-chat"`: this agent is running that row in this chat.
    Chat(TaskId),
    /// The install runs this many work turns, its cap.
    Install(usize),
    /// The agent runs this many, its cap.
    Agent(usize),
    /// Its provider entry runs this many, its cap.
    Login(usize),
    /// A cap only the taper lowered binds (D7).
    Taper,
    /// Its provider entry is near a plan limit (D9), and runs this many
    /// turns already: one at a time until the limit's reset.
    Near(usize),
}

/// **Start it, or wait, and why** (D3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Admit {
    Start,
    Wait(Wait),
}

/// **What holds a queued turn before anything is counted** (D3, steps 1
/// and 2), as the dispatcher read it for the turn's agent and row. A next
/// step has no row, so no provider hold and no `after` of its own: its turn
/// meets a held entry as before.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Holds {
    pub(crate) update: bool,
    pub(crate) gone: bool,
    pub(crate) paused: bool,
    pub(crate) held: bool,
    pub(crate) after: bool,
    /// **Its provider entry is near a plan limit** (D9, `holds::near_until`):
    /// `login_at_once` counts as 1 for it, in both modes.
    pub(crate) near: bool,
}

/// **Whether a queued turn starts now** (D3): the first of its [`Holds`],
/// in the design's order, and then [`admit`]'s rules.
pub(crate) fn admit_held(
    s: &Settings,
    running: &[Running],
    row: &Running,
    holds: &Holds,
    minute: u16,
) -> Admit {
    let first = [
        (holds.update, Wait::Update),
        (holds.gone, Wait::Gone),
        (holds.paused, Wait::Paused),
        (holds.held, Wait::Held),
        (holds.after, Wait::After),
    ]
    .into_iter()
    .find_map(|(on, w)| on.then_some(w));
    match first {
        Some(w) => Admit::Wait(w),
        None => match admit(s, running, row, minute) {
            // **Near a plan limit, one at a time on the entry** (D9): the
            // caps' own reasons come first; this is only for a turn they let
            // through. Running turns aren't stopped.
            Admit::Start if holds.near => match near_count(running, row) {
                0 => Admit::Start,
                on => Admit::Wait(Wait::Near(on)),
            },
            v => v,
        },
    }
}

/// **How many turns run on `row`'s provider entry now** (D9), counted for
/// the back-off: none when its entry isn't known, as `login_at_once` counts.
fn near_count(running: &[Running], row: &Running) -> usize {
    row.login.as_ref().map_or(0, |l| {
        running
            .iter()
            .filter(|r| r.login.as_ref() == Some(l))
            .count()
    })
}

/// **Whether `row` would start now** beside `running` (D3), at `minute`
/// after the install's local midnight, by the rules that count: the same
/// row, the same pointer, then the caps. [`admit_held`] asks its holds
/// first.
///
/// **A row of another agent's isn't this agent's to refuse**: a moved row
/// can reach its new holder's lane before its old turn exits, and that is
/// `assignments`' to keep apart (#2253), not this.
pub(crate) fn admit(s: &Settings, running: &[Running], row: &Running, minute: u16) -> Admit {
    let mine = || running.iter().filter(|r| r.agent == row.agent);
    if mine().any(|r| r.row == row.row) {
        return Admit::Wait(Wait::Row);
    }
    if let Some(p) = &row.pointer {
        if let Some(r) = mine().find(|r| r.pointer.as_ref() == Some(p)) {
            return Admit::Wait(Wait::SameWork(r.row.clone()));
        }
    }
    match s.mode {
        WorkMode::PerChat => match mine().find(|r| r.room == row.room) {
            Some(r) => Admit::Wait(Wait::Chat(r.row.clone())),
            None => Admit::Start,
        },
        WorkMode::Slots => {
            let tapered = s.tapered(minute);
            let install = running.len();
            let agent = mine().count();
            let login = row.login.as_ref().map_or(0, |l| {
                running
                    .iter()
                    .filter(|r| r.login.as_ref() == Some(l))
                    .count()
            });
            let agent_cap = usize::from(AT_ONCE);
            let install_cap = s.install_at_once as usize;
            if install >= install_cap {
                return Admit::Wait(Wait::Install(install));
            }
            if agent >= agent_cap {
                return Admit::Wait(Wait::Agent(agent));
            }
            if row.login.is_some() && login >= s.login_at_once as usize {
                return Admit::Wait(Wait::Login(login));
            }
            if tapered
                && (install >= (TAPER_INSTALL as usize).min(install_cap)
                    || agent >= usize::from(TAPER_AGENT).min(agent_cap))
            {
                return Admit::Wait(Wait::Taper);
            }
            Admit::Start
        }
    }
}

/// **A turn's id as a log line shows it**: a next step's (`|next <room>`)
/// as "a next step", since a one-to-one's room id is made of two addresses
/// (#905). A row's as it is.
pub(crate) fn shown(id: &TaskId) -> &str {
    if id.0.starts_with("|next ") {
        "a next step"
    } else {
        &id.0
    }
}

/// **The line for a turn the dispatcher started that `admit` refused**
/// ([`Slots::take`]), with no room in it ([`shown`]).
fn started_but(row: &Running, verdict: &Admit) -> String {
    let verdict = match verdict {
        Admit::Wait(Wait::Chat(on)) => Admit::Wait(Wait::Chat(TaskId(shown(on).into()))),
        Admit::Wait(Wait::SameWork(on)) => Admit::Wait(Wait::SameWork(TaskId(shown(on).into()))),
        v => v.clone(),
    };
    format!(
        "vilago: the dispatcher started {} for {} but the slots say {verdict:?} (#2256)",
        shown(&row.row),
        row.agent
    )
}

/// **Every work turn running in this install** (D3), by slot.
#[derive(Default)]
pub(crate) struct Slots {
    running: Mutex<BTreeMap<u64, Running>>,
    next: Mutex<u64>,
    /// The broken rules said in the log, each once ([`broke`]).
    #[cfg_attr(test, allow(dead_code))]
    said: Mutex<std::collections::BTreeSet<&'static str>>,
    /// **The broken rules a test must fail on** ([`broke`]).
    #[cfg(test)]
    broken: Mutex<Vec<String>>,
    /// Who runs the install ([`note_operator`]), whose time the taper is in.
    #[cfg_attr(test, allow(dead_code))]
    operator: Mutex<Option<vilago_core::HumanId>>,
    /// A test's hour ([`set_minute`]).
    #[cfg(test)]
    minute: Mutex<Option<u16>>,
}

/// **A rule a turn must never break, broken** (#2256): two turns on one
/// CLI session (#239, D4), or a slot the rules refuse. `rule` names it, for
/// the log's once.
///
/// **In production** it's one line on stderr, once per rule, since the
/// turn can't be undone.
///
/// **In a test it fails the test, on the test's own path** (j2's review of
/// #2271). It panics where it happens, which fails a test that called it.
/// A turn runs in a spawned task, inside `recording_a_panic`, which catches
/// that panic. So it's also kept for the install, and
/// [`no_rule_was_broken`] says it: the test's waits for its work
/// (`work::until_no_work_is_owed`, `next_steps::until_settled`) and the
/// hermetic install's end call it.
pub(crate) fn broke(home: &Path, rule: &'static str, said: String) {
    #[cfg(test)]
    {
        let _ = rule;
        slots(home)
            .broken
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(said.clone());
        panic!("{said}");
    }
    #[cfg(not(test))]
    {
        let first = slots(home)
            .said
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(rule);
        if first {
            eprintln!("{said}");
        }
    }
}

/// **A test install whose end fails its test if a turn broke a rule**
/// ([`no_rule_was_broken`]), unless the test is failing already.
#[cfg(test)]
pub(crate) struct RulesKept(pub(crate) std::path::PathBuf);

#[cfg(test)]
impl Drop for RulesKept {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            no_rule_was_broken(&self.0);
        }
    }
}

/// **Fail the test if a turn of `home` broke a rule** ([`broke`]), with
/// what each said.
#[cfg(test)]
pub(crate) fn no_rule_was_broken(home: &Path) {
    let broken = slots(home)
        .broken
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    assert!(
        broken.is_empty(),
        "a turn broke a rule:\n{}",
        broken.join("\n")
    );
}

/// **A slot taken**, given back when dropped, however its turn ends: RAII
/// for `LaneRun`'s reason.
pub(crate) struct SlotHeld {
    home: std::path::PathBuf,
    id: u64,
}

impl Drop for SlotHeld {
    fn drop(&mut self) {
        slots(&self.home)
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

/// `home`'s [`Slots`].
fn slots(home: &Path) -> &'static Slots {
    &super::state(home).slots
}

/// **What runs in `home` now**, in the order the slots were taken.
pub(crate) fn running(home: &Path) -> Vec<Running> {
    slots(home)
        .running
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect()
}

impl Slots {
    /// **`row` starts: record it**, asking [`admit`] again under the slots'
    /// lock. The dispatcher has just let it through by the same rules, so
    /// `admit` must say [`Admit::Start`]; when it doesn't, that's a broken
    /// rule ([`broke`]). The row is recorded either way, since it runs
    /// either way.
    pub(crate) fn take(home: &Path, s: &Settings, row: Running, minute: u16) -> SlotHeld {
        let me = slots(home);
        let mut running = me.running.lock().unwrap_or_else(|e| e.into_inner());
        let now: Vec<Running> = running.values().cloned().collect();
        let verdict = admit(s, &now, &row, minute);
        if verdict != Admit::Start {
            let said = started_but(&row, &verdict);
            drop(running);
            broke(home, "slots", said);
            running = me.running.lock().unwrap_or_else(|e| e.into_inner());
        }
        let id = {
            let mut n = me.next.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            *n
        };
        running.insert(id, row);
        SlotHeld {
            home: home.to_path_buf(),
            id,
        }
    }
}

/// **Minutes after midnight in the install's own time, now** (D7): the time
/// zone of the person who runs it (`Humans::operator`), as they set it,
/// since an install's machine often keeps UTC (MEASURED: build's container,
/// `/etc/localtime` is `Etc/UTC`), and its nightly update is set in theirs.
/// The machine's own when they set none, or before the first hand-out has
/// named them ([`note_operator`]).
///
/// **A test's is noon** unless it sets one ([`set_minute`]): a test at
/// `"slots"` mustn't be tapered by the hour it runs at.
#[cfg(not(test))]
pub(crate) fn minute_now(home: &Path) -> u16 {
    let operator = slots(home)
        .operator
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let zone = operator.and_then(|o| vilago_core::Zones::open(home).of(&o));
    let now = chrono::Utc::now();
    match zone {
        Some(tz) => minute_at(&tz, now),
        None => minute_at(&chrono::Local, now),
    }
}

/// A test's: noon, or what it set ([`set_minute`]).
#[cfg(test)]
pub(crate) fn minute_now(home: &Path) -> u16 {
    slots(home)
        .minute
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or(12 * 60)
}

/// Minutes after midnight at `now`, in `tz`.
fn minute_at<Tz: chrono::TimeZone>(tz: &Tz, now: chrono::DateTime<chrono::Utc>) -> u16 {
    use chrono::Timelike;
    let t = now.with_timezone(tz);
    u16::try_from(t.hour() * 60 + t.minute()).unwrap_or(0)
}

/// **Who runs the install, as a hand-out saw the registry**: whose time the
/// taper is in ([`minute_now`]).
pub(crate) fn note_operator(home: &Path, registry: &vilago_core::Humans) {
    let op = registry.operator().cloned();
    let mut now = slots(home)
        .operator
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if *now != op {
        *now = op;
    }
}

/// **A test's hour** ([`minute_now`]): `minute` after midnight from now on.
#[cfg(test)]
pub(crate) fn set_minute(home: &Path, minute: u16) {
    *slots(home).minute.lock().unwrap_or_else(|e| e.into_inner()) = Some(minute);
}

/// **When the taper ends**, as a person reads it: `"03:45"`.
pub(crate) fn taper_ends(s: &Settings) -> Option<String> {
    s.taper
        .map(|(_, to)| format!("{:02}:{:02}", to / 60, to % 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(h: &str, a: &str) -> InstanceKey {
        InstanceKey::new(h, a)
    }

    fn run(row: &str, agent: &InstanceKey, room: &str, pointer: &str, login: &str) -> Running {
        Running {
            row: TaskId(row.into()),
            agent: agent.clone(),
            room: ConvId(room.into()),
            pointer: (!pointer.is_empty()).then(|| pointer.to_string()),
            login: (!login.is_empty()).then(|| login.to_string()),
        }
    }

    fn settings(mode: WorkMode) -> Settings {
        Settings {
            mode,
            ..Settings::from_section(None, 15 * 1024 * 1024)
        }
    }

    /// **No `[work]` is `"slots"` with the design's defaults** (#2256 PR
    /// 5; D2, D7; the owner, 20 Dec): 3 an agent, 6 a login, the install's
    /// cap from its memory, and the taper from 02:00 to 03:45. `"none"` is
    /// no taper. A home whose config doesn't load, a test's, is per-chat.
    #[test]
    fn no_work_section_is_slots_with_the_defaults() {
        let s = Settings::from_section(None, 15 * 1024 * 1024);
        assert_eq!(s.mode, WorkMode::Slots);
        assert_eq!(AT_ONCE, 3);
        assert_eq!(s.login_at_once, 6);
        assert_eq!(s.install_at_once, 8);
        assert_eq!(s.taper, Some((120, 225)));
        assert_eq!(taper_ends(&s).as_deref(), Some("03:45"));
        let none: WorkSection = toml::from_str("taper = \"none\"\n").unwrap();
        assert_eq!(Settings::from_section(Some(&none), 0).taper, None);
        let home = vilago_core::test_support::scratch("slots-no-config");
        assert_eq!(Settings::read(&home).mode, WorkMode::PerChat);
    }

    /// **The taper's hour is its operator's** (D7): 02:30 in Los Angeles
    /// is 10:30 UTC, which the machine's own clock would say.
    #[test]
    fn the_hour_is_read_in_the_operators_zone() {
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-21T10:30:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let la = vilago_core::parse_zone("America/Los_Angeles").unwrap();
        assert_eq!(minute_at(&la, at), 2 * 60 + 30);
        assert_eq!(minute_at(&chrono::Utc, at), 10 * 60 + 30);
    }

    /// **The install cap from memory** (D2): a third of it at 0.5 GB a
    /// turn, between 2 and 8.
    #[test]
    fn the_install_cap_comes_from_memory_between_two_and_eight() {
        let gb = |g: u64| g * 1024 * 1024;
        assert_eq!(install_default(gb(2)), 2);
        assert_eq!(install_default(gb(4)), 2);
        assert_eq!(install_default(gb(8)), 5);
        assert_eq!(install_default(gb(15)), 8);
        assert_eq!(install_default(gb(64)), 8);
        assert_eq!(install_default(0), 2, "unknown memory is the floor");
        assert_eq!(
            mem_total_kb("MemTotal:       15466104 kB\nMemFree: 1 kB\n"),
            Some(15466104)
        );
    }

    /// **`[work]` read** (D2): the install's caps and the taper. No agent
    /// has a cap of its own (the owner, 20 Dec 22:57).
    #[test]
    fn work_section_settings_are_read() {
        let w: WorkSection = toml::from_str(
            "mode = \"slots\"\ninstall_at_once = 5\nlogin_at_once = 4\n\
             taper = \"02:00-03:45\"\n",
        )
        .unwrap();
        let s = Settings::from_section(Some(&w), 0);
        assert_eq!(s.mode, WorkMode::Slots);
        assert_eq!(
            (s.install_at_once, s.login_at_once, s.taper),
            (5, 4, Some((120, 225)))
        );
    }

    /// **Section 10, test 1 at "per-chat"**: an agent's rows in other
    /// chats start beside each other, as many as there are chats. No
    /// cross-chat cap, no install cap.
    #[test]
    fn per_chat_starts_a_row_in_every_other_chat_with_no_cap() {
        let s = settings(WorkMode::PerChat);
        let q1 = key("yuki", "q1");
        let running: Vec<Running> = (0..12)
            .map(|i| {
                run(
                    &format!("t{i}"),
                    &q1,
                    &format!("room{i}"),
                    "",
                    "yuki/claude",
                )
            })
            .collect();
        assert_eq!(
            admit(
                &s,
                &running,
                &run("t99", &q1, "room99", "", "yuki/claude"),
                0
            ),
            Admit::Start
        );
    }

    /// **Section 10, test 2 at "per-chat"**: a second row in one chat
    /// waits for the first, whatever the caps say.
    #[test]
    fn per_chat_holds_a_second_row_in_one_chat() {
        let s = settings(WorkMode::PerChat);
        let q1 = key("yuki", "q1");
        let running = vec![run("t1", &q1, "seat", "a.md", "")];
        assert_eq!(
            admit(&s, &running, &run("t2", &q1, "seat", "b.md", ""), 0),
            Admit::Wait(Wait::Chat(TaskId("t1".into())))
        );
        // Another agent in that chat is its own.
        assert_eq!(
            admit(
                &s,
                &running,
                &run("t3", &key("yuki", "q2"), "seat", "", ""),
                0
            ),
            Admit::Start
        );
    }

    /// **Section 10, test 3 at "per-chat"**: a row on a pointer its agent
    /// runs elsewhere waits (#1802's rule), and so does its own row; another
    /// agent's row on that pointer, or that row moved to it, doesn't.
    #[test]
    fn the_same_pointer_and_the_same_row_wait_for_their_agent_only() {
        let s = settings(WorkMode::PerChat);
        let (q1, q2) = (key("yuki", "q1"), key("yuki", "q2"));
        let running = vec![run("t1", &q1, "seat", "here.md", "")];
        assert_eq!(
            admit(&s, &running, &run("t2", &q1, "crew", "here.md", ""), 0),
            Admit::Wait(Wait::SameWork(TaskId("t1".into())))
        );
        assert_eq!(
            admit(&s, &running, &run("t1", &q1, "crew", "", ""), 0),
            Admit::Wait(Wait::Row)
        );
        assert_eq!(
            admit(&s, &running, &run("t2", &q2, "crew", "here.md", ""), 0),
            Admit::Start
        );
        assert_eq!(
            admit(&s, &running, &run("t1", &q2, "crew", "here.md", ""), 0),
            Admit::Start,
            "a moved row's new holder is #2253's to keep apart"
        );
    }

    /// **The caps, at "slots"** (D2, D3; nothing uses this mode until PR
    /// 5): the install's, the agent's across chats, and the login's, in
    /// that order.
    #[test]
    fn slots_caps_bind_install_then_agent_then_login() {
        let mut s = settings(WorkMode::Slots);
        s.install_at_once = 4;
        s.login_at_once = 2;
        let (q1, q2, q3) = (key("yuki", "q1"), key("yuki", "q2"), key("bob", "q3"));
        let mut running = vec![
            run("t1", &q1, "a", "", "yuki/claude"),
            run("t2", &q1, "b", "", "yuki/claude"),
        ];
        // Two of q1's in one chat is fine at "slots".
        assert_eq!(
            admit(&s, &running, &run("t3", &q1, "a", "", "bob/codex"), 0),
            Admit::Start
        );
        assert_eq!(
            admit(&s, &running, &run("t3", &q2, "a", "", "yuki/claude"), 0),
            Admit::Wait(Wait::Login(2))
        );
        running.push(run("t3", &q1, "c", "", "bob/codex"));
        assert_eq!(
            admit(&s, &running, &run("t4", &q1, "d", "", "bob/codex"), 0),
            Admit::Wait(Wait::Agent(3))
        );
        running.push(run("t4", &q3, "d", "", "bob/codex"));
        assert_eq!(
            admit(&s, &running, &run("t5", &q3, "e", "", ""), 0),
            Admit::Wait(Wait::Install(4))
        );
    }

    /// **The taper** (D7): from 02:00 to 03:45 each agent counts as 1 and
    /// the install as 2; outside it, as set. At "per-chat" it does nothing.
    #[test]
    fn the_taper_lowers_the_caps_inside_its_span_only() {
        let mut s = settings(WorkMode::Slots);
        s.taper = Some((120, 225));
        let (q1, q2) = (key("yuki", "q1"), key("yuki", "q2"));
        let one = vec![run("t1", &q1, "a", "", "")];
        let at = |h: u16, m: u16| h * 60 + m;
        assert_eq!(
            admit(&s, &one, &run("t2", &q1, "b", "", ""), at(2, 30)),
            Admit::Wait(Wait::Taper)
        );
        assert_eq!(
            admit(&s, &one, &run("t2", &q2, "b", "", ""), at(2, 30)),
            Admit::Start
        );
        assert_eq!(
            admit(&s, &one, &run("t2", &q1, "b", "", ""), at(3, 45)),
            Admit::Start
        );
        let two = vec![run("t1", &q1, "a", "", ""), run("t2", &q2, "b", "", "")];
        assert_eq!(
            admit(
                &s,
                &two,
                &run("t3", &key("bob", "q3"), "c", "", ""),
                at(2, 0)
            ),
            Admit::Wait(Wait::Taper)
        );
        let mut p = settings(WorkMode::PerChat);
        p.taper = Some((120, 225));
        assert_eq!(
            admit(&p, &one, &run("t2", &q1, "b", "", ""), at(2, 30)),
            Admit::Start
        );
        // Across midnight.
        s.taper = Some((at(23, 30), at(0, 30)));
        assert!(s.tapered(at(23, 45)) && s.tapered(at(0, 15)) && !s.tapered(at(1, 0)));
    }

    /// **A slot is given back however its turn ends**, and the record is
    /// what runs.
    #[test]
    fn a_slot_is_recorded_while_held_and_given_back_when_dropped() {
        let home = vilago_core::test_support::scratch("slots-held");
        let s = settings(WorkMode::PerChat);
        let q1 = key("yuki", "q1");
        let a = Slots::take(&home, &s, run("t1", &q1, "a", "", ""), 0);
        let b = Slots::take(&home, &s, run("t2", &q1, "b", "", ""), 0);
        assert_eq!(running(&home).len(), 2);
        drop(a);
        assert_eq!(
            running(&home)
                .iter()
                .map(|r| r.row.0.clone())
                .collect::<Vec<_>>(),
            ["t2"]
        );
        drop(b);
        assert!(running(&home).is_empty());
    }

    /// **What holds a turn comes first, in D3's order** (#2256 PR 2): the
    /// update's hold, its agent going, then paused, its provider entry
    /// held, then `after`; only then the rules that count.
    #[test]
    fn holds_and_after_come_before_the_rules_in_order() {
        let s = settings(WorkMode::PerChat);
        let q1 = key("yuki", "q1");
        let running = vec![run("t1", &q1, "seat", "a.md", "")];
        let row = run("t2", &q1, "seat", "a.md", "");
        let mut h = Holds {
            update: true,
            gone: true,
            paused: true,
            held: true,
            after: true,
            near: true,
        };
        let ask = |h: &Holds| admit_held(&s, &running, &row, h, 0);
        assert_eq!(ask(&h), Admit::Wait(Wait::Update));
        h.update = false;
        assert_eq!(ask(&h), Admit::Wait(Wait::Gone));
        h.gone = false;
        assert_eq!(ask(&h), Admit::Wait(Wait::Paused));
        h.paused = false;
        assert_eq!(ask(&h), Admit::Wait(Wait::Held));
        h.held = false;
        assert_eq!(ask(&h), Admit::Wait(Wait::After));
        h.after = false;
        assert_eq!(ask(&h), Admit::Wait(Wait::SameWork(TaskId("t1".into()))));
        assert_eq!(
            admit_held(&s, &[], &row, &Holds::default(), 0),
            Admit::Start
        );
    }

    /// **Near a plan limit, a login runs one at a time, in both modes**
    /// (#2256 D9; section 10's test 10): the entry's `login_at_once` counts
    /// as 1. Only that entry: another login, and a row with no known entry,
    /// keep their caps. Running turns aren't stopped, and the caps' own
    /// reasons come first.
    #[test]
    fn near_a_plan_limit_one_login_runs_one_at_a_time_in_both_modes() {
        let (q1, q2, q3) = (key("yuki", "q1"), key("yuki", "q2"), key("bob", "q3"));
        let near = Holds {
            near: true,
            ..Holds::default()
        };
        for mode in [WorkMode::PerChat, WorkMode::Slots] {
            let s = settings(mode);
            let running = vec![run("t1", &q1, "a", "", "yuki/claude")];
            // Another agent, another chat, the same login: waits.
            assert_eq!(
                admit_held(
                    &s,
                    &running,
                    &run("t2", &q2, "b", "", "yuki/claude"),
                    &near,
                    0
                ),
                Admit::Wait(Wait::Near(1)),
                "{mode:?}"
            );
            // The same one, not near: starts.
            assert_eq!(
                admit_held(
                    &s,
                    &running,
                    &run("t2", &q2, "b", "", "yuki/claude"),
                    &Holds::default(),
                    0
                ),
                Admit::Start,
                "{mode:?}"
            );
            // Another entry of the same person, another person's, and a row
            // with none known: their caps only.
            for login in ["yuki/codex", "bob/claude", ""] {
                assert_eq!(
                    admit_held(&s, &running, &run("t2", &q3, "b", "", login), &near, 0),
                    Admit::Start,
                    "{mode:?} {login}"
                );
            }
            // Nothing running on the entry: the first starts.
            assert_eq!(
                admit_held(&s, &[], &run("t2", &q2, "b", "", "yuki/claude"), &near, 0),
                Admit::Start,
                "{mode:?}"
            );
        }
        // The caps' reasons come first, and near says nothing of a row the
        // same pointer holds.
        let s = settings(WorkMode::Slots);
        let full = vec![
            run("t1", &q1, "a", "", "yuki/claude"),
            run("t2", &q1, "b", "", "bob/codex"),
            run("t3", &q1, "c", "", "bob/codex"),
        ];
        assert_eq!(
            admit_held(&s, &full, &run("t4", &q1, "d", "", "yuki/claude"), &near, 0),
            Admit::Wait(Wait::Agent(3))
        );
    }

    /// **A slot the rules refuse, in a turn's own task, fails the test's
    /// wait** (j2's review of #2271, 2): the panic where it happened is
    /// caught by `recording_a_panic`, so the test fails on its own path,
    /// with the reason, not by a timeout.
    #[tokio::test]
    #[should_panic(expected = "the slots say Wait(Chat")]
    async fn a_slot_the_rules_refuse_in_a_turns_task_fails_the_tests_wait() {
        let home = vilago_core::test_support::scratch("slots-refused-in-a-task");
        let q1 = key("yuki", "q1");
        let _a = Slots::take(
            &home,
            &settings(WorkMode::PerChat),
            run("t1", &q1, "seat", "", ""),
            0,
        );
        let h = home.clone();
        tokio::spawn(async move {
            crate::serve::recording_a_panic(&h, None, &q1, async {
                let _b = Slots::take(
                    &h,
                    &settings(WorkMode::PerChat),
                    run("t2", &q1, "seat", "", ""),
                    0,
                );
            })
            .await;
        })
        .await
        .expect("its panic was caught where it happened");
        crate::work::until_no_work_is_owed(&home).await;
    }

    /// **And the hermetic install's end says it** (j2's review of #2271,
    /// 1): a test that never waits for its work still fails.
    #[test]
    #[should_panic(expected = "a turn broke a rule:\nsaid where it broke")]
    fn a_rule_broken_is_said_at_the_installs_end() {
        let home = vilago_core::test_support::scratch("slots-broken-at-the-end");
        let kept = RulesKept(home.clone());
        let caught =
            std::panic::catch_unwind(|| broke(&home, "slots", "said where it broke".into()));
        assert!(caught.is_err(), "it panicked where it broke");
        drop(kept);
    }

    /// **No room in the log** (j2's review of #2276, 2): a next step's id
    /// holds its room's, and a one-to-one's is made of two addresses
    /// (#905). The line says "a next step", for the turn and for what the
    /// slots say it waits for. A row is said by its id.
    #[test]
    fn a_next_step_is_logged_without_its_room() {
        let q1 = key("yuki", "q1");
        let room = "a@example.org b@example.org";
        let step = run(&format!("|next {room}"), &q1, room, "", "");
        let said = started_but(&step, &Admit::Wait(Wait::Chat(step.row.clone())));
        assert!(!said.contains("example.org"), "{said}");
        assert_eq!(
            said,
            format!(
                "vilago: the dispatcher started a next step for {q1} but the slots say \
                 Wait(Chat(TaskId(\"a next step\"))) (#2256)"
            )
        );
        assert!(
            started_but(&run("t7", &q1, room, "", ""), &Admit::Wait(Wait::Row))
                .starts_with("vilago: the dispatcher started t7 for")
        );
    }

    /// **The lanes and the slots must agree**: a row the lanes start that
    /// the rules would hold is a test failure.
    #[test]
    #[should_panic(expected = "the slots say Wait(Chat")]
    fn a_disagreement_with_the_lanes_fails_a_test() {
        let home = vilago_core::test_support::scratch("slots-disagree");
        let s = settings(WorkMode::PerChat);
        let q1 = key("yuki", "q1");
        let _a = Slots::take(&home, &s, run("t1", &q1, "seat", "", ""), 0);
        let _b = Slots::take(&home, &s, run("t2", &q1, "seat", "", ""), 0);
    }
}
