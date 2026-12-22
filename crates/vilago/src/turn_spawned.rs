use crate::claude_code::short_nonce;
use crate::config;
use crate::prompt::cli_env;
use crate::state::instance_dir;
#[cfg(test)]
use crate::turn_tools::browsers_of;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::ConvId;
use vilago_core::InstanceKey;
use vilago_tools::Requester;

// **Moved to `cli_kind`** (#1582), and re-exported for the callers that
// import them from here.
pub(crate) use crate::cli_kind::{find_agent_bin, resolve_agent_bin, Cli};
// **Moved to `turn_tools`** (#1582), and re-exported for the callers that
// import them from here.
pub(crate) use crate::turn_tools::{routed_shims, served_tools, tool_wiring, EndShims, Wiring};
// **Moved to `spawn_place`** (#1582), and re-exported for the callers
// that import them from here.
pub(crate) use crate::spawn_place::{
    clear_pointer_folders, remove_visiting, EndDaemon, EndPointers, Place, PointerFolder, Spawn,
    SpawnedCli, Start, Started, TurnSocket, TOOL_CALL_WAIT,
};
#[cfg(test)]
pub(crate) use crate::spawn_place::{system_ro, visiting_folder};

/// A per-turn value for the activity selector, so two turns in a row do not
/// open on the same emoji. The wall clock in nanoseconds; `activity` mixes it,
/// which is what makes a coarse clock's low bits usable.
pub(crate) fn turn_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// **Write `bytes` as `name` in `dir`, a directory the agent can write**
/// (#590; deploy's review). A spawned CLI's `.tmp` and config directory are
/// read-write to the agent, so a fixed name there is one it can plant a link
/// at, and a plain `fs::write` through that link lands wherever it points --
/// `config.toml`, say, and the next restart exits. So: `dir` opened without
/// following a link at it, whatever is at `name` removed as itself (a link,
/// never its target), and the file made new (`O_EXCL | O_NOFOLLOW`). Returns
/// the path, for a CLI handed the file by name.
pub(crate) fn write_in_agent_dir(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    let d = vilago_core::atomic::Dir::open_nofollow(dir)
        .with_context(|| format!("open {} without following a link", dir.display()))?;
    write_in(&d, dir, name, bytes)
}

/// [`write_in_agent_dir`] through `d`, the directory at `dir` already opened
/// (deploy's review of #1220): the path returned is for a CLI handed the file
/// by name.
pub(crate) fn write_in(
    d: &vilago_core::atomic::Dir,
    dir: &Path,
    name: &str,
    bytes: &[u8],
) -> Result<PathBuf> {
    use std::io::Write as _;
    match d.remove(name) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("clear {name} in {}", dir.display())),
    }
    d.create_new(name, 0o600)
        .and_then(|mut f| f.write_all(bytes))
        .with_context(|| format!("write {name} in {}", dir.display()))?;
    Ok(dir.join(name))
}

/// Remove `path`, whose directory the agent can write: the directory opened
/// without following a link, and a link at the name removed as itself.
pub(crate) fn remove_in_agent_dir(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return;
    };
    if let Ok(d) = vilago_core::atomic::Dir::open_nofollow(dir) {
        let _ = d.remove(name);
    }
}

/// **Read `name` in `dir`, a directory the agent can write** (#590; deploy's
/// review): a regular file, never through a link, and at most `limit` bytes.
/// `None` when it is not there or is not a regular file.
pub(crate) fn read_in_agent_dir(dir: &Path, name: &str, limit: u64) -> Option<String> {
    read_in(
        &vilago_core::atomic::Dir::open_nofollow(dir).ok()?,
        name,
        limit,
    )
}

/// [`read_in_agent_dir`] through `d`, the directory already opened (deploy's
/// review of #1220).
pub(crate) fn read_in(d: &vilago_core::atomic::Dir, name: &str, limit: u64) -> Option<String> {
    use std::io::Read as _;
    let mut f = d.open_read(name).ok()?;
    let mut s = String::new();
    (&mut f).take(limit).read_to_string(&mut s).ok()?;
    Some(s)
}

/// **What has been said in the room so far**, for a session that starts
/// without it: the block both spawned CLIs put before the first message.
/// Empty when there is nothing to show.
pub(crate) fn room_so_far(history: &[vilago_core::Exchange]) -> String {
    if history.is_empty() {
        return String::new();
    }
    let mut text = String::from("Here is what has been said in this room so far.\n\n");
    for e in history {
        text.push_str(&format!("{}: {}\n", e.speaker, e.text));
    }
    text.push_str("\nFrom here you will be sent each new message as it arrives.\n\n");
    text
}

/// **Whether the Claude CLI wrote a transcript for session `handle`** in an
/// agent's config dir `cfg` (#497): how a handle stored before `cli_by_key`
/// existed is told to be Claude's, so it is resumed rather than restarted.
///
/// The CLI writes each session as `<session-id>.jsonl` under
/// `$CLAUDE_CONFIG_DIR/projects/<a directory named for its working
/// directory>/`. MEASURED on base by deploy, 2026-09-29: each of five stored
/// ids had exactly one `<id>.jsonl` under its own agent's `config/projects/`,
/// and no agent had a codex sessions directory. The same layout is this
/// workstation's own `~/.claude/projects/<slug>/<id>.jsonl`. **Every
/// directory under `projects/` is looked in**, so how the CLI names that
/// directory is not relied on.
///
/// Only read: nothing here removes or writes a transcript. A handle that
/// could name a path outside the directory is not looked for.
pub(crate) fn claude_wrote_a_transcript(cfg: &Path, handle: &str) -> bool {
    if handle.is_empty() || handle.starts_with('.') || handle.contains(['/', '\\']) {
        return false;
    }
    let Ok(dirs) = std::fs::read_dir(cfg.join("projects")) else {
        return false;
    };
    let file = format!("{handle}.jsonl");
    dirs.flatten().any(|d| d.path().join(&file).is_file())
}

#[cfg(test)]
mod a_transcript {
    use super::*;

    /// Found in any project directory, and only as `<handle>.jsonl`.
    #[test]
    fn a_transcript_is_found_in_any_project_directory() {
        let cfg = vilago_core::test_support::scratch("transcript-found");
        let project = cfg.join("projects").join("-home-someone-workspace");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("abc-123.jsonl"), "{}\n").unwrap();
        assert!(claude_wrote_a_transcript(&cfg, "abc-123"));
        assert!(!claude_wrote_a_transcript(&cfg, "abc-124"));
        assert!(!claude_wrote_a_transcript(&cfg, ""));
        assert!(!claude_wrote_a_transcript(
            &vilago_core::test_support::scratch("transcript-none"),
            "abc-123"
        ));
    }

    /// **A handle is a file name here, never a path**: one that climbs out
    /// of `projects/` is not looked for, even where the file it names exists.
    #[test]
    fn a_handle_that_names_a_path_is_not_looked_for() {
        let cfg = vilago_core::test_support::scratch("transcript-path");
        std::fs::create_dir_all(cfg.join("projects").join("p")).unwrap();
        std::fs::write(cfg.join("outside.jsonl"), "{}\n").unwrap();
        assert!(cfg
            .join("projects")
            .join("p")
            .join("../../outside.jsonl")
            .is_file());
        assert!(!claude_wrote_a_transcript(&cfg, "../../outside"));
        assert!(!claude_wrote_a_transcript(&cfg, ".hidden"));
    }
}

/// **`human`'s mail and calendar data directories, created**: the one list
/// both sandboxes an agent's commands run in are given read-write -- a
/// spawned agent's own ([`cli_sandbox`]) and the `run` tool's
/// (`ToolCtx::person_dirs`), which is where a routed agent's commands run.
/// Before this, only the first had them. MEASURED on base, 2026-09-28: j2, a
/// routed agent, got "Permission denied" listing its own person's calendar.
///
/// Created here, like the workspace is, because a Landlock rule opens its path
/// and [`Sandbox::build`] fails on one that is missing. `config` is created by
/// whoever writes the credential (`keycard::set_up`), not here, because no
/// turn is granted it.
///
/// **Their mail and calendar only when they asked** (#914): a turn whose
/// requester is the person -- their own message, a row they own, a job they
/// set (#900; in any room since #937) -- and nobody else's, the rule `read_calendar`
/// and `search_mail` follow. MEASURED on base before this: 4,008 `.ics` files
/// of Yuki's calendar were read-write in every turn of his agents, so one
/// answering somebody else in a group could read them with its shell.
///
/// **Its own person's, and no one else's** (#444): the paths are keyed on
/// `human`, so an agent of a different person -- whose turn passes a
/// different `human` -- never gets a rule for this person's subtree. That
/// absence is the fence: Landlock denies what it was not told to allow. The
/// `capabilities_fence` tests run it through [`cli_sandbox`], as a turn does.
///
/// **`capabilities/config` is deliberately NOT granted** (Yuki, 2026-09-27,
/// harness-only). It holds the Gmail app password, which reads and sends as
/// the person and outlives the turn; a mail agent's input is attacker-supplied
/// email and it has network egress, so a credential any turn could read is one
/// a prompt injection could exfiltrate. The harness reads `config` because it
/// runs unconfined -- it runs mxr/vdirsyncer sync and SMTP send holding the
/// credential -- and the agent never needs it (sends go through the
/// owner-approved harness action). Do not add it to this list: that is the
/// hole its omission closes.
///
/// **Their mail and calendar only where it's private** (#1852, #1863): in
/// the agent's one-to-one with them or their personal group
/// ([`private_here`]), where the share folder is. Elsewhere `read_calendar`
/// gives free and busy only and mail isn't read at all, and a shell can't
/// read either's files around them.
pub(crate) fn person_capability_dirs(
    home: &Path,
    human: &str,
    requester: &Requester,
    private: bool,
) -> Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    if *requester == Requester::Owner && private {
        dirs.push(config::Config::capabilities_mail_dir(home, human));
        dirs.push(config::Config::capabilities_calendar_dir(home, human));
    }
    // **Their crate registry** (#869): `CARGO_HOME` for every one of their
    // agents -- a build is not their data. **On their own turns only**
    // (#1919): what a turn writes there, their next build runs, so a turn
    // they didn't ask for has a cargo home of its own (`command_env`).
    if *requester == Requester::Owner {
        dirs.push(config::Config::cargo_home(home, human));
    }
    for d in &dirs {
        std::fs::create_dir_all(d).with_context(|| format!("create {}", d.display()))?;
    }
    Ok(dirs)
}

/// **The person's share folder, when this turn may have it** (#627):
/// `h/<person>/share/`, created, for a turn in the agent's one-to-one with
/// its own person ([`vilago_core::Humans::is_own_one_to_one`]), **or in a
/// personal group** (#1644; Yuki, 2026-11-15), one with only its person and
/// their own agents in it as the turn read it at its start
/// ([`vilago_core::Humans::is_personal_here`]). `None` in any other
/// conversation.
///
/// Not in any other group: a group can hold other people, their agents, and
/// agents on other installs (Yuki, 2026-10-01: "there could be remote or other
/// person agents"), and an agent that can read the folder there can put what
/// is in it into the chat. Not in anybody else's one-to-one with the agent,
/// for the same reason. **A turn that has it in a personal group is stopped
/// when anyone else joins** ([`on_members_changed`]).
///
/// One function for every grant, as `vilago_tools::turn_folder` is for the
/// room's folder: the file tools and `run` (`ToolCtx::share`), a spawned
/// CLI's sandbox, and the line that tells the turn where the folder is.
pub(crate) fn share_for(
    home: &Path,
    humans: &vilago_core::Humans,
    conv: &ConvId,
    key: &InstanceKey,
) -> Result<Option<PathBuf>> {
    if !private_here(humans, conv, key) {
        return Ok(None);
    }
    let d = config::Config::share_dir(home, &key.human.0);
    std::fs::create_dir_all(&d).with_context(|| format!("create {}", d.display()))?;
    Ok(Some(d))
}

/// **Whether `conv` is private to `key`'s person** (#627, #1644): the
/// agent's one-to-one with them, or their personal group as the turn read it
/// at its start; never an envoy's (#971 PR 3a). Where the share folder opens
/// ([`share_for`]), and where a calendar read gives what the events are
/// (#1852): elsewhere, free and busy only.
pub(crate) fn private_here(humans: &vilago_core::Humans, conv: &ConvId, key: &InstanceKey) -> bool {
    !humans.is_envoy(key)
        && (humans.is_own_one_to_one(conv, key) || humans.is_personal_here(conv, key))
}

/// **Whether a group opens the share folder to `inst`** (#1644; j2 on
/// #1813): it's `inst`'s person's own group by `envoy_group::personal`, **and
/// no envoy is in it**. An envoy is its person's own agent, so it doesn't
/// make the group not personal for its back office. But it reads that group,
/// and talks to outsiders in its own: what an agent posts from the folder
/// there would reach it, the leak #971 PR 3a rules out. The one test the
/// room's verdict (`InRoom::from_view`), a join's ([`on_members_changed`])
/// and the card's seat (`board::personal_seat`; Yuki, 2026-11-20) all use, so
/// the card and the folder can't disagree about a group.
pub(crate) fn share_opens(
    registry: &vilago_core::Humans,
    inst: &vilago_core::Instance,
    members: &[crate::rooms::Member],
) -> bool {
    let envoy_here = members.iter().any(|m| {
        m.id != crate::dc::ContactId::SELF
            && registry
                .instance_by_key(m.key.as_deref())
                .is_some_and(|i| registry.is_envoy(&i.key()))
    });
    !envoy_here && crate::envoy_group::personal(registry, &inst.human, inst, members)
}

/// **Whether the group `conv` opens the share folder to `inst` now**, its
/// members read on `ctx`, `inst`'s own account: [`share_opens`]. Unread is
/// not open.
pub(crate) async fn share_opens_now(
    ctx: &crate::dc::Context,
    registry: &vilago_core::Humans,
    inst: &vilago_core::Instance,
    conv: &ConvId,
) -> bool {
    let members = match crate::rooms::reach_conv(ctx, registry, conv).await {
        Ok(Some(c)) => crate::rooms::members_of_chat(ctx, c).await,
        _ => None,
    };
    members
        .as_deref()
        .is_some_and(|m| share_opens(registry, inst, m))
}

/// **Why a turn holding the share folder was stopped** (#1644): the group
/// isn't one that opens it any more.
pub(crate) fn share_closed() -> vilago_core::stop::Cause {
    vilago_core::stop::Cause {
        by: "the harness".into(),
        how: vilago_core::stop::How::StoppedFor(
            "a new member of the group, which closes the share folder".into(),
        ),
    }
}

/// **The turns that hold a share folder in a personal group** (#1644), by
/// install: each one's group, agent and stop token. A turn is entered at its
/// start ([`holds_share`]) and leaves when it ends.
#[derive(Default)]
struct ShareHolders {
    held: std::sync::Mutex<Vec<(u64, ConvId, InstanceKey, vilago_core::stop::Stop)>>,
    /// Each holding's own, so one turn's leaving takes only its own.
    next: std::sync::atomic::AtomicU64,
}

fn holders(home: &Path) -> &'static ShareHolders {
    vilago_core::install::Install::of(home).get::<ShareHolders>()
}

/// A turn's place among the share folder's holders, left when dropped.
pub(crate) struct HoldsShare {
    home: PathBuf,
    id: u64,
}

impl Drop for HoldsShare {
    fn drop(&mut self) {
        holders(&self.home)
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, ..)| *id != self.id);
    }
}

/// **This turn holds `key`'s person's share folder in the personal group
/// `conv`**, and `stop` ends it when anyone else joins.
pub(crate) fn holds_share(
    home: &Path,
    conv: &ConvId,
    key: &InstanceKey,
    stop: vilago_core::stop::Stop,
) -> HoldsShare {
    let id = holders(home)
        .next
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    holders(home)
        .held
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((id, conv.clone(), key.clone(), stop));
    HoldsShare {
        home: home.to_path_buf(),
        id,
    }
}

/// **A personal group's turn stopped when anyone else joins** (#1644; Yuki,
/// 2026-11-15): it has the share folder mounted, and nothing from the folder
/// may reach the newcomer. On a `ChatModified`, which a member joining is
/// one of, each turn holding the folder in that group reads the group again,
/// on its own account, and is stopped -- the stop every stopped turn has --
/// when it isn't its person's own any more. Its next turn reads the room
/// afresh, and runs without the folder.
pub(crate) async fn on_members_changed(
    home: &Path,
    accounts: &crate::accounts::AccountMap,
    registry: &vilago_core::Humans,
    account: u32,
    typ: &crate::dc::EventType,
) {
    let crate::dc::EventType::ChatModified(chat) = typ else {
        return;
    };
    let held: Vec<_> = holders(home)
        .held
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if held.is_empty() {
        return;
    }
    let Some(ctx) = accounts.get(&account) else {
        return;
    };
    let Some(conv) = crate::dc::chat(ctx, *chat)
        .await
        .ok()
        .and_then(|c| ConvId::from_grpid(&c.grpid))
    else {
        return;
    };
    for (_, at, key, stop) in held.iter().filter(|(_, at, ..)| *at == conv) {
        let Some(inst) = registry.instances.iter().find(|i| i.key() == *key) else {
            continue;
        };
        // **Unread is not open**: a turn whose group can't be read now is
        // stopped too.
        let still = match accounts.get(&inst.account) {
            Some(theirs) => share_opens_now(theirs, registry, inst, at).await,
            None => false,
        };
        if !still {
            println!(
                "vilago: {key}'s turn in {} stopped: someone else joined",
                at.0
            );
            stop.stop(share_closed());
        }
    }
}

/// **A spawned CLI's PATH**: **the shims first** (#895), so `mxr` is ours
/// whatever else is installed (the real mxr is under `captools`, granted to no
/// turn), then the toolchains. An envoy's has no shims (#971 PR 3a).
pub(crate) fn spawned_path(shims: &Path, toolchains: &str, envoy: bool) -> String {
    if envoy {
        toolchains.to_string()
    } else {
        format!("{}:{toolchains}", shims.display())
    }
}

/// **Whose credentials a turn's commands carry** (#971 R3, Yuki 2026-10-23):
/// nobody's in a group with a visitor -- the person's GitHub token stays out
/// of reach there, whoever asks.
pub(crate) fn credential_requester(requester: &Requester, visitor: bool) -> Requester {
    if visitor {
        Requester::System
    } else {
        requester.clone()
    }
}

/// **A spawned CLI's environment.** None on a ring note's turn (#1023), nor
/// in a group with a visitor (#971 R3), which the caller passes as `reduced`.
/// Auto memory only where [`memory_here`] says (R2; #1938):
/// `/proc` is readable. And, a second layer to the throwaway config, no auto
/// memory. An envoy's has no auto memory either, since its CLI's memory would
/// cross its chats (#971 PR 3a); `cli_env` gives it no credential and no
/// browser.
pub(crate) fn spawned_env(
    home: &Path,
    key: &InstanceKey,
    humans: &vilago_core::Humans,
    requester: &Requester,
    reduced: bool,
    conv: &ConvId,
) -> Vec<(String, String)> {
    if reduced {
        return memory_env(false);
    }
    let mut env = cli_env(home, key, humans, requester);
    env.extend(memory_env(memory_here(humans, conv, key, requester)));
    env
}

/// **Where an agent's own notes load: Claude Code's auto memory** (#971 R2;
/// #1938, Yuki 2026-11-23). The CLI keeps one `MEMORY.md` per agent and reads
/// it in every chat, so what it noted in one would reach the next. So it
/// loads where only its person and their own agents are, **the same places
/// the share folder opens** ([`private_here`], from one place, so the folder
/// and the notes can't disagree about a group): the agent's one-to-one with
/// its person, and their personal group with no envoy in it, which a turn
/// holding them is stopped in when anyone else joins ([`on_members_changed`]).
/// **And on its person's own turns only**: a turn they didn't ask for runs in
/// a throwaway config (#1168), and this says so too. Off everywhere else: a
/// group with anyone else or a visitor, another person's direct chat, an
/// envoy's turns, a ring note's (`spawned_env`'s `reduced`).
///
/// It was the one-to-one alone (#971 R2, Yuki 2026-10-23). A copy of an agent
/// in Yuki's personal podcast group then didn't know how its one-to-one copy
/// did the job, because that was in its notes (#1938).
pub(crate) fn memory_here(
    humans: &vilago_core::Humans,
    conv: &ConvId,
    key: &InstanceKey,
    requester: &Requester,
) -> bool {
    matches!(requester, Requester::Owner) && private_here(humans, conv, key)
}

/// **Claude's own memory, on or off** (#971 R2): what turns it off, or
/// nothing when it stays on, as [`memory_here`] decides. [`spawned_env`] and
/// `vilago eval-turn` both take it from here (#1939), so an eval's turn has
/// it where a turn in the same chat would, and nowhere else.
pub(crate) fn memory_env(on: bool) -> Vec<(String, String)> {
    if on {
        Vec::new()
    } else {
        vec![(
            "CLAUDE_CODE_DISABLE_AUTO_MEMORY".to_string(),
            "1".to_string(),
        )]
    }
}

/// **An agent's CLI config directory**: its `CLAUDE_CONFIG_DIR` or
/// `CODEX_HOME`, made by [`Place::make`].
pub(crate) fn config_dir(home: &Path, key: &InstanceKey) -> PathBuf {
    instance_dir(home, key).join("config")
}

/// **An envoy's places for one chat** (#971 PR 3c, LLD 4.3): its notes, which
/// are its working folder and its file tools' root, and beside them the
/// chat's own Claude config, TMPDIR and HOME. So nothing one chat leaves,
/// a note, a session or a transcript, is read in another. An ordinary agent
/// has one `workspace/` and one `config/`.
pub(crate) struct EnvoyPlaces {
    pub(crate) notes: PathBuf,
    pub(crate) chat: PathBuf,
}

pub(crate) fn envoy_places(
    home: &Path,
    key: &InstanceKey,
    conv: &vilago_core::ConvId,
) -> EnvoyPlaces {
    let dir = instance_dir(home, key);
    let id = chat_folder(conv);
    EnvoyPlaces {
        notes: dir.join("notes").join(&id),
        chat: dir.join("chats").join(&id),
    }
}

/// **A chat's folder name, opaque** (3c's review, I2): a one-to-one's id
/// holds both addresses, and these paths are on every spawned CLI's command
/// line (`--mcp-config`, `--plugin-dir`, the prompt file), which `/proc`
/// shows to any sandboxed process. The first 16 hex of its SHA-256.
fn chat_folder(conv: &vilago_core::ConvId) -> String {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(conv.0.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The folder a turn's tools work in: an envoy's notes for this chat, or the
/// agent's workspace.
pub(crate) fn workspace_for(
    home: &Path,
    key: &InstanceKey,
    conv: &vilago_core::ConvId,
    envoy: bool,
) -> PathBuf {
    if envoy {
        envoy_places(home, key, conv).notes
    } else {
        instance_dir(home, key).join("workspace")
    }
}

/// **Whether the harness runs in its container**, where it starts Chromes
/// (`reauth::Isolation`); a test home can say it does (#1205's tests).
pub(crate) fn in_container(home: &Path) -> bool {
    #[cfg(test)]
    if crate::turn_spawned::stand_ins(home)
        .container
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(home)
    {
        return true;
    }
    let _ = home;
    crate::reauth::Isolation::here() == crate::reauth::Isolation::Container
}

/// **This module's test stand-ins, the install's** (#1700, after #1661's
/// steps): what were test-only statics keyed by home, each read through its
/// install now, its key as before.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct StandIns {
    /// **Homes the harness treats as its container's** ([`in_container`]).
    pub(crate) container: std::sync::Mutex<std::collections::BTreeSet<PathBuf>>,
}

/// `home`'s [`StandIns`].
#[cfg(test)]
pub(crate) fn stand_ins(home: &Path) -> &'static StandIns {
    vilago_core::install::Install::of(home).get::<StandIns>()
}

/// A test home the harness treats as its container's (#1205's tests).
#[cfg(test)]
pub(crate) fn as_if_in_container(home: &Path) {
    crate::turn_spawned::stand_ins(home)
        .container
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf());
}

/// **An agent-browser session of the harness's naming** (#1110 LLD §4.2;
/// #1205): a spawned CLI process's, or a routed turn's. agent-browser binds
/// its daemon's socket at `$HOME/.agent-browser/<session>.sock`, so its
/// length counts (`sockets_with_the_longest_names`).
pub(crate) fn browser_session() -> String {
    format!("vilago-{}", short_nonce())
}

/// **Who the ring offers the floor to** — dc-core's membership, not our own
/// registry's idea of whose agents exist.
#[cfg(test)]
mod who_the_ring_offers_to {
    use crate::a_real_dc_core_account::one as an_account;
    use crate::display_shown;
    use crate::prompt::who_for;
    use crate::rooms::members_of_chat;
    use deltachat::chat;
    use deltachat::contact::ContactId;

    /// **The ring's membership comes from dc-core, and the acting agent is in
    /// it even when its own account cannot say what its address is.**
    ///
    /// An instance whose key is not recorded yet matches no key (#655, D7), and
    /// its address may not be recorded either. Resolving SELF by a lookup would
    /// therefore drop the agent taking the turn out of its own ring, silently,
    /// on exactly the accounts least likely to be noticed. The registry here
    /// holds no address for the instance, so that this is the case under test.
    /// (Before dc-core 2.66 the account here was left unconfigured, so SELF's
    /// address was empty; an account with key-contacts needs an address now.)
    #[tokio::test(flavor = "multi_thread")]
    async fn the_agent_taking_the_turn_is_in_its_own_ring() {
        let (_accounts, ctx) = an_account().await;
        crate::dc::give_test_address(&ctx, "j1@example.org")
            .await
            .expect("an address");
        let chat_id = chat::create_group(&ctx, "a room").await.expect("group");
        let sam = crate::a_real_dc_core_account::key_contact(&ctx, "s1", "s1@example.org").await;
        chat::add_contact_to_chat(&ctx, chat_id, sam)
            .await
            .expect("add");

        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@example.org");
        reg.add_instance(&yuki, "j1", 1, "");
        let sam_h = reg.add_human("sam", "Sam", "sam@example.org");
        reg.add_instance(&sam_h, "s1", 2, "s1@example.org");
        let me = reg.instances_of(&yuki)[0].clone();

        // The positive control: the registry cannot name this account by its
        // address, which is the condition the mapping exists for.
        let me_addr = deltachat::contact::Contact::get_by_id(&ctx, ContactId::SELF)
            .await
            .expect("self")
            .get_addr()
            .to_string();
        assert_eq!(me_addr, "j1@example.org", "SELF has the account's address");
        assert!(
            reg.instance_by_recorded_address(&me_addr).is_none(),
            "the registry holds no record of the account's address; if it did, \
             a lookup would find the agent and the test would no longer exercise \
             the SELF mapping"
        );

        let members = members_of_chat(&ctx, chat_id).await.expect("members");
        let mut got: Vec<String> = members
            .iter()
            .filter_map(|m| {
                if m.id == ContactId::SELF {
                    Some(me.agent.0.clone())
                } else {
                    reg.instance_by_recorded_address(&m.addr)
                        .map(|i| i.agent.0.clone())
                }
            })
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec!["j1".to_string(), "s1".to_string()],
            "both agents, including the one whose address is unknown"
        );
    }

    /// **An agent is told about the other person's agents that are here, and
    /// still about its own that are not.**
    ///
    /// #117's site: `peers` was the agent's human's roster, so in a room with
    /// two people the other person's agents were missing -- and `who_for`'s own
    /// comment says why that matters, that an agent which cannot match a name
    /// to a speaker cannot follow the room.
    ///
    /// The union, rather than just the room, is deliberate. Removing the absent
    /// colleagues would take away the only place in the prompt where an agent
    /// learns its own colleagues exist, which #54 already records as too thin
    /// to delegate from. #117 asks for names to be added, not removed.
    #[test]
    fn peers_are_the_room_plus_this_agents_own_colleagues() {
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_instance(&yuki, "j1", 1, "j1@x");
        reg.add_instance(&yuki, "j2", 2, "j2@x");
        let sam = reg.add_human("sam", "Sam", "sam@y");
        reg.add_instance(&sam, "s1", 3, "s1@y");
        let me = reg.instances_of(&yuki)[0].clone();
        let s1 = reg.instances_of(&sam)[0].clone();

        // j1 and s1 are here; j2 is a colleague that is not.
        let in_room = vec![me.clone(), s1];
        let who = who_for(
            std::path::Path::new("/nonexistent"),
            &me,
            &reg,
            &Default::default(),
            Some(&in_room),
            None,
        );

        assert_eq!(
            who.peers,
            vec![
                format!("{} (Sam's)", display_shown("s1")),
                format!("{} (Yuki's)", display_shown("j2"))
            ],
            "s1 is here and used to be missing; j2 is mine and stays"
        );
        assert!(
            !who.peers
                .iter()
                .any(|p| p.starts_with(&display_shown("j1"))),
            "an agent is not its own peer"
        );

        // **The point of #124, in the room it was filed about.** With two
        // people here, the peer list says which agent is whose -- after the
        // name, never in it (Yuki, 2026-10-10).
        assert!(who.peers[0].ends_with("(Sam's)"), "{:?}", who.peers);
        assert!(who.peers[1].ends_with("(Yuki's)"), "{:?}", who.peers);
        // And the transcript labels are the names the peer list starts with,
        // which is what `the_prompt_gives_an_agent_both_halves_of_its_name`
        // exists to keep true: an agent told its colleague is one thing and
        // shown a line from another cannot join them up.
        assert!(
            who.peers[0].starts_with(who.known.get("s1@y").unwrap()),
            "{:?}",
            who.known
        );
    }

    /// `vilago prompt` renders a system prompt outside any conversation. There
    /// is no room to scope to, so the roster is the only answer available --
    /// and `None` must not read as "the room is empty".
    #[test]
    fn with_no_room_at_all_an_agent_still_hears_about_its_colleagues() {
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_instance(&yuki, "j1", 1, "j1@x");
        reg.add_instance(&yuki, "j2", 2, "j2@x");
        let me = reg.instances_of(&yuki)[0].clone();

        let who = who_for(
            std::path::Path::new("/nonexistent"),
            &me,
            &reg,
            &Default::default(),
            None,
            None,
        );
        assert_eq!(who.peers, vec![format!("{} (Yuki's)", display_shown("j2"))]);
    }

    /// Ring order must be the same on every account and across restarts, and
    /// must group one person's agents together. Registry order is creation
    /// order on one install and says nothing about a room.
    #[test]
    fn ring_order_is_by_human_then_agent() {
        let mut reg = vilago_core::Humans::default();
        let sam = reg.add_human("sam", "Sam", "sam@y");
        reg.add_instance(&sam, "s2", 4, "s2@y");
        reg.add_instance(&sam, "s1", 3, "s1@y");
        let yuki = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.add_instance(&yuki, "j2", 2, "j2@x");
        reg.add_instance(&yuki, "j1", 1, "j1@x");

        let mut all: Vec<vilago_core::Instance> = reg.instances.clone();
        all.sort_by(|a, b| (&a.human.0, &a.agent.0).cmp(&(&b.human.0, &b.agent.0)));
        let names: Vec<&str> = all.iter().map(|i| i.agent.0.as_str()).collect();
        assert_eq!(
            names,
            vec!["s1", "s2", "j1", "j2"],
            "creation order was s2, s1, j2, j1 -- the ring does not inherit it"
        );
    }
}

/// **Which room a row belongs to, on the RESTART paths.**
///
/// The wake path no longer asks: it reads `Row::conv`, folded in core from
/// every transition for that task, which is where the same question used to be
/// answered wrongly. These two callers still look it up because they work from
/// a list of orphaned ids rather than from rows.
#[cfg(test)]
mod naming_the_room_a_row_belongs_to {
    use super::*;
    use vilago_core::{TaskAct, TaskId, Transition, Verb};

    fn room(n: &str) -> ConvId {
        ConvId(n.into())
    }

    fn created(seq: u64, id: &str, conv: &str, pointer: &str) -> Transition {
        Transition {
            id: TaskId(id.into()),
            seq,
            at: seq,
            conv: room(conv),
            by: None,
            act: TaskAct::Created {
                follows: Vec::new(),
                within: None,
                approval: None,
                title: None,
                verb: Verb::Do,
                pointer: vilago_core::Pointer(pointer.into()),
                to: vilago_core::Party::Agent {
                    instance: InstanceKey::new("yuki", "j1"),
                },
                note: None,
                after: Vec::new(),
                for_whom: None,
                asked: false,
                opens: None,
                choices: None,
                due: None,
                notes: None,
                repeat: None,
                repeats: None,
                parent: None,
                titled_by: None,
                raised_from: None,
                from_their_words: false,
                tags: Vec::new(),
            },
        }
    }

    fn closed(seq: u64, id: &str, conv: &str) -> Transition {
        Transition {
            id: TaskId(id.into()),
            seq,
            at: seq,
            conv: room(conv),
            by: None,
            act: TaskAct::Closed {
                decided: false,
                note: None,
                files: Vec::new(),
                links: Vec::new(),
            },
        }
    }

    /// **The premise of the defect, held here so it cannot rot.** MEASURED live
    /// 2026-09-17 in Crew 2: scout raised #t76 (write the spec) and #t77 (build
    /// from it) on the same pointer, so #t77 waited. When #t76 closed, the
    /// batch handed to `deliver_wakes` was #t76's close and nothing else --
    /// #t77's `created` was already below the wake cursor. The lookup searched
    /// that batch, missed, fell back to a room called "unrouted", and j1 built
    /// the game in `shared/unrouted/` where nobody could see it.
    ///
    /// **A row released by the pointer wait can NEVER be found in the batch
    /// that releases it**, so this was not a rare interleaving -- it was the
    /// guaranteed outcome for every dependent row. This asserts the premise:
    /// the released row is absent from the batch, and the full history still
    /// names its room. The wake path's own fix is on `Row::conv`, tested in
    /// core.
    #[test]
    fn the_batch_that_releases_a_row_never_contains_it() {
        let all = vec![
            created(76, "t76", "crew2", "docs/spec.md"),
            created(77, "t77", "crew2", "docs/spec.md"),
            closed(81, "t76", "crew2"),
        ];
        // What `deliver_wakes` gets when #t76 closes: the cursor is already
        // past 77, so the batch is the close alone.
        let batch: Vec<_> = all.iter().filter(|t| t.seq > 79).cloned().collect();
        assert!(
            !batch.iter().any(|t| t.id.0 == "t77"),
            "the premise: the released row is not in the batch that released it"
        );

        assert_eq!(
            vilago_core::task::Row::fold(&all, &TaskId("t77".into()))
                .map(|r| r.origin)
                .as_ref(),
            Some(&room("crew2")),
            "the room comes from the row's own history, not from the batch"
        );
    }

    /// **A row asked for in one room and closed in another has TWO rooms, and
    /// they answer different questions.** `conv` is where it last moved, which
    /// is what a reader scrolling wants. `origin` is the room it belongs to,
    /// which is what a router, a folder and a board need — and the reason the
    /// two are separate fields is that the first one moves under anybody who
    /// acts on the row from somewhere else.
    #[test]
    fn a_row_that_moved_rooms_keeps_the_room_it_was_asked_for_in() {
        let all = vec![
            created(1, "t1", "crew1", "docs/a.md"),
            closed(9, "t1", "crew2"),
        ];
        let r = vilago_core::task::Row::fold(&all, &TaskId("t1".into())).unwrap();
        assert_eq!(r.conv, room("crew2"), "it last moved in crew2");
        assert_eq!(r.origin, room("crew1"), "but it belongs to crew1");
    }

    /// **No fallback room.** There was one, `"unrouted"`, and it did not read
    /// as an error anywhere: the id threads through the whole turn and a room
    /// folder is keyed by it, so the turn ran and wrote its files to
    /// `shared/unrouted/`. A caller that cannot name the room has to say so.
    #[test]
    fn a_row_with_no_history_names_no_room_at_all() {
        use vilago_core::task::Row;
        assert!(Row::fold(&[], &TaskId("t1".into())).is_none());
        // **Filtered first, because `Row::fold` does not filter.** It folds
        // whatever it is handed and uses the id only to stamp the row, which
        // is how `Tasks::row` calls it. Handing it another row's transitions
        // would build a row out of them -- so the filter is the contract, and
        // the first cut of this test left it out and asserted the opposite.
        let all = [created(1, "t1", "crew1", "docs/a.md")];
        let theirs: Vec<_> = all.iter().filter(|t| t.id.0 == "t99").collect();
        assert!(
            Row::fold(theirs, &TaskId("t99".into())).is_none(),
            "a row nobody created is not somebody else's room"
        );
    }

    /// The pointer wait's own half, so the premise above cannot rot: two rows
    /// on one file are released in the order they were asked for.
    #[test]
    fn the_second_row_on_a_file_waits_for_the_first() {
        let all = vec![
            created(76, "t76", "crew2", "docs/spec.md"),
            created(77, "t77", "crew2", "docs/spec.md"),
        ];
        let rows: Vec<vilago_core::Row> = ["t76", "t77"]
            .iter()
            .filter_map(|i| vilago_core::Row::fold(&all, &TaskId((*i).into())))
            .collect();
        let held = vilago_core::waiting_on(&TaskId("t77".into()), &all, &rows);
        assert_eq!(held, vec![TaskId("t76".into())], "t77 waits on t76");
        assert!(
            vilago_core::waiting_on(&TaskId("t76".into()), &all, &rows).is_empty(),
            "and t76 waits on nothing"
        );
    }
}

#[cfg(test)]
mod install_script {
    const INSTALL_SH: &str = include_str!("../../../deploy/install.sh");

    /// The path installed from must be the one cargo REPORTED, never one the
    /// script composed. Both halves are checked, because removing the guess
    /// and forgetting to use the answer are different mistakes.
    #[test]
    fn the_installer_does_not_guess_where_cargo_put_the_binary() {
        assert!(
            !INSTALL_SH.contains("install -m 755 target/release/vilago"),
            "install.sh installs a path it guessed rather than the one cargo \
             reported -- see #244"
        );
        assert!(
            INSTALL_SH.contains("install -m 755 \"$VILAGO_BIN\""),
            "install.sh installs $VILAGO_BIN"
        );
        // **In the assignment, not merely somewhere in the file.** Raised in
        // review on #246: the flag being present says nothing about where
        // `VILAGO_BIN` gets its value from.
        let assign = INSTALL_SH
            .find("VILAGO_BIN=$(")
            .expect("VILAGO_BIN is assigned from a command");
        let ends = INSTALL_SH[assign..]
            .find("\nif ")
            .map(|i| assign + i)
            .expect("the assignment is followed by the guard");
        assert!(
            INSTALL_SH[assign..ends].contains("--message-format=json"),
            "$VILAGO_BIN comes from cargo's own artifact line:\n{}",
            &INSTALL_SH[assign..ends]
        );
    }

    /// **Fail closed, and the exit is the whole of it.**
    ///
    /// The first version of this test asserted the refusal MESSAGE, its
    /// position relative to the install, and `set -euo pipefail`. Every one of
    /// those passed on a script that printed "REFUSED: ..." and then carried
    /// straight on to install and restart -- MEASURED in review on #246 by
    /// deleting the `exit 1` and nothing else.
    ///
    /// That is the same shape as the bug this module exists to catch.
    /// `install.sh` built one path and installed another: correct on both
    /// halves, wrong at the join. This test asserted the message and asserted
    /// the ordering, and never checked the thing that makes either mean
    /// anything.
    ///
    /// So the assertion is now positional INSIDE the block: slice from the
    /// refusal message to the `fi` that closes it, and require the exit in
    /// there. Someone downgrading a hard failure reaches for the exit, not for
    /// the wording.
    ///
    /// **`refusal < install` is SOURCE order, not execution order**, and is
    /// only the same thing while this stays a straight-line script. Kept
    /// because it is what a text assertion can see, and said out loud because
    /// the day it stops being true is the day this reads as more than it is.
    #[test]
    fn a_missing_binary_refuses_instead_of_installing_something_else() {
        let refusal = INSTALL_SH
            .find("REFUSED: cargo reported no vilago executable")
            .expect("install.sh refuses when cargo reports no executable");
        // **A LINE that is `fi`, not the text "fi" anywhere.** Raised in
        // review on #246, and the two halves of that note are not equally
        // serious -- MEASURED against the old `find("\nfi")`:
        //
        // - **An INDENTED `fi` was missed, and that one is dangerous.** The
        //   slice ran on to some later `fi`, so an `exit` outside the branch
        //   fell inside the slice and the assertion PASSED on a script that
        //   prints its refusal and carries on. Measured GREEN.
        // - A line beginning `file=` or `final` matched the `\nfi` prefix and
        //   cut the slice SHORT, so the exit fell outside it. Measured RED --
        //   it fails closed, a spurious failure rather than a missed one.
        //
        // Nothing between the refusal and its close is either shape today.
        // Matching a line whose trimmed text is exactly `fi` covers both.
        // `split_inclusive` keeps the line ending, so `l.len()` is the exact
        // byte width and there is no `+ 1` to get wrong. The `.lines()` form
        // this replaces added one byte per line, which is right for `\n` and
        // one short for `\r\n`.
        //
        // **This comment claimed the under-count "cannot change this
        // predicate's answer at all". That was wrong, and it was derived
        // rather than measured.** The drift accumulates over every line in the
        // block while the margin protecting the `exit` line is only that one
        // line's own width -- so past roughly ten lines the computed end falls
        // before the exit line starts. Raised in review on #248 and MEASURED
        // after, which is the order it should have gone in:
        //
        // | refusal block | `.lines()` + 1 | this form |
        // |---|---|---|
        // | the real 4 lines, LF or CRLF | passes | passes |
        // | 13 lines, LF | passes | passes |
        // | 13 lines, CRLF | **fails** | passes |
        //
        // So the old form was exact for this file and this block, would break
        // if the block grew on a CRLF file, and would only ever break by
        // failing closed. Kept as the record because "it was fine" and "it was
        // fine at this size" are different claims and the first one is the one
        // that stops anybody checking.
        let closes = INSTALL_SH[refusal..]
            .split_inclusive('\n')
            .scan(0usize, |at, l| {
                let here = *at;
                *at += l.len();
                Some((here, l))
            })
            .find(|(_, l)| l.trim() == "fi")
            .map(|(at, _)| refusal + at)
            .expect("the refusal branch is closed by a fi");
        assert!(
            INSTALL_SH[refusal..closes].contains("exit "),
            "the refusal EXITS rather than printing and carrying on:\n{}",
            &INSTALL_SH[refusal..closes]
        );
        let install = INSTALL_SH.find("install -m 755").expect("the install line");
        assert!(
            refusal < install,
            "and it is reached before anything is installed"
        );
        assert!(
            INSTALL_SH.contains("set -euo pipefail"),
            "and the script still stops on the first error"
        );
    }
}

/// **An approved tool whose bin folder is links runs in a turn** (#949):
/// MEASURED on base, the aqua `uv` -- `.mise-bins/uv`, a link into
/// `uv-x86_64-unknown-linux-gnu/` -- exited 126 under Landlock with only
/// `.mise-bins` granted. Here the same layout, a real sandbox: denied with the
/// bin folder alone, run with the folders its links lead to.
#[cfg(test)]
mod a_linked_tool {
    #[test]
    fn runs_once_the_folder_its_link_leads_to_is_granted() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        use std::os::unix::fs::PermissionsExt as _;
        let root = vilago_core::test_support::scratch_root()
            .join(format!("vilago-linked-tool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let install = root.join("installs/aqua-x-tool/1.0.0");
        let (real, bins) = (install.join("tool-x86_64"), install.join(".mise-bins"));
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&bins).unwrap();
        let tool = real.join("tool");
        std::fs::write(&tool, "#!/bin/sh\necho TOOLRAN\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&tool, bins.join("tool")).unwrap();

        let ran = |granted: &[std::path::PathBuf]| -> String {
            let sb = vilago_tools::grant_toolchains(crate::turn_spawned::system_ro(), granted)
                .build()
                .expect("a ruleset");
            let mut c = std::process::Command::new("/usr/bin/bash");
            c.arg("-c")
                .arg(format!("{}/tool 2>&1", bins.display()))
                .stdout(std::process::Stdio::piped());
            sb.confine(&mut c);
            String::from_utf8_lossy(&c.output().expect("spawn bash").stdout).into_owned()
        };
        let alone = ran(std::slice::from_ref(&bins));
        assert!(!alone.contains("TOOLRAN"), "the bin folder alone: {alone}");
        let mut granted = vec![bins.clone()];
        granted.extend(vilago_core::mise::link_roots(&bins, &install));
        let with = ran(&granted);
        assert!(
            with.contains("TOOLRAN"),
            "with where its link leads: {with}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// **A spawned turn begins its browsers' key** (the final review of
    /// #1110 PR 2a, C1): an agent's triage and answer for one message share
    /// a turn id, so the triage's end mustn't refuse the answer's Chrome.
    #[test]
    fn a_turns_browsers_begin_again_after_an_earlier_phase_of_its_message_ended() {
        let home = vilago_core::test_support::scratch("browsers-of");
        let key = "yuki/j1 m:x@y".to_string();
        vilago_browser::host::end_turn(&home, &key);
        let end = super::browsers_of(&home, key.clone());
        assert!(!vilago_browser::host::ended_lately(&home, &key));
        drop(end);
        assert!(vilago_browser::host::ended_lately(&home, &key));
    }
}

/// **The share folder in a personal group** (#1644, item 8 and test 5).
#[cfg(test)]
mod share_in_a_personal_group {
    use super::*;
    use crate::hermetic::{address, Install, Says};
    use std::sync::Arc;

    /// Yuki's agents `j1` and `j2`, Mia and her `m1`, and Ann, whom nobody
    /// here knows; a provider, for a turn.
    async fn people(tag: &str) -> Install {
        people_and(tag, &["j1", "j2"]).await
    }

    /// As [`people`], with `yukis` for Yuki's agents.
    async fn people_and(tag: &str, yukis: &[&str]) -> Install {
        let mut i = Install::new(tag, &[("yuki", yukis), ("mia", &["m1"])]).await;
        i.add_stranger("ann").await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        i
    }

    /// A group of Yuki's with `members`, as `j1` has it: Yuki says something,
    /// so it reaches his agents, and j1's chat and the group's conv.
    async fn yukis_group(i: &Install, name: &str, members: &[&str]) -> (crate::dc::ChatId, ConvId) {
        let g = i.group("yuki", name, members).await;
        i.says("yuki", g, "hello").await;
        let arrived = i.deliver().await;
        let account = i.agent("j1").0.account;
        let on_j1 = arrived
            .iter()
            .find(|a| a.account == Some(account))
            .expect("the group reached j1")
            .chat_id;
        let (_, j1) = i.agent("j1");
        let grpid = crate::dc::chat(&j1, on_j1).await.unwrap().grpid;
        (g, ConvId::from_grpid(&grpid).expect("a group's conv"))
    }

    /// Whether `agent`'s turn in `conv`, read now, has the share folder.
    async fn has_it(i: &Install, agent: &str, conv: &ConvId) -> bool {
        let (inst, _) = i.agent(agent);
        let room = crate::rooms::InRoom::read(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &inst,
            conv,
        )
        .await;
        let tools = share_for(&i.home, &room.humans, conv, &inst.key()).unwrap();
        let prompt = room.who.humans.is_personal_here(conv, &inst.key());
        assert_eq!(tools.is_some(), prompt, "the tools and the prompt agree");
        // **And the calendar's rule** (#1852): private where the folder is.
        assert_eq!(
            private_here(&room.humans, conv, &inst.key()),
            tools.is_some(),
            "the calendar and the share folder agree"
        );
        tools.is_some()
    }

    async fn add(i: &Install, chat: crate::dc::ChatId, who: &str) {
        let id = deltachat::contact::Contact::lookup_id_by_addr(
            i.person("yuki"),
            &address(who),
            deltachat::contact::Origin::Unknown,
        )
        .await
        .unwrap()
        .expect("Yuki's contact");
        deltachat::chat::add_contact_to_chat(i.person("yuki"), chat, id)
            .await
            .unwrap();
        i.says("yuki", chat, "welcome").await;
        i.deliver().await;
    }

    /// **Yuki's own agents get it in his personal group, as in his
    /// one-to-one; a group with anybody else doesn't; Mia joining takes it
    /// from the next turn; and an envoy never has it.**
    #[tokio::test(flavor = "multi_thread")]
    async fn a_personal_group_has_the_share_folder_and_no_other_does() {
        let mut i = people("share-personal").await;
        let (just_us, ours) = yukis_group(&i, "Just us", &["j1", "j2"]).await;
        assert!(has_it(&i, "j1", &ours).await, "Yuki's personal group");
        for (name, with) in [("With Mia", "mia"), ("With m1", "m1"), ("With Ann", "ann")] {
            let (_, conv) = yukis_group(&i, name, &["j1", with]).await;
            assert!(!has_it(&i, "j1", &conv).await, "{name}");
        }
        // An envoy, never.
        let j2 = i.agent("j2").0.key();
        i.st.registry
            .set_instance_kind(&j2, vilago_core::AgentKind::Envoy);
        assert!(!has_it(&i, "j2", &ours).await, "an envoy");
        // Mia joins: the next turn doesn't have it.
        add(&i, just_us, "mia").await;
        assert!(!has_it(&i, "j1", &ours).await, "after Mia joined");
    }

    /// **A turn holding it is stopped when anyone else joins**, and not
    /// while the group is still only Yuki's; and it leaves the holders when
    /// it ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_with_the_share_folder_is_stopped_when_anyone_else_joins() {
        let i = people("share-joins").await;
        let (just_us, ours) = yukis_group(&i, "Just us", &["j1"]).await;
        let (j1, ctx) = i.agent("j1");
        let on_j1 = crate::rooms::reach_conv(&ctx, &i.st.registry, &ours)
            .await
            .unwrap()
            .expect("j1's copy");
        let changed = crate::dc::EventType::ChatModified(on_j1);
        let stop = vilago_core::stop::Stop::new();
        let held = holds_share(&i.home, &ours, &j1.key(), stop.clone());
        on_members_changed(&i.home, &i.accounts, &i.st.registry, j1.account, &changed).await;
        assert!(!stop.is_stopped(), "still only Yuki's");
        add(&i, just_us, "mia").await;
        on_members_changed(&i.home, &i.accounts, &i.st.registry, j1.account, &changed).await;
        assert!(stop.is_stopped(), "Mia joined");
        drop(held);
        assert!(holders(&i.home).held.lock().unwrap().is_empty(), "it left");
    }

    /// **An envoy in the group closes it** (j2 on #1813): Yuki's envoy `e1`
    /// is his own agent, so the group stays his for its back office, but it
    /// reads the group. Yuki's group of `j1` and `e1` gives `j1` no folder,
    /// and `e1` added to his group of `j1` alone stops a turn holding it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoy_in_the_group_closes_the_share_folder() {
        let mut i = people_and("share-envoy", &["j1", "e1"]).await;
        let e1 = i.agent("e1").0.key();
        i.st.registry
            .set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        let (_, with_e1) = yukis_group(&i, "With e1", &["j1", "e1"]).await;
        let (j1, ctx) = i.agent("j1");
        let m = crate::rooms::reach_conv(&ctx, &i.st.registry, &with_e1)
            .await
            .unwrap()
            .expect("j1's copy");
        let members = crate::rooms::members_of_chat(&ctx, m).await.unwrap();
        assert!(
            crate::envoy_group::personal(&i.st.registry, &j1.human, &j1, &members),
            "still Yuki's own, for e1's back office"
        );
        assert!(!has_it(&i, "j1", &with_e1).await, "j1, with e1 there");

        let (just_j1, ours) = yukis_group(&i, "Just j1", &["j1"]).await;
        assert!(has_it(&i, "j1", &ours).await, "j1 alone");
        let on_j1 = crate::rooms::reach_conv(&ctx, &i.st.registry, &ours)
            .await
            .unwrap()
            .expect("j1's copy");
        let changed = crate::dc::EventType::ChatModified(on_j1);
        let stop = vilago_core::stop::Stop::new();
        let _held = holds_share(&i.home, &ours, &j1.key(), stop.clone());
        add(&i, just_j1, "e1").await;
        on_members_changed(&i.home, &i.accounts, &i.st.registry, j1.account, &changed).await;
        assert!(stop.is_stopped(), "e1 joined");
        assert!(
            !has_it(&i, "j1", &ours).await,
            "and the next turn hasn't it"
        );
    }

    /// **A turn whose room was read before anyone else joined is stopped as
    /// it takes the folder** (j2 on #1813): the walk reads a room once, for
    /// the triage and the answer both. Read while the group was Yuki's own,
    /// Mia added, then handed over: it's stopped with the join's cause, and
    /// the runtime is never asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_read_before_anyone_joined_is_stopped_as_it_takes_the_folder() {
        use crate::turn_types::{Phase, Turn};
        use vilago_tools::Requester;
        let mut i = people("share-stale").await;
        let said = Arc::new(Says::new("what's in the folder"));
        let s = said.clone();
        i.answer_with(move |_, _| s.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        let (just_us, ours) = yukis_group(&i, "Just us", &["j1"]).await;
        let (j1, _) = i.agent("j1");
        let key = j1.key();
        let room = crate::rooms::InRoom::read(
            vilago_home::here::Here::new(&i.home, &i.accounts, &i.st),
            &j1,
            &ours,
        )
        .await
        .for_phase(&i.accounts, &i.st, &j1, &ours, &Phase::Answer)
        .await;
        assert!(
            room.humans.is_personal_here(&ours, &key),
            "read as Yuki's own"
        );
        add(&i, just_us, "mia").await;
        let asked = said.asks().len();
        let tail = [];
        let r = crate::turn::take_turn_bounded(Turn {
            room,
            home: &i.home,
            key: &key,
            conv: &ours,
            conv_name: "Just us",
            turn: vilago_core::TurnId::generated("test"),
            requester: Requester::Owner,
            unattended: false,
            tail: &tail,
            offer: false,
            prompt: None,
            phase: Phase::Answer,
            activity: Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
                std::time::Instant::now(),
                turn_seed(),
            ))),
        })
        .await;
        let e = match r {
            Ok(reply) => panic!("the turn ran with the folder after Mia joined: {reply:?}"),
            Err(e) => e,
        };
        assert!(
            e.downcast_ref::<vilago_core::stop::Superseded>().is_some()
                && format!("{e:#}").contains("closes the share folder"),
            "stopped for the join: {e:#}"
        );
        assert_eq!(said.asks().len(), asked, "the runtime was never asked");
        assert!(holders(&i.home).held.lock().unwrap().is_empty(), "it left");
    }

    /// **The prompt's line**, as a turn is sent it: in the personal group it
    /// says why the folder is open there and that it closes when anyone
    /// joins; in a group with Mia there's no line.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_prompt_says_why_its_open_in_a_personal_group() {
        let mut i = people("share-prompt").await;
        let said = Arc::new(Says::new("noted"));
        let s = said.clone();
        i.answer_with(move |_, _| s.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        for (name, members, open) in [
            ("Just us", &["j1"][..], true),
            ("With Mia", &["j1", "mia"][..], false),
        ] {
            let g = i.group("yuki", name, members).await;
            i.says("yuki", g, "what's in my share folder?").await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
            let asks = said.asks();
            let answer = asks
                .iter()
                .rev()
                .find(|a| {
                    a.message.contains("Answer now")
                        && a.message.contains("what's in my share folder?")
                })
                .unwrap_or_else(|| panic!("{name}: an answer turn"));
            assert_eq!(
                answer
                    .message
                    .contains("It is open in this group because only your person"),
                open,
                "{name}: {}",
                answer.message
            );
            assert_eq!(
                answer.message.contains("share folder is open to you"),
                open,
                "{name}"
            );
        }
    }
}
