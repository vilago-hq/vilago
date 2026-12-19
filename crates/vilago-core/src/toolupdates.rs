//! **What the nightly tool update did** (#808): the nights it finished, each
//! version it moved a tool to, each one it could not, and each it pruned.
//!
//! A store of its own, `tool-updates.jsonl`, rather than new kinds in
//! `installs.jsonl`:
//! - a binary from before this reading an unknown kind there would fail on
//!   the whole store after a rollback, and that store gates every install;
//! - an `Installed` line carries a request and is announced to the room
//!   (`Installs::unannounced`), which a nightly update must not be.
//!
//! **It is also what #869's reinstall reads.** [`current_versions`] lays the
//! updates over `installs.jsonl`'s versions, so a tool whose files are lost is
//! put back at the version it was updated to, not the one first approved.

use crate::jsonl::{Appender, Seq};
use anyhow::Result;
use chrono::{DateTime, NaiveDate, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The window opens at 03:15 local time...
///
/// **A quarter hour after the deploy window opens** (deploy, 2026-10-07):
/// Yuki's 03:00 (2026-10-05) was meant to come after any deploy, and the
/// up-10-minutes rule only holds that when a deploy has just restarted the
/// process. On #808's first live night home had been up since the evening, so
/// the update was due at 03:00:02 and the 03:00 deploy, finding it running,
/// waited behind it.
pub const WINDOW_OPENS: (u32, u32) = (3, 15);
/// ...and closes at 04:30, not inclusive.
pub const WINDOW_CLOSES: (u32, u32) = (4, 30);
/// **The zone the window is read in.** America/Los_Angeles, so it follows DST
/// (Yuki, 2026-10-05). The container's own clock is UTC.
pub const WINDOW_ZONE: &str = "America/Los_Angeles";
/// **How long the process must have been up**, so a 03:00 deploy finishes
/// before the update starts. Read on the update's side alone: a deploy
/// restarts the container, and a new process waits this long.
pub const UP_AT_LEAST_SECS: i64 = 600;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// The night's update finished: every tool was looked at. `night` is the
    /// local date it ran for, `YYYY-MM-DD` in [`WINDOW_ZONE`].
    Ran { night: String },
    /// A tool was moved from `from` to `to`, and `to` passed its check.
    Updated {
        tool: String,
        from: String,
        to: String,
        /// **The sha256 of the binary `to` was checked by** (#2025), so a
        /// release whose binary changed is seen, and the mxr the harness
        /// runs is the one checked (`captools`). Absent in a record from
        /// before, and where none could be read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
    },
    /// A tool could not be moved to `to`, and why. It stays on `from`.
    Failed {
        tool: String,
        from: String,
        to: String,
        reason: String,
        /// **`to` installed and failed its check** (#1233's review, N5): it
        /// isn't fetched, checked and reported again. One that couldn't be
        /// installed, or found no room, may not fail again, and is retried.
        /// Absent in a record from before, so read as not.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        checked: bool,
        /// The sha256 of the binary that failed its check, where there was
        /// one (#2025).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
    },
    /// A version older than the newest two was uninstalled.
    Pruned { tool: String, version: String },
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

pub struct ToolUpdates {
    entries: Appender<Entry>,
}

impl ToolUpdates {
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Appender::new(root.join("tool-updates.jsonl")),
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

    /// Whether the update already finished for `night`.
    pub fn ran(&self, night: &str) -> Result<bool> {
        Ok(self
            .read_all()?
            .iter()
            .any(|e| matches!(&e.kind, Kind::Ran { night: n } if n == night)))
    }
}

/// **The local night whose window `now` is in**, or `None` outside it.
///
/// 03:15 to 04:30 in `zone`. In America/Los_Angeles, DST changes at 02:00,
/// so 03:15 exists on every night and is never repeated.
pub fn night_of(now: DateTime<Utc>, zone: chrono_tz::Tz) -> Option<NaiveDate> {
    let local = now.with_timezone(&zone);
    let minutes = local.hour() * 60 + local.minute();
    let opens = WINDOW_OPENS.0 * 60 + WINDOW_OPENS.1;
    let closes = WINDOW_CLOSES.0 * 60 + WINDOW_CLOSES.1;
    (opens..closes)
        .contains(&minutes)
        .then(|| local.date_naive())
}

/// **Whether the update is due now**: in the window, not yet run for this
/// night, and the process up for [`UP_AT_LEAST_SECS`]. The night, when it is.
pub fn due(
    now: DateTime<Utc>,
    zone: chrono_tz::Tz,
    up_since: DateTime<Utc>,
    ran: impl Fn(&str) -> bool,
) -> Option<String> {
    let night = night_of(now, zone)?.format("%Y-%m-%d").to_string();
    if ran(&night) || (now - up_since).num_seconds() < UP_AT_LEAST_SECS {
        return None;
    }
    Some(night)
}

/// **Each tool at the version it is on now, as recorded**: `installs.jsonl`'s
/// `(tool, version, at)` with every later [`Kind::Updated`] laid over it.
/// Later by time, so a person approving a tool again after an update wins.
/// A tool updated but never recorded in `installed` (claude, codex) is not
/// added: those are not put back by #869's reinstall, `ensure` fetches them.
pub fn current_versions(
    installed: &[(String, String, u64)],
    updates: &[Entry],
) -> Vec<(String, String)> {
    installed
        .iter()
        .map(|(tool, version, at)| {
            let later = updates
                .iter()
                .filter(|e| e.at >= *at)
                .filter_map(|e| match &e.kind {
                    Kind::Updated { tool: t, to, .. } if t == tool => Some((e.seq, to)),
                    _ => None,
                })
                .max_by_key(|(seq, _)| *seq)
                .map(|(_, to)| to.clone());
            (tool.clone(), later.unwrap_or_else(|| version.clone()))
        })
        .collect()
}

/// **The sha256 the update recorded for `tool` at `version`** (#2025): the
/// last [`Kind::Updated`] to it that carried one. What `captools` runs a
/// newer mxr by: one with none recorded was never checked. **None once it
/// has failed since** (#2045): a checked failure recorded after it -- mail's
/// reader couldn't run on it -- unless it was checked again after that.
pub fn checked_sha256(updates: &[Entry], tool: &str, version: &str) -> Option<String> {
    updates
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            Kind::Updated {
                tool: t,
                to,
                sha256: Some(sha),
                ..
            } if t == tool && to == version => Some(Some(sha.clone())),
            Kind::Failed {
                tool: t,
                to,
                checked: true,
                ..
            } if t == tool && to == version => Some(None),
            _ => None,
        })
        .flatten()
}

/// **The versions of `tool` to prune**: every version the update moved
/// `tool` away from, except the two it keeps -- `current` and the one it was
/// updated from -- and those already pruned. Only versions this update
/// installed or left are ever touched; anything installed some other way is
/// not.
pub fn to_prune(tool: &str, current: &str, updates: &[Entry]) -> Vec<String> {
    let mut previous: Option<&str> = None;
    let mut seen: Vec<&str> = Vec::new();
    let mut pruned: Vec<&str> = Vec::new();
    for e in updates {
        match &e.kind {
            Kind::Updated {
                tool: t, from, to, ..
            } if t == tool => {
                if to == current {
                    previous = Some(from);
                }
                for v in [from.as_str(), to.as_str()] {
                    if !seen.contains(&v) {
                        seen.push(v);
                    }
                }
            }
            Kind::Pruned { tool: t, version } if t == tool => pruned.push(version),
            _ => {}
        }
    }
    seen.into_iter()
        .filter(|v| *v != current && Some(*v) != previous && !pruned.contains(v))
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn la() -> chrono_tz::Tz {
        crate::zones::parse_zone(WINDOW_ZONE).unwrap()
    }

    /// **A failure recorded before `checked` reads as not checked** (#1233's
    /// review, N5), so its version is tried again as it was; and one not
    /// checked is written as before, with no `checked` at all.
    #[test]
    fn a_failure_from_before_reads_as_not_checked() {
        let old =
            r#"{"kind":"failed","tool":"codex","from":"0.164.0","to":"0.165.0","reason":"x"}"#;
        assert!(matches!(
            serde_json::from_str::<Kind>(old).unwrap(),
            Kind::Failed { checked: false, .. }
        ));
        let unchecked = Kind::Failed {
            tool: "codex".into(),
            from: "0.164.0".into(),
            to: "0.165.0".into(),
            reason: "x".into(),
            checked: false,
            sha256: None,
        };
        assert_eq!(serde_json::to_string(&unchecked).unwrap(), old);
        let checked = Kind::Failed {
            tool: "codex".into(),
            from: "0.164.0".into(),
            to: "0.165.0".into(),
            reason: "x".into(),
            checked: true,
            sha256: None,
        };
        assert!(serde_json::to_string(&checked)
            .unwrap()
            .contains(r#""checked":true"#));
    }

    /// A UTC instant for a wall-clock time in Los Angeles.
    fn at_la(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        la().with_ymd_and_hms(y, mo, d, h, mi, 0)
            .single()
            .unwrap()
            .with_timezone(&Utc)
    }

    /// **03:15, not 03:00** (deploy, 2026-10-07, #808's first live night):
    /// home had been up since the evening, so at 03:00 the update was due
    /// at once, started 13 s before the 03:00 deploy window's check, and held
    /// the deploy off. The deploy has the first quarter hour to itself.
    #[test]
    fn the_window_is_quarter_past_three_to_half_past_four_local() {
        assert_eq!(night_of(at_la(2026, 10, 7, 2, 59), la()), None);
        assert_eq!(
            night_of(at_la(2026, 10, 7, 3, 0), la()),
            None,
            "the deploy's"
        );
        assert_eq!(
            night_of(at_la(2026, 10, 7, 3, 14), la()),
            None,
            "the deploy's"
        );
        assert_eq!(
            night_of(at_la(2026, 10, 7, 3, 15), la()),
            NaiveDate::from_ymd_opt(2026, 10, 7)
        );
        assert!(night_of(at_la(2026, 10, 7, 4, 29), la()).is_some());
        assert_eq!(night_of(at_la(2026, 10, 7, 4, 30), la()), None);
    }

    /// **DST**: on 2026-11-01 the clocks go back at 02:00, and 03:00 is
    /// still one instant, in PST. On 2026-03-08 they go forward at 02:00, and
    /// 03:00 PDT is the first hour after. Either way the night is the date.
    #[test]
    fn the_window_follows_daylight_saving() {
        let back = Utc.with_ymd_and_hms(2026, 11, 1, 11, 15, 0).unwrap(); // 03:15 PST
        assert_eq!(night_of(back, la()), NaiveDate::from_ymd_opt(2026, 11, 1));
        let summer = Utc.with_ymd_and_hms(2026, 10, 7, 10, 15, 0).unwrap(); // 03:15 PDT
        assert_eq!(night_of(summer, la()), NaiveDate::from_ymd_opt(2026, 10, 7));
        let winter_same_utc = Utc.with_ymd_and_hms(2026, 12, 7, 10, 15, 0).unwrap(); // 02:15 PST
        assert_eq!(
            night_of(winter_same_utc, la()),
            None,
            "an hour early in winter"
        );
    }

    #[test]
    fn it_is_due_once_a_night_and_after_a_deploy_settles() {
        let long_up = at_la(2026, 10, 6, 21, 19);
        assert_eq!(
            due(at_la(2026, 10, 7, 3, 0), la(), long_up, |_| false),
            None,
            "up all evening, and still the deploy's quarter hour"
        );
        let now = at_la(2026, 10, 7, 3, 15);
        assert_eq!(
            due(now, la(), long_up, |_| false).as_deref(),
            Some("2026-10-07")
        );
        assert_eq!(due(now, la(), long_up, |n| n == "2026-10-07"), None, "ran");
        let deployed = at_la(2026, 10, 7, 3, 8);
        assert_eq!(due(now, la(), deployed, |_| false), None, "up 7 minutes");
        let later = at_la(2026, 10, 7, 3, 18);
        assert!(due(later, la(), deployed, |_| false).is_some(), "up 10");
    }

    fn e(seq: u64, at: u64, kind: Kind) -> Entry {
        Entry { seq, at, kind }
    }

    fn updated(tool: &str, from: &str, to: &str) -> Kind {
        Kind::Updated {
            tool: tool.into(),
            from: from.into(),
            to: to.into(),
            sha256: None,
        }
    }

    /// **The sha256 a version was checked by is read back** (#2025), its
    /// last record's; a record from before, with none, reads as unchecked,
    /// and is written as before.
    #[test]
    fn a_versions_checked_sha256_is_its_last_records() {
        let old = r#"{"kind":"updated","tool":"mxr","from":"1","to":"2"}"#;
        let k: Kind = serde_json::from_str(old).unwrap();
        assert_eq!(k, updated("mxr", "1", "2"));
        assert_eq!(serde_json::to_string(&k).unwrap(), old);
        let with = |sha: &str| Kind::Updated {
            tool: "mxr".into(),
            from: "1".into(),
            to: "2".into(),
            sha256: Some(sha.into()),
        };
        let updates = vec![
            e(1, 1, with("aa")),
            e(2, 2, updated("mxr", "2", "3")),
            e(3, 3, with("bb")),
            e(4, 4, updated("other", "1", "2")),
        ];
        assert_eq!(checked_sha256(&updates, "mxr", "2").as_deref(), Some("bb"));
        assert_eq!(checked_sha256(&updates, "mxr", "3"), None, "none recorded");
        assert_eq!(checked_sha256(&updates, "other", "2"), None);
        // Failed since (#2045): none, till it's checked again.
        let failed = Kind::Failed {
            tool: "mxr".into(),
            from: "1".into(),
            to: "2".into(),
            reason: "mail's reader couldn't run on it".into(),
            checked: true,
            sha256: Some("bb".into()),
        };
        let mut since = updates.clone();
        since.push(e(5, 5, failed));
        assert_eq!(checked_sha256(&since, "mxr", "2"), None);
        since.push(e(6, 6, with("cc")));
        assert_eq!(checked_sha256(&since, "mxr", "2").as_deref(), Some("cc"));
        assert!(serde_json::to_string(&with("bb"))
            .unwrap()
            .contains(r#""sha256":"bb""#));
    }

    /// **#869's reinstall puts back the updated version**, and a person
    /// approving the tool again after the update wins.
    #[test]
    fn the_current_version_is_the_latest_record_of_either_store() {
        let installed = vec![
            ("go".to_string(), "1.27.0".to_string(), 100),
            ("gh".to_string(), "2.80.0".to_string(), 100),
        ];
        let updates = vec![
            e(1, 200, updated("go", "1.27.0", "1.27.1")),
            e(2, 300, updated("go", "1.27.1", "1.27.2")),
        ];
        assert_eq!(
            current_versions(&installed, &updates),
            [
                ("go".to_string(), "1.27.2".to_string()),
                ("gh".to_string(), "2.80.0".to_string())
            ]
        );
        let again = vec![("go".to_string(), "1.26.5".to_string(), 400)];
        assert_eq!(
            current_versions(&again, &updates),
            [("go".to_string(), "1.26.5".to_string())],
            "approved again after the update"
        );
    }

    #[test]
    fn prune_keeps_the_current_and_the_previous() {
        let updates = vec![
            e(1, 1, updated("claude", "2.1.287", "2.1.288")),
            e(2, 2, updated("codex", "0.155.1", "0.156.0")),
            e(3, 3, updated("claude", "2.1.288", "2.1.289")),
        ];
        assert_eq!(to_prune("claude", "2.1.289", &updates), ["2.1.287"]);
        assert!(to_prune("codex", "0.156.0", &updates).is_empty());
        let mut done = updates.clone();
        done.push(e(
            4,
            4,
            Kind::Pruned {
                tool: "claude".into(),
                version: "2.1.287".into(),
            },
        ));
        assert!(to_prune("claude", "2.1.289", &done).is_empty(), "once");
    }

    #[test]
    fn the_store_says_which_nights_ran() {
        let d = crate::test_support::scratch("tool-updates-store");
        let s = ToolUpdates::open(&d).unwrap();
        assert!(!s.ran("2026-10-07").unwrap());
        s.record(Kind::Ran {
            night: "2026-10-07".into(),
        })
        .unwrap();
        assert!(s.ran("2026-10-07").unwrap());
        assert!(!s.ran("2026-10-08").unwrap());
        let line = std::fs::read_to_string(s.path()).unwrap();
        assert!(line.contains("\"kind\":\"ran\""), "{line}");
    }
}
