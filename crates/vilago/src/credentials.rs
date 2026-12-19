use crate::claude_code::TOKEN_FD;
use crate::state::dirs_home;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::EventKind;
use vilago_core::Timeline;

/// Should the operator's credential be copied over the agent's copy?
///
/// Pure, so the rule that silenced the whole install can be tested without
/// touching a real credential.
///
/// **Yes when the operator's is newer.** Comparing mtimes rather than always
/// copying is what lets an AGENT keep a refresh of its own: if its copy is the
/// newer one it is not overwritten. And when a time cannot be read at all the
/// answer is yes, because the two outcomes are not symmetric -- a redundant
/// copy costs nothing, and a stale credential is an agent that never speaks
/// again.
/// Whether a seeded credentials file holds a credential at all.
///
/// **A file can exist, parse, and hold nothing.** MEASURED on the live install
/// 2026-09-23: j1's and j6's `.credentials.json` had every key present and both
/// `accessToken` and `refreshToken` empty -- a logged-out file the CLI wrote
/// over the seeded copy. Nothing detected that state.
///
/// The paths are named rather than walked, so a provider renaming a field
/// turns a test red instead of quietly making every file look empty.
pub(crate) fn holds_a_credential(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| credential_at(&v))
}

/// **How much of an agent's own copy of a login is read** (#1003): the same
/// as copy-back reads ([`copy_back_codex`]).
const AGENT_COPY_BYTES: u64 = 64 * 1024;

/// An agent's own copy of a login, `<cfg>/<name>`, read as one of its files
/// is (#1003): its config folder is its own to write, so not through a link,
/// never waiting on a FIFO -- seeding runs on an async worker -- and no more
/// than [`AGENT_COPY_BYTES`] of it. `None` for anything else.
fn agent_copy(cfg: &Path, name: &str) -> Option<serde_json::Value> {
    crate::turn_spawned::read_in_agent_dir(cfg, name, AGENT_COPY_BYTES)
        .and_then(|t| serde_json::from_str(&t).ok())
}

/// [`holds_a_credential`] for an agent's own copy, read as [`agent_copy`].
pub(crate) fn holds_a_credential_in(cfg: &Path, name: &str) -> bool {
    agent_copy(cfg, name).is_some_and(|v| credential_at(&v))
}

/// Whether `v` is a login with a token in it.
fn credential_at(v: &serde_json::Value) -> bool {
    const WHERE: &[&[&str]] = &[
        // claude-code
        &["claudeAiOauth", "accessToken"],
        &["claudeAiOauth", "refreshToken"],
        // codex
        &["tokens", "access_token"],
        &["tokens", "refresh_token"],
        &["OPENAI_API_KEY"],
    ];
    WHERE.iter().any(|keys| non_empty_at(v, keys))
}

/// Whether `v` has a non-blank string at the path `keys`.
pub(crate) fn non_empty_at(v: &serde_json::Value, keys: &[&str]) -> bool {
    let mut cur = v;
    for k in keys {
        match cur.get(k) {
            Some(next) => cur = next,
            None => return false,
        }
    }
    cur.as_str().is_some_and(|t| !t.trim().is_empty())
}

/// Whether the login at `path` holds a refresh token (#269).
///
/// **A copied refresh token is a shared one.** Each use rotates it and
/// invalidates every other copy. MEASURED 2026-09-23 on the live install: j6
/// refreshed at midnight, and at the shared access token's expiry j1 and j2
/// both tried the dead token and were logged out 1.28 seconds apart. So a login
/// holding one must not be copied into agents; one with only an access token
/// or an API key can be, because nothing in it rotates.
///
/// Both shapes: claude's `claudeAiOauth.refreshToken`, codex's
/// `tokens.refresh_token`. Unreadable or unparseable is `false` -- there is
/// nothing to share -- and `holds_a_credential` is what reports it.
pub(crate) fn holds_a_refresh_token(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    non_empty_at(&v, &["claudeAiOauth", "refreshToken"])
        || non_empty_at(&v, &["tokens", "refresh_token"])
}

/// A claude agent with no login of its own, refused a copy of the host's
/// (#269).
///
/// A type, so the turn's failure path can say this text to the room instead
/// of `explain_failure`'s guess, which would read "oauth" in it and call it
/// an expired login.
#[derive(Debug)]
pub(crate) struct NoOwnLogin(pub(crate) String);

impl std::fmt::Display for NoOwnLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoOwnLogin {}

/// **A Codex agent declining a turn that isn't its person's** (#1250; Yuki,
/// 2026-10-25), in the words the room is told.
///
/// Codex reads its login from `auth.json` in its own folder and keeps its
/// shell, so any turn of it can print that file: the person's ChatGPT login,
/// refresh token and all. Claude is handed its token on a descriptor and has
/// no such file. A type, as [`NoOwnLogin`] is, so the failure path says this
/// text and not `explain_failure`'s guess.
#[derive(Debug)]
pub(crate) struct CodexDeclines(pub(crate) String);

impl std::fmt::Display for CodexDeclines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CodexDeclines {}

/// The warning for a codex login that is copied though it holds a refresh
/// token, or `None` if `src` has already been warned about by this process.
///
/// **Warned, not refused** (Yuki, #269). Claude has a login that does not
/// rotate -- a setup-token, renewable from chat -- so its copy is refused.
/// Codex's only such login is an API key, and refusing the copy would stop
/// every agent on a ChatGPT-plan codex login outright. Once per path per
/// process, because this runs on every turn.
pub(crate) fn codex_refresh_warning(src: &Path) -> Option<String> {
    // **Not for a person's kept login** (#986): a refresh in any agent is
    // copied back to it ([`after_codex_run`]), which is the answer to what
    // this warns about.
    if kept_codex_owner(src).is_some() {
        return None;
    }
    static WARNED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
        std::sync::OnceLock::new();
    let first = WARNED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(src.to_path_buf());
    first.then(|| {
        format!(
            "vilago: {} holds a refresh token, and every codex agent is given a copy of it. \
             The first to refresh rotates it and the others are logged out (#269). Log \
             codex in with an API key instead, which does not rotate.",
            src.display()
        )
    })
}

/// **A codex ChatGPT login as codex writes it, for tests** (#986): for
/// `account`, with refresh token `refresh`, refreshed `at`. Its tokens are
/// JWT-shaped and name `claimed` in OpenAI's claim, as a real login's name
/// its own account (MEASURED on home, 2026-10-10: the id and access tokens
/// both carry `https://api.openai.com/auth`.`chatgpt_account_id`, equal to
/// `tokens.account_id`).
#[cfg(test)]
pub(crate) fn chatgpt_login_for_tests(
    account: &str,
    claimed: &str,
    refresh: &str,
    at: &str,
) -> String {
    use base64::Engine as _;
    let jwt = |kind: &str| {
        let claims = serde_json::json!({"https://api.openai.com/auth": {"chatgpt_account_id": claimed}, "kind": kind});
        format!(
            "e30.{}.sig",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string())
        )
    };
    serde_json::json!({"auth_mode": "chatgpt", "OPENAI_API_KEY": null,
        "tokens": {"id_token": jwt("id"), "access_token": jwt(&format!("access-{refresh}")),
            "refresh_token": refresh, "account_id": account},
        "last_refresh": at})
    .to_string()
}

/// **Whether `kept` is a person's kept codex login** (#986): one in the
/// home's `secrets/`, where Setup keeps it.
pub(crate) fn is_kept_codex_login(home: &Path, kept: &Path) -> bool {
    kept.parent() == Some(home.join("secrets").as_path()) && kept_codex_owner(kept).is_some()
}

/// **Keep a person's codex login** (#990 review): whole, at 0600, under the
/// copy-back's own lock, so a copy-back that read the old login cannot write
/// it over this one. `secrets/` may not be there yet on an install nobody
/// has added a key to.
pub(crate) fn keep_codex_login(kept: &Path, bytes: &[u8]) -> Result<()> {
    let lock = kept_lock(kept);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = kept.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("making {}", d.display()))?;
    }
    vilago_core::atomic::replace(kept, bytes, Some(0o600))
        .with_context(|| format!("writing {}", kept.display()))?;
    // **A new sign-in is alive** (#1966 step 2): what the renewer marked
    // dead before it is forgotten.
    crate::ai_renewal::alive_again(kept);
    Ok(())
}

/// **Whose kept codex login `path` is** (#990 review): the person `p` of
/// `secrets/<p>-codex-<p>`, the file Setup keeps -- the one rule copy-back,
/// the reseed and the warning share. Any other file, in `secrets/` or not,
/// is nobody's.
pub(crate) fn kept_codex_owner(path: &Path) -> Option<String> {
    if path.parent().and_then(Path::file_name) != Some(std::ffi::OsStr::new("secrets")) {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    // `<p>-codex-<p>`: the person is the first half, whatever is in it (#990
    // minors review: `yuki-codex`'s is `yuki-codex-codex-yuki-codex`).
    let half = name.len().checked_sub("-codex-".len())? / 2;
    let p = name.get(..half)?;
    (!p.is_empty() && name == format!("{p}-codex-{p}")).then(|| p.to_string())
}

/// **After codex ran on a copy of `kept`, in `agent_cfg`** (#986): the
/// copy-back ([`copy_back_codex`]), when `kept` is a login kept in the home's
/// `secrets/` -- a person's, from Setup. The host's own login is copied into
/// agents with [`codex_refresh_warning`], as before, and nothing comes back
/// to it. Never fails what ran: an error is logged.
pub(crate) fn after_codex_run(home: &Path, kept: &Path, agent_cfg: &Path) {
    if !is_kept_codex_login(home, kept) {
        return;
    }
    match copy_back_codex(agent_cfg, kept) {
        Ok(true) => println!(
            "vilago: a refreshed codex login went back to {}",
            kept.display()
        ),
        Ok(false) => {}
        Err(e) => eprintln!(
            "vilago: copying a refreshed codex login back to {}: {e:#}",
            kept.display()
        ),
    }
}

/// **Copy a codex login refreshed in an agent's `CODEX_HOME` back to the one
/// it was given from** (#986). Whether it was copied.
///
/// A ChatGPT login's refresh token rotates. Codex refreshes about every 8
/// days, or on a 401, and writes the new tokens to its own `auth.json`
/// (OpenAI's "CI/CD auth"): the agent's copy. Left there, the kept login
/// holds a refresh token the refresh has just spent, and every agent given
/// it from then on is logged out. Copied back, it reaches each of the
/// person's agents at its next turn, as [`seed_codex_auth`] gives the newer
/// file.
///
/// **Only a refresh of the same login.** The agent's directory is its own to
/// write, so what is in it is not trusted: a ChatGPT login with its tokens,
/// for the same `account_id`, refreshed (`last_refresh`) later than the kept
/// one. Read without following a symlink, and bounded; written whole at 0600;
/// one at a time per kept login.
pub(crate) fn copy_back_codex(agent_cfg: &Path, kept: &Path) -> Result<bool> {
    let Some(text) = crate::turn_spawned::read_in_agent_dir(agent_cfg, "auth.json", 64 * 1024)
    else {
        return Ok(false);
    };
    keep_if(&text, kept)
}

/// **The login at `kept` replaced by `text`**, under the copy-back's lock,
/// if `text` is that login [`refreshed`]. In `secrets/`, a folder only the
/// harness writes: its lock beside it, as [`keep_codex_login`] takes it.
fn keep_if(text: &str, kept: &Path) -> Result<bool> {
    let lock = kept_lock(kept);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(new) = serde_json::from_str::<serde_json::Value>(text) else {
        return Ok(false);
    };
    let Some(old) = read_kept(kept)? else {
        return Ok(false);
    };
    if !refreshed(&old, &new) {
        return Ok(false);
    }
    vilago_core::atomic::replace(kept, text.as_bytes(), Some(0o600))
        .with_context(|| format!("writing {}", kept.display()))?;
    crate::ai_renewal::alive_again(kept);
    Ok(true)
}

/// **The login kept at `kept`**: `None` if it isn't JSON.
///
/// **As a file, never through a link, and no more than a login holds**
/// (deploy's review of #1114, note 2): a FIFO here hung the thread that
/// dropped a ring note's throwaway config, and a link was followed.
fn read_kept(kept: &Path) -> Result<Option<serde_json::Value>> {
    let was = kept
        .parent()
        .zip(kept.file_name())
        .ok_or_else(|| anyhow::anyhow!("{} names no file", kept.display()))
        .and_then(|(dir, name)| {
            let f = vilago_core::atomic::open_regular_beneath(dir, Path::new(name))?;
            let mut b = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(f, 64 * 1024), &mut b)?;
            Ok(b)
        })
        .with_context(|| format!("reading {} as a file", kept.display()))?;
    Ok(serde_json::from_slice(&was).ok())
}

/// Whether `new` is `old` refreshed: both ChatGPT logins for the same
/// account, `new` with its tokens and a later `last_refresh`.
fn refreshed(old: &serde_json::Value, new: &serde_json::Value) -> bool {
    let chatgpt = |v: &serde_json::Value| v["auth_mode"].as_str() == Some("chatgpt");
    let account = |v: &serde_json::Value| {
        v["tokens"]["account_id"]
            .as_str()
            .filter(|a| !a.trim().is_empty())
            .map(str::to_string)
    };
    let at = |v: &serde_json::Value| {
        v["last_refresh"]
            .as_str()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
    };
    // **Not trusted as written** (#986 review): the agent's directory is its
    // own. A date in the future would freeze the kept login against every
    // real refresh after it, so one more than a few minutes ahead is
    // refused. And the account is the one the access token itself names:
    // OpenAI checks that token, so a forged one can only fail.
    let soon = chrono::Utc::now() + chrono::Duration::minutes(5);
    let claimed =
        |v: &serde_json::Value, which: &str| v["tokens"][which].as_str().and_then(token_account);
    chatgpt(old)
        && chatgpt(new)
        && non_empty_at(new, &["tokens", "access_token"])
        && non_empty_at(new, &["tokens", "refresh_token"])
        && account(new).is_some()
        && account(new) == account(old)
        && claimed(new, "access_token") == account(new)
        && claimed(new, "id_token").is_none_or(|c| Some(c) == account(new))
        && matches!((at(old), at(new)), (Some(o), Some(n)) if n > o && n <= soon)
}

/// **The ChatGPT account a token names**: `https://api.openai.com/auth` →
/// `chatgpt_account_id` in its JWT payload, decoded and not verified --
/// OpenAI verifies it. MEASURED on home, 2026-10-10: a ChatGPT login's id
/// and access tokens both carry it, equal to `tokens.account_id`.
fn token_account(jwt: &str) -> Option<String> {
    use base64::Engine as _;
    let payload = jwt.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    v["https://api.openai.com/auth"]["chatgpt_account_id"]
        .as_str()
        .map(str::to_string)
}

/// **Whether an agent's copy is behind a person's kept login** (#990 review):
/// `None` unless `kept` is one ([`kept_codex_owner`]) holding a ChatGPT
/// login. Then given again when the copy is missing or unreadable, for
/// another account -- a sign-in again to a new one -- or refreshed earlier.
/// A copy refreshed later is the agent's own refresh, and stays for
/// copy-back.
fn kept_login_differs(kept: &Path, copy: &Path) -> Option<bool> {
    kept_codex_owner(kept)?;
    let read = |p: &Path| {
        std::fs::read(p)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
    };
    let theirs = read(kept)?;
    // One that cannot be used is given by the files' times, as before: it
    // must not overwrite a copy that works (#990 minors review).
    if theirs["auth_mode"].as_str() != Some("chatgpt") || !holds_a_credential(kept) {
        return None;
    }
    let Some(copy_v) = copy
        .parent()
        .zip(copy.file_name().and_then(|n| n.to_str()))
        .and_then(|(cfg, name)| agent_copy(cfg, name))
    else {
        return Some(true);
    };
    // **Behind, too, is a copy copy-back refused**: dated past now, or with
    // no tokens -- else it would be kept for good (#990 minors review).
    let soon = chrono::Utc::now() + chrono::Duration::minutes(5);
    let copy_at = copy_v["last_refresh"]
        .as_str()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok());
    if !credential_at(&copy_v) || copy_at.is_some_and(|t| t > soon) {
        return Some(true);
    }
    let copy = copy_v;
    let account = |v: &serde_json::Value| v["tokens"]["account_id"].as_str().map(str::to_string);
    let at = |v: &serde_json::Value| {
        v["last_refresh"]
            .as_str()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
    };
    Some(account(&copy) != account(&theirs) || at(&copy) < at(&theirs))
}

/// The lock on a kept codex login, by its path: two agents' turns ending
/// together cannot interleave one's read with the other's write.
pub(crate) fn kept_lock(kept: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    type Locks =
        std::sync::Mutex<std::collections::HashMap<PathBuf, std::sync::Arc<std::sync::Mutex<()>>>>;
    static LOCKS: std::sync::OnceLock<Locks> = std::sync::OnceLock::new();
    LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(kept.to_path_buf())
        .or_default()
        .clone()
}

/// Whether to copy the operator's credential over this instance's.
///
/// 1. **Nothing there -> copy.** There is nothing to lose.
/// 2. **Never trade a working credential for an empty one.** If the operator
///    logs out, their file gets a fresh mtime and holds no token; without this
///    the next seed would copy it over every agent's working copy and take
///    them all down at once. Not yet observed -- written down because the blast
///    radius is larger than the bug that was.
/// 3. Otherwise the newer file wins, which is what lets an agent keep a
///    refresh of its own.
///
/// **What is deliberately NOT here: re-copying a gutted destination because it
/// is gutted.** That was #257's rule 3, and it is the wrong fix: it hands the
/// agent the host's CURRENT refresh token, and refresh tokens rotate, so two
/// recovering agents land on one token and collide at the next rotation -- the
/// collision that blanked j1 and j2 1.28 seconds apart on 2026-09-23. A gutted
/// copy is left to rule 3 and reported by the caller instead (#269). The fix
/// for the sharing itself is to stop copying a refresh token: a claude-code
/// provider with `oauth_token_file` never reaches this function (#262).
pub(crate) fn should_reseed(
    src: Option<std::time::SystemTime>,
    dst: Option<std::time::SystemTime>,
    dst_exists: bool,
    src_usable: bool,
    dst_usable: bool,
) -> bool {
    if !dst_exists {
        return true;
    }
    if dst_usable && !src_usable {
        return false;
    }
    match (src, dst) {
        (Some(s), Some(d)) => s > d,
        _ => true,
    }
}

/// What to tell the operator when a seed met a file that held nothing.
///
/// The two states nobody could otherwise see: this instance's copy is empty
/// and is not being replaced, so its turns will keep failing on it; or the
/// operator's own login is empty and a working copy was kept. Neither is
/// something the seed can fix -- the remedy is a person's -- so it is said
/// rather than returned as an error. `None` for every ordinary seed.
pub(crate) fn empty_credential_note(
    dst: &Path,
    copied: bool,
    src_usable: bool,
    dst_usable: bool,
) -> Option<String> {
    if copied {
        return None;
    }
    if dst_usable && !src_usable {
        return Some(format!(
            "vilago: the operator's login holds no credential, so {} kept its own working \
             copy rather than take an empty one. Log the runtime in on the host.",
            dst.display()
        ));
    }
    if !dst_usable {
        return Some(format!(
            "vilago: {} holds no credential and is not being re-copied from the host -- that \
             would share the host's refresh token, which rotates (#269). Give the provider an \
             `oauth_token_file` (claude) or an API key (codex), or log this agent's runtime in.",
            dst.display()
        ));
    }
    None
}

/// Turns a turn failure into something a person can act on.
///
/// The reason comes from our own error chain, never from a message, so it is
/// safe to show — but it is bounded and given a remedy where one is known. An
/// operator reading "OAuth session expired and could not be refreshed" in a
/// chat learns nothing they can do; "run `claude` on the host once" is the
/// whole content of that failure.
pub(crate) fn explain_failure(agent: &str, reason: &str) -> String {
    let low = reason.to_lowercase();
    if low.contains("oauth") || low.contains("failed to authenticate") {
        return format!(
            "[{agent}] I could not reach the model: my login has expired or been revoked. \
             If I run on a setup-token, my person can reply `renew login` to me in a \
             one-to-one and I will send a link. Otherwise it is refreshed by logging \
             the agent runtime in once on the host."
        );
    }
    if low.contains("not found") && low.contains("agent binary") {
        return format!("[{agent}] I could not start: the model runtime is not installed here.");
    }
    // Bounded and first-line only: a stack of context is for the log, not the
    // room, and this is the expensive rung.
    let first = reason.lines().next().unwrap_or(reason);
    let short: String = first.chars().take(160).collect();
    format!("[{agent}] I could not answer that: {short}")
}

/// The notice for a failed turn, when no renewal is involved.
///
/// A `NoOwnLogin` says its own text: it names the fix, and `explain_failure`
/// would read "oauth" in it and tell the room the login had expired, which is
/// not what happened. So does a [`CodexDeclines`] (#1250). A provider's [`Refused`](vilago_core::Refused) is said
/// in its own words (#957), with times on `when`. Anything else goes through
/// `explain_failure` as before.
pub(crate) fn notice_for(agent: &str, e: &anyhow::Error, when: &dyn Fn(u64) -> String) -> String {
    // **No AI yet** (#2123): in the harness's words, since no model was asked.
    if e.is::<crate::providers::NothingToRunOn>() {
        return format!("[{agent}] {}", crate::turn_failed::NO_AI_LINE);
    }
    if let Some(n) = e.downcast_ref::<NoOwnLogin>() {
        return format!("[{agent}] {n}");
    }
    if let Some(n) = e.downcast_ref::<CodexDeclines>() {
        return format!("[{agent}] {n}");
    }
    if let Some(r) = e.downcast_ref::<vilago_core::Refused>() {
        return crate::refusals::notice(agent, r, when);
    }
    explain_failure(agent, &format!("{e:#}"))
}

/// Has this exact notice already been given since the last turn that worked?
///
/// Without this, a failure that recurs on every message — which is what an
/// expired credential is — turns one broken agent into a stream of identical
/// complaints, spending the attention the product exists to save. Bounded to
/// the recent tail: the question is about now, not about the whole history.
pub(crate) fn already_said(timeline: &Timeline, notice: &str) -> Result<bool> {
    for ev in timeline.tail(40)?.iter().rev() {
        match &ev.kind {
            // A turn that worked ends the run of failures; anything before it
            // is old news and a fresh notice is warranted.
            // Not `WorkOutcome`: this scans a ROOM's timeline for a notice
            // already said there, and a work record is in the agent's own
            // chat with its owner. It could not reach this scan even if it
            // counted. The other half of the sweep's two judgement calls.
            EventKind::TurnOutcome { ok: true, .. } => return Ok(false),
            EventKind::Delivery { summary, .. } if summary == notice => return Ok(true),
            _ => {}
        }
    }
    Ok(false)
}

/// **Who answers this round, and whether triage is skipped.** Returns the
/// candidates to walk, `routed` (no per-agent triage call, and the rows are
/// raised after the reply), and where the chorus starts, if it does.
///
/// **A one-to-one is routed, and without a reading** (#278). Its answerer is
/// the one agent in it, so there is nothing for triage to decide. It used to
/// fall into the `None` arm, which is for a group message the reading could
/// not place, and pay a whole triage turn before every reply. MEASURED in
/// #278 on 1:1 traffic 2026-09-21..24: triage p50 19.4s of a 32.4s time to
/// reply.
///
/// In a group, the reading routes it (see
/// `docs/designs/2026-09-20-fast-triage-lld.md`). Every route but `Walk` skips
/// triage; `Walk`, and no reading at all, run the ring walk as before.
pub(crate) fn route_the_round(
    direct: bool,
    route: Option<vilago_core::reading::Route>,
    candidates: Vec<vilago_core::Instance>,
) -> (Vec<vilago_core::Instance>, bool, Option<usize>) {
    if direct {
        if let Some(i) = candidates.first() {
            println!("vilago: a one-to-one -- {} answers, no triage", i.agent.0);
        }
        return (candidates, true, None);
    }
    match route {
        Some(vilago_core::reading::Route::One(a)) => {
            let only: Vec<_> = candidates
                .iter()
                .filter(|i| i.agent == a)
                .cloned()
                .collect();
            if only.is_empty() {
                // The plan did not offer to them -- the per-agent bound, or
                // they are busy. The reading does not override that: the ring
                // knows things about this round that the message does not say.
                println!(
                    "vilago: read it as {}'s, but the ring did not offer to them",
                    a.0
                );
                (candidates, false, None)
            } else {
                println!("vilago: fast triage -- {} answers, nobody else asked", a.0);
                (only, true, None)
            }
        }
        Some(vilago_core::reading::Route::Someone) => {
            let one: Vec<_> = candidates.iter().take(1).cloned().collect();
            if let Some(i) = one.first() {
                println!(
                    "vilago: fast triage -- one answer, and the ring picks {}",
                    i.agent.0
                );
            }
            (one, true, None)
        }
        Some(vilago_core::reading::Route::Everyone) => {
            println!("vilago: fast triage -- this one asks everyone");
            // `Some(0)` breaks the candidate loop before its first triage and
            // hands the whole round to the chorus, which is the machinery that
            // already exists for an EVERYONE round.
            (candidates, true, Some(0))
        }
        Some(vilago_core::reading::Route::Walk(why)) => {
            println!("vilago: the reading did not route this round: {why}");
            (candidates, false, None)
        }
        None => (candidates, false, None),
    }
}

/// **How a Claude Code run logs in** (#1688, review T4): its token file, or
/// a login copied into its own config folder. One answer for every one-shot
/// caller, where each worked it out alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ClaudeLogin {
    /// **`oauth_token_file`, under the provider's base**: handed to the CLI
    /// on a descriptor, and nothing copied. A token replaces the copy; it
    /// never sits beside it.
    Token(PathBuf),
    /// **A login to copy** ([`seed_credentials`]): the provider's
    /// `credentials`, under its base, or the host's own
    /// (`~/.claude/.credentials.json`) where it names none.
    Copied(Option<PathBuf>),
}

/// **Why a Claude Code run has no login to copy** ([`ClaudeLogin::resolve`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoLogin {
    /// The provider isn't Claude Code's.
    NotClaude,
    /// Nothing is at the login it would copy.
    Missing(PathBuf),
    /// **A login that rotates** (#269, Yuki: refuse for claude): copying it
    /// gives every agent the same refresh token, and the first to use it
    /// logs the rest out.
    Rotates(PathBuf),
}

impl std::fmt::Display for NoLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NoLogin::NotClaude => write!(f, "not a Claude Code provider"),
            NoLogin::Missing(src) => write!(
                f,
                "no model credential for this instance and none to copy from ({}).\n\
                 Set VILAGO_AGENT_CREDENTIALS, or log the agent runtime in once.",
                src.display()
            ),
            NoLogin::Rotates(src) => write!(
                f,
                "I have no model login of my own, and copying the host's ({}) would share its \
                 refresh token with every agent, which logs them out in turn (#269). Set \
                 `oauth_token_file = \"secrets/claude-oauth-token\"` on my provider in \
                 config.toml, then my person can send me `{}` in a one-to-one.",
                src.display(),
                crate::reauth::ASK
            ),
        }
    }
}

impl NoLogin {
    /// As the error a run fails with: a [`NoOwnLogin`] for a login that
    /// rotates, which its person can renew, as [`seed_credentials`] says it.
    pub(crate) fn into_error(self) -> anyhow::Error {
        match self {
            NoLogin::Rotates(_) => anyhow::Error::new(NoOwnLogin(self.to_string())),
            other => anyhow::anyhow!("{other}"),
        }
    }
}

impl ClaudeLogin {
    /// **Which login a run on `provider` uses**, under `base`, by today's
    /// rules: its token file where it names one; otherwise the login to
    /// copy, refused where nothing is there or it holds a refresh token
    /// (#269). Reading the token, and whether the copy holds a credential,
    /// are the caller's, when it runs.
    pub(crate) fn resolve(
        provider: &crate::config::Provider,
        base: &Path,
    ) -> std::result::Result<ClaudeLogin, NoLogin> {
        let crate::config::Provider::ClaudeCode {
            credentials,
            oauth_token_file,
            ..
        } = provider
        else {
            return Err(NoLogin::NotClaude);
        };
        if let Some(f) = crate::turn::under_base(base, oauth_token_file.clone()) {
            return Ok(ClaudeLogin::Token(f));
        }
        let from = crate::turn::under_base(base, credentials.clone());
        match copy_refused(from.as_deref()) {
            Some(no) => Err(no),
            None => Ok(ClaudeLogin::Copied(from)),
        }
    }
}

/// **The login a Claude copy is made from**: `from`, or the host's own.
pub(crate) fn claude_source(from: Option<&Path>) -> PathBuf {
    from.map(Path::to_path_buf)
        .unwrap_or_else(|| dirs_home().join(".claude/.credentials.json"))
}

/// **Why the login a run would copy can't be**, or `None` (#269): nothing
/// there, or a refresh token in it.
fn copy_refused(from: Option<&Path>) -> Option<NoLogin> {
    let src = claude_source(from);
    if !src.exists() {
        return Some(NoLogin::Missing(src));
    }
    if holds_a_refresh_token(&src) {
        return Some(NoLogin::Rotates(src));
    }
    None
}

/// Give the instance its own copy of the model credential.
///
/// A per-instance `CLAUDE_CONFIG_DIR` is what makes a single-user CLI behave as
/// multi-user — but it also means the CLI starts with no credential and says
/// "Not logged in · Please run /login", which no headless agent can act on.
///
/// v1 copies the operator's own credential into each instance. Every agent then
/// runs as the operator's subscription, which is right while there is one human
/// and is **not** right once there are several: that is where per-agent keys
/// have to land. The copy is protected by the sandbox rather than by file mode —
/// each instance's config dir is granted only to that instance.
pub(crate) fn seed_credentials(cfg: &Path, from: Option<&Path>) -> Result<()> {
    let dst = cfg.join(".credentials.json");
    let src = claude_source(from);
    // **Nothing to copy, or a login that rotates** (#269): refused by the
    // rules every Claude run logs in by ([`ClaudeLogin::resolve`]), whether
    // or not a copy is already here: an old copy shares the token just the
    // same. Only reached with no `oauth_token_file`, since a token replaces
    // seeding entirely.
    if let Some(no) = copy_refused(from) {
        return Err(no.into_error());
    }
    // **Copy again when the operator's is newer.** This used to return early if
    // the file merely existed, so a credential was seeded ONCE and frozen. An
    // OAuth token expires; the operator's is refreshed in place; the agents'
    // copies never were -- so every agent went permanently silent some days
    // after it was created, and the only symptom was an agent that stopped
    // answering.
    //
    // MEASURED on the live install: the operator's credential expired
    // 2026-09-13 12:00 and was fine, while j1's copy had expired on 09-08 and
    // j2's overnight. A person sent a message to the room and nothing
    // replied.
    //
    // Comparing mtimes rather than always copying is what lets the AGENT keep a
    // refresh of its own: if its copy is the newer one, it is not overwritten.
    let times = (
        std::fs::metadata(&src).and_then(|m| m.modified()).ok(),
        std::fs::metadata(&dst).and_then(|m| m.modified()).ok(),
    );
    let (src_usable, dst_usable) = (
        holds_a_credential(&src),
        holds_a_credential_in(cfg, ".credentials.json"),
    );
    let copying = should_reseed(times.0, times.1, dst.exists(), src_usable, dst_usable);
    if let Some(note) = empty_credential_note(&dst, copying, src_usable, dst_usable) {
        eprintln!("{note}");
    }
    if !copying {
        return Ok(());
    }
    // Whole and at 0600 from the start (#356); the mode is belt-and-braces,
    // the sandbox is what actually holds this.
    let bytes = std::fs::read(&src).with_context(|| format!("reading {}", src.display()))?;
    vilago_core::atomic::replace_outside(&dst, &bytes, Some(0o600))
        .with_context(|| format!("copy {} -> {}", src.display(), dst.display()))?;
    Ok(())
}

/// Copy the operator's codex login into this instance's `CODEX_HOME`.
///
/// The counterpart of [`seed_credentials`], and the same argument: each
/// instance gets its own config directory, so the login has to be put there
/// rather than the operator's whole `~/.codex` being handed over.
///
/// **Copied again when the operator's is newer**, which is the lesson
/// `seed_credentials` records rather than one relearned here: a token that is
/// refreshed in place leaves every agent's frozen copy to expire, and the only
/// symptom is agents going silent some days later.
pub(crate) fn seed_codex_auth(cfg: &Path, from: Option<&Path>) -> Result<()> {
    let dst = cfg.join("auth.json");
    let src = from
        .map(Path::to_path_buf)
        .unwrap_or_else(|| dirs_home().join(".codex/auth.json"));
    if !src.exists() {
        bail!(
            "no codex login for this instance and none to copy from ({}).\n\
             Set it in the provider's `credentials`, or run `codex login` once.",
            src.display()
        );
    }
    // **`should_reseed`, not a second copy of it.** The first cut inlined
    // this and ended `_ => false`, which inverts the rule the helper exists to
    // state: its `_ => true` is deliberate, because "the two outcomes are not
    // symmetric -- a redundant copy costs nothing, and a stale credential is
    // an agent that never speaks again". With `false`, a metadata read that
    // fails between `exists()` and here -- a rotation racing us -- copies
    // nothing and returns Ok, and codex then runs with no auth at all.
    let mtime = |p: &Path| std::fs::metadata(p).ok().and_then(|m| m.modified().ok());
    let (src_usable, dst_usable) = (
        holds_a_credential(&src),
        holds_a_credential_in(cfg, "auth.json"),
    );
    // **A person's kept login is given again by what it holds** (#990
    // review): its account and refresh time, not the files' times.
    let copying = kept_login_differs(&src, &dst).unwrap_or_else(|| {
        should_reseed(
            mtime(&src),
            mtime(&dst),
            dst.exists(),
            src_usable,
            dst_usable,
        )
    });
    if let Some(note) = empty_credential_note(&dst, copying, src_usable, dst_usable) {
        eprintln!("{note}");
    }
    if holds_a_refresh_token(&src) {
        if let Some(w) = codex_refresh_warning(&src) {
            eprintln!("{w}");
        }
    }
    if copying {
        std::fs::create_dir_all(cfg).ok();
        // Whole and at 0600 from the start (#356): `fs::copy` then `chmod`
        // left a window with the token at the copy's mode, and a kill mid-copy
        // left a truncated credential in place.
        let bytes = std::fs::read(&src).with_context(|| format!("reading {}", src.display()))?;
        vilago_core::atomic::replace_outside(&dst, &bytes, Some(0o600))
            .with_context(|| format!("copying {} to {}", src.display(), dst.display()))?;
    }
    Ok(())
}

/// Read a `claude setup-token` token from `path`.
///
/// Unreadable or empty is an error naming the path. A turn that cannot find
/// its token must not quietly fall back to copying `.credentials.json`: that
/// fallback is the shared-refresh-token race this token exists to end, and
/// taking it silently would bring the outage back with nothing to say why.
pub(crate) fn read_oauth_token(path: &Path) -> Result<vilago_core::Secret> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("reading the claude token at {}", path.display()))?;
    let t = raw.trim();
    if t.is_empty() {
        bail!("the claude token at {} is empty", path.display());
    }
    Ok(vilago_core::Secret::from(t))
}

/// Hand `token` to the child on [`TOKEN_FD`] through a pipe.
///
/// **A pipe, not an environment variable.** `/proc` is readable by every
/// confined agent and there is no PID namespace, so an env var would sit in
/// `/proc/<pid>/environ` for the whole turn, readable by any sibling agent. The
/// pipe is written and its write end closed before `exec`; the CLI drains it
/// once and a later read of the descriptor gets EOF. MEASURED 2026-09-23 that
/// once is enough: a `-p` turn making two API requests -- a tool call and then
/// the answer -- completed on a single read of a drained pipe.
///
/// **Must be called AFTER `Sandbox::confine`.** `pre_exec` closures run in the
/// order they were added, and confine's closure passes the landlock ruleset by
/// descriptor NUMBER. If that number were 3 and this ran first, `dup2` would
/// replace the ruleset with the pipe and `landlock_restrict_self` would fail
/// -- or, worse, confine something else. After confine has used it, closing it
/// is harmless.
///
/// Everything in the closure is a raw syscall on data moved in beforehand:
/// no allocation between `fork` and `exec`.
pub(crate) fn hand_token_on_fd(cmd: &mut std::process::Command, token: &vilago_core::Secret) {
    use std::os::unix::process::CommandExt;
    let bytes: Vec<u8> = token.expose().as_bytes().to_vec();
    cmd.env(
        "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
        TOKEN_FD.to_string(),
    );
    // SAFETY: only async-signal-safe syscalls (pipe, write, close, dup2) on
    // memory owned by the closure; nothing allocates or locks in the child.
    unsafe {
        cmd.pre_exec(move || {
            let mut p: [libc::c_int; 2] = [-1, -1];
            if libc::pipe(p.as_mut_ptr()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // A token is ~110 bytes against a pipe buffer of at least 4 KiB,
            // so this cannot block with no reader yet.
            let n = libc::write(p[1], bytes.as_ptr().cast(), bytes.len());
            if n < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if n as usize != bytes.len() {
                return Err(std::io::Error::from_raw_os_error(libc::EIO));
            }
            libc::close(p[1]);
            // `pipe` sets no CLOEXEC and neither does `dup2`, so the read end
            // survives `exec` whichever number it landed on.
            if p[0] != TOKEN_FD {
                if libc::dup2(p[0], TOKEN_FD) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                libc::close(p[0]);
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {

    /// **The kept login read as a file, never through a link or a FIFO**
    /// (deploy's review of #1114, note 2): a FIFO at the kept path used to
    /// hang the thread that dropped a ring note's throwaway config, and a
    /// link was followed.
    #[test]
    fn copy_back_reads_the_kept_login_without_following_or_blocking() {
        let d = vilago_core::test_support::scratch("copy-back-fifo");
        let agent = d.join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(agent.join("auth.json"), "{}").unwrap();
        let fifo = d.join("kept-fifo");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        let (tx, rx) = std::sync::mpsc::channel();
        let (a, f) = (agent.clone(), fifo.clone());
        std::thread::spawn(move || {
            let _ = tx.send(copy_back_codex(&a, &f).ok());
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("a FIFO at the kept path hung the copy-back");
        assert_ne!(got, Some(true));
        // A real later refresh (the review's M6), so the old read, which
        // followed the link, would have copied it back.
        let old = chatgpt_login("acct-1", "r1", "2026-10-01T00:00:00Z");
        let new = chatgpt_login("acct-1", "r2", "2026-10-02T00:00:00Z");
        std::fs::write(agent.join("auth.json"), &new).unwrap();
        let target = d.join("elsewhere.json");
        std::fs::write(&target, &old).unwrap();
        let link = d.join("kept-link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(
            copy_back_codex(&agent, &link).is_err(),
            "a link at the kept path was read through"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), old);
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
    }
    use super::*;
    use crate::general_tests::fixtures::an_instance;
    use crate::reauth;
    use std::path::Path;
    use std::path::PathBuf;
    use vilago_core::Actor;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::InstanceKey;
    use vilago_core::Rung;
    use vilago_core::Timeline;

    #[test]
    fn an_expired_credential_is_explained_with_its_remedy() {
        // The failure that caused this: every agent's token had expired, every
        // turn died in under a second, and the room stayed silent. "OAuth
        // session expired" in a chat tells an operator nothing they can do.
        let s = explain_failure(
            "j1",
            "agent exited exit status: 1: Failed to authenticate: OAuth session expired and could not be refreshed",
        );
        assert!(s.contains("[j1]"), "{s}");
        assert!(s.contains("login has expired"), "{s}");
        // Both remedies, because the message cannot know which applies: a
        // setup-token agent is renewed from chat (#258), a copied login only
        // from the host.
        assert!(
            s.contains("`renew login`") && s.contains(reauth::ASK),
            "the chat remedy must be named, and named as the words that trigger it: {s}"
        );
        assert!(
            s.contains("logging the agent runtime in"),
            "the host remedy must still be in it: {s}"
        );
    }

    #[test]
    fn an_unknown_failure_is_still_reported_and_is_bounded() {
        let long = "x".repeat(5000);
        let s = explain_failure("j2", &long);
        assert!(s.contains("[j2]"));
        assert!(s.len() < 300, "the room is the expensive rung: {}", s.len());
    }

    #[test]
    fn only_the_first_line_of_a_failure_reaches_the_room() {
        let s = explain_failure("j2", "it broke\nstack frame 1\nstack frame 2");
        assert!(s.contains("it broke"));
        assert!(
            !s.contains("stack frame"),
            "a stack belongs in the log: {s}"
        );
    }

    #[test]
    fn the_same_failure_is_not_announced_twice_in_a_row() {
        // An expired credential fails EVERY message. Without this, one broken
        // agent becomes a stream of identical complaints -- spending exactly
        // the attention this product exists to save.
        let root = vilago_core::test_support::scratch_root()
            .join(format!("vilagonotice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let conv = ConvId("room".into());
        let tl = Timeline::open(&root, &conv).unwrap();
        let notice = "[j1] I could not answer that: it broke".to_string();

        assert!(!already_said(&tl, &notice).unwrap(), "nothing said yet");
        tl.append(
            Actor::Harness,
            None,
            EventKind::Delivery {
                to: "yuki@x".into(),
                rung: Rung::Read,
                summary: notice.clone(),
            },
        )
        .unwrap();
        assert!(already_said(&tl, &notice).unwrap(), "already said once");

        // ...but a turn that WORKS ends the run: the next failure is news again,
        // because the agent visibly recovered in between.
        tl.append(
            Actor::Agent {
                instance: InstanceKey::new("yuki", "j1"),
            },
            None,
            EventKind::TurnOutcome {
                instance: InstanceKey::new("yuki", "j1"),
                reply: Some("hello".into()),
                ok: true,
                note: None,
                usage: None,
            },
        )
        .unwrap();
        assert!(
            !already_said(&tl, &notice).unwrap(),
            "a recovery makes the next failure worth saying again"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A token file that cannot be read, or holds nothing, is an error naming
    /// it -- never a silent fall back to copying `.credentials.json`, which is
    /// the race the token exists to end.
    #[test]
    fn a_missing_or_empty_token_file_is_an_error_that_names_it() {
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilago-tok-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let good = dir.join("good");
        std::fs::write(&good, "  sk-ant-oat01-x \n").unwrap();
        assert_eq!(read_oauth_token(&good).unwrap().expose(), "sk-ant-oat01-x");

        let empty = dir.join("empty");
        std::fs::write(&empty, " \n").unwrap();
        let e = read_oauth_token(&empty).unwrap_err().to_string();
        assert!(e.contains("empty") && e.contains("empty"), "{e}");

        let gone = dir.join("gone");
        let e = format!("{:#}", read_oauth_token(&gone).unwrap_err());
        assert!(
            e.contains(&gone.display().to_string()),
            "must name the path: {e}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **The token reaches the child on its descriptor, once, and nowhere else.**
    ///
    /// Behavioural, against a real child process: a source check cannot tell
    /// whether the descriptor survives `exec`, whether the bytes arrive
    /// intact, or whether they also leak into the environment -- which is the
    /// whole reason this is a pipe and not `CLAUDE_CODE_OAUTH_TOKEN`.
    #[test]
    fn a_token_reaches_the_child_on_its_descriptor_and_not_its_environment() {
        use std::process::{Command, Stdio};
        let token = vilago_core::Secret::from("sk-ant-oat01-TESTONLY-4417-not-real");

        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("timeout 5 cat <&3; echo; echo FD=$CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR; env")
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        hand_token_on_fd(&mut cmd, &token);
        let out = cmd.output().expect("spawning sh");
        let text = String::from_utf8_lossy(&out.stdout);

        assert_eq!(
            text.lines().next(),
            Some("sk-ant-oat01-TESTONLY-4417-not-real"),
            "the child did not read the token intact from descriptor 3: {text}"
        );
        assert!(
            text.contains("FD=3"),
            "the variable must name the descriptor: {text}"
        );
        // Once: the read above. Not again in `env`'s listing.
        assert_eq!(
            text.matches("TESTONLY-4417").count(),
            1,
            "the token is in the child's environment as well as its descriptor: {text}"
        );

        // The first read ENDS, and a second gets nothing. Ending is what a
        // closed write end buys: with it left open, `cat` blocks forever and
        // so would the turn. Bounded by `timeout` so that failure is a red test
        // in five seconds rather than a hung run -- the first sweep of this
        // caught it only by hanging.
        let mut again = Command::new("sh");
        again
            .arg("-c")
            .arg("timeout 5 cat <&3 >/dev/null; echo first=$?; timeout 5 cat <&3 | wc -c")
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        hand_token_on_fd(&mut again, &token);
        let second = String::from_utf8_lossy(&again.output().expect("sh").stdout).to_string();
        assert!(
            second.contains("first=0"),
            "reading the token did not end -- the pipe's write end is still open: {second}"
        );
        assert_eq!(
            second.lines().last().map(str::trim),
            Some("0"),
            "a second read of the pipe still returned bytes: {second}"
        );
    }

    #[test]
    fn a_newer_operator_credential_replaces_a_stale_copy() {
        use std::time::{Duration, SystemTime};
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let new = SystemTime::UNIX_EPOCH + Duration::from_secs(2_000);

        // THE BUG: this used to return early whenever the copy merely existed,
        // so a credential was seeded once and frozen. MEASURED on the live
        // install -- the operator's token was valid while j1's had expired five
        // days earlier and j2's overnight, and the room went silent.
        // Both files hold a credential in this group; the mtime is what is
        // under test.
        let (ok, ok2) = (true, true);
        assert!(
            should_reseed(Some(new), Some(old), true, ok, ok2),
            "a newer operator credential must replace a stale copy"
        );

        // An agent that refreshed its OWN copy keeps it.
        assert!(!should_reseed(Some(old), Some(new), true, ok, ok2));
        assert!(!should_reseed(Some(old), Some(old), true, ok, ok2));

        // First run.
        assert!(should_reseed(Some(new), None, false, ok, ok2));

        // Unreadable times copy, because the outcomes are not symmetric: a
        // redundant copy costs nothing, a stale credential is permanent silence.
        assert!(should_reseed(None, None, true, ok, ok2));
        assert!(should_reseed(Some(new), None, true, ok, ok2));
    }

    /// **What an empty file changes, and what it deliberately does not.**
    #[test]
    fn an_empty_credential_never_replaces_a_working_one_and_is_not_reseeded_for_being_empty() {
        use std::time::{Duration, SystemTime};
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let new = SystemTime::UNIX_EPOCH + Duration::from_secs(2_000);

        // Rule 2: the operator logged out. Their file is newer and empty; the
        // agent's copy works. Copying would take every agent down at once.
        assert!(
            !should_reseed(Some(new), Some(old), true, false, true),
            "an empty operator file must not overwrite a working copy"
        );

        // **The decision, pinned.** j1's case: the agent's copy is empty and
        // NEWER than the host's. #257's rule 3 re-copied it for being empty,
        // which hands the agent the host's current refresh token -- the
        // sharing that blanked j1 and j2 1.28s apart. It is NOT re-copied; the
        // caller reports it instead (#269).
        assert!(
            !should_reseed(Some(old), Some(new), true, true, false),
            "a gutted copy is being reseeded for being gutted -- that is rule 3, \
             and it spreads the host's refresh token"
        );

        // An empty copy that is OLDER is replaced as before, by the mtime rule
        // alone -- being empty neither helps nor hinders it.
        assert!(should_reseed(Some(new), Some(old), true, true, false));

        // Nothing there is still copied, whatever the source holds.
        assert!(should_reseed(Some(old), None, false, false, false));
    }

    /// The shapes are the ones on disk. The empty one is j1's file as found on
    /// 2026-09-23; the full ones are the key sets of a live
    /// `~/.claude/.credentials.json` and `~/.codex/auth.json`, values replaced.
    #[test]
    fn a_credential_file_holds_something_or_it_does_not() {
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilago-cred-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            p
        };
        let gutted = write(
            "gutted.json",
            r#"{"claudeAiOauth":{"accessToken":"","refreshToken":"","expiresAt":0,
                "refreshTokenExpiresAt":1790000000000,"scopes":["user:inference"],
                "subscriptionType":"max","rateLimitTier":"default"}}"#,
        );
        assert!(!holds_a_credential(&gutted), "both tokens empty");
        assert!(holds_a_credential(&write(
            "refresh-only.json",
            r#"{"claudeAiOauth":{"accessToken":"","refreshToken":"sk-ant-ort01-x"}}"#
        )));
        assert!(holds_a_credential(&write(
            "claude.json",
            r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-x","refreshToken":"y"}}"#
        )));
        assert!(holds_a_credential(&write(
            "codex.json",
            r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,
                "tokens":{"id_token":"a","access_token":"b","refresh_token":"c","account_id":"d"}}"#
        )));
        assert!(holds_a_credential(&write(
            "codex-key.json",
            r#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-x","tokens":null}"#
        )));
        assert!(!holds_a_credential(&write("junk.json", "not json")));
        assert!(!holds_a_credential(&write("empty.json", "")));
        assert!(!holds_a_credential(&dir.join("absent.json")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch_269(name: &str) -> PathBuf {
        vilago_core::test_support::scratch(&format!("vilago-269-{name}"))
    }

    /// **Which login a Claude run uses, by one rule** (#1688): its token
    /// file, which replaces the copy; credentials to copy; one that rotates,
    /// refused in today's words; and nothing there.
    #[test]
    fn a_claude_runs_login_is_resolved_by_one_rule() {
        let d = vilago_core::test_support::scratch("claude-login-resolve");
        let base = d.join("base");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("fixed.json"), CLAUDE_ACCESS_ONLY).unwrap();
        std::fs::write(base.join("rotating.json"), CLAUDE_FULL).unwrap();
        let claude =
            |credentials: Option<&str>, token: Option<&str>| crate::config::Provider::ClaudeCode {
                model: None,
                bin: None,
                credentials: credentials.map(PathBuf::from),
                oauth_token_file: token.map(PathBuf::from),
            };
        let resolve = |p: &crate::config::Provider| ClaudeLogin::resolve(p, &base);
        // A token file, under the base: and a copy named beside it isn't used.
        assert_eq!(
            resolve(&claude(Some("rotating.json"), Some("secrets/token"))),
            Ok(ClaudeLogin::Token(base.join("secrets/token")))
        );
        // Credentials to copy, under the base.
        assert_eq!(
            resolve(&claude(Some("fixed.json"), None)),
            Ok(ClaudeLogin::Copied(Some(base.join("fixed.json"))))
        );
        // One that rotates (#269), refused as a run says it.
        let no = resolve(&claude(Some("rotating.json"), None)).unwrap_err();
        assert_eq!(no, NoLogin::Rotates(base.join("rotating.json")));
        let e = no.into_error();
        let said = e.to_string();
        assert!(
            said.contains("would share its refresh token")
                && said.contains("oauth_token_file")
                && said.contains(reauth::ASK),
            "{said}"
        );
        assert!(
            e.downcast_ref::<NoOwnLogin>().is_some(),
            "its person can renew it"
        );
        // Nothing there.
        let no = resolve(&claude(Some("absent.json"), None)).unwrap_err();
        assert_eq!(no, NoLogin::Missing(base.join("absent.json")));
        assert!(no.to_string().contains("none to copy from"), "{no}");
        // Not Claude's at all.
        let codex = crate::config::Provider::Codex {
            model: None,
            bin: None,
            credentials: None,
        };
        assert_eq!(resolve(&codex), Err(NoLogin::NotClaude));
    }

    const CLAUDE_FULL: &str =
        r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-x","refreshToken":"sk-ant-ort01-y"}}"#;

    const CLAUDE_ACCESS_ONLY: &str =
        r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-x","refreshToken":""}}"#;

    const CODEX_CHATGPT: &str = r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,
        "tokens":{"id_token":"a","access_token":"b","refresh_token":"c","account_id":"d"}}"#;

    const CODEX_KEY: &str = r#"{"auth_mode":"apikey","OPENAI_API_KEY":"sk-x","tokens":null}"#;

    /// A codex login as codex writes it: ChatGPT, for `account`, with refresh
    /// token `refresh`, refreshed `at`.
    fn chatgpt_login(account: &str, refresh: &str, at: &str) -> String {
        chatgpt_login_for_tests(account, account, refresh, at)
    }

    /// **A refreshed login goes back to the kept one, and nothing else does**
    /// (#986): only a ChatGPT login for the same account, with its tokens,
    /// refreshed later than the kept one. Whole, at 0600; never through a
    /// symlink the agent put in its own directory.
    #[test]
    fn only_a_refresh_of_the_same_chatgpt_login_is_copied_back() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = scratch_269("copy-back");
        let kept = d.join("secrets").join("yuki-codex-yuki");
        let cfg = d.join("agent").join("config");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        let old = chatgpt_login("acct-1", "r1", "2026-10-01T00:00:00Z");
        let later = chatgpt_login("acct-1", "r2", "2026-10-09T00:00:00Z");
        let cases: Vec<(&str, String, bool)> = vec![
            ("a later refresh of the same account", later.clone(), true),
            (
                "an older one",
                chatgpt_login("acct-1", "r0", "2026-09-01T00:00:00Z"),
                false,
            ),
            (
                "one at the same time",
                chatgpt_login("acct-1", "r2", "2026-10-01T00:00:00Z"),
                false,
            ),
            (
                "another account",
                chatgpt_login("acct-2", "r2", "2026-10-09T00:00:00Z"),
                false,
            ),
            ("an API key", CODEX_KEY.to_string(), false),
            (
                "no refresh token",
                chatgpt_login("acct-1", "", "2026-10-09T00:00:00Z"),
                false,
            ),
            ("half a file", later[..60].to_string(), false),
            (
                "no time",
                chatgpt_login("acct-1", "r2", "not a time"),
                false,
            ),
            // **Agent-written labels are not trusted** (#986 review): a date
            // in the future would freeze the kept login against every real
            // refresh after it; tokens of another account labelled as this
            // one would move the person onto it.
            (
                "a date in the future",
                chatgpt_login("acct-1", "r2", "2999-01-01T00:00:00Z"),
                false,
            ),
            (
                "another account's tokens labelled as this one",
                chatgpt_login_for_tests("acct-1", "acct-2", "r2", "2026-10-09T00:00:00Z"),
                false,
            ),
        ];
        for (what, agents, copied) in cases {
            std::fs::write(&kept, &old).unwrap();
            std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o600)).unwrap();
            std::fs::write(cfg.join("auth.json"), &agents).unwrap();
            assert_eq!(copy_back_codex(&cfg, &kept).unwrap(), copied, "{what}");
            let now = std::fs::read_to_string(&kept).unwrap();
            assert_eq!(&now, if copied { &agents } else { &old }, "{what}");
            let mode = std::fs::metadata(&kept).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{what}");
        }
        // A symlink in place of the agent's login is not followed.
        std::fs::write(&kept, &old).unwrap();
        let elsewhere = d.join("elsewhere.json");
        std::fs::write(&elsewhere, &later).unwrap();
        std::fs::remove_file(cfg.join("auth.json")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, cfg.join("auth.json")).unwrap();
        assert!(!copy_back_codex(&cfg, &kept).unwrap(), "followed a symlink");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), old);
        // No login in the agent's directory at all.
        std::fs::remove_file(cfg.join("auth.json")).unwrap();
        assert!(!copy_back_codex(&cfg, &kept).unwrap());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **Only a person's kept login is copied back to** (#986): one under the
    /// home's `secrets/`. The host's own login is copied into agents with the
    /// warning, as before, and nothing comes back to it.
    #[test]
    fn only_a_login_kept_in_the_homes_secrets_is_copied_back_to() {
        let d = scratch_269("copy-back-where");
        let cfg = d.join("agent").join("config");
        std::fs::create_dir_all(&cfg).unwrap();
        let old = chatgpt_login("acct-1", "r1", "2026-10-01T00:00:00Z");
        let later = chatgpt_login("acct-1", "r2", "2026-10-09T00:00:00Z");
        std::fs::write(cfg.join("auth.json"), &later).unwrap();
        let host = d.join("dot-codex").join("auth.json");
        let kept = d.join("secrets").join("yuki-codex-yuki");
        for p in [&host, &kept] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, &old).unwrap();
        }
        after_codex_run(&d, &host, &cfg);
        assert_eq!(std::fs::read_to_string(&host).unwrap(), old, "the host's");
        after_codex_run(&d, &kept, &cfg);
        assert_eq!(
            std::fs::read_to_string(&kept).unwrap(),
            later,
            "the person's"
        );
        // And the kept one is not warned about: copying back is its answer.
        assert!(codex_refresh_warning(&kept).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **One rule for a person's kept login** (#990 review): the file Setup
    /// keeps, `secrets/<p>-codex-<p>` -- not any file in `secrets/`. An
    /// operator's login put there is copied into agents with the warning, and
    /// nothing comes back to it.
    #[test]
    fn a_persons_kept_login_is_only_the_file_setup_keeps() {
        let d = scratch_269("kept-rule");
        let cfg = d.join("agent").join("config");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(d.join("secrets")).unwrap();
        let old = chatgpt_login("acct-1", "r1", "2026-10-01T00:00:00Z");
        let later = chatgpt_login("acct-1", "r2", "2026-10-09T00:00:00Z");
        std::fs::write(cfg.join("auth.json"), &later).unwrap();
        for name in ["codex-auth.json", "yuki-codex-ann"] {
            let other = d.join("secrets").join(name);
            std::fs::write(&other, &old).unwrap();
            after_codex_run(&d, &other, &cfg);
            assert_eq!(std::fs::read_to_string(&other).unwrap(), old, "{name}");
            assert!(
                codex_refresh_warning(&other).is_some(),
                "{name} is warned about"
            );
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A sign-in keeps its login under the copy-back's lock** (#990
    /// review): a copy-back that read the old login cannot then write it
    /// over the new one.
    #[test]
    fn keeping_a_login_waits_for_a_copy_back_in_progress() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = scratch_269("keep-lock");
        let kept = d.join("secrets").join("yuki-codex-yuki");
        let lock = kept_lock(&kept);
        let held = lock.lock().unwrap();
        let k = kept.clone();
        let t = std::thread::spawn(move || keep_codex_login(&k, b"new").unwrap());
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!kept.exists(), "written while a copy-back held the lock");
        drop(held);
        t.join().unwrap();
        assert_eq!(std::fs::read(&kept).unwrap(), b"new");
        let mode = std::fs::metadata(&kept).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A kept login is given again by what it holds** (#990 review), not
    /// by the files' times. After a sign-in again to another account, an
    /// agent's copy refreshed since is newer by mtime, and would stay -- on
    /// the old account -- until it aged.
    #[test]
    fn a_kept_login_is_given_again_by_its_account_and_refresh() {
        let d = scratch_269("reseed-content");
        let kept = d.join("secrets").join("yuki-codex-yuki");
        let cfg = d.join("agent").join("config");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(&kept, chatgpt_login("acct-2", "r1", "2026-10-10T00:00:00Z")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let theirs = cfg.join("auth.json");
        std::fs::write(
            &theirs,
            chatgpt_login("acct-1", "r9", "2026-10-11T00:00:00Z"),
        )
        .unwrap();
        seed_codex_auth(&cfg, Some(&kept)).unwrap();
        assert!(
            std::fs::read_to_string(&theirs).unwrap().contains("acct-2"),
            "still on the old account"
        );
        std::fs::write(
            &theirs,
            chatgpt_login("acct-2", "r5", "2026-10-11T00:00:00Z"),
        )
        .unwrap();
        seed_codex_auth(&cfg, Some(&kept)).unwrap();
        assert!(
            std::fs::read_to_string(&theirs).unwrap().contains("\"r5\""),
            "a later refresh of the same account stays, for copy-back"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A kept login refreshed since reaches every agent** (#990 minors
    /// review): the path #269 is about. An agent's refresh, copied back, is
    /// given to the person's other agents, whose copies are older by refresh
    /// though newer by mtime. And a copy that is garbage, dated in the future,
    /// or holds no tokens is given the kept login again.
    #[test]
    fn a_kept_login_refreshed_since_is_given_to_every_agent() {
        let d = scratch_269("reseed-later");
        let kept = d.join("secrets").join("yuki-codex-yuki");
        let cfg = d.join("agent").join("config");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        let theirs = cfg.join("auth.json");
        let kept_now = chatgpt_login("acct-1", "r2", "2026-10-11T00:00:00Z");
        for (what, copy) in [
            (
                "refreshed earlier",
                chatgpt_login("acct-1", "r1", "2026-10-10T00:00:00Z"),
            ),
            ("garbage", "not json".to_string()),
            (
                "dated in the future",
                chatgpt_login("acct-1", "r9", "2999-01-01T00:00:00Z"),
            ),
            (
                "no tokens",
                r#"{"auth_mode":"chatgpt","tokens":{},"last_refresh":"2026-10-12T00:00:00Z"}"#
                    .to_string(),
            ),
        ] {
            std::fs::write(&kept, &kept_now).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            std::fs::write(&theirs, &copy).unwrap();
            seed_codex_auth(&cfg, Some(&kept)).unwrap();
            assert_eq!(
                std::fs::read_to_string(&theirs).unwrap(),
                kept_now,
                "{what}"
            );
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A kept login that cannot be used, or is not a ChatGPT one, is
    /// given by the files' times as before** (#990 minors review): an API
    /// key does not rotate, and one with no tokens must not overwrite a copy
    /// that works.
    #[test]
    fn an_unusable_or_api_key_kept_login_falls_back_to_the_files_times() {
        let d = scratch_269("reseed-fallback");
        let kept = d.join("secrets").join("yuki-codex-yuki");
        let cfg = d.join("agent").join("config");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        let theirs = cfg.join("auth.json");
        let working = chatgpt_login("acct-1", "r1", "2026-10-10T00:00:00Z");
        for (what, kept_body) in [
            (
                "no tokens",
                r#"{"auth_mode":"chatgpt","tokens":{},"last_refresh":"2026-10-11T00:00:00Z"}"#,
            ),
            ("an API key", CODEX_KEY),
        ] {
            std::fs::write(&kept, kept_body).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            std::fs::write(&theirs, &working).unwrap();
            seed_codex_auth(&cfg, Some(&kept)).unwrap();
            assert_eq!(std::fs::read_to_string(&theirs).unwrap(), working, "{what}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **The rule reads any id** (#990 minors review): `yuki-codex`'s file is
    /// `yuki-codex-codex-yuki-codex`, which the first `-codex-` splits wrongly.
    #[test]
    fn a_kept_login_is_read_for_an_id_with_codex_in_it() {
        let owner = |n: &str| kept_codex_owner(&Path::new("/h/secrets").join(n));
        assert_eq!(
            owner("yuki-codex-codex-yuki-codex").as_deref(),
            Some("yuki-codex")
        );
        assert_eq!(owner("yuki-codex-yuki").as_deref(), Some("yuki"));
        assert_eq!(owner("yuki-codex-ann"), None);
        assert_eq!(owner("-codex-"), None);
        assert_eq!(
            kept_codex_owner(Path::new("/h/other/yuki-codex-yuki")),
            None
        );
    }

    /// Same shapes as `a_credential_file_holds_something_or_it_does_not`.
    #[test]
    fn a_login_that_rotates_is_told_from_one_that_does_not() {
        let d = scratch_269("shapes");
        let w = |n: &str, b: &str| {
            let p = d.join(n);
            std::fs::write(&p, b).unwrap();
            p
        };
        assert!(holds_a_refresh_token(&w("c.json", CLAUDE_FULL)));
        assert!(holds_a_refresh_token(&w("x.json", CODEX_CHATGPT)));
        assert!(!holds_a_refresh_token(&w("ca.json", CLAUDE_ACCESS_ONLY)));
        assert!(!holds_a_refresh_token(&w("xk.json", CODEX_KEY)));
        assert!(!holds_a_refresh_token(&w("junk.json", "not json")));
        assert!(!holds_a_refresh_token(&d.join("absent.json")));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **Claude: refused, and refused over an old copy too** (#269, Yuki:
    /// refuse claude). An existing copy shares the token just the same, so
    /// leaving it in place would keep the collision this exists to end.
    #[test]
    fn a_claude_login_that_rotates_is_not_copied_into_an_agent() {
        let d = scratch_269("claude");
        let src = d.join("host.json");
        std::fs::write(&src, CLAUDE_FULL).unwrap();
        let cfg = d.join("agent");
        std::fs::create_dir_all(&cfg).unwrap();

        let e = seed_credentials(&cfg, Some(&src)).unwrap_err();
        assert!(e.downcast_ref::<NoOwnLogin>().is_some(), "{e:#}");
        assert!(
            !cfg.join(".credentials.json").exists(),
            "nothing was copied"
        );

        std::fs::write(cfg.join(".credentials.json"), CLAUDE_FULL).unwrap();
        assert!(
            seed_credentials(&cfg, Some(&src)).is_err(),
            "an old copy already there is refused as well"
        );

        std::fs::remove_file(cfg.join(".credentials.json")).unwrap();
        std::fs::write(&src, CLAUDE_ACCESS_ONLY).unwrap();
        seed_credentials(&cfg, Some(&src)).expect("nothing in it rotates, so it is copied");
        assert!(cfg.join(".credentials.json").exists());
        // Whole, and 0600 although the source here was written at the
        // default mode (#356).
        {
            use std::os::unix::fs::PermissionsExt;
            let copy = cfg.join(".credentials.json");
            assert_eq!(std::fs::read(&copy).unwrap(), std::fs::read(&src).unwrap());
            let mode = std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "the copied login is {mode:o}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The lock an agent can take on the sidecar beside `cfg/<name>`, held as
    /// a process of its own that outlives its turn would hold it.
    fn an_agent_holds(cfg: &Path, name: &str) -> std::fs::File {
        let f = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(vilago_core::atomic::lock_path_for(&cfg.join(name)))
            .unwrap();
        let fd = std::os::fd::AsRawFd::as_raw_fd(&f);
        assert_eq!(unsafe { libc::flock(fd, libc::LOCK_EX) }, 0);
        f
    }

    fn mkfifo(p: &Path) {
        use std::os::unix::ffi::OsStrExt as _;
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
    }

    /// **An agent cannot make seeding its login wait for ever** (#1003). Its
    /// config folder is its own to write, and seeding runs on an async worker
    /// as its turn starts: a lock it held on the copy's sidecar, from a
    /// process that outlives the turn, or a FIFO at the copy's name, parked
    /// that worker, and a few such turns stop the harness for everybody. Now a
    /// held lock holds up nothing and the copy is made, and a FIFO is read as
    /// no login without waiting -- kept, as a newer copy with nothing in it is
    /// (`should_reseed`), and said in the log.
    #[test]
    fn seeding_a_login_is_not_held_up_by_its_agent() {
        for (cli, name, login) in [
            ("claude", ".credentials.json", CLAUDE_ACCESS_ONLY),
            ("codex", "auth.json", CODEX_KEY),
        ] {
            let d = scratch_269(&format!("stall-{cli}"));
            let src = d.join("host.json");
            std::fs::write(&src, login).unwrap();
            for how in ["held", "fifo"] {
                let cfg = d.join(how);
                std::fs::create_dir_all(&cfg).unwrap();
                let _held = (how == "held").then(|| an_agent_holds(&cfg, name));
                if how == "fifo" {
                    mkfifo(&cfg.join(name));
                }
                let (c, s) = (cfg.clone(), src.clone());
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let seeded = if cli == "claude" {
                        seed_credentials(&c, Some(&s))
                    } else {
                        seed_codex_auth(&c, Some(&s))
                    };
                    let _ = tx.send(seeded.map_err(|e| format!("{e:#}")));
                });
                rx.recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap_or_else(|_| panic!("{cli}, {how}: seeding waited on its agent"))
                    .unwrap_or_else(|e| panic!("{cli}, {how}: {e}"));
                if how == "held" {
                    assert_eq!(
                        std::fs::read_to_string(cfg.join(name)).unwrap(),
                        login,
                        "{cli}: the copy is made"
                    );
                }
            }
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// **The room is told the fix, not "your login expired".** Built from the
    /// seeder's own error, so a change to its text is tested here too. That a
    /// failed turn says this in the room is run for real in
    /// `hermetic::what_reaches_the_room`.
    #[test]
    fn an_agent_with_no_login_of_its_own_says_how_to_give_it_one() {
        let d = scratch_269("notice");
        let src = d.join("host.json");
        std::fs::write(&src, CLAUDE_FULL).unwrap();
        let e = seed_credentials(&d.join("agent"), Some(&src)).unwrap_err();
        let n = notice_for("j1", &e, &|_| String::new());
        assert!(n.starts_with("[j1] I have no model login of my own"), "{n}");
        assert!(
            n.contains("oauth_token_file") && n.contains(reauth::ASK),
            "{n}"
        );
        assert!(!n.contains("expired"), "not the expired-login guess: {n}");

        let other = anyhow::anyhow!("agent binary not found");
        assert_eq!(
            notice_for("j1", &other, &|_| String::new()),
            explain_failure("j1", "agent binary not found")
        );

        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A provider's refusal is said in its own words** (#957).
    #[test]
    fn a_providers_refusal_is_said_in_words_to_act_on() {
        let e = anyhow::Error::new(vilago_core::Refused {
            service: vilago_core::Service::OpenRouter,
            kind: vilago_core::Kind::NoCredits,
            until: None,
            raw: "openrouter returned 402 Payment Required: {}".into(),
        });
        let never = |_: u64| -> String { unreachable!("no time in a credits notice") };
        assert_eq!(
            notice_for("j1", &e, &never),
            "[j1] OpenRouter has no credits left, so I couldn't answer. Add some at \
             openrouter.ai/settings/credits, then write to me again."
        );
        // Anything else is as before.
        assert_eq!(
            notice_for("j1", &anyhow::anyhow!("agent binary not found"), &never),
            explain_failure("j1", "agent binary not found")
        );
    }

    /// **A Codex agent that declines says why** (#1250), in its own words
    /// and not `explain_failure`'s "I could not answer that".
    #[test]
    fn a_codex_agent_that_declines_says_why() {
        let why = "I only answer Yuki: I run on Codex, which can't keep Yuki's login safe \
                   in a turn somebody else asks for.";
        let e = anyhow::Error::new(CodexDeclines(why.into()));
        assert_eq!(
            notice_for("j1", &e, &|_| String::new()),
            format!("[j1] {why}")
        );
    }

    /// **Codex: copied, and warned about once** (#269, Yuki: warn codex). The
    /// seeder's own call is what makes the second ask come back `None` -- so
    /// a seeder that stopped warning fails here, not only in a log nobody reads.
    #[test]
    fn a_codex_login_that_rotates_is_copied_and_warned_about_once() {
        let d = scratch_269("codex");
        let src = d.join("auth.json");
        std::fs::write(&src, CODEX_CHATGPT).unwrap();
        let cfg = d.join("agent");
        seed_codex_auth(&cfg, Some(&src)).expect("copied, not refused");
        assert!(cfg.join("auth.json").exists());
        {
            use std::os::unix::fs::PermissionsExt;
            let copy = cfg.join("auth.json");
            assert_eq!(std::fs::read(&copy).unwrap(), std::fs::read(&src).unwrap());
            let mode = std::fs::metadata(&copy).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "the copied login is {mode:o}");
        }
        assert_eq!(
            codex_refresh_warning(&src),
            None,
            "the seeder has already warned about this file"
        );

        let key = d.join("key.json");
        std::fs::write(&key, CODEX_KEY).unwrap();
        seed_codex_auth(&d.join("agent2"), Some(&key)).unwrap();
        assert!(
            codex_refresh_warning(&key).is_some(),
            "an API-key login is not warned about"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Both states that used to be silent now say so, and every ordinary
    /// seed says nothing.
    #[test]
    fn a_seed_that_meets_an_empty_file_says_which_one_and_what_to_do() {
        let d = Path::new("/h/yuki/j1/config/.credentials.json");
        // Copied, or both fine: nothing to say.
        assert_eq!(empty_credential_note(d, true, true, false), None);
        assert_eq!(empty_credential_note(d, false, true, true), None);
        // The agent's copy is empty and staying that way.
        let n = empty_credential_note(d, false, true, false).expect("must speak");
        assert!(
            n.contains("holds no credential") && n.contains("oauth_token_file"),
            "{n}"
        );
        assert!(n.contains("#269"), "{n}");
        // The operator's is empty and a working copy was kept.
        let n = empty_credential_note(d, false, false, true).expect("must speak");
        assert!(n.contains("operator's login holds no credential"), "{n}");
    }

    /// **A one-to-one skips triage** (#278). Its answerer is known from who
    /// is in it, so the round is routed with no reading: the answer turn runs
    /// at once, and the rows are raised after the reply.
    #[test]
    fn a_one_to_one_is_routed_without_a_reading() {
        let j2 = an_instance("yuki", "j2");
        let (who, routed, chorus) = route_the_round(true, None, vec![j2.clone()]);
        assert_eq!(
            who.iter().map(|i| i.key()).collect::<Vec<_>>(),
            vec![InstanceKey::new("yuki", "j2")]
        );
        assert!(
            routed,
            "a one-to-one pays for a triage turn to find the only agent in it"
        );
        assert_eq!(chorus, None, "a one-to-one has no chorus");
    }

    /// The group rules are unchanged: no reading, or a reading that says to
    /// walk, triages as before, and a reading that names an agent routes to
    /// it.
    #[test]
    fn a_group_is_routed_only_by_its_reading() {
        use vilago_core::reading::Route;
        let (j2, j3) = (an_instance("yuki", "j2"), an_instance("yuki", "j3"));
        let both = || vec![j2.clone(), j3.clone()];
        for route in [None, Some(Route::Walk("split"))] {
            let (who, routed, chorus) = route_the_round(false, route, both());
            assert_eq!(who.len(), 2, "the ring still walks everyone offered");
            assert!(!routed, "a group the reading did not place skipped triage");
            assert_eq!(chorus, None);
        }
        let (who, routed, _) = route_the_round(false, Some(Route::One(j3.agent.clone())), both());
        assert_eq!(
            who.iter().map(|i| i.key()).collect::<Vec<_>>(),
            vec![InstanceKey::new("yuki", "j3")]
        );
        assert!(routed);
    }
}
