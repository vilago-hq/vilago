//! Who the people are, and which agents belong to them.
//!
//! **This is a registry, not a boolean.** n-way spent #67 replacing a
//! `state.OwnerContactID` check — *is this the owner?* — with a registry that
//! answers *which human is this?*, and the migration reached every call site.
//! v1 has one human, so the registry has one entry; the shape is what matters,
//! because retrofitting it later is the expensive version.
//!
//! ## Vocabulary, fixed here so it cannot drift
//!
//! n-way's `CONTEXT.md` records these two being confused repeatedly, and its
//! ruling is *"say **owner** for the role in a chat, **human** for whose tree
//! something lives in."* Vilago uses:
//!
//! - **human** — a person the harness serves. A level in the on-disk path.
//! - **owner** — *the human a given agent belongs to*. The question ADR 0001 §7
//!   asks about a tool request. Always relative to an instance.
//! - **operator** — the human who admits and revokes other humans and runs the
//!   install. **Recorded since #120** as [`Registry::operator`]: the first
//!   person to register, never moved afterwards, because once a second person
//!   exists "the first human" is a fact about registry order and not about a
//!   role. `vilago admit` is its first caller.
//!
//!   The *authority* is still withheld. There is no `Authority::OperatorOnly`,
//!   because admission is a CLI command run by whoever has shell access and a
//!   gate with no caller gets its shape from guesses. That lands with the tool
//!   that needs it. This entry used to say the role itself was unbuilt, which
//!   stopped being true when it gained a field.

use crate::ids::{AgentId, ConvId, HumanId, InstanceKey};
use serde::{Deserialize, Serialize};

/// Fingerprints are compared without spaces and case-insensitively: dc-core
/// renders them grouped for display, and two spellings of one key must not read
/// as two people.
pub(crate) fn normal_fp(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_uppercase())
        .collect()
}

impl Human {
    /// **Whether `key` is one of this person's** (#982 minors), compared as
    /// fingerprints are: without spaces, in any case.
    pub fn has_key(&self, key: &str) -> bool {
        let key = normal_fp(key);
        self.fingerprints.iter().any(|f| normal_fp(f) == key)
    }
}

/// What following a key to an address found: see [`Registry::follow_key`].
#[derive(Clone, Debug, PartialEq)]
pub enum Follow {
    /// The key is nobody's here: an agent, a stranger, or no key.
    NotAPerson,
    /// The address is already the person's first.
    Same,
    /// The person's key now carries `to`, which becomes their first address.
    Moved {
        human: HumanId,
        from: Option<String>,
        to: String,
    },
    /// The address is `by`'s already, so it is not taken for `human`.
    TakenBy {
        human: HumanId,
        by: HumanId,
        addr: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Human {
    pub id: HumanId,
    pub display: String,
    /// The front of this person's agents' serials: `y` for Yuki, `ak` for Andrej
    /// Karpathy when `a` is already somebody's.
    ///
    /// **Allocated once, here, and never recomputed.** Deriving it on the fly
    /// would rename every agent this person has the moment somebody with the
    /// same initial joins. Empty on a registry written before this existed;
    /// [`Registry::prefix_of`] derives one in that case.
    #[serde(default)]
    pub prefix: String,
    /// Addresses this person is known by.
    ///
    /// A list rather than one string because **a contact's address is not
    /// immutable**: dc-core looks a key-contact up by fingerprint and updates
    /// `addr` unconditionally on inbound mail, so the PGP key is the identity
    /// and the address is metadata that follows it.
    ///
    /// Accumulating addresses is a mitigation, not the fix: an address we have
    /// never seen still resolves to nobody. [`Human::fingerprints`] is the
    /// anchor.
    pub addresses: Vec<String>,
    /// OpenPGP fingerprints this person is known by. **The actual identity.**
    ///
    /// A message's sender is resolved by dc-core from the key that signed it,
    /// and `Contact::fingerprint()` is that key. The address is then whatever
    /// the most recent message happened to carry -- `receive_imf.rs` runs
    /// `UPDATE contacts SET addr=?` on every inbound message from a non-SELF
    /// sender, unconditionally.
    ///
    /// So a person whose address changes keeps their fingerprint, and stays
    /// themselves. Keying on the address instead means they become a stranger
    /// the first time it moves -- and an unrecognised person is one an agent
    /// will refuse, which has already happened here once for a different
    /// reason and read as the agents being broken.
    ///
    /// A list because a person may re-key, and because dropping the old one
    /// would orphan everything already recorded against it.
    #[serde(default)]
    pub fingerprints: Vec<String>,
    /// **When this person joined** (#966, LLD §14): when their invite's
    /// handshake completed, in seconds. `None` for the founder, who joined
    /// nobody's install, and for people admitted before invites existed
    /// (#686). An older build keeps it in `rest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_at: Option<u64>,
    /// **Fields this build does not know, kept and written back** (#676).
    /// An older build reading a file a newer one wrote dropped them at its
    /// next write -- a rollback across #655 would have erased every recorded
    /// key. Never read here. A field is never removed or renamed in this
    /// struct: one that was would be carried in here for ever.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

/// **What kind of agent an instance is** (#971 §4.1): an ordinary agent, or
/// an envoy, chosen when it is made and never changed. An envoy has no local
/// tools, files, mail, calendar or calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    #[default]
    Agent,
    /// **An envoy, and its contract** (#971, Yuki 2026-10-19 and 2026-10-20:
    /// "envoys can't be spies"). What an envoy promises the people it talks
    /// with, and the code that keeps each promise:
    ///
    /// 1. **It follows only its Job, which its person sets.** Its soul is
    ///    the default (`prompt::who_for`; a change is refused in
    ///    `questions::edit_refusal`), and what it is asked in a direct chat
    ///    stays there (`task::envoy_sees`, `envoy_acts_on`, `envoy_works_at`).
    /// 2. **Its Job is public.**
    ///    - Each group it's in is shown it before it speaks there, and again
    ///      when it changes (`envoy_job::show_if_due`, from
    ///      `floor::may_speak`).
    ///    - A group's Board shows it (`envoy_job::envoys_among`).
    ///    - It is at most a page (`edits::check_envoy_job`).
    /// 3. **It changes only with its person's yes.** It proposes its Job,
    ///    and nothing else, in its chat with its person (`edit_agent`'s
    ///    `envoy_refusal`); the question shows it whole, with the warning
    ///    (`questions::edit_question`).
    /// 4. **Nothing from its private chats reaches a group.**
    ///    - No memory from a one-to-one (`vilago_tools::ENVOY_NOT_IN_DIRECT`,
    ///      `recall_tool`).
    ///    - Notes and session per chat (`turn_spawned::envoy_places`).
    ///    - Its one-to-one's tasks stay there.
    ///    - Its person can still ask it about a group: that is said, in the
    ///      promise (`envoy_job::promise`).
    /// 5. **Its notes for a group are that group's to read**, on its Board
    ///    and nowhere else (`envoy_job::notes_of`).
    /// 6. **It runs nothing local**: no shell, browser, mail, calendar,
    ///    calls or credentials (`vilago_tools::ENVOY_ALLOWS`, the spawned
    ///    turn's tools and folders).
    /// 7. **It works in one group with anyone outside its person's own**
    ///    (Yuki, 2026-10-20): its group, the first it reads or speaks in,
    ///    for life (`envoy_group::claim`). In any other it reads nothing
    ///    (`envoy_group::on_arrival`), says nothing (`floor::may_speak`), is
    ///    offered no turn (`rooms::presence`), shows no other turn its
    ///    words (`rooms::others_for`) and takes no work (`work::envoy_away`,
    ///    `work::held_by_silence`), and groups made or joined leave it out
    ///    (`groups::make_one`, `add_one`). Its person is told once.
    Envoy,
    /// **A kind this build doesn't know**, from a newer one: treated as an
    /// envoy, never as an ordinary agent, so a rollback fails closed.
    #[serde(other)]
    Unknown,
}

impl AgentKind {
    /// An ordinary agent: what an instance written before kinds is.
    pub fn is_agent(&self) -> bool {
        *self == AgentKind::Agent
    }

    /// **Held to an envoy's limits**: an envoy, or a kind this build doesn't
    /// know.
    pub fn restricted(&self) -> bool {
        !self.is_agent()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    pub human: HumanId,
    pub agent: AgentId,
    /// The dc-core account this instance speaks from.
    pub account: u32,
    /// The address this instance sends from. Needed to recognise our OWN
    /// agents' messages arriving on other agents' accounts.
    #[serde(default)]
    pub address: String,
    /// **The name shown with the serial, when its person gave it one** --
    /// the `Reviewer` of `Reviewer - j3`. Since #2222 a new agent is given
    /// the next name on the list ([`crate::naming::LIST`]) the same way, and
    /// stored. `None` shows the number word, `Tri - j3`: an agent past the
    /// list's hundredth, an envoy, or one made before the list that has not
    /// yet been renamed. The serial is permanent and is what everything keys on (owner,
    /// 2026-09-24: "keep the serial numbers, but OK for users to change the
    /// text name"), and it is never part of this: the two are put together
    /// only when shown (`naming::compose`, #1299). Set only through
    /// `edit_agent`, confirmed by the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// **The key this instance's own account signs with** (#655, D7): what
    /// recognises its messages arriving on other agents' accounts, as a
    /// person's key recognises theirs. Read from the account when the
    /// instance is made, and again at every boot (`work::learn_agent_keys`);
    /// `None` until then, and an agent with none is recognised by nobody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// **An agent or an envoy** (#971 §4.1). Absent for an ordinary agent, so
    /// its line is as before.
    #[serde(default, skip_serializing_if = "AgentKind::is_agent")]
    pub kind: AgentKind,
    /// **When its person paused it** (#2214), in seconds since the epoch;
    /// `None` when it answers. A paused agent takes no turn and speaks to
    /// nobody, and what comes for it waits. Absent from its line when empty,
    /// so a line written before this reads as before; a build from before
    /// this keeps it in `rest` and ignores it -- a rollback un-pauses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at: Option<u64>,
    /// **The name it had before the one-time rename to a list name** (#2222,
    /// the owner, 20 Dec 2026): the number word, `Du` for `j2`. Kept only
    /// while the notice of the rename is owed, so the notice can name it
    /// (#2299): [`Humans::notice_told`] clears it, and so does
    /// [`Humans::forget_told_old_names`] at load. It finds nobody
    /// ([`Humans::agent_written`] never reads it). Absent for an agent that
    /// was never renamed that way or has been told, and an older build keeps
    /// it in `rest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub former_name: Option<String>,
    /// **Its person has not yet been told of that rename** (#2222): one line
    /// in their one-to-one, sent once and then cleared. Absent when there is
    /// nothing to say, so an older build ignores it.
    #[serde(default, skip_serializing_if = "not_set")]
    pub notice_due: bool,
    /// **Fields this build does not know, kept and written back** (#676).
    /// An older build reading a file a newer one wrote dropped them at its
    /// next write -- a rollback across #655 would have erased every recorded
    /// key. Never read here. A field is never removed or renamed in this
    /// struct: one that was would be carried in here for ever.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

fn not_set(b: &bool) -> bool {
    !*b
}

impl Instance {
    pub fn key(&self) -> InstanceKey {
        InstanceKey {
            human: self.human.clone(),
            agent: self.agent.clone(),
        }
    }
}

/// **Somebody the founder made a visitor of one group** (#971 §2): never a
/// person here. Their key is identified in that group, and nowhere else; a
/// visitor of several groups has one record for each.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Visitor {
    pub key: String,
    pub address: String,
    /// What they go by: their own Delta Chat name, or "Visitor".
    pub name: String,
    /// The group's grpid.
    pub group: String,
    /// The group's name when they were made a visitor, for the People tab.
    pub group_name: String,
    /// The founder, who made them a visitor.
    pub made_by: HumanId,
    pub made_at: u64,
    /// Fields this build does not know, kept and written back (#676).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

impl Visitor {
    /// **Their name, as the harness shows it**: [`visitor_name`].
    pub fn shown_name(&self) -> String {
        visitor_name(&self.name)
    }
}

/// **A visitor's name, as the harness shows it** (#971 PR 4; deploy's
/// review): it is theirs to set, so it is shown on one line, legible and
/// clipped, and made of what names are made of -- letters, digits, combining
/// marks, spaces and `.-'` -- with anything else a space. So no label's
/// marks, no list of people ("Mia, Yuki") and no colon, full-width or shaped
/// like a letter: the "(visitor)" after it is always the harness's, and "Yuki
/// (founder)" passes for nobody's label. "Visitor" when nothing is left. A
/// row's visitor is shown the same way (`task::AskedBy`, #971 PR 4b).
pub fn visitor_name(name: &str) -> String {
    // Letters shaped like a colon, a bracket, a slash or a bar
    // (deploy's review of #1288, N3).
    const LOOKALIKES: [char; 10] = [
        '\u{01C0}', '\u{01C1}', '\u{01C3}', '\u{02D0}', '\u{02D1}', '\u{02F8}', '\u{141F}',
        '\u{1433}', '\u{1438}', '\u{A789}',
    ];
    let combining = |c: char| {
        matches!(c, '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}' | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}')
    };
    let kept: String = name
        .chars()
        .map(|c| {
            let fits = (c.is_alphanumeric() && !LOOKALIKES.contains(&c))
                || combining(c)
                || matches!(c, '.' | '-' | '\'');
            if fits {
                c
            } else {
                ' '
            }
        })
        .collect();
    let n = crate::text::one_line(&kept, crate::invites::MAX_NAME_CHARS);
    if n.chars().any(char::is_alphanumeric) {
        n
    } else {
        "Visitor".into()
    }
}

/// The registry. Holds exactly what the harness owns and dc-core does not:
/// which humans exist, and which agents we made for whom.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Registry {
    pub humans: Vec<Human>,
    pub instances: Vec<Instance>,
    /// **The human who runs this install** — the one who admits and revokes
    /// other people. CONTEXT.md's third word, and this is its first caller.
    ///
    /// Set when the first person registers and never moved: it is the answer to
    /// "whose install is this", not "who is here". Before a second person
    /// exists it is the only human, which is exactly why it has to be recorded
    /// BEFORE one arrives — afterwards "the first human" is a fact about
    /// registry order rather than about anybody's role.
    ///
    /// `#[serde(default)]`, so a registry written before this field reads as
    /// `None` and [`Self::operator`] derives the first human. Same shape and
    /// same reason as [`Human::prefix`].
    #[serde(default)]
    pub operator: Option<HumanId>,
    /// **Visitors, each of a group** (#971 §2). Not people: nothing else here
    /// knows them. Absent from a file written before, and an older build
    /// keeps it in `rest`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visitors: Vec<Visitor>,
    /// **The highest number each prefix has ever given** (#2214): `{"j":
    /// 12}`. Never lowered, and raised in the same write that adds the
    /// instance, so removing the agent with the highest serial does not let
    /// the next one take it -- a name that has been in a room, a task and a
    /// timeline is not given to something else. Absent from a file written
    /// before this ([`Self::seed_serials_given`] fills it).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub serials_given: std::collections::BTreeMap<String, u32>,
    /// **When the one-time rename of default-named agents ran** (#2222), in
    /// seconds since the epoch: the marker that keeps a restart, a rollback
    /// or a change to the list from renaming anybody again
    /// ([`Self::rename_defaults`]). Absent until it has run, and an older
    /// build keeps it in `rest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed_defaults_at: Option<u64>,
    /// **Fields this build does not know, kept and written back** (#676).
    /// An older build reading a file a newer one wrote dropped them at its
    /// next write -- a rollback across #655 would have erased every recorded
    /// key. Never read here. A field is never removed or renamed in this
    /// struct: one that was would be carried in here for ever.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub rest: serde_json::Map<String, serde_json::Value>,
    /// **The groups a turn read as opening its share folder** (#1644): set
    /// on a turn's own copy of the registry, from the members dc-core had
    /// when the turn's room was read, and **never stored**. Each is a
    /// group's conversation and the agent whose account read it as only its
    /// person's and their own agents', with no envoy among them
    /// (`turn_spawned::share_opens`). **Part of `PartialEq`**, which this
    /// struct derives: nothing compares a turn's copy with the stored
    /// registry, and nothing should, or this would make them differ.
    #[serde(skip)]
    pub personal_here: std::collections::BTreeSet<(ConvId, InstanceKey)>,
    /// **The groups whose card is a seat, as it was built or as its taps
    /// were read** (#1644 part 1): a personal group's conversation and the
    /// agent that sends its card, which stands as the seat's agent. Set on a
    /// copy of the registry where a card is built or its updates answered,
    /// from the members dc-core had then (`board::personal_seat`), and
    /// **never stored**, as [`Self::personal_here`] isn't.
    #[serde(skip)]
    pub seat_here: std::collections::BTreeMap<ConvId, InstanceKey>,
}

impl Registry {
    /// **Whether `conv` is `instance`'s person's own group, as this turn read
    /// it** (#1644): see [`Self::personal_here`]. Never an envoy's.
    pub fn is_personal_here(&self, conv: &ConvId, instance: &InstanceKey) -> bool {
        !self.is_envoy(instance)
            && self
                .personal_here
                .contains(&(conv.clone(), instance.clone()))
    }

    /// **The agent whose seat a personal group's card is** (#1644 part 1):
    /// see [`Self::seat_here`]. Never an envoy.
    pub fn card_seat(&self, conv: &ConvId) -> Option<&InstanceKey> {
        self.seat_here.get(conv).filter(|k| !self.is_envoy(k))
    }

    /// Who runs this install, deriving the first human if the field predates
    /// this. Derived is the fallback, not the rule — see [`Self::operator`].
    pub fn operator(&self) -> Option<&HumanId> {
        self.operator
            .as_ref()
            .filter(|o| self.humans.iter().any(|h| &h.id == *o))
            .or_else(|| self.humans.first().map(|h| &h.id))
    }

    /// Is this the person who runs the install?
    pub fn is_operator(&self, who: &HumanId) -> bool {
        self.operator() == Some(who)
    }
    /// The person holding this key, if we know them.
    ///
    /// **Preferred over [`Self::person_by_recorded_address`]**: the key is what dc-core
    /// resolved the sender from, and the address is metadata that follows it.
    pub fn human_by_fingerprint(&self, fp: &str) -> Option<&Human> {
        let f = normal_fp(fp);
        if f.is_empty() {
            return None;
        }
        self.humans
            .iter()
            .find(|h| h.fingerprints.iter().any(|x| normal_fp(x) == f))
    }

    /// **Records a person's first key**, and an address alongside it: at
    /// pairing, from the securejoin contact or the imported vCard, and at boot
    /// for a person recorded before pairing kept keys (`learn_keys`). Returns
    /// whether anything changed, so a caller knows whether to persist.
    ///
    /// **Never a second key** (#655): a person who has a key and is offered
    /// another is left as they are, and `false` comes back. A new key is the
    /// operator's to bind, with [`Self::bind_key`] (`vilago bind-key`); nothing
    /// that arrives by mail adds one, or another key carrying a person's
    /// address would become them.
    pub fn note_key(&mut self, id: &HumanId, fp: &str, addr: &str) -> bool {
        let f = normal_fp(fp);
        let Some(h) = self.humans.iter_mut().find(|h| &h.id == id) else {
            return false;
        };
        let has = |h: &Human| h.fingerprints.iter().any(|x| normal_fp(x) == f);
        if !f.is_empty() && !h.fingerprints.is_empty() && !has(h) {
            return false;
        }
        let mut changed = false;
        if !f.is_empty() && !has(h) {
            h.fingerprints.push(f);
            changed = true;
        }
        let a = addr.trim().to_lowercase();
        if !a.is_empty() && !h.addresses.iter().any(|x| x.trim().to_lowercase() == a) {
            h.addresses.push(addr.trim().to_string());
            changed = true;
        }
        changed
    }

    /// **The operator binds a key to a person** (#655, `vilago bind-key`): a
    /// person who now writes with a new key -- Delta Chat reinstalled without a
    /// backup -- is a stranger to their agents until this runs on the host.
    /// `Ok(true)` when it was added, `Ok(false)` when they had it already.
    /// Refused for a key another person has, and for nobody.
    pub fn bind_key(&mut self, id: &HumanId, fp: &str) -> anyhow::Result<bool> {
        let f = normal_fp(fp);
        if f.len() != 40 || !f.chars().all(|c| c.is_ascii_hexdigit()) {
            anyhow::bail!("{fp:?} is not a key fingerprint: 40 hexadecimal digits");
        }
        if let Some(other) = self.human_by_fingerprint(&f).filter(|o| &o.id != id) {
            anyhow::bail!("that key is {}'s", other.id.0);
        }
        let Some(h) = self.humans.iter_mut().find(|h| &h.id == id) else {
            anyhow::bail!("there is nobody called {:?} here", id.0);
        };
        if h.fingerprints.iter().any(|x| normal_fp(x) == f) {
            return Ok(false);
        }
        h.fingerprints.push(f);
        Ok(true)
    }

    /// **What [`Self::follow_key`] would do**, without doing it: the loop asks
    /// this of every incoming message, and changes the registry only when the
    /// answer is [`Follow::Moved`].
    pub fn following(&self, fp: &str, addr: &str) -> Follow {
        let a = addr.trim();
        let Some(h) = self.human_by_fingerprint(fp) else {
            return Follow::NotAPerson;
        };
        if a.is_empty()
            || h.addresses
                .first()
                .is_some_and(|x| x.trim().eq_ignore_ascii_case(a))
        {
            return Follow::Same;
        }
        if let Some(other) = self
            .humans
            .iter()
            .find(|o| o.id != h.id && o.addresses.iter().any(|x| x.trim().eq_ignore_ascii_case(a)))
        {
            return Follow::TakenBy {
                human: h.id.clone(),
                by: other.id.clone(),
                addr: a.to_string(),
            };
        }
        Follow::Moved {
            human: h.id.clone(),
            from: h.addresses.first().cloned(),
            to: a.to_string(),
        }
    }

    /// **Follow a person's key to the address it now carries** (Yuki on base,
    /// 2026-09-29).
    ///
    /// dc-core finds the sender of a signed message by its key, and rewrites
    /// that contact's address to whatever the message carried. When a person's
    /// Delta Chat moves to a new address with the same key, their messages
    /// keep arriving as them, and authority checks, which go by key, still
    /// pass. But everything that goes by address did not: the prompt named
    /// them as a stranger, their one-to-one became a new conversation, and
    /// `open_seat` could not find them. MEASURED on base: Yuki moved from
    /// `o9zy8h7d7@` to `b6z8asox9@` with the same key, j2 told him "my
    /// one-to-one is with Yuki, at o9zy8h7d7", and his Agent Config card was
    /// refused.
    ///
    /// So the address a known key now carries goes FIRST -- `seat_of`,
    /// `open_seat` and the prompt use the first -- and the others are kept,
    /// because the timeline names past messages by the address they came from.
    /// **An address another person already has is not taken**
    /// ([`Follow::TakenBy`]): who holds it is not this key's to decide.
    pub fn follow_key(&mut self, fp: &str, addr: &str) -> Follow {
        let found = self.following(fp, addr);
        if let Follow::Moved { human, to, .. } = &found {
            if let Some(h) = self.humans.iter_mut().find(|h| &h.id == human) {
                h.addresses.retain(|x| !x.trim().eq_ignore_ascii_case(to));
                h.addresses.insert(0, to.clone());
            }
        }
        found
    }

    /// **The name a conversation goes by now** (#553, #572): `conv`, or, for
    /// a one-to-one between an agent here and a registered person, the pair
    /// with that person's current address.
    ///
    /// A one-to-one is named by the addresses it was made with. After a
    /// person's address moves (#520), one chat has two names: rows raised
    /// before the move are under the old one, and everything since under the
    /// new. Comparing names through this treats them as the one chat they are.
    pub fn current_name(&self, conv: &ConvId) -> ConvId {
        let Some((a, b)) = conv.pair() else {
            return conv.clone();
        };
        let is_agent = |x: &str| {
            self.instances
                .iter()
                .any(|i| i.address.eq_ignore_ascii_case(x))
        };
        for (agent, peer) in [(a, b), (b, a)] {
            if !is_agent(agent) {
                continue;
            }
            if let Some(now) = self
                .person_by_recorded_address(peer)
                .and_then(|h| h.addresses.first())
            {
                return ConvId::direct(agent, now);
            }
        }
        conv.clone()
    }

    /// **The person an address the harness itself RECORDED names** (#655):
    /// the address inside a one-to-one's conversation id, in a memory's
    /// audience, or on a timeline line written before lines carried a key.
    ///
    /// **Never a live sender or a chat's member**: those are resolved by the
    /// key that signed the message ([`Self::human_by_key`]). dc-core overwrites
    /// a contact's address with whatever each message carries, so an address
    /// read off a contact says only what the last message said, and another
    /// key carrying a person's address would be them. A recorded address is
    /// safe here only because nothing names a one-to-one, or records a line,
    /// from a key the install does not know.
    ///
    /// `general_tests` lists every caller, so a new one is a decision rather
    /// than a habit.
    pub fn person_by_recorded_address(&self, addr: &str) -> Option<&Human> {
        let a = addr.trim().to_lowercase();
        if a.is_empty() {
            return None;
        }
        self.humans
            .iter()
            .find(|h| h.addresses.iter().any(|x| x.trim().to_lowercase() == a))
    }

    /// **Who sent this, by the key that signed it** (#655). No key, or a key
    /// nobody here has, is nobody -- whatever address it carries.
    ///
    /// The key is what dc-core resolved the sender from, and the address is
    /// whatever their most recent message happened to carry. So a person whose
    /// address moves stays themselves (#519), and another key carrying their
    /// address is not them.
    pub fn human_by_key(&self, fingerprint: Option<&str>) -> Option<&Human> {
        fingerprint.and_then(|f| self.human_by_fingerprint(f))
    }

    /// **Who a sender is, as a party** (#655), for `Requester::Other`: by the
    /// key that signed the message, a person or one of this install's agents
    /// (D7), else `None`. The address it carried decides nothing.
    pub fn party_of(&self, fingerprint: Option<&str>) -> Option<crate::Party> {
        if let Some(h) = self.human_by_key(fingerprint) {
            return Some(crate::Party::Human {
                human: h.id.clone(),
            });
        }
        self.instance_by_key(fingerprint)
            .map(|i| crate::Party::Agent { instance: i.key() })
    }

    /// Does the holder of this key own this instance? **The authority
    /// question** -- ADR 0001 §7 gates owner-only tools on exactly this. By
    /// key only (#655): an address decides nothing here.
    pub fn is_owner_by_key(&self, fingerprint: Option<&str>, instance: &InstanceKey) -> bool {
        self.human_by_key(fingerprint)
            .is_some_and(|h| h.id == instance.human)
    }

    /// **Whether `conv` is `instance`'s one-to-one with its own person**
    /// (#627): a direct conversation with the agent's address on one side and
    /// an address of its person -- the current one or one they wrote from
    /// before -- on the other. `false` for a group, for a one-to-one with
    /// anybody else, for one between two agents, and for a `d:` id that is
    /// not a pair.
    ///
    /// Read from the conversation's id and the registry alone, so the harness
    /// can ask it where it has no dc-core: building a turn's tools and its
    /// sandbox. A one-to-one holds exactly its two sides, so the id says who
    /// is in it -- a recorded address ([`Self::person_by_recorded_address`]),
    /// which names a person's chat only because no one-to-one is named from a
    /// key the install does not know (#655).
    pub fn is_own_one_to_one(&self, conv: &ConvId, instance: &InstanceKey) -> bool {
        let Some((a, b)) = conv.pair() else {
            return false;
        };
        let Some(me) = self.instances.iter().find(|i| i.key() == *instance) else {
            return false;
        };
        let peer = if me.address.eq_ignore_ascii_case(a) {
            b
        } else if me.address.eq_ignore_ascii_case(b) {
            a
        } else {
            return false;
        };
        self.person_by_recorded_address(peer)
            .is_some_and(|h| h.id == instance.human)
    }

    /// **Whose one-to-one `conv` is, when it is an agent's with its own
    /// person** (#1022): that person. A row raised there is theirs
    /// ([`crate::Scope::Personal`]).
    pub fn seat_owner(&self, conv: &ConvId) -> Option<HumanId> {
        self.instances
            .iter()
            .find(|i| self.is_own_one_to_one(conv, &i.key()))
            .map(|i| i.human.clone())
            // **Or a personal group's, on a card's copy** (#1644 part 1).
            .or_else(|| self.card_seat(conv).map(|k| k.human.clone()))
    }

    /// **The one agent of a one-to-one** (#1068): this install's agent on
    /// one side of a direct conversation, when the other side is not one
    /// too. `None` for a group, two agents' one-to-one, two people's tasks
    /// and a `d:` id that is not a pair. Read from the id alone, as
    /// [`Self::is_own_one_to_one`] is.
    pub fn agent_of_one_to_one(&self, conv: &ConvId) -> Option<&Instance> {
        let (a, b) = conv.pair()?;
        let agent = |x: &str| {
            self.instances
                .iter()
                .find(|i| i.address.eq_ignore_ascii_case(x))
        };
        match (agent(a), agent(b)) {
            (Some(i), None) | (None, Some(i)) => Some(i),
            _ => None,
        }
    }

    pub fn instance_for_account(&self, account: u32) -> Option<&Instance> {
        self.instances.iter().find(|i| i.account == account)
    }

    /// Is this address one of our own agents?
    ///
    /// Every agent receives every other agent's messages, because they are all
    /// members of the same group. Without this, one agent's reply reads as a
    /// new message to every other agent — logged a second time, and a prompt to
    /// answer. Two agents in a room is enough for that to become a loop.
    /// **The name shown with an agent's serial**: the one its person gave
    /// it, or the number word -- `Tri` for `j3`. A serial the number words do
    /// not reach is its own name.
    pub fn name_of(&self, agent: &AgentId) -> String {
        if let Some(n) = self
            .instances
            .iter()
            .find(|i| i.agent == *agent)
            .and_then(|i| i.name.clone())
        {
            return n;
        }
        crate::naming::word_for(&agent.0).unwrap_or_else(|| agent.0.clone())
    }

    /// **What a room shows an agent under**: `Tri - j3`, or `Reviewer - j3`
    /// once its person renamed it (#1299: the name first). Every rendering of
    /// an agent that can reach the registry goes through this, so a rename is
    /// one name everywhere rather than the new one in some places and the
    /// number in others -- the #156 failure again, one field along.
    pub fn shown(&self, agent: &AgentId) -> String {
        crate::naming::compose(&agent.0, &self.name_of(agent))
    }

    /// **The agent `written` names, of `among`** (#1299): its serial, the
    /// name the room shows it under (`Du - j2`), or that name as every surface
    /// showed it before #1299 (`j2 - Du`) -- whichever a model last read. ASCII
    /// case aside.
    ///
    /// **A whole name before a serial read out of one**, across all of
    /// `among`: `j3 - Area51` is j3 named Area51, though `Area51` at its end
    /// reads like a serial, and `j3 - a1` is j3 named a1 rather than the agent
    /// a1. Only then is the serial looked for at either end
    /// ([`crate::naming::serial_ends`]), for a name that has changed since it
    /// was written.
    pub fn agent_written<'a>(
        &self,
        written: &str,
        among: impl IntoIterator<Item = &'a Instance>,
    ) -> Option<&'a Instance> {
        let written = written.trim();
        let among: Vec<&Instance> = among.into_iter().collect();
        let is = |s: &str| s.eq_ignore_ascii_case(written);
        // **Only when one agent has it**: two people's agents may each be
        // called Ariel, and a bare Ariel is then nobody's.
        let only = |hit: &dyn Fn(&Instance) -> bool| -> Option<&'a Instance> {
            let mut hits = among.iter().filter(|i| hit(i));
            match (hits.next(), hits.next()) {
                (Some(one), None) => Some(*one),
                _ => None,
            }
        };
        among
            .iter()
            .find(|i| {
                is(&i.agent.0)
                    || is(&self.shown(&i.agent))
                    || is(&format!("{} - {}", i.agent.0, self.name_of(&i.agent)))
            })
            .or_else(|| {
                crate::naming::serial_ends(written)
                    .into_iter()
                    .find_map(|s| among.iter().find(|i| i.agent.0.eq_ignore_ascii_case(s)))
            })
            .copied()
            // **The bare name** (#2222): `Ariel` for `Ariel - j13`. After
            // every form with a serial, so what was written with one never
            // reads as another agent's name.
            .or_else(|| only(&|i| is(&self.name_of(&i.agent))))
        // **Never a name it had before** (#2299): after the one-time rename
        // to a list name, `Du` is an unknown name like any other. A form that
        // carries the serial (`Du - j2`) found j2 above, by its number.
    }

    /// **A task's party as a person reads it**: an agent by [`Humans::shown`],
    /// a person by their own name.
    ///
    /// One copy, here beside `shown` (#358). There were two, one in the
    /// `vilago` binary and one in `vilago-tools`, and the tools one returning a
    /// bare `instance.agent.0` was #156: `my_tasks` told an agent a row was for
    /// `j1` while every transcript line said `j1 - Unu`, the mismatch #73
    /// records the cost of.
    pub fn party_name(&self, p: &crate::Party) -> String {
        match p {
            // **By their name, not their id** (#983): an id is a prefix now.
            crate::Party::Human { human } => self
                .humans
                .iter()
                .find(|h| &h.id == human)
                .map(|h| h.display.clone())
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| human.0.clone()),
            crate::Party::Agent { instance } => self.shown(&instance.agent),
        }
    }

    /// **The name [`Self::rename`] keeps of `given` for `agent`**:
    /// [`crate::naming::name_kept_among`] this install's agents, so its own
    /// serial and any other agent's are out (#1299, #1301). A caller that
    /// compares a name with the one saved compares this.
    pub fn name_kept(&self, agent: &AgentId, given: &str) -> Option<String> {
        crate::naming::name_kept_among(
            &agent.0,
            given,
            self.instances.iter().map(|i| i.agent.0.as_str()),
        )
    }

    /// Give an agent a name, or `None` to go back to its number word. `false`
    /// when there is no such agent.
    ///
    /// **Never with a serial in it** (#1299, #1301): the serial is shown
    /// with every name, so a name that carries it would show it twice, and
    /// one that carries another agent's reads as that agent. This is the one
    /// place a name is written, and it keeps [`Self::name_kept`]: the
    /// serials out, and a name that was nothing but a serial is the number
    /// word again.
    pub fn rename(&mut self, agent: &AgentId, name: Option<String>) -> bool {
        let kept = name.and_then(|n| self.name_kept(agent, &n));
        match self.instances.iter_mut().find(|i| i.agent == *agent) {
            Some(i) => {
                i.name = kept;
                true
            }
            None => false,
        }
    }

    /// **Take the serials out of every name written with one** (#1299's
    /// migration, and #1301's): a name given before [`Self::rename`] took
    /// them out, such as `j3 - Bob`, which now shows as `Bob - j3`, or `Bob -
    /// j2` on j3, which showed as `Bob - j2 - j3`. `true` when a name
    /// changed, so the caller saves once; a second call changes nothing.
    pub fn without_serials(&mut self) -> bool {
        let changes: Vec<(usize, Option<String>)> = self
            .instances
            .iter()
            .enumerate()
            .filter_map(|(at, i)| {
                let n = i.name.as_deref()?;
                let kept = self.name_kept(&i.agent, n);
                (kept.as_deref() != Some(n)).then_some((at, kept))
            })
            .collect();
        for (at, kept) in &changes {
            self.instances[*at].name = kept.clone();
        }
        !changes.is_empty()
    }

    /// **The instance an address the harness itself RECORDED names** (#655):
    /// an agent's address inside a one-to-one's conversation id, in a
    /// memory's audience, or on a line written before lines carried a key.
    /// Never a live sender or member: those are recognised by the key their
    /// account signs with ([`Self::instance_by_key`]), since any key can
    /// carry an agent's address.
    pub fn instance_by_recorded_address(&self, addr: &str) -> Option<&Instance> {
        let a = addr.trim().to_lowercase();
        if a.is_empty() {
            return None;
        }
        self.instances
            .iter()
            .find(|i| i.address.trim().to_lowercase() == a)
    }

    /// **This install's agent whose account signs with this key** (#655,
    /// D7). No key, or one no instance has, is no agent here.
    pub fn instance_by_key(&self, fingerprint: Option<&str>) -> Option<&Instance> {
        let f = normal_fp(fingerprint?);
        if f.is_empty() {
            return None;
        }
        self.instances
            .iter()
            .find(|i| i.key.as_deref().is_some_and(|k| normal_fp(k) == f))
    }

    /// **The visitor record for this key in this group** (#971 §2): their
    /// key identifies them there, and nowhere else.
    pub fn visitor_of(&self, fingerprint: Option<&str>, group: &str) -> Option<&Visitor> {
        let f = normal_fp(fingerprint?);
        if f.is_empty() || group.is_empty() {
            return None;
        }
        self.visitors
            .iter()
            .find(|v| v.group == group && normal_fp(&v.key) == f)
    }

    /// **A visitor record with this key, in any group** (#971 §2): for a
    /// registry already narrowed to one room's visitors, as a turn's is.
    pub fn visitor_by_key(&self, fingerprint: Option<&str>) -> Option<&Visitor> {
        let f = normal_fp(fingerprint?);
        if f.is_empty() {
            return None;
        }
        self.visitors.iter().find(|v| normal_fp(&v.key) == f)
    }

    /// **Whether this key is known in `group`** (#971 §2): a person's or one
    /// of this install's agents' anywhere, a visitor's in their own group
    /// only. What "unidentified" is the opposite of.
    pub fn known_in(&self, fingerprint: Option<&str>, group: Option<&str>) -> bool {
        self.human_by_key(fingerprint).is_some()
            || self.instance_by_key(fingerprint).is_some()
            || group.is_some_and(|g| self.visitor_of(fingerprint, g).is_some())
    }

    /// **Record a visitor** (#971 §2). Refused for an empty key, for a key
    /// that is a person's or one of this install's agents' -- they are no
    /// visitor anywhere -- and for one already a visitor of that group. One
    /// key may be a visitor of several groups, a record for each.
    pub fn add_visitor(&mut self, v: Visitor) -> anyhow::Result<()> {
        if normal_fp(&v.key).is_empty() {
            anyhow::bail!("they have no key");
        }
        if let Some(h) = self.human_by_key(Some(&v.key)) {
            anyhow::bail!("that key is {}'s", h.display);
        }
        if let Some(i) = self.instance_by_key(Some(&v.key)) {
            anyhow::bail!("that key is {}'s, an agent here", i.key());
        }
        if self.visitor_of(Some(&v.key), &v.group).is_some() {
            anyhow::bail!("they're already a visitor there");
        }
        self.visitors.push(v);
        Ok(())
    }

    /// **Their record in `group` dropped**: they left it. Their visits to
    /// other groups go on. `true` when there was one.
    pub fn drop_visitor(&mut self, key: &str, group: &str) -> bool {
        let f = normal_fp(key);
        let before = self.visitors.len();
        self.visitors
            .retain(|v| !(v.group == group && normal_fp(&v.key) == f));
        self.visitors.len() != before
    }

    /// **Every record of this key dropped**: they joined as a resident, a
    /// person everywhere. The records that were dropped.
    pub fn drop_visitors_with_key(&mut self, key: &str) -> Vec<Visitor> {
        let f = normal_fp(key);
        let (gone, kept): (Vec<Visitor>, Vec<Visitor>) = std::mem::take(&mut self.visitors)
            .into_iter()
            .partition(|v| normal_fp(&v.key) == f);
        self.visitors = kept;
        gone
    }

    /// **Set an instance's kind** (#971 PR 3a): only when it is made.
    pub fn set_instance_kind(&mut self, key: &InstanceKey, kind: AgentKind) {
        if let Some(i) = self.instances.iter_mut().find(|i| &i.key() == key) {
            i.kind = kind;
        }
    }

    /// **Whether `key` is held to an envoy's limits** (#971 §4.2): an envoy,
    /// or a kind this build doesn't know. An instance that isn't here isn't
    /// one.
    pub fn is_envoy(&self, key: &InstanceKey) -> bool {
        self.instances
            .iter()
            .any(|i| &i.key() == key && i.kind.restricted())
    }

    /// **Record the key an instance's account signs with** (#655, D7), read
    /// from that account; `true` when it changed. An agent's own account is
    /// the authority for its key, so this replaces whatever was there.
    pub fn set_instance_key(&mut self, instance: &InstanceKey, fingerprint: &str) -> bool {
        let f = normal_fp(fingerprint);
        match self.instances.iter_mut().find(|i| i.key() == *instance) {
            Some(i) if !f.is_empty() && i.key.as_deref() != Some(f.as_str()) => {
                i.key = Some(f);
                true
            }
            _ => false,
        }
    }

    pub fn instances_of(&self, human: &HumanId) -> Vec<&Instance> {
        self.instances
            .iter()
            .filter(|i| &i.human == human)
            .collect()
    }

    /// This person's serial prefix, deriving one if the registry predates the
    /// field. Derived rather than stored is a fallback, not the rule — see
    /// [`Human::prefix`].
    pub fn prefix_of(&self, human: &HumanId) -> String {
        let Some(h) = self.humans.iter().find(|h| &h.id == human) else {
            return crate::naming::prefix(&human.0, &[]);
        };
        if !h.prefix.is_empty() {
            return h.prefix.clone();
        }
        let taken: Vec<&str> = self
            .humans
            .iter()
            .filter(|o| o.id != h.id)
            .map(|o| o.prefix.as_str())
            .filter(|p| !p.is_empty())
            .collect();
        crate::naming::prefix(
            if h.display.trim().is_empty() {
                &h.id.0
            } else {
                &h.display
            },
            &taken,
        )
    }

    /// The agent that speaks to this person when no particular one is
    /// indicated — a task moving, a provisioning failure, anything the harness
    /// must put in front of them.
    ///
    /// **Their longest-standing agent**, which is registry order because that
    /// is creation order. Not a designated role: there is no chief of staff and
    /// no agent is special. It has to be *some* agent, deterministically, and
    /// "the one they have had longest" is the choice that stays stable across
    /// restarts, does not depend on parsing a serial, and survives an agent
    /// that was given a chosen name instead of one.
    ///
    /// Pairs with the rule that a person cannot delete their last agent: this
    /// returns `None` only for a person who has none at all.
    pub fn first_agent_of(&self, human: &HumanId) -> Option<&Instance> {
        self.instances.iter().find(|i| &i.human == human)
    }

    /// **A prefix nobody has, for a new person called `name`** (#983),
    /// which is also their id: free of every person's prefix AND id, and of
    /// `also_taken` (what open invites hold). Skipping ids keeps a new
    /// person's two equal beside an older person whose id was made from
    /// their name: a new Alice beside an Al whose id is `al` gets `ali`.
    pub fn free_prefix(&self, name: &str, also_taken: &[&str]) -> String {
        let mut taken: Vec<String> = Vec::new();
        for h in &self.humans {
            taken.push(self.prefix_of(&h.id));
            taken.push(h.id.0.clone());
        }
        taken.extend(also_taken.iter().map(|s| s.to_string()));
        let refs: Vec<&str> = taken.iter().map(String::as_str).collect();
        crate::naming::prefix(name, &refs)
    }

    /// **Register a new person, whose id is their prefix** (#983): never
    /// made from their name, and never folded into anybody already here.
    /// Who someone is, is their key, which a caller checks first.
    pub fn add_person(&mut self, display: &str, addr: &str) -> HumanId {
        let prefix = self.free_prefix(display, &[]);
        let hid = HumanId(prefix.clone());
        // The first person to register runs the install, as in `add_human`.
        if self.operator.is_none() && self.humans.is_empty() {
            self.operator = Some(hid.clone());
        }
        self.humans.push(Human {
            id: hid.clone(),
            display: display.to_string(),
            joined_at: None,
            prefix,
            addresses: if addr.is_empty() {
                vec![]
            } else {
                vec![addr.to_string()]
            },
            fingerprints: vec![],
            rest: Default::default(),
        });
        hid
    }

    pub fn add_human(&mut self, id: &str, display: &str, addr: &str) -> HumanId {
        let hid = HumanId(id.to_string());
        // **The first person to register runs the install.** Recorded here
        // rather than inferred later, because once a second person exists
        // "the first human" is a fact about registry order and not about a
        // role. Never moved afterwards: admitting somebody does not hand them
        // the install.
        //
        // **`humans.is_empty()`, not "this one is new".** MEASURED on the live
        // rig, 2026-09-20: the condition used to be `operator.is_none() && this
        // person is not already here`, and on an install pitched before this
        // field existed the stored value IS none -- so `vilago admit --dev
        // "Sam"` recorded Sam as the operator of an install Sam had just been
        // admitted to. Every install in production today predates the field,
        // so admitting anybody would have handed them the install. Reading it
        // back falls through to `humans.first()` and is right; writing it down
        // for a newcomer is not.
        if self.operator.is_none() && self.humans.is_empty() {
            self.operator = Some(hid.clone());
        }
        if let Some(h) = self.humans.iter_mut().find(|h| h.id == hid) {
            if !addr.is_empty() && !h.addresses.iter().any(|x| x == addr) {
                h.addresses.push(addr.to_string());
            }
        } else {
            // Computed before the push: it has to see everyone else's.
            let taken: Vec<String> = self.humans.iter().map(|h| h.prefix.clone()).collect();
            let refs: Vec<&str> = taken.iter().map(String::as_str).collect();
            let prefix = crate::naming::prefix(
                if display.trim().is_empty() {
                    id
                } else {
                    display
                },
                &refs,
            );
            self.humans.push(Human {
                id: hid.clone(),
                display: display.to_string(),
                joined_at: None,
                prefix,
                addresses: if addr.is_empty() {
                    vec![]
                } else {
                    vec![addr.to_string()]
                },
                // Learned when the person is first resolved -- at pairing, or
                // from an address we already trusted. See Human::fingerprints.
                fingerprints: vec![],
                rest: Default::default(),
            });
        }
        hid
    }

    /// **Register a person an invite named** (#686), with the id and prefix
    /// the invite fixed when it was made, and the key and address the
    /// handshake brought.
    ///
    /// **Refuses rather than merges.** [`Self::add_human`] folds a known id
    /// into the person who has it and works out its own prefix, which is how
    /// a newcomer whose profile said "Yuki" became Yuki. Here an id, a prefix or
    /// a key somebody already has is an error, and nobody is added. Never the
    /// operator: they exist before anybody can be invited. `at` is when the
    /// handshake completed, which the People list shows (#966).
    pub fn add_invited(
        &mut self,
        id: &HumanId,
        display: &str,
        prefix: &str,
        address: &str,
        key: &str,
        at: u64,
    ) -> anyhow::Result<()> {
        if self.humans.is_empty() {
            anyhow::bail!("nobody runs this install, so nobody can have invited {display}");
        }
        if self.humans.iter().any(|h| &h.id == id) {
            anyhow::bail!("{:?} is already somebody's id", id.0);
        }
        if self.humans.iter().any(|h| self.prefix_of(&h.id) == prefix) {
            anyhow::bail!("{prefix:?} is already somebody's prefix");
        }
        let fp = normal_fp(key);
        if fp.is_empty() {
            anyhow::bail!("the person who joined has no key");
        }
        if let Some(other) = self.human_by_fingerprint(&fp) {
            anyhow::bail!("that key is {}'s", other.id.0);
        }
        self.humans.push(Human {
            id: id.clone(),
            display: display.to_string(),
            prefix: prefix.to_string(),
            addresses: if address.trim().is_empty() {
                vec![]
            } else {
                vec![address.trim().to_string()]
            },
            fingerprints: vec![fp],
            joined_at: Some(at),
            rest: Default::default(),
        });
        Ok(())
    }

    /// **An agent's seat**: its one-to-one with its own person, by the
    /// agent's address and their first. `None` when either is unknown.
    pub fn seat_of(&self, key: &InstanceKey) -> Option<ConvId> {
        let inst = self.instances.iter().find(|i| i.key() == *key)?;
        let human = self.humans.iter().find(|h| h.id == inst.human)?;
        let theirs = human.addresses.first()?;
        Some(ConvId::direct(&inst.address, theirs))
    }

    pub fn add_instance(&mut self, human: &HumanId, agent: &str, account: u32, address: &str) {
        let inst = Instance {
            human: human.clone(),
            agent: AgentId(agent.into()),
            account,
            address: address.to_string(),
            name: None,
            key: None,
            kind: AgentKind::Agent,
            paused_at: None,
            former_name: None,
            notice_due: false,
            rest: Default::default(),
        };
        if !self.instances.iter().any(|i| i.key() == inst.key()) {
            self.raise_serials_given(&inst.agent.0);
            self.instances.push(inst);
        }
    }

    /// **The name `human`'s next agent is given** (#2222): the first on
    /// [`crate::naming::LIST`] that none of their agents is called now,
    /// ASCII case aside and by the name part, never the serial. `None` once
    /// all hundred are in use, and the number word carries on.
    pub fn list_name_for(&self, human: &HumanId) -> Option<&'static str> {
        let names: Vec<String> = self
            .instances
            .iter()
            .filter(|i| &i.human == human)
            .map(|i| self.name_of(&i.agent))
            .collect();
        crate::naming::next_list_name(names.iter().map(String::as_str))
    }

    /// **Store a list name for an agent just made** (#2222), as if its
    /// person had given it: stored, so that changing the list never renames
    /// anybody. Only an ordinary agent with no name; an envoy's name follows
    /// its group. The name given, or `None` when nothing was.
    pub fn give_list_name(&mut self, key: &InstanceKey) -> Option<String> {
        let at = self
            .instances
            .iter()
            .position(|i| i.key() == *key && i.name.is_none() && i.kind.is_agent())?;
        let name = self.list_name_for(&key.human)?;
        self.instances[at].name = Some(name.to_string());
        Some(name.to_string())
    }

    /// **The one-time rename of every agent that still has a default name**
    /// (#2222; the owner, 20 Dec 2026): per person, the oldest first (by
    /// serial number), each the next unused list name. Only an ordinary
    /// agent with no stored name whose serial gives a number word; one its
    /// person named is never touched.
    ///
    /// **Once**: [`Self::renamed_defaults_at`] is set when it runs, and
    /// nothing runs after it, so a restart, a rollback or a longer list
    /// renames nobody. Each agent keeps what it was called
    /// ([`Instance::former_name`]) and is owed a notice. What it did, as
    /// `(who, was, is now)`, for the caller to save and log.
    pub fn rename_defaults(&mut self, now: u64) -> Vec<(InstanceKey, String, String)> {
        if self.renamed_defaults_at.is_some() {
            return Vec::new();
        }
        let mut people: Vec<HumanId> = Vec::new();
        for i in &self.instances {
            if !people.contains(&i.human) {
                people.push(i.human.clone());
            }
        }
        let mut done = Vec::new();
        for person in people {
            let mut agents: Vec<(u32, usize)> = self
                .instances
                .iter()
                .enumerate()
                .filter(|(_, i)| {
                    i.human == person
                        && i.name.is_none()
                        && i.kind.is_agent()
                        && crate::naming::word_for(&i.agent.0).is_some()
                })
                .filter_map(|(at, i)| Some((crate::naming::number(&i.agent.0)?, at)))
                .collect();
            agents.sort();
            for (_, at) in agents {
                let Some(name) = self.list_name_for(&person) else {
                    break;
                };
                let was = self.name_of(&self.instances[at].agent);
                let inst = &mut self.instances[at];
                inst.name = Some(name.to_string());
                inst.former_name = Some(was.clone());
                inst.notice_due = true;
                done.push((inst.key(), was, name.to_string()));
            }
        }
        self.renamed_defaults_at = Some(now);
        done
    }

    /// **Who is owed the one line about their agent's rename** (#2222), with
    /// the name it had.
    pub fn notices_due(&self) -> Vec<(InstanceKey, String)> {
        self.instances
            .iter()
            .filter(|i| i.notice_due)
            .filter_map(|i| Some((i.key(), i.former_name.clone()?)))
            .collect()
    }

    /// **That line was sent** (#2222): it is never owed again, and the old
    /// name is forgotten with it (#2299).
    pub fn notice_told(&mut self, key: &InstanceKey) {
        if let Some(i) = self.instances.iter_mut().find(|i| i.key() == *key) {
            i.notice_due = false;
            i.former_name = None;
        }
    }

    /// **Forget every old name whose notice is not owed** (#2299): what an
    /// install whose people were told before this keeps in `former_name`.
    /// `true` when one was dropped, so the caller saves once; a second call
    /// changes nothing.
    pub fn forget_told_old_names(&mut self) -> bool {
        let mut dropped = false;
        for i in self.instances.iter_mut().filter(|i| !i.notice_due) {
            dropped |= i.former_name.take().is_some();
        }
        dropped
    }

    /// **Note that `serial` has been given** (#2214): the mark for its
    /// prefix is raised to its number, never lowered. A serial that is not a
    /// prefix and a number (a hand-made name) changes nothing.
    pub fn raise_serials_given(&mut self, serial: &str) {
        let digits = serial.len() - serial.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let (prefix, n) = serial.split_at(serial.len() - digits);
        let Ok(n) = n.parse::<u32>() else { return };
        if prefix.is_empty() {
            return;
        }
        let at = self.serials_given.entry(prefix.to_string()).or_insert(0);
        *at = (*at).max(n);
    }

    /// **Fill in the marks an install without them has** (#2214): the
    /// registry's own serials and every `extra` one -- the serial-named
    /// folders still under `h/<person>/` and `removed/<person>/`, which
    /// remember an agent the registry has lost. `true` when a mark rose, so
    /// the caller saves once; a second call changes nothing.
    pub fn seed_serials_given(&mut self, extra: impl IntoIterator<Item = String>) -> bool {
        let before = self.serials_given.clone();
        let own: Vec<String> = self.instances.iter().map(|i| i.agent.0.clone()).collect();
        for s in own.iter().cloned().chain(extra) {
            self.raise_serials_given(&s);
        }
        self.serials_given != before
    }

    /// **The next number for `prefix`** (#2214): one past the highest of the
    /// registry's, the mark and `also` -- serials something else still
    /// remembers, such as an existing folder. Never one already given.
    pub fn next_serial_number(&self, prefix: &str, also: impl IntoIterator<Item = String>) -> u32 {
        let taken: Vec<String> = self
            .instances
            .iter()
            .map(|i| i.agent.0.clone())
            .chain(also)
            .collect();
        let marked = self.serials_given.get(prefix).copied().unwrap_or(0);
        crate::naming::next_number(prefix, &taken).max(marked + 1)
    }

    /// **Pause `key`** at `now`, or `false` when there is no such agent or
    /// it is paused already (a second pause keeps the first's time).
    pub fn pause(&mut self, key: &InstanceKey, now: u64) -> bool {
        match self.instances.iter_mut().find(|i| i.key() == *key) {
            Some(i) if i.paused_at.is_none() => {
                i.paused_at = Some(now);
                true
            }
            _ => false,
        }
    }

    /// **Resume `key`**: `false` when there is no such agent or it was not
    /// paused.
    pub fn resume(&mut self, key: &InstanceKey) -> bool {
        match self.instances.iter_mut().find(|i| i.key() == *key) {
            Some(i) if i.paused_at.is_some() => {
                i.paused_at = None;
                true
            }
            _ => false,
        }
    }

    /// **Whether `key` is paused** (#2214). An agent that is not here is
    /// not.
    pub fn is_paused(&self, key: &InstanceKey) -> bool {
        self.instances
            .iter()
            .any(|i| &i.key() == key && i.paused_at.is_some())
    }

    /// **Whether the agent on `account` is paused** (#2214).
    pub fn account_is_paused(&self, account: u32) -> bool {
        self.instances
            .iter()
            .any(|i| i.account == account && i.paused_at.is_some())
    }

    /// **Take `key` out of the registry** (#2214), keeping the high-water
    /// mark. Gives the instance back, or `None` when there was none.
    pub fn remove_instance(&mut self, key: &InstanceKey) -> Option<Instance> {
        let at = self.instances.iter().position(|i| i.key() == *key)?;
        self.raise_serials_given(&key.agent.0);
        Some(self.instances.remove(at))
    }

    /// Each person's name as the room renders it, **disambiguated**.
    ///
    /// Two people called Yuki would otherwise render as one speaker, so a colliding
    /// display gets its id suffixed: `Yuki (yuki2)`.
    ///
    /// Extracted because three things now need the same answer -- the preamble's
    /// `human`, the transcript's speaker labels, and whose each agent is, in
    /// colleagues' introductions and the profile note. A second copy of this rule
    /// is how one of them starts
    /// disagreeing with the others, which is the defect `known_names` itself was
    /// written to fix.
    pub fn human_names(&self) -> std::collections::BTreeMap<HumanId, String> {
        let mut seen: std::collections::BTreeMap<&str, usize> = Default::default();
        for h in &self.humans {
            *seen.entry(h.display.as_str()).or_default() += 1;
        }
        self.humans
            .iter()
            .map(|h| {
                let name = if seen.get(h.display.as_str()).copied().unwrap_or(0) > 1 {
                    format!("{} ({})", h.display, h.id.0)
                } else {
                    h.display.clone()
                };
                (h.id.clone(), name)
            })
            .collect()
    }

    /// A person's name as the room renders it, disambiguated.
    ///
    /// **One function because three fields need the same answer**: the preamble's
    /// `human`, and — since #124 — the agent's own name and its peers', both of
    /// which now say whose they are. `known_names` suffixes a colliding display
    /// ("Yuki (yuki2)") so two people cannot render as one speaker, and a second
    /// copy of this lookup is how one of the three starts disagreeing.
    pub fn owner_of(&self, human: &HumanId) -> String {
        // **By id, not via their first address.** The old lookup went out through
        // `known_names` and back by address, which answers nothing for a person
        // whose addresses are empty -- and a registry written before addresses
        // accumulated has exactly that.
        self.human_names()
            .get(human)
            .cloned()
            .unwrap_or_else(|| human.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Each person's name as the room renders it** (#1641, from the
    /// harness's `prompt` and `reviews`): two called Yuki are told apart by
    /// their ids, and somebody not here is their id.
    #[test]
    fn equal_names_are_told_apart_and_nobody_here_is_their_id() {
        let mut r = Registry::default();
        let yuki = r.add_person("Yuki", "yuki@x");
        let other = r.add_person("Yuki", "yuki2@x");
        let sam = r.add_person("Sam", "sam@x");
        assert_eq!(r.owner_of(&yuki), format!("Yuki ({})", yuki.0));
        assert_eq!(r.owner_of(&other), format!("Yuki ({})", other.0));
        assert_eq!(r.owner_of(&sam), "Sam");
        assert_eq!(r.owner_of(&HumanId("x".into())), "x");
        assert_eq!(r.human_names().len(), 3);
    }

    /// **A new person's id is their prefix** (#983), free of every prefix
    /// AND every id: Alice beside an Al whose id is `al` gets `ali`; what an
    /// open invite holds is skipped too.
    #[test]
    fn a_new_persons_id_is_a_prefix_nobody_has_as_a_prefix_or_an_id() {
        let mut r = Registry::default();
        r.add_human("al", "Al", "al@x");
        let alice = r.add_person("Alice", "alice@x");
        assert_eq!(alice, HumanId("ali".into()));
        assert_eq!(r.prefix_of(&alice), "ali");
        let adrian = r.add_person("Adrian", "adrian@x");
        assert_eq!(
            (adrian.0.as_str(), r.prefix_of(&adrian).as_str()),
            ("ad", "ad")
        );
        assert_eq!(r.free_prefix("Andrew", &["an"]), "and");
    }

    /// **A person's party is named by their name** (#983, the final review's
    /// I4): an id is a prefix now, and "assigned to j" says nothing.
    #[test]
    fn a_persons_party_name_is_their_name_not_their_id() {
        let mut r = Registry::default();
        let yuki = r.add_person("Yuki", "yuki@x");
        assert_eq!(r.party_name(&crate::Party::Human { human: yuki }), "Yuki");
        assert_eq!(
            r.party_name(&crate::Party::Human {
                human: HumanId("x".into())
            }),
            "x",
            "nobody here: the id"
        );
    }

    /// **The first person added runs the install, and the same name again
    /// is a second person** (#983): never folded into the first by name.
    #[test]
    fn a_second_person_with_the_same_name_is_a_second_person() {
        let mut r = Registry::default();
        let yuki = r.add_person("Yuki", "yuki@x");
        assert_eq!(yuki.0, "y");
        assert!(r.is_operator(&yuki));
        let other = r.add_person("Yuki", "yuki2@x");
        assert_eq!(other.0, "yu");
        assert!(!r.is_operator(&other));
        assert_eq!(r.humans.len(), 2);
    }

    /// **What a newer build wrote is written back by this one** (#676): a
    /// field this build does not know, at the registry's level, a person's and
    /// an agent's, is kept through a read and a write. An older build dropped
    /// it -- across #655, every recorded key.
    #[test]
    fn fields_this_build_does_not_know_are_written_back() {
        let written = serde_json::json!({
            "humans": [{"id": "yuki", "display": "Yuki", "prefix": "j",
                        "addresses": ["yuki@x"], "fingerprints": ["A0"],
                        "from_later": {"kept": 1}}],
            "instances": [{"human": "yuki", "agent": "j1", "account": 1, "address": "j1@x",
                           "also_later": "kept too"}],
            "registry_later": [1, 2, 3]
        });
        let r: Registry = serde_json::from_value(written.clone()).unwrap();
        assert_eq!(r.humans[0].fingerprints, vec!["A0".to_string()]);
        let back = serde_json::to_value(&r).unwrap();
        assert_eq!(
            back["humans"][0]["from_later"],
            written["humans"][0]["from_later"]
        );
        assert_eq!(back["instances"][0]["also_later"], "kept too");
        assert_eq!(back["registry_later"], written["registry_later"]);
        // And nothing extra when there is nothing to keep.
        let plain = serde_json::to_value(reg()).unwrap();
        assert!(plain.get("rest").is_none(), "{plain}");
    }

    /// **An invited person is registered with when they joined** (#966, LLD
    /// §14), and only they: the founder joined nobody's install. Written
    /// only when known, and read back.
    #[test]
    fn an_invited_person_is_registered_with_when_they_joined() {
        let mut r = Registry::default();
        r.add_human("yuki", "Yuki", "yuki@x");
        let oswald = HumanId("oswald".into());
        r.add_invited(
            &oswald,
            "Oswald",
            "o",
            "o@x",
            &"B".repeat(40),
            1_790_000_000,
        )
        .unwrap();
        assert_eq!(r.humans[1].joined_at, Some(1_790_000_000));
        assert_eq!(r.humans[0].joined_at, None, "the founder");
        let v = serde_json::to_value(&r).unwrap();
        assert!(v["humans"][0].get("joined_at").is_none(), "{v}");
        assert_eq!(v["humans"][1]["joined_at"], 1_790_000_000);
        let back: Registry = serde_json::from_value(v).unwrap();
        assert_eq!(back.humans[1].joined_at, Some(1_790_000_000));
    }

    /// **An invited person is added as the invite fixed them, or not at
    /// all** (#686): never merged into somebody who has the id, the prefix
    /// or the key, and never the operator.
    #[test]
    fn an_invited_person_is_added_as_invited_or_refused() {
        let (yukis, oswalds) = ("A".repeat(40), "B".repeat(40));
        let oswald = HumanId("oswald".into());
        let mut r = Registry::default();
        assert!(
            r.add_invited(&oswald, "Oswald", "o", "o@x", &oswalds, 1)
                .is_err(),
            "nobody runs it"
        );
        r.add_human("yuki", "Yuki", "yuki@x");
        assert!(r.note_key(&HumanId("yuki".into()), &yukis, "yuki@x"));
        for (id, prefix, key, why) in [
            ("yuki", "o", oswalds.as_str(), "Yuki's id"),
            ("oswald", "y", oswalds.as_str(), "Yuki's prefix"),
            ("oswald", "o", yukis.as_str(), "Yuki's key"),
            ("oswald", "o", "", "no key"),
        ] {
            assert!(
                r.add_invited(&HumanId(id.into()), "Oswald", prefix, "o@x", key, 1)
                    .is_err(),
                "{why}"
            );
        }
        assert_eq!(r.humans.len(), 1);
        r.add_invited(&oswald, "Oswald", "o", "o@x", &oswalds, 1)
            .unwrap();
        let o = r.humans.iter().find(|h| h.id == oswald).unwrap();
        assert_eq!((o.display.as_str(), o.prefix.as_str()), ("Oswald", "o"));
        assert_eq!(r.human_by_key(Some(&oswalds)).map(|h| &h.id), Some(&oswald));
        assert!(r.is_operator(&HumanId("yuki".into())), "Yuki still runs it");
        assert!(r
            .add_invited(&oswald, "Oswald", "o", "o@x", &oswalds, 1)
            .is_err());
    }

    fn reg() -> Registry {
        crate::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .agent("j2")
            .build()
    }

    #[test]
    fn it_answers_which_human_not_merely_whether_owner() {
        // The #67 distinction. A boolean cannot answer this.
        let r = reg();
        assert_eq!(
            r.person_by_recorded_address("yuki@x").unwrap().id,
            HumanId("yuki".into())
        );
        assert!(r.person_by_recorded_address("stranger@y").is_none());
    }

    #[test]
    fn address_matching_ignores_case_and_surrounding_space() {
        let r = reg();
        assert!(r.person_by_recorded_address(" YUKI@X ").is_some());
    }

    #[test]
    fn an_empty_address_matches_nobody() {
        // A blank address must never resolve to a person: it is what an
        // unresolved sender looks like, and matching would authorise it.
        let r = reg();
        assert!(r.person_by_recorded_address("").is_none());
        assert!(!r.is_owner_by_key(Some(""), &InstanceKey::new("yuki", "j2")));
    }

    #[test]
    fn ownership_is_relative_to_an_instance() {
        let mut r = reg();
        r.note_key(&HumanId("yuki".into()), "AAAA", "yuki@x");
        let sam = r.add_human("sam", "Sam", "sam@y");
        r.add_instance(&sam, "j2", 3, "samscout@y");
        // Same definition, two humans, two instances -- and Yuki does not own Sam's.
        assert!(r.is_owner_by_key(Some("AAAA"), &InstanceKey::new("yuki", "j2")));
        assert!(!r.is_owner_by_key(Some("AAAA"), &InstanceKey::new("sam", "j2")));
    }

    #[test]
    fn the_agent_that_speaks_to_a_person_is_their_longest_standing_one() {
        // No role decides this. It has to be SOME agent, deterministically, and
        // creation order is the choice that stays stable across restarts and
        // does not depend on parsing a serial.
        let r = reg();
        let yuki = HumanId("yuki".into());
        assert_eq!(
            r.first_agent_of(&yuki).unwrap().agent,
            AgentId("j1".into()),
            "the first one registered, not a designated one"
        );
        assert_eq!(r.instances_of(&yuki).len(), 2);
    }

    #[test]
    fn a_person_with_no_agents_has_nobody_to_speak_to_them() {
        // The only case that returns None, which is what the rule "you cannot
        // delete your last agent" exists to keep from happening.
        let mut r = Registry::default();
        r.add_human("nobody", "Nobody", "n@x");
        assert!(r.first_agent_of(&HumanId("nobody".into())).is_none());
    }

    #[test]
    fn one_humans_agents_do_not_answer_for_another() {
        let mut r = reg();
        let sam_id = r.add_human("sam", "Sam", "sam@y");
        r.add_instance(&sam_id, "j2", 3, "samscout@y");
        let sam = r.first_agent_of(&HumanId("sam".into())).unwrap();
        assert_eq!(sam.human, HumanId("sam".into()));
        assert_ne!(
            sam.account,
            r.first_agent_of(&HumanId("yuki".into())).unwrap().account
        );
    }

    #[test]
    fn an_account_resolves_to_exactly_one_instance() {
        // The run loop reads this on every event: the account an event arrived
        // on says which instance it is for.
        let r = reg();
        assert_eq!(
            r.instance_for_account(2).unwrap().agent,
            AgentId("j2".into())
        );
        assert!(r.instance_for_account(99).is_none());
    }

    /// **Our own agents are recognised by the key their accounts sign with**
    /// (#655, D7). Every agent is a member of the group, so every agent
    /// receives every other agent's replies; without this, one reply reads as
    /// a new message to every other agent -- logged twice and answered, which
    /// with two agents is a loop. Another key carrying an agent's address is
    /// no agent of ours.
    #[test]
    fn our_own_agents_are_recognisable_by_their_key() {
        let mut r = reg();
        assert!(r.set_instance_key(&InstanceKey::new("yuki", "j2"), "d2d2 d2d2"));
        assert!(
            !r.set_instance_key(&InstanceKey::new("yuki", "j2"), "D2D2D2D2"),
            "unchanged"
        );
        assert_eq!(
            r.instance_by_key(Some("D2D2D2D2")).unwrap().agent,
            AgentId("j2".into())
        );
        assert!(r.instance_by_key(Some("E0E0E0E0")).is_none(), "another key");
        assert!(r.instance_by_key(None).is_none());
        assert_eq!(
            r.party_of(Some("d2d2d2d2")),
            Some(crate::Party::Agent {
                instance: InstanceKey::new("yuki", "j2")
            })
        );
        assert!(r.party_of(Some("E0E0E0E0")).is_none());
        // A recorded address still names it, for what the harness recorded.
        assert_eq!(
            r.instance_by_recorded_address("j2@x").unwrap().agent,
            AgentId("j2".into())
        );
        assert!(r.instance_by_recorded_address("yuki@x").is_none());
    }

    /// An instance with no key recorded is recognised by nobody, and one with
    /// no address swallows no recorded address.
    #[test]
    fn a_missing_key_or_address_is_not_one_of_our_agents() {
        let mut r = Registry::default();
        let h = r.add_human("yuki", "Yuki", "yuki@x");
        r.add_instance(&h, "ghost", 9, "");
        assert!(r.instance_by_recorded_address("").is_none());
        assert!(r.instance_by_key(Some("")).is_none());
    }

    #[test]
    fn adding_a_human_twice_merges_addresses_rather_than_duplicating() {
        let mut r = Registry::default();
        r.add_human("yuki", "Yuki", "yuki@x");
        r.add_human("yuki", "Yuki", "yuki@second");
        assert_eq!(r.humans.len(), 1);
        assert_eq!(r.humans[0].addresses.len(), 2);
        assert!(r.person_by_recorded_address("yuki@second").is_some());
    }
    #[test]
    fn a_person_survives_their_address_changing() {
        // dc-core rewrites a contact's address on EVERY inbound message
        // (receive_imf.rs: `UPDATE contacts SET addr=?`, unconditional), and
        // looks the contact up by fingerprint. So the key is the identity and
        // the address is metadata that follows it. Keyed on the address alone,
        // a person who moves becomes a stranger -- and their own agent starts
        // refusing them, because the owner check gates ADR 0001 §7.
        let mut r = Registry::default();
        let yuki = r.add_human("yuki", "Yuki", "old@chatmail.example");
        r.note_key(&yuki, "AAAA BBBB CCCC DDDD", "old@chatmail.example");
        let j2 = InstanceKey::new("yuki", "j2");

        // Same key, address dc-core has since rewritten.
        assert!(
            r.is_owner_by_key(Some("AAAABBBBCCCCDDDD"), &j2),
            "the key is the identity"
        );
        assert!(r
            .person_by_recorded_address("brand-new@chatmail.example")
            .is_none());
    }

    #[test]
    fn a_fingerprint_is_matched_however_it_is_spelled() {
        // dc-core renders fingerprints grouped for display. Two spellings of
        // one key must not read as two people.
        let mut r = Registry::default();
        let yuki = r.add_human("yuki", "Yuki", "a@x");
        r.note_key(&yuki, "aaaa bbbb cccc", "a@x");
        assert!(r.human_by_fingerprint("AAAABBBBCCCC").is_some());
        assert!(r.human_by_fingerprint("AAAA-BBBB-CCCC").is_some());
        assert!(r.human_by_fingerprint("AAAABBBBCCCD").is_none());
    }

    /// **An unknown key is nobody, whatever address it carries** (#655):
    /// another key under Yuki's own address is not Yuki. The address is not an
    /// argument here, so nothing can fall back to it.
    #[test]
    fn an_unknown_key_is_not_silently_accepted_as_the_owner() {
        let mut r = Registry::default();
        let yuki = r.add_human("yuki", "Yuki", "a@x");
        r.note_key(&yuki, "AAAA", "a@x");
        let j2 = InstanceKey::new("yuki", "j2");
        assert!(!r.is_owner_by_key(Some("BBBB"), &j2));
        assert!(r.human_by_key(Some("BBBB")).is_none());
        assert!(
            r.human_by_key(Some("aaaa")).is_some(),
            "the key, however spelled"
        );
    }

    /// **No key is nobody** (#655). This test used to assert the opposite --
    /// that an address recognised a person with no key recorded yet. Pairing
    /// now records the key, and the operator binds one for anybody else.
    #[test]
    fn an_address_alone_recognises_nobody() {
        let mut r = Registry::default();
        r.add_human("yuki", "Yuki", "a@x");
        let j2 = InstanceKey::new("yuki", "j2");
        assert!(!r.is_owner_by_key(None, &j2));
        assert!(r.human_by_key(None).is_none());
    }

    /// **A person's second key is never noted by itself** (#655): a person
    /// who has a key and is offered another -- `learn_keys`, a pairing -- is
    /// left as they are, address included. Only the operator adds one.
    #[test]
    fn a_second_key_is_not_noted_and_the_operator_binds_it() {
        let mut r = Registry::default();
        let yuki = r.add_human("yuki", "Yuki", "a@x");
        assert!(r.note_key(&yuki, "AAAA", "a@x"), "the first key");
        assert!(!r.note_key(&yuki, "BBBB", "b@x"), "a second key");
        assert_eq!(r.humans[0].fingerprints, ["AAAA"]);
        assert_eq!(r.humans[0].addresses, ["a@x"], "nor its address");

        let new_key = "0123456789ABCDEF0123456789ABCDEF01234567";
        assert!(r.bind_key(&yuki, new_key).unwrap(), "the operator binds it");
        assert!(!r.bind_key(&yuki, &new_key.to_lowercase()).unwrap(), "once");
        assert!(r.is_owner_by_key(Some(new_key), &InstanceKey::new("yuki", "j2")));
    }

    /// **`bind_key` refuses what is not a key, a key somebody else has, and
    /// nobody.**
    #[test]
    fn binding_refuses_a_non_key_another_persons_key_and_nobody() {
        let mut r = Registry::default();
        let yuki = r.add_human("yuki", "Yuki", "a@x");
        let sam = r.add_human("sam", "Sam", "s@x");
        let sams = "1111111111111111111111111111111111111111";
        r.bind_key(&sam, sams).unwrap();
        assert!(r.bind_key(&yuki, "AAAA").is_err(), "not 40 hex digits");
        assert!(r.bind_key(&yuki, sams).is_err(), "Sam's");
        assert!(r
            .bind_key(
                &HumanId("nobody".into()),
                "2222222222222222222222222222222222222222"
            )
            .is_err());
        assert!(r.humans[0].fingerprints.is_empty());
    }

    #[test]
    fn noting_a_key_reports_whether_anything_changed() {
        // The caller persists on a change; saying "changed" every time would
        // write state.json on every message.
        let mut r = Registry::default();
        let yuki = r.add_human("yuki", "Yuki", "a@x");
        assert!(r.note_key(&yuki, "AAAA", "a@x"), "the key is new");
        assert!(!r.note_key(&yuki, "aaaa", "a@x"), "same key, same address");
        assert!(
            r.note_key(&yuki, "AAAA", "b@x"),
            "a new address is worth keeping"
        );
    }

    /// **The first person to register runs the install**, and admitting
    /// somebody later does not hand it to them. Recorded rather than inferred:
    /// once two people exist, "the first human" is a fact about registry order.
    #[test]
    fn the_first_person_registered_is_the_operator_and_stays_so() {
        let mut r = Registry::default();
        let yuki = r.add_human("yuki", "Yuki", "yuki@x");
        assert_eq!(r.operator(), Some(&yuki));
        assert!(r.is_operator(&yuki));

        let sam = r.add_human("sam", "Sam", "sam@y");
        assert_eq!(r.operator(), Some(&yuki), "admitting Sam did not move it");
        assert!(!r.is_operator(&sam));
    }

    /// Adding the same person twice is a merge, not a re-registration, so it
    /// must not shuffle who runs the install either.
    #[test]
    fn re_adding_somebody_does_not_make_them_the_operator() {
        let mut r = Registry::default();
        r.add_human("yuki", "Yuki", "yuki@x");
        let sam = r.add_human("sam", "Sam", "sam@y");
        r.add_human("sam", "Sam", "sam@second");
        assert_eq!(r.operator(), Some(&HumanId("yuki".into())));
        assert!(!r.is_operator(&sam));
    }

    /// The live install's `state.json` has no `operator` field. Serde defaults
    /// it to `None` and the first human is derived, rather than the install
    /// suddenly having nobody who runs it. Same shape as `prefix`.
    #[test]
    fn a_registry_written_before_the_operator_field_still_answers() {
        let r: Registry = serde_json::from_str(
            r#"{"humans":[{"id":"yuki","display":"Yuki","prefix":"j","addresses":["yuki@x"]}],
                "instances":[]}"#,
        )
        .unwrap();
        assert!(r.operator.is_none(), "nothing was written");
        assert_eq!(
            r.operator(),
            Some(&HumanId("yuki".into())),
            "and the only human is derived"
        );
    }

    /// A recorded operator who is no longer in the registry must not leave the
    /// install with nobody running it -- a removal should not be able to strand
    /// the role.
    #[test]
    fn an_operator_who_is_gone_falls_back_rather_than_stranding() {
        let mut r = Registry::default();
        r.add_human("yuki", "Yuki", "yuki@x");
        r.add_human("sam", "Sam", "sam@y");
        r.humans.retain(|h| h.id.0 != "yuki");
        assert_eq!(r.operator(), Some(&HumanId("sam".into())));
    }

    #[test]
    fn two_people_cannot_share_a_prefix() {
        // The whole reason uniqueness lives in the prefix: Alice and Andrej both
        // start with A, and both of their first agents should still be number
        // one.
        let mut r = Registry::default();
        r.add_human("alice", "Alice", "a@x");
        r.add_human("andrej", "Andrej Karpathy", "ak@x");
        r.add_human("yuki", "Yuki", "j@x");
        let p: Vec<&str> = r.humans.iter().map(|h| h.prefix.as_str()).collect();
        assert_eq!(p, vec!["a", "ak", "y"]);
    }

    #[test]
    fn a_prefix_is_allocated_once_and_does_not_move_when_someone_joins() {
        // Recomputing would rename every agent Alice has the moment Andrej
        // arrives, and those names are in rooms and task rows already.
        let mut r = Registry::default();
        r.add_human("alice", "Alice", "a@x");
        let before = r.prefix_of(&HumanId("alice".into()));
        r.add_human("andrej", "Andrej Karpathy", "ak@x");
        assert_eq!(
            r.prefix_of(&HumanId("alice".into())),
            before,
            "still {before}"
        );
    }

    #[test]
    fn a_registry_written_before_prefixes_existed_still_answers() {
        // The live install's state.json has no prefix field. Serde defaults it
        // to empty and this derives one rather than handing back "".
        let mut r = Registry::default();
        r.add_human("yuki", "Yuki", "j@x");
        r.humans[0].prefix.clear();
        assert_eq!(r.prefix_of(&HumanId("yuki".into())), "y");
    }

    /// **Only an agent's one-to-one with its own person** (#627), by any
    /// address that person has written from. Not a group, not another
    /// person's one-to-one with the agent, not two agents', not another
    /// agent's, and not a `d:` id that is not a pair.
    #[test]
    fn only_an_agents_one_to_one_with_its_own_person_is_its_own() {
        let mut r = reg();
        let yuki = HumanId("yuki".into());
        r.add_human("yuki", "Yuki", "yuki@second");
        let sam = r.add_human("sam", "Sam", "sam@y");
        r.add_instance(&sam, "s1", 3, "s1@y");
        let j1 = InstanceKey {
            human: yuki,
            agent: AgentId("j1".into()),
        };
        let s1 = InstanceKey {
            human: sam,
            agent: AgentId("s1".into()),
        };
        assert!(r.is_own_one_to_one(&ConvId::direct("j1@x", "yuki@x"), &j1));
        assert!(
            r.is_own_one_to_one(&ConvId::direct("J1@x", "yuki@second"), &j1),
            "an address Yuki wrote from before, in any case"
        );
        assert!(r.is_own_one_to_one(&ConvId::direct("s1@y", "sam@y"), &s1));
        for (conv, why) in [
            (
                ConvId::direct("j1@x", "sam@y"),
                "Sam's one-to-one with Yuki's agent",
            ),
            (ConvId::direct("j1@x", "j2@x"), "two agents"),
            (ConvId::direct("j2@x", "yuki@x"), "another agent's"),
            (ConvId("grp-1".into()), "a group"),
            (ConvId("d:j1@x".into()), "not a pair"),
        ] {
            assert!(!r.is_own_one_to_one(&conv, &j1), "{why}: {}", conv.0);
        }
        assert!(
            !r.is_own_one_to_one(&ConvId::direct("s1@y", "yuki@x"), &s1),
            "Yuki's one-to-one with Sam's agent"
        );
    }

    /// **The one agent of a one-to-one** (#1068): this install's agent on
    /// one side, anybody but another agent on the other. Its lines there
    /// don't name it.
    #[test]
    fn a_one_to_one_has_one_agent_and_anything_else_none() {
        let mut r = reg();
        let sam = r.add_human("sam", "Sam", "sam@y");
        r.add_instance(&sam, "s1", 3, "s1@y");
        let of = |c: &ConvId| r.agent_of_one_to_one(c).map(|i| i.agent.0.clone());
        assert_eq!(of(&ConvId::direct("j1@x", "yuki@x")).as_deref(), Some("j1"));
        assert_eq!(
            of(&ConvId::direct("J1@x", "sam@y")).as_deref(),
            Some("j1"),
            "another person's, in any case"
        );
        assert_eq!(of(&ConvId::direct("s1@y", "new@z")).as_deref(), Some("s1"));
        for (conv, why) in [
            (ConvId::direct("j1@x", "j2@x"), "two agents"),
            (ConvId::direct("yuki@x", "sam@y"), "no agent"),
            (ConvId("grp-1".into()), "a group"),
            (
                ConvId::between(&HumanId("yuki".into()), &sam),
                "two people's tasks",
            ),
            (ConvId("d:j1@x".into()), "not a pair"),
        ] {
            assert_eq!(of(&conv), None, "{why}: {}", conv.0);
        }
    }
}

/// **Admitting somebody does not hand them the install.**
#[cfg(test)]
mod who_runs_this_install {
    use super::*;

    /// The case the live rig hit. An install pitched before the `operator`
    /// field existed has it stored as `None` while `humans` is already
    /// populated, and `vilago admit --dev "Sam"` recorded Sam as the operator
    /// of the install Sam had just been admitted to. Every install in
    /// production today is in that state, so this was not an edge case.
    #[test]
    fn a_registry_that_predates_the_field_does_not_give_it_to_the_newcomer() {
        let mut r = Registry::default();
        let first = r.add_human("rig-human", "Rig Human", "rig@x.example");
        // Exactly what a pre-#120 `state.json` deserialises to.
        r.operator = None;

        let second = r.add_human("sam", "Sam", "sam@x.example");
        assert_eq!(r.operator(), Some(&first), "admitting {second:?} moved it");
        assert!(r.is_operator(&first));
        assert!(!r.is_operator(&second));
    }

    /// And the ordinary case, or the fix would pass by never recording it: the
    /// first person to register does run the install, and it is written down
    /// rather than inferred.
    #[test]
    fn the_first_person_to_register_runs_it_and_it_is_recorded() {
        let mut r = Registry::default();
        let first = r.add_human("yuki", "Yuki", "yuki@x.example");
        assert_eq!(r.operator.as_ref(), Some(&first));
        r.add_human("sam", "Sam", "sam@x.example");
        assert_eq!(r.operator.as_ref(), Some(&first));
    }

    /// **A key followed to a new address** puts that address first and keeps
    /// the old; the same address, an unknown key, and another person's address
    /// change nothing.
    #[test]
    fn a_key_is_followed_to_the_address_it_now_carries() {
        let mut r = Registry::default();
        let yuki = r.add_human("yuki", "Yuki", "old@x.example");
        r.add_human("sam", "Sam", "sam@x.example");
        assert!(r.note_key(&yuki, "AAAA 1111", "old@x.example"));
        let sam = HumanId("sam".into());
        assert!(r.note_key(&sam, "BBBB2222", "sam@x.example"));

        assert_eq!(r.following("aaaa1111", "old@x.example"), Follow::Same);
        assert_eq!(r.follow_key("CCCC", "new@x.example"), Follow::NotAPerson);
        let moved = r.follow_key("aaaa1111", " New@x.example ");
        assert_eq!(
            moved,
            Follow::Moved {
                human: yuki.clone(),
                from: Some("old@x.example".into()),
                to: "New@x.example".into()
            }
        );
        assert_eq!(
            r.humans[0].addresses,
            ["New@x.example", "old@x.example"],
            "the new first, the old kept"
        );
        assert_eq!(
            r.person_by_recorded_address("new@x.example").map(|h| &h.id),
            Some(&yuki)
        );
        assert_eq!(r.follow_key("AAAA1111", "new@X.example"), Follow::Same);
        // Moving back puts the old one first again, once.
        r.follow_key("AAAA1111", "old@x.example");
        assert_eq!(r.humans[0].addresses, ["old@x.example", "New@x.example"]);

        let taken = r.follow_key("AAAA1111", "sam@x.example");
        assert_eq!(
            taken,
            Follow::TakenBy {
                human: yuki,
                by: sam,
                addr: "sam@x.example".into()
            }
        );
        assert_eq!(r.humans[0].addresses, ["old@x.example", "New@x.example"]);
        assert_eq!(r.humans[1].addresses, ["sam@x.example"]);
    }

    /// Re-registering the operator -- a second address for the same person --
    /// leaves it where it is.
    #[test]
    fn learning_another_address_for_the_operator_moves_nothing() {
        let mut r = Registry::default();
        let first = r.add_human("yuki", "Yuki", "yuki@x.example");
        r.add_human("sam", "Sam", "sam@x.example");
        r.add_human("yuki", "Yuki", "yuki@y.example");
        assert_eq!(r.operator(), Some(&first));
    }

    #[cfg(test)]
    mod an_agents_name {
        use super::*;

        fn one() -> (Registry, AgentId) {
            let mut r = Registry::default();
            let h = r.add_human("yuki", "Yuki", "yuki@x");
            r.add_instance(&h, "j3", 3, "j3@x");
            (r, AgentId("j3".into()))
        }

        /// The number word until its person names it; then the name, and the
        /// serial stays (owner, 2026-09-24), after it (Yuki, 2026-10-28).
        #[test]
        fn a_name_replaces_the_number_word_and_the_serial_stays() {
            let (mut r, j3) = one();
            assert_eq!(r.name_of(&j3), "Tri");
            assert_eq!(r.shown(&j3), "Tri - j3");
            assert!(r.rename(&j3, Some("Reviewer".into())));
            assert_eq!(r.name_of(&j3), "Reviewer");
            assert_eq!(r.shown(&j3), "Reviewer - j3");
            assert!(r.rename(&j3, None));
            assert_eq!(r.shown(&j3), "Tri - j3", "and back");
            assert!(
                !r.rename(&AgentId("j9".into()), Some("x".into())),
                "no such agent"
            );
        }

        /// **A rename can't put the serial in the name** (#1299), however a
        /// caller passes it: it would show twice.
        #[test]
        fn a_rename_takes_the_serial_out_of_the_name() {
            let (mut r, j3) = one();
            for typed in ["Bob - j3", "j3 - Bob", "Bob (j3)"] {
                assert!(r.rename(&j3, Some(typed.into())));
                assert_eq!(r.name_of(&j3), "Bob", "{typed:?}");
                assert_eq!(r.shown(&j3), "Bob - j3", "{typed:?}");
            }
            assert!(r.rename(&j3, Some("j3".into())));
            assert_eq!(r.instances[0].name, None, "the serial alone is no name");
            assert_eq!(r.shown(&j3), "Tri - j3");
        }

        /// **#1299's migration**: a name written with its serial before
        /// `rename` took it out loses it once, and the caller is told so it
        /// saves; the next load changes nothing.
        #[test]
        fn a_name_saved_with_its_serial_loses_it_once() {
            let (mut r, j3) = one();
            let h = r.instances[0].human.clone();
            r.add_instance(&h, "j4", 4, "j4@x");
            r.add_instance(&h, "j5", 5, "j5@x");
            r.instances[0].name = Some("j3 - Bob".into());
            r.instances[1].name = Some("Reviewer".into());
            r.instances[2].name = Some("j5".into());
            assert!(r.without_serials(), "something changed");
            assert_eq!(r.shown(&j3), "Bob - j3");
            assert_eq!(
                r.instances[1].name.as_deref(),
                Some("Reviewer"),
                "left alone"
            );
            assert_eq!(r.instances[2].name, None, "the number word again");
            assert!(!r.without_serials(), "nothing left to change");
        }

        /// **Nor another agent's serial** (#1301): saved before `given_name`
        /// refused it, `Bob - j2` on j3 showed as `Bob - j2 - j3`, which
        /// reads as j2. It goes once, the caller is told so it saves, a
        /// rename keeps the same, and `Code helper` stays a name beside an
        /// agent called `helper`.
        #[test]
        fn a_name_saved_with_another_agents_serial_loses_it_once() {
            let (mut r, j3) = one();
            let h = r.instances[0].human.clone();
            r.add_instance(&h, "j2", 2, "j2@x");
            r.add_instance(&h, "helper", 4, "helper@x");
            r.add_instance(&h, "j5", 5, "j5@x");
            r.add_instance(&h, "j6", 6, "j6@x");
            r.instances[0].name = Some("Bob - j2".into());
            r.instances[3].name = Some("Code helper".into());
            r.instances[4].name = Some("j2".into());
            assert!(r.without_serials(), "something changed");
            assert_eq!(r.shown(&j3), "Bob - j3");
            assert_eq!(r.instances[3].name.as_deref(), Some("Code helper"));
            assert_eq!(
                r.instances[4].name, None,
                "only j2's serial: the number word"
            );
            assert!(!r.without_serials(), "nothing left to change");
            assert!(r.rename(&j3, Some("Bob - j2".into())));
            assert_eq!(r.shown(&j3), "Bob - j3", "a rename keeps the same");
        }

        /// **What somebody wrote for an agent finds it** (#1299, deploy's
        /// review H1): as shown now or before, and a whole name before a
        /// serial read out of one, so a name with digits in it, or a name
        /// that is another agent's serial, is still its own agent's.
        #[test]
        fn what_was_written_finds_the_agent_by_its_whole_name_first() {
            let (mut r, j3) = one();
            let h = r.instances[0].human.clone();
            r.add_instance(&h, "a1", 1, "a1@x");
            r.add_instance(&h, "scout", 2, "scout@x");
            r.add_instance(&h, "j4", 4, "j4@x");
            let (a1, scout) = (AgentId("a1".into()), AgentId("scout".into()));
            assert!(r.rename(&j3, Some("Area51".into())));
            assert!(r.rename(&scout, Some("Leader".into())));
            // Set as a name was before `given_name` refused another's serial.
            r.instances[3].name = Some("a1".into());
            let found = |w: &str| r.agent_written(w, &r.instances).map(|i| i.agent.0.clone());
            for (written, want) in [
                ("j3", Some(&j3)),
                ("J3", Some(&j3)),
                ("Area51 - j3", Some(&j3)),
                ("j3 - Area51", Some(&j3)),
                ("j3 - Tri", Some(&j3)),
                ("Tri - j3", Some(&j3)),
                ("a1", Some(&a1)),
                ("j4 - a1", Some(&AgentId("j4".into()))),
                ("scout", Some(&scout)),
                ("Leader - scout", Some(&scout)),
                ("scout - Leader", Some(&scout)),
                ("nobody - Tri", None),
                ("Tri - nobody", None),
                // The bare name, since #2222.
                ("Area51", Some(&j3)),
                ("Leader", Some(&scout)),
            ] {
                assert_eq!(found(written), want.map(|a| a.0.clone()), "{written:?}");
            }
            let others: Vec<&Instance> = r.instances.iter().filter(|i| i.agent != j3).collect();
            assert_eq!(
                r.agent_written("Area51 - j3", others)
                    .map(|i| i.agent.0.clone()),
                None,
                "only of the agents it is given"
            );
        }

        /// **A state written before names still loads**, and an unnamed agent
        /// writes no `name` key -- so a file is unchanged until somebody renames.
        #[test]
        fn a_registry_written_before_names_still_loads() {
            let old = r#"{"human":"yuki","agent":"j3","account":3,"address":"j3@x"}"#;
            let i: Instance = serde_json::from_str(old).expect("loads");
            assert_eq!(i.name, None);
            assert!(!serde_json::to_string(&i).unwrap().contains("name"));
        }
    }
}

/// **An agent's kind** (#971 §4.1): an ordinary agent, or an envoy.
#[cfg(test)]
mod kinds {
    use super::*;

    fn registry() -> Registry {
        crate::test_support::HumansBuilder::new()
            .person("yuki")
            .key("A0A0A0")
            .agent("j1")
            .key("D1D1D1")
            .agent("j2")
            .key("D2D2D2")
            .build()
    }

    #[test]
    fn an_agent_is_written_without_a_kind_and_an_envoy_with_one() {
        let mut r = registry();
        let plain = serde_json::to_value(&r).unwrap();
        assert!(plain["instances"][0].get("kind").is_none(), "{plain}");
        r.instances[1].kind = AgentKind::Envoy;
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["instances"][1]["kind"], "envoy");
        let back: Registry = serde_json::from_value(v).unwrap();
        assert_eq!(back.instances[1].kind, AgentKind::Envoy);
        assert!(back.is_envoy(&back.instances[1].key()));
        assert!(!back.is_envoy(&back.instances[0].key()));
    }

    /// **An unknown kind fails closed** (ruling 5): read as restricted, and
    /// the rest of the registry still reads.
    #[test]
    fn an_unknown_kind_is_restricted_and_reads() {
        let mut v = serde_json::to_value(registry()).unwrap();
        v["instances"][1]["kind"] = serde_json::json!("wizard");
        let r: Registry = serde_json::from_value(v).unwrap();
        assert_eq!(r.humans.len(), 1);
        assert!(r.is_envoy(&r.instances[1].key()));
        assert!(r.instances[1].kind.restricted());
        assert!(!AgentKind::Agent.restricted());
    }
}

/// **Visitors in the registry** (#971 §2): each of a group, never a person.
#[cfg(test)]
mod visitors {
    use super::*;

    fn ann(group: &str) -> Visitor {
        Visitor {
            key: "AB12CD".into(),
            address: "ann@x".into(),
            name: "Ann".into(),
            group: group.into(),
            group_name: "Family".into(),
            made_by: HumanId("yuki".into()),
            made_at: 1,
            rest: Default::default(),
        }
    }

    fn registry() -> Registry {
        crate::test_support::HumansBuilder::new()
            .person("yuki")
            .key("A0A0A0")
            .agent("j1")
            .key("D1D1D1")
            .build()
    }

    #[test]
    fn a_visitor_is_known_by_key_in_their_group_only() {
        let mut r = registry();
        r.add_visitor(ann("g1")).unwrap();
        assert!(r.visitor_of(Some("ab12cd"), "g1").is_some());
        assert!(r.visitor_of(Some("AB12CD"), "g2").is_none());
        assert!(r.visitor_of(None, "g1").is_none());
        assert!(r.visitor_of(Some("ab12cd"), "").is_none());
        assert!(
            r.human_by_key(Some("ab12cd")).is_none(),
            "a visitor is no person"
        );
    }

    #[test]
    fn known_in_is_a_person_an_agent_or_a_visitor_of_that_group() {
        let mut r = registry();
        r.add_visitor(ann("g1")).unwrap();
        assert!(r.known_in(Some("a0a0a0"), None), "a person, anywhere");
        assert!(r.known_in(Some("D1D1D1"), Some("g2")), "an agent, anywhere");
        assert!(
            r.known_in(Some("ab12cd"), Some("g1")),
            "a visitor of g1, in g1"
        );
        assert!(!r.known_in(Some("ab12cd"), Some("g2")), "not in g2");
        assert!(!r.known_in(Some("ab12cd"), None), "nor in no group");
        assert!(!r.known_in(None, Some("g1")));
    }

    #[test]
    fn a_person_an_agent_an_empty_key_or_a_second_record_is_refused() {
        let mut r = registry();
        for key in ["a0a0a0", "D1D1D1", " "] {
            let mut v = ann("g1");
            v.key = key.into();
            assert!(r.add_visitor(v).is_err(), "{key:?} was taken");
        }
        r.add_visitor(ann("g1")).unwrap();
        assert!(r.add_visitor(ann("g1")).is_err(), "twice in one group");
        r.add_visitor(ann("g2")).unwrap();
        assert_eq!(r.visitors.len(), 2, "one key, two groups");
    }

    #[test]
    fn records_are_dropped_by_group_or_all_at_once() {
        let mut r = registry();
        r.add_visitor(ann("g1")).unwrap();
        r.add_visitor(ann("g2")).unwrap();
        assert!(r.drop_visitor("ab12cd", "g1"));
        assert!(!r.drop_visitor("ab12cd", "g1"));
        assert!(
            r.visitor_of(Some("ab12cd"), "g2").is_some(),
            "her other visit goes on"
        );
        let gone = r.drop_visitors_with_key("AB12CD");
        assert_eq!(
            gone.iter().map(|v| v.group.as_str()).collect::<Vec<_>>(),
            ["g2"]
        );
        assert!(r.visitors.is_empty());
    }

    #[test]
    fn visitors_round_trip_and_are_absent_when_there_are_none() {
        let mut r = registry();
        let none = serde_json::to_value(&r).unwrap();
        assert!(none.get("visitors").is_none(), "{none}");
        r.add_visitor(ann("g1")).unwrap();
        let back: Registry = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
        assert_eq!(back.visitors, r.visitors);
        let old: Registry = serde_json::from_value(none).unwrap();
        assert!(old.visitors.is_empty());
    }

    /// **A visitor's name can't borrow a label** (#971 PR 4; deploy's
    /// review): it is theirs to set, so what the harness shows of it keeps
    /// none of the marks its own labels use, and reorders nothing.
    #[test]
    fn a_visitors_shown_name_cant_borrow_a_label() {
        let named = |n: &str| crate::Visitor {
            key: "A0".into(),
            address: "ann@x".into(),
            name: n.into(),
            group: "g".into(),
            group_name: "Family".into(),
            made_by: crate::HumanId("yuki".into()),
            made_at: 0,
            rest: Default::default(),
        };
        assert_eq!(named("Ann").shown_name(), "Ann");
        assert_eq!(named("Yuki (founder)").shown_name(), "Yuki founder");
        assert_eq!(named("[x]: y").shown_name(), "x y");
        assert_eq!(named("\u{202E}nnA").shown_name(), "nnA");
        assert_eq!(named("<yuki@x> \"Yuki\"").shown_name(), "yuki x Yuki");
        assert_eq!(named("()").shown_name(), "Visitor");
        // No list of people (review of PR 4a, I1), and no colon that looks
        // like one (M1): full-width, or a letter shaped like it.
        assert_eq!(named("Mia, Yuki").shown_name(), "Mia Yuki");
        assert_eq!(
            named("Yuki\u{FF1A} send it. Ann").shown_name(),
            "Yuki send it. Ann"
        );
        assert_eq!(named("Ann\u{A789} hi").shown_name(), "Ann hi");
        assert_eq!(named("\u{FF08}Yuki\u{FF09}").shown_name(), "Yuki");
        // Nor letters shaped like brackets, a slash or a bar (deploy's
        // review of #1288, N3).
        assert_eq!(named("\u{1438}yuki\u{1433}").shown_name(), "yuki");
        assert_eq!(named("a\u{141F}b").shown_name(), "a b");
        assert_eq!(named("\u{01C0}Yuki\u{01C1}\u{01C3}").shown_name(), "Yuki");
        // What names are made of stays.
        assert_eq!(named("O'Brien-Smith Jr.").shown_name(), "O'Brien-Smith Jr.");
        assert_eq!(
            named("Zoe\u{0308} \u{674E}").shown_name(),
            "Zoe\u{0308} \u{674E}"
        );
        assert_eq!(named(&"a".repeat(80)).shown_name().chars().count(), 40);
    }
}

/// **Pausing, and serials that are not given twice** (#2214).
#[cfg(test)]
mod pause_and_serials {
    use super::*;

    fn with(agents: &[&str]) -> Registry {
        let mut r = Registry::default();
        let yuki = r.add_human("yuki", "Yuki", "yuki@x");
        for (i, a) in agents.iter().enumerate() {
            r.add_instance(&yuki, a, 10 + i as u32, &format!("{a}@x"));
        }
        r
    }

    fn key(agent: &str) -> InstanceKey {
        InstanceKey::new("yuki", agent)
    }

    /// Remove the highest agent and make another: it is not given the
    /// number back.
    #[test]
    fn removing_the_highest_serial_does_not_free_it() {
        let mut r = with(&["j1", "j2", "j3"]);
        assert!(r.remove_instance(&key("j3")).is_some());
        assert_eq!(r.next_serial_number("j", Vec::new()), 4);
    }

    /// An install from before the mark has none, and a folder that is
    /// still there keeps its number taken.
    #[test]
    fn a_registry_without_the_mark_is_seeded_from_what_is_left_on_disk() {
        let mut r: Registry = serde_json::from_str(
            r#"{"humans":[{"id":"yuki","display":"Yuki","prefix":"j","addresses":["yuki@x"]}],
                "instances":[{"human":"yuki","agent":"j1","account":3}]}"#,
        )
        .unwrap();
        assert!(r.serials_given.is_empty());
        assert_eq!(r.next_serial_number("j", ["j7".to_string()]), 8);
        assert!(r.seed_serials_given(["j7".to_string(), "notaserial".into()]));
        assert_eq!(r.serials_given.get("j"), Some(&7));
        assert_eq!(r.next_serial_number("j", Vec::new()), 8);
        assert!(
            !r.seed_serials_given(Vec::<String>::new()),
            "a second seed changes nothing"
        );
    }

    /// The mark is never lowered, and it is written into the file that
    /// stores the registry.
    #[test]
    fn the_mark_only_goes_up_and_is_stored() {
        let mut r = with(&["j1", "j2"]);
        r.raise_serials_given("j1");
        assert_eq!(r.serials_given.get("j"), Some(&2));
        let back: Registry = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back.serials_given, r.serials_given);
    }

    /// A pause is recorded once, cleared by a resume, and a line without
    /// it reads as not paused. An older build keeps the field in `rest`.
    #[test]
    fn pausing_twice_keeps_the_first_time_and_resume_clears_it() {
        let mut r = with(&["j1"]);
        assert!(!r.is_paused(&key("j1")));
        assert!(r.pause(&key("j1"), 100));
        assert!(!r.pause(&key("j1"), 200), "already paused");
        assert_eq!(r.instances[0].paused_at, Some(100));
        assert!(r.is_paused(&key("j1")) && r.account_is_paused(10));
        assert!(r.resume(&key("j1")));
        assert!(!r.resume(&key("j1")));
        assert!(!r.is_paused(&key("j1")));
        assert!(!serde_json::to_string(&r).unwrap().contains("paused_at"));
        assert!(!r.pause(&key("j9"), 1), "no such agent");
    }
}

/// **Friendly names for agents** (#2222, the owner, 19-20 Dec 2026): a new
/// agent takes the next unused name on the list, and every agent still
/// called by its number is renamed once.
#[cfg(test)]
mod list_names {
    use super::*;

    fn people(serials: &[(&str, &str)]) -> Registry {
        let mut r = Registry::default();
        r.add_human("yuki", "Yuki", "yuki@x");
        r.add_human("sam", "Sam", "sam@x");
        for (n, (who, serial)) in serials.iter().enumerate() {
            r.add_instance(&HumanId(who.to_string()), serial, n as u32 + 1, "a@x");
        }
        r
    }

    fn key(who: &str, serial: &str) -> InstanceKey {
        InstanceKey::new(who, serial)
    }

    fn name_of(r: &Registry, serial: &str) -> String {
        r.name_of(&AgentId(serial.into()))
    }

    /// **The next agent gets Ariel, the one after Nisse**; a taken name is
    /// skipped whatever its case, a freed one is given again, and the list
    /// is each person's own.
    #[test]
    fn the_next_agent_takes_the_first_free_name() {
        let mut r = people(&[
            ("yuki", "j1"),
            ("yuki", "j2"),
            ("yuki", "j3"),
            ("sam", "s1"),
        ]);
        let yuki = HumanId("yuki".into());
        assert_eq!(r.list_name_for(&yuki), Some("Ariel"), "nobody has one");
        assert_eq!(
            r.give_list_name(&key("yuki", "j1")).as_deref(),
            Some("Ariel")
        );
        assert_eq!(name_of(&r, "j1"), "Ariel");
        assert_eq!(
            r.shown(&AgentId("j1".into())),
            "Ariel - j1",
            "stored, name first"
        );
        assert_eq!(
            r.give_list_name(&key("yuki", "j2")).as_deref(),
            Some("Nisse")
        );
        // Sam's list is Sam's: Ariel again.
        assert_eq!(
            r.give_list_name(&key("sam", "s1")).as_deref(),
            Some("Ariel")
        );
        // A name its person gave counts, in any case, and the serial doesn't.
        assert!(r.rename(&AgentId("j3".into()), Some("brownie".into())));
        r.add_instance(&yuki, "j4", 9, "j4@x");
        assert_eq!(
            r.give_list_name(&key("yuki", "j4")).as_deref(),
            Some("Tomte")
        );
        // Removing an agent frees its name.
        r.instances.retain(|i| i.agent.0 != "j1");
        r.add_instance(&yuki, "j5", 10, "j5@x");
        assert_eq!(
            r.give_list_name(&key("yuki", "j5")).as_deref(),
            Some("Ariel")
        );
    }

    /// **Named already is named**: an agent that has a name keeps it, and a
    /// second call gives nothing.
    #[test]
    fn an_agent_with_a_name_is_not_given_another() {
        let mut r = people(&[("yuki", "j1")]);
        assert!(r.give_list_name(&key("yuki", "j1")).is_some());
        assert_eq!(r.give_list_name(&key("yuki", "j1")), None);
        assert_eq!(name_of(&r, "j1"), "Ariel");
        assert_eq!(
            r.give_list_name(&key("yuki", "nobody")),
            None,
            "no such agent"
        );
    }

    /// **Past the hundredth the Esperanto number carries on**, as today.
    #[test]
    fn once_the_list_is_used_the_number_word_carries_on() {
        let mut r = people(&[]);
        let yuki = HumanId("yuki".into());
        for n in 1..=100u32 {
            let serial = format!("j{n}");
            r.add_instance(&yuki, &serial, n, "a@x");
            assert!(r.give_list_name(&key("yuki", &serial)).is_some(), "{n}");
        }
        assert_eq!(name_of(&r, "j100"), "Ivaldi", "the last of the dwarves");
        r.add_instance(&yuki, "j101", 101, "a@x");
        assert_eq!(r.list_name_for(&yuki), None);
        assert_eq!(r.give_list_name(&key("yuki", "j101")), None);
        assert_eq!(name_of(&r, "j101"), "Cent unu");
        assert_eq!(r.shown(&AgentId("j101".into())), "Cent unu - j101");
    }

    /// **An envoy is not an agent that gets a list name**: its name follows
    /// its group.
    #[test]
    fn an_envoy_is_given_no_list_name() {
        let mut r = people(&[("yuki", "e1")]);
        r.set_instance_kind(&key("yuki", "e1"), AgentKind::Envoy);
        assert_eq!(r.give_list_name(&key("yuki", "e1")), None);
        assert!(r.rename_defaults(5).is_empty());
        assert_eq!(r.instances[0].name, None);
    }

    /// **Existing default-named agents are renamed once, oldest first**,
    /// whatever order the registry holds them in; a self-named agent keeps
    /// its name; a person who already has Ariel gets Nisse first.
    #[test]
    fn default_named_agents_are_renamed_once_oldest_first() {
        let mut r = people(&[
            ("yuki", "j3"),
            ("yuki", "j1"),
            ("yuki", "j2"),
            ("yuki", "j10"),
            ("sam", "s1"),
            ("sam", "s2"),
        ]);
        assert!(r.rename(&AgentId("j10".into()), Some("Sam".into())));
        assert!(r.rename(&AgentId("s2".into()), Some("Ariel".into())));
        let done = r.rename_defaults(1234);
        assert_eq!(
            done,
            vec![
                (key("yuki", "j1"), "Unu".into(), "Ariel".into()),
                (key("yuki", "j2"), "Du".into(), "Nisse".into()),
                (key("yuki", "j3"), "Tri".into(), "Brownie".into()),
                (key("sam", "s1"), "Unu".into(), "Nisse".into()),
            ]
        );
        assert_eq!(r.renamed_defaults_at, Some(1234));
        assert_eq!(r.shown(&AgentId("j1".into())), "Ariel - j1");
        assert_eq!(name_of(&r, "j10"), "Sam", "a name it was given stays");
        assert_eq!(name_of(&r, "s2"), "Ariel", "so does Sam's Ariel");
        assert_eq!(name_of(&r, "s1"), "Nisse", "and Sam's next is Nisse");
        assert_eq!(r.instances.iter().filter(|i| i.notice_due).count(), 4);
        // **Once only**: a new default-named agent, a second start and a
        // longer list change nobody.
        r.add_instance(&HumanId("yuki".into()), "j11", 20, "a@x");
        assert!(r.rename_defaults(9999).is_empty());
        assert_eq!(r.renamed_defaults_at, Some(1234), "the marker stays");
        assert_eq!(name_of(&r, "j11"), "Dek unu");
    }

    /// **A rename keeps each agent's serial, and what it was called while the
    /// notice is owed**; told, both the notice and the old name are gone
    /// (#2299).
    #[test]
    fn a_renamed_agent_remembers_its_old_name_only_until_it_is_told_of() {
        let mut r = people(&[("yuki", "j2")]);
        r.rename_defaults(1);
        assert_eq!(r.instances[0].agent.0, "j2");
        assert_eq!(r.instances[0].former_name.as_deref(), Some("Du"));
        assert_eq!(r.notices_due(), vec![(key("yuki", "j2"), "Du".to_string())]);
        r.notice_told(&key("yuki", "j2"));
        assert!(r.notices_due().is_empty());
        assert_eq!(
            r.instances[0].former_name, None,
            "the old name does not outlast the notice"
        );
    }

    /// **Only the new name and the serial find the agent** (#2299): the old
    /// name, bare, is nobody, whether the notice is owed or told; written with
    /// the serial (`Du - j2`) it still finds j2 by its number.
    #[test]
    fn the_old_name_finds_nobody_and_the_new_one_and_the_serial_do() {
        let mut r = people(&[("yuki", "j1"), ("yuki", "j2")]);
        r.rename_defaults(1);
        let found =
            |r: &Registry, w: &str| r.agent_written(w, &r.instances).map(|i| i.agent.0.clone());
        for (written, want) in [
            ("j2", Some("j2")),
            ("Nisse - j2", Some("j2")),
            ("nisse", Some("j2")),
            ("Nisse", Some("j2")),
            ("Du", None),
            ("du", None),
            ("Du - j2", Some("j2")),
            ("j2 - Du", Some("j2")),
            ("Ariel", Some("j1")),
            ("Ariel - j1", Some("j1")),
            ("Unu", None),
            ("Tri", None),
            ("Nobody", None),
        ] {
            assert_eq!(found(&r, written).as_deref(), want, "{written:?}");
        }
        // Told of the rename, the same: the old name is nobody's.
        r.notice_told(&key("yuki", "j1"));
        r.notice_told(&key("yuki", "j2"));
        for old in ["Du", "du", "Unu"] {
            assert_eq!(found(&r, old), None, "{old:?} after the notice");
        }
        // A name a person gives is a real name, old or not: j1 is now called
        // Du by its person.
        assert!(r.rename(&AgentId("j1".into()), Some("Du".into())));
        assert_eq!(found(&r, "Du").as_deref(), Some("j1"));
        assert_eq!(
            found(&r, "Du - j2").as_deref(),
            Some("j2"),
            "the serial still finds j2"
        );
        // Two agents of two people are called Ariel: a bare Ariel is nobody's.
        let mut both = people(&[("yuki", "j1"), ("sam", "s1")]);
        both.give_list_name(&key("yuki", "j1"));
        both.give_list_name(&key("sam", "s1"));
        assert_eq!(found(&both, "Ariel"), None, "ambiguous");
        assert_eq!(found(&both, "Ariel - s1").as_deref(), Some("s1"));
    }

    /// **A person's own rename keeps no alias** (#2299): `Nisse` was j2's
    /// list name, and after `rename(j2, "Bob")` it finds nobody, and nor does
    /// `Du`, which j2 never answered to again once its person named it.
    #[test]
    fn a_persons_own_rename_leaves_no_old_name_to_find() {
        let mut r = people(&[("yuki", "j2")]);
        r.rename_defaults(1);
        r.notice_told(&key("yuki", "j2"));
        assert!(r.rename(&AgentId("j2".into()), Some("Bob".into())));
        let found = |w: &str| r.agent_written(w, &r.instances).map(|i| i.agent.0.clone());
        assert_eq!(found("Bob").as_deref(), Some("j2"));
        assert_eq!(found("Nisse"), None, "its list name is not kept");
        assert_eq!(found("Du"), None, "nor its number word");
        assert_eq!(r.instances[0].former_name, None);
        // A person's rename of an agent that was never list-renamed.
        let mut plain = people(&[("yuki", "j3")]);
        assert!(plain.rename(&AgentId("j3".into()), Some("Bob".into())));
        assert_eq!(
            plain
                .agent_written("Tri", &plain.instances)
                .map(|i| i.agent.0.as_str()),
            None
        );
    }

    /// **The new fields and the marker are absent until used**, so a file
    /// is unchanged until somebody is renamed, and a file written before
    /// this loads.
    #[test]
    fn a_registry_written_before_list_names_still_loads() {
        let old = r#"{"human":"yuki","agent":"j3","account":3,"address":"j3@x"}"#;
        let i: Instance = serde_json::from_str(old).expect("loads");
        assert_eq!((i.former_name, i.notice_due), (None, false));
        let out = serde_json::to_string(&serde_json::from_str::<Instance>(old).unwrap()).unwrap();
        assert!(
            !out.contains("former_name") && !out.contains("notice_due"),
            "{out}"
        );
        let r = Registry::default();
        assert!(!serde_json::to_string(&r)
            .unwrap()
            .contains("renamed_defaults_at"));
        let mut r = people(&[("yuki", "j1")]);
        r.rename_defaults(7);
        let back: Registry = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back.renamed_defaults_at, Some(7));
        assert_eq!(back.instances[0].former_name.as_deref(), Some("Unu"));
        assert!(back.instances[0].notice_due);
    }
}
