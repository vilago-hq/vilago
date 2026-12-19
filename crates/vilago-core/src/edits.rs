//! Changes an agent asked to make to its own definition, and what became of
//! them.
//!
//! **Step 3 of `docs/designs/2026-09-24-editing-an-agent.md`.** An agent may
//! change its own persona, role and effort, and only when the person it works
//! for says yes. It cannot say yes itself: like an install or a new agent
//! (#281), the harness puts it to its person in their Tasks app (#840), and
//! only that person's Allow, from their own seat card, is taken as consent.
//! The agent asks; the person answers the harness.
//!
//! **Only the agent's own definition** (owner, 2026-09-24). A proposal names
//! no target: it is always `asked_by`'s. To change j2, talk to j2.
//!
//! **Settled, not deleted**, like the other two stores: a change that was
//! refused, declined or failed says why.

use crate::ids::{AgentId, ConvId, HumanId};
use crate::now;
use crate::proposals::{settled, Line, Proposals};
use crate::provision::TurnId;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The longest persona an edit may write, in runes.
///
/// The longest on the live install is 9,638 (MEASURED 2026-09-24, j1's,
/// written by hand). A persona is read on every turn and shown whole in the
/// question the person answers, so this bounds both.
pub const MAX_PERSONA_CHARS: usize = 16_000;

/// **A character a chat client may draw as a line break, other than `\n`.**
///
/// `str::lines` splits on `\n` only, so a persona quoted line by line with it
/// kept any of these INSIDE one quoted line. A client that draws one as a
/// break would then show whatever follows it on a line of its own, without
/// the `> ` -- a "1 - ..." the harness did not write (the merge agent's hold
/// on #288, MEASURED with rustc: a lone CR, U+2028, U+2029, NEL, VT or FF each
/// gave one quoted line). Delta Chat's rendering of them was not measured;
/// refusing them does not depend on it.
pub fn breaks_a_line(c: char) -> bool {
    matches!(
        c,
        '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// **Why `text` cannot be a persona**, or `Ok`. `what` names it in the
/// answer: "that persona" to the agent that asked, "the job details" to a
/// person on the Tasks card, which writes the same field.
///
/// Line breaks are `\n` and nothing else, and no control character but a tab:
/// a persona is quoted line by line in the question its person answers, and a
/// break the quoting does not see is a line that escapes the quote. At most
/// [`MAX_PERSONA_CHARS`].
pub fn check_persona(text: &str, what: &str) -> std::result::Result<(), String> {
    if let Some(bad) = text
        .chars()
        .find(|&ch| breaks_a_line(ch) || (ch.is_control() && ch != '\n' && ch != '\t'))
    {
        return Err(format!(
            "{what} contains U+{:04X}, which is not allowed: start new lines with an \
             ordinary newline, and leave out other control characters.",
            bad as u32
        ));
    }
    let n = text.chars().count();
    if n > MAX_PERSONA_CHARS {
        return Err(format!(
            "{what} is {n} characters, and the most is {MAX_PERSONA_CHARS}. It is read on \
             every turn; say it in fewer words."
        ));
    }
    Ok(())
}

/// **The longest an envoy's Job details may be**, in runes (#971
/// transparency, Yuki 2026-10-20: "about a page"). Its Job is shown in every
/// group it's in, when it joins and whenever it changes, so it is kept to
/// what a group reads.
pub const MAX_ENVOY_JOB_CHARS: usize = 3_000;

/// **Why `text` cannot be an envoy's Job details**, or `Ok`: at most
/// [`MAX_ENVOY_JOB_CHARS`]. `what` names it as in [`check_persona`], which
/// it is checked with as well.
pub fn check_envoy_job(text: &str, what: &str) -> std::result::Result<(), String> {
    let n = text.chars().count();
    if n > MAX_ENVOY_JOB_CHARS {
        return Err(format!(
            "{what} is {n} characters, and an envoy's Job is at most {MAX_ENVOY_JOB_CHARS}: \
             it is shown in every group it's in. Keep to one short rule a line."
        ));
    }
    Ok(())
}

/// **Why `text` cannot be a role**, or `Ok`. `what` names it in the answer, as
/// in [`check_persona`]. One line, with no control character, of at most
/// [`crate::definition::ROLE_CHARS`]: it is the line another agent reads
/// before handing work over.
pub fn check_role(text: &str, what: &str) -> std::result::Result<(), String> {
    if text.chars().any(|ch| ch.is_control() || breaks_a_line(ch)) {
        return Err(format!("{what} is one line, saying what the agent is for."));
    }
    let max = crate::definition::ROLE_CHARS;
    if text.chars().count() > max {
        return Err(format!(
            "{what} is at most {max} characters; it is the one line a colleague reads."
        ));
    }
    Ok(())
}

/// The longest name an agent may be given, in runes. A name is shown after
/// the serial on every line the agent says.
pub const MAX_NAME_CHARS: usize = 40;

/// **Why `name` cannot be an agent's name**, or `Ok`.
///
/// One line, nothing a client may draw as a break, and no `@` -- addressing
/// is `@<serial>` (`addressed()` in the harness), so a name with an `@` in it
/// would look like one. Nor the ` · ` the harness used to put before the
/// owner's name (#124, until #966), which would make "A · Sam's - j3" read as
/// Sam's agent on a device that still shows an older name.
pub fn check_name(name: &str) -> std::result::Result<(), String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("a name cannot be empty.".into());
    }
    if n.chars().count() > MAX_NAME_CHARS {
        return Err(format!("a name is at most {MAX_NAME_CHARS} characters."));
    }
    if n.chars().any(|c| c.is_control() || breaks_a_line(c)) {
        return Err("a name is one line of ordinary text.".into());
    }
    if n.contains('@') {
        return Err(
            "a name cannot contain `@`: people address an agent as @ and its serial.".into(),
        );
    }
    if n.contains('·') {
        return Err(
            "a name cannot contain `·`, which the harness uses before the owner's name.".into(),
        );
    }
    Ok(())
}

/// **[`check_name`], and not a person's name either** (step 7 of the editing
/// design; the merge agent's note on #313).
///
/// `Yuki - j3` reads as Yuki on every line the agent says, and the harness's
/// own `named_a_person` treats a message starting with a person's display
/// name as addressed to that person. So a name that is -- ignoring case -- a
/// registered person's display name, or the first word of one, is refused,
/// naming whose it is.
pub fn check_name_among(
    name: &str,
    people: &crate::humans::Registry,
) -> std::result::Result<(), String> {
    check_name(name)?;
    let n = name.trim().to_lowercase();
    for h in &people.humans {
        let display = h.display.trim().to_lowercase();
        let first = display.split_whitespace().next().unwrap_or("");
        if n == display || n == first {
            return Err(format!(
                "{:?} is {}'s name here; an agent called that would read as them.",
                name.trim(),
                h.display.trim()
            ));
        }
    }
    Ok(())
}

/// **The name to give `serial`, from what was typed**, or why not (#1299).
///
/// The serial is shown with every name, so whatever of it was typed is taken
/// out (`Bob - j3`, `j3 - Bob` and `Bob (j3)` are `Bob`), and what is shown
/// to the person is what gets written. Typed alone, it is the number word
/// again: `j3` gives `Tri`. **Another agent's serial is refused**: `Bob -
/// j2` on j3 reads as j2 on every line j3 says. Then [`check_name_among`].
pub fn given_name(
    serial: &str,
    typed: &str,
    people: &crate::humans::Registry,
) -> std::result::Result<String, String> {
    let mut name = crate::naming::without_serial(serial, typed);
    if name.is_empty() {
        name = crate::naming::word_for(serial).unwrap_or_default();
    }
    // Another agent's serial as a whole word: the same test that takes this
    // one's out, so `j20` and `Mj2` are no more j2's here than there. A
    // chosen one only as the whole name: `helper` is a word too, and `Code
    // helper` is a name (deploy's review of #1299, N2).
    if let Some(other) = people
        .instances
        .iter()
        .map(|i| i.agent.0.as_str())
        .filter(|a| !a.eq_ignore_ascii_case(serial))
        .find(|a| match crate::naming::number(a) {
            Some(_) => crate::naming::without_serial(a, &name) != name,
            None => name.eq_ignore_ascii_case(a),
        })
    {
        return Err(format!(
            "{other} is another agent's serial, so a name with it in reads as {other}."
        ));
    }
    check_name_among(&name, people)?;
    Ok(name)
}

/// What the agent asked to change. `None` leaves a field as it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Changes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A provider the install defines, by its `config.toml` name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// A model on that provider -- or, with no provider named, on the one the
    /// agent runs on now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The name shown with the serial. See [`given_name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// **Take `effort` out of `definition.toml`**, so the model runs at its own
    /// default (#499): what the Agent Config card's "the model's default"
    /// asks for. A flag rather than an empty `effort`, which would be a
    /// meaning nobody could see. Never set with `effort`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_effort: bool,
    /// **Whether it may ring its person on its own** (#935 1b): `definition.toml`'s
    /// `may_call`, turned on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub may_call: Option<bool>,
    /// **The whole new soul** (#661), which replaces what is there. See
    /// [`crate::soul`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soul: Option<String>,
    /// **The soul the change was asked from**: what the asking turn's prompt
    /// was built from, or what the card showed. The harness sets it, never
    /// the agent. A soul that is no longer this when the change is written
    /// was changed in between, and the older change is refused rather than
    /// undoing the newer one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soul_was: Option<crate::soul::Soul>,
    /// **Delete `soul.md`**, so the agent gets the default again: the Agent
    /// Config card's "Back to the default" (#662). Never set with `soul`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_soul: bool,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.persona.is_none()
            && self.role.is_none()
            && self.effort.is_none()
            && !self.clear_effort
            && self.may_call.is_none()
            && !self.switches_provider()
            && self.name.is_none()
            && self.soul.is_none()
            && !self.clear_soul
    }

    /// **Whether this changes the soul and nothing else** -- the only change
    /// an agent's person can let it make without a question (#661).
    pub fn only_the_soul(&self) -> bool {
        (self.soul.is_some() || self.clear_soul)
            && Changes {
                soul: None,
                soul_was: None,
                clear_soul: false,
                ..self.clone()
            }
            .is_empty()
    }

    /// **Whether this changes the Job and nothing else** (#802): the role, the
    /// persona, or both, as the Tasks app's Job page saves them.
    pub fn is_job(&self) -> bool {
        (self.role.is_some() || self.persona.is_some())
            && Changes {
                role: None,
                persona: None,
                ..self.clone()
            }
            .is_empty()
    }

    /// Whether carrying this out changes `State` -- what the agent runs on, or
    /// its name in the registry -- which only the harness loop holds.
    pub fn needs_state(&self) -> bool {
        self.switches_provider() || self.name.is_some()
    }

    /// Whether this changes what the agent runs on. That is `state.json`, not
    /// `definition.toml`, and only the harness loop can write it.
    pub fn switches_provider(&self) -> bool {
        self.provider.is_some() || self.model.is_some()
    }

    /// The fields this changes, by their `definition.toml` names, in a fixed
    /// order.
    pub fn fields(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.persona.is_some() {
            out.push("persona");
        }
        if self.role.is_some() {
            out.push("role");
        }
        if self.effort.is_some() || self.clear_effort {
            out.push("effort");
        }
        if self.may_call.is_some() {
            out.push("may_call");
        }
        if self.provider.is_some() {
            out.push("provider");
        }
        if self.model.is_some() {
            out.push("model");
        }
        if self.name.is_some() {
            out.push("name");
        }
        if self.soul.is_some() || self.clear_soul {
            out.push("soul");
        }
        out
    }
}

/// What happened, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// **An agent asked, and nothing has been decided.** Nothing is written.
    Proposed {
        human: HumanId,
        asked_by: AgentId,
        conv: ConvId,
        /// The turn that asked. Recorded, not checked: see
        /// [`crate::proposals::answerable`].
        turn: TurnId,
        at: u64,
        /// Boxed: six optional fields make this variant much the largest, and
        /// the log holds many more of the small ones. Serialised as the
        /// fields themselves, so rows written before are read unchanged.
        changes: Box<Changes>,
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
    },
    /// The harness put the question to the person, as message `msg`.
    /// Repeated when it is posted again; the latest counts.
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
    /// **The harness would not ask**, and this is why -- an effort the model
    /// does not have. The person is never asked a question whose yes could
    /// not be carried out.
    Refused {
        proposal: u64,
        reason: String,
        at: u64,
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
    /// The person said yes and the harness is to write it.
    ///
    /// **Or no question at all** (#2037; #661 before it): `by_setting` is a
    /// change its person's own agent asked for and the harness allowed as it
    /// was recorded. They are told afterwards what changed. (The name is the
    /// standing setting's, which came out; lines it wrote read the same.)
    Requested {
        proposal: u64,
        at: u64,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        by_setting: bool,
    },
    /// **The person chose this in the Agent Config card** (#499), and it is to
    /// be written: a request with no question, because the card is where it
    /// was put to them and pressing Apply was their yes. Its own sequence
    /// number is the request that `Applied` or `Failed` settles.
    ///
    /// **One line, not a proposal followed by its asking and its answer.** A
    /// proposal left unasked for even a moment is one `ask_questions` would
    /// put to the person, and one a typed `1` would answer; three lines could
    /// be torn apart by a crash between writes, and one cannot (a torn line is
    /// dropped whole). It is not a proposal, so nothing waits on it.
    ChosenInCard {
        human: HumanId,
        agent: AgentId,
        conv: ConvId,
        at: u64,
        changes: Box<Changes>,
        /// The card it was chosen in: message `msg` on `account`.
        account: u32,
        msg: u32,
    },
    /// It is in `definition.toml`.
    Applied { request: u64, at: u64 },
    /// It is not, and this is why.
    Failed {
        request: u64,
        reason: String,
        at: u64,
    },
}

pub type Entry = crate::proposals::Entry<Kind>;

/// A proposal, as the harness needs it to ask the question: the changes.
pub type Proposal = crate::proposals::Proposal<Changes>;

/// A proposal waiting on its person.
pub type Waiting = crate::proposals::Waiting<Changes>;

impl Line for Kind {
    type What = Changes;

    fn proposal(&self, seq: u64) -> Option<Proposal> {
        let Kind::Proposed {
            confirm,
            reason,
            human,
            asked_by,
            conv,
            at,
            changes,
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
            what: changes.as_ref().clone(),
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

    /// Answered either way, or refused without asking.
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
        let proposal = p.seq;
        if yes {
            Kind::Requested {
                proposal,
                at,
                by_setting: false,
            }
        } else {
            Kind::Declined {
                proposal,
                at,
                reason: None,
            }
        }
    }
}

/// One approved change the harness has not written yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub request: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub changes: Changes,
    /// The Agent Config card it was chosen in, as `(account, msg)`, or `None`
    /// for a change an agent asked for and the person answered in the chat.
    pub card: Option<(u32, u32)>,
    /// **Written without a question** ([`Kind::Requested`]'s `by_setting`,
    /// #2037).
    pub by_setting: bool,
}

pub struct Edits {
    entries: Proposals<Kind>,
}

impl Edits {
    /// The store's shared lines, for what every question store does alike.
    pub fn proposals(&self) -> &crate::proposals::Proposals<Kind> {
        &self.entries
    }

    /// One store for the whole install, beside the others.
    pub fn open(root: &Path) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        Ok(Self {
            entries: Proposals::at(root.join("edits.jsonl")),
        })
    }

    /// Record the question. Nothing is written and nothing is decided.
    pub fn propose(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        changes: Changes,
    ) -> Result<Proposal> {
        self.propose_as(human, asked_by, conv, turn, changes, false)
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
        changes: Changes,
        confirm: bool,
    ) -> Result<Proposal> {
        self.propose_as_with_reason(human, asked_by, conv, turn, changes, confirm, None)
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
        changes: Changes,
        confirm: bool,
        reason: Option<&str>,
    ) -> Result<Proposal> {
        if changes.is_empty() {
            anyhow::bail!("nothing to change");
        }
        self.entries.propose(|_| Kind::Proposed {
            confirm,
            reason: reason.map(str::to_string),
            human: human.clone(),
            asked_by: asked_by.clone(),
            conv: conv.clone(),
            turn: turn.clone(),
            at: now(),
            changes: Box::new(changes),
        })
    }

    /// Record that the harness posted the question, as message `msg`.
    pub fn asked(&self, proposal: u64, msg: u32) -> Result<()> {
        self.entries.asked(proposal, msg)
    }

    /// Settle a proposal without asking, and say why.
    pub fn refused(&self, proposal: u64, reason: &str) -> Result<()> {
        self.entries.update(|all, _| {
            if settled(all).contains(&proposal) {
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

    /// **Where and in what turn proposal `seq` was asked**, or `None` when
    /// there is no such proposal.
    pub fn asked_in(&self, seq: u64) -> Result<Option<(TurnId, ConvId)>> {
        Ok(self.entries.read_all()?.iter().find_map(|e| match &e.kind {
            Kind::Proposed { turn, conv, .. } if e.seq == seq => Some((turn.clone(), conv.clone())),
            _ => None,
        }))
    }

    /// **Yes with no question put** (#2037): a change its person's own agent
    /// asked for is written at once, as the request it is, and they are told
    /// afterwards what changed. `Some` is the change to write; `None` when it
    /// was settled already. Checked inside the store's lock: only its
    /// person's.
    pub fn allow_now(&self, proposal: u64, human: &HumanId) -> Result<Option<Pending>> {
        let (mut found, mut already) = (None, false);
        let r = self.entries.update(|all, _| {
            if settled(all).contains(&proposal) {
                already = true;
                anyhow::bail!("already settled");
            }
            let p = crate::proposals::find(all, proposal)
                .ok_or_else(|| anyhow::anyhow!("no proposal {proposal}"))?;
            crate::proposals::answerable(&p.human, human)?;
            found = Some(p);
            Ok(Kind::Requested {
                proposal,
                at: now(),
                by_setting: true,
            })
        });
        match (r, found) {
            (Ok(e), Some(p)) => Ok(Some(Pending {
                by_setting: true,
                ..pending_from(e.seq, &p)
            })),
            (Err(_), _) if already => Ok(None),
            (Err(e), _) => Err(e),
            (Ok(_), None) => unreachable!("a line is written only after the proposal is found"),
        }
    }

    /// **The person's answer**, checked and recorded once:
    /// [`Proposals::answer`]. `Some` is the change to write, on a yes.
    pub fn answer(&self, proposal: u64, human: &HumanId, yes: bool) -> Result<Option<Pending>> {
        Ok(self
            .entries
            .answer(proposal, human, yes)?
            .map(|(request, p)| pending_from(request, &p)))
    }

    /// The oldest live proposal by `asked_by`: [`Proposals::waiting`].
    pub fn waiting(&self, asked_by: &AgentId) -> Result<Option<Waiting>> {
        self.entries.waiting(asked_by)
    }

    /// Every agent's oldest live proposal, from one read.
    pub fn waiting_all(&self) -> Result<Vec<Waiting>> {
        self.entries.waiting_all()
    }

    /// Approved changes the harness has not written, oldest first.
    pub fn pending(&self) -> Result<Vec<Pending>> {
        let all = self.entries.read_all()?;
        let done = finished(&all);
        Ok(all
            .iter()
            .filter(|e| !done.contains(&e.seq))
            .filter_map(|e| match &e.kind {
                Kind::Requested {
                    proposal,
                    by_setting,
                    ..
                } => crate::proposals::find(&all, *proposal).map(|p| Pending {
                    by_setting: *by_setting,
                    ..pending_from(e.seq, &p)
                }),
                Kind::ChosenInCard {
                    human,
                    agent,
                    conv,
                    changes,
                    account,
                    msg,
                    ..
                } => Some(Pending {
                    request: e.seq,
                    human: human.clone(),
                    asked_by: agent.clone(),
                    conv: conv.clone(),
                    changes: changes.as_ref().clone(),
                    card: Some((*account, *msg)),
                    by_setting: false,
                }),
                _ => None,
            })
            .collect())
    }

    /// **Record a change the person chose in the Agent Config card** (#499),
    /// to be written as an approved request: see [`Kind::ChosenInCard`].
    /// Returns the request's number.
    pub fn chosen_in_card(
        &self,
        human: &HumanId,
        agent: &AgentId,
        conv: &ConvId,
        changes: Changes,
        card: (u32, u32),
    ) -> Result<u64> {
        if changes.is_empty() {
            anyhow::bail!("nothing to change");
        }
        let at = now();
        Ok(self
            .entries
            .append(|_| Kind::ChosenInCard {
                human: human.clone(),
                agent: agent.clone(),
                conv: conv.clone(),
                at,
                changes: Box::new(changes),
                account: card.0,
                msg: card.1,
            })?
            .seq)
    }

    /// **Settle a request with `outcome`, once.** `false` when it was already
    /// settled -- the answer's own write racing a housekeeping pass -- and
    /// then the caller must not announce it a second time.
    ///
    /// Called AFTER the file is written. Writing is idempotent -- the same
    /// fields set to the same values give the same file -- so two paths
    /// writing is harmless; two paths announcing is not, and this lock is
    /// what picks one.
    pub fn settle(&self, request: u64, outcome: std::result::Result<(), String>) -> Result<bool> {
        let r = self.entries.update(|all, _| {
            if finished(all).contains(&request) {
                anyhow::bail!("already settled");
            }
            Ok(match &outcome {
                Ok(()) => Kind::Applied { request, at: now() },
                Err(reason) => Kind::Failed {
                    request,
                    reason: reason.clone(),
                    at: now(),
                },
            })
        });
        Ok(r.is_ok())
    }

    pub fn read_all(&self) -> Result<Vec<Entry>> {
        self.entries.read_all()
    }
}

fn pending_from(request: u64, p: &Proposal) -> Pending {
    Pending {
        request,
        human: p.human.clone(),
        asked_by: p.asked_by.clone(),
        conv: p.conv.clone(),
        changes: p.what.clone(),
        card: None,
        by_setting: false,
    }
}

/// Requests that were written, or failed to be.
fn finished(all: &[Entry]) -> std::collections::HashSet<u64> {
    all.iter()
        .filter_map(|e| match &e.kind {
            Kind::Applied { request, .. } | Kind::Failed { request, .. } => Some(*request),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod asking_before_changing {
    use super::*;

    fn rig(tag: &str) -> (Edits, HumanId, AgentId, ConvId) {
        let d = crate::test_support::scratch(&format!("vilago-edits-{tag}"));
        (
            Edits::open(&d).unwrap(),
            HumanId("yuki".into()),
            AgentId("j2".into()),
            ConvId("room-1".into()),
        )
    }

    fn a_role(r: &str) -> Changes {
        Changes {
            role: Some(r.into()),
            ..Default::default()
        }
    }

    fn turn() -> TurnId {
        TurnId::message("ask@x")
    }

    fn a_soul(t: &str) -> Changes {
        Changes {
            soul: Some(t.into()),
            soul_was: Some(crate::soul::Soul::Default),
            ..Default::default()
        }
    }

    /// **A change its person's own agent asked for is allowed with no
    /// question, once** (#2037), whatever it changes -- and only by its
    /// person.
    #[test]
    fn an_edit_is_allowed_with_no_question_once_and_only_by_its_person() {
        let (s, h, a, c) = rig("allow-now");
        let p = s.propose(&h, &a, &c, &turn(), a_soul("Be brief.")).unwrap();
        assert!(
            s.allow_now(p.seq, &HumanId("sam".into())).is_err(),
            "not somebody else's"
        );
        assert!(s.pending().unwrap().is_empty());
        let req = s.allow_now(p.seq, &h).unwrap().expect("allowed");
        assert!(req.by_setting, "said afterwards");
        assert_eq!(req.changes.soul.as_deref(), Some("Be brief."));
        assert_eq!(s.pending().unwrap().len(), 1);
        assert!(s.pending().unwrap()[0].by_setting, "carried to the write");
        assert!(s.allow_now(p.seq, &h).unwrap().is_none(), "once");
        assert!(s.waiting(&a).unwrap().is_none(), "nothing waits");

        let (s, h, a, c) = rig("allow-now-more");
        let both = Changes {
            role: Some("reviewer".into()),
            ..a_soul("Be brief.")
        };
        let p = s.propose(&h, &a, &c, &turn(), both).unwrap();
        let req = s.allow_now(p.seq, &h).unwrap().expect("allowed");
        assert_eq!(req.changes.role.as_deref(), Some("reviewer"));
    }

    /// A change to the soul is a change, and the soul alone is
    /// `only_the_soul`; a clear is too.
    #[test]
    fn a_soul_change_is_a_change_and_names_its_field() {
        let c = a_soul("x");
        assert!(!c.is_empty() && c.only_the_soul());
        assert_eq!(c.fields(), ["soul"]);
        let clear = Changes {
            clear_soul: true,
            ..Default::default()
        };
        assert!(!clear.is_empty() && clear.only_the_soul());
        assert!(!a_role("x").only_the_soul());
        assert!(!Changes::default().only_the_soul());
    }

    #[test]
    fn nothing_to_change_is_not_a_proposal() {
        let (s, h, a, c) = rig("empty");
        assert!(s.propose(&h, &a, &c, &turn(), Changes::default()).is_err());
        assert!(s.waiting(&a).unwrap().is_none());
    }

    /// The person must have been asked; the answer must be theirs; once.
    #[test]
    fn a_yes_counts_only_after_the_question_and_only_from_the_person() {
        let (s, h, a, c) = rig("yes");
        let p = s.propose(&h, &a, &c, &turn(), a_role("reviewer")).unwrap();
        assert!(
            s.answer(p.seq, &h, true).is_err(),
            "not asked yet, so nobody could have answered"
        );
        s.asked(p.seq, 42).unwrap();
        assert_eq!(s.waiting(&a).unwrap().unwrap().asked, Some(42));
        assert!(
            s.answer(p.seq, &HumanId("sam".into()), true).is_err(),
            "not the person j2 works for"
        );
        let got = s.answer(p.seq, &h, true).unwrap().expect("a yes");
        assert_eq!(got.changes.role.as_deref(), Some("reviewer"));
        assert!(s.answer(p.seq, &h, true).is_err(), "once");
        assert!(s.waiting(&a).unwrap().is_none(), "nothing waits any more");
        assert_eq!(s.pending().unwrap().len(), 1);
    }

    #[test]
    fn a_no_writes_nothing() {
        let (s, h, a, c) = rig("no");
        let p = s.propose(&h, &a, &c, &turn(), a_role("reviewer")).unwrap();
        s.asked(p.seq, 1).unwrap();
        assert!(s.answer(p.seq, &h, false).unwrap().is_none());
        assert!(s.pending().unwrap().is_empty());
    }

    /// A refused proposal is settled without anybody being asked, and the
    /// next one comes up.
    #[test]
    fn a_refused_proposal_is_settled_and_the_next_waits() {
        let (s, h, a, c) = rig("refused");
        let first = s.propose(&h, &a, &c, &turn(), a_role("one")).unwrap();
        let second = s.propose(&h, &a, &c, &turn(), a_role("two")).unwrap();
        assert_eq!(s.waiting(&a).unwrap().unwrap().proposal.seq, first.seq);
        s.refused(first.seq, "no such effort").unwrap();
        assert_eq!(s.waiting(&a).unwrap().unwrap().proposal.seq, second.seq);
        assert!(s.refused(first.seq, "again").is_err(), "settled once");
    }

    /// **Written at most once**, whichever of the answer and a housekeeping
    /// pass gets there first.
    #[test]
    fn a_request_is_settled_once() {
        let (s, h, a, c) = rig("settle");
        let p = s.propose(&h, &a, &c, &turn(), a_role("reviewer")).unwrap();
        s.asked(p.seq, 1).unwrap();
        let req = s.answer(p.seq, &h, true).unwrap().unwrap();
        assert!(
            s.settle(req.request, Ok(())).unwrap(),
            "the first settles it"
        );
        assert!(
            !s.settle(req.request, Ok(())).unwrap(),
            "the second does not"
        );
        assert!(s.pending().unwrap().is_empty());
    }

    /// One line of ordinary text, short, and nothing that reads as addressing
    /// (`@`) or as the owner suffix (`·`).
    #[test]
    fn a_name_is_one_short_line_without_at_or_the_owner_dot() {
        for ok in ["Reviewer", "Code Reviewer", "Ada"] {
            assert!(check_name(ok).is_ok(), "{ok:?}");
        }
        for bad in [
            "",
            "   ",
            "a\nb",
            "a\u{2028}b",
            "@j2",
            "Rev · Sam's",
            &"x".repeat(MAX_NAME_CHARS + 1),
        ] {
            assert!(check_name(bad).is_err(), "{bad:?} was accepted");
        }
    }

    /// **Not a person's name** (step 7): the display name, or its first
    /// word, ignoring case -- and `check_name`'s rules still apply.
    #[test]
    fn a_name_is_not_a_registered_persons_name() {
        let mut people = crate::humans::Registry::default();
        people.add_human("yuki", "Yuki", "yuki@x");
        people.add_human("sam", "Sam Lee", "sam@x");
        for taken in ["Yuki", "yuki", " YUKI ", "Sam", "sam lee"] {
            let e = check_name_among(taken, &people).expect_err(taken);
            assert!(e.contains("name here"), "{taken:?}: {e}");
        }
        for free in ["Reviewer", "Samuel", "Yukio", "Lee"] {
            assert!(check_name_among(free, &people).is_ok(), "{free:?}");
        }
        assert!(
            check_name_among("@j2", &people).is_err(),
            "check_name still applies"
        );
    }

    fn yukis_agents() -> crate::humans::Registry {
        let mut people = crate::humans::Registry::default();
        let h = people.add_human("yuki", "Yuki", "yuki@x");
        people.add_instance(&h, "j2", 2, "j2@x");
        people.add_instance(&h, "j3", 3, "j3@x");
        people
    }

    /// **A name typed with its own serial keeps only the name** (#1299),
    /// before the person is asked, so what they say yes to is what is
    /// written.
    #[test]
    fn a_name_given_with_its_serial_is_the_name_alone() {
        let people = yukis_agents();
        for typed in ["Bob - j3", "j3 - Bob", "Bob (j3)", "J3: Bob", " Bob "] {
            assert_eq!(
                given_name("j3", typed, &people).as_deref(),
                Ok("Bob"),
                "{typed:?}"
            );
        }
        assert_eq!(
            given_name("j3", "j3", &people).as_deref(),
            Ok("Tri"),
            "the serial alone is the number word again"
        );
        assert_eq!(
            given_name("j3", "Area51", &people).as_deref(),
            Ok("Area51"),
            "not an agent's"
        );
    }

    /// **Another agent's serial is refused** (#1299): `Bob - j2` on j3 would
    /// read as j2 on every line j3 says. And `check_name_among` still holds.
    #[test]
    fn a_name_with_another_agents_serial_is_refused() {
        let people = yukis_agents();
        for typed in ["Bob - j2", "j2", "J2 helper"] {
            let e = given_name("j3", typed, &people).expect_err(typed);
            assert!(e.contains("j2"), "{typed:?}: {e}");
        }
        // A chosen serial is a word, so only the whole name is it (N2).
        let mut people = people;
        let h = people.instances[0].human.clone();
        people.add_instance(&h, "helper", 4, "helper@x");
        assert_eq!(
            given_name("j3", "Code helper", &people).as_deref(),
            Ok("Code helper")
        );
        let e = given_name("j3", "Helper", &people).expect_err("helper's own");
        assert!(e.contains("helper"), "{e}");
        assert!(
            given_name("j3", "Yuki", &people).is_err(),
            "a person's name"
        );
        assert!(given_name("j3", "@j3 Bob", &people).is_err(), "check_name");
        assert!(
            given_name("scout", "", &people).is_err(),
            "empty, with no number word"
        );
    }
}

/// **A change chosen in the Agent Config card** (#499): a request with no
/// question, which nothing waits on and nothing but writing it settles.
#[cfg(test)]
mod chosen_in_the_card {
    use super::*;

    fn store(tag: &str) -> Edits {
        Edits::open(&crate::test_support::scratch(&format!(
            "vilago-edits-card-{tag}"
        )))
        .unwrap()
    }

    fn a_switch() -> Changes {
        Changes {
            provider: Some("openrouter".into()),
            model: Some("deepseek/deepseek-v4.1-flash".into()),
            effort: Some("high".into()),
            ..Default::default()
        }
    }

    #[test]
    fn it_is_pending_at_once_and_waits_on_nobody() {
        let s = store("pending");
        let (h, a, c) = (
            HumanId("yuki".into()),
            AgentId("j2".into()),
            ConvId("d:yuki".into()),
        );
        let seq = s.chosen_in_card(&h, &a, &c, a_switch(), (3, 41)).unwrap();
        let p = s.pending().unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].request, seq);
        assert_eq!(p[0].card, Some((3, 41)));
        assert_eq!(p[0].changes, a_switch());
        assert_eq!(
            (p[0].human.clone(), p[0].asked_by.clone()),
            (h.clone(), a.clone())
        );
        // Not a question: nothing waits on it, and a typed 1 cannot answer it.
        assert!(s.waiting_all().unwrap().is_empty());
        assert!(s.answer(seq, &h, true).is_err());
        // Settled once, by writing it.
        assert!(s.settle(seq, Ok(())).unwrap());
        assert!(!s.settle(seq, Ok(())).unwrap());
        assert!(s.pending().unwrap().is_empty());
    }

    #[test]
    fn nothing_chosen_is_not_recorded() {
        let s = store("empty");
        let (h, a, c) = (
            HumanId("yuki".into()),
            AgentId("j2".into()),
            ConvId("d:yuki".into()),
        );
        assert!(s
            .chosen_in_card(&h, &a, &c, Changes::default(), (1, 1))
            .is_err());
        let clear = Changes {
            clear_effort: true,
            ..Default::default()
        };
        assert!(!clear.is_empty(), "clearing the effort is a change");
        assert_eq!(clear.fields(), ["effort"]);
        s.chosen_in_card(&h, &a, &c, clear, (1, 1)).unwrap();
        assert_eq!(s.pending().unwrap().len(), 1);
    }

    /// Written before `card` and `clear_effort` existed, a line reads back
    /// with neither.
    #[test]
    fn an_older_request_reads_as_asked_in_the_chat() {
        let c: Changes = serde_json::from_str(r#"{"effort":"high"}"#).unwrap();
        assert!(!c.clear_effort);
        assert_eq!(
            serde_json::to_string(&c).unwrap(),
            r#"{"effort":"high"}"#,
            "clear_effort is not written when unset"
        );
    }
}

#[cfg(test)]
mod the_text_checks {
    use super::*;

    /// **Each refusal of a persona, named as its caller names it**: a break
    /// other than `\n`, a control character other than a tab, and one
    /// character over the limit. A `\n`, a tab and the limit itself pass.
    #[test]
    fn a_persona_is_refused_for_each_thing_it_cannot_hold() {
        assert_eq!(check_persona("You review.\n\tAnd merge.", "x"), Ok(()));
        assert_eq!(check_persona(&"a".repeat(MAX_PERSONA_CHARS), "x"), Ok(()));
        for bad in ["a\u{2028}b", "a\rb", "a\u{7}b"] {
            let why = check_persona(bad, "the job details").unwrap_err();
            assert!(why.starts_with("the job details contains U+"), "{why}");
        }
        let why = check_persona(&"a".repeat(MAX_PERSONA_CHARS + 1), "that persona").unwrap_err();
        assert!(why.starts_with("that persona is 16001 characters"), "{why}");
    }

    /// **An envoy's Job is at most a page** (#971, Yuki 2026-10-20): every
    /// group it's in is shown it. The cap itself passes; one over is
    /// refused, with the count.
    #[test]
    fn an_envoys_job_is_at_most_a_page() {
        assert_eq!(
            check_envoy_job(&"é".repeat(MAX_ENVOY_JOB_CHARS), "x"),
            Ok(())
        );
        let why =
            check_envoy_job(&"é".repeat(MAX_ENVOY_JOB_CHARS + 1), "the job details").unwrap_err();
        assert!(
            why.starts_with("the job details is 3001 characters"),
            "{why}"
        );
        assert!(why.contains("every group it's in"), "{why}");
    }

    /// **A role is one line, of at most `ROLE_CHARS`**: a `\n`, a tab or a
    /// break is refused, and one character over the limit is.
    #[test]
    fn a_role_is_refused_for_each_thing_it_cannot_hold() {
        let max = crate::definition::ROLE_CHARS;
        assert_eq!(check_role("Delta Chat developer", "x"), Ok(()));
        assert_eq!(check_role(&"é".repeat(max), "x"), Ok(()));
        for bad in ["a\nb", "a\tb", "a\u{2029}b"] {
            let why = check_role(bad, "The job title").unwrap_err();
            assert!(why.starts_with("The job title is one line"), "{why}");
        }
        let why = check_role(&"é".repeat(max + 1), "`role`").unwrap_err();
        assert!(why.starts_with("`role` is at most 140"), "{why}");
    }
}
