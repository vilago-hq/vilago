//! The row and what moves it: its parties, kinds, states, acts, notes and
//! dates.

use super::action::Action;
use super::repeat::Repeat;
use super::store::Transition;
use crate::ids::HumanId;
use serde::{Deserialize, Serialize};

/// A task's identity. Stable across every transition that touches it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TaskId(pub String);

/// Who a task is for. **A human is a valid addressee** — asking a person to
/// decide something is the point of half the board. Waking a human drives no
/// turn; their PA is woken to put it in front of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "party", rename_all = "snake_case")]
pub enum Party {
    Human { human: HumanId },
    Agent { instance: crate::ids::InstanceKey },
}

/// **Whose request a row is** (#688): the person the work is for, resolved
/// by the harness from the requester of the turn that raised it, and never
/// from who posted it. An agent's request is its person's, and a row raised
/// while working someone's request is theirs too, because the work turn's
/// requester is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ForWhom {
    /// A person on this install.
    Person {
        human: HumanId,
        /// **Asked for by nobody present** (#915): a job that fired as this
        /// person (#900), or work it handed on. Their reads stand; what changes
        /// their standing setup -- schedules, the zone, groups, memory -- waits
        /// for a turn they start (`Authority::OwnerInPerson`). Cleared on the
        /// row by a later act of the person's own. Absent, and false, on every
        /// row made before this.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unattended: bool,
        /// **They asked to be rung when it is done** (#935 piece 3): set by
        /// the agent they asked, in their one-to-one, as it made the row --
        /// and never handed on to the work the row becomes. When an agent
        /// ends it, their agent rings them beside #931's line, inside their
        /// quiet hours and the daily cap.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        call_when_done: bool,
    },
    /// Somebody with no person here: a key nobody on the install holds.
    /// **The visitor, when one asked** (#971 PR 4b): absent on any other
    /// stranger's row and on every row made before it, so the line reads as
    /// it did, and a build that knows no `visitor` reads it as a stranger's
    /// (`a_visitors_row_reads_as_a_strangers_on_an_older_build`).
    Stranger {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        visitor: Option<AskedBy>,
    },
    /// Nobody asked: a fired job, an app's comment, the harness itself.
    System,
}

impl ForWhom {
    /// **Somebody not on this install's request** (#971 PR 4b), a
    /// visitor's or not: only envoys work it ([`ONLY_ENVOYS`]).
    pub fn is_a_strangers(&self) -> bool {
        matches!(self, ForWhom::Stranger { .. })
    }
}

/// **Only envoys work a visitor's task** (#971 §4.4, PR 4b): an ordinary
/// agent has its person's memory, mail and one-to-ones, so a row for
/// somebody not on this install is neither given to one, taken on by one,
/// handed to one, nor followed up by one. What is said where one is refused.
pub const ONLY_ENVOYS: &str = "Only envoys work a visitor's task";

/// **The visitor who asked for a row** (#971 PR 4b): their key, by which
/// they are known in their group, and the name they gave, as it was then.
/// A label, never authority: their request is nobody's on this install.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedBy {
    pub key: String,
    pub name: String,
}

impl AskedBy {
    /// "Ann (visitor)", her name shown as the transcript shows it
    /// ([`crate::humans::visitor_name`]).
    pub fn shown(&self) -> String {
        format!("{} (visitor)", crate::humans::visitor_name(&self.name))
    }

    /// Whether `key` is theirs, however it is written.
    pub fn is_key(&self, key: &str) -> bool {
        crate::humans::normal_fp(&self.key) == crate::humans::normal_fp(key)
    }
}

impl From<&crate::Visitor> for AskedBy {
    fn from(v: &crate::Visitor) -> Self {
        AskedBy {
            key: v.key.clone(),
            name: v.name.clone(),
        }
    }
}

/// What kind of work this is. **A closed set** — an invented verb does not
/// compile, which is the point. Each one says what *finishing* would mean.
///
/// **None of them is reading** (#828). Reading what the asking agent can
/// already reach -- its person's mail, calendar or files -- is answered in the
/// reply, not raised as a row. Work sends, creates or changes something, or
/// researches on the web. The tools say this to the model in
/// `vilago_tools`' `VERB_HELP`; these docs are for whoever edits the set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verb {
    /// Form a judgement on something that exists: a change, a draft, a design.
    /// Not reading the person's mail or calendar back to them.
    Review,
    /// A specific question, which its addressee answers from what they know.
    /// Not one the asker could answer by reading what it can already reach.
    Answer,
    /// Go and establish something not currently known: research on the web,
    /// or a measurement. Not looking in mail, a calendar or files already in
    /// reach -- that is known, only not yet read.
    FindOut,
    /// Choose, where the choice is the deliverable.
    Decide,
    /// Carry out a change.
    Do,
    /// Produce a first version of something.
    Draft,
}

/// **What kind of row this is** (#1022): an agent's action, a person's task
/// or a person's decision, from who it was for and what it asked when it was
/// raised. A question (`Answer`) is a decision with no options.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowKind {
    Agent,
    Task,
    Decision,
}

impl RowKind {
    pub fn of(verb: Verb, to: &Party) -> RowKind {
        match (to, verb) {
            (Party::Agent { .. }, _) => RowKind::Agent,
            (Party::Human { .. }, Verb::Decide | Verb::Answer) => RowKind::Decision,
            (Party::Human { .. }, _) => RowKind::Task,
        }
    }

    /// A person's item, which only that person ends, and deletes.
    pub fn is_a_persons(self) -> bool {
        self != RowKind::Agent
    }
}

/// **A decision's options** (#1021): two to six, one line each, and whether
/// the person may pick several.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub any: bool,
}

impl Choices {
    /// Why these options can't be offered, or `Ok`.
    pub fn check(&self) -> Result<(), String> {
        let n = self.options.len();
        if !(2..=6).contains(&n) {
            return Err(format!("a decision offers 2 to 6 options, not {n}."));
        }
        let mut seen = std::collections::BTreeSet::new();
        for o in &self.options {
            let t = o.trim();
            if t.is_empty() || t.contains(['\n', '\r']) || t.chars().count() > OPTION_MAX {
                return Err(format!(
                    "each option is one line of at most {OPTION_MAX} characters."
                ));
            }
            if !seen.insert(t.to_lowercase()) {
                return Err(format!("{t:?} is offered twice."));
            }
        }
        Ok(())
    }
}

/// **How a due day is written** (#1022 PR 4): `2026-10-16`.
pub const DAY_FORMAT: &str = "%Y-%m-%d";

/// **When a person's item is due** (#1022 PR 4, LLD §1): a day, maybe a
/// time, and the zone they were in when it was set, so "that day" never
/// moves. Named apart from [`crate::schedule::Due`], a schedule's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DueDate {
    /// `YYYY-MM-DD`.
    pub day: String,
    /// `HH:MM`, 24-hour; `None` is any time that day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// An IANA zone name, or `UTC`. Left empty, and out of the wire, on a
    /// card that isn't its person's own (deploy's review of #1041): where a
    /// person is is theirs.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub zone: String,
}

impl DueDate {
    /// Checked: a real day, a time 00:00 to 23:59, and a zone
    /// [`crate::zones::parse_zone`] takes. Each is written one way only, so
    /// what is stored is what the card and the agents read back.
    pub fn new(day: &str, at: Option<&str>, zone: &str) -> Result<DueDate, String> {
        let d = chrono::NaiveDate::parse_from_str(day, DAY_FORMAT)
            .ok()
            .filter(|d| d.format(DAY_FORMAT).to_string() == day)
            .ok_or_else(|| format!("{day:?} is not a day: write it as 2026-10-16"))?;
        let at = match at {
            None => None,
            Some(t) => Some(
                chrono::NaiveTime::parse_from_str(t, "%H:%M")
                    .ok()
                    .filter(|x| x.format("%H:%M").to_string() == t)
                    .ok_or_else(|| format!("{t:?} is not a time: write it as 15:00"))?
                    .format("%H:%M")
                    .to_string(),
            ),
        };
        let zone = if zone.trim().eq_ignore_ascii_case("UTC") {
            "UTC".to_string()
        } else {
            crate::zones::parse_zone(zone).map_err(|e| e.to_string())?;
            zone.trim().to_string()
        };
        Ok(DueDate {
            day: d.format(DAY_FORMAT).to_string(),
            at,
            zone,
        })
    }

    /// Its day, as a date; a day that does not read (never written so) is
    /// taken as 1970-01-01.
    fn date(&self) -> chrono::NaiveDate {
        chrono::NaiveDate::parse_from_str(&self.day, DAY_FORMAT).unwrap_or_default()
    }

    /// Its own zone's clock; a zone that does not read is UTC.
    fn wall(&self) -> crate::zones::Wall {
        crate::zones::Wall::Person(crate::zones::parse_zone(&self.zone).unwrap_or(chrono_tz::UTC))
    }

    /// **Its day less today, in its own zone** (#1022 PR 4): 0 is today, 1
    /// tomorrow, -1 yesterday.
    pub fn days_from_today(&self, now: u64) -> i64 {
        (self.date() - self.wall().today(now)).num_days()
    }

    /// **Overdue** (LLD §7): past the end of its day, or past its time, in
    /// its own zone.
    pub fn is_overdue(&self, now: u64) -> bool {
        match self.days_from_today(now) {
            d if d < 0 => true,
            0 => self
                .at
                .as_ref()
                .is_some_and(|at| self.wall().format(now, "%H:%M") > *at),
            _ => false,
        }
    }

    /// The day after its day, as written.
    pub fn next_day(&self) -> String {
        self.date()
            .succ_opt()
            .unwrap_or_default()
            .format(DAY_FORMAT)
            .to_string()
    }

    /// The day before its day, as written.
    pub fn day_before(&self) -> String {
        self.date()
            .pred_opt()
            .unwrap_or_default()
            .format(DAY_FORMAT)
            .to_string()
    }
}

/// **Put off** (#1022 PR 4, LLD Proposed 2 and 3): how many times running,
/// and the day it is back; `until: None` is Someday.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Later {
    pub step: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
}

/// **A field set or cleared** by [`TaskAct::Edited`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change<T> {
    Set { to: T },
    Clear,
}

impl<T: Clone> Change<T> {
    /// The field's value once this change is made.
    pub fn applied(&self) -> Option<T> {
        match self {
            Change::Set { to } => Some(to.clone()),
            Change::Clear => None,
        }
    }
}

/// Where the work and its reason live: an issue, a URL, a path in the
/// conversation's folder.
///
/// **Prose cannot be the subject of a task.** A row whose subject is a
/// paragraph is a row nobody can finish, because there is nothing to point at
/// and no way to tell whether it is done.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pointer(pub String);

impl Pointer {
    /// Rejects an empty pointer. The rule is enforced here rather than trusted.
    pub fn new(s: impl Into<String>) -> Option<Self> {
        let s = s.into().trim().to_string();
        (!s.is_empty()).then_some(Pointer(s))
    }

    /// **The thing this points at, for telling two rows on the same work**
    /// (#1798): the pointer, but a web address without its `#fragment`.
    ///
    /// A fragment names a place on the page, not other work: t7752's
    /// `…/issues/1737#step-2-continued` was t7719's `…/issues/1737`
    /// carried on, and the fragment made it look like something new, so
    /// neither the heads-up nor the lock that keeps one thing's rows apart
    /// saw it. Only a web address loses it: in a room file or in words a
    /// `#` is part of the name, as in `#1798` or `PR #12`. A query stays,
    /// since `?q=a` and `?q=b` can be two different things.
    ///
    /// **So does a fragment that is a route** (j2 on #1874): one with a `/`
    /// in it, or starting `!`, is a hash-routed page's own address --
    /// Gmail's `#inbox/<id>`, an app's `#/x` or `#!/x` -- and two of them
    /// are two things. GitHub's anchors, `#L10-L20` and Docs' `#heading=…`
    /// have no `/`.
    pub fn work(&self) -> &str {
        let s = self.0.as_str();
        let web = ["https://", "http://"].iter().any(|scheme| {
            s.get(..scheme.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(scheme))
        });
        match s.split_once('#') {
            Some((page, fragment))
                if web && !fragment.contains('/') && !fragment.starts_with('!') =>
            {
                page
            }
            _ => s,
        }
    }
}

/// What state a row is in. Terminal states are **not interchangeable**: they say
/// different things to whoever asks next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// **Asked of another person's agent, and waiting for that person's
    /// yes** (#689). Nobody works it, and nobody is woken, until they say
    /// it may be done.
    Asked,
    /// Posted, nobody has picked it up.
    Open,
    /// Somebody is on it.
    Claimed,
    /// Done.
    Closed,
    /// **Right person, the world resisted.**
    Failed,
    /// **Wrong person.** Not a failure; a routing answer.
    Declined,
    /// The poster withdrew it.
    Cancelled,
}

impl State {
    /// Every state.
    pub const ALL: [State; 7] = [
        State::Asked,
        State::Open,
        State::Claimed,
        State::Closed,
        State::Failed,
        State::Declined,
        State::Cancelled,
    ];

    /// **What this state lets be done to a row** (#1597): the card's table,
    /// `vilago-board`'s `legal_for_state` until now, as it was. Who may do
    /// it is [`authorize`]'s; a person's items take more ([`Action::Delete`],
    /// [`Action::Title`] …), which the card adds by their kind.
    pub fn allows(self, a: Action) -> bool {
        use Action as A;
        match self {
            // "decide" wherever "close" is: a close marked as a decision
            // (#534).
            State::Open => matches!(
                a,
                A::Claim | A::Close | A::Decide | A::Decline | A::Fail | A::Reassign | A::Cancel
            ),
            State::Claimed => matches!(
                a,
                A::Close | A::Decide | A::Decline | A::Fail | A::Reassign | A::Cancel
            ),
            // Waiting for the addressee's person (#689): its poster's
            // withdrawal, and that person's no (#1660), which the harness
            // records from the ask (`asks::decline`). `authorize` refuses the
            // no to every party: nobody works an asked row.
            State::Asked => matches!(a, A::Cancel | A::Decline),
            // Terminal. The poster's recourse, and only theirs.
            State::Closed | State::Failed | State::Declined | State::Cancelled => a == A::Reopen,
        }
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, State::Asked | State::Open | State::Claimed)
    }
    /// Still needing somebody. `Declined` and `Failed` count: those are the rows
    /// most likely to need a person, and in n-way no board filter reached them.
    pub fn needs_somebody(self) -> bool {
        matches!(self, State::Open | State::Declined | State::Failed)
    }
}

/// One transition. The timeline stores these; a row is the fold of them.
///
/// `Created` is the largest variant, and more so since it records where a row
/// was raised (#884 PR 2). A line of the store, read and folded whole:
/// boxing it would buy nothing a file read notices, as `workasks` says.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum TaskAct {
    Created {
        verb: Verb,
        pointer: Pointer,
        to: Party,
        note: Option<String>,
        /// **Rows that must finish before this one is handed to anybody**, said
        /// out loud instead of inferred.
        ///
        /// [`crate::waiting_on`] also infers an order from the pointer -- two
        /// rows naming the same file run in the order they were asked for --
        /// and that rule is real, but it only fires when the pointers happen to
        /// MATCH. MEASURED 2026-09-17: scout split one job into six rows, five
        /// pointing at `src/lantern-market/` and the packaging row at
        /// `src/lantern-market/lantern-market.xdc`. Its note said "once pieces
        /// 1-5 are closed". Different string, so no wait, so it was handed out
        /// beside the first piece and failed reporting the very precondition
        /// nothing had enforced.
        ///
        /// The pointer says what a row is ABOUT, which is not the same question
        /// as what it waits for -- and the packaging row's pointer was *right*:
        /// the `.xdc` is genuinely what it produces.
        ///
        /// Empty is ordinary and means "the pointer rule alone", which is what
        /// every row written before this field says.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        after: Vec<TaskId>,
        /// **What the row is, in a line a person reads** (#533): "pick an
        /// image provider". The chat lines and the card's headline say this
        /// instead of the id and the pointer. `None` on a row made before
        /// titles existed, which [`Row::headline`] answers with its pointer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// **Whose request it is** (#688). `None` on a row written before
        /// this field, which is read by who posted it, as before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        for_whom: Option<ForWhom>,
        /// **Asked of another person's agent** (#689): the row starts
        /// [`State::Asked`] and wakes nobody until [`TaskAct::Allowed`].
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        asked: bool,
        /// **The flow in the Tasks app the row's button opens** (#804):
        /// `new-agent`, or `setup-<flow>`. Set only by the harness, for the
        /// rows it raises at welcome. `None` on every other row, and on rows
        /// written before this field. See [`is_a_flow`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opens: Option<String>,
        /// **The request this row stands for** (#840): `"<store>:<seq>"`, e.g.
        /// `"installs:12"`. A row with one is an approval, and only the
        /// harness moves it: when its person decides in the Tasks app, or
        /// when the agent withdraws the request (see [`authorize`]). A string,
        /// not an enum, so a build that does not know a store still reads the
        /// row. `None` on every other row, and on rows written before this.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approval: Option<String>,
        /// **The ends whose round raised this row** (#884 PR 2): set when a
        /// `NextStep` turn raised it, to the outcomes its round carried.
        /// [`crate::steps_since_a_person`] counts through it. Empty on every
        /// other row, and on rows written before this.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        follows: Vec<TaskId>,
        /// **The row whose work turn raised this one** (#884 PR 2), or
        /// `None`. A round's check lists the rows raised while the ended row
        /// was worked, and the ceiling counts through it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        within: Option<TaskId>,
        /// **A decision's options** (#1021), offered on its person's card;
        /// `None` everywhere else, and on rows written before this.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choices: Option<Choices>,
        /// **When a person's item is due** (#1022 PR 4); `None` on every
        /// other row, and on rows written before this.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due: Option<DueDate>,
        /// **How it repeats** (#1022 PR 5), or `None`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat: Option<Repeat>,
        /// **The person's own notes on it** (#1022 PR 5), or `None`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notes: Option<String>,
        /// **The item this repeat was made from** (#1022 PR 5), or `None`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeats: Option<TaskId>,
        /// **The item this row works, as its agent's child** (#1022 PR 7),
        /// or `None`. Made by the harness when the item's person hands it on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<TaskId>,
        /// **Who titled it, when not its poster** (deploy's review of
        /// #1049): a child carries its item's title, in whoever wrote it's
        /// words -- quoted as theirs wherever another side reads it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        titled_by: Option<Party>,
        /// **The message this row was raised from** (#1937): the turn id of
        /// the message whose turn raised it (`m:<rfc724>`), or that of the
        /// row whose work turn raised it. Every agent that answers one message
        /// raises under the same one, so `assign_task` can tell that another
        /// agent already raised a row from it. `None` on a row raised from
        /// no message (a job, the harness), and on rows written before this.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raised_from: Option<String>,
        /// The agent raised this row on its person's own words (#2308).
        /// Unlike raised_from, never inherited by another turn.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        from_their_words: bool,
        /// **Its tags** (#2080, §2): those lifted from its title, those it
        /// was given, then those it copies (§3), in that order, at most
        /// [`TAGS_MAX`](super::TAGS_MAX). Empty on a row without, and on rows
        /// written before this. An older build ignores the field, so a
        /// rollback loses only the tags, and they're back on roll-forward.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tags: Vec<String>,
    },
    /// **The addressee's person said yes** (#689): an asked row opens, and
    /// its addressee is woken.
    Allowed {
        note: Option<String>,
    },
    Claimed,
    Reassigned {
        to: Party,
        /// Absent on personal hand-ons and in existing logs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<AgentMove>,
        /// What prompted this move, independent of the original ask.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        from_their_words: bool,
    },
    Closed {
        note: Option<String>,
        /// Paths in the room's folder that this attempt produced. Empty is
        /// ordinary: plenty of work leaves no file.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        /// **Closed as a decision** (#534): the card's "Decided…", whose note
        /// says what was decided. The chat line says "decided" instead of
        /// "finished". False on every close before this.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        decided: bool,
        /// **Web links the work produced** (#1022 PR 8): https only, checked
        /// by [`crate::results::check_links`] -- for code, the pull request.
        /// An older build skips them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        links: Vec<String>,
    },
    Declined {
        note: Option<String>,
        /// Paths in the room's folder that this attempt produced. Empty is
        /// ordinary: plenty of work leaves no file.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        /// **Its person deleted it** (#1022): hidden, restorable, and its
        /// asker is told. An older build reads it as handed back.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dropped: bool,
    },
    Failed {
        note: Option<String>,
        /// Paths in the room's folder that this attempt produced. Empty is
        /// ordinary: plenty of work leaves no file.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
    },
    Cancelled {
        note: Option<String>,
        /// **Stopped by its agent, for its person** (#1296, step 5): their
        /// message replaced the work, and the agent's answer turn stopped it
        /// with `task_act`'s `stop`. It starts no next-steps round, and its
        /// card says "stopped". An older build reads a plain cancel.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stopped_for: Option<HumanId>,
        /// **What they want now, raised in its place** in the same write, if
        /// anything was: the rows that named this one in their `after` wait
        /// on it instead. An older build doesn't follow it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaced_by: Option<TaskId>,
    },
    /// The poster's recourse. The act wakes nobody; `wakes_for` wakes an
    /// agent its own person reopened (#1070), which is the one reopen that
    /// asks for work.
    Reopened {
        note: Option<String>,
    },
    /// **Its person set or cleared its date** (#1022 PR 4). Its state stays;
    /// a put-off item is back, since they have just said when.
    Edited {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due: Option<Change<DueDate>>,
        /// Its repeat, set or cleared (#1022 PR 5).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat: Option<Change<Repeat>>,
        /// Its notes, set or cleared (#1022 PR 5).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notes: Option<Change<String>>,
        /// **Its title, retitled** (#1070, LLD §1): by its holder or its
        /// giver. Set only: a task always has one. An older build ignores
        /// it and shows the old title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<Change<String>>,
    },
    /// **Its person put it off** (#1022 PR 4): Later, one step further, back
    /// on `until`, or Someday without one.
    PutOff {
        step: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
    },
    /// **Its person brought it back** (#1022 PR 4): Now.
    BroughtBack,
    /// **"I could do that for you"** (#1022 PR 7): an agent of the item's
    /// person offers to take it. It moves nothing, and shows under the item
    /// until answered.
    Offered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// **Its person answered an offer** (#1022 PR 7): `of` is the agent that
    /// offered. On a yes the harness makes the child.
    OfferAnswered {
        of: Party,
        yes: bool,
    },
    /// **A comment** (#1022 PR 7), on an item, by its person or the agent
    /// working it: it crosses the link, and it is no result.
    Commented {
        text: String,
    },
    /// **A note on a task** (#1071, LLD §1): one line of its notes, by
    /// whoever wrote it. It moves nothing, wakes nobody, and is no result.
    /// An older build skips the line, and the note is back on roll-forward.
    Noted {
        text: String,
    },
    /// **Its agent waits for its person's reply** (#1337): the work turn on
    /// it needs something only they can give -- "the new wording" -- and
    /// asks them for it. Its state stays `Claimed`; its card and its room
    /// say whom it waits for, and their next message in its chat hands it
    /// back ([`TaskAct::Replied`]). `since` is when the turn that waited
    /// began: a message of theirs from then on is one it hasn't read. An
    /// older build skips the line, as it does a note.
    Waiting {
        on: HumanId,
        what: String,
        since: u64,
    },
    /// **Its person replied** (#1337): the harness saw their message in the
    /// row's chat after its [`TaskAct::Waiting`], and hands the row back to
    /// its agent. By the harness alone. An older build skips the line.
    Replied {
        by: HumanId,
    },
    /// **Marked urgent or stat, or unmarked** (#1649): how far ahead of its
    /// agent's lane it goes, and on whose word. Its state stays as it is. An
    /// older build skips the line.
    Marked {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<Urgency>,
        word: HumanId,
    },
    /// **Paused for a stat task** (#1649): the harness stopped the turn on
    /// it so `for_task` could run at once. It stays `Claimed`, goes first
    /// after `for_task`, and its next turn picks up from its notes. By the
    /// harness alone. An older build skips the line.
    Paused {
        for_task: TaskId,
    },
    /// **Held while its agent is paused** (#2256 PR 6; D6): its person
    /// paused the agent, and the harness stopped the turn on it. `why` is
    /// `"paused"`. It stays `Claimed`, goes first in its queue when the agent
    /// is resumed, and its next turn picks up from its notes. By the harness
    /// alone. An older build skips the line.
    Held {
        why: String,
    },
    /// **A tag added** (#2080, §2): by whoever may note the row
    /// ([`authorize`]'s `"tag"`). It moves nothing, wakes nobody and is no
    /// result, and a duplicate or a sixth changes nothing. One tag an act,
    /// so its note says who added which. An older build skips the line.
    Tagged {
        tag: String,
    },
    /// **A tag taken off** (#2080, §2), by the same parties.
    Untagged {
        tag: String,
    },
}

/// Who a transition should wake.
///
/// **The load-bearing property.** Completion is a state transition, never an
/// answerable message: without this a board becomes chatter, because every
/// "done" invites a reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wakes {
    /// Whoever the work is now for.
    Addressee,
    /// Whoever asked for it.
    Poster,
    /// Nobody. A state change somebody will see when they look.
    Nobody,
}

impl TaskAct {
    /// A hand-on without a move note (the original personal-item format).
    pub fn reassigned(to: Party) -> Self {
        Self::Reassigned {
            to,
            reason: None,
            from_their_words: false,
        }
    }

    /// **A plain cancel**, with its note: not a stop (#1296, step 5).
    pub fn cancelled(note: Option<String>) -> TaskAct {
        TaskAct::Cancelled {
            note,
            stopped_for: None,
            replaced_by: None,
        }
    }

    /// **Whether this is a stop** (#1296, step 5): a cancel its agent made
    /// for its person, which starts no next-steps round.
    pub fn is_a_stop(&self) -> bool {
        matches!(
            self,
            TaskAct::Cancelled {
                stopped_for: Some(_),
                ..
            }
        )
    }

    /// Whose turn or glance this act is (see [`Wakes`]).
    ///
    /// **For agents a glance is not all** (#884 PR 2): an end also starts a
    /// round in the row's room (`vilago::next_steps`), which asks the agent
    /// who asked and the room's agents whether a next step is theirs. The
    /// wake is still the card's and the seat timeline's.
    pub fn wakes(&self) -> Wakes {
        match self {
            // New work, or work that just became somebody else's.
            // Asked of another person's agent: nobody, until they say yes.
            TaskAct::Created { asked: true, .. }
            | TaskAct::Reassigned {
                reason: Some(AgentMove { asked: true, .. }),
                ..
            } => Wakes::Nobody,
            TaskAct::Created { .. } | TaskAct::Reassigned { .. } | TaskAct::Allowed { .. } => {
                Wakes::Addressee
            }
            // An answer to the person who asked.
            TaskAct::Closed { .. } | TaskAct::Declined { .. } | TaskAct::Failed { .. } => {
                Wakes::Poster
            }
            // Visible when looked at; not worth anyone's attention now.
            TaskAct::Claimed | TaskAct::Cancelled { .. } | TaskAct::Reopened { .. } => {
                Wakes::Nobody
            }
            // **The person's own arranging** (#1022 PR 4, LLD §7): nothing
            // rings, and nobody is woken.
            TaskAct::Edited { .. } | TaskAct::PutOff { .. } | TaskAct::BroughtBack => Wakes::Nobody,
            // **An offer, its answer, a comment and a note** (#1022 PR 7;
            // #1071): none wakes anybody.
            TaskAct::Offered { .. }
            | TaskAct::OfferAnswered { .. }
            | TaskAct::Commented { .. }
            | TaskAct::Noted { .. } => Wakes::Nobody,
            // **A wait, and its reply** (#1337): the person is asked in the
            // chat, and the harness hands the row back itself.
            TaskAct::Waiting { .. } | TaskAct::Replied { .. } => Wakes::Nobody,
            // **A mark and a pause** (#1649): the lane reorders itself, and
            // a stat's lane is stopped by its watch, not by a wake.
            // **Held while its agent is paused** (#2256 PR 6): nothing
            // runs for it until its agent is resumed.
            TaskAct::Marked { .. } | TaskAct::Paused { .. } | TaskAct::Held { .. } => Wakes::Nobody,
            // **A tag** (#2080, §2): a note's kind of act.
            TaskAct::Tagged { .. } | TaskAct::Untagged { .. } => Wakes::Nobody,
        }
    }

    /// The state this transition moves a row into, or `None` for an act that
    /// leaves it where it is (#1022 PR 4: a date, Later and Now).
    pub fn state(&self) -> Option<State> {
        Some(match self {
            TaskAct::Created { asked: true, .. }
            | TaskAct::Reassigned {
                reason: Some(AgentMove { asked: true, .. }),
                ..
            } => State::Asked,
            TaskAct::Created { .. }
            | TaskAct::Reassigned { .. }
            | TaskAct::Reopened { .. }
            | TaskAct::Allowed { .. } => State::Open,
            TaskAct::Claimed => State::Claimed,
            TaskAct::Closed { .. } => State::Closed,
            TaskAct::Declined { .. } => State::Declined,
            TaskAct::Failed { .. } => State::Failed,
            TaskAct::Cancelled { .. } => State::Cancelled,
            TaskAct::Edited { .. }
            | TaskAct::PutOff { .. }
            | TaskAct::BroughtBack
            | TaskAct::Offered { .. }
            | TaskAct::OfferAnswered { .. }
            | TaskAct::Commented { .. }
            | TaskAct::Noted { .. }
            | TaskAct::Waiting { .. }
            | TaskAct::Replied { .. }
            | TaskAct::Marked { .. }
            | TaskAct::Paused { .. }
            | TaskAct::Held { .. }
            | TaskAct::Tagged { .. }
            | TaskAct::Untagged { .. } => return None,
        })
    }

    /// **What this act did, as a person reads it beside its note** (#535):
    /// "asked", "finished", "decided", and so on. Empty for the acts that
    /// carry no note.
    pub fn said(&self) -> &'static str {
        match self {
            TaskAct::Created { .. } => "asked",
            TaskAct::Closed { decided: true, .. } => "decided",
            TaskAct::Closed { .. } => "finished",
            TaskAct::Declined { dropped: true, .. } => "deleted",
            TaskAct::Declined { .. } => "handed back",
            TaskAct::Failed { .. } => "could not do it",
            TaskAct::Cancelled {
                stopped_for: Some(_),
                ..
            } => "stopped",
            TaskAct::Cancelled { .. } => "withdrew",
            TaskAct::Reopened { .. } => "reopened",
            TaskAct::Allowed { .. } => "said yes",
            TaskAct::Commented { .. } => "commented",
            TaskAct::Noted { .. } => "noted",
            TaskAct::Waiting { .. } => "waiting",
            TaskAct::Replied { .. } => "replied",
            TaskAct::Marked {
                level: Some(Urgency::Urgent),
                ..
            } => "marked urgent",
            TaskAct::Marked {
                level: Some(Urgency::Stat),
                ..
            } => "marked stat",
            TaskAct::Marked { level: None, .. } => "unmarked",
            TaskAct::Paused { .. } => "paused",
            TaskAct::Held { .. } => "held",
            TaskAct::Reassigned {
                reason: Some(_), ..
            } => "moved",
            TaskAct::Claimed
            | TaskAct::Reassigned { .. }
            | TaskAct::Edited { .. }
            | TaskAct::PutOff { .. }
            | TaskAct::BroughtBack
            | TaskAct::Offered { .. }
            | TaskAct::OfferAnswered { .. } => "",
            TaskAct::Tagged { .. } => "tagged",
            TaskAct::Untagged { .. } => "untagged",
        }
    }

    pub fn note(&self) -> Option<&str> {
        match self {
            TaskAct::Created { note, .. }
            | TaskAct::Cancelled { note, .. }
            | TaskAct::Reopened { note }
            | TaskAct::Allowed { note } => note.as_deref(),
            TaskAct::Closed { note, .. }
            | TaskAct::Declined { note, .. }
            | TaskAct::Failed { note, .. } => note.as_deref(),
            _ => None,
        }
    }

    /// The pointer, on the one act that carries it.
    ///
    /// Only `Created`. A pointer is set when a row is asked for and never
    /// changes after; `Reassigned` moves who it is for, not what it is about.
    pub fn pointer(&self) -> Option<&Pointer> {
        match self {
            TaskAct::Created { pointer, .. } => Some(pointer),
            _ => None,
        }
    }

    /// The rows this ask said it comes after. Empty for every act but a
    /// creation, and for a creation that named none.
    pub fn after(&self) -> &[TaskId] {
        match self {
            TaskAct::Created { after, .. } => after,
            _ => &[],
        }
    }

    /// Whether this act is the one that brings a row into being.
    pub fn creates(&self) -> bool {
        matches!(self, TaskAct::Created { .. })
    }

    /// What this act says it produced, in the room's folder.
    ///
    /// Only the three that END an attempt. A `Cancelled` row was withdrawn by
    /// its poster and a `Reopened` one is a request for attention -- neither is
    /// somebody reporting work, and letting them carry files would make "what
    /// came of this" mean two things.
    pub fn produced(&self) -> &[String] {
        match self {
            TaskAct::Closed { files, .. }
            | TaskAct::Declined { files, .. }
            | TaskAct::Failed { files, .. } => files,
            _ => &[],
        }
    }

    /// **The web links a close carries** (#1022 PR 8).
    pub fn links(&self) -> &[String] {
        match self {
            TaskAct::Closed { links, .. } => links,
            _ => &[],
        }
    }
}

/// A row: the fold of every transition touching one task.
///
/// **Derived, never stored.** The board is a view, so there is nothing that can
/// disagree with the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: TaskId,
    /// The flow in the Tasks app its button opens (#804), when it is one of
    /// [`FLOWS`]; see [`TaskAct::Created`]'s `opens`.
    pub opens: Option<String>,
    /// The request this row stands for, as `TaskAct::Created::approval` (#840).
    pub approval: Option<String>,
    pub verb: Verb,
    pub pointer: Pointer,
    pub state: State,
    /// Who asked. The actor of the `Created` transition.
    pub poster: Option<Party>,
    /// **Whose request it is** (#688), from its `Created`; `None` for a row
    /// written before rows recorded it.
    pub for_whom: Option<ForWhom>,
    /// Who it is for now — reassignment moves this.
    pub addressee: Party,
    /// The note on the ask, and the note on the return. Both, because "what you
    /// asked for" and "what I did" are different things a person needs.
    pub ask_note: Option<String>,
    pub outcome_note: Option<String>,
    /// The title it was asked with (#533), or `None` for a row made before
    /// titles existed. Read it through [`Row::headline`].
    pub title: Option<String>,
    /// **Every note on it, oldest first** (#535): the ask, and each act's
    /// since. `outcome_note` is only the latest of them after the ask.
    pub notes: Vec<RowNote>,
    /// **What the work actually produced**, as paths in the room's folder.
    ///
    /// Beside `outcome_note` and for the same reason the pair exists: the
    /// `pointer` says what a row is ABOUT, set when it is asked for, and this
    /// says what came of it. MEASURED before there was anywhere to put it -- pa
    /// finished the fibonacci work, the answer went into a close note, and the
    /// owner had to ask "where is PA's answer about the fibonacci numbers?"
    ///
    /// Carried on a DECLINE and a FAILURE too, not only a close. A row handed
    /// on with work already in it is worth inheriting; one handed on with a
    /// sentence is a row somebody starts again.
    ///
    /// No serde attribute: a `Row` is derived and never stored, so there is
    /// nothing here to be compatible with.
    pub produced: Vec<String>,
    /// **Where each of `produced` is** (#1022 PR 8): the room of the act that
    /// last named it, and who that was. `conv` moves with every act, so a
    /// comment after a close would point elsewhere.
    pub produced_in: std::collections::BTreeMap<String, crate::results::Place>,
    /// **The web links its closes carried** (#1022 PR 8), accumulated as
    /// `produced` is.
    pub links: Vec<String>,
    /// **What each act that ended an attempt made** (#1096), in order: its
    /// files and links as that act named them, by its sequence number --
    /// what the page draws under that act's words. An act that made
    /// nothing is not here.
    pub outputs: Vec<Output>,
    /// The sequence number of the most recent transition. **History ages by
    /// when a row last MOVED**, not by when it was created.
    ///
    /// A SEQUENCE NUMBER, and never a time. It orders rows and nothing else.
    pub last_moved: u64,
    /// **The room it last moved in.**
    ///
    /// Folded here rather than looked up by the caller, and that is the point
    /// of having it. It was looked up at the call site, twice, from two
    /// different inputs -- and the one on the wake path searched the
    /// incremental batch instead of the full history. A row released by
    /// [`crate::waiting_on`] has its `Created` below that batch by
    /// construction, so the lookup missed every time and fell back to a room
    /// nobody is in. MEASURED live 2026-09-17: a build row ran in
    /// `shared/unrouted/`, wrote its files there, and the room it was raised in
    /// was never told. A `Row` is folded from every transition for that task,
    /// so the answer is already here and there is nothing for a caller to
    /// choose wrongly.
    ///
    /// **Where it LAST moved, not where it was asked for.** A row asked for in
    /// one room and closed in another belongs to the room it was closed in,
    /// because that is where the person watching it is.
    ///
    /// **This moves, so nothing may route on it.** The reasoning above holds
    /// only while everyone involved is in the same room; the moment a row is
    /// worked or tapped from somewhere else, "where it last moved" stops
    /// answering "where does this row belong". [`Row::origin`] is that
    /// question, and the two are separated for that reason.
    pub conv: crate::ids::ConvId,
    /// **The conversation the row belongs to: where it was asked for.**
    ///
    /// Set from the `Created` transition and never touched again — the one
    /// fact about a row's place that cannot be moved by somebody acting on it
    /// from elsewhere. `conv` is where it last moved, which is a different
    /// question and a moving target.
    ///
    /// Everything that has to answer *"which room is this row's"* reads this:
    /// which board refreshes, which folder its files belong in, which timeline
    /// carries its context, and who may see it at all.
    ///
    /// No serde attribute, for the same reason as `produced`: a `Row` is
    /// derived from the transitions and never stored, so there is nothing on
    /// disk to stay compatible with.
    pub origin: crate::ids::ConvId,
    /// When it last moved, as a unix timestamp.
    ///
    /// **Separate from `last_moved`, and the separation is the whole point.**
    /// The board card renders this as an age, and it used to be handed
    /// `last_moved` -- a seq. Row #1 therefore read as 1 second past the epoch,
    /// and the card said `20710d`: today, minus 1970. Both are `u64`, so
    /// nothing caught it but a person looking at the card.
    ///
    /// That is also why [`Row::fold`] takes whole transitions rather than a
    /// tuple: two bare `u64`s side by side, one a seq and one a time, is the
    /// same mistake with a shorter fuse.
    pub moved_at: u64,
    /// **When it was asked for** (#1022 PR 3): its `Created` transition's
    /// time, kept through every later move. A list of live rows is newest
    /// created first.
    pub created_at: u64,
    /// **What kind of row it is** (#1022), from the verb and addressee it was
    /// raised with. Derived, never stored.
    pub kind: RowKind,
    /// A decision's options (#1021), from its `Created`.
    pub choices: Option<Choices>,
    /// **Its person deleted it** (#1022), until they restore it.
    pub dropped: bool,
    /// **When it is due** (#1022 PR 4), from its `Created` and its edits.
    pub due: Option<DueDate>,
    /// **Put off** (#1022 PR 4), until it is brought back or given a date.
    pub later: Option<Later>,
    /// **How it repeats** (#1022 PR 5), from its `Created` and its edits.
    pub repeat: Option<Repeat>,
    /// **Its person's own notes on it** (#1022 PR 5): `notes` on its `Created`
    /// and `Edited`, named apart from [`Row::notes`], the notes on its acts.
    pub person_notes: Option<String>,
    /// **The item this repeat was made from** (#1022 PR 5).
    pub repeats: Option<TaskId>,
    /// **The item this row works, as its agent's child** (#1022 PR 7).
    pub parent: Option<TaskId>,
    /// **Who titled it, when not its poster** (deploy's review of #1049).
    /// Read it through [`Row::titler`].
    pub titled_by: Option<Party>,
    /// **The message it was raised from** (#1937), as `Created` says.
    pub raised_from: Option<String>,
    /// **Offers to take it** (#1022 PR 7), one per agent, the newest each,
    /// until its person answers.
    pub offers: Vec<Offer>,
    /// **Who ended it, and when** (#1070, issues' request for the page's
    /// done band): the party and time of its last Closed, Failed, Declined
    /// or Cancelled; `None` and 0 while it is live. Derived.
    pub ended_by: Option<Party>,
    pub ended_at: u64,
    /// **Who last handed it on, and when** (#1072): the party and time of
    /// its last Reassigned; `None` and 0 before any. Derived.
    pub handed_by: Option<Party>,
    pub handed_at: u64,
    /// Distinguishes two assignments to the same holder, even in one second.
    pub handed_seq: u64,
    /// **Stopped by its agent for its person** (#1296, step 5): whom for, and
    /// what replaced it, while its end is that stop. Derived.
    pub stopped: Option<Stopped>,
    /// **Whose reply it waits for, and what for** (#1337), from its
    /// [`TaskAct::Waiting`] until it moves again or they reply. Derived.
    pub waiting: Option<Wait>,
    /// **The wait their reply ended** (#1337), from its [`TaskAct::Replied`]
    /// until it moves again or waits again: what the turn handed it back
    /// is told. Derived.
    pub answered: Option<Wait>,
    /// **Urgent or stat, on whose word** (#1649), from its last
    /// [`TaskAct::Marked`]. Derived.
    pub mark: Option<Mark>,
    /// **The stat task it was paused for** (#1649), from its
    /// [`TaskAct::Paused`] until it moves again. Derived.
    pub paused: Option<TaskId>,
    /// **Why it was held** (#2256 PR 6): `"paused"`, from its
    /// [`TaskAct::Held`] until it moves again. Derived.
    pub held: Option<String>,
    /// **The rows its ask said it comes after** (#1343), as its `Created`
    /// named them: what its line says it was added after. Never what it
    /// waits on now, which is [`crate::waiting_on`]'s to say.
    pub after: Vec<TaskId>,
    /// **Its tags, in the order they were added** (#2080, §2): its
    /// `Created`'s, then each [`TaskAct::Tagged`] and [`TaskAct::Untagged`],
    /// at most [`TAGS_MAX`](super::TAGS_MAX). Derived: a row from before has
    /// none.
    pub tags: Vec<String>,
}

/// **A row waiting for its person's reply** (#1337), as its
/// [`TaskAct::Waiting`] said: whom, what it needs from them, and since when
/// a message of theirs counts -- the start of the turn that waited.
#[derive(Clone, Debug, PartialEq)]
pub struct Wait {
    pub on: HumanId,
    pub what: String,
    pub since: u64,
    /// When it began waiting.
    pub at: u64,
}

/// **How far ahead of its agent's lane a row goes** (#1649): urgent goes
/// next, after the row running now; stat goes at once, and pauses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Urgency {
    Urgent,
    Stat,
}

impl Urgency {
    /// Its name, as `task_act` takes it and a card shows it.
    pub fn as_str(self) -> &'static str {
        match self {
            Urgency::Urgent => "urgent",
            Urgency::Stat => "stat",
        }
    }
}

/// **A row's mark** (#1649), from its last [`TaskAct::Marked`]: how far
/// ahead it goes, and on whose word.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub level: Urgency,
    /// Whose word it is: the person whose agent's work it is, on their card
    /// or in what they told one of their agents.
    pub word: HumanId,
    /// The mark's sequence number: urgent rows go in the order they were
    /// marked.
    pub seq: u64,
}

/// **A row its agent stopped for its person** (#1296, step 5), as its
/// `Cancelled` said.
#[derive(Clone, Debug, PartialEq)]
pub struct Stopped {
    pub for_whom: HumanId,
    /// What they want now, raised in its place, if anything was.
    pub replaced_by: Option<TaskId>,
}

/// **An offer to take an item** (#1022 PR 7): which agent, and what it said.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub by: Party,
    pub note: Option<String>,
    pub at: u64,
}

/// **One note on a row** (#535): who wrote it, on which act, when, and what
/// it says.
#[derive(Clone, Debug, PartialEq)]
pub struct RowNote {
    pub by: Option<Party>,
    /// [`TaskAct::said`] of the act it came with.
    pub act: &'static str,
    pub at: u64,
    /// **The sequence number of the act it came with** (#1096): which of
    /// [`Row::outputs`] is that act's.
    pub seq: u64,
    pub text: String,
}

/// **What one act made** (#1096): the files and links a close, a failure or
/// a hand-back named, and who named them.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub seq: u64,
    pub by: Option<Party>,
    pub files: Vec<String>,
    pub links: Vec<String>,
}

impl RowNote {
    /// **A line on the task** (#1071): a note, or a comment from before
    /// notes -- what someone said on it, apart from what an act said.
    pub fn is_line(&self) -> bool {
        matches!(self.act, "noted" | "commented" | "moved")
    }
}

/// **The longest note, in characters** (#535): Yuki's number, for every note,
/// whoever writes it. MEASURED, the longest note on base was 395.
pub const NOTE_MAX: usize = 500;

/// **The longest notes on an item** (#1022 PR 5, LLD §1): four notes' worth,
/// counted in characters as a person counts them.
pub const NOTES_MAX: usize = NOTE_MAX * 4;

/// Why `notes` can't be kept, or `Ok`.
pub fn check_notes(notes: &str) -> Result<(), String> {
    let n = notes.chars().count();
    if n > NOTES_MAX {
        Err(format!(
            "notes are at most {NOTES_MAX} characters; these are {n}"
        ))
    } else {
        Ok(())
    }
}

/// **The flows a row's button may open in the Tasks app** (#804, §I of
/// `docs/designs/2026-10-04-tasks-app.md`). A row is given one only from this
/// list, and one read back that is not on it is no flow.
pub const FLOWS: [&str; 10] = [
    "new-agent",
    "setup-openrouter",
    "setup-openai",
    "setup-ollama-cloud",
    "setup-ollama",
    "setup-gmail",
    "setup-claude",
    // A person's Codex on their ChatGPT plan (#986, #990 review).
    "setup-codex",
    // The Ideas list: an invited person's "learn about ideas" (#1001).
    "ideas",
    // A website login an agent asked its person to add (#1201).
    "setup-site",
];

/// Whether `o` is one of [`FLOWS`].
pub fn is_a_flow(o: &str) -> bool {
    FLOWS.contains(&o)
}

/// **A note, checked** (#535): at most [`NOTE_MAX`] characters. The error
/// says the limit, for the tool or the card to hand back.
pub fn check_note(note: Option<&str>) -> Result<(), String> {
    let n = note.map_or(0, |n| n.chars().count());
    if n > NOTE_MAX {
        return Err(format!(
            "a note is at most {NOTE_MAX} characters; this one is {n}. Anything longer \
             belongs in the file the pointer names"
        ));
    }
    Ok(())
}

/// The longest title a row may have, in characters (#533): 300 (Yuki,
/// 2026-10-23; 60 before). A2A's Task has no name to match, and no length
/// on any string.
pub const TITLE_MAX: usize = 300;

/// **The longest option a decision may offer**, in characters (#1021): a
/// chip the person taps, so 60, whatever a title's length.
pub const OPTION_MAX: usize = 60;

/// **A row's title, checked** (#533): one line of 1 to [`TITLE_MAX`]
/// characters, trimmed. The error says the rule, for the tool to hand back.
///
/// **One line means nothing a client may draw as a break**, not only `\n`:
/// the title goes into lines the harness posts ("j2 asked Yuki: <title>") and
/// into prompts, and a U+2028 in it would show a second line that looks like
/// one the harness wrote. [`crate::edits::breaks_a_line`] is that set.
///
/// **And legible** (deploy's review, as #1187's `one_line`): control
/// characters other than the breaks it refuses, and the bidi-format marks,
/// are dropped first, so none is kept to be echoed. Rows written before keep
/// what they have.
pub fn title(s: &str) -> Result<String, String> {
    let kept = crate::text::legible(s);
    let t = kept.trim();
    if t.is_empty() {
        return Err("a title is required: one line saying what the task is, e.g. \"pick an image provider\"".into());
    }
    if t.contains('\n') || t.chars().any(crate::edits::breaks_a_line) {
        return Err("a title is one line".into());
    }
    let n = t.chars().count();
    if n > TITLE_MAX {
        return Err(format!(
            "a title is at most {TITLE_MAX} characters; this one is {n}"
        ));
    }
    Ok(t.to_string())
}

/// **`n`'s ask, then its newest, `max` in all** ([`Row::recent_notes`] and
/// [`Row::act_notes`]): all of them when there are no more than `max`.
fn ask_then_newest(n: Vec<&RowNote>, max: usize) -> Vec<&RowNote> {
    if n.len() <= max || max == 0 {
        return n[n.len().saturating_sub(max)..].to_vec();
    }
    match n.first() {
        Some(ask) if ask.act == "asked" => std::iter::once(*ask)
            .chain(n[n.len() - (max - 1)..].iter().copied())
            .collect(),
        _ => n[n.len() - max..].to_vec(),
    }
}

impl Row {
    /// **The ask, then the most recent notes, `max` in all** (#535): what an
    /// agent is shown. The last `max` alone would drop the ask once a row has
    /// been handed back and reopened a few times, and the ask is what the work
    /// is (`deploy`, on #569). All of them when there are no more than `max`.
    pub fn recent_notes(&self, max: usize) -> Vec<&RowNote> {
        ask_then_newest(self.notes.iter().collect(), max)
    }

    /// **Its lines** (#1071, LLD §6): the last `max`, oldest first.
    pub fn lines(&self, max: usize) -> Vec<&RowNote> {
        let all: Vec<&RowNote> = self.notes.iter().filter(|n| n.is_line()).collect();
        all[all.len().saturating_sub(max)..].to_vec()
    }

    /// **What a child reads on its item** (#1071, LLD §6 and proposed 10):
    /// the item's lines, and the notes its person wrote on the item's
    /// children -- the one working it, or one that ended before a Not done
    /// yet -- oldest first, the last `max`. Only this item's children in
    /// `kin` count, and of theirs only notes and moves: a child's `commented`
    /// ones were copies of its item's (the old mirror).
    pub fn lines_with_children<'a>(&'a self, kin: &'a [Row], max: usize) -> Vec<&'a RowNote> {
        let mut all: Vec<&RowNote> = self.notes.iter().filter(|n| n.is_line()).collect();
        all.extend(
            kin.iter()
                .filter(|c| c.parent.as_ref() == Some(&self.id))
                .flat_map(|c| {
                    c.notes
                        .iter()
                        .filter(|n| matches!(n.act, "noted" | "moved"))
                }),
        );
        all.sort_by_key(|n| n.at);
        all[all.len().saturating_sub(max)..].to_vec()
    }

    /// **What its acts said** (#1071): [`Row::recent_notes`]' choice among
    /// the notes that aren't lines -- the ask first, then the newest.
    pub fn act_notes(&self, max: usize) -> Vec<&RowNote> {
        ask_then_newest(self.notes.iter().filter(|n| !n.is_line()).collect(), max)
    }

    /// **The person this row is for, when that is not its addressee's own
    /// person** (#688): Mia, on a row Mia asked Yuki's j1 for. `None` for a
    /// row for the addressee's person, a stranger's or the harness's, and
    /// one from before rows recorded it.
    pub fn for_someone_else(&self) -> Option<&HumanId> {
        let doers = match &self.addressee {
            Party::Human { human } => human,
            Party::Agent { instance } => &instance.human,
        };
        match &self.for_whom {
            Some(ForWhom::Person { human, .. }) if human != doers => Some(human),
            _ => None,
        }
    }

    /// **The visitor who asked for this row** (#971 PR 4b), when one did.
    pub fn asked_by(&self) -> Option<&AskedBy> {
        match &self.for_whom {
            Some(ForWhom::Stranger { visitor }) => visitor.as_ref(),
            _ => None,
        }
    }

    /// **What the row is called where a person reads it** (#533): its title,
    /// or its pointer for a row made before titles existed.
    /// **Whose words its title is** (deploy's review of #1049): who titled
    /// it, or its poster.
    pub fn titler(&self) -> Option<&Party> {
        self.titled_by.as_ref().or(self.poster.as_ref())
    }

    pub fn headline(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.pointer.0)
    }

    /// Folds transitions, oldest first, into a row. `None` if the first one is
    /// not a `Created` — a row cannot exist without the act that made it.
    pub fn fold<'a>(acts: impl IntoIterator<Item = &'a Transition>, id: &TaskId) -> Option<Row> {
        let mut row: Option<Row> = None;
        for t in acts {
            let (seq, actor, act) = (t.seq, t.by.clone(), &t.act);
            match (&mut row, act) {
                (
                    None,
                    TaskAct::Created {
                        verb,
                        pointer,
                        to,
                        note,
                        // Read off the TRANSITION by `waiting_on`, not folded
                        // onto the row for that: it is a fact about the ask,
                        // and it stops mattering the moment the row is handed
                        // out. Kept as [`Row::after`] only for the words a
                        // person reads (#1343).
                        after,
                        // Read off the transition by `next_steps`, as `after`
                        // is (#884 PR 2): facts about where it was raised.
                        follows: _,
                        within: _,
                        choices,
                        title,
                        for_whom,
                        asked,
                        opens,
                        approval,
                        due,
                        repeat,
                        notes,
                        repeats,
                        parent,
                        titled_by,
                        raised_from,
                        from_their_words: _,
                        tags,
                    },
                ) => {
                    row = Some(Row {
                        opens: opens.clone().filter(|o| is_a_flow(o)),
                        approval: approval.clone(),
                        id: id.clone(),
                        verb: *verb,
                        pointer: pointer.clone(),
                        state: if *asked { State::Asked } else { State::Open },
                        poster: actor.clone(),
                        for_whom: for_whom.clone(),
                        addressee: to.clone(),
                        ask_note: note.clone(),
                        title: title.clone(),
                        notes: note
                            .iter()
                            .map(|n| RowNote {
                                by: actor.clone(),
                                act: "asked",
                                at: t.at,
                                seq,
                                text: n.clone(),
                            })
                            .collect(),
                        outcome_note: None,
                        produced: Vec::new(),
                        produced_in: Default::default(),
                        outputs: Vec::new(),
                        links: Vec::new(),
                        last_moved: seq,
                        moved_at: t.at,
                        created_at: t.at,
                        conv: t.conv.clone(),
                        // The only place this is ever written. The arm below
                        // moves `conv` on every transition and deliberately
                        // does not touch this one.
                        origin: t.conv.clone(),
                        kind: RowKind::of(*verb, to),
                        choices: choices.clone(),
                        dropped: false,
                        due: due.clone(),
                        later: None,
                        repeat: repeat.clone(),
                        person_notes: notes.clone(),
                        repeats: repeats.clone(),
                        parent: parent.clone(),
                        titled_by: titled_by.clone(),
                        raised_from: raised_from.clone(),
                        offers: Vec::new(),
                        ended_by: None,
                        ended_at: 0,
                        handed_by: None,
                        handed_at: 0,
                        handed_seq: 0,
                        stopped: None,
                        waiting: None,
                        answered: None,
                        mark: None,
                        paused: None,
                        held: None,
                        after: after.clone(),
                        // **Each once, at most five, as written** (#2080, §2):
                        // a line written by hand or by another build folds
                        // to what the acts would have made.
                        tags: tags.iter().fold(Vec::new(), |mut kept, t| {
                            super::tags::add_tag(&mut kept, t);
                            kept
                        }),
                    });
                }
                // A transition before the row exists is not a row.
                (None, _) => continue,
                (Some(r), _) => r.step(t),
            }
        }
        row
    }
}

/// What the move added to the row. Keep the priority decision made under
/// the board lock so replay never depends on today's queues or names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMove {
    pub line: String,
    pub asked: bool,
    pub level: Option<Urgency>,
}
