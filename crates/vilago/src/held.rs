//! **A change held for its person's yes** (Ponto step 4b, the harness's
//! half; the design's "Rules and approvals"). **Since #2039 that's only a
//! change that moves money** (the person, 25 Nov: "Stop asking for all of
//! them"): the proxy holds it, answers the agent with a 403, and says on its
//! log what the request was. Here:
//! - **Who asked**: [`register`] keeps each grant's turn name with the agent,
//!   chat, turn and row it was made for (`proxy::apply`).
//! - **The card**: a held line proposes an `Action::ConnectionChange`, which
//!   the harness puts to the person as it does any action of theirs
//!   (`ask_questions`): the request as the harness saw it, the agent's
//!   parts quoted.
//! - **The row waits**: a work turn's row is kept in `held-rows.json`, which
//!   the stranded sweep passes over ([`not_waiting_on_a_yes`]), and
//!   [`settle`] hands it back on a yes, or fails it on a no. **A turn with no
//!   row** -- a reply's, a job's -- **gets one on a yes**, to send it again:
//!   nobody may be there to say "go on" (question 8; deploy's N2 on #1369).
//! - **A yes is for exactly that request, once**: kept in `held-yeses.json`
//!   for the same agent's later grants ([`yeses_for`]) until the proxy says
//!   it's spent ([`used`]), or [`YES_FOR`] has passed. **Only ever once**
//!   (#2039): no yes for a task, a route, everything for a task, or "Always
//!   allow" -- money asks every time.
//! - **A call to a connection's MCP tool waits the same way** (step 9b2):
//!   `mcp_adopt` asks, its row waits here ([`wait_for`]), and [`settle`]
//!   hands it back or fails it; its yes is `mcp_adopt`'s to keep.

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use vilago_core::actions::{Action, ConnectionChange, Kind};
use vilago_core::{ConvId, InstanceKey, TaskAct, TaskId, TurnId};
use vilago_proxy::{Allowed, LogLine};

/// The rows waiting on a held request's answer, under the home.
const ROWS: &str = "held-rows.json";

/// The yeses not yet spent, under the home.
const YESES: &str = "held-yeses.json";

/// **The keys pasted with a yes, still sealed** (#1981): each the card's
/// sealed submission, for the yes it came with. Ciphertext only: the
/// handoff key that opens it is in `handoffs/keys`, deleted when it's
/// opened at the agent's next grant ([`pasted_for`]), or after a day
/// unused, and swept at boot. Nothing here opens without it.
const PASTES: &str = "held-pastes.json";

/// What a paste's handoff is made for, in its key file.
pub(crate) const PASTE_PURPOSE: &str = "ponto-paste";

/// **The tools whose answers a turn didn't write and can't vouch for**
/// (part C; Yuki, 2026-10-31: mail, calendar, Bluesky, the web). Since #2039
/// no yes is for more than once, so this no longer narrows a card; a call's
/// note still says it read what others wrote (`calls`). A CLI's own web
/// tools don't pass through the harness, and aren't seen.
pub(crate) const UNTRUSTED: &[&str] = &[
    "read_mail",
    "save_attachment",
    "search_mail",
    "mail_json",
    "read_calendar",
    "bluesky_read",
    "bluesky_messages",
    "site_login",
    "chrome_start",
];

/// The turns that have read untrusted content, kept a day.
static UNTRUSTING: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

/// **`turn` read untrusted content** (an [`UNTRUSTED`] tool answered it).
pub(crate) fn read_untrusted(turn: &TurnId) {
    let mut seen = UNTRUSTING.lock().unwrap_or_else(|e| e.into_inner());
    seen.retain(|_, at| at.elapsed() < Duration::from_secs(YES_FOR));
    seen.insert(turn.0.clone(), Instant::now());
}

/// **[`read_untrusted`], in `home`**: what its turn's callers mark. Its live
/// grants keep their yeses, which are each for one request (#2039).
pub(crate) fn read_untrusted_in(_home: &Path, turn: &TurnId) {
    read_untrusted(turn);
}

/// **A connection's new access token, for the turns running with it**
/// (Ponto step 13a): each live grant of `person`'s agents that has its
/// token endpoint is sent again under its own name, with the new token and
/// when it runs out, so a turn that outlives an access token keeps working.
pub(crate) fn refreshed(
    home: &Path,
    person: &vilago_core::HumanId,
    connection: &str,
    secret: &vilago_core::Secret,
    expires_at: Option<u64>,
) {
    regrant_where(home, |k| {
        let Some(g) = k.grant.as_mut().filter(|_| k.key.human == *person) else {
            return false;
        };
        let mut hit = false;
        for e in g.entries.iter_mut().filter(|e| e.connection == connection) {
            let Some(t) = e.token_endpoint.as_mut() else {
                continue;
            };
            t.expires_at = expires_at;
            e.secret = vilago_proxy::Secret::new(secret.expose());
            // **A JWT-shaped placeholder says the new `exp`** (step 13a2): a
            // refresh at the token endpoint answers with it.
            if e.jwt {
                e.placeholder = vilago_core::ponto::jwt_placeholder(connection, expires_at);
            }
            hit = true;
        }
        hit
    });
}

/// **The AI login's access token `turn_name`'s grant holds** (t13940):
/// what the way out puts on its Codex's requests to ChatGPT.
pub(crate) fn ai_login_secret(turn_name: &str) -> Option<vilago_proxy::Secret> {
    let known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    known
        .get(turn_name)?
        .grant
        .as_ref()?
        .entries
        .iter()
        .find(|e| e.connection == crate::ai_login::CONNECTION)
        .map(|e| e.secret.clone())
}

/// **An AI login's new access token, for the turns running on it** (#1966
/// step 2): each live grant whose AI-login entry holds `old` is sent again
/// with `new`, whoever's turn it is -- a founder's Codex runs other people's
/// agents too -- so a turn that outlives the old token keeps working.
pub(crate) fn ai_login_renewed(home: &Path, old: &str, new: &vilago_core::Secret) {
    regrant_where(home, |k| {
        let Some(g) = k.grant.as_mut() else {
            return false;
        };
        let mut hit = false;
        for e in g
            .entries
            .iter_mut()
            .filter(|e| e.connection == crate::ai_login::CONNECTION && e.secret.expose() == old)
        {
            e.secret = vilago_proxy::Secret::new(new.expose());
            hit = true;
        }
        hit
    });
}

/// **A connection changed under the turns running with it** (#1520 S9):
/// disconnected, its rule or groups switch changed, its key replaced, or a
/// lasting yes for it taken back. A spawned CLI's grant is made once, as
/// its turn starts, so until now it kept the real key, the old rule and the
/// old yes until it ended -- a pasted key with nowhere to revoke it, such as
/// a GitHub token, worst of all.
///
/// Each live grant of `person`'s agents, made in `home`, is sent again with that
/// connection's entry as a grant made now would hold it
/// (`proxy::entry_again`) -- or without it, where one made now wouldn't --
/// and with only the yeses for it that still stand. The install's own
/// GitHub token, which shares `github`'s name, isn't the person's and isn't
/// touched.
pub(crate) fn connection_changed(home: &Path, person: &vilago_core::HumanId, id: &str) {
    // Read first, so no file is read under the grants' lock.
    let now = crate::proxy::connection_now(home, person, id);
    let still: Vec<(String, String)> = {
        let _l = lock();
        read::<Yes>(home, YESES)
            .into_iter()
            .filter(|y| y.human == person.0 && y.allowed.connection == id)
            .map(|y| (y.agent, y.allowed.id))
            .collect()
    };
    regrant_where(home, |k| {
        if k.key.human != *person || k.home.as_deref() != Some(home) {
            return false;
        }
        let (key, reach) = (k.key.clone(), k.reach.clone());
        // **A quiet run's stays read only** (#1933; j2 on #1967), as
        // `proxy::apply` made it.
        let quiet = crate::quiet::run_of_turn(home, &k.asker.turn).is_some();
        let Some(g) = k.grant.as_mut() else {
            return false;
        };
        let mut changed = false;
        if let Some(i) = g
            .entries
            .iter()
            .position(|e| e.connection == id && e.placeholder != crate::proxy::GITHUB_PLACEHOLDER)
        {
            let again = match (&now, &reach) {
                (Some(now), Some(reach)) => {
                    crate::proxy::entry_again(now, &key, reach, &g.entries[i])
                }
                _ => None,
            };
            match again {
                Some(mut e) => {
                    if quiet {
                        e.rule = vilago_proxy::Rule::ReadOnly;
                    }
                    g.entries[i] = e
                }
                None => {
                    g.entries.remove(i);
                }
            }
            changed = true;
        }
        let before = g.allowed.len();
        g.allowed.retain(|y| {
            y.connection != id || still.iter().any(|(a, i)| *a == key.agent.0 && *i == y.id)
        });
        changed || g.allowed.len() != before
    });
}

/// **Each live grant `change` alters, sent again under its own name, while
/// they're held** (deploy's N1 on #1409). Every send of a live grant is
/// made under [`KNOWN`]'s lock, onto the proxy's one unbounded pipe, which
/// doesn't block: so two changes reach the proxy in the order they were
/// made, and the one it keeps last has both. Sent after the lock, a
/// refresh's copy taken before an untrusted read could arrive after the
/// read's, and put back the yeses for more than once it took away (B3).
fn regrant_where(home: &Path, mut change: impl FnMut(&mut Known) -> bool) {
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    for k in known.values_mut().filter(|k| k.ended.is_none()) {
        if !change(k) {
            continue;
        }
        if let Some(g) = &k.grant {
            crate::proxy::regrant(home, g.clone());
        }
    }
}

/// **A grant's turn read what other people wrote** through the way out
/// (Yuki, 2026-11-01): the turn it was made for has read untrusted content,
/// as if it had read mail.
pub(crate) fn read_others_on(home: &Path, turn_name: &str) {
    if let Some((_, asker)) = known(turn_name) {
        read_untrusted_in(home, &asker.turn);
    }
}

pub(crate) fn has_read_untrusted(turn: &TurnId) -> bool {
    let seen = UNTRUSTING.lock().unwrap_or_else(|e| e.into_inner());
    seen.contains_key(&turn.0)
}

/// The agent and the connection of `c`, as people read them, and the
/// connection as its person linked it.
fn names(
    home: &Path,
    c: &ConnectionChange,
) -> (String, String, Option<vilago_core::ponto::Description>) {
    let agent = crate::state::current(home)
        .map(|st| st.registry.shown(&c.by.agent))
        .unwrap_or_else(|_| c.by.agent.0.clone());
    let linked = linked_connection(home, &c.by.human, &c.connection);
    let connection = linked
        .as_ref()
        .map(|d| d.name.clone())
        .or_else(|| vilago_core::ponto::catalog::find(&c.connection).map(|e| e.description.name))
        .unwrap_or_else(|| c.connection.clone());
    (agent, connection, linked)
}

/// **A connection as its person linked it**, where they have it.
fn linked_connection(
    home: &Path,
    human: &vilago_core::HumanId,
    id: &str,
) -> Option<vilago_core::ponto::Description> {
    vilago_core::ponto::load(&crate::keycard::capabilities_config_dir(home, human))
        .connections
        .into_iter()
        .find(|x| x.description.id.as_str() == id)
        .map(|x| x.description)
}

/// **How a card was answered** (`questions::decided`): whether the person
/// tapped its standing yes -- a soul's or an ask's own "don't ask me again".
/// **A held request's card has none** (#2039): money asks once at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Switch {
    /// Once.
    Off,
    /// The standing yes of a card that offers one.
    On,
}

/// **How long a yes waits to be spent**: a day, as an unanswered request
/// does (`proposals::PROPOSAL_MAX_AGE_SECS`).
const YES_FOR: u64 = 24 * 3600;

/// How long a grant's turn is still known after its lease ends: its held
/// line can be read after the command that sent it has finished.
const KNOWN_AFTER: Duration = Duration::from_secs(600);

/// **What a grant was made for**: the chat, the turn, and the row it was
/// working, if any.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Asker {
    pub(crate) conv: ConvId,
    pub(crate) turn: TurnId,
    pub(crate) task: Option<TaskId>,
    /// The install's operator, who answers for its own GitHub token.
    pub(crate) operator: Option<vilago_core::HumanId>,
}

struct Known {
    key: InstanceKey,
    asker: Asker,
    /// **The turn as a connection sees it** (#1520 S9), for what a
    /// connection that changed while it runs may still give it, and the
    /// home its grant was made in.
    reach: Option<vilago_core::ponto::Turn>,
    home: Option<std::path::PathBuf>,
    ended: Option<Instant>,
    /// The grant sent for it, to send again without its yeses for more
    /// than once if its turn reads untrusted content (deploy's B3 on #1382).
    grant: Option<vilago_proxy::Grant>,
}

static KNOWN: LazyLock<Mutex<HashMap<String, Known>>> = LazyLock::new(Default::default);

/// [`register_reaching`] without a turn or a home: for tests, which make
/// grants by hand.
#[cfg(test)]
pub(crate) fn register(turn_name: &str, key: &InstanceKey, asker: Asker) {
    register_reaching(None, turn_name, key, asker, None)
}

/// **A grant's turn name, kept with who it was made for**, so its held line
/// can be put to the right person, in the right chat. **And with the turn as
/// a connection sees it, and the home its grant was made in** (#1520 S9), as
/// `proxy::apply` knows them: what a connection that changes while the turn
/// runs may still give it ([`connection_changed`]). One registered without
/// them loses a changed connection's entry.
pub(crate) fn register_reaching(
    home: Option<&Path>,
    turn_name: &str,
    key: &InstanceKey,
    asker: Asker,
    reach: Option<vilago_core::ponto::Turn>,
) {
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    known.retain(|_, k| k.ended.is_none_or(|e| e.elapsed() < KNOWN_AFTER));
    known.insert(
        turn_name.to_string(),
        Known {
            key: key.clone(),
            asker,
            reach,
            home: home.map(Path::to_path_buf),
            ended: None,
            grant: None,
        },
    );
}

/// **The grant for `turn_name`** ([`register`]ed already), **kept and
/// sent with `send` in one step**, under [`KNOWN`]'s lock as every regrant
/// is ([`regrant_where`]): one made meanwhile goes after it, never before.
/// Whether `send` sent it.
pub(crate) fn granted_as(
    turn_name: &str,
    grant: vilago_proxy::Grant,
    send: impl FnOnce(vilago_proxy::Grant) -> bool,
) -> bool {
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = known.get_mut(turn_name) {
        k.grant = Some(grant.clone());
    }
    send(grant)
}

/// Its lease ended: known a while longer, then forgotten.
pub(crate) fn ended(turn_name: &str) {
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = known.get_mut(turn_name) {
        k.ended = Some(Instant::now());
    }
}

/// **The agent a grant's turn name was made for** (step 8b's calls).
pub(crate) fn agent_of(turn_name: &str) -> Option<InstanceKey> {
    known(turn_name).map(|(key, _)| key)
}

fn known(turn_name: &str) -> Option<(InstanceKey, Asker)> {
    let known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    known
        .get(turn_name)
        .map(|k| (k.key.clone(), k.asker.clone()))
}

/// A row waiting on a held request's answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct HeldRow {
    proposal: u64,
    /// The row its turn was working; none for a reply's or a job's turn.
    #[serde(default)]
    task: Option<String>,
}

/// **A yes, for its agent's later grants**: once, for one request. One kept
/// from before #2039 for more than once reads as this, for its one request,
/// and is gone in a day ([`lasts`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Yes {
    #[serde(default)]
    paste_policy: u32,
    human: String,
    agent: String,
    at: u64,
    allowed: Allowed,
}

/// The files' lock: held only to read or write one, never across the task
/// store or the actions store.
fn lock() -> std::sync::MutexGuard<'static, ()> {
    static L: Mutex<()> = Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

fn read<T: serde::de::DeserializeOwned>(home: &Path, file: &str) -> Vec<T> {
    std::fs::read(home.join(file))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write<T: Serialize>(home: &Path, file: &str, all: &[T]) -> Result<()> {
    vilago_core::atomic::replace(&home.join(file), &serde_json::to_vec(all)?, Some(0o600))
        .with_context(|| format!("writing {file}"))
}

/// **A held line, put to its person** as a card, its row kept waiting. One
/// whose turn isn't known any more is said and left: there's nobody to ask
/// for.
pub(crate) fn raise(home: &Path, l: &LogLine) {
    if let Err(e) = raise_card(home, l) {
        eprintln!("vilago: proxy: a held request wasn't put to its person: {e:#}");
    }
}

fn raise_card(home: &Path, l: &LogLine) -> Result<()> {
    let (Some(turn), Some(held), Some(connection)) =
        (l.turn.as_deref(), l.held.as_ref(), l.connections.first())
    else {
        return Ok(());
    };
    // **A store and a paste in one request** (j2's MUST 1 on #2154): the
    // proxy refuses it; one that reaches here is asked of nobody, so no yes
    // `check_grant` would refuse is ever written.
    if held.store.is_some() && held.paste.is_some() {
        println!("vilago: proxy: {turn}'s held request stores a key and asks for a paste, so nobody is asked");
        return Ok(());
    }
    let Some((key, asker)) = known(turn) else {
        println!(
            "vilago: proxy: {turn} isn't known any more, so nobody is asked about its held request"
        );
        return Ok(());
    };
    // **A key stored in another service** (#1947 PR 2), as the proxy found
    // it, and checked again here: its connection is the person's own and its
    // key may be stored. One that isn't is asked of nobody, so no card says
    // otherwise of what the proxy will hold.
    let store = match held.store.as_ref() {
        None => None,
        Some(o) => {
            let source = linked_connection(home, &key.human, &o.source)
                .filter(vilago_core::ponto::may_be_stored);
            let Some(source) = source else {
                println!(
                    "vilago: proxy: {key}'s store of {} in {connection} is not one of its person's \
                     keys that may be stored, so nobody is asked",
                    o.source
                );
                return Ok(());
            };
            Some(vilago_core::actions::StoreOf {
                source: o.source.clone(),
                source_name: vilago_core::text::one_line(&source.name, 100),
                names: o
                    .names
                    .iter()
                    .map(|n| vilago_core::text::one_line(n, 100))
                    .filter(|n| !n.is_empty())
                    .collect(),
                target: o
                    .target
                    .as_deref()
                    .map(|t| vilago_core::text::one_line(t, 200))
                    .filter(|t| !t.is_empty()),
            })
        }
    };
    // **A key to paste** (#1981), as the proxy found it: its handoff is
    // made below, once the same request isn't already waiting on a card.
    let paste = held.paste.as_ref().map(|p| vilago_core::actions::PasteOf {
        policy: vilago_proxy::PASTE_POLICY,
        name: vilago_core::text::one_line(&p.name, 100),
        places: p
            .places
            .iter()
            .take(20)
            .map(|x| vilago_core::text::one_line(x, 200))
            .collect(),
        listed: p.listed,
        names: p
            .names
            .iter()
            .map(|n| vilago_core::text::one_line(n, 100))
            .filter(|n| !n.is_empty())
            .collect(),
        target: p
            .target
            .as_deref()
            .map(|t| vilago_core::text::one_line(t, 200))
            .filter(|t| !t.is_empty()),
        money: p.money,
        handoff: None,
    });
    let mut change = ConnectionChange {
        by: key.clone(),
        connection: connection.clone(),
        method: l.method.clone().unwrap_or_default(),
        host: l.host.clone(),
        port: l.port,
        path: l.path.clone().unwrap_or_default(),
        query: held.query.clone(),
        content_type: held.content_type.clone(),
        body_sha256: held.body_sha256.clone(),
        body_start: held.body_start.clone(),
        body_len: held.body_len,
        files: held.files,
        keyless: held.keyless,
        task: asker.task.clone(),
        // **The AWS operation it names** (step 18c, part 2): its card shows
        // it, and a yes covers only it.
        operation: held.operation.clone(),
        store,
        paste,
    };
    let at = change.at();
    let actions = vilago_core::OwnerActions::open(home)?;
    // **Sent again before the answer: one card**, as a tool's ask is.
    if actions
        .waiting_same(&key.agent, &Action::ConnectionChange(change.clone()))?
        .is_some()
    {
        println!("vilago: proxy: {key} is already asking about {at}");
        return Ok(());
    }
    // **Never more cards than its own tools could leave waiting**, so an
    // agent a page steers can't fill the card.
    let open = vilago_core::Questions::open(home)?.open_own(&key.agent)?;
    if open >= vilago_tools::MAX_WAITING {
        println!(
            "vilago: proxy: {key} has {open} requests waiting on its person, so its held {at} \
             isn't asked about"
        );
        return Ok(());
    }
    // **A handoff per card** (#1981): what its field seals the key to. Made
    // only for a card that's put, past the cap check (j2's SHOULD 3 on
    // #2154), so no key is left behind for one that isn't.
    if let Some(p) = change.paste.as_mut() {
        let b = crate::handoff::Handoffs::open(home)?.new_handoff(
            &key.human,
            PASTE_PURPOSE,
            vilago_core::now(),
        )?;
        p.handoff = Some(vilago_core::actions::PasteHandoff {
            handoff: b.handoff,
            identity_pk: b.identity_pk,
            handoff_pk: b.handoff_pk,
            expires_at: b.expires_at,
            handoff_sig: b.handoff_sig,
        });
    }
    let action = Action::ConnectionChange(change);
    let p = actions.propose_as_with_reason(
        &key.human,
        &key.agent,
        &asker.conv,
        &asker.turn,
        action,
        false,
        None,
    )?;
    wait_for(home, p.seq, asker.task.as_ref())?;
    println!(
        "vilago: proxy: asking {} about {key}'s held {at}",
        key.human.0
    );
    Ok(())
}

/// **`task` waits for `proposal`'s answer**, and is handed back or failed
/// with it ([`settle`]); with no row, a yes raises one.
pub(crate) fn wait_for(home: &Path, proposal: u64, task: Option<&TaskId>) -> Result<()> {
    let _l = lock();
    let mut rows: Vec<HeldRow> = read(home, ROWS);
    rows.push(HeldRow {
        proposal,
        task: task.map(|t| t.0.clone()),
    });
    write(home, ROWS, &rows)
}

/// **The rows of `ids` not waiting on a held request's answer**: what the
/// stranded sweep and boot may report or hand out. Order kept.
pub(crate) fn not_waiting_on_a_yes(home: &Path, ids: Vec<TaskId>) -> Vec<TaskId> {
    let rows: Vec<HeldRow> = {
        let _l = lock();
        read(home, ROWS)
    };
    ids.into_iter()
        .filter(|id| {
            !rows
                .iter()
                .any(|r| r.task.as_deref() == Some(id.0.as_str()))
        })
        .collect()
}

/// **A yes, kept for the agent's later grants** (`run_action`), and what
/// the chat is told.
pub(crate) fn allow(home: &Path, request: u64, c: &ConnectionChange) -> Result<String> {
    let yes = Yes {
        paste_policy: c.paste.as_ref().map_or(0, |p| p.policy),
        human: c.by.human.0.clone(),
        agent: c.by.agent.0.clone(),
        at: vilago_core::now(),
        allowed: Allowed {
            id: format!("actions:{request}"),
            connection: c.connection.clone(),
            method: c.method.clone(),
            host: c.host.clone(),
            port: c.port,
            path: c.path.clone(),
            query: c.query.clone(),
            content_type: c.content_type.clone(),
            body_sha256: c.body_sha256.clone(),
            // **Keyless as it was asked** (Yuki's answer on t3844): the
            // proxy lets it through only for the same kind of change.
            keyless: c.keyless,
            // **For the AWS operation it was asked about** (step 18c, part
            // 2), and no other at the same path.
            operation: c.operation.clone(),
            // **For the store it was asked about** (#1947 PR 2): the proxy puts
            // that connection's key in that request, once.
            store_from: c.store.as_ref().map(|st| st.source.clone()),
            // **For the paste it was asked about** (#1981): only with the key
            // sealed on the card, kept sealed until the agent's next grant.
            paste: c.paste.as_ref().map(|p| p.name.clone()),
        },
    };
    // **Never a yes for a store and a paste in one** (j2's MUST 1 on #2154):
    // `check_grant` would refuse it, and the agent's grants with it.
    if c.store.is_some() && c.paste.is_some() {
        anyhow::bail!("this request both stores a key and asks for one, which vilago doesn't do");
    }
    let handoff = c
        .paste
        .as_ref()
        .and_then(|p| p.handoff.as_ref())
        .map(|h| h.handoff.as_str());
    current_paste(c)?;
    if c.paste.is_some() && !handoff.is_some_and(|h| bind_sealed(home, h, &yes.allowed.id)) {
        anyhow::bail!(
            "this asks you to paste a key, which only the card in your Tasks app can carry, \
             sealed. Paste it there and tap Store it"
        );
    }
    {
        let _l = lock();
        let now = vilago_core::now();
        let mut yeses: Vec<Yes> = read(home, YESES);
        yeses.retain(|y| lasts(y, now) && y.allowed.id != yes.allowed.id);
        yeses.push(yes);
        write(home, YESES, &yeses)?;
    }
    let back = c
        .task
        .as_ref()
        .map(|t| format!(" {} is back with me, to send it.", t.0))
        .unwrap_or_else(|| " I'll send it again.".to_string());
    if let Some(p) = &c.paste {
        let (_, connection, _) = names(home, c);
        return Ok(format!(
            "Approved for one send to {connection} as {}. Vilago uses your paste once and \
             forgets it. The service may keep it and your agents may be able to read it back.{back}",
            if p.listed && !p.names.is_empty() {
                p.names.join(", ")
            } else {
                p.name.clone()
            }
        ));
    }
    if let Some(st) = &c.store {
        let (_, connection, _) = names(home, c);
        return Ok(format!(
            "Allowed once: your {} key goes into {connection}{}, in the one request, when the \
             agent sends it again. It is kept nowhere else, and your agents never see it.{back}",
            st.source_name,
            if st.names.is_empty() {
                String::new()
            } else {
                format!(" as {}", st.names.join(", "))
            }
        ));
    }
    Ok(format!("Allowed once: {} {}.{back}", c.method, c.at()))
}

/// Whether a yes still stands at `now`: a day.
fn lasts(y: &Yes, now: u64) -> bool {
    y.at + YES_FOR > now
        && (y.allowed.paste.is_none() || y.paste_policy == vilago_proxy::PASTE_POLICY)
}

/// **A connection disconnected takes its yeses with it** (part C).
pub(crate) fn forget(home: &Path, person: &vilago_core::HumanId, connection: &str) {
    let _l = lock();
    let mut yeses: Vec<Yes> = read(home, YESES);
    let before = yeses.len();
    let gone: Vec<String> = yeses
        .iter()
        .filter(|y| y.human == person.0 && y.allowed.connection == connection)
        .map(|y| y.allowed.id.clone())
        .collect();
    yeses.retain(|y| !(y.human == person.0 && y.allowed.connection == connection));
    // **Its pasted keys too** (#1981).
    {
        let mut p = pasted_keys(home);
        for id in &gone {
            p.remove(id);
        }
    }
    if yeses.len() != before {
        if let Err(e) = write(home, YESES, &yeses) {
            eprintln!(
                "vilago: {}'s yeses for {connection} weren't dropped: {e:#}",
                person.0
            );
        }
    }
}

/// **The yeses for a grant made for `asker`** (deploy's B2 and B3 on
/// #1382): its agent's own, each for one request, for a connection the
/// grant holds.
pub(crate) fn granted(
    home: &Path,
    key: &InstanceKey,
    connections: &[&str],
    _asker: &Asker,
) -> Vec<Allowed> {
    stored(home, key, connections)
        .into_iter()
        .map(|y| y.allowed)
        .collect()
}

/// Every standing yes of `key`'s for these connections, whatever the grant.
#[cfg(test)]
pub(crate) fn yeses_for(home: &Path, key: &InstanceKey, connections: &[&str]) -> Vec<Allowed> {
    stored(home, key, connections)
        .into_iter()
        .map(|y| y.allowed)
        .collect()
}

fn stored(home: &Path, key: &InstanceKey, connections: &[&str]) -> Vec<Yes> {
    let now = vilago_core::now();
    let yeses: Vec<Yes> = {
        let _l = lock();
        read(home, YESES)
    };
    yeses
        .into_iter()
        .filter(|y| {
            y.human == key.human.0
                && y.agent == key.agent.0
                && lasts(y, now)
                && connections.contains(&y.allowed.connection.as_str())
        })
        .collect()
}

/// **The proxy spent a yes**: it isn't granted again.
pub(crate) fn used(home: &Path, turn: &str, id: &str) {
    forget_pasted(home, id);
    let _l = lock();
    let mut yeses: Vec<Yes> = read(home, YESES);
    let before = yeses.len();
    yeses.retain(|y| y.allowed.id != id);
    if yeses.len() == before {
        return;
    }
    match write(home, YESES, &yeses) {
        Ok(()) => println!("vilago: proxy: {turn} spent the yes {id}"),
        Err(e) => eprintln!("vilago: proxy: {turn} spent the yes {id}, and it wasn't kept: {e:#}"),
    }
}

/// **A key pasted on a card, still sealed** (#1981): the card's sealed
/// submission, for the yes it came with.
#[derive(Clone, Serialize, Deserialize)]
struct Sealed {
    /// The card's handoff, which it was sealed to.
    handoff: String,
    /// The yes it came with, once that's recorded ([`allow`]).
    #[serde(default)]
    yes: Option<String>,
    at: u64,
    sub: crate::handoff::Submission,
}

/// **The keys pasted with a yes and opened** (#1981), by the yes's id:
/// in memory only, in its install, for the grants made until the yes is
/// spent or gone. A restart loses them, and the agent's next send gets a
/// new card.
#[derive(Default)]
struct PastedKeys(Mutex<HashMap<String, vilago_proxy::Secret>>);

fn pasted_keys(
    home: &Path,
) -> std::sync::MutexGuard<'static, HashMap<String, vilago_proxy::Secret>> {
    vilago_core::install::Install::of(home)
        .get::<PastedKeys>()
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn current_paste(c: &ConnectionChange) -> Result<()> {
    if c.paste
        .as_ref()
        .is_some_and(|p| p.policy != vilago_proxy::PASTE_POLICY)
    {
        anyhow::bail!("This paste card has expired. Decline it and ask your agent for a new one.")
    }
    Ok(())
}

/// **The card's sealed key, kept for the yes it comes with** (#1981),
/// before that yes is recorded: sealed as it came, never opened here. Only
/// for a card whose request asks for a paste, sealed to that card's own
/// handoff.
pub(crate) fn keep_sealed(
    home: &Path,
    c: &ConnectionChange,
    sub: crate::handoff::Submission,
) -> Result<()> {
    current_paste(c)?;
    let Some(h) = c.paste.as_ref().and_then(|p| p.handoff.as_ref()) else {
        anyhow::bail!("this request doesn't ask for a key to paste");
    };
    if sub.handoff != h.handoff
        || sub.kind != "handoff.submit"
        || sub.ct.len() > crate::handoff::MAX_CT * 2
    {
        anyhow::bail!("that key wasn't sealed for this card");
    }
    let _l = lock();
    let now = vilago_core::now();
    let mut all: Vec<Sealed> = read(home, PASTES);
    all.retain(|p| p.handoff != h.handoff && p.at + YES_FOR > now);
    all.push(Sealed {
        handoff: h.handoff.clone(),
        yes: None,
        at: now,
        sub,
    });
    write(home, PASTES, &all)
}

/// **The sealed key of `handoff`'s card, bound to the yes `id`**: whether
/// there is one.
fn bind_sealed(home: &Path, handoff: &str, id: &str) -> bool {
    let _l = lock();
    let mut all: Vec<Sealed> = read(home, PASTES);
    let Some(p) = all
        .iter_mut()
        .find(|p| p.handoff == handoff && p.yes.is_none())
    else {
        return false;
    };
    p.yes = Some(id.to_string());
    write(home, PASTES, &all).is_ok()
}

/// **The pasted keys for a grant's paste yeses** (#1981), each opened here,
/// at the first grant that carries its yes: the card's handoff key opens
/// it and is deleted ([`crate::handoff::Handoffs::complete`]), and the key
/// is kept in memory for that yes alone. One that won't open, isn't the
/// agent's person's, or is under [`vilago_proxy`]'s 8 characters, is
/// dropped: the yes then finds no key, and the agent's send gets a new card.
pub(crate) fn pasted_for(
    home: &Path,
    key: &InstanceKey,
    allowed: &[Allowed],
) -> Vec<vilago_proxy::Pasted> {
    // **Keys whose yes is gone go with it** (j2's nit on #2154): spent, or
    // run out unused.
    {
        let now = vilago_core::now();
        let live: std::collections::HashSet<String> = {
            let _l = lock();
            read::<Yes>(home, YESES)
                .into_iter()
                .filter(|y| lasts(y, now))
                .map(|y| y.allowed.id)
                .collect()
        };
        pasted_keys(home).retain(|id, _| live.contains(id));
    }
    let mut out = Vec::new();
    for y in allowed.iter().filter(|y| y.paste.is_some()) {
        if let Some(v) = open_pasted(home, key, &y.id) {
            out.push(vilago_proxy::Pasted {
                yes: y.id.clone(),
                value: v,
            });
        }
    }
    out
}

/// The key pasted for yes `id`, opened now if it isn't yet.
fn open_pasted(home: &Path, key: &InstanceKey, id: &str) -> Option<vilago_proxy::Secret> {
    if let Some(v) = pasted_keys(home).get(id) {
        return Some(v.clone());
    }
    let sealed = {
        let _l = lock();
        let mut all: Vec<Sealed> = read(home, PASTES);
        let i = all.iter().position(|p| p.yes.as_deref() == Some(id))?;
        let s = all.remove(i);
        if let Err(e) = write(home, PASTES, &all) {
            eprintln!("vilago: proxy: the sealed key for {id} wasn't dropped: {e:#}");
        }
        s
    };
    let opened = match crate::handoff::Handoffs::open(home)
        .map(|h| h.complete(&sealed.sub, vilago_core::now()))
    {
        Ok(crate::handoff::Completed::Opened(o)) => o,
        Ok(crate::handoff::Completed::Refused(r)) => {
            println!(
                "vilago: proxy: {key}'s pasted key for {id} wasn't opened ({}), so its next send \
                 asks again",
                r.word()
            );
            return None;
        }
        Err(e) => {
            eprintln!("vilago: proxy: {key}'s pasted key for {id} wasn't opened: {e:#}");
            return None;
        }
    };
    if opened.person != key.human || opened.purpose != PASTE_PURPOSE {
        println!("vilago: proxy: a pasted key for {id} wasn't sealed for {key}, so it's dropped");
        return None;
    }
    let value = paste_value(opened.secret.expose())?;
    pasted_keys(home).insert(id.to_string(), value.clone());
    Some(value)
}

/// **The key in what the card sealed**: `{"secret_type":"paste","secret":…}`,
/// at least 8 characters, as the proxy masks no shorter, and one line.
fn paste_value(plain: &str) -> Option<vilago_proxy::Secret> {
    let j: serde_json::Value = serde_json::from_str(plain).ok()?;
    if j["secret_type"] != "paste" {
        return None;
    }
    let v = j["secret"].as_str()?.trim();
    (v.chars().count() >= PASTE_SHORTEST && v.len() <= 8 * 1024 && !v.chars().any(char::is_control))
        .then(|| vilago_proxy::Secret::new(v))
}

/// The shortest key a person may paste: what the proxy masks.
pub(crate) const PASTE_SHORTEST: usize = 8;

/// **A paste's key, forgotten** (#1981): spent, or its yes gone.
fn forget_pasted(home: &Path, id: &str) {
    pasted_keys(home).remove(id);
    let _l = lock();
    let mut all: Vec<Sealed> = read(home, PASTES);
    let before = all.len();
    all.retain(|p| p.yes.as_deref() != Some(id));
    if all.len() != before {
        let _ = write(home, PASTES, &all);
    }
}

/// **What a held card asked for**, as its rows are told: a request through
/// the proxy, or a call to an MCP server's tool (step 9b2).
#[derive(Clone)]
struct Asked {
    by: InstanceKey,
    /// `POST api.github.com/…`, or `linear__create_issue`.
    what: String,
    /// What its agent does on a yes.
    again: &'static str,
    /// How a row raised for a yes begins: `Send`, `Call`.
    verb: &'static str,
    /// What a no means: `wasn't sent`.
    not: &'static str,
    pointer: String,
}

fn asked_of(a: &Action) -> Option<Asked> {
    match a {
        Action::ConnectionChange(c) => Some(Asked {
            by: c.by.clone(),
            what: format!("{} {}", c.method, c.at()),
            again: "send exactly it again -- the same query, content type and body -- and it \
                    goes through",
            verb: "Send",
            not: "wasn't sent",
            pointer: format!("https://{}", c.at()),
        }),
        Action::McpCall(c) => Some(Asked {
            by: c.by.clone(),
            what: vilago_core::text::one_line(&c.name, 120),
            again: "call it again with exactly the same arguments, and it runs",
            verb: "Call",
            not: "wasn't called",
            pointer: c.name.clone(),
        }),
        // **A press that would pay** (#2040): its row is handed back to press
        // it again.
        Action::BrowserPay(p) => Some(Asked {
            by: p.by.clone(),
            what: format!(
                "\"{}\" on {}",
                vilago_core::text::one_line(&p.button, 80),
                vilago_core::text::one_line(&p.site, 80)
            ),
            again: "press the same button on the same site again, and it goes through",
            verb: "Press",
            not: "wasn't pressed",
            pointer: format!("https://{}", p.site),
        }),
        _ => None,
    }
}

/// How a held request's question came out, once it has.
enum Went {
    /// Its yes is kept, for the agent's next grants.
    Allowed(Asked),
    /// A no, a lapse, or a yes that couldn't be kept: why.
    NotAllowed(Asked, String),
}

fn went(all: &[vilago_core::actions::Entry], proposal: u64, who: &str) -> Option<Went> {
    let p = vilago_core::proposals::find(all, proposal)?;
    let c = asked_of(&p.what)?;
    for e in all {
        match &e.kind {
            Kind::Declined {
                proposal: q,
                reason,
                ..
            } if *q == proposal => {
                let why = reason.clone().unwrap_or_else(|| format!("{who} said no"));
                return Some(Went::NotAllowed(c, why));
            }
            Kind::Requested { proposal: q, .. } if *q == proposal => {
                let request = e.seq;
                return all.iter().find_map(|d| match &d.kind {
                    Kind::Done { request: r, .. } if *r == request => {
                        Some(Went::Allowed(c.clone()))
                    }
                    Kind::Failed {
                        request: r, reason, ..
                    } if *r == request => Some(Went::NotAllowed(c.clone(), reason.clone())),
                    _ => None,
                });
            }
            _ => {}
        }
    }
    None
}

/// **A row for the agent whose turn had none**, in the chat it asked from:
/// "Send POST api.github.com/... again", which it is handed at once; the
/// way every wait with no row is woken (`work::parked::carry_on`, #2058),
/// and so once. `None` when it's raised already.
fn row_for_a_yes(
    tasks: &vilago_core::Tasks,
    conv: &ConvId,
    c: &Asked,
    who: &str,
) -> Result<Option<TaskId>> {
    crate::work::parked::carry_on(
        tasks,
        conv,
        &c.by,
        &format!("{} {} again, allowed once", c.verb, c.what),
        &format!("{who} allowed {} once, on its card: {}.", c.what, c.again),
        &c.pointer,
    )
    .context("a held request's yes")
}

/// **On the housekeeping tick: hand back, or fail, each row whose held
/// request has its answer.**
pub(crate) fn settle(at: vilago_home::here::Here<'_>) {
    if let Err(e) = settle_rows(at) {
        eprintln!("vilago: could not settle the rows waiting on a held request: {e:#}");
    }
}

/// [`settle`]: the rows read, and the lock let go, before the actions store
/// and the task store are; taken again only to drop what was dealt with. A
/// row its person or agent ended meanwhile is left as it is.
fn settle_rows(at: vilago_home::here::Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let rows: Vec<HeldRow> = {
        let _l = lock();
        read(home, ROWS)
    };
    if rows.is_empty() {
        return Ok(());
    }
    let all = vilago_core::OwnerActions::open(home)?.read_all()?;
    let tasks = vilago_core::Tasks::open(home)?;
    let board = tasks.sweep(vilago_core::Sweep::Tick)?.rows;
    let (mut back, mut dealt) = (Vec::new(), Vec::new());
    for h in &rows {
        let who = vilago_core::proposals::find(&all, h.proposal)
            .and_then(|p| {
                st.registry
                    .humans
                    .iter()
                    .find(|x| x.id == p.human)
                    .map(|x| x.display.clone())
            })
            .unwrap_or_else(|| "Your person".to_string());
        let Some(how) = went(&all, h.proposal, &who) else {
            if vilago_core::proposals::find(&all, h.proposal).is_none() {
                dealt.push(h.proposal);
            }
            continue;
        };
        dealt.push(h.proposal);
        let Some(task) = &h.task else {
            // **A yes with no row gets one**, the agent's own, to send it
            // again (question 8; deploy's N2 on #1369): on a job's turn
            // nobody is there to say "go on". A no needs nothing: the card
            // said it.
            if let (Went::Allowed(c), Some(p)) =
                (&how, vilago_core::proposals::find(&all, h.proposal))
            {
                back.extend(row_for_a_yes(&tasks, &p.conv, c, &who)?);
            }
            continue;
        };
        let Some(row) = board.iter().find(|r| r.id.0 == *task) else {
            continue;
        };
        let open = |r: &vilago_core::Row| !r.state.is_terminal();
        if !open(row) {
            // **A row its agent failed while held comes back on a yes** (home,
            // 2026-10-31): git shows a held push only as a 403, never the
            // proxy's words, so the agent took it for a failure and failed
            // the row a moment before the yes. One its person ended stays.
            let failed = |r: &vilago_core::Row| r.state == vilago_core::State::Failed;
            if let (true, Went::Allowed(c)) = (failed(row), &how) {
                let note = format!(
                    "{who} allowed {} once, after this was failed: {}.",
                    c.what, c.again
                );
                if tasks
                    .apply_as_harness(
                        &row.id,
                        &row.origin,
                        None,
                        Some(vilago_core::Action::Reopen),
                        TaskAct::Reopened { note: Some(note) },
                        failed,
                    )?
                    .is_some()
                {
                    back.push(row.id.clone());
                }
            }
            continue;
        }
        match how {
            Went::Allowed(c) => {
                let text = format!("{who} allowed {} once: {}.", c.what, c.again);
                if tasks
                    .append_if(&row.id, &row.origin, None, TaskAct::Noted { text }, open)?
                    .is_some()
                {
                    back.push(row.id.clone());
                }
            }
            Went::NotAllowed(c, why) => {
                println!(
                    "vilago: {} waited on {}, which wasn't allowed: {why}",
                    row.id.0, c.what
                );
                tasks.apply_as_harness(
                    &row.id,
                    &row.origin,
                    None,
                    Some(vilago_core::Action::Fail),
                    TaskAct::Failed {
                        note: Some(format!("{} {}: {why}.", c.what, c.not)),
                        files: Vec::new(),
                    },
                    open,
                )?;
            }
        }
    }
    if !dealt.is_empty() {
        let _l = lock();
        let mut now: Vec<HeldRow> = read(home, ROWS);
        now.retain(|r| !dealt.contains(&r.proposal));
        write(home, ROWS, &now)?;
    }
    if back.is_empty() {
        return Ok(());
    }
    crate::work::hand_out(
        home,
        accounts,
        st,
        &tasks.sweep(vilago_core::Sweep::Tick)?.rows,
        &back,
        crate::work::Why {
            said: "was waiting on its person's yes to a held request, and has it",
            because: "its person allowed the request its turn sent, once",
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use vilago_core::{HumanId, Party, Sweep, Tasks, Verb};
    use vilago_proxy::{HeldRequest, What};

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn j1() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }

    fn conv() -> ConvId {
        ConvId("room-yuki-j1".into())
    }

    /// A home with a row `j1` is on, claimed.
    fn home_with_a_row(tag: &str) -> (std::path::PathBuf, TaskId) {
        let home = vilago_core::test_support::scratch(&format!("held-{tag}"));
        let tasks = Tasks::open(&home).unwrap();
        let made = tasks
            .create(vilago_core::NewRow {
                conv: conv(),
                by: Some(Party::Human { human: yuki() }),
                verb: Verb::Do,
                pointer: vilago_core::Pointer::new("weekly notes").unwrap(),
                to: Party::Agent { instance: j1() },
                ..Default::default()
            })
            .unwrap();
        tasks
            .append(
                &made.id,
                &conv(),
                Some(Party::Agent { instance: j1() }),
                TaskAct::Claimed,
            )
            .unwrap();
        (home, made.id)
    }

    fn row(home: &Path, id: &TaskId) -> vilago_core::Row {
        Tasks::open(home)
            .unwrap()
            .sweep(Sweep::Tick)
            .unwrap()
            .rows
            .into_iter()
            .find(|r| &r.id == id)
            .unwrap()
    }

    /// What the room's record says was handed out again.
    fn handed_back(home: &Path, id: &TaskId) -> bool {
        vilago_core::Timeline::open(home, &conv())
            .unwrap()
            .read_all()
            .unwrap()
            .iter()
            .any(|e| {
                matches!(&e.kind, vilago_core::EventKind::Decision { what, .. }
                    if *what == format!("{} is being worked again", id.0))
            })
    }

    fn held_line(turn: &str, body: &str) -> LogLine {
        let mut l: LogLine = serde_json::from_value(serde_json::json!({
            "turn": turn, "what": "held", "host": "api.github.com", "port": 443,
            "method": "POST", "path": "/repos/yuki/v/issues", "status": 403,
            "connections": ["github"],
        }))
        .unwrap();
        l.what = What::Held;
        l.held = Some(Box::new(HeldRequest {
            query: Some("draft=1".into()),
            content_type: Some("application/json".into()),
            body_sha256: "ab".repeat(32),
            body_start: body.into(),
            body_len: None,
            files: None,
            keyless: false,
            operation: None,
            store: None,
            paste: None,
        }));
        l
    }

    fn waiting(home: &Path) -> Vec<vilago_core::actions::Waiting> {
        vilago_core::OwnerActions::open(home)
            .unwrap()
            .waiting_all()
            .unwrap()
    }

    /// **A held line becomes a card for the agent's person, and its row
    /// waits**; the same request sent again is one card; a turn the harness
    /// doesn't know asks nobody.
    #[test]
    fn a_held_line_asks_its_person_and_its_row_waits() {
        let (home, id) = home_with_a_row("raise");
        let name = format!("yuki.j1.{}", line!());
        register(
            &name,
            &j1(),
            Asker {
                conv: conv(),
                turn: TurnId("turn-1".into()),
                task: Some(id.clone()),
                operator: None,
            },
        );
        raise(&home, &held_line(&name, "{\"title\":\"Weekly\"}"));
        raise(&home, &held_line(&name, "{\"title\":\"Weekly\"}"));
        let w = waiting(&home);
        assert_eq!(w.len(), 1, "one card for one request");
        let p = &w[0].proposal;
        assert_eq!((p.human.clone(), p.asked_by.0.as_str()), (yuki(), "j1"));
        assert_eq!(p.conv, conv());
        let Action::ConnectionChange(c) = &p.what else {
            panic!("{:?}", p.what)
        };
        assert_eq!(c.task.as_ref(), Some(&id));
        assert_eq!(c.query.as_deref(), Some("draft=1"));
        assert_eq!(c.body_len, None, "its start is all of it");
        assert_eq!(c.content_type.as_deref(), Some("application/json"));
        assert!(not_waiting_on_a_yes(&home, vec![id.clone()]).is_empty());
        // **A long body's length reaches the card** (j2's N1 on #1388).
        let mut long = held_line(&name, "{\"body\":\"x\"}");
        long.path = Some("/repos/yuki/v/labels".into());
        long.held.as_mut().unwrap().body_len = Some(5000);
        raise(&home, &long);
        let all = waiting(&home);
        let lens: Vec<Option<u64>> = all
            .iter()
            .filter_map(|w| match &w.proposal.what {
                Action::ConnectionChange(c) => Some(c.body_len),
                _ => None,
            })
            .collect();
        assert!(lens.contains(&Some(5000)), "{lens:?}");
        raise(&home, &held_line("yuki.j1.unknown", "{}"));
        assert_eq!(
            waiting(&home).len(),
            2,
            "the long one, and nobody for an unknown turn"
        );
    }

    fn answer(home: &Path, yes: bool) {
        let actions = vilago_core::OwnerActions::open(home).unwrap();
        let p = waiting(home)[0].proposal.seq;
        // As ask_questions does, putting it to them.
        actions.asked(p, 7).unwrap();
        if let Some(req) = actions.answer(p, &yuki(), yes).unwrap() {
            crate::questions::run_action(home, &req).unwrap();
        }
    }

    fn settle_now(home: &Path) {
        settle(vilago_home::here::Here::new(
            home,
            &crate::accounts::AccountMap::new(),
            &crate::state::State::default(),
        ));
    }

    /// **A yes is kept for the agent's own later grants, once**: its row is
    /// told to send it again and handed back; another agent's grant, or one
    /// without the connection, doesn't get it; spent, it's gone.
    #[tokio::test]
    async fn a_yes_hands_the_row_back_and_is_granted_once() {
        let (home, id) = home_with_a_row("yes");
        let name = format!("yuki.j1.{}", line!());
        let asker = Asker {
            conv: conv(),
            turn: TurnId("turn-1".into()),
            task: Some(id.clone()),
            operator: None,
        };
        register(&name, &j1(), asker);
        raise(&home, &held_line(&name, "{}"));
        settle_now(&home);
        assert!(
            not_waiting_on_a_yes(&home, vec![id.clone()]).is_empty(),
            "unanswered, still waiting"
        );
        answer(&home, true);
        let y = yeses_for(&home, &j1(), &["github"]);
        assert_eq!(y.len(), 1);
        assert_eq!(y[0].path, "/repos/yuki/v/issues");
        assert_eq!(y[0].query.as_deref(), Some("draft=1"));
        assert_eq!(y[0].content_type.as_deref(), Some("application/json"));
        assert!(yeses_for(&home, &InstanceKey::new("yuki", "j2"), &["github"]).is_empty());
        assert!(yeses_for(&home, &j1(), &["linear"]).is_empty());
        settle_now(&home);
        assert_eq!(
            not_waiting_on_a_yes(&home, vec![id.clone()]),
            vec![id.clone()]
        );
        let r = row(&home, &id);
        assert!(!r.state.is_terminal(), "{:?}", r.state);
        let said = format!("{:?}", r);
        assert!(said.contains("send exactly it again"), "{said}");
        assert!(handed_back(&home, &id), "handed back");
        used(&home, &name, &y[0].id);
        assert!(yeses_for(&home, &j1(), &["github"]).is_empty(), "spent");
    }

    /// **A change held without its connection's key says so, and its yes is
    /// for that kind alone** (Yuki's answer on t3844): the card is keyless,
    /// and so is the yes it grants, which the proxy matches only to a
    /// keyless change.
    #[tokio::test]
    async fn a_keyless_change_makes_a_keyless_card_and_yes() {
        let (home, id) = home_with_a_row("keyless");
        let name = format!("yuki.j1.{}", line!());
        let asker = Asker {
            conv: conv(),
            turn: TurnId("turn-1".into()),
            task: Some(id.clone()),
            operator: None,
        };
        register(&name, &j1(), asker);
        let mut l = held_line(&name, "[]");
        l.held.as_mut().unwrap().keyless = true;
        raise(&home, &l);
        let w = waiting(&home);
        let Action::ConnectionChange(c) = &w[0].proposal.what else {
            panic!("{:?}", w[0].proposal.what)
        };
        assert!(c.keyless, "{c:?}");
        assert!(
            w[0].proposal
                .what
                .summary()
                .contains("without the key of github"),
            "{}",
            w[0].proposal.what.summary()
        );
        answer(&home, true);
        let y = yeses_for(&home, &j1(), &["github"]);
        assert_eq!(y.len(), 1);
        assert!(y[0].keyless, "{y:?}");
        // And one held with its key gives a yes for that kind.
        let (home, id) = home_with_a_row("keyed");
        let name = format!("yuki.j1.{}", line!());
        let asker = Asker {
            conv: conv(),
            turn: TurnId("turn-1".into()),
            task: Some(id),
            operator: None,
        };
        register(&name, &j1(), asker);
        raise(&home, &held_line(&name, "[]"));
        answer(&home, true);
        let y = yeses_for(&home, &j1(), &["github"]);
        assert_eq!(y.len(), 1);
        assert!(!y[0].keyless, "{y:?}");
    }

    /// **A held AWS request's card and yes name its operation** (Ponto step
    /// 18c, part 2): the card shows it, and the yes covers only it.
    #[tokio::test]
    async fn a_held_aws_operation_is_on_its_card_and_its_yes() {
        let (home, id) = home_with_a_row("aws-op");
        let name = format!("yuki.j1.{}", line!());
        let asker = Asker {
            conv: conv(),
            turn: TurnId("turn-1".into()),
            task: Some(id),
            operator: None,
        };
        register(&name, &j1(), asker);
        let mut l = held_line(&name, "Action=TerminateInstances&InstanceId.1=i-1");
        l.connections = vec!["aws".into()];
        l.host = "ec2.us-east-1.amazonaws.com".into();
        l.path = Some("/".into());
        l.held.as_mut().unwrap().operation = Some("ec2:TerminateInstances".into());
        raise(&home, &l);
        let w = waiting(&home);
        let Action::ConnectionChange(c) = &w[0].proposal.what else {
            panic!("{:?}", w[0].proposal.what)
        };
        assert_eq!(c.operation.as_deref(), Some("ec2:TerminateInstances"));
        assert!(
            w[0].proposal
                .what
                .summary()
                .contains("(ec2:TerminateInstances)"),
            "{}",
            w[0].proposal.what.summary()
        );
        answer(&home, true);
        let y = yeses_for(&home, &j1(), &["aws"]);
        assert_eq!(y.len(), 1);
        assert_eq!(y[0].operation.as_deref(), Some("ec2:TerminateInstances"));
    }

    /// **A held row its agent failed comes back on a yes, reopened** (home,
    /// 2026-10-31: git shows the agent a held push only as a 403); a no
    /// leaves it failed, and one its person cancelled stays cancelled.
    #[tokio::test]
    async fn a_yes_reopens_a_held_row_its_agent_failed() {
        for (yes, act, back) in [
            (true, "failed", true),
            (false, "failed", false),
            (true, "cancelled", false),
        ] {
            let (home, id) = home_with_a_row(&format!("reopen-{yes}-{act}"));
            let name = format!("yuki.j1.{}.{yes}.{act}", line!());
            let asker = Asker {
                conv: conv(),
                turn: TurnId("turn-1".into()),
                task: Some(id.clone()),
                operator: None,
            };
            register(&name, &j1(), asker);
            raise(&home, &held_line(&name, "{}"));
            let ended = match act {
                "failed" => TaskAct::Failed {
                    note: Some("git push: 403".into()),
                    files: Vec::new(),
                },
                _ => TaskAct::Cancelled {
                    note: None,
                    stopped_for: None,
                    replaced_by: None,
                },
            };
            Tasks::open(&home)
                .unwrap()
                .append(&id, &conv(), Some(Party::Agent { instance: j1() }), ended)
                .unwrap();
            answer(&home, yes);
            settle_now(&home);
            let r = row(&home, &id);
            assert_eq!(!r.state.is_terminal(), back, "{yes} {act}: {:?}", r.state);
            assert_eq!(handed_back(&home, &id), back, "{yes} {act}");
            if back {
                let said = format!("{r:?}");
                assert!(said.contains("send exactly it again"), "{said}");
            }
            assert!(read::<HeldRow>(&home, ROWS).is_empty(), "dealt with");
        }
    }

    /// **A no fails the row, saying what wasn't sent**; nothing is granted.
    #[test]
    fn a_no_fails_the_row() {
        let (home, id) = home_with_a_row("no");
        let name = format!("yuki.j1.{}", line!());
        let asker = Asker {
            conv: conv(),
            turn: TurnId("turn-1".into()),
            task: Some(id.clone()),
            operator: None,
        };
        register(&name, &j1(), asker);
        raise(&home, &held_line(&name, "{}"));
        answer(&home, false);
        settle_now(&home);
        let r = row(&home, &id);
        assert!(r.state.is_terminal(), "{:?}", r.state);
        assert!(!handed_back(&home, &id));
        let said = format!("{:?}", r);
        assert!(
            said.contains("POST api.github.com/repos/yuki/v/issues wasn't sent"),
            "{said}"
        );
        assert!(yeses_for(&home, &j1(), &["github"]).is_empty());
        assert_eq!(not_waiting_on_a_yes(&home, vec![id.clone()]), vec![id]);
    }

    /// **With no row, a yes raises one**, the agent's own, to send it again
    /// (question 8: a job's turn has nobody to say "go on"); a no raises none.
    #[tokio::test]
    async fn with_no_row_a_yes_raises_one() {
        let home = vilago_core::test_support::scratch("held-no-row");
        let name = format!("yuki.j1.{}", line!());
        let asker = Asker {
            conv: conv(),
            turn: TurnId("turn-1".into()),
            task: None,
            operator: None,
        };
        register(&name, &j1(), asker);
        raise(&home, &held_line(&name, "{}"));
        answer(&home, true);
        let out = vilago_core::OwnerActions::open(&home)
            .unwrap()
            .unannounced()
            .unwrap();
        let said = out[0].result.clone().unwrap();
        assert!(said.contains("I'll send it again"), "{said}");
        assert_eq!(yeses_for(&home, &j1(), &["github"]).len(), 1);
        settle_now(&home);
        let rows = Tasks::open(&home).unwrap().sweep(Sweep::Tick).unwrap().rows;
        let mine: Vec<_> = rows
            .iter()
            .filter(|r| r.addressee == Party::Agent { instance: j1() })
            .collect();
        assert_eq!(mine.len(), 1, "{rows:?}");
        let r = mine[0];
        assert_eq!(
            r.title.as_deref(),
            Some("Send POST api.github.com/repos/yuki/v/issues again, allowed once")
        );
        assert_eq!(r.origin, conv());
        assert!(handed_back(&home, &r.id), "handed to it at once");
        settle_now(&home);
        let again = Tasks::open(&home).unwrap().sweep(Sweep::Tick).unwrap().rows;
        assert_eq!(again.len(), rows.len(), "once");
    }

    /// **A no, with no row, raises none.**
    #[test]
    fn with_no_row_a_no_raises_none() {
        let home = vilago_core::test_support::scratch("held-no-row-no");
        let name = format!("yuki.j1.{}", line!());
        let asker = Asker {
            conv: conv(),
            turn: TurnId("turn-1".into()),
            task: None,
            operator: None,
        };
        register(&name, &j1(), asker);
        raise(&home, &held_line(&name, "{}"));
        answer(&home, false);
        settle_now(&home);
        let rows = Tasks::open(&home).unwrap().sweep(Sweep::Tick).unwrap().rows;
        assert!(rows.is_empty(), "{rows:?}");
        assert!(read::<HeldRow>(&home, ROWS).is_empty(), "dealt with");
    }

    /// **A yes lasts a day**: one older isn't granted, and is dropped.
    #[test]
    fn a_yes_older_than_a_day_isnt_granted() {
        let home = vilago_core::test_support::scratch("held-old");
        let old = Yes {
            paste_policy: 0,
            human: "yuki".into(),
            agent: "j1".into(),
            at: vilago_core::now() - YES_FOR - 1,
            allowed: serde_json::from_value(serde_json::json!({
                "id": "actions:1", "connection": "github", "method": "POST",
                "host": "api.github.com", "port": 443, "path": "/x",
                "body_sha256": "ab".repeat(32),
            }))
            .unwrap(),
        };
        write(&home, YESES, &[old]).unwrap();
        assert!(yeses_for(&home, &j1(), &["github"]).is_empty());
    }

    /// **The sweep leaves a row waiting on a held request's answer alone**,
    /// and still reports one that isn't: both claimed long enough ago to be
    /// stranded.
    #[tokio::test]
    async fn the_sweep_doesnt_report_a_row_waiting_on_a_yes() {
        let (home, waiting) = home_with_a_row("sweep");
        let tasks = Tasks::open(&home).unwrap();
        let left = tasks
            .create(vilago_core::NewRow {
                conv: conv(),
                by: Some(Party::Human { human: yuki() }),
                verb: Verb::Do,
                pointer: vilago_core::Pointer::new("other notes").unwrap(),
                to: Party::Agent { instance: j1() },
                ..Default::default()
            })
            .unwrap()
            .id;
        tasks
            .append(
                &left,
                &conv(),
                Some(Party::Agent { instance: j1() }),
                TaskAct::Claimed,
            )
            .unwrap();
        let name = format!("yuki.j1.{}", line!());
        let asker = Asker {
            conv: conv(),
            turn: TurnId("turn-1".into()),
            task: Some(waiting.clone()),
            operator: None,
        };
        register(&name, &j1(), asker);
        raise(&home, &held_line(&name, "{}"));
        let path = home.join("tasks.jsonl");
        let earlier: Vec<String> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| {
                let mut t: serde_json::Value = serde_json::from_str(l).unwrap();
                let at = t["at"].as_u64().expect("a time");
                t["at"] = (at - vilago_core::STRANDED_AFTER_SECS - 60).into();
                t.to_string()
            })
            .collect();
        std::fs::write(&path, earlier.join("\n") + "\n").unwrap();
        crate::work::sweep_stranded_rows(vilago_home::here::Here::new(
            &home,
            &crate::accounts::AccountMap::new(),
            &crate::state::State::default(),
        ))
        .await
        .unwrap();
        let reported: Vec<String> = vilago_core::Timeline::open(&home, &conv())
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                vilago_core::EventKind::Decision { what, .. } => Some(what),
                _ => None,
            })
            .collect();
        assert!(
            reported.contains(&format!("{} is claimed and nobody is working it", left.0)),
            "{reported:?}"
        );
        assert!(
            !reported
                .iter()
                .any(|w| w.starts_with(&format!("{} ", waiting.0))),
            "{reported:?}"
        );
    }

    fn proposal_of(home: &Path) -> vilago_core::actions::Proposal {
        waiting(home).remove(0).proposal
    }

    fn the_change(p: &vilago_core::actions::Proposal) -> ConnectionChange {
        match &p.what {
            Action::ConnectionChange(c) => c.clone(),
            other => panic!("{other:?}"),
        }
    }

    /// **Without the switch, once** (part C): an offer not taken is a yes
    /// once, spent as before.
    #[test]
    fn without_the_switch_a_yes_is_once() {
        let (home, id) = home_with_a_row("no-switch");
        let name = format!("yuki.j1.{}", line!());
        let asker = Asker {
            conv: conv(),
            turn: TurnId(format!("turn-{}", line!())),
            task: Some(id),
            operator: None,
        };
        register(&name, &j1(), asker);
        raise(&home, &held_line(&name, "{}"));
        answer(&home, true);
        let y = yeses_for(&home, &j1(), &["github"]);
        assert_eq!(y.len(), 1, "a yes once");
    }

    /// **The tool observer marks a turn that read untrusted content**
    /// (part C): an answered `read_mail` does; a refused one, or `run`,
    /// doesn't.
    #[test]
    fn the_tool_observer_marks_a_turn_that_read_mail() {
        let home = vilago_core::test_support::scratch("held-observer");
        crate::setup::write_openrouter_for_test(&home);
        let mut st = crate::state::State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki(), "j1", 1, "j1@x");
        crate::state::save_state(&home, &st).unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        let observe_for = |turn: &TurnId| {
            let activity = std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(Instant::now(), 1),
            ));
            crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
                routed: false,
                follows: &[],
                home: &home,
                cfg: Some(&cfg),
                key: &j1(),
                conv: &conv(),
                conv_name: "room",
                turn,
                requester: &vilago_tools::Requester::Owner,
                unattended: false,
                audience: &None,
                asked_by: None,
                humans: &st.registry,
                member_of: &std::collections::BTreeSet::new(),
                seat_rows: None,
                check_openpgp: None,
                envoys_kept_out: &Default::default(),
                others: &[],
                here: None,
                task: None,
                seated: false,
                soul: &vilago_core::soul::Soul::Default,
                activity,
            })
            .1
        };
        let (read, refused, ran) = (
            TurnId(format!("turn-read-{}", line!())),
            TurnId(format!("turn-refused-{}", line!())),
            TurnId(format!("turn-run-{}", line!())),
        );
        observe_for(&read)(
            "read_mail",
            &serde_json::Value::Null,
            &vilago_tools::Outcome::Ok("a mail".into()),
        );
        observe_for(&refused)(
            "read_mail",
            &serde_json::Value::Null,
            &vilago_tools::Outcome::Refused {
                reason: "no".into(),
            },
        );
        observe_for(&ran)(
            "run",
            &serde_json::Value::Null,
            &vilago_tools::Outcome::Ok("ok".into()),
        );
        assert!(has_read_untrusted(&read));
        assert!(!has_read_untrusted(&refused));
        assert!(!has_read_untrusted(&ran));
    }

    /// **A key to paste** (#1981; the design's harness tests). The card
    /// names it by the store at a listed place, and as the agent's word
    /// elsewhere with the read-back line, and carries its own handoff; the
    /// same request sent again is the same card. A yes needs the key sealed
    /// to that card's handoff, and a value under 8 characters is dropped.
    /// The key is opened at the agent's next grant, never before, only with
    /// that card's handoff key, which is gone after; another yes can't use
    /// it; spent, or after a restart, nothing of it is left; and it's never
    /// in the yeses file, the sealed file, the actions store or a card.
    #[test]
    fn a_pasted_key_is_sealed_to_its_card_and_opened_once_at_the_next_grant() {
        const KEY: &str = "sk-PASTED-0123456789";
        let (home, id) = home_with_a_row("paste");
        let name = format!("yuki.j1.{}", line!());
        register(
            &name,
            &j1(),
            Asker {
                conv: conv(),
                turn: TurnId(format!("turn-paste-{}", line!())),
                task: Some(id),
                operator: None,
            },
        );
        let line = |path: &str, listed: bool| {
            let mut l = held_line(&name, "{\"value\":\"vilago-paste:SENTRY\"}");
            l.path = Some(path.into());
            l.held.as_mut().unwrap().paste = Some(vilago_proxy::PasteOffer {
                name: "SENTRY".into(),
                places: vec!["value".into()],
                listed,
                names: if listed {
                    vec!["SENTRY_DSN".into()]
                } else {
                    vec![]
                },
                target: listed.then(|| "app x".into()),
                money: false,
            });
            l
        };
        let card = |path: &str| {
            waiting(&home)
                .into_iter()
                .map(|w| the_change(&w.proposal))
                .find(|c| c.path == path)
                .expect("a card")
        };
        raise(&home, &line("/v10/projects/p/env", false));
        raise(&home, &line("/v10/projects/p/env", false));
        assert_eq!(waiting(&home).len(), 1, "one card for one request");
        let c = card("/v10/projects/p/env");
        let h = c
            .paste
            .as_ref()
            .and_then(|p| p.handoff.clone())
            .expect("a handoff");
        let a = Action::ConnectionChange(c.clone());
        assert!(
            a.summary().contains("which it calls SENTRY"),
            "{}",
            a.summary()
        );
        let d = a.details().unwrap();
        assert!(
            d.contains("can't tell whether") && d.contains("read it back"),
            "{d}"
        );
        assert!(!d.contains("never see") && d.contains("once"), "{d}");
        assert_eq!(a.do_line(), "Store it");
        raise(&home, &line("/apps/x/secrets/SENTRY_DSN", true));
        let listed = Action::ConnectionChange(card("/apps/x/secrets/SENTRY_DSN"));
        assert!(
            listed.summary().contains("as SENTRY_DSN"),
            "{}",
            listed.summary()
        );
        assert!(!listed.details().unwrap().contains("never see"));
        assert!(listed.details().unwrap().contains("secret store (app x)"));
        // **No yes without the key**, nor with one sealed to another card.
        assert!(allow(&home, 41, &c).is_err());
        let other = Action::ConnectionChange(card("/apps/x/secrets/SENTRY_DSN"));
        let Action::ConnectionChange(other) = other else {
            unreachable!()
        };
        let sealed = |value: &str, to: &vilago_core::actions::PasteHandoff| {
            crate::handoff::submit_for_test(
                &to.handoff_pk,
                &to.handoff,
                serde_json::json!({"secret_type": "paste", "secret": value})
                    .to_string()
                    .as_bytes(),
            )
        };
        let other_h = other.paste.as_ref().unwrap().handoff.clone().unwrap();
        assert!(keep_sealed(&home, &c, sealed(KEY, &other_h)).is_err());
        let mut stale = c.clone();
        stale.paste.as_mut().unwrap().policy = 0;
        assert!(keep_sealed(&home, &stale, sealed(KEY, &h)).is_err());
        keep_sealed(&home, &c, sealed(KEY, &h)).unwrap();
        assert!(allow(&home, 41, &stale).is_err());
        let reply = allow(&home, 41, &c).unwrap();
        assert!(
            !reply.contains("never see") && reply.contains("once"),
            "{reply}"
        );
        let y = yeses_for(&home, &j1(), &["github"]);
        assert_eq!(y.len(), 1);
        assert_eq!(y[0].paste.as_deref(), Some("SENTRY"));
        let mut old = read::<Yes>(&home, YESES).remove(0);
        old.paste_policy = 0;
        assert!(
            !lasts(&old, vilago_core::now()),
            "never open a stale approval"
        );
        // **Sealed until the grant**: its handoff key is still there.
        let key_file = home.join("handoffs/keys").join(&h.handoff);
        assert!(key_file.exists());
        let nowhere = |why: &str| {
            for f in ["held-yeses.json", "held-pastes.json", "held-rows.json"] {
                let b = std::fs::read(home.join(f)).unwrap_or_default();
                assert!(!String::from_utf8_lossy(&b).contains(KEY), "{why}: {f}");
            }
            let w = format!("{:?}", waiting(&home));
            assert!(!w.contains(KEY), "{why}: a card");
            for e in std::fs::read_dir(&home).unwrap().flatten() {
                if e.path().is_file() {
                    let b = std::fs::read(e.path()).unwrap_or_default();
                    assert!(
                        !String::from_utf8_lossy(&b).contains(KEY),
                        "{why}: {}",
                        e.path().display()
                    );
                }
            }
        };
        nowhere("kept sealed");
        // **Opened at the grant**, with its card's handoff key, gone after.
        let got = pasted_for(&home, &j1(), &y);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].value.expose(), KEY);
        assert!(!format!("{got:?}").contains(KEY));
        assert!(!key_file.exists(), "its handoff key is gone");
        assert_eq!(
            pasted_for(&home, &j1(), &y).len(),
            1,
            "for every grant of its yes"
        );
        nowhere("opened");
        // **Another yes can't use it.**
        let mut another = y[0].clone();
        another.id = "actions:99".into();
        assert!(pasted_for(&home, &j1(), &[another]).is_empty());
        // **Spent: nothing of it is left.**
        used(&home, &name, &y[0].id);
        assert!(pasted_for(&home, &j1(), &y).is_empty());
        assert!(pasted_keys(&home).get(&y[0].id).is_none());
        // **Under 8 characters, dropped** at the grant: the send asks again.
        let l = listed_change(&home, "/apps/x/secrets/SENTRY_DSN");
        let lh = l.paste.as_ref().unwrap().handoff.clone().unwrap();
        keep_sealed(&home, &l, sealed("short", &lh)).unwrap();
        allow(&home, 42, &l).unwrap();
        let y2: Vec<Allowed> = yeses_for(&home, &j1(), &["github"]);
        assert!(pasted_for(&home, &j1(), &y2).is_empty());
        // **A restart loses an opened key**: nothing sealed is left to open.
        let r = line("/v11/projects/q/env", false);
        raise(&home, &r);
        let c3 = card("/v11/projects/q/env");
        let h3 = c3.paste.as_ref().unwrap().handoff.clone().unwrap();
        keep_sealed(&home, &c3, sealed(KEY, &h3)).unwrap();
        allow(&home, 43, &c3).unwrap();
        let y3: Vec<Allowed> = yeses_for(&home, &j1(), &["github"])
            .into_iter()
            .filter(|y| y.id == "actions:43")
            .collect();
        assert_eq!(pasted_for(&home, &j1(), &y3).len(), 1);
        pasted_keys(&home).clear();
        assert!(pasted_for(&home, &j1(), &y3).is_empty(), "after a restart");
        nowhere("after a restart");
        // **A yes that runs out unused takes its opened key** (j2's nit on
        // #2154), at the next grant made.
        let r = line("/v12/projects/r/env", false);
        raise(&home, &r);
        let c4 = card("/v12/projects/r/env");
        let h4 = c4.paste.as_ref().unwrap().handoff.clone().unwrap();
        keep_sealed(&home, &c4, sealed(KEY, &h4)).unwrap();
        allow(&home, 44, &c4).unwrap();
        let y4: Vec<Allowed> = yeses_for(&home, &j1(), &["github"])
            .into_iter()
            .filter(|y| y.id == "actions:44")
            .collect();
        assert_eq!(pasted_for(&home, &j1(), &y4).len(), 1);
        let mut kept: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(home.join(YESES)).unwrap()).unwrap();
        for y in &mut kept {
            if y["allowed"]["id"] == "actions:44" {
                y["at"] = 0.into();
            }
        }
        std::fs::write(home.join(YESES), serde_json::to_vec(&kept).unwrap()).unwrap();
        assert!(pasted_for(&home, &j1(), &[]).is_empty());
        assert!(
            pasted_keys(&home).get("actions:44").is_none(),
            "gone with its yes"
        );
    }

    /// **No card, and no handoff key left behind, past the cap or for a
    /// store and a paste in one request** (j2's MUST 1 and SHOULD 3 on
    /// #2154): a handoff is made only for a card that's put; a change with
    /// both is asked of nobody, and a yes for one is never written.
    #[test]
    fn a_paste_past_the_cap_or_beside_a_store_leaves_no_card_and_no_key() {
        let (home, id) = home_with_a_row("paste-cap");
        let name = format!("yuki.j1.{}", line!());
        register(
            &name,
            &j1(),
            Asker {
                conv: conv(),
                turn: TurnId(format!("turn-paste-cap-{}", line!())),
                task: Some(id),
                operator: None,
            },
        );
        let keys = || {
            std::fs::read_dir(home.join("handoffs/keys"))
                .map(|d| d.count())
                .unwrap_or(0)
        };
        let paste = |path: &str| {
            let mut l = held_line(&name, "{\"value\":\"vilago-paste:K\"}");
            l.path = Some(path.into());
            l.held.as_mut().unwrap().paste = Some(vilago_proxy::PasteOffer {
                name: "K".into(),
                places: vec!["value".into()],
                listed: false,
                names: vec![],
                target: None,
                money: false,
            });
            l
        };
        // **Beside a store**: nobody is asked, and no key is made.
        let mut both = paste("/v1/both");
        both.held.as_mut().unwrap().store = Some(vilago_proxy::StoreOffer {
            source: "openai-key".into(),
            names: vec!["A".into()],
            target: None,
        });
        raise(&home, &both);
        assert!(waiting(&home).is_empty());
        assert_eq!(keys(), 0);
        // **Past the cap**: the same.
        for i in 0..vilago_tools::MAX_WAITING {
            let mut l = held_line(&name, "{}");
            l.path = Some(format!("/repos/yuki/v/issues/{i}"));
            raise(&home, &l);
        }
        assert_eq!(waiting(&home).len(), vilago_tools::MAX_WAITING);
        raise(&home, &paste("/v1/env"));
        assert_eq!(
            waiting(&home).len(),
            vilago_tools::MAX_WAITING,
            "no card past the cap"
        );
        assert_eq!(keys(), 0, "no handoff key past the cap");
        // **A yes for both is never written.**
        let mut c = the_change(&waiting(&home)[0].proposal);
        c.paste = Some(vilago_core::actions::PasteOf {
            policy: vilago_proxy::PASTE_POLICY,
            name: "K".into(),
            places: vec!["value".into()],
            listed: false,
            names: vec![],
            target: None,
            money: true,
            handoff: None,
        });
        // **A paste that moves money too says so** (j2's nit on #2154).
        let d = Action::ConnectionChange(c.clone()).details().unwrap();
        assert!(d.contains("moves money"), "{d}");
        c.store = Some(vilago_core::actions::StoreOf {
            source: "openai-key".into(),
            source_name: "OpenAI".into(),
            names: vec![],
            target: None,
        });
        assert!(allow(&home, 77, &c).is_err());
        assert!(yeses_for(&home, &j1(), &["github"]).is_empty());
    }

    fn listed_change(home: &Path, path: &str) -> ConnectionChange {
        waiting(home)
            .into_iter()
            .map(|w| the_change(&w.proposal))
            .find(|c| c.path == path)
            .expect("a card")
    }

    /// **A held store becomes a card that says what is stored where**
    /// (#1947 PR 2): "store your <service> key in <service> as <name>", with
    /// one yes and no switch, whatever the turn read and whatever the rule.
    /// Its yes is for that key, once. It is asked of nobody where the key is
    /// not one of its person's that may be stored (Stripe's).
    #[test]
    fn a_held_store_is_one_card_with_one_yes_for_that_key() {
        use vilago_core::ponto::{self, catalog, Origin, Terms};
        use vilago_core::Secret;
        let (home, id) = home_with_a_row("store-card");
        let cfg = crate::keycard::capabilities_config_dir(&home, &yuki());
        let link = |entry: &str, id: &str, key: &str| {
            let mut d = catalog::find(entry).unwrap().description;
            d.id = ponto::Id::parse(id).unwrap();
            d.origin = Origin::ByHand;
            d.terms = Terms::NotChecked;
            d.placeholder.env = vec![];
            ponto::link(&cfg, &d, &Secret::from(key), 1).unwrap();
        };
        link("github", "openai-key", "ghp_REAL0123456789");
        link("stripe", "stripe-key", "rk_live_0123456789");
        let name = format!("yuki.j1.{}", line!());
        let turn = TurnId(format!("turn-store-{}", line!()));
        register(
            &name,
            &j1(),
            Asker {
                conv: conv(),
                turn: turn.clone(),
                task: Some(id),
                operator: None,
            },
        );
        // After an untrusted read, on a row: still one yes and no switch.
        read_untrusted_in(&home, &turn);
        let store_line = |source: &str| {
            let mut l = held_line(&name, "{\"value\":\"vilago-secret:openai-key\"}");
            l.connections = vec!["cloudflare".into()];
            l.method = Some("PUT".into());
            l.path = Some("/client/v4/accounts/a/workers/scripts/w/secrets".into());
            let h = l.held.as_mut().unwrap();
            h.store = Some(vilago_proxy::StoreOffer {
                source: source.into(),
                names: vec!["OPENAI_API_KEY".into(), "OPENAI_API_KEY_PREVIEW".into()],
                target: Some("script w".into()),
            });
            l
        };
        // A key that may not be stored is asked of nobody.
        raise(&home, &store_line("stripe-key"));
        assert!(waiting(&home).is_empty(), "stripe's key is never stored");
        raise(&home, &store_line("openai-key"));
        let p = proposal_of(&home);
        let c = the_change(&p);
        let st = c.store.clone().expect("a store");
        assert_eq!(
            (st.source.as_str(), st.names.clone(), st.target.as_deref()),
            (
                "openai-key",
                vec![
                    "OPENAI_API_KEY".to_string(),
                    "OPENAI_API_KEY_PREVIEW".to_string()
                ],
                Some("script w")
            )
        );
        let a = Action::ConnectionChange(c);
        assert_eq!(
            a.summary(),
            format!(
                "store your {} key in cloudflare as OPENAI_API_KEY, OPENAI_API_KEY_PREVIEW",
                st.source_name
            )
        );
        let details = a.details().unwrap();
        // **What the yes allows, said** (j2's fix 4): where, every name, who
        // can read it, and that its rules don't follow the stored copy.
        for says in [
            "never see it",
            "(script w)",
            "OPENAI_API_KEY, OPENAI_API_KEY_PREVIEW",
            "code deployed there can read it",
            "connection's rules don't apply to the stored copy",
            "PUT api.github.com",
            "a run command",
        ] {
            assert!(details.contains(says), "{says}: {details}");
        }
        assert_eq!(a.do_line(), "Store it");
        // The yes is for that key, once, and said so.
        answer(&home, true);
        let said = vilago_core::OwnerActions::open(&home)
            .unwrap()
            .unannounced()
            .unwrap()[0]
            .result
            .clone()
            .unwrap();
        assert!(said.starts_with("Allowed once: your "), "{said}");
        assert!(said.contains("never see it"), "{said}");
        let y = yeses_for(&home, &j1(), &["cloudflare"]);
        assert_eq!(y.len(), 1);
        assert_eq!(y[0].store_from.as_deref(), Some("openai-key"));
    }

    /// A turn's grant with an OAuth connection (`zlinear`, Zed's), and a
    /// yes once.
    fn oauth_grant(turn: &str) -> vilago_proxy::Grant {
        let yes = |id: &str| Allowed {
            id: id.into(),
            connection: "zlinear".into(),
            method: "POST".into(),
            host: "api.linear.app".into(),
            port: 443,
            path: "/graphql".into(),
            query: None,
            content_type: None,
            body_sha256: "ab".repeat(32),
            keyless: false,
            operation: None,
            store_from: None,
            paste: None,
        };
        vilago_proxy::Grant {
            turn: turn.into(),
            secret: vilago_proxy::Secret::new("turn-secret-0123456789"),
            entries: vec![vilago_proxy::Entry {
                connection: "zlinear".into(),
                placeholder: "vilago-secret:zlinear".into(),
                secret: vilago_proxy::Secret::new("at-first-0123456789"),
                hosts: vec!["api.linear.app".into()],
                placements: vec![vilago_proxy::Placement::Header("authorization".into())],
                private_host: None,
                rule: vilago_proxy::Rule::Free,
                reads: vec![],
                reads_with_keys: vec![],
                changes: vec![],
                graphql: None,
                nobody_to_ask: false,
                token_endpoint: Some(vilago_proxy::TokenEndpoint {
                    host: "api.linear.app".into(),
                    path: "/oauth/token".into(),
                    refresh_placeholder: "vilago-refresh:zlinear".into(),
                    revoke: None,
                    expires_at: None,
                }),
                jwt: false,
                others_writing: vec![],
                sigv4: None,
                money: Vec::new(),
                all_money: true,
                stores: Vec::new(),
                storable: false,
                swap_only: None,
                refuses: None,
            }],
            allowed: vec![yes("actions:2")],
            pasted: Vec::new(),
            call: None,
        }
    }

    fn zeds(turn: &TurnId) -> Asker {
        Asker {
            conv: conv(),
            turn: turn.clone(),
            task: None,
            operator: None,
        }
    }

    /// **A live grant's regrants reach the proxy in the order they're made**
    /// (deploy's N1 on #1409), each with what came before it. `first` makes
    /// a change and sends it, paused at the pipe; meanwhile the turn reads
    /// untrusted content. The read waits for `first`'s send,
    /// so the last grant the proxy gets has no yes for more than once.
    ///
    /// Each is its own person's, so another's refresh never touches it, and
    /// they run one after the other: one paused holding the grants would
    /// hold up the other's read.
    fn sent_in_order(
        person: &str,
        first: impl FnOnce(std::path::PathBuf, String) + Send + 'static,
    ) {
        let tag = person;
        let home = vilago_core::test_support::scratch(&format!("held-order-{tag}"));
        let mut proxy = crate::proxy::Fake::on(&home);
        let turn = TurnId(format!("turn-order-{tag}"));
        let n = format!("{person}.a1.order");
        register(&n, &InstanceKey::new(person, "a1"), zeds(&turn));
        let (paused, paused_rx) = std::sync::mpsc::channel();
        let (go_on_tx, go_on) = std::sync::mpsc::channel();
        let (h, name) = (home.clone(), n.clone());
        let one = std::thread::spawn(move || {
            crate::proxy::pause_at_the_pipe(&h, crate::proxy::Pause { paused, go_on });
            first(h, name);
        });
        paused_rx
            .recv_timeout(Duration::from_secs(20))
            .expect("paused at the pipe");
        let (h, t) = (home.clone(), turn.clone());
        let reader = std::thread::spawn(move || read_untrusted_in(&h, &t));
        // As long as the read could take, unless it's done already: sent
        // in order, it can't be until `first` goes on.
        let until = Instant::now() + Duration::from_millis(500);
        while !reader.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        go_on_tx.send(()).unwrap();
        one.join().unwrap();
        reader.join().unwrap();
        let (sent, _) = proxy.sent();
        let last = sent.iter().rev().find(|g| g.turn == n).expect("sent");
        let ids: Vec<&str> = last.allowed.iter().map(|y| y.id.as_str()).collect();
        assert_eq!(ids, ["actions:2"], "{tag}: a yes for more is back");
        ended(&n);
    }

    /// **A live grant's sends reach the proxy in the order they're made.**
    /// A refresh that began first is sent first: its copy, taken before the
    /// read, never lands after the read's. And a turn's first grant is kept
    /// and sent in one step, so a read just after it's kept is sent after it.
    #[test]
    fn a_live_grants_sends_reach_the_proxy_in_order() {
        sent_in_order("rho", |home, n| {
            assert!(granted_as(&n, oauth_grant(&n), |_| true));
            let token = vilago_core::Secret::from("at-new-0123456789");
            refreshed(
                &home,
                &vilago_core::HumanId("rho".into()),
                "zlinear",
                &token,
                Some(9),
            );
        });
        sent_in_order("phi", |home, n| {
            assert!(granted_as(&n, oauth_grant(&n), |g| {
                crate::proxy::regrant(&home, g);
                true
            }));
        });
    }

    /// **A read of others' writing through the way out marks its turn**
    /// (Yuki, 2026-11-01): the proxy's line names the grant, and the harness
    /// finds its turn. A grant it doesn't know marks nothing. Its yeses
    /// stay, each for one request (#2039).
    #[test]
    fn a_read_of_others_writing_marks_the_turn() {
        let home = vilago_core::test_support::scratch("held-others-writing");
        let mut proxy = crate::proxy::Fake::on(&home);
        let turn = TurnId(format!("turn-others-{}", line!()));
        let n = format!("kim.k1.others{}", line!());
        register(&n, &InstanceKey::new("kim", "k1"), zeds(&turn));
        assert!(granted_as(&n, oauth_grant(&n), |_| true));
        assert!(!has_read_untrusted(&turn));
        read_others_on(&home, "nobody.x.unknown");
        assert!(!has_read_untrusted(&turn), "another grant's line");
        read_others_on(&home, &n);
        assert!(has_read_untrusted(&turn));
        let _ = proxy.sent();
        ended(&n);
    }
}
