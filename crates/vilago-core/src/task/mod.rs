//! Tasks: a **first-class kind of timeline entry**, not an application's
//! private state and not a Delta Chat concept.
//!
//! Delta Chat has no notion of a task, so every part of this is ours. The task
//! *experience* is assembled from webXDC (a card people can tap) and agent
//! behaviour (an agent that picks work up and says so) — but **the task itself
//! is neither of those**. It is a sequence of transitions on the timeline, and
//! the board is a fold over them.
//!
//! Getting that backwards is what n-way's task board cost. When rows live in
//! the app's own state, the app can disagree with the record; when a refusal is
//! written into a payload it is invisible everywhere else; and when the card is
//! the source of truth its size limits become the system's size limits.
//!
//! The design is ported: **pointer not content**, a **closed verb set**,
//! terminal states that mean different things, and — the load-bearing part —
//! **completion is a state transition, never an answerable message.**

mod action;
mod acts;
mod authority;
mod fold;
mod model;
mod repeat;
mod store;
mod tags;
mod view;

pub use action::*;
pub use acts::*;
pub use authority::*;
pub use model::*;
pub use repeat::*;
pub use store::*;
pub use tags::*;
pub use view::*;

// **What the test modules read through `super::*`** (#1595's gate): the old
// file's own imports, and `fold_rows` by its old path.
#[cfg(test)]
use crate::ids::HumanId;
#[cfg(test)]
use crate::test_support::scratch;
#[cfg(test)]
pub(crate) use fold::fold_rows;
#[cfg(test)]
use serde::Deserialize;

#[cfg(test)]
#[path = "tests/tests.rs"]
mod tests;

/// **What an agent's own board has to show.**
#[cfg(test)]
#[path = "tests/an_agents_own_work.rs"]
mod an_agents_own_work;

#[cfg(test)]
#[path = "tests/what_a_party_may_see.rs"]
mod what_a_party_may_see;

#[cfg(test)]
#[path = "tests/authority_tests.rs"]
mod authority_tests;

#[cfg(test)]
#[path = "tests/store_tests.rs"]
mod store_tests;

/// **Urgent and stat rows** (#1649).
#[cfg(test)]
#[path = "tests/marks.rs"]
mod marks;

/// **Which room a row belongs to**, folded rather than looked up.
#[cfg(test)]
#[path = "tests/the_room_a_row_belongs_to.rs"]
mod the_room_a_row_belongs_to;

/// **Which rows a group's card may carry, and whom a row is for** (#688).
#[cfg(test)]
#[path = "tests/whose_rows.rs"]
mod whose_rows;

/// **Where a row was raised** (#884 PR 2): the ends a next step followed, and
/// the row a work turn was on. Old harnesses read neither (LLD "Rollback").
#[cfg(test)]
#[path = "tests/where_a_row_was_raised.rs"]
mod where_a_row_was_raised;

/// **The read gate** (#1022): what each viewer gets of the store.
#[cfg(test)]
#[path = "tests/the_read_gate.rs"]
mod the_read_gate;

#[cfg(test)]
#[path = "tests/kinds_and_answers.rs"]
mod kinds_and_answers;

/// **A row knows when it was made** (#1022 PR 3): lists are newest created
/// first, and a later move changes when it last moved, not when it was made.
#[cfg(test)]
#[path = "tests/created_at.rs"]
mod created_at;

/// **Due dates and Later** (#1022 PR 4): a person's item gets a day, maybe a
/// time, and the zone it was set in; Later puts it off a step at a time.
#[cfg(test)]
#[path = "tests/due_and_later.rs"]
mod due_and_later;

/// **How far off a due is, in its own zone** (#1022 PR 4, LLD §7), for the
/// agents' `person_tasks`.
#[cfg(test)]
#[path = "tests/how_far_off.rs"]
mod how_far_off;

/// **Repeating and notes** (#1022 PR 5; LLD §7): Apple Reminders' rules, with
/// weeks from Monday (Yuki, 2026-10-13), and the person's own notes.
#[cfg(test)]
#[path = "tests/repeats.rs"]
mod repeats;

/// **Between two people** (#1022 PR 6; LLD §1, §2, §5): a task one person
/// gives another, `Pair` when no room of both holds it.
#[cfg(test)]
#[path = "tests/between_people.rs"]
mod between_people;

/// **Handing a task to an agent** (#1022 PR 7; LLD §1, §4): the link between
/// a person's item and the child row an agent of theirs works it as, and the
/// acts on it.
#[cfg(test)]
#[path = "tests/handing.rs"]
mod handing;

/// **What a work turn's reads of the store cost** (the board speed PR):
/// each sweep and each view parses every transition ever written. Timed,
/// never asserted: `cargo test -p vilago-core speed_ -- --ignored --nocapture`.
#[cfg(test)]
#[path = "tests/speed.rs"]
mod speed;

/// **A stop, as the store writes it** (#1296; step 5 of
/// `docs/designs/2026-10-29-supersession.md`).
#[cfg(test)]
#[path = "tests/stopping.rs"]
mod stopping;

/// **A row waiting for its person's reply** (#1337), as the store folds it.
#[cfg(test)]
#[path = "tests/waiting.rs"]
mod waiting;

/// **Tags on tasks** (#2080, PR A): the form, lifting from a title, the acts
/// and the fold, who may tag, and follow-ups copying -- and a tag never
/// widening who sees a task.
#[cfg(test)]
#[path = "tests/tags.rs"]
mod tags_on_tasks;
