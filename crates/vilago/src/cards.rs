//! **What the three webxdc cards share** (#681). The tasks board
//! (`board.rs`), the key card (`keycard.rs`) and the Agent Config card
//! (`agentcard.rs`) each keep their own lifecycle -- one per conversation, one
//! per request, one per person -- and call these for what they do the same
//! way. `docs/designs/2026-10-02-one-card-implementation.md` has the plan.

mod delta;
#[cfg(test)]
pub(crate) use delta::tests::test_views;

use crate::accounts::AccountMap;
use crate::dc::Context;
use crate::dc::MsgId;
use crate::rooms::reach_conv;
use crate::state::State;
use anyhow::Result;
use std::path::Path;
use vilago_core::json;
use vilago_core::ConvId;
use vilago_core::InstanceKey;
use vilago_home::here::Here;

/// **Whether message `msg` on `account` is one of the harness's cards**: a
/// board card, live or replaced, a key card or an Agent Config card, any
/// that was ever sent.
///
/// What a card sends is never what a turn reads: a key card carries a sealed
/// key, an Agent Config card a person's choices, and the board's moves are
/// already recorded as `Task` events. `record_app_updates` asks this, so all
/// three are kept out of the records by the same test. The Agent Config card
/// was kept out only because `serve.rs` hands its updates to its own handler
/// first.
pub(crate) fn is_ours(home: &Path, account: u32, msg: u32) -> Result<bool> {
    Ok(crate::board::cards(home).load().is_ours(account, msg)
        || vilago_core::keycards::KeyCards::open(home)?
            .card(account, msg)?
            .is_some()
        || vilago_core::agentcards::AgentCards::open(home)?
            .card(account, msg)?
            .is_some())
}

/// **A card that could not be sent is said where it was asked**, through the
/// agent that was asked: its turn, or the harness's own reply, told the person
/// a card was coming. Logged when it cannot be said -- no such agent, or the
/// chat not reachable from its account.
pub(crate) async fn say_refused(
    accounts: &AccountMap,
    st: &State,
    asked: &InstanceKey,
    conv: &ConvId,
    text: String,
) {
    let Some(ctx) = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == *asked)
        .and_then(|i| accounts.get(&i.account))
    else {
        eprintln!("vilago: {asked} is not an agent here, so a refused card was not said");
        return;
    };
    let said = match reach_conv(ctx, &st.registry, conv).await {
        Ok(Some(chat_id)) => crate::dc::send_text(ctx, chat_id, text).await.map(|_| ()),
        Ok(None) => Err(anyhow::anyhow!("{} is not reachable from {asked}", conv.0)),
        Err(e) => Err(e),
    };
    if let Err(e) = said {
        eprintln!("vilago: {asked} could not say its card was refused: {e:#}");
    }
}

/// **A card's updates since its cursor**: the raw array dc-core gave, its
/// items, and the highest serial among them. dc-core never prunes an app's
/// update log, and the harness's own posts come back through it, so every
/// reader keeps a cursor and moves it past everything it read, answered or
/// not.
pub(crate) struct Updates {
    pub(crate) raw: String,
    pub(crate) items: Vec<serde_json::Value>,
    from: u32,
    high: u32,
    cursor: json::Store<u32>,
}

impl Updates {
    /// Whether anything arrived past the cursor.
    pub(crate) fn any(&self) -> bool {
        self.high > self.from
    }

    /// The highest serial read, which [`Updates::advance`] moves the cursor
    /// to.
    pub(crate) fn high(&self) -> u32 {
        self.high
    }

    /// **The cursor moved past everything read**, never back.
    pub(crate) fn advance(&self) -> Result<()> {
        self.cursor.update(|c| *c = (*c).max(self.high))
    }
}

/// **The updates on `msg` past the cursor kept at `cursor`** (#681): what
/// the key card, the Agent Config card and `record_app_updates` each read
/// the same way. The cursor is moved only by [`Updates::advance`], once the
/// caller has done what it does with them.
pub(crate) async fn read_updates(ctx: &Context, cursor: &Path, msg: MsgId) -> Result<Updates> {
    let cursor = json::Store::<u32>::new(cursor.to_path_buf());
    let from = cursor.load();
    let raw = crate::dc::webxdc_updates(ctx, msg, from).await?;
    let high = from.max(vilago_board::high_serial(&raw));
    let items = serde_json::from_str(&raw).unwrap_or_default();
    Ok(Updates {
        raw,
        items,
        from,
        high,
        cursor,
    })
}

/// **A card's file removed** (#681): a cursor or the facts last posted, for
/// a card that no longer needs it. Logged only when it is there and cannot
/// be removed; already gone is done.
pub(crate) fn remove_file(p: &Path) {
    if let Err(e) = std::fs::remove_file(p) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!("vilago: could not remove {}: {e:#}", p.display());
        }
    }
}

/// A line a post puts in the chat: dc-core shows `info` as an info message,
/// and tapping it opens the card at `href`.
pub(crate) struct Line<'a> {
    pub(crate) info: &'a str,
    pub(crate) href: &'a str,
}

/// **One update at a time, from its counter to dc-core** (#1065): what
/// dc-core numbers first carries the lower counter, so a card never takes a
/// later update and then drops an earlier one as older. Held across the
/// send, so a tokio lock (deploy, reviewing the plan).
///
/// **And across whether a snapshot waits** (#2221 part F2's review): what
/// [`held_back`] decides and what is sent happen in one order, so a snapshot
/// held back never goes out after a newer one sent at once.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// **`payload` posted to the card `msg`**, as `{payload}`, with `line` in
/// the chat when one is given (#681), and **signed** ([`signed`], #1065).
///
/// **A snapshot at most once a minute** ([`held_back`], #2221 part F2): a
/// board's `facts` or a card's `agentconfig.facts` that comes sooner waits,
/// the newest replacing any older one waiting, and goes out when the minute
/// is up. A line asked for meanwhile goes out at once, carrying a move. An
/// answer to something the person just asked for is [`post_now`]'s.
pub(crate) async fn post(
    home: &Path,
    ctx: &Context,
    msg: MsgId,
    payload: serde_json::Value,
    line: Option<Line<'_>>,
) -> Result<()> {
    post_from(home, ctx, msg, payload, line, Cause::Refresh).await
}

/// **[`post`], at once even for a snapshot** (#2221 part F2's review, MUST
/// 1): for an answer to the person's own open, ask or tap, which they are
/// looking at the card for. It is the minute's snapshot, and drops any older
/// one waiting. These come at the person's pace, so the card's size is
/// still bounded by its renewal ([`crate::board::RENEW_AT`]).
pub(crate) async fn post_now(
    home: &Path,
    ctx: &Context,
    msg: MsgId,
    payload: serde_json::Value,
    line: Option<Line<'_>>,
) -> Result<()> {
    post_from(home, ctx, msg, payload, line, Cause::Answer).await
}

/// Compare, schedule and send in the same order (#2272). All callers
/// pass the authorized view for this card. A move keeps its own signed
/// line even if there is no need to send its snapshot.
pub(crate) async fn post_from(
    home: &Path,
    ctx: &Context,
    msg: MsgId,
    payload: serde_json::Value,
    line: Option<Line<'_>>,
    cause: Cause,
) -> Result<()> {
    let _one = ONE_AT_A_TIME.lock().await;
    let cards = crate::board::cards(home).load();
    let account = ctx.get_id();
    let id = cards.id_of(account, msg.to_u32()).unwrap_or_default();
    let Some(kind) = snapshot_of(&payload) else {
        return signed_send(home, ctx, msg, &id, payload, line, None).await;
    };
    if payload["replaced"] == true {
        forget_card(home, account, msg.to_u32());
        return signed_send(home, ctx, msg, &id, payload, line, None).await;
    }
    if cards
        .replaced
        .iter()
        .any(|c| c.account == account && c.msg == msg.to_u32())
    {
        return Ok(());
    }
    let key = (account, msg.to_u32(), kind);
    let cause = match (cause, line.is_some()) {
        (Cause::Refresh, true) if kind == SNAPSHOTS[0] => Cause::Move,
        (Cause::Refresh, true) => Cause::Answer,
        _ => cause,
    };
    if held_back(home, ctx, msg, key, &id, &payload, cause) {
        if let Some(l) = line {
            signed_send(
                home,
                ctx,
                msg,
                &id,
                serde_json::json!({ "type": "move", "v": 1 }),
                Some(l),
                None,
            )
            .await?;
        }
        return Ok(());
    }
    signed_send(
        home,
        ctx,
        msg,
        &id,
        payload,
        line,
        Some((key, cause, &cards)),
    )
    .await
}

type Key = (u32, u32, &'static str);

fn sent_path(home: &Path, (account, msg, kind): Key) -> std::path::PathBuf {
    if kind == SNAPSHOTS[0] {
        crate::board::facts_path(home, account, msg)
    } else {
        crate::agentcard::facts_path(home, account, msg)
    }
}

/// Old "posted" files include views that never went out. Trust only
/// a successful signed send for this exact copy and stream. A missing
/// receipt (including on upgrade or interrupted send) costs one full view.
fn last_view(home: &Path, key: Key, id: &str) -> Option<(serde_json::Value, serde_json::Value)> {
    let store = json::Store::<String>::new(sent_path(home, key));
    let mut last = serde_json::from_str::<serde_json::Value>(&store.load()).ok()?;
    let receipt = last.as_object_mut()?.remove("_sent")?;
    if receipt["card"] != id || !receipt["n"].is_u64() {
        return None;
    }
    Some((last, receipt))
}

/// The last signed board that reached handoff for this exact copy.
pub(crate) fn board_revision(home: &Path, card: &crate::board::CardRef) -> Option<u64> {
    last_view(home, (card.account, card.msg, SNAPSHOTS[0]), &card.id)?.1["n"].as_u64()
}

fn same_view(home: &Path, key: Key, id: &str, payload: &serde_json::Value) -> bool {
    let Some((last, _)) = last_view(home, key, id) else {
        return false;
    };
    let compared = if key.2 == SNAPSHOTS[0] {
        crate::board::compared
    } else {
        crate::agentcard::compared
    };
    last == *payload || compared(&last) == compared(payload)
}

/// The one send to dc-core, with ONE_AT_A_TIME held, including trailing
/// sends. Invalidate before handing off, then atomically record view, card
/// and revision together. A crash, error or unsigned send leaves no receipt.
async fn signed_send(
    home: &Path,
    ctx: &Context,
    msg: MsgId,
    id: &str,
    payload: serde_json::Value,
    line: Option<Line<'_>>,
    snapshot: Option<(Key, Cause, &crate::board::Cards)>,
) -> Result<()> {
    let n = next_n(home);
    let delta = snapshot
        .and_then(|(key, cause, cards)| delta::candidate(home, cards, key, cause, id, n, &payload));
    // Keep the whole view for the next comparison. Never send an unsigned
    // delta, even when the identity key disappears during a chain.
    let (outgoing, original, depth) = if let Some((patch, depth)) = delta {
        let patch = signed(home, id, n, patch);
        if patch.get(vilago_board::SIG).is_some() {
            (patch, Some(payload), depth)
        } else {
            (payload, None, 0)
        }
    } else {
        (signed(home, id, n, payload), None, 0)
    };
    let mut update = serde_json::json!({});
    update["payload"] = outgoing;
    let with_line = line.is_some();
    if let Some(l) = line {
        update["info"] = l.info.into();
        update["href"] = l.href.into();
    }
    let wire = update.to_string();
    if let Some((key, _, _)) = snapshot {
        match std::fs::remove_file(sent_path(home, key)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => (),
        }
    }
    crate::dc::send_webxdc_update(ctx, msg, &wire).await?;
    if let Some((key, cause, _)) = snapshot {
        count(
            home,
            key.2,
            cause,
            Event::Sent {
                bytes: wire.len(),
                with_line,
                delta: depth > 0,
            },
        );
        if let Some(n) = update["payload"][vilago_board::SIG]["n"].as_u64() {
            let mut view = original.unwrap_or_else(|| update["payload"].take());
            if let Some(fields) = view.as_object_mut() {
                fields.remove(vilago_board::SIG);
            }
            // Disk only. Keep the view at the top level for existing readers.
            view["_sent"] = serde_json::json!({ "card": id, "n": n });
            if depth > 0 {
                view["_sent"]["deltas"] = depth.into();
            }
            json::Store::<String>::new(sent_path(home, key))
                .update(|last| *last = view.to_string())?;
        }
    }
    Ok(())
}

/// **How often a card is sent a whole snapshot** (#2221 part F2): a board's
/// `facts` is 120-130 KB, and the `agentconfig.facts` a seat card or an
/// Agent Config card is sent about 110 KB. Every one stays in the card's
/// history, which Parla hands the page in one message capped at 24 MiB.
/// MEASURED on base, 19 Dec (#2221): a fresh card took 44 updates, 3.6 MB,
/// in its first 20 minutes, about 1.5 snapshots a minute.
///
/// Tests post one snapshot after another and see each go out, unless they
/// set their own ([`snapshot_every`]).
const SNAPSHOT_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// **Five times as long once a card is past its hard ceiling** (#2221 part
/// F1): its renewal waits only on a Setup, sign-in or Agent Config flow, and
/// it is sent a snapshot a fifth as often meanwhile.
const OVER_THE_CEILING: u32 = 5;

/// Stable numbers in the cumulative per-install snapshot log (#2272).
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(crate) enum Cause {
    Seat = 1,
    Refresh = 2,
    Answer = 3,
    Room = 4,
    Open = 5,
    Empty = 6,
    Restore = 7,
    Move = 8,
}

impl Cause {
    fn forced(self) -> bool {
        matches!(self, Self::Answer | Self::Empty | Self::Restore)
    }
}

#[derive(Default, Clone, Copy)]
struct Counts {
    deltas: u64,
    delta_bytes: u64,
    sent: u64,
    skipped: u64,
    held: u64,
    combined: u64,
    forced: u64,
    with_line: u64,
    bytes: u64,
    logged: Option<std::time::Instant>,
}

enum Event {
    Held {
        combined: bool,
    },
    Skipped,
    Sent {
        bytes: usize,
        with_line: bool,
        delta: bool,
    },
}

/// Only numbers, aggregated across all copies. Count each offer at
/// its source, including when it goes out later. Log the first skip
/// and sample quiet repeats once a minute per stream and cause.
fn count(home: &Path, kind: &'static str, cause: Cause, event: Event) {
    let mut totals = snapshots(home)
        .counts
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let c = totals.entry((kind, cause)).or_default();
    match event {
        Event::Held { combined } => {
            c.held += 1;
            c.combined += u64::from(combined);
        }
        Event::Skipped => c.skipped += 1,
        Event::Sent {
            bytes,
            with_line,
            delta,
        } => {
            if delta {
                c.deltas += 1;
                c.delta_bytes += bytes as u64;
            }
            c.sent += 1;
            c.forced += u64::from(cause.forced());
            c.with_line += u64::from(with_line);
            c.bytes += bytes as u64;
        }
    }
    if !matches!(event, Event::Sent { .. })
        && !(matches!(event, Event::Skipped) && c.skipped == 1)
        && c.logged.is_some_and(|t| t.elapsed() < SNAPSHOT_EVERY)
    {
        return;
    }
    c.logged = Some(std::time::Instant::now());
    println!(
        "vilago: snapshots stream={} cause={} sent={} skipped={} held={} combined={} forced={} with_line={} silent={} bytes={} deltas={} delta_bytes={}",
        u8::from(kind == SNAPSHOTS[1]),
        cause as u8,
        c.sent,
        c.skipped,
        c.held,
        c.combined,
        c.forced,
        c.with_line,
        c.sent - c.with_line,
        c.bytes,
        c.deltas,
        c.delta_bytes
    );
}

/// **The snapshots held back, per card and kind** (#2221 part F2).
#[derive(Default)]
struct Snapshots {
    #[cfg(test)]
    disable_board_deltas: std::sync::atomic::AtomicBool,
    counts: std::sync::Mutex<std::collections::HashMap<(&'static str, Cause), Counts>>,
    held: std::sync::Mutex<std::collections::HashMap<Key, Held>>,
    /// [`snapshot_every`].
    #[cfg(test)]
    every: std::sync::Mutex<Option<std::time::Duration>>,
    /// [`trailing_fails`].
    #[cfg(test)]
    trailing_fails: std::sync::atomic::AtomicBool,
}

/// One card's kind of snapshot: when one last went out, the newest waiting,
/// and whether a post is due for it.
#[derive(Default)]
struct Held {
    last: Option<std::time::Instant>,
    id: String,
    newest: Option<(serde_json::Value, Cause)>,
    timer: Option<tokio::task::AbortHandle>,
}

impl Held {
    fn cancel(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
        self.newest = None;
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The kinds of snapshot that wait their minute.
const SNAPSHOTS: [&str; 2] = ["facts", "agentconfig.facts"];

fn snapshots(home: &Path) -> &'static Snapshots {
    vilago_core::install::Install::of(home).get::<Snapshots>()
}

/// **A test's own minute** (#2221 part F2): none by default, so the tests
/// that post one snapshot after another see each go out, as before. Read
/// when a snapshot is posted, so set it before the card's first.
#[cfg(test)]
pub(crate) fn snapshot_every(
    home: &Path,
) -> &'static std::sync::Mutex<Option<std::time::Duration>> {
    &snapshots(home).every
}

/// **A restart, as far as held snapshots go**: what waits is forgotten, and
/// its marks are left.
#[cfg(test)]
pub(crate) fn forget_held(home: &Path) {
    snapshots(home)
        .held
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// **A held-back snapshot's send fails, for a test** (#2221 part F2's
/// review, SHOULD 2), as dc-core's can.
#[cfg(test)]
pub(crate) fn trailing_fails(home: &Path) -> &'static std::sync::atomic::AtomicBool {
    &snapshots(home).trailing_fails
}

/// The error [`trailing_fails`] stands for, when a test asked for one.
fn failed_for_a_test(_home: &Path) -> Option<anyhow::Error> {
    #[cfg(test)]
    if trailing_fails(_home).load(std::sync::atomic::Ordering::SeqCst) {
        return Some(anyhow::anyhow!("a test's failed send"));
    }
    None
}

/// The kind of snapshot `payload` is, if it is one.
fn snapshot_of(payload: &serde_json::Value) -> Option<&'static str> {
    if payload.get("type").and_then(|t| t.as_str()) == Some(SNAPSHOTS[0]) {
        Some(SNAPSHOTS[0])
    } else if payload.get("kind").and_then(|k| k.as_str()) == Some(SNAPSHOTS[1]) {
        Some(SNAPSHOTS[1])
    } else {
        None
    }
}

/// How long card `msg` on `account` waits between snapshots.
fn every_for(home: &Path, account: u32, msg: u32) -> std::time::Duration {
    #[cfg(test)]
    let base = match *snapshot_every(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
    {
        Some(e) => e,
        None => return std::time::Duration::ZERO,
    };
    #[cfg(not(test))]
    let base = SNAPSHOT_EVERY;
    if crate::board::over_the_ceiling(home, account, msg) {
        base * OVER_THE_CEILING
    } else {
        base
    }
}

/// **Where a snapshot held back is marked as waiting** (#2221 part F2):
/// from when it is held until it, or a newer one of its kind, goes out. A
/// restart forgets what waits, and a failed send sends nothing, and the mark
/// is what is left of it ([`left_waiting`]). In a folder of their own, and
/// dropped with their card ([`forget_card`]).
fn held_path(home: &Path, account: u32, msg: u32, kind: &str) -> std::path::PathBuf {
    home.join("card-held")
        .join(format!("{account}-{msg}-{kind}"))
}

/// A crash or failed trailing send can leave a mark without a timer.
/// The next refresh compares against the actual last send in either case.
#[cfg(test)]
pub(crate) fn left_waiting(home: &Path, account: u32, msg: u32, kind: &str) -> bool {
    let waiting = snapshots(home)
        .held
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|((a, m, k), h)| (*a, *m, *k) == (account, msg, kind) && h.timer.is_some());
    !waiting && held_path(home, account, msg, kind).exists()
}

/// Card `key`'s mark that a snapshot waits, set or cleared.
fn mark_held(home: &Path, key: (u32, u32, &str), waiting: bool) {
    let path = held_path(home, key.0, key.1, key.2);
    if !waiting {
        return remove_file(&path);
    }
    let made = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, b""));
    if let Err(e) = made {
        eprintln!(
            "vilago: could not mark {} as waiting: {e:#}",
            path.display()
        );
    }
}

/// **Card `msg` on `account`, replaced** (#2221 part F2's review, SHOULD 3):
/// what it has waiting is dropped, and its marks with it. The card that
/// replaces it is sent its own facts as it is made.
pub(crate) fn forget_card(home: &Path, account: u32, msg: u32) {
    snapshots(home)
        .held
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|k, _| (k.0, k.1) != (account, msg));
    for kind in SNAPSHOTS {
        mark_held(home, (account, msg, kind), false);
        remove_file(&sent_path(home, (account, msg, kind)));
    }
}

/// Skip a duplicate or keep the newest whole view until its minute.
/// Reverting to what actually went out cancels an older waiting change.
/// A forced reply always goes. An ordinary open catches up without delay.
fn held_back(
    home: &Path,
    ctx: &Context,
    msg: MsgId,
    key: Key,
    id: &str,
    payload: &serde_json::Value,
    cause: Cause,
) -> bool {
    let same = !cause.forced() && same_view(home, key, id, payload);
    let every = if same || cause.forced() || cause == Cause::Open {
        std::time::Duration::ZERO
    } else {
        every_for(home, key.0, key.1)
    };
    let now = std::time::Instant::now();
    let mut all = snapshots(home)
        .held
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = all.entry(key).or_default();
    if h.id != id {
        *h = Held::default();
        h.id = id.to_owned();
    }
    let due = h.last.map(|last| last + every).unwrap_or(now);
    if same || due <= now {
        h.cancel();
        mark_held(home, key, false);
        if same {
            count(home, key.2, cause, Event::Skipped);
        } else {
            h.last = Some(now);
        }
        return same;
    }
    let combined = h.newest.replace((payload.clone(), cause)).is_some();
    count(home, key.2, cause, Event::Held { combined });
    if h.timer.is_none() {
        mark_held(home, key, true);
        h.timer = Some(
            tokio::spawn(trailing(home.to_path_buf(), ctx.clone(), msg, key, due)).abort_handle(),
        );
    }
    true
}

/// Only the current timer can take its candidate. Every immediate
/// snapshot cancels that timer under the same lock, so the baseline
/// cannot advance between the comparison and this send.
async fn trailing(
    home: std::path::PathBuf,
    ctx: Context,
    msg: MsgId,
    key: Key,
    due: std::time::Instant,
) {
    tokio::time::sleep_until(due.into()).await;
    let _one = ONE_AT_A_TIME.lock().await;
    let cards = crate::board::cards(&home).load();
    let id = cards.id_of(key.0, key.1).unwrap_or_default();
    let (payload, cause) = {
        let mut all = snapshots(&home)
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(h) = all.get_mut(&key) else { return };
        if h.timer.as_ref().is_none_or(|t| t.id() != tokio::task::id()) {
            return;
        }
        h.timer = None;
        if h.id != id
            || cards
                .replaced
                .iter()
                .any(|c| c.account == key.0 && c.msg == key.1)
        {
            all.remove(&key);
            mark_held(&home, key, false);
            return;
        }
        h.last = Some(std::time::Instant::now());
        h.newest.take().unwrap()
    };
    let sent = match failed_for_a_test(&home) {
        Some(e) => Err(e),
        None => {
            signed_send(
                &home,
                &ctx,
                msg,
                &id,
                payload,
                None,
                Some((key, cause, &cards)),
            )
            .await
        }
    };
    match sent {
        Ok(()) => mark_held(&home, key, false),
        Err(e) => eprintln!(
            "vilago: a card's held-back {} didn't go out, and goes with its next refresh: {e:#}",
            key.2
        ),
    }
}

/// **How every line about an update that went out unsigned starts** (#1065;
/// deploy, reviewing the plan): the same words each time, to be searched for
/// after a ship. A card built with the identity key drops what is unsigned,
/// so its board stops moving.
pub(crate) const UNSIGNED: &str = "vilago: ERROR: a board update went out unsigned";

/// **`payload`, signed for the card `id`** (#1065; Yuki,
/// 2026-10-25): with [`vilago_board::SIG`] set to `{"n", "s"}`, `s` the
/// identity key's signature over [`vilago_board::signed_message`] for the
/// card's own id (`CardRef::id`; empty for a card that isn't a board card)
/// and the counter `n` ([`next_n`]). The card takes nothing else from the
/// harness.
///
/// **Unsigned, and said, when it can't be signed** ([`UNSIGNED`]): the
/// identity can't be read, or the payload isn't an object or holds a number
/// the card would read back otherwise. Those last two are bugs in the
/// payload, and a test that posts one fails here.
fn signed(home: &Path, id: &str, n: u64, mut payload: serde_json::Value) -> serde_json::Value {
    let what = || {
        let p = &payload;
        p.get("type")
            .or_else(|| p.get("kind"))
            .and_then(|v| v.as_str())
            .unwrap_or("payload")
            .to_string()
    };
    if !payload.is_object() {
        let line = format!("{UNSIGNED}: a {} is not an object", what());
        // **A test that posts one fails** (#1065; base, 2026-10-27), as for a
        // number below: a move's `""` went out unsigned, said only in the log.
        if cfg!(test) {
            panic!("{line}: {payload}");
        }
        crate::once::say_once(home, line);
        return payload;
    }
    let Some(message) = vilago_board::signed_message(id, n, &payload) else {
        let line = format!(
            "{UNSIGNED}: a {} holds a number the card can't read back alike",
            what()
        );
        // **A test that posts one fails** (deploy, reviewing the plan): a
        // fraction added to a payload later is found in the gate, not on
        // cards that went still.
        if cfg!(test) {
            panic!("{line}: {payload}");
        }
        crate::once::say_once(home, line);
        return payload;
    };
    match crate::handoff::Handoffs::open(home).and_then(|h| h.sign_update(&message)) {
        Ok(s) => {
            payload[vilago_board::SIG] = serde_json::json!({ "n": n, "s": s });
        }
        Err(e) => crate::once::say_once(
            home,
            format!("{UNSIGNED}: the identity key can't be read: {e:#}"),
        ),
    }
    payload
}

/// **This module's state, the install's** (#1668, step 3 of #1661): [`next_n`]'s
/// last counter, by home as before. [`post`]'s one-at-a-time lock stays the
/// process's: it keeps every card's counters in the order dc-core numbers
/// them (#1065).
#[derive(Default)]
struct CardState {
    last: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, u64>>,
}

/// **The counter a signed update carries** (#1065): one more than the last,
/// and never below the clock in milliseconds (deploy, reviewing the plan). A
/// home restored from an older backup, or a new one, starts above every
/// counter its cards took, as a counter of its own would not. The last is
/// kept in `board-update-n`, read and replaced under its lock
/// (`atomic::Locked`), and in memory as well, so a file that can't be written
/// doesn't hand out one counter twice.
fn next_n(home: &Path) -> u64 {
    let path = home.join("board-update-n");
    let held = vilago_core::atomic::Locked::take(&path);
    let kept = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let mut last = vilago_core::install::Install::of(home)
        .get::<CardState>()
        .last
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mine = last.entry(home.to_path_buf()).or_insert(0);
    let n = kept.max(*mine).saturating_add(1).max(now);
    *mine = n;
    drop(last);
    if let Err(e) = held.and_then(|l| l.replace(n.to_string().as_bytes(), None)) {
        crate::once::say_once(
            home,
            format!(
                "vilago: could not keep the board update counter in {}: {e:#}",
                path.display()
            ),
        );
    }
    n
}

/// **At boot, the founder is told when board updates can't be signed**
/// (#1065; deploy, reviewing the plan): the identity key can't be read, and
/// every card built with it drops what the harness posts. Said in the log
/// ([`UNSIGNED`]) and in the founder's one-to-one with their first agent, at
/// every boot while it lasts.
pub(crate) async fn check_signing_at_boot(at: Here<'_>) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let Err(e) = crate::handoff::Handoffs::open(home).and_then(|h| h.identity_pk()) else {
        return;
    };
    eprintln!("{UNSIGNED}: the identity key can't be read: {e:#}");
    let registry = &st.registry;
    let Some(speaker) = registry.operator().and_then(|f| registry.first_agent_of(f)) else {
        return;
    };
    let Some(ctx) = accounts.get(&speaker.account) else {
        return;
    };
    let text = "Your boards can't be updated: this install can't read the key it signs \
                them with. They show what they last showed until that's fixed.";
    if let Err(e) = crate::questions::post_question(ctx, registry, &speaker.key(), text).await {
        eprintln!("vilago: could not tell the founder the boards can't be updated: {e:#}");
    }
}

/// **A card's update handled off the event loop** (#441, #681): `handle`
/// spawned, and its error logged under `what`. If it panics, `on_panic` runs,
/// which answers the card in its own shape, so a card waiting on an answer is
/// never left waiting. Each card takes its own lock inside `handle`, where it
/// knows what to lock on. The handle is returned for a test to await.
pub(crate) fn hand_off<H, P, PF>(
    what: String,
    handle: H,
    on_panic: P,
) -> tokio::task::JoinHandle<()>
where
    H: std::future::Future<Output = Result<()>> + Send + 'static,
    P: FnOnce() -> PF + Send + 'static,
    PF: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        use futures::FutureExt as _;
        match std::panic::AssertUnwindSafe(handle).catch_unwind().await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("vilago: {what} failed: {e:#}"),
            // `on_panic` logs what it does about it (deploy, reviewing #768):
            // the Agent Config card's does nothing, and this line must not say
            // the card was told.
            Err(_) => {
                eprintln!("vilago: {what} panicked");
                on_panic().await;
            }
        }
    })
}

/// **`record_app_updates` reads an app's updates once** (#681): through
/// [`read_updates`], and [`Updates::advance`] after it. Nothing checked this
/// before: with the cursor left where it was, every later event on the app
/// recorded its updates again. MEASURED by mutation before this test: no
/// other test in the crate fails without the advance.
#[cfg(test)]
mod an_apps_updates {
    use crate::hermetic::Install;
    use vilago_core::EventKind;
    use vilago_core::Timeline;

    #[tokio::test(flavor = "multi_thread")]
    async fn an_apps_update_is_recorded_once() {
        let i = Install::new("app-once", &[("yuki", &["ap1"])]).await;
        let (inst, ctx) = i.agent("ap1");
        let chat = crate::rooms::open_seat(&ctx, &i.st.registry, &inst.key())
            .await
            .unwrap();
        let chess = vilago_core::xdc::build(&[
            ("index.html", b"<p>a game of chess</p>".as_slice()),
            ("manifest.toml", b"name = \"Chess\"\n".as_slice()),
        ]);
        let mut m = crate::dc::Message::new(crate::dc::Viewtype::Webxdc);
        m.set_file_from_bytes(&ctx, "chess.xdc", &chess).unwrap();
        let msg = crate::dc::send(&ctx, chat, &mut m).await.unwrap();
        ctx.sql()
            .execute(
                "INSERT INTO msgs_status_updates (msg_id, update_item, uid) VALUES (?, ?, NULL)",
                (
                    msg,
                    serde_json::json!({"payload": {"move": "e4"}, "info": "Yuki played e4"})
                        .to_string(),
                ),
            )
            .await
            .unwrap();
        for _ in 0..2 {
            crate::reviews::record_app_updates(
                &i.home,
                &i.accounts,
                &i.st.registry,
                inst.account,
                msg,
            )
            .await
            .unwrap();
        }
        let seat = crate::rooms::seat_of(&i.st.registry, &inst.key()).unwrap();
        let said: Vec<_> = Timeline::open(&i.home, &seat)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.kind, EventKind::AppSaid { .. }))
            .collect();
        assert_eq!(said.len(), 1, "{said:?}");
    }
}

/// **An app's updates, recorded once** (#1535, B13).
#[cfg(test)]
mod an_app_on_two_accounts {
    use crate::dc::{ChatId, Context, Message, Viewtype};
    use crate::hermetic::{Install, Says};
    use crate::reviews::record_app_updates;
    use crate::rooms::find_by_grpid;
    use deltachat::chat;
    use std::sync::Arc;
    use vilago_core::{ConvId, EventKind, Timeline};

    async fn bounded<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(std::time::Duration::from_secs(120), f)
            .await
            .unwrap_or_else(|_| panic!("{what} took more than two minutes"))
    }

    /// The app message in `chat` on `ctx`'s account.
    async fn the_app(ctx: &Context, chat: ChatId) -> crate::dc::MsgId {
        for item in chat::get_chat_msgs(ctx, chat).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                if Message::load_from_db(ctx, msg_id)
                    .await
                    .unwrap()
                    .get_viewtype()
                    == Viewtype::Webxdc
                {
                    return msg_id;
                }
            }
        }
        panic!("no app in the chat");
    }

    /// A message in `chat` on `ctx`'s account that isn't the app.
    async fn not_the_app(ctx: &Context, chat: ChatId) -> crate::dc::MsgId {
        for item in chat::get_chat_msgs(ctx, chat).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                if Message::load_from_db(ctx, msg_id)
                    .await
                    .unwrap()
                    .get_viewtype()
                    != Viewtype::Webxdc
                {
                    return msg_id;
                }
            }
        }
        panic!("nothing but the app in the chat");
    }

    /// An update to `app` on `ctx`'s account, written where dc-core's
    /// `receive_status_update` writes it: the offline tier can't send one.
    async fn arrives(ctx: &Context, app: crate::dc::MsgId, item: serde_json::Value) {
        ctx.sql()
            .execute(
                "INSERT INTO msgs_status_updates (msg_id, update_item, uid) VALUES (?, ?, NULL)",
                (app, item.to_string()),
            )
            .await
            .unwrap();
    }

    /// **Seen on two accounts, recorded once**: Yuki's chess app is in a group
    /// with au1 and au2, and au1's database numbers status updates far ahead
    /// of au2's. Yuki's move reaches both; au2 reads it first. Read from a
    /// cursor both shared, au2's position handed au1 the app's history again,
    /// and the move was recorded twice.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_app_update_seen_on_two_accounts_is_recorded_once() {
        let mut i = bounded(
            "an install",
            Install::new("app-two-accounts", &[("yuki", &["au1", "au2"])]),
        )
        .await;
        i.answer_with(|_, _| {
            Arc::new(Says::new("noted")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let chat = bounded("the group", i.group("yuki", "crew", &["au1", "au2"])).await;
        i.says("yuki", chat, "hello crew").await;
        let first = bounded("a delivery", i.deliver()).await;
        bounded("the walk", i.walk(&first)).await;
        bounded("its answer", i.deliver()).await;
        let app = vilago_core::xdc::build(&[
            ("index.html", b"<html></html>"),
            ("manifest.toml", b"name = \"Chess\"\n"),
        ]);
        i.sends_file("yuki", chat, Viewtype::Webxdc, "chess.xdc", &app)
            .await;
        bounded("the app", i.deliver()).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), chat)
            .await
            .unwrap()
            .grpid;
        let mut copies = Vec::new();
        for agent in ["au2", "au1"] {
            let (inst, ctx) = i.agent(agent);
            let theirs = find_by_grpid(&ctx, &grpid).await.unwrap().unwrap();
            copies.push((
                inst.account,
                ctx.clone(),
                the_app(&ctx, theirs).await,
                not_the_app(&ctx, theirs).await,
            ));
        }
        // au1's numbers are far ahead of au2's.
        for n in 0..40 {
            arrives(
                &copies[1].1,
                copies[1].3,
                serde_json::json!({"payload": {"n": n}}),
            )
            .await;
        }
        let played = serde_json::json!({"payload": {"move": "e4"}, "info": "Yuki played e4"});
        for (_, ctx, app, _) in &copies {
            arrives(ctx, *app, played.clone()).await;
        }
        for (account, _, app, _) in &copies {
            bounded(
                "the update read",
                record_app_updates(&i.home, &i.accounts, &i.st.registry, *account, *app),
            )
            .await
            .unwrap();
        }
        let recorded = Timeline::open(&i.home, &ConvId(grpid))
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(
                |e| matches!(&e.kind, EventKind::AppSaid { info, .. } if info == "Yuki played e4"),
            )
            .count();
        assert_eq!(recorded, 1, "recorded once for each account that saw it");
    }

    /// **An app whose recorder left its group is recorded by another
    /// account** (j2's review of #1559): au1 records Yuki's chess app, then
    /// Yuki takes au1 out of the group, and au1 stays installed. au1 gets
    /// none of the app's updates now, and au2 stopped at the claim on every
    /// one, so nothing the app said was recorded again. au2 takes it over,
    /// from where it had read: Yuki's next move is recorded once, and his
    /// first isn't recorded again.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_app_whose_recorder_left_the_group_is_recorded_by_another() {
        let mut i = bounded(
            "an install",
            Install::new("app-recorder-left", &[("yuki", &["al1", "al2"])]),
        )
        .await;
        i.answer_with(|_, _| {
            Arc::new(Says::new("noted")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let chat = bounded("the group", i.group("yuki", "crew", &["al1", "al2"])).await;
        i.says("yuki", chat, "hello crew").await;
        let first = bounded("a delivery", i.deliver()).await;
        bounded("the walk", i.walk(&first)).await;
        bounded("its answer", i.deliver()).await;
        let app = vilago_core::xdc::build(&[
            ("index.html", b"<html></html>"),
            ("manifest.toml", b"name = \"Chess\"\n"),
        ]);
        i.sends_file("yuki", chat, Viewtype::Webxdc, "chess.xdc", &app)
            .await;
        bounded("the app", i.deliver()).await;
        let grpid = chat::Chat::load_from_db(i.person("yuki"), chat)
            .await
            .unwrap()
            .grpid;
        let mut copies = Vec::new();
        for agent in ["al1", "al2"] {
            let (inst, ctx) = i.agent(agent);
            let theirs = find_by_grpid(&ctx, &grpid).await.unwrap().unwrap();
            copies.push((
                inst.account,
                ctx.clone(),
                the_app(&ctx, theirs).await,
                theirs,
            ));
        }
        let read = |account: u32, app: crate::dc::MsgId| {
            record_app_updates(&i.home, &i.accounts, &i.st.registry, account, app)
        };
        let e4 = serde_json::json!({"payload": {"move": "e4"}, "info": "Yuki played e4"});
        for (_, ctx, app, _) in &copies {
            arrives(ctx, *app, e4.clone()).await;
        }
        for (account, _, app, _) in &copies {
            bounded("the update read", read(*account, *app))
                .await
                .unwrap();
        }
        let yuki = i.person("yuki");
        let al1 = deltachat::contact::Contact::lookup_id_by_addr(
            yuki,
            &crate::hermetic::address("al1"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("al1 on Yuki's account");
        chat::remove_contact_from_chat(yuki, chat, al1)
            .await
            .unwrap();
        bounded("the removal", i.deliver()).await;
        assert!(
            !crate::rooms::still_in(&copies[0].1, copies[0].3)
                .await
                .unwrap(),
            "al1 is out of the group"
        );
        let d4 = serde_json::json!({"payload": {"move": "d4"}, "info": "Yuki played d4"});
        arrives(&copies[1].1, copies[1].2, d4).await;
        bounded("the update read", read(copies[1].0, copies[1].2))
            .await
            .unwrap();
        let recorded = |said: &str| {
            Timeline::open(&i.home, &ConvId(grpid.clone()))
                .unwrap()
                .read_all()
                .unwrap()
                .into_iter()
                .filter(|e| matches!(&e.kind, EventKind::AppSaid { info, .. } if info == said))
                .count()
        };
        assert_eq!(recorded("Yuki played d4"), 1, "the move after al1 left");
        assert_eq!(
            recorded("Yuki played e4"),
            1,
            "the move al1 recorded, again"
        );
    }
}

/// **A payload as a test reads it back, less its signature** (#1065): the
/// wire formats' tests compare a payload with their examples, which carry
/// none. `signing` and the board's `what_the_harness_posts_is_signed_for_its_card`
/// check the signature.
#[cfg(test)]
pub(crate) fn unsigned(mut p: serde_json::Value) -> serde_json::Value {
    if let Some(m) = p.as_object_mut() {
        m.remove(vilago_board::SIG);
    }
    p
}

/// **Every update the harness posts is signed** (#1065): the samples the
/// card's own test checks, the counter, and the founder told at boot.
#[cfg(test)]
mod signing {
    use super::*;
    use crate::hermetic::Install;
    use base64::Engine as _;
    use serde_json::json;

    const SAMPLES: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vilago-board/test/fixtures/signed-updates.json"
    );

    /// A home whose identity is the handoff wire format's golden seed,
    /// 0x40, 0x41, … (`app.test.mjs`'s `GOLDEN`).
    fn golden_home(name: &str) -> std::path::PathBuf {
        let home = vilago_core::test_support::scratch(name);
        crate::handoff::Handoffs::open(&home).unwrap();
        let seed: [u8; 32] = std::array::from_fn(|i| 0x40 + i as u8);
        std::fs::write(
            home.join("handoffs/identity"),
            base64::engine::general_purpose::STANDARD.encode(seed),
        )
        .unwrap();
        home
    }

    /// **The card checks what the harness signs** (#1065): payloads signed
    /// here, kept in the card's fixtures, which its own test checks
    /// (`app.test.mjs`, "the harness's own samples"). Strings with every
    /// escape, keys that sort apart by UTF-16 and by byte, the largest integer
    /// signed, a card id and none. Run with `VILAGO_WRITE_SIGNED_SAMPLES=1` to
    /// rewrite them after a deliberate change; otherwise a drift fails here.
    #[test]
    fn the_cards_samples_are_signed_as_the_harness_signs() {
        let home = golden_home("signed-samples");
        let h = crate::handoff::Handoffs::open(&home).unwrap();
        let card = "00112233445566778899aabbccddeeff";
        let samples: Vec<serde_json::Value> = [
            ("", 1, json!({"type": "facts", "v": 7, "rows": []})),
            (
                card,
                1_761_400_000_000,
                json!({"type": "facts", "v": 7,
                    "rows": [{"id": "t1", "title": "Ünïcode ✓ \"quoted\" \\ back\nline\ttab\u{1}\u{7f}\u{2028}"}],
                    "people": {"yuki": ["yukis-hash"], "\u{1f600}": [], "\u{ff61}": []},
                    "counts": {"open": 3, "done": 0}}),
            ),
            (
                "ffeeddccbbaa99887766554433221100",
                vilago_board::SAFE_INTEGER,
                json!({"type": "refused", "to": "yuki", "row": "t1", "text": "no"}),
            ),
            (
                card,
                2,
                json!({"v": 1, "kind": "codex.link", "request": "r1",
                    "url": "https://auth.openai.com/codex/device", "code": "ABCD-EFGH",
                    "least": -(vilago_board::SAFE_INTEGER as i64), "empty": {},
                    "list": [[], [null, true, false, 0]]}),
            ),
            (card, 3, json!({"type": "facts", "replaced": true})),
        ]
        .into_iter()
        .map(|(card, n, mut p)| {
            let canonical = vilago_board::canonical(&p).unwrap();
            let s = h
                .sign_update(&vilago_board::signed_message(card, n, &p).unwrap())
                .unwrap();
            p[vilago_board::SIG] = json!({ "n": n, "s": s });
            json!({ "card": card, "canonical": canonical, "payload": p })
        })
        .collect();
        let text = serde_json::to_string_pretty(&json!({ "samples": samples })).unwrap() + "\n";
        if std::env::var_os("VILAGO_WRITE_SIGNED_SAMPLES").is_some() {
            std::fs::write(SAMPLES, &text).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(SAMPLES).unwrap_or_default(),
            text,
            "the card's samples drifted: run with VILAGO_WRITE_SIGNED_SAMPLES=1"
        );
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    }

    /// **The counter only goes up, and never below the clock** (#1065;
    /// deploy, reviewing the plan): a counter kept ahead goes on from there,
    /// and a home restored with an old one starts at the clock, above every
    /// counter its cards took.
    #[test]
    fn the_counter_only_goes_up_and_never_below_the_clock() {
        let home = vilago_core::test_support::scratch("signing-n");
        let before = now_ms();
        let (a, b) = (next_n(&home), next_n(&home));
        assert!(a >= before && b > a, "{a} then {b}");
        std::fs::write(home.join("board-update-n"), "99999999999999").unwrap();
        assert_eq!(next_n(&home), 100_000_000_000_000);
        let restored = vilago_core::test_support::scratch("signing-n-restored");
        std::fs::write(restored.join("board-update-n"), "5").unwrap();
        let n = next_n(&restored);
        assert!(n >= before, "{n}");
        let kept: u64 = std::fs::read_to_string(restored.join("board-update-n"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(kept, n);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn counts_follow_each_stream_and_cause() {
        tokio::time::timeout(std::time::Duration::from_secs(45), async {
            let i = Install::new("snapshot-count", &[("p1", &["vc1"])]).await;
            let key = i.agent("vc1").0.key();
            for _ in 0..2 {
                crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
                    .await
                    .unwrap();
            }
            let card = crate::board::cards(&i.home)
                .load()
                .by_conv
                .into_values()
                .next()
                .unwrap();
            let ctx = &i.accounts[&card.account];
            let msg = MsgId::new(card.msg);
            let config = |n: u64| json!({"kind":"agentconfig.facts","v":1,"n":n});
            *snapshot_every(&i.home).lock().unwrap() = Some(std::time::Duration::from_secs(120));
            post_now(&i.home, ctx, msg, config(1), None).await.unwrap();
            for n in 1..=3 {
                post(&i.home, ctx, msg, config(n), None).await.unwrap();
            }
            // Cancel the long timer before the test runtime shuts down.
            forget_card(&i.home, card.account, card.msg);
            i.stop_io().await;
            let totals = snapshots(&i.home).counts.lock().unwrap();
            let get = |kind, cause| totals.get(&(kind, cause)).copied().unwrap_or_default();
            let seat = get("facts", Cause::Seat);
            let asked = get("agentconfig.facts", Cause::Answer);
            let tick = get("agentconfig.facts", Cause::Refresh);
            assert_eq!((seat.sent, seat.skipped, seat.with_line), (1, 1, 0));
            assert_eq!((asked.sent, asked.forced), (1, 1));
            assert!(seat.bytes > 0 && asked.bytes > 0);
            assert_eq!(
                (tick.sent, tick.skipped, tick.held, tick.combined),
                (0, 1, 2, 1)
            );
        })
        .await
        .unwrap();
    }

    /// **A payload with a fraction fails the test that posts it** (#1065;
    /// deploy, reviewing the plan): the card would drop it, unsigned.
    #[test]
    #[should_panic(expected = "holds a number the card can't read back alike")]
    fn a_payload_with_a_fraction_fails_a_test_that_posts_it() {
        let home = golden_home("signing-fraction");
        signed(
            &home,
            "",
            next_n(&home),
            json!({"type": "facts", "at": 1.5}),
        );
    }

    /// **So does a payload that isn't an object** (#1065; base, 2026-10-27:
    /// a move's `""`): there is nothing to set `sig` on, and the card drops
    /// it, unsigned.
    #[test]
    #[should_panic(expected = "a payload is not an object")]
    fn a_payload_that_is_not_an_object_fails_a_test_that_posts_it() {
        let home = golden_home("signing-not-an-object");
        signed(&home, "", next_n(&home), json!(""));
    }

    /// **An update with no board id is signed with an empty
    /// card id**, and with the identity unreadable it goes out unsigned.
    #[test]
    fn an_update_is_signed_when_it_can_be_and_unsigned_when_not() {
        let home = golden_home("signing-no-card");
        let p = signed(
            &home,
            "",
            next_n(&home),
            json!({"type": "page", "rows": []}),
        );
        let n = p["sig"]["n"].as_u64().unwrap();
        let s = p["sig"]["s"].as_str().unwrap();
        let again = crate::handoff::Handoffs::open(&home)
            .unwrap()
            .sign_update(&vilago_board::signed_message("", n, &p).unwrap())
            .unwrap();
        assert_eq!(s, again, "Ed25519 signs alike");
        std::fs::write(home.join("handoffs/identity"), "not a key").unwrap();
        let p = signed(
            &home,
            "",
            next_n(&home),
            json!({"type": "page", "rows": []}),
        );
        assert!(p.get("sig").is_none(), "{p}");
    }

    /// **The founder is told at boot when boards can't be signed** (#1065;
    /// deploy, reviewing the plan): in their one-to-one with their agent, and
    /// not while the identity reads.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_founder_is_told_at_boot_when_boards_cant_be_signed() {
        let i = Install::new("signing-boot", &[("yuki", &["js1"])]).await;
        let dm = i.one_to_one("yuki", "js1").await;
        check_signing_at_boot(Here::new(&i.home, &i.accounts, &i.st)).await;
        std::fs::write(i.home.join("handoffs/identity"), "not a key").unwrap();
        check_signing_at_boot(Here::new(&i.home, &i.accounts, &i.st)).await;
        i.deliver().await;
        let told: Vec<String> = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("Your boards can't be updated"))
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
    }
}
