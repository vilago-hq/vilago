//! Files an agent asked the room to be given, and what became of them.
//!
//! **An agent does not send a message.** It asks the harness to, and the
//! harness does the sending — because that needs dc-core, which the tool
//! surface deliberately cannot reach ([`docs/architecture.md`] §4: the registry
//! sits below the transport split so both runtimes reach the same handlers).
//!
//! Same split as [`crate::provision`] and [`crate::wake`]: the decision is a
//! fold over this store and is tested without a box, while the delivery lives
//! in the harness and contains no policy. Here rather than in the harness so
//! that "what has not gone out yet" is answerable by reading a file, including
//! after a restart.
//!
//! ## Why this exists at all
//!
//! MEASURED 2026-09-18: the room built a complete webXDC game — 48KB of source
//! across four files, with tests — and could not give it to anybody. Every tool
//! writes to the room folder and **not one of them reaches the chat**, so the
//! `.xdc` sat on the operator's disk where only a shell could pick it up. The
//! person who asked for the app never received it.
//!
//! The same pressure produced a worse workaround an hour earlier: an agent with
//! no `write_file` routed 6,751 bytes of specification through a *task note*,
//! because the board was the only thing that moved. A room whose only outbound
//! channel is prose will push everything through prose.
//!
//! **Settled, not deleted.** A request that was sent records what went and
//! where; one that failed records why. A store that removed finished rows could
//! not answer "why did the file never arrive", which is precisely the question
//! this exists to make answerable.
//!
//! [`docs/architecture.md`]: ../../../docs/architecture.md

use crate::ids::{AgentId, ConvId};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// What happened, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// An agent asked for a file to be given to a room.
    Asked {
        /// Whose turn asked. Recorded so a room can see which agent sent a
        /// thing, not only that a thing was sent.
        by: AgentId,
        /// Where it goes. A file is given to a ROOM, not to a person: every
        /// tool an agent has is already scoped to the conversation it is
        /// running in, and a file that could be sent elsewhere would be the
        /// first thing here that escaped that.
        conv: ConvId,
        /// Absolute, and already checked against the agent's boundary by the
        /// tool. The harness does not re-derive it: by the time a request is
        /// here the question of whether the agent may read that path has been
        /// answered, and answering it twice in two places is how the two come
        /// to disagree.
        path: String,
        /// What to say with it, in the agent's own words. Empty is ordinary —
        /// a file often speaks for itself.
        #[serde(default)]
        caption: String,
        /// Present when the agent asked for the file to be REVIEWED rather
        /// than attached.
        ///
        /// **One queue, not two.** A review request is a file an agent asked
        /// the room to be given; only the wrapper differs — the reviewer app
        /// and a status update instead of an attachment. A second store would
        /// be a second thing to drain, a second place for "why did it never
        /// arrive" to hide, and a second chance to send the same file twice.
        ///
        /// `None` on every entry written before this existed, which is what
        /// `#[serde(default)]` is for here: an absent field, not a null one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review: Option<ReviewAsk>,
    },
    /// It went.
    Sent {
        asked: u64,
        /// The Message-ID it went out as, so a delivery can be traced to a
        /// message in the room rather than only to a line in a log.
        rfc724: String,
    },
    /// It did not, and this is why.
    Failed { asked: u64, why: String },
    /// **This run is sending it** (#878): written before the send, so a run
    /// that dies after sending and before `sent` leaves a claim, and boot
    /// fails it and says so ([`Outbox::unfinished`]) rather than sending the
    /// file a second time. A binary from before this skips the line.
    Claimed { asked: u64 },
}

/// What the agent asked to have reviewed, beyond the path.
///
/// Both are resolved by the TOOL, not by the harness: the title defaults to the
/// file name and the language is inferred from the extension, and doing either
/// again at delivery time is how the two come to disagree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewAsk {
    /// What the reviewer calls the file. Load-bearing past one chunk: the app
    /// dedups on `fileId + title`, so a long file's chunks must differ, and
    /// `vilago_reviewer::split` derives them from this.
    pub title: String,
    /// The syntax-highlighting language, or empty for markdown. **Not
    /// cosmetic**: the app anchors a comment to a LINE when this is set and to
    /// a PARAGRAPH when it is not, so it decides what a review means.
    #[serde(default)]
    pub language: String,
    /// **The SHA-256 its bytes must have when it's delivered** (#2112 PR C,
    /// j2's review 1): a file asked to be signed is shown as the bytes the
    /// card names, and nothing else. `None` for any other review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// **The file's path in the folder it was written in** (#1958, H1), such
    /// as `docs/plan.md`: what the copy kept for an agent that isn't in the
    /// chat it asked for is named after ([`seat_copy`]). Empty on an ask
    /// written before this, and for a file with no folder.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rel: String,
}

/// **Where a file sent for review from `origin` is kept for the agent that
/// sent it, in its own chat's folder** (#1958, H1): when the agent isn't in
/// `origin`, the reviewer goes to its own chat instead, and the file stays in a
/// folder it can't reach from there. The path is the same one the tool says,
/// the delivery writes and the comment's wake names, so the three can't differ.
pub fn seat_copy(origin: &ConvId, rel: &str) -> String {
    format!("inbox/from-{}/{rel}", origin.slug())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    #[serde(flatten)]
    pub kind: Kind,
}

impl crate::jsonl::Seq for Entry {
    fn seq(&self) -> u64 {
        self.seq
    }
}

/// One file still waiting to go out.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub seq: u64,
    pub by: AgentId,
    pub conv: ConvId,
    pub path: String,
    pub caption: String,
    /// `Some` for a review, `None` for an attachment. The harness branches on
    /// this and on nothing else.
    pub review: Option<ReviewAsk>,
}

pub struct Outbox {
    entries: crate::jsonl::Appender<Entry>,
}

impl Outbox {
    /// One store for the whole install, beside the task store. Not
    /// per-conversation: the drain is one sweep and a second file per room
    /// would be a second thing to find and forget.
    pub fn open(root: &Path) -> Result<Self> {
        Ok(Self {
            entries: crate::jsonl::Appender::new(root.join("outbox.jsonl")),
        })
    }

    pub fn ask(&self, by: &AgentId, conv: &ConvId, path: &str, caption: &str) -> Result<Entry> {
        self.ask_for(by, conv, path, caption, None)
    }

    /// Ask for the file to go into the file reviewer instead of the chat.
    ///
    /// Same queue, same settle-either-way rule, same "recorded, not sent"
    /// split: the delivery needs dc-core and this crate cannot reach it.
    pub fn ask_review(
        &self,
        by: &AgentId,
        conv: &ConvId,
        path: &str,
        caption: &str,
        review: ReviewAsk,
    ) -> Result<Entry> {
        self.ask_for(by, conv, path, caption, Some(review))
    }

    fn ask_for(
        &self,
        by: &AgentId,
        conv: &ConvId,
        path: &str,
        caption: &str,
        review: Option<ReviewAsk>,
    ) -> Result<Entry> {
        self.entries.append(|seq| Entry {
            seq,
            kind: Kind::Asked {
                by: by.clone(),
                conv: conv.clone(),
                path: path.to_string(),
                caption: caption.to_string(),
                review: review.clone(),
            },
        })
    }

    pub fn sent(&self, asked: u64, rfc724: &str) -> Result<Entry> {
        self.entries.append(|seq| Entry {
            seq,
            kind: Kind::Sent {
                asked,
                rfc724: rfc724.to_string(),
            },
        })
    }

    pub fn failed(&self, asked: u64, why: &str) -> Result<Entry> {
        self.entries.append(|seq| Entry {
            seq,
            kind: Kind::Failed {
                asked,
                why: why.to_string(),
            },
        })
    }

    pub fn all(&self) -> Result<Vec<Entry>> {
        self.entries.read_all()
    }

    /// **Where the outbox is**, its highest seq: noted before a reply, so the
    /// rows step after it can be told what the reply sent (#1056).
    pub fn tip(&self) -> Result<u64> {
        self.entries.tip()
    }

    /// **The files `by` asked to give `conv` after `after`**, by name, oldest
    /// first (#1056): what a reply sent, which the rows step is told so it
    /// doesn't raise a row to send them again. Attachments only: what went
    /// to the reviewer is [`Outbox::shown_after`].
    pub fn sent_after(&self, after: u64, by: &AgentId, conv: &ConvId) -> Result<Vec<String>> {
        Ok(self
            .all()?
            .into_iter()
            .filter(|e| e.seq > after)
            .filter_map(|e| match e.kind {
                Kind::Asked {
                    by: b,
                    conv: c,
                    path,
                    review: None,
                    ..
                } if &b == by && &c == conv => {
                    let name = Path::new(&path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned());
                    Some(name.unwrap_or(path))
                }
                _ => None,
            })
            .collect())
    }

    /// **The files `by` put in `conv`'s reviewer after `after`**, by name,
    /// oldest first (#2035): the default way to show a file, which the rows
    /// step is told of as it is of [`Outbox::sent_after`]'s, so it raises no
    /// row to show it again.
    pub fn shown_after(&self, after: u64, by: &AgentId, conv: &ConvId) -> Result<Vec<String>> {
        Ok(self
            .all()?
            .into_iter()
            .filter(|e| e.seq > after)
            .filter_map(|e| match e.kind {
                Kind::Asked {
                    by: b,
                    conv: c,
                    path,
                    review: Some(_),
                    ..
                } if &b == by && &c == conv => {
                    let name = Path::new(&path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned());
                    Some(name.unwrap_or(path))
                }
                _ => None,
            })
            .collect())
    }

    /// **Claim `asked` for this run before sending it** (#878): `true` when it
    /// was pending and is now this run's, `false` when it is settled or
    /// claimed already. One locked update, so two runs cannot both send it.
    pub fn claim(&self, asked: u64) -> Result<bool> {
        let won = self.entries.update(|all, seq| {
            let (settled, claimed) = outcomes(all);
            let is_ask = all
                .iter()
                .any(|e| e.seq == asked && matches!(e.kind, Kind::Asked { .. }));
            if !is_ask || settled.contains(&asked) || claimed.contains(&asked) {
                anyhow::bail!(Taken);
            }
            Ok(Entry {
                seq,
                kind: Kind::Claimed { asked },
            })
        });
        match won {
            Ok(_) => Ok(true),
            Err(e) if e.downcast_ref::<Taken>().is_some() => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// **Claimed and never settled**: what a run was sending when it stopped.
    /// Whether it arrived cannot be told, so boot fails it and says so.
    pub fn unfinished(&self) -> Result<Vec<Pending>> {
        let all = self.all()?;
        let (settled, claimed) = outcomes(&all);
        Ok(asks(all)
            .into_iter()
            .filter(|p| claimed.contains(&p.seq) && !settled.contains(&p.seq))
            .collect())
    }

    /// What has not gone out yet, oldest first.
    ///
    /// **Settled means sent OR failed**, and a failure is not retried. A file
    /// that could not be sent once will not send itself the second time — the
    /// path is gone, or dc-core refused the archive — and a queue that retried
    /// would spend every housekeeping tick rediscovering the same refusal, and
    /// would send twice the moment one succeeded after being recorded as
    /// failed. The agent is told, and asking again is a turn's decision.
    ///
    /// **And not claimed** (#878): a claimed ask is being sent by a run, or
    /// was when one stopped, and is [`Outbox::unfinished`]'s.
    pub fn pending(&self) -> Result<Vec<Pending>> {
        let all = self.all()?;
        let (settled, claimed) = outcomes(&all);
        Ok(asks(all)
            .into_iter()
            .filter(|p| !settled.contains(&p.seq) && !claimed.contains(&p.seq))
            .collect())
    }
}

/// A claim that lost: the ask is settled or another run has it.
#[derive(Debug)]
struct Taken;

impl std::fmt::Display for Taken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the ask is settled or being sent")
    }
}

impl std::error::Error for Taken {}

/// The asks settled (sent or failed), and the asks claimed.
fn outcomes(
    all: &[Entry],
) -> (
    std::collections::BTreeSet<u64>,
    std::collections::BTreeSet<u64>,
) {
    let mut settled = std::collections::BTreeSet::new();
    let mut claimed = std::collections::BTreeSet::new();
    for e in all {
        match &e.kind {
            Kind::Sent { asked, .. } | Kind::Failed { asked, .. } => {
                settled.insert(*asked);
            }
            Kind::Claimed { asked } => {
                claimed.insert(*asked);
            }
            Kind::Asked { .. } => {}
        }
    }
    (settled, claimed)
}

/// Every ask, as a [`Pending`], oldest first.
fn asks(all: Vec<Entry>) -> Vec<Pending> {
    all.into_iter()
        .filter_map(|e| match e.kind {
            Kind::Asked {
                by,
                conv,
                path,
                caption,
                review,
            } => Some(Pending {
                seq: e.seq,
                by,
                conv,
                path,
                caption,
                review,
            }),
            _ => None,
        })
        .collect()
}

/// **What has not gone out yet.**
#[cfg(test)]
mod what_is_still_waiting {
    use super::*;

    fn store() -> Outbox {
        let d = crate::test_support::scratch("vilagoout");
        Outbox::open(&d).unwrap()
    }

    fn ask(o: &Outbox, path: &str) -> u64 {
        o.ask(
            &AgentId("j1".into()),
            &ConvId("crew2".into()),
            path,
            "here it is",
        )
        .unwrap()
        .seq
    }

    /// The whole point: a turn records an ask, and the harness finds it after
    /// the turn has gone.
    #[test]
    fn an_ask_is_pending_until_it_is_settled() {
        let o = store();
        let a = ask(&o, "/room/app.xdc");
        let p = o.pending().unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].path, "/room/app.xdc");
        assert_eq!(p[0].by.0, "j1");
        assert_eq!(p[0].caption, "here it is");

        o.sent(a, "<abc@x>").unwrap();
        assert!(o.pending().unwrap().is_empty());
    }

    /// **A failure settles it too, and is not retried.** A file that could not
    /// be sent once will not send itself the second time -- the path is gone,
    /// or dc-core refused the archive -- so a queue that retried would spend
    /// every housekeeping tick rediscovering the same refusal. And it would
    /// send twice the moment one succeeded after being recorded as failed,
    /// which in a chat is worse than never arriving.
    #[test]
    fn a_failure_settles_it_rather_than_queueing_it_again() {
        let o = store();
        let a = ask(&o, "/room/broken.xdc");
        o.failed(a, "missing index.html at the archive root")
            .unwrap();
        assert!(o.pending().unwrap().is_empty());
    }

    /// Several asks in one turn all go, oldest first -- an agent that produced
    /// a report and the archive it describes should not have to choose.
    #[test]
    fn several_asks_come_back_in_the_order_they_were_made() {
        let o = store();
        ask(&o, "/room/one.md");
        ask(&o, "/room/two.xdc");
        ask(&o, "/room/three.png");
        let got: Vec<String> = o.pending().unwrap().into_iter().map(|p| p.path).collect();
        assert_eq!(got, ["/room/one.md", "/room/two.xdc", "/room/three.png"]);
    }

    /// **Settled, not deleted**, so "why did the file never arrive" is
    /// answerable by reading the store. n-way's #1069 is the same shape: an
    /// outcome that went nowhere is indistinguishable from the request
    /// vanishing.
    #[test]
    fn the_record_of_a_failure_survives_it() {
        let o = store();
        let a = ask(&o, "/room/broken.xdc");
        o.failed(a, "not a zip").unwrap();
        let all = o.all().unwrap();
        assert_eq!(all.len(), 2, "the ask AND its outcome");
        assert!(matches!(&all[1].kind, Kind::Failed { why, .. } if why == "not a zip"));
    }

    /// **Claimed before it is sent, and never twice** (#878): a claimed ask
    /// is no longer pending, a second claim loses, and one that is never
    /// settled is what boot finds.
    #[test]
    fn a_claimed_ask_is_sent_once_or_found_unfinished() {
        let o = store();
        let a = ask(&o, "/room/app.xdc");
        let b = ask(&o, "/room/notes.md");
        assert!(o.claim(a).unwrap(), "the first claim wins");
        assert!(!o.claim(a).unwrap(), "a second run loses");
        let pending: Vec<u64> = o.pending().unwrap().iter().map(|p| p.seq).collect();
        assert_eq!(pending, [b], "a claimed ask is not pending");
        let unfinished: Vec<u64> = o.unfinished().unwrap().iter().map(|p| p.seq).collect();
        assert_eq!(unfinished, [a], "claimed and never settled");
        o.sent(a, "<m@x>").unwrap();
        assert!(o.unfinished().unwrap().is_empty(), "settled");
        assert!(!o.claim(a).unwrap(), "a sent ask cannot be claimed");
        assert!(o.claim(b).unwrap());
        o.failed(b, "gone").unwrap();
        assert!(o.pending().unwrap().is_empty() && o.unfinished().unwrap().is_empty());
    }

    /// **What a reply sent: this agent's files to this room, after it began**
    /// (#1056), by name, oldest first. Another agent's, another room's, one
    /// from before, and one sent for review are not it, and settling an ask
    /// adds nothing.
    #[test]
    fn what_a_reply_sent_is_this_agents_files_to_this_room_after_it_began() {
        let o = store();
        let (j1, j2) = (AgentId("j1".into()), AgentId("j2".into()));
        let (here, there) = (ConvId("crew2".into()), ConvId("elsewhere".into()));
        o.ask(&j1, &here, "/ws/before.xdc", "").unwrap();
        let began = o.tip().unwrap();
        let app = o.ask(&j1, &here, "/ws/tmp/baseball-duel.xdc", "").unwrap();
        o.ask(&j2, &here, "/ws/theirs.md", "").unwrap();
        o.ask(&j1, &there, "/ws/elsewhere.md", "").unwrap();
        let review = ReviewAsk {
            title: "draft".into(),
            language: String::new(),
            sha256: None,
            rel: String::new(),
        };
        o.ask_review(&j1, &here, "/ws/draft.md", "", review)
            .unwrap();
        o.sent(app.seq, "<m@x>").unwrap();
        o.ask(&j1, &here, "/room/notes.md", "").unwrap();
        assert_eq!(
            o.sent_after(began, &j1, &here).unwrap(),
            ["baseball-duel.xdc", "notes.md"]
        );
    }

    /// **And what it put in the reviewer, by name** (#2035): the reply that
    /// shows a file there has answered it too, so the rows step is told, as it
    /// is for a download -- else a row would show it a second time. The same
    /// narrowing as [`Outbox::sent_after`]: this agent, this room, after.
    #[test]
    fn what_a_reply_put_in_the_reviewer_is_told_too() {
        let o = store();
        let (j1, j2) = (AgentId("j1".into()), AgentId("j2".into()));
        let (here, there) = (ConvId("crew2".into()), ConvId("elsewhere".into()));
        let review = || ReviewAsk {
            title: "t".into(),
            language: "csv".into(),
            sha256: None,
            rel: String::new(),
        };
        o.ask_review(&j1, &here, "/ws/before.csv", "", review())
            .unwrap();
        let began = o.tip().unwrap();
        o.ask_review(&j1, &here, "/ws/list.csv", "", review())
            .unwrap();
        o.ask_review(&j2, &here, "/ws/theirs.csv", "", review())
            .unwrap();
        o.ask_review(&j1, &there, "/ws/elsewhere.csv", "", review())
            .unwrap();
        o.ask(&j1, &here, "/ws/app.xdc", "").unwrap();
        assert_eq!(o.shown_after(began, &j1, &here).unwrap(), ["list.csv"]);
        assert_eq!(o.sent_after(began, &j1, &here).unwrap(), ["app.xdc"]);
    }

    /// It survives a restart, which is the reason this is a file at all.
    #[test]
    fn a_pending_ask_outlives_the_process_that_made_it() {
        let o = store();
        ask(&o, "/room/app.xdc");
        let path = o.entries.path().to_path_buf();
        let again = Outbox::open(path.parent().unwrap()).unwrap();
        assert_eq!(again.pending().unwrap().len(), 1);
    }
}
