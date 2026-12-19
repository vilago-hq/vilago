//! **What mail a quiet job woken by any mail is woken for** (#1932 step 1,
//! #2019): before any model runs, the harness drops bulk mail, no-reply and
//! notification senders, and mail the person sent themselves. What is left
//! may ask the person something, and the run decides which does.
//!
//! **A drop is by facts about the mail, never by its words**: the headers a
//! list or an automatic sender adds, and the address it is from. Nothing here
//! reads a subject or a body, and nothing here keeps one: the counts at the
//! end are counts only.
//!
//! **A mail that can't be read well enough is not dropped.** An unreadable
//! header is no header: a miss costs one run, a wrongly dropped mail costs
//! the person's answer.

use crate::jsonl::Appender;
use crate::proposals::Entry;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// **What the harness knows about one mail without a model**: who it is from
/// (the address alone) and the headers that say a machine or a list sent it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// The sender's address, lower case, no name.
    pub from: String,
    /// It has a `List-Unsubscribe` header (mxr reads it as the unsubscribe
    /// method).
    pub list_unsubscribe: bool,
    /// It has a `List-Id` header.
    pub list_id: bool,
    /// The `Precedence` header, lower case, if there is one.
    pub precedence: Option<String>,
    /// The `Auto-Submitted` header, lower case, if there is one.
    pub auto_submitted: Option<String>,
}

/// **Why a mail isn't one to wake for.**
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dropped {
    /// A list, a newsletter or an automatic mail: `List-Unsubscribe`,
    /// `List-Id`, `Precedence: bulk|list|junk`, or `Auto-Submitted` other
    /// than `no`.
    Bulk,
    /// From a no-reply or notification address.
    NoReply,
    /// Sent by the person themselves.
    Own,
}

/// **Whether a mail may ask the person something**, by its facts. `own` are
/// the addresses of the person's own mail accounts.
pub fn judge(f: &Facts, own: &[String]) -> Result<(), Dropped> {
    let from = f.from.trim().to_lowercase();
    if !from.is_empty() && own.iter().any(|o| o.trim().to_lowercase() == from) {
        return Err(Dropped::Own);
    }
    if f.list_unsubscribe
        || f.list_id
        || f.precedence
            .as_deref()
            .is_some_and(|p| matches!(p.trim(), "bulk" | "list" | "junk"))
        || f.auto_submitted
            .as_deref()
            .is_some_and(|a| !a.trim().is_empty() && a.trim() != "no")
    {
        return Err(Dropped::Bulk);
    }
    if is_no_reply(&from) {
        return Err(Dropped::NoReply);
    }
    Ok(())
}

/// Local parts that say nobody reads a reply.
const NO_REPLY_LOCALS: &[&str] = &[
    "noreply",
    "no-reply",
    "no_reply",
    "donotreply",
    "do-not-reply",
    "do_not_reply",
    "dontreply",
    "notification",
    "notifications",
    "notify",
    "mailer-daemon",
    "postmaster",
    "bounce",
    "bounces",
    "automated",
    "alerts",
];

/// **Whether an address is a no-reply or notification sender**: its local
/// part is one of [`NO_REPLY_LOCALS`], or starts with one and a separator
/// (`noreply+abc`, `notifications-123`, `bounce.x`).
pub fn is_no_reply(address: &str) -> bool {
    let a = address.trim().to_lowercase();
    let local = a.rsplit_once('@').map_or(a.as_str(), |(l, _)| l);
    NO_REPLY_LOCALS.iter().any(|w| {
        local == *w
            || local
                .strip_prefix(w)
                .is_some_and(|rest| rest.starts_with(['+', '-', '_', '.']))
    })
}

/// **What the filter did in one look, in counts**: how many mails it dropped
/// and why, and how many it let through to wake a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub passed: u32,
    pub bulk: u32,
    pub no_reply: u32,
    pub own: u32,
}

impl Tally {
    /// Add a drop.
    pub fn drop_one(&mut self, why: Dropped) {
        match why {
            Dropped::Bulk => self.bulk += 1,
            Dropped::NoReply => self.no_reply += 1,
            Dropped::Own => self.own += 1,
        }
    }

    /// Every mail counted.
    pub fn read(&self) -> u32 {
        self.passed + self.bulk + self.no_reply + self.own
    }

    pub fn is_empty(&self) -> bool {
        self.read() == 0
    }

    fn add(&mut self, o: &Tally) {
        self.passed += o.passed;
        self.bulk += o.bulk;
        self.no_reply += o.no_reply;
        self.own += o.own;
    }
}

/// One look's counts, for one job, when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Count {
    Looked {
        job: String,
        at: u64,
        #[serde(flatten)]
        tally: Tally,
    },
}

/// **The counts, kept** in `mail-wake-counts.jsonl`: how many of a person's
/// mails the filter lets through a day. Counts only: no sender, no subject,
/// no message id.
pub struct Counts {
    entries: Appender<Entry<Count>>,
}

impl Counts {
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Appender::new(root.join("mail-wake-counts.jsonl")),
        })
    }

    /// Keep one look's counts. Nothing is written for a look that saw nothing.
    pub fn add(&self, job: &str, at: u64, tally: Tally) -> Result<()> {
        if tally.is_empty() {
            return Ok(());
        }
        self.entries.append(|seq| Entry {
            seq,
            kind: Count::Looked {
                job: job.to_string(),
                at,
                tally,
            },
        })?;
        Ok(())
    }

    /// **What the filter did for `job` from `from` up to `to`** (seconds).
    pub fn between(&self, job: &str, from: u64, to: u64) -> Result<Tally> {
        let mut sum = Tally::default();
        for e in self.entries.read_all()? {
            let Count::Looked { job: j, at, tally } = e.kind;
            if j == job && at >= from && at < to {
                sum.add(&tally);
            }
        }
        Ok(sum)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(a: &str) -> Facts {
        Facts {
            from: a.into(),
            ..Facts::default()
        }
    }

    fn own() -> Vec<String> {
        vec!["yuki@example.org".into(), "yuki@work.example.org".into()]
    }

    /// **A plain mail from a person is let through.**
    #[test]
    fn a_plain_mail_from_a_person_passes() {
        assert_eq!(judge(&from("ana@example.org"), &own()), Ok(()));
        // No headers read is no headers: not dropped.
        assert_eq!(judge(&Facts::default(), &own()), Ok(()));
    }

    /// **Each bulk signal drops it**: `List-Unsubscribe`, `List-Id`,
    /// `Precedence: bulk|list|junk`, `Auto-Submitted` other than `no`.
    #[test]
    fn each_bulk_signal_drops_a_mail() {
        let mut f = from("ana@example.org");
        f.list_unsubscribe = true;
        assert_eq!(judge(&f, &own()), Err(Dropped::Bulk));
        let mut f = from("ana@example.org");
        f.list_id = true;
        assert_eq!(judge(&f, &own()), Err(Dropped::Bulk));
        for p in ["bulk", "list", "junk"] {
            let mut f = from("ana@example.org");
            f.precedence = Some(p.into());
            assert_eq!(judge(&f, &own()), Err(Dropped::Bulk), "{p}");
        }
        let mut f = from("ana@example.org");
        f.precedence = Some("first-class".into());
        assert_eq!(judge(&f, &own()), Ok(()), "another Precedence is not bulk");
        for a in ["auto-generated", "auto-replied", "auto-notified"] {
            let mut f = from("ana@example.org");
            f.auto_submitted = Some(a.into());
            assert_eq!(judge(&f, &own()), Err(Dropped::Bulk), "{a}");
        }
        let mut f = from("ana@example.org");
        f.auto_submitted = Some("no".into());
        assert_eq!(
            judge(&f, &own()),
            Ok(()),
            "`Auto-Submitted: no` is a person"
        );
    }

    /// **No-reply and notification senders are dropped**, in any case and with
    /// a tag after the word, and a person whose name only starts like one isn't.
    #[test]
    fn no_reply_and_notification_senders_are_dropped() {
        for a in [
            "noreply@example.org",
            "No-Reply@example.org",
            "donotreply@example.org",
            "notifications@example.org",
            "notification+abc123@example.org",
            "mailer-daemon@example.org",
            "bounce.x7@example.org",
            "alerts-prod@example.org",
        ] {
            assert_eq!(judge(&from(a), &own()), Err(Dropped::NoReply), "{a}");
        }
        for a in [
            "norma@example.org",
            "bouncer@example.org",
            "alert@example.org",
        ] {
            assert_eq!(judge(&from(a), &own()), Ok(()), "{a} is somebody");
        }
    }

    /// **Mail the person sent themselves is dropped**, from any of their own
    /// accounts and whatever the case; and it wins over every other reason.
    #[test]
    fn mail_the_person_sent_themselves_is_dropped() {
        assert_eq!(judge(&from("yuki@example.org"), &own()), Err(Dropped::Own));
        assert_eq!(
            judge(&from("YUKI@work.example.org"), &own()),
            Err(Dropped::Own)
        );
        let mut f = from("yuki@example.org");
        f.list_id = true;
        assert_eq!(judge(&f, &own()), Err(Dropped::Own));
        assert_eq!(judge(&from("yuki@elsewhere.example.org"), &own()), Ok(()));
        assert_eq!(
            judge(&from(""), &own()),
            Ok(()),
            "no sender is not the person"
        );
    }

    /// **The counts are counts only**: summed over the day for one job, and
    /// no word of any mail is in the file.
    #[test]
    fn the_counts_are_kept_as_counts_and_nothing_else() {
        let root = crate::test_support::scratch("mailfilter-counts");
        let c = Counts::open(&root).unwrap();
        let look = |passed, bulk, no_reply, own| Tally {
            passed,
            bulk,
            no_reply,
            own,
        };
        c.add("s1", 1_000, look(2, 5, 1, 0)).unwrap();
        c.add("s1", 2_000, look(0, 3, 0, 1)).unwrap();
        c.add("s1", 9_000, look(7, 0, 0, 0)).unwrap();
        c.add("s2", 1_500, look(9, 9, 9, 9)).unwrap();
        c.add("s1", 3_000, Tally::default()).unwrap();
        let day = c.between("s1", 0, 5_000).unwrap();
        assert_eq!(day, look(2, 8, 1, 1));
        assert_eq!(day.read(), 12);
        assert_eq!(c.between("s1", 5_000, 10_000).unwrap(), look(7, 0, 0, 0));
        let file = std::fs::read_to_string(root.join("mail-wake-counts.jsonl")).unwrap();
        assert_eq!(
            file.lines().count(),
            4,
            "a look that saw nothing writes nothing"
        );
        assert!(
            !file.contains('@') && !file.contains("subject") && !file.contains("from"),
            "{file}"
        );
    }
}
