//! **Invites: the operator asks one of their agents to bring a person in**
//! (#686). Design: `docs/designs/2026-10-01-several-people.md`, Part A.
//!
//! An invite is a question, like a new agent (#281): the agent asks, the
//! harness puts it to the operator, and only their yes, in their Tasks app,
//! makes it. Then the harness makes the new person's first agent, posts that
//! account's securejoin link, and the first person to complete the handshake
//! on it is registered as the person invited.
//!
//! **Neither an agent nor the Board card asks a name** (#966, #982 minors):
//! the invite is labelled "Invitee", "Invitee 2" … ([`label`]), and is called
//! "your invite" in what is said ([`Made::called`]), never by the label.
//! `vilago admit` still takes a name, and an invite asked with one before
//! keeps it.
//!
//! **The person's id and prefix are provisional when the invite is made**
//! (#966): the name their own Delta Chat profile gives at the join decides
//! them, when it is one they can go by here; else the invite's name or its
//! label. An invite made before #966 keeps what it fixed. A newcomer
//! whose profile said "Yuki" once got the id `yuki` and was merged into Yuki
//! (`joined_from`, `add_human`); a name already somebody's is not taken.
//!
//! Settled, not deleted, like the other stores: an invite that was
//! cancelled, expired or failed says so.

use crate::ids::{AgentId, ConvId, HumanId};
use crate::now;
use crate::proposals::{Line, Proposals};
use crate::provision::TurnId;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

/// **How long a made invite admits anybody**, in seconds. After it, the
/// account is removed: dc-core never expires a link's auth token for
/// completing a handshake (`securejoin.rs`), so the harness's removal is what
/// ends it.
pub const INVITE_LIFE_SECS: u64 = 24 * 60 * 60;

/// The longest name an invite may give, in characters: a person's name is
/// shown in every agent's profile note of theirs ("Oswald's agent").
pub const MAX_NAME_CHARS: usize = 40;

/// What happened to an invite, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// **The operator's agent asked**, and nothing is decided.
    Proposed {
        /// The operator: whose question it is.
        human: HumanId,
        asked_by: AgentId,
        /// The operator's one-to-one with `asked_by`: where the question, the
        /// link and every word about this invite go.
        conv: ConvId,
        turn: TurnId,
        at: u64,
        /// The person's name as the operator gave it.
        name: String,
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
        /// **`name` is a label** (#982 minors), "Invitee": the invite asked
        /// no name, as neither `invite_person` nor the Board card does now.
        /// Absent on every line before, whose name stays a name everywhere.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        labelled: bool,
    },
    /// The harness put the question, as message `msg`. The latest counts.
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
    /// The operator said no.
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
    /// **Not asked**: the harness found the yes could not be carried out --
    /// the agent runs on a provider the new person could not use, say -- and
    /// said why instead. The operator is never asked a question whose yes
    /// would fail.
    Refused {
        proposal: u64,
        reason: String,
        at: u64,
    },
    /// The operator said yes, and the harness is to make it.
    Requested {
        proposal: u64,
        at: u64,
        /// **The card the yes came from** (#966), when it came from one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        card: Option<FromCard>,
    },
    /// **The harness made it**: the account, the person's id and prefix it
    /// reserves, and the provider the first agent runs on. Its own `at` is
    /// when the 24 hours start.
    Made {
        request: u64,
        account: u32,
        id: HumanId,
        prefix: String,
        provider: String,
        /// The model the inviting agent runs, when it overrides the
        /// provider's own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        at: u64,
        /// **Its person is named at the join** (#966): by their own Delta
        /// Chat profile, `id` and `prefix` being provisional. Absent on an
        /// invite made before, which keeps what it fixed.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        named_at_join: bool,
    },
    /// **The person joined**: whose key completed the handshake, and what
    /// their own profile said, for the operator to see who it really was.
    Joined {
        request: u64,
        key: Option<String>,
        profile: String,
        address: String,
        at: u64,
    },
    /// **A handshake on the invite's account that admitted nobody**: a key
    /// that is already somebody's (the operator opening their own link), or
    /// anybody after the person invited joined. Recorded so the operator is
    /// told once per key, not once per handshake.
    Turned {
        request: u64,
        key: Option<String>,
        profile: String,
        address: String,
        at: u64,
    },
    /// The operator asked for it to be cancelled; the harness removes the
    /// account and then records `Ended`.
    CancelAsked { request: u64, at: u64 },
    /// **No longer admits anybody**: cancelled, or expired, and the account
    /// removed.
    Ended { request: u64, why: Why, at: u64 },
    /// It could not be made, and this is why.
    Failed {
        request: u64,
        reason: String,
        at: u64,
    },
}

/// **The card an invite was asked from** (#966, LLD §15): the Board card on
/// the founder's own one-to-one, and the request it waits on, so the answer
/// reaches it when the link exists -- after a restart too.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FromCard {
    pub account: u32,
    pub msg: u32,
    pub request: String,
}

/// Why an invite ended without anybody joining.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    Cancelled,
    Expired,
}

pub type Entry = crate::proposals::Entry<Kind>;

/// What the question is about: the person's name, or the label of an invite
/// that asks none.
#[derive(Clone, Debug, PartialEq)]
pub struct Invite {
    pub name: String,
    /// **`name` is a label** (#982 minors), never shown as anybody's name.
    pub labelled: bool,
}

impl Invite {
    /// **Who it invites, as said to a person** (#982 minors): the name, or
    /// "someone" for an invite that asked none.
    pub fn whom(&self) -> &str {
        if self.labelled {
            "someone"
        } else {
            &self.name
        }
    }
}

pub type Proposal = crate::proposals::Proposal<Invite>;
pub type Waiting = crate::proposals::Waiting<Invite>;

impl Line for Kind {
    type What = Invite;

    fn proposal(&self, seq: u64) -> Option<Proposal> {
        let Kind::Proposed {
            confirm,
            reason,
            human,
            asked_by,
            conv,
            at,
            name,
            labelled,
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
            what: Invite {
                name: name.clone(),
                labelled: *labelled,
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
            Kind::Refused { proposal, .. } => Some((*proposal, Settled::Because("refused".into()))),
            _ => None,
        }
    }

    fn answered(p: &Proposal, yes: bool, at: u64) -> Self {
        if yes {
            Kind::Requested {
                proposal: p.seq,
                at,
                card: None,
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

/// A yes the harness has not acted on.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub request: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub name: String,
    /// The card it was asked from (#966), which is told what came of it.
    pub card: Option<FromCard>,
    /// **`name` is a label** (#982 minors).
    pub labelled: bool,
}

impl Pending {
    /// How it is named in what is said: see [`Made::called`].
    pub fn called(&self) -> String {
        called(&self.name, self.card.is_some(), self.labelled)
    }
}

/// **A made invite and what became of it.**
#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    pub request: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub name: String,
    pub account: u32,
    pub id: HumanId,
    pub prefix: String,
    pub provider: String,
    pub model: Option<String>,
    pub made_at: u64,
    /// Somebody joined on it.
    pub joined: bool,
    /// It ended without anybody joining.
    pub ended: bool,
    /// The operator asked to cancel it and the harness has not yet.
    pub cancel_asked: bool,
    /// When somebody joined on it (#966).
    pub joined_at: Option<u64>,
    /// **The key that joined on it** (#982 minors), from its `Joined` line:
    /// what ties the person to it, as its id -- a placeholder until the join
    /// -- cannot after a rollback.
    pub joined_key: Option<String>,
    /// **Its person is named at the join** (#966): by their own profile, the
    /// invite's id and prefix being provisional. False for an invite made
    /// before.
    pub named_at_join: bool,
    /// **Its yes came from the Board card** (#966), which asks no name: its
    /// `name` is a label.
    pub from_card: bool,
    /// **`name` is a label** (#982 minors): asked from the Board card, or by
    /// an agent's `invite_person`, which asks no name either. False for an
    /// invite asked with a name, before.
    pub labelled: bool,
}

/// See [`Made::called`].
fn called(name: &str, from_card: bool, labelled: bool) -> String {
    if from_card {
        "your invite from the Vilago app".to_string()
    } else if labelled {
        "your invite".to_string()
    } else {
        format!("{name}'s invite")
    }
}

impl Made {
    /// **How it is named in what is said** (#982 minors), never by its
    /// label: a Board one is "your invite from the Vilago app", one asked with no
    /// name "your invite", and one asked with a name, before, "Oswald's
    /// invite".
    pub fn called(&self) -> String {
        called(&self.name, self.from_card, self.labelled)
    }

    /// Whether it still admits somebody.
    pub fn open(&self) -> bool {
        !self.joined && !self.ended
    }

    /// Whether it should be ended now: cancelled, or past its life.
    pub fn to_end(&self, now: u64) -> Option<Why> {
        if !self.open() {
            return None;
        }
        if self.cancel_asked {
            return Some(Why::Cancelled);
        }
        (now.saturating_sub(self.made_at) >= INVITE_LIFE_SECS).then_some(Why::Expired)
    }
}

/// **An invite already joined or ended** (#1536, D2): the one refusal
/// `record_joined` and `record_ended` answer with `false`.
#[derive(Debug)]
struct Settled;

impl std::fmt::Display for Settled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("already joined or ended")
    }
}

impl std::error::Error for Settled {}

/// A write that is made once: `true` written, `false` already [`Settled`],
/// and any other error returned.
fn settled_once<T>(r: Result<T>) -> Result<bool> {
    match r {
        Ok(_) => Ok(true),
        Err(e) if e.downcast_ref::<Settled>().is_some() => Ok(false),
        Err(e) => Err(e),
    }
}

/// **Why `name` cannot be an invited person's name**, or `Ok`: one line of
/// ordinary text, at most [`MAX_NAME_CHARS`], with no `@` (addressing) and
/// no `·` (the harness's mark before an owner's name).
pub fn check_name(name: &str) -> std::result::Result<(), String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("give the person's name.".into());
    }
    if n.chars().count() > MAX_NAME_CHARS {
        return Err(format!("a name is at most {MAX_NAME_CHARS} characters."));
    }
    if n.chars()
        .any(|c| c.is_control() || crate::edits::breaks_a_line(c))
    {
        return Err("a name is one line of ordinary text.".into());
    }
    if n.contains('@') || n.contains('·') {
        return Err("a name cannot contain `@` or `·`.".into());
    }
    Ok(())
}

/// **The label of an invite that asks no name** (#966; #982 minors): the
/// first of "Invitee", "Invitee 2" … that no open invite, waiting ask or
/// person here has. The person is named by their own Delta Chat when they
/// join, and goes by this only when it gives none they can go by. "Guest" is
/// kept for a different kind of invite (Yuki, 2026-10-10). Never said as
/// anybody's name ([`Made::called`], [`Invite::whom`]).
pub fn label(registry: &crate::Humans, reserved: &Reserved) -> String {
    let taken = |l: &str| {
        let l = l.to_lowercase();
        reserved.names.contains(&l)
            || registry
                .humans
                .iter()
                .any(|h| h.display.trim().to_lowercase() == l)
    };
    std::iter::once("Invitee".to_string())
        .chain((2..).map(|n| format!("Invitee {n}")))
        .find(|l| !taken(l))
        .expect("an unbounded range has a free one")
}

pub struct Invites {
    entries: Proposals<Kind>,
}

impl Invites {
    /// The store's shared lines, for what every question store does alike.
    pub fn proposals(&self) -> &crate::proposals::Proposals<Kind> {
        &self.entries
    }

    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Proposals::at(root.join("invites.jsonl")),
        })
    }

    /// Record the question. Nothing is made.
    pub fn propose(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        name: &str,
    ) -> Result<Proposal> {
        self.propose_as(human, asked_by, conv, turn, name, false)
    }

    /// [`Self::propose`], **saying whether its person asked for it** (#840):
    /// `confirm` true is a confirmation, false an approval (LLD §1).
    #[allow(clippy::too_many_arguments)]
    pub fn propose_as(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        name: &str,
        confirm: bool,
    ) -> Result<Proposal> {
        self.propose_as_with_reason(human, asked_by, conv, turn, name, confirm, None)
    }

    /// [`Self::propose_as`], **with the agent's own words for why** (#840 PR
    /// 3, LLD §3.4).
    #[allow(clippy::too_many_arguments)]
    pub fn propose_as_with_reason(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        name: &str,
        confirm: bool,
        reason: Option<&str>,
    ) -> Result<Proposal> {
        check_name(name).map_err(|e| anyhow::anyhow!(e))?;
        self.propose_line(human, asked_by, conv, turn, name, confirm, reason, false)
    }

    /// **An agent's ask, which names nobody** (#982 minors): `invite_person`
    /// asks no name, and nor does the Board card, since their own Delta Chat
    /// profile names them at the join. Labelled as the Board's is ([`label`]).
    #[allow(clippy::too_many_arguments)]
    pub fn propose_labelled(
        &self,
        registry: &crate::Humans,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        confirm: bool,
        reason: Option<&str>,
    ) -> Result<Proposal> {
        let name = label(registry, &self.reserved()?);
        self.propose_line(human, asked_by, conv, turn, &name, confirm, reason, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn propose_line(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        name: &str,
        confirm: bool,
        reason: Option<&str>,
        labelled: bool,
    ) -> Result<Proposal> {
        self.entries.propose(|_| Kind::Proposed {
            confirm,
            reason: reason.map(str::to_string),
            human: human.clone(),
            asked_by: asked_by.clone(),
            conv: conv.clone(),
            turn: turn.clone(),
            at: now(),
            name: name.trim().to_string(),
            labelled,
        })
    }

    pub fn asked(&self, proposal: u64, msg: u32) -> Result<()> {
        self.entries.asked(proposal, msg)
    }

    /// Settle a question without asking it, and say why.
    pub fn refused(&self, proposal: u64, reason: &str) -> Result<()> {
        self.entries.update(|all, _| {
            if crate::proposals::settled(all).contains(&proposal) {
                anyhow::bail!("that request has already been settled");
            }
            Ok(Kind::Refused {
                proposal,
                reason: reason.to_string(),
                at: now(),
            })
        })?;
        Ok(())
    }

    /// The operator's answer, checked and recorded once.
    pub fn answer(&self, proposal: u64, human: &HumanId, yes: bool) -> Result<Option<Pending>> {
        let Some((request, p)) = self.entries.answer(proposal, human, yes)? else {
            return Ok(None);
        };
        Ok(Some(Pending {
            request,
            human: p.human,
            asked_by: p.asked_by,
            conv: p.conv,
            name: p.what.name,
            card: None,
            labelled: p.what.labelled,
        }))
    }

    /// **Yes with no question put** (#2037): the operator's own request,
    /// typed in their one-to-one, makes the link at once.
    pub fn allow_now(&self, proposal: u64, human: &HumanId) -> Result<Pending> {
        let (request, p) = self.entries.allow_now(proposal, human)?;
        Ok(Pending {
            request,
            human: p.human,
            asked_by: p.asked_by,
            conv: p.conv,
            name: p.what.name,
            card: None,
            labelled: p.what.labelled,
        })
    }

    pub fn waiting(&self, asked_by: &AgentId) -> Result<Option<Waiting>> {
        self.entries.waiting(asked_by)
    }

    pub fn waiting_all(&self) -> Result<Vec<Waiting>> {
        self.entries.waiting_all()
    }

    pub fn read_all(&self) -> Result<Vec<Entry>> {
        self.entries.read_all()
    }

    /// Yeses not yet made or failed, oldest first.
    pub fn pending(&self) -> Result<Vec<Pending>> {
        let all = self.read_all()?;
        let settled: BTreeSet<u64> = all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Made { request, .. } | Kind::Failed { request, .. } => Some(*request),
                _ => None,
            })
            .collect();
        Ok(all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Requested { proposal, card, .. } if !settled.contains(&e.seq) => {
                    let p = crate::proposals::find(&all, *proposal)?;
                    Some(Pending {
                        request: e.seq,
                        human: p.human,
                        asked_by: p.asked_by,
                        conv: p.conv,
                        name: p.what.name,
                        card: card.clone(),
                        labelled: p.what.labelled,
                    })
                }
                _ => None,
            })
            .collect())
    }

    /// Every made invite, with what became of it, oldest first.
    pub fn made(&self) -> Result<Vec<Made>> {
        let all = self.read_all()?;
        let mut out: Vec<Made> = Vec::new();
        for e in &all {
            match &e.kind {
                Kind::Made {
                    request,
                    account,
                    id,
                    prefix,
                    provider,
                    model,
                    at,
                    named_at_join,
                } => {
                    let Some(req) = all.iter().find(|r| r.seq == *request) else {
                        continue;
                    };
                    let Kind::Requested { proposal, card, .. } = &req.kind else {
                        continue;
                    };
                    let Some(p) = crate::proposals::find(&all, *proposal) else {
                        continue;
                    };
                    out.push(Made {
                        request: *request,
                        human: p.human,
                        asked_by: p.asked_by,
                        conv: p.conv,
                        name: p.what.name,
                        account: *account,
                        id: id.clone(),
                        prefix: prefix.clone(),
                        provider: provider.clone(),
                        model: model.clone(),
                        made_at: *at,
                        joined: false,
                        ended: false,
                        cancel_asked: false,
                        joined_at: None,
                        joined_key: None,
                        named_at_join: *named_at_join,
                        from_card: card.is_some(),
                        labelled: p.what.labelled,
                    });
                }
                Kind::Joined {
                    request, at, key, ..
                } => {
                    if let Some(m) = out.iter_mut().find(|m| m.request == *request) {
                        m.joined = true;
                        m.joined_at = Some(*at);
                        m.joined_key = key.clone();
                    }
                }
                Kind::Ended { request, .. } => {
                    if let Some(m) = out.iter_mut().find(|m| m.request == *request) {
                        m.ended = true;
                    }
                }
                Kind::CancelAsked { request, .. } => {
                    if let Some(m) = out.iter_mut().find(|m| m.request == *request) {
                        m.cancel_asked = true;
                    }
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// The made invite whose account is `account`, if any.
    pub fn for_account(&self, account: u32) -> Result<Option<Made>> {
        Ok(self.made()?.into_iter().find(|m| m.account == account))
    }

    /// **Names, ids and prefixes an open invite holds**, or a question or a
    /// yes not yet made: none may be given to anybody else.
    pub fn reserved(&self) -> Result<Reserved> {
        let mut r = Reserved::default();
        for w in self.waiting_all()? {
            r.names.insert(w.proposal.what.name.to_lowercase());
        }
        for p in self.pending()? {
            r.names.insert(p.name.to_lowercase());
        }
        for m in self.made()?.into_iter().filter(Made::open) {
            r.names.insert(m.name.to_lowercase());
            r.ids.insert(m.id);
            r.prefixes.insert(m.prefix);
        }
        Ok(r)
    }

    /// **The operator asks at the host** (`vilago admit`): the command is
    /// their yes, so the ask and the yes are recorded together and the
    /// harness's make path takes it from there.
    pub fn request_now(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        name: &str,
    ) -> Result<Pending> {
        self.ask_and_yes(human, asked_by, conv, name, "admit", None, false)
    }

    /// **The founder asks from their own Board card** (#966, LLD §15): the
    /// tap is their yes, as the command is, and the card is recorded with it.
    /// The card asks no name: `name` is a label ([`label`]).
    pub fn request_from_card(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        name: &str,
        card: FromCard,
    ) -> Result<Pending> {
        self.ask_and_yes(human, asked_by, conv, name, "card", Some(card), true)
    }

    /// Whether a card's request already made a yes: the same tap delivered
    /// twice makes one invite.
    pub fn from_card(&self, request: &str) -> Result<bool> {
        Ok(self.read_all()?.iter().any(
            |e| matches!(&e.kind, Kind::Requested { card: Some(c), .. } if c.request == request),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn ask_and_yes(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        name: &str,
        turn: &str,
        card: Option<FromCard>,
        labelled: bool,
    ) -> Result<Pending> {
        check_name(name).map_err(|e| anyhow::anyhow!(e))?;
        let turn = TurnId::generated(turn);
        let p = self.propose_line(human, asked_by, conv, &turn, name, false, None, labelled)?;
        let e = self.entries.append(|_| Kind::Requested {
            proposal: p.seq,
            at: now(),
            card: card.clone(),
        })?;
        Ok(Pending {
            request: e.seq,
            human: p.human,
            asked_by: p.asked_by,
            conv: p.conv,
            name: p.what.name,
            card,
            labelled: p.what.labelled,
        })
    }

    pub fn record_made(
        &self,
        request: u64,
        account: u32,
        id: &HumanId,
        prefix: &str,
        provider: &str,
        model: Option<&str>,
    ) -> Result<()> {
        self.entries.append(|_| Kind::Made {
            request,
            account,
            id: id.clone(),
            prefix: prefix.to_string(),
            provider: provider.to_string(),
            model: model.map(str::to_string),
            at: now(),
            named_at_join: true,
        })?;
        Ok(())
    }

    /// **Record a handshake that admitted nobody**, once per key per
    /// invite. `true` the first time, which is when the operator is told.
    pub fn record_turned(
        &self,
        request: u64,
        key: Option<&str>,
        profile: &str,
        address: &str,
    ) -> Result<bool> {
        let r = self.entries.update(|all, _| {
            if all.iter().any(|e| {
                matches!(&e.kind, Kind::Turned { request: r, key: k, .. }
                    if *r == request && k.as_deref() == key)
            }) {
                anyhow::bail!("already told");
            }
            Ok(Kind::Turned {
                request,
                key: key.map(str::to_string),
                profile: profile.to_string(),
                address: address.to_string(),
                at: now(),
            })
        });
        Ok(r.is_ok())
    }

    pub fn record_failed(&self, request: u64, reason: &str) -> Result<()> {
        self.entries.append(|_| Kind::Failed {
            request,
            reason: reason.to_string(),
            at: now(),
        })?;
        Ok(())
    }

    /// **Record who joined, once.** `false` when the invite had already been
    /// joined or ended: a second handshake admits nobody. **An error is an
    /// error** (#1536, D2): a write that failed read as "already joined", and
    /// the invite stayed open for good.
    pub fn record_joined(
        &self,
        request: u64,
        key: Option<&str>,
        profile: &str,
        address: &str,
    ) -> Result<bool> {
        let r = self.entries.update(|all, _| {
            if all.iter().any(|e| {
                matches!(&e.kind, Kind::Joined { request: r, .. } | Kind::Ended { request: r, .. } if *r == request)
            }) {
                return Err(Settled.into());
            }
            Ok(Kind::Joined {
                request,
                key: key.map(str::to_string),
                profile: profile.to_string(),
                address: address.to_string(),
                at: now(),
            })
        });
        settled_once(r)
    }

    /// **The operator asks to cancel the open invite for `name`.** Returns
    /// the invite, or why there is nothing to cancel.
    pub fn ask_cancel(&self, name: &str) -> Result<std::result::Result<Made, String>> {
        let lower = name.trim().to_lowercase();
        let Some(m) = self
            .made()?
            .into_iter()
            .find(|m| m.open() && m.name.to_lowercase() == lower)
        else {
            return Ok(Err(format!("there is no open invite for {}.", name.trim())));
        };
        self.entries.append(|_| Kind::CancelAsked {
            request: m.request,
            at: now(),
        })?;
        Ok(Ok(m))
    }

    /// **Cancel every open invite `asked_by` asked for `human`** (#982
    /// minors): `invite_person` with `cancel: true`, which names none. One
    /// already asked to cancel is returned again, and not written twice.
    /// Empty when there is none.
    pub fn ask_cancel_asked_by(&self, human: &HumanId, asked_by: &AgentId) -> Result<Vec<Made>> {
        let open: Vec<Made> = self
            .made()?
            .into_iter()
            .filter(|m| m.open() && &m.human == human && &m.asked_by == asked_by)
            .collect();
        for m in open.iter().filter(|m| !m.cancel_asked) {
            self.entries.append(|_| Kind::CancelAsked {
                request: m.request,
                at: now(),
            })?;
        }
        Ok(open)
    }

    /// Record that it no longer admits anybody, once. `false` when it had
    /// already joined or ended, and an error when it couldn't be written
    /// (#1536, D2).
    pub fn record_ended(&self, request: u64, why: Why) -> Result<bool> {
        let r = self.entries.update(|all, _| {
            if all.iter().any(|e| {
                matches!(&e.kind, Kind::Joined { request: r, .. } | Kind::Ended { request: r, .. } if *r == request)
            }) {
                return Err(Settled.into());
            }
            Ok(Kind::Ended {
                request,
                why,
                at: now(),
            })
        });
        settled_once(r)
    }
}

/// What open invites hold back from anybody else.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reserved {
    /// Lowercased.
    pub names: BTreeSet<String>,
    pub ids: BTreeSet<HumanId>,
    pub prefixes: BTreeSet<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rig(tag: &str) -> (Invites, HumanId, AgentId, ConvId) {
        let d = crate::test_support::scratch(&format!("vilago-invites-{tag}"));
        (
            Invites::open(&d).unwrap(),
            HumanId("yuki".into()),
            AgentId("j1".into()),
            ConvId("d:j1|yuki".into()),
        )
    }

    fn turn() -> TurnId {
        TurnId::message("m@x")
    }

    /// **A card's ask is its yes, and carries its card** (#966): the answer
    /// reaches the card even across a restart, since `pending` reads the
    /// file; the same request is found again; `vilago admit` carries none.
    #[test]
    fn a_card_ask_is_its_yes_and_carries_its_card() {
        let (s, yuki, j1, c) = rig("card");
        let card = FromCard {
            account: 3,
            msg: 12,
            request: "7c1e2a9b0d3f4e56".into(),
        };
        assert!(!s.from_card(&card.request).unwrap());
        let p = s
            .request_from_card(&yuki, &j1, &c, "Invitee", card.clone())
            .unwrap();
        assert_eq!(p.card.as_ref(), Some(&card));
        let request = p.request;
        assert_eq!(s.pending().unwrap(), vec![p], "read back from the file");
        assert!(s.from_card(&card.request).unwrap());
        assert!(!s.from_card("0000000000000000").unwrap());
        let admit = s.request_now(&yuki, &j1, &c, "Oswald").unwrap();
        assert_eq!(admit.card, None);
        // Made, it says it came from a card; the admit's does not.
        s.record_made(request, 9, &HumanId("invitee".into()), "i", "cc", None)
            .unwrap();
        s.record_made(
            admit.request,
            10,
            &HumanId("oswald".into()),
            "o",
            "cc",
            None,
        )
        .unwrap();
        assert!(s.for_account(9).unwrap().unwrap().from_card);
        assert!(!s.for_account(10).unwrap().unwrap().from_card);
        // **Never called by its label** (#982 minors): the Board's is "your
        // invite from the Vilago app"; one asked with a name is its person's.
        assert!(s.for_account(9).unwrap().unwrap().labelled);
        assert_eq!(
            s.for_account(9).unwrap().unwrap().called(),
            "your invite from the Vilago app"
        );
        assert_eq!(
            s.for_account(10).unwrap().unwrap().called(),
            "Oswald's invite"
        );
        // A line written before this existed reads as having no card.
        let old: Kind =
            serde_json::from_str(r#"{"kind":"requested","proposal":1,"at":2}"#).unwrap();
        assert!(matches!(old, Kind::Requested { card: None, .. }), "{old:?}");
    }

    /// **A made invite says when its person joined** (#966): the backfill
    /// of `joined_at` reads it.
    #[test]
    fn a_made_invite_says_when_its_person_joined() {
        let (s, yuki, j1, c) = rig("joined-at");
        let req = s.request_now(&yuki, &j1, &c, "Oswald").unwrap();
        s.record_made(req.request, 9, &HumanId("oswald".into()), "o", "cc", None)
            .unwrap();
        assert_eq!(s.for_account(9).unwrap().unwrap().joined_at, None);
        s.record_joined(req.request, Some("ABCD"), "Ozzie", "o@x")
            .unwrap();
        let at = s
            .for_account(9)
            .unwrap()
            .unwrap()
            .joined_at
            .expect("joined");
        assert!(at > 0 && at <= now(), "{at}");
    }

    /// **An invite made now names its person at the join** (#966); one
    /// made before keeps the identity it fixed.
    #[test]
    fn a_new_invite_is_named_at_the_join_and_an_old_one_is_not() {
        let (s, yuki, j1, c) = rig("named-at-join");
        let req = s.request_now(&yuki, &j1, &c, "Oswald").unwrap();
        s.record_made(req.request, 9, &HumanId("oswald".into()), "o", "cc", None)
            .unwrap();
        assert!(s.for_account(9).unwrap().unwrap().named_at_join);
        let old: Kind = serde_json::from_str(
            r#"{"kind":"made","request":1,"account":2,"id":"mia","prefix":"m","provider":"cc","at":3}"#,
        )
        .unwrap();
        assert!(
            matches!(
                old,
                Kind::Made {
                    named_at_join: false,
                    ..
                }
            ),
            "{old:?}"
        );
    }

    /// The whole path: asked, answered, made, joined, and nothing after.
    #[test]
    fn an_invite_is_asked_made_and_joined_once() {
        let (s, yuki, j1, c) = rig("path");
        let p = s.propose(&yuki, &j1, &c, &turn(), " Oswald ").unwrap();
        assert_eq!(p.what.name, "Oswald");
        assert!(s.pending().unwrap().is_empty(), "a question, not a yes");
        s.asked(p.seq, 7).unwrap();
        let req = s.answer(p.seq, &yuki, true).unwrap().expect("a yes");
        assert_eq!(s.pending().unwrap(), vec![req.clone()]);
        s.record_made(req.request, 9, &HumanId("oswald".into()), "o", "cc", None)
            .unwrap();
        assert!(s.pending().unwrap().is_empty());
        let m = s.for_account(9).unwrap().expect("made");
        assert!(m.open());
        assert_eq!((m.name.as_str(), m.prefix.as_str()), ("Oswald", "o"));
        assert!(s
            .record_joined(req.request, Some("ABCD"), "Ozzie", "o@x")
            .unwrap());
        assert!(!s.for_account(9).unwrap().unwrap().open());
        assert!(
            !s.record_joined(req.request, Some("EEEE"), "Eve", "e@x")
                .unwrap(),
            "a second handshake admits nobody"
        );
        assert!(
            !s.record_ended(req.request, Why::Expired).unwrap(),
            "joined, so not ended"
        );
    }

    /// A question refused before it was asked is settled: not waiting,
    /// and nothing to make.
    #[test]
    fn a_refused_question_is_neither_waiting_nor_made() {
        let (s, yuki, j1, c) = rig("refused");
        let p = s.propose(&yuki, &j1, &c, &turn(), "Oswald").unwrap();
        s.refused(p.seq, "j1 runs on a provider only Yuki can use")
            .unwrap();
        assert!(s.waiting(&j1).unwrap().is_none());
        assert!(s.pending().unwrap().is_empty());
        assert!(s.refused(p.seq, "again").is_err(), "settled once");
    }

    /// A no makes nothing; somebody else cannot answer.
    #[test]
    fn only_the_operators_yes_makes_one() {
        let (s, yuki, j1, c) = rig("no");
        let p = s.propose(&yuki, &j1, &c, &turn(), "Oswald").unwrap();
        s.asked(p.seq, 7).unwrap();
        assert!(s.answer(p.seq, &HumanId("sam".into()), true).is_err());
        assert!(s.answer(p.seq, &yuki, false).unwrap().is_none());
        assert!(s.pending().unwrap().is_empty());
    }

    /// **An open invite holds its name, id and prefix**, and stops holding
    /// them once it has ended.
    #[test]
    fn an_open_invite_reserves_its_name_id_and_prefix() {
        let (s, yuki, j1, c) = rig("reserve");
        let p = s.propose(&yuki, &j1, &c, &turn(), "Oswald").unwrap();
        assert!(
            s.reserved().unwrap().names.contains("oswald"),
            "while asked"
        );
        s.asked(p.seq, 7).unwrap();
        let req = s.answer(p.seq, &yuki, true).unwrap().unwrap();
        s.record_made(req.request, 9, &HumanId("oswald".into()), "o", "cc", None)
            .unwrap();
        let r = s.reserved().unwrap();
        assert!(r.ids.contains(&HumanId("oswald".into())));
        assert!(r.prefixes.contains("o"));
        assert!(s.record_ended(req.request, Why::Expired).unwrap());
        assert_eq!(s.reserved().unwrap(), Reserved::default());
    }

    /// **Expiry and cancelling.** It ends at 24 hours and not before; a
    /// cancel asked ends it at once.
    #[test]
    fn an_invite_ends_at_its_life_or_when_cancelled() {
        let (s, yuki, j1, c) = rig("end");
        let p = s.propose(&yuki, &j1, &c, &turn(), "Oswald").unwrap();
        s.asked(p.seq, 7).unwrap();
        let req = s.answer(p.seq, &yuki, true).unwrap().unwrap();
        s.record_made(req.request, 9, &HumanId("oswald".into()), "o", "cc", None)
            .unwrap();
        let m = s.for_account(9).unwrap().unwrap();
        assert_eq!(
            m.to_end(m.made_at + INVITE_LIFE_SECS - 3600),
            None,
            "23 hours"
        );
        assert_eq!(m.to_end(m.made_at + INVITE_LIFE_SECS), Some(Why::Expired));
        assert!(s.ask_cancel("nobody").unwrap().is_err());
        assert!(s.ask_cancel("oswald").unwrap().is_ok(), "by name, any case");
        let m = s.for_account(9).unwrap().unwrap();
        assert_eq!(m.to_end(m.made_at), Some(Why::Cancelled));
    }

    /// **A key that admitted nobody is told once**, and another key is told
    /// again.
    #[test]
    fn a_turned_key_is_recorded_once() {
        let (s, yuki, j1, c) = rig("turned");
        let req = s.request_now(&yuki, &j1, &c, "Oswald").unwrap();
        assert_eq!(
            s.pending().unwrap(),
            vec![req.clone()],
            "the command is the yes"
        );
        s.record_made(req.request, 9, &HumanId("oswald".into()), "o", "cc", None)
            .unwrap();
        assert!(s
            .record_turned(req.request, Some("AAAA"), "Yuki", "j@x")
            .unwrap());
        assert!(!s
            .record_turned(req.request, Some("AAAA"), "Yuki", "j@x")
            .unwrap());
        assert!(s
            .record_turned(req.request, Some("BBBB"), "Eve", "e@x")
            .unwrap());
        assert!(
            s.for_account(9).unwrap().unwrap().open(),
            "a turned key ends nothing"
        );
    }

    /// **An invite that asks no name is labelled** (#966, Yuki: "Invitee",
    /// keeping "Guest" for another kind of invite): the first label not
    /// already an open invite's, a waiting ask's, or a person's here.
    #[test]
    fn an_invite_with_no_name_is_labelled_invitee_and_the_next_invitee_2() {
        let mut reg = crate::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .build();
        let mut r = Reserved::default();
        assert_eq!(label(&reg, &r), "Invitee");
        r.names.insert("invitee".into());
        assert_eq!(label(&reg, &r), "Invitee 2");
        r.names.insert("invitee 2".into());
        assert_eq!(label(&reg, &r), "Invitee 3");
        // A person here who went by a label, in any case, holds it too.
        reg.add_human("ivy", "INVITEE 3", "ivy@x");
        assert_eq!(label(&reg, &r), "Invitee 4");
    }

    /// **An agent's invite asks no name** (#982 minors): it is labelled as
    /// the Board's is, the label is carried from the ask to what is made,
    /// and the invite is called "your invite", never by the label. A line
    /// written before reads as named, and a named one writes no flag.
    #[test]
    fn an_agents_invite_is_labelled_and_never_called_by_it() {
        let (s, yuki, j1, c) = rig("labelled");
        let reg = crate::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .build();
        let p = s
            .propose_labelled(&reg, &yuki, &j1, &c, &turn(), false, None)
            .unwrap();
        assert_eq!(
            p.what,
            Invite {
                name: "Invitee".into(),
                labelled: true
            }
        );
        assert_eq!(p.what.whom(), "someone");
        let second = s
            .propose_labelled(&reg, &yuki, &j1, &c, &turn(), false, Some("the garden"))
            .unwrap();
        assert_eq!(second.what.name, "Invitee 2", "the first holds Invitee");
        assert_eq!(second.reason.as_deref(), Some("the garden"));
        s.asked(p.seq, 7).unwrap();
        let req = s.answer(p.seq, &yuki, true).unwrap().expect("a yes");
        assert!(req.labelled, "{req:?}");
        assert_eq!(req.called(), "your invite");
        assert_eq!(s.pending().unwrap(), vec![req.clone()], "read back");
        s.record_made(req.request, 9, &HumanId("invitee".into()), "i", "cc", None)
            .unwrap();
        let m = s.for_account(9).unwrap().unwrap();
        assert!(m.labelled && !m.from_card, "{m:?}");
        assert_eq!(m.called(), "your invite");
        // **Old lines keep their names** everywhere.
        let named = s.request_now(&yuki, &j1, &c, "Oswald").unwrap();
        assert!(!named.labelled);
        assert_eq!(named.called(), "Oswald's invite");
        let old: Kind = serde_json::from_str(
            r#"{"kind":"proposed","human":"yuki","asked_by":"j1","conv":"c","turn":"m:x@y","at":1,"name":"Ann"}"#,
        )
        .unwrap();
        assert!(
            matches!(
                old,
                Kind::Proposed {
                    labelled: false,
                    ..
                }
            ),
            "{old:?}"
        );
        assert!(!serde_json::to_string(&old).unwrap().contains("labelled"));
        let what = old.proposal(1).unwrap().what;
        assert_eq!((what.whom(), what.labelled), ("Ann", false));
    }

    /// **`cancel: true` takes every open invite its agent asked for** (#982
    /// minors), naming none: not another agent's, not another person's agent
    /// of the same serial, and not one already joined. One already asked to
    /// cancel is named again, and not written twice.
    #[test]
    fn a_cancel_takes_the_open_invites_its_agent_asked_for() {
        let (s, yuki, j1, c) = rig("cancel-asked-by");
        let j2 = AgentId("j2".into());
        let mut made = Vec::new();
        for (n, (by, name)) in [(&j1, "Oswald"), (&j1, "Mia"), (&j2, "Sam"), (&j1, "Ann")]
            .into_iter()
            .enumerate()
        {
            let p = s.request_now(&yuki, by, &c, name).unwrap();
            let id = HumanId(name.to_lowercase());
            s.record_made(p.request, n as u32 + 9, &id, &id.0[..1], "cc", None)
                .unwrap();
            made.push(p.request);
        }
        assert!(s
            .record_joined(made[1], Some("AAAA"), "Mia", "m@x")
            .unwrap());
        assert!(s
            .ask_cancel_asked_by(&HumanId("sam".into()), &j1)
            .unwrap()
            .is_empty());
        let asked = |s: &Invites| -> Vec<u64> {
            s.ask_cancel_asked_by(&yuki, &j1)
                .unwrap()
                .iter()
                .map(|m| m.request)
                .collect()
        };
        assert_eq!(asked(&s), vec![made[0], made[3]]);
        assert_eq!(asked(&s), vec![made[0], made[3]], "named again");
        let cancels = s
            .read_all()
            .unwrap()
            .iter()
            .filter(|e| matches!(e.kind, Kind::CancelAsked { .. }))
            .count();
        assert_eq!(cancels, 2, "not written twice");
        assert!(!s.for_account(11).unwrap().unwrap().cancel_asked, "j2's");
    }

    #[test]
    fn a_name_is_one_line_of_ordinary_text() {
        for bad in ["", "  ", "a@b", "Yuki · Sam", "two\nlines", &"x".repeat(41)] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name("Oswald").is_ok());
        assert!(check_name("Zoë Ångström").is_ok());
    }
}
