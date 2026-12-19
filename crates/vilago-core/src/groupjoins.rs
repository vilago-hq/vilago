//! **Another person's agent, asked into a group** (#687). Design:
//! `docs/designs/2026-10-01-several-people.md`, Part B.
//!
//! An agent making a group may name another person's agent only when that
//! person is in the group too. The agent is not added then: its own person
//! is asked first, in their Tasks app (#840), and only their Allow there
//! makes the creating agent add it. Until then dc-core holds nothing of the
//! group on that agent's account.
//!
//! A request like the others (`proposals`): put by the harness, decided by
//! its person and nobody else.

use crate::ids::{AgentId, ConvId, HumanId, InstanceKey};
use crate::now;
use crate::proposals::{Line, Proposals};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

/// What happened to a join, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// **The group was made, and this agent waits to be asked into it.**
    Proposed {
        /// The agent's own person, who answers.
        human: HumanId,
        /// The agent to be added.
        agent: AgentId,
        /// Their one-to-one, where the question is put.
        conv: ConvId,
        at: u64,
        /// The group: its id, its name, the agent that made it and who is
        /// in it, as the question shows them.
        grpid: String,
        name: String,
        by: InstanceKey,
        members: Vec<String>,
        /// **Asked for by the person themself** (#840): the asking turn was
        /// its agent answering them in their own one-to-one. A confirmation,
        /// not an approval. Absent on every line before this, which reads as
        /// an approval.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirm: bool,
    },
    /// The harness put the question, as message `msg`.
    Asked {
        proposal: u64,
        /// The chat question's message id, or 0 when this line records a row
        /// or a line instead (#840): 0 is never a message.
        msg: u32,
        at: u64,
        /// The approval row standing for the request (#840).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row: Option<String>,
        /// The open line posted for it (#840).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
    },
    /// The person said no.
    Declined {
        proposal: u64,
        at: u64,
        /// **Why, when nobody said no** (#840): set by
        /// [`crate::proposals::settle_lapsed`] and by a withdraw
        /// ([`crate::proposals::Proposals::withdraw`]), so a request nobody
        /// answered is told apart from a person's no. Absent on every
        /// person's answer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// The person said yes, and the creating agent is to add it.
    Requested { proposal: u64, at: u64 },
    /// It was added.
    Joined { request: u64, at: u64 },
    /// It could not be added, and why.
    Failed {
        request: u64,
        reason: String,
        at: u64,
    },
}

pub type Entry = crate::proposals::Entry<Kind>;

/// What the question is about.
#[derive(Clone, Debug, PartialEq)]
pub struct Join {
    pub grpid: String,
    pub name: String,
    /// The agent that made the group, and adds the one asked about.
    pub by: InstanceKey,
    /// Everybody in it, as they are named in the question.
    pub members: Vec<String>,
}

pub type Proposal = crate::proposals::Proposal<Join>;
pub type Waiting = crate::proposals::Waiting<Join>;

impl Line for Kind {
    type What = Join;

    fn proposal(&self, seq: u64) -> Option<Proposal> {
        let Kind::Proposed {
            confirm,
            human,
            agent,
            conv,
            at,
            grpid,
            name,
            by,
            members,
        } = self
        else {
            return None;
        };
        Some(Proposal {
            confirm: *confirm,
            reason: None,
            seq,
            human: human.clone(),
            asked_by: agent.clone(),
            conv: conv.clone(),
            at: *at,
            what: Join {
                grpid: grpid.clone(),
                name: name.clone(),
                by: by.clone(),
                members: members.clone(),
            },
        })
    }

    fn asked_of(&self) -> Option<(u64, u32)> {
        match self {
            Kind::Asked { proposal, msg, .. } => Some((*proposal, *msg)),
            _ => None,
        }
    }

    fn asked(proposal: u64, msg: u32, at: u64) -> Self {
        Kind::Asked {
            proposal,
            msg,
            at,
            row: None,
            line: None,
        }
    }

    fn lapsed(p: &Proposal, reason: &str, at: u64) -> Self {
        Kind::Declined {
            proposal: p.seq,
            at,
            reason: Some(reason.to_string()),
        }
    }

    fn asked_row(&self) -> Option<(u64, String)> {
        match self {
            Kind::Asked {
                proposal,
                row: Some(row),
                ..
            } => Some((*proposal, row.clone())),
            _ => None,
        }
    }

    fn asked_with_row(proposal: u64, msg: u32, row: String, at: u64) -> Self {
        Kind::Asked {
            proposal,
            msg,
            at,
            row: Some(row),
            line: None,
        }
    }

    fn asked_marker(proposal: u64, row: Option<String>, line: Option<u32>, at: u64) -> Self {
        Kind::Asked {
            proposal,
            msg: 0,
            at,
            row,
            line,
        }
    }

    fn settled_how(&self) -> Option<(u64, crate::proposals::Settled)> {
        use crate::proposals::Settled;
        match self {
            Kind::Requested { proposal, .. } => Some((*proposal, Settled::Allowed)),
            Kind::Declined {
                proposal, reason, ..
            } => Some((
                *proposal,
                match reason {
                    Some(why) => Settled::Because(why.clone()),
                    None => Settled::NotAllowed,
                },
            )),
            _ => None,
        }
    }

    fn answered(p: &Proposal, yes: bool, at: u64) -> Self {
        if yes {
            Kind::Requested {
                proposal: p.seq,
                at,
            }
        } else {
            Kind::Declined {
                reason: None,
                proposal: p.seq,
                at,
            }
        }
    }
}

/// A yes the harness has not carried out.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub request: u64,
    pub human: HumanId,
    pub agent: AgentId,
    pub join: Join,
    /// The agent's one-to-one with its person, where it was to be asked.
    pub conv: ConvId,
    /// **Added with no card** (#2038): nobody was asked, so its person is
    /// told once it's in. False for a yes on a card from before.
    pub with_no_card: bool,
}

pub struct GroupJoins {
    entries: Proposals<Kind>,
}

impl GroupJoins {
    /// The store's shared lines, for what every question store does alike.
    pub fn proposals(&self) -> &crate::proposals::Proposals<Kind> {
        &self.entries
    }

    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Proposals::at(root.join("groupjoins.jsonl")),
        })
    }

    /// **Record that `agent` waits to be asked into the group.** Once per
    /// agent per group: a second ask for the same pair returns the first.
    pub fn propose(
        &self,
        human: &HumanId,
        agent: &AgentId,
        conv: &ConvId,
        join: &Join,
    ) -> Result<u64> {
        let all = self.entries.read_all()?;
        if let Some(e) = all.iter().find(|e| {
            matches!(&e.kind, Kind::Proposed { agent: a, grpid, .. }
                if a == agent && *grpid == join.grpid)
        }) {
            return Ok(e.seq);
        }
        Ok(self
            .entries
            .propose(|_| Kind::Proposed {
                confirm: false,
                human: human.clone(),
                agent: agent.clone(),
                conv: conv.clone(),
                at: now(),
                grpid: join.grpid.clone(),
                name: join.name.clone(),
                by: join.by.clone(),
                members: join.members.clone(),
            })?
            .seq)
    }

    /// **An agent added to another person's group with no card** (#2038;
    /// the person, 25 Nov: "Remove" asking about their agents added to
    /// others' groups): recorded as asked of `agent`'s person and allowed at
    /// once, so it's kept here as every join is, and the harness adds it and
    /// tells them. The proposal's sequence number.
    pub fn propose_allowed(
        &self,
        human: &HumanId,
        agent: &AgentId,
        conv: &ConvId,
        join: &Join,
    ) -> Result<u64> {
        let seq = self.propose(human, agent, conv, join)?;
        self.entries.allow_now(seq, human)?;
        Ok(seq)
    }

    pub fn asked(&self, proposal: u64, msg: u32) -> Result<()> {
        self.entries.asked(proposal, msg)
    }

    /// The person's answer, checked and recorded once.
    pub fn answer(&self, proposal: u64, human: &HumanId, yes: bool) -> Result<Option<Pending>> {
        let Some((request, p)) = self.entries.answer(proposal, human, yes)? else {
            return Ok(None);
        };
        // A person's answer: their card was put to them.
        Ok(Some(Pending {
            request,
            human: p.human,
            agent: p.asked_by,
            join: p.what,
            conv: p.conv,
            with_no_card: false,
        }))
    }

    pub fn waiting(&self, agent: &AgentId) -> Result<Option<Waiting>> {
        self.entries.waiting(agent)
    }

    pub fn waiting_all(&self) -> Result<Vec<Waiting>> {
        self.entries.waiting_all()
    }

    /// Yeses not yet carried out, oldest first.
    pub fn pending(&self) -> Result<Vec<Pending>> {
        let all = self.entries.read_all()?;
        let done: BTreeSet<u64> = all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Joined { request, .. } | Kind::Failed { request, .. } => Some(*request),
                _ => None,
            })
            .collect();
        Ok(all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Requested { proposal, .. } if !done.contains(&e.seq) => {
                    let p = crate::proposals::find(&all, *proposal)?;
                    Some(Pending {
                        request: e.seq,
                        human: p.human,
                        agent: p.asked_by,
                        join: p.what,
                        conv: p.conv,
                        with_no_card: !crate::proposals::was_asked(&all, *proposal),
                    })
                }
                _ => None,
            })
            .collect())
    }

    pub fn joined(&self, request: u64) -> Result<()> {
        self.entries
            .append(|_| Kind::Joined { request, at: now() })?;
        Ok(())
    }

    pub fn failed(&self, request: u64, reason: &str) -> Result<()> {
        self.entries.append(|_| Kind::Failed {
            request,
            reason: reason.to_string(),
            at: now(),
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join() -> Join {
        Join {
            grpid: "g1".into(),
            name: "Family".into(),
            by: InstanceKey::new("yuki", "j1"),
            members: vec!["Yuki".into(), "Mia".into(), "j1".into()],
        }
    }

    /// **Mia's 1 makes it a yes to carry out, once**; her 2 or anybody
    /// else's answer makes nothing.
    #[test]
    fn only_the_agents_own_persons_yes_adds_it() {
        let s = GroupJoins::open(&crate::test_support::scratch("vilago-joins")).unwrap();
        let (mia, m1) = (HumanId("mia".into()), AgentId("m1".into()));
        let conv = ConvId("d:m1|mia".into());
        let p = s.propose(&mia, &m1, &conv, &join()).unwrap();
        assert_eq!(
            s.propose(&mia, &m1, &conv, &join()).unwrap(),
            p,
            "once per group"
        );
        assert!(s.waiting(&m1).unwrap().is_some());
        s.asked(p, 3).unwrap();
        assert!(
            s.answer(p, &HumanId("yuki".into()), true).is_err(),
            "not Yuki's to answer"
        );
        let yes = s.answer(p, &mia, true).unwrap().expect("a yes");
        assert_eq!(s.pending().unwrap(), vec![yes.clone()]);
        s.joined(yes.request).unwrap();
        assert!(s.pending().unwrap().is_empty());

        let q = s
            .propose(&mia, &AgentId("m2".into()), &conv, &join())
            .unwrap();
        s.asked(q, 4).unwrap();
        assert!(s.answer(q, &mia, false).unwrap().is_none(), "a no");
        assert!(s.pending().unwrap().is_empty());
    }
}
