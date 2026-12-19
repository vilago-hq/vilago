//! Tools a human asked for through their agent, and what became of them.
//!
//! **An agent does not install anything, and it does not approve anything
//! either.** It asks the harness, and the harness runs mise -- outside
//! landlock, as the harness uid. An agent is confined precisely so it cannot
//! do that.
//!
//! **What stands between an agent and that is the person, heard directly.**
//! The harness posts the question itself, in the agent's one-to-one with its
//! person, naming the exact spec it would install; the person replies `1` or
//! `2`; the harness intercepts that reply -- matched to their signing key,
//! before any turn -- and only then installs. The agent can ask. It cannot
//! answer, and it cannot misdescribe what it asked for, because the person
//! reads the spec in the harness's words.
//!
//! This replaced a gate that looked like the same thing and was not: the
//! agent confirmed with a token in a later turn, and the harness checked only
//! that some later message had arrived. The "yes" was the agent's claim. The
//! merge agent's review of #281 found it; nothing had exercised it.
//!
//! **This records SPECS, never paths** (owner, 2026-09-24):
//! `aqua:BurntSushi/ripgrep`, not `~/.local/share/mise/installs/...`. The path is re-resolved through
//! mise every time a grant set is built, so an upgrade moves it and there is
//! nothing to re-point — the same choice made for a provider's `bin` in #263,
//! and the failure that choice avoids was MEASURED the same day: a `gh`
//! toolchain root written into `config.toml` carried the version twice, and a
//! prune of the old install would have made the WHOLE config fail to load and
//! the harness refuse to start.
//!
//! It is also why the harness never writes `config.toml`. That file is the
//! operator's; this one is the harness's.
//!
//! **Settled, not deleted.** An install that failed records why, so "I asked
//! for go and there is no go" has an answer that is not silence.

use crate::ids::{AgentId, ConvId, HumanId};
use crate::now;
use crate::proposals::{Line, Proposals};
use crate::provision::TurnId;
use crate::task::TaskId;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What happened, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// **An agent asked, and nothing has been decided.** No install has run.
    Proposed {
        human: HumanId,
        asked_by: AgentId,
        conv: ConvId,
        /// A short id for the row. Nothing carries it: the person answers the
        /// harness's question, not a token.
        token: String,
        /// The turn that asked. Recorded, not checked: see
        /// [`crate::proposals::answerable`].
        turn: TurnId,
        at: u64,
        /// The tool as it was asked for: `ripgrep`. For people to read.
        tool: String,
        version: String,
        /// **What will actually be installed, resolved when it was ASKED:**
        /// `aqua:BurntSushi/ripgrep`. The person is shown this, it is what
        /// `mise install` is given, and it is what the grant set is resolved
        /// from -- never the plain name again. MEASURED 2026-09-24: `ripgrep`
        /// and `aqua:BurntSushi/ripgrep` install to different directories, and
        /// a registry update between the question and the answer could change
        /// what a plain name means after the person approved the earlier one.
        #[serde(default)]
        spec: String,
        /// **The row a work turn was on when it asked** (#346). While this
        /// question is unsettled the row waits, Claimed; when it settles the
        /// harness hands the row back ([`Installs::settled_rows`]), or fails
        /// it with the reason. Absent for a question asked from any other
        /// turn, and in every entry written before this field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<TaskId>,
        /// **Asked for by the person themself** (#840): the asking turn was
        /// its agent answering them in their own one-to-one. A confirmation,
        /// not an approval. Absent on every line before this, which reads as
        /// an approval.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirm: bool,
        /// **The agent's own words** for why it asks (#840 PR 3, LLD §3.4).
        /// Absent when it gave none, and on every line before this.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// **A removal, not an install** (Yuki, 2026-10-09): `mise uninstall`
        /// on a yes, and the tool leaves every agent's PATH. Asked and
        /// decided as an install is. Absent, and false, on every line before.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        remove: bool,
    },
    /// **The harness put the question to the person**, as message `msg` on the
    /// asking agent's account, in its one-to-one with them. Repeated when the
    /// question is posted again; the latest counts.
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
    /// The person said yes and the harness is to run the install.
    Requested { proposal: u64, at: u64 },
    /// It is on disk.
    Installed {
        request: u64,
        tool: String,
        version: String,
        at: u64,
    },
    /// **It is gone** (Yuki, 2026-10-09): a removal the person said yes to was
    /// carried out, and the tool is off every agent's PATH from its next
    /// turn -- [`Installs::tools`] reads this.
    Removed { request: u64, tool: String, at: u64 },
    /// It is not, and this is why.
    Failed {
        request: u64,
        tool: String,
        reason: String,
        at: u64,
    },
    /// **The room was told, or telling it was attempted.** Recorded BEFORE the
    /// message is sent, so an announcement goes out at most once: a message
    /// repeated at every housekeeping tick because a send kept failing is
    /// worse than one that was lost.
    Announced { request: u64, at: u64 },
    /// **The row that asked was dealt with** (#346): handed back after an
    /// install, or failed after a no, a failure or no answer. Recorded BEFORE
    /// the harness acts, like [`Kind::Announced`], so a row is handed back or
    /// failed at most once.
    Resumed { proposal: u64, at: u64 },
}

pub type Entry = crate::proposals::Entry<Kind>;

/// One tool approved here and on disk ([`Installs::approved`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Approved {
    /// The name it was asked for by: `ripgrep`.
    pub tool: String,
    /// What was installed: `aqua:BurntSushi/ripgrep`.
    pub spec: String,
    pub version: String,
}

/// **What the harness itself runs on, and why** (Yuki, 2026-10-09: a removal
/// of one is refused, saying why). By spec, or by the name the harness
/// fetches it under. `captools` keeps its own constants in step with this
/// (`the_harness_needs_what_captools_installs`).
pub const HARNESS_NEEDS: &[(&str, &str)] = &[
    (
        "aqua:astral-sh/uv",
        "the harness installs the mail and calendar tools with it",
    ),
    ("github:planetaryescape/mxr", "mail runs on it"),
    ("claude", "agents run on Claude Code with it"),
    ("codex", "agents run on Codex with it"),
];

/// **Why the harness needs `tool` (or `spec`)**, when it does.
pub fn harness_needs(tool: &str, spec: &str) -> Option<&'static str> {
    HARNESS_NEEDS
        .iter()
        .find(|(name, _)| *name == spec || *name == tool)
        .map(|(_, why)| *why)
}

/// What an install question asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Install {
    pub tool: String,
    pub version: String,
    pub spec: String,
    /// The row that asked, when a work turn did (#346).
    pub task: Option<TaskId>,
    /// **A removal, not an install** (see [`Kind::Proposed::remove`]).
    pub remove: bool,
}

impl Install {
    /// What `mise install` is given: the resolved spec, or the tool for a row
    /// written before specs were recorded.
    pub fn installs(&self) -> &str {
        if self.spec.is_empty() {
            &self.tool
        } else {
            &self.spec
        }
    }
}

/// A proposal, as the harness needs it to ask the question.
pub type Proposal = crate::proposals::Proposal<Install>;

/// A proposal waiting on its person.
pub type Waiting = crate::proposals::Waiting<Install>;

impl Line for Kind {
    type What = Install;

    fn proposal(&self, seq: u64) -> Option<Proposal> {
        let Kind::Proposed {
            confirm,
            reason,
            human,
            asked_by,
            conv,
            at,
            tool,
            version,
            spec,
            task,
            remove,
            ..
        } = self
        else {
            return None;
        };
        Some(Proposal {
            confirm: *confirm,
            reason: reason.clone(),
            seq,
            human: human.clone(),
            asked_by: asked_by.clone(),
            conv: conv.clone(),
            at: *at,
            what: Install {
                tool: tool.clone(),
                version: version.clone(),
                spec: spec.clone(),
                task: task.clone(),
                remove: *remove,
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
        let proposal = p.seq;
        if yes {
            Kind::Requested { proposal, at }
        } else {
            Kind::Declined {
                proposal,
                at,
                reason: None,
            }
        }
    }
}

/// One approved request the harness has not acted on yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub request: u64,
    pub human: HumanId,
    pub tool: String,
    /// What is installed: see [`Kind::Proposed::spec`].
    pub spec: String,
    /// **The version the person said yes to**, recorded at proposal time.
    pub version: String,
    pub conv: ConvId,
    pub asked_by: AgentId,
    /// **Remove it rather than install it** (see [`Kind::Proposed::remove`]).
    pub remove: bool,
}

/// An install that finished, one way or the other, and has not been said in
/// the room yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub request: u64,
    pub human: HumanId,
    pub tool: String,
    pub conv: ConvId,
    pub asked_by: AgentId,
    /// `Ok(version)` or `Err(why)`.
    pub result: std::result::Result<String, String>,
    /// **A removal that finished** (see [`Kind::Removed`]): `result` is `Ok`
    /// with the version that was removed.
    pub removed: bool,
}

pub struct Installs {
    entries: Proposals<Kind>,
}

impl Installs {
    /// One store for the whole install, beside the others.
    ///
    /// **Install-wide, deliberately** (owner): a tool installed at one human's
    /// request is available to every human and their agents.
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Proposals::at(root.join("installs.jsonl")),
        })
    }

    /// Record the question. Nothing is installed and nothing is decided.
    #[allow(clippy::too_many_arguments)]
    pub fn propose(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        tool: &str,
        version: &str,
        spec: &str,
    ) -> Result<Proposal> {
        self.propose_for(human, asked_by, conv, turn, tool, version, spec, None)
    }

    /// [`Installs::propose`], **naming the row that asked** when a work turn
    /// did (#346), so the row waits for the answer and is handed back or
    /// failed when it comes.
    #[allow(clippy::too_many_arguments)]
    pub fn propose_for(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        tool: &str,
        version: &str,
        spec: &str,
        task: Option<&TaskId>,
    ) -> Result<Proposal> {
        self.propose_for_as(
            human, asked_by, conv, turn, tool, version, spec, task, false,
        )
    }

    /// [`Self::propose_for`], **saying whether its person asked for it** (#840):
    /// `confirm` true is a confirmation, false an approval (LLD §1).
    #[allow(clippy::too_many_arguments)]
    pub fn propose_for_as(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        tool: &str,
        version: &str,
        spec: &str,
        task: Option<&TaskId>,
        confirm: bool,
    ) -> Result<Proposal> {
        self.propose_for_as_with_reason(
            human, asked_by, conv, turn, tool, version, spec, task, confirm, None,
        )
    }

    /// [`Self::propose_for_as`], **with the agent's own words for why** (#840 PR
    /// 3, LLD §3.4).
    #[allow(clippy::too_many_arguments)]
    pub fn propose_for_as_with_reason(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        tool: &str,
        version: &str,
        spec: &str,
        task: Option<&TaskId>,
        confirm: bool,
        reason: Option<&str>,
    ) -> Result<Proposal> {
        let at = now();
        self.entries.propose(|seq| Kind::Proposed {
            confirm,
            reason: reason.map(str::to_string),
            human: human.clone(),
            asked_by: asked_by.clone(),
            conv: conv.clone(),
            token: format!("{seq:06x}"),
            turn: turn.clone(),
            at,
            tool: tool.to_string(),
            version: version.to_string(),
            spec: spec.to_string(),
            task: task.cloned(),
            remove: false,
        })
    }

    /// **Ask to remove an approved tool** (Yuki, 2026-10-09): asked and decided
    /// as an install is -- `confirm` when its person asked for it themself --
    /// and on a yes the harness runs `mise uninstall` and records
    /// [`Kind::Removed`]. `spec` and `version` are the tool's as approved.
    #[allow(clippy::too_many_arguments)]
    pub fn propose_removal(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        tool: &str,
        version: &str,
        spec: &str,
        confirm: bool,
        reason: Option<&str>,
    ) -> Result<Proposal> {
        let at = now();
        self.entries.propose(|seq| Kind::Proposed {
            confirm,
            reason: reason.map(str::to_string),
            human: human.clone(),
            asked_by: asked_by.clone(),
            conv: conv.clone(),
            token: format!("{seq:06x}"),
            turn: turn.clone(),
            at,
            tool: tool.to_string(),
            version: version.to_string(),
            spec: spec.to_string(),
            task: None,
            remove: true,
        })
    }

    /// The store's shared lines, for what every question store does alike.
    pub fn proposals(&self) -> &Proposals<Kind> {
        &self.entries
    }

    /// Record that the harness posted the question, as message `msg`.
    pub fn asked(&self, proposal: u64, msg: u32) -> Result<()> {
        self.entries.asked(proposal, msg)
    }

    /// **The person's answer**, checked and recorded once:
    /// [`Proposals::answer`]. `Some` is the install to run, on a yes.
    pub fn answer(&self, proposal: u64, human: &HumanId, yes: bool) -> Result<Option<Pending>> {
        Ok(self
            .entries
            .answer(proposal, human, yes)?
            .map(|(request, p)| pending_from(request, &p)))
    }

    /// **Yes with no question put** (#2037): the install, or the removal, of
    /// an agent whose person's own it is, carried out at once. `proposal` is
    /// the request just recorded; `Pending` is what to run.
    pub fn allow_now(&self, proposal: u64, human: &HumanId) -> Result<Pending> {
        let (request, p) = self.entries.allow_now(proposal, human)?;
        Ok(pending_from(request, &p))
    }

    /// The oldest live proposal by `asked_by`: [`Proposals::waiting`].
    pub fn waiting(&self, asked_by: &AgentId) -> Result<Option<Waiting>> {
        self.entries.waiting(asked_by)
    }

    /// Every agent's oldest live proposal, from one read.
    pub fn waiting_all(&self) -> Result<Vec<Waiting>> {
        self.entries.waiting_all()
    }

    /// Approved requests the harness has not finished.
    pub fn pending(&self) -> Result<Vec<Pending>> {
        let all = self.entries.read_all()?;
        let done: std::collections::HashSet<u64> = all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Installed { request, .. }
                | Kind::Removed { request, .. }
                | Kind::Failed { request, .. } => Some(*request),
                _ => None,
            })
            .collect();
        Ok(all
            .iter()
            .filter(|e| !done.contains(&e.seq))
            .filter_map(|e| match &e.kind {
                Kind::Requested { proposal, .. } => {
                    crate::proposals::find(&all, *proposal).map(|p| pending_from(e.seq, &p))
                }
                _ => None,
            })
            .collect())
    }

    pub fn installed_ok(&self, request: u64, tool: &str, version: &str) -> Result<Entry> {
        self.entries.append(|_| Kind::Installed {
            request,
            tool: tool.to_string(),
            version: version.to_string(),
            at: now(),
        })
    }

    /// **A removal was carried out** (see [`Kind::Removed`]).
    pub fn removed_ok(&self, request: u64, tool: &str) -> Result<Entry> {
        self.entries.append(|_| Kind::Removed {
            request,
            tool: tool.to_string(),
            at: now(),
        })
    }

    pub fn failed(&self, request: u64, tool: &str, reason: &str) -> Result<Entry> {
        self.entries.append(|_| Kind::Failed {
            request,
            tool: tool.to_string(),
            reason: reason.to_string(),
            at: now(),
        })
    }

    /// Finished installs nobody has been told about.
    ///
    /// The second pass, like provisioning's introductions: the install runs off
    /// the event loop and may finish between ticks, or before a restart, so
    /// "was the room told" is answered from this file rather than from memory.
    pub fn unannounced(&self) -> Result<Vec<Outcome>> {
        let all = self.entries.read_all()?;
        let told: std::collections::HashSet<u64> = all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Announced { request, .. } => Some(*request),
                _ => None,
            })
            .collect();
        let mut out = Vec::new();
        for e in &all {
            let (request, result) = match &e.kind {
                Kind::Installed {
                    request, version, ..
                } => (*request, Ok(version.clone())),
                Kind::Removed { request, .. } => (*request, Ok(String::new())),
                Kind::Failed {
                    request, reason, ..
                } => (*request, Err(reason.clone())),
                _ => continue,
            };
            if told.contains(&request) {
                continue;
            }
            let Some(Kind::Requested { proposal, .. }) =
                all.iter().find(|x| x.seq == request).map(|x| &x.kind)
            else {
                continue;
            };
            let Some(p) = crate::proposals::find(&all, *proposal) else {
                continue;
            };
            let removed = p.what.remove;
            let result = match result {
                Ok(_) if removed => Ok(p.what.version.clone()),
                r => r,
            };
            out.push(Outcome {
                request,
                human: p.human,
                tool: p.what.tool,
                conv: p.conv,
                asked_by: p.asked_by,
                result,
                removed,
            });
        }
        Ok(out)
    }

    pub fn announced(&self, request: u64) -> Result<Entry> {
        self.entries
            .append(|_| Kind::Announced { request, at: now() })
    }

    /// **Every spec that reached disk**, each once, in the order installed.
    ///
    /// What a grant set is built from. Specs, never paths: the path is mise's
    /// answer at the moment of spawning -- see `mise::tool_roots`.
    ///
    /// **In the order things happened, so a removal takes a tool out** (Yuki,
    /// 2026-10-09): an install adds its spec, a removal of that spec drops
    /// it, and an install after that brings it back.
    pub fn tools(&self) -> Result<Vec<String>> {
        Ok(self.approved()?.into_iter().map(|a| a.spec).collect())
    }

    /// **Every tool approved here and on disk, as it was approved** (Yuki,
    /// 2026-10-09): what a removal can be asked for -- the name it was asked
    /// by, the spec installed, the version installed -- in the order
    /// [`Installs::tools`] gives the specs.
    pub fn approved(&self) -> Result<Vec<Approved>> {
        let all = self.entries.read_all()?;
        let mut out: Vec<Approved> = Vec::new();
        for e in &all {
            let (request, gone) = match &e.kind {
                Kind::Installed { request, .. } => (request, false),
                Kind::Removed { request, .. } => (request, true),
                _ => continue,
            };
            let Some(Kind::Requested { proposal, .. }) =
                all.iter().find(|x| x.seq == *request).map(|x| &x.kind)
            else {
                continue;
            };
            let Some(p) = crate::proposals::find(&all, *proposal) else {
                continue;
            };
            let spec = p.what.installs().to_string();
            if gone {
                out.retain(|a| a.spec != spec);
            } else if let Some(seen) = out.iter_mut().find(|a| a.spec == spec) {
                if let Kind::Installed { version, .. } = &e.kind {
                    seen.version = version.clone();
                }
            } else {
                let Kind::Installed { tool, version, .. } = &e.kind else {
                    continue;
                };
                out.push(Approved {
                    tool: tool.clone(),
                    spec,
                    version: version.clone(),
                });
            }
        }
        Ok(out)
    }

    /// **Every tool recorded as installed, at the version last installed**
    /// (#869): `(tool, version)` as `mise install` was given them, each once.
    /// What [`crate::mise`] is asked to put back when a tool's files are gone.
    pub fn installed_versions(&self) -> Result<Vec<(String, String)>> {
        Ok(self
            .installed_versions_at()?
            .into_iter()
            .map(|(tool, version, _)| (tool, version))
            .collect())
    }

    /// [`Installs::installed_versions`] with when each was installed, so the
    /// nightly update's records can be laid over it in time order (#808,
    /// `toolupdates::current_versions`).
    pub fn installed_versions_at(&self) -> Result<Vec<(String, String, u64)>> {
        let mut out: Vec<(String, String, u64)> = Vec::new();
        for e in &self.entries.read_all()? {
            // **A removal takes it off the list** that a lost tool is put back
            // from (#869) and that the nightly update keeps current (#808).
            if let Kind::Removed { tool, .. } = &e.kind {
                out.retain(|(t, _, _)| t != tool);
                continue;
            }
            let Kind::Installed {
                tool, version, at, ..
            } = &e.kind
            else {
                continue;
            };
            match out.iter_mut().find(|(t, _, _)| t == tool) {
                Some(seen) => {
                    seen.1 = version.clone();
                    seen.2 = *at;
                }
                None => out.push((tool.clone(), version.clone(), *at)),
            }
        }
        Ok(out)
    }

    pub fn path(&self) -> PathBuf {
        self.entries.path().to_path_buf()
    }

    pub fn read_all(&self) -> Result<Vec<Entry>> {
        self.entries.read_all()
    }

    /// **The rows waiting on an install** (#346): named by a question that
    /// has not settled -- unanswered and unexpired, or answered yes and not
    /// yet installed or failed -- **or that settled and has not been dealt
    /// with yet** ([`Installs::settled_rows`] deals with those). The sweep and
    /// boot recovery leave these alone: Claimed, with nobody working them, is
    /// what waiting looks like, and a row whose install landed while the
    /// harness was down is handed back once, by the settling step, not twice.
    pub fn waiting_rows(&self) -> Result<std::collections::BTreeSet<TaskId>> {
        let all = self.entries.read_all()?;
        let dealt = resumed_of(&all);
        Ok(row_outcomes(&all)
            .into_iter()
            .filter(|(p, _)| !dealt.contains(&p.seq))
            .map(|(p, _)| p.what.task.expect("row_outcomes keeps only rows"))
            .collect())
    }

    /// **The rows whose question has settled and that nobody has dealt with**
    /// (#346), oldest first. Each is returned until [`Installs::resumed`]
    /// records it.
    pub fn settled_rows(&self) -> Result<Vec<RowOutcome>> {
        let all = self.entries.read_all()?;
        let resumed = resumed_of(&all);
        Ok(row_outcomes(&all)
            .into_iter()
            .filter(|(p, _)| !resumed.contains(&p.seq))
            .filter_map(|(p, settled)| {
                Some(RowOutcome {
                    proposal: p.seq,
                    task: p.what.task?,
                    tool: p.what.tool,
                    human: p.human,
                    asked_by: p.asked_by,
                    settled: settled?,
                })
            })
            .collect())
    }

    /// **The installs asked from a turn with no row that landed at or after
    /// `since`, and that nobody has carried on from** (#2058), oldest first:
    /// each is returned until [`Installs::resumed`] records it, and its agent
    /// gets a row to carry on. A removal isn't one, nor is an install that
    /// landed before `since` -- before this was kept, or while the harness was
    /// down for longer -- whose room was told, and that's all.
    pub fn landed_unrowed(&self, since: u64) -> Result<Vec<Landed>> {
        let all = self.entries.read_all()?;
        let resumed = resumed_of(&all);
        Ok(all
            .iter()
            .filter_map(|e| e.kind.proposal(e.seq))
            .filter(|p| p.what.task.is_none() && !p.what.remove && !resumed.contains(&p.seq))
            .filter_map(|p| {
                let request = all.iter().find_map(|e| match &e.kind {
                    Kind::Requested { proposal, .. } if *proposal == p.seq => Some(e.seq),
                    _ => None,
                })?;
                let version = all.iter().find_map(|e| match &e.kind {
                    Kind::Installed {
                        request: r,
                        version,
                        at,
                        ..
                    } if *r == request && *at >= since => Some(version.clone()),
                    _ => None,
                })?;
                Some(Landed {
                    proposal: p.seq,
                    tool: p.what.tool,
                    version,
                    human: p.human,
                    asked_by: p.asked_by,
                    conv: p.conv,
                })
            })
            .collect())
    }

    /// Record that the row a question named was dealt with, before the
    /// harness deals with it -- at most once, like [`Installs::announced`];
    /// and for one with no row, that its agent was given one to carry on
    /// ([`Installs::landed_unrowed`]).
    pub fn resumed(&self, proposal: u64) -> Result<Entry> {
        self.entries.append(|_| Kind::Resumed {
            proposal,
            at: now(),
        })
    }
}

/// How a question that named a row came out (#346).
#[derive(Clone, Debug, PartialEq)]
pub enum Settled {
    /// On disk, at this version.
    Installed { version: String },
    /// The person said no.
    Declined,
    /// The person said yes and the install did not work, with why.
    Failed { reason: String },
}

/// A row whose question has settled, for the harness to hand back or fail.
#[derive(Clone, Debug, PartialEq)]
pub struct RowOutcome {
    pub proposal: u64,
    pub task: TaskId,
    pub tool: String,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub settled: Settled,
}

/// **An install asked from a turn with no row, on disk** (#2058), for its
/// agent to carry on from ([`Installs::landed_unrowed`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Landed {
    pub proposal: u64,
    pub tool: String,
    pub version: String,
    pub human: HumanId,
    pub asked_by: AgentId,
    /// The chat it was asked in.
    pub conv: ConvId,
}

/// The proposals whose row has been dealt with.
fn resumed_of(all: &[Entry]) -> std::collections::HashSet<u64> {
    all.iter()
        .filter_map(|e| match &e.kind {
            Kind::Resumed { proposal, .. } => Some(*proposal),
            _ => None,
        })
        .collect()
}

/// Every proposal that names a row, with how it settled -- `None` while it
/// has not. At `now`, because expiry is the one outcome nothing records.
/// Why `proposal` was declined, when nobody said no.
fn declined_because(all: &[Entry], proposal: u64) -> Option<String> {
    all.iter().find_map(|e| match &e.kind {
        Kind::Declined {
            proposal: p,
            reason: Some(why),
            ..
        } if *p == proposal => Some(why.clone()),
        _ => None,
    })
}

fn row_outcomes(all: &[Entry]) -> Vec<(Proposal, Option<Settled>)> {
    all.iter()
        .filter_map(|e| e.kind.proposal(e.seq))
        .filter(|p| p.what.task.is_some())
        .map(|p| {
            let answer = all.iter().find_map(|e| match &e.kind {
                Kind::Declined { proposal, .. } if *proposal == p.seq => Some(None),
                Kind::Requested { proposal, .. } if *proposal == p.seq => Some(Some(e.seq)),
                _ => None,
            });
            let settled = match answer {
                // **Settled without its person's no** -- withdrawn by its
                // agent, or lapsed at the first 2c boot -- the row is failed
                // with why, not "Yuki said no" (2c's final review).
                Some(None) => Some(match declined_because(all, p.seq) {
                    Some(why) => Settled::Failed { reason: why },
                    None => Settled::Declined,
                }),
                Some(Some(request)) => all.iter().find_map(|e| match &e.kind {
                    Kind::Installed {
                        request: r,
                        version,
                        ..
                    } if *r == request => Some(Settled::Installed {
                        version: version.clone(),
                    }),
                    Kind::Failed {
                        request: r, reason, ..
                    } if *r == request => Some(Settled::Failed {
                        reason: reason.clone(),
                    }),
                    _ => None,
                }),
                // Unanswered is no outcome (#840 2c: nothing expires).
                None => None,
            };
            (p, settled)
        })
        .collect()
}

fn pending_from(request: u64, p: &Proposal) -> Pending {
    Pending {
        request,
        human: p.human.clone(),
        tool: p.what.tool.clone(),
        spec: p.what.installs().to_string(),
        version: p.what.version.clone(),
        conv: p.conv.clone(),
        asked_by: p.asked_by.clone(),
        remove: p.what.remove,
    }
}

#[cfg(test)]
mod asking_before_installing {
    use super::*;

    fn rig(tag: &str) -> (Installs, HumanId, AgentId, ConvId) {
        let d = crate::test_support::scratch(&format!("vilago-installs-{tag}"));
        (
            Installs::open(&d).unwrap(),
            HumanId("yuki".into()),
            AgentId("yuki/j2".into()),
            ConvId("room-1".into()),
        )
    }

    fn propose(s: &Installs, h: &HumanId, a: &AgentId, c: &ConvId, tool: &str) -> Proposal {
        s.propose(
            h,
            a,
            c,
            &TurnId::message("ask@x"),
            tool,
            "1.27.1",
            &format!("core:{tool}"),
        )
        .unwrap()
    }

    /// The ordinary path: the harness asks, and the person replies `1`.
    fn approve(s: &Installs, p: &Proposal, h: &HumanId) -> Pending {
        s.asked(p.seq, 1).unwrap();
        s.answer(p.seq, h, true)
            .unwrap()
            .expect("a yes is a request")
    }

    /// **What was approved is what is installed**: the spec resolved when it
    /// was asked, and the version the person saw -- not a plain name resolved
    /// again later, and not whatever `latest` has become.
    #[test]
    fn a_yes_queues_exactly_the_spec_and_version_that_were_shown() {
        let (s, h, a, c) = rig("spec");
        let p = s
            .propose(
                &h,
                &a,
                &c,
                &TurnId::message("m"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
            )
            .unwrap();
        let pend = approve(&s, &p, &h);
        assert_eq!(pend.spec, "aqua:BurntSushi/ripgrep");
        assert_eq!(pend.version, "15.1.0");
        assert_eq!(pend.tool, "ripgrep", "the name stays, for people to read");
        assert_eq!(pend.conv, c);
        assert_eq!(pend.asked_by, a);
        assert_eq!(s.pending().unwrap(), vec![pend]);
    }

    /// **One answer per question**, including two deliveries of one message.
    #[test]
    fn an_answer_counts_once() {
        let (s, h, a, c) = rig("once");
        let p = propose(&s, &h, &a, &c, "go");
        approve(&s, &p, &h);
        for yes in [true, false] {
            let err = s.answer(p.seq, &h, yes).unwrap_err();
            assert!(
                format!("{err:#}").contains("already been answered"),
                "{err:#}"
            );
        }
        assert_eq!(s.pending().unwrap().len(), 1);
    }

    /// **A no settles it**: nothing installs, nothing is waiting, and it cannot
    /// be turned into a yes afterwards.
    #[test]
    fn a_no_settles_it_without_an_install() {
        let (s, h, a, c) = rig("no");
        let p = propose(&s, &h, &a, &c, "go");
        s.asked(p.seq, 1).unwrap();
        assert!(s.answer(p.seq, &h, false).unwrap().is_none());
        assert!(s.pending().unwrap().is_empty());
        assert!(s.waiting(&a).unwrap().is_none());
        assert!(s.answer(p.seq, &h, true).is_err());
    }

    /// Nothing to say until something finished.
    #[test]
    fn a_pending_install_has_nothing_to_announce() {
        let (s, h, a, c) = rig("nothingyet");
        let p = propose(&s, &h, &a, &c, "go");
        approve(&s, &p, &h);
        assert!(s.unannounced().unwrap().is_empty());
    }

    /// **The grant set is built from SPECS.** `ripgrep` and
    /// `aqua:BurntSushi/ripgrep` install to different directories, so what is
    /// resolved at spawn has to be what was installed.
    #[test]
    fn a_finished_install_is_granted_by_its_spec_and_named_once() {
        let (s, h, a, c) = rig("done");
        for _ in 0..2 {
            let p = propose(&s, &h, &a, &c, "go");
            let pend = approve(&s, &p, &h);
            s.installed_ok(pend.request, "go", "1.27.1").unwrap();
        }
        assert!(s.pending().unwrap().is_empty(), "it is done");
        assert_eq!(s.tools().unwrap(), vec!["core:go".to_string()]);
    }

    /// **A failure is recorded, not forgotten**, and it is not a tool.
    #[test]
    fn a_failed_install_settles_without_becoming_a_tool() {
        let (s, h, a, c) = rig("failed");
        let p = propose(&s, &h, &a, &c, "nope");
        let pend = approve(&s, &p, &h);
        s.failed(pend.request, "nope", "mise said no").unwrap();
        assert!(s.pending().unwrap().is_empty(), "it is settled");
        assert!(s.tools().unwrap().is_empty(), "and it is not a tool");
    }

    /// Both outcomes are announced, a failure with its reason, in the room it
    /// was asked in and by the agent that asked.
    #[test]
    fn a_finished_install_is_announced_with_what_happened() {
        let (s, h, a, c) = rig("outcomes");
        let ok = propose(&s, &h, &a, &c, "go");
        let ok = approve(&s, &ok, &h);
        s.installed_ok(ok.request, "go", "1.27.1").unwrap();
        let bad = propose(&s, &h, &a, &c, "nope");
        let bad = approve(&s, &bad, &h);
        s.failed(bad.request, "nope", "mise said no").unwrap();

        let out = s.unannounced().unwrap();
        assert_eq!(out.len(), 2);
        let g = out.iter().find(|o| o.tool == "go").unwrap();
        assert_eq!(g.result, Ok("1.27.1".to_string()));
        assert_eq!(g.conv, c);
        assert_eq!(g.asked_by, a);
        let n = out.iter().find(|o| o.tool == "nope").unwrap();
        assert_eq!(n.result, Err("mise said no".to_string()));
    }

    /// **At most once.** A send that kept failing would otherwise repeat the
    /// same message at every housekeeping tick -- the loop MEASURED in
    /// production for effort ladders, every 30 seconds for fourteen minutes.
    #[test]
    fn an_announced_install_is_not_announced_again() {
        let (s, h, a, c) = rig("announce");
        let p = propose(&s, &h, &a, &c, "go");
        let pend = approve(&s, &p, &h);
        s.installed_ok(pend.request, "go", "1.27.1").unwrap();
        assert_eq!(s.unannounced().unwrap().len(), 1);
        s.announced(pend.request).unwrap();
        assert!(s.unannounced().unwrap().is_empty());
        assert_eq!(s.tools().unwrap(), vec!["core:go".to_string()]);
    }

    /// A row written before specs were recorded installs and resolves by the
    /// tool name, rather than by an empty string.
    #[test]
    fn a_row_with_no_spec_falls_back_to_the_tool_name() {
        let (s, h, a, c) = rig("nospec");
        let p = s
            .propose(&h, &a, &c, &TurnId::message("m"), "go", "1.27.1", "")
            .unwrap();
        assert_eq!(p.what.installs(), "go");
        assert_eq!(approve(&s, &p, &h).spec, "go");
    }
}

/// **A row that asked for an install waits for it, and is dealt with once
/// the question settles** (#346).
#[cfg(test)]
mod rows_waiting_on_an_install {
    use super::*;

    fn rig(tag: &str) -> (Installs, HumanId, AgentId, ConvId) {
        let d = crate::test_support::scratch(&format!("vilago-installs-rows-{tag}"));
        (
            Installs::open(&d).unwrap(),
            HumanId("yuki".into()),
            AgentId("yuki/j1".into()),
            ConvId("room-1".into()),
        )
    }

    fn t15() -> TaskId {
        TaskId("t15".into())
    }

    fn ask(s: &Installs, h: &HumanId, a: &AgentId, c: &ConvId, task: Option<&TaskId>) -> Proposal {
        s.propose_for(
            h,
            a,
            c,
            &TurnId::message("m"),
            "go",
            "1.27.1",
            "core:go",
            task,
        )
        .unwrap()
    }

    fn waiting(s: &Installs) -> Vec<TaskId> {
        s.waiting_rows().unwrap().into_iter().collect()
    }

    fn settled(s: &Installs) -> Vec<Settled> {
        s.settled_rows()
            .unwrap()
            .into_iter()
            .map(|o| o.settled)
            .collect()
    }

    #[test]
    fn a_row_waits_until_its_install_is_on_disk() {
        let (s, h, a, c) = rig("installed");
        let p = ask(&s, &h, &a, &c, Some(&t15()));
        assert_eq!(p.what.task, Some(t15()));
        assert_eq!(waiting(&s), vec![t15()], "asked, not answered");
        assert!(settled(&s).is_empty());

        s.asked(p.seq, 7).unwrap();
        let req = s.answer(p.seq, &h, true).unwrap().unwrap();
        assert_eq!(waiting(&s), vec![t15()], "a yes is not an install");
        assert!(settled(&s).is_empty());

        s.installed_ok(req.request, "go", "1.27.1").unwrap();
        assert_eq!(
            waiting(&s),
            vec![t15()],
            "settled, and not yet dealt with: still not the sweep's to report"
        );
        let out = s.settled_rows().unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].task, t15());
        assert_eq!(out[0].tool, "go");
        assert_eq!(out[0].asked_by, a);
        assert_eq!(
            out[0].settled,
            Settled::Installed {
                version: "1.27.1".into()
            }
        );
    }

    #[test]
    fn a_no_and_a_failed_install_settle_it_too() {
        let (s, h, a, c) = rig("no");
        let p = ask(&s, &h, &a, &c, Some(&t15()));
        s.asked(p.seq, 7).unwrap();
        assert!(s.answer(p.seq, &h, false).unwrap().is_none());
        assert_eq!(settled(&s), vec![Settled::Declined]);

        let (s, h, a, c) = rig("failed");
        let p = ask(&s, &h, &a, &c, Some(&t15()));
        s.asked(p.seq, 7).unwrap();
        let req = s.answer(p.seq, &h, true).unwrap().unwrap();
        s.failed(req.request, "go", "no room on the disk").unwrap();
        assert_eq!(
            settled(&s),
            vec![Settled::Failed {
                reason: "no room on the disk".into()
            }]
        );
    }

    /// **Settled without its person's no, the held row says why** (2c's final
    /// review): withdrawn by its agent, or lapsed at the first 2c boot, is not
    /// "Yuki said no".
    #[test]
    fn a_held_row_settled_without_a_no_says_why() {
        let (s, h, a, c) = rig("withdrawn");
        let p = s
            .propose_for(
                &h,
                &a,
                &c,
                &TurnId::message("m"),
                "go",
                "1.27.1",
                "core:go",
                Some(&t15()),
            )
            .unwrap();
        s.proposals().asked(p.seq, 1).unwrap();
        s.proposals().withdraw(p.seq, "withdrawn by j1").unwrap();
        assert_eq!(
            settled(&s),
            vec![Settled::Failed {
                reason: "withdrawn by j1".into()
            }]
        );
    }

    /// **A removal takes a tool off the approved list, and an install brings
    /// it back** (Yuki, 2026-10-09): `tools` and the reinstall list follow the
    /// record in order, and a removal is announced as one.
    #[test]
    fn a_removal_takes_a_tool_off_and_an_install_brings_it_back() {
        let (s, h, a, c) = rig("removal");
        let turn = TurnId("m:x@y".into());
        let install = |tool: &str, spec: &str, v: &str| {
            let p = s
                .propose_for_as_with_reason(&h, &a, &c, &turn, tool, v, spec, None, false, None)
                .unwrap();
            s.asked(p.seq, 1).unwrap();
            let req = s.answer(p.seq, &h, true).unwrap().expect("a yes");
            assert!(!req.remove);
            s.installed_ok(req.request, tool, v).unwrap();
        };
        install("ripgrep", "aqua:BurntSushi/ripgrep", "15.1.0");
        install("jq", "aqua:jqlang/jq", "1.8.1");
        assert_eq!(
            s.tools().unwrap(),
            vec!["aqua:BurntSushi/ripgrep", "aqua:jqlang/jq"]
        );

        let p = s
            .propose_removal(
                &h,
                &a,
                &c,
                &turn,
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
                true,
                None,
            )
            .unwrap();
        assert!(p.what.remove && p.confirm);
        s.asked(p.seq, 1).unwrap();
        let req = s.answer(p.seq, &h, true).unwrap().expect("a yes");
        assert!(req.remove, "the request carries the removal");
        s.removed_ok(req.request, "ripgrep").unwrap();
        assert_eq!(s.tools().unwrap(), vec!["aqua:jqlang/jq"]);
        assert!(s.pending().unwrap().is_empty(), "the removal is done");
        assert_eq!(
            s.installed_versions().unwrap(),
            vec![("jq".to_string(), "1.8.1".to_string())],
            "nor is it put back when files are lost (#869)"
        );
        let said = s.unannounced().unwrap();
        let gone = said
            .iter()
            .find(|o| o.tool == "ripgrep" && o.removed)
            .expect("announced");
        assert_eq!(gone.result, Ok("15.1.0".to_string()));

        install("ripgrep", "aqua:BurntSushi/ripgrep", "15.2.0");
        assert!(s
            .tools()
            .unwrap()
            .contains(&"aqua:BurntSushi/ripgrep".to_string()));
        let rg = s
            .approved()
            .unwrap()
            .into_iter()
            .find(|x| x.tool == "ripgrep")
            .unwrap();
        assert_eq!(rg.version, "15.2.0");
    }

    /// **The harness's own tools are named, with why** (Yuki, 2026-10-09).
    #[test]
    fn what_the_harness_runs_on_is_named() {
        assert!(harness_needs("uv", "aqua:astral-sh/uv").is_some());
        assert!(harness_needs("claude", "npm:@anthropic-ai/claude-code").is_some());
        assert!(harness_needs("ripgrep", "aqua:BurntSushi/ripgrep").is_none());
    }

    /// **Nobody answering is no outcome** (#840 2c, Yuki: nothing expires): the
    /// row waits for its person's answer, or its agent's withdraw, however
    /// long that takes.
    #[test]
    fn a_question_nobody_answered_still_holds_its_row() {
        let (s, h, a, c) = rig("expired");
        let old = now() - crate::proposals::PROPOSAL_MAX_AGE_SECS - 60;
        s.entries
            .append(|_| Kind::Proposed {
                confirm: false,
                reason: None,
                human: h.clone(),
                asked_by: a.clone(),
                conv: c.clone(),
                token: String::new(),
                turn: TurnId::message("m"),
                at: old,
                tool: "go".into(),
                version: "1.27.1".into(),
                spec: "core:go".into(),
                task: Some(t15()),
                remove: false,
            })
            .unwrap();
        assert!(settled(&s).is_empty());
    }

    /// Dealt with once: `Resumed` is recorded before the harness acts, and a
    /// settled row is not returned after it.
    #[test]
    fn a_row_is_returned_until_it_is_recorded_as_dealt_with() {
        let (s, h, a, c) = rig("resumed");
        let p = ask(&s, &h, &a, &c, Some(&t15()));
        s.asked(p.seq, 7).unwrap();
        s.answer(p.seq, &h, false).unwrap();
        assert_eq!(settled(&s).len(), 1);
        assert_eq!(settled(&s).len(), 1, "reading does not consume it");
        assert_eq!(waiting(&s), vec![t15()]);
        s.resumed(p.seq).unwrap();
        assert!(settled(&s).is_empty());
        assert!(waiting(&s).is_empty(), "dealt with: no longer held back");
    }

    /// A question from an answer turn names no row, so nothing waits on it
    /// and nothing is handed back when it settles.
    #[test]
    fn a_question_without_a_row_is_neither_waiting_nor_settled() {
        let (s, h, a, c) = rig("norow");
        let p = ask(&s, &h, &a, &c, None);
        assert!(waiting(&s).is_empty());
        s.asked(p.seq, 7).unwrap();
        s.answer(p.seq, &h, false).unwrap();
        assert!(settled(&s).is_empty());
    }

    /// Entries written before the field read as naming no row, and a
    /// question without one writes no `task` at all -- a present `null` is
    /// not what `serde(default)` covers.
    #[test]
    fn the_row_is_optional_on_disk_both_ways() {
        let old = r#"{"seq":1,"kind":"proposed","human":"yuki","asked_by":"yuki/j1","conv":"room-1","token":"000001","turn":"message:m","at":1,"tool":"go","version":"1.27.1"}"#;
        let e: Entry = serde_json::from_str(old).unwrap();
        assert_eq!(e.kind.proposal(e.seq).unwrap().what.task, None);

        let (s, h, a, c) = rig("absent");
        ask(&s, &h, &a, &c, None);
        ask(&s, &h, &a, &c, Some(&t15()));
        let text = std::fs::read_to_string(s.path()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(!lines[0].contains("task"), "{}", lines[0]);
        assert!(lines[1].contains(r#""task":"t15""#), "{}", lines[1]);
    }
}

/// **The agent's own words go with its request** (#840 PR 3, LLD §3.4).
#[cfg(test)]
mod a_reason {
    use super::*;

    #[test]
    fn the_agents_reason_is_kept_with_its_request_and_none_reads_as_none() {
        let s = Installs::open(&crate::test_support::scratch("install-reason")).unwrap();
        let (h, c) = (HumanId("yuki".into()), ConvId("c".into()));
        let p = s
            .propose_for_as_with_reason(
                &h,
                &AgentId("j1".into()),
                &c,
                &TurnId::message("m@x"),
                "go",
                "1.27.1",
                "go",
                None,
                false,
                Some("for the build"),
            )
            .unwrap();
        assert_eq!(p.reason.as_deref(), Some("for the build"));
        let w = s.waiting(&AgentId("j1".into())).unwrap().expect("waiting");
        assert_eq!(w.proposal.reason.as_deref(), Some("for the build"));
        let q = s
            .propose_for(
                &h,
                &AgentId("j2".into()),
                &c,
                &TurnId::message("n@x"),
                "rg",
                "15.1.0",
                "rg",
                None,
            )
            .unwrap();
        assert_eq!(q.reason, None);
    }
}
