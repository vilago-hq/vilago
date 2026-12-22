//! **A provider entry held while its limit lasts** (#957 PR 2; Yuki,
//! 2026-10-10: "say why, then hold"). A usage limit or a rate limit holds the
//! entry -- the unit Setup lists, so two OpenRouter keys are held apart --
//! until its reset, and no model is asked on it meanwhile. What came in
//! during the hold waits here and is run once at the reset: each chat one
//! round from its latest message, each job once, each work row handed back.
//!
//! Also what a person must fix (no credits, a model not served), for Setup,
//! until a turn on the entry is answered.
//!
//! `provider-refusals.json`, keyed as `provider-health.json` is: the
//! install's entries by name, a person's by person and name. Nothing here
//! fails its caller: a store that cannot be written is said once. See
//! `docs/designs/2026-10-10-provider-refusals-lld.md`, "PR 2".

use crate::health::Whose;
use crate::once::say_once;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use vilago_core::{HumanId, Kind, Refused};

const FILE: &str = "provider-refusals.json";

/// How long a usage limit holds when the provider did not say when it
/// resets (LLD): an hour, then the next turn finds out.
pub(crate) const LIMIT_WITHOUT_A_TIME: u64 = 60 * 60;
/// How long a rate limit holds with no `Retry-After` (LLD).
pub(crate) const RATE_WITHOUT_A_TIME: u64 = 60;

/// Every entry with something to say, as `provider-health.json` keys them.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refusals {
    /// The install's own providers (`config.toml`), by name.
    #[serde(default)]
    install: BTreeMap<String, Standing>,
    /// A person's own providers, by person id and then name.
    #[serde(default)]
    people: BTreeMap<String, BTreeMap<String, Standing>>,
}

/// **One entry's standing**: a hold, what a person must fix, or that a
/// rate-limit hold has just ended.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Standing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) hold: Option<Hold>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) refused: Option<Fix>,
    /// **A rate-limit hold just ended** (LLD: "it cannot loop"): the next
    /// rate limit is said, not held again. An answered turn clears it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) after_rate: bool,
    /// **Near a plan limit** (#2256 D9): each `rateLimitType` whose last
    /// event said `allowed_warning`, with its `resetsAt` (Unix seconds), or
    /// an hour on when it gave none. Work backs off to one turn at a time on
    /// the entry while any is still ahead. An older build that loads the
    /// file ignores the field.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) near: BTreeMap<String, u64>,
}

/// What a Claude turn's `rate_limit_event` said of its plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    /// `allowed`: not near anything.
    Allowed,
    /// `allowed_warning`: near a limit, whatever `overageStatus` says.
    Warning,
    /// Anything else (`rejected` is `claude_refusal`'s): near says nothing.
    Other,
}

/// **A `rate_limit_info`, reduced to what is kept of it** (#2256 D9): its
/// status, its type and its reset, and nothing else of the event (#905).
/// Read from the fields only, never the CLI's words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rate {
    pub(crate) level: Level,
    /// `rateLimitType` ("five_hour"), cut short; empty when there is none.
    pub(crate) kind: String,
    pub(crate) resets_at: Option<u64>,
}

impl Rate {
    /// A turn's `rate_limit_info`; `None` when it has no `status`.
    pub(crate) fn of(info: &serde_json::Value) -> Option<Rate> {
        let level = match info.get("status")?.as_str()? {
            "allowed" => Level::Allowed,
            "allowed_warning" => Level::Warning,
            _ => Level::Other,
        };
        Some(Rate {
            level,
            kind: info
                .get("rateLimitType")
                .and_then(|k| k.as_str())
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .take(32)
                .collect(),
            resets_at: info.get("resetsAt").and_then(|t| t.as_u64()),
        })
    }
}

/// **What a turn's CLI saw of the plan**, handed up out of the blocking ask
/// to `take_turn` (set as `turn::RATE_SEEN`): each event in the order it came.
pub(crate) type Seen = std::sync::Arc<std::sync::Mutex<Vec<Rate>>>;

/// **Collects a turn's events and hands them up** when the ask ends,
/// however it ends: success, failure or an early return.
pub(crate) struct Noting<'a> {
    pub(crate) cell: Option<&'a Seen>,
    pub(crate) rates: Vec<Rate>,
}

impl Drop for Noting<'_> {
    fn drop(&mut self) {
        if let (Some(c), false) = (self.cell, self.rates.is_empty()) {
            c.lock()
                .unwrap_or_else(|e| e.into_inner())
                .append(&mut self.rates);
        }
    }
}

/// **A standing after one event** (pure; #2256 D9): a warning marks its type
/// near until its reset (an hour on with none), an `allowed` for the same
/// type clears it, and anything else changes nothing. Types that have passed
/// their reset are dropped.
pub(crate) fn after_rate(was: &Standing, r: &Rate, now: u64) -> Standing {
    let mut s = was.clone();
    s.near.retain(|_, until| *until > now);
    match r.level {
        Level::Warning => {
            let until = r
                .resets_at
                .filter(|u| *u > now)
                .unwrap_or(now + LIMIT_WITHOUT_A_TIME);
            s.near.insert(r.kind.clone(), until);
        }
        Level::Allowed => {
            s.near.remove(&r.kind);
        }
        Level::Other => {}
    }
    s
}

/// **Record what a turn's CLI saw of the plan on its entry** (#2256 D9):
/// work and answer turns alike, whether the turn went well or not. Nothing
/// fails its caller: a store that cannot be written is said once.
pub(crate) fn note_rates(home: &Path, entry: &Entry, rates: &[Rate], now: u64) {
    if rates.is_empty() {
        return;
    }
    let was = Refusals::load(home)
        .standing(entry.whose(), &entry.name)
        .cloned()
        .unwrap_or_default();
    let next = rates
        .iter()
        .fold(was.clone(), |s, r| after_rate(&s, r, now));
    if next.near == was.near {
        return;
    }
    let written = store(home).update(|r| {
        let s = r.standing_mut(entry.whose(), &entry.name);
        *s = rates.iter().fold(s.clone(), |s, r| after_rate(&s, r, now));
        r.tidy();
    });
    if let Err(e) = written {
        say_once(
            home,
            format!(
                "vilago: how near {} is to its limit was not recorded: {e:#}",
                entry.name
            ),
        );
    }
}

/// **When `entry` is near a plan limit until**, or `None` (#2256 D9): the
/// latest reset among its types still ahead.
pub(crate) fn near_until(home: &Path, entry: &Entry, now: u64) -> Option<u64> {
    Refusals::load(home)
        .standing(entry.whose(), &entry.name)?
        .near
        .values()
        .copied()
        .filter(|u| *u > now)
        .max()
}

/// Which limit holds an entry.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Why {
    /// A subscription's usage limit.
    Limit,
    /// Too many requests just now.
    Rate,
}

/// **A hold**, and what waits on it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hold {
    pub(crate) why: Why,
    /// The service, by the name a person knows it by ("Claude").
    pub(crate) service: String,
    /// The reset, in Unix seconds.
    pub(crate) until: u64,
    /// Whether the provider said when; otherwise `until` is ours.
    pub(crate) said: bool,
    /// The chats told about this hold, by conv id: each once.
    #[serde(default)]
    pub(crate) told: BTreeSet<String>,
    /// Each waiting chat's latest message, by conv id.
    #[serde(default)]
    pub(crate) waiting: BTreeMap<String, Waiting>,
    /// The jobs that fired meanwhile, each once however often it fired.
    #[serde(default)]
    pub(crate) jobs: BTreeSet<String>,
    /// The work rows left the agent's, by id.
    #[serde(default)]
    pub(crate) work: BTreeSet<String>,
}

/// A chat's latest message: its Message-ID, on the account that held it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Waiting {
    pub(crate) account: u32,
    pub(crate) rfc724: String,
}

/// What a person must fix.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Must {
    Credits,
    Model,
}

/// **What a person must fix** before the entry answers again: kept for
/// Setup until a turn on the entry is answered.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fix {
    pub(crate) why: Must,
    pub(crate) service: String,
    #[serde(default)]
    pub(crate) model: Option<String>,
}

/// **Which entry**, owned: whose it is and its name, as health and Setup
/// name it ([`crate::providers::Chosen`]'s `paid_by` and `name`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) paid_by: Option<HumanId>,
    pub(crate) name: String,
}

impl Entry {
    pub(crate) fn whose(&self) -> Whose<'_> {
        Whose::of(self.paid_by.as_ref())
    }
}

/// **The turn was not asked: its entry is held** -- what `take_turn` returns
/// in place of asking, and in place of the refusal that started the hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) entry: Entry,
    pub(crate) why: Why,
    pub(crate) service: String,
    pub(crate) until: u64,
    pub(crate) said: bool,
}

/// Plain, and free of the board's keywords (`vilago_board::why`): its
/// sentences are written from the type (`refusals.rs`).
impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} is held for {} until {}",
            self.entry.name, self.service, self.until
        )
    }
}

impl std::error::Error for Held {}

impl Held {
    fn of(entry: &Entry, h: &Hold) -> Held {
        Held {
            entry: entry.clone(),
            why: h.why,
            service: h.service.clone(),
            until: h.until,
            said: h.said,
        }
    }
}

fn store(home: &Path) -> vilago_core::json::Store<Refusals> {
    vilago_core::json::Store::new(home.join(FILE))
}

impl Refusals {
    pub(crate) fn load(home: &Path) -> Refusals {
        store(home).load()
    }

    fn standing(&self, whose: Whose<'_>, name: &str) -> Option<&Standing> {
        match whose {
            Whose::Install => self.install.get(name),
            Whose::Person(h) => self.people.get(&h.0)?.get(name),
        }
    }

    fn standing_mut(&mut self, whose: Whose<'_>, name: &str) -> &mut Standing {
        match whose {
            Whose::Install => self.install.entry(name.to_string()).or_default(),
            Whose::Person(h) => self
                .people
                .entry(h.0.clone())
                .or_default()
                .entry(name.to_string())
                .or_default(),
        }
    }

    /// Drop what has nothing to say, so the file holds only what matters.
    fn tidy(&mut self) {
        self.install.retain(|_, s| *s != Standing::default());
        self.people.retain(|_, m| {
            m.retain(|_, s| *s != Standing::default());
            !m.is_empty()
        });
    }

    /// The hold in force on an entry at `now`; a passed one not yet
    /// released is not in force.
    pub(crate) fn hold(&self, whose: Whose<'_>, name: &str, now: u64) -> Option<&Hold> {
        self.standing(whose, name)?
            .hold
            .as_ref()
            .filter(|h| h.until > now)
    }

    /// What a person must fix on an entry.
    pub(crate) fn refused(&self, whose: Whose<'_>, name: &str) -> Option<&Fix> {
        self.standing(whose, name)?.refused.as_ref()
    }
}

/// **What a turn on an entry leaves** (pure; the LLD's "Holding"):
/// - an answer clears what a person had to fix, and a rate hold's memory;
/// - a usage limit holds, until its reset or an hour;
/// - a rate limit holds, until `Retry-After` or a minute -- unless a rate
///   hold has just ended, when it is said and not held again;
/// - no credits, or a model not served, is kept for Setup;
/// - an overload, or anything untyped, changes nothing.
pub(crate) fn after_turn(was: &Standing, turned: Result<(), &Refused>, now: u64) -> Standing {
    let mut s = was.clone();
    let r = match turned {
        Ok(()) => {
            return Standing {
                hold: s.hold,
                // Near is the turn's events' to change (`after_rate`).
                near: s.near,
                ..Standing::default()
            };
        }
        Err(r) => r,
    };
    match &r.kind {
        Kind::UsageLimit => s.hold = Some(start(s.hold.take(), Why::Limit, r, now)),
        Kind::RateLimited if s.after_rate => s.after_rate = false,
        Kind::RateLimited => s.hold = Some(start(s.hold.take(), Why::Rate, r, now)),
        Kind::NoCredits => {
            s.refused = Some(Fix {
                why: Must::Credits,
                service: r.service.name().to_string(),
                model: None,
            })
        }
        Kind::ModelUnavailable { model } => {
            s.refused = Some(Fix {
                why: Must::Model,
                service: r.service.name().to_string(),
                model: model.clone(),
            })
        }
        Kind::Overloaded => {}
    }
    s
}

/// A hold from `r`, or the one already there with the later reset: two
/// turns refused at once hold once, keeping what each was waiting for.
fn start(was: Option<Hold>, why: Why, r: &Refused, now: u64) -> Hold {
    let (until, said) = match r.until.filter(|u| *u > now) {
        Some(u) => (u, true),
        None => (
            now + match why {
                Why::Limit => LIMIT_WITHOUT_A_TIME,
                Why::Rate => RATE_WITHOUT_A_TIME,
            },
            false,
        ),
    };
    match was {
        Some(mut h) => {
            if until > h.until {
                // **A later refusal of the other kind takes the hold over**
                // (the final review): a rate hold joined by a usage limit is
                // a usage limit now, said as one, so its chats hear it.
                if h.why != why {
                    h.told.clear();
                }
                h.why = why;
                h.service = r.service.name().to_string();
                h.until = until;
                h.said = said;
            }
            h
        }
        None => Hold {
            why,
            service: r.service.name().to_string(),
            until,
            said,
            told: BTreeSet::new(),
            waiting: BTreeMap::new(),
            jobs: BTreeSet::new(),
            work: BTreeSet::new(),
        },
    }
}

/// Whether `turned` is a refusal that holds, given what the entry was.
fn holds(was: &Standing, turned: Result<(), &Refused>) -> bool {
    match turned {
        Err(r) => match r.kind {
            Kind::UsageLimit => true,
            Kind::RateLimited => !was.after_rate,
            _ => false,
        },
        Ok(()) => false,
    }
}

/// **Record a turn's outcome on its entry**, and whether it is held now:
/// `Some` when this turn's refusal started (or joined) a hold, which
/// `take_turn` returns in place of the refusal.
pub(crate) fn record(
    home: &Path,
    entry: &Entry,
    turned: Result<(), &Refused>,
    now: u64,
) -> Option<Held> {
    // Unlocked first: most turns answer on an entry with nothing recorded.
    let was = Refusals::load(home)
        .standing(entry.whose(), &entry.name)
        .cloned()
        .unwrap_or_default();
    let next = after_turn(&was, turned, now);
    if next != was {
        let written = store(home).update(|r| {
            let s = r.standing_mut(entry.whose(), &entry.name);
            *s = after_turn(s, turned, now);
            r.tidy();
        });
        if let Err(e) = written {
            say_once(
                home,
                format!(
                    "vilago: what {} refused was not recorded: {e:#}",
                    entry.name
                ),
            );
        }
    }
    if !holds(&was, turned) {
        return None;
    }
    next.hold.as_ref().map(|h| Held::of(entry, h))
}

/// **The hold on `entry` now**, as the error a turn returns, or `None`.
pub(crate) fn held_now(home: &Path, entry: &Entry, now: u64) -> Option<Held> {
    let r = Refusals::load(home);
    r.hold(entry.whose(), &entry.name, now)
        .map(|h| Held::of(entry, h))
}

/// What waits on a hold.
pub(crate) enum Waits<'a> {
    /// A message: its Message-ID, on the account that held it.
    Message { account: u32, rfc724: &'a str },
    /// A job that fired.
    Job(&'a vilago_core::ScheduleId),
    /// A work row.
    Row(&'a vilago_core::TaskId),
}

/// **Note what waits on `entry`'s hold, and whether to say so**: `true` the
/// first time this hold reaches the chat (a message) or this job; never
/// for a row, whose board line is its own. A message moves its chat's
/// latest on. `true` when the store cannot be written, so the person still
/// hears; `false` when the hold has gone since the turn found it.
pub(crate) fn waiting_on(
    home: &Path,
    entry: &Entry,
    conv: &vilago_core::ConvId,
    w: &Waits<'_>,
) -> bool {
    let noted = store(home).update(|r| {
        let first = match r.standing_mut(entry.whose(), &entry.name).hold.as_mut() {
            None => false,
            Some(h) => match w {
                Waits::Message { account, rfc724 } => {
                    h.waiting.insert(
                        conv.0.clone(),
                        Waiting {
                            account: *account,
                            rfc724: rfc724.to_string(),
                        },
                    );
                    h.told.insert(conv.0.clone())
                }
                Waits::Job(id) => h.jobs.insert(id.0.clone()),
                Waits::Row(id) => {
                    h.work.insert(id.0.clone());
                    false
                }
            },
        };
        r.tidy();
        first
    });
    noted.unwrap_or_else(|e| {
        say_once(
            home,
            format!(
                "vilago: what waits on {}'s hold was not recorded: {e:#}",
                entry.name
            ),
        );
        true
    })
}

/// **The holds whose reset has come, taken**, under the lock, so each is run
/// once however many callers look. A rate limit's entry remembers it was
/// one, so the next rate limit is said rather than held again.
pub(crate) fn take_due(home: &Path, now: u64) -> Vec<(Entry, Hold)> {
    fn take(
        out: &mut Vec<(Entry, Hold)>,
        paid_by: Option<HumanId>,
        name: &str,
        s: &mut Standing,
        now: u64,
    ) {
        if s.hold.as_ref().is_some_and(|h| h.until <= now) {
            let h = s.hold.take().expect("checked just above");
            s.after_rate = h.why == Why::Rate;
            out.push((
                Entry {
                    paid_by,
                    name: name.to_string(),
                },
                h,
            ));
        }
    }
    let taken = store(home).update(|r| {
        let mut out = Vec::new();
        for (name, s) in r.install.iter_mut() {
            take(&mut out, None, name, s, now);
        }
        for (who, m) in r.people.iter_mut() {
            for (name, s) in m.iter_mut() {
                take(&mut out, Some(HumanId(who.clone())), name, s, now);
            }
        }
        r.tidy();
        out
    });
    taken.unwrap_or_else(|e| {
        say_once(
            home,
            format!("vilago: the provider holds could not be read: {e:#}"),
        );
        Vec::new()
    })
}

/// **Release at once** (LLD: the entry changed in Setup or its login was
/// renewed): its hold falls due now, what it had to fix is forgotten, and
/// the main loop is nudged to run what waited.
pub(crate) fn release_now(home: &Path, whose: Whose<'_>, names: &[String]) {
    let released = store(home).update(|r| {
        let mut any = false;
        for name in names {
            let s = r.standing_mut(whose, name);
            if let Some(h) = s.hold.as_mut() {
                h.until = 0;
                any = true;
            }
            s.refused = None;
        }
        r.tidy();
        any
    });
    match released {
        Ok(true) => nudge(),
        Ok(false) => {}
        Err(e) => say_once(
            home,
            format!("vilago: a provider's hold was not released: {e:#}"),
        ),
    }
}

/// **Every work row waiting on a hold**, released or not yet: the sweep and
/// boot leave these be, and the release hands them back.
pub(crate) fn held_rows(home: &Path) -> BTreeSet<String> {
    let r = Refusals::load(home);
    r.install
        .values()
        .chain(r.people.values().flat_map(|m| m.values()))
        .filter_map(|s| s.hold.as_ref())
        .flat_map(|h| h.work.iter().cloned())
        .collect()
}

/// **The entry a turn of `key` runs on**, or `None`: a home whose providers
/// cannot be read (a test's has no `config.toml`), or a turn on `[rows]`'s
/// model, which is another provider and not the agent's entry (#544).
pub(crate) fn entry_for(
    home: &Path,
    key: &vilago_core::InstanceKey,
    phase: &crate::Phase,
) -> Option<Entry> {
    let cfg = crate::providers::load_config(home).ok()?;
    let st = crate::state::current(home).ok()?;
    let chosen = crate::providers::provider_for(home, &cfg, &st, key).ok()?;
    if crate::providers::rows_model_for(&cfg, phase, &chosen, home)
        .ok()?
        .is_some()
    {
        return None;
    }
    Some(Entry {
        paid_by: chosen.paid_by,
        name: chosen.name,
    })
}

/// **Whether `inst` is held now**, for a group's walk: it sits out so
/// another can answer.
pub(crate) fn sits_out(home: &Path, inst: &vilago_core::Instance) -> bool {
    entry_for(home, &inst.key(), &crate::Phase::Answer)
        .is_some_and(|e| held_now(home, &e, vilago_core::now()).is_some())
}

/// **A hold released from Setup runs now**, not at the next tick: the main
/// loop's own `select!` arm, as `approvals::nudged` is.
static NUDGE: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub(crate) fn nudge() {
    NUDGE.notify_one();
}

pub(crate) async fn nudged() {
    NUDGE.notified().await;
}

/// **Tell the room its agent is held, once, and note what waits** (#957
/// PR 2). A message waits as its chat's latest and is told the first time
/// this hold reaches the chat; a job is noted once in its chat. A rate
/// limit says nothing. Recorded as a delivery, as `say_the_turn_broke`'s
/// notice is.
pub(crate) async fn tell(
    b: &crate::calls::Broke<'_>,
    h: &Held,
    w: Waits<'_>,
) -> anyhow::Result<()> {
    if !waiting_on(b.home, &h.entry, b.timeline.conv(), &w) {
        return Ok(());
    }
    let when = crate::refusals::clock(b.home, &b.key.human);
    // **The founder's subscription is said as theirs** (#996) to another
    // person's agent on it.
    let payer = h
        .entry
        .paid_by
        .as_ref()
        .filter(|p| **p != b.key.human)
        .map(|p| crate::reviews::owner_of(&b.st.registry, p));
    let line = match w {
        Waits::Job(id) => {
            let job = vilago_core::Schedules::open(b.home)
                .ok()
                .and_then(|s| s.get(id).ok().flatten())
                .map(|s| crate::jobs::title_of(&s.prompt))
                .unwrap_or_else(|| "A scheduled job".to_string());
            crate::refusals::job_waits(&b.key.agent.0, &job, h, &when, payer.as_deref())
        }
        _ => crate::refusals::held(&b.key.agent.0, h, &when, payer.as_deref()),
    };
    let Some(line) = line else {
        return Ok(());
    };
    crate::dc::send_text(b.ctx, b.chat_id, line.clone()).await?;
    b.timeline.append(
        vilago_core::Actor::Harness,
        None,
        vilago_core::EventKind::Delivery {
            to: b.sender.to_string(),
            rung: vilago_core::Rung::Read,
            summary: line,
        },
    )?;
    Ok(())
}

/// **Once a tick, at boot, and when Setup releases one** (LLD "Releasing"):
/// each hold whose reset has come runs what waited on it -- each waiting
/// chat one round from its latest message, each held job once, each held
/// row handed back. Returns each queued round's drain.
pub(crate) async fn on_tick(
    home: &Path,
    accts: &crate::accounts::AccountMap,
    st: &std::sync::Arc<crate::state::State>,
    queues: &crate::serve::Queues,
    lanes: &crate::cli::Lanes,
    now: u64,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut drains = Vec::new();
    for (entry, h) in take_due(home, now) {
        println!(
            "vilago: {} is no longer held: {} chats, {} jobs, {} rows",
            entry.name,
            h.waiting.len(),
            h.jobs.len(),
            h.work.len()
        );
        for w in h.waiting.values() {
            drains.extend(resume(home, accts, st, queues, lanes, w).await);
        }
        crate::serve::fire_held(home, accts, st, lanes, &h.jobs, now).await;
        crate::work::hand_back_held(vilago_home::here::Here::new(home, accts, st), &h.work);
    }
    drains
}

/// Queue a waiting chat's round from its latest message, as a late file's is.
async fn resume(
    home: &Path,
    accts: &crate::accounts::AccountMap,
    st: &std::sync::Arc<crate::state::State>,
    queues: &crate::serve::Queues,
    lanes: &crate::cli::Lanes,
    w: &Waiting,
) -> Option<tokio::task::JoinHandle<()>> {
    let (Some(ctx), Some(inst)) = (
        accts.get(&w.account),
        st.registry
            .instances
            .iter()
            .find(|i| i.account == w.account),
    ) else {
        eprintln!(
            "vilago: {} waited on a hold on account {}, which is gone",
            w.rfc724, w.account
        );
        return None;
    };
    // `Result<Option<Message>>`, as `turn::newest_seen` reads it.
    let m = match crate::dc::Message::load_by_rfc724_mid_optional(ctx, &w.rfc724).await {
        Ok(Some(m)) => m,
        Ok(None) => {
            eprintln!("vilago: {} waited on a hold and is gone", w.rfc724);
            return None;
        }
        Err(e) => {
            eprintln!("vilago: could not find {}: {e:#}", w.rfc724);
            return None;
        }
    };
    // **A ring note waits on its echo** (#1023): the agent's own line, so
    // not a message to queue -- its note is walked again.
    if m.get_from_id() == crate::dc::ContactId::SELF {
        return Some(crate::pebble::note::resume(
            home,
            accts,
            st,
            lanes,
            inst,
            m.get_chat_id(),
            &w.rfc724,
        ));
    }
    Some(
        crate::serve::queue_resumed(
            home,
            accts,
            st,
            queues,
            lanes,
            ctx,
            inst,
            m.get_chat_id(),
            m.get_id(),
            crate::latefiles::Resume::Released,
        )
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use vilago_core::{Refused, Service};

    /// 2026-10-10 15:00 UTC.
    const NOW: u64 = 1_791_644_400;

    fn refused(kind: Kind, until: Option<u64>) -> Refused {
        Refused {
            service: Service::Claude,
            kind,
            until,
            raw: "raw".into(),
        }
    }

    fn install(name: &str) -> Entry {
        Entry {
            paid_by: None,
            name: name.into(),
        }
    }

    fn yukis(name: &str) -> Entry {
        Entry {
            paid_by: Some(HumanId("yuki".into())),
            name: name.into(),
        }
    }

    #[test]
    fn a_usage_limit_holds_until_its_reset_or_an_hour() {
        let s = after_turn(
            &Standing::default(),
            Err(&refused(Kind::UsageLimit, Some(NOW + 600))),
            NOW,
        );
        let h = s.hold.expect("held");
        assert_eq!((h.why, h.until, h.said), (Why::Limit, NOW + 600, true));
        let s = after_turn(
            &Standing::default(),
            Err(&refused(Kind::UsageLimit, None)),
            NOW,
        );
        let h = s.hold.expect("held");
        assert_eq!((h.until, h.said), (NOW + LIMIT_WITHOUT_A_TIME, false));
        // A reset already past is no reset.
        let s = after_turn(
            &Standing::default(),
            Err(&refused(Kind::UsageLimit, Some(NOW - 5))),
            NOW,
        );
        assert_eq!(s.hold.unwrap().until, NOW + LIMIT_WITHOUT_A_TIME);
    }

    #[test]
    fn a_rate_limit_holds_a_minute_without_retry_after() {
        let s = after_turn(
            &Standing::default(),
            Err(&refused(Kind::RateLimited, None)),
            NOW,
        );
        let h = s.hold.expect("held");
        assert_eq!((h.why, h.until), (Why::Rate, NOW + RATE_WITHOUT_A_TIME));
    }

    /// **The loop the LLD forbids**: a rate limit straight after a rate hold
    /// is said and not held again; an answer in between resets that.
    #[test]
    fn a_rate_limit_after_a_rate_hold_is_said_not_held() {
        let after = Standing {
            after_rate: true,
            ..Standing::default()
        };
        let r = refused(Kind::RateLimited, None);
        let s = after_turn(&after, Err(&r), NOW);
        assert!(s.hold.is_none(), "held again");
        assert!(!s.after_rate, "said once, then a later one holds again");
        assert!(!holds(&after, Err(&r)));
        let answered = after_turn(&after, Ok(()), NOW);
        assert!(!answered.after_rate);
        assert!(after_turn(&answered, Err(&r), NOW).hold.is_some());
    }

    #[test]
    fn credits_and_a_model_are_kept_until_an_answer() {
        let s = after_turn(
            &Standing::default(),
            Err(&refused(Kind::NoCredits, None)),
            NOW,
        );
        assert_eq!(s.refused.as_ref().map(|f| f.why), Some(Must::Credits));
        assert!(s.hold.is_none(), "credits do not hold");
        let m = Kind::ModelUnavailable {
            model: Some("qwen3-coder".into()),
        };
        let s = after_turn(&s, Err(&refused(m, None)), NOW);
        let f = s.refused.clone().unwrap();
        assert_eq!(
            (f.why, f.model.as_deref()),
            (Must::Model, Some("qwen3-coder"))
        );
        assert_eq!(after_turn(&s, Ok(()), NOW), Standing::default());
        // An overload changes nothing.
        assert_eq!(
            after_turn(&s, Err(&refused(Kind::Overloaded, None)), NOW),
            s
        );
    }

    /// **Two entries are held apart** (Yuki: "I could have multiple openrouter
    /// keys"): by name, and the install's apart from a person's of the same
    /// name.
    #[test]
    fn two_entries_are_held_apart() {
        let home = vilago_core::test_support::scratch("holds-apart");
        let r = refused(Kind::UsageLimit, Some(NOW + 600));
        assert!(record(&home, &yukis("openrouter-yuki"), Err(&r), NOW).is_some());
        assert!(held_now(&home, &yukis("openrouter-yuki"), NOW).is_some());
        assert!(held_now(&home, &yukis("openrouter-two"), NOW).is_none());
        assert!(held_now(&home, &install("openrouter-yuki"), NOW).is_none());
        assert!(
            held_now(&home, &yukis("openrouter-yuki"), NOW + 600).is_none(),
            "past its reset"
        );
    }

    #[test]
    fn a_chat_is_told_once_and_waits_on_its_latest_message() {
        let home = vilago_core::test_support::scratch("holds-told");
        let e = install("cc");
        let conv = vilago_core::ConvId("d:a|b".into());
        let msg = |rfc724| Waits::Message { account: 3, rfc724 };
        assert!(
            !waiting_on(&home, &e, &conv, &msg("<1@x>")),
            "no hold, nothing noted"
        );
        record(
            &home,
            &e,
            Err(&refused(Kind::UsageLimit, Some(NOW + 600))),
            NOW,
        );
        assert!(
            waiting_on(&home, &e, &conv, &msg("<1@x>")),
            "told the first time"
        );
        assert!(
            !waiting_on(&home, &e, &conv, &msg("<2@x>")),
            "and not again"
        );
        let id = vilago_core::ScheduleId("s7".into());
        assert!(waiting_on(&home, &e, &conv, &Waits::Job(&id)));
        assert!(
            !waiting_on(&home, &e, &conv, &Waits::Job(&id)),
            "a job is noted once"
        );
        let row = vilago_core::TaskId("t9".into());
        assert!(!waiting_on(&home, &e, &conv, &Waits::Row(&row)));
        let h = Refusals::load(&home)
            .hold(Whose::Install, "cc", NOW)
            .cloned()
            .unwrap();
        assert_eq!(h.waiting[&conv.0].rfc724, "<2@x>", "the latest waits");
        assert_eq!(h.jobs.len(), 1);
        assert!(held_rows(&home).contains("t9"));
    }

    /// **A rate hold joined by a usage limit becomes the usage limit** (the
    /// final review): a hold whose minute has passed, not yet taken by the
    /// tick, is joined by a longer refusal of the other kind -- and its chats
    /// are told the longer one.
    #[test]
    fn a_rate_hold_joined_by_a_usage_limit_is_a_usage_limit() {
        let mut rate = after_turn(
            &Standing::default(),
            Err(&refused(Kind::RateLimited, None)),
            NOW,
        );
        rate.hold.as_mut().unwrap().told.insert("d:a|b".into());
        let later = NOW + RATE_WITHOUT_A_TIME + 1;
        let s = after_turn(
            &rate,
            Err(&refused(Kind::UsageLimit, Some(later + 3600))),
            later,
        );
        let h = s.hold.unwrap();
        assert_eq!((h.why, h.until, h.said), (Why::Limit, later + 3600, true));
        assert!(h.told.is_empty(), "its chats are told the usage limit");
    }

    #[test]
    fn a_due_hold_is_taken_once() {
        let home = vilago_core::test_support::scratch("holds-due");
        record(
            &home,
            &install("cc"),
            Err(&refused(Kind::RateLimited, Some(NOW + 30))),
            NOW,
        );
        assert!(take_due(&home, NOW + 29).is_empty(), "not yet");
        let due = take_due(&home, NOW + 30);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0, install("cc"));
        assert!(take_due(&home, NOW + 31).is_empty(), "taken once");
        // A rate hold's entry remembers, for the loop rule.
        let r = Refusals::load(&home);
        assert!(r.standing(Whose::Install, "cc").unwrap().after_rate);
    }

    #[test]
    fn release_now_makes_it_due_and_forgets_the_fix() {
        let home = vilago_core::test_support::scratch("holds-now");
        let e = yukis("claude-yuki");
        record(
            &home,
            &e,
            Err(&refused(Kind::UsageLimit, Some(NOW + 3000))),
            NOW,
        );
        release_now(&home, e.whose(), &["claude-yuki".to_string()]);
        assert_eq!(take_due(&home, NOW).len(), 1, "due at once");
        record(&home, &e, Err(&refused(Kind::NoCredits, None)), NOW);
        release_now(&home, e.whose(), &["claude-yuki".to_string()]);
        assert!(Refusals::load(&home)
            .refused(e.whose(), "claude-yuki")
            .is_none());
    }

    /// **Never the caller's failure**, as health's store: a file that cannot
    /// be written is said, and the turn goes on.
    #[test]
    fn a_store_that_cannot_be_written_is_said_not_raised() {
        let home = vilago_core::test_support::scratch("holds-unwritable");
        std::fs::create_dir_all(home.join(FILE)).unwrap();
        let r = refused(Kind::UsageLimit, Some(NOW + 600));
        // Held from the unlocked read's view, though nothing was written.
        assert!(record(&home, &install("cc"), Err(&r), NOW).is_some());
        assert!(take_due(&home, NOW + 601).is_empty());
        release_now(&home, Whose::Install, &["cc".to_string()]);
    }

    fn info(status: &str, kind: &str, resets: Option<u64>) -> serde_json::Value {
        let mut v = serde_json::json!({"status": status, "rateLimitType": kind,
            "overageStatus": "allowed", "isUsingOverage": false, "extra": "never kept"});
        if let Some(r) = resets {
            v["resetsAt"] = r.into();
        }
        v
    }

    fn rate(status: &str, kind: &str, resets: Option<u64>) -> Rate {
        Rate::of(&info(status, kind, resets)).unwrap()
    }

    /// **The event is read by its fields, and nothing else of it is kept**
    /// (#2256 D9; #905): status, type and reset.
    #[test]
    fn a_rate_event_is_read_by_its_fields_only() {
        let r = rate("allowed_warning", "five_hour", Some(NOW + 60));
        assert_eq!(
            r,
            Rate {
                level: Level::Warning,
                kind: "five_hour".into(),
                resets_at: Some(NOW + 60)
            }
        );
        assert_eq!(rate("allowed", "five_hour", None).level, Level::Allowed);
        assert_eq!(rate("rejected", "five_hour", None).level, Level::Other);
        assert_eq!(rate("something new", "", None).level, Level::Other);
        assert!(Rate::of(&serde_json::json!({"resetsAt": 1})).is_none());
        // A type is cut to letters, digits and `_`, and short.
        let odd = rate("allowed", "a b/c\n<x>", None);
        assert_eq!(odd.kind, "abcx");
        assert_eq!(rate("allowed", &"k".repeat(99), None).kind.len(), 32);
    }

    /// **A warning puts the entry near until its reset** (#2256 D9), with
    /// `overageStatus` whatever it says, and an hour on when there is no
    /// reset.
    #[test]
    fn a_warning_puts_the_entry_near_until_its_reset_or_an_hour() {
        let home = vilago_core::test_support::scratch("holds-near");
        let e = install("claude");
        assert_eq!(near_until(&home, &e, NOW), None);
        note_rates(
            &home,
            &e,
            &[rate("allowed_warning", "five_hour", Some(NOW + 600))],
            NOW,
        );
        assert_eq!(near_until(&home, &e, NOW), Some(NOW + 600));
        assert_eq!(near_until(&home, &e, NOW + 600), None, "past its reset");
        note_rates(
            &home,
            &e,
            &[rate("allowed_warning", "seven_day", None)],
            NOW,
        );
        assert_eq!(
            near_until(&home, &e, NOW),
            Some(NOW + LIMIT_WITHOUT_A_TIME),
            "no reset: an hour, the latest of its types"
        );
        // A reset that has passed is no reset.
        note_rates(
            &home,
            &install("other"),
            &[rate("allowed_warning", "five_hour", Some(NOW - 5))],
            NOW,
        );
        assert_eq!(
            near_until(&home, &install("other"), NOW),
            Some(NOW + LIMIT_WITHOUT_A_TIME)
        );
    }

    /// **An `allowed` for the same type clears it, and for another does
    /// not** (#2256 D9).
    #[test]
    fn an_allowed_for_the_same_type_clears_it() {
        let home = vilago_core::test_support::scratch("holds-near-clears");
        let e = install("claude");
        note_rates(
            &home,
            &e,
            &[
                rate("allowed_warning", "five_hour", Some(NOW + 600)),
                rate("allowed_warning", "seven_day", Some(NOW + 900)),
            ],
            NOW,
        );
        note_rates(&home, &e, &[rate("allowed", "five_hour", None)], NOW);
        assert_eq!(
            near_until(&home, &e, NOW),
            Some(NOW + 900),
            "the other stays"
        );
        note_rates(&home, &e, &[rate("allowed", "seven_day", None)], NOW);
        assert_eq!(near_until(&home, &e, NOW), None);
        assert_eq!(
            Refusals::load(&home),
            Refusals::default(),
            "nothing left in the file"
        );
        // In one turn, in order: a warning then an allowed leaves none.
        note_rates(
            &home,
            &e,
            &[
                rate("allowed_warning", "five_hour", Some(NOW + 600)),
                rate("allowed", "five_hour", None),
            ],
            NOW,
        );
        assert_eq!(near_until(&home, &e, NOW), None);
    }

    /// **A turn that answers keeps near, and a limit still holds beside
    /// it** (#2256 D9): `after_turn` rebuilt the standing from nothing on
    /// success.
    #[test]
    fn an_answered_turn_keeps_near_and_a_hold_comes_beside_it() {
        let home = vilago_core::test_support::scratch("holds-near-kept");
        let e = install("claude");
        note_rates(
            &home,
            &e,
            &[rate("allowed_warning", "five_hour", Some(NOW + 600))],
            NOW,
        );
        assert!(record(&home, &e, Ok(()), NOW + 1).is_none());
        assert_eq!(near_until(&home, &e, NOW + 1), Some(NOW + 600), "answered");
        let held = record(
            &home,
            &e,
            Err(&refused(Kind::UsageLimit, Some(NOW + 600))),
            NOW + 2,
        );
        assert!(held.is_some());
        assert_eq!(near_until(&home, &e, NOW + 2), Some(NOW + 600));
        assert!(held_now(&home, &e, NOW + 2).is_some());
    }

    /// **Only that entry is near** (#2256 D9, must 1): another person's
    /// entry of the same name, and another name, are not.
    #[test]
    fn only_that_entry_is_near() {
        let home = vilago_core::test_support::scratch("holds-near-apart");
        note_rates(
            &home,
            &yukis("claude"),
            &[rate("allowed_warning", "five_hour", Some(NOW + 600))],
            NOW,
        );
        assert_eq!(near_until(&home, &yukis("claude"), NOW), Some(NOW + 600));
        assert_eq!(near_until(&home, &install("claude"), NOW), None);
        assert_eq!(near_until(&home, &yukis("codex"), NOW), None);
        assert_eq!(
            near_until(
                &home,
                &Entry {
                    paid_by: Some(HumanId("kai".into())),
                    name: "claude".into()
                },
                NOW
            ),
            None
        );
    }

    /// **An older build ignores the field, and a file without it loads**
    /// (#2256 D9).
    #[test]
    fn the_near_field_is_one_an_older_build_ignores() {
        #[derive(Deserialize, Default, Debug)]
        struct Old {
            #[serde(default)]
            install: BTreeMap<String, OldStanding>,
        }
        #[derive(Deserialize, Default, Debug)]
        struct OldStanding {
            #[serde(default)]
            after_rate: bool,
        }
        let home = vilago_core::test_support::scratch("holds-near-old");
        note_rates(
            &home,
            &install("claude"),
            &[rate("allowed_warning", "five_hour", Some(NOW + 600))],
            NOW,
        );
        let text = std::fs::read_to_string(home.join(FILE)).unwrap();
        assert!(text.contains("near"), "{text}");
        let old: Old = serde_json::from_str(&text).unwrap();
        assert!(!old.install["claude"].after_rate);
        let without: Refusals = serde_json::from_str(r#"{"install":{"claude":{}}}"#).unwrap();
        assert!(without
            .standing(Whose::Install, "claude")
            .unwrap()
            .near
            .is_empty());
    }

    /// **A store that cannot be written is said, not raised**, for near too.
    #[test]
    fn near_in_a_store_that_cannot_be_written_is_said_not_raised() {
        let home = vilago_core::test_support::scratch("holds-near-unwritable");
        std::fs::create_dir_all(home.join(FILE)).unwrap();
        note_rates(
            &home,
            &install("cc"),
            &[rate("allowed_warning", "five_hour", Some(NOW + 600))],
            NOW,
        );
        assert_eq!(near_until(&home, &install("cc"), NOW), None);
    }

    /// **The events a turn saw are handed up however the ask ends**
    /// (#2256 D9): on an early return too.
    #[test]
    fn what_a_turn_saw_is_handed_up_when_the_ask_ends() {
        let cell: Seen = Default::default();
        {
            let mut n = Noting {
                cell: Some(&cell),
                rates: Vec::new(),
            };
            n.rates.push(rate("allowed_warning", "five_hour", None));
            n.rates.push(rate("allowed", "seven_day", None));
        }
        assert_eq!(cell.lock().unwrap().len(), 2);
        drop(Noting {
            cell: None,
            rates: vec![rate("allowed", "x", None)],
        });
    }
}
