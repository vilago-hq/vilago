//! **The Agent Config protocol, the harness's side** (#499): keeping a seat
//! card's Agents tab current, answering it for models, and recording the
//! change a person chose in it. Design:
//! `docs/designs/2026-09-29-agent-config-card.md` §C and §D; protocol:
//! `docs/agent-config-wire-format.md`. Since #803 the app is the Tasks app
//! (`crates/vilago-board`). The Agent Config card's own crate is gone, and
//! nothing answers an update from one still in a chat.
//!
//! **Nothing here writes what an agent runs on.** A press of Apply is checked
//! and recorded as a `ChosenInCard` request in the edit store, and
//! `apply_pending_edits` writes it on the loop's housekeeping tick, as it
//! writes every other change: `State` keeps one writer. What is here posts the
//! result back once that request settles (`tell_the_card`).

use crate::accounts::AccountMap;
use crate::config;
use crate::dc::Accounts;
use crate::dc::Context;
use crate::dc::Message;
use crate::dc::MsgId;
use crate::providers::provider_for;
use crate::questions::edit_refusal;
use crate::questions::post_question;
use crate::questions::record_edit;
use crate::questions::write_edit;
use crate::rooms::seat_of;
use crate::state::instance_dir;
use crate::state::State;
use anyhow::Context as _;
use anyhow::Result;
use serde::Deserialize;
use serde::Serialize;
use std::path::{Path, PathBuf};
use vilago_core::agentcards::{AgentCards, Card};
use vilago_core::ConvId;
use vilago_core::InstanceKey;
use vilago_home::here::Here;

/// What the card is told when handling one of its updates panicked, so it
/// is not left waiting. The Setup card's "something on our side".
const UNAVAILABLE: &str = "Something on the harness's side isn't working; nothing was changed.";

/// **The words that ask for the card** (#500): `agent config`, trimmed and
/// ignoring case, as `reauth::is_the_ask` reads `renew login`.
pub(crate) const ASK: &str = "agent config";

pub(crate) fn is_the_ask(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case(ASK)
}

/// **The words that open New agent** (#804): `new agent`, trimmed and
/// ignoring case, as `agent config` is read.
pub(crate) const NEW_AGENT: &str = "new agent";

pub(crate) fn is_new_agent(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case(NEW_AGENT)
}

/// **`new agent`, answered** (#804): a line in this one-to-one that opens the
/// Tasks app's New agent flow, or, when it could not be posted, a message
/// from `agent` into `chat` that says so.
///
/// **Its future is boxed here, inside the callee, with the send in it**:
/// `on_message`'s frame is near the test thread's stack (see
/// `claudelogin::reply`). MEASURED: with the send awaited in `on_message`,
/// `the_renewal_words_are_the_harnesss_only_from_the_owner_in_a_one_to_one`
/// overflowed its stack, and passed with the branch taken out.
pub(crate) fn new_agent_asked<'a>(
    home: &'a Path,
    accounts: &'a AccountMap,
    st: &'a State,
    key: &'a InstanceKey,
    agent: &'a Context,
    chat: crate::dc::ChatId,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(async move {
        if let Err(e) = crate::board::open_line(
            home,
            accounts,
            st,
            key,
            "New agent: tap to open",
            "index.html#new-agent",
        )
        .await
        {
            crate::dc::send_text(
                agent,
                chat,
                format!("I could not open the Vilago app: {e:#}"),
            )
            .await?;
        }
        Ok(())
    })
}

/// **The words, answered** (#803): a line in this one-to-one that opens
/// `key`'s agent's page in the Tasks app, where its editors are. No Agent
/// Config card is sent any more. `Some` is what to say when the line could
/// not be posted; `None` when the line is the answer.
pub(crate) async fn asked_by_name(
    at: Here<'_>,
    key: &InstanceKey,
    _conv: &ConvId,
    _turn: &vilago_core::TurnId,
) -> Result<Option<String>> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    match open_page(Here::new(home, accounts, st), key, &key.agent).await {
        Ok(()) => Ok(None),
        Err(e) => Ok(Some(format!("I could not open the Vilago app: {e:#}"))),
    }
}

/// **The line that opens `agent`'s page** in `key`'s one-to-one: "j1's
/// settings: tap to open", to `index.html#agent-j1`.
async fn open_page(at: Here<'_>, key: &InstanceKey, agent: &vilago_core::AgentId) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let info = format!("{}'s settings: tap to open", st.registry.shown(agent));
    let href = format!("index.html#agent-{}", agent.0);
    crate::board::open_line(home, accounts, st, key, &info, &href).await
}

/// **An agent's provider, model and effort as they are now**: what the card
/// shows, and what an apply's `was` is checked against. `model` is the one it
/// runs -- its provider's default when nothing overrides it, `None` only for a
/// CLI's built-in default -- and `effort` is `None` when the model runs at its
/// own default.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Setting {
    pub(crate) provider: String,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
}

pub(crate) fn setting_of(
    home: &Path,
    cfg: &config::Config,
    st: &State,
    key: &InstanceKey,
) -> Result<Setting> {
    let c = provider_for(home, cfg, st, key)?;
    let effort = vilago_core::Definition::load(&instance_dir(home, key))
        .ok()
        .and_then(|d| d.effort().map(|e| e.as_str().to_string()));
    Ok(Setting {
        provider: c.name,
        model: c.provider.model_name().map(str::to_string),
        effort,
    })
}

/// **What an agent runs on, as a bug report's footer says it** (#2078):
/// its provider's kind -- never its name, which may be a person's
/// (`openrouter-yuki`) -- and its model.
pub(crate) fn runtime_of(
    home: &Path,
    cfg: &config::Config,
    st: &State,
    key: &InstanceKey,
) -> Result<(String, String)> {
    let c = provider_for(home, cfg, st, key)?;
    Ok((
        kind_of(&c.provider).to_string(),
        c.provider
            .model_name()
            .unwrap_or("its own default model")
            .to_string(),
    ))
}

/// A setting in words, as an agent is told it: "openrouter-yuki
/// z-ai/glm-5.3-flashx, effort low".
pub(crate) fn described(s: &Setting) -> String {
    format!(
        "{} {}, effort {}",
        s.provider,
        s.model.as_deref().unwrap_or("(its own default model)"),
        s.effort.as_deref().unwrap_or("the model's default")
    )
}

fn kind_of(p: &config::Provider) -> &'static str {
    match p {
        config::Provider::ClaudeCode { .. } => "claude-code",
        config::Provider::Codex { .. } => "codex",
        config::Provider::OpenaiCompatible { .. } => "openai-compatible",
    }
}

/// **What a person last chose on the model step** (#625): the makers, how
/// many generations, the two toggles and the sort, as their card last sent
/// them. Kept per person, so a new card version, or the card on another
/// device, opens where they left off.
///
/// **Every field defaults, and a present `null` reads as absent**, so a file
/// an older or newer harness wrote still parses. The store reads a file it
/// cannot parse as empty, and the next write would then keep only the one
/// person who wrote it (the review of #638).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Prefs {
    #[serde(deserialize_with = "vilago_core::json::null_is_absent")]
    pub(crate) makers: Vec<String>,
    /// 1 to 3 for the latest one to three, 0 for all.
    #[serde(deserialize_with = "vilago_core::json::null_is_absent")]
    pub(crate) generations: u8,
    #[serde(deserialize_with = "vilago_core::json::null_is_absent")]
    pub(crate) agent_ready: bool,
    #[serde(deserialize_with = "vilago_core::json::null_is_absent")]
    pub(crate) newest_per_line: bool,
    /// `"new"`, `"cheap"`, `"context"` or `"fast"` (#632).
    #[serde(deserialize_with = "vilago_core::json::null_is_absent")]
    pub(crate) sort: String,
    /// Setup's independent picture choice (#2219). Older cards send only filters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pictures_from: Option<String>,
}

impl Prefs {
    /// The prefs in an `agentconfig.prefs` update, or `None` when any value
    /// is not one the card sends. A maker is the part of a model id before
    /// its `/`: 1 to 64 letters, digits and `.-_~`, at most 64 of them.
    fn from_update(p: &serde_json::Value) -> Option<Prefs> {
        let makers: Vec<String> = p["makers"]
            .as_array()?
            .iter()
            .map(|m| m.as_str().map(str::to_string))
            .collect::<Option<_>>()?;
        let a_maker = |m: &String| {
            (1..=64).contains(&m.len())
                && m.chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-_~".contains(c))
        };
        if makers.len() > 64 || !makers.iter().all(a_maker) {
            return None;
        }
        let generations = u8::try_from(p["generations"].as_u64()?)
            .ok()
            .filter(|g| *g <= 3)?;
        let sort = p["sort"].as_str()?;
        if !matches!(sort, "new" | "cheap" | "context" | "fast") {
            return None;
        }
        Some(Prefs {
            makers,
            generations,
            agent_ready: p["agent_ready"].as_bool()?,
            newest_per_line: p["newest_per_line"].as_bool()?,
            sort: sort.to_string(),
            pictures_from: None,
        })
    }
}

/// The most colours one person keeps (#636).
const MOST_COLOURS: usize = 64;

/// **Keep the colour a person picked for a model**, from an
/// `agentconfig.color` update (#636): `color` as `#rrggbb`, or `null` for
/// grey, which removes the entry. A model id is checked as a setting's is.
/// A model with a tier colour keeps it: the update is ignored, and said. At
/// most [`MOST_COLOURS`] models per person.
fn keep_colour(
    home: &Path,
    human: &vilago_core::HumanId,
    p: &serde_json::Value,
) -> std::result::Result<(), String> {
    let (model, color) = check_colour(home, human, p)?;
    write_colour(home, human, &model, color)
}

/// **A colour a card sent, checked and not yet kept** (#846, j3 on #861): its
/// model is one word and has no tier colour, the colour is `#rrggbb` or null,
/// and a new model's colour stays inside the person's `MOST_COLOURS`. Split
/// from the write so the icon page's Save checks it with everything else
/// before writing anything. The write checks the cap again, under the lock.
fn check_colour(
    home: &Path,
    human: &vilago_core::HumanId,
    p: &serde_json::Value,
) -> std::result::Result<(String, Option<crate::badge::Rgb>), String> {
    let model = p["model"]
        .as_str()
        .filter(|m| a_word(m, 200))
        .ok_or("the model is not one")?;
    if crate::badge::tier_of(model).is_some() {
        return Err(format!("{model} has a tier colour, which is fixed"));
    }
    let color = match &p["color"] {
        serde_json::Value::Null => None,
        serde_json::Value::String(c) => {
            Some(crate::badge::Rgb::parse(c).ok_or("the colour is not #rrggbb")?)
        }
        _ => return Err("the colour is not #rrggbb".to_string()),
    };
    let model = model.to_ascii_lowercase();
    if color.is_some() {
        let all = crate::badge::colours(home).load();
        if all
            .get(&human.0)
            .is_some_and(|m| !m.contains_key(&model) && m.len() >= MOST_COLOURS)
        {
            return Err(format!("{} already has {MOST_COLOURS} colours", human.0));
        }
    }
    Ok((model, color))
}

/// Keep a colour [`check_colour`] passed.
fn write_colour(
    home: &Path,
    human: &vilago_core::HumanId,
    model: &str,
    color: Option<crate::badge::Rgb>,
) -> std::result::Result<(), String> {
    let model = model.to_string();
    crate::badge::colours(home)
        .update(|all| {
            let mine = all.entry(human.0.clone()).or_default();
            match color {
                None => {
                    mine.remove(&model);
                    Ok(())
                }
                Some(_) if !mine.contains_key(&model) && mine.len() >= MOST_COLOURS => {
                    Err(format!("{} already has {MOST_COLOURS} colours", human.0))
                }
                Some(c) => {
                    mine.insert(model, c.hex());
                    Ok(())
                }
            }
        })
        .map_err(|e| format!("{e:#}"))?
}

/// Each person's [`Prefs`], by their id.
fn prefs_store(home: &Path) -> vilago_core::json::Store<std::collections::BTreeMap<String, Prefs>> {
    vilago_core::json::Store::new(home.join("agentconfig-prefs.json"))
}

/// The saved preference can outlive a key. The caller checks availability.
pub(crate) fn picture_preference(home: &Path, human: &vilago_core::HumanId) -> Option<String> {
    prefs_store(home).load().remove(&human.0)?.pictures_from
}

/// **The card's facts** (`agentconfig.facts`): `human`'s agents as they are
/// now, and the providers `human` may use (`Choices::for_person`). An agent
/// whose provider cannot be resolved is left out, and said on stderr: the
/// card cannot offer a change from a setting nothing can read.
pub(crate) fn facts_for(
    home: &Path,
    cfg: &config::Config,
    st: &State,
    human: &vilago_core::HumanId,
    start: Option<&vilago_core::AgentId>,
) -> Result<serde_json::Value> {
    let choices = crate::providers::Choices::for_person(home, cfg, human)?;
    let colors = crate::badge::colours(home)
        .load()
        .remove(&human.0)
        .unwrap_or_default();
    let standing = vilago_core::workasks::Standing::open(home).of(human);
    let agents: Vec<serde_json::Value> = st
        .registry
        .instances_of(human)
        .into_iter()
        .filter_map(|inst| {
            let key = inst.key();
            let s = match setting_of(home, cfg, st, &key) {
                Ok(s) => s,
                // **No AI yet is not worth a line** (#2123): every facts
                // build would say it, until the person adds one.
                Err(e) if e.is::<crate::providers::NothingToRunOn>() => return None,
                Err(e) => {
                    eprintln!("vilago: {key} is left off its Agent Config card: {e:#}");
                    return None;
                }
            };
            Some(serde_json::json!({
                "agent": inst.agent.0,
                // An envoy (#971 PR 3a). Not `kind`, which names a message.
                "envoy": st.registry.is_envoy(&key),
                "name": st.registry.shown(&inst.agent),
                "provider": s.provider,
                "model": s.model,
                "effort": s.effort,
                "pinned": cfg.pinned(&key),
                "badge": icon_json(&crate::badge::icon_facts(home, cfg, st, &key)),
                "soul": soul_summary(home, &key),
                "job": job_summary(home, &key),
                "standing": standing_json(st, &standing, &inst.agent),
                // **Paused, or being removed** (#2214), and how many
                // messages wait for it while it is.
                "paused": crate::paused::is_paused_in(home, &st.registry, &key),
                "removing": crate::paused::is_being_removed(home, &key),
                "waiting": crate::paused::waiting_for(home, inst.account),
            }))
        })
        .collect();
    // **Whether each was last accepted** (#819): `true`, `false`, or `null`
    // for nothing known. Nothing time-stamped goes in, so the facts change --
    // and every live card is posted again -- only when this does.
    let health = crate::health::Health::load(home);
    // **Whether each is held, and what a person must fix** (#957 PR 2):
    // `held` while a limit lasts, `refused` for credits or a model until a
    // turn is answered. A hold's `until` is a time, but it changes only when
    // a hold starts or ends, so the card is posted again twice a hold.
    let holds = crate::holds::Refusals::load(home);
    let now = vilago_core::now();
    let providers: Vec<serde_json::Value> = choices
        .each()
        .map(|(name, origin, c)| {
            serde_json::json!({
                "name": name,
                "kind": kind_of(&c.provider),
                // **The founder's, in another person's list** (#996), is
                // neither theirs nor the install's: it is the founder's
                // subscription, which `owner` names.
                "whose": match origin {
                    crate::providers::Origin::Install => "install",
                    crate::providers::Origin::Founder => "founder",
                    _ => "yours",
                },
                "owner": match (origin, &c.paid_by) {
                    (crate::providers::Origin::Founder, Some(p)) => {
                        serde_json::json!(crate::reviews::owner_of(&st.registry, p))
                    }
                    _ => serde_json::Value::Null,
                },
                "model": c.provider.model_name(),
                "works": health.works(crate::health::Whose::of(c.paid_by.as_ref()), name),
                "held": holds.hold(crate::health::Whose::of(c.paid_by.as_ref()), name, now).map(|h| serde_json::json!({
                    "why": h.why, "until": h.until, "service": h.service,
                })),
                "refused": holds.refused(crate::health::Whose::of(c.paid_by.as_ref()), name).map(|f| serde_json::json!({
                    "why": f.why, "model": f.model, "service": f.service,
                })),
            })
        })
        .collect();
    // Keep the saved key out of model filters. Only the effective choice
    // goes to Setup, and only when the person can switch (#2219).
    let mut prefs = prefs_store(home).load().remove(&human.0);
    let preferred = prefs.as_mut().and_then(|p| p.pictures_from.take());
    let pictures_from = crate::providers::picture_choice(home, human, preferred.as_deref());
    Ok(serde_json::json!({
        "v": 1, "kind": "agentconfig.facts", "live": true,
        "start": start.map(|a| a.0.clone()),
        "agents": agents, "providers": providers,
        // **Where the New agent flow starts** (#996): what a new agent with no
        // provider named would run on (`provision::default_for`).
        "default_provider": crate::provision::default_for(&choices, st, human).map(|a| a.provider),
        // **The keys Setup's key rows add, that the person saved** (#2250).
        "keys": saved_keys(home, human, &health)?,
        "connections": connections_of(home, human),
        // **Ponto's catalog** (step 5), for Setup's Connect a service, and
        // whether the way out runs, without which no connection works (j9's
        // answer to Q2): a proxy asked for that failed to start is off too.
        "ponto_catalog": crate::ponto_setup::catalog_facts(home, human),
        // **The local servers Setup lists** (Ponto step 10c4).
        "ponto_local_catalog": crate::ponto_setup::local_catalog_facts(home, human),
        // **The connections for everyone on the vilago** (#1830), as this
        // person's Setup shows them, beside their own.
        "ponto_shared": crate::ponto_setup::shared_facts(home, human),
        // **What the operator stopped sharing** (#1830), said once.
        "ponto_shared_ended": crate::ponto_shared::ended_for(home, human, vilago_core::now()),
        // **The drafts its agents made** (Ponto step 6b), for "Drafted for you".
        "ponto_drafts": crate::ponto_setup::draft_facts(home, human),
        // **Setup's jobs of working out a connection** (#1808), newest first.
        "ponto_connecting": crate::ponto_connect::facts(home, human),
        // **Setup's Browse & search** (#1829): its categories, in order, and
        // whether its web search can run here -- there's a search
        // connection for everyone on this vilago.
        "ponto_categories": crate::ponto_setup::category_facts(),
        "ponto_web_search": crate::ponto_connect::search_connection(home).is_some(),
        "ponto_on": crate::proxy::is_running(home),
        // **The Pebble ring's Setup row** (#1023): never its token.
        "pebble": crate::pebble::setup::facts(home, &st.registry, human),
        // A picture choice alone leaves the card's model defaults in place.
        "prefs": prefs.filter(|p| !p.sort.is_empty()),
        "pictures_from": pictures_from,
        "colors": colors,
        // Every slot the harness would refuse to anyone (#846); the card
        // greys these but the agent's own.
        "taken": crate::badge::taken_slots(home, &st.registry),
    }))
}

/// **The person's own keys that Setup's key rows add** (#2250): one entry
/// per card kind they have saved, in `PROVIDER_KINDS`' order, as `{kind,
/// name, added_at, works}`. Setup's front page reads this, not a flow's
/// handoff history, which a card renewed or replaced since has none of.
/// OpenAI's is here and in no other fact: it runs no agent, so it is never
/// one of `providers` (#416, #2219). `works` is the provider-health entry's
/// (#819), and `false` for a key whose file is gone, which nothing can use.
/// Never a key or any part of one; a removed one isn't listed.
fn saved_keys(
    home: &Path,
    human: &vilago_core::HumanId,
    health: &crate::health::Health,
) -> Result<Vec<serde_json::Value>> {
    let store = crate::providers::ChatProviders::open(home);
    let (theirs, linked) = (store.of(human)?, store.linked_of(human)?);
    Ok(vilago_core::keycards::PROVIDER_KINDS
        .iter()
        .filter_map(|k| {
            let name = k.name_for(human);
            let added = theirs.get(&name)?;
            let kept = added.keyless
                || home
                    .join(crate::providers::key_file(human, &name))
                    .is_file();
            let works = if kept {
                health.works(crate::health::Whose::Person(human), &name)
            } else {
                Some(false)
            };
            let mut row = serde_json::json!({
                "kind": k.kind,
                "name": name,
                "added_at": linked.get(&name),
                "works": works,
            });
            if k.answers_calls {
                use vilago_core::calls::CallBackend;
                match added.call_backend() {
                    Ok(CallBackend::OpenaiLive) => row["calls"] = "live".into(),
                    Ok(CallBackend::OpenaiRealtime) => row["calls"] = "voice".into(),
                    Err(_) => row["works"] = false.into(),
                }
            }
            Some(row)
        })
        .collect())
}

/// **The person's own accounts connected in Setup** (#892, #984, #985,
/// #1017): every linked Google account by its address, then every iCloud
/// account by its address, then every Bluesky account by its handle and
/// whether its app password reaches their DMs -- each with its `id`, which
/// Disconnect and choosing main send back, and whether it is `main`. A mail
/// account's `main` is the one main across Gmail and iCloud; Bluesky's is its
/// own. Within a kind, its own main first, then as they were linked. Then
/// every website login (#1110 2c), which has no main.
pub(crate) fn connections_of(home: &Path, human: &vilago_core::HumanId) -> Vec<serde_json::Value> {
    use crate::connections::{linked, mail_main, Service};
    let main = mail_main(home, human);
    let is_main = |l: &crate::connections::Linked| {
        main.as_ref()
            .is_some_and(|m| m.service == l.service && m.id == l.id)
    };
    let mut out: Vec<serde_json::Value> = [Service::Google, Service::Icloud]
        .into_iter()
        .flat_map(|s| linked(home, human, s))
        .map(|l| {
            serde_json::json!({"kind": l.service.kind(), "account": l.shown, "id": l.id,
                "main": is_main(&l)})
        })
        .collect();
    out.extend(
        linked(home, human, Service::Bluesky)
            .into_iter()
            .filter_map(|l| {
                crate::connections::bluesky_account(&l).map(|a| {
                    serde_json::json!({"kind": "bluesky", "account": format!("@{}", a.handle),
                "id": l.id, "main": l.main, "dms": a.dms})
                })
            }),
    );
    // **Website logins** (#1110 2c): each by its site, with its account and
    // address, its last outcome and why, whether it is held till Setup fixes
    // it and whether for its password, when it was added, and its last use.
    // Never a password or a cookie.
    // And who found its last failure (#1239's review), and no code's hold
    // left from before agent-driven logins: a login held for a code then
    // holds nothing now, so it reads as not used yet.
    out.extend(crate::sites::list(home, human).into_iter().map(|l| {
        let s = crate::sites::state(home, human, &l.id);
        let used = crate::sites::last_use(home, human, &l.id)
            .map(|u| serde_json::json!({"at": u.at, "agent": u.agent}));
        let state = if s.state == "needs-code" {
            "not-yet"
        } else {
            s.state.as_str()
        };
        let found = crate::sites::failed_by(home, human, &l.id).map(|(agent, _)| agent);
        serde_json::json!({"kind": "site", "id": l.id, "account": l.account,
            "site": vilago_browser::cookies::host_of(&l.url), "url": l.url,
            "state": state, "why": s.why, "at": s.at, "held": s.held,
            "refused": crate::sites::password_refused(&s), "found_by": found,
            "added": crate::sites::linked_at(home, human, &l.id), "used": used})
    }));
    // **Ponto's connections** (step 5): each with its rule, its hosts and
    // what agents see. Never its key.
    out.extend(crate::ponto_setup::facts(home, human));
    // **And the person's SSH connections** (step 17a): each with its
    // servers, pins and the line for `authorized_keys`. Never its key.
    out.extend(crate::ssh_setup::facts(home, human));
    out
}

/// **The facts a seat card is posted** (#802): [`facts_for`] the seat's
/// person, always live, with `seat`, the agent whose one-to-one it is, and
/// `person`, that person's name, which the agent page shows as "Yuki's agent".
///
/// **And `jobs`**, the person's own scheduled jobs (#965), read on `ctx`, the
/// seat's account, for the names of the groups they run in: every path that
/// posts these facts builds them the same way, so a post differs from the last
/// only when something changed.
///
/// **And `village` and `operator`** (#966): who is in the village, and
/// whether this person, the founder, may invite someone.
pub(crate) async fn seat_facts(
    home: &Path,
    cfg: &config::Config,
    st: &State,
    seat: &InstanceKey,
    ctx: &Context,
) -> Result<serde_json::Value> {
    // **Names as the seat agent's own Delta Chat has them** (#983): the
    // People list, the card's person and whom each agent works for.
    let st = &State {
        registry: crate::names::named_on(ctx, &st.registry).await,
        ..st.clone()
    };
    let mut f = facts_for(home, cfg, st, &seat.human, None)?;
    f["seat"] = serde_json::json!(seat.agent.0);
    // **The tools here** (#1152), for Setup's read-only Tools section.
    f["tools"] = crate::tools_facts::facts(home).await;
    f["jobs"] =
        serde_json::json!(crate::jobs::jobs_facts(home, ctx, st, seat, vilago_core::now()).await);
    // **Their watches** (#1987, step 6): on a seat card only, never a group's.
    // What a person set, not what each batch changes.
    f["watching"] = serde_json::json!(crate::watching::facts(home, st, seat, vilago_core::now()));
    // **Who is here, and whether this person may invite** (#966).
    f["village"] = serde_json::json!(crate::village::village_facts(st, &seat.human));
    f["operator"] = serde_json::json!(st.registry.is_operator(&seat.human));
    // **Visitors, and for the founder who is unidentified** (#971 §2.3,
    // §2.6; PR 2b).
    f["visitors"] = serde_json::json!(crate::visiting::visitors_facts(st, home, &seat.human));
    if st.registry.is_operator(&seat.human) {
        f["unidentified"] = serde_json::json!(crate::visiting::unidentified_facts(home));
    }
    // **Their signing key** (#2074; #2112 PR B): each person's own, on their
    // own seat cards, only its public half; the service list's part on the
    // operator's alone.
    f["signing"] = crate::signing::facts(home, st, &seat.human);
    f["person"] = serde_json::json!(st
        .registry
        .humans
        .iter()
        .find(|h| h.id == seat.human)
        .map(|h| h.display.clone())
        .unwrap_or_else(|| seat.human.0.clone()));
    Ok(f)
}

/// **An agent's Job as it is stored** (#802): the definition's `role`, its
/// title, and `persona`, its details. `None` when the definition will not
/// load, which is said on stderr: a Job read from a file that does not parse
/// would be shown as empty and saved over it.
fn job_of(home: &Path, key: &InstanceKey) -> Option<(Option<String>, Option<String>)> {
    match vilago_core::Definition::load(&instance_dir(home, key)) {
        Ok(d) => Some((d.role, d.persona)),
        Err(e) => {
            eprintln!("vilago: {key}'s Job is shown as unreadable: {e:#}");
            None
        }
    }
}

/// **The sha of a Job as stored**: sha256 of the role, a `\n`, then the
/// persona, each as written in the file, or `None` when neither is written.
/// What a save's `was` is compared with.
pub(crate) fn job_sha(role: Option<&str>, persona: Option<&str>) -> Option<String> {
    use sha2::Digest as _;
    if role.is_none() && persona.is_none() {
        return None;
    }
    let mut h = sha2::Sha256::new();
    h.update(role.unwrap_or("").as_bytes());
    h.update(b"\n");
    h.update(persona.unwrap_or("").as_bytes());
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// **An agent's Job, as the facts carry it** (#802): its title, trimmed, or
/// `null`, and the sha of what is stored. Never the details, which can run to
/// thousands of characters and go only to a card that asks
/// (`agentconfig.job`), for the soul's reason.
fn job_summary(home: &Path, key: &InstanceKey) -> serde_json::Value {
    let Some((role, persona)) = job_of(home, key) else {
        return serde_json::json!({"title": null, "sha": null, "unreadable": true});
    };
    let title = role
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    serde_json::json!({
        "title": title,
        "sha": job_sha(role.as_deref(), persona.as_deref()),
    })
}

/// **An agent's Job, whole** (`agentconfig.job`, #802): the title and the
/// details as stored, `""` for one not written, and the sha.
fn job_json(home: &Path, key: &InstanceKey) -> serde_json::Value {
    let (role, persona) = job_of(home, key).unwrap_or_default();
    serde_json::json!({
        "v": 1, "kind": "agentconfig.job", "agent": key.agent.0,
        "title": role.as_deref().unwrap_or(""),
        "details": persona.as_deref().unwrap_or(""),
        "sha": job_sha(role.as_deref(), persona.as_deref()),
    })
}

/// **What a Job save came to** (`agentconfig.job_saved`, #802): the sha
/// after it, or why it was not made.
fn job_saved_json(
    home: &Path,
    key: &InstanceKey,
    outcome: std::result::Result<(), &str>,
) -> serde_json::Value {
    match outcome {
        Ok(()) => {
            let (role, persona) = job_of(home, key).unwrap_or_default();
            serde_json::json!({
                "v": 1, "kind": "agentconfig.job_saved", "agent": key.agent.0, "ok": true,
                "sha": job_sha(role.as_deref(), persona.as_deref()),
            })
        }
        Err(reason) => serde_json::json!({
            "v": 1, "kind": "agentconfig.job_saved", "agent": key.agent.0, "ok": false,
            "reason": reason,
        }),
    }
}

/// **Tell the card that is `msg` what a Job save came to**: `job_saved`, and
/// after a refusal the Job as it is, since the card's copy is not.
async fn tell_the_job(
    home: &Path,
    ctx: &Context,
    msg: MsgId,
    key: &InstanceKey,
    outcome: std::result::Result<(), &str>,
) -> Result<()> {
    post(home, ctx, msg, job_saved_json(home, key, outcome), None).await?;
    if outcome.is_err() {
        post(home, ctx, msg, job_json(home, key), None).await?;
    }
    Ok(())
}

/// **Whose requests reach `agent` without asking its person** (#689, shown
/// on its page since #802): `[{forWhom, name}]`, from `of`, which is that
/// person's standing yeses.
fn standing_json(
    st: &State,
    of: &[(vilago_core::HumanId, vilago_core::AgentId)],
    agent: &vilago_core::AgentId,
) -> serde_json::Value {
    of.iter()
        .filter(|(_, a)| a == agent)
        .map(|(whom, _)| {
            let name = st
                .registry
                .humans
                .iter()
                .find(|h| h.id == *whom)
                .map(|h| h.display.clone())
                .unwrap_or_else(|| whom.0.clone());
            serde_json::json!({"forWhom": whom.0, "name": name})
        })
        .collect()
}

/// **An agent's icon colour, as the card shows it** (#636): the disc's solid
/// and where it came from -- the model's tier, the person's pick for the
/// model, or grey. The same rule the avatar is drawn by, `badge::colour_for`.
///
/// **The whole icon since #846**: the partner colour, the pattern `wanted`
/// would draw now, the ring's effort, and the picture's sha when one is on --
/// or `picture_kept`, one kept for a switch back -- so the Tasks app draws
/// what the avatar is.
fn icon_json(i: &crate::badge::IconFacts) -> serde_json::Value {
    let from = match i.source {
        crate::badge::Source::Tier => "tier",
        crate::badge::Source::Chosen => "chosen",
        crate::badge::Source::Default => "default",
    };
    serde_json::json!({
        "solid": i.pair.solid.hex(), "partner": i.pair.partner.hex(), "from": from,
        "pattern": {"family": i.pattern.family, "count": i.pattern.count},
        "effort": i.effort, "picture": i.picture, "picture_kept": i.picture_kept,
    })
}

/// **An agent's soul, as the facts carry it** (#662): which state it is in
/// and the file's sha. Never the text, which goes only to a card that lacks it
/// (`agentconfig.soul`): the facts are posted again on every tick they
/// differ, and dc-core keeps every update in the chat for good.
fn soul_summary(home: &Path, key: &InstanceKey) -> serde_json::Value {
    let s = crate::souls::soul_of(home, key);
    if let vilago_core::soul::Soul::Unreadable(why) = &s {
        eprintln!("vilago: {key}'s soul is shown on its card as unreadable: {why}");
    }
    serde_json::json!({
        "from": crate::souls::from_of(&s),
        "sha": crate::souls::sha_of(home, key),
    })
}

/// **An agent's soul, whole** (`agentconfig.soul`, #662): the text it gets,
/// `""` for none, with its state and the file's sha.
fn soul_json(home: &Path, key: &InstanceKey) -> serde_json::Value {
    let s = crate::souls::soul_of(home, key);
    serde_json::json!({
        "v": 1, "kind": "agentconfig.soul", "agent": key.agent.0,
        "text": crate::souls::text_of(&s),
        "from": crate::souls::from_of(&s),
        "sha": crate::souls::sha_of(home, key),
    })
}

/// **What a save came to** (`agentconfig.soul_saved`, #662): the file's sha
/// after it, or why it was not made.
fn soul_saved_json(
    home: &Path,
    key: &InstanceKey,
    outcome: std::result::Result<(), &str>,
) -> serde_json::Value {
    match outcome {
        Ok(()) => serde_json::json!({
            "v": 1, "kind": "agentconfig.soul_saved", "agent": key.agent.0, "ok": true,
            "sha": crate::souls::sha_of(home, key),
        }),
        Err(reason) => serde_json::json!({
            "v": 1, "kind": "agentconfig.soul_saved", "agent": key.agent.0, "ok": false,
            "reason": reason,
        }),
    }
}

/// **Tell the card that is `msg` what a save came to**: `soul_saved`, and
/// after a refusal the soul as it is, since the card's copy is not.
async fn tell_the_soul(
    home: &Path,
    ctx: &Context,
    msg: MsgId,
    key: &InstanceKey,
    outcome: std::result::Result<(), &str>,
) -> Result<()> {
    post(home, ctx, msg, soul_saved_json(home, key, outcome), None).await?;
    if outcome.is_err() {
        post(home, ctx, msg, soul_json(home, key), None).await?;
    }
    Ok(())
}

/// The answer to `agentconfig.ask_models`.
fn models_json(provider: &str, offered: Result<crate::catalogues::Offered>) -> serde_json::Value {
    match offered {
        Ok(o) => serde_json::json!({
            "v": 1, "kind": "agentconfig.models", "provider": provider,
            "fetched_at": o.fetched_at,
            "models": o.models.iter().map(offer_json).collect::<Vec<_>>(),
            "error": o.error, "speeds": o.speeds,
        }),
        Err(e) => serde_json::json!({
            "v": 1, "kind": "agentconfig.models", "provider": provider,
            "fetched_at": null, "models": [], "error": format!("{e:#}"), "speeds": false,
        }),
    }
}

/// The answer to `agentconfig.ask_speeds` (#632): each model asked about,
/// with `{tps, ttft_ms}` or `null` when OpenRouter reported no speed.
fn speeds_json(
    provider: &str,
    got: Result<std::collections::BTreeMap<String, Option<crate::speeds::Speed>>>,
) -> serde_json::Value {
    // **Whole numbers only** (#1663): `tps` and `ttft_ms` are `f64`, and a
    // fraction in the payload has no canonical form, so the update went out
    // unsigned and the card dropped it. The page rounds both where it shows
    // them, so nothing visible changes.
    let whole = |by: std::collections::BTreeMap<String, Option<crate::speeds::Speed>>| {
        let mut out = std::collections::BTreeMap::new();
        for (id, speed) in by {
            out.insert(
                id,
                speed.map(|s| {
                    let mut v = serde_json::json!({ "tps": s.tps.round() as i64 });
                    if let Some(first) = s.ttft_ms {
                        v["ttft_ms"] = serde_json::json!(first.round() as i64);
                    }
                    v
                }),
            );
        }
        out
    };
    match got {
        Ok(by) => serde_json::json!({
            "v": 1, "kind": "agentconfig.speeds", "provider": provider,
            "speeds": whole(by), "error": null,
        }),
        Err(e) => serde_json::json!({
            "v": 1, "kind": "agentconfig.speeds", "provider": provider, "speeds": {},
            "error": format!("{e:#}"),
        }),
    }
}

/// **One model, as the card reads it** (#625, #1663): the facts the provider
/// or models.dev gave, the effort levels, and the colour a Claude or OpenAI
/// model is drawn in.
///
/// **Prices go as whole micro-dollars**, not dollars: `efforts::Price` is
/// `f64`, and a fraction has no canonical form the card can write back alike
/// (#1065), so a payload carrying one went out **unsigned** and the card
/// dropped it -- the model list and the speeds both, MEASURED on base
/// 2026-11-16. `$1.50` per million is `1500000` here, and the page divides.
/// Every price under $9 billion per million tokens stays an exact integer.
fn offer_json(m: &crate::catalogues::Offer) -> serde_json::Value {
    let mut v = serde_json::to_value(&m.model).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(price) = m.model.price {
        v["price"] = serde_json::json!({
            "input": micro_dollars(price.input),
            "output": micro_dollars(price.output),
        });
    }
    v["name"] = serde_json::json!(m.model.name);
    v["efforts"] = serde_json::json!(m.efforts);
    if m.measured {
        v["measured"] = serde_json::json!(true);
    }
    // A Claude or OpenAI model's fixed colour (#636): the card says it and
    // offers no Colour screen for it.
    if let Some(pair) = crate::badge::tier_of(&m.model.id) {
        v["tier"] = serde_json::json!(pair.solid.hex());
    }
    v
}

/// **Dollars per million tokens as whole micro-dollars** (#1663): `$1.50` is
/// `1500000`. Rounded, and never negative: a provider's negative price is
/// nonsense, and the card's canonical form has no sign to give it.
fn micro_dollars(dollars: f64) -> u64 {
    if !dollars.is_finite() || dollars <= 0.0 {
        return 0;
    }
    (dollars * 1_000_000.0).round() as u64
}

fn result_json(agent: &str, outcome: std::result::Result<&Setting, &str>) -> serde_json::Value {
    match outcome {
        Ok(s) => serde_json::json!({
            "v": 1, "kind": "agentconfig.result", "agent": agent, "ok": true,
            "now": {"provider": s.provider, "model": s.model, "effort": s.effort},
        }),
        Err(reason) => serde_json::json!({
            "v": 1, "kind": "agentconfig.result", "agent": agent, "ok": false, "reason": reason,
        }),
    }
}

/// Post `payload` into the card that is `msg`, with `info` and an `href` when
/// a tappable line is wanted in the chat. Through [`crate::cards::post`],
/// which only this and the other cards' own `post` call (#681).
async fn post(
    home: &Path,
    ctx: &Context,
    msg: MsgId,
    payload: serde_json::Value,
    info: Option<&str>,
) -> Result<()> {
    let line = info.map(|info| crate::cards::Line {
        info,
        href: "index.html",
    });
    crate::cards::post(home, ctx, msg, payload, line).await
}

/// Last signed Agent Config view for this copy, kept by [`crate::cards`].
pub(crate) fn facts_path(home: &Path, account: u32, msg: u32) -> PathBuf {
    home.join(format!("agentcard-facts-{account}-{msg}"))
}

/// The facts as compared: `start` only matters the first time a card opens,
/// so facts that differ only in it are the same facts.
///
/// **Nor does the free disk space** (#1278's `tools.free`; the gate,
/// 2026-10-27): it moves with every file written, and a tick that saw it
/// cross a tenth of a GiB posted every seat card its facts again, as #681
/// stopped for facts that hadn't changed. It goes, as it is then, with the
/// facts posted for anything else.
pub(crate) fn compared(facts: &serde_json::Value) -> String {
    let mut f = facts.clone();
    f["start"] = serde_json::Value::Null;
    if let Some(t) = f.get_mut("tools").and_then(|t| t.as_object_mut()) {
        t.remove("free");
    }
    f.to_string()
}

/// **Offer `facts` to a card.**
///
/// **`at_once` for an answer to the card's own ask or tap** (#2221 part F2's
/// review, MUST 1): the person is looking at the card for it. The tick's
/// refresh waits its minute ([`crate::cards::post`]).
async fn post_facts(
    home: &Path,
    ctx: &Context,
    msg: u32,
    facts: serde_json::Value,
    at_once: bool,
) -> Result<()> {
    if at_once {
        crate::cards::post_now(home, ctx, MsgId::new(msg), facts, None).await?;
    } else {
        post(home, ctx, MsgId::new(msg), facts, None).await?;
    }
    Ok(())
}

/// **Answer every request for the card** (#803): with the line that opens
/// the agent's page in the Tasks app, in the one-to-one the request came
/// from. The request is recorded as `refused` -- the store's line for "no
/// card was sent, and why" -- with the why saying the line answered it, so
/// it is not tried again. A line that could not be posted is said in the
/// chat, as a refused card was.
pub(crate) async fn send_agent_cards(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let store = AgentCards::open(home)?;
    for r in store.unsent()? {
        // Claimed before the line is posted (#878), as the outbox does.
        if !store.claim(r.seq)? {
            continue;
        }
        let key = InstanceKey {
            human: r.human.clone(),
            agent: r.asked_by.clone(),
        };
        let agent = r.start.clone().unwrap_or_else(|| r.asked_by.clone());
        match open_page(Here::new(home, accounts, st), &key, &agent).await {
            Ok(()) => {
                store.refused(
                    r.seq,
                    &format!(
                        "answered with a line opening {}'s page in the Vilago app (#803)",
                        agent.0
                    ),
                )?;
                println!(
                    "vilago: {}'s request for agent config opened {}'s page in the Tasks app",
                    r.human.0, agent.0
                );
            }
            Err(e) => {
                let why = format!("{e:#}");
                eprintln!(
                    "vilago: could not open the Tasks app for {}: {why}",
                    r.human.0
                );
                store.refused(r.seq, &why)?;
                crate::cards::say_refused(
                    accounts,
                    st,
                    &key,
                    &r.conv,
                    format!("I could not open the Vilago app: {why}"),
                )
                .await;
            }
        }
    }
    Ok(())
}

/// **Keep every live card's facts current**: each person's live card is
/// posted fresh facts when they differ from the facts last posted to it. On
/// the housekeeping tick, after `apply_pending_edits`, so it follows every
/// change the harness makes -- from the card, from `edit_agent`, a rename --
/// and within a tick a change made outside it, such as a hand edit.
pub(crate) async fn refresh_agent_cards(at: Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let seats = seat_cards(home, st);
    if seats.is_empty() {
        return Ok(());
    }
    let cfg = crate::providers::load_config(home)?;
    // **Every seat card too** (#802): the Tasks app's Agents tab reads the
    // same facts, with its seat. One card's facts that cannot be built are
    // said, and the others are still posted.
    for (account, msg, seat) in seats {
        let Some(ctx) = accounts.get(&account) else {
            continue;
        };
        let facts = match seat_facts(home, &cfg, st, &seat, ctx).await {
            Ok(f) => f,
            Err(e) => {
                eprintln!("vilago: {seat}'s card was not given its agents' facts: {e:#}");
                continue;
            }
        };
        if let Err(e) = post_facts(home, ctx, msg, facts, false).await {
            eprintln!("vilago: {seat}'s card was not given its agents' facts: {e:#}");
        }
    }
    Ok(())
}

/// **This module's state, the install's** (#1668, step 3 of #1661).
#[derive(Default)]
struct AgentCardState {
    /// [`person_locks`].
    person_locks: vilago_core::held::KeyedLocks<String>,
    /// [`panics_in`].
    #[cfg(test)]
    panics_in: std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>>,
}

/// `home`'s [`AgentCardState`].
fn state(home: &Path) -> &'static AgentCardState {
    vilago_core::install::Install::of(home).get::<AgentCardState>()
}

/// **One person's card updates, one at a time**: two applies from two
/// devices, answered at once, would both be checked against the setting
/// before either was recorded. Keyed by the home as well as the person, since
/// the tests run many installs in one process.
fn person_locks(home: &Path) -> &'static vilago_core::held::KeyedLocks<String> {
    &state(home).person_locks
}

/// The homes whose card handling a test makes panic.
#[cfg(test)]
fn panics_in(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>> {
    &state(home).panics_in
}

#[cfg(test)]
fn panic_if_a_test_asked(home: &Path) {
    if panics_in(home).lock().unwrap().contains(home) {
        panic!("a test asked for this card's handling to panic");
    }
}

/// **Answer `items`, the `agentconfig.*` updates read from one card**: the
/// Tasks app's on a seat card (#802), whose `seat` names the agent whose
/// one-to-one it is. The facts it is posted name its seat. `theirs` is
/// whether the card is still in its person's one-to-one: an update from
/// anywhere else is logged and not answered. Called with the person's lock held. A panic while
/// answering one update still answers the card, in that update's shape.
pub(crate) async fn answer(
    at: Here<'_>,
    ctx: &Context,
    card: &Card,
    seat: &InstanceKey,
    theirs: bool,
    items: &[serde_json::Value],
) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    use futures::FutureExt as _;
    let msg = MsgId::new(card.msg);
    for it in items {
        let p = &it["payload"];
        if p["v"] != 1 {
            continue;
        }
        let kind = p["kind"].as_str().unwrap_or("");
        if !vilago_board::kinds::takes(vilago_board::kinds::Handler::AgentPages, p) {
            continue;
        }
        if !theirs {
            eprintln!(
                "vilago: {}'s Agent Config card sent {kind}, and is not in their one-to-one: \
                 not answered",
                card.human.0
            );
            continue;
        }
        // **A card whose first facts never reached it asks** (see the card's
        // listener).
        if kind == "agentconfig.ask_facts" {
            if let Err(e) = answer_facts(home, ctx, st, card, seat).await {
                eprintln!(
                    "vilago: {}'s Agent Config card: {kind} failed: {e:#}",
                    card.human.0
                );
            }
            continue;
        }
        // **Kept, not answered** (#636): the avatar follows on the next
        // housekeeping tick, which draws every agent from what is stored.
        if kind == "agentconfig.color" {
            if let Err(why) = keep_colour(home, &card.human, p) {
                eprintln!("vilago: {}'s icon colour was not kept: {why}", card.human.0);
            }
            continue;
        }
        // **Nothing to keep** (#2037): the soul switch came out, there is no
        // question for it to cover. An older card that still sends it is not
        // answered.
        if kind == "agentconfig.soul_auto" {
            continue;
        }
        // A picture choice (#2219) belongs to this seat's person. Recheck
        // both keys in case the card is stale, then confirm with fresh facts.
        if kind == "agentconfig.prefs" && p.get("pictures_from").is_some() {
            let offered = |from: &&str| {
                crate::providers::picture_choice(home, &card.human, Some(from)) == Some(*from)
            };
            if let Some(from) = p["pictures_from"].as_str().filter(offered) {
                if let Err(e) = prefs_store(home).update(|all| {
                    all.entry(card.human.0.clone()).or_default().pictures_from =
                        Some(from.to_owned());
                }) {
                    eprintln!(
                        "vilago: could not keep {}'s picture choice: {e:#}",
                        card.human.0
                    );
                }
            }
            if let Err(e) = answer_facts(home, ctx, st, card, seat).await {
                eprintln!(
                    "vilago: could not confirm {}'s picture choice: {e:#}",
                    card.human.0
                );
            }
            continue;
        }
        // **Kept, not answered** (#625): the card already shows what it sent,
        // and the next facts carry it to a new card.
        if kind == "agentconfig.prefs" {
            match Prefs::from_update(&p["prefs"]) {
                Some(mut prefs) => {
                    if let Err(e) = prefs_store(home).update(|all| {
                        let saved = all.entry(card.human.0.clone()).or_default();
                        prefs.pictures_from = saved.pictures_from.take();
                        *saved = prefs;
                    }) {
                        eprintln!(
                            "vilago: could not keep {}'s model-step choices: {e:#}",
                            card.human.0
                        );
                    }
                }
                None => eprintln!(
                    "vilago: {}'s Agent Config card sent choices it could not read; the ones \
                     kept are left as they were",
                    card.human.0
                ),
            }
            continue;
        }
        let answered = if kind == "agentconfig.ask_models" {
            std::panic::AssertUnwindSafe(answer_models(home, ctx, card, p))
                .catch_unwind()
                .await
        } else if kind == "agentconfig.ask_soul" {
            std::panic::AssertUnwindSafe(answer_soul(home, ctx, st, card, p))
                .catch_unwind()
                .await
        } else if kind == "agentconfig.soul_set" {
            std::panic::AssertUnwindSafe(saved_soul(Here::new(home, accounts, st), ctx, card, p))
                .catch_unwind()
                .await
        } else if kind == "agentconfig.create" {
            std::panic::AssertUnwindSafe(create_from_card(
                Here::new(home, accounts, st),
                ctx,
                card,
                seat,
                p,
            ))
            .catch_unwind()
            .await
        } else if kind == "agentconfig.ask_job" {
            std::panic::AssertUnwindSafe(answer_job(home, ctx, st, card, p))
                .catch_unwind()
                .await
        } else if kind == "agentconfig.job_set" {
            std::panic::AssertUnwindSafe(saved_job(Here::new(home, accounts, st), ctx, card, p))
                .catch_unwind()
                .await
        } else if kind == "agentconfig.ask_speeds" {
            std::panic::AssertUnwindSafe(answer_speeds(home, ctx, card, p))
                .catch_unwind()
                .await
        } else if kind == "agentconfig.icon" {
            std::panic::AssertUnwindSafe(saved_icon(home, ctx, st, card, p))
                .catch_unwind()
                .await
        } else if kind == "agentconfig.ask_picture" {
            std::panic::AssertUnwindSafe(answer_picture(home, ctx, st, card, p))
                .catch_unwind()
                .await
        } else if kind == "agentconfig.ask_removal" {
            std::panic::AssertUnwindSafe(answer_removal(
                Here::new(home, accounts, st),
                ctx,
                card,
                p,
            ))
            .catch_unwind()
            .await
        } else if let Some(want) = pause_kind(kind) {
            std::panic::AssertUnwindSafe(paused_or_removed(
                Here::new(home, accounts, st),
                ctx,
                card,
                seat,
                p,
                want,
            ))
            .catch_unwind()
            .await
        } else {
            std::panic::AssertUnwindSafe(chose(home, ctx, st, card, seat, p))
                .catch_unwind()
                .await
        };
        match answered {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                eprintln!(
                    "vilago: {}'s Agent Config card: {kind} failed: {e:#}",
                    card.human.0
                );
                // **A failure after the ask was made still answers the card**
                // (#1196 follow-up): the page waits for `agentconfig.models`,
                // and a bare `eprintln!` left it waiting for ever. `post` can
                // only fail here, so the answer is tried again; if that fails
                // too, the log is all there is.
                if kind == "agentconfig.ask_models" || kind == "agentconfig.ask_speeds" {
                    let provider = p["provider"].as_str().unwrap_or("");
                    let told = if kind == "agentconfig.ask_models" {
                        models_json(provider, Err(anyhow::anyhow!(UNAVAILABLE)))
                    } else {
                        speeds_json(provider, Err(anyhow::anyhow!(UNAVAILABLE)))
                    };
                    if let Err(e) = post(home, ctx, msg, told, None).await {
                        eprintln!(
                            "vilago: {}'s Agent Config card: could not be told {kind} failed: {e:#}",
                            card.human.0
                        );
                    }
                }
            }
            Err(_) => {
                eprintln!(
                    "vilago: answering {}'s Agent Config card panicked; the card is told",
                    card.human.0
                );
                let told = if kind == "agentconfig.ask_models" {
                    let provider = p["provider"].as_str().unwrap_or("");
                    models_json(provider, Err(anyhow::anyhow!(UNAVAILABLE)))
                } else if kind == "agentconfig.ask_speeds" {
                    let provider = p["provider"].as_str().unwrap_or("");
                    speeds_json(provider, Err(anyhow::anyhow!(UNAVAILABLE)))
                } else if kind == "agentconfig.job_set" || kind == "agentconfig.ask_job" {
                    let agent = p["agent"].as_str().unwrap_or("");
                    serde_json::json!({
                        "v": 1, "kind": "agentconfig.job_saved", "agent": agent, "ok": false,
                        "reason": UNAVAILABLE,
                    })
                } else if kind == "agentconfig.create" {
                    created_json(p["request"].as_str().unwrap_or(""), Err(UNAVAILABLE))
                } else if kind == "agentconfig.icon" {
                    icon_saved_json(
                        p["request"].as_str().unwrap_or(""),
                        p["agent"].as_str().unwrap_or(""),
                        Err(UNAVAILABLE),
                    )
                } else if kind == "agentconfig.ask_picture" || kind == "agentconfig.ask_removal" {
                    // Nothing to tell: the card asks again on its next open.
                    continue;
                } else if let Some(want) = pause_kind(kind) {
                    changed_json(p["agent"].as_str().unwrap_or(""), want, Err(UNAVAILABLE))
                } else if kind == "agentconfig.soul_set" || kind == "agentconfig.ask_soul" {
                    let agent = p["agent"].as_str().unwrap_or("");
                    serde_json::json!({
                        "v": 1, "kind": "agentconfig.soul_saved", "agent": agent, "ok": false,
                        "reason": UNAVAILABLE,
                    })
                } else {
                    result_json(p["agent"].as_str().unwrap_or(""), Err(UNAVAILABLE))
                };
                let _ = post(home, ctx, msg, told, None).await;
            }
        }
    }
}

/// Which of Pause, Resume and Remove a card's kind asks for.
fn pause_kind(kind: &str) -> Option<crate::paused::Want> {
    match kind {
        "agentconfig.pause" => Some(crate::paused::Want::Pause),
        "agentconfig.resume" => Some(crate::paused::Want::Resume),
        "agentconfig.remove" => Some(crate::paused::Want::Remove),
        _ => None,
    }
}

/// **What the card is told of a Pause, a Resume or a Remove it asked for**
/// (`agentconfig.changed`): that it was asked, or why not. The facts that
/// follow show the agent paused, or gone.
fn changed_json(
    agent: &str,
    want: crate::paused::Want,
    outcome: std::result::Result<(), &str>,
) -> serde_json::Value {
    let what = match want {
        crate::paused::Want::Pause => "pause",
        crate::paused::Want::Resume => "resume",
        crate::paused::Want::Remove => "remove",
    };
    match outcome {
        Ok(()) => serde_json::json!({
            "v": 1, "kind": "agentconfig.changed", "agent": agent, "what": what, "ok": true,
        }),
        Err(reason) => serde_json::json!({
            "v": 1, "kind": "agentconfig.changed", "agent": agent, "what": what, "ok": false,
            "reason": reason,
        }),
    }
}

/// **A Pause, a Resume or a Remove, tapped on an agent's page** (#2214):
/// asked for here, and carried out on the tick (`paused::carry_out`,
/// `removing::carry_out`). **Only for one of this person's own agents**, from
/// their own card (`answer`'s `theirs`); a Remove only with the agent's name
/// typed as it is, and never for a person's last agent.
async fn paused_or_removed(
    at: Here<'_>,
    ctx: &Context,
    card: &Card,
    seat: &InstanceKey,
    p: &serde_json::Value,
    want: crate::paused::Want,
) -> Result<()> {
    let (home, st) = (at.home(), at.state());
    let msg = MsgId::new(card.msg);
    let agent = p["agent"].as_str().unwrap_or("");
    let tell = |outcome: std::result::Result<(), &str>| changed_json(agent, want, outcome);
    let Some(inst) = st
        .registry
        .instances_of(&card.human)
        .into_iter()
        .find(|i| i.agent.0 == agent)
    else {
        let why = format!("{agent:?} is not one of your agents.");
        return post(home, ctx, msg, tell(Err(&why)), None).await;
    };
    let key = inst.key();
    if want == crate::paused::Want::Remove {
        if p["typed"].as_str() != Some(agent) {
            return post(home, ctx, msg, tell(Err("Type its name to confirm.")), None).await;
        }
        if let Some(why) = crate::removing::refusal(&st.registry, &key) {
            return post(home, ctx, msg, tell(Err(&why)), None).await;
        }
    }
    crate::paused::ask(home, &st.registry, &key, want);
    println!("vilago: {} asked to {want:?} {key}", card.human.0);
    post(home, ctx, msg, tell(Ok(())), None).await?;
    // The card shows it at once, not at the tick.
    let cfg = crate::providers::load_config(home)?;
    let facts = seat_facts(home, &cfg, st, seat, ctx).await?;
    post_facts(home, ctx, card.msg, facts, true).await
}

/// **What removing an agent would end** (`agentconfig.removal`), for the page
/// that asks to be sure: its groups, open rows and jobs, as they are now.
async fn answer_removal(
    at: Here<'_>,
    ctx: &Context,
    card: &Card,
    p: &serde_json::Value,
) -> Result<()> {
    let (home, st) = (at.home(), at.state());
    let agent = p["agent"].as_str().unwrap_or("");
    let Some(inst) = st
        .registry
        .instances_of(&card.human)
        .into_iter()
        .find(|i| i.agent.0 == agent)
    else {
        return Ok(());
    };
    let key = inst.key();
    let n = crate::removing::counts(home, at.accounts(), st, &key).await;
    let told = serde_json::json!({
        "v": 1, "kind": "agentconfig.removal", "agent": agent,
        "groups": n.groups, "tasks": n.tasks, "jobs": n.jobs,
        "last": crate::removing::refusal(&st.registry, &key).is_some(),
    });
    post(home, ctx, MsgId::new(card.msg), told, None).await
}

/// Answer an ask for the facts: the seat's.
async fn answer_facts(
    home: &Path,
    ctx: &Context,
    st: &State,
    card: &Card,
    seat: &InstanceKey,
) -> Result<()> {
    let cfg = crate::providers::load_config(home)?;
    let facts = seat_facts(home, &cfg, st, seat, ctx).await?;
    post_facts(home, ctx, card.msg, facts, true).await
}

/// Answer an ask for a provider's models from `catalogue_for`, which asks the
/// provider when its list is missing or a day old and refuses a provider this
/// person may not use. Off the loop: an ask can be a CLI run.
async fn answer_models(
    home: &Path,
    ctx: &Context,
    card: &Card,
    p: &serde_json::Value,
) -> Result<()> {
    #[cfg(test)]
    panic_if_a_test_asked(home);
    let Some(provider) = p["provider"].as_str().map(str::to_string) else {
        return Ok(());
    };
    let offered = listed(home, &card.human, &provider).await;
    post(
        home,
        ctx,
        MsgId::new(card.msg),
        models_json(&provider, offered),
        None,
    )
    .await
}

/// Answer an ask for speeds (#632) from `speeds_for`, which asks OpenRouter
/// for the ones not known in the last half hour. Off the loop: up to sixty
/// requests. The ids are the card's: each is checked there before it reaches
/// a path, and more than [`crate::speeds::MOST`] are not asked.
async fn answer_speeds(
    home: &Path,
    ctx: &Context,
    card: &Card,
    p: &serde_json::Value,
) -> Result<()> {
    let Some(provider) = p["provider"].as_str().map(str::to_string) else {
        return Ok(());
    };
    let ids: Vec<String> = p["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m.as_str().map(str::to_string))
                .take(crate::speeds::MOST)
                .collect()
        })
        .unwrap_or_default();
    let (h, person, name) = (home.to_path_buf(), card.human.clone(), provider.clone());
    let got = tokio::task::spawn_blocking(move || {
        let cfg = crate::providers::load_config(&h)?;
        crate::speeds::speeds_for(&h, &cfg, &person, &name, &ids, vilago_core::now())
    })
    .await?;
    post(
        home,
        ctx,
        MsgId::new(card.msg),
        speeds_json(&provider, got),
        None,
    )
    .await
}

/// `catalogue_for`, off the async runtime.
async fn listed(
    home: &Path,
    person: &vilago_core::HumanId,
    provider: &str,
) -> Result<crate::catalogues::Offered> {
    let (h, person, name) = (home.to_path_buf(), person.clone(), provider.to_string());
    tokio::task::spawn_blocking(move || {
        let cfg = crate::providers::load_config(&h)?;
        crate::catalogues::catalogue_for(&h, &cfg, &person, &name, vilago_core::now())
    })
    .await?
}

/// A setting as the card sends it, or `None` when it is not one. Each value
/// is one word of printable characters, as every provider, model and effort
/// name is.
fn setting_from(v: &serde_json::Value) -> Option<Setting> {
    let word = a_word;
    let optional = |v: &serde_json::Value, max: usize| match v {
        serde_json::Value::Null => Some(None),
        serde_json::Value::String(s) if word(s, max) => Some(Some(s.clone())),
        _ => None,
    };
    Some(Setting {
        provider: v["provider"].as_str().filter(|s| word(s, 100))?.to_string(),
        model: optional(&v["model"], 200)?,
        effort: optional(&v["effort"], 40)?,
    })
}

/// One word of at most `max` printable characters, as every provider, model
/// and effort name is.
fn a_word(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.chars().count() <= max
        && s.chars().all(|c| !c.is_whitespace() && !c.is_control())
}

/// **What `to` changes from `now`**, as the edit store takes it. The model is
/// compared as the one each runs -- a `to.model` of `None` is the provider's
/// default -- so choosing the default an agent already runs on changes
/// nothing, and a pinned agent (which runs its pin's default) can change its
/// effort alone.
fn changes_for(
    choices: &crate::providers::Choices,
    now: &Setting,
    to: &Setting,
) -> vilago_core::edits::Changes {
    let target = to.model.clone().or_else(|| {
        choices
            .get(&to.provider, None)
            .and_then(|c| c.provider.model_name().map(str::to_string))
    });
    let mut c = vilago_core::edits::Changes::default();
    if to.provider != now.provider || target != now.model {
        c.provider = Some(to.provider.clone());
        c.model = to.model.clone();
    }
    match (&to.effort, &now.effort) {
        (Some(e), n) if Some(e) != n.as_ref() => c.effort = Some(e.clone()),
        (None, Some(_)) => c.clear_effort = true,
        _ => {}
    }
    c
}

/// **Refuse an apply**: the reason to the card, and a line in its chat.
async fn refuse(home: &Path, ctx: &Context, msg: MsgId, agent: &str, why: &str) -> Result<()> {
    post(home, ctx, msg, result_json(agent, Err(why)), None).await?;
    let chat_id = Message::load_from_db(ctx, msg).await?.get_chat_id();
    crate::dc::send_text(ctx, chat_id, format!("I did not change {agent}: {why}")).await?;
    println!("vilago: an Agent Config change to {agent} was refused: {why}");
    Ok(())
}

/// **An apply**: checked, and recorded as a change the person chose in the
/// card, or refused with the reason. What is recorded is written by
/// `apply_pending_edits` on the next tick, which then tells the card
/// (`tell_the_card`).
async fn chose(
    home: &Path,
    ctx: &Context,
    st: &State,
    card: &Card,
    seat: &InstanceKey,
    p: &serde_json::Value,
) -> Result<()> {
    #[cfg(test)]
    panic_if_a_test_asked(home);
    let msg = MsgId::new(card.msg);
    let agent = p["agent"].as_str().unwrap_or("");
    let (Some(was), Some(to)) = (setting_from(&p["was"]), setting_from(&p["to"])) else {
        return refuse(
            home,
            ctx,
            msg,
            agent,
            "the card sent a change I cannot read.",
        )
        .await;
    };
    let Some(inst) = st
        .registry
        .instances_of(&card.human)
        .into_iter()
        .find(|i| i.agent.0 == agent)
    else {
        return refuse(
            home,
            ctx,
            msg,
            agent,
            &format!("{agent:?} is not one of your agents."),
        )
        .await;
    };
    let key = inst.key();
    let edits = vilago_core::Edits::open(home)?;
    if edits
        .pending()?
        .iter()
        .any(|r| r.human == key.human && r.asked_by == key.agent)
    {
        return refuse(
            home,
            ctx,
            msg,
            agent,
            &format!("a change to {agent} is still being made; wait for it, then choose again."),
        )
        .await;
    }
    let cfg = crate::providers::load_config(home)?;
    let now = setting_of(home, &cfg, st, &key)?;
    if was != now {
        let facts = seat_facts(home, &cfg, st, seat, ctx).await?;
        post_facts(home, ctx, card.msg, facts, true).await?;
        return refuse(
            home,
            ctx,
            msg,
            agent,
            &format!(
                "{agent} was changed since the card showed it; the card now shows it as it is."
            ),
        )
        .await;
    }
    let choices = crate::providers::Choices::for_person(home, &cfg, &card.human)?;
    let changes = changes_for(&choices, &now, &to);
    if changes.is_empty() {
        return refuse(home, ctx, msg, agent, "that is what it runs on now.").await;
    }
    if let Some(why) = edit_refusal(home, st, &key, &changes) {
        return refuse(home, ctx, msg, agent, &why).await;
    }
    // **A check before a switch that doesn't generate** (Codex's:
    // `provider_answers` runs only the binary and the login) would pass a
    // model the provider doesn't serve, which fails at the first turn. Its
    // own list is the check (#1687).
    if let (Some(c), Some(model)) = (choices.get(&to.provider, None), &to.model) {
        if crate::cli_kind::checks_model_against_its_list(&c.provider) {
            let known = match listed(home, &card.human, &to.provider).await {
                Ok(l) => l.models.iter().any(|m| &m.model.id == model),
                Err(_) => false,
            };
            if !known {
                return refuse(
                    home,
                    ctx,
                    msg,
                    agent,
                    &format!("{} does not list a model {model}.", to.provider),
                )
                .await;
            }
        }
    }
    let conv = seat_of(&st.registry, &key).context("the agent has no one-to-one")?;
    println!(
        "vilago: {}'s change to {key} from the Agent Config card is recorded, to be written on \
         the next tick",
        card.human.0
    );
    edits.chosen_in_card(
        &card.human,
        &key.agent,
        &conv,
        changes,
        (card.account, card.msg),
    )?;
    Ok(())
}

/// `agentconfig.icon_saved`: the one answer to an `agentconfig.icon`.
fn icon_saved_json(
    request: &str,
    agent: &str,
    outcome: std::result::Result<(), &str>,
) -> serde_json::Value {
    match outcome {
        Ok(()) => serde_json::json!({
            "v": 1, "kind": "agentconfig.icon_saved", "request": request, "agent": agent,
            "ok": true,
        }),
        Err(why) => serde_json::json!({
            "v": 1, "kind": "agentconfig.icon_saved", "request": request, "agent": agent,
            "ok": false, "reason": why,
        }),
    }
}

/// The answers given to `agentconfig.icon`, by person and request, so one
/// replayed from the card's log is answered again and not carried out twice;
/// each with when it was given, so the bound drops the oldest.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct IconAnswer {
    at: u64,
    told: serde_json::Value,
}

fn icon_answers(
    home: &Path,
) -> vilago_core::json::Store<std::collections::BTreeMap<String, IconAnswer>> {
    vilago_core::json::Store::new(home.join("agentconfig-icon-answers.json")).compact()
}

/// **A save from the icon page** (`agentconfig.icon`, #846): one update per
/// Save, answered once by `agentconfig.icon_saved`, and **all or nothing** --
/// everything is checked before anything is written, and of the writes the
/// one that can lose a race goes first: the pattern, re-checked under
/// `choices()`'s lock against a `change_icon` carried out on the tick
/// meanwhile. Refused there, nothing else has been written. Then the
/// picture (its file, then its record), the colour, and the mode.
async fn saved_icon(
    home: &Path,
    ctx: &Context,
    st: &State,
    card: &Card,
    p: &serde_json::Value,
) -> Result<()> {
    let msg = MsgId::new(card.msg);
    let request = p["request"].as_str().unwrap_or("").to_string();
    let agent = p["agent"].as_str().unwrap_or("").to_string();
    if request.is_empty()
        || request.len() > 64
        || !request.chars().all(|c| c.is_ascii_alphanumeric())
    {
        let told = icon_saved_json(
            &request,
            &agent,
            Err("the card sent a request I cannot read."),
        );
        return post(home, ctx, msg, told, None).await;
    }
    let seen = format!("{}:{request}", card.human.0);
    if let Some(a) = icon_answers(home).load().get(&seen).cloned() {
        return post(home, ctx, msg, a.told, None).await;
    }
    let outcome = save_icon(home, st, &card.human, &agent, p);
    let told = icon_saved_json(
        &request,
        &agent,
        outcome.as_ref().map(|_| ()).map_err(|e| e.as_str()),
    );
    icon_answers(home).update(|all| {
        // A bound, not a history: the card's log only replays recent ones,
        // so the oldest go (j3 on #861: by age, not by key).
        while all.len() >= 500 {
            let Some(k) = all.iter().min_by_key(|(_, a)| a.at).map(|(k, _)| k.clone()) else {
                break;
            };
            all.remove(&k);
        }
        all.insert(
            seen.clone(),
            IconAnswer {
                at: vilago_core::now(),
                told: told.clone(),
            },
        );
    })?;
    if let Err(why) = &outcome {
        eprintln!(
            "vilago: {}'s icon for {agent} was not saved: {why}",
            card.human.0
        );
    }
    post(home, ctx, msg, told, None).await
}

/// [`saved_icon`]'s checks and writes, in its order. `Err` is what the card is
/// told.
fn save_icon(
    home: &Path,
    st: &State,
    human: &vilago_core::HumanId,
    agent: &str,
    p: &serde_json::Value,
) -> std::result::Result<(), String> {
    let inst =
        theirs(st, human, agent).ok_or_else(|| format!("{agent:?} is not one of your agents."))?;
    let key = inst.key();
    let picture_on = match p["mode"].as_str() {
        Some("drawn") => false,
        Some("picture") => true,
        _ => return Err("the card did not say drawn or picture.".to_string()),
    };
    let pattern = match &p["pattern"] {
        serde_json::Value::Null => None,
        v => Some(
            serde_json::from_value::<crate::badge::Pattern>(v.clone())
                .map_err(|_| "that is not a pattern.".to_string())?,
        ),
    };
    if let Some(pat) = pattern {
        if !pat.is_a_slot() {
            return Err(format!("{} is not a pattern.", pat.slot_name()));
        }
    }
    // Present and null is "back to grey", as `agentconfig.color` has it.
    let colour = p.get("color");
    // Checked -- decoded and re-encoded -- before anything is written, and
    // composited with the ring now, so "Icon saved" is never said of a
    // picture the account would not show (j3 on #861).
    let jpeg = match p["jpeg"].as_str() {
        Some(b64) => {
            let kept = crate::badge::check_picture(b64).map_err(|e| format!("{e:#}."))?;
            let cfg = crate::providers::load_config(home).map_err(|e| format!("{e:#}"))?;
            let i = crate::badge::icon_facts(home, &cfg, st, &key);
            if !crate::badge::picture_fits(&kept, i.pair, i.effort) {
                return Err("that picture is too detailed to fit an avatar with its ring.".into());
            }
            Some(kept)
        }
        None => None,
    };
    if picture_on && jpeg.is_none() {
        let stored = crate::badge::pictures(home)
            .load()
            .contains_key(&key.to_string());
        if !stored {
            return Err("choose a picture first.".to_string());
        }
    }
    // **The colour is checked now, in full, and written later** (j3 on
    // #861): its model is the agent's, and a colour `keep_colour` would refuse
    // -- not `#rrggbb`, past the person's cap -- refuses the whole save here,
    // before the pattern is written.
    let colour = match colour {
        Some(c) => {
            let cfg = crate::providers::load_config(home).map_err(|e| format!("{e:#}"))?;
            let s = setting_of(home, &cfg, st, &key).map_err(|e| format!("{e:#}"))?;
            let model = s.model.unwrap_or_default();
            if crate::badge::tier_of(&model).is_some() {
                return Err(format!("{model} has a fixed colour."));
            }
            let checked = check_colour(
                home,
                human,
                &serde_json::json!({"model": model, "color": c}),
            )
            .map_err(|e| format!("{e}."))?;
            Some(checked)
        }
        None => None,
    };
    // 1. The pattern: the one write that can lose a race, first.
    if let Some(pat) = pattern {
        crate::badge::choose_pattern(
            home,
            &st.registry,
            &key,
            vilago_core::icons::PatternAsk::Exact(pat),
        )
        .map_err(|e| format!("{e:#}."))?;
    }
    // 2. The picture: its file under its content address, then its record.
    let sha = match jpeg {
        Some(kept) => {
            Some(crate::badge::keep_picture(home, &key, &kept).map_err(|e| format!("{e:#}"))?)
        }
        None => None,
    };
    // 3. The colour, for the agent's model, checked above.
    if let Some((model, c)) = colour {
        write_colour(home, human, &model, c)?;
    }
    // 4. The mode, with the new picture if there is one.
    crate::badge::pictures(home)
        .update(|all| match (sha, all.get_mut(&key.to_string())) {
            (Some(sha), _) => {
                all.insert(
                    key.to_string(),
                    crate::badge::Picture {
                        on: picture_on,
                        sha,
                    },
                );
            }
            (None, Some(rec)) => rec.on = picture_on,
            (None, None) => {}
        })
        .map_err(|e| format!("{e:#}"))?;
    Ok(())
}

/// **Answer an ask for an agent's picture** (`agentconfig.ask_picture`,
/// #846): its thumbnail, on or kept, as `agentconfig.picture_is`, to the card
/// that asked -- which asks only when it lacks the sha the facts show.
async fn answer_picture(
    home: &Path,
    ctx: &Context,
    st: &State,
    card: &Card,
    p: &serde_json::Value,
) -> Result<()> {
    let agent = p["agent"].as_str().unwrap_or("");
    let Some(inst) = theirs(st, &card.human, agent) else {
        eprintln!(
            "vilago: {}'s card asked for the picture of {agent:?}, which is not theirs",
            card.human.0
        );
        return Ok(());
    };
    let key = inst.key();
    let Some(pic) = crate::badge::pictures(home).load().remove(&key.to_string()) else {
        return Ok(());
    };
    let jpeg = crate::badge::picture_thumbnail(home, &key, &pic.sha)?;
    post(
        home,
        ctx,
        MsgId::new(card.msg),
        serde_json::json!({
            "v": 1, "kind": "agentconfig.picture_is", "agent": agent, "sha": pic.sha,
            "jpeg": jpeg,
        }),
        None,
    )
    .await
}

/// **One of `human`'s agents**, by its serial as a card sent it.
fn theirs<'a>(
    st: &'a State,
    human: &vilago_core::HumanId,
    agent: &str,
) -> Option<&'a vilago_core::Instance> {
    st.registry
        .instances_of(human)
        .into_iter()
        .find(|i| i.agent.0 == agent)
}

/// **Answer an ask for one agent's soul**, whole: the card asks when it has
/// no text for the sha the facts show.
async fn answer_soul(
    home: &Path,
    ctx: &Context,
    st: &State,
    card: &Card,
    p: &serde_json::Value,
) -> Result<()> {
    let agent = p["agent"].as_str().unwrap_or("");
    let Some(inst) = theirs(st, &card.human, agent) else {
        eprintln!(
            "vilago: {}'s Agent Config card asked for the soul of {agent:?}, which is not theirs",
            card.human.0
        );
        return Ok(());
    };
    post(
        home,
        ctx,
        MsgId::new(card.msg),
        soul_json(home, &inst.key()),
        None,
    )
    .await
}

/// **A save from the Soul screen** (`agentconfig.soul_set`, #662): checked,
/// recorded as a change the person chose in the card, and written at once
/// rather than on the next tick -- it is one file, and a person who pressed
/// Save is waiting. Written as every change is (`write_edit`, under the
/// soul's lock) and settled once (`record_edit`); if the tick's
/// `apply_pending_edits` settled it first, that pass told the card.
async fn saved_soul(at: Here<'_>, ctx: &Context, card: &Card, p: &serde_json::Value) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    #[cfg(test)]
    panic_if_a_test_asked(home);
    let msg = MsgId::new(card.msg);
    let agent = p["agent"].as_str().unwrap_or("");
    let Some(inst) = theirs(st, &card.human, agent) else {
        let why = format!("{agent:?} is not one of your agents.");
        let refused = serde_json::json!({
            "v": 1, "kind": "agentconfig.soul_saved", "agent": agent, "ok": false, "reason": why,
        });
        return post(home, ctx, msg, refused, None).await;
    };
    let key = inst.key();
    // **Read as JSON values**: a present `null` is "no file" for `was` and
    // "back to the default" for `text`, and never a missing field.
    let was = match &p["was"] {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        _ => {
            return tell_the_soul(
                home,
                ctx,
                msg,
                &key,
                Err("the card sent a save I cannot read."),
            )
            .await
        }
    };
    let text = match &p["text"] {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.trim().to_string()),
        _ => {
            return tell_the_soul(
                home,
                ctx,
                msg,
                &key,
                Err("the card sent a save I cannot read."),
            )
            .await
        }
    };
    if let Some(Err(why)) = text.as_deref().map(vilago_core::soul::check) {
        return tell_the_soul(home, ctx, msg, &key, Err(&why)).await;
    }
    let edits = vilago_core::Edits::open(home)?;
    if edits
        .pending()?
        .iter()
        .any(|r| r.human == key.human && r.asked_by == key.agent)
    {
        let why = format!("a change to {agent} is still being made; wait for it, then save again.");
        return tell_the_soul(home, ctx, msg, &key, Err(&why)).await;
    }
    if crate::souls::sha_of(home, &key) != was {
        let why = format!(
            "{agent}'s soul was changed since the card showed it; the card now shows it as it is."
        );
        return tell_the_soul(home, ctx, msg, &key, Err(&why)).await;
    }
    let changes = vilago_core::edits::Changes {
        clear_soul: text.is_none(),
        soul: text,
        soul_was: Some(crate::souls::soul_of(home, &key)),
        ..Default::default()
    };
    if let Some(why) = crate::souls::soul_unchanged(home, &key, &changes) {
        return tell_the_soul(home, ctx, msg, &key, Err(&why)).await;
    }
    let Some(conv) = seat_of(&st.registry, &key) else {
        return tell_the_soul(home, ctx, msg, &key, Err("it has no one-to-one with you.")).await;
    };
    let request = edits.chosen_in_card(
        &card.human,
        &key.agent,
        &conv,
        changes.clone(),
        (card.account, card.msg),
    )?;
    let req = vilago_core::edits::Pending {
        request,
        human: card.human.clone(),
        asked_by: key.agent.clone(),
        conv,
        changes,
        card: Some((card.account, card.msg)),
        by_setting: false,
    };
    let outcome = write_edit(home, st, &req)
        .map(|_| ())
        .map_err(|e| format!("{e:#}"));
    let Some(said) = record_edit(home, st, &req, outcome.clone()) else {
        return Ok(());
    };
    if let Some(agent_ctx) = accounts.get(&inst.account) {
        if let Err(e) = post_question(agent_ctx, &st.registry, &key, &said).await {
            eprintln!("vilago: {key}'s soul changed but could not be said: {e:#}");
        }
    }
    tell_the_soul(
        home,
        ctx,
        msg,
        &key,
        outcome.as_ref().map(|_| ()).map_err(String::as_str),
    )
    .await
}

/// **Answer an ask for one agent's Job**, whole (#802): the page asks when
/// it holds no text for the sha the facts show.
async fn answer_job(
    home: &Path,
    ctx: &Context,
    st: &State,
    card: &Card,
    p: &serde_json::Value,
) -> Result<()> {
    let agent = p["agent"].as_str().unwrap_or("");
    let Some(inst) = theirs(st, &card.human, agent) else {
        eprintln!(
            "vilago: {}'s card asked for the Job of {agent:?}, which is not theirs",
            card.human.0
        );
        return Ok(());
    };
    post(
        home,
        ctx,
        MsgId::new(card.msg),
        job_json(home, &inst.key()),
        None,
    )
    .await
}

/// **A save from the Job page** (`agentconfig.job_set`, #802): the title is
/// the definition's `role` and the details its `persona`. Checked with the
/// checks `edit_agent` makes on those two, recorded as a change the person
/// chose in the card, and written at once, as a soul save is: a person who
/// pressed Save is waiting. An empty field is written as `""`, which every
/// reader takes as not written (`persona_text`, `role_line`).
async fn saved_job(at: Here<'_>, ctx: &Context, card: &Card, p: &serde_json::Value) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    #[cfg(test)]
    panic_if_a_test_asked(home);
    let msg = MsgId::new(card.msg);
    let agent = p["agent"].as_str().unwrap_or("");
    let Some(inst) = theirs(st, &card.human, agent) else {
        let why = format!("{agent:?} is not one of your agents.");
        let refused = serde_json::json!({
            "v": 1, "kind": "agentconfig.job_saved", "agent": agent, "ok": false, "reason": why,
        });
        return post(home, ctx, msg, refused, None).await;
    };
    let key = inst.key();
    let unreadable = "the card sent a save I cannot read.";
    // **Read as JSON values**: a present `null` is "nothing written" for
    // `was`, and never a missing field.
    let was = match &p["was"] {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        _ => return tell_the_job(home, ctx, msg, &key, Err(unreadable)).await,
    };
    let (Some(title), Some(details)) = (p["title"].as_str(), p["details"].as_str()) else {
        return tell_the_job(home, ctx, msg, &key, Err(unreadable)).await;
    };
    let (title, details) = (title.trim().to_string(), details.trim().to_string());
    if let Err(why) = vilago_core::edits::check_role(&title, "the job title")
        .and_then(|()| vilago_core::edits::check_persona(&details, "the job details"))
    {
        return tell_the_job(home, ctx, msg, &key, Err(&why)).await;
    }
    let edits = vilago_core::Edits::open(home)?;
    if edits
        .pending()?
        .iter()
        .any(|r| r.human == key.human && r.asked_by == key.agent)
    {
        let why = format!("a change to {agent} is still being made; wait for it, then save again.");
        return tell_the_job(home, ctx, msg, &key, Err(&why)).await;
    }
    let Some((role, persona)) = job_of(home, &key) else {
        let why = format!("{agent}'s definition could not be read, so nothing was saved over it.");
        return tell_the_job(home, ctx, msg, &key, Err(&why)).await;
    };
    if job_sha(role.as_deref(), persona.as_deref()) != was {
        let why = format!(
            "{agent}'s job was changed since the card showed it; the card now shows it as it is."
        );
        return tell_the_job(home, ctx, msg, &key, Err(&why)).await;
    }
    if role.as_deref().unwrap_or("").trim() == title
        && persona.as_deref().unwrap_or("").trim() == details
    {
        let why = format!("that is {agent}'s job already.");
        return tell_the_job(home, ctx, msg, &key, Err(&why)).await;
    }
    let changes = vilago_core::edits::Changes {
        role: Some(title),
        persona: Some(details),
        ..Default::default()
    };
    let Some(conv) = seat_of(&st.registry, &key) else {
        return tell_the_job(home, ctx, msg, &key, Err("it has no one-to-one with you.")).await;
    };
    let request = edits.chosen_in_card(
        &card.human,
        &key.agent,
        &conv,
        changes.clone(),
        (card.account, card.msg),
    )?;
    let req = vilago_core::edits::Pending {
        request,
        human: card.human.clone(),
        asked_by: key.agent.clone(),
        conv,
        changes,
        card: Some((card.account, card.msg)),
        by_setting: false,
    };
    let outcome = write_edit(home, st, &req)
        .map(|_| ())
        .map_err(|e| format!("{e:#}"));
    let Some(said) = record_edit(home, st, &req, outcome.clone()) else {
        return Ok(());
    };
    if let Some(agent_ctx) = accounts.get(&inst.account) {
        if let Err(e) = post_question(agent_ctx, &st.registry, &key, &said).await {
            eprintln!("vilago: {key}'s job changed but could not be said: {e:#}");
        }
    }
    tell_the_job(
        home,
        ctx,
        msg,
        &key,
        outcome.as_ref().map(|_| ()).map_err(String::as_str),
    )
    .await
}

/// **A new agent asked for on a seat card** (`agentconfig.create`, #804):
/// checked, and recorded as a proposal the person has answered yes to, which
/// `provision_pending` makes on its next pass -- the same checks, the same
/// order. Each step is told to the card by [`tell_creating`], and what came
/// of it by [`tell_created`]. A request already seen is answered with what
/// came of it, and makes nothing more.
async fn create_from_card(
    at: Here<'_>,
    ctx: &Context,
    card: &Card,
    seat: &InstanceKey,
    p: &serde_json::Value,
) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    #[cfg(test)]
    panic_if_a_test_asked(home);
    let msg = MsgId::new(card.msg);
    let request = p["request"].as_str().unwrap_or("").to_string();
    let refused = |why: &str| {
        serde_json::json!({
            "v": 1, "kind": "agentconfig.created", "request": request, "ok": false, "reason": why,
        })
    };
    if request.is_empty()
        || request.len() > 64
        || !request.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return post(
            home,
            ctx,
            msg,
            refused("the card sent a request I cannot read."),
            None,
        )
        .await;
    }
    let prov = vilago_core::Provisioning::open(home)?;
    if let Some(came) = prov.from_card(&card.human, &request)? {
        let told = match came {
            vilago_core::FromCard::Making => serde_json::json!({
                "v": 1, "kind": "agentconfig.creating", "request": request, "stage": "recorded",
            }),
            vilago_core::FromCard::Made(agent) => {
                created_json(&request, Ok((&agent, &st.registry.shown(&agent))))
            }
            vilago_core::FromCard::Failed(why) => created_json(&request, Err(&why)),
        };
        return post(home, ctx, msg, told, None).await;
    }
    let (Some(title), Some(details), Some(provider)) = (
        p["title"].as_str(),
        p["details"].as_str(),
        p["provider"].as_str(),
    ) else {
        return post(
            home,
            ctx,
            msg,
            refused("the card sent a request I cannot read."),
            None,
        )
        .await;
    };
    let model = match &p["model"] {
        serde_json::Value::Null => None,
        serde_json::Value::String(m) if a_word(m, 200) => Some(m.clone()),
        _ => {
            return post(
                home,
                ctx,
                msg,
                refused("the card sent a model I cannot read."),
                None,
            )
            .await
        }
    };
    let (title, details) = (title.trim().to_string(), details.trim().to_string());
    if title.is_empty() {
        return post(
            home,
            ctx,
            msg,
            refused("say what it is for: its job title is empty."),
            None,
        )
        .await;
    }
    if let Err(why) = vilago_core::edits::check_role(&title, "the job title")
        .and_then(|()| vilago_core::edits::check_persona(&details, "the job details"))
    {
        return post(home, ctx, msg, refused(&why), None).await;
    }
    // **An agent or an envoy** (#971 PR 3a), as `envoy: true`: `kind` names
    // the message. Anything but a boolean is refused, never taken as an agent.
    let kind = match p.get("envoy") {
        None | Some(serde_json::Value::Bool(false)) => vilago_core::AgentKind::Agent,
        Some(serde_json::Value::Bool(true)) => vilago_core::AgentKind::Envoy,
        Some(_) => {
            return post(
                home,
                ctx,
                msg,
                refused("A new agent is an agent or an envoy."),
                None,
            )
            .await;
        }
    };
    // **An envoy's Job is at most a page** (#971 transparency): every group
    // it's in is shown it.
    if kind.restricted() {
        if let Err(why) = vilago_core::edits::check_envoy_job(&details, "the job details") {
            return post(home, ctx, msg, refused(&why), None).await;
        }
    }
    // **Its group, picked here** (#971 dedicated envoys, design §1): an
    // envoy's only, and one of its person's groups with an agent of theirs
    // in it, which adds it once it is made. None is "Not yet".
    let group = match p.get("group") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(_)) if !kind.restricted() => {
            return post(
                home,
                ctx,
                msg,
                refused("Only an envoy is made for a group."),
                None,
            )
            .await;
        }
        Some(serde_json::Value::String(g)) if a_word(g, 64) => Some(g.clone()),
        Some(_) => {
            return post(
                home,
                ctx,
                msg,
                refused("the card sent a group I cannot read."),
                None,
            )
            .await;
        }
    };
    if let Some(g) = &group {
        let listed = crate::envoy_group::groups_of(
            home,
            |a| accounts.get(&a).cloned(),
            &st.registry,
            &card.human,
        )
        .await;
        if !listed.iter().any(|c| c.conv.0 == *g) {
            let why = "That group isn't one of yours with an agent of yours in it.";
            return post(home, ctx, msg, refused(why), None).await;
        }
    }
    let cfg = crate::providers::load_config(home)?;
    let choices = crate::providers::Choices::for_person(home, &cfg, &card.human)?;
    let Some(chosen) = choices.get(provider, None) else {
        let why = format!("{provider:?} is not one of your providers.");
        return post(home, ctx, msg, refused(&why), None).await;
    };
    if kind.restricted() && crate::cli_kind::takes_no_tool_list(&chosen.provider) {
        let why = vilago_tools::envoy_refusal(provider);
        return post(home, ctx, msg, refused(&why), None).await;
    }
    // **A provider whose check doesn't generate is checked against its own
    // list** (Codex's, #1687), as for an apply. Every other provider's check
    // generates, with this model, and refuses one it does not serve.
    if let (true, Some(m)) = (
        crate::cli_kind::checks_model_against_its_list(&chosen.provider),
        &model,
    ) {
        let known = match listed(home, &card.human, provider).await {
            Ok(l) => l.models.iter().any(|x| &x.model.id == m),
            Err(_) => false,
        };
        if !known {
            let why = format!("{provider} does not list a model {m}.");
            return post(home, ctx, msg, refused(&why), None).await;
        }
    }
    // **A new agent an agent proposed, made here** (#840, LLD §3.6): the
    // Create names it, and it must be this person's, proposed by this seat's
    // agent, and still waiting. It is settled under its store's lock before
    // the agent is made, so a chat `1` and a second Create make nothing more.
    let proposal = match p["create"].as_str() {
        None => None,
        Some(r) => {
            let found = match r.strip_prefix("provision:").map(str::parse::<u64>) {
                Some(Ok(_)) => vilago_core::Questions::open(home)?.find_ref(r)?,
                _ => None,
            };
            let Some((q, settled)) = found else {
                return post(home, ctx, msg, refused("there is no such proposal."), None).await;
            };
            if q.human != card.human || q.asked_by != seat.agent {
                return post(
                    home,
                    ctx,
                    msg,
                    refused("that proposal is not yours to make here."),
                    None,
                )
                .await;
            }
            if settled || !prov.proposals().open_to(q.seq, &card.human)? {
                return post(
                    home,
                    ctx,
                    msg,
                    refused("that proposal was already answered."),
                    None,
                )
                .await;
            }
            // A new agent proposed for a group starts in it, as a chat `1`
            // would make it (2c's final review).
            let room = matches!(&q.what, vilago_core::proposals::What::Create(c) if c.room);
            Some((q.seq, q.conv.clone(), room))
        }
    };
    if prov.pending()?.iter().any(|r| r.human == card.human) {
        let why = "another agent of yours is being made; wait for it, then make this one.";
        return post(home, ctx, msg, refused(why), None).await;
    }
    // **A group picked starts it in its one-to-one** (#971 dedicated envoys;
    // PR 2's review, I1): it is added to that group, not the room it was
    // proposed in (design §1: its group and its one-to-one).
    let room = matches!(proposal, Some((_, _, true))) && group.is_none();
    let conv = match &proposal {
        Some((_, conv, true)) if room => conv.clone(),
        _ => seat_of(&st.registry, seat).context("the seat has no one-to-one")?,
    };
    let row = p["row"]
        .as_str()
        .filter(|r| r.len() <= 32 && r.chars().all(|c| c.is_ascii_alphanumeric()));
    if let Some((seq, _, _)) = &proposal {
        if !prov
            .proposals()
            .withdraw(*seq, "made in the New agent flow")?
        {
            return post(
                home,
                ctx,
                msg,
                refused("that proposal was already answered."),
                None,
            )
            .await;
        }
    }
    if let Some(g) = &group {
        crate::envoy_group::choose(home, &card.human, &request, g)?;
    }
    prov.chosen_in_card(
        &card.human,
        &seat.agent,
        &conv,
        provider,
        model.as_deref(),
        vilago_core::Job { title, details },
        vilago_core::CardAt {
            account: card.account,
            msg: card.msg,
        },
        &request,
        row,
        room,
        kind,
    )?;
    println!(
        "vilago: {} asked for a new agent on {provider} in the Tasks app",
        card.human.0
    );
    let recorded = serde_json::json!({
        "v": 1, "kind": "agentconfig.creating", "request": request, "stage": "recorded",
    });
    post(home, ctx, msg, recorded, None).await
}

/// What a card's request came to (`agentconfig.created`, #804): the agent
/// and the name it is shown by, or why not.
fn created_json(
    request: &str,
    outcome: std::result::Result<(&vilago_core::AgentId, &str), &str>,
) -> serde_json::Value {
    match outcome {
        Ok((agent, name)) => serde_json::json!({
            "v": 1, "kind": "agentconfig.created", "request": request, "ok": true,
            "agent": agent.0, "name": name,
        }),
        Err(why) => serde_json::json!({
            "v": 1, "kind": "agentconfig.created", "request": request, "ok": false, "reason": why,
        }),
    }
}

/// **Tell the card a new agent was asked from that `stage` is done or under
/// way** (#804): "provider" when its provider answered, "account" when its
/// account is being set up, "hello" when it is made and about to say hello.
/// Nothing for an agent an agent proposed. Best effort: the agent is made
/// whether or not the card hears.
pub(crate) async fn tell_creating(
    home: &Path,
    accounts: &impl crate::accounts::ContextOf,
    req: &vilago_core::Pending,
    stage: &str,
) {
    let (Some(card), Some(request)) = (req.card, req.request.as_deref()) else {
        return;
    };
    let Some(ctx) = accounts.context_of(card.account) else {
        return;
    };
    let told = serde_json::json!({
        "v": 1, "kind": "agentconfig.creating", "request": request, "stage": stage,
    });
    if let Err(e) = post(home, &ctx, MsgId::new(card.msg), told, None).await {
        eprintln!("vilago: the Tasks card was not told {stage}: {e:#}");
    }
}

/// **Tell the card what came of it** (#804): made, once the agent has said
/// hello, or not, and why.
pub(crate) async fn tell_created(
    home: &Path,
    accounts: &impl crate::accounts::ContextOf,
    st: &State,
    req: &vilago_core::Pending,
    outcome: std::result::Result<&vilago_core::AgentId, &str>,
) {
    let (Some(card), Some(request)) = (req.card, req.request.as_deref()) else {
        return;
    };
    let Some(ctx) = accounts.context_of(card.account) else {
        return;
    };
    let told = match outcome {
        Ok(agent) => created_json(request, Ok((agent, &st.registry.shown(agent)))),
        Err(why) => created_json(request, Err(why)),
    };
    if let Err(e) = post(home, &ctx, MsgId::new(card.msg), told, None).await {
        eprintln!("vilago: the Tasks card was not told what came of its new agent: {e:#}");
    }
}

/// **A seat card's `agentconfig.*` updates** (#802): what `work::on_card_tap`
/// read from the Tasks app in a person's one-to-one with `seat`'s agent,
/// answered by [`answer`] under the per-person lock, once the board's own
/// lock is let go. Only while the card is still in that person's one-to-one:
/// anything else is logged.
pub(crate) async fn on_seat_updates(
    at: Here<'_>,
    account: u32,
    msg: u32,
    seat: &InstanceKey,
    items: &[serde_json::Value],
) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let ours: Vec<serde_json::Value> = items
        .iter()
        .filter(|it| {
            it["payload"]["kind"]
                .as_str()
                .is_some_and(|k| k.starts_with("agentconfig."))
        })
        .cloned()
        .collect();
    if ours.is_empty() {
        return Ok(());
    }
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let _one = person_locks(home)
        .lock(format!("{}|{}", home.display(), seat.human.0))
        .await;
    let theirs =
        crate::keycard::still_their_one_to_one(&ctx, st, MsgId::new(msg), &seat.human).await?;
    let card = Card {
        human: seat.human.clone(),
        account,
        msg,
        version: vilago_board::name().to_string(),
    };
    answer(
        Here::new(home, accounts, st),
        &ctx,
        &card,
        seat,
        theirs,
        &ours,
    )
    .await;
    Ok(())
}

/// **The seat cards there are** (#802): each board card in a person's
/// one-to-one with one of their agents, with that agent. A group's card is
/// nobody's seat and is not listed.
fn seat_cards(home: &Path, st: &State) -> Vec<(u32, u32, InstanceKey)> {
    crate::board::cards(home)
        .load()
        .by_conv
        .iter()
        .filter_map(|(slug, c)| {
            let conv = crate::board::conv_of(&st.registry, slug, c);
            let seat = crate::board::seat_view(home, &st.registry, &conv)?;
            Some((c.account, c.msg, seat.agent))
        })
        .collect()
}

/// **Tell the card a change chosen in it settled**, from `apply_pending_edits`
/// once `record_edit` has settled it: the setting it now runs on, or why it
/// was not written. Best effort: the change stands whether or not the card
/// hears of it. The live card's fresh facts follow on the same tick
/// (`refresh_agent_cards`).
pub(crate) async fn tell_the_card(
    home: &Path,
    accounts: &Accounts,
    st: &State,
    req: &vilago_core::edits::Pending,
    outcome: &std::result::Result<(), String>,
) {
    let Some((account, msg)) = req.card else {
        return;
    };
    let Some(ctx) = accounts.get_account(account) else {
        return;
    };
    let key = InstanceKey::new(&req.human.0, &req.asked_by.0);
    // **A save from the Soul screen is told as one** (#662): `soul_saved`,
    // which is what that screen waits for, not a setting's `result`.
    if req.changes.fields() == ["soul"] {
        let told = outcome.as_ref().map(|_| ()).map_err(String::as_str);
        if let Err(e) = tell_the_soul(home, &ctx, MsgId::new(msg), &key, told).await {
            eprintln!("vilago: an Agent Config card was not told its soul was saved: {e:#}");
        }
        return;
    }
    // **And a save from the Job page as one** (#802): `job_saved`.
    if req.changes.is_job() {
        let told = outcome.as_ref().map(|_| ()).map_err(String::as_str);
        if let Err(e) = tell_the_job(home, &ctx, MsgId::new(msg), &key, told).await {
            eprintln!("vilago: a card was not told its job was saved: {e:#}");
        }
        return;
    }
    let now = crate::providers::load_config(home).and_then(|cfg| setting_of(home, &cfg, st, &key));
    let result = match (outcome, &now) {
        (Ok(()), Ok(s)) => result_json(&req.asked_by.0, Ok(s)),
        (Err(why), _) => result_json(&req.asked_by.0, Err(why)),
        (Ok(()), Err(e)) => result_json(
            &req.asked_by.0,
            Err(&format!(
                "it was changed, and then could not be read: {e:#}"
            )),
        ),
    };
    if let Err(e) = post(home, &ctx, MsgId::new(msg), result, None).await {
        eprintln!("vilago: an Agent Config card was not told its result: {e:#}");
    }
}

/// **The Agent Config card, run for real**: offline dc-core accounts carry the
/// card to Yuki, a local server stands in for the providers, and the housekeeping
/// tick's steps are called as the tick calls them.
#[cfg(test)]
mod end_to_end {
    use super::*;
    use crate::hermetic::Install;
    use crate::keys::learn_keys;
    use crate::prompt::DEFAULT_SOUL;
    use crate::questions::apply_until_settled;
    use crate::questions::ask_questions;
    use crate::state::save_state;
    use crate::state::Assignment;
    use crate::turn::remember_provider;
    use deltachat::chat;
    use deltachat::chat::ChatId;
    use std::sync::{Arc, Mutex};
    use vilago_core::EventKind;
    use vilago_core::Timeline;
    use vilago_core::{AgentId, HumanId, TurnId};
    use vilago_tools::Outcome;
    use vilago_tools::Registry;
    use vilago_tools::Requester;

    const KEY: &str = "sk-agentcard-test";

    /// What the stand-in provider lists: an Anthropic model; two with effort
    /// levels; one naming none; and one it refuses to generate with.
    /// **`plain/m` carries OpenRouter prices, as dollars per token in strings.**
    /// `"0.0000015"` a token is $1.50 a million. A fraction in the payload is
    /// what went out unsigned and was dropped (#1663), so the stand-in must
    /// have one for the tests below to catch a regression.
    const LIST: &str = r#"{"data":[
        {"id":"anthropic/claude-x","name":"Claude X"},
        {"id":"z-ai/glm","name":"GLM","reasoning":{"supported_efforts":["low","high"]}},
        {"id":"deep/m","name":"Deep","reasoning":{"supported_efforts":["low","high","max"]}},
        {"id":"plain/m","pricing":{"prompt":"0.0000015","completion":"0.0000045"}},
        {"id":"refuses/m"},
        {"id":"low/m","reasoning":{"supported_efforts":["low"]}}]}"#;

    /// **A stand-in OpenAI-compatible provider**: `GET …/models` answers
    /// [`LIST`], and a generation answers "OK" -- except with `refuses/m`,
    /// which it refuses as a provider refuses a model it does not serve.
    /// Anything without the key is refused. Returns its address, and the
    /// model of every generation it was asked for.
    fn a_provider() -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead as _, Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let generated = Arc::new(Mutex::new(Vec::new()));
        let g = generated.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                let _ = r.read_line(&mut first);
                let (mut len, mut keyed) = (0usize, false);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_ascii_lowercase();
                    if t.is_empty() {
                        break;
                    }
                    if let Some(v) = t.strip_prefix("content-length: ") {
                        len = v.parse().unwrap_or(0);
                    }
                    keyed |= t == format!("authorization: bearer {}", KEY.to_ascii_lowercase());
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                let (status, kind, text) = if !keyed {
                    (
                        "401 Unauthorized",
                        "application/json",
                        r#"{"error":{"message":"no key"}}"#.to_string(),
                    )
                } else if first.starts_with("GET ") && first.contains("/models") {
                    ("200 OK", "application/json", LIST.to_string())
                } else {
                    let model = serde_json::from_slice::<serde_json::Value>(&body)
                        .ok()
                        .and_then(|v| v["model"].as_str().map(str::to_string))
                        .unwrap_or_default();
                    g.lock().unwrap().push(model.clone());
                    if model == "refuses/m" {
                        (
                            "400 Bad Request",
                            "application/json",
                            r#"{"error":{"message":"refuses/m is not a valid model ID","code":400}}"#
                                .to_string(),
                        )
                    } else {
                        (
                            "200 OK",
                            "text/event-stream",
                            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n"
                                .to_string(),
                        )
                    }
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        (base, generated)
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    /// **A home where Yuki has j1 and j2, and Sam has s1**, all on the
    /// install's `router` -- an OpenRouter address, by its path -- beside the
    /// install's `plain`, both at the stand-in; Sam has a provider of his own
    /// as well. `extra` is appended to `config.toml`.
    async fn a_home(tag: &str, extra: &str) -> (Install, Arc<Mutex<Vec<String>>>) {
        let (base, generated) = a_provider();
        let mut i = Install::new(tag, &[("yuki", &["j1", "j2"]), ("sam", &["s1"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            format!(
                "[providers.router]\nkind = \"openai-compatible\"\n\
                 base_url = \"{base}/openrouter/api/v1\"\napi_key = \"{KEY}\"\nmodel = \"z-ai/glm\"\n\n\
                 [providers.plain]\nkind = \"openai-compatible\"\n\
                 base_url = \"{base}/v1\"\napi_key = \"{KEY}\"\nmodel = \"plain/m\"\n\n{extra}"
            ),
        )
        .unwrap();
        let sams = config::Config::person_dir(&i.home, "sam");
        std::fs::create_dir_all(&sams).unwrap();
        std::fs::write(
            sams.join("providers.toml"),
            format!(
                "[providers.sams-own]\nkind = \"openai-compatible\"\n\
                 base_url = \"{base}/v1\"\napi_key = \"{KEY}\"\nmodel = \"plain/m\"\n"
            ),
        )
        .unwrap();
        for (h, a) in [("yuki", "j1"), ("yuki", "j2"), ("sam", "s1")] {
            remember_provider(
                &mut i.st,
                &InstanceKey::new(h, a),
                Assignment {
                    provider: "router".into(),
                    model: None,
                },
            );
        }
        save_state(&i.home, &i.st).unwrap();
        (i, generated)
    }

    /// **`person`'s Tasks card in their one-to-one with `through`** (#803):
    /// the seat card the Agent Config card's handling now answers, sent if
    /// the chat has none, and posted its agent facts as the tick posts them.
    /// `_start` is what an Agent Config card opened on; a seat card's facts
    /// have none.
    async fn asked(i: &Install, person: &str, through: &str, _start: Option<&str>) -> Card {
        let key = InstanceKey::new(person, through);
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &key, &[])
            .await
            .unwrap();
        refresh_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        seat_card_of(i, person, through)
    }

    /// The seat card recorded for `person`'s one-to-one with `through`.
    fn seat_card_of(i: &Install, person: &str, through: &str) -> Card {
        let key = InstanceKey::new(person, through);
        let slug =
            crate::board::card_conv(&i.st.registry, &seat_of(&i.st.registry, &key).unwrap()).slug();
        let c = crate::board::cards(&i.home).load().by_conv[&slug].clone();
        Card {
            human: HumanId(person.into()),
            account: c.account,
            msg: c.msg,
            version: vilago_board::name().to_string(),
        }
    }

    /// **An update from the person arriving at the agent's copy of the
    /// card**, written where dc-core's `receive_status_update` writes it, and
    /// handled as a seat card's taps are (#803): read once by `on_card_tap`,
    /// which hands the `agentconfig.*` ones to [`answer`]. Not sent through
    /// dc-core: the offline tier cannot turn a status update into mail
    /// (keycard's `arrives` says where that stops).
    async fn sends(i: &Install, card: &Card, payload: serde_json::Value) {
        arrives(i, card, payload).await;
        crate::work::on_card_tap(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            card.account,
            MsgId::new(card.msg),
            crate::board::applying(&i.home),
        )
        .await
        .unwrap();
        i.deliver().await;
    }

    /// The update written where dc-core writes it, and not yet handled.
    async fn arrives(i: &Install, card: &Card, payload: serde_json::Value) {
        i.accounts[&card.account]
            .sql()
            .execute(
                "INSERT INTO msgs_status_updates (msg_id, update_item, uid) VALUES (?, ?, NULL)",
                (
                    MsgId::new(card.msg),
                    serde_json::json!({ "payload": payload }).to_string(),
                ),
            )
            .await
            .unwrap();
    }

    /// Every update on the agent's copy of the card: the harness's posts are
    /// queued like the person's and never flushed here either.
    async fn updates(i: &Install, card: &Card) -> Vec<serde_json::Value> {
        let raw = i.accounts[&card.account]
            .get_webxdc_status_updates(
                MsgId::new(card.msg),
                deltachat::webxdc::StatusUpdateSerial::new(0),
            )
            .await
            .unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    /// The payloads of `kind` the card holds, oldest first.
    async fn posted(i: &Install, card: &Card, kind: &str) -> Vec<serde_json::Value> {
        updates(i, card)
            .await
            .into_iter()
            .map(|u| crate::cards::unsigned(u["payload"].clone()))
            .filter(|p| p["kind"] == kind)
            .collect()
    }

    fn ask_models(provider: &str) -> serde_json::Value {
        serde_json::json!({"v": 1, "kind": "agentconfig.ask_models", "provider": provider})
    }

    fn apply(agent: &str, was: serde_json::Value, to: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"v": 1, "kind": "agentconfig.apply", "agent": agent, "was": was, "to": to})
    }

    fn set(provider: &str, model: Option<&str>, effort: Option<&str>) -> serde_json::Value {
        serde_json::json!({"provider": provider, "model": model, "effort": effort})
    }

    /// The setting as the harness reads it now.
    fn setting(i: &Install, agent: &str) -> Setting {
        let cfg = crate::providers::load_config(&i.home).unwrap();
        setting_of(&i.home, &cfg, &i.st, &InstanceKey::new("yuki", agent)).unwrap()
    }

    /// The housekeeping tick's two steps for a change, in its order.
    async fn tick(i: &mut Install) {
        let mut st = i.st.clone();
        apply_until_settled(&i.home, i.agents_manager(), &mut st).await;
        i.st = st;
        refresh_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
    }

    fn pending(i: &Install) -> Vec<vilago_core::edits::Pending> {
        vilago_core::Edits::open(&i.home)
            .unwrap()
            .pending()
            .unwrap()
    }

    /// #2221 part F2's review, MUST 1: **the card's own ask for its facts is
    /// answered at once**, a second after the tick posted them, where the
    /// tick's own would wait its minute.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_ask_for_the_facts_is_answered_at_once() {
        let (i, _) = a_home("ac-ask-now", "").await;
        *crate::cards::snapshot_every(&i.home).lock().unwrap() =
            Some(std::time::Duration::from_secs(60));
        let card = asked(&i, "yuki", "j1", None).await;
        assert_eq!(posted(&i, &card, "agentconfig.facts").await.len(), 1);
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        sends(&i, &card, golden()["ask_facts"].clone()).await;
        assert_eq!(
            posted(&i, &card, "agentconfig.facts").await.len(),
            2,
            "answered at once"
        );
    }

    /// **A seat card is posted the person's agents and the providers they may
    /// use, and nobody else's** (#803): Yuki's card in his one-to-one with j1,
    /// and Sam's with s1 with Sam's own provider on it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_seat_card_has_only_the_persons_agents_and_providers() {
        let (i, _) = a_home("ac-sent", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        assert_eq!(card.account, i.agent("j1").0.account, "j1's own Tasks card");
        let dm = i.one_to_one("yuki", "j1").await;
        assert_eq!(
            files_in(&i, "yuki", dm).await,
            ["tasks.xdc"],
            "the Tasks card, and no Agent Config card"
        );

        let facts = posted(&i, &card, "agentconfig.facts").await;
        assert_eq!(facts.len(), 1, "{facts:?}");
        // The tick finds the facts it would post already there.
        refresh_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert_eq!(posted(&i, &card, "agentconfig.facts").await.len(), 1);
        let f = &facts[0];
        assert_eq!(
            (f["live"].clone(), f["start"].clone(), f["seat"].clone()),
            (true.into(), serde_json::Value::Null, "j1".into())
        );
        let agents: Vec<(&str, &str, &str)> = f["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a["agent"].as_str().unwrap(),
                    a["provider"].as_str().unwrap(),
                    a["model"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            agents,
            [("j1", "router", "z-ai/glm"), ("j2", "router", "z-ai/glm")]
        );
        let providers: Vec<(&str, &str, &str)> = f["providers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                (
                    p["name"].as_str().unwrap(),
                    p["whose"].as_str().unwrap(),
                    p["kind"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            providers,
            [
                ("plain", "install", "openai-compatible"),
                ("router", "install", "openai-compatible")
            ],
            "not Sam's own"
        );
        // The shape is the golden example's, key for key.
        let ex = &golden()["facts_seat"];
        let keys = |v: &serde_json::Value| -> std::collections::BTreeSet<String> {
            v.as_object().unwrap().keys().cloned().collect()
        };
        assert_eq!(keys(f), keys(ex));
        assert_eq!(keys(&f["agents"][0]), keys(&ex["agents"][0]));
        assert_eq!(keys(&f["providers"][0]), keys(&ex["providers"][0]));

        let sams = asked(&i, "sam", "s1", None).await;
        let f = &posted(&i, &sams, "agentconfig.facts").await[0];
        let theirs: Vec<(&str, &str)> = f["providers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["name"].as_str().unwrap(), p["whose"].as_str().unwrap()))
            .collect();
        assert!(theirs.contains(&("sams-own", "yours")), "{theirs:?}");
        assert_eq!(f["agents"].as_array().unwrap().len(), 1, "only s1");
    }

    /// **An Agent Config card already in a chat** (#803): sent into `chat`
    /// on `agent`'s account and recorded in the Agent Config store as
    /// `person`'s, as one was before the Tasks app took its place. The crate
    /// that built its `.xdc` is gone, so the app is a stand-in: the store's
    /// record is what the harness reads.
    async fn an_old_card(i: &Install, person: &str, agent: &str, chat: ChatId) -> Card {
        let (inst, ctx) = i.agent(agent);
        let xdc = vilago_core::xdc::build(&[
            ("index.html", b"<p>the Agent Config card</p>".as_slice()),
            (
                "manifest.toml",
                b"name = \"Agent Config v0.09\"\n".as_slice(),
            ),
        ]);
        let mut m = Message::new(deltachat::message::Viewtype::Webxdc);
        m.set_file_from_bytes(&ctx, "agent-config.xdc", &xdc)
            .unwrap();
        let id = chat::send_msg(&ctx, chat, &mut m).await.unwrap();
        let store = AgentCards::open(&i.home).unwrap();
        let r = store
            .request(
                &HumanId(person.into()),
                &AgentId(agent.into()),
                &ConvId(format!("d:{agent}")),
                &TurnId::generated("t"),
                None,
            )
            .unwrap();
        store.sent(r, inst.account, id.to_u32(), "0.09").unwrap();
        store.card(inst.account, id.to_u32()).unwrap().unwrap()
    }

    fn add_picture_key(i: &Install, person: &HumanId, kind: &str) -> String {
        let k = vilago_core::keycards::provider_kind(kind).unwrap();
        let name = k.name_for(person);
        let path = i.home.join(crate::providers::key_file(person, &name));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, KEY).unwrap();
        crate::providers::ChatProviders::open(&i.home)
            .add(
                person,
                &name,
                crate::providers::Added {
                    kind: "openai-compatible".into(),
                    base_url: k.base_url.into(),
                    model: k.model.into(),
                    backend: None,
                    keyless: false,
                    context: None,
                },
                1,
            )
            .unwrap();
        name
    }

    /// Use the real image tool and both call startup paths with a local
    /// provider. Read the next Setup facts from disk after each reply (#2261).
    mod openai_key_health {
        use super::*;
        use std::time::Duration;
        use vilago_core::Calls;

        #[derive(Clone, Copy, Debug)]
        enum Via {
            Picture,
            Live,
            Voice,
        }

        impl Via {
            fn path(self) -> &'static str {
                match self {
                    Self::Picture => "/images/generations",
                    Self::Live => "/live/sessions",
                    Self::Voice => "/realtime/calls",
                }
            }
        }

        // Each request must use the intended endpoint and key. Never leave
        // the listener waiting if the client fails before reaching it.
        async fn answer(listener: &tokio::net::TcpListener, via: Via, status: u16, body: String) {
            use http_body_util::{BodyExt as _, Full};
            use hyper::service::service_fn;
            let (stream, _) = listener.accept().await.unwrap();
            let svc = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                let body = body.clone();
                async move {
                    assert_eq!(req.uri().path(), via.path());
                    assert!(req.headers()["authorization"] == format!("Bearer {KEY}"));
                    req.into_body().collect().await.unwrap();
                    Ok::<_, std::convert::Infallible>(
                        hyper::Response::builder()
                            .status(status)
                            .body(Full::new(bytes::Bytes::from(body)))
                            .unwrap(),
                    )
                }
            });
            hyper::server::conn::http1::Builder::new()
                .keep_alive(false)
                .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                .await
                .unwrap();
        }

        async fn check(via: Via) {
            let i = Install::new("key-health", &[("p1", &["j1"]), ("p2", &["j2"])]).await;
            let cfg: config::Config = toml::from_str("[providers]\n").unwrap();
            let person = HumanId("p1".into());
            let other = HumanId("p2".into());
            let name = add_picture_key(&i, &person, "openai");
            add_picture_key(&i, &other, "openai");
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let store = crate::providers::ChatProviders::open(&i.home);
            let mut provider = store.of(&person).unwrap().remove(&name).unwrap();
            provider.base_url = format!("http://{}", listener.local_addr().unwrap());
            if matches!(via, Via::Voice) {
                provider.backend = Some("openai-realtime".into());
            }
            store.replace(&person, &name, provider, 2).unwrap();
            crate::health::checked(&i.home, crate::health::Whose::Person(&person), &name, 2);
            let works = |who: &HumanId| {
                let facts = facts_for(&i.home, &cfg, &i.st, who, None).unwrap();
                assert!(!facts.to_string().contains(KEY));
                assert_eq!(facts["keys"][0]["kind"], "openai");
                facts["keys"][0]["works"].clone()
            };
            assert_eq!(works(&person), true);
            let success = match via {
                Via::Picture => r#"{"data":[{"b64_json":"iVBORw0KGgo="}]}"#,
                // The provider accepts the session. A local phone connection
                // need not succeed for the provider to have accepted the key.
                Via::Live => r#"{"transport":{"sdp":"v=0\r\n"}}"#,
                Via::Voice => "v=0\r\n",
            };
            let revoked = format!(r#"{{"error":{{"message":"Incorrect key {KEY}"}}}}"#);
            let quota = format!(r#"{{"error":{{"type":"insufficient_quota","message":"{KEY}"}}}}"#);
            let rate = r#"{"error":{"code":"rate_limit_exceeded","message":"Try later"}}"#;
            let exhausted = r#"{"error":{"code":"insufficient_quota"}}"#;
            for (status, body, expected) in [
                (429, rate, true),
                (401, revoked.as_str(), false),
                (500, "unavailable", false),
                (429, rate, false),
                (200, success, true),
                (429, quota.as_str(), false),
                (200, success, true),
                (429, exhausted, false),
                (200, success, true),
                (
                    429,
                    r#"{"error":{"message":"You have no credits remaining."}}"#,
                    false,
                ),
                (200, success, true),
            ] {
                let request = async {
                    if matches!(via, Via::Picture) {
                        let seat = i.st.registry.seat_of(&i.agent("j1").0.key()).unwrap();
                        let mut ctx = i.tool_ctx("j1", Requester::Owner, &seat, Some(&cfg));
                        // Loopback normally selects the chat wire by hostname.
                        ctx.images = ctx
                            .images
                            .take()
                            .map(|c| c.speaking(vilago_core::imagegen::Wire::OpenaiImages));
                        let result = tokio::task::spawn_blocking(move || {
                            Registry::standard().call(
                                &ctx,
                                "generate_image",
                                &serde_json::json!({"prompt":"a cloud"}),
                            )
                        })
                        .await
                        .unwrap();
                        assert!(!result.text().contains(KEY));
                        if status == 200 {
                            assert!(result.text().contains(".png"));
                        }
                    } else {
                        let vendor = crate::calls::call_vendor(&cfg, &i.home, &person).unwrap();
                        let ringing = vilago_core::Ringing {
                            agent: "j1".into(),
                            offer: String::new(),
                            ice: vec![],
                            instructions: String::new(),
                            digest: None,
                            seed: vec![],
                            opening: None,
                            outgoing: false,
                            limit: None,
                        };
                        let call = vendor.take(ringing, Arc::new(vilago_core::NoTools)).await;
                        if status != 200 {
                            let err = call.err().expect("session refused");
                            assert!(!format!("{err:#}").contains(KEY));
                        }
                    }
                };
                tokio::time::timeout(Duration::from_secs(15), async {
                    let serve = async {
                        // A 403 on Live hands the same key to voice-only
                        // Realtime. Only that second response is conclusive.
                        let endpoint = if matches!(via, Via::Live) && body == exhausted {
                            answer(&listener, via, 403, String::new()).await;
                            Via::Voice
                        } else {
                            via
                        };
                        answer(&listener, endpoint, status, body.to_string()).await;
                    };
                    tokio::join!(serve, request);
                })
                .await
                .expect("the local provider answered in time");
                assert_eq!(works(&person), expected, "{via:?} HTTP {status}");
                assert!(works(&other).is_null());
                let record = std::fs::read_to_string(i.home.join("provider-health.json")).unwrap();
                assert!(!record.contains(KEY));
                assert!(!record.contains("p2"));
            }

            // The person still has a saved entry. If its file cannot be
            // read, a call on the install's fallback must leave it alone.
            if matches!(via, Via::Live) {
                let before = crate::health::Health::load(&i.home);
                std::fs::remove_file(i.home.join(crate::providers::key_file(&person, &name)))
                    .unwrap();
                std::fs::write(i.home.join("fallback"), "install-key").unwrap();
                let cfg: config::Config =
                    toml::from_str("[providers]\n[realtime]\napi_key_file = 'fallback'\n").unwrap();
                let (_, key, _, _) = crate::calls::can_take_a_call(&cfg, &i.home, &person).unwrap();
                assert_eq!(key.secret(), &vilago_core::Secret::from("install-key"));
                key.refused(401, "").unwrap();
                assert_eq!(crate::health::Health::load(&i.home), before);
            }
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_picture_updates_only_its_own_key() {
            check(Via::Picture).await;
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_live_session_updates_only_its_own_key() {
            check(Via::Live).await;
        }

        #[tokio::test(flavor = "multi_thread")]
        async fn a_voice_session_updates_only_its_own_key() {
            check(Via::Voice).await;
        }
    }

    fn picture_wire(i: &Install, person: &HumanId) -> vilago_core::imagegen::Wire {
        crate::providers::image_client_from_chat(&i.home, person)
            .unwrap()
            .unwrap()
            .wire()
    }

    async fn choose_pictures(i: &Install, card: &Card, kind: &str) {
        sends(
            i,
            card,
            serde_json::json!({"v":1, "kind":"agentconfig.prefs", "pictures_from":kind}),
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn picture_choice_defaults_to_openrouter() {
        use vilago_core::imagegen::Wire;
        let (i, _) = a_home("ac-pic-default", "").await;
        add_picture_key(&i, &yuki(), "openai");
        add_picture_key(&i, &yuki(), "openrouter");
        assert_eq!(picture_wire(&i, &yuki()), Wire::Chat);
        let card = asked(&i, "yuki", "j1", None).await;
        let facts = posted(&i, &card, "agentconfig.facts").await.pop().unwrap();
        assert_eq!(facts["pictures_from"], "openrouter");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn picture_choice_hidden_with_one_key_and_stale_taps_ignored() {
        let (i, _) = a_home("ac-pic-one", "").await;
        add_picture_key(&i, &yuki(), "openai");
        let card = asked(&i, "yuki", "j1", None).await;
        let facts = posted(&i, &card, "agentconfig.facts").await.pop().unwrap();
        assert_eq!(facts.get("pictures_from"), Some(&serde_json::Value::Null));
        choose_pictures(&i, &card, "openai").await;
        add_picture_key(&i, &yuki(), "openrouter");
        assert_eq!(picture_wire(&i, &yuki()), vilago_core::imagegen::Wire::Chat);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn picture_choice_switches_both_ways_independently_of_model_filters() {
        use vilago_core::imagegen::Wire;
        let (i, _) = a_home("ac-pic-switch", "").await;
        add_picture_key(&i, &yuki(), "openrouter");
        add_picture_key(&i, &yuki(), "openai");
        let card = asked(&i, "yuki", "j1", None).await;
        choose_pictures(&i, &card, "openai").await;
        assert_eq!(picture_wire(&i, &yuki()), Wire::OpenaiImages);
        let first = posted(&i, &card, "agentconfig.facts").await.pop().unwrap();
        assert!(first["prefs"].is_null());
        let prefs = golden()["prefs"]["prefs"].clone();
        sends(
            &i,
            &card,
            serde_json::json!({"v":1, "kind":"agentconfig.prefs","prefs":prefs}),
        )
        .await;
        choose_pictures(&i, &card, "bogus").await;
        let next = asked(&i, "yuki", "j2", None).await;
        let facts = posted(&i, &next, "agentconfig.facts").await.pop().unwrap();
        assert_eq!(facts["pictures_from"], "openai");
        assert_eq!(facts["prefs"], prefs);
        choose_pictures(&i, &next, "openrouter").await;
        assert_eq!(picture_wire(&i, &yuki()), Wire::Chat);
        let last = posted(&i, &next, "agentconfig.facts").await.pop().unwrap();
        assert_eq!(last["pictures_from"], "openrouter");
        assert_eq!(last["prefs"], prefs);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn picture_choice_falls_back_when_the_chosen_key_is_removed() {
        use vilago_core::imagegen::Wire;
        let (i, _) = a_home("ac-pic-fallback", "").await;
        let router = add_picture_key(&i, &yuki(), "openrouter");
        let openai = add_picture_key(&i, &yuki(), "openai");
        let card = asked(&i, "yuki", "j1", None).await;
        choose_pictures(&i, &card, "openrouter").await;
        let path = i.home.join(crate::providers::key_file(&yuki(), &router));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(picture_wire(&i, &yuki()), Wire::OpenaiImages);
        std::fs::write(&path, KEY).unwrap();
        choose_pictures(&i, &card, "openai").await;
        assert_eq!(picture_wire(&i, &yuki()), Wire::OpenaiImages);
        crate::providers::ChatProviders::open(&i.home)
            .remove(&yuki(), &openai, 2)
            .unwrap();
        assert_eq!(picture_wire(&i, &yuki()), Wire::Chat);
        let card = asked(&i, "yuki", "j1", None).await;
        assert!(
            posted(&i, &card, "agentconfig.facts").await.last().unwrap()["pictures_from"].is_null()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn picture_choice_follows_the_agents_person_even_in_a_group() {
        use vilago_core::imagegen::Wire;
        let (i, _) = a_home(
            "ac-pic-group",
            "[images]\napi_key_file = \"install-test-key\"\n",
        )
        .await;
        std::fs::write(i.home.join("install-test-key"), KEY).unwrap();
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let sam = HumanId("sam".into());
        for person in [&yuki(), &sam] {
            add_picture_key(&i, person, "openrouter");
            add_picture_key(&i, person, "openai");
        }
        let card = asked(&i, "yuki", "j1", None).await;
        choose_pictures(&i, &card, "openai").await;
        let other = Requester::Other {
            address: crate::hermetic::address("sam"),
            party: None,
        };
        let group = vilago_core::ConvId("g:art".into());
        assert_eq!(
            i.tool_ctx("j2", other, &group, Some(&cfg))
                .images
                .unwrap()
                .wire(),
            Wire::OpenaiImages
        );
        assert_eq!(picture_wire(&i, &sam), Wire::Chat);
        let lines = crate::providers::own_key_lines(&i.home);
        assert!(lines
            .iter()
            .any(|l| l.contains("pictures for yuki's agents: their own key, openai-yuki")));
        assert!(lines
            .iter()
            .any(|l| l.contains("pictures for sam's agents: their own key, openrouter-sam")));
        let card = asked(&i, "sam", "s1", None).await;
        assert_eq!(
            posted(&i, &card, "agentconfig.facts").await.last().unwrap()["pictures_from"],
            "openrouter"
        );
    }

    /// **Setup is told which of its key rows' keys the person saved**
    /// (#2250): OpenAI's too, which runs no agent and so is never one of
    /// `providers`. By kind, with the name it is kept as, when it was added
    /// and whether it works -- never the key, and never another person's. A
    /// key whose file is gone doesn't work, and a removed one isn't there.
    #[tokio::test(flavor = "multi_thread")]
    async fn setup_is_told_which_keys_are_saved_and_never_a_key() {
        let (i, _) = a_home("ac-keys", "").await;
        let sam = HumanId("sam".into());
        let openai = add_picture_key(&i, &yuki(), "openai");
        add_picture_key(&i, &sam, "openrouter");
        let card = asked(&i, "yuki", "j1", None).await;
        let f = posted(&i, &card, "agentconfig.facts").await.pop().unwrap();
        assert_eq!(
            f["keys"],
            serde_json::json!([{"kind": "openai", "name": "openai-yuki", "added_at": 1, "works": null, "calls": "live"}]),
            "Yuki's OpenAI key, and not Sam's OpenRouter"
        );
        assert!(!f.to_string().contains(KEY), "never the key");
        assert!(
            f["providers"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p["name"] != "openai-yuki"),
            "still not a provider to run on"
        );
        let names = |v: &serde_json::Value| -> std::collections::BTreeSet<String> {
            v.as_object().unwrap().keys().cloned().collect()
        };
        assert_eq!(
            names(&f["keys"][0]),
            names(&golden()["facts_seat"]["keys"][0])
        );
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let saved =
            |who: &HumanId| facts_for(&i.home, &cfg, &i.st, who, None).unwrap()["keys"].clone();
        // A passed check says it works...
        crate::health::checked(&i.home, crate::health::Whose::Person(&yuki()), &openai, 2);
        assert_eq!(saved(&yuki())[0]["works"], true);
        let store = crate::providers::ChatProviders::open(&i.home);
        let mut voice = store.of(&yuki()).unwrap().remove(&openai).unwrap();
        voice.backend = Some("openai-realtime".into());
        store.replace(&yuki(), &openai, voice, 2).unwrap();
        assert_eq!(saved(&yuki())[0]["calls"], "voice");
        // ...and a key whose file is gone doesn't.
        std::fs::remove_file(i.home.join(crate::providers::key_file(&yuki(), &openai))).unwrap();
        assert_eq!(saved(&yuki())[0]["works"], false);
        // Removed, it isn't there.
        crate::providers::ChatProviders::open(&i.home)
            .remove(&yuki(), &openai, 3)
            .unwrap();
        assert_eq!(saved(&yuki()), serde_json::json!([]));
        // Sam's is on Sam's own facts.
        assert_eq!(
            saved(&sam),
            serde_json::json!([{"kind": "openrouter", "name": "openrouter-sam", "added_at": 1, "works": null}])
        );
    }

    /// **A person's model-step choices are kept, and the next facts carry
    /// them** (#625): to this card and to a new one. Choices the card would
    /// never send are not kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_model_steps_choices_are_kept_for_the_next_card() {
        let (i, _) = a_home("ac-prefs", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let first = posted(&i, &card, "agentconfig.facts").await;
        assert_eq!(first[0]["prefs"], serde_json::Value::Null, "none yet");
        let prefs = serde_json::json!({"makers": ["deepseek", "google"], "generations": 2,
            "agent_ready": true, "newest_per_line": false, "sort": "cheap"});
        let update = |p: &serde_json::Value| serde_json::json!({"v": 1, "kind": "agentconfig.prefs", "prefs": p});
        sends(&i, &card, update(&prefs)).await;
        for (field, bad) in [
            ("makers", serde_json::json!(["<b>"])),
            ("makers", serde_json::json!("deepseek")),
            ("generations", serde_json::json!(4)),
            ("sort", serde_json::json!("price")),
            ("agent_ready", serde_json::json!("yes")),
        ] {
            let mut p = prefs.clone();
            p[field] = bad;
            p["generations"] = if field == "generations" {
                p["generations"].clone()
            } else {
                serde_json::json!(0)
            };
            sends(&i, &card, update(&p)).await;
        }
        assert!(
            posted(&i, &card, "agentconfig.result").await.is_empty(),
            "kept, not answered"
        );
        let again = asked(&i, "yuki", "j1", None).await;
        assert_eq!(again.msg, card.msg, "the same card, brought back");
        let facts = posted(&i, &again, "agentconfig.facts").await;
        assert_eq!(facts.last().unwrap()["prefs"], prefs);
    }

    /// **Each provider's facts say whether it is held, and what to fix**
    /// (#957 PR 2): `held` while a limit lasts, `refused` for credits or a
    /// model, each `null` otherwise, each with its service.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_facts_say_whether_each_provider_is_held_or_refused() {
        let (i, _) = a_home("ac-held", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let p = |f: &serde_json::Value, name: &str, key: &str| {
            f["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["name"] == name)
                .unwrap_or_else(|| panic!("{name} in {f}"))[key]
                .clone()
        };
        let first = posted(&i, &card, "agentconfig.facts").await;
        assert_eq!(
            p(first.last().unwrap(), "router", "held"),
            serde_json::Value::Null
        );
        assert_eq!(
            p(first.last().unwrap(), "router", "refused"),
            serde_json::Value::Null
        );
        let until = vilago_core::now() + 3600;
        let e = crate::holds::Entry {
            paid_by: None,
            name: "router".into(),
        };
        let r = |kind| vilago_core::Refused {
            service: vilago_core::Service::OpenRouter,
            kind,
            until: Some(until),
            raw: "x".into(),
        };
        crate::holds::record(
            &i.home,
            &e,
            Err(&r(vilago_core::Kind::NoCredits)),
            vilago_core::now(),
        );
        crate::holds::record(
            &i.home,
            &e,
            Err(&r(vilago_core::Kind::UsageLimit)),
            vilago_core::now(),
        );
        refresh_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let f = posted(&i, &card, "agentconfig.facts").await;
        let f = f.last().unwrap();
        assert_eq!(
            p(f, "router", "held"),
            serde_json::json!({"why": "limit", "until": until, "service": "OpenRouter"})
        );
        assert_eq!(
            p(f, "router", "refused"),
            serde_json::json!({"why": "credits", "model": null, "service": "OpenRouter"})
        );
    }

    /// **Each provider's facts say whether it works** (#819): `null` before
    /// anything is known, `false` once a turn was refused, and the card is
    /// posted again exactly once for the change -- not for the same outcome
    /// a second time, which is why nothing time-stamped is in the facts.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_facts_say_whether_each_provider_works() {
        use crate::health::{record, Outcome, Whose};
        let (i, _) = a_home("ac-works", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let works = |f: &serde_json::Value, name: &str| {
            f["providers"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["name"] == name)
                .unwrap_or_else(|| panic!("{name} in {f}"))["works"]
                .clone()
        };
        let first = posted(&i, &card, "agentconfig.facts").await;
        assert_eq!(
            works(first.last().unwrap(), "router"),
            serde_json::Value::Null
        );

        let refused = Outcome::Refused("401 Unauthorized".into());
        record(&i.home, Whose::Install, "router", 90, 100, &refused);
        refresh_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        let after = posted(&i, &card, "agentconfig.facts").await;
        assert_eq!(after.len(), first.len() + 1, "posted again for the change");
        assert_eq!(works(after.last().unwrap(), "router"), false);
        assert_eq!(
            works(after.last().unwrap(), "plain"),
            serde_json::Value::Null
        );

        record(&i.home, Whose::Install, "router", 190, 200, &refused);
        refresh_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        assert_eq!(
            posted(&i, &card, "agentconfig.facts").await.len(),
            after.len(),
            "the same outcome again is not a change"
        );
    }

    /// **A turn records whether its provider took the credential** (#819),
    /// through `take_turn` and not a scripted runtime: an answer from the
    /// install's `router` makes it work, and the same provider refusing the
    /// key -- a 401 from the stand-in -- makes it refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_records_whether_its_provider_works() {
        use crate::health::{Health, Whose};
        let (i, _) = a_home("ac-turn-works", "").await;
        assert_eq!(Health::load(&i.home).works(Whose::Install, "router"), None);
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, "hello j1").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(
            Health::load(&i.home).works(Whose::Install, "router"),
            Some(true)
        );

        let cfg = std::fs::read_to_string(i.home.join("config.toml")).unwrap();
        assert!(cfg.starts_with("[providers.router]"), "{cfg}");
        std::fs::write(
            i.home.join("config.toml"),
            cfg.replacen(KEY, "not-the-key", 1),
        )
        .unwrap();
        i.says("yuki", dm, "still there?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(
            Health::load(&i.home).works(Whose::Install, "router"),
            Some(false)
        );
        assert_eq!(
            Health::load(&i.home).works(Whose::Install, "plain"),
            None,
            "only the provider the turn ran on"
        );
    }

    /// A photo-like JPEG of `side`², as base64.
    fn a_picture(side: u32) -> String {
        use base64::Engine as _;
        let img = image::RgbImage::from_fn(side, side, |x, y| {
            image::Rgb([
                (x % 256) as u8,
                (y % 256) as u8,
                ((x * 7 + y * 13) % 256) as u8,
            ])
        });
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 60)
            .encode_image(&img)
            .unwrap();
        base64::engine::general_purpose::STANDARD.encode(out)
    }

    fn icon(request: &str, agent: &str, rest: serde_json::Value) -> serde_json::Value {
        let mut p = serde_json::json!({"v": 1, "kind": "agentconfig.icon", "request": request,
            "agent": agent});
        for (k, v) in rest.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    }

    /// **The icon page's Save is one update with one answer, all or
    /// nothing** (#846): a free slot is taken; the same request again is
    /// answered again and not carried out twice; a slot another agent holds
    /// refuses the whole save, so the colour sent with it is not kept; an
    /// agent not theirs and a picture never chosen are refused. The facts
    /// carry the whole icon and every taken slot.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_icon_page_saves_once_and_all_or_nothing() {
        let (i, _) = a_home("ac-icon", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let facts = posted(&i, &card, "agentconfig.facts").await;
        let last = facts.last().unwrap().clone();
        let j1 = last["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == "j1")
            .unwrap()
            .clone();
        for k in ["solid", "partner", "pattern", "effort"] {
            assert!(!j1["badge"][k].is_null(), "badge.{k}: {j1}");
        }
        assert!(j1["badge"]["picture"].is_null(), "{j1}");
        let taken: Vec<String> = last["taken"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t.as_str().unwrap().to_string())
            .collect();
        let mut free = crate::badge::space()
            .into_iter()
            .filter(|p| !taken.contains(&p.slot_name()));
        let (mine, j2s) = (free.next().unwrap(), free.next().unwrap());

        let pattern =
            |p: crate::badge::Pattern| serde_json::json!({"family": p.family, "count": p.count});
        sends(
            &i,
            &card,
            icon(
                "r1",
                "j1",
                serde_json::json!({"mode": "drawn", "pattern": pattern(mine)}),
            ),
        )
        .await;
        let saved = posted(&i, &card, "agentconfig.icon_saved").await;
        assert_eq!(saved.len(), 1, "{saved:?}");
        assert_eq!(saved[0]["ok"], true, "{saved:?}");
        assert_eq!(saved[0]["request"], "r1");
        assert_eq!(crate::badge::choices(&i.home).load()["yuki/j1"], mine);

        // Replayed: answered again, not carried out again.
        crate::badge::choices(&i.home)
            .update(|c| {
                c.remove("yuki/j1");
            })
            .unwrap();
        sends(
            &i,
            &card,
            icon(
                "r1",
                "j1",
                serde_json::json!({"mode": "drawn", "pattern": pattern(mine)}),
            ),
        )
        .await;
        let saved = posted(&i, &card, "agentconfig.icon_saved").await;
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[1]["ok"], true);
        assert!(
            !crate::badge::choices(&i.home)
                .load()
                .contains_key("yuki/j1"),
            "carried out twice"
        );

        // A slot j2 holds refuses the save, and its colour is not kept.
        crate::badge::choose_pattern(
            &i.home,
            &i.st.registry,
            &InstanceKey::new("yuki", "j2"),
            vilago_core::icons::PatternAsk::Exact(j2s),
        )
        .unwrap();
        sends(
            &i,
            &card,
            icon(
                "r2",
                "j1",
                serde_json::json!({"mode": "drawn", "pattern": pattern(j2s),
            "color": "#36a0ab"}),
            ),
        )
        .await;
        let saved = posted(&i, &card, "agentconfig.icon_saved").await;
        assert_eq!(saved[2]["ok"], false, "{saved:?}");
        assert!(
            saved[2]["reason"]
                .as_str()
                .unwrap()
                .contains("another agent's"),
            "{saved:?}"
        );
        assert!(
            crate::badge::colours(&i.home)
                .load()
                .get("yuki")
                .is_none_or(|m| m.is_empty()),
            "a refused save kept its colour"
        );

        sends(
            &i,
            &card,
            icon("r3", "s1", serde_json::json!({"mode": "drawn"})),
        )
        .await;
        sends(
            &i,
            &card,
            icon("r4", "j1", serde_json::json!({"mode": "picture"})),
        )
        .await;
        let saved = posted(&i, &card, "agentconfig.icon_saved").await;
        assert!(
            saved[3]["reason"]
                .as_str()
                .unwrap()
                .contains("not one of your agents"),
            "{saved:?}"
        );
        assert!(
            saved[4]["reason"]
                .as_str()
                .unwrap()
                .contains("choose a picture first"),
            "{saved:?}"
        );
    }

    /// **A colour the save would refuse refuses the whole save, before the
    /// pattern is written** (j3 on #861): not `#rrggbb`, or past the person's
    /// 64 colours.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_colour_leaves_the_pattern_as_it_was() {
        let (i, _) = a_home("ac-icon-colour", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let facts = posted(&i, &card, "agentconfig.facts").await;
        let taken: Vec<String> = facts.last().unwrap()["taken"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t.as_str().unwrap().to_string())
            .collect();
        let free = crate::badge::space()
            .into_iter()
            .find(|p| !taken.contains(&p.slot_name()))
            .unwrap();
        let pattern = serde_json::json!({"family": free.family, "count": free.count});
        sends(
            &i,
            &card,
            icon(
                "c1",
                "j1",
                serde_json::json!({"mode": "drawn", "pattern": pattern,
            "color": "#zz"}),
            ),
        )
        .await;
        // At the cap: 64 colours for other models.
        crate::badge::colours(&i.home)
            .update(|all| {
                let mine = all.entry("yuki".into()).or_default();
                for n in 0..MOST_COLOURS {
                    mine.insert(format!("model-{n}"), "#36a0ab".into());
                }
            })
            .unwrap();
        sends(
            &i,
            &card,
            icon(
                "c2",
                "j1",
                serde_json::json!({"mode": "drawn", "pattern": pattern,
            "color": "#36a0ab"}),
            ),
        )
        .await;
        let saved = posted(&i, &card, "agentconfig.icon_saved").await;
        assert_eq!(saved.len(), 2, "{saved:?}");
        assert!(
            saved[0]["reason"].as_str().unwrap().contains("not #rrggbb"),
            "{saved:?}"
        );
        assert!(
            saved[1]["reason"]
                .as_str()
                .unwrap()
                .contains("already has 64 colours"),
            "{saved:?}"
        );
        assert!(
            !crate::badge::choices(&i.home)
                .load()
                .contains_key("yuki/j1"),
            "a refused save wrote its pattern"
        );
    }

    /// **A picture chosen on the icon page is kept, said in the facts by its
    /// sha, and drawn from a thumbnail the card asks for** (#846).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_picture_is_saved_and_its_thumbnail_sent_when_asked() {
        let (i, _) = a_home("ac-picture", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        sends(
            &i,
            &card,
            icon(
                "p1",
                "j1",
                serde_json::json!({"mode": "picture", "jpeg": a_picture(256)}),
            ),
        )
        .await;
        let saved = posted(&i, &card, "agentconfig.icon_saved").await;
        assert_eq!(saved[0]["ok"], true, "{saved:?}");
        let pic = crate::badge::pictures(&i.home).load()["yuki/j1"].clone();
        assert!(pic.on);

        refresh_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        let facts = posted(&i, &card, "agentconfig.facts").await;
        let j1 = facts.last().unwrap()["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == "j1")
            .unwrap()
            .clone();
        assert_eq!(j1["badge"]["picture"], pic.sha.as_str(), "{j1}");

        sends(
            &i,
            &card,
            serde_json::json!({"v": 1, "kind": "agentconfig.ask_picture", "agent": "j1"}),
        )
        .await;
        let is = posted(&i, &card, "agentconfig.picture_is").await;
        assert_eq!(is.len(), 1, "{is:?}");
        assert_eq!(is[0]["sha"], pic.sha.as_str());
        use base64::Engine as _;
        let thumb = base64::engine::general_purpose::STANDARD
            .decode(is[0]["jpeg"].as_str().unwrap())
            .unwrap();
        let img = image::load_from_memory(&thumb).unwrap();
        assert_eq!(img.width(), crate::badge::THUMB_SIDE);

        // Back to drawn: the picture is kept, said as kept.
        sends(
            &i,
            &card,
            icon("p2", "j1", serde_json::json!({"mode": "drawn"})),
        )
        .await;
        assert!(!crate::badge::pictures(&i.home).load()["yuki/j1"].on);
        refresh_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        let facts = posted(&i, &card, "agentconfig.facts").await;
        let j1 = facts.last().unwrap()["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == "j1")
            .unwrap()
            .clone();
        assert!(j1["badge"]["picture"].is_null(), "{j1}");
        assert_eq!(j1["badge"]["picture_kept"], pic.sha.as_str(), "{j1}");
    }

    /// **A colour a person picks for a model is kept, and the next facts say
    /// it** (#636): the agent on that model shows it as `chosen`. Grey removes
    /// it; a model with a tier colour, a colour that is not `#rrggbb`, and a
    /// model that is not one word are not kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_picked_colour_is_kept_and_the_facts_carry_it() {
        let (i, _) = a_home("ac-colour", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let first = posted(&i, &card, "agentconfig.facts").await;
        assert_eq!(first[0]["colors"], serde_json::json!({}));
        let j1 = first[0]["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == "j1")
            .unwrap()
            .clone();
        let model = j1["model"].as_str().unwrap().to_string();
        assert_eq!(j1["badge"]["from"], "default", "{j1}");
        assert_eq!(j1["badge"]["solid"], crate::badge::STONE.solid.hex());

        let colour = |m: &str, c: serde_json::Value| serde_json::json!({"v": 1, "kind": "agentconfig.color", "model": m, "color": c});
        sends(
            &i,
            &card,
            colour(&model.to_uppercase(), serde_json::json!("#36A0AB")),
        )
        .await;
        for (m, c) in [
            ("openai/gpt-6.1-sol", serde_json::json!("#123456")),
            (model.as_str(), serde_json::json!("teal")),
            (model.as_str(), serde_json::json!(7)),
            ("two words", serde_json::json!("#123456")),
        ] {
            sends(&i, &card, colour(m, c)).await;
        }
        let kept = crate::badge::colours(&i.home).load();
        assert_eq!(
            kept.get("yuki"),
            Some(&std::collections::BTreeMap::from([(
                model.to_ascii_lowercase(),
                "#36a0ab".to_string()
            )])),
            "{kept:?}"
        );
        let again = asked(&i, "yuki", "j1", None).await;
        let facts = posted(&i, &again, "agentconfig.facts").await;
        let last = facts.last().unwrap();
        assert_eq!(last["colors"][model.to_ascii_lowercase()], "#36a0ab");
        let j1 = last["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == "j1")
            .unwrap();
        assert_eq!(j1["badge"]["from"], "chosen");
        assert_eq!(
            j1["badge"]["solid"],
            crate::badge::chosen_pair(crate::badge::Rgb::parse("#36a0ab").unwrap())
                .solid
                .hex()
        );

        sends(&i, &again, colour(&model, serde_json::Value::Null)).await;
        assert_eq!(
            crate::badge::colours(&i.home).load().get("yuki"),
            Some(&std::collections::BTreeMap::new()),
            "grey removes it"
        );
    }

    /// **At most 64 colours a person**, and a model they already coloured can
    /// still be changed at the cap (#636).
    #[test]
    fn a_person_keeps_at_most_sixty_four_colours() {
        let home = vilago_core::test_support::scratch("agentcard-colour-cap");
        let yuki = HumanId("yuki".into());
        let pick = |m: &str| serde_json::json!({"model": m, "color": "#36a0ab"});
        for n in 0..MOST_COLOURS {
            keep_colour(&home, &yuki, &pick(&format!("m/model-{n}"))).unwrap();
        }
        let refused = keep_colour(&home, &yuki, &pick("m/one-more")).unwrap_err();
        assert!(refused.contains("64"), "{refused}");
        keep_colour(
            &home,
            &yuki,
            &serde_json::json!({"model": "m/model-0", "color": "#123456"}),
        )
        .expect("a colour already kept is changed");
        assert_eq!(
            crate::badge::colours(&home).load()["yuki"].len(),
            MOST_COLOURS
        );
    }

    /// **A Claude or OpenAI model carries its tier colour in the list**
    /// (#636), and a model with none carries no `tier`.
    #[test]
    fn a_tiered_model_carries_its_colour() {
        let offer = |id: &str| crate::catalogues::Offer {
            model: crate::efforts::Listed {
                id: id.into(),
                ..Default::default()
            },
            efforts: None,
            measured: false,
        };
        assert_eq!(
            offer_json(&offer("openai/gpt-6.1-sol"))["tier"],
            crate::badge::TERRACOTTA.solid.hex()
        );
        assert_eq!(
            offer_json(&offer("anthropic/claude-sonnet-5"))["tier"],
            crate::badge::SAGE.solid.hex()
        );
        assert!(offer_json(&offer("z-ai/glm-5.3-flash"))
            .get("tier")
            .is_none());
    }

    /// **Speeds are asked only of OpenRouter** (#632): any other provider is
    /// answered with why, and its model list says the card cannot ask.
    #[tokio::test(flavor = "multi_thread")]
    async fn speeds_are_refused_for_a_provider_that_is_not_openrouter() {
        let (i, _) = a_home("ac-speeds", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        sends(&i, &card, ask_models("router")).await;
        let m = posted(&i, &card, "agentconfig.models").await;
        assert_eq!(m[0]["speeds"], false, "a stand-in is not OpenRouter");
        sends(
            &i,
            &card,
            serde_json::json!({"v": 1, "kind": "agentconfig.ask_speeds", "provider": "router",
                "models": ["z-ai/glm"]}),
        )
        .await;
        let s = posted(&i, &card, "agentconfig.speeds").await;
        assert_eq!(s.len(), 1, "{s:?}");
        assert_eq!(s[0]["speeds"], serde_json::json!({}));
        assert!(
            s[0]["error"]
                .as_str()
                .unwrap()
                .contains("is not OpenRouter"),
            "{s:?}"
        );
    }

    /// **A model list with prices is signed, and its prices are whole
    /// numbers** (#1663). MEASURED on base 2026-11-16: OpenRouter's list
    /// carries fractional dollars per million tokens, `vilago_board::canonical`
    /// has no form for a fraction, so the whole `agentconfig.models` went out
    /// **unsigned** and the card dropped it -- the model step and the effort
    /// page then waited for ever. `cards::signed` panics under `cfg!(test)` on
    /// such a payload, so this test is red before the fix.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_model_list_with_prices_is_signed_and_its_prices_are_whole_numbers() {
        let (i, _) = a_home("ac-models-priced", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        sends(&i, &card, ask_models("router")).await;
        let raw = updates(&i, &card).await;
        let update = raw
            .iter()
            .find(|u| u["payload"]["kind"] == "agentconfig.models")
            .unwrap_or_else(|| panic!("no models update: {raw:?}"));
        assert!(
            update["payload"].get(vilago_board::SIG).is_some(),
            "the models update went out unsigned: {}",
            update["payload"]
        );
        // **And the card can write it back alike**: a canonical form exists
        // for what was signed, which is the property whose absence sent it
        // out unsigned.
        let body = crate::cards::unsigned(update["payload"].clone());
        assert!(
            vilago_board::canonical(&body).is_some(),
            "the payload has no canonical form: {body}"
        );
        let priced = crate::cards::unsigned(update["payload"].clone())["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == "plain/m")
            .cloned()
            .unwrap();
        assert_eq!(
            priced["price"],
            serde_json::json!({"input": 1_500_000, "output": 4_500_000}),
            "dollars per million tokens, as whole micro-dollars: {priced}"
        );
    }

    /// **A prefs file another version wrote still parses** (the review of
    /// #638): a field it lacks, a `null`, and one this build does not know.
    /// Read as empty, the next write would keep only one person.
    #[test]
    fn a_prefs_file_of_another_shape_is_read() {
        let home = vilago_core::test_support::scratch("agentcard-prefs-shape");
        std::fs::write(
            home.join("agentconfig-prefs.json"),
            r##"{"yuki": {"makers": null, "sort": "fast", "colors": {"m": "#123456"}},
                "sam": {"makers": ["google"], "generations": 2, "agent_ready": true,
                        "newest_per_line": false, "sort": "new"}}"##,
        )
        .unwrap();
        let all = prefs_store(&home).load();
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all["yuki"].sort, "fast");
        assert!(all["yuki"].makers.is_empty());
        assert_eq!(all["sam"].makers, ["google"]);
        // And an update may now say "fast" (#632).
        let fast = Prefs::from_update(&serde_json::json!({"makers": [], "generations": 1,
            "agent_ready": true, "newest_per_line": true, "sort": "fast"}));
        assert_eq!(fast.map(|p| p.sort), Some("fast".to_string()));
    }

    /// **A provider's models, as the card asks for them**: every one it lists,
    /// Anthropic's included (Yuki, 2026-09-30), each with its levels; and not
    /// another person's provider.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_providers_models_are_answered() {
        let (i, _) = a_home("ac-models", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        sends(&i, &card, ask_models("router")).await;
        let m = posted(&i, &card, "agentconfig.models").await;
        assert_eq!(m.len(), 1, "{m:?}");
        let ids: Vec<&str> = m[0]["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            [
                "anthropic/claude-x",
                "z-ai/glm",
                "deep/m",
                "plain/m",
                "refuses/m",
                "low/m"
            ],
            "{m:?}"
        );
        assert_eq!(
            m[0]["models"][2]["efforts"],
            serde_json::json!(["low", "high", "max"])
        );
        assert_eq!(m[0]["models"][3]["efforts"], serde_json::Value::Null);
        assert_eq!(m[0]["error"], serde_json::Value::Null);
        assert!(m[0]["fetched_at"].is_u64());

        sends(&i, &card, ask_models("sams-own")).await;
        let m = posted(&i, &card, "agentconfig.models").await;
        assert_eq!(m.len(), 2);
        assert_eq!(m[1]["models"], serde_json::json!([]));
        assert!(
            m[1]["error"]
                .as_str()
                .unwrap()
                .contains("not a provider yuki may use"),
            "{m:?}"
        );
    }

    /// **The whole way round**: an apply is checked and recorded as one
    /// request that asks nobody anything, written on the tick after the new
    /// model answered, and the card, the chat and the timeline are told.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_apply_from_a_seat_card_is_written_and_answered_there() {
        let (mut i, generated) = a_home("ac-apply", "").await;
        let card = asked(&i, "yuki", "j1", Some("j2")).await;
        sends(&i, &card, ask_models("router")).await;
        let seat = i.one_to_one("yuki", "j2").await;
        let before = i.texts("yuki", seat).await;

        sends(
            &i,
            &card,
            apply(
                "j2",
                set("router", Some("z-ai/glm"), None),
                set("router", Some("deep/m"), Some("high")),
            ),
        )
        .await;
        let p = pending(&i);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].card, Some((card.account, card.msg)));
        assert_eq!(p[0].asked_by, AgentId("j2".into()));
        assert_eq!(p[0].changes.fields(), ["effort", "provider", "model"]);
        // Nobody is asked: no question waits, and the pass that asks posts none.
        assert!(vilago_core::Questions::open(&i.home)
            .unwrap()
            .waiting_all()
            .unwrap()
            .is_empty());
        ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        assert_eq!(
            i.texts("yuki", seat).await,
            before,
            "no question in j2's chat"
        );
        assert!(posted(&i, &card, "agentconfig.result").await.is_empty());
        assert_eq!(
            setting(&i, "j2").model.as_deref(),
            Some("z-ai/glm"),
            "not yet"
        );

        tick(&mut i).await;
        assert!(
            generated.lock().unwrap().contains(&"deep/m".to_string()),
            "the new model was asked before the switch"
        );
        let now = Setting {
            provider: "router".into(),
            model: Some("deep/m".into()),
            effort: Some("high".into()),
        };
        assert_eq!(setting(&i, "j2"), now);
        let r = posted(&i, &card, "agentconfig.result").await;
        assert_eq!(r, [result_json("j2", Ok(&now))]);
        let facts = posted(&i, &card, "agentconfig.facts").await;
        assert_eq!(facts.len(), 2, "fresh facts after the change");
        assert_eq!(facts[1]["agents"][1]["model"], "deep/m");
        assert_eq!(facts[1]["agents"][1]["effort"], "high");
        refresh_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert_eq!(
            posted(&i, &card, "agentconfig.facts").await.len(),
            2,
            "the same facts are not posted again"
        );
        let said = i.texts("yuki", seat).await;
        assert_eq!(
            said.last().unwrap(),
            "Done: j2's effort and provider and model changed. It applies from its next turn.",
            "said in j2's own chat with Yuki"
        );
        assert!(pending(&i).is_empty());
        let conv = seat_of(&i.st.registry, &InstanceKey::new("yuki", "j2")).unwrap();
        let changed: Vec<EventKind> = Timeline::open(&i.home, &conv)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.kind, EventKind::Changed { .. }))
            .map(|e| e.kind)
            .collect();
        assert_eq!(
            changed,
            [EventKind::Changed {
                instance: InstanceKey::new("yuki", "j2"),
                fields: vec!["effort".into(), "provider".into(), "model".into()],
                by: yuki(),
                in_card: true,
                without_asking: false,
                ok: true,
                note: Some("router deep/m, effort high".into()),
            }]
        );

        // **And j2's next turn is told**, in the prompt it is given.
        let turn = Arc::new(crate::hermetic::Says::new("thanks"));
        let t = turn.clone();
        i.answer_with(move |_, _| t.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        i.says("yuki", seat, "hi").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        // In the answer turn; the rows step after it is asked something else.
        let told = "Yuki changed your effort and provider and model in the Vilago app: \
                    you now run on router deep/m, effort high";
        let asked = turn.asks();
        assert!(
            asked.iter().any(|a| a.message.contains(told)),
            "no turn was told: {:?}",
            asked.iter().map(|a| &a.message).collect::<Vec<_>>()
        );
    }

    /// **The model's default effort is chosen by taking the level out** of
    /// `definition.toml`, and the model's own default is not a switch.
    #[tokio::test(flavor = "multi_thread")]
    async fn choosing_the_models_default_effort_takes_the_level_out() {
        let (mut i, generated) = a_home("ac-clear", "").await;
        let dir = instance_dir(&i.home, &InstanceKey::new("yuki", "j1"));
        std::fs::create_dir_all(&dir).unwrap();
        let def = vilago_core::Definition::path(&dir);
        std::fs::write(
            &def,
            "# Yuki's own note\nrole = \"helper\"\neffort = \"high\"\n",
        )
        .unwrap();
        let card = asked(&i, "yuki", "j1", None).await;
        sends(&i, &card, ask_models("router")).await;
        sends(
            &i,
            &card,
            apply(
                "j1",
                set("router", Some("z-ai/glm"), Some("high")),
                set("router", None, None),
            ),
        )
        .await;
        let p = pending(&i);
        assert_eq!(p.len(), 1);
        assert!(p[0].changes.clear_effort);
        assert!(
            !p[0].changes.switches_provider(),
            "its default is the model it runs"
        );
        tick(&mut i).await;
        let written = std::fs::read_to_string(&def).unwrap();
        assert!(!written.contains("effort"), "{written}");
        assert!(written.contains("# Yuki's own note") && written.contains("role = \"helper\""));
        assert_eq!(setting(&i, "j1").effort, None);
        assert!(generated.lock().unwrap().is_empty(), "no switch, no probe");
        let r = posted(&i, &card, "agentconfig.result").await;
        assert_eq!(r[0]["ok"], true, "{r:?}");

        // **With a switch, the level being taken out is not checked** against
        // the new model, which does not have it.
        let dir = instance_dir(&i.home, &InstanceKey::new("yuki", "j2"));
        std::fs::create_dir_all(&dir).unwrap();
        let def = vilago_core::Definition::path(&dir);
        std::fs::write(&def, "effort = \"high\"\n").unwrap();
        sends(
            &i,
            &card,
            apply(
                "j2",
                set("router", Some("z-ai/glm"), Some("high")),
                set("router", Some("low/m"), None),
            ),
        )
        .await;
        let r = posted(&i, &card, "agentconfig.result").await;
        assert_eq!(pending(&i).len(), 1, "{r:?}");
        tick(&mut i).await;
        assert_eq!(
            setting(&i, "j2"),
            Setting {
                provider: "router".into(),
                model: Some("low/m".into()),
                effort: None,
            }
        );
    }

    /// **Only a setting the card could have sent is read**: each value one
    /// word of printable characters, and not too long to be a name.
    #[test]
    fn a_setting_the_card_could_not_have_sent_is_not_read() {
        let ok = serde_json::json!({"provider": "router", "model": "a/b", "effort": null});
        assert!(setting_from(&ok).is_some());
        for bad in [
            serde_json::json!({"provider": "", "model": null, "effort": null}),
            serde_json::json!({"provider": "rou ter", "model": null, "effort": null}),
            serde_json::json!({"provider": "router", "model": "a\nb", "effort": null}),
            serde_json::json!({"provider": "router", "model": "m".repeat(201), "effort": null}),
            serde_json::json!({"provider": "p".repeat(101), "model": null, "effort": null}),
            serde_json::json!({"provider": "router", "model": null, "effort": "e".repeat(41)}),
            serde_json::json!({"provider": "router", "model": 7, "effort": null}),
            serde_json::json!({"model": null, "effort": null}),
        ] {
            assert_eq!(setting_from(&bad), None, "{bad}");
        }
        let longest = serde_json::json!({"provider": "p".repeat(100), "model": "m".repeat(200),
            "effort": "e".repeat(40)});
        assert!(setting_from(&longest).is_some(), "the limits are inclusive");
    }

    /// **Refused before anything is recorded**, each with its reason, in the
    /// card and in its chat.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_change_that_cannot_be_made_is_refused_with_its_reason() {
        let (i, _) = a_home("ac-refused", "[agents]\nj2 = \"router\"\n").await;
        let card = asked(&i, "yuki", "j1", None).await;
        sends(&i, &card, ask_models("router")).await;
        let glm = || set("router", Some("z-ai/glm"), None);
        let cases = [
            (
                apply("j2", glm(), set("plain", None, None)),
                "pinned to provider \"router\"",
            ),
            (
                apply("j1", glm(), set("router", Some("z-ai/glm"), Some("max"))),
                "has no effort level \"max\"",
            ),
            (
                apply(
                    "j1",
                    set("router", Some("deep/m"), None),
                    set("plain", None, None),
                ),
                "j1 was changed since the card showed it",
            ),
            (
                apply("j1", glm(), set("router", None, None)),
                "that is what it runs on now",
            ),
            (
                apply("s1", glm(), set("plain", None, None)),
                "is not one of your agents",
            ),
            (
                apply("j1", glm(), set("", None, None)),
                "a change I cannot read",
            ),
        ];
        let dm = i.one_to_one("yuki", "j1").await;
        for (n, (update, why)) in cases.iter().enumerate() {
            let facts_before = posted(&i, &card, "agentconfig.facts").await.len();
            sends(&i, &card, update.clone()).await;
            let r = posted(&i, &card, "agentconfig.result").await;
            assert_eq!(r.len(), n + 1, "one result each: {r:?}");
            assert_eq!(r[n]["ok"], false);
            assert!(
                r[n]["reason"].as_str().unwrap().contains(why),
                "{why}: {r:?}"
            );
            assert!(pending(&i).is_empty(), "{why}: nothing recorded");
            let said = i.texts("yuki", dm).await;
            assert!(
                said.last().unwrap().starts_with("I did not change "),
                "{said:?}"
            );
            let facts_after = posted(&i, &card, "agentconfig.facts").await.len();
            let stale = why.contains("changed since");
            assert_eq!(facts_after, facts_before + usize::from(stale), "{why}");
        }
        // A pinned agent's effort alone is a change it can take.
        sends(
            &i,
            &card,
            apply("j2", glm(), set("router", None, Some("high"))),
        )
        .await;
        let p = pending(&i);
        assert_eq!(
            p.len(),
            1,
            "{:?}",
            posted(&i, &card, "agentconfig.result").await
        );
        assert_eq!(p[0].changes.fields(), ["effort"]);
        // And while it is waiting to be written, another is refused.
        sends(
            &i,
            &card,
            apply("j2", glm(), set("router", None, Some("low"))),
        )
        .await;
        let r = posted(&i, &card, "agentconfig.result").await;
        assert!(r.last().unwrap()["reason"]
            .as_str()
            .unwrap()
            .contains("still being made"));
        assert_eq!(pending(&i).len(), 1);
    }

    /// **A model the provider will not generate with is not switched to**:
    /// the tick asks it first, and the card and the chat get the reason.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_model_the_provider_refuses_is_not_switched_to() {
        let (mut i, generated) = a_home("ac-probe", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        sends(&i, &card, ask_models("router")).await;
        sends(
            &i,
            &card,
            apply(
                "j1",
                set("router", Some("z-ai/glm"), None),
                set("router", Some("refuses/m"), None),
            ),
        )
        .await;
        assert_eq!(pending(&i).len(), 1);
        tick(&mut i).await;
        assert_eq!(*generated.lock().unwrap(), ["refuses/m"]);
        assert_eq!(setting(&i, "j1").model.as_deref(), Some("z-ai/glm"));
        let r = posted(&i, &card, "agentconfig.result").await;
        assert_eq!(r.len(), 1);
        assert_eq!(r[0]["ok"], false);
        assert!(
            r[0]["reason"].as_str().unwrap().contains("did not answer"),
            "{r:?}"
        );
        // j1's next turn is told it was not made, and why.
        let seat = seat_of(&i.st.registry, &InstanceKey::new("yuki", "j1")).unwrap();
        let told = Timeline::open(&i.home, &seat)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .find_map(|e| match e.kind {
                EventKind::Changed {
                    ok: false, note, ..
                } => note,
                _ => None,
            });
        assert!(
            told.as_deref()
                .is_some_and(|n| n.contains("did not answer")),
            "{told:?}"
        );
        let said = i.texts("yuki", i.one_to_one("yuki", "j1").await).await;
        assert!(
            said.last().unwrap().starts_with("I could not change j1's"),
            "{said:?}"
        );
    }

    /// **Codex is checked against its own list**, since its check before a
    /// switch does not generate.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_codex_model_is_checked_against_codexs_own_list() {
        let fake = crate::fake_cli::Fake::new("agentcard-codex", "OK");
        fake.answers(crate::fake_cli::Answers {
            reply: "OK".into(),
            debug_models: Some(serde_json::json!({"models": [
                {"slug": "gpt-a", "supported_reasoning_levels": [{"effort": "low"}]},
                {"slug": "gpt-b"}]})),
            ..Default::default()
        });
        let (i, _) = a_home(
            "ac-codex",
            &format!(
                "[providers.cx]\nkind = \"codex\"\nbin = \"{}\"\nmodel = \"gpt-a\"\n",
                fake.bin.display()
            ),
        )
        .await;
        let card = asked(&i, "yuki", "j1", None).await;
        let glm = || set("router", Some("z-ai/glm"), None);
        sends(
            &i,
            &card,
            apply("j1", glm(), set("cx", Some("gpt-z"), None)),
        )
        .await;
        let r = posted(&i, &card, "agentconfig.result").await;
        assert!(
            r[0]["reason"]
                .as_str()
                .unwrap()
                .contains("cx does not list a model gpt-z"),
            "{r:?}"
        );
        assert!(pending(&i).is_empty());
        sends(
            &i,
            &card,
            apply("j1", glm(), set("cx", Some("gpt-b"), None)),
        )
        .await;
        assert_eq!(
            pending(&i).len(),
            1,
            "{:?}",
            posted(&i, &card, "agentconfig.result").await
        );
        // A new agent on Codex, the same (#804).
        let on = |request: &str, model: &str| {
            let mut c = create(request, "Tutor", "cx", None);
            c["model"] = model.into();
            c
        };
        sends(&i, &card, on("z1", "gpt-z")).await;
        let told = posted(&i, &card, "agentconfig.created").await;
        assert!(
            told[0]["reason"]
                .as_str()
                .unwrap()
                .contains("cx does not list a model gpt-z"),
            "{told:?}"
        );
        assert!(proposals(&i).is_empty());
        sends(&i, &card, on("b1", "gpt-b")).await;
        assert_eq!(
            proposals(&i).len(),
            1,
            "{:?}",
            posted(&i, &card, "agentconfig.created").await
        );
    }

    /// **A chat that has gained a third member is no longer the person's
    /// one-to-one**, and nothing its card sends is answered. Sam is added to
    /// j1's copy of the chat behind dc-core's back, as keycard's test does:
    /// nothing in dc-core adds a member to a single chat.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_card_in_a_chat_with_a_third_member_is_not_answered() {
        let (i, _) = a_home("ac-third", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let (_, j1) = i.agent("j1");
        let sam = deltachat::contact::Contact::lookup_id_by_addr(
            &j1,
            &crate::hermetic::address("sam"),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .unwrap();
        let chat = Message::load_from_db(&j1, MsgId::new(card.msg))
            .await
            .unwrap()
            .get_chat_id();
        j1.sql()
            .execute(
                "INSERT INTO chats_contacts (chat_id, contact_id) VALUES (?, ?)",
                (chat, sam),
            )
            .await
            .unwrap();
        sends(&i, &card, golden()["ask_facts"].clone()).await;
        sends(&i, &card, ask_models("router")).await;
        sends(
            &i,
            &card,
            apply(
                "j1",
                set("router", Some("z-ai/glm"), None),
                set("plain", None, None),
            ),
        )
        .await;
        assert_eq!(
            posted(&i, &card, "agentconfig.facts").await.len(),
            1,
            "only the first"
        );
        assert!(posted(&i, &card, "agentconfig.models").await.is_empty());
        assert!(posted(&i, &card, "agentconfig.result").await.is_empty());
        assert!(pending(&i).is_empty());
    }

    /// **A card's update never reaches the room record** (#681):
    /// `record_app_updates` keeps it out itself, by the test it applies to
    /// every card the harness sent. Called here on each card directly, with an
    /// update that carries an `info` line: the Tasks app on a seat card, and
    /// an Agent Config card already in the chat, which nothing answers since
    /// its handler was removed and which `cards::is_ours` still knows by the
    /// Agent Config store's record.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cards_update_never_reaches_the_room_record() {
        let (i, _) = a_home("ac-not-recorded", "").await;
        let seat = asked(&i, "yuki", "j1", None).await;
        let (_, ctx) = i.agent("j1");
        let chat = Message::load_from_db(&ctx, MsgId::new(seat.msg))
            .await
            .unwrap()
            .get_chat_id();
        let old = an_old_card(&i, "yuki", "j1", chat).await;
        for card in [&seat, &old] {
            i.accounts[&card.account]
                .sql()
                .execute(
                    "INSERT INTO msgs_status_updates (msg_id, update_item, uid) VALUES (?, ?, NULL)",
                    (
                        MsgId::new(card.msg),
                        serde_json::json!({"payload": golden()["ask_facts"], "info": "asked"})
                            .to_string(),
                    ),
                )
                .await
                .unwrap();
            let wakes = crate::reviews::record_app_updates(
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
                &crate::hermetic::address("j1"),
                &crate::hermetic::address("yuki"),
            );
            let recorded = vilago_core::Timeline::open(&i.home, &conv)
                .unwrap()
                .read_all()
                .unwrap()
                .into_iter()
                .filter(|e| matches!(e.kind, vilago_core::EventKind::AppSaid { .. }))
                .count();
            assert_eq!(recorded, 0, "card {} reached the room record", card.msg);
        }
    }

    /// **A seat card whose first facts never reached it asks for them**, and
    /// is answered with its seat's facts -- every time: a seat card is always
    /// live (#803).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_card_that_asks_for_its_facts_is_answered() {
        let (i, _) = a_home("ac-ask-facts", "").await;
        let first = asked(&i, "yuki", "j1", None).await;
        sends(&i, &first, golden()["ask_facts"].clone()).await;
        let facts = posted(&i, &first, "agentconfig.facts").await;
        assert_eq!(facts.len(), 2, "{facts:?}");
        assert_eq!(facts[1]["live"], true);
        assert_eq!(facts[1]["seat"], "j1");
        assert_eq!(facts[1]["agents"].as_array().unwrap().len(), 2);
        let _second = asked(&i, "yuki", "j2", None).await;
        sends(&i, &first, golden()["ask_facts"].clone()).await;
        let facts = posted(&i, &first, "agentconfig.facts").await;
        assert_eq!(facts.len(), 3, "{facts:?}");
        assert_eq!(facts[2]["live"], true, "j2's card replaces nothing");
    }

    /// **Facts that differ only in the free disk space are the same facts**
    /// (#1278's `tools.free`; the gate, 2026-10-27): the space moves with
    /// every file written, and each tick that saw it cross a tenth of a GiB
    /// posted every seat card its facts again. It goes with the facts posted
    /// for anything else.
    #[test]
    fn facts_that_differ_only_in_free_space_are_the_same() {
        let facts = |free: &str, window: &str| {
            serde_json::json!({"kind": "agentconfig.facts", "start": null,
                "tools": {"free": free, "window": window}})
        };
        assert_eq!(
            compared(&facts("3.9 GiB", "03:15")),
            compared(&facts("4.0 GiB", "03:15"))
        );
        assert_ne!(
            compared(&facts("3.9 GiB", "03:15")),
            compared(&facts("3.9 GiB", "04:15")),
            "the rest of tools still counts"
        );
    }

    /// **Two handlings of one card at once answer each update once.** Every
    /// status update spawns a handling, the harness's own posts coming back
    /// included, so two can overlap: here the second reads the log while the
    /// first waits for the model list, and without the lock both answered the
    /// same ask, or both passed the check for an unwritten change.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_handlings_at_once_answer_each_update_once() {
        let (i, _) = a_home("ac-overlap", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        arrives(&i, &card, ask_models("router")).await;
        let glm = || set("router", Some("z-ai/glm"), None);
        arrives(&i, &card, apply("j1", glm(), set("plain", None, None))).await;
        let tap = || {
            crate::work::on_card_tap(
                vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
                card.account,
                MsgId::new(card.msg),
                crate::board::applying(&i.home),
            )
        };
        let (a, b) = tokio::join!(tap(), tap());
        a.unwrap();
        b.unwrap();
        assert_eq!(posted(&i, &card, "agentconfig.models").await.len(), 1);
        assert_eq!(pending(&i).len(), 1, "one change recorded, not two");
        assert!(posted(&i, &card, "agentconfig.result").await.is_empty());
    }

    /// A runtime whose every turn fails, as a provider that is down; it
    /// counts what it was asked.
    struct Down(Arc<std::sync::atomic::AtomicUsize>);

    impl vilago_core::Runtime for Down {
        fn name(&self) -> &str {
            "down"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, _: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            anyhow::bail!("the provider is down")
        }
    }

    /// Every turn in `i` fails; the count of turns asked.
    fn down(i: &mut Install) -> Arc<std::sync::atomic::AtomicUsize> {
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let a = asked.clone();
        i.answer_with(move |_, _| {
            Arc::new(Down(a.clone())) as Arc<dyn vilago_core::Runtime + Send + Sync>
        });
        asked
    }

    fn turns(asked: &Arc<std::sync::atomic::AtomicUsize>) -> usize {
        asked.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The names of the files in `chat` on `person`'s account.
    async fn files_in(i: &Install, person: &str, chat: ChatId) -> Vec<String> {
        let ctx = i.person(person);
        let mut names = Vec::new();
        for item in chat::get_chat_msgs(ctx, chat).await.unwrap() {
            if let chat::ChatItem::Message { msg_id } = item {
                names.extend(
                    Message::load_from_db(ctx, msg_id)
                        .await
                        .unwrap()
                        .get_filename(),
                );
            }
        }
        names
    }

    /// The lines on `card` that open the Tasks app: each `{info, href}`.
    async fn open_lines(i: &Install, card: &Card) -> Vec<(String, String)> {
        updates(i, card)
            .await
            .into_iter()
            .filter(|u| u["payload"]["type"] == "open")
            .map(|u| {
                (
                    u["info"].as_str().unwrap_or("").to_string(),
                    u["href"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect()
    }

    /// **`agent config` posts a line that opens the agent's page** (#803):
    /// from the agent's own person, in their one-to-one, on the first copy,
    /// with no turn -- so while the agent's provider fails every one (#500).
    /// The line is "<name>'s settings: tap to open", to
    /// `index.html#agent-<agent>`. In a group, or from anybody else, the
    /// words are conversation.
    #[tokio::test(flavor = "multi_thread")]
    async fn agent_config_posts_a_line_that_opens_the_agent_page() {
        let (mut i, _) = a_home("ac-words", "").await;
        let asked = down(&mut i);
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, "  Agent CONFIG ").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        // The same copy again, as a retransmission brings it: not the first.
        i.walk(&arrived).await;
        assert_eq!(turns(&asked), 0, "the harness answered, and no turn ran");
        let card = seat_card_of(&i, "yuki", "j1");
        let name = i.st.registry.shown(&AgentId("j1".into()));
        assert_eq!(
            open_lines(&i, &card).await,
            [(
                format!("{name}'s settings: tap to open"),
                "index.html#agent-j1".to_string()
            )],
            "once"
        );

        let group = i.group("yuki", "crew", &["j1"]).await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let before = turns(&asked);
        i.says("yuki", group, ASK).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            turns(&asked) > before,
            "in a group the words reached the agent"
        );
        assert_eq!(open_lines(&i, &card).await.len(), 1, "no line from a group");

        let theirs = i.one_to_one("sam", "j1").await;
        i.says("sam", theirs, ASK).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert_eq!(open_lines(&i, &card).await.len(), 1, "none for Sam's words");
    }

    /// **Neither the words nor the tool send an Agent Config card any more**
    /// (#803): Yuki's one-to-one with j1 holds the Tasks card alone, no card is
    /// recorded as sent, and the tool's request is recorded as answered by
    /// the line, so it is not tried again.
    #[tokio::test(flavor = "multi_thread")]
    async fn agent_config_sends_no_agent_config_card() {
        let (mut i, _) = a_home("ac-no-card", "").await;
        let _asked = down(&mut i);
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, ASK).await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let out = Registry::standard().call(
            &ctx_for(&i, "j1", Requester::Owner),
            "agent_config",
            &serde_json::json!({}),
        );
        assert!(!matches!(out, Outcome::Refused { .. }), "{}", out.text());
        send_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        assert_eq!(files_in(&i, "yuki", dm).await, ["tasks.xdc"]);
        let store = AgentCards::open(&i.home).unwrap();
        assert!(store.cards_of(&yuki()).unwrap().is_empty(), "no card sent");
        assert!(
            store.unsent().unwrap().is_empty(),
            "the request is answered"
        );
        assert_eq!(
            open_lines(&i, &seat_card_of(&i, "yuki", "j1")).await.len(),
            2,
            "a line for the words, and one for the tool"
        );
    }

    /// The why of request `r`'s `refused` line in `agentcards.jsonl`.
    fn refusal_of(i: &Install, r: u64) -> Option<String> {
        std::fs::read_to_string(i.home.join("agentcards.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .find(|v| v["event"] == "refused" && v["request"] == r)
            .and_then(|v| v["why"].as_str().map(str::to_string))
    }

    /// **A line that cannot be posted is recorded, said, and not tried
    /// again** (#803): a request through an agent that is not here has no
    /// one-to-one to post into, and is recorded as refused with why.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_line_that_cannot_be_posted_is_recorded_and_not_retried() {
        let (i, _) = a_home("ac-line-refused", "").await;
        let store = AgentCards::open(&i.home).unwrap();
        let r = store
            .request(
                &yuki(),
                &AgentId("j9".into()),
                &ConvId("d:j9".into()),
                &TurnId::generated("t"),
                None,
            )
            .unwrap();
        send_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        assert!(store.unsent().unwrap().is_empty(), "not tried again");
        let why = refusal_of(&i, r).expect("recorded as refused");
        assert!(why.contains("no one-to-one"), "{why}");
    }

    /// The tool context a turn of `agent` is given, for `requester`: as
    /// keycard's tests build it.
    fn ctx_for(i: &Install, agent: &str, requester: Requester) -> vilago_tools::ToolCtx {
        ctx_in(i, agent, requester, &ConvId(format!("d:{agent}")))
    }

    /// [`ctx_for`], for a turn in `conv`.
    fn ctx_in(
        i: &Install,
        agent: &str,
        requester: Requester,
        conv: &ConvId,
    ) -> vilago_tools::ToolCtx {
        i.tool_ctx(agent, requester, conv, None)
    }

    /// **The `agent_config` tool asks only for the agent's own person**
    /// (#500), opening on one of their agents; its request is answered with a
    /// line in their one-to-one that opens that agent's page (#803).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_tool_opens_the_agent_page_only_for_the_owner() {
        let (i, _) = a_home("ac-tool", "").await;
        let call = |requester, args| {
            Registry::standard().call(&ctx_for(&i, "j1", requester), "agent_config", &args)
        };
        let store = AgentCards::open(&i.home).unwrap();
        for requester in [
            Requester::Other {
                address: crate::hermetic::address("sam"),
                party: None,
            },
            Requester::System,
        ] {
            match call(requester, serde_json::json!({})) {
                Outcome::Refused { .. } => {}
                other => panic!("expected a refusal, got {other:?}"),
            }
        }
        assert!(
            store.unsent().unwrap().is_empty(),
            "refused, and nothing asked"
        );
        let out = call(Requester::Owner, serde_json::json!({"agent": "s1"}));
        assert!(
            out.text()
                .contains("\"s1\" is not one of your person's agents"),
            "{}",
            out.text()
        );
        assert!(store.unsent().unwrap().is_empty());

        let out = call(Requester::Owner, serde_json::json!({"agent": "j2"}));
        assert!(!matches!(out, Outcome::Refused { .. }), "{}", out.text());
        let waiting = store.unsent().unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].asked_by, AgentId("j1".into()));
        assert_eq!(waiting[0].start, Some(AgentId("j2".into())));
        let r = waiting[0].seq;
        send_agent_cards(Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        let name = i.st.registry.shown(&AgentId("j2".into()));
        assert_eq!(
            open_lines(&i, &seat_card_of(&i, "yuki", "j1")).await,
            [(
                format!("{name}'s settings: tap to open"),
                "index.html#agent-j2".to_string()
            )],
            "in j1's chat, opening j2's page"
        );
        assert_eq!(
            refusal_of(&i, r).as_deref(),
            Some("answered with a line opening j2's page in the Vilago app (#803)")
        );

        // Without an agent, it opens on the one asking.
        let out = call(Requester::Owner, serde_json::json!({}));
        assert!(!matches!(out, Outcome::Refused { .. }), "{}", out.text());
        assert_eq!(store.unsent().unwrap()[0].start, Some(AgentId("j1".into())));
    }

    /// **An open line sends the seat card first when the one-to-one has
    /// none** (#803): j2 has never put a Tasks card in its chat with Yuki, and
    /// the line arrives on the one it sends.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_open_line_sends_a_seat_card_first_when_there_is_none() {
        let (i, _) = a_home("ac-line-first", "").await;
        let key = InstanceKey::new("yuki", "j2");
        let slug =
            crate::board::card_conv(&i.st.registry, &seat_of(&i.st.registry, &key).unwrap()).slug();
        assert!(!crate::board::cards(&i.home)
            .load()
            .by_conv
            .contains_key(&slug));
        crate::board::open_line(
            &i.home,
            &i.accounts,
            &i.st,
            &key,
            "Look here",
            "index.html#agents",
        )
        .await
        .unwrap();
        i.deliver().await;
        let card = seat_card_of(&i, "yuki", "j2");
        assert_eq!(card.account, i.agent("j2").0.account);
        assert_eq!(
            open_lines(&i, &card).await,
            [("Look here".to_string(), "index.html#agents".to_string())]
        );
        let dm = i.one_to_one("yuki", "j2").await;
        assert_eq!(files_in(&i, "yuki", dm).await, ["tasks.xdc"]);
    }

    /// **A card from a person whose address has moved is still theirs**, even
    /// before any message has taught the registry the new address: whose one-
    /// to-one it is goes by key first.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_card_is_answered_after_its_persons_address_moves() {
        let (mut i, _) = a_home("ac-moved", "").await;
        let mut st = i.st.clone();
        learn_keys(i.agents_manager(), &mut st).await.unwrap();
        i.st = st;
        let card = asked(&i, "yuki", "j1", None).await;
        let dm = i.one_to_one("yuki", "j1").await;
        let moved = i.moves("yuki", "yuki-moved").await;
        i.says("yuki", dm, "hello").await;
        i.deliver().await;
        assert!(
            i.st.registry.person_by_recorded_address(&moved).is_none(),
            "the registry has not followed yet"
        );
        sends(&i, &card, ask_models("router")).await;
        assert_eq!(posted(&i, &card, "agentconfig.models").await.len(), 1);
    }

    /// **A panic while answering still answers the card**, and the cursor
    /// moves past what was read, so nothing is answered twice.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_panic_still_answers_the_card() {
        let (i, _) = a_home("ac-panic", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        panics_in(&i.home).lock().unwrap().insert(i.home.clone());
        sends(&i, &card, ask_models("router")).await;
        sends(
            &i,
            &card,
            apply(
                "j1",
                set("router", Some("z-ai/glm"), None),
                set("plain", None, None),
            ),
        )
        .await;
        sends(&i, &card, soul_set("j1", None, Some("x"))).await;
        sends(&i, &card, create("p1", "Tutor", "router", None)).await;
        panics_in(&i.home).lock().unwrap().remove(&i.home);
        let c = posted(&i, &card, "agentconfig.created").await;
        assert_eq!(c, [created_json("p1", Err(UNAVAILABLE))]);
        assert!(proposals(&i).is_empty());
        let s = posted(&i, &card, "agentconfig.soul_saved").await;
        assert_eq!(s.len(), 1, "{s:?}");
        assert_eq!(s[0]["ok"], false);
        assert_eq!(s[0]["reason"], UNAVAILABLE);
        let m = posted(&i, &card, "agentconfig.models").await;
        assert_eq!(m.len(), 1);
        assert_eq!(m[0]["error"], UNAVAILABLE);
        let r = posted(&i, &card, "agentconfig.result").await;
        assert_eq!(r, [result_json("j1", Err(UNAVAILABLE))]);
        assert!(pending(&i).is_empty());
        sends(&i, &card, ask_models("router")).await;
        assert_eq!(
            posted(&i, &card, "agentconfig.models").await.len(),
            2,
            "the next ask is answered once, and the earlier ones not again"
        );
    }

    fn soul_of_j(i: &Install, agent: &str) -> vilago_core::soul::Soul {
        crate::souls::soul_of(&i.home, &InstanceKey::new("yuki", agent))
    }

    fn soul_set(agent: &str, was: Option<&str>, text: Option<&str>) -> serde_json::Value {
        serde_json::json!({"v": 1, "kind": "agentconfig.soul_set", "agent": agent, "was": was, "text": text})
    }

    /// **The facts sum each agent's soul up, without its text, and the text
    /// goes to a card that asks** (#662) -- for one of the person's own
    /// agents only.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_soul_is_summed_up_in_the_facts_and_sent_when_asked() {
        let (i, _) = a_home("ac-soul-ask", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let facts = posted(&i, &card, "agentconfig.facts").await;
        for a in facts[0]["agents"].as_array().unwrap() {
            assert_eq!(
                a["soul"],
                serde_json::json!({"from": "default", "sha": null}),
                "{a}"
            );
        }
        let ask = |agent: &str| serde_json::json!({"v": 1, "kind": "agentconfig.ask_soul", "agent": agent});
        sends(&i, &card, ask("j1")).await;
        sends(&i, &card, ask("s1")).await;
        let souls = posted(&i, &card, "agentconfig.soul").await;
        assert_eq!(
            souls.len(),
            1,
            "Sam's agent's is not Yuki's to read: {souls:?}"
        );
        assert_eq!(souls[0]["agent"], "j1");
        assert_eq!(souls[0]["text"], DEFAULT_SOUL.trim());
        assert_eq!(souls[0]["from"], "default");
        assert_eq!(souls[0]["sha"], serde_json::Value::Null);
    }

    /// **A save is written at once**, answered with the file's new sha, said
    /// in the agent's one-to-one and put on the timeline; and a save from a
    /// soul that has changed since is refused, with the soul sent again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_soul_saved_from_a_seat_card_is_answered_there() {
        let (i, _) = a_home("ac-soul-save", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        sends(&i, &card, soul_set("j1", None, Some("Be brief."))).await;
        assert_eq!(
            soul_of_j(&i, "j1"),
            vilago_core::soul::Soul::Text("Be brief.".into())
        );
        assert!(pending(&i).is_empty(), "settled, not left for the tick");
        let sha = crate::souls::sha_of(&i.home, &InstanceKey::new("yuki", "j1")).unwrap();
        let saved = posted(&i, &card, "agentconfig.soul_saved").await;
        assert_eq!(
            saved,
            [
                serde_json::json!({"v": 1, "kind": "agentconfig.soul_saved", "agent": "j1", "ok": true, "sha": sha})
            ]
        );
        assert!(
            posted(&i, &card, "agentconfig.result").await.is_empty(),
            "not a setting's result"
        );
        let facts = posted(
            &i,
            &asked(&i, "yuki", "j1", None).await,
            "agentconfig.facts",
        )
        .await;
        let j1 = facts.last().unwrap()["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == "j1")
            .unwrap()
            .clone();
        assert_eq!(
            j1["soul"],
            serde_json::json!({"from": "edited", "sha": sha}),
            "the facts carry the new sha"
        );
        let said = i.texts("yuki", i.one_to_one("yuki", "j1").await).await;
        assert!(
            said.iter().any(|t| t.contains("Done: j1's soul changed")),
            "{said:?}"
        );
        let seat = seat_of(&i.st.registry, &InstanceKey::new("yuki", "j1")).unwrap();
        assert!(Timeline::open(&i.home, &seat)
            .unwrap()
            .read_all()
            .unwrap()
            .iter()
            .any(
                |e| matches!(&e.kind, EventKind::Changed { fields, in_card: true, ok: true, .. }
                if *fields == ["soul"])
            ));

        // From what the card showed before: refused, and shown as it is.
        sends(&i, &card, soul_set("j1", None, Some("Be long."))).await;
        assert_eq!(
            soul_of_j(&i, "j1"),
            vilago_core::soul::Soul::Text("Be brief.".into())
        );
        let saved = posted(&i, &card, "agentconfig.soul_saved").await;
        assert_eq!(saved.last().unwrap()["ok"], false);
        assert!(
            saved.last().unwrap()["reason"]
                .as_str()
                .unwrap()
                .contains("changed since the card showed it"),
            "{saved:?}"
        );
        assert_eq!(
            posted(&i, &card, "agentconfig.soul").await.last().unwrap()["text"],
            "Be brief."
        );

        // Back to the default: the file goes.
        sends(&i, &card, soul_set("j1", Some(&sha), None)).await;
        assert_eq!(soul_of_j(&i, "j1"), vilago_core::soul::Soul::Default);
        assert_eq!(
            posted(&i, &card, "agentconfig.soul_saved")
                .await
                .last()
                .unwrap(),
            &serde_json::json!({"v": 1, "kind": "agentconfig.soul_saved", "agent": "j1", "ok": true, "sha": null})
        );
    }

    /// **Refused, with nothing written**: another person's agent, a soul over
    /// the limit, one with a break the quoting does not see, the soul it has
    /// already, and a save the card sent wrong.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_soul_save_that_cannot_be_made_is_refused() {
        let (i, _) = a_home("ac-soul-refused", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let long = "x".repeat(vilago_core::soul::MAX_SOUL_CHARS + 1);
        for (why, update) in [
            ("not theirs", soul_set("s1", None, Some("x"))),
            ("too long", soul_set("j1", None, Some(&long))),
            ("a lone CR", soul_set("j1", None, Some("a\rb"))),
            ("already the default", soul_set("j1", None, None)),
            (
                "unreadable",
                serde_json::json!({"v": 1, "kind": "agentconfig.soul_set", "agent": "j1", "was": 7, "text": "x"}),
            ),
        ] {
            sends(&i, &card, update).await;
            let saved = posted(&i, &card, "agentconfig.soul_saved").await;
            assert_eq!(saved.last().unwrap()["ok"], false, "{why}: {saved:?}");
        }
        assert_eq!(soul_of_j(&i, "j1"), vilago_core::soul::Soul::Default);
        assert_eq!(
            crate::souls::soul_of(&i.home, &InstanceKey::new("sam", "s1")),
            vilago_core::soul::Soul::Default
        );
        assert!(
            vilago_core::Edits::open(&i.home)
                .unwrap()
                .read_all()
                .unwrap()
                .is_empty(),
            "refused before anything is recorded"
        );

        // **And while another change to it is being made.**
        let key = InstanceKey::new("yuki", "j1");
        vilago_core::Edits::open(&i.home)
            .unwrap()
            .chosen_in_card(
                &yuki(),
                &key.agent,
                &seat_of(&i.st.registry, &key).unwrap(),
                vilago_core::edits::Changes {
                    effort: Some("high".into()),
                    ..Default::default()
                },
                (card.account, card.msg),
            )
            .unwrap();
        sends(&i, &card, soul_set("j1", None, Some("Be brief."))).await;
        let saved = posted(&i, &card, "agentconfig.soul_saved").await;
        assert!(
            saved.last().unwrap()["reason"]
                .as_str()
                .unwrap()
                .contains("still being made"),
            "{saved:?}"
        );
        assert_eq!(soul_of_j(&i, "j1"), vilago_core::soul::Soul::Default);
    }

    /// **A save the tick settles tells the card as a save**, not as a
    /// setting's result -- the crash between recording and writing, or the
    /// tick winning the race.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_soul_save_settled_by_the_tick_is_told_as_one() {
        let (mut i, _) = a_home("ac-soul-tick", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let key = InstanceKey::new("yuki", "j1");
        vilago_core::Edits::open(&i.home)
            .unwrap()
            .chosen_in_card(
                &yuki(),
                &key.agent,
                &seat_of(&i.st.registry, &key).unwrap(),
                vilago_core::edits::Changes {
                    soul: Some("Be brief.".into()),
                    soul_was: Some(vilago_core::soul::Soul::Default),
                    ..Default::default()
                },
                (card.account, card.msg),
            )
            .unwrap();
        tick(&mut i).await;
        assert_eq!(
            soul_of_j(&i, "j1"),
            vilago_core::soul::Soul::Text("Be brief.".into())
        );
        let saved = posted(&i, &card, "agentconfig.soul_saved").await;
        assert_eq!(saved.len(), 1, "{saved:?}");
        assert_eq!(saved[0]["ok"], true);
        assert!(posted(&i, &card, "agentconfig.result").await.is_empty());
    }

    /// Every `json example=<name>` block of the wire format document.
    fn golden() -> std::collections::BTreeMap<String, serde_json::Value> {
        let doc = include_str!("../../../docs/agent-config-wire-format.md");
        doc.split("```json example=")
            .skip(1)
            .map(|b| {
                let (name, rest) = b.split_once('\n').unwrap();
                let body = rest.split_once("```").unwrap().0;
                (name.trim().to_string(), serde_json::from_str(body).unwrap())
            })
            .collect()
    }

    /// **What the harness posts is the wire format's golden examples**, the
    /// same blocks the card's own tests read, and what the card sends parses.
    #[test]
    fn the_harness_speaks_the_golden_examples() {
        let ex = golden();
        assert_eq!(ex.len(), 59, "{:?}", ex.keys());
        // **Make visitor** (#971 §2.3; PR 2b): the answer is the example's
        // shape, the tap carries what the handler reads, and the facts'
        // lines are the shapes the harness builds.
        let keys_of = |v: &serde_json::Value| -> Vec<String> {
            v.as_object().unwrap().keys().cloned().collect()
        };
        assert_eq!(
            keys_of(&crate::visiting::result_json("r", true, "x")),
            keys_of(&ex["visitor_result"])
        );
        for k in ["v", "kind", "request", "group", "key"] {
            assert!(ex["visitor_make"].get(k).is_some(), "visitor_make has {k}");
        }
        let sorted = |v: &serde_json::Value| {
            let mut k = keys_of(v);
            k.sort();
            k
        };
        assert_eq!(
            sorted(&ex["facts_visitors"]["visitors"][0]),
            ["groups", "name", "since"]
        );
        assert_eq!(
            sorted(&ex["facts_visitors"]["unidentified"][0]),
            [
                "address",
                "group",
                "group_name",
                "key",
                "name",
                "visitor_in"
            ]
        );
        // **Tools** (#1152): the harness's `tools` are the example's shape.
        let t = crate::tools_facts::of(
            &vilago_core::test_support::scratch("golden-tools"),
            &[(
                "Claude Code".into(),
                "2.1.0".into(),
                "agents run on it".into(),
            )],
        );
        assert_eq!(sorted(&t), sorted(&ex["facts_tools"]["tools"]));
        assert_eq!(
            sorted(&t["harness"][0]),
            sorted(&ex["facts_tools"]["tools"]["harness"][0])
        );
        // **Delete a scheduled job** (#965): what the harness answers is the
        // example's shape, and the tap carries what the handler reads.
        let keys_of = |v: &serde_json::Value| -> Vec<String> {
            v.as_object().unwrap().keys().cloned().collect()
        };
        assert_eq!(
            keys_of(&crate::jobs::result_json("r", "s4", true, "x")),
            keys_of(&ex["schedule_result"])
        );
        for k in ["v", "kind", "request", "id"] {
            assert!(
                ex["schedule_delete"].get(k).is_some(),
                "schedule_delete has {k}"
            );
        }
        // **Edit one** (#1045): the tap carries what the handler reads, and
        // its timing, and the facts' jobs', are ones this build reads.
        for k in ["v", "kind", "request", "id", "prompt", "timing"] {
            assert!(
                ex["schedule_edit"].get(k).is_some(),
                "schedule_edit has {k}"
            );
        }
        serde_json::from_value::<vilago_core::Timing>(ex["schedule_edit"]["timing"].clone())
            .expect("schedule_edit's timing");
        for job in ex["facts_seat"]["jobs"].as_array().unwrap() {
            serde_json::from_value::<Option<vilago_core::Timing>>(job["timing"].clone())
                .unwrap_or_else(|e| panic!("{job}: {e}"));
        }
        // **The Watching tab** (#1987, step 6): the tap carries what the
        // handler reads, and the answers are the examples' shapes.
        for k in ["v", "kind", "request", "id"] {
            assert!(ex["watch_pause"].get(k).is_some(), "watch_pause has {k}");
        }
        for k in ["v", "kind", "request", "id", "ok", "said"] {
            assert!(ex["watch_result"].get(k).is_some(), "watch_result has {k}");
        }
        let w = &ex["facts_seat"]["watching"][0];
        let wk = [
            "id",
            "group",
            "agent",
            "agent_name",
            "state",
            "why",
            "instruction",
            "directly",
            "corrections",
            "used",
            "kept",
        ];
        assert_eq!(keys_of(w).len(), wk.len(), "{w}");
        for k in wk {
            assert!(w.get(k).is_some(), "facts' watching has {k}");
        }
        for k in ["id", "kind", "rule", "example"] {
            assert!(w["corrections"][0].get(k).is_some(), "a correction has {k}");
        }
        let day = &ex["watch_day_result"]["days"][0];
        let item = &ex["watch_skipped_result"];
        let sk = crate::watching::skipped_json(
            &vilago_core::test_support::scratch("golden-watching"),
            &vilago_core::watches::Watch {
                id: vilago_core::watches::WatchId("w3".into()),
                human: HumanId("yuki".into()),
                agent: AgentId("j1".into()),
                conv: ConvId("g".into()),
                name: "Family".into(),
                instruction: "x".into(),
                state: vilago_core::watches::State::On,
                paused_why: None,
                since: 0,
                cursor: 0,
                note: None,
                corrections: Vec::new(),
                directly: true,
                pauses: Vec::new(),
                ended: None,
            },
            0,
            1,
        );
        for k in ["from", "more", "total", "older", "items"] {
            assert!(
                sk.get(k).is_some() && item.get(k).is_some(),
                "skipped has {k}"
            );
        }
        for k in [
            "id",
            "day",
            "read",
            "told",
            "close",
            "skipped",
            "tags",
            "unread",
            "cant",
            "close_calls",
            "note",
        ] {
            assert!(day.get(k).is_some(), "the day has {k}");
        }
        // **Invite someone** (#966): the answer is the example's shape, and
        // the tap carries what the handler reads -- and no name.
        assert_eq!(
            keys_of(&crate::village::result_json(
                "r",
                true,
                Some("l"),
                Some(1),
                "x"
            )),
            keys_of(&ex["invite_result"])
        );
        for k in ["v", "kind", "request"] {
            assert!(
                ex["invite_request"].get(k).is_some(),
                "invite_request has {k}"
            );
        }
        assert!(ex["invite_request"].get("name").is_none(), "no name (Yuki)");
        // **The service list's signing key** (#2074): the answer and the facts
        // are the examples' shape, and each tap carries what the handler
        // reads.
        assert_eq!(
            keys_of(&crate::signing::result_json("r", true, "x")),
            keys_of(&ex["signing_result"])
        );
        let signing = vilago_core::test_support::scratch("golden-signing");
        let (yuki, mia) = (
            vilago_core::HumanId("yuki".into()),
            vilago_core::HumanId("mia".into()),
        );
        crate::signing::make(&signing, &yuki, true, 1).unwrap();
        crate::signing::make(&signing, &mia, false, 1).unwrap();
        // **Each person's own key** (#2112 PR B): the operator's facts with
        // the service list's part, another person's without it.
        let yukis = crate::signing::key_facts(&signing, &yuki, true, "Yuki", "yuki@example.org");
        assert_eq!(sorted(&yukis), sorted(&ex["facts_signing"]["signing"]));
        assert_eq!(
            sorted(&crate::signing::key_facts(
                &signing,
                &mia,
                false,
                "Mia",
                "mia@example.org"
            )),
            sorted(&ex["facts_signing_person"]["signing"])
        );
        assert_eq!(ex["facts_seat"]["signing"], serde_json::Value::Null);
        for (example, fields) in [
            ("signing_make", &["v", "kind", "request"][..]),
            ("signing_forget", &["v", "kind", "request", "public"][..]),
            ("signing_ask_again", &["v", "kind", "request", "agent"][..]),
        ] {
            for k in fields {
                assert!(ex[example].get(*k).is_some(), "{example} has {k}");
            }
        }
        // The icon (#846): what the harness answers has the examples' shape.
        let keys = |v: &serde_json::Value| -> Vec<String> {
            v.as_object().unwrap().keys().cloned().collect()
        };
        assert_eq!(
            keys(&icon_saved_json("r", "j2", Ok(()))),
            keys(&ex["icon_saved"])
        );
        assert_eq!(
            keys(&icon_saved_json("r", "j2", Err("x"))),
            keys(&ex["icon_saved_refused"])
        );
        for k in ["request", "agent", "mode"] {
            assert!(ex["icon"].get(k).is_some(), "icon has {k}");
        }
        // Pause, resume and remove (#2214): the taps are read by the kinds
        // the harness takes, and what it answers has the examples' shape.
        use crate::paused::Want;
        for (example, want) in [
            ("pause", Want::Pause),
            ("resume", Want::Resume),
            ("remove", Want::Remove),
        ] {
            let kind = ex[example]["kind"].as_str().unwrap();
            assert_eq!(pause_kind(kind), Some(want), "{example}");
            assert!(ex[example].get("agent").is_some());
        }
        assert_eq!(ex["remove"]["typed"], ex["remove"]["agent"]);
        assert_eq!(
            keys(&changed_json("j2", Want::Pause, Ok(()))),
            keys(&ex["changed"])
        );
        assert_eq!(
            keys(&changed_json("j2", Want::Remove, Err("x"))),
            keys(&ex["changed_refused"])
        );
        assert_eq!(changed_json("j2", Want::Remove, Ok(()))["what"], "remove");
        for k in ["agent", "groups", "tasks", "jobs", "last"] {
            assert!(ex["removal"].get(k).is_some(), "removal has {k}");
        }
        // The Job (#802): the sha is the one the harness computes for the
        // example's title and details, and what it posts has the examples'
        // shape.
        assert_eq!(
            job_sha(ex["job"]["title"].as_str(), ex["job"]["details"].as_str()),
            ex["job"]["sha"].as_str().map(str::to_string)
        );
        assert_eq!(ex["job_saved"]["sha"], ex["job"]["sha"]);
        let j2 = InstanceKey::new("yuki", "j2");
        let why = ex["job_saved_refused"]["reason"].as_str().unwrap();
        assert_eq!(
            job_saved_json(Path::new("/nonexistent"), &j2, Err(why)),
            ex["job_saved_refused"]
        );
        for (name, ours) in [
            ("job", job_json(Path::new("/nonexistent"), &j2)),
            (
                "job_saved",
                job_saved_json(Path::new("/nonexistent"), &j2, Ok(())),
            ),
        ] {
            let keys = |v: &serde_json::Value| -> Vec<String> {
                v.as_object().unwrap().keys().cloned().collect()
            };
            assert_eq!(keys(&ours), keys(&ex[name]), "{name}");
            assert_eq!(ours["kind"], ex[name]["kind"], "{name}");
        }
        // A seat card's agent carries an Agent Config card's fields, and its
        // Job and standing yeses besides.
        let fields = |v: &serde_json::Value| -> std::collections::BTreeSet<String> {
            v.as_object().unwrap().keys().cloned().collect()
        };
        let mut seat_agent = fields(&ex["facts"]["agents"][0]);
        seat_agent.extend(["job".to_string(), "standing".to_string()]);
        assert_eq!(fields(&ex["facts_seat"]["agents"][0]), seat_agent);
        assert_eq!(ex["facts_seat"]["seat"], "j1");
        for k in ["agent", "was", "title", "details"] {
            assert!(ex["job_set"].get(k).is_some(), "job_set has {k}");
        }
        assert_eq!(ex["ask_job"]["kind"], "agentconfig.ask_job");
        // A new agent (#804): what the harness posts is the examples.
        let req = ex["create"]["request"].as_str().unwrap();
        let j3 = vilago_core::AgentId("j3".into());
        assert_eq!(created_json(req, Ok((&j3, "Tri - j3"))), ex["created"]);
        let why = ex["created_refused"]["reason"].as_str().unwrap();
        assert_eq!(created_json(req, Err(why)), ex["created_refused"]);
        assert_eq!(ex["creating"]["request"], ex["create"]["request"]);
        // The soul (#662): what the harness posts has the examples' shape.
        let j2 = InstanceKey::new("yuki", "j2");
        let why = ex["soul_saved_refused"]["reason"].as_str().unwrap();
        assert_eq!(
            soul_saved_json(Path::new("/nonexistent"), &j2, Err(why)),
            ex["soul_saved_refused"]
        );
        for (name, ours) in [
            ("soul", soul_json(Path::new("/nonexistent"), &j2)),
            (
                "soul_saved",
                soul_saved_json(Path::new("/nonexistent"), &j2, Ok(())),
            ),
        ] {
            let keys = |v: &serde_json::Value| -> Vec<String> {
                v.as_object().unwrap().keys().cloned().collect()
            };
            assert_eq!(keys(&ours), keys(&ex[name]), "{name}");
            assert_eq!(ours["kind"], ex[name]["kind"], "{name}");
        }
        let now = Setting {
            provider: "openrouter".into(),
            model: Some("deepseek/deepseek-v4.1-flash".into()),
            effort: Some("high".into()),
        };
        assert_eq!(result_json("j2", Ok(&now)), ex["result_ok"]);
        let why = ex["result_refused"]["reason"].as_str().unwrap();
        assert_eq!(result_json("j2", Err(why)), ex["result_refused"]);
        // **The example's prices are micro-dollars** (#1663), the card's form;
        // the harness holds dollars, so they are divided before the offer is
        // built. Everything else in the example is what the harness writes.
        let in_dollars = |m: &serde_json::Value| {
            let mut m = m.clone();
            if let Some(price) = m.get("price") {
                let dollars = |v: &serde_json::Value| v.as_u64().map(|u| u as f64 / 1e6);
                m["price"] = serde_json::json!({
                    "input": dollars(&price["input"]),
                    "output": dollars(&price["output"]),
                });
            }
            m
        };
        let offered = crate::catalogues::Offered {
            models: ex["models"]["models"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| crate::catalogues::Offer {
                    model: serde_json::from_value(in_dollars(m)).unwrap(),
                    efforts: m["efforts"]
                        .as_array()
                        .map(|a| a.iter().map(|e| e.as_str().unwrap().to_string()).collect()),
                    measured: m["measured"] == true,
                })
                .collect(),
            fetched_at: ex["models"]["fetched_at"].as_u64(),
            error: None,
            speeds: ex["models"]["speeds"] == true,
        };
        assert_eq!(models_json("openrouter", Ok(offered)), ex["models"]);
        let failed = ex["models_failed"]["error"].as_str().unwrap();
        assert_eq!(
            models_json("openrouter", Err(anyhow::anyhow!("{failed}"))),
            ex["models_failed"]
        );
        assert_eq!(
            setting_from(&ex["apply"]["was"]),
            Some(Setting {
                provider: "openrouter".into(),
                model: Some("z-ai/glm-5.3-flash".into()),
                effort: None,
            })
        );
        assert_eq!(setting_from(&ex["apply"]["to"]), Some(now));
        assert_eq!(ex["ask_models"]["kind"], "agentconfig.ask_models");
        assert_eq!(ex["ask_facts"]["kind"], "agentconfig.ask_facts");
        // The card's choices are read, and kept in the shape the facts send
        // back (#625).
        // Speeds (#632): the answer is the example's, and the ask names
        // models.
        let speeds: std::collections::BTreeMap<String, Option<crate::speeds::Speed>> =
            serde_json::from_value(ex["speeds"]["speeds"].clone()).unwrap();
        assert_eq!(speeds_json("openrouter", Ok(speeds)), ex["speeds"]);
        assert!(ex["ask_speeds"]["models"].is_array());
        let kept = Prefs::from_update(&ex["prefs"]["prefs"]).expect("read");
        assert_eq!(serde_json::to_value(kept).unwrap(), ex["prefs"]["prefs"]);
        assert_eq!(ex["facts"]["prefs"], ex["prefs"]["prefs"]);
    }

    /// What the Tasks app's New agent flow sends (#804): `row` is the task
    /// row it was opened from, if any.
    fn create(request: &str, title: &str, provider: &str, row: Option<&str>) -> serde_json::Value {
        let mut p = serde_json::json!({
            "v": 1, "kind": "agentconfig.create", "request": request, "title": title,
            "details": "Expertise includes Rust and the Delta Chat core.",
            "provider": provider, "model": null,
        });
        if let Some(r) = row {
            p["row"] = r.into();
        }
        p
    }

    fn proposals(i: &Install) -> Vec<vilago_core::Pending> {
        vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .pending()
            .unwrap()
    }

    /// A row j1 raised for Yuki in their one-to-one, as the welcome's
    /// "make a new agent" is.
    fn a_row(i: &Install) -> vilago_core::TaskId {
        let key = InstanceKey::new("yuki", "j1");
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: seat_of(&i.st.registry, &key).unwrap(),
                by: Some(vilago_core::Party::Agent { instance: key }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer("chat".into()),
                to: vilago_core::Party::Human { human: yuki() },
                note: Some("Choose what it is for.".into()),
                ..Default::default()
            })
            .unwrap()
            .id
    }

    /// `agent` proposes a new agent for `person`, put to them: its seq.
    async fn proposed(i: &Install, person: &str, agent: &str) -> u64 {
        let p = vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .propose(
                &vilago_core::HumanId(person.into()),
                &vilago_core::AgentId(agent.into()),
                &ConvId("crew".into()),
                "a tester",
                false,
                Default::default(),
                &vilago_core::TurnId::message("ask@x"),
                Some("router"),
                None,
            )
            .unwrap();
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        p.seq
    }

    /// A Create from the flow that `#new-agent~create-<seq>` opened.
    fn naming(mut p: serde_json::Value, seq: u64) -> serde_json::Value {
        p["create"] = format!("provision:{seq}").into();
        p
    }

    fn open_to(i: &Install, seq: u64, person: &str) -> bool {
        vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .proposals()
            .open_to(seq, &vilago_core::HumanId(person.into()))
            .unwrap()
    }

    /// What `request`'s Create was told it came to, when refused.
    async fn refused_for(i: &Install, card: &Card, request: &str) -> Option<String> {
        posted(i, card, "agentconfig.created")
            .await
            .into_iter()
            .find(|p| p["request"] == request && p["ok"] == false)
            .map(|p| p["reason"].as_str().unwrap_or("").to_string())
    }

    /// **Made in the New agent flow, what the agent proposed is settled**
    /// (#840, LLD §3.6): one agent, and a chat `1` afterwards makes nothing
    /// more.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_proposed_new_agent_made_in_the_flow_is_settled_and_a_one_makes_nothing() {
        let (i, _) = a_home("ac-new-proposed", "").await;
        let seq = proposed(&i, "yuki", "j1").await;
        let card = asked(&i, "yuki", "j1", None).await;
        sends(
            &i,
            &card,
            naming(create("ab12", "a tester", "router", None), seq),
        )
        .await;
        assert_eq!(refused_for(&i, &card, "ab12").await, None);
        assert!(!open_to(&i, seq, "yuki"), "settled");
        assert_eq!(
            vilago_core::Provisioning::open(&i.home)
                .unwrap()
                .proposals()
                .settled_how(seq)
                .unwrap(),
            Some(vilago_core::proposals::Settled::Because(
                "made in the New agent flow".into()
            ))
        );
        assert_eq!(proposals(&i).len(), 1, "the one the card made");
        let q = vilago_core::Questions::open(&i.home)
            .unwrap()
            .find_ref(&format!("provision:{seq}"))
            .unwrap()
            .unwrap()
            .0;
        let (_, taken) = crate::questions::decided(
            &i.home,
            &i.st,
            &InstanceKey::new("yuki", "j1"),
            &q,
            true,
            false,
        )
        .unwrap();
        assert!(!taken, "a 1 afterwards answers nothing");
        assert_eq!(proposals(&i).len(), 1, "and makes nothing");
    }

    /// **An envoy from the New agent flow** (#971 PR 3a): asked as one,
    /// never on Codex, and a kind that is neither is refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_flow_makes_an_envoy_never_on_codex() {
        let (i, _) = a_home(
            "ac-new-envoy",
            "[providers.cx]\nkind = \"codex\"\nmodel = \"gpt-5\"\n",
        )
        .await;
        let card = asked(&i, "yuki", "j1", None).await;
        let with = |request: &str, provider: &str, envoy: serde_json::Value| {
            let mut p = create(request, "Door", provider, None);
            p["envoy"] = envoy;
            p
        };
        sends(&i, &card, with("ab12", "router", true.into())).await;
        assert_eq!(refused_for(&i, &card, "ab12").await, None);
        let told = posted(&i, &card, "agentconfig.created").await;
        assert_eq!(
            proposals(&i)
                .last()
                .unwrap_or_else(|| panic!("asked: {told:?}"))
                .kind,
            vilago_core::AgentKind::Envoy
        );
        sends(&i, &card, with("cd34", "cx", true.into())).await;
        let why = refused_for(&i, &card, "cd34").await.expect("refused");
        assert!(why.contains("An envoy can't run on cx"), "{why}");
        sends(&i, &card, with("ef56", "router", "wizard".into())).await;
        let why = refused_for(&i, &card, "ef56").await.expect("refused");
        assert!(why.contains("an agent or an envoy"), "{why}");
        assert_eq!(proposals(&i).len(), 1, "the envoy alone");
    }

    /// **An envoy's Job is at most a page** (#971 transparency, Yuki
    /// 2026-10-20): New agent refuses one longer, and makes an agent with
    /// the same details.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_flow_refuses_an_envoy_a_long_job() {
        let (i, _) = a_home("ac-new-envoy-long", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let long = "a".repeat(vilago_core::edits::MAX_ENVOY_JOB_CHARS + 1);
        let with = |request: &str, envoy: bool| {
            let mut p = create(request, "Door", "router", None);
            p["details"] = long.clone().into();
            if envoy {
                p["envoy"] = true.into();
            }
            p
        };
        sends(&i, &card, with("ab12", true)).await;
        let why = refused_for(&i, &card, "ab12").await.expect("refused");
        assert!(why.contains("3001 characters"), "{why}");
        assert!(proposals(&i).is_empty(), "no envoy");
        sends(&i, &card, with("cd34", false)).await;
        assert_eq!(refused_for(&i, &card, "cd34").await, None);
    }

    /// **An envoy's group, picked in New agent** (#971 dedicated envoys,
    /// design §1): a Create's `group` is for an envoy only, and only one of
    /// its person's groups with an agent of theirs in it; the one picked is
    /// kept for its making.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_create_names_its_group_only_for_an_envoy_and_only_a_listed_one() {
        let (i, _) = a_home("ac-new-envoy-group", "").await;
        let trip = i.group("yuki", "Trip", &["j1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.deliver().await;
        let trip_id = crate::dc::chat(i.person("yuki"), trip).await.unwrap().grpid;
        let card = asked(&i, "yuki", "j1", None).await;
        let with = |request: &str, envoy: bool, group: &str| {
            let mut p = create(request, "Trip envoy", "router", None);
            if envoy {
                p["envoy"] = true.into();
            }
            p["group"] = group.into();
            p
        };
        sends(&i, &card, with("ab12", false, &trip_id)).await;
        let why = refused_for(&i, &card, "ab12").await.expect("refused");
        assert!(why.contains("Only an envoy"), "{why}");
        sends(&i, &card, with("cd34", true, "not-a-group")).await;
        let why = refused_for(&i, &card, "cd34").await.expect("refused");
        assert!(why.contains("isn't one of yours"), "{why}");
        assert!(proposals(&i).is_empty(), "made");
        for r in ["ab12", "cd34"] {
            assert_eq!(
                crate::envoy_group::chosen_for(&i.home, &yuki(), Some(r)),
                Ok(None),
                "a refused Create kept its group"
            );
        }
        // A group with Yuki's j1 in it, but not Yuki (deploy's review of #1162).
        let sams = i.group("sam", "Sam's", &["j1"]).await;
        i.says("sam", sams, "hello").await;
        i.deliver().await;
        let sams_id = crate::dc::chat(i.person("sam"), sams).await.unwrap().grpid;
        sends(&i, &card, with("ab34", true, &sams_id)).await;
        let why = refused_for(&i, &card, "ab34").await.expect("refused");
        assert!(why.contains("isn't one of yours"), "{why}");
        assert_eq!(
            crate::envoy_group::chosen_for(&i.home, &yuki(), Some("ab34")),
            Ok(None)
        );
        sends(&i, &card, with("ef56", true, &trip_id)).await;
        assert_eq!(refused_for(&i, &card, "ef56").await, None);
        assert_eq!(
            crate::envoy_group::chosen_for(&i.home, &yuki(), Some("ef56")),
            Ok(Some(trip_id))
        );
    }

    /// **A `1` first, and Create is refused**: one agent.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_one_first_and_create_is_refused() {
        let (i, _) = a_home("ac-new-one-first", "").await;
        let seq = proposed(&i, "yuki", "j1").await;
        vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .answer(seq, &yuki(), true)
            .unwrap();
        let card = asked(&i, "yuki", "j1", None).await;
        sends(
            &i,
            &card,
            naming(create("ab12", "a tester", "router", None), seq),
        )
        .await;
        let why = refused_for(&i, &card, "ab12").await.expect("refused");
        assert!(why.contains("already answered"), "{why}");
        assert_eq!(proposals(&i).len(), 1, "only the one the 1 made");
    }

    /// **A second Create, with a new request, is refused**: the proposal is
    /// made once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_create_of_one_proposal_is_refused() {
        let (i, _) = a_home("ac-new-twice", "").await;
        let seq = proposed(&i, "yuki", "j1").await;
        let card = asked(&i, "yuki", "j1", None).await;
        sends(
            &i,
            &card,
            naming(create("ab12", "a tester", "router", None), seq),
        )
        .await;
        sends(
            &i,
            &card,
            naming(create("cd34", "a tester", "router", None), seq),
        )
        .await;
        let why = refused_for(&i, &card, "cd34").await.expect("refused");
        assert!(why.contains("already answered"), "{why}");
        assert_eq!(proposals(&i).len(), 1);
    }

    /// **A new agent proposed for a group starts in it** (2c's final review),
    /// made in the flow as by a chat `1`: the room it was asked for in, not a
    /// one-to-one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_proposed_group_agent_made_in_the_flow_keeps_its_room() {
        let (i, _) = a_home("ac-new-room", "").await;
        let p = vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .propose(
                &yuki(),
                &vilago_core::AgentId("j1".into()),
                &ConvId("crew".into()),
                "a tester",
                true,
                Default::default(),
                &vilago_core::TurnId::message("ask@x"),
                Some("router"),
                None,
            )
            .unwrap();
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let card = asked(&i, "yuki", "j1", None).await;
        sends(
            &i,
            &card,
            naming(create("ab12", "a tester", "router", None), p.seq),
        )
        .await;
        let made = proposals(&i);
        assert_eq!(made.len(), 1, "{made:?}");
        assert!(made[0].room, "it starts in the room");
        assert_eq!(made[0].conv, ConvId("crew".into()));
    }

    /// **An envoy proposed for a group, made for one picked** (#971
    /// dedicated envoys; PR 2's review, I1): it starts in its one-to-one with
    /// its person, and is added to the group picked, not the room it was
    /// proposed in.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_proposed_group_envoy_made_for_a_group_starts_in_its_one_to_one() {
        let (i, _) = a_home("ac-new-room-envoy", "").await;
        let trip = i.group("yuki", "Trip", &["j1", "sam"]).await;
        i.says("yuki", trip, "hello").await;
        i.deliver().await;
        let trip_id = crate::dc::chat(i.person("yuki"), trip).await.unwrap().grpid;
        let p = vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .propose(
                &yuki(),
                &vilago_core::AgentId("j1".into()),
                &ConvId("crew".into()),
                "a tester",
                true,
                Default::default(),
                &vilago_core::TurnId::message("ask@x"),
                Some("router"),
                None,
            )
            .unwrap();
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        let card = asked(&i, "yuki", "j1", None).await;
        let mut c = naming(create("ab12", "a tester", "router", None), p.seq);
        c["envoy"] = true.into();
        c["group"] = trip_id.clone().into();
        sends(&i, &card, c).await;
        assert_eq!(refused_for(&i, &card, "ab12").await, None);
        let made = proposals(&i);
        assert_eq!(made.len(), 1, "{made:?}");
        assert!(!made[0].room, "in the room it was proposed in");
        assert_eq!(
            Some(made[0].conv.clone()),
            crate::rooms::seat_of(&i.st.registry, &InstanceKey::new("yuki", "j1"))
        );
    }

    /// **Only its own person, from the seat of the agent that proposed it**:
    /// Sam's proposal, or j2's, named on Yuki's card with j1, is refused, and
    /// stays open.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_proposal_not_this_seats_is_refused() {
        let (i, _) = a_home("ac-new-not-yours", "").await;
        let sams = proposed(&i, "sam", "s1").await;
        let j2s = proposed(&i, "yuki", "j2").await;
        let card = asked(&i, "yuki", "j1", None).await;
        for (request, seq, who) in [("ab12", sams, "sam"), ("cd34", j2s, "yuki")] {
            sends(
                &i,
                &card,
                naming(create(request, "a tester", "router", None), seq),
            )
            .await;
            let why = refused_for(&i, &card, request).await.expect("refused");
            assert!(why.contains("not yours"), "{why}");
            assert!(open_to(&i, seq, who), "still open");
        }
        assert!(proposals(&i).is_empty(), "nothing made");
    }

    /// **A new agent asked for on the card is recorded as a proposal Yuki has
    /// said yes to** (#804), with its Job, the card to tell and the row it
    /// began from, and the card is told it is recorded. The same request
    /// again records nothing more and is told the same.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_agent_from_the_card_is_recorded_as_a_yes() {
        let (i, _) = a_home("ac-new", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        sends(
            &i,
            &card,
            create("ab12", "Delta Chat developer", "router", Some("t5")),
        )
        .await;
        let told = posted(&i, &card, "agentconfig.creating").await;
        assert_eq!(
            told,
            [
                serde_json::json!({"v": 1, "kind": "agentconfig.creating", "request": "ab12", "stage": "recorded"})
            ]
        );
        let p = proposals(&i);
        assert_eq!(p.len(), 1, "{p:?}");
        let p = &p[0];
        assert_eq!((p.human.0.as_str(), p.asked_by.0.as_str()), ("yuki", "j1"));
        assert_eq!(
            p.conv,
            seat_of(&i.st.registry, &InstanceKey::new("yuki", "j1")).unwrap()
        );
        assert_eq!(
            (p.provider.as_deref(), p.model.as_deref()),
            (Some("router"), None)
        );
        assert!(!p.room, "it is made in a chat of its own");
        let job = p.job.as_ref().expect("a Job");
        assert_eq!(job.title, "Delta Chat developer");
        assert_eq!(
            job.details,
            "Expertise includes Rust and the Delta Chat core."
        );
        let at = p.card.expect("the card to tell");
        assert_eq!((at.account, at.msg), (card.account, card.msg));
        assert_eq!(
            (p.request.as_deref(), p.row.as_deref()),
            (Some("ab12"), Some("t5"))
        );
        // Never asked: the tap was the yes.
        let dm = i.one_to_one("yuki", "j1").await;
        let before = i.texts("yuki", dm).await;
        crate::questions::ask_questions(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st))
            .await
            .unwrap();
        i.deliver().await;
        assert_eq!(i.texts("yuki", dm).await, before, "a question was posted");
        sends(
            &i,
            &card,
            create("ab12", "Delta Chat developer", "router", Some("t5")),
        )
        .await;
        assert_eq!(
            proposals(&i).len(),
            1,
            "the same request makes nothing more"
        );
        let told = posted(&i, &card, "agentconfig.creating").await;
        assert_eq!(told.len(), 2);
        assert_eq!(told[1], told[0]);
    }

    /// **What the card cannot have is refused, with why, and nothing is
    /// recorded** (#804).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_agent_the_card_cannot_have_is_refused() {
        let (i, _) = a_home("ac-new-no", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let mut model = create("m1", "Tutor", "router", None);
        model["model"] = 5.into();
        let mut untitled = create("u1", "Tutor", "router", None);
        untitled.as_object_mut().unwrap().remove("title");
        let cases = [
            (
                "no request",
                create("", "Tutor", "router", None),
                "a request I cannot read",
            ),
            (
                "a request that is not letters and digits",
                create("a-b", "Tutor", "router", None),
                "a request I cannot read",
            ),
            (
                "a request over 64",
                create(&"a".repeat(65), "Tutor", "router", None),
                "a request I cannot read",
            ),
            ("no title", untitled, "a request I cannot read"),
            (
                "a model that is not a string",
                model,
                "a model I cannot read",
            ),
            (
                "an empty title",
                create("e1", "  ", "router", None),
                "its job title is empty",
            ),
            (
                "a title on two lines",
                create("t1", "Tutor\nfor Sam", "router", None),
                "the job title",
            ),
            (
                "Sam's own provider",
                create("s1", "Tutor", "sams-own", None),
                "\"sams-own\" is not one of your providers",
            ),
            (
                "no such provider",
                create("n1", "Tutor", "nope", None),
                "\"nope\" is not one of your providers",
            ),
        ];
        for (case, payload, why) in cases {
            let before = posted(&i, &card, "agentconfig.created").await.len();
            sends(&i, &card, payload).await;
            let told = posted(&i, &card, "agentconfig.created").await;
            assert_eq!(told.len(), before + 1, "{case}: answered once");
            let last = told.last().unwrap();
            assert_eq!(last["ok"], false, "{case}");
            assert!(
                last["reason"].as_str().unwrap().contains(why),
                "{case}: {last}"
            );
            assert!(proposals(&i).is_empty(), "{case}: nothing recorded");
        }
        assert!(posted(&i, &card, "agentconfig.creating").await.is_empty());
        // One at a time per person: a second, while the first is being made.
        sends(&i, &card, create("first", "Tutor", "router", None)).await;
        sends(&i, &card, create("second", "Tutor", "router", None)).await;
        let last = posted(&i, &card, "agentconfig.created")
            .await
            .pop()
            .unwrap();
        assert_eq!(last["request"], "second");
        assert!(
            last["reason"]
                .as_str()
                .unwrap()
                .contains("another agent of yours is being made"),
            "{last}"
        );
        assert_eq!(proposals(&i).len(), 1);
    }

    /// **A making that fails tells the card why** (#804): the provider
    /// answers, which the card is told, and the chat account cannot be made
    /// -- a test's relay resolves nowhere -- which it is told too. The
    /// request again is answered with the same.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_agent_that_cannot_be_made_tells_the_card_why() {
        let (mut i, _) = a_home("ac-new-fail", "").await;
        let accounts_before = i.agents_manager().get_all().len();
        let cfg = i.home.join("config.toml");
        let was = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(&cfg, format!("chatmail = \"vilago-test.invalid\"\n{was}")).unwrap();
        let card = asked(&i, "yuki", "j1", None).await;
        let row = a_row(&i);
        sends(&i, &card, create("f1", "Tutor", "router", Some(&row.0))).await;
        let home = i.home.clone();
        let (accounts, st) = i.agents_and_state();
        crate::provision::provision_until_settled(&home, accounts, st, &crate::cli::Lanes::new())
            .await;
        i.deliver().await;
        let stages: Vec<_> = posted(&i, &card, "agentconfig.creating")
            .await
            .iter()
            .map(|p| p["stage"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(stages, ["recorded", "provider"]);
        let told = posted(&i, &card, "agentconfig.created").await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["ok"], false);
        assert!(
            told[0]["reason"]
                .as_str()
                .unwrap()
                .contains("vilago-test.invalid"),
            "{}",
            told[0]
        );
        assert!(proposals(&i).is_empty(), "not tried again");
        // **And the account it was making goes** (#1536, D3).
        assert_eq!(
            i.agents_manager().get_all().len(),
            accounts_before,
            "the account that couldn't be made was left"
        );
        let open = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .row(&row)
            .unwrap()
            .unwrap();
        assert_eq!(
            open.state,
            vilago_core::State::Open,
            "the row it began from stays open"
        );
        sends(&i, &card, create("f1", "Tutor", "router", None)).await;
        let told = posted(&i, &card, "agentconfig.created").await;
        assert_eq!(told.len(), 2);
        assert_eq!(
            told[1], told[0],
            "the request again is told what came of it"
        );
    }

    /// **A room that went silent makes no half agent** (#1536, D3): a
    /// stranger is in the group j1 asked in, so the new agent can't be added
    /// there. Found out before anything is made: no account, no registry
    /// entry, and the request fails saying why. Found out after, the agent
    /// was registered and never met, and Yuki was told there was none.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_room_that_went_silent_makes_no_half_agent() {
        let (mut i, _) = a_home("ac-silent-room", "").await;
        let cfg = i.home.join("config.toml");
        let was = std::fs::read_to_string(&cfg).unwrap();
        std::fs::write(&cfg, format!("chatmail = \"vilago-test.invalid\"\n{was}")).unwrap();
        i.add_stranger("eve").await;
        let group = i.group("yuki", "crew", &["j1", "eve"]).await;
        i.says("yuki", group, "hello crew").await;
        let first = i.deliver().await;
        i.walk(&first).await;
        let grpid = deltachat::chat::Chat::load_from_db(i.person("yuki"), group)
            .await
            .unwrap()
            .grpid;
        let prov = vilago_core::Provisioning::open(&i.home).unwrap();
        let p = prov
            .propose(
                &yuki(),
                &AgentId("j1".into()),
                &vilago_core::ConvId(grpid),
                "the patio",
                true,
                Default::default(),
                &vilago_core::TurnId::message("ask@x"),
                Some("router"),
                None,
            )
            .unwrap();
        prov.asked(p.seq, 1).unwrap();
        prov.answer(p.seq, &yuki(), true).unwrap().expect("a yes");
        let (accounts_before, agents_before) = (
            i.agents_manager().get_all().len(),
            i.st.registry.instances.len(),
        );
        let home = i.home.clone();
        let (accounts, st) = i.agents_and_state();
        crate::provision::provision_until_settled(&home, accounts, st, &crate::cli::Lanes::new())
            .await;
        assert_eq!(
            i.agents_manager().get_all().len(),
            accounts_before,
            "an account"
        );
        assert_eq!(
            i.st.registry.instances.len(),
            agents_before,
            "a registry entry"
        );
        let failed = prov
            .all()
            .unwrap()
            .into_iter()
            .find_map(|e| match e.kind {
                vilago_core::provision::Kind::Failed { reason, .. } => Some(reason),
                _ => None,
            })
            .expect("the request failed");
        assert!(failed.contains("can't take a new agent"), "{failed}");
    }

    /// **A made agent tells the card, once it has said hello, and closes the
    /// row the flow began from** (#804). No test makes a chat account (see
    /// `onboarding::configure`), so the making is recorded as `make_agent`
    /// records it, with j2 as the agent made, and the pass after it -- the
    /// hello -- runs as it does on an install.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_made_agent_tells_the_card_and_closes_its_row() {
        let (mut i, _) = a_home("ac-new-made", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let tasks = vilago_core::Tasks::open(&i.home).unwrap();
        let row = a_row(&i);
        sends(&i, &card, create("m1", "Tutor", "router", Some(&row.0))).await;
        let prov = vilago_core::Provisioning::open(&i.home).unwrap();
        let seq = proposals(&i)[0].seq;
        prov.created(seq, &AgentId("j2".into())).unwrap();
        let home = i.home.clone();
        let (accounts, st) = i.agents_and_state();
        crate::provision::provision_until_settled(&home, accounts, st, &crate::cli::Lanes::new())
            .await;
        i.deliver().await;
        let told = posted(&i, &card, "agentconfig.created").await;
        assert_eq!(
            told,
            [
                serde_json::json!({"v": 1, "kind": "agentconfig.created", "request": "m1", "ok": true,
                "agent": "j2", "name": i.st.registry.shown(&AgentId("j2".into()))})
            ]
        );
        let closed = tasks.row(&row).unwrap().unwrap();
        assert_eq!(closed.state, vilago_core::State::Closed, "{closed:?}");
        assert_eq!(closed.notes.last().unwrap().text, "made j2");
        // **Its hello carried its avatar** (#829): Yuki's chat with it has the
        // picture, with no housekeeping tick run.
        let yukis = i.one_to_one("yuki", "j2").await;
        let yuki = i.person("yuki");
        assert!(
            crate::dc::Chat::load_from_db(yuki, yukis)
                .await
                .unwrap()
                .get_profile_image(yuki)
                .await
                .unwrap()
                .is_some(),
            "the hello reached Yuki without the agent's avatar"
        );
        // Said once: a later pass tells nothing more.
        let (accounts, st) = i.agents_and_state();
        crate::provision::provision_until_settled(&home, accounts, st, &crate::cli::Lanes::new())
            .await;
        assert_eq!(posted(&i, &card, "agentconfig.created").await.len(), 1);
    }

    /// **The row a card names is closed only as its person may close it**
    /// (#804) -- here a row s1 asked of Sam, which Yuki may not -- and a row
    /// id that is not letters and digits is not kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_card_closes_only_a_row_its_person_may_close() {
        let (mut i, _) = a_home("ac-new-row", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let s1 = InstanceKey::new("sam", "s1");
        let tasks = vilago_core::Tasks::open(&i.home).unwrap();
        let sams = tasks
            .create(vilago_core::NewRow {
                conv: seat_of(&i.st.registry, &s1).unwrap(),
                by: Some(vilago_core::Party::Agent { instance: s1 }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer("chat".into()),
                to: vilago_core::Party::Human {
                    human: HumanId("sam".into()),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        sends(&i, &card, create("r1", "Tutor", "router", Some(&sams.0))).await;
        let seq = proposals(&i)[0].seq;
        vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .created(seq, &AgentId("j2".into()))
            .unwrap();
        let home = i.home.clone();
        let (accounts, st) = i.agents_and_state();
        crate::provision::provision_until_settled(&home, accounts, st, &crate::cli::Lanes::new())
            .await;
        assert_eq!(
            posted(&i, &card, "agentconfig.created").await[0]["ok"],
            true
        );
        let row = tasks.row(&sams).unwrap().unwrap();
        assert_eq!(
            row.state,
            vilago_core::State::Open,
            "Yuki may not close Sam's row"
        );
        sends(&i, &card, create("r2", "Tutor", "router", Some("t5; rm"))).await;
        let p = proposals(&i);
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!(p[0].row, None);
    }

    /// **Review focus 5, and LLD test 14's facts**: Mia sees Yuki's Claude
    /// as the founder's, by name, with no path or key of his; Yuki sees it as
    /// his own; and Mia's default is it.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_persons_facts_show_the_founders_by_name_only() {
        let i = Install::new("facts-founder", &[("yuki", &["j1"]), ("mia", &["m1"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.plain]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        crate::providers::ChatProviders::open(&i.home)
            .add(
                &vilago_core::HumanId("yuki".into()),
                "claude-yuki",
                crate::providers::Added::claude("sonnet"),
                10,
            )
            .unwrap();
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let mias = facts_for(
            &i.home,
            &cfg,
            &i.st,
            &vilago_core::HumanId("mia".into()),
            None,
        )
        .unwrap();
        let theirs = mias["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "claude-yuki")
            .expect("Yuki's Claude is on Mia's list")
            .clone();
        assert_eq!(theirs["whose"], "founder");
        assert_eq!(theirs["owner"], "Yuki");
        let text = theirs.to_string();
        assert!(
            !text.contains("secrets") && !text.contains("yuki-claude-yuki"),
            "{text}"
        );
        assert_eq!(mias["default_provider"], "claude-yuki");
        let yukis = facts_for(
            &i.home,
            &cfg,
            &i.st,
            &vilago_core::HumanId("yuki".into()),
            None,
        )
        .unwrap();
        let own = yukis["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "claude-yuki")
            .unwrap()
            .clone();
        assert_eq!(
            (own["whose"].as_str(), own["owner"].is_null()),
            (Some("yours"), true)
        );
    }

    /// **Pause, resume and remove on an agent's page** (#2214), through the
    /// card as it is tapped: what is asked, what is refused, and what the
    /// card is told.
    fn pause_tap(kind: &str, agent: &str) -> serde_json::Value {
        serde_json::json!({"v": 1, "kind": kind, "agent": agent})
    }

    fn remove_tap(agent: &str, typed: &str) -> serde_json::Value {
        serde_json::json!({"v": 1, "kind": "agentconfig.remove", "agent": agent, "typed": typed})
    }

    /// The facts' line for `agent`, from the newest facts the card holds.
    async fn facts_line(i: &Install, card: &Card, agent: &str) -> Option<serde_json::Value> {
        let facts = posted(i, card, "agentconfig.facts").await;
        facts.last()?["agents"]
            .as_array()?
            .iter()
            .find(|a| a["agent"] == agent)
            .cloned()
    }

    /// **A pause is asked on the card, holds at once, and shows in the
    /// facts; a resume undoes it.** Pausing twice asks once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pause_from_the_card_holds_at_once_and_a_resume_lets_go() {
        let (mut i, _) = a_home("ac-pause", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let key = InstanceKey::new("yuki", "j2");
        assert!(!crate::paused::is_paused_in(&i.home, &i.st.registry, &key));
        sends(&i, &card, pause_tap("agentconfig.pause", "j2")).await;
        let told = posted(&i, &card, "agentconfig.changed").await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(
            (told[0]["ok"].clone(), told[0]["what"].clone()),
            (true.into(), "pause".into())
        );
        assert!(
            crate::paused::is_paused_in(&i.home, &i.st.registry, &key),
            "paused before the tick has run"
        );
        let line = facts_line(&i, &card, "j2").await.expect("j2's facts");
        assert_eq!(line["paused"], true, "{line}");
        assert_eq!(facts_line(&i, &card, "j1").await.unwrap()["paused"], false);
        sends(&i, &card, pause_tap("agentconfig.pause", "j2")).await;
        assert_eq!(
            crate::paused::pending(&i.home).len(),
            1,
            "a second pause adds nothing"
        );
        // The tick saves it in the registry, and the request is gone.
        assert!(crate::paused::carry_out(&i.home, &mut i.st));
        assert!(crate::paused::pending(&i.home).is_empty());
        assert!(i.st.registry.is_paused(&key));
        assert!(crate::paused::is_paused_in(&i.home, &i.st.registry, &key));
        sends(&i, &card, pause_tap("agentconfig.resume", "j2")).await;
        assert!(
            !crate::paused::is_paused_in(&i.home, &i.st.registry, &key),
            "resumed at once"
        );
        crate::paused::carry_out(&i.home, &mut i.st);
        assert!(!i.st.registry.is_paused(&key));
        assert!(!std::fs::read_to_string(i.home.join("state.json"))
            .unwrap()
            .contains("paused_at"));
    }

    /// **Only the person's own agents, only with the name typed, and never
    /// the last** (#2214): each refusal is told, and nothing is asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_remove_the_card_may_not_ask_is_refused_and_asks_nothing() {
        let (i, _) = a_home("ac-remove-refused", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let why = |n: usize, told: &[serde_json::Value]| {
            told[n]["reason"].as_str().unwrap_or("").to_string()
        };
        // Not typed, or typed as another.
        sends(&i, &card, remove_tap("j2", "")).await;
        sends(&i, &card, remove_tap("j2", "j1")).await;
        // Sam's agent, from Yuki's card.
        sends(&i, &card, remove_tap("s1", "s1")).await;
        sends(&i, &card, pause_tap("agentconfig.pause", "s1")).await;
        let told = posted(&i, &card, "agentconfig.changed").await;
        assert_eq!(told.len(), 4, "{told:?}");
        assert!(told.iter().all(|t| t["ok"] == false), "{told:?}");
        assert_eq!(why(0, &told), "Type its name to confirm.");
        assert_eq!(why(1, &told), "Type its name to confirm.");
        assert!(why(2, &told).contains("not one of your agents"), "{told:?}");
        assert!(why(3, &told).contains("not one of your agents"), "{told:?}");
        assert!(
            crate::paused::pending(&i.home).is_empty(),
            "nothing was asked"
        );
        // Sam's only agent is his last.
        let sams = asked(&i, "sam", "s1", None).await;
        sends(&i, &sams, remove_tap("s1", "s1")).await;
        let told = posted(&i, &sams, "agentconfig.changed").await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0]["reason"], "Make another agent first.");
        assert!(crate::paused::pending(&i.home).is_empty());
        // And a tap that isn't from the person's own chat isn't answered
        // at all, as every other: `answer` is told `theirs: false`.
        assert!(posted(&i, &card, "agentconfig.removal").await.is_empty());
    }

    /// **What the Remove page asks, answered with this agent's own
    /// counts.**
    #[tokio::test(flavor = "multi_thread")]
    async fn the_remove_page_is_told_what_removing_would_end() {
        let (i, _) = a_home("ac-removal-counts", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let j2 = InstanceKey::new("yuki", "j2");
        let (inst, _) = i.agent("j2");
        vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: seat_of(&i.st.registry, &j2).unwrap(),
                by: Some(vilago_core::Party::Human { human: yuki() }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("a.md").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: inst.key(),
                },
                ..Default::default()
            })
            .unwrap();
        vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create(
                seat_of(&i.st.registry, &j2).unwrap(),
                "0 9 * * *".into(),
                "water".into(),
                true,
                yuki(),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        sends(&i, &card, pause_tap("agentconfig.ask_removal", "j2")).await;
        let told = posted(&i, &card, "agentconfig.removal").await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(
            (
                told[0]["groups"].clone(),
                told[0]["tasks"].clone(),
                told[0]["jobs"].clone(),
                told[0]["last"].clone()
            ),
            (0.into(), 1.into(), 1.into(), false.into()),
            "{told:?}"
        );
    }

    /// The tick's removal steps, again and again, until the request is done.
    async fn removed_by_the_tick(i: &mut Install, who: &str) {
        let home = i.home.clone();
        for _ in 0..80 {
            {
                let (accounts, st) = i.agents_and_state();
                crate::paused::carry_out(&home, st);
                crate::removing::carry_out(&home, accounts, st).await;
            }
            if crate::paused::pending(&home).is_empty() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("{who} was not removed: {:?}", crate::paused::pending(&home));
    }

    /// Every file under `dir`, by path.
    fn files_under(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(files_under(&p));
            } else {
                out.push(p);
            }
        }
        out
    }

    /// **Removing an agent, from the tap to the last step** (#2214): its
    /// open rows are cancelled and the ones it asked for stay open with a
    /// note; its job is deleted; its login copies are gone from what is kept
    /// and what is kept is private; the account and the registry line go; it
    /// comes off a connection's list, which stays a list; and its serial is
    /// never given again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_removed_agent_is_archived_without_its_logins_and_its_serial_is_not_reused() {
        use std::os::unix::fs::PermissionsExt as _;
        let (mut i, _) = a_home("ac-remove", "").await;
        let card = asked(&i, "yuki", "j1", None).await;
        let (j2, j1) = (
            InstanceKey::new("yuki", "j2"),
            InstanceKey::new("yuki", "j1"),
        );
        let (j2_account, _) = (i.agent("j2").0.account, ());
        // Its folder, with a login in two places and something to keep.
        let folder = crate::state::instance_dir(&i.home, &j2);
        std::fs::create_dir_all(folder.join("config/deeper")).unwrap();
        std::fs::write(folder.join("config/.credentials.json"), "token-1").unwrap();
        std::fs::write(folder.join("config/deeper/auth.json"), "token-2").unwrap();
        std::fs::write(folder.join("memory.jsonl"), "remember this\n").unwrap();
        // A row it was asked, and one it asked of j1.
        let tasks = vilago_core::Tasks::open(&i.home).unwrap();
        let seat = seat_of(&i.st.registry, &j2).unwrap();
        let mine = tasks
            .create(vilago_core::NewRow {
                conv: seat.clone(),
                by: Some(vilago_core::Party::Human { human: yuki() }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("a.md").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: j2.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        let asked_of_j1 = tasks
            .create(vilago_core::NewRow {
                conv: seat.clone(),
                by: Some(vilago_core::Party::Agent {
                    instance: j2.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("b.md").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: j1.clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        let job = vilago_core::Schedules::open(&i.home)
            .unwrap()
            .create(
                seat,
                "0 9 * * *".into(),
                "water".into(),
                true,
                yuki(),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        // A connection's list that names j2 alone, and a standing yes for it.
        let caps = vilago_core::home::capabilities_config_dir(&i.home, "yuki");
        let conn = vilago_core::ponto::root(&caps).join("c1");
        std::fs::create_dir_all(&conn).unwrap();
        std::fs::write(conn.join("agents.json"), r#"["j2"]"#).unwrap();
        vilago_core::workasks::Standing::open(&i.home)
            .set(&yuki(), &HumanId("sam".into()), &j2.agent, true)
            .unwrap();

        sends(&i, &card, remove_tap("j2", "j2")).await;
        assert_eq!(
            posted(&i, &card, "agentconfig.changed").await[0]["ok"],
            true
        );
        // Held from the tap, before anything has been done.
        assert!(crate::paused::is_being_removed(&i.home, &j2));
        removed_by_the_tick(&mut i, "j2").await;

        // Gone: its line, its account, its folder.
        assert!(i.st.registry.instances.iter().all(|x| x.agent.0 != "j2"));
        assert!(!i.st.providers.agents.contains_key("yuki/j2"));
        assert!(!folder.exists(), "its folder moved");
        // Kept, privately, and without a login in it.
        let archives: Vec<_> =
            std::fs::read_dir(crate::removing::removed_root(&i.home).join("yuki"))
                .unwrap()
                .flatten()
                .collect();
        assert_eq!(archives.len(), 1);
        let kept = archives[0].path();
        assert!(kept
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("j2-"));
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&kept), 0o700);
        assert_eq!(mode(kept.parent().unwrap()), 0o700);
        assert_eq!(mode(&crate::removing::removed_root(&i.home)), 0o700);
        let kept_files = files_under(&kept);
        for f in &kept_files {
            let name = f.file_name().unwrap().to_str().unwrap();
            assert!(
                !crate::removing::LOGIN_FILES.contains(&name),
                "a login was kept: {f:?}"
            );
        }
        assert!(kept.join("memory.jsonl").exists());
        assert!(kept.join("account/dc.db").exists(), "{kept_files:?}");
        assert_eq!(mode(&kept.join("account/dc.db")), 0o600);
        // Its rows and job.
        let t = vilago_core::Tasks::open(&i.home).unwrap();
        let row = t.row(&mine).unwrap().unwrap();
        assert_eq!(row.state, vilago_core::State::Cancelled);
        assert!(
            row.notes.iter().any(|n| n.text.contains("was removed")),
            "{:?}",
            row.notes
        );
        let other = t.row(&asked_of_j1).unwrap().unwrap();
        assert!(!other.state.is_terminal(), "still open: {:?}", other.state);
        assert!(
            other
                .notes
                .iter()
                .any(|n| n.text.ends_with("which was removed")),
            "{:?}",
            other.notes
        );
        assert!(vilago_core::Schedules::open(&i.home)
            .unwrap()
            .live(vilago_core::now())
            .unwrap()
            .iter()
            .all(|s| s.id != job.id));
        // Off the connection's list, which stays a list.
        let id = vilago_core::ponto::Id::parse("c1").unwrap();
        assert_eq!(vilago_core::ponto::agents_of(&caps, &id), Some(Vec::new()));
        assert!(vilago_core::workasks::Standing::open(&i.home)
            .of(&yuki())
            .is_empty());
        // Nothing waits for an account that is gone, and it is not in the
        // loop's list now.
        assert_eq!(crate::paused::waiting_for(&i.home, j2_account), 0);
        // Its number is not given again, though it was the highest.
        let on_disk = crate::removing::serials_on_disk(&i.home, &yuki());
        assert_eq!(i.st.registry.next_serial_number("j", on_disk), 3);
        assert!(
            crate::removing::folder_exists(&i.home, &yuki(), "j2"),
            "its archive keeps it taken"
        );
    }
}
