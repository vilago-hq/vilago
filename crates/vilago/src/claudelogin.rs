//! **Claude added from chat** (#794): a person adds Claude, on their own
//! Claude subscription, as a provider for their agents, without a terminal.
//!
//! 1. They ask -- their agent's `add_provider` with kind `claude`, or by
//!    typing [`ASK`] -- in a one-to-one with one of their agents.
//! 2. After the turn, [`start_claude_logins`] finds the `claude` CLI, or
//!    fetches it with mise, runs `claude setup-token` through
//!    [`reauth::Renewal`] as a renewal does, and sends the link it prints
//!    into that one-to-one.
//! 3. They paste the code it shows them in a one-to-one with any of their
//!    agents. [`code_reply`] says at once that it has the code, and in a
//!    task of its own types it into the waiting login, which writes the
//!    token to a pending file. One `claude -p` call is made with that
//!    token; only if it answers is the token moved to
//!    `secrets/<person>-claude-<person>` and the provider recorded in
//!    `providers.jsonl` with `Added::claude`.
//!
//! **From the Tasks app** (#807): the same login, started by `claude.start`
//! on the person's seat card ([`on_seat_updates`]), its link posted to the
//! card as `claude.link`, and its code sealed to a handoff
//! (`handoff.submit` with `secret_type: "claude-code"`), which `keycard`
//! opens and hands to [`finish_from_card`]. The code never passes through
//! the chat.
//!
//! The provider is the person's, like any provider added from chat: no agent
//! runs on it until it is chosen for that agent (`providers::provider_for`),
//! and `config.toml` is not written.

use crate::accounts::AccountMap;
use crate::providers::{Added, ChatProviders};
use crate::reauth;
use crate::state::State;
use anyhow::{Context as _, Result};
#[cfg(test)]
use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::Mutex;
use vilago_core::claudelogins::{name_for, ClaudeLogins, KIND, MODEL};
use vilago_core::{HumanId, InstanceKey};
use vilago_home::here::Here;

/// What a person types to add Claude without asking an agent.
pub(crate) const ASK: &str = "add provider claude";

/// Whether `text` is [`ASK`], in any case and spacing.
pub(crate) fn is_the_ask(text: &str) -> bool {
    crate::signin::is_the_ask::<ClaudeSignIn>(text)
}

/// **Claude's sign-in, as [`crate::signin`] runs it** (#1689): its words,
/// its CLI, and what waits for the person -- a login waiting for its code.
pub(crate) struct ClaudeSignIn;

impl crate::signin::Kind for ClaudeSignIn {
    const TITLE: &'static str = "Claude";
    const ASK: &'static str = ASK;
    const TOOL: &'static str = KIND;
    const CLI: crate::turn_spawned::Cli = crate::turn_spawned::Cli::Claude;
    const NEITHER: &'static str =
        "Claude Code is not installed here, and there is no mise to fetch it with";
    const SETUP_LINE: &'static str = "Add Claude: tap to open";
    const SETUP_HREF: &'static str = "index.html#setup-claude";
    type Waiting = Adding;
    type Tools = Tools;
    fn name_for(person: &HumanId) -> String {
        name_for(person)
    }
    fn tools_here() -> Tools {
        Tools::here()
    }

    const WHAT: &'static str = "Claude login";
    const CARD: &'static str = "Tasks card";
    const START: &'static str = "claude.start";
    const HANDLER: vilago_board::kinds::Handler = vilago_board::kinds::Handler::ClaudeSignIn;
    const FETCHING: &'static str = "claude.fetching";
    type Asker = Asker;
    /// The login, and the code the person typed into the app.
    type Finishing = (Adding, String);
    fn asker(
        _: &Path,
        _: &HumanId,
        ctx: &crate::dc::Context,
        msg: crate::dc::MsgId,
        request: &str,
        _: &serde_json::Value,
    ) -> Asker {
        Asker {
            ctx: ctx.clone(),
            msg,
            request: request.to_string(),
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
    fn cli(t: &Tools) -> (&Claude, reauth::Isolation) {
        (&t.claude, t.isolation)
    }
    fn start(bin: &Path, scratch: &Path, isolation: reauth::Isolation) -> Result<reauth::Renewal> {
        reauth::Renewal::start_with(bin, scratch, isolation)
    }
    fn waits(login: reauth::Renewal, bin: PathBuf, _: &Asker) -> Adding {
        Adding {
            login,
            bin,
            model: MODEL.to_string(),
        }
    }
    /// Older than [`reauth::WAITS`]: dropped as it's looked up, which kills
    /// its process.
    fn over(a: &Adding) -> bool {
        a.login.started.elapsed() > reauth::WAITS
    }
    /// A start while one waits is given its link, and nothing of it is kept:
    /// the code comes from whichever card finishes it.
    fn join(_: &mut Adding, _: &Asker) {}
    fn link_json(request: &str, a: &Adding) -> serde_json::Value {
        link_json(request, &a.login.url)
    }
    fn failed_json(request: &str, why: &str) -> serde_json::Value {
        failed_json(request, why)
    }
    /// Nothing: it waits for its code from the card ([`finish_from_card`]).
    fn started(_: PathBuf, _: HumanId) -> impl std::future::Future<Output = ()> + Send + 'static {
        std::future::ready(())
    }
    fn finish(home: &Path, person: &HumanId, (adding, code): (Adding, String)) -> Result<String> {
        finish(home, person, adding, &code)
    }
}

/// A card to answer: where the start came from.
#[derive(Clone)]
pub(crate) struct Asker {
    ctx: crate::dc::Context,
    msg: crate::dc::MsgId,
    request: String,
}

/// A login waiting for its code.
pub(crate) struct Adding {
    login: reauth::Renewal,
    /// The CLI the login runs. The check after the code runs it too.
    bin: PathBuf,
    model: String,
}

/// **What `person`'s login is held under: the token file it will write**,
/// `secrets/<person>-claude-<person>` under `home`. One login per person,
/// and, as a renewal is held by its file, never a key another install's
/// person of the same name shares -- every test install has a "yuki".
fn login_id(home: &Path, person: &HumanId) -> PathBuf {
    crate::signin::login_id::<ClaudeSignIn>(home, person)
}

/// **The logins waiting for a code**, by [`login_id`]. In memory, as
/// `ring::renewals` is: the verifier that makes the code redeemable is in
/// the waiting process, so a login cannot outlive the harness. After a
/// restart the person asks again.
#[cfg(test)]
fn waiting(home: &Path) -> &'static Mutex<HashMap<PathBuf, Adding>> {
    crate::signin::waiting::<ClaudeSignIn>(home)
}

/// **Where the login's CLI comes from**, as every sign-in's
/// ([`crate::signin::Source`]).
pub(crate) use crate::signin::Source as Claude;

/// **The CLI a login runs, and how it is isolated.** Passed in so a test can
/// hand over a stand-in.
#[derive(Clone, Debug)]
pub(crate) struct Tools {
    pub(crate) claude: Claude,
    pub(crate) isolation: reauth::Isolation,
}

impl Tools {
    /// This install's: the `claude` a turn would run or mise fetches, and the
    /// isolation the image says.
    ///
    /// **In a test build, nowhere**, so no test fetches 223 MB or starts a
    /// real login: a test that reaches this through `on_message` is told
    /// Claude Code cannot be fetched. Tests that start a login pass their own.
    pub(crate) fn here() -> Tools {
        if cfg!(test) {
            return Tools {
                claude: Claude::Nowhere,
                isolation: reauth::Isolation::Container,
            };
        }
        Tools {
            claude: Claude::Here,
            isolation: reauth::Isolation::here(),
        }
    }
}

/// Run the Tasks app's Claude logins for `home` with `tools`.
#[cfg(test)]
pub(crate) fn use_tools(home: &Path, tools: Tools) {
    crate::signin::use_tools::<ClaudeSignIn>(home, tools)
}

/// **Answer every request for Claude with the line that opens it in the
/// Tasks app** (#807): `add_provider` (claude) no longer starts a login in
/// the chat. The sign-in runs from Setup, where the code is typed into the
/// app and sealed, never into the chat. The request is recorded as answered
/// so; a line that could not be posted is said where it was asked.
pub(crate) async fn start_claude_logins(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let store = ClaudeLogins::open(home)?;
    for r in store.unsent()? {
        // Claimed before the line is posted (#878), as the outbox does.
        if !store.claim(r.seq)? {
            continue;
        }
        let key = InstanceKey {
            human: r.human.clone(),
            agent: r.asked_by.clone(),
        };
        // Codex (#986) is asked for in this store too, as its own kind.
        let codex = r.kind == vilago_core::claudelogins::CODEX;
        let opened = if codex {
            crate::signin::open_setup::<crate::codexlogin::CodexSignIn>(
                vilago_home::here::Here::new(home, accounts, st),
                &key,
            )
            .await
        } else {
            crate::signin::open_setup::<ClaudeSignIn>(
                vilago_home::here::Here::new(home, accounts, st),
                &key,
            )
            .await
        };
        let answered = match opened {
            Ok(()) => "answered with a line opening Setup in the Vilago app (#807)".to_string(),
            Err(e) => {
                let why = format!("{e:#}");
                crate::cards::say_refused(
                    accounts,
                    st,
                    &key,
                    &r.conv,
                    format!(
                        "I could not open Setup in the Vilago app to add {}: {why}",
                        if codex { "Codex" } else { "Claude" }
                    ),
                )
                .await;
                why
            }
        };
        store.refused(r.seq, &answered)?;
    }
    Ok(())
}

/// **[`ASK`], typed**: answered without a turn, as every sign-in's ask is
/// ([`crate::signin::asked_by_name`]).
pub(crate) fn asked_by_name<'a>(
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
    key: &'a InstanceKey,
    agent: &'a crate::dc::Context,
    chat: crate::dc::ChatId,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    crate::signin::asked_by_name::<ClaudeSignIn>(home, accounts, st, key, agent, chat)
}

/// Type `code` into the login, check the token with one call, then move it
/// into place and record the provider. The provider's name, or why not.
fn finish(home: &Path, person: &HumanId, adding: Adding, code: &str) -> Result<String> {
    let name = name_for(person);
    let file = login_id(home, person);
    let pending = file.with_file_name(format!(
        ".{}.pending",
        file.file_name()
            .and_then(|f| f.to_str())
            .unwrap_or("claude")
    ));
    adding
        .login
        .finish(code, &pending)
        .context("That did not sign in")?;
    let checked = check(home, &adding.bin, &adding.model, &pending);
    if let Err(e) = checked {
        let _ = std::fs::remove_file(&pending);
        return Err(e.context(
            "Claude signed in, but did not answer with that login, so nothing was added",
        ));
    }
    // Through `atomic::replace`, as every file put in place is: a reader of
    // the token file sees the old token or the new one, never half of one.
    let moved = std::fs::read(&pending).and_then(|token| {
        vilago_core::atomic::replace(&file, &token, Some(0o600)).map_err(std::io::Error::other)
    });
    let _ = std::fs::remove_file(&pending);
    moved.with_context(|| {
        format!(
            "Claude answered, but putting its token at {}",
            file.display()
        )
    })?;
    // **It works: `check` just asked Claude with this token** (#819). Here and
    // not in `add`, which a sign-in for a provider the person already has --
    // "Sign in again" -- never reaches.
    crate::health::checked(
        home,
        crate::health::Whose::Person(person),
        &name,
        vilago_core::now(),
    );
    let theirs = ChatProviders::open(home);
    if !theirs.of(person)?.contains_key(&name) {
        theirs
            .add(
                person,
                &name,
                Added::claude(&adding.model),
                vilago_core::now(),
            )
            .context("Claude answered, but recording it")?;
    }
    Ok(name)
}

/// One `claude -p` with the token at `token`, as `provision::provider_answers`
/// makes for a provider with a token file, in an empty directory of its own.
fn check(home: &Path, bin: &Path, model: &str, token: &Path) -> Result<()> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let token = crate::credentials::read_oauth_token(token)?;
    let dir = home
        .join("renewing")
        .join(format!("checking-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
    let answered = crate::provision::claude_answers(bin, Some(&token), Some(model), &dir);
    let _ = std::fs::remove_dir_all(&dir);
    answered
}

/// **The Tasks app's Claude updates, on a seat card** (#807): `claude.start`
/// from the card in `seat`'s person's one-to-one, while it still is one,
/// started by the sign-ins' machine ([`crate::signin::seat_updates`]).
/// Boxed here, as `keycard::on_seat_updates` is: `work::on_card_tap` calls
/// the cards' handlers one after another.
pub(crate) fn on_seat_updates<'a>(
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
    account: u32,
    msg: u32,
    seat: &'a InstanceKey,
    items: &'a [serde_json::Value],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(crate::signin::seat_updates::<ClaudeSignIn>(
        vilago_home::here::Here::new(home, accounts, st),
        account,
        msg,
        seat,
        items,
    ))
}

fn link_json(request: &str, url: &str) -> serde_json::Value {
    serde_json::json!({"v": 1, "kind": "claude.link", "request": request, "url": url})
}

/// Why, as the card shows it: through [`reauth::masked`], so no token the
/// CLI printed reaches the card.
fn failed_json(request: &str, why: &str) -> serde_json::Value {
    serde_json::json!({"v": 1, "kind": "claude.failed", "request": request,
        "reason": reauth::masked(why)})
}

/// Post `payload` into `a`'s seat card, the one `work::on_card_tap` found
/// for the person's one-to-one. Through [`crate::cards::post`], which only
/// the cards' own `post` call (#681).
async fn post(home: &Path, a: &Asker, payload: serde_json::Value) -> Result<()> {
    crate::cards::post(home, &a.ctx, a.msg, payload, None).await
}

/// **Why a code from the Tasks app added nothing.**
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NotAdded {
    /// No login of the person's is waiting: it ended after
    /// [`reauth::WAITS`], or none was started. The app offers Start again.
    NoLogin,
    /// The sign-in or the check after it failed: why, through
    /// [`reauth::masked`].
    Failed(String),
}

/// **Type `code`, opened from a handoff, into `person`'s waiting login**
/// (#807), as [`code_reply`] does with a code pasted in the chat: the
/// sign-in, one check, then the token in place and the provider recorded,
/// by [`finish`]. `person` is the handoff key file's, never the card's.
///
/// The code is held in memory and typed into the login: nothing writes it.
/// A login started in the chat takes it too, since a start from the app
/// while one waits is given that login's link.
pub(crate) async fn finish_from_card(
    home: &Path,
    person: &HumanId,
    code: String,
) -> std::result::Result<String, NotAdded> {
    let adding = crate::signin::take::<ClaudeSignIn>(home, &login_id(home, person))
        .ok_or(NotAdded::NoLogin)?;
    let ended = crate::signin::finish::<ClaudeSignIn>(home, person, (adding, code)).await;
    crate::signin::logged::<ClaudeSignIn>(person, &ended);
    ended.map_err(|why| NotAdded::Failed(reauth::masked(&why)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::hermetic::{address, Install, Says};
    use crate::reauth::tests::{fake_in, TOKEN};
    use std::sync::Arc;
    use vilago_core::{AgentId, ConvId};

    /// **A stand-in `claude`**: `setup-token` is the renewal tests' fake
    /// login with `login`'s behaviour, run in the container's way, and `-p`
    /// answers yes only for the token that login prints, handed over on
    /// descriptor 3 -- and never when `answers` is false, as a refused login
    /// does (`is_error`, exit 0).
    pub(crate) fn stand_in(dir: &Path, login: &str, answers: bool) -> PathBuf {
        let l = fake_in(dir, login, reauth::Isolation::Container);
        let p = dir.join(format!("claude-{login}-{answers}"));
        let yes = if answers {
            format!(
                r#"[ "$got" = "{TOKEN}" ] && {{ echo '{{"type":"result","is_error":false,"result":"OK"}}'; exit 0; }}"#
            )
        } else {
            String::new()
        };
        // Each `setup-token` it runs is counted in `<itself>.runs`
        // ([`setup_tokens_run`]): one login per person is one run.
        let runs = p.with_extension("runs");
        let body = format!(
            r#"#!/bin/sh
[ "$1" = setup-token ] && {{ echo run >> '{}'; exec '{}' "$@"; }}
got=$(cat <&3)
{yes}
echo '{{"type":"result","is_error":true,"api_error_status":401,"result":"Failed to authenticate"}}'
"#,
            runs.display(),
            l.display()
        );
        vilago_core::test_support::write_script(&p, &body).unwrap();
        p
    }

    /// How many logins the stand-ins in `dir` have started.
    pub(crate) fn setup_tokens_run(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "runs"))
            .map(|e| {
                std::fs::read_to_string(e.path())
                    .unwrap_or_default()
                    .lines()
                    .count()
            })
            .sum()
    }

    pub(crate) fn at(bin: PathBuf) -> Tools {
        Tools {
            claude: Claude::At(bin),
            isolation: reauth::Isolation::Container,
        }
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    /// **No login is waiting or being started for `person`** (#987): what a
    /// refused start leaves. [`claim_start`] runs before a start returns, so
    /// one wrongly taken is seen at once, with nothing to wait for.
    pub(crate) fn nothing_started(home: &Path, person: &HumanId) -> bool {
        // Claimed first (#987 review): a start puts its login in `waiting`
        // before it lets go, so one finishing between the two looks is seen.
        crate::signin::nothing_started::<ClaudeSignIn>(home, person)
    }

    /// Yuki with j1 and Sam with s1, each having said hello in their
    /// one-to-one; every turn answered "an agent's answer".
    async fn yuki_and_sam(tag: &str) -> (Install, Arc<Says>) {
        let mut i = Install::new(tag, &[("yuki", &["j1"]), ("sam", &["s1"])]).await;
        let said = Arc::new(Says::new("an agent's answer"));
        let s = said.clone();
        i.answer_with(move |_, _| s.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        for (person, agent) in [("yuki", "j1"), ("sam", "s1")] {
            let dm = i.one_to_one(person, agent).await;
            i.says(person, dm, "hello").await;
        }
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        (i, said)
    }

    /// Yuki asks j1 for Claude, as `add_provider` records it.
    fn yuki_asks(i: &Install) -> u64 {
        ClaudeLogins::open(&i.home)
            .unwrap()
            .request(
                &yuki(),
                &AgentId("j1".into()),
                &ConvId::direct(&address("j1"), &address("yuki")),
                &vilago_core::TurnId::message("ask@x"),
            )
            .unwrap()
    }

    /// `person` says `text` to `agent` in their one-to-one, and it is
    /// walked; what the person then reads there.
    async fn says(i: &Install, person: &str, agent: &str, text: &str) -> Vec<String> {
        let chat = i.one_to_one(person, agent).await;
        i.says(person, chat, text).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        i.texts(person, chat).await
    }

    /// The lines in Yuki's one-to-one with j1 that open a flow, as `(info,
    /// href)`.
    async fn yukis_lines(i: &Install) -> Vec<(String, String)> {
        crate::board::test_lines::open_lines_of(
            &i.home,
            &i.accounts,
            &i.st.registry,
            &InstanceKey::new("yuki", "j1"),
        )
        .await
    }

    /// **Typed, "add provider claude" is answered without a turn** (#807),
    /// in any case, with the line that opens Claude in Setup: no login
    /// starts in the chat. With Claude already added Yuki is told its name,
    /// and nothing is opened.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_typed_ask_is_answered_without_a_turn() {
        let (i, said) = yuki_and_sam("claudelogin-typed").await;
        let before = said.asks().len();
        says(&i, "yuki", "j1", "Add  Provider CLAUDE").await;
        assert_eq!(
            yukis_lines(&i).await,
            [(
                "Add Claude: tap to open".to_string(),
                "index.html#setup-claude".to_string()
            )]
        );
        assert!(
            !waiting(&i.home)
                .lock()
                .unwrap()
                .contains_key(&login_id(&i.home, &yuki())),
            "a login started"
        );
        assert!(ClaudeLogins::open(&i.home)
            .unwrap()
            .unsent()
            .unwrap()
            .is_empty());
        assert_eq!(said.asks().len(), before, "no turn");

        ChatProviders::open(&i.home)
            .add(&yuki(), "claude-yuki", Added::claude("sonnet"), 1)
            .unwrap();
        let seen = says(&i, "yuki", "j1", ASK).await;
        assert!(
            seen.last()
                .is_some_and(|t| t.starts_with("You already have Claude added, as \"claude-yuki\"")),
            "{seen:?}"
        );
        assert_eq!(yukis_lines(&i).await.len(), 1, "nothing more opened");
        assert_eq!(said.asks().len(), before, "still no turn");
        let seen = says(&i, "yuki", "j1", "add provider llama").await;
        assert!(
            seen.last().is_some_and(|t| t
                .starts_with("Setup in the Vilago app has nothing called")
                && t.contains("claude")),
            "the kinds it names include Claude: {seen:?}"
        );
    }

    /// **"Sign in again" says it works at once** (#819): for a person who
    /// already has Claude -- the path that never calls `add` -- a refusal is
    /// replaced by `works: true` as soon as the new token answers its check,
    /// with no turn.
    #[test]
    fn signing_in_again_says_it_works() {
        use crate::health::{record, Health, Outcome, Whose};
        let home = vilago_core::test_support::scratch("claudelogin-health");
        let bin = stand_in(&home, "good", true);
        let j = yuki();
        let name = name_for(&j);
        ChatProviders::open(&home)
            .add(&j, &name, Added::claude("sonnet"), 1)
            .unwrap();
        record(
            &home,
            Whose::Person(&j),
            &name,
            90,
            100,
            &Outcome::Refused("Failed to authenticate".into()),
        );
        let login = reauth::Renewal::start_with(&bin, &home, reauth::Isolation::Container)
            .expect("the stand-in's login starts");
        let adding = Adding {
            login,
            bin: bin.clone(),
            model: "sonnet".into(),
        };
        assert_eq!(
            finish(&home, &j, adding, "pasted-code-0123456789").unwrap(),
            name
        );
        assert_eq!(
            Health::load(&home).works(Whose::Person(&j), &name),
            Some(true)
        );
    }

    /// **What `claude.failed` says is masked** (#807, planner on #820): a
    /// token-shaped word in why a login did not start reaches the card cut
    /// to its prefix.
    #[test]
    fn a_failure_said_to_the_card_is_masked() {
        let j = failed_json(
            "0f1e2d3c4b5a6978",
            "it said sk-ant-oat01-AbCdEf0123456789 then stopped",
        );
        let why = j["reason"].as_str().unwrap();
        assert!(why.contains("sk-ant-…"), "{why}");
        assert!(!why.contains("sk-ant-oat01"), "{why}");
        assert_eq!(j["request"], "0f1e2d3c4b5a6978");
    }

    /// **`add_provider` (claude) posts the line and starts no login** (#807):
    /// the request it records is answered with the line that opens Claude in
    /// Setup, and recorded as answered so.
    #[tokio::test(flavor = "multi_thread")]
    async fn add_provider_claude_posts_a_line_and_starts_no_login() {
        let (i, _) = yuki_and_sam("claudelogin-line").await;
        let seq = yuki_asks(&i);
        start_claude_logins(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        assert_eq!(
            yukis_lines(&i).await,
            [(
                "Add Claude: tap to open".to_string(),
                "index.html#setup-claude".to_string()
            )]
        );
        let store = ClaudeLogins::open(&i.home).unwrap();
        assert!(store.unsent().unwrap().is_empty());
        assert_eq!(
            store.refusal(seq).unwrap().as_deref(),
            Some("answered with a line opening Setup in the Vilago app (#807)")
        );
        assert!(
            !waiting(&i.home)
                .lock()
                .unwrap()
                .contains_key(&login_id(&i.home, &yuki())),
            "a login started"
        );
        let seen = i.texts("yuki", i.one_to_one("yuki", "j1").await).await;
        assert!(
            !seen.iter().any(|t| t.contains("claude.ai")),
            "a link in the chat: {seen:?}"
        );
    }

    /// **`add_provider` (codex) posts Codex's own line** (#986): the same
    /// drain, the line that opens Codex in Setup.
    #[tokio::test(flavor = "multi_thread")]
    async fn add_provider_codex_posts_its_own_line() {
        let (i, _) = yuki_and_sam("codexlogin-line").await;
        let seq = ClaudeLogins::open(&i.home)
            .unwrap()
            .request_kind(
                &yuki(),
                &AgentId("j1".into()),
                &ConvId::direct(&address("j1"), &address("yuki")),
                &vilago_core::TurnId::message("ask@x"),
                vilago_core::claudelogins::CODEX,
            )
            .unwrap();
        start_claude_logins(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        assert_eq!(
            yukis_lines(&i).await,
            [(
                "Add Codex: tap to open".to_string(),
                "index.html#setup-codex".to_string()
            )]
        );
        assert!(ClaudeLogins::open(&i.home)
            .unwrap()
            .refusal(seq)
            .unwrap()
            .is_some());
    }

    /// **"add provider codex", typed** (#986): answered at once, with no
    /// turn, by the line that opens Codex in Setup; once Codex is added, by
    /// its name. And the kinds Setup names include it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_typed_codex_ask_is_answered_without_a_turn() {
        let (i, said) = yuki_and_sam("codexlogin-typed").await;
        let before = said.asks().len();
        says(&i, "yuki", "j1", "Add Provider  Codex").await;
        assert_eq!(
            yukis_lines(&i).await,
            [(
                "Add Codex: tap to open".to_string(),
                "index.html#setup-codex".to_string()
            )]
        );
        assert_eq!(said.asks().len(), before, "no turn");
        ChatProviders::open(&i.home)
            .add(&yuki(), "codex-yuki", Added::codex("gpt-top"), 1)
            .unwrap();
        let seen = says(&i, "yuki", "j1", crate::codexlogin::ASK).await;
        assert!(
            seen.last()
                .is_some_and(|t| t.starts_with("You already have Codex added, as \"codex-yuki\"")),
            "{seen:?}"
        );
        assert_eq!(yukis_lines(&i).await.len(), 1, "nothing more opened");
        let seen = says(&i, "yuki", "j1", "add provider llama").await;
        assert!(
            seen.last().is_some_and(|t| t.contains("codex")),
            "the kinds it names include Codex: {seen:?}"
        );
    }

    #[test]
    fn the_codex_ask_is_the_words_in_any_case_and_spacing() {
        assert!(crate::codexlogin::is_the_ask("add provider codex"));
        assert!(crate::codexlogin::is_the_ask("  Add Provider  CODEX "));
        assert!(!crate::codexlogin::is_the_ask("add provider claude"));
    }

    #[test]
    fn the_ask_is_the_words_in_any_case_and_spacing() {
        assert!(is_the_ask("add provider claude"));
        assert!(is_the_ask("  Add Provider  CLAUDE "));
        assert!(!is_the_ask("add provider"));
        assert!(!is_the_ask("add provider claude please"));
        assert!(!is_the_ask("add provider claude-code"));
    }
}
