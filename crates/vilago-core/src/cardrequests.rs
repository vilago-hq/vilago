//! **The requests behind the key card and the Agent Config card** (#681): who
//! asked for a card, which message answered each request, or why no card
//! could be sent.
//!
//! `keycards.jsonl` and `agentcards.jsonl` hold these lines. Each card's own
//! fields are written into the line beside the shared ones: `R` into a
//! `requested` line (the key card's `kind`, the Agent Config card's `start`),
//! and `S` into a `sent` line (the key card's `handoff`, the Agent Config
//! card's `version`). Both files' names and fields are what they were before
//! this module; `tests/store_lines.rs` reads a line of every kind of both.

use crate::jsonl::{Appender, Seq};
use crate::{AgentId, ConvId, HumanId, TurnId};
use anyhow::Result;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One line of a card's request file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Line<R, S> {
    /// `human` asked for a card, through `asked_by`, and `asked` is what the
    /// card is for.
    Requested {
        seq: u64,
        at: u64,
        human: HumanId,
        asked_by: AgentId,
        conv: ConvId,
        turn: TurnId,
        #[serde(flatten)]
        asked: R,
    },
    /// The card for `request` is message `msg` on `account`.
    Sent {
        seq: u64,
        at: u64,
        request: u64,
        account: u32,
        msg: u32,
        #[serde(flatten)]
        sent: S,
    },
    /// No card could be sent for `request`, and why.
    Refused {
        seq: u64,
        at: u64,
        request: u64,
        why: String,
    },
    /// **This run is sending the answer to `request`** (#878): written before
    /// the send, so a run that dies after sending and before `sent` or
    /// `refused` leaves a claim, not a request that is sent again. At boot a
    /// claim with no answer is refused and said ([`Requests::unfinished`]).
    /// A binary from before this skips the line, as it skips any it cannot
    /// parse, and sees the request as waiting, as it would have.
    Claimed { seq: u64, at: u64, request: u64 },
}

impl<R, S> Seq for Line<R, S> {
    fn seq(&self) -> u64 {
        match self {
            Line::Requested { seq, .. }
            | Line::Sent { seq, .. }
            | Line::Refused { seq, .. }
            | Line::Claimed { seq, .. } => *seq,
        }
    }
}

/// A `requested` line.
#[derive(Clone, Debug, PartialEq)]
pub struct Request<R> {
    pub seq: u64,
    /// When it was asked: a call asked for long ago is not rung (#935).
    pub at: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub turn: TurnId,
    pub asked: R,
}

/// A `sent` line, with the request it answered.
#[derive(Clone, Debug, PartialEq)]
pub struct Sent<R, S> {
    pub request: Request<R>,
    pub account: u32,
    pub msg: u32,
    pub sent: S,
}

/// Asked again while an earlier request is still waiting for its card: the
/// earlier one stands.
#[derive(Debug)]
struct AlreadyAsked(u64);

impl std::fmt::Display for AlreadyAsked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "request {} is still waiting for its card", self.0)
    }
}

impl std::error::Error for AlreadyAsked {}

/// A claim that lost: the request is answered or another run has it.
#[derive(Debug)]
struct Taken(u64);

impl std::fmt::Display for Taken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "request {} is answered or being answered", self.0)
    }
}

impl std::error::Error for Taken {}

pub struct Requests<R, S> {
    entries: Appender<Line<R, S>>,
}

impl<R, S> Requests<R, S>
where
    R: Serialize + DeserializeOwned + Clone,
    S: Serialize + DeserializeOwned + Clone,
{
    /// The requests in `root/file`.
    pub fn open(root: &Path, file: &str) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Appender::new(root.join(file)),
        })
    }

    /// **Record that `human` asked for a card for `asked`**, and return the
    /// request's number. If a request of `human`'s is still waiting and
    /// `same(waiting, asked)` holds, that request's number is returned and
    /// nothing is written: one card per ask, however often it is asked.
    pub fn request(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        asked: R,
        same: impl Fn(&R, &R) -> bool,
    ) -> Result<u64> {
        let at = crate::now();
        let added = self.entries.update(|all, seq| {
            if let Some(r) = waiting(all)
                .into_iter()
                .find(|r| r.human == *human && same(&r.asked, &asked))
            {
                return Err(AlreadyAsked(r.seq).into());
            }
            Ok(Line::Requested {
                seq,
                at,
                human: human.clone(),
                asked_by: asked_by.clone(),
                conv: conv.clone(),
                turn: turn.clone(),
                asked,
            })
        });
        match added {
            Ok(l) => Ok(l.seq()),
            Err(e) => match e.downcast_ref::<AlreadyAsked>() {
                Some(AlreadyAsked(seq)) => Ok(*seq),
                None => Err(e),
            },
        }
    }

    /// The highest `seq` written so far: where the file stood, so what is
    /// written after it can be told apart (#1118).
    pub fn tip(&self) -> Result<u64> {
        self.entries.tip()
    }

    /// **Every request `by` made in `conv` after `after`**, answered or not,
    /// oldest first (#1118): what a turn asked for, read once it is over, by
    /// when a run may already have sent or refused it.
    pub fn requested_after(
        &self,
        after: u64,
        by: &AgentId,
        conv: &ConvId,
    ) -> Result<Vec<Request<R>>> {
        Ok(requested(&self.entries.read_all()?)
            .into_iter()
            .filter(|r| r.seq > after && r.asked_by == *by && r.conv == *conv)
            .collect())
    }

    /// Every request with no card sent and none refused, and **not claimed**,
    /// oldest first: what a run may claim and send.
    pub fn unsent(&self) -> Result<Vec<Request<R>>> {
        let all = self.entries.read_all()?;
        let claimed = claimed(&all);
        Ok(waiting(&all)
            .into_iter()
            .filter(|r| !claimed.contains(&r.seq))
            .collect())
    }

    /// **Claim `request` for this run before sending its answer** (#878):
    /// `true` when it was waiting and unclaimed and is now this run's,
    /// `false` when it is answered or claimed already. The check and the
    /// write are one locked update, so two runs cannot both send it.
    pub fn claim(&self, request: u64) -> Result<bool> {
        let at = crate::now();
        let won = self.entries.update(|all, seq| {
            let open = waiting(all).iter().any(|r| r.seq == request);
            if !open || claimed(all).contains(&request) {
                return Err(Taken(request).into());
            }
            Ok(Line::Claimed { seq, at, request })
        });
        match won {
            Ok(_) => Ok(true),
            Err(e) if e.downcast_ref::<Taken>().is_some() => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// **Claimed and never answered**: what a run was sending when it
    /// stopped. Whether it went cannot be told, so boot refuses it and says
    /// so rather than sending it again (#878).
    pub fn unfinished(&self) -> Result<Vec<Request<R>>> {
        let all = self.entries.read_all()?;
        let claimed = claimed(&all);
        Ok(waiting(&all)
            .into_iter()
            .filter(|r| claimed.contains(&r.seq))
            .collect())
    }

    /// Record that message `msg` on `account` is the card for `request`.
    pub fn sent(&self, request: u64, account: u32, msg: u32, sent: S) -> Result<()> {
        let at = crate::now();
        self.entries.append(|seq| Line::Sent {
            seq,
            at,
            request,
            account,
            msg,
            sent,
        })?;
        Ok(())
    }

    /// Record that no card could be sent for `request`, and why.
    pub fn refused(&self, request: u64, why: &str) -> Result<()> {
        let at = crate::now();
        self.entries.append(|seq| Line::Refused {
            seq,
            at,
            request,
            why: why.to_string(),
        })?;
        Ok(())
    }

    /// **Why request `request` was refused**: its `refused` line's reason, or
    /// `None` while it waits or once a card was sent for it.
    pub fn refusal(&self, request: u64) -> Result<Option<String>> {
        Ok(self.entries.read_all()?.into_iter().find_map(|l| match l {
            Line::Refused {
                request: r, why, ..
            } if r == request => Some(why),
            _ => None,
        }))
    }

    /// **The card that is message `msg` on `account`**, if a card was sent
    /// there: the first `sent` line for that message. `None` for every other
    /// message, whatever it calls itself.
    pub fn card(&self, account: u32, msg: u32) -> Result<Option<Sent<R, S>>> {
        Ok(sends(&self.entries.read_all()?)
            .into_iter()
            .find(|s| s.account == account && s.msg == msg))
    }

    /// Every `sent` line with the request it answered, in the order written.
    /// A card brought back for a later request has a line for each.
    pub fn sends(&self) -> Result<Vec<Sent<R, S>>> {
        Ok(sends(&self.entries.read_all()?))
    }

    /// Every `sent` line that answers no request (`request` 0): a card's own
    /// record, as a seat card's handoffs are (#805). Oldest first.
    pub fn unanswered_sends(&self) -> Result<Vec<Unanswered<S>>> {
        Ok(self
            .entries
            .read_all()?
            .into_iter()
            .filter_map(|l| match l {
                Line::Sent {
                    request: 0,
                    at,
                    account,
                    msg,
                    sent,
                    ..
                } => Some(Unanswered {
                    at,
                    account,
                    msg,
                    sent,
                }),
                _ => None,
            })
            .collect())
    }
}

/// A `sent` line that answers no request.
#[derive(Clone, Debug, PartialEq)]
pub struct Unanswered<S> {
    pub at: u64,
    pub account: u32,
    pub msg: u32,
    pub sent: S,
}

fn requested<R: Clone, S>(all: &[Line<R, S>]) -> Vec<Request<R>> {
    all.iter()
        .filter_map(|l| match l {
            Line::Requested {
                seq,
                at,
                human,
                asked_by,
                conv,
                turn,
                asked,
            } => Some(Request {
                seq: *seq,
                at: *at,
                human: human.clone(),
                asked_by: asked_by.clone(),
                conv: conv.clone(),
                turn: turn.clone(),
                asked: asked.clone(),
            }),
            _ => None,
        })
        .collect()
}

fn claimed<R, S>(all: &[Line<R, S>]) -> std::collections::BTreeSet<u64> {
    all.iter()
        .filter_map(|l| match l {
            Line::Claimed { request, .. } => Some(*request),
            _ => None,
        })
        .collect()
}

/// Requested and not yet answered. A claimed request is still waiting here:
/// asked again meanwhile, it stands (`request`), and boot finds it
/// (`unfinished`).
fn waiting<R: Clone, S>(all: &[Line<R, S>]) -> Vec<Request<R>> {
    let answered: std::collections::BTreeSet<u64> = all
        .iter()
        .filter_map(|l| match l {
            Line::Sent { request, .. } | Line::Refused { request, .. } => Some(*request),
            _ => None,
        })
        .collect();
    requested(all)
        .into_iter()
        .filter(|r| !answered.contains(&r.seq))
        .collect()
}

/// Every `sent` line whose request is in the file, joined with it, in the
/// order written.
fn sends<R: Clone, S: Clone>(all: &[Line<R, S>]) -> Vec<Sent<R, S>> {
    let requests = requested(all);
    all.iter()
        .filter_map(|l| match l {
            Line::Sent {
                request,
                account,
                msg,
                sent,
                ..
            } => requests.iter().find(|r| r.seq == *request).map(|r| Sent {
                request: r.clone(),
                account: *account,
                msg: *msg,
                sent: sent.clone(),
            }),
            _ => None,
        })
        .collect()
}
