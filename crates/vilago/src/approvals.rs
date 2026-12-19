//! **Approvals and confirmations** (#840): see
//! `docs/designs/2026-10-06-approvals-in-the-tasks-app-lld.md`. So far: the
//! nudge that makes a decision act at once, not on the next 30-second
//! housekeeping tick.

/// One permit at most: a `notify_one` before anyone waits is kept, and many
/// nudges before the loop looks count as one.
static NUDGE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// A decision was recorded: run what carries decisions out, now.
pub(crate) fn nudge() {
    NUDGE.notify_one();
}

/// Wait for a nudge: the main loop's own `select!` arm.
pub(crate) async fn nudged() {
    NUDGE.notified().await;
}

use std::path::Path;
use vilago_core::proposals::{Question, What};
use vilago_home::here::Here;

/// **The request a row stands for** (#840): core's, so the store names are
/// written in one place.
pub(crate) fn approval_ref(q: &Question) -> String {
    vilago_core::proposals::approval_ref(q)
}

/// **What an approval row says it is**, in a line a person reads.
pub(crate) fn approval_title(q: &Question) -> String {
    match &q.what {
        What::Install(i) if i.remove => format!("remove {}", i.tool),
        What::Install(i) => format!("install {}", i.tool),
        What::Create(c) if c.kind.restricted() => "make a new envoy".to_string(),
        What::Create(_) => "make a new agent".to_string(),
        What::Edit(c) => format!("change {}'s {}", q.asked_by.0, c.fields().join(" and ")),
        // **What kind of thing, not what it says** (2b's final review): the
        // title is the room's line and the group's card; a mail's
        // recipients and subject, or an event's, are its person's, on
        // screen A.
        What::Act(vilago_core::actions::Action::TaskGift(g)) => format!("give {} a task", g.to.0),
        What::Act(vilago_core::actions::Action::WatchStart(w)) => format!("watch {}", w.name),
        // **A bug report** (#2078), by where it goes.
        What::Act(vilago_core::actions::Action::IssueReport(r)) => match r.issue {
            Some(n) => format!("add to {}#{n}", r.repo),
            None => format!("file a bug report on {}", r.repo),
        },
        // **vilago's service list** (#2074 PR 3), by its serial.
        What::Act(vilago_core::actions::Action::ServiceListSign(l)) => {
            format!("sign the service list, serial {}", l.serial)
        }
        // **A file, by its name** (#2112 PR C).
        What::Act(vilago_core::actions::Action::FileSign(f)) => {
            format!("sign {}", vilago_core::text::one_line(&f.file, 64))
        }
        // **A key to paste, said as such** (t13936): in a list beside the
        // other changes, "send a change" read as one more yes to tap.
        What::Act(vilago_core::actions::Action::ConnectionChange(c)) if c.paste.is_some() => {
            format!("paste a key to store in {}", c.connection)
        }
        What::Act(vilago_core::actions::Action::ConnectionChange(c)) => {
            format!("send a change through {}", c.connection)
        }
        What::Act(vilago_core::actions::Action::McpCall(c)) => {
            format!("use a tool of {}", c.connection)
        }
        What::Act(vilago_core::actions::Action::McpTools(t)) => {
            format!("use {}'s changed tools", t.connection)
        }
        // **Money**: said as such (#2040).
        What::Act(vilago_core::actions::Action::BrowserPay(p)) => {
            format!("pay on {}", vilago_core::text::one_line(&p.site, 64))
        }
        What::Act(vilago_core::actions::Action::MailSend(_)) => "send a mail".to_string(),
        What::Act(vilago_core::actions::Action::BlueskyPost(_)) => "post on Bluesky".to_string(),
        What::Act(vilago_core::actions::Action::BlueskyReact(r)) => match r.react {
            vilago_core::actions::ReactKind::Like => "like a post on Bluesky",
            vilago_core::actions::ReactKind::Repost => "repost on Bluesky",
        }
        .to_string(),
        What::Act(vilago_core::actions::Action::BlueskyMessage(_)) => {
            "send a Bluesky message".to_string()
        }
        What::Act(vilago_core::actions::Action::CalendarWrite(_)) => {
            "write to a calendar".to_string()
        }
        // **Never by its label** (#982 minors): "invite someone".
        What::Invite(i) => format!("invite {}", i.whom()),
        What::Join(j) => format!(
            "add {} to {}",
            q.asked_by.0,
            vilago_core::text::one_line(&j.name, 64)
        ),
        What::Ask(a) => a.title.clone(),
    }
}

/// What the row is about: a row needs a pointer, and this is the thing the
/// request names -- or, when that is nothing, the request itself (#2067): a
/// press on a page with no host named no site, and its row was never raised.
fn pointer_of(q: &Question) -> String {
    let named = match &q.what {
        What::Install(i) => i.installs().to_string(),
        What::Edit(_) => q.asked_by.0.clone(),
        What::Act(vilago_core::actions::Action::CalendarWrite(_)) => "calendar".to_string(),
        What::Act(vilago_core::actions::Action::MailSend(_)) => "mail".to_string(),
        What::Act(vilago_core::actions::Action::TaskGift(_)) => "tasks".to_string(),
        What::Act(vilago_core::actions::Action::WatchStart(w)) => w.name.clone(),
        What::Act(vilago_core::actions::Action::IssueReport(r)) => r.repo.clone(),
        What::Act(vilago_core::actions::Action::ServiceListSign(l)) => l.file.clone(),
        What::Act(vilago_core::actions::Action::FileSign(f)) => f.file.clone(),
        What::Act(vilago_core::actions::Action::ConnectionChange(c)) => c.connection.clone(),
        What::Act(vilago_core::actions::Action::McpCall(c)) => c.connection.clone(),
        What::Act(vilago_core::actions::Action::McpTools(t)) => t.connection.clone(),
        What::Act(vilago_core::actions::Action::BrowserPay(p)) => p.site.clone(),
        What::Act(
            vilago_core::actions::Action::BlueskyPost(_)
            | vilago_core::actions::Action::BlueskyReact(_)
            | vilago_core::actions::Action::BlueskyMessage(_),
        ) => "bluesky".to_string(),
        What::Invite(i) if !i.labelled => i.name.clone(),
        What::Join(j) => j.name.clone(),
        // An invite that asks no name names nobody (#982 minors).
        What::Invite(_) | What::Create(_) | What::Ask(_) => approval_ref(q),
    };
    if named.trim().is_empty() {
        approval_ref(q)
    } else {
        named
    }
}

/// **The approval row for `q`**, raised when it is put to its person (#840).
///
/// `None` for a confirmation (the person asked for it: LLD §1) and for a new
/// agent (Yuki: the New agent flow, never an approval). A work ask (#689)
/// already has its row, made by the asking agent, so that row stands for it.
/// Otherwise a new row, from the agent that asked to the person who decides,
/// in the room it was asked from, carrying `approval`.
pub(crate) fn raise_row(home: &Path, q: &Question) -> anyhow::Result<Option<vilago_core::TaskId>> {
    if q.confirm || matches!(q.what, What::Create(_)) {
        return Ok(None);
    }
    if let What::Ask(a) = &q.what {
        return Ok(Some(a.task.clone()));
    }
    // **Once per request** (#840): it is raised before its question is
    // posted, and a post that failed asks again.
    let reference = approval_ref(q);
    let tasks = vilago_core::Tasks::open(home)?;
    // Its person's view (#1022): the row is addressed to them.
    if let Some(open) = tasks
        .view(&vilago_core::Viewer::Person { human: &q.human })?
        .into_rows()
        .into_iter()
        .find(|r| r.approval.as_deref() == Some(reference.as_str()) && !r.state.is_terminal())
    {
        return Ok(Some(open.id));
    }
    let pointer = vilago_core::Pointer::new(pointer_of(q))
        .ok_or_else(|| anyhow::anyhow!("request {} names nothing to point at", q.seq))?;
    // **Posted by whoever asked** (the final review): for a join that is the
    // agent that made the group, not the agent being added, whose person
    // decides -- so the one asked about cannot withdraw it for them.
    let asker = match &q.what {
        What::Join(j) => j.by.clone(),
        _ => vilago_core::InstanceKey {
            human: q.human.clone(),
            agent: q.asked_by.clone(),
        },
    };
    let made = tasks.create_checked(
        vilago_core::NewRow {
            conv: q.conv.clone(),
            by: Some(vilago_core::Party::Agent { instance: asker }),
            verb: vilago_core::Verb::Decide,
            pointer,
            to: vilago_core::Party::Human {
                human: q.human.clone(),
            },
            title: Some(approval_title(q)),
            for_whom: Some(vilago_core::ForWhom::Person {
                human: q.human.clone(),
                unattended: false,
                call_when_done: false,
            }),
            approval: Some(reference),
            ..Default::default()
        },
        |_| Ok(()),
    )?;
    Ok(Some(made.id))
}

/// **The approval row for `q`, a failure said once** (#2067): [`raise_row`],
/// logging an error the first time it fails for this request, not on every
/// pass while it keeps failing -- base logged one line every 30 s for a
/// day. It is still tried on every pass, since a store that could not be
/// read may come back; once raised, a later failure is said again.
pub(crate) fn row_for(home: &Path, q: &Question) -> Option<vilago_core::TaskId> {
    let (row, said) = row_and_what_to_say(home, q);
    if let Some(line) = said {
        eprintln!("{line}");
    }
    row
}

/// [`row_for`]'s row, and the line to log, if there is one now.
fn row_and_what_to_say(home: &Path, q: &Question) -> (Option<vilago_core::TaskId>, Option<String>) {
    let raised = raise_row(home, q);
    let mut unraised = state(home)
        .unraised
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match raised {
        Ok(row) => {
            unraised.remove(&approval_ref(q));
            (row, None)
        }
        Err(e) => {
            let first = unraised.insert(approval_ref(q));
            let line = || {
                format!(
                    "vilago: could not raise the approval row for request {}: {e:#}",
                    q.seq
                )
            };
            (None, first.then(line))
        }
    }
}

/// **The line that opens a request in the Tasks app** (#840, LLD §3.3), on
/// the seat of `key`, the agent it is about, as `(info, href)`.
///
/// Each leads with its marker (#963, LLD §8.3). An approval is decided from
/// its row: "✋ a1 asks the foreman to install ripgrep · tap to decide", opening screen
/// A. When the row's room is that seat, the board's own line for the new row
/// is already there, and no second line is posted. A confirmation has no
/// row: "✋ Install ripgrep? You asked a1 · tap to confirm", opening the
/// Confirm screen. A new agent: "🆕 a1 suggests a new agent · tap to open",
/// opening the New agent flow filled in from it.
pub(crate) fn line_for(
    home: &Path,
    st: &crate::state::State,
    key: &vilago_core::InstanceKey,
    q: &Question,
    row: Option<&vilago_core::TaskId>,
) -> Option<(String, String)> {
    // **A new agent opens the New agent flow**, filled in from it (LLD §1).
    if let What::Create(c) = &q.what {
        let noun = if c.kind.restricted() {
            "envoy"
        } else {
            "agent"
        };
        return Some((
            format!("🆕 {} suggests a new {noun} · tap to open", q.asked_by.0),
            format!("index.html#new-agent~create-{}", q.seq),
        ));
    }
    let Some(row) = row else {
        if !q.confirm {
            return None;
        }
        return Some((
            format!(
                "✋ {}? You asked {} · tap to confirm",
                capitalized(&approval_title(q)),
                q.asked_by.0
            ),
            format!("index.html#confirm-{}", approval_ref(q).replace(':', "-")),
        ));
    };
    let origin = vilago_core::Tasks::open(home)
        .ok()?
        .view(&vilago_core::Viewer::Person { human: &q.human })
        .ok()?
        .row(row)?
        .origin
        .clone();
    let seat = crate::rooms::seat_of(&st.registry, key)?;
    if crate::board::card_conv(&st.registry, &origin)
        == crate::board::card_conv(&st.registry, &seat)
    {
        return None;
    }
    let line = |s: &str, n| vilago_core::text::one_line(s, n);
    // **Agents by the names the room shows** (#1330), and the other
    // person's with its owner: "Mia's Unu - m1 asks Du - j2 to do …".
    let who = |k: &vilago_core::InstanceKey| {
        format!(
            "{}'s {}",
            crate::reviews::owner_of(&st.registry, &k.human),
            st.registry.shown(&k.agent)
        )
    };
    let asks = match &q.what {
        What::Join(j) => format!(
            "{} wants to add {} to \"{}\"",
            who(&j.by),
            st.registry.shown(&q.asked_by),
            line(&j.name, 64)
        ),
        What::Ask(a) => format!(
            "{} asks {} to do \"{}\"",
            who(&a.by),
            st.registry.shown(&q.asked_by),
            line(&a.title, 100)
        ),
        // **The foreman installs** (#841): the agent asks it.
        What::Install(_) => format!("{} asks the foreman to {}", q.asked_by.0, approval_title(q)),
        _ => format!("{} wants to {}", q.asked_by.0, approval_title(q)),
    };
    Some((
        format!("✋ {asks} · tap to decide"),
        format!("index.html#approve-{}", row.0),
    ))
}

/// **This module's state, the install's** (#1667, step 2 of #1661): what were
/// statics keyed by home, each read through its install now, its key as
/// before.
#[derive(Default)]
#[allow(clippy::type_complexity)]
struct ApprovalState {
    /// [`last_line`].
    last_line: std::sync::Mutex<
        std::collections::HashMap<(std::path::PathBuf, String), std::time::Instant>,
    >,
    /// [`reminded`].
    reminded: std::sync::Mutex<std::collections::HashSet<(std::path::PathBuf, String)>>,
    /// **The requests whose row could not be raised, already said**
    /// ([`row_for`], #2067), by reference.
    unraised: std::sync::Mutex<std::collections::HashSet<String>>,
    /// [`held_clock`].
    #[cfg(test)]
    held_clock: std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, std::time::Instant>>,
}

/// `home`'s [`ApprovalState`].
fn state(home: &Path) -> &'static ApprovalState {
    vilago_core::install::Install::of(home).get::<ApprovalState>()
}

/// **When each seat last had a line** (LLD §3.8, Yuki: at most one every 2
/// s per seat), by home and seat.
#[allow(clippy::type_complexity)]
fn last_line(
    home: &Path,
) -> &'static std::sync::Mutex<
    std::collections::HashMap<(std::path::PathBuf, String), std::time::Instant>,
> {
    &state(home).last_line
}

/// **The clocks tests hold**, by home (#987): the line limit reads one in
/// place of the machine's, so two passes are within 2 s because the test
/// says so, however long a loaded gate makes the time between them.
#[cfg(test)]
fn held_clock(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, std::time::Instant>> {
    &state(home).held_clock
}

/// What the line limit takes as now on `home`: `home` is read only in tests.
#[cfg_attr(not(test), allow(unused_variables))]
fn line_now(home: &Path) -> std::time::Instant {
    #[cfg(test)]
    if let Some(t) = held_clock(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
    {
        return *t;
    }
    std::time::Instant::now()
}

/// Whether `key`'s seat may have another line now.
pub(crate) fn line_room(home: &Path, key: &vilago_core::InstanceKey) -> bool {
    let now = line_now(home);
    last_line(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(home.to_path_buf(), key.to_string()))
        .is_none_or(|t| now.saturating_duration_since(*t) >= std::time::Duration::from_secs(2))
}

/// **Hold the line limit's clock on `home`** (#987), for a test that says
/// what is within 2 s: it stands still until `advance_line_clock`.
#[cfg(test)]
pub(crate) fn hold_line_clock(home: &Path) {
    held_clock(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf(), std::time::Instant::now());
}

/// Move `home`'s held clock on by `by`.
#[cfg(test)]
pub(crate) fn advance_line_clock(home: &Path, by: std::time::Duration) {
    if let Some(t) = held_clock(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(home)
    {
        *t += by;
    }
}

/// Record that `key`'s seat just had a line.
pub(crate) fn line_posted(home: &Path, key: &vilago_core::InstanceKey) {
    let now = line_now(home);
    last_line(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((home.to_path_buf(), key.to_string()), now);
}

/// **The requests a bare `1` was already answered for** (#840 PR 3), by
/// home and reference: once each, then a `1` is conversation. Kept in
/// memory: a restart may answer once more, which is harmless.
fn reminded(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::HashSet<(std::path::PathBuf, String)>> {
    &state(home).reminded
}

/// **A bare `1` while requests are open** (LLD §6, P2.13): one line again
/// -- the request's own, or with several waiting one that opens the Tasks
/// tab, where they are all listed -- and once per request. `false` when
/// nothing could be posted: the `1` is then conversation, never silence
/// (#840 cleanup).
pub(crate) async fn remind_once(
    at: Here<'_>,
    key: &vilago_core::InstanceKey,
) -> anyhow::Result<bool> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let questions = vilago_core::Questions::open(home)?;
    let waiting = questions.waiting(&key.agent)?;
    let fresh: Vec<Question> = {
        let seen = reminded(home).lock().unwrap_or_else(|e| e.into_inner());
        waiting
            .into_iter()
            .filter(|w| w.asked.is_some() && w.proposal.human == key.human)
            .map(|w| w.proposal)
            .filter(|q| !seen.contains(&(home.to_path_buf(), approval_ref(q))))
            .collect()
    };
    let line = match fresh.as_slice() {
        [] => None,
        [q] => {
            let row = questions.row_of(q)?.map(vilago_core::TaskId);
            line_for(home, st, key, q, row.as_ref()).or_else(|| {
                row.as_ref().map(|r| {
                    (
                        format!("✋ Still waiting: {} · tap to decide", approval_title(q)),
                        format!("index.html#approve-{}", r.0),
                    )
                })
            })
        }
        many => Some((
            format!("✋ {} requests need your OK · tap to open", many.len()),
            "index.html#tasks".to_string(),
        )),
    };
    let Some((info, href)) = line else {
        return Ok(false);
    };
    if let Err(e) = crate::board::open_line(home, accounts, st, key, &info, &href).await {
        eprintln!("vilago: could not post {key}'s line again: {e:#}");
        return Ok(false);
    }
    let mut seen = reminded(home).lock().unwrap_or_else(|e| e.into_inner());
    for q in &fresh {
        seen.insert((home.to_path_buf(), approval_ref(q)));
    }
    Ok(true)
}

/// `s` with its first letter a capital: the one copy (#982 minors).
pub(crate) fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// What a decided approval row's note says: the board's spelling, which its
/// line reads back to say 👍 or 🙅 (#963).
pub(crate) const ALLOWED: &str = vilago_board::ALLOWED;
pub(crate) const NOT_ALLOWED: &str = vilago_board::NOT_ALLOWED;

/// **The row a decided request stood for is closed as decided** (#840, LLD
/// 3.2), never `Declined`: that reads as its addressee refusing, and here
/// its addressee decided. Once, whichever path got here first. A work ask's
/// row is its asking agent's, and `asks::carry_out` moves it.
pub(crate) fn close_row(home: &Path, q: &Question, human: &vilago_core::HumanId, allow: bool) {
    if matches!(q.what, What::Ask(_)) {
        return;
    }
    let closed = (|| -> anyhow::Result<()> {
        let Some(row) = vilago_core::Questions::open(home)?.row_of(q)? else {
            return Ok(());
        };
        vilago_core::Tasks::open(home)?.apply_as_harness(
            &vilago_core::TaskId(row),
            &q.conv,
            Some(vilago_core::Party::Human {
                human: human.clone(),
            }),
            Some(vilago_core::Action::Decide),
            vilago_core::TaskAct::Closed {
                note: Some(if allow { ALLOWED } else { NOT_ALLOWED }.to_string()),
                files: Vec::new(),
                decided: true,
                links: Vec::new(),
            },
            |now| !now.state.is_terminal(),
        )?;
        Ok(())
    })();
    if let Err(e) = closed {
        eprintln!(
            "vilago: could not close the approval row for request {}: {e:#}",
            q.seq
        );
    }
}

/// **Its row cancelled with why** (#840 cleanup): a request settled with no
/// person's answer -- too long to put, here -- cancels its row at once, as
/// boot's repair would, not leaving it open with no buttons until then.
pub(crate) fn cancel_row(home: &Path, q: &Question, why: &str) {
    if matches!(q.what, What::Ask(_)) {
        return;
    }
    let cancelled = (|| -> anyhow::Result<()> {
        let Some(row) = vilago_core::Questions::open(home)?.row_of(q)? else {
            return Ok(());
        };
        let tasks = vilago_core::Tasks::open(home)?;
        let Some(r) = tasks
            .view(&vilago_core::Viewer::Person { human: &q.human })?
            .row(&vilago_core::TaskId(row))
            .cloned()
        else {
            return Ok(());
        };
        tasks.apply_as_harness(
            &r.id,
            &r.origin,
            None,
            Some(vilago_core::Action::Cancel),
            vilago_core::TaskAct::cancelled(Some(why.to_string())),
            |now| !now.state.is_terminal(),
        )?;
        Ok(())
    })();
    if let Err(e) = cancelled {
        eprintln!(
            "vilago: could not cancel the approval row for request {}: {e:#}",
            q.seq
        );
    }
}

/// **What settling the past did, or would do** (#840 2c, LLD §5): how many
/// requests of each kind lapsed, and the rows moved with them.
#[derive(Debug, Default)]
pub(crate) struct Past {
    by_kind: Vec<(&'static str, usize)>,
    ask_rows: usize,
    rows: usize,
}

impl std::fmt::Display for Past {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts: Vec<String> = self
            .by_kind
            .iter()
            .filter(|(_, n)| *n > 0)
            .map(|(kind, n)| format!("{kind}: {n}"))
            .collect();
        if self.ask_rows > 0 {
            parts.push(format!("work-ask rows declined: {}", self.ask_rows));
        }
        if self.rows > 0 {
            parts.push(format!("approval rows cancelled: {}", self.rows));
        }
        if parts.is_empty() {
            f.write_str("nothing lapsed")
        } else {
            f.write_str(&parts.join(", "))
        }
    }
}

/// **Every request unanswered past the old 24-hour life, settled as lapsed**
/// (#840 2c, LLD §5), before the age checks go: nothing old comes back. The
/// approval row each stood for is cancelled with why, and a work ask's row
/// (#689) declined as its old life did. Without `write`, only read -- the
/// stores' files, no lock, nothing opened for writing -- and counted.
pub(crate) fn settle_the_past(home: &Path, now: u64, write: bool) -> anyhow::Result<Past> {
    let questions = vilago_core::Questions::open(home)?;
    let tasks = vilago_core::Tasks::open(home)?;
    // **A sweep** (#1022): every request that lapsed, install-wide.
    let rows = tasks.sweep(vilago_core::Sweep::Boot)?.rows;
    let asks = questions.asks.proposals().read_all()?;
    let mut past = Past::default();
    for (store, seqs) in questions.lapsed_each(now, write)? {
        past.by_kind.push((store, seqs.len()));
        for seq in &seqs {
            let reference = format!("{store}:{seq}");
            for r in rows
                .iter()
                .filter(|r| !r.state.is_terminal() && r.approval.as_deref() == Some(&reference))
            {
                past.rows += 1;
                if write {
                    tasks.apply_as_harness(
                        &r.id,
                        &r.origin,
                        None,
                        Some(vilago_core::Action::Cancel),
                        vilago_core::TaskAct::cancelled(Some(
                            vilago_core::proposals::LAPSED.to_string(),
                        )),
                        |now| !now.state.is_terminal(),
                    )?;
                }
            }
            if store != "asks" {
                continue;
            }
            let Some(p) = vilago_core::proposals::find(&asks, *seq) else {
                continue;
            };
            if rows
                .iter()
                .any(|r| r.id == p.what.task && r.state == vilago_core::State::Asked)
            {
                past.ask_rows += 1;
                if write {
                    crate::asks::decline(
                        &tasks,
                        &p.human,
                        &p.what,
                        "nobody answered within 24 hours",
                    )?;
                }
            }
        }
    }
    Ok(past)
}

/// Where the first 2c boot records that it settled the past.
const SETTLED_THE_PAST: &str = "settled-the-past.json";

/// The agents that said where their chat requests went (#840 PR 3).
const MOVED_OFF_CHAT: &str = "moved-off-chat.json";

/// **Whether `key`'s agent has yet to say where its requests asked in chat
/// went** (LLD §6): true once per agent, ever, recorded before it is said.
pub(crate) fn first_off_chat(home: &Path, key: &vilago_core::InstanceKey) -> bool {
    let told = vilago_core::json::Store::<std::collections::BTreeSet<String>>::new(
        home.join(MOVED_OFF_CHAT),
    );
    let mut first = false;
    if let Err(e) = told.update(|t| first = t.insert(key.to_string())) {
        eprintln!("vilago: could not record that {key} said where its requests went: {e:#}");
        return false;
    }
    first
}

/// **The past settled once** (deploy, 2026-10-07): the first 2c boot does
/// it and records so, and no boot after -- a rollback to 2b and a re-ship
/// included -- settles anything a second time. `None` when it was done.
pub(crate) fn settle_the_past_once(home: &Path, now: u64) -> anyhow::Result<Option<Past>> {
    let marker = vilago_core::json::Store::<Option<u64>>::new(home.join(SETTLED_THE_PAST));
    if marker.load().is_some() {
        return Ok(None);
    }
    let past = settle_the_past(home, now, true)?;
    marker.update(|m| *m = Some(now))?;
    Ok(Some(past))
}

/// **`vilago lapsed`**: what the first 2c boot would settle, read-only.
pub(crate) fn lapsed_report(home: &Path, now: u64) -> anyhow::Result<String> {
    // **Only a vilago home** (2c's final review): a volume mounted elsewhere
    // would read as "nothing lapsed" -- a false zero -- and the stores'
    // openers would make the directory.
    if !home.join("state.json").is_file() {
        anyhow::bail!(
            "{} is not a vilago home: it has no state.json",
            home.display()
        );
    }
    Ok(settle_the_past(home, now, false)?.to_string())
}

/// **Boot's repair** (#840): a request and its row that disagree -- as a
/// build from before, or one rolled back to, can leave them -- are made to
/// agree. A request still waiting whose row was finished gets a fresh row,
/// on its question's own line; an open row whose request was settled is
/// closed, as decided, with how. A work ask's row is its asking agent's and
/// is left alone. The rows raised and closed.
pub(crate) fn reconcile(home: &Path) -> anyhow::Result<(usize, usize)> {
    let questions = vilago_core::Questions::open(home)?;
    let tasks = vilago_core::Tasks::open(home)?;
    // **A sweep** (#1022): every approval row against its request, at boot.
    let rows = tasks.sweep(vilago_core::Sweep::Boot)?.rows;
    let finished = |id: &str| {
        rows.iter()
            .find(|r| r.id.0 == id)
            .is_none_or(|r| r.state.is_terminal())
    };
    let mut raised = 0;
    for w in questions.waiting_all()? {
        let (q, Some(msg)) = (w.proposal, w.asked) else {
            continue;
        };
        if matches!(q.what, What::Ask(_)) {
            continue;
        }
        let Some(r) = questions.row_of(&q)? else {
            continue;
        };
        if !finished(&r) {
            continue;
        }
        if let Some(new) = raise_row(home, &q)? {
            questions.asked_with_row(&q, msg, &new.0)?;
            raised += 1;
        }
    }
    let mut closed = 0;
    for row in rows.iter().filter(|r| !r.state.is_terminal()) {
        let Some(r) = &row.approval else {
            continue;
        };
        let Some((q, true)) = questions.find_ref(r)? else {
            continue;
        };
        // A person's yes or no closes it as decided; settled without one --
        // withdrawn, lapsed, refused -- it is cancelled, with why, as the live
        // withdraw leaves it (2b's deferred minor).
        let decided = |note: &str| vilago_core::TaskAct::Closed {
            note: Some(note.to_string()),
            files: Vec::new(),
            decided: true,
            links: Vec::new(),
        };
        let (action, close) = match questions.settled_how(&q)? {
            Some(vilago_core::proposals::Settled::Allowed) => {
                (vilago_core::Action::Decide, decided(ALLOWED))
            }
            Some(vilago_core::proposals::Settled::NotAllowed) => {
                (vilago_core::Action::Decide, decided(NOT_ALLOWED))
            }
            Some(vilago_core::proposals::Settled::Because(why)) => (
                vilago_core::Action::Cancel,
                vilago_core::TaskAct::cancelled(Some(why)),
            ),
            None => continue,
        };
        if tasks
            .apply_as_harness(&row.id, &row.origin, None, Some(action), close, |now| {
                !now.state.is_terminal()
            })?
            .is_some()
        {
            closed += 1;
        }
    }
    Ok((raised, closed))
}

/// **Allow or Don't allow, from the person's own seat card** (#840, LLD
/// 3.2). Read by `work::on_card_tap` beside the seat's other handlers; a
/// group's card is nobody's seat and never gets here.
pub(crate) fn on_seat_updates<'a>(
    home: &'a Path,
    accounts: &'a crate::accounts::AccountMap,
    st: &'a crate::state::State,
    account: u32,
    msg: u32,
    seat: &'a vilago_core::InstanceKey,
    items: &'a [serde_json::Value],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>> {
    Box::pin(seat_updates(
        Here::new(home, accounts, st),
        account,
        msg,
        seat,
        items,
    ))
}

async fn seat_updates(
    at: Here<'_>,
    account: u32,
    msg: u32,
    seat: &vilago_core::InstanceKey,
    items: &[serde_json::Value],
) -> anyhow::Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let taps: Vec<&serde_json::Value> = items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| vilago_board::kinds::takes(vilago_board::kinds::Handler::Approvals, p))
        .collect();
    if taps.is_empty() {
        return Ok(());
    }
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let id = crate::dc::MsgId::new(msg);
    // **Their own one-to-one, still** (#807's check): a card forwarded into a
    // group is the same message id with other people reading it.
    if !crate::keycard::still_their_one_to_one(&ctx, st, id, &seat.human).await? {
        eprintln!(
            "vilago: {}'s Tasks card is not in their one-to-one; its approval.decide is not \
             answered",
            seat.human.0
        );
        return Ok(());
    }
    for p in taps {
        let request = p["request"].as_str().unwrap_or("");
        let (Some(r), Some(allow)) = (p["ref"].as_str(), p["allow"].as_bool()) else {
            eprintln!(
                "vilago: {}'s Tasks card sent an approval.decide without what or which; not \
                 answered",
                seat.human.0
            );
            continue;
        };
        if p["v"] != 1 || request.len() != 16 || !request.bytes().all(|b| b.is_ascii_hexdigit()) {
            eprintln!(
                "vilago: {}'s Tasks card sent an approval.decide it cannot have; not answered",
                seat.human.0
            );
            continue;
        }
        let standing = p["standing"].as_bool().unwrap_or(false);
        // **A `scope` is an answer of its own** (#1879): none is offered
        // since #2039 -- "everything for this task" and "Always allow" went
        // -- so one is refused, and nothing is recorded.
        let switch = match (p.get("scope").and_then(|s| s.as_str()), standing) {
            (None, true) => Ok(crate::held::Switch::On),
            (None, false) => Ok(crate::held::Switch::Off),
            _ => Err(()),
        };
        // **The person's edit of a reply, carried in their decision** (#2019):
        // the text only. A text on any other answer is no answer.
        let text = p.get("text").and_then(|t| t.as_str());
        // **A key pasted on the card, sealed** (#1981): only with a yes.
        let sealed = p
            .get("sealed")
            .filter(|_| allow)
            .and_then(|s| serde_json::from_value::<crate::handoff::Submission>(s.clone()).ok());
        let (outcome, said) = match switch {
            Ok(switch) => {
                decide_from_card_sealed(home, st, &seat.human, r, allow, switch, text, sealed)
            }
            Err(()) => (
                REFUSED,
                "That answer isn't one I know, so nothing was recorded.".to_string(),
            ),
        };
        post(
            home,
            &ctx,
            id,
            serde_json::json!({"v": 1, "kind": "approval.result", "request": request,
                               "ref": r, "outcome": outcome, "said": said}),
        )
        .await?;
    }
    // **Fresh facts with the answer** (LLD 3.5): the row a tap closed is
    // closed on the card, and offers no buttons.
    crate::board::refresh_seat_card(home, accounts, &st.registry, seat, &[]).await
}

/// The answer to a tap, on the seat card `work::on_card_tap` found in
/// `cards(home)` for the person's one-to-one.
async fn post(
    home: &Path,
    ctx: &crate::dc::Context,
    msg: crate::dc::MsgId,
    payload: serde_json::Value,
) -> anyhow::Result<()> {
    crate::cards::post(home, ctx, msg, payload, None).await
}

/// What a tap came to, as `approval.result`'s `outcome`: "allowed" or "not
/// allowed" when the request is settled that way -- by this tap, an earlier
/// one, or chat -- "settled" when nobody said no (withdrawn, refused,
/// expired), and "refused" when this tap was not applied and the request
/// stands as it was. A tap sent twice is answered alike (LLD 3.5).
pub(crate) const REFUSED: &str = "refused";

/// What a tap did, and what to tell the person. Only their own request, only
/// while it waits, and never a new agent, which is made in the New agent flow
/// (Yuki, 2026-10-06).
#[cfg(test)]
pub(crate) fn decide_from_card(
    home: &Path,
    st: &crate::state::State,
    person: &vilago_core::HumanId,
    r: &str,
    allow: bool,
    standing: bool,
) -> (&'static str, String) {
    let switch = if standing {
        crate::held::Switch::On
    } else {
        crate::held::Switch::Off
    };
    decide_from_card_with(home, st, person, r, allow, switch, None)
}

/// [`decide_from_card`], with which switch the tap was (#1879). The card's
/// own path is [`decide_from_card_sealed`]; this is its tests'.
#[cfg(test)]
pub(crate) fn decide_from_card_with(
    home: &Path,
    st: &crate::state::State,
    person: &vilago_core::HumanId,
    r: &str,
    allow: bool,
    switch: crate::held::Switch,
    edit: Option<&str>,
) -> (&'static str, String) {
    decide_from_card_sealed(home, st, person, r, allow, switch, edit, None)
}

/// **What a paste's yes without its key is told** (t13936): where the key
/// goes, and what to do about a card that shows no field for it.
pub(crate) const NO_KEY_PASTED: &str = "This one stores a key you paste, and none came with \
     that tap, so nothing was recorded: it still waits. Open it in your Tasks app, paste the key \
     in its field and tap Store it. If it shows no field, tap Update in the app first.";

/// **A held store that asks its person to paste the key** (#1981).
fn asks_a_paste(what: &What) -> bool {
    matches!(
        what,
        What::Act(vilago_core::actions::Action::ConnectionChange(c)) if c.paste.is_some()
    )
}

/// [`decide_from_card_with`], **with a key pasted on the card** (#1981),
/// sealed to its handoff: kept sealed with the yes, for the agent's next
/// grant to open.
#[allow(clippy::too_many_arguments)]
pub(crate) fn decide_from_card_sealed(
    home: &Path,
    st: &crate::state::State,
    person: &vilago_core::HumanId,
    r: &str,
    allow: bool,
    switch: crate::held::Switch,
    edit: Option<&str>,
    sealed: Option<crate::handoff::Submission>,
) -> (&'static str, String) {
    let questions = match vilago_core::Questions::open(home) {
        Ok(q) => q,
        Err(e) => return (REFUSED, format!("That request could not be read: {e:#}.")),
    };
    let found = match questions.find_ref(r) {
        Ok(found) => found,
        Err(e) => return (REFUSED, format!("That request could not be read: {e:#}.")),
    };
    let Some((q, settled)) = found else {
        return (REFUSED, "There is no such request.".to_string());
    };
    if &q.human != person {
        return (REFUSED, "That request is not yours to decide.".to_string());
    }
    // **A new agent is made only in the New agent flow** (Yuki, 2026-10-06),
    // which names it; its Don't create it is the person's no, and the only
    // one now that chat is gone (#840 PR 3).
    if matches!(q.what, What::Create(_)) && allow {
        return (
            REFUSED,
            "A new agent is made in the New agent flow, not here.".to_string(),
        );
    }
    if !settled && !questions.open_to(&q, person).unwrap_or(false) {
        return (
            REFUSED,
            "That request is no longer waiting for an answer.".to_string(),
        );
    }
    // **No yes for a paste without its key** (t13936): a card from before
    // #2154 draws a paste's request as any other change, with Allow, and its
    // yes carries no key. Taken, that yes found nothing when it ran, and the
    // agent's row failed; refused here, nothing is recorded and the request
    // still waits for the key.
    if !settled && allow && sealed.is_none() && asks_a_paste(&q.what) {
        return (REFUSED, NO_KEY_PASTED.to_string());
    }
    if !settled {
        let key = vilago_core::InstanceKey {
            human: q.human.clone(),
            agent: q.asked_by.clone(),
        };
        // **Send sends exactly what is on the screen** (#2019): their edited
        // text replaces the draft's, under the store's lock and before the
        // yes is recorded, so the yes carries out that text. Only on a yes,
        // only for a reply, only the text; one that can't go stops the answer
        // and nothing is sent.
        let mut cur = q.clone();
        if let (true, Some(text), vilago_core::proposals::What::Act(_)) = (allow, edit, &q.what) {
            match vilago_core::OwnerActions::open(home)
                .and_then(|s| s.edit_reply_text(q.seq, person, text))
            {
                Ok(()) => {
                    if let Ok(Some((fresh, _))) = questions.find_ref(r) {
                        cur = fresh;
                    }
                }
                Err(e) => {
                    return (
                        REFUSED,
                        format!("That text can't be sent, so nothing was: {e:#}."),
                    )
                }
            }
        }
        // **The pasted key, sealed, before the yes** (#1981), which takes
        // it: a paste's yes without one isn't taken.
        if let (true, Some(sub), What::Act(vilago_core::actions::Action::ConnectionChange(c))) =
            (allow, sealed, &q.what)
        {
            if let Err(e) = crate::held::keep_sealed(home, c, sub) {
                return (
                    REFUSED,
                    format!("That key can't be kept, so nothing was: {e:#}."),
                );
            }
        }
        match crate::questions::decided_with(home, st, &key, &cur, allow, switch) {
            Ok((said, true)) => return (if allow { ALLOWED } else { NOT_ALLOWED }, said),
            // Settled by something else in between: said as below.
            Ok((_, false)) => {}
            Err(e) => return (REFUSED, format!("{e:#}.")),
        }
    }
    match questions.settled_how(&q) {
        Ok(Some(vilago_core::proposals::Settled::Allowed)) => {
            (ALLOWED, "That was already decided: allowed.".to_string())
        }
        Ok(Some(vilago_core::proposals::Settled::NotAllowed)) => (
            NOT_ALLOWED,
            "That was already decided: not allowed.".to_string(),
        ),
        Ok(Some(vilago_core::proposals::Settled::Because(why))) => {
            ("settled", format!("That was already settled: {why}."))
        }
        Ok(None) => (REFUSED, "That was not taken; it still waits.".to_string()),
        Err(e) => (REFUSED, format!("That request could not be read: {e:#}.")),
    }
}

#[cfg(test)]
mod a_key_to_paste {
    use super::*;
    use vilago_core::actions::{Action, ConnectionChange, PasteHandoff, PasteOf};

    fn yuki() -> vilago_core::HumanId {
        vilago_core::HumanId("yuki".into())
    }

    /// A held PATCH to a Pages project, asking for a key to paste or not.
    fn change(paste: bool) -> ConnectionChange {
        ConnectionChange {
            by: vilago_core::InstanceKey::new("yuki", "j1"),
            connection: "pages".into(),
            method: "PATCH".into(),
            host: "api.cloudflare.com".into(),
            port: 443,
            path: "/client/v4/accounts/a/pages/projects/p".into(),
            query: None,
            content_type: Some("application/json".into()),
            body_sha256: "ab".repeat(32),
            body_start: "{\"value\":\"vilago-paste:PASTE_TRY\"}".into(),
            body_len: None,
            files: None,
            keyless: false,
            task: None,
            operation: None,
            store: None,
            paste: paste.then(|| PasteOf {
                name: "PASTE_TRY".into(),
                places: vec!["value".into()],
                listed: false,
                names: vec![],
                target: None,
                money: false,
                handoff: Some(PasteHandoff {
                    handoff: "45c48cf84ac6ef1060d4eabb7ee1a3c5".into(),
                    identity_pk: "identity".into(),
                    handoff_pk: "handoff".into(),
                    expires_at: u64::MAX,
                    handoff_sig: "sig".into(),
                }),
            }),
        }
    }

    /// Asked of yuki, on his seat card: the request's reference.
    fn ask(home: &Path, c: ConnectionChange) -> String {
        let store = vilago_core::OwnerActions::open(home).unwrap();
        let p = store
            .propose_as(
                &yuki(),
                &vilago_core::AgentId("j1".into()),
                &vilago_core::ConvId("seat".into()),
                &vilago_core::TurnId::generated("t"),
                Action::ConnectionChange(c),
                false,
            )
            .unwrap();
        store.asked(p.seq, 41).unwrap();
        format!("actions:{}", p.seq)
    }

    fn decide(home: &Path, r: &str, allow: bool) -> (&'static str, String) {
        decide_from_card_with(
            home,
            &crate::state::State::default(),
            &yuki(),
            r,
            allow,
            crate::held::Switch::Off,
            None,
        )
    }

    /// **A paste's yes with no key is refused, and the request still waits**
    /// (t13936): Yuki's Tasks card from before #2154 showed the paste as a
    /// change with Allow, twice; each yes was taken, found no key, and failed
    /// the agent's row. Now nothing is recorded, the card is told where to
    /// paste, and a no is taken as ever.
    #[test]
    fn a_yes_without_the_pasted_key_is_refused_and_the_request_still_waits() {
        let home = vilago_core::test_support::scratch("paste-bare-yes");
        let r = ask(&home, change(true));
        let (outcome, said) = decide(&home, &r, true);
        assert_eq!(outcome, REFUSED, "{said}");
        assert!(
            said.contains("still waits") && said.contains("paste the key"),
            "{said}"
        );
        let store = vilago_core::OwnerActions::open(&home).unwrap();
        assert!(store.pending().unwrap().is_empty(), "no yes to carry out");
        assert_eq!(store.waiting_all().unwrap().len(), 1, "it still waits");
        assert_eq!(decide(&home, &r, false).0, NOT_ALLOWED);
    }

    /// **A change that asks for no key is allowed as before.**
    #[test]
    fn a_change_with_no_paste_is_allowed_as_before() {
        let home = vilago_core::test_support::scratch("paste-plain-yes");
        let r = ask(&home, change(false));
        let (outcome, said) = decide(&home, &r, true);
        assert_eq!(outcome, ALLOWED, "{said}");
    }

    /// **Its row says it's a paste** (t13936), and any other change's says
    /// what it said.
    #[test]
    fn a_paste_says_so_in_its_title() {
        let q = |c| vilago_core::proposals::Proposal {
            seq: 12,
            human: yuki(),
            asked_by: vilago_core::AgentId("j1".into()),
            conv: vilago_core::ConvId("seat".into()),
            at: 1,
            confirm: false,
            reason: None,
            what: What::Act(Action::ConnectionChange(c)),
        };
        assert_eq!(
            approval_title(&q(change(true))),
            "paste a key to store in pages"
        );
        assert_eq!(
            approval_title(&q(change(false))),
            "send a change through pages"
        );
    }
}

#[cfg(test)]
mod a_nudge {
    use super::*;

    /// **A nudge before anyone waits is not lost** (deploy's review of #894,
    /// P3): a decision taken while the loop is busy elsewhere still runs the
    /// executors the next time it looks.
    #[tokio::test]
    async fn a_nudge_sent_before_the_loop_waits_is_kept() {
        nudge();
        tokio::time::timeout(std::time::Duration::from_secs(1), nudged())
            .await
            .expect("the permit was kept");
    }
}

#[cfg(test)]
mod the_line_limit {
    use super::*;

    /// **What is within 2 s is the test's to say** (#987): the line limit
    /// reads the clock a test holds, not the machine's, so 2.1 s of a loaded
    /// gate between two lines does not make room the test said was not
    /// there. Only moving the held clock on does.
    #[test]
    fn a_held_clock_is_the_one_it_reads() {
        let home = Path::new("/the-line-limit");
        let key = vilago_core::InstanceKey::new("yuki", "j1");
        hold_line_clock(home);
        line_posted(home, &key);
        std::thread::sleep(std::time::Duration::from_millis(2100));
        assert!(!line_room(home, &key), "the machine's 2.1 s made room");
        advance_line_clock(home, std::time::Duration::from_millis(1999));
        assert!(!line_room(home, &key), "room before 2 s");
        advance_line_clock(home, std::time::Duration::from_millis(1));
        assert!(line_room(home, &key), "no room 2 s on");
    }
}

#[cfg(test)]
mod the_row {
    use super::*;
    use crate::hermetic::Install;
    use vilago_core::ConvId;

    fn q(what: vilago_core::proposals::What) -> vilago_core::proposals::Question {
        vilago_core::proposals::Proposal {
            seq: 12,
            human: vilago_core::HumanId("yuki".into()),
            asked_by: vilago_core::AgentId("j1".into()),
            conv: ConvId("crew".into()),
            at: 1,
            confirm: false,
            reason: None,
            what,
        }
    }

    #[test]
    fn each_kind_has_a_title_and_a_reference() {
        use vilago_core::proposals::What;
        let install = q(What::Install(vilago_core::installs::Install {
            tool: "ripgrep".into(),
            version: "15.1.0".into(),
            spec: "aqua:BurntSushi/ripgrep".into(),
            task: None,
            remove: false,
        }));
        assert_eq!(approval_title(&install), "install ripgrep");
        assert_eq!(approval_ref(&install), "installs:12");
        let invite = q(What::Invite(vilago_core::invites::Invite {
            name: "Mia".into(),
            labelled: false,
        }));
        assert_eq!(approval_title(&invite), "invite Mia");
        assert_eq!(approval_ref(&invite), "invites:12");
        // **One that asks no name** (#982 minors): never by its label.
        let someone = q(What::Invite(vilago_core::invites::Invite {
            name: "Invitee".into(),
            labelled: true,
        }));
        assert_eq!(approval_title(&someone), "invite someone");
        assert_eq!(pointer_of(&someone), "invites:12");
        let edit = q(What::Edit(vilago_core::edits::Changes {
            role: Some("tester".into()),
            ..Default::default()
        }));
        assert!(
            approval_title(&edit).starts_with("change j1's "),
            "{}",
            approval_title(&edit)
        );
        assert_eq!(approval_ref(&edit), "edits:12");
    }

    /// **One row per request** (#840): the row is raised before its question
    /// is posted, so a post that failed raises nothing new when it is asked
    /// again.
    #[test]
    fn a_row_is_raised_once_per_request() {
        let home = vilago_core::test_support::scratch("approval-once");
        let install = q(What::Install(vilago_core::installs::Install {
            tool: "ripgrep".into(),
            version: "15.1.0".into(),
            spec: "aqua:BurntSushi/ripgrep".into(),
            task: None,
            remove: false,
        }));
        let first = raise_row(&home, &install).unwrap().unwrap();
        assert_eq!(raise_row(&home, &install).unwrap().unwrap(), first);
        assert_eq!(
            vilago_core::Tasks::open(&home)
                .unwrap()
                .rows()
                .unwrap()
                .len(),
            1
        );
    }

    /// **A new agent is never an approval** (Yuki, 2026-10-06): it is the
    /// New agent flow, so no row, whoever asked and wherever.
    #[test]
    fn a_new_agent_raises_no_row() {
        let home = vilago_core::test_support::scratch("approval-create");
        let create = q(What::Create(vilago_core::provision::Create {
            kind: vilago_core::AgentKind::Agent,
            purpose: "a tester".into(),
            room: false,
            persona: Default::default(),
            provider: None,
            model: None,
            job: None,
            card: None,
            request: None,
            row: None,
        }));
        assert!(raise_row(&home, &create).unwrap().is_none());
        assert!(vilago_core::Tasks::open(&home)
            .unwrap()
            .rows()
            .unwrap()
            .is_empty());
    }

    /// **An envoy's request is named as one** (#971 PR 3a): its title, and
    /// the question its person reads.
    #[test]
    fn an_envoys_request_is_named_as_one() {
        let home = vilago_core::test_support::scratch("approval-envoy");
        let create = |kind| {
            q(What::Create(vilago_core::provision::Create {
                kind,
                purpose: "greeting visitors".into(),
                room: false,
                persona: Default::default(),
                provider: Some("claude".into()),
                model: None,
                job: None,
                card: None,
                request: None,
                row: None,
            }))
        };
        let envoy = create(vilago_core::AgentKind::Envoy);
        assert_eq!(approval_title(&envoy), "make a new envoy");
        assert_eq!(
            approval_title(&create(vilago_core::AgentKind::Agent)),
            "make a new agent"
        );
        let st = crate::state::State::default();
        let text = crate::questions::question_text(&home, &st, &envoy);
        assert!(text.contains("asks to create a new envoy"), "{text}");
    }

    /// **A join is asked for by the agent that made the group** (#840; the
    /// final review): its row is posted by that agent, so the agent being
    /// added -- whose person decides -- cannot withdraw it for them.
    #[test]
    fn a_join_is_posted_by_the_agent_that_made_the_group() {
        let home = vilago_core::test_support::scratch("approval-join");
        let by = vilago_core::InstanceKey::new("mia", "m3");
        let join = q(What::Join(vilago_core::groupjoins::Join {
            grpid: "g1".into(),
            name: "bake sale".into(),
            by: by.clone(),
            members: Vec::new(),
        }));
        let id = raise_row(&home, &join).unwrap().unwrap();
        let row = vilago_core::Tasks::open(&home)
            .unwrap()
            .row(&id)
            .unwrap()
            .unwrap();
        assert_eq!(row.poster, Some(vilago_core::Party::Agent { instance: by }));
    }

    /// **A row's title says what kind of thing is asked, not what it says**
    /// (#840; 2b's final review): the title is the room's line and the
    /// group's card, and a mail's recipients and subject are for its person
    /// alone, on screen A. A group's name is one line.
    #[test]
    fn a_title_keeps_a_mail_to_its_person_and_a_name_to_one_line() {
        let mail = q(What::Act(vilago_core::actions::Action::MailSend(
            vilago_core::actions::MailSend {
                to: vec!["recruiter@example.com".into()],
                cc: Vec::new(),
                subject: "My resignation".into(),
                body: "I quit.".into(),
                from: None,
                from_kind: None,
                reply: None,
            },
        )));
        assert_eq!(approval_title(&mail), "send a mail");
        // **Bluesky's** (#892 PR 3a): the kind, not the text.
        let post = q(What::Act(vilago_core::actions::Action::BlueskyPost(
            vilago_core::actions::BlueskyPost {
                text: "My secret plans".into(),
                reply_to: None,
                quote: None,
                ready: None,
                rkey: None,
                images: vec![],
            },
        )));
        assert_eq!(approval_title(&post), "post on Bluesky");
        let repost = q(What::Act(vilago_core::actions::Action::BlueskyReact(
            vilago_core::actions::BlueskyReact {
                post: "x".into(),
                react: vilago_core::actions::ReactKind::Repost,
                ready: None,
                rkey: None,
            },
        )));
        assert_eq!(approval_title(&repost), "repost on Bluesky");
        let dm = q(What::Act(vilago_core::actions::Action::BlueskyMessage(
            vilago_core::actions::BlueskyMessage {
                to: "bob.bsky.social".into(),
                text: "hi".into(),
                quote: None,
                ready: None,
            },
        )));
        assert_eq!(approval_title(&dm), "send a Bluesky message");
        let join = q(What::Join(vilago_core::groupjoins::Join {
            grpid: "g1".into(),
            name: "bake\nsale".into(),
            by: vilago_core::InstanceKey::new("yuki", "a1"),
            members: Vec::new(),
        }));
        assert_eq!(approval_title(&join), "add j1 to bake sale");
    }

    async fn an_install(i: &Install, conv: &ConvId, confirm: bool) -> u64 {
        let (inst, _) = i.agent("a1");
        vilago_core::Installs::open(&i.home)
            .unwrap()
            .propose_for_as(
                &inst.human,
                &inst.agent,
                conv,
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
                None,
                confirm,
            )
            .unwrap()
            .seq
    }

    fn last_asked(i: &Install) -> serde_json::Value {
        let file = vilago_core::Installs::open(&i.home)
            .unwrap()
            .proposals()
            .path()
            .to_path_buf();
        let text = std::fs::read_to_string(file).unwrap();
        let line = text
            .lines()
            .rfind(|l| l.contains("\"asked\""))
            .expect("an asked line");
        serde_json::from_str(line).unwrap()
    }

    /// **An approval raises its row when it is put** (#840), and the row is
    /// named on its `Asked` line, with no chat message (PR 3).
    #[tokio::test(flavor = "multi_thread")]
    async fn an_approval_raises_its_row_named_on_its_asked_line() {
        let i = Install::new("approval-row", &[("yuki", &["a1"])]).await;
        let crew = ConvId("crew".into());
        let seq = an_install(&i, &crew, false).await;
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let asked = last_asked(&i);
        assert_eq!(asked["msg"], 0, "no chat message: {asked}");
        let row = vilago_core::TaskId(asked["row"].as_str().expect("a row").into());
        let r = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .row(&row)
            .unwrap()
            .expect("the row");
        assert_eq!(
            r.approval.as_deref(),
            Some(format!("installs:{seq}").as_str())
        );
        assert_eq!(
            r.addressee,
            vilago_core::Party::Human {
                human: vilago_core::HumanId("yuki".into())
            }
        );
        assert_eq!(r.origin, crew);
        assert_eq!(r.state, vilago_core::State::Open);
        assert_eq!(r.title.as_deref(), Some("install ripgrep"));
    }

    /// **A confirmation raises no row** (#840, LLD §1): the person asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_confirmation_raises_no_row() {
        let i = Install::new("approval-confirm", &[("yuki", &["a1"])]).await;
        an_install(&i, &ConvId("crew".into()), true).await;
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert!(last_asked(&i).get("row").is_none(), "{}", last_asked(&i));
        assert!(vilago_core::Tasks::open(&i.home)
            .unwrap()
            .rows()
            .unwrap()
            .iter()
            .all(|r| r.approval.is_none()));
    }
}

#[cfg(test)]
pub(crate) mod deciding {
    use crate::hermetic::Install;
    use crate::keycard::end_to_end::{a_nonce, on_seat, seat_card};
    use vilago_core::{ConvId, State, TaskAct, TaskId};

    /// `agent` asks for an install from "crew", which is put to its person
    /// with a row beside the question; their seat card is sent. The request's
    /// reference and the row.
    pub(crate) async fn asked(i: &Install, agent: &str) -> (String, TaskId) {
        let (inst, _) = i.agent(agent);
        let p = vilago_core::Installs::open(&i.home)
            .unwrap()
            .propose_for_as(
                &inst.human,
                &inst.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
                None,
                false,
            )
            .unwrap();
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        let row = vilago_core::Installs::open(&i.home)
            .unwrap()
            .proposals()
            .row_of(p.seq)
            .unwrap()
            .expect("a row beside the question");
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &inst.key(), &[])
            .await
            .unwrap();
        i.deliver().await;
        (format!("installs:{}", p.seq), TaskId(row))
    }

    /// Every `approval.result` on the card that is `msg` on `account`.
    pub(crate) async fn answers(i: &Install, account: u32, msg: u32) -> Vec<serde_json::Value> {
        let raw = i.accounts[&account]
            .get_webxdc_status_updates(
                crate::dc::MsgId::new(msg),
                deltachat::webxdc::StatusUpdateSerial::new(0),
            )
            .await
            .unwrap();
        serde_json::from_str::<Vec<serde_json::Value>>(&raw)
            .unwrap()
            .into_iter()
            .map(|u| crate::cards::unsigned(u["payload"].clone()))
            .filter(|p| p["kind"] == "approval.result")
            .collect()
    }

    /// Every payload on the card that is `msg` on `account` whose `kind` --
    /// or, for facts, `type` -- is `kind`.
    pub(crate) async fn answers_of_kind(
        i: &Install,
        account: u32,
        msg: u32,
        kind: &str,
    ) -> Vec<serde_json::Value> {
        let raw = i.accounts[&account]
            .get_webxdc_status_updates(
                crate::dc::MsgId::new(msg),
                deltachat::webxdc::StatusUpdateSerial::new(0),
            )
            .await
            .unwrap();
        serde_json::from_str::<Vec<serde_json::Value>>(&raw)
            .unwrap()
            .into_iter()
            .map(|u| crate::cards::unsigned(u["payload"].clone()))
            .filter(|p| p["kind"] == kind || p["type"] == kind)
            .collect()
    }

    /// `person` taps Allow (or Don't allow) for `r` on the card that is
    /// `msg` on `account`; what the card was answered, or null.
    pub(crate) async fn tap_on(
        i: &Install,
        account: u32,
        msg: u32,
        r: &str,
        allow: bool,
    ) -> serde_json::Value {
        let request = a_nonce();
        sent(
            i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "approval.decide", "request": request,
                               "ref": r, "allow": allow}),
        )
        .await
    }

    /// `payload` sent from the card that is `msg` on `account`; the last
    /// answer to its request, or null.
    pub(crate) async fn sent(
        i: &Install,
        account: u32,
        msg: u32,
        payload: serde_json::Value,
    ) -> serde_json::Value {
        let request = payload["request"].clone();
        on_seat(i, account, msg, payload).await;
        answers(i, account, msg)
            .await
            .into_iter()
            .rfind(|p| p["request"] == request)
            .unwrap_or(serde_json::Value::Null)
    }

    /// `person` sends `fields` as an `approval.decide` from their seat card,
    /// with a fresh request; what it was answered.
    pub(crate) async fn tap_with(
        i: &Install,
        person: &str,
        fields: serde_json::Value,
    ) -> serde_json::Value {
        let (account, msg) = seat_card(i, person);
        let mut p = serde_json::json!({"v": 1, "kind": "approval.decide", "request": a_nonce()});
        for (k, v) in fields.as_object().unwrap() {
            p[k] = v.clone();
        }
        sent(i, account, msg, p).await
    }

    pub(crate) async fn tap(i: &Install, person: &str, r: &str, allow: bool) -> serde_json::Value {
        let (account, msg) = seat_card(i, person);
        tap_on(i, account, msg, r, allow).await
    }

    fn waiting(i: &Install) -> usize {
        vilago_core::Installs::open(&i.home)
            .unwrap()
            .waiting_all()
            .unwrap()
            .len()
    }

    fn row(i: &Install, id: &TaskId) -> vilago_core::Row {
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .row(id)
            .unwrap()
            .expect("the row")
    }

    /// Every close of row `id`: whether it was a decision, and its note.
    fn closes(i: &Install, id: &TaskId) -> Vec<(bool, Option<String>)> {
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .all()
            .unwrap()
            .into_iter()
            .filter(|t| &t.id == id)
            .filter_map(|t| match t.act {
                TaskAct::Closed { decided, note, .. } => Some((decided, note)),
                _ => None,
            })
            .collect()
    }

    /// **Allow, from the person's own seat card** (#840): the request is
    /// answered as a `1` would answer it, and its row is closed as decided.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tap_on_the_seat_allows_the_request_and_closes_its_row() {
        let i = Install::new("decide-allow", &[("yuki", &["a1"])]).await;
        let (r, id) = asked(&i, "a1").await;
        let said = tap(&i, "yuki", &r, true).await;
        assert_eq!(said["outcome"], "allowed", "{said}");
        assert_eq!(said["ref"], r.as_str());
        assert!(
            said["said"]
                .as_str()
                .unwrap()
                .contains("Installing ripgrep"),
            "{said}"
        );
        assert_eq!(waiting(&i), 0, "answered");
        assert_eq!(row(&i, &id).state, State::Closed);
        assert_eq!(closes(&i, &id), vec![(true, Some("allowed".to_string()))]);
    }

    /// **A seat handler's failure doesn't drop the Allow in its batch**
    /// (#1531, B8): the handler before approvals' fails on this card's batch.
    /// The cursor is past the batch by then, so Allow is answered all the
    /// same, and its row closed, rather than lost for good.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_seat_handler_error_does_not_drop_approval_taps() {
        async fn bounded<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
            tokio::time::timeout(std::time::Duration::from_secs(120), f)
                .await
                .unwrap_or_else(|_| panic!("{what} took more than two minutes"))
        }
        let i = bounded(
            "an install",
            Install::new("decide-after-a-failure", &[("yuki", &["a1"])]),
        )
        .await;
        let (r, id) = bounded("the request", asked(&i, "a1")).await;
        crate::board::seat_handler_fails(&i.home)
            .lock()
            .unwrap()
            .insert(i.home.clone());
        let said = bounded("the tap", tap(&i, "yuki", &r, true)).await;
        crate::board::seat_handler_fails(&i.home)
            .lock()
            .unwrap()
            .remove(&i.home);
        assert_eq!(said["outcome"], "allowed", "{said}");
        assert_eq!(row(&i, &id).state, State::Closed);
    }

    /// **Fresh facts with the answer** (LLD §3.5): the row the tap closed is
    /// closed on the card, and offers no buttons.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_answer_comes_with_fresh_facts() {
        let i = Install::new("decide-fresh", &[("yuki", &["a1"])]).await;
        let (r, id) = asked(&i, "a1").await;
        let (account, msg) = seat_card(&i, "yuki");
        assert_eq!(tap(&i, "yuki", &r, true).await["outcome"], "allowed");
        let facts = answers_of_kind(&i, account, msg, "facts")
            .await
            .pop()
            .expect("facts");
        let row = facts["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == id.0.as_str())
            .unwrap_or_else(|| panic!("{facts}"))
            .clone();
        assert_eq!(row["state"], "closed", "{row}");
        assert_eq!(row["approval"]["decide"], false, "{row}");
    }

    /// **The answer is the wire format's** (#840,
    /// docs/approval-wire-format.md): the doc's act, with its request and ref
    /// in place, is taken, and what comes back has exactly the doc's fields.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_act_and_the_answer_are_the_wire_formats() {
        let doc = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/approval-wire-format.md"),
        )
        .unwrap();
        let example = |name: &str| -> serde_json::Value {
            let at = doc.find(&format!("```json example={name}\n")).expect(name);
            let body = &doc[at..].split_once('\n').unwrap().1;
            serde_json::from_str(&body[..body.find("```").unwrap()]).unwrap()
        };
        let i = Install::new("decide-wire", &[("yuki", &["a1"])]).await;
        let (r, _) = asked(&i, "a1").await;
        let (account, msg) = seat_card(&i, "yuki");
        let mut act = example("decide");
        act["request"] = a_nonce().into();
        act["ref"] = r.clone().into();
        let said = sent(&i, account, msg, act).await;
        assert_eq!(said["outcome"], "allowed", "{said}");
        let keys = |v: &serde_json::Value| -> Vec<String> {
            let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        assert_eq!(keys(&said), keys(&example("result-allowed")));
    }

    /// a1's install from `conv`, put to Yuki by `ask_questions` alone, and the
    /// facts it left on Yuki's seat card: read as posted, with no refresh in
    /// between.
    async fn posted_after_asking(
        i: &Install,
        conv: ConvId,
        confirm: bool,
    ) -> (u64, serde_json::Value) {
        let (inst, _) = i.agent("a1");
        let seq = vilago_core::Installs::open(&i.home)
            .unwrap()
            .propose_for_as(
                &inst.human,
                &inst.agent,
                &conv,
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
                None,
                confirm,
            )
            .unwrap()
            .seq;
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let (account, msg) = seat_card(i, "yuki");
        let facts = answers_of_kind(i, account, msg, "facts")
            .await
            .pop()
            .expect("facts on the seat card");
        (seq, facts)
    }

    /// **The question goes out with its buttons** (#840; 2c's final review):
    /// `ask_questions` refreshes the seat card once the question is recorded
    /// as asked. Before, the card's last facts were sent before that, when
    /// nothing was open to an answer yet, so the row had no Allow until
    /// something else refreshed the card.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_approval_is_posted_with_its_buttons() {
        let i = Install::new("ask-refresh-approval", &[("yuki", &["a1"])]).await;
        let (seq, facts) = posted_after_asking(&i, ConvId("crew".into()), false).await;
        let row = facts["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["approval"]["ref"] == format!("installs:{seq}").as_str())
            .unwrap_or_else(|| panic!("no row in {facts}"))
            .clone();
        assert_eq!(row["approval"]["decide"], true, "{row}");
    }

    /// **And a confirmation with its screen** (the same): the Confirm screen
    /// its line opens finds it in the facts.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_confirmation_is_posted_with_its_screen() {
        let i = Install::new("ask-refresh-confirm", &[("yuki", &["a1"])]).await;
        let seat = crate::rooms::seat_of(&i.st.registry, &i.agent("a1").0.key()).unwrap();
        let (seq, facts) = posted_after_asking(&i, seat, true).await;
        assert_eq!(
            facts["confirms"][0]["ref"],
            format!("installs:{seq}"),
            "{facts}"
        );
    }

    /// **And a new agent with what its flow is filled in from** (2c's final
    /// review): read as `ask_questions` posted it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_agent_is_posted_with_its_flow() {
        let i = Install::new("ask-refresh-create", &[("yuki", &["a1"])]).await;
        let (inst, _) = i.agent("a1");
        let p = vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .propose(
                &inst.human,
                &inst.agent,
                &ConvId("crew".into()),
                "a tester",
                false,
                Default::default(),
                &vilago_core::TurnId::message("ask@x"),
                None,
                None,
            )
            .unwrap();
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let (account, msg) = seat_card(&i, "yuki");
        let facts = answers_of_kind(&i, account, msg, "facts")
            .await
            .pop()
            .expect("facts on the seat card");
        assert_eq!(
            facts["creates"][0]["ref"],
            format!("provision:{}", p.seq),
            "{facts}"
        );
    }

    /// **Don't allow closes the row as decided, never `Declined`** (LLD 3.2):
    /// a declined row reads as "the addressee would not", and here the
    /// addressee did decide.
    #[tokio::test(flavor = "multi_thread")]
    async fn dont_allow_closes_the_row_as_decided_not_declined() {
        let i = Install::new("decide-no", &[("yuki", &["a1"])]).await;
        let (r, id) = asked(&i, "a1").await;
        assert_eq!(tap(&i, "yuki", &r, false).await["outcome"], "not allowed");
        assert_eq!(waiting(&i), 0);
        assert_eq!(row(&i, &id).state, State::Closed);
        assert_eq!(
            closes(&i, &id),
            vec![(true, Some("not allowed".to_string()))]
        );
    }

    /// **Two taps, one decision**: the second -- another device, say -- is
    /// told what was decided, and the row is closed once.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_taps_apply_once() {
        let i = Install::new("decide-twice", &[("yuki", &["a1"])]).await;
        let (r, id) = asked(&i, "a1").await;
        assert_eq!(tap(&i, "yuki", &r, true).await["outcome"], "allowed");
        let again = tap(&i, "yuki", &r, false).await;
        assert_eq!(again["outcome"], "allowed", "{again}");
        assert!(
            again["said"].as_str().unwrap().contains("already"),
            "{again}"
        );
        assert_eq!(closes(&i, &id).len(), 1);
    }

    /// **The same tap twice is answered alike** (LLD 3.5: `request` dedupes
    /// a repeated tap): a card that sent it again, or got it delivered
    /// twice, reads the same outcome, and nothing is applied twice.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_same_tap_twice_is_answered_alike_and_applied_once() {
        let i = Install::new("decide-same", &[("yuki", &["a1"])]).await;
        let (r, id) = asked(&i, "a1").await;
        let (account, msg) = seat_card(&i, "yuki");
        let tap = serde_json::json!({"v": 1, "kind": "approval.decide", "request": a_nonce(),
                                     "ref": r, "allow": true});
        let first = sent(&i, account, msg, tap.clone()).await;
        let second = sent(&i, account, msg, tap).await;
        assert_eq!(first["outcome"], "allowed", "{first}");
        assert_eq!(second["outcome"], "allowed", "{second}");
        assert_eq!(closes(&i, &id).len(), 1);
    }

    /// **An approval that crosses a close isn't written over it** (#1626;
    /// #1529, B7, for the harness's writers): the row beside Yuki's request
    /// is closed elsewhere before his Allow is written. The harness's write
    /// asks under the store's lock, so the row keeps the close it has.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_approval_that_crosses_a_close_is_not_written_over_it() {
        let i = Install::new("decide-crosses", &[("yuki", &["a1"])]).await;
        let (r, id) = asked(&i, "a1").await;
        let t = vilago_core::Tasks::open(&i.home).unwrap();
        let at = t.row(&id).unwrap().unwrap().origin;
        let yuki = vilago_core::Party::Human {
            human: vilago_core::HumanId("yuki".into()),
        };
        let elsewhere = TaskAct::Closed {
            note: Some("closed elsewhere".into()),
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        };
        t.append(&id, &at, Some(yuki), elsewhere).unwrap();
        let said = tap(&i, "yuki", &r, true).await;
        assert_eq!(
            closes(&i, &id),
            vec![(false, Some("closed elsewhere".to_string()))],
            "{said}"
        );
    }

    /// **A decision closes the row**, and a tap after it decides nothing: it
    /// is told what was decided.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_decision_closes_the_row_and_a_later_tap_is_told_so() {
        let i = Install::new("decide-after-chat", &[("yuki", &["a1"])]).await;
        let (r, id) = asked(&i, "a1").await;
        let (inst, _) = i.agent("a1");
        let q = vilago_core::Questions::open(&i.home)
            .unwrap()
            .waiting(&inst.agent)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
            .proposal;
        crate::questions::decided(&i.home, &i.st, &inst.key(), &q, true, false).unwrap();
        assert_eq!(closes(&i, &id), vec![(true, Some("allowed".to_string()))]);
        assert_eq!(tap(&i, "yuki", &r, false).await["outcome"], "allowed");
        assert_eq!(closes(&i, &id).len(), 1);
    }

    /// **Only its own person decides it**: Mia's request named from Yuki's
    /// seat is refused, and nothing is recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tap_naming_another_persons_request_is_refused() {
        let i = Install::new("decide-other", &[("yuki", &["a1"]), ("mia", &["m1"])]).await;
        crate::board::refresh_seat_card(
            &i.home,
            &i.accounts,
            &i.st.registry,
            &i.agent("a1").0.key(),
            &[],
        )
        .await
        .unwrap();
        let (r, id) = asked(&i, "m1").await;
        let said = tap(&i, "yuki", &r, true).await;
        assert_eq!(said["outcome"], "refused", "{said}");
        assert_eq!(waiting(&i), 1, "Mia's request still waits");
        assert_eq!(row(&i, &id).state, State::Open);
    }

    /// **One facts update on the seat card per request put** (#840 cleanup),
    /// and it is the one that makes it decidable: the line goes on the card
    /// as it is, and the facts once the request is recorded as put. Before,
    /// a refresh with the line sent the new row once undecidable, then again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_put_sends_its_seat_one_facts_update_that_offers_it() {
        let i = Install::new("one-update", &[("yuki", &["a1"])]).await;
        let (inst, _) = i.agent("a1");
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &inst.key(), &[])
            .await
            .unwrap();
        i.deliver().await;
        let (account, msg) = seat_card(&i, "yuki");
        let before = answers_of_kind(&i, account, msg, "facts").await.len();
        // An approval, asked in a group: its row's line is on the seat.
        let p = vilago_core::Installs::open(&i.home)
            .unwrap()
            .propose_for_as(
                &inst.human,
                &inst.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
                None,
                false,
            )
            .unwrap();
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let r = format!("installs:{}", p.seq);
        // **One update that offers this request** (#1740), not one update in
        // total: the card is refreshed for other reasons too, and a refresh
        // that carries no offer of this request is not a second ask. Under
        // load, a snapshot can change between the wake pass's post and the
        // pass-end facts-only refresh, which posts again; what must stay at
        // one is the request's own offer, which `raise_row` writes once.
        let after = answers_of_kind(&i, account, msg, "facts").await;
        let offering = after
            .iter()
            .skip(before)
            .filter(|u| {
                u["rows"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|row| row["approval"]["ref"] == r.as_str()))
            })
            .count();
        assert_eq!(offering, 1, "facts updates that offer {r}");
        let last = after.last().unwrap();
        assert!(
            last["rows"].as_array().is_some_and(|rows| rows
                .iter()
                .any(
                    |row| row["approval"]["ref"] == r.as_str() && row["approval"]["decide"] == true
                )),
            "{last}"
        );
    }

    /// **A new agent is made only in the New agent flow** (Yuki, 2026-10-06),
    /// which names it: a yes naming its request is refused and nothing is
    /// made. The flow's Don't create it is the person's no, and is taken
    /// (#840 PR 3: with chat gone there is no other way to say no).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_agent_is_made_only_in_its_flow_and_declined_from_it() {
        let i = Install::new("decide-create", &[("yuki", &["a1"])]).await;
        let (inst, _) = i.agent("a1");
        let p = vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .propose(
                &inst.human,
                &inst.agent,
                &ConvId("crew".into()),
                "a tester",
                false,
                Default::default(),
                &vilago_core::TurnId::message("ask@x"),
                None,
                None,
            )
            .unwrap();
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &inst.key(), &[])
            .await
            .unwrap();
        i.deliver().await;
        let said = tap(&i, "yuki", &format!("provision:{}", p.seq), true).await;
        assert_eq!(said["outcome"], "refused", "{said}");
        assert_eq!(
            vilago_core::Provisioning::open(&i.home)
                .unwrap()
                .waiting_all()
                .unwrap()
                .len(),
            1,
            "still waiting for the New agent flow"
        );
        let said = tap(&i, "yuki", &format!("provision:{}", p.seq), false).await;
        assert_eq!(said["outcome"], "not allowed", "{said}");
        assert!(
            vilago_core::Provisioning::open(&i.home)
                .unwrap()
                .waiting_all()
                .unwrap()
                .is_empty(),
            "Yuki's no did not settle it"
        );
    }

    /// **A group's card decides nothing** (LLD 3.2): it is nobody's seat, and
    /// its updates reach every member. Not answered, nothing recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tap_from_the_groups_card_decides_nothing() {
        // **With Mia** (#1644 part 1): of only Yuki and his agent, the group is
        // his own, and its card decides as his seat does.
        let i = Install::new("decide-group", &[("yuki", &["a1"]), ("mia", &[])]).await;
        let (r, id) = asked(&i, "a1").await;
        let chat = i.group("yuki", "family", &["a1", "mia"]).await;
        i.says("yuki", chat, "hello family").await;
        i.deliver().await;
        let family = ConvId(
            deltachat::chat::Chat::load_from_db(i.person("yuki"), chat)
                .await
                .unwrap()
                .grpid,
        );
        assert!(
            crate::board::refresh_board(&i.home, &i.accounts, &i.st, &family, &[])
                .await
                .unwrap()
        );
        let card = crate::board::cards(&i.home).load().by_conv[&family.slug()].clone();
        let said = tap_on(&i, card.account, card.msg, &r, true).await;
        assert!(said.is_null(), "{said}");
        assert_eq!(waiting(&i), 1);
        assert_eq!(row(&i, &id).state, State::Open);
    }
}

#[cfg(test)]
mod repair {
    use super::*;
    use crate::hermetic::Install;
    use vilago_core::{ConvId, State, TaskAct, TaskId};

    /// a1's install from "crew", asked of Yuki with a row beside it: the
    /// request's seq, the row, and the question's message.
    async fn asked(i: &Install) -> (u64, TaskId, u32) {
        let (inst, _) = i.agent("a1");
        let p = vilago_core::Installs::open(&i.home)
            .unwrap()
            .propose_for_as(
                &inst.human,
                &inst.agent,
                &ConvId("crew".into()),
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
                None,
                false,
            )
            .unwrap();
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let installs = vilago_core::Installs::open(&i.home).unwrap();
        let row = installs.proposals().row_of(p.seq).unwrap().expect("a row");
        let msg = installs
            .waiting(&inst.agent)
            .unwrap()
            .unwrap()
            .asked
            .unwrap();
        (p.seq, TaskId(row), msg)
    }

    fn tasks(i: &Install) -> vilago_core::Tasks {
        vilago_core::Tasks::open(&i.home).unwrap()
    }

    /// The closes of row `id`: whether a decision, and the note.
    fn closes(i: &Install, id: &TaskId) -> Vec<(bool, Option<String>)> {
        tasks(i)
            .all()
            .unwrap()
            .into_iter()
            .filter(|t| &t.id == id)
            .filter_map(|t| match t.act {
                TaskAct::Closed { decided, note, .. } => Some((decided, note)),
                _ => None,
            })
            .collect()
    }

    /// **A row finished while its request still waits gets a fresh one**
    /// (#840): an older build's card could close it. Raised on the same
    /// question's line, so a `1` there still answers.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_finished_row_for_a_waiting_request_gets_a_fresh_row() {
        let i = Install::new("repair-raise", &[("yuki", &["a1"])]).await;
        let (seq, old, msg) = asked(&i).await;
        tasks(&i)
            .append(
                &old,
                &ConvId("crew".into()),
                None,
                TaskAct::Closed {
                    note: Some("done".into()),
                    files: Vec::new(),
                    decided: true,
                    links: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(reconcile(&i.home).unwrap(), (1, 0));
        let installs = vilago_core::Installs::open(&i.home).unwrap();
        let new = TaskId(installs.proposals().row_of(seq).unwrap().unwrap());
        assert_ne!(new, old);
        let row = tasks(&i).row(&new).unwrap().unwrap();
        assert_eq!(row.state, State::Open);
        assert_eq!(row.approval, Some(format!("installs:{seq}")));
        assert_eq!(
            installs
                .waiting(&i.agent("a1").0.agent)
                .unwrap()
                .unwrap()
                .asked,
            Some(msg),
            "the same question"
        );
        assert_eq!(reconcile(&i.home).unwrap(), (0, 0), "and once");
    }

    /// **A request settled while its row was open closes the row** (#840):
    /// an older build's `2` answers without closing it. Closed as decided,
    /// with how.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_settled_request_closes_its_open_row() {
        let i = Install::new("repair-close", &[("yuki", &["a1"])]).await;
        let (seq, id, _) = asked(&i).await;
        vilago_core::Installs::open(&i.home)
            .unwrap()
            .answer(seq, &vilago_core::HumanId("yuki".into()), false)
            .unwrap();
        assert_eq!(reconcile(&i.home).unwrap(), (0, 1));
        assert_eq!(closes(&i, &id), vec![(true, Some(NOT_ALLOWED.to_string()))]);
        assert_eq!(reconcile(&i.home).unwrap(), (0, 0), "and once");
    }

    /// **And says why when nobody said no**: a withdrawn request's row is
    /// closed with the withdraw's reason.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_withdrawn_request_closes_its_row_with_why() {
        let i = Install::new("repair-withdrawn", &[("yuki", &["a1"])]).await;
        let (seq, id, _) = asked(&i).await;
        vilago_core::Installs::open(&i.home)
            .unwrap()
            .proposals()
            .withdraw(seq, "withdrawn by a1")
            .unwrap();
        assert_eq!(reconcile(&i.home).unwrap(), (0, 1));
        assert_eq!(tasks(&i).row(&id).unwrap().unwrap().state, State::Cancelled);
        assert!(closes(&i, &id).is_empty(), "cancelled, not decided");
    }
}

#[cfg(test)]
mod in_its_room {
    use crate::hermetic::Install;
    use vilago_core::ConvId;

    /// **An approval row brings the board into its room as any row does**
    /// (#840 PR 2b; LLD §2, "the group sees the board's own line"). In 2a it
    /// was hidden, and sending a card for it was the leak the final review
    /// found.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_approval_row_sends_the_board_into_its_room() {
        let i = Install::new("hidden-no-card", &[("yuki", &["a1"])]).await;
        let chat = i.group("yuki", "family", &["a1"]).await;
        i.says("yuki", chat, "hello family").await;
        i.deliver().await;
        let family = ConvId(
            deltachat::chat::Chat::load_from_db(i.person("yuki"), chat)
                .await
                .unwrap()
                .grpid,
        );
        let (inst, _) = i.agent("a1");
        let p = vilago_core::Installs::open(&i.home)
            .unwrap()
            .propose_for_as(
                &inst.human,
                &inst.agent,
                &family,
                &vilago_core::TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
                None,
                false,
            )
            .unwrap();
        let before = crate::board::cards(&i.home).load().by_conv.len();
        // The board's line for the new row goes out with the question, ahead
        // of it (#840: nothing may land between the question and its `1`).
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert!(
            vilago_core::Installs::open(&i.home)
                .unwrap()
                .proposals()
                .row_of(p.seq)
                .unwrap()
                .is_some(),
            "a row was raised"
        );
        i.deliver().await;
        let cards = crate::board::cards(&i.home).load();
        assert!(
            cards.by_conv.contains_key(&family.slug()),
            "the board was sent into the group"
        );
        assert!(cards.by_conv.len() > before);
    }
}

#[cfg(test)]
mod the_line {
    use crate::hermetic::Install;
    use vilago_core::{ConvId, TurnId};

    async fn lines(i: &Install, agent: &str) -> Vec<(String, String)> {
        crate::board::test_lines::open_lines_of(
            &i.home,
            &i.accounts,
            &i.st.registry,
            &i.agent(agent).0.key(),
        )
        .await
    }

    fn propose(i: &Install, conv: &ConvId, confirm: bool) -> u64 {
        let (inst, _) = i.agent("a1");
        vilago_core::Installs::open(&i.home)
            .unwrap()
            .propose_for_as(
                &inst.human,
                &inst.agent,
                conv,
                &TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
                None,
                confirm,
            )
            .unwrap()
            .seq
    }

    /// **Asked in a group, it is decided from the seat** (#840, LLD §3.3,
    /// #963): the agent's one-to-one gets "✋ a1 asks the foreman to install ripgrep ·
    /// tap to decide", which opens screen A for its row.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_approval_asked_elsewhere_gets_a_review_line_on_the_seat() {
        let i = Install::new("line-review", &[("yuki", &["a1"])]).await;
        let seq = propose(&i, &ConvId("crew".into()), false);
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let row = vilago_core::Installs::open(&i.home)
            .unwrap()
            .proposals()
            .row_of(seq)
            .unwrap()
            .unwrap();
        assert!(
            lines(&i, "a1").await.contains(&(
                "✋ a1 asks the foreman to install ripgrep · tap to decide".to_string(),
                format!("index.html#approve-{row}")
            )),
            "{:?}",
            lines(&i, "a1").await
        );
    }

    /// **Asked in the seat itself, the board's own line is the one** (LLD
    /// §3.3, P3): no second line.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_approval_asked_in_the_seat_gets_no_second_line() {
        let i = Install::new("line-seat", &[("yuki", &["a1"])]).await;
        let seat = crate::rooms::seat_of(&i.st.registry, &i.agent("a1").0.key()).unwrap();
        propose(&i, &seat, false);
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let got = lines(&i, "a1").await;
        assert!(
            !got.iter().any(|(info, _)| info.ends_with("tap to decide")),
            "{got:?}"
        );
    }

    /// **A reminder in the seat says it still waits** (#840 PR 3, #963): the
    /// row's own line there is the board's, so a bare `1` gets one of its own,
    /// which opens screen A for the row.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reminder_in_the_seat_says_still_waiting() {
        let i = Install::new("line-remind-seat", &[("yuki", &["a1"])]).await;
        let key = i.agent("a1").0.key();
        let seat = crate::rooms::seat_of(&i.st.registry, &key).unwrap();
        let seq = propose(&i, &seat, false);
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let row = vilago_core::Installs::open(&i.home)
            .unwrap()
            .proposals()
            .row_of(seq)
            .unwrap()
            .unwrap();
        assert!(crate::approvals::remind_once(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &key
        )
        .await
        .unwrap());
        let got = lines(&i, "a1").await;
        assert_eq!(
            got.last(),
            Some(&(
                "✋ Still waiting: install ripgrep · tap to decide".to_string(),
                format!("index.html#approve-{row}")
            )),
            "{got:?}"
        );
    }

    /// **What the person asked for is confirmed from its line** (LLD §3.3):
    /// "✋ Install ripgrep? You asked a1 · tap to confirm", opening the
    /// Confirm screen.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_confirmation_gets_a_confirm_line() {
        let i = Install::new("line-confirm", &[("yuki", &["a1"])]).await;
        let seat = crate::rooms::seat_of(&i.st.registry, &i.agent("a1").0.key()).unwrap();
        let seq = propose(&i, &seat, true);
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert!(
            lines(&i, "a1").await.contains(&(
                "✋ Install ripgrep? You asked a1 · tap to confirm".to_string(),
                format!("index.html#confirm-installs-{seq}")
            )),
            "{:?}",
            lines(&i, "a1").await
        );
    }

    /// **A new agent's line opens the New agent flow, filled in from it**
    /// (#840, LLD §3.3, #963): "🆕 a1 suggests a new agent · tap to open",
    /// `#new-agent~create-<seq>`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_agent_gets_a_line_that_opens_the_flow() {
        let i = Install::new("line-create", &[("yuki", &["a1"])]).await;
        let (inst, _) = i.agent("a1");
        let p = vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .propose(
                &inst.human,
                &inst.agent,
                &ConvId("crew".into()),
                "a tester",
                false,
                Default::default(),
                &TurnId::message("ask@x"),
                None,
                None,
            )
            .unwrap();
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let got = lines(&i, "a1").await;
        assert!(
            got.contains(&(
                "🆕 a1 suggests a new agent · tap to open".to_string(),
                format!("index.html#new-agent~create-{}", p.seq)
            )),
            "{got:?}"
        );
    }
}

#[cfg(test)]
mod the_past {
    use super::*;
    use vilago_core::{ConvId, State, TaskAct, TurnId};

    const DAY: u64 = 24 * 60 * 60;

    /// An install j1 asked Yuki for, put to him with its row beside it, in a
    /// home of the stores alone: its seq and row.
    fn asked_in(home: &Path) -> (u64, vilago_core::TaskId) {
        let installs = vilago_core::Installs::open(home).unwrap();
        let p = installs
            .propose(
                &vilago_core::HumanId("yuki".into()),
                &vilago_core::AgentId("j1".into()),
                &ConvId("crew".into()),
                &TurnId::message("ask@x"),
                "ripgrep",
                "15.1.0",
                "aqua:BurntSushi/ripgrep",
            )
            .unwrap();
        let q = vilago_core::Questions::open(home)
            .unwrap()
            .find_ref(&format!("installs:{}", p.seq))
            .unwrap()
            .unwrap()
            .0;
        let row = raise_row(home, &q).unwrap().unwrap();
        installs
            .proposals()
            .asked_with_row(p.seq, 41, &row.0)
            .unwrap();
        (p.seq, row)
    }

    /// **The past is settled once, at the first boot** (#840 2c, LLD §5):
    /// a request unanswered past a day is settled as lapsed and its row
    /// cancelled; one younger stays; a second boot settles nothing.
    #[test]
    fn the_past_is_settled_once_and_its_rows_cancelled() {
        let home = vilago_core::test_support::scratch("past-once");
        let (seq, row) = asked_in(&home);
        let now = vilago_core::now();
        assert_eq!(
            settle_the_past(&home, now + 3600, false)
                .unwrap()
                .to_string(),
            "nothing lapsed"
        );
        let past = settle_the_past_once(&home, now + 3 * DAY)
            .unwrap()
            .expect("the first boot");
        assert_eq!(past.to_string(), "installs: 1, approval rows cancelled: 1");
        let r = vilago_core::Tasks::open(&home)
            .unwrap()
            .row(&row)
            .unwrap()
            .unwrap();
        assert_eq!(r.state, State::Cancelled);
        assert_eq!(
            vilago_core::Installs::open(&home)
                .unwrap()
                .proposals()
                .settled_how(seq)
                .unwrap(),
            Some(vilago_core::proposals::Settled::Because(
                vilago_core::proposals::LAPSED.into()
            ))
        );
        assert!(
            settle_the_past_once(&home, now + 6 * DAY)
                .unwrap()
                .is_none(),
            "once"
        );
    }

    /// Every file and directory under `dir`: its path, size and mtime.
    fn snapshot(dir: &Path) -> Vec<(std::path::PathBuf, u64, std::time::SystemTime)> {
        let mut out = Vec::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let e = e.unwrap();
                let m = e.metadata().unwrap();
                out.push((e.path(), m.len(), m.modified().unwrap()));
                if m.is_dir() {
                    todo.push(e.path());
                }
            }
        }
        out.sort();
        out
    }

    fn read_only(dir: &Path, on: bool) {
        use std::os::unix::fs::PermissionsExt;
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let path = e.unwrap().path();
                if path.is_dir() {
                    todo.push(path.clone());
                }
                let mode = match (path.is_dir(), on) {
                    (true, true) => 0o555,
                    (true, false) => 0o755,
                    (false, true) => 0o444,
                    (false, false) => 0o644,
                };
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            }
        }
        let mode = if on { 0o555 } else { 0o755 };
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// **`vilago lapsed` reads a read-only home and changes nothing**
    /// (deploy, 2026-10-07): it is run against base's live volume mounted
    /// `:ro`, beside the running build. Every file and directory is as it
    /// was -- checked by snapshot, since a test run as root writes through a
    /// read-only mode.
    #[test]
    fn lapsed_reads_a_read_only_home_and_changes_nothing() {
        let home = vilago_core::test_support::scratch("past-read-only");
        asked_in(&home);
        std::fs::write(home.join("state.json"), "{}").unwrap();
        let before = snapshot(&home);
        read_only(&home, true);
        let said = lapsed_report(&home, vilago_core::now() + 3 * DAY);
        read_only(&home, false);
        assert_eq!(said.unwrap(), "installs: 1, approval rows cancelled: 1");
        assert_eq!(snapshot(&home), before, "nothing written");
    }

    /// **`vilago lapsed` refuses what is not a vilago home** (2c's final
    /// review): a volume mounted elsewhere would read as "nothing lapsed", a
    /// false zero; and it creates nothing.
    #[test]
    fn lapsed_refuses_what_is_not_a_home() {
        let empty = vilago_core::test_support::scratch("past-not-a-home");
        assert!(lapsed_report(&empty, vilago_core::now()).is_err());
        let missing = empty.join("nowhere");
        assert!(lapsed_report(&missing, vilago_core::now()).is_err());
        assert!(!missing.exists(), "nothing created");
    }

    /// **A request settled with a reason closes its row as cancelled** (2b's
    /// deferred minor): nobody decided it, as the live withdraw says.
    #[test]
    fn boots_repair_cancels_a_row_whose_request_nobody_decided() {
        let home = vilago_core::test_support::scratch("past-repair");
        let (seq, row) = asked_in(&home);
        vilago_core::Installs::open(&home)
            .unwrap()
            .proposals()
            .withdraw(seq, "withdrawn by j1")
            .unwrap();
        assert_eq!(reconcile(&home).unwrap(), (0, 1));
        let r = vilago_core::Tasks::open(&home)
            .unwrap()
            .row(&row)
            .unwrap()
            .unwrap();
        assert_eq!(r.state, State::Cancelled);
        assert!(
            vilago_core::Tasks::open(&home)
                .unwrap()
                .all()
                .unwrap()
                .iter()
                .any(|t| t.id == row
                    && matches!(&t.act, TaskAct::Cancelled { note: Some(n), .. } if n == "withdrawn by j1")),
            "with why"
        );
    }
}

/// **The state table and the harness's own writers** (#1626): each move the
/// five writers make, in each state it is written in, against
/// [`vilago_core::State::allows`] and what `Tasks::apply_as_harness` asks.
#[cfg(test)]
mod the_state_table_and_the_harness {
    use vilago_core::{Action, ConvId, InstanceKey, Party, Pointer, State, Tasks, Verb};

    #[test]
    fn where_the_state_table_and_the_harnesss_writers_differ() {
        use State::*;
        // **Each writer's move, and the states it is written in:** those its
        // guard lets through, but Asked where its rows never are -- only a
        // work ask's row is ever Asked (#689), and an approval's, a held
        // call's, a site ask's and a person's item are none. An ask's yes,
        // `TaskAct::Allowed`, is no act the table speaks to.
        let writers: &[(&str, Action, &[State])] = &[
            (
                "approvals: a decision's close",
                Action::Decide,
                &[Open, Claimed],
            ),
            (
                "approvals: a request withdrawn, lapsed or settled without a yes",
                Action::Cancel,
                &[Asked, Open, Claimed],
            ),
            ("asks: a person's no", Action::Decline, &[Asked]),
            (
                "held: a failed row back on a yes",
                Action::Reopen,
                &[Failed],
            ),
            ("held: a row failed on a no", Action::Fail, &[Open, Claimed]),
            (
                "site asks: an ask closed by its login",
                Action::Close,
                &[Open, Claimed],
            ),
            (
                "handing: a child cancelled with its item",
                Action::Cancel,
                &[Asked, Open, Claimed],
            ),
            (
                "handing: an item closed by its child",
                Action::Close,
                &[Open, Claimed],
            ),
            // A row waiting on an install is one its agent was working.
            (
                "work: a row failed when its install wasn't (#1630)",
                Action::Fail,
                &[Open, Claimed],
            ),
        ];
        let home = vilago_core::test_support::scratch("harness-state-table");
        let t = Tasks::open(&home).unwrap();
        let row = t
            .create(vilago_core::NewRow {
                conv: ConvId("crew1".into()),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: Party::Agent {
                    instance: InstanceKey::new("yuki", "j1"),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        let row = t.row(&row).unwrap().unwrap();
        let (mut differ, mut refused) = (Vec::new(), Vec::new());
        for (writer, action, states) in writers {
            for state in *states {
                let mut at = row.clone();
                at.state = *state;
                let case = format!("{writer}, {state:?}");
                if !state.allows(*action) {
                    differ.push(case.clone());
                }
                if !vilago_core::harness_state_allows(&at, *action) {
                    refused.push(case);
                }
            }
        }
        // **Each in the state table** (#1660): a person's no to an ask
        // among them, which Yuki put in it.
        assert_eq!(differ, Vec::<String>::new());
        // **And the harness refuses none of it** (#1626).
        assert_eq!(refused, Vec::<String>::new());
    }
}

#[cfg(test)]
mod a_row_with_nothing_named {
    use super::*;
    use vilago_core::actions::{Action, BrowserPay};
    use vilago_core::{ConvId, InstanceKey, TurnId};

    /// A press on a page with no host, as #2040's first build stored it
    /// (request 423 on base): its site is "".
    fn hostless_press(home: &Path) -> Question {
        let by = InstanceKey::new("yuki", "j1");
        let p = vilago_core::OwnerActions::open(home)
            .unwrap()
            .propose_as_with_reason(
                &by.human,
                &by.agent,
                &ConvId("crew".into()),
                &TurnId::message("m@x"),
                Action::BrowserPay(BrowserPay {
                    by: by.clone(),
                    site: String::new(),
                    button: "Place order".into(),
                    why: "its words say it places the order or pays".into(),
                    total: None,
                    task: None,
                }),
                false,
                None,
            )
            .unwrap();
        vilago_core::Questions::open(home)
            .unwrap()
            .find_ref(&format!("actions:{}", p.seq))
            .unwrap()
            .unwrap()
            .0
    }

    /// **A request that names nothing still gets its row** (#2067): a
    /// stored press with no site is pointed at by its own reference, as an
    /// invite that asks no name is. On main this was `Err("request N names
    /// nothing to point at")`, every pass.
    #[test]
    fn a_press_with_no_site_gets_a_row_pointing_at_its_request() {
        let home = vilago_core::test_support::scratch("approval-no-site");
        let q = hostless_press(&home);
        let id = raise_row(&home, &q).unwrap().expect("a row");
        let row = vilago_core::Tasks::open(&home)
            .unwrap()
            .row(&id)
            .unwrap()
            .unwrap();
        assert_eq!(row.pointer.0, approval_ref(&q));
        assert_eq!(row.approval.as_deref(), Some(approval_ref(&q).as_str()));
    }

    /// **Every kind falls back alike** (#2067): whatever a request names,
    /// when it trims to nothing its pointer is its reference.
    #[test]
    fn a_pointer_is_never_empty() {
        let q = |what| vilago_core::proposals::Proposal {
            seq: 7,
            human: vilago_core::HumanId("yuki".into()),
            asked_by: vilago_core::AgentId("j1".into()),
            conv: ConvId("crew".into()),
            at: 1,
            confirm: false,
            reason: None,
            what,
        };
        let join = q(What::Join(vilago_core::groupjoins::Join {
            grpid: "g1".into(),
            name: "  ".into(),
            by: InstanceKey::new("yuki", "j2"),
            members: Vec::new(),
        }));
        assert_eq!(pointer_of(&join), "joins:7");
        let watch = q(What::Act(Action::WatchStart(
            vilago_core::actions::WatchStart {
                by: InstanceKey::new("yuki", "j1"),
                group: ConvId("g1".into()),
                name: String::new(),
                instruction: "tell me".into(),
            },
        )));
        assert_eq!(pointer_of(&watch), "actions:7");
    }

    /// **A row that can't be raised is said once, and tried on every pass**
    /// (#2067): two failing passes give one line, a pass once the store is
    /// back raises the row, and a failure after that is said again.
    #[test]
    fn a_row_that_cant_be_raised_is_said_once() {
        let home = vilago_core::test_support::scratch("approval-said-once");
        let q = hostless_press(&home);
        // The board's store, unreadable: a folder where its file goes.
        let store = home.join("tasks.jsonl");
        std::fs::create_dir_all(store.join("x")).unwrap();
        let (row, said) = row_and_what_to_say(&home, &q);
        assert!(row.is_none());
        let said = said.expect("said the first time");
        assert!(
            said.starts_with(&format!(
                "vilago: could not raise the approval row for request {}: ",
                q.seq
            )),
            "{said}"
        );
        assert_eq!(row_and_what_to_say(&home, &q), (None, None), "said once");
        std::fs::remove_dir_all(&store).unwrap();
        let (row, said) = row_and_what_to_say(&home, &q);
        assert!(row.is_some(), "tried again, and raised");
        assert_eq!(said, None);
        std::fs::remove_file(&store).unwrap();
        std::fs::create_dir_all(store.join("x")).unwrap();
        let (row, said) = row_and_what_to_say(&home, &q);
        assert!(
            row.is_none() && said.is_some(),
            "said again after a success"
        );
    }
}
