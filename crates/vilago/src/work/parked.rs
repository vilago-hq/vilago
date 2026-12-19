//! **Why a claimed row isn't being worked** (#1690; the architecture
//! review's K3): the seven ways a row is parked, in one registered list.
//!
//! Each reason keeps its own store, as before. What is one now is the list:
//! the sweep, both halves of boot recovery, what the seat says of a row a work
//! turn left open, and the hand-back after a provider's hold each ask
//! [`not_parked`] or [`why_parked`], and the housekeeping tick settles every
//! parker through [`settle_all`]. A new reason is one more [`Parker`] in
//! [`PARKERS`], not an edit in each of those places, any one of which,
//! missed, reports the row stranded or hands it out twice.

use anyhow::Context as _;
use std::collections::BTreeSet;
use std::path::Path;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::TaskId;
use vilago_home::here::Here;

/// **What a parker reads**: the install, and the task store as one read of
/// it has it.
pub(crate) struct Seen<'a> {
    pub(crate) home: &'a Path,
    pub(crate) all: &'a [vilago_core::Transition],
    pub(crate) rows: &'a [vilago_core::Row],
}

/// **One way a claimed row is parked**: the rows its store has, what the
/// seat says of one a work turn left open, and what hands them back on the
/// housekeeping tick.
pub(crate) trait Parker: Sync {
    /// Its name, for the log and the tests.
    fn name(&self) -> &'static str;
    /// **The rows of `ids` parked here.**
    fn parked(&self, at: &Seen, ids: &[TaskId]) -> anyhow::Result<BTreeSet<TaskId>>;
    /// **What the seat says of `id`**, a row `key`'s work turn left open,
    /// parked here.
    fn why(&self, at: &Seen, key: &InstanceKey, id: &TaskId) -> EventKind;
    /// **Hand back what has settled**, on the housekeeping tick. A parker
    /// whose rows are released elsewhere says where, and does nothing here.
    fn settle(&self, at: Here<'_>);
}

/// **Every way a row is parked**, in the order the tick settles them and the
/// sweep and boot recovery always asked them.
pub(crate) const PARKERS: [&dyn Parker; 7] = [
    &Install,
    &ProviderHold,
    &LoginAsk,
    &PontoYes,
    &Reply,
    &After,
    &SilentRoom,
];

/// **The rows of `ids` some parker has.**
pub(crate) fn parked_rows(at: &Seen, ids: &[TaskId]) -> anyhow::Result<BTreeSet<TaskId>> {
    parked_but(at, ids, None)
}

/// [`parked_rows`], **but for `skip`**: the parker whose own release is
/// handing them back.
fn parked_but(
    at: &Seen,
    ids: &[TaskId],
    skip: Option<&'static str>,
) -> anyhow::Result<BTreeSet<TaskId>> {
    let mut out = BTreeSet::new();
    for p in PARKERS.iter().filter(|p| Some(p.name()) != skip) {
        out.extend(p.parked(at, ids)?);
    }
    Ok(out)
}

/// **`ids` less the parked**, in their order: what the sweep may report and
/// boot recovery may hand out.
pub(crate) fn not_parked(at: &Seen, ids: Vec<TaskId>) -> anyhow::Result<Vec<TaskId>> {
    let parked = parked_rows(at, &ids)?;
    Ok(ids.into_iter().filter(|id| !parked.contains(id)).collect())
}

/// **`ids` less those another parker has**: what a provider's hold, released,
/// may hand back.
pub(crate) fn not_parked_elsewhere(
    at: &Seen,
    ids: Vec<TaskId>,
    released: &'static str,
) -> anyhow::Result<Vec<TaskId>> {
    let parked = parked_but(at, &ids, Some(released))?;
    Ok(ids.into_iter().filter(|id| !parked.contains(id)).collect())
}

/// **What the seat says of `id`, a row `key`'s work turn left open**, when a
/// parker has it, or `None`. Asked newest-registered first, which keeps what
/// it said before: a wait for a reply over a held request's yes, over a
/// login ask, over an install. A store that can't be read parks nothing here.
pub(crate) fn why_parked(at: &Seen, key: &InstanceKey, id: &TaskId) -> Option<EventKind> {
    let one = std::slice::from_ref(id);
    PARKERS
        .iter()
        .rev()
        .find(|p| p.parked(at, one).is_ok_and(|s| s.contains(id)))
        .map(|p| p.why(at, key, id))
}

/// **A wait with no row gets one when it settles** (#2058; held's since
/// deploy's N2 on #1369): the one way a turn that wasn't working a row, a
/// reply's or a job's, is woken by what it waited on. When a login it asked
/// for is added, its login is changed after it failed, or a tool it asked
/// for is installed, its agent gets a row of its own in the chat it asked
/// from, which the settling parker hands it at once. From there it's an
/// ordinary row: kept across a restart, worked under its agent's own lanes
/// and order, and said on the board.
///
/// **Once**: a row of the agent's own with the same title still open in that
/// chat is that one, and `None` comes back, so a settle a restart cut short
/// and runs again doesn't raise or hand out a second. `Some` is a new row,
/// for the caller to hand out.
pub(crate) fn carry_on(
    tasks: &vilago_core::Tasks,
    conv: &vilago_core::ConvId,
    key: &InstanceKey,
    title: &str,
    note: &str,
    pointer: &str,
) -> anyhow::Result<Option<TaskId>> {
    let agent = vilago_core::Party::Agent {
        instance: key.clone(),
    };
    let title = vilago_core::text::one_line(title, 200);
    let pointer = vilago_core::Pointer::new(pointer.to_string())
        .context("what a wait settled isn't a pointer")?;
    let mut open = false;
    let made = tasks.create_checked(
        vilago_core::NewRow {
            conv: conv.clone(),
            by: Some(agent.clone()),
            verb: vilago_core::Verb::Do,
            pointer,
            to: agent.clone(),
            note: Some(note.to_string()),
            title: Some(title.clone()),
            ..Default::default()
        },
        |rows| {
            if rows.iter().any(|r| {
                r.origin == *conv
                    && r.addressee == agent
                    && r.poster.as_ref() == Some(&agent)
                    && r.title.as_deref() == Some(title.as_str())
                    && !r.state.is_terminal()
            }) {
                open = true;
                anyhow::bail!("raised already");
            }
            Ok(())
        },
    );
    match made {
        Ok(t) => Ok(Some(t.id)),
        Err(_) if open => Ok(None),
        Err(e) => Err(e),
    }
}

/// **Each parker's settle**, on the housekeeping tick, in [`PARKERS`]' order.
pub(crate) fn settle_all(at: Here<'_>) {
    for p in PARKERS {
        p.settle(at);
    }
}

/// `ids` of `kept` that a filter dropped: the rows it said were parked.
fn dropped(ids: &[TaskId], kept: Vec<TaskId>) -> BTreeSet<TaskId> {
    let kept: BTreeSet<TaskId> = kept.into_iter().collect();
    ids.iter()
        .filter(|id| !kept.contains(*id))
        .cloned()
        .collect()
}

fn decision(what: String, reason: &str) -> EventKind {
    EventKind::Decision {
        what,
        reason: reason.into(),
    }
}

/// **Waiting on an install** (#346): `installs.jsonl`. The turn asked for a
/// tool it needs, and the row comes back when the install lands.
pub(crate) struct Install;

impl Parker for Install {
    fn name(&self) -> &'static str {
        "install"
    }
    fn parked(&self, at: &Seen, ids: &[TaskId]) -> anyhow::Result<BTreeSet<TaskId>> {
        Ok(dropped(
            ids,
            crate::work::not_waiting_on_an_install(at.home, ids.to_vec())?,
        ))
    }
    fn why(&self, _: &Seen, key: &InstanceKey, id: &TaskId) -> EventKind {
        decision(
            format!("{key} is waiting on an install for {}", id.0),
            "the work turn asked for a tool it needs; the row is handed back when the install \
             finishes, and failed if it does not",
        )
    }
    fn settle(&self, at: Here<'_>) {
        // Every tick, not only the sweep's: a row waiting on an install should
        // start again when the install lands (#346). Reads the installs file,
        // and the board only when something settled.
        if let Err(e) = crate::work::settle_rows_waiting_on_installs(at) {
            eprintln!("vilago: could not settle rows waiting on installs: {e:#}");
        }
    }
}

/// [`ProviderHold`]'s name: what its own release skips ([`not_parked_elsewhere`]).
pub(crate) const PROVIDER_HOLD: &str = "provider hold";

/// **Waiting on a provider's hold** (#957 PR 2): `holds.rs`'s refusals. The
/// provider's limit stopped the turn, and the release hands the row back.
pub(crate) struct ProviderHold;

impl Parker for ProviderHold {
    fn name(&self) -> &'static str {
        PROVIDER_HOLD
    }
    fn parked(&self, at: &Seen, ids: &[TaskId]) -> anyhow::Result<BTreeSet<TaskId>> {
        Ok(dropped(ids, crate::work::not_held(at.home, ids.to_vec())))
    }
    fn why(&self, _: &Seen, key: &InstanceKey, id: &TaskId) -> EventKind {
        decision(
            format!("{key} is waiting on its provider's limit for {}", id.0),
            "the provider's limit stopped the work turn; the row is handed back when the limit \
             resets",
        )
    }
    fn settle(&self, _: Here<'_>) {
        // Released at its reset by `holds::on_tick`, with the loop's queues
        // and lanes (`work::hand_back_held`).
    }
}

/// **Waiting on an ask to add a website login** (#1201): `site-asks.json`.
pub(crate) struct LoginAsk;

impl Parker for LoginAsk {
    fn name(&self) -> &'static str {
        "login ask"
    }
    fn parked(&self, at: &Seen, ids: &[TaskId]) -> anyhow::Result<BTreeSet<TaskId>> {
        Ok(dropped(
            ids,
            crate::site_asks::not_waiting_on_a_login_ask(at.home, ids.to_vec()),
        ))
    }
    fn why(&self, _: &Seen, key: &InstanceKey, id: &TaskId) -> EventKind {
        decision(
            format!(
                "{key} is waiting on its person to add a website login for {}",
                id.0
            ),
            "the work turn asked its person to add a website login it needs; the row is handed \
             back when they've added it, or closed the ask",
        )
    }
    fn settle(&self, at: Here<'_>) {
        crate::site_asks::settle(at);
    }
}

/// **Waiting on its person's yes to a held request** (Ponto step 4b):
/// `held.rs`'s `held-rows.json`.
pub(crate) struct PontoYes;

impl Parker for PontoYes {
    fn name(&self) -> &'static str {
        "Ponto yes"
    }
    fn parked(&self, at: &Seen, ids: &[TaskId]) -> anyhow::Result<BTreeSet<TaskId>> {
        Ok(dropped(
            ids,
            crate::held::not_waiting_on_a_yes(at.home, ids.to_vec()),
        ))
    }
    fn why(&self, _: &Seen, key: &InstanceKey, id: &TaskId) -> EventKind {
        decision(
            format!(
                "{key} is waiting on its person's yes to a request its turn sent, for {}",
                id.0
            ),
            "the proxy held a change its connection asks about; the row is handed back on a \
             yes, and failed on a no",
        )
    }
    fn settle(&self, at: Here<'_>) {
        crate::held::settle(at);
    }
}

/// **Waiting for its person's reply** (#1337): the row's own `waiting`.
pub(crate) struct Reply;

impl Parker for Reply {
    fn name(&self) -> &'static str {
        "reply"
    }
    fn parked(&self, at: &Seen, ids: &[TaskId]) -> anyhow::Result<BTreeSet<TaskId>> {
        Ok(dropped(
            ids,
            crate::work::not_waiting_on_a_reply(at.rows, ids.to_vec()),
        ))
    }
    fn why(&self, at: &Seen, key: &InstanceKey, id: &TaskId) -> EventKind {
        let on = at
            .rows
            .iter()
            .find(|r| &r.id == id)
            .and_then(|r| r.waiting.as_ref())
            .map(|w| w.on.0.clone())
            .unwrap_or_default();
        decision(
            format!("{key} is waiting for {on}'s reply on {}", id.0),
            "the work turn asked for something only they can give; the row is handed back with \
             their next message in its chat",
        )
    }
    fn settle(&self, at: Here<'_>) {
        if let Err(e) = crate::work::settle_rows_waiting_on_replies(at) {
            eprintln!("vilago: could not settle rows waiting for a reply: {e:#}");
        }
    }
}

/// **Waiting on the rows it was given after** (#884): `wakes.rs`'s
/// `held-wakes.json`.
pub(crate) struct After;

impl Parker for After {
    fn name(&self) -> &'static str {
        "after"
    }
    fn parked(&self, at: &Seen, ids: &[TaskId]) -> anyhow::Result<BTreeSet<TaskId>> {
        Ok(dropped(
            ids,
            crate::wakes::not_held_back(at.home, at.all, at.rows, ids.to_vec()),
        ))
    }
    fn why(&self, _: &Seen, key: &InstanceKey, id: &TaskId) -> EventKind {
        decision(
            format!("{key} is waiting on the rows {} was given after", id.0),
            "it waits for what it comes after to end; the row is handed out then",
        )
    }
    fn settle(&self, _: Here<'_>) {
        // Released by the wake pass, when what it waits on ends
        // (`wakes::deliver_wakes`).
    }
}

/// **Held in a silent room** (#971): `work.rs`'s in-memory set, the
/// install's (#1666).
pub(crate) struct SilentRoom;

impl Parker for SilentRoom {
    fn name(&self) -> &'static str {
        "silent room"
    }
    fn parked(&self, at: &Seen, ids: &[TaskId]) -> anyhow::Result<BTreeSet<TaskId>> {
        let held = crate::work::silent_held(at.home);
        Ok(ids
            .iter()
            .filter(|id| held.contains(*id))
            .cloned()
            .collect())
    }
    fn why(&self, _: &Seen, key: &InstanceKey, id: &TaskId) -> EventKind {
        decision(
            format!("{key}'s work on {} waits for its room to speak", id.0),
            "somebody in its room is unidentified, so no new work starts there (#971); the row \
             is handed back once the room may speak",
        )
    }
    fn settle(&self, _: Here<'_>) {
        // Settled by the sweep, every ten minutes (`work::rows_still_held`),
        // which hands back the rows whose room may speak again.
    }
}
