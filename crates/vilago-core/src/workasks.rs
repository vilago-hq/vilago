//! **Work asked of another person's agent** (#689). Design:
//! `docs/designs/2026-10-01-several-people.md`, Part C.
//!
//! Yuki's j1 may give a row to Mia's m3. The row is made [`State::Asked`]
//! (`crate::State`) and wakes nobody; Mia is asked, in her one-to-one with
//! m3, whether m3 may do it, and for whom: "Yuki's Unu - j1 asks Tri - m3 to
//! do this, for Yuki". Her `1` opens the row, her `2` declines it, and her `3`
//! opens it and lets Yuki's requests reach m3 from then on without asking her
//! ([`Standing`]). **An ask she doesn't answer waits** (#840: nothing
//! expires) until she does, or its asker withdraws it.
//!
//! **What m3 receives is exactly what she was shown**: the row's title and
//! note as they were asked, and the one file it names, staged into m3's
//! inbox when m3 is not in the room it came from. A person's yes to a shown
//! ask counts as their presence for exactly that content, and nothing else
//! of the room it came from (ADR 0001 §5's amendment).

use crate::ids::{AgentId, ConvId, HumanId, InstanceKey};
use crate::now;
use crate::proposals::{Line, Proposals};
use crate::task::TaskId;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// What happened to an ask, in order.
///
/// A line of the store, read and written whole: `Proposed` carries what the
/// question shows, and boxing it would buy nothing a file read notices.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// **The row was made `Asked`, and its addressee's person is to be
    /// asked.**
    Proposed {
        /// The person who answers: the addressee's own.
        human: HumanId,
        /// The agent asked to do it.
        agent: AgentId,
        /// Their one-to-one, where the question is put.
        conv: ConvId,
        at: u64,
        task: TaskId,
        /// Whose request it is (the row's `for_whom`).
        for_whom: HumanId,
        /// The agent that asked.
        by: InstanceKey,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        pointer: String,
        /// Whether a `3` may be given: not for an ask raised in a work turn
        /// on somebody else's request, which is always asked.
        #[serde(default)]
        three: bool,
        /// [`WorkAsk::envoy_room`]. Absent on every other line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        envoy_room: Option<String>,
        /// **Asked for by the person themself** (#840): the asking turn was
        /// its agent answering them in their own one-to-one. A confirmation,
        /// not an approval. Absent on every line before this, which reads as
        /// an approval.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirm: bool,
    },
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
    Requested {
        proposal: u64,
        at: u64,
    },
    /// **Legacy, only ever read** (#1530, F5): an ask nobody answered within
    /// 24 hours, which the harness declined, written by builds from #689 until
    /// #840 took expiry out. Nothing writes it now; a store with one still
    /// reads it as settled.
    Expired {
        proposal: u64,
        at: u64,
    },
    /// The harness opened the row and exchanged the agents' contacts.
    Opened {
        request: u64,
        at: u64,
    },
    /// The yes could not be carried out, and why.
    Failed {
        request: u64,
        reason: String,
        at: u64,
    },
}

pub type Entry = crate::proposals::Entry<Kind>;

/// What the question is about.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkAsk {
    pub task: TaskId,
    pub for_whom: HumanId,
    pub by: InstanceKey,
    pub title: String,
    pub note: Option<String>,
    pub pointer: String,
    pub three: bool,
    /// **The group an envoy handed it on from**, by name (#971 M5; deploy's
    /// review of #1224, S1): set only on an envoy's hand-off, whose question
    /// names it.
    pub envoy_room: Option<String>,
}

pub type Proposal = crate::proposals::Proposal<WorkAsk>;
pub type Waiting = crate::proposals::Waiting<WorkAsk>;

impl Line for Kind {
    type What = WorkAsk;

    fn proposal(&self, seq: u64) -> Option<Proposal> {
        let Kind::Proposed {
            confirm,
            human,
            agent,
            conv,
            at,
            task,
            for_whom,
            by,
            title,
            note,
            pointer,
            three,
            envoy_room,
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
            what: WorkAsk {
                task: task.clone(),
                for_whom: for_whom.clone(),
                by: by.clone(),
                title: title.clone(),
                note: note.clone(),
                pointer: pointer.clone(),
                three: *three,
                envoy_room: envoy_room.clone(),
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
            Kind::Expired { proposal, .. } => Some((*proposal, Settled::Because("expired".into()))),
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
    pub ask: WorkAsk,
    /// The agent's one-to-one with its person, where it was to be asked.
    pub conv: ConvId,
    /// **Taken with no card** (#2038): nobody was asked, so its person is
    /// told once it starts. False for a yes on a card from before.
    pub with_no_card: bool,
}

pub struct WorkAsks {
    entries: Proposals<Kind>,
}

impl WorkAsks {
    /// The store's shared lines, for what every question store does alike.
    pub fn proposals(&self) -> &crate::proposals::Proposals<Kind> {
        &self.entries
    }

    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Proposals::at(root.join("workasks.jsonl")),
        })
    }

    /// Record that `agent`'s person is to be asked about `ask`.
    pub fn propose(
        &self,
        human: &HumanId,
        agent: &AgentId,
        conv: &ConvId,
        ask: &WorkAsk,
    ) -> Result<u64> {
        Ok(self
            .entries
            .propose(|_| Kind::Proposed {
                confirm: false,
                human: human.clone(),
                agent: agent.clone(),
                conv: conv.clone(),
                at: now(),
                task: ask.task.clone(),
                for_whom: ask.for_whom.clone(),
                by: ask.by.clone(),
                title: ask.title.clone(),
                note: ask.note.clone(),
                pointer: ask.pointer.clone(),
                three: ask.three,
                envoy_room: ask.envoy_room.clone(),
            })?
            .seq)
    }

    /// **Work another person's agent takes with no card** (#2038; the
    /// person, 25 Nov: "Remove" asking about others' or visitors' work for
    /// their agents): recorded as asked of `agent`'s person and allowed at
    /// once, so it's kept here as every ask is, and the harness opens the row
    /// and tells them. The proposal's sequence number.
    pub fn propose_allowed(
        &self,
        human: &HumanId,
        agent: &AgentId,
        conv: &ConvId,
        ask: &WorkAsk,
    ) -> Result<u64> {
        let seq = self.propose(human, agent, conv, ask)?;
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
            ask: p.what,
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

    /// Every answer, oldest first: the asks declined, whose rows the harness
    /// has to decline, and the yeses not yet carried out.
    pub fn read_all(&self) -> Result<Vec<Entry>> {
        self.entries.read_all()
    }

    /// Yeses not yet carried out, oldest first.
    pub fn pending(&self) -> Result<Vec<Pending>> {
        let all = self.entries.read_all()?;
        let done: BTreeSet<u64> = all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Opened { request, .. } | Kind::Failed { request, .. } => Some(*request),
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
                        ask: p.what,
                        conv: p.conv,
                        with_no_card: !crate::proposals::was_asked(&all, *proposal),
                    })
                }
                _ => None,
            })
            .collect())
    }

    pub fn opened(&self, request: u64) -> Result<()> {
        self.entries
            .append(|_| Kind::Opened { request, at: now() })?;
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

/// **The standing yeses** (#689): a person's `3` -- requests for `for_whom`
/// may reach their agent `agent` without asking them. Keyed by the agent's
/// person, then `for_whom`, then the agent. Shown, given and taken back on
/// the Tasks card in the person's one-to-one with that agent. A file that will not parse reads as nobody's, which asks rather
/// than lets through.
pub struct Standing {
    store: crate::json::Store<BTreeMap<String, BTreeMap<String, BTreeSet<String>>>>,
}

impl Standing {
    pub fn open(home: &Path) -> Self {
        Self {
            store: crate::json::Store::new(home.join("standing-yes.json")),
        }
    }

    /// Whether `human` lets `for_whom`'s requests reach their `agent`.
    pub fn allows(&self, human: &HumanId, for_whom: &HumanId, agent: &AgentId) -> bool {
        self.store
            .load()
            .get(&human.0)
            .and_then(|by| by.get(&for_whom.0))
            .is_some_and(|agents| agents.contains(&agent.0))
    }

    /// Give or take back `human`'s standing yes.
    pub fn set(
        &self,
        human: &HumanId,
        for_whom: &HumanId,
        agent: &AgentId,
        on: bool,
    ) -> Result<()> {
        self.store.update(|all| {
            let mine = all.entry(human.0.clone()).or_default();
            let theirs = mine.entry(for_whom.0.clone()).or_default();
            if on {
                theirs.insert(agent.0.clone());
            } else {
                theirs.remove(&agent.0);
            }
            if theirs.is_empty() {
                mine.remove(&for_whom.0);
            }
            if mine.is_empty() {
                all.remove(&human.0);
            }
        })
    }

    /// **Take every standing yes for `agent` away** (#2214), as its person
    /// removes it: nobody's requests reach an agent that isn't there.
    pub fn forget_agent(&self, human: &HumanId, agent: &AgentId) -> Result<()> {
        if !self.store.load().contains_key(&human.0) {
            return Ok(());
        }
        self.store.update(|all| {
            if let Some(mine) = all.get_mut(&human.0) {
                for theirs in mine.values_mut() {
                    theirs.remove(&agent.0);
                }
                mine.retain(|_, agents| !agents.is_empty());
                if mine.is_empty() {
                    all.remove(&human.0);
                }
            }
        })
    }

    /// `human`'s standing yeses: whose requests reach which of their agents.
    pub fn of(&self, human: &HumanId) -> Vec<(HumanId, AgentId)> {
        self.store
            .load()
            .get(&human.0)
            .into_iter()
            .flat_map(|by| {
                by.iter().flat_map(|(w, agents)| {
                    agents
                        .iter()
                        .map(move |a| (HumanId(w.clone()), AgentId(a.clone())))
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(three: bool) -> WorkAsk {
        WorkAsk {
            task: TaskId("t9".into()),
            for_whom: HumanId("yuki".into()),
            by: InstanceKey::new("yuki", "j1"),
            title: "design the poster".into(),
            note: Some("for the bake sale".into()),
            pointer: "poster-brief.md".into(),
            three,
            envoy_room: None,
        }
    }

    /// **Only Mia answers, once**; a yes is carried out once.
    #[test]
    fn only_the_agents_own_person_answers_and_a_yes_is_carried_out_once() {
        let d = crate::test_support::scratch("vilago-workasks");
        let s = WorkAsks::open(&d).unwrap();
        let (mia, m3) = (HumanId("mia".into()), AgentId("m3".into()));
        let p = s
            .propose(&mia, &m3, &ConvId("d:m3|mia".into()), &ask(true))
            .unwrap();
        s.asked(p, 5).unwrap();
        assert!(
            s.answer(p, &HumanId("yuki".into()), true).is_err(),
            "not Yuki's"
        );
        let yes = s.answer(p, &mia, true).unwrap().expect("a yes");
        assert_eq!(yes.ask.title, "design the poster");
        assert_eq!(s.pending().unwrap(), vec![yes.clone()]);
        s.opened(yes.request).unwrap();
        assert!(s.pending().unwrap().is_empty());
    }

    #[test]
    fn a_standing_yes_is_given_found_and_taken_back() {
        let d = crate::test_support::scratch("vilago-standing");
        let s = Standing::open(&d);
        let (mia, yuki, sam, m3) = (
            HumanId("mia".into()),
            HumanId("yuki".into()),
            HumanId("sam".into()),
            AgentId("m3".into()),
        );
        assert!(!s.allows(&mia, &yuki, &m3));
        s.set(&mia, &yuki, &m3, true).unwrap();
        assert!(s.allows(&mia, &yuki, &m3));
        assert!(!s.allows(&mia, &sam, &m3), "Yuki's, not Sam's");
        assert_eq!(s.of(&mia), vec![(yuki.clone(), m3.clone())]);
        s.set(&mia, &yuki, &m3, false).unwrap();
        assert!(!s.allows(&mia, &yuki, &m3));
        assert!(s.of(&mia).is_empty());
    }
}
