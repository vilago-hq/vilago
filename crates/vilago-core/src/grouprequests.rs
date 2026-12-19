//! **The groups agents were asked to make** (#644): `create_group`'s
//! requests, and how far each got. `grouprequests.jsonl`, beside
//! `agentcards.jsonl`, whose shape it follows.
//!
//! A request goes `Requested`, then `Running` -- claimed by exactly one run of
//! the harness's pass -- then `Made` once dc-core has given the group its id,
//! and ends `Done` or `Failed`. The id is recorded the moment the group exists,
//! before anything is added to it, so a run that dies after that point is
//! resumed in that group, never by making another: a duplicate group in a
//! person's chat list is worse than a request that failed.

use crate::jsonl::{Appender, Seq};
use crate::{AgentId, ConvId, HumanId, InstanceKey, TurnId};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One line of `grouprequests.jsonl`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Line {
    /// `asked_by`, `human`'s agent, was asked in `conv` during `turn` to make
    /// a group called `name` with `agents` (its person's own), opening with
    /// `message`, which the agent wrote.
    Requested {
        seq: u64,
        at: u64,
        human: HumanId,
        asked_by: AgentId,
        conv: ConvId,
        turn: TurnId,
        name: String,
        agents: Vec<AgentId>,
        message: String,
        /// **Other people on the install, by name** (#687), added after the
        /// creating agent is given their contact.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        people: Vec<HumanId>,
        /// **Their agents named too** (#687): each is asked into the group,
        /// in its own person's one-to-one with it, and added on their yes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        others: Vec<InstanceKey>,
    },
    /// One run of the pass claimed `request`; no other may act on it.
    Running { seq: u64, at: u64, request: u64 },
    /// dc-core made the group, and gave it this id.
    Made {
        seq: u64,
        at: u64,
        request: u64,
        grpid: String,
    },
    /// The group was made and its opening line sent.
    Done { seq: u64, at: u64, request: u64 },
    /// It could not be made, and why. Not tried again.
    Failed {
        seq: u64,
        at: u64,
        request: u64,
        why: String,
    },
}

impl Seq for Line {
    fn seq(&self) -> u64 {
        match self {
            Line::Requested { seq, .. }
            | Line::Running { seq, .. }
            | Line::Made { seq, .. }
            | Line::Done { seq, .. }
            | Line::Failed { seq, .. } => *seq,
        }
    }
}

/// A request to make a group.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub seq: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub turn: TurnId,
    pub name: String,
    pub agents: Vec<AgentId>,
    pub message: String,
    pub people: Vec<HumanId>,
    pub others: Vec<InstanceKey>,
}

/// How far a request got.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Asked for, and not yet claimed.
    Pending,
    /// Claimed by a run, with the group's id once dc-core made it.
    Running {
        grpid: Option<String>,
    },
    Done,
    Failed,
}

/// The same request asked again -- the same turn, the same name -- or a
/// claim of a request that is not waiting.
#[derive(Debug)]
struct Taken(u64);

impl std::fmt::Display for Taken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "request {} is already recorded or claimed", self.0)
    }
}

impl std::error::Error for Taken {}

pub struct GroupRequests {
    entries: Appender<Line>,
}

impl GroupRequests {
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Appender::new(root.join("grouprequests.jsonl")),
        })
    }

    /// **Record the request**, and return its number. The same turn asking
    /// for the same name again -- a turn re-run after a failure, a tool called
    /// twice -- gets the number it had, and nothing is written: one group per
    /// ask, however often.
    #[allow(clippy::too_many_arguments)]
    pub fn request(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        name: &str,
        agents: &[AgentId],
        message: &str,
    ) -> Result<u64> {
        self.request_with(human, asked_by, conv, turn, name, agents, message, &[], &[])
    }

    /// [`request`](Self::request), with **other people and their agents**
    /// (#687).
    #[allow(clippy::too_many_arguments)]
    pub fn request_with(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        name: &str,
        agents: &[AgentId],
        message: &str,
        people: &[HumanId],
        others: &[InstanceKey],
    ) -> Result<u64> {
        let at = crate::now();
        let added = self.entries.update(|all, seq| {
            if let Some(r) = requests(all)
                .into_iter()
                .find(|r| r.turn == *turn && r.name == name && r.asked_by == *asked_by)
            {
                return Err(Taken(r.seq).into());
            }
            Ok(Line::Requested {
                seq,
                at,
                human: human.clone(),
                asked_by: asked_by.clone(),
                conv: conv.clone(),
                turn: turn.clone(),
                name: name.to_string(),
                agents: agents.to_vec(),
                message: message.to_string(),
                people: people.to_vec(),
                others: others.to_vec(),
            })
        });
        match added {
            Ok(l) => Ok(l.seq()),
            Err(e) => match e.downcast_ref::<Taken>() {
                Some(Taken(seq)) => Ok(*seq),
                None => Err(e),
            },
        }
    }

    /// Every request with how far it got, oldest first.
    pub fn all(&self) -> Result<Vec<(Request, State)>> {
        let lines = self.entries.read_all()?;
        Ok(requests(&lines)
            .into_iter()
            .map(|r| {
                let s = state_of(&lines, r.seq);
                (r, s)
            })
            .collect())
    }

    /// Every request not yet claimed, oldest first.
    pub fn pending(&self) -> Result<Vec<Request>> {
        Ok(self
            .all()?
            .into_iter()
            .filter(|(_, s)| *s == State::Pending)
            .map(|(r, _)| r)
            .collect())
    }

    /// **Claim `request` for this run**: `true` when it was waiting and is now
    /// this run's, `false` when another run has it or it is over. The check
    /// and the write are one locked update, so two runs cannot both win.
    pub fn claim(&self, request: u64) -> Result<bool> {
        let at = crate::now();
        let claimed = self.entries.update(|all, seq| {
            if state_of(all, request) != State::Pending {
                return Err(Taken(request).into());
            }
            Ok(Line::Running { seq, at, request })
        });
        match claimed {
            Ok(_) => Ok(true),
            Err(e) if e.downcast_ref::<Taken>().is_some() => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn made(&self, request: u64, grpid: &str) -> Result<()> {
        let at = crate::now();
        self.entries.append(|seq| Line::Made {
            seq,
            at,
            request,
            grpid: grpid.to_string(),
        })?;
        Ok(())
    }

    pub fn done(&self, request: u64) -> Result<()> {
        let at = crate::now();
        self.entries.append(|seq| Line::Done { seq, at, request })?;
        Ok(())
    }

    pub fn failed(&self, request: u64, why: &str) -> Result<()> {
        let at = crate::now();
        self.entries.append(|seq| Line::Failed {
            seq,
            at,
            request,
            why: why.to_string(),
        })?;
        Ok(())
    }
}

fn requests(all: &[Line]) -> Vec<Request> {
    all.iter()
        .filter_map(|l| match l {
            Line::Requested {
                seq,
                human,
                asked_by,
                conv,
                turn,
                name,
                agents,
                message,
                people,
                others,
                ..
            } => Some(Request {
                seq: *seq,
                human: human.clone(),
                asked_by: asked_by.clone(),
                conv: conv.clone(),
                turn: turn.clone(),
                name: name.clone(),
                agents: agents.clone(),
                message: message.clone(),
                people: people.clone(),
                others: others.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// How far `request` got, from the lines after it.
fn state_of(all: &[Line], request: u64) -> State {
    let mut state = State::Pending;
    for l in all {
        state = match l {
            Line::Running { request: r, .. } if *r == request => State::Running { grpid: None },
            Line::Made {
                request: r, grpid, ..
            } if *r == request => State::Running {
                grpid: Some(grpid.clone()),
            },
            Line::Done { request: r, .. } if *r == request => State::Done,
            Line::Failed { request: r, .. } if *r == request => State::Failed,
            _ => continue,
        };
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(tag: &str) -> GroupRequests {
        GroupRequests::open(&crate::test_support::scratch(&format!(
            "grouprequests-{tag}"
        )))
        .unwrap()
    }

    fn ask(s: &GroupRequests, turn: &str, name: &str) -> u64 {
        s.request(
            &HumanId("yuki".into()),
            &AgentId("j1".into()),
            &ConvId("d:j1|yuki".into()),
            &TurnId(turn.into()),
            name,
            &[AgentId("j2".into())],
            "Here we are.",
        )
        .unwrap()
    }

    /// **The same turn asking for the same name is one request**, however
    /// often; another name, or another turn, is another.
    #[test]
    fn one_request_per_turn_and_name() {
        let s = store("once");
        let a = ask(&s, "t1", "Crew");
        assert_eq!(ask(&s, "t1", "Crew"), a, "asked again: the same request");
        assert_ne!(ask(&s, "t1", "Garden"), a);
        assert_ne!(ask(&s, "t2", "Crew"), a);
        assert_eq!(s.pending().unwrap().len(), 3);
        // Even once it is over: a re-run turn does not make a second group.
        assert!(s.claim(a).unwrap());
        s.done(a).unwrap();
        assert_eq!(ask(&s, "t1", "Crew"), a);
    }

    /// **One run claims a request, and no other can**; a request over is
    /// claimed by nobody.
    #[test]
    fn a_request_is_claimed_once() {
        let s = store("claim");
        let a = ask(&s, "t1", "Crew");
        assert!(s.claim(a).unwrap());
        assert!(!s.claim(a).unwrap(), "already running");
        assert_eq!(s.all().unwrap()[0].1, State::Running { grpid: None });
        s.made(a, "grp-1").unwrap();
        assert_eq!(
            s.all().unwrap()[0].1,
            State::Running {
                grpid: Some("grp-1".into())
            }
        );
        s.failed(a, "no").unwrap();
        assert!(!s.claim(a).unwrap(), "over");
        assert!(s.pending().unwrap().is_empty());
    }

    /// **Two threads racing to claim one request: exactly one wins.**
    #[test]
    fn two_runs_racing_claim_it_once() {
        let s = std::sync::Arc::new(store("race"));
        let a = ask(&s, "t1", "Crew");
        let won: usize = (0..8)
            .map(|_| {
                let s = s.clone();
                std::thread::spawn(move || s.claim(a).unwrap())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| usize::from(h.join().unwrap()))
            .sum();
        assert_eq!(won, 1);
    }
}
