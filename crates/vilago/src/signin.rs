//! **One sign-in flow, Claude's and Codex's** (#1689, architecture review
//! T3): what the two add-a-provider sign-ins share, in one place, and the
//! [`Kind`] each is. `claudelogin` and `codexlogin` were near-copies that had
//! begun to drift; each fix had to land twice.
//!
//! **The flow, step by step:**
//!
//! 1. **Asked.** The person types its [`Kind::ASK`] ([`is_the_ask`],
//!    [`asked_by_name`]) or an agent's `add_provider` asks for it; either
//!    way they're given the line that opens it in Setup ([`open_setup`]),
//!    or told it's already added.
//! 2. **Started**, from the card in their one-to-one ([`seat_updates`],
//!    [`start_from_card`]): one sign-in per person, held by the login file
//!    it will write ([`login_id`]). Being started, it's [`claim`]ed; once it
//!    waits for the person, it's in [`waiting`].
//! 3. **Its CLI** found, or fetched with mise ([`locate`], [`fetch`]).
//! 4. **Its link** posted to the card, and to a start that came while it
//!    was being started ([`once_started`]) or while it waits.
//! 5. **Finished** ([`finish`], [`logged`]), and the card told how it ended.
//!
//! **The machine is one; where the two drift is each kind's hook** (#1689:
//! "don't level them"):
//! - **Claude** finishes when the person types the code into the app,
//!   sealed (`claudelogin::finish_from_card`, from `keycard`, which tells
//!   that card how it ended): its [`Kind::started`] does nothing. A start
//!   while one waits gets its link ([`Kind::join`] keeps nothing); one
//!   waiting too long is dropped as it's looked up ([`Kind::over`]).
//! - **Codex** finishes by itself, watched (`codexlogin::watch`, its
//!   [`Kind::started`]). A start while one waits **joins** it: its card is
//!   kept with the sign-in's askers, given the same link and code, and told
//!   the result. An asker carries the person's live row ([`Kind::asker`]),
//!   which is closed once Codex is added.
//! - Each starts its own login ([`Kind::start`]) and posts its own card
//!   kinds ([`Kind::link_json`]: `claude.link` with a URL; `codex.link`
//!   with a URL and a code).

use crate::accounts::AccountMap;
use crate::providers::{key_file, ChatProviders};
use crate::reauth::{self, Isolation, Renewal};
use crate::state::State;
use crate::turn_spawned::Cli;
use anyhow::{bail, Context as _, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use vilago_core::held::Hold;
use vilago_core::{HumanId, InstanceKey};
use vilago_home::here::Here;

/// **What one kind of sign-in is**: its words, its CLI, what it keeps while
/// a sign-in waits, and the hooks where the machine's steps differ for it.
pub(crate) trait Kind: 'static {
    /// "Claude", "Codex": as a person reads it.
    const TITLE: &'static str;
    /// What a person types to add it without asking an agent.
    const ASK: &'static str;
    /// The tool, as `prefetch` and mise name it.
    const TOOL: &'static str;
    /// The CLI its sign-in runs.
    const CLI: Cli;
    /// Why it can't be run here: neither installed nor fetchable.
    const NEITHER: &'static str;
    /// Setup's line in the chat, and where its tap opens.
    const SETUP_LINE: &'static str;
    const SETUP_HREF: &'static str;
    /// **A sign-in waiting for the person**: the login under way, and what
    /// its finish needs.
    type Waiting: Send + 'static;
    /// **The CLI a sign-in runs, and how it's isolated**: a test hands over
    /// a stand-in.
    type Tools: Clone + Send + Sync + 'static;
    /// The person's provider's name: `claude-<person>`, `codex-<person>`.
    fn name_for(person: &HumanId) -> String;
    /// This install's tools; in a test build, none that fetches or signs in.
    fn tools_here() -> Self::Tools;

    // ---- The machine's hooks (#1689, PR 2).

    /// "Claude login", "Codex sign-in": as its log lines, and its card's
    /// "did not start", name it.
    const WHAT: &'static str;
    /// "Tasks card", "card": as its log lines name the card.
    const CARD: &'static str;
    /// The card's start it answers (`claude.start`), and who takes it.
    const START: &'static str;
    const HANDLER: vilago_board::kinds::Handler;
    /// The card kind that says its CLI is being fetched.
    const FETCHING: &'static str;
    /// **A card that asked**, as the kind keeps it.
    type Asker: Clone + Send + Sync + 'static;
    /// **What its finish is handed.**
    type Finishing: Send + 'static;
    /// The asker for the start `p`, from `person`'s card at `msg`: Codex's
    /// carries the person's live row, when its flow closes it.
    fn asker(
        home: &Path,
        person: &HumanId,
        ctx: &crate::dc::Context,
        msg: crate::dc::MsgId,
        request: &str,
        p: &Value,
    ) -> Self::Asker;
    /// The request it answers.
    fn request(a: &Self::Asker) -> &str;
    /// Post `payload` on `a`'s card.
    fn tell(
        home: &Path,
        a: &Self::Asker,
        payload: Value,
    ) -> impl Future<Output = Result<()>> + Send;
    /// Where its CLI comes from, and how its login is isolated.
    fn cli(t: &Self::Tools) -> (&Source, Isolation);
    /// **Start its login** with `bin`, under `scratch`, until it has its
    /// link. Blocking.
    fn start(bin: &Path, scratch: &Path, isolation: Isolation) -> Result<Renewal>;
    /// What waits for the person once `a` has been given `login`'s link.
    fn waits(login: Renewal, bin: PathBuf, a: &Self::Asker) -> Self::Waiting;
    /// **Whether one waiting is over as it's looked up**, and dropped then.
    fn over(w: &Self::Waiting) -> bool;
    /// **A start while one waits**: what of `a` is kept with it.
    fn join(w: &mut Self::Waiting, a: &Self::Asker);
    /// **Its link, as the card shows it**: how its link and code are read.
    fn link_json(request: &str, w: &Self::Waiting) -> Value;
    /// Why it failed, as the card shows it: through [`reauth::masked`].
    fn failed_json(request: &str, why: &str) -> Value;
    /// **Once it waits for the person**: what finishes it.
    fn started(home: PathBuf, person: HumanId) -> impl Future<Output = ()> + Send + 'static;
    /// **Its finish**: the provider's name, or what to tell the person.
    /// Blocking.
    fn finish(home: &Path, person: &HumanId, f: Self::Finishing) -> Result<String>;
}

/// Whether `text` is `K`'s [`Kind::ASK`], in any case and spacing.
pub(crate) fn is_the_ask<K: Kind>(text: &str) -> bool {
    text.split_whitespace()
        .map(str::to_lowercase)
        .eq(K::ASK.split_whitespace().map(str::to_string))
}

/// **Where `person`'s login is kept, and what a sign-in is held under**:
/// `secrets/<person>-<kind>-<person>` under `home`. One sign-in per person,
/// and, as a renewal is held by its file, never a key another install's
/// person of the same name shares -- every test install has a "yuki".
pub(crate) fn login_id<K: Kind>(home: &Path, person: &HumanId) -> PathBuf {
    home.join(key_file(person, &K::name_for(person)))
}

/// **What a kind's sign-ins keep per install** (#1661 step 6, #1689), in the
/// install's registry, each by [`login_id`] as before.
struct Signins<K: Kind> {
    /// The sign-ins waiting for the person ([`waiting`]).
    waiting: Mutex<HashMap<PathBuf, K::Waiting>>,
    /// Sign-ins being started right now, before they have a link: two
    /// starts at once start one ([`claim`]).
    starting: vilago_core::held::Held<PathBuf>,
    /// The stand-ins tests registered, by home ([`use_tools`]).
    #[cfg(test)]
    tools: Mutex<HashMap<PathBuf, K::Tools>>,
}

impl<K: Kind> Default for Signins<K> {
    fn default() -> Self {
        Signins {
            waiting: Mutex::default(),
            starting: vilago_core::held::Held::default(),
            #[cfg(test)]
            tools: Mutex::default(),
        }
    }
}

fn signins<K: Kind>(home: &Path) -> &'static Signins<K> {
    vilago_core::install::Install::of(home).get::<Signins<K>>()
}

/// **`K`'s sign-ins waiting for the person**, by [`login_id`]. In memory:
/// what makes a code redeemable lives in the waiting process, so a sign-in
/// can't outlive the harness, and after a restart the person starts again.
pub(crate) fn waiting<K: Kind>(home: &Path) -> &'static Mutex<HashMap<PathBuf, K::Waiting>> {
    &signins::<K>(home).waiting
}

/// **Mark `id` as being started**, or `None` while another start has it.
pub(crate) fn claim<K: Kind>(home: &Path, id: &Path) -> Option<Hold<PathBuf>> {
    signins::<K>(home).starting.claim(id.to_path_buf())
}

/// **No sign-in is waiting or being started for `person`** (#987): what a
/// refused start leaves. Claimed first: a start puts its sign-in in
/// [`waiting`] before it lets go, so one finishing between the two looks is
/// seen.
#[cfg(test)]
pub(crate) fn nothing_started<K: Kind>(home: &Path, person: &HumanId) -> bool {
    let id = login_id::<K>(home, person);
    match claim::<K>(home, &id) {
        None => false,
        Some(_held) => !waiting::<K>(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&id),
    }
}

/// **The tools for `home`'s sign-ins**: this install's, or in a test the
/// stand-in [`use_tools`] registered for that home. The app's updates reach
/// a sign-in through `work::on_card_tap`, which a test can't hand a
/// stand-in.
pub(crate) fn tools_for<K: Kind>(home: &Path) -> K::Tools {
    #[cfg(test)]
    if let Some(t) = signins::<K>(home)
        .tools
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
    {
        return t.clone();
    }
    let _ = home;
    K::tools_here()
}

/// Run `home`'s `K` sign-ins with `tools`.
#[cfg(test)]
pub(crate) fn use_tools<K: Kind>(home: &Path, tools: K::Tools) {
    signins::<K>(home)
        .tools
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf(), tools);
}

/// **Where a sign-in's CLI comes from.**
#[derive(Clone, Debug)]
pub(crate) enum Source {
    /// The CLI a turn would run, or else one mise fetches.
    Here,
    /// This one: a test's stand-in, which `resolve_agent_bin` refuses as a
    /// script.
    #[cfg(test)]
    At(PathBuf),
    /// None, as on an install with neither the CLI nor mise.
    Nowhere,
}

/// **Where the CLI is**: ready to run, or to be fetched with this mise.
pub(crate) enum Located {
    Ready(PathBuf),
    Fetch(PathBuf),
}

/// `K`'s installed CLI, or the mise that can fetch it.
pub(crate) fn locate<K: Kind>(from: &Source) -> Result<Located> {
    match from {
        #[cfg(test)]
        Source::At(p) => Ok(Located::Ready(p.clone())),
        Source::Nowhere => bail!(K::NEITHER),
        Source::Here => {
            if let Ok(b) = crate::turn_spawned::resolve_agent_bin(K::CLI, None) {
                return Ok(Located::Ready(b));
            }
            Ok(Located::Fetch(
                vilago_core::mise::bin().context(K::NEITHER)?,
            ))
        }
    }
}

/// **Fetch `K`'s CLI with `mise`**, for `person`'s provider: hundreds of MB,
/// which can take minutes. **One fetch of it at a time** (#809): the
/// background fetch may already be at it, and this then waits for that one
/// and finds it installed. Installed under its own in-flight marker and
/// proved by `--version`, or removed (deploy, after #907).
pub(crate) async fn fetch<K: Kind>(
    home: &Path,
    mise: PathBuf,
    person: &HumanId,
) -> Result<PathBuf> {
    let name = K::name_for(person);
    let home = home.to_path_buf();
    tokio::task::spawn_blocking(move || {
        crate::prefetch::one_at_a_time(K::TOOL, || {
            crate::prefetch::ensure_proved(&home, &mise, K::TOOL, &name)
        })
    })
    .await
    .context("the fetch stopped")?
}

/// **Post the line that opens `K`'s Setup flow** (#807, #986) in `key`'s
/// one-to-one with its person: "Add Claude: tap to open".
pub(crate) async fn open_setup<K: Kind>(at: Here<'_>, key: &InstanceKey) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    crate::board::open_line(home, accounts, st, key, K::SETUP_LINE, K::SETUP_HREF).await
}

/// **[`Kind::ASK`], typed**: answered without a turn, as `add provider` is,
/// since a person whose agent's model has stopped working is who types it.
/// Their provider's name when they have one; otherwise the line that opens
/// it in Setup (#807, #986), and `agent` says what could not be posted.
///
/// **Its future is boxed here, inside the callee, with the send in it**:
/// `on_message`'s frame is near the test thread's stack (see
/// `agentcard::new_agent_asked`).
pub(crate) fn asked_by_name<'a, K: Kind>(
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
    key: &'a InstanceKey,
    agent: &'a crate::dc::Context,
    chat: crate::dc::ChatId,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        let name = K::name_for(&key.human);
        let said = if ChatProviders::open(home)
            .of(&key.human)?
            .contains_key(&name)
        {
            Some(format!(
                "You already have {} added, as \"{name}\", for all of your agents. Say \"{}\" \
                 to switch an agent onto it. To sign in again, tap Sign in again on {} in \
                 Setup, in the Vilago app.",
                K::TITLE,
                crate::agentcard::ASK,
                K::TITLE
            ))
        } else {
            open_setup::<K>(Here::new(home, accounts, st), key)
                .await
                .err()
                .map(|e| format!("I could not open Setup in the Vilago app: {e:#}"))
        };
        if let Some(said) = said {
            crate::dc::send_text(agent, chat, said).await?;
        }
        Ok(())
    })
}

/// **The Tasks app's starts for `K`, on a seat card** (#807, #986): its
/// [`Kind::START`]s, from the card in `seat`'s person's one-to-one while it
/// still is one, each started for its card ([`start_from_card`]).
pub(crate) async fn seat_updates<K: Kind>(
    at: Here<'_>,
    account: u32,
    msg: u32,
    seat: &InstanceKey,
    items: &[Value],
) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let starts: Vec<&Value> = items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| vilago_board::kinds::takes(K::HANDLER, p))
        .collect();
    if starts.is_empty() {
        return Ok(());
    }
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let id = crate::dc::MsgId::new(msg);
    if !crate::keycard::still_their_one_to_one(&ctx, st, id, &seat.human).await? {
        eprintln!(
            "vilago: {}'s {} is not in their one-to-one; its {} is not answered",
            seat.human.0,
            K::CARD,
            K::START
        );
        return Ok(());
    }
    for p in starts {
        let request = p["request"].as_str().unwrap_or("");
        if p["v"] != 1 || request.len() != 16 || !request.bytes().all(|b| b.is_ascii_hexdigit()) {
            eprintln!(
                "vilago: {}'s {} sent a {} it cannot have; not answered",
                seat.human.0,
                K::CARD,
                K::START
            );
            continue;
        }
        let asker = K::asker(home, &seat.human, &ctx, id, request, p);
        start_from_card::<K>(home, &seat.human, asker, tools_for::<K>(home)).await?;
    }
    Ok(())
}

/// Why a start did not start one.
enum Claimed {
    /// One is waiting: its link, for this card.
    Waiting(Value),
    /// One is being started.
    Starting,
}

/// **`a`'s link from the sign-in waiting under `id`** in `m`, which `a`
/// joins ([`Kind::join`]); none if none waits. One that's [`Kind::over`] is
/// dropped first, which ends it.
fn joined<K: Kind>(m: &mut HashMap<PathBuf, K::Waiting>, id: &Path, a: &K::Asker) -> Option<Value> {
    if m.get(id).is_some_and(K::over) {
        m.remove(id);
    }
    let w = m.get_mut(id)?;
    K::join(w, a);
    Some(K::link_json(K::request(a), w))
}

/// **Mark `id` as being started for `a`**, or say why not: a start while
/// one waits joins it and is given its link; one while another is being
/// started waits for that one ([`once_started`]).
fn claim_start<K: Kind>(
    home: &Path,
    id: &Path,
    a: &K::Asker,
) -> std::result::Result<Hold<PathBuf>, Claimed> {
    let mut m = waiting::<K>(home).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(link) = joined::<K>(&mut m, id, a) {
        return Err(Claimed::Waiting(link));
    }
    claim::<K>(home, id).ok_or(Claimed::Starting)
}

/// **Start `person`'s sign-in for `a`'s card**, or give it the link of the
/// one already waiting. Answered on the card: [`Kind::FETCHING`] first when
/// the CLI must be fetched, then its link ([`Kind::link_json`]), or why it
/// failed ([`Kind::failed_json`]). One sign-in per person ([`claim_start`]),
/// so a second start, from this card or another, gets the same link. Once it
/// waits, [`Kind::started`].
pub(crate) async fn start_from_card<K: Kind>(
    home: &Path,
    person: &HumanId,
    a: K::Asker,
    tools: K::Tools,
) -> Result<()> {
    let id = login_id::<K>(home, person);
    let held = match claim_start::<K>(home, &id, &a) {
        Ok(h) => h,
        Err(Claimed::Waiting(link)) => return K::tell(home, &a, link).await,
        // Being started for another start: its link, once it has one.
        Err(Claimed::Starting) => {
            let home = home.to_path_buf();
            tokio::spawn(async move {
                if let Err(e) = once_started::<K>(&home, &id, a).await {
                    eprintln!(
                        "vilago: could not give a {} its {} link: {e:#}",
                        K::CARD,
                        K::TITLE
                    );
                }
            });
            return Ok(());
        }
    };
    let (home, person) = (home.to_path_buf(), person.clone());
    tokio::spawn(async move {
        let started = started_for_card::<K>(&home, &person, &a, &tools).await;
        // Let go as soon as it waits, or failed: a start that came meanwhile
        // has its link, or looks once more and finds none.
        drop(held);
        match started {
            Ok(()) => K::started(home, person).await,
            Err(why) => {
                if let Err(e) = K::tell(&home, &a, K::failed_json(K::request(&a), &why)).await {
                    eprintln!(
                        "vilago: could not tell {}'s {} about its {}: {e:#}",
                        person.0,
                        K::CARD,
                        K::WHAT
                    );
                }
            }
        }
    });
    Ok(())
}

/// Find or fetch the CLI, start the login, post its link, and keep it
/// waiting for the person; or why not, as the card shows it.
async fn started_for_card<K: Kind>(
    home: &Path,
    person: &HumanId,
    a: &K::Asker,
    tools: &K::Tools,
) -> std::result::Result<(), String> {
    let said = |e: anyhow::Error| format!("{e:#}");
    let (from, isolation) = K::cli(tools);
    let bin = match locate::<K>(from).map_err(said)? {
        Located::Ready(b) => b,
        Located::Fetch(mise) => {
            K::tell(
                home,
                a,
                // `already`: the background fetch (#809) is at it, so the card
                // says it is still downloading rather than starting.
                serde_json::json!({"v": 1, "kind": K::FETCHING, "request": K::request(a),
                    "already": crate::prefetch::is_fetching(K::TOOL)}),
            )
            .await
            .map_err(said)?;
            fetch::<K>(home, mise, person).await.map_err(said)?
        }
    };
    let (at, scratch) = (bin.clone(), home.join("renewing"));
    let login = match tokio::task::spawn_blocking(move || K::start(&at, &scratch, isolation)).await
    {
        Ok(Ok(l)) => l,
        Ok(Err(e)) => return Err(said(e)),
        Err(e) => return Err(e.to_string()),
    };
    // Kept only once its link is out: nobody is waited for who was not
    // given it. One whose link could not be posted is dropped here, which
    // ends it -- off the runtime (#990 review), as that waits for its CLI.
    let w = K::waits(login, bin, a);
    if let Err(e) = K::tell(home, a, K::link_json(K::request(a), &w)).await {
        let _ = tokio::task::spawn_blocking(move || drop(w)).await;
        return Err(said(e));
    }
    waiting::<K>(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(login_id::<K>(home, person), w);
    Ok(())
}

/// **A start that came while another was being started**: once that one
/// waits, its link, and `a` joins it; or `a`'s card is told it ended without
/// one. A fetch can take minutes, so this waits as long as a login does.
async fn once_started<K: Kind>(home: &Path, id: &Path, a: K::Asker) -> Result<()> {
    let until = std::time::Instant::now() + reauth::WAITS;
    let look = |a: &K::Asker| {
        joined::<K>(
            &mut waiting::<K>(home).lock().unwrap_or_else(|e| e.into_inner()),
            id,
            a,
        )
    };
    let failed = |why: &str| K::failed_json(K::request(&a), &format!("the {} {why}", K::WHAT));
    while std::time::Instant::now() < until {
        if let Some(link) = look(&a) {
            return K::tell(home, &a, link).await;
        }
        // Nothing starting any more. The starter keeps its sign-in before it
        // lets go, so one look more tells whether it ended with one. The
        // claim is let go at once.
        if claim::<K>(home, id).is_some() {
            return match look(&a) {
                Some(link) => K::tell(home, &a, link).await,
                None => K::tell(home, &a, failed("did not start; start again")).await,
            };
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    K::tell(home, &a, failed("took too long to start; start again")).await
}

/// **Take `person`'s sign-in waiting under `id`** for its finish: none if
/// none waits, or it's [`Kind::over`], which ends it.
pub(crate) fn take<K: Kind>(home: &Path, id: &Path) -> Option<K::Waiting> {
    let mut m = waiting::<K>(home).lock().unwrap_or_else(|e| e.into_inner());
    let w = m.remove(id)?;
    (!K::over(&w)).then_some(w)
}

/// **`K`'s finish, off the runtime** ([`Kind::finish`]): the provider's name
/// or what to tell the person; or why not, unmasked, as each kind tells its
/// card through [`reauth::masked`].
pub(crate) async fn finish<K: Kind>(
    home: &Path,
    person: &HumanId,
    f: K::Finishing,
) -> std::result::Result<String, String> {
    let (h, who) = (home.to_path_buf(), person.clone());
    match tokio::task::spawn_blocking(move || K::finish(&h, &who, f)).await {
        Ok(Ok(said)) => Ok(said),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(e) => Err(format!("the sign-in stopped: {e}")),
    }
}

/// **How `person`'s sign-in ended, in the log**: why through
/// [`reauth::masked`], as no token the CLI printed reaches a log either.
pub(crate) fn logged<K: Kind>(person: &HumanId, ended: &std::result::Result<String, String>) {
    match ended {
        Ok(_) => println!(
            "vilago: {}'s {}: added {}",
            person.0,
            K::WHAT,
            K::name_for(person)
        ),
        Err(why) => eprintln!(
            "vilago: {}'s {} failed: {}",
            person.0,
            K::WHAT,
            reauth::masked(why)
        ),
    }
}
