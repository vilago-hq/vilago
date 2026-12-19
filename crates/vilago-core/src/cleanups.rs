//! **What the nightly build cleanup did** (LLD
//! `docs/designs/2026-10-20-build-cleanup-lld.md`, #1139): the nights it
//! finished, and whether each was a dry run. And **when it's due**.
//!
//! **A store of its own**, `build-cleanups.jsonl`, rather than a new kind in
//! `tool-updates.jsonl`, so each record holds its own kinds and neither
//! reader needs the other's. A new kind there would have done too: an older
//! binary skips a line it can't read (`jsonl::read_file`), and fails a file
//! only when no line of it reads (#1139's deferred minors, 5).

use crate::jsonl::{Appender, Seq};
use crate::toolupdates::{UP_AT_LEAST_SECS, WINDOW_CLOSES, WINDOW_OPENS};
use anyhow::Result;
use chrono::{DateTime, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// **The cleanup stops at 05:30** local time, not inclusive: a child still
/// deleting then is stopped.
pub const ENDS: (u32, u32) = (5, 30);

/// **How long a build folder must be untouched** before it goes (Yuki,
/// 2026-10-20).
pub const UNTOUCHED_DAYS: u64 = 7;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// Every agent's and room's folder was looked at for `night`, the local
    /// date in the tool update's zone. `dry_run`: nothing was deleted.
    /// `failed`: places whose child couldn't clean them (the final review,
    /// I2); a dry night with any isn't the dry run.
    Ran {
        night: String,
        dry_run: bool,
        #[serde(default)]
        failed: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    pub at: u64,
    #[serde(flatten)]
    pub kind: Kind,
}

impl Seq for Entry {
    fn seq(&self) -> u64 {
        self.seq
    }
}

pub struct Cleanups {
    entries: Appender<Entry>,
}

impl Cleanups {
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Appender::new(root.join("build-cleanups.jsonl")),
        })
    }

    pub fn path(&self) -> PathBuf {
        self.entries.path().to_path_buf()
    }

    pub fn record(&self, kind: Kind) -> Result<Entry> {
        let at = crate::now();
        self.entries.append(|seq| Entry { seq, at, kind })
    }

    pub fn read_all(&self) -> Result<Vec<Entry>> {
        self.entries.read_all()
    }

    /// Whether the cleanup already finished for `night`.
    pub fn ran(&self, night: &str) -> Result<bool> {
        Ok(self
            .read_all()?
            .iter()
            .any(|e| matches!(&e.kind, Kind::Ran { night: n, .. } if n == night)))
    }

    /// **Tonight is a dry run until one has looked at every place** (Yuki,
    /// 2026-10-20; the final review, I2): the first deletes nothing and
    /// logs what it would. A dry night where a place couldn't be cleaned --
    /// a child that couldn't confine itself, say -- doesn't count, so the
    /// first deleting night always follows one that listed every place.
    pub fn dry_tonight(&self) -> Result<bool> {
        Ok(!self.read_all()?.iter().any(|e| {
            matches!(
                e.kind,
                Kind::Ran { dry_run: false, .. } | Kind::Ran { failed: 0, .. }
            )
        }))
    }
}

/// Minutes since local midnight.
fn minutes((h, m): (u32, u32)) -> u32 {
    h * 60 + m
}

/// **Whether the cleanup is due now**, and the night it's for: from 03:15
/// once that night's tool update has run (`update_ran`), or from 04:30 when
/// its window closed without it, until [`ENDS`]; not yet run for the night
/// (`ran`); and the process up [`UP_AT_LEAST_SECS`], so a deploy settles
/// first.
pub fn due(
    now: DateTime<Utc>,
    zone: chrono_tz::Tz,
    up_since: DateTime<Utc>,
    update_ran: impl Fn(&str) -> bool,
    ran: impl Fn(&str) -> bool,
) -> Option<String> {
    let local = now.with_timezone(&zone);
    let m = local.hour() * 60 + local.minute();
    if !(minutes(WINDOW_OPENS)..minutes(ENDS)).contains(&m) {
        return None;
    }
    let night = local.date_naive().format("%Y-%m-%d").to_string();
    if m < minutes(WINDOW_CLOSES) && !update_ran(&night) {
        return None;
    }
    if ran(&night) || (now - up_since).num_seconds() < UP_AT_LEAST_SECS {
        return None;
    }
    Some(night)
}

/// **When tonight's cleanup must stop**: [`ENDS`] on `now`'s local date.
/// DST changes at 02:00 in America/Los_Angeles, so 05:30 is one instant
/// every night.
pub fn ends_at(now: DateTime<Utc>, zone: chrono_tz::Tz) -> Option<DateTime<Utc>> {
    now.with_timezone(&zone)
        .date_naive()
        .and_hms_opt(ENDS.0, ENDS.1, 0)?
        .and_local_timezone(zone)
        .single()
        .map(|t| t.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn la() -> chrono_tz::Tz {
        crate::zones::parse_zone(crate::toolupdates::WINDOW_ZONE).unwrap()
    }

    /// A UTC instant for a wall-clock time in Los Angeles.
    fn at_la(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        la().with_ymd_and_hms(y, mo, d, h, mi, 0)
            .single()
            .unwrap()
            .with_timezone(&Utc)
    }

    /// **After tonight's tool update, or from 04:30 without it, until
    /// 05:30**: the deploy has 03:00 to itself, and the update goes first.
    #[test]
    fn it_is_due_after_the_update_or_from_half_past_four_until_half_past_five() {
        let up = at_la(2026, 10, 20, 21, 0);
        let updated = |n: &str| n == "2026-10-21";
        let not = |_: &str| false;
        assert_eq!(
            due(at_la(2026, 10, 21, 3, 14), la(), up, updated, not),
            None,
            "the deploy's quarter hour"
        );
        assert_eq!(
            due(at_la(2026, 10, 21, 3, 15), la(), up, not, not),
            None,
            "the update hasn't run"
        );
        assert_eq!(
            due(at_la(2026, 10, 21, 3, 40), la(), up, updated, not).as_deref(),
            Some("2026-10-21"),
            "after the update"
        );
        assert_eq!(
            due(at_la(2026, 10, 21, 4, 29), la(), up, not, not),
            None,
            "the update's window is open"
        );
        assert_eq!(
            due(at_la(2026, 10, 21, 4, 30), la(), up, not, not).as_deref(),
            Some("2026-10-21"),
            "its window closed without it"
        );
        assert!(due(at_la(2026, 10, 21, 5, 29), la(), up, not, not).is_some());
        assert_eq!(
            due(at_la(2026, 10, 21, 5, 30), la(), up, updated, not),
            None,
            "05:30"
        );
    }

    #[test]
    fn it_is_due_once_a_night_and_after_a_deploy_settles() {
        let up = at_la(2026, 10, 20, 21, 0);
        let now = at_la(2026, 10, 21, 4, 40);
        let not = |_: &str| false;
        assert_eq!(
            due(now, la(), up, not, |n| n == "2026-10-21"),
            None,
            "ran tonight"
        );
        assert!(
            due(now, la(), up, not, |n| n == "2026-10-20").is_some(),
            "last night's doesn't count"
        );
        let deployed = at_la(2026, 10, 21, 4, 35);
        assert_eq!(due(now, la(), deployed, not, not), None, "up 5 minutes");
    }

    /// **05:30 local, summer and winter**: DST changes at 02:00, so it is
    /// one instant every night.
    #[test]
    fn it_stops_at_half_past_five_local() {
        assert_eq!(
            ends_at(at_la(2026, 10, 21, 4, 40), la()),
            Some(at_la(2026, 10, 21, 5, 30))
        );
        assert_eq!(
            ends_at(at_la(2026, 12, 7, 4, 40), la()),
            Some(at_la(2026, 12, 7, 5, 30))
        );
    }

    /// **The first night is a dry run** (Yuki, 2026-10-20), and only the
    /// first.
    #[test]
    fn the_first_night_is_a_dry_run_and_the_store_says_which_nights_ran() {
        let d = crate::test_support::scratch("build-cleanups-store");
        let s = Cleanups::open(&d).unwrap();
        assert!(s.dry_tonight().unwrap());
        assert!(!s.ran("2026-10-21").unwrap());
        s.record(Kind::Ran {
            night: "2026-10-21".into(),
            dry_run: true,
            failed: 0,
        })
        .unwrap();
        assert!(!s.dry_tonight().unwrap());
        assert!(s.ran("2026-10-21").unwrap());
        assert!(!s.ran("2026-10-22").unwrap());
        let line = std::fs::read_to_string(s.path()).unwrap();
        assert!(
            line.contains("\"kind\":\"ran\"") && line.contains("\"dry_run\":true"),
            "{line}"
        );
        assert!(s.path().ends_with("build-cleanups.jsonl"));
    }

    /// **A dry night where a place couldn't be cleaned isn't the dry run**
    /// (the final review, I2): a child that couldn't confine itself listed
    /// nothing, so the next night is dry again.
    #[test]
    fn a_dry_night_with_a_failed_place_is_not_the_dry_run() {
        let s = Cleanups::open(&crate::test_support::scratch("build-cleanups-failed")).unwrap();
        s.record(Kind::Ran {
            night: "2026-10-21".into(),
            dry_run: true,
            failed: 2,
        })
        .unwrap();
        assert!(s.dry_tonight().unwrap(), "two places listed nothing");
        s.record(Kind::Ran {
            night: "2026-10-22".into(),
            dry_run: true,
            failed: 0,
        })
        .unwrap();
        assert!(!s.dry_tonight().unwrap());
    }
}
