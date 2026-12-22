//! Requests to create an agent, and what became of them.
//!
//! **An agent does not create an agent.** It asks the harness to, and the
//! harness does the provisioning — a chatmail account, a serial, a registry
//! entry — because none of that is a decision a model should be making and all
//! of it needs dc-core, which the tool surface deliberately cannot reach.
//!
//! **The agent asks; the person answers the HARNESS** (owner, 2026-09-24).
//! A call records a *proposal*. The harness then posts the question itself, in
//! the agent's one-to-one with its person -- the preamble, the provider, the
//! model -- and provisions only when the person replies `1`, a message the
//! harness intercepts from their own signing key before any turn.
//!
//! It used to be two tool calls, the second in a different turn (#97 §2a),
//! later tightened to a turn a message started. Both tightenings answered the
//! wrong question -- whether the confirming CALL was far enough from the
//! proposing one -- when the call was the agent's either way: nothing read
//! what the person said, and they learned what was proposed only from the
//! agent. MEASURED 2026-09-22, an agent does try to confirm its own proposal
//! at once (j1, row t87). The merge agent's review of #281 named the rest.
//!
//! Same split as [`crate::wake`]: the decision is a fold over this store and is
//! tested without a box, while the delivery lives in the harness and contains no
//! policy. It is here rather than in the harness for the same reason the wake
//! decision is — so that "what is still outstanding" is answerable by reading a
//! file, including after a restart.
//!
//! **Settled, not deleted.** A request that succeeded records the serial it
//! actually got, and one that failed records why. A store that removed finished
//! rows could not answer "why is there no j4" — and n-way's #1069 is the same
//! shape: an outcome that went nowhere is indistinguishable from the request
//! vanishing.

use crate::ids::{AgentId, ConvId, HumanId};
use crate::now;
pub use crate::proposals::{answerable, PROPOSAL_MAX_AGE_SECS};
use crate::proposals::{Line, Proposals};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// **What turn this is.** Two calls in one turn share it; a later turn does not.
///
/// It is the triggering message's `rfc724` id when a message started the turn —
/// *"a genuinely new incoming message"* is literally the requirement, and two
/// turns somehow triggered by the same message are the same request and must
/// not confirm each other — and a generated id otherwise (a fired job, the boot
/// sweep, a first message).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnId(pub String);

impl TurnId {
    /// The turn a message started.
    pub fn message(rfc724: &str) -> Self {
        TurnId(format!("m:{rfc724}"))
    }

    /// A turn no message started. `what` names the kind, so a log or a store
    /// can say which.
    pub fn generated(what: &str) -> Self {
        Self::unique(&format!("g:{what}"))
    }

    /// A live call or its separate turn to raise tasks after hangup (#2308).
    pub fn call() -> Self {
        Self::unique("c")
    }

    fn unique(prefix: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        TurnId(format!("{prefix}:{t}:{n}"))
    }

    /// **The Message-ID of the message that started this turn**, if one did
    /// (#1296, step 4): what an answer to an agent's message is entered from.
    pub fn message_id(&self) -> Option<&str> {
        self.0.strip_prefix("m:").filter(|id| !id.is_empty())
    }

    /// **The Message-ID of the line that showed a ring note's words**, if a
    /// ring note started this turn (#1327's review, N4): what its ask is
    /// matched by.
    pub fn echo(&self) -> Option<&str> {
        self.0.strip_prefix("p:").filter(|id| !id.is_empty())
    }

    /// Whether a message started this turn, rather than the harness.
    pub fn is_message(&self) -> bool {
        self.0.starts_with("m:")
    }

    /// **A fired job's turn** (#937): named for the job and the moment it
    /// fired, never a message's. A fired job walked as `message("")` until
    /// #937 -- `"m:"` -- and every check that means "the person asked in a
    /// message" passed for it: the soul switch (#661), the Claude sign-in
    /// and the invite.
    pub fn scheduled(job: &crate::ScheduleId, at: u64) -> Self {
        TurnId(format!("s:{}:{at}", job.0))
    }

    /// **A Pebble ring note's turn** (#1023, LLD §5): its person's own
    /// words, spoken into their ring and posted to their link, named for the
    /// line that echoed them into the chat. **Not a message**: the checks
    /// that want a typed one -- the standing yes (#661), the Claude and
    /// Codex sign-ins, the invite -- refuse it, as a link is weaker proof
    /// than a signed message. The ones that want their own word here and
    /// now take it ([`TurnId::is_message_or_ring`]).
    pub fn pebble(echo: &str) -> Self {
        TurnId(format!("p:{echo}"))
    }

    /// Whether a ring note started this turn.
    pub fn is_pebble(&self) -> bool {
        self.0.starts_with("p:")
    }

    /// **The person's own words started this turn** (#1023): a message, or
    /// their ring. Whose words they were is the requester's to say, not
    /// this.
    pub fn is_message_or_ring(&self) -> bool {
        self.is_message() || self.is_pebble()
    }

    pub fn is_call(&self) -> bool {
        self.0.starts_with("c:")
    }

    /// Only for recording what prompted a task hand-off. A call gives
    /// none of the other permissions a message or ring note would.
    pub fn is_their_words(&self) -> bool {
        self.is_message_or_ring() || self.is_call()
    }

    /// The job a fired turn is for, when this is one.
    pub fn schedule(&self) -> Option<crate::ScheduleId> {
        let (job, _) = self.0.strip_prefix("s:")?.rsplit_once(':')?;
        Some(crate::ScheduleId(job.to_string()))
    }
}

/// What happened, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// **An agent asked, and nothing has been decided.** This is not a request:
    /// it is a question, and it buys nothing.
    Proposed {
        human: HumanId,
        /// Whose turn made the call. Recorded so a room can see which agent
        /// did it, not only that it happened.
        asked_by: AgentId,
        /// Where it was asked — and so where the new agent introduces itself
        /// when the room was asked for.
        conv: ConvId,
        /// A short id for the proposal. Nothing carries it any more -- the
        /// person answers the harness's question, not a token -- but existing
        /// rows have it and it names the row in logs.
        token: String,
        /// The turn that asked. Recorded, not checked: see [`answerable`].
        turn: TurnId,
        /// When it was proposed, so an unanswered one can expire.
        at: u64,
        /// What the person wants it for, in their words. May be empty: a person
        /// is allowed to want another agent without justifying it.
        purpose: String,
        /// **Whether the new agent belongs in `conv` too.**
        ///
        /// `false` is the default and the product's shape (owner,
        /// 2026-09-19): the new agent starts in a **1:1 with its person** and
        /// says hello there. `true` is only for a human who asked for the new
        /// agent to be in a room with the others, and then `conv` is that room.
        #[serde(default)]
        room: bool,
        /// The persona the agent proposed for it: a preamble, the person's
        /// wants in their own words. Empty when the agent
        /// wrote none, and then no definition is written and the new agent is
        /// the generic one.
        #[serde(default)]
        persona: crate::persona::Persona,
        /// **The provider it will run on, decided when it is ASKED for.** It
        /// used to be chosen when the agent confirmed, from a numbered list the
        /// agent put to its person. The harness now shows the person what they
        /// are approving, so it has to be settled before the question goes
        /// out. `None` on rows written before that.
        #[serde(default)]
        provider: Option<String>,
        /// A model on that provider, if the person named one.
        #[serde(default)]
        model: Option<String>,
        /// **Its Job, as the person wrote it in the Tasks app** (#804): the
        /// title becomes its `role`, the details its `persona`, in place of
        /// an assembled one. `None` for an agent an agent proposed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        job: Option<Job>,
        /// **The Tasks card it was made from** (#804): told each step, and
        /// what came of it. A proposal with a card is answered as it is
        /// recorded, and never asked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        card: Option<CardAt>,
        /// The id the card made for this request, so the same request sent
        /// twice makes one agent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<String>,
        /// The task row the person began from, closed once the agent has
        /// said hello (#804).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row: Option<String>,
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
        /// **An agent or an envoy** (#971 PR 3a). Absent for an agent, and on
        /// every line before kinds.
        #[serde(default, skip_serializing_if = "crate::AgentKind::is_agent")]
        agent_kind: crate::AgentKind,
    },
    /// **The harness put the question to the person**, as message `msg` on the
    /// asking agent's account, in its one-to-one with them.
    ///
    /// May appear more than once for one proposal: when anything lands in the
    /// chat between the question and the answer, the answer is ambiguous and
    /// the question is posted again. The latest one is the one that counts.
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
    /// **The person said yes and the harness is to make it.**
    ///
    /// It carries the provider and model copied from the proposal, which are
    /// what the question named; the proposal has the rest. `Created` and
    /// `Introduced` reference this transition's seq, so the harness's two
    /// later steps are untouched by the split.
    Requested {
        /// The [`Kind::Proposed`] this answers. **`0` on a line written before
        /// proposals existed**, which carried the request inline; those fields
        /// are below and `resolve` reads them.
        #[serde(default)]
        proposal: u64,
        /// The provider the question named. `None` on lines written before
        /// the provider was chosen when proposing; `assignment_for` then uses
        /// the one this person last asked for, else the only one configured.
        #[serde(default)]
        provider: Option<String>,
        /// A model on that provider, if they named one — "a developer agent on
        /// GLM 5.3 from OpenRouter" is a provider and a model.
        #[serde(default)]
        model: Option<String>,
        // **The pre-proposal shape, still readable.** Before #97 a `requested`
        // line carried everything inline. `jsonl::read_file` SKIPS a line this
        // build cannot parse, so an install upgrading with an agent awaiting
        // its introduction would lose the row silently — the agent would never
        // say hello and nothing would say why. These are only read when
        // `proposal` is 0; a new line never sets them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        human: Option<HumanId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asked_by: Option<AgentId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conv: Option<ConvId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        purpose: Option<String>,
        #[serde(default)]
        room: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persona: Option<crate::persona::Persona>,
    },
    /// The harness made it, with the serial it actually allocated.
    Created { request: u64, agent: AgentId },
    /// It said who it was.
    ///
    /// **A separate step from [`Kind::Created`], and it has to be.** A new agent
    /// is put into the room by another agent, which sends the group over email
    /// — its own copy arrives seconds later, not in the same breath. MEASURED
    /// on the live rig: introducing inside provisioning failed with `room
    /// "crew" has not reached yuki/j1 yet`, and the accept landed immediately
    /// after. So this is retried until the room is actually there.
    Introduced { request: u64 },
    /// The harness could not, with the reason.
    ///
    /// **Recorded rather than dropped.** Provisioning happens after the turn
    /// that asked for it has returned, so a failure has no reply to ride back
    /// on; the room is told separately, and this is what it is told from.
    Failed { request: u64, reason: String },
    /// **Its hello ran, and failed** (#1533, C1): the turn itself, with the
    /// reason -- not a room that hasn't reached it yet, which costs nothing to
    /// try again. [`HELLO_ATTEMPTS`] of these and it is no longer tried.
    ///
    /// An older build skips this line, so after a rollback the hello is tried
    /// again on every pass, as it always was.
    HelloFailed { request: u64, reason: String },
}

/// **How many times a new agent's hello runs and fails before the harness
/// stops trying** (#1533, C1). A provider that is down fails it every time,
/// and each try was a whole turn; three tell a passing failure from one that
/// stays. The agent is made either way, and answers when it's written to.
pub const HELLO_ATTEMPTS: usize = 3;

pub type Entry = crate::proposals::Entry<Kind>;

/// **A new agent's Job** (#804): a title, which becomes its `role`, and
/// details, which become its `persona`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub title: String,
    pub details: String,
}

/// A Tasks card, as the message `msg` on the agent account `account`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CardAt {
    pub account: u32,
    pub msg: u32,
}

/// **What came of a request a card made** (#804), by its id.
#[derive(Clone, Debug, PartialEq)]
pub enum FromCard {
    /// Recorded, and not made yet.
    Making,
    /// Made, as this agent.
    Made(AgentId),
    /// Not made, and why.
    Failed(String),
}

/// One outstanding request: a confirmed proposal the harness has not made yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    /// The `Requested` transition — what `created`/`failed` record against.
    pub seq: u64,
    /// The `Proposed` transition this came from.
    pub proposal: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub purpose: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// Where the new agent starts: `true` is `conv` (a room); `false` is a 1:1
    /// with its person. See [`Kind::Proposed`]'s `room`.
    pub room: bool,
    /// What the new agent is for, in the words the agent proposed. See
    /// [`Kind::Proposed`]'s `persona`.
    pub persona: crate::persona::Persona,
    /// Its Job, when the person wrote one in the Tasks app (#804).
    pub job: Option<Job>,
    /// The Tasks card it was made from, told each step (#804).
    pub card: Option<CardAt>,
    /// The card's id for this request (#804).
    pub request: Option<String>,
    /// The task row the flow began from, closed once it is made (#804).
    pub row: Option<String>,
    /// **An agent or an envoy** (#971 PR 3a).
    pub kind: crate::AgentKind,
}

/// What a question to create an agent asks for. See [`Kind::Proposed`].
#[derive(Clone, Debug, PartialEq)]
pub struct Create {
    pub purpose: String,
    pub room: bool,
    pub persona: crate::persona::Persona,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub job: Option<Job>,
    pub card: Option<CardAt>,
    pub request: Option<String>,
    pub row: Option<String>,
    pub kind: crate::AgentKind,
}

/// A question an agent asked, waiting for its human to answer.
pub type Proposal = crate::proposals::Proposal<Create>;

/// A proposal the harness still owes a person a question about, or is waiting
/// on their answer to.
pub type Waiting = crate::proposals::Waiting<Create>;

impl Line for Kind {
    type What = Create;

    fn proposal(&self, seq: u64) -> Option<Proposal> {
        let Kind::Proposed {
            confirm,
            reason,
            human,
            asked_by,
            conv,
            at,
            purpose,
            room,
            persona,
            provider,
            model,
            job,
            card,
            request,
            row,
            agent_kind,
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
            what: Create {
                purpose: purpose.clone(),
                room: *room,
                persona: persona.clone(),
                provider: provider.clone(),
                model: model.clone(),
                job: job.clone(),
                card: *card,
                request: request.clone(),
                row: row.clone(),
                kind: *agent_kind,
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
            Kind::Requested { proposal, .. } if *proposal != 0 => {
                Some((*proposal, Settled::Allowed))
            }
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

    /// A yes carries the provider and model the question named.
    fn answered(p: &Proposal, yes: bool, at: u64) -> Self {
        if yes {
            Kind::Requested {
                proposal: p.seq,
                provider: p.what.provider.clone(),
                model: p.what.model.clone(),
                human: None,
                asked_by: None,
                conv: None,
                purpose: None,
                room: false,
                persona: None,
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

pub struct Provisioning {
    entries: Proposals<Kind>,
}

impl Provisioning {
    /// The store's shared lines, for what every question store does alike.
    pub fn proposals(&self) -> &crate::proposals::Proposals<Kind> {
        &self.entries
    }

    /// One store for the whole install, beside the task store. Not
    /// per-conversation: an agent is asked for in one room and belongs to a
    /// person, not to that room.
    pub fn open(root: &Path) -> Result<Self> {
        Ok(Self {
            entries: Proposals::at(root.join("provision.jsonl")),
        })
    }

    /// Record a question. **This buys nothing**: no account, no serial.
    #[allow(clippy::too_many_arguments)]
    pub fn propose(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        purpose: &str,
        room: bool,
        persona: crate::persona::Persona,
        turn: &TurnId,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<Proposal> {
        self.propose_as(
            human, asked_by, conv, purpose, room, persona, turn, provider, model, false,
        )
    }

    /// [`Self::propose`], **saying whether its person asked for it** (#840):
    /// `confirm` true is a confirmation, false an approval (LLD §1).
    #[allow(clippy::too_many_arguments)]
    pub fn propose_as(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        purpose: &str,
        room: bool,
        persona: crate::persona::Persona,
        turn: &TurnId,
        provider: Option<&str>,
        model: Option<&str>,
        confirm: bool,
    ) -> Result<Proposal> {
        self.propose_as_with_reason(
            human,
            asked_by,
            conv,
            purpose,
            room,
            persona,
            turn,
            provider,
            model,
            confirm,
            None,
            crate::AgentKind::Agent,
        )
    }

    /// [`Self::propose_as`], **with the agent's own words for why** (#840 PR
    /// 3, LLD §3.4).
    #[allow(clippy::too_many_arguments)]
    pub fn propose_as_with_reason(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        purpose: &str,
        room: bool,
        persona: crate::persona::Persona,
        turn: &TurnId,
        provider: Option<&str>,
        model: Option<&str>,
        confirm: bool,
        reason: Option<&str>,
        kind: crate::AgentKind,
    ) -> Result<Proposal> {
        let at = now();
        self.entries.propose(|seq| Kind::Proposed {
            agent_kind: kind,
            confirm,
            reason: reason.map(str::to_string),
            human: human.clone(),
            asked_by: asked_by.clone(),
            conv: conv.clone(),
            // From the seq, so it is unique without a clock, a pid or a
            // random source, and short enough to say out loud.
            token: format!("{seq:06x}"),
            turn: turn.clone(),
            at,
            purpose: purpose.to_string(),
            room,
            persona,
            provider: provider.map(str::to_string),
            model: model.map(str::to_string),
            job: None,
            card: None,
            request: None,
            row: None,
        })
    }

    /// **A new agent the person asked for in the Tasks app, recorded as
    /// answered yes** (#804): the `Proposed` line with its Job, card and
    /// request, then the person's yes, so `provision_pending` makes it on the
    /// next pass. No question is put: [`waiting_all`](Self::waiting_all)
    /// passes over a proposal with a card, even between the two lines.
    #[allow(clippy::too_many_arguments)]
    pub fn chosen_in_card(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        provider: &str,
        model: Option<&str>,
        job: Job,
        card: CardAt,
        request: &str,
        row: Option<&str>,
        room: bool,
        kind: crate::AgentKind,
    ) -> Result<Pending> {
        let at = now();
        let p = self.entries.propose(|seq| Kind::Proposed {
            agent_kind: kind,
            confirm: false,
            reason: None,
            human: human.clone(),
            asked_by: asked_by.clone(),
            conv: conv.clone(),
            token: format!("{seq:06x}"),
            turn: TurnId::generated("the Tasks app"),
            at,
            purpose: job.title.clone(),
            room,
            persona: crate::persona::Persona::default(),
            provider: Some(provider.to_string()),
            model: model.map(str::to_string),
            job: Some(job),
            card: Some(card),
            request: Some(request.to_string()),
            row: row.map(str::to_string),
        })?;
        // **The yes is the tap**: written here, not through `answer`, which
        // refuses a proposal that was never asked -- as a chat answer to a
        // question nobody saw must be. Nothing asks this one in between:
        // `waiting` passes over a proposal with a card.
        let yes = self.entries.append(|_| Kind::answered(&p, true, now()))?;
        resolve(&self.all()?, yes.seq).ok_or_else(|| {
            anyhow::anyhow!(
                "the request just written (seq {}) cannot be resolved through its proposal",
                yes.seq
            )
        })
    }

    /// **What came of `human`'s card's request `request`**, or `None` when
    /// no proposal of theirs carries it (#804). Another person's request of
    /// the same id is not theirs (deploy, on #814).
    pub fn from_card(&self, human: &HumanId, request: &str) -> Result<Option<FromCard>> {
        let all = self.all()?;
        let Some(proposal) = all.iter().find_map(|e| match &e.kind {
            Kind::Proposed {
                request: Some(r),
                human: h,
                ..
            } if r == request && h == human => Some(e.seq),
            _ => None,
        }) else {
            return Ok(None);
        };
        let requested = all.iter().find_map(|e| match &e.kind {
            Kind::Requested { proposal: p, .. } if *p == proposal => Some(e.seq),
            _ => None,
        });
        let Some(requested) = requested else {
            return Ok(Some(FromCard::Making));
        };
        Ok(Some(
            all.iter()
                .find_map(|e| match &e.kind {
                    Kind::Created { request, agent } if *request == requested => {
                        Some(FromCard::Made(agent.clone()))
                    }
                    Kind::Failed { request, reason } if *request == requested => {
                        Some(FromCard::Failed(reason.clone()))
                    }
                    _ => None,
                })
                .unwrap_or(FromCard::Making),
        ))
    }

    /// Record that the harness posted the question, as message `msg` on the
    /// asking agent's account.
    pub fn asked(&self, proposal: u64, msg: u32) -> Result<()> {
        self.entries.asked(proposal, msg)
    }

    /// **The person's answer**, checked and recorded once:
    /// [`Proposals::answer`]. `Some` is the request to make, on a yes.
    pub fn answer(&self, proposal: u64, human: &HumanId, yes: bool) -> Result<Option<Pending>> {
        let Some((request, _)) = self.entries.answer(proposal, human, yes)? else {
            return Ok(None);
        };
        resolve(&self.all()?, request).map(Some).ok_or_else(|| {
            anyhow::anyhow!(
                "the request just written (seq {request}) cannot be resolved through its proposal"
            )
        })
    }

    /// **Yes with no question put** (#2037): a new agent its person's own
    /// agent asked for, on a turn they typed, is made at once. `proposal` is
    /// the request just recorded.
    pub fn allow_now(&self, proposal: u64, human: &HumanId) -> Result<Pending> {
        let (request, _) = self.entries.allow_now(proposal, human)?;
        resolve(&self.all()?, request).ok_or_else(|| {
            anyhow::anyhow!(
                "the request just written (seq {request}) cannot be resolved through its proposal"
            )
        })
    }

    /// The oldest live proposal by `asked_by`: [`Proposals::waiting`]. A
    /// proposal from the Tasks app is never one: it is answered as it is
    /// recorded (#804).
    pub fn waiting(&self, asked_by: &AgentId) -> Result<Option<Waiting>> {
        Ok(self
            .entries
            .waiting(asked_by)?
            .filter(|w| w.proposal.what.card.is_none()))
    }

    /// Every agent's oldest live proposal, from one read, less those from
    /// the Tasks app.
    pub fn waiting_all(&self) -> Result<Vec<Waiting>> {
        Ok(self
            .entries
            .waiting_all()?
            .into_iter()
            .filter(|w| w.proposal.what.card.is_none())
            .collect())
    }

    pub fn introduced(&self, request: u64) -> Result<Entry> {
        self.entries.append(|_| Kind::Introduced { request })
    }

    pub fn created(&self, request: u64, agent: &AgentId) -> Result<Entry> {
        self.entries.append(|_| Kind::Created {
            request,
            agent: agent.clone(),
        })
    }

    pub fn failed(&self, request: u64, reason: &str) -> Result<Entry> {
        self.entries.append(|_| Kind::Failed {
            request,
            reason: reason.to_string(),
        })
    }

    /// **A hello that ran and failed** (#1533, C1), recorded: how many of
    /// them `request` has had, this one with them.
    pub fn hello_failed(&self, request: u64, reason: &str) -> Result<usize> {
        self.entries.append(|_| Kind::HelloFailed {
            request,
            reason: reason.to_string(),
        })?;
        Ok(self
            .all()?
            .iter()
            .filter(|e| matches!(&e.kind, Kind::HelloFailed { request: r, .. } if *r == request))
            .count())
    }

    pub fn all(&self) -> Result<Vec<Entry>> {
        self.entries.read_all()
    }

    /// Agents that were made but have not said who they are yet.
    ///
    /// **A room that hasn't reached the new agent is tried again on every
    /// pass**: it arrives when its copy of the group does, which is an email
    /// round trip, and trying costs nothing. An agent that never gets there is
    /// still a working agent -- it answers when addressed -- so giving up on
    /// that would be worse than a log line.
    ///
    /// **A hello that ran and failed is not** (#1533, C1): each try is a whole
    /// turn, and a provider that's down failed it every 30 s for good. After
    /// [`HELLO_ATTEMPTS`] of them it is left out.
    pub fn awaiting_introduction(&self) -> Result<Vec<(Pending, AgentId)>> {
        let all = self.all()?;
        let mut tried: std::collections::BTreeMap<u64, usize> = Default::default();
        for e in &all {
            if let Kind::HelloFailed { request, .. } = &e.kind {
                *tried.entry(*request).or_default() += 1;
            }
        }
        let said: std::collections::BTreeSet<u64> = all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Introduced { request } => Some(*request),
                _ => None,
            })
            .chain(
                tried
                    .iter()
                    .filter(|(_, n)| **n >= HELLO_ATTEMPTS)
                    .map(|(r, _)| *r),
            )
            .collect();
        let made: Vec<(u64, AgentId)> = all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Created { request, agent } if !said.contains(request) => {
                    Some((*request, agent.clone()))
                }
                _ => None,
            })
            .collect();
        Ok(made
            .into_iter()
            .filter_map(|(request, agent)| {
                resolve(&all, request).map(|pending| (pending, agent.clone()))
            })
            .collect())
    }

    /// Requests nothing has become of yet, oldest first.
    ///
    /// The harness reads this after a turn and provisions what it finds. A
    /// restart between the ask and the provisioning loses nothing, which is the
    /// reason this is a file and not a channel.
    pub fn pending(&self) -> Result<Vec<Pending>> {
        let all = self.all()?;
        let settled: std::collections::BTreeSet<u64> = all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Created { request, .. } | Kind::Failed { request, .. } => Some(*request),
                Kind::Proposed { .. }
                | Kind::Asked { .. }
                | Kind::Declined { .. }
                | Kind::Requested { .. }
                | Kind::Introduced { .. }
                | Kind::HelloFailed { .. } => None,
            })
            .collect();
        Ok(all
            .iter()
            .filter_map(|e| match &e.kind {
                Kind::Requested { .. } if !settled.contains(&e.seq) => resolve(&all, e.seq),
                _ => None,
            })
            .collect())
    }
}

/// Build the [`Pending`] a `Requested` transition describes, through its
/// proposal. `None` when the proposal is not in the file — a store edited by
/// hand, or a partial write.
fn resolve(all: &[Entry], request_seq: u64) -> Option<Pending> {
    let entry = all.iter().find(|e| e.seq == request_seq)?;
    let Kind::Requested {
        proposal,
        provider,
        model,
        human,
        asked_by,
        conv,
        purpose,
        room,
        persona,
    } = &entry.kind
    else {
        return None;
    };
    // **The pre-proposal shape.** A line written before #97 carries the request
    // inline; the fold reads it rather than skipping the row, so an install
    // upgrading with something outstanding keeps it.
    if *proposal == 0 {
        return Some(Pending {
            seq: request_seq,
            proposal: 0,
            human: human.clone()?,
            asked_by: asked_by.clone()?,
            conv: conv.clone()?,
            purpose: purpose.clone().unwrap_or_default(),
            provider: provider.clone(),
            model: model.clone(),
            room: *room,
            persona: persona.clone().unwrap_or_default(),
            job: None,
            card: None,
            request: None,
            row: None,
            kind: crate::AgentKind::Agent,
        });
    }
    let p = crate::proposals::find(all, *proposal)?;
    Some(Pending {
        seq: request_seq,
        proposal: p.seq,
        human: p.human,
        asked_by: p.asked_by,
        conv: p.conv,
        purpose: p.what.purpose,
        provider: provider.clone(),
        model: model.clone(),
        room: p.what.room,
        persona: p.what.persona,
        job: p.what.job,
        card: p.what.card,
        request: p.what.request,
        row: p.what.row,
        kind: p.what.kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A fired job's turn is not a message's** (#937), and names its job.
    #[test]
    fn a_fired_jobs_turn_is_not_a_message() {
        let t = TurnId::scheduled(&crate::ScheduleId("s23".into()), 1_791_500_000);
        assert!(!t.is_message());
        assert_eq!(t.schedule(), Some(crate::ScheduleId("s23".into())));
        assert_eq!(TurnId::message("x@y").schedule(), None);
        assert_eq!(TurnId::generated("boot").schedule(), None);
    }

    #[test]
    fn a_call_identifies_their_words_only_for_task_hands() {
        let live = TurnId::call();
        let rows = TurnId::call();
        assert_ne!(live, rows);
        assert!(!TurnId::generated("call").is_their_words());
        assert!(!TurnId::message("c:").is_call());
        for turn in [live, rows] {
            assert!(turn.is_call());
            assert!(turn.is_their_words());
            assert!(!turn.is_message_or_ring());
            assert!(turn.schedule().is_none());
        }
    }

    /// **A ring note is its person's word, not a message** (#1023): the
    /// checks that want a typed message refuse it, the ones that want their
    /// own word take it.
    #[test]
    fn a_ring_turn_is_their_word_but_no_message() {
        let t = TurnId::pebble("<e1@x>");
        assert_eq!(t.0, "p:<e1@x>");
        assert!(t.is_pebble());
        assert!(!t.is_message());
        assert!(t.is_message_or_ring());
        assert!(t.schedule().is_none());
        assert!(TurnId::message("<m@x>").is_message_or_ring());
        assert!(!TurnId::message("<m@x>").is_pebble());
        assert!(!TurnId::scheduled(&crate::ScheduleId("j".into()), 5).is_message_or_ring());
        assert!(!TurnId::generated("boot").is_message_or_ring());
    }

    fn root() -> std::path::PathBuf {
        crate::test_support::scratch("vilagoprov")
    }

    /// **A hello that keeps failing is given up on** (#1533, C1): each
    /// failure is counted, and after the third the made agent is no longer
    /// awaiting its hello. Another request's failures don't count toward it.
    #[test]
    fn a_hello_that_fails_three_times_is_no_longer_awaited() {
        let p = Provisioning::open(&root()).unwrap();
        let first = approve(&p, &proposed(&p, "a"));
        let second = approve(&p, &proposed(&p, "b"));
        p.created(first.seq, &AgentId("j2".into())).unwrap();
        p.created(second.seq, &AgentId("j3".into())).unwrap();
        let waiting = |p: &Provisioning| -> Vec<u64> {
            p.awaiting_introduction()
                .unwrap()
                .into_iter()
                .map(|(r, _)| r.seq)
                .collect()
        };
        for n in 1..HELLO_ATTEMPTS {
            assert_eq!(
                p.hello_failed(first.seq, "the provider is down").unwrap(),
                n
            );
            assert_eq!(waiting(&p), vec![first.seq, second.seq], "after {n}");
        }
        assert_eq!(
            p.hello_failed(first.seq, "the provider is down").unwrap(),
            HELLO_ATTEMPTS
        );
        assert_eq!(waiting(&p), vec![second.seq], "given up on");
        assert_eq!(p.hello_failed(second.seq, "once").unwrap(), 1);
        assert_eq!(waiting(&p), vec![second.seq]);
    }

    fn proposed(p: &Provisioning, purpose: &str) -> Proposal {
        p.propose(
            &HumanId("yuki".into()),
            &AgentId("j1".into()),
            &ConvId("crew".into()),
            purpose,
            false,
            crate::persona::Persona::default(),
            &TurnId::message("first@x"),
            None,
            None,
        )
        .unwrap()
    }

    /// The ordinary path: the harness asks, and the person replies `1`.
    fn approve(p: &Provisioning, a: &Proposal) -> Pending {
        p.asked(a.seq, 1).unwrap();
        p.answer(a.seq, &HumanId("yuki".into()), true)
            .unwrap()
            .expect("a yes is a request")
    }

    fn from_a_card(p: &Provisioning, request: &str) -> Pending {
        p.chosen_in_card(
            &HumanId("yuki".into()),
            &AgentId("j1".into()),
            &ConvId("yuki-j1".into()),
            "router",
            Some("z-ai/glm"),
            Job {
                title: "Delta Chat developer".into(),
                details: "Rust.".into(),
            },
            CardAt {
                account: 3,
                msg: 41,
            },
            request,
            Some("t5"),
            false,
            crate::AgentKind::Agent,
        )
        .unwrap()
    }

    /// **An envoy's proposal makes an envoy's request** (#971 PR 3a), from an
    /// agent's ask and from a card; an ask written before kinds is an agent's.
    #[test]
    fn an_envoys_proposal_makes_an_envoys_request() {
        let p = Provisioning::open(&root()).unwrap();
        let plain = approve(&p, &proposed(&p, "a helper"));
        assert_eq!(plain.kind, crate::AgentKind::Agent);
        let asked = p
            .propose_as_with_reason(
                &HumanId("yuki".into()),
                &AgentId("j2".into()),
                &ConvId("crew".into()),
                "a door",
                false,
                crate::persona::Persona::default(),
                &TurnId::message("second@x"),
                None,
                None,
                false,
                None,
                crate::AgentKind::Envoy,
            )
            .unwrap();
        assert_eq!(approve(&p, &asked).kind, crate::AgentKind::Envoy);
        let carded = p
            .chosen_in_card(
                &HumanId("yuki".into()),
                &AgentId("j3".into()),
                &ConvId("yuki-j3".into()),
                "router",
                None,
                Job {
                    title: "Door".into(),
                    details: "Greets visitors.".into(),
                },
                CardAt { account: 3, msg: 7 },
                "9f8e7d6c5b4a3210",
                None,
                false,
                crate::AgentKind::Envoy,
            )
            .unwrap();
        assert_eq!(carded.kind, crate::AgentKind::Envoy);
    }

    /// **A new agent from the Tasks app is a request at once** (#804): the
    /// person's yes is the tap, so it is made without a question, and is
    /// never one an agent waits on to ask.
    #[test]
    fn a_card_request_is_made_without_a_question() {
        let p = Provisioning::open(&root()).unwrap();
        let made = from_a_card(&p, "ab12");
        let pend = p.pending().unwrap();
        assert_eq!(pend, std::slice::from_ref(&made));
        assert_eq!(made.purpose, "Delta Chat developer");
        assert_eq!(
            (made.provider.as_deref(), made.model.as_deref()),
            (Some("router"), Some("z-ai/glm"))
        );
        assert_eq!(made.job.as_ref().map(|j| j.details.as_str()), Some("Rust."));
        assert_eq!(
            made.card,
            Some(CardAt {
                account: 3,
                msg: 41
            })
        );
        assert_eq!(
            (made.request.as_deref(), made.row.as_deref()),
            (Some("ab12"), Some("t5"))
        );
        assert!(!made.room);
        assert!(
            p.waiting(&AgentId("j1".into())).unwrap().is_none(),
            "nothing to ask"
        );
        assert!(p.waiting_all().unwrap().is_empty(), "nothing to ask");
        // An agent's own proposal is still asked, beside it.
        let a = proposed(&p, "watch the deploys");
        assert_eq!(
            p.waiting(&AgentId("j1".into()))
                .unwrap()
                .unwrap()
                .proposal
                .seq,
            a.seq
        );
    }

    /// **A card's proposal is never asked, even before its yes is written**
    /// (#804): `chosen_in_card` writes the proposal, then the yes, and a
    /// harness stopped between the two leaves the proposal alone. A question
    /// for it would be one nobody asked for.
    #[test]
    fn a_card_proposal_without_its_yes_is_not_asked() {
        let p = Provisioning::open(&root()).unwrap();
        p.entries
            .propose(|seq| Kind::Proposed {
                confirm: false,
                reason: None,
                human: HumanId("yuki".into()),
                asked_by: AgentId("j1".into()),
                conv: ConvId("yuki-j1".into()),
                token: format!("{seq:06x}"),
                turn: TurnId::generated("the Tasks app"),
                at: now(),
                purpose: "Tutor".into(),
                room: false,
                persona: crate::persona::Persona::default(),
                provider: Some("router".into()),
                model: None,
                job: Some(Job {
                    title: "Tutor".into(),
                    details: String::new(),
                }),
                card: Some(CardAt {
                    account: 3,
                    msg: 41,
                }),
                request: Some("ab12".into()),
                row: None,
                agent_kind: crate::AgentKind::Agent,
            })
            .unwrap();
        assert!(p.waiting(&AgentId("j1".into())).unwrap().is_none());
        assert!(p.waiting_all().unwrap().is_empty());
        assert_eq!(
            p.from_card(&HumanId("yuki".into()), "ab12").unwrap(),
            Some(FromCard::Making)
        );
    }

    /// **What came of a card's request, by its id** (#804): being made, made,
    /// or failed and why; nothing for an id no proposal carries.
    #[test]
    fn a_card_request_is_found_by_its_id() {
        let p = Provisioning::open(&root()).unwrap();
        let yuki = HumanId("yuki".into());
        assert_eq!(p.from_card(&yuki, "ab12").unwrap(), None);
        let one = from_a_card(&p, "ab12");
        let two = from_a_card(&p, "cd34");
        assert_eq!(p.from_card(&yuki, "ab12").unwrap(), Some(FromCard::Making));
        p.created(one.seq, &AgentId("j3".into())).unwrap();
        p.failed(two.seq, "the relay refused").unwrap();
        assert_eq!(
            p.from_card(&yuki, "ab12").unwrap(),
            Some(FromCard::Made(AgentId("j3".into())))
        );
        assert_eq!(
            p.from_card(&yuki, "cd34").unwrap(),
            Some(FromCard::Failed("the relay refused".into()))
        );
        assert_eq!(p.from_card(&yuki, "ef56").unwrap(), None);
        assert_eq!(
            p.from_card(&HumanId("sam".into()), "ab12").unwrap(),
            None,
            "Yuki's request is not Sam's"
        );
    }

    /// **A proposal is not a request.** Recording a question must not put the
    /// harness on the hook to provision anything.
    #[test]
    fn a_proposal_buys_nothing_until_it_is_confirmed() {
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "watch the deploys");
        assert!(
            p.pending().unwrap().is_empty(),
            "a question is not a request"
        );
        let pend = approve(&p, &a);
        assert_eq!(p.pending().unwrap().len(), 1);
        assert_eq!(pend.purpose, "watch the deploys");
        assert_eq!(pend.proposal, a.seq);
    }

    /// **One answer per question**, either way.
    #[test]
    fn an_answered_or_unknown_request_is_refused() {
        let p = Provisioning::open(&root()).unwrap();
        let e = p.answer(999, &HumanId("yuki".into()), true).unwrap_err();
        assert!(format!("{e:#}").contains("no such request"), "{e:#}");
        let a = proposed(&p, "");
        approve(&p, &a);
        let e = p.answer(a.seq, &HumanId("yuki".into()), true).unwrap_err();
        assert!(format!("{e:#}").contains("already been answered"), "{e:#}");
        let e = p.answer(a.seq, &HumanId("yuki".into()), false).unwrap_err();
        assert!(format!("{e:#}").contains("already been answered"), "{e:#}");
    }

    /// **A no settles it**: nothing to make, nothing outstanding, and it
    /// cannot be turned into a yes afterwards.
    #[test]
    fn a_no_settles_it_without_a_request() {
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "");
        p.asked(a.seq, 1).unwrap();
        assert!(p
            .answer(a.seq, &HumanId("yuki".into()), false)
            .unwrap()
            .is_none());
        assert!(p.pending().unwrap().is_empty());
        assert!(p.waiting(&AgentId("j1".into())).unwrap().is_none());
        assert!(p.answer(a.seq, &HumanId("yuki".into()), true).is_err());
    }

    /// **What the person approved is what gets made.** The provider is chosen
    /// when the agent asks, so the harness's question can name it; the request
    /// carries that choice, not one supplied later.
    #[test]
    fn the_provider_named_when_asking_is_the_one_requested() {
        let p = Provisioning::open(&root()).unwrap();
        let a = p
            .propose(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &ConvId("crew".into()),
                "",
                false,
                crate::persona::Persona::default(),
                &TurnId::message("first@x"),
                Some("openrouter"),
                Some("glm-5.3"),
            )
            .unwrap();
        let pend = approve(&p, &a);
        assert_eq!(pend.provider.as_deref(), Some("openrouter"));
        assert_eq!(pend.model.as_deref(), Some("glm-5.3"));
    }

    #[test]
    fn a_failure_settles_a_request_and_keeps_the_reason() {
        // Provisioning runs after the turn has returned, so a failure has no
        // reply to ride back on. Retrying it forever would be worse than
        // telling the room once.
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "");
        let req = approve(&p, &a);
        p.failed(req.seq, "chatmail server refused the account")
            .unwrap();
        assert!(p.pending().unwrap().is_empty());
        let why = p
            .all()
            .unwrap()
            .into_iter()
            .find_map(|e| match e.kind {
                Kind::Failed { reason, .. } => Some(reason),
                _ => None,
            })
            .unwrap();
        assert!(why.contains("refused"));
    }

    #[test]
    fn two_requests_are_both_pending_in_the_order_they_were_asked() {
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "first");
        let b = proposed(&p, "second");
        let ra = approve(&p, &a);
        let rb = approve(&p, &b);
        let pend = p.pending().unwrap();
        assert_eq!(pend.len(), 2);
        assert_eq!(pend[0].seq, ra.seq);
        assert_eq!(pend[1].seq, rb.seq);
        assert_eq!(pend[0].purpose, "first");
    }

    #[test]
    fn settling_one_leaves_the_other_outstanding() {
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "first");
        let b = proposed(&p, "second");
        let ra = approve(&p, &a);
        let rb = approve(&p, &b);
        p.created(ra.seq, &AgentId("j2".into())).unwrap();
        let pend = p.pending().unwrap();
        assert_eq!(pend.len(), 1);
        assert_eq!(pend[0].seq, rb.seq, "the one left is the one not made");
    }

    #[test]
    fn what_was_made_is_still_readable_after_it_is_settled() {
        // "Why is there no j4" has to be answerable. A store that deleted
        // finished rows could not say.
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "");
        let req = approve(&p, &a);
        p.created(req.seq, &AgentId("j3".into())).unwrap();
        let made: Vec<_> = p
            .all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                Kind::Created { agent, request } => Some((request, agent)),
                _ => None,
            })
            .collect();
        assert_eq!(made, vec![(req.seq, AgentId("j3".into()))]);
    }

    #[test]
    fn who_asked_and_where_are_recorded_so_the_new_agent_knows_where_to_appear() {
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "");
        let one = approve(&p, &a);
        assert_eq!(one.asked_by, AgentId("j1".into()));
        assert_eq!(one.conv, ConvId("crew".into()));
        assert_eq!(one.human, HumanId("yuki".into()));
    }

    /// **A request says where the new agent starts.** Default false — a 1:1
    /// with its person (owner, 2026-09-19) — and true only when the human asked
    /// for the new agent to be in the room with the others.
    #[test]
    fn a_request_carries_whether_it_asked_for_the_room() {
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "");
        assert!(!approve(&p, &a).room, "a 1:1 is the default");
        let b = p
            .propose(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &ConvId("crew".into()),
                "",
                true,
                crate::persona::Persona::default(),
                &TurnId::message("third@x"),
                None,
                None,
            )
            .unwrap();
        assert!(approve(&p, &b).room, "and a room is recorded");
    }

    #[test]
    fn an_agent_that_was_made_still_has_to_say_who_it_is() {
        // The live failure this split exists for: the agent is created, but its
        // copy of the room is an email round trip away, so introducing is a
        // separate step that gets retried.
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "watch the deploys");
        let req = approve(&p, &a);
        p.created(req.seq, &AgentId("j1".into())).unwrap();

        assert!(p.pending().unwrap().is_empty(), "it was made");
        let waiting = p.awaiting_introduction().unwrap();
        assert_eq!(waiting.len(), 1, "but it has not spoken");
        assert_eq!(waiting[0].1, AgentId("j1".into()));
        assert_eq!(
            waiting[0].0.purpose, "watch the deploys",
            "the introduction needs the original proposal, not just the name"
        );

        p.introduced(req.seq).unwrap();
        assert!(p.awaiting_introduction().unwrap().is_empty());
    }

    #[test]
    fn introducing_does_not_settle_a_request_that_was_never_made() {
        // Introduced must not be mistaken for an outcome of the CREATION, or a
        // failed provisioning would look finished.
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "");
        let req = approve(&p, &a);
        p.introduced(req.seq).unwrap();
        assert_eq!(p.pending().unwrap().len(), 1, "still waiting to be made");
    }

    #[test]
    fn a_request_that_failed_is_never_waiting_to_introduce_itself() {
        let p = Provisioning::open(&root()).unwrap();
        let a = proposed(&p, "");
        let req = approve(&p, &a);
        p.failed(req.seq, "chatmail refused").unwrap();
        assert!(p.pending().unwrap().is_empty());
        assert!(p.awaiting_introduction().unwrap().is_empty());
    }

    /// **An install upgrading keeps an outstanding pre-proposal request.**
    /// `jsonl::read_file` skips a line it cannot parse, so a required
    /// `proposal` field would drop the row silently: the agent would never say
    /// hello and nothing would say why. The old shape carried everything
    /// inline, and the fold reads it.
    #[test]
    fn a_pre_proposal_request_is_still_read() {
        let root = root();
        let p = Provisioning::open(&root).unwrap();
        std::fs::write(
            root.join("provision.jsonl"),
            "{\"seq\":1,\"kind\":\"requested\",\"human\":\"yuki\",\"asked_by\":\"j1\",\
             \"conv\":\"crew\",\"purpose\":\"watch the deploys\",\"provider\":null,\
             \"model\":null}\n",
        )
        .unwrap();
        let pend = p.pending().unwrap();
        assert_eq!(pend.len(), 1, "the old row must not vanish");
        assert_eq!(pend[0].human, HumanId("yuki".into()));
        assert_eq!(pend[0].purpose, "watch the deploys");
        assert_eq!(pend[0].proposal, 0, "there is no proposal to point at");

        p.created(1, &AgentId("j2".into())).unwrap();
        let waiting = p.awaiting_introduction().unwrap();
        assert_eq!(waiting.len(), 1, "and it still gets its hello");
        assert_eq!(waiting[0].1, AgentId("j2".into()));
    }
}
