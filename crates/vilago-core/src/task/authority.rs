//! Who may do what to a row, and handing one on or back.

use super::action::Action;
use super::model::{ForWhom, Party, Row, RowKind, State, TaskId, Urgency};
use super::store::{NewRow, Tasks, Transition};
use super::view::{envoy_works_at, whose, Scope};
use crate::ids::HumanId;

/// **The acts that end a row, or bring an ended one back to work** (#1529,
/// B6): refused by [`authorize`] on a row that has ended. Reopen is how an
/// ended row comes back. A note and a restore are taken on an ended row, and
/// the other acts check its state in their own arms.
const ENDS_OR_REVIVES: [&str; 7] = [
    "claim", "close", "decide", "decline", "fail", "cancel", "reassign",
];

/// What [`authorize`] says to one of [`ENDS_OR_REVIVES`] on an ended row.
pub(super) const ALREADY_ENDED: &str = "This has already ended: reopen it first";

/// **The acts the state table speaks to** (#1604): [`State::allows`] says in
/// which states each is done. The others -- a note, a wait, a stop, an
/// answer, a person's own acts on their item -- are [`authorize`]'s alone.
pub const IN_THE_STATE_TABLE: [Action; 8] = [
    Action::Claim,
    Action::Close,
    Action::Decide,
    Action::Decline,
    Action::Fail,
    Action::Reassign,
    Action::Cancel,
    Action::Reopen,
];

/// What [`state_allows`] says to a reopen of a row that hasn't ended (#1604,
/// Yuki 2026-11-14): a live row isn't reopened, so its poster can't pull a
/// claimed one back from whoever is working it. Withdrawing it, or handing
/// it to somebody else, is how it is taken back.
pub const NOT_FINISHED: &str =
    "This isn't finished, so there is nothing to reopen: cancel it, or reassign it on its card";

/// **The one case the state table refuses that [`Tasks::apply`] still
/// writes** (#1604, Yuki 2026-11-14): its addressee's claim of a row it
/// already holds. It moves nothing, and the harness claims a row for its
/// agent before the work turn, so refusing it would only be a false error.
fn its_addressee_claims_it_again(row: &Row, who: &Party, action: Action) -> bool {
    action == Action::Claim && row.state == State::Claimed && &row.addressee == who
}

/// **A person's item handed back is theirs to delete or hand on** (#1618;
/// #1617's review): [`authorize`]'s handed-back rule lets its poster or giver
/// cancel or reassign it once it is Declined, and their tap does. A
/// person's, never an agent's.
fn a_handed_back_item_is_its_persons(row: &Row, who: &Party, action: Action) -> bool {
    let Party::Human { human } = who else {
        return false;
    };
    matches!(action, Action::Cancel | Action::Reassign)
        && row.state == State::Declined
        && row.kind.is_a_persons()
        && (row.poster.as_ref() == Some(who) || giver(row).as_ref() == Some(human))
}

/// **A person's reopen of their unfinished work** (#1618): of a row that
/// isn't finished, one they posted or gave, or their own agent's.
/// [`authorize`] allows it and a tap writes it. The card draws no Reopen on a
/// live row, so only a stale card's tap does it; on a Claimed row it puts the
/// row back to Open under whoever is working it. **Yuki kept it** (2026-11-15,
/// on #1625): a person's tap may still reopen their unfinished work, and only
/// an agent's is refused ([`NOT_FINISHED`]).
fn a_persons_reopen_of_unfinished_work(row: &Row, who: &Party, action: Action) -> bool {
    let Party::Human { human } = who else {
        return false;
    };
    let its_agents_person = row.kind == RowKind::Agent
        && matches!(&row.addressee, Party::Agent { instance } if instance.human == *human);
    action == Action::Reopen
        && matches!(row.state, State::Open | State::Claimed)
        && (row.poster.as_ref() == Some(who)
            || giver(row).as_ref() == Some(human)
            || its_agents_person)
}

/// **Whether `row`'s state lets `who` do `action`** (#1604): [`State::allows`]
/// for the acts it speaks to ([`IN_THE_STATE_TABLE`]), but for
/// [`its_addressee_claims_it_again`], [`a_handed_back_item_is_its_persons`]
/// and [`a_persons_reopen_of_unfinished_work`] (#1618), which Yuki kept.
/// Whether `who` may do it at all is [`authorize`]'s; [`Tasks::apply`] asks
/// both.
///
/// An agent's reopen of a row that is still open or claimed is refused in
/// [`NOT_FINISHED`]'s words: `authorize` allows it, and before #1604
/// `task_act` wrote it.
pub fn state_allows(row: &Row, who: &Party, action: Action) -> Result<(), String> {
    if !IN_THE_STATE_TABLE.contains(&action)
        || row.state.allows(action)
        || its_addressee_claims_it_again(row, who, action)
        || a_handed_back_item_is_its_persons(row, who, action)
        || a_persons_reopen_of_unfinished_work(row, who, action)
    {
        Ok(())
    } else if action == Action::Reopen && !row.state.is_terminal() {
        Err(NOT_FINISHED.to_string())
    } else {
        Err(format!(
            "This is {}, and that doesn't take {action}",
            format!("{:?}", row.state).to_lowercase()
        ))
    }
}

/// **What the state table lets the harness write** (#1626): a move the
/// harness makes itself, by nobody or on somebody's behalf -- an approval
/// decided, an ask answered, a held call's end, a site ask's login, a handed
/// item's end. [`State::allows`] for the acts it speaks to
/// ([`IN_THE_STATE_TABLE`]): a person's no to a work ask among them, which
/// `asks::decline` writes while the row is still Asked (#1660). [`authorize`]
/// isn't asked: the harness is no party to the row.
pub fn harness_state_allows(row: &Row, action: Action) -> bool {
    !IN_THE_STATE_TABLE.contains(&action) || row.state.allows(action)
}

/// **At most this many urgent rows wait in one agent's lane** (#1649, Yuki
/// 2026-11-18): its rows in one room.
pub const URGENT_PER_LANE: usize = 3;

/// **What the limits leave room for** (#1649, Yuki 2026-11-18): at most
/// [`URGENT_PER_LANE`] urgent rows live in an agent's lane -- its rows from
/// one room -- and one stat at a time per agent. Asked by [`Tasks::apply`]
/// under the store's lock, with every row, after [`authorize`]; every
/// other act passes.
pub fn marks_allow(rows: &[Row], row: &Row, action: Action) -> Result<(), String> {
    let others = || {
        rows.iter().filter(|r| {
            r.id != row.id
                && r.addressee == row.addressee
                && matches!(r.state, State::Open | State::Claimed)
        })
    };
    let marked = |r: &&Row, level: Urgency| r.mark.as_ref().is_some_and(|m| m.level == level);
    match action {
        Action::Urgent => {
            let n = others()
                .filter(|r| r.origin == row.origin && marked(r, Urgency::Urgent))
                .count();
            if n >= URGENT_PER_LANE {
                Err(
                    "Three urgent tasks already wait for this agent here, which is the most: \
                     unmark one, or wait for one to finish"
                        .to_string(),
                )
            } else {
                Ok(())
            }
        }
        Action::Stat => match others().find(|r| marked(r, Urgency::Stat)) {
            Some(r) => Err(format!(
                "This agent already has a stat task, \"{}\": one at a time",
                r.headline()
            )),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

/// Who a given act requires you to be.
///
/// **One rule, two callers.** An agent reaches this through the `task_act`
/// tool; a person reaches it by tapping the board card. If the two enforced
/// their own copies, the cheaper path would eventually become the way round the
/// other -- and it is the card, whose actor is a *claim*, that would be the
/// weaker one.
pub fn authorize(row: &Row, who: &Party, action: &str) -> Result<(), String> {
    authorize_named(row, who, action, None, None)
}

/// [`authorize`], **with a refusal that names people as they read them**
/// (#1088): "This is for Yuki", never the id "yuki". For a refusal someone
/// reads -- a card's tap, an agent's `task_act`.
pub fn authorize_for(
    row: &Row,
    who: &Party,
    action: &str,
    names: &crate::Humans,
) -> Result<(), String> {
    authorize_named(row, who, action, Some(names), None)
}

/// [`authorize_for`], **with the standing yeses of the install at `home`**
/// (#1545's review): a reopen refused for another person's yes says whether
/// they say yes to each ask or have a standing yes ([`Standing`]), whose new
/// ask starts at once.
///
/// [`Standing`]: crate::workasks::Standing
pub fn authorize_in(
    home: &std::path::Path,
    row: &Row,
    who: &Party,
    action: &str,
    names: &crate::Humans,
) -> Result<(), String> {
    let standing = crate::workasks::Standing::open(home);
    authorize_named(row, who, action, Some(names), Some(&standing))
}

pub(super) fn authorize_named(
    row: &Row,
    who: &Party,
    action: &str,
    names: Option<&crate::Humans>,
    standing: Option<&crate::workasks::Standing>,
) -> Result<(), String> {
    // Named as people read them where there are names; else by id.
    let label = |p: &Party| names.map_or_else(|| party_label(p), |n| n.party_name(p));
    // **An approval row is moved by the harness alone** (#840, deploy's
    // review of #894, P1.2): Allow or Don't allow from its person's own seat
    // card, or the agent withdrawing the request through its store. A close
    // by its addressee would close the row with the request still open, and a
    // cancel by the poster of an `Ask` would decline for its own person.
    if row.approval.is_some() {
        return Err(format!(
            "This is a request for {}'s approval: only Allow or Don't allow in their Vilago \
             app settles it",
            label(&row.addressee)
        ));
    }
    let is_addressee = &row.addressee == who;
    let is_poster = row.poster.as_ref() == Some(who);
    // **Nobody works an asked row** (#689): it waits for its addressee's
    // person to say yes. Its poster may still withdraw it, and a note waits
    // for no yes (#1071; ruling 4).
    if row.state == State::Asked && !matches!(action, "cancel" | "note" | "tag" | "untag") {
        return Err(format!(
            "This waits for {}'s person to say it may be done; nobody can {action} it until then",
            label(&row.addressee)
        ));
    }
    // **An ended row stays ended** (#1529, B6): a stale card on a second
    // device, or a double tap, would end it again -- a second next-steps
    // round, its poster woken twice, a decision's note overwritten -- and a
    // claim or a hand-on would bring it back. Here, for every caller, rather
    // than a copy in each: the card had one for Withdraw alone, and a flow's
    // close none. Reopen is the way back. A person's item handed back is
    // still its giver's to hand on or delete, as the card draws it
    // (`legal_for`): a person's, on their card, and never an agent's, which
    // `task_act` always refused on an ended row.
    let handed_back = row.kind.is_a_persons()
        && row.state == State::Declined
        && matches!(who, Party::Human { .. });
    if row.state.is_terminal()
        && ENDS_OR_REVIVES.contains(&action)
        && !(handed_back && matches!(action, "cancel" | "reassign"))
    {
        return Err(ALREADY_ENDED.to_string());
    }
    match action {
        // Agent moves keep the row and may revive a decline. A stale For
        // tap cannot bypass the destination and work-ask checks.
        "reassign" if row.kind == RowKind::Agent => {
            Err("Move this task to another agent instead".into())
        }
        "move" => {
            let Party::Agent { instance } = &row.addressee else {
                return Err("Only an agent's task can move to another agent".into());
            };
            if row.state.is_terminal() && row.state != State::Declined {
                return Err(ALREADY_ENDED.into());
            }
            let owner = matches!(who, Party::Human { human } if *human == instance.human);
            if owner || is_poster || (is_addressee && row.state != State::Declined) {
                Ok(())
            } else {
                Err("Only the asker, the agent holding the task or its person can move it. After a decline only the asker or that person can.".into())
            }
        }
        // **A person's item is handed on, or deleted -- never declined**
        // (#1072, LLD §1; issues' PR 5, after PR 1's ruling 1).
        "decline" if row.kind.is_a_persons() => {
            Err("This is a person's item: hand it on with For, or delete it".to_string())
        }
        // **A wait is its agent's, in work it is doing** (#1337): its
        // addressee's, while the row is Claimed.
        "wait" => {
            if !is_addressee {
                Err(format!(
                    "This is for {}, not you -- only its addressee can wait on it",
                    label(&row.addressee)
                ))
            } else if row.state != State::Claimed {
                Err("This isn't being worked, so there is nothing to wait in".to_string())
            } else {
                Ok(())
            }
        }
        // "decide" is a close, marked as a decision (#534).
        "claim" | "close" | "decide" | "decline" | "fail" => {
            if is_addressee {
                Ok(())
            } else {
                Err(format!(
                    "This is for {}, not you -- only its addressee can {action} it",
                    label(&row.addressee)
                ))
            }
        }
        // **A person deletes and restores their own item** (#1022): never an
        // agent's row, and a deleted one is restored by them alone.
        "delete" => {
            if !row.kind.is_a_persons() {
                Err("This is an agent's work, not a person's item to delete".to_string())
            } else if !is_addressee {
                Err(format!(
                    "This is for {}, not you -- only they can delete it",
                    label(&row.addressee)
                ))
            } else if row.state.is_terminal() {
                Err("This is already over".to_string())
            } else {
                Ok(())
            }
        }
        "restore" => {
            if row.dropped && is_addressee {
                Ok(())
            } else {
                Err("This is not yours to restore".to_string())
            }
        }
        // **Its own agent records a person's answer** (#1021): one they gave
        // in their own message, which the tool checks; never another
        // person's agent, and only on a decision.
        "answer" => {
            let own = match (who, &row.addressee) {
                (Party::Agent { instance }, Party::Human { human }) => instance.human == *human,
                _ => false,
            };
            if row.kind != RowKind::Decision {
                Err("This is not a decision or a question".to_string())
            } else if !own {
                Err(format!(
                    "This is {}'s to answer, and only their own agent records it",
                    label(&row.addressee)
                ))
            } else if row.state.is_terminal() {
                Err("This is already over".to_string())
            } else {
                Ok(())
            }
        }
        // **An offer to take an item** (#1022 PR 7): only an agent of the
        // item's person, on their live item.
        "offer" => {
            let theirs = matches!(
                (who, &row.addressee),
                (Party::Agent { instance }, Party::Human { human }) if instance.human == *human
            );
            if !row.kind.is_a_persons()
                || row.dropped
                || !matches!(row.state, State::Open | State::Claimed)
            {
                Err("This is no live item of a person's to offer on".to_string())
            } else if !theirs {
                Err(format!(
                    "This is {}'s: only their own agents offer to take it",
                    label(&row.addressee)
                ))
            } else {
                Ok(())
            }
        }
        // **Handing it to an agent, and answering an offer** (#1022 PR 7):
        // the item's person, on their live item.
        "hand" | "offer_answer" => {
            if !row.kind.is_a_persons() || !is_addressee {
                Err(format!("This is {}'s to hand on", label(&row.addressee)))
            } else if row.dropped || !matches!(row.state, State::Open | State::Claimed) {
                Err("This is already over".to_string())
            } else {
                Ok(())
            }
        }
        // **Urgent, stat, or neither** (#1649, Yuki 2026-11-18): an agent's
        // work, marked by its agent's own person, or by one of their agents
        // on their word -- which `task_act` checks: here, whose agent it
        // is. Never on an ended row. The limits are [`marks_allow`]'s.
        "urgent" | "stat" | "not_urgent" => {
            let Party::Agent { instance } = &row.addressee else {
                return Err("Only an agent's work has a queue to jump".to_string());
            };
            let person = Party::Human {
                human: instance.human.clone(),
            };
            if *whose(who) != instance.human {
                Err(format!(
                    "This is {}'s work: only {} marks it urgent or stat",
                    label(&row.addressee),
                    label(&person)
                ))
            } else if row.state.is_terminal() {
                Err(ALREADY_ENDED.to_string())
            } else if action == "not_urgent" && row.mark.is_none() {
                Err("This isn't marked urgent or stat".to_string())
            } else if row
                .mark
                .as_ref()
                .is_some_and(|m| m.level.as_str() == action)
            {
                Err(format!("This is already {action}"))
            } else {
                Ok(())
            }
        }
        // **A comment** (#1022 PR 7): on a person's item, by them or one of
        // their own agents -- the one working it among them.
        "comment" => {
            let theirs = matches!(&row.addressee, Party::Human { human } if whose(who) == human);
            if row.kind.is_a_persons() && theirs {
                Ok(())
            } else {
                Err(format!(
                    "This is {}'s: only they, or an agent of theirs, add a note to it",
                    label(&row.addressee)
                ))
            }
        }
        // **A note, and a tag** (#1071, LLD §1; #2080, pick 5): one rule,
        // [`may_note`], so they can't come apart.
        "note" | "tag" | "untag" => may_note(row, who),
        // **A new title** (#1070, LLD proposed 14): on a live person's item,
        // by its holder or its giver -- the people, never an agent.
        "title" => {
            let person = match who {
                Party::Human { human } => Some(human),
                Party::Agent { .. } => None,
            };
            let theirs = person.is_some_and(|h| {
                matches!(&row.addressee, Party::Human { human } if human == h)
                    || giver(row).as_ref() == Some(h)
            });
            if !row.kind.is_a_persons() {
                Err("This is an agent's work: its title isn't edited".to_string())
            } else if !theirs {
                Err(format!(
                    "This is {}'s: only they, or whoever gave it, change its title",
                    label(&row.addressee)
                ))
            } else if row.dropped || !matches!(row.state, State::Open | State::Claimed) {
                Err("This is already over".to_string())
            } else {
                Ok(())
            }
        }
        // **Its agent stops it for its person** (#1296, step 5): the agent
        // working it, on an agent's row, never a person -- so no card's tap
        // makes one. Whom it is for, and that its person asked in their own
        // message, are the tool's to check, and the store's under its lock.
        "stop" => {
            if row.kind != RowKind::Agent || !matches!(who, Party::Agent { .. }) {
                Err("Only the agent working this stops it".to_string())
            } else if !is_addressee {
                Err(format!(
                    "This is for {}, not you -- only the agent working it stops it",
                    label(&row.addressee)
                ))
            } else {
                Ok(())
            }
        }
        // **Or the person who gave it** (#1022 PR 6): a person-to-person item
        // is its giver's to withdraw and re-address, whether they posted it
        // or their agent did for them.
        "cancel" | "reopen" | "reassign" => {
            let is_giver =
                giver(row).is_some_and(|g| matches!(who, Party::Human { human } if *human == g));
            // **The holder hands it on** (#1072, LLD §2): their live
            // person's item, to whom `may_go_to` and the harness allow.
            let is_holder = action == "reassign"
                && is_addressee
                && row.kind.is_a_persons()
                && !row.dropped
                && matches!(row.state, State::Open | State::Claimed);
            // **An agent's own person** (#1070, LLD proposed 9): withdraws or
            // reopens their agent's task.
            let own_agents = action != "reassign"
                && row.kind == RowKind::Agent
                && matches!(
                    (who, &row.addressee),
                    (Party::Human { human }, Party::Agent { instance }) if instance.human == *human
                );
            // **A gift that's done is done** (the final review's I2): it is
            // reopened, never withdrawn or handed on once finished or
            // withdrawn.
            if action != "reopen"
                && giver(row).is_some()
                && matches!(row.state, State::Closed | State::Cancelled)
            {
                Err("This is over: reopen it first".to_string())
            // **Not done yet** (#1022 PR 7, mockup 3a): its person reopens
            // their own finished item, whoever raised or finished it.
            } else if action == "reopen"
                && is_addressee
                && row.kind.is_a_persons()
                && row.state == State::Closed
            {
                Ok(())
            // **Handed back is heard** (deploy's review of #1047; #1070 PR 2b's
            // words): a gift handed back is handed on or deleted -- never put
            // back on their list.
            } else if action == "reopen" && giver(row).is_some() && row.state == State::Declined {
                Err("This was handed back: hand it on, or delete it".to_string())
            // **Another person's agent works on its own person's yes** (#689;
            // #1530, S4): a reopen by anyone else would set it working on an
            // ask that was withdrawn, refused, or said yes to once, with that
            // person asked nothing. It is asked again instead.
            } else if let Some(instance) = (action == "reopen")
                .then(|| reopen_needs_their_yes(row, who))
                .flatten()
            {
                let them = label(&Party::Human {
                    human: instance.human.clone(),
                });
                let asker = whose(who);
                // **As it is** (#1545's review): with a standing yes for the
                // asker's requests, a new ask isn't put to them at all.
                Err(
                    if standing.is_some_and(|s| s.allows(&instance.human, asker, &instance.agent)) {
                        format!(
                            "This is {}'s work, and {them} has a standing yes for {}'s asks \
                             of it: ask again, and it starts at once, rather than reopen it",
                            label(&row.addressee),
                            label(&Party::Human {
                                human: asker.clone()
                            })
                        )
                    } else {
                        format!(
                            "This is {}'s work, and {them} says yes to each ask of it: ask \
                             again rather than reopen it",
                            label(&row.addressee)
                        )
                    },
                )
            } else if is_poster || is_giver || is_holder || own_agents {
                Ok(())
            } else {
                Err(format!(
                    "This was not asked for by you -- only the poster can {action} it"
                ))
            }
        }
        // **When, Later and Now are the person's own** (#1022 PR 4): on their
        // live item, never an agent's row; Now only on one put off.
        "when" | "later" | "now" | "notes" => {
            if !row.kind.is_a_persons() {
                Err("This is an agent's work: it has no date or Later".to_string())
            } else if !is_addressee {
                Err(format!("This is {}'s, not yours", label(&row.addressee)))
            } else if !matches!(row.state, State::Open | State::Claimed) {
                Err("This is already over".to_string())
            } else if action == "now" && row.later.is_none() {
                Err("This is not put off".to_string())
            } else {
                Ok(())
            }
        }
        other => Err(format!(
            "unknown act {other:?}: use claim, close, decide, decline, fail, cancel, reopen, \
             reassign, delete, restore, answer, when, later, now, notes, note or title"
        )),
    }
}

/// **Who may note a row, and tag it** (#1071, LLD §1; #2080, pick 5: "anyone
/// who can already act on that task"): on a person's item, its parties --
/// holder, giver, whom it's for -- and their agents, and whoever asked; on an
/// agent's row, its addressee, its poster and the person it's for. In any
/// state: a done task still takes notes, and tags. [`authorize`]'s `"note"`,
/// `"tag"` and `"untag"` are this, word for word.
fn may_note(row: &Row, who: &Party) -> Result<(), String> {
    let mine = |h: &HumanId| whose(who) == h;
    let ok = if row.kind.is_a_persons() {
        row.poster.as_ref() == Some(who)
            || mine(whose(&row.addressee))
            || giver(row).as_ref().is_some_and(mine)
            || matches!(&row.for_whom, Some(ForWhom::Person { human, .. }) if mine(human))
    } else {
        row.addressee == *who
            || row.poster.as_ref() == Some(who)
            || matches!(
                (who, &row.for_whom),
                (Party::Human { human: w }, Some(ForWhom::Person { human, .. })) if w == human
            )
    };
    if ok {
        Ok(())
    } else {
        Err(
            "This isn't yours to add a note to: only the people on it, and their agents, do"
                .to_string(),
        )
    }
}

/// **Whether a reopen by `by` would set `row`'s agent working without its
/// person's yes** (#689; #1530, S4): `row` is another person's agent's, and
/// not their own request, which needs no yes. Its own person, and their
/// agents, reopen it as before.
///
/// [`authorize`] refuses such a reopen, and [`crate::unhanded`] hands out no
/// row one left open, as `wakes_for` wakes nobody for it. `Some` is the agent
/// whose person would be asked.
pub(crate) fn reopen_needs_their_yes<'r>(
    row: &'r Row,
    by: &Party,
) -> Option<&'r crate::ids::InstanceKey> {
    let Party::Agent { instance } = &row.addressee else {
        return None;
    };
    let their_own = matches!(
        &row.for_whom,
        Some(ForWhom::Person { human, .. }) if *human == instance.human
    );
    (*whose(by) != instance.human && !their_own).then_some(instance)
}

/// **Whose gift a person-to-person item is** (#1022 PR 6): the person whose
/// request gave it -- its poster, or its poster's person when one of their
/// agents posted it -- when it is addressed to another person. `None` on
/// anything else: a person's own item, an agent's work.
///
/// **Only for their own request** (the final review): a row an agent raised
/// for another person's request -- `for_whom` someone else -- is that
/// request's, and no gift of its own person's.
pub fn giver(row: &Row) -> Option<HumanId> {
    let Party::Human { human: to } = &row.addressee else {
        return None;
    };
    let from = whose(row.poster.as_ref()?).clone();
    if matches!(&row.for_whom, Some(ForWhom::Person { human, .. }) if *human != from) {
        return None;
    }
    // **Nor a visitor's** (#971 PR 4b; review of PR 4b-2, I2): an envoy put
    // it on their list because the visitor asked, and its person gave
    // nothing. Its card says whom it is for instead.
    if matches!(&row.for_whom, Some(ForWhom::Stranger { .. })) {
        return None;
    }
    (from != *to).then_some(from)
}

/// **The child working an item** (#1022 PR 7): the newest row made for it,
/// live or ended.
pub fn child_of<'a>(rows: &'a [Row], parent: &TaskId) -> Option<&'a Row> {
    rows.iter()
        .filter(|r| r.parent.as_ref() == Some(parent))
        .max_by_key(|r| r.id.0.trim_start_matches('t').parse::<u64>().unwrap_or(0))
}

/// **Hand `item` to `agent`** (#1022 PR 7): make the child that works it.
/// Refused unless `item` is `by`'s live item and `agent` one of theirs, and
/// while another child of it is still working it -- checked under the
/// store's lock, so two hand-overs at once make one child.
///
/// `visitor_there`: whether a visitor is in the group `item` was raised in,
/// now (`vilago_tools::visitor_here_in`), which only the caller can read.
pub fn hand_to(
    tasks: &Tasks,
    registry: &crate::Humans,
    item: &Row,
    agent: &crate::ids::InstanceKey,
    by: &HumanId,
    visitor_there: bool,
) -> anyhow::Result<Transition> {
    let (at, seat) = handed_where(registry, item, agent, by, visitor_there)?;
    let notes = if at == seat {
        item.person_notes.clone()
    } else {
        None
    };
    hand_made(tasks, registry, item, agent, by, at, notes)
}

/// **Whether `item` could be handed to `agent` once Not done yet reopens it**
/// (#1531, B10): every check [`hand_to`] makes, before the lock and under
/// it, on `rows` as they are, with the item's close taken as reopened. A
/// reopen is written only for a hand that will then be made.
pub fn could_hand_to(
    rows: &[Row],
    registry: &crate::Humans,
    item: &Row,
    agent: &crate::ids::InstanceKey,
    by: &HumanId,
    visitor_there: bool,
) -> Result<(), String> {
    handed_where(registry, item, agent, by, visitor_there).map_err(|e| e.to_string())?;
    still_handable(rows, &item.id, by, true).map_err(|e| e.to_string())
}

/// **Where a hand of `item` to `agent` is worked, and `agent`'s seat**, or
/// why it can't be handed: [`hand_to`]'s checks before the lock.
fn handed_where(
    registry: &crate::Humans,
    item: &Row,
    agent: &crate::ids::InstanceKey,
    by: &HumanId,
    visitor_there: bool,
) -> anyhow::Result<(crate::ids::ConvId, crate::ids::ConvId)> {
    if agent.human != *by {
        anyhow::bail!("{} isn't one of your agents", agent.agent.0);
    }
    let Some(seat) = registry.seat_of(agent) else {
        anyhow::bail!("{} has no chat with you to work it in", agent.agent.0);
    };
    // **An envoy works it where it was raised** (#971, option A; the final
    // review's I1), and a group's child never carries its person's notes,
    // which are theirs alone.
    let envoy = registry.is_envoy(agent);
    // **And a visitor's item, by any agent** (#971 R3; deploy's review of
    // #1293): what its child closes with goes onto the item in the visitor's
    // group, so its turn is that group's -- under R3 while a visitor is
    // there, with nothing of its person's: not their chat with it, its
    // memory of that chat, nor the workspace -- never its seat's.
    let visitors = item.for_whom.as_ref().is_some_and(ForWhom::is_a_strangers);
    let at = if envoy {
        envoy_works_at(item, agent, registry).ok_or_else(|| {
            anyhow::anyhow!(
                "{} is an envoy, so it works an item only where it was raised: a group, or \
                 your chat with it. This one was raised elsewhere, so it wasn't handed on.",
                agent.agent.0
            )
        })?
    } else if visitors {
        if item.origin.group().is_none() {
            anyhow::bail!(
                "A visitor's task is worked in the group it was raised in, and this one wasn't \
                 raised in a group, so it wasn't handed on to {}.",
                agent.agent.0
            );
        }
        item.origin.clone()
    } else if visitor_there && item.origin.group().is_some() {
        // **Or any group's item while a visitor is there** (#971 R3; Yuki,
        // 2026-10-27): what its child closes with goes onto that group's
        // card, in front of them, as a visitor's item's does.
        item.origin.clone()
    } else {
        seat.clone()
    };
    Ok((at, seat))
}

/// **The child [`hand_to`] makes**, at `at`, checked under the store's lock
/// by [`still_handable`].
fn hand_made(
    tasks: &Tasks,
    registry: &crate::Humans,
    item: &Row,
    agent: &crate::ids::InstanceKey,
    by: &HumanId,
    at: crate::ids::ConvId,
    notes: Option<String>,
) -> anyhow::Result<Transition> {
    // **Nobody's, when its item is** (#971 M5; deploy's review of #1224,
    // R1): one an envoy posted is worded by people who aren't its person's,
    // and handing it on doesn't make it their request. Nor does handing on
    // an item already nobody's -- one a job another person set raised, say
    // -- though its person hands it on themself.
    let envoys =
        matches!(&item.poster, Some(Party::Agent { instance }) if registry.is_envoy(instance));
    let whose = if envoys || matches!(item.for_whom, Some(ForWhom::System)) {
        ForWhom::System
    } else {
        ForWhom::Person {
            human: by.clone(),
            unattended: false,
            call_when_done: false,
        }
    };
    tasks.create_checked(
        NewRow {
            conv: at.clone(),
            by: Some(Party::Human { human: by.clone() }),
            verb: item.verb,
            pointer: item.pointer.clone(),
            to: Party::Agent {
                instance: agent.clone(),
            },
            title: item.title.clone(),
            for_whom: Some(whose),
            // **What the agent is given** (Yuki, 2026-10-13): the item's title
            // and pointer, and its person's notes -- never the rest of its
            // room.
            //
            // **And whose words its title is** (deploy's review of #1049):
            // the item's, which the child is not the poster of.
            notes,
            parent: Some(item.id.clone()),
            titled_by: item.titler().cloned(),
            ..Default::default()
        },
        |rows| still_handable(rows, &item.id, by, false),
    )
}

/// **Whether item `id` still takes a hand from `person`**: [`hand_to`]'s
/// checks under the store's lock. `reopening`: a closed item counts as the
/// open one Not done yet's reopen makes it ([`could_hand_to`]).
fn still_handable(
    rows: &[Row],
    id: &TaskId,
    person: &HumanId,
    reopening: bool,
) -> anyhow::Result<()> {
    let Some(now) = rows.iter().find(|r| &r.id == id) else {
        anyhow::bail!("There is no such task");
    };
    if !now.kind.is_a_persons()
        || !matches!(&now.addressee, Party::Human { human } if human == person)
    {
        anyhow::bail!("This isn't your item to hand on");
    }
    let live = matches!(now.state, State::Open | State::Claimed)
        || (reopening && now.state == State::Closed);
    if now.dropped || !live {
        anyhow::bail!("This is already over");
    }
    // **One live child each, of this person's** (the final review's I2):
    // one an earlier person of the item handed on is theirs to name, not
    // this person's.
    let theirs = Party::Human {
        human: person.clone(),
    };
    if let Some(c) = rows.iter().find(|c| {
        c.parent.as_ref() == Some(id)
            && !c.state.is_terminal()
            && c.poster.as_ref() == Some(&theirs)
    }) {
        let with = match &c.addressee {
            Party::Agent { instance } => instance.agent.0.clone(),
            Party::Human { human } => human.0.clone(),
        };
        anyhow::bail!("This is with {with} already");
    }
    Ok(())
}

/// **What Not done yet does** (#1070, LLD proposed 10): reopen `item` if
/// it is done, then hand it to `agent` again, as a new child.
#[derive(Clone, Debug, PartialEq)]
pub struct GiveBack {
    pub item: TaskId,
    pub reopen: bool,
    pub agent: crate::ids::InstanceKey,
}

/// **Reopen on `row`, by `by`, as Not done yet** (#1070): `Some` when `row`
/// is an item one of `by`'s agents finished, or the child that worked one
/// -- which is reopened through its item, so the item always carries the
/// latest result and `settle_parents` never settles one twice. `None` for
/// a plain reopen; an error for a child that isn't theirs, or whose item
/// is over.
pub fn give_back(rows: &[Row], row: &Row, by: &HumanId) -> Result<Option<GiveBack>, String> {
    let me = Party::Human { human: by.clone() };
    let (item, child) = match &row.parent {
        // **A child's reopen is its item's Not done yet** (deploy's review of
        // #1081, I3): it goes to whoever worked the item last, never back to
        // an agent a newer child followed.
        Some(p) => match rows.iter().find(|r| &r.id == p) {
            Some(item) => match child_of(rows, &item.id) {
                Some(c) => (item, c),
                None => return Err("This works an item that isn't yours".to_string()),
            },
            None => return Err("This works an item that isn't yours".to_string()),
        },
        None => match child_of(rows, &row.id) {
            // **Only an item its agent finished**: closed by that child's agent.
            Some(c)
                if row.state == State::Closed
                    && c.state == State::Closed
                    && row.ended_by.as_ref() == Some(&c.addressee) =>
            {
                (row, c)
            }
            _ => return Ok(None),
        },
    };
    let Party::Agent { instance } = &child.addressee else {
        return Ok(None);
    };
    if item.addressee != me || child.poster.as_ref() != Some(&me) || instance.human != *by {
        // Tapped on the agent's row, which isn't an item: its item.
        return Err(if row.parent.is_some() {
            "Its item isn't yours to give back"
        } else {
            "This isn't your item to give back"
        }
        .to_string());
    }
    if item.dropped || !matches!(item.state, State::Open | State::Claimed | State::Closed) {
        return Err("This is over: reopen it first".to_string());
    }
    if !child.state.is_terminal() {
        return Err(format!("This is with {} already", instance.agent.0));
    }
    Ok(Some(GiveBack {
        item: item.id.clone(),
        reopen: item.state == State::Closed,
        agent: instance.clone(),
    }))
}

/// **Who reads what is said on an item** (#1022 PR 7; deploy's review of
/// #1049): its scope's audience, in words a turn is told -- "only Yuki", "Yuki
/// and Sam", "everyone in the chat it was raised in".
pub fn readers(row: &Row, names: &crate::Humans) -> String {
    let name = |h: &HumanId| {
        names
            .humans
            .iter()
            .find(|x| &x.id == h)
            .map(|x| x.display.trim().to_string())
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| h.0.clone())
    };
    match row.scope(names) {
        Scope::Personal { human } => format!("only {}", name(&human)),
        Scope::Pair { .. } | Scope::Given { .. } => parties(row)
            .iter()
            .map(name)
            .collect::<Vec<_>>()
            .join(" and "),
        Scope::Room { .. } => "everyone in the chat it was raised in".into(),
    }
}

/// **Whom a row may be handed to** (deploy's review of #1047): anyone, but a
/// pair's row goes to people only. An agent's row there would be worked in a
/// chat that isn't one; handing a task to an agent is PR 7's own path.
pub fn may_go_to(row: &Row, to: &Party) -> Result<(), String> {
    // **A person's item goes to people** (#1072, LLD §1): to one of your
    // agents it is handed, as a child that works it, never re-addressed.
    if matches!(to, Party::Agent { .. }) && row.kind.is_a_persons() {
        return Err(
            "This is a person's task: give it to a person, or hand it to one of your agents"
                .to_string(),
        );
    }
    if row.origin.people().is_some() && matches!(to, Party::Agent { .. }) {
        return Err("This is between two people: hand it to a person, or to yourself".to_string());
    }
    Ok(())
}

/// **Whose a row is now** (#1022 PR 6, the final review's I1): the people of
/// its addressee and its poster, and whom it is for. A pair's row is seen, and
/// its moves told, by these -- not by the two people its origin names, whom a
/// row asked of someone else has moved on from.
pub fn parties(row: &Row) -> Vec<HumanId> {
    let mut out = vec![whose(&row.addressee).clone()];
    if let Some(p) = &row.poster {
        out.push(whose(p).clone());
    }
    if let Some(ForWhom::Person { human, .. }) = &row.for_whom {
        out.push(human.clone());
    }
    out.sort();
    out.dedup();
    out
}

fn party_label(p: &Party) -> String {
    match p {
        Party::Human { human } => human.0.clone(),
        Party::Agent { instance } => instance.agent.0.clone(),
    }
}
