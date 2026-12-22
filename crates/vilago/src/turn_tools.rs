//! **The tools a turn is served** (#1582, #1575 step 1c): the wiring a
//! turn's tool context is built from, used by both runtimes and by calls;
//! the tools whose words are logged and kept out of the log; and a routed
//! turn's shims. Moved from `turn_spawned.rs` as it was; `turn_spawned`
//! re-exports what its callers import from it, so they are unchanged.

use crate::cli_kind::runs_on_for;
use crate::cli_kind::Cli;
use crate::config;
use crate::prompt::command_env;
use crate::state::instance_dir;
use crate::turn::toolchains_from;
use crate::turn_spawned::{
    browser_session, credential_requester, in_container, person_capability_dirs, share_for,
    workspace_for, EndDaemon, EndPointers, TurnSocket,
};
use crate::turn_types::Phase;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::mise;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Memory;
use vilago_core::Timeline;
use vilago_mcp::Server as McpServer;
use vilago_mcp::Session as McpSession;
use vilago_tools::Outcome;
use vilago_tools::Requester;
use vilago_tools::ToolCtx;

/// What [`tool_wiring`] builds a turn's tool context from.
///
/// Named fields rather than fifteen positional arguments (#682), so a call
/// says what each value is: `others: &[], here: None, task: None` where it
/// said `&[], None, None`.
pub(crate) struct Wiring<'a> {
    pub(crate) home: &'a Path,
    /// **The turn's config, parsed once** (#363), or `None` when it could not
    /// be read: the providers, the image client and what each agent runs on
    /// then degrade to none, as they did when each read it for itself.
    pub(crate) cfg: Option<&'a config::Config>,
    pub(crate) key: &'a InstanceKey,
    pub(crate) conv: &'a ConvId,
    pub(crate) conv_name: &'a str,
    pub(crate) turn: &'a vilago_core::TurnId,
    pub(crate) requester: &'a Requester,
    /// The visitor this turn answers (`ToolCtx::asked_by`, #971 PR 4b).
    pub(crate) asked_by: Option<&'a vilago_core::AskedBy>,
    /// Nobody present asked for this turn (#915); see `ToolCtx::unattended`.
    pub(crate) unattended: bool,
    pub(crate) audience: &'a Option<Vec<String>>,
    pub(crate) humans: &'a vilago_core::Humans,
    pub(crate) member_of: &'a std::collections::BTreeSet<ConvId>,
    /// The envoys given no work here (`ToolCtx::envoys_kept_out`).
    pub(crate) envoys_kept_out: &'a std::collections::BTreeSet<InstanceKey>,
    pub(crate) others: &'a [vilago_tools::OtherConv],
    pub(crate) here: Option<&'a vilago_core::crossing::People>,
    pub(crate) task: Option<&'a vilago_core::TaskId>,
    /// **Its agent is seated in this chat** (#1372), `InRoom::seated`: what a
    /// work turn's jobs go by (`ToolCtx::seated`). A turn built with no room
    /// -- a call, a test -- passes false, and only a work turn reads it.
    pub(crate) seated: bool,
    /// The ends a next step follows (#884 PR 2), `phase.follows()`; empty on
    /// every other turn.
    pub(crate) follows: &'a [vilago_core::TaskId],
    /// **The soul the turn's prompt was built from** (#661): `Who::soul`.
    /// A caller with no prompt passes what is on disk.
    pub(crate) soul: &'a vilago_core::soul::Soul,
    pub(crate) activity: std::sync::Arc<std::sync::Mutex<vilago_core::activity::State>>,
    /// **The turn runs on a routed provider** (`On::Given`): the harness runs
    /// its tools, and its `run` can't ask the harness for a Chrome yet, so no
    /// website login can go into its browser (Yuki, 2026-10-23).
    pub(crate) routed: bool,
    /// **The person's rows as their seat card has them** (#2080; j2 on
    /// #2096): `InRoom::seat_rows`. A turn built with no room passes `None`.
    pub(crate) seat_rows: Option<vilago_tools::SeatRowsFn>,
    /// **The OpenPGP check** (#2112 PR D): `InRoom::check_openpgp`. A turn
    /// built with no room passes `None`.
    pub(crate) check_openpgp: Option<vilago_tools::OpenPgpCheckFn>,
}

/// The per-turn tool context and the observer, built once and used by **both**
/// transports.
///
/// Shared deliberately. A tool that reaches a different context, or is recorded
/// in one place and not the other, depending on which runtime an agent happens
/// to run, is the defect `docs/feature-map.md` calls "a tool granted on one
/// runtime works on ALL of them" — and n-way shipped four declared-but-refusing
/// tools on its routed runtime exactly that way.
pub(crate) fn tool_wiring(w: Wiring<'_>) -> (vilago_tools::CtxFn, vilago_tools::ObserveFn) {
    let Wiring {
        home,
        cfg,
        key,
        conv,
        conv_name,
        turn,
        requester,
        asked_by,
        unattended,
        audience,
        humans,
        member_of,
        envoys_kept_out,
        others,
        here,
        task,
        seated,
        follows,
        soul,
        activity,
        routed,
        seat_rows,
        check_openpgp,
    } = w;
    let (mkey, mconv, mhome, mname) = (
        key.clone(),
        conv.clone(),
        home.to_path_buf(),
        conv_name.to_string(),
    );
    let (mreq, maud, mhumans) = (requester.clone(), audience.clone(), humans.clone());
    let masked = asked_by.cloned();
    // **When this turn began** (#971 R3b): wired once per turn.
    let began = vilago_core::now();
    let mws = workspace_for(home, key, conv, humans.is_envoy(key));
    // **What each of this human's agents is FOR, read once per turn.**
    //
    // Per turn rather than at boot, for the same reason the provider mapping
    // is: writing a colleague's `role` is then an edit to a file, not a
    // restart. Scoped to the caller's human, matching `ToolCtx::resolve`
    // exactly -- a directory must not be the thing that widens reach (#54).
    //
    // A definition that will not parse costs that one agent its line and never
    // the turn: `Definition::load` errors, and a roster missing one role is a
    // roster, while a refused turn is silence.
    let roles: std::collections::BTreeMap<String, String> = humans
        .instances_of(&key.human)
        .into_iter()
        .filter_map(|i| {
            let def = vilago_core::Definition::load(&instance_dir(home, &i.key())).ok()?;
            Some((i.key().to_string(), def.role_line()?))
        })
        .collect();
    let mmember = member_of.clone();
    let mkept = envoys_kept_out.clone();
    let mothers = others.to_vec();
    let mhere = here.cloned();
    let assignment = crate::work::WORK_ASSIGNMENT.try_with(|s| *s).ok();
    let mtask = task.cloned();
    // **The rows this agent's other work turns run** (#2256 PR 4, D10), for
    // `task_act`'s refusal: a work turn's only, asked at each call.
    let siblings: Option<vilago_tools::SiblingsFn> = mtask.clone().map(|task| {
        let (home, key) = (home.to_path_buf(), key.clone());
        std::sync::Arc::new(move || crate::work::siblings::running_beside(&home, &key, &task))
            as vilago_tools::SiblingsFn
    });
    // **A turn's tools record its own moves** (#1296): a work turn's, so the
    // work lane's watch doesn't stop it on a cancel it made itself (step 1);
    // and an answer turn's, so a stopped one's `Stopped` line names only the
    // rows it made (step 6; deploy's review of #1320, H1).
    let own_moves = crate::turn::TURN_STOP
        .try_with(|s| s.as_ref().map(vilago_core::stop::Stop::own_moves))
        .ok()
        .flatten();
    // **And its stop, for `run`** (#1522 B23): a command it's running, or
    // waiting to run, ends with the turn.
    let mstop = crate::turn::TURN_STOP.try_with(Clone::clone).ok().flatten();
    let mfollows = follows.to_vec();
    let mturn = turn.clone();
    // **The providers this agent's person may use, name and model** (#339):
    // the install's, their own, and what they added from chat -- never
    // another person's, which is what keeps `create_agent` and `edit_agent`
    // from offering one. Read once per turn for the same reason toolchains
    // are: `create_agent` lists them by name at the moment of asking, so the
    // list cannot be stale and an agent cannot have read it several turns
    // ago.
    let (providers, no_tool_list_providers): (Vec<(String, String)>, Vec<String>) = cfg
        .and_then(
            |c| match crate::providers::Choices::for_person(home, c, &key.human) {
                Ok(choices) => Some((choices.listed(), choices.no_tool_list_names())),
                Err(e) => {
                    eprintln!("vilago: could not read {}'s providers: {e:#}", key.human.0);
                    None
                }
            },
        )
        .unwrap_or_default();
    // **The person's keys added from chat, whatever each is for** (#416),
    // so `add_provider` can say one is already there -- a key for calls is
    // not among `providers`.
    let mut keys_from_chat: Vec<String> =
        match crate::providers::ChatProviders::open(home).of(&key.human) {
            Ok(theirs) => theirs.into_keys().collect(),
            Err(e) => {
                eprintln!(
                    "vilago: could not read {}'s keys from chat: {e:#}",
                    key.human.0
                );
                Vec::new()
            }
        };
    // And what a Setup card has set up for them, by its kind (#445), so
    // `set_up` can say it is already there.
    keys_from_chat.extend(
        vilago_core::keycards::CAPABILITY_KINDS
            .iter()
            .filter(|c| crate::keycard::is_set_up(home, &key.human, c.kind))
            .map(|c| c.kind.to_string()),
    );
    // **What each of this person's agents runs on**, for `my_agents`. Through
    // `provider_for` against the state on disk -- this function has no `State`,
    // and every change to an assignment is saved before it is announced -- so
    // it is the answer a turn of that agent would get. An agent it cannot
    // resolve is left out and the tool says so.
    let runs_on = runs_on_for(home, cfg, humans, &key.human);
    // ONE store for the whole install, beside the per-conversation timelines.
    // Not per-conversation on purpose: a task asked for in one room and done in
    // another has to be the same row in both, which is the cross-chat property.
    let tasks_root = home.to_path_buf();
    // **Read once per turn, not once per tool call.** The closure below runs
    // again for every call an agent makes, and re-reading config.toml each time
    // would turn one edit into a race with a turn in flight.
    //
    // A broken `[images]` degrades to no image tool and says so on stderr,
    // rather than failing the turn: an install that cannot draw should still be
    // able to answer. A MISSING `[images]` is not an error at all.
    // **Absent and broken are different, and the first cut collapsed them.**
    // `image_client` distinguishes `Ok(None)` (no `[images]`, ordinary) from
    // `Err` (a section that names a key file it cannot read, a mistake) -- and
    // then this turned both into `None`, so an agent was told "not configured"
    // for a config that WAS there and was wrong. Caught in review. The tool
    // still declines either way; what changed is that the operator's mistake
    // is named on stderr and the agent is told which of the two it is.
    // What `generate_image` says when there is no client, set where the reason
    // is known (#504); see `ToolCtx::images_off`.
    let mut images_off = None;
    // **The agent's person's own key first** (#837, Yuki 2026-10-05), if they
    // added one of a kind that makes pictures (#407); the install's `[images]`
    // for everybody else. It was the other way round, and when Yuki replaced
    // the install's revoked OpenRouter key with his own from Setup, pictures
    // kept going to the revoked one: a revoked key still READS fine, so
    // `image_client` found nothing wrong to fall back on.
    let own = match crate::providers::image_client_from_chat(home, &key.human) {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "vilago: {}'s key from chat cannot make pictures this turn: {e:#}",
                key.human.0
            );
            None
        }
    };
    let images = match own {
        Some(c) => Ok(Some(Some(c))),
        None => cfg.map(|c| c.image_client(home)).transpose(),
    };
    let images = match images {
        Ok(Some(Some(c))) => Some(c),
        Ok(_) => None,
        Err(e) => {
            eprintln!(
                "vilago: [images] is configured but unusable, so no pictures this turn: {e:#}"
            );
            images_off = Some(format!(
                "this install's `[images]` in config.toml is set but can't be used ({e:#}), \
                 so I can't make pictures until somebody with access to the box fixes it."
            ));
            None
        }
    };
    // **An install whose own provider's key makes pictures** but has no
    // `[images]` borrowing it: say that, not "add OpenRouter" (#504). MEASURED
    // 2026-09-29 on a Spawn droplet, whose only provider was OpenRouter.
    if images.is_none() && images_off.is_none() {
        if let Some(n) = cfg.and_then(config::Config::picture_key_provider) {
            images_off = Some(format!(
                "pictures aren't switched on for this install, although its provider {n:?} \
                 is OpenRouter and its key makes pictures too. Somebody with access to the \
                 box adds `[images]` with `key_from = \"{n}\"` to config.toml; it applies \
                 from the next message. There's nothing for my person to paste."
            ));
        }
    }
    // **Once per turn, not per tool call** (#363). This was worked out inside
    // the closure below, which runs for every call: `config.toml` parsed and
    // mise asked again each time. An install lands "on your PATH from your
    // next turn", which is what once per turn gives.
    let toolchains = toolchains_from(home, cfg);
    // **The person's data, for `run`**, as a spawned agent's own sandbox has
    // it. A directory that cannot be made costs `run` these two and never the
    // turn, the way a bad toolchain entry does.
    // None for an envoy (#971 PR 3a): nothing of its person's.
    let person_dirs = if humans.is_envoy(key) {
        Vec::new()
    } else {
        person_capability_dirs(
            home,
            &key.human.0,
            requester,
            crate::turn_spawned::private_here(humans, conv, key),
        )
        .unwrap_or_else(|e| {
            eprintln!("vilago: no capability folders for {}: {e:#}", key.human.0);
            Vec::new()
        })
    };
    // **The person's share folder, in their one-to-one only** (#627). Once
    // per turn, like `person_dirs`, and a folder that cannot be made costs
    // the turn that folder and never the turn.
    let share = share_for(home, humans, conv, key).unwrap_or_else(|e| {
        eprintln!("vilago: no share folder for {}: {e:#}", key.human.0);
        None
    });
    let msoul = soul.clone();
    // One per TURN, shared by every tool call in it -- see `images_made`.
    let images_made = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    // **The harness syncs this person's calendars** (#448), holding the app
    // password the turn never sees. Keyed on the turn's person, as the
    // capabilities fence is (#444).
    let calendar_sync: vilago_tools::CalendarSync = {
        let (home, person) = (home.to_path_buf(), key.human.clone());
        std::sync::Arc::new(move |account| crate::calendar::sync_named(&home, &person, account))
    };
    // **And reads them from the last sync** (#853), with no network and no
    // sync, so a call can ask mid-sentence: free and busy only where the
    // answer goes to anyone but them and their own agents (#1852).
    let calendar_read = calendar_read_for(
        home,
        &key.human,
        crate::turn_spawned::private_here(humans, conv, key),
    );
    // **And looks a calendar write up on Google before the person is asked**
    // (#447), with the same password and for the same person.
    let calendar_prepare: vilago_tools::CalendarPrepare = {
        let (home, person) = (home.to_path_buf(), key.human.clone());
        std::sync::Arc::new(move |w, account| {
            crate::calendar::prepare_write(&home, &person, w, account)
        })
    };
    // **And readies a mail for the question** (#471): the person's own address
    // as its From, from their Setup card.
    let mail_prepare: vilago_tools::MailPrepare = {
        let (home, person) = (home.to_path_buf(), key.human.clone());
        std::sync::Arc::new(move |m, account| crate::mail_send::prepare(&home, &person, m, account))
    };
    // **And reads their mail** (#449), through the one mxr daemon the
    // harness runs for the install, asking for this person's account only --
    // and only where the chat is private to them (#1863): elsewhere every
    // read is refused, `search_mail`'s, `read_mail`'s and the shell's `mxr`'s.
    let mail_read = mail_read_for(
        home,
        &key.human,
        crate::turn_spawned::private_here(humans, conv, key),
    );
    // **And reads their Bluesky** (#892 PR 2), with the session the harness
    // keeps for them; their app password never reaches the turn.
    let bluesky_read: vilago_tools::BlueskyRead = {
        let (home, person) = (home.to_path_buf(), key.human.clone());
        std::sync::Arc::new(move |ask, account| crate::bluesky::read(&home, &person, ask, account))
    };
    // **And answers a website login for this person** (#1110 LLD §4.5; dark
    // until 2c lists the tool): gate 1, only-you agents and the only-turn
    // rule are the harness's, with the login's kept session or its login
    // step in a Chrome no agent reaches.
    let site_login: vilago_tools::SiteLogin = {
        let (home, person, instance, agent) = (
            home.to_path_buf(),
            key.human.clone(),
            key.to_string(),
            key.agent.0.clone(),
        );
        // What it came to as well as its words (#1217): a refusal or a hold
        // is refused, so the turn's guard counts an agent asking again.
        std::sync::Arc::new(move |ask| {
            crate::site_login::answer_here(
                &home,
                &person,
                &instance,
                &agent,
                &ask,
                routed && !ask.harness_browser,
            )
        })
    };
    // **And looks a Bluesky write up before the person is asked** (#892 PR
    // 3a), with the same session, for the same person.
    let bluesky_prepare: vilago_tools::BlueskyPrepare = {
        let (home, person) = (home.to_path_buf(), key.human.clone());
        std::sync::Arc::new(move |a, images: Vec<Vec<u8>>, account| {
            crate::bluesky::prepare_with(&home, &person, a, &images, account)
        })
    };
    // **A folder of its own, when its person didn't ask for this turn**
    // (#1168; Yuki, 2026-10-25): see `vilago_tools::OwnFolder`. Once per
    // turn, shared by every call's context, and gone with the last of them.
    // One that can't be made is said here, and the shell and `run` then
    // refuse the turn rather than run it in the workspace.
    let own = if !matches!(requester, Requester::Owner) && !humans.is_envoy(key) {
        vilago_tools::OwnFolder::make(&instance_dir(home, key))
            .map(std::sync::Arc::new)
            .map_err(|e| eprintln!("vilago: no folder of its own for {key}'s turn: {e:#}"))
            .ok()
    } else {
        None
    };
    let mcp_hook = tokio::runtime::Handle::try_current()
        .ok()
        .map(|h| crate::mcp_adopt::hook(home, h));
    // **`call_api`** (Ponto step 7), on the same runtime.
    let call_api_hook = tokio::runtime::Handle::try_current()
        .ok()
        .map(|h| crate::call_api::hook(home, h));
    // **`report_bug`** (#2078), on the same runtime.
    let report_bug_hook = tokio::runtime::Handle::try_current()
        .ok()
        .map(|h| crate::report_bug::hook(home, h));
    // **The issue repo's ids, looked up once through its person's GitHub**
    // (#2078 PR 2), so this turn's grants refuse GraphQL's `createIssue`
    // there once they're in.
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        crate::report_bug::look_up_soon(home, key, &h);
    }
    // **`sign_service_list`** (#2074 PR 3), on the same runtime.
    let sign_list_hook = tokio::runtime::Handle::try_current()
        .ok()
        .map(|h| crate::signing::hook(home, h));
    // **`sign` and `verify_signature`** (#2112 PR C): a file signed with its
    // person's own key, and the public keys a signature is checked against.
    let sign_file_hook = Some(crate::signing::file_hook(home));
    let known_keys_hook = Some(crate::signing::known_keys_hook(
        home,
        humans
            .humans
            .iter()
            .map(|h| (h.id.clone(), h.display.clone()))
            .collect(),
    ));
    // **Setup's job's pages and outcome** (#1808): only on its own turn,
    // found by the turn's id.
    let connect_hook = crate::ponto_connect::job_of_turn(home, turn)
        .and(tokio::runtime::Handle::try_current().ok())
        .map(|h| crate::ponto_connect::hook(home, h));
    // **A quiet job's run** (#1933): only on its own turn, found by the
    // turn's id, as Setup's job is.
    let quiet_run = crate::quiet::run_of_turn(home, turn);
    let obs_quiet = quiet_run.is_some();
    // **Whether its person's mail is set up** (#1933, step 4), once a turn.
    let mail_linked = !crate::connections::mail_linked(home, &key.human).is_empty();
    // **A command's environment, behind the proxy when one runs** (Ponto
    // step 3), and the grant made for it: set up only for a call that runs
    // one (#1526) -- `run`, `chrome_start` -- and held as long as that call
    // holds it, so a command's proxy credentials are no use once its call
    // has ended. A visitor arriving takes the token out of the next one's
    // grant as well as its environment (#971 R3). A call that runs nothing
    // registers no grant, writes no AWS profile and starts no SSH broker.
    let commands: vilago_tools::CommandsFn = {
        let (home, key, conv, humans) =
            (mhome.clone(), mkey.clone(), mconv.clone(), mhumans.clone());
        let (req, here, turn_id, task) =
            (mreq.clone(), mhere.clone(), mturn.clone(), mtask.clone());
        std::sync::Arc::new(move || {
            let visitor = vilago_tools::visitor_here_in(&conv, here.as_ref(), &humans, &home);
            let mut environment =
                command_env(&home, &key, &humans, &credential_requester(&req, visitor));
            let turn = crate::proxy::turn_of(&humans, &key, &req, &conv, visitor, unattended);
            let lease = crate::proxy::apply(
                &home,
                &key,
                &mut environment,
                &turn,
                crate::held::Asker {
                    conv: conv.clone(),
                    turn: turn_id.clone(),
                    task: task.clone(),
                    operator: humans.operator().cloned(),
                },
            );
            // **Its commands behind the wall, where it's up** (Ponto step 16b).
            let wall = lease
                .as_ref()
                .and_then(|l| crate::egress::wall(&home, &key, l));
            // **Its grant's own paths** (#1526 P1 (b)): its SSH directory
            // (Ponto step 17a), where it has one.
            let grant_paths = lease
                .as_ref()
                .map(|l| l.sandbox_paths())
                .unwrap_or_default();
            vilago_tools::Commands {
                environment,
                wall,
                grant_paths,
                keep: lease
                    .map(|l| std::sync::Arc::new(l) as _)
                    .into_iter()
                    .collect(),
            }
        })
    };
    let ctx: vilago_tools::CtxFn = Box::new(move || {
        // **Opened per call, and held for it** (#570): a non-member's inbox is
        // reached through a handle, not by name. See `vilago_tools::open_inbox`.
        let folder = vilago_tools::turn_folder(&mhome, &mconv, &mkey, mmember.contains(&mconv));
        ToolCtx {
            began,
            own: own.clone(),
            stop: mstop.clone(),
            images: images.clone(),
            images_off: images_off.clone(),
            calendar_sync: Some(calendar_sync.clone()),
            calendar_read: Some(calendar_read.clone()),
            calendar_prepare: Some(calendar_prepare.clone()),
            mail_prepare: Some(mail_prepare.clone()),
            bluesky_prepare: Some(bluesky_prepare.clone()),
            mail_read: Some(mail_read.clone()),
            // **A connection's adopted tools** (Ponto step 9b), run on the
            // runtime the turn began on.
            adopted: mcp_hook.clone(),
            pay: Some(crate::browser_pay::hook(&mhome)),
            call_api: call_api_hook.clone(),
            report_bug: report_bug_hook.clone(),
            sign_list: sign_list_hook.clone(),
            sign_file: sign_file_hook.clone(),
            known_keys: known_keys_hook.clone(),
            connect: connect_hook.clone(),
            quiet: quiet_run.clone(),
            mail_linked,
            call: None,
            commands: Some(commands.clone()),
            // **Nothing is handed in** (#1947): an agent never holds a key.
            masked: None,
            bluesky_read: Some(bluesky_read.clone()),
            site_login: Some(site_login.clone()),
            run_shims: None,
            // Set up for a call that runs a command (#1526): `commands`.
            wall: None,
            grant_paths: Vec::new(),
            images_made: images_made.clone(),
            others: mothers.clone(),
            here: mhere.clone(),
            asked_by: masked.clone(),
            task: mtask.clone(),
            siblings: siblings.clone(),
            seated,
            follows: mfollows.clone(),
            // The SAME directory the spawned runtime confines an agent to, so a
            // routed agent and a spawned one work in one place and can be moved
            // between providers without losing what they have written.
            workspace: {
                let ws = mws.clone();
                // Created here rather than assumed: a routed agent has no process,
                // so nothing else has made it, and `under` canonicalises the
                // workspace and fails if it is missing.
                let _ = std::fs::create_dir_all(&ws);
                ws
            },
            // **This room's folder if the agent is in the room; its own inbox in
            // that room if it is not.**
            //
            // An agent in two rooms sees two folders and reaches neither from the
            // other, so joining and leaving needs no mechanism: the grant follows
            // the turn and there is no standing one to revoke.
            //
            // A NON-MEMBER gets a directory rather than the room. It is reachable
            // through the row it was given -- it has to be, or the work cannot be
            // done -- but not over everything every member has written, which is
            // what `.rw(room)` plus `run`'s shell would have been. See
            // `vilago_tools::inbox_dir`. A spawned CLI's sandbox grants its shell
            // the folder this same function picks (`Place::start`).
            room: match &folder {
                Ok(f) => f.path.clone(),
                Err(e) => {
                    eprintln!("vilago: no room folder for {}: {e:#}", mconv.0);
                    // A path that does not exist: `in_room` canonicalises the root
                    // and refuses, so a broken folder means the shared tools
                    // decline rather than resolving somewhere unintended.
                    vilago_tools::no_room_folder(&mhome)
                }
            },
            room_pin: folder.as_ref().ok().and_then(|f| f.pin.clone()),
            // Who this agent is to git, and what it may reach on GitHub, are
            // in what `commands` sets up for a command (#1526).
            environment: Vec::new(),
            keep: Vec::new(),
            // **The grant, read per turn from the definition.** Authoritative:
            // `Registry::call` consults this, which is where both transports
            // arrive. `Surface::granted` narrows the OFFERED list from the same
            // value, but a list is presentation and this is the gate.
            grant: crate::state::grant_of(&mhome, &mkey, mhumans.is_envoy(&mkey)),
            // **Read per turn, not captured at boot**, the same way the provider
            // mapping is: adding a toolchain is then an edit to config.toml rather
            // than a restart. A config that has gone bad falls back to none, which
            // costs `run` the toolchains and never the turn.
            toolchains: toolchains.clone(),
            person_dirs: person_dirs.clone(),
            share: share.clone(),
            soul: msoul.clone(),
            // **Its person's switch, read per turn** (#935 1b), like the grant.
            may_call: vilago_core::Definition::load(&instance_dir(&mhome, &mkey))
                .map(|d| d.may_call)
                .unwrap_or(false),
            memory: Memory::open(&mhome, &mkey).expect("open memory"),
            tasks: {
                let tasks = vilago_core::Tasks::open(&tasks_root).expect("open tasks");
                let tasks = match (&mtask, assignment) {
                    (Some(id), Some(seq)) => tasks.working_on(id.clone(), seq),
                    _ => tasks,
                };
                match &own_moves {
                    Some(own) => tasks.with_own_moves(own.clone()),
                    None => tasks,
                }
            },
            questions: vilago_core::Questions::open(&tasks_root).expect("open the question stores"),
            home: mhome.clone(),
            mise: mise::bin(),
            outbox: vilago_core::Outbox::open(&tasks_root).expect("open outbox"),
            // One store per install, like the board: a schedule is bound to the
            // room it was created in and the tools scope themselves to `ctx.conv`.
            schedules: vilago_core::Schedules::open(&tasks_root).expect("open schedules"),
            timeline: Timeline::open(&mhome, &mconv).expect("open timeline"),
            humans: mhumans.clone(),
            roles: roles.clone(),
            member_of: mmember.clone(),
            seat_rows: seat_rows.clone(),
            check_openpgp: check_openpgp.clone(),
            envoys_kept_out: mkept.clone(),
            turn: mturn.clone(),
            providers: providers.clone(),
            no_tool_list_providers: no_tool_list_providers.clone(),
            keys_from_chat: keys_from_chat.clone(),
            runs_on: runs_on.clone(),
            instance: mkey.clone(),
            conv: mconv.clone(),
            conv_name: mname.clone(),
            requester: mreq.clone(),
            unattended,
            audience: maud.clone(),
        }
    });

    let (obs_home, obs_conv, obs_key) = (home.to_path_buf(), conv.clone(), key.clone());
    let obs_turn = turn.clone();
    // Every outcome is recorded, not only delivered into the agent's reply.
    // n-way #1069 cost three live runs because a refusal went into an app
    // payload and nowhere else, which from every log on the box is
    // indistinguishable from the update vanishing.
    let observe: vilago_tools::ObserveFn = Box::new(move |name, args, outcome| {
        let (what, reason) = match outcome {
            Outcome::Ok(s) => (format!("tool {name} ok"), s.clone()),
            Outcome::Refused { reason } => (format!("tool {name} REFUSED"), reason.clone()),
            Outcome::Failed { reason } => (format!("tool {name} failed"), reason.clone()),
        };
        println!("vilago: {what}: {}", for_the_log(name, outcome, &reason));
        // `mail_json`'s answer is machine output for a shell (#895) -- a day's
        // newsletters, read whole -- and not something said in the room.
        let reason = timeline_reason(name, outcome, reason);
        // RECORDS, never sends: the beat carries it, at most once a minute.
        // Every reaction is a separate encrypted SMTP send, and the unthrottled
        // version of this produced 30-50 per message.
        // A withheld tool's record isn't a use of it (#1227's re-check).
        let record = matches!(outcome, Outcome::Refused { reason }
            if reason.starts_with(vilago_core::WITHHELD_RECORD));
        if !record {
            activity
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .tool(name);
        }
        // **A turn whose `task_act` was withheld** (#1816): a work turn's
        // row carries on, as `work::settle_work_turn` reads.
        if name == "task_act" && record {
            crate::work::withheld_act(&obs_home, &obs_turn);
        }
        // **What a work turn did, for its row if it's stopped** (#1821).
        if !record {
            crate::work::saw(&obs_home, &obs_turn, name, args, outcome);
        }
        // **A turn that read untrusted content** (Ponto part C): its next
        // held change is offered once only.
        if crate::held::UNTRUSTED.contains(&name) && matches!(outcome, Outcome::Ok(_)) {
            crate::held::read_untrusted_in(&obs_home, &obs_turn);
        }
        // **Not a quiet run's** (#1933): nothing of it is in the room's
        // record unless it speaks. The log above has its calls.
        if obs_quiet {
            return;
        }
        if let Ok(l) = Timeline::open(&obs_home, &obs_conv) {
            let _ = l.append(
                Actor::Agent {
                    instance: obs_key.clone(),
                },
                None,
                EventKind::Decision { what, reason },
            );
        }
    });
    (ctx, observe)
}

/// **What a mail read says outside a private chat** (#1863; Yuki, 21 Nov):
/// nothing of the mail, and the way to ask instead.
pub(crate) const MAIL_NOT_HERE: &str = "Your person's mail isn't read where others can see the answer, so nothing of it was looked at. Offer to answer in your one-to-one with them.";

/// **A turn's mail read** (#1863): its person's mail where the chat is
/// private to them ([`crate::turn_spawned::private_here`]), else refused
/// before anything is read, saying so. `search_mail`, `read_mail`,
/// `save_attachment` and the `mxr` shim's `mail_json` all read through it.
pub(crate) fn mail_read_for(
    home: &Path,
    person: &vilago_core::HumanId,
    private: bool,
) -> vilago_tools::MailRead {
    let (home, person) = (home.to_path_buf(), person.clone());
    mail_gate(
        private,
        std::sync::Arc::new(move |ask, account| {
            crate::mail_read::answer(&home, &person, ask, account)
        }),
    )
}

/// `read` where `private`, else a read that refuses and asks nothing.
fn mail_gate(private: bool, read: vilago_tools::MailRead) -> vilago_tools::MailRead {
    if private {
        return read;
    }
    std::sync::Arc::new(|_, _| Err(vilago_tools::refused(MAIL_NOT_HERE)))
}

#[cfg(test)]
mod mail_in_a_group {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use vilago_tools::{MailAsk, Registry, Requester, ToolCtx};

    /// **In a group with others, no mail tool reads anything** (#1863):
    /// `search_mail`, `read_mail`, `save_attachment` and the shell's `mail_json` are
    /// each refused with the sentence, and the read behind them is never
    /// asked. In a private chat, each is answered by it.
    #[test]
    fn a_groups_mail_read_is_refused_and_asks_nothing() {
        let dir = vilago_core::test_support::scratch("mail-in-a-group");
        let asked = Arc::new(AtomicUsize::new(0));
        let read = |private: bool| {
            let a = asked.clone();
            super::mail_gate(
                private,
                Arc::new(move |_: MailAsk, _: Option<&str>| {
                    a.fetch_add(1, Ordering::SeqCst);
                    Ok("From Acme: the invoice, 12 Nov".to_string())
                }),
            )
        };
        let r = Registry::standard();
        let calls = [
            ("search_mail", serde_json::json!({"query": "invoice"})),
            ("read_mail", serde_json::json!({"id": "m1"})),
            (
                "save_attachment",
                serde_json::json!({"id": "m1", "index": 1}),
            ),
            ("mail_json", serde_json::json!({"cmd": "status"})),
        ];
        for (tool, args) in &calls {
            let mut c = ToolCtx::for_test(&dir, "j1", "room1", Requester::Owner);
            c.mail_read = Some(read(false));
            let out = r.call(&c, tool, args);
            assert!(!out.is_ok(), "{tool}: {}", out.text());
            assert!(
                out.text().contains(super::MAIL_NOT_HERE),
                "{tool}: {}",
                out.text()
            );
            assert!(!out.text().contains("Acme"), "{tool}: {}", out.text());
        }
        assert_eq!(asked.load(Ordering::SeqCst), 0, "the read was never asked");
        for (tool, args) in &calls {
            let mut c = ToolCtx::for_test(&dir, "j1", "room1", Requester::Owner);
            c.mail_read = Some(read(true));
            let out = r.call(&c, tool, args);
            assert!(out.text().contains("Acme"), "{tool}: {}", out.text());
        }
        assert_eq!(asked.load(Ordering::SeqCst), calls.len());
    }
}

/// **A turn's calendar read** (#1852): every event where the chat is
/// private to its person ([`crate::turn_spawned::private_here`]), else when
/// they're busy and nothing of what, saying so.
pub(crate) fn calendar_read_for(
    home: &Path,
    person: &vilago_core::HumanId,
    private: bool,
) -> vilago_tools::CalendarRead {
    let (home, person) = (home.to_path_buf(), person.clone());
    std::sync::Arc::new(move |from, days, account| {
        if private {
            crate::calendar::read_named(&home, &person, from, days, account)
        } else {
            crate::calendar::read_named_busy(&home, &person, from, days, account)
        }
    })
}

#[cfg(test)]
mod a_calendar_read_in_a_group {
    /// **A group read gets no titles, places or notes; a private one gets
    /// them all** (#1852), through the closure a turn's `read_calendar` calls.
    #[test]
    fn a_group_read_says_when_and_never_what() {
        let home = vilago_core::test_support::scratch("calendar-read-group");
        let yuki = vilago_core::HumanId("yuki".into());
        vilago_integrations::connections::link_google(
            &home,
            &yuki,
            "yuki@gmail.com",
            "abcdefghijklmnop",
        )
        .unwrap();
        let copy = crate::calendar::copy_dir(&home, &yuki);
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(copy.join(crate::calendar::KHAL_CONFIG), "[calendars]\n").unwrap();
        let bin = home.join("tools").join("bin").join("khal");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        vilago_core::test_support::write_script(
            &bin,
            "#!/bin/sh\ncase \"$*\" in\n*%busy%*) echo '%busy%14:00-15:00';;\n\
             *) echo '14:00-15:00 Oncologist (personal) :: Room 4, Mercy Hospital';;\nesac\n",
        )
        .unwrap();
        crate::calendar::read_calendars_with(&home, &bin);
        let group = super::calendar_read_for(&home, &yuki, false)("today", 1, None).unwrap();
        for what in ["Oncologist", "personal", "Room 4", "Mercy"] {
            assert!(!group.contains(what), "{what}: {group}");
        }
        assert!(group.contains("14:00-15:00: busy"), "{group}");
        assert!(group.contains("free and busy only"), "{group}");
        let own = super::calendar_read_for(&home, &yuki, true)("today", 1, None).unwrap();
        assert!(
            own.contains("14:00-15:00 Oncologist (personal) :: Room 4, Mercy Hospital"),
            "{own}"
        );
    }
}

/// **A person's own data is not printed into the harness's log** (#895,
/// #896): a successful read of their mail or calendar is logged by its size.
/// MEASURED on base before this: `read_mail`'s whole message, one log line
/// per line of it, in `docker logs`. A refusal or a failure is still logged
/// whole -- it says what went wrong, and holds none of their data.
const PRIVATE_READS: &[&str] = &[
    "search_mail",
    "read_mail",
    "save_attachment",
    "read_calendar",
    "mail_json",
    "bluesky_read",
    "bluesky_messages",
    // **What the person typed into Setup's search, and what it found**
    // (#1829; j2 on #1849).
    "web_search",
];

/// **What a tool hands back of somebody else's making** (#896): a command's
/// output, a file, a skill, what was said in the room, a memory. Logged by
/// size like [`PRIVATE_READS`]: MEASURED on home, an agent's `cargo test`
/// panics and printed source were in `docker logs` this way, unlabelled.
const CONTENT_TOOLS: &[&str] = &["run", "read_file", "read_skill", "search_room", "recall"];

/// **What a tool answers that isn't for anyone to read** (#1110):
/// `chrome_start`'s hold key. Logged by size, never put in a timeline.
const HELD_BACK: &[&str] = &["chrome_start"];

/// **What the timeline is told of a call**: `mail_json`'s and
/// [`HELD_BACK`]'s answers by their size, everything else as said.
fn timeline_reason(name: &str, outcome: &Outcome, reason: String) -> String {
    if (name == "mail_json" || HELD_BACK.contains(&name)) && outcome.is_ok() {
        for_the_log(name, outcome, &reason)
    } else {
        reason
    }
}

/// How much of any other result's first line is logged.
const LOG_LINE_MAX: usize = 200;

/// **One labelled line per tool outcome, never more** (#896). The observer
/// printed every result whole, and a result of many lines became that many
/// unprefixed lines in the harness's log: MEASURED on base, 2026-10-07, over
/// 1,500 such lines after `tool … ok` alone -- mail, calendar, skills, room
/// messages. A private read or a content tool is logged by its size; any
/// other outcome, a refusal or failure included, by its first line, cut at
/// [`LOG_LINE_MAX`], with how much more there was. The timeline keeps the
/// whole of it, as before (but `mail_json`'s, #895).
pub(crate) fn for_the_log(name: &str, outcome: &Outcome, said: &str) -> String {
    if outcome.is_ok()
        && (PRIVATE_READS.contains(&name)
            || CONTENT_TOOLS.contains(&name)
            || HELD_BACK.contains(&name))
    {
        return format!("({} bytes, not logged)", said.len());
    }
    // **Not the person's username for a website** (#2058's side finding).
    let hidden;
    let said = if name == "site_login" {
        hidden = crate::site_login::username_hidden(said);
        hidden.as_str()
    } else {
        said
    };
    let mut lines = said.lines();
    let first = lines.next().unwrap_or("");
    let more = lines.count();
    let cut: String = first.chars().take(LOG_LINE_MAX).collect();
    if more == 0 && cut.len() == first.len() {
        cut
    } else {
        format!("{cut} ... (+{more} more line(s), {} bytes)", said.len())
    }
}

#[cfg(test)]
mod a_persons_data_in_the_log {
    use super::*;

    /// **#896's LEAKMARK**: a `run` that wrote `LEAKMARK` to stderr -- which
    /// `run` folds into its output -- is not in the harness's log line, and
    /// no outcome, however many lines, logs as more than one line.
    /// **The relay's hold key is never logged or put in the timeline**
    /// (#1110 LLD §4.4): `chrome_start`'s answer is logged by its size.
    #[test]
    fn chrome_starts_answer_is_held_back() {
        let said = r#"{"port":40001,"hold":"HOLDKEY"}"#;
        let ok = Outcome::Ok(said.into());
        assert!(!for_the_log("chrome_start", &ok, said).contains("HOLDKEY"));
        assert!(!timeline_reason("chrome_start", &ok, said.into()).contains("HOLDKEY"));
        assert_eq!(timeline_reason("send_file", &ok, "sent".into()), "sent");
    }

    #[test]
    fn a_commands_output_never_reaches_the_log_and_every_outcome_is_one_line() {
        let out = "LEAKMARK\nthread 'main' panicked at src/lib.rs:1:1\n";
        let logged = for_the_log("run", &Outcome::Ok(out.into()), out);
        assert!(!logged.contains("LEAKMARK"), "{logged}");
        assert!(!logged.contains("panicked"), "{logged}");
        for name in CONTENT_TOOLS {
            assert!(!for_the_log(name, &Outcome::Ok(out.into()), out).contains("LEAKMARK"));
        }
        let long = format!("{}\n{}", "x".repeat(500), "second line");
        for outcome in [
            Outcome::Ok(long.clone()),
            Outcome::Failed {
                reason: long.clone(),
            },
            Outcome::Refused {
                reason: long.clone(),
            },
        ] {
            let logged = for_the_log("schedule_job", &outcome, &long);
            assert_eq!(logged.lines().count(), 1, "{logged}");
            assert!(!logged.contains("second line"), "{logged}");
            assert!(
                logged.ends_with(&format!("(+1 more line(s), {} bytes)", long.len())),
                "{logged}"
            );
        }
    }

    #[test]
    fn a_read_of_their_mail_is_logged_by_size_and_a_refusal_whole() {
        let mail = "Subject: lunch\nNoon at the usual place.";
        for name in PRIVATE_READS {
            let logged = for_the_log(name, &Outcome::Ok(mail.into()), mail);
            assert_eq!(logged, format!("({} bytes, not logged)", mail.len()));
            assert!(!logged.contains("Noon"));
        }
        let refused = Outcome::Refused {
            reason: "search_mail may only be used at the request of yuki".into(),
        };
        assert_eq!(
            for_the_log(
                "search_mail",
                &refused,
                "search_mail may only be used at the request of yuki"
            ),
            "search_mail may only be used at the request of yuki"
        );
        assert_eq!(
            for_the_log("list_schedules", &Outcome::Ok("nothing".into()), "nothing"),
            "nothing"
        );
    }
}

/// **The tools a spawned turn is served**: the phase's, less `read_skill` for
/// a runtime that loads the skills itself ([`Cli::reads_skills`]). The Claude
/// CLI reads them from its plugin directory, so a second way to the same text
/// would be prompt spent on nothing. A codex turn keeps it: codex loads none.
///
/// **A turn a job started is listed none of what needs its person present**
/// ([`Phase::registry_for`], #2191): served and refused still, so its calls
/// meet the gate, but not shown, and the session digest is of the whole list.
pub(crate) fn served_tools(phase: &Phase, cli: Cli, unattended: bool) -> vilago_tools::Registry {
    let tools = phase.registry_for(unattended);
    if cli.reads_skills() {
        tools.without(&["read_skill"])
    } else {
        tools
    }
}

/// **A routed turn's shim endpoint, and what its tools are given** (#1205;
/// Yuki, 2026-10-23: capabilities for every provider type).
pub(crate) struct RoutedShims {
    pub(crate) ctx: vilago_tools::CtxFn,
    /// **The tools of its person's remote MCP connections this turn may
    /// use** (Ponto step 9b), for its registry: read from the turn's first
    /// context.
    pub(crate) adopted: Vec<vilago_tools::AdoptedTool>,
    pub(crate) observe: vilago_tools::ObserveFn,
    pub(crate) end: Option<EndShims>,
    pub(crate) daemon: Option<EndDaemon>,
}

/// **What ends a turn's shim endpoint**: its server, its Chromes and its
/// pointer, a routed turn's or a spawned turn's `run`'s (#1205; deploy's
/// review of #1280, N1).
pub(crate) type EndShims = (
    vilago_mcp::StopOnDrop,
    vilago_browser::host::EndTurn,
    EndPointers,
);

/// **Whether a routed turn gets a shim endpoint** (#1205).
///
/// Only in the container, where the harness starts Chromes; never an
/// envoy's or a ring note's (neither has shims as a CLI); never in a room with
/// a visitor (property 8, a second layer on #971 R3); and only for a phase
/// whose tools include `run`, the only way in.
pub(crate) fn shims_wanted(
    in_container: bool,
    envoy: bool,
    reduced: bool,
    visitor: bool,
    has_run: bool,
) -> bool {
    in_container && !envoy && !reduced && !visitor && has_run
}

/// **A routed turn's shim endpoint** (#1205).
#[allow(clippy::too_many_arguments)]
///
/// The same [`TurnSocket`] a spawned turn's tools are served on, serving only
/// what the shims ask (`chrome_start`, `mail_json`) as this turn's own tool
/// context and observer (properties 2 and 3), with its Chromes' key begun
/// first (deploy's review of #1146, M5). Its `run` is given the instance's
/// socket folder, this turn's own pointer folder and no other (properties 1
/// and 9), the shims, and a session of its own that isn't the pointer's name
/// (property 7). It all ends with the turn (property 4); its agent-browser
/// daemon is stopped then too (property 10).
pub(crate) fn routed_shims(
    home: &Path,
    key: &InstanceKey,
    phase: &Phase,
    humans: &vilago_core::Humans,
    grant: &vilago_core::Grant,
    ctx: vilago_tools::CtxFn,
    observe: vilago_tools::ObserveFn,
) -> Result<RoutedShims> {
    let first = ctx();
    // **Its granted tools** (#1205's review, F1): no socket, thread or
    // pointer for a `run` its grant refuses.
    let granted = phase.registry().granted(grant);
    let adopted = crate::mcp_adopt::for_turn(home, &first, &granted.names());
    if !shims_wanted(
        in_container(home),
        humans.is_envoy(key),
        first.reduced(),
        first.visitor_here(),
        granted.names().contains(&"run"),
    ) {
        return Ok(RoutedShims {
            ctx,
            adopted,
            observe,
            end: None,
            daemon: None,
        });
    }
    // **What can't be made leaves the turn without an endpoint** (#1205's
    // review, F2): a routed turn that may never open a browser isn't failed
    // over it.
    let made = (|| -> Result<(TurnSocket, PathBuf, PathBuf)> {
        let socket = TurnSocket::make(home, key)?;
        let shims = crate::cli::write_shims(home)?;
        let exe = std::env::current_exe()?
            .parent()
            .context("vilago binary dir")?
            .to_path_buf();
        Ok((socket, shims, exe))
    })();
    let (
        TurnSocket {
            sockdir,
            mcp,
            endpoint: _,
            pointer,
            ptr,
        },
        shims,
        exe,
    ) = match made {
        Ok(m) => m,
        Err(e) => {
            eprintln!("vilago: {key}'s turn has no shim endpoint: {e:#}");
            return Ok(RoutedShims {
                ctx,
                adopted,
                observe,
                end: None,
                daemon: None,
            });
        }
    };
    type Ctx = dyn Fn() -> vilago_tools::ToolCtx + Send + Sync;
    type Observe = dyn Fn(&str, &serde_json::Value, &vilago_tools::Outcome) + Send + Sync;
    let ctx: std::sync::Arc<Ctx> = std::sync::Arc::from(ctx);
    let observe: std::sync::Arc<Observe> = std::sync::Arc::from(observe);
    let end_browsers = browsers_of(home, vilago_tools::chromes_turn(&first));
    let served = {
        let (c, o) = (ctx.clone(), observe.clone());
        std::sync::Arc::new(McpSession {
            registry: granted.unlisted_only(),
            ctx: Box::new(move || c()),
            observe: Box::new(
                move |n: &str, a: &serde_json::Value, out: &vilago_tools::Outcome| o(n, a, out),
            ),
            repeats: Default::default(),
            // Its own commands' tools, not the turn's: the turn's session
            // says it (`Place::start`).
            near: None,
        })
    };
    let stop = vilago_mcp::Stop::default();
    let end_server = vilago_mcp::StopOnDrop(stop.clone());
    serve_tools(&end_browsers, mcp, served, stop);
    let session = browser_session();
    let given = run_shims_of(home, sockdir, ptr.path(), &pointer, shims, exe, &session);
    let daemon = EndDaemon {
        ws: first.own_root().to_path_buf(),
        session,
        _own: first.own.clone(),
    };
    let surface_ctx: vilago_tools::CtxFn = {
        let c = ctx.clone();
        Box::new(move || {
            let mut t = c();
            t.run_shims = Some(given.clone());
            t
        })
    };
    let surface_observe: vilago_tools::ObserveFn = Box::new(
        move |n: &str, a: &serde_json::Value, out: &vilago_tools::Outcome| observe(n, a, out),
    );
    Ok(RoutedShims {
        ctx: surface_ctx,
        adopted,
        observe: surface_observe,
        end: Some((
            end_server,
            end_browsers,
            EndPointers {
                pointer,
                _folder: ptr,
            },
        )),
        daemon: Some(daemon),
    })
}

/// **What a turn's `run` is given to reach the harness's browser** (#1205;
/// j6 on base, 2026-10-26): its socket folder, its own pointer folder, the
/// shims and the binary's folder to read; the shims first on its PATH; and
/// in its environment its pointer, the `chrome` shim, a session of its own
/// and the daemon's idle end. A routed turn's and a spawned one's alike.
fn run_shims_of(
    home: &Path,
    sockdir: PathBuf,
    ptr: &Path,
    pointer: &Path,
    shims: PathBuf,
    exe: PathBuf,
    session: &str,
) -> vilago_tools::RunShims {
    vilago_tools::RunShims {
        sockets: vec![sockdir],
        read: vec![ptr.to_path_buf(), shims.clone(), exe],
        path_first: shims,
        env: vec![
            (
                crate::cli::TOOLS_POINTER.to_string(),
                pointer.display().to_string(),
            ),
            (
                "AGENT_BROWSER_EXECUTABLE_PATH".to_string(),
                crate::cli::chrome_shim(home).display().to_string(),
            ),
            ("AGENT_BROWSER_SESSION".to_string(), session.to_string()),
            (
                "AGENT_BROWSER_IDLE_TIMEOUT_MS".to_string(),
                "600000".to_string(),
            ),
        ],
    }
}

/// **Serve this turn's tools, once its browsers' key has begun** (deploy's
/// review of #1146, M5): a `chrome_start` served before [`browsers_of`]
/// would find an earlier phase's end and refuse the answer's browser.
/// Asking for its guard is what pins the order: there is no serving before
/// it exists.
pub(crate) fn serve_tools(
    _begun: &vilago_browser::host::EndTurn,
    mcp: McpServer,
    session: std::sync::Arc<McpSession>,
    stop: vilago_mcp::Stop,
) {
    std::thread::spawn(move || mcp.serve(session, stop));
}

/// **This turn's Chromes, from now until it ends** (#1110 LLD §4.1): its
/// key begun again (the final review of PR 2a, C1), since an agent's triage,
/// answer and rows for one message share a turn id and an earlier phase's
/// end mustn't refuse this one's browser; and the guard that ends them.
pub(crate) fn browsers_of(home: &Path, turn: String) -> vilago_browser::host::EndTurn {
    vilago_browser::host::begin_turn(home, &turn);
    vilago_browser::host::EndTurn {
        home: home.to_path_buf(),
        turn,
    }
}

#[cfg(test)]
mod what_a_turns_tools_reach {
    use crate::config;
    use crate::general_tests::fixtures::a_turn_on_the_homes_config;
    use crate::general_tests::fixtures::call_scratch;
    use crate::state::save_state;
    use crate::state::Assignment;
    use crate::state::State;
    use vilago_core::ConvId;
    use vilago_core::InstanceKey;
    use vilago_tools::Requester;

    /// What `generate_image` answers on a turn, called the way an agent calls
    /// it.
    fn asks_for_a_picture(ctx: &vilago_tools::ToolCtx) -> String {
        vilago_tools::Registry::standard()
            .call(
                ctx,
                "generate_image",
                &serde_json::json!({"prompt": "a sailboat"}),
            )
            .text()
            .to_string()
    }

    /// **A turn on the config `vilago setup` writes for OpenRouter can make
    /// pictures** (#504). MEASURED 2026-09-29 on a Spawn droplet: before this,
    /// the same install had no image client.
    #[test]
    fn a_turn_on_an_openrouter_setup_has_an_image_client() {
        let home = call_scratch("images-setup");
        crate::setup::write_openrouter_for_test(&home);
        let ctx = a_turn_on_the_homes_config(&home);
        assert!(ctx.images.is_some(), "no image client on setup's config");
        assert!(ctx.images_off.is_none(), "{:?}", ctx.images_off);
    }

    /// **A turn with no `[images]` on an install whose provider is OpenRouter
    /// is told that, not "add OpenRouter"** (#504), and a broken `[images]` is
    /// named as broken. Asked through the registry, as an agent asks.
    #[test]
    fn a_turn_without_pictures_is_told_why_for_this_install() {
        let home = call_scratch("images-off");
        std::fs::create_dir_all(home.join("secrets")).unwrap();
        std::fs::write(home.join("secrets/openrouter"), "sk-or-test\n").unwrap();
        let provider = "[providers.openrouter]\nkind = \"openai-compatible\"\n\
                        base_url = \"https://openrouter.ai/api/v1\"\n\
                        api_key_file = \"secrets/openrouter\"\nmodel = \"z-ai/glm-5.3-flash\"\n";
        std::fs::write(home.join("config.toml"), provider).unwrap();
        let said = asks_for_a_picture(&a_turn_on_the_homes_config(&home));
        assert!(said.contains("key_from = \"openrouter\""), "{said}");
        assert!(
            !said.contains("add OpenRouter or OpenAI from chat"),
            "{said}"
        );

        let broken = call_scratch("images-broken");
        std::fs::write(
            broken.join("config.toml"),
            format!("{provider}\n[images]\napi_key_file = \"secrets/missing\"\n"),
        )
        .unwrap();
        let said = asks_for_a_picture(&a_turn_on_the_homes_config(&broken));
        assert!(said.contains("is set but can't be used"), "{said}");

        // No OpenRouter provider at all: the tool's own answer, which is right
        // there.
        let bare = call_scratch("images-bare");
        std::fs::write(
            bare.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let said = asks_for_a_picture(&a_turn_on_the_homes_config(&bare));
        assert!(
            said.contains("add OpenRouter or OpenAI from chat"),
            "{said}"
        );

        // OpenRouter's address but no key to borrow: naming it in `key_from`
        // would not work, so the general answer again.
        let keyless = call_scratch("images-keyless");
        std::fs::write(
            keyless.join("config.toml"),
            "[providers.openrouter]\nkind = \"openai-compatible\"\n\
             base_url = \"https://openrouter.ai/api/v1\"\nmodel = \"z-ai/glm-5.3-flash\"\n",
        )
        .unwrap();
        let said = asks_for_a_picture(&a_turn_on_the_homes_config(&keyless));
        assert!(
            said.contains("add OpenRouter or OpenAI from chat"),
            "{said}"
        );
    }

    /// **A borrowed key never reaches another address** (#508). `[images]`
    /// borrows OpenRouter's key but points at a local listener standing in for
    /// some other service: the turn has no image client, the agent is told why
    /// when it asks for a picture, and the listener sees no connection -- so
    /// not the key.
    ///
    /// **The control is the same listener with the addresses matching**, which
    /// does get a connection when a picture is asked for. Without it, "nothing
    /// arrived" would pass for a listener nothing could have reached.
    #[test]
    fn a_borrowed_key_is_never_sent_to_another_address() {
        let config_for = |home: &std::path::Path, provider: &str, images: &str| {
            std::fs::create_dir_all(home.join("secrets")).unwrap();
            std::fs::write(home.join("secrets/openrouter"), "sk-or-test\n").unwrap();
            std::fs::write(
                home.join("config.toml"),
                format!(
                    "[providers.openrouter]\nkind = \"openai-compatible\"\n\
                     base_url = \"{provider}\"\napi_key_file = \"secrets/openrouter\"\n\
                     model = \"z-ai/glm-5.3-flash\"\n\n\
                     [images]\nkey_from = \"openrouter\"\nbase_url = \"{images}\"\n"
                ),
            )
            .unwrap();
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let elsewhere = format!("http://{}/v1", listener.local_addr().unwrap());

        let home = call_scratch("images-elsewhere");
        config_for(&home, "https://openrouter.ai/api/v1", &elsewhere);
        let ctx = a_turn_on_the_homes_config(&home);
        assert!(ctx.images.is_none(), "an image client for another address");
        let said = asks_for_a_picture(&ctx);
        assert!(
            said.contains("would send provider \"openrouter\"'s key to")
                && said.contains(&elsewhere),
            "{said}"
        );
        assert!(
            matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "the other address was connected to"
        );

        // The control: the provider at that same address, so the key may go
        // there, and asking for a picture reaches the listener.
        let control = call_scratch("images-same-place");
        config_for(&control, &elsewhere, &elsewhere);
        let ctx = a_turn_on_the_homes_config(&control);
        assert!(
            ctx.images.is_some(),
            "no image client for the provider's own address"
        );
        let reached = std::thread::spawn(move || {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while std::time::Instant::now() < until {
                if let Ok((s, _)) = listener.accept() {
                    drop(s);
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            false
        });
        let _ = asks_for_a_picture(&ctx);
        assert!(
            reached.join().unwrap(),
            "the control never reached the listener"
        );
    }

    /// **A turn's mail tools ask about its own person's mail** (#449):
    /// built through `tool_wiring`, as a turn builds them, for one of Yuki's
    /// agents, whose hook must ask `mail_read` about Yuki and nobody else. No
    /// mxr runs: Yuki has no mail linked, so the ask is recorded and answered
    /// before the reader is touched (#1218).
    #[test]
    fn a_turns_mail_tools_ask_about_its_own_persons_mail() {
        let home = call_scratch("mail-person");
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        save_state(&home, &st).unwrap();
        let activity = std::sync::Arc::new(std::sync::Mutex::new(
            vilago_core::activity::State::armed(std::time::Instant::now(), 1),
        ));
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            follows: &[],
            home: &home,
            cfg: None,
            key: &InstanceKey::new("yuki", "j1"),
            // **His one-to-one with j1** (#1863): mail is read only where
            // the chat is private to him.
            conv: &ConvId::direct("yuki@x", "j1@x"),
            conv_name: "room",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &st.registry,
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        let mail = make().mail_read.expect("a turn has the mail hook");
        let said = mail(
            vilago_tools::MailAsk::Search {
                query: "invoice".into(),
                limit: 5,
            },
            None,
        )
        .unwrap();
        // Yuki has no mail of his own, so no daemon starts, and he is told to
        // set mail up.
        assert!(said.contains("Mail is not set up for yuki"), "{said}");
        assert_eq!(crate::mail_read::asked_about(&home), vec![yuki]);
    }

    /// **A turn's `site_login` asks about its own person's logins** (#1110):
    /// built through `tool_wiring`, as a turn builds them. Yuki has no logins,
    /// so the answer says so, and nothing else is asked.
    #[test]
    fn a_turns_site_login_asks_about_its_own_persons_logins() {
        let home = call_scratch("site-login-person");
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        save_state(&home, &st).unwrap();
        let activity = std::sync::Arc::new(std::sync::Mutex::new(
            vilago_core::activity::State::armed(std::time::Instant::now(), 1),
        ));
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            follows: &[],
            home: &home,
            cfg: None,
            key: &InstanceKey::new("yuki", "j1"),
            conv: &ConvId("room".into()),
            conv_name: "room",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &st.registry,
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        // Sam's login is Sam's (deploy's review of #1156): Yuki's agent's hook
        // never finds it, and finds Yuki's.
        for (who, host) in [("sam", "sam.example"), ("yuki", "yuki.example")] {
            crate::sites::add(
                &home,
                &vilago_core::HumanId(who.into()),
                "someone@example.com",
                &format!("https://{host}/login"),
                &[format!("https://{host}")],
                &[format!("https://{host}")],
                "pw",
                &[],
                1_000,
            )
            .unwrap();
        }
        let site = make().site_login.expect("a turn has the site_login hook");
        let ask = |s: &str| {
            site(vilago_tools::SiteAsk {
                harness_browser: false,
                site: s.into(),
                action: vilago_tools::SiteAction::Open,
                key: "yuki/j1 m1".into(),
                row: None,
                from: "room".into(),
                conv: ConvId("room".into()),
            })
            // Its words, refused or not (#1217: a refusal is an `Err`).
            .unwrap_or_else(|e| format!("{e:#}"))
        };
        let said = ask("sam.example");
        assert!(
            said.contains("no website login for sam.example"),
            "Sam's login isn't Yuki's: {said}"
        );
        let said = ask("yuki.example");
        assert!(
            !said.contains("no website login"),
            "Yuki's own login is found: {said}"
        );
    }

    /// **Which turns are cut down** (#1133), as the one wiring every runtime's
    /// tools share builds their context, which a spawned CLI's sandbox reads
    /// too (`Place::start`): a turn j1's person didn't ask for, in a group
    /// with others -- Bob's, or a job nobody of Yuki's set. Not Yuki's own turn
    /// there, not one in Yuki's one-to-one with j1, not one in his personal
    /// group (#1644), which keep what #1168 gives them; not an envoy's.
    #[test]
    fn a_turn_for_another_is_cut_down_outside_its_persons_own_chats() {
        let home = call_scratch("cut-down-wiring");
        let yuki = vilago_core::HumanId("yuki".into());
        let (j1, e1) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("yuki", "e1"),
        );
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&yuki, "e1", 2, "e1@x");
        st.registry
            .set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        save_state(&home, &st).unwrap();
        let (group, ours) = (ConvId("family".into()), ConvId("ours".into()));
        let one_to_one = ConvId::direct("j1@x", "yuki@x");
        // **Yuki's personal group, as a turn reads it** (#1644): set on the
        // turn's copy of the registry, as `InRoom` does.
        let mut humans = st.registry.clone();
        humans.personal_here.insert((ours.clone(), j1.clone()));
        let wired = |key: &InstanceKey,
                     conv: &ConvId,
                     requester: &Requester,
                     turn: &vilago_core::TurnId,
                     routed: bool| {
            let activity = std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), 1),
            ));
            let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
                routed,
                follows: &[],
                home: &home,
                cfg: None,
                key,
                conv,
                conv_name: "room",
                turn,
                requester,
                unattended: false,
                audience: &None,
                asked_by: None,
                humans: &humans,
                member_of: &std::collections::BTreeSet::new(),
                seat_rows: None,
                check_openpgp: None,
                envoys_kept_out: &Default::default(),
                others: &[],
                here: None,
                task: None,
                seated: false,
                soul: &vilago_core::soul::Soul::Default,
                activity,
            });
            make()
        };
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        for routed in [false, true] {
            let typed = vilago_core::TurnId::generated("cut-down");
            // **A ring note's turn, which isn't** (#1919): it has its own
            // folder rules (#1023), the workspace read-only among them, so
            // the prompt, which reads this, mustn't call it shut.
            let ring = vilago_core::TurnId::pebble("<note@x>");
            for (tag, key, conv, requester, turn, cut) in [
                ("Bob's, in a group", &j1, &group, &bob, &typed, true),
                (
                    "nobody's, in a group",
                    &j1,
                    &group,
                    &Requester::System,
                    &typed,
                    true,
                ),
                (
                    "Yuki's, in a group",
                    &j1,
                    &group,
                    &Requester::Owner,
                    &typed,
                    false,
                ),
                (
                    "nobody's, in Yuki's one-to-one",
                    &j1,
                    &one_to_one,
                    &Requester::System,
                    &typed,
                    false,
                ),
                (
                    "nobody's, in Yuki's personal group",
                    &j1,
                    &ours,
                    &Requester::System,
                    &typed,
                    false,
                ),
                (
                    "the envoy's",
                    &e1,
                    &group,
                    &Requester::System,
                    &typed,
                    false,
                ),
                (
                    "a ring note's, in a group",
                    &j1,
                    &group,
                    &Requester::System,
                    &ring,
                    false,
                ),
            ] {
                let c = wired(key, conv, requester, turn, routed);
                let tag = format!("{tag}, routed {routed}");
                assert_eq!(c.cut_down(), cut, "{tag}");
                if !c.reduced() {
                    assert_eq!(
                        vilago_tools::cut_down(requester, &humans, conv, key),
                        cut,
                        "{tag}: the rule without a ring note's exception"
                    );
                }
            }
        }
    }

    /// **A turn its person didn't ask for has a folder of its own on every
    /// runtime** (#1168; Yuki, 2026-10-25), from the one wiring Claude Code's,
    /// Codex's and a routed turn's tools share: Bob's turn of j1, and one
    /// nobody of j1's asked for, write neither the workspace nor through the
    /// harness's own file writes, and have a folder of their own beside it.
    /// Yuki's turn writes the workspace. An envoy's, nobody's by design, keeps
    /// its own folders.
    #[test]
    fn a_turn_for_another_has_a_folder_of_its_own_on_every_runtime() {
        let home = call_scratch("for-another-wiring");
        let yuki = vilago_core::HumanId("yuki".into());
        let (j1, e1) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("yuki", "e1"),
        );
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&yuki, "e1", 2, "e1@x");
        st.registry
            .set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        save_state(&home, &st).unwrap();
        let room = ConvId("room".into());
        let wired = |key: &InstanceKey, requester: &Requester, routed: bool| {
            let activity = std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), 1),
            ));
            let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
                routed,
                follows: &[],
                home: &home,
                cfg: None,
                key,
                conv: &room,
                conv_name: "room",
                turn: &vilago_core::TurnId::generated("for-another"),
                requester,
                unattended: false,
                audience: &None,
                asked_by: None,
                humans: &st.registry,
                member_of: &std::collections::BTreeSet::new(),
                seat_rows: None,
                check_openpgp: None,
                envoys_kept_out: &Default::default(),
                others: &[],
                here: None,
                task: None,
                seated: false,
                soul: &vilago_core::soul::Soul::Default,
                activity,
            });
            make()
        };
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        for routed in [false, true] {
            for (tag, key, requester, apart) in [
                ("Yuki's", &j1, &Requester::Owner, false),
                ("Bob's", &j1, &bob, true),
                ("nobody's", &j1, &Requester::System, true),
                ("the envoy's", &e1, &Requester::System, false),
            ] {
                let c = wired(key, requester, routed);
                let tag = format!("{tag}, routed {routed}");
                assert_eq!(c.own.is_some(), apart, "{tag}");
                assert_eq!(c.writes_workspace(), !apart, "{tag}");
                if let Some(o) = &c.own {
                    assert_eq!(
                        o.path.parent(),
                        Some(crate::state::instance_dir(&home, key).as_path()),
                        "{tag}"
                    );
                    assert_eq!(c.own_root(), o.path.as_path(), "{tag}");
                }
            }
        }
    }

    /// **An envoy's work and jobs are nobody's on every runtime** (#971 M5;
    /// Yuki, 2026-10-23; deploy: every runtime they can wake). What j1 works
    /// as: on what Yuki's envoy e1 handed it in a group (`authority_for`, as
    /// a wake resolves it), on a row e1 posted from before rows said whose
    /// they were, and on a job e1 set (`fired_as`). Each reaches a spawned
    /// turn's tools -- Claude Code's or Codex's, one wiring for both -- and a
    /// routed turn's as nobody's: `search_mail` is refused, and neither a
    /// command nor a spawned CLI carries Yuki's GitHub token.
    #[test]
    fn an_envoys_work_and_jobs_are_nobodys_on_every_runtime() {
        let home = call_scratch("envoy-nobodys");
        std::fs::create_dir_all(home.join("secrets")).unwrap();
        std::fs::write(home.join("secrets/github"), "ghp_x\n").unwrap();
        let yuki = vilago_core::HumanId("yuki".into());
        let (j1, e1) = (
            InstanceKey::new("yuki", "j1"),
            InstanceKey::new("yuki", "e1"),
        );
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&yuki, "e1", 2, "e1@x");
        st.registry
            .set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        save_state(&home, &st).unwrap();
        let room = ConvId("room".into());
        let wired = |key: &InstanceKey, requester: &Requester, routed: bool| {
            let activity = std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), 1),
            ));
            let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
                routed,
                follows: &[],
                home: &home,
                cfg: None,
                key,
                conv: &room,
                conv_name: "room",
                turn: &vilago_core::TurnId::generated("m5"),
                requester,
                unattended: false,
                audience: &None,
                asked_by: None,
                humans: &st.registry,
                member_of: &std::collections::BTreeSet::new(),
                seat_rows: None,
                check_openpgp: None,
                envoys_kept_out: &Default::default(),
                others: &[],
                here: None,
                task: None,
                seated: false,
                soul: &vilago_core::soul::Soul::Default,
                activity,
            });
            make()
        };
        // e1, asked by Yuki in the group, hands j1 a row.
        let handed = vilago_tools::Registry::standard().call(
            &wired(&e1, &Requester::Owner, false),
            "assign_task",
            &serde_json::json!({"title": "the receipts", "to": "j1", "verb": "do", "pointer": "x.md"}),
        );
        assert!(handed.is_ok(), "{}", handed.text());
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let rows = tasks.rows().unwrap();
        let row = rows
            .iter()
            .find(|r| r.title.as_deref() == Some("the receipts"))
            .expect("handed");
        // And a row e1 posted, saying nothing of whose it is.
        let old = tasks
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(vilago_core::Party::Agent {
                    instance: e1.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("y.md").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: j1.clone(),
                },
                ..Default::default()
            })
            .unwrap();
        let old = tasks
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == old.id)
            .unwrap();
        // And a job e1 set, fired on j1.
        let job = vilago_core::Schedules::open(&home)
            .unwrap()
            .create_as(
                room.clone(),
                "0 9 * * *".into(),
                "the digest".into(),
                true,
                yuki.clone(),
                None,
                None,
                false,
                false,
                Some(e1.clone()),
                vilago_core::now(),
            )
            .unwrap();
        let j1_inst = st
            .registry
            .instances
            .iter()
            .find(|i| i.key() == j1)
            .unwrap()
            .clone();
        for (what, requester) in [
            (
                "handed by an envoy",
                crate::work::authority_for(&None, row, &j1, &st.registry),
            ),
            (
                "posted by an envoy",
                crate::work::authority_for(&None, &old, &j1, &st.registry),
            ),
            (
                "an envoy's job",
                crate::schedules::fired_as(&job, &j1_inst).requester_for(&st.registry, &j1),
            ),
        ] {
            for routed in [false, true] {
                let ctx = wired(&j1, &requester, routed);
                let said = vilago_tools::Registry::standard()
                    .call(&ctx, "search_mail", &serde_json::json!({"query": "x"}))
                    .text()
                    .to_string();
                assert!(
                    said.contains("may only be used at the request of Yuki"),
                    "{what}, routed {routed}: {said}"
                );
                assert!(
                    !ctx.for_a_command()
                        .environment
                        .iter()
                        .any(|(k, _)| k == "GH_TOKEN"),
                    "{what}, routed {routed}: a command carries the token"
                );
            }
            assert!(
                !crate::turn_spawned::spawned_env(
                    &home,
                    &j1,
                    &st.registry,
                    &requester,
                    false,
                    &room
                )
                .iter()
                .any(|(k, _)| k == "GH_TOKEN"),
                "{what}: the spawned CLI carries the token"
            );
        }
    }

    /// **A visitor asking an envoy, on every runtime** (#971 PR 4, LLD
    /// §4.4): Ann's request reaches e1's tools as nobody's, so what needs
    /// Yuki is refused, and e1 sees the rows this group has, as the group's
    /// card shows them to her. A spawned turn's context (Claude Code's, and
    /// Codex's wiring, though Codex is never an envoy) and a routed one's.
    #[test]
    fn a_visitor_asking_an_envoy_is_nobodys_and_sees_this_groups_rows_on_every_runtime() {
        let home = call_scratch("envoy-visitor");
        let yuki = vilago_core::HumanId("yuki".into());
        let e1 = InstanceKey::new("yuki", "e1");
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&yuki, "e1", 2, "e1@x");
        st.registry
            .set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        let room = ConvId("family".into());
        st.registry
            .add_visitor(vilago_core::Visitor {
                key: "A0A0A0A0".into(),
                address: "ann@x".into(),
                name: "Ann".into(),
                group: room.0.clone(),
                group_name: "Family".into(),
                made_by: yuki.clone(),
                made_at: 0,
                rest: Default::default(),
            })
            .unwrap();
        save_state(&home, &st).unwrap();
        vilago_core::Tasks::open(&home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(vilago_core::Party::Agent {
                    instance: e1.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("the-menu.md").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: e1.clone(),
                },
                ..Default::default()
            })
            .unwrap();
        // And one raised in another chat that has touched this one, which
        // isn't this group's to see (the review of #1288, M4).
        let other = ConvId("other".into());
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let elsewhere = tasks
            .create(vilago_core::NewRow {
                conv: other.clone(),
                by: Some(vilago_core::Party::Agent {
                    instance: e1.clone(),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("the-receipts.md").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: e1.clone(),
                },
                ..Default::default()
            })
            .unwrap();
        tasks
            .append(
                &elsewhere.id,
                &room,
                Some(vilago_core::Party::Agent {
                    instance: e1.clone(),
                }),
                vilago_core::TaskAct::Offered { note: None },
            )
            .unwrap();
        let ann = Requester::Other {
            address: "ann@x".into(),
            party: None,
        };
        let member_of: std::collections::BTreeSet<ConvId> = [room.clone(), other.clone()].into();
        for routed in [false, true] {
            let activity = std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), 1),
            ));
            let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
                routed,
                follows: &[],
                home: &home,
                cfg: None,
                key: &e1,
                conv: &room,
                conv_name: "Family",
                turn: &vilago_core::TurnId::generated("v4"),
                requester: &ann,
                unattended: false,
                audience: &None,
                asked_by: None,
                humans: &st.registry,
                member_of: &member_of,
                seat_rows: None,
                check_openpgp: None,
                envoys_kept_out: &Default::default(),
                others: &[],
                here: None,
                task: None,
                seated: false,
                soul: &vilago_core::soul::Soul::Default,
                activity,
            });
            let ctx = make();
            for (tool, args) in [
                (
                    "edit_agent",
                    serde_json::json!({"agent": "e1", "details": "x"}),
                ),
                ("remember", serde_json::json!({"text": "x"})),
                (
                    "schedule_job",
                    serde_json::json!({"cron": "0 9 * * *", "prompt": "x"}),
                ),
            ] {
                let said = vilago_tools::Registry::standard()
                    .call(&ctx, tool, &args)
                    .text()
                    .to_string();
                assert!(
                    said.contains("may only be used at the request of Yuki"),
                    "{tool}, routed {routed}: {said}"
                );
            }
            let rows = vilago_tools::Registry::standard()
                .call(&ctx, "room_tasks", &serde_json::json!({}))
                .text()
                .to_string();
            assert!(rows.contains("the-menu.md"), "routed {routed}: {rows}");
            assert!(!rows.contains("the-receipts.md"), "routed {routed}: {rows}");
        }
    }

    /// **An agent-driven login works on every runtime** (agent-driven
    /// logins, LLD 2026-10-24; Yuki, 2026-10-23: every capability for every
    /// provider type). Each pass calls the `site_login` tool through the
    /// standard registry, with the context its runtime's turn is given, and
    /// goes through a login's actions: how to log in, a code its person
    /// types on their Board, the password typed, the session kept -- and
    /// `mail_json`, where the agent looks for a code first, reached. A spawned
    /// turn's context -- Claude Code's or Codex's, one wiring for both, which
    /// their bridge reaches over the turn's socket -- from `tool_wiring`; a
    /// routed one's from `routed_shims` in the container, whose `run_shims`
    /// make its ask the harness's browser's (#1205). Nothing is set by hand
    /// (deploy's review of #1212, 6). What it shows is the real `site_login`
    /// handler on each runtime's own tool context, with browsers that take
    /// anything: not the MCP transport, the CLIs' own timeouts, or a real
    /// page (`fill_checks` is the real Chrome's).
    #[test]
    fn an_agent_driven_login_works_on_every_runtime() {
        use crate::site_login::tests::{CODE, LOGIN, ORIGIN};
        for routed in [false, true] {
            let home = call_scratch(if routed {
                "code-login-routed"
            } else {
                "code-login-spawned"
            });
            let mut st = State::default();
            st.registry.add_human("yuki", "Yuki", "yuki@x");
            let yuki = vilago_core::HumanId("yuki".into());
            st.registry.add_instance(&yuki, "j1", 1, "j1@x");
            save_state(&home, &st).unwrap();
            crate::site_login::stand_ins(&home)
                .here
                .lock()
                .unwrap()
                .insert(home.clone());
            crate::site_login::stand_ins(&home)
                .browsers
                .lock()
                .unwrap()
                .insert(home.clone());
            let own = vec![ORIGIN.to_string()];
            crate::sites::add(
                &home,
                &yuki,
                "yuki@example.com",
                LOGIN,
                &own,
                &own,
                "the-password",
                &[],
                1_000,
            )
            .unwrap();
            // Yuki types the code once its ask is owed to his one-to-one.
            let typer = {
                let (home, yuki) = (home.clone(), yuki.clone());
                std::thread::spawn(move || {
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                    while std::time::Instant::now() < until {
                        let asked = crate::typed_codes::owed(&home)
                            .into_iter()
                            .find(|o| o.payload["kind"] == "site.code");
                        if let Some(o) = asked {
                            let nonce = o.payload["nonce"].as_str().unwrap().to_string();
                            crate::typed_codes::deliver(
                                &home,
                                &yuki,
                                &nonce,
                                zeroize::Zeroizing::new(CODE.to_string()),
                            )
                            .unwrap();
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                })
            };
            // The routed turn's shims live as long as its ask.
            let mut shims = None;
            let ctx = if routed {
                crate::turn_spawned::as_if_in_container(&home);
                let (ctx, observe, st) = routed_wiring(&home, &ConvId("room".into()));
                let key = InstanceKey::new("yuki", "j1");
                let grant = crate::state::grant_of(&home, &key, false);
                let s = crate::turn_spawned::routed_shims(
                    &home,
                    &key,
                    &crate::turn_types::Phase::Answer,
                    &st.registry,
                    &grant,
                    ctx,
                    observe,
                )
                .unwrap();
                let c = (s.ctx)();
                shims = Some(s);
                c
            } else {
                let activity = std::sync::Arc::new(std::sync::Mutex::new(
                    vilago_core::activity::State::armed(std::time::Instant::now(), 1),
                ));
                let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
                    routed: false,
                    follows: &[],
                    home: &home,
                    cfg: None,
                    key: &InstanceKey::new("yuki", "j1"),
                    conv: &ConvId("room".into()),
                    conv_name: "room",
                    turn: &vilago_core::TurnId::generated("test"),
                    requester: &Requester::Owner,
                    unattended: false,
                    audience: &None,
                    asked_by: None,
                    humans: &st.registry,
                    member_of: &std::collections::BTreeSet::new(),
                    seat_rows: None,
                    check_openpgp: None,
                    envoys_kept_out: &Default::default(),
                    others: &[],
                    here: None,
                    task: None,
                    seated: false,
                    soul: &vilago_core::soul::Soul::Default,
                    activity,
                });
                make()
            };
            assert_eq!(ctx.run_shims.is_some(), routed, "the routed turn's shims");
            let call = |args: serde_json::Value| {
                vilago_tools::Registry::standard()
                    .call(&ctx, "site_login", &args)
                    .text()
                    .to_string()
            };
            let site = "login.example.com";
            let open = call(serde_json::json!({"site": site}));
            let code = call(serde_json::json!({"site": site, "action": "code"}));
            typer.join().unwrap();
            let typed = call(serde_json::json!({"site": site, "action": "password"}));
            let kept = call(serde_json::json!({"site": site, "action": "keep"}));
            // **And the person's mail, where the agent looks for a code first**
            // (#1239's review): reached on this runtime's own context, the
            // harness's reader asked -- whatever it finds with no mail set up.
            let mail = vilago_tools::Registry::standard()
                .call(&ctx, "mail_json", &serde_json::json!({"cmd": "status"}))
                .text()
                .to_string();
            drop(shims);
            assert!(
                !mail.contains("no harness to ask") && !mail.contains("Unknown tool"),
                "routed {routed}: mail_json isn't reached: {mail}"
            );
            assert!(
                open.contains("the username is yuki@example.com"),
                "routed {routed}: {open}"
            );
            assert!(code.contains(CODE), "routed {routed}: {code}");
            assert!(
                typed.starts_with("Typed the password into the password box on login.example.com"),
                "routed {routed}: {typed}"
            );
            assert!(
                kept.starts_with("Kept the session for login.example.com"),
                "routed {routed}: {kept}"
            );
            for s in [&open, &code, &typed, &kept] {
                assert!(!s.contains("the-password"), "routed {routed}: {s}");
            }
        }
    }

    /// A routed turn's tool context and observer for Yuki's j1 in `conv`,
    /// built through `tool_wiring` as a turn's are, with Sam a visitor there
    /// if `visitor`.
    fn routed_wiring(
        home: &std::path::Path,
        conv: &ConvId,
    ) -> (vilago_tools::CtxFn, vilago_tools::ObserveFn, State) {
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        save_state(home, &st).unwrap();
        let activity = std::sync::Arc::new(std::sync::Mutex::new(
            vilago_core::activity::State::armed(std::time::Instant::now(), 1),
        ));
        let humans = st.registry.clone();
        let (make, observe) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: true,
            follows: &[],
            home,
            cfg: None,
            key: &InstanceKey::new("yuki", "j1"),
            conv,
            conv_name: "room",
            turn: &vilago_core::TurnId::generated("routed-shims"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &humans,
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        (make, observe, st)
    }

    /// **A routed turn in the container gets a shim endpoint** (#1205): its
    /// `run` is told this turn's pointer, agent-browser's browser and a
    /// session of its own, which isn't the pointer folder's name (property
    /// 7); the endpoint answers `chrome_start` and `mail_json` alone
    /// (property 3); and its pointer goes with the turn (property 4).
    #[test]
    fn a_routed_turn_in_the_container_gets_a_shim_endpoint() {
        let home = call_scratch("routed-shims");
        crate::turn_spawned::as_if_in_container(&home);
        let (ctx, observe, st) = routed_wiring(&home, &ConvId("room".into()));
        let grant = crate::state::grant_of(&home, &InstanceKey::new("yuki", "j1"), false);
        let shims = crate::turn_spawned::routed_shims(
            &home,
            &InstanceKey::new("yuki", "j1"),
            &crate::turn_types::Phase::Answer,
            &st.registry,
            &grant,
            ctx,
            observe,
        )
        .unwrap();
        let given = (shims.ctx)()
            .run_shims
            .expect("a routed turn's run is given its shims");
        let env: std::collections::BTreeMap<_, _> = given.env.iter().cloned().collect();
        let pointer = std::path::PathBuf::from(&env[crate::cli::TOOLS_POINTER]);
        assert!(pointer.is_file(), "{pointer:?}");
        assert_eq!(
            env["AGENT_BROWSER_EXECUTABLE_PATH"],
            crate::cli::chrome_shim(&home).display().to_string()
        );
        let session = &env["AGENT_BROWSER_SESSION"];
        let folder = pointer
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(!session.contains(&folder), "{session} names {folder}");
        assert!(
            given
                .read
                .contains(&pointer.parent().unwrap().to_path_buf()),
            "{given:?}"
        );
        // Only the shims' two calls: any other tool isn't there.
        let other =
            crate::cli::tools_call(&pointer, "read_file", &serde_json::json!({"path": "x"}));
        assert!(
            format!("{other:?}").contains("no such tool: read_file"),
            "{other:?}"
        );
        let chrome =
            crate::cli::tools_call(&pointer, "chrome_start", &serde_json::json!({"args": []}));
        assert!(
            !format!("{chrome:?}").contains("no such tool"),
            "chrome_start is served: {chrome:?}"
        );
        let mail = crate::cli::tools_call(&pointer, "mail_json", &serde_json::json!({}));
        assert!(
            !format!("{mail:?}").to_lowercase().contains("no such tool"),
            "mail_json is served: {mail:?}"
        );
        drop(shims.end);
        assert!(!pointer.exists(), "its pointer goes with the turn");
    }

    /// **None outside the container, nor for an envoy, a ring note or a room
    /// with a visitor** (#1205, properties 5 and 8), nor for a phase whose
    /// tools have no `run`.
    #[test]
    fn no_shim_endpoint_outside_the_container_or_in_a_room_with_a_visitor() {
        // The rule, each condition alone.
        assert!(crate::turn_tools::shims_wanted(
            true, false, false, false, true
        ));
        for (container, envoy, reduced, visitor, run) in [
            (false, false, false, false, true),
            (true, true, false, false, true),
            (true, false, true, false, true),
            (true, false, false, true, true),
            (true, false, false, false, false),
        ] {
            assert!(
                !crate::turn_tools::shims_wanted(container, envoy, reduced, visitor, run),
                "{container} {envoy} {reduced} {visitor} {run}"
            );
        }
        // And outside the container, a routed turn's run is given none.
        let home = call_scratch("routed-shims-none");
        let (ctx, observe, st) = routed_wiring(&home, &ConvId("room".into()));
        let grant = crate::state::grant_of(&home, &InstanceKey::new("yuki", "j1"), false);
        let shims = crate::turn_spawned::routed_shims(
            &home,
            &InstanceKey::new("yuki", "j1"),
            &crate::turn_types::Phase::Answer,
            &st.registry,
            &grant,
            ctx,
            observe,
        )
        .unwrap();
        assert!(shims.end.is_none() && (shims.ctx)().run_shims.is_none());
    }

    /// **The turn's agent-browser daemon is stopped at its end** (#1205,
    /// property 10): the process its pid file names, only if that process is
    /// this session's -- its environment says so. The pid file is in the
    /// agent's own workspace, so it could name another agent's daemon, or
    /// anything else: those are left alone.
    #[test]
    fn a_routed_turns_agent_browser_daemon_is_stopped_at_its_end() {
        let ws = call_scratch("routed-daemon");
        let ab = ws.join(".agent-browser");
        std::fs::create_dir_all(&ab).unwrap();
        let daemon = |session: &str| {
            std::process::Command::new("bash")
                .args(["-c", "exec -a agent-browser-daemon sleep 30"])
                .env("AGENT_BROWSER_SESSION", session)
                .spawn()
                .unwrap()
        };
        let mut theirs = daemon("vilago-s1");
        // Another agent's daemon, which this turn's pid file names.
        let mut another = daemon("vilago-another");
        let mut other = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        std::fs::write(ab.join("vilago-s1.pid"), theirs.id().to_string()).unwrap();
        std::fs::write(ab.join("vilago-s2.pid"), other.id().to_string()).unwrap();
        std::fs::write(ab.join("vilago-s3.pid"), another.id().to_string()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        for s in ["vilago-s1", "vilago-s2", "vilago-s3"] {
            drop(crate::turn_spawned::EndDaemon {
                ws: ws.clone(),
                session: s.into(),
                _own: None,
            });
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut ended = false;
        while std::time::Instant::now() < deadline {
            if theirs.try_wait().unwrap().is_some() {
                ended = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        let left = (
            other.try_wait().unwrap().is_none(),
            another.try_wait().unwrap().is_none(),
        );
        for c in [&mut theirs, &mut another, &mut other] {
            let _ = c.kill();
            let _ = c.wait();
        }
        assert!(ended, "this session's daemon was stopped");
        assert_eq!(
            left,
            (true, true),
            "a process that isn't this session's was left alone"
        );
    }

    /// Drops `d` on a thread of its own: whether that ended by the deadline.
    fn dropped_by(d: crate::turn_spawned::EndDaemon, secs: u64) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(d);
            let _ = tx.send(());
        });
        rx.recv_timeout(std::time::Duration::from_secs(secs))
            .is_ok()
    }

    /// **A FIFO for the pid file doesn't hold the turn's end** (#1205's
    /// review, R1): the pid file is in the agent's own workspace, and a FIFO
    /// there would block the read forever, in a turn's drop on the runtime.
    #[test]
    fn a_fifo_for_the_daemons_pid_file_doesnt_hold_the_turns_end() {
        let ws = call_scratch("routed-daemon-fifo");
        let ab = ws.join(".agent-browser");
        std::fs::create_dir_all(&ab).unwrap();
        let fifo = ab.join("vilago-f1.pid");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        assert!(
            dropped_by(
                crate::turn_spawned::EndDaemon {
                    ws: ws.clone(),
                    session: "vilago-f1".into(),
                    _own: None,
                },
                3
            ),
            "the turn's end waited on a FIFO"
        );
    }

    /// **A link for the pid file isn't followed** (#1205's review, R1): its
    /// daemon, named by a file the link points at, is left alone.
    #[test]
    fn a_link_for_the_daemons_pid_file_isnt_followed() {
        let ws = call_scratch("routed-daemon-link");
        let ab = ws.join(".agent-browser");
        std::fs::create_dir_all(&ab).unwrap();
        let mut theirs = std::process::Command::new("bash")
            .args(["-c", "exec -a agent-browser-daemon sleep 30"])
            .env("AGENT_BROWSER_SESSION", "vilago-l1")
            .spawn()
            .unwrap();
        let elsewhere = ws.join("elsewhere.pid");
        std::fs::write(&elsewhere, theirs.id().to_string()).unwrap();
        std::os::unix::fs::symlink(&elsewhere, ab.join("vilago-l1.pid")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(dropped_by(
            crate::turn_spawned::EndDaemon {
                ws: ws.clone(),
                session: "vilago-l1".into(),
                _own: None,
            },
            3
        ));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let left = theirs.try_wait().unwrap().is_none();
        let _ = theirs.kill();
        let _ = theirs.wait();
        assert!(left, "a link was followed to a daemon");
    }

    /// **A link to `/dev/zero` for the pid file is neither followed nor read
    /// without end** (#1205's review, R1).
    #[test]
    fn a_dev_zero_link_for_the_daemons_pid_file_isnt_read() {
        let ws = call_scratch("routed-daemon-zero");
        let ab = ws.join(".agent-browser");
        std::fs::create_dir_all(&ab).unwrap();
        std::os::unix::fs::symlink("/dev/zero", ab.join("vilago-z1.pid")).unwrap();
        assert!(dropped_by(
            crate::turn_spawned::EndDaemon {
                ws: ws.clone(),
                session: "vilago-z1".into(),
                _own: None,
            },
            3
        ));
    }

    /// **A shim endpoint that can't be made leaves the turn without one**
    /// (#1205's review, F2), rather than failing a routed turn that may never
    /// open a browser.
    #[test]
    fn a_shim_endpoint_that_cant_be_made_leaves_the_turn_without_one() {
        let home = call_scratch("routed-shims-cant");
        crate::turn_spawned::as_if_in_container(&home);
        let (ctx, observe, st) = routed_wiring(&home, &ConvId("room".into()));
        // Pointer folders can't be made: `ptr` is a file.
        std::fs::write(home.join("ptr"), "not a folder").unwrap();
        let grant = crate::state::grant_of(&home, &InstanceKey::new("yuki", "j1"), false);
        let shims = crate::turn_spawned::routed_shims(
            &home,
            &InstanceKey::new("yuki", "j1"),
            &crate::turn_types::Phase::Answer,
            &st.registry,
            &grant,
            ctx,
            observe,
        )
        .expect("the turn goes on");
        assert!(shims.end.is_none() && (shims.ctx)().run_shims.is_none());
    }

    /// **A turn whose grant refuses `run` gets no endpoint** (#1205's review,
    /// F1): no socket, thread or pointer for tools it can't reach.
    #[test]
    fn a_turn_whose_grant_refuses_run_gets_no_endpoint() {
        let home = call_scratch("routed-shims-no-run");
        crate::turn_spawned::as_if_in_container(&home);
        let (ctx, observe, st) = routed_wiring(&home, &ConvId("room".into()));
        let grant = vilago_core::Grant::Only(vec!["read_file".into()]);
        let shims = crate::turn_spawned::routed_shims(
            &home,
            &InstanceKey::new("yuki", "j1"),
            &crate::turn_types::Phase::Answer,
            &st.registry,
            &grant,
            ctx,
            observe,
        )
        .unwrap();
        assert!(shims.end.is_none() && (shims.ctx)().run_shims.is_none());
    }

    /// **A routed turn with its endpoint isn't refused as routed** (#1205):
    /// its browser is one the harness starts, so the stopgap's refusal no
    /// longer applies; one without it still is.
    #[test]
    fn a_routed_turn_with_its_endpoint_isnt_refused_as_routed() {
        let home = call_scratch("routed-site-login");
        let (make, _, _) = routed_wiring(&home, &ConvId("room".into()));
        crate::sites::add(
            &home,
            &vilago_core::HumanId("yuki".into()),
            "yuki@example.com",
            "https://yuki.example/login",
            &["https://yuki.example".to_string()],
            &["https://yuki.example".to_string()],
            "pw",
            &[],
            1_000,
        )
        .unwrap();
        let site = make().site_login.expect("a turn has the site_login hook");
        let ask = |harness_browser: bool| {
            site(vilago_tools::SiteAsk {
                harness_browser,
                site: "yuki.example".into(),
                action: vilago_tools::SiteAction::Open,
                key: "yuki/j1 m1".into(),
                row: None,
                from: "room".into(),
                conv: ConvId("room".into()),
            })
            // Its words, refused or not (#1217: a refusal is an `Err`).
            .unwrap_or_else(|e| format!("{e:#}"))
        };
        assert!(ask(false).contains("routed provider"), "{}", ask(false));
        let with = ask(true);
        assert!(!with.contains("routed provider"), "{with}");
    }

    /// **A next step's ends reach its tools** (#884 PR 2), so a row it
    /// raises records them.
    #[test]
    fn a_next_steps_ends_reach_its_tools() {
        let home = call_scratch("next-follows");
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        save_state(&home, &st).unwrap();
        let activity = std::sync::Arc::new(std::sync::Mutex::new(
            vilago_core::activity::State::armed(std::time::Instant::now(), 1),
        ));
        let ends = [vilago_core::TaskId("t4".into())];
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            home: &home,
            cfg: None,
            key: &InstanceKey::new("yuki", "j1"),
            conv: &ConvId("room".into()),
            conv_name: "room",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &st.registry,
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            follows: &ends,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        assert_eq!(make().follows, ends.to_vec());
    }

    /// **A turn's Bluesky tools read its own person's Bluesky** (#892 PR 2):
    /// built through `tool_wiring`, the hook reads Yuki's, with Yuki's
    /// session, from a stand-in -- never Bluesky.
    #[test]
    fn a_turns_bluesky_tools_read_its_own_persons_bluesky() {
        let home = call_scratch("bsky-person");
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        save_state(&home, &st).unwrap();
        let f = crate::bluesky::stand_ins::stand_in(&home, |_| {
            crate::bluesky::stand_ins::bluesky_answering(std::time::Duration::ZERO)
        });
        crate::bluesky::stand_ins::connected(&home, &f.url, "REFRESH-1");
        let activity = std::sync::Arc::new(std::sync::Mutex::new(
            vilago_core::activity::State::armed(std::time::Instant::now(), 1),
        ));
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            follows: &[],
            home: &home,
            cfg: None,
            key: &InstanceKey::new("yuki", "j1"),
            conv: &ConvId("room".into()),
            conv_name: "room",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &st.registry,
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        let read = make().bluesky_read.expect("a turn has the Bluesky hook");
        let out = read(vilago_tools::BlueskyAsk::Timeline { limit: 5 }, None).unwrap();
        assert!(out.starts_with(crate::bluesky::STRANGERS), "{out}");
        assert!(f.seen().iter().any(|s| s.path.contains("getTimeline")));
    }

    /// **A turn's Bluesky writes are looked up for its own person** (#892 PR
    /// 3a): built through `tool_wiring`, the hook prepares a request with
    /// Yuki's account, from a stand-in.
    #[test]
    fn a_turns_bluesky_writes_are_prepared_for_its_own_person() {
        use vilago_core::actions::{Action, BlueskyPost};
        let home = call_scratch("bsky-prepare-person");
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        save_state(&home, &st).unwrap();
        let f = crate::bluesky::stand_ins::stand_in(&home, |_| {
            crate::bluesky::stand_ins::bluesky_answering(std::time::Duration::ZERO)
        });
        crate::bluesky::stand_ins::connected(&home, &f.url, "REFRESH-1");
        let activity = std::sync::Arc::new(std::sync::Mutex::new(
            vilago_core::activity::State::armed(std::time::Instant::now(), 1),
        ));
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            follows: &[],
            home: &home,
            cfg: None,
            key: &InstanceKey::new("yuki", "j1"),
            conv: &ConvId("room".into()),
            conv_name: "room",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &st.registry,
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        let prepare = make()
            .bluesky_prepare
            .expect("a turn has the Bluesky write hook");
        let Action::BlueskyPost(p) = prepare(
            Action::BlueskyPost(BlueskyPost {
                text: "Hello".into(),
                reply_to: None,
                quote: None,
                ready: None,
                rkey: None,
                images: vec![],
            }),
            vec![],
            None,
        )
        .unwrap() else {
            panic!("not a post")
        };
        assert_eq!(p.ready.expect("looked up").as_handle, "yuki.bsky.social");
    }

    /// **Only the person's own turn writes their cargo home** (#1919): it's
    /// code their next build runs -- a `config.toml` with a wrapper or a
    /// runner, a binary in its `bin` -- so Bob's turn of j2 in a group, and a
    /// job nobody of Yuki's set there, can't write it, and write a cargo home
    /// of their own in `$HOME/.cargo`, their own folder. Yuki's own turn
    /// writes his. Built through `tool_wiring`, as a routed turn's `run` is,
    /// under the real sandbox.
    #[test]
    fn only_its_persons_own_turn_writes_their_cargo_home() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let home = call_scratch("run-cargo-home");
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j2", 2, "j2@x");
        save_state(&home, &st).unwrap();
        let cargo = config::Config::cargo_home(&home, "yuki");
        std::fs::create_dir_all(cargo.join("bin")).unwrap();
        // The agent's folder, where a turn's own folder is made.
        std::fs::create_dir_all(crate::state::instance_dir(
            &home,
            &InstanceKey::new("yuki", "j2"),
        ))
        .unwrap();
        let crew = ConvId("crew".into());
        let ctx_for = |requester: &Requester| {
            let activity = std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), 1),
            ));
            let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
                routed: true,
                follows: &[],
                home: &home,
                cfg: None,
                key: &InstanceKey::new("yuki", "j2"),
                conv: &crew,
                conv_name: "crew",
                turn: &vilago_core::TurnId::generated("cargo"),
                requester,
                unattended: false,
                audience: &None,
                asked_by: None,
                humans: &st.registry,
                member_of: &std::collections::BTreeSet::new(),
                seat_rows: None,
                check_openpgp: None,
                envoys_kept_out: &Default::default(),
                others: &[],
                here: None,
                task: None,
                seated: false,
                soul: &vilago_core::soul::Soul::Default,
                activity,
            });
            make()
        };
        let probe = format!(
            "echo x > {c}/config.toml && echo config-up || echo config-down; \
             echo x > {c}/bin/x && echo bin-up || echo bin-down; \
             mkdir -p \"$HOME/.cargo/bin\" && echo x > \"$HOME/.cargo/bin/x\" && echo own-up || echo own-down",
            c = cargo.display()
        );
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        for (who, requester, theirs) in [
            ("Bob's", &bob, false),
            ("nobody's", &Requester::System, false),
            ("Yuki's", &Requester::Owner, true),
        ] {
            let ctx = ctx_for(requester);
            std::fs::create_dir_all(&ctx.room).unwrap();
            let out = vilago_tools::Registry::standard()
                .call(
                    &ctx,
                    "run",
                    &serde_json::json!({ "command": probe.clone(), "shared": true }),
                )
                .text()
                .to_string();
            let up = if theirs { "up" } else { "down" };
            assert!(
                out.contains(&format!("config-{up}")) && out.contains(&format!("bin-{up}")),
                "{who}: {out}"
            );
            assert!(
                out.contains("own-up"),
                "{who}: a cargo home of its own: {out}"
            );
            if !theirs {
                assert!(!cargo.join("config.toml").exists(), "{who} wrote it");
                assert!(!cargo.join("bin").join("x").exists(), "{who} wrote it");
            }
        }
    }

    /// **A turn's `run` writes its own person's calendar and cannot read
    /// another person's**: built through `tool_wiring`, which is how a routed
    /// agent's commands get their sandbox. MEASURED on base, 2026-09-28: j2,
    /// routed, got "Permission denied" listing Yuki's calendar, which a spawned
    /// agent of Yuki's could read.
    #[test]
    fn a_turns_run_reaches_its_own_persons_calendar_and_no_one_elses() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let home = call_scratch("run-person");
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j2", 2, "j2@x");
        save_state(&home, &st).unwrap();
        let sams = config::Config::capabilities_calendar_dir(&home, "sam");
        std::fs::create_dir_all(&sams).unwrap();
        std::fs::write(sams.join("event.ics"), "SAM").unwrap();
        let ctx_in = |conv: ConvId| {
            let activity = std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), 1),
            ));
            let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
                routed: false,
                follows: &[],
                home: &home,
                cfg: None,
                key: &InstanceKey::new("yuki", "j2"),
                conv: &conv,
                conv_name: "room",
                turn: &vilago_core::TurnId::generated("test"),
                requester: &Requester::Owner,
                unattended: false,
                audience: &None,
                asked_by: None,
                humans: &st.registry,
                member_of: &std::collections::BTreeSet::new(),
                seat_rows: None,
                check_openpgp: None,
                envoys_kept_out: &Default::default(),
                others: &[],
                here: None,
                task: None,
                seated: false,
                soul: &vilago_core::soul::Soul::Default,
                activity,
            });
            make()
        };
        let run = |ctx: &vilago_tools::ToolCtx, command: String| {
            vilago_tools::Registry::standard()
                .call(ctx, "run", &serde_json::json!({ "command": command }))
                .text()
                .to_string()
        };
        // **In Yuki's one-to-one with j2**, his calendar is his agent's.
        let ctx = ctx_in(ConvId::direct("yuki@x", "j2@x"));
        let yukis = config::Config::capabilities_calendar_dir(&home, "yuki");
        let own = run(
            &ctx,
            format!(
                "echo written-by-run > {d}/w && cat {d}/w",
                d = yukis.display()
            ),
        );
        assert!(own.contains("[exit status 0]\nwritten-by-run"), "{own}");
        let other = run(&ctx, format!("cat {}/event.ics", sams.display()));
        assert!(other.contains("Permission denied"), "{other}");
        assert!(!other.contains("SAM"), "{other}");
        // **His mail, there too** (#1863), and his mail tools ask it.
        let mails = config::Config::capabilities_mail_dir(&home, "yuki");
        let own = run(
            &ctx,
            format!(
                "echo MAILMARKER > {d}/m.eml && cat {d}/m.eml",
                d = mails.display()
            ),
        );
        assert!(own.contains("[exit status 0]\nMAILMARKER"), "{own}");
        let searched = vilago_tools::Registry::standard()
            .call(
                &ctx,
                "search_mail",
                &serde_json::json!({"query": "invoice"}),
            )
            .text()
            .to_string();
        assert!(
            !searched.contains(crate::turn_tools::MAIL_NOT_HERE),
            "{searched}"
        );
        // **In a group with others, not even his own** (#1852): that read is
        // `read_calendar`'s, free and busy only.
        let ctx = ctx_in(ConvId("room".into()));
        let group = run(&ctx, format!("cat {}/w", yukis.display()));
        assert!(group.contains("Permission denied"), "{group}");
        assert!(!group.contains("written-by-run"), "{group}");
        // **Nor his mail, by the shell or the tools** (#1863).
        let group = run(&ctx, format!("cat {}/m.eml", mails.display()));
        assert!(
            group.contains("Permission denied") && !group.contains("MAILMARKER"),
            "{group}"
        );
        for (tool, args) in [
            ("search_mail", serde_json::json!({"query": "invoice"})),
            ("read_mail", serde_json::json!({"id": "m1"})),
            (
                "save_attachment",
                serde_json::json!({"id": "m1", "index": 1}),
            ),
        ] {
            let said = vilago_tools::Registry::standard().call(&ctx, tool, &args);
            assert!(
                said.text().contains(crate::turn_tools::MAIL_NOT_HERE),
                "{tool}: {}",
                said.text()
            );
        }
    }

    /// **`my_agents` is told what each agent runs on as a turn would resolve
    /// it**: through `tool_wiring`, which is where the context is built, so a
    /// helper that was right but never called would fail here. j1 is pinned in
    /// `config.toml`; j2 was switched to another provider and model.
    #[test]
    fn my_agents_is_told_what_each_agent_runs_on() {
        let home = call_scratch("runs-on");
        std::fs::write(
            home.join("config.toml"),
            "[agents]\n\"yuki/j1\" = \"claude\"\n\n\
             [providers.claude]\nkind = \"claude-code\"\nmodel = \"claude-opus-5\"\n\n\
             [providers.next]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\nmodel = \"m-next\"\n",
        )
        .unwrap();
        let mut st = State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        let yuki = vilago_core::HumanId("yuki".into());
        st.registry.add_instance(&yuki, "j1", 1, "j1@x");
        st.registry.add_instance(&yuki, "j2", 2, "j2@x");
        st.providers.agents.insert(
            "yuki/j2".into(),
            Assignment {
                provider: "next".into(),
                model: Some("m-other".into()),
            },
        );
        save_state(&home, &st).unwrap();
        let activity = std::sync::Arc::new(std::sync::Mutex::new(
            vilago_core::activity::State::armed(std::time::Instant::now(), 1),
        ));
        // The turn's config, as `take_turn` parses it and hands it on (#363).
        let cfg = crate::providers::load_config(&home).unwrap();
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            follows: &[],
            home: &home,
            cfg: Some(&cfg),
            key: &InstanceKey::new("yuki", "j1"),
            conv: &ConvId("room".into()),
            conv_name: "room",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &Requester::Owner,
            unattended: false,
            audience: &None,
            asked_by: None,
            humans: &st.registry,
            member_of: &std::collections::BTreeSet::new(),
            seat_rows: None,
            check_openpgp: None,
            envoys_kept_out: &Default::default(),
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity,
        });
        let ctx = make();
        assert_eq!(
            ctx.runs_on.get("j1").map(String::as_str),
            Some("claude (claude-opus-5), pinned in config.toml")
        );
        assert_eq!(
            ctx.runs_on.get("j2").map(String::as_str),
            Some("next (m-other)")
        );
    }
}
