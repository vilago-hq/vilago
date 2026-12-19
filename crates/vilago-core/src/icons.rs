//! **Icon changes asked for with `change_icon`** (#645): a group's colour or
//! pattern, or an agent's own pattern. `icons.jsonl`, beside
//! `agentcards.jsonl`, whose shape it follows.
//!
//! A tool records a request; the harness carries it out with the accounts in
//! hand. **A request is claimed before it is acted on**: the harness runs this
//! at boot, after each room's walk and on the tick, and two runs reading the
//! same waiting request would both act -- two notices in the room. One locked
//! update reads what is waiting and writes the claim, so only one run wins.

use crate::badge::{Family, GroupColour};
use crate::jsonl::{Appender, Seq};
use crate::{AgentId, ConvId, HumanId, TurnId};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The colour asked for a group: back to its automatic one, or a colour.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ColourAsk {
    Default,
    Colour(GroupColour),
}

/// The pattern asked for: the next free one, one of a family, or exactly one
/// slot -- what the Tasks app's icon page asks (#846), taken or refused.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PatternAsk {
    Another,
    Family(Family),
    Exact(crate::badge::Pattern),
}

/// Whose icon, and what was asked of it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "of", rename_all = "lowercase")]
pub enum Ask {
    /// The group the request was made in.
    Group {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        colour: Option<ColourAsk>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<PatternAsk>,
    },
    /// The asking agent's own pattern, asked for in its one-to-one with its
    /// person. Its colour comes from its model and its ring from its effort.
    Own { pattern: PatternAsk },
}

impl Ask {
    /// `later` asked after `self`, in the same chat: what is asked last wins,
    /// and what `later` leaves out stands.
    fn then(self, later: Ask) -> Ask {
        match (self, later) {
            (
                Ask::Group { colour, pattern },
                Ask::Group {
                    colour: c,
                    pattern: p,
                },
            ) => Ask::Group {
                colour: c.or(colour),
                pattern: p.or(pattern),
            },
            (_, later) => later,
        }
    }
}

/// One line of `icons.jsonl`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Line {
    /// `asked_by`, in `conv`, asked for `ask` on behalf of `human`.
    Requested {
        seq: u64,
        at: u64,
        human: HumanId,
        asked_by: AgentId,
        conv: ConvId,
        turn: TurnId,
        ask: Ask,
    },
    /// A run took these requests on. Only the run that wrote this acts.
    Claimed {
        seq: u64,
        at: u64,
        requests: Vec<u64>,
    },
    Done {
        seq: u64,
        at: u64,
        requests: Vec<u64>,
    },
    /// Not carried out, and why. Not tried again.
    Failed {
        seq: u64,
        at: u64,
        requests: Vec<u64>,
        why: String,
    },
}

impl Seq for Line {
    fn seq(&self) -> u64 {
        match self {
            Line::Requested { seq, .. }
            | Line::Claimed { seq, .. }
            | Line::Done { seq, .. }
            | Line::Failed { seq, .. } => *seq,
        }
    }
}

/// A request as recorded.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub seq: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub ask: Ask,
}

/// **What one run carries out**: every waiting request of one agent in one
/// chat, merged, so several calls in one turn post one notice.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub requests: Vec<u64>,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub ask: Ask,
}

pub struct Icons {
    entries: Appender<Line>,
}

/// Nothing was waiting: no claim is written.
#[derive(Debug)]
struct NothingWaiting;

impl std::fmt::Display for NothingWaiting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no icon request is waiting")
    }
}

impl std::error::Error for NothingWaiting {}

impl Icons {
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Appender::new(root.join("icons.jsonl")),
        })
    }

    /// Record a request, and return its number.
    pub fn request(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        ask: Ask,
    ) -> Result<u64> {
        let at = crate::now();
        Ok(self
            .entries
            .append(|seq| Line::Requested {
                seq,
                at,
                human: human.clone(),
                asked_by: asked_by.clone(),
                conv: conv.clone(),
                turn: turn.clone(),
                ask,
            })?
            .seq())
    }

    /// **Claim every waiting request, as one job per agent and chat.** Empty
    /// when nothing waits, or when another run claimed it first.
    pub fn claim(&self) -> Result<Vec<Job>> {
        let at = crate::now();
        let claimed = self.entries.update(|all, seq| {
            let waiting: Vec<u64> = waiting(all).iter().map(|r| r.seq).collect();
            if waiting.is_empty() {
                return Err(NothingWaiting.into());
            }
            Ok(Line::Claimed {
                seq,
                at,
                requests: waiting,
            })
        });
        let seqs = match claimed {
            Ok(Line::Claimed { requests, .. }) => requests,
            Ok(_) => Vec::new(),
            Err(e) if e.downcast_ref::<NothingWaiting>().is_some() => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut jobs: Vec<Job> = Vec::new();
        for r in requested(&self.entries.read_all()?)
            .into_iter()
            .filter(|r| seqs.contains(&r.seq))
        {
            match jobs
                .iter_mut()
                .find(|j| j.asked_by == r.asked_by && j.human == r.human && j.conv == r.conv)
            {
                Some(j) => {
                    j.requests.push(r.seq);
                    j.ask = j.ask.clone().then(r.ask);
                }
                None => jobs.push(Job {
                    requests: vec![r.seq],
                    human: r.human,
                    asked_by: r.asked_by,
                    conv: r.conv,
                    ask: r.ask,
                }),
            }
        }
        Ok(jobs)
    }

    pub fn done(&self, requests: &[u64]) -> Result<()> {
        let at = crate::now();
        self.entries.append(|seq| Line::Done {
            seq,
            at,
            requests: requests.to_vec(),
        })?;
        Ok(())
    }

    pub fn failed(&self, requests: &[u64], why: &str) -> Result<()> {
        let at = crate::now();
        self.entries.append(|seq| Line::Failed {
            seq,
            at,
            requests: requests.to_vec(),
            why: why.to_string(),
        })?;
        Ok(())
    }

    /// **Requests a run claimed and never finished**: the process stopped in
    /// between. Boot marks them failed rather than doing them again, since it
    /// cannot tell whether the change already reached the room.
    pub fn unfinished(&self) -> Result<Vec<Request>> {
        let all = self.entries.read_all()?;
        let claimed: Vec<u64> = all
            .iter()
            .filter_map(|l| match l {
                Line::Claimed { requests, .. } => Some(requests.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        let finished = finished(&all);
        Ok(requested(&all)
            .into_iter()
            .filter(|r| claimed.contains(&r.seq) && !finished.contains(&r.seq))
            .collect())
    }
}

fn requested(all: &[Line]) -> Vec<Request> {
    all.iter()
        .filter_map(|l| match l {
            Line::Requested {
                seq,
                human,
                asked_by,
                conv,
                ask,
                ..
            } => Some(Request {
                seq: *seq,
                human: human.clone(),
                asked_by: asked_by.clone(),
                conv: conv.clone(),
                ask: ask.clone(),
            }),
            _ => None,
        })
        .collect()
}

fn finished(all: &[Line]) -> Vec<u64> {
    all.iter()
        .filter_map(|l| match l {
            Line::Done { requests, .. } | Line::Failed { requests, .. } => Some(requests.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Requests nobody has claimed, oldest first.
fn waiting(all: &[Line]) -> Vec<Request> {
    let taken: Vec<u64> = all
        .iter()
        .filter_map(|l| match l {
            Line::Claimed { requests, .. }
            | Line::Done { requests, .. }
            | Line::Failed { requests, .. } => Some(requests.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    requested(all)
        .into_iter()
        .filter(|r| !taken.contains(&r.seq))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icons(tag: &str) -> Icons {
        Icons::open(&crate::test_support::scratch(tag)).unwrap()
    }

    fn ask(i: &Icons, agent: &str, conv: &str, ask: Ask) -> u64 {
        i.request(
            &HumanId("yuki".into()),
            &AgentId(agent.into()),
            &ConvId(conv.into()),
            &TurnId("t".into()),
            ask,
        )
        .unwrap()
    }

    /// **A waiting request is claimed once**: a second run finds nothing.
    #[test]
    fn a_request_is_claimed_once() {
        let i = icons("icons-once");
        ask(
            &i,
            "j1",
            "g1",
            Ask::Own {
                pattern: PatternAsk::Another,
            },
        );
        assert_eq!(i.claim().unwrap().len(), 1);
        assert!(i.claim().unwrap().is_empty(), "already claimed");
    }

    /// **Several asks in one chat merge**: what was asked last wins, and what
    /// it leaves out stands. Another chat is its own job.
    #[test]
    fn asks_in_one_chat_merge() {
        let i = icons("icons-merge");
        let blue = ColourAsk::Colour(GroupColour::Hue(240));
        ask(
            &i,
            "j1",
            "g1",
            Ask::Group {
                colour: Some(blue),
                pattern: None,
            },
        );
        ask(
            &i,
            "j1",
            "g1",
            Ask::Group {
                colour: None,
                pattern: Some(PatternAsk::Family(Family::Dots)),
            },
        );
        ask(
            &i,
            "j1",
            "g2",
            Ask::Group {
                colour: Some(ColourAsk::Default),
                pattern: None,
            },
        );
        let jobs = i.claim().unwrap();
        assert_eq!(jobs.len(), 2);
        let g1 = jobs.iter().find(|j| j.conv.0 == "g1").unwrap();
        assert_eq!(g1.requests.len(), 2);
        assert_eq!(
            g1.ask,
            Ask::Group {
                colour: Some(blue),
                pattern: Some(PatternAsk::Family(Family::Dots))
            }
        );
    }

    /// **A claim never finished is found at boot**, and one marked done or
    /// failed is not.
    #[test]
    fn a_claim_never_finished_is_found() {
        let i = icons("icons-unfinished");
        let a = ask(
            &i,
            "j1",
            "g1",
            Ask::Own {
                pattern: PatternAsk::Another,
            },
        );
        let b = ask(
            &i,
            "j2",
            "g2",
            Ask::Own {
                pattern: PatternAsk::Another,
            },
        );
        i.claim().unwrap();
        i.done(&[a]).unwrap();
        let left: Vec<u64> = i.unfinished().unwrap().iter().map(|r| r.seq).collect();
        assert_eq!(left, vec![b]);
        i.failed(&[b], "the process stopped").unwrap();
        assert!(i.unfinished().unwrap().is_empty());
    }

    /// The stored shapes, as `icons.jsonl` holds them.
    #[test]
    fn asks_are_stored_plainly() {
        let to = |a: &Ask| serde_json::to_string(a).unwrap();
        assert_eq!(
            to(&Ask::Group {
                colour: Some(ColourAsk::Colour(GroupColour::Hue(205))),
                pattern: None
            }),
            r#"{"of":"group","colour":{"colour":{"hue":205}}}"#
        );
        assert_eq!(
            to(&Ask::Own {
                pattern: PatternAsk::Family(Family::VStripes)
            }),
            r#"{"of":"own","pattern":{"family":"v-stripes"}}"#
        );
        assert_eq!(
            to(&Ask::Group {
                colour: Some(ColourAsk::Default),
                pattern: Some(PatternAsk::Another)
            }),
            r#"{"of":"group","colour":"default","pattern":"another"}"#
        );
    }
}
