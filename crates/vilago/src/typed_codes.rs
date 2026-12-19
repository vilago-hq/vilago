//! **Sign-in codes the person gives** (#1208 PR B1; agent-driven logins,
//! LLD 2026-10-24): when an agent logging in doesn't get a site's code from
//! its person's mail, `site_login`'s `code` asks them in their own
//! one-to-one with it, and the turn waits. They reply there with the code
//! ([`took_from_chat`], #1989). The ask is a chat message, not a Board field
//! (Yuki, 2026-11-24: "drop the Board field"): a code sent by text message is
//! typed where the person already is. The ask takes the first code and its
//! deadline (`site_login::ask_code`); the Board's code page, its handoff and
//! its "Not now" are gone (#1992). While the login looks in the person's mail
//! first, its wait is held ([`open_held`]): nothing is asked, but a code
//! they give is taken.
//!
//! **And what else a login owes the person's own one-to-one**: a failure an
//! agent found, told with a line to tap ([`notify`]), and after the person
//! changes the login, the task row it was found on handed out again
//! ([`wake`]). Posted the same way, from the main loop.
//!
//! - **The person's alone** (deploy's review of PR B1, 1): a code reaches a
//!   wait only from a message their key signed in their own one-to-one with
//!   the agent whose wait it is (#1989).
//! - **Asked in their own one-to-one** (2) with the agent logging in, from
//!   the agent's account. Never in a group, where every member reads it.
//! - **One code per wait** (4): the first a wait takes ends it, so a second
//!   finds nothing waiting (5).
//! - **In memory**, as `claudelogin`'s logins are: a wait lives as long as
//!   the login step that opened it, and never outlives the harness.
//!
//! The code is never logged, posted or kept by the harness: it goes from the
//! person's message to the agent's turn, which types it into the site.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use std::time::Instant;
use vilago_core::{HumanId, InstanceKey};
use vilago_home::here::Here;

/// The longest code taken, in characters: sites' codes are 4 to 8 digits,
/// or a few letters and digits.
pub(crate) const CODE_MAX: usize = 32;

/// **Where a wait's ask, or a notice, is posted**: an agent's login, on the
/// person's one-to-one with that agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Asker {
    Seat(InstanceKey),
}

/// **What ended a wait**, when the person did: the code they gave.
pub(crate) enum Came {
    Typed(zeroize::Zeroizing<String>),
}

impl std::fmt::Debug for Came {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Came::Typed(_) => "Typed(..)",
        })
    }
}

/// An open wait, as the registry holds it.
struct Waiter {
    person: HumanId,
    site: String,
    /// When it ends, in Unix seconds, as the card says it.
    until: u64,
    asker: Asker,
    tx: mpsc::Sender<Came>,
    /// Whether its ask was posted.
    asked: bool,
    /// **Held** (Yuki, 2026-11-24: ask only if the code doesn't come by
    /// mail): open, but its ask isn't posted.
    held: bool,
}

/// **A login's failure, owed to the person's one-to-one** ([`notify`]).
struct Notice {
    home: PathBuf,
    nonce: String,
    /// When it was raised, in Unix seconds: one not posted an hour after is
    /// dropped, as a code's end is (deploy's review of #1239, follow-up).
    at: u64,
    asker: Asker,
    payload: serde_json::Value,
    info: String,
    href: String,
}

/// **A line saying an asked code isn't needed now** ([`Wait::came_by_mail`]):
/// the code came by mail after the person was asked.
struct Unneeded {
    home: PathBuf,
    /// Its wait's nonce, which names the line while it's owed.
    nonce: String,
    asker: Asker,
    site: String,
    /// When its wait ended, in Unix seconds: one not posted an hour after
    /// is dropped, as a notice is.
    at: u64,
}

/// What the registry owes the one-to-ones: asks to post, notices to tell,
/// and rows to hand out again. A wait's end is owed nothing, but for an
/// asked code the mail brought ([`Unneeded`]): its ask is a chat message,
/// with no card to tell.
#[derive(Default)]
struct Registry {
    /// Open waits, by home and nonce.
    open: HashMap<(PathBuf, String), Waiter>,
    notices: Vec<Notice>,
    unneeded: Vec<Unneeded>,
    wakes: Vec<(PathBuf, vilago_core::TaskId)>,
}

impl Registry {
    /// The wait `nonce` taken out of the open ones: what it held, if it was
    /// open.
    fn close(&mut self, home: &Path, nonce: &str) -> Option<Waiter> {
        self.open.remove(&(home.to_path_buf(), nonce.to_string()))
    }
}

/// **What typed codes keep per install** (#1661, step 10 in #1682): the
/// [`Registry`], in the install's registry where it was a static, each of
/// its entries by the same key, home included.
#[derive(Default)]
struct Codes(Mutex<Registry>);

fn registry(home: &Path) -> std::sync::MutexGuard<'static, Registry> {
    vilago_core::install::Install::of(home)
        .get::<Codes>()
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **A wait for a code**, open from [`open`] until it is dropped. Dropped,
/// it takes nothing more, and its card is told it ended.
pub(crate) struct Wait {
    home: PathBuf,
    nonce: String,
    rx: mpsc::Receiver<Came>,
}

impl Wait {
    /// Its nonce, which the card's code and cancel name.
    #[cfg(test)]
    pub(crate) fn nonce(&self) -> &str {
        &self.nonce
    }

    /// Whether it is still open: nothing has ended it.
    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        registry(&self.home)
            .open
            .contains_key(&(self.home.clone(), self.nonce.clone()))
    }

    /// **The first of a typed code or a cancel**, by `until`; `None` when
    /// none came. Whichever comes first closes the wait to the other
    /// (deploy's review of PR B1, 5). Each source closes it as
    /// it sends, under the registry's lock; past `until`, this closes it under
    /// that lock and reads once more, so a code is used, or refused to its
    /// sender, never taken and then dropped (deploy's flow review, F1).
    pub(crate) fn first(&self, until: Instant) -> Option<Came> {
        if let Some(came) = self.came_by(until) {
            return Some(came);
        }
        let mut r = registry(&self.home);
        r.close(&self.home, &self.nonce);
        let came = self.rx.try_recv().ok();
        drop(r);
        nudge();
        came
    }

    /// **What came by `by`**, leaving it open when nothing did: a login
    /// looks in the person's mail between (Yuki, 2026-11-24).
    pub(crate) fn came_by(&self, by: Instant) -> Option<Came> {
        self.rx
            .recv_timeout(by.saturating_duration_since(Instant::now()))
            .ok()
    }

    /// **The code came by mail**: the wait ends, and if the person was
    /// asked, they're told it isn't needed now (j2's nit on #1993), so a
    /// reply with it doesn't start a turn about a bare code. An ask not yet
    /// posted, or a held wait, just ends.
    pub(crate) fn came_by_mail(&self) {
        let mut r = registry(&self.home);
        if let Some(w) = r.close(&self.home, &self.nonce) {
            if w.asked {
                r.unneeded.push(Unneeded {
                    home: self.home.clone(),
                    nonce: self.nonce.clone(),
                    asker: w.asker,
                    site: w.site,
                    at: vilago_core::now(),
                });
            }
        }
        drop(r);
        nudge();
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        if registry(&self.home)
            .close(&self.home, &self.nonce)
            .is_some()
        {
            nudge();
        }
    }
}

/// **A wait opened for `person`'s login to `site`**, until `until` (Unix
/// seconds), asked of them on `asker`'s card. Its nonce is new: 16 random
/// bytes, as a handoff's id is.
pub(crate) fn open(home: &Path, person: &HumanId, site: &str, until: u64, asker: Asker) -> Wait {
    open_with(home, person, site, until, asker, false)
}

/// **A wait [`open`] but held** (Yuki, 2026-11-24): nothing is asked on the
/// person's card while the login looks in their mail, but a code they give
/// unasked is taken as an asked one is.
pub(crate) fn open_held(
    home: &Path,
    person: &HumanId,
    site: &str,
    until: u64,
    asker: Asker,
) -> Wait {
    open_with(home, person, site, until, asker, true)
}

fn open_with(
    home: &Path,
    person: &HumanId,
    site: &str,
    until: u64,
    asker: Asker,
    held: bool,
) -> Wait {
    let mut raw = [0u8; 16];
    // A nonce from a clock is guessable; with no randomness, no wait opens
    // that anything could reach: the receiver is all there is.
    let random = getrandom::getrandom(&mut raw).is_ok();
    let nonce: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let (tx, rx) = mpsc::channel();
    if random {
        registry(home).open.insert(
            (home.to_path_buf(), nonce.clone()),
            Waiter {
                person: person.clone(),
                site: site.to_string(),
                until,
                asker,
                tx,
                asked: false,
                held,
            },
        );
        nudge();
    } else {
        eprintln!(
            "vilago: {}'s login to {site}: no randomness for a code's wait; the code isn't asked for",
            person.0
        );
    }
    Wait {
        home: home.to_path_buf(),
        nonce,
        rx,
    }
}

/// Why a typed code or a cancel wasn't taken.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NotTaken {
    /// No wait of this person's has that nonce: it ended, it was another's,
    /// or it never was.
    NotWaiting,
    /// The code is empty, too long, or has a control character in it.
    NotACode,
}

/// **A code `person` typed, for their wait `nonce`.** Taken only by a wait
/// of theirs (deploy's review of PR B1, 1), and only once: it ends the wait
/// (4).
pub(crate) fn deliver(
    home: &Path,
    person: &HumanId,
    nonce: &str,
    code: zeroize::Zeroizing<String>,
) -> Result<(), NotTaken> {
    let code = zeroize::Zeroizing::new(code.trim().to_string());
    if code.is_empty() || code.chars().count() > CODE_MAX || code.chars().any(char::is_control) {
        return Err(NotTaken::NotACode);
    }
    hand(home, person, nonce, Came::Typed(code))
}

/// **Whether `text` is shaped like a sign-in code**: one word of 4 to
/// [`CODE_MAX`] letters, digits and dashes, with a digit in it, as sites'
/// codes are. A sentence with a code in it isn't one, nor a link.
pub(crate) fn code_shaped(text: &str) -> bool {
    let t = text.trim();
    (4..=CODE_MAX).contains(&t.chars().count())
        && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && t.chars().any(|c| c.is_ascii_digit())
}

/// **Whether a login of `key`'s waits on a code now**, asked on its seat: a
/// look at the registry alone, before a message is read for one.
fn waiting_on(home: &Path, key: &InstanceKey) -> bool {
    let seat = Asker::Seat(key.clone());
    registry(home)
        .open
        .iter()
        .any(|((h, _), w)| h.as_path() == home && w.asker == seat)
}

/// **A code `person` said in their own one-to-one with the agent `key`**
/// (#1989), for that agent's open wait, the newest if there are two: as
/// [`deliver`], and it ends the wait. The site's name, for the person.
pub(crate) fn said(
    home: &Path,
    person: &HumanId,
    key: &InstanceKey,
    text: &str,
) -> Result<String, NotTaken> {
    if !code_shaped(text) {
        return Err(NotTaken::NotACode);
    }
    let seat = Asker::Seat(key.clone());
    let (nonce, site) = registry(home)
        .open
        .iter()
        .filter(|((h, _), w)| h.as_path() == home && w.person == *person && w.asker == seat)
        .max_by_key(|(_, w)| w.until)
        .map(|((_, n), w)| (n.clone(), w.site.clone()))
        .ok_or(NotTaken::NotWaiting)?;
    deliver(
        home,
        person,
        &nonce,
        zeroize::Zeroizing::new(text.to_string()),
    )?;
    Ok(site)
}

/// **A sign-in code typed in chat, taken by the login waiting on it**
/// (#1989): a message in the person's own one-to-one with the agent, signed
/// by their key, that is one word shaped like a code, while that agent's
/// login waits on one. It ends the wait as a code typed on the Board does,
/// and takes no turn: a turn after the login's would log in again from the
/// start, and the site would send a new code. Taken before the room's lane
/// (`walk::queue_with`), so an answer turn waiting on the code in the same
/// room doesn't hold it past the wait. The person is told it went, and the
/// room's timeline says a code came, never the code. Nothing is read unless
/// a wait of the agent's is open.
pub(crate) async fn took_from_chat(
    home: &Path,
    st: &crate::state::State,
    ctx: &crate::dc::Context,
    inst: &vilago_core::Instance,
    chat_id: crate::dc::ChatId,
    msg_id: crate::dc::MsgId,
) -> bool {
    let key = inst.key();
    if !waiting_on(home, &key) {
        return false;
    }
    let Ok(msg) = crate::dc::Message::load_from_db(ctx, msg_id).await else {
        return false;
    };
    let text = msg.get_text();
    // **Never what `on_message` answers itself** (#341's guard first): a
    // Bluesky app password is one word of letters, digits and dashes too,
    // and is deleted there, never typed into a site.
    if msg.is_info()
        || msg.get_filename().is_some()
        || !code_shaped(&text)
        || crate::renewal::answered_without_an_agent(&text, None)
    {
        return false;
    }
    match crate::dc::chat(ctx, chat_id).await {
        Ok(c) if c.get_type() == crate::dc::Chattype::Single => {}
        _ => return false,
    }
    let Ok(contact) = crate::dc::Contact::get_by_id(ctx, msg.get_from_id()).await else {
        return false;
    };
    let signer = contact.fingerprint().map(|f| f.hex());
    if !st.registry.is_owner_by_key(signer.as_deref(), &key) {
        return false;
    }
    let Ok(site) = said(home, &key.human, &key, &text) else {
        return false;
    };
    let recorded = match crate::rooms::direct_conv(ctx, &st.registry, &contact).await {
        Ok(Some(conv)) => vilago_core::Timeline::open(home, &conv).and_then(|t| {
            t.append(
                vilago_core::Actor::Harness,
                None,
                vilago_core::EventKind::Decision {
                    what: format!(
                        "a sign-in code {} sent {key} in chat went to its login to {site}",
                        key.human.0
                    ),
                    reason: "a code the person replies with while a login waits on one is \
                             the login's, not a turn's (#1989)"
                        .into(),
                },
            )
            .map(|_| ())
        }),
        Ok(None) => Err(anyhow::anyhow!("the one-to-one has no conversation")),
        Err(e) => Err(e),
    };
    if let Err(e) = recorded {
        eprintln!("vilago: a sign-in code {key} took from chat wasn't recorded: {e:#}");
    }
    if let Err(e) = crate::dc::mark_seen(ctx, vec![msg_id]).await {
        eprintln!("vilago: could not mark {msg_id} seen: {e:#}");
    }
    if let Err(e) = crate::dc::send_text(
        ctx,
        chat_id,
        format!("Got it: that code is going into the login to {site}."),
    )
    .await
    {
        eprintln!("vilago: {key} couldn't say a sign-in code was taken: {e:#}");
    }
    true
}

/// **`came` handed to the wait `nonce`**, which it ends: only `person`'s.
/// Sent under the registry's lock, which [`Wait::first`] closes the wait
/// under, so what is sent is received (deploy's flow review, F1).
fn hand(home: &Path, person: &HumanId, nonce: &str, came: Came) -> Result<(), NotTaken> {
    let mut r = registry(home);
    match r.open.get(&(home.to_path_buf(), nonce.to_string())) {
        Some(w) if w.person == *person => {}
        _ => return Err(NotTaken::NotWaiting),
    }
    let w = r.close(home, nonce).expect("looked up under the same lock");
    let sent = w.tx.send(came).map_err(|_| NotTaken::NotWaiting);
    drop(r);
    nudge();
    sent
}

/// **What a one-to-one is owed**: a code's ask, said in `chat`, or a
/// login's `site.failed` for the Board, with the line said in the chat
/// beside it, its words and where its tap opens the Board. An ask's
/// `payload` names its wait, and is never sent.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Owed {
    pub(crate) asker: Asker,
    pub(crate) payload: serde_json::Value,
    pub(crate) chat: Option<String>,
    pub(crate) line: Option<(String, String)>,
}

/// **A code's ask, as the person reads it** in their one-to-one with the
/// agent: the site, and how long is left, in whole minutes. Never the
/// nonce.
pub(crate) fn ask_words(site: &str, until: u64, now: u64) -> String {
    let minutes = until.saturating_sub(now).div_ceil(60).max(1);
    format!(
        "The login to {site} needs the sign-in code it sent you. Reply here with just the code, within {minutes} minute{}.",
        if minutes == 1 { "" } else { "s" }
    )
}

/// **A login's failure, told to the person** on their own one-to-one with
/// the agent `key` (agent-driven logins): `payload` for their Board, and a
/// line, `info`, whose tap opens `href`. Posted from the main loop, and
/// tried again until it goes.
pub(crate) fn notify(
    home: &Path,
    key: &InstanceKey,
    payload: serde_json::Value,
    info: String,
    href: String,
) {
    // Only its own name, to say it was posted: no secret is behind it.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let nonce = format!(
        "notice-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    );
    registry(home).notices.push(Notice {
        home: home.to_path_buf(),
        nonce,
        at: vilago_core::now(),
        asker: Asker::Seat(key.clone()),
        payload,
        info,
        href,
    });
    nudge();
}

/// **A task row handed out again from the main loop** (after a Change of the
/// login an agent couldn't log in with on it).
pub(crate) fn wake(home: &Path, row: vilago_core::TaskId) {
    registry(home).wakes.push((home.to_path_buf(), row));
    nudge();
}

/// **The rows owed a hand-out in `home`**, taken: each is handed once.
pub(crate) fn wakes_owed(home: &Path) -> Vec<vilago_core::TaskId> {
    let mut r = registry(home);
    let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut r.wakes)
        .into_iter()
        .partition(|(h, _)| h.as_path() == home);
    r.wakes = rest;
    mine.into_iter().map(|(_, id)| id).collect()
}

/// **What `home`'s one-to-ones are owed now**: the asks of waits not yet
/// posted, then the notices. Each stays owed till [`posted`] says it went,
/// so a post that failed is tried again, on the next nudge or housekeeping
/// tick (deploy's flow review, F4).
pub(crate) fn owed(home: &Path) -> Vec<Owed> {
    let mut r = registry(home);
    let mut out = Vec::new();
    let now = vilago_core::now();
    for ((h, nonce), w) in r.open.iter() {
        if h.as_path() != home || w.asked || w.held {
            continue;
        }
        out.push(Owed {
            asker: w.asker.clone(),
            payload: serde_json::json!({"v": 1, "kind": "site.code", "nonce": nonce}),
            chat: Some(ask_words(&w.site, w.until, now)),
            line: None,
        });
    }
    r.unneeded
        .retain(|u| u.home.as_path() != home || u.at + ENDS_KEPT > now);
    for u in r.unneeded.iter().filter(|u| u.home.as_path() == home) {
        out.push(Owed {
            asker: u.asker.clone(),
            payload: serde_json::json!({"v": 1, "kind": "site.code.unneeded", "nonce": u.nonce}),
            chat: Some(format!(
                "No need for the code for {} now: it came by mail.",
                u.site
            )),
            line: None,
        });
    }
    r.notices
        .retain(|n| n.home.as_path() != home || n.at + ENDS_KEPT > now);
    for n in r.notices.iter().filter(|n| n.home.as_path() == home) {
        let mut payload = n.payload.clone();
        payload["nonce"] = n.nonce.clone().into();
        out.push(Owed {
            asker: n.asker.clone(),
            payload,
            chat: None,
            line: Some((n.info.clone(), n.href.clone())),
        });
    }
    out
}

/// How long a notice not yet posted is kept, in seconds.
const ENDS_KEPT: u64 = 3600;

/// **`o` was posted**: its ask or its notice isn't owed again.
pub(crate) fn posted(home: &Path, o: &Owed) {
    let nonce = o.payload["nonce"].as_str().unwrap_or("");
    let mut r = registry(home);
    if o.payload["kind"] == "site.failed" {
        r.notices
            .retain(|n| !(n.home.as_path() == home && n.nonce == nonce));
    } else if o.payload["kind"] == "site.code.unneeded" {
        r.unneeded
            .retain(|u| !(u.home.as_path() == home && u.nonce == nonce));
    } else if let Some(w) = r.open.get_mut(&(home.to_path_buf(), nonce.to_string())) {
        w.asked = true;
    }
}

/// **What `home`'s one-to-ones are owed, posted** (#1208 PR B1), from the
/// main loop on [`nudged`]: each in the person's own one-to-one with the
/// agent logging in, an ask as a chat message from the agent's account, a
/// failure on its Board with a line that opens the login's page. Never in a
/// group (deploy's review, 2). An ask names the site, never the nonce (6).
/// Then the rows owed a hand-out, handed to their agents as a provider's
/// reset hands back held ones.
pub(crate) async fn post_owed(at: Here<'_>) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    for o in owed(home) {
        let Asker::Seat(key) = &o.asker;
        let sent = match (crate::rooms::seat_of(&st.registry, key), &o.chat) {
            (Some(seat), Some(words)) => {
                say_on(Here::new(home, accounts, st), key, &seat, words).await
            }
            (Some(seat), None) => post_on(Here::new(home, accounts, st), key, &seat, &o).await,
            (None, _) => Err(anyhow::anyhow!(
                "the agent has no one-to-one with its person"
            )),
        };
        match sent {
            Ok(()) => posted(home, &o),
            Err(e) => eprintln!(
                "vilago: a website login's {} wasn't posted, and is tried again: {e:#}",
                match o.payload["kind"].as_str() {
                    Some("site.failed") => "failure",
                    _ => "code's ask",
                }
            ),
        }
    }
    let rows = wakes_owed(home);
    if !rows.is_empty() {
        let handed = (|| -> anyhow::Result<()> {
            let all = vilago_core::Tasks::open(home)?
                .sweep(vilago_core::Sweep::Tick)?
                .rows;
            let ids: Vec<vilago_core::TaskId> = all
                .iter()
                .filter(|r| rows.contains(&r.id) && !r.state.is_terminal())
                .map(|r| r.id.clone())
                .collect();
            if ids.is_empty() {
                return Ok(());
            }
            crate::work::hand_out(
                home,
                accounts,
                st,
                &all,
                &ids,
                crate::work::Why {
                    said: "had a website login its person has now changed",
                    because: "its person changed the website login",
                },
            )
        })();
        if let Err(e) = handed {
            eprintln!("vilago: rows owed a hand-out after a login's change weren't handed: {e:#}");
        }
    }
}

/// **A code's ask, said in `seat`** from the agent `key`'s own account:
/// `seat` must be the person's own one-to-one with it.
async fn say_on(
    at: Here<'_>,
    key: &InstanceKey,
    seat: &vilago_core::ConvId,
    words: &str,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let (accounts, st) = (at.accounts(), at.state());
    let conv = crate::board::card_conv(&st.registry, seat);
    anyhow::ensure!(
        st.registry.is_own_one_to_one(&conv, key),
        "its seat isn't the person's own one-to-one"
    );
    let inst = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == *key)
        .context("the agent isn't here")?;
    let ctx = accounts
        .get(&inst.account)
        .context("the agent's account isn't open")?;
    let chat = crate::rooms::open_seat(ctx, &st.registry, key).await?;
    crate::dc::send_text(ctx, chat, words.to_string())
        .await
        .map(|_| ())
}

/// A login's failure on the Board in `seat`, which must be the person's own
/// one-to-one with the agent `key`.
async fn post_on(
    at: Here<'_>,
    key: &InstanceKey,
    seat: &vilago_core::ConvId,
    o: &Owed,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let conv = crate::board::card_conv(&st.registry, seat);
    anyhow::ensure!(
        st.registry.is_own_one_to_one(&conv, key),
        "its seat isn't the person's own one-to-one"
    );
    let card = crate::board::cards(home)
        .load()
        .by_conv
        .get(&conv.slug())
        .cloned()
        .context("the one-to-one has no Board")?;
    let ctx = accounts
        .get(&card.account)
        .context("its Board's account isn't open")?;
    let line = o
        .line
        .as_ref()
        .map(|(info, href)| crate::cards::Line { info, href });
    crate::cards::post(
        home,
        ctx,
        crate::dc::MsgId::new(card.msg),
        o.payload.clone(),
        line,
    )
    .await
}

/// One permit at most, as `approvals::nudge`'s: a wait opened or ended.
static NUDGE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// A wait was opened or ended: post what the cards are owed, now.
pub(crate) fn nudge() {
    NUDGE.notify_one();
}

/// Wait for a nudge: the main loop's own `select!` arm.
pub(crate) async fn nudged() {
    NUDGE.notified().await;
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// [`say_on`], for the keycard tests that hand it a chat.
    pub(crate) async fn say_on(
        at: Here<'_>,
        key: &InstanceKey,
        seat: &vilago_core::ConvId,
        words: &str,
    ) -> anyhow::Result<()> {
        super::say_on(at, key, seat, words).await
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn card() -> Asker {
        Asker::Seat(InstanceKey::new("yuki", "j1"))
    }

    fn code(c: &str) -> zeroize::Zeroizing<String> {
        zeroize::Zeroizing::new(c.to_string())
    }

    fn soon() -> Instant {
        Instant::now() + std::time::Duration::from_secs(5)
    }

    /// **A typed code reaches the wait it names** (#1208 PR B1).
    #[test]
    fn a_typed_code_reaches_its_wait() {
        let home = vilago_core::test_support::scratch("typed-reaches");
        let w = open(&home, &yuki(), "web.gc.com", 0, card());
        assert_eq!(w.nonce().len(), 32);
        assert_eq!(deliver(&home, &yuki(), w.nonce(), code(" 482913 ")), Ok(()));
        assert!(matches!(w.first(soon()), Some(Came::Typed(c)) if c.as_str() == "482913"));
    }

    /// **Another person's code, with the right nonce, isn't taken** (deploy's
    /// review of PR B1, 1), and the wait stays open for its own.
    #[test]
    fn another_persons_code_isnt_taken() {
        let home = vilago_core::test_support::scratch("typed-another");
        let w = open(&home, &yuki(), "web.gc.com", 0, card());
        let sam = HumanId("sam".into());
        assert_eq!(
            deliver(&home, &sam, w.nonce(), code("111111")),
            Err(NotTaken::NotWaiting)
        );
        assert_eq!(deliver(&home, &yuki(), w.nonce(), code("482913")), Ok(()));
        assert!(matches!(w.first(soon()), Some(Came::Typed(c)) if c.as_str() == "482913"));
    }

    /// **One code per wait** (deploy's review of PR B1, 4): a second is
    /// refused, whatever it is.
    #[test]
    fn one_code_per_wait() {
        let home = vilago_core::test_support::scratch("typed-once");
        let w = open(&home, &yuki(), "web.gc.com", 0, card());
        assert_eq!(deliver(&home, &yuki(), w.nonce(), code("482913")), Ok(()));
        assert_eq!(
            deliver(&home, &yuki(), w.nonce(), code("000000")),
            Err(NotTaken::NotWaiting)
        );
        assert!(matches!(w.first(soon()), Some(Came::Typed(c)) if c.as_str() == "482913"));
    }

    /// **A held wait asks nothing, and still takes a code** (Yuki,
    /// 2026-11-24): no ask is owed while it's open, and nothing once it
    /// closes; a code given for it is taken. A look that finds nothing leaves
    /// it open.
    #[test]
    fn a_held_wait_asks_nothing_and_takes_a_code() {
        let home = vilago_core::test_support::scratch("typed-held");
        let w = open_held(&home, &yuki(), "web.gc.com", 0, card());
        assert!(owed(&home).is_empty(), "an ask owed");
        let t = Instant::now() + std::time::Duration::from_millis(20);
        assert!(w.came_by(t).is_none());
        assert!(w.is_open(), "a look closed it");
        assert_eq!(deliver(&home, &yuki(), w.nonce(), code("482913")), Ok(()));
        assert!(matches!(w.came_by(soon()), Some(Came::Typed(c)) if c.as_str() == "482913"));
        drop(w);
        assert!(owed(&home).is_empty(), "an end owed");
        // An asked one's is.
        let asked = open(&home, &yuki(), "web.gc.com", 0, card());
        assert_eq!(owed(&home).len(), 1);
        drop(asked);
        assert!(owed(&home).is_empty(), "{:?}", owed(&home));
    }

    /// **A login's failure is owed to the person's one-to-one with the
    /// agent till it is posted**, with its line, and only once after.
    #[test]
    fn a_failure_notice_is_owed_till_posted() {
        let home = vilago_core::test_support::scratch("typed-notice");
        let key = InstanceKey::new("yuki", "j1");
        notify(
            &home,
            &key,
            serde_json::json!({"v": 1, "kind": "site.failed", "login": "ab12"}),
            "Couldn't log in to web.gc.com".into(),
            "#setup-site-ab12-password".into(),
        );
        let owed1 = owed(&home);
        assert_eq!(owed1.len(), 1);
        assert_eq!(owed1[0].asker, Asker::Seat(key));
        assert_eq!(
            owed1[0].line,
            Some((
                "Couldn't log in to web.gc.com".to_string(),
                "#setup-site-ab12-password".to_string()
            ))
        );
        assert_eq!(owed(&home), owed1, "not posted, so still owed");
        posted(&home, &owed1[0]);
        assert!(owed(&home).is_empty(), "posted once");
        // One that couldn't be posted for an hour is dropped.
        notify(
            &home,
            &InstanceKey::new("yuki", "j1"),
            serde_json::json!({"v": 1, "kind": "site.failed", "login": "ab12"}),
            "Couldn't log in".into(),
            "#setup-site-ab12".into(),
        );
        registry(&home)
            .notices
            .iter_mut()
            .filter(|n| n.home == home)
            .for_each(|n| n.at -= ENDS_KEPT);
        assert!(owed(&home).is_empty(), "an hour old, dropped");
        wake(&home, vilago_core::TaskId("r1".into()));
        assert_eq!(wakes_owed(&home), vec![vilago_core::TaskId("r1".into())]);
        assert!(wakes_owed(&home).is_empty());
    }

    /// **What a code looks like** (#1989): one word of letters, digits and
    /// dashes, with a digit; not prose, a link, a word, or a lone digit.
    #[test]
    fn what_a_code_looks_like() {
        for yes in ["482913", " 482913\n", "AB12-CD34", "g7k2"] {
            assert!(code_shaped(yes), "{yes:?}");
        }
        for no in [
            "",
            "123",
            "the code is 482913",
            "482 913",
            "thanks",
            "https://x.example/1",
            "48.2913",
            &"9".repeat(CODE_MAX + 1),
        ] {
            assert!(!code_shaped(no), "{no:?}");
        }
    }

    /// **A code said in the agent's one-to-one reaches that agent's wait**
    /// (#1989), the newest if two are open, and only the wait's person's.
    #[test]
    fn a_code_said_reaches_the_agents_wait() {
        let home = vilago_core::test_support::scratch("typed-said");
        let j1 = InstanceKey::new("yuki", "j1");
        let j2 = InstanceKey::new("yuki", "j2");
        assert_eq!(
            said(&home, &yuki(), &j1, "482913"),
            Err(NotTaken::NotWaiting),
            "no wait"
        );
        let other = open(&home, &yuki(), "b.example", 100, Asker::Seat(j2.clone()));
        let older = open(&home, &yuki(), "a.example", 100, card());
        let newer = open(&home, &yuki(), "a.example", 200, card());
        let sam = HumanId("sam".into());
        assert_eq!(said(&home, &sam, &j1, "482913"), Err(NotTaken::NotWaiting));
        assert_eq!(said(&home, &yuki(), &j1, "thanks"), Err(NotTaken::NotACode));
        assert_eq!(
            said(&home, &yuki(), &j1, " 482913 "),
            Ok("a.example".into())
        );
        assert!(matches!(newer.first(soon()), Some(Came::Typed(c)) if c.as_str() == "482913"));
        assert!(
            older.is_open() && other.is_open(),
            "only the newest of j1's"
        );
    }

    /// **A wait past its deadline is closed**, and takes nothing after.
    #[test]
    fn a_wait_past_its_deadline_is_closed() {
        let home = vilago_core::test_support::scratch("typed-deadline");
        let w = open(&home, &yuki(), "web.gc.com", 0, card());
        assert!(w
            .first(Instant::now() + std::time::Duration::from_millis(30))
            .is_none());
        assert_eq!(
            deliver(&home, &yuki(), w.nonce(), code("482913")),
            Err(NotTaken::NotWaiting)
        );
    }

    /// **What isn't a code isn't taken**, and the wait stays open.
    #[test]
    fn what_isnt_a_code_isnt_taken() {
        let home = vilago_core::test_support::scratch("typed-notcode");
        let w = open(&home, &yuki(), "web.gc.com", 0, card());
        for bad in ["", "   ", "48\u{7}2913", &"9".repeat(CODE_MAX + 1)] {
            assert_eq!(
                deliver(&home, &yuki(), w.nonce(), code(bad)),
                Err(NotTaken::NotACode),
                "{bad:?}"
            );
        }
        assert_eq!(deliver(&home, &yuki(), w.nonce(), code("482913")), Ok(()));
    }

    /// **Each ask is owed till it is posted, said in the chat, and nothing
    /// after** (deploy's review of PR B1, 2; flow review, F4; Yuki,
    /// 2026-11-24: "drop the Board field"): on the asker named, naming the
    /// site and the time left, never the nonce or the code. One that wasn't
    /// posted is still owed; a code taken owes nothing more.
    #[test]
    fn each_ask_is_owed_till_it_is_posted_then_nothing() {
        let home = vilago_core::test_support::scratch("typed-owed");
        let until = vilago_core::now() + 120;
        let w = open(&home, &yuki(), "web.gc.com", until, card());
        let nonce = w.nonce().to_string();
        let asks = owed(&home);
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].asker, card());
        assert_eq!(asks[0].line, None, "no Board line");
        let said = asks[0].chat.clone().unwrap();
        assert!(
            said.contains("web.gc.com") && said.contains("Reply here"),
            "{said}"
        );
        assert!(!said.contains(&nonce), "{said}");
        assert_eq!(owed(&home), asks, "not posted, so still owed");
        posted(&home, &asks[0]);
        assert!(owed(&home).is_empty(), "posted once");
        assert_eq!(deliver(&home, &yuki(), &nonce, code("482913")), Ok(()));
        assert!(owed(&home).is_empty(), "an end owed");
        drop(w);
        assert!(owed(&home).is_empty());
    }

    /// **A mail that ends an asked code says it isn't needed** (j2's nit on
    /// #1993), once; an ask not yet posted, or a held wait, just ends.
    #[test]
    fn a_mail_that_ends_a_posted_ask_says_no_need() {
        let home = vilago_core::test_support::scratch("typed-unneeded");
        let until = vilago_core::now() + 120;
        let w = open(&home, &yuki(), "web.gc.com", until, card());
        posted(&home, &owed(&home)[0]);
        w.came_by_mail();
        assert!(!w.is_open());
        let o = owed(&home);
        assert_eq!(o.len(), 1, "{o:?}");
        assert_eq!(o[0].asker, card());
        assert_eq!(
            o[0].chat.as_deref(),
            Some("No need for the code for web.gc.com now: it came by mail.")
        );
        assert!(!o[0].payload.to_string().contains("482913"));
        posted(&home, &o[0]);
        assert!(owed(&home).is_empty(), "said once");
        drop(w);
        let unposted = open(&home, &yuki(), "web.gc.com", until, card());
        unposted.came_by_mail();
        assert!(
            owed(&home).is_empty(),
            "an ask never posted: {:?}",
            owed(&home)
        );
        let held = open_held(&home, &yuki(), "web.gc.com", until, card());
        held.came_by_mail();
        assert!(owed(&home).is_empty(), "a held wait");
    }

    /// **An ask says how long is left**, in whole minutes, at least one.
    #[test]
    fn an_ask_says_the_minutes_left() {
        let at = |left: u64| ask_words("web.gc.com", 1_000 + left, 1_000);
        assert_eq!(
            at(120),
            "The login to web.gc.com needs the sign-in code it sent you. Reply here with just the code, within 2 minutes."
        );
        assert!(at(61).ends_with("within 2 minutes."), "{}", at(61));
        assert!(at(60).ends_with("within 1 minute."), "{}", at(60));
        assert!(at(0).ends_with("within 1 minute."), "{}", at(0));
    }

    /// **A code delivered at the deadline is used, or refused to its sender**
    /// (deploy's flow review, F1): never taken and then dropped unread.
    #[test]
    fn a_code_at_the_deadline_is_used_or_refused() {
        let home = vilago_core::test_support::scratch("typed-at-deadline");
        for i in 0..300u64 {
            let w = open(&home, &yuki(), "web.gc.com", 0, card());
            let nonce = w.nonce().to_string();
            let until = Instant::now() + std::time::Duration::from_micros(500 + (i % 7) * 150);
            let h = home.clone();
            let typed = std::thread::spawn(move || {
                while Instant::now() < until {
                    std::hint::spin_loop();
                }
                deliver(&h, &yuki(), &nonce, code("482913"))
            });
            let came = w.first(until);
            let taken = typed.join().unwrap();
            assert_eq!(
                taken.is_ok(),
                matches!(came, Some(Came::Typed(_))),
                "try {i}: the card was told {taken:?}, and the wait took {came:?}"
            );
        }
    }

    /// Which turns ran, by phase name.
    fn turns(
        i: &mut crate::hermetic::Install,
    ) -> std::sync::Arc<std::sync::Mutex<Vec<&'static str>>> {
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let l = log.clone();
        i.answer_with(move |_, phase| {
            let (l, p) = (l.clone(), phase.name());
            std::sync::Arc::new(
                crate::hermetic::Says::new("noted").on_ask(move || l.lock().unwrap().push(p)),
            ) as std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        log
    }

    /// **A code Yuki replies with in his one-to-one goes to the login waiting
    /// on it, and takes no turn** (#1989): his login to a site stalled at the
    /// code he typed in chat, which never reached the wait, and the turn it
    /// started logged in again, so the site sent a new code. He is told it
    /// went, and the room's record says a code came, never the code.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_code_replied_in_chat_goes_to_the_login_waiting_on_it() {
        let mut i = crate::hermetic::Install::new("typed-chat", &[("yuki", &["q1"])]).await;
        let log = turns(&mut i);
        let dm = i.one_to_one("yuki", "q1").await;
        let w = open(
            &i.home,
            &yuki(),
            "portal.example",
            vilago_core::now() + 120,
            Asker::Seat(InstanceKey::new("yuki", "q1")),
        );
        i.says("yuki", dm, "482913").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        assert!(matches!(w.first(soon()), Some(Came::Typed(c)) if c.as_str() == "482913"));
        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t == "Got it: that code is going into the login to portal.example."),
            "{said:?}"
        );
        let conv = vilago_core::ConvId::direct(
            &crate::hermetic::address("q1"),
            &crate::hermetic::address("yuki"),
        );
        let t = vilago_core::Timeline::open(&i.home, &conv).unwrap();
        let record = std::fs::read_to_string(t.path()).unwrap_or_default();
        assert!(
            t.read_all().unwrap().iter().any(|e| matches!(&e.kind,
                vilago_core::EventKind::Decision { what, .. }
                    if what.contains("went to its login to portal.example"))),
            "{record}"
        );
        assert!(
            !record.contains("482913"),
            "the code is in the room's record"
        );
    }

    /// **A key pasted while a login waits is still deleted, never taken for
    /// the code** (#1989, after #341 and #892): a Bluesky app password is one
    /// word of letters, digits and dashes too.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_pasted_while_a_login_waits_is_still_deleted() {
        let mut i = crate::hermetic::Install::new("typed-chat-key", &[("yuki", &["q1"])]).await;
        let log = turns(&mut i);
        let dm = i.one_to_one("yuki", "q1").await;
        let w = open(
            &i.home,
            &yuki(),
            "portal.example",
            vilago_core::now() + 120,
            Asker::Seat(InstanceKey::new("yuki", "q1")),
        );
        assert!(code_shaped("abcd-12ef-gh34-ij56"));
        i.says("yuki", dm, "abcd-12ef-gh34-ij56").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        assert!(w.is_open(), "the login took a pasted key for its code");
        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t.contains("That looked like a Bluesky app password")),
            "{said:?}"
        );
    }

    /// **With no login waiting, a code-shaped reply is a message like any
    /// other** (#1989), and so is one while another agent's login waits: it
    /// takes its turn, and no wait takes it.
    #[tokio::test(flavor = "multi_thread")]
    async fn with_no_login_waiting_a_number_takes_its_turn() {
        let mut i =
            crate::hermetic::Install::new("typed-chat-none", &[("yuki", &["q1", "q2"])]).await;
        let log = turns(&mut i);
        let dm = i.one_to_one("yuki", "q1").await;
        let w = open(
            &i.home,
            &yuki(),
            "portal.example",
            vilago_core::now() + 120,
            Asker::Seat(InstanceKey::new("yuki", "q2")),
        );
        i.says("yuki", dm, "482913").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            log.lock().unwrap().contains(&"answer"),
            "{:?}",
            log.lock().unwrap()
        );
        assert!(w.is_open(), "q2's wait took q1's message");
    }
}
