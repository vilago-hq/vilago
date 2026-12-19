//! **The founder's Make visitor requests** (#971 §2.3): what a tap on the
//! People tab asked, waiting for the loop -- which alone writes the registry
//! -- to check it again and make them a visitor, or refuse. `visitrequests.jsonl`,
//! after `grouprequests.jsonl`'s shape.
//!
//! A request is `Asked`, then `Done` or `Refused`, once; a request id the card
//! made is asked once however often the tap is read.

use crate::jsonl::{Appender, Seq};
use crate::HumanId;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One line of `visitrequests.jsonl`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Line {
    /// The founder asked, on the seat card `msg` on `account`, that `key`
    /// be made a visitor of the group `group`. `request` is the card's id.
    Asked {
        seq: u64,
        at: u64,
        founder: HumanId,
        group: String,
        key: String,
        account: u32,
        msg: u32,
        request: String,
    },
    /// Made a visitor, and what the card was told.
    Done {
        seq: u64,
        at: u64,
        asked: u64,
        said: String,
    },
    /// Not made a visitor, and why.
    Refused {
        seq: u64,
        at: u64,
        asked: u64,
        why: String,
    },
    /// **A request ended long enough ago that only its id is kept**
    /// ([`VisitRequests::compact`]): the same tap read again is still
    /// refused, and the rest is let go. `seq` is the request's own.
    Seen { seq: u64, request: String },
}

impl Seq for Line {
    fn seq(&self) -> u64 {
        match self {
            Line::Asked { seq, .. }
            | Line::Done { seq, .. }
            | Line::Refused { seq, .. }
            | Line::Seen { seq, .. } => *seq,
        }
    }
}

/// A request still waiting for the loop.
#[derive(Clone, Debug, PartialEq)]
pub struct VisitRequest {
    pub seq: u64,
    /// When it was asked.
    pub at: u64,
    pub founder: HumanId,
    pub group: String,
    pub key: String,
    pub account: u32,
    pub msg: u32,
    pub request: String,
}

#[derive(Debug)]
struct Taken(String);

impl std::fmt::Display for Taken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "request {} is already recorded", self.0)
    }
}

impl std::error::Error for Taken {}

/// Whether `e` is [`VisitRequests::ask`] refusing a request id already
/// recorded, rather than a failure to record it.
pub fn is_taken(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Taken>().is_some()
}

pub struct VisitRequests {
    entries: Appender<Line>,
}

impl VisitRequests {
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Appender::new(root.join("visitrequests.jsonl")),
        })
    }

    /// Record the founder's request; refused, with nothing written, for a
    /// card request id already recorded.
    #[allow(clippy::too_many_arguments)]
    pub fn ask(
        &self,
        founder: &HumanId,
        group: &str,
        key: &str,
        account: u32,
        msg: u32,
        request: &str,
    ) -> Result<u64> {
        let at = crate::now();
        let added = self.entries.update(|all, seq| {
            if all.iter().any(|l| {
                matches!(l, Line::Asked { request: r, .. } | Line::Seen { request: r, .. } if r == request)
            })
            {
                return Err(Taken(request.to_string()).into());
            }
            Ok(Line::Asked {
                seq,
                at,
                founder: founder.clone(),
                group: group.to_string(),
                key: key.to_string(),
                account,
                msg,
                request: request.to_string(),
            })
        })?;
        Ok(added.seq())
    }

    /// The requests neither done nor refused, oldest first.
    pub fn pending(&self) -> Result<Vec<VisitRequest>> {
        let all = self.entries.read_all()?;
        let ended: std::collections::BTreeSet<u64> = all
            .iter()
            .filter_map(|l| match l {
                Line::Done { asked, .. } | Line::Refused { asked, .. } => Some(*asked),
                Line::Asked { .. } | Line::Seen { .. } => None,
            })
            .collect();
        Ok(all
            .into_iter()
            .filter_map(|l| match l {
                Line::Asked {
                    seq,
                    at,
                    founder,
                    group,
                    key,
                    account,
                    msg,
                    request,
                } if !ended.contains(&seq) => Some(VisitRequest {
                    seq,
                    at,
                    founder,
                    group,
                    key,
                    account,
                    msg,
                    request,
                }),
                _ => None,
            })
            .collect())
    }

    /// Request `asked` made them a visitor; `said` is what the card was told.
    pub fn done(&self, asked: u64, said: &str) -> Result<()> {
        let at = crate::now();
        self.entries.append(|seq| Line::Done {
            seq,
            at,
            asked,
            said: said.to_string(),
        })?;
        Ok(())
    }

    /// **Whether anyone asked to make a visitor of `group` at or after `t`**
    /// (#971 R3b), whatever came of it: what tells a turn that began at `t`
    /// that a visitor may have arrived while it ran. Every visitor is made
    /// from a request (`visiting::make_visitor`). A request let go to its id
    /// alone is older than any turn still running.
    pub fn asked_since(&self, group: &str, t: u64) -> Result<bool> {
        Ok(self
            .entries
            .read_all()?
            .iter()
            .any(|l| matches!(l, Line::Asked { group: g, at, .. } if g == group && *at >= t)))
    }

    /// The file it is kept in.
    pub fn path(&self) -> &Path {
        self.entries.path()
    }

    /// **The file set aside, when this build can read none of it** (#971
    /// F-f; Yuki, 2026-10-24): every reader counts such a file as a visitor in
    /// every group (`visitor_here_in`). Where it went, or `None` when it reads.
    pub fn set_aside_unreadable(&self) -> Result<Option<std::path::PathBuf>> {
        let to = self
            .path()
            .with_file_name(format!("visitrequests.jsonl.unreadable-{}", crate::now()));
        Ok(self.entries.set_aside_unreadable(&to)?.then_some(to))
    }

    /// **Ended requests let go but for their ids** (deploy's reviews of
    /// #1173 and #1184): once more than `keep_whole + slack` have ended whole,
    /// all but the `keep_whole` newest become a [`Line::Seen`] each, so the
    /// same tap read again -- after a card's cursor was lost -- is still
    /// refused ([`Self::ask`]). Pending requests stay whole, and so does the
    /// newest line, which the next sequence number is read from. One rewrite
    /// under the writers' lock: a crash leaves the old file or the new one.
    /// `false` when there was nothing to let go.
    pub fn compact(&self, keep_whole: usize, slack: usize) -> Result<bool> {
        let keep_whole = keep_whole.max(1);
        // **Each request once, where it last ended** (deploy's review of
        // #1186, 2): one with two end lines would take two places, and the
        // newest-ended could be let go.
        let ended = |all: &[Line]| -> Vec<u64> {
            let mut order: Vec<u64> = Vec::new();
            for l in all {
                if let Line::Done { asked, .. } | Line::Refused { asked, .. } = l {
                    order.retain(|a| a != asked);
                    order.push(*asked);
                }
            }
            order
        };
        if ended(&self.entries.read_all()?).len() <= keep_whole + slack {
            return Ok(false);
        }
        self.entries.rewrite(|all, _| {
            let order = ended(&all);
            if order.len() <= keep_whole {
                return Ok((all, false));
            }
            let slim: std::collections::BTreeSet<u64> =
                order[..order.len() - keep_whole].iter().copied().collect();
            // **The newest line stays** (deploy's review of #1185, 2): the
            // next sequence number is read from it, even when it is a second
            // end of a request let go.
            let top = all.iter().map(Seq::seq).max().unwrap_or(0);
            let kept = all
                .into_iter()
                .filter_map(|l| match l {
                    Line::Asked { seq, request, .. } if slim.contains(&seq) => {
                        Some(Line::Seen { seq, request })
                    }
                    Line::Done { seq, asked, .. } | Line::Refused { seq, asked, .. }
                        if slim.contains(&asked) && seq != top =>
                    {
                        None
                    }
                    other => Some(other),
                })
                .collect();
            Ok((kept, true))
        })
    }

    /// Request `asked` was refused, for `why`.
    pub fn refused(&self, asked: u64, why: &str) -> Result<()> {
        let at = crate::now();
        self.entries.append(|seq| Line::Refused {
            seq,
            at,
            asked,
            why: why.to_string(),
        })?;
        Ok(())
    }
}

/// The groups holding visitor records, and whether any is a record this
/// build can't read.
pub type LiveVisitorsOf = (std::collections::BTreeSet<String>, bool);

/// **The visitor records of one version of `state.json`** (#1199's review,
/// F4; #1697): the groups that hold one, and whether it holds any record this
/// build can't read -- a `visitors_unread` entry, a `visitors` that isn't a
/// list, or a record with no group. **A record kept among `visitors_unread`
/// counts for its group too**, where it names one: the harness moves a record
/// it can't read there (`vilago_home::state::parse`), and it must not stop
/// counting once it has. The one reading of it, for the harness to publish
/// and for `vilago-tools` where nothing is published.
pub fn visitors_in_state(bytes: &[u8]) -> Result<LiveVisitorsOf> {
    let v: serde_json::Value = serde_json::from_slice(bytes)?;
    let registry = &v["registry"];
    let (mut groups, odd): (std::collections::BTreeSet<String>, bool) = match &registry["visitors"]
    {
        serde_json::Value::Null => (Default::default(), false),
        serde_json::Value::Array(all) => (
            all.iter()
                .filter_map(|x| x["group"].as_str().map(str::to_string))
                .collect(),
            all.iter().any(|x| x["group"].as_str().is_none()),
        ),
        _ => (Default::default(), true),
    };
    let unread = registry["visitors_unread"].as_array();
    if let Some(all) = unread {
        groups.extend(
            all.iter()
                .filter_map(|x| x["group"].as_str().map(str::to_string)),
        );
    }
    Ok((groups, odd || unread.is_some_and(|a| !a.is_empty())))
}

/// **The visitor records as the serving loop last published them** (#1697):
/// [`visitors_in_state`] of the bytes of the save it published with the
/// registry (`vilago_home::state::StateHandle`). One per install, kept in it;
/// `None` where no loop has published.
#[derive(Default)]
pub struct LiveVisitors(std::sync::RwLock<Option<std::sync::Arc<LiveVisitorsOf>>>);

impl LiveVisitors {
    /// `home`'s.
    pub fn of(home: &Path) -> &'static LiveVisitors {
        crate::install::Install::of(home).get::<LiveVisitors>()
    }

    /// **Published**, with the registry of the same save.
    pub fn publish(&self, visitors: LiveVisitorsOf) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Some(std::sync::Arc::new(visitors));
    }

    /// What was last published, or `None` where nothing was.
    pub fn published(&self) -> Option<std::sync::Arc<LiveVisitorsOf>> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_pending_until_done_or_refused_and_asked_once() {
        let d = crate::test_support::scratch("visits");
        let v = VisitRequests::open(&d).unwrap();
        let yuki = HumanId("yuki".into());
        let a = v
            .ask(&yuki, "g1", "AB12", 3, 40, "00aa11bb22cc33dd")
            .unwrap();
        assert!(
            v.ask(&yuki, "g1", "AB12", 3, 40, "00aa11bb22cc33dd")
                .is_err(),
            "twice"
        );
        let b = v
            .ask(&yuki, "g1", "CD34", 3, 40, "11aa11bb22cc33dd")
            .unwrap();
        assert_eq!(
            v.pending()
                .unwrap()
                .iter()
                .map(|r| r.seq)
                .collect::<Vec<_>>(),
            [a, b]
        );
        v.done(a, "Ann is now a visitor in Family.").unwrap();
        v.refused(b, "they aren't in Family now").unwrap();
        assert!(v.pending().unwrap().is_empty());
    }

    /// **Ended requests are let go but for their ids** (deploy's reviews of
    /// #1173 and #1184): the 20 newest are kept whole, the rest as ids, so
    /// the same tap read again is still refused, and the file stays small.
    #[test]
    fn ended_requests_are_compacted_to_their_ids_and_a_replay_is_still_refused() {
        let d = crate::test_support::scratch("visits-compact");
        let v = VisitRequests::open(&d).unwrap();
        let yuki = HumanId("yuki".into());
        let id = |n: u32| format!("{n:016x}");
        for n in 0..30 {
            let s = v.ask(&yuki, "g1", "AB12", 3, 40, &id(n)).unwrap();
            v.done(s, "Ann is now a visitor in Family.").unwrap();
        }
        let waiting = v.ask(&yuki, "g1", "CD34", 3, 40, &id(99)).unwrap();
        let path = d.join("visitrequests.jsonl");
        let before = std::fs::metadata(&path).unwrap().len();
        assert!(!v.compact(20, 10).unwrap(), "compacted within its slack");
        assert!(v.compact(20, 0).unwrap(), "nothing compacted");
        assert!(
            std::fs::metadata(&path).unwrap().len() < before,
            "no smaller"
        );
        let lines: Vec<Line> = crate::jsonl::read_file(&path).unwrap();
        let seen = lines
            .iter()
            .filter(|l| matches!(l, Line::Seen { .. }))
            .count();
        assert_eq!(seen, 10, "{lines:?}");
        assert_eq!(
            v.pending()
                .unwrap()
                .iter()
                .map(|r| r.seq)
                .collect::<Vec<_>>(),
            [waiting]
        );
        let replay = v.ask(&yuki, "g1", "AB12", 3, 40, &id(0)).unwrap_err();
        assert!(is_taken(&replay), "{replay:#}");
        assert!(!v.compact(20, 0).unwrap(), "compacted twice");
        // **What a build from before sees** (deploy's review of #1185, 1):
        // the ids skipped, and only the waiting request pending.
        let old: Vec<Before> = crate::jsonl::read_file(&path).unwrap();
        let ended: Vec<u64> = old
            .iter()
            .filter_map(|l| match l {
                Before::Done { asked, .. } | Before::Refused { asked, .. } => Some(*asked),
                Before::Asked { .. } => None,
            })
            .collect();
        let pending: Vec<u64> = old
            .iter()
            .filter_map(|l| match l {
                Before::Asked { seq, .. } if !ended.contains(seq) => Some(*seq),
                _ => None,
            })
            .collect();
        assert_eq!(pending, [waiting], "{old:?}");
        // And the next request goes on from the last.
        assert_eq!(
            v.ask(&yuki, "g1", "EF56", 3, 40, &id(100)).unwrap(),
            waiting + 1
        );
    }

    /// **A request ended twice is one request** (deploy's review of #1186,
    /// 2): listed once, where it last ended, so the newest-ended stays whole.
    #[test]
    fn a_request_ended_twice_counts_once() {
        let d = crate::test_support::scratch("visits-compact-twice");
        let v = VisitRequests::open(&d).unwrap();
        let yuki = HumanId("yuki".into());
        let id = |n: u32| format!("{n:016x}");
        let mut first = 0;
        for n in 0..3 {
            let s = v.ask(&yuki, "g1", "AB12", 3, 40, &id(n)).unwrap();
            v.done(s, "made").unwrap();
            if n == 0 {
                first = s;
            }
        }
        v.refused(first, "again").unwrap();
        assert!(v.compact(1, 0).unwrap());
        let lines: Vec<Line> = crate::jsonl::read_file(&d.join("visitrequests.jsonl")).unwrap();
        assert!(
            lines
                .iter()
                .any(|l| matches!(l, Line::Asked { seq, .. } if *seq == first)),
            "the newest-ended request was let go: {lines:?}"
        );
        assert_eq!(
            lines
                .iter()
                .filter(|l| matches!(l, Line::Seen { .. }))
                .count(),
            2,
            "{lines:?}"
        );
    }

    /// **A request since a time, whatever came of it** (#971 R3b): what tells
    /// a turn that began at `t` that a visitor may have arrived while it ran.
    #[test]
    fn a_request_since_a_time_is_seen_whatever_came_of_it() {
        let d = crate::test_support::scratch("visits-since");
        let v = VisitRequests::open(&d).unwrap();
        let yuki = HumanId("yuki".into());
        let t = crate::now();
        assert!(!v.asked_since("g1", t).unwrap(), "none yet");
        let a = v
            .ask(&yuki, "g1", "AB12", 3, 40, "00aa11bb22cc33dd")
            .unwrap();
        assert!(v.asked_since("g1", t).unwrap());
        assert!(!v.asked_since("g2", t).unwrap(), "another group");
        assert!(
            !v.asked_since("g1", t + 100).unwrap(),
            "a turn that began after"
        );
        v.refused(a, "they aren't in g1 now").unwrap();
        assert!(v.asked_since("g1", t).unwrap(), "refused, still asked");
    }

    /// `Line` as a build from before #1185 reads it: no `Seen`.
    #[derive(Deserialize, Debug)]
    #[serde(tag = "event", rename_all = "lowercase")]
    enum Before {
        Asked { seq: u64 },
        Done { asked: u64 },
        Refused { asked: u64 },
    }

    /// **The newest line is kept** (deploy's review of #1185, 2): the next
    /// sequence number is read from it, so a request with two end lines,
    /// the second the file's newest, doesn't lower it when compacted.
    #[test]
    fn compacting_keeps_the_newest_line() {
        let d = crate::test_support::scratch("visits-compact-newest");
        let v = VisitRequests::open(&d).unwrap();
        let yuki = HumanId("yuki".into());
        let id = |n: u32| format!("{n:016x}");
        let mut first = 0;
        for n in 0..3 {
            let s = v.ask(&yuki, "g1", "AB12", 3, 40, &id(n)).unwrap();
            v.done(s, "made").unwrap();
            if n == 0 {
                first = s;
            }
        }
        v.refused(first, "again").unwrap();
        assert!(v.compact(1, 0).unwrap());
        assert_eq!(
            v.ask(&yuki, "g1", "CD34", 3, 40, &id(9)).unwrap(),
            8,
            "the sequence went back"
        );
    }
}
