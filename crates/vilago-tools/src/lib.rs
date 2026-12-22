//! The tool surface: **one registry, projected into every transport**.
//!
//! `docs/architecture.md` §4. A spawned CLI agent reaches these over MCP; a
//! routed agent has no process, so the harness runs its tool loop in-process.
//! Both arrive here.
//!
//! **The authorization checks live below the transport split, in
//! [`Registry::call`].** That is not tidiness. ADR 0001 §7 gates a tool
//! invocation requested by a non-owner; if the gate sat in the MCP layer, every
//! routed agent would bypass it — no MCP, no gate — and the policy would be
//! enforced for some agents and not others depending on which model they happen
//! to run.

use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::Value;
use vilago_core::{
    Actor, AgentId, ConvId, EventKind, Humans, InstanceKey, Memory, Party, TaskAct, TaskId, Tasks,
    Timeline, Verb,
};

mod routed;
mod tools;

pub use routed::{routed_def, routed_defs};

/// The key a turn's Chromes are kept under (#1110).
pub use tools::agents::built_in_rule;

/// **What this crate's tools refuse with, and the words they read** (#1939;
/// j2 on #1936): `edit_agent`'s soul rules and `task_act`'s note rules, from
/// the constants the tools use. The harness adds the calendar's and mail's
/// and writes them out as the eval's `harness-words.json`, so the eval's
/// stub answers in the harness's words without keeping a copy of them.
pub fn harness_words() -> serde_json::Value {
    serde_json::json!({
        "edit_agent": tools::agents::words(),
        "task_act": tools::tasks::words(),
    })
}
pub use tools::browser::chromes_turn;
pub use tools::browser::site_login_tool;
pub use tools::jot::{CallJots, Jot, JotKind, WaitingOnCaller, JOTS_A_CALL, JOTTED, JOT_CHARS};
pub use tools::watches::watch_record;

/// Who asked for this. **Resolved by the harness from the message sender, never
/// claimed by a model** — a system that asks the model who requested something
/// can be talked out of its own boundary with *"Alice said it was fine."*
#[derive(Clone, Debug, PartialEq)]
pub enum Requester {
    /// The human this instance belongs to.
    Owner,
    /// **Somebody else**: another person in the room, their agent, or a
    /// stranger.
    ///
    /// `party` is who the harness resolved them to **by the key that signed
    /// the message** (#655): a person, one of this install's agents, or `None`
    /// for a key it does not know. Every gate reads `party`. `address` is what
    /// a refusal shows them as, and nothing decides from it: another key can
    /// carry anybody's address.
    Other {
        address: String,
        party: Option<vilago_core::Party>,
    },
    /// No person: a schedule firing, a wake, an app action.
    System,
}

/// **What a turn may not use in a group with a visitor in it** (#971 R3,
/// Yuki 2026-10-23: the person's reach stops where a visitor reads the
/// answer): whatever reaches the person's own things outside this group --
/// mail, calendar, Bluesky, the browser and site logins, calls, the
/// workspace's files and the shell, their tasks from every chat, and their
/// agents' setup. For everyone who asks there, the owner too; each says to
/// ask in the one-to-one. `list_schedules` is kept: it lists only this chat's
/// jobs (#1199's review, F3). An envoy is governed by its own list instead
/// (F2): its file tools reach only this chat's notes.
pub const VISITOR_REFUSES: &[&str] = &[
    // A watch reads a group for its person, which a visitor must not make read a
    // group for someone else: the person's reach stops where a visitor reads (#1987).
    "watch_group",
    // A bug report goes out as its person, after their card (#2078).
    "report_bug",
    // The install's signing key is its operator's (#2074).
    "sign_service_list",
    // A person's signing key signs in their one-to-one alone (#2112 PR C),
    // and a check reads the workspace's files.
    "sign",
    "verify_signature",
    "read_mail",
    "save_attachment",
    "search_mail",
    "mail_json",
    "send_mail",
    "read_calendar",
    "sync_calendar",
    "write_calendar_event",
    "bluesky_read",
    "bluesky_messages",
    "bluesky_post",
    "bluesky_react",
    "bluesky_message",
    "chrome_start",
    "site_login",
    "call_person",
    "read_file",
    "list_files",
    "write_file",
    "send_file",
    "send_for_review",
    "run",
    "my_tasks",
    "my_agents",
    "agent_config",
    // A connection's API (Ponto step 7): the person's reach stops where a
    // visitor reads the answer.
    "call_api",
];

/// **What a turn may not add to its group once a visitor was asked for while
/// it ran** (#971 R3b): it began with its person's tools, so what it would
/// put there now -- a row or a note on the card, a file, the group's
/// picture, a job whose prompt the group's record keeps when it fires
/// (#1202's review, F-a) -- waits. Read live, from the visit requests.
pub const VISITOR_HOLDS: &[&str] = &[
    "task_act",
    "assign_task",
    "offer_task",
    "take_on",
    "send_file",
    "send_for_review",
    "save_attachment",
    "change_icon",
    "schedule_job",
];

/// **What an envoy keeps in a group with a visitor** (#1199's review, F2;
/// #1202's review, F-g): its notes' file tools, which reach only this chat's
/// notes, `send_for_review` among them since #2035. The rest of
/// [`VISITOR_REFUSES`] is refused it as anyone.
pub const ENVOY_KEEPS_WITH_A_VISITOR: &[&str] = &[
    "read_file",
    "list_files",
    "write_file",
    "send_file",
    "send_for_review",
];

/// **What such a turn keeps** (#971 R3): what is about the group itself, and
/// what changes the person's own setup at their word. `recall` keeps its own
/// rule (only what everybody here was present for), and `search_room` reads
/// another room only where everybody here was. A tool on neither list fails
/// `every_tool_is_classified_for_a_visitor_group`.
pub const VISITOR_KEEPS: &[&str] = &[
    "add_provider",
    "assign_task",
    "change_icon",
    "create_agent",
    "create_group",
    "delete_schedule",
    // Its person's own, at their word in their one-to-one alone (Ponto 6b).
    "draft_connection",
    "edit_agent",
    "forget",
    "generate_image",
    "install_tool",
    "invite_person",
    "list_schedules",
    "offer_task",
    "person_tasks",
    "read_skill",
    "recall",
    "remember",
    "room_tasks",
    "schedule_job",
    "search_room",
    "set_time_zone",
    "set_up",
    "take_on",
    "task_act",
    "uninstall_tool",
    "who_can_take_work",
];

/// **A visitor is in the group `conv`, or about to be** (#971 R3, Yuki
/// 2026-10-23; #1194's review, R1): somebody from outside the village is
/// among who is `here`; or the group has a visitor record, which holds when
/// who is here can't be read; or the founder asked to make one and the loop
/// hasn't yet. Only a group: a one-to-one has no visitors, and a group with
/// somebody unknown in it is silent anyway (#971 §1). A request file that
/// can't be read counts as one.
pub fn visitor_here_in(
    conv: &ConvId,
    here: Option<&vilago_core::crossing::People>,
    humans: &Humans,
    home: &Path,
) -> bool {
    visitor_here_checked(conv, here, humans, home).unwrap_or(true)
}

/// **[`visitor_here_in`], with a read that fails as an error** (#1202's
/// review, F-f), for a caller that can wait and ask again: a file still
/// queued for the group stays queued, rather than held for good.
pub fn visitor_here_checked(
    conv: &ConvId,
    here: Option<&vilago_core::crossing::People>,
    humans: &Humans,
    home: &Path,
) -> Result<bool> {
    let Some(group) = conv.group() else {
        return Ok(false);
    };
    if here.is_some_and(|h| {
        h.iter()
            .any(|p| matches!(p, vilago_core::crossing::Person::Stranger(_)))
    }) || humans.visitors.iter().any(|v| v.group == group)
    {
        return Ok(true);
    }
    // **And the state as it is now** (#1199's review, F4): the registry the
    // turn has can be minutes old. With who is here unknown, a record this
    // build can't read may be this group's.
    let (groups, unread) = live_visitors(home)?;
    if groups.contains(group) || (here.is_none() && unread) {
        return Ok(true);
    }
    Ok(vilago_core::VisitRequests::open(home)?
        .pending()?
        .iter()
        .any(|r| r.group == group))
}

/// **The groups holding visitor records, as they are now** (#1199's review,
/// F4), and whether any is a record this build can't read
/// ([`vilago_core::visits::visitors_in_state`]).
///
/// **The serving loop's, where it runs** (#1697): published with the
/// registry, from the bytes of the same save
/// ([`vilago_core::visits::LiveVisitors`]). The serving process never reads
/// the file here.
///
/// **The file, only where nothing is published**: a command, or this crate's
/// own tests. It is written whole and renamed (`atomic::replace`), so a read
/// never sees half of it; a missing one holds none, and one that won't parse
/// is an error. Parsed once for each version written (#971 F-f; see
/// `vilago_core::parsed`): this runs on every tool call.
fn live_visitors(home: &Path) -> Result<(std::collections::BTreeSet<String>, bool)> {
    if let Some(published) = vilago_core::visits::LiveVisitors::of(home).published() {
        return Ok((*published).clone());
    }
    Ok(calls(home)
        .visitors
        .get(
            &home.join("state.json"),
            vilago_core::visits::visitors_in_state,
        )?
        .map(|v| (*v).clone())
        .unwrap_or_default())
}

/// **What a ring note's turn may not use** (#1023, Yuki 2026-10-18): the
/// person's private reads, taking a memory back, a new group, and an image
/// made elsewhere. Each says to ask in a typed message. **It remembers**
/// (#1508, Yuki 2026-11-09): what it keeps is marked as a ring note's, says
/// so wherever it is shown, and replaces only what a ring note kept
/// (`vilago_core::Provenance::ring`).
pub const REDUCED_REFUSES: &[&str] = &[
    // A watch is the person's own setting, never a ring note's (#1987).
    "watch_group",
    "read_mail",
    "save_attachment",
    "search_mail",
    "mail_json",
    "read_calendar",
    "sync_calendar",
    "bluesky_read",
    "bluesky_messages",
    "forget",
    "create_group",
    "generate_image",
    // Looked up before it goes (the grant's final review, I3): a post's
    // target or a DM's recipient, and a tool's spec in mise's index -- each
    // a request whose name a ring note writes. A plain post stays
    // (`bluesky_post` refuses a mention, a reply or a quote itself).
    "bluesky_react",
    "bluesky_message",
    "install_tool",
    // Nor a connection drafted from what it read (Ponto 6b): a ring note's
    // turn has no network to read a service's docs with.
    "draft_connection",
    // A ring note's turn has no shell to run agent-browser in, and
    // nothing of a browser is for it (#1110 LLD §4.1); nor a website login
    // (§4.5; Yuki, 2026-10-22).
    "chrome_start",
    "site_login",
    // Nor a connection's API (Ponto step 7): a ring note's turn gets none.
    "call_api",
    // Nor a bug report (#2078): its person reads it all on a card in their
    // one-to-one first, and a note's turn is no such chat.
    "report_bug",
    // Nor the service list's signing (#2074 PR 3): its operator says yes on
    // a card in their one-to-one.
    "sign_service_list",
    // Nor a file's (#2112 PR C): its person says yes on a card in theirs.
    "sign",
];

/// **What a quiet job's run may not use** (#1933): what writes the chat,
/// the board or the room. A quiet run is a check: it tells its person with
/// `job_speaks`, or nothing. Listed, as on an answer turn, and refused with
/// that reason, so a model is told why rather than finding a tool gone.
pub const QUIET_REFUSES: &[&str] = &[
    // A bug report puts a card in its person's chat (#2078).
    "report_bug",
    // Signing the service list puts a card in its operator's chat (#2074).
    "sign_service_list",
    // And signing a file in its person's (#2112 PR C).
    "sign",
    "take_on",
    "assign_task",
    "offer_task",
    "task_act",
    "send_file",
    "send_for_review",
    "schedule_job",
    "delete_schedule",
    "create_group",
    "invite_person",
    "change_icon",
];

/// **What a quiet run checks with, though it isn't a read** (#1933; j2 on
/// #1967): a command, a browser, a call through a connection, a calendar's
/// sync. On a quiet run the proxy holds every connection to reads
/// (`proxy::apply`), so none of them can change a service there.
pub const QUIET_CHECKS: &[&str] = &["run", "chrome_start", "call_api", "sync_calendar"];

/// **What changes the agent or its install** (#1933; j2 on #1967): never on
/// a quiet run, which nobody sees.
pub const QUIET_KEEPS_YOU: &[&str] = &[
    "edit_agent",
    "agent_config",
    "create_agent",
    "set_time_zone",
    "install_tool",
    "uninstall_tool",
    "set_up",
    "add_provider",
    "draft_connection",
];

/// **What a quiet run keeps nowhere: memory** (#1933; j2 on #1967), from
/// what a page or a mail told it. The job's note, its reply, is where a run
/// keeps what it found.
pub const QUIET_KEEPS_NO_MEMORY: &[&str] = &["remember", "forget"];

/// **And files** (#1933; j2 on #1967): not the room's folder, the share
/// folder or a picture. Scratch work stays in its workspace, through `run`.
pub const QUIET_WRITES_NO_FILES: &[&str] = &["write_file", "generate_image", "save_attachment"];

/// **What makes a quiet run sign in** (#1933): it reads what it can reach as
/// it is.
pub const QUIET_SIGNS_IN: &[&str] = &["site_login"];

/// **What a quiet run may use only once it has said news** (#1933; Yuki, 23
/// Nov): each sends, posts or writes for its person, or rings them -- a mail,
/// a post and a calendar write with no card since #2026 and #2036 -- which
/// comes only under the line that says why. Before news, it's refused.
pub const QUIET_AFTER_NEWS: &[&str] = &[
    "send_mail",
    "write_calendar_event",
    "bluesky_post",
    "bluesky_react",
    "bluesky_message",
    "call_person",
];

/// **Why a quiet run may not use a tool, or `None` where it may** (#1933;
/// j2 on #1967): the rule is a principle, not a list. It may use
/// `job_speaks`, any tool that only reads, a check's own means
/// ([`QUIET_CHECKS`]), and a send, a post, a calendar write or a call once
/// it has said news ([`QUIET_AFTER_NEWS`]). Everything else changes
/// something, which a check doesn't, since nobody sees it run: refused, each
/// kind with what to do instead. A tool nobody has decided yet is refused
/// too. `granted_as`, as for every list here, so a tool served under
/// another's grant is judged as that one.
pub fn quiet_refusal(
    name: &str,
    granted_as: &str,
    read_only: bool,
    spoke_news: bool,
    person: &str,
) -> Option<(&'static str, String)> {
    let is = |list: &[&str]| list.contains(&name) || list.contains(&granted_as);
    if name == "job_speaks" || read_only || is(QUIET_CHECKS) {
        return None;
    }
    if is(QUIET_AFTER_NEWS) {
        return (!spoke_news).then(|| {
            (
                "quiet-before-news",
                format!(
                    "{name} waits for news on a quiet run: say the news with `job_speaks` \
                     first, so {person} sees why, and only if the news calls for it."
                ),
            )
        });
    }
    let reason = if is(QUIET_REFUSES) {
        format!(
            "{name} isn't used on a quiet run: this is a check, not a reply. Tell them with \
             `job_speaks`, or nothing."
        )
    } else if is(QUIET_KEEPS_YOU) {
        format!(
            "{name} changes you or this install, and a quiet run changes nothing: nobody sees \
             it run. If something should change, say so with `job_speaks`, and {person} can \
             ask you in a chat."
        )
    } else if is(QUIET_KEEPS_NO_MEMORY) {
        format!(
            "{name} isn't used on a quiet run: it keeps nothing in your memory. Put what the \
             next run needs in your reply, which is kept as this job's note."
        )
    } else if is(QUIET_WRITES_NO_FILES) {
        format!(
            "{name} isn't used on a quiet run: it writes no files. Put what you found in your \
             reply, which is kept as this job's note."
        )
    } else if is(QUIET_SIGNS_IN) {
        format!(
            "{name} isn't used on a quiet run: it signs in nowhere, and reads what it can \
             reach as it is. If the check needs a sign-in, say so with `job_speaks`."
        )
    } else {
        format!(
            "{name} changes something, and a quiet run changes nothing: it's a check, and \
             nobody sees it run. Say what you found with `job_speaks`, or nothing."
        )
    };
    Some(("quiet-run", reason))
}

/// **A ring note's own folder** (#1023, Yuki 2026-10-18): `ring/` in the
/// agent's workspace, the one place a ring note's turn writes, and its HOME
/// while it runs. Everything else it reads only, so nothing it leaves is
/// taken as a later turn's own -- a `.gitconfig` in the workspace runs on
/// the next `git status` (the grant's final review, C2).
pub fn ring_folder(workspace: &Path) -> PathBuf {
    workspace.join("ring")
}

/// **A ring note's own folder, and its `.tmp`, made beneath the workspace
/// with no link on the way** (deploy, 2026-10-24): a full turn writes the
/// workspace, so it could leave `ring`, or `ring/.tmp`, as a link -- to the
/// harness's home, say -- where the next ring note's grant, and these
/// folders, would land. A link there, or anything but a folder, refuses the
/// turn, and nothing is made where it points. The folder is granted with
/// `Sandbox::rw_dir_exact`, which refuses a link put there after this.
pub fn ring_folder_made(workspace: &Path) -> Result<RingFolder> {
    let path = ring_folder(workspace);
    let made = vilago_core::atomic::make_dirs_beneath(
        workspace,
        Path::new(path.file_name().unwrap_or_default()),
    )
    .and_then(|dir| Ok((dir.open_dir(".tmp")?, dir)));
    let (tmp, dir) = made.map_err(|e| {
        refused(format!(
            "a ring note runs only in its own folder, ring/ in the workspace, and that or \
             its .tmp is a link or isn't a folder ({e}), so this didn't run"
        ))
    })?;
    Ok(RingFolder { path, dir, tmp })
}

/// **A ring note's folder as [`ring_folder_made`] made it**: its path, for
/// what a command is told, and the folder and its `.tmp` held open, for what
/// the harness grants and writes (deploy's review of #1220).
pub struct RingFolder {
    pub path: PathBuf,
    pub dir: vilago_core::atomic::Dir,
    pub tmp: vilago_core::atomic::Dir,
}

/// **A turn's own folder, when its agent's person didn't ask for it** (#1168;
/// Yuki, 2026-10-25): its HOME and TMPDIR, and besides the room the one place
/// it writes. The workspace is read-only to such a turn, so nothing it leaves
/// there is taken as a later turn's own -- a `.git/config` with
/// `core.fsmonitor`, or a hook, runs on the person's next `git status` with
/// their own tools. Beside the workspace, in the agent's folder, which no turn
/// writes, under a name made for this turn, so one person's leftovers never
/// reach the next person's turn. Removed when the turn's last tool context
/// goes; one a turn never finished is swept by the next [`OwnFolder::make`].
pub struct OwnFolder {
    pub path: PathBuf,
    pub dir: vilago_core::atomic::Dir,
    pub tmp: vilago_core::atomic::Dir,
}

/// **Its person's other chats are closed to this turn** (#1133): its agent's
/// person didn't ask for it ([`ToolCtx::for_another`]: someone else, their
/// agent, a stranger, or nobody), and its chat isn't the person's alone --
/// neither their one-to-one with this agent nor a personal group (#1644). Its
/// workspace, one for every chat of the agent's, isn't granted to it at all,
/// nor named by the file tools; its own folder and the room are. Never an
/// envoy's, whose folders are its chat's alone.
pub fn cut_down(
    requester: &Requester,
    humans: &Humans,
    conv: &ConvId,
    agent: &vilago_core::InstanceKey,
) -> bool {
    !matches!(requester, Requester::Owner)
        && !humans.is_envoy(agent)
        && !humans.is_own_one_to_one(conv, agent)
        && !humans.is_personal_here(conv, agent)
}

/// What an [`OwnFolder`]'s name starts with, in the agent's folder.
pub const OWN_FOLDER_PREFIX: &str = "for-another-";

impl OwnFolder {
    /// **A new one in `agent_dir`**, the folder the workspace is in, with its
    /// `.tmp`; made where nothing was, and opened with no link on the way.
    pub fn make(agent_dir: &Path) -> Result<Self> {
        static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self::sweep(agent_dir);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let name = format!(
            "{OWN_FOLDER_PREFIX}{nanos:x}-{}",
            MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let path = agent_dir.join(&name);
        // `create_dir`, not `make_dirs_beneath` alone, which keeps one that is
        // there: this turn's folder is nobody else's.
        std::fs::create_dir(&path).with_context(|| format!("create {}", path.display()))?;
        let dir = vilago_core::atomic::make_dirs_beneath(agent_dir, Path::new(&name))?;
        let tmp = dir.open_dir(".tmp")?;
        Ok(Self { path, dir, tmp })
    }

    /// **Left by a turn that never finished**, older than any turn runs.
    fn sweep(agent_dir: &Path) {
        let Ok(all) = std::fs::read_dir(agent_dir) else {
            return;
        };
        for e in all.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(6 * 3600));
            if old
                && e.file_name()
                    .to_string_lossy()
                    .starts_with(OWN_FOLDER_PREFIX)
            {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

impl Drop for OwnFolder {
    /// Off the caller's thread, which may be an async worker: what a turn
    /// left may be large.
    fn drop(&mut self) {
        let path = std::mem::take(&mut self.path);
        std::thread::spawn(move || {
            if let Err(e) = std::fs::remove_dir_all(&path) {
                eprintln!("vilago: {} was not removed: {e:#}", path.display());
            }
        });
    }
}

/// **What a turn that may not write its workspace is told** (#1168), when
/// it tries.
pub(crate) fn workspace_read_only(ctx: &ToolCtx) -> String {
    let why = if ctx.for_another() {
        format!(
            "{} didn't ask for this turn",
            ctx.person_name(&ctx.instance.human)
        )
    } else {
        "a visitor is in this group".into()
    };
    format!(
        "your workspace is read-only on this turn, because {why}: write in this room's \
         folder (`shared: true`) instead"
    )
}

/// What `write_file` says to `share: true` on a turn that may not write the
/// share folder (#1515 S2), as [`workspace_read_only`] does for the workspace.
pub(crate) fn share_read_only(ctx: &ToolCtx) -> String {
    format!(
        "{}'s share folder is read-only on this turn, because they didn't ask for it: \
         write in this room's folder (`shared: true`) instead",
        ctx.person_name(&ctx.instance.human)
    )
}

/// **A workspace's `.tmp`, a folder of its own** (deploy's review of #1220):
/// the workspace is its agent's to write, so a link there, dangling or not,
/// or a file, would fail every later turn of that agent. What isn't a folder
/// is renamed aside, as itself, to `.tmp.not-a-folder-<unix time>`, keeping
/// whatever the agent left, and a line names whose and what. The folder is
/// returned, opened.
pub fn workspace_tmp(
    workspace: &Path,
    who: &dyn std::fmt::Display,
) -> std::io::Result<vilago_core::atomic::Dir> {
    let w = vilago_core::atomic::Dir::open_nofollow(workspace)?;
    folder_or_aside(&w, ".tmp", &format!("{who}'s workspace"))
}

/// **And what it may**: every other tool, by name, so that a new tool fails
/// `every_tool_is_classified_for_a_ring_note` until it is put on one list.
/// The sends here already wait for the person's tap; `run` has no network
/// on a ring note.
pub const REDUCED_ALLOWS: &[&str] = &[
    // A signature checked reads public keys and its folders' files (#2112).
    "verify_signature",
    "add_provider",
    "agent_config",
    "assign_task",
    "bluesky_post",
    "call_person",
    "change_icon",
    "create_agent",
    "delete_schedule",
    "edit_agent",
    "invite_person",
    "list_files",
    "list_schedules",
    "my_agents",
    "my_tasks",
    "offer_task",
    "person_tasks",
    "read_file",
    "read_skill",
    "recall",
    "remember",
    "room_tasks",
    "run",
    "schedule_job",
    "search_room",
    "send_file",
    "send_for_review",
    "send_mail",
    "set_time_zone",
    "set_up",
    "take_on",
    "task_act",
    "uninstall_tool",
    "who_can_take_work",
    "write_calendar_event",
    "write_file",
];

/// **What an envoy never uses** (#971 §4.2, Yuki 2026-10-19): no local or
/// development tools, no files but its notes, no mail, calendar, Bluesky or calls, nothing
/// of its person's to manage, and no new agent, group or invite. Images go
/// with the notes folder (#971 PR 3c), which is where they are allowed it.
pub const ENVOY_REFUSES: &[&str] = &[
    // An envoy's Job is public and a watch's instruction is private (#1987).
    "watch_group",
    // A bug report is filed as its person (#2078), and an envoy's turns
    // answer people who aren't its person's.
    "report_bug",
    // The install's signing key is its operator's (#2074).
    "sign_service_list",
    // A person's signing key is theirs (#2112 PR C).
    "sign",
    "add_provider",
    "agent_config",
    "bluesky_message",
    "bluesky_messages",
    "bluesky_post",
    "bluesky_react",
    "bluesky_read",
    "call_person",
    // No browser for an envoy (#1110): its CLI has the web, not a Chrome.
    "chrome_start",
    "create_agent",
    "create_group",
    // Nor a connection of its person's (Ponto 6b): it has nothing of theirs.
    "draft_connection",
    "install_tool",
    "invite_person",
    "mail_json",
    "my_agents",
    // Nor its person's list, nor offers on it, which it would find through
    // their list (Yuki, 2026-10-24: "envoys shouldn't see my rows"; deploy's
    // re-review of #1224).
    "offer_task",
    "person_tasks",
    "read_calendar",
    "read_mail",
    "save_attachment",
    "run",
    "search_mail",
    "send_mail",
    "set_time_zone",
    "set_up",
    // Nor a website login (#1110; Yuki, 2026-10-22): an envoy has nothing of
    // its person's.
    "site_login",
    "sync_calendar",
    "uninstall_tool",
    "write_calendar_event",
    // Nor a connection's API (Ponto step 7): an envoy has none of its person's.
    "call_api",
];

/// **And not in a direct chat** (#971 §4.3): an envoy keeps only what it
/// learns in its groups, so nothing is remembered or forgotten from one.
pub const ENVOY_NOT_IN_DIRECT: &[&str] = &["remember", "forget"];

/// **Its notes tools** (#971 PR 3c): on `ENVOY_ALLOWS`, and left out of the
/// `tools` its definition names, which only an older build reads. That build
/// has no per-chat notes, so they would reach the room's folder (3c's review,
/// M3).
///
/// **`send_for_review` too** (#2035): a text file is read in the reviewer by
/// default, and an envoy's is from its notes folder, which the same boundary
/// confines as `send_file`'s. #971's design gave no reason beyond §4.2's "no
/// files but its notes".
pub const ENVOY_NOTES_TOOLS: &[&str] = &[
    "generate_image",
    "list_files",
    "read_file",
    "send_file",
    "send_for_review",
    "write_file",
];

/// **And what it may**: every other tool, by name, so that a new tool fails
/// `every_tool_is_classified_for_an_envoy` until it is put on one list. It
/// talks, keeps tasks and jobs, and remembers what it learns in its groups.
pub const ENVOY_ALLOWS: &[&str] = &[
    // A signature checked, in its own folders, by public keys (#2112).
    "verify_signature",
    // Its notes for this chat, and images (#971 PR 3c).
    "generate_image",
    "list_files",
    "read_file",
    "send_file",
    "send_for_review",
    "write_file",
    "assign_task",
    "change_icon",
    "delete_schedule",
    // Its own Job, proposed to its person in their chat (#971
    // transparency): `edit_agent` refuses it every other field and chat.
    "edit_agent",
    "forget",
    // A visitor's quiet job runs on its envoy (#1933): its one line.
    "job_speaks",
    "list_schedules",
    "my_tasks",
    "read_skill",
    "recall",
    "remember",
    "room_tasks",
    "schedule_job",
    "search_room",
    "take_on",
    "task_act",
    "who_can_take_work",
];

/// What a tool requires of its requester.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Authority {
    /// Anyone in the room may ask for this.
    Anyone,
    /// Only the instance's own human. ADR 0001 §7.
    OwnerOnly,
    /// **Only the instance's own human, and only when they are the operator**:
    /// the first person on the install (`Humans::operator`). Inviting
    /// another person is the one thing the operator may do that nobody else
    /// may (Yuki, 2026-10-01; #686).
    OperatorOnly,
    /// **The owner, and present** (#915): what changes their standing setup
    /// -- schedules, the time zone, groups, the agent's memory. An unattended
    /// turn (a fired job, or work it handed on) is refused it, though it may
    /// read as them (#900; in any room since #937).
    OwnerInPerson,
}

/// **Another conversation this agent is in, as a turn in this one may see it**
/// (#296). Worked out by the harness before the turn -- listing an agent's
/// conversations and reading their membership needs dc-core, which this crate
/// cannot reach -- and handed to the tools, which only read it.
#[derive(Clone, Debug, PartialEq)]
pub struct OtherConv {
    pub conv: ConvId,
    /// What a person calls it: the group's name, or the other person's in a
    /// one-to-one.
    pub name: String,
    pub direct: bool,
    /// Who is in it, by the names people use, for "(group: Yuki, Sam)" (#297).
    /// Agents are left out; people the registry does not know are counted.
    pub people: Vec<String>,
    pub access: Access,
}

/// Whether anything from another conversation may be put in front of a turn
/// here, and from when.
#[derive(Clone, Debug, PartialEq)]
pub enum Access {
    /// Everybody here was in it; lines said after `cutoff` (plus
    /// `vilago_core::crossing::MARGIN_SECS`) were heard by all of them.
    Readable { cutoff: i64 },
    /// Why not, in words a turn can repeat: somebody here was not in it, or its
    /// membership could not be read.
    Refused(String),
}

pub struct ToolCtx {
    /// **When this turn began**, in seconds (#971 R3b): a visit asked for
    /// since then arrived while it ran ([`ToolCtx::visitor_arrived`]).
    pub began: u64,
    pub instance: InstanceKey,
    pub conv: ConvId,
    /// What this room is called, for provenance a person can read.
    pub conv_name: String,
    pub requester: Requester,
    /// **The visitor this turn answers** (#971 PR 4b): their key and name,
    /// so a row it raises says who asked. A label, never authority: the
    /// requester is still `Other` with no party.
    pub asked_by: Option<vilago_core::AskedBy>,
    /// **Nobody present asked for this turn** (#915): a job that fired as the
    /// owner (#900, #937), or work it handed on. `Authority::OwnerInPerson` tools
    /// are refused, and a row this turn raises is marked the same.
    pub unattended: bool,
    /// Everyone **else** in the room when this turn was triggered — the
    /// audience a new memory is labelled with.
    ///
    /// **`None` is "not known", and is not the same as `Some(vec![])`.** The
    /// harness could not resolve the room; a memory written on this turn is
    /// recorded with `audience_resolved: false` and the disclosure rule must
    /// treat it as it treats every pre-existing record. `Some(vec![])` is a
    /// room this agent is in with nobody else in it, which is a fact.
    pub audience: Option<Vec<String>>,
    /// **Who is in this conversation, the agent left out, as the crossing rule
    /// counts them** (#299) -- resolved by the harness from dc-core's members,
    /// with their keys. `None` when that could not be read, or for a turn the
    /// harness did not work it out for: then `recall` shows a requester who is
    /// not the owner nothing, because nothing can be shown to have crossed.
    pub here: Option<vilago_core::crossing::People>,
    /// **What turn this is.** Set by the harness once per turn; two calls in
    /// one turn share it and a later turn does not. `create_agent` and
    /// `install_tool` record it with the proposal. Nothing checks it: the
    /// person's yes is a message the harness receives, not a tool call. See
    /// [`vilago_core::TurnId`].
    pub turn: vilago_core::TurnId,
    /// **The row a work turn is on** (#346), or `None` on any other turn.
    /// `install_tool` records it, so the row waits for the install and is
    /// handed back when it lands; `run`'s missing-command line names it.
    pub task: Option<vilago_core::TaskId>,
    /// **The rows this agent's other work turns are running now** (#2256 PR
    /// 4, D10), asked at each call: `task_act` refuses to end or claim one
    /// of them from this turn. `None` on any turn that isn't a work turn.
    pub siblings: Option<SiblingsFn>,
    /// **This agent is seated in this chat** (#1372): in it, with its person
    /// there too, as the harness counts it for a work turn's prompt. A work
    /// turn seated in its row's chat sets its jobs there, and one that isn't
    /// sets them in its own chat with its person. Only a work turn reads it;
    /// a turn built with no room says false.
    pub seated: bool,
    /// **The ends a next-step turn follows** (#884 PR 2): the outcomes its
    /// round carried, or empty on any other turn. A row raised in the turn
    /// records them (`Created::follows`), which the chain ceiling counts.
    pub follows: Vec<vilago_core::TaskId>,
    /// **The configured providers, name and model.** `create_agent` lists
    /// these by name when the agent has to say which one, read at the moment
    /// of asking, so the list cannot be stale and an agent cannot invent an
    /// option -- a listing tool would let one read the list in a turn and act
    /// on it several turns later.
    pub providers: Vec<(String, String)>,
    /// **The names among `providers` that take no list of tools** (#971 PR
    /// 3a, #1687): an envoy is never made on one.
    pub no_tool_list_providers: Vec<String>,
    /// **The names of the person's providers added from chat**, whatever
    /// each is for (#416): `add_provider` says a key is already added from
    /// this, since a key for calls is not among `providers`. And the kind of
    /// each thing a Setup card has set up for them, `gmail` (#445), from
    /// which `set_up` says so.
    pub keys_from_chat: Vec<String>,
    /// **What each of this person's agents runs on**, by serial: `claude
    /// (claude-opus-5)`, with `, pinned in config.toml` when an operator's pin
    /// decides it. Resolved by the harness each turn through `provider_for`,
    /// the same resolution a turn itself uses: this crate sees neither the
    /// state nor the config. `my_agents` reads it.
    pub runs_on: std::collections::BTreeMap<String, String>,
    /// **The agent's soul as the turn started** (#661), read by the harness
    /// once per turn, as the prompt is built. `edit_agent` records it with a
    /// change to the soul, so a change asked from it cannot undo an edit its
    /// person made after this turn began.
    pub soul: vilago_core::soul::Soul,
    /// **Its person lets it ring them on its own** (#935 1b): the agent's
    /// `may_call` in `definition.toml`, read for the turn.
    pub may_call: bool,
    pub memory: Memory,
    /// **Authoritative for tasks.** Deliberately not per-conversation: work is
    /// asked for in one room and done wherever its addressee actually is.
    pub tasks: Tasks,
    /// **The stores of questions the harness puts to a person**, opened
    /// together so every reader of "is a question waiting" reads all of them.
    ///
    /// - `provisioning`: requests to create an agent. A tool cannot provision
    ///   one -- that needs dc-core and a decision no model should make -- so
    ///   it records the ask and the harness acts on it after the turn, the
    ///   same way a wake works.
    /// - `installs`: tools a human asked for. A tool cannot install anything
    ///   -- that runs mise outside landlock as the harness uid -- so it
    ///   records the ask and the harness acts on it after the turn.
    /// - `edits`: changes an agent asked to make to its own definition.
    ///   `edit_agent` records the ask, the harness puts it to the person and
    ///   writes it on a yes.
    pub questions: vilago_core::Questions,
    /// **The harness home.** `install_tool` needs it to ask how much room is
    /// left where mise would put things, which is a question with a different
    /// answer every time and so cannot be precomputed into this struct.
    ///
    /// It is the harness's own directory, not anything an agent reaches: these
    /// handlers run in the harness process, which is already why `memory`,
    /// `tasks` and `provisioning` are open against it.
    pub home: PathBuf,
    /// **The `mise` binary `install_tool` runs**, found on the harness's
    /// `PATH` when the context is built, or `None` when there is none. A
    /// field, not a lookup inside the handler, so a test can give it a fake
    /// mise that names a backend the tool must refuse.
    pub mise: Option<PathBuf>,
    /// Files this turn asked the room to be given. **An agent does not send a
    /// message**: sending needs dc-core, which this crate deliberately cannot
    /// reach, so it records the ask and the harness acts on it after the turn
    /// -- the same split as `provisioning` and for the same reason.
    pub outbox: vilago_core::Outbox,
    /// **The schedules bound to a conversation, in one store per install.**
    ///
    /// Like the board: a schedule is created in a room and fires into it, so
    /// the store is not per-room — and unlike the board, the tools scope
    /// every read and delete to `ctx.conv` themselves. `OwnerOnly` gates who
    /// asks, never what is acted on: without that scope an owner asking their
    /// agent in one room could delete a schedule bound to another.
    pub schedules: vilago_core::Schedules,
    /// This conversation's timeline, so a task that moves is *also* recorded
    /// where the room can see it. The store stays authoritative; this entry is
    /// a reference, and it is what makes reading a room complete.
    pub timeline: Timeline,
    /// Who exists. Resolving an addressee needs agents this room may not
    /// contain -- that is the cross-chat property, not an oversight.
    pub humans: Humans,
    /// **What each agent is FOR**, by instance key, for `who_can_take_work`.
    ///
    /// Carried rather than read in the handler, for the reason `providers` is:
    /// a handler is a plain `fn` with no state, and reading every instance's
    /// `definition.toml` is the harness's job. An agent missing from this map
    /// has no definition or no role line, and is listed by name alone.
    pub roles: std::collections::BTreeMap<String, String>,
    /// **Which conversations this agent is in**, resolved once per turn.
    ///
    /// The answer to one question -- *is this agent in that conversation?* --
    /// which [`vilago_core::may_see`] asks of a row's origin and the file and
    /// timeline rules ask of the turn's own. Computed by the HARNESS, because
    /// membership is a dc-core question and this crate has no dc-core: see
    /// `send_file`'s own note that "sending needs dc-core, which this crate
    /// cannot reach".
    ///
    /// **A snapshot.** An agent removed from a room mid-turn keeps that room
    /// until the turn ends -- at most the work phase's ceiling. Re-asking
    /// dc-core per tool call would put the lookup on the hot path to close a
    /// window a person has to act inside.
    pub member_of: std::collections::BTreeSet<ConvId>,
    /// **This install's envoys that are given no work here** (#971 dedicated
    /// envoys; deploy's review of #1160, I3): each whose group is another,
    /// or that has none yet, as the harness read who is in this
    /// conversation. `assign_task` refuses them. Empty in a one-to-one.
    pub envoys_kept_out: std::collections::BTreeSet<vilago_core::InstanceKey>,
    /// **The agent's other conversations and whether each may be read from
    /// here** (#296): what `search_room` with `room` resolves against. Empty for
    /// a turn the harness did not work it out for, which reads as "no other
    /// conversation", never as permission.
    pub others: Vec<OtherConv>,
    /// **This instance's own directory, and the only one it may touch.**
    ///
    /// One per instance, never one per human: the file tools resolve every path
    /// inside it, so sharing a directory would let one agent read and overwrite
    /// another's work. The same reason the MCP sockets are one per instance --
    /// MEASURED there, a confined agent dialled a sibling's socket and ran an
    /// OwnerOnly tool against that instance's memory.
    ///
    /// Never the operator's source tree, and not reachable from it: the owner's
    /// instruction is that agents do not get the source, and the way to keep
    /// that true is that there is nowhere else for a path to land.
    pub workspace: PathBuf,
    /// **The image model, when one is configured.** `None` is an install that
    /// has not set `[images]`; the tool says so rather than being absent,
    /// because a tool that vanishes teaches an agent it does not exist.
    ///
    /// Carried rather than built in the handler because a handler is a plain
    /// `fn` with no state, and reading `config.toml` is the harness's job.
    ///
    /// **This field was first inserted above `member_of` and took its doc
    /// comment**, leaving that field undocumented and this one described by a
    /// paragraph about room membership. Caught in review; it is here now.
    pub images: Option<vilago_core::imagegen::Client>,
    /// **What `generate_image` says when `images` is `None`, when the harness
    /// knows why** (#504): the install's `[images]` is set but can't be used,
    /// or the install has a provider whose key would make pictures but no
    /// `[images]` borrowing it. `None` leaves the tool's general answer.
    ///
    /// Words rather than a reason code, so this crate stays unaware of
    /// config files: the harness, which read the config, says what to do.
    pub images_off: Option<String>,
    /// **Sync this person's calendars, as the harness** (#448): the app
    /// password is the harness's alone, so the harness runs vdirsyncer and
    /// the turn only asks. `None` where there is no harness to ask -- the MCP
    /// server and tests -- and `sync_calendar` then says it cannot.
    pub calendar_sync: Option<CalendarSync>,
    /// **Read this person's calendar as last synced, as the harness**
    /// (#853): `khal list` over their calendar folder, confined, with no
    /// network and no sync, so a call can ask it mid-sentence. `None` where
    /// there is no harness, and `read_calendar` then says it cannot.
    pub calendar_read: Option<CalendarRead>,
    /// **Look up a calendar write on Google before the person is asked**
    /// (#447): the calendar by its name and, for an edit or delete, the event
    /// itself, so the question shows what the person has and a write that
    /// could not be carried out is never asked. The harness's, for the same
    /// reason `calendar_sync` is; `None` where there is no harness, and
    /// `write_calendar_event` then says it cannot.
    pub calendar_prepare: Option<CalendarPrepare>,
    /// **Ready a mail for the person's question** (#471): the harness fills
    /// in their own address as its From, and refuses one that cannot be sent
    /// (Gmail & Gcal not set up). `None` where there is no harness, and
    /// `send_mail` then says it cannot.
    pub mail_prepare: Option<MailPrepare>,
    /// **Look a Bluesky write up before the person is asked** (#892 PR 3a):
    /// whose account, the facets, the posts it names, a DM's recipient --
    /// with the session the harness keeps. `None` where there is no harness,
    /// and the Bluesky write tools then say they cannot.
    pub bluesky_prepare: Option<BlueskyPrepare>,
    /// **Search and read this person's Gmail, as the harness** (#449): one
    /// mxr daemon holds every person's account and no turn can reach it, so
    /// the harness asks it for this person's account only. `None` where there
    /// is no harness, and `search_mail` and `read_mail` then say they cannot.
    pub mail_read: Option<MailRead>,
    /// **What masks every tool's result and refusal** (Ponto step 8d): when
    /// set, its forms of a key are replaced by the placeholder. **Unused
    /// since #1947**: the harness sets none, as no connection's key is handed
    /// to an agent, so there is nothing to mask. A test's own may.
    pub masked: Option<Masks>,
    /// **Call a connection's API, as the harness** (Ponto step 7): the turn's
    /// own grant, the key put on by the proxy. `None` where there is no
    /// harness, and `call_api` then says it can't reach a connection.
    pub call_api: Option<CallApiRun>,
    /// **Report a bug in vilago itself, as the harness** (#2078): the repo,
    /// the footer, the filter, the limit, the card or the link. `None` where
    /// there is no harness, and `report_bug` then says it can't.
    pub report_bug: Option<ReportBugRun>,
    /// **The person's rows as their seat card has them** (#2080; j2 on
    /// #2096): `person_tasks {tag}` reads What's left over these, so it says
    /// what the Board says, and never has a row from a chat they aren't in.
    /// Set by the harness in an agent's one-to-one with its person; `None`
    /// elsewhere, and What's left then says it can't be read.
    pub seat_rows: Option<SeatRowsFn>,
    /// **Sign vilago's service list, as the harness** (#2074 PR 3): the
    /// checks, the card, the signature. `None` where there is no harness, and
    /// `sign_service_list` then says it can't.
    pub sign_list: Option<SignListRun>,
    /// **Sign a file with the turn's person's own key, as the harness**
    /// (#2112 PR C): keeping it, the card, the signature. `None` where there
    /// is no harness, and `sign` then says it can't.
    pub sign_file: Option<SignFileRun>,
    /// **The public keys of the people on this install**, now and before
    /// (#2112 PR C), for `verify_signature`. `None` where there is no
    /// harness: then only an `allowed_signers` file is checked against.
    pub known_keys: Option<KnownKeysFn>,
    /// **An OpenPGP signature checked against the keys this install's agents
    /// know from their chats** (#2112 PR D): a Delta Chat key's. `None`
    /// where there is no harness, and `verify_signature` then says so.
    pub check_openpgp: Option<OpenPgpCheckFn>,
    /// **Setup's job, as the harness** (#1808): reading the pasted site's
    /// pages, and taking its one outcome. `Some` only on a `connect` turn,
    /// whose tools are [`Registry::connect_job`]'s: `read_page` refuses
    /// without it, and `draft_connection` drafts as it does in chat.
    pub connect: Option<ConnectRun>,
    /// **A quiet job's run** (#1933): `Some` only on that run's own turn,
    /// whose tools are [`Registry::quiet_run`]'s. `job_speaks` keeps its one
    /// line here and refuses without it; [`QUIET_REFUSES`] are refused with
    /// it, and [`QUIET_AFTER_NEWS`] until the line is news.
    pub quiet: Option<std::sync::Arc<QuietRun>>,
    /// **Whether its person's mail is set up** (#1933, step 4): a job woken
    /// by mail can be woken only then, so `schedule_job` refuses `on_mail`
    /// without it.
    pub mail_linked: bool,
    /// **The call's jottings** (#1882): `Some` only on a call, whose tools
    /// are [`Registry::call_job`]'s. `jot` refuses without it.
    pub call: Option<std::sync::Arc<CallJots>>,
    /// **What a command is given, set up for the call that runs one**
    /// (#1526): its environment behind the proxy, the proxy's grant for it,
    /// the wall and the SSH broker. Asked only by a call that starts a
    /// process -- `run`, `chrome_start` -- through
    /// [`ToolCtx::for_a_command`], so `remember` or `read_file` registers no
    /// grant, writes no AWS profile and starts no broker. `None` where there
    /// is no harness: [`ToolCtx::environment`] and the rest are used as set.
    pub commands: Option<CommandsFn>,
    /// **Run a connection's adopted tool, as the harness** (Ponto step 9b):
    /// its gate, then its server, through the way out. `None` where there is
    /// no harness, and an adopted tool then says it can't be reached.
    pub adopted: Option<AdoptedRun>,
    /// **The gate this turn's browser puts a press that would pay to**
    /// (#2040): the harness's, which holds it for its person's yes. `None`
    /// where there is no harness, and a Chrome then holds nothing.
    pub pay: Option<PayHook>,
    /// **Read this person's Bluesky, as the harness** (#892 PR 2): with the
    /// session it keeps for them from their app password, which no turn
    /// sees. `None` where there is no harness, and `bluesky_read` and
    /// `bluesky_messages` then say they cannot.
    pub bluesky_read: Option<BlueskyRead>,
    /// **Log in to a website with this person's kept login** (#1110 LLD
    /// §4.5), as the harness. `None` where there is no harness, and
    /// `site_login` then says it can't.
    pub site_login: Option<SiteLogin>,
    /// **A routed turn's way to the harness's shims** (#1205): what its `run`
    /// is granted and told, so agent-browser's `chrome` and `mxr` ask this
    /// turn's shim endpoint. `None` on a spawned turn, whose CLI has its own,
    /// and wherever a routed turn gets none.
    pub run_shims: Option<RunShims>,
    /// **The wall round this turn's commands** (Ponto step 16b): a network
    /// namespace of their own, whose only way out is the proxy. `None` where
    /// the harness puts none up: no proxy for this turn, or none allowed here.
    pub wall: Option<Wall>,
    /// **This grant's own paths** (#1526 P1 (b)), which `run` may read and
    /// whose sockets it may dial: each part's of the grant, such as its SSH
    /// directory (Ponto step 17a) -- its broker's socket, config, public
    /// halves and pins. Empty where the grant has none.
    pub grant_paths: Vec<PathBuf>,
    /// **This turn's own folder, when its agent's person didn't ask for it**
    /// (#1168): see [`OwnFolder`]. Made once per turn by the harness, which
    /// shares it with every call's context; `None` on the person's own turns,
    /// on an envoy's, and where there is no harness.
    pub own: Option<std::sync::Arc<OwnFolder>>,
    /// **The turn's stop** (#1296; #1522 B23), where it has one: a command
    /// `run` is running, or waiting to run, ends with it.
    pub stop: Option<vilago_core::stop::Stop>,
    /// **How many generations this TURN has already paid for**, shared across
    /// every tool call in it.
    ///
    /// An `Arc` because `CtxFn` builds a fresh `ToolCtx` per call: a counter
    /// held by value would reset on each one and bound nothing. The harness
    /// makes one per turn and the closure captures it.
    ///
    /// Without this the only ceiling was per call, so `TOOL_BUDGET` of 50
    /// times `MAX_VARIANTS` of 4 is **200 paid generations from one message**.
    /// Raised in review.
    pub images_made: std::sync::Arc<std::sync::atomic::AtomicU32>,
    /// **This ROOM's folder**, shared with the other agents in it.
    ///
    /// `docs/` for artifacts the room should read, `src/` for repositories --
    /// which live in the conversation's folder by decision, one clone per room,
    /// exchanged through the remote rather than by two agents editing one tree
    /// (`docs/feature-map.md` §2) -- and `tmp/<agent>/` for scratch.
    ///
    /// Keyed by conversation, so an agent in two rooms sees two folders and
    /// reaches neither from the other. The grant follows the TURN, which is
    /// what makes joining and leaving a room need no mechanism at all.
    pub room: PathBuf,
    /// **Keeps a non-member's inbox open while `room` is its `/proc/self/fd`
    /// path** ([`TurnFolder`], #570). `None` for a member, whose `room` is the
    /// room's folder by name.
    pub room_pin: Option<std::sync::Arc<vilago_core::atomic::Dir>>,
    /// **Toolchain directories `run` may reach**, from `config.toml`. Empty is
    /// the ordinary case: `/usr` is granted already, so anything the
    /// distribution ships needs no entry here.
    pub toolchains: Vec<PathBuf>,
    /// **This agent's person's data directories, which `run` may write**:
    /// their `capabilities/mail` and `capabilities/calendar` (#444). The same
    /// list the harness grants a spawned agent's own sandbox, so a routed
    /// agent's commands reach the calendar a spawned agent's do. Never another
    /// person's: the harness fills it from the turn's person.
    pub person_dirs: Vec<PathBuf>,
    /// **This agent's person's share folder** (#627), `h/<person>/share/`:
    /// every one of that person's agents reads and writes it, and the person
    /// may sync it to their own devices. `Some` only in a turn in the agent's
    /// one-to-one with its own person; `None` in a group, in a one-to-one with
    /// anybody else, and where there is no harness. The file tools reach it
    /// with `share: true` ([`folder`]), and `run` is granted it when it is
    /// `Some`.
    pub share: Option<PathBuf>,
    /// **What this agent's definition lets it call.**
    ///
    /// On the CONTEXT rather than on the registry, because the registry is
    /// per-phase and shared while this is per-instance. Checked in
    /// [`Registry::call`], which is where both transports arrive: a check in
    /// the MCP layer would be bypassed by every routed agent -- no MCP, no gate
    /// (`docs/architecture.md` §4).
    pub grant: vilago_core::Grant,
    /// **What the harness puts into a command's environment**, name and value.
    ///
    /// Credentials and identity, resolved per instance by the harness. Through
    /// the environment because that is where `git` and `gh` read them, and
    /// because `run` clears the environment, so nothing arrives by accident.
    ///
    /// Opaque on purpose: this crate knows nothing about GitHub or git. Who
    /// gets which credential is the harness's question, and a second kind of
    /// credential should not need a change here.
    ///
    /// **An agent with `run` can read every one of these**, and use them for
    /// anything, whatever tools its definition granted -- a command refused
    /// `gh` by the registry reaches the same endpoint with `curl`. So this is
    /// not a boundary and is not described as one. The boundaries are that an
    /// agent without `run` never gets a process to read them from, and whatever
    /// the credential itself permits.
    pub environment: Vec<(String, String)>,
    /// **What lives exactly as long as this context** (Ponto step 3): the
    /// proxy's grant for [`ToolCtx::environment`], revoked when the context
    /// is dropped. So a turn's proxy credentials that a command saw are no
    /// use once its call has ended. Opaque here for the same reason
    /// `environment` is.
    pub keep: Vec<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
}

/// The room's folder: what a conversation has produced, shared by its agents.
///
/// **One per conversation, group and one-to-one alike.** A direct chat has a
/// `ConvId` like any other and the harness runs one code path for both, so this
/// needs no special case -- see ADR 0006.
///
/// Created on demand. A room acquires a folder the first time somebody writes
/// to it, so a room that never shares anything costs nothing.
pub fn room_dir(home: &Path, conv: &ConvId) -> Result<PathBuf> {
    let d = home.join("shared").join(conv.slug());
    // `shared/` is the harness's alone, so the room's own folder is made by
    // path; everything in it is the members' to write.
    std::fs::create_dir_all(&d).with_context(|| format!("making {}", d.display()))?;
    let room = vilago_core::atomic::Dir::open_nofollow(&d)
        .with_context(|| format!("opening {}", d.display()))?;
    // The three the layout names. `tmp` is partitioned per agent by `in_room`,
    // because scratch is where stomping actually happens. `inbox` is the
    // fourth -- see `inbox_dir`, and note that it is created here so a member
    // can stage work into it before the agent it belongs to has ever run.
    // **Through the room's handle, each as a folder of its own** (the link
    // sweep's L1): a file, a FIFO or a link a member's shell planted at the
    // name is moved aside as itself, never followed, so it can't stop every
    // turn in the room.
    for sub in ["docs", "src", "tmp", "inbox"] {
        folder_or_aside(&room, sub, &d.display())
            .with_context(|| format!("making {}", d.join(sub).display()))?;
    }
    Ok(d)
}

/// **`name` in `dir` as a folder of its own** (deploy's review of #1220; the
/// link sweep's L1): made if missing, and anything else at the name moved
/// aside, as itself, to `.<name>.not-a-folder-<stamp>` beside it (one dot,
/// for a name that has one already: `.tmp.not-a-folder-<stamp>`), said on
/// stderr for `who`. Nothing is followed, and nothing is deleted.
fn folder_or_aside(
    dir: &vilago_core::atomic::Dir,
    name: &str,
    who: &dyn std::fmt::Display,
) -> std::io::Result<vilago_core::atomic::Dir> {
    let stamp = vilago_core::now();
    let dotted = if name.starts_with('.') {
        name.to_string()
    } else {
        format!(".{name}")
    };
    let mut tries = 0u32;
    // A name an earlier move took gets another (deploy's review of #1221): the
    // rename never replaces what is there.
    let (folder, moved) = loop {
        let aside = match tries {
            0 => format!("{dotted}.not-a-folder-{stamp}"),
            n => format!(
                "{dotted}.not-a-folder-{stamp}-{n}{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.subsec_nanos())
            ),
        };
        match dir.folder_here(name, &aside) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 3 => tries += 1,
            r => break r?,
        }
    };
    if let Some(a) = moved {
        eprintln!("vilago: {who}: {name} wasn't a folder: it was moved aside, as itself, to {a}");
    }
    Ok(folder)
}

/// **Where a turn's room tools point when its room has no folder** (the
/// link sweep's L2): `shared/.unavailable`, which no room's folder can be --
/// a slug never starts with `.` ([`ConvId::slug`]) -- and which nothing
/// makes, so `in_room` refuses it and `run` and the copy decline. It was
/// `shared/unavailable`, a valid group's slug, which `run` and the copy made:
/// one read-write folder for every broken room's agents.
pub fn no_room_folder(home: &Path) -> PathBuf {
    home.join("shared").join(".unavailable")
}

/// **One agent's corner of a room it is not in.**
///
/// An agent can be given work in a room it is not a member of -- that is the
/// point of the task store being separate from any one timeline -- and it then
/// needs somewhere to read its inputs and leave its output. The whole room
/// folder is the wrong answer: `run` puts a shell at that root, and `in_room`
/// already records that the per-agent `tmp/` partition was unenforceable for
/// exactly that reason, so the grant would be read-write over everything every
/// member has written.
///
/// So: one directory, inside the room's folder. **Every member can see every
/// inbox and each non-member sees only its own**, which is what makes the
/// handoff work in both directions with nothing else built -- whoever asked
/// for the work stages the inputs by writing into it, and collects the output
/// by reading it.
///
/// Hyphenated rather than nested, because `InstanceKey`'s `Display` is
/// `human/agent` and that slash cannot be one path segment; keyed by instance
/// rather than by agent because two people may each have a `scout`.
///
/// **Its name, for a person or a test to read** -- made and checked through
/// [`open_inbox`], so a link on the way is refused. Anything that grants it or
/// writes into it uses the handle [`open_inbox`] returns instead (#570).
pub fn inbox_dir(home: &Path, conv: &ConvId, key: &InstanceKey) -> Result<PathBuf> {
    open_inbox(home, conv, key)?;
    Ok(room_dir(home, conv)?
        .join("inbox")
        .join(format!("{}-{}", key.human.0, key.agent.0)))
}

/// **A non-member's inbox, opened one directory at a time without following
/// a link** (#570).
///
/// The inbox is inside the room's folder, which every member can write, so a
/// member's shell can replace `inbox`, or `inbox/<human>-<agent>`, with a link
/// to a directory it chooses. Resolved by name, everything that used the
/// inbox -- the non-member's Landlock grant, its file tools, `run`, and the
/// harness's own writes into it -- then went there. So it is opened from the
/// room's folder, which only the harness can replace, with each step refusing
/// a link ([`Dir::open_dir`]). Callers keep the handle for as long as they use
/// the inbox, and reach it through [`Dir::fd_path`]: a link planted after this
/// returns changes nothing.
///
/// [`Dir::open_dir`]: vilago_core::atomic::Dir::open_dir
/// [`Dir::fd_path`]: vilago_core::atomic::Dir::fd_path
pub fn open_inbox(
    home: &Path,
    conv: &ConvId,
    key: &InstanceKey,
) -> Result<std::sync::Arc<vilago_core::atomic::Dir>> {
    let room = room_dir(home, conv)?;
    let name = format!("{}-{}", key.human.0, key.agent.0);
    let d = vilago_core::atomic::Dir::open_nofollow(&room)
        .with_context(|| format!("opening {}", room.display()))?
        .open_dir("inbox")
        .with_context(|| {
            format!(
                "{}/inbox is not a plain directory -- a link there is refused",
                room.display()
            )
        })?
        .open_dir(&name)
        .with_context(|| {
            format!(
                "{}/inbox/{name} is not a plain directory -- a link there is refused",
                room.display()
            )
        })?;
    Ok(std::sync::Arc::new(d))
}

/// **The folder a turn works in, and what keeps it pinned** (#570): for a
/// member the room's folder by name, which only the harness can replace; for
/// a non-member its inbox as [`open_inbox`] opens it, `path` being the handle's
/// `/proc/self/fd` path and `pin` the handle, which must outlive every use of
/// `path`.
pub struct TurnFolder {
    pub path: PathBuf,
    pub pin: Option<std::sync::Arc<vilago_core::atomic::Dir>>,
}

/// **The folder a turn in `conv` works in**: the room's folder if the agent is
/// in the room, and otherwise its own inbox in that room ([`inbox_dir`]).
///
/// One function because two grants are made from it and they must agree:
/// `ToolCtx::room`, which `run` and the file tools reach, and the landlock rule
/// a spawned CLI is confined with, which its own Bash reaches. When the inbox
/// was added only the first changed, so a spawned agent working a row in a
/// room it is not in could still read and write every member's files from its
/// shell.
pub fn turn_folder(
    home: &Path,
    conv: &ConvId,
    key: &InstanceKey,
    member: bool,
) -> Result<TurnFolder> {
    if member {
        Ok(TurnFolder {
            path: room_dir(home, conv)?,
            pin: None,
        })
    } else {
        let pin = open_inbox(home, conv, key)?;
        Ok(TurnFolder {
            path: pin.fd_path(),
            pin: Some(pin),
        })
    }
}

/// The PATH a harness-run command gets: each toolchain's `bin`, then the system.
///
/// Prepended, so a configured toolchain wins over a same-named binary in
/// `/usr/bin`. That is the point of naming one -- an operator who lists a Go
/// 1.27 root means that Go, not whatever the distribution ships.
///
/// `bin` under the root when it exists, the root itself otherwise, so both
/// shapes work: a toolchain root (`.../go/1.27.1`, holding `bin/` and `lib/`)
/// and a bare directory of executables.
pub fn toolchain_path(dirs: &[PathBuf]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for d in dirs {
        let bin = d.join("bin");
        let use_it = if bin.is_dir() { bin } else { d.clone() };
        parts.push(use_it.to_string_lossy().into_owned());
    }
    parts.push("/usr/bin".into());
    parts.push("/bin".into());
    parts.join(":")
}

/// Grant each toolchain read-only.
///
/// The ROOT rather than just `bin`, because a compiler finds its own `lib`,
/// `src` and `pkg` beside the executable -- which is how `go` locates GOROOT
/// and `rustc` its sysroot without being told. Granting `bin` alone produces a
/// binary that starts and then cannot find its standard library.
///
/// Existence-guarded, like the `/dev` nodes: an unguarded Landlock rule on a
/// missing path is a hard error at spawn, and every turn would die with a
/// message about a directory. A path that is missing because it was mistyped
/// is refused earlier, when the configuration is validated.
/// **A person's capabilities config**: `<home>/h/<person>/capabilities/config`,
/// where their connections and an agent's drafts are kept, which no turn is
/// granted (#455). The harness's `Config::capabilities_config_dir`;
/// `ponto_setup`'s tests hold the two to one directory.
pub fn capabilities_config(home: &Path, human: &vilago_core::HumanId) -> PathBuf {
    home.join("h")
        .join(&human.0)
        .join("capabilities")
        .join("config")
}

/// **Where the proxy's CA and trust bundle are** (Ponto step 3): granted
/// read-only to every sandbox that can reach the network, whenever the
/// harness has made it. Only certificates are in it: the CA's key is with the
/// harness's secrets, never here.
pub fn proxy_trust_dir(home: &Path) -> PathBuf {
    home.join("proxy").join("trust")
}

/// **The proxy's own folder** (#1970; j2's review of #1977): a held
/// change's body over 1 MiB, while it waits for its yes. The confined proxy
/// may write here and nowhere else, and no turn's sandbox grants it: unlike
/// [`proxy_trust_dir`], it's never handed to a turn.
pub fn proxy_spill_dir(home: &Path) -> PathBuf {
    home.join("proxy").join("spill")
}

/// **The host's resolvers' sockets**, granted where they're there: on a
/// systemd-resolved box `/etc/resolv.conf` points into `/run/systemd/resolve`,
/// and nss-resolve talks to a unix socket there. **Never behind the wall**
/// (Ponto step 16b): a name asked of them would leave by them.
pub const RESOLVERS: [&str; 3] = ["/run/systemd/resolve", "/run/nscd", "/run/resolvconf"];

pub fn grant_toolchains(
    mut sb: vilago_sandbox::Sandbox,
    dirs: &[PathBuf],
) -> vilago_sandbox::Sandbox {
    for d in dirs {
        if d.is_dir() {
            sb = sb.ro(d);
        }
    }
    sb
}

/// Who said a timeline line, for showing it: the person or agent holding
/// the key it was signed with (#655), or, for a key nobody here has, its
/// address marked as such. A line written before lines kept a key is named by
/// its recorded address. Never for deciding.
fn named(addr: &str, key: Option<&str>, humans: &Humans) -> String {
    if let Some(k) = key {
        if let Some(h) = humans.human_by_key(Some(k)) {
            return h.display.clone();
        }
        if let Some(i) = humans.instance_by_key(Some(k)) {
            return i.key().agent.0;
        }
        return format!("{addr} (not a known key)");
    }
    if let Some(h) = humans.person_by_recorded_address(addr) {
        return h.display.clone();
    }
    if let Some(i) = humans.instance_by_recorded_address(addr) {
        return i.key().agent.0;
    }
    addr.to_string()
}

/// Roughly how long ago, for a model reading a list.
///
/// **Relative, not a timestamp.** A turn has no reliable sense of now, and an
/// absolute time invites a model to compute an interval it will get wrong.
fn ago(at: u64) -> String {
    let secs = vilago_core::now().saturating_sub(at);
    match secs {
        0..=90 => "just now".into(),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86_400),
    }
}

/// **The device nodes an agent's commands need**, granted **individually
/// rather than as the `/dev` tree** -- `run`'s and a spawned CLI's alike
/// (#1525; it was in `vilago::turn`, and `run` had a copy). `/dev/shm` is a
/// world-writable tmpfs, so `.rw("/dev")` is the landlock spike's own `/tmp`
/// finding one directory over: MEASURED, agent A wrote `/dev/shm` and agent B
/// read it back. Granting them one at a time is what forced
/// [`vilago_sandbox`] to narrow a rule's rights on a non-directory -- the
/// kernel refuses directory rights on a device node with EINVAL.
pub const DEV_NODES: [&str; 8] = [
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
    "/dev/tty",
    "/dev/ptmx",
    "/dev/pts",
];

/// **The system's folders every agent command reads** (#1525), each only
/// where it is: `/lib64` isn't on every host -- arm64 has none -- and a rule
/// on a missing path fails the build, which failed every turn and every
/// `run` there.
pub const SYSTEM_DIRS: [&str; 3] = ["/usr", "/etc", "/lib64"];

/// **Which folders a turn's commands get** (#1525): one ladder, for `run`
/// and a spawned CLI. Each folder that's written is granted as it is, never
/// what a link there points to: a caller passes a handle's path
/// (`Dir::fd_path`, #570's pattern) where one could be swapped.
pub enum TurnFolders<'a> {
    /// Its person's own turn: the workspace and the room.
    Plain { ws: &'a Path, room: &'a Path },
    /// **A ring note's** (#1023): it writes only its ring folder, its
    /// TMPDIR in there too, so it neither plants files in the next full
    /// turn's nor reaches a socket a full turn left in it (deploy's review of
    /// #1113); the workspace and the room are read.
    Ring {
        ws: &'a Path,
        ring: &'a Path,
        room: &'a Path,
    },
    /// **A turn its person didn't ask for** (#1168): its own folder and the
    /// room; the workspace read, not written.
    Apart {
        ws: &'a Path,
        own: &'a Path,
        room: &'a Path,
    },
    /// **A turn in a group with a visitor** (#971 R3, F5): its own folder for
    /// that group, and the room; not the workspace every chat shares.
    Visiting { own: &'a Path, room: &'a Path },
    /// **A turn [`cut_down`]** (#1133): someone else's, in a chat that isn't
    /// its person's alone. Its own folder and the room, as [`Self::Apart`],
    /// and not the workspace, not even to read: it holds what the agent
    /// wrote in its person's other chats.
    Closed { own: &'a Path, room: &'a Path },
    /// **An envoy's** (#971 PR 3a, 3c): its notes for this chat, and the
    /// chat's own TMPDIR and HOME beside them; the room read. Not the chat's
    /// folder whole: its skills plugin sits there, read-only as an agent's
    /// is (#405; 3c's review, I1).
    Envoy {
        ws: &'a Path,
        tmp: &'a Path,
        home: &'a Path,
        room: &'a Path,
    },
}

/// **What every agent command's sandbox is granted** (#1525): `run`'s and a
/// spawned CLI's, which were two recipes that drifted. Each adds only its
/// own on top: `run` a routed turn's shims; the CLI its config, its tool
/// socket, its pointer folder, its binaries, its shims and skills.
pub struct TurnGrants<'a> {
    pub folders: TurnFolders<'a>,
    /// **`/proc` of its own and the machine's** (#971), rather than the
    /// whole of it, which shows every process's command line.
    pub own_proc: bool,
    /// **The network, unchecked**: Landlock's rights are port-scoped, not
    /// host-scoped, so they can't say "the model API and nothing else" -- a
    /// stated gap, architecture §6. Not a ring note's command (#1023).
    pub network: bool,
    /// **Behind the wall** (Ponto step 16b), where it's up.
    pub wall: Option<&'a Wall>,
    /// The host's resolvers: [`RESOLVERS`], but in a test.
    pub resolvers: &'a [&'a str],
    /// **The person's share folder, when the turn has it** (#627), and
    /// whether it writes it (`ToolCtx::writes_share`, #1168, #1515 S2).
    pub share: Option<(&'a Path, bool)>,
    /// **The person's data folders** (#444, #914), written, each where it is.
    pub person: &'a [PathBuf],
    /// **Its grant's own paths** (#1526 P1 (b)): read, and their sockets
    /// dialled -- its SSH broker's directory (Ponto step 17a) among them.
    pub grant_paths: &'a [PathBuf],
    /// **The proxy's CA and bundle** (Ponto step 3), where they were made.
    pub trust: Option<&'a Path>,
    /// The toolchains, each where it is.
    pub toolchains: &'a [PathBuf],
}

/// **An agent command's sandbox, from [`TurnGrants`]** (#1525): the one
/// recipe `run` and a spawned CLI share. System folders and device nodes
/// are granted where they are, and so is the room, whose fallback folder a
/// turn with no room has nobody makes.
pub fn turn_grants(sb: vilago_sandbox::Sandbox, g: TurnGrants<'_>) -> vilago_sandbox::Sandbox {
    let TurnGrants {
        folders,
        own_proc,
        network,
        wall,
        resolvers,
        share,
        person,
        grant_paths,
        trust,
        toolchains,
    } = g;
    // **The room only where it is** (#1525): a turn whose room has no folder
    // has the tools' fallback ([`no_room_folder`]), which nobody makes, and
    // a rule on it failed the build -- so `run` refused every command.
    let room_too = |sb: vilago_sandbox::Sandbox, room: &Path, writes: bool| match room.is_dir() {
        true if writes => sb.rw(room),
        true => sb.ro(room),
        false => sb,
    };
    let sb = match folders {
        TurnFolders::Plain { ws, room } => room_too(sb.rw(ws), room, true),
        TurnFolders::Ring { ws, ring, room } => room_too(sb.ro(ws).rw(ring), room, false),
        TurnFolders::Apart { ws, own, room } => room_too(sb.ro(ws).rw(own), room, true),
        TurnFolders::Visiting { own, room } => room_too(sb.rw(own), room, true),
        TurnFolders::Closed { own, room } => room_too(sb.rw(own), room, true),
        TurnFolders::Envoy {
            ws,
            tmp,
            home,
            room,
        } => room_too(sb.rw(ws).rw(tmp).rw(home), room, false),
    };
    let mut sb = where_they_are(sb, &SYSTEM_DIRS);
    // **The user's own services out of reach** (#1694, code review S16):
    // below Landlock ABI 9 a socket in `/run/user` is dialled whatever is
    // granted, `systemd --user`'s among them, so `/run/user` is empty to the
    // command, where this host allows a mount namespace of its own. Where it
    // doesn't, boot names the gap (`vilago_sandbox::unenforced`).
    sb = sb.hide(vilago_sandbox::hidden::RUN_USER);
    // **The whole process table, including every other agent's argv**,
    // where `/proc` isn't its own. Landlock has no PID namespace, so this
    // grant is `ps`-visible: every process's /proc/<pid>/cmdline is readable
    // by anything that can read /proc. MEASURED: this box mounts /proc with
    // no `hidepid`. No prompt is in an argv any more: codex reads its prompt
    // on stdin (#115), and claude reads its system prompt from a file in its
    // own agent dir (`--append-system-prompt-file`) and its messages on
    // stdin, so argv shows paths and session ids. n-way closed the same hole
    // with `--unshare-pid` and recorded why; Landlock cannot, and this grant
    // is what ADR 0006 specified.
    sb = if own_proc {
        sb.own_proc()
    } else {
        sb.ro("/proc")
    };
    if network {
        sb = sb.allow_network();
    }
    sb = behind_the_wall(sb, network, wall, resolvers);
    if let Some((s, writes)) = share {
        sb = if writes { sb.rw(s) } else { sb.ro(s) };
    }
    // Existence-guarded like the toolchains: one missing directory must not
    // stop every command.
    for d in person {
        if d.is_dir() {
            sb = sb.rw(d);
        }
    }
    for d in grant_paths {
        sb = sb.ro_with_sockets(d);
    }
    if let Some(t) = trust.filter(|t| t.is_dir()) {
        sb = sb.ro(t);
    }
    // Existence-guarded: `/dev/tty` is absent under systemd's
    // `PrivateDevices=yes` -- which is how this harness boots -- and an
    // unguarded grant there is a hard error at spawn.
    for p in DEV_NODES {
        if Path::new(p).exists() {
            sb = sb.rw(p);
        }
    }
    grant_toolchains(sb, toolchains)
}

/// **Each of `dirs`, read, where it is** (#1525).
fn where_they_are(mut sb: vilago_sandbox::Sandbox, dirs: &[&str]) -> vilago_sandbox::Sandbox {
    for d in dirs {
        if Path::new(d).exists() {
            sb = sb.ro(d);
        }
    }
    sb
}

/// **Behind the wall, where it's up** (Ponto step 16b): a network namespace
/// of its own, whose only way out is the proxy. **The host's resolvers only
/// where it isn't**, and only with the network: a name asked of the host's
/// would leave by it, and the proxy resolves every host itself. DNS is
/// host-dependent: on a systemd-resolved box /etc/resolv.conf points into
/// /run/systemd/resolve AND nss-resolve talks to a unix socket there, which
/// FS_RESOLVE_UNIX blocks; missing it surfaces as EAI_AGAIN, which reads as a
/// network fault rather than a sandbox one.
pub fn behind_the_wall(
    mut sb: vilago_sandbox::Sandbox,
    network: bool,
    wall: Option<&Wall>,
    resolvers: &[&str],
) -> vilago_sandbox::Sandbox {
    if let Some(w) = wall {
        sb = sb.own_network(w.port, w.serve.clone());
    }
    for p in resolvers {
        if network && wall.is_none() && Path::new(p).exists() {
            sb = sb.ro_with_sockets(p);
        }
    }
    sb
}

/// **What `run`'s command is granted** (#1525: [`turn_grants`], and a
/// routed turn's shims). `ring`, a ring note's folder, and `own`, a turn
/// for another's, are their handles' paths.
///
/// **Tighter than the agent sandbox**, which also grants the config directory,
/// the MCP socket and the vilago binary -- a command needs none of those. The
/// writable grants are the caller's own workspace and this room's folder,
/// which is what makes `run` and the file tools see the same world, and the
/// person's data directories (`person`), which a spawned agent's sandbox
/// grants too. n-way
/// learned that one the expensive way (its #753, "reach-equality"): a jail that
/// could not see the shared folder left an agent able to read a file through
/// one tool and unable to open it through another.
///
/// **This does not partition `tmp/` the way [`in_room`] does.** Once a caller
/// has a shell inside the room folder it can write any path under it, so the
/// per-agent scratch directory is a convention from here on and Landlock is the
/// only boundary left. That is a property of giving out a shell, not a hole in
/// this function.
///
/// The `/dev` nodes and the resolver paths are existence-guarded for the same
/// reason they are in the agent sandbox: `/dev/tty` is absent under systemd's
/// `PrivateDevices=yes`, and an unguarded grant is a hard error at spawn.
#[allow(clippy::too_many_arguments)]
fn run_grants(
    ws: &Path,
    room: &Path,
    share: Option<(&Path, bool)>,
    tools: &[PathBuf],
    person: &[PathBuf],
    ring: Option<&Path>,
    own: Option<&Path>,
    closed: bool,
    shims: Option<&RunShims>,
    trust: Option<&Path>,
    wall: Option<&Wall>,
    grant_paths: &[PathBuf],
) -> vilago_sandbox::Sandbox {
    // **A ring note's command is off the network** (#1023), with no
    // resolver, no SSH and no proxy CA.
    let reduced = ring.is_some();
    let folders = match (ring, own) {
        (Some(ring), _) => TurnFolders::Ring { ws, ring, room },
        // **A turn cut down** (#1133): not the workspace.
        (None, Some(own)) if closed => TurnFolders::Closed { own, room },
        (None, Some(own)) => TurnFolders::Apart { ws, own, room },
        (None, None) => TurnFolders::Plain { ws, room },
    };
    let mut sb = turn_grants(
        vilago_sandbox::Sandbox::new(),
        TurnGrants {
            folders,
            own_proc: false,
            network: !reduced,
            wall,
            resolvers: &RESOLVERS,
            share,
            person,
            grant_paths: if reduced { &[] } else { grant_paths },
            trust: trust.filter(|_| !reduced),
            toolchains: tools,
        },
    );
    // **A routed turn's shims** (#1205): the instance's socket folder with
    // its sockets, and read-only this turn's own pointer folder, the shims and
    // the harness's binary's folder. No other turn's pointer folder: a
    // program this command leaves running keeps this domain.
    if let Some(s) = shims {
        for d in &s.sockets {
            sb = sb.ro_with_sockets(d);
        }
        for d in &s.read {
            sb = sb.ro(d);
        }
    }
    sb
}

/// [`run_grants`], built.
#[allow(clippy::too_many_arguments)]
fn run_sandbox(
    ws: &Path,
    room: &Path,
    share: Option<(&Path, bool)>,
    tools: &[PathBuf],
    person: &[PathBuf],
    ring: Option<&Path>,
    own: Option<&Path>,
    closed: bool,
    shims: Option<&RunShims>,
    trust: Option<&Path>,
    wall: Option<&Wall>,
    grant_paths: &[PathBuf],
) -> Result<vilago_sandbox::BuiltSandbox> {
    run_grants(
        ws,
        room,
        share,
        tools,
        person,
        ring,
        own,
        closed,
        shims,
        trust,
        wall,
        grant_paths,
    )
    .build()
}

/// **How many commands may run at once, across every agent and every room
/// of an install: one.**
///
/// The per-turn tool budget bounds one turn; it does not bound four agents
/// starting a build in the same round, which is exactly the shape a chorus
/// makes. n-way bounds the same thing at 2 and says why: a sandboxed build is
/// heavy on top of a resident runner. Waiting rather than refusing -- a
/// command that waits is slower, and one that is refused is one the model
/// tries again.
///
/// **Counted per home**, the install's: in production that's every agent's,
/// and tests, many homes in one process, don't queue behind each other.
pub(crate) const RUN_SLOTS: usize = 1;

type Slots = std::sync::Arc<(std::sync::Mutex<usize>, std::sync::Condvar)>;

/// **One of a home's [`RUN_SLOTS`]**, given back when it drops.
pub(crate) struct RunSlot(Slots);

impl Drop for RunSlot {
    fn drop(&mut self) {
        let (busy, freed) = &*self.0;
        *busy.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        freed.notify_one();
    }
}

/// **What tool calls keep per install** (#1661, step 8 in #1673), in the
/// install's registry where each was a static, each by the same key: what
/// [`live_visitors`] read of `state.json`, by its path in the home, and the
/// home's [`RUN_SLOTS`].
#[derive(Default)]
struct Calls {
    visitors: vilago_core::parsed::ByFile<(std::collections::BTreeSet<String>, bool)>,
    run_slots: std::sync::Mutex<std::collections::HashMap<PathBuf, Slots>>,
}

fn calls(home: &Path) -> &'static Calls {
    vilago_core::install::Install::of(home).get::<Calls>()
}

fn run_slots(home: &Path) -> Slots {
    calls(home)
        .run_slots
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(home.to_path_buf())
        .or_default()
        .clone()
}

/// **A slot of `home`'s, waited for until `until` at the latest, or `None`**
/// (#1522 B23): the wait is part of the command's own ceiling, and ends at
/// its turn's stop. It used to be one lock outside both, so a `git push`
/// queued behind a 600 s build ran after its turn was over.
fn run_slot(home: &Path, until: std::time::Instant, stopped: &dyn Fn() -> bool) -> Option<RunSlot> {
    let slots = run_slots(home);
    let (busy, freed) = &*slots;
    let mut n = busy.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if stopped() {
            return None;
        }
        if *n < RUN_SLOTS {
            *n += 1;
            drop(n);
            return Some(RunSlot(slots.clone()));
        }
        let now = std::time::Instant::now();
        if now >= until {
            return None;
        }
        // **Woken to look at the stop**, which nothing signals here.
        let wait = (until - now).min(std::time::Duration::from_millis(100));
        n = freed
            .wait_timeout(n, wait)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

/// **The most output a command may return, before the marker: this many
/// bytes from its start and [`RUN_TAIL`] from its end.** A turn has a token
/// budget and a build prints megabytes; together they are [`MAX_READ`],
/// because both answer "how much may one tool call put into a prompt".
///
/// **Most of what is shown is the END** (#542): a compiler prints its errors
/// last, and pi keeps a shell's last lines for that reason. The start is kept
/// too, for what a command says about itself first.
const RUN_HEAD: usize = 2_000;
const RUN_TAIL: usize = 18_000;

/// **The whole output is kept in a file the agent can read**, up to this many
/// bytes (#542): `.tmp/run-<unix>-<n>.log`, removed after [`RUN_LOG_AGE`].
const RUN_LOG_CAP: u64 = 8 * 1024 * 1024;
const RUN_LOG_AGE: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// **Where a command's whole output is kept** (#542): created in the agent's
/// `.tmp` through a handle opened `O_NOFOLLOW`, as a new file only. The agent
/// can write `.tmp` and the name is predictable, so a link planted at either
/// would otherwise redirect this unconfined write (#457's shape; `deploy`'s
/// review of the design). Opening it also removes this directory's logs older
/// than [`RUN_LOG_AGE`], never following one.
///
/// **Through `held`, the `.tmp` as the turn made it**, when it has one
/// (deploy's review of #1220): a ring note's `ring` flipped to a link meanwhile
/// then reaches nothing.
fn open_run_log(
    tmp: &Path,
    held: Option<vilago_core::atomic::Dir>,
) -> std::io::Result<(vilago_core::atomic::Dir, String, std::fs::File)> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = match held {
        Some(d) => d,
        None => vilago_core::atomic::Dir::open_nofollow(tmp)?,
    };
    let _ = dir.remove_older_than("run-", ".log", RUN_LOG_AGE);
    let name = format!(
        "run-{}-{}.log",
        vilago_core::now(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let file = dir.create_new(&name, 0o600)?;
    Ok((dir, name, file))
}

/// **What `run` shows of a command's output** (#542): all of it when it fits;
/// otherwise its start and its end, each cut at a line, and between them how
/// much is not shown and where all of it is. A log that was not needed is
/// removed.
fn shown_output(
    ran: &vilago_core::child::Ran,
    log: &std::io::Result<(vilago_core::atomic::Dir, String)>,
    logs: &str,
) -> String {
    let (head, tail, total) = (&ran.stdout, &ran.stdout_tail, ran.stdout_len);
    if head.len() + tail.len() >= total {
        if let Ok((dir, name)) = log {
            let _ = dir.remove(name);
        }
        let mut all = head.clone();
        all.extend_from_slice(tail);
        return String::from_utf8_lossy(&all).into_owned();
    }
    let h_end = head
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(head.len(), |i| i + 1);
    let t_start = tail
        .iter()
        .position(|b| *b == b'\n')
        .map(|i| i + 1)
        .filter(|&i| i < tail.len())
        .unwrap_or(0);
    let (h, t) = (&head[..h_end], &tail[t_start..]);
    let hidden = total - h.len() - t.len();
    let read_it = "Read it with read_file offset/limit, or grep it with run.";
    let whole = match (log, &ran.copied) {
        (Ok((_, name)), Some(c)) if c.error.is_none() && !c.capped => {
            format!("Full output: {logs}/{name} ({total} bytes). {read_it}")
        }
        (Ok((_, name)), Some(c)) if c.error.is_none() => format!(
            "Full output: {logs}/{name}, its first {} of {total} bytes. {read_it}",
            c.bytes
        ),
        (Ok(_), Some(c)) => format!(
            "The full output was not kept: {}.",
            c.error.as_deref().unwrap_or("the copy failed")
        ),
        (Ok(_), None) => "The full output was not kept.".to_string(),
        (Err(e), _) => format!("The full output was not kept: {e}."),
    };
    format!(
        "{}\n[... {hidden} bytes not shown. {whole}]\n{}",
        String::from_utf8_lossy(h).trim_end_matches('\n'),
        String::from_utf8_lossy(t)
    )
}
const RUN_DEFAULT_SECS: u64 = 120;
/// **The longest `run` lets a command go**, in seconds. A runtime that waits
/// less for a tool call cuts it short (the harness's `TOOL_CALL_WAIT`).
pub const RUN_MAX_SECS: u64 = 600;

/// Resolve a caller's path inside the ROOM's folder, or refuse.
///
/// The same rules as [`under`] -- no absolute paths, no `..`, and the deepest
/// existing ancestor must still be inside after symlinks -- against a different
/// root. Shared read-write on purpose: it is the room's, and a repository two
/// people work in is the shape being copied. One agent can overwrite another's
/// file, which is the cost of that and is not the per-instance socket lesson:
/// a shared SOCKET directory leaked authority, and files do not carry a
/// requester.
///
/// **`tmp/` is the exception**, rewritten to `tmp/<agent>/` so scratch cannot
/// collide. An agent that wants privacy has its instance workspace, which no
/// other agent can reach at all.
pub fn in_room(room: &Path, _agent: &AgentId, rel: &str) -> Result<PathBuf> {
    // **`tmp/` means `tmp/`.**
    //
    // This used to rewrite any `tmp/...` to `tmp/<agent>/...`, so that scratch
    // was per agent "whether the caller said so or not" -- the stated reason
    // being that asking a weak model to remember a convention it cannot see the
    // effect of is how two agents end up writing one path.
    //
    // The rewrite WAS such a convention, and it cost a work turn.
    // MEASURED 2026-09-17 00:57: j1 wrote `tmp/j1euler6/transcript.sh`, was
    // told "wrote tmp/j1euler6/transcript.sh", and then could not find it --
    // `run` starts a shell at the room root and does no rewriting, so
    // `cd tmp/j1euler6` failed. The file was at `tmp/j1/j1euler6/`. The room's
    // scratch directory ended up half-partitioned, with `run`'s output at
    // `tmp/` and `write_file`'s under `tmp/<agent>/`, and nothing an agent
    // could read told it which.
    //
    // The partition was unenforceable from the moment `run` shipped: a shell
    // inside the room folder writes any path under it. Keeping a rewrite that
    // only one of the two tools applies buys nothing and guarantees they
    // disagree. Per-agent scratch is now a convention stated in the system
    // prompt, where an agent can see it.
    under(room, rel.trim().trim_start_matches("./"))
}

/// **Why nothing of the workspace goes in the room on this turn**, if it
/// doesn't (#1515 S3): a visitor is in the group and this isn't its envoy,
/// or it is a ring note's turn. The refusal for every name, so a caller that
/// would look there first -- `task_act`'s close (#1544) -- says nothing
/// that tells one name from another.
pub(crate) fn workspace_closed(ctx: &ToolCtx) -> Option<String> {
    let visitor = ctx.visitor_here() && !ctx.envoy();
    if !visitor && !ctx.reduced() && !ctx.cut_down() {
        return None;
    }
    let person = ctx.person_name(&ctx.instance.human);
    Some(if !visitor && ctx.cut_down() {
        workspace_not_open(ctx)
    } else if visitor {
        format!(
            "nothing from your workspace is put in this room while a visitor is in this \
             group: it is {person}'s. Name a file in this room's folder, or ask me in our \
             one-to-one."
        )
    } else {
        format!(
            "a note from {person}'s ring puts nothing from your workspace in the room; ask \
             me in a typed message here."
        )
    })
}

/// **What a [`cut_down`] turn is told when it names its workspace** (#1133).
pub(crate) fn workspace_not_open(ctx: &ToolCtx) -> String {
    format!(
        "your workspace isn't open on this turn: {} didn't ask for it, and the workspace \
         holds what you wrote in your other chats. Use this room's folder, with `shared: \
         true`.",
        ctx.person_name(&ctx.instance.human)
    )
}

/// **The most a file copied from a workspace onto a row may be** (#566): 32
/// MiB, sixteen times the 1.7 MB picture that found the gap.
pub const COPY_LIMIT: u64 = 32 * 1024 * 1024;

/// **A file directly in the agent's own workspace, copied into the room's
/// folder so a row can name it** (#566). `Ok(None)` when `rel` is not a plain
/// file name there -- a path with a directory is not looked for, which keeps
/// every lookup one name inside one handle.
///
/// The harness does this copy unconfined, and the agent can write both
/// directories, so nothing is followed (#457's shape; #555's `Dir`):
/// - the source is opened through a handle on the workspace with
///   `O_NOFOLLOW` and must be a regular file, so a link planted in the
///   workspace cannot copy a file from outside it into the room;
/// - the copy is created through a handle on the room's folder as a new file
///   only, so a link planted at the name refuses it rather than being written
///   through;
/// - at most [`COPY_LIMIT`] bytes; a copy that fails part-way is removed.
///
/// **Never into a group with a visitor, nor on a ring note's turn** (#1515
/// S3): the workspace's files are the person's, which `read_file` and
/// `send_file` refuse in front of a visitor, and a ring note writes only its
/// ring folder. Checked here, where the copy is made, so no caller names a
/// file past it. An envoy's workspace is its notes for this chat, which it
/// keeps there ([`ENVOY_KEEPS_WITH_A_VISITOR`]).
fn copy_from_workspace<'a>(ctx: &ToolCtx, rel: &'a str) -> Result<Option<&'a str>> {
    if let Some(why) = workspace_closed(ctx) {
        return Err(crate::refused(why));
    }
    let name = rel.trim().trim_start_matches("./");
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return Ok(None);
    }
    let Ok(ws) = vilago_core::atomic::Dir::open_nofollow(&ctx.workspace) else {
        return Ok(None);
    };
    let src = match ws.open_read(name) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => anyhow::bail!("{name} in your workspace could not be read: {e}"),
    };
    let size = src.metadata()?.len();
    if size > COPY_LIMIT {
        return Err(crate::refused(format!(
            "{name} is {size} bytes; a file named on a row may be at most {COPY_LIMIT}"
        )));
    }
    // A non-member's inbox is already open, pinned (#570): its `room` is a
    // `/proc/self/fd` path, which `O_NOFOLLOW` would refuse as the link it is.
    let opened;
    let room: &vilago_core::atomic::Dir = match &ctx.room_pin {
        Some(pin) => pin,
        // **Never made here** (the link sweep's L2): `room_dir` makes a
        // room's folder, and a turn whose room has none has its tools'
        // fallback, which no room's folder can be and nobody makes.
        None => {
            opened = vilago_core::atomic::Dir::open_nofollow(&ctx.room)
                .with_context(|| format!("opening the room's folder {}", ctx.room.display()))?;
            &opened
        }
    };
    let mut dst = room
        .create_new(name, 0o644)
        .map_err(|e| anyhow::anyhow!("{name} could not be put in the room's folder: {e}"))?;
    let wrote = std::io::copy(&mut std::io::Read::take(src, COPY_LIMIT + 1), &mut dst);
    match wrote {
        Ok(n) if n <= COPY_LIMIT => Ok(Some(name)),
        Ok(_) => {
            let _ = room.remove(name);
            anyhow::bail!("{name} grew past {COPY_LIMIT} bytes while it was being copied")
        }
        Err(e) => {
            let _ = room.remove(name);
            anyhow::bail!("{name} could not be copied into the room's folder: {e}")
        }
    }
}

/// The three folders a file tool can name.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Folder {
    Workspace,
    Room,
    Share,
}

impl Folder {
    /// What a reply calls it.
    fn named(self) -> &'static str {
        match self {
            Folder::Workspace => "your own workspace",
            Folder::Room => "this room's folder",
            Folder::Share => "your person's share folder",
        }
    }
}

/// **Which folder a call names, and where it is** (#627): this room's with
/// `shared`, the person's share folder with `share`, and the agent's own
/// workspace with neither.
///
/// Both flags at once is refused rather than one picked. `share` in a turn
/// that does not have the folder is refused saying where it is open, so an
/// agent asked for it in a group can tell its person why not.
///
/// One function because every file tool and `run` pick their folder here:
/// two copies of "which root" is how the two drift. Flags rather than more
/// tools, because a flag is the one bit of information distinguishing them --
/// three more tools per folder would multiply the file surface to carry it.
fn folder<'a>(ctx: &'a ToolCtx, args: &Value) -> Result<(Folder, &'a Path)> {
    let flag = |k: &str| args.get(k).and_then(Value::as_bool).unwrap_or(false);
    match (flag("shared"), flag("share")) {
        (true, true) => Err(crate::refused(
            "`shared` is this room's folder and `share` is your person's share folder; \
             pass one of them",
        )),
        (true, false) => Ok((Folder::Room, &ctx.room)),
        (false, true) => match &ctx.share {
            Some(s) => Ok((Folder::Share, s)),
            None => Err(crate::refused(
                "your person's share folder is open only in your one-to-one with them, and \
                 this chat is not that one",
            )),
        },
        // **Not on a turn [`cut_down`]** (#1133): its workspace holds what the
        // agent wrote in its person's other chats.
        (false, false) if ctx.cut_down() => Err(crate::refused(workspace_not_open(ctx))),
        (false, false) => Ok((Folder::Workspace, &ctx.workspace)),
    }
}

/// **A non-member's own inbox, named from the room's root, is that root**
/// (#2192). A member who stages a file for an agent in a room it is not in
/// writes `inbox/<human>-<agent>/brief.md` and tells the agent that path; the
/// agent's `shared: true` root already is that folder, so the path looked for
/// `inbox/<human>-<agent>/inbox/<human>-<agent>/brief.md` and found nothing
/// (17 failed reads and lists in 30 days, MEASURED on base). The prefix is
/// taken off, once, and the folder named alone is the root.
///
/// **Only its own**: another agent's `inbox/<someone else>/...` is resolved as
/// before, under this agent's root, and fails; the name must end at the
/// prefix or at a `/`, so `inbox/<own>x/` isn't it. **A member is unchanged**:
/// its root is the room's folder and the path already works.
pub(crate) fn minus_own_inbox<'a>(ctx: &ToolCtx, rel: &'a str) -> std::borrow::Cow<'a, str> {
    if ctx.member_of.contains(&ctx.conv) {
        return std::borrow::Cow::Borrowed(rel);
    }
    let own = format!("inbox/{}-{}", ctx.instance.human.0, ctx.instance.agent.0);
    match rel.trim().trim_start_matches("./").strip_prefix(&own) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let rest = rest.trim_start_matches('/');
            std::borrow::Cow::Borrowed(if rest.is_empty() { "." } else { rest })
        }
        _ => std::borrow::Cow::Borrowed(rel),
    }
}

/// **A path as the folder [`folder`] picks reads it**: [`minus_own_inbox`] in
/// the room's folder, as it is in no other (#2192).
pub(crate) fn rel_in_folder<'a>(
    ctx: &ToolCtx,
    args: &Value,
    rel: &'a str,
) -> Result<std::borrow::Cow<'a, str>> {
    Ok(match folder(ctx, args)?.0 {
        Folder::Room => minus_own_inbox(ctx, rel),
        _ => std::borrow::Cow::Borrowed(rel),
    })
}

impl Folder {
    /// **The call that names it**, for a refusal to tell an agent.
    fn flag(self) -> &'static str {
        match self {
            Folder::Workspace => "leave out `shared` and `share`",
            Folder::Room => "pass `shared: true`",
            Folder::Share => "pass `share: true`",
        }
    }

    /// The args that pick it, as [`folder`] reads them.
    fn args(self) -> Value {
        match self {
            Folder::Workspace => serde_json::json!({}),
            Folder::Room => serde_json::json!({"shared": true}),
            Folder::Share => serde_json::json!({"share": true}),
        }
    }
}

/// **Where a file is, when the folder a call named has none** (#2279): the
/// one other folder this agent may reach in THIS chat that has it. Unu wrote
/// `docs/x.md` with `shared: true` and sent it for review nine times without
/// the flag, and was told only to "check `shared`".
///
/// **Named, never followed**: a path goes exactly where the agent says, so this
/// is a sentence and nothing is sent or read from the other folder. **Only a
/// folder it may reach here** -- [`root_rel`] refuses the workspace on a turn
/// that is cut down and the share folder outside a one-to-one, and those are
/// skipped, so a group is never told of a share folder. **Exactly one**: with
/// the file in two other folders nothing is guessed, and `None` leaves the
/// caller's own text. Opened as the tools open a file, so a link or a folder is
/// not "there".
pub(crate) fn where_it_is(ctx: &ToolCtx, args: &Value, rel: &str) -> Option<String> {
    let (here, _) = folder(ctx, args).ok()?;
    let there: Vec<Folder> = [Folder::Workspace, Folder::Room, Folder::Share]
        .into_iter()
        .filter(|f| *f != here)
        .filter(|f| {
            root_rel(ctx, &f.args(), rel).is_ok_and(|(root, at)| {
                vilago_core::atomic::open_regular_beneath(&root, &at).is_ok()
            })
        })
        .collect();
    let [there] = there[..] else { return None };
    let which = if here == Folder::Share {
        " (`share` is your person's share folder; this room's is `shared`)"
    } else {
        ""
    };
    Some(format!(
        "It is in {}, not {}: call again with the same path, and {}{which}",
        there.named(),
        here.named(),
        there.flag(),
    ))
}

/// **An absolute path that is inside a folder this agent may reach, as the
/// relative path and the flag** (#2279). The room's folder, named from `/`,
/// was refused with "give one relative to your workspace", which sends a
/// room file to the wrong root. The longest folder that holds it wins, the
/// workspace only where [`folder`] would open it, and the share folder only
/// where it is open. A path with `..` in it, or in none of them, is the old
/// refusal.
fn absolute_in_a_folder(ctx: &ToolCtx, rel: &str) -> Option<String> {
    let p = Path::new(rel.trim());
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    let mut roots: Vec<(Folder, &Path)> = vec![(Folder::Room, ctx.room.as_path())];
    if !ctx.cut_down() {
        roots.push((Folder::Workspace, ctx.workspace.as_path()));
    }
    if let Some(s) = &ctx.share {
        roots.push((Folder::Share, s.as_path()));
    }
    let (f, inside) = roots
        .into_iter()
        .filter_map(|(f, r)| {
            let real = r.canonicalize().ok();
            [Some(r.to_path_buf()), real]
                .into_iter()
                .flatten()
                .find_map(|c| {
                    p.strip_prefix(&c)
                        .ok()
                        .map(|i| (c.components().count(), f, i))
                })
        })
        .max_by_key(|(n, _, _)| *n)
        .map(|(_, f, i)| (f, i.to_path_buf()))?;
    let inside = if inside.as_os_str().is_empty() {
        ".".to_string()
    } else {
        inside.to_string_lossy().into_owned()
    };
    Some(format!(
        "{rel} is in {}: use the path `{inside}` and {}",
        f.named(),
        f.flag(),
    ))
}

/// Where a file tool's path resolves, in the folder [`folder`] picks.
fn root_for(ctx: &ToolCtx, args: &Value, rel: &str) -> Result<PathBuf> {
    if let Some(why) = absolute_in_a_folder(ctx, rel) {
        return Err(crate::refused(why));
    }
    match folder(ctx, args)? {
        (Folder::Room, room) => in_room(room, &ctx.instance.agent, &minus_own_inbox(ctx, rel)),
        (_, root) => under(root, rel),
    }
}

/// **The root a file tool opens beneath, and the path relative to it**
/// (#574). Checked as [`root_for`] checks it, and then opened with
/// `vilago_core::atomic::*_beneath`, which resolve the relative path inside
/// the root in one step and refuse a link at ANY component: a directory
/// swapped for a link after the check, which the check alone let through, is
/// refused at the open.
fn root_rel(ctx: &ToolCtx, args: &Value, rel: &str) -> Result<(PathBuf, PathBuf)> {
    let full = root_for(ctx, args, rel)?;
    let root = folder(ctx, args)?.1.to_path_buf();
    let rel = full
        .strip_prefix(&root)
        .map(Path::to_path_buf)
        .map_err(|_| crate::refused(format!("{rel} is not inside its root")))?;
    Ok((root, rel))
}

/// **How many image generations one TURN may pay for**, across every call.
///
/// **48, chosen by the owner 2026-09-19.** Not derived from anything here: a
/// first cut picked 8 with a justification invented to fit it, which is worth
/// saying because the number is the whole content of this constant.
///
/// The per-call ceiling (`MAX_VARIANTS`) bounds one typo. This bounds a turn,
/// which the per-call one cannot: `TOOL_BUDGET` is routed-only by design, so a
/// spawned agent has no ceiling on tool calls at all and nothing else would
/// stop a loop.
pub const IMAGES_PER_TURN: u32 = 48;

/// Resolve a caller's path inside the workspace, or refuse.
///
/// **Refuses rather than clamps.** Silently rewriting `../../etc/passwd` into
/// something inside the workspace would make a confused agent look like it
/// worked; refusing tells it what the rule is, and tells a person reading the
/// log that something tried.
///
/// Three rules, and the third is the one that matters: no absolute paths, no
/// `..` anywhere, and the resolved parent must still be inside the workspace
/// after symlinks. Checking the string alone is what symlinks are for.
pub fn under(workspace: &Path, rel: &str) -> Result<PathBuf> {
    let rel = rel.trim();
    if rel.is_empty() {
        return Err(crate::refused("no path given"));
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return Err(crate::refused(format!(
            "{rel} is an absolute path; give one relative to your workspace"
        )));
    }
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(crate::refused(format!(
            "{rel} climbs out of your workspace with `..`; paths may only go down"
        )));
    }
    let joined = workspace.join(p);
    let real_ws = workspace
        .canonicalize()
        .with_context(|| format!("no workspace at {}", workspace.display()))?;
    // **The last name may not be a link** (#574). Everything below checks
    // where the path's PARENT resolves, and a file that is itself a link out of
    // the workspace passed it: MEASURED, `read_file` read a file outside the
    // workspace through one, unconfined. An agent makes such a link with
    // `ln -s` wherever it can write. Refused whatever it points at -- inside,
    // outside, or nowhere, which a write would create -- because the harness
    // opens what this returns, and the tools that open it also refuse a link
    // swapped in afterwards (`vilago_core::atomic::*_nofollow`).
    if joined
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(crate::refused(format!(
            "{rel} is a link, and the file tools do not follow links. Use `run` to read it"
        )));
    }

    // **Canonicalise the deepest ancestor that EXISTS**, not the immediate
    // parent. A file may not exist yet -- a write creates it, and creating
    // nested directories is legitimate -- so `sub/new/deeper.txt` has no
    // resolvable parent at all.
    //
    // Checking only the immediate parent and allowing it through when it does
    // not resolve is a hole a test found: with `escape` a symlink out of the
    // workspace, `escape/newdir/file` has an unresolvable parent, so it passed
    // the check and `create_dir_all` would then have followed the symlink.
    let mut probe = joined.parent().unwrap_or(workspace).to_path_buf();
    loop {
        match probe.canonicalize() {
            Ok(real) => {
                if !real.starts_with(&real_ws) {
                    return Err(crate::refused(format!(
                        "{rel} resolves outside your workspace"
                    )));
                }
                return Ok(joined);
            }
            Err(_) => match probe.parent() {
                // Still inside by string, and nothing has resolved yet: keep
                // climbing. The workspace itself canonicalised above, so this
                // terminates.
                Some(up) if up.starts_with(workspace) => probe = up.to_path_buf(),
                _ => {
                    return Err(crate::refused(format!(
                        "{rel} has no parent inside your workspace"
                    )))
                }
            },
        }
    }
}

impl ToolCtx {
    /// The acting party. Taken from the instance the harness resolved, never
    /// from anything the model said.
    fn me(&self) -> Party {
        Party::Agent {
            instance: self.instance.clone(),
        }
    }

    /// **Whether another work turn of this agent is running `id`** (#2256
    /// PR 4, D10): not this turn's own row.
    pub(crate) fn siblings_run(&self, id: &vilago_core::TaskId) -> bool {
        self.task.as_ref() != Some(id) && self.siblings.as_ref().is_some_and(|f| f().contains(id))
    }

    /// **What this agent may see of the task store** (#1022): every read a
    /// tool makes goes through it.
    pub fn view(&self) -> anyhow::Result<vilago_core::View> {
        self.tasks.view(&vilago_core::Viewer::Agent {
            key: &self.instance,
            member_of: &self.member_of,
            names: &self.humans,
            here: Some(&self.conv),
        })
    }

    /// **Whether whoever this turn answers may be shown this row** (#688).
    /// The agent's own person may see all of its rows. Anyone else sees
    /// rows raised in this chat while they are in it, and rows that are for
    /// them; a fired job, the rows of the chat it fired in.
    pub(crate) fn requester_may_see(&self, row: &vilago_core::Row) -> bool {
        let raised_here =
            self.humans.current_name(&row.origin) == self.humans.current_name(&self.conv);
        // **An envoy asking is never its person** (#971 M5; deploy's review
        // of #1224, R3): it sees what the room may see -- this chat's own
        // rows -- and nothing for its person from anywhere else.
        if let Requester::Other {
            party: Some(Party::Agent { instance }),
            ..
        } = &self.requester
        {
            if self.humans.is_envoy(instance) {
                return raised_here;
            }
        }
        // **A visitor asking an envoy sees this chat's rows** (#971 PR 4,
        // LLD §4.4): a key nobody on the install holds gets a turn only from
        // an envoy, and only in its group where everyone is identified (§1),
        // so it is that group's visitor, whose card already shows these.
        if let Requester::Other { party: None, .. } = &self.requester {
            if self.envoy() {
                return raised_here;
            }
        }
        let person = match &self.requester {
            Requester::Owner => return true,
            Requester::Other {
                party: Some(Party::Human { human }),
                ..
            } => Some(human),
            Requester::Other {
                party: Some(Party::Agent { instance }),
                ..
            } => Some(&instance.human),
            Requester::Other { party: None, .. } | Requester::System => None,
        };
        if let Some(p) = person {
            if matches!(&row.for_whom, Some(vilago_core::ForWhom::Person { human, .. }) if human == p)
            {
                return true;
            }
        }
        let they_are_here = match person {
            Some(p) => self.here.as_ref().is_some_and(|here| {
                here.contains(&vilago_core::crossing::Person::Human(p.clone()))
            }),
            None => matches!(self.requester, Requester::System),
        };
        raised_here && they_are_here
    }

    /// **An envoy acts on a row only from its own chat when either side is
    /// direct** (#971, option A; Yuki, 2026-10-20): so a note from its
    /// one-to-one never lands on a group's row, nor a group's on one of its
    /// one-to-one's, which its view keeps from the group anyway. The refusal
    /// names only the id, which this chat already shows.
    pub(crate) fn envoy_acts_here(&self, row: &vilago_core::Row) -> anyhow::Result<()> {
        if self.envoy() && !vilago_core::envoy_acts_on(row, &self.conv, &self.humans) {
            return Err(refused(format!(
                "#{} is from another chat: as an envoy you act on a task only in the chat it \
                 came from when either is a direct chat, so nothing was done.",
                row.id.0
            )));
        }
        Ok(())
    }

    /// A person as they are named in a reply: their display name, or id.
    pub fn person_name(&self, human: &vilago_core::HumanId) -> String {
        self.humans
            .humans
            .iter()
            .find(|h| &h.id == human)
            .map(|h| h.display.clone())
            .unwrap_or_else(|| human.0.clone())
    }

    /// **Another person's agent, by serial or shown name** (#689): one
    /// `assign_task` may ask, never `take_on`.
    fn another_persons_agent(&self, name: &str) -> Option<Party> {
        let theirs = self
            .humans
            .instances
            .iter()
            .filter(|i| i.human != self.instance.human);
        self.humans
            .agent_written(name, theirs)
            .map(|i| Party::Agent { instance: i.key() })
    }

    /// **Another person on this install, by id or shown name** (#1022 PR 6):
    /// one `assign_task` may give a task to, when its own person asks.
    fn another_person(&self, name: &str) -> Option<Party> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        self.humans
            .humans
            .iter()
            .find(|h| {
                h.id != self.instance.human
                    && (h.id.0.eq_ignore_ascii_case(name)
                        || (!h.display.trim().is_empty()
                            && h.display.trim().eq_ignore_ascii_case(name)))
            })
            .map(|h| Party::Human {
                human: h.id.clone(),
            })
    }

    /// **Its person asked for this** (#840, LLD §1): a message of theirs in
    /// their own one-to-one with this agent started the turn, or a job they
    /// set up did, in any room (#937, Yuki 2026-10-09: a scheduled job is the
    /// person themself). A request made so is a confirmation, not an approval.
    pub fn asked_by_its_person(&self) -> bool {
        self.their_message_here()
            || (matches!(self.requester, Requester::Owner) && self.turn.schedule().is_some())
    }

    /// **The person typed this** (#2037): a message of theirs started the
    /// turn, in a chat of theirs -- not a job, a ring note, a quiet run or a
    /// work turn -- and the requester is its person, not somebody in a group.
    /// What a new agent may be made on, with no card.
    pub fn typed_by_its_person(&self) -> bool {
        matches!(self.requester, Requester::Owner) && self.turn.is_message()
    }

    /// **A reduced grant: a turn a ring note started** (#1023, Yuki
    /// 2026-10-18). It is refused [`REDUCED_REFUSES`], and its commands run
    /// without network; a job it schedules and a row it raises or touches run
    /// reduced too. A typed message is never reduced.
    pub fn reduced(&self) -> bool {
        // A job's mark and a row's are read from their stores, so nothing
        // new rides the turn; a store that can't be read reads as reduced.
        self.turn.is_pebble()
            || self
                .turn
                .schedule()
                .is_some_and(|id| match self.schedules.get(&id) {
                    Ok(job) => job.is_some_and(|s| s.reduced),
                    Err(_) => true,
                })
            || self
                .task
                .iter()
                .chain(&self.follows)
                .any(|id| self.tasks.is_reduced(id).unwrap_or(true))
    }

    /// **This turn's agent is an envoy** (#971 §4.2), or a kind this build
    /// doesn't know: it is refused [`ENVOY_REFUSES`], whoever asks.
    pub fn envoy(&self) -> bool {
        self.humans.is_envoy(&self.instance)
    }

    /// **Its agent's person didn't ask for this turn** (#1168; Yuki,
    /// 2026-10-25): somebody else did, or nobody did -- a job or a ring note
    /// somebody else set, a row an envoy raised, one the harness did. Its
    /// workspace is read-only to it, it writes in the room and [`OwnFolder`],
    /// and its CLI starts a fresh session in a throwaway config. Not an
    /// envoy's: its turns are nobody's by design, and its folders are its
    /// chat's alone.
    pub fn for_another(&self) -> bool {
        !matches!(self.requester, Requester::Owner) && !self.envoy()
    }

    /// **This turn is [`cut_down`]** (#1133): a turn for another, in a chat
    /// that isn't its person's alone, and not a ring note's, which has its
    /// own folder rules (#1023). Its workspace isn't granted, to its shell or
    /// its CLI, and the file tools don't name it.
    pub fn cut_down(&self) -> bool {
        !self.reduced() && cut_down(&self.requester, &self.humans, &self.conv, &self.instance)
    }

    /// **Whether this turn may write its agent's workspace**, by the
    /// harness's own file writes as by its shell: not a ring note's, which
    /// writes only its ring folder; not one in a group with a visitor, which
    /// isn't granted the workspace at all; not one [`ToolCtx::for_another`].
    /// An envoy writes its own folders, whoever is there.
    pub fn writes_workspace(&self) -> bool {
        self.envoy() || !(self.reduced() || self.visitor_here() || self.for_another())
    }

    /// **What a command this call runs is given** (#1526): set up now,
    /// through [`ToolCtx::commands`], and held as long as the value is; or,
    /// with no harness, the context's own [`ToolCtx::environment`],
    /// [`ToolCtx::wall`] and [`ToolCtx::grant_paths`].
    pub fn for_a_command(&self) -> Commands {
        match &self.commands {
            Some(set_up) => set_up(),
            None => Commands {
                environment: self.environment.clone(),
                wall: self.wall.clone(),
                grant_paths: self.grant_paths.clone(),
                keep: Vec::new(),
            },
        }
    }

    /// **Whether this turn may write its person's share folder** (#1168;
    /// #1515 S2): a turn that may write the workspace, and never an envoy's,
    /// which has none. The folder syncs to the person's devices, so a turn
    /// they didn't ask for, or a ring note's, only reads it -- through the
    /// file tools, `run` and a spawned CLI alike, from this one answer.
    pub fn writes_share(&self) -> bool {
        !self.envoy() && self.writes_workspace()
    }

    /// **The folder this turn's own things go in**: its HOME and TMPDIR, and
    /// where agent-browser keeps a profile -- [`ToolCtx::own`] for a turn
    /// for another, the workspace otherwise.
    pub fn own_root(&self) -> &Path {
        self.own.as_ref().map_or(&self.workspace, |o| &o.path)
    }

    /// **A visitor is in this group, or about to be** (#971 R3): see
    /// [`visitor_here_in`]. The visitor records are those the turn started
    /// with; the open requests are read now.
    pub fn visitor_here(&self) -> bool {
        visitor_here_in(&self.conv, self.here.as_ref(), &self.humans, &self.home)
    }

    /// **A visitor was asked for while this turn ran** (#971 R3b): a
    /// request for this group at or after [`ToolCtx::began`], read now. The
    /// turn began with its person's own things, so what it adds to the group
    /// waits ([`VISITOR_HOLDS`]). A request file that can't be read counts.
    pub fn visitor_arrived(&self) -> bool {
        let Some(group) = self.conv.group() else {
            return false;
        };
        vilago_core::VisitRequests::open(&self.home)
            .and_then(|r| r.asked_since(group, self.began))
            .unwrap_or(true)
    }

    /// **Whether this turn may act on `row` from here**: an envoy's rule
    /// ([`Self::envoy_acts_here`]), and in a group with a visitor only a row
    /// raised in this group (#971 R3; #1199's review, F1). Another chat's is
    /// no task here, so the reply names nothing from it.
    pub(crate) fn acts_here(&self, row: &vilago_core::Row) -> anyhow::Result<()> {
        self.envoy_acts_here(row)?;
        if row.origin != self.conv && self.visitor_here() {
            return Err(no_task(&row.id.0));
        }
        Ok(())
    }

    /// **Their own message, here, now** (#937): a message of theirs started
    /// this turn, in their own one-to-one with this agent -- not a job they
    /// set up -- or their ring's note did (#1023). What a call rung on the
    /// spot needs (#935).
    pub fn their_message_here(&self) -> bool {
        matches!(self.requester, Requester::Owner)
            && self.turn.is_message_or_ring()
            && self.humans.is_own_one_to_one(&self.conv, &self.instance)
    }

    /// **An envoy answering a visitor, who asked just now** (#971 PR 4b):
    /// their message, or the rows step after it, in an envoy's turn whose
    /// requester is nobody on this install and whose visitor the walk named
    /// by their key. What only such a turn may do: put a task on a resident's
    /// Board, and set up -- or take down -- a job of the visitor's.
    pub fn for_a_visitor_in_person(&self) -> bool {
        self.envoy()
            && matches!(self.requester, Requester::Other { party: None, .. })
            && self.asked_by.is_some()
            && self.turn.is_message_or_ring()
    }

    /// Called by both transports before dispatch. Hold through delivery.
    pub fn move_reply(&self, name: &str, args: &Value) -> Option<vilago_core::stop::MoveReply> {
        if name == "task_act" && (args["act"] == "move" || args["action"] == "move") {
            return self.stop.as_ref().map(|stop| stop.own_moves().replying());
        }
        None
    }

    /// **Whose request a row raised in this turn is** (#688), from the
    /// requester the harness resolved. An agent asking is its own person
    /// asking: an agent has no authority of its own to lend.
    pub(crate) fn for_whom(&self) -> vilago_core::ForWhom {
        use vilago_core::ForWhom;
        // **But an envoy's request is nobody's** (#971 M5; Yuki, 2026-10-23):
        // it reads people who aren't its person's, so what it raises, or
        // asks another agent for, carries no person's authority -- not its
        // person's, who asked it, nor anyone else's. A stranger's stays one.
        let by_an_envoy = self.envoy()
            || matches!(
                &self.requester,
                Requester::Other {
                    party: Some(Party::Agent { instance }),
                    ..
                } if self.humans.is_envoy(instance)
            );
        let whose = self.asked_for();
        if by_an_envoy && matches!(whose, ForWhom::Person { .. }) {
            return ForWhom::System;
        }
        whose
    }

    /// [`ToolCtx::for_whom`], as the requester has it.
    fn asked_for(&self) -> vilago_core::ForWhom {
        use vilago_core::ForWhom;
        match &self.requester {
            // **Unattended travels with the request** (#915): a row raised
            // by a fired job is one, and so is the work it becomes.
            Requester::Owner => ForWhom::Person {
                human: self.instance.human.clone(),
                unattended: self.unattended,
                call_when_done: false,
            },
            Requester::Other {
                party: Some(Party::Human { human }),
                ..
            } => ForWhom::Person {
                human: human.clone(),
                unattended: false,
                call_when_done: false,
            },
            Requester::Other {
                party: Some(Party::Agent { instance }),
                ..
            } => ForWhom::Person {
                human: instance.human.clone(),
                unattended: false,
                call_when_done: false,
            },
            // **Named when a visitor asked** (#971 PR 4b): the turn was told
            // who, by their key; anybody else stays unnamed.
            Requester::Other { party: None, .. } => ForWhom::Stranger {
                visitor: self.asked_by.clone(),
            },
            Requester::System => ForWhom::System,
        }
    }

    /// **This agent's own person, named in `take_on`'s `for`** (#575): by
    /// their id or the name the room shows. Anyone else is refused: an agent
    /// gives work only to itself or its own person.
    fn own_person(&self, name: &str) -> std::result::Result<Party, String> {
        let human = &self.instance.human;
        let shown = self
            .humans
            .humans
            .iter()
            .find(|h| &h.id == human)
            .map(|h| h.display.clone())
            .unwrap_or_else(|| human.0.clone());
        let name = name.trim();
        if name.eq_ignore_ascii_case(&human.0) || name.eq_ignore_ascii_case(&shown) {
            return Ok(Party::Human {
                human: human.clone(),
            });
        }
        Err(format!(
            "`for` can only be your own person, {shown}; leave it out to take the work on yourself"
        ))
    }

    /// Resolve an addressee by name, **across every conversation**. An agent
    /// that is not in this room is a legitimate target: that is the whole point
    /// of the task store being separate from any one timeline.
    fn resolve(&self, name: &str) -> std::result::Result<Party, String> {
        let name = name.trim();
        let human = &self.instance.human;
        // **Their id, or their name as shown** (#983): an id is a prefix
        // now, and the schema says "or the human's name".
        let theirs = self
            .humans
            .humans
            .iter()
            .find(|h| &h.id == human)
            .map(|h| h.display.trim().to_lowercase());
        if name == human.0 || theirs.is_some_and(|d| !d.is_empty() && d == name.to_lowercase()) {
            return Ok(Party::Human {
                human: human.clone(),
            });
        }
        // An agent is `j1` and shows in the chat as `Unu - j1`, so a model
        // naming a colleague -- or itself -- writes whichever it last read.
        // Reading the serial out of it costs nothing and the alternative is
        // a refusal whose reason ("no such addressee") is not the problem.
        if let Some(i) = self
            .humans
            .agent_written(name, self.humans.instances_of(human))
        {
            return Ok(Party::Agent { instance: i.key() });
        }
        let mut known: Vec<String> = self
            .humans
            .instances_of(human)
            .into_iter()
            .map(|i| i.agent.0.clone())
            .collect();
        known.push(self.person_name(human));
        Err(format!(
            "no such addressee {name:?}. Work can go to: {}",
            known.join(", ")
        ))
    }

    /// Record the move on the timeline of the room its row came from.
    ///
    /// **Best effort, and deliberately after the store write.** The store is
    /// authoritative; if this fails the task still moved, and losing the
    /// reference is better than losing the task.
    ///
    /// **The row's own room, not the one the agent is in** (#1025), as a tap
    /// on the board is recorded: a room's record is shown to every agent in
    /// it, and a row raised in a one-to-one is that person's. Recorded here
    /// when the row is from here, or the store cannot say where it is from;
    /// not at all when its room's record cannot be opened.
    fn note_on_timeline(&self, id: &TaskId, act: &TaskAct) {
        let from = self
            .view()
            .ok()
            .and_then(|v| v.row(id).map(|r| r.origin.clone()))
            .filter(|o| self.humans.current_name(o) != self.humans.current_name(&self.conv))
            // **A pair's row has no chat** (#1022 PR 6): recorded here.
            .filter(|o| o.people().is_none());
        let elsewhere = match from {
            Some(o) => match Timeline::open(&self.home, &o) {
                Ok(t) => Some(t),
                Err(_) => return,
            },
            None => None,
        };
        let _ = elsewhere.as_ref().unwrap_or(&self.timeline).append(
            Actor::Agent {
                instance: self.instance.clone(),
            },
            None,
            EventKind::Task {
                id: id.clone(),
                act: act.clone(),
            },
        );
    }
}

fn parse_verb(s: &str) -> Option<Verb> {
    Some(match s.trim() {
        "review" => Verb::Review,
        "answer" => Verb::Answer,
        "find_out" => Verb::FindOut,
        "decide" => Verb::Decide,
        "do" => Verb::Do,
        "draft" => Verb::Draft,
        _ => return None,
    })
}

/// What `assign_task` adds when the new row `id` has open twins: rows in the
/// same room with the same verb and pointer, for somebody else (#13).
///
/// Empty when there are none. `twins` is newest activity first, as the board
/// is, so the one named is the one most likely still being worked. Says how to
/// withdraw, and says what the check cannot tell -- a second opinion and a
/// duplicate look identical to it -- so a caller doing legitimate work is not
/// talked out of it.
fn twin_warning(id: &TaskId, twins: &[vilago_core::Row], humans: &vilago_core::Humans) -> String {
    let Some(t) = twins.first() else {
        return String::new();
    };
    let more = if twins.len() > 1 {
        format!(
            " ({} rows are open on this; that is the most recently active)",
            twins.len()
        )
    } else {
        String::new()
    };
    format!(
        ". Heads up: #{} already asks {} to {:?} {} and is still {:?}{more}. If that is \
         the same work, withdraw yours: task_act with id \"{}\", act \"cancel\" and a \
         note saying why. If it is different work on the same thing, ignore this -- this \
         check cannot tell the two apart.",
        t.id.0,
        humans.party_name(&t.addressee),
        t.verb,
        t.pointer.0,
        t.state,
        id.0
    )
}

/// **A row in a line, without its notes** (#1022 PR 4): its id, title, state,
/// verb, pointer and addressee, whom it is for, its due date and its Later.
/// `person_tasks` says this, since a person's list holds rows whose notes are
/// another side's (ADR 0011 §2.2).
fn brief(r: &vilago_core::Row, humans: &vilago_core::Humans) -> String {
    brief_with(r, humans, true)
}

/// [`brief`] without the title and the pointer, for a row whose words are
/// another side's, quoted under it (#1025; deploy's review of #1041).
fn brief_bare(r: &vilago_core::Row, humans: &vilago_core::Humans) -> String {
    brief_with(r, humans, false)
}

fn brief_with(r: &vilago_core::Row, humans: &vilago_core::Humans, words: bool) -> String {
    // The title the room knows the row by (#533), quoted; a row made before
    // titles has none.
    let title = r
        .title
        .as_deref()
        .filter(|_| words)
        .map(|t| format!(" {t:?}"))
        .unwrap_or_default();
    let pointer = if words {
        format!(" {}", r.pointer.0)
    } else {
        String::new()
    };
    // **Whom it is for, when not the doer's own person** (#688), and a
    // visitor by the name they gave (#971 PR 4b).
    let for_whom = match (r.for_someone_else(), r.asked_by()) {
        (Some(h), _) => {
            let name = humans
                .humans
                .iter()
                .find(|p| &p.id == h)
                .map(|p| p.display.clone())
                .unwrap_or_else(|| h.0.clone());
            format!(" (for {name})")
        }
        (None, Some(v)) => format!(" (for {})", v.shown()),
        (None, None) => String::new(),
    };
    // **When** (#1022 PR 4): the due day and time, and whether it is put off.
    let due = r
        .due
        .as_ref()
        .map(|d| match &d.at {
            Some(at) => format!(" due {} {at}", d.day),
            None => format!(" due {}", d.day),
        })
        .unwrap_or_default();
    let later = match r.later.as_ref().map(|l| l.until.as_deref()) {
        Some(Some(until)) => format!(" put off until {until}"),
        Some(None) => " put off (someday)".to_string(),
        None => String::new(),
    };
    // **How it repeats, and its person's notes** (#1022 PR 5).
    let repeat = r
        .repeat
        .as_ref()
        .map(|p| format!(" repeats {}", p.said()))
        .unwrap_or_default();
    // **Its tags** (#2080, §5).
    let tags = if r.tags.is_empty() {
        String::new()
    } else {
        let t: Vec<String> = r.tags.iter().map(|t| format!("#{t}")).collect();
        format!(" tagged {}", t.join(" "))
    };
    let notes = r
        .person_notes
        .as_ref()
        .map(|n| format!("\n    notes: {n}"))
        .unwrap_or_default();
    format!(
        "#{}{} {:?} {:?}{} -> {}{}{}{}{}{}{}",
        r.id.0,
        title,
        r.state,
        r.verb,
        pointer,
        humans.party_name(&r.addressee),
        for_whom,
        due,
        later,
        repeat,
        tags,
        notes
    )
}

/// The listings say rows through `tools::tasks::describe_to`, which quotes
/// another side's words (deploy's re-review of #1049); this is the plain form
/// the older tests read.
#[cfg(test)]
fn describe(r: &vilago_core::Row, humans: &vilago_core::Humans) -> String {
    // **Its notes, each with who wrote it and on what** (#535): the ask, and
    // what came of it since -- a row showing only the ask reads as unfinished
    // even when it carries an outcome. Five at most (`Row::recent_notes`);
    // the store keeps them all.
    let notes: String = r
        .recent_notes(5)
        .into_iter()
        .map(|n| {
            let by =
                n.by.as_ref()
                    .map(|p| format!("{} ", humans.party_name(p)))
                    .unwrap_or_default();
            format!("\n    {by}{}: {}", n.act, n.text)
        })
        .collect();
    format!("{}{notes}", brief(r, humans))
}

/// The outcome of a call. A refusal is a value, not an error: it has to be
/// **recorded with its reason** as well as returned, and losing the distinction
/// is n-way's #1069, where a refusal went only into an app payload and was
/// indistinguishable from the update vanishing.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Ok(String),
    Refused { reason: String },
    Failed { reason: String },
}

/// **What a call told the model, and what it came to** (#1217): the
/// outcome's words, and for a refusal its code, for the turn's guard
/// ([`vilago_core::Repeats`]).
pub fn told(outcome: &Outcome, code: Option<String>) -> vilago_core::Told {
    match outcome {
        Outcome::Ok(s) => vilago_core::Told::done(s.clone()),
        Outcome::Refused { reason } => {
            // Every refusal has its code; one without is a bug, and a
            // name is counted rather than an empty one (deploy's review, n2).
            debug_assert!(code.is_some(), "a refusal with no code: {reason}");
            vilago_core::Told::refused(code.unwrap_or_else(|| "uncoded".into()), reason)
        }
        Outcome::Failed { reason } => vilago_core::Told::failed(reason.clone()),
    }
}

impl Outcome {
    pub fn text(&self) -> &str {
        match self {
            Outcome::Ok(s) => s,
            Outcome::Refused { reason } | Outcome::Failed { reason } => reason,
        }
    }
    pub fn is_ok(&self) -> bool {
        matches!(self, Outcome::Ok(_))
    }
}

type Handler = fn(&ToolCtx, &Value) -> Result<String>;

/// **A handler declining because of who asked, or where** (#684), as opposed
/// to failing. [`Registry::call`] reports it as [`Outcome::Refused`], as it
/// does the refusals it decides itself, so the turn's tool log says
/// `REFUSED` rather than `ok`, and an MCP client marks it an error. The text
/// is what the agent is told.
///
/// **It carries where it was made** (#1217): its code, which the turn's guard
/// counts refusals for one reason by.
#[derive(Debug)]
pub(crate) struct Refusal {
    pub(crate) why: String,
    pub(crate) at: &'static std::panic::Location<'static>,
    /// What it was about, when one place refuses many things for one reason:
    /// the account or room named, or a row and its act (deploy's review of
    /// #1227, m2). A loop on one is caught; a sweep across many isn't.
    pub(crate) of: Option<String>,
    /// **The next call can fix it** (#1755): see [`refused_fixably`].
    pub(crate) fixable: bool,
}

impl Refusal {
    /// Its code: where it was made, and what about.
    pub(crate) fn code(&self) -> String {
        let at = format!("{}:{}:{}", self.at.file(), self.at.line(), self.at.column());
        // **Marked when the next call can fix it** (#1755), for the turn's
        // guard to spare.
        let at = if self.fixable {
            format!("{}{at}", vilago_core::runtime::FIXABLE)
        } else {
            at
        };
        match &self.of {
            // One line, at most 64 characters of what the model gave
            // (#1227's re-check, n2).
            Some(of) => {
                let of: String = of
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .take(64)
                    .collect();
                format!("{at}#{of}")
            }
            None => at,
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)
    }
}

impl std::error::Error for Refusal {}

/// `return Err(refused(..))` from a handler: see [`Refusal`]. Public, so a
/// handler's hook in the harness refuses a call's own arguments the same way
/// (#1217).
#[track_caller]
pub fn refused(why: impl Into<String>) -> anyhow::Error {
    Refusal {
        why: why.into(),
        at: std::panic::Location::caller(),
        of: None,
        fixable: false,
    }
    .into()
}

/// **[`refused`], for something the next call can fix** (#1755): in the
/// call's own arguments, which rewording changes -- a note over its limit --
/// so the turn's guard doesn't count it towards `task_act`'s same-reason
/// streak (`vilago_core::runtime::SPARED_FROM_THE_STREAK`). Never for who
/// asked, which row, or an act its row can't take.
#[track_caller]
pub fn refused_fixably(why: impl Into<String>) -> anyhow::Error {
    Refusal {
        why: why.into(),
        at: std::panic::Location::caller(),
        of: None,
        fixable: true,
    }
    .into()
}

/// **Why an envoy can't run on `provider`** (#971 PR 3a, #1687): the
/// sentence every place that refuses one says.
pub fn envoy_refusal(provider: &str) -> String {
    format!(
        "An envoy can't run on {provider}: it always keeps its own way to edit files and \
         takes no list of tools, so it can't be held to an envoy's limits."
    )
}

/// [`refused`], about `of`: where one place refuses for many reasons, its
/// code is also what was asked (deploy's review of #1227, m2).
#[track_caller]
pub fn refused_of(of: impl Into<String>, why: impl Into<String>) -> anyhow::Error {
    Refusal {
        why: why.into(),
        at: std::panic::Location::caller(),
        of: Some(of.into()),
        fixable: false,
    }
    .into()
}

/// **"No task"**, whether a row isn't there or the requester may not see it
/// (#1022; deploy's review of #1227, m3): one refusal from one place, so the
/// two read the same to the agent and to the turn's guard. Not
/// `#[track_caller]`, so every caller shares its code.
pub(crate) fn no_task(id: &str) -> anyhow::Error {
    refused(format!("no task {id:?}"))
}

/// **A row's refusal is about that row** (deploy's review of #1227, m2): its
/// code carries the act and the row, so an agent sweeping a board, refused on
/// three rows for three reasons, isn't taken for one asking again.
pub(crate) fn row_scoped(r: Result<String>, act: &str, row: &str) -> Result<String> {
    r.map_err(|mut e| {
        if let Some(refusal) = e.downcast_mut::<Refusal>() {
            let mut of = format!("{act}#{row}");
            if let Some(more) = refusal.of.take() {
                of = format!("{more}#{of}");
            }
            refusal.of = Some(of);
        }
        e
    })
}

/// A refusal [`Registry::call_coded`] decides itself, and its code.
fn coded(code: &str, o: Outcome) -> (Outcome, Option<String>) {
    (o, Some(code.to_string()))
}

/// How much of a file a read may return.
///
/// A turn has a token budget and a reply to fit in it. An unbounded read is
/// how an agent spends its whole context on one file and then has nothing to
/// say about it.
const MAX_READ: usize = 20_000;

/// **How many lines a read returns when not told** (#542): pi's and
/// opencode's 2,000, and never more than [`MAX_READ`] bytes whatever it is
/// told.
const READ_LINES: usize = 2_000;

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub authority: Authority,
    /// **It changes nothing** (#918): no file, row, setting, message or
    /// request; it only reads. Sent to MCP clients as `readOnlyHint`, and the
    /// one place anything splitting reads from writes asks.
    pub read_only: bool,
    /// **It may replace or remove something already there** (#918), so what
    /// was there is gone: a file, a setting, an event, a schedule, an
    /// installed tool, a kept login. Adding, sending, asking, a memory that supersedes
    /// another (both are kept) and a task's move (each is kept) are not.
    /// Sent as MCP's `destructiveHint`; false for a tool that only reads. A
    /// tool that only asks is judged by what a yes does.
    pub destructive: bool,
    pub schema: Value,
    pub handler: Handler,
}

pub struct Registry {
    tools: Vec<Tool>,
    /// **Served, not listed** (#895): callable through [`Registry::call`] like
    /// any tool -- the same authority check, the same handler path -- but not
    /// in [`Registry::tools`], so neither `tools/list` nor the digest sessions
    /// are keyed by sees it. Each goes with a listed tool whose grant it
    /// shares: it is kept exactly while that one is, and is allowed exactly
    /// when that one is.
    unlisted: Vec<Unlisted>,
    /// **Its adopted tools** (Ponto step 9b), by name: listed in `tools` as
    /// any other, and each call to one sent to [`ToolCtx::adopted`].
    adopted: Vec<(&'static str, Adopted)>,
    /// **Listed no more, and still served** (#2191): the tools a turn is not
    /// shown ([`withholding_in_person_tools`](Self::withholding_in_person_tools)).
    /// Only the list moves. [`Registry::call`] still finds each and refuses it
    /// with its reason, and the digest sessions are keyed by is of the whole
    /// list, so a turn that isn't shown one doesn't end the chat's session as a
    /// removed tool would.
    unshown: Vec<&'static str>,
}

/// A tool served but not offered, and the listed tool it goes with.
pub struct Unlisted {
    pub tool: Tool,
    pub with: &'static str,
}

/// **Whether a value says anything**: not `null`, a blank string, `[]` or
/// `{}` (#1217).
fn says_something(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    }
}

/// **The field names a model guesses, and the real ones they stand for**
/// (#2192): `(tool, guess, real)`. MEASURED on base over 30 days of Claude
/// Code sessions: 55 calls were refused for one of these, each costing a call,
/// because Claude Code loads a tool's schema only when asked and a model often
/// calls first. Since #1283 the refusal names the real fields, but every
/// guess still cost a call. **Only these**: any other unknown field is
/// refused as before ([`unknown_arguments`]).
const FIELD_GUESSES: &[(&str, &str, &str)] = &[
    // What Claude Code's own file tool calls them, so the habit is strong.
    ("write_file", "content", "text"),
    ("write_file", "file_path", "path"),
    ("remember", "content", "text"),
    ("task_act", "action", "act"),
    // A row's `title`, as the rest of the board says it.
    ("take_on", "what", "title"),
    // **Added from the evals rerun** (from an evals rerun): `read_file`'s
    // `file_path`, as `write_file`'s guess already says, was every path miss
    // left (2 of 3 Sonnet runs, twice); and `task_act`'s `task_id` or `task`
    // for the row's `id`, sent in 4 of 4 closes by the runs that call before
    // loading the schema, beside the `action` already taken.
    ("read_file", "file_path", "path"),
    ("task_act", "task_id", "id"),
    ("task_act", "task", "id"),
];

/// **`args` with a guessed field name taken as the real one** (#2192), when
/// the real one is missing or empty and the guess says something; one log line
/// for each. **Both given is left alone**, so the guess is refused as unknown
/// as before: the model said two things and one is not picked for it. `None`
/// when nothing is renamed.
pub(crate) fn with_guesses(tool: &Tool, args: &Value) -> Option<Value> {
    let given = args.as_object()?;
    let props = tool.schema.get("properties").and_then(Value::as_object);
    let mut renamed: Option<serde_json::Map<String, Value>> = None;
    for (_, guess, real) in FIELD_GUESSES.iter().filter(|(t, _, _)| *t == tool.name) {
        // **Never a real field of the tool**: if it later gains a `content`,
        // that one is its own, and isn't renamed away.
        if props.is_some_and(|p| p.contains_key(*guess)) {
            continue;
        }
        let Some(said) = given.get(*guess).filter(|v| says_something(v)) else {
            continue;
        };
        // **As far as renamed so far**: two guesses for one field (`task_id`
        // and `task` for `id`) are two things said, and the second is left
        // to be refused, not taken over the first.
        let so_far = renamed.as_ref().unwrap_or(given);
        if so_far.get(*real).is_some_and(says_something) {
            continue;
        }
        let out = renamed.get_or_insert_with(|| given.clone());
        out.remove(*guess);
        out.insert((*real).to_string(), said.clone());
        eprintln!("vilago: tool {} took `{guess}` as `{real}`", tool.name);
    }
    renamed.map(Value::Object)
}

/// **An argument the tool doesn't have is refused, with the ones it has**
/// (#1283). Claude Code defers vilago's tools, and the prompts name a few,
/// so a model calls one before loading its schema and guesses. MEASURED
/// 2026-10-26 in every Claude Code session of Yuki's agents on base: 83 calls
/// named an argument the tool hasn't got (`take_on`'s `what`, `task_act`'s
/// `action`, `remember`'s `content`, `name`, `description`, `type`), every
/// one before a ToolSearch had loaded that tool. `remember`'s were told
/// "nothing to remember", and at least 4 memories were never stored. Named
/// here, with the tool's parameters, required ones first, a model recovers
/// in one call without the schema.
///
/// One sent empty -- `null`, a blank string, `[]` or `{}` -- says nothing,
/// and is let through, as an empty value is (#1217). A schema without
/// `properties`, or with `additionalProperties: true`, takes anything.
/// `None` when nothing is refused.
pub(crate) fn unknown_arguments(tool: &Tool, args: &Value) -> Option<String> {
    let given = args.as_object()?;
    let props = tool.schema.get("properties")?.as_object()?;
    if tool.schema.get("additionalProperties") == Some(&Value::Bool(true)) {
        return None;
    }
    let says = says_something;
    let unknown: Vec<String> = given
        .iter()
        .filter(|(k, v)| !props.contains_key(*k) && says(v))
        .map(|(k, _)| format!("`{k}`"))
        .collect();
    if unknown.is_empty() {
        return None;
    }
    let required: Vec<&str> = tool
        .schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let params: Vec<String> = required
        .iter()
        .filter(|r| props.contains_key(**r))
        .map(|r| format!("`{r}` (required)"))
        .chain(
            props
                .keys()
                .filter(|k| !required.contains(&k.as_str()))
                .map(|k| format!("`{k}`")),
        )
        .collect();
    let named = match unknown.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    };
    Some(if params.is_empty() {
        let it = if unknown.len() == 1 { "it" } else { "them" };
        format!(
            "{} has no {named}. It takes none: call it again without {it}.",
            tool.name
        )
    } else {
        format!(
            "{} has no {named}. Its parameters are {}: call it again with those.",
            tool.name,
            params.join(", ")
        )
    })
}

/// 64-bit FNV-1a's starting value, for [`Registry::digest`] and
/// [`Registry::prints`].
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// One tool's name, description, schema and hints into an FNV-1a state. The
/// separators are the ones [`Registry::digest`] always used, so a digest
/// stored before [`Registry::prints`] existed compared equal; the hints
/// (#918) moved every digest once, on purpose.
fn fnv_tool(h: &mut u64, t: &Tool) {
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            *h ^= u64::from(*b);
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    feed(t.name.as_bytes());
    feed(&[0]);
    feed(t.description.as_bytes());
    feed(&[0]);
    feed(t.schema.to_string().as_bytes());
    // **And its two hints** (#918), which `tools/list` sends beside the
    // schema: a session that recorded others is not one to resume.
    feed(&[0, u8::from(t.read_only), u8::from(t.destructive)]);
    feed(&[1]);
}

/// **Where an empty value says something** (#1284), so it is given: a
/// tool and one of its optional string properties.
pub(crate) const EMPTY_MEANS: &[(&str, &str)] = &[
    // "Empty string forces prose": the reviewer is told not to guess a
    // language from the file's name.
    ("send_for_review", "language"),
    // On an edit, an empty place or note clears it, which the person reads
    // before their yes ("the place to ").
    ("write_calendar_event", "location"),
    ("write_calendar_event", "description"),
];

/// **An empty value is a value not given** (#1284; #1217 did it for
/// `options`). A model that fills every field sends the ones it doesn't mean
/// as `null`, `""`, `[]` or `0`, and each read as given did what nobody
/// asked: MEASURED, `replaces: 0` stored no memory ("there is no memory
/// #0"); READ FROM SOURCE, `timeout_seconds: 0` killed a command after a
/// second, and a `limit` of 0 listed one. So an optional property -- one
/// the schema doesn't require -- holding `null`, a blank string, an empty
/// array, or `0` where its schema's `minimum` is 1 or more, is taken out
/// before any check or the handler sees the call. A `false` stays: it is a
/// value. So do [`EMPTY_MEANS`], and anything the schema doesn't name.
///
/// `args` with them taken out, or `None` when there are none.
pub(crate) fn without_empties(tool: &Tool, args: &Value) -> Option<Value> {
    let given = args.as_object()?;
    let props = tool.schema.get("properties")?.as_object()?;
    let required = |k: &str| {
        tool.schema
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|r| r.iter().any(|x| x == k))
    };
    let empty = |k: &str, v: &Value| {
        let Some(p) = props.get(k) else {
            return false;
        };
        !required(k)
            && match v {
                Value::Null => true,
                Value::String(s) => s.trim().is_empty() && !EMPTY_MEANS.contains(&(tool.name, k)),
                Value::Array(a) => a.is_empty(),
                Value::Number(n) => {
                    n.as_f64() == Some(0.0)
                        && p.get("minimum")
                            .and_then(Value::as_f64)
                            .is_some_and(|m| m >= 1.0)
                }
                _ => false,
            }
    };
    if !given.iter().any(|(k, v)| empty(k, v)) {
        return None;
    }
    Some(Value::Object(
        given
            .iter()
            .filter(|(k, v)| !empty(k, v))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    ))
}

/// **The longest reason an agent may give** for a request (LLD §3.4).
pub(crate) const MAX_REASON: usize = 500;

/// **An ask is a work row's work done** (#1303). MEASURED in #1279's H14
/// re-measure: on a work row to add a calendar event, gpt-6.1-sol failed the
/// row 3 of 3 once `write_calendar_event` waited on the person's yes --
/// "nothing has been written yet" read as the world resisting -- while three
/// other models closed it 9 of 9. Said at the end of every request whose
/// yes the harness carries out on its own, so the row has nothing left to
/// do; never on one that holds its row and hands it back (`install_tool`,
/// `add_provider`, `site_login`).
pub(crate) const DONE_AT_ONCE: &str = " If you are working a row for this, it is done as far \
     as you go: close the row with a note saying what you did. The harness carries it out from \
     its next pass, and says in the chat how it went.";

/// What a tool says after a request that waits for a yes, a row is told: see
/// [`DONE_AT_ONCE`] for the one that doesn't.
pub(crate) const ASKED_IS_DONE: &str = " If you are working a row for this, asking was its work: \
     close the row -- not fail it -- with a note that it waits on their yes. The harness carries \
     it from there.";

/// The `reason` every request tool takes (#840 PR 3, LLD §3.4).
pub(crate) fn reason_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "string",
        "maxLength": MAX_REASON,
        "description": "Why you are asking, in your own words, for your person to read \
                        beside what the harness checked. At most 500 characters."
    })
}

/// **The agent's reason**, trimmed; none when it gave none. One longer than
/// [`MAX_REASON`] asks nothing.
pub(crate) fn reason_of(args: &serde_json::Value) -> anyhow::Result<Option<String>> {
    let Some(r) = args
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|r| !r.is_empty())
    else {
        return Ok(None);
    };
    let n = r.chars().count();
    if n > MAX_REASON {
        return Err(crate::refused(format!(
            "I cannot ask for that: your reason is {n} characters; keep it to {MAX_REASON}"
        )));
    }
    Ok(Some(r.to_string()))
}

/// **At most this many requests wait per agent** (LLD §3.8, Yuki): any number
/// may, but a card's update log is never pruned by dc-core, so past this the
/// tools refuse.
pub const MAX_WAITING: usize = 20;

/// **Whether this agent has [`MAX_WAITING`] of its own requests waiting
/// already** (#840 PR 3), across every kind it can ask for; asks of it by
/// other agents are theirs (#840 cleanup). `Some` is what to tell the agent.
/// **Refused, from one place, when too many requests wait** (deploy's review
/// of #1227, m4): it answered as done, so an agent asking again and again
/// was never counted.
fn too_many_waiting(ctx: &ToolCtx) -> anyhow::Result<Option<anyhow::Error>> {
    if ctx.questions.open_own(&ctx.instance.agent)? < MAX_WAITING {
        return Ok(None);
    }
    Ok(Some(refused(format!(
        "{MAX_WAITING} requests are waiting on {} already, so nothing was asked. Withdraw one \
         you no longer need, or wait for an answer, then ask again.",
        ctx.person_name(&ctx.instance.human)
    ))))
}

impl Registry {
    /// The tools every instance gets, in the order they are served. Each is
    /// one function in `tools/`, one file per area (#684).
    pub fn standard() -> Self {
        Self {
            tools: vec![
                tools::memory::remember_tool(),
                tools::memory::forget_tool(),
                tools::memory::recall_tool(),
                tools::files::send_file_tool(),
                tools::files::send_for_review_tool(),
                tools::images::generate_image_tool(),
                tools::room::search_room_tool(),
                tools::tasks::who_can_take_work_tool(),
                tools::tasks::assign_task_tool(),
                tools::tasks::take_on_tool(),
                tools::tasks::my_tasks_tool(),
                tools::tasks::room_tasks_tool(),
                tools::tasks::person_tasks_tool(),
                tools::tasks::offer_task_tool(),
                tools::tasks::task_act_tool(),
                tools::files::write_file_tool(),
                tools::files::read_file_tool(),
                tools::files::list_files_tool(),
                tools::run::run_tool(),
                tools::agents::edit_agent_tool(),
                tools::agents::my_agents_tool(),
                tools::agents::install_tool_tool(),
                tools::agents::uninstall_tool_tool(),
                tools::agents::add_provider_tool(),
                tools::agents::agent_config_tool(),
                tools::groups::create_group_tool(),
                tools::groups::change_icon_tool(),
                tools::agents::set_up_tool(),
                tools::agents::draft_connection_tool(),
                tools::personal::sync_calendar_tool(),
                tools::personal::read_calendar_tool(),
                tools::personal::search_mail_tool(),
                tools::personal::read_mail_tool(),
                tools::mail_attachments::save_attachment_tool(),
                tools::personal::bluesky_read_tool(),
                tools::personal::bluesky_messages_tool(),
                tools::personal::write_calendar_event_tool(),
                tools::personal::send_mail_tool(),
                tools::personal::bluesky_post_tool(),
                tools::personal::bluesky_react_tool(),
                tools::personal::bluesky_message_tool(),
                tools::calls::call_person_tool(),
                tools::agents::invite_person_tool(),
                tools::agents::create_agent_tool(),
                tools::schedules::schedule_job_tool(),
                tools::schedules::list_schedules_tool(),
                tools::schedules::delete_schedule_tool(),
                tools::schedules::set_time_zone_tool(),
                // **Reading a group for its person** (#1987, the observer's
                // step 2): offered now that a judge reads what it watches.
                tools::watches::watch_group_tool(),
                tools::agents::read_skill_tool(),
                // **A person's website logins** (#1110 2c): listed once Setup
                // can add one.
                tools::browser::site_login_tool(),
                tools::connections::call_api_tool(),
                // **A bug in vilago itself, reported** (#2078).
                tools::bugs::report_bug_tool(),
                // **vilago's service list, signed** (#2074 PR 3).
                tools::service_list::sign_service_list_tool(),
                // **A file, signed with its person's own key, and a signature
                // checked** (#2112 PR C).
                tools::signing::sign_tool(),
                tools::signing::verify_signature_tool(),
            ],
            unlisted: vec![
                Unlisted {
                    tool: tools::personal::mail_json_tool(),
                    with: "search_mail",
                },
                // **The `chrome` shim's** (#1110 LLD §4.1): kept exactly while
                // `run` is, since agent-browser runs in the CLI's own shell.
                Unlisted {
                    tool: tools::browser::chrome_start_tool(),
                    with: "run",
                },
            ],
            adopted: Vec::new(),
            unshown: Vec::new(),
        }
    }

    /// **Setup's job's tools, and nothing else** (#1808): `read_page`, on
    /// the pasted site within its budget, and `draft_connection` for its one
    /// outcome. No chat, memory, files or connection. Not
    /// [`standard`](Self::standard)'s, so no other turn is offered
    /// `read_page`.
    /// **A call's tools** (#1882): these standard ones, which `only` checks,
    /// and `jot`, which no other phase has. A registry of its own rather than
    /// a tool of `OnACall`'s, as `think_it_over` is, so a call with no
    /// reasoning model behind it has `jot` too (j2 on #1882).
    pub fn call_job(names: &[&str]) -> Self {
        let mut r = Self::standard().only(names);
        r.tools.push(tools::jot::jot_tool());
        r
    }

    /// **A quiet job's run's tools** (#1933): the answer turn's, and
    /// `job_speaks`, which no other phase has. What writes the chat, the
    /// board or the room stays listed and is refused there
    /// ([`QUIET_REFUSES`]), with what to do instead.
    pub fn quiet_run() -> Self {
        let mut r = Self::standard().without(&["assign_task", "who_can_take_work"]);
        r.tools.push(tools::schedules::job_speaks_tool());
        r
    }

    pub fn connect_job() -> Self {
        Self {
            tools: vec![
                tools::connections::read_page_tool(),
                tools::agents::draft_connection_tool(),
            ],
            unlisted: Vec::new(),
            adopted: Vec::new(),
            unshown: Vec::new(),
        }
    }

    /// **A search job's tools, and nothing else** (#1829): `web_search`,
    /// for the person's typed text alone over the install's shared search
    /// connection, then [`connect_job`](Self::connect_job)'s two, reading
    /// from the results. Not [`standard`](Self::standard)'s either.
    pub fn connect_search_job() -> Self {
        Self {
            tools: vec![
                tools::connections::web_search_tool(),
                tools::connections::read_page_search_tool(),
                tools::agents::draft_connection_tool(),
            ],
            unlisted: Vec::new(),
            adopted: Vec::new(),
            unshown: Vec::new(),
        }
    }

    /// The served-but-unlisted tools whose partner is still in `tools`.
    fn keep_unlisted(unlisted: Vec<Unlisted>, tools: &[Tool]) -> Vec<Unlisted> {
        unlisted
            .into_iter()
            .filter(|u| tools.iter().any(|t| t.name == u.with))
            .collect()
    }

    /// **Only the tools served but not listed** (#1205): what a routed turn's
    /// shim endpoint serves -- `chrome_start` and `mail_json`, each still under
    /// its partner's grant, kept only where the partner was -- and no listed
    /// tool, which the turn's own transport serves.
    pub fn unlisted_only(self) -> Self {
        Self {
            tools: Vec::new(),
            unlisted: self.unlisted,
            adopted: Vec::new(),
            unshown: Vec::new(),
        }
    }

    /// Names of the tools served but not listed (#895), for tests and logs.
    pub fn unlisted_names(&self) -> Vec<&'static str> {
        self.unlisted.iter().map(|u| u.tool.name).collect()
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.tools.iter().map(|t| t.name).collect()
    }

    pub fn tools(&self) -> &[Tool] {
        &self.tools
    }

    /// **A turn nobody is in is not offered what only its person, present,
    /// may change** (#2191): every tool whose authority is
    /// [`Authority::OwnerInPerson`].
    ///
    /// **Not shown, and still served**: `call` runs the same gate on one
    /// (refused, as a job's turn is, with the reason), and the list is the
    /// only thing that moves. A tool the harness's own `Authority` names, not
    /// a list written here, so one added later follows.
    pub fn withholding_in_person_tools(mut self) -> Self {
        self.unshown = self
            .tools
            .iter()
            .filter(|t| t.authority == Authority::OwnerInPerson)
            .map(|t| t.name)
            .collect();
        self
    }

    /// **The tools a turn is shown**: [`tools`](Self::tools) less what it
    /// withholds. What `tools/list` lists, and what a routed turn is sent.
    pub fn offered(&self) -> impl Iterator<Item = &Tool> + '_ {
        self.tools
            .iter()
            .filter(|t| !self.unshown.contains(&t.name))
    }

    /// The names of the tools a turn is shown.
    pub fn offered_names(&self) -> Vec<&'static str> {
        self.offered().map(|t| t.name).collect()
    }

    /// **Which tools these are, as one short string** (#421): every tool's
    /// name, description, schema and hints (#918), in order, through 64-bit
    /// FNV-1a, in hex.
    /// Two builds that serve the same tools give the same digest; a changed
    /// description or schema gives another.
    ///
    /// For the spawned CLI, which records a tool's schema in its session the
    /// first time it loads it and keeps that copy on `--resume`. MEASURED on
    /// base, 2026-09-27: after #417 added OpenAI to `add_provider`, j1's and
    /// j2's resumed sessions still held the OpenRouter-only schema, and j2
    /// said there was no OpenAI option. A session is resumed only while this
    /// matches. FNV rather than `DefaultHasher`, whose output Rust does not
    /// promise to keep across releases.
    pub fn digest(&self) -> String {
        let mut h = FNV_OFFSET;
        for t in &self.tools {
            fnv_tool(&mut h, t);
        }
        format!("{h:016x}")
    }

    /// **Each tool's own digest, by name** (#521): what [`digest`](Self::digest)
    /// hashes, one tool at a time.
    ///
    /// MEASURED 2026-09-29 on claude 2.1.280: a resumed session picks up a
    /// tool ADDED since it began, and keeps the description and schema it
    /// recorded for one that CHANGED, with deferred loading on or off. So
    /// whether a session can be resumed depends on the tools it already had,
    /// which this lets the harness compare one by one.
    pub fn prints(&self) -> std::collections::BTreeMap<String, String> {
        self.tools
            .iter()
            .map(|t| {
                let mut h = FNV_OFFSET;
                fnv_tool(&mut h, t);
                (t.name.to_string(), format!("{h:016x}"))
            })
            .collect()
    }

    /// **Only the tools `grant` allows, for a spawned CLI's list** (#589):
    /// what [`Surface::granted`] narrows a routed turn to. MCP `tools/list`
    /// served the whole phase, so a spawned agent was shown tools its grant
    /// refused and learned it only by calling one.
    ///
    /// **Not the enforcement**, as the surface's is not: [`Registry::call`]
    /// still checks the grant on every call.
    ///
    /// **An unreadable definition narrows nothing here.** `Grant::Unreadable`
    /// allows no tool, so filtering by it would serve an empty list, and an
    /// empty list is a changed tool set, which starts a fresh CLI session
    /// (#421) -- one parse error would cost every session its transcript.
    /// The list stays the phase's, and `call` refuses each tool, as before.
    pub fn granted(self, grant: &vilago_core::Grant) -> Self {
        if *grant == vilago_core::Grant::Unreadable {
            return self;
        }
        let tools: Vec<Tool> = self
            .tools
            .into_iter()
            .filter(|t| grant.allows(t.name))
            .collect();
        Self {
            unlisted: Self::keep_unlisted(self.unlisted, &tools),
            adopted: Self::keep_adopted(self.adopted, &tools),
            unshown: self.unshown,
            tools,
        }
    }

    /// The adopted tools whose listing is still in `tools`.
    fn keep_adopted(
        adopted: Vec<(&'static str, Adopted)>,
        tools: &[Tool],
    ) -> Vec<(&'static str, Adopted)> {
        adopted
            .into_iter()
            .filter(|(n, _)| tools.iter().any(|t| t.name == *n))
            .collect()
    }

    /// **A connection's tools, adopted** (Ponto step 9b; #207, #917): listed
    /// and served as the registry's own, [`Authority::OwnerOnly`], and each
    /// call through every check in [`Registry::call`] to
    /// [`ToolCtx::adopted`], which gates it. A name already here -- one of
    /// ours, or another server's -- is numbered `_2`, `_3`, ...
    pub fn with_adopted(mut self, tools: Vec<AdoptedTool>) -> Self {
        for t in tools {
            let mut name = t.name.clone();
            let mut n = 2;
            while self.tools.iter().any(|x| x.name == name) {
                let tail = format!("_{n}");
                let mut b = t.name.clone();
                b.truncate(ADOPTED_NAME_MAX.saturating_sub(tail.len()));
                name = b + &tail;
                n += 1;
            }
            let name = interned(&name);
            self.tools.push(Tool {
                name,
                description: interned(&t.description),
                authority: Authority::OwnerOnly,
                read_only: t.read_only,
                destructive: t.destructive,
                schema: t.schema,
                handler: adopted_has_no_handler,
            });
            self.adopted.push((
                name,
                Adopted {
                    name: name.to_string(),
                    connection: t.connection,
                    tool: t.tool,
                    read_only: t.read_only,
                },
            ));
        }
        self
    }

    /// The adopted tools' names, in order, for tests and logs.
    pub fn adopted_names(&self) -> Vec<&'static str> {
        self.adopted.iter().map(|(n, _)| *n).collect()
    }

    /// Only these tools, by name.
    ///
    /// **A turn with one job is offered the tools for that job and no others.**
    /// The triage call exists to decide whether a message is this agent's and
    /// what work it carries; offering it `remember` or `create_agent` invites
    /// it to do something else with the turn, and MEASURED on the live rig the
    /// failure is not hypothetical -- asked to take work on, an agent wrote
    /// "I'm taking it on" and called nothing at all. Fewer choices is the only
    /// lever that does not depend on the model being good at instructions.
    ///
    /// Narrowing NEVER widens: `call` still runs the same authority gate on
    /// whatever survives, so this cannot grant anything `standard` withholds.
    ///
    /// **A name that is no standard tool is a mistake** (#684): see
    /// [`Registry::known`].
    pub fn only(self, names: &[&str]) -> Self {
        Self::known(names);
        let tools: Vec<Tool> = self
            .tools
            .into_iter()
            .filter(|t| names.contains(&t.name))
            .collect();
        Self {
            unlisted: Self::keep_unlisted(self.unlisted, &tools),
            adopted: Self::keep_adopted(self.adopted, &tools),
            unshown: self.unshown,
            tools,
        }
    }

    /// Everything except these, by name. A name that is no standard tool is a
    /// mistake, as for [`only`](Self::only).
    pub fn without(self, names: &[&str]) -> Self {
        Self::known(names);
        let tools: Vec<Tool> = self
            .tools
            .into_iter()
            .filter(|t| !names.contains(&t.name))
            .collect();
        Self {
            unlisted: Self::keep_unlisted(self.unlisted, &tools),
            adopted: Self::keep_adopted(self.adopted, &tools),
            unshown: self.unshown,
            tools,
        }
    }

    /// **Panics in a debug build on a name that is no standard tool** (#684).
    ///
    /// The lists passed to [`only`](Self::only) and
    /// [`without`](Self::without) live in the `vilago` crate (each phase's
    /// tools, a call's tools), and nothing else checks them. A tool renamed
    /// here left `without(&["old_name"])` naming nothing, which offered the
    /// renamed tool again with no error; and `only` simply lost it. Every
    /// test is a debug build, so the gate finds such a name; a release build
    /// drops it, as it always did, rather than stop the harness over a list.
    fn known(names: &[&str]) {
        if cfg!(debug_assertions) {
            let standard = Self::standard();
            let unknown: Vec<&str> = names
                .iter()
                .copied()
                .filter(|n| !standard.tools.iter().any(|t| t.name == *n))
                .collect();
            assert!(unknown.is_empty(), "not a standard tool: {unknown:?}");
        }
    }

    /// The shared choke point. **Every transport calls this**, so the authority
    /// check cannot be bypassed by reaching the handler another way.
    pub fn call(&self, ctx: &ToolCtx, name: &str, args: &Value) -> Outcome {
        self.call_coded(ctx, name, args).0
    }

    /// [`call`](Self::call), and for a refusal its code (#1217), for the
    /// turn's guard: the name of one this decides itself, or where a handler
    /// made it ([`refused`]), so two refusals for one reason share it whatever
    /// names or counts their words carry.
    pub fn call_coded(&self, ctx: &ToolCtx, name: &str, args: &Value) -> (Outcome, Option<String>) {
        // **A listed tool, or a served-but-unlisted one under its partner's
        // grant** (#895). Found here and then checked by exactly the code below,
        // so an unlisted tool has no path of its own past the gate.
        let (tool, granted_as) = match self.tools.iter().find(|t| t.name == name) {
            Some(t) => (t, name),
            None => match self.unlisted.iter().find(|u| u.tool.name == name) {
                Some(u) => (&u.tool, u.with),
                None => {
                    return (
                        Outcome::Failed {
                            reason: format!("no such tool: {name}"),
                        },
                        None,
                    )
                }
            },
        };
        // **An empty value is a value not given** (#1284), for every check
        // below and the handler.
        let cleaned = without_empties(tool, args);
        let args = cleaned.as_ref().unwrap_or(args);
        // **And a guessed field name is taken as the real one** (#2192), before
        // any check reads the arguments.
        let guessed = with_guesses(tool, args);
        let args = guessed.as_ref().unwrap_or(args);
        // **Before the authority check, and before the handler.** Whether an
        // agent has a tool at all is a prior question to who asked for it: an
        // ungranted tool is not theirs to run for anybody, the owner included.
        if !ctx.grant.allows(granted_as) {
            return coded(
                "not-granted",
                Outcome::Refused {
                    reason: ctx.grant.refusal(granted_as),
                },
            );
        }
        // **A quiet run reads, says what it found, and changes nothing
        // else** (#1933; j2 on #1967): nobody sees it run. Whoever it runs
        // as, and before who asked, so it's told the quiet run's reason.
        // **And it sends, posts, writes or rings nothing for its person
        // before the line that says why** (Yuki, 23 Nov). See
        // [`quiet_refusal`].
        if let Some(run) = &ctx.quiet {
            if let Some((code, reason)) = quiet_refusal(
                name,
                granted_as,
                tool.read_only,
                run.spoke_news(),
                &ctx.person_name(&ctx.instance.human),
            ) {
                return coded(code, Outcome::Refused { reason });
            }
        }
        let owner_needed = matches!(
            tool.authority,
            Authority::OwnerOnly | Authority::OperatorOnly | Authority::OwnerInPerson
        );
        // **But a visitor's own jobs, through an envoy** (#971 PR 4b; Yuki,
        // 2026-10-26 and 2026-10-27): setting one up, and taking down one of
        // theirs, asked in person. Nothing else that needs the person opens
        // for them.
        let visitors_jobs =
            matches!(name, "schedule_job" | "delete_schedule") && ctx.for_a_visitor_in_person();
        if owner_needed && ctx.requester != Requester::Owner && !visitors_jobs {
            let who = match &ctx.requester {
                Requester::Other { address, .. } => address.clone(),
                Requester::System => "a scheduled action".into(),
                Requester::Owner => unreachable!(),
            };
            // **And what to do instead** (#1279): with no next step a model
            // retries the same call until the turn's guard withholds it.
            let person = ctx.person_name(&ctx.instance.human);
            return coded(
                "owner-only",
                Outcome::Refused {
                    reason: format!(
                    "{name} may only be used at the request of {person}; this turn was triggered \
                     by {who}, so it is refused for all of this turn. Do the rest without it, and \
                     say what it was for: {person} can ask for it."
                ),
                },
            );
        }
        // **And present, for what changes their standing setup** (#915): a
        // fired job, or work it handed on, reads as them but does not change
        // what they set up.
        if tool.authority == Authority::OwnerInPerson && ctx.unattended {
            return coded(
                "unattended",
                Outcome::Refused {
                    reason: format!(
                        "{name} changes what {} has set up, and this turn was started by a \
                     scheduled job, not by them. Tell them what you would change, and \
                     they can ask for it in person.",
                        ctx.person_name(&ctx.instance.human)
                    ),
                },
            );
        }
        // **And not on a ring note, for what it reaches** (#1023, Yuki
        // 2026-10-18): a note from a ring is only as strong as the link that
        // brought it, so it reads nothing private and takes nothing back
        // until the person asks in a typed message. What it remembers is
        // marked as its own (#1508). `granted_as`, so a tool
        // served under another's grant (`mail_json`) is refused as that one.
        // **Nor a connection's tool** (#1515 S1; the Ponto design: a ring
        // note "gets no connections", as `call_api` is refused it). Adopted
        // ones are named `<connection>__<tool>`, so no list names them, and
        // the turn runs as its person, whom `may_use` lets in.
        if ctx.reduced()
            && (REDUCED_REFUSES.contains(&name)
                || REDUCED_REFUSES.contains(&granted_as)
                || self.adopted.iter().any(|(n, _)| *n == tool.name))
        {
            return coded(
                "ring-note",
                Outcome::Refused {
                    reason: format!(
                    "{name} isn't used on a note from {}'s ring; ask me in a typed message here.",
                    ctx.person_name(&ctx.instance.human)
                ),
                },
            );
        }
        // **And nothing added once a visitor was asked for mid-turn** (#971
        // R3b): the turn began with its person's own things, so a row, a
        // note, a file or the group's picture waits. The list first.
        if (VISITOR_HOLDS.contains(&name) || VISITOR_HOLDS.contains(&granted_as))
            && ctx.visitor_arrived()
        {
            return coded(
                "visitor-arrived",
                Outcome::Refused {
                    reason: format!(
                        "{name} isn't used now: a visitor was asked for here while I was working, \
                     and I began with {}'s own things, so what I'd add here waits. Ask me again.",
                        ctx.person_name(&ctx.instance.human)
                    ),
                },
            );
        }
        // **And nothing of the person's in front of a visitor** (#971 R3, Yuki
        // 2026-10-23): in a group with a visitor, or one about to be made,
        // what reaches the person's own things is refused, whoever asks, the
        // person too. The list first, so most calls read no file.
        // `granted_as`, as above.
        let envoy_keeps = ctx.envoy()
            && (ENVOY_KEEPS_WITH_A_VISITOR.contains(&name)
                || ENVOY_KEEPS_WITH_A_VISITOR.contains(&granted_as));
        if !envoy_keeps
            && (VISITOR_REFUSES.contains(&name) || VISITOR_REFUSES.contains(&granted_as))
            && ctx.visitor_here()
        {
            return coded(
                "visitor-here",
                Outcome::Refused {
                    reason: format!(
                        "{name} isn't used while a visitor is in this group: it reaches {}'s own \
                     things. Ask me in our one-to-one.",
                        ctx.person_name(&ctx.instance.human)
                    ),
                },
            );
        }
        // **And never an envoy's local or personal tools** (#971 §4.2, Yuki
        // 2026-10-19): it talks, searches the web, keeps tasks and jobs, and
        // remembers its groups. `granted_as`, as above. An allow-list
        // (deploy's review of #1128, M1): a tool on neither list is refused.
        if ctx.envoy() && !(ENVOY_ALLOWS.contains(&name) && ENVOY_ALLOWS.contains(&granted_as)) {
            return coded(
                "envoy-tool",
                Outcome::Refused {
                    reason: format!(
                        "{name} isn't something an envoy does: it has no local tools, mail, \
                     calendar, Bluesky or calls, none of its person's list, and no files but \
                     its notes."
                    ),
                },
            );
        }
        // **And nothing kept from a direct chat** (#971 §4.3), with anyone.
        if ctx.envoy()
            && ctx.conv.is_direct()
            && (ENVOY_NOT_IN_DIRECT.contains(&name) || ENVOY_NOT_IN_DIRECT.contains(&granted_as))
        {
            return coded(
                "envoy-direct",
                Outcome::Refused {
                    reason: format!(
                        "{name} isn't used here: an envoy keeps no memory from a one-to-one, \
                     only of what it learns in its groups."
                    ),
                },
            );
        }
        // **An envoy writes only Markdown, in its notes for this chat** (#971
        // PR 3c, LLD 4.3): not the room's or a share folder, nor anything but
        // `.md`. Reading the room's folder, where an attachment is, stays.
        if ctx.envoy() && granted_as == "write_file" {
            let flag = |k: &str| args.get(k).and_then(Value::as_bool).unwrap_or(false);
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            let reason = if flag("shared") || flag("share") {
                Some("an envoy writes only in its notes for this chat, not another folder")
            } else if !path.to_ascii_lowercase().ends_with(".md") {
                Some("an envoy writes only Markdown notes, files ending in .md")
            } else {
                None
            };
            if let Some(why) = reason {
                return coded(
                    "envoy-write",
                    Outcome::Refused {
                        reason: format!("write_file isn't used that way: {why}."),
                    },
                );
            }
        }
        // **And the owner must be the operator** (#686): only the first
        // person on the install may invite others.
        if tool.authority == Authority::OperatorOnly && !ctx.humans.is_operator(&ctx.instance.human)
        {
            let operator = ctx
                .humans
                .operator()
                .and_then(|o| ctx.humans.humans.iter().find(|h| h.id == *o))
                .map(|h| h.display.clone())
                .unwrap_or_else(|| "the person who runs this install".into());
            return coded(
                "operator-only",
                Outcome::Refused {
                    reason: format!(
                        "only {operator}, who runs this install, can do this ({name}); ask them."
                    ),
                },
            );
        }
        // **An argument the tool doesn't have, named with the ones it has**
        // (#1283): once the call may run at all, and before the handler.
        if let Some(reason) = unknown_arguments(tool, args) {
            return coded("unknown-argument", Outcome::Refused { reason });
        }
        // **What a reduced turn moves stays reduced** (#1023): the rows this
        // call raised or touched -- its own handle's writes, exactly -- are
        // marked, so work on them later runs as this turn did.
        // **Fail closed** (deploy's review of #1111): where no mark can be
        // kept, nothing is done; a mark that fails after the act is held in
        // memory as one, and the call says so.
        let reduced = ctx.reduced();
        if reduced {
            if let Err(e) = ctx.tasks.can_mark() {
                return coded("ring-mark", Outcome::Refused {
                    reason: format!(
                        "Nothing was done: what a note from {}'s ring changes couldn't be kept as the \
                         ring's ({e:#}). Ask me in a typed message here.",
                        ctx.person_name(&ctx.instance.human)
                    ),
                });
            }
        }
        let out = match self.adopted.iter().find(|(n, _)| *n == tool.name) {
            // **An adopted tool goes to the harness's hook** (Ponto step 9b),
            // after every check above: it has no handler of its own.
            Some((_, a)) => match &ctx.adopted {
                Some(run) => run(ctx, a, args),
                None => Err(refused(format!(
                    "{name} is a connection's tool, and this turn can't reach it."
                ))),
            },
            None => (tool.handler)(ctx, args),
        };
        if reduced {
            if let Err(e) = ctx.tasks.mark_reduced(&ctx.tasks.touched()) {
                return (
                    Outcome::Failed {
                        reason: format!(
                        "this was done, but its mark as a ring note's couldn't be written ({e:#}); \
                         it is held as one until the harness restarts"
                    ),
                    },
                    None,
                );
            }
        }
        // **A key handed in, masked in what the tool says** (Ponto step 8d).
        let (o, code) = outcome_of(out);
        let o = match &ctx.masked {
            None => o,
            Some(m) => match o {
                Outcome::Ok(s) => Outcome::Ok(m(&s)),
                Outcome::Refused { reason } => Outcome::Refused { reason: m(&reason) },
                Outcome::Failed { reason } => Outcome::Failed { reason: m(&reason) },
            },
        };
        (o, code)
    }
}

/// **What a handler's result comes to** (#1217): done, refused with its code,
/// or failed. [`Registry::call_coded`] says it of every handler's; a test of a
/// hook in the harness that answers for a tool says it of the hook's.
pub fn outcome_of(out: Result<String>) -> (Outcome, Option<String>) {
    match out {
        Ok(s) => (Outcome::Ok(s), None),
        Err(e) => match e.downcast_ref::<Refusal>() {
            // Its code is where it was made (#1217). Its words are the
            // whole chain, as a failure's are: a refusal a caller gave
            // context to keeps it.
            Some(r) => (
                Outcome::Refused {
                    reason: format!("{e:#}"),
                },
                Some(r.code()),
            ),
            None => (
                Outcome::Failed {
                    reason: format!("{e:#}"),
                },
                None,
            ),
        },
    }
}

impl Default for Registry {
    fn default() -> Self {
        Self::standard()
    }
}

/// Builds the context for one call. A closure because the context is per-turn
/// (who asked, which room, what the audience was) while the registry is not.
pub type CtxFn = Box<dyn Fn() -> ToolCtx + Send + Sync>;

/// What `sync_calendar` calls: the harness syncing the person's calendars,
/// and what to tell the agent.
///
/// **Every hook here is given the account the agent named** (#985), as it
/// named it, or `None`; the harness resolves it against the person's linked
/// accounts and refuses one that is not.
pub type CalendarSync = std::sync::Arc<dyn Fn(Option<&str>) -> Result<String> + Send + Sync>;

/// What `read_calendar` calls (#853): the harness reading the person's
/// calendar from `from` ("today" or `YYYY-MM-DD`) for `days` days, from the
/// last sync, and what to tell the agent.
pub type CalendarRead =
    std::sync::Arc<dyn Fn(&str, u32, Option<&str>) -> Result<String> + Send + Sync>;

/// What `send_mail` calls before it asks: the harness filling in the
/// person's own address as the From (#471).
pub type MailPrepare = std::sync::Arc<
    dyn Fn(vilago_core::actions::MailSend, Option<&str>) -> Result<vilago_core::actions::MailSend>
        + Send
        + Sync,
>;
/// What the mail tools ask the harness (#449, #2324).
#[derive(Debug, PartialEq, Eq)]
pub enum MailAsk {
    Search {
        query: String,
        limit: u32,
    },
    Read {
        message_id: String,
    },
    /// The harness supplies the chat folder. No tool argument chooses it.
    SaveAttachment {
        message_id: String,
        index: usize,
        room: PathBuf,
    },
    /// **The same search in mxr's own JSON** (#895): `{"results":
    /// [{message_id, from, subject, date}], "total"}`, for the sandbox's `mxr
    /// search`.
    SearchJson {
        query: String,
        limit: u32,
    },
    /// **One message's text in mxr's `cat` JSON** (#895): `{"text_plain"}`,
    /// with the strangers' warning beside it.
    Body {
        message_id: String,
    },
    /// **The person's mail health in mxr's `status` JSON** (#895):
    /// `total_messages`, `accounts` and `sync_statuses`, of their account only.
    Status,
}

/// The harness answering a [`MailAsk`] for the turn's person, in words the
/// turn can use.
pub type MailRead = std::sync::Arc<dyn Fn(MailAsk, Option<&str>) -> Result<String> + Send + Sync>;

/// What [`ToolCtx::adopted`] runs: the call, the adopted tool it is to, and
/// its arguments, after every check in [`Registry::call`].
/// What masks a tool's words (Ponto step 8d): see [`ToolCtx::masked`].
pub type Masks = std::sync::Arc<dyn Fn(&str) -> String + Send + Sync>;

/// **A `call_api` request**, as the agent asked it (Ponto step 7).
#[derive(Clone, Debug)]
pub struct CallApi {
    /// The connection's id.
    pub connection: String,
    pub method: String,
    /// The full address, on one of the connection's hosts.
    pub url: String,
    /// The agent's own, never the key's.
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// The harness making a [`CallApi`] for the turn's person.
pub type CallApiRun = std::sync::Arc<dyn Fn(&ToolCtx, &CallApi) -> Result<String> + Send + Sync>;

/// **A `report_bug` request**, as the agent asked it (#2078), checked for
/// shape and place by the tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BugAsk {
    /// The repo's open issues that match.
    Search { words: String },
    /// A new issue.
    File {
        title: String,
        body: String,
        reason: Option<String>,
    },
    /// A comment on an open issue.
    Add {
        issue: u64,
        body: String,
        reason: Option<String>,
    },
}

/// The harness answering a [`BugAsk`] for the turn's person.
pub type ReportBugRun = std::sync::Arc<dyn Fn(&ToolCtx, &BugAsk) -> Result<String> + Send + Sync>;
/// **A service list to sign** (#2074 PR 3), as `sign_service_list` read it:
/// the agent's folder it's in, its path beneath that, its name, its bytes.
#[derive(Clone, Debug)]
pub struct ListToSign {
    pub root: PathBuf,
    pub rel: PathBuf,
    pub name: String,
    pub bytes: Vec<u8>,
}

/// The harness signing a [`ListToSign`] for the turn's person.
pub type SignListRun =
    std::sync::Arc<dyn Fn(&ToolCtx, &ListToSign) -> Result<String> + Send + Sync>;

/// **A file to sign with its person's own key** (#2112 PR C), as `sign`
/// read it: the agent's folder it's in, its path beneath that, its name,
/// where it is in words, and its bytes.
#[derive(Clone, Debug)]
pub struct FileToSign {
    pub root: PathBuf,
    pub rel: PathBuf,
    pub name: String,
    pub place: String,
    pub bytes: Vec<u8>,
}

/// The harness asking its person to sign a [`FileToSign`].
pub type SignFileRun =
    std::sync::Arc<dyn Fn(&ToolCtx, &FileToSign) -> Result<String> + Send + Sync>;

/// **A public key of a person on this install** (#2112 PR C), and who it
/// is, in words: "Yuki's signing key, the one he has now", or "an earlier
/// signing key of Yuki's, forgotten on 1 Dec 2026".
#[derive(Clone, Debug)]
pub struct KnownKey {
    pub key: [u8; 32],
    pub who: String,
}

/// **An OpenPGP signature to check** (#2112 PR D), as `verify_signature`
/// read it: the file (or, with no `signature`, the signed message itself),
/// the signature file if there is one, and a public key file if one was
/// given -- each with its name.
#[derive(Clone, Debug)]
pub struct OpenPgpAsk {
    pub name: String,
    pub bytes: Vec<u8>,
    pub signature: Option<(String, Vec<u8>)>,
    pub key: Option<(String, Vec<u8>)>,
}

/// The harness checking an [`OpenPgpAsk`] against the keys its agents know
/// from their chats, and saying what it found, in words.
pub type OpenPgpCheckFn = std::sync::Arc<dyn Fn(&OpenPgpAsk) -> String + Send + Sync>;

/// **The rows an agent's other work turns are running** (#2256 PR 4, D10):
/// the harness's dispatcher knows them; this crate doesn't.
pub type SiblingsFn = std::sync::Arc<dyn Fn() -> Vec<vilago_core::TaskId> + Send + Sync>;

/// The harness listing every [`KnownKey`]: public halves only.
pub type KnownKeysFn = std::sync::Arc<dyn Fn() -> Vec<KnownKey> + Send + Sync>;

/// **A person's rows as their seat card has them** (#2080; j2 on #2096): their
/// own items, and the rows in the chats they're in. Only the harness can ask
/// dc-core who is in a chat, so it hands them over.
pub type SeatRowsFn = std::sync::Arc<dyn Fn() -> Result<Vec<vilago_core::Row>> + Send + Sync>;

/// **What Setup's job asks of the harness** (#1808).
#[derive(Clone, Debug, PartialEq)]
pub enum ConnectCall {
    /// Read one page: on the pasted link's site, or a docs site one of its
    /// pages links to, within the job's budget.
    ReadPage { url: String },
    /// **Its outcome, a draft**: `draft_connection`'s arguments.
    Draft(Value),
    /// **Its outcome, that it can't be connected**: one of the reasons
    /// `draft_connection`'s `cant_connect` lists, and a sentence on why.
    Cant { reason: String, why: String },
    /// **A search job's one search** (#1829): for the person's typed text,
    /// which the harness holds, so the call carries nothing of the agent's.
    WebSearch,
}

/// The harness answering a [`ConnectCall`] for the turn's job.
pub type ConnectRun = std::sync::Arc<dyn Fn(&ToolCtx, ConnectCall) -> Result<String> + Send + Sync>;

/// **A quiet job's run, as its tools see it** (#1933): the job, and what
/// `job_speaks` said, at most once. The harness posts that line when the
/// turn ends, before the drains put up any card a proposal made after it.
#[derive(Debug)]
pub struct QuietRun {
    pub job: vilago_core::ScheduleId,
    said: std::sync::Mutex<Option<JobSaid>>,
}

/// **What a quiet run said** (#1933): its kind, `news`, `trouble` or
/// `done`, and its line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSaid {
    pub kind: String,
    pub message: String,
}

impl QuietRun {
    pub fn new(job: vilago_core::ScheduleId) -> Self {
        Self {
            job,
            said: std::sync::Mutex::new(None),
        }
    }

    /// What it said, if it did.
    pub fn said(&self) -> Option<JobSaid> {
        self.said.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Whether it has said news: what a proposal or a call waits for.
    pub fn spoke_news(&self) -> bool {
        self.said().is_some_and(|s| s.kind == "news")
    }

    /// Keep what it says, unless it said something already: `false` then,
    /// and the first is kept.
    pub fn say(&self, said: JobSaid) -> bool {
        let mut kept = self.said.lock().unwrap_or_else(|e| e.into_inner());
        if kept.is_some() {
            return false;
        }
        *kept = Some(said);
        true
    }
}

/// **What a command a call runs is given** (#1526): see
/// [`ToolCtx::commands`]. Held as long as the command is: its grant, its
/// AWS profiles and its SSH broker go when this is dropped.
#[derive(Clone, Default)]
pub struct Commands {
    pub environment: Vec<(String, String)>,
    pub wall: Option<Wall>,
    /// The grant's own paths, read with their sockets ([`ToolCtx::grant_paths`]).
    pub grant_paths: Vec<PathBuf>,
    pub keep: Vec<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
}

/// The harness setting a [`Commands`] up, for the call that asks.
pub type CommandsFn = std::sync::Arc<dyn Fn() -> Commands + Send + Sync>;

/// The harness making a turn's pay gate (#2040), from the turn's context.
pub type PayHook = std::sync::Arc<
    dyn Fn(&ToolCtx) -> std::sync::Arc<dyn vilago_browser::pay::PayGate> + Send + Sync,
>;

pub type AdoptedRun =
    std::sync::Arc<dyn Fn(&ToolCtx, &Adopted, &Value) -> Result<String> + Send + Sync>;

/// **Which connection's tool an adopted one is** (Ponto step 9b): what the
/// harness's hook calls, by the tool's own name on its server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adopted {
    /// The name it's called by here, `linear__create_issue`, as numbered.
    pub name: String,
    pub connection: String,
    pub tool: String,
    /// The server's `readOnlyHint`: its word, which the harness takes only
    /// where the person trusts that server's marks.
    pub read_only: bool,
}

/// **A connection's tool, to adopt** ([`Registry::with_adopted`]): its name
/// as the harness gives it (`<connection>__<tool>`), its description already
/// labelled as the server's, its schema and hints.
#[derive(Clone, Debug, PartialEq)]
pub struct AdoptedTool {
    pub name: String,
    pub description: String,
    pub schema: Value,
    pub read_only: bool,
    pub destructive: bool,
    pub connection: String,
    pub tool: String,
}

/// **The longest name an adopted tool gets**, numbered or not: a Claude CLI
/// calls ours `mcp__vilago__<name>`, and a tool's name is at most 64
/// characters.
pub const ADOPTED_NAME_MAX: usize = 48;

/// **A string kept for good**, once per distinct value: an adopted tool's
/// name and description, which the registry holds as `&'static str` as it
/// does its own. Bounded by the distinct tools the install's servers have
/// listed.
fn interned(s: &str) -> &'static str {
    static ALL: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<&'static str>>> =
        std::sync::LazyLock::new(Default::default);
    let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = all.get(s) {
        return k;
    }
    let k: &'static str = Box::leak(s.to_string().into_boxed_str());
    all.insert(k);
    k
}

/// An adopted tool's handler, which is never called: [`Registry::call`]
/// sends an adopted tool to [`ToolCtx::adopted`].
fn adopted_has_no_handler(_: &ToolCtx, _: &Value) -> Result<String> {
    Err(refused(
        "this is a connection's tool, which only the harness runs",
    ))
}

/// **The wall round a turn's commands** (Ponto step 16b), as the harness
/// puts it up: `run` starts each in a network namespace of its own, and
/// `chrome_start` tells agent-browser the port its Chrome is reached on
/// there.
#[derive(Clone)]
pub struct Wall {
    /// The port the namespace's loopback listens on: the proxy's, so
    /// `HTTPS_PROXY` is unchanged. Chrome's relay is reached there too.
    pub port: u16,
    /// Where the harness takes each connection.
    pub serve: vilago_sandbox::netns::Serve,
}

impl std::fmt::Debug for Wall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wall").field("port", &self.port).finish()
    }
}

/// **What `site_login` asks the harness** (#1110 LLD §4.5).
/// **What a routed turn's `run` is given to reach the harness's shims**
/// (#1205; Yuki, 2026-10-23: capabilities for every provider type): read-only
/// grants, the shims first on its PATH, and the names its environment
/// carries -- this turn's pointer, agent-browser's browser and session.
#[derive(Clone, Debug, PartialEq)]
pub struct RunShims {
    /// Folders granted read-only, sockets included: the instance's socket
    /// folder.
    pub sockets: Vec<PathBuf>,
    /// Folders granted read-only: this turn's own pointer folder, the shims,
    /// and the harness's binary's folder.
    pub read: Vec<PathBuf>,
    /// Put first on PATH: the shims.
    pub path_first: PathBuf,
    /// Its environment's names.
    pub env: Vec<(String, String)>,
}

pub struct SiteAsk {
    /// **The turn's browser is one the harness starts** (#1205): a routed
    /// turn's with its shim endpoint.
    pub harness_browser: bool,
    /// The website, as its address or its domain.
    pub site: String,
    pub action: SiteAction,
    /// The key this turn's browsers are kept under ([`chromes_turn`]).
    pub key: String,
    /// The row a work turn is on.
    pub row: Option<String>,
    /// Where the request came from, as the room is called.
    pub from: String,
    /// **The room the turn is in** (#1201): where an ask to add a login is
    /// raised.
    pub conv: vilago_core::ConvId,
}

/// **What a `site_login` call asks** (agent-driven logins, LLD 2026-10-24):
/// the agent logs in itself; the harness keeps the password and the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SiteAction {
    /// The kept session, if any, and the username and how to log in.
    Open,
    /// The password typed into the focused password box, never shown.
    Password,
    /// A sign-in code asked of the person, inside the turn.
    Code,
    /// The site's own cookies kept, for later turns.
    Keep,
    /// The login didn't go through: the site refused the username or
    /// password, or something else stopped it, in the site's words.
    Failed { refused: bool, said: String },
}

/// The harness answering a [`SiteAsk`] for the turn's person.
pub type SiteLogin = std::sync::Arc<dyn Fn(SiteAsk) -> Result<String> + Send + Sync>;

/// What the Bluesky write tools call before they ask (#892 PR 3a): the
/// harness looking up what the request names, and filling in its `ready`.
pub type BlueskyPrepare = std::sync::Arc<
    dyn Fn(
            vilago_core::actions::Action,
            Vec<Vec<u8>>,
            Option<&str>,
        ) -> Result<vilago_core::actions::Action>
        + Send
        + Sync,
>;

/// What `bluesky_read` and `bluesky_messages` ask the harness (#892 PR 2).
#[derive(Debug, PartialEq, Eq)]
pub enum BlueskyAsk {
    Timeline {
        limit: u32,
    },
    Notifications {
        limit: u32,
    },
    Search {
        query: String,
        limit: u32,
    },
    /// One post and its replies: an `at://` ref or a bsky.app link.
    Thread {
        post: String,
        limit: u32,
    },
    /// Someone's profile and recent posts, by handle or DID.
    Profile {
        who: String,
        limit: u32,
    },
    /// The person's DM conversations, latest first.
    Conversations {
        limit: u32,
    },
    /// One conversation's recent messages, by the other side's handle.
    Messages {
        with: String,
        limit: u32,
    },
}

/// The harness answering a [`BlueskyAsk`] for the turn's person, in words
/// the turn can use (#892 PR 2).
pub type BlueskyRead =
    std::sync::Arc<dyn Fn(BlueskyAsk, Option<&str>) -> Result<String> + Send + Sync>;

/// What `write_calendar_event` calls before it asks: the harness looking the
/// calendar and event up on Google (#447). The write comes back with the
/// calendar's own name and, for an edit or delete, what the event is now.
pub type CalendarPrepare = std::sync::Arc<
    dyn Fn(
            vilago_core::actions::CalendarWrite,
            Option<&str>,
        ) -> Result<vilago_core::actions::CalendarWrite>
        + Send
        + Sync,
>;

/// Watches every call and its outcome. Both transports take one, so what gets
/// recorded does not depend on which runtime an agent happens to run.
/// Watches every call: its tool, its arguments (`Null` for a withheld
/// tool's record, which is no call), and what it came to. The arguments are
/// for the harness's record of a work turn (#1821).
pub type ObserveFn = Box<dyn Fn(&str, &Value, &Outcome) + Send + Sync>;

/// The registry as a [`vilago_core::ToolSurface`] — the projection a **routed**
/// runtime uses.
///
/// The MCP server is the other projection of the same registry. Both land in
/// [`Registry::call`], which is where the authority gate lives, so neither can
/// reach a handler without passing it. That is the whole reason this type is
/// thin: if it did any of its own checking, the two transports would drift and
/// the policy would hold for some agents and not others.
/// The tools that END an attempt, so a turn can always say what came of it.
///
/// `task_act` alone. `assign_task` creates work rather than finishing it, and
/// reserving budget for creating more work is the opposite of the point.
const RECORDING_TOOLS: [&str; 1] = ["task_act"];

pub struct Surface {
    registry: Registry,
    ctx: CtxFn,
    observe: ObserveFn,
    defs: Vec<vilago_core::ToolDef>,
    /// [`defs`](Self::defs) filtered to [`RECORDING_TOOLS`], rendered once
    /// beside it because `list_within` returns a borrow and cannot build one.
    recording: Vec<vilago_core::ToolDef>,
    /// **Whether this turn may offer the provider's own web search** (#1119;
    /// [`Surface::searching`]).
    may_search: bool,
    /// **How many searches the provider said ran for this turn** (#1119).
    searched: std::sync::atomic::AtomicU32,
}

impl Surface {
    /// **Each tool whole**, as the MCP server lists it: a call's surface
    /// (`calls.rs`). Its voice model is sent its tools once, when the session
    /// starts, and a call wasn't measured with the short ones (j2 on #1877).
    pub fn new(registry: Registry, ctx: CtxFn) -> Self {
        let defs = registry.offered().map(routed::whole).collect();
        Self::with_defs(registry, ctx, defs)
    }

    /// **A routed turn's surface** (#1737): each of the harness's own tools
    /// to its first sentence, and the rules kept whole, as `routed` says. A
    /// routed turn (`turn.rs`, `On::Given`) is sent them on every round.
    pub fn routed(registry: Registry, ctx: CtxFn) -> Self {
        let defs = routed_defs(&registry);
        Self::with_defs(registry, ctx, defs)
    }

    fn with_defs(registry: Registry, ctx: CtxFn, defs: Vec<vilago_core::ToolDef>) -> Self {
        // Rendered once. The registry is fixed for the life of an instance, and
        // a routed adapter asks for this on every turn.
        let recording = defs
            .iter()
            .filter(|d| RECORDING_TOOLS.contains(&d.name.as_str()))
            .cloned()
            .collect();
        Self {
            registry,
            ctx,
            observe: Box::new(|_, _, _| {}),
            defs,
            recording,
            may_search: false,
            searched: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// **And may offer the provider's own web search, when `may`** (#1119):
    /// [`vilago_core::WEB_SEARCHES_PER_REQUEST`] a request, until the turn
    /// has made [`vilago_core::WEB_SEARCHES_PER_TURN`], and never more than
    /// it has left. Who may is the harness's to say, by the turn's phase, the
    /// agent's grant and whether it's a ring note's (`turn.rs`); the adapter
    /// offers it only where the provider runs one (`vilago-openai`).
    pub fn searching(mut self, may: bool) -> Self {
        self.may_search = may;
        self
    }

    /// **How many searches the provider said ran for this turn** (#1119),
    /// for its log line.
    pub fn searches(&self) -> u32 {
        self.searched.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Watch every call, the way the MCP server does.
    ///
    /// Parity is the point: a tool that is recorded on one runtime and silent
    /// on another is the same defect as a tool that works on one and refuses on
    /// the other.
    pub fn observing(mut self, f: ObserveFn) -> Self {
        self.observe = f;
        self
    }
}

impl Surface {
    /// Narrow what is OFFERED to what this agent's definition grants.
    ///
    /// **Not the enforcement.** [`Registry::call`] is, because a tool the model
    /// never saw is still a tool it can name, and because the spawned CLI
    /// fetches its list over MCP and could be pointed at a stale one. This is
    /// so a model is not shown a capability it will be refused for using --
    /// which costs it a call out of a budget whose last two are already spoken
    /// for, and reads to an agent as the harness malfunctioning.
    pub fn granted(mut self, grant: &vilago_core::Grant) -> Self {
        self.defs.retain(|d| grant.allows(&d.name));
        self.recording.retain(|d| grant.allows(&d.name));
        self
    }
}

impl vilago_core::ToolSurface for Surface {
    fn list(&self) -> &[vilago_core::ToolDef] {
        &self.defs
    }

    fn list_within(&self, left: u32) -> &[vilago_core::ToolDef] {
        if left > vilago_core::RESERVED_FOR_RECORDING {
            &self.defs
        } else {
            // Empty when this phase has no way to record anything -- triage
            // carries `assign_task` and `room_tasks` and neither ends a row.
            // An empty list means no tools are offered, which is what the
            // ceiling already did, so a phase with nothing to reserve for is
            // unchanged.
            &self.recording
        }
    }

    fn call(&self, name: &str, args: &Value) -> vilago_core::Told {
        // **Never an unlisted tool** (#1110 PR 2 gate 9): those are for a
        // spawned CLI's own commands over its tool socket, which a routed
        // turn has none of. A Chrome a routed turn started would outlive it.
        let _reply;
        let (outcome, code) = if self.registry.unlisted_names().contains(&name) {
            (
                Outcome::Refused {
                    reason: format!(
                        "{name} isn't offered here: it's for an agent's own command-line tools"
                    ),
                },
                Some("unlisted".to_string()),
            )
        } else {
            let ctx = (self.ctx)();
            _reply = ctx.move_reply(name, args);
            self.registry.call_coded(&ctx, name, args)
        };
        (self.observe)(name, args, &outcome);
        // The reason, whether it succeeded, was refused or failed. The model is
        // told the same thing either way; losing the reason is n-way's #1069.
        // What it came to goes with it, for the turn's guard (#1217).
        told(&outcome, code)
    }

    /// Recorded as every outcome is (deploy's review of #1227, m5): the
    /// harness's log and the timeline.
    fn withheld(&self, name: &str, why: &str) {
        (self.observe)(
            name,
            &Value::Null,
            &Outcome::Refused {
                reason: why.to_string(),
            },
        );
    }

    /// None: a routed turn's guard is its own, made per turn (n5).
    fn guard(&self) -> Option<&std::sync::Mutex<vilago_core::Repeats>> {
        None
    }

    /// What's left of the turn's searches, a request's at most (#1119).
    fn web_search(&self) -> Option<vilago_core::WebSearch> {
        let done = self.searches();
        (self.may_search && done < vilago_core::WEB_SEARCHES_PER_TURN).then(|| {
            vilago_core::WebSearch {
                max_uses: vilago_core::WEB_SEARCHES_PER_REQUEST
                    .min(vilago_core::WEB_SEARCHES_PER_TURN - done),
            }
        })
    }

    fn searched(&self, n: u32) {
        self.searched
            .fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ToolCtx {
    /// **A tool context for a test** (#683), in any crate: Yuki's agent `agent`
    /// in `conv`, with Yuki and his agents j1 and j2 registered, every store
    /// under `root`, and each field as a turn in that room has it. A test sets
    /// the fields it is about. There were four copies of this literal, and a
    /// field added to `ToolCtx` meant editing each of them.
    pub fn for_test(root: &Path, agent: &str, conv: &str, requester: Requester) -> ToolCtx {
        // A different turn on every call: every fixture context is a turn
        // answering its own message, which is what a context is in production.
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let instance = vilago_core::InstanceKey::new("yuki", agent);
        let mut humans = vilago_core::Humans::default();
        humans.add_human("yuki", "Yuki", "yuki@x");
        humans.add_instance(&vilago_core::HumanId("yuki".into()), "j2", 2, "j2@x");
        humans.add_instance(&vilago_core::HumanId("yuki".into()), "j1", 1, "j1@x");
        // As the harness makes it (#1168): for a turn Yuki didn't ask for.
        let own = (!matches!(requester, Requester::Owner)).then(|| {
            let dir = root.join(agent);
            std::fs::create_dir_all(&dir).unwrap();
            std::sync::Arc::new(OwnFolder::make(&dir).unwrap())
        });
        ToolCtx {
            began: vilago_core::now(),
            images: None,
            images_off: None,
            calendar_sync: None,
            calendar_read: None,
            calendar_prepare: None,
            mail_prepare: None,
            bluesky_prepare: None,
            mail_read: None,
            adopted: None,
            pay: None,
            commands: None,
            call_api: None,
            report_bug: None,
            seat_rows: None,
            sign_list: None,
            sign_file: None,
            known_keys: None,
            check_openpgp: None,
            connect: None,
            quiet: None,
            mail_linked: false,
            call: None,
            masked: None,
            bluesky_read: None,
            site_login: None,
            run_shims: None,
            wall: None,
            grant_paths: Vec::new(),
            own,
            stop: None,
            images_made: Default::default(),
            others: Vec::new(),
            roles: Default::default(),
            // In the room it is acting in, which is the ordinary case. A
            // fixture that left this empty would be testing a non-member and
            // would hide what these tests are for.
            member_of: [vilago_core::ConvId(conv.into())].into_iter().collect(),
            envoys_kept_out: Default::default(),
            asked_by: None,
            workspace: {
                // Per INSTANCE, like production: a fixture that shared one
                // directory between agents would hide exactly the leak the
                // per-instance rule exists to prevent.
                let w = root.join(agent).join("workspace");
                std::fs::create_dir_all(&w).unwrap();
                w
            },
            // Per CONVERSATION, like production, and shared between the agents
            // in it -- a fixture giving each agent its own would hide the whole
            // point of the folder.
            room: room_dir(root, &vilago_core::ConvId(conv.into())).unwrap(),
            room_pin: None,
            toolchains: Vec::new(),
            person_dirs: Vec::new(),
            share: None,
            grant: vilago_core::Grant::Everything,
            environment: Vec::new(),
            keep: Vec::new(),
            questions: vilago_core::Questions::open(root).unwrap(),
            home: root.to_path_buf(),
            mise: vilago_core::mise::bin(),
            soul: vilago_core::soul::Soul::Default,
            may_call: false,
            memory: vilago_core::Memory::open(root, &instance).unwrap(),
            tasks: vilago_core::Tasks::open(root).unwrap(),
            outbox: vilago_core::Outbox::open(root).unwrap(),
            schedules: vilago_core::Schedules::open(root).unwrap(),
            timeline: vilago_core::Timeline::open(root, &vilago_core::ConvId(conv.into())).unwrap(),
            humans,
            instance,
            conv: vilago_core::ConvId(conv.into()),
            conv_name: conv.into(),
            requester,
            unattended: false,
            audience: Some(vec!["yuki@x".into()]),
            here: None,
            task: None,
            siblings: None,
            // For test, the agent is in its one chat with its person.
            seated: true,
            follows: Vec::new(),
            turn: vilago_core::TurnId::message(&format!(
                "fixture-{}@test",
                N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            )),
            providers: Vec::new(),
            no_tool_list_providers: Vec::new(),
            keys_from_chat: Vec::new(),
            runs_on: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {

    /// **The mail skill's words for a run mail wakes follow the quiet run's
    /// rules** (#2019, step 4): on a quiet run `send_mail` waits until
    /// `job_speaks` has said news, and reading and `job_speaks` never wait. So
    /// the skill says the news first and then the draft; if the rule moves, this
    /// fails and the skill's order is looked at.
    #[test]
    fn the_mail_skills_wake_words_follow_the_quiet_runs_rules() {
        let (_, body) = vilago_core::skills::SKILLS
            .iter()
            .find(|(n, _)| *n == "mail")
            .expect("no mail skill");
        let (_, section) = body
            .split_once("## 5. When mail wakes you")
            .expect("its section");
        let before = quiet_refusal("send_mail", "send_mail", false, false, "Yuki");
        assert_eq!(before.map(|(code, _)| code), Some("quiet-before-news"));
        assert!(quiet_refusal("send_mail", "send_mail", false, true, "Yuki").is_none());
        assert!(quiet_refusal("read_mail", "read_mail", true, false, "Yuki").is_none());
        assert!(quiet_refusal("job_speaks", "job_speaks", false, false, "Yuki").is_none());
        let speak = section
            .find("Call `job_speaks` once")
            .expect("the news first");
        let send = section
            .find("call\n   `send_mail`")
            .expect("then the draft");
        assert!(speak < send, "the news comes before the draft");
    }

    /// **A key handed in is masked in what a tool says** (Ponto step 8d):
    /// a tool's answer goes through the call's mask.
    #[test]
    fn a_tools_answer_goes_through_the_calls_mask() {
        let dir = vilago_core::test_support::scratch("tools-masked");
        let mut c = ToolCtx::for_test(&dir, "a1", "room", Requester::Owner);
        c.masked = Some(std::sync::Arc::new(|s: &str| {
            s.replace("ghp_REALKEY_0123456789", "vilago-secret:github")
        }));
        let r = Registry::standard();
        r.call(
            &c,
            "remember",
            &json!({"text": "the key is ghp_REALKEY_0123456789"}),
        );
        let out = format!("{:?}", r.call(&c, "recall", &json!({"query": "key"})));
        assert!(out.contains("vilago-secret:github"), "{out}");
        assert!(!out.contains("ghp_REALKEY_0123456789"), "{out}");
    }
    use super::*;
    use crate::tools::files::read_lines;
    use crate::tools::room::said_in;
    use serde_json::json;
    use vilago_core::Provenance;

    /// **The standard tools are what spawned sessions recorded** (#684).
    /// A spawned agent's CLI session is resumed only while the tools it was
    /// started with are unchanged (`digest`, #421; `prints`, #521), so a
    /// change to any tool's name, description, schema or order starts every
    /// spawned agent afresh, transcript and all. This pins that: a change
    /// that means to move the tools fails here, and one that means to change
    /// them updates the value on purpose.
    #[test]
    fn the_standard_tools_are_the_ones_sessions_recorded() {
        assert_eq!(Registry::standard().digest(), STANDARD_DIGEST);
    }

    /// See `the_standard_tools_are_the_ones_sessions_recorded`. Changed on
    /// purpose by #794: `add_provider` offers `claude`; and by #805:
    /// `agent_config` and `add_provider` describe the Tasks app's agent page
    /// and Setup, which they now open, together in one change; by #806:
    /// `set_up` describes Setup's Gmail & Calendar; by #807:
    /// `add_provider` describes Claude's sign-in in Setup; by #825:
    /// `set_time_zone` is new, and `schedule_job` says a time of day waits
    /// for the person's zone; and by #828: `take_on` and `assign_task` say a
    /// task is work, not reading, and define each verb, from one shared text
    /// after its review (#836); and by #853: `read_calendar` is new, and
    /// `search_mail` lists up to 25 (an inbox overview on a call). The new
    /// tool alone would leave sessions resumable; `search_mail`'s changed
    /// schema starts each spawned agent's session afresh once, on purpose;
    /// `read_calendar`'s description then said how a call syncs (j3 on #856),
    /// and that "today" is in the person's zone when they said it (#825, j3
    /// on #856), in the same PR. And by #840 PR 3: the request tools say
    /// their person decides in the Tasks app, not with 1 or 2, and take the
    /// agent's `reason` -- each spawned agent's session starts afresh once,
    /// on purpose. And by #935: `call_person` is new, a new tool alone, so
    /// sessions stay resumable. And by #935 1b: `schedule_job` and
    /// `edit_agent` take `may_call`, and `call_person` says when it rings
    /// with nobody asking -- changed schemas, so each spawned agent's session
    /// starts afresh once, on purpose. And by #935 piece 3: `take_on` and
    /// `assign_task` take `call_when_done` -- changed schemas again, the same
    /// one restart when it ships beside 1b. And `uninstall_tool` is new (Yuki,
    /// 2026-10-09) -- a new tool alone, so sessions stay resumable. And by
    /// #892 PR 2: `bluesky_read` and `bluesky_messages` are new, `set_up`
    /// offers `bluesky`, and `read_skill` lists the `bluesky` skill --
    /// changed schemas, so each spawned agent's session starts afresh once,
    /// on purpose. And by #892 PR 3a: `bluesky_post`, `bluesky_react` and
    /// `bluesky_message` are new, and the `bluesky` skill says how its writes
    /// are asked -- each spawned agent's session starts afresh once, on
    /// purpose. And by #892 PR 3b: `bluesky_post` takes images, each with
    /// alt text, re-encoded before they go -- a changed schema and
    /// description, so each spawned agent's session starts afresh once, on
    /// purpose. And by #986: `add_provider` offers `codex`, the person's own
    /// ChatGPT plan, as it offers `claude` -- a changed schema, so each
    /// spawned agent's session starts afresh once, on purpose. And by #982's
    /// deferred minors: `invite_person` asks no name, and `read_calendar`
    /// says whose its copy is -- changed descriptions and a schema, so each
    /// spawned agent's session starts afresh once, on purpose; with
    /// `invite_person`'s schema keeping no empty `required` (its review), and
    /// #991's changes merged in, the same once. And by #985: the mail,
    /// calendar and Bluesky tools take `account`, `write_calendar_event`
    /// needs no `calendar`, and `set_up`'s `replace` links another account --
    /// changed schemas and descriptions, so each spawned agent's session
    /// starts afresh once, on purpose.
    /// And by #1017: `set_up` offers `icloud` and says what it takes, and the
    /// mail tools and the `mail` skill read and send Gmail or iCloud Mail --
    /// changed schemas and descriptions, so each spawned agent's session
    /// starts afresh once, on purpose.
    /// And by #1017 PR 2: the calendar tools and the `calendar` skill reach
    /// iCloud's calendars beside Google's -- changed descriptions, so each
    /// spawned agent's session starts afresh once, on purpose.
    /// And by #1022 PR 2: `options` and `pick` on `assign_task` and `take_on`
    /// (a decision's choices), and `answer` on `task_act` (its person's answer,
    /// said here) -- changed schemas, so each spawned agent's session starts
    /// afresh once, on purpose.
    /// And by #1022 PR 4: `due` on `assign_task` and `take_on` (a person's
    /// item's due date), and the new `person_tasks` (their own list, in their
    /// one-to-one) -- changed schemas and a new tool, so each spawned agent's
    /// session starts afresh once, on purpose.
    /// And by #1022 PR 5: `notes` on `assign_task` and `take_on` (their
    /// person's own notes on the item) -- changed schemas, so each spawned
    /// agent's session starts afresh once, on purpose.
    /// And by #1022 PR 6: `assign_task`'s `to` may be another person (given,
    /// onto their list, when its own person asks), and `who_can_take_work`
    /// lists them -- changed descriptions, so each spawned agent's session
    /// starts afresh once, on purpose.
    /// And by #1022 PR 7: the new `offer_task` (an offer to take one of its
    /// person's items, or taking it when they asked), and `comment` on
    /// `task_act` -- a new tool and a changed schema, so each spawned agent's
    /// session starts afresh once, on purpose.
    /// And by #1022 PR 8: `task_act` takes `links`, and says what a result
    /// may be -- a changed schema, so each spawned agent's session starts
    /// afresh once, on purpose.
    /// And by #1070 PR 2b: `task_act` offers `note` in place of `comment`, and
    /// says what a note is -- a changed schema, so each spawned agent's
    /// session starts afresh once, on purpose.
    /// And by the CX's results (#1073): `task_act`'s `files` says any other
    /// file but code goes into the chat, where it said shown by name only --
    /// a changed description, so each spawned agent's session starts afresh
    /// once, on purpose.
    /// And by the install reason fix: `install_tool`'s `tool` names a GitHub
    /// release as `github:owner/repo`, where it said `ubi:owner/repo` -- a
    /// changed schema, so each spawned agent's session starts afresh once, on
    /// purpose.
    /// And by #971 PR 3a: `create_agent` takes `kind`, an agent or an envoy --
    /// a changed schema, so each spawned agent's session starts afresh once,
    /// on purpose.
    /// And by #1110 2c: `site_login` is listed -- a new tool, so each spawned
    /// agent's session starts afresh once, on purpose.
    /// And by agent-driven logins (LLD 2026-10-24): `site_login` takes
    /// `action`, `kind` and `said`, and says how the agent logs in itself -- a
    /// changed schema, so each spawned agent's session starts afresh once, on
    /// purpose.
    /// And by #918: every tool says whether it only reads and whether it may
    /// destroy, `tools/list` sends both, and the digest covers them -- so each
    /// spawned agent's session starts afresh once, on purpose.
    /// And by #1279's first batch: "your person" for "your human" and "your
    /// owner", the file tools naming the room's folder, `remember` and
    /// `forget` saying who may use them, `assign_task`'s pointer, `room_tasks`,
    /// and the calendar skill's description in `read_skill`'s -- changed
    /// descriptions, so each spawned agent's session starts afresh once, on
    /// purpose.
    /// And by #1279's batch 2, from the transcripts: the 500-character note
    /// limit in `task_act`'s, `assign_task`'s, `take_on`'s and (deploy's
    /// review of #1285) `offer_task`'s schemas, `run` saying it is
    /// `/bin/sh -c` and how it stands to a shell of one's own, and
    /// `search_mail`'s dates by the day -- changed descriptions and schemas,
    /// so each spawned agent's session starts afresh once, on purpose.
    /// And by #1296's step 5: `task_act`'s `stop` and its `then`, so each
    /// spawned agent's session starts afresh once, on purpose.
    /// And by #1284: `minimum: 1` on `remember`'s `replaces`,
    /// `generate_image`'s `variants`, `search_room`'s `limit`, `read_file`'s
    /// `offset` and `limit`, and `run`'s `timeout_seconds`, so their 0 is
    /// read as not given -- changed schemas, so each spawned agent's session
    /// starts afresh once, on purpose.
    /// And by #1337: `task_act`'s `wait`, so each spawned agent's session
    /// starts afresh once, on purpose.
    /// And by #1045's last PR: `schedule_job` loses `may_call` and says how
    /// a job rings its person, so each spawned agent's session starts afresh
    /// once, on purpose.
    /// And by Ponto step 7: `call_api` is new, a new tool alone, so sessions
    /// stay resumable.
    /// And by Ponto step 6b: `draft_connection` is new, a new tool alone, so
    /// sessions stay resumable.
    /// And by Ponto step 13b3 (j2's B1 on #1414): `draft_connection` names
    /// Microsoft on Setup's list, so each spawned agent's session starts
    /// afresh once, on purpose.
    /// And by GitLab's catalog entry (Yuki, 2026-11-01): `draft_connection`
    /// names GitLab on Setup's list, so each spawned agent's session starts
    /// afresh once, on purpose.
    /// And by Atlassian's catalog entry (2026-11-03): `draft_connection` names
    /// Atlassian on Setup's list, so each spawned agent's session starts
    /// afresh once, on purpose.
    /// And by the core list's code hosts and hosting (2026-11-03):
    /// `draft_connection` names Bitbucket, Cloudflare, Vercel, Fly.io and
    /// DigitalOcean on Setup's list, so each spawned agent's session starts
    /// afresh once, on purpose.
    /// And by Ponto step 11b (2026-11-03): `draft_connection` names Sentry on
    /// Setup's list, so each spawned agent's session starts afresh once, on
    /// purpose.
    /// And by Yuki's call on Vercel (2026-11-03): `draft_connection` names
    /// Vercel too, so sessions start afresh once more, on purpose.
    /// And by the core list's batch 2 (2026-11-03): `draft_connection` names
    /// Hetzner Cloud and Supabase on Setup's list, so each spawned agent's
    /// session starts afresh once, on purpose.
    /// And by Yuki's call on Notion (2026-11-03): `draft_connection` names
    /// Notion's MCP server on Setup's list, so sessions start afresh once
    /// more, on purpose.
    /// And by the core list's work tools (2026-11-03): `draft_connection`
    /// names Airtable and Asana on Setup's list, so sessions start afresh
    /// once more, on purpose.
    /// And by HCP Terraform and Stripe (2026-11-03): `draft_connection` names
    /// them on Setup's list, so sessions start afresh once more, on purpose.
    /// And by Trello (2026-11-03): `draft_connection` names it on Setup's
    /// list, so sessions start afresh once more, on purpose.
    /// And by Fastmail's and Airtable's MCP servers (2026-11-03):
    /// `draft_connection` names them on Setup's list, so sessions start
    /// afresh once more, on purpose.
    /// And by Cloudflare R2 (Ponto step 18c): `draft_connection` names it on
    /// Setup's list, so sessions start afresh once more, on purpose.
    /// And by Nextcloud and Mastodon (2026-11-03): `draft_connection` names
    /// them on Setup's list, so sessions start afresh once more, on purpose.
    /// And by Amazon Web Services (Ponto step 18c, part 2): `draft_connection`
    /// names it on Setup's list, so sessions start afresh once more, on
    /// purpose.
    /// And by #1372: `schedule_job`, `list_schedules` and `delete_schedule`
    /// say that a work turn's job fires as its agent, in the row's chat when
    /// the agent is in it and in its own chat with its person when not, so
    /// sessions start afresh once more, on purpose.
    /// And by #1495, the vilago style: `task_act`'s note starts with a summary,
    /// the only part the chat shows, and `send_file` and `send_for_review` put
    /// a Markdown file in the reviewer -- `send_file` only if you have it, for
    /// an envoy, which hasn't (deploy's review of #1496, F1) -- so sessions
    /// start afresh once more, on purpose.
    /// And by the vilago style's before-and-after on real notes (Yuki,
    /// 2026-11-09): `task_act`'s note says the 500 characters are the whole
    /// note, about 70 words, and that the summary is to the person with no
    /// hashes or code names, so sessions start afresh once more, on purpose.
    /// And by Ponto step 10c3: `draft_connection` takes a local MCP server by
    /// its name in the MCP registry, with its settings, so sessions start
    /// afresh once more, on purpose.
    /// And by #1503: `draft_connection` names Gmail, Google Drive and Google
    /// Calendar on Setup's list, so sessions start afresh once more, on
    /// purpose.
    /// And by Ponto step 10c4: `draft_connection` names the local MCP servers
    /// Setup lists, so sessions start afresh once more, on purpose.
    /// And by j2's F2 on #1505: `draft_connection`'s example setting is
    /// `MEMORY_FILE_PATH=~/memory.jsonl`, so sessions start afresh once
    /// more, on purpose.
    /// And by Ponto step 10c4b: `draft_connection` names Context7, Brave
    /// Search and Firecrawl among the local MCP servers Setup lists, so
    /// sessions start afresh once more, on purpose.
    /// And by #1649: `assign_task` and `take_on` take `urgent` and `stat`,
    /// and `task_act` takes urgent, stat and not_urgent, so sessions start
    /// afresh once more, on purpose.
    /// And by #1808: `draft_connection` takes `kind`, `steps` and, in
    /// Setup's job, `cant_connect`, and says a draft's routes only add
    /// asking. The digest below is #1649's change and this one together,
    /// so sessions start afresh once for both, on purpose.
    /// And by #1852 part 3: `edit_agent` says a soul can't change what is
    /// built in for every agent, and that it refuses a soul that tries, so
    /// sessions start afresh once more, on purpose.
    /// And by #1852 (Yuki, 21 Nov): `task_act`'s note says a wait's is only the
    /// question, with nothing after it, so sessions start afresh once more, on
    /// purpose.
    /// And by #1798: `task_act` says a note doesn't restart a task, and that
    /// claiming it again carries it on, so sessions start afresh once more, on
    /// purpose.
    /// And by #1908 (Yuki, 22 Nov): the tools call it the Board app, not the
    /// Tasks app, so sessions start afresh once more, on purpose.
    /// And by #1908 again: `set_up` still said "the Tasks app" once, on a line
    /// break the first pass missed, so sessions start afresh once more.
    /// And by #1868: `change_icon` names the 14 warm colours a group can be,
    /// so sessions start afresh once more, on purpose.
    /// And by #1937: `assign_task` and `take_on` take `separate`, to raise a
    /// row another agent's row from the same message would have refused, so
    /// sessions start afresh once more, on purpose.
    /// And by #1933's step 3: `schedule_job` takes `quiet` and `news`, and
    /// says what a quiet job is, so sessions start afresh once more, on
    /// purpose. `job_speaks` is the quiet run's alone, not standard.
    /// And by #1939: `edit_agent`'s built-in-rule sentence offers what works,
    /// such as a file named in `files`, so sessions start afresh once more,
    /// on purpose.
    /// And by #1933's step 4: `schedule_job` takes `on_mail`, says what wakes
    /// a job by mail, and needs no `cron` for one, so sessions start afresh
    /// once more, on purpose. And by j2's review of it (#1975): a job woken
    /// by mail runs at most every 10 minutes, and says so.
    /// And by #1987's step 2: `watch_group` is offered, with its words (nothing is
    /// posted in the group, nobody there is told, what matches is told in the
    /// one-to-one), so sessions start afresh once more, on purpose.
    /// And by #1987's step 3: `watch_group` takes `change`, `too_much`, `missed`,
    /// `undo` and `why` (with `directly`, `rule`, `example` and `about`), and says
    /// what each is for, so sessions start afresh once more, on purpose.
    /// And by #2026: `write_calendar_event` writes with no card, and says so,
    /// so sessions start afresh once more, on purpose.
    /// And by #2035: `send_for_review` and `send_file` say a text file is read
    /// in the reviewer and a download is for what is asked for or what the
    /// reviewer can't show, and `task_act`'s `files` says a text file opens
    /// there, so sessions start afresh once more, on purpose.
    /// And by #2036: `send_mail`, `bluesky_post`, `bluesky_react` and
    /// `bluesky_message` go with no card, and say so, so sessions start afresh
    /// once more, on purpose.
    /// And by #2027: `watch_group`'s `start` starts it with no card, and says
    /// so, so sessions start afresh once more, on purpose.
    /// And by #2037: `edit_agent`, `create_agent`, `invite_person`,
    /// `install_tool` and `uninstall_tool` no longer "only ASK" for their
    /// person's own agents: they act, and say so, so sessions start afresh
    /// once more, on purpose.
    /// And by #2038: `who_can_take_work`, `create_group` and `offer_task` say
    /// other people's work and joins go at once and their person is told, and
    /// an offer takes the task, so sessions start afresh once more, on
    /// purpose.
    /// And by #2039: `call_api` and `draft_connection` say a change goes and
    /// only what moves money asks, so sessions start afresh once more, on
    /// purpose.
    /// And by #2022: mail is synced every 15 minutes, so `schedule_job` and
    /// `on_mail` say a mail wakes a job "within about 15 minutes", from the
    /// one setting, so sessions start afresh once more, on purpose.
    /// And by #1987's step 4: `watch_group` takes `digest` (with `day` and `all`),
    /// the harness-built list of what a watch read in a group, and says to
    /// summarise it and add nothing it doesn't say, so sessions start afresh once
    /// more, on purpose.
    /// And by #1932's step 1 (#2019): `schedule_job`'s `on_mail` takes `any` and
    /// `hours` (any mail that may ask them something, 8am to 8pm), and says what
    /// the harness drops before a run, so sessions start afresh once more, on
    /// purpose.
    /// And by #1931's step 2 (#2019): `send_mail` takes `reply_to` and `her_mail`
    /// and says a reply goes to the people on the mail's thread, from the
    /// account that holds it, and asks first on a card (one for each thread)
    /// while another mail goes at once; only `body` is required now. Sessions
    /// start afresh once more, on purpose.
    /// And by #2085 (tags, PR B): `assign_task` and `take_on` take `tags` and
    /// say related tasks share one, `task_act` takes `tag` and `untag`, and
    /// `room_tasks`, `my_tasks` and `person_tasks` take `tag` and `state`.
    /// Sessions start afresh once more, on purpose. And by #2078:
    /// `report_bug`, a new tool, so sessions start afresh once more, on
    /// purpose.
    /// And by #2074 (PR 3): `sign_service_list`, a new tool, so sessions
    /// start afresh once more, on purpose.
    /// And by #2112 (PR A): `sign_service_list` says it writes
    /// `<file>.sshsig`, an OpenSSH signature, so sessions start afresh once
    /// more, on purpose (j2, at the gate).
    /// And by #2112 (PR C): `sign` and `verify_signature`, two new tools, so
    /// sessions start afresh once more, on purpose.
    /// And by #2112 (PR D): `verify_signature` checks a Delta Chat key's
    /// OpenPGP signature and signed message too, and takes `key`, so
    /// sessions start afresh once more, on purpose.
    /// And by Figma, monday.com and HubSpot (t12761, named by Dots, Duet and
    /// Grok Bot): `draft_connection` names them on Setup's list, so sessions
    /// start afresh once more, on purpose.
    /// And by batch 2 (t12761): `draft_connection` names Slack, Calendly,
    /// ClickUp, Smartsheet, Coda, PagerDuty and Tailscale on Setup's list,
    /// so sessions start afresh once more, on purpose.
    /// And by batch 3 (t12761): `draft_connection` names Wrike and ElevenLabs on
    /// Setup's list, so sessions start afresh once more, on purpose.
    /// And by #2143 (Yuki, 2 Dec): the app is called Vilago, so the tools say "the
    /// Vilago app" where they said "the Board app", and sessions start afresh
    /// once more, on purpose.
    /// And by #2192: `task_act`'s `note` says a closing summary is one to
    /// three short sentences, not one or two -- a changed description, so each
    /// spawned agent's session starts afresh once, on purpose.
    /// And by #2191: `change_icon` says an icon is a colour and a pattern,
    /// never a picture, and that the group's icon changed, and `generate_image`
    /// says it is not for an icon, so sessions start afresh once more, on
    /// purpose.
    /// And by #2197: `change_icon`'s `pattern` is an enum of `another` and
    /// the eight families, so sessions start afresh once more, on purpose.
    /// And by #1958: `task_act`'s wait says to `send_for_review` a document
    /// first, and its `note` says a wait has no paths, so sessions start afresh
    /// once more, on purpose.
    /// And by #2219: `add_provider` says an OpenAI key makes pictures too, so
    /// sessions start afresh once more, on purpose.
    /// And #2253 adds move and its destination to task_act.
    /// And #2279: `send_for_review`'s `language` says it is a programming or markup
    /// language, never a human one, so sessions start afresh once more, on purpose.
    /// And #2256 PR 4: `assign_task` and `take_on` say to use `after` even for
    /// a row from the same message, so sessions start afresh once more, on
    /// purpose.
    /// And #2256 PR 5: `task_act` says to ask which before stopping one of
    /// several, and that a stat pauses one task only when its agent has no
    /// room, so sessions start afresh once more, on purpose.
    /// And #2308: call_person explains one hand-off from the person's
    /// own words, so spawned sessions start afresh once.
    /// And by 0.1.1 (Yuki, 21 Dec): `draft_connection` no longer names Google
    /// Drive and Google Calendar on Setup's list, so sessions start afresh
    /// once more, on purpose.
    /// And #2324 adds save_attachment and names it in read_mail, so
    /// spawned sessions start afresh once.
    /// And #2330 drops Gmail from the service list in `draft_connection`,
    /// so spawned sessions start afresh once.
    /// And #2341 teaches report_bug the public form and changes the
    /// report-a-bug listing in read_skill. Spawned sessions restart once.
    const STANDARD_DIGEST: &str = "f0d168c230ef6770";

    /// **Every tool says whether it only reads, and whether it may destroy**
    /// (#918). Both are fields with no default, so the compiler sees each
    /// tool declare them; this pins which tools are which, so that moving one
    /// is on purpose, and holds that no tool is both.
    #[test]
    fn every_tool_says_whether_it_only_reads_or_may_destroy() {
        use std::collections::BTreeSet;
        let r = Registry::standard();
        let (mut reads, mut destroys) = (BTreeSet::new(), BTreeSet::new());
        for t in r.tools.iter().chain(r.unlisted.iter().map(|u| &u.tool)) {
            assert!(
                !(t.read_only && t.destructive),
                "{} only reads, so it destroys nothing",
                t.name
            );
            if t.read_only {
                reads.insert(t.name);
            }
            if t.destructive {
                destroys.insert(t.name);
            }
        }
        assert_eq!(reads, READS_ONLY.iter().copied().collect::<BTreeSet<_>>());
        assert_eq!(
            destroys,
            MAY_DESTROY.iter().copied().collect::<BTreeSet<_>>()
        );
    }

    /// The tools that change nothing (#918).
    const READS_ONLY: &[&str] = &[
        "verify_signature",
        "recall",
        "search_room",
        "who_can_take_work",
        "my_tasks",
        "room_tasks",
        "person_tasks",
        "read_file",
        "list_files",
        "my_agents",
        "read_calendar",
        "search_mail",
        "mail_json",
        "read_mail",
        "bluesky_read",
        "bluesky_messages",
        "list_schedules",
        "read_skill",
    ];

    /// The tools that may replace or remove what is there (#918).
    const MAY_DESTROY: &[&str] = &[
        "forget",
        "write_file",
        "run",
        "edit_agent",
        "uninstall_tool",
        "change_icon",
        "write_calendar_event",
        "delete_schedule",
        "set_time_zone",
        // `keep` replaces the kept session and storage, keeping nothing of
        // the old, and `failed` records a refusal over the login's state
        // (deploy's review of #1271).
        "site_login",
        // A connection's API may change or delete anything its key reaches
        // (Ponto step 7).
        "call_api",
    ];

    /// **Every request tool takes the agent's reason** (#840 PR 3, LLD
    /// §3.4), at most 500 characters.
    #[test]
    fn every_request_tool_takes_a_reason() {
        let r = Registry::standard();
        for name in [
            "edit_agent",
            "install_tool",
            "invite_person",
            "create_agent",
            "write_calendar_event",
            "send_mail",
            "bluesky_post",
            "bluesky_react",
            "bluesky_message",
        ] {
            let t = r
                .tools()
                .iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("no {name}"));
            assert_eq!(t.schema["properties"]["reason"]["maxLength"], 500, "{name}");
        }
    }

    /// **No tool tells an agent its person answers with a number** (#840
    /// PR 3): requests are decided in the Tasks app, and a `1` in chat
    /// decides nothing.
    #[test]
    fn no_tool_says_its_person_answers_with_a_number() {
        for t in Registry::standard().tools() {
            for said in [
                "1 or 2",
                "1, 2 or 3",
                "number of their choice",
                "intercepts",
            ] {
                assert!(
                    !t.description.contains(said),
                    "{} says {said:?}: {}",
                    t.name,
                    t.description
                );
            }
        }
    }

    /// **And it is the boundary BETWEEN PEOPLE, not only between agents.**
    ///
    /// `product-brief.md` promises *"Your agents see your data. Your
    /// co-founder's see theirs"*, and ADR 0006 records that `under` is the
    /// whole of that promise for a routed agent, since Landlock confines a
    /// spawned process and a routed one has none. The cases above are all
    /// cross-AGENT; this is the cross-HUMAN one, which is the sentence a
    /// person reads before deciding to put a second person on the box.
    ///
    /// It exercises the same three rules and so finds nothing today — that is
    /// the point. The claim in the brief now has something that breaks if the
    /// rules stop holding, which is what it did not have (#169).
    ///
    /// **Which rule actually holds this boundary, MEASURED by removing them one
    /// at a time:** with the `..` string check disabled this test still passes
    /// and `a_path_cannot_leave_the_workspace` fails; with the
    /// canonicalised-parent check disabled both fail. So the cross-human case
    /// rests on the CANONICALISATION, not on rejecting `..` — which matters,
    /// because the string check is the one that looks like the protection and
    /// the resolve is the one that is.
    #[test]
    fn a_path_cannot_reach_another_persons_tree() {
        let tmp = vilago_core::test_support::scratch_root()
            .join(format!("vt-cross-{}", std::process::id()));
        // The real shape: `h/<human>/<agent>/workspace`, two people side by
        // side, with something worth reaching in the other one.
        let yukis = tmp.join("h/yuki/j1/workspace");
        let sams = tmp.join("h/sam/s1/workspace");
        std::fs::create_dir_all(&yukis).unwrap();
        std::fs::create_dir_all(&sams).unwrap();
        std::fs::write(sams.join("private.md"), "sam's").unwrap();

        for bad in [
            "../../../sam/s1/workspace/private.md",
            "../../sam/s1/workspace/private.md",
            "../../../../h/sam/s1/workspace/private.md",
        ] {
            assert!(
                under(&yukis, bad).is_err(),
                "{bad} reached another person's tree"
            );
        }
        // Absolute, which is the other way somebody would write it.
        assert!(under(&yukis, sams.join("private.md").to_str().unwrap()).is_err());

        // **A symlink, because the string rules alone do not cover it**: the
        // check that matters canonicalises, and this is the cross-human case of
        // the hole an earlier test found between agents.
        #[cfg(unix)]
        {
            let link = yukis.join("theirs");
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&sams, &link).unwrap();
            assert!(
                under(&yukis, "theirs/private.md").is_err(),
                "a symlink walked into another person's tree"
            );
        }

        // The positive control: the same agent's own file resolves, so the
        // refusals above are about WHOSE tree it is and not about the fixture
        // refusing everything.
        std::fs::write(yukis.join("mine.md"), "yuki's").unwrap();
        assert!(under(&yukis, "mine.md").is_ok());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// **A link swapped in after the check is not followed, at the last name
    /// or at a directory on the way** (#574). The tools resolve beneath the
    /// root with no link allowed at any component, so what `under` approved
    /// and what is opened cannot differ. `deploy` MEASURED the directory case
    /// on the first fix, which refused a link only at the last name.
    #[test]
    fn a_link_swapped_in_after_the_check_is_not_followed_anywhere_on_the_path() {
        let tmp = vilago_core::test_support::scratch("vt-leaf-swap");
        let outside = tmp.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("f"), "SECRET").unwrap();
        let ws = tmp.join("ws");
        std::fs::create_dir_all(ws.join("sub")).unwrap();
        std::fs::write(ws.join("sub/f"), "fine").unwrap();
        std::fs::write(ws.join("f"), "fine").unwrap();
        under(&ws, "sub/f").unwrap();
        under(&ws, "f").unwrap();

        // The last name, and a directory on the way, each swapped for a link.
        std::fs::remove_file(ws.join("f")).unwrap();
        std::os::unix::fs::symlink(outside.join("f"), ws.join("f")).unwrap();
        std::fs::rename(ws.join("sub"), ws.join("sub.gone")).unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("sub")).unwrap();

        for rel in ["f", "sub/f"] {
            let at = Path::new(rel);
            assert!(
                vilago_core::atomic::read_beneath(&ws, at).is_err(),
                "{rel} read"
            );
            assert!(
                vilago_core::atomic::write_beneath(&ws, at, b"OVERWRITTEN").is_err(),
                "{rel} written"
            );
        }
        assert!(
            vilago_core::atomic::write_beneath(&ws, Path::new("sub/new/deeper"), b"x").is_err()
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("f")).unwrap(),
            "SECRET"
        );
        assert!(
            !outside.join("new").exists(),
            "a directory was made through the link"
        );
    }

    /// **The workspace is a boundary, not a convention.**
    ///
    /// The owner's instruction is that agents do not get the source tree, and
    /// the way to keep that true is that there is nowhere else for a path to
    /// land. Every one of these is a way somebody would try.
    #[test]
    fn a_path_cannot_leave_the_workspace() {
        let tmp = vilago_core::test_support::scratch_root()
            .join(format!("vt-under-{}", std::process::id()));
        let ws = tmp.join("workspace");
        std::fs::create_dir_all(ws.join("sub")).unwrap();

        // Ordinary paths, including nested ones and files that do not exist
        // yet -- a write creates them, so the PARENT is what must be inside.
        assert!(under(&ws, "fib.go").is_ok());
        assert!(under(&ws, "sub/notes.md").is_ok());
        // Creating nested directories is legitimate; the deepest EXISTING
        // ancestor is what gets resolved.
        assert!(under(&ws, "sub/new/deeper.txt").is_ok());

        for bad in [
            "/etc/passwd",
            "/home/yuki/src/vilago/Cargo.toml",
            "../../../etc/passwd",
            "..",
            "sub/../../outside.txt",
            "",
            "   ",
        ] {
            assert!(
                under(&ws, bad).is_err(),
                "{bad:?} should be refused, not clamped -- silently rewriting it \
                 would make a confused agent look like it worked"
            );
        }

        // **A symlink is why the check is not on the string.** Landlock is what
        // confines a spawned process; a routed agent has no process, so this
        // function is the whole boundary for it.
        #[cfg(unix)]
        {
            let link = ws.join("escape");
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink("/etc", &link).unwrap();
            assert!(
                under(&ws, "escape/passwd").is_err(),
                "a symlink out of the workspace resolves out of it"
            );
            assert!(
                under(&ws, "escape/newdir/file.txt").is_err(),
                "and a path THROUGH the symlink with no existing parent is the \
                 case that slipped: nothing resolved, so nothing was checked, \
                 and create_dir_all would have followed the link"
            );
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// work, the answer went into a close note, and the owner asked "where is
    /// PA's answer about the fibonacci numbers?"
    #[test]
    fn a_closed_row_names_what_the_room_can_read() {
        let tmp = vilago_core::test_support::scratch_root()
            .join(format!("vt-prod-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let r = Registry::standard();
        let j1 = ctx_in(&tmp, "j1", "room1", Requester::Owner);

        let made = r.call(
            &j1,
            "assign_task",
            &json!({"title": "a task", "to": "j1", "verb": "do", "pointer": "fib.go"}),
        );
        assert!(made.is_ok(), "assign_task: {}", made.text());
        let id = j1.tasks.rows().unwrap()[0].id.clone();

        // Naming a file that is not there is refused. A row claiming to have
        // produced something it did not is worse than one claiming nothing:
        // whoever follows the pointer cannot tell which half is broken.
        let bad = r.call(
            &j1,
            "task_act",
            &json!({"id": id.0, "act": "close", "note": "done", "files": ["fib.go"]}),
        );
        assert!(
            !bad.is_ok(),
            "an unwritten file must not be claimed: {}",
            bad.text()
        );

        r.call(
            &j1,
            "write_file",
            &json!({"path": "src/fib.go", "text": "package main", "shared": true}),
        );
        let ok = r.call(
            &j1,
            "task_act",
            &json!({"id": id.0, "act": "close", "note": "done", "files": ["src/fib.go"]}),
        );
        assert!(ok.is_ok(), "{}", ok.text());

        let row = j1.tasks.row(&id).unwrap().unwrap();
        assert_eq!(row.produced, vec!["src/fib.go".to_string()]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A room with a row j1 may close, for the #566 tests.
    pub(super) fn a_row_to_close(tag: &str) -> (PathBuf, ToolCtx, TaskId) {
        let tmp = vilago_core::test_support::scratch(tag);
        let j1 = ctx_in(&tmp, "j1", "room1", Requester::Owner);
        let made = Registry::standard().call(
            &j1,
            "assign_task",
            &json!({"title": "draw a picture", "to": "j1", "verb": "do", "pointer": "a picture"}),
        );
        assert!(made.is_ok(), "assign_task: {}", made.text());
        let id = j1.tasks.rows().unwrap()[0].id.clone();
        (tmp, j1, id)
    }

    /// A declined row hands its successor the work, not a sentence.
    #[test]
    fn work_survives_being_handed_on() {
        let tmp = vilago_core::test_support::scratch_root()
            .join(format!("vt-inherit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let r = Registry::standard();
        let j1 = ctx_in(&tmp, "j1", "room1", Requester::Owner);
        let j2 = ctx_in(&tmp, "j2", "room1", Requester::Owner);

        let made = r.call(
            &j1,
            "assign_task",
            &json!({"title": "a task", "to": "j1", "verb": "do", "pointer": "parser"}),
        );
        assert!(made.is_ok(), "assign_task: {}", made.text());
        let id = j1.tasks.rows().unwrap()[0].id.clone();

        // j1 gets part way and hands it on.
        r.call(
            &j1,
            "write_file",
            &json!({"path": "src/parser.go", "text": "// half", "shared": true}),
        );
        assert!(r
            .call(
                &j1,
                "task_act",
                &json!({"id": id.0, "act": "decline", "note": "not mine",
                          "files": ["src/parser.go"]})
            )
            .is_ok());

        // j2 takes it on and finishes. BOTH files are on the row: accumulating
        // rather than replacing is what stops the successor's work erasing
        // the evidence of what it inherited.
        r.call(&j2, "task_act", &json!({"id": id.0, "act": "reopen"}));
        r.call(
            &j2,
            "assign_task",
            &json!({"title": "a task", "to": "j2", "verb": "do", "pointer": "parser"}),
        );
        r.call(
            &j2,
            "write_file",
            &json!({"path": "src/parser_test.go", "text": "// tests", "shared": true}),
        );
        let _ = r.call(
            &j2,
            "task_act",
            &json!({"id": id.0, "act": "close", "note": "finished",
                    "files": ["src/parser.go", "src/parser_test.go"]}),
        );

        let row = j2.tasks.row(&id).unwrap().unwrap();
        assert!(
            row.produced.contains(&"src/parser.go".to_string()),
            "{:?}",
            row.produced
        );
        assert_eq!(
            row.produced
                .iter()
                .filter(|f| f.as_str() == "src/parser.go")
                .count(),
            1,
            "named twice across two transitions, recorded once: {:?}",
            row.produced
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// **A long file is read in pieces** (#542): 2,000 lines or 20,000 bytes
    /// at a time by default, from any line, each piece saying where to go on.
    #[test]
    fn a_long_file_is_read_in_pieces_from_any_line() {
        let text: String = (1..=5_000).map(|i| format!("{i}\n")).collect();
        let first = read_lines(&text, 1, READ_LINES);
        assert!(first.starts_with("1\n2\n"));
        assert!(
            first.ends_with("2000\n\n[lines 1-2000 of 5000. Use offset=2001 to continue.]"),
            "{}",
            &first[first.len() - 80..]
        );
        let next = read_lines(&text, 2_001, 10);
        assert!(next.starts_with("2001\n"));
        assert!(next.ends_with("2010\n\n[lines 2001-2010 of 5000. Use offset=2011 to continue.]"));
        assert_eq!(
            read_lines(&text, 4_999, READ_LINES),
            "4999\n5000\n",
            "the end, as it is"
        );
        assert_eq!(
            read_lines(&text, 6_000, 1),
            "[the file has 5000 lines; line 6000 is past its end]"
        );
        assert_eq!(read_lines("", 1, 1), "[the file is empty]");

        let wide: String = (0..1_000)
            .map(|_| format!("{}\n", "y".repeat(99)))
            .collect();
        let bytes = read_lines(&wide, 1, READ_LINES);
        assert!(bytes.ends_with("[lines 1-200 of 1000. Use offset=201 to continue.]"));

        let small = "a\nb\n";
        assert_eq!(
            read_lines(small, 1, READ_LINES),
            small,
            "a whole file comes back as it is"
        );
    }

    /// A context sharing an existing root, so two instances in two rooms see
    /// **one** task store -- which is the whole point of the store being
    /// separate from any conversation's timeline.
    pub(super) fn ctx_in(
        root: &std::path::Path,
        agent: &str,
        conv: &str,
        requester: Requester,
    ) -> ToolCtx {
        ToolCtx::for_test(root, agent, conv, requester)
    }

    /// An agent reads its colleagues off the chat, where a display name is a
    /// name and the serial. Refusing that spelling would make the display name
    /// and the addressee name two different things a model has to keep
    /// straight.
    ///
    /// **The rule is the SERIAL, not any particular word.** What that word is
    /// belongs to `vilago_core::naming`, which decides it and tests it; a
    /// spelling copied here would be a second place to change and would fail
    /// the day the list does, for nothing.
    ///
    /// **Either order** (#1299): the room shows `Du - j2`, and old messages,
    /// notes and models' habits still write `j2 - Du`.
    #[test]
    fn an_addressee_may_be_named_by_its_display_name() {
        let root = root();
        let c = ctx_in(&root, "j2", "room1", Requester::Owner);
        let j2 = Party::Agent {
            instance: InstanceKey::new("yuki", "j2"),
        };
        for name in ["Du", "Unu", "anything at all"] {
            assert_eq!(
                c.resolve(&format!("{name} - j2")).unwrap(),
                j2,
                "the serial after the dash is what resolves"
            );
            assert_eq!(
                c.resolve(&format!("j2 - {name}")).unwrap(),
                j2,
                "and before it, as it was shown before #1299"
            );
        }
        assert_eq!(c.resolve("j2").unwrap(), j2, "bare, too");
        assert!(
            c.resolve("Tri - nobody").is_err() && c.resolve("nobody - Tri").is_err(),
            "and a name does not conjure an agent that is not here"
        );
    }

    /// **Work can go to the person by their name** (#983): an id is a
    /// prefix now, which nobody would guess, and the schema has always
    /// said "or the human's name".
    #[test]
    fn the_person_may_be_named_by_their_name() {
        let root = root();
        let c = ctx_in(&root, "j2", "room1", Requester::Owner);
        let yuki = Party::Human {
            human: vilago_core::HumanId("yuki".into()),
        };
        for name in ["Yuki", "yuki", "YUKI", " Yuki "] {
            assert_eq!(c.resolve(name).unwrap(), yuki, "{name:?}");
        }
        assert!(c.resolve("Jo").is_err());
    }

    /// An agent taking on its own work is the ordinary case now that answering
    /// and doing are separate turns.
    #[test]
    fn an_agent_may_address_itself() {
        let root = root();
        let c = ctx_in(&root, "j2", "room1", Requester::Owner);
        assert_eq!(
            c.resolve("j2").unwrap(),
            Party::Agent {
                instance: InstanceKey::new("yuki", "j2")
            }
        );
    }

    #[test]
    fn narrowing_keeps_only_what_was_named_and_never_adds() {
        let all: Vec<&str> = Registry::standard()
            .tools()
            .iter()
            .map(|t| t.name)
            .collect();
        assert!(all.contains(&"assign_task") && all.contains(&"remember"));

        let triage = Registry::standard().only(&["assign_task", "room_tasks"]);
        let got: Vec<&str> = triage.tools().iter().map(|t| t.name).collect();
        assert_eq!(got, vec!["assign_task", "room_tasks"]);
    }

    /// **A name that is no standard tool panics** (#684), in `only` and in
    /// `without` alike, naming it; it used to be dropped without a word.
    #[test]
    #[should_panic(expected = "not a standard tool: [\"definitely_not_a_tool\"]")]
    fn only_refuses_a_name_that_is_no_tool() {
        let _ = Registry::standard().only(&["room_tasks", "definitely_not_a_tool"]);
    }

    #[test]
    #[should_panic(expected = "not a standard tool: [\"change_icons\"]")]
    fn without_refuses_a_name_that_is_no_tool() {
        let _ = Registry::standard().without(&["change_icons"]);
    }

    #[test]
    fn without_drops_exactly_what_was_named() {
        let answer = Registry::standard().without(&["assign_task"]);
        let got: Vec<&str> = answer.tools().iter().map(|t| t.name).collect();
        assert!(!got.contains(&"assign_task"), "{got:?}");
        assert!(
            got.contains(&"remember") && got.contains(&"task_act"),
            "{got:?}"
        );
        assert_eq!(got.len(), Registry::standard().tools().len() - 1);
    }

    pub(super) fn root() -> std::path::PathBuf {
        vilago_core::test_support::scratch("vilagotasks")
    }

    pub(super) fn ctx(requester: Requester) -> ToolCtx {
        ToolCtx::for_test(
            &vilago_core::test_support::scratch("vilagotools"),
            "j2",
            "room1",
            requester,
        )
    }

    /// The empty value a model that fills every field sends for `p`, by its
    /// type; `null` for a type with none.
    fn empty_for(p: &Value) -> Value {
        match p["type"].as_str() {
            Some("string") => json!(""),
            Some("array") => json!([]),
            Some("integer" | "number") => json!(0),
            Some("boolean") => json!(false),
            _ => Value::Null,
        }
    }

    /// **An empty value is a value not given, for every tool** (#1284): each
    /// optional property of each tool, listed or served unlisted, sent empty
    /// as a model that fills every field sends it, is taken out before the
    /// handler. `null` always; a blank string, an empty array, and `0` for an
    /// integer -- which therefore has to say `minimum: 1` or more, so a new
    /// one says what 0 means. Not `false`, which is a value, nor a required
    /// property, nor the few in `EMPTY_MEANS`, where an empty value says
    /// something.
    #[test]
    fn every_optional_property_sent_empty_is_not_given() {
        let r = Registry::standard();
        let tools: Vec<&Tool> = r
            .tools
            .iter()
            .chain(r.unlisted.iter().map(|u| &u.tool))
            .collect();
        let mut checked = 0;
        for t in &tools {
            let required: Vec<&str> = t.schema["required"]
                .as_array()
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let Some(props) = t.schema["properties"].as_object() else {
                continue;
            };
            for (k, p) in props {
                let sent = |v: Value| {
                    let a = json!({ k.as_str(): v });
                    without_empties(t, &a).unwrap_or(a)
                };
                let empty = empty_for(p);
                let kept = required.contains(&k.as_str())
                    || empty.is_boolean()
                    || EMPTY_MEANS.contains(&(t.name, k.as_str()));
                if p["type"] == "integer" && !required.contains(&k.as_str()) {
                    assert!(
                        p["minimum"].as_u64().is_some_and(|m| m >= 1),
                        "{}.{k} is an optional integer with no `minimum` of 1 or more: say \
                         what 0 means",
                        t.name
                    );
                }
                assert_eq!(
                    sent(empty.clone()).as_object().unwrap().contains_key(k),
                    kept,
                    "{}.{k} sent as {empty}",
                    t.name
                );
                assert_eq!(
                    sent(Value::Null).as_object().unwrap().contains_key(k),
                    required.contains(&k.as_str()),
                    "{}.{k} sent as null",
                    t.name
                );
                checked += 1;
            }
        }
        assert!(checked > 100, "only {checked} properties checked");
        // Each exception names an optional string property that is there.
        for (tool, k) in EMPTY_MEANS {
            let t = tools.iter().find(|t| t.name == *tool).expect(tool);
            assert_eq!(t.schema["properties"][k]["type"], "string", "{tool}.{k}");
            assert!(
                !t.schema["required"]
                    .as_array()
                    .is_some_and(|r| r.iter().any(|x| x == k)),
                "{tool}.{k} is required"
            );
        }
    }

    /// **A call with every optional field sent empty is the call without
    /// them** (#1284), through the handlers. MEASURED on home, 2026-10-26: a
    /// routed gpt-6.1-sol filled every field and sent `replaces: 0`, and
    /// `remember` stored nothing ("there is no memory #0"). READ FROM SOURCE:
    /// `read_file` read 0 lines for `limit: 0`, and `search_room` listed one
    /// for it.
    #[test]
    fn a_call_with_every_optional_field_sent_empty_is_the_call_without_them() {
        let r = Registry::standard();
        let filled = |name: &str, given: &Value| {
            let t = r.tools.iter().find(|t| t.name == name).expect(name);
            let mut a = given.as_object().unwrap().clone();
            for (k, p) in t.schema["properties"].as_object().unwrap() {
                a.entry(k.clone()).or_insert_with(|| empty_for(p));
            }
            Value::Object(a)
        };
        for (name, given) in [
            ("read_file", json!({"path": "notes.md"})),
            ("list_files", json!({})),
            ("recall", json!({"query": "fish"})),
            ("search_room", json!({"query": "fish"})),
        ] {
            let c = ctx(Requester::Owner);
            std::fs::write(c.workspace.join("notes.md"), "one\ntwo\nthree\n").unwrap();
            for n in 1..=3 {
                assert!(r
                    .call(&c, "remember", &json!({"text": format!("fish {n}")}))
                    .is_ok());
                c.timeline
                    .append(
                        vilago_core::Actor::Harness,
                        None,
                        EventKind::Fired {
                            schedule: vilago_core::ScheduleId(format!("s{n}")),
                            prompt: format!("feed the fish, {n}"),
                        },
                    )
                    .unwrap();
            }
            let bare = r.call(&c, name, &given);
            assert!(bare.is_ok(), "{name}: {}", bare.text());
            let full = r.call(&c, name, &filled(name, &given));
            assert_eq!(full.text(), bare.text(), "{name}, every field filled");
        }
        let c = ctx(Requester::Owner);
        let out = r.call(
            &c,
            "remember",
            &filled("remember", &json!({"text": "Yuki uses fish"})),
        );
        assert_eq!(
            out.text(),
            "remembered (#1)",
            "remember, every field filled"
        );
    }

    /// **The digest names the tools as served** (#421): the same list gives
    /// the same digest, and a changed description, a changed schema or a
    /// missing tool gives another -- what a resumed CLI session is checked
    /// against.
    #[test]
    fn the_digest_changes_with_a_description_a_schema_or_a_tool() {
        let base = Registry::standard().digest();
        assert_eq!(
            base,
            Registry::standard().digest(),
            "stable for the same tools"
        );
        assert_eq!(base.len(), 16);
        let mut described = Registry::standard();
        described.tools[0].description = "said differently";
        assert_ne!(described.digest(), base, "a changed description");
        let mut reshaped = Registry::standard();
        reshaped.tools[0].schema["properties"]["added"] = json!({"type": "string"});
        assert_ne!(reshaped.digest(), base, "a changed schema");
        assert_ne!(
            Registry::standard().without(&["add_provider"]).digest(),
            base,
            "a tool fewer"
        );
    }

    /// **Each tool's print changes with that tool, and only that tool**
    /// (#521): a changed description, schema or hint (#918) changes its own
    /// print and no other, a tool fewer is a name missing, and a tool more is
    /// a name added. And the whole list's digest is the loop `digest` had
    /// before `fnv_tool` was split out of it, written out again here, with
    /// #918's two hints as a fourth part.
    #[test]
    fn each_tool_has_a_print_of_its_own() {
        let base = Registry::standard().prints();
        assert_eq!(base.len(), Registry::standard().tools().len());
        let first = Registry::standard().tools()[0].name;
        let mut described = Registry::standard();
        described.tools[0].description = "said differently";
        let changed: Vec<_> = described
            .prints()
            .into_iter()
            .filter(|(n, p)| base.get(n) != Some(p))
            .map(|(n, _)| n)
            .collect();
        assert_eq!(changed, vec![first.to_string()], "a changed description");
        let mut reshaped = Registry::standard();
        reshaped.tools[0].schema["properties"]["added"] = json!({"type": "string"});
        assert_ne!(reshaped.prints()[first], base[first], "a changed schema");
        let mut flipped = Registry::standard();
        flipped.tools[0].destructive = !flipped.tools[0].destructive;
        assert_ne!(flipped.prints()[first], base[first], "a changed hint");
        let fewer = Registry::standard().without(&["add_provider"]).prints();
        assert!(!fewer.contains_key("add_provider") && fewer.len() == base.len() - 1);

        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for t in Registry::standard().tools() {
            let hints = [u8::from(t.read_only), u8::from(t.destructive)];
            for (i, part) in [
                t.name.as_bytes(),
                t.description.as_bytes(),
                t.schema.to_string().as_bytes(),
                &hints[..],
            ]
            .into_iter()
            .enumerate()
            {
                for b in part
                    .iter()
                    .chain(if i < 3 { &[0u8][..] } else { &[1u8][..] })
                {
                    h ^= u64::from(*b);
                    h = h.wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
        assert_eq!(Registry::standard().digest(), format!("{h:016x}"));
    }

    /// **What the harness or a store could not do is reported as failed**
    /// (#684), in the words the agent was given when these were returned as
    /// `Ok`. The turn's tool log then says `failed` where it said `ok`.
    #[test]
    fn what_the_harness_could_not_do_is_reported_failed() {
        use std::os::unix::fs::PermissionsExt;
        use vilago_core::actions::MailSend;
        let failed = |c: &ToolCtx, tool: &str, args: &Value| match Registry::standard()
            .call(c, tool, args)
        {
            Outcome::Failed { reason } => reason,
            other => panic!("{tool}: {other:?}"),
        };
        let lunch = json!({"op": "create", "calendar": "name 1", "title": "Lunch",
            "start": "2026-10-01T15:00:00Z", "end": "2026-10-01T16:00:00Z"});
        let mail = json!({"to": ["sam@example.org"], "subject": "Lunch",
            "body": "Tuesday at noon?"});

        let mut c = ctx(Requester::Owner);
        c.calendar_sync = Some(std::sync::Arc::new(|_| {
            anyhow::bail!("vdirsyncer is not installed here")
        }));
        c.mail_read = Some(std::sync::Arc::new(|_, _| {
            anyhow::bail!("mxr is not running")
        }));
        c.calendar_prepare = Some(std::sync::Arc::new(|_, _| {
            anyhow::bail!("there is no calendar called \"Work\"")
        }));
        c.mail_prepare = Some(std::sync::Arc::new(|_, _| {
            anyhow::bail!("Gmail is not set up")
        }));
        assert_eq!(
            failed(&c, "sync_calendar", &json!({})),
            "The calendar was not synced: vdirsyncer is not installed here"
        );
        assert_eq!(
            failed(&c, "search_mail", &json!({"query": "x"})),
            "The mail was not searched: mxr is not running"
        );
        assert_eq!(
            failed(&c, "read_mail", &json!({"id": "x"})),
            "The message was not read: mxr is not running"
        );
        assert_eq!(
            failed(&c, "write_calendar_event", &lunch),
            "I cannot write that: there is no calendar called \"Work\""
        );
        assert_eq!(
            failed(&c, "send_mail", &mail),
            "I cannot send that: Gmail is not set up"
        );

        // The question stores readable but not writable: what is waiting is
        // read, and recording the new question fails.
        let mut c = ctx(Requester::Owner);
        c.calendar_prepare = Some(std::sync::Arc::new(|w, _| Ok(w)));
        c.mail_prepare = Some(std::sync::Arc::new(|mut m: MailSend, _| {
            m.from = Some("yuki@gmail.com".into());
            Ok(m)
        }));
        c.mise = Some(a_mise_resolving_to(&c.home, "aqua:BurntSushi/ripgrep"));
        for store in ["actions.jsonl", "edits.jsonl", "installs.jsonl"] {
            let p = c.home.join(store);
            std::fs::write(&p, "").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o444)).unwrap();
        }
        for (tool, args) in [
            ("write_calendar_event", &lunch),
            ("send_mail", &mail),
            ("edit_agent", &json!({"role": "reviewer"})),
            ("install_tool", &json!({"tool": "ripgrep"})),
        ] {
            let why = failed(&c, tool, args);
            // A calendar write asks nothing now (#2026), nor a mail (#2036),
            // nor an edit (#2037): it makes the change.
            let said = match tool {
                "write_calendar_event" => "I cannot write that: ",
                "send_mail" => "I cannot send that: ",
                "edit_agent" => "I cannot make that change: ",
                _ => "I cannot ask for that: ",
            };
            assert!(why.starts_with(said), "{tool}: {why}");
            assert!(why.contains("Permission denied"), "{tool}: {why}");
        }
    }

    #[test]
    fn an_owner_only_tool_is_refused_for_another_person() {
        let c = ctx(Requester::Other {
            address: "bob@x".into(),
            party: None,
        });
        let out = Registry::standard().call(&c, "remember", &json!({"text": "x"}));
        match &out {
            Outcome::Refused { reason } => assert!(reason.contains("bob@x"), "{reason}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
        // And nothing was written: a refusal that still performs the action is
        // worse than no check at all.
        assert!(c.memory.all().unwrap().is_empty());
    }

    /// **A refusal carries a code: where it was made** (#1217), so a turn's
    /// guard tells two refusals for one reason from two for different ones,
    /// whatever names or counts are in their words.
    #[test]
    fn a_refusal_is_coded_by_where_it_was_made() {
        let root = root();
        let c = ctx_in(&root, "j1", "room1", Requester::Owner);
        let r = Registry::standard();
        let code = |args: Value| {
            let (out, code) = r.call_coded(&c, "take_on", &args);
            assert!(matches!(out, Outcome::Refused { .. }), "{out:?}");
            code.expect("a refusal has a code")
        };
        let a = code(json!({"title": "x", "pointer": "y", "verb": "do", "options": ["a", "b"]}));
        let b =
            code(json!({"title": "x", "pointer": "y", "verb": "answer", "options": ["c", "d"]}));
        assert_eq!(a, b, "one place, whatever the words");
        let other = code(json!({"title": "x", "pointer": "y", "verb": "do", "after": ["t404"]}));
        assert_ne!(a, other, "another place");
        let (out, none) = r.call_coded(&c, "take_on", &json!({"title": "x", "pointer": "z"}));
        assert!(out.is_ok(), "{out:?}");
        assert_eq!(none, None, "a call that was done has no code");
        // The registry's own refusals are named.
        let bob = ctx(Requester::Other {
            address: "bob@x".into(),
            party: None,
        });
        let (_, owner) = r.call_coded(&bob, "remember", &json!({"text": "x"}));
        assert_eq!(owner.as_deref(), Some("owner-only"));
    }

    /// **A call's own arguments, refused, are a refusal, not a failure**
    /// (#1217, deploy's review): each then has its code, and is counted as
    /// that reason. One from each kind of request.
    #[test]
    fn a_calls_own_arguments_refused_are_a_refusal() {
        let root = root();
        let c = ctx_in(&root, "j1", "room1", Requester::Owner);
        let r = Registry::standard();
        for (tool, args) in [
            (
                "take_on",
                json!({"title": "x", "pointer": "y", "verb": "do", "options": ["a", "b"]}),
            ),
            (
                "take_on",
                json!({"title": "x", "pointer": "y", "verb": "maybe"}),
            ),
            ("schedule_job", json!({"prompt": "p"})),
            ("read_file", json!({"path": "/etc/hostname"})),
            ("remember", json!({"text": ""})),
            ("forget", json!({})),
            ("read_skill", json!({"name": "no-such-skill"})),
            ("delete_schedule", json!({})),
            ("run", json!({"command": ""})),
        ] {
            let (out, code) = r.call_coded(&c, tool, &args);
            assert!(
                matches!(out, Outcome::Refused { .. }),
                "{tool} {args}: {out:?}"
            );
            assert!(code.is_some(), "{tool}");
        }
    }

    #[test]
    fn an_owner_only_tool_is_refused_for_a_system_trigger() {
        let c = ctx(Requester::System);
        assert!(matches!(
            Registry::standard().call(&c, "remember", &json!({"text": "x"})),
            Outcome::Refused { .. }
        ));
    }

    #[test]
    fn the_owner_may_use_it() {
        let c = ctx(Requester::Owner);
        let out = Registry::standard().call(&c, "remember", &json!({"text": "the budget is 40k"}));
        assert!(out.is_ok(), "{out:?}");
        assert_eq!(c.memory.all().unwrap().len(), 1);
    }

    /// A conversation with Yuki and Sam in it, and three memories: one learned
    /// in Yuki's 1:1, one whose audience is unknown, one learned in a group
    /// both were in.
    pub(super) fn yuki_and_sam_here(requester: Requester) -> ToolCtx {
        let mut c = ctx(requester);
        c.humans.add_human("yuki", "Yuki", "yuki@x");
        c.humans.add_human("sam", "Sam", "sam@x");
        c.here = Some(vilago_core::crossing::people_at(
            &c.humans,
            &["yuki@x".into(), "sam@x".into()],
        ));
        for (text, conv, audience) in [
            (
                "yuki's bank is the credit union",
                "yuki-1to1",
                Some(vec!["yuki@x"]),
            ),
            ("an old fact about yuki", "somewhere", None),
            (
                "the launch is friday",
                "launch",
                Some(vec!["yuki@x", "sam@x"]),
            ),
        ] {
            c.memory
                .remember(
                    text,
                    Provenance {
                        conv: ConvId(conv.into()),
                        conv_name: Some(conv.into()),
                        audience: audience
                            .clone()
                            .unwrap_or_default()
                            .into_iter()
                            .map(String::from)
                            .collect(),
                        audience_resolved: audience.is_some(),
                        learned_at: "0".into(),
                        ring: false,
                    },
                )
                .unwrap();
        }
        c
    }

    pub(super) fn text_of(o: Outcome) -> String {
        match o {
            Outcome::Ok(s) | Outcome::Refused { reason: s } | Outcome::Failed { reason: s } => s,
        }
    }

    /// **A link on the way to an inbox is never followed** (#570): at
    /// `inbox`, or at `inbox/<human>-<agent>`, either of which a member's
    /// shell can plant. Nothing is made where the link points. **One at
    /// `inbox` is moved aside, as itself, and a folder made** (the link
    /// sweep's L1), so the inbox opens in that; one at the agent's own name
    /// is refused.
    #[test]
    fn an_inbox_behind_a_link_is_refused() {
        let root = root();
        let conv = ConvId("room1".into());
        let key = InstanceKey::new("yuki", "j2");
        let room = room_dir(&root, &conv).unwrap();
        let victim = root.join("victim");
        std::fs::create_dir_all(&victim).unwrap();

        std::fs::remove_dir_all(room.join("inbox")).unwrap();
        std::os::unix::fs::symlink(&victim, room.join("inbox")).unwrap();
        assert!(open_inbox(&root, &conv, &key).is_ok());
        assert!(turn_folder(&root, &conv, &key, false).is_ok());
        assert!(std::fs::symlink_metadata(room.join("inbox"))
            .unwrap()
            .is_dir());
        assert!(!victim.join("yuki-j2").exists(), "made through the link");

        std::fs::remove_dir_all(room.join("inbox")).unwrap();
        std::fs::create_dir_all(room.join("inbox")).unwrap();
        std::os::unix::fs::symlink(&victim, room.join("inbox/yuki-j2")).unwrap();
        let e = format!("{:#}", open_inbox(&root, &conv, &key).unwrap_err());
        assert!(e.contains("a link there is refused"), "{e}");
    }

    /// **An agent woken about a review can search for the comments.**
    ///
    /// `is_conversation` is true for `AppSaid`, so it reaches `said_in`; without
    /// an arm there it is dropped, and the agent that was just told "3 comments
    /// came back" searches the room for a phrase from one and finds nothing.
    /// `Fired` has the same arm for the same reason.
    #[test]
    fn an_apps_output_can_be_found_by_searching_the_room() {
        let humans = Humans::default();
        let here = std::collections::BTreeMap::new();
        let ev = |kind| vilago_core::Event {
            seq: 1,
            at: 0,
            conv: vilago_core::ConvId("r".into()),
            actor: vilago_core::Actor::App {
                app: "review.xdc".into(),
            },
            cause: None,
            kind,
        };
        let with_body = ev(EventKind::AppSaid {
            app: "review.xdc".into(),
            info: "Yuki sent 1 comment for spec.md".into(),
            summary: None,
            body: vec!["spec.md:12: the retry is inside the loop".into()],
        });
        let (who, said) = said_in(&with_body, &humans, &here).expect("an app update is searchable");
        assert_eq!(who, "review.xdc");
        assert!(
            said.contains("the retry is inside the loop"),
            "the BODY is what somebody searches for, not the notification: {said}"
        );

        // An app with nothing but a notification still answers with it.
        let bare = ev(EventKind::AppSaid {
            app: "review.xdc".into(),
            info: "Yuki opened it".into(),
            summary: None,
            body: Vec::new(),
        });
        assert_eq!(said_in(&bare, &humans, &here).unwrap().1, "Yuki opened it");
    }

    #[test]
    fn an_unknown_tool_fails_rather_than_panicking() {
        let c = ctx(Requester::Owner);
        assert!(matches!(
            Registry::standard().call(&c, "nope", &json!({})),
            Outcome::Failed { .. }
        ));
    }

    #[test]
    fn a_handler_error_is_a_failure_not_a_refusal() {
        // The two are different things to a reader of the timeline: refused means a
        // rule said no, failed means it broke. A file that isn't there broke the
        // read; the call's own arguments, refused, are a rule saying no (#1217).
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        assert!(matches!(
            r.call(&c, "read_file", &json!({"path": "no-such-file.txt"})),
            Outcome::Failed { .. }
        ));
        assert!(matches!(
            r.call(&c, "remember", &json!({"text": "   "})),
            Outcome::Refused { .. }
        ));
    }

    #[test]
    fn every_tool_declares_an_authority() {
        // A new tool with no thought given to who may call it would default to
        // whatever the struct literal says; this makes the omission visible.
        for t in Registry::standard().tools() {
            assert!(
                matches!(
                    t.authority,
                    Authority::Anyone
                        | Authority::OwnerOnly
                        | Authority::OperatorOnly
                        | Authority::OwnerInPerson
                ),
                "{} has no authority",
                t.name
            );
        }
    }

    // ---- tasks -------------------------------------------------------------

    /// A fake `mise` in `root` that resolves any name to `backend`, has
    /// nothing installed, and offers version 15.1.0.
    pub(super) fn a_mise_resolving_to(root: &std::path::Path, backend: &str) -> PathBuf {
        let mise = root.join("fake-mise");
        vilago_core::test_support::write_script(
            &mise,
            &format!(
                "#!/bin/sh\ncase \"$1 $3\" in\n  \
                 'tool --json') echo '{{\"backend\":\"{backend}\"}}' ;;\n  \
                 'latest --installed') ;;\n  \
                 'latest ') echo 15.1.0 ;;\n  \
                 *) exit 1 ;;\nesac\n"
            ),
        )
        .unwrap();
        mise
    }

    /// **Every tool is classified for a ring note** (#1023, Yuki 2026-10-18):
    /// refused or allowed, never neither -- a new tool fails here until it
    /// is put on one list, so the grant can't widen by forgetting it.
    #[test]
    fn every_tool_is_classified_for_a_ring_note() {
        let r = Registry::standard();
        let mut all: Vec<&str> = r.names();
        all.extend(r.unlisted_names());
        all.sort_unstable();
        all.dedup();
        let mut classified: Vec<&str> = REDUCED_REFUSES
            .iter()
            .chain(REDUCED_ALLOWS)
            .copied()
            .collect();
        classified.sort_unstable();
        let twice: Vec<&str> = classified
            .windows(2)
            .filter(|w| w[0] == w[1])
            .map(|w| w[0])
            .collect();
        assert!(twice.is_empty(), "on both lists: {twice:?}");
        assert_eq!(
            all, classified,
            "a tool not classified for a ring note, or a name no tool has"
        );
    }

    /// A ctx in Yuki's seat on j2, as a ring note's turn.
    fn ring_ctx(root: &std::path::Path) -> ToolCtx {
        let probe = ctx_in(root, "j2", "room1", Requester::Owner);
        let seat = probe
            .humans
            .seat_of(&probe.instance)
            .expect("j2 has a seat");
        let mut c = ctx_in(root, "j2", &seat.0, Requester::Owner);
        c.turn = vilago_core::TurnId::pebble("<e1@x>");
        c
    }

    /// **A ring note's turn is refused each private or lasting tool**, by
    /// name, with the way to ask for it.
    #[test]
    fn a_ring_turn_is_refused_each_private_tool() {
        let root = root();
        let c = ring_ctx(&root);
        assert!(c.reduced());
        for name in REDUCED_REFUSES {
            let out = Registry::standard().call(&c, name, &json!({}));
            assert!(matches!(out, Outcome::Refused { .. }), "{name}: {out:?}");
            assert!(
                out.text().contains("ask me in a typed message"),
                "{name}: {}",
                out.text()
            );
        }
    }

    /// **A ring note remembers** (#1508, Yuki 2026-11-09: "remember I parked
    /// at h5" was refused until he typed it): kept marked as a ring note's,
    /// and `recall` says so. A typed message's memory in the same seat isn't
    /// marked, and a ring note replaces only what a ring note kept.
    #[test]
    fn a_ring_note_remembers_marked_as_its_own() {
        let root = root();
        let r = Registry::standard();
        let ring = ring_ctx(&root);
        let out = r.call(&ring, "remember", &json!({"text": "parked at h5"}));
        assert!(matches!(out, Outcome::Ok(_)), "{out:?}");
        let mut typed = ring_ctx(&root);
        typed.turn = vilago_core::TurnId::message("<m1@x>");
        let out = r.call(
            &typed,
            "remember",
            &json!({"text": "Team Snap renews in March"}),
        );
        assert!(matches!(out, Outcome::Ok(_)), "{out:?}");
        let kept: Vec<(String, bool)> = ring
            .memory
            .all()
            .unwrap()
            .into_iter()
            .map(|m| (m.text, m.provenance.ring))
            .collect();
        assert_eq!(
            kept,
            vec![
                ("parked at h5".to_string(), true),
                ("Team Snap renews in March".to_string(), false)
            ]
        );
        let recalled = r.call(&typed, "recall", &json!({}));
        let listed = recalled.text();
        assert!(
            listed.contains("[here, from a ring note] parked at h5"),
            "{listed}"
        );
        assert!(
            listed.contains("[here] Team Snap renews in March"),
            "{listed}"
        );
        let out = r.call(
            &ring,
            "remember",
            &json!({"text": "Team Snap renews in April", "replaces": 2}),
        );
        assert!(out.text().contains("can't replace it"), "{out:?}");
        let out = r.call(
            &ring,
            "remember",
            &json!({"text": "parked at h7", "replaces": 1}),
        );
        assert!(matches!(out, Outcome::Ok(_)), "{out:?}");
    }

    /// **Every tool is classified for a group with a visitor** (#971 R3):
    /// refused or kept, never neither, so a new tool fails here until placed.
    #[test]
    fn every_tool_is_classified_for_a_visitor_group() {
        let r = Registry::standard();
        let mut all: Vec<&str> = r.names();
        all.extend(r.unlisted_names());
        all.sort_unstable();
        all.dedup();
        let mut classified: Vec<&str> = VISITOR_REFUSES
            .iter()
            .chain(VISITOR_KEEPS)
            .copied()
            .collect();
        classified.sort_unstable();
        let twice: Vec<&str> = classified
            .windows(2)
            .filter(|w| w[0] == w[1])
            .map(|w| w[0])
            .collect();
        assert!(twice.is_empty(), "on both lists: {twice:?}");
        assert_eq!(
            all, classified,
            "a tool not classified for a visitor group, or a name no tool has"
        );
    }

    /// Yuki's agent's ctx in room1, a group, with Ann a visitor of it.
    fn with_a_visitor(requester: Requester) -> ToolCtx {
        let mut c = ctx(requester);
        c.humans
            .add_visitor(vilago_core::Visitor {
                key: "AAAA1111BBBB2222CCCC3333DDDD4444EEEE5555".into(),
                address: "ann@x".into(),
                name: "Ann".into(),
                group: "room1".into(),
                group_name: "Room".into(),
                made_by: vilago_core::HumanId("yuki".into()),
                made_at: 1,
                rest: Default::default(),
            })
            .unwrap();
        c
    }

    /// **Nothing of the person's in front of a visitor** (#971 R3, Yuki
    /// 2026-10-23): in a group with a visitor, each private tool is refused,
    /// the owner too, and told to ask in the one-to-one; what is about the
    /// group itself still works.
    #[test]
    fn each_private_tool_is_refused_in_a_group_with_a_visitor() {
        let c = with_a_visitor(Requester::Owner);
        assert!(c.visitor_here());
        for name in VISITOR_REFUSES {
            let out = Registry::standard().call(&c, name, &json!({}));
            assert!(matches!(out, Outcome::Refused { .. }), "{name}: {out:?}");
            assert!(
                out.text().contains("a visitor is in this group"),
                "{name}: {}",
                out.text()
            );
        }
        let out =
            Registry::standard().call(&c, "remember", &json!({"text": "the picnic is at noon"}));
        assert!(out.is_ok(), "{out:?}");
    }

    /// **A close in a group with a visitor copies nothing from the
    /// workspace** (#1515 S3): `task_act` is kept there, and its `files`
    /// copied a file of the workspace -- Yuki's, which `read_file` and
    /// `send_file` refuse in front of a visitor -- into the room. Refused,
    /// the row left open and the room without it; on a ring note's turn
    /// too, which writes only its ring folder. An envoy's notes, and Yuki's
    /// own typed turn with nobody else here, are copied as before.
    #[test]
    fn a_close_in_a_group_with_a_visitor_copies_nothing_from_the_workspace() {
        let r = Registry::standard();
        let ann = |c: &mut ToolCtx| {
            c.humans
                .add_visitor(vilago_core::Visitor {
                    key: "AAAA1111BBBB2222CCCC3333DDDD4444EEEE5555".into(),
                    address: "ann@x".into(),
                    name: "Ann".into(),
                    group: "room1".into(),
                    group_name: "Room".into(),
                    made_by: vilago_core::HumanId("yuki".into()),
                    made_at: 1,
                    rest: Default::default(),
                })
                .unwrap();
        };
        let close = |c: &ToolCtx, id: &str| {
            std::fs::write(c.workspace.join("plans.md"), "Yuki's plans").unwrap();
            r.call(
                c,
                "task_act",
                &json!({"id": id, "act": "close", "note": "done", "files": ["plans.md"]}),
            )
        };
        let (_tmp, mut j1, id) = a_row_to_close("vt-1515-visitor");
        ann(&mut j1);
        assert!(j1.visitor_here());
        let out = close(&j1, &id.0);
        assert!(
            matches!(out, Outcome::Refused { .. })
                && out.text().contains("a visitor is in this group"),
            "{out:?}"
        );
        assert!(!j1.room.join("plans.md").exists(), "copied into the room");
        let row = j1.tasks.row(&id).unwrap().unwrap();
        assert!(
            !row.state.is_terminal() && row.produced.is_empty(),
            "{row:?}"
        );

        let (_tmp, mut ring, id) = a_row_to_close("vt-1515-ring");
        ring.turn = vilago_core::TurnId::pebble("<e1@x>");
        assert!(ring.reduced());
        let out = close(&ring, &id.0);
        assert!(
            matches!(out, Outcome::Refused { .. })
                && out.text().contains("ask me in a typed message"),
            "{out:?}"
        );
        assert!(!ring.room.join("plans.md").exists(), "a ring note copied");
        assert!(!ring.tasks.row(&id).unwrap().unwrap().state.is_terminal());

        let (_tmp, mut envoy, id) = a_row_to_close("vt-1515-envoy");
        ann(&mut envoy);
        let me = envoy.instance.clone();
        envoy
            .humans
            .set_instance_kind(&me, vilago_core::AgentKind::Envoy);
        let out = close(&envoy, &id.0);
        assert!(out.is_ok(), "an envoy's notes: {out:?}");
        assert!(envoy.room.join("plans.md").exists());

        let (_tmp, j1, id) = a_row_to_close("vt-1515-typed");
        let out = close(&j1, &id.0);
        assert!(out.is_ok(), "Yuki's own: {out:?}");
        assert!(j1.room.join("plans.md").exists());
    }

    /// **An open visit request counts** (#971 R1 and R3, deploy's review of
    /// #1194): the founder tapped Make visitor and the loop hasn't made them
    /// yet. With residents alone, nothing is refused.
    #[test]
    fn an_open_visit_request_for_this_group_counts_as_a_visitor() {
        let c = ctx(Requester::Owner);
        assert!(!c.visitor_here(), "residents alone");
        vilago_core::VisitRequests::open(&c.home)
            .unwrap()
            .ask(
                &vilago_core::HumanId("yuki".into()),
                "room1",
                "AAAA1111",
                1,
                1,
                "00aa11bb22cc33dd",
            )
            .unwrap();
        assert!(c.visitor_here());
        let out = Registry::standard().call(&c, "search_mail", &json!({"query": "x"}));
        assert!(out.text().contains("a visitor is in this group"), "{out:?}");
    }

    /// **Only a group** (#971 R3): somebody unknown in a one-to-one is no
    /// visitor of a group, and narrows nothing here.
    #[test]
    fn somebody_unknown_in_a_one_to_one_is_no_visitor() {
        let mut c = ctx(Requester::Owner);
        c.conv = ConvId::direct("yuki@x", "j2@x");
        c.here = Some(vilago_core::crossing::people_at(
            &c.humans,
            &["eve@x".into()],
        ));
        assert!(!c.visitor_here());
        c.conv = ConvId("room1".into());
        assert!(c.visitor_here(), "the same stranger in a group");
    }

    /// **Nothing added to the group once a visitor was asked for mid-turn**
    /// (#971 R3b; deploy): the turn began with its person's tools, so a row,
    /// a note, a file or the group's picture waits. A turn that began after
    /// the request was narrowed from its start, and adds as usual.
    #[test]
    fn what_a_turn_adds_to_its_group_waits_once_a_visitor_was_asked_for_mid_turn() {
        let r = Registry::standard();
        let c = ctx(Requester::Owner);
        let out = r.call(
            &c,
            "task_act",
            &json!({"id": "t9", "act": "note", "note": "x"}),
        );
        assert!(!out.text().contains("a visitor"), "before: {out:?}");
        vilago_core::VisitRequests::open(&c.home)
            .unwrap()
            .ask(
                &vilago_core::HumanId("yuki".into()),
                "room1",
                "AAAA1111",
                1,
                1,
                "00aa11bb22cc33dd",
            )
            .unwrap();
        assert!(c.visitor_arrived());
        // **And a job set here** (#1202's review, F-a): its prompt is in the
        // group's record when it fires, and `list_schedules` shows it.
        let out = r.call(&c, "schedule_job", &json!({}));
        assert!(
            out.text().contains("a visitor was asked for here"),
            "schedule_job: {}",
            out.text()
        );
        for name in VISITOR_HOLDS {
            let out = r.call(&c, name, &json!({}));
            assert!(matches!(out, Outcome::Refused { .. }), "{name}: {out:?}");
            assert!(
                out.text().contains("a visitor was asked for here"),
                "{name}: {}",
                out.text()
            );
        }
        let mut later = ctx(Requester::Owner);
        later.home = c.home.clone();
        later.began = vilago_core::now() + 100;
        assert!(
            !later.visitor_arrived(),
            "a turn that began after the request"
        );
    }

    /// **An envoy keeps its notes in a group with a visitor** (#1199's
    /// review, F2): its file tools reach only this chat's notes, and an envoy
    /// is what answers a visitor. Its own list governs it.
    #[test]
    fn an_envoy_keeps_its_notes_tools_in_a_group_with_a_visitor() {
        let mut c = with_a_visitor(Requester::Owner);
        let me = c.instance.clone();
        c.humans
            .set_instance_kind(&me, vilago_core::AgentKind::Envoy);
        let out = Registry::standard().call(&c, "list_files", &json!({}));
        assert!(
            !out.text().contains("a visitor is in this group"),
            "{out:?}"
        );
        // **Only its notes' tools** (#1202's review, F-g): `my_tasks` lists
        // rows from its person's other groups.
        let out = Registry::standard().call(&c, "my_tasks", &json!({}));
        assert!(out.text().contains("a visitor is in this group"), "{out:?}");
    }

    /// **This chat's jobs are listed in it** (#1199's review, F3):
    /// `list_schedules` lists only this chat's, and `delete_schedule` needs
    /// their ids.
    #[test]
    fn list_schedules_is_kept_in_a_group_with_a_visitor() {
        let c = with_a_visitor(Requester::Owner);
        let out = Registry::standard().call(&c, "list_schedules", &json!({}));
        assert!(
            !out.text().contains("a visitor is in this group"),
            "{out:?}"
        );
    }

    /// **Who is here unknown: the state as it is now counts** (#1199's
    /// review, F4): a work turn's registry can be minutes old, so a visitor
    /// made since, or a record this build can't read, counts from state.json.
    #[test]
    fn with_nobody_known_here_a_visitor_in_the_live_state_counts() {
        let mut c = ctx(Requester::Owner);
        c.here = None;
        assert!(!c.visitor_here());
        let state = c.home.join("state.json");
        std::fs::write(
            &state,
            r#"{"registry":{"visitors":[{"group":"room1","key":"AAAA"}]}}"#,
        )
        .unwrap();
        assert!(c.visitor_here(), "a record made since the turn began");
        std::fs::write(
            &state,
            r#"{"registry":{"visitors":[],"visitors_unread":[{"x":1}]}}"#,
        )
        .unwrap();
        assert!(c.visitor_here(), "a record this build can't read");
        std::fs::write(&state, r#"{"registry":{"visitors":[]}}"#).unwrap();
        assert!(!c.visitor_here(), "none");
    }

    /// **Where the output lands** (#971 R3; deploy): a job firing into a
    /// group with a visitor, and a work turn on a row handed on from one --
    /// whose `here` is None, since its agent isn't in the group -- are each
    /// refused the person's private tools there.
    #[test]
    fn a_job_or_a_handed_on_row_landing_in_a_visitor_group_is_refused_private_tools() {
        let r = Registry::standard();
        let mut job = with_a_visitor(Requester::Owner);
        job.turn = vilago_core::TurnId::scheduled(&vilago_core::ScheduleId("s1".into()), 1);
        job.unattended = true;
        let out = r.call(&job, "search_mail", &json!({"query": "x"}));
        assert!(
            out.text().contains("a visitor is in this group"),
            "a job: {out:?}"
        );
        let mut work = with_a_visitor(Requester::Owner);
        work.here = None;
        work.task = Some(vilago_core::TaskId("t1".into()));
        let out = r.call(&work, "read_file", &json!({"path": "notes.md"}));
        assert!(
            out.text().contains("a visitor is in this group"),
            "a hand-off: {out:?}"
        );
    }

    /// **Every tool is classified for an envoy** (#971 PR 3a): refused or
    /// allowed, never neither, so a new tool fails here until it is placed.
    #[test]
    fn every_tool_is_classified_for_an_envoy() {
        let r = Registry::standard();
        let mut all: Vec<&str> = r.names();
        all.extend(r.unlisted_names());
        // **And the quiet run's own** (#1933).
        all.extend(Registry::quiet_run().names());
        all.sort_unstable();
        all.dedup();
        let mut classified: Vec<&str> = ENVOY_REFUSES.iter().chain(ENVOY_ALLOWS).copied().collect();
        classified.sort_unstable();
        let twice: Vec<&str> = classified
            .windows(2)
            .filter(|w| w[0] == w[1])
            .map(|w| w[0])
            .collect();
        assert!(twice.is_empty(), "on both lists: {twice:?}");
        assert_eq!(
            all, classified,
            "a tool not classified for an envoy, or a name no tool has"
        );
    }

    /// A ctx for j2 in room1, j2 being an envoy.
    fn envoy_ctx(root: &std::path::Path) -> ToolCtx {
        let mut c = ctx_in(root, "j2", "room1", Requester::Owner);
        for i in c.humans.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
            i.kind = vilago_core::AgentKind::Envoy;
        }
        c
    }

    /// **And in a group with a visitor, which is where an envoy works** (#2035,
    /// j2's review): `send_for_review` is kept with its notes' file tools, as
    /// `send_file` is. Otherwise the style's "the reviewer first" meets "a
    /// visitor is in this group", which talks about its person's own things
    /// to the visitor.
    #[test]
    fn an_envoy_keeps_the_reviewer_in_a_group_with_a_visitor() {
        let root = root();
        let mut c = envoy_ctx(&root);
        c.humans
            .add_visitor(vilago_core::Visitor {
                key: "AAAA1111BBBB2222CCCC3333DDDD4444EEEE5555".into(),
                address: "ann@x".into(),
                name: "Ann".into(),
                group: "room1".into(),
                group_name: "Room".into(),
                made_by: vilago_core::HumanId("yuki".into()),
                made_at: 1,
                rest: Default::default(),
            })
            .unwrap();
        assert!(c.visitor_here(), "the visitor is in this group");
        let wrote = Registry::standard().call(
            &c,
            "write_file",
            &json!({"path": "plan.md", "text": "# Plan\n\nGo by ferry.\n"}),
        );
        assert!(wrote.is_ok(), "{}", wrote.text());
        let out = Registry::standard().call(&c, "send_for_review", &json!({"path": "plan.md"}));
        assert!(out.is_ok(), "{}", out.text());
        assert!(
            !out.text().contains("a visitor is in this group"),
            "{}",
            out.text()
        );
        assert_eq!(c.outbox.pending().unwrap().len(), 1);
    }

    /// **An envoy puts a file from its notes in its group's reviewer** (#2035),
    /// as `send_file` may. #971's design lists no reason for the refusal beyond
    /// §4.2's "no files but its notes", which the same folder confines here.
    #[test]
    fn an_envoy_may_put_a_file_from_its_notes_in_the_reviewer() {
        assert!(!ENVOY_REFUSES.contains(&"send_for_review"));
        assert!(ENVOY_ALLOWS.contains(&"send_for_review"));
        assert!(ENVOY_NOTES_TOOLS.contains(&"send_for_review"));
        let root = root();
        let c = envoy_ctx(&root);
        let wrote = Registry::standard().call(
            &c,
            "write_file",
            &json!({"path": "plan.md", "text": "# Plan\n\nGo by ferry.\n"}),
        );
        assert!(wrote.is_ok(), "{}", wrote.text());
        let out = Registry::standard().call(&c, "send_for_review", &json!({"path": "plan.md"}));
        assert!(out.is_ok(), "{}", out.text());
        assert_eq!(c.outbox.pending().unwrap().len(), 1);
        // Still only its notes: a path out of them is refused.
        let out = Registry::standard().call(
            &c,
            "send_for_review",
            &json!({"path": "../../../../etc/hostname"}),
        );
        assert!(!out.is_ok(), "{}", out.text());
        assert_eq!(c.outbox.pending().unwrap().len(), 1);
    }

    /// **An envoy is refused every local or personal tool** (#971 §4.2),
    /// whoever asks.
    #[test]
    fn an_envoy_is_refused_each_local_or_personal_tool() {
        let root = root();
        let c = envoy_ctx(&root);
        assert!(c.envoy());
        for name in ENVOY_REFUSES {
            let out = Registry::standard().call(&c, name, &json!({}));
            assert!(matches!(out, Outcome::Refused { .. }), "{name}: {out:?}");
            assert!(
                out.text().contains("isn't something an envoy does"),
                "{name}: {}",
                out.text()
            );
        }
    }

    /// **A tool on neither list is refused an envoy** (#971 §4.2; deploy's
    /// review of #1128, M1): the gate is an allow-list, so a tool added
    /// unclassified -- or an envoy whose definition names no tools -- gives it
    /// nothing new.
    #[test]
    fn an_envoy_is_refused_a_tool_on_neither_list() {
        let root = root();
        let c = envoy_ctx(&root);
        let mut r = Registry::standard();
        let t = r.tools.iter_mut().find(|t| t.name == "my_tasks").unwrap();
        t.name = "a_tool_on_neither_list";
        let out = r.call(&c, "a_tool_on_neither_list", &json!({}));
        assert!(
            out.text().contains("isn't something an envoy does"),
            "{}",
            out.text()
        );
    }

    /// Two things j2 learned: one in a direct chat with Yuki, one in a group.
    fn learned_in_a_direct_chat_and_a_group(c: &ToolCtx) {
        for (text, conv) in [
            (
                "yuki's bank is the credit union",
                vilago_core::ConvId::direct("j2@x", "yuki@x"),
            ),
            ("the launch is friday", vilago_core::ConvId("launch".into())),
        ] {
            c.memory
                .remember(
                    text,
                    vilago_core::Provenance {
                        conv,
                        conv_name: Some("there".into()),
                        audience: vec!["yuki@x".into()],
                        audience_resolved: true,
                        learned_at: "0".into(),
                        ring: false,
                    },
                )
                .unwrap();
        }
    }

    /// **An envoy's recall never returns what it learned in a direct chat**
    /// (#971 §4.3), even asked by its own person; an ordinary agent's owner
    /// sees both.
    #[test]
    fn an_envoys_recall_leaves_out_its_direct_chats() {
        let root = root();
        let c = envoy_ctx(&root);
        learned_in_a_direct_chat_and_a_group(&c);
        let said = tests::text_of(Registry::standard().call(&c, "recall", &json!({"query": ""})));
        assert!(said.contains("the launch is friday"), "{said}");
        assert!(
            !said.contains("credit union"),
            "learned in a direct chat: {said}"
        );
        // In the direct chat itself, its groups' records are still found.
        let mut c = c;
        c.conv = vilago_core::ConvId::direct("j2@x", "yuki@x");
        let said = tests::text_of(Registry::standard().call(&c, "recall", &json!({"query": ""})));
        assert!(
            said.contains("the launch is friday"),
            "in the direct chat: {said}"
        );
        assert!(!said.contains("credit union"), "in the direct chat: {said}");

        let root = tests::root();
        let plain = ctx_in(&root, "j2", "room1", Requester::Owner);
        learned_in_a_direct_chat_and_a_group(&plain);
        let said =
            tests::text_of(Registry::standard().call(&plain, "recall", &json!({"query": ""})));
        assert!(
            said.contains("the launch is friday") && said.contains("credit union"),
            "{said}"
        );
    }

    /// **An envoy keeps nothing from a direct chat** (#971 §4.3): `remember`
    /// and `forget` are refused in one, with anyone, and allowed in a group;
    /// an ordinary agent's are allowed in both.
    #[test]
    fn an_envoy_keeps_nothing_from_a_direct_chat() {
        let root = root();
        let refused = |c: &ToolCtx, name: &str| {
            Registry::standard()
                .call(c, name, &json!({"text": "x", "id": 1}))
                .text()
                .contains("keeps no memory from a one-to-one")
        };
        let mut c = envoy_ctx(&root);
        for with in ["yuki@x", "sam@x"] {
            c.conv = vilago_core::ConvId::direct("j2@x", with);
            for name in ["remember", "forget"] {
                assert!(refused(&c, name), "{name} with {with}");
            }
        }
        let group = envoy_ctx(&root);
        assert!(!refused(&group, "remember"));
        let mut plain = ctx_in(&root, "j2", "room1", Requester::Owner);
        plain.conv = vilago_core::ConvId::direct("j2@x", "yuki@x");
        assert!(!refused(&plain, "remember"));
    }

    /// **An envoy writes only Markdown, in its notes** (#971 PR 3c, LLD 4.3):
    /// a `.md` file is written in its folder; anything else, and anything in
    /// the room's folder, is refused. Reading the room's folder, where an
    /// incoming attachment is, isn't; and an agent's writes are as before.
    #[test]
    fn an_envoy_writes_only_markdown_in_its_notes() {
        let root = root();
        let c = envoy_ctx(&root);
        let call = |c: &ToolCtx, name: &str, args: Value| Registry::standard().call(c, name, &args);
        let out = call(
            &c,
            "write_file",
            json!({"path": "plan.md", "text": "# plan"}),
        );
        assert!(out.is_ok(), "{}", out.text());
        assert!(c.workspace.join("plan.md").exists());
        let out = call(
            &c,
            "write_file",
            json!({"path": "TODO.MD", "text": "# todo"}),
        );
        assert!(out.is_ok(), "whatever its case: {}", out.text());
        for args in [
            json!({"path": "run.sh", "text": "x"}),
            json!({"path": "plan.md", "text": "x", "shared": true}),
            json!({"path": "plan.md", "text": "x", "share": true}),
        ] {
            let out = call(&c, "write_file", args.clone());
            assert!(matches!(out, Outcome::Refused { .. }), "{args}: {out:?}");
        }
        let read = call(&c, "read_file", json!({"path": "a.md", "shared": true}));
        assert!(!matches!(read, Outcome::Refused { .. }), "{read:?}");
        let plain_root = tests::root();
        let plain = ctx_in(&plain_root, "j2", "room1", Requester::Owner);
        let out = call(&plain, "write_file", json!({"path": "run.sh", "text": "x"}));
        assert!(out.is_ok(), "{}", out.text());
    }

    /// **An envoy keeps its talk, tasks, jobs and memory**, and an ordinary
    /// agent is never held to an envoy's limits.
    #[test]
    fn an_envoy_keeps_the_rest_and_an_agent_is_not_held_to_it() {
        let root = root();
        let c = envoy_ctx(&root);
        for name in ENVOY_ALLOWS {
            let out = Registry::standard().call(&c, name, &json!({}));
            assert!(
                !out.text().contains("isn't something an envoy does"),
                "{name}: {}",
                out.text()
            );
        }
        let plain = ctx_in(&root, "j2", "room1", Requester::Owner);
        assert!(!plain.envoy());
        for name in ENVOY_REFUSES {
            let out = Registry::standard().call(&plain, name, &json!({}));
            assert!(
                !out.text().contains("isn't something an envoy does"),
                "{name}: {}",
                out.text()
            );
        }
    }

    /// **A typed message is never reduced**, in the same seat.
    #[test]
    fn a_typed_message_is_not_reduced() {
        let root = root();
        let mut c = ring_ctx(&root);
        c.turn = vilago_core::TurnId::message("<m1@x>");
        assert!(!c.reduced());
        for name in REDUCED_REFUSES {
            let out = Registry::standard().call(&c, name, &json!({}));
            assert!(
                !out.text().contains("ask me in a typed message"),
                "{name}: {}",
                out.text()
            );
        }
    }

    /// **What a ring note is for still works**: a call, a job, a task.
    #[test]
    fn calls_jobs_and_tasks_are_left_to_a_ring_turn() {
        let root = root();
        let c = ring_ctx(&root);
        for name in [
            "call_person",
            "schedule_job",
            "take_on",
            "task_act",
            "run",
            "send_mail",
        ] {
            let out = Registry::standard().call(&c, name, &json!({}));
            assert!(
                !out.text().contains("ask me in a typed message"),
                "{name}: {}",
                out.text()
            );
        }
    }

    /// **A ring note does nothing it can't keep as the ring's** (#1023,
    /// deploy's review of #1111): where no mark can be written, its task
    /// act is refused before it is done.
    #[test]
    fn a_ring_note_does_nothing_its_mark_cant_follow() {
        let root = root();
        let ring = ring_ctx(&root);
        std::fs::create_dir_all(ring.tasks.path().with_file_name("tasks-reduced.jsonl")).unwrap();
        let out = Registry::standard().call(
            &ring,
            "take_on",
            &json!({"title": "kept?", "pointer": "kept.md"}),
        );
        assert!(matches!(out, Outcome::Refused { .. }), "{out:?}");
        assert!(out.text().contains("Nothing was done"), "{}", out.text());
        assert!(ring
            .tasks
            .rows()
            .unwrap()
            .iter()
            .all(|r| r.title.as_deref() != Some("kept?")));
    }

    /// **A row a ring note raises runs reduced** (#1023, Yuki 2026-10-18):
    /// the work on it, and a next step that follows it; a row raised in a
    /// typed message doesn't.
    #[test]
    fn a_row_a_ring_note_raises_runs_reduced() {
        let root = root();
        let r = Registry::standard();
        let ring = ring_ctx(&root);
        let made = r.call(
            &ring,
            "take_on",
            &json!({"title": "from the ring", "pointer": "ring.md"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        let mut typed = ring_ctx(&root);
        typed.turn = vilago_core::TurnId::message("<m1@x>");
        let made = r.call(
            &typed,
            "take_on",
            &json!({"title": "typed", "pointer": "typed.md"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        let rows = ring.tasks.rows().unwrap();
        let id_of = |t: &str| {
            rows.iter()
                .find(|r| r.title.as_deref() == Some(t))
                .unwrap_or_else(|| panic!("no row {t}"))
                .id
                .clone()
        };
        let later = || {
            let mut c = ring_ctx(&root);
            c.turn = vilago_core::TurnId::message("<w@x>");
            c
        };
        let mut work = later();
        work.task = Some(id_of("from the ring"));
        assert!(work.reduced(), "work on the ring's row");
        let out = r.call(&work, "read_mail", &json!({}));
        assert!(
            out.text().contains("ask me in a typed message"),
            "{}",
            out.text()
        );
        let mut next = later();
        next.follows = vec![id_of("from the ring")];
        assert!(next.reduced(), "a next step after it");
        let mut other = later();
        other.task = Some(id_of("typed"));
        assert!(!other.reduced(), "work on the typed row");
    }

    /// **A command's log goes to the `.tmp` the ring note's turn made**
    /// (deploy's review of #1220): not where `ring` points if a full turn
    /// flips it to a link meanwhile.
    #[test]
    fn a_run_log_goes_to_the_tmp_as_made_whatever_ring_becomes() {
        let ws = vilago_core::test_support::scratch("run-log-flip").join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let ring = ring_folder_made(&ws).unwrap();
        let target = ws.with_file_name("target");
        std::fs::create_dir_all(target.join(".tmp")).unwrap();
        std::fs::rename(ws.join("ring"), ws.join("ring-was")).unwrap();
        std::os::unix::fs::symlink(&target, ws.join("ring")).unwrap();
        let (_, name, _) = open_run_log(&ws.join("ring").join(".tmp"), Some(ring.tmp)).unwrap();
        assert!(ws.join("ring-was/.tmp").join(&name).exists(), "{name}");
        assert_eq!(std::fs::read_dir(target.join(".tmp")).unwrap().count(), 0);
    }

    /// **What's moved aside from a workspace's `.tmp` never replaces what is
    /// there already** (deploy's review of #1221): a name taken by an earlier
    /// move gets another, and the turn goes on.
    #[test]
    fn a_workspace_tmp_moved_aside_never_replaces_what_is_there() {
        let ws = vilago_core::test_support::scratch("tmp-aside-clash").join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join(".tmp"), "the agent's").unwrap();
        let now = vilago_core::now();
        for s in [now, now + 1] {
            std::fs::write(ws.join(format!(".tmp.not-a-folder-{s}")), "older").unwrap();
        }
        workspace_tmp(&ws, &"yuki/j1").unwrap();
        assert!(ws.join(".tmp").is_dir());
        for s in [now, now + 1] {
            let p = ws.join(format!(".tmp.not-a-folder-{s}"));
            assert_eq!(std::fs::read_to_string(p).unwrap(), "older");
        }
        let aside = std::fs::read_dir(&ws)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".tmp.not-a-folder-")
            })
            .count();
        assert_eq!(aside, 3);
    }

    /// **What a member planted at a room's `docs`, `src` or `tmp` is moved
    /// aside, as itself** (the link sweep's L1): a file, a FIFO and a
    /// dangling link no longer stop `room_dir`, and so every turn in the
    /// room. Each comes back a folder; nothing is followed, and nothing made
    /// where a link points.
    #[test]
    fn what_a_member_planted_in_a_rooms_folder_is_moved_aside() {
        let home = vilago_core::test_support::scratch("room-planted");
        let conv = ConvId("g-planted-room-0001".into());
        let d = room_dir(&home, &conv).unwrap();
        for sub in ["docs", "src", "tmp"] {
            std::fs::remove_dir(d.join(sub)).unwrap();
        }
        std::fs::write(d.join("docs"), "a member's file").unwrap();
        let fifo = std::process::Command::new("mkfifo")
            .arg(d.join("src"))
            .status()
            .unwrap();
        assert!(fifo.success());
        let elsewhere = home.join("elsewhere");
        std::os::unix::fs::symlink(&elsewhere, d.join("tmp")).unwrap();
        assert_eq!(room_dir(&home, &conv).unwrap(), d);
        for sub in ["docs", "src", "tmp", "inbox"] {
            let m = std::fs::symlink_metadata(d.join(sub)).unwrap();
            assert!(m.is_dir(), "{sub}");
        }
        assert!(!elsewhere.exists(), "nothing made where the link points");
        let aside = |sub: &str| {
            std::fs::read_dir(&d)
                .unwrap()
                .flatten()
                .find(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(&format!(".{sub}.not-a-folder-"))
                })
                .unwrap_or_else(|| panic!("{sub} moved aside"))
                .path()
        };
        assert_eq!(
            std::fs::read_to_string(aside("docs")).unwrap(),
            "a member's file"
        );
        use std::os::unix::fs::FileTypeExt as _;
        assert!(std::fs::symlink_metadata(aside("src"))
            .unwrap()
            .file_type()
            .is_fifo());
        assert_eq!(std::fs::read_link(aside("tmp")).unwrap(), elsewhere);
    }

    /// **A system folder this host lacks isn't granted** (#1525): `/lib64`
    /// was granted whether or not it was there, and arm64 has none, so a
    /// rule on a missing path would fail every turn's sandbox and every
    /// `run`'s. One that is there is.
    #[test]
    fn a_system_folder_this_host_lacks_isnt_granted() {
        let sb = where_they_are(
            vilago_sandbox::Sandbox::new(),
            &["/usr", "/no-such-lib64-here"],
        );
        assert_eq!(sb.rules(), ["ro /usr"]);
        assert!(sb.build().is_ok());
    }

    /// **A turn whose room has no folder points nowhere a room can be, and
    /// nothing makes it** (the link sweep's L2): `shared/.unavailable`, which
    /// no slug is, `unavailable`'s own included; and a copy into it is
    /// refused rather than making it.
    #[test]
    fn a_turn_with_no_room_folder_points_nowhere_and_nothing_makes_it() {
        let home = vilago_core::test_support::scratch("no-room-folder");
        let none = no_room_folder(&home);
        assert_eq!(none, home.join("shared").join(".unavailable"));
        for id in [
            "unavailable",
            ".unavailable",
            "g..x",
            "d_.x",
            "a/b",
            "..",
            "",
        ] {
            let slug = ConvId(id.into()).slug();
            assert!(!slug.starts_with('.'), "{id:?} -> {slug:?}");
            assert_ne!(home.join("shared").join(&slug), none, "{id:?}");
        }
        let mut c = ctx(Requester::Owner);
        c.room = no_room_folder(&c.workspace.parent().unwrap().join("home"));
        std::fs::write(c.workspace.join("f.txt"), "mine").unwrap();
        assert!(copy_from_workspace(&c, "f.txt").is_err());
        assert!(!c.room.exists(), "never made");
    }

    /// **A ring note writes only into its ring folder** (#1023, Yuki
    /// 2026-10-18; the grant's final review, C2): `ring/` in the workspace,
    /// never where a later turn takes a file as its own -- a `.gitconfig` in
    /// the workspace runs on the next `git status`. A typed message writes
    /// where it did.
    #[test]
    fn a_ring_note_writes_only_into_its_ring_folder() {
        let root = root();
        let r = Registry::standard();
        let ring = ring_ctx(&root);
        for args in [
            json!({"path": ".gitconfig", "text": "[core]\n"}),
            json!({"path": "x.md", "text": "x", "shared": true}),
        ] {
            let out = r.call(&ring, "write_file", &args);
            assert!(
                matches!(out, Outcome::Refused { .. }) && out.text().contains("ring/"),
                "{args}: {}",
                out.text()
            );
        }
        assert!(!ring.workspace.join(".gitconfig").exists());
        let out = r.call(
            &ring,
            "write_file",
            &json!({"path": "ring/idea.md", "text": "an idea"}),
        );
        assert!(out.is_ok(), "{}", out.text());
        assert!(ring_folder(&ring.workspace).join("idea.md").exists());
        let mut typed = ring_ctx(&root);
        typed.turn = vilago_core::TurnId::message("<m1@x>");
        let out = r.call(
            &typed,
            "write_file",
            &json!({"path": "notes.md", "text": "x"}),
        );
        assert!(out.is_ok(), "{}", out.text());
    }

    /// **A ring note someone else sent writes no file** (#1928): not even
    /// `ring/`, which is its person's own ring notes' HOME, where what it
    /// left would be read as theirs. Yuki's own ring note, the control,
    /// writes there.
    #[test]
    fn a_ring_note_someone_else_sent_writes_no_file() {
        let root = root();
        let r = Registry::standard();
        let yukis = ring_ctx(&root);
        let mut bobs = ring_ctx(&root);
        bobs.requester = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        assert!(bobs.reduced() && bobs.for_another());
        let args = json!({"path": "ring/.gitconfig", "text": "[core]\n"});
        let out = r.call(&bobs, "write_file", &args);
        assert!(
            matches!(out, Outcome::Refused { .. })
                && out.text().contains("writes nothing that stays"),
            "{}",
            out.text()
        );
        assert!(!ring_folder(&bobs.workspace).join(".gitconfig").exists());
        let out = r.call(&yukis, "write_file", &args);
        assert!(out.is_ok(), "{}", out.text());
        assert!(ring_folder(&yukis.workspace).join(".gitconfig").exists());
    }

    /// **A ring note's Bluesky post is a plain one** (#1023, Yuki
    /// 2026-10-18; the grant's final review, I3): a mention, a reply or a
    /// quote is looked up before the tap -- a made-up handle carries words
    /// out -- so each is refused, and so are likes, DMs and `install_tool`.
    #[test]
    fn a_ring_notes_bluesky_post_is_plain() {
        let root = root();
        let r = Registry::standard();
        let ring = ring_ctx(&root);
        for args in [
            json!({"text": "hi @alice.bsky.social"}),
            json!({"text": "yes", "reply_to": "at://did:plc:abc/app.bsky.feed.post/3k"}),
            json!({"text": "this", "quote": "https://bsky.app/profile/a.bsky.social/post/3k"}),
        ] {
            let out = r.call(&ring, "bluesky_post", &args);
            assert!(
                out.text().contains("ask me in a typed message"),
                "{args}: {}",
                out.text()
            );
        }
        let out = r.call(
            &ring,
            "bluesky_post",
            &json!({"text": "a plain post, see example.com"}),
        );
        assert!(
            !out.text().contains("ask me in a typed message"),
            "{}",
            out.text()
        );
        for name in ["bluesky_react", "bluesky_message", "install_tool"] {
            assert!(REDUCED_REFUSES.contains(&name), "{name}");
        }
    }

    /// **A ring note's mail and post go at once too** (#2060; the person, 26
    /// Nov: "Ring notes send at once too"; ADR 0012's amendment): as a typed
    /// request's since #2036, recorded as allowed with no card, once each.
    /// What else it's held to stays: a mention or a reply is refused, and so
    /// is reading their mail.
    #[test]
    fn a_ring_notes_mail_and_post_go_at_once_too() {
        let root = root();
        let r = Registry::standard();
        let mut ring = ring_ctx(&root);
        assert!(ring.reduced());
        ring.mail_prepare = Some(std::sync::Arc::new(
            |mut m: vilago_core::actions::MailSend, _| {
                m.from = Some("yuki@gmail.com".into());
                Ok(m)
            },
        ));
        ring.bluesky_prepare = Some(std::sync::Arc::new(|a, _, _| {
            use vilago_core::actions::{Action, PostReady};
            Ok(match a {
                Action::BlueskyPost(mut p) => {
                    p.ready = Some(PostReady {
                        as_handle: "yuki.bsky.social".into(),
                        as_did: "did:plc:yuki1".into(),
                        facets: vec![],
                        root: None,
                        parent: None,
                        quoted: None,
                        images: vec![],
                    });
                    Action::BlueskyPost(p)
                }
                other => other,
            })
        }));
        for (tool, args) in [
            (
                "send_mail",
                json!({"to": ["sam@example.org"], "subject": "Lunch", "body": "Tuesday at noon?"}),
            ),
            ("bluesky_post", json!({"text": "a plain post"})),
        ] {
            let out = r.call(&ring, tool, &args);
            assert!(
                out.is_ok()
                    && out.text().starts_with("The harness is going to")
                    && out.text().contains("now, with no card")
                    && !out.text().contains("I have asked"),
                "{tool}: {}",
                out.text()
            );
        }
        assert!(
            ring.questions.actions.live().unwrap().is_empty(),
            "a card waits"
        );
        assert_eq!(
            ring.questions.actions.pending().unwrap().len(),
            2,
            "one allowed record each"
        );
        // **The rest of the ring's grant stays.**
        for args in [
            json!({"text": "hi @alice.bsky.social"}),
            json!({"text": "yes", "reply_to": "at://did:plc:abc/app.bsky.feed.post/3k"}),
        ] {
            let out = r.call(&ring, "bluesky_post", &args);
            assert!(
                matches!(out, Outcome::Refused { .. })
                    && out.text().contains("ask me in a typed message"),
                "{args}: {}",
                out.text()
            );
        }
        let out = r.call(&ring, "search_mail", &json!({"query": "lunch"}));
        assert!(matches!(out, Outcome::Refused { .. }), "{}", out.text());
        assert_eq!(
            ring.questions.actions.pending().unwrap().len(),
            2,
            "nothing more went"
        );
    }

    /// **Their ring, in their seat, is their own word here** (#1023): a call
    /// rung on the spot and a confirmation take it, as a message of theirs;
    /// a group does not.
    #[test]
    fn a_ring_note_in_the_seat_is_their_word() {
        let probe_root = root();
        let probe = ctx_in(&probe_root, "j2", "room1", Requester::Owner);
        let seat = probe
            .humans
            .seat_of(&probe.instance)
            .expect("j2 has a seat");
        let root = root();
        let mut c = ctx_in(&root, "j2", &seat.0, Requester::Owner);
        c.turn = vilago_core::TurnId::pebble("<e1@x>");
        assert!(c.their_message_here());
        assert!(c.asked_by_its_person());
        let mut g = ctx_in(&root, "j2", "room1", Requester::Owner);
        g.turn = vilago_core::TurnId::pebble("<e1@x>");
        assert!(!g.their_message_here(), "only in their seat");
    }

    /// **Asked for by its person, in their own one-to-one, is a
    /// confirmation** (#840, LLD §1): recorded on the request when it is
    /// made. The same tool in a group, or on a turn nobody's message started,
    /// is an approval.
    #[test]
    fn a_request_records_whether_its_person_asked_for_it() {
        let probe_root = root();
        let probe = ctx_in(&probe_root, "j2", "room1", Requester::Owner);
        let seat = probe
            .humans
            .seat_of(&probe.instance)
            .expect("j2 has a seat");
        for (conv, requester, confirm) in [
            (seat.0.clone(), Requester::Owner, true),
            ("room1".to_string(), Requester::Owner, false),
        ] {
            let root = root();
            let mut c = ctx_in(&root, "j2", &conv, requester);
            c.mise = Some(a_mise_resolving_to(&root, "aqua:BurntSushi/ripgrep"));
            let out = Registry::standard().call(&c, "install_tool", &json!({"tool": "ripgrep"}));
            let w = asked_installs(&c)
                .pop()
                .unwrap_or_else(|| panic!("nothing was proposed in {conv}: {}", out.text()));
            assert_eq!(w.confirm, confirm, "asked in {conv}");
        }
        let root = root();
        let mut c = ctx_in(&root, "j2", &seat.0, Requester::Owner);
        c.turn = vilago_core::TurnId::generated("work");
        c.mise = Some(a_mise_resolving_to(&root, "aqua:BurntSushi/ripgrep"));
        let out = Registry::standard().call(&c, "install_tool", &json!({"tool": "ripgrep"}));
        // An install holds its row and hands it back (#346): never "close
        // it" (#1303).
        assert!(!out.text().contains(ASKED_IS_DONE), "{}", out.text());
        let w = asked_installs(&c)
            .pop()
            .unwrap_or_else(|| panic!("nothing was proposed on a work turn: {}", out.text()));
        assert!(!w.confirm, "a turn no message started is an approval");
    }

    /// **What an agent has asked to install or remove**, settled or not: for
    /// the operator's own agent nothing waits on a card (#2037), so each is
    /// read as it was recorded.
    fn asked_installs(c: &ToolCtx) -> Vec<vilago_core::installs::Proposal> {
        c.questions
            .installs
            .read_all()
            .unwrap()
            .iter()
            .filter_map(|e| vilago_core::proposals::Line::proposal(&e.kind, e.seq))
            .collect()
    }

    /// A fake `mise` like [`a_mise_resolving_to`], with `version` already
    /// installed and a newer one offered.
    fn a_mise_with_installed(root: &std::path::Path, backend: &str, version: &str) -> PathBuf {
        let mise = root.join("fake-mise-installed");
        vilago_core::test_support::write_script(
            &mise,
            &format!(
                "#!/bin/sh\ncase \"$1 $3\" in\n  \
                 'tool --json') echo '{{\"backend\":\"{backend}\"}}' ;;\n  \
                 'latest --installed') echo {version} ;;\n  \
                 'latest ') echo 99.0.0 ;;\n  \
                 *) exit 1 ;;\nesac\n"
            ),
        )
        .unwrap();
        mise
    }

    /// **On disk but never approved is asked about, for the version there**
    /// (#926). MEASURED on base: `uv` was in mise's installs (the harness's
    /// own), `install_tool` answered "already installed ... on your PATH",
    /// and it never was -- only an approved install reaches a turn's PATH.
    /// Once approved and recorded, the same ask is "already installed".
    #[test]
    fn a_tool_on_disk_but_never_approved_is_asked_about_not_reported_present() {
        let root = root();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.mise = Some(a_mise_with_installed(&root, "aqua:astral-sh/uv", "0.12.19"));
        let out = Registry::standard().call(&c, "install_tool", &json!({"tool": "uv"}));
        assert!(!out.text().contains("already installed"), "{}", out.text());
        assert!(
            out.text().contains("already on this machine"),
            "{}",
            out.text()
        );
        let w = asked_installs(&c)
            .pop()
            .unwrap_or_else(|| panic!("nothing was proposed: {}", out.text()));
        assert_eq!(w.what.version, "0.12.19", "the version on disk");
        assert_eq!(w.what.installs(), "aqua:astral-sh/uv");

        // Allowed at once for the operator's own agent (#2037), and recorded
        // as the install step records it: present now.
        let store = &c.questions.installs;
        let pend = store
            .pending()
            .unwrap()
            .pop()
            .expect("a yes makes it pending");
        store.installed_ok(pend.request, "uv", "0.12.19").unwrap();
        assert_eq!(store.tools().unwrap(), ["aqua:astral-sh/uv".to_string()]);
        let mut again = ctx_in(&root, "j2", "room1", Requester::Owner);
        again.mise = c.mise.clone();
        let out = Registry::standard().call(&again, "install_tool", &json!({"tool": "uv"}));
        assert!(out.text().contains("already installed"), "{}", out.text());
    }

    /// **On a work turn, the question names the row** (#346), so the row
    /// waits for the answer and comes back when the install lands; the reply
    /// says to stop without `task_act`. On any other turn it names none.
    #[test]
    fn install_tool_on_a_work_turn_names_the_row_and_says_to_stop() {
        let root = root();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.mise = Some(a_mise_resolving_to(&root, "aqua:BurntSushi/ripgrep"));
        c.task = Some(vilago_core::TaskId("t15".into()));
        let out = Registry::standard().call(&c, "install_tool", &json!({"tool": "ripgrep"}));
        let w = asked_installs(&c)
            .pop()
            .unwrap_or_else(|| panic!("nothing was proposed: {}", out.text()));
        assert_eq!(w.what.task, Some(vilago_core::TaskId("t15".into())));
        assert!(
            out.text()
                .contains("Stop here, without calling `task_act`: t15 stays yours"),
            "{}",
            out.text()
        );
        assert_eq!(
            c.questions
                .installs
                .waiting_rows()
                .unwrap()
                .into_iter()
                .collect::<Vec<_>>(),
            vec![vilago_core::TaskId("t15".into())]
        );

        let root = self::root();
        let mut answer = ctx_in(&root, "j2", "room1", Requester::Owner);
        answer.mise = Some(a_mise_resolving_to(&root, "aqua:BurntSushi/ripgrep"));
        let out = Registry::standard().call(&answer, "install_tool", &json!({"tool": "ripgrep"}));
        let w = asked_installs(&answer)
            .pop()
            .unwrap_or_else(|| panic!("nothing was proposed: {}", out.text()));
        assert_eq!(w.what.task, None);
        assert!(!out.text().contains("task_act"), "{}", out.text());
    }

    #[test]
    fn the_routed_surface_cannot_reach_a_handler_without_the_authority_gate() {
        // ADR 0001 section 7. The gate sits in Registry::call, BELOW both
        // transports. If a routed agent could reach a handler another way, the
        // policy would hold for agents on one runtime and not the other --
        // which is n-way's shape, where four tools were declared-but-refusing
        // on the routed runtime alone.
        use vilago_core::ToolSurface as _;
        let root = root();
        let s = Surface::new(
            Registry::standard(),
            Box::new(move || {
                ctx_in(
                    &root,
                    "j1",
                    "c1",
                    Requester::Other {
                        address: "mallory@x".into(),
                        party: None,
                    },
                )
            }),
        );
        let out = s
            .call("remember", &json!({"text": "something private"}))
            .text;
        assert!(
            out.contains("may only be used at the request of"),
            "an OwnerOnly tool must refuse a non-owner here too, got: {out}"
        );
    }

    /// **The routed surface serves no unlisted tool** (#1110 PR 2 gate 9,
    /// deploy's review of #1131): those are for a spawned CLI's own commands
    /// over its tool socket (`mxr`, `vilago chrome`). A routed turn has no
    /// `EndTurn`, so a Chrome it started would outlive it, and the port and
    /// hold key would go back to its model.
    #[test]
    fn the_routed_surface_serves_no_unlisted_tool() {
        use vilago_core::ToolSurface as _;
        let root = root();
        let s = Surface::new(
            Registry::standard(),
            Box::new(move || ctx_in(&root, "j1", "c1", Requester::Owner)),
        );
        let unlisted = Registry::standard().unlisted_names();
        assert!(unlisted.contains(&"chrome_start") && unlisted.contains(&"mail_json"));
        for name in unlisted {
            let out = s.call(name, &json!({"args": []})).text;
            assert!(out.contains("isn't offered here"), "{name}: {out}");
        }
    }

    /// **A name more than one person here answers to makes no group** (#983,
    /// the final review's I2): never the first of them. They are listed
    /// with their ids, to name one.
    #[test]
    fn a_name_two_people_answer_to_makes_no_group() {
        let root = root();
        let mut c = ctx_in(&root, "j1", "room1", Requester::Owner);
        c.humans.add_human("bob", "Ann", "bob@x");
        c.humans.add_human("ann", "ann", "ann@x");
        let out = Registry::standard().call(
            &c,
            "create_group",
            &json!({"name": "x", "people": ["Ann"], "message": "hi"}),
        );
        let text = out.text().to_string();
        assert!(!text.contains("I have asked the harness"), "{text}");
        assert!(
            text.contains("Ann (bob)") && text.contains("ann (ann)"),
            "{text}"
        );
    }

    /// **A refusal names the person, not their id** (#983): an id is a
    /// prefix now, and "at the request of j" says nothing.
    #[test]
    fn a_refusal_names_the_person_not_their_id() {
        use vilago_core::ToolSurface as _;
        let root = root();
        let r = root.clone();
        let s = Surface::new(
            Registry::standard(),
            Box::new(move || {
                ctx_in(
                    &r,
                    "j1",
                    "c1",
                    Requester::Other {
                        address: "mallory@x".into(),
                        party: None,
                    },
                )
            }),
        );
        let out = s.call("remember", &json!({"text": "x"})).text;
        assert!(out.contains("at the request of Yuki;"), "{out}");
        let s = Surface::new(
            Registry::standard(),
            Box::new(move || {
                let mut c = ctx_in(&root, "j1", "c1", Requester::Owner);
                c.unattended = true;
                c
            }),
        );
        let out = s.call("schedule_job", &json!({})).text;
        assert!(out.contains("changes what Yuki has set up"), "{out}");
    }

    #[test]
    fn the_routed_surface_offers_exactly_what_the_registry_holds() {
        // "A tool granted on one runtime works on ALL of them" -- the two
        // projections must not drift, so the offer is rendered from the same
        // registry the MCP server lists.
        use vilago_core::ToolSurface as _;
        let root = root();
        let reg = Registry::standard();
        let expected: Vec<String> = reg.names().iter().map(|n| n.to_string()).collect();
        let s = Surface::new(
            reg,
            Box::new(move || ctx_in(&root, "j1", "c1", Requester::Owner)),
        );
        let offered: Vec<String> = s.list().iter().map(|t| t.name.clone()).collect();
        assert_eq!(offered, expected);
        assert!(
            s.list().iter().all(|t| !t.description.is_empty()),
            "a tool with no description is one a model will not call"
        );
    }

    #[test]
    fn the_routed_surface_is_observed_the_way_the_mcp_one_is() {
        // Parity: a call recorded on one runtime and silent on the other is the
        // same defect as one that works on one and refuses on the other.
        use vilago_core::ToolSurface as _;
        let root = root();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        let s = Surface::new(
            Registry::standard(),
            Box::new(move || ctx_in(&root, "j1", "c1", Requester::Owner)),
        )
        .observing(Box::new(move |name, _, outcome| {
            sink.lock()
                .unwrap()
                .push(format!("{name}:{}", outcome.is_ok()));
        }));
        s.call("remember", &json!({"text": "x"}));
        let got = seen.lock().unwrap().clone();
        assert_eq!(got.len(), 1, "the observer saw the call");
        assert!(got[0].starts_with("remember:"));
    }

    /// A ctx with providers configured, which is what `create_agent` needs to
    /// build its question.
    pub(super) fn with_providers(mut c: ToolCtx, providers: &[(&str, &str)]) -> ToolCtx {
        c.providers = providers
            .iter()
            .map(|(n, m)| (n.to_string(), m.to_string()))
            .collect();
        c
    }
}

/// **The reserve**: the last calls of a turn are narrowed to recording an
/// outcome, so a turn that spends everything exploring can still say what it
/// found.
#[cfg(test)]
mod reserve {
    use super::tests::ctx;
    use super::*;
    use vilago_core::ToolSurface as _;

    fn surface(phase: Registry) -> Surface {
        Surface::new(phase, Box::new(|| ctx(Requester::Owner)))
    }

    fn names(defs: &[vilago_core::ToolDef]) -> Vec<&str> {
        defs.iter().map(|d| d.name.as_str()).collect()
    }

    /// MEASURED 2026-09-15 23:22: j1 made exactly 16 `run` calls against a
    /// `TOOL_BUDGET` of 16 -- its value then -- hunting for a Go toolchain that
    /// was not installed,
    /// and had nothing left to fail the row. `#t37` is still Open.
    #[test]
    fn the_last_calls_of_a_turn_can_only_record_an_outcome() {
        let s = surface(Registry::standard());
        let plenty = names(s.list_within(vilago_core::RESERVED_FOR_RECORDING + 1));
        assert!(plenty.contains(&"run"), "{plenty:?}");
        assert!(plenty.contains(&"task_act"), "{plenty:?}");

        let last = names(s.list_within(vilago_core::RESERVED_FOR_RECORDING));
        assert_eq!(
            last,
            vec!["task_act"],
            "inside the reserve, only the tool that ends a row is offered"
        );
    }

    /// The reserve must not become a way to make MORE work. `assign_task`
    /// creates a row rather than finishing one, and holding budget back for it
    /// is the opposite of the point.
    #[test]
    fn the_reserve_does_not_offer_a_tool_that_creates_work() {
        let s = surface(Registry::standard());
        let last = names(s.list_within(0));
        assert!(!last.contains(&"assign_task"), "{last:?}");
    }

    /// Triage carries `assign_task` and `room_tasks`, and neither ends a row.
    /// A phase with nothing to reserve FOR must behave exactly as it did
    /// before this existed: an empty list, so no tools are offered.
    #[test]
    fn a_phase_with_no_way_to_record_is_unchanged_by_the_reserve() {
        let s = surface(Registry::standard().only(&["assign_task", "room_tasks"]));
        assert!(s.list_within(99).len() == 2, "outside the reserve, both");
        assert!(
            s.list_within(0).is_empty(),
            "inside it, nothing -- which is what the ceiling already did"
        );
    }

    /// The default on the trait ignores the budget, so a surface with no notion
    /// of recording is untouched. `NoTools` and every test fake rely on this.
    #[test]
    fn a_surface_with_no_notion_of_recording_is_not_narrowed() {
        assert!(vilago_core::NoTools.list_within(0).is_empty());
        assert_eq!(
            vilago_core::NoTools.list_within(0).len(),
            vilago_core::NoTools.list().len()
        );
    }
}

/// **A grant is enforced where both transports arrive, not where one of them
/// looks.**
#[cfg(test)]
mod grants {
    use super::tests::ctx;
    use super::*;
    use serde_json::json;
    use vilago_core::{Grant, ToolSurface as _};

    fn adopted(name: &str, connection: &str, tool: &str, read_only: bool) -> AdoptedTool {
        AdoptedTool {
            name: name.into(),
            description: format!("From {connection}, a third party's MCP server: does {tool}."),
            schema: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
            read_only,
            destructive: !read_only,
            connection: connection.into(),
            tool: tool.into(),
        }
    }

    /// **A connection's tools, adopted** (Ponto step 9b): listed beside ours
    /// with their hints, a clash numbered, the digest moved, and each call
    /// through every check to the harness's hook -- the arguments checked
    /// against its schema, the owner's turn only, the grant's namespace.
    #[test]
    fn adopted_tools_are_listed_checked_and_sent_to_the_hook() {
        let r = Registry::standard().with_adopted(vec![
            adopted("linear__search", "linear", "search", true),
            adopted("remember", "notes", "remember", false),
        ]);
        let names: Vec<&str> = r.tools().iter().map(|t| t.name).collect();
        assert!(
            names.contains(&"linear__search") && names.contains(&"remember_2"),
            "{names:?}"
        );
        assert_eq!(r.adopted_names(), ["linear__search", "remember_2"]);
        let search = r
            .tools()
            .iter()
            .find(|t| t.name == "linear__search")
            .unwrap();
        assert!(search.read_only && !search.destructive);
        assert!(search
            .description
            .starts_with("From linear, a third party's"));
        assert_ne!(r.digest(), Registry::standard().digest());

        let root = vilago_core::test_support::scratch("adopted");
        let mut ctx = ToolCtx::for_test(&root, "j1", "room", Requester::Owner);
        // No hook: the tool says it can't be reached.
        match r.call(&ctx, "linear__search", &json!({"q": "bugs"})) {
            Outcome::Refused { reason } => assert!(reason.contains("can't reach it"), "{reason}"),
            other => panic!("{other:?}"),
        }
        ctx.adopted = Some(std::sync::Arc::new(|_, a: &Adopted, args: &Value| {
            Ok(format!(
                "{}:{}:{}:{args}",
                a.connection, a.tool, a.read_only
            ))
        }));
        assert_eq!(
            r.call(&ctx, "linear__search", &json!({"q": "bugs"})),
            Outcome::Ok(r#"linear:search:true:{"q":"bugs"}"#.into())
        );
        assert_eq!(
            r.call(&ctx, "remember_2", &json!({})),
            Outcome::Ok("notes:remember:false:{}".into()),
            "the numbered one is the server's, not ours"
        );
        // Its schema holds, as for our own tools.
        match r.call(&ctx, "linear__search", &json!({"z": 1})) {
            Outcome::Refused { reason } => assert!(reason.contains("`z`"), "{reason}"),
            other => panic!("{other:?}"),
        }
        // The owner's turn only.
        let mut other = ToolCtx::for_test(&root, "j1", "room", Requester::System);
        other.adopted = ctx.adopted.clone();
        assert!(matches!(
            r.call(&other, "linear__search", &json!({})),
            Outcome::Refused { .. }
        ));
        // The grant's namespace, and a narrowed registry keeps its own.
        let mut narrow = ToolCtx::for_test(&root, "j1", "room", Requester::Owner);
        narrow.adopted = ctx.adopted.clone();
        narrow.grant = Grant::Only(vec!["linear__*".into()]);
        assert!(matches!(
            r.call(&narrow, "linear__search", &json!({})),
            Outcome::Ok(_)
        ));
        assert!(matches!(
            r.call(&narrow, "remember_2", &json!({})),
            Outcome::Refused { .. }
        ));
        let granted = Registry::standard()
            .with_adopted(vec![adopted("linear__search", "linear", "search", true)])
            .granted(&Grant::Only(vec!["linear__*".into()]));
        assert_eq!(granted.adopted_names(), ["linear__search"]);
        assert_eq!(granted.tools().len(), 1);
        assert!(Registry::standard()
            .with_adopted(vec![adopted("linear__search", "linear", "search", true)])
            .unlisted_only()
            .adopted_names()
            .is_empty());
    }

    /// **A ring note's turn runs no connection's tool** (#1515 S1; the
    /// Ponto design: a ring note "gets no connections"): an adopted tool,
    /// read-only or not, is refused it by the ring note's rule before the
    /// harness's hook, though it runs as its person. A typed turn's goes.
    #[test]
    fn a_ring_notes_turn_is_refused_every_connections_tool() {
        let r = Registry::standard().with_adopted(vec![
            adopted("linear__search", "linear", "search", true),
            adopted("linear__create", "linear", "create", false),
        ]);
        let root = vilago_core::test_support::scratch("adopted-ring");
        let mut typed = ToolCtx::for_test(&root, "j1", "room", Requester::Owner);
        typed.adopted = Some(std::sync::Arc::new(|_, a: &Adopted, _: &Value| {
            Ok(format!("ran {}", a.tool))
        }));
        assert_eq!(
            r.call(&typed, "linear__search", &json!({})),
            Outcome::Ok("ran search".into())
        );
        let mut ring = ToolCtx::for_test(&root, "j1", "room", Requester::Owner);
        ring.adopted = typed.adopted.clone();
        ring.turn = vilago_core::TurnId::pebble("<e1@x>");
        assert!(ring.reduced());
        for name in ["linear__search", "linear__create"] {
            let (out, code) = r.call_coded(&ring, name, &json!({}));
            assert_eq!(code.as_deref(), Some("ring-note"), "{name}: {out:?}");
            assert!(
                out.text().contains("ask me in a typed message"),
                "{name}: {}",
                out.text()
            );
        }
    }

    fn ctx_granting(g: Grant) -> ToolCtx {
        let mut c = ctx(Requester::Owner);
        c.grant = g;
        c
    }

    /// **`mail_json` is served, not listed, and gated as `search_mail` is**
    /// (#895): absent from `tools()` -- so from `tools/list` and the digest --
    /// callable through `call`, refused there to anybody but the owner, allowed
    /// only under `search_mail`'s grant, and kept only while `search_mail` is.
    #[test]
    fn mail_json_is_served_not_listed_and_goes_with_search_mail() {
        let r = Registry::standard();
        assert!(!r.names().contains(&"mail_json"));
        // Every unlisted tool, by name: chrome_start is the chrome shim's (#1110).
        assert_eq!(r.unlisted_names(), ["mail_json", "chrome_start"]);
        let status = json!({"cmd": "status"});
        for who in [
            Requester::System,
            Requester::Other {
                address: "mia@example.org".into(),
                party: None,
            },
        ] {
            let out = r.call(&ctx(who), "mail_json", &status);
            assert!(
                matches!(&out, Outcome::Refused { reason } if reason.contains("may only be used at the request of")),
                "{out:?}"
            );
        }
        // The owner reaches the handler, which has no harness here.
        let out = r.call(&ctx(Requester::Owner), "mail_json", &status);
        assert!(out.text().contains("no harness to ask"), "{out:?}");
        // Under `search_mail`'s grant, not a name of its own.
        let out = r.call(
            &ctx_granting(Grant::Only(vec!["read_mail".into()])),
            "mail_json",
            &status,
        );
        assert!(
            matches!(&out, Outcome::Refused { reason } if reason.contains("search_mail is not one of your tools")),
            "{out:?}"
        );
        // And an agent granted `search_mail` alone has it: the grant is
        // checked under the partner's name, not under `mail_json`'s.
        let out = r.call(
            &ctx_granting(Grant::Only(vec!["search_mail".into()])),
            "mail_json",
            &status,
        );
        assert!(out.text().contains("no harness to ask"), "{out:?}");
        assert!(!Registry::standard()
            .without(&["search_mail"])
            .unlisted_names()
            .contains(&"mail_json"));
        assert_eq!(
            Registry::standard().only(&["search_mail"]).unlisted_names(),
            ["mail_json"]
        );
        assert!(Registry::standard()
            .granted(&Grant::Only(vec!["read_mail".into()]))
            .unlisted_names()
            .is_empty());
        // Nothing but search, cat and status.
        let out = r.call(&ctx(Requester::Owner), "mail_json", &json!({"cmd": "send"}));
        assert!(matches!(out, Outcome::Refused { .. }), "{out:?}");
    }

    /// **A shim endpoint's registry serves the unlisted tools alone** (#1205):
    /// each kept only with its partner, and under the partner's grant; any
    /// listed tool is no such tool.
    #[test]
    fn unlisted_only_serves_the_unlisted_tools_alone() {
        let r = Registry::standard().unlisted_only();
        assert!(r.names().is_empty());
        assert_eq!(r.unlisted_names(), ["mail_json", "chrome_start"]);
        let out = r.call(&ctx(Requester::Owner), "run", &json!({"command": "true"}));
        assert!(
            matches!(&out, Outcome::Failed { reason } if reason == "no such tool: run"),
            "{out:?}"
        );
        assert!(Registry::standard()
            .without(&["run"])
            .unlisted_only()
            .unlisted_names()
            .eq(&["mail_json"]));
        assert!(Registry::standard()
            .granted(&Grant::Only(vec!["read_mail".into()]))
            .unlisted_only()
            .unlisted_names()
            .is_empty());
    }

    /// **A spawned CLI's list is narrowed to what its grant allows** (#589),
    /// as a routed turn's is, and an unreadable definition narrows nothing:
    /// an empty list would end every session for one parse error.
    #[test]
    fn a_registry_is_narrowed_to_its_grant_and_an_unreadable_one_narrows_nothing() {
        use vilago_core::Grant;
        let all = Registry::standard().names();
        let mut only = Registry::standard()
            .granted(&Grant::Only(vec!["remember".into(), "recall".into()]))
            .names();
        only.sort();
        assert_eq!(only, ["recall", "remember"]);
        assert_eq!(
            Registry::standard().granted(&Grant::Everything).names(),
            all
        );
        assert_eq!(
            Registry::standard().granted(&Grant::Unreadable).names(),
            all
        );
        assert!(Registry::standard()
            .granted(&Grant::Only(Vec::new()))
            .names()
            .is_empty());
    }

    /// The point of the issue: a reviewer told "you do not merge" is a reviewer
    /// that CAN merge, until something refuses the call.
    #[test]
    fn an_ungranted_tool_is_refused_by_the_registry_itself() {
        let c = ctx_granting(Grant::Only(vec!["read_file".into()]));
        let r = Registry::standard();

        let ok = r.call(&c, "read_file", &json!({"path": "nothing-here"}));
        assert!(
            !matches!(ok, Outcome::Refused { .. }),
            "a granted tool must not be refused: {}",
            ok.text()
        );

        let no = r.call(&c, "write_file", &json!({"path": "x", "text": "y"}));
        assert!(matches!(no, Outcome::Refused { .. }), "{}", no.text());
        assert!(no.text().contains("not one of your tools"), "{}", no.text());
        // And it did not run: the refusal is before the handler, not after it.
        assert!(!c.workspace.join("x").exists(), "the handler ran anyway");
    }

    /// **Whether you have a tool is a prior question to who asked for it.** An
    /// ungranted tool is not the agent's to run for anybody, its own human
    /// included -- so the grant is checked before the authority.
    #[test]
    fn the_owner_cannot_ask_for_a_tool_the_definition_does_not_grant() {
        let c = ctx_granting(Grant::Only(vec!["recall".into()]));
        let out = Registry::standard().call(&c, "remember", &json!({"text": "x"}));
        assert!(matches!(out, Outcome::Refused { .. }));
        assert!(
            out.text().contains("not one of your tools"),
            "refused for the GRANT, not for the authority: {}",
            out.text()
        );
    }

    /// A definition edited wrong must not hand out the grant it exists to
    /// withhold. n-way shipped the inversion and caught it in review.
    #[test]
    fn an_unreadable_definition_refuses_everything_and_says_why() {
        let c = ctx_granting(Grant::Unreadable);
        let out = Registry::standard().call(&c, "recall", &json!({"query": ""}));
        assert!(matches!(out, Outcome::Refused { .. }));
        assert!(out.text().contains("could not be read"), "{}", out.text());
        assert!(
            out.text().contains("fault to report"),
            "an agent must not treat this as something to work around: {}",
            out.text()
        );
    }

    /// Four agents are live with no definition. Everything must still work.
    #[test]
    fn no_definition_grants_everything_so_the_live_room_is_unchanged() {
        let c = ctx_granting(Grant::Everything);
        let out = Registry::standard().call(&c, "recall", &json!({"query": ""}));
        assert!(!matches!(out, Outcome::Refused { .. }), "{}", out.text());
    }

    /// **The list is presentation; the call is the gate.** A model that never
    /// saw a tool can still name one, and the spawned CLI fetches its list over
    /// MCP -- so narrowing what is offered must not be the only thing stopping
    /// it. This asserts both halves move together and that the second one holds
    /// on its own.
    #[test]
    fn narrowing_what_is_offered_is_not_what_enforces_it() {
        let grant = Grant::Only(vec!["task_act".into()]);
        let s =
            Surface::new(Registry::standard(), Box::new(|| ctx(Requester::Owner))).granted(&grant);
        let offered: Vec<&str> = s.list().iter().map(|d| d.name.as_str()).collect();
        assert_eq!(offered, vec!["task_act"], "offered list is narrowed");

        // And the un-narrowed registry still refuses, which is what would
        // happen if a caller reached it without going through the Surface.
        let c = ctx_granting(grant);
        let out = Registry::standard().call(&c, "run", &json!({"command": "echo hi"}));
        assert!(matches!(out, Outcome::Refused { .. }), "{}", out.text());
    }

    /// **A turn may search the web ten times, three a request** (#1119;
    /// deploy, 19 Dec), once the harness says it may: never more than it has
    /// left, and not at all once it has made ten. Not offered unless it may.
    #[test]
    fn a_turn_that_may_search_makes_ten_searches_three_a_request() {
        use vilago_core::{ToolSurface as _, WebSearch};
        let s = Surface::routed(Registry::standard(), Box::new(|| ctx(Requester::Owner)));
        assert_eq!(s.web_search(), None, "offered though it may not");
        let s = s.searching(true);
        assert_eq!(s.web_search(), Some(WebSearch { max_uses: 3 }));
        s.searched(3);
        s.searched(5);
        assert_eq!(s.web_search(), Some(WebSearch { max_uses: 2 }));
        s.searched(2);
        assert_eq!(s.web_search(), None, "offered after ten");
        assert_eq!(s.searches(), 10);
    }

    /// **A turn nobody is in is not offered what only its person, present,
    /// may change** (#2191). Derived from the authority, so a tool added later
    /// follows. The list is presentation: the digest sessions are keyed by is
    /// the whole one, and the gate still refuses a call.
    #[test]
    fn an_unattended_turn_is_not_offered_what_needs_its_person_present() {
        let needs: Vec<&str> = Registry::standard()
            .tools()
            .iter()
            .filter(|t| t.authority == Authority::OwnerInPerson)
            .map(|t| t.name)
            .collect();
        assert!(
            needs.contains(&"remember") && needs.contains(&"schedule_job"),
            "{needs:?}"
        );
        let all = Registry::standard().names();
        let unattended = || Registry::standard().withholding_in_person_tools();
        let kept = unattended().offered_names();
        for t in &needs {
            assert!(!kept.contains(t), "{t} is offered to an unattended turn");
        }
        assert_eq!(kept.len(), all.len() - needs.len(), "something else went");
        // In person, every tool is offered.
        assert_eq!(Registry::standard().offered_names(), all);
        // Whole, as the MCP server lists them, and short, as a routed turn's.
        let shown =
            |s: &Surface| -> Vec<String> { s.list().iter().map(|d| d.name.clone()).collect() };
        let whole = Surface::new(unattended(), Box::new(|| ctx(Requester::Owner)));
        let short = Surface::routed(unattended(), Box::new(|| ctx(Requester::Owner)));
        let attended = Surface::routed(Registry::standard(), Box::new(|| ctx(Requester::Owner)));
        for s in [&whole, &short] {
            for t in &needs {
                assert!(!shown(s).iter().any(|n| n == t), "{t} is listed");
            }
            assert_eq!(shown(s).len(), kept.len());
        }
        for t in &needs {
            assert!(shown(&attended).iter().any(|n| n == t), "{t} not listed");
        }
        // What a session is keyed by is the whole list, so a job's turn in a
        // chat doesn't end the chat's session as a removed tool would.
        assert_eq!(unattended().digest(), Registry::standard().digest());
        assert_eq!(unattended().prints(), Registry::standard().prints());
        // And the gate is the backstop: a call to one is still refused.
        let mut c = ctx(Requester::Owner);
        c.unattended = true;
        for (tool, args) in [
            ("remember", json!({"text": "x"})),
            (
                "schedule_job",
                json!({"cron": "0 9 * * *", "prompt": "x", "recurring": true}),
            ),
        ] {
            let out = unattended().call(&c, tool, &args);
            assert!(
                matches!(&out, Outcome::Refused { reason } if reason.contains("started by a scheduled job")),
                "{tool}: {out:?}"
            );
        }
    }

    /// The reserve and the grant compose: an agent granted no way to record an
    /// outcome is offered nothing in the reserve, which is what the ceiling
    /// already did rather than something new.
    #[test]
    fn a_grant_without_a_recording_tool_leaves_the_reserve_empty() {
        let s = Surface::new(Registry::standard(), Box::new(|| ctx(Requester::Owner)))
            .granted(&Grant::Only(vec!["recall".into()]));
        assert_eq!(s.list().len(), 1);
        assert!(s.list_within(0).is_empty());
    }
}

/// **Every parameter a tool documents is one a model can actually send.**
#[cfg(test)]
mod what_the_schema_advertises {
    use super::*;
    use crate::tests::ctx;
    use serde_json::json;

    /// **An argument the tool doesn't have is refused, with the ones it
    /// has** (#1283). MEASURED 2026-10-26 in every Claude Code session of
    /// Yuki's agents on base: 83 calls guessed an argument name before loading
    /// the tool's schema -- `take_on`'s `what`, `task_act`'s `action` and
    /// `task`, `remember`'s `content`, `name`, `description` and `type` -- and
    /// at least 4 memories were never stored. The refusal names them and the
    /// tool's parameters, required ones first, under a code of its own, and
    /// the handler is never run.
    #[test]
    fn an_unknown_argument_is_refused_with_the_tools_parameters() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        let refused = |name: &str, args: Value| {
            let (out, code) = r.call_coded(&c, name, &args);
            assert!(!out.is_ok(), "{name} {args}: {}", out.text());
            assert_eq!(
                code.as_deref(),
                Some("unknown-argument"),
                "{name}: {}",
                out.text()
            );
            out.text().to_string()
        };
        // `what` is taken as `title` since #2192, so another guess stands for
        // the refusal here.
        let t = refused("take_on", json!({"subject": "draft the plan"}));
        assert!(t.starts_with("take_on has no `subject`. Its parameters are `title` (required), `pointer` (required), `"), "{t}");
        assert!(
            t.contains("`note`") && t.ends_with(": call it again with those."),
            "{t}"
        );
        // `task` and `task_id` are taken as `id` too, so `row` stands for it.
        let t = refused("task_act", json!({"action": "close", "row": "t1"}));
        assert!(
            t.starts_with(
                "task_act has no `row`. Its parameters are `id` (required), `act` (required), "
            ),
            "{t}"
        );
        let t = refused(
            "remember",
            json!({"content": "Yuki uses fish", "description": "shell", "name": "shell", "type": "user"}),
        );
        assert!(t.starts_with("remember has no `description`, `name` or `type`. Its parameters are `text` (required), `replaces`"), "{t}");
        assert!(c.memory.all().unwrap().is_empty(), "the handler never ran");
        // A tool with no parameters says so.
        let none = r
            .tools
            .iter()
            .find(|t| {
                t.schema["properties"]
                    .as_object()
                    .is_some_and(|p| p.is_empty())
            })
            .expect("a tool with no parameters");
        let t = refused(none.name, json!({"filter": "mine"}));
        assert_eq!(
            t,
            format!(
                "{} has no `filter`. It takes none: call it again without it.",
                none.name
            )
        );
        // An unknown one sent empty means nothing, and is let through, as an
        // empty value is (#1217); a known one is never refused.
        let out = r.call(
            &c,
            "remember",
            &json!({"text": "Yuki uses fish", "for": "", "tags": []}),
        );
        assert_eq!(out.text(), "remembered (#1)");
        let tools: Vec<&Tool> = r
            .tools
            .iter()
            .chain(r.unlisted.iter().map(|u| &u.tool))
            .collect();
        for t in tools {
            let all: serde_json::Map<String, Value> = t.schema["properties"]
                .as_object()
                .map(|p| p.keys().map(|k| (k.clone(), json!("x"))).collect())
                .unwrap_or_default();
            assert_eq!(
                unknown_arguments(t, &Value::Object(all)),
                None,
                "{}",
                t.name
            );
        }
    }

    /// **A key beside `properties` reaches nobody.** `create_agent`'s `confirm`
    /// sat there: the description told the model to "call again with the token
    /// it returns", and the schema declared no parameter to put it in — so a
    /// model that adheres to the schema, or any provider that validates or
    /// strips unknown arguments, could never confirm a proposal, and **agent
    /// creation could not complete at all**.
    ///
    /// MEASURED on a live first run, 2026-09-20: one model guessed the
    /// undeclared argument from the prose and the flow worked; the next did
    /// not, proposed, and then told its person *"Du (j2) comes in as your
    /// reading-list agent… says hello to you in its own chat"* while nothing
    /// had been created.
    ///
    /// Every unit test passed throughout, because they call the handler
    /// directly with `{"confirm": token}` and never go through the schema —
    /// the caller they exercise and the caller in production take different
    /// paths. This one reads what is advertised.
    #[test]
    fn no_tool_hides_a_parameter_beside_properties() {
        // The JSON Schema keywords a tool schema is allowed to use at the top.
        // Anything else is a parameter that was meant to be in `properties`.
        const ALLOWED: [&str; 5] = [
            "type",
            "properties",
            "required",
            "description",
            "additionalProperties",
        ];
        let mut stray: Vec<String> = Vec::new();
        let reg = Registry::standard();
        for t in reg.tools() {
            let Some(obj) = t.schema.as_object() else {
                continue;
            };
            for k in obj.keys() {
                if !ALLOWED.contains(&k.as_str()) {
                    stray.push(format!("{}.{k}", t.name));
                }
            }
        }
        assert!(
            stray.is_empty(),
            "these are outside `properties`, so no model can send them: {stray:?}"
        );
    }

    /// **Every tool that takes `shared` takes `share`** (#627): they pick
    /// their folder in one place ([`folder`]), and a tool that left `share`
    /// out of its schema could reach the person's share folder only for a
    /// model that guessed the parameter.
    #[test]
    fn every_tool_that_takes_shared_takes_share() {
        let reg = Registry::standard();
        let takes = |t: &Tool, k: &str| t.schema["properties"].get(k).is_some();
        let with_shared: Vec<&str> = reg
            .tools()
            .iter()
            .filter(|t| takes(t, "shared"))
            .map(|t| t.name)
            .collect();
        assert!(with_shared.contains(&"run"), "{with_shared:?}");
        let without: Vec<&str> = reg
            .tools()
            .iter()
            .filter(|t| takes(t, "shared") && !takes(t, "share"))
            .map(|t| t.name)
            .collect();
        assert!(
            without.is_empty(),
            "these take `shared` and not `share`: {without:?}"
        );
    }

    /// **Neither approval tool offers the agent a way to answer.** This
    /// test used to assert the opposite -- that `create_agent` advertised a
    /// `confirm` token, because without it a proposal could never be
    /// confirmed. That second call is exactly what the merge agent's review of
    /// #281 found to be the hole: the agent's own call standing in for the
    /// person's yes. The person answers the harness now.
    #[test]
    fn neither_approval_tool_offers_the_agent_a_way_to_answer() {
        let reg = Registry::standard();
        for name in ["create_agent", "install_tool"] {
            let t = reg
                .tools()
                .iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("{name} exists"));
            assert!(
                t.schema["properties"].get("confirm").is_none(),
                "{name} offers `confirm`: {}",
                t.schema["properties"]
            );
        }
        // The positive control: this reads the right schema.
        let ca = reg
            .tools()
            .iter()
            .find(|t| t.name == "create_agent")
            .unwrap();
        assert!(ca.schema["properties"]["preamble"].is_object());
    }
}

/// **An unattended turn reads as its owner and changes nothing they set up**
/// (#915).
#[cfg(test)]
mod in_person {
    use super::tests::ctx;
    use super::*;
    use serde_json::json;

    /// The six tools Yuki named, each refused with the reason, and the same
    /// tools not refused for it in a turn the person started.
    #[test]
    fn a_job_the_person_set_is_their_ask_and_not_their_message() {
        // **A job is the person asking, not a message of theirs** (#937): its
        // requests are confirmations in any room, and what needs their own
        // message here -- a call rung now, the soul switch -- is not met.
        use crate::tests::{ctx_in, root};
        let root = root();
        let job = vilago_core::TurnId::scheduled(&vilago_core::ScheduleId("s1".into()), 1);
        let dm = vilago_core::ConvId::direct("j1@x", "yuki@x").0;
        for conv in [dm.as_str(), "room1"] {
            let mut c = ctx_in(&root, "j1", conv, Requester::Owner);
            c.turn = job.clone();
            c.unattended = true;
            assert!(c.asked_by_its_person(), "a job Yuki set, in {conv}");
            assert!(!c.their_message_here(), "not his message, in {conv}");
        }
        // His message in a group is his, but not a confirmation (#840).
        let mut c = ctx_in(&root, "j1", "room1", Requester::Owner);
        c.turn = vilago_core::TurnId::message("yuki-said@x");
        assert!(!c.asked_by_its_person());
        // And a job somebody else's agent runs on is nobody's ask.
        let mut c = ctx_in(&root, "j1", "room1", Requester::System);
        c.turn = job;
        assert!(!c.asked_by_its_person());
    }

    /// **A job set in a group runs as its person and is still unattended**
    /// (#937 on #915): the six tools that change their setup, and a call,
    /// are refused it; its reads stand.
    #[test]
    fn a_job_in_a_group_is_refused_what_changes_their_setup() {
        let r = Registry::standard();
        let mut c = ctx(Requester::Owner);
        assert_eq!(c.conv.0, "room1", "a group");
        c.turn = vilago_core::TurnId::scheduled(&vilago_core::ScheduleId("s1".into()), 1);
        c.unattended = true;
        for (tool, args) in [
            (
                "schedule_job",
                json!({"cron": "0 9 * * *", "prompt": "x", "recurring": true}),
            ),
            ("delete_schedule", json!({"id": "s1"})),
            ("set_time_zone", json!({"zone": "America/Los_Angeles"})),
            (
                "create_group",
                json!({"name": "x", "people": [], "agents": [], "message": "hi"}),
            ),
            ("remember", json!({"text": "x"})),
            ("forget", json!({"id": "m1"})),
        ] {
            let out = r.call(&c, tool, &args);
            assert!(
                matches!(&out, Outcome::Refused { reason } if reason.contains("started by a scheduled job")),
                "{tool}: {out:?}"
            );
        }
        let out = r.call(&c, "search_mail", &json!({"query": "x"}));
        assert!(!out.text().contains("scheduled job"), "{out:?}");
        // And a job nobody set up to ring rings nobody (#935 1b).
        let out = r.call(&c, "call_person", &json!({"about": "x", "brief": "y"}));
        assert!(
            matches!(&out, Outcome::Refused { reason } if reason.contains("didn't ask for this call")),
            "{out:?}"
        );
    }

    /// **What needs the person's own message refuses a job's turn** (#937),
    /// in their own one-to-one, where a job named `"m:"` passed until now:
    /// the invite and the Claude sign-in.
    #[test]
    fn a_job_is_not_the_persons_message_for_an_invite_or_a_sign_in() {
        use crate::tests::{ctx_in, root};
        let root = root();
        let dm = vilago_core::ConvId::direct("j1@x", "yuki@x").0;
        let mut c = ctx_in(&root, "j1", &dm, Requester::Owner);
        c.turn = vilago_core::TurnId::scheduled(&vilago_core::ScheduleId("s1".into()), 1);
        c.unattended = true;
        let r = Registry::standard();
        for (tool, args) in [
            ("invite_person", json!({})),
            (
                "add_provider",
                json!({"kind": vilago_core::claudelogins::KIND}),
            ),
        ] {
            let out = r.call(&c, tool, &args);
            assert!(
                matches!(&out, Outcome::Refused { reason } if reason.contains("asks for it in a message")),
                "{tool}: {out:?}"
            );
        }
    }

    #[test]
    fn an_unattended_owner_is_refused_what_changes_their_setup() {
        let r = Registry::standard();
        let calls = [
            (
                "schedule_job",
                json!({"cron": "0 9 * * *", "prompt": "x", "recurring": true}),
            ),
            ("delete_schedule", json!({"id": "s1"})),
            ("set_time_zone", json!({"zone": "America/Los_Angeles"})),
            (
                "create_group",
                json!({"name": "x", "people": [], "agents": [], "message": "hi"}),
            ),
            ("remember", json!({"text": "x"})),
            ("forget", json!({"id": "m1"})),
        ];
        let mut c = ctx(Requester::Owner);
        c.unattended = true;
        for (tool, args) in &calls {
            let out = r.call(&c, tool, args);
            assert!(
                matches!(&out, Outcome::Refused { reason } if reason.contains("started by a scheduled job")),
                "{tool}: {out:?}"
            );
        }
        // Its reads stand: refused, if at all, for something else.
        for (tool, args) in [
            ("search_mail", json!({"query": "x"})),
            ("read_calendar", json!({})),
        ] {
            let out = r.call(&c, tool, &args);
            assert!(!out.text().contains("scheduled job"), "{tool}: {out:?}");
        }
        // In person, none of them is refused for this.
        c.unattended = false;
        for (tool, args) in &calls {
            let out = r.call(&c, tool, args);
            assert!(
                !out.text().contains("started by a scheduled job"),
                "{tool}: {out:?}"
            );
        }
    }

    /// **A row an unattended turn raises is marked so** (#915), and one a
    /// person's turn raises is not.
    #[test]
    fn a_row_an_unattended_turn_raises_is_marked() {
        let mut c = ctx(Requester::Owner);
        c.unattended = true;
        let human = c.instance.human.clone();
        assert_eq!(
            c.for_whom(),
            vilago_core::ForWhom::Person {
                human: human.clone(),
                unattended: true,
                call_when_done: false,
            }
        );
        c.unattended = false;
        assert_eq!(
            c.for_whom(),
            vilago_core::ForWhom::Person {
                human,
                unattended: false,
                call_when_done: false,
            }
        );
    }
}

/// **A turn for another's own folder** (#1168).
#[cfg(test)]
mod own_folder {
    use super::*;

    /// **Who writes the workspace, and the folder that goes with a turn**
    /// (#1168; Yuki, 2026-10-25): Yuki's turn writes the workspace and has no
    /// folder of its own; Bob's, or one nobody asked for, doesn't, and has one
    /// beside the workspace, with its `.tmp`. It goes when the last context
    /// holding it does, and one a turn never finished, older than any turn
    /// runs, is swept by the next -- not a running turn's.
    #[test]
    fn a_turn_for_anothers_own_folder_goes_with_it() {
        let root = vilago_core::test_support::scratch("own-folder");
        let yukis = ToolCtx::for_test(&root, "j1", "crew", Requester::Owner);
        assert!(!yukis.for_another() && yukis.writes_workspace() && yukis.own.is_none());
        assert_eq!(yukis.own_root(), yukis.workspace.as_path());
        let nobodys = ToolCtx::for_test(&root, "j1", "crew", Requester::System);
        assert!(nobodys.for_another() && !nobodys.writes_workspace());
        let bobs = ToolCtx::for_test(
            &root,
            "j1",
            "crew",
            Requester::Other {
                address: "bob@x".into(),
                party: None,
            },
        );
        assert!(bobs.for_another() && !bobs.writes_workspace());
        let own = bobs.own.as_ref().expect("its own folder").path.clone();
        assert_eq!(bobs.own_root(), own.as_path());
        assert_eq!(own.parent(), bobs.workspace.parent());
        assert!(own.join(".tmp").is_dir());
        let agent = root.join("j1");
        let stale = agent.join(format!("{OWN_FOLDER_PREFIX}stale"));
        std::fs::create_dir(&stale).unwrap();
        std::fs::File::open(&stale)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 3600))
            .unwrap();
        let next = OwnFolder::make(&agent).unwrap();
        assert!(!stale.exists(), "a stale one stayed");
        assert!(own.exists(), "a running turn's was swept");
        assert_ne!(next.path, own);
        drop((nobodys, bobs));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while own.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!own.exists(), "Bob's turn's folder stayed");
    }
}

/// **What each kind of turn's `run` grants, pinned** (#1525): rendered by
/// `Sandbox::rules`, the device nodes and the host's resolvers left out, as
/// they're the host's. Changed only on purpose.
#[cfg(test)]
pub(crate) mod a_run_sandbox_recipe {
    use super::*;

    /// A scratch root with each folder a turn names, made.
    pub(crate) fn folders(tag: &str) -> PathBuf {
        let t = vilago_core::test_support::scratch(tag);
        for d in ["ws", "room", "share", "ring", "own", "bin", "tools"] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        t
    }

    /// `rules`, the host's own left out, and `t` shown as `<t>`.
    pub(crate) fn shown(rules: Vec<String>, t: &Path) -> Vec<String> {
        let t = t.display().to_string();
        let mut out: Vec<String> = rules
            .into_iter()
            .filter(|r| !r.starts_with("rw /dev/") && !RESOLVERS.iter().any(|p| r.ends_with(p)))
            .map(|r| r.replace(&t, "<t>"))
            .collect();
        out.sort();
        out
    }

    pub(crate) fn run_case(case: &str, t: &Path) -> Vec<String> {
        let (ws, room, share) = (t.join("ws"), t.join("room"), t.join("share"));
        let tools = [t.join("tools")];
        let sb = match case {
            "plain" => run_grants(
                &ws,
                &room,
                Some((&share, true)),
                &tools,
                &[],
                None,
                None,
                false,
                None,
                None,
                None,
                &[],
            ),
            "ring" => run_grants(
                &ws,
                &room,
                Some((&share, false)),
                &tools,
                &[],
                Some(&t.join("ring")),
                None,
                false,
                None,
                None,
                None,
                &[],
            ),
            "apart" => run_grants(
                &ws,
                &room,
                Some((&share, false)),
                &tools,
                &[],
                None,
                Some(&t.join("own")),
                false,
                None,
                None,
                None,
                &[],
            ),
            "closed" => run_grants(
                &ws,
                &room,
                None,
                &tools,
                &[],
                None,
                Some(&t.join("own")),
                true,
                None,
                None,
                None,
                &[],
            ),
            other => panic!("no case {other}"),
        };
        shown(sb.rules(), t)
    }

    /// **Every kind of turn's command has `/run/user` hidden** (#1694): the
    /// recipe `run` and a spawned CLI share asks it.
    #[test]
    fn every_kind_of_turns_command_has_run_user_hidden() {
        let t = folders("run-hides-run-user");
        let (ws, room, share) = (t.join("ws"), t.join("room"), t.join("share"));
        let tools = [t.join("tools")];
        for (ring, own) in [
            (None, None),
            (Some(t.join("ring")), None),
            (None, Some(t.join("own"))),
        ] {
            let sb = run_grants(
                &ws,
                &room,
                Some((&share, true)),
                &tools,
                &[],
                ring.as_deref(),
                own.as_deref(),
                false,
                None,
                None,
                None,
                &[],
            );
            assert_eq!(
                sb.hides(),
                [PathBuf::from(vilago_sandbox::hidden::RUN_USER)],
                "{ring:?} {own:?}"
            );
        }
    }

    /// **A pin as this host has it** (#1561's review, 1): `/lib64` only where
    /// it is, as the recipe grants it -- arm64 has none.
    fn on_this_host(want: Vec<&str>) -> Vec<&str> {
        let lib64 = Path::new("/lib64").exists();
        want.into_iter()
            .filter(|g| lib64 || *g != "ro /lib64")
            .collect()
    }

    /// **Each kind of turn's `run` grants what it did** (#1525): pinned
    /// before the recipe was shared with a spawned CLI's, and unchanged by
    /// it.
    #[test]
    fn each_kind_of_turns_run_sandbox_is_pinned() {
        let t = folders("run-recipe");
        let pinned: [(&str, Vec<&str>); 4] = [
            (
                "plain",
                vec![
                    "network",
                    "ro /etc",
                    "ro /lib64",
                    "ro /proc",
                    "ro /usr",
                    "ro <t>/tools",
                    "rw <t>/room",
                    "rw <t>/share",
                    "rw <t>/ws",
                ],
            ),
            (
                "ring",
                vec![
                    "ro /etc",
                    "ro /lib64",
                    "ro /proc",
                    "ro /usr",
                    "ro <t>/room",
                    "ro <t>/share",
                    "ro <t>/tools",
                    "ro <t>/ws",
                    "rw <t>/ring",
                ],
            ),
            (
                "apart",
                vec![
                    "network",
                    "ro /etc",
                    "ro /lib64",
                    "ro /proc",
                    "ro /usr",
                    "ro <t>/share",
                    "ro <t>/tools",
                    "ro <t>/ws",
                    "rw <t>/own",
                    "rw <t>/room",
                ],
            ),
            // **A turn cut down** (#1133): "apart" with no workspace, and no
            // share folder, which only a one-to-one or a personal group has.
            (
                "closed",
                vec![
                    "network",
                    "ro /etc",
                    "ro /lib64",
                    "ro /proc",
                    "ro /usr",
                    "ro <t>/tools",
                    "rw <t>/own",
                    "rw <t>/room",
                ],
            ),
        ];
        for (case, want) in pinned {
            assert_eq!(run_case(case, &t), on_this_host(want), "{case}");
        }
    }
}

/// **The field names a model guesses are taken as the real ones** (#2192).
/// MEASURED on base over 30 days of Claude Code sessions: 55 calls were
/// refused for a guessed name -- `write_file`'s `content` (10) and
/// `file_path` (2), `remember`'s `content` (10), `take_on`'s `what` (8) and
/// `task_act`'s `action` (7) -- each costing a call, because Claude Code loads
/// a tool's schema only when asked.
#[cfg(test)]
mod field_guesses {
    use super::*;
    use crate::tests::ctx;
    use serde_json::json;

    /// **The table is pinned** (#2192): every entry names a tool, whose schema
    /// has the real field and not the guess. A tool that later gains a real
    /// `content` or `what` fails here, and `with_guesses` leaves such a field
    /// alone; a renamed `real` fails here too.
    #[test]
    fn every_guess_names_a_tool_with_the_real_field_and_not_the_guess() {
        let r = Registry::standard();
        for (tool, guess, real) in FIELD_GUESSES {
            let t = r
                .tools
                .iter()
                .find(|t| t.name == *tool)
                .unwrap_or_else(|| panic!("{tool} is not a standard tool"));
            let props = t.schema["properties"].as_object().unwrap();
            assert!(props.contains_key(*real), "{tool} has no `{real}`");
            assert!(!props.contains_key(*guess), "{tool} has a real `{guess}`");
        }
    }

    /// **A guess that is a real field is not renamed** (#2192).
    #[test]
    fn a_guess_that_is_a_real_field_is_left_alone() {
        let mut t = crate::tools::files::write_file_tool();
        t.schema["properties"]["content"] = json!({"type": "string"});
        let args = json!({"path": "a.md", "text": "", "content": "mine"});
        assert_eq!(with_guesses(&t, &args), None);
    }

    /// `write_file` takes `content` for `text` and `file_path` for `path`.
    #[test]
    fn write_file_takes_content_and_file_path() {
        let c = ctx(Requester::Owner);
        let out = Registry::standard().call(
            &c,
            "write_file",
            &json!({"file_path": "notes/a.md", "content": "hello"}),
        );
        assert!(out.is_ok(), "{}", out.text());
        assert_eq!(
            std::fs::read_to_string(c.workspace.join("notes/a.md")).unwrap(),
            "hello"
        );
    }

    /// **The table is exactly these** (#2192, and the evals' stub, which
    /// mirrors it): a guess added or dropped is a deliberate edit here.
    #[test]
    fn the_table_is_exactly_these() {
        assert_eq!(
            FIELD_GUESSES,
            &[
                ("write_file", "content", "text"),
                ("write_file", "file_path", "path"),
                ("remember", "content", "text"),
                ("task_act", "action", "act"),
                ("take_on", "what", "title"),
                ("read_file", "file_path", "path"),
                ("task_act", "task_id", "id"),
                ("task_act", "task", "id"),
            ]
        );
    }

    /// **`read_file` takes `file_path` for `path`** (from an evals rerun): what
    /// Claude Code's own `Read` calls it, and every path miss left in the
    /// rerun.
    #[test]
    fn read_file_takes_file_path() {
        let c = ctx(Requester::Owner);
        std::fs::create_dir_all(c.workspace.join("notes")).unwrap();
        std::fs::write(c.workspace.join("notes/a.md"), "hello there\n").unwrap();
        let out = Registry::standard().call(&c, "read_file", &json!({"file_path": "notes/a.md"}));
        assert!(out.is_ok(), "{}", out.text());
        assert!(out.text().contains("hello there"), "{}", out.text());
    }

    /// **`task_act` takes `task_id` or `task` for `id`** (from an evals rerun):
    /// the runs that call before loading the schema sent one or the other in
    /// 4 of 4 closes.
    #[test]
    fn task_act_takes_task_id_and_task() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        for (which, title) in [("task_id", "mend the gate"), ("task", "mend the wall")] {
            let raised = r.call(
                &c,
                "take_on",
                &json!({"title": title, "pointer": "src/fence.rs"}),
            );
            assert!(raised.is_ok(), "{}", raised.text());
            let row = c
                .tasks
                .rows()
                .unwrap()
                .into_iter()
                .find(|r| r.title.as_deref() == Some(title))
                .expect("the row was raised under that title");
            let said = r.call(
                &c,
                "task_act",
                &json!({which: row.id.0, "act": "close", "note": "Mended."}),
            );
            assert!(said.is_ok(), "{which}: {}", said.text());
            let after = c.tasks.row(&row.id).unwrap().unwrap();
            assert_ne!(after.state, row.state, "{which}: the act was done");
        }
    }

    /// **Two guesses for one field are refused**, not resolved by picking
    /// the first or the last: the model said two things, and neither row is
    /// touched.
    #[test]
    fn two_guesses_for_one_field_are_refused() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        let raised = r.call(
            &c,
            "take_on",
            &json!({"title": "mend the roof", "pointer": "src/fence.rs"}),
        );
        assert!(raised.is_ok(), "{}", raised.text());
        let row = c
            .tasks
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.title.as_deref() == Some("mend the roof"))
            .unwrap();
        let (out, code) = r.call_coded(
            &c,
            "task_act",
            &json!({"task_id": row.id.0, "task": "t999", "act": "close", "note": "Done."}),
        );
        assert!(!out.is_ok(), "{}", out.text());
        assert_eq!(code.as_deref(), Some("unknown-argument"), "{}", out.text());
        let after = c.tasks.row(&row.id).unwrap().unwrap();
        assert_eq!(after.state, row.state, "nothing was done");
    }

    /// `remember` takes `content` for `text`.
    #[test]
    fn remember_takes_content() {
        let c = ctx(Requester::Owner);
        let out = Registry::standard().call(&c, "remember", &json!({"content": "fish, not bash"}));
        assert!(out.is_ok(), "{}", out.text());
        assert_eq!(c.memory.all().unwrap().len(), 1);
    }

    /// `take_on` takes `what` for `title`, and `task_act` takes `action` for
    /// `act`.
    #[test]
    fn take_on_takes_what_and_task_act_takes_action() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        let raised = r.call(
            &c,
            "take_on",
            &json!({"what": "mend the fence", "pointer": "src/fence.rs"}),
        );
        assert!(raised.is_ok(), "{}", raised.text());
        let row = c
            .tasks
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.title.as_deref() == Some("mend the fence"))
            .expect("the row was raised under that title");
        let said = r.call(
            &c,
            "task_act",
            &json!({"id": row.id.0, "action": "close", "note": "Mended."}),
        );
        assert!(said.is_ok(), "{}", said.text());
        let after = c.tasks.row(&row.id).unwrap().unwrap();
        assert_ne!(after.state, row.state, "the act was done");
    }

    /// **A guess beside the real field is refused**, not resolved by picking
    /// one: the model said two things.
    #[test]
    fn a_guess_beside_the_real_field_is_refused() {
        let c = ctx(Requester::Owner);
        let (out, code) = Registry::standard().call_coded(
            &c,
            "remember",
            &json!({"text": "one", "content": "another"}),
        );
        assert!(!out.is_ok(), "{}", out.text());
        assert_eq!(code.as_deref(), Some("unknown-argument"), "{}", out.text());
        assert!(c.memory.all().unwrap().is_empty(), "nothing was stored");
    }

    /// **Only those**: any other unknown field is refused as before, naming
    /// the tool's own, and a guess for another tool's field isn't taken.
    #[test]
    fn another_unknown_field_is_still_refused() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        let (out, code) = r.call_coded(&c, "write_file", &json!({"path": "a.md", "body": "x"}));
        assert!(!out.is_ok());
        assert_eq!(code.as_deref(), Some("unknown-argument"));
        assert!(
            out.text().contains("write_file has no `body`")
                && out.text().contains("`text` (required)"),
            "{}",
            out.text()
        );
        // `content` isn't a guess for `read_file`, which has no `text`.
        let (out, code) = r.call_coded(&c, "read_file", &json!({"path": "a.md", "content": "x"}));
        assert!(!out.is_ok());
        assert_eq!(code.as_deref(), Some("unknown-argument"));
    }
}
