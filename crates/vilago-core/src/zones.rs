//! A person's time zone, and the wall clock a schedule is read against (#825).
//!
//! **Per person, by Yuki's ruling (2026-10-05).** One zone per install is wrong
//! for anybody not in the install owner's zone, and the docker install sets no
//! `TZ`, so "remind me at 9" landed at 09:00 UTC. A person's zone is an IANA
//! name (`America/Los_Angeles`), not an offset: an offset has no DST rules, so a
//! schedule read against `-07:00` fires an hour wrong for half the year.
//!
//! **Nothing in a message says what it is.** dc-core builds `Date` from
//! `DateTime<Utc>` and drops the offset on receipt, so the zone has to be told
//! -- by the person, through their agent (`set_time_zone`). MEASURED
//! 2026-10-05 that a webXDC app on the person's own device can read it from
//! `Intl`, which is the next way in; see the issue.
//!
//! **No zone stored is today's behaviour**, not an error: [`Wall::Machine`],
//! the harness's own clock. A person who never says keeps the schedules they
//! already have, firing exactly when they did.
//!
//! **`zones.json` is new, and only added to.** A build from before it never
//! opens the file, and a missing file is "nobody has said", so a rollback
//! loses nothing it knew about.

use crate::ids::HumanId;
use anyhow::{anyhow, bail, Result};
use chrono::TimeZone;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// A zone, as [`Zones::of`] and [`parse_zone`] return it, named here so a crate
/// that reads one needs no `chrono-tz` of its own.
pub type Tz = chrono_tz::Tz;

/// What one person's zone is, and how it came to be.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Zone {
    /// The IANA name, as `chrono_tz` spells it.
    pub tz: String,
    pub set_at: u64,
    /// **Who set it** (#863). Absent in a zone stored before this, which reads
    /// as `Said`: of the two, the one that is asked about rather than moved.
    #[serde(default)]
    pub source: Source,
    /// **A different zone a device has reported**, waiting to be reported again
    /// before anything changes (#863).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Pending>,
}

/// Where a stored zone came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The person told their agent (`set_time_zone`).
    #[default]
    Said,
    /// An app on their device reported it (`ZONE_REPORT`).
    Device,
}

/// A device's report of a zone other than the stored one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub tz: String,
    /// How many reports of it in a row.
    pub reports: u32,
    /// Whether the person was asked about it, so they are asked once.
    #[serde(default)]
    pub asked: bool,
}

/// **How many reports of the same different zone, in a row, before it counts**
/// (#863, Yuki 2026-10-06, option a). One report is a laptop opened in another
/// zone, or one device that never moved; the same zone twice in a row is the
/// person having moved. Two devices that disagree alternate, and never reach it.
pub const REPORTS_TO_MOVE: u32 = 2;

/// What a device's report did (#863), for the agent to say.
#[derive(Clone, Debug, PartialEq)]
pub enum Reported {
    /// A name this harness cannot read; nothing changed.
    Unreadable,
    /// The zone already stored; any waiting report is cleared.
    Same,
    /// The person had no zone; this one is stored.
    First { now: Tz },
    /// A different zone, remembered until it is reported again.
    Noted,
    /// A device-reported zone, replaced by this one.
    Moved { from: Tz, now: Tz },
    /// A zone the person set, which a device disagrees with: they are asked,
    /// and nothing changes until they answer.
    Ask { said: Tz, device: Tz },
    /// The same, already asked about.
    AlreadyAsked,
}

#[derive(Default, Serialize, Deserialize)]
struct Book {
    #[serde(default)]
    by_human: BTreeMap<String, Zone>,
}

/// The store, one per install: `zones.json` beside `schedules.jsonl`.
pub struct Zones {
    store: crate::json::Store<Book>,
}

impl Zones {
    pub fn open(root: &Path) -> Self {
        Self {
            store: crate::json::Store::new(root.join("zones.json")),
        }
    }

    /// The person's zone, or `None` if they have not said.
    ///
    /// **A stored name this build cannot read is `None`, not an error.** The
    /// scheduler asks on every tick for every schedule; a `?` here would let one
    /// bad entry stop every room's schedules, which `due` already refuses to do
    /// for one bad cron row.
    pub fn of(&self, who: &HumanId) -> Option<chrono_tz::Tz> {
        self.store
            .load()
            .by_human
            .get(&who.0)
            .and_then(|z| z.tz.parse().ok())
    }

    /// The clock `who`'s schedules are read against.
    pub fn wall_of(&self, who: &HumanId) -> Wall {
        self.of(who).map_or(Wall::Machine, Wall::Person)
    }

    /// [`wall_of`](Self::wall_of) for many people, reading the file ONCE.
    /// The scheduler asks for every live schedule on every tick; `wall_of`
    /// per schedule read and parsed `zones.json` each time (review of #843).
    pub fn walls(&self) -> impl Fn(&HumanId) -> Wall {
        let book = self.store.load();
        move |who| {
            book.by_human
                .get(&who.0)
                .and_then(|z| z.tz.parse().ok())
                .map_or(Wall::Machine, Wall::Person)
        }
    }

    /// **What the person's seat card is told** (#863): their stored zone, and
    /// whether they were already asked about a different one -- so the card
    /// stops sending once the question is out. `None` with no zone.
    pub fn card_view(&self, who: &HumanId) -> Option<(String, bool)> {
        self.store
            .load()
            .by_human
            .get(&who.0)
            .map(|z| (z.tz.clone(), z.pending.as_ref().is_some_and(|p| p.asked)))
    }

    /// Record the zone `who` said they are in. The name is checked before
    /// anything is written. What they say wins over any device (#863), and
    /// clears a device's waiting report.
    pub fn set(&self, who: &HumanId, name: &str, now: u64) -> Result<chrono_tz::Tz> {
        let tz = parse_zone(name)?;
        self.store.update(|b| {
            b.by_human.insert(
                who.0.clone(),
                Zone {
                    tz: tz.name().to_string(),
                    set_at: now,
                    source: Source::Said,
                    pending: None,
                },
            );
        })?;
        Ok(tz)
    }

    /// **A device reports `who` is in `name`** (#863, option a): stored at once
    /// when they had no zone; otherwise remembered until the same zone is
    /// reported [`REPORTS_TO_MOVE`] times in a row, and then either stored --
    /// over a zone a device set -- or asked about, once, over a zone they said.
    pub fn report(&self, who: &HumanId, name: &str, now: u64) -> Result<Reported> {
        let Ok(device) = parse_zone(name) else {
            return Ok(Reported::Unreadable);
        };
        let device_name = device.name().to_string();
        self.store.update(|b| {
            let Some(z) = b.by_human.get_mut(&who.0) else {
                b.by_human.insert(
                    who.0.clone(),
                    Zone {
                        tz: device_name.clone(),
                        set_at: now,
                        source: Source::Device,
                        pending: None,
                    },
                );
                return Reported::First { now: device };
            };
            if z.tz == device_name {
                z.pending = None;
                return Reported::Same;
            }
            let p = match z.pending.as_mut() {
                Some(p) if p.tz == device_name => {
                    p.reports += 1;
                    p
                }
                _ => z.pending.insert(Pending {
                    tz: device_name.clone(),
                    reports: 1,
                    asked: false,
                }),
            };
            if p.reports < REPORTS_TO_MOVE {
                return Reported::Noted;
            }
            // A stored name this build cannot read is replaced, whoever set it.
            let Ok(stored) = z.tz.parse::<Tz>() else {
                *z = Zone {
                    tz: device_name.clone(),
                    set_at: now,
                    source: Source::Device,
                    pending: None,
                };
                return Reported::First { now: device };
            };
            match z.source {
                Source::Device => {
                    *z = Zone {
                        tz: device_name.clone(),
                        set_at: now,
                        source: Source::Device,
                        pending: None,
                    };
                    Reported::Moved {
                        from: stored,
                        now: device,
                    }
                }
                Source::Said if p.asked => Reported::AlreadyAsked,
                Source::Said => {
                    p.asked = true;
                    Reported::Ask {
                        said: stored,
                        device,
                    }
                }
            }
        })
    }
}

/// An IANA zone name, or a refusal that says what to write instead.
///
/// **Abbreviations are refused.** `PST` names no rules and `CST` names three
/// different zones; `chrono_tz` happens to know a few of them as legacy links,
/// so they are refused by shape rather than left to whatever it accepts.
/// `UTC` is the one bare name that means exactly one thing.
pub fn parse_zone(name: &str) -> Result<chrono_tz::Tz> {
    let n = name.trim();
    if n.is_empty() {
        bail!("a time zone is required, as an IANA name like America/Los_Angeles");
    }
    // `chrono_tz` matches names case-sensitively; `utc` is unambiguous enough
    // to take as written.
    if n.eq_ignore_ascii_case("UTC") {
        return Ok(chrono_tz::UTC);
    }
    if !n.contains('/') {
        bail!(
            "{n:?} is not a time zone this harness stores. Use the IANA name for \
             where the person is, like America/Los_Angeles or Europe/Berlin: an \
             abbreviation like PST or CST names no daylight-saving rules, and \
             some name more than one zone."
        );
    }
    n.parse::<chrono_tz::Tz>().map_err(|_| {
        anyhow!(
            "{n:?} is not an IANA time zone name. Write one like \
             America/Los_Angeles or Europe/Berlin."
        )
    })
}

/// The wall clock a schedule is read against: its owner's, or the machine's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wall {
    /// The zone the person said they are in.
    Person(chrono_tz::Tz),
    /// Nobody has said: the harness's own clock, which is what every schedule
    /// was read against before #825.
    Machine,
}

impl Wall {
    /// [`crate::schedule::next_match`] on this clock.
    pub fn next_match(&self, sched: &crate::schedule::Cron, after: u64) -> Option<u64> {
        match self {
            Self::Person(tz) => crate::schedule::next_match(sched, after, tz),
            Self::Machine => crate::schedule::next_match(sched, after, &chrono::Local),
        }
    }

    /// [`crate::schedule::one_shot_time`] on this clock.
    pub fn one_shot_time(&self, sched: &crate::schedule::Cron, now: u64) -> Option<u64> {
        self.next_match(sched, now)
    }

    /// [`crate::schedule::fires_in_the_next_week`] on this clock.
    pub fn fires_in_the_next_week(&self, sched: &crate::schedule::Cron, now: u64) -> usize {
        match self {
            Self::Person(tz) => crate::schedule::fires_in_the_next_week(sched, now, tz),
            Self::Machine => crate::schedule::fires_in_the_next_week(sched, now, &chrono::Local),
        }
    }

    /// [`crate::schedule::shortest_gap`] on this clock (#1933).
    pub fn shortest_gap(&self, sched: &crate::schedule::Cron, now: u64) -> Option<u64> {
        match self {
            Self::Person(tz) => crate::schedule::shortest_gap(sched, now, tz),
            Self::Machine => crate::schedule::shortest_gap(sched, now, &chrono::Local),
        }
    }

    /// [`crate::schedule::Timing::next_after`] on this clock (#1045).
    pub fn next_timed(&self, timing: &crate::schedule::Timing, after: u64) -> Option<u64> {
        match self {
            Self::Person(tz) => timing.next_after(after, tz),
            Self::Machine => timing.next_after(after, &chrono::Local),
        }
    }

    /// **The timing the Board's editor opens job `s` with** (#1045): its
    /// own; a one-shot's day and time on this clock; or its cron's, when the
    /// editor can show it ([`crate::schedule::timing_of_cron`]), ending when
    /// it expires. `None` for one it can't.
    pub fn editor_timing(&self, s: &crate::schedule::Schedule) -> Option<crate::schedule::Timing> {
        if let Some(t) = &s.timing {
            return Some(t.clone());
        }
        if !s.recurring {
            let at = s.fire_at?;
            return Some(crate::schedule::Timing::Once {
                day: self.format(at, crate::task::DAY_FORMAT),
                at: self.format(at, "%H:%M"),
            });
        }
        let mut timing = crate::schedule::timing_of_cron(
            &s.cron,
            &self.format(s.created_at, crate::task::DAY_FORMAT),
        )?;
        // **An end an agent set** (j2's M1 on #1351) is the timing's last
        // day: the day `expires_at` falls in, or the day before when it falls
        // at the start of one. So a save of what was shown keeps it, and one
        // that ends before it was set isn't shown.
        if let Some(end) = s.expires_at {
            let last = self.format(end.saturating_sub(1), crate::task::DAY_FORMAT);
            match &mut timing {
                crate::schedule::Timing::Repeat { repeat, .. } => repeat.until = Some(last),
                crate::schedule::Timing::Hourly { until, .. } => *until = Some(last),
                crate::schedule::Timing::Once { .. } => {}
            }
            timing.check().ok()?;
        }
        Some(timing)
    }

    /// **The instant `day` starts on this clock** (#1045): when a job whose
    /// last day was the day before stops.
    pub fn start_of(&self, day: chrono::NaiveDate) -> Option<u64> {
        let midnight = day.and_time(chrono::NaiveTime::MIN);
        let at = match self {
            Self::Person(tz) => tz.from_local_datetime(&midnight).earliest()?.timestamp(),
            Self::Machine => chrono::Local
                .from_local_datetime(&midnight)
                .earliest()?
                .timestamp(),
        };
        u64::try_from(at).ok()
    }

    /// **A timing its person saved at `now`, with what it decides of the
    /// job, on this clock** (#1045): when a one-time job runs and when one
    /// that ends stops. Refused, with why, when it can't be kept or would
    /// never run.
    pub fn retimed(
        &self,
        timing: crate::schedule::Timing,
        now: u64,
    ) -> Result<crate::schedule::Retimed, String> {
        use crate::schedule::Timing;
        timing.check()?;
        let Some(first) = self.next_timed(&timing, now) else {
            return Err(match timing {
                Timing::Once { .. } => "that time has passed".into(),
                _ => "it would never run: its last day has passed".into(),
            });
        };
        let until = match &timing {
            Timing::Repeat { repeat, .. } => repeat.until.as_deref(),
            Timing::Hourly { until, .. } => until.as_deref(),
            Timing::Once { .. } => None,
        };
        let expires_at = match until.and_then(crate::schedule::day_of) {
            Some(last) => Some(
                last.succ_opt()
                    .and_then(|d| self.start_of(d))
                    .ok_or("its last day can't be read")?,
            ),
            None => None,
        };
        let fire_at = matches!(timing, Timing::Once { .. }).then_some(first);
        Ok(crate::schedule::Retimed {
            timing,
            fire_at,
            expires_at,
        })
    }

    /// **When job `s` next runs after `after`, on this clock** (#1045): a
    /// one-shot's `fire_at`, its timing's next, or its cron's next match;
    /// `Ok(None)` is never, and `Err` says why a cron this build can't read
    /// can't run.
    pub fn next_run(
        &self,
        s: &crate::schedule::Schedule,
        after: u64,
    ) -> Result<Option<u64>, String> {
        if !s.recurring {
            return Ok(s.fire_at);
        }
        if let Some(timing) = &s.timing {
            return Ok(self.next_timed(timing, after));
        }
        let parsed = crate::schedule::parse(&s.cron).map_err(|e| e.to_string())?;
        Ok(self.next_match(&parsed, after))
    }

    /// **The day it is at `now`, on this clock** (#1022 PR 4): what "today"
    /// and "tomorrow" mean for a person's Later. An instant the zone can't
    /// place falls back to UTC's day.
    pub fn today(&self, now: u64) -> chrono::NaiveDate {
        let local = match self {
            Self::Person(tz) => tz
                .timestamp_opt(now as i64, 0)
                .single()
                .map(|d| d.date_naive()),
            Self::Machine => chrono::Local
                .timestamp_opt(now as i64, 0)
                .single()
                .map(|d| d.date_naive()),
        };
        local.unwrap_or_else(|| {
            chrono::DateTime::from_timestamp(now as i64, 0)
                .unwrap_or_default()
                .date_naive()
        })
    }

    /// **An instant in `fmt`, on this clock** (#966): what a person reads in
    /// a message from the harness, outside any turn.
    pub fn format(&self, secs: u64, fmt: &str) -> String {
        let shown = match self {
            Self::Person(tz) => tz
                .timestamp_opt(secs as i64, 0)
                .single()
                .map(|d| d.format(fmt).to_string()),
            Self::Machine => chrono::Local
                .timestamp_opt(secs as i64, 0)
                .single()
                .map(|d| d.format(fmt).to_string()),
        };
        shown.unwrap_or_else(|| secs.to_string())
    }

    /// An instant as RFC3339 on this clock, so a person reads their own time.
    pub fn rfc3339(&self, secs: u64) -> String {
        let shown = match self {
            Self::Person(tz) => tz
                .timestamp_opt(secs as i64, 0)
                .single()
                .map(|d| d.to_rfc3339()),
            Self::Machine => chrono::Local
                .timestamp_opt(secs as i64, 0)
                .single()
                .map(|d| d.to_rfc3339()),
        };
        shown.unwrap_or_else(|| secs.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    /// **An instant in a person's own words, on their clock** (#966): an
    /// invite's end, said in their one-to-one.
    #[test]
    fn an_instant_is_formatted_on_its_persons_clock() {
        let fmt = "%a %-d %b %H:%M";
        let at = 1_790_086_400;
        assert_eq!(
            Wall::Person(parse_zone("UTC").unwrap()).format(at, fmt),
            "Tue 22 Sep 14:13"
        );
        assert_eq!(
            Wall::Person(parse_zone("Pacific/Auckland").unwrap()).format(at, fmt),
            "Wed 23 Sep 02:13"
        );
        assert!(!Wall::Machine.format(at, fmt).is_empty());
    }

    #[test]
    fn nobody_who_has_not_said_has_a_zone() {
        let z = Zones::open(&crate::test_support::scratch("vilagozones"));
        assert_eq!(z.of(&yuki()), None);
        assert_eq!(z.wall_of(&yuki()), Wall::Machine);
    }

    #[test]
    fn a_zone_said_is_a_zone_kept_and_only_for_that_person() {
        let d = crate::test_support::scratch("vilagozones");
        let z = Zones::open(&d);
        z.set(&yuki(), " America/Los_Angeles ", 1).unwrap();
        let again = Zones::open(&d);
        assert_eq!(again.of(&yuki()), Some(chrono_tz::America::Los_Angeles));
        assert_eq!(again.of(&HumanId("sam".into())), None);
        z.set(&yuki(), "Europe/Berlin", 2).unwrap();
        assert_eq!(again.of(&yuki()), Some(chrono_tz::Europe::Berlin));
    }

    #[test]
    fn an_abbreviation_or_a_made_up_name_is_refused_and_nothing_is_written() {
        let d = crate::test_support::scratch("vilagozones");
        let z = Zones::open(&d);
        for bad in ["", "PST", "CST", "EST5EDT", "Mars/Olympus_Mons", "-07:00"] {
            assert!(z.set(&yuki(), bad, 1).is_err(), "{bad:?} was accepted");
        }
        assert_eq!(z.of(&yuki()), None);
        assert!(!d.join("zones.json").exists(), "a refusal wrote the file");
        assert_eq!(parse_zone("utc").unwrap(), chrono_tz::UTC);
    }

    #[test]
    fn a_stored_name_this_build_cannot_read_is_no_zone_rather_than_an_error() {
        let d = crate::test_support::scratch("vilagozones");
        std::fs::write(
            d.join("zones.json"),
            r#"{"by_human":{"yuki":{"tz":"Not/AZone","set_at":1}}}"#,
        )
        .unwrap();
        assert_eq!(Zones::open(&d).wall_of(&yuki()), Wall::Machine);
    }

    fn tz(n: &str) -> Tz {
        n.parse().unwrap()
    }

    /// **The first report is stored; the same zone again is nothing.**
    #[test]
    fn a_first_report_is_stored_and_a_repeat_changes_nothing() {
        let z = Zones::open(&crate::test_support::scratch("zones-first"));
        assert_eq!(
            z.report(&yuki(), "Europe/Berlin", 1).unwrap(),
            Reported::First {
                now: tz("Europe/Berlin")
            }
        );
        assert_eq!(
            z.report(&yuki(), "Europe/Berlin", 2).unwrap(),
            Reported::Same
        );
        assert_eq!(
            z.report(&yuki(), "Not/AZone", 3).unwrap(),
            Reported::Unreadable
        );
    }

    /// **Over a zone a device set: the same new zone twice in a row moves it**,
    /// and one report alone does not.
    #[test]
    fn a_device_zone_moves_on_the_second_report_in_a_row() {
        let z = Zones::open(&crate::test_support::scratch("zones-move"));
        z.report(&yuki(), "America/Los_Angeles", 1).unwrap();
        assert_eq!(
            z.report(&yuki(), "Europe/Berlin", 2).unwrap(),
            Reported::Noted
        );
        assert_eq!(
            z.of(&yuki()),
            Some(tz("America/Los_Angeles")),
            "one report moved it"
        );
        assert_eq!(
            z.report(&yuki(), "Europe/Berlin", 3).unwrap(),
            Reported::Moved {
                from: tz("America/Los_Angeles"),
                now: tz("Europe/Berlin")
            }
        );
        assert_eq!(z.of(&yuki()), Some(tz("Europe/Berlin")));
    }

    /// **Two devices that disagree never move it** (#852's flip): A, B, A, B
    /// is never the same zone twice in a row.
    #[test]
    fn alternating_devices_never_move_the_zone() {
        let z = Zones::open(&crate::test_support::scratch("zones-flip"));
        z.report(&yuki(), "Europe/Berlin", 1).unwrap();
        for (n, at) in ["America/Los_Angeles", "Europe/Berlin"]
            .iter()
            .cycle()
            .take(6)
            .zip(2..)
        {
            let r = z.report(&yuki(), n, at).unwrap();
            assert!(matches!(r, Reported::Noted | Reported::Same), "{n}: {r:?}");
        }
        assert_eq!(z.of(&yuki()), Some(tz("Europe/Berlin")));
    }

    /// **Over a zone the person said: asked once, never moved by a device.**
    #[test]
    fn a_said_zone_is_asked_about_once_and_not_moved() {
        let z = Zones::open(&crate::test_support::scratch("zones-said"));
        z.set(&yuki(), "America/Los_Angeles", 1).unwrap();
        assert_eq!(
            z.report(&yuki(), "Europe/Berlin", 2).unwrap(),
            Reported::Noted
        );
        assert_eq!(
            z.report(&yuki(), "Europe/Berlin", 3).unwrap(),
            Reported::Ask {
                said: tz("America/Los_Angeles"),
                device: tz("Europe/Berlin")
            }
        );
        assert_eq!(
            z.report(&yuki(), "Europe/Berlin", 4).unwrap(),
            Reported::AlreadyAsked
        );
        assert_eq!(
            z.of(&yuki()),
            Some(tz("America/Los_Angeles")),
            "a device moved a said zone"
        );
        // Their answer is `set_time_zone`, which clears the waiting report.
        z.set(&yuki(), "Europe/Berlin", 5).unwrap();
        assert_eq!(
            z.report(&yuki(), "Europe/Berlin", 6).unwrap(),
            Reported::Same
        );
    }

    /// **A zone stored before #863 has no source, and reads as said.**
    #[test]
    fn a_zone_from_before_counts_as_said() {
        let d = crate::test_support::scratch("zones-old");
        std::fs::write(
            d.join("zones.json"),
            r#"{"by_human":{"yuki":{"tz":"America/Los_Angeles","set_at":1}}}"#,
        )
        .unwrap();
        let z = Zones::open(&d);
        z.report(&yuki(), "Europe/Berlin", 2).unwrap();
        assert!(matches!(
            z.report(&yuki(), "Europe/Berlin", 3).unwrap(),
            Reported::Ask { .. }
        ));
    }
}
