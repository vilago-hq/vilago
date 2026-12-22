//! **Adding a provider from chat, end to end** (#340).
//!
//! 1. An agent calls `add_provider(kind)`, which records a request in
//!    [`vilago_core::keycards::KeyCards`] and returns. It never sees a key.
//! 2. [`send_key_cards`] answers it with a line in **that person's own**
//!    one-to-one with the agent that opens the flow in the Tasks app's Setup
//!    (#805). No key card is sent any more, and the old card's own handling
//!    is gone (#1578).
//! 3. The Tasks app asks for a handoff (#337) when its flow reaches the
//!    secret, and [`on_seat_updates`] completes the submission sealed to it.
//! 4. The key is checked first -- one generation through `provider_answers`,
//!    the check a turn relies on, with the key handed over inline -- and only
//!    once the provider has answered is it written to
//!    `secrets/<person>-<name>` (0600) and the provider recorded in
//!    `providers.jsonl` (#339). A refused key is written nowhere and records
//!    nothing, so a key that does not work never replaces one that does.
//! 5. The result goes to the card, and a line to the person.
//!
//! **Who submitted it is not something the handoff can say** (deploy,
//! reviewing #336): `handoff_pk` is in the card, so anything that can post an
//! update into that card can submit, and dc-core records no sender for an
//! update. An agent that could submit its own key would have the person's
//! agents running, and readable, on the attacker's account. So a submission
//! is the person's only because:
//!
//! - the card is sent into the person's own one-to-one, and a submission is
//!   acted on only from the exact message recorded for its handoff -- looked
//!   up by account and message id, never by what an app calls itself;
//! - only the card's form makes a submission: the harness posts no
//!   submission-shaped update, and no agent tool can post an update to a
//!   message it names (pinned by `no_tool_can_name_a_message`);
//! - the chat is still that one-to-one when the submission arrives
//!   ([`still_their_one_to_one`]).
//!
//! **A card's updates never reach an agent.** A seat card's Setup updates
//! are the board's to hand on here, and `record_app_updates` skips a key
//! card sent before #805 by its record (`cards::is_ours`), so nothing either
//! says becomes an `AppSaid` in a turn's prompt.

use crate::accounts::AccountMap;
use crate::config;
use crate::dc::ContactId;
use crate::dc::Context;
use crate::dc::Message;
use crate::handoff::{Completed, Handoffs, Opened, Submission};
use crate::provision::provider_answers;
use crate::state::State;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use serde::Deserialize;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::keycards::{Card, KeyCards, ProviderKind, Request, Takes};
use vilago_core::InstanceKey;
use vilago_home::here::Here;

/// How long the harness waits for a person's own Ollama to list its models.
const LIST_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

/// Where a kind of provider is reached. Its own table, except in a test,
/// which points it at a server of its own.
fn base_url_for(home: &Path, k: &ProviderKind) -> String {
    #[cfg(test)]
    if let Some(u) = test_base_url(home) {
        return u;
    }
    let _ = home;
    k.base_url.to_string()
}

/// **This module's state, the install's** (#1668, step 3 of #1661). The handoffs a
/// test makes panic stay the process's: a handoff id is random, and names
/// no home.
#[derive(Default)]
struct KeycardState {
    /// [`card_locks`].
    card_locks: vilago_core::held::KeyedLocks<String>,
    /// [`base_urls`].
    #[cfg(test)]
    base_urls: std::sync::Mutex<std::collections::HashMap<PathBuf, String>>,
}

/// `home`'s [`KeycardState`].
fn state(home: &Path) -> &'static KeycardState {
    vilago_core::install::Install::of(home).get::<KeycardState>()
}

#[cfg(test)]
fn base_urls(home: &Path) -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, String>> {
    &state(home).base_urls
}

#[cfg(test)]
fn test_base_url(home: &Path) -> Option<String> {
    base_urls(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .cloned()
}

/// Every provider this home adds from a key card is reached at `url`.
#[cfg(test)]
pub(crate) fn reach_providers_at(home: &Path, url: &str) {
    base_urls(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf(), url.to_string());
}

/// **What a person types to be sent a card for a provider of their own**
/// (#687): "add provider", or "add provider ollama" for another kind. The
/// harness answers it, not the agent: it is what a person whose agent cannot
/// reach its model is told to say, and that agent could not take the turn
/// `add_provider` needs.
pub(crate) const ADD_ASK: &str = "add provider";

/// **What a person sets up by typing it** (#806): `set up gmail`.
pub(crate) const SET_UP_ASK: &str = "set up";

/// **The connection a person asked for by typing [`SET_UP_ASK`] and its
/// kind**, `set up gmail`, trimmed and ignoring case. `None` for anything
/// else, `set up` alone included: "set up the meeting" is the agent's.
pub(crate) fn connection_asked(
    text: &str,
) -> Option<&'static vilago_core::keycards::CapabilityKind> {
    let t = text.trim().to_lowercase();
    let rest = t.strip_prefix(SET_UP_ASK)?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    vilago_core::keycards::capability_kind(rest.trim())
}

/// **Open the Setup flow [`SET_UP_ASK`] asked for** (#806), with a line in
/// `key`'s one-to-one with its person. A person who has it set up already
/// is told so, when their agents can set it up again; a kind agents are not
/// offered (Bluesky, #892) opens again instead, since setting it up again
/// replaces it and nobody else could. `Some` is what to say; `None` when
/// the line is the answer.
/// Boxed inside the callee, as [`asked_by_name`] is.
pub(crate) fn connection_asked_by_name<'a>(
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
    key: &'a InstanceKey,
    c: &'static vilago_core::keycards::CapabilityKind,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
    Box::pin(async move {
        // **Always opened** (#985): with one linked, the flow links another
        // beside it, or gives the same one its new password.
        match open_connection(Here::new(home, accounts, st), key, c).await {
            Ok(()) => None,
            Err(e) => Some(format!("I could not open Setup in the Vilago app: {e:#}")),
        }
    })
}

/// **The provider a person asked for by typing [`ADD_ASK`]**, OpenRouter
/// when they named none, or `Err` with the kinds there are when they named
/// one there is not. `None` for anything else, which reaches the agent.
pub(crate) fn provider_asked(
    text: &str,
) -> Option<std::result::Result<&'static ProviderKind, String>> {
    let t = text.trim().to_lowercase();
    let rest = t.strip_prefix(ADD_ASK)?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let kind = match rest.trim() {
        "" => "openrouter",
        k => k,
    };
    Some(vilago_core::keycards::provider_kind(kind).ok_or_else(|| {
        format!(
            "Setup in the Vilago app has nothing called {kind:?}. Say \"{ADD_ASK}\" with one \
             of: {}.",
            vilago_core::keycards::PROVIDER_KINDS
                .iter()
                .map(|k| k.kind)
                .chain([
                    vilago_core::claudelogins::KIND,
                    vilago_core::claudelogins::CODEX,
                ])
                .collect::<Vec<_>>()
                .join(", ")
        )
    }))
}

/// **Open the Setup flow [`ADD_ASK`] asked for** (#805), with a line in
/// `key`'s one-to-one with its person. A person who already has that
/// provider is told its name instead, as `add_provider` tells them. `Some`
/// is what to say; `None` when the line is the answer.
///
/// **Its future is boxed here, inside the callee**: `on_message`'s frame is
/// near the test thread's stack (see `agentcard::new_agent_asked`).
pub(crate) fn asked_by_name<'a>(
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
    key: &'a InstanceKey,
    k: &'static ProviderKind,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Option<String>>> + Send + 'a>> {
    Box::pin(async move {
        let name = k.name_for(&key.human);
        if crate::providers::ChatProviders::open(home)
            .of(&key.human)?
            .contains_key(&name)
        {
            return Ok(Some(format!(
                "You already have {} added, as \"{name}\", for all of your agents. Say \"{}\" \
                 to switch an agent onto it. To replace what you added, ask one of your agents.",
                k.display,
                crate::agentcard::ASK
            )));
        }
        Ok(
            match open_setup(Here::new(home, accounts, st), key, k).await {
                Ok(()) => None,
                Err(e) => Some(format!("I could not open Setup in the Vilago app: {e:#}")),
            },
        )
    })
}

/// **Post the line that opens `c`'s Setup flow** (#806) in `key`'s
/// one-to-one with its person: "Gmail & Calendar: tap to open".
async fn open_connection(
    at: Here<'_>,
    key: &InstanceKey,
    c: &vilago_core::keycards::CapabilityKind,
) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    crate::board::open_line(
        home,
        accounts,
        st,
        key,
        &format!("{}: tap to open", c.line),
        &format!("index.html#setup-{}", c.kind),
    )
    .await
}

/// **Post the line that opens `k`'s Setup flow** (#805) in `key`'s
/// one-to-one with its person: "Add OpenRouter: tap to open".
async fn open_setup(at: Here<'_>, key: &InstanceKey, k: &ProviderKind) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    crate::board::open_line(
        home,
        accounts,
        st,
        key,
        &format!("Add {}: tap to open", k.display),
        &format!("index.html#setup-{}", k.kind),
    )
    .await
}

/// **Answer every request that has no answer** (#805, #806): `add_provider`
/// and `set_up` are answered with a line in the asking agent's one-to-one
/// with its person that opens the flow in the Tasks app's Setup, and the
/// request is recorded as answered so. No key card is sent any more. A line
/// that could not be posted is said where it was asked (#681).
pub(crate) async fn send_key_cards(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let store = KeyCards::open(home)?;
    for r in store.unsent()? {
        // Claimed before the line is posted (#878), as the outbox does.
        if !store.claim(r.seq)? {
            continue;
        }
        let key = InstanceKey {
            human: r.human.clone(),
            agent: r.asked_by.clone(),
        };
        let (opened, what) = if let Some(k) = vilago_core::keycards::provider_kind(&r.kind) {
            (
                open_setup(Here::new(home, accounts, st), &key, k).await,
                format!("add {}", k.display),
            )
        } else if let Some(c) = vilago_core::keycards::capability_kind(&r.kind) {
            (
                open_connection(Here::new(home, accounts, st), &key, c).await,
                format!("set up {}", c.display),
            )
        } else if let Some(id) = vilago_core::keycards::ponto_draft(&r.kind) {
            // A connection its agent drafted (Ponto step 6b).
            (
                crate::ponto_setup::open_draft(Here::new(home, accounts, st), &key, id).await,
                "show you the connection I drafted".to_string(),
            )
        } else {
            (
                Err(anyhow::anyhow!("Setup has no {:?}", r.kind)),
                format!("add {}", r.kind),
            )
        };
        let answered = match opened {
            Ok(()) => "answered with a line opening Setup in the Vilago app (#805)".to_string(),
            Err(e) => {
                let why = format!("{e:#}");
                crate::cards::say_refused(
                    accounts,
                    st,
                    &key,
                    &r.conv,
                    format!("I could not open Setup in the Vilago app to {what}: {why}"),
                )
                .await;
                why
            }
        };
        store.refused(r.seq, &answered)?;
    }
    Ok(())
}

/// The handoffs whose handling a test makes panic.
#[cfg(test)]
fn panics_for() -> &'static std::sync::Mutex<std::collections::BTreeSet<String>> {
    static P: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeSet<String>>> =
        std::sync::OnceLock::new();
    P.get_or_init(Default::default)
}

/// **One lock per card, by its handoff.** Not by account and message: those
/// are numbered from 1 in every install, so in the tests -- many installs in
/// one process -- different cards shared a lock, each held through a
/// provider check of seconds, and one test's card queued behind the others'
/// until its wait ran out (`deploy`, gating #463). A handoff id is random,
/// so it is one card's alone wherever it lives.
fn card_locks(home: &Path) -> &'static vilago_core::held::KeyedLocks<String> {
    &state(home).card_locks
}

/// **List the models at the address the card sent**, and post them into the
/// card -- or why they could not be listed. Only for a card that asks for an
/// address, only for its own handoff, and only while the card is still in the
/// person's one-to-one: the harness makes a request to wherever the address
/// says, so nothing but that person's own card may name one.
async fn list_models(
    home: &Path,
    st: &State,
    ctx: &Context,
    card: &Card,
    msg: crate::dc::MsgId,
    payload: &serde_json::Value,
) -> Result<()> {
    let takes_an_address = vilago_core::keycards::provider_kind(&card.request.kind)
        .is_some_and(|k| k.takes == Takes::Address);
    if !takes_an_address || payload["handoff"].as_str() != Some(card.handoff.as_str()) {
        return Ok(());
    }
    if !still_their_one_to_one(ctx, st, msg, &card.request.human).await? {
        return Ok(());
    }
    let typed = payload["address"].as_str().unwrap_or("");
    let answer = match vilago_core::keycards::server_address(typed) {
        Err(e) => serde_json::json!({"v": 1, "kind": "keycard.models", "handoff": card.handoff,
            "error": format!("{e:#}")}),
        Ok(address) => {
            let a = address.clone();
            let listed = tokio::task::spawn_blocking(move || {
                vilago_core::keycards::models_at(&a, LIST_WITHIN)
            })
            .await
            .context("listing the models")?;
            match listed {
                Ok(models) => serde_json::json!({"v": 1, "kind": "keycard.models",
                    "handoff": card.handoff, "address": address, "models": models}),
                Err(e) => serde_json::json!({"v": 1, "kind": "keycard.models",
                    "handoff": card.handoff, "address": address,
                    "error": format!("{e:#}").chars().take(300).collect::<String>()}),
            }
        }
    };
    post(home, ctx, msg, answer).await
}

/// What the card sealed: a key, or -- for a card that asks for an address --
/// the address in `secret` and the model picked, or -- for Gmail & Gcal --
/// the app password in `secret` and the address it is for in `account`.
#[derive(Deserialize)]
struct Plain {
    secret_type: String,
    provider: String,
    secret: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    account: Option<String>,
    /// **A website login's page to log in on** (#1110 2c).
    #[serde(default)]
    login_url: Option<String>,
    /// **The website login a new password is for**, by its id (#1110 2c):
    /// inside what was sealed, so it can't be changed in transit.
    #[serde(default)]
    login: Option<String>,
    /// **The Ponto connection a key is for** (step 5): a catalog entry, the
    /// by-hand form or one to replace the key of, read by
    /// [`crate::ponto_setup::keep`]. Sealed with the key, for the same reason.
    #[serde(default)]
    ponto: Option<serde_json::Value>,
}

/// **A submission, answered.** `Ok(true)` when what it sealed was kept.
async fn submitted(
    home: &Path,
    st: &State,
    ctx: &Context,
    card: &Card,
    msg: crate::dc::MsgId,
    payload: &serde_json::Value,
) -> Result<bool> {
    let Ok(sub) = serde_json::from_value::<Submission>(payload.clone()) else {
        post(home, ctx, msg, refused(&card.handoff, "unopenable")).await?;
        return Ok(false);
    };
    // **This card's handoff and no other.** A submission naming another
    // handoff -- another person's card -- is not answered and does not touch
    // that handoff: its key stays for the card it belongs to.
    if sub.handoff != card.handoff {
        eprintln!(
            "vilago: {}'s key card carried a submission for another handoff; ignored",
            card.request.human.0
        );
        return Ok(false);
    }
    // Whose one-to-one the card was sent into.
    let asked_for = &card.request.human;
    if !still_their_one_to_one(ctx, st, msg, asked_for).await? {
        eprintln!(
            "vilago: {}'s key card is no longer in their one-to-one; its submission is refused",
            asked_for.0
        );
        Handoffs::open(home)?.abandon(&card.handoff, vilago_core::now())?;
        post(home, ctx, msg, refused(&card.handoff, "unopenable")).await?;
        return Ok(false);
    }
    // **Whom the key is for, and for what, from the key file** -- what the
    // harness wrote when it made the handoff, which nothing in the card or
    // the submission can change. The card only routed the submission here.
    let Opened {
        secret,
        person,
        purpose,
    } = match Handoffs::open(home)?.complete(&sub, vilago_core::now()) {
        Completed::Opened(o) => o,
        Completed::Refused(r) => {
            post(home, ctx, msg, refused(&card.handoff, r.word())).await?;
            return Ok(false);
        }
    };
    // **What was sealed is what the handoff was made for** (#805, deploy on
    // #801): the flow the card was sent or asked for, the purpose in the key
    // file, and the plaintext's kind and provider all agree. Otherwise
    // nothing is kept and the answer is `unopenable`: the bundle's signature
    // does not cover the flow, so a bundle for one flow carried to another
    // is caught here.
    let sealed = serde_json::from_str::<Plain>(secret.expose())
        .ok()
        .filter(|p| purpose == card.request.kind && sealed_for(p, &purpose));
    let Some(plain) = sealed else {
        eprintln!(
            "vilago: {}'s card sealed something other than what its handoff for {purpose} \
             takes; nothing kept",
            person.0
        );
        post(home, ctx, msg, refused(&card.handoff, "unopenable")).await?;
        return Ok(false);
    };
    post(
        home,
        ctx,
        msg,
        serde_json::json!({"v": 1, "kind": "handoff.progress", "handoff": card.handoff, "stage": "decrypted"}))
    .await?;
    if purpose == vilago_core::claudelogins::KIND {
        return claude_code(home, ctx, card, msg, &person, plain).await;
    }
    if purpose == crate::ponto_setup::FLOW {
        return ponto_key(home, ctx, card, msg, &person, plain).await;
    }
    if let Some(c) = vilago_core::keycards::capability_kind(&purpose) {
        return set_up(home, ctx, card, msg, &person, c, plain).await;
    }
    let checked = add(home, &person, &purpose, plain).await;
    let kind = vilago_core::keycards::provider_kind(&purpose);
    let result = match &checked {
        Ok((_, added)) => {
            let mut provider = serde_json::json!({"ok": true});
            if kind.is_some_and(|k| k.answers_calls)
                && matches!(
                    added.call_backend(),
                    Ok(vilago_core::calls::CallBackend::OpenaiRealtime)
                )
            {
                provider["calls"] = "voice".into();
            }
            serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
                "opened": true, "provider": provider})
        }
        Err(e) => {
            eprintln!("vilago: {}'s key was not added: {e:#}", person.0);
            let reason = match kind.map(|k| k.takes) {
                Some(Takes::Address) => "the server did not list that model, or could not run it",
                _ => "the provider did not accept the key",
            };
            serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
                "opened": true, "provider": {"ok": false, "reason": reason}})
        }
    };
    post(home, ctx, msg, result).await?;
    let kept = checked.is_ok();
    if let Ok((name, added)) = checked {
        let model = added.model;
        let display = kind.map(|k| k.display).unwrap_or("The provider");
        // What it is for decides what to do next: switch an agent onto it,
        // or call one (#416). Their own server says which of its models.
        let next = match kind {
            Some(k) if !k.runs_agents && k.answers_calls => {
                // **And its pictures** (#2219), following the person's choice.
                let pictures = match crate::providers::picture_kind_of(home, &person) {
                    Some(p) if k.makes_images && p.kind == k.kind => {
                        " They make pictures with it too.".to_string()
                    }
                    Some(p) if k.makes_images => format!(
                        " Their pictures use your {} key. You can change that in Setup.",
                        p.display
                    ),
                    _ => String::new(),
                };
                format!(
                    "{display} is added, as \"{name}\": you can call your agents now, and \
                     they answer with it.{pictures}"
                )
            }
            Some(k) if k.takes == Takes::Address => format!(
                "Your {display} is added for your agents, as \"{name}\", with {model}. Ask one \
                 of them to switch to it."
            ),
            _ => format!(
                "{display} is added for your agents, as \"{name}\". Ask one of them to switch \
                 to it."
            ),
        };
        let next = match kind {
            Some(k) => format!("{next}{}", beside_the_installs(home, k)),
            None => next,
        };
        let chat = Message::load_from_db(ctx, msg).await?.get_chat_id();
        crate::dc::send_text(ctx, chat, next).await?;
    }
    Ok(kept)
}

/// **A Ponto connection's key** (step 5): kept by
/// [`crate::ponto_setup::keep`] for the connection sealed beside it once its
/// test passes, and said in the chat in the harness's own words. A key that
/// fails keeps nothing, and the card says why.
async fn ponto_key(
    home: &Path,
    ctx: &Context,
    card: &Card,
    msg: crate::dc::MsgId,
    person: &vilago_core::HumanId,
    plain: Plain,
) -> Result<bool> {
    let sealed = plain.ponto.clone().unwrap_or_default();
    let secret = vilago_core::Secret::from(plain.secret.as_str());
    let kept = crate::ponto_setup::keep(home, person, secret, &sealed).await;
    let provider = match &kept {
        Ok(k) => serde_json::json!({"ok": true, "note": k.note, "id": k.id}),
        Err(why) => {
            eprintln!("vilago: {}'s connection key was not kept: {why}", person.0);
            serde_json::json!({"ok": false, "reason": why})
        }
    };
    post(
        home,
        ctx,
        msg,
        serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
            "opened": true, "provider": provider}),
    )
    .await?;
    let Ok(k) = kept else {
        return Ok(false);
    };
    let chat = Message::load_from_db(ctx, msg).await?.get_chat_id();
    crate::dc::send_text(ctx, chat, k.line).await?;
    Ok(true)
}

/// **A Claude sign-in code, opened from the Tasks app** (#807): typed into
/// the waiting login of `person` -- the handoff key file's, never the
/// card's -- and checked with one call, by
/// [`crate::claudelogin::finish_from_card`]. The code stays in memory:
/// nothing here writes it, and the spent record holds only the outcome.
/// With no login of theirs waiting, `opened: false` and `no_login`, which
/// the app answers with Start again rather than the hostile screen.
async fn claude_code(
    home: &Path,
    ctx: &Context,
    card: &Card,
    msg: crate::dc::MsgId,
    person: &vilago_core::HumanId,
    plain: Plain,
) -> Result<bool> {
    use crate::claudelogin::NotAdded;
    let added = crate::claudelogin::finish_from_card(home, person, plain.secret).await;
    let result = match &added {
        Ok(_) => serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
            "opened": true, "provider": {"ok": true}}),
        Err(NotAdded::NoLogin) => serde_json::json!({"v": 1, "kind": "handoff.result",
            "handoff": card.handoff, "opened": false, "reason": "no_login"}),
        Err(NotAdded::Failed(why)) => serde_json::json!({"v": 1, "kind": "handoff.result",
            "handoff": card.handoff, "opened": true, "provider": {"ok": false, "reason": why}}),
    };
    post(home, ctx, msg, result).await?;
    let Ok(name) = added else {
        return Ok(false);
    };
    let chat = Message::load_from_db(ctx, msg).await?.get_chat_id();
    crate::dc::send_text(
        ctx,
        chat,
        format!("Claude is added for your agents, as \"{name}\". Ask one of them to switch to it."),
    )
    .await?;
    Ok(true)
}

/// **Whether `plain` is what a handoff for `purpose` takes**: its provider
/// is `purpose`, and its kind of secret the one that purpose's card seals.
fn sealed_for(p: &Plain, purpose: &str) -> bool {
    let takes = if let Some(k) = vilago_core::keycards::provider_kind(purpose) {
        match k.takes {
            Takes::Key => "provider-key",
            Takes::Address => "provider-address",
        }
    } else if let Some(c) = vilago_core::keycards::capability_kind(purpose) {
        c.secret_type
    } else if purpose == vilago_core::claudelogins::KIND {
        "claude-code"
    } else if purpose == crate::ponto_setup::FLOW {
        crate::ponto_setup::SECRET_TYPE
    } else {
        return false;
    };
    p.provider == purpose && p.secret_type == takes
}

/// **Check what the card sealed, then keep it**: a key, or the address of
/// the person's own server and one of its models. Return the saved entry
/// so the card can say what it will use, including an explicit backend.
async fn add(
    home: &Path,
    person: &vilago_core::HumanId,
    kind: &str,
    sealed: Plain,
) -> Result<(String, crate::providers::Added)> {
    let k = vilago_core::keycards::provider_kind(kind)
        .with_context(|| format!("no card adds {kind:?}"))?;
    let name = k.name_for(person);
    // Before the provider is asked, so a name the store would refuse is not
    // reported as the provider refusing the key (deploy, on #398).
    crate::providers::is_a_name(&name)?;
    let added = match (k.takes, sealed.secret_type.as_str()) {
        (Takes::Key, "provider-key") => add_key(home, person, k, &name, sealed.secret).await?,
        (Takes::Address, "provider-address") => {
            add_address(home, person, &name, &sealed.secret, sealed.model).await?
        }
        (_, other) => bail!("the card sealed {other:?}, which is not what a card for {kind} takes"),
    };
    Ok((name, added))
}

/// **An Ollama the person runs** (#437): the address is made one again --
/// the card sends back what the listing answered, but nothing trusts the
/// card for that -- and it must list the model picked, asked with no key.
/// Kept with no key file. Nothing is generated (see `KeyCheck::Listed`)
/// except for a `:cloud` model, which is listed before it can answer (#591).
async fn add_address(
    home: &Path,
    person: &vilago_core::HumanId,
    name: &str,
    typed: &str,
    model: Option<String>,
) -> Result<crate::providers::Added> {
    let address = vilago_core::keycards::server_address(typed)?;
    let model = model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .context("no model was picked")?;
    let a = address.clone();
    let listed =
        tokio::task::spawn_blocking(move || vilago_core::keycards::models_at(&a, LIST_WITHIN))
            .await
            .context("the model check")??;
    if !listed.contains(&model) {
        bail!("{address} does not list {model:?}");
    }
    // **A `:cloud` model is listed before it can answer** (#591): the local
    // server can list one while it is not signed in to ollama.com -- the
    // reason `vilago setup` proves Ollama with a chat (`setup::probe`). For
    // one of those the listing proves only that the server is up, so one
    // generation is asked for, keyless, as a turn would be.
    if model.ends_with(":cloud") {
        let probe = config::Provider::OpenaiCompatible {
            base_url: format!("{address}/v1"),
            api_key: None,
            api_key_file: None,
            model: model.clone(),
            context: None,
        };
        let (h, n) = (home.to_path_buf(), name.to_string());
        tokio::task::spawn_blocking(move || provider_answers(&h, &n, &probe))
            .await
            .context("the model check")?
            .with_context(|| {
                format!(
                    "{address} lists {model:?} but did not answer with it; a :cloud model \
                     needs that Ollama signed in to ollama.com"
                )
            })?;
    }
    keep(
        home,
        person,
        name,
        crate::providers::Added {
            kind: "openai-compatible".into(),
            base_url: format!("{address}/v1"),
            model,
            backend: None,
            keyless: true,
            context: None,
        },
    )
}

/// **Check the key, then keep it.** Asked of the provider first, handed
/// over inline, so a key that does not work is written nowhere.
async fn add_key(
    home: &Path,
    person: &vilago_core::HumanId,
    k: &ProviderKind,
    name: &str,
    key: String,
) -> Result<crate::providers::Added> {
    let name = name.to_string();
    let base_url = base_url_for(home, k);
    // Replacing a call key checks the model it will actually use. Keep
    // the card's trusted address, irrespective of the saved model.
    let mut model = k.model.to_string();
    let mut backend = None;
    let mut new_openai = false;
    if k.answers_calls {
        if let Some(saved) = crate::providers::ChatProviders::open(home)
            .of(person)?
            .remove(&name)
        {
            saved.call_backend()?;
            model = saved.model;
            backend = saved.backend;
        } else if k.kind == "openai" {
            new_openai = true;
            backend = Some("openai-live".into());
        }
    }
    match k.check {
        vilago_core::keycards::KeyCheck::Generation => {
            let probe = config::Provider::OpenaiCompatible {
                base_url: base_url.clone(),
                api_key: Some(vilago_core::Secret::from(key.trim())),
                api_key_file: None,
                model: k.model.to_string(),
                context: None,
            };
            let (home, name) = (home.to_path_buf(), name.clone());
            tokio::task::spawn_blocking(move || provider_answers(&home, &name, &probe))
                .await
                .context("the provider check")??;
        }
        // The call models answer no chat request. Only a new key can
        // step down, and only on a missing model. Never log the body.
        vilago_core::keycards::KeyCheck::SeesTheModel => {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
                .build()?;
            let check = |model: &str| {
                client
                    .get(format!("{base_url}/models/{model}"))
                    .bearer_auth(key.trim())
                    .send()
            };
            let mut status = check(&model).await.map_err(|e| e.without_url())?.status();
            if new_openai && status == reqwest::StatusCode::NOT_FOUND {
                model = "gpt-realtime-2.1".into();
                backend = None;
                status = check(&model).await.map_err(|e| e.without_url())?.status();
            }
            if !status.is_success() {
                bail!("the provider did not accept the key (HTTP {status})");
            }
        }
        // A kind that takes a key is never checked by listing: an Ollama
        // the person runs takes no key, and comes through `add_address`.
        vilago_core::keycards::KeyCheck::Listed => {
            bail!("{} is not checked with a key", k.kind)
        }
    }
    let path = home.join(crate::providers::key_file(person, &name));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    config::write_private(&path, key.trim())?;
    keep(
        home,
        person,
        &name,
        crate::providers::Added {
            kind: "openai-compatible".into(),
            base_url,
            model,
            backend,
            keyless: false,
            context: None,
        },
    )
}

/// **What the person is told when the install has the same kind** (#837):
/// two OpenRouter providers sat side by side with nothing said, and the
/// install's revoked key kept making the pictures. Empty when it has none.
///
/// Nothing here removes the install's: config.toml is the operator's file,
/// which the harness never writes, so it says what changes and who can.
fn beside_the_installs(home: &Path, k: &vilago_core::keycards::ProviderKind) -> String {
    let Ok(cfg) = crate::providers::load_config(home) else {
        return String::new();
    };
    let installs = crate::providers::install_of_kind(&cfg, k);
    let Some(first) = installs.first() else {
        return String::new();
    };
    // **A kind that does both says both** (#2219): OpenAI's makes pictures
    // and answers calls, and saying only "pictures" left its calls out.
    let uses = match (k.makes_images, k.answers_calls) {
        (true, true) => " Your pictures and calls use yours from now on, not the install's.",
        (true, false) => " Your pictures use yours from now on, not the install's.",
        (false, true) => " Your calls use yours from now on, not the install's.",
        (false, false) => "",
    };
    format!(
        "\n\nThis install also has {} in config.toml, as \"{first}\". Your agents use \
         yours once one is switched to it, and the install's stays for anyone without their \
         own.{uses} Only someone with access to the box can remove the install's, by \
         deleting [providers.{first}] from config.toml.",
        k.display
    )
}

/// Record `added` as `person`'s provider `name`, replacing one of that name.
fn keep(
    home: &Path,
    person: &vilago_core::HumanId,
    name: &str,
    added: crate::providers::Added,
) -> Result<crate::providers::Added> {
    let store = crate::providers::ChatProviders::open(home);
    let now = vilago_core::now();
    if store.of(person)?.contains_key(name) {
        store.replace(person, name, added.clone(), now)?;
    } else {
        store.add(person, name, added.clone(), now)?;
    }
    // **Only a checked provider reaches here** (#819): a key was used against
    // its provider, and an address's server answered with its models -- for
    // a keyless provider, the most that can be checked.
    crate::health::checked(home, crate::health::Whose::Person(person), name, now);
    println!("vilago: {} added {name} from a key card", person.0);
    Ok(added)
}

/// **Where what a card sets up is kept** (#445): the person's capabilities
/// config directory. Only the harness reads the password there -- Yuki,
/// 2026-09-27, "harness-only" -- which takes away the agents' read-only
/// grant of it that #444 made (`issues`' follow-up).
pub(crate) fn capabilities_config_dir(home: &Path, person: &vilago_core::HumanId) -> PathBuf {
    config::Config::capabilities_config_dir(home, &person.0)
}

/// **The Bluesky a home logs in to**, and in a test its stand-in: Bluesky's
/// own, with the integration (#1633), kept at its old path here.
pub(crate) use crate::bluesky::bluesky_for;

/// **Keep the Bluesky account a Setup flow sealed** (#892), checked by
/// logging in: the handle and the app password in Bluesky's own shapes, the
/// login at the account's own server, and whether the app password reaches
/// the person's DMs. The account, the password and the session's refresh
/// token are kept 0600 -- never in a log, the card's answer or a turn. A
/// login that fails keeps nothing, and the card says why in Bluesky's terms.
async fn set_up_bluesky(
    home: &Path,
    ctx: &Context,
    card: &Card,
    msg: crate::dc::MsgId,
    person: &vilago_core::HumanId,
    p: Plain,
) -> Result<bool> {
    let shapes = (
        p.account.as_deref().and_then(vilago_core::bluesky::handle),
        vilago_core::bluesky::app_password(&p.secret),
    );
    let logged_in = match shapes {
        (Some(handle), Some(password)) => {
            let client = bluesky_for(home);
            tokio::task::spawn_blocking(move || {
                let password = vilago_core::Secret::from(password);
                let l = client.log_in(&handle, &password).map_err(|e| {
                    if let vilago_core::bluesky::LoginError::Unreachable(why) = &e {
                        eprintln!("vilago: Bluesky could not be reached: {why}");
                    }
                    e.said()
                })?;
                let dms = client.dms_allowed(&l.pds, &l.access).unwrap_or_else(|e| {
                    eprintln!("vilago: could not ask Bluesky about direct messages: {e:#}");
                    false
                });
                Ok::<_, String>((l, dms, password))
            })
            .await
            .unwrap_or_else(|e| Err(format!("the login stopped: {e}")))
        }
        _ => Err(
            "That didn't look like a Bluesky handle and an app password \
                  (xxxx-xxxx-xxxx-xxxx)."
                .to_string(),
        ),
    };
    // **Kept under the account's Bluesky lock** (#892 PR 2, #985), off the
    // event loop: a read renewing its session finishes first, and the token
    // it held is forgotten.
    let kept = match logged_in {
        Ok((l, dms, password)) => {
            let (h, who) = (home.to_path_buf(), person.clone());
            tokio::task::spawn_blocking(move || {
                let did = l.did.clone();
                crate::bluesky::replacing(&h, &who, &did, || {
                    keep_bluesky(&h, &who, l, dms, &password)
                })
            })
            .await
            .unwrap_or_else(|e| Err(format!("keeping it stopped: {e}")))
        }
        Err(why) => Err(why),
    };
    let result = match &kept {
        Ok(a) => serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
        "opened": true, "provider": {"ok": true, "note": format!(
            "Connected as @{} — direct messages: {}",
            a.handle,
            if a.dms {
                "allowed"
            } else {
                "not allowed. To allow them, make a new app password with direct messages \
                 ticked, and ask one of your agents to set Bluesky up again."
            }
        )}}),
        Err(why) => {
            eprintln!("vilago: {}'s Bluesky was not set up: {why}", person.0);
            serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
                "opened": true, "provider": {"ok": false, "reason": why}})
        }
    };
    post(home, ctx, msg, result).await?;
    let Ok(a) = kept else {
        return Ok(false);
    };
    println!(
        "vilago: {} set up Bluesky as @{} (DMs: {})",
        person.0, a.handle, a.dms
    );
    let chat = Message::load_from_db(ctx, msg).await?.get_chat_id();
    crate::dc::send_text(
        ctx,
        chat,
        format!(
            "Bluesky is connected as @{}. The harness keeps your app password; your agents \
             never see it.{}",
            a.handle,
            if a.dms {
                ""
            } else {
                " Direct messages aren't allowed by this app password: to let your agents read \
                 them, make a new app password with direct messages ticked, and ask me \
                 to set Bluesky up again."
            }
        ),
    )
    .await?;
    Ok(true)
}

/// **What Setup keeps of a Bluesky login** (#892): the account, the app
/// password and the session's refresh token, 0600 -- linked beside any other
/// account, or as the one it already is, by its DID (#985).
fn keep_bluesky(
    home: &Path,
    person: &vilago_core::HumanId,
    l: vilago_core::bluesky::LoggedIn,
    dms: bool,
    password: &vilago_core::Secret,
) -> std::result::Result<vilago_core::bluesky::Account, String> {
    let account = vilago_core::bluesky::Account {
        handle: l.handle.clone(),
        did: l.did.clone(),
        pds: l.pds.clone(),
        dms,
    };
    crate::connections::link_bluesky(home, person, &account, password, &l.refresh).map_err(
        |e| {
            eprintln!("vilago: {}'s Bluesky could not be kept: {e:#}", person.0);
            "Bluesky took it, but the harness couldn't keep it. Try again.".to_string()
        },
    )?;
    Ok(account)
}

/// **Delete what Setup kept of a Bluesky account** (#892, #985): whether it
/// was linked. Call under its lock (`bluesky::replacing`).
fn forget_bluesky(
    home: &Path,
    person: &vilago_core::HumanId,
    l: &crate::connections::Linked,
) -> Result<bool> {
    let had =
        crate::connections::unlink(home, person, crate::connections::Service::Bluesky, &l.id)?;
    // And the images kept for its posts (#892 PR 3b): the person's photos go
    // with the last connection -- a post waiting from another account still
    // needs its own (#985).
    //
    // **Said, not failed** (#985 review A-M3): the account is unlinked by now,
    // so the card hears that it is and the revoke task is left; images that
    // stay are the log's to say.
    if crate::connections::linked(home, person, crate::connections::Service::Bluesky).is_empty() {
        if let Err(e) = crate::bluesky::forget_images(home, person) {
            eprintln!(
                "vilago: {}'s kept Bluesky images were not all deleted: {e:#}",
                person.0
            );
        }
    }
    Ok(had)
}

/// **Delete what Setup and the mail and calendar tools kept of one mail
/// account** (#984, #985; Google's or iCloud's, #1017). Whether it was
/// linked.
/// - **The credentials first**: under the account's calendar lock, and the
///   mail reader's with it stopped, so nothing syncs or starts with them
///   while they go. Then the reader is rewritten without it.
/// - **A failure so far is the forget's**: nothing else is done, and the
///   account is still linked, so Disconnect can be pressed again.
/// - **After it, what is left holds no secret**: its synced calendars, and
///   the sender's instance once no mail account of either kind is left.
///   What cannot be deleted of it is logged.
fn forget_mail(
    home: &Path,
    person: &vilago_core::HumanId,
    l: &crate::connections::Linked,
) -> Result<bool> {
    let mut had = false;
    crate::calendar::forgetting_account(home, person, l, || {
        crate::mail_read::forgetting_account(home, person, l, || {
            had = crate::connections::unlink(home, person, l.service, &l.id)?;
            Ok(())
        })
    })?;
    // The sender's instance is the person's, for every mail account: it goes
    // with the last one, of either kind. It holds no secret between sends.
    if crate::connections::mail_linked(home, person).is_empty() {
        match std::fs::remove_dir_all(capabilities_config_dir(home, person).join("mxr-send")) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!(
                "vilago: forgetting {}'s mail: could not delete mxr-send: {e}",
                person.0
            ),
        }
    }
    Ok(had)
}

/// **The task a disconnect leaves** (#985): its title, its note and where
/// it points -- the provider's page for app passwords. "Revoke the app
/// password for <account>", or, for an account too long for a row's title,
/// the provider's short one; the account leads the note either way.
fn revoke_row(l: &crate::connections::Linked) -> (String, String, &'static str) {
    let provider = l.service.provider();
    let title = vilago_core::title(&format!("Revoke the app password for {}", l.shown))
        .unwrap_or_else(|_| format!("Revoke a {provider} app password"));
    let note = format!(
        "{}. Your agents no longer use it, but {provider} keeps it working until you revoke it.",
        l.shown
    );
    (title, note, l.service.app_passwords())
}

/// **Leave the person a task to revoke a disconnected account's app
/// password** (#985, Yuki on the canvas: "just one task for each
/// disconnected connection with an app password"): for them, in their
/// one-to-one `conv`, so it is in Work's "Needs you" until they mark it done
/// (or can't). Posted by nobody -- the harness, as Setup's -- so its line
/// reads "For Yuki: …", not that they took it on, and it wakes no turn: a
/// person's wake is a glance (`work::deliver_wakes`).
fn revoke_task(
    home: &Path,
    conv: &vilago_core::ConvId,
    person: &vilago_core::HumanId,
    l: &crate::connections::Linked,
) -> Result<vilago_core::TaskId> {
    let (title, note, pointer) = revoke_row(l);
    let them = vilago_core::Party::Human {
        human: person.clone(),
    };
    let made = vilago_core::Tasks::open(home)?.create_checked(
        vilago_core::NewRow {
            conv: conv.clone(),
            verb: vilago_core::Verb::Do,
            pointer: vilago_core::Pointer::new(pointer).context("the provider's page")?,
            to: them,
            note: Some(note),
            title: Some(title),
            for_whom: Some(vilago_core::ForWhom::Person {
                human: person.clone(),
                unattended: false,
                call_when_done: false,
            }),
            ..Default::default()
        },
        |_| Ok(()),
    )?;
    Ok(made.id)
}

/// **Carry each person's accounts over at boot** (#985, spec §4): what an
/// older build left in the old pair -- today's single account, on this
/// build's first boot -- taken into the store as main, and what an older
/// build disconnected forgotten whole, as Disconnect forgets it but with no
/// task: that build told the person to revoke it itself. What was done, a
/// line each, for the boot log. A person whose accounts cannot be carried
/// over is said on stderr, and the others still are.
pub(crate) fn carry_accounts_over(home: &Path) -> Vec<String> {
    use crate::connections::{find, reconcile, Service};
    let mut said = Vec::new();
    let people: Vec<vilago_core::HumanId> = std::fs::read_dir(home.join("h"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            e.file_name()
                .to_str()
                .map(|n| vilago_core::HumanId(n.to_string()))
        })
        .collect();
    for person in people {
        let r = match reconcile(home, &person) {
            Ok(r) => r,
            Err(e) => {
                eprintln!(
                    "vilago: {}'s accounts were not carried over: {e:#}",
                    person.0
                );
                continue;
            }
        };
        said.extend(r.said);
        for (service, gone) in [
            (Service::Google, r.google_gone),
            (Service::Bluesky, r.bluesky_gone),
        ] {
            for id in gone {
                let Some(l) = find(home, &person, service, &id) else {
                    continue;
                };
                let forgot = match service {
                    Service::Google | Service::Icloud => forget_mail(home, &person, &l),
                    Service::Bluesky => crate::bluesky::replacing(home, &person, &l.id, || {
                        forget_bluesky(home, &person, &l)
                    }),
                };
                match forgot {
                    Ok(_) => said.push(format!(
                        "{}'s {} {id} was disconnected by an older build, and is forgotten",
                        person.0,
                        service.provider()
                    )),
                    Err(e) => eprintln!(
                        "vilago: {}'s {} {id}, disconnected by an older build, was not \
                         forgotten: {e:#}",
                        person.0,
                        service.provider()
                    ),
                }
            }
        }
    }
    said
}

/// **Today's accounts, carried over at boot** (#985).
#[cfg(test)]
mod carried_over {
    use super::*;
    use crate::connections::{find, link_google, main_of, Service};

    fn old_gmail(home: &Path, person: &str, address: &str) {
        let dir = capabilities_config_dir(home, &vilago_core::HumanId(person.into()));
        std::fs::create_dir_all(&dir).unwrap();
        config::write_private(&dir.join(crate::connections::GOOGLE_ACCOUNT_FILE), address).unwrap();
        config::write_private(
            &dir.join(crate::connections::GOOGLE_APP_PASSWORD_FILE),
            "abcdefghijklmnop",
        )
        .unwrap();
    }

    /// **Every person's single account becomes their one main account**
    /// (Review Focus 1), and a person with none is left alone.
    #[test]
    fn every_persons_account_is_carried_over() {
        let home = vilago_core::test_support::scratch("carry-everyone");
        old_gmail(&home, "yuki", "yuki@gmail.com");
        old_gmail(&home, "amy", "Amy@Gmail.com");
        std::fs::create_dir_all(home.join("h/sam")).unwrap();
        let said = carry_accounts_over(&home);
        assert_eq!(said.len(), 2, "{said:?}");
        for (person, address) in [("yuki", "yuki@gmail.com"), ("amy", "amy@gmail.com")] {
            let m = main_of(&home, &vilago_core::HumanId(person.into()), Service::Google);
            assert_eq!(m.map(|l| l.id).as_deref(), Some(address), "{person}");
        }
        assert!(main_of(&home, &vilago_core::HumanId("sam".into()), Service::Google).is_none());
        assert!(carry_accounts_over(&home).is_empty(), "carried over twice");
    }

    /// **What an older build disconnected is forgotten whole** (spec §4
    /// case 3): its credentials and its calendar copy, and the old pair is
    /// the account left.
    #[test]
    fn what_an_older_build_disconnected_is_forgotten() {
        let home = vilago_core::test_support::scratch("carry-old-disconnect");
        let yuki = vilago_core::HumanId("yuki".into());
        link_google(&home, &yuki, "a@x.com", "abcdefghijklmnop").unwrap();
        link_google(&home, &yuki, "b@x.com", "qrstuvwxyzabcdef").unwrap();
        let a = find(&home, &yuki, Service::Google, "a@x.com").unwrap();
        let copy = config::Config::capabilities_calendar_dir(&home, &yuki.0).join("a@x.com");
        std::fs::create_dir_all(copy.join("family")).unwrap();
        let dir = capabilities_config_dir(&home, &yuki);
        std::fs::remove_file(dir.join(crate::connections::GOOGLE_ACCOUNT_FILE)).unwrap();
        std::fs::remove_file(dir.join(crate::connections::GOOGLE_APP_PASSWORD_FILE)).unwrap();
        let said = carry_accounts_over(&home);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(!a.dir.exists(), "its credentials were kept");
        assert!(!copy.exists(), "its calendar copy was kept");
        assert_eq!(
            main_of(&home, &yuki, Service::Google).unwrap().id,
            "b@x.com"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(crate::connections::GOOGLE_ACCOUNT_FILE))
                .unwrap()
                .trim(),
            "b@x.com"
        );
    }
}

/// **Forget the account the person disconnects in Setup** (#892, #984,
/// #985): `account` names it -- an address, or a DID, as the facts give it
/// -- or, from a Board older than #985 that names none, the only one linked;
/// with two or more it is refused, never guessed. Done, the card is answered
/// with nothing to say, and the person is left a task to revoke the app
/// password where they made it ([`revoke_task`]): the harness's copy is
/// gone, the provider's is not. A failure is said, `ok: false`, so
/// Disconnect can be pressed again. Off the event loop: the mail reader's
/// stop and the calendar's and Bluesky's locks may wait. Taken only from the
/// person's own one-to-one, as every Setup update is (`seat_updates`).
/// Whether a task was left.
async fn disconnect(
    home: &Path,
    ctx: &Context,
    id: crate::dc::MsgId,
    conv: &vilago_core::ConvId,
    person: &vilago_core::HumanId,
    p: &serde_json::Value,
) -> Result<bool> {
    use crate::connections::Service;
    let answer = |ok: bool, said: &str| {
        serde_json::json!({"v": 1, "kind": "connection.result", "request": p["request"].clone(),
            "ok": ok, "said": said})
    };
    // **A website login** (#1110 2c): removed by its id, and only one of the
    // person's own. It leaves no task: the site has no app password to revoke.
    if p["connection"].as_str() == Some("site") {
        let login = p["account"].as_str().unwrap_or("").trim().to_string();
        let (h, who) = (home.to_path_buf(), person.clone());
        let gone = tokio::task::spawn_blocking(move || crate::site_login::remove(&h, &who, &login))
            .await
            .context("removing a website login")?;
        let said = match gone {
            Ok(()) => {
                println!("vilago: {} removed a website login", person.0);
                answer(true, "")
            }
            Err(why) => {
                eprintln!(
                    "vilago: {}'s website login was not removed: {why}",
                    person.0
                );
                answer(false, &format!("Couldn't remove it: {why}."))
            }
        };
        post(home, ctx, id, said).await?;
        return Ok(false);
    }
    let Some(service) = p["connection"].as_str().and_then(Service::of_kind) else {
        post(
            home,
            ctx,
            id,
            answer(
                true,
                "Only Gmail & Calendar, iCloud Mail & Calendar or Bluesky can be disconnected here.",
            ),
        )
        .await?;
        return Ok(false);
    };
    let what = match service {
        Service::Google => "Gmail & Calendar",
        Service::Icloud => "iCloud Mail & Calendar",
        Service::Bluesky => "Bluesky",
    };
    let all = crate::connections::linked(home, person, service);
    let named = p["account"]
        .as_str()
        .map(str::trim)
        .filter(|a| !a.is_empty());
    let target = match named {
        Some(n) => all.into_iter().find(|l| l.id == n),
        None if all.len() > 1 => {
            post(home, ctx, id, answer(false, "Choose the account in Setup.")).await?;
            return Ok(false);
        }
        None => all.into_iter().next(),
    };
    let Some(l) = target else {
        let said = format!("{} wasn't connected.", named.unwrap_or(what));
        post(home, ctx, id, answer(true, &said)).await?;
        return Ok(false);
    };
    let (h, who, gone) = (home.to_path_buf(), person.clone(), l.clone());
    let forgot = tokio::task::spawn_blocking(move || match gone.service {
        Service::Google | Service::Icloud => forget_mail(&h, &who, &gone),
        // Under the account's Bluesky lock (#892 PR 2): a read renewing its
        // session cannot write it back after.
        Service::Bluesky => {
            crate::bluesky::replacing(&h, &who, &gone.id, || forget_bluesky(&h, &who, &gone))
        }
    })
    .await
    .context("forgetting a connection")?;
    if let Err(e) = forgot {
        eprintln!("vilago: {}'s {what} disconnect failed: {e:#}", person.0);
        let said = format!("Couldn't disconnect {what}. Try again in a moment.");
        post(home, ctx, id, answer(false, &said)).await?;
        return Ok(false);
    }
    println!("vilago: {} disconnected a {what} account", person.0);
    let left = match revoke_task(home, conv, person, &l) {
        Ok(_) => true,
        Err(e) => {
            eprintln!(
                "vilago: {}'s task to revoke an app password was not posted: {e:#}",
                person.0
            );
            false
        }
    };
    post(home, ctx, id, answer(true, "")).await?;
    Ok(left)
}

/// **A website login's page** (#1110 2c, M7, M10), for one of the person's
/// own logins, by its id: `site.uses` answers its use log, the last 50 lines
/// oldest first, which never hold a secret. `site.again`, from a Board from
/// before agent-driven logins, is told that logging in is the agents' now.
/// Both answer `site.result`. Taken only from the person's own one-to-one,
/// as every Setup update is (`seat_updates`).
async fn site_page(
    home: &Path,
    ctx: &Context,
    id: crate::dc::MsgId,
    person: &vilago_core::HumanId,
    p: &serde_json::Value,
) -> Result<()> {
    let request = p["request"].clone();
    let login = p["login"].as_str().unwrap_or("").trim().to_string();
    if !crate::sites::list(home, person)
        .iter()
        .any(|l| l.id == login)
    {
        return post(
            home,
            ctx,
            id,
            serde_json::json!({"v": 1, "kind": "site.result", "request": request,
                "ok": false, "said": "That login isn't kept any more."}),
        )
        .await;
    }
    if p["kind"] == "site.uses" {
        let uses = crate::sites::uses(home, person, &login);
        return post(
            home,
            ctx,
            id,
            serde_json::json!({"v": 1, "kind": "site.result", "request": request, "ok": true,
                "login": login, "uses": uses}),
        )
        .await;
    }
    post(
        home,
        ctx,
        id,
        serde_json::json!({"v": 1, "kind": "site.result", "request": request, "ok": false,
            "login": login, "said": "Your agents log in to it themselves now: ask one to open the site."}),
    )
    .await
}

/// **What the person answered to Setup's question after mail is set up**
/// (#2019, step 3: "Want an agent to look for mail that asks you something and
/// draft replies?"). **Yes** makes the quiet job woken by any mail, 8am to 8pm in
/// the person's zone, in this one-to-one, for the agent of this chat, with the
/// mock's prompt; **Not now** makes nothing. Asked again, it isn't made twice.
/// Only with their mail set up, and nothing is ever sent without their tap.
async fn mail_drafts(
    home: &Path,
    ctx: &Context,
    id: crate::dc::MsgId,
    conv: &vilago_core::ConvId,
    registry: &vilago_core::Humans,
    seat: &vilago_core::InstanceKey,
    p: &serde_json::Value,
) -> Result<()> {
    let (ok, said) = if p["on"].as_bool() == Some(true) {
        start_mail_replies(home, registry, seat, conv, vilago_core::now())
    } else {
        (true, String::new())
    };
    post(
        home,
        ctx,
        id,
        serde_json::json!({"v": 1, "kind": "mail.drafts.result", "request": p["request"].clone(),
            "ok": ok, "said": said}),
    )
    .await
}

/// **Make the job Setup's question offers**, once: whether it is on, and what to
/// tell the person. Their mail must be set up; asked again, it isn't made twice.
pub(crate) fn start_mail_replies(
    home: &Path,
    registry: &vilago_core::Humans,
    seat: &vilago_core::InstanceKey,
    conv: &vilago_core::ConvId,
    now: u64,
) -> (bool, String) {
    let person = &seat.human;
    if crate::connections::mail_linked(home, person).is_empty() {
        return (
            false,
            "Your mail isn't set up yet, so there is nothing to look at.".into(),
        );
    }
    let agent = registry.shown(&seat.agent);
    // How often the mail is synced (#2022): the one number, as every word about it.
    let m = vilago_core::MAIL_SYNC_EVERY_SECS / 60;
    let said = format!(
        "{agent} looks at new mail every {m} minutes, 8am to 8pm, every day, and drafts a reply \
         to any that asks you something. Nothing is sent without your tap."
    );
    let store = match vilago_core::Schedules::open(home) {
        Ok(s) => s,
        Err(e) => {
            return (
                false,
                format!("That couldn't be turned on just now: {e:#}."),
            )
        }
    };
    let on_already = store
        .live(now)
        .map(|all| {
            all.iter()
                .any(|s| s.is_mail_replies() && &s.created_by == person && &s.conv == conv)
        })
        .unwrap_or(false);
    if on_already {
        return (true, said);
    }
    let name = registry
        .humans
        .iter()
        .find(|h| &h.id == person)
        .map_or_else(|| person.0.clone(), |h| h.display.clone());
    let prompt = format!(
        "{}\nWhen new mail asks {name} something, read it and draft a reply for {name} to send. \
         Say nothing unless there's a mail to answer.",
        vilago_core::MAIL_REPLIES_TITLE
    );
    let made = store.create_on_mail(
        conv.clone(),
        prompt,
        person.clone(),
        None,
        None,
        "there's a mail to answer",
        vilago_core::MailWake {
            any: true,
            hours: Some(vilago_core::Hours::MAIL),
            ..Default::default()
        },
        now,
    );
    match made {
        Ok(_) => (true, said),
        Err(e) => {
            eprintln!(
                "vilago: {}'s mail replies job was not made: {e:#}",
                person.0
            );
            (
                false,
                "That couldn't be turned on just now. Nothing was changed.".into(),
            )
        }
    }
}

/// **Make one of the person's accounts their main one** (#985), from Setup:
/// what agents send, post and add events from unless they name another.
/// Only an account that is linked; anything else is said, `ok: false`.
/// Taken only from the person's own one-to-one, as every Setup update is.
async fn choose_main(
    home: &Path,
    ctx: &Context,
    id: crate::dc::MsgId,
    person: &vilago_core::HumanId,
    p: &serde_json::Value,
) -> Result<()> {
    let answer = |ok: bool, said: &str| {
        serde_json::json!({"v": 1, "kind": "connection.result", "request": p["request"].clone(),
            "ok": ok, "said": said})
    };
    let Some(service) = p["connection"]
        .as_str()
        .and_then(crate::connections::Service::of_kind)
    else {
        return post(
            home,
            ctx,
            id,
            answer(
                false,
                "Only Gmail & Calendar, iCloud Mail & Calendar or Bluesky have a main account.",
            ),
        )
        .await;
    };
    let account = p["account"].as_str().unwrap_or("").trim().to_string();
    if crate::connections::find(home, person, service, &account).is_none() {
        return post(
            home,
            ctx,
            id,
            answer(false, "That account isn't linked any more."),
        )
        .await;
    }
    let (h, who) = (home.to_path_buf(), person.clone());
    let set = tokio::task::spawn_blocking(move || {
        crate::connections::set_main(&h, &who, service, &account)
    })
    .await
    .context("choosing main")?;
    match set {
        Ok(()) => post(home, ctx, id, answer(true, "")).await,
        Err(e) => {
            eprintln!("vilago: {}'s main account was not changed: {e:#}", person.0);
            post(
                home,
                ctx,
                id,
                answer(
                    false,
                    "Couldn't change your main account. Try again in a moment.",
                ),
            )
            .await
        }
    }
}

/// **Whether `kind` is set up for `person`**: its credential is kept.
pub(crate) fn is_set_up(home: &Path, person: &vilago_core::HumanId, kind: &str) -> bool {
    match kind {
        "gmail" => {
            crate::connections::main_of(home, person, crate::connections::Service::Google).is_some()
        }
        "bluesky" => {
            crate::connections::main_of(home, person, crate::connections::Service::Bluesky)
                .is_some()
        }
        "icloud" => {
            crate::connections::main_of(home, person, crate::connections::Service::Icloud).is_some()
        }
        _ => false,
    }
}

/// **Keep what a Setup card set up** (#445), and tell the card and the
/// person. Gmail & Gcal's address and app password are checked for their
/// shape only -- an `@` and a dotted domain, and 16 letters or digits -- and
/// not with Google: Yuki, 2026-09-27, "I know it works with an app password,
/// you don't have to test that it works at all". A mistyped one shows when
/// mxr or vdirsyncer first uses it. Each is written 0600, never in argv.
async fn set_up(
    home: &Path,
    ctx: &Context,
    card: &Card,
    msg: crate::dc::MsgId,
    person: &vilago_core::HumanId,
    c: &vilago_core::keycards::CapabilityKind,
    p: Plain,
) -> Result<bool> {
    if c.kind == "bluesky" {
        return set_up_bluesky(home, ctx, card, msg, person, p).await;
    }
    if c.kind == "icloud" {
        return set_up_icloud(home, ctx, card, msg, person, c, p).await;
    }
    if c.kind == "site" {
        return set_up_site(home, ctx, card, msg, person, p).await;
    }
    let kept = (|| -> Result<crate::connections::Linked> {
        let account = p
            .account
            .as_deref()
            .and_then(vilago_core::keycards::email_address)
            .context("no Gmail address")?;
        let password =
            vilago_core::keycards::google_app_password(&p.secret).context("not an app password")?;
        // **Linked beside any other, or given its new password** (#985).
        crate::connections::link_google(home, person, &account, &password)
    })();
    let result = match &kept {
        // **The account it linked** (#985), for the flow's last screen.
        Ok(l) => serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
            "opened": true, "provider": {"ok": true, "account": l.shown}}),
        Err(e) => {
            eprintln!("vilago: {}'s {} was not set up: {e:#}", person.0, c.kind);
            serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
                "opened": true, "provider": {"ok": false,
                    "reason": "that was not an address and an app password"}})
        }
    };
    post(home, ctx, msg, result).await?;
    if kept.is_ok() {
        println!("vilago: {} set up {} from a card", person.0, c.kind);
        let chat = Message::load_from_db(ctx, msg).await?.get_chat_id();
        crate::dc::send_text(
            ctx,
            chat,
            format!(
                "{} is set up: the harness keeps your address and app password for your mail \
                 and calendar. Your agents never see the password.",
                c.display
            ),
        )
        .await?;
        // The tools the capability needs, installed once in the background
        // (#446). Yuki, 2026-09-27: when Gmail & Gcal is set up, the harness
        // itself runs `uv tool install vdirsyncer khal` (and installs mxr and
        // uv). After the card result and the chat line, on a blocking task, so
        // the person never waits on the install. A failure is logged, not
        // shown: mxr and vdirsyncer report it when first used, and the lazy
        // call at the top of `calendar::sync` retries.
        if c.kind == "gmail" {
            install_mail_tools(home);
        }
    }
    Ok(kept.is_ok())
}

/// **The tools mail and calendar need, installed once in the background**
/// (#446): mxr, uv, vdirsyncer and khal, after the card's result and the
/// chat line, on a blocking task, so the person never waits on the install.
/// A failure is logged, not shown: mxr and vdirsyncer report it when first
/// used, and the lazy call at the top of `calendar::sync` retries. For
/// Gmail's Setup (#445) and iCloud's (#1017).
fn install_mail_tools(home: &Path) {
    let home = home.to_path_buf();
    tokio::task::spawn_blocking(move || {
        match crate::captools::ensure_calendar_mail_tools(&home) {
            Ok(t) => println!(
                "vilago: calendar tools ready: uv {}, vdirsyncer {}, khal {} (in {})",
                t.uv.display(),
                t.vdirsyncer.display(),
                t.khal.display(),
                t.bin_dir.display()
            ),
            Err(e) => {
                eprintln!("vilago: setting up the calendar tools failed: {e:#}")
            }
        }
        // mxr on its own: a missing build must not read as the
        // calendar tools failing, and must be seen at setup. In the
        // background, where a failure is noted for the asks that find mail
        // not ready (#1218).
        crate::captools::install_mxr_in_background(&home);
    });
}

/// **Keep the iCloud account a Setup flow sealed** (#1017 §3), checked with
/// Apple first:
/// 1. the address on one of Apple's three domains, and the password in
///    Apple's shape;
/// 2. the address not linked as a Google account;
/// 3. one `PROPFIND` at Apple with them, off the event loop.
///
/// Only Apple's 207 keeps anything: the address, and the password 0600 --
/// never in a log, the card's answer or a turn. Anything else keeps
/// nothing, and the card says why in its own words.
async fn set_up_icloud(
    home: &Path,
    ctx: &Context,
    card: &Card,
    msg: crate::dc::MsgId,
    person: &vilago_core::HumanId,
    c: &vilago_core::keycards::CapabilityKind,
    p: Plain,
) -> Result<bool> {
    use crate::calendar::AppleSaid;
    let typed = p.account.as_deref().unwrap_or("");
    let checked: std::result::Result<(String, String), String> = match (
        vilago_core::keycards::icloud_address(typed),
        vilago_core::keycards::apple_app_password(&p.secret),
    ) {
        (None, _) if vilago_core::keycards::email_address(typed).is_some() => {
            Err("Only @icloud.com, @me.com and @mac.com addresses can be linked.".to_string())
        }
        (Some(address), Some(password)) => {
            if crate::connections::find(home, person, crate::connections::Service::Google, &address)
                .is_some()
            {
                Err(format!("{address} is linked as a Google account already."))
            } else {
                let dav = crate::calendar::icloud_dav_at(home);
                let (a, pw) = (
                    address.clone(),
                    vilago_core::Secret::from(password.as_str()),
                );
                match tokio::task::spawn_blocking(move || {
                    crate::calendar::apple_takes(&dav, &a, &pw)
                })
                .await
                {
                    Ok(AppleSaid::Takes) => Ok((address, password)),
                    Ok(AppleSaid::Refuses) => {
                        Err("Apple didn't accept that address and app password.".to_string())
                    }
                    _ => {
                        Err("Couldn't reach Apple to check it. Try again in a moment.".to_string())
                    }
                }
            }
        }
        _ => Err(
            "That didn't look like an iCloud address and an app-specific password \
                  (xxxx-xxxx-xxxx-xxxx)."
                .to_string(),
        ),
    };
    let kept = match checked {
        Ok((address, password)) => {
            let (h, who) = (home.to_path_buf(), person.clone());
            tokio::task::spawn_blocking(move || {
                crate::connections::link_icloud(&h, &who, &address, &password)
            })
            .await
            .map_err(|e| anyhow::anyhow!("keeping it stopped: {e}"))
            .and_then(|r| r)
            .map_err(|e| {
                eprintln!("vilago: {}'s iCloud could not be kept: {e:#}", person.0);
                not_kept_words(&e)
            })
        }
        Err(why) => Err(why),
    };
    let result = match &kept {
        Ok(l) => serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
            "opened": true, "provider": {"ok": true, "account": l.shown}}),
        Err(why) => {
            eprintln!("vilago: {}'s iCloud was not set up: {why}", person.0);
            serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
                "opened": true, "provider": {"ok": false, "reason": why}})
        }
    };
    post(home, ctx, msg, result).await?;
    if kept.is_err() {
        return Ok(false);
    }
    println!("vilago: {} set up icloud from a card", person.0);
    let chat = Message::load_from_db(ctx, msg).await?.get_chat_id();
    crate::dc::send_text(
        ctx,
        chat,
        format!(
            "{} is set up: the harness keeps your address and app password for your mail \
             and calendar. Your agents never see the password.",
            c.display
        ),
    )
    .await?;
    install_mail_tools(home);
    Ok(true)
}

/// **Keep a website login a Setup flow sealed** (#1110 LLD §4.9; agent-driven
/// logins, LLD 2026-10-24): the address of the page the person logs in on,
/// their username there and the password, saved as given with no check
/// (`site_login::add_here`). A Change names the login's id inside what was
/// sealed, edits its username and password, and changes only a login of the
/// person's own (`site_login::change`). The card is told the site, or why
/// not. The password is never in a log, the card's answer or a turn.
async fn set_up_site(
    home: &Path,
    ctx: &Context,
    card: &Card,
    msg: crate::dc::MsgId,
    person: &vilago_core::HumanId,
    p: Plain,
) -> Result<bool> {
    let password = zeroize::Zeroizing::new(p.secret);
    let login = p
        .login
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty());
    let changing = login.is_some();
    let url = p.login_url.unwrap_or_default().trim().to_string();
    let account = p.account.unwrap_or_default().trim().to_string();
    let (h, who) = (home.to_path_buf(), person.clone());
    let kept = tokio::task::spawn_blocking(move || match login {
        _ if account.chars().any(char::is_control) => {
            Err("Your username or email there has a character it can't have.".to_string())
        }
        _ if account.chars().count() > 254 => {
            Err("That username or email is too long.".to_string())
        }
        // None keeps the login's own (a Board from before Change edited it).
        Some(id) => crate::site_login::change(&h, &who, &id, &account, &password),
        None if account.is_empty() => Err("Your username or email there is missing.".to_string()),
        None => crate::site_login::add_here(&h, &who, &url, &account, &password),
    })
    .await
    .unwrap_or_else(|e| Err(format!("saving it stopped: {e}")));
    let result = match &kept {
        Ok(site) => serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
            "opened": true, "provider": {"ok": true, "site": site}}),
        Err(why) => {
            eprintln!("vilago: {}'s website login was not kept: {why}", person.0);
            serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": card.handoff,
                "opened": true, "provider": {"ok": false, "reason": why}})
        }
    };
    post(home, ctx, msg, result).await?;
    let Ok(site) = kept else {
        return Ok(false);
    };
    println!(
        "vilago: {} {} a website login for {site}",
        person.0,
        if changing { "changed" } else { "kept" }
    );
    let chat = Message::load_from_db(ctx, msg).await?.get_chat_id();
    crate::dc::send_text(
        ctx,
        chat,
        if changing {
            format!(
                "Your login for {site} is changed, and the harness keeps it. An agent that couldn't \
                 log in with the old one is told to try again. Your agents never see the password."
            )
        } else {
            format!(
                "Your login for {site} is kept. When you ask your agents for something on that \
                 site, they log in with it themselves; the harness types the password, so they \
                 never see it. If the site refuses it, you're told here."
            )
        },
    )
    .await?;
    Ok(true)
}

/// **What the card says when Apple took the password but it was not kept**
/// (#1017; the PR 1 review): the store's own words when the address was
/// linked as a Google account meanwhile -- trying again won't help -- and
/// otherwise that trying again may.
fn not_kept_words(e: &anyhow::Error) -> String {
    let said = format!("{e:#}");
    if said.contains(" is linked as ") {
        format!("{}.", said.trim_end_matches('.'))
    } else {
        "Apple took it, but the harness couldn't keep it. Try again.".to_string()
    }
}

/// **Whether the card's chat is still `person`'s one-to-one with the agent**:
/// a single chat whose only other member is that person. A card is only ever
/// sent into one, and a submission from anywhere else is refused.
///
/// **Or still their personal group** (#1644 part 1): the group whose card
/// `st` was read as `person`'s seat (`board::as_a_seat`), and only theirs
/// and their own agents' now, read again for each update -- so the moment
/// anyone else joins, nothing seat-only is answered from it.
pub(crate) async fn still_their_one_to_one(
    ctx: &Context,
    st: &State,
    msg: crate::dc::MsgId,
    person: &vilago_core::HumanId,
) -> Result<bool> {
    let chat_id = Message::load_from_db(ctx, msg).await?.get_chat_id();
    let chat = crate::dc::chat(ctx, chat_id).await?;
    if chat.get_type() == crate::dc::Chattype::Group {
        let conv = vilago_core::ConvId(chat.grpid.clone());
        let Some(poster) = st
            .registry
            .card_seat(&conv)
            .and_then(|k| st.registry.instances.iter().find(|i| i.key() == *k))
        else {
            return Ok(false);
        };
        let members = crate::rooms::members_of_chat(ctx, chat_id).await;
        return Ok(poster.human == *person
            && crate::board::personal_seat(&st.registry, &conv, poster, members.as_deref()));
    }
    if chat.get_type() != crate::dc::Chattype::Single {
        return Ok(false);
    }
    let members: Vec<ContactId> = crate::dc::members(ctx, chat_id)
        .await?
        .into_iter()
        .filter(|c| *c != ContactId::SELF)
        .collect();
    let [only] = members[..] else {
        return Ok(false);
    };
    // **By key only** (`Humans::human_by_key`, #655): a card's update can
    // arrive before any message has taught the registry a person's new
    // address, and another key carrying their address is not them.
    let contact = crate::dc::Contact::get_by_id(ctx, only).await?;
    let fp = contact.fingerprint().map(|f| f.hex());
    Ok(st
        .registry
        .human_by_key(fp.as_deref())
        .is_some_and(|h| h.id == *person))
}

/// **The Tasks app's Setup flows, on a seat card** (#805): what
/// `work::on_card_tap` read from the card that is message `msg` on `account`,
/// in `seat`'s person's one-to-one with `seat`'s agent.
///
/// - `handoff.request {flow, nonce, row?}`: a handoff made for this person
///   and flow, recorded as this card's ([`KeyCards::seat_handoff`]), and its
///   bundle posted with the request's nonce. While a handoff of this card's
///   for that flow and row is live, its bundle is posted again instead: a
///   person who opens a flow ten times costs one handoff.
/// - `handoff.submit`: opened only for a handoff recorded as this card's,
///   then answered as a key card's submission is. Any other is answered
///   `unopenable`, and the handoff it names is not touched.
/// - `keycard.list_models`: only for this card's handoff of a flow that takes
///   an address.
///
/// A request or a listing is answered only while the card is still the
/// person's one-to-one. A submission of this card's from a chat that is no
/// longer that is answered `unopenable`, and its handoff destroyed, as a key
/// card's is (`submitted`).
///
/// **Its future is boxed here, inside the callee**: `work::on_card_tap` is
/// awaited directly by tests on the test thread's 2 MiB stack, and this
/// carries a provider check's future.
pub(crate) fn on_seat_updates<'a>(
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
    account: u32,
    msg: u32,
    seat: &'a InstanceKey,
    items: &'a [serde_json::Value],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(seat_updates(home, accounts, st, account, msg, seat, items))
}

async fn seat_updates(
    home: &Path,
    accounts: &AccountMap,
    st: &State,
    account: u32,
    msg: u32,
    seat: &InstanceKey,
    items: &[serde_json::Value],
) -> Result<()> {
    let ours: Vec<&serde_json::Value> = items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| vilago_board::kinds::takes(vilago_board::kinds::Handler::Setup, p))
        .collect();
    if ours.is_empty() {
        return Ok(());
    }
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let id = crate::dc::MsgId::new(msg);
    let in_their_one_to_one = still_their_one_to_one(&ctx, st, id, &seat.human).await?;
    // One card's Setup updates one at a time: two requests for one flow
    // would each make a handoff. Keyed by the home too: account and message
    // ids repeat across the installs a test process holds.
    let _one = card_locks(home)
        .lock(format!("{}|seat|{account}|{msg}", home.display()))
        .await;
    let conv = crate::rooms::seat_of(&st.registry, seat).context("the seat has no one-to-one")?;
    // **A seat card's handoff, as the key card the handling below was
    // written for**: the person and flow it was made for, and this card.
    let as_card = |handoff: &str, flow: &str| Card {
        request: Request {
            seq: 0,
            human: seat.human.clone(),
            asked_by: seat.agent.clone(),
            conv: conv.clone(),
            turn: vilago_core::TurnId::generated("the Tasks app"),
            kind: flow.to_string(),
        },
        handoff: handoff.to_string(),
        account,
        msg,
    };
    let store = KeyCards::open(home)?;
    // **The Connections row follows at once** (#892): what a submission
    // kept, or a disconnect forgot, changes the facts Setup shows.
    let fresh_facts = ours.iter().any(|p| {
        p["kind"]
            .as_str()
            .and_then(|k| vilago_board::kinds::row(vilago_board::kinds::Key::Kind, k))
            .is_some_and(|r| r.connections)
    });
    // **A disconnect's revoke task is on the card at once** (#985).
    let mut rows_moved = false;
    for p in ours {
        let kind = p["kind"].as_str().unwrap_or("");
        let theirs = || -> Result<Option<vilago_core::keycards::SeatHandoff>> {
            let named = p["handoff"].as_str().unwrap_or("");
            Ok(store
                .seat_handoffs(account, msg)?
                .into_iter()
                .find(|h| h.handoff == named))
        };
        if !in_their_one_to_one && kind != "handoff.submit" {
            eprintln!(
                "vilago: {}'s Tasks card is not in their one-to-one; its {kind} is not answered",
                seat.human.0
            );
            continue;
        }
        let answered = async {
            match kind {
                "handoff.request" => {
                    bundle_for(home, &ctx, &store, &seat.human, account, id, p).await
                }
                "connection.disconnect" => {
                    rows_moved |= disconnect(home, &ctx, id, &conv, &seat.human, p).await?;
                    Ok(())
                }
                "connection.main" => choose_main(home, &ctx, id, &seat.human, p).await,
                // **Setup's question after mail is set up** (#2019, step 3).
                "mail.drafts" => mail_drafts(home, &ctx, id, &conv, &st.registry, seat, p).await,
                // **A website login's page** (#1110 2c): its use log, and Log
                // in again now.
                "site.uses" | "site.again" => site_page(home, &ctx, id, &seat.human, p).await,
                // **The Pebble ring** (#1023): its link made, renewed or
                // ended, and which agent hears it.
                "pebble.connect" | "pebble.renew" | "pebble.disconnect" | "pebble.agent" => {
                    crate::pebble::setup::act(
                        home,
                        accounts,
                        &ctx,
                        id,
                        &st.registry,
                        &seat.human,
                        p,
                    )
                    .await
                }
                "handoff.submit" => {
                    let Some(h) = theirs()? else {
                        eprintln!(
                            "vilago: {}'s Tasks card sent a submission for a handoff that is not \
                             its own; unopenable",
                            seat.human.0
                        );
                        let named = p["handoff"].as_str().unwrap_or("");
                        return post(home, &ctx, id, refused(named, "unopenable")).await;
                    };
                    #[cfg(test)]
                    if panics_for().lock().unwrap().contains(&h.handoff) {
                        panic!("a test asked for this card's handling to panic");
                    }
                    let card = as_card(&h.handoff, &h.flow);
                    if submitted(home, st, &ctx, &card, id, p).await? {
                        if let Some(row) = &h.row {
                            close_the_row(home, &seat.human, row, &h.flow);
                        }
                    }
                    Ok(())
                }
                _ => match theirs()? {
                    Some(h) => {
                        list_models(home, st, &ctx, &as_card(&h.handoff, &h.flow), id, p).await
                    }
                    None => Ok(()),
                },
            }
        };
        // **A panic still answers a submission**, as an old key card's did
        // (`deploy`, reviewing #461): otherwise the flow sits on Adding for
        // ever.
        use futures::FutureExt as _;
        match std::panic::AssertUnwindSafe(answered).catch_unwind().await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!(
                "vilago: {}'s Tasks card: {kind} failed: {e:#}",
                seat.human.0
            ),
            Err(_) => {
                eprintln!(
                    "vilago: answering {}'s Tasks card's {kind} panicked",
                    seat.human.0
                );
                if kind == "handoff.submit" {
                    let named = p["handoff"].as_str().unwrap_or("");
                    let _ = post(home, &ctx, id, refused(named, "unavailable")).await;
                }
            }
        }
    }
    if rows_moved {
        if let Err(e) = crate::board::refresh_seat_facts(home, accounts, &st.registry, seat).await {
            eprintln!(
                "vilago: {}'s card was not shown its new task: {e:#}",
                seat.human.0
            );
        }
    }
    if fresh_facts {
        if let Err(e) =
            crate::agentcard::refresh_agent_cards(vilago_home::here::Here::new(home, accounts, st))
                .await
        {
            eprintln!(
                "vilago: {}'s cards were not given fresh facts: {e:#}",
                seat.human.0
            );
        }
    }
    Ok(())
}

/// **A bundle for the Tasks app's `handoff.request`** (#805), posted with the
/// request's nonce: a live one of this card's for the same flow and row, or
/// a new handoff recorded as this card's.
async fn bundle_for(
    home: &Path,
    ctx: &Context,
    store: &KeyCards,
    person: &vilago_core::HumanId,
    account: u32,
    msg: crate::dc::MsgId,
    p: &serde_json::Value,
) -> Result<()> {
    let flow = p["flow"].as_str().unwrap_or("");
    let nonce = p["nonce"].as_str().unwrap_or("");
    let row = p["row"]
        .as_str()
        .filter(|r| r.len() <= 32 && r.chars().all(|c| c.is_ascii_alphanumeric()));
    let readable = p["v"] == 1
        && (vilago_core::keycards::provider_kind(flow).is_some()
            || vilago_core::keycards::capability_kind(flow).is_some()
            || flow == vilago_core::claudelogins::KIND
            || flow == crate::ponto_setup::FLOW)
        && nonce.len() == 16
        && nonce.bytes().all(|b| b.is_ascii_hexdigit());
    if !readable {
        eprintln!(
            "vilago: {}'s Tasks card asked for a handoff it cannot have; not answered",
            person.0
        );
        return Ok(());
    }
    // **The row only when this flow closes it** (deploy, on #816): the
    // person's own live row whose button opens this flow. Any other id is
    // dropped, so naming rows cannot make a handoff each.
    let row = row.filter(|r| flow_closes(home, person, r, flow));
    let handoffs = Handoffs::open(home)?;
    let now = vilago_core::now();
    let live = store
        .seat_handoffs(account, msg.to_u32())?
        .into_iter()
        .rev()
        .filter(|h| h.flow == flow && h.row.as_deref() == row)
        .find_map(|h| handoffs.live_bundle(&h.handoff, now).transpose())
        .transpose()?;
    let bundle = match live {
        Some(b) => b,
        None => {
            let b = handoffs.new_handoff(person, flow, now)?;
            store.seat_handoff(account, msg.to_u32(), flow, &b.handoff, row)?;
            println!(
                "vilago: made {}'s Tasks card a handoff for {flow}",
                person.0
            );
            b
        }
    };
    post(
        home,
        ctx,
        msg,
        serde_json::json!({"v": 1, "kind": "handoff.bundle", "nonce": nonce, "flow": flow,
            "handoff": bundle.handoff, "handoff_pk": bundle.handoff_pk,
            "expires_at": bundle.expires_at, "handoff_sig": bundle.handoff_sig}),
    )
    .await
}

/// **Whether `flow` closes row `row` for `person`**: it is live, its button
/// opens `setup-<flow>`, and `person` may close it.
pub(crate) fn flow_closes(
    home: &Path,
    person: &vilago_core::HumanId,
    row: &str,
    flow: &str,
) -> bool {
    let Ok(Some(r)) = vilago_core::Tasks::open(home).and_then(|t| {
        t.view(&vilago_core::Viewer::Person { human: person })
            .map(|v| v.row(&vilago_core::TaskId(row.to_string())).cloned())
    }) else {
        return false;
    };
    let who = vilago_core::Party::Human {
        human: person.clone(),
    };
    matches!(
        r.state,
        vilago_core::State::Open | vilago_core::State::Claimed
    ) && r.opens.as_deref() == Some(format!("setup-{flow}").as_str())
        && vilago_core::authorize(&r, &who, "close").is_ok()
}

/// **Close the row a Setup flow began from** (#805), once what it added was
/// kept: as its person, as their own close tap would. Logged when it cannot
/// be: what was added stays added.
pub(crate) fn close_the_row(home: &Path, person: &vilago_core::HumanId, row: &str, flow: &str) {
    let note = match (
        vilago_core::keycards::provider_kind(flow),
        vilago_core::keycards::capability_kind(flow),
    ) {
        (Some(k), _) => format!("added {}", k.display),
        (None, Some(c)) => format!("set up {}", c.display),
        (None, None) if flow == vilago_core::claudelogins::KIND => "added Claude".to_string(),
        (None, None) if flow == vilago_core::claudelogins::CODEX => "added Codex".to_string(),
        (None, None) => format!("added {flow}"),
    };
    if let Err(e) = crate::work::close_from_flow(home, person, row, &note) {
        eprintln!("vilago: the row {row} the Setup flow began from was not closed: {e:#}");
    }
}

fn refused(handoff: &str, reason: &str) -> serde_json::Value {
    serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": handoff,
        "opened": false, "reason": reason})
}

/// Post `payload` into the card: the one message this is ever called with
/// is a card [`KeyCards`] recorded. Through [`crate::cards::post`], which
/// only this and the other cards' own `post` call (#681).
async fn post(
    home: &Path,
    ctx: &Context,
    msg: crate::dc::MsgId,
    payload: serde_json::Value,
) -> Result<()> {
    crate::cards::post(home, ctx, msg, payload, None).await
}

/// **Adding a provider from chat, run for real**: offline dc-core accounts
/// carry the card to the person, and a local server stands in for the
/// provider.
#[cfg(test)]
pub(crate) mod end_to_end {
    use super::*;
    use crate::dc::Viewtype;
    use crate::handoff::Bundle;
    use crate::hermetic::Install;
    use crate::reviews::record_app_updates;
    use crate::rooms::open_seat;
    use crypto_box::aead::Aead as _;
    use deltachat::chat;
    use deltachat::chat::ChatId;
    use deltachat::message::MsgId;
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use vilago_core::keycards::Card;
    use vilago_core::ConvId;
    use vilago_core::EventKind;
    use vilago_core::Timeline;
    use vilago_tools::Requester;

    const KEY: &str = "sk-or-v1-a-key-made-for-this-test-and-nothing-else-0000000000000000";

    /// A provider that answers one generation -- or refuses the key -- and
    /// the bearer tokens it was sent.
    fn a_provider(accepts: bool) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        a_provider_holding(accepts, || {})
    }

    /// **A provider the test holds** (#987): it reads each request, says so
    /// on `reached`, and answers only once `release` is sent or dropped. A
    /// test then knows a check is inside the provider, and decides when it
    /// ends, with no sleep a loaded machine could outlast -- the 10 s provider
    /// and the 9 s and 30 s waits these tests had raced under load.
    #[allow(clippy::type_complexity)]
    fn a_provider_held(
        accepts: bool,
    ) -> (
        String,
        Arc<std::sync::Mutex<Vec<String>>>,
        tokio::sync::mpsc::UnboundedReceiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (reached_tx, reached) = tokio::sync::mpsc::unbounded_channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let (url, seen) = a_provider_holding(accepts, move || {
            let _ = reached_tx.send(());
            // Bounded (#987 review): a regression that ran the check on the
            // caller would otherwise hold here until the client's own
            // silence timeout, and fail with the wrong words.
            let _ = release_rx.recv_timeout(std::time::Duration::from_secs(120));
        });
        (url, seen, reached, release)
    }

    /// The held provider reached, within a minute: the check is inside it.
    async fn reached(at_provider: &mut tokio::sync::mpsc::UnboundedReceiver<()>) {
        tokio::time::timeout(std::time::Duration::from_secs(60), at_provider.recv())
            .await
            .expect("the check never reached the provider")
            .expect("the provider went away");
    }

    /// [`a_provider`], calling `hold` between reading each request and
    /// answering it.
    fn a_provider_holding(
        accepts: bool,
        mut hold: impl FnMut() + Send + 'static,
    ) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead as _, Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_string();
                    if t.is_empty() {
                        break;
                    }
                    let lower = t.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length: ") {
                        len = v.parse().unwrap_or(0);
                    }
                    if lower.starts_with("authorization: ") {
                        s2.lock()
                            .unwrap()
                            .push(t["authorization: ".len()..].to_string());
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                hold();
                if accepts {
                    let sse = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n";
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                        sse.len()
                    );
                } else {
                    let e = "{\"error\":{\"message\":\"No auth credentials found\",\"code\":401}}";
                    let _ = write!(
                        s,
                        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{e}",
                        e.len()
                    );
                }
            }
        });
        (url, seen)
    }

    /// The tool context a turn of `agent` is given, for `requester`.
    fn ctx_for(i: &Install, agent: &str, requester: Requester) -> vilago_tools::ToolCtx {
        i.tool_ctx(agent, requester, &ConvId(format!("d:{agent}")), None)
    }

    /// A home where Yuki (k1) and Sam (s1) each have an agent, the provider
    /// check goes to `url`, and Yuki has asked k1 to add OpenRouter -- through
    /// the tool, as a turn would.
    async fn asked(tag: &str, url: &str) -> Install {
        let i = Install::new(tag, &[("yuki", &["k1"]), ("sam", &["s1"])]).await;
        reach_providers_at(&i.home, url);
        let out = vilago_tools::Registry::standard()
            .call(
                &ctx_for(&i, "k1", Requester::Owner),
                "add_provider",
                &serde_json::json!({"kind": "openrouter"}),
            )
            .text()
            .to_string();
        assert!(
            out.contains("open Setup for your person, to add OpenRouter"),
            "{out}"
        );
        i
    }

    /// **A line that could not be posted is said, not claimed** (#681, D3;
    /// #805). Here `cards.json` cannot be written, so no Tasks card is
    /// recorded, and no line can open Setup: the typed ask says so in its
    /// reply, and a tool's ask is said once in the chat it was asked in.
    /// Nothing says Setup was opened.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_card_that_could_not_be_sent_is_said_not_claimed() {
        let i = Install::new("keycard-refused-said", &[("yuki", &["k1"])]).await;
        let dm = i.one_to_one("yuki", "k1").await;
        i.says("yuki", dm, "hello").await;
        i.deliver().await;
        let index = i.home.join("cards.json");
        let _ = std::fs::remove_file(&index);
        std::fs::create_dir(&index).unwrap();
        let said = asked_by_name(
            &i.home,
            &i.accounts,
            &i.st,
            &i.agent("k1").0.key(),
            vilago_core::keycards::provider_kind("openrouter").unwrap(),
        )
        .await
        .unwrap();
        assert!(
            said.as_deref()
                .is_some_and(|s| s.starts_with("I could not open Setup in the Vilago app: ")),
            "{said:?}"
        );
        // Asked in the one-to-one, where the refusal is said.
        let conv = ConvId::direct(
            &crate::hermetic::address("k1"),
            &crate::hermetic::address("yuki"),
        );
        vilago_tools::Registry::standard().call(
            &i.tool_ctx("k1", Requester::Owner, &conv, None),
            "add_provider",
            &serde_json::json!({"kind": "openrouter"}),
        );
        cards_sent(&i).await;
        let texts = i.texts("yuki", dm).await;
        let told: Vec<&String> = texts
            .iter()
            .filter(|t| {
                t.starts_with("I could not open Setup in the Vilago app to add OpenRouter: ")
            })
            .collect();
        assert_eq!(told.len(), 1, "{texts:?}");
        assert!(
            crate::board::test_lines::open_lines_of(
                &i.home,
                &i.accounts,
                &i.st.registry,
                &i.agent("k1").0.key()
            )
            .await
            .is_empty(),
            "a line was posted"
        );
    }

    /// The requests the tool recorded, answered: a line that opens Setup for
    /// a provider, a key card for Gmail & Gcal; each reaches its person.
    async fn cards_sent(i: &Install) {
        send_key_cards(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
    }

    /// `person`'s first agent.
    pub(crate) fn agent_of(i: &Install, person: &str) -> vilago_core::Instance {
        i.st.registry
            .instances
            .iter()
            .find(|x| x.human.0 == person)
            .unwrap()
            .clone()
    }

    /// **`person`'s Tasks card in their one-to-one with their first agent**
    /// -- the seat card the Setup flows run on -- as its account and message.
    pub(crate) fn seat_card(i: &Install, person: &str) -> (u32, u32) {
        let key = agent_of(i, person).key();
        let slug = crate::board::card_conv(
            &i.st.registry,
            &crate::rooms::seat_of(&i.st.registry, &key).unwrap(),
        )
        .slug();
        let c = crate::board::cards(&i.home).load().by_conv[&slug].clone();
        (c.account, c.msg)
    }

    /// The flow the last line in `person`'s one-to-one opens, from its
    /// `index.html#setup-<flow>`.
    async fn opened_flow(i: &Install, person: &str) -> String {
        let lines = crate::board::test_lines::open_lines_of(
            &i.home,
            &i.accounts,
            &i.st.registry,
            &agent_of(i, person).key(),
        )
        .await;
        let (info, href) = lines.last().expect("a line that opens Setup");
        let flow = href
            .strip_prefix("index.html#setup-")
            .unwrap_or_else(|| panic!("{href:?} opens no Setup flow"));
        match vilago_core::keycards::provider_kind(flow) {
            Some(k) => assert_eq!(info, &format!("Add {}: tap to open", k.display)),
            // A capability's own line: "Gmail & Calendar", "iCloud Mail &
            // Calendar" (#1017).
            None => {
                let c = vilago_core::keycards::capability_kind(flow).expect("a Setup kind");
                assert_eq!(info, &format!("{}: tap to open", c.line))
            }
        }
        flow.to_string()
    }

    /// **An update from `person`'s Tasks app on their seat card**, written
    /// where dc-core writes it and handled as a seat card's are, by
    /// `work::on_card_tap`.
    pub(crate) async fn on_seat(i: &Install, account: u32, msg: u32, payload: serde_json::Value) {
        arrives(
            i,
            account,
            MsgId::new(msg),
            serde_json::json!({ "payload": payload }),
        )
        .await;
        crate::work::on_card_tap(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            account,
            MsgId::new(msg),
            crate::board::applying(&i.home),
        )
        .await
        .unwrap();
        i.deliver().await;
    }

    /// Sixteen fresh hex digits, as the app makes a request's nonce.
    pub(crate) fn a_nonce() -> String {
        vilago_core::hex::random(8).unwrap()
    }

    /// **The bundle `person`'s Setup flow for `flow` is sent**: the
    /// `handoff.request` the app sends on reaching the key, from `row` if
    /// the flow began from one, and the `handoff.bundle` posted back with
    /// its nonce, with the identity key the card was built with. `None` when
    /// nothing was posted for it.
    async fn request_bundle(
        i: &Install,
        person: &str,
        flow: &str,
        row: Option<&str>,
    ) -> Option<Bundle> {
        let key = agent_of(i, person).key();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
            .await
            .unwrap();
        i.deliver().await;
        let (account, msg) = seat_card(i, person);
        let nonce = a_nonce();
        let mut ask = serde_json::json!({"v": 1, "kind": "handoff.request", "flow": flow,
            "nonce": nonce});
        if let Some(r) = row {
            ask["row"] = r.into();
        }
        on_seat(i, account, msg, ask).await;
        let at = card_at(account, msg, "");
        let b = posted(i, &at, "handoff.bundle")
            .await
            .into_iter()
            .rev()
            .find(|b| b["nonce"] == nonce.as_str())?;
        assert_eq!(b["flow"], flow);
        Some(Bundle {
            v: 1,
            handoff: b["handoff"].as_str().unwrap().to_string(),
            identity_pk: Handoffs::open(&i.home).unwrap().identity_pk().unwrap(),
            handoff_pk: b["handoff_pk"].as_str().unwrap().to_string(),
            expires_at: b["expires_at"].as_u64().unwrap(),
            handoff_sig: b["handoff_sig"].as_str().unwrap().to_string(),
        })
    }

    /// The card that is message `msg` on `account`, naming `handoff`, for
    /// the helpers that read a card's updates.
    fn card_at(account: u32, msg: u32, handoff: &str) -> Card {
        Card {
            request: Request {
                seq: 0,
                human: vilago_core::HumanId(String::new()),
                asked_by: vilago_core::AgentId(String::new()),
                conv: ConvId(String::new()),
                turn: vilago_core::TurnId::generated("test"),
                kind: String::new(),
            },
            handoff: handoff.to_string(),
            account,
            msg,
        }
    }

    /// **`person`'s Setup flow reaching its key**: the flow the line in
    /// their one-to-one opened, and the bundle its request is sent.
    async fn their_card(i: &Install, person: &str, _chat: ChatId) -> Bundle {
        let flow = opened_flow(i, person).await;
        request_bundle(i, person, &flow, None)
            .await
            .expect("a bundle was posted")
    }

    /// `person`'s Tasks card, naming the last handoff it was given.
    fn the_card(i: &Install, person: &str) -> Card {
        let (account, msg) = seat_card(i, person);
        let h = KeyCards::open(&i.home)
            .unwrap()
            .seat_handoffs(account, msg)
            .unwrap()
            .pop()
            .expect("a handoff was made for the card");
        card_at(account, msg, &h.handoff)
    }

    /// What the card sends: `plaintext` sealed to `bundle`'s key -- the
    /// golden vectors' code, with a fresh ephemeral key.
    fn sealed(bundle: &Bundle, plaintext: &str) -> serde_json::Value {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD;
        let mut esk = [0u8; 32];
        let mut nonce = [0u8; 24];
        getrandom::getrandom(&mut esk).unwrap();
        getrandom::getrandom(&mut nonce).unwrap();
        let esk = crypto_box::SecretKey::from(esk);
        let hpk: [u8; 32] = b64.decode(&bundle.handoff_pk).unwrap().try_into().unwrap();
        let ct = crypto_box::SalsaBox::new(&crypto_box::PublicKey::from(hpk), &esk)
            .encrypt(crypto_box::Nonce::from_slice(&nonce), plaintext.as_bytes())
            .unwrap();
        serde_json::json!({"v": 1, "kind": "handoff.submit", "handoff": bundle.handoff,
            "epk": b64.encode(esk.public_key().as_bytes()), "nonce": b64.encode(nonce),
            "ct": b64.encode(ct)})
    }

    fn a_key() -> String {
        serde_json::json!({"secret_type": "provider-key", "provider": "openrouter", "secret": KEY})
            .to_string()
    }

    /// **An update from Yuki arriving at the agent's copy of an app**,
    /// written where dc-core's `receive_status_update` writes it once it has
    /// checked the sender is in the chat.
    ///
    /// Not sent through dc-core: the offline tier cannot turn a status update
    /// into mail. `send_webxdc_status_update` queues it in
    /// `smtp_status_updates`, and only the SMTP loop's `flush_status_updates`
    /// -- `pub(crate)` in dc-core at 322dd11 -- makes it a message. Read
    /// there, not run. What this skips is dc-core's transport and its member
    /// check; everything the harness does with the update runs.
    async fn arrives(i: &Install, account: u32, app: MsgId, item: serde_json::Value) {
        i.accounts[&account]
            .sql()
            .execute(
                "INSERT INTO msgs_status_updates (msg_id, update_item, uid) VALUES (?, ?, NULL)",
                (app, item.to_string()),
            )
            .await
            .unwrap();
    }

    /// **Yuki's submission, arriving at `app` on `account` and handled there**,
    /// as a board card's updates are, which hands a seat card's Setup updates
    /// on (#805). `true` when `app` is a board card.
    async fn submit(i: &Install, payload: serde_json::Value, account: u32, app: MsgId) -> bool {
        arrives(i, account, app, serde_json::json!({ "payload": payload })).await;
        crate::work::on_card_tap(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            account,
            app,
            crate::board::applying(&i.home),
        )
        .await
        .unwrap();
        let handled = crate::board::cards(&i.home)
            .load()
            .by_conv
            .values()
            .any(|c| c.account == account && c.msg == app.to_u32());
        i.deliver().await;
        handled
    }

    /// The results the harness posted into the card, read from its own copy:
    /// its posts are queued like Yuki's and never flushed here either.
    async fn results(i: &Install, card: &Card) -> Vec<serde_json::Value> {
        posted(i, card, "handoff.result").await
    }

    fn recorded(i: &Install) -> BTreeMap<String, crate::providers::Added> {
        crate::providers::ChatProviders::open(&i.home)
            .of(&vilago_core::HumanId("yuki".into()))
            .unwrap()
    }

    fn handoff_key(i: &Install, handoff: &str) -> PathBuf {
        i.home.join("handoffs").join("keys").join(handoff)
    }

    /// **The whole way round**: the ask, the card in Yuki's one-to-one, his
    /// key sealed and submitted, checked with the provider, recorded, and the
    /// result in the card.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_added_from_the_card_is_checked_recorded_and_answered() {
        let (url, seen) = a_provider(true);
        let i = asked("keycard-round", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        assert!(
            bundle.verifies(),
            "the card Yuki got carries a bundle that verifies"
        );
        let card = the_card(&i, "yuki");
        assert_eq!(card.handoff, bundle.handoff);

        assert!(
            submit(
                &i,
                sealed(&bundle, &a_key()),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![format!("Bearer {KEY}")],
            "checked with the key"
        );
        let r = results(&i, &card).await;
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0]["opened"], true);
        assert_eq!(r[0]["provider"]["ok"], true, "{r:?}");

        assert_eq!(recorded(&i)["openrouter-yuki"].base_url, url);
        // Checked with the provider, so it works (#819), before any turn.
        let yuki = vilago_core::HumanId("yuki".into());
        assert_eq!(
            crate::health::Health::load(&i.home)
                .works(crate::health::Whose::Person(&yuki), "openrouter-yuki"),
            Some(true)
        );
        let key = i.home.join("secrets").join("yuki-openrouter-yuki");
        assert_eq!(std::fs::read_to_string(&key).unwrap().trim(), KEY);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            !handoff_key(&i, &bundle.handoff).exists(),
            "the handoff key outlived its use"
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t.contains("OpenRouter is added for your agents, as \"openrouter-yuki\"")),
            "{said:?}"
        );
    }

    /// A stand-in for OpenAI's key check: `GET /v1/models/gpt-live-1.2`
    /// with `key` gets the model, or a 404 when `sees` is false -- a key whose
    /// project cannot use it -- and anything else a 401. Each request under
    /// `/v1/`, where the harness's requests all go, is recorded as its first
    /// line and bearer token, so a check that asked for something else would
    /// be both refused and seen.
    fn a_models_endpoint(
        key: &'static str,
        sees: bool,
    ) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        models_available(key, sees, sees)
    }

    fn models_available(
        key: &'static str,
        live: bool,
        voice: bool,
    ) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead as _, Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = seen.clone();
        l.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            use std::time::{Duration, Instant};
            let until = Instant::now() + Duration::from_secs(60);
            while Instant::now() < until && Arc::strong_count(&s2) > 1 {
                let (mut s, _) = match l.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let (mut first, mut auth, mut len) = (String::new(), String::new(), 0usize);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_string();
                    if t.is_empty() {
                        break;
                    }
                    let lower = t.to_ascii_lowercase();
                    if first.is_empty() {
                        first = t.split(" HTTP/").next().unwrap_or("").to_string();
                    } else if let Some(v) = lower.strip_prefix("content-length: ") {
                        len = v.parse().unwrap_or(0);
                    } else if lower.starts_with("authorization: ") {
                        auth = t["authorization: ".len()..].to_string();
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                // **Only its own path is recorded.** A port on the test
                // machine is not this test's alone: MEASURED on base,
                // 2026-09-27, this stand-in recorded two `GET /` that no test
                // sends, and `an_openai_key_that_cannot_use_the_realtime_model_is_kept_nowhere`
                // failed on them (as `an_ollama`'s did in #439).
                if !first.starts_with("GET /v1/") && !first.starts_with("POST /v1/") {
                    let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                    continue;
                }
                let ok = matches!(
                    first.as_str(),
                    "GET /v1/models/gpt-realtime-2.1" | "GET /v1/models/gpt-live-1.2"
                ) && auth == format!("Bearer {key}");
                s2.lock().unwrap().push(format!("{first} {auth}"));
                let sees = if first.ends_with("/gpt-live-1.2") {
                    live
                } else {
                    voice
                };
                let (status, reply) = match (ok, sees) {
                    (true, true) if first.ends_with("/gpt-live-1.2") => {
                        ("200 OK", r#"{"id":"gpt-live-1.2","object":"model"}"#)
                    }
                    (true, true) => ("200 OK", r#"{"id":"gpt-realtime-2.1","object":"model"}"#),
                    (true, false) => (
                        "404 Not Found",
                        r#"{"error":{"message":"The project cannot use this model."}}"#,
                    ),
                    _ => (
                        "401 Unauthorized",
                        r#"{"error":{"message":"Incorrect API key provided"}}"#,
                    ),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        (url, seen)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_key_replacement_checks_and_keeps_the_configured_chat_model() {
        let (url, seen) = a_models_endpoint(OPENAI_KEY, true);
        let i = Install::new("call-key-replace", &[("test", &["k1"])]).await;
        reach_providers_at(&i.home, &url);
        let who = vilago_core::HumanId("test".into());
        let k = vilago_core::keycards::provider_kind("openai").unwrap();
        let name = k.name_for(&who);
        let saved = serde_json::from_value(serde_json::json!({
            "kind":"openai-compatible","model":"gpt-live-1.2","base_url":url,"backend":"openai-live"
        }))
        .unwrap();
        crate::providers::ChatProviders::open(&i.home)
            .add(&who, &name, saved, 1)
            .unwrap();
        // **Setup's Replace is this flow again** (#2250): the key saved
        // before is overwritten, not refused as a name already taken.
        let file = i.home.join(crate::providers::key_file(&who, &name));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "sk-proj-the-key-it-replaces").unwrap();
        add_key(&i.home, &who, k, &name, OPENAI_KEY.into())
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap().trim(),
            OPENAI_KEY,
            "the new key is the one kept"
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![format!("GET /v1/models/gpt-live-1.2 Bearer {OPENAI_KEY}")]
        );
        let kept = serde_json::to_value(
            &crate::providers::ChatProviders::open(&i.home)
                .of(&who)
                .unwrap()[&name],
        )
        .unwrap();
        assert_eq!(kept["model"], "gpt-live-1.2");
        assert_eq!(kept["backend"], "openai-live");
    }

    const OPENAI_KEY: &str = "sk-proj-a-key-made-for-this-test-and-nothing-else-000000000000";

    #[tokio::test(flavor = "multi_thread")]
    async fn new_call_key_without_live_checks_voice_and_tells_the_card() {
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            let (url, seen) = models_available(OPENAI_KEY, false, true);
            let i = Install::new("voice-only-key", &[("test", &["k1"])]).await;
            reach_providers_at(&i.home, &url);
            let bundle = request_bundle(&i, "test", "openai", None).await.unwrap();
            let (account, msg) = seat_card(&i, "test");
            let plain = serde_json::json!({
                "secret_type": "provider-key", "provider": "openai", "secret": OPENAI_KEY
            })
            .to_string();
            assert!(submit(&i, sealed(&bundle, &plain), account, MsgId::new(msg)).await);
            let result = results(&i, &card_at(account, msg, "")).await;
            assert_eq!(result.last().unwrap()["provider"]["calls"], "voice");
            let who = vilago_core::HumanId("test".into());
            let store = crate::providers::ChatProviders::open(&i.home);
            let saved = &store.of(&who).unwrap()["openai-test"];
            assert_eq!(saved.model, "gpt-realtime-2.1");
            assert_eq!(saved.backend, None);
            // Replace keeps the saved choice and only probes that model.
            let k = vilago_core::keycards::provider_kind("openai").unwrap();
            add_key(&i.home, &who, k, "openai-test", OPENAI_KEY.into())
                .await
                .unwrap();
            assert_eq!(&store.of(&who).unwrap()["openai-test"], saved);
            assert_eq!(
                *seen.lock().unwrap(),
                vec![
                    format!("GET /v1/models/gpt-live-1.2 Bearer {OPENAI_KEY}"),
                    format!("GET /v1/models/gpt-realtime-2.1 Bearer {OPENAI_KEY}"),
                    format!("GET /v1/models/gpt-realtime-2.1 Bearer {OPENAI_KEY}")
                ]
            );
        })
        .await
        .expect("local call test finished");
    }

    /// **An OpenAI key added from its card answers calls** (#416): the card
    /// opens on OpenAI, the key is checked by listing the models, it is kept
    /// as `openai-yuki` -- not offered to agents to run on -- and a call to
    /// Yuki's agent is answered with it and GPT-Live, where the
    /// install has no `[realtime]`. Sam's agents are not.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_openai_key_added_from_its_card_answers_calls() {
        let (url, seen) = a_models_endpoint(OPENAI_KEY, true);
        let i = Install::new("keycard-openai", &[("yuki", &["k1"]), ("sam", &["s1"])]).await;
        reach_providers_at(&i.home, &url);
        let asked = vilago_tools::Registry::standard()
            .call(
                &ctx_for(&i, "k1", Requester::Owner),
                "add_provider",
                &serde_json::json!({"kind": "openai"}),
            )
            .text()
            .to_string();
        assert!(
            asked.contains("to add OpenAI") && asked.contains("they can call you"),
            "{asked}"
        );
        // **And pictures** (#2219).
        assert!(
            asked.contains("You can make pictures with it too."),
            "{asked}"
        );
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        assert_eq!(opened_flow(&i, "yuki").await, "openai", "the entry point");
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        let plain = serde_json::json!({"secret_type": "provider-key", "provider": "openai", "secret": OPENAI_KEY}).to_string();
        assert!(
            submit(
                &i,
                sealed(&bundle, &plain),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![format!("GET /v1/models/gpt-live-1.2 Bearer {OPENAI_KEY}")],
            "checked by listing the models, with the key"
        );
        let r = results(&i, &card).await;
        assert_eq!(r[0]["provider"]["ok"], true, "{r:?}");
        let kept = &recorded(&i)["openai-yuki"];
        assert_eq!(
            (kept.base_url.as_str(), kept.model.as_str()),
            (url.as_str(), "gpt-live-1.2")
        );
        assert_eq!(kept.backend, Some("openai-live".into()));
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t
                    .contains("OpenAI is added, as \"openai-yuki\": you can call your agents now")),
            "{said:?}"
        );
        // **It draws too** (#2219): Yuki has no OpenRouter key to come first.
        assert!(
            said.iter()
                .any(|t| t.contains("answer with it. They make pictures with it too.")),
            "{said:?}"
        );

        // Not a provider to run on.
        let cfg: config::Config = toml::from_str("[providers]\n").unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let offered = crate::providers::Choices::for_person(&i.home, &cfg, &yuki).unwrap();
        assert!(
            offered.get("openai-yuki", None).is_none(),
            "offered to agents"
        );

        // A call to Yuki's agent is answered with it; to Sam's, not.
        assert_eq!(
            crate::calls::can_take_a_call(&cfg, &i.home, &i.agent("k1").0.key().human)
                .map(|(url, key, model, backend)| (url, key.secret().clone(), model, backend)),
            Ok((
                url.clone(),
                vilago_core::Secret::from(OPENAI_KEY),
                "gpt-live-1.2".to_string(),
                vilago_core::calls::CallBackend::OpenaiLive
            ))
        );
        let sams =
            crate::calls::can_take_a_call(&cfg, &i.home, &vilago_core::HumanId("sam".into()))
                .unwrap_err();
        assert!(sams.contains("[realtime]"), "{sams}");

        // And asked again, the agent is told it is there.
        let again = vilago_tools::Registry::standard()
            .call(
                &ctx_for(&i, "k1", Requester::Owner),
                "add_provider",
                &serde_json::json!({"kind": "openai"}),
            )
            .text()
            .to_string();
        assert!(
            again.contains("already has OpenAI added, as \"openai-yuki\"")
                && again.contains("they can call you now")
                && again.contains("You can make pictures with it too."),
            "{again}"
        );
    }

    /// **A key OpenAI refuses is kept nowhere** (deploy, reviewing #417):
    /// the card is told it was not accepted, nothing is recorded, no key
    /// file is written, and a call still has no key. MEASURED by deploy
    /// before this test: with the check's refusal ignored, 31 tests passed
    /// and a refused key was saved as `openai-yuki`.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_openai_key_openai_refuses_is_kept_nowhere() {
        const REFUSED: &str = "sk-proj-a-key-openai-does-not-know-000000000000000000000000";
        let (url, seen) = a_models_endpoint(OPENAI_KEY, true);
        let i = Install::new("keycard-openai-refused", &[("yuki", &["k1"])]).await;
        reach_providers_at(&i.home, &url);
        vilago_tools::Registry::standard().call(
            &ctx_for(&i, "k1", Requester::Owner),
            "add_provider",
            &serde_json::json!({"kind": "openai"}),
        );
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        let plain = serde_json::json!({"secret_type": "provider-key", "provider": "openai", "secret": REFUSED}).to_string();
        submit(
            &i,
            sealed(&bundle, &plain),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        assert_eq!(
            *seen.lock().unwrap(),
            vec![format!("GET /v1/models/gpt-live-1.2 Bearer {REFUSED}")],
            "checked once, by listing the models"
        );
        let r = results(&i, &card).await;
        assert_eq!(r[0]["provider"]["ok"], false, "{r:?}");
        assert!(
            !recorded(&i).contains_key("openai-yuki"),
            "a refused key was recorded"
        );
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(
            !i.home
                .join(crate::providers::key_file(&yuki, "openai-yuki"))
                .exists(),
            "a refused key was written"
        );
        let cfg: config::Config = toml::from_str("[providers]\n").unwrap();
        assert!(crate::calls::can_take_a_call(&cfg, &i.home, &yuki).is_err());
    }

    /// **A key whose project cannot use either call model is kept nowhere**
    /// (#419): OpenAI accepts the key but does not find the model for it, so
    /// the first call would have failed. Refused at the card instead, and a
    /// call still has no key.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_openai_key_that_cannot_use_the_realtime_model_is_kept_nowhere() {
        let (url, seen) = a_models_endpoint(OPENAI_KEY, false);
        let i = Install::new("keycard-openai-no-model", &[("yuki", &["k1"])]).await;
        reach_providers_at(&i.home, &url);
        vilago_tools::Registry::standard().call(
            &ctx_for(&i, "k1", Requester::Owner),
            "add_provider",
            &serde_json::json!({"kind": "openai"}),
        );
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        let plain = serde_json::json!({"secret_type": "provider-key", "provider": "openai", "secret": OPENAI_KEY}).to_string();
        submit(
            &i,
            sealed(&bundle, &plain),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                format!("GET /v1/models/gpt-live-1.2 Bearer {OPENAI_KEY}"),
                format!("GET /v1/models/gpt-realtime-2.1 Bearer {OPENAI_KEY}")
            ],
            "asked for the model the calls use, with the key"
        );
        let r = results(&i, &card).await;
        assert_eq!(r[0]["provider"]["ok"], false, "{r:?}");
        assert!(
            !recorded(&i).contains_key("openai-yuki"),
            "a key that cannot call was recorded"
        );
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(!i
            .home
            .join(crate::providers::key_file(&yuki, "openai-yuki"))
            .exists());
        let cfg: config::Config = toml::from_str("[providers]\n").unwrap();
        assert!(crate::calls::can_take_a_call(&cfg, &i.home, &yuki).is_err());
    }

    /// **An Ollama Cloud key added from its card runs agents** (#432): the
    /// card opens on Ollama Cloud, the key is checked with one generation,
    /// kept as `ollama-cloud-yuki` at the kind's model, offered to Yuki's agents
    /// to run on, and Yuki is told so.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_ollama_cloud_key_added_from_its_card_runs_agents() {
        const OLLAMA_KEY: &str = "e4f1a9a9a9a9a9a9a9a9a9a9a9a9a9a9a9a9a9a9.b7b7b7b7b7b7b7b7b7b7";
        let (url, seen) = a_provider(true);
        let i = Install::new("keycard-ollama", &[("yuki", &["k1"])]).await;
        reach_providers_at(&i.home, &url);
        let asked = vilago_tools::Registry::standard()
            .call(
                &ctx_for(&i, "k1", Requester::Owner),
                "add_provider",
                &serde_json::json!({"kind": "ollama-cloud"}),
            )
            .text()
            .to_string();
        assert!(asked.contains("to add Ollama Cloud"), "{asked}");
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        assert_eq!(
            opened_flow(&i, "yuki").await,
            "ollama-cloud",
            "the entry point"
        );
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        let plain = serde_json::json!({"secret_type": "provider-key", "provider": "ollama-cloud", "secret": OLLAMA_KEY}).to_string();
        assert!(
            submit(
                &i,
                sealed(&bundle, &plain),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec![format!("Bearer {OLLAMA_KEY}")],
            "checked with the key"
        );
        let r = results(&i, &card).await;
        assert_eq!(r[0]["provider"]["ok"], true, "{r:?}");
        let kept = &recorded(&i)["ollama-cloud-yuki"];
        assert_eq!(
            (kept.base_url.as_str(), kept.model.as_str()),
            (url.as_str(), "glm-5.3-flash")
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t
                    .contains("Ollama Cloud is added for your agents, as \"ollama-cloud-yuki\"")),
            "{said:?}"
        );
        let cfg: config::Config = toml::from_str("[providers]\n").unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let offered = crate::providers::Choices::for_person(&i.home, &cfg, &yuki).unwrap();
        assert!(
            offered.get("ollama-cloud-yuki", None).is_some(),
            "not offered to agents"
        );
    }

    /// A stand-in for an Ollama a person runs, at an address with a path of
    /// its own: `GET <path>/api/tags` lists `models`, and anything else is a
    /// 404. Each request under that path is recorded as its method and the
    /// rest of the path, and `+auth` when it carried an `Authorization`
    /// header -- which an Ollama added by its address is never sent.
    ///
    /// **Only under its own path**, because a port on the test machine is
    /// not this test's alone. MEASURED on base, 2026-09-27: in the full
    /// gate, a stand-in bound to 127.0.0.1:0 recorded two `GET /` that
    /// nothing in these tests sends, and two tests failed on them.
    fn an_ollama(models: &'static [&'static str]) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        an_ollama_chatting(models, None)
    }

    /// [`an_ollama`], answering `POST /v1/chat/completions` as `chat` says:
    /// `Some(true)` with a streamed "OK", `Some(false)` with the 401 a server
    /// not signed in to ollama.com gives a `:cloud` model, `None` with a 404.
    fn an_ollama_chatting(
        models: &'static [&'static str],
        chat: Option<bool>,
    ) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead as _, Read as _, Write as _};
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = format!(
            "/ollama-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}{path}", l.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let (mut first, mut auth, mut len) = (String::new(), false, 0usize);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_string();
                    if t.is_empty() {
                        break;
                    }
                    let low = t.to_ascii_lowercase();
                    if first.is_empty() {
                        first = t.split(" HTTP/").next().unwrap_or("").to_string();
                    } else if low.starts_with("authorization:") {
                        auth = true;
                    } else if let Some(n) = low.strip_prefix("content-length:") {
                        len = n.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                let (method, target) = first.split_once(' ').unwrap_or((&first, ""));
                let Some(rest) = target.strip_prefix(path.as_str()) else {
                    let _ = write!(
                        s,
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    continue;
                };
                let first = format!("{method} {rest}");
                s2.lock()
                    .unwrap()
                    .push(format!("{first}{}", if auth { " +auth" } else { "" }));
                let (status, kind, reply) = match (first.as_str(), chat) {
                    ("GET /api/tags", _) => {
                        let list: Vec<_> = models
                            .iter()
                            .map(|m| serde_json::json!({"name": m, "size": 1}))
                            .collect();
                        (
                            "200 OK",
                            "application/json",
                            serde_json::json!({ "models": list }).to_string(),
                        )
                    }
                    ("POST /v1/chat/completions", Some(true)) => (
                        "200 OK",
                        "text/event-stream",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n"
                            .to_string(),
                    ),
                    ("POST /v1/chat/completions", Some(false)) => (
                        "401 Unauthorized",
                        "application/json",
                        r#"{"error":"unauthorized"}"#.to_string(),
                    ),
                    _ => ("404 Not Found", "text/plain", "404 page not found".to_string()),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        (address, seen)
    }

    /// Everything of `kind` the harness posted into the card.
    async fn posted(i: &Install, card: &Card, kind: &str) -> Vec<serde_json::Value> {
        let raw = i.accounts[&card.account]
            .get_webxdc_status_updates(
                MsgId::new(card.msg),
                deltachat::webxdc::StatusUpdateSerial::new(0),
            )
            .await
            .unwrap();
        serde_json::from_str::<Vec<serde_json::Value>>(&raw)
            .unwrap()
            .into_iter()
            .map(|u| crate::cards::unsigned(u["payload"].clone()))
            .filter(|p| p["kind"] == kind)
            .collect()
    }

    /// The card asking for the models at `typed`, arriving and handled.
    async fn asks_for_models(i: &Install, card: &Card, handoff: &str, typed: &str) {
        let ask = serde_json::json!({"v": 1, "kind": "keycard.list_models", "handoff": handoff,
            "address": typed});
        assert!(submit(i, ask, card.account, MsgId::new(card.msg)).await);
    }

    /// A home where Yuki (w9, a name no other test uses) has asked for the
    /// card to add his own Ollama, and it has reached him.
    async fn asked_for_own_ollama(tag: &str) -> (Install, ChatId, Bundle, Card) {
        let i = Install::new(tag, &[("yuki", &["w9"])]).await;
        let asked = vilago_tools::Registry::standard()
            .call(
                &ctx_for(&i, "w9", Requester::Owner),
                "add_provider",
                &serde_json::json!({"kind": "ollama"}),
            )
            .text()
            .to_string();
        assert!(asked.contains("to add their own Ollama"), "{asked}");
        assert!(
            asked.contains("type where their Ollama is running"),
            "{asked}"
        );
        let dm = i.one_to_one("yuki", "w9").await;
        cards_sent(&i).await;
        assert_eq!(opened_flow(&i, "yuki").await, "ollama", "the entry point");
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        (i, dm, bundle, card)
    }

    /// **Yuki's own Ollama, added by its address** (#437, Yuki 2026-09-27: "we
    /// should allow BOTH remote keys and local ollama"). The card asks for
    /// its models with what he typed; the harness asks that address, with no
    /// key, and posts them back; he picks one, and the card seals the address
    /// and the model. It is kept as `ollama-yuki` at `<address>/v1`, with no
    /// key file, offered to his agents, and he is told which model.
    #[tokio::test(flavor = "multi_thread")]
    async fn your_own_ollama_is_added_from_its_card_by_address() {
        let (address, seen) = an_ollama(&["qwen3:4b", "gemma4:4b"]);
        let (i, dm, bundle, card) = asked_for_own_ollama("keycard-own-ollama").await;

        // Typed without its scheme, and with the `/v1` a pasted address has.
        let typed = format!(" {}/v1 ", address.trim_start_matches("http://"));
        asks_for_models(&i, &card, &bundle.handoff, &typed).await;
        let listed = posted(&i, &card, "keycard.models").await;
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0]["handoff"], bundle.handoff.as_str());
        assert_eq!(listed[0]["address"], address.as_str());
        assert_eq!(
            listed[0]["models"],
            serde_json::json!(["qwen3:4b", "gemma4:4b"])
        );

        let plain = serde_json::json!({"secret_type": "provider-address", "provider": "ollama",
            "secret": address, "model": "gemma4:4b"})
        .to_string();
        assert!(
            submit(
                &i,
                sealed(&bundle, &plain),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        let r = results(&i, &card).await;
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0]["provider"]["ok"], true, "{r:?}");
        assert_eq!(
            *seen.lock().unwrap(),
            vec!["GET /api/tags", "GET /api/tags"],
            "listed for the card, listed again to check the model -- never with a key"
        );

        let kept = &recorded(&i)["ollama-yuki"];
        assert_eq!(
            (kept.base_url.as_str(), kept.model.as_str(), kept.keyless),
            (format!("{address}/v1").as_str(), "gemma4:4b", true)
        );
        assert!(
            !i.home.join("secrets").join("yuki-ollama-yuki").exists(),
            "a key file was written for a provider with no key"
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter().any(|t| t.contains(
                "Your Ollama is added for your agents, as \"ollama-yuki\", with gemma4:4b"
            )),
            "{said:?}"
        );
        let cfg: config::Config = toml::from_str("[providers]\n").unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let offered = crate::providers::Choices::for_person(&i.home, &cfg, &yuki).unwrap();
        let chosen = offered
            .get("ollama-yuki", None)
            .expect("not offered to agents");
        assert_eq!(
            chosen.provider.api_key(&chosen.base).unwrap(),
            None,
            "an agent on it would need a key file that is not there"
        );
    }

    /// **A model the server does not list is not added** -- whatever the
    /// card sealed -- and the card is told.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_model_your_ollama_does_not_list_is_not_added() {
        let (address, _) = an_ollama(&["qwen3:4b"]);
        let (i, _, bundle, card) = asked_for_own_ollama("keycard-own-ollama-nomodel").await;
        let plain = serde_json::json!({"secret_type": "provider-address", "provider": "ollama",
            "secret": address, "model": "llama9:1b"})
        .to_string();
        submit(
            &i,
            sealed(&bundle, &plain),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let r = results(&i, &card).await;
        assert_eq!(r[0]["provider"]["ok"], false, "{r:?}");
        assert_eq!(
            r[0]["provider"]["reason"], "the server did not list that model, or could not run it",
            "{r:?}"
        );
        assert!(recorded(&i).is_empty(), "a model it does not have was kept");
    }

    /// **A `:cloud` model is added only if it answers** (#591): the server
    /// lists one before it is signed in to ollama.com, so for one the listing
    /// is followed by a single generation, keyless. The control is the same
    /// model on a server that answers.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cloud_model_your_ollama_lists_but_cannot_run_is_not_added() {
        for (answers, tag) in [(false, "cannot"), (true, "can")] {
            let (address, seen) = an_ollama_chatting(&["glm-5.3-flash:cloud"], Some(answers));
            let (i, _, bundle, card) =
                asked_for_own_ollama(&format!("keycard-own-ollama-cloud-{tag}")).await;
            let plain = serde_json::json!({"secret_type": "provider-address", "provider": "ollama",
                "secret": address, "model": "glm-5.3-flash:cloud"})
            .to_string();
            submit(
                &i,
                sealed(&bundle, &plain),
                card.account,
                MsgId::new(card.msg),
            )
            .await;
            let r = results(&i, &card).await;
            assert_eq!(r[0]["provider"]["ok"], answers, "{tag}: {r:?}");
            assert_eq!(recorded(&i).contains_key("ollama-yuki"), answers, "{tag}");
            assert_eq!(
                *seen.lock().unwrap(),
                vec!["GET /api/tags", "POST /v1/chat/completions"],
                "{tag}: listed, then asked once, with no key"
            );
        }
    }

    /// **The address sealed is made one again when it is kept**: the card
    /// sends back what the listing answered, but nothing trusts the card for
    /// that, so an address as typed -- no scheme, a trailing `/v1/` -- is
    /// kept as the listing would have written it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_sealed_address_is_made_one_again_when_kept() {
        let (address, _) = an_ollama(&["qwen3:4b"]);
        let (i, _, bundle, card) = asked_for_own_ollama("keycard-own-ollama-typed").await;
        let typed = format!("{}/v1/", address.trim_start_matches("http://"));
        let plain = serde_json::json!({"secret_type": "provider-address", "provider": "ollama",
            "secret": typed, "model": "qwen3:4b"})
        .to_string();
        submit(
            &i,
            sealed(&bundle, &plain),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        assert_eq!(results(&i, &card).await[0]["provider"]["ok"], true);
        assert_eq!(
            recorded(&i)["ollama-yuki"].base_url,
            format!("{address}/v1")
        );
    }

    /// **An address that cannot be reached is answered with why**, and one
    /// that is not an address is answered without anything being asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_ollama_that_cannot_be_listed_is_answered_with_why() {
        let (i, _, bundle, card) = asked_for_own_ollama("keycard-own-ollama-unreached").await;
        // Port 1: nothing listens there, and it is never handed out for a
        // listener bound to port 0, as a port bound and then dropped can be
        // -- to another test's stand-in, running at the same time.
        let closed = "127.0.0.1:1";
        asks_for_models(&i, &card, &bundle.handoff, &format!("http://{closed}")).await;
        asks_for_models(&i, &card, &bundle.handoff, "ftp://box:11434").await;
        let listed = posted(&i, &card, "keycard.models").await;
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert_eq!(listed[0]["address"], format!("http://{closed}").as_str());
        assert!(
            listed[0]["error"].as_str().is_some_and(|e| !e.is_empty()),
            "{listed:?}"
        );
        assert!(listed[0].get("models").is_none(), "{listed:?}");
        assert!(
            listed[1]["error"]
                .as_str()
                .is_some_and(|e| e.contains("http:// or https://")),
            "{listed:?}"
        );
    }

    /// **Only a card that asks for an address gets models listed**, and only
    /// for its own handoff: the harness asks whatever address it is sent, so
    /// an OpenRouter card, or an ask naming another handoff, sends nothing
    /// anywhere and gets no answer.
    #[tokio::test(flavor = "multi_thread")]
    async fn models_are_listed_only_for_a_card_that_takes_an_address() {
        let (address, seen) = an_ollama(&["qwen3:4b"]);
        let (url, _) = a_provider(true);
        let i = asked("keycard-list-openrouter", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        asks_for_models(&i, &card, &card.handoff, &address).await;
        assert!(posted(&i, &card, "keycard.models").await.is_empty());

        let (i, _, _, card) = asked_for_own_ollama("keycard-list-other-handoff").await;
        asks_for_models(&i, &card, "ffeeddccbbaa99887766554433221100", &address).await;
        assert!(posted(&i, &card, "keycard.models").await.is_empty());
        assert!(
            seen.lock().unwrap().is_empty(),
            "{:?}",
            seen.lock().unwrap()
        );
    }

    /// **A stand-in Bluesky for Yuki's account** (#892): `yuki.bsky.social`
    /// logs in with any of `passwords`, at the stand-in's own PDS, and its
    /// chat answers `dms`. The home logs in to it, not to Bluesky.
    fn stand_in_bluesky(
        i: &Install,
        dms: u16,
        passwords: &'static [&'static str],
    ) -> vilago_core::bluesky::fake::Fake {
        const DID: &str = "did:plc:yuki1";
        let f = vilago_core::bluesky::fake::Fake::new();
        let url = f.url.clone();
        let f = f.start(move |method, path, body| {
            if path == "/xrpc/com.atproto.identity.resolveHandle?handle=yuki.bsky.social" {
                (200, format!(r#"{{"did":"{DID}"}}"#))
            } else if path.starts_with("/xrpc/com.atproto.identity.resolveHandle") {
                (400, r#"{"error":"InvalidRequest","message":"Unable to resolve handle"}"#.into())
            } else if path == format!("/plc/{DID}") {
                (
                    200,
                    format!(
                        r##"{{"service":[{{"id":"#atproto_pds","type":"AtprotoPersonalDataServer","serviceEndpoint":"{url}"}}]}}"##
                    ),
                )
            } else if method == "POST" && path == "/xrpc/com.atproto.server.createSession" {
                if passwords.iter().any(|p| body.contains(p)) {
                    (
                        200,
                        format!(
                            r#"{{"did":"{DID}","handle":"yuki.bsky.social","accessJwt":"ACCESS-TOKEN","refreshJwt":"REFRESH-TOKEN"}}"#
                        ),
                    )
                } else {
                    (401, r#"{"error":"AuthenticationRequired","message":"Invalid identifier or password"}"#.into())
                }
            } else if path == "/xrpc/chat.bsky.convo.listConvos?limit=1" {
                if dms == 200 {
                    (200, r#"{"convos":[]}"#.into())
                } else {
                    (dms, r#"{"error":"InvalidToken","message":"Bad token scope"}"#.into())
                }
            } else {
                (404, r#"{"error":"NotFound"}"#.into())
            }
        });
        crate::bluesky::stand_ins(&i.home)
            .bluesky
            .lock()
            .unwrap()
            .insert(
                i.home.clone(),
                vilago_core::bluesky::Client::stand_in(&f.url, std::time::Duration::from_secs(5)),
            );
        f
    }

    /// A home where Yuki (g7) opened Bluesky's Setup on his seat card, with a
    /// stand-in Bluesky behind it: its chat answering `dms`.
    async fn asked_for_bluesky(
        tag: &str,
        dms: u16,
    ) -> (
        Install,
        ChatId,
        Bundle,
        Card,
        vilago_core::bluesky::fake::Fake,
    ) {
        let i = Install::new(tag, &[("yuki", &["g7"])]).await;
        a_config(&i);
        let f = stand_in_bluesky(&i, dms, &["abcd-efgh-ijkl-mn12", "wxyz-wxyz-wxyz-wx34"]);
        let dm = i.one_to_one("yuki", "g7").await;
        let bundle = request_bundle(&i, "yuki", "bluesky", None)
            .await
            .expect("a bundle was posted");
        let card = the_card(&i, "yuki");
        (i, dm, bundle, card, f)
    }

    /// A `config.toml` with one provider, which no test here asks: the
    /// Agents and Setup tabs' facts need one to be built.
    fn a_config(i: &Install) {
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.plain]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
    }

    /// **A Ponto key, pasted on Yuki's seat card** (step 5): opened, checked
    /// by the way out's stand-in, kept for the catalog entry sealed beside
    /// it, and said on the card and in the chat, never with the key. A key
    /// the service refuses keeps nothing and the card says why.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_ponto_key_from_the_seat_card_is_checked_kept_and_said() {
        let i = Install::new("keycard-ponto", &[("yuki", &["g7"])]).await;
        a_config(&i);
        let f: crate::ponto_setup::StandIn = |d, s| match s.expose() {
            "refused-0123" => anyhow::bail!("401 Unauthorized"),
            _ => Ok(d.test.as_ref().map(|_| "yuki".to_string())),
        };
        crate::ponto_setup::stand_ins(&i.home)
            .check
            .lock()
            .unwrap()
            .insert(i.home.clone(), f);
        let dm = i.one_to_one("yuki", "g7").await;
        let key = "ghp_do-not-print-me-0123456789";
        let plain = |secret: &str, catalog: &str| {
            serde_json::json!({"secret_type": "ponto-token", "provider": "ponto",
                "secret": secret, "ponto": {"catalog": catalog}})
            .to_string()
        };
        let bundle = request_bundle(&i, "yuki", crate::ponto_setup::FLOW, None)
            .await
            .expect("a bundle was posted");
        let card = the_card(&i, "yuki");
        // Answered either way: the result says whether it was kept.
        assert!(
            submit(
                &i,
                sealed(&bundle, &plain("refused-0123", "linear")),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        let r = results(&i, &card).await;
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0]["provider"]["ok"], false, "{r:?}");
        assert_eq!(
            r[0]["provider"]["reason"],
            "Linear didn't take the key: 401 Unauthorized"
        );

        let bundle = request_bundle(&i, "yuki", crate::ponto_setup::FLOW, None)
            .await
            .expect("a second bundle was posted");
        assert!(
            submit(
                &i,
                sealed(&bundle, &plain(key, "github")),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        let r = results(&i, &card).await;
        assert_eq!(r.len(), 2, "{r:?}");
        assert_eq!(r[1]["provider"]["ok"], true, "{r:?}");
        assert_eq!(
            r[1]["provider"]["note"],
            "GitHub is connected, signed in as yuki."
        );
        assert_eq!(r[1]["provider"]["id"], "github", "the id Rules names it by");
        // **The wire format's `ponto_kept`**, key for key.
        let doc = include_str!("../../../docs/handoff-wire-format.md");
        let kept: serde_json::Value = serde_json::from_str(
            doc.split("```json example=ponto_kept\n")
                .nth(1)
                .unwrap()
                .split("```")
                .next()
                .unwrap(),
        )
        .unwrap();
        let keys = |v: &serde_json::Value| -> Vec<String> {
            let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        assert_eq!(keys(&r[1]), keys(&kept));
        assert_eq!(keys(&r[1]["provider"]), keys(&kept["provider"]));
        let yuki = vilago_core::HumanId("yuki".into());
        let linked = vilago_core::ponto::load(&capabilities_config_dir(&i.home, &yuki)).connections;
        assert_eq!(linked.len(), 1, "only the key that passed");
        assert_eq!(linked[0].secret.expose(), key);
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t.starts_with("GitHub is connected, signed in as yuki.")),
            "{said:?}"
        );
        let shown = format!("{r:?} {said:?}");
        assert!(!shown.contains(key), "{shown}");
    }

    fn bluesky_plain(account: &str, secret: &str) -> String {
        serde_json::json!({"secret_type": "bluesky-app-password", "provider": "bluesky",
            "secret": secret, "account": account})
        .to_string()
    }

    /// **Bluesky, set up in the Tasks app and checked by logging in** (#892):
    /// the handle as typed and the app password as pasted are taken in
    /// Bluesky's own shapes; the account, the password and the session's
    /// refresh token are kept 0600; the card is told who is connected, and
    /// Yuki too -- and neither the result nor the chat carries the password
    /// or a token.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_bluesky_login_that_works_is_kept_and_said() {
        let (i, dm, bundle, card, _f) = asked_for_bluesky("keycard-bluesky", 200).await;
        assert!(
            submit(
                &i,
                sealed(
                    &bundle,
                    &bluesky_plain(" @Yuki.bsky.social ", "ABCD-efgh-ijkl-mn12")
                ),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        let r = results(&i, &card).await;
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0]["provider"]["ok"], true, "{r:?}");
        assert_eq!(
            r[0]["provider"]["note"],
            "Connected as @yuki.bsky.social — direct messages: allowed"
        );
        let yuki = vilago_core::HumanId("yuki".into());
        // In the account's own directory (#985).
        let dir = crate::connections::dir_of(
            &i.home,
            &yuki,
            crate::connections::Service::Bluesky,
            "did:plc:yuki1",
        );
        let files = [
            crate::connections::ACCOUNT,
            crate::connections::APP_PASSWORD,
            crate::connections::SESSION,
        ];
        for f in files {
            assert_eq!(mode_of(&dir.join(f)), 0o600, "{f}");
        }
        let account: vilago_core::bluesky::Account = serde_json::from_str(
            &std::fs::read_to_string(dir.join(crate::connections::ACCOUNT)).unwrap(),
        )
        .unwrap();
        assert_eq!(account.handle, "yuki.bsky.social");
        assert_eq!(account.did, "did:plc:yuki1");
        assert!(account.dms);
        assert_eq!(
            std::fs::read_to_string(dir.join(crate::connections::APP_PASSWORD))
                .unwrap()
                .trim(),
            "abcd-efgh-ijkl-mn12"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(crate::connections::SESSION))
                .unwrap()
                .trim(),
            "REFRESH-TOKEN"
        );
        // And the old pair, a copy of main for an older build (#985 §4),
        // with no session: that build logs in again.
        let old = capabilities_config_dir(&i.home, &yuki);
        for f in [
            crate::connections::BLUESKY_ACCOUNT_FILE,
            crate::connections::BLUESKY_APP_PASSWORD_FILE,
        ] {
            assert_eq!(mode_of(&old.join(f)), 0o600, "{f}");
        }
        assert!(!old.join(crate::connections::BLUESKY_SESSION_FILE).exists());
        assert!(is_set_up(&i.home, &yuki, "bluesky"));
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter().any(|t| t
                == "Bluesky is connected as @yuki.bsky.social. The harness keeps your app \
                    password; your agents never see it."),
            "{said:?}"
        );
        let shown = format!("{r:?} {said:?}");
        for secret in ["abcd-efgh-ijkl-mn12", "ACCESS-TOKEN", "REFRESH-TOKEN"] {
            assert!(
                !shown.to_lowercase().contains(&secret.to_lowercase()),
                "{secret} in {shown}"
            );
        }
    }

    /// **An app password without DM access is kept, and says so** (#892):
    /// connected, with how to let the agents read DMs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_bluesky_app_password_without_dms_is_kept_and_says_so() {
        let (i, dm, bundle, card, _f) = asked_for_bluesky("keycard-bluesky-nodms", 401).await;
        submit(
            &i,
            sealed(
                &bundle,
                &bluesky_plain("yuki.bsky.social", "abcd-efgh-ijkl-mn12"),
            ),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let r = results(&i, &card).await;
        assert_eq!(
            r[0]["provider"]["note"],
            "Connected as @yuki.bsky.social — direct messages: not allowed. To allow them, make \
             a new app password with direct messages ticked, and ask one of your agents to set \
             Bluesky up again."
        );
        let dir = capabilities_config_dir(&i.home, &vilago_core::HumanId("yuki".into()));
        let account: vilago_core::bluesky::Account = serde_json::from_str(
            &std::fs::read_to_string(dir.join(crate::connections::BLUESKY_ACCOUNT_FILE)).unwrap(),
        )
        .unwrap();
        assert!(!account.dms);
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter().any(|t| t
                == "Bluesky is connected as @yuki.bsky.social. The harness keeps your app \
                    password; your agents never see it. Direct messages aren't allowed by this \
                    app password: to let your agents read them, make a new app password with \
                    direct messages ticked, and ask me to set Bluesky up again."),
            "{said:?}"
        );
    }

    /// **A login Bluesky refuses keeps nothing, and the card says why**
    /// (#892), in Bluesky's terms; so does a handle it does not know.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_bluesky_login_refused_keeps_nothing_and_says_why() {
        for (account, secret, why, tag) in [
            (
                "yuki.bsky.social",
                "zzzz-zzzz-zzzz-zzz9",
                vilago_core::bluesky::LoginError::WrongPassword.said(),
                "wrong",
            ),
            (
                "nobody.bsky.social",
                "abcd-efgh-ijkl-mn12",
                vilago_core::bluesky::LoginError::UnknownHandle.said(),
                "unknown",
            ),
        ] {
            let (i, _, bundle, card, _f) =
                asked_for_bluesky(&format!("keycard-bluesky-{tag}"), 200).await;
            submit(
                &i,
                sealed(&bundle, &bluesky_plain(account, secret)),
                card.account,
                MsgId::new(card.msg),
            )
            .await;
            let r = results(&i, &card).await;
            assert_eq!(r[0]["provider"]["ok"], false, "{tag}: {r:?}");
            assert_eq!(r[0]["provider"]["reason"], why.as_str(), "{tag}");
            let dir = capabilities_config_dir(&i.home, &vilago_core::HumanId("yuki".into()));
            for f in [
                crate::connections::BLUESKY_ACCOUNT_FILE,
                crate::connections::BLUESKY_APP_PASSWORD_FILE,
                crate::connections::BLUESKY_SESSION_FILE,
            ] {
                assert!(!dir.join(f).exists(), "{tag}: {f} was kept");
            }
        }
    }

    /// **The seat's facts carry Bluesky while it is connected** (#892), by
    /// its handle and whether DMs are allowed, so Setup's Connections row can
    /// say so.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_seat_facts_carry_bluesky_while_it_is_connected() {
        let (i, _, bundle, card, _f) = asked_for_bluesky("keycard-bluesky-facts", 401).await;
        let seat = i.agent("g7").0.key();
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let f = crate::agentcard::seat_facts(&i.home, &cfg, &i.st, &seat, &i.agent("g7").1)
            .await
            .unwrap();
        assert_eq!(f["connections"], serde_json::json!([]));
        submit(
            &i,
            sealed(
                &bundle,
                &bluesky_plain("yuki.bsky.social", "abcd-efgh-ijkl-mn12"),
            ),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let f = crate::agentcard::seat_facts(&i.home, &cfg, &i.st, &seat, &i.agent("g7").1)
            .await
            .unwrap();
        assert_eq!(
            f["connections"],
            serde_json::json!([{"kind": "bluesky", "account": "@yuki.bsky.social",
                "id": "did:plc:yuki1", "main": true, "dms": false}])
        );
    }

    /// **Disconnecting forgets the images kept for posts** (#892 PR 3b's
    /// final review): the person's photos go with the last connection -- a
    /// post waiting from another account still needs its own (#985).
    #[test]
    fn disconnecting_bluesky_forgets_the_images_it_kept() {
        let home = vilago_core::test_support::scratch("forget-images");
        let yuki = vilago_core::HumanId("yuki".into());
        let link = |handle: &str, did: &str| {
            crate::connections::link_bluesky(
                &home,
                &yuki,
                &vilago_core::bluesky::Account {
                    handle: handle.into(),
                    did: did.into(),
                    pds: "https://pds.example".into(),
                    dms: true,
                },
                &vilago_core::Secret::from("abcd-efgh-ijkl-mn12"),
                &vilago_core::Secret::from("REFRESH-1"),
            )
            .unwrap()
        };
        let (first, second) = (
            link("yuki.bsky.social", "did:plc:yuki1"),
            link("studio.bsky.social", "did:plc:yuki2"),
        );
        let dir = crate::config::Config::person_dir(&home, "yuki").join("bluesky-media");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.jpg"), b"a photo").unwrap();
        assert!(super::forget_bluesky(&home, &yuki, &first).unwrap());
        assert!(
            dir.join("a.jpg").exists(),
            "another account's post needs it"
        );
        assert!(super::forget_bluesky(&home, &yuki, &second).unwrap());
        assert!(!dir.exists(), "its kept images remain");
    }

    /// **A kept image that cannot be deleted does not undo a disconnect**
    /// (#985 review A-M3): the account is unlinked by then, so the card must
    /// hear that it is, and Yuki get his task to revoke the app password --
    /// the images are said in the log.
    #[test]
    fn a_kept_image_that_cannot_be_deleted_does_not_undo_a_disconnect() {
        use std::os::unix::fs::PermissionsExt as _;
        let home = vilago_core::test_support::scratch("forget-images-stuck");
        let yuki = vilago_core::HumanId("yuki".into());
        let only = crate::connections::link_bluesky(
            &home,
            &yuki,
            &vilago_core::bluesky::Account {
                handle: "yuki.bsky.social".into(),
                did: "did:plc:yuki1".into(),
                pds: "https://pds.example".into(),
                dms: true,
            },
            &vilago_core::Secret::from("abcd-efgh-ijkl-mn12"),
            &vilago_core::Secret::from("REFRESH-1"),
        )
        .unwrap();
        let dir = crate::config::Config::person_dir(&home, "yuki").join("bluesky-media");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.jpg"), b"a photo").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let forgot = super::forget_bluesky(&home, &yuki, &only);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(forgot.expect("the disconnect stands"), "it was linked");
        assert!(
            crate::connections::linked(&home, &yuki, crate::connections::Service::Bluesky)
                .is_empty()
        );
    }

    fn disconnect_bluesky() -> serde_json::Value {
        serde_json::json!({"v": 1, "kind": "connection.disconnect", "request": "d1",
            "connection": "bluesky"})
    }

    /// **Disconnect, from Yuki's own seat, forgets Bluesky** (#892, #985): its
    /// files are deleted, the card is answered with nothing to say, Yuki is
    /// left a task to revoke the app password at Bluesky, and the facts it is
    /// sent then carry no connection. The Board of before #985 names no
    /// account: with one linked, that is the one.
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnecting_bluesky_from_yukis_seat_forgets_it_and_answers() {
        let (i, _, bundle, card, _f) = asked_for_bluesky("keycard-bluesky-disconnect", 200).await;
        submit(
            &i,
            sealed(
                &bundle,
                &bluesky_plain("yuki.bsky.social", "abcd-efgh-ijkl-mn12"),
            ),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(is_set_up(&i.home, &yuki, "bluesky"));
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(&i, account, msg, disconnect_bluesky()).await;
        let dir = capabilities_config_dir(&i.home, &yuki);
        for f in [
            crate::connections::BLUESKY_ACCOUNT_FILE,
            crate::connections::BLUESKY_APP_PASSWORD_FILE,
            crate::connections::BLUESKY_SESSION_FILE,
        ] {
            assert!(!dir.join(f).exists(), "{f} was kept");
        }
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0]["request"], "d1");
        assert_eq!(said[0]["ok"], true);
        assert_eq!(said[0]["said"], "", "nothing is said after a disconnect");
        let rows = yukis_own_rows(&i);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            rows[0].title.as_deref(),
            Some("Revoke the app password for @yuki.bsky.social")
        );
        assert_eq!(rows[0].pointer.0, crate::connections::BLUESKY_APP_PASSWORDS);
        let facts =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "agentconfig.facts")
                .await;
        assert_eq!(
            facts.last().map(|f| f["connections"].clone()),
            Some(serde_json::json!([])),
            "the row still shows it"
        );
    }

    /// **Gmail & Calendar shows linked, and Disconnect forgets it** (#984):
    /// set up from Yuki's seat, the facts carry it by its address; disconnected
    /// from his own one-to-one, everything kept for it is deleted -- the
    /// address, the app password, the calendar sync's config, status and
    /// synced calendars, and the mail reader's and sender's state -- the card
    /// is answered with the reminder to revoke the app password, and the
    /// facts that follow carry no connection.
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnecting_gmail_from_yukis_seat_forgets_it_and_answers() {
        let (i, _dm, bundle, card) = asked_for_gmail("keycard-gmail-disconnect").await;
        let plain = serde_json::json!({"secret_type": "google-app-password", "provider": "gmail",
            "secret": "abcd efgh ijkl mnop", "account": "yuki@gmail.com"})
        .to_string();
        assert!(
            submit(
                &i,
                sealed(&bundle, &plain),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(is_set_up(&i.home, &yuki, "gmail"));
        let (account, msg) = seat_card(&i, "yuki");
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let f = crate::agentcard::seat_facts(
            &i.home,
            &cfg,
            &i.st,
            &i.agent("g7").0.key(),
            &i.agent("g7").1,
        )
        .await
        .unwrap();
        assert_eq!(
            f["connections"],
            serde_json::json!([{"kind": "gmail", "account": "yuki@gmail.com",
                "id": "yuki@gmail.com", "main": true}]),
            "linked, by its address"
        );
        // What the mail and calendar tools kept for Yuki besides: in the
        // account's own directory and its own calendar folder (#985).
        let dir = capabilities_config_dir(&i.home, &yuki);
        let mine = crate::connections::main_of(&i.home, &yuki, crate::connections::Service::Google)
            .unwrap()
            .dir;
        let cal = crate::config::Config::capabilities_calendar_dir(&i.home, &yuki.0);
        std::fs::write(mine.join("mail-since"), "2026-10-01").unwrap();
        std::fs::write(mine.join("calendar-synced-at"), "1").unwrap();
        std::fs::write(mine.join("vdirsyncer.conf"), "[general]").unwrap();
        std::fs::create_dir_all(mine.join("vdirsyncer-status")).unwrap();
        std::fs::create_dir_all(dir.join("mxr-send")).unwrap();
        std::fs::create_dir_all(cal.join("yuki@gmail.com").join("primary")).unwrap();
        std::fs::write(
            cal.join("yuki@gmail.com").join("primary").join("e.ics"),
            "BEGIN:VCALENDAR",
        )
        .unwrap();
        // And Amy's, which Yuki's disconnect leaves alone.
        let amy = vilago_core::HumanId("amy".into());
        let amys =
            crate::connections::link_google(&i.home, &amy, "amy@gmail.com", "abcdefghijklmnop")
                .unwrap();
        let amy_cal = crate::config::Config::capabilities_calendar_dir(&i.home, &amy.0);
        std::fs::create_dir_all(amy_cal.join("amy@gmail.com").join("primary")).unwrap();
        for f in ["mail-since", "vdirsyncer.conf"] {
            std::fs::write(amys.dir.join(f), "amy's").unwrap();
        }
        std::fs::write(
            amy_cal.join("amy@gmail.com").join("primary").join("e.ics"),
            "BEGIN:VCALENDAR",
        )
        .unwrap();

        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "connection.disconnect", "request": "g1",
                "connection": "gmail"}),
        )
        .await;
        for f in [
            crate::connections::GOOGLE_ACCOUNT_FILE,
            crate::connections::GOOGLE_APP_PASSWORD_FILE,
            "mxr-send",
        ] {
            assert!(!dir.join(f).exists(), "{f} was kept");
        }
        assert!(!mine.exists(), "the account's own directory was kept");
        assert!(!cal.exists(), "the synced calendars were kept");
        assert!(!is_set_up(&i.home, &yuki, "gmail"));
        for f in [
            crate::connections::APP_PASSWORD,
            "mail-since",
            "vdirsyncer.conf",
        ] {
            assert!(amys.dir.join(f).exists(), "Amy's {f} went with Yuki's");
        }
        assert!(
            amy_cal
                .join("amy@gmail.com")
                .join("primary")
                .join("e.ics")
                .exists(),
            "Amy's calendar went"
        );
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0]["request"], "g1");
        assert_eq!(said[0]["ok"], true);
        assert_eq!(said[0]["said"], "", "nothing is said after a disconnect");
        assert_eq!(yukis_own_rows(&i).len(), 1, "one task to revoke it");
        let facts =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "agentconfig.facts")
                .await;
        assert_eq!(
            facts.last().map(|f| f["connections"].clone()),
            Some(serde_json::json!([])),
            "the row still shows it"
        );
    }

    // ---- Several accounts (#985) --------------------------------------------

    fn gmail_plain(account: &str, secret: &str) -> String {
        serde_json::json!({"secret_type": "google-app-password", "provider": "gmail",
            "secret": secret, "account": account})
        .to_string()
    }

    /// **Yuki links a Gmail account through Setup**: the flow's bundle, the
    /// sealed address and app password, handled on his seat card.
    async fn link_gmail(i: &Install, account: &str, secret: &str) {
        let bundle = request_bundle(i, "yuki", "gmail", None)
            .await
            .expect("a bundle was posted");
        let card = the_card(i, "yuki");
        assert!(
            submit(
                i,
                sealed(&bundle, &gmail_plain(account, secret)),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
    }

    /// A home where Yuki linked yuki@gmail.com and then yuki@work.example, each
    /// through Setup.
    async fn yuki_with_two_gmails(tag: &str) -> Install {
        let (i, _dm, bundle, card) = asked_for_gmail(tag).await;
        a_config(&i);
        assert!(
            submit(
                &i,
                sealed(
                    &bundle,
                    &gmail_plain("yuki@gmail.com", "abcd efgh ijkl mnop")
                ),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        link_gmail(&i, "yuki@work.example", "qrst uvwx yzab cdef").await;
        i
    }

    /// A home where Yuki linked yuki@gmail.com and yuki@work.example through
    /// Setup, then jexample@mac.com as iCloud through the store (#1017).
    async fn yuki_with_gmail_and_icloud(tag: &str) -> Install {
        let i = yuki_with_two_gmails(tag).await;
        crate::connections::link_icloud(
            &i.home,
            &vilago_core::HumanId("yuki".into()),
            "jexample@mac.com",
            "abcd-efgh-ijkl-mnop",
        )
        .unwrap();
        i
    }

    fn icloud_plain(account: &str, secret: &str) -> String {
        serde_json::json!({"secret_type": "icloud-app-password", "provider": "icloud",
            "secret": secret, "account": account})
        .to_string()
    }

    /// **A stand-in Apple** (#1017): every request answered `status`; what it
    /// was sent is in its `seen`.
    fn stand_in_apple(i: &Install, status: u16) -> vilago_core::bluesky::fake::Fake {
        let f = vilago_core::bluesky::fake::Fake::new()
            .start(move |_, _, _| (status, "<multistatus/>".to_string()));
        crate::calendar::reach_icloud_at(&i.home, &format!("{}/", f.url));
        f
    }

    /// **Yuki links an iCloud account through Setup**: the flow's bundle, the
    /// sealed address and password, handled on his seat card. What the flow's
    /// last screen is told.
    async fn link_icloud_through_setup(
        i: &Install,
        account: &str,
        secret: &str,
    ) -> serde_json::Value {
        let bundle = request_bundle(i, "yuki", "icloud", None)
            .await
            .expect("a bundle was posted");
        let card = the_card(i, "yuki");
        submit(
            i,
            sealed(&bundle, &icloud_plain(account, secret)),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let (account, msg) = seat_card(i, "yuki");
        posted(i, &card_at(account, msg, ""), "handoff.result")
            .await
            .last()
            .map(|r| r["provider"].clone())
            .expect("the flow was answered")
    }

    /// **An iCloud account Apple takes is linked, and said** (#1017 §3;
    /// Review Focus 5): the address in any case and the password as pasted
    /// are checked with Apple as the address and the dashed password, kept
    /// 0600, made main as Yuki's first mail account, and said in his chat.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_icloud_account_apple_takes_is_linked_and_said() {
        let i = Install::new("keycard-icloud-link", &[("yuki", &["g7"])]).await;
        a_config(&i);
        let apple = stand_in_apple(&i, 207);
        let dm = i.one_to_one("yuki", "g7").await;
        assert_eq!(
            link_icloud_through_setup(&i, " JExample@Mac.com ", "ABCD efgh-IJKL mnop").await,
            serde_json::json!({"ok": true, "account": "jexample@mac.com"})
        );
        let seen = apple.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(seen[0].headers.contains(&(
            "authorization".into(),
            "Basic amV4YW1wbGVAbWFjLmNvbTphYmNkLWVmZ2gtaWprbC1tbm9w".into()
        )));
        let yuki = vilago_core::HumanId("yuki".into());
        let l = crate::connections::find(
            &i.home,
            &yuki,
            crate::connections::Service::Icloud,
            "jexample@mac.com",
        )
        .expect("linked");
        let pw = l.dir.join(crate::connections::APP_PASSWORD);
        assert_eq!(
            std::fs::read_to_string(&pw).unwrap().trim(),
            "abcd-efgh-ijkl-mnop"
        );
        assert_eq!(mode_of(&pw), 0o600);
        assert_eq!(
            crate::connections::mail_main(&i.home, &yuki).unwrap().id,
            "jexample@mac.com"
        );
        assert!(is_set_up(&i.home, &yuki, "icloud"));
        // A second is linked beside it, and main stays.
        assert_eq!(
            link_icloud_through_setup(&i, "yuki@icloud.com", "qrst-uvwx-yzab-cdef").await,
            serde_json::json!({"ok": true, "account": "yuki@icloud.com"})
        );
        assert_eq!(
            crate::connections::linked(&i.home, &yuki, crate::connections::Service::Icloud).len(),
            2
        );
        assert_eq!(
            crate::connections::mail_main(&i.home, &yuki).unwrap().id,
            "jexample@mac.com"
        );
        let texts = i.texts("yuki", dm).await;
        assert!(
            texts.iter().any(|t| t.contains(
                "iCloud Mail & Calendar is set up: the harness keeps your address and app \
                 password for your mail and calendar. Your agents never see the password."
            )),
            "{texts:?}"
        );
    }

    /// **A password Apple refuses, or an Apple not reached, keeps nothing**
    /// (#1017 §3), and the card says which.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_or_unchecked_icloud_password_keeps_nothing() {
        let i = Install::new("keycard-icloud-refused", &[("yuki", &["g7"])]).await;
        a_config(&i);
        for (status, said) in [
            (401, "Apple didn't accept that address and app password."),
            (
                503,
                "Couldn't reach Apple to check it. Try again in a moment.",
            ),
        ] {
            let _apple = stand_in_apple(&i, status);
            assert_eq!(
                link_icloud_through_setup(&i, "jexample@mac.com", "abcd-efgh-ijkl-mnop").await,
                serde_json::json!({"ok": false, "reason": said}),
                "{status}"
            );
        }
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(
            crate::connections::linked(&i.home, &yuki, crate::connections::Service::Icloud)
                .is_empty()
        );
        assert!(!is_set_up(&i.home, &yuki, "icloud"));
    }

    /// **An address not on Apple's domains, or linked as Google, is refused
    /// before Apple is asked** (#1017 §3), in words of its own; so is a
    /// password not in Apple's shape.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_icloud_address_that_cannot_be_linked_is_refused_before_apple() {
        let i = Install::new("keycard-icloud-shapes", &[("yuki", &["g7"])]).await;
        a_config(&i);
        let apple = stand_in_apple(&i, 207);
        link_gmail(&i, "yuki@me.com", "abcd efgh ijkl mnop").await;
        for (account, secret, said) in [
            (
                "yuki@gmail.com",
                "abcd-efgh-ijkl-mnop",
                "Only @icloud.com, @me.com and @mac.com addresses can be linked.",
            ),
            (
                "Yuki@Me.com",
                "abcd-efgh-ijkl-mnop",
                "yuki@me.com is linked as a Google account already.",
            ),
            (
                "jexample@mac.com",
                "abcd-efgh-ijkl-mn0p",
                "That didn't look like an iCloud address and an app-specific password \
                 (xxxx-xxxx-xxxx-xxxx).",
            ),
        ] {
            assert_eq!(
                link_icloud_through_setup(&i, account, secret).await,
                serde_json::json!({"ok": false, "reason": said}),
                "{account}"
            );
        }
        assert!(apple.seen.lock().unwrap().is_empty(), "Apple was asked");
    }

    /// **`set_up` opens iCloud's flow** (#1017 §3): agents are offered it, and
    /// the line opens `setup-icloud`.
    #[tokio::test(flavor = "multi_thread")]
    async fn set_up_opens_the_icloud_flow() {
        let i = Install::new("keycard-icloud-tool", &[("yuki", &["g7"])]).await;
        let asked = vilago_tools::Registry::standard()
            .call(
                &ctx_for(&i, "g7", Requester::Owner),
                "set_up",
                &serde_json::json!({"kind": "icloud"}),
            )
            .text()
            .to_string();
        assert!(
            asked.contains("open Setup for your person, to set up iCloud Mail & Calendar"),
            "{asked}"
        );
        i.one_to_one("yuki", "g7").await;
        cards_sent(&i).await;
        assert_eq!(opened_flow(&i, "yuki").await, "icloud");
    }

    /// **A password Apple took but the store refused says why** (#1017; the
    /// PR 1 review): an address linked as Google meanwhile says so -- trying
    /// again won't help -- and anything else says to try again.
    #[test]
    fn a_password_apple_took_but_not_kept_says_why() {
        assert_eq!(
            not_kept_words(&anyhow::anyhow!(
                "jexample@mac.com is linked as a Google account already"
            )),
            "jexample@mac.com is linked as a Google account already."
        );
        assert_eq!(
            not_kept_words(&anyhow::anyhow!("writing /x: No space left on device")),
            "Apple took it, but the harness couldn't keep it. Try again."
        );
    }

    /// **Choosing an iCloud account as main on the seat card** (#1017 §3):
    /// main moves across kinds; Gmail's own main, and the old pair an older
    /// build reads, stay.
    #[tokio::test(flavor = "multi_thread")]
    async fn choosing_an_icloud_account_as_main_moves_main_across_kinds() {
        let i = yuki_with_gmail_and_icloud("keycard-icloud-main").await;
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "connection.main", "request": "m7",
                "connection": "icloud", "account": "jexample@mac.com"}),
        )
        .await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(
            said.last().map(|s| s["ok"].clone()),
            Some(serde_json::json!(true)),
            "{said:?}"
        );
        let yuki = vilago_core::HumanId("yuki".into());
        let main = crate::connections::mail_main(&i.home, &yuki).unwrap();
        assert_eq!(
            (main.service, main.id.as_str()),
            (crate::connections::Service::Icloud, "jexample@mac.com")
        );
        assert_eq!(
            crate::connections::main_of(&i.home, &yuki, crate::connections::Service::Google)
                .unwrap()
                .id,
            "yuki@gmail.com"
        );
        let old = capabilities_config_dir(&i.home, &yuki);
        assert_eq!(
            std::fs::read_to_string(old.join(crate::connections::GOOGLE_ACCOUNT_FILE))
                .unwrap()
                .trim(),
            "yuki@gmail.com"
        );
    }

    /// **Disconnecting an iCloud account forgets it whole and leaves one
    /// task, at Apple's page** (#1017 §3): its folder and its calendar copy
    /// go; the Gmail accounts, the sender's instance and Gmail's main stay.
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnecting_an_icloud_account_forgets_it_and_leaves_a_task_for_apples_page() {
        let i = yuki_with_gmail_and_icloud("keycard-icloud-disconnect").await;
        let yuki = vilago_core::HumanId("yuki".into());
        let cal = config::Config::capabilities_calendar_dir(&i.home, "yuki");
        std::fs::create_dir_all(cal.join("icloud:jexample@mac.com").join("home")).unwrap();
        let send = capabilities_config_dir(&i.home, &yuki).join("mxr-send");
        std::fs::create_dir_all(&send).unwrap();
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "connection.disconnect", "request": "d9",
                "connection": "icloud", "account": "jexample@mac.com"}),
        )
        .await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(
            said.last()
                .map(|s| (s["request"].clone(), s["ok"].clone(), s["said"].clone())),
            Some((
                serde_json::json!("d9"),
                serde_json::json!(true),
                serde_json::json!("")
            )),
            "{said:?}"
        );
        assert!(crate::connections::find(
            &i.home,
            &yuki,
            crate::connections::Service::Icloud,
            "jexample@mac.com"
        )
        .is_none());
        assert!(
            !cal.join("icloud:jexample@mac.com").exists(),
            "its calendar copy"
        );
        assert!(
            send.is_dir(),
            "the sender's instance goes with the last mail account"
        );
        assert_eq!(
            crate::connections::mail_main(&i.home, &yuki).unwrap().id,
            "yuki@gmail.com"
        );
        let rows: Vec<_> = yukis_own_rows(&i)
            .into_iter()
            .filter(|r| r.pointer.0 == crate::connections::ICLOUD_APP_PASSWORDS)
            .collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            rows[0].title.as_deref(),
            Some("Revoke the app password for jexample@mac.com")
        );
    }

    /// **Choosing main from a one-to-one no longer theirs changes nothing**
    /// (#985 review A-M5): `connection.main` has a disconnect's gate. Sam,
    /// added to g7's copy of Yuki's chat behind dc-core's back. Not answered.
    #[tokio::test(flavor = "multi_thread")]
    async fn choosing_main_from_a_one_to_one_no_longer_theirs_changes_nothing() {
        let i = yuki_with_two_gmails("keycard-main-third").await;
        let (account, msg) = seat_card(&i, "yuki");
        let (_, g7) = i.agent("g7");
        let sam = deltachat::contact::Contact::create(&g7, "Sam", "sam@example.org")
            .await
            .unwrap();
        let chat = Message::load_from_db(&g7, MsgId::new(msg))
            .await
            .unwrap()
            .get_chat_id();
        g7.sql()
            .execute(
                "INSERT INTO chats_contacts (chat_id, contact_id) VALUES (?, ?)",
                (chat, sam),
            )
            .await
            .unwrap();
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "connection.main", "request": "m1",
                "connection": "gmail", "account": "yuki@work.example"}),
        )
        .await;
        let yuki = vilago_core::HumanId("yuki".into());
        assert_eq!(
            crate::connections::main_of(&i.home, &yuki, crate::connections::Service::Google)
                .unwrap()
                .id,
            "yuki@gmail.com",
            "main moved from a chat that is not Yuki's own"
        );
        assert!(
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await
                .is_empty(),
            "answered"
        );
    }

    async fn connections_now(i: &Install) -> serde_json::Value {
        let cfg = crate::providers::load_config(&i.home).unwrap();
        crate::agentcard::seat_facts(
            &i.home,
            &cfg,
            &i.st,
            &i.agent("g7").0.key(),
            &i.agent("g7").1,
        )
        .await
        .unwrap()["connections"]
            .clone()
    }

    fn gmail_fact(account: &str, main: bool) -> serde_json::Value {
        serde_json::json!({"kind": "gmail", "account": account, "id": account, "main": main})
    }

    fn icloud_fact(account: &str, main: bool) -> serde_json::Value {
        serde_json::json!({"kind": "icloud", "account": account, "id": account, "main": main})
    }

    /// **The facts list iCloud accounts after Google's, and `main` is one
    /// across both** (#1017 §3).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_facts_list_icloud_after_google_with_one_main() {
        let i = yuki_with_gmail_and_icloud("keycard-facts-icloud").await;
        assert_eq!(
            connections_now(&i).await,
            serde_json::json!([
                gmail_fact("yuki@gmail.com", true),
                gmail_fact("yuki@work.example", false),
                icloud_fact("jexample@mac.com", false)
            ])
        );
        crate::connections::set_main(
            &i.home,
            &vilago_core::HumanId("yuki".into()),
            crate::connections::Service::Icloud,
            "jexample@mac.com",
        )
        .unwrap();
        assert_eq!(
            connections_now(&i).await,
            serde_json::json!([
                gmail_fact("yuki@gmail.com", false),
                gmail_fact("yuki@work.example", false),
                icloud_fact("jexample@mac.com", true)
            ])
        );
    }

    /// The rows the harness left Yuki: for him, posted by nobody.
    fn yukis_own_rows(i: &Install) -> Vec<vilago_core::Row> {
        let yuki = vilago_core::Party::Human {
            human: vilago_core::HumanId("yuki".into()),
        };
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .rows()
            .unwrap()
            .into_iter()
            .filter(|r| r.addressee == yuki && r.poster.is_none())
            .collect()
    }

    /// **A second Gmail is linked beside the first** (#985): through Setup,
    /// both are listed, the first is main.
    #[tokio::test(flavor = "multi_thread")]
    async fn yuki_links_a_second_gmail_beside_the_first() {
        let i = yuki_with_two_gmails("keycard-two-gmails").await;
        // The flow ends naming what it linked.
        let (account, msg) = seat_card(&i, "yuki");
        let results = posted(&i, &card_at(account, msg, ""), "handoff.result").await;
        assert_eq!(
            results.last().map(|r| r["provider"].clone()),
            Some(serde_json::json!({"ok": true, "account": "yuki@work.example"})),
            "{results:?}"
        );
        assert_eq!(
            connections_now(&i).await,
            serde_json::json!([
                gmail_fact("yuki@gmail.com", true),
                gmail_fact("yuki@work.example", false)
            ])
        );
    }

    /// **The same address again gets the new password** (#985, Review Focus
    /// 4): no second row, in any case.
    #[tokio::test(flavor = "multi_thread")]
    async fn linking_the_same_gmail_again_gives_it_the_new_password() {
        let i = yuki_with_two_gmails("keycard-gmail-again").await;
        link_gmail(&i, "Yuki@Work.Example", "mnop mnop mnop mnop").await;
        assert_eq!(
            connections_now(&i).await,
            serde_json::json!([
                gmail_fact("yuki@gmail.com", true),
                gmail_fact("yuki@work.example", false)
            ])
        );
        let work = crate::connections::find(
            &i.home,
            &vilago_core::HumanId("yuki".into()),
            crate::connections::Service::Google,
            "yuki@work.example",
        )
        .unwrap();
        assert_eq!(
            crate::connections::mail_credentials(&work)
                .unwrap()
                .1
                .expose(),
            "mnopmnopmnopmnop"
        );
    }

    /// **Disconnecting one account leaves the others, says nothing, and
    /// leaves one task to revoke its app password** (#985): the answer is
    /// `ok` with nothing to say, nothing said in the chat, one row for Yuki
    /// in his one-to-one pointing at Google's app passwords, and the facts
    /// list main alone.
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnecting_the_second_gmail_leaves_main_and_posts_one_revoke_task() {
        let i = yuki_with_two_gmails("keycard-disconnect-second").await;
        let dm = i.one_to_one("yuki", "g7").await;
        let texts_before = i.texts("yuki", dm).await;
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "connection.disconnect", "request": "d2",
                "connection": "gmail", "account": "yuki@work.example"}),
        )
        .await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0]["request"], "d2");
        assert_eq!(said[0]["ok"], true);
        assert_eq!(said[0]["said"], "", "nothing is said after a disconnect");
        assert_eq!(
            i.texts("yuki", dm).await,
            texts_before,
            "something was said in the chat"
        );
        let rows = yukis_own_rows(&i);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            rows[0].title.as_deref(),
            Some("Revoke the app password for yuki@work.example")
        );
        assert_eq!(rows[0].pointer.0, crate::connections::GOOGLE_APP_PASSWORDS);
        assert_eq!(rows[0].verb, vilago_core::Verb::Do);
        assert!(!rows[0].state.is_terminal());
        let seat = crate::rooms::seat_of(&i.st.registry, &i.agent("g7").0.key()).unwrap();
        assert_eq!(
            vilago_core::Tasks::open(&i.home)
                .unwrap()
                .history(&rows[0].id)
                .unwrap()[0]
                .conv,
            seat,
            "not in his one-to-one, so not on his card"
        );
        assert!(
            vilago_core::authorize(
                &rows[0],
                &vilago_core::Party::Human {
                    human: vilago_core::HumanId("yuki".into())
                },
                "close"
            )
            .is_ok(),
            "Yuki cannot mark it done"
        );
        assert_eq!(
            connections_now(&i).await,
            serde_json::json!([gmail_fact("yuki@gmail.com", true)])
        );
    }

    /// **Disconnecting main makes the oldest left main** (#985), and the old
    /// pair an older build reads is that one now.
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnecting_main_makes_the_oldest_left_main() {
        let i = yuki_with_two_gmails("keycard-disconnect-main").await;
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "connection.disconnect", "request": "d1",
                "connection": "gmail", "account": "yuki@gmail.com"}),
        )
        .await;
        assert_eq!(
            connections_now(&i).await,
            serde_json::json!([gmail_fact("yuki@work.example", true)])
        );
        let old = capabilities_config_dir(&i.home, &vilago_core::HumanId("yuki".into()));
        assert_eq!(
            std::fs::read_to_string(old.join(crate::connections::GOOGLE_ACCOUNT_FILE))
                .unwrap()
                .trim(),
            "yuki@work.example"
        );
        let rows = yukis_own_rows(&i);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            rows[0].title.as_deref(),
            Some("Revoke the app password for yuki@gmail.com")
        );
    }

    /// **A disconnect that does not say which, with two linked, is refused**
    /// (#985, Review Focus 5): an older Board on a phone, which never names
    /// the account -- it is not guessed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_disconnect_without_an_account_is_refused_when_two_are_linked() {
        let i = yuki_with_two_gmails("keycard-disconnect-unnamed").await;
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "connection.disconnect", "request": "d0",
                "connection": "gmail"}),
        )
        .await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0]["ok"], false);
        assert_eq!(said[0]["said"], "Choose the account in Setup.");
        assert_eq!(
            connections_now(&i).await,
            serde_json::json!([
                gmail_fact("yuki@gmail.com", true),
                gmail_fact("yuki@work.example", false)
            ])
        );
        assert!(yukis_own_rows(&i).is_empty());
    }

    /// **Yuki chooses main on his seat card** (#985): the facts follow, and
    /// the old pair is the new main.
    #[tokio::test(flavor = "multi_thread")]
    async fn choosing_main_from_the_seat_card_moves_it() {
        let i = yuki_with_two_gmails("keycard-choose-main").await;
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "connection.main", "request": "m1",
                "connection": "gmail", "account": "yuki@work.example"}),
        )
        .await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0]["request"], "m1");
        assert_eq!(said[0]["ok"], true);
        assert_eq!(
            connections_now(&i).await,
            serde_json::json!([
                gmail_fact("yuki@work.example", true),
                gmail_fact("yuki@gmail.com", false)
            ])
        );
        let facts =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "agentconfig.facts")
                .await;
        assert_eq!(
            facts.last().map(|f| f["connections"][0]["id"].clone()),
            Some(serde_json::json!("yuki@work.example")),
            "the card was not given fresh facts"
        );
        let old = capabilities_config_dir(&i.home, &vilago_core::HumanId("yuki".into()));
        assert_eq!(
            std::fs::read_to_string(old.join(crate::connections::GOOGLE_ACCOUNT_FILE))
                .unwrap()
                .trim(),
            "yuki@work.example"
        );
    }

    /// **Main is only an account that is linked** (#985): one that is not is
    /// refused, and main stays.
    #[tokio::test(flavor = "multi_thread")]
    async fn choosing_main_for_an_account_not_linked_is_refused() {
        let i = yuki_with_two_gmails("keycard-choose-gone").await;
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "connection.main", "request": "m2",
                "connection": "gmail", "account": "gone@x.com"}),
        )
        .await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0]["ok"], false);
        assert_eq!(said[0]["said"], "That account isn't linked any more.");
        assert_eq!(connections_now(&i).await[0]["id"], "yuki@gmail.com");
    }

    /// **The revoke task's title fits a row's** (#985): an address too long
    /// for "Revoke the app password for …" gets the service's short title,
    /// and the account leads the note either way.
    #[test]
    fn a_long_address_gets_the_short_revoke_title() {
        let l = |service, id: &str, shown: &str| crate::connections::Linked {
            service,
            id: id.into(),
            shown: shown.into(),
            dir: std::path::PathBuf::from("/nowhere"),
            linked_at: 0,
            main: false,
        };
        let (title, note, pointer) = revoke_row(&l(
            crate::connections::Service::Google,
            "yuki@gmail.com",
            "yuki@gmail.com",
        ));
        assert_eq!(title, "Revoke the app password for yuki@gmail.com");
        assert!(note.starts_with("yuki@gmail.com. "), "{note}");
        assert!(
            note.contains("Google keeps it working until you revoke it"),
            "{note}"
        );
        assert_eq!(pointer, crate::connections::GOOGLE_APP_PASSWORDS);

        // A long address fits a title of 300 (Yuki, 2026-10-23); a longer
        // one than any address gets the short one.
        let long = "yukiko.tanaka.the.second@longer-company.example.org";
        let (title, _, _) = revoke_row(&l(crate::connections::Service::Google, long, long));
        assert_eq!(title, format!("Revoke the app password for {long}"));
        let long = format!("{}@example.org", "j".repeat(280));
        let (title, note, _) = revoke_row(&l(crate::connections::Service::Google, &long, &long));
        assert_eq!(title, "Revoke a Google app password");
        assert!(note.starts_with(&long), "{note}");
        assert!(title.chars().count() <= vilago_core::task::TITLE_MAX);

        let (title, note, pointer) = revoke_row(&l(
            crate::connections::Service::Bluesky,
            "did:plc:yuki2",
            "@yuki-studio.bsky.social",
        ));
        assert_eq!(
            title,
            "Revoke the app password for @yuki-studio.bsky.social"
        );
        assert!(note.contains("Bluesky keeps it working"), "{note}");
        assert_eq!(pointer, crate::connections::BLUESKY_APP_PASSWORDS);

        let (title, note, pointer) = revoke_row(&l(
            crate::connections::Service::Icloud,
            "jexample@mac.com",
            "jexample@mac.com",
        ));
        assert_eq!(title, "Revoke the app password for jexample@mac.com");
        assert!(
            note.ends_with(
                "Your agents no longer use it, but Apple keeps it working until you revoke it."
            ),
            "{note}"
        );
        assert_eq!(pointer, crate::connections::ICLOUD_APP_PASSWORDS);
    }

    /// **A Gmail disconnect always answers** (#984 review).
    /// - What cannot be deleted after the password is only logged: the
    ///   password is gone, so it is Disconnected.
    /// - A password that cannot be deleted is said, `ok: false`, and nothing
    ///   else is done, so Disconnect can be pressed again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_gmail_disconnect_always_answers() {
        let (i, _dm, bundle, card) = asked_for_gmail("keycard-gmail-disconnect-fails").await;
        let plain = serde_json::json!({"secret_type": "google-app-password", "provider": "gmail",
            "secret": "abcd efgh ijkl mnop", "account": "yuki@gmail.com"})
        .to_string();
        assert!(
            submit(
                &i,
                sealed(&bundle, &plain),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        use std::os::unix::fs::PermissionsExt as _;
        let yuki = vilago_core::HumanId("yuki".into());
        let mine = crate::connections::main_of(&i.home, &yuki, crate::connections::Service::Google)
            .unwrap()
            .dir;
        // Something in the account's directory that cannot be deleted: a
        // folder of its own that may not be written (#985).
        let stuck = mine.join("stuck");
        std::fs::create_dir_all(&stuck).unwrap();
        std::fs::write(stuck.join("x"), "x").unwrap();
        std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o500)).unwrap();
        let (account, msg) = seat_card(&i, "yuki");
        let disconnect = |r: &str| {
            serde_json::json!({"v": 1, "kind": "connection.disconnect", "request": r,
                "connection": "gmail"})
        };
        on_seat(&i, account, msg, disconnect("g1")).await;
        assert!(
            !mine.join(crate::connections::APP_PASSWORD).exists(),
            "the password was kept"
        );
        assert!(!is_set_up(&i.home, &yuki, "gmail"));
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(said.len(), 1, "not answered: {said:?}");
        assert_eq!(said[0]["ok"], true);
        assert_eq!(said[0]["said"], "");

        // Linked again, and now the password itself cannot go: its
        // directory may not be written.
        crate::connections::link_google(&i.home, &yuki, "yuki@gmail.com", "abcdefghijklmnop")
            .unwrap();
        std::fs::set_permissions(&mine, std::fs::Permissions::from_mode(0o500)).unwrap();
        on_seat(&i, account, msg, disconnect("g2")).await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        let g2: Vec<_> = said.iter().filter(|s| s["request"] == "g2").collect();
        assert_eq!(g2.len(), 1, "not answered: {said:?}");
        assert_eq!(g2[0]["ok"], false);
        assert_eq!(
            g2[0]["said"],
            "Couldn't disconnect Gmail & Calendar. Try again in a moment."
        );
        assert!(mine.join(crate::connections::APP_PASSWORD).exists());
        assert!(is_set_up(&i.home, &yuki, "gmail"));
        for d in [&mine, &stuck] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    /// **A disconnect from a one-to-one no longer theirs forgets nothing**
    /// (#892): Sam, added to g7's copy of Yuki's chat behind dc-core's back,
    /// as the handoff request's test adds him. Not answered.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_disconnect_from_a_one_to_one_no_longer_theirs_forgets_nothing() {
        let i = Install::new(
            "keycard-bluesky-third",
            &[("yuki", &["g7"]), ("sam", &["s1"])],
        )
        .await;
        a_config(&i);
        let _f = stand_in_bluesky(&i, 200, &["abcd-efgh-ijkl-mn12"]);
        let _ = i.one_to_one("yuki", "g7").await;
        let bundle = request_bundle(&i, "yuki", "bluesky", None)
            .await
            .expect("a bundle");
        let card = the_card(&i, "yuki");
        submit(
            &i,
            sealed(
                &bundle,
                &bluesky_plain("yuki.bsky.social", "abcd-efgh-ijkl-mn12"),
            ),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let (account, msg) = seat_card(&i, "yuki");
        let (_, g7) = i.agent("g7");
        let sam = deltachat::contact::Contact::lookup_id_by_addr(
            &g7,
            &crate::hermetic::address("sam"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("g7 knows Sam");
        let chat = Message::load_from_db(&g7, MsgId::new(msg))
            .await
            .unwrap()
            .get_chat_id();
        g7.sql()
            .execute(
                "INSERT INTO chats_contacts (chat_id, contact_id) VALUES (?, ?)",
                (chat, sam),
            )
            .await
            .unwrap();
        on_seat(&i, account, msg, disconnect_bluesky()).await;
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(
            is_set_up(&i.home, &yuki, "bluesky"),
            "disconnected from a group"
        );
        assert!(
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await
                .is_empty(),
            "answered"
        );
    }

    /// **A disconnect with nothing connected says so** (#892).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_disconnect_with_nothing_connected_says_so() {
        let (i, _, _, _, _f) = asked_for_bluesky("keycard-bluesky-none", 200).await;
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(&i, account, msg, disconnect_bluesky()).await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0]["said"], "Bluesky wasn't connected.");
    }

    /// **Setting it up again replaces it** (#892): a new app password is
    /// what is kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn setting_bluesky_up_again_replaces_it() {
        let (i, _, bundle, card, _f) = asked_for_bluesky("keycard-bluesky-again", 200).await;
        submit(
            &i,
            sealed(
                &bundle,
                &bluesky_plain("yuki.bsky.social", "abcd-efgh-ijkl-mn12"),
            ),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let again = request_bundle(&i, "yuki", "bluesky", None)
            .await
            .expect("a second bundle");
        submit(
            &i,
            sealed(
                &again,
                &bluesky_plain("yuki.bsky.social", "wxyz-wxyz-wxyz-wx34"),
            ),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let dir = capabilities_config_dir(&i.home, &vilago_core::HumanId("yuki".into()));
        assert_eq!(
            std::fs::read_to_string(dir.join(crate::connections::BLUESKY_APP_PASSWORD_FILE))
                .unwrap()
                .trim(),
            "wxyz-wxyz-wxyz-wx34"
        );
    }

    /// A home where Yuki (g7, a name no other test uses) has asked for the
    /// Setup card for Gmail & Gcal, through the tool, and it has reached him.
    /// **Yuki's seat card, on an install whose ring door is open** (#1023).
    /// A home where logins work and Yuki (g7) opened Website logins' Setup on
    /// his seat card, with Sam (s1) beside him.
    async fn asked_for_a_site(tag: &str) -> (Install, ChatId, Bundle, Card) {
        let i = Install::new(tag, &[("yuki", &["g7"]), ("sam", &["s1"])]).await;
        a_config(&i);
        crate::site_login::stand_ins(&i.home)
            .here
            .lock()
            .unwrap()
            .insert(i.home.clone());
        let dm = i.one_to_one("yuki", "g7").await;
        let bundle = request_bundle(&i, "yuki", "site", None)
            .await
            .expect("a bundle was posted");
        let card = the_card(&i, "yuki");
        (i, dm, bundle, card)
    }

    fn site_plain(url: &str, account: &str, secret: &str) -> String {
        serde_json::json!({"secret_type": "site-login", "provider": "site", "secret": secret,
            "account": account, "login_url": url})
        .to_string()
    }

    fn site_password_plain(login: &str, secret: &str) -> String {
        serde_json::json!({"secret_type": "site-login", "provider": "site", "secret": secret,
            "login": login, "account": "yuki@example.com"})
        .to_string()
    }

    /// **A website login, added in Setup, is kept with no check** (#1110
    /// 2c, M2–M6; agent-driven logins): for Yuki, with its address and
    /// account, and its password as sealed; the card is told the site, and
    /// Yuki too. Neither the answer nor the chat carries the password.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_website_login_from_setup_is_kept_with_no_check() {
        use crate::site_login::tests::{LOGIN, PASSWORD};
        let (i, dm, bundle, card) = asked_for_a_site("keycard-site").await;
        assert!(
            submit(
                &i,
                sealed(&bundle, &site_plain(LOGIN, "yuki@example.com", PASSWORD)),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        let r = results(&i, &card).await;
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0]["provider"]["ok"], true, "{r:?}");
        assert_eq!(r[0]["provider"]["site"], "login.example.com");
        let yuki = vilago_core::HumanId("yuki".into());
        let kept = crate::sites::list(&i.home, &yuki);
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(
            (kept[0].account.as_str(), kept[0].url.as_str()),
            ("yuki@example.com", LOGIN)
        );
        assert_eq!(
            *crate::sites::password(&i.home, &yuki, &kept[0].id).unwrap(),
            PASSWORD
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter().any(|t| t
                == "Your login for login.example.com is kept. When you ask your agents for \
                    something on that site, they log in with it themselves; the harness types the \
                    password, so they never see it. If the site refuses it, you're told here."),
            "{said:?}"
        );
        let shown = format!("{r:?} {said:?}");
        assert!(!shown.contains(PASSWORD), "{shown}");
    }

    /// **An agent's login asks in Yuki's own one-to-one with it, never in a
    /// group** (deploy's review of #1208 PR B1, 2; Yuki, 2026-11-24: "drop
    /// the Board field"): a chat message from the agent's account naming the
    /// site alone, and nothing on any Board, then nothing at its end.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agents_code_is_asked_in_yukis_own_one_to_one_never_a_group() {
        let mut i = Install::new(
            "keycard-site-code-seat",
            &[("yuki", &["g7"]), ("sam", &["s1"])],
        )
        .await;
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let key = agent_of(&i, "yuki").key();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
            .await
            .unwrap();
        let dm = i.one_to_one("yuki", "g7").await;
        let chat = i.group("yuki", "family", &["g7", "sam"]).await;
        i.says("yuki", chat, "hello family").await;
        i.deliver().await;
        let family = ConvId(
            chat::Chat::load_from_db(i.person("yuki"), chat)
                .await
                .unwrap()
                .grpid,
        );
        assert!(
            crate::board::refresh_board(&i.home, &i.accounts, &i.st, &family, &[])
                .await
                .unwrap()
        );
        i.deliver().await;
        let yuki = vilago_core::HumanId("yuki".into());
        let w = crate::typed_codes::open(
            &i.home,
            &yuki,
            "login.example.com",
            vilago_core::now() + 120,
            crate::typed_codes::Asker::Seat(key.clone()),
        );
        crate::typed_codes::post_owed(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await;
        i.deliver().await;
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter().any(|t| t
                == "The login to login.example.com needs the sign-in code it sent you. Reply here with just the code, within 2 minutes."),
            "{said:?}"
        );
        assert!(!said.iter().any(|t| t.contains(w.nonce())), "{said:?}");
        let in_family = i.texts("yuki", chat).await;
        assert!(
            !in_family.iter().any(|t| t.contains("sign-in code")),
            "the group was asked: {in_family:?}"
        );
        let (account, msg) = seat_card(&i, "yuki");
        assert!(
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "site.code")
                .await
                .is_empty(),
            "the seat card was asked"
        );
        assert!(
            crate::typed_codes::owed(&i.home).is_empty(),
            "the ask still owed"
        );
        drop(w);
        crate::typed_codes::post_owed(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await;
        i.deliver().await;
        assert_eq!(i.texts("yuki", dm).await, said, "something said at the end");
        let raw = i.accounts[&account]
            .get_webxdc_status_updates(
                crate::dc::MsgId::new(msg),
                deltachat::webxdc::StatusUpdateSerial::new(0),
            )
            .await
            .unwrap();
        assert!(!raw.contains("site.code"), "{raw}");
        assert!(crate::typed_codes::owed(&i.home).is_empty());
    }

    /// **A chat that isn't the person's own one-to-one gets no ask**
    /// (deploy's flow review, F4): `say_on` refuses it, even handed a
    /// group's chat directly, and the group is left alone.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_chat_not_the_persons_own_one_to_one_gets_no_ask() {
        let mut i = Install::new(
            "keycard-site-code-not-1-1",
            &[("yuki", &["g7"]), ("sam", &["s1"])],
        )
        .await;
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let key = agent_of(&i, "yuki").key();
        let chat = i.group("yuki", "family", &["g7", "sam"]).await;
        i.says("yuki", chat, "hello family").await;
        i.deliver().await;
        let family = ConvId(
            chat::Chat::load_from_db(i.person("yuki"), chat)
                .await
                .unwrap()
                .grpid,
        );
        assert!(
            crate::board::refresh_board(&i.home, &i.accounts, &i.st, &family, &[])
                .await
                .unwrap()
        );
        i.deliver().await;
        let yuki = vilago_core::HumanId("yuki".into());
        let w = crate::typed_codes::open(
            &i.home,
            &yuki,
            "login.example.com",
            vilago_core::now() + 120,
            crate::typed_codes::Asker::Seat(key.clone()),
        );
        let words = crate::typed_codes::owed(&i.home)
            .into_iter()
            .find_map(|o| o.chat)
            .unwrap();
        let e = crate::typed_codes::tests::say_on(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &key,
            &family,
            &words,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{e:#}").contains("isn't the person's own one-to-one"),
            "{e:#}"
        );
        let group = crate::board::cards(&i.home).load().by_conv[&family.slug()].clone();
        assert!(crate::approvals::deciding::answers_of_kind(
            &i,
            group.account,
            group.msg,
            "site.code"
        )
        .await
        .is_empty());
        // **And a group's card isn't built as a seat card** (#1232's delta
        // review), whatever its updates say.
        let ctx = &i.accounts[&group.account];
        let page = deltachat::message::Message::load_from_db(ctx, MsgId::new(group.msg))
            .await
            .unwrap()
            .get_webxdc_blob(ctx, "index.html")
            .await
            .unwrap();
        assert!(String::from_utf8(page)
            .unwrap()
            .contains("const SEAT = /*SEAT*/false/*SEAT_END*/;"));
        drop(w);
    }

    /// **An ask whose post failed is posted on the next try** (deploy's flow
    /// review, F4): one for a card whose account isn't open stays owed, and
    /// isn't marked asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_ask_whose_post_failed_stays_owed() {
        let i = Install::new("keycard-site-code-retry", &[("yuki", &["g7"])]).await;
        let yuki = vilago_core::HumanId("yuki".into());
        let w = crate::typed_codes::open(
            &i.home,
            &yuki,
            "login.example.com",
            vilago_core::now() + 120,
            crate::typed_codes::Asker::Seat(InstanceKey::new("yuki", "nobody")),
        );
        crate::typed_codes::post_owed(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await;
        let still = crate::typed_codes::owed(&i.home);
        assert_eq!(still.len(), 1, "{still:?}");
        assert!(still[0].chat.is_some());
        drop(w);
    }

    /// **A login's address with a username or a password in it is refused,
    /// and nothing is opened or kept** (#1176's review, m1): the harness would
    /// keep it, and the facts and the login's page would show it. The answer
    /// doesn't repeat it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_login_address_with_credentials_in_it_is_refused_before_anything_opens() {
        use crate::site_login::tests::PASSWORD;
        const URL: &str = "https://alice:pw-in-the-address@login.example.com/login";
        let (i, dm, bundle, card) = asked_for_a_site("keycard-site-userinfo").await;
        submit(
            &i,
            sealed(&bundle, &site_plain(URL, "yuki@example.com", PASSWORD)),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let r = results(&i, &card).await;
        assert_eq!(r[0]["provider"]["ok"], false, "{r:?}");
        let why = r[0]["provider"]["reason"].as_str().unwrap_or("");
        assert!(why.contains("username or a password"), "{why}");
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(crate::sites::list(&i.home, &yuki).is_empty());
        let shown = format!("{r:?} {:?}", i.texts("yuki", dm).await);
        assert!(!shown.contains("pw-in-the-address"), "{shown}");
    }

    /// **A new password changes the one login it names** (#1110 2c): Yuki's
    /// other login keeps its own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_password_changes_only_the_login_it_names() {
        use crate::site_login::tests::{LOGIN, ORIGIN, PASSWORD};
        let (i, _, bundle, card) = asked_for_a_site("keycard-site-change").await;
        let yuki = vilago_core::HumanId("yuki".into());
        let a = crate::sites::add(
            &i.home,
            &yuki,
            "yuki@example.com",
            LOGIN,
            &[ORIGIN.into()],
            &[ORIGIN.into()],
            "an-old-password",
            &[],
            1_000,
        )
        .unwrap();
        const OTHER: &str = "https://other.example.org";
        let b = crate::sites::add(
            &i.home,
            &yuki,
            "yuki",
            "https://other.example.org/login",
            &[OTHER.into()],
            &[OTHER.into()],
            "b-password",
            &[],
            1_000,
        )
        .unwrap();
        submit(
            &i,
            sealed(&bundle, &site_password_plain(&a, PASSWORD)),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let r = results(&i, &card).await;
        assert_eq!(r[0]["provider"]["ok"], true, "{r:?}");
        assert_eq!(r[0]["provider"]["site"], "login.example.com");
        assert_eq!(
            *crate::sites::password(&i.home, &yuki, &a).unwrap(),
            PASSWORD
        );
        assert_eq!(
            *crate::sites::password(&i.home, &yuki, &b).unwrap(),
            "b-password"
        );
    }

    /// **A new password for a login that isn't the person's is refused, and
    /// nothing is opened** (#1110 2c): an id is looked up among their own
    /// logins, never taken as given.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_password_for_a_login_not_theirs_opens_nothing() {
        use crate::site_login::tests::{LOGIN, ORIGIN, PASSWORD};
        let (i, _, bundle, card) = asked_for_a_site("keycard-site-not-theirs").await;
        let sam = vilago_core::HumanId("sam".into());
        let theirs = crate::sites::add(
            &i.home,
            &sam,
            "sam@example.com",
            LOGIN,
            &[ORIGIN.into()],
            &[ORIGIN.into()],
            "sams-password",
            &[],
            1_000,
        )
        .unwrap();
        submit(
            &i,
            sealed(&bundle, &site_password_plain(&theirs, PASSWORD)),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let r = results(&i, &card).await;
        assert_eq!(r[0]["provider"]["ok"], false, "{r:?}");
        let why = r[0]["provider"]["reason"].as_str().unwrap_or("");
        assert!(why.contains("no such login"), "{why}");
        assert_eq!(
            *crate::sites::password(&i.home, &sam, &theirs).unwrap(),
            "sams-password"
        );
    }

    /// **A website login sealed in a chat that is no longer Yuki's one-to-one
    /// keeps nothing** (#1110 2c): the hostile answer, and no login page is
    /// opened.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_website_login_from_a_chat_no_longer_theirs_keeps_nothing() {
        use crate::site_login::tests::{LOGIN, PASSWORD};
        let (i, _, bundle, card) = asked_for_a_site("keycard-site-third").await;
        // Sam, added to g7's copy of the chat behind dc-core's back.
        let (_, g7) = i.agent("g7");
        let sam = deltachat::contact::Contact::lookup_id_by_addr(
            &g7,
            &crate::hermetic::address("sam"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .unwrap();
        let chat = Message::load_from_db(&g7, MsgId::new(card.msg))
            .await
            .unwrap()
            .get_chat_id();
        g7.sql()
            .execute(
                "INSERT INTO chats_contacts (chat_id, contact_id) VALUES (?, ?)",
                (chat, sam),
            )
            .await
            .unwrap();
        submit(
            &i,
            sealed(&bundle, &site_plain(LOGIN, "yuki@example.com", PASSWORD)),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let r = results(&i, &card).await;
        assert_eq!(r[0]["opened"], false, "{r:?}");
        assert_eq!(r[0]["reason"], "unopenable");
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(crate::sites::list(&i.home, &yuki).is_empty());
    }

    /// Yuki's website logins in his seat's facts.
    async fn site_facts(i: &Install) -> Vec<serde_json::Value> {
        let seat = i.agent("g7").0.key();
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let f = crate::agentcard::seat_facts(&i.home, &cfg, &i.st, &seat, &i.agent("g7").1)
            .await
            .unwrap();
        let s = f.to_string();
        for secret in [
            crate::site_login::tests::PASSWORD,
            crate::site_login::tests::COOKIE,
        ] {
            assert!(!s.contains(secret), "{secret} in the facts: {s}");
        }
        f["connections"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["kind"] == "site")
            .cloned()
            .collect()
    }

    /// **The seat's facts carry each website login, and never a secret**
    /// (#1110 2c, M1, M7, M10): by its site, with its account and address, its
    /// last outcome and why, whether it is held and whether for its
    /// password, when it was added, and its last use. A login just added is
    /// logged in: the check logged in.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_seat_facts_carry_each_website_login_and_no_secret() {
        use crate::site_login::tests::{LOGIN, PASSWORD};
        let (i, _, bundle, card) = asked_for_a_site("keycard-site-facts").await;
        assert!(site_facts(&i).await.is_empty());
        submit(
            &i,
            sealed(&bundle, &site_plain(LOGIN, "yuki@example.com", PASSWORD)),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let yuki = vilago_core::HumanId("yuki".into());
        let id = crate::sites::list(&i.home, &yuki)[0].id.clone();
        let s = &site_facts(&i).await[0];
        assert_eq!(s["id"], id.as_str());
        assert_eq!(s["site"], "login.example.com");
        assert_eq!(s["account"], "yuki@example.com");
        assert_eq!(s["url"], LOGIN);
        // Kept with no check: not used yet (agent-driven logins).
        assert_eq!(s["state"], "not-yet", "{s}");
        assert_eq!(
            serde_json::json!([s["held"], s["refused"]]),
            serde_json::json!([false, false])
        );
        assert!(s["added"].as_u64().is_some_and(|a| a > 0), "{s}");
        assert_eq!(s["used"], serde_json::Value::Null);
        crate::sites::log_use(
            &i.home,
            &yuki,
            &id,
            &crate::sites::Use {
                at: 2_000,
                agent: "g7".into(),
                row: Some("t7".into()),
                from: "Yuki".into(),
                outcome: "Logged in to login.example.com in this turn's browser.".into(),
            },
        )
        .unwrap();
        crate::sites::note_state(
            &i.home,
            &yuki,
            &id,
            "cant-log-in",
            "refused",
            "the site refused the password",
            3_000,
            true,
        )
        .unwrap();
        let s = &site_facts(&i).await[0];
        assert_eq!(s["used"], serde_json::json!({"at": 2_000, "agent": "g7"}));
        assert_eq!(s["state"], "cant-log-in");
        assert_eq!(s["why"], "the site refused the password");
        assert_eq!(s["at"], 3_000);
        assert_eq!(
            serde_json::json!([s["held"], s["refused"]]),
            serde_json::json!([true, true])
        );
        // Held for another reason, it can be tried again now.
        crate::sites::note_state(
            &i.home,
            &yuki,
            &id,
            "cant-log-in",
            "landed-elsewhere",
            "the login ended on https://sso.example.com",
            3_100,
            true,
        )
        .unwrap();
        let s = &site_facts(&i).await[0];
        assert_eq!(
            serde_json::json!([s["held"], s["refused"]]),
            serde_json::json!([true, false])
        );
    }

    /// Yuki's login on the scripted site, added in Setup, on a home where his
    /// seat card is `(account, msg)`.
    async fn yuki_with_a_site(tag: &str) -> (Install, String, u32, u32) {
        use crate::site_login::tests::{LOGIN, PASSWORD};
        let (i, _, bundle, card) = asked_for_a_site(tag).await;
        submit(
            &i,
            sealed(&bundle, &site_plain(LOGIN, "yuki@example.com", PASSWORD)),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let yuki = vilago_core::HumanId("yuki".into());
        let id = crate::sites::list(&i.home, &yuki)[0].id.clone();
        (i, id, card.account, card.msg)
    }

    fn a_use(at: u64, outcome: &str) -> crate::sites::Use {
        crate::sites::Use {
            at,
            agent: "g7".into(),
            row: Some("t7".into()),
            from: "Yuki".into(),
            outcome: outcome.into(),
        }
    }

    /// **A login's page gets its use log** (#1110 2c, M7): on `site.uses`,
    /// for one of Yuki's own logins, oldest first, and nothing for an id that
    /// isn't his.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_logins_page_gets_its_use_log() {
        let (i, id, account, msg) = yuki_with_a_site("keycard-site-uses").await;
        let yuki = vilago_core::HumanId("yuki".into());
        for (at, said) in [
            (2_000, "Logged in to login.example.com."),
            (2_100, "Refused: no."),
        ] {
            crate::sites::log_use(&i.home, &yuki, &id, &a_use(at, said)).unwrap();
        }
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "site.uses", "request": "u1", "login": id}),
        )
        .await;
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "site.uses", "request": "u2", "login": "nope"}),
        )
        .await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "site.result").await;
        assert_eq!(said.len(), 2, "{said:?}");
        assert_eq!(
            serde_json::json!([said[0]["request"], said[0]["ok"]]),
            serde_json::json!(["u1", true])
        );
        let outcomes: Vec<&str> = said[0]["uses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| u["outcome"].as_str().unwrap())
            .collect();
        assert_eq!(
            outcomes,
            ["Logged in to login.example.com.", "Refused: no."]
        );
        assert_eq!(said[0]["uses"][0]["row"], "t7");
        assert_eq!(
            serde_json::json!([said[1]["request"], said[1]["ok"]]),
            serde_json::json!(["u2", false])
        );
        assert!(said[1].get("uses").is_none(), "{said:?}");
    }

    /// **Log in again, from a Board from before agent-driven logins**, is
    /// told that logging in is the agents' now: nothing runs, and nothing of
    /// the login changes.
    #[tokio::test(flavor = "multi_thread")]
    async fn log_in_again_is_the_agents_now() {
        let (i, id, account, msg) = yuki_with_a_site("keycard-site-again").await;
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "site.again", "request": "a1", "login": id}),
        )
        .await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "site.result").await;
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0]["ok"], false, "{said:?}");
        assert!(
            said[0]["said"]
                .as_str()
                .unwrap_or("")
                .contains("Your agents log in to it themselves now"),
            "{said:?}"
        );
        let yuki = vilago_core::HumanId("yuki".into());
        assert_eq!(crate::sites::state(&i.home, &yuki, &id).state, "not-yet");
    }

    /// **Remove, from Yuki's own seat, deletes his login** (#1110 2c, M7):
    /// answered with nothing to say, and the facts that follow carry it no
    /// more. A login that isn't his is refused, and stays.
    #[tokio::test(flavor = "multi_thread")]
    async fn removing_a_website_login_deletes_only_yukis_own() {
        use crate::site_login::tests::{LOGIN, ORIGIN};
        let (i, id, account, msg) = yuki_with_a_site("keycard-site-remove").await;
        let sam = vilago_core::HumanId("sam".into());
        let sams = crate::sites::add(
            &i.home,
            &sam,
            "sam@example.com",
            LOGIN,
            &[ORIGIN.into()],
            &[ORIGIN.into()],
            "sams-password",
            &[],
            1_000,
        )
        .unwrap();
        let remove = |request: &str, login: &str| {
            serde_json::json!({"v": 1, "kind": "connection.disconnect", "request": request,
                "connection": "site", "account": login})
        };
        on_seat(&i, account, msg, remove("r1", &sams)).await;
        on_seat(&i, account, msg, remove("r2", &id)).await;
        let said =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "connection.result")
                .await;
        assert_eq!(said.len(), 2, "{said:?}");
        assert_eq!(
            serde_json::json!([said[0]["request"], said[0]["ok"]]),
            serde_json::json!(["r1", false])
        );
        assert!(
            said[0]["said"]
                .as_str()
                .unwrap_or("")
                .contains("no such login"),
            "{said:?}"
        );
        assert_eq!(
            crate::sites::list(&i.home, &sam).len(),
            1,
            "Sam's login stays"
        );
        assert_eq!(
            serde_json::json!([said[1]["request"], said[1]["ok"]]),
            serde_json::json!(["r2", true])
        );
        assert_eq!(said[1]["said"], "");
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(crate::sites::list(&i.home, &yuki).is_empty());
        let facts =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "agentconfig.facts")
                .await;
        let last = facts.last().expect("facts followed").to_string();
        assert!(
            !last.contains(&id),
            "the login is still in the facts: {last}"
        );
    }

    /// **A login's page acts only from Yuki's own one-to-one** (#1110 2c): from
    /// a chat that is no longer that, its use log, Log in again and Remove do
    /// nothing, and nothing is answered.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_logins_page_does_nothing_from_a_chat_no_longer_yukis() {
        let (i, id, account, msg) = yuki_with_a_site("keycard-site-page-third").await;
        let (_, g7) = i.agent("g7");
        let sam = deltachat::contact::Contact::lookup_id_by_addr(
            &g7,
            &crate::hermetic::address("sam"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .unwrap();
        let chat = Message::load_from_db(&g7, MsgId::new(msg))
            .await
            .unwrap()
            .get_chat_id();
        g7.sql()
            .execute(
                "INSERT INTO chats_contacts (chat_id, contact_id) VALUES (?, ?)",
                (chat, sam),
            )
            .await
            .unwrap();
        for p in [
            serde_json::json!({"v": 1, "kind": "site.uses", "request": "x1", "login": id}),
            serde_json::json!({"v": 1, "kind": "site.again", "request": "x2", "login": id}),
            serde_json::json!({"v": 1, "kind": "connection.disconnect", "request": "x3",
                "connection": "site", "account": id}),
        ] {
            on_seat(&i, account, msg, p).await;
        }
        for kind in ["site.result", "connection.result"] {
            let said = crate::approvals::deciding::answers_of_kind(&i, account, msg, kind).await;
            assert!(said.is_empty(), "{kind}: {said:?}");
        }
        let yuki = vilago_core::HumanId("yuki".into());
        assert_eq!(crate::sites::list(&i.home, &yuki).len(), 1);
    }

    async fn ring_ready(tag: &str) -> (Install, ChatId, u32, u32) {
        let (i, dm, _bundle, _card) = asked_for_gmail(tag).await;
        a_config(&i);
        crate::pebble::door::open_at(&i.home, "https://door.example").unwrap();
        let (account, msg) = seat_card(&i, "yuki");
        (i, dm, account, msg)
    }

    fn ring(kind: &str, request: &str, agent: Option<&str>) -> serde_json::Value {
        serde_json::json!({"v": 1, "kind": kind, "request": request, "agent": agent})
    }

    /// The token in the link message in `texts`, if there is one.
    fn link_in(texts: &[String]) -> Option<String> {
        texts.iter().find_map(|t| {
            t.split("https://door.example/pebble/")
                .nth(1)
                .map(|rest| rest.chars().take(64).collect())
        })
    }

    async fn ring_said(i: &Install, account: u32, msg: u32) -> Vec<serde_json::Value> {
        crate::approvals::deciding::answers_of_kind(i, account, msg, "pebble.result").await
    }

    /// **Connect sends Yuki his link, and only its hash is kept** (#1023,
    /// LLD §2-3): the card is answered, the facts say on and which agent,
    /// and the token is in none of them.
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_sends_yuki_his_link_and_keeps_only_its_hash() {
        let (i, dm, account, msg) = ring_ready("ring-connect").await;
        on_seat(&i, account, msg, ring("pebble.connect", "p1", None)).await;
        let said = ring_said(&i, account, msg).await;
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(
            (said[0]["request"].clone(), said[0]["ok"].clone()),
            ("p1".into(), true.into())
        );
        let token = link_in(&i.texts("yuki", dm).await).expect("the link message");
        assert_eq!(
            crate::pebble::link::resolve(&i.home, &token).map(|(p, _)| p.0),
            Some("yuki".to_string())
        );
        let facts =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "agentconfig.facts")
                .await;
        let last = facts.last().expect("fresh facts");
        assert_eq!(last["pebble"]["on"], true, "{}", last["pebble"]);
        assert_eq!(last["pebble"]["available"], true);
        assert_eq!(last["pebble"]["agent"], "g7");
        assert!(
            !facts.iter().any(|f| f.to_string().contains(&token)),
            "the token reached the card"
        );
    }

    /// **No door, no link**: said so, and nothing sent.
    #[tokio::test(flavor = "multi_thread")]
    async fn without_the_door_connect_is_refused() {
        let (i, dm, _bundle, _card) = asked_for_gmail("ring-no-door").await;
        a_config(&i);
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(&i, account, msg, ring("pebble.connect", "p1", None)).await;
        let said = ring_said(&i, account, msg).await;
        assert_eq!(said[0]["ok"], false);
        assert_eq!(said[0]["said"], "The ring isn't set up on this install.");
        assert!(link_in(&i.texts("yuki", dm).await).is_none());
        assert!(crate::pebble::link::of(&i.home, &vilago_core::HumanId("yuki".into())).is_none());
    }

    /// **New link replaces the old one; Disconnect ends it** (LLD §3): each
    /// old link message is deleted for everyone, and the facts say off.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_link_replaces_the_old_and_disconnect_ends_it() {
        let (i, dm, account, msg) = ring_ready("ring-renew").await;
        on_seat(&i, account, msg, ring("pebble.connect", "p1", None)).await;
        let first = link_in(&i.texts("yuki", dm).await).unwrap();
        on_seat(&i, account, msg, ring("pebble.renew", "p2", None)).await;
        let texts = i.texts("yuki", dm).await;
        let second = link_in(&texts).unwrap();
        assert_ne!(first, second);
        assert!(
            !texts.iter().any(|t| t.contains(&first)),
            "the old link message stayed"
        );
        assert!(crate::pebble::link::resolve(&i.home, &first).is_none());
        on_seat(&i, account, msg, ring("pebble.disconnect", "p3", None)).await;
        assert!(crate::pebble::link::resolve(&i.home, &second).is_none());
        assert!(
            link_in(&i.texts("yuki", dm).await).is_none(),
            "the link message stayed"
        );
        let facts =
            crate::approvals::deciding::answers_of_kind(&i, account, msg, "agentconfig.facts")
                .await;
        assert_eq!(facts.last().unwrap()["pebble"]["on"], false);
        let said = ring_said(&i, account, msg).await;
        assert!(said.iter().all(|s| s["ok"] == true), "{said:?}");
    }

    /// **Notes go to one of Yuki's own agents, and nobody else's**.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_ring_goes_only_to_yukis_own_agent() {
        let (i, _dm, account, msg) = ring_ready("ring-agent").await;
        on_seat(&i, account, msg, ring("pebble.connect", "p1", Some("nope"))).await;
        on_seat(&i, account, msg, ring("pebble.connect", "p2", None)).await;
        on_seat(&i, account, msg, ring("pebble.agent", "p3", Some("g7"))).await;
        on_seat(&i, account, msg, ring("pebble.agent", "p4", Some("nope"))).await;
        let said = ring_said(&i, account, msg).await;
        let ok: Vec<_> = said
            .iter()
            .map(|s| (s["request"].clone(), s["ok"].clone()))
            .collect();
        assert_eq!(
            ok,
            vec![
                ("p1".into(), false.into()),
                ("p2".into(), true.into()),
                ("p3".into(), true.into()),
                ("p4".into(), false.into()),
            ]
        );
    }

    /// **The link never reaches a turn** (Review Focus 5): sent as a chat
    /// line, never recorded, so the next turn is shown none of it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_link_reaches_no_turn() {
        let (mut i, dm, account, msg) = ring_ready("ring-no-turn").await;
        let rt = Arc::new(crate::hermetic::Says::new("ok"));
        let r = rt.clone();
        i.answer_with(
            move |_, phase| -> Arc<dyn vilago_core::Runtime + Send + Sync> {
                match phase {
                    crate::turn_types::Phase::Answer => r.clone(),
                    _ => Arc::new(crate::hermetic::Says::new("")),
                }
            },
        );
        on_seat(&i, account, msg, ring("pebble.connect", "p1", None)).await;
        let token = link_in(&i.texts("yuki", dm).await).unwrap();
        i.says("yuki", dm, "what was that link?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let asks = rt.asks();
        assert!(!asks.is_empty(), "no turn ran");
        for a in asks {
            assert!(!a.message.contains(&token), "{}", a.message);
            assert!(!format!("{:?}", a.history).contains(&token));
        }
    }

    async fn asked_for_gmail(tag: &str) -> (Install, ChatId, Bundle, Card) {
        let i = Install::new(tag, &[("yuki", &["g7"])]).await;
        let asked = vilago_tools::Registry::standard()
            .call(
                &ctx_for(&i, "g7", Requester::Owner),
                "set_up",
                &serde_json::json!({"kind": "gmail"}),
            )
            .text()
            .to_string();
        assert!(
            asked.contains("open Setup for your person, to set up Gmail & Gcal"),
            "{asked}"
        );
        let dm = i.one_to_one("yuki", "g7").await;
        cards_sent(&i).await;
        assert_eq!(opened_flow(&i, "yuki").await, "gmail");
        let bundle = request_bundle(&i, "yuki", "gmail", None)
            .await
            .expect("a bundle was posted");
        let card = the_card(&i, "yuki");
        (i, dm, bundle, card)
    }

    fn mode_of(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// **Gmail & Gcal, set up in the Tasks app** (#445, #806): the address
    /// and the app password -- as Google shows it, in groups -- sealed on
    /// Yuki's seat card, are kept 0600 in Yuki's capabilities config directory,
    /// under the names the mail and calendar tools read. No provider is
    /// recorded, Yuki is told, and the tool then says it is already set up
    /// rather than opening Setup again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_gmail_password_from_the_app_writes_the_two_files_0600() {
        let (i, dm, bundle, card) = asked_for_gmail("keycard-gmail").await;
        let plain = serde_json::json!({"secret_type": "google-app-password", "provider": "gmail",
            "secret": "abcd efgh ijkl mnop", "account": " yuki@gmail.com "})
        .to_string();
        assert!(
            submit(
                &i,
                sealed(&bundle, &plain),
                card.account,
                MsgId::new(card.msg)
            )
            .await
        );
        let r = results(&i, &card).await;
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0]["provider"]["ok"], true, "{r:?}");

        let yuki = vilago_core::HumanId("yuki".into());
        let dir = capabilities_config_dir(&i.home, &yuki);
        assert_eq!(
            dir,
            i.home
                .join("h")
                .join("yuki")
                .join("capabilities")
                .join("config")
        );
        let password = dir.join(crate::connections::GOOGLE_APP_PASSWORD_FILE);
        let account = dir.join(crate::connections::GOOGLE_ACCOUNT_FILE);
        assert_eq!(
            std::fs::read_to_string(&password).unwrap(),
            "abcdefghijklmnop\n"
        );
        assert_eq!(
            std::fs::read_to_string(&account).unwrap(),
            "yuki@gmail.com\n"
        );
        assert_eq!((mode_of(&password), mode_of(&account)), (0o600, 0o600));
        assert!(recorded(&i).is_empty(), "a provider was recorded for it");
        assert!(
            !handoff_key(&i, &bundle.handoff).exists(),
            "the handoff key outlived its use"
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter().any(|t| t.contains("Gmail & Gcal is set up")),
            "{said:?}"
        );

        let again = vilago_tools::Registry::standard()
            .call(
                &ctx_for(&i, "g7", Requester::Owner),
                "set_up",
                &serde_json::json!({"kind": "gmail"}),
            )
            .text()
            .to_string();
        assert!(again.contains("already has Gmail & Gcal set up"), "{again}");
    }

    /// **What is not an address and an app password is kept nowhere**, and
    /// the app is told (#806).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_gmail_secret_with_a_bad_shape_writes_nothing() {
        let (i, _, bundle, card) = asked_for_gmail("keycard-gmail-bad").await;
        let plain = serde_json::json!({"secret_type": "google-app-password", "provider": "gmail",
            "secret": "abcd efgh", "account": "yuki@gmail.com"})
        .to_string();
        submit(
            &i,
            sealed(&bundle, &plain),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let r = results(&i, &card).await;
        assert_eq!(r[0]["provider"]["ok"], false, "{r:?}");
        let dir = capabilities_config_dir(&i.home, &vilago_core::HumanId("yuki".into()));
        assert!(!dir
            .join(crate::connections::GOOGLE_APP_PASSWORD_FILE)
            .exists());
        assert!(!dir.join(crate::connections::GOOGLE_ACCOUNT_FILE).exists());
    }

    /// Waits up to `within` for the harness to have posted `n` results into
    /// the card, and returns them.
    async fn results_within(
        i: &Install,
        card: &Card,
        n: usize,
        within: std::time::Duration,
    ) -> Vec<serde_json::Value> {
        let until = std::time::Instant::now() + within;
        loop {
            let r = results(i, card).await;
            if r.len() >= n || std::time::Instant::now() > until {
                return r;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// **A slow check does not hold the event loop** (#441): the update is
    /// recognised as a board card's and handed off at once (#805: a seat
    /// card's, by `board::hand_off_tap`), and its result arrives when the
    /// provider has answered.
    ///
    /// **Shown by order, not by a stopwatch** (#848), **with the provider held
    /// by the test** (#987): the hand-off returns, and the check is then found
    /// inside the provider with no result posted -- which a check held on the
    /// caller could not do. It said "within 500 ms", and then raced a 10 s
    /// provider against a 30 s wait, both of which a loaded machine outlasts.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_key_check_is_handed_off_the_event_loop() {
        let (url, _, mut at_provider, release) = a_provider_held(true);
        let i = asked("keycard-handoff", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        arrives(
            &i,
            card.account,
            MsgId::new(card.msg),
            serde_json::json!({ "payload": sealed(&bundle, &a_key()) }),
        )
        .await;
        let handed = crate::board::hand_off_tap(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            card.account,
            MsgId::new(card.msg),
        );
        assert!(handed.is_some(), "a seat card's update was not recognised");
        reached(&mut at_provider).await;
        assert!(
            results(&i, &card).await.is_empty(),
            "answered while the provider was held"
        );
        drop(release);
        let r = results_within(&i, &card, 1, std::time::Duration::from_secs(60)).await;
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0]["provider"]["ok"], true, "{r:?}");
        assert!(
            crate::board::hand_off_tap(
                vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
                card.account,
                MsgId::new(card.msg + 1000)
            )
            .is_none(),
            "another message was taken for a seat card"
        );
    }

    /// **One card's updates are handled one at a time** (#441): handed off
    /// twice at once -- each held between reading the card's taps and moving
    /// its cursor (`board::tap_waits`), so the second reads while the first
    /// could not have moved it, and the first then held inside the provider
    /// by the test (#987) -- the one submission is answered once, not taken
    /// by both.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_hand_offs_of_one_card_answer_its_submission_once() {
        let (url, seen, mut at_provider, release) = a_provider_held(true);
        let i = asked("keycard-handoff-twice", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        arrives(
            &i,
            card.account,
            MsgId::new(card.msg),
            serde_json::json!({ "payload": sealed(&bundle, &a_key()) }),
        )
        .await;
        // Both handlings awaited, so the count below is final rather than
        // what had arrived after a 10 s wait (#683).
        let hand_off = || {
            crate::board::hand_off_tap(
                vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
                card.account,
                MsgId::new(card.msg),
            )
            .expect("a seat card")
        };
        crate::board::tap_waits(&i.home)
            .lock()
            .unwrap()
            .insert(i.home.clone());
        let (first, second) = (hand_off(), hand_off());
        reached(&mut at_provider).await;
        drop(release);
        for h in [first, second] {
            h.await.expect("the handling");
        }
        crate::board::tap_waits(&i.home)
            .lock()
            .unwrap()
            .remove(&i.home);
        let r = results(&i, &card).await;
        assert!(!r.is_empty(), "the submission was not answered");
        assert_eq!(r.len(), 1, "the submission was answered twice: {r:?}");
        assert_eq!(r[0]["provider"]["ok"], true, "{r:?}");
        assert_eq!(seen.lock().unwrap().len(), 1, "the key was checked twice");
    }

    /// **A panic while handling a card still answers it** (`deploy`,
    /// reviewing #461): the card is told the harness is unavailable, rather
    /// than left on "Checking". On a seat card (#805) too, where the board's
    /// own hand-off would only put the facts back.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_panic_while_handling_a_card_tells_the_card() {
        let (url, _) = a_provider(true);
        let i = asked("keycard-panic", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        panics_for().lock().unwrap().insert(card.handoff.clone());
        arrives(
            &i,
            card.account,
            MsgId::new(card.msg),
            serde_json::json!({ "payload": sealed(&bundle, &a_key()) }),
        )
        .await;
        crate::board::hand_off_tap(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            card.account,
            MsgId::new(card.msg),
        )
        .expect("a seat card")
        .await
        .unwrap();
        // A hang guard only: the handling was awaited above (#987).
        let r = results_within(&i, &card, 1, std::time::Duration::from_secs(60)).await;
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0]["handoff"], card.handoff.as_str(), "{r:?}");
        assert_eq!(r[0]["opened"], false, "{r:?}");
        assert_eq!(r[0]["reason"], "unavailable", "{r:?}");
        assert!(recorded(&i).is_empty());
    }

    /// **Two cards with the same account and message number do not wait on
    /// each other** (`deploy`, gating #463): every install numbers them from
    /// 1, so a lock keyed on them made one test's card queue behind
    /// another's provider check. Card A's provider takes 10 s; card B's
    /// answers at once, and B is answered while A is still waiting.
    ///
    /// **The order is asserted, not a time** (#848). This said "B within
    /// 1.5 s", and under load B took 2.2-4.4 s -- in deploy's gate of plain
    /// main too -- with nothing shared. A shared lock puts B AFTER A, which
    /// is what is checked.
    ///
    /// **A is surely inside its check first, held there** (#987): its
    /// provider is held by the test until B is answered, so any lock A's
    /// handling takes is held while B is handed off. A's 10 s provider did not
    /// make sure of that, and under load B's 9 s ran out.
    #[tokio::test(flavor = "multi_thread")]
    async fn cards_of_two_installs_do_not_share_a_lock() {
        let (slow, _, mut at_provider, release) = a_provider_held(true);
        let (fast, _) = a_provider(true);
        let a = asked("keycard-lock-a", &slow).await;
        let b = asked("keycard-lock-b", &fast).await;
        let mut cards = Vec::new();
        for i in [&a, &b] {
            let dm = i.one_to_one("yuki", "k1").await;
            cards_sent(i).await;
            let bundle = their_card(i, "yuki", dm).await;
            let card = the_card(i, "yuki");
            arrives(
                i,
                card.account,
                MsgId::new(card.msg),
                serde_json::json!({ "payload": sealed(&bundle, &a_key()) }),
            )
            .await;
            cards.push(card);
        }
        assert_eq!(
            (cards[0].account, cards[0].msg),
            (cards[1].account, cards[1].msg),
            "the two cards must share the numbers a lock was keyed on, or this test shows nothing"
        );
        assert_ne!(cards[0].handoff, cards[1].handoff);
        let hand_off = |i: &Install, card: &Card| {
            crate::board::hand_off_tap(
                vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
                card.account,
                MsgId::new(card.msg),
            )
            .is_some()
        };
        assert!(hand_off(&a, &cards[0]));
        reached(&mut at_provider).await;
        assert!(hand_off(&b, &cards[1]));
        let r = results_within(&b, &cards[1], 1, std::time::Duration::from_secs(60)).await;
        assert_eq!(
            r.len(),
            1,
            "card B was not answered while A was held: {r:?}"
        );
        let a_answered = results(&a, &cards[0]).await;
        assert!(
            a_answered.is_empty(),
            "card A was answered while its provider was held: {a_answered:?}"
        );
        drop(release);
        let a_answered = results_within(&a, &cards[0], 1, std::time::Duration::from_secs(60)).await;
        assert_eq!(a_answered.len(), 1, "card A, once released: {a_answered:?}");
    }

    /// **A person's own OpenAI key wins over the install's `[realtime]`**
    /// (#837, Yuki 2026-10-05); the install's answers a person without one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_persons_own_openai_key_wins_over_the_installs_realtime() {
        let i = Install::new("keycard-openai-cfg", &[("yuki", &["k1"])]).await;
        let yuki = vilago_core::HumanId("yuki".into());
        crate::providers::ChatProviders::open(&i.home)
            .add(
                &yuki,
                "openai-yuki",
                crate::providers::Added {
                    kind: "openai-compatible".into(),
                    base_url: "https://api.openai.com/v1".into(),
                    model: "gpt-live-1.2".into(),
                    backend: Some("openai-live".into()),
                    keyless: false,
                    context: None,
                },
                1,
            )
            .unwrap();
        let chat_key = i
            .home
            .join(crate::providers::key_file(&yuki, "openai-yuki"));
        std::fs::create_dir_all(chat_key.parent().unwrap()).unwrap();
        std::fs::write(&chat_key, "sk-personal\n").unwrap();
        std::fs::write(i.home.join("secrets").join("openai"), "sk-the-installs\n").unwrap();
        let cfg: config::Config =
            toml::from_str("[providers]\n\n[realtime]\napi_key_file = \"secrets/openai\"\n")
                .unwrap();
        let (_, key, _, _) = crate::calls::can_take_a_call(&cfg, &i.home, &yuki).unwrap();
        assert_eq!(key.secret(), &vilago_core::Secret::from("sk-personal"));
        crate::providers::ChatProviders::open(&i.home)
            .remove(&yuki, "openai-yuki", 2)
            .unwrap();
        let (_, key, _, _) = crate::calls::can_take_a_call(&cfg, &i.home, &yuki).unwrap();
        assert_eq!(key.secret(), &vilago_core::Secret::from("sk-the-installs"));
    }

    /// **A key the provider refuses records nothing** and is written
    /// nowhere; the card is told.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_key_records_nothing() {
        let (url, seen) = a_provider(false);
        let i = asked("keycard-refused", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        submit(
            &i,
            sealed(&bundle, &a_key()),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        assert_eq!(seen.lock().unwrap().len(), 1, "the provider was asked");
        let r = results(&i, &card).await;
        assert_eq!(r[0]["opened"], true, "{r:?}");
        assert_eq!(r[0]["provider"]["ok"], false, "{r:?}");
        assert!(recorded(&i).is_empty(), "a refused key was recorded");
        assert!(
            !i.home.join("secrets").join("yuki-openrouter-yuki").exists(),
            "and written"
        );
    }

    /// **A submission for another card's handoff is unopenable** (#805,
    /// deploy on #801): Yuki's Tasks card is sent one sealed with the bundle
    /// Sam's card was given. Yuki's card is answered `unopenable` for it,
    /// nothing is kept, the provider is not asked, and Sam's handoff is not
    /// touched: Sam's own card still adds his key with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_submission_for_another_cards_handoff_is_unopenable() {
        let (url, seen) = a_provider(true);
        let i = asked("keycard-other", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        let _ = i.one_to_one("sam", "s1").await;
        cards_sent(&i).await;
        their_card(&i, "yuki", dm).await;
        let sams = request_bundle(&i, "sam", "openrouter", None).await.unwrap();
        let card = the_card(&i, "yuki");
        submit(
            &i,
            sealed(&sams, &a_key()),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        assert_eq!(
            results(&i, &card).await,
            [
                serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": sams.handoff,
                "opened": false, "reason": "unopenable"})
            ]
        );
        assert!(recorded(&i).is_empty());
        assert!(seen.lock().unwrap().is_empty(), "the provider was asked");
        assert!(
            handoff_key(&i, &sams.handoff).exists(),
            "Sam's handoff was used by Yuki's card"
        );
        let sams_card = the_card(&i, "sam");
        submit(
            &i,
            sealed(&sams, &a_key()),
            sams_card.account,
            MsgId::new(sams_card.msg),
        )
        .await;
        assert_eq!(results(&i, &sams_card).await[0]["provider"]["ok"], true);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    /// **A bundle of another card is refused and stores nothing** (deploy on
    /// #801): Yuki's two seat cards, his one-to-ones with k1 and k2, each
    /// asked for OpenRouter. What is sealed with k2's card's bundle and
    /// submitted on k1's is answered `unopenable` there; nothing is kept, and
    /// k2's handoff is left for k2's card.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_bundle_of_another_card_is_refused_and_stores_nothing() {
        let (url, seen) = a_provider(true);
        let i = Install::new("keycard-other-card", &[("yuki", &["k1", "k2"])]).await;
        reach_providers_at(&i.home, &url);
        let k2 = i.agent("k2").0.key();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &k2, &[])
            .await
            .unwrap();
        let k2s = {
            let slug = crate::board::card_conv(
                &i.st.registry,
                &crate::rooms::seat_of(&i.st.registry, &k2).unwrap(),
            )
            .slug();
            crate::board::cards(&i.home).load().by_conv[&slug].clone()
        };
        let nonce = a_nonce();
        on_seat(
            &i,
            k2s.account,
            k2s.msg,
            serde_json::json!({"v": 1, "kind": "handoff.request", "flow": "openrouter",
                "nonce": nonce}),
        )
        .await;
        let theirs = posted(&i, &card_at(k2s.account, k2s.msg, ""), "handoff.bundle").await;
        assert_eq!(theirs.len(), 1, "{theirs:?}");
        let bundle = Bundle {
            v: 1,
            handoff: theirs[0]["handoff"].as_str().unwrap().into(),
            identity_pk: Handoffs::open(&i.home).unwrap().identity_pk().unwrap(),
            handoff_pk: theirs[0]["handoff_pk"].as_str().unwrap().into(),
            expires_at: theirs[0]["expires_at"].as_u64().unwrap(),
            handoff_sig: theirs[0]["handoff_sig"].as_str().unwrap().into(),
        };
        request_bundle(&i, "yuki", "openrouter", None)
            .await
            .unwrap();
        let k1s = the_card(&i, "yuki");
        assert_ne!((k1s.account, k1s.msg), (k2s.account, k2s.msg), "two cards");
        submit(
            &i,
            sealed(&bundle, &a_key()),
            k1s.account,
            MsgId::new(k1s.msg),
        )
        .await;
        let r = results(&i, &k1s).await;
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(
            (&r[0]["handoff"], &r[0]["reason"]),
            (
                &serde_json::json!(bundle.handoff),
                &serde_json::json!("unopenable")
            )
        );
        assert!(recorded(&i).is_empty(), "a key was kept");
        assert!(seen.lock().unwrap().is_empty(), "the provider was asked");
        assert!(handoff_key(&i, &bundle.handoff).exists());
    }

    /// **The bundle a seat card is posted is signed for that card alone**
    /// (#1025's 10-25 item): over the card's own id, as every update is
    /// (#1065). So on any other card, another person's seat card included,
    /// it does not verify, and the page never seals to it (`app.test.mjs`,
    /// "a seat card seals only to a bundle signed for it").
    #[tokio::test(flavor = "multi_thread")]
    async fn the_bundle_a_seat_card_is_posted_is_signed_for_that_card_alone() {
        let i = Install::new(
            "keycard-bundle-its-card",
            &[("yuki", &["k1"]), ("sam", &["s1"])],
        )
        .await;
        request_bundle(&i, "yuki", "openrouter", None)
            .await
            .unwrap();
        request_bundle(&i, "sam", "openrouter", None).await.unwrap();
        let (yukis, sams) = (seat_card(&i, "yuki"), seat_card(&i, "sam"));
        let ids = crate::board::cards(&i.home).load();
        let id_of = |(account, msg): (u32, u32)| ids.id_of(account, msg).unwrap();
        let (yukis_id, sams_id) = (id_of(yukis), id_of(sams));
        assert!(
            yukis_id.len() == 32 && vilago_board::is_card_id(&yukis_id) && yukis_id != sams_id,
            "{yukis_id:?}, {sams_id:?}"
        );
        let raw = i.accounts[&yukis.0]
            .get_webxdc_status_updates(
                MsgId::new(yukis.1),
                deltachat::webxdc::StatusUpdateSerial::new(0),
            )
            .await
            .unwrap();
        let bundles: Vec<serde_json::Value> = serde_json::from_str::<Vec<serde_json::Value>>(&raw)
            .unwrap()
            .into_iter()
            .map(|u| u["payload"].clone())
            .filter(|p| p["kind"] == "handoff.bundle")
            .collect();
        assert_eq!(bundles.len(), 1, "{bundles:?}");
        let b = &bundles[0];
        let n = b["sig"]["n"].as_u64().expect("the bundle is signed");
        let handoffs = Handoffs::open(&i.home).unwrap();
        let signed_for = |card: &str| {
            handoffs
                .sign_update(&vilago_board::signed_message(card, n, b).unwrap())
                .unwrap()
        };
        let s = b["sig"]["s"].as_str().unwrap();
        assert_eq!(s, signed_for(&yukis_id), "not signed for Yuki's own card");
        assert_ne!(s, signed_for(&sams_id), "signed for Sam's card");
        assert_ne!(s, signed_for(""), "signed for no card");
    }

    /// **An update to any other message is not a submission**, even one
    /// sealed correctly for Yuki's own handoff.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_submission_to_another_app_is_ignored() {
        let (url, seen) = a_provider(true);
        let i = asked("keycard-elsewhere", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        // Another app in the same chat, from the same agent.
        let (inst, k1) = i.agent("k1");
        let chat = open_seat(&k1, &i.st.registry, &inst.key()).await.unwrap();
        let mut m = Message::new(Viewtype::Webxdc);
        m.set_file_from_bytes(&k1, "review.xdc", &vilago_reviewer::card(false).unwrap())
            .unwrap();
        let other = chat::send_msg(&k1, chat, &mut m).await.unwrap();
        let handled = submit(&i, sealed(&bundle, &a_key()), inst.account, other).await;
        assert!(
            !handled,
            "an update to another app was taken as a key card's"
        );
        assert!(recorded(&i).is_empty());
        assert!(seen.lock().unwrap().is_empty());
        assert!(handoff_key(&i, &bundle.handoff).exists());
    }

    /// **A chat that has gained a third member is no longer the person's
    /// one-to-one**, and a submission from it is refused and its handoff
    /// destroyed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_submission_from_a_chat_with_a_third_member_is_refused() {
        let (url, seen) = a_provider(true);
        let i = asked("keycard-third", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        // Sam, added to k1's copy of the chat behind dc-core's back: nothing
        // in dc-core adds a member to a single chat, which is why this is
        // checked anyway rather than assumed.
        let (_, k1) = i.agent("k1");
        let sam = deltachat::contact::Contact::lookup_id_by_addr(
            &k1,
            &crate::hermetic::address("sam"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .unwrap();
        let chat = Message::load_from_db(&k1, MsgId::new(card.msg))
            .await
            .unwrap()
            .get_chat_id();
        k1.sql()
            .execute(
                "INSERT INTO chats_contacts (chat_id, contact_id) VALUES (?, ?)",
                (chat, sam),
            )
            .await
            .unwrap();
        submit(
            &i,
            sealed(&bundle, &a_key()),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let r = results(&i, &card).await;
        assert_eq!(r[0]["opened"], false, "{r:?}");
        assert_eq!(r[0]["reason"], "unopenable");
        assert!(recorded(&i).is_empty());
        assert!(seen.lock().unwrap().is_empty());
        assert!(
            !handoff_key(&i, &bundle.handoff).exists(),
            "the handoff was left usable"
        );
    }

    /// **A chat that has changed is refused even after a key was added**:
    /// the hostile answer, not "already used", which is what a card whose
    /// handoff is spent would otherwise be told.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_changed_chat_is_refused_even_after_a_key_was_added() {
        let (url, _) = a_provider(true);
        let i = asked("keycard-after", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        let once = sealed(&bundle, &a_key());
        submit(&i, once.clone(), card.account, MsgId::new(card.msg)).await;
        assert_eq!(results(&i, &card).await[0]["provider"]["ok"], true);

        let (_, k1) = i.agent("k1");
        let sam = deltachat::contact::Contact::lookup_id_by_addr(
            &k1,
            &crate::hermetic::address("sam"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .unwrap();
        let chat = Message::load_from_db(&k1, MsgId::new(card.msg))
            .await
            .unwrap()
            .get_chat_id();
        k1.sql()
            .execute(
                "INSERT INTO chats_contacts (chat_id, contact_id) VALUES (?, ?)",
                (chat, sam),
            )
            .await
            .unwrap();
        submit(&i, once, card.account, MsgId::new(card.msg)).await;
        let r = results(&i, &card).await;
        assert_eq!(r.len(), 2, "{r:?}");
        assert_eq!(r[1]["opened"], false, "{r:?}");
        assert_eq!(r[1]["reason"], "unopenable", "{r:?}");
    }

    /// **Nothing an old key card says reaches a turn**: `record_app_updates`
    /// writes nothing for it, even an update with `info` a person would see.
    /// Gmail & Gcal's key card, the last one sent before #805.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_cards_updates_never_reach_the_room_record() {
        let i = Install::new("keycard-quiet", &[("yuki", &["g7"])]).await;
        let dm = i.one_to_one("yuki", "g7").await;
        i.says("yuki", dm, "hello").await;
        i.deliver().await;
        let (inst, _) = i.agent("g7");
        let (bundle, id) = old_key_card(&i, "g7", "gmail", vilago_core::now()).await;
        let card = card_at(inst.account, id.to_u32(), &bundle.handoff);
        arrives(
            &i,
            card.account,
            MsgId::new(card.msg),
            serde_json::json!({"payload": {"v": 1, "kind": "keycard.request_fresh"},
                "info": "asked for a fresh card to add a provider key"}),
        )
        .await;
        let wakes = record_app_updates(
            &i.home,
            &i.accounts,
            &i.st.registry,
            card.account,
            MsgId::new(card.msg),
        )
        .await
        .unwrap();
        assert!(wakes.is_empty());
        let conv = ConvId::direct(
            &crate::hermetic::address("g7"),
            &crate::hermetic::address("yuki"),
        );
        let appsaid = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.kind, EventKind::AppSaid { .. }))
            .count();
        assert_eq!(appsaid, 0, "the key card's update reached the room record");
    }

    /// **An old key card's submission reaches nothing a turn reads** (#1578):
    /// with the event loop's branch for key cards gone, a key card's update
    /// goes where every app's does -- the zone reports, the board's
    /// hand-off, `record_app_updates`, in the loop's order -- and none takes
    /// it: it isn't a board card's, it's no `AppSaid`, and what it sealed is
    /// in no harness file. A card on somebody's phone can still post one.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_old_key_cards_submission_reaches_nothing_a_turn_reads() {
        const SEALED: &str = "SEALEDBYANOLDKEYCARD";
        let i = Install::new("keycard-old-quiet", &[("yuki", &["k1"])]).await;
        let dm = i.one_to_one("yuki", "k1").await;
        i.says("yuki", dm, "hello").await;
        i.deliver().await;
        let (inst, _) = i.agent("k1");
        let (bundle, id) = old_key_card(&i, "k1", "openrouter", vilago_core::now()).await;
        arrives(
            &i,
            inst.account,
            id,
            serde_json::json!({
                "payload": {"v": 1, "kind": "handoff.submit", "handoff": bundle.handoff,
                    "sealed": SEALED},
                "info": format!("added a key: {SEALED}"),
                "summary": SEALED,
            }),
        )
        .await;
        // As `serve`'s event loop hands an app's update on.
        crate::zone_reports::record_zone_reports(
            &i.home,
            &i.accounts,
            &i.st.registry,
            inst.account,
            id,
        )
        .await
        .unwrap();
        assert!(
            crate::board::hand_off_tap(
                vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
                inst.account,
                id
            )
            .is_none(),
            "taken for a board card"
        );
        let wakes = record_app_updates(&i.home, &i.accounts, &i.st.registry, inst.account, id)
            .await
            .unwrap();
        assert!(wakes.is_empty());
        let conv = ConvId::direct(
            &crate::hermetic::address("k1"),
            &crate::hermetic::address("yuki"),
        );
        let said: Vec<String> = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::AppSaid { info, .. } => Some(info),
                _ => None,
            })
            .collect();
        assert!(
            said.is_empty(),
            "the old card's update reached the room record: {said:?}"
        );
        // **A sentinel in a place the old skip passed over** (#1619). j2's
        // note put it in `state::instance_dir(...)` — but that is
        // `h/<human>/<agent>/workspace`, which the old top-level skip never
        // reached either, so a test there passes on both trees and proves
        // nothing. MEASURED: with the old skip put back the test was green.
        // The narrowing is about `agents/` and `people/` themselves, so the
        // sentinel goes where dc-core keeps no file of its own: a person's
        // folder, beside their accounts.
        // A folder of its own in a person's accounts folder is read too, not
        // just a file sitting directly in it (#1647 review).
        let notes = i.home.join("people").join("yuki").join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("x.txt"), b"a note").unwrap();
        assert!(
            super::look_alikes::harness_files(&i.home).contains(&notes.join("x.txt")),
            "the scan skipped a folder inside a person's accounts folder"
        );
        let sentinel = i.home.join("people").join("yuki").join("sentinel.txt");
        std::fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
        std::fs::write(&sentinel, b"a sentinel").unwrap();
        let seen = super::look_alikes::harness_files(&i.home);
        assert!(
            seen.contains(&sentinel),
            "the scan skipped a person's own folder: {seen:?}"
        );
        // And an agent's own tree is reached too, which it always was.
        let workspace = crate::state::instance_dir(&i.home, &inst.key()).join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("note.txt"), b"a note").unwrap();
        assert!(
            super::look_alikes::harness_files(&i.home).contains(&workspace.join("note.txt")),
            "the scan skipped an agent's workspace"
        );
        // In no harness file: dc-core's accounts hold the update itself.
        let mut read = 0;
        for p in super::look_alikes::harness_files(&i.home) {
            read += 1;
            let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).to_string();
            assert!(
                !text.contains(SEALED),
                "what it sealed is in {}",
                p.display()
            );
        }
        assert!(read > 3, "the harness's files were not read: {read}");
    }

    /// **Nothing a seat card carries reaches a timeline** (#805): a key
    /// typed into the Tasks app's Setup, asked for, sealed and submitted on
    /// Yuki's seat card -- each update with `info` a person would see -- is
    /// recorded nowhere a turn reads: no `AppSaid`, and the key itself in no
    /// harness file but the one it is kept in.
    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_a_seat_card_carries_reaches_a_timeline() {
        let (url, _) = a_provider(true);
        let i = asked("keycard-seat-quiet", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        let mut submission = sealed(&bundle, &a_key());
        submission["info"] = "a key for OpenRouter, typed in the Tasks app".into();
        arrives(
            &i,
            card.account,
            MsgId::new(card.msg),
            serde_json::json!({"payload": submission, "info": "added a key"}),
        )
        .await;
        let wakes = record_app_updates(
            &i.home,
            &i.accounts,
            &i.st.registry,
            card.account,
            MsgId::new(card.msg),
        )
        .await
        .unwrap();
        assert!(wakes.is_empty());
        crate::work::on_card_tap(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            card.account,
            MsgId::new(card.msg),
            crate::board::applying(&i.home),
        )
        .await
        .unwrap();
        i.deliver().await;
        assert_eq!(results(&i, &card).await[0]["provider"]["ok"], true);
        let conv = ConvId::direct(
            &crate::hermetic::address("k1"),
            &crate::hermetic::address("yuki"),
        );
        let appsaid = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.kind, EventKind::AppSaid { .. }))
            .count();
        assert_eq!(appsaid, 0, "the seat card's update reached the room record");
        let kept = i.home.join("secrets").join("yuki-openrouter-yuki");
        let mut read = 0;
        for p in super::look_alikes::harness_files(&i.home) {
            // The one file it is kept in, and no other.
            if p == kept {
                continue;
            }
            read += 1;
            let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).to_string();
            assert!(!text.contains(KEY), "the key is in {}", p.display());
        }
        assert!(read > 3, "the harness's files were not read: {read}");
    }

    /// **Only the person asks.** A turn started by somebody else cannot.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_the_owner_can_ask_for_a_card() {
        let i = Install::new("keycard-owner", &[("yuki", &["k1"])]).await;
        let out = vilago_tools::Registry::standard().call(
            &ctx_for(
                &i,
                "k1",
                Requester::Other {
                    address: "sam@x".into(),
                    party: None,
                },
            ),
            "add_provider",
            &serde_json::json!({"kind": "openrouter"}),
        );
        assert!(!out.is_ok(), "{out:?}");
        assert!(KeyCards::open(&i.home)
            .unwrap()
            .unsent()
            .unwrap()
            .is_empty());
    }

    /// A stand-in image endpoint: every generation gets one 1x1 PNG back,
    /// and each request is recorded as its bearer token and the model it
    /// asked for: `Bearer <key> for <model>`.
    fn an_image_endpoint() -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead as _, Read as _, Write as _};
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", l.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_string();
                    if t.is_empty() {
                        break;
                    }
                    let lower = t.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length: ") {
                        len = v.parse().unwrap_or(0);
                    }
                    if lower.starts_with("authorization: ") {
                        s2.lock()
                            .unwrap()
                            .push(t["authorization: ".len()..].to_string());
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                // And which model it asked for, beside the token.
                let model = serde_json::from_slice::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|v| v["model"].as_str().map(str::to_string))
                    .unwrap_or_default();
                if let Some(last) = s2.lock().unwrap().last_mut() {
                    last.push_str(&format!(" for {model}"));
                }
                let reply = format!(
                    r#"{{"choices":[{{"message":{{"content":"","images":[{{"image_url":{{"url":"data:image/png;base64,{PNG}"}}}}]}}}}]}}"#
                );
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        (url, seen)
    }

    /// Yuki's OpenRouter key, as the card adds it: recorded in
    /// `providers.jsonl` at `url`, and kept in its key file.
    fn yuki_added_openrouter(i: &Install, url: &str) {
        let yuki = vilago_core::HumanId("yuki".into());
        let name = vilago_core::keycards::provider_kind("openrouter")
            .unwrap()
            .name_for(&yuki);
        crate::providers::ChatProviders::open(&i.home)
            .add(
                &yuki,
                &name,
                crate::providers::Added {
                    kind: "openai-compatible".into(),
                    base_url: url.into(),
                    model: "z-ai/glm-5.3-flash".into(),
                    backend: None,
                    keyless: false,
                    context: None,
                },
                1,
            )
            .unwrap();
        let path = i.home.join(crate::providers::key_file(&yuki, &name));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("{KEY}\n")).unwrap();
    }

    /// **A key added from the card makes pictures** (#407), for its person's
    /// agents and nobody else's, where the install has no `[images]`. Before
    /// it, the tool tells the agent to ask for OpenRouter. MEASURED on base
    /// before this: j1 was asked for a picture after Yuki added OpenRouter and
    /// said no image model was configured.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_added_from_the_card_makes_pictures() {
        let i = Install::new("keycard-images", &[("yuki", &["k1"]), ("sam", &["s1"])]).await;
        // The tool makes a blocking request, as it does on the thread a real
        // turn calls it from.
        let draw = |agent: &str| {
            let c = ctx_for(&i, agent, Requester::Owner);
            tokio::task::block_in_place(|| {
                vilago_tools::Registry::standard().call(
                    &c,
                    "generate_image",
                    &serde_json::json!({"prompt": "a hot dog eating contest"}),
                )
            })
        };
        let before = draw("k1");
        assert!(
            !before.is_ok() && format!("{before:?}").contains("`add_provider`"),
            "{before:?}"
        );

        let (url, seen) = an_image_endpoint();
        yuki_added_openrouter(&i, &url);
        let made = draw("k1");
        assert!(made.is_ok(), "{made:?}");
        // With Yuki's key, and the image model: the provider's chat model,
        // `z-ai/glm-5.3-flash`, draws nothing.
        assert_eq!(
            *seen.lock().unwrap(),
            vec![format!(
                "Bearer {KEY} for {}",
                vilago_core::imagegen::DEFAULT_MODEL
            )],
            "the picture was made with Yuki's key and the image model"
        );
        // Sam's agent is not handed Yuki's key.
        assert!(!draw("s1").is_ok());
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    /// The tool context a turn of `agent` is given on an install whose
    /// `config.toml` is `cfg`: the person's providers are listed only when
    /// there is one, as on every real install.
    fn ctx_with(i: &Install, agent: &str, cfg: &config::Config) -> vilago_tools::ToolCtx {
        i.tool_ctx(
            agent,
            Requester::Owner,
            &ConvId(format!("d:{agent}")),
            Some(cfg),
        )
    }

    /// **A provider already added is named, not asked for again** (#406).
    /// MEASURED on base before this: Yuki added OpenRouter at 10:40, asked j2
    /// to switch to it at 10:40:54, and j2 called `add_provider` and sent him
    /// a second card. Asked to replace the key, it still sends one, because
    /// a card is how a key that stopped working is replaced.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_provider_already_added_is_named_not_asked_for_again() {
        let i = Install::new("keycard-already", &[("yuki", &["k1"])]).await;
        let cfg: config::Config = toml::from_str("[providers]\n").unwrap();
        let ask = |args: serde_json::Value| {
            vilago_tools::Registry::standard().call(
                &ctx_with(&i, "k1", &cfg),
                "add_provider",
                &args,
            )
        };
        let unsent = || KeyCards::open(&i.home).unwrap().unsent().unwrap().len();

        // Before Yuki has it, the tool asks for a card.
        let first = ask(serde_json::json!({"kind": "openrouter"}));
        assert!(first.is_ok() && unsent() == 1, "{first:?}");

        let i = Install::new("keycard-already-added", &[("yuki", &["k1"])]).await;
        yuki_added_openrouter(&i, "http://127.0.0.1:1/v1");
        let ask = |args: serde_json::Value| {
            vilago_tools::Registry::standard().call(
                &ctx_with(&i, "k1", &cfg),
                "add_provider",
                &args,
            )
        };
        let unsent = || KeyCards::open(&i.home).unwrap().unsent().unwrap().len();
        let again = ask(serde_json::json!({"kind": "openrouter"}));
        let said = format!("{again:?}");
        assert!(
            again.is_ok()
                && said.contains("already has OpenRouter added, as \\\"openrouter-yuki\\\"")
                && said.contains("edit_agent, provider \\\"openrouter-yuki\\\""),
            "{said}"
        );
        assert_eq!(unsent(), 0, "a second card was asked for");

        let replaced = ask(serde_json::json!({"kind": "openrouter", "replace": true}));
        assert!(replaced.is_ok(), "{replaced:?}");
        assert_eq!(
            unsent(),
            1,
            "asked to replace the key, no card was asked for"
        );
    }

    /// **Adding a kind the install also has says so** (#837): the install's
    /// name, that pictures move to theirs, and who can remove the install's.
    /// Nothing is said when the install has none of that kind.
    #[test]
    fn adding_a_kind_the_install_has_says_so() {
        let home = vilago_core::test_support::scratch("keycard-beside");
        std::fs::write(
            home.join("config.toml"),
            "[providers.openrouter]\nkind = \"openai-compatible\"\n\
             base_url = \"https://openrouter.ai/api/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let k = vilago_core::keycards::provider_kind("openrouter").unwrap();
        let said = beside_the_installs(&home, k);
        assert!(said.contains("as \"openrouter\""), "{said}");
        assert!(said.contains("Your pictures use yours"), "{said}");
        assert!(said.contains("[providers.openrouter]"), "{said}");
        std::fs::write(
            home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        assert_eq!(beside_the_installs(&home, k), "");
    }

    /// **OpenAI's says both pictures and calls** (#2219): its key does both,
    /// and the line said only one.
    #[test]
    fn adding_openai_beside_the_installs_says_pictures_and_calls() {
        let home = vilago_core::test_support::scratch("keycard-beside-openai");
        std::fs::write(
            home.join("config.toml"),
            "[providers.oa]\nkind = \"openai-compatible\"\n\
             base_url = \"https://api.openai.com/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let k = vilago_core::keycards::provider_kind("openai").unwrap();
        let said = beside_the_installs(&home, k);
        assert!(said.contains("as \"oa\""), "{said}");
        assert!(
            said.contains(" Your pictures and calls use yours from now on, not the install's."),
            "{said}"
        );
    }

    /// **A person's own key wins over the install's `[images]`** (#837, Yuki
    /// 2026-10-05), and the install's is what a person without one gets. It
    /// was the other way round, and Yuki's pictures went to the install's
    /// revoked key while his own sat beside it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_persons_own_key_wins_over_the_installs_images() {
        let i = Install::new("keycard-images-cfg", &[("yuki", &["k1"])]).await;
        let (from_chat, chat_seen) = an_image_endpoint();
        yuki_added_openrouter(&i, &from_chat);
        let (installs, install_seen) = an_image_endpoint();
        std::fs::write(
            i.home.join("secrets").join("images-key"),
            "the-installs-key\n",
        )
        .unwrap();
        let cfg: config::Config = toml::from_str(&format!(
            "[providers]\n\n[images]\nbase_url = \"{installs}\"\napi_key_file = \"secrets/images-key\"\n"
        ))
        .unwrap();
        let c = i.tool_ctx("k1", Requester::Owner, &ConvId("d:k1".into()), Some(&cfg));
        let out = tokio::task::block_in_place(|| {
            vilago_tools::Registry::standard().call(
                &c,
                "generate_image",
                &serde_json::json!({"prompt": "a cat"}),
            )
        });
        assert!(out.is_ok(), "{out:?}");
        assert_eq!(
            chat_seen.lock().unwrap().len(),
            1,
            "Yuki's own key was not used"
        );
        assert!(
            install_seen.lock().unwrap().is_empty(),
            "the install's key was used over Yuki's"
        );

        // Without his own, the install's.
        let yuki = vilago_core::HumanId("yuki".into());
        crate::providers::ChatProviders::open(&i.home)
            .remove(&yuki, "openrouter-yuki", 2)
            .unwrap();
        let c = i.tool_ctx("k1", Requester::Owner, &ConvId("d:k1".into()), Some(&cfg));
        let out = tokio::task::block_in_place(|| {
            vilago_tools::Registry::standard().call(
                &c,
                "generate_image",
                &serde_json::json!({"prompt": "a cat"}),
            )
        });
        assert!(out.is_ok(), "{out:?}");
        assert_eq!(
            *install_seen.lock().unwrap(),
            vec![format!(
                "Bearer the-installs-key for {}",
                vilago_core::imagegen::DEFAULT_MODEL
            )]
        );
    }

    /// The first line of `person`'s Tasks card's `handoff.bundle` posts, as
    /// the card it is.
    async fn bundles_on(i: &Install, account: u32, msg: u32) -> Vec<serde_json::Value> {
        posted(i, &card_at(account, msg, ""), "handoff.bundle").await
    }

    /// Every handoff key on disk.
    fn handoff_keys(i: &Install) -> usize {
        std::fs::read_dir(i.home.join("handoffs").join("keys"))
            .map(|d| d.count())
            .unwrap_or(0)
    }

    /// **A second request for a live handoff gets the same bundle** (#805,
    /// §G.2): one person opening a flow ten times costs one handoff. Another
    /// flow, or the same flow from a task row, is another handoff; once the
    /// handoff is used, the next request makes a new one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_request_for_a_live_handoff_gets_the_same_bundle() {
        let (url, _) = a_provider(true);
        let i = asked("keycard-same-bundle", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let first = their_card(&i, "yuki", dm).await;
        assert!(
            first.verifies(),
            "the bundle is signed by the identity built in"
        );
        let again = request_bundle(&i, "yuki", "openrouter", None)
            .await
            .unwrap();
        assert_eq!(again, first, "a second handoff was made for one flow");
        let card = the_card(&i, "yuki");
        let store = KeyCards::open(&i.home).unwrap();
        assert_eq!(
            store.seat_handoffs(card.account, card.msg).unwrap().len(),
            1
        );
        assert_eq!(handoff_keys(&i), 1);
        let openai = request_bundle(&i, "yuki", "openai", None).await.unwrap();
        let row = a_row(&i);
        let rowed = request_bundle(&i, "yuki", "openrouter", Some(&row.0))
            .await
            .unwrap();
        assert_ne!(openai.handoff, first.handoff);
        assert_ne!(
            rowed.handoff, first.handoff,
            "a flow from a row has its own"
        );
        let kept = store.seat_handoffs(card.account, card.msg).unwrap();
        assert_eq!(
            kept.iter()
                .map(|h| (h.flow.as_str(), h.row.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("openrouter", None),
                ("openai", None),
                ("openrouter", Some(row.0.as_str()))
            ]
        );
        submit(
            &i,
            sealed(&first, &a_key()),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        let next = request_bundle(&i, "yuki", "openrouter", None)
            .await
            .unwrap();
        assert_ne!(
            next.handoff, first.handoff,
            "a used handoff's bundle was sent again"
        );
    }

    /// **A handoff request the app cannot have is not answered** (#805): a
    /// flow Setup does not offer, a nonce that is not 16 hex digits, or
    /// another version. No bundle, and no handoff made.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_handoff_request_the_app_cannot_have_is_not_answered() {
        let i = Install::new("keycard-bad-request", &[("yuki", &["k1"])]).await;
        let key = i.agent("k1").0.key();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
            .await
            .unwrap();
        let (account, msg) = seat_card(&i, "yuki");
        for (case, ask) in [
            (
                "no such flow",
                serde_json::json!({"v": 1, "flow": "nope", "nonce": a_nonce()}),
            ),
            (
                "a short nonce",
                serde_json::json!({"v": 1, "flow": "openrouter", "nonce": "abc"}),
            ),
            (
                "a nonce that is not hex",
                serde_json::json!({"v": 1, "flow": "openrouter", "nonce": "zzzzzzzzzzzzzzzz"}),
            ),
            (
                "another version",
                serde_json::json!({"v": 2, "flow": "openrouter", "nonce": a_nonce()}),
            ),
        ] {
            let mut ask = ask;
            ask["kind"] = "handoff.request".into();
            on_seat(&i, account, msg, ask).await;
            assert!(bundles_on(&i, account, msg).await.is_empty(), "{case}");
            assert_eq!(handoff_keys(&i), 0, "{case}: a handoff was made");
        }
        assert!(KeyCards::open(&i.home)
            .unwrap()
            .seat_handoffs(account, msg)
            .unwrap()
            .is_empty());
    }

    /// **A handoff request from a group's card is not answered** (#805): a
    /// group's card is nobody's seat. No bundle, no handoff.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_handoff_request_from_a_group_card_is_not_answered() {
        // **With Mia** (#1644 part 1): of only Yuki and his agent, the group
        // is his own, and its card his seat.
        let mut i = Install::new("keycard-group", &[("yuki", &["k1"]), ("mia", &[])]).await;
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let chat = i.group("yuki", "family", &["k1", "mia"]).await;
        i.says("yuki", chat, "hello family").await;
        i.deliver().await;
        let family = ConvId(
            chat::Chat::load_from_db(i.person("yuki"), chat)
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
        on_seat(
            &i,
            card.account,
            card.msg,
            serde_json::json!({"v": 1, "kind": "handoff.request", "flow": "openrouter",
                "nonce": a_nonce()}),
        )
        .await;
        assert!(bundles_on(&i, card.account, card.msg).await.is_empty());
        assert!(KeyCards::open(&i.home)
            .unwrap()
            .seat_handoffs(card.account, card.msg)
            .unwrap()
            .is_empty());
        assert_eq!(handoff_keys(&i), 0, "a handoff was made");
    }

    /// **A handoff request from a one-to-one no longer theirs is not
    /// answered** (#805): Sam, added to k1's copy of Yuki's chat behind
    /// dc-core's back, as `a_submission_from_a_chat_with_a_third_member_is_refused`
    /// adds him. No bundle, no handoff.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_handoff_request_from_a_one_to_one_no_longer_theirs_is_not_answered() {
        let (url, _) = a_provider(true);
        let i = asked("keycard-request-third", &url).await;
        let _ = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let (account, msg) = seat_card(&i, "yuki");
        let (_, k1) = i.agent("k1");
        let sam = deltachat::contact::Contact::lookup_id_by_addr(
            &k1,
            &crate::hermetic::address("sam"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .unwrap();
        let chat = Message::load_from_db(&k1, MsgId::new(msg))
            .await
            .unwrap()
            .get_chat_id();
        k1.sql()
            .execute(
                "INSERT INTO chats_contacts (chat_id, contact_id) VALUES (?, ?)",
                (chat, sam),
            )
            .await
            .unwrap();
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "handoff.request", "flow": "openrouter",
                "nonce": a_nonce()}),
        )
        .await;
        assert!(bundles_on(&i, account, msg).await.is_empty());
        assert!(KeyCards::open(&i.home)
            .unwrap()
            .seat_handoffs(account, msg)
            .unwrap()
            .is_empty());
        assert_eq!(handoff_keys(&i), 0, "a handoff was made");
    }

    /// **`add provider` and `add_provider` post a line, and send no key
    /// card** (#805): the words, typed by Yuki in his one-to-one, and the
    /// tool, asked by a turn, each put "Add <Provider>: tap to open" in the
    /// chat, opening `index.html#setup-<kind>`. The tool's request is
    /// recorded as answered, and no `setup.xdc` reaches Yuki.
    #[tokio::test(flavor = "multi_thread")]
    async fn add_provider_posts_a_line_and_sends_no_key_card() {
        let mut i = Install::new("keycard-line", &[("yuki", &["k1"])]).await;
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let key = i.agent("k1").0.key();
        let lines = |i: &Install| {
            let (home, accounts, registry, key) = (
                i.home.clone(),
                i.accounts.clone(),
                i.st.registry.clone(),
                key.clone(),
            );
            async move {
                crate::board::test_lines::open_lines_of(&home, &accounts, &registry, &key).await
            }
        };
        let dm = i.one_to_one("yuki", "k1").await;
        i.says("yuki", dm, "add provider ollama").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        assert_eq!(
            lines(&i).await,
            [(
                "Add Ollama: tap to open".to_string(),
                "index.html#setup-ollama".to_string()
            )]
        );
        let out = vilago_tools::Registry::standard()
            .call(
                &ctx_for(&i, "k1", Requester::Owner),
                "add_provider",
                &serde_json::json!({"kind": "openai"}),
            )
            .text()
            .to_string();
        assert!(out.contains("A line that opens it arrives"), "{out}");
        cards_sent(&i).await;
        assert_eq!(
            lines(&i).await.last().cloned(),
            Some((
                "Add OpenAI: tap to open".to_string(),
                "index.html#setup-openai".to_string()
            ))
        );
        let store = KeyCards::open(&i.home).unwrap();
        assert!(store.unsent().unwrap().is_empty());
        assert_eq!(
            store.refusal(1).unwrap().as_deref(),
            Some("answered with a line opening Setup in the Vilago app (#805)")
        );
        let ctx = i.person("yuki");
        for item in chat::get_chat_msgs(ctx, dm).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                let m = Message::load_from_db(ctx, msg_id).await.unwrap();
                assert_ne!(m.get_filename().as_deref(), Some("setup.xdc"), "a key card");
            }
        }
    }

    /// **A bundle of another flow of this card is refused and stores
    /// nothing** (#805, deploy on #801): the signature covers no flow, so
    /// an OpenRouter key sealed with the bundle Yuki's card was given for
    /// OpenAI -- and an address sealed with its OpenRouter bundle -- is
    /// answered `unopenable`. Nothing is kept and no provider is asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_bundle_of_another_flow_of_this_card_is_refused_and_stores_nothing() {
        let (url, seen) = a_provider(true);
        let i = asked("keycard-other-flow", &url).await;
        let _ = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let openai = request_bundle(&i, "yuki", "openai", None).await.unwrap();
        let openrouter = request_bundle(&i, "yuki", "openrouter", None)
            .await
            .unwrap();
        let (account, msg) = seat_card(&i, "yuki");
        let address = serde_json::json!({"secret_type": "provider-address",
            "provider": "openrouter", "secret": "http://127.0.0.1:1", "model": "m"})
        .to_string();
        for (bundle, plain) in [(&openai, a_key()), (&openrouter, address)] {
            submit(&i, sealed(bundle, &plain), account, MsgId::new(msg)).await;
            let r = results(&i, &card_at(account, msg, "")).await;
            let last = r.last().unwrap();
            assert_eq!(
                (&last["handoff"], &last["opened"], &last["reason"]),
                (
                    &serde_json::json!(bundle.handoff),
                    &serde_json::json!(false),
                    &serde_json::json!("unopenable")
                ),
                "{plain}"
            );
        }
        assert!(recorded(&i).is_empty(), "something was kept");
        assert!(!i.home.join("secrets").join("yuki-openrouter-yuki").exists());
        assert!(!i.home.join("secrets").join("yuki-openai-yuki").exists());
        assert!(seen.lock().unwrap().is_empty(), "the provider was asked");
    }

    /// **A handoff whose recorded flow is not its key file's purpose is
    /// unopenable** (#805, deploy on #801): the binding is to both. A handoff
    /// made for OpenAI, recorded on Yuki's card as OpenRouter's -- which the
    /// harness never writes, so it is written here -- does not keep the
    /// OpenAI key sealed with it, though the plaintext matches the key
    /// file's purpose.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_handoff_recorded_for_another_flow_than_its_purpose_is_unopenable() {
        let (url, seen) = a_models_endpoint(OPENAI_KEY, true);
        let i = Install::new("keycard-flow-purpose", &[("yuki", &["k1"])]).await;
        reach_providers_at(&i.home, &url);
        let key = i.agent("k1").0.key();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
            .await
            .unwrap();
        let (account, msg) = seat_card(&i, "yuki");
        let yuki = vilago_core::HumanId("yuki".into());
        let bundle = Handoffs::open(&i.home)
            .unwrap()
            .new_handoff(&yuki, "openai", vilago_core::now())
            .unwrap();
        KeyCards::open(&i.home)
            .unwrap()
            .seat_handoff(account, msg, "openrouter", &bundle.handoff, None)
            .unwrap();
        let plain = serde_json::json!({"secret_type": "provider-key", "provider": "openai",
            "secret": OPENAI_KEY})
        .to_string();
        submit(&i, sealed(&bundle, &plain), account, MsgId::new(msg)).await;
        assert_eq!(
            results(&i, &card_at(account, msg, "")).await,
            [
                serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": bundle.handoff,
                "opened": false, "reason": "unopenable"})
            ]
        );
        assert!(recorded(&i).is_empty(), "the key was kept");
        assert!(seen.lock().unwrap().is_empty(), "OpenAI was asked");
    }

    /// **An expired bundle is answered `expired`** (#805): a handoff past
    /// its 24 hours, its key file's expiry moved back, is refused as
    /// harmless, and the flow's next request is given a new one.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_expired_bundle_is_answered_expired() {
        let (url, seen) = a_provider(true);
        let i = asked("keycard-expired", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        let path = handoff_key(&i, &bundle.handoff);
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        v["expires_at"] = 1.into();
        std::fs::write(&path, v.to_string()).unwrap();
        let next = request_bundle(&i, "yuki", "openrouter", None)
            .await
            .unwrap();
        assert_ne!(
            next.handoff, bundle.handoff,
            "an expired handoff's bundle was sent again"
        );
        submit(
            &i,
            sealed(&bundle, &a_key()),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        assert_eq!(
            results(&i, &card).await,
            [
                serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": bundle.handoff,
                "opened": false, "reason": "expired"})
            ]
        );
        assert!(recorded(&i).is_empty());
        assert!(seen.lock().unwrap().is_empty());
    }

    /// A row k1 raised for Yuki in their one-to-one, as the welcome's
    /// "add a key for pictures" is.
    fn a_row(i: &Install) -> vilago_core::TaskId {
        a_row_opening(i, "k1", "openrouter")
    }

    /// A row `agent` raised for its person whose button opens `flow`, as the
    /// welcome's rows are.
    fn a_row_opening(i: &Install, agent: &str, flow: &str) -> vilago_core::TaskId {
        let key = i.agent(agent).0.key();
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create_checked(
                vilago_core::NewRow {
                    conv: crate::rooms::seat_of(&i.st.registry, &key).unwrap(),
                    by: Some(vilago_core::Party::Agent {
                        instance: key.clone(),
                    }),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer("pictures".into()),
                    to: vilago_core::Party::Human {
                        human: key.human.clone(),
                    },
                    note: Some("Add it in Setup.".into()),
                    opens: Some(format!("setup-{flow}")),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap()
            .id
    }

    /// **A request names a row only when its flow closes that row** (deploy,
    /// on #816): a row whose button opens another flow, a row of Sam's, a
    /// row already closed, and no row at all are each dropped from the
    /// handoff.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_another_flow_closes_is_not_recorded() {
        let (url, _) = a_provider(true);
        let i = asked("keycard-row-other", &url).await;
        let _ = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let other = a_row_opening(&i, "k1", "openai");
        let sams = a_row_opening(&i, "s1", "openrouter");
        let closed = a_row(&i);
        crate::work::close_from_flow(
            &i.home,
            &vilago_core::HumanId("yuki".into()),
            &closed.0,
            "done",
        )
        .unwrap();
        for row in [other.0.as_str(), sams.0.as_str(), closed.0.as_str(), "t999"] {
            request_bundle(&i, "yuki", "openrouter", Some(row))
                .await
                .unwrap();
            let (account, msg) = seat_card(&i, "yuki");
            let h = KeyCards::open(&i.home)
                .unwrap()
                .seat_handoffs(account, msg)
                .unwrap()
                .pop()
                .unwrap();
            assert_eq!(h.row, None, "{row}");
        }
        let mine = a_row(&i);
        request_bundle(&i, "yuki", "openrouter", Some(&mine.0))
            .await
            .unwrap();
        let (account, msg) = seat_card(&i, "yuki");
        let h = KeyCards::open(&i.home)
            .unwrap()
            .seat_handoffs(account, msg)
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(h.row.as_deref(), Some(mine.0.as_str()));
    }

    /// **A flow begun from a row closes it when what it added is kept**
    /// (#805), as Yuki's own close tap would, "added OpenRouter"; a key the
    /// provider refuses leaves the row open.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_flow_from_a_row_closes_it_when_the_key_is_kept() {
        for (accepts, tag) in [(true, "kept"), (false, "refused")] {
            let (url, _) = a_provider(accepts);
            let i = asked(&format!("keycard-row-{tag}"), &url).await;
            let _ = i.one_to_one("yuki", "k1").await;
            cards_sent(&i).await;
            let row = a_row(&i);
            let bundle = request_bundle(&i, "yuki", "openrouter", Some(&row.0))
                .await
                .unwrap();
            let card = the_card(&i, "yuki");
            submit(
                &i,
                sealed(&bundle, &a_key()),
                card.account,
                MsgId::new(card.msg),
            )
            .await;
            assert_eq!(
                results(&i, &card).await[0]["provider"]["ok"],
                accepts,
                "{tag}"
            );
            let now = vilago_core::Tasks::open(&i.home)
                .unwrap()
                .row(&row)
                .unwrap()
                .unwrap();
            if accepts {
                assert_eq!(now.state, vilago_core::State::Closed, "{tag}: {now:?}");
                assert_eq!(now.notes.last().unwrap().text, "added OpenRouter");
            } else {
                assert_eq!(now.state, vilago_core::State::Open, "{tag}: {now:?}");
            }
        }
    }

    /// **An old key card's bytes** (#1578): what the look-alike guard knows
    /// one by -- its manifest's name as it shipped, and the bundle baked
    /// between its markers -- and nothing else of its page. The crate that
    /// built the card is gone with its handling.
    pub(super) fn an_old_cards_bytes(bundle: &serde_json::Value) -> Vec<u8> {
        let page = format!("<script>\n  const HANDOFF = /*BEGIN*/{bundle}/*END*/;\n</script>\n");
        vilago_core::xdc::build(&[
            ("index.html", page.as_bytes()),
            ("manifest.toml", b"name = \"Setup v0.10\"\n".as_slice()),
        ])
    }

    /// **A key card as an install sent one before #805**, for `kind`, in
    /// `agent`'s one-to-one with its person: its request and its `sent` line
    /// written as they were then, its handoff made at `made` and baked in.
    async fn old_key_card(i: &Install, agent: &str, kind: &str, made: u64) -> (Bundle, MsgId) {
        let (inst, ctx) = i.agent(agent);
        let chat = open_seat(&ctx, &i.st.registry, &inst.key()).await.unwrap();
        let store = KeyCards::open(&i.home).unwrap();
        let seq = store
            .request(
                &inst.human,
                &inst.agent,
                &ConvId(format!("d:{agent}")),
                &vilago_core::TurnId::generated("before #805"),
                kind,
            )
            .unwrap();
        let bundle = Handoffs::open(&i.home)
            .unwrap()
            .new_handoff(&inst.human, kind, made)
            .unwrap();
        let mut baked = serde_json::to_value(&bundle).unwrap();
        baked["provider"] = kind.into();
        let mut m = Message::new(Viewtype::Webxdc);
        m.set_file_from_bytes(&ctx, "setup.xdc", &an_old_cards_bytes(&baked))
            .unwrap();
        let id = crate::dc::send(&ctx, chat, &mut m).await.unwrap();
        store
            .sent(seq, &bundle.handoff, inst.account, id.to_u32())
            .unwrap();
        (bundle, id)
    }

    /// **`set_up` opens Gmail & Calendar in the Tasks app** (#806): a line
    /// in the one-to-one, the request recorded as answered so, and no key
    /// card in the chat.
    #[tokio::test(flavor = "multi_thread")]
    async fn set_up_posts_a_line_and_sends_no_key_card() {
        let i = Install::new("keycard-setup-line", &[("yuki", &["g7"])]).await;
        let dm = i.one_to_one("yuki", "g7").await;
        let out = vilago_tools::Registry::standard()
            .call(
                &ctx_for(&i, "g7", Requester::Owner),
                "set_up",
                &serde_json::json!({"kind": "gmail"}),
            )
            .text()
            .to_string();
        assert!(out.contains("A line that opens it arrives"), "{out}");
        cards_sent(&i).await;
        let key = i.agent("g7").0.key();
        assert_eq!(
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await,
            [(
                "Gmail & Calendar: tap to open".to_string(),
                "index.html#setup-gmail".to_string()
            )]
        );
        let store = KeyCards::open(&i.home).unwrap();
        assert!(store.unsent().unwrap().is_empty());
        assert_eq!(
            store.refusal(1).unwrap().as_deref(),
            Some("answered with a line opening Setup in the Vilago app (#805)")
        );
        i.deliver().await;
        let ctx = i.person("yuki");
        for item in chat::get_chat_msgs(ctx, dm).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                let m = Message::load_from_db(ctx, msg_id).await.unwrap();
                assert_ne!(m.get_filename().as_deref(), Some("setup.xdc"), "a key card");
            }
        }
    }

    /// **`draft_connection`'s line opens the draft in Setup** (Ponto step
    /// 6b), in the harness's words, and a draft dismissed before its line
    /// goes out posts none: the request is answered with why.
    #[tokio::test(flavor = "multi_thread")]
    async fn draft_connection_posts_the_line_that_opens_its_draft() {
        let i = Install::new("keycard-draft-line", &[("yuki", &["g7"])]).await;
        i.one_to_one("yuki", "g7").await;
        let mut c = i.tool_ctx(
            "g7",
            Requester::Owner,
            &ConvId::direct(
                &crate::hermetic::address("g7"),
                &crate::hermetic::address("yuki"),
            ),
            None,
        );
        c.turn = vilago_core::TurnId::message("<draft@example.org>");
        let acme = |name: &str, host: &str, env: &str| {
            serde_json::json!({
                "name": name, "key_page": "https://acme.com/settings/keys",
                "key_how": "A personal key.", "hosts": [host], "env": [env],
                "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}}
            })
        };
        let r = vilago_tools::Registry::standard();
        let out = r.call(
            &c,
            "draft_connection",
            &acme("Acme", "api.acme.com", "ACME_KEY"),
        );
        assert!(out.text().contains("Kept your draft of Acme"), "{out:?}");
        cards_sent(&i).await;
        let cfg = crate::config::Config::capabilities_config_dir(&i.home, "yuki");
        let p = vilago_core::ponto::draft::pending(&cfg, vilago_core::now()).remove(0);
        let key = i.agent("g7").0.key();
        let line = (
            crate::ponto_setup::draft_line(&p),
            format!("index.html#setup-ponto-draft-{}", p.id),
        );
        assert_eq!(
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await,
            std::slice::from_ref(&line)
        );
        assert!(
            line.0.contains("drafted a connection to “Acme” for you"),
            "{}",
            line.0
        );

        let out = r.call(
            &c,
            "draft_connection",
            &acme("Beta", "api.beta.com", "BETA_KEY"),
        );
        assert!(out.text().contains("Kept your draft of Beta"), "{out:?}");
        let beta = vilago_core::ponto::draft::pending(&cfg, vilago_core::now())
            .into_iter()
            .find(|p| p.draft.name == "Beta")
            .unwrap();
        let asked = KeyCards::open(&i.home).unwrap().unsent().unwrap()[0].seq;
        vilago_core::ponto::draft::forget(&cfg, &beta.id).unwrap();
        cards_sent(&i).await;
        assert_eq!(
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await,
            [line],
            "no line for a draft that's gone"
        );
        let store = KeyCards::open(&i.home).unwrap();
        assert!(store.unsent().unwrap().is_empty());
        assert!(
            store
                .refusal(asked)
                .unwrap()
                .is_some_and(|r| r.contains("dismissed or drafted again")),
            "{:?}",
            store.refusal(asked)
        );
    }

    /// **`set up gmail`, typed by Yuki in his one-to-one, posts the line**
    /// (#806), whatever its case; `set up` and anything else after it are
    /// conversation; once one is linked it still opens Setup, to link
    /// another or give it a new password (#985).
    #[tokio::test(flavor = "multi_thread")]
    async fn set_up_gmail_words_post_the_line() {
        let mut i = Install::new("keycard-setup-words", &[("yuki", &["g7"])]).await;
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let key = i.agent("g7").0.key();
        let dm = i.one_to_one("yuki", "g7").await;
        for said in ["set up the meeting", "set up", " Set Up Gmail "] {
            i.says("yuki", dm, said).await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
            i.deliver().await;
        }
        assert_eq!(
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await,
            [(
                "Gmail & Calendar: tap to open".to_string(),
                "index.html#setup-gmail".to_string()
            )],
            "one line, for the words alone"
        );
        crate::connections::link_google(
            &i.home,
            &vilago_core::HumanId("yuki".into()),
            "yuki@gmail.com",
            "abcdefghijklmnop",
        )
        .unwrap();
        i.says("yuki", dm, "set up gmail").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let texts = i.texts("yuki", dm).await;
        assert!(
            !texts.iter().any(|t| t.contains("You already have")),
            "{texts:?}"
        );
        assert_eq!(
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await
                .len(),
            2,
            "Setup was not opened again"
        );
    }

    /// **`set up bluesky`, typed by Yuki in his one-to-one, posts Bluesky's
    /// line** (#892), whatever its case.
    #[tokio::test(flavor = "multi_thread")]
    async fn set_up_bluesky_words_post_the_line() {
        let mut i = Install::new("keycard-setup-bluesky", &[("yuki", &["g7"])]).await;
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let key = i.agent("g7").0.key();
        let dm = i.one_to_one("yuki", "g7").await;
        i.says("yuki", dm, " Set up Bluesky ").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        assert_eq!(
            crate::board::test_lines::open_lines_of(&i.home, &i.accounts, &i.st.registry, &key)
                .await,
            [(
                "Bluesky: tap to open".to_string(),
                "index.html#setup-bluesky".to_string()
            )]
        );
    }

    /// **`set up bluesky` while Bluesky is connected opens Setup again**
    /// (#892 PR 2, #985): to connect another account, or log this one in
    /// again -- with a new app password that lets agents read DMs.
    #[tokio::test(flavor = "multi_thread")]
    async fn set_up_bluesky_while_connected_opens_setup_again() {
        let mut i = Install::new("keycard-setup-bluesky-again", &[("yuki", &["g7"])]).await;
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let dm = i.one_to_one("yuki", "g7").await;
        let yuki = vilago_core::HumanId("yuki".into());
        crate::connections::link_bluesky(
            &i.home,
            &yuki,
            &vilago_core::bluesky::Account {
                handle: "yuki.bsky.social".into(),
                did: "did:plc:yuki1".into(),
                pds: "https://pds.example.com".into(),
                dms: false,
            },
            &vilago_core::Secret::from("abcd-efgh-ijkl-mn12"),
            &vilago_core::Secret::from("REFRESH-TOKEN"),
        )
        .unwrap();
        assert!(is_set_up(&i.home, &yuki, "bluesky"));
        i.says("yuki", dm, "set up bluesky").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let texts = i.texts("yuki", dm).await;
        assert!(
            !texts.iter().any(|t| t.contains("You already have")),
            "{texts:?}"
        );
        assert_eq!(
            crate::board::test_lines::open_lines_of(
                &i.home,
                &i.accounts,
                &i.st.registry,
                &i.agent("g7").0.key()
            )
            .await,
            [(
                "Bluesky: tap to open".to_string(),
                "index.html#setup-bluesky".to_string()
            )]
        );
    }

    /// **A Gmail & Calendar flow begun from a row closes it when what it set
    /// up is kept** (#806), "set up Gmail & Gcal"; a secret of the wrong
    /// shape leaves the row open.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_gmail_flow_from_a_row_closes_the_row() {
        for (password, tag) in [("abcd efgh ijkl mnop", "kept"), ("abcd efgh", "refused")] {
            let (i, _, _, _) = asked_for_gmail(&format!("keycard-gmail-row-{tag}")).await;
            let row = a_row_opening(&i, "g7", "gmail");
            let bundle = request_bundle(&i, "yuki", "gmail", Some(&row.0))
                .await
                .unwrap();
            let card = the_card(&i, "yuki");
            let plain =
                serde_json::json!({"secret_type": "google-app-password", "provider": "gmail",
                "secret": password, "account": "yuki@gmail.com"})
                .to_string();
            submit(
                &i,
                sealed(&bundle, &plain),
                card.account,
                MsgId::new(card.msg),
            )
            .await;
            let now = vilago_core::Tasks::open(&i.home)
                .unwrap()
                .row(&row)
                .unwrap()
                .unwrap();
            if tag == "kept" {
                assert_eq!(now.state, vilago_core::State::Closed, "{tag}: {now:?}");
                assert_eq!(now.notes.last().unwrap().text, "set up Gmail & Gcal");
            } else {
                assert_eq!(now.state, vilago_core::State::Open, "{tag}: {now:?}");
            }
        }
    }

    /// Every ```json example=<name>``` block of the handoff wire format.
    fn golden() -> BTreeMap<String, serde_json::Value> {
        let doc = include_str!("../../../docs/handoff-wire-format.md");
        doc.split("```json example=")
            .skip(1)
            .map(|b| {
                let (name, rest) = b.split_once('\n').unwrap();
                let body = rest.split_once("```").unwrap().0;
                (name.trim().to_string(), serde_json::from_str(body).unwrap())
            })
            .collect()
    }

    /// **The wire format's Gmail plaintext is what a Gmail handoff takes**
    /// (#806), and not what any other flow takes.
    #[test]
    fn the_gmail_plaintext_is_the_wire_formats() {
        let ex = golden();
        let p: Plain = serde_json::from_value(ex["gmail_plaintext"].clone()).unwrap();
        assert!(sealed_for(&p, "gmail"));
        assert!(!sealed_for(&p, "openrouter"));
        assert_eq!(p.account.as_deref(), Some("yuki@gmail.com"));
    }

    /// **The wire format's Bluesky plaintext is what a Bluesky handoff
    /// takes** (#892), and a Gmail one is not.
    #[test]
    fn the_bluesky_plaintext_is_the_wire_formats() {
        let ex = golden();
        let p: Plain = serde_json::from_value(ex["bluesky_plaintext"].clone()).unwrap();
        assert!(sealed_for(&p, "bluesky"));
        assert!(!sealed_for(&p, "gmail"));
        assert_eq!(p.account.as_deref(), Some("yuki.bsky.social"));
        let g: Plain = serde_json::from_value(ex["gmail_plaintext"].clone()).unwrap();
        assert!(!sealed_for(&g, "bluesky"));
    }

    /// **The wire format's iCloud plaintext is what an iCloud handoff takes**
    /// (#1017), and not what a Gmail one takes.
    #[test]
    fn the_icloud_plaintext_is_the_wire_formats() {
        let ex = golden();
        let p: Plain = serde_json::from_value(ex["icloud_plaintext"].clone()).unwrap();
        assert!(sealed_for(&p, "icloud"));
        assert!(!sealed_for(&p, "gmail"));
        assert_eq!(p.account.as_deref(), Some("jexample@mac.com"));
        let g: Plain = serde_json::from_value(ex["gmail_plaintext"].clone()).unwrap();
        assert!(!sealed_for(&g, "icloud"));
    }

    /// **The wire format's website login plaintexts are what a `site` handoff
    /// takes** (#1110 2c), and no other flow's; no other flow's plaintext is a
    /// `site` handoff's.
    #[test]
    fn the_site_plaintexts_are_the_wire_formats() {
        let ex = golden();
        for name in ["site_plaintext", "site_password_plaintext"] {
            let p: Plain = serde_json::from_value(ex[name].clone()).unwrap();
            assert!(sealed_for(&p, "site"), "{name}");
            for other in ["gmail", "icloud", "bluesky", "openrouter", "claude"] {
                assert!(!sealed_for(&p, other), "{name} for {other}");
            }
        }
        for other in [
            "gmail_plaintext",
            "icloud_plaintext",
            "bluesky_plaintext",
            "claude_plaintext",
        ] {
            let g: Plain = serde_json::from_value(ex[other].clone()).unwrap();
            assert!(!sealed_for(&g, "site"), "{other}");
        }
    }

    /// **The wire format's Ponto plaintexts are what a `ponto` handoff takes**
    /// (Ponto step 5), and no other flow's, and what each seals beside its
    /// key is what `ponto_setup::keep` reads; no other flow's plaintext is a
    /// `ponto` handoff's.
    #[test]
    fn the_ponto_plaintexts_are_the_wire_formats() {
        let ex = golden();
        for name in [
            "ponto_plaintext",
            "ponto_form_plaintext",
            "ponto_mcp_plaintext",
            "ponto_local_plaintext",
            "ponto_keyless_plaintext",
            "ponto_replace_plaintext",
            "ponto_draft_plaintext",
        ] {
            let p: Plain = serde_json::from_value(ex[name].clone()).unwrap();
            assert!(sealed_for(&p, crate::ponto_setup::FLOW), "{name}");
            for other in ["gmail", "icloud", "bluesky", "site", "openrouter", "claude"] {
                assert!(!sealed_for(&p, other), "{name} for {other}");
            }
            let what = p.ponto.clone().expect("what the key is for");
            if let Err(e) = serde_json::from_value::<crate::ponto_setup::Sealed>(what) {
                panic!("{name}: {e}");
            }
        }
        for other in [
            "gmail_plaintext",
            "bluesky_plaintext",
            "site_plaintext",
            "claude_plaintext",
        ] {
            let g: Plain = serde_json::from_value(ex[other].clone()).unwrap();
            assert!(!sealed_for(&g, crate::ponto_setup::FLOW), "{other}");
        }
    }

    /// **What the harness posts is the wire format's golden example** (#805):
    /// the doc's `handoff.request`, sent on Yuki's seat card, is answered with
    /// a bundle that has exactly the keys of the doc's `handoff.bundle`,
    /// carries the request's nonce, flow and kind, and verifies against the
    /// identity built into the card. The row it names is recorded with the
    /// handoff.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_bundle_posted_is_the_wire_formats() {
        let ex = golden();
        assert_eq!(
            ex.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "bluesky_plaintext",
                "claude_failed",
                "claude_fetching",
                "claude_link",
                "claude_no_login",
                "claude_plaintext",
                "claude_start",
                "codex_failed",
                "codex_fetching",
                "codex_link",
                "codex_result",
                "codex_start",
                "connection_disconnect",
                "connection_main",
                "connection_result",
                "gmail_plaintext",
                "handoff_bundle",
                "handoff_request",
                "icloud_plaintext",
                "mail_drafts",
                "mail_drafts_result",
                "ponto_approve_tools",
                "ponto_authorize",
                "ponto_code",
                "ponto_dismiss",
                "ponto_draft_plaintext",
                "ponto_forget_always",
                "ponto_form_plaintext",
                "ponto_kept",
                "ponto_keyless_plaintext",
                "ponto_local_plaintext",
                "ponto_mcp_plaintext",
                "ponto_paste",
                "ponto_paste_by_address",
                "ponto_plaintext",
                "ponto_probe",
                "ponto_probed",
                "ponto_registry",
                "ponto_registry_found",
                "ponto_replace_plaintext",
                "ponto_result",
                "ponto_revert",
                "ponto_rules",
                "ponto_sign_in",
                "ponto_sign_in_by_address",
                "ponto_ssh_keys",
                "ponto_ssh_link",
                "ponto_ssh_rules",
                "ponto_ssh_scan",
                "ponto_ssh_unlink",
                "ponto_unlink",
                "ponto_update",
                "site_again",
                "site_password_plaintext",
                "site_plaintext",
                "site_result",
                "site_uses"
            ]
        );
        let i = Install::new("keycard-golden", &[("yuki", &["k1"])]).await;
        let key = i.agent("k1").0.key();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
            .await
            .unwrap();
        let (account, msg) = seat_card(&i, "yuki");
        // The doc's row is Yuki's own, whose button opens this flow.
        let row = a_row(&i);
        let mut ask = ex["handoff_request"].clone();
        ask["row"] = row.0.clone().into();
        on_seat(&i, account, msg, ask).await;
        let posted = bundles_on(&i, account, msg).await;
        assert_eq!(posted.len(), 1, "{posted:?}");
        let keys = |v: &serde_json::Value| -> Vec<String> {
            let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        assert_eq!(keys(&posted[0]), keys(&ex["handoff_bundle"]));
        for k in ["v", "kind", "flow"] {
            assert_eq!(posted[0][k], ex["handoff_bundle"][k], "{k}");
        }
        assert_eq!(posted[0]["nonce"], ex["handoff_request"]["nonce"]);
        let bundle = Bundle {
            v: 1,
            handoff: posted[0]["handoff"].as_str().unwrap().into(),
            identity_pk: Handoffs::open(&i.home).unwrap().identity_pk().unwrap(),
            handoff_pk: posted[0]["handoff_pk"].as_str().unwrap().into(),
            expires_at: posted[0]["expires_at"].as_u64().unwrap(),
            handoff_sig: posted[0]["handoff_sig"].as_str().unwrap().into(),
        };
        assert!(bundle.verifies());
        let h = KeyCards::open(&i.home)
            .unwrap()
            .seat_handoffs(account, msg)
            .unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(
            (
                h[0].handoff.as_str(),
                h[0].flow.as_str(),
                h[0].row.as_deref()
            ),
            (bundle.handoff.as_str(), "openrouter", Some(row.0.as_str()))
        );
    }

    /// **A panic while handling a seat card's submission answers
    /// `unavailable`** (#805), awaited directly, not through the board's
    /// hand-off, so the answer is the Setup handler's own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_panic_on_a_seat_submission_answers_unavailable() {
        let (url, _) = a_provider(true);
        let i = asked("keycard-seat-panic", &url).await;
        let dm = i.one_to_one("yuki", "k1").await;
        cards_sent(&i).await;
        let bundle = their_card(&i, "yuki", dm).await;
        let card = the_card(&i, "yuki");
        panics_for().lock().unwrap().insert(card.handoff.clone());
        submit(
            &i,
            sealed(&bundle, &a_key()),
            card.account,
            MsgId::new(card.msg),
        )
        .await;
        panics_for().lock().unwrap().remove(&card.handoff);
        assert_eq!(
            results(&i, &card).await,
            [
                serde_json::json!({"v": 1, "kind": "handoff.result", "handoff": bundle.handoff,
                "opened": false, "reason": "unavailable"})
            ]
        );
        assert!(recorded(&i).is_empty());
    }

    // ---- Claude's sign-in from the Tasks app (#807) ----

    /// A sign-in code as the app seals it: long, and found nowhere else.
    const CLAUDE_CODE: &str = "the-code-from-claudes-page-0123456789abcdef";

    /// `people` with one agent each, Claude for them run by `login`'s
    /// stand-in (`claudelogin::tests::stand_in`), whose `-p` takes the token
    /// when `answers`; and every seat card sent.
    async fn claude_for(
        tag: &str,
        people: &[(&str, &[&str])],
        login: &str,
        answers: bool,
    ) -> (Install, PathBuf) {
        let i = Install::new(tag, people).await;
        let d = vilago_core::test_support::scratch(&format!("{tag}-bin"));
        crate::claudelogin::use_tools(
            &i.home,
            crate::claudelogin::tests::at(crate::claudelogin::tests::stand_in(&d, login, answers)),
        );
        for (person, _) in people {
            let key = agent_of(&i, person).key();
            crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
                .await
                .unwrap();
        }
        i.deliver().await;
        (i, d)
    }

    /// `people` with one agent each, Codex for them run by the fake codex
    /// (`reauth::tests::fake_codex_in`) acting as `behaviour`; and every seat
    /// card sent. The fake's directory, where `go` is the person entering
    /// the code.
    async fn codex_for(
        tag: &str,
        people: &[(&str, &[&str])],
        behaviour: &str,
    ) -> (Install, PathBuf) {
        let i = Install::new(tag, people).await;
        let d = vilago_core::test_support::scratch(&format!("{tag}-bin"));
        let isolation = crate::reauth::Isolation::Container;
        crate::codexlogin::use_tools(
            &i.home,
            crate::codexlogin::Tools {
                codex: crate::codexlogin::Codex::At(crate::reauth::tests::fake_codex_in(
                    &d, behaviour, isolation,
                )),
                isolation,
            },
        );
        for (person, _) in people {
            let key = agent_of(&i, person).key();
            crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
                .await
                .unwrap();
        }
        i.deliver().await;
        (i, d)
    }

    /// A `codex.start` from `person`'s card, and its first answer.
    async fn codex_started(i: &Install, person: &str) -> (String, serde_json::Value) {
        let (account, msg) = seat_card(i, person);
        let request = a_nonce();
        on_seat(
            i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "codex.start", "request": request}),
        )
        .await;
        let a = codex_answer(i, person, &request, &["codex.link", "codex.failed"]).await;
        (request, a)
    }

    /// The first of `kinds` posted on `person`'s card for `request`, waited
    /// for: the sign-in runs in a task of its own.
    async fn codex_answer(
        i: &Install,
        person: &str,
        request: &str,
        kinds: &[&str],
    ) -> serde_json::Value {
        let (account, msg) = seat_card(i, person);
        let at = card_at(account, msg, "");
        for _ in 0..600 {
            i.deliver().await;
            for kind in kinds {
                if let Some(p) = posted(i, &at, kind)
                    .await
                    .into_iter()
                    .find(|p| p["request"] == request)
                {
                    return p;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("no {kinds:?} for {request} on {person}'s card");
    }

    /// The person entering the code: the fake codex finishes.
    fn code_entered(d: &Path) {
        std::fs::write(d.join("go"), "").unwrap();
    }

    /// **Codex added from the Board** (#986): a start gives the link and the
    /// code; once the person has entered it, codex's login is checked on the
    /// account's top model, kept for Yuki at 0600, Codex recorded on that
    /// model, and the card told. Nothing is left in `renewing/`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_codex_start_gives_a_link_and_code_then_adds_codex() {
        use std::os::unix::fs::PermissionsExt as _;
        let (i, d) = codex_for("codex-card-good", &[("yuki", &["k1"])], "good").await;
        let (request, a) = codex_started(&i, "yuki").await;
        assert_eq!(a["kind"], "codex.link", "{a}");
        assert_eq!(a["url"], "https://auth.openai.com/codex/device");
        assert_eq!(a["code"], "ABCD-EFG23");
        code_entered(&d);
        let r = codex_answer(&i, "yuki", &request, &["codex.result", "codex.failed"]).await;
        assert_eq!(r["kind"], "codex.result", "{r}");
        assert_eq!(r["ok"], true);
        assert_eq!(
            r["said"],
            "Codex added, on gpt-top. Choose it for an agent in that agent's settings."
        );
        let kept = i.home.join("secrets").join("yuki-codex-yuki");
        assert_eq!(
            std::fs::read_to_string(&kept).unwrap(),
            crate::reauth::tests::CODEX_AUTH
        );
        assert_eq!(
            std::fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let yuki = vilago_core::HumanId("yuki".into());
        let theirs = crate::providers::ChatProviders::open(&i.home)
            .of(&yuki)
            .unwrap();
        let added = theirs.get("codex-yuki").expect("Codex recorded");
        assert_eq!(
            (added.kind.as_str(), added.model.as_str()),
            ("codex", "gpt-top")
        );
        assert_eq!(
            crate::reauth::tests::codex_runs(&d, "exec --json"),
            1,
            "one check"
        );
        let left = std::fs::read_dir(i.home.join("renewing"))
            .map(|r| r.count())
            .unwrap_or(0);
        assert_eq!(left, 0, "a sign-in or check directory was left");
    }

    /// **A second start joins the sign-in waiting** (#986): the same code,
    /// one codex, and both cards told how it ended.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_codex_start_joins_the_sign_in() {
        let (i, d) = codex_for("codex-card-second", &[("yuki", &["k1"])], "good").await;
        let (first, a) = codex_started(&i, "yuki").await;
        let (second, b) = codex_started(&i, "yuki").await;
        assert_ne!(first, second);
        assert_eq!(
            (a["kind"].clone(), b["kind"].clone()),
            ("codex.link".into(), "codex.link".into())
        );
        assert_eq!(a["code"], b["code"]);
        assert_eq!(
            crate::reauth::tests::codex_runs(&d, "login --device-auth"),
            1,
            "a second sign-in was started"
        );
        code_entered(&d);
        for r in [&first, &second] {
            let got = codex_answer(&i, "yuki", r, &["codex.result", "codex.failed"]).await;
            assert_eq!(got["kind"], "codex.result", "{got}");
        }
    }

    /// **A sign-in that ends without one is said, and keeps nothing** (#986).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_codex_sign_in_that_ends_without_one_is_answered_failed() {
        let (i, d) = codex_for("codex-card-expired", &[("yuki", &["k1"])], "expired").await;
        let (request, a) = codex_started(&i, "yuki").await;
        assert_eq!(a["kind"], "codex.link", "{a}");
        code_entered(&d);
        let r = codex_answer(&i, "yuki", &request, &["codex.result", "codex.failed"]).await;
        assert_eq!(r["kind"], "codex.failed", "{r}");
        assert!(
            r["reason"]
                .as_str()
                .is_some_and(|s| s.contains("device code expired")),
            "{r}"
        );
        // Not the code (#990 review): it ends up in a log line too.
        assert!(
            !r["reason"]
                .as_str()
                .unwrap_or_default()
                .contains("ABCD-EFG23"),
            "the code reached the card: {r}"
        );
        assert!(!i.home.join("secrets").join("yuki-codex-yuki").exists());
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(crate::providers::ChatProviders::open(&i.home)
            .of(&yuki)
            .unwrap()
            .is_empty());
    }

    /// **A login that does not answer is not kept** (#986): the check's one
    /// request refused, as a ChatGPT login codex could not refresh is.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_codex_login_that_does_not_answer_is_not_kept() {
        let (i, d) = codex_for("codex-card-refused", &[("yuki", &["k1"])], "refused").await;
        let (request, _) = codex_started(&i, "yuki").await;
        code_entered(&d);
        let r = codex_answer(&i, "yuki", &request, &["codex.result", "codex.failed"]).await;
        assert_eq!(r["kind"], "codex.failed", "{r}");
        assert!(
            r["reason"]
                .as_str()
                .is_some_and(|s| s.contains("didn't answer with that login")),
            "{r}"
        );
        assert!(!i.home.join("secrets").join("yuki-codex-yuki").exists());
        let yuki = vilago_core::HumanId("yuki".into());
        assert!(crate::providers::ChatProviders::open(&i.home)
            .of(&yuki)
            .unwrap()
            .is_empty());
    }

    /// **What is kept is the login after the check** (#986): a refresh
    /// during it rotated the one codex first wrote.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refresh_during_the_codex_check_is_what_is_kept() {
        let (i, d) = codex_for("codex-card-refreshes", &[("yuki", &["k1"])], "refreshes").await;
        let (request, _) = codex_started(&i, "yuki").await;
        code_entered(&d);
        let r = codex_answer(&i, "yuki", &request, &["codex.result", "codex.failed"]).await;
        assert_eq!(r["kind"], "codex.result", "{r}");
        assert_eq!(
            std::fs::read_to_string(i.home.join("secrets").join("yuki-codex-yuki")).unwrap(),
            crate::reauth::tests::CODEX_AUTH_LATER
        );
    }

    /// **Sign in again keeps one Codex** (#986): the new login, and no second
    /// provider.
    #[tokio::test(flavor = "multi_thread")]
    async fn signing_codex_in_again_adds_no_second_provider() {
        let (i, d) = codex_for("codex-card-again", &[("yuki", &["k1"])], "good").await;
        for said in [
            "Codex added, on gpt-top. Choose it for an agent in that agent's settings.",
            "Codex is signed in again.",
        ] {
            let (request, _) = codex_started(&i, "yuki").await;
            code_entered(&d);
            let r = codex_answer(&i, "yuki", &request, &["codex.result", "codex.failed"]).await;
            assert_eq!(r["said"], said, "{r}");
        }
        let yuki = vilago_core::HumanId("yuki".into());
        assert_eq!(
            crate::providers::ChatProviders::open(&i.home)
                .of(&yuki)
                .unwrap()
                .len(),
            1
        );
    }

    /// **A sign-in from a row closes it** (#990 review): the person's own
    /// live row whose button opened Codex's sheet, as Claude's flow closes
    /// its row. The page says "Its task is done", and now it is.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_codex_sign_in_from_a_row_closes_it() {
        let (i, d) = codex_for("codex-card-row", &[("yuki", &["k1"])], "good").await;
        let row = a_row_opening(&i, "k1", "codex");
        let (account, msg) = seat_card(&i, "yuki");
        let request = a_nonce();
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "codex.start", "request": request, "row": row.0}),
        )
        .await;
        let a = codex_answer(&i, "yuki", &request, &["codex.link", "codex.failed"]).await;
        assert_eq!(a["kind"], "codex.link", "{a}");
        code_entered(&d);
        let r = codex_answer(&i, "yuki", &request, &["codex.result", "codex.failed"]).await;
        assert_eq!(r["kind"], "codex.result", "{r}");
        let state = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .row(&row)
            .unwrap()
            .expect("the row")
            .state;
        assert_eq!(state, vilago_core::State::Closed);
    }

    /// **A codex.start from a group's card is not answered** (#986 review):
    /// a group's card is nobody's seat, and there another member could enter
    /// the code first and bind the person's Codex to their own ChatGPT
    /// account. No link, no failure, no sign-in.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_codex_start_from_a_group_card_is_not_answered() {
        // **With Mia** (#1644 part 1): of only Yuki and his agent, the group
        // is his own, and its card his seat.
        let mut i = Install::new("codex-card-group", &[("yuki", &["k1"]), ("mia", &[])]).await;
        let d = vilago_core::test_support::scratch("codex-card-group-bin");
        let isolation = crate::reauth::Isolation::Container;
        crate::codexlogin::use_tools(
            &i.home,
            crate::codexlogin::Tools {
                codex: crate::codexlogin::Codex::At(crate::reauth::tests::fake_codex_in(
                    &d, "good", isolation,
                )),
                isolation,
            },
        );
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let chat = i.group("yuki", "family", &["k1", "mia"]).await;
        i.says("yuki", chat, "hello family").await;
        i.deliver().await;
        let family = ConvId(
            chat::Chat::load_from_db(i.person("yuki"), chat)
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
        on_seat(
            &i,
            card.account,
            card.msg,
            serde_json::json!({"v": 1, "kind": "codex.start", "request": a_nonce()}),
        )
        .await;
        // **Nothing was started, at once** (#987), as Claude's: not after a
        // 2 s sleep, which a loaded machine outlasts and passes.
        assert!(
            crate::codexlogin::nothing_started(&i.home, &vilago_core::HumanId("yuki".into())),
            "a sign-in was started"
        );
        i.deliver().await;
        let at = card_at(card.account, card.msg, "");
        for kind in ["codex.link", "codex.failed", "codex.fetching"] {
            assert!(posted(&i, &at, kind).await.is_empty(), "{kind} was posted");
        }
        assert_eq!(
            crate::reauth::tests::codex_runs(&d, "login --device-auth"),
            0,
            "a sign-in was started for the group's card"
        );
    }

    /// **A codex.start from a one-to-one no longer theirs is not answered**
    /// (#986 review): Sam, added to k1's copy of Yuki's chat behind dc-core's
    /// back, as Claude's test adds him. There, Sam could enter the code first
    /// and bind Yuki's Codex to his own ChatGPT account. No link, no failure,
    /// no sign-in.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_codex_start_from_a_one_to_one_no_longer_theirs_is_not_answered() {
        let (i, d) = codex_for("codex-card-third", &[("yuki", &["k1"])], "good").await;
        let (account, msg) = seat_card(&i, "yuki");
        let (_, k1) = i.agent("k1");
        let sam = deltachat::contact::Contact::create(&k1, "sam", &crate::hermetic::address("sam"))
            .await
            .unwrap();
        let chat = Message::load_from_db(&k1, MsgId::new(msg))
            .await
            .unwrap()
            .get_chat_id();
        k1.sql()
            .execute(
                "INSERT INTO chats_contacts (chat_id, contact_id) VALUES (?, ?)",
                (chat, sam),
            )
            .await
            .unwrap();
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "codex.start", "request": a_nonce()}),
        )
        .await;
        // **Nothing was started, at once** (#987), as Claude's: not after a
        // 2 s sleep, which a loaded machine outlasts and passes.
        assert!(
            crate::codexlogin::nothing_started(&i.home, &vilago_core::HumanId("yuki".into())),
            "a sign-in was started"
        );
        i.deliver().await;
        let at = card_at(account, msg, "");
        for kind in ["codex.link", "codex.failed", "codex.fetching"] {
            assert!(posted(&i, &at, kind).await.is_empty(), "{kind} was posted");
        }
        assert_eq!(
            crate::reauth::tests::codex_runs(&d, "login --device-auth"),
            0,
            "a sign-in was started"
        );
    }

    /// **No codex and no mise is said** (#986), as the test build's tools
    /// are: nothing is fetched or started.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_codex_start_with_no_codex_is_answered_failed() {
        let i = Install::new("codex-card-nowhere", &[("yuki", &["k1"])]).await;
        let key = agent_of(&i, "yuki").key();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
            .await
            .unwrap();
        i.deliver().await;
        let (_, a) = codex_started(&i, "yuki").await;
        assert_eq!(a["kind"], "codex.failed", "{a}");
        assert!(
            a["reason"]
                .as_str()
                .is_some_and(|s| s.contains("Codex is not installed here")),
            "{a}"
        );
    }

    /// Start `person`'s login from their seat card, and wait for its link or
    /// why not: the request and what answered it.
    async fn claude_started(i: &Install, person: &str) -> (String, serde_json::Value) {
        let (account, msg) = seat_card(i, person);
        let request = a_nonce();
        on_seat(
            i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "claude.start", "request": request}),
        )
        .await;
        (request.clone(), claude_answer(i, person, &request).await)
    }

    /// The `claude.link` or `claude.failed` posted on `person`'s card for
    /// `request`, waited for: the login starts in a task of its own.
    async fn claude_answer(i: &Install, person: &str, request: &str) -> serde_json::Value {
        let (account, msg) = seat_card(i, person);
        let at = card_at(account, msg, "");
        for _ in 0..600 {
            i.deliver().await;
            for kind in ["claude.link", "claude.failed"] {
                if let Some(p) = posted(i, &at, kind)
                    .await
                    .into_iter()
                    .find(|p| p["request"] == request)
                {
                    return p;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!(
            "{person}'s card got no claude.link or claude.failed after 30 s of waiting between \
             deliveries"
        );
    }

    /// `code`, sealed as the app seals it to a fresh Claude bundle of
    /// `person`'s card and submitted: the result for that handoff.
    async fn code_from_the_app(i: &Install, person: &str, code: &str) -> serde_json::Value {
        // The bundle first: asking for one sends the seat card if it is not
        // there yet.
        let bundle = request_bundle(i, person, "claude", None)
            .await
            .expect("a bundle for the claude flow");
        let (account, msg) = seat_card(i, person);
        let plain = serde_json::json!({"secret_type": "claude-code", "provider": "claude",
            "secret": code})
        .to_string();
        assert!(submit(i, sealed(&bundle, &plain), account, MsgId::new(msg)).await);
        results(i, &card_at(account, msg, &bundle.handoff))
            .await
            .into_iter()
            .rev()
            .find(|r| r["handoff"] == bundle.handoff.as_str())
            .expect("the submission was answered")
    }

    fn claude_token(i: &Install, person: &str) -> PathBuf {
        i.home.join(format!("secrets/{person}-claude-{person}"))
    }

    /// **The code from the app reaches the waiting login** (#807): a start
    /// on Yuki's seat card posts the link the CLI printed; the code sealed to
    /// a Claude handoff is typed into that login -- one that takes input
    /// arriving at once as a paste, as 2.1.288 does -- checked with one
    /// call, and only then kept: the token at `secrets/yuki-claude-yuki`,
    /// 0600, and `claude-yuki` recorded. The chat is told; the code is not
    /// in it.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_code_from_the_app_reaches_the_waiting_login() {
        let (i, _bin) = claude_for(
            "claude-card-adds",
            &[("yuki", &["k1"])],
            "paste-aware",
            true,
        )
        .await;
        let (_, link) = claude_started(&i, "yuki").await;
        assert_eq!(link["kind"], "claude.link", "{link}");
        assert_eq!(link["url"], crate::reauth::tests::URL);
        let r = code_from_the_app(&i, "yuki", CLAUDE_CODE).await;
        assert_eq!(r["opened"], true, "{r}");
        assert_eq!(r["provider"]["ok"], true, "{r}");
        let file = claude_token(&i, "yuki");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{}\n", crate::reauth::tests::TOKEN)
        );
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            recorded(&i)["claude-yuki"],
            crate::providers::Added::claude("sonnet")
        );
        let dm = i.one_to_one("yuki", "k1").await;
        let seen = i.texts("yuki", dm).await;
        assert!(
            seen.iter()
                .any(|t| t.starts_with("Claude is added for your agents, as \"claude-yuki\"")),
            "{seen:?}"
        );
        assert!(!seen.iter().any(|t| t.contains(CLAUDE_CODE)), "{seen:?}");
    }

    /// **The code is never written under the harness's home** (#807, deploy
    /// on #801): after a sign-in that added Claude, no file anywhere under
    /// the home holds it -- not the spent record, not the login's scratch,
    /// not a log.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_claude_code_is_never_written_under_the_home() {
        let (i, _bin) = claude_for("claude-card-ondisk", &[("yuki", &["k1"])], "good", true).await;
        let _ = claude_started(&i, "yuki").await;
        let r = code_from_the_app(&i, "yuki", CLAUDE_CODE).await;
        assert_eq!(r["provider"]["ok"], true, "{r}");
        fn files(dir: &Path, out: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let t = e.file_type().unwrap();
                if t.is_dir() {
                    files(&e.path(), out);
                } else if t.is_file() {
                    out.push(e.path());
                }
            }
        }
        let mut all = Vec::new();
        files(&i.home, &mut all);
        assert!(all.len() > 10, "the walk found the home: {all:?}");
        assert!(
            all.iter().any(|f| f.ends_with("yuki-claude-yuki")),
            "it walked secrets/"
        );
        for f in all {
            let bytes = std::fs::read(&f).unwrap_or_default();
            assert!(
                !bytes
                    .windows(CLAUDE_CODE.len())
                    .any(|w| w == CLAUDE_CODE.as_bytes()),
                "the code is in {}",
                f.display()
            );
        }
    }

    /// **A code with no login waiting is `no_login`** (#807, deploy on #801):
    /// not the hostile screen. Nothing is kept or recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_claude_code_with_no_login_waiting_is_answered_no_login() {
        let (i, _bin) = claude_for("claude-card-nologin", &[("yuki", &["k1"])], "good", true).await;
        let r = code_from_the_app(&i, "yuki", CLAUDE_CODE).await;
        assert_eq!(r["opened"], false, "{r}");
        assert_eq!(r["reason"], "no_login", "{r}");
        assert!(!claude_token(&i, "yuki").exists());
        assert!(recorded(&i).is_empty());
    }

    /// **The code goes to the handoff's person's login, never another's**
    /// (#807, deploy on #801): with Sam's login waiting and none of Yuki's,
    /// Yuki's code is `no_login` and Sam's login still takes Sam's code.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_claude_code_goes_only_to_its_own_persons_login() {
        let (i, _bin) = claude_for(
            "claude-card-whose",
            &[("yuki", &["k1"]), ("sam", &["s1"])],
            "good",
            true,
        )
        .await;
        let (_, link) = claude_started(&i, "sam").await;
        assert_eq!(link["kind"], "claude.link", "{link}");
        let r = code_from_the_app(&i, "yuki", CLAUDE_CODE).await;
        assert_eq!(
            r["reason"], "no_login",
            "Yuki's code reached Sam's login: {r}"
        );
        assert!(!claude_token(&i, "yuki").exists());
        let r = code_from_the_app(&i, "sam", CLAUDE_CODE).await;
        assert_eq!(r["provider"]["ok"], true, "Sam's login was taken: {r}");
        assert!(claude_token(&i, "sam").exists());
    }

    /// **A second start gets the same link and starts nothing** (#807): one
    /// login per person. One code finishes it; a second, sealed to a second
    /// bundle, finds no login left.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_start_gets_the_same_link() {
        let (i, bin) = claude_for("claude-card-second", &[("yuki", &["k1"])], "good", true).await;
        let (first, a) = claude_started(&i, "yuki").await;
        let (second, b) = claude_started(&i, "yuki").await;
        assert_ne!(first, second);
        assert_eq!(a["kind"], "claude.link", "{a}");
        assert_eq!(b["kind"], "claude.link", "{b}");
        assert_eq!(a["url"], b["url"]);
        assert_eq!(
            crate::claudelogin::tests::setup_tokens_run(&bin),
            1,
            "a second login was started"
        );
        assert_eq!(
            code_from_the_app(&i, "yuki", CLAUDE_CODE).await["provider"]["ok"],
            true
        );
        assert_eq!(
            code_from_the_app(&i, "yuki", CLAUDE_CODE).await["reason"],
            "no_login",
            "a second login was started"
        );
    }

    /// **A start from a group's card is not answered** (#807): a group's
    /// card is nobody's seat. No link, no failure, no login.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_claude_start_from_a_group_card_is_not_answered() {
        // **With Mia** (#1644 part 1): of only Yuki and his agent, the group
        // is his own, and its card his seat.
        let mut i = Install::new("claude-card-group", &[("yuki", &["k1"]), ("mia", &[])]).await;
        let d = vilago_core::test_support::scratch("claude-card-group-bin");
        crate::claudelogin::use_tools(
            &i.home,
            crate::claudelogin::tests::at(crate::claudelogin::tests::stand_in(&d, "good", true)),
        );
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("")) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let chat = i.group("yuki", "family", &["k1", "mia"]).await;
        i.says("yuki", chat, "hello family").await;
        i.deliver().await;
        let family = ConvId(
            chat::Chat::load_from_db(i.person("yuki"), chat)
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
        let request = a_nonce();
        on_seat(
            &i,
            card.account,
            card.msg,
            serde_json::json!({"v": 1, "kind": "claude.start", "request": request}),
        )
        .await;
        // **Nothing was started, at once** (#987): a start's claim is taken
        // before the update is done with, so one wrongly taken is seen here --
        // not after a 2 s sleep, which a loaded machine outlasts and passes.
        assert!(
            crate::claudelogin::tests::nothing_started(
                &i.home,
                &vilago_core::HumanId("yuki".into())
            ),
            "a login was started"
        );
        i.deliver().await;
        let at = card_at(card.account, card.msg, "");
        for kind in ["claude.link", "claude.failed", "claude.fetching"] {
            assert!(posted(&i, &at, kind).await.is_empty(), "{kind} was posted");
        }
        assert_eq!(
            code_from_the_app(&i, "yuki", CLAUDE_CODE).await["reason"],
            "no_login",
            "a login was started for the group's card"
        );
    }

    /// **A refused sign-in is answered in Claude's words, masked** (#807):
    /// `provider.ok: false` and the CLI's line; a token-shaped word it
    /// printed reaches the card cut to its prefix. Nothing is kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_rejected_code_is_answered_with_claudes_words_masked() {
        let (i, _bin) = claude_for(
            "claude-card-refused",
            &[("yuki", &["k1"])],
            "oauth-error",
            true,
        )
        .await;
        let _ = claude_started(&i, "yuki").await;
        let r = code_from_the_app(&i, "yuki", CLAUDE_CODE).await;
        assert_eq!(r["opened"], true, "{r}");
        assert_eq!(r["provider"]["ok"], false, "{r}");
        let why = r["provider"]["reason"].as_str().unwrap();
        assert!(
            why.contains("OAuth error: Request failed with status code 400"),
            "{why}"
        );
        assert!(!claude_token(&i, "yuki").exists());
        assert!(recorded(&i).is_empty());

        let (i, _bin) = claude_for(
            "claude-card-fragment",
            &[("yuki", &["k1"])],
            "fragment",
            true,
        )
        .await;
        let _ = claude_started(&i, "yuki").await;
        let r = code_from_the_app(&i, "yuki", CLAUDE_CODE).await;
        let why = r["provider"]["reason"].as_str().unwrap();
        assert!(why.contains("sk-ant-…"), "{why}");
        assert!(
            !why.contains("sk-ant-oat01"),
            "a token-shaped word reached the card: {why}"
        );
    }

    /// **Signing in again keeps the old token when the check fails** (#807):
    /// a new login whose token does not answer leaves Yuki's token and his
    /// provider as they were.
    #[tokio::test(flavor = "multi_thread")]
    async fn sign_in_again_keeps_the_old_token_when_the_check_fails() {
        let (i, _bin) = claude_for("claude-card-again", &[("yuki", &["k1"])], "good", false).await;
        let yuki = vilago_core::HumanId("yuki".into());
        crate::providers::ChatProviders::open(&i.home)
            .add(
                &yuki,
                "claude-yuki",
                crate::providers::Added::claude("sonnet"),
                1,
            )
            .unwrap();
        let file = claude_token(&i, "yuki");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "sk-ant-oat01-THE-OLD-ONE\n").unwrap();
        let _ = claude_started(&i, "yuki").await;
        let r = code_from_the_app(&i, "yuki", CLAUDE_CODE).await;
        assert_eq!(r["provider"]["ok"], false, "{r}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "sk-ant-oat01-THE-OLD-ONE\n"
        );
        assert_eq!(recorded(&i).len(), 1);
        assert_eq!(
            recorded(&i)["claude-yuki"],
            crate::providers::Added::claude("sonnet")
        );
    }

    /// **A code pasted in the chat is not taken** (#807): no login is
    /// started in the chat any more, so with a login started from the app
    /// waiting, Yuki's code pasted into the chat goes on to the agent, and the
    /// login still takes the code sealed from the app.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_code_pasted_in_the_chat_is_not_taken() {
        let (mut i, _bin) =
            claude_for("claude-card-chatpaste", &[("yuki", &["k1"])], "good", true).await;
        i.answer_with(|_, _| {
            Arc::new(crate::hermetic::Says::new("an agent's answer"))
                as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        let _ = claude_started(&i, "yuki").await;
        let dm = i.one_to_one("yuki", "k1").await;
        i.says("yuki", dm, CLAUDE_CODE).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let seen = i.texts("yuki", dm).await;
        assert!(
            !seen.iter().any(|t| t.starts_with("Got your code.")),
            "the chat took a code for the app's login: {seen:?}"
        );
        let r = code_from_the_app(&i, "yuki", CLAUDE_CODE).await;
        assert_eq!(
            r["provider"]["ok"], true,
            "the app's login was used up: {r}"
        );
    }

    /// **With nothing to run the login with, the card is told why** (#807):
    /// `claude.failed`, in words a person reads.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_claude_start_with_no_claude_is_answered_failed() {
        let (i, _bin) = claude_for("claude-card-nowhere", &[("yuki", &["k1"])], "good", true).await;
        crate::claudelogin::use_tools(
            &i.home,
            crate::claudelogin::Tools {
                claude: crate::claudelogin::Claude::Nowhere,
                isolation: crate::reauth::Isolation::Container,
            },
        );
        let (_, failed) = claude_started(&i, "yuki").await;
        assert_eq!(failed["kind"], "claude.failed", "{failed}");
        assert_eq!(
            failed["reason"],
            "Claude Code is not installed here, and there is no mise to fetch it with"
        );
    }

    /// **What the harness posts is the wire format's golden examples**
    /// (#807): the doc's `claude.start` is answered with a link that has
    /// exactly the keys of the doc's `claude.link`; the doc's plaintext is
    /// typed into that login and adds Claude; a code with no login waiting
    /// is answered as the doc's `no_login`; and a failure has the keys of
    /// the doc's `claude.failed`.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_claude_updates_are_the_wire_formats() {
        let ex = golden();
        let keys = |v: &serde_json::Value| -> Vec<String> {
            let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        let (i, _bin) = claude_for("claude-card-golden", &[("yuki", &["k1"])], "good", true).await;
        let (account, msg) = seat_card(&i, "yuki");
        on_seat(&i, account, msg, ex["claude_start"].clone()).await;
        let request = ex["claude_start"]["request"].as_str().unwrap();
        let link = claude_answer(&i, "yuki", request).await;
        assert_eq!(keys(&link), keys(&ex["claude_link"]));
        assert_eq!(link["kind"], ex["claude_link"]["kind"]);
        assert_eq!(link["v"], ex["claude_link"]["v"]);
        let code = ex["claude_plaintext"]["secret"].as_str().unwrap();
        assert_eq!(
            code_from_the_app(&i, "yuki", code).await["provider"]["ok"],
            true
        );
        let none = code_from_the_app(&i, "yuki", code).await;
        assert_eq!(keys(&none), keys(&ex["claude_no_login"]));
        assert_eq!(none["reason"], ex["claude_no_login"]["reason"]);
        crate::claudelogin::use_tools(
            &i.home,
            crate::claudelogin::Tools {
                claude: crate::claudelogin::Claude::Nowhere,
                isolation: crate::reauth::Isolation::Container,
            },
        );
        let (_, failed) = claude_started(&i, "yuki").await;
        assert_eq!(keys(&failed), keys(&ex["claude_failed"]));
    }

    /// **A start from a one-to-one no longer the person's is not answered**
    /// (#807): Sam, added to k1's copy of Yuki's chat behind dc-core's back,
    /// as the handoff-request test adds him. No link, no failure, and no
    /// login started.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_claude_start_from_a_one_to_one_no_longer_theirs_is_not_answered() {
        let (i, bin) = claude_for("claude-card-third", &[("yuki", &["k1"])], "good", true).await;
        let (account, msg) = seat_card(&i, "yuki");
        let (_, k1) = i.agent("k1");
        let sam = deltachat::contact::Contact::create(&k1, "sam", &crate::hermetic::address("sam"))
            .await
            .unwrap();
        let chat = Message::load_from_db(&k1, MsgId::new(msg))
            .await
            .unwrap()
            .get_chat_id();
        k1.sql()
            .execute(
                "INSERT INTO chats_contacts (chat_id, contact_id) VALUES (?, ?)",
                (chat, sam),
            )
            .await
            .unwrap();
        on_seat(
            &i,
            account,
            msg,
            serde_json::json!({"v": 1, "kind": "claude.start", "request": a_nonce()}),
        )
        .await;
        // **Nothing was started, at once** (#987): a start's claim is taken
        // before the update is done with, so one wrongly taken is seen here --
        // not after a 2 s sleep, which a loaded machine outlasts and passes.
        assert!(
            crate::claudelogin::tests::nothing_started(
                &i.home,
                &vilago_core::HumanId("yuki".into())
            ),
            "a login was started"
        );
        i.deliver().await;
        let at = card_at(account, msg, "");
        for kind in ["claude.link", "claude.failed", "claude.fetching"] {
            assert!(posted(&i, &at, kind).await.is_empty(), "{kind} was posted");
        }
        assert_eq!(
            crate::claudelogin::tests::setup_tokens_run(&bin),
            0,
            "a login was started"
        );
    }

    /// **A Claude code sealed to another flow's handoff is refused** (#807,
    /// the flow binding): sealed to an OpenRouter bundle of Yuki's own card,
    /// it is `unopenable` and reaches no login -- Yuki's waiting login still
    /// takes the code sealed to a Claude bundle.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_claude_code_sealed_to_another_flows_handoff_is_refused() {
        let (i, _bin) =
            claude_for("claude-card-crossflow", &[("yuki", &["k1"])], "good", true).await;
        let _ = claude_started(&i, "yuki").await;
        let bundle = request_bundle(&i, "yuki", "openrouter", None)
            .await
            .expect("an OpenRouter bundle");
        let (account, msg) = seat_card(&i, "yuki");
        let plain = serde_json::json!({"secret_type": "claude-code", "provider": "claude",
            "secret": CLAUDE_CODE})
        .to_string();
        assert!(submit(&i, sealed(&bundle, &plain), account, MsgId::new(msg)).await);
        let r = results(&i, &card_at(account, msg, &bundle.handoff))
            .await
            .into_iter()
            .rev()
            .find(|r| r["handoff"] == bundle.handoff.as_str())
            .expect("answered");
        assert_eq!(r["opened"], false, "{r}");
        assert_eq!(r["reason"], "unopenable", "{r}");
        assert!(!claude_token(&i, "yuki").exists());
        let r = code_from_the_app(&i, "yuki", CLAUDE_CODE).await;
        assert_eq!(r["provider"]["ok"], true, "the login was used up: {r}");
    }
}

/// **Who can post into a card**, pinned where it is decided.
#[cfg(test)]
mod who_can_post {
    /// **No agent tool can name a message**: nothing an agent calls can aim
    /// a status update at a card, a key card's included (#340).
    #[test]
    fn no_tool_can_name_a_message() {
        for t in vilago_tools::Registry::standard().tools() {
            let props = t.schema["properties"]
                .as_object()
                .cloned()
                .unwrap_or_default();
            for p in props.keys() {
                let p = p.to_ascii_lowercase();
                assert!(
                    !(p.contains("msg") || p.contains("message_id") || p.contains("serial")),
                    "{} takes {p:?}, which could name a message",
                    t.name
                );
            }
        }
    }

    /// **Every status update the harness posts goes to a message a harness
    /// store recorded**: the board and seat cards (`cards`, the ones it has
    /// replaced included), a conversation's
    /// reviewer (`reviews`), a key card (`KeyCards`) and an Agent Config card
    /// (`AgentCards`), each through its own function. A new call site fails
    /// here until it is added, by file and function, with where its message
    /// comes from.
    ///
    /// **A chain, one link at a time** (#681): dc-core's call is made in
    /// `dc::send_webxdc_update` and nowhere else but the board's and the
    /// reviewer's own; that is called only by `cards::post`; and that only
    /// by each card's own `post`. A site that skipped a link is a site of
    /// the link it called, and fails here.
    ///
    /// **Every crate's production code, read from disk**
    /// (`vilago_core::test_support::production_calls`), not `source()`: that
    /// held only the files #351 split out of `main.rs`, and `agentcard.rs`
    /// was not one, so its `post` went unread here. (`deploy`'s review of #513
    /// said it passed as keycard's `post`; it was never read.) This test's own
    /// reader stopped at a file's first test module, and so did not read the
    /// code after one (#683).
    ///
    /// **A site is credited to the function it is in** however that function
    /// is declared: any visibility, and `const`, `async` or `unsafe`. Only
    /// `pub(crate)` was stripped at first, so a site in a new `pub async fn`
    /// just after an allowed `post` would have passed as `post` (`deploy`,
    /// reviewing #515).
    #[test]
    fn every_status_update_goes_to_a_message_a_store_recorded() {
        let allowed = [
            // The one function that makes dc-core's call, so a silent room
            // refuses every update (#971): its callers are the next list's.
            // In the bottom layer's crate since #1641, so named by its path.
            ("vilago-home/src/dc.rs", "send_webxdc_update"),
        ];
        // Who calls `dc::send_webxdc_update`: `cards::post`, whose callers
        // are the last list's, and the reviewer's push.
        let door = [
            // The one send for `cards::post`, `cards::post_now` and a snapshot
            // `cards::post` held back (#2221 part F2's review).
            ("cards.rs", "signed_send"),
            // `reviews(home)`'s, or the one it just sent and recorded.
            ("reviews.rs", "give_for_review"),
        ];
        // Who calls `cards::post`.
        let posts = [
            // A sign-in code's wait, asked or ended (#1208 PR B1): on the
            // Setup card that started the login -- the seat card `on_card_tap`
            // found in `cards(home)` for the person's own one-to-one, which
            // the wait recorded -- ...
            ("typed_codes.rs", "post_owed"),
            // ... or on the seat card `cards(home)` holds for the agent's own
            // one-to-one with its person, checked as that just before.
            ("typed_codes.rs", "post_on"),
            // Only ever called by `refresh_seat_card` and `refresh_board_with`,
            // with `cards(home)`'s message or the one `card_for` just sent and
            // recorded.
            ("board.rs", "post_facts"),
            // Only ever called by `on_card_tap`, with the card it found in
            // `cards(home)`'s `by_conv` for the tap it is refusing.
            ("board.rs", "tell_refused"),
            // Only ever called with a `KeyCards` card's message, or with the
            // seat card `on_card_tap` found in `cards(home)`'s `by_conv` for
            // the Setup update it is answering (#805).
            ("keycard.rs", "post"),
            // Only ever called by `open_line` and `line_on_seat`, with the
            // seat card `cards(home)` recorded for the agent's one-to-one
            // with its person, which each has just made sure of (#803; #840
            // cleanup).
            ("board.rs", "post_line"),
            // Only ever called with an `AgentCards` card's message, or one
            // `send_one` just sent and records.
            ("agentcard.rs", "post"),
            // Only ever called by keycard's seat handler, with the seat card
            // `work::on_card_tap` found in `cards(home)` for a person's
            // one-to-one, answering their ring's Connect, New link,
            // Disconnect or agent (#1023).
            ("pebble/setup.rs", "act"),
            // Only ever called with the seat card `work::on_card_tap` found
            // in `cards(home)` for a person's one-to-one (#807).
            ("claudelogin.rs", "post"),
            // Only ever called with the seat card `work::on_card_tap` found
            // in `cards(home)` for a person's one-to-one, or with a card that
            // joined the same person's sign-in from there (#986).
            ("codexlogin.rs", "post"),
            // Only ever called with the seat card `work::on_card_tap` found
            // in `cards(home)` for a person's one-to-one, answering their
            // Allow or Don't allow (#840).
            ("approvals.rs", "post"),
            // Only ever called with the seat card `work::on_card_tap` found
            // in `cards(home)` for a person's one-to-one, answering their
            // Delete of a scheduled job (#965).
            ("jobs.rs", "seat_updates"),
            // The same, answering their Change rules or Disconnect of a
            // Ponto connection (Ponto step 5).
            ("ponto_setup.rs", "seat_updates"),
            // The same, answering their sign-in on another device as it
            // goes: its code, then how it ended (Ponto step 13b).
            ("ponto_device.rs", "seat_updates"),
            // Only ever called with the seat card `work::on_card_tap` found
            // in `cards(home)` for a person's one-to-one, answering their
            // Invite someone (#966).
            ("village.rs", "seat_updates"),
            // Only ever called with the seat card `work::on_card_tap` found
            // in `cards(home)` for a person's one-to-one, answering their
            // Watching tab's taps and asks (#1987 step 6).
            ("watching.rs", "seat_updates"),
            // Only ever called by `work::on_card_tap` with the seat card it
            // found in `cards(home)`, checked still the operator's own
            // one-to-one there: Setup's Signing key taps answered (#2074).
            ("signing.rs", "seat_updates"),
            // The card an invite was asked from, recorded with its yes from
            // that same handler, told what came of it (#966).
            ("inviting.rs", "tell_the_card"),
            // Only ever called by `card_taps::on_card_tap`, with the card it
            // checked is the seat's current one in `cards(home)`, for the
            // `left` ask it is answering, on that seat card alone (#2080, §4).
            ("board.rs", "answer_left"),
            // Only ever called by `card_taps::on_card_tap`, with the card it
            // checked is the seat's current one in `cards(home)`, for the
            // `rowNotes` ask it is answering, on that seat card alone (#2221
            // part F3).
            ("board.rs", "answer_row_notes"),
            // Only ever called by `work::on_card_tap`, with the card it found
            // in `cards(home)` for the `giving` ask it is answering, on that
            // seat card alone (#1022 PR 6).
            ("board.rs", "answer_giving"),
            // Only ever called by `work::on_card_tap`, with the card it found
            // in `cards(home)` for the `envoyGroups` ask it is answering, on
            // that seat card alone (#971 dedicated envoys).
            ("board.rs", "answer_envoy_groups"),
            // A Make visitor refused at the tap, on the founder's own seat
            // card that sent it (#971 §2.3).
            ("visiting.rs", "seat_updates"),
            // A Make visitor answered by the loop, on the card the request
            // store recorded with it (#971 §2.3).
            ("visiting.rs", "visitor_pending"),
            // Only ever called by `work::on_card_tap`, for a group's card,
            // with the card `cards(home)` holds for that group, checked
            // current again there: an envoy's notes asked for (#971
            // transparency).
            ("envoy_job.rs", "answer_asks"),
        ];
        // **Who calls `cards::post_now`** (#2221 part F2's review): a snapshot
        // at once, so only for an answer the person asked for.
        let posts_now = [
            // A tap on Show more or an info link (#2254), answered only
            // on the current seat card that asked for the page.
            ("board.rs", "answer_more"),
            // With `at_once` only: `answer_facts` and `chose`, answering the
            // card's own ask for facts, or a pick it showed out of date.
            ("agentcard.rs", "post_facts"),
            // Only ever called by `card_for` with the card `cards(home)`
            // recorded for the room, as it moves that card to `replaced`: the
            // facts that stop it.
            ("board.rs", "tell_replaced"),
        ];
        // Credited to file and function by the one reader the guards share
        // (#683), which also reads the code after a file's first test module.
        let sites_of = |call: &'static str| -> Vec<(String, String)> {
            vilago_core::test_support::production_calls(&[call])
                .into_iter()
                .map(|s| {
                    let file = s.file.strip_prefix("vilago/src/").unwrap_or(&s.file);
                    (file.to_string(), s.function)
                })
                .collect()
        };
        let sites = sites_of(".send_webxdc_status_update(");
        let door_sites = sites_of("send_webxdc_update(");
        let post_sites = sites_of("cards::post(");
        let post_now_sites = sites_of("cards::post_now(");
        // Only the recorded card for a board refresh, open or put-back.
        let from = [("board.rs", "post_facts")];
        let from_sites = sites_of("cards::post_from(");
        for (allowed, sites, what) in [
            (&allowed[..], &sites, "a status update is posted"),
            (&door[..], &door_sites, "`dc::send_webxdc_update` is called"),
            (&posts[..], &post_sites, "`cards::post` is called"),
            (&from[..], &from_sites, "`cards::post_from` is called"),
            (
                &posts_now[..],
                &post_now_sites,
                "`cards::post_now` is called",
            ),
        ] {
            for (file, _) in allowed {
                assert!(
                    sites.iter().any(|(f, _)| f == file),
                    "{what} nowhere in {file}: this test is blind to it. Found {sites:?}"
                );
            }
            for (file, f) in sites {
                assert!(
                    allowed.contains(&(file.as_str(), f.as_str())),
                    "{what} from {f} in {file}"
                );
            }
        }
    }
}

/// **The look-alike mitigations** (#341), run for real: a key pasted into a
/// one-to-one, an agent's imitation of the card, and a file dc-core would
/// read as its own data.
#[cfg(test)]
mod look_alikes {
    use super::*;
    use crate::hermetic::{address, Install, Says};
    use crate::prompt::SYSTEM_PROMPT;
    use crate::reviews::deliver_files;
    use std::sync::Arc;
    use vilago_core::ConvId;

    const PASTED: &str =
        "sk-or-v1-0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// Which turns ran, by phase name.
    fn turns(i: &mut Install) -> Arc<std::sync::Mutex<Vec<&'static str>>> {
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let l = log.clone();
        i.answer_with(move |_, phase| {
            let (l, p) = (l.clone(), phase.name());
            Arc::new(Says::new("noted").on_ask(move || l.lock().unwrap().push(p)))
                as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        log
    }

    /// Every file under the harness home that is the harness's own -- **not
    /// a dc-core account**, which holds the message it received.
    ///
    /// The accounts are `Accounts::new(home.join("agents"))` and
    /// `Accounts::new(home.join("people").join(person))`
    /// (`hermetic::Install`). Each is an accounts folder: `accounts.toml` and
    /// `accounts.lock`, beside one uuid-named folder per account, and inside
    /// that folder dc-core's `dc.db`. **A folder is skipped only when it holds
    /// a `dc.db`** -- that is what an account is, MEASURED against a live
    /// harness home -- so a folder someone else made in there, or a file put
    /// beside the accounts, is still read.
    ///
    /// **The old one skipped `agents/` and `people/` whole** (#1619, from j2's
    /// review of #1583), so anything put there beside the accounts was hidden
    /// from the scan. `h/<human>/<agent>/` was never skipped, and neither was
    /// any agent's workspace; that part of #1619 was wrong, and j2 said so in
    /// review.
    pub(super) fn harness_files(home: &Path) -> Vec<PathBuf> {
        /// Whether `dir` is one of dc-core's accounts.
        fn is_account(dir: &Path) -> bool {
            dir.join("dc.db").is_file()
        }
        // **Only accounts, and dc-core's own two files in the folder they
        // keep them in.** A file of dc-core's name anywhere else is somebody
        // else's file and gets read.
        let mut skip: Vec<PathBuf> = Vec::new();
        let mut accounts_folders: Vec<PathBuf> = vec![home.join("agents")];
        let people = home.join("people");
        if people.is_dir() {
            for person in std::fs::read_dir(&people).into_iter().flatten().flatten() {
                if person.path().is_dir() {
                    accounts_folders.push(person.path());
                }
            }
        }
        for accounts in accounts_folders {
            if !accounts.is_dir() {
                continue;
            }
            skip.push(accounts.join("accounts.toml"));
            skip.push(accounts.join("accounts.lock"));
            for e in std::fs::read_dir(&accounts).into_iter().flatten().flatten() {
                if is_account(&e.path()) {
                    skip.push(e.path());
                }
            }
        }
        let mut out = Vec::new();
        let mut dirs = vec![home.to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if skip.contains(&p) {
                    continue;
                }
                if p.is_dir() {
                    dirs.push(p);
                } else {
                    out.push(p);
                }
            }
        }
        out
    }

    /// **A key pasted into a one-to-one never reaches a turn**: no turn runs,
    /// the agent's copy is deleted, the person is told what to do, and the
    /// key is in none of the harness's own files -- the room record and the
    /// conversation files included.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pasted_key_never_reaches_a_turn() {
        let mut i = Install::new("pasted", &[("yuki", &["q1"])]).await;
        let log = turns(&mut i);
        let dm = i.one_to_one("yuki", "q1").await;
        i.says("yuki", dm, &format!("here is my key: {PASTED}"))
            .await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;

        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t.contains("That looked like a key for OpenRouter, so I deleted it")),
            "{said:?}"
        );
        let (_, q1) = i.agent("q1");
        let copy = arrived.iter().find(|a| a.account.is_some()).unwrap();
        assert!(
            Message::load_from_db(&q1, copy.msg_id)
                .await
                .map_or(true, |m| m.get_chat_id().is_trash()),
            "the agent's copy was kept"
        );
        for f in harness_files(&i.home) {
            let text = String::from_utf8_lossy(&std::fs::read(&f).unwrap()).to_string();
            assert!(!text.contains(PASTED), "the key is in {}", f.display());
        }
    }

    /// **A Delta Chat secret key never reaches a turn, in a one-to-one or a
    /// group** (#2112 PR D, decision 10): pasted as its armor, attached as
    /// Delta Chat's export names it, as a backup, and as a binary key under
    /// another name. No turn runs; every agent's copy is deleted; the person
    /// is told, once a message; and the key is in none of the harness's own
    /// files. A public key, the control, is a message like any other.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_delta_chat_secret_key_never_reaches_a_turn() {
        use crate::dc::Viewtype;
        let mut i = Install::new("chatkey", &[("yuki", &["q1", "q2"])]).await;
        let log = turns(&mut i);
        let dm = i.one_to_one("yuki", "q1").await;
        let family = i.group("yuki", "family", &["q1", "q2"]).await;
        // **Yuki's own key**, the one his account holds, as his device's
        // export wrote it before dc-core 2.72 took self-key export out: the
        // file names are the ones that export used.
        let key = i.device_key("yuki");
        let secret = key.to_armored_string(Default::default()).unwrap();
        let public = key
            .to_public_key()
            .to_armored_string(Default::default())
            .unwrap();
        let export_name = "private-key-default-1.asc".to_string();
        let public_name = "public-key-default-1.asc".to_string();
        let binary = {
            use pgp::composed::Deserializable as _;
            use pgp::ser::Serialize as _;
            pgp::composed::SignedSecretKey::from_string(&secret)
                .unwrap()
                .0
                .to_bytes()
                .unwrap()
        };
        const BACKUP: &[u8] = b"a backup's bytes: 3f9c-not-a-real-tar";
        for chat in [dm, family] {
            i.says("yuki", chat, &format!("my key:\n{secret}")).await;
            for (name, bytes) in [
                (export_name.as_str(), secret.as_bytes()),
                ("delta-chat-backup-2026-12-01-00-yuki.tar", BACKUP),
                ("notes.bin", binary.as_slice()),
            ] {
                i.sends_file("yuki", chat, Viewtype::File, name, bytes)
                    .await;
                // The device's own copy, which `sends_file` writes in the home.
                std::fs::remove_file(i.home.join(format!("outgoing-{}", name.len()))).unwrap();
            }
        }
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;

        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        for chat in [dm, family] {
            let said = i.texts("yuki", chat).await;
            let told = |w: &str| said.iter().filter(|t| t.starts_with(w)).count();
            assert_eq!(
                (
                    told("That was your Delta Chat secret key. I deleted my copy without reading it."),
                    told("That looked like a Delta Chat backup, which holds your secret key"),
                ),
                (3, 1),
                "{said:?}"
            );
        }
        let copies: Vec<_> = arrived.iter().filter(|a| a.account.is_some()).collect();
        assert_eq!(
            copies.len(),
            4 + 4 * 2,
            "q1's in each chat, q2's in the group"
        );
        for a in copies {
            let ctx = &i.accounts[&a.account.unwrap()];
            assert!(
                Message::load_from_db(ctx, a.msg_id)
                    .await
                    .map_or(true, |m| m.get_chat_id().is_trash()),
                "an agent's copy was kept"
            );
        }
        let body: Vec<&str> = secret.lines().filter(|l| l.len() >= 60).collect();
        assert!(body.len() > 2, "{secret}");
        for f in harness_files(&i.home) {
            let bytes = std::fs::read(&f).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert!(
                !body.iter().any(|l| text.contains(l)),
                "the key is in {}",
                f.display()
            );
            assert!(
                !bytes.windows(binary.len()).any(|w| w == binary.as_slice()),
                "the binary key is in {}",
                f.display()
            );
            assert!(
                !text.contains("3f9c-not-a-real-tar"),
                "the backup is in {}",
                f.display()
            );
        }

        // **The control: a public key is a message like any other.**
        i.sends_file("yuki", dm, Viewtype::File, &public_name, public.as_bytes())
            .await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(!log.lock().unwrap().is_empty(), "a public key took no turn");
    }

    /// **A binary secret key padded past dc-core's split**, so its words
    /// come first and its file after (#832), as `notes.bin`.
    fn a_big_binary_key() -> Vec<u8> {
        use pgp::ser::Serialize as _;
        let key =
            deltachat::internals_for_benches::create_dummy_keypair("yuki@example.org").unwrap();
        let mut file = key.to_bytes().unwrap();
        file.resize(200_000, 0);
        file
    }

    /// Whether `bytes` are in any of the harness's own files.
    fn in_harness_files(i: &Install, bytes: &[u8]) -> Option<PathBuf> {
        harness_files(&i.home).into_iter().find(|f| {
            std::fs::read(f)
                .unwrap()
                .windows(bytes.len())
                .any(|w| w == bytes)
        })
    }

    /// **A secret key in a file that lands after its words never reaches a
    /// turn** (j2's review of #2122, 2): the words are held for the file,
    /// and when it lands its turn is resumed, finds the key, deletes it and
    /// says so; nothing copies it to the room.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_secret_key_that_lands_after_its_words_never_reaches_a_turn() {
        use crate::dc::Viewtype;
        let mut i = Install::new("latekey", &[("yuki", &["q1"])]).await;
        let log = turns(&mut i);
        let dm = i.one_to_one("yuki", "q1").await;
        let file = a_big_binary_key();
        i.sends_file("yuki", dm, Viewtype::File, "notes.bin", &file)
            .await;
        std::fs::remove_file(i.home.join("outgoing-9")).unwrap();
        let arrived = i.deliver_all_but_files().await;
        i.walk(&arrived).await;
        assert_eq!(
            crate::latefiles::late_files(&i.home).load().messages.len(),
            1,
            "the words wait for their file"
        );
        i.deliver().await;
        let (_, q1) = i.agent("q1");
        let at = arrived.iter().find(|a| a.account.is_some()).unwrap();
        let st = Arc::new(i.st.clone());
        let (queues, lanes) = (Default::default(), crate::cli::Lanes::new());
        if let Some(d) = crate::latefiles::file_landed(
            &i.home,
            &i.accounts,
            &st,
            &queues,
            &lanes,
            &q1,
            at.msg_id,
        )
        .await
        {
            d.await.unwrap();
        }
        i.deliver().await;
        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t.starts_with("That was your Delta Chat secret key. I deleted my copy")),
            "{said:?}"
        );
        assert!(Message::load_from_db(&q1, at.msg_id)
            .await
            .map_or(true, |m| m.get_chat_id().is_trash()));
        assert_eq!(in_harness_files(&i, &file[..256]), None);
    }

    /// **And one that lands while its words wait the few seconds a stub is
    /// fetched for** (j2's review of #2122, 2): checked again once it's
    /// here, before it's copied, so neither a turn nor the room's folder
    /// gets it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_secret_key_fetched_with_its_words_never_reaches_a_turn() {
        use crate::dc::Viewtype;
        let mut i = Install::new("fetchkey", &[("yuki", &["q1"])]).await;
        let log = turns(&mut i);
        let dm = i.one_to_one("yuki", "q1").await;
        let file = a_big_binary_key();
        i.sends_file("yuki", dm, Viewtype::File, "notes.bin", &file)
            .await;
        std::fs::remove_file(i.home.join("outgoing-9")).unwrap();
        let arrived = i.deliver_all_but_files().await;
        tokio::join!(i.walk(&arrived), async {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            i.deliver().await;
        });
        i.deliver().await;
        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        assert!(
            crate::latefiles::late_files(&i.home)
                .load()
                .messages
                .is_empty(),
            "nothing waits for a file that came"
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t.starts_with("That was your Delta Chat secret key. I deleted my copy")),
            "{said:?}"
        );
        let (_, q1) = i.agent("q1");
        let at = arrived.iter().find(|a| a.account.is_some()).unwrap();
        assert!(Message::load_from_db(&q1, at.msg_id)
            .await
            .map_or(true, |m| m.get_chat_id().is_trash()));
        assert_eq!(in_harness_files(&i, &file[..256]), None);
    }

    /// **A secret key is deleted even where nothing is answered** (j2's
    /// review of #2122, 5): from a key nobody here has, `on_message` reads
    /// no further, and the key went first.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_secret_key_from_a_stranger_is_deleted_all_the_same() {
        let mut i = Install::new("strangerkey", &[("yuki", &["q1"])]).await;
        let log = turns(&mut i);
        i.add_stranger("mallory").await;
        let dm = i.one_to_one("mallory", "q1").await;
        i.says(
            "mallory",
            dm,
            "-----BEGIN PGP PRIVATE KEY BLOCK-----\n\nxVgEZ3strangerskey\n",
        )
        .await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(log.lock().unwrap().is_empty());
        let (_, q1) = i.agent("q1");
        let at = arrived.iter().find(|a| a.account.is_some()).unwrap();
        assert!(
            Message::load_from_db(&q1, at.msg_id)
                .await
                .map_or(true, |m| m.get_chat_id().is_trash()),
            "the stranger's key was kept"
        );
    }

    /// **A message edited into a secret key is deleted** (j2's review of
    /// #2122, 7): dc-core rewrites it in place and says only that it
    /// changed. Told once, however often that's said.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_edited_into_a_secret_key_is_deleted() {
        let mut i = Install::new("editkey", &[("yuki", &["q1"])]).await;
        let _log = turns(&mut i);
        let dm = i.one_to_one("yuki", "q1").await;
        i.says("yuki", dm, "hello").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        let yuki = i.person("yuki");
        let mut his = None;
        for item in deltachat::chat::get_chat_msgs(yuki, dm).await.unwrap() {
            if let deltachat::chat::ChatItem::Message { msg_id } = item {
                let m = Message::load_from_db(yuki, msg_id).await.unwrap();
                if m.get_text() == "hello" {
                    his = Some(msg_id);
                }
            }
        }
        deltachat::chat::send_edit_request(
            yuki,
            his.expect("his hello"),
            "-----BEGIN PGP PRIVATE KEY BLOCK-----\n\nxVgEZ3editedkey\n".into(),
        )
        .await
        .unwrap();
        i.deliver().await;
        let (_, q1) = i.agent("q1");
        let at = arrived.iter().find(|a| a.account.is_some()).unwrap();
        for _ in 0..2 {
            crate::inbound::secret_key_edited_in(&i.home, &i.st.registry, &q1, at.msg_id).await;
        }
        i.deliver().await;
        assert!(Message::load_from_db(&q1, at.msg_id)
            .await
            .map_or(true, |m| m.get_chat_id().is_trash()));
        let said = i.texts("yuki", dm).await;
        assert_eq!(
            said.iter()
                .filter(|t| t.starts_with("That was your Delta Chat secret key. I deleted my copy"))
                .count(),
            1,
            "{said:?}"
        );
    }

    /// The control: prose that mentions a prefix is a message like any other.
    /// **A Bluesky app password pasted into a one-to-one is caught the same
    /// way** (#892), and the person is told to revoke it in Bluesky and to
    /// set Bluesky up instead.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pasted_bluesky_app_password_never_reaches_a_turn() {
        let mut i = Install::new("pastedbsky", &[("yuki", &["q3"])]).await;
        let log = turns(&mut i);
        let dm = i.one_to_one("yuki", "q3").await;
        i.says("yuki", dm, "my bluesky one: abcd-12ef-gh34-ij56")
            .await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;

        assert!(
            log.lock().unwrap().is_empty(),
            "a turn ran: {:?}",
            log.lock().unwrap()
        );
        let said = i.texts("yuki", dm).await;
        assert!(
            said.iter()
                .any(|t| t.contains("That looked like a Bluesky app password")
                    && t.contains("set up bluesky")),
            "{said:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prose_about_keys_still_gets_its_turn() {
        let mut i = Install::new("prose", &[("yuki", &["q2"])]).await;
        let log = turns(&mut i);
        let dm = i.one_to_one("yuki", "q2").await;
        i.says(
            "yuki",
            dm,
            "does sk-learn run on your box? my key starts sk-or-",
        )
        .await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            log.lock().unwrap().contains(&"answer"),
            "{:?}",
            log.lock().unwrap()
        );
    }

    /// Yuki writes to `agent` first, which is what gives its account a
    /// one-to-one with him to send into.
    async fn said_hello(i: &Install, agent: &str) {
        let dm = i.one_to_one("yuki", agent).await;
        i.says("yuki", dm, "hello").await;
        i.deliver().await;
    }

    /// Queue `bytes` as `name` from `agent` into Yuki's one-to-one with it, and
    /// hand it over as the harness would.
    async fn sent(i: &Install, agent: &str, name: &str, bytes: &[u8]) -> Result<(), String> {
        let dir = i.home.join("files");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        let outbox = vilago_core::Outbox::open(&i.home).unwrap();
        let conv = ConvId::direct(&address(agent), &address("yuki"));
        let asked = outbox
            .ask(
                &vilago_core::AgentId(agent.into()),
                &conv,
                path.to_str().unwrap(),
                "",
            )
            .unwrap();
        deliver_files(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let all = outbox.all().unwrap();
        let why = all.iter().rev().find_map(|e| match &e.kind {
            vilago_core::outbox::Kind::Failed { asked: a, why } if *a == asked.seq => {
                Some(why.clone())
            }
            _ => None,
        });
        match why {
            Some(w) => Err(w),
            None => Ok(()),
        }
    }

    /// **A queued file replaced by a link before it is sent is not sent**
    /// (#574). The path was checked when the agent asked, but the send runs
    /// after the turn, and another member's turn can swap the file for a link
    /// in between: the harness would then send what the link points at.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_queued_file_replaced_by_a_link_is_not_sent() {
        let i = Install::new("swapped-send", &[("yuki", &["q4"])]).await;
        said_hello(&i, "q4").await;
        let dir = i.home.join("files");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notes.txt");
        std::fs::write(&path, "notes").unwrap();
        let secret = i.home.join("secret-elsewhere");
        std::fs::write(&secret, "SECRET").unwrap();
        let outbox = vilago_core::Outbox::open(&i.home).unwrap();
        let conv = ConvId::direct(&address("q4"), &address("yuki"));
        let asked = outbox
            .ask(
                &vilago_core::AgentId("q4".into()),
                &conv,
                path.to_str().unwrap(),
                "",
            )
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&secret, &path).unwrap();

        deliver_files(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();

        let all = outbox.all().unwrap();
        let why = all.iter().rev().find_map(|e| match &e.kind {
            vilago_core::outbox::Kind::Failed { asked: a, why } if *a == asked.seq => {
                Some(why.clone())
            }
            _ => None,
        });
        let why = why.expect("the swapped file was sent");
        assert!(why.contains("opening"), "{why}");
    }

    /// **A directory on a queued file's path relinked before the send does
    /// not redirect it** (#574): `deploy`'s probe, through the real send.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_directory_relinked_before_the_send_does_not_redirect_it() {
        let i = Install::new("relinked-send", &[("yuki", &["q5"])]).await;
        said_hello(&i, "q5").await;
        let sub = i.home.join("files").join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("notes.txt"), "notes").unwrap();
        let outside = i.home.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("notes.txt"), "SECRET").unwrap();
        let outbox = vilago_core::Outbox::open(&i.home).unwrap();
        let conv = ConvId::direct(&address("q5"), &address("yuki"));
        let queued = sub.canonicalize().unwrap().join("notes.txt");
        let asked = outbox
            .ask(
                &vilago_core::AgentId("q5".into()),
                &conv,
                queued.to_str().unwrap(),
                "",
            )
            .unwrap();
        std::fs::rename(&sub, i.home.join("files").join("sub.gone")).unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();

        deliver_files(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();

        let why = outbox
            .all()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match &e.kind {
                vilago_core::outbox::Kind::Failed { asked: a, why } if *a == asked.seq => {
                    Some(why.clone())
                }
                _ => None,
            });
        let why = why.expect("the file behind the relinked directory was sent");
        assert!(why.contains("opening"), "{why}");
    }

    /// **An agent's imitation of the Tasks app or the key card is refused**
    /// (#341, #805), and an ordinary app still goes through.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_imitation_of_the_card_is_refused_and_another_app_is_sent() {
        let i = Install::new("imitation", &[("yuki", &["q3"])]).await;
        said_hello(&i, "q3").await;
        const OURS: &str = "looks like the harness's own Vilago app or Setup card";
        let bundle = serde_json::json!({"v": 1, "handoff": "00112233445566778899aabbccddeeff",
            "identity_pk": "x", "handoff_pk": "y", "expires_at": 1, "handoff_sig": "z"});
        let why = sent(
            &i,
            "q3",
            "app.xdc",
            &super::end_to_end::an_old_cards_bytes(&bundle),
        )
        .await
        .expect_err("the imitation was sent");
        assert!(why.contains(OURS), "{why}");
        let identity = Handoffs::open(&i.home).unwrap().identity_pk().unwrap();
        let why = sent(
            &i,
            "q3",
            "chores.xdc",
            &vilago_board::card(&identity, false, false, "").unwrap(),
        )
        .await
        .expect_err("the Tasks app was sent as an agent's");
        assert!(why.contains(OURS), "{why}");
        let chess = vilago_core::xdc::build(&[
            ("index.html", b"<p>a game of chess</p>".as_slice()),
            ("manifest.toml", b"name = \"Chess\"\n".as_slice()),
        ]);
        assert_eq!(sent(&i, "q3", "chess.xdc", &chess).await, Ok(()));
        // The same app under either's name as its file name is not.
        for name in ["Add a provider key.xdc", "Tasks.xdc"] {
            let why = sent(&i, "q3", name, &chess)
                .await
                .expect_err("sent under the card's name");
            assert!(why.contains(OURS), "{name}: {why}");
        }
        // Nor is the card under an upper-case extension, which dc-core still
        // sends as an app (deploy, reviewing #399).
        let why = sent(
            &i,
            "q3",
            "app.XDC",
            &super::end_to_end::an_old_cards_bytes(&bundle),
        )
        .await
        .expect_err("the imitation was sent as .XDC");
        assert!(why.contains(OURS), "{why}");
    }

    /// **A file dc-core reads as its own data is refused** (deploy, on
    /// #398): as `status-update.json` it would be a result in the person's
    /// key card. The same bytes under another name go through.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_dc_core_would_read_as_its_own_data_is_refused() {
        let i = Install::new("reserved", &[("yuki", &["q4"])]).await;
        said_hello(&i, "q4").await;
        let fake = br#"{"updates":[{"payload":{"v":1,"kind":"handoff.result","opened":true}}]}"#;
        for name in [
            "status-update.json",
            "Multi-Device-Sync.json",
            "location.kml",
        ] {
            let why = sent(&i, "q4", name, fake).await.expect_err(name);
            assert!(why.contains("reads as its own data"), "{name}: {why}");
        }
        assert_eq!(sent(&i, "q4", "notes.json", fake).await, Ok(()));
    }

    /// **Agents are told where keys go**: Setup in the Tasks app (#805).
    #[test]
    fn the_prompt_says_keys_go_only_through_setup() {
        assert!(SYSTEM_PROMPT
            .contains("only ever handed over in Setup, in the harness's own Vilago app"));
        assert!(SYSTEM_PROMPT.contains("`add_provider`"));
        assert!(SYSTEM_PROMPT.contains("Never ask anybody to paste a key into the chat"));
    }
}

#[cfg(test)]
mod asking_by_name {
    use super::*;

    #[test]
    fn add_provider_names_a_kind_or_defaults_to_openrouter() {
        let kind = |t: &str| provider_asked(t).map(|r| r.map(|k| k.kind));
        assert_eq!(kind("add provider"), Some(Ok("openrouter")));
        assert_eq!(kind("  Add Provider  "), Some(Ok("openrouter")));
        assert_eq!(kind("add provider ollama"), Some(Ok("ollama")));
        assert!(matches!(kind("add provider llama"), Some(Err(_))));
        assert_eq!(kind("add providers"), None, "not the words");
        assert_eq!(kind("please add provider"), None);
        assert_eq!(kind("hello"), None);
    }
}

/// **Setup's question after mail is set up** (#2019, step 3): Yes makes one
/// quiet job woken by any mail, 8am to 8pm, in the person's one-to-one with the
/// agent of that chat, with the mock's prompt; asked twice it is made once; with
/// no mail set up it isn't made; and Not now makes nothing.
#[cfg(test)]
mod mail_replies_offer {
    use super::*;

    fn registry() -> (
        vilago_core::Humans,
        vilago_core::InstanceKey,
        vilago_core::ConvId,
    ) {
        let mut st = crate::state::State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry
            .add_instance(&vilago_core::HumanId("yuki".into()), "j1", 1, "j1@x");
        let seat = vilago_core::InstanceKey::new("yuki", "j1");
        let conv = st.registry.seat_of(&seat).expect("a seat");
        (st.registry, seat, conv)
    }

    /// **The Board's question says the sync's interval**, the one number
    /// (#2022), as the harness's answer does: the page can't read a Rust
    /// constant, so this holds its sentence to it.
    #[test]
    fn the_offer_says_the_syncs_interval() {
        let page = include_str!("../../vilago-board/app/parts/49-other-logins.js");
        let m = vilago_core::MAIL_SYNC_EVERY_SECS / 60;
        let said = format!(
            "It looks at new mail every {m} minutes, 8am to 8pm, every day. Nothing is sent without your tap."
        );
        assert!(page.contains(&said), "the offer's words: {said}");
        assert!(!page.contains("looks at new mail as it comes"));
    }

    #[test]
    fn yes_makes_the_quiet_job_once_and_with_no_mail_it_makes_none() {
        let home = vilago_core::test_support::scratch("mail-replies-offer");
        let (registry, seat, conv) = registry();
        let now = vilago_core::now();
        // No mail set up: not made, and said.
        let (ok, said) = start_mail_replies(&home, &registry, &seat, &conv, now);
        assert!(!ok && said.contains("isn't set up yet"), "{said}");
        let store = vilago_core::Schedules::open(&home).unwrap();
        assert!(store.live(now).unwrap().is_empty(), "nothing was made");
        // Mail set up: made, once.
        crate::connections::link_google(&home, &seat.human, "yuki@gmail.com", "abcdefghijklmnop")
            .unwrap();
        let (ok, said) = start_mail_replies(&home, &registry, &seat, &conv, now);
        assert!(ok, "{said}");
        assert!(
            said.contains(&format!(
                "looks at new mail every {} minutes, 8am to 8pm, every day",
                vilago_core::MAIL_SYNC_EVERY_SECS / 60
            )),
            "{said}"
        );
        assert!(!said.contains("as it comes"), "{said}");
        assert!(
            said.ends_with("Nothing is sent without your tap."),
            "{said}"
        );
        let (ok2, _) = start_mail_replies(&home, &registry, &seat, &conv, now + 5);
        assert!(ok2);
        let live = store.live(now + 5).unwrap();
        assert_eq!(live.len(), 1, "asked twice, made once");
        let job = &live[0];
        assert!(job.is_mail_replies() && job.quiet);
        assert_eq!(job.conv, conv, "in the person's one-to-one with that agent");
        assert_eq!(job.created_by, seat.human);
        let wake = job.on_mail.as_ref().unwrap();
        assert!(wake.any && wake.from.is_empty());
        assert_eq!(wake.hours, Some(vilago_core::Hours::MAIL));
        assert_eq!(
            job.prompt,
            "Draft replies to mail\nWhen new mail asks Yuki something, read it and draft a reply for Yuki to send. Say nothing unless there's a mail to answer."
        );
        assert_eq!(job.news.as_deref(), Some("there's a mail to answer"));
        // Another person's job in the same chat isn't this one, and it's said when it's on.
        assert_eq!(wake.said(), "when new mail comes, 8:00 to 20:00");
    }

    /// **The Jobs tab's facts for it**: titled by its first line, shown without
    /// it, quiet, woken by mail, and the one "Turn it off" is for; another job
    /// isn't.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_jobs_tab_is_told_it_is_the_mail_job() {
        let home = vilago_core::test_support::scratch("mail-replies-facts");
        let (registry, seat, conv) = registry();
        crate::connections::link_google(&home, &seat.human, "yuki@gmail.com", "abcdefghijklmnop")
            .unwrap();
        let now = vilago_core::now();
        assert!(start_mail_replies(&home, &registry, &seat, &conv, now).0);
        let store = vilago_core::Schedules::open(&home).unwrap();
        store
            .create(
                conv.clone(),
                "0 17 * * 5".into(),
                "Remind me to water the plants.".into(),
                true,
                seat.human.clone(),
                None,
                None,
                false,
                now,
            )
            .unwrap();
        let st = crate::state::State {
            registry,
            ..Default::default()
        };
        let (_accounts, ctx) = crate::a_real_dc_core_account::one().await;
        let facts = crate::jobs::jobs_facts(&home, &ctx, &st, &seat, now).await;
        let by = |t: &str| {
            facts
                .iter()
                .find(|j| j["title"] == t)
                .unwrap_or_else(|| panic!("{t}: {facts:?}"))
        };
        let mail = by("Draft replies to mail");
        assert_eq!(mail["replies"], true);
        assert_eq!(mail["quiet"], true);
        assert_eq!(mail["mail"], true);
        assert_eq!(mail["says"], "there's a mail to answer");
        assert_eq!(mail["when"], "when new mail comes, 8:00 to 20:00");
        assert_eq!(
            mail["prompt"],
            "When new mail asks Yuki something, read it and draft a reply for Yuki to send. Say nothing unless there's a mail to answer."
        );
        let plants = by("Remind me to water the plants.");
        assert_eq!(
            (
                plants["replies"].clone(),
                plants["quiet"].clone(),
                plants["mail"].clone()
            ),
            (false.into(), false.into(), false.into())
        );
        assert!(plants["says"].is_null());
    }
}
