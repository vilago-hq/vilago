//! **Codex on the person's own ChatGPT plan** (#986): added from Setup in
//! the Board, as Claude is (#807), through codex's own device sign-in.
//!
//! 1. **`codex.start`** on the person's seat card ([`on_seat_updates`]),
//!    from their own one-to-one. The codex CLI is found or fetched, and
//!    `codex login --device-auth` runs through [`reauth::Renewal`] in a
//!    `CODEX_HOME` of its own. Its link and one-time code go to the card as
//!    `codex.link`.
//! 2. **The person** turns on device code sign-in in ChatGPT's settings,
//!    opens the link and enters the code. Nothing comes back through the
//!    card: codex finishes by itself, writing `auth.json` ([`watch`]).
//! 3. **[`finish`]** checks the login under a directory of its own:
//!    - the account's top listed model, from `codex debug models`;
//!    - then one `codex exec` on it.
//!
//!    It keeps the login at `secrets/<person>-codex-<person>` and records
//!    the provider with [`Added::codex`]. The card is answered
//!    `codex.result`, and the housekeeping tick gives it fresh facts.
//!
//! From chat, "add provider codex" or `add_provider` (codex) answers with the
//! line that opens this in Setup, as Claude's does.
//!
//! **One kept login per person**, copied into each of their codex agents and
//! copied back when an agent's codex refreshes it
//! (`credentials::after_codex_run`): a ChatGPT login's refresh token
//! rotates.
//!
//! The provider is the person's, as Claude's is: no agent runs on it until it
//! is chosen for that agent (`providers::provider_for`).

use crate::accounts::AccountMap;
use crate::providers::{Added, ChatProviders};
use crate::reauth;
use crate::state::State;
use anyhow::{bail, Context as _, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use vilago_core::{HumanId, InstanceKey};

/// The tool, as `prefetch` and mise name it.
const KIND: &str = "codex";

/// **A person's Codex provider's name**: `codex-<person>`.
pub(crate) fn name_for(person: &HumanId) -> String {
    vilago_core::claudelogins::codex_name_for(person)
}

/// What a person types to add Codex without asking an agent.
pub(crate) const ASK: &str = "add provider codex";

/// Whether `text` is [`ASK`], in any case and spacing.
pub(crate) fn is_the_ask(text: &str) -> bool {
    crate::signin::is_the_ask::<CodexSignIn>(text)
}

/// **Codex's sign-in, as [`crate::signin`] runs it** (#1689): its words,
/// its CLI, and what waits for the person -- a sign-in with every card that
/// asked for it.
pub(crate) struct CodexSignIn;

impl crate::signin::Kind for CodexSignIn {
    const TITLE: &'static str = "Codex";
    const ASK: &'static str = ASK;
    const TOOL: &'static str = KIND;
    const CLI: crate::turn_spawned::Cli = crate::turn_spawned::Cli::Codex;
    const NEITHER: &'static str =
        "Codex is not installed here, and there is no mise to fetch it with";
    const SETUP_LINE: &'static str = "Add Codex: tap to open";
    const SETUP_HREF: &'static str = "index.html#setup-codex";
    type Waiting = Signing;
    type Tools = Tools;
    fn name_for(person: &HumanId) -> String {
        name_for(person)
    }
    fn tools_here() -> Tools {
        Tools::here()
    }

    const WHAT: &'static str = "Codex sign-in";
    const CARD: &'static str = "card";
    const START: &'static str = "codex.start";
    const HANDLER: vilago_board::kinds::Handler = vilago_board::kinds::Handler::CodexSignIn;
    const FETCHING: &'static str = "codex.fetching";
    type Asker = Asker;
    /// The CLI, and the login it wrote.
    type Finishing = (PathBuf, Vec<u8>);
    fn asker(
        home: &Path,
        person: &HumanId,
        ctx: &crate::dc::Context,
        msg: crate::dc::MsgId,
        request: &str,
        p: &serde_json::Value,
    ) -> Asker {
        // **The row only when this flow closes it**, as Claude's (deploy, on
        // #816): any other id is dropped.
        let row = p["row"]
            .as_str()
            .filter(|r| crate::keycard::flow_closes(home, person, r, KIND))
            .map(str::to_string);
        Asker {
            ctx: ctx.clone(),
            msg,
            request: request.to_string(),
            row,
        }
    }
    fn request(a: &Asker) -> &str {
        &a.request
    }
    fn tell(
        home: &Path,
        a: &Asker,
        payload: serde_json::Value,
    ) -> impl std::future::Future<Output = Result<()>> + Send {
        post(home, a, payload)
    }
    fn cli(t: &Tools) -> (&Codex, reauth::Isolation) {
        (&t.codex, t.isolation)
    }
    fn start(bin: &Path, scratch: &Path, isolation: reauth::Isolation) -> Result<reauth::Renewal> {
        reauth::Renewal::start_login(bin, scratch, isolation, reauth::Login::CodexDeviceAuth)
    }
    fn waits(login: reauth::Renewal, bin: PathBuf, a: &Asker) -> Signing {
        Signing {
            login,
            bin,
            askers: vec![a.clone()],
        }
    }
    /// Never: **its watcher alone ends a sign-in, at expiry too** (#986
    /// review). Removed as it's looked up, its cards would never hear how
    /// it ended.
    fn over(_: &Signing) -> bool {
        false
    }
    /// A start while one waits joins it: its card is answered with the same
    /// link and code, and with the result.
    fn join(s: &mut Signing, a: &Asker) {
        s.askers.push(a.clone());
    }
    fn link_json(request: &str, s: &Signing) -> serde_json::Value {
        link_json(
            request,
            &s.login.url,
            s.login.code.as_deref().unwrap_or_default(),
        )
    }
    fn failed_json(request: &str, why: &str) -> serde_json::Value {
        failed_json(request, why)
    }
    /// Watched until it finishes by itself ([`watch`]).
    async fn started(home: PathBuf, person: HumanId) {
        watch(&home, &person).await
    }
    fn finish(home: &Path, person: &HumanId, (bin, auth): (PathBuf, Vec<u8>)) -> Result<String> {
        finish(home, person, &bin, &auth)
    }
}

/// **[`ASK`], typed** (#986): answered without a turn, as every sign-in's
/// ask is ([`crate::signin::asked_by_name`]).
pub(crate) fn asked_by_name<'a>(
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
    key: &'a InstanceKey,
    agent: &'a crate::dc::Context,
    chat: crate::dc::ChatId,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    crate::signin::asked_by_name::<CodexSignIn>(home, accounts, st, key, agent, chat)
}

/// **Where `person`'s login is kept, and what a sign-in is held under**:
/// `secrets/<person>-codex-<person>` under `home`. One sign-in per person.
fn login_id(home: &Path, person: &HumanId) -> PathBuf {
    crate::signin::login_id::<CodexSignIn>(home, person)
}

/// A card to answer: where the start came from.
#[derive(Clone)]
pub(crate) struct Asker {
    ctx: crate::dc::Context,
    msg: crate::dc::MsgId,
    request: String,
    /// The person's own live row whose button opened this sheet, closed once
    /// Codex is added (#990 review), as Claude's flow closes its row.
    row: Option<String>,
}

/// **A sign-in waiting for the person**, with every card that asked for it.
pub(crate) struct Signing {
    login: reauth::Renewal,
    /// The CLI it runs, which the check after it runs too.
    bin: PathBuf,
    askers: Vec<Asker>,
}

/// **The sign-ins waiting**, by [`login_id`]. In memory, as Claude's are:
/// the device code is redeemable only while its codex waits. After a
/// restart the person starts again.
fn waiting(home: &Path) -> &'static Mutex<HashMap<PathBuf, Signing>> {
    crate::signin::waiting::<CodexSignIn>(home)
}

/// **No sign-in is waiting or being started for `person`** (#987): what a
/// refused start leaves. A start claims before it returns
/// ([`crate::signin::start_from_card`]), so one wrongly taken is seen at
/// once, with nothing to wait for. Claimed first: a start puts its sign-in
/// in [`waiting`] before it lets go.
#[cfg(test)]
pub(crate) fn nothing_started(home: &Path, person: &HumanId) -> bool {
    crate::signin::nothing_started::<CodexSignIn>(home, person)
}

/// **Where the sign-in's CLI comes from**, as every sign-in's
/// ([`crate::signin::Source`]).
pub(crate) use crate::signin::Source as Codex;

/// **The CLI a sign-in runs, and how it is isolated.** Passed in so a test
/// can hand over a stand-in.
#[derive(Clone, Debug)]
pub(crate) struct Tools {
    pub(crate) codex: Codex,
    pub(crate) isolation: reauth::Isolation,
}

impl Tools {
    /// This install's; in a test build, nowhere, so no test fetches codex or
    /// starts a real sign-in.
    pub(crate) fn here() -> Tools {
        if cfg!(test) {
            return Tools {
                codex: Codex::Nowhere,
                isolation: reauth::Isolation::Container,
            };
        }
        Tools {
            codex: Codex::Here,
            isolation: reauth::Isolation::here(),
        }
    }
}

/// Run `home`'s Codex sign-ins with `tools`.
#[cfg(test)]
pub(crate) fn use_tools(home: &Path, tools: Tools) {
    crate::signin::use_tools::<CodexSignIn>(home, tools)
}

/// **The Board's Codex updates, on a seat card** (#986): `codex.start` from
/// the card in `seat`'s person's one-to-one, while it still is one, started
/// by the sign-ins' machine ([`crate::signin::seat_updates`]). Boxed, as
/// Claude's is.
pub(crate) fn on_seat_updates<'a>(
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
    account: u32,
    msg: u32,
    seat: &'a InstanceKey,
    items: &'a [serde_json::Value],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(crate::signin::seat_updates::<CodexSignIn>(
        vilago_home::here::Here::new(home, accounts, st),
        account,
        msg,
        seat,
        items,
    ))
}

/// What a waiting sign-in came to.
enum Came {
    /// Codex signed in: the login it wrote, and the CLI.
    SignedIn(Vec<u8>, PathBuf),
    /// It ended without one, or the code expired.
    Ended(String),
}

/// **Wait for `person`'s sign-in to finish**, then [`finish`] it and answer
/// every card that asked. Polled: codex finishes by itself once the person
/// has entered the code.
async fn watch(home: &Path, person: &HumanId) {
    let id = login_id(home, person);
    let (came, signing) = loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let mut m = waiting(home).lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = m.get_mut(&id) else {
            return;
        };
        let came = if s.login.started.elapsed() > reauth::WAITS {
            Some(Came::Ended(
                "The code expired after 15 minutes. Start again.".into(),
            ))
        } else {
            match s.login.signed_in() {
                Ok(None) => None,
                Ok(Some(auth)) => Some(Came::SignedIn(auth, s.bin.clone())),
                // Never the code (#990 review): it reaches a log line too.
                Err(e) => Some(Came::Ended(match &s.login.code {
                    Some(code) if !code.is_empty() => {
                        format!("{e:#}").replace(code.as_str(), "[the code]")
                    }
                    _ => format!("{e:#}"),
                })),
            }
        };
        if let Some(came) = came {
            let s = m.remove(&id).expect("looked up above");
            break (came, s);
        }
    };
    // Dropped off the runtime, which ends the sign-in's codex and removes
    // its directory -- the login has been read -- and may wait for it.
    let Signing { login, askers, .. } = signing;
    let _ = tokio::task::spawn_blocking(move || drop(login)).await;
    let answer = match came {
        Came::Ended(why) => Err(why),
        Came::SignedIn(auth, bin) => {
            crate::signin::finish::<CodexSignIn>(home, person, (bin, auth)).await
        }
    };
    crate::signin::logged::<CodexSignIn>(person, &answer);
    // The rows its sheets were opened from, closed before the cards hear.
    if answer.is_ok() {
        for row in askers.iter().filter_map(|a| a.row.as_deref()) {
            crate::keycard::close_the_row(home, person, row, KIND);
        }
    }
    for a in askers {
        let payload = match &answer {
            Ok(said) => result_json(&a.request, said),
            Err(why) => failed_json(&a.request, why),
        };
        if let Err(e) = post(home, &a, payload).await {
            eprintln!(
                "vilago: could not tell {}'s card how its Codex sign-in ended: {e:#}",
                person.0
            );
        }
    }
}

/// **Check the login codex wrote, keep it, and record the provider.** What
/// to tell the person.
///
/// Under a directory of its own, as a turn's `CODEX_HOME`: the account's top
/// listed model, then one request on it. Only then is it kept -- read back
/// from that directory, where a refresh during the check would have landed --
/// at [`login_id`], whole and at 0600. A sign-in for a provider the person
/// already has ("Sign in again") keeps the new login and adds nothing.
fn finish(home: &Path, person: &HumanId, bin: &Path, auth: &[u8]) -> Result<String> {
    let v: serde_json::Value =
        serde_json::from_slice(auth).context("Codex signed in, but left a login it can't read")?;
    if v["auth_mode"].as_str() != Some("chatgpt")
        || !crate::credentials::non_empty_at(&v, &["tokens", "refresh_token"])
    {
        bail!("Codex signed in, but not with a ChatGPT plan, so nothing was added");
    }
    // Copy-back binds a refresh to its account (#986 review): a login that
    // names none could never be kept current.
    if !crate::credentials::non_empty_at(&v, &["tokens", "account_id"]) {
        bail!("Codex signed in, but its login names no account, so nothing was added");
    }
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = home
        .join("renewing")
        .join(format!("codex-check-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
    let checked = (|| {
        vilago_core::atomic::replace(&dir.join("auth.json"), auth, Some(0o600))?;
        let model = top_model(bin, &dir)?;
        answers(bin, &dir, &model)?;
        let kept = std::fs::read(dir.join("auth.json"))?;
        Ok::<_, anyhow::Error>((model, kept))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    let (model, kept) = checked
        .context("Codex signed in, but didn't answer with that login, so nothing was added")?;
    let file = login_id(home, person);
    crate::credentials::keep_codex_login(&file, &kept).with_context(|| {
        format!(
            "Codex answered, but keeping its login at {}",
            file.display()
        )
    })?;
    let name = name_for(person);
    // **It works: one request just answered** (#819).
    crate::health::checked(
        home,
        crate::health::Whose::Person(person),
        &name,
        vilago_core::now(),
    );
    let theirs = ChatProviders::open(home);
    if theirs.of(person)?.contains_key(&name) {
        return Ok("Codex is signed in again.".into());
    }
    theirs
        .add(person, &name, Added::codex(&model), vilago_core::now())
        .context("Codex answered, but recording it")?;
    Ok(format!(
        "Codex added, on {model}. Choose it for an agent in that agent's settings."
    ))
}

/// **The account's top listed model**, from `codex debug models` under
/// `dir`: the lowest `priority` of those with `visibility: "list"`. Named,
/// never `None`: `None` is the CLI's built-in default (config.rs).
fn top_model(bin: &Path, dir: &Path) -> Result<String> {
    let mut cmd = std::process::Command::new(bin);
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir)
        .env("CODEX_HOME", dir)
        .current_dir(dir)
        .args(["debug", "models", "-c", "cli_auth_credentials_store=file"]);
    let out = vilago_core::child::run(cmd, None, Some(std::time::Duration::from_secs(60)), None)
        .with_context(|| format!("spawning {}", bin.display()))?
        .complete()?;
    if !out.status.success() {
        bail!(
            "codex debug models exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    crate::efforts::top_listed_codex(&out.stdout)
}

/// One `codex exec` on `model` under `dir`, asked for one word: whether the
/// login answers. Read-only, in an empty directory, with no user config.
fn answers(bin: &Path, dir: &Path, model: &str) -> Result<()> {
    let mut cmd = std::process::Command::new(bin);
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir)
        .env("CODEX_HOME", dir)
        .current_dir(dir)
        .args([
            "exec",
            "--json",
            "--skip-git-repo-check",
            "--ignore-user-config",
            "-s",
            "read-only",
            "-c",
            "cli_auth_credentials_store=file",
            "-m",
            model,
            "reply with the single word OK",
        ]);
    let out = vilago_core::child::run(cmd, None, Some(std::time::Duration::from_secs(90)), None)
        .with_context(|| format!("spawning {}", bin.display()))?
        .complete()?;
    let text = String::from_utf8_lossy(&out.stdout);
    if crate::codex::login_was_refused(&text) {
        bail!("ChatGPT refused the sign-in");
    }
    let replied = text.lines().any(|l| {
        serde_json::from_str::<serde_json::Value>(l.trim())
            .is_ok_and(|v| v["type"] == "item.completed" && v["item"]["type"] == "agent_message")
    });
    if !out.status.success() || !replied {
        bail!(
            "codex exec exited {} without a reply: {}",
            out.status,
            reauth::masked(String::from_utf8_lossy(&out.stderr).trim())
        );
    }
    Ok(())
}

fn link_json(request: &str, url: &str, code: &str) -> serde_json::Value {
    serde_json::json!({"v": 1, "kind": "codex.link", "request": request, "url": url, "code": code})
}

/// Why, as the card shows it, through [`reauth::masked`].
fn failed_json(request: &str, why: &str) -> serde_json::Value {
    serde_json::json!({"v": 1, "kind": "codex.failed", "request": request,
        "reason": reauth::masked(why)})
}

fn result_json(request: &str, said: &str) -> serde_json::Value {
    serde_json::json!({"v": 1, "kind": "codex.result", "request": request, "ok": true,
        "said": said})
}

/// Post `payload` into the seat card that asked, through
/// [`crate::cards::post`].
async fn post(home: &Path, asker: &Asker, payload: serde_json::Value) -> Result<()> {
    crate::cards::post(home, &asker.ctx, asker.msg, payload, None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A login that names no account is not kept** (#986 review, M7):
    /// copy-back binds a refresh to the account, so a login without one
    /// could never be kept current.
    #[test]
    fn a_login_that_names_no_account_is_not_kept() {
        let home = vilago_core::test_support::scratch("codex-no-account");
        let yuki = HumanId("yuki".into());
        let auth = br#"{"auth_mode":"chatgpt","tokens":{"access_token":"a","refresh_token":"r"},"last_refresh":"2026-10-10T00:00:00Z"}"#;
        let e = format!(
            "{:#}",
            finish(&home, &yuki, Path::new("/nonexistent/codex"), auth).unwrap_err()
        );
        assert!(e.contains("names no account"), "{e}");
        assert!(!login_id(&home, &yuki).exists());
    }
}
