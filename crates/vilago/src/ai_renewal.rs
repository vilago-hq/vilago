//! **The harness renews a person's ChatGPT login** (#1966 step 2; the
//! design's *Renewal by vilago*). Since step 1 no turn holds the real
//! login, and Codex's own renewal in a turn is answered by the way out with
//! stand-ins, so nothing else renews it: this does, for every ChatGPT login
//! Setup keeps (`secrets/<p>-codex-<p>`).
//!
//! - **A thread of its own, once a minute** ([`start`]), as Ponto's refresh
//!   owner is. Each login is renewed when its access token is within
//!   [`AHEAD`] of running out, or [`KEEP_ALIVE`] after its last renewal:
//!   both well before Codex would (5 minutes, 8 days; the design's
//!   measurement 4), so a Codex run outside a turn, the model list's, finds
//!   it fresh and never renews it itself.
//! - **And at once when ChatGPT refuses a turn's token** ([`refused`],
//!   t13940): a 401 from `chatgpt.com` to the real token wakes the renewer
//!   for the login that holds it, a minute after the last such renewal,
//!   then two, four, up to an hour while they keep coming.
//! - **One renewer per login, at a time** ([`renew`]): it holds the
//!   login's lock, the one Setup's sign-in and the model list's copy-back
//!   take, from the read, through the exchange, to the write. **OpenAI's
//!   refresh tokens are single-use** (Codex's source: `refresh_token_reused`),
//!   so two renewals at once would spend one twice and lose the login: the
//!   second waits, and finds the first's fresh login not due.
//! - **A rotated refresh token is kept** before the lock goes, with the new
//!   access token, and the `id_token` when one comes back.
//! - **The exchange goes through the way out** ([`WayOut`]), as Ponto's
//!   does, on a grant of its own: `auth.openai.com` alone, its token
//!   endpoint's POST a read, nothing placed. The refresh token is in the
//!   body, which the way out never fills, so its answer comes back as it
//!   was.
//! - **The turns running on it get the new access token**
//!   (`held::ai_login_renewed`), whoever's they are: a founder's Codex runs
//!   other people's agents too.
//! - **A login OpenAI ended is dead** ([`dead`]): `refresh_token_reused`,
//!   `_expired`, `_invalidated` or `invalid_grant`. Marked beside it on disk,
//!   so nothing renews it again and a restart doesn't say it again; Setup
//!   shows it not signed in, with Sign in again (`health`); its person is
//!   told once; and each Codex turn on it fails with a refused sign-in,
//!   said once per chat as one is (`turn_failed`). A new sign-in clears it.
//! - **Anything else** -- the network, a 5xx, an answer it can't read -- is
//!   tried again later, twice as late each time up to an hour, and logged in
//!   the harness's words: never a token, nor OpenAI's.

use anyhow::{bail, Context as _, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::Duration;
use vilago_core::{HumanId, Secret};

/// How often each login is looked at.
const TICK: Duration = Duration::from_secs(60);

/// **How long before its access token runs out a login is renewed**: a
/// stand-in's life, so a turn that starts just before still has a real token
/// that outlasts it.
pub(crate) const AHEAD: u64 = crate::ai_login::STANDIN_LIFE;

/// **The longest a login goes unrenewed**: a day sooner than Codex's 8.
pub(crate) const KEEP_ALIVE: u64 = 7 * 24 * 60 * 60;

/// **The least time between two renewals a refusal asks for**, per login
/// ([`refused`]): a turn's Codex asks again for each request ChatGPT
/// refuses, and a login ChatGPT goes on refusing is renewed at most once a
/// minute for it.
pub(crate) const REFUSED_GAP: u64 = 60;

/// **The longest a renewal a refusal asks for waits after the last**, and
/// how long without one starts the waits again.
pub(crate) const REFUSED_GAP_MAX: u64 = 60 * 60;

/// **How long a refused token is remembered**, in seconds: past any turn.
const REFUSED_KEPT: u64 = 4 * 60 * 60;

/// **A refusal this soon after a renewal is the old token's** (j2 on #2174):
/// a request the way out sent with it before the turn's grant had the new
/// one comes back refused, and by then the grant holds the new token, so it
/// would be taken as refused. Not counted, so it costs no renewal a minute
/// later.
const REFUSED_SETTLE: u64 = 10;

/// **Codex's own client**, which a ChatGPT login is signed in with (Codex's
/// source; the design's measurement 4).
const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

/// Where a ChatGPT login is renewed.
pub(crate) const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";

/// The longest one exchange takes.
const TIMEOUT: Duration = Duration::from_secs(15);

/// The most of an answer read.
const ANSWER_MAX: usize = 64 * 1024;

/// The longest wait before trying a failed renewal again.
const BACKOFF_MAX: u64 = 60 * 60;

/// **The error codes that end a login** (Codex's source, `login`):
/// OpenAI's three for a refresh token, and RFC 6749's.
const ENDED: [&str; 4] = [
    "refresh_token_reused",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "invalid_grant",
];

/// **Start the renewer**, on a thread of its own: a round each [`TICK`],
/// the first a tick after boot. Called on the runtime, whose handle its
/// exchanges block on.
pub(crate) fn start(home: &Path) {
    let rt = match tokio::runtime::Handle::try_current() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("vilago: the ChatGPT renewer didn't start, so no login is renewed: {e}");
            return;
        }
    };
    let home = home.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("chatgpt-renew".into())
        .spawn(move || {
            let mut tries = Tries::default();
            let way_out = WayOut {
                home: home.clone(),
                rt,
            };
            loop {
                wait_for_a_round(&home);
                round(&home, &way_out, &mut tries, vilago_core::now());
            }
        });
    if let Err(e) = spawned {
        eprintln!("vilago: the ChatGPT renewer didn't start, so no login is renewed: {e:#}");
    }
}

/// **What happened to one login** in a round.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    NotDue,
    /// Dead already: nothing renews it until its person signs in again.
    Dead,
    Renewed,
    /// **Ended just now**, so marked dead, and its person told.
    Died(String),
    /// Tried again later.
    Failed(String),
}

/// **Every ChatGPT login Setup keeps in `home`**, and whose each is.
pub(crate) fn kept(home: &Path) -> Vec<(HumanId, PathBuf)> {
    let mut found: Vec<(HumanId, PathBuf)> = std::fs::read_dir(home.join("secrets"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter_map(|p| {
            let person = crate::credentials::kept_codex_owner(&p)?;
            crate::ai_login::kept_chatgpt(home, Some(&p)).map(|p| (HumanId(person), p))
        })
        .collect();
    found.sort();
    found
}

/// **One round**: each login, renewed if it's due and not waiting after a
/// failure. What happened to each, for the tests.
pub(crate) fn round(
    home: &Path,
    endpoint: &dyn Endpoint,
    tries: &mut Tries,
    now: u64,
) -> Vec<(HumanId, Outcome)> {
    let mut done = Vec::new();
    for (person, login) in kept(home) {
        if tries.waiting(&login, now) {
            continue;
        }
        let outcome = renew(home, &person, &login, endpoint, now);
        match &outcome {
            Outcome::Renewed => {
                tries.worked(&login);
                println!("vilago: {}'s ChatGPT login renewed", person.0);
            }
            Outcome::Died(why) => {
                tries.worked(&login);
                eprintln!("vilago: {}'s ChatGPT login is dead: {why}", person.0);
            }
            Outcome::Failed(why) => {
                let wait = tries.failed(&login, now);
                eprintln!(
                    "vilago: {}'s ChatGPT login wasn't renewed, and is tried again in {wait} s: \
                     {why}",
                    person.0
                );
            }
            Outcome::NotDue | Outcome::Dead => {}
        }
        done.push((person, outcome));
    }
    done
}

/// **Whether the login `v` is due a renewal at `now`**: its access token
/// runs out within [`AHEAD`], or it was last renewed [`KEEP_ALIVE`] ago. One
/// whose times can't be read is due.
pub(crate) fn due(v: &serde_json::Value, now: u64) -> bool {
    let exp = v["tokens"]["access_token"]
        .as_str()
        .and_then(|t| t.split('.').nth(1))
        .and_then(|p| {
            use base64::Engine as _;
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(p.trim_end_matches('='))
                .ok()
        })
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|c| c["exp"].as_u64());
    if exp.is_some_and(|at| now.saturating_add(AHEAD) >= at) {
        return true;
    }
    match last_refresh(v) {
        Some(at) => now >= at.saturating_add(KEEP_ALIVE),
        None => true,
    }
}

/// When the login `v` was last renewed, if that can be read.
fn last_refresh(v: &serde_json::Value) -> Option<u64> {
    v["last_refresh"]
        .as_str()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.timestamp().max(0) as u64)
}

// ---------------------------------------------------------------------------
// A token ChatGPT refused
// ---------------------------------------------------------------------------

/// **What a home's renewer keeps in memory** (t13940; j2 on #2174: state
/// keyed by home is the install's).
#[derive(Default)]
struct RenewalState {
    /// Access tokens ChatGPT refused ([`refused`]), by SHA-256, never the
    /// token, with when, in Unix seconds.
    refused: Mutex<HashMap<[u8; 32], u64>>,
    /// **What wakes the renewer** before its tick: a refusal.
    wake: (Mutex<bool>, Condvar),
    /// **Renewals refusals asked for, per login** ([`may_renew_for_a_refusal`]):
    /// how many in a row, and when the last was, in Unix seconds.
    asked: Mutex<HashMap<PathBuf, (u32, u64)>>,
}

/// `home`'s [`RenewalState`].
fn state(home: &Path) -> &'static RenewalState {
    vilago_core::install::Install::of(home).get::<RenewalState>()
}

fn digest(token: &str) -> [u8; 32] {
    use sha2::Digest as _;
    sha2::Sha256::digest(token.as_bytes()).into()
}

/// **ChatGPT refused `access`, a login's token, in `home`** (t13940): a
/// request the way out sent to `chatgpt.com` with it came back 401. That is
/// harder for an agent to fake than asking the way out for a renewal, which
/// counted before (j2's follow-up on #2174), but it can still cause one: a
/// byte after the placeholder sends the real token out wrong, and ChatGPT
/// refuses it (j2 on #2176). What holds an agent to a few renewals, then
/// one an hour, is the waits [`may_renew_for_a_refusal`] keeps, not this
/// sign. The login holding it is renewed now: the renewer is woken, and
/// [`renew`] takes it as due, within those waits.
///
/// MEASURED on base, 7 Dec: a new sign-in's access token, its `exp` ten
/// days off, was refused as expired two minutes after Setup's check passed
/// on it, and its refresh token still renewed it. The way out answers
/// Codex's own renewal with stand-ins, and the renewer went by the token's
/// `exp` and the week alone, so every Codex turn on it failed until then.
pub(crate) fn refused(home: &Path, access: &str) {
    refused_at(home, access, vilago_core::now());
}

/// [`refused`], at `at`.
fn refused_at(home: &Path, access: &str, at: u64) {
    let st = state(home);
    let new = {
        let mut r = st.refused.lock().unwrap_or_else(|e| e.into_inner());
        r.retain(|_, when| at.saturating_sub(*when) < REFUSED_KEPT);
        r.insert(digest(access), at).is_none()
    };
    if new {
        println!("vilago: ChatGPT refused a Codex turn's sign-in, so its login is renewed now");
    }
    let (woken, bell) = &st.wake;
    *woken.lock().unwrap_or_else(|e| e.into_inner()) = true;
    bell.notify_all();
}

/// **When ChatGPT last refused `access` in `home`** ([`refused`]).
fn refused_when(home: &Path, access: &str) -> Option<u64> {
    state(home)
        .refused
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&digest(access))
        .copied()
}

/// Whether ChatGPT refused `access` in `home` ([`refused`]).
#[cfg(test)]
pub(crate) fn was_refused(home: &Path, access: &str) -> bool {
    refused_when(home, access).is_some()
}

/// **Whether a refusal may renew `login` at `now`** (j2's follow-up on
/// #2174): a minute after the last renewal one asked for, then two, four,
/// up to [`REFUSED_GAP_MAX`], while they keep coming; at once after that
/// long without one. Whatever asks, a login is renewed at most so often.
fn may_renew_for_a_refusal(home: &Path, login: &Path, now: u64) -> bool {
    let asked = state(home).asked.lock().unwrap_or_else(|e| e.into_inner());
    match asked.get(login) {
        Some(&(n, at)) if now < at.saturating_add(REFUSED_GAP_MAX) => {
            let wait = REFUSED_GAP
                .saturating_mul(1 << n.saturating_sub(1).min(16))
                .min(REFUSED_GAP_MAX);
            now >= at.saturating_add(wait)
        }
        _ => true,
    }
}

/// **A refusal renewed `login` at `now`**: one more in a row, or the first
/// after [`REFUSED_GAP_MAX`] without one.
fn renewed_for_a_refusal(home: &Path, login: &Path, now: u64) {
    let mut asked = state(home).asked.lock().unwrap_or_else(|e| e.into_inner());
    let (n, at) = asked.entry(login.to_path_buf()).or_insert((0, now));
    if now >= at.saturating_add(REFUSED_GAP_MAX) {
        *n = 0;
    }
    *n += 1;
    *at = now;
}

/// **`home`'s renewer's wait for its next round**: a [`TICK`], or less when
/// a refusal wakes it.
fn wait_for_a_round(home: &Path) {
    let (woken, bell) = &state(home).wake;
    let held = woken.lock().unwrap_or_else(|e| e.into_inner());
    let (mut held, _) = bell
        .wait_timeout_while(held, TICK, |woken| !*woken)
        .unwrap_or_else(|e| e.into_inner());
    *held = false;
}

/// **Renew `person`'s login at `login` if it's due**, holding its lock
/// throughout.
pub(crate) fn renew(
    home: &Path,
    person: &HumanId,
    login: &Path,
    endpoint: &dyn Endpoint,
    now: u64,
) -> Outcome {
    let lock = crate::credentials::kept_lock(login);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    if dead(login).is_some() {
        return Outcome::Dead;
    }
    let mut v = match read(login) {
        Ok(v) => v,
        Err(e) => return Outcome::Failed(format!("{e:#}")),
    };
    let token = v["tokens"]["access_token"].as_str().unwrap_or_default();
    // **Or ChatGPT refused the token it holds** (t13940): not in the seconds
    // after its renewal, when the old one's refusals are still coming back,
    // and not sooner than the waits after the last renewal a refusal asked
    // for allow ([`may_renew_for_a_refusal`]).
    let by_times = due(&v, now);
    let last = last_refresh(&v);
    let asked = !by_times
        && refused_when(home, token).is_some_and(|at| {
            last.is_none_or(|l| {
                at >= l.saturating_add(REFUSED_SETTLE) && now >= l.saturating_add(REFUSED_GAP)
            })
        })
        && may_renew_for_a_refusal(home, login, now);
    if !asked && !by_times {
        return Outcome::NotDue;
    }
    let Some(refresh) = v["tokens"]["refresh_token"].as_str().map(Secret::from) else {
        return Outcome::Failed("the login has no refresh token".into());
    };
    let old = v["tokens"]["access_token"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let answer = match endpoint.post(person, body(&refresh)) {
        Ok((status, body)) => read_answer(status, &body),
        Err(e) => return Outcome::Failed(format!("{e:#}")),
    };
    match answer {
        Answer::Fresh(fresh) => {
            let t = &mut v["tokens"];
            t["access_token"] = fresh.access.expose().into();
            if let Some(r) = &fresh.refresh {
                t["refresh_token"] = r.expose().into();
            }
            if let Some(id) = &fresh.id {
                t["id_token"] = id.expose().into();
            }
            v["last_refresh"] = stamp(now).into();
            let bytes = zeroize::Zeroizing::new(v.to_string());
            if let Err(e) = vilago_core::atomic::replace(login, bytes.as_bytes(), Some(0o600)) {
                return Outcome::Failed(format!("keeping the renewed login: {e:#}"));
            }
            crate::held::ai_login_renewed(home, &old, &fresh.access);
            if asked {
                renewed_for_a_refusal(home, login, now);
            }
            Outcome::Renewed
        }
        Answer::Ended(code) => {
            let why = format!("ChatGPT ended the sign-in ({code})");
            if let Err(e) = mark_dead(login, &why, now) {
                return Outcome::Failed(format!("marking the login dead: {e:#}"));
            }
            crate::health::record(
                home,
                crate::health::Whose::Person(person),
                &vilago_core::claudelogins::codex_name_for(person),
                now,
                now,
                &crate::health::Outcome::Refused(why.clone()),
            );
            crate::questions::tell_person_later(person, said_dead());
            Outcome::Died(why)
        }
        Answer::Again(why) => Outcome::Failed(why),
    }
}

/// **What a person is told when their ChatGPT login ends**, at most once:
/// the mark on disk keeps it from being said again.
pub(crate) fn said_dead() -> String {
    // As a dead Ponto grant's is (`ponto_refresh::said_dead`; the design).
    "Your agents on Codex can't answer any more: ChatGPT ended your sign-in. To use it again, \
     sign in to ChatGPT again from Setup in the Vilago app: Codex, then Sign in again."
        .into()
}

/// The login, read whole and bounded.
fn read(login: &Path) -> Result<serde_json::Value> {
    let bytes = zeroize::Zeroizing::new(
        std::fs::read(login).with_context(|| format!("reading {}", login.display()))?,
    );
    anyhow::ensure!(bytes.len() <= 64 * 1024, "{} is too long", login.display());
    serde_json::from_slice(&bytes).with_context(|| format!("{} isn't JSON", login.display()))
}

/// `now` as Codex writes `last_refresh`.
fn stamp(now: u64) -> String {
    chrono::DateTime::from_timestamp(now as i64, 0)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_default()
}

/// **Codex's renewal**, as it sends one (the design's measurement 4).
fn body(refresh: &Secret) -> Vec<u8> {
    serde_json::json!({
        "client_id": CLIENT_ID,
        "grant_type": "refresh_token",
        "refresh_token": refresh.expose(),
    })
    .to_string()
    .into_bytes()
}

// ---------------------------------------------------------------------------
// A dead login
// ---------------------------------------------------------------------------

/// **Where a login's death is marked**: hidden beside it, so it's never
/// taken for a login, and it's gone when a sign-in replaces it.
fn dead_mark(login: &Path) -> PathBuf {
    let name = login
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    login.with_file_name(format!(".{name}.dead"))
}

/// **Why the login at `login` is dead**, if it is: what ended it.
pub(crate) fn dead(login: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dead_mark(login)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(
        v["why"]
            .as_str()
            .unwrap_or("ChatGPT ended the sign-in")
            .to_string(),
    )
}

/// **Mark the login at `login` dead**, for `why`.
pub(crate) fn mark_dead(login: &Path, why: &str, now: u64) -> Result<()> {
    let j = serde_json::json!({"at": now, "why": why}).to_string();
    vilago_core::atomic::replace(&dead_mark(login), j.as_bytes(), Some(0o600))
}

/// **A new login at `login` is alive** (a sign-in in Setup, or a refresh
/// the model list's Codex made): its death, if marked, is forgotten.
pub(crate) fn alive_again(login: &Path) {
    let _ = std::fs::remove_file(dead_mark(login));
}

// ---------------------------------------------------------------------------
// The exchange
// ---------------------------------------------------------------------------

/// **Where a renewal is sent**: [`WayOut`], or in tests a stand-in.
pub(crate) trait Endpoint {
    /// POST `person`'s renewal, `body`, to [`TOKEN_URL`], and the answer's
    /// status and body.
    fn post(&self, person: &HumanId, body: Vec<u8>) -> Result<(u16, Vec<u8>)>;
}

/// **[`TOKEN_URL`], through the way out**: the harness's own request, on a
/// grant of its own (`proxy::send_renewal`). Blocking, on the renewer's own
/// thread, on the runtime's handle.
pub(crate) struct WayOut {
    pub(crate) home: PathBuf,
    pub(crate) rt: tokio::runtime::Handle,
}

impl Endpoint for WayOut {
    fn post(&self, person: &HumanId, body: Vec<u8>) -> Result<(u16, Vec<u8>)> {
        use crate::proxy::NotSent;
        let req = crate::proxy::Outgoing {
            method: reqwest::Method::POST,
            url: TOKEN_URL.into(),
            headers: vec![
                ("accept".into(), "application/json".into()),
                ("content-type".into(), "application/json".into()),
                ("user-agent".into(), "vilago".into()),
            ],
            body: Some(body),
        };
        let a = match self.rt.block_on(crate::proxy::send_renewal(
            &self.home,
            person,
            crate::ai_login::AUTH,
            "POST /oauth/token",
            req,
            TIMEOUT,
        )) {
            Ok(a) => a,
            Err(NotSent::Off) => bail!("the way out isn't running, so it waits for it"),
            Err(NotSent::Refused(why)) => bail!("the way out refused it: {why}"),
            Err(NotSent::Failed(why)) => bail!("asking auth.openai.com: {why}"),
        };
        if a.cut || a.body.len() > ANSWER_MAX {
            bail!("auth.openai.com's answer is longer than {ANSWER_MAX} bytes");
        }
        Ok((a.status, a.body))
    }
}

/// A renewal's tokens.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Fresh {
    pub(crate) access: Secret,
    pub(crate) refresh: Option<Secret>,
    pub(crate) id: Option<Secret>,
}

/// **What `auth.openai.com` said**, in the harness's words.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Fresh(Fresh),
    /// **The login is ended**, by the code that says so.
    Ended(String),
    /// Anything else: try again later.
    Again(String),
}

/// **Read a renewal's answer**: its error code where it gives one -- as
/// `error`, `error.code` or `code`, whichever shape OpenAI answers in -- and
/// said only when it's a plain one; never its description.
pub(crate) fn read_answer(status: u16, body: &[u8]) -> Answer {
    let v: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v @ serde_json::Value::Object(_)) => v,
        _ => {
            return Answer::Again(format!(
                "auth.openai.com answered {status} with something that isn't JSON"
            ))
        }
    };
    let code = v["error"]
        .as_str()
        .or_else(|| v["error"]["code"].as_str())
        .or_else(|| v["code"].as_str());
    if let Some(code) = code {
        let plain = !code.is_empty()
            && code.len() <= 40
            && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
        let code = if plain { code } else { "an error" };
        if ENDED.contains(&code) {
            return Answer::Ended(code.to_string());
        }
        return Answer::Again(format!("auth.openai.com answered {status}: {code}"));
    }
    if v.get("error").is_some() || !(200..300).contains(&status) {
        return Answer::Again(format!("auth.openai.com answered {status}"));
    }
    let text = |k: &str| {
        v.get(k)
            .and_then(|s| s.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(Secret::from)
    };
    let Some(access) = text("access_token") else {
        return Answer::Again("auth.openai.com answered with no access token".into());
    };
    Answer::Fresh(Fresh {
        access,
        refresh: text("refresh_token"),
        id: text("id_token"),
    })
}

// ---------------------------------------------------------------------------
// Trying again
// ---------------------------------------------------------------------------

/// **Logins whose renewal failed, and when each is tried again**: a tick
/// later after the first failure, twice that after each next one, up to
/// [`BACKOFF_MAX`]. In memory: a restart tries each at once.
#[derive(Default)]
pub(crate) struct Tries(HashMap<PathBuf, (u32, u64)>);

impl Tries {
    fn waiting(&self, login: &Path, now: u64) -> bool {
        self.0.get(login).is_some_and(|(_, at)| now < *at)
    }

    /// One more failure: how long until it's tried again, in seconds.
    fn failed(&mut self, login: &Path, now: u64) -> u64 {
        let (n, at) = self.0.entry(login.to_path_buf()).or_insert((0, now));
        let wait = TICK
            .as_secs()
            .saturating_mul(1 << (*n).min(16))
            .min(BACKOFF_MAX);
        *n += 1;
        *at = now.saturating_add(wait);
        wait
    }

    fn worked(&mut self, login: &Path) {
        self.0.remove(login);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_login::tests::{chatgpt_login, kept_in, ACCESS, REFRESH_REAL};

    /// Unix seconds at `day` of November 2026, midnight UTC.
    fn nov(day: u32) -> u64 {
        chrono::NaiveDate::from_ymd_opt(2026, 11, day)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp() as u64
    }

    /// **A stand-in `auth.openai.com`**: each renewal it's sent, kept, and
    /// answered by `answer` with how many came before, after `delay`.
    struct StandIn {
        sent: std::sync::Mutex<Vec<String>>,
        delay: Duration,
        answer: Box<dyn Fn(usize) -> (u16, String) + Send + Sync>,
    }

    impl StandIn {
        fn new(
            delay: Duration,
            answer: impl Fn(usize) -> (u16, String) + Send + Sync + 'static,
        ) -> Self {
            StandIn {
                sent: Default::default(),
                delay,
                answer: Box::new(answer),
            }
        }

        fn sent(&self) -> Vec<String> {
            self.sent.lock().unwrap().clone()
        }
    }

    impl Endpoint for StandIn {
        fn post(&self, _: &HumanId, body: Vec<u8>) -> Result<(u16, Vec<u8>)> {
            let n = {
                let mut s = self.sent.lock().unwrap();
                s.push(String::from_utf8(body).unwrap());
                s.len() - 1
            };
            std::thread::sleep(self.delay);
            let (status, body) = (self.answer)(n);
            Ok((status, body.into_bytes()))
        }
    }

    /// A renewal's answer, rotating: access and refresh tokens numbered `n`.
    fn rotated(n: usize) -> (u16, String) {
        (
            200,
            serde_json::json!({"access_token": format!("NEW-ACCESS-{n}"),
                "refresh_token": format!("NEW-REFRESH-{n}"), "id_token": format!("NEW-ID-{n}"),
                "expires_in": 864000, "token_type": "Bearer"})
            .to_string(),
        )
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn login_at(p: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    /// **Two renewals at once spend the refresh token once** (#1966 step
    /// 2): OpenAI's are single-use, so the second waits for the first,
    /// holding the login's lock, and finds it renewed and not due. The
    /// rotated refresh token is kept, with the new access and id tokens, and
    /// when.
    #[test]
    fn two_renewals_at_once_spend_the_refresh_token_once() {
        let home = vilago_core::test_support::scratch("renew-once");
        let login = kept_in(&home);
        let at: &'static StandIn =
            Box::leak(Box::new(StandIn::new(Duration::from_millis(300), rotated)));
        let now = nov(28);
        let (h1, l1) = (home.clone(), login.clone());
        let a = std::thread::spawn(move || renew(&h1, &yuki(), &l1, at, now));
        std::thread::sleep(Duration::from_millis(50));
        let b = renew(&home, &yuki(), &login, at, now);
        let a = a.join().unwrap();
        let mut outcomes = [a, b];
        outcomes.sort_by_key(|o| format!("{o:?}"));
        assert_eq!(outcomes, [Outcome::NotDue, Outcome::Renewed]);
        let sent = at.sent();
        assert_eq!(sent.len(), 1, "spent twice: {sent:?}");
        let body: serde_json::Value = serde_json::from_str(&sent[0]).unwrap();
        assert_eq!(body["refresh_token"], REFRESH_REAL);
        assert_eq!(body["grant_type"], "refresh_token");
        assert_eq!(body["client_id"], CLIENT_ID);
        let v = login_at(&login);
        assert_eq!(v["tokens"]["refresh_token"], "NEW-REFRESH-0");
        assert_eq!(v["tokens"]["access_token"], "NEW-ACCESS-0");
        assert_eq!(v["tokens"]["id_token"], "NEW-ID-0");
        assert_eq!(
            v["tokens"]["account_id"], "acct-madeup",
            "the rest as it was"
        );
        assert_eq!(v["last_refresh"], stamp(now));
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&login).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    /// **A login whose token ChatGPT refused is renewed now** (t13940),
    /// whatever its times say: once, as its new token isn't refused, and not
    /// for the old one refused again. A new token refused within a minute of
    /// its renewal waits that minute, and one in the seconds after it isn't
    /// counted. Another home's refusal isn't this one's.
    #[test]
    fn a_login_whose_token_chatgpt_refused_is_renewed_now() {
        let home = vilago_core::test_support::scratch("renew-refused");
        let login = kept_in(&home);
        let at = StandIn::new(Duration::ZERO, rotated);
        let now = nov(21);
        let other = vilago_core::test_support::scratch("renew-refused-other");
        let theirs = kept_in(&other);
        assert_eq!(
            renew(&home, &yuki(), &login, &at, now),
            Outcome::NotDue,
            "by its times"
        );
        refused(&home, ACCESS);
        assert!(was_refused(&home, ACCESS));
        assert_eq!(
            renew(&other, &yuki(), &theirs, &at, now),
            Outcome::NotDue,
            "another home"
        );
        assert_eq!(renew(&home, &yuki(), &login, &at, now), Outcome::Renewed);
        assert_eq!(login_at(&login)["tokens"]["access_token"], "NEW-ACCESS-0");
        refused(&home, ACCESS);
        assert_eq!(
            renew(&home, &yuki(), &login, &at, now + 1),
            Outcome::NotDue,
            "the old one"
        );
        refused_at(&home, "NEW-ACCESS-0", now + REFUSED_SETTLE - 1);
        assert_eq!(
            renew(&home, &yuki(), &login, &at, now + 2 * REFUSED_GAP),
            Outcome::NotDue,
            "refused in the seconds after its renewal: the old one's"
        );
        refused_at(&home, "NEW-ACCESS-0", now + REFUSED_SETTLE);
        assert_eq!(
            renew(&home, &yuki(), &login, &at, now + REFUSED_GAP - 1),
            Outcome::NotDue,
            "within a minute of its renewal"
        );
        assert_eq!(
            renew(&home, &yuki(), &login, &at, now + REFUSED_GAP),
            Outcome::Renewed
        );
        assert_eq!(at.sent().len(), 2);
    }

    /// **Renewals refusals ask for back off while they keep coming** (j2's
    /// follow-up on #2174): after each, the next waits a minute, then two,
    /// four, up to an hour, so nothing can renew a login every minute for
    /// as long as a turn runs. An hour without one starts again at once.
    #[test]
    fn renewals_refusals_ask_for_back_off_while_they_keep_coming() {
        let home = vilago_core::test_support::scratch("renew-backoff");
        let login = kept_in(&home);
        let at = StandIn::new(Duration::ZERO, rotated);
        let t = nov(21);
        let renew_at = |now: u64| renew(&home, &yuki(), &login, &at, now);
        refused_at(&home, ACCESS, t);
        assert_eq!(renew_at(t), Outcome::Renewed, "the first at once");
        let mut last = t;
        for (n, gap) in [(0, 60), (1, 120), (2, 240), (3, 480)] {
            refused_at(&home, &format!("NEW-ACCESS-{n}"), last + 30);
            assert_eq!(renew_at(last + gap - 1), Outcome::NotDue, "before {gap} s");
            assert_eq!(renew_at(last + gap), Outcome::Renewed, "at {gap} s");
            last += gap;
        }
        refused_at(&home, "NEW-ACCESS-4", last + REFUSED_GAP_MAX);
        assert_eq!(
            renew_at(last + REFUSED_GAP_MAX),
            Outcome::Renewed,
            "an hour without one"
        );
        // The waits started again: the next is a minute off, not the 32
        // minutes it would be after six in a row (j2 on #2176).
        last += REFUSED_GAP_MAX;
        refused_at(&home, "NEW-ACCESS-5", last + 30);
        assert_eq!(
            renew_at(last + REFUSED_GAP),
            Outcome::Renewed,
            "a minute after the hour's"
        );
        assert_eq!(at.sent().len(), 7);
    }

    /// **A refusal wakes the renewer** (t13940): its round comes at once,
    /// not a tick later, so the turn that was refused gets the new token.
    #[test]
    fn a_refusal_wakes_the_renewer_before_its_tick() {
        let home = vilago_core::test_support::scratch("renew-wake");
        let h = home.clone();
        let waited = std::thread::spawn(move || {
            let start = std::time::Instant::now();
            wait_for_a_round(&h);
            start.elapsed()
        });
        std::thread::sleep(Duration::from_millis(300));
        refused(&home, "WAKE-made-up");
        assert!(waited.join().unwrap() < TICK / 2);
    }

    /// **A login is renewed well before Codex would**: within a stand-in's
    /// life of its access token's `exp`, or a week after its last renewal.
    /// One renewed since isn't, and one with no time it can read is.
    #[test]
    fn a_login_is_due_before_codex_would_renew_it() {
        let mut v: serde_json::Value = serde_json::from_str(&chatgpt_login()).unwrap();
        assert!(!due(&v, nov(21)), "a day after its last renewal");
        assert!(due(&v, nov(27)), "a week after");
        let jwt = |exp: u64| {
            use base64::Engine as _;
            let b = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
            format!(
                "{}.{}.{}",
                b("{}"),
                b(&format!(r#"{{"exp":{exp}}}"#)),
                b("sig")
            )
        };
        v["tokens"]["access_token"] = jwt(nov(21) + AHEAD - 1).into();
        assert!(due(&v, nov(21)), "its access token about to run out");
        v["tokens"]["access_token"] = jwt(nov(21) + AHEAD + 60).into();
        assert!(!due(&v, nov(21)));
        v["last_refresh"] = "yesterday".into();
        assert!(due(&v, nov(21)), "a time it can't read");
    }

    /// **A login OpenAI ended is dead, said once, and never renewed again**
    /// (#1966 step 2): marked beside it, Setup shows it not working, its
    /// person is told once, and the next round sends nothing. A new sign-in
    /// makes it alive again.
    #[test]
    fn an_ended_login_is_dead_said_once_and_never_renewed_again() {
        let home = vilago_core::test_support::scratch("renew-dead");
        let login = kept_in(&home);
        let told = || {
            crate::questions::waiting_for(&yuki())
                .iter()
                .filter(|t| *t == &said_dead())
                .count()
        };
        let before = told();
        let at = StandIn::new(Duration::ZERO, |_| {
            (
                401,
                serde_json::json!({"error": {"message": "Your refresh token has already been used",
                    "type": "invalid_request_error", "code": "refresh_token_reused"}})
                .to_string(),
            )
        });
        let mut tries = Tries::default();
        let r = round(&home, &at, &mut tries, nov(28));
        assert_eq!(
            r,
            [(
                yuki(),
                Outcome::Died("ChatGPT ended the sign-in (refresh_token_reused)".into())
            )]
        );
        assert!(dead(&login).is_some());
        assert_eq!(
            login_at(&login)["tokens"]["access_token"],
            ACCESS,
            "kept as it was"
        );
        let works = crate::health::Health::load(&home)
            .works(crate::health::Whose::Person(&yuki()), "codex-yuki");
        assert_eq!(works, Some(false), "Setup says sign in again");
        assert_eq!(told(), before + 1);
        let r = round(&home, &at, &mut tries, nov(28) + 3600);
        assert_eq!(r, [(yuki(), Outcome::Dead)]);
        assert_eq!(at.sent().len(), 1, "a dead login was renewed again");
        assert_eq!(told(), before + 1, "said once");
        crate::credentials::keep_codex_login(&login, chatgpt_login().as_bytes()).unwrap();
        assert!(dead(&login).is_none(), "a new sign-in is alive");
    }

    /// **Anything but an end is tried again later**: a 5xx, an answer that
    /// isn't JSON, or one with no access token. The login stays as it was.
    #[test]
    fn a_failed_renewal_is_tried_again_later() {
        let home = vilago_core::test_support::scratch("renew-again");
        let login = kept_in(&home);
        let at = StandIn::new(Duration::ZERO, |_| (503, "<html>down</html>".into()));
        let mut tries = Tries::default();
        let r = round(&home, &at, &mut tries, nov(28));
        assert!(matches!(&r[..], [(_, Outcome::Failed(_))]), "{r:?}");
        assert!(
            round(&home, &at, &mut tries, nov(28) + 30).is_empty(),
            "waits"
        );
        assert_eq!(at.sent().len(), 1);
        assert_eq!(login_at(&login)["tokens"]["refresh_token"], REFRESH_REAL);
        assert!(dead(&login).is_none());
        for (status, body, ended) in [
            (400, r#"{"error":"invalid_grant"}"#, true),
            (401, r#"{"error":{"code":"refresh_token_expired"}}"#, true),
            (401, r#"{"code":"refresh_token_invalidated"}"#, true),
            (500, r#"{"error":"server_error"}"#, false),
            (200, r#"{"token_type":"Bearer"}"#, false),
            (200, r#"{"error":{"code":"Not A Plain Code"}}"#, false),
        ] {
            let a = read_answer(status, body.as_bytes());
            assert_eq!(matches!(a, Answer::Ended(_)), ended, "{body}: {a:?}");
            if !ended {
                assert!(matches!(a, Answer::Again(_)), "{body}: {a:?}");
            }
        }
    }

    /// **Only the logins Setup keeps are renewed**: a person's ChatGPT one,
    /// not an operator's file in `secrets/`, nor an API key.
    #[test]
    fn only_the_chatgpt_logins_setup_keeps_are_renewed() {
        let home = vilago_core::test_support::scratch("renew-which");
        kept_in(&home);
        std::fs::write(
            home.join("secrets").join("codex-auth.json"),
            chatgpt_login(),
        )
        .unwrap();
        std::fs::write(
            home.join("secrets").join("sam-codex-sam"),
            r#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-made-up","tokens":null}"#,
        )
        .unwrap();
        let found: Vec<HumanId> = kept(&home).into_iter().map(|(p, _)| p).collect();
        assert_eq!(found, [yuki()]);
    }
}
