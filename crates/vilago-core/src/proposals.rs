//! **What every question the harness puts to a person has in common**, and
//! the list of stores such a question can be in (#352).
//!
//! An install, a new agent and an edit to an agent's own definition are each
//! a store of their own ([`crate::installs`], [`crate::provision`],
//! [`crate::edits`]), with its own lines for what happens after the answer.
//! Up to the answer they are the same: an agent proposes, the harness records
//! that it asked the person (as a message id), and the person's `1` or `2` is
//! recorded once, only after the question was asked, and only from the
//! proposal's owner; nothing expires (#840). That part is written once, here, as
//! [`Proposals`] over a store's line type; each store implements [`Line`] to
//! say which of its lines are which.
//!
//! **The lines on disk are each store's own enum, unchanged.** A store's
//! `Kind` is still what is serialised, so every existing file reads as it did
//! and every new line is written as it was.
//!
//! [`Questions`] is the one list of the three stores. The harness's question
//! loop, the note a turn is given about a waiting question, and the tools'
//! refusal to ask a second one all read it, so a store cannot be left out of
//! one of them: a missing `Edits` in the note's list is what #352 found.

use crate::actions::{Action, OwnerActions};
use crate::edits::{Changes, Edits};
use crate::groupjoins::{GroupJoins, Join};
use crate::ids::{AgentId, ConvId, HumanId};
use crate::installs::{Install, Installs};
use crate::invites::{Invite, Invites};
use crate::provision::{Create, Provisioning};
use crate::workasks::{WorkAsk, WorkAsks};
use anyhow::Result;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// How long a proposal stays answerable.
///
/// Short enough that a provisioning decision does not stay live past when it
/// made sense; long enough that answering after lunch is not a refusal.
pub const PROPOSAL_MAX_AGE_SECS: u64 = 24 * 60 * 60;

/// **The refusals every harness-asked question makes when it is answered**:
/// whose it is and how old it is.
///
/// **There is no turn in here any more, and that is the fix, not an
/// omission.** This used to be `confirmable`, which also refused "the turn that
/// proposed" and then "any turn a message did not start". Both existed because
/// the answer arrived as the AGENT's tool call, and those were the only ways to
/// tell the agent's reply from the person's. They were not enough: the merge
/// agent's review of #281 showed the "yes" was only ever the agent's claim --
/// nothing ever read what the person said -- and that the person learned what
/// was proposed only from the agent. Now the harness posts the question itself
/// and takes the person's answer as a message it intercepts, from their own
/// signing key, before any turn. Nothing is confirmed from inside a turn, so
/// there is no turn to check.
///
/// The caller holds the store's lock: this is the check half of a
/// read-check-append, or two deliveries of one answer both pass it.
pub fn answerable(owner: &HumanId, human: &HumanId) -> Result<()> {
    // **Whose, not how old** (#840 2c, Yuki: nothing expires). The past was
    // settled once, at the first 2c boot; a request now waits until its
    // person answers it or its agent withdraws it.
    if owner != human {
        anyhow::bail!("that request is not yours to answer");
    }
    Ok(())
}

/// One line of a question store: its sequence number and what it records.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry<K> {
    pub seq: u64,
    #[serde(flatten)]
    pub kind: K,
}

impl<K> crate::jsonl::Seq for Entry<K> {
    fn seq(&self) -> u64 {
        self.seq
    }
}

/// **A question an agent asked**, as the harness needs it to put it to the
/// person: who asked, whose it is, where, when, and `what` -- the part that
/// differs by store.
#[derive(Clone, Debug, PartialEq)]
pub struct Proposal<W> {
    pub seq: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub at: u64,
    /// **Asked for by the person themself** (#840): a confirmation, not an
    /// approval. False on every request recorded before this.
    pub confirm: bool,
    /// **The agent's own words** for why it asks (#840 PR 3, LLD §3.4):
    /// shown on screen A apart from what the harness verified. None when it
    /// gave none, and on every request recorded before this.
    pub reason: Option<String>,
    pub what: W,
}

impl<W> Proposal<W> {
    /// The same proposal with `what` replaced by `f(what)`.
    pub fn map<V>(self, f: impl FnOnce(W) -> V) -> Proposal<V> {
        Proposal {
            seq: self.seq,
            human: self.human,
            asked_by: self.asked_by,
            conv: self.conv,
            at: self.at,
            confirm: self.confirm,
            reason: self.reason,
            what: f(self.what),
        }
    }
}

/// A proposal waiting on its person, with the message id of the latest
/// posting of its question once the harness has asked it.
#[derive(Clone, Debug, PartialEq)]
pub struct Waiting<W> {
    pub proposal: Proposal<W>,
    pub asked: Option<u32>,
}

/// **Which of a store's lines are the shared ones.** Implemented by each
/// store's `Kind`, the enum its lines are serialised as.
pub trait Line: Serialize + DeserializeOwned {
    /// What a proposal in this store is for.
    type What: Clone;
    /// The proposal a `proposed` line describes, or `None` for any other line.
    fn proposal(&self, seq: u64) -> Option<Proposal<Self::What>>;
    /// `(proposal, what)` for a line that **amends a proposal still waiting**
    /// (#2019): what the person is shown and a yes carries out is the newest
    /// such line's, not the proposal's own. `None` for every other line, and
    /// in every store with no amendments.
    fn amends(&self) -> Option<(u64, Self::What)> {
        None
    }
    /// `(proposal, msg)` for an `asked` line, or `None`.
    fn asked_of(&self) -> Option<(u64, u32)>;
    /// The line recording that the harness posted `proposal`'s question as
    /// message `msg`.
    fn asked(proposal: u64, msg: u32, at: u64) -> Self;
    /// The line recording that `proposal` was put to its person without a
    /// chat question (#840): as approval row `row`, or as the open line
    /// `line`. Its `msg` is 0, which is never a message.
    fn asked_marker(proposal: u64, row: Option<String>, line: Option<u32>, at: u64) -> Self;
    /// The line recording that `proposal`'s chat question was posted as
    /// `msg` AND that approval row `row` stands for it (#840, #898): one line,
    /// so an older build reading the latest `Asked` still finds a real message.
    fn asked_with_row(proposal: u64, msg: u32, row: String, at: u64) -> Self;
    /// `(proposal, row)` for an `asked` line that names an approval row.
    fn asked_row(&self) -> Option<(u64, String)>;
    /// The line settling `p` as declined because it lapsed, with `reason`
    /// (#840): a `Declined` that a person's own no never carries a reason on.
    fn lapsed(p: &Proposal<Self::What>, reason: &str, at: u64) -> Self;
    /// **How this line settles a request**, if it does (#840): answered
    /// either way, refused without asking, or settled with a reason when
    /// nobody said no. What a row standing for it is closed with.
    fn settled_how(&self) -> Option<(u64, Settled)>;
    /// The proposal this line settles -- answered either way, or (for an edit)
    /// refused without asking -- or `None`. One answer with
    /// [`Line::settled_how`], which it reads.
    fn settles(&self) -> Option<u64> {
        self.settled_how().map(|(p, _)| p)
    }
    /// The line recording the person's answer to `p`: a yes when `yes`.
    fn answered(p: &Proposal<Self::What>, yes: bool, at: u64) -> Self;
}

/// **A store of questions to a person**: the proposals, the harness asking
/// them, and the answers. Each store adds its own lines for what follows a
/// yes; they go through [`Proposals::append`] and [`Proposals::update`].
pub struct Proposals<K> {
    entries: crate::jsonl::Appender<Entry<K>>,
}

impl<K: Line> Proposals<K> {
    /// The store in the file at `path`.
    pub fn at(path: PathBuf) -> Self {
        Self {
            entries: crate::jsonl::Appender::new(path),
        }
    }

    pub fn path(&self) -> &Path {
        self.entries.path()
    }

    pub fn read_all(&self) -> Result<Vec<Entry<K>>> {
        self.entries.read_all()
    }

    /// Append the line `build` makes from its sequence number.
    pub fn append(&self, build: impl FnOnce(u64) -> K) -> Result<Entry<K>> {
        self.entries.append(|seq| Entry {
            seq,
            kind: build(seq),
        })
    }

    /// Append the line `decide` makes from every line and the new sequence
    /// number, under the store's lock; nothing is written when it errors.
    pub fn update(&self, decide: impl FnOnce(&[Entry<K>], u64) -> Result<K>) -> Result<Entry<K>> {
        self.entries.update(|all, seq| {
            Ok(Entry {
                seq,
                kind: decide(all, seq)?,
            })
        })
    }

    /// Record a proposal, and return it as the store reads it back.
    pub fn propose(&self, build: impl FnOnce(u64) -> K) -> Result<Proposal<K::What>> {
        let e = self.append(build)?;
        e.kind
            .proposal(e.seq)
            .ok_or_else(|| anyhow::anyhow!("the proposal just written is not one"))
    }

    /// Record that the harness posted the question, as message `msg` on the
    /// asking agent's account.
    ///
    /// May be recorded more than once for one proposal: when anything lands
    /// in the chat between the question and the answer, the answer is
    /// ambiguous and the question is posted again. The latest one counts.
    pub fn asked(&self, proposal: u64, msg: u32) -> Result<()> {
        self.append(|_| K::asked(proposal, msg, crate::now()))?;
        Ok(())
    }

    /// **The approval row standing for `proposal`** (#840): the latest one
    /// any `Asked` line named. A plain `asked` written later (a chat question
    /// posted again) does not lose it.
    pub fn row_of(&self, proposal: u64) -> Result<Option<String>> {
        Ok(self
            .read_all()?
            .iter()
            .filter_map(|e| e.kind.asked_row())
            .filter(|(p, _)| *p == proposal)
            .map(|(_, r)| r)
            .next_back())
    }

    /// **How `proposal` was settled** (#840): by the line that settled it,
    /// the first. `None` while it waits.
    pub fn settled_how(&self, proposal: u64) -> Result<Option<Settled>> {
        Ok(self
            .read_all()?
            .iter()
            .filter_map(|e| e.kind.settled_how())
            .find(|(p, _)| *p == proposal)
            .map(|(_, how)| how))
    }

    /// **Withdraw `proposal` if it still waits** (#840): settled as a
    /// `Declined` carrying `reason`, under the store's lock, so a withdraw and
    /// a person's answer cannot both win. False when it was already settled;
    /// an error when there is no such request.
    pub fn withdraw(&self, proposal: u64, reason: &str) -> Result<bool> {
        let wrote = self.update(|all, _| {
            if settled(all).contains(&proposal) {
                return Err(AlreadySettled.into());
            }
            let Some(p) = find(all, proposal) else {
                anyhow::bail!("there is no request {proposal}");
            };
            Ok(K::lapsed(&p, reason, crate::now()))
        });
        match wrote {
            Ok(_) => Ok(true),
            Err(e) if e.downcast_ref::<AlreadySettled>().is_some() => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Record that the question was posted as `msg` and that approval row
    /// `row` stands for it, on one line (#840, #898).
    pub fn asked_with_row(&self, proposal: u64, msg: u32, row: &str) -> Result<()> {
        self.append(|_| K::asked_with_row(proposal, msg, row.to_string(), crate::now()))?;
        Ok(())
    }

    /// Record that the request was put to its person without a chat
    /// question: as an approval row, or a line that opens it (#840).
    pub fn asked_marker(
        &self,
        proposal: u64,
        row: Option<String>,
        line: Option<u32>,
    ) -> Result<()> {
        self.append(|_| K::asked_marker(proposal, row, line, crate::now()))?;
        Ok(())
    }

    /// **The person's answer, as the harness received it.**
    ///
    /// Read, check and append under ONE lock: the check is "is this proposal
    /// still live", and doing it outside the append's lock lets two deliveries
    /// of one `1` both pass it and act twice.
    ///
    /// Refused unless the harness has ASKED -- an answer to a question nobody
    /// has seen is not an answer -- and unless the person is its owner and it
    /// is not settled already. Nothing expires (#840): an old request is
    /// answered as a new one is. On a yes, `Some` is the sequence number of the
    /// line that recorded it and the proposal it answers.
    pub fn answer(
        &self,
        proposal: u64,
        human: &HumanId,
        yes: bool,
    ) -> Result<Option<(u64, Proposal<K::What>)>> {
        let mut answered = None;
        let e = self.update(|all, _| {
            let p = open_to_answer(all, proposal, human)?;
            let line = K::answered(&p, yes, crate::now());
            answered = Some(p);
            Ok(line)
        })?;
        Ok(answered.filter(|_| yes).map(|p| (e.seq, p)))
    }

    /// **A yes with no question put** (#2037 and #2038, as #2026 did for a
    /// calendar write): the person's own agent's request, another person's
    /// work ask or a group join is allowed as it is
    /// recorded, so it never waits on a card. Only its person's, and only
    /// while it is unsettled -- the same two checks [`Proposals::answer`]
    /// makes, but not that the harness has asked, which it never will. `Some`
    /// is the sequence number of the yes and the proposal it answers.
    pub fn allow_now(&self, proposal: u64, human: &HumanId) -> Result<(u64, Proposal<K::What>)> {
        let mut allowed = None;
        let e = self.update(|all, _| {
            if settled(all).contains(&proposal) {
                anyhow::bail!("that request has already been answered");
            }
            let Some(p) = find(all, proposal) else {
                anyhow::bail!("there is no such request");
            };
            answerable(&p.human, human)?;
            let line = K::answered(&p, true, crate::now());
            allowed = Some(p);
            Ok(line)
        })?;
        let p = allowed.ok_or_else(|| anyhow::anyhow!("the yes was written for no request"))?;
        Ok((e.seq, p))
    }

    /// **Whether `human` may answer `proposal` now** (#840): exactly what
    /// [`Proposals::answer`] checks -- put to someone, unsettled and theirs --
    /// so a card offers a yes only where one would be taken.
    pub fn open_to(&self, proposal: u64, human: &HumanId) -> Result<bool> {
        Ok(open_to_answer(&self.read_all()?, proposal, human).is_ok())
    }

    /// **The oldest live proposal by `asked_by`**, with the latest posting of
    /// its question if the harness has asked it. Live is unsettled: nothing
    /// expires (#840).
    pub fn waiting(&self, asked_by: &AgentId) -> Result<Option<Waiting<K::What>>> {
        Ok(self
            .waiting_all()?
            .into_iter()
            .find(|w| w.proposal.asked_by == *asked_by))
    }

    /// [`Proposals::waiting`] for every agent at once, from one read of the
    /// file.
    pub fn waiting_all(&self) -> Result<Vec<Waiting<K::What>>> {
        Ok(waiting_in(&self.read_all()?))
    }
}

/// **Whether `proposal` was ever put to its person** (#2038): a question
/// posted, or a row or a line standing for it. One allowed with none was
/// taken with no card, and its person is told of it instead.
pub fn was_asked<K: Line>(all: &[Entry<K>], proposal: u64) -> bool {
    all.iter().any(|e| {
        e.kind.asked_of().is_some_and(|(p, _)| p == proposal)
            || e.kind.asked_row().is_some_and(|(p, _)| p == proposal)
    })
}

/// The proposals `all` settles.
pub fn settled<K: Line>(all: &[Entry<K>]) -> HashSet<u64> {
    all.iter().filter_map(|e| e.kind.settles()).collect()
}

/// The proposal with sequence number `seq` in `all`, or `None` when that line
/// is not a proposal or is not there.
pub fn find<K: Line>(all: &[Entry<K>], seq: u64) -> Option<Proposal<K::What>> {
    let mut p = all
        .iter()
        .find(|e| e.seq == seq)
        .and_then(|e| e.kind.proposal(e.seq))?;
    // **The newest amendment**, if the proposal was amended (#2019).
    if let Some(what) = all
        .iter()
        .rev()
        .find_map(|e| e.kind.amends().filter(|(s, _)| *s == seq).map(|(_, w)| w))
    {
        p.what = what;
    }
    Some(p)
}

/// Each agent's oldest live proposal in `all` at `now`, in the order they
/// were proposed.
fn waiting_in<K: Line>(all: &[Entry<K>]) -> Vec<Waiting<K::What>> {
    let settled = settled(all);
    let mut latest: HashMap<u64, u32> = HashMap::new();
    for e in all {
        // **Put to the person by any `Asked` line** (#840 PR 3): a row or a
        // line, recorded with `msg` 0, is how every request is put now; there
        // is no chat question left for a 0 to be mistaken for.
        if let Some((proposal, msg)) = e.kind.asked_of() {
            latest.insert(proposal, msg);
        }
    }
    // **Every one, not one per agent** (#840 PR 3): a bare `1` no longer has
    // to mean one thing, so any number may wait at once (the tools' cap is
    // 20 per agent).
    // **Amended** (#2019): the newest amendment of each, once.
    let mut amended: HashMap<u64, K::What> = HashMap::new();
    for e in all {
        if let Some((proposal, what)) = e.kind.amends() {
            amended.insert(proposal, what);
        }
    }
    all.iter()
        .filter(|e| !settled.contains(&e.seq))
        .filter_map(|e| e.kind.proposal(e.seq))
        .map(|mut p| {
            if let Some(what) = amended.get(&p.seq) {
                p.what = what.clone();
            }
            Waiting {
                asked: latest.get(&p.seq).copied(),
                proposal: p,
            }
        })
        .collect()
}

/// **Every request that went unanswered past the old 24-hour life, settled
/// as declined** (#840, deploy's review of #894, P1.1). Expiry was only ever a
/// filter at read time, never written, so lifting it would bring back every
/// unanswered request since the install began. Run once, before the age checks
/// go. A request already settled gets nothing, so a second run writes nothing.
/// One locked update per request, so each check and write is atomic.
pub fn settle_lapsed<K: Line>(store: &Proposals<K>, now: u64) -> Result<Vec<u64>> {
    let mut done = Vec::new();
    loop {
        let mut picked = None;
        let wrote = store.update(|all, _| {
            let settled = settled(all);
            let Some(p) = all
                .iter()
                .filter(|e| !settled.contains(&e.seq))
                .filter_map(|e| e.kind.proposal(e.seq))
                .find(|p| lapsed_at(p.at, now))
            else {
                return Err(NothingLapsed.into());
            };
            let line = K::lapsed(&p, LAPSED, now);
            picked = Some(p.seq);
            Ok(line)
        });
        match wrote {
            Ok(_) => done.extend(picked),
            Err(e) if e.downcast_ref::<NothingLapsed>().is_some() => return Ok(done),
            Err(e) => return Err(e),
        }
    }
}

/// Whether a request asked at `at` went unanswered past the old 24-hour life.
fn lapsed_at(at: u64, now: u64) -> bool {
    now.saturating_sub(at) > PROPOSAL_MAX_AGE_SECS
}

/// **What [`settle_lapsed`] would settle, without writing** (#840 2c): the
/// requests unsettled and past the old life, by seq. Read-only: a plain read
/// of the store, no lock.
pub fn lapsed<K: Line>(store: &Proposals<K>, now: u64) -> Result<Vec<u64>> {
    let all = store.read_all()?;
    let settled = settled(&all);
    Ok(all
        .iter()
        .filter(|e| !settled.contains(&e.seq))
        .filter_map(|e| e.kind.proposal(e.seq))
        .filter(|p| lapsed_at(p.at, now))
        .map(|p| p.seq)
        .collect())
}

/// **The one rule for whether an answer to `proposal` from `human` would be
/// taken** (#840): [`Proposals::answer`] applies it under the lock, and
/// [`Proposals::open_to`] reads it for a card.
fn open_to_answer<K: Line>(
    all: &[Entry<K>],
    proposal: u64,
    human: &HumanId,
) -> Result<Proposal<K::What>> {
    if settled(all).contains(&proposal) {
        anyhow::bail!("that request has already been answered");
    }
    let Some(p) = find(all, proposal) else {
        anyhow::bail!("there is no such request");
    };
    let was_asked = all
        .iter()
        .any(|e| e.kind.asked_of().is_some_and(|(q, _)| q == proposal));
    if !was_asked {
        anyhow::bail!("that request has not been put to anyone yet");
    }
    answerable(&p.human, human)?;
    Ok(p)
}

/// What a request settled by [`settle_lapsed`] gives as its reason.
pub const LAPSED: &str = "lapsed before approvals moved to the Tasks app";

/// `withdraw`'s stop: an answer got there first.
#[derive(Debug)]
struct AlreadySettled;

impl std::fmt::Display for AlreadySettled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("already settled")
    }
}

impl std::error::Error for AlreadySettled {}

/// `settle_lapsed`'s stop: nothing left past the old life.
#[derive(Debug)]
struct NothingLapsed;

impl std::fmt::Display for NothingLapsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("nothing lapsed")
    }
}

impl std::error::Error for NothingLapsed {}

/// **The request an approval row stands for**, as `"<store>:<seq>"`
/// (#840): what the row carries, and what the Tasks app sends back.
/// [`Questions::find_ref`] reads it.
pub fn approval_ref(q: &Question) -> String {
    let store = match q.what {
        What::Install(_) => "installs",
        What::Create(_) => "provision",
        What::Edit(_) => "edits",
        What::Act(_) => "actions",
        What::Invite(_) => "invites",
        What::Join(_) => "joins",
        What::Ask(_) => "asks",
    };
    format!("{store}:{}", q.seq)
}

/// **How a request was settled** (#840): what an approval row standing for
/// it is closed with. Not written anywhere: read from the line that settled
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settled {
    Allowed,
    NotAllowed,
    /// Nobody said no: withdrawn, lapsed, refused or expired, and why.
    Because(String),
}

/// What a question to a person is for, from any of the stores.
///
/// Read from its store and held for a pass: an `Act` -- a Bluesky request
/// carries the posts it names (#892 PR 3a) -- is the largest, and boxing it
/// would buy nothing a file read notices, as `workasks::Kind` says.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Install(Install),
    Create(Create),
    Edit(Changes),
    Act(Action),
    /// The operator's agent asks to invite a person (#686).
    Invite(Invite),
    /// Another person's agent, asked into a group (#687).
    Join(Join),
    /// Work asked of another person's agent (#689).
    Ask(WorkAsk),
}

/// A question from any of the stores.
pub type Question = Proposal<What>;

/// **The stores a question to a person can be in**, opened together. Every
/// reader of "what question is waiting" goes through this, so none of them
/// can leave a store out.
pub struct Questions {
    pub installs: Installs,
    pub provisioning: Provisioning,
    pub edits: Edits,
    pub actions: OwnerActions,
    /// Invites the operator's agents asked for (#686).
    pub invites: Invites,
    /// Other persons' agents waiting to be asked into a group (#687).
    pub joins: GroupJoins,
    /// Work asked of another person's agent, waiting for that person (#689).
    pub asks: WorkAsks,
    /// **Not a question**: the key cards `add_provider` asked for (#340). A
    /// card is answered by pasting a key into it, not with 1 or 2, so it is
    /// in none of the lists below. It is opened here because this is what
    /// every tool already holds.
    pub keys: crate::keycards::KeyCards,
    /// **Not a question either**: the Claude logins `add_provider` asked
    /// for (#794). Answered by a code pasted in the one-to-one, which the
    /// harness takes.
    pub logins: crate::claudelogins::ClaudeLogins,
    /// **Not a question either**: the Agent Config cards asked for (#499). A
    /// change is chosen in the card, not answered with 1 or 2.
    pub agent_cards: crate::agentcards::AgentCards,
    /// **Not a question either**: the groups `create_group` asked for
    /// (#644). The harness makes them; nobody is asked.
    pub groups: crate::grouprequests::GroupRequests,
    /// **Not a question**: the icon changes `change_icon` asked for (#645),
    /// carried out by the harness right after the turn.
    pub icons: crate::icons::Icons,
}

impl Questions {
    pub fn open(root: &Path) -> Result<Self> {
        Ok(Self {
            installs: Installs::open(root)?,
            provisioning: Provisioning::open(root)?,
            edits: Edits::open(root)?,
            actions: OwnerActions::open(root)?,
            invites: Invites::open(root)?,
            joins: GroupJoins::open(root)?,
            asks: WorkAsks::open(root)?,
            keys: crate::keycards::KeyCards::open(root)?,
            logins: crate::claudelogins::ClaudeLogins::open(root)?,
            agent_cards: crate::agentcards::AgentCards::open(root)?,
            groups: crate::grouprequests::GroupRequests::open(root)?,
            icons: crate::icons::Icons::open(root)?,
        })
    }

    /// [`settle_lapsed`] over every question store; how many were settled.
    /// **Each store's lapsed requests, settled when `write`** (#840 2c), as
    /// `(store, seqs)` with the store named as [`approval_ref`] names it.
    /// Without `write`, only read: what the first 2c boot would settle.
    pub fn lapsed_each(&self, now: u64, write: bool) -> Result<Vec<(&'static str, Vec<u64>)>> {
        fn one<K: Line>(p: &Proposals<K>, now: u64, write: bool) -> Result<Vec<u64>> {
            if write {
                settle_lapsed(p, now)
            } else {
                lapsed(p, now)
            }
        }
        Ok(vec![
            ("installs", one(self.installs.proposals(), now, write)?),
            ("provision", one(self.provisioning.proposals(), now, write)?),
            ("edits", one(self.edits.proposals(), now, write)?),
            ("actions", one(self.actions.proposals(), now, write)?),
            ("invites", one(self.invites.proposals(), now, write)?),
            ("joins", one(self.joins.proposals(), now, write)?),
            ("asks", one(self.asks.proposals(), now, write)?),
        ])
    }

    pub fn settle_lapsed_all(&self, now: u64) -> Result<usize> {
        Ok(settle_lapsed(self.installs.proposals(), now)?.len()
            + settle_lapsed(self.provisioning.proposals(), now)?.len()
            + settle_lapsed(self.edits.proposals(), now)?.len()
            + settle_lapsed(self.actions.proposals(), now)?.len()
            + settle_lapsed(self.invites.proposals(), now)?.len()
            + settle_lapsed(self.joins.proposals(), now)?.len()
            + settle_lapsed(self.asks.proposals(), now)?.len())
    }

    /// **Every request waiting on its person**, reading each store once:
    /// those put to them first, then the oldest (#840 PR 3: any number per
    /// agent).
    pub fn waiting_all(&self) -> Result<Vec<Waiting<What>>> {
        let mut out: Vec<Waiting<What>> = [
            as_questions(self.installs.waiting_all()?, What::Install),
            as_questions(self.provisioning.waiting_all()?, What::Create),
            as_questions(self.edits.waiting_all()?, What::Edit),
            as_questions(self.actions.waiting_all()?, What::Act),
            as_questions(self.invites.waiting_all()?, What::Invite),
            as_questions(self.joins.waiting_all()?, What::Join),
            as_questions(self.asks.waiting_all()?, What::Ask),
        ]
        .into_iter()
        .flatten()
        .collect();
        out.sort_by_key(|w| (w.asked.is_none(), w.proposal.at, w.proposal.seq));
        Ok(out)
    }

    /// [`Questions::waiting_all`] for one agent.
    pub fn waiting(&self, agent: &AgentId) -> Result<Vec<Waiting<What>>> {
        Ok(self
            .waiting_all()?
            .into_iter()
            .filter(|w| &w.proposal.asked_by == agent)
            .collect())
    }

    /// **How many requests `agent` has waiting** (#840 PR 3), for the tools'
    /// cap of 20.
    pub fn open_for(&self, agent: &AgentId) -> Result<usize> {
        Ok(self.waiting(agent)?.len())
    }

    /// **How many requests `agent` itself asked for are waiting** (#840
    /// cleanup): a work ask or a group join is asked of it by another
    /// agent, so it is not the agent's own to count against its cap, nor to
    /// withdraw.
    pub fn open_own(&self, agent: &AgentId) -> Result<usize> {
        Ok(self
            .waiting(agent)?
            .iter()
            .filter(|w| !matches!(w.proposal.what, What::Ask(_) | What::Join(_)))
            .count())
    }

    /// **Record that `q` was put to its person in the Tasks app** (#840 PR 3):
    /// its row, or the line that opens it, posted; no chat message.
    pub fn asked_marker(&self, q: &Question, row: Option<&str>) -> Result<()> {
        let row = row.map(str::to_string);
        match q.what {
            What::Install(_) => self.installs.proposals().asked_marker(q.seq, row, None),
            What::Create(_) => self.provisioning.proposals().asked_marker(q.seq, row, None),
            What::Edit(_) => self.edits.proposals().asked_marker(q.seq, row, None),
            What::Act(_) => self.actions.proposals().asked_marker(q.seq, row, None),
            What::Invite(_) => self.invites.proposals().asked_marker(q.seq, row, None),
            What::Join(_) => self.joins.proposals().asked_marker(q.seq, row, None),
            What::Ask(_) => self.asks.proposals().asked_marker(q.seq, row, None),
        }
    }

    /// Record that the harness posted `q`, as message `msg`, in the store it
    /// came from.
    pub fn asked(&self, q: &Question, msg: u32) -> Result<()> {
        match q.what {
            What::Install(_) => self.installs.asked(q.seq, msg),
            What::Create(_) => self.provisioning.asked(q.seq, msg),
            What::Edit(_) => self.edits.asked(q.seq, msg),
            What::Act(_) => self.actions.asked(q.seq, msg),
            What::Invite(_) => self.invites.asked(q.seq, msg),
            What::Join(_) => self.joins.asked(q.seq, msg),
            What::Ask(_) => self.asks.asked(q.seq, msg),
        }
    }

    /// **The request `r` names** (#840), as [`approval_ref`] wrote it, and
    /// whether it is settled. `None` for a store or a request that is not
    /// there: a reference comes from a card, and a card can send anything.
    pub fn find_ref(&self, r: &str) -> Result<Option<(Question, bool)>> {
        let Some((store, seq)) = r.split_once(':') else {
            return Ok(None);
        };
        let Ok(seq) = seq.parse::<u64>() else {
            return Ok(None);
        };
        fn one<K: Line>(
            p: &Proposals<K>,
            seq: u64,
            what: fn(K::What) -> What,
        ) -> Result<Option<(Question, bool)>> {
            let all = p.read_all()?;
            Ok(find(&all, seq).map(|q| (q.map(what), settled(&all).contains(&seq))))
        }
        match store {
            "installs" => one(self.installs.proposals(), seq, What::Install),
            "provision" => one(self.provisioning.proposals(), seq, What::Create),
            "edits" => one(self.edits.proposals(), seq, What::Edit),
            "actions" => one(self.actions.proposals(), seq, What::Act),
            "invites" => one(self.invites.proposals(), seq, What::Invite),
            "joins" => one(self.joins.proposals(), seq, What::Join),
            "asks" => one(self.asks.proposals(), seq, What::Ask),
            _ => Ok(None),
        }
    }

    /// [`Proposals::settled_how`] in `q`'s own store (#840).
    pub fn settled_how(&self, q: &Question) -> Result<Option<Settled>> {
        match q.what {
            What::Install(_) => self.installs.proposals().settled_how(q.seq),
            What::Create(_) => self.provisioning.proposals().settled_how(q.seq),
            What::Edit(_) => self.edits.proposals().settled_how(q.seq),
            What::Act(_) => self.actions.proposals().settled_how(q.seq),
            What::Invite(_) => self.invites.proposals().settled_how(q.seq),
            What::Join(_) => self.joins.proposals().settled_how(q.seq),
            What::Ask(_) => self.asks.proposals().settled_how(q.seq),
        }
    }

    /// [`Proposals::open_to`] in `q`'s own store (#840).
    pub fn open_to(&self, q: &Question, human: &HumanId) -> Result<bool> {
        match q.what {
            What::Install(_) => self.installs.proposals().open_to(q.seq, human),
            What::Create(_) => self.provisioning.proposals().open_to(q.seq, human),
            What::Edit(_) => self.edits.proposals().open_to(q.seq, human),
            What::Act(_) => self.actions.proposals().open_to(q.seq, human),
            What::Invite(_) => self.invites.proposals().open_to(q.seq, human),
            What::Join(_) => self.joins.proposals().open_to(q.seq, human),
            What::Ask(_) => self.asks.proposals().open_to(q.seq, human),
        }
    }

    /// **Withdraw the request `r` names** (#840): [`Proposals::withdraw`] in
    /// its own store. `None` when `r` names nothing.
    pub fn withdraw_ref(&self, r: &str, reason: &str) -> Result<Option<bool>> {
        let Some((q, _)) = self.find_ref(r)? else {
            return Ok(None);
        };
        Ok(Some(match q.what {
            What::Install(_) => self.installs.proposals().withdraw(q.seq, reason)?,
            What::Create(_) => self.provisioning.proposals().withdraw(q.seq, reason)?,
            What::Edit(_) => self.edits.proposals().withdraw(q.seq, reason)?,
            What::Act(_) => self.actions.proposals().withdraw(q.seq, reason)?,
            What::Invite(_) => self.invites.proposals().withdraw(q.seq, reason)?,
            What::Join(_) => self.joins.proposals().withdraw(q.seq, reason)?,
            What::Ask(_) => self.asks.proposals().withdraw(q.seq, reason)?,
        }))
    }

    /// **The work ask row `task` stands for** (#689, #840), as a reference:
    /// the latest one asked about it. A work ask's row is made by the asking
    /// agent and carries no `approval` of its own.
    pub fn ask_ref_for(&self, task: &crate::TaskId) -> Result<Option<String>> {
        let all = self.asks.proposals().read_all()?;
        Ok(all
            .iter()
            .filter_map(|e| find(&all, e.seq))
            .filter(|p| &p.what.task == task)
            .map(|p| approval_ref(&p.map(What::Ask)))
            .next_back())
    }

    /// [`Proposals::row_of`] in `q`'s own store (#840).
    pub fn row_of(&self, q: &Question) -> Result<Option<String>> {
        match q.what {
            What::Install(_) => self.installs.proposals().row_of(q.seq),
            What::Create(_) => self.provisioning.proposals().row_of(q.seq),
            What::Edit(_) => self.edits.proposals().row_of(q.seq),
            What::Act(_) => self.actions.proposals().row_of(q.seq),
            What::Invite(_) => self.invites.proposals().row_of(q.seq),
            What::Join(_) => self.joins.proposals().row_of(q.seq),
            What::Ask(_) => self.asks.proposals().row_of(q.seq),
        }
    }

    /// [`Proposals::asked_with_row`] in `q`'s own store (#840).
    pub fn asked_with_row(&self, q: &Question, msg: u32, row: &str) -> Result<()> {
        match q.what {
            What::Install(_) => self.installs.proposals().asked_with_row(q.seq, msg, row),
            What::Create(_) => self
                .provisioning
                .proposals()
                .asked_with_row(q.seq, msg, row),
            What::Edit(_) => self.edits.proposals().asked_with_row(q.seq, msg, row),
            What::Act(_) => self.actions.proposals().asked_with_row(q.seq, msg, row),
            What::Invite(_) => self.invites.proposals().asked_with_row(q.seq, msg, row),
            What::Join(_) => self.joins.proposals().asked_with_row(q.seq, msg, row),
            What::Ask(_) => self.asks.proposals().asked_with_row(q.seq, msg, row),
        }
    }
}

fn as_questions<W>(ws: Vec<Waiting<W>>, what: fn(W) -> What) -> Vec<Waiting<What>> {
    ws.into_iter()
        .map(|w| Waiting {
            proposal: w.proposal.map(what),
            asked: w.asked,
        })
        .collect()
}

#[cfg(test)]
fn scratch(tag: &str) -> PathBuf {
    crate::test_support::scratch(&format!("vilago-proposals-{tag}"))
}

/// **The rules every question store shares**, once, against a store whose
/// lines are only the shared ones. Each store's own tests cover which of its
/// lines settle a proposal.
#[cfg(test)]
mod one_set_of_rules {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Ask {
        Proposed {
            human: HumanId,
            asked_by: AgentId,
            conv: ConvId,
            at: u64,
            what: String,
        },
        Asked {
            proposal: u64,
            msg: u32,
            at: u64,
        },
        Declined {
            proposal: u64,
            at: u64,
        },
        Requested {
            proposal: u64,
            at: u64,
        },
    }

    impl Line for Ask {
        type What = String;

        fn proposal(&self, seq: u64) -> Option<Proposal<String>> {
            let Ask::Proposed {
                human,
                asked_by,
                conv,
                at,
                what,
            } = self
            else {
                return None;
            };
            Some(Proposal {
                confirm: false,
                reason: None,
                seq,
                human: human.clone(),
                asked_by: asked_by.clone(),
                conv: conv.clone(),
                at: *at,
                what: what.clone(),
            })
        }

        fn asked_of(&self) -> Option<(u64, u32)> {
            match self {
                Ask::Asked { proposal, msg, .. } => Some((*proposal, *msg)),
                _ => None,
            }
        }

        fn asked(proposal: u64, msg: u32, at: u64) -> Self {
            Ask::Asked { proposal, msg, at }
        }

        fn asked_row(&self) -> Option<(u64, String)> {
            None
        }

        fn asked_with_row(proposal: u64, msg: u32, _row: String, at: u64) -> Self {
            Ask::Asked { proposal, msg, at }
        }

        fn lapsed(p: &Proposal<Self::What>, _reason: &str, at: u64) -> Self {
            Self::answered(p, false, at)
        }

        fn asked_marker(proposal: u64, _row: Option<String>, _line: Option<u32>, at: u64) -> Self {
            Ask::Asked {
                proposal,
                msg: 0,
                at,
            }
        }

        fn settled_how(&self) -> Option<(u64, Settled)> {
            match self {
                Ask::Requested { proposal, .. } => Some((*proposal, Settled::Allowed)),
                Ask::Declined { proposal, .. } => Some((*proposal, Settled::NotAllowed)),
                _ => None,
            }
        }

        fn answered(p: &Proposal<String>, yes: bool, at: u64) -> Self {
            let proposal = p.seq;
            if yes {
                Ask::Requested { proposal, at }
            } else {
                Ask::Declined { proposal, at }
            }
        }
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn store() -> Proposals<Ask> {
        Proposals::at(scratch("rules").join("asks.jsonl"))
    }

    fn propose_at(s: &Proposals<Ask>, by: &str, what: &str, at: u64) -> Proposal<String> {
        s.propose(|_| Ask::Proposed {
            human: yuki(),
            asked_by: AgentId(by.into()),
            conv: ConvId("crew".into()),
            at,
            what: what.into(),
        })
        .unwrap()
    }

    fn propose(s: &Proposals<Ask>, by: &str, what: &str) -> Proposal<String> {
        propose_at(s, by, what, crate::now())
    }

    fn err(r: Result<Option<(u64, Proposal<String>)>>) -> String {
        format!("{:#}", r.unwrap_err())
    }

    /// **An answer to a question nobody was asked is not an answer.** The
    /// harness only takes a reply once its question is out; the store holds
    /// the same line, so a `1` sent after the agent's own words and before the
    /// question cannot become consent.
    #[test]
    fn an_answer_before_the_question_was_asked_is_refused() {
        let s = store();
        let p = propose(&s, "j1", "go");
        assert!(err(s.answer(p.seq, &yuki(), true)).contains("not been put to anyone"));
        s.asked(p.seq, 3).unwrap();
        let (request, answered) = s.answer(p.seq, &yuki(), true).unwrap().expect("a yes");
        assert_eq!(answered, p, "the yes names what was proposed");
        assert!(request > p.seq);
    }

    /// **Another person's answer is not an answer.** The harness matches the
    /// reply to the owner's signing key; this is the store holding the line.
    #[test]
    fn someone_elses_answer_is_refused() {
        let s = store();
        let p = propose(&s, "j1", "go");
        s.asked(p.seq, 1).unwrap();
        assert!(err(s.answer(p.seq, &HumanId("sam".into()), true)).contains("not yours"));
        assert!(
            s.waiting(&AgentId("j1".into())).unwrap().is_some(),
            "still open"
        );
    }

    /// **One answer per question**, either way, and none to a request that
    /// does not exist.
    #[test]
    fn an_answer_counts_once() {
        let s = store();
        assert!(err(s.answer(999, &yuki(), true)).contains("no such request"));
        let p = propose(&s, "j1", "go");
        s.asked(p.seq, 1).unwrap();
        assert!(
            s.answer(p.seq, &yuki(), false).unwrap().is_none(),
            "a no is Ok(None)"
        );
        for yes in [true, false] {
            assert!(err(s.answer(p.seq, &yuki(), yes)).contains("already been answered"));
        }
        assert!(s.waiting(&AgentId("j1".into())).unwrap().is_none());
    }

    /// **Two deliveries of one `1` are one answer.** The check reads the file
    /// and the answer appends to it, under one lock; outside it, both would
    /// pass the check.
    #[test]
    fn concurrent_answers_record_one() {
        let s = std::sync::Arc::new(store());
        let p = propose(&s, "j1", "go");
        s.asked(p.seq, 1).unwrap();
        let won = (0..8)
            .map(|_| {
                let s = s.clone();
                std::thread::spawn(move || s.answer(p.seq, &yuki(), true).is_ok())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|w| *w)
            .count();
        assert_eq!(won, 1, "exactly one answer may win");
        let answers = s
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind.settles() == Some(p.seq))
            .count();
        assert_eq!(answers, 1, "and one line records it");
    }

    /// **Nothing expires** (#840 2c, Yuki): a question a day and more old
    /// still waits, and its answer is taken. The past was settled once, at
    /// the first 2c boot.
    #[test]
    fn an_old_proposal_still_waits_and_its_answer_is_taken() {
        let s = store();
        let old = crate::now() - PROPOSAL_MAX_AGE_SECS - 1;
        let p = propose_at(&s, "j1", "go", old);
        s.asked(p.seq, 1).unwrap();
        assert!(s.waiting(&AgentId("j1".into())).unwrap().is_some());
        s.answer(p.seq, &yuki(), true).unwrap();
    }

    /// **One question per agent at a time**, and `waiting` is how the harness
    /// knows which: the oldest live one, with the LATEST posting of it -- the
    /// one the person's answer has to follow. Per agent.
    #[test]
    fn waiting_names_the_oldest_live_proposal_and_its_latest_question() {
        let s = store();
        let j1 = AgentId("j1".into());
        assert!(s.waiting(&j1).unwrap().is_none());
        let first = propose(&s, "j1", "go");
        let _second = propose(&s, "j1", "node");
        let other = propose(&s, "j2", "rust");
        let w = s.waiting(&j1).unwrap().unwrap();
        assert_eq!((w.proposal.seq, w.asked), (first.seq, None));
        s.asked(first.seq, 20).unwrap();
        s.asked(first.seq, 21).unwrap();
        assert_eq!(
            s.waiting(&j1).unwrap().unwrap().asked,
            Some(21),
            "the latest"
        );
        s.answer(first.seq, &yuki(), true).unwrap();
        assert_eq!(
            s.waiting(&j1).unwrap().unwrap().proposal.what,
            "node",
            "then the next"
        );
        let all = s.waiting_all().unwrap();
        assert_eq!(
            all.iter()
                .map(|w| w.proposal.what.as_str())
                .collect::<Vec<_>>(),
            vec!["node", "rust"],
            "one per agent, in the order proposed"
        );
        assert_eq!(
            s.waiting(&AgentId("j2".into())).unwrap().unwrap().proposal,
            other
        );
    }
}

/// **The list of stores**: every reader of "what question is waiting" goes
/// through [`Questions`], so each store is read, and the choice between them
/// is made in one place.
#[cfg(test)]
mod the_list_of_stores {
    use super::*;
    use crate::provision::TurnId;

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn j1() -> AgentId {
        AgentId("j1".into())
    }

    fn install(q: &Questions, by: &AgentId) -> u64 {
        q.installs
            .propose(
                &yuki(),
                by,
                &ConvId("crew".into()),
                &TurnId::message("m"),
                "go",
                "1.27.1",
                "core:go",
            )
            .unwrap()
            .seq
    }

    fn create(q: &Questions, by: &AgentId) -> u64 {
        q.provisioning
            .propose(
                &yuki(),
                by,
                &ConvId("crew".into()),
                "watch the deploys",
                false,
                crate::persona::Persona::default(),
                &TurnId::message("m"),
                None,
                None,
            )
            .unwrap()
            .seq
    }

    fn edit(q: &Questions, by: &AgentId) -> u64 {
        q.edits
            .propose(
                &yuki(),
                by,
                &ConvId("crew".into()),
                &TurnId::message("m"),
                Changes {
                    role: Some("reviewer".into()),
                    ..Default::default()
                },
            )
            .unwrap()
            .seq
    }

    fn invite(q: &Questions, a: &AgentId) -> u64 {
        q.invites
            .propose(
                &HumanId("yuki".into()),
                a,
                &ConvId("crew".into()),
                &crate::provision::TurnId::message("m@x"),
                "Oswald",
            )
            .unwrap()
            .seq
    }

    fn join(q: &Questions, a: &AgentId) -> u64 {
        q.joins
            .propose(
                &HumanId("yuki".into()),
                a,
                &ConvId("crew".into()),
                &crate::groupjoins::Join {
                    grpid: "g1".into(),
                    name: "Family".into(),
                    by: crate::ids::InstanceKey::new("sam", "s1"),
                    members: vec!["Sam".into(), "Yuki".into()],
                },
            )
            .unwrap()
    }

    fn ask(q: &Questions, a: &AgentId) -> u64 {
        q.asks
            .propose(
                &HumanId("yuki".into()),
                a,
                &ConvId("crew".into()),
                &crate::workasks::WorkAsk {
                    task: crate::task::TaskId("t1".into()),
                    for_whom: HumanId("sam".into()),
                    by: crate::ids::InstanceKey::new("sam", "s1"),
                    title: "a poster".into(),
                    note: None,
                    pointer: "poster.md".into(),
                    three: true,
                    envoy_room: None,
                },
            )
            .unwrap()
    }

    /// **A question in any one store is found.** An edit is the one a
    /// hand-written list left out (#352).
    #[test]
    fn a_question_in_each_store_is_found() {
        for (store, propose) in [
            ("installs", install as fn(&Questions, &AgentId) -> u64),
            ("provisioning", create),
            ("edits", edit),
            ("invites", invite),
            ("joins", join),
            ("asks", ask),
        ] {
            let q = Questions::open(&scratch("each")).unwrap();
            let seq = propose(&q, &j1());
            let w = q.waiting(&j1()).unwrap().into_iter().next();
            let w = w.unwrap_or_else(|| panic!("a question in {store} was not found"));
            assert_eq!(w.proposal.seq, seq, "{store}");
            let found = match w.proposal.what {
                What::Install(_) => "installs",
                What::Create(_) => "provisioning",
                What::Edit(_) => "edits",
                What::Act(_) => "actions",
                What::Invite(_) => "invites",
                What::Join(_) => "joins",
                What::Ask(_) => "asks",
            };
            assert_eq!(found, store);
        }
    }

    /// **Every request of one agent waits at once** (#840 PR 3): those put
    /// to the person first, then the oldest.
    #[test]
    fn an_agents_requests_all_wait_put_ones_first() {
        let q = Questions::open(&scratch("order")).unwrap();
        let older = edit(&q, &j1());
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let newer = install(&q, &j1());
        let seqs = |q: &Questions| -> Vec<u64> {
            q.waiting(&j1())
                .unwrap()
                .iter()
                .map(|w| w.proposal.seq)
                .collect()
        };
        assert_eq!(seqs(&q), vec![older, newer], "neither put: oldest first");
        q.installs
            .proposals()
            .asked_marker(newer, None, None)
            .unwrap();
        assert_eq!(seqs(&q), vec![newer, older], "the one put first");
        assert_eq!(q.open_for(&j1()).unwrap(), 2);
    }

    /// **Each agent's own**, from one read of each store.
    #[test]
    fn every_agent_gets_its_own_question() {
        let q = Questions::open(&scratch("agents")).unwrap();
        let j2 = AgentId("j2".into());
        install(&q, &j1());
        edit(&q, &j2);
        let all = q.waiting_all().unwrap();
        assert_eq!(all.len(), 2);
        let of = |a: &AgentId| all.iter().find(|w| &w.proposal.asked_by == a).unwrap();
        assert!(matches!(of(&j1()).proposal.what, What::Install(_)));
        assert!(matches!(of(&j2).proposal.what, What::Edit(_)));
    }

    /// **The asking is recorded in the store the question came from**, and
    /// nowhere else.
    #[test]
    fn asked_is_recorded_in_the_store_it_came_from() {
        for propose in [install as fn(&Questions, &AgentId) -> u64, create, edit] {
            let q = Questions::open(&scratch("asked")).unwrap();
            propose(&q, &j1());
            let w = q.waiting(&j1()).unwrap().into_iter().next().unwrap();
            q.asked(&w.proposal, 42).unwrap();
            assert_eq!(
                q.waiting(&j1()).unwrap().into_iter().next().unwrap().asked,
                Some(42)
            );
            let asked_in = [
                q.installs.waiting(&j1()).unwrap().and_then(|w| w.asked),
                q.provisioning.waiting(&j1()).unwrap().and_then(|w| w.asked),
                q.edits.waiting(&j1()).unwrap().and_then(|w| w.asked),
            ];
            assert_eq!(asked_in.iter().flatten().count(), 1, "{asked_in:?}");
        }
    }
}

/// **The files a live install already has read, and write, as before.**
/// Every line below was produced at `ada76c0`, the commit before the stores
/// shared this module, by each store's own `Entry` type and
/// `serde_json::to_string` -- what `jsonl::Appender` writes.
#[cfg(test)]
mod the_lines_already_on_disk {
    use super::*;

    const INSTALLS: &str = r#"{"seq":1,"kind":"proposed","human":"yuki","asked_by":"yuki/j1","conv":"room-1","token":"000001","turn":"m:ask@x","at":1758900000,"tool":"go","version":"1.27.1","spec":"core:go"}
{"seq":2,"kind":"proposed","human":"yuki","asked_by":"yuki/j1","conv":"room-1","token":"000002","turn":"m:ask@x","at":1758900000,"tool":"go","version":"1.27.1","spec":"core:go","task":"t15"}
{"seq":3,"kind":"asked","proposal":1,"msg":7,"at":1758900001}
{"seq":4,"kind":"requested","proposal":1,"at":1758900002}
{"seq":5,"kind":"declined","proposal":2,"at":1758900003}
{"seq":6,"kind":"installed","request":4,"tool":"go","version":"1.27.1","at":1758900004}
{"seq":7,"kind":"announced","request":4,"at":1758900005}
{"seq":8,"kind":"resumed","proposal":2,"at":1758900006}
"#;

    const PROVISION: &str = r#"{"seq":1,"kind":"proposed","human":"yuki","asked_by":"j1","conv":"crew","token":"000001","turn":"m:first@x","at":1758900000,"purpose":"watch the deploys","room":false,"persona":{"preamble":"You watch deploys.","wants":["tell me when one fails"]},"provider":"openrouter","model":null}
{"seq":2,"kind":"asked","proposal":1,"msg":9,"at":1758900001}
{"seq":3,"kind":"requested","proposal":1,"provider":"openrouter","model":null,"room":false}
{"seq":4,"kind":"created","request":3,"agent":"j2"}
{"seq":5,"kind":"introduced","request":3}
{"seq":6,"kind":"declined","proposal":1,"at":1758900002}
{"seq":7,"kind":"failed","request":3,"reason":"chatmail refused"}
"#;

    const EDITS: &str = r#"{"seq":1,"kind":"proposed","human":"yuki","asked_by":"j2","conv":"room-1","turn":"m:ask@x","at":1758900000,"changes":{"role":"reviewer"}}
{"seq":2,"kind":"asked","proposal":1,"msg":11,"at":1758900001}
{"seq":3,"kind":"requested","proposal":1,"at":1758900002}
{"seq":4,"kind":"applied","request":3,"at":1758900003}
{"seq":5,"kind":"proposed","human":"yuki","asked_by":"j2","conv":"room-1","turn":"m:ask2@x","at":1758900004,"changes":{"role":"writer"}}
{"seq":6,"kind":"refused","proposal":5,"reason":"no such effort","at":1758900005}
{"seq":7,"kind":"declined","proposal":5,"at":1758900006}
{"seq":8,"kind":"failed","request":3,"reason":"disk full","at":1758900007}
"#;

    fn byte_for_byte<K: Line>(text: &str) {
        for line in text.lines() {
            let e: Entry<K> = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
            assert_eq!(serde_json::to_string(&e).unwrap(), line);
        }
    }

    /// Each line parses as the store's `Entry` and is written back
    /// unchanged, so a new line is in the format an older build reads.
    #[test]
    fn every_line_reads_and_writes_back_byte_for_byte() {
        byte_for_byte::<crate::installs::Kind>(INSTALLS);
        byte_for_byte::<crate::provision::Kind>(PROVISION);
        byte_for_byte::<crate::edits::Kind>(EDITS);
    }

    /// **The stores read them as what they are**: settled proposals stay
    /// settled, and an answer to one is refused as already given.
    #[test]
    fn the_stores_read_them_as_settled() {
        let root = scratch("ondisk");
        std::fs::write(root.join("installs.jsonl"), INSTALLS).unwrap();
        std::fs::write(root.join("provision.jsonl"), PROVISION).unwrap();
        std::fs::write(root.join("edits.jsonl"), EDITS).unwrap();
        let q = Questions::open(&root).unwrap();
        assert!(q.waiting_all().unwrap().is_empty());
        assert_eq!(q.installs.tools().unwrap(), vec!["core:go".to_string()]);
        assert!(q.installs.settled_rows().unwrap().is_empty(), "resumed");
        assert!(q.provisioning.pending().unwrap().is_empty());
        assert!(q.provisioning.awaiting_introduction().unwrap().is_empty());
        assert!(q.edits.pending().unwrap().is_empty());
        let yuki = HumanId("yuki".into());
        for e in [
            q.installs.answer(1, &yuki, true).unwrap_err(),
            q.edits.answer(1, &yuki, true).unwrap_err(),
            q.edits.answer(5, &yuki, true).unwrap_err(),
        ] {
            assert!(format!("{e:#}").contains("already been answered"), "{e:#}");
        }
    }
}

/// **A request put to its person without a chat question** (#840), and
/// **one the person asked for themself**: both additive, so what today's
/// build wrote reads as before and what this one writes, today's build reads.
#[cfg(test)]
mod asked_without_a_message {
    use super::*;
    use crate::ids::{AgentId, ConvId, HumanId};
    use crate::installs::{Installs, Kind};
    use crate::TurnId;

    #[test]
    fn an_old_proposed_line_reads_as_an_approval_and_an_old_asked_as_a_chat_message() {
        let p: Kind = serde_json::from_str(
            r#"{"kind":"proposed","human":"yuki","asked_by":"j1","conv":"c","token":"t","turn":"m:x@y","at":1,"tool":"go","version":"1"}"#,
        )
        .unwrap();
        assert!(!p.proposal(1).unwrap().confirm);
        let a: Kind =
            serde_json::from_str(r#"{"kind":"asked","proposal":1,"msg":7,"at":2}"#).unwrap();
        assert_eq!(a.asked_of(), Some((1, 7)));
        assert!(matches!(
            a,
            Kind::Asked {
                row: None,
                line: None,
                ..
            }
        ));
    }

    /// **A marker puts a request to its person** (#840 PR 3): its row or its
    /// line, no chat message -- and it is answerable.
    #[test]
    fn a_marker_puts_a_request_to_its_person() {
        let d = crate::test_support::scratch("proposals-marker");
        let s = Installs::open(&d).unwrap();
        let yuki = HumanId("yuki".into());
        let p = s
            .propose_for(
                &yuki,
                &AgentId("j1".into()),
                &ConvId("c".into()),
                &TurnId::message("m@x"),
                "go",
                "1.27.1",
                "go",
                None,
            )
            .unwrap();
        s.proposals()
            .asked_marker(p.seq, Some("t5".into()), None)
            .unwrap();
        let w = s.waiting(&p.asked_by).unwrap().unwrap();
        assert_eq!(w.asked, Some(0), "put, with no chat message");
        assert!(
            s.answer(p.seq, &yuki, true).unwrap().is_some(),
            "but the request was put to its person"
        );
    }

    /// **A row rides on the chat question's own line** (#840, #898): the new
    /// build reads the row, and an older build, reading the latest `Asked`
    /// line with `row` ignored, still finds the chat question's message, so
    /// a rolled-back build still asks and a `1` still works.
    #[test]
    fn an_older_build_still_finds_the_chat_question_when_a_row_rides_on_it() {
        let d = crate::test_support::scratch("asked-with-row");
        let s = Installs::open(&d).unwrap();
        let p = s
            .propose_for(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &ConvId("c".into()),
                &TurnId::message("m@x"),
                "go",
                "1.27.1",
                "go",
                None,
            )
            .unwrap();
        s.proposals().asked_with_row(p.seq, 41, "t9").unwrap();
        assert_eq!(s.waiting(&p.asked_by).unwrap().unwrap().asked, Some(41));
        let last = std::fs::read_to_string(s.proposals().path())
            .unwrap()
            .lines()
            .last()
            .unwrap()
            .to_string();
        let v: serde_json::Value = serde_json::from_str(&last).unwrap();
        assert_eq!(v["kind"], "asked");
        assert_eq!(v["msg"], 41, "the chat message, not 0: {last}");
        assert_eq!(v["row"], "t9");
        #[allow(dead_code)]
        #[derive(serde::Deserialize)]
        struct OldAsked {
            proposal: u64,
            msg: u32,
            at: u64,
        }
        let old: OldAsked = serde_json::from_value(v).unwrap();
        assert_eq!(
            old.msg, 41,
            "what an older build takes as the question's message"
        );
    }

    /// **A re-posted chat question keeps its row** (#840): the row is the
    /// latest one any `Asked` line named, so a plain `asked` after "something
    /// arrived between" does not lose it.
    #[test]
    fn the_row_survives_a_reposted_question() {
        let d = crate::test_support::scratch("row-of");
        let s = Installs::open(&d).unwrap();
        let p = s
            .propose_for(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &ConvId("c".into()),
                &TurnId::message("m@x"),
                "go",
                "1.27.1",
                "go",
                None,
            )
            .unwrap();
        assert_eq!(s.proposals().row_of(p.seq).unwrap(), None);
        s.proposals().asked_with_row(p.seq, 41, "t9").unwrap();
        s.proposals().asked(p.seq, 52).unwrap();
        assert_eq!(s.proposals().row_of(p.seq).unwrap().as_deref(), Some("t9"));
        assert_eq!(s.waiting(&p.asked_by).unwrap().unwrap().asked, Some(52));
    }

    /// **A request is found by the reference its row carries** (#840), and
    /// says whether it is settled. A reference to nothing is nothing.
    #[test]
    fn a_request_is_found_by_the_reference_its_row_carries() {
        let d = crate::test_support::scratch("find-ref");
        let s = Installs::open(&d).unwrap();
        let p = s
            .propose_for(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &ConvId("c".into()),
                &TurnId::message("m@x"),
                "go",
                "1.27.1",
                "go",
                None,
            )
            .unwrap();
        let q = Questions::open(&d).unwrap();
        let asked = q
            .waiting(&AgentId("j1".into()))
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .proposal;
        let r = approval_ref(&asked);
        assert_eq!(r, format!("installs:{}", p.seq));
        let (found, settled) = q.find_ref(&r).unwrap().expect("found");
        assert_eq!(
            (found.seq, found.human.0.as_str(), settled),
            (p.seq, "yuki", false)
        );
        s.proposals().asked(p.seq, 41).unwrap();
        s.answer(p.seq, &HumanId("yuki".into()), true).unwrap();
        assert!(q.find_ref(&r).unwrap().unwrap().1, "settled once answered");
        for nothing in ["installs:999", "nope:1", "installs:x", "installs", ""] {
            assert!(q.find_ref(nothing).unwrap().is_none(), "{nothing:?}");
        }
    }

    /// **A withdraw and an answer cannot both win** (#840): whichever is
    /// written first under the store's lock settles it, and the other is
    /// told so. A withdraw is a `Declined` with its reason, not a person's no.
    #[test]
    fn withdraw_settles_once_and_loses_to_an_answer() {
        let d = crate::test_support::scratch("withdraw");
        let s = Installs::open(&d).unwrap();
        let propose = || {
            s.propose_for(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &ConvId("c".into()),
                &TurnId::message("m@x"),
                "go",
                "1.27.1",
                "go",
                None,
            )
            .unwrap()
        };
        let answered = propose();
        s.proposals().asked(answered.seq, 41).unwrap();
        s.answer(answered.seq, &HumanId("yuki".into()), true)
            .unwrap();
        assert!(!s
            .proposals()
            .withdraw(answered.seq, "withdrawn by j1")
            .unwrap());

        let open = propose();
        assert!(s.proposals().withdraw(open.seq, "withdrawn by j1").unwrap());
        assert!(
            !s.proposals().withdraw(open.seq, "withdrawn by j1").unwrap(),
            "once"
        );
        let reason = s
            .proposals()
            .read_all()
            .unwrap()
            .into_iter()
            .find_map(|e| match e.kind {
                crate::installs::Kind::Declined {
                    proposal, reason, ..
                } if proposal == open.seq => Some(reason),
                _ => None,
            });
        assert_eq!(reason, Some(Some("withdrawn by j1".to_string())));
        assert!(
            s.answer(open.seq, &HumanId("yuki".into()), true).is_err(),
            "nor is it answered after"
        );
        assert!(s.proposals().withdraw(999, "x").is_err(), "no such request");
    }

    /// **A request says how it was settled** (#840): a yes, a no, or a
    /// reason when nobody said no. Not settled is `None`.
    #[test]
    fn a_request_says_how_it_was_settled() {
        let d = crate::test_support::scratch("settled-how");
        let s = Installs::open(&d).unwrap();
        let propose = || {
            let p = s
                .propose_for(
                    &HumanId("yuki".into()),
                    &AgentId("j1".into()),
                    &ConvId("c".into()),
                    &TurnId::message("m@x"),
                    "go",
                    "1.27.1",
                    "go",
                    None,
                )
                .unwrap();
            s.proposals().asked(p.seq, 41).unwrap();
            p.seq
        };
        let (yes, no, gone, open) = (propose(), propose(), propose(), propose());
        s.answer(yes, &HumanId("yuki".into()), true).unwrap();
        s.answer(no, &HumanId("yuki".into()), false).unwrap();
        s.proposals().withdraw(gone, "withdrawn by j1").unwrap();
        let how = |seq| s.proposals().settled_how(seq).unwrap();
        assert_eq!(how(yes), Some(Settled::Allowed));
        assert_eq!(how(no), Some(Settled::NotAllowed));
        assert_eq!(how(gone), Some(Settled::Because("withdrawn by j1".into())));
        assert_eq!(how(open), None);
    }

    /// What a build from before this reads: its own shape of the two lines.
    #[test]
    fn todays_build_reads_what_this_one_writes() {
        #[allow(dead_code)]
        #[derive(serde::Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum Old {
            Proposed {
                human: String,
                asked_by: String,
                conv: String,
                token: String,
                turn: String,
                at: u64,
                tool: String,
                version: String,
            },
            Asked {
                proposal: u64,
                msg: u32,
                at: u64,
            },
        }
        let asked =
            serde_json::to_string(&Kind::asked_marker(1, Some("t5".into()), Some(9), 3)).unwrap();
        assert!(matches!(
            serde_json::from_str::<Old>(&asked).unwrap(),
            Old::Asked { msg: 0, .. }
        ));
        let mut proposed: serde_json::Value = serde_json::from_str(
            r#"{"kind":"proposed","human":"yuki","asked_by":"j1","conv":"c","token":"t","turn":"m:x@y","at":1,"tool":"go","version":"1"}"#,
        )
        .unwrap();
        proposed["confirm"] = serde_json::Value::Bool(true);
        let back: Kind = serde_json::from_value(proposed).unwrap();
        assert!(back.proposal(1).unwrap().confirm);
        let written = serde_json::to_string(&back).unwrap();
        assert!(matches!(
            serde_json::from_str::<Old>(&written).unwrap(),
            Old::Proposed { .. }
        ));
    }
}

/// **Requests unanswered past the old 24-hour life, settled once** (#840,
/// deploy's review of #894, P1.1). Built for PR 2, which runs it before the
/// age checks go.
#[cfg(test)]
mod settling_what_lapsed {
    use super::*;
    use crate::installs::{Installs, Kind};
    use crate::TurnId;

    /// An install proposed at `at`, written as a line so its age is chosen.
    fn proposed_at(s: &Installs, at: u64) -> u64 {
        s.proposals()
            .append(|_| Kind::Proposed {
                reason: None,
                human: HumanId("yuki".into()),
                asked_by: AgentId("j1".into()),
                conv: ConvId("c".into()),
                token: "t".into(),
                turn: TurnId::message("m@x"),
                at,
                tool: "go".into(),
                version: "1.27.1".into(),
                spec: "go".into(),
                task: None,
                confirm: false,
                remove: false,
            })
            .unwrap()
            .seq
    }

    /// **Open to its person exactly while an answer would be taken** (#840;
    /// 2b's final review): put to someone, unsettled, theirs, and within the
    /// age `answer` still takes. A card offers a yes only then.
    #[test]
    fn a_request_is_open_to_its_person_only_while_an_answer_would_be_taken() {
        let d = crate::test_support::scratch("proposals-open-to");
        let s = Installs::open(&d).unwrap();
        let (yuki, mia) = (HumanId("yuki".into()), HumanId("mia".into()));
        let now = crate::now();
        let fresh = proposed_at(&s, now);
        assert!(
            !s.proposals().open_to(fresh, &yuki).unwrap(),
            "not put to anyone yet"
        );
        s.proposals().asked(fresh, 41).unwrap();
        assert!(s.proposals().open_to(fresh, &yuki).unwrap());
        assert!(!s.proposals().open_to(fresh, &mia).unwrap(), "not hers");
        let old = proposed_at(&s, now - PROPOSAL_MAX_AGE_SECS - 10);
        s.proposals().asked(old, 42).unwrap();
        assert!(
            s.proposals().open_to(old, &yuki).unwrap(),
            "nothing expires (2c)"
        );
        s.answer(fresh, &yuki, true).unwrap();
        assert!(!s.proposals().open_to(fresh, &yuki).unwrap(), "answered");
        assert!(
            !s.proposals().open_to(999, &yuki).unwrap(),
            "no such request"
        );
    }

    #[test]
    fn lapsed_proposals_are_declined_once_and_young_ones_stay_open() {
        let d = crate::test_support::scratch("proposals-lapsed");
        let s = Installs::open(&d).unwrap();
        let now = crate::now();
        let old = proposed_at(&s, now - PROPOSAL_MAX_AGE_SECS - 1);
        let young = proposed_at(&s, now - PROPOSAL_MAX_AGE_SECS + 1);
        assert_eq!(settle_lapsed(s.proposals(), now).unwrap(), [old]);
        assert!(
            settle_lapsed(s.proposals(), now).unwrap().is_empty(),
            "nothing twice"
        );
        let all = s.proposals().read_all().unwrap();
        let settled = settled(&all);
        assert!(settled.contains(&old), "the old one is settled");
        assert!(!settled.contains(&young), "the young one is still open");
        assert!(
            all.iter()
                .any(|e| matches!(e.kind, Kind::Declined { proposal, .. } if proposal == old)),
            "as declined: nothing is applied"
        );
    }

    /// **A lapsed request says so** (#840, the final review): settled as
    /// declined, with a reason a person's own "no" never has, so the two can
    /// be told apart afterwards.
    #[test]
    fn a_lapsed_request_is_declined_with_its_reason() {
        let d = crate::test_support::scratch("proposals-lapsed-reason");
        let s = Installs::open(&d).unwrap();
        let now = crate::now();
        let old = proposed_at(&s, now - PROPOSAL_MAX_AGE_SECS - 1);
        settle_lapsed(s.proposals(), now).unwrap();
        let reason = s
            .proposals()
            .read_all()
            .unwrap()
            .into_iter()
            .find_map(|e| match e.kind {
                Kind::Declined {
                    proposal, reason, ..
                } if proposal == old => Some(reason),
                _ => None,
            });
        assert_eq!(reason, Some(Some(LAPSED.to_string())));
    }

    #[test]
    fn every_store_is_settled_through_questions() {
        let d = crate::test_support::scratch("proposals-lapsed-all");
        let q = Questions::open(&d).unwrap();
        let now = crate::now();
        proposed_at(&q.installs, now - PROPOSAL_MAX_AGE_SECS - 10);
        assert_eq!(q.settle_lapsed_all(now).unwrap(), 1);
        assert_eq!(q.settle_lapsed_all(now).unwrap(), 0);
    }
}
