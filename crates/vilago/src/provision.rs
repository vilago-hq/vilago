use crate::accounts::AccountMap;
use crate::accounts::ContextOf;
use crate::config;
use crate::credentials::hand_token_on_fd;
use crate::credentials::holds_a_credential;
use crate::credentials::read_oauth_token;
use crate::credentials::seed_credentials;
use crate::dc::Accounts;
use crate::dc::ChatId;
use crate::dc::ContactId;
use crate::dc::Context;
use crate::onboarding::accept_owned_requests;
use crate::onboarding::first_contact;
use crate::reading::first_line;
use crate::rooms::find_by_grpid;
use crate::rooms::reach_conv;
use crate::rooms::InRoom;
use crate::state::dirs_home;
use crate::state::Assignment;
use crate::state::State;
use crate::turn::take_turn_bounded;
use crate::turn::under_base;
use crate::turn_spawned::resolve_agent_bin;
use crate::turn_spawned::turn_seed;
use crate::turn_spawned::Cli;
use crate::turn_types::Phase;
use crate::turn_types::Turn;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use vilago_core::Actor;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Rung;
use vilago_core::Timeline;
use vilago_home::here::Here;
use vilago_tools::Requester;

/// **What a new agent runs on when nothing names a provider** (#996; Yuki,
/// 2026-10-11): the person's newest link, else the founder's when they have
/// nothing of their own (`Choices::newest_link`), else the last thing this
/// person chose, else `Choices::unnamed`. Read by `assignment_for` and by the
/// Setup facts, so the card's New agent flow starts where a chat ask lands.
pub(crate) fn default_for(
    choices: &crate::providers::Choices,
    st: &State,
    human: &vilago_core::HumanId,
) -> Option<Assignment> {
    if let Some(c) = choices.newest_link() {
        return Some(Assignment {
            provider: c.name,
            model: None,
        });
    }
    if let Some(a) = st.providers.last.get(&human.0) {
        return Some(a.clone());
    }
    choices.unnamed().map(|c| Assignment {
        provider: c.name,
        model: None,
    })
}

/// What a new agent runs on: the named provider, else `default_for` --
/// among `choices`, which are this person's and the founder's (#339, #996).
pub(crate) fn assignment_for(
    choices: &crate::providers::Choices,
    st: &State,
    human: &vilago_core::HumanId,
    req: &vilago_core::Pending,
) -> Result<Assignment> {
    // What it runs on, decided here rather than by a default. A named provider
    // is validated before the agent is told it exists; an unnamed one means
    // "the same as the last thing this person asked for", which is what they
    // mean when they do not say.
    Ok(match &req.provider {
        Some(name) => {
            if choices.get(name, None).is_none() {
                bail!(
                    "there is no provider called {name:?} for {}. Defined: {}",
                    human.0,
                    choices.names()
                );
            }
            Assignment {
                provider: name.clone(),
                model: req.model.clone(),
            }
        }
        // **Unnamed: the default** (`default_for`). A model named without a
        // provider still applies, to that one.
        None => {
            let d = default_for(choices, st, human).with_context(|| {
                format!(
                    "nothing says what to run this agent on and there is more than one \
                     provider ({}). Ask for it on a named one.",
                    choices.names()
                )
            })?;
            Assignment {
                provider: d.provider,
                model: req.model.clone().or(d.model),
            }
        }
    })
}

/// The provider an agent would run on, with the model it was asked for.
///
/// Every assignment a person approves -- a new agent's, and a switch -- goes
/// through it.
pub(crate) fn assignment_provider(
    choices: &crate::providers::Choices,
    a: &Assignment,
) -> Result<config::Provider> {
    let p = choices
        .get(&a.provider, a.model.as_deref())
        .with_context(|| {
            format!(
                "there is no provider called {:?} for {}",
                a.provider,
                choices.person().0
            )
        })?
        .provider;
    Ok(p)
}

/// Whether `provider` answers, asked with the credential a turn would use.
///
/// **Not `setup::probe`.** Setup's CLI probe runs the CLI with the host's own
/// login, which is right before any agent exists and wrong here: a claude
/// provider with `oauth_token_file` runs every turn on that token, and a
/// probe on the host login would say yes for a token that is expired.
///
/// - **openai-compatible:** one generation, the same call setup makes.
/// - **claude-code with a token file:** `claude -p` with the token on a
///   descriptor and an empty config directory, so no host login can answer
///   in its place.
/// - **claude-code without one:** the login `seed_credentials` would copy,
///   copied into an empty directory, then the same `-p`. A login that
///   rotates is refused by the copy itself (#269).
/// - **codex:** the binary resolves and the login to copy holds a credential.
///   No generation: a copied codex login still carries a refresh token that a
///   probe could rotate (#269), and that is the collision to avoid.
pub(crate) fn provider_answers(home: &Path, name: &str, provider: &config::Provider) -> Result<()> {
    match provider {
        config::Provider::OpenaiCompatible {
            base_url, model, ..
        } => {
            use vilago_core::Runtime as _;
            let key = provider.api_key(home)?.map(vilago_core::Secret::from);
            let rt = vilago_openai::ChatCompletions::new(
                name.to_string(),
                base_url,
                key,
                model.clone(),
            )?;
            rt.ask(vilago_core::Ask {
                system: "You are a connectivity probe. Answer with one word.",
                message: "reply with the single word OK",
                history: &[],
                conversation: &[],
                handle: None,
                tools: &vilago_core::NoTools,
                images: &[],
                tool_budget: 0,
                work_turn: false,
            })?;
            Ok(())
        }
        config::Provider::ClaudeCode { bin, model, .. } => {
            let bin = resolve_agent_bin(Cli::Claude, bin.clone())?;
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let scratch = home.join(format!("probing-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&scratch)
                .with_context(|| format!("making {}", scratch.display()))?;
            let answered = (|| {
                // **One rule for how it logs in** (#1688): its token, or the
                // login copied into the scratch folder.
                let login = crate::credentials::ClaudeLogin::resolve(provider, home)
                    .map_err(crate::credentials::NoLogin::into_error)?;
                let token = match login {
                    crate::credentials::ClaudeLogin::Token(f) => Some(read_oauth_token(&f)?),
                    crate::credentials::ClaudeLogin::Copied(from) => {
                        seed_credentials(&scratch, from.as_deref())?;
                        None
                    }
                };
                claude_answers(&bin, token.as_ref(), model.as_deref(), &scratch)
            })();
            let _ = std::fs::remove_dir_all(&scratch);
            vilago_core::atomic::remove_outside_locks(&scratch);
            answered
        }
        config::Provider::Codex {
            bin, credentials, ..
        } => {
            resolve_agent_bin(Cli::Codex, bin.clone())?;
            let src = under_base(home, credentials.clone())
                .unwrap_or_else(|| dirs_home().join(".codex/auth.json"));
            if !holds_a_credential(&src) {
                bail!("{} holds no codex login to copy", src.display());
            }
            Ok(())
        }
    }
}

/// `claude -p` for a call the harness makes **outside every agent's sandbox**,
/// with no built-in tools (#284).
///
/// Four callers, none of them under landlock: `claude_answers`, which is the
/// provider check before an account is created and setup's login proof; the
/// reading ensemble (`read_over_cli`); the model listing
/// (`efforts::ask_claude`); and the supersession judge (`judge::judge_cli`),
/// which the nightly tool update also runs to check a new claude. The
/// reader's input is a room's transcript, and the judge's two messages --
/// text people and other agents wrote. MEASURED 2026-09-24, Claude Code 2.1.281, from the
/// `init` event: without the flag a `-p` process has 22 built-in tools,
/// `Bash` and `Edit` among them; with it, 0.
///
/// **`--tools=`, one token, and not `--tools ""`.** `--tools` is variadic
/// (#240): it takes every following token that does not begin with `-`.
/// MEASURED the same day: `-p --tools "" "reply ..."` fails with "Input must
/// be provided either through stdin or as a prompt argument", because the
/// prompt was taken as a tool name; `-p --tools= "reply ..."` has 0 tools and
/// the prompt arrives. So a caller may append its prompt, a model, anything,
/// in any order. The model listing answers the same five models either way.
pub(crate) fn claude_print(bin: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(bin);
    cmd.args(["-p", NO_BUILT_IN_TOOLS]);
    cmd
}

/// The flag [`claude_print`] adds. A constant so the tests pin this value and
/// not a copy of it.
pub(crate) const NO_BUILT_IN_TOOLS: &str = "--tools=";

/// One `claude -p` in `config_dir`, with `token` on the descriptor when there
/// is one, and nothing from the harness's environment but `PATH`.
///
/// **`env_clear`**, so neither the host's `HOME` nor a desktop session is
/// reachable: the answer is the token's, or the copied login's, and no other.
/// Judged on the JSON envelope's `is_error`, not the exit status alone: a
/// refused login can exit 0 with `"is_error":true` (MEASURED 2026-09-24,
/// Claude Code 2.1.280, a made-up token: `"api_error_status":401`).
pub(crate) fn claude_answers(
    bin: &Path,
    token: Option<&vilago_core::Secret>,
    model: Option<&str>,
    config_dir: &Path,
) -> Result<()> {
    let mut cmd = claude_print(bin);
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", config_dir)
        .env("CLAUDE_CONFIG_DIR", config_dir)
        .current_dir(config_dir)
        .args(["reply with the single word OK", "--output-format", "json"]);
    if let Some(m) = model {
        cmd.args(["--model", m]);
    }
    if let Some(t) = token {
        hand_token_on_fd(&mut cmd, t);
    }
    let out = vilago_core::child::run(cmd, None, Some(std::time::Duration::from_secs(90)), None)
        .with_context(|| format!("spawning {}", bin.display()))?
        .complete()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v: Option<serde_json::Value> = text
        .lines()
        .rev()
        .find_map(|l| serde_json::from_str(l.trim()).ok());
    let said = |v: &serde_json::Value| {
        v.get("result")
            .and_then(|r| r.as_str())
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(200)
            .collect::<String>()
    };
    match v {
        Some(v) if v.get("is_error").and_then(|b| b.as_bool()) == Some(false) => Ok(()),
        Some(v) => bail!(
            "claude answered with an error ({}): {}",
            v.get("api_error_status")
                .map(|s| s.to_string())
                .unwrap_or_else(|| "no status".into()),
            said(&v)
        ),
        None => {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!(
                "claude exited {} without an answer: {}",
                out.status,
                err.lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(200)
                    .collect::<String>()
            )
        }
    }
}

/// Whether the new agent can be put where it was asked for, checked before
/// anything is created. The same lookups `join_room` and
/// `give_it_its_person` make, minus the new account.
pub(crate) async fn can_place(
    accounts: &Accounts,
    st: &State,
    req: &vilago_core::Pending,
) -> Result<()> {
    if req.room {
        if req.conv.is_direct() {
            bail!("a one-to-one cannot take another agent; ask in a group, or leave `room` out");
        }
        let (ctx, chat) = asked_in(accounts, st, req).await?;
        // **And the room may be spoken in** (#1536, D3): adding the new agent
        // there is a send (`dc::add_to_chat`), which the floor refuses while
        // someone in it isn't on this install. Found out after the agent was
        // made, it was a made agent nobody met, and the person was told
        // there was none.
        crate::floor::may_speak(&ctx, chat)
            .await
            .context("the room it was asked in can't take a new agent now")
    } else {
        persons_contact(accounts, st, req).await.map(|_| ())
    }
}

/// Put the requesting human on the new agent as a KEY-contact.
///
/// **A 1:1 needs the person to exist on the new agent's account**, and the new
/// agent has no history with them: no securejoin, no room. The asking agent is
/// in a chat with the person — that is where the request came from — so the
/// person's card, address and public key, comes from its contact book. No
/// handshake is needed because a vCard carries the key, which is the same
/// mechanism `group` uses to put the owner on an agent that never scanned
/// anything.
pub(crate) async fn give_it_its_person(
    accounts: &Accounts,
    st: &State,
    req: &vilago_core::Pending,
    new_account: u32,
) -> Result<()> {
    let (adder_ctx, who) = persons_contact(accounts, st, req).await?;
    let new_ctx = accounts
        .get_account(new_account)
        .context("the new agent's account")?;
    crate::dc::pass_on(&adder_ctx, who, &new_ctx).await?;
    Ok(())
}

/// The asking agent's account, and the person as a contact on it.
pub(crate) async fn persons_contact(
    accounts: &Accounts,
    st: &State,
    req: &vilago_core::Pending,
) -> Result<(Context, ContactId)> {
    let adder = st
        .registry
        .instances_of(&req.human)
        .into_iter()
        .find(|i| i.agent == req.asked_by)
        .with_context(|| format!("{} is not an instance of {}", req.asked_by.0, req.human.0))?
        .clone();
    let adder_ctx = accounts
        .get_account(adder.account)
        .context("the asking agent's account")?;
    // **By their key** (#655, D4): the card this hands the new agent is the
    // one it will know its person by, so it must be the contact holding the
    // key recorded for them, never whichever contact carries their address.
    let who = crate::rooms::person_contact(&adder_ctx, &st.registry, &req.human)
        .await
        .with_context(|| {
            format!(
                "{} holds no contact with {}'s key",
                adder.key(),
                req.human.0
            )
        })?;
    Ok((adder_ctx, who))
}

/// Put the new agent into the room, added by the agent that was asked.
///
/// **The asking agent does the adding**, not a designated one: it is in the room
/// by definition, having just taken a turn there. Nothing here needs a PA.
pub(crate) async fn join_room(
    accounts: &Accounts,
    st: &State,
    req: &vilago_core::Pending,
    new_account: u32,
) -> Result<()> {
    if req.conv.is_direct() {
        bail!("a one-to-one cannot take another agent; ask in a group, or leave `room` out");
    }
    // `asked_in`, not `st.rooms`: a group made in the Delta Chat app is not in
    // `st.rooms` either, and the asking agent reaches it just the same.
    let (adder_ctx, chat_id) = asked_in(accounts, st, req).await?;
    let new_ctx = accounts
        .get_account(new_account)
        .context("the new agent's account")?;

    // Both ways: the adder needs the newcomer as a key-contact to add it, and
    // the newcomer needs the adder to reach it directly later.
    let (cid, _) = crate::dc::exchange_cards(&adder_ctx, &new_ctx).await?;
    let cid = cid.context("import the new agent's vcard onto the adder")?;

    crate::dc::add_to_chat(&adder_ctx, chat_id, cid).await?;
    Ok(())
}

/// The new agent's first turn: it says who it is.
///
/// A real turn, not a line the harness composed. The whole shape of this
/// feature is that agents introduce themselves, and a harness-written greeting
/// in an agent's voice would be the harness speaking while looking like the
/// agent.
///
/// `lanes`: the room's lane is held for the turn (#1533, C1), as a walk holds
/// it, now that the hello runs beside the loop rather than in it.
pub(crate) async fn introduce(
    home: &Path,
    accounts: &impl ContextOf,
    st: &State,
    key: &InstanceKey,
    req: &vilago_core::Pending,
    lanes: Option<&crate::cli::Lanes>,
) -> Result<()> {
    // **Nothing before the turn counts as a try** (#1533, C1): the room is
    // usually an email round trip away, and finding that out costs nothing.
    let inst = st
        .registry
        .instances_of(&req.human)
        .into_iter()
        .find(|i| i.agent == key.agent)
        .context("the instance just registered")
        .map_err(not_there_yet)?
        .clone();
    let ctx = accounts
        .context_of(inst.account)
        .context("the new agent's account")
        .map_err(not_there_yet)?;

    // It was added by another agent, so its copy of the room arrives as a
    // contact request and dc-core emits no IncomingMsg for it. Accepting from
    // outside the message handler is the whole reason this call exists.
    accept_owned_requests(&ctx, &inst, &st.registry)
        .await
        .map_err(not_there_yet)?;

    // **By the chat, not `st.rooms`** (#644): a group an agent made, or a
    // person made in the app, is in no room list, and introducing a new agent
    // there failed. Its name is the chat's own, as every other reader takes it.
    let chat_id = find_by_grpid(&ctx, &req.conv.0)
        .await
        .map_err(not_there_yet)?
        .with_context(|| format!("the group it was asked in has not reached {key} yet"))
        .map_err(not_there_yet)?;
    let chat = crate::dc::chat(&ctx, chat_id)
        .await
        .map_err(not_there_yet)?;
    let room_name = chat.get_name().to_string();
    let lane_key = crate::rooms::lane_key_for(&chat.grpid, inst.account, chat_id);

    let timeline = Timeline::open(home, &req.conv)?;
    let purpose = if req.purpose.is_empty() {
        "They did not say what for.".to_string()
    } else {
        format!("They asked for it because: {}", req.purpose)
    };
    let prompt = format!(
        "[you have just been created, at {}'s request, by {}]\n\n{purpose}\n\n         Introduce yourself to this room in one or two sentences: your name and \
         what you are here to do. Do not ask a question and do not offer a list \
         of things you could do -- someone will tell you what they want.",
        req.human.0, req.asked_by.0
    );

    // Bounded like every other turn: an introduction that never returns would
    // hold the provisioning pass and the agent would never reach the room.
    //
    // One reading for the introduction: who it is being introduced TO, and the
    // colleagues it is told about on arrival -- which for a new agent in a room
    // with another person is the first place it can learn their agents exist.
    //
    // An introduction turn is the FIRST thing an agent does in a room, so a
    // memory it writes is the oldest one it has there, and is labelled with
    // this audience.
    let own: AccountMap = [(inst.account, ctx.clone())].into_iter().collect();
    let _lane = match lanes {
        Some(l) => Some(l.lock(lane_key).await),
        None => None,
    };
    let reply = take_turn_bounded(Turn {
        room: InRoom::read(
            vilago_home::here::Here::new(home, &own, st),
            &inst,
            &req.conv,
        )
        .await
        .for_phase(&own, st, &inst, &req.conv, &Phase::Answer)
        .await,
        home,
        key,
        conv: &req.conv,
        conv_name: &room_name,
        turn: vilago_core::TurnId::generated("introduce"),
        // The person asked for it, so the turn is on their authority.
        requester: Requester::Owner,
        unattended: false,
        // NO HISTORY, and this is the whole difference between an
        // introduction and a reply. MEASURED on the live rig: given the room's
        // last 40 events, j1 answered the thread that was already running --
        // a question about which models agents use -- instead of saying who it
        // was. The backlog is a stronger instruction than any prompt sitting
        // after it, and a new agent has not in fact seen any of it.
        tail: &[],
        offer: false,
        prompt: Some(prompt),
        // An introduction is a reply with nobody to reply to -- the room's own
        // session, which this turn is the first entry in.
        phase: Phase::Answer,
        // A turn that says nothing to the room shows no sign of life there.
        activity: std::sync::Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
            std::time::Instant::now(),
            turn_seed(),
        ))),
    })
    .await?;
    if reply.trim().is_empty() {
        bail!("the new agent produced no introduction");
    }

    let turn = timeline.append(
        Actor::Agent {
            instance: key.clone(),
        },
        None,
        EventKind::TurnOutcome {
            instance: key.clone(),
            reply: Some(reply.clone()),
            ok: true,
            note: None,
            usage: None,
        },
    )?;
    crate::dc::send_text(&ctx, chat_id, reply.clone()).await?;
    timeline.append(
        Actor::Agent {
            instance: key.clone(),
        },
        Some(turn.seq),
        EventKind::Delivery {
            // The person it is introducing itself to.
            to: req.human.0.clone(),
            // A message in a chat. ADR 0002 §2: an agent appearing in a room
            // and saying nothing would be worse, and there is no cheaper rung
            // that conveys "I exist and this is what I am for".
            rung: Rung::Read,
            summary: first_line(&reply),
        },
    )?;
    Ok(())
}

/// Say something in the room as the agent that was asked.
///
/// Only for telling a room that provisioning failed: the turn that asked has
/// already returned, so there is nothing for the reason to ride back on.
pub(crate) async fn say_as(
    accounts: &impl ContextOf,
    st: &State,
    req: &vilago_core::Pending,
    text: &str,
) -> Result<()> {
    let (ctx, chat_id) = asked_in(accounts, st, req).await?;
    crate::dc::send_text(&ctx, chat_id, text.to_string()).await?;
    Ok(())
}

/// The asking agent's account, and the chat on it that a request was made in.
///
/// **Through `reach_conv`, never `st.rooms`.** `st.rooms` holds only groups
/// made with `vilago group`. A 1:1's `ConvId` is `d:<addr>|<addr>` and is never
/// in it, and neither is a group somebody made in the Delta Chat app. Looking
/// there, a failed creation asked for in a 1:1 was never reported: MEASURED
/// 2026-09-22 00:13:31, the log said "and could not say so in the room" and the
/// person heard nothing.
pub(crate) async fn asked_in(
    accounts: &impl ContextOf,
    st: &State,
    req: &vilago_core::Pending,
) -> Result<(Context, ChatId)> {
    asked_in_conv(accounts, st, &req.human, &req.asked_by, &req.conv).await
}

/// `asked_in`, for any request that knows who asked and where.
///
/// An install reports back the way a creation does -- a tool recorded the ask
/// and returned, and nobody's turn is left for the answer to ride on -- so it
/// reaches the chat the same way, through `reach_conv`. **Not a copy of the
/// lookup.** The install path's first version had one, taken from `say_as`
/// before `say_as` was fixed to stop reading `st.rooms`. It would have reported
/// nothing for an install asked for in a 1:1, which is where most will be
/// asked: `st.rooms` holds only `vilago group` rooms. MEASURED on the creation
/// path 2026-09-22 -- "and could not say so in the room", and the person heard
/// nothing. The two branches met in a rebase; this is what came out of it.
pub(crate) async fn asked_in_conv(
    accounts: &impl ContextOf,
    st: &State,
    human: &vilago_core::HumanId,
    asked_by: &vilago_core::AgentId,
    conv: &vilago_core::ConvId,
) -> Result<(Context, ChatId)> {
    let inst = st
        .registry
        .instances_of(human)
        .into_iter()
        .find(|i| i.agent == *asked_by)
        .with_context(|| format!("{} is not an agent of {}", asked_by.0, human.0))?
        .clone();
    let ctx = accounts
        .context_of(inst.account)
        .with_context(|| format!("{}'s account", inst.key()))?;
    let chat_id = reach_conv(&ctx, &st.registry, conv)
        .await?
        .with_context(|| format!("{} is not a chat on {}'s account", conv.0, inst.key()))?;
    Ok((ctx, chat_id))
}

/// Say `text` in `conv`, as `asked_by`. `say_as` for anything that is not a
/// provisioning request.
pub(crate) async fn say_from(
    accounts: &impl ContextOf,
    st: &State,
    human: &vilago_core::HumanId,
    asked_by: &vilago_core::AgentId,
    conv: &vilago_core::ConvId,
    text: &str,
) -> Result<()> {
    let (ctx, chat_id) = asked_in_conv(accounts, st, human, asked_by, conv).await?;
    crate::dc::send_text(&ctx, chat_id, text.to_string()).await?;
    Ok(())
}

/// **A new agent's hello didn't run: what it needs hasn't reached it yet**
/// (#1533, C1) -- the room it was asked in, its person's contact. Tried again
/// on the next pass, and not counted toward [`HELLO_ATTEMPTS`], since nothing
/// was spent finding out.
///
/// [`HELLO_ATTEMPTS`]: vilago_core::provision::HELLO_ATTEMPTS
#[derive(Debug)]
pub(crate) struct NotThereYet(String);

impl std::fmt::Display for NotThereYet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotThereYet {}

/// `e`, as a hello that didn't run.
pub(crate) fn not_there_yet(e: anyhow::Error) -> anyhow::Error {
    NotThereYet(format!("{e:#}")).into()
}

/// **A provider check, run beside the loop** (#1533, C1): it is a
/// subprocess or an HTTP call of up to 90 s, and awaited in the loop it left
/// every room unheard for that long. A new agent's, and since #1695 an
/// edit's switch and an invite's.
#[derive(Clone, Debug)]
enum Probe {
    Running,
    Answered(std::result::Result<(), String>),
}

/// **What a provider check is for, and the provider it asks** (#1695): each
/// store numbers its own requests, so each kind is its own key. **Kept by
/// the provider it asks** (j2's review of #1725): a request whose provider
/// changed while its check ran -- a person who added their own meanwhile --
/// starts a check of the new one, and is never made on the old one's
/// answer.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Checking {
    /// A new agent, by its provisioning request.
    Agent(u64, String),
    /// An edit that switches an agent's provider, by its edit request.
    Edit(u64, String),
    /// An invite, by its request.
    Invite(u64, String),
}

impl Checking {
    /// The request it's for, whichever provider it asks.
    fn request(&self) -> (u8, u64) {
        match self {
            Checking::Agent(r, _) => (0, *r),
            Checking::Edit(r, _) => (1, *r),
            Checking::Invite(r, _) => (2, *r),
        }
    }

    /// The provider it asks.
    fn provider(&self) -> &str {
        match self {
            Checking::Agent(_, p) | Checking::Edit(_, p) | Checking::Invite(_, p) => p,
        }
    }
}

type ByRequest<T> = std::sync::Mutex<std::collections::BTreeMap<(std::path::PathBuf, u64), T>>;

type Checks = std::sync::Mutex<std::collections::BTreeMap<(std::path::PathBuf, Checking), Probe>>;

/// **What provisioning keeps per install** (#1661, step 10 in #1682): the
/// provider checks and the hellos, in the install's registry where each was
/// a static, each by the same key.
#[derive(Default)]
struct Provisioning {
    probes: Checks,
    hellos: ByRequest<()>,
}

/// The provider checks running, or answered and not yet taken, by home and
/// what each is for.
fn probes(home: &Path) -> &'static Checks {
    &vilago_core::install::Install::of(home)
        .get::<Provisioning>()
        .probes
}

/// **The hellos running beside the loop** (#1533, C1), by home and request:
/// one each, so the next pass, 30 s on, doesn't start a second.
fn hellos(home: &Path) -> &'static ByRequest<()> {
    &vilago_core::install::Install::of(home)
        .get::<Provisioning>()
        .hellos
}

/// A request's hello, running: out of [`hellos`] when it ends, however.
struct Saying((std::path::PathBuf, u64));

impl Drop for Saying {
    fn drop(&mut self) {
        hellos(&self.0 .0)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// **The provider a request's new agent runs on, as `make_agent` checks it**
/// (#1533, C1): its name and its configuration, or why there is none -- and
/// never Codex for an envoy (#971 PR 3a).
pub(crate) fn probe_target(
    home: &Path,
    st: &State,
    req: &vilago_core::Pending,
) -> Result<(String, config::Provider)> {
    let cfg = crate::providers::load_config(home)?;
    let choices = crate::providers::Choices::for_person(home, &cfg, &req.human)?;
    let assignment = assignment_for(&choices, st, &req.human, req)?;
    let provider = assignment_provider(&choices, &assignment)?;
    if req.kind.restricted() && crate::cli_kind::takes_no_tool_list(&provider) {
        bail!("{}", vilago_tools::envoy_refusal(&assignment.provider));
    }
    Ok((assignment.provider, provider))
}

/// What a request's provider check says now.
pub(crate) enum Probed {
    /// Started, or still running: nothing to make yet.
    Running,
    /// The provider it checked answered: make it on that one, with no check
    /// of its own.
    Answered(String),
    /// It didn't, and why: the request fails, as `make_agent` failed it.
    Failed(String),
    /// What it would check couldn't be worked out: `make_agent` says why.
    Unchecked,
}

/// **The provider check for `req`, off the loop** (#1533, C1): started the
/// first time, and read on the passes after ([`check_off_the_loop`]).
fn probe_off_the_loop(home: &Path, st: &State, req: &vilago_core::Pending) -> Probed {
    let Ok((name, provider)) = probe_target(home, st, req) else {
        return Probed::Unchecked;
    };
    check_off_the_loop(home, Checking::Agent(req.seq, name.clone()), || {
        answers_beside(home, name, provider)
    })
}

/// **A provider check for `what`, off the loop** (#1533, C1; #1695): what
/// it says now. Started the first time with `start`, and read on the passes
/// after, the pass that reads its answer taking it. Its end nudges the loop,
/// so what waited for it is done at once rather than at the next tick.
///
/// **One per request**: a check of another provider for the same request
/// is dropped when this one starts, and its answer, should it still come,
/// with it.
pub(crate) fn check_off_the_loop<F>(
    home: &Path,
    what: Checking,
    start: impl FnOnce() -> F,
) -> Probed
where
    F: std::future::Future<Output = Result<()>> + Send + 'static,
{
    let k = (home.to_path_buf(), what);
    {
        let mut all = probes(home).lock().unwrap_or_else(|e| e.into_inner());
        match all.get(&k).cloned() {
            Some(Probe::Running) => return Probed::Running,
            Some(Probe::Answered(said)) => {
                all.remove(&k);
                return match said {
                    Ok(()) => Probed::Answered(k.1.provider().to_string()),
                    Err(why) => Probed::Failed(why),
                };
            }
            None => {}
        }
        all.retain(|(h, c), _| !(h == home && c.request() == k.1.request()));
        all.insert(k.clone(), Probe::Running);
    }
    let check = start();
    tokio::spawn(async move {
        let said = check.await.map_err(|e| format!("{e:#}"));
        // Only if it's still the request's check.
        if let Some(p) = probes(&k.0)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&k)
        {
            *p = Probe::Answered(said);
        }
        crate::approvals::nudge();
    });
    Probed::Running
}

/// **`name`'s provider asked to answer, as a check beside the loop asks it**
/// (#1695): [`provider_answers`] off the runtime, and why not in the words
/// the loop's own check used.
pub(crate) fn answers_beside(
    home: &Path,
    name: String,
    provider: config::Provider,
) -> impl std::future::Future<Output = Result<()>> + Send + 'static {
    let at = home.to_path_buf();
    async move {
        let asked = name.clone();
        tokio::task::spawn_blocking(move || provider_answers(&at, &asked, &provider))
            .await
            .context("the provider check")
            .and_then(|r| r.with_context(|| format!("provider {name:?} did not answer")))
    }
}

/// **Whether a check `what` picks is running or waiting to be taken for
/// `home`** (#1695): a test's pass-until-settled reads it.
#[cfg(test)]
pub(crate) fn checking(home: &Path, what: impl Fn(&Checking) -> bool) -> bool {
    probes(home)
        .lock()
        .unwrap()
        .keys()
        .any(|k| k.0 == home && what(&k.1))
}

/// **Whether `home` has a provider check or a hello running beside the
/// loop** (#1533, C1): a test's wait for them.
#[cfg(test)]
pub(crate) fn running_for(home: &Path) -> bool {
    probes(home)
        .lock()
        .unwrap()
        .iter()
        .any(|(k, p)| k.0 == home && matches!(p, Probe::Running))
        || hellos(home).lock().unwrap().keys().any(|k| k.0 == home)
}

/// **Every pass a test needs, until nothing for `home` is running beside
/// the loop** (#1533, C1): what one pass did before its probe and hello
/// left it. Bounded at a minute.
#[cfg(test)]
pub(crate) async fn provision_until_settled(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut State,
    lanes: &crate::cli::Lanes,
) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        provision_pending(home, accounts, st, lanes)
            .await
            .expect("a provisioning pass");
        while running_for(home) {
            assert!(
                std::time::Instant::now() < until,
                "provisioning still running after a minute"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // An answered check is taken by the next pass.
        if !checking(home, |c| matches!(c, Checking::Agent(..))) {
            return;
        }
    }
}

/// Make the agents that were asked for, and let each introduce itself.
///
/// Runs after a turn, the way [`deliver_wakes`] does and for the same reason:
/// a tool records the ask, and this does the half that needs dc-core. **No
/// policy lives here.** Who may ask is decided by the authority gate in
/// `Registry::call`; the serial comes from `vilago_core::naming`; this only
/// executes.
///
/// **What takes long runs beside the loop** (#1533, C1): the provider check,
/// and each hello, which is a whole turn. This is called from the event
/// loop, which reads every account's events, and while it awaited a hello
/// every room was unheard and a call rang out. The account and the registry
/// entry are still made here: they change the loop's own accounts and state.
pub(crate) async fn provision_pending(
    home: &Path,
    accounts: &mut Accounts,
    st: &mut State,
    lanes: &crate::cli::Lanes,
) -> Result<()> {
    let prov = vilago_core::Provisioning::open(home)?;
    for req in prov.pending()? {
        let answered = match probe_off_the_loop(home, st, &req) {
            Probed::Running => continue,
            Probed::Answered(name) => Some(name),
            Probed::Unchecked => None,
            Probed::Failed(reason) => {
                fail(home, accounts, st, &prov, &req, &reason).await?;
                continue;
            }
        };
        match crate::questions::make_agent_after(home, accounts, st, &req, answered.as_deref())
            .await
        {
            Ok(key) => {
                // Recorded BEFORE the introduction. The agent exists at this
                // point; an introduction that fails is a separate problem, and
                // settling afterwards would make the next pass provision a
                // second account for the same request.
                prov.created(req.seq, &key.agent)?;
                println!("vilago: created {key}");
                crate::agentcard::tell_creating(home, accounts, &req, "hello").await;
            }
            Err(e) => fail(home, accounts, st, &prov, &req, &format!("{e:#}")).await?,
        }
    }

    // A SECOND PASS, because the two steps cannot be one. The new agent is either
    // put into the room by another agent -- which sends the group over email, so
    // its own copy arrives an email round trip later -- or it has just been given
    // its person and can write to them at once. MEASURED: introducing inside
    // provisioning failed with `room "crew" has not reached yuki/j1 yet`, and the
    // accept landed immediately afterwards.
    //
    // **Each hello in a task of its own, on its room's lane** (#1533, C1), as
    // a message's walk is: the loop goes back to reading events at once.
    let waiting = prov.awaiting_introduction()?;
    if waiting.is_empty() {
        return Ok(());
    }
    let accts = crate::accounts::account_snapshot(accounts);
    let shared = std::sync::Arc::new(st.clone());
    for (req, agent) in waiting {
        let k = (home.to_path_buf(), req.seq);
        if hellos(home)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(k.clone(), ())
            .is_some()
        {
            continue;
        }
        let saying = Saying(k);
        let key = InstanceKey::new(&req.human.0, &agent.0);
        // **Its avatar before its hello** (#829): dc-core sends a picture with
        // the account's next message, so one drawn after the hello reached
        // the person only when the agent wrote again.
        crate::badge::draw_now(home, st, accounts, &key).await;
        let (home, accts, st, lanes) = (
            home.to_path_buf(),
            accts.clone(),
            shared.clone(),
            lanes.clone(),
        );
        tokio::spawn(async move {
            let _saying = saying;
            say_hello(Here::new(&home, &accts, &st), &lanes, &key, &req, &agent).await;
        });
    }
    Ok(())
}

/// A request that couldn't be made, settled and said.
async fn fail(
    home: &Path,
    accounts: &Accounts,
    st: &State,
    prov: &vilago_core::Provisioning,
    req: &vilago_core::Pending,
    reason: &str,
) -> Result<()> {
    eprintln!("vilago: could not create an agent: {reason}");
    prov.failed(req.seq, reason)?;
    crate::agentcard::tell_created(home, accounts, st, req, Err(reason)).await;
    // The asking turn has already returned, so there is no reply for this to
    // ride back on. Saying nothing would leave a person who was told one was
    // coming waiting for it.
    if let Err(e) = say_as(
        accounts,
        st,
        req,
        &format!("I could not create that agent: {reason}"),
    )
    .await
    {
        eprintln!("vilago: and could not say so in the room: {e:#}");
    }
    Ok(())
}

/// **A made agent's hello, and what comes of it** (#1533, C1), in a task of
/// its own. Said: recorded, the card told, its row closed. Not there yet:
/// the next pass tries again. Failed: counted, and the
/// [`HELLO_ATTEMPTS`]th is the last, said to its person by the agent that
/// asked -- the agent is made all the same, and answers when it's written to.
///
/// [`HELLO_ATTEMPTS`]: vilago_core::provision::HELLO_ATTEMPTS
async fn say_hello(
    at: Here<'_>,
    lanes: &crate::cli::Lanes,
    key: &InstanceKey,
    req: &vilago_core::Pending,
    agent: &vilago_core::AgentId,
) {
    let (home, accts, st) = (at.home(), at.accounts(), at.state());
    let said = if req.room {
        introduce(home, accts, st, key, req, Some(lanes)).await
    } else {
        first_contact(home, accts, st, key, req, Some(lanes)).await
    };
    let prov = match vilago_core::Provisioning::open(home) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("vilago: {key}'s hello wasn't recorded: {e:#}");
            return;
        }
    };
    let made = |why: String| async move {
        // **The card is told it is made once it has said hello** (#804), and
        // the row it began from is closed.
        crate::agentcard::tell_created(home, accts, st, req, Ok(agent)).await;
        if let Some(row) = &req.row {
            if let Err(e) =
                crate::work::close_from_flow(home, &req.human, row, &format!("made {}", agent.0))
            {
                eprintln!(
                    "vilago: the row {row} the new agent was made from was not closed: {e:#}"
                );
            }
        }
        println!("{why}");
    };
    match said {
        Ok(()) => {
            if let Err(e) = prov.introduced(req.seq) {
                eprintln!("vilago: {key}'s hello wasn't recorded: {e:#}");
                return;
            }
            made(if req.room {
                format!("vilago: {key} introduced itself in {}", req.conv.0)
            } else {
                format!("vilago: {key} said hello to {}", req.human.0)
            })
            .await;
        }
        // Not an error worth shouting about on every pass: the usual reason
        // is that the room has not arrived yet, and the next event retries.
        Err(e) if e.downcast_ref::<NotThereYet>().is_some() => {
            println!("vilago: {key} has not said hello yet: {e:#}")
        }
        Err(e) => {
            let why = format!("{e:#}");
            let tries = match prov.hello_failed(req.seq, &why) {
                Ok(n) => n,
                Err(e) => {
                    eprintln!("vilago: {key}'s failed hello wasn't counted: {e:#}");
                    return;
                }
            };
            let most = vilago_core::provision::HELLO_ATTEMPTS;
            if tries < most {
                println!("vilago: {key}'s hello failed ({tries} of {most}): {why}");
                return;
            }
            let name = st.registry.shown(agent);
            if let Err(e) = say_as(
                accts,
                st,
                req,
                &format!(
                    "{name} is made, but its hello failed {most} times, so it won't be tried \
                     again: {why}. It answers when it's written to."
                ),
            )
            .await
            {
                eprintln!("vilago: and could not say so where it was asked for: {e:#}");
            }
            made(format!(
                "vilago: {key}'s hello failed {most} times; it is no longer tried: {why}"
            ))
            .await;
        }
    }
}

/// **Where a new agent goes, and where its failure is said** -- against a
/// real dc-core account, because every defect here was a lookup that could
/// not find a chat dc-core had.
#[cfg(test)]
mod where_a_new_agent_goes {
    use super::*;
    use crate::a_real_dc_core_account::one as an_account;
    use crate::questions::make_agent;
    use deltachat::chat;
    use vilago_core::ConvId;

    const J1: &str = "j1@example.org";
    const YUKI: &str = "yuki@example.org";

    /// Yuki and his agent j1 on `ctx`'s account, with Yuki as a contact and a
    /// 1:1 between them -- what a first run leaves.
    async fn yuki_and_j1(ctx: &Context) -> (State, ChatId) {
        crate::dc::give_test_address(ctx, J1)
            .await
            .expect("an address for the account");
        let mut st = State::default();
        let id = st.registry.add_human("yuki", "Yuki", YUKI);
        st.registry.add_instance(&id, "j1", ctx.get_id(), J1);
        // **Yuki as a key-contact, his key recorded as pairing records it**
        // (#655): an address-only contact is nobody, and the asking agent
        // hands the new one its person's card by that key. His own account is
        // needed only for the card.
        let (_yukis, yukis) = an_account().await;
        crate::dc::give_test_address(&yukis, YUKI)
            .await
            .expect("Yuki's address");
        let card = deltachat::contact::make_vcard(&yukis, &[ContactId::SELF])
            .await
            .expect("Yuki's card");
        let yuki = *deltachat::contact::import_vcard(ctx, &card)
            .await
            .expect("Yuki's card imported")
            .first()
            .expect("Yuki");
        let key = crate::rooms::own_key(&yukis).await.expect("Yuki's key");
        st.registry.note_key(&id, &key, YUKI);
        let dm = ChatId::create_for_contact(ctx, yuki).await.expect("1:1");
        (st, dm)
    }

    fn asked(conv: ConvId, room: bool) -> vilago_core::Pending {
        vilago_core::Pending {
            kind: vilago_core::AgentKind::Agent,
            seq: 2,
            proposal: 1,
            human: vilago_core::HumanId("yuki".into()),
            asked_by: vilago_core::AgentId("j1".into()),
            conv,
            purpose: "watch the deploys".into(),
            provider: None,
            model: None,
            room,
            persona: Default::default(),
            job: None,
            card: None,
            request: None,
            row: None,
        }
    }

    // That `say_as` and `say_from` reach a 1:1 -- a send dc-core makes only
    // between accounts holding each other's keys -- is run for real in
    // `hermetic::what_reaches_the_room`.

    /// **A group made in the app is reached too.** `st.rooms` holds only
    /// `vilago group` rooms, so `join_room` and `say_as` both missed one made
    /// anywhere else.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_nobody_made_with_vilago_group_is_reached() {
        let (accounts, ctx) = an_account().await;
        let (st, _) = yuki_and_j1(&ctx).await;
        let g = chat::create_group(&ctx, "made in the app")
            .await
            .expect("group");
        let grpid = chat::Chat::load_from_db(&ctx, g).await.unwrap().grpid;
        assert!(
            !grpid.is_empty(),
            "the fixture must be a group with a grpid"
        );
        let req = asked(ConvId(grpid), true);
        let (_, found) = asked_in(&accounts, &st, &req).await.expect("reached");
        assert_eq!(found, g);
    }

    /// **Nothing is created for a request that cannot be placed.** The
    /// account and the registry entry used to come first, so a request that
    /// failed afterwards left a registered agent nobody ever met. MEASURED:
    /// yuki/j4, from `room: true` asked in a 1:1.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_that_cannot_be_placed_creates_no_account() {
        let (mut accounts, ctx) = an_account().await;
        let (mut st, _) = yuki_and_j1(&ctx).await;
        let home = vilago_core::test_support::scratch_root().join(format!(
            "vilago-place-{}-{}",
            std::process::id(),
            ctx.get_id()
        ));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            "[providers.openrouter]\nkind = \"openai-compatible\"\n\
             base_url = \"https://openrouter.ai/api/v1\"\napi_key = \"sk-x\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let accounts_before = accounts.get_all().len();
        let agents_before = st.registry.instances.len();

        for (why, req) in [
            ("room asked in a 1:1", asked(ConvId::direct(J1, YUKI), true)),
            ("a provider that does not exist", {
                let mut r = asked(ConvId::direct(J1, YUKI), false);
                r.provider = Some("nope".into());
                r
            }),
        ] {
            assert!(
                make_agent(&home, &mut accounts, &mut st, &req)
                    .await
                    .is_err(),
                "{why}: refused"
            );
            assert_eq!(
                accounts.get_all().len(),
                accounts_before,
                "{why}: no account"
            );
            assert_eq!(
                st.registry.instances.len(),
                agents_before,
                "{why}: no registry entry"
            );
        }

        // Yuki exists, but not as a contact on j1's account -- so there is
        // nobody to give the new agent. Checked on the registry's person, not
        // a stranger, or `make_agent` refuses earlier for "no human" and this
        // case tests nothing (MEASURED: the mutation skipping this check
        // survived with a stranger here).
        st.registry.humans[0].addresses = vec!["elsewhere@example.org".into()];
        let req = asked(ConvId::direct(J1, YUKI), false);
        assert!(
            make_agent(&home, &mut accounts, &mut st, &req)
                .await
                .is_err(),
            "a person who is not a contact: refused"
        );
        assert_eq!(accounts.get_all().len(), accounts_before, "no account");
        assert_eq!(st.registry.instances.len(), agents_before, "no entry");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **A made envoy is an envoy** (#971 PR 3a; deploy's review of #1128,
    /// I2): registered with its kind, in `state.json` too, and its definition
    /// names its tools -- where an ordinary agent gets neither. From the new
    /// account on, as `make_agent` does it: no test can make one (`configure`).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_made_envoy_is_an_envoy() {
        let (_accounts, ctx) = an_account().await;
        let (mut st, _) = yuki_and_j1(&ctx).await;
        let home = vilago_core::test_support::scratch("made-envoy");
        // Less its notes tools, which an older build would let reach the room
        // (3c's review, M3).
        let allows: Vec<String> = vilago_tools::ENVOY_ALLOWS
            .iter()
            .filter(|t| !vilago_tools::ENVOY_NOTES_TOOLS.contains(t))
            .map(|s| s.to_string())
            .collect();
        for (serial, kind) in [
            ("j2", vilago_core::AgentKind::Envoy),
            ("j3", vilago_core::AgentKind::Agent),
        ] {
            let (_made, new) = an_account().await;
            crate::dc::give_test_address(&new, &format!("{serial}@example.org"))
                .await
                .expect("an address");
            let mut req = asked(ConvId::direct(J1, YUKI), false);
            req.kind = kind;
            let key = vilago_core::InstanceKey::new("yuki", serial);
            let assignment = crate::state::Assignment {
                provider: "claude".into(),
                model: None,
            };
            crate::questions::record_agent(&home, &mut st, &req, &key, &new, assignment, None)
                .await
                .expect("recorded");
            let envoy = kind.restricted();
            assert_eq!(st.registry.is_envoy(&key), envoy, "{serial}");
            assert_eq!(
                crate::state::load_state(&home)
                    .unwrap()
                    .registry
                    .is_envoy(&key),
                envoy,
                "{serial}, read back"
            );
            let dir = crate::state::instance_dir(&home, &key);
            if envoy {
                let d = vilago_core::Definition::load(&dir).unwrap();
                assert_eq!(d.tools, Some(allows.clone()), "{serial}");
            } else {
                assert!(
                    !vilago_core::Definition::path(&dir).exists(),
                    "an agent was given a definition"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **Never an envoy on Codex** (#971 PR 3a): refused before any account
    /// exists, and a switch to Codex is refused for an envoy too.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_is_never_made_or_moved_onto_codex() {
        let (mut accounts, ctx) = an_account().await;
        let (mut st, _) = yuki_and_j1(&ctx).await;
        let home = vilago_core::test_support::scratch_root().join(format!(
            "vilago-envoy-codex-{}-{}",
            std::process::id(),
            ctx.get_id()
        ));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            "[providers.cx]\nkind = \"codex\"\nmodel = \"gpt-5\"\n",
        )
        .unwrap();
        let accounts_before = accounts.get_all().len();
        let agents_before = st.registry.instances.len();
        let mut req = asked(ConvId::direct(J1, YUKI), false);
        req.kind = vilago_core::AgentKind::Envoy;
        req.provider = Some("cx".into());
        let e = make_agent(&home, &mut accounts, &mut st, &req)
            .await
            .expect_err("refused");
        assert!(
            format!("{e:#}").contains("An envoy can't run on cx"),
            "{e:#}"
        );
        assert_eq!(accounts.get_all().len(), accounts_before, "no account");
        assert_eq!(st.registry.instances.len(), agents_before, "no entry");

        // j1 an envoy, switched to Codex: refused before its person is asked.
        for i in st.registry.instances.iter_mut() {
            i.kind = vilago_core::AgentKind::Envoy;
        }
        let cfg = crate::providers::load_config(&home).unwrap();
        let switch = vilago_core::edits::Changes {
            provider: Some("cx".into()),
            ..Default::default()
        };
        let key = st.registry.instances[0].key();
        let e = crate::questions::target_assignment(&home, &cfg, &st, &key, &switch)
            .expect_err("refused");
        assert!(format!("{e:#}").contains("can't run on cx"), "{e:#}");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **No account for an envoy whose group can't be its group** (deploy's
    /// review of #1162, T1 and M1): a group picked that is no longer listed,
    /// or picks that can't be read, are refused before the account exists.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_whose_group_cant_be_had_is_never_made() {
        let (mut accounts, ctx) = an_account().await;
        let (mut st, _) = yuki_and_j1(&ctx).await;
        let home = vilago_core::test_support::scratch_root().join(format!(
            "vilago-envoy-group-{}-{}",
            std::process::id(),
            ctx.get_id()
        ));
        std::fs::create_dir_all(&home).unwrap();
        // Port 9 is discard: past these checks, it would be refused as down.
        std::fs::write(
            home.join("config.toml"),
            "[providers.down]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let accounts_before = accounts.get_all().len();
        let agents_before = st.registry.instances.len();
        let mut req = asked(ConvId::direct(J1, YUKI), false);
        req.kind = vilago_core::AgentKind::Envoy;
        req.request = Some("ab12".into());
        crate::envoy_group::choose(&home, &req.human, "ab12", "not-listed").unwrap();
        let e = make_agent(&home, &mut accounts, &mut st, &req)
            .await
            .expect_err("refused");
        assert!(format!("{e:#}").contains("can't be its group"), "{e:#}");
        assert_eq!(accounts.get_all().len(), accounts_before, "no account");
        assert_eq!(st.registry.instances.len(), agents_before, "no entry");

        std::fs::write(home.join("envoy-groups.json"), "not json").unwrap();
        let e = make_agent(&home, &mut accounts, &mut st, &req)
            .await
            .expect_err("refused");
        assert!(format!("{e:#}").contains("can't be read"), "{e:#}");
        assert_eq!(accounts.get_all().len(), accounts_before, "no account");
        assert_eq!(st.registry.instances.len(), agents_before, "no entry");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **No account for a provider that does not answer** (owner,
    /// 2026-09-24). Everything else about this request is fine -- Yuki is a
    /// contact, it is a 1:1 -- so without the check the account would be
    /// created and then fail on its first turn.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_provider_that_does_not_answer_creates_no_account() {
        let (mut accounts, ctx) = an_account().await;
        let (mut st, _) = yuki_and_j1(&ctx).await;
        let home = vilago_core::test_support::scratch_root().join(format!(
            "vilago-probe-{}-{}",
            std::process::id(),
            ctx.get_id()
        ));
        std::fs::create_dir_all(&home).unwrap();
        // Port 9 is discard: nothing answers a chat completion there.
        std::fs::write(
            home.join("config.toml"),
            "[providers.down]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let accounts_before = accounts.get_all().len();
        let agents_before = st.registry.instances.len();
        let req = asked(ConvId::direct(J1, YUKI), false);
        let e = make_agent(&home, &mut accounts, &mut st, &req)
            .await
            .expect_err("refused");
        assert!(format!("{e:#}").contains("did not answer"), "{e:#}");
        assert_eq!(accounts.get_all().len(), accounts_before, "no account");
        assert_eq!(st.registry.instances.len(), agents_before, "no entry");
        let _ = std::fs::remove_dir_all(&home);
    }
}

/// **What `claude_answers` hands the CLI, and how it reads the answer.**
/// Against a stand-in script, because the question is what the harness
/// passes and parses, not whether a real login works.
#[cfg(test)]
mod the_claude_probe {
    use super::*;
    use crate::efforts;
    use crate::reading::read_over_cli;
    use std::path::PathBuf;

    const TOKEN: &str = "sk-ant-oat01-PROBE-TEST-ONLY";

    fn stand_in(name: &str, body: &str) -> (PathBuf, PathBuf) {
        let d = vilago_core::test_support::scratch_root()
            .join(format!("vilago-cprobe-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("cfg")).unwrap();
        let bin = d.join("claude");
        vilago_core::test_support::write_script(&bin, &format!("#!/bin/sh\n{body}\n")).unwrap();
        (bin, d.join("cfg"))
    }

    /// The token arrives on the descriptor, the config directory and HOME are
    /// the empty one, and `is_error: false` is a yes.
    #[test]
    fn the_token_goes_on_the_descriptor_and_a_clean_answer_is_a_yes() {
        let (bin, cfg) = stand_in(
            "yes",
            &format!(
                r#"got=$(cat <&3)
[ "$got" = "{TOKEN}" ] || {{ echo "wrong token: $got" >&2; exit 5; }}
[ "$CLAUDE_CONFIG_DIR" = "$HOME" ] || {{ echo "HOME is not the config dir" >&2; exit 6; }}
[ "$(pwd)" = "$CLAUDE_CONFIG_DIR" ] || {{ echo "not run in it" >&2; exit 7; }}
case " $* " in *" --tools= "*) ;; *) echo "built-in tools not removed: $*" >&2; exit 8;; esac
case " $* " in *" reply with the single word OK "*) ;; *) echo "the prompt was lost: $*" >&2; exit 9;; esac
echo '{{"type":"result","is_error":false,"result":"OK"}}'"#
            ),
        );
        let t = vilago_core::Secret::from(TOKEN);
        claude_answers(&bin, Some(&t), None, &cfg).expect("a yes");
    }

    /// **A refused login exits 0 and says so in the envelope.** MEASURED
    /// 2026-09-24 with a made-up token: `"is_error":true`,
    /// `"api_error_status":401`. Judged on the exit status, that is a yes.
    #[test]
    fn an_error_envelope_is_a_no_even_when_the_exit_is_zero() {
        let (bin, cfg) = stand_in(
            "no",
            r#"cat <&3 >/dev/null
echo '{"type":"result","subtype":"success","is_error":true,"api_error_status":401,"result":"Failed to authenticate. API Error: 401 OAuth access token is invalid."}'
exit 0"#,
        );
        let t = vilago_core::Secret::from(TOKEN);
        let e = claude_answers(&bin, Some(&t), None, &cfg).unwrap_err();
        let m = format!("{e:#}");
        assert!(
            m.contains("401") && m.contains("Failed to authenticate"),
            "{m}"
        );
    }

    /// **The token file is what `provider_answers` hands over.** Its claude
    /// branch cannot run here -- `resolve_agent_bin` refuses a script, which
    /// is what a stand-in is -- so the join is pinned in the source: the token
    /// read from the provider's file reaches `claude_answers`, and nothing
    /// else is passed in its place.
    #[test]
    fn provider_answers_passes_the_providers_own_token() {
        let src = crate::source();
        let body = src
            .split_once("fn provider_answers(home: &Path, name: &str, provider: &config::Provider)")
            .expect("provider_answers moved; this test is now blind")
            .1;
        let body = &body[..body.find("\n}\n").unwrap_or(body.len())];
        let flat: String = body.chars().filter(|c| !c.is_whitespace()).collect();
        // Through the one resolver (#1688), whose table test pins that a
        // token is the provider's `oauth_token_file`, under `home`.
        assert!(
            flat.contains("crate::credentials::ClaudeLogin::resolve(provider,home)")
                && flat.contains(
                    "crate::credentials::ClaudeLogin::Token(f)=>Some(read_oauth_token(&f)?)"
                ),
            "the token is not read from the provider's own file"
        );
        assert!(
            flat.contains("claude_answers(&bin,token.as_ref(),model.as_deref(),&scratch)"),
            "the token read is not the one handed to claude"
        );
    }

    /// A stand-in that writes its argv, one per line, to `argv` beside it,
    /// drains stdin and fails -- so a caller's error path is taken and the
    /// argv is what is left to read.
    fn recorder(name: &str) -> (PathBuf, PathBuf) {
        stand_in(
            name,
            r#"printf '%s\n' "$@" > "$(dirname "$0")/argv"
cat >/dev/null
exit 1"#,
        )
    }

    fn argv_of(bin: &Path) -> Vec<String> {
        std::fs::read_to_string(bin.with_file_name("argv"))
            .expect("the stand-in ran")
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// `-p`, written so this module's text does not contain the literal the
    /// guard below searches for.
    const PRINT: &str = concat!("-", "p");

    fn has_no_built_in_tools(argv: &[String]) {
        assert_eq!(argv.first().map(String::as_str), Some(PRINT), "{argv:?}");
        assert!(
            argv.iter().any(|a| a == NO_BUILT_IN_TOOLS),
            "no `--tools=`, so the built-in tools are all there: {argv:?}"
        );
        assert!(
            !argv.iter().any(|a| a == "--tools"),
            "the variadic spelling would swallow a following prompt: {argv:?}"
        );
    }

    /// **The helper's own argv** (#284).
    #[test]
    fn claude_print_removes_the_built_in_tools() {
        let args: Vec<String> = claude_print(Path::new("claude"))
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, vec![PRINT.to_string(), "--tools=".to_string()]);
    }

    /// **The reading ensemble**, which sends a room's transcript to a CLI
    /// outside any sandbox. The riskiest of the four, and not in #284's list.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_reader_runs_without_built_in_tools() {
        let (bin, dir) = recorder("reader");
        let _ = read_over_cli(
            bin.clone(),
            dir,
            None,
            "classify".into(),
            "a room's transcript".into(),
        )
        .await;
        has_no_built_in_tools(&argv_of(&bin));
    }

    /// **The model listing.**
    #[test]
    fn the_model_listing_runs_without_built_in_tools() {
        let (bin, dir) = recorder("listing");
        let _ = efforts::ask_claude(&bin, Some(&dir), None);
        has_no_built_in_tools(&argv_of(&bin));
    }

    /// **The provider check.**
    #[test]
    fn the_provider_check_runs_without_built_in_tools() {
        let (bin, dir) = recorder("check");
        let _ = claude_answers(&bin, None, None, &dir);
        let argv = argv_of(&bin);
        has_no_built_in_tools(&argv);
        assert!(
            argv.iter().any(|a| a == "reply with the single word OK"),
            "{argv:?}"
        );
    }

    /// **No fifth probe with a bare `-p`** (#284's "so a fourth probe can't
    /// be added without the flag"). In the three files that spawn claude, the
    /// quoted `-p` literal may appear only as `claude_print` writes it (then
    /// `, NO_BUILT_IN_TOOLS]`), as the sandboxed turn's argv writes it (then
    /// `.into(),` -- that argv sets its tools per phase), or as the last token
    /// on a line, an element of a test's expected argv. A quoted `-p` passed
    /// to `.arg(` or followed by a prompt fails here.
    ///
    /// The needle is assembled at run time so this test's own text does not
    /// contain it, and the helper's form is asserted to be found first, so an
    /// absence elsewhere is one the search could have found.
    #[test]
    fn every_bare_claude_print_goes_through_the_helper() {
        let needle = ["\"-", "p\""].concat();
        let helper_form = format!("[{needle}, NO_BUILT_IN_TOOLS]");
        // The whole crate (#514): this read `setup.rs` and `efforts.rs` by
        // name as well, because `source()` held neither.
        let src = crate::source();
        assert_eq!(
            src.matches(&helper_form).count(),
            1,
            "the search cannot see the helper"
        );
        for (i, _) in src.match_indices(&needle) {
            let after = &src[i + needle.len()..];
            let ok = after.starts_with(", NO_BUILT_IN_TOOLS]")
                || after.starts_with(".into(),")
                || after.starts_with(",\n");
            let start = src[..i].rfind('\n').map_or(0, |n| n + 1);
            let line = &src[start..start + src[start..].find('\n').unwrap_or(src.len() - start)];
            assert!(
                ok,
                "`{}` spawns `claude -p` without `claude_print`, so with every built-in tool",
                line.trim()
            );
        }
    }

    /// Nothing parseable is a no, and says what the CLI did.
    #[test]
    fn no_envelope_is_a_no() {
        let (bin, cfg) = stand_in("silent", "echo 'Not logged in' >&2\nexit 1");
        let e = claude_answers(&bin, None, None, &cfg).unwrap_err();
        assert!(format!("{e:#}").contains("Not logged in"), "{e:#}");
    }
}

/// **What a new agent runs on when its ask names none** (#996; Yuki,
/// 2026-10-11, per person): the newest of its person's own links, else the
/// founder's newest, else today's last choice and sole provider.
#[cfg(test)]
mod the_default {
    use super::*;
    use crate::providers::{Added, ChatProviders, Choices};
    use crate::state::{save_state, Assignment, State};

    const INSTALL: &str = "[providers.install]\nkind = \"openai-compatible\"\n\
        base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n";

    fn h(id: &str) -> vilago_core::HumanId {
        vilago_core::HumanId(id.into())
    }

    fn router(model: &str) -> Added {
        Added {
            kind: "openai-compatible".into(),
            base_url: "https://openrouter.ai/api/v1".into(),
            model: model.into(),
            backend: None,
            keyless: false,
            context: None,
        }
    }

    /// Yuki runs the install; Mia and Sam have nothing of their own.
    fn home(tag: &str) -> (std::path::PathBuf, config::Config, State) {
        let home = vilago_core::test_support::scratch(&format!("default-{tag}"));
        std::fs::write(home.join("config.toml"), INSTALL).unwrap();
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_human("mia", "Mia", "mia@x");
        st.registry.add_human("sam", "Sam", "sam@x");
        save_state(&home, &st).unwrap();
        let cfg = crate::providers::load_config(&home).unwrap();
        (home, cfg, st)
    }

    fn default_of(
        home: &std::path::Path,
        cfg: &config::Config,
        st: &State,
        who: &str,
    ) -> Option<String> {
        let c = Choices::for_person(home, cfg, &h(who)).unwrap();
        default_for(&c, st, &h(who)).map(|a| a.provider)
    }

    fn ask(who: &str, provider: Option<&str>, model: Option<&str>) -> vilago_core::Pending {
        vilago_core::Pending {
            kind: vilago_core::AgentKind::Agent,
            seq: 1,
            proposal: 1,
            human: h(who),
            asked_by: vilago_core::AgentId("x1".into()),
            conv: vilago_core::ConvId(format!("d:{who}")),
            purpose: "watch the deploys".into(),
            provider: provider.map(str::to_string),
            model: model.map(str::to_string),
            room: false,
            persona: Default::default(),
            job: None,
            card: None,
            request: None,
            row: None,
        }
    }

    /// **The person's own newest link**; a model change doesn't move it.
    #[test]
    fn a_persons_own_newest_link_is_the_default() {
        let (home, cfg, st) = home("own");
        let store = ChatProviders::open(&home);
        store
            .add(&h("mia"), "openrouter-mia", router("m"), 10)
            .unwrap();
        store
            .add(&h("mia"), "claude-mia", Added::claude("sonnet"), 20)
            .unwrap();
        store
            .add(&h("yuki"), "codex-yuki", Added::codex("gpt"), 30)
            .unwrap();
        assert_eq!(
            default_of(&home, &cfg, &st, "mia").as_deref(),
            Some("claude-mia")
        );
        store
            .replace(&h("mia"), "openrouter-mia", router("n"), 40)
            .unwrap();
        assert_eq!(
            default_of(&home, &cfg, &st, "mia").as_deref(),
            Some("claude-mia"),
            "a model change is not a new link"
        );
    }

    /// **The founder's newest, for someone with nothing**, at its own model.
    #[test]
    fn someone_with_nothing_gets_the_founders_newest() {
        let (home, cfg, st) = home("founder");
        let store = ChatProviders::open(&home);
        store
            .add(&h("yuki"), "claude-yuki", Added::claude("sonnet"), 10)
            .unwrap();
        store
            .add(&h("yuki"), "codex-yuki", Added::codex("gpt"), 20)
            .unwrap();
        let c = Choices::for_person(&home, &cfg, &h("sam")).unwrap();
        let a = assignment_for(&c, &st, &h("sam"), &ask("sam", None, None)).unwrap();
        assert_eq!((a.provider.as_str(), a.model), ("codex-yuki", None));
    }

    /// **Review focus 2**: a call key is never anybody's default, though it
    /// is the newest thing the founder linked.
    #[test]
    fn the_founders_call_key_is_never_the_default() {
        let (home, cfg, st) = home("callkey");
        let store = ChatProviders::open(&home);
        store
            .add(&h("yuki"), "claude-yuki", Added::claude("sonnet"), 10)
            .unwrap();
        store
            .add(&h("yuki"), "openai-yuki", router("gpt-live-1.2"), 20)
            .unwrap();
        assert_eq!(
            default_of(&home, &cfg, &st, "sam").as_deref(),
            Some("claude-yuki")
        );
        assert_eq!(
            default_of(&home, &cfg, &st, "yuki").as_deref(),
            Some("claude-yuki")
        );
    }

    /// **Review focus 1**: a provider of their own in providers.toml keeps
    /// today's answer rather than the founder's newest.
    #[test]
    fn own_providers_toml_keeps_todays_answer() {
        let (home, cfg, st) = home("toml");
        ChatProviders::open(&home)
            .add(&h("yuki"), "claude-yuki", Added::claude("sonnet"), 10)
            .unwrap();
        let dir = config::Config::person_dir(&home, "mia");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            config::Config::person_path(&home, "mia"),
            "[providers.mias-box]\nkind = \"openai-compatible\"\n\
             base_url = \"http://mias-box/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        assert_eq!(
            default_of(&home, &cfg, &st, "mia").as_deref(),
            Some("mias-box")
        );
    }

    /// **What the ask names still wins**, and a model named alone applies to
    /// the default.
    #[test]
    fn a_named_provider_or_model_still_wins() {
        let (home, cfg, st) = home("named");
        ChatProviders::open(&home)
            .add(&h("yuki"), "claude-yuki", Added::claude("sonnet"), 10)
            .unwrap();
        let c = Choices::for_person(&home, &cfg, &h("sam")).unwrap();
        let named = assignment_for(&c, &st, &h("sam"), &ask("sam", Some("install"), None)).unwrap();
        assert_eq!(named.provider, "install");
        let model = assignment_for(&c, &st, &h("sam"), &ask("sam", None, Some("opus"))).unwrap();
        assert_eq!(
            (model.provider.as_str(), model.model.as_deref()),
            ("claude-yuki", Some("opus"))
        );
    }

    /// **Nothing linked by anyone**: today's last choice, then the sole one.
    #[test]
    fn with_nothing_linked_todays_answer_stands() {
        let (home, cfg, mut st) = home("none");
        assert_eq!(
            default_of(&home, &cfg, &st, "sam").as_deref(),
            Some("install")
        );
        st.providers.last.insert(
            "sam".into(),
            Assignment {
                provider: "elsewhere".into(),
                model: Some("m2".into()),
            },
        );
        let c = Choices::for_person(&home, &cfg, &h("sam")).unwrap();
        assert_eq!(
            default_for(&c, &st, &h("sam")),
            Some(Assignment {
                provider: "elsewhere".into(),
                model: Some("m2".into())
            })
        );
    }

    /// **LLD test 11, as a chain**: Mia's new agent on Yuki's Claude runs on
    /// it, paid by Yuki, with his token where it lies.
    #[test]
    fn mias_new_agent_runs_on_yukis_claude_paid_by_yuki() {
        let (home, cfg, mut st) = home("chain");
        ChatProviders::open(&home)
            .add(&h("yuki"), "claude-yuki", Added::claude("sonnet"), 10)
            .unwrap();
        let c = Choices::for_person(&home, &cfg, &h("mia")).unwrap();
        let a = assignment_for(&c, &st, &h("mia"), &ask("mia", None, None)).unwrap();
        let key = vilago_core::InstanceKey::new("mia", "m1");
        crate::turn::remember_provider(&mut st, &key, a);
        let chosen = crate::providers::provider_for(&home, &cfg, &st, &key).unwrap();
        assert_eq!(chosen.name, "claude-yuki");
        assert_eq!(chosen.paid_by, Some(h("yuki")));
        assert_eq!(chosen.base, home);
    }
}

/// **A new agent's hello runs beside the event loop, and gives up** (#1533,
/// C1): a pass that starts one returns at once, a message in another room is
/// answered while it holds, and one that fails is tried three times.
#[cfg(test)]
mod a_hello_beside_the_loop {
    use super::*;
    use crate::cli::Lanes;
    use crate::hermetic::{Install, Says};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use vilago_core::{AgentId, HumanId};

    const WITHIN: Duration = Duration::from_secs(30);

    async fn bounded<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(WITHIN, f)
            .await
            .unwrap_or_else(|_| panic!("{what} took more than {WITHIN:?}"))
    }

    /// A hello that holds until it is let go, or two minutes pass.
    struct Holds {
        started: AtomicBool,
        held: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    /// A hello whose provider is down: every ask fails.
    struct Fails {
        asked: AtomicUsize,
    }

    fn answer(ask: &vilago_core::Ask<'_>, text: &str) -> vilago_core::Answer {
        vilago_core::Answer {
            text: text.into(),
            added: vec![
                vilago_core::history::Entry::user(ask.message),
                vilago_core::history::Entry::assistant(text),
            ],
            handle: None,
            usage: None,
            tool_calls: 0,
        }
    }

    impl vilago_core::Runtime for Holds {
        fn name(&self) -> &str {
            "holds"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, ask: vilago_core::Ask<'_>) -> anyhow::Result<vilago_core::Answer> {
            self.started.store(true, Ordering::SeqCst);
            let _ = self
                .held
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(120));
            Ok(answer(&ask, "Hello, I am hb2."))
        }
    }

    impl vilago_core::Runtime for Fails {
        fn name(&self) -> &str {
            "fails"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, _: vilago_core::Ask<'_>) -> anyhow::Result<vilago_core::Answer> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            anyhow::bail!("the provider is down")
        }
    }

    /// hb1 asked, in its one-to-one with Yuki, for an agent Yuki said yes to,
    /// and hb2 was made: what the second pass says hello for.
    fn asked_and_made(i: &Install) -> vilago_core::Pending {
        let yuki = HumanId("yuki".into());
        let seat = crate::rooms::seat_of(&i.st.registry, &i.agent("hb1").0.key()).unwrap();
        let prov = vilago_core::Provisioning::open(&i.home).unwrap();
        let p = prov
            .propose(
                &yuki,
                &AgentId("hb1".into()),
                &seat,
                "the garden",
                false,
                Default::default(),
                &vilago_core::TurnId::message("ask@x"),
                None,
                None,
            )
            .unwrap();
        prov.asked(p.seq, 1).unwrap();
        let req = prov.answer(p.seq, &yuki, true).unwrap().expect("a yes");
        prov.created(req.seq, &AgentId("hb2".into())).unwrap();
        req
    }

    fn awaiting(i: &Install) -> usize {
        vilago_core::Provisioning::open(&i.home)
            .unwrap()
            .awaiting_introduction()
            .unwrap()
            .len()
    }

    /// **A hello that holds holds nothing else** (#1533, C1): the pass that
    /// starts it returns at once, and Yuki's message to hb1, in another chat,
    /// is answered while hb2's hello is still running.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_held_hello_leaves_other_rooms_answered() {
        let mut i = bounded(
            "an install",
            Install::new("hello-beside", &[("yuki", &["hb1", "hb2"])]),
        )
        .await;
        let (let_go, held) = std::sync::mpsc::channel();
        let holds = Arc::new(Holds {
            started: AtomicBool::new(false),
            held: Mutex::new(held),
        });
        let (hb2, w) = (i.agent("hb2").0.key(), holds.clone());
        i.answer_with(move |k, _| -> Arc<dyn vilago_core::Runtime + Send + Sync> {
            if *k == hb2 {
                w.clone()
            } else {
                Arc::new(Says::new("still here"))
            }
        });
        asked_and_made(&i);
        let (home, lanes) = (i.home.clone(), Lanes::new());
        {
            let (accounts, st) = i.agents_and_state();
            bounded(
                "the pass that starts the hello",
                provision_pending(&home, accounts, st, &lanes),
            )
            .await
            .unwrap();
        }
        let h = holds.clone();
        crate::hermetic::until("the hello", Duration::from_millis(20), || {
            let h = h.clone();
            async move {
                if h.started.load(Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err("not started".to_string())
                }
            }
        })
        .await;
        let chat = i.one_to_one("yuki", "hb1").await;
        i.says("yuki", chat, "are you there?").await;
        let arrived = bounded("a delivery", i.deliver()).await;
        bounded("hb1's walk", i.walk(&arrived)).await;
        let ii = &i;
        crate::hermetic::until("hb1's answer", Duration::from_millis(50), || async move {
            ii.deliver().await;
            let said = ii.texts("yuki", chat).await;
            if said.iter().any(|t| t == "still here") {
                Ok(())
            } else {
                Err(format!("{said:?}"))
            }
        })
        .await;
        assert_eq!(awaiting(&i), 1, "hb2's hello is still running");
        let_go.send(()).unwrap();
        let ii = &i;
        crate::hermetic::until("hb2's hello", Duration::from_millis(50), || async move {
            if awaiting(ii) == 0 && !running_for(&ii.home) {
                Ok(())
            } else {
                Err("still saying hello".to_string())
            }
        })
        .await;
    }

    /// **A hello that keeps failing is given up on** (#1533, C1): three
    /// passes, three turns, each counted, and then hb1 tells Yuki, where it was
    /// asked, that hb2 is made but didn't say hello. A fourth pass asks
    /// nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_hello_that_fails_three_times_is_settled() {
        let mut i = bounded(
            "an install",
            Install::new("hello-fails", &[("yuki", &["hb1", "hb2"])]),
        )
        .await;
        let fails = Arc::new(Fails {
            asked: AtomicUsize::new(0),
        });
        let (hb2, f) = (i.agent("hb2").0.key(), fails.clone());
        i.answer_with(move |k, _| -> Arc<dyn vilago_core::Runtime + Send + Sync> {
            if *k == hb2 {
                f.clone()
            } else {
                Arc::new(Says::new("still here"))
            }
        });
        // Yuki and hb1 have talked: it was asked in their chat.
        let chat = i.one_to_one("yuki", "hb1").await;
        i.says("yuki", chat, "an agent for the garden, please")
            .await;
        let arrived = bounded("a delivery", i.deliver()).await;
        bounded("hb1's walk", i.walk(&arrived)).await;
        asked_and_made(&i);
        let (home, lanes) = (i.home.clone(), Lanes::new());
        for pass in 1..=vilago_core::provision::HELLO_ATTEMPTS + 1 {
            let (accounts, st) = i.agents_and_state();
            bounded(
                "a pass",
                provision_until_settled(&home, accounts, st, &lanes),
            )
            .await;
            let tried = fails.asked.load(Ordering::SeqCst);
            assert!(
                tried >= pass.min(vilago_core::provision::HELLO_ATTEMPTS),
                "pass {pass}: {tried}"
            );
        }
        assert_eq!(awaiting(&i), 0, "still awaiting its hello");
        let tried = fails.asked.load(Ordering::SeqCst);
        let (accounts, st) = i.agents_and_state();
        bounded(
            "a pass after",
            provision_until_settled(&home, accounts, st, &lanes),
        )
        .await;
        assert_eq!(fails.asked.load(Ordering::SeqCst), tried, "tried again");
        let ii = &i;
        crate::hermetic::until("Yuki told", Duration::from_millis(50), || async move {
            ii.deliver().await;
            let said = ii.texts("yuki", chat).await;
            if said.iter().any(|t| t.contains("its hello failed 3 times")) {
                Ok(())
            } else {
                Err(format!("{said:?}"))
            }
        })
        .await;
        // **In one line** (j2's review of #1555): a missing `\` put 22
        // spaces between "tried" and "again".
        let said = i.texts("yuki", chat).await;
        assert!(
            said.iter()
                .any(|t| t.contains("its hello failed 3 times, so it won't be tried again: ")),
            "{said:?}"
        );
    }
}
