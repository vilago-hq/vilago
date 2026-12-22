//! Who may see which rows, and the harness passes that read them all.

use super::authority::parties;
use super::fold::fold_rows;
use super::model::{ForWhom, Party, Row, TaskId};
use super::store::{Tasks, Transition};
use crate::ids::HumanId;

/// **Whether this party may see this row at all**, which is a different
/// question from whether it may act on it.
///
/// [`authorize`] gates WHO MAY DO WHAT and has never gated who may read. The
/// store is deliberately global -- one file for every conversation, which is
/// what makes a task the channel -- so without this a task id is enough to
/// reach any row in it, and every `assign_task` reply hands one out.
///
/// **The rule: a row is yours if you are a party to it, or if the room it
/// belongs to is one you are in.**
///
/// `member_of` is the set of conversations this party is in, resolved by the
/// harness once per turn and passed down. It is a parameter rather than
/// something looked up here because membership is a dc-core question and this
/// crate has no dc-core -- which is also what keeps this function testable
/// without one.
///
/// **[`Row::origin`], not [`Row::conv`]**: a row has two conversations and
/// only one of them stays put. Reading the one that moves would make who can
/// see a row depend on who last touched it.
///
/// Lives here rather than in the tool handlers because the board card's taps
/// reach `authorize` and reach no handler -- the card is the weaker path (its
/// actor is a claim, not a resolved identity), so a rule the handlers enforce
/// and the card skips is enforced on the wrong one of the two.
///
/// **Rooms are compared by the name they go by now** (#572,
/// [`Humans::current_name`](crate::Humans::current_name)): a row raised in a
/// one-to-one before its person's address moved has the chat's old name, and
/// `member_of` holds the new one.
pub fn may_see(
    row: &Row,
    who: &Party,
    member_of: &std::collections::BTreeSet<crate::ids::ConvId>,
    names: &crate::Humans,
) -> bool {
    if row.addressee == *who || row.poster.as_ref() == Some(who) {
        return true;
    }
    let here = names.current_name(&row.origin);
    member_of.iter().any(|m| names.current_name(m) == here)
}

/// **Whether every person in a group may see this row** (#688), which is
/// what a group's board card is sent: a webXDC update reaches every member
/// of its chat, so a row the page hid would still be on each device.
///
/// A person may see a row raised in this group, a row that is for them, and
/// a row whose poster or addressee is theirs or them. A row raised in
/// another room is left out unless that holds for everyone here: whether
/// they are all in that room too is a dc-core question this crate cannot
/// ask, so it is answered no. With one person on the install every row
/// passes, since every agent is theirs.
pub fn all_may_see(
    row: &Row,
    card: &crate::ids::ConvId,
    people: &[HumanId],
    names: &crate::Humans,
) -> bool {
    if names.current_name(&row.origin) == names.current_name(card) {
        return true;
    }
    let whose = |p: &Party| match p {
        Party::Human { human } => human.clone(),
        Party::Agent { instance } => instance.human.clone(),
    };
    people.iter().all(|person| {
        matches!(&row.for_whom, Some(ForWhom::Person { human, .. }) if human == person)
            || row.poster.as_ref().map(whose).as_ref() == Some(person)
            || whose(&row.addressee) == *person
    })
}

/// **What an envoy sees where it is** (#971, option A; Yuki, 2026-10-20): a
/// row raised in a direct chat only in that chat. Outside any chat, none.
/// Any other row as an agent sees it. So nothing asked of it
/// in a direct chat is read back in a group, a group's view of its person's
/// list leaves out what they said in their chats with their agents, and
/// what a resident asks it in their own direct chat stays there (the final
/// review's I2).
///
/// **And none of its person's rows from anywhere else** (Yuki, 2026-10-24:
/// "envoys shouldn't see my rows"): not those of their chats with their
/// other agents, even in its own one-to-one with them, nor their items
/// between them and another person, unless it is a party to one.
pub fn envoy_sees(
    row: &Row,
    envoy: &crate::ids::InstanceKey,
    here: Option<&crate::ids::ConvId>,
    names: &crate::Humans,
) -> bool {
    if row.origin.people().is_some() {
        let me = Party::Agent {
            instance: envoy.clone(),
        };
        return row.addressee == me || row.poster.as_ref() == Some(&me);
    }
    !row.origin.is_direct()
        || here.is_some_and(|h| names.current_name(h) == names.current_name(&row.origin))
}

/// **Where an envoy works an item handed to it** (#971, option A; the final
/// review's I1): in the group it was raised in, or in its one-to-one with its
/// person when it was raised there. Never anywhere else, so an item from
/// another direct chat, or one between two people, isn't handed to it: worked
/// in its seat, its one-to-one's talk would reach that item's result.
pub fn envoy_works_at(
    item: &Row,
    envoy: &crate::ids::InstanceKey,
    names: &crate::Humans,
) -> Option<crate::ids::ConvId> {
    let seat = names.seat_of(envoy)?;
    if names.current_name(&item.origin) == names.current_name(&seat) {
        return Some(seat);
    }
    (!item.origin.is_direct() && item.origin.people().is_none()).then(|| item.origin.clone())
}

/// **Where an envoy acts on a row** (#971, option A): from the row's own
/// chat, or between two groups. A note from a direct chat never lands on
/// another chat's row, nor one from anywhere else on a direct chat's row.
pub fn envoy_acts_on(row: &Row, here: &crate::ids::ConvId, names: &crate::Humans) -> bool {
    names.current_name(here) == names.current_name(&row.origin)
        || (!here.is_direct() && !row.origin.is_direct())
}

/// **Where a row lives** (#1022): its person's, when it was raised in an
/// agent's one-to-one with its own person and its person is alone on it;
/// otherwise its room's. Read from [`Row::origin`], which never moves, so
/// every row has one, whenever it was written. (A pair's, for a task between
/// two people, comes with them; a seat's row with someone else on it now is
/// [`Scope::Given`].)
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Personal {
        human: HumanId,
    },
    Room {
        conv: crate::ids::ConvId,
    },
    /// **Between two people** (#1022 PR 6): a task one gives the other with
    /// no room of both to hold it -- on their own cards, and nobody else's.
    Pair {
        a: HumanId,
        b: HumanId,
    },
    /// **A person's own item, handed on** (#1070, LLD §1): raised in a
    /// seat, with someone besides its person on it now. Seen as a pair's
    /// row is: by its parties and their agents, on their own cards, never
    /// on a room's.
    Given {
        people: Vec<HumanId>,
    },
}

impl Row {
    /// This row's [`Scope`].
    pub fn scope(&self, names: &crate::Humans) -> Scope {
        if let Some((a, b)) = self.origin.people() {
            return Scope::Pair {
                a: HumanId(a.to_string()),
                b: HumanId(b.to_string()),
            };
        }
        match names.seat_owner(&self.origin) {
            // **Personal while its person is alone on it** (#1070): handed
            // to someone else, it is theirs too.
            Some(human) => {
                let people = parties(self);
                if people == std::slice::from_ref(&human) {
                    Scope::Personal { human }
                } else {
                    Scope::Given { people }
                }
            }
            None => Scope::Room {
                conv: self.origin.clone(),
            },
        }
    }
}

/// **Who a read is for** (#1022). Outside vilago-core, every read of the store
/// names one, and gets only what that party may see.
pub enum Viewer<'a> {
    /// An agent: a row it may see ([`may_see`]: a party to it, or in its
    /// room), or one raised in its own person's one-to-one with one of
    /// their agents.
    Agent {
        key: &'a crate::ids::InstanceKey,
        member_of: &'a std::collections::BTreeSet<crate::ids::ConvId>,
        names: &'a crate::Humans,
        /// **The chat it reads in** (#971), or `None` outside any: an
        /// envoy sees a direct chat's rows only there ([`envoy_sees`]).
        here: Option<&'a crate::ids::ConvId>,
    },
    /// A person: a row they, or an agent of theirs, is party to, or one for them.
    Person { human: &'a HumanId },
    /// A room's card, whose updates reach every member: a row touched in the
    /// room that every person in it may see ([`all_may_see`]), and with
    /// anybody else there, only a row raised in it.
    Room {
        conv: &'a crate::ids::ConvId,
        persons: &'a [HumanId],
        strangers: bool,
        names: &'a crate::Humans,
    },
}

pub(super) fn whose(p: &Party) -> &HumanId {
    match p {
        Party::Human { human } => human,
        Party::Agent { instance } => &instance.human,
    }
}

impl Viewer<'_> {
    /// `envoy`: whether an agent viewer is an envoy, asked once a view.
    fn sees(&self, r: &Row, touched: &std::collections::BTreeSet<TaskId>, envoy: bool) -> bool {
        match self {
            // **The LLD's table** (deploy, reviewing #1032): its rooms, the
            // rows it is party to ([`may_see`]), and its person's rows in
            // their one-to-ones with their agents. Not every row for its
            // person: one in another person's room carries that side's notes.
            Viewer::Agent {
                key,
                member_of,
                names,
                here,
            } => {
                // **An envoy's direct chats stay there** (#971, option A),
                // whatever else would show it the row.
                if envoy && !envoy_sees(r, key, *here, names) {
                    return false;
                }
                // **And a group's row only from a group it works in** (#971
                // dedicated envoys; deploy's review of #1160, I3): its
                // `member_of`, which for an envoy holds only its group and its
                // person's own, whoever the row is for.
                if envoy
                    && !r.origin.is_direct()
                    && r.origin.people().is_none()
                    && !member_of
                        .iter()
                        .any(|m| names.current_name(m) == names.current_name(&r.origin))
                {
                    return false;
                }
                let me = Party::Agent {
                    instance: (*key).clone(),
                };
                match r.scope(names) {
                    // **A pair's row: its parties' agents** (#1022 PR 6): who
                    // gave it and who has it now -- not the two its origin
                    // names (the final review's I1) -- and never by a room,
                    // whatever `member_of` says.
                    // **A seat's item handed on, too** (#1070, LLD §1).
                    Scope::Pair { .. } | Scope::Given { .. } => parties(r).contains(&key.human),
                    scope => {
                        may_see(r, &me, member_of, names)
                            || scope
                                == Scope::Personal {
                                    human: key.human.clone(),
                                }
                    }
                }
            }
            Viewer::Person { human } => {
                whose(&r.addressee) == *human
                    || r.poster.as_ref().is_some_and(|p| whose(p) == *human)
                    || matches!(&r.for_whom, Some(ForWhom::Person { human: h, .. }) if h == *human)
            }
            // **A person's own row only where they are** (#1022, the LLD's
            // table): never on a card whose chat they are not in, and where
            // they are, only as every person there may see it.
            Viewer::Room {
                conv,
                persons,
                strangers,
                names,
            } => {
                touched.contains(&r.id)
                    && match r.scope(names) {
                        Scope::Personal { human } => persons.contains(&human),
                        Scope::Room { .. } => true,
                        // **Never on a room's card** (#1022 PR 6, LLD §2),
                        // nor a seat's item handed on (#1070, LLD §1).
                        Scope::Pair { .. } | Scope::Given { .. } => false,
                    }
                    && if *strangers {
                        names.current_name(&r.origin) == names.current_name(conv)
                    } else {
                        all_may_see(r, conv, persons, names)
                    }
            }
        }
    }
}

/// **What one viewer may see of the store** (#1022): its rows, newest
/// activity first, and their moves.
#[derive(Clone, Debug, Default)]
pub struct View {
    rows: Vec<Row>,
    moves: Vec<Transition>,
}

impl View {
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
    pub fn into_rows(self) -> Vec<Row> {
        self.rows
    }
    pub fn row(&self, id: &TaskId) -> Option<&Row> {
        self.rows.iter().find(|r| &r.id == id)
    }
    /// The moves of these rows, oldest first.
    pub fn moves(&self) -> &[Transition] {
        &self.moves
    }
    /// [`Tasks::for_party`], within this view.
    pub fn for_party(&self, who: &Party) -> Vec<Row> {
        self.rows
            .iter()
            .filter(|r| &r.addressee == who)
            .cloned()
            .collect()
    }
    /// [`Tasks::posted_by`], within this view.
    pub fn posted_by(&self, who: &Party) -> Vec<Row> {
        self.rows
            .iter()
            .filter(|r| r.poster.as_ref() == Some(who))
            .cloned()
            .collect()
    }
    /// The rows touched in `conv`'s chat under any name it has had, within
    /// this view (the old `board_in`).
    pub fn board_in(&self, conv: &crate::ids::ConvId, names: &crate::Humans) -> Vec<Row> {
        let here = names.current_name(conv);
        let touched: std::collections::BTreeSet<&TaskId> = self
            .moves
            .iter()
            .filter(|t| names.current_name(&t.conv) == here)
            .map(|t| &t.id)
            .collect();
        self.rows
            .iter()
            .filter(|r| touched.contains(&r.id))
            .cloned()
            .collect()
    }
}

/// **The harness passes that read every row** (#1022), each named, so that
/// reading everything is a decision someone reviewed, not a habit. What one
/// of them shows anybody comes from a [`View`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sweep {
    /// The moves since the wake cursor: who each wakes, and the cards they touched.
    Wakes,
    /// Boot: claims a restart dropped, next steps owed, approvals to settle.
    Boot,
    /// The housekeeping tick: stranded rows, and rows back from an install or a hold.
    Tick,
    /// Handing rows out and running them: order, waits and hand-offs install-wide.
    HandOut,
    /// A next-step round: which ends start it, and how long its chain has run.
    NextSteps,
    /// **A row raised for another person's agent, or by an envoy** (#2051):
    /// how many such hand-offs in a row it would follow, up the rows its
    /// turn works inside.
    HandOffs,
    /// **A running work turn's own row** (#1296, step 1): whether somebody
    /// else cancelled it or gave it away while it ran.
    Watch,
    /// **The rows a stopped turn raised** (#1296, step 6), named on its
    /// `Stopped` line.
    Stopped,
    /// **A chat's rows that ran on branches** (#2256 PR 3, D4): whether
    /// each has ended, and what it made, for the trunk's next turn.
    Fold,
}

/// Everything, for a [`Sweep`].
pub struct Swept {
    pub all: Vec<Transition>,
    pub rows: Vec<Row>,
}

impl Tasks {
    /// What `v` may see (#1022).
    pub fn view(&self, v: &Viewer) -> anyhow::Result<View> {
        let all = self.all_raw()?;
        let touched: std::collections::BTreeSet<TaskId> = match v {
            Viewer::Room { conv, names, .. } => {
                let here = names.current_name(conv);
                all.iter()
                    .filter(|t| names.current_name(&t.conv) == here)
                    .map(|t| t.id.clone())
                    .collect()
            }
            _ => Default::default(),
        };
        // **Once a view, not once a row** (the final review's M5): every
        // agent's read asks.
        let envoy = matches!(v, Viewer::Agent { key, names, .. } if names.is_envoy(key));
        let rows: Vec<Row> = fold_rows(&all)
            .into_iter()
            .filter(|r| v.sees(r, &touched, envoy))
            .collect();
        let seen: std::collections::BTreeSet<TaskId> = rows.iter().map(|r| r.id.clone()).collect();
        let moves = all.into_iter().filter(|t| seen.contains(&t.id)).collect();
        Ok(View { rows, moves })
    }

    /// Everything, for one of the named harness passes (#1022).
    pub fn sweep(&self, why: Sweep) -> anyhow::Result<Swept> {
        let _ = why;
        let all = self.all_raw()?;
        let rows = fold_rows(&all);
        Ok(Swept { all, rows })
    }

    /// **Every room a row was raised in, and nothing else about any row**
    /// (#1022): what the harness asks dc-core whether an agent is in.
    pub fn origins(&self) -> anyhow::Result<std::collections::BTreeSet<crate::ids::ConvId>> {
        Ok(self.rows_raw()?.into_iter().map(|r| r.origin).collect())
    }
}
