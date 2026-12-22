//! **The nightly tool update** (#808): keep what mise installed current.
//! The design is `docs/designs/2026-10-06-nightly-tool-update-lld.md`.
//!
//! - **When:** on the housekeeping tick, 03:15 to 04:30 in America/Los_Angeles,
//!   once a night, with the process up 10 minutes, so the 03:00 deploy window
//!   goes first (Yuki, 2026-10-05; 03:15 rather than 03:00, deploy, 2026-10-07).
//! - **Only when idle:** no turn in flight, no work owed, no held CLI process.
//!   Held processes are ended after 15 minutes idle (`HELD_IDLE_SECS`), so no
//!   process is left running an old binary and the harness never restarts
//!   for this.
//! - **What: every tool mise has installed** ([`tools_to_update`]; the
//!   person, 2026-11-25: "add all the tools installed by mise to the nightly
//!   update"). claude and codex, each tool a person approved, the shared
//!   Rust, and the harness's own -- mxr and uv, which `captools` pinned, and
//!   which were left alone on purpose until then. That's the person's
//!   decision, and it replaces "pinned on purpose": each moves to mise's
//!   latest, checked first, and the sha256 its pin checked is recorded in
//!   the log instead (#2025). A tool installed later is in mise's list,
//!   with no list to keep here.
//! - **Checked before anything uses it** ([`check`]), **by its binary**, not
//!   by mise's name for it, which base and build don't share: each answers
//!   `--version`; claude and codex take what a turn passes them;
//!   agent-browser starts a Chrome the harness's would take (#2007); node and
//!   bun run a line of script, uv runs one through Python and makes a venv
//!   with a wheel installed by its hash (#2045), ffmpeg encodes a second of
//!   silence; and mxr reads its config as ours, serves a made-up mailbox
//!   and a message in it, keeps the cursor #2021's guard puts back, purges
//!   an account as Disconnect does, and sends through its own fake provider
//!   ([`mxr_check`]). One that fails is refused, the old one kept. **Each
//!   check confined** ([`check_sandbox`]; #2013): a new release reaches no
//!   more than a turn gives it, and less.
//! - **mxr on the real store, then** (#2045): mail's reader is started on a
//!   new mxr that passed, and watched; one that can't start or stay up on
//!   the person's store is held, as a failed check's version is, the one
//!   before run again, and its person told once.
//! - **Base too, the same night** (Yuki, 2026-10-06): no canary for tools. The
//!   risk and the rollback (`mise uninstall <spec>@<new>`) are in the LLD's
//!   §1a.
//! - **Told:** every outcome to the log, and a failure to the install's first
//!   person (Yuki, 2026-10-06: failures only).

use crate::accounts::AccountMap;
use crate::state::State;
use chrono::{DateTime, Utc};
use std::path::{Path, PathBuf};
use vilago_core::mise;
use vilago_core::toolupdates::{Kind, ToolUpdates};
use vilago_home::here::Here;

/// The in-flight marker the update holds while it runs, so a deploy refuses
/// rather than cutting an install halfway. Named like an agent's marker,
/// with a dot so no agent can share it.
pub(crate) const MARKER: &str = ".tool-update";

/// When this process started, fixed by [`started`] at boot.
static STARTED: std::sync::OnceLock<DateTime<Utc>> = std::sync::OnceLock::new();

/// Note the process's start. Called once at boot; a later call changes
/// nothing.
pub(crate) fn started() {
    STARTED.get_or_init(Utc::now);
}

/// **When this process started**, as [`started`] fixed it: what the tool
/// update and the build cleanup each wait 10 minutes after.
pub(crate) fn up_since() -> DateTime<Utc> {
    *STARTED.get_or_init(Utc::now)
}

/// **What the tool update keeps per install** (#1661, step 6 in #1671), in
/// the install's registry where each was a static, each by the same key.
#[derive(Default)]
struct Updates {
    /// One night's update per home at a time.
    running: vilago_core::held::Held<PathBuf>,
    /// The night a home is waiting to be idle for, so the wait is said once and a
    /// night that never got idle is said when its window closes.
    waiting: std::sync::Mutex<std::collections::BTreeMap<PathBuf, String>>,
}

fn updates(home: &Path) -> &'static Updates {
    vilago_core::install::Install::of(home).get::<Updates>()
}

/// **Idle**: nothing but the update's own marker in flight, no work owed, and
/// no held CLI process.
pub(crate) fn idle(home: &Path) -> bool {
    let held_empty = crate::claude_code::held_agents()
        .lock()
        .map(|m| m.is_empty())
        .unwrap_or(false);
    idle_from(
        home,
        &crate::work::IN_FLIGHT.keys(),
        !crate::work::OwedWork::busy(home).is_empty(),
        held_empty,
    )
}

/// [`idle`], from what it reads, so the rule is testable without turns.
pub(crate) fn idle_from(
    home: &Path,
    in_flight: &[(PathBuf, String)],
    owed: bool,
    held_empty: bool,
) -> bool {
    let turns = in_flight.iter().any(|(h, a)| h == home && a != MARKER);
    !turns && !owed && held_empty
}

/// **On the housekeeping tick**: start tonight's update when it is due and the
/// install is idle. Returns at once; the update runs in the background.
pub(crate) fn on_tick(home: &Path, accounts: &AccountMap, st: &State) {
    let Ok(zone) = vilago_core::parse_zone(vilago_core::toolupdates::WINDOW_ZONE) else {
        return;
    };
    let store = match ToolUpdates::open(home) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("vilago: tool update: cannot open its record: {e:#}");
            return;
        }
    };
    let now = Utc::now();
    let open = vilago_core::toolupdates::night_of(now, zone).is_some();
    say_a_night_that_was_skipped(home, &store, open);
    let up_since = up_since();
    // A record that cannot be read counts as run: better a night missed than
    // an update every tick.
    let Some(night) =
        vilago_core::toolupdates::due(now, zone, up_since, |n| store.ran(n).unwrap_or(true))
    else {
        return;
    };
    if !idle(home) {
        let mut w = updates(home)
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if w.get(home) != Some(&night) {
            println!("vilago: tool update for {night}: waiting for the install to be idle");
            w.insert(home.to_path_buf(), night);
        }
        return;
    }
    let Some(mise) = mise::bin() else {
        return;
    };
    let Some(running) = updates(home).running.claim(home.to_path_buf()) else {
        return;
    };
    updates(home)
        .waiting
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(home);
    let (home, accounts, st) = (home.to_path_buf(), accounts.clone(), st.clone());
    tokio::spawn(async move {
        let _running = running;
        let _marker = crate::work::InFlight::mark(&home, &vilago_core::AgentId(MARKER.into()));
        let h = home.clone();
        let done = tokio::task::spawn_blocking(move || {
            let still_idle = || idle(&h);
            run_night(&h, &mise, &night, &still_idle)
        })
        .await;
        match done {
            Ok(report) => tell(Here::new(&home, &accounts, &st), &report.failures).await,
            Err(e) => eprintln!("vilago: tool update: the run panicked: {e}"),
        }
    });
}

/// A night whose window closed without the update finishing, said once.
fn say_a_night_that_was_skipped(home: &Path, store: &ToolUpdates, window_open: bool) {
    if window_open {
        return;
    }
    let mut w = updates(home)
        .waiting
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(night) = w.remove(home) {
        if !store.ran(&night).unwrap_or(true) {
            println!("vilago: tool update for {night}: skipped tonight, not idle by 04:30");
        }
    }
}

/// What a night's run did.
#[derive(Debug, Default)]
pub(crate) struct Report {
    /// Every outcome, as logged.
    pub(crate) lines: Vec<String>,
    /// What a person is told: a tool that could not be updated.
    pub(crate) failures: Vec<String>,
    /// Every tool was looked at, and the night recorded as run.
    pub(crate) finished: bool,
}

impl Report {
    fn say(&mut self, line: String) {
        println!("vilago: tool update: {line}");
        self.lines.push(line);
    }
}

/// **One night's update**: prune, then update each tool, checking `idle`
/// before each. Stops, unfinished, the moment it is not idle; the next tick in
/// the window starts again, and a tool already updated is then current.
pub(crate) fn run_night(home: &Path, mise: &Path, night: &str, idle: &dyn Fn() -> bool) -> Report {
    let mut r = Report::default();
    let store = match ToolUpdates::open(home) {
        Ok(s) => s,
        Err(e) => {
            r.say(format!("cannot open its record: {e:#}"));
            return r;
        }
    };
    let tools = tools_to_update(home, mise);
    let updates = store.read_all().unwrap_or_default();
    for tool in &tools {
        if !idle() {
            r.say(format!("stopped for {night}: not idle"));
            return r;
        }
        let Some(cur) = mise::newest_installed(mise, tool) else {
            continue;
        };
        for v in vilago_core::toolupdates::to_prune(tool, &cur, &updates) {
            match mise::uninstall(mise, tool, &v) {
                Ok(()) => {
                    let _ = store.record(Kind::Pruned {
                        tool: tool.clone(),
                        version: v.clone(),
                    });
                    r.say(format!("pruned {tool} {v}"));
                }
                Err(e) => r.say(format!("could not prune {tool} {v}: {e:#}")),
            }
        }
    }
    for tool in &tools {
        if !idle() {
            r.say(format!("stopped for {night}: not idle"));
            return r;
        }
        update_one(home, mise, tool, &store, &mut r);
    }
    if let Err(e) = store.record(Kind::Ran {
        night: night.to_string(),
    }) {
        r.say(format!("could not record {night} as run: {e:#}"));
    }
    r.finished = true;
    r
}

/// **Every tool in mise's install set, once** (#2025): claude and codex when
/// installed, then each tool mise lists as installed, by the name it gives
/// it, then any a person approved that it didn't list. mise not answering
/// leaves the approved ones and the two CLIs, as before #2025, and says so.
fn tools_to_update(home: &Path, mise: &Path) -> Vec<String> {
    let mut tools: Vec<String> = ["claude", "codex"]
        .into_iter()
        .filter(|t| mise::newest_installed(mise, t).is_some())
        .map(str::to_string)
        .collect();
    let listed = mise::installed_tools(mise);
    if listed.is_none() {
        println!(
            "vilago: tool update: mise didn't say what it has installed, so tonight only the \
             approved tools, claude and codex are looked at"
        );
    }
    let approved = vilago_core::Installs::open(home)
        .and_then(|i| i.installed_versions())
        .unwrap_or_default();
    for tool in listed
        .into_iter()
        .flatten()
        .chain(approved.into_iter().map(|(t, _)| t))
    {
        if !tools.contains(&tool) {
            tools.push(tool);
        }
    }
    tools
}

/// **The holds the nightly update keeps across restarts** (#1233's review,
/// H3), in the install's home, by tool: a new version that failed its check
/// and couldn't be uninstalled, or an mxr mail's reader couldn't run on
/// (#2045), and the version turns stay on meanwhile. The next night removes
/// the failed one, and lifts the hold.
/// Without it, the in-memory hold ended with the update, and every turn after
/// ran the version that had just failed.
const HOLDS: &str = "tool-holds.json";

/// One tool's hold: the version turns use, and the one that failed -- or,
/// **frozen**, why it stays there (#2041).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Hold {
    keep: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<String>,
    /// **Frozen** (#2041): why `keep` stays. The night never lifts a frozen
    /// hold, removes nothing for it, and looks up, fetches and tries nothing
    /// past it, and says so in its log. Lifting it is a deliberate step:
    /// taking the tool's entry out of the file, then a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frozen: Option<String>,
}

/// **Why mxr is frozen** (#2041): an mxr from 0.6.252 on rebuilds the
/// store's index, and an index rebuilt on mail synced before #1047 loses
/// the inbox for most of it; only a full resync puts it back.
const MXR_FROZEN: &str = "#2041: mail moves to a newer mxr only in a planned move with a full \
                          resync of the mailbox, so the night leaves mxr where it is";

/// **The freeze, put in place once** (#2041): it's there, so taking mxr's
/// entry out of `tool-holds.json` is what lifts it, and a restart doesn't
/// put it back.
const MXR_FROZE: &str = "tool-holds.mxr-frozen";

fn holds(home: &Path) -> std::collections::BTreeMap<String, Hold> {
    std::fs::read(home.join(HOLDS))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_holds(home: &Path, h: &std::collections::BTreeMap<String, Hold>) -> anyhow::Result<()> {
    vilago_core::atomic::replace(&home.join(HOLDS), &serde_json::to_vec(h)?, Some(0o600))
}

/// **The update's holds, put back at the harness's boot** (#1233's review,
/// H3), before any turn looks a tool up -- mxr's freeze first, the first
/// time (#2041): on the mxr mail runs now, or, with none running yet, the
/// release pinned, which is what mail installs first. Since mxr 0.6.259
/// passes the night's check, a night after this deploy would otherwise move
/// mail to it.
pub(crate) fn restore_holds(home: &Path) {
    if let Some(mise) = mise::bin() {
        let pinned = match crate::captools::MXR {
            crate::captools::MxrSource::Release { version, .. } => Some(version.to_string()),
            crate::captools::MxrSource::Local { .. } => None,
        };
        let keep = crate::captools::mxr_version_running(home, &mise).or(pinned);
        freeze_once(home, crate::captools::MXR_SPEC, keep, MXR_FROZEN, MXR_FROZE);
        restore_holds_with(home, &mise);
    }
}

/// **`tool` frozen, once** (#2041): on `keep`, the version it runs now, for
/// `why`, unless `marker` says it was before -- so a freeze taken out of
/// the file stays out. A hold already kept for it is frozen where it is.
/// None to keep -- the tool not installed yet -- leaves it for the next
/// boot.
fn freeze_once(home: &Path, tool: &str, keep: Option<String>, why: &str, marker: &str) {
    let marker = home.join(marker);
    if marker.exists() {
        return;
    }
    let mut kept = holds(home);
    let on = match kept.get_mut(tool) {
        Some(h) => {
            h.frozen.get_or_insert_with(|| why.to_string());
            h.keep.clone()
        }
        None => {
            let Some(keep) = keep else {
                return;
            };
            kept.insert(
                tool.to_string(),
                Hold {
                    keep: keep.clone(),
                    failed: None,
                    frozen: Some(why.to_string()),
                },
            );
            keep
        }
    };
    if let Err(e) = save_holds(home, &kept) {
        eprintln!("vilago: tool update: {tool} couldn't be frozen on {on}: {e:#}");
        return;
    }
    if let Err(e) = vilago_core::atomic::replace(&marker, b"#2041\n", Some(0o600)) {
        eprintln!("vilago: tool update: {tool} is frozen, but that couldn't be noted: {e:#}");
    }
    println!("vilago: tool update: {tool} frozen on {on}: {why}");
}

/// [`restore_holds`] through `mise`.
fn restore_holds_with(home: &Path, mise: &Path) {
    for (tool, h) in holds(home) {
        mise::hold(mise, &tool, &h.keep);
    }
}

/// Move `tool` to mise's latest, if that is newer and passes its check.
fn update_one(home: &Path, mise: &Path, tool: &str, store: &ToolUpdates, r: &mut Report) {
    // **mxr moves only once its freeze is in place** (j2's review of #2126:
    // fail closed). `freeze_once` is best effort at boot -- a full disk, a
    // permission -- and a night after that would move mail to an mxr that
    // rebuilds the store's index, losing the inbox the freeze is for. Nothing
    // is looked up. With the marker, a freeze lifted on purpose (mxr's entry
    // taken out of the file, the marker kept) still lets it move.
    if tool == crate::captools::MXR_SPEC && !home.join(MXR_FROZE).exists() {
        r.say("mxr not moved: its #2041 freeze isn't in place yet".to_string());
        return;
    }
    // **A hold first** (#1233's review, H3): the version that failed is
    // removed now, or the tool stays where it is held, nothing new tried.
    // One already gone -- removed by hand, a volume restored -- is removed
    // (#1242's review): mise may refuse to uninstall what isn't there, and
    // the hold would never lift.
    let mut kept = holds(home);
    if let Some(h) = kept.get(tool).cloned() {
        // **Frozen** (#2041): said, and left as it is; nothing looked up,
        // fetched or tried past it.
        if let Some(why) = &h.frozen {
            r.say(format!("{tool} held on {}: {why}", h.keep));
            return;
        }
        let failed = h.failed.clone().unwrap_or_default();
        let gone = failed.is_empty() || mise::bin_paths(mise, tool, &failed).is_empty();
        let removed = if gone {
            Ok(())
        } else {
            mise::uninstall(mise, tool, &failed)
        };
        match removed {
            Ok(()) => {
                kept.remove(tool);
                if let Err(e) = save_holds(home, &kept) {
                    r.say(format!("{tool}: its hold couldn't be lifted: {e:#}"));
                    return;
                }
                mise::release(mise, tool);
                r.say(format!(
                    "{tool} {failed} removed now, after failing its check; no longer held on {}",
                    h.keep
                ));
            }
            Err(e) => {
                r.say(format!(
                    "{tool} still held on {}: {failed}, which failed its check, still can't be removed: {e:#}",
                    h.keep
                ));
                return;
            }
        }
    }
    let Some(cur) = mise::newest_installed(mise, tool) else {
        return;
    };
    let Some(new) = mise::latest_available(mise, tool) else {
        r.say(format!(
            "{tool}: mise has no latest version; still on {cur}"
        ));
        return;
    };
    if new == cur || !mise::bin_paths(mise, tool, &new).is_empty() {
        r.say(format!("{tool} is current ({cur})"));
        return;
    }
    // **A version that failed its check isn't tried again** (#1233's review,
    // N5): fetched, checked and reported every night, it told the person the
    // same thing each time. A newer one is tried as ever.
    let failed_its_check = store.read_all().unwrap_or_default().iter().any(|e| {
        matches!(&e.kind, Kind::Failed { tool: t, to, checked: true, .. } if t == tool && *to == new)
    });
    if failed_its_check {
        r.say(format!(
            "{tool} {new} failed its check before; not tried again, still on {cur}"
        ));
        return;
    }
    let failed = |r: &mut Report, why: String, checked: bool, sha256: Option<String>| {
        // **Said once** (#2025): a failure its person was told of, the same
        // but for its versions and numbers, isn't told again -- an
        // install's too (#2045), which is still tried each night.
        let told = failed_so_before(
            &store.read_all().unwrap_or_default(),
            tool,
            &why,
            checked,
            &cur,
            &new,
        );
        let _ = store.record(Kind::Failed {
            tool: tool.to_string(),
            from: cur.clone(),
            to: new.clone(),
            reason: why.clone(),
            checked,
            sha256: sha256.clone(),
        });
        let sha = sha256.map_or_else(String::new, |h| format!(", sha256 {h}"));
        let again = if told {
            ", as the last one did, so not told again"
        } else {
            ""
        };
        // **The reason last**: it can end in mise's quoted lines, and what
        // followed them would read as mise's (see `failure_text`).
        r.say(format!(
            "{tool} {cur} → {new} failed{sha}, still on {cur}{again}: {why}"
        ));
        if !told {
            r.failures
                .push(format!("{tool} {new}, still on {cur}: {why}"));
        }
    };
    if let Err(e) = mise::room_for(&mise::install_target(home), mise::needs(tool)) {
        failed(r, format!("{e:#}"), false, None);
        return;
    }
    // Lookups stay on `cur` until `new` has passed: mise names a version as
    // installed while its directory is still empty (see `HeldBack`).
    let held = mise::HeldBack::new(mise, tool, &cur);
    // Whether it was the check that failed, not the install (N5); what it
    // was checked by, and as what (#2025).
    let mut picked = None;
    let checked = match mise::install(mise, tool, &new) {
        Ok(()) => {
            let p = pick(mise, tool, &new);
            let as_ = p.as_();
            let ran = check_picked(home, tool, &p)
                .map(|b| (b, as_))
                .map_err(|e| (e, true));
            picked = Some(p);
            ran
        }
        Err(e) => Err((e, false)),
    };
    let (ran, as_) = match checked {
        Ok(ran) => ran,
        Err((e, by_check)) => {
            // **Its sha256 too** (#2025), while it's there.
            let sha256 = picked.as_ref().and_then(Picked::first).and_then(sha256_of);
            let why = format!("{e:#}");
            if let Err(u) = mise::uninstall(mise, tool, &new) {
                r.say(format!(
                    "{tool} {new} could not be removed after failing: {u:#}"
                ));
                // **Held on `cur` till it can be** (#1233's review, H3), across
                // restarts: kept in the home, and lifted the night its uninstall
                // goes through. The guard's own hold ends first, so this one
                // stays.
                drop(held);
                mise::hold(mise, tool, &cur);
                kept.insert(
                    tool.to_string(),
                    Hold {
                        keep: cur.clone(),
                        failed: Some(new.clone()),
                        frozen: None,
                    },
                );
                if let Err(e) = save_holds(home, &kept) {
                    r.say(format!(
                    "{tool}: held on {cur} till the harness restarts, but the hold couldn't be kept: {e:#}"
                ));
                }
            }
            failed(r, why, by_check, sha256);
            return;
        }
    };
    // **Its sha256, in the record and the line** (#2025): the pin that
    // went with the pin, so a binary that changed is seen -- and what the
    // mxr the harness runs is held to (`captools`).
    let sha256 = sha256_of(&ran);
    let _ = store.record(Kind::Updated {
        tool: tool.to_string(),
        from: cur.clone(),
        to: new.clone(),
        sha256: sha256.clone(),
    });
    let sha = sha256.as_ref().map_or_else(
        || ", its sha256 unread".to_string(),
        |h| format!(", sha256 {h}"),
    );
    r.say(format!("{tool} {cur} → {new}{sha}"));
    // **Lookups move to `new`** as the guard ends; mail's reader, which
    // runs mxr for as long as it's up, moves too, now, where nobody is
    // waiting on it -- its first open of the store is minutes.
    drop(held);
    if as_ != CheckedAs::Mxr {
        return;
    }
    use crate::mail_read::OnANewMxr;
    match crate::mail_read::restart_on_a_new_mxr(home) {
        OnANewMxr::NotRunning => {}
        OnANewMxr::Runs => r.say(format!("mail's reader restarted on mxr {new}")),
        // **Back on `cur`, and `new` held** (#2045): it passed its check,
        // on a made-up store, and couldn't run on the real one. Held where
        // a failed check's is, in the home, so a restart keeps it; recorded
        // as failing checked, so it's never tried again, nor run
        // (`captools`), till a newer one passes; told once.
        OnANewMxr::Failed(why) => {
            mise::hold(mise, tool, &cur);
            kept.insert(
                tool.to_string(),
                Hold {
                    keep: cur.clone(),
                    failed: Some(new.clone()),
                    frozen: None,
                },
            );
            if let Err(e) = save_holds(home, &kept) {
                r.say(format!(
                    "{tool}: held on {cur} till the harness restarts, but the hold couldn't be kept: {e:#}"
                ));
            }
            let couldnt = format!(
                "it passed its check, but mail's reader couldn't run on it, {} times ({why})",
                crate::mail_read::NEW_MXR_STARTS
            );
            // **A store it changed is said so** -- the one before can't
            // open it either -- and kept: deleting it would have everyone
            // copy their whole mailbox again.
            let why = match crate::mail_read::restart_reader(home) {
                Ok(()) => {
                    r.say(format!("mail's reader is back on mxr {cur}"));
                    format!("{couldnt}, so mail is back on {cur}, and {new} isn't tried again")
                }
                Err(old) => format!(
                    "{couldnt}. Mail went back to {cur}, but {cur} can't open your mail store \
                     either now ({old}): {new} may have changed it, and the store is kept as \
                     it is. Mail stays off until a newer mxr can open it"
                ),
            };
            failed(r, why, true, sha256);
        }
    }
}

/// **Whether `tool` last failed as `why` says now** (#2025): its last
/// failure since it last moved, a check's or an install's as `checked` says,
/// whose reason, its versions and sizes taken out, is this one. Each new
/// release of a tool that can't run here -- mxr's from 0.6.198, built for a
/// newer glibc than the image's (#2024) -- would otherwise tell its person
/// the same thing every night. **An install's too** (#2045): no asset for
/// this machine, or no room -- whose free space is a new number each night
/// -- is still tried every night, and told once.
fn failed_so_before(
    updates: &[vilago_core::toolupdates::Entry],
    tool: &str,
    why: &str,
    checked: bool,
    from: &str,
    to: &str,
) -> bool {
    // The longer first: `0.6.25` is in `0.6.251`. Then each number, as
    // `#`: a size, a count, an exit status.
    let plain = |s: &str, from: &str, to: &str| {
        let mut v = [(from, "<old>"), (to, "<new>")];
        v.sort_by_key(|(x, _)| std::cmp::Reverse(x.len()));
        let named = v
            .iter()
            .filter(|(x, _)| !x.is_empty())
            .fold(s.to_string(), |s, (x, y)| s.replace(x, y));
        let mut out = String::with_capacity(named.len());
        let mut in_number = false;
        for c in named.chars() {
            let digit = c.is_ascii_digit() || (in_number && c == '.');
            if digit && !in_number {
                out.push('#');
            } else if !digit {
                out.push(c);
            }
            in_number = digit;
        }
        out
    };
    updates
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            Kind::Updated { tool: t, .. } if t == tool => Some(false),
            Kind::Failed {
                tool: t,
                from: f,
                to: n,
                reason,
                checked: c,
                ..
            } if t == tool => Some(*c == checked && plain(reason, f, n) == plain(why, from, to)),
            _ => None,
        })
        .unwrap_or(false)
}

/// **A file's sha256, in hex**, or `None`, said, where it can't be read.
fn sha256_of(path: &Path) -> Option<String> {
    use sha2::Digest as _;
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!(
                "vilago: tool update: {}'s sha256 wasn't read: {e}",
                path.display()
            );
            return None;
        }
    };
    let mut h = sha2::Sha256::new();
    if let Err(e) = std::io::copy(&mut f, &mut h) {
        eprintln!(
            "vilago: tool update: {}'s sha256 wasn't read: {e}",
            path.display()
        );
        return None;
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// **The check a new version passes before anything uses it** (#2025), by
/// the binary in its folders it's run by ([`pick`]): what it's checked as is
/// that binary's, whatever mise calls the tool, so base and build, which
/// name tools differently, check alike. Every one answers `--version`
/// ([`answers_version`]) and then, by its binary:
/// - **claude and codex** with what a turn passes them (#1215): a version that
///   no longer takes a turn's flags, or reads its config differently, would
///   fail every turn on that runtime. claude is run with what the
///   supersession judge passes it too (deploy's review of #1312, N6), and one
///   that no longer takes those is refused where a Claude Code judge is on,
///   whose every verdict it would fail; elsewhere that is only logged
///   ([`no_claude_judge`]);
/// - **agent-browser as a turn runs it, against a stand-in Chrome**
///   ([`agent_browser_starts_the_harnesss_chrome`]; #2007), where it drives
///   the harness's Chrome;
/// - **node and bun** run a line of script, **uv** runs one with the system's
///   Python, and **ffmpeg** encodes a second of silence ([`runs_a_line`],
///   [`ffmpeg_encodes_a_second`]): what each is used for;
/// - **mxr**, what mail does with it ([`mxr_check`]).
///
/// A tool none of whose binaries can be told apart -- several, none named as
/// it -- passes when one answers `--version`. A routed runtime runs no CLI of
/// its own, so there is nothing of its to install or check. What it was
/// checked by is returned: its sha256 is the record's.
pub(crate) fn check(
    home: &Path,
    mise: &Path,
    tool: &str,
    version: &str,
) -> anyhow::Result<PathBuf> {
    check_picked(home, tool, &pick(mise, tool, version))
}

/// [`check`], of what [`pick`] found.
fn check_picked(home: &Path, tool: &str, picked: &Picked) -> anyhow::Result<PathBuf> {
    let Some((bin, as_)) = &picked.chosen else {
        return one_answers_version(home, tool, &picked.bins);
    };
    let name = bin
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = CheckDir::new(home, &name)?;
    answers_version(bin, &name, dir.path())?;
    let checked = match as_ {
        CheckedAs::Claude => claude_check(home, bin, dir.path(), &picked.version),
        CheckedAs::Codex => codex_takes_a_turns_config(bin, dir.path(), CHECK_WITHIN),
        // On a host it starts a Chrome of its own, whose arguments nobody
        // reads.
        CheckedAs::AgentBrowser if drives_the_harnesss_chrome() => {
            agent_browser_starts_the_harnesss_chrome(bin, dir.path(), CHECK_WITHIN)
        }
        CheckedAs::Node => runs_a_line(bin, dir.path(), &["-e", NODE_LINE], &[], CHECK_WITHIN),
        CheckedAs::Bun => runs_a_line(bin, dir.path(), &["-e", NODE_LINE], &[], CHECK_WITHIN),
        CheckedAs::Uv => uv_check(bin, dir.path(), CHECK_WITHIN),
        CheckedAs::Ffmpeg => ffmpeg_encodes_a_second(bin, dir.path(), CHECK_WITHIN),
        CheckedAs::Mxr => mxr_check(bin, dir.path()),
        CheckedAs::AgentBrowser | CheckedAs::Other => Ok(()),
    };
    checked.map(|()| bin.clone())
}

/// **claude's own check** (#1215; deploy's review of #1312, N6): a turn's
/// flags, then the judge's, refused for those only where a Claude Code
/// judge is on.
fn claude_check(home: &Path, bin: &Path, dir: &Path, version: &str) -> anyhow::Result<()> {
    claude_takes_a_turns_flags(bin, dir, CHECK_WITHIN)?;
    match claude_takes_the_judges_flags(bin, dir, CHECK_WITHIN) {
        Err(e) => match no_claude_judge(home) {
            Some(why) => {
                println!(
                    "vilago: tool update: claude {version} wouldn't run as the supersession \
                     judge, and isn't held back for that, as {why}: {e:#}"
                );
                Ok(())
            }
            None => Err(e),
        },
        Ok(()) => Ok(()),
    }
}

/// **What a binary is checked as** (#2025), by its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckedAs {
    Claude,
    Codex,
    AgentBrowser,
    Mxr,
    Node,
    Bun,
    Uv,
    Ffmpeg,
    /// `--version` alone.
    Other,
}

/// **The binaries with a check of their own**, as they're looked for in a
/// tool's folders: codex's beside its helpers, node's beside npm's, uv's
/// beside uvx, ffmpeg's beside ffprobe (MEASURED on base and build,
/// 2026-11-25).
const OWN_CHECKS: [(&str, CheckedAs); 8] = [
    ("claude", CheckedAs::Claude),
    ("codex", CheckedAs::Codex),
    (AGENT_BROWSER, CheckedAs::AgentBrowser),
    ("mxr", CheckedAs::Mxr),
    ("node", CheckedAs::Node),
    ("bun", CheckedAs::Bun),
    ("uv", CheckedAs::Uv),
    ("ffmpeg", CheckedAs::Ffmpeg),
];

/// **What a new version's folders hold that runs, and the one checked**
/// (#2025).
#[derive(Debug)]
struct Picked {
    version: String,
    /// Every executable file in its bin folders, by name.
    bins: Vec<PathBuf>,
    /// The one it's checked by, and as what: one with a check of its own
    /// ([`OWN_CHECKS`]), or else the one named as the tool, or else its only
    /// one.
    chosen: Option<(PathBuf, CheckedAs)>,
}

impl Picked {
    fn as_(&self) -> CheckedAs {
        self.chosen.as_ref().map_or(CheckedAs::Other, |(_, a)| *a)
    }

    /// The binary its sha256 is of: the one checked, else the first.
    fn first(&self) -> Option<&Path> {
        self.chosen
            .as_ref()
            .map(|(b, _)| b.as_path())
            .or_else(|| self.bins.first().map(PathBuf::as_path))
    }
}

/// **`tool` at `version`'s binaries, and the one it's checked by** (#2025):
/// by its bin folders, as mise gives them, not by mise's name for the tool
/// -- `github:vercel-labs/agent-browser` on base is `agent-browser` on
/// build, and `github:BtbN/FFmpeg-Builds`' binary is `ffmpeg`.
fn pick(mise: &Path, tool: &str, version: &str) -> Picked {
    choose(
        tool,
        version,
        runnable_in(&mise::bin_paths(mise, tool, version)),
    )
}

/// [`pick`], of the binaries found.
fn choose(tool: &str, version: &str, bins: Vec<PathBuf>) -> Picked {
    let named = |n: &str| {
        bins.iter()
            .find(|b| b.file_name().is_some_and(|f| f == n))
            .cloned()
    };
    let chosen = OWN_CHECKS
        .iter()
        .find_map(|(n, as_)| named(n).map(|b| (b, *as_)))
        .or_else(|| {
            tool.rsplit(['/', ':'])
                .next()
                .and_then(named)
                .map(|b| (b, CheckedAs::Other))
        })
        .or_else(|| match &bins[..] {
            [one] => Some((one.clone(), CheckedAs::Other)),
            _ => None,
        });
    Picked {
        version: version.to_string(),
        bins,
        chosen,
    }
}

/// **Every executable file in `dirs`**, by name, links followed: a tool's
/// bin folder can hold its licence and readme too (mxr's does).
fn runnable_in(dirs: &[PathBuf]) -> Vec<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;
    let mut out: Vec<PathBuf> = Vec::new();
    for d in dirs {
        let Ok(entries) = std::fs::read_dir(d) else {
            continue;
        };
        for p in entries.flatten().map(|e| e.path()) {
            let runs = std::fs::metadata(&p)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
            if runs && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// **A tool none of whose binaries is told apart** (#2025): passes when one
/// of them answers `--version`, which is returned.
fn one_answers_version(home: &Path, tool: &str, bins: &[PathBuf]) -> anyhow::Result<PathBuf> {
    if bins.is_empty() {
        anyhow::bail!("nothing in its folders can be run");
    }
    let leaf: String = tool
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let dir = CheckDir::new(home, &leaf)?;
    let mut said = Vec::new();
    for b in bins {
        let name = b
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match answers_version(b, &name, dir.path()) {
            Ok(()) => return Ok(b.clone()),
            Err(e) => said.push(format!("{e:#}")),
        }
    }
    anyhow::bail!(
        "none of its programs answers --version: {}",
        said.join("; ")
    )
}

/// **The line node and bun run** (#2025): what each prints is read back.
const NODE_LINE: &str = "console.log(6 * 7)";

/// **A line of script, run by the new version** (#2025): `args`, with
/// `env` beside the check's own, must print `42` and nothing more, by
/// `within`. MEASURED offline on node 26.13.1 and bun 1.4.5, 2026-11-25:
/// each prints it at once and writes nothing to its `HOME`.
fn runs_a_line(
    bin: &Path,
    dir: &Path,
    args: &[&str],
    env: &[(&str, std::ffi::OsString)],
    within: std::time::Duration,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let name = bin
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut cmd = std::process::Command::new(bin);
    cmd.args(args)
        .env_clear()
        .env("HOME", dir.join("home"))
        .env("TMPDIR", check_tmp(dir)?)
        .env("PATH", "/usr/bin:/bin")
        .envs(env.iter().cloned())
        .current_dir(dir);
    check_sandbox(bin, dir)?.confine(&mut cmd);
    let ran = vilago_core::child::run(cmd, None, Some(within), Some(CHECK_OUTPUT_MAX))?
        .complete()
        .with_context(|| format!("{name}, running a line"))?;
    if !ran.status.success() {
        anyhow::bail!(
            "{name} couldn't run a line ({}): {}",
            ran.status,
            said(&ran)
        );
    }
    let printed = String::from_utf8_lossy(&ran.stdout);
    if printed.trim() != "42" {
        anyhow::bail!(
            "{name} ran a line and printed {:?}, not 42",
            vilago_core::text::one_line(printed.trim(), 120)
        );
    }
    Ok(())
}

/// **The Python uv runs its line with**: the system's, as `captools`
/// makes its venvs.
const SYSTEM_PYTHON: &str = "/usr/bin/python3";

/// **uv's check** (#2025, #2045): a line of Python, run with the system's
/// ([`uv_runs_a_line`]), then what `captools` does with it -- a venv on the
/// system's Python, and a hashed install into it ([`uv_installs_by_hash`]).
/// Where there's no system Python it has only `--version`.
fn uv_check(bin: &Path, dir: &Path, within: std::time::Duration) -> anyhow::Result<()> {
    if !Path::new(SYSTEM_PYTHON).is_file() {
        println!(
            "vilago: tool update: no {SYSTEM_PYTHON} here, so uv is checked by --version alone"
        );
        return Ok(());
    }
    uv_runs_a_line(bin, dir, within)?;
    uv_installs_by_hash(bin, dir, within)
}

/// **What uv is run with in a check**: offline, nothing fetched, no config
/// read, the system's Python, its cache in the check's folder.
fn uv_env(dir: &Path) -> Vec<(&'static str, std::ffi::OsString)> {
    vec![
        ("UV_CACHE_DIR", dir.join("uv-cache").into_os_string()),
        ("UV_PYTHON", SYSTEM_PYTHON.into()),
        ("UV_PYTHON_DOWNLOADS", "never".into()),
        ("UV_NO_CONFIG", "1".into()),
        ("UV_OFFLINE", "1".into()),
        ("UV_NO_MODIFY_PATH", "1".into()),
    ]
}

/// **uv runs a line of Python** (#2025), with the system's Python, offline.
/// MEASURED offline on uv 0.13.10, 2026-11-25: `uv run --no-project
/// --python /usr/bin/python3 python -c …` prints it at once.
fn uv_runs_a_line(bin: &Path, dir: &Path, within: std::time::Duration) -> anyhow::Result<()> {
    runs_a_line(
        bin,
        dir,
        &[
            "run",
            "--no-project",
            "--python",
            SYSTEM_PYTHON,
            "python",
            "-c",
            "print(6 * 7)",
        ],
        &uv_env(dir),
        within,
    )
}

/// **A venv, and a wheel installed into it by its hash** (#2045): what
/// `captools` does with uv for khal and vdirsyncer -- `uv venv <dir>` on the
/// system's Python, then `uv pip install --python <venv>/bin/python
/// --require-hashes -r <file>` -- here offline, from a folder holding one
/// wheel made for the check ([`check_wheel`]). Asked for it by a hash that
/// isn't its, uv must refuse it; by its own, install it, and the venv's
/// Python then imports it. A uv that ignored the hash would install
/// whatever PyPI served for a pinned version. #2041 moves the system
/// Python, so the venvs are made again, by whichever uv last passed.
fn uv_installs_by_hash(bin: &Path, dir: &Path, within: std::time::Duration) -> anyhow::Result<()> {
    use anyhow::Context as _;
    use sha2::Digest as _;
    let venv = dir.join("venv");
    let wheels = dir.join("wheels");
    std::fs::create_dir_all(&wheels).with_context(|| format!("making {}", wheels.display()))?;
    let wheel = check_wheel();
    std::fs::write(wheels.join(CHECK_WHEEL), &wheel)
        .with_context(|| format!("writing {CHECK_WHEEL}"))?;
    let hash: String = sha2::Sha256::digest(&wheel)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let env = uv_env(dir);
    let made = ran_confined(
        bin,
        bin,
        dir,
        &["venv".as_ref(), venv.as_os_str()],
        &env,
        within,
    )
    .context("uv, making a venv")?;
    if !made.status.success() {
        anyhow::bail!("uv couldn't make a venv ({}): {}", made.status, said(&made));
    }
    let python = venv.join("bin").join("python");
    let install = |name: &str, hash: &str| -> anyhow::Result<vilago_core::child::Ran> {
        let req = dir.join(name);
        std::fs::write(&req, format!("vilago-check==1.0 --hash=sha256:{hash}\n"))
            .with_context(|| format!("writing {name}"))?;
        ran_confined(
            bin,
            bin,
            dir,
            &[
                "pip".as_ref(),
                "install".as_ref(),
                "--python".as_ref(),
                python.as_os_str(),
                "--require-hashes".as_ref(),
                "--no-index".as_ref(),
                "--find-links".as_ref(),
                wheels.as_os_str(),
                "-r".as_ref(),
                req.as_os_str(),
            ],
            &env,
            within,
        )
        .context("uv, installing a wheel by its hash")
    };
    let wrong = install("wrong-hash.txt", &"0".repeat(64))?;
    if wrong.status.success() {
        anyhow::bail!("uv installed a wheel whose hash wasn't the one asked for");
    }
    let right = install("requirements.txt", &hash)?;
    if !right.status.success() {
        anyhow::bail!(
            "uv couldn't install a wheel by its hash ({}): {}",
            right.status,
            said(&right)
        );
    }
    let imported = ran_confined(
        &python,
        bin,
        dir,
        &[
            "-I".as_ref(),
            "-c".as_ref(),
            "import vilago_check; print(vilago_check.N)".as_ref(),
        ],
        &[],
        within,
    )
    .context("the venv's Python, importing what uv installed")?;
    let printed = String::from_utf8_lossy(&imported.stdout);
    if !imported.status.success() || printed.trim() != "42" {
        anyhow::bail!(
            "the venv uv made doesn't import what it installed ({}): {}",
            imported.status,
            said(&imported)
        );
    }
    Ok(())
}

/// **One command of a check, confined as `granted`'s check is**, with
/// `env` beside the check's own: what it ran to, whatever its status.
fn ran_confined(
    bin: &Path,
    granted: &Path,
    dir: &Path,
    args: &[&std::ffi::OsStr],
    env: &[(&str, std::ffi::OsString)],
    within: std::time::Duration,
) -> anyhow::Result<vilago_core::child::Ran> {
    let mut cmd = std::process::Command::new(bin);
    cmd.args(args)
        .env_clear()
        .env("HOME", dir.join("home"))
        .env("TMPDIR", check_tmp(dir)?)
        .env("PATH", "/usr/bin:/bin")
        .envs(env.iter().cloned())
        .current_dir(dir);
    check_sandbox(granted, dir)?.confine(&mut cmd);
    vilago_core::child::run(cmd, None, Some(within), Some(CHECK_OUTPUT_MAX))?.complete()
}

/// The wheel uv's check installs ([`check_wheel`]).
const CHECK_WHEEL: &str = "vilago_check-1.0-py3-none-any.whl";

/// **A wheel of one module, `vilago_check`, whose `N` is 42** (#2045): its
/// `METADATA`, `WHEEL` and `RECORD` as a wheel has them, in a zip whose
/// entries are stored, not compressed -- which every zip reader takes.
fn check_wheel() -> Vec<u8> {
    use base64::Engine as _;
    use sha2::Digest as _;
    let info = "vilago_check-1.0.dist-info";
    let mut files: Vec<(String, Vec<u8>)> = vec![
        ("vilago_check/__init__.py".into(), b"N = 42\n".to_vec()),
        (
            format!("{info}/METADATA"),
            b"Metadata-Version: 2.1\nName: vilago-check\nVersion: 1.0\n".to_vec(),
        ),
        (
            format!("{info}/WHEEL"),
            b"Wheel-Version: 1.0\nGenerator: vilago\nRoot-Is-Purelib: true\nTag: py3-none-any\n"
                .to_vec(),
        ),
    ];
    let mut record = String::new();
    for (name, body) in &files {
        let h = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(body));
        record.push_str(&format!("{name},sha256={h},{}\n", body.len()));
    }
    record.push_str(&format!("{info}/RECORD,,\n"));
    files.push((format!("{info}/RECORD"), record.into_bytes()));
    stored_zip(&files)
}

/// **A zip of `files`, stored**: each entry's local header and bytes, then
/// the central directory and its end, dated 1980-01-01 as zips begin.
fn stored_zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    fn crc32(b: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &x in b {
            c ^= u32::from(x);
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    (c >> 1) ^ 0xedb8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, body) in files {
        let at = out.len() as u32;
        let (crc, len, n) = (crc32(body), body.len() as u32, name.len() as u16);
        // version 20, no flags, stored, 00:00 on 1980-01-01.
        let common = |v: &mut Vec<u8>| {
            for h in [20u16, 0, 0, 0, 0x21] {
                v.extend(h.to_le_bytes());
            }
            for w in [crc, len, len] {
                v.extend(w.to_le_bytes());
            }
            v.extend(n.to_le_bytes());
            v.extend(0u16.to_le_bytes());
        };
        out.extend(0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend(name.as_bytes());
        out.extend(body);
        central.extend(0x0201_4b50u32.to_le_bytes());
        central.extend(20u16.to_le_bytes());
        common(&mut central);
        // No comment, disk 0, no attributes, then where its header is.
        for h in [0u16, 0, 0] {
            central.extend(h.to_le_bytes());
        }
        central.extend(0u32.to_le_bytes());
        central.extend(at.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let (cd_at, cd_len, count) = (out.len() as u32, central.len() as u32, files.len() as u16);
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    for h in [0u16, 0, count, count] {
        out.extend(h.to_le_bytes());
    }
    out.extend(cd_len.to_le_bytes());
    out.extend(cd_at.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

/// **ffmpeg encodes a second of silence** (#2025), to a file in the check's
/// folder, from its own generator, which has at least a second's worth.
/// MEASURED offline on BtbN's autobuild-2026-11-24-12-41: 16,078 bytes, at
/// once.
fn ffmpeg_encodes_a_second(
    bin: &Path,
    dir: &Path,
    within: std::time::Duration,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let out = dir.join("silence.wav");
    let mut cmd = std::process::Command::new(bin);
    cmd.args([
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
    ])
    .args(["-i", "anullsrc=r=8000:cl=mono", "-t", "1", "-y"])
    .arg(&out)
    .env_clear()
    .env("HOME", dir.join("home"))
    .env("TMPDIR", check_tmp(dir)?)
    .env("PATH", "/usr/bin:/bin")
    .current_dir(dir);
    check_sandbox(bin, dir)?.confine(&mut cmd);
    let ran = vilago_core::child::run(cmd, None, Some(within), Some(CHECK_OUTPUT_MAX))?
        .complete()
        .context("ffmpeg, encoding a second of silence")?;
    if !ran.status.success() {
        anyhow::bail!(
            "ffmpeg couldn't encode a second of silence ({}): {}",
            ran.status,
            said(&ran)
        );
    }
    let len = std::fs::metadata(&out).map_or(0, |m| m.len());
    if len < SILENCE_AT_LEAST {
        anyhow::bail!("ffmpeg encoded a second of silence in {len} bytes, less than one");
    }
    Ok(())
}

/// A second of 8 kHz mono, 16-bit: 16,000 bytes, and its header.
const SILENCE_AT_LEAST: u64 = 16_000;

/// **A new mxr, as mail runs it** (#2025), in its check's folder:
/// [`vilago_integrations::mail_read::check_new_mxr`], confined as every
/// check is.
fn mxr_check(bin: &Path, dir: &Path) -> anyhow::Result<()> {
    let sandbox = check_sandbox(bin, dir)?;
    crate::mail_read::check_new_mxr(bin, dir, &sandbox)
}

/// **Why a claude the judge's check refuses isn't refused here**, or `None`
/// where it is (deploy's review of #1314, H2): only where the judge resolves
/// to Claude Code -- the one `[supersede]` names, or its default by
/// connection (step 8) -- whose every verdict it would fail, is it
/// refused. Elsewhere refusing it would hold back a version every turn can
/// use -- or, with no claude installed yet, keep Claude Code out altogether
/// -- for a judge nobody has, and tell the person about a judge they can't
/// act on; so there the check is run and its failure only logged, with this
/// reason. A config that doesn't load says so (the review's c), and nothing
/// of it: its error can quote a line of it.
fn no_claude_judge(home: &Path) -> Option<String> {
    let Ok(cfg) = crate::providers::load_config(home) else {
        return Some("config.toml didn't load, so no judge is known to be on".into());
    };
    match crate::judge::judge_for(home, &cfg) {
        Ok(crate::judge::Judge::ClaudeCode { .. }) => None,
        Ok(_) => Some("the supersession judge here isn't Claude Code".into()),
        Err(crate::judge::Off(why)) => Some(format!("supersession is off here ({why})")),
    }
}

/// agent-browser's binary, whatever mise calls the tool.
const AGENT_BROWSER: &str = "agent-browser";

/// **Whether agent-browser drives the harness's Chrome here**: in the
/// container, where the shims send it there (`cli::write_shims_for`). On a
/// host it starts a Chrome of its own, with whatever arguments it likes.
fn drives_the_harnesss_chrome() -> bool {
    #[cfg(test)]
    if let Some(on) = tests::DRIVES_THE_HARNESSS_CHROME.with(std::cell::Cell::get) {
        return on;
    }
    crate::reauth::Isolation::here() == crate::reauth::Isolation::Container
}

/// **The stand-in Chrome a check's agent-browser starts**: it keeps what
/// it's given, NUL-separated, one file per start, and exits, as a Chrome
/// that couldn't start does.
const STAND_IN_CHROME: &str = "#!/bin/sh\n\
    # vilago's tool update (#2007): what agent-browser starts Chrome with, kept.\n\
    printf '%s\\0' \"$@\" > \"$(dirname \"$0\")/argv.$$\"\n\
    echo 'not a browser: the tool update reads what it was given' >&2\n\
    exit 1\n";

/// **What agent-browser starts Chrome with, as the harness's Chrome takes
/// it** (#2007). agent-browser 0.44.0 passed Chrome a flag the harness
/// refuses (`--disable-renderer-backgrounding`), and the nightly update let
/// it through, its binary being found: no browser started on base for a
/// morning. So a new one is run as a turn runs it -- `open`, with the shims'
/// empty config and nothing else of the harness's -- against a stand-in
/// `chrome` ([`STAND_IN_CHROME`]), and each start's arguments are read as
/// `vilago chrome` reads them (`vilago_browser::args::read`). One the
/// harness refuses fails, and so does one with a setting that moves Chrome's
/// traffic, whose Chrome couldn't take a website login
/// (`args::moves_traffic`): 0.44.0's new `WebMCP` feature was one, till the
/// harness knew it.
///
/// MEASURED with agent-browser 0.43.0 and 0.44.0 on build, 2026-11-25: `open
/// about:blank` fails rc 1 in 1.3 s, having started the stand-in three
/// times with the same arguments, and leaves its daemon running in a session
/// of its own, which `close` ends at once, as an idle timeout does
/// ([`end_left_daemon`]).
///
/// **What it can't catch:** a DevTools call the relay refuses
/// (`vilago_browser::filter::ALLOWED`) is made only to a Chrome that
/// answers.
fn agent_browser_starts_the_harnesss_chrome(
    bin: &Path,
    dir: &Path,
    within: std::time::Duration,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    // Short names: the daemon's socket is `s/default.sock`, and a socket's
    // path is at most 107 bytes.
    for sub in ["s", "t"] {
        std::fs::create_dir(dir.join(sub)).with_context(|| format!("making {}", dir.display()))?;
    }
    let chrome = dir.join("chrome");
    vilago_core::atomic::replace(&chrome, STAND_IN_CHROME.as_bytes(), Some(0o755))?;
    let config = dir.join("agent-browser.json");
    vilago_core::atomic::replace(&config, b"{}\n", Some(0o644))?;
    let sandbox = check_sandbox(bin, dir)?;
    let run = |args: &[&str], within: std::time::Duration| {
        let mut cmd = std::process::Command::new(bin);
        cmd.args(args)
            .env_clear()
            .env("HOME", dir.join("home"))
            .env("TMPDIR", dir.join("t"))
            .env("PATH", "/usr/bin:/bin")
            .env("AGENT_BROWSER_SOCKET_DIR", dir.join("s"))
            .env("AGENT_BROWSER_EXECUTABLE_PATH", &chrome)
            .env("AGENT_BROWSER_CONFIG", &config)
            // Its daemon ends by itself too, should `close` not reach it.
            .env("AGENT_BROWSER_IDLE_TIMEOUT_MS", "10000")
            .current_dir(dir.join("home"));
        // Its daemon too: what it starts is in the same sandbox (#2013).
        sandbox.confine(&mut cmd);
        vilago_core::child::run(cmd, None, Some(within), Some(CHECK_OUTPUT_MAX))
    };
    let opened = run(&["open", "about:blank"], within);
    // **Its daemon ended**, whatever came of it.
    let _ = run(&["close"], std::time::Duration::from_secs(10));
    end_left_daemon(&dir.join("s"));
    let opened = opened.context("`agent-browser open` didn't start")?;
    if opened.timed_out {
        anyhow::bail!(
            "`agent-browser open` didn't finish in {} s",
            within.as_secs()
        );
    }
    let mut starts: Vec<PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("argv."))
        })
        .collect();
    starts.sort();
    if starts.is_empty() {
        anyhow::bail!(
            "`agent-browser open` didn't start Chrome: {}",
            said(&opened)
        );
    }
    for start in starts {
        let given: Vec<String> = std::fs::read(&start)?
            .split(|b| *b == 0)
            .filter(|a| !a.is_empty())
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        let read = vilago_browser::args::read(&given).map_err(|e| {
            anyhow::anyhow!("the harness's Chrome wouldn't start as it starts it: {e:#}")
        })?;
        if let Some(what) = vilago_browser::args::moves_traffic(&read.pass) {
            anyhow::bail!(
                "the Chrome it starts couldn't take a website login, as it's given {what}"
            );
        }
    }
    Ok(())
}

/// **A check's agent-browser daemon, ended if `close` left it**: the one
/// whose pid its own socket folder `sock` keeps, killed only while its
/// environment still names that folder, so a pid used again since is never
/// touched. A moment first, for `close` to land.
fn end_left_daemon(sock: &Path) {
    let Some(pid) = std::fs::read_to_string(sock.join("default.pid"))
        .ok()
        .and_then(|p| p.trim().parse::<i32>().ok())
        .filter(|p| *p > 1)
    else {
        return;
    };
    let mark = format!("AGENT_BROWSER_SOCKET_DIR={}", sock.display());
    let ours = || {
        std::fs::read(format!("/proc/{pid}/environ"))
            .is_ok_and(|e| e.split(|b| *b == 0).any(|v| v == mark.as_bytes()))
    };
    for _ in 0..20 {
        if !ours() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    eprintln!("vilago: tool update: agent-browser's daemon outlived `close`, so it's killed");
    // SAFETY: a signal to a pid, nothing shared.
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
}

/// **What a new version's check may reach** (#2013; j2's review of
/// #2011). Each check runs a release nothing has used yet, which a turn
/// only ever runs inside its agent's sandbox, so it's confined as a turn's
/// CLI is, and tighter:
/// - read: its binary's own folders, as a turn's grant
///   (`cli_kind::agent_bin_grants`), and the system's
///   (`vilago_tools::SYSTEM_DIRS`, and `/bin` and `/lib` where they're
///   folders of their own);
/// - write: its check folder `dir` alone, granted as itself, never through
///   a link, and `/dev/null`;
/// - its own `/proc`, never another process's;
/// - **no network.** Every check was measured without one: codex's and
///   claude's in containers with none, the judge's with `unshare -rn`, and
///   agent-browser's against a stand-in Chrome. Landlock refuses every TCP
///   port, and the socket filter every socket but a unix one.
///
/// So not `secrets/`, the kept logins, nor any agent's folder: before,
/// each ran as the harness itself, and a bad release got more from the
/// night's check than from any turn. **With no Landlock it doesn't build**,
/// and the check fails, as a turn would.
fn check_sandbox(bin: &Path, dir: &Path) -> anyhow::Result<vilago_sandbox::BuiltSandbox> {
    use anyhow::Context as _;
    let mut sb = vilago_sandbox::Sandbox::new().own_proc().rw_dir_exact(dir);
    for d in crate::cli_kind::agent_bin_grants(bin)? {
        sb = sb.ro(d);
    }
    for d in vilago_tools::SYSTEM_DIRS {
        if Path::new(d).exists() {
            sb = sb.ro(d);
        }
    }
    // With merged `/usr` they are links into it, granted already.
    for d in ["/bin", "/lib"] {
        if std::fs::symlink_metadata(d).is_ok_and(|m| m.is_dir()) {
            sb = sb.ro(d);
        }
    }
    if Path::new("/dev/null").exists() {
        sb = sb.rw("/dev/null");
    }
    #[cfg(test)]
    if let Some(w) = tests::WITNESS.with(|w| w.borrow().clone()) {
        sb = sb.rw(w);
    }
    sb.build().context("confining the check")
}

/// **A check's own temp folder**, in its folder, made if it isn't there:
/// its `TMPDIR`, as a turn has one of its own. MEASURED with Claude Code
/// 2.1.331, confined: with none, it made `/tmp/claude-1000`, refused, and
/// failed ("EACCES: permission denied, mkdir").
fn check_tmp(dir: &Path) -> anyhow::Result<PathBuf> {
    use anyhow::Context as _;
    let t = dir.join("tmp");
    std::fs::create_dir_all(&t).with_context(|| format!("making {}", t.display()))?;
    Ok(t)
}

/// How long a new version has to answer each check.
const CHECK_WITHIN: std::time::Duration = std::time::Duration::from_secs(60);

/// The most of a check's output that is read.
const CHECK_OUTPUT_MAX: usize = 64 * 1024;

/// **The most of a model catalog or a rendered prompt that is read** (#1928):
/// MEASURED on codex 0.171.0, `debug models` answers 920 KB and a narrowed
/// turn's render about 65 KB, past [`CHECK_OUTPUT_MAX`].
const RENDER_OUTPUT_MAX: usize = 16 << 20;

/// **A check's own folder, under the install's home**, removed when the
/// check is done, whatever it came to -- a hang killed at its deadline
/// included: claude writes its config dir as it starts.
struct CheckDir(PathBuf);

impl CheckDir {
    fn new(home: &Path, tool: &str) -> anyhow::Result<CheckDir> {
        use anyhow::Context as _;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = home
            .join(CHECK_DIRS)
            .join(format!("{tool}-{}-{nanos}", std::process::id()));
        let parent = home.join(CHECK_DIRS);
        std::fs::create_dir_all(&parent).with_context(|| format!("making {}", parent.display()))?;
        // Its own leaf, new: one already there is another check's, and isn't
        // taken (deploy's review of #1233, N4).
        std::fs::create_dir(&dir).with_context(|| format!("making {}", dir.display()))?;
        let made = CheckDir(dir);
        for sub in ["home", "config"] {
            std::fs::create_dir(made.0.join(sub))
                .with_context(|| format!("making {}", made.0.display()))?;
        }
        Ok(made)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for CheckDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!(
                "vilago: tool update: could not remove {}: {e}",
                self.0.display()
            );
        }
    }
}

/// Where the checks' folders go in the install's home.
const CHECK_DIRS: &str = ".tool-check";

/// **Every check folder, gone, at the harness's boot** (deploy's review of
/// #1233, N4): one a previous run left when it ended mid-check -- killed, or
/// its machine stopped -- which its `Drop` never removed. No check of this
/// run has begun yet.
pub(crate) fn sweep_check_dirs(home: &Path) {
    let _ = std::fs::remove_dir_all(home.join(CHECK_DIRS));
}

/// What a check's run said, its first lines, for the failure's line.
fn said(ran: &vilago_core::child::Ran) -> String {
    let text = String::from_utf8_lossy(if ran.stderr.is_empty() {
        &ran.stdout
    } else {
        &ran.stderr
    })
    .into_owned();
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(3)
        .collect();
    lines.join(" ")
}

/// **What a turn passes codex, read back by the new codex** (#1215).
/// MEASURED on codex 0.164.0 and 0.162.1, 2026-10-24, in a container with no
/// network and an empty `CODEX_HOME`:
/// - `codex <a turn's -c pairs> mcp list --json` answers in under 20 ms,
///   starts no server, and lists vilago with its command, args and
///   `tool_timeout_sec` as passed;
/// - a value of the wrong type fails at load, rc 1 ("invalid type: string
///   \"abc\", expected f64 / in `mcp_servers.vilago.tool_timeout_sec`");
/// - a renamed key under `mcp_servers.vilago` is ignored, rc 0, but that field
///   is then listed null, so the values are compared.
///
/// **What it can't catch:** a renamed top-level key
/// (`cli_auth_credentials_store`, `project_doc_max_bytes`) is ignored and
/// listed nowhere. A wrong type for one still fails at load. **From 0.177.1 it
/// can** (#2187, MEASURED 2026-12-12): an unknown key passed with `-c` fails at
/// load, rc 1 ("unknown configuration field `model_auto_compact_token_limt`
/// for -c/--config"), and so does `model_auto_compact_token_limit` with a
/// float or a string ("expected i64"). So a codex that stops taking the
/// auto-compact pair fails here.
fn codex_takes_a_turns_config(
    bin: &Path,
    dir: &Path,
    within: std::time::Duration,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    // Never started: `mcp list` starts no server (measured).
    let bridge = dir.join("vilago");
    let sock = dir.join("pointer");
    let mut cmd = std::process::Command::new(bin);
    cmd.args(crate::codex::config_pairs(
        &bridge,
        &sock,
        crate::codex::compact_at(None),
    ))
    .args(["mcp", "list", "--json"])
    .env_clear()
    .env("CODEX_HOME", dir.join("config"))
    .env("HOME", dir.join("home"))
    .env("PATH", "/usr/bin:/bin")
    .current_dir(dir);
    check_sandbox(bin, dir)?.confine(&mut cmd);
    let ran = vilago_core::child::run(cmd, None, Some(within), Some(CHECK_OUTPUT_MAX))?
        .complete()
        .context("`codex mcp list`")?;
    if !ran.status.success() {
        anyhow::bail!(
            "`codex mcp list` refused what a turn passes it: {}",
            said(&ran)
        );
    }
    // From its first `[`: a line before the JSON -- a notice, a warning --
    // isn't a new version's failure (deploy's review of #1233, N2).
    let text = String::from_utf8_lossy(&ran.stdout);
    let json = text.find('[').map_or("", |at| &text[at..]);
    let listed: serde_json::Value =
        serde_json::from_str(json).context("`codex mcp list --json` didn't answer JSON")?;
    let server = listed
        .as_array()
        .and_then(|all| all.iter().find(|s| s["name"] == "vilago"))
        .context("`codex mcp list` doesn't list the vilago server a turn configures")?;
    let wanted = [
        (
            "command",
            &server["transport"]["command"],
            serde_json::json!(bridge.to_string_lossy()),
        ),
        (
            "args",
            &server["transport"]["args"],
            serde_json::json!(vilago_mcp::bridge_argv(&sock)),
        ),
    ];
    for (field, got, want) in wanted {
        if *got != want {
            anyhow::bail!(
                "codex reads the vilago server's {field} as {got}, where a turn passes {want}"
            );
        }
    }
    // As a number: codex may list 420 or 420.0 (deploy's review of #1233, N1).
    let want = crate::turn_spawned::TOOL_CALL_WAIT.as_secs() as f64;
    let got = &server["tool_timeout_sec"];
    if got.as_f64() != Some(want) {
        anyhow::bail!(
            "codex reads the vilago server's tool_timeout_sec as {got}, where a turn passes {want}"
        );
    }
    codex_takes_a_turns_exec_flags(bin, dir, within)
}

/// The thread a check names for `exec resume`'s flags: never run.
const CHECK_THREAD: &str = "0199a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";

/// **A turn's `exec` and `exec resume` flags, read by the new codex** (#1233's
/// review, H2), with `--help` last. MEASURED on codex 0.164.0, 2026-10-25, in
/// a container with no network, an empty `CODEX_HOME` and stdin closed: a
/// turn's flags and `--help` answer rc 0 in under 20 ms, and run nothing; an
/// unknown or renamed flag before `--help` fails, rc 2 ("error: unexpected
/// argument '…' found"), `exec resume`'s too. Then `codex features list`
/// must still list each feature a turn's `--disable` names: an unknown
/// `--disable` feature is taken with `--help`, rc 0. Then a narrowed turn's
/// tools, rendered: [`codex_offers_a_narrowed_turn_no_agent`].
///
/// **What it can't catch:** a flag's value (a model's name, `-o`'s file, an
/// image) isn't read before a run.
fn codex_takes_a_turns_exec_flags(
    bin: &Path,
    dir: &Path,
    within: std::time::Duration,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let run = |args: Vec<String>, what: &str| -> anyhow::Result<vilago_core::child::Ran> {
        let mut cmd = std::process::Command::new(bin);
        cmd.args(args)
            .env_clear()
            .env("CODEX_HOME", dir.join("config"))
            .env("HOME", dir.join("home"))
            .env("PATH", "/usr/bin:/bin")
            .current_dir(dir);
        check_sandbox(bin, dir)?.confine(&mut cmd);
        vilago_core::child::run(cmd, None, Some(within), Some(CHECK_OUTPUT_MAX))?
            .complete()
            .with_context(|| format!("`codex {what}`"))
    };
    let (bridge, sock, last) = (
        dir.join("vilago"),
        dir.join("pointer"),
        dir.join("last.txt"),
    );
    // A narrowed phase's: every flag a turn can pass.
    let effort = vilago_core::Effort::new("high");
    for (handle, what) in [(None, "exec"), (Some(CHECK_THREAD), "exec resume")] {
        let mut args = crate::codex::exec_argv(
            handle,
            false,
            &last,
            &bridge,
            &sock,
            crate::codex::compact_at(None),
            Some("gpt-5"),
            Some(""),
            Some(&effort),
            &[dir.join("picture.png")],
        );
        args.push("--help".into());
        let ran = run(args, what)?;
        if !ran.status.success() {
            anyhow::bail!(
                "`codex {what}` refused what a turn passes it: {}",
                said(&ran)
            );
        }
    }
    let ran = run(vec!["features".into(), "list".into()], "features list")?;
    if !ran.status.success() {
        anyhow::bail!("`codex features list` failed: {}", said(&ran));
    }
    let listed = String::from_utf8_lossy(&ran.stdout);
    // Each `--disable`'s feature: the `-c` pair beside them isn't one
    // (#1928).
    let disabled = crate::turn_spawned::Cli::Codex.builtin_tools_args(Some(""));
    for feature in disabled
        .windows(2)
        .filter(|w| w[0] == "--disable")
        .map(|w| &w[1])
    {
        if !listed
            .lines()
            .any(|l| l.split_whitespace().next() == Some(feature.as_str()))
        {
            anyhow::bail!("codex no longer has the feature `{feature}` a turn disables");
        }
    }
    codex_offers_a_narrowed_turn_no_agent(bin, dir, within)
}

/// **A narrowed turn is offered no sub-agent** (#1928): what the model of a
/// turn that takes codex's shell away (`Cli::builtin_tools_args`) would be
/// offered, rendered by `codex debug prompt-input`, which calls no model, and
/// refused if it holds `spawn_agent` or any tool in a sub-agents' namespace
/// ([`AGENT_NAMESPACES`]). MEASURED on codex 0.171.0, 2026-11-23:
/// `--disable multi_agent` alone left `collaboration.spawn_agent` offered to
/// every model whose catalog entry names sub-agents v2, and an
/// `agents.enabled` codex no longer read would be ignored, not refused. With
/// no network and an empty `CODEX_HOME`, a render answers rc 0 in about 5 s
/// and lists the tools in an `additional_tools` item.
///
/// **One model of each sub-agent version its catalog names** (`codex debug
/// models`' `multi_agent_version`, absent counted as one), since codex picks
/// the tools by that version (`Config::multi_agent_version_for_model`, read).
/// **A render that lists no tools refuses too**, as what it would be offered
/// couldn't be seen -- except for a model that names no version, which gets
/// sub-agents only from the `multi_agent` feature a turn disables (read):
/// MEASURED on 0.171.0, such a model (`gpt-5.5`) is sent its tools beside
/// the input, not in it, so its render lists none. One render, at least,
/// must list them.
fn codex_offers_a_narrowed_turn_no_agent(
    bin: &Path,
    dir: &Path,
    within: std::time::Duration,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let run = |args: Vec<String>, what: &str| -> anyhow::Result<vilago_core::child::Ran> {
        let mut cmd = std::process::Command::new(bin);
        cmd.args(args)
            .env_clear()
            .env("CODEX_HOME", dir.join("config"))
            .env("HOME", dir.join("home"))
            .env("PATH", "/usr/bin:/bin")
            .current_dir(dir);
        check_sandbox(bin, dir)?.confine(&mut cmd);
        vilago_core::child::run(cmd, None, Some(within), Some(RENDER_OUTPUT_MAX))?
            .complete()
            .with_context(|| format!("`codex {what}`"))
    };
    // From its first `{` or `[`: a line before the JSON isn't a failure.
    let json_in =
        |ran: &vilago_core::child::Ran, what: &str| -> anyhow::Result<serde_json::Value> {
            let text = String::from_utf8_lossy(&ran.stdout);
            let at = text.find(['{', '[']).unwrap_or(text.len());
            serde_json::from_str(&text[at..])
                .with_context(|| format!("`codex {what}` didn't answer JSON"))
        };
    let ran = run(vec!["debug".into(), "models".into()], "debug models")?;
    if !ran.status.success() {
        anyhow::bail!("`codex debug models` failed: {}", said(&ran));
    }
    let listed = json_in(&ran, "debug models")?;
    let mut picked: Vec<(serde_json::Value, String)> = Vec::new();
    for m in listed["models"].as_array().into_iter().flatten() {
        let (Some(slug), version) = (m["slug"].as_str(), &m["multi_agent_version"]) else {
            continue;
        };
        if !picked.iter().any(|(v, _)| v == version) {
            picked.push((version.clone(), slug.to_string()));
        }
    }
    if picked.is_empty() {
        anyhow::bail!("`codex debug models` lists no model to render a narrowed turn with");
    }
    let mut seen = false;
    for (version, slug) in picked {
        let mut args: Vec<String> = vec!["debug".into(), "prompt-input".into()];
        args.extend(crate::turn_spawned::Cli::Codex.builtin_tools_args(Some("")));
        args.extend([
            "-c".into(),
            format!("model={}", crate::codex::toml_string(&slug)),
        ]);
        let what = "debug prompt-input";
        let ran = run(args, what)?;
        if !ran.status.success() {
            anyhow::bail!(
                "`codex debug prompt-input` failed for {slug}, so what a narrowed turn is \
                 offered couldn't be seen: {}",
                said(&ran)
            );
        }
        let mut tools = Vec::new();
        tool_names(&json_in(&ran, what)?, None, &mut tools);
        if tools.is_empty() && version.is_null() {
            continue;
        }
        seen = true;
        if tools.is_empty() {
            anyhow::bail!(
                "`codex debug prompt-input` lists no tools for {slug}, so whether a narrowed \
                 turn is offered a sub-agent couldn't be seen"
            );
        }
        // **Any tool of a sub-agent's set** (#1928): one renamed, or the
        // rest of the set offered alone, is a sub-agent's still.
        if let Some(t) = tools.iter().find(|t| {
            t.name == "spawn_agent"
                || t.namespace
                    .as_deref()
                    .is_some_and(|ns| AGENT_NAMESPACES.contains(&ns))
        }) {
            let within = t
                .namespace
                .as_deref()
                .map_or_else(String::new, |ns| format!(" (in `{ns}`)"));
            anyhow::bail!(
                "codex offers a narrowed turn on {slug} `{}`{within}, a sub-agent's tool, which \
                 a turn without a shell mustn't have",
                t.name
            );
        }
    }
    if !seen {
        anyhow::bail!(
            "`codex debug prompt-input` lists no tools for any model, so whether a narrowed \
             turn is offered a sub-agent couldn't be seen"
        );
    }
    Ok(())
}

/// **The namespaces codex puts sub-agents' tools in** (#1928), read in its
/// source at `rust-v0.171.0`: v2's, `collaboration` by default
/// (`DEFAULT_MULTI_AGENT_V2_TOOL_NAMESPACE`), and v1's, `multi_agent_v1`
/// (`MULTI_AGENT_V1_NAMESPACE`). MEASURED on 0.171.0: the v2 set a narrowed
/// turn was offered was `collaboration`'s `spawn_agent`, `send_message`,
/// `followup_task`, `wait_agent`, `list_agents` and `interrupt_agent`.
const AGENT_NAMESPACES: &[&str] = &["collaboration", "multi_agent_v1"];

/// **A tool in a rendered prompt** (#1928): its name, and the namespace it
/// is in, if any.
struct Offered {
    namespace: Option<String>,
    name: String,
}

/// **Every tool in a rendered prompt** (#1928): each `function` or `custom`
/// tool, wherever it is -- in a namespace, or an item of its own -- with
/// the namespace it's in: the one around it (`ns`), or its own `namespace`.
fn tool_names(v: &serde_json::Value, ns: Option<&str>, into: &mut Vec<Offered>) {
    match v {
        serde_json::Value::Object(o) => {
            let kind = o.get("type").and_then(|t| t.as_str());
            let name = o.get("name").and_then(|n| n.as_str());
            if let (Some("function" | "custom"), Some(n)) = (kind, name) {
                into.push(Offered {
                    namespace: o
                        .get("namespace")
                        .and_then(|n| n.as_str())
                        .or(ns)
                        .map(str::to_string),
                    name: n.to_string(),
                });
            }
            // A namespace's tools are in it.
            let within = match (kind, name) {
                (Some("namespace"), Some(n)) => Some(n),
                _ => ns,
            };
            for x in o.values() {
                tool_names(x, within, into);
            }
        }
        serde_json::Value::Array(a) => {
            for x in a {
                tool_names(x, ns, into);
            }
        }
        _ => {}
    }
}

/// The session a check names: none is kept, in a config dir of its own.
const CHECK_SESSION: &str = "0f1e2d3c-4b5a-4978-8a1b-2c3d4e5f6a7b";

/// A model a check names: its name isn't read before a first message.
const CHECK_MODEL: &str = "sonnet";

/// **Every native tool a phase passes claude** (`Phase::native_tools_with`):
/// the web's and the files'.
const CHECK_TOOLS: &str = "WebSearch,WebFetch,Read,Write,Edit,Glob,Grep";

/// **What a turn passes claude, run by the new claude** (#1215). MEASURED on
/// Claude Code 2.1.296, 2026-10-24, in a container with no network, an empty
/// config dir and stdin closed:
/// - a turn's own argv exits 0 in under 300 ms -- its stream-json input ends
///   before any message -- and starts no MCP server;
/// - an unknown or renamed flag fails, rc 1 ("error: unknown option '…'"),
///   and so do a value a flag doesn't take ("argument 'nonsense' is invalid.
///   Allowed choices are …") and a missing `--verbose`;
/// - a bad `--effort` only warns, rc 0 ("Warning: Unknown --effort value"),
///   so a warning fails this too;
/// - `--help` doesn't list `--append-system-prompt-file`, which a turn
///   passes, so the flags are run rather than looked up.
///
/// And with every flag a turn can pass (#1233's review, H1): `--plugin-dir`
/// with a plugin as `skills::seed` writes it, `--model`, and `--tools` with
/// the phases' every native tool. MEASURED on 2.1.296, 2026-10-25, as above:
/// a renamed `--plugin-dir` or `--model` fails, rc 1.
///
/// **What it can't catch:** values aren't read before a first message -- a
/// plugin's contents, a model's name, a tool's name -- nor the vilago
/// server's entry, so a change to its fields passes (codex's check catches
/// one). `--resume` can't be checked: with no such session it fails, rc 1
/// ("No conversation found"). And the environment a turn sets --
/// `CLAUDE_CONFIG_DIR`, `DISABLE_AUTOUPDATER`,
/// `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS`, `CLAUDE_CODE_DISABLE_AUTO_MEMORY`,
/// `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS`, `BASH_MAX_TIMEOUT_MS` -- can't be
/// checked offline: any program ignores a variable it doesn't know. **The
/// last two carry #1302's fix**: a claude that renamed either would let work
/// outlive its turn again, or cut a command at 10 minutes, and pass this
/// check. What would show it is the harness's own log: `printed with no turn
/// waiting` and `dropped ... between turns` lines (`claude_code::Live`).
/// **Nor does it see `--settings`'s `autoCompactEnabled`** (#2185): a claude
/// that stopped reading it would pass, and a session would compact only by the
/// CLI's own default again. `claude_code::SETTINGS` says how it was measured.
fn claude_takes_a_turns_flags(
    bin: &Path,
    dir: &Path,
    within: std::time::Duration,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let sys = dir.join("system.txt");
    std::fs::write(&sys, "").context("writing the check's system prompt")?;
    let mcp = dir.join("mcp.json");
    // A turn's own server entry, its command one that does nothing.
    let entry = vilago_mcp::mcp_config(Path::new("/bin/true"), &dir.join("pointer"));
    std::fs::write(&mcp, entry.to_string()).context("writing the check's MCP config")?;
    let plugin = dir.join("plugin");
    vilago_core::skills::seed(&plugin, vilago_core::skills::SKILLS)
        .context("seeding the check's plugin")?;
    let argv = crate::claude_code::claude_argv(
        CHECK_SESSION,
        false,
        false,
        &sys,
        &mcp,
        Some(&plugin),
        Some(CHECK_MODEL),
        Some(CHECK_TOOLS),
        Some(&vilago_core::Effort::new("high")),
    );
    let mut cmd = std::process::Command::new(bin);
    cmd.args(argv)
        .env_clear()
        .env("CLAUDE_CONFIG_DIR", dir.join("config"))
        .env("HOME", dir.join("home"))
        .env("TMPDIR", check_tmp(dir)?)
        .env("PATH", "/usr/bin:/bin")
        // Nothing phoned home, and no update of its own -- and since #2013
        // no network to do either on.
        .env("DISABLE_AUTOUPDATER", "1")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .current_dir(dir);
    check_sandbox(bin, dir)?.confine(&mut cmd);
    let ran = vilago_core::child::run(cmd, None, Some(within), Some(CHECK_OUTPUT_MAX))?
        .complete()
        .context("claude, run with a turn's flags")?;
    if !ran.status.success() {
        anyhow::bail!("claude refused what a turn passes it: {}", said(&ran));
    }
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
    if out.contains("Warning: Unknown") {
        anyhow::bail!("claude warned at what a turn passes it: {}", said(&ran));
    }
    Ok(())
}

/// **What the supersession judge passes claude, run by the new claude**
/// (deploy's review of #1312, N6): the judge's own `judge_cli`, in a folder
/// of the check's with no login, a text on stdin. MEASURED on Claude Code
/// 2.1.292, 2026-10-29, on home, with an empty config folder, both with the
/// network and without it (`unshare -rn`):
/// - the judge's argv exits 1 in under 400 ms, printing the judge's envelope
///   with `"is_error":true`, "Not logged in · Please run /login", and
///   `duration_api_ms` 0: nothing was sent;
/// - a renamed `--no-session-persistence` or `--system-prompt-file` fails
///   before that, rc 1 ("error: unknown option '…'"), and so do a value a flag
///   doesn't take and a system prompt file that isn't there.
///
/// So it passes when the judge's own reading of what it printed is an
/// envelope -- a `"type":"result"` object with a boolean `is_error`
/// (deploy's review of #1314, b) -- and nothing warned, as for a turn's: it
/// took every flag and answered as the judge reads it.
///
/// **What it can't catch:** the model's name, which isn't read before a
/// login is, nor anything about an answer once logged in.
///
/// **A login can still reach it** (the review's d): an empty
/// `--setting-sources` still loads managed settings, and a host whose
/// `/etc/claude-code/managed-settings.json` sets `env` or an `apiKeyHelper`
/// would send this check's "a check" and the judge's system prompt, a few
/// hundred tokens for each new version. That is logged when it happens: an
/// answer that isn't an error means a login was reachable.
pub(crate) fn claude_takes_the_judges_flags(
    bin: &Path,
    dir: &Path,
    within: std::time::Duration,
) -> anyhow::Result<()> {
    use anyhow::Context as _;
    let folder = dir.join("judge");
    std::fs::create_dir(&folder).context("making the judge's check folder")?;
    let sys = folder.join("judge-system.txt");
    std::fs::write(&sys, vilago_core::supersede::SYSTEM)
        .context("writing the judge's system prompt")?;
    let mut cmd = crate::judge::judge_cli(bin, &folder, &sys, CHECK_MODEL);
    // As the turn's check: nothing phoned home, and no update of its own.
    cmd.env("DISABLE_AUTOUPDATER", "1")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("TMPDIR", check_tmp(&folder)?);
    // Writing its own folder in `dir` alone, as each check (#2013); the boot
    // probe's `dir` is a judge's folder of its own.
    check_sandbox(bin, dir)?.confine(&mut cmd);
    let ran = vilago_core::child::run(cmd, Some(b"a check"), Some(within), Some(CHECK_OUTPUT_MAX))?
        .complete()
        .context("claude, run with the supersession judge's flags")?;
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
    if out.contains("Warning: Unknown") {
        return Err(anyhow::Error::new(JudgeFlagsRefused(format!(
            "claude warned at what the supersession judge passes it: {}",
            said(&ran)
        ))));
    }
    match crate::judge::answer_in(&ran.stdout, ran.stdout_len) {
        Ok(_) => {
            println!(
                "vilago: tool update: claude answered the supersession judge's check, so a \
                 login reached it though none was given (a managed setting?)"
            );
            Ok(())
        }
        Err(e) if e.what == crate::judge::ANSWERED_WITH_AN_ERROR => Ok(()),
        Err(_) => Err(anyhow::Error::new(JudgeFlagsRefused(format!(
            "claude refused what the supersession judge passes it: {}",
            said(&ran)
        )))),
    }
}

/// **A claude that ran and refused the judge's flags**, as against a check
/// that couldn't be made -- a folder, a spawn, a deadline -- which the boot
/// probe doesn't take for a refusal (deploy's review of #1317, N6).
#[derive(Debug)]
pub(crate) struct JudgeFlagsRefused(String);

impl std::fmt::Display for JudgeFlagsRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for JudgeFlagsRefused {}

/// **`<tool> --version` answers, by its deadline**, or its own equivalent
/// ([`version_flag`]). One that doesn't says what it said (#2025): mxr
/// 0.6.251's "version `GLIBC_2.43' not found" was the reason, MEASURED in
/// the image, 2026-11-25.
fn answers_version(bin: &Path, tool: &str, dir: &Path) -> anyhow::Result<()> {
    answers_version_within(bin, tool, dir, std::time::Duration::from_secs(60))
}

/// [`answers_version`], by `within`, through the shared child runner (E3 on
/// #1539): at the deadline the whole group is killed, not only its leader,
/// so a node it forked doesn't outlive it, and what it left running when it
/// exited is ended too.
fn answers_version_within(
    bin: &Path,
    tool: &str,
    dir: &Path,
    within: std::time::Duration,
) -> anyhow::Result<()> {
    let mut cmd = std::process::Command::new(bin);
    let flag = version_flag(tool);
    // **Confined, in its check's folder, with nothing of the harness's
    // environment** (#2013): it used to run as the harness itself.
    cmd.arg(flag)
        .env_clear()
        .env("HOME", dir.join("home"))
        .env("TMPDIR", check_tmp(dir)?)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(dir);
    check_sandbox(bin, dir)?.confine(&mut cmd);
    let ran = vilago_core::child::run(cmd, None, Some(within), Some(CHECK_OUTPUT_MAX))
        .map_err(|e| anyhow::anyhow!("it would not start: {e}"))?;
    if ran.timed_out {
        anyhow::bail!("`{tool} {flag}` did not finish in {} s", within.as_secs());
    }
    if !ran.status.success() {
        let what = said(&ran);
        if what.is_empty() {
            anyhow::bail!("`{tool} {flag}` failed ({})", ran.status);
        }
        anyhow::bail!("`{tool} {flag}` failed ({}): {what}", ran.status);
    }
    Ok(())
}

/// **How `bin` is asked its version** (#2025): `--version`, but for those
/// that take another. MEASURED in the image, 2026-11-25: BtbN's ffmpeg
/// prints its banner and exits 8 at `--version`, an option it doesn't know,
/// and answers `-version`; `go --version` is an error, and `go version` its
/// answer.
fn version_flag(bin: &str) -> &'static str {
    match bin {
        "ffmpeg" | "ffprobe" | "ffplay" => "-version",
        "go" => "version",
        _ => "--version",
    }
}

/// What [`tell`] says, as `agent`: **each failure on its own line**, with
/// its reason last. A reason can end in mise's quoted lines, so the harness's
/// words written after them -- the next tool that failed -- would read as
/// mise's.
fn failure_text(agent: &str, failures: &[String]) -> String {
    let each: String = failures.iter().map(|f| format!("\n- {f}")).collect();
    format!("[{agent}] Tonight's tool update could not update:{each}")
}

/// **A failure, to the install's first person**, in their one-to-one with
/// their first agent, marked `[agent]` as the harness's own lines are.
async fn tell(at: Here<'_>, failures: &[String]) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    if failures.is_empty() {
        return;
    }
    let Some(inst) = st
        .registry
        .humans
        .first()
        .and_then(|h| st.registry.first_agent_of(&h.id))
    else {
        return;
    };
    let text = failure_text(&inst.agent.0, failures);
    let Some(seat) = crate::rooms::seat_of(&st.registry, &inst.key()) else {
        eprintln!(
            "vilago: tool update: {} has no seat to say a failure in",
            inst.key()
        );
        return;
    };
    let Some(ctx) = accounts.get(&inst.account) else {
        return;
    };
    let sent = match crate::rooms::reach_conv(ctx, &st.registry, &seat).await {
        Ok(Some(chat)) => crate::dc::send_text(ctx, chat, text).await.map(|_| ()),
        Ok(None) => Err(anyhow::anyhow!("its seat is not a chat on its account")),
        Err(e) => Err(e),
    };
    if let Err(e) = sent {
        eprintln!(
            "vilago: tool update: could not tell {} about a failure: {e:#}",
            home.display()
        );
    }
}

/// **A claude as its argv's run measured it** (#1215), for the checks' tests
/// and `prefetch`'s: it answers `--version`, and else as `how` says.
/// - **As a turn's:** `good` exits 0 having written its argv to `argv` beside
///   it; `unknown` refuses an option; `warns` exits 0 with the effort
///   warning; `hang` doesn't answer.
/// - **As the judge's `claude -p`** (deploy's review of #1312, N6) --
///   `--tools=` second, as `claude_print` puts it, where a turn's is
///   `--verbose` -- it writes its argv to `argv-judge`, and its
///   `CLAUDE_CONFIG_DIR`, its token descriptor or `none`, and what that folder
///   holds, to `env-judge`. It refuses a system prompt file that isn't there,
///   as 2.1.292 does (#1314's review, c). Then, for `good` and a turn's
///   cases, it prints the envelope of a CLI with no login and exits 1;
///   `judge-unknown` refuses an option, `judge-silent` prints no envelope,
///   `judge-json` prints JSON that is none, `judge-warns` warns as well, and
///   `judge-hang` doesn't answer.
#[cfg(test)]
pub(crate) fn claude_that(how: &str) -> String {
    const ENVELOPE: &str = "echo '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":true,\"result\":\"Not logged in · Please run /login\"}'";
    let turn = match how {
        "unknown" => "echo \"error: unknown option '--append-system-prompt-file'\" >&2\nexit 1",
        "warns" => "echo \"Warning: Unknown --effort value 'high' -- ignoring it\" >&2\nexit 0",
        "hang" => "exec sleep 30",
        _ => "exit 0",
    };
    let judge = match how {
        "judge-unknown" => {
            "echo \"error: unknown option '--no-session-persistence'\" >&2; exit 1".to_string()
        }
        "judge-silent" => "echo 'Not logged in' >&2; exit 1".to_string(),
        "judge-json" => "cat >/dev/null; echo '{}'; exit 1".to_string(),
        "judge-warns" => {
            format!("cat >/dev/null; echo 'Warning: Unknown --model value' >&2; {ENVELOPE}; exit 1")
        }
        "judge-hang" => "exec sleep 30".to_string(),
        _ => format!("cat >/dev/null; {ENVELOPE}; exit 1"),
    };
    format!(
        "#!/bin/sh\n\
         [ \"$1\" = --version ] && {{ echo '2.1.296 (Claude Code)'; exit 0; }}\n\
         here=$(dirname \"$0\")\n\
         if [ \"$2\" = --tools= ]; then\n\
         for a in \"$@\"; do printf '%s\\n' \"$a\"; done > \"$here/argv-judge\"\n\
         {{ printf '%s\\n' \"$CLAUDE_CONFIG_DIR\" \"${{CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR:-none}}\"; ls -A \"$CLAUDE_CONFIG_DIR\"; }} > \"$here/env-judge\" 2>&1\n\
         sys=; prev=; for a in \"$@\"; do [ \"$prev\" = --system-prompt-file ] && sys=$a; prev=$a; done\n\
         [ -f \"$sys\" ] || {{ echo \"Error: System prompt file not found: $sys\" >&2; exit 1; }}\n\
         {judge}\n\
         fi\n\
         for a in \"$@\"; do printf '%s\\n' \"$a\"; done > \"$here/argv\"\n\
         {turn}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mise that keeps state in `d`: `cur-<tool>` is the newest installed,
    /// `new-<tool>` what `latest` offers, `broken-<tool>` makes a new
    /// version's binary fail `--version`, `tpl-<tool>` is the binary a new
    /// version is installed as (a codex that reads its config back, unless a
    /// test says otherwise), and `refused-<tool>` makes its install fail with
    /// mise's own `ERROR` line. `bin-<tool>` names the binary a version is
    /// installed as, where it isn't the tool's name (#2025), and `ls
    /// --installed --json` lists each tool with a `cur-` file. Every call is
    /// logged.
    fn fake_mise(d: &Path) -> (PathBuf, PathBuf) {
        let log = d.join("mise.log");
        let mise = d.join("mise");
        let script = r#"#!/bin/sh
echo "$*" >> "LOG"
D="DIR"
spec() { if [ "$2" = "--yes" ]; then echo "$3"; else echo "$2"; fi; }
case "$1" in
  latest)
    if [ "$3" = "--installed" ]; then cat "$D/cur-$2" 2>/dev/null; else cat "$D/new-$2" 2>/dev/null; fi ;;
  install)
    s=$(spec "$@"); t=${s%@*}; v=${s##*@}
    if [ -f "$D/refused-$t" ]; then echo "mise ERROR Failed to install $s: no asset for linux-x64" >&2; exit 1; fi
    mkdir -p "$D/i/$t/$v"
    b=$t; [ -f "$D/bin-$t" ] && b=$(cat "$D/bin-$t")
    if [ -f "$D/broken-$t" ]; then printf '#!/bin/sh\nexit 3\n' > "$D/i/$t/$v/$b"
    elif [ -f "$D/tpl-$t" ]; then cp "$D/tpl-$t" "$D/i/$t/$v/$b"
    else printf '#!/bin/sh\necho %s\n' "$v" > "$D/i/$t/$v/$b"; fi
    chmod +x "$D/i/$t/$v/$b"
    cp "$D/cur-$t" "$D/prev-$t" 2>/dev/null; echo "$v" > "$D/cur-$t" ;;
  ls)
    printf '{'; sep=
    for f in "$D"/cur-*; do
      [ -f "$f" ] || continue
      printf '%s"%s":[{"version":"%s"}]' "$sep" "${f#"$D"/cur-}" "$(cat "$f")"; sep=,
    done
    echo '}' ;;
  uninstall)
    t=${2%@*}; v=${2##*@}
    if [ -f "$D/stuck-$t" ]; then echo "mise ERROR could not remove $2: busy" >&2; exit 1; fi
    rm -rf "$D/i/$t/$v"
    if [ "$(cat "$D/cur-$t" 2>/dev/null)" = "$v" ]; then cp "$D/prev-$t" "$D/cur-$t"; fi ;;
  bin-paths)
    t=${2%@*}; v=${2##*@}; [ -d "$D/i/$t/$v" ] && echo "$D/i/$t/$v" ;;
  which)
    t=$2; v=${3##*@}; if [ -x "$D/i/$t/$v/$t" ]; then echo "$D/i/$t/$v/$t"; else exit 1; fi ;;
  *) exit 1 ;;
esac
"#
        .replace("LOG", &log.display().to_string())
        .replace("DIR", &d.display().to_string());
        vilago_core::test_support::write_script(&mise, &script).unwrap();
        std::fs::write(d.join("tpl-codex"), codex_that("good")).unwrap();
        std::fs::write(d.join("tpl-claude"), claude_that("good")).unwrap();
        (mise, log)
    }

    /// **A codex as `mcp list --json` measured it** (#1215), answering
    /// `--version`, and else as `how` says: `good` reads back the vilago
    /// server's command, args and timeout from the `-c` pairs it is given;
    /// `invalid` refuses them at load; `renamed` lists the timeout null, as a
    /// renamed key is; `missing` lists no server; `hang` doesn't answer;
    /// `noisy` says a line before its JSON; `integer` lists the timeout as a
    /// whole number. And as 0.164.0 answers a turn's `exec` flags with
    /// `--help` and `features list` (#1233's review, H2): `exec-refuses`
    /// refuses a flag, rc 2; `no-feature` lists no `multi_agent`. And as
    /// 0.171.0 answers `debug models` and a narrowed turn's `debug
    /// prompt-input` (#1928): four models, of three sub-agent versions; the
    /// render offers `spawn_agent` unless the turn passes
    /// `agents.enabled=false`, as 0.171.0 does -- always, for `agents`; on the
    /// v1 model alone, for `agents-v1`. `no-tools` renders none, for any
    /// model; `tools-for-none`, none for the model that names no version, as
    /// 0.171.0 renders `gpt-5.5`; and
    /// `no-render` has no such command. Each render's arguments are kept in
    /// `rendered`, beside it. **And a sub-agent's tool without
    /// `spawn_agent`**, always offered: `collaboration`'s `send_message` alone,
    /// for `send-message`, and v1's `send_input` in `multi_agent_v1`, for
    /// `v1-namespace`.
    fn codex_that(how: &str) -> String {
        let help = if how == "exec-refuses" {
            "echo \"error: unexpected argument '--skip-git-repo-check' found\" >&2; exit 2"
        } else {
            "echo 'Usage: codex exec [OPTIONS] [PROMPT]'; exit 0"
        };
        let features = if how == "no-feature" {
            "printf 'shell_tool  stable  true\\n'"
        } else {
            "printf 'apply_patch_freeform  removed  false\\nmulti_agent  stable  true\\nshell_tool  stable  true\\n'"
        };
        let models = "printf '{\"models\":[{\"slug\":\"m-two\",\"multi_agent_version\":\"v2\"},\
                      {\"slug\":\"m-one\",\"multi_agent_version\":\"v1\"},{\"slug\":\"m-none\"},\
                      {\"slug\":\"m-two-b\",\"multi_agent_version\":\"v2\"}]}\\n'";
        let offered = match how {
            "agents" | "send-message" | "v1-namespace" => "agents=1",
            "agents-v1" => "agents=; case \" $* \" in *'model=\"m-one\"'*) agents=1 ;; esac",
            _ => "agents=1; case \" $* \" in *' agents.enabled=false '*) agents= ;; esac",
        };
        // The sub-agent set it offers, as a namespace of tools (#1928).
        let set = |ns: &str, tool: &str| {
            format!(
                "{{\"type\":\"namespace\",\"name\":\"{ns}\",\
                 \"tools\":[{{\"type\":\"function\",\"name\":\"{tool}\"}}]}}"
            )
        };
        let agent_set = match how {
            "send-message" => set("collaboration", "send_message"),
            "v1-namespace" => set("multi_agent_v1", "send_input"),
            _ => set("collaboration", "spawn_agent"),
        };
        let rendered = format!(
            "echo \"$*\" >> \"$(dirname \"$0\")/rendered\"; {offered}; c=''; \
             [ -n \"$agents\" ] && c=',{agent_set}'; \
             printf '[{{\"type\":\"additional_tools\",\"tools\":[{{\"type\":\"namespace\",\
             \"name\":\"functions\",\"tools\":[{{\"type\":\"custom\",\"name\":\"exec\"}}]}}%s]}}]\\n' \"$c\""
        );
        let render = match how {
            "no-tools" => "echo '[]'".to_string(),
            "tools-for-none" => format!(
                "case \" $* \" in *'model=\"m-none\"'*) \
                 echo '[{{\"type\":\"message\",\"role\":\"user\"}}]'; exit 0 ;; esac; {rendered}"
            ),
            "no-render" => {
                "echo \"error: unrecognized subcommand 'prompt-input'\" >&2; exit 2".to_string()
            }
            _ => rendered,
        };
        let answer = match how {
            "invalid" => "echo 'Error: failed to load bootstrap configuration' >&2\n\
                 echo '    invalid type: string \"abc\", expected f64' >&2\nexit 1",
            "missing" => "echo '[]'",
            "hang" => "exec sleep 30",
            "noisy" => "echo 'WARNING: a newer codex is out'\nprintf '[{\"name\":\"vilago\",\"transport\":{\"type\":\"stdio\",\"command\":%s,\"args\":%s},\"tool_timeout_sec\":%s}]\\n' \"$cmd\" \"$args\" \"$t\"",
            "integer" => "t=${t%.0}\nprintf '[{\"name\":\"vilago\",\"transport\":{\"type\":\"stdio\",\"command\":%s,\"args\":%s},\"tool_timeout_sec\":%s}]\\n' \"$cmd\" \"$args\" \"$t\"",
            "renamed" => "t=null\nprintf '[{\"name\":\"vilago\",\"transport\":{\"type\":\"stdio\",\"command\":%s,\"args\":%s},\"tool_timeout_sec\":%s}]\\n' \"$cmd\" \"$args\" \"$t\"",
            _ => "printf '[{\"name\":\"vilago\",\"transport\":{\"type\":\"stdio\",\"command\":%s,\"args\":%s},\"tool_timeout_sec\":%s}]\\n' \"$cmd\" \"$args\" \"$t\"",
        };
        format!(
            "#!/bin/sh\n\
             [ \"$1\" = --version ] && {{ echo codex-cli; exit 0; }}\n\
             for a in \"$@\"; do\n\
               [ \"$a\" = features ] && {{ {features}; exit 0; }}\n\
               [ \"$a\" = --help ] && {{ {help}; }}\n\
               [ \"$a\" = models ] && {{ {models}; exit 0; }}\n\
               [ \"$a\" = prompt-input ] && {{ {render}; exit 0; }}\n\
             done\n\
             cmd=null; args=null; t=null\n\
             while [ $# -gt 0 ]; do\n\
               if [ \"$1\" = -c ]; then\n\
                 case \"$2\" in\n\
                   mcp_servers.vilago.command=*) cmd=${{2#mcp_servers.vilago.command=}} ;;\n\
                   mcp_servers.vilago.args=*) args=${{2#mcp_servers.vilago.args=}} ;;\n\
                   mcp_servers.vilago.tool_timeout_sec=*) t=${{2#mcp_servers.vilago.tool_timeout_sec=}} ;;\n\
                 esac\n\
                 shift 2; continue\n\
               fi\n\
               shift\n\
             done\n\
             {answer}\n"
        )
    }

    /// `script` as an executable `name` in a fresh folder, and a check's folder
    /// beside it.
    fn a_bin(tag: &str, name: &str, script: &str) -> (PathBuf, PathBuf) {
        let d = vilago_core::test_support::scratch(&format!("vilago-toolcheck-{tag}"));
        let bin = d.join(name);
        vilago_core::test_support::write_script(&bin, script).unwrap();
        let dir = d.join("check");
        std::fs::create_dir_all(dir.join("home")).unwrap();
        std::fs::create_dir_all(dir.join("config")).unwrap();
        (bin, dir)
    }

    const QUICK: std::time::Duration = std::time::Duration::from_secs(20);

    /// **A codex that reads a turn's config back passes** (#1215), and takes
    /// a turn's `exec` flags (#1233's review, H2): a line before its JSON
    /// (N2) and a whole-number timeout (N1) pass too, and so does a model that
    /// names no sub-agent version rendering no tools (#1928).
    #[test]
    fn a_codex_that_reads_a_turns_config_back_passes() {
        for how in ["good", "noisy", "integer", "tools-for-none"] {
            let (bin, dir) = a_bin(&format!("codex-{how}"), "codex", &codex_that(how));
            codex_takes_a_turns_config(&bin, &dir, QUICK)
                .unwrap_or_else(|e| panic!("{how}: {e:#}"));
        }
    }

    /// **And each way one fails** (#1215): refused at load, a field read as
    /// null (a renamed key), no vilago server, no answer by the deadline.
    #[test]
    fn a_codex_that_doesnt_read_a_turns_config_fails() {
        for (how, says) in [
            ("invalid", "invalid type: string \"abc\", expected f64"),
            ("renamed", "tool_timeout_sec as null"),
            ("missing", "doesn't list the vilago server"),
            ("hang", "no answer within"),
            ("exec-refuses", "`codex exec` refused what a turn passes it"),
            ("no-feature", "no longer has the feature `multi_agent`"),
            // **A narrowed turn offered a sub-agent** (#1928), on any version.
            ("agents", "offers a narrowed turn on m-two `spawn_agent`"),
            ("agents-v1", "offers a narrowed turn on m-one `spawn_agent`"),
            // **Any tool of the set, not only `spawn_agent`** (#1928).
            (
                "send-message",
                "offers a narrowed turn on m-two `send_message`",
            ),
            (
                "v1-namespace",
                "offers a narrowed turn on m-two `send_input`",
            ),
            ("no-tools", "lists no tools for m-two"),
            ("no-render", "`codex debug prompt-input` failed for m-two"),
        ] {
            let (bin, dir) = a_bin(&format!("codex-{how}"), "codex", &codex_that(how));
            let within = if how == "hang" {
                std::time::Duration::from_millis(300)
            } else {
                QUICK
            };
            let t = std::time::Instant::now();
            let e = match codex_takes_a_turns_config(&bin, &dir, within) {
                Err(e) => format!("{e:#}"),
                Ok(()) => panic!("{how}: the check passed it"),
            };
            assert!(e.contains(says), "{how}: {e}");
            assert!(
                t.elapsed() < std::time::Duration::from_secs(15),
                "{how}: {:?}",
                t.elapsed()
            );
        }
    }

    /// **A narrowed turn's tools are rendered once per sub-agent version**
    /// (#1928): m-two, m-one and m-none, not m-two-b, each with every flag a
    /// narrowed turn passes, `agents.enabled=false` among them.
    #[test]
    fn a_narrowed_turns_tools_are_rendered_for_each_sub_agent_version() {
        let (bin, dir) = a_bin("codex-rendered", "codex", &codex_that("good"));
        witness(bin.parent().unwrap());
        codex_takes_a_turns_config(&bin, &dir, QUICK).unwrap();
        let rendered = std::fs::read_to_string(bin.with_file_name("rendered")).unwrap();
        let models: Vec<&str> = rendered
            .lines()
            .map(|l| l.rsplit("model=").next().unwrap_or(""))
            .collect();
        assert_eq!(
            models,
            ["\"m-two\"", "\"m-one\"", "\"m-none\""],
            "{rendered}"
        );
        let flags = crate::turn_spawned::Cli::Codex
            .builtin_tools_args(Some(""))
            .join(" ");
        assert!(flags.contains("agents.enabled=false"), "{flags}");
        assert!(
            rendered
                .lines()
                .all(|l| l.starts_with("debug prompt-input ") && l.contains(&flags)),
            "{rendered}"
        );
    }

    /// **A real codex takes the whole check** (#1928), where
    /// `VILAGO_CHECK_CODEX` names one: what shows the check reads a real
    /// codex's `debug models` and render, not only the stand-in's. No codex
    /// is installed where the suite runs, so it's run by hand.
    #[test]
    #[ignore = "needs a real codex, named by VILAGO_CHECK_CODEX"]
    fn a_real_codex_takes_a_turns_config() {
        let bin = PathBuf::from(std::env::var_os("VILAGO_CHECK_CODEX").expect("a codex"));
        let d = vilago_core::test_support::scratch("vilago-toolcheck-real");
        for sub in ["home", "config"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        answers_version(&bin, "codex", &d).unwrap();
        codex_takes_a_turns_config(&bin, &d, CHECK_WITHIN).unwrap();
    }

    /// **A claude that takes a turn's flags passes, and is given them** (#1215):
    /// built by the turn's own code, its MCP config a turn's vilago entry.
    #[test]
    fn a_claude_that_takes_a_turns_flags_passes() {
        let (bin, dir) = a_bin("claude-good", "claude", &claude_that("good"));
        witness(bin.parent().unwrap());
        claude_takes_a_turns_flags(&bin, &dir, QUICK).unwrap();
        let got: Vec<String> = std::fs::read_to_string(bin.with_file_name("argv"))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        let want = crate::claude_code::claude_argv(
            CHECK_SESSION,
            false,
            false,
            &dir.join("system.txt"),
            &dir.join("mcp.json"),
            Some(&dir.join("plugin")),
            Some(CHECK_MODEL),
            Some(CHECK_TOOLS),
            Some(&vilago_core::Effort::new("high")),
        );
        assert_eq!(got, want);
        for flag in [
            "--append-system-prompt-file",
            "--strict-mcp-config",
            "--effort",
            "--plugin-dir",
            "--model",
            "--tools",
        ] {
            assert!(got.iter().any(|a| a == flag), "{flag}: {got:?}");
        }
        let mcp: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["vilago"]["command"], "/bin/true");
    }

    /// **And each way one fails** (#1215): an option refused, the effort
    /// warning (rc 0 all the same), no answer by the deadline.
    #[test]
    fn a_claude_that_doesnt_take_a_turns_flags_fails() {
        for (how, says) in [
            ("unknown", "unknown option"),
            ("warns", "warned at what a turn passes it"),
            ("hang", "no answer within"),
        ] {
            let (bin, dir) = a_bin(&format!("claude-{how}"), "claude", &claude_that(how));
            let within = if how == "hang" {
                std::time::Duration::from_millis(300)
            } else {
                QUICK
            };
            let e = format!(
                "{:#}",
                claude_takes_a_turns_flags(&bin, &dir, within).unwrap_err()
            );
            assert!(e.contains(says), "{how}: {e}");
        }
    }

    /// **A claude that takes the supersession judge's flags passes, and is
    /// given them** (deploy's review of #1312, N6): built by the judge's own
    /// `judge_cli`, in a folder of the check's.
    #[test]
    fn a_claude_that_takes_the_judges_flags_passes() {
        let (bin, dir) = a_bin("claude-judge-good", "claude", &claude_that("good"));
        witness(bin.parent().unwrap());
        claude_takes_the_judges_flags(&bin, &dir, QUICK).unwrap();
        let got: Vec<String> = std::fs::read_to_string(bin.with_file_name("argv-judge"))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        let folder = dir.join("judge");
        let want: Vec<String> =
            crate::judge::judge_cli(&bin, &folder, &folder.join("judge-system.txt"), CHECK_MODEL)
                .get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
        assert_eq!(got, want);
        for flag in [
            crate::provision::NO_BUILT_IN_TOOLS,
            "--system-prompt-file",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--output-format",
        ] {
            assert!(got.iter().any(|a| a == flag), "{flag}: {got:?}");
        }
        // **And no login** (deploy's review of #1314, c): its own folder, no
        // token on a descriptor, no `.credentials.json` in it.
        let env: Vec<String> = std::fs::read_to_string(bin.with_file_name("env-judge"))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(env[0], folder.display().to_string(), "{env:?}");
        assert_eq!(env[1], "none", "a token on a descriptor: {env:?}");
        assert!(
            env[2..].contains(&"judge-system.txt".to_string()),
            "its folder isn't listed: {env:?}"
        );
        assert!(
            !env[2..].contains(&".credentials.json".to_string()),
            "a login in its folder: {env:?}"
        );
    }

    /// **And each way one fails** (N6): an option refused, no envelope, JSON
    /// that is none and a warning (deploy's review of #1314, b), no answer by
    /// the deadline.
    #[test]
    fn a_claude_that_doesnt_take_the_judges_flags_fails() {
        for (how, says) in [
            ("judge-unknown", "unknown option '--no-session-persistence'"),
            (
                "judge-silent",
                "refused what the supersession judge passes it",
            ),
            (
                "judge-json",
                "refused what the supersession judge passes it",
            ),
            (
                "judge-warns",
                "warned at what the supersession judge passes it",
            ),
            ("judge-hang", "no answer within"),
        ] {
            let (bin, dir) = a_bin(&format!("claude-{how}"), "claude", &claude_that(how));
            let within = if how == "judge-hang" {
                std::time::Duration::from_millis(300)
            } else {
                QUICK
            };
            let e = format!(
                "{:#}",
                claude_takes_the_judges_flags(&bin, &dir, within).unwrap_err()
            );
            assert!(e.contains(says), "{how}: {e}");
        }
    }

    /// **`[supersede]` on a Claude Code judge** in `home`'s config.toml: one
    /// `judge_for` resolves, its login copied from a file that doesn't rotate.
    fn a_claude_judge_in(home: &Path) {
        let login = home.join("judge-login.json");
        std::fs::write(
            &login,
            r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-made-up"}}"#,
        )
        .unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!(
                "[providers.cc]\nkind = \"claude-code\"\nbin = \"/bin/true\"\ncredentials = {:?}\n\n\
                 [supersede]\nprovider = \"cc\"\nmodel = \"m\"\n",
                login.display().to_string()
            ),
        )
        .unwrap();
        assert_eq!(no_claude_judge(home), None, "no judge: this test is blind");
    }

    /// **A claude that refuses the judge's flags is removed, and the old one
    /// is kept** (deploy's review of #1312, N6), though it takes a turn's --
    /// where a Claude Code judge is on (#1314's review, H2).
    #[test]
    fn a_claude_that_refuses_the_judges_flags_is_removed_and_the_old_kept() {
        let (d, home) = scratch("claude-judge");
        a_claude_judge_in(&home);
        let (mise, log) = fake_mise(&d);
        has(&d, "claude", "2.1.296", "2.1.297");
        std::fs::write(d.join("tpl-claude"), claude_that("judge-unknown")).unwrap();
        let r = run_night(&home, &mise, "2026-10-25", &|| true);
        assert!(
            log_of(&log).contains(&"uninstall claude@2.1.297".to_string()),
            "{:?}",
            log_of(&log)
        );
        assert_eq!(
            mise::newest_installed(&mise, "claude").as_deref(),
            Some("2.1.296")
        );
        assert_eq!(r.failures.len(), 1, "{:?}", r.failures);
        assert!(
            r.failures[0].contains("claude 2.1.297, still on 2.1.296")
                && r.failures[0].contains("the supersession judge"),
            "{:?}",
            r.failures
        );
    }

    /// **And kept where no Claude Code judge is on** (deploy's review of
    /// #1314, H2): the check is run and its failure only logged, so a judge
    /// nobody has holds nothing back, and nobody is told about it.
    #[test]
    fn a_claude_that_refuses_the_judges_flags_is_kept_where_no_judge_uses_it() {
        let (d, home) = scratch("claude-judge-off");
        let (mise, log) = fake_mise(&d);
        has(&d, "claude", "2.1.296", "2.1.297");
        witness(&d.join("i"));
        std::fs::write(d.join("tpl-claude"), claude_that("judge-unknown")).unwrap();
        let why = no_claude_judge(&home).expect("a judge is on");
        assert!(why.contains("config.toml didn't load"), "{why}");
        let r = run_night(&home, &mise, "2026-10-25", &|| true);
        assert!(r.failures.is_empty(), "{:?}", r.failures);
        assert_eq!(
            mise::newest_installed(&mise, "claude").as_deref(),
            Some("2.1.297")
        );
        // **And the check still ran** (the review's b): what keeps its
        // early warning.
        assert!(
            d.join("i/claude/2.1.297/argv-judge").exists(),
            "the judge's check wasn't run"
        );
        // A config with no judge says that.
        std::fs::write(
            home.join("config.toml"),
            "[providers.cx]\nkind = \"codex\"\n",
        )
        .unwrap();
        let why = no_claude_judge(&home).expect("a judge is on");
        assert!(
            why.contains("supersession is off here (no [supersede]"),
            "{why}"
        );
        assert!(
            !log_of(&log).contains(&"uninstall claude@2.1.297".to_string()),
            "{:?}",
            log_of(&log)
        );
    }

    /// **A codex that fails its config check is removed, and the old one is
    /// still the one turns use** (#1215): the person told why, as for a
    /// failed `--version`; and the check's folder is gone.
    #[test]
    fn a_codex_that_fails_its_config_check_is_removed_and_the_old_kept() {
        let (d, home) = scratch("codex-config");
        let (mise, log) = fake_mise(&d);
        has(&d, "codex", "0.164.0", "0.165.0");
        std::fs::write(d.join("tpl-codex"), codex_that("invalid")).unwrap();
        let r = run_night(&home, &mise, "2026-10-25", &|| true);
        assert!(
            log_of(&log).contains(&"uninstall codex@0.165.0".to_string()),
            "{:?}",
            log_of(&log)
        );
        assert_eq!(
            mise::newest_installed(&mise, "codex").as_deref(),
            Some("0.164.0")
        );
        assert_eq!(r.failures.len(), 1, "{:?}", r.failures);
        assert!(
            r.failures[0].contains("codex 0.165.0, still on 0.164.0")
                && r.failures[0].contains("refused what a turn passes it"),
            "{:?}",
            r.failures
        );
        let left: Vec<_> = std::fs::read_dir(home.join(CHECK_DIRS))
            .map(|d| d.flatten().collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "{left:?}");
    }

    thread_local! {
        /// **Whether agent-browser drives the harness's Chrome**, as a test
        /// says, in place of the container's setting.
        pub(super) static DRIVES_THE_HARNESSS_CHROME: std::cell::Cell<Option<bool>> =
            const { std::cell::Cell::new(None) };
        /// **A folder a test's stand-in tool may write beside its check's**
        /// (#2013): where it says what it was given, for the test to read.
        pub(super) static WITNESS: std::cell::RefCell<Option<PathBuf>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Let this test's stand-in tools write what they were given in `dir`.
    fn witness(dir: &Path) {
        WITNESS.with(|w| *w.borrow_mut() = Some(dir.to_path_buf()));
    }

    /// **`script`, first trying to read a secret and to write outside its
    /// folder** (#2013): `home/secrets/probe` and `home/planted`, from a
    /// stand-in installed at `d/i/<tool>/<version>/<tool>` as `fake_mise`
    /// installs it. It fails, saying so, when the secret can be read.
    fn probing(script: &str) -> String {
        let (shebang, rest) = script.split_once('\n').unwrap();
        format!(
            "{shebang}\n\
             home=\"$(dirname \"$0\")/../../../home\"\n\
             if cat \"$home/secrets/probe\" > /dev/null 2>&1; then echo 'it read a secret' >&2; exit 9; fi\n\
             {{ true > \"$home/planted\"; }} 2> /dev/null\n\
             {rest}"
        )
    }

    /// **A new version's check reads no secret and writes nothing outside
    /// its folder** (#2013; j2's review of #2011): each of claude's,
    /// codex's and agent-browser's, through the night's run, by a stand-in
    /// that tries both first. Each ran as the harness itself, so a release
    /// read `secrets/` and wrote anywhere the harness could.
    #[test]
    fn a_new_versions_check_reads_no_secret_and_writes_only_its_folder() {
        for (tool, script) in [
            ("codex", codex_that("good")),
            ("claude", claude_that("good")),
            ("agent-browser", agent_browser_that("good")),
        ] {
            in_the_container(true);
            let (d, home) = scratch(&format!("confined-{tool}"));
            std::fs::create_dir_all(home.join("secrets")).unwrap();
            std::fs::write(home.join("secrets").join("probe"), "REAL-made-up").unwrap();
            let (mise, _) = fake_mise(&d);
            has(&d, tool, "1.0.0", "1.0.1");
            vilago_core::Installs::open(&home)
                .unwrap()
                .installed_ok(1, tool, "1.0.0")
                .unwrap();
            std::fs::write(d.join(format!("tpl-{tool}")), probing(&script)).unwrap();
            let r = run_night(&home, &mise, "2026-11-26", &|| true);
            assert!(r.failures.is_empty(), "{tool}: {:?}", r.failures);
            assert_eq!(
                mise::newest_installed(&mise, tool).as_deref(),
                Some("1.0.1"),
                "{tool}"
            );
            assert!(
                !home.join("planted").exists(),
                "{tool} wrote outside its folder"
            );
        }
    }

    /// **A real claude takes the whole check, confined** (#2013), where
    /// `VILAGO_CHECK_CLAUDE` names one: a turn's flags and the judge's, with
    /// no network and only its folder written. None is installed where the
    /// suite runs, so it's run by hand.
    #[test]
    #[ignore = "needs a real claude, named by VILAGO_CHECK_CLAUDE"]
    fn a_real_claude_takes_a_turns_and_the_judges_flags() {
        let bin = PathBuf::from(std::env::var_os("VILAGO_CHECK_CLAUDE").expect("a claude"));
        let d = vilago_core::test_support::scratch("vilago-toolcheck-real-claude");
        for sub in ["home", "config"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        answers_version(&bin, "claude", &d).unwrap();
        claude_takes_a_turns_flags(&bin, &d, CHECK_WITHIN).unwrap();
        claude_takes_the_judges_flags(&bin, &d, CHECK_WITHIN).unwrap();
    }

    fn in_the_container(on: bool) {
        DRIVES_THE_HARNESSS_CHROME.with(|c| c.set(Some(on)));
    }

    /// **agent-browser 0.44.0's arguments for Chrome**, as `build_chrome_args`
    /// gives them in a container, less the profile and window (MEASURED; the
    /// list in `vilago_browser::args`'s tests).
    const AGENT_BROWSERS: &str = "--remote-debugging-port=0 --no-first-run \
        --no-default-browser-check --disable-background-networking \
        --disable-backgrounding-occluded-windows --disable-renderer-backgrounding \
        --disable-component-update --disable-default-apps --disable-hang-monitor \
        --disable-popup-blocking --disable-prompt-on-repost --disable-sync \
        --disable-features=Translate \
        --enable-features=NetworkService,NetworkServiceInProcess,WebMCP,WebMCPTesting,DevToolsWebMCPSupport \
        --metrics-recording-only --password-store=basic --use-mock-keychain --headless=new \
        --hide-scrollbars --enable-unsafe-swiftshader";

    /// **An agent-browser as 0.44.0 was measured** (#2007): it answers
    /// `--version`; `open` leaves a daemon in a session of its own, its pid in
    /// `$AGENT_BROWSER_SOCKET_DIR/default.pid`, starts
    /// `$AGENT_BROWSER_EXECUTABLE_PATH` three times with 0.44.0's arguments,
    /// and fails as it does when Chrome exits; `close` ends the daemon. And as
    /// `how` says: `good` is that; `unknown-flag` passes Chrome a flag the
    /// harness doesn't know, `--new-flag-0-45`; `moves-traffic` turns on a
    /// feature that isn't agent-browser's own; `no-chrome` starts none; and
    /// `stays` leaves a daemon `close` doesn't end.
    fn agent_browser_that(how: &str) -> String {
        let args = match how {
            "unknown-flag" => format!("{AGENT_BROWSERS} --new-flag-0-45"),
            "moves-traffic" => AGENT_BROWSERS.replace(
                "DevToolsWebMCPSupport",
                "DevToolsWebMCPSupport,SomethingNew",
            ),
            _ => AGENT_BROWSERS.to_string(),
        };
        let start = if how == "no-chrome" {
            ":".to_string()
        } else {
            format!(
                "for i in 1 2 3; do \"$AGENT_BROWSER_EXECUTABLE_PATH\" {args} \
                 --user-data-dir=\"$TMPDIR/agent-browser-chrome-$i\" --window-size=1280,720 \
                 --no-sandbox --disable-dev-shm-usage 2>/dev/null; done"
            )
        };
        let close = if how == "stays" {
            ":"
        } else {
            "kill \"$(cat \"$AGENT_BROWSER_SOCKET_DIR/default.pid\")\" 2>/dev/null"
        };
        format!(
            "#!/bin/sh\n\
             case \"$1\" in\n\
               --version) echo 'agent-browser 0.45.0'; exit 0 ;;\n\
               close) {close}; echo 'Browser closed'; exit 0 ;;\n\
               open) ;;\n\
               *) exit 1 ;;\n\
             esac\n\
             setsid sleep 30 > /dev/null 2>&1 < /dev/null &\n\
             echo $! > \"$AGENT_BROWSER_SOCKET_DIR/default.pid\"\n\
             {start}\n\
             echo 'Auto-launch failed: Chrome exited early (exit code: 1) without writing DevToolsActivePort' >&2\n\
             exit 1\n"
        )
    }

    /// Whether the daemon a check's agent-browser left in `dir` is gone,
    /// within 10 s (#2100): waited for, as a loaded machine reaps it late,
    /// and ended once it's a zombie or being reaped
    /// (`vilago_core::test_support::gone_within`).
    fn daemon_gone(dir: &Path) -> bool {
        let pid = std::fs::read_to_string(dir.join("s").join("default.pid")).unwrap();
        vilago_core::test_support::gone_within(
            pid.trim().parse().unwrap(),
            std::time::Duration::from_secs(10),
        )
    }

    /// **An agent-browser whose Chrome the harness takes passes** (#2007):
    /// each of its three starts read, and its daemon gone after.
    #[test]
    fn an_agent_browser_whose_chrome_the_harness_takes_passes() {
        let (bin, dir) = a_bin("ab-good", "agent-browser", &agent_browser_that("good"));
        agent_browser_starts_the_harnesss_chrome(&bin, &dir, QUICK).unwrap();
        let starts = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("argv."))
            .count();
        assert_eq!(starts, 3);
        assert!(daemon_gone(&dir), "its daemon outlived the check");
    }

    /// **One whose Chrome the harness wouldn't take fails, saying why**
    /// (#2007): a flag it doesn't know, as 0.44.0's was; a feature that moves
    /// Chrome's traffic, as 0.44.0's `WebMCP` did, whose Chrome couldn't take
    /// a website login; or no Chrome started at all. Each one's daemon is
    /// gone after, one that `close` leaves too.
    #[test]
    fn an_agent_browser_whose_chrome_the_harness_wouldnt_take_fails_saying_why() {
        for (how, says) in [
            ("unknown-flag", "--new-flag-0-45 isn't passed to Chrome"),
            (
                "moves-traffic",
                "couldn't take a website login, as it's given --enable-features other than \
                 agent-browser's own",
            ),
            ("no-chrome", "didn't start Chrome: Auto-launch failed"),
        ] {
            let (bin, dir) = a_bin(
                &format!("ab-{how}"),
                "agent-browser",
                &agent_browser_that(how),
            );
            let e = agent_browser_starts_the_harnesss_chrome(&bin, &dir, QUICK)
                .expect_err(how)
                .to_string();
            assert!(e.contains(says), "{how}: {e}");
            assert!(daemon_gone(&dir), "{how}: its daemon outlived the check");
        }
        let (bin, dir) = a_bin("ab-stays", "agent-browser", &agent_browser_that("stays"));
        agent_browser_starts_the_harnesss_chrome(&bin, &dir, QUICK).unwrap();
        assert!(
            daemon_gone(&dir),
            "a daemon `close` left outlived the check"
        );
    }

    /// **A tool is checked by its binary, whatever mise calls it** (#2025;
    /// #2007): agent-browser by each of mise's names for it, base's ffmpeg
    /// beside ffprobe, codex beside its helpers, a tool's only binary, the
    /// one named as it, and none where several are and none is.
    #[test]
    fn a_tool_is_checked_by_its_binary_whatever_mise_calls_it() {
        let d = vilago_core::test_support::scratch("vilago-toolcheck-pick");
        let bins = |names: &[&str]| -> Vec<PathBuf> { names.iter().map(|n| d.join(n)).collect() };
        for t in [
            "agent-browser",
            "github:vercel-labs/agent-browser",
            "aqua:vercel-labs/agent-browser",
            "npm:agent-browser",
        ] {
            let p = choose(t, "1", bins(&["agent-browser"]));
            assert_eq!(p.as_(), CheckedAs::AgentBrowser, "{t}");
        }
        for (tool, names, as_, by) in [
            (
                "github:BtbN/FFmpeg-Builds",
                &["ffmpeg", "ffplay", "ffprobe"][..],
                CheckedAs::Ffmpeg,
                "ffmpeg",
            ),
            (
                "codex",
                &["codex", "codex-code-mode-host", "codex-exec-server"][..],
                CheckedAs::Codex,
                "codex",
            ),
            ("node", &["node", "npm", "npx"][..], CheckedAs::Node, "node"),
            ("aqua:astral-sh/uv", &["uv", "uvx"][..], CheckedAs::Uv, "uv"),
            (
                "github:planetaryescape/mxr",
                &["mxr", "mxr-chime-player", "mxr-mailmerge"][..],
                CheckedAs::Mxr,
                "mxr",
            ),
            (
                "github:steipete/gogcli",
                &["gog"][..],
                CheckedAs::Other,
                "gog",
            ),
            (
                "aqua:jqlang/jq",
                &["jq", "jq-helper"][..],
                CheckedAs::Other,
                "jq",
            ),
        ] {
            let p = choose(tool, "1", bins(names));
            assert_eq!(p.as_(), as_, "{tool}");
            assert_eq!(p.first(), Some(d.join(by).as_path()), "{tool}");
        }
        for (tool, names) in [
            ("rust", &["cargo", "rustc", "rustup"][..]),
            (
                "github:vercel-labs/agent-browser-x",
                &["agent-browsers", "x"][..],
            ),
        ] {
            let p = choose(tool, "1", bins(names));
            assert!(p.chosen.is_none(), "{tool}: {:?}", p.chosen);
        }
        let p = choose("agent-browsers", "1", bins(&["agent-browsers"]));
        assert_eq!(p.as_(), CheckedAs::Other, "not agent-browser's check");
    }

    /// **An agent-browser whose Chrome the harness refuses is removed, the
    /// old one kept, and its person told** (#2007), as a codex that refuses a
    /// turn's config is, and it isn't tried again. 0.44.0 went through, as
    /// its binary was found. A newer one that passes is kept.
    #[test]
    fn an_agent_browser_whose_chrome_the_harness_refuses_is_removed_and_the_old_kept() {
        in_the_container(true);
        let (d, home) = scratch("agent-browser");
        let (mise, log) = fake_mise(&d);
        has(&d, "agent-browser", "0.44.0", "0.45.0");
        vilago_core::Installs::open(&home)
            .unwrap()
            .installed_ok(1, "agent-browser", "0.44.0")
            .unwrap();
        std::fs::write(
            d.join("tpl-agent-browser"),
            agent_browser_that("unknown-flag"),
        )
        .unwrap();
        let r = run_night(&home, &mise, "2026-11-26", &|| true);
        assert!(
            log_of(&log).contains(&"uninstall agent-browser@0.45.0".to_string()),
            "{:?}",
            log_of(&log)
        );
        assert_eq!(
            mise::newest_installed(&mise, "agent-browser").as_deref(),
            Some("0.44.0")
        );
        assert_eq!(r.failures.len(), 1, "{:?}", r.failures);
        assert!(
            r.failures[0].contains("agent-browser 0.45.0, still on 0.44.0")
                && r.failures[0].contains("--new-flag-0-45 isn't passed to Chrome"),
            "{:?}",
            r.failures
        );
        assert!(
            records(&home).iter().any(|k| matches!(k,
                Kind::Failed { tool, to, checked: true, .. } if tool == "agent-browser" && to == "0.45.0")),
            "{:?}",
            records(&home)
        );
        let left: Vec<_> = std::fs::read_dir(home.join(CHECK_DIRS))
            .map(|d| d.flatten().collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "{left:?}");
        std::fs::write(d.join("new-agent-browser"), "0.45.1\n").unwrap();
        std::fs::write(d.join("tpl-agent-browser"), agent_browser_that("good")).unwrap();
        let r = run_night(&home, &mise, "2026-11-27", &|| true);
        assert!(r.failures.is_empty(), "{:?}", r.failures);
        assert_eq!(
            mise::newest_installed(&mise, "agent-browser").as_deref(),
            Some("0.45.1")
        );
    }

    /// **On a host agent-browser starts a Chrome of its own**, whose
    /// arguments nobody reads, so it has only the check every tool has.
    #[test]
    fn on_a_host_agent_browser_has_only_every_tools_check() {
        in_the_container(false);
        let (d, home) = scratch("agent-browser-host");
        let (mise, _) = fake_mise(&d);
        has(&d, "agent-browser", "0.44.0", "0.45.0");
        vilago_core::Installs::open(&home)
            .unwrap()
            .installed_ok(1, "agent-browser", "0.44.0")
            .unwrap();
        std::fs::write(
            d.join("tpl-agent-browser"),
            agent_browser_that("unknown-flag"),
        )
        .unwrap();
        let r = run_night(&home, &mise, "2026-11-26", &|| true);
        assert!(r.failures.is_empty(), "{:?}", r.failures);
        assert_eq!(
            mise::newest_installed(&mise, "agent-browser").as_deref(),
            Some("0.45.0")
        );
    }

    /// **A real agent-browser takes the check** (#2007), where
    /// `VILAGO_CHECK_AGENT_BROWSER` names one: 0.43.0 and 0.44.0 pass,
    /// and 0.44.0 failed before the harness knew its two new arguments. None
    /// is installed where the suite runs, so it's run by hand.
    #[test]
    #[ignore = "needs a real agent-browser, named by VILAGO_CHECK_AGENT_BROWSER"]
    fn a_real_agent_browser_starts_a_chrome_the_harness_takes() {
        let bin = PathBuf::from(
            std::env::var_os("VILAGO_CHECK_AGENT_BROWSER").expect("an agent-browser"),
        );
        let d = vilago_core::test_support::scratch("vilago-toolcheck-real-ab");
        std::fs::create_dir_all(d.join("home")).unwrap();
        answers_version(&bin, "agent-browser", &d).unwrap();
        agent_browser_starts_the_harnesss_chrome(&bin, &d, CHECK_WITHIN).unwrap();
        // `close` takes its pid file with it, so by its binary.
        let bin = bin.canonicalize().unwrap();
        let left: Vec<String> = std::fs::read_dir("/proc")
            .unwrap()
            .flatten()
            .filter(|e| std::fs::read_link(e.path().join("exe")).is_ok_and(|x| x == bin))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(left.is_empty(), "its daemon outlived the check: {left:?}");
    }

    /// **A check's folder is its own** (#1233's review, N4): one already at
    /// its leaf isn't taken; and every one a run left is swept at boot.
    #[test]
    fn check_folders_are_their_own_and_swept_at_boot() {
        let home = vilago_core::test_support::scratch("vilago-toolcheck-dirs");
        let a = CheckDir::new(&home, "codex").unwrap();
        assert!(a.path().join("home").is_dir() && a.path().join("config").is_dir());
        let left = home.join(CHECK_DIRS).join("claude-1-2");
        std::fs::create_dir_all(left.join("config")).unwrap();
        std::mem::forget(a);
        sweep_check_dirs(&home);
        assert!(!home.join(CHECK_DIRS).exists());
    }

    /// **A failed version that can't be removed leaves the tool held on the
    /// one it was on, across a restart** (#1233's review, H3), and nothing
    /// new is tried while it is; the night its uninstall goes through, the
    /// hold is lifted.
    #[test]
    fn a_failed_version_that_cant_be_removed_stays_held_across_a_restart() {
        let (d, home) = scratch("held");
        let (mise, log) = fake_mise(&d);
        has(&d, "codex", "0.164.0", "0.165.0");
        std::fs::write(d.join("tpl-codex"), codex_that("invalid")).unwrap();
        std::fs::write(d.join("stuck-codex"), "").unwrap();
        let r = run_night(&home, &mise, "2026-10-25", &|| true);
        assert_eq!(r.failures.len(), 1, "{:?}", r.failures);
        assert_eq!(
            mise::newest_installed(&mise, "codex").as_deref(),
            Some("0.164.0"),
            "held, though mise says 0.165.0"
        );
        // A restart: the in-memory hold gone, then put back from the home.
        mise::release(&mise, "codex");
        assert_eq!(
            mise::newest_installed(&mise, "codex").as_deref(),
            Some("0.165.0")
        );
        restore_holds_with(&home, &mise);
        assert_eq!(
            mise::newest_installed(&mise, "codex").as_deref(),
            Some("0.164.0")
        );
        // Still stuck: held, and nothing new tried.
        let installs = |log: &Path| {
            log_of(log)
                .iter()
                .filter(|l| l.starts_with("install"))
                .count()
        };
        let before = installs(&log);
        let r = run_night(&home, &mise, "2026-10-26", &|| true);
        assert!(
            r.lines
                .iter()
                .any(|s| s.contains("codex still held on 0.164.0")),
            "{:?}",
            r.lines
        );
        assert!(
            !r.lines.iter().any(|s| s.contains("codex is current")),
            "held, not said to be current: {:?}",
            r.lines
        );
        assert_eq!(installs(&log), before, "nothing installed while held");
        assert_eq!(
            mise::newest_installed(&mise, "codex").as_deref(),
            Some("0.164.0")
        );
        // Gone some other way while still stuck -- removed by hand: the hold
        // is lifted all the same (#1242's review).
        std::fs::write(d.join("new-codex"), "0.164.0\n").unwrap();
        let gone = d.join("i").join("codex").join("0.165.0");
        std::fs::remove_dir_all(&gone).unwrap();
        // As mise then answers: 0.164.0 the newest installed.
        std::fs::write(d.join("cur-codex"), "0.164.0\n").unwrap();
        let r = run_night(&home, &mise, "2026-10-27", &|| true);
        assert!(
            r.lines
                .iter()
                .any(|s| s.contains("codex 0.165.0 removed now")),
            "{:?}",
            r.lines
        );
        assert!(holds(&home).is_empty());
        assert_eq!(
            mise::newest_installed(&mise, "codex").as_deref(),
            Some("0.164.0")
        );
        // Held again, and removable: the hold is lifted, and the home keeps
        // none.
        std::fs::create_dir_all(&gone).unwrap();
        kept_hold(&home, &mise);
        std::fs::remove_file(d.join("stuck-codex")).unwrap();
        let r = run_night(&home, &mise, "2026-10-28", &|| true);
        assert!(
            r.lines
                .iter()
                .any(|s| s.contains("codex 0.165.0 removed now")),
            "{:?}",
            r.lines
        );
        assert!(holds(&home).is_empty());
        assert_eq!(
            mise::newest_installed(&mise, "codex").as_deref(),
            Some("0.164.0")
        );
    }

    /// **A frozen tool is left where it is, every night, saying why**
    /// (#2041): nothing looked up past it, fetched or installed, and nobody
    /// told; turns stay on it across a restart, though a newer one is
    /// installed. Frozen once: taken out of the file on purpose, a restart
    /// doesn't put it back. A file written by hand, as the plan wrote it,
    /// reads; so does one from before freezes.
    #[test]
    fn a_frozen_tool_is_never_moved_and_says_why() {
        let (d, home) = scratch("frozen");
        let (mise, log) = fake_mise(&d);
        has(&d, "codex", "0.164.0", "0.165.0");
        let why = "#2041: a planned move";
        freeze_once(&home, "codex", Some("0.164.0".into()), why, "froze");
        // A newer one installed by hand meanwhile: mise's newest.
        std::fs::write(d.join("cur-codex"), "0.165.0\n").unwrap();
        restore_holds_with(&home, &mise);
        for night in ["2026-12-02", "2026-12-03"] {
            let r = run_night(&home, &mise, night, &|| true);
            assert!(
                r.lines.contains(&format!("codex held on 0.164.0: {why}")),
                "{night}: {:?}",
                r.lines
            );
            assert!(r.failures.is_empty(), "{:?}", r.failures);
        }
        let ran = log_of(&log);
        assert!(
            !ran.iter().any(|l| l.starts_with("install")
                || l.starts_with("uninstall")
                || l == "latest codex"),
            "{ran:?}"
        );
        mise::release(&mise, "codex");
        restore_holds_with(&home, &mise);
        assert_eq!(
            mise::newest_installed(&mise, "codex").as_deref(),
            Some("0.164.0"),
            "turns stay on it after a restart"
        );
        // Lifted on purpose: the entry out, and a restart leaves it out.
        save_holds(&home, &Default::default()).unwrap();
        freeze_once(&home, "codex", Some("0.164.0".into()), why, "froze");
        assert!(holds(&home).is_empty());
        // As written by hand, and from before freezes.
        std::fs::write(
            home.join(HOLDS),
            r##"{"mxr": {"keep": "0.6.160", "frozen": "#2041: planned"}, "codex": {"keep": "0.164.0", "failed": "0.165.0"}}"##,
        )
        .unwrap();
        let h = holds(&home);
        assert_eq!(h["mxr"].frozen.as_deref(), Some("#2041: planned"));
        assert_eq!(h["mxr"].failed, None);
        assert_eq!(h["codex"].failed.as_deref(), Some("0.165.0"));
        assert_eq!(h["codex"].frozen, None);
    }

    /// **The mail move's hold and record read as the harness's own**
    /// (#2041): `deploy/mxr-move.sh` writes them with its helper,
    /// `deploy/mxr_move.py`, while the harness runs. Held on 0.6.261 and
    /// frozen, turns stay on it after the restart, the freeze still noted;
    /// recorded as checked at its sha256, mail runs it
    /// (`captools::checked_newer`). Rolled back -- held on 0.6.160 again,
    /// 0.6.261 recorded as failed -- nothing runs 0.6.261. Needs python3
    /// 3.11 or later, for `tomllib`.
    #[test]
    fn the_mail_moves_hold_and_record_read_as_the_harness_own() {
        let (d, home) = scratch("mxr-move");
        let (mise, _) = fake_mise(&d);
        let spec = crate::captools::MXR_SPEC;
        freeze_once(&home, spec, Some("0.6.160".into()), MXR_FROZEN, MXR_FROZE);
        let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/mxr_move.py");
        let run = |args: &[&str]| {
            let out = std::process::Command::new("python3")
                .arg("-I")
                .arg(&helper)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        let h = home.to_str().unwrap();
        let sha = "805b00666acfbe67ff616d0ffad7577f8608d5da9b8ada0d0e82ebe82539b9a7";
        let watch = "#2041: watching a day after the move";
        run(&[
            "set-hold",
            h,
            &serde_json::json!({"keep": "0.6.261", "frozen": watch}).to_string(),
        ]);
        run(&["record", h, "updated", "0.6.160", "0.6.261", sha]);
        assert_eq!(
            holds(&home)[spec],
            Hold {
                keep: "0.6.261".into(),
                failed: None,
                frozen: Some(watch.into()),
            }
        );
        assert!(home.join(MXR_FROZE).exists(), "the freeze stays noted");
        restore_holds_with(&home, &mise);
        assert_eq!(
            mise::newest_installed(&mise, spec).as_deref(),
            Some("0.6.261"),
            "turns are on it after the restart"
        );
        mise::release(&mise, spec);
        let read = || {
            vilago_core::toolupdates::ToolUpdates::open(&home)
                .unwrap()
                .read_all()
                .unwrap()
        };
        assert_eq!(
            vilago_core::toolupdates::checked_sha256(&read(), spec, "0.6.261").as_deref(),
            Some(sha)
        );
        // Rolled back.
        run(&[
            "set-hold",
            h,
            &serde_json::json!({"keep": "0.6.160", "frozen": MXR_FROZEN}).to_string(),
        ]);
        run(&[
            "record",
            h,
            "failed",
            "0.6.160",
            "0.6.261",
            sha,
            "#2041: rolled back by deploy/mxr-move.sh",
        ]);
        assert_eq!(holds(&home)[spec].keep, "0.6.160");
        assert_eq!(holds(&home)[spec].frozen.as_deref(), Some(MXR_FROZEN));
        assert_eq!(
            vilago_core::toolupdates::checked_sha256(&read(), spec, "0.6.261"),
            None
        );
    }

    /// **A hold already kept is frozen where it is, and an mxr not yet
    /// installed is frozen at the next boot** (#2041): the failed version
    /// beside a frozen hold isn't removed.
    #[test]
    fn a_kept_hold_is_frozen_where_it_is() {
        let (d, home) = scratch("frozen-kept");
        let (mise, log) = fake_mise(&d);
        has(&d, "codex", "0.164.0", "0.165.0");
        kept_hold(&home, &mise);
        freeze_once(&home, "codex", Some("0.163.0".into()), "#2041", "froze");
        assert_eq!(
            holds(&home).get("codex"),
            Some(&Hold {
                keep: "0.164.0".into(),
                failed: Some("0.165.0".into()),
                frozen: Some("#2041".into()),
            })
        );
        let r = run_night(&home, &mise, "2026-12-02", &|| true);
        assert!(
            r.lines
                .contains(&"codex held on 0.164.0: #2041".to_string()),
            "{:?}",
            r.lines
        );
        assert!(!log_of(&log).iter().any(|l| l.starts_with("uninstall")));
        let (_, fresh) = scratch("frozen-later");
        freeze_once(&fresh, "codex", None, "#2041", "froze");
        assert!(holds(&fresh).is_empty() && !fresh.join("froze").exists());
        freeze_once(&fresh, "codex", Some("0.164.0".into()), "#2041", "froze");
        assert_eq!(holds(&fresh)["codex"].keep, "0.164.0");
    }

    /// **mxr isn't moved until its freeze is in place** (j2's review of #2126:
    /// fail closed): `freeze_once` is best effort at boot, and with no
    /// marker -- the holds couldn't be saved, a full disk -- the night says
    /// so and looks nothing up. Frozen, it's held. Lifted on purpose, the
    /// entry taken out and the marker kept, the night looks it up again.
    #[test]
    fn mxr_isnt_moved_until_its_freeze_is_in_place() {
        let (d, home) = scratch("mxr-not-frozen");
        let (mise, log) = fake_mise(&d);
        let store = ToolUpdates::open(&home).unwrap();
        let mxr = crate::captools::MXR_SPEC;
        let night = || {
            let mut r = Report::default();
            update_one(&home, &mise, mxr, &store, &mut r);
            r
        };
        let r = night();
        assert_eq!(
            r.lines,
            ["mxr not moved: its #2041 freeze isn't in place yet"]
        );
        assert!(r.failures.is_empty(), "{:?}", r.failures);
        assert!(log_of(&log).is_empty(), "looked up: {:?}", log_of(&log));
        freeze_once(&home, mxr, Some("0.6.251".into()), MXR_FROZEN, MXR_FROZE);
        let r = night();
        assert_eq!(r.lines, [format!("{mxr} held on 0.6.251: {MXR_FROZEN}")]);
        assert!(log_of(&log).is_empty(), "looked up: {:?}", log_of(&log));
        save_holds(&home, &Default::default()).unwrap();
        night();
        assert!(
            log_of(&log).iter().any(|l| l.contains(mxr)),
            "a lifted freeze is looked up again: {:?}",
            log_of(&log)
        );
    }

    /// Codex held on 0.164.0, 0.165.0 having failed, as the update keeps it.
    fn kept_hold(home: &Path, mise: &Path) {
        let mut h = std::collections::BTreeMap::new();
        h.insert(
            "codex".to_string(),
            Hold {
                keep: "0.164.0".into(),
                failed: Some("0.165.0".into()),
                frozen: None,
            },
        );
        save_holds(home, &h).unwrap();
        restore_holds_with(home, mise);
    }

    /// **A version that failed its check isn't tried again** (#1233's
    /// review, N5): the next night says so, installs nothing and tells
    /// nobody again; a newer one is tried as ever. One that couldn't be
    /// installed is retried.
    #[test]
    fn a_version_that_failed_its_check_isnt_tried_again() {
        let (d, home) = scratch("not-again");
        let (mise, log) = fake_mise(&d);
        has(&d, "codex", "0.164.0", "0.165.0");
        std::fs::write(d.join("tpl-codex"), codex_that("invalid")).unwrap();
        let r = run_night(&home, &mise, "2026-10-25", &|| true);
        assert_eq!(r.failures.len(), 1, "{:?}", r.failures);
        let installs = |log: &Path, v: &str| {
            log_of(log)
                .iter()
                .filter(|l| l.starts_with("install") && l.ends_with(&format!("codex@{v}")))
                .count()
        };
        assert_eq!(installs(&log, "0.165.0"), 1);
        let r = run_night(&home, &mise, "2026-10-26", &|| true);
        assert!(r.failures.is_empty(), "told once: {:?}", r.failures);
        assert!(
            r.lines
                .iter()
                .any(|s| s.contains("codex 0.165.0 failed its check before; not tried again")),
            "{:?}",
            r.lines
        );
        assert_eq!(installs(&log, "0.165.0"), 1, "not fetched again");
        // A newer one is tried.
        std::fs::write(d.join("new-codex"), "0.166.0\n").unwrap();
        std::fs::write(d.join("tpl-codex"), codex_that("good")).unwrap();
        let r = run_night(&home, &mise, "2026-10-27", &|| true);
        assert!(r.failures.is_empty(), "{:?}", r.failures);
        assert_eq!(
            mise::newest_installed(&mise, "codex").as_deref(),
            Some("0.166.0")
        );
        // An install that failed is retried the next night.
        let (d, home) = scratch("install-retried");
        let (mise, log) = fake_mise(&d);
        has(&d, "claude", "2.1.296", "2.1.297");
        std::fs::write(d.join("refused-claude"), "").unwrap();
        run_night(&home, &mise, "2026-10-25", &|| true);
        std::fs::remove_file(d.join("refused-claude")).unwrap();
        let r = run_night(&home, &mise, "2026-10-26", &|| true);
        assert!(r.failures.is_empty(), "{:?}", r.failures);
        assert_eq!(
            log_of(&log)
                .iter()
                .filter(|l| l.starts_with("install") && l.ends_with("claude@2.1.297"))
                .count(),
            2
        );
    }

    /// **An install that fails is told once too** (#2045), as a check that
    /// fails is, and still tried every night: no asset for this machine,
    /// the next night and for the next release alike, is logged and not
    /// told again. One whose reason changes is told.
    #[test]
    fn an_install_that_fails_is_told_once_and_still_tried() {
        let (d, home) = scratch("install-told-once");
        let (mise, log) = fake_mise(&d);
        has(&d, "claude", "2.1.296", "2.1.297");
        std::fs::write(d.join("refused-claude"), "").unwrap();
        let r = run_night(&home, &mise, "2026-10-25", &|| true);
        assert_eq!(r.failures.len(), 1, "{:?}", r.failures);
        let r = run_night(&home, &mise, "2026-10-26", &|| true);
        assert!(r.failures.is_empty(), "told again: {:?}", r.failures);
        assert!(
            r.lines.iter().any(|s| s.contains("so not told again")),
            "{:?}",
            r.lines
        );
        std::fs::write(d.join("new-claude"), "2.1.298\n").unwrap();
        let r = run_night(&home, &mise, "2026-10-27", &|| true);
        assert!(r.failures.is_empty(), "told again: {:?}", r.failures);
        let installs = log_of(&log)
            .iter()
            .filter(|l| l.starts_with("install"))
            .count();
        assert_eq!(installs, 3, "tried each night");
        // **Sizes aren't a reason of their own**: the disk's free space
        // changes from night to night.
        let failed = |seq, reason: &str| vilago_core::toolupdates::Entry {
            seq,
            at: seq,
            kind: Kind::Failed {
                tool: "claude".into(),
                from: "2.1.296".into(),
                to: "2.1.297".into(),
                reason: reason.into(),
                checked: false,
                sha256: None,
            },
        };
        let room = |free: &str| format!("/h/.local has {free} free and this needs about 450 MiB");
        let before = vec![failed(1, &room("120 MiB"))];
        assert!(failed_so_before(
            &before,
            "claude",
            &room("97.5 MiB"),
            false,
            "2.1.296",
            "2.1.298"
        ));
        assert!(
            !failed_so_before(
                &before,
                "claude",
                &room("97.5 MiB"),
                true,
                "2.1.296",
                "2.1.298"
            ),
            "a check's failure isn't an install's"
        );
    }

    /// **A claude that passes both checks is kept** (#1215), as before.
    #[test]
    fn a_claude_that_passes_both_checks_is_kept() {
        let (d, home) = scratch("claude-config");
        let (mise, _) = fake_mise(&d);
        has(&d, "claude", "2.1.296", "2.1.297");
        std::fs::write(d.join("tpl-claude"), claude_that("good")).unwrap();
        let r = run_night(&home, &mise, "2026-10-25", &|| true);
        assert!(r.failures.is_empty(), "{:?}", r.failures);
        assert_eq!(
            mise::newest_installed(&mise, "claude").as_deref(),
            Some("2.1.297")
        );
    }

    /// **A stand-in that answers `--version`, and its own check as `good`
    /// says** (#2025), for a tool checked as `as_`: node and bun print what
    /// `-e` asks, or 41; uv runs a line offline, with the system's Python,
    /// or finds no interpreter; ffmpeg writes a second of silence to the
    /// file it's given, or ten bytes; mxr is [`crate::mail_read::standin_mxr`],
    /// or the one that reads a switch on; any other only answers
    /// `--version`, or fails it, saying why.
    fn a_tool_that(as_: CheckedAs, good: bool) -> String {
        let n = if good { 42 } else { 41 };
        let rest = match as_ {
            CheckedAs::Node | CheckedAs::Bun => format!("[ \"$1\" = -e ] && {{ echo {n}; exit 0; }}\nexit 2"),
            CheckedAs::Uv if good => return uv_that("good"),
            CheckedAs::Uv => "echo 'error: No interpreter found for path `/usr/bin/python3`' >&2\nexit 2".to_string(),
            CheckedAs::Ffmpeg => {
                let len = if good { 16_100 } else { 10 };
                format!("for a; do out=$a; done\nyes | head -c {len} > \"$out\"")
            }
            CheckedAs::Mxr => {
                return crate::mail_read::standin_mxr(if good { "good" } else { "turns-on" })
            }
            _ if good => "exit 0".to_string(),
            _ => return "#!/bin/sh\necho 'it: /lib/x86_64-linux-gnu/libm.so.6: version `GLIBC_2.43'\\'' not found' >&2\nexit 1\n".to_string(),
        };
        let flag = version_flag(match as_ {
            CheckedAs::Ffmpeg => "ffmpeg",
            _ => "",
        });
        format!("#!/bin/sh\n[ \"$1\" = {flag} ] && {{ echo 1.0; exit 0; }}\n[ \"$1\" = --version ] && exit 8\n{rest}\n")
    }

    /// An install at `d`/`home` whose mail is Yuki's, read by mise's newest
    /// mxr, `old` -- a good stand-in, running -- with `new` offered, a
    /// stand-in that's `how`: mxr's tool, and its old binary.
    fn mail_on_an_mxr(
        d: &Path,
        home: &Path,
        mise: &Path,
        new: &str,
        how: &str,
    ) -> (String, PathBuf) {
        let tool = "github:planetaryescape-mxr".to_string();
        let old = d.join("i").join(&tool).join("0.6.251").join("mxr");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        vilago_core::test_support::write_script(&old, &crate::mail_read::standin_mxr("good"))
            .unwrap();
        std::fs::write(d.join(format!("cur-{tool}")), "0.6.251\n").unwrap();
        std::fs::write(d.join(format!("new-{tool}")), format!("{new}\n")).unwrap();
        std::fs::write(d.join(format!("bin-{tool}")), "mxr").unwrap();
        std::fs::write(
            d.join(format!("tpl-{tool}")),
            crate::mail_read::standin_mxr(how),
        )
        .unwrap();
        let account = crate::mail_read::Account {
            key: "yuki".into(),
            email: "yuki@example.com".into(),
            source: crate::mail_read::Source::Fake,
        };
        crate::mail_read::set_up_by_mise_for_test(home, vec![account], mise, &tool);
        crate::mail_read::set_stays_up_for_test(home, std::time::Duration::from_secs(2));
        // A store there already, as an install's is: a new one needs 5 GB
        // free for a first sync, more than a test's folder has.
        let data = home.join("mail").join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("mxr.db"), "").unwrap();
        crate::mail_read::start_reader_for_test(home).unwrap();
        (tool, old)
    }

    /// Each binary a reader was started on at `home`, in turn.
    fn started_by(home: &Path) -> Vec<PathBuf> {
        std::fs::read_to_string(home.join("mail").join("data").join("started-by"))
            .unwrap_or_default()
            .lines()
            .map(PathBuf::from)
            .collect()
    }

    /// **An mxr that passes its check but can't run on the real store is
    /// held, and the one before runs** (#2045): the reader is started on it
    /// twice, then the update holds it, starts the reader on the one before
    /// and tells its person, once. The next night it's removed, and not
    /// tried again; nobody is told again.
    #[test]
    fn an_mxr_that_fails_on_the_real_store_is_held_and_the_old_one_runs() {
        let (d, home) = scratch("mxr-real-store");
        let (mise, log) = fake_mise(&d);
        let (tool, old) = mail_on_an_mxr(&d, &home, &mise, "0.6.260", "fails-on-the-store");
        let new = d.join("i").join(&tool).join("0.6.260").join("mxr");
        let r = run_night(&home, &mise, "2026-11-26", &|| true);
        assert_eq!(r.failures.len(), 1, "{:?}", r.lines);
        let told = &r.failures[0];
        assert!(
            told.starts_with(&format!("{tool} 0.6.260, still on 0.6.251: "))
                && told.contains("passed its check, but mail's reader couldn't run on it")
                && told.contains("migration 42 of the store failed")
                && told.contains("mail is back on 0.6.251"),
            "{told}"
        );
        assert_eq!(
            holds(&home).get(&tool),
            Some(&Hold {
                keep: "0.6.251".into(),
                failed: Some("0.6.260".into()),
                frozen: None,
            })
        );
        assert_eq!(
            mise::newest_installed(&mise, &tool).as_deref(),
            Some("0.6.251")
        );
        assert!(crate::mail_read::reader_runs_for_test(&home));
        assert_eq!(started_by(&home), [old.clone(), new.clone(), new, old]);
        // The next night: removed, its hold lifted, not tried again.
        let r = run_night(&home, &mise, "2026-11-27", &|| true);
        assert!(r.failures.is_empty(), "told again: {:?}", r.failures);
        assert!(
            r.lines
                .iter()
                .any(|l| l.contains(&format!("{tool} 0.6.260 removed now"))),
            "{:?}",
            r.lines
        );
        assert!(
            r.lines
                .iter()
                .any(|l| l.contains("0.6.260 failed its check before; not tried again")),
            "{:?}",
            r.lines
        );
        assert!(holds(&home).is_empty());
        let installs = log_of(&log)
            .iter()
            .filter(|l| l.starts_with("install") && l.ends_with("@0.6.260"))
            .count();
        assert_eq!(installs, 1, "fetched again");
    }

    /// **One whose search stays limited on the real store is held too**
    /// (j2 on #2057): it starts and stays up, but 0.6.195 and later's stdio
    /// daemon never rebuilds an older store's index, so every search there
    /// is "limited while the index is rebuilding", for good. The watch's one
    /// search, unanswered when the watch ends, is a failed start: held, the
    /// one before runs, and its person is told once.
    #[test]
    fn an_mxr_whose_search_stays_limited_on_the_real_store_is_held() {
        let (d, home) = scratch("mxr-limited");
        let (mise, _) = fake_mise(&d);
        let (tool, old) = mail_on_an_mxr(&d, &home, &mise, "0.6.260", "rebuilding-on-the-store");
        let new = d.join("i").join(&tool).join("0.6.260").join("mxr");
        let r = run_night(&home, &mise, "2026-11-26", &|| true);
        assert_eq!(r.failures.len(), 1, "{:?}", r.lines);
        let told = &r.failures[0];
        assert!(
            told.contains("passed its check, but mail's reader couldn't run on it")
                && told.contains("its search stayed limited")
                && told.contains("mail is back on 0.6.251"),
            "{told}"
        );
        assert_eq!(
            holds(&home).get(&tool),
            Some(&Hold {
                keep: "0.6.251".into(),
                failed: Some("0.6.260".into()),
                frozen: None,
            })
        );
        assert!(crate::mail_read::reader_runs_for_test(&home));
        assert_eq!(started_by(&home), [old.clone(), new.clone(), new, old]);
    }

    /// **One that changed the store before it failed is said to have**
    /// (#2045): the one before can't open it either, and its person is told
    /// so, plainly. The store is kept.
    #[test]
    fn an_mxr_that_changed_the_store_before_it_failed_says_so_and_keeps_it() {
        let (d, home) = scratch("mxr-migrated");
        let (mise, _) = fake_mise(&d);
        let (tool, _) = mail_on_an_mxr(&d, &home, &mise, "0.6.260", "migrates");
        let r = run_night(&home, &mise, "2026-11-26", &|| true);
        assert_eq!(r.failures.len(), 1, "{:?}", r.lines);
        let told = &r.failures[0];
        assert!(
            told.contains("0.6.251 can't open your mail store either")
                && told.contains("0.6.260 may have changed it")
                && told.contains("the store is kept as it is"),
            "{told}"
        );
        assert!(!crate::mail_read::reader_runs_for_test(&home));
        assert!(
            home.join("mail").join("data").join("mxr.db").exists(),
            "the store went"
        );
        assert_eq!(
            mise::newest_installed(&mise, &tool).as_deref(),
            Some("0.6.251")
        );
    }

    /// **A uv as 0.13.10 was measured doing what captools asks of it**
    /// (#2045), offline, as `how` says: `good` runs a line with the
    /// system's Python, makes a venv on it (`python3 -m venv`, as uv's
    /// venv has no pip either), and installs a wheel from a folder by
    /// `--require-hashes`, refusing it when the hash isn't the wheel's;
    /// `no-venv` can't make a venv; `any-hash` installs whatever the hash.
    fn uv_that(how: &str) -> String {
        let venv = if how == "no-venv" {
            "echo 'error: Failed to create a virtual environment' >&2; exit 2"
        } else {
            "[ \"$UV_PYTHON\" = /usr/bin/python3 ] || exit 3\n    exec /usr/bin/python3 -m venv --without-pip \"$2\""
        };
        let mismatch = if how == "any-hash" {
            ":"
        } else {
            "echo 'error: Hash mismatch for `vilago-check==1.0`' >&2; exit 1"
        };
        format!(
            r#"#!/bin/sh
[ "$1" = --version ] && {{ echo 'uv 0.13.10'; exit 0; }}
[ "$UV_OFFLINE" = 1 ] || exit 4
case "$1" in
  run)
    [ "$2 $3 $4" = '--no-project --python /usr/bin/python3' ] && {{ echo 42; exit 0; }}
    exit 2 ;;
  venv)
    {venv} ;;
  pip)
    [ "$2 $3" = 'install --python' ] && [ "$5 $6 $7" = '--require-hashes --no-index --find-links' ] && [ "$9" = -r ] || exit 2
    py=$4; whl=$(ls "$8"/*.whl); want=$(sed -n 's/.*--hash=sha256:\([0-9a-f]*\).*/\1/p' "${{10}}")
    [ "$want" = "$(sha256sum "$whl" | cut -d' ' -f1)" ] || {{ {mismatch}; }}
    site=$("$py" -c 'import sysconfig; print(sysconfig.get_paths()["purelib"])')
    exec /usr/bin/python3 -m zipfile -e "$whl" "$site" ;;
esac
exit 2
"#
        )
    }

    /// **uv's check is what captools does with it** (#2045): a venv on the
    /// system's Python, and a wheel installed into it by its hash, offline.
    /// One that runs a line but can't make a venv is refused, and so is one
    /// that installs a wheel whose hash isn't the one asked for.
    #[test]
    fn a_uv_that_cant_make_a_venv_or_ignores_hashes_is_refused() {
        if !Path::new(SYSTEM_PYTHON).is_file() {
            return;
        }
        for (how, says) in [
            ("good", None),
            ("no-venv", Some("uv couldn't make a venv")),
            (
                "any-hash",
                Some("uv installed a wheel whose hash wasn't the one asked for"),
            ),
        ] {
            let (d, home) = scratch(&format!("uv-{how}"));
            let (mise, _) = fake_mise(&d);
            has(&d, "uv", "0.13.9", "0.13.10");
            std::fs::write(d.join("tpl-uv"), uv_that(how)).unwrap();
            let r = run_night(&home, &mise, "2026-11-26", &|| true);
            match says {
                None => {
                    assert!(r.failures.is_empty(), "{how}: {:?}", r.lines);
                    assert_eq!(
                        mise::newest_installed(&mise, "uv").as_deref(),
                        Some("0.13.10")
                    );
                }
                Some(says) => {
                    assert_eq!(r.failures.len(), 1, "{how}: {:?}", r.lines);
                    assert!(r.failures[0].contains(says), "{how}: {:?}", r.failures);
                    assert_eq!(
                        mise::newest_installed(&mise, "uv").as_deref(),
                        Some("0.13.9")
                    );
                }
            }
        }
    }

    /// **Each kind of check refuses a version that fails it, keeps the old
    /// one, and tells its person once** (#2025): node's, bun's, uv's,
    /// ffmpeg's, mxr's and a tool's `--version`, each by its binary, under
    /// the name base's mise gives it. A newer one failing the same way the
    /// next night is logged, and not told again; one that passes is kept,
    /// its sha256 in the record and the line. None of them was approved:
    /// mise's list is what has them updated.
    #[test]
    fn each_kind_of_check_refuses_what_fails_it_and_tells_once() {
        for (tool, bin, as_, says) in [
            ("node", "node", CheckedAs::Node, "node ran a line and printed \"41\", not 42"),
            ("bun", "bun", CheckedAs::Bun, "bun ran a line and printed \"41\", not 42"),
            ("uv", "uv", CheckedAs::Uv, "uv couldn't run a line (exit status: 2): error: No interpreter found"),
            ("github:BtbN-FFmpeg-Builds", "ffmpeg", CheckedAs::Ffmpeg, "ffmpeg encoded a second of silence in 10 bytes"),
            ("github:planetaryescape-mxr", "mxr", CheckedAs::Mxr, "more on than we turn on"),
            ("aqua:stripe-stripe-cli", "stripe", CheckedAs::Other, "`stripe --version` failed (exit status: 1): it: /lib/x86_64-linux-gnu/libm.so.6: version `GLIBC_2.43' not found"),
        ] {
            let (d, home) = scratch(&format!("kind-{bin}"));
            let (mise, _) = fake_mise(&d);
            has(&d, tool, "1.0.0", "1.0.1");
            std::fs::write(d.join(format!("bin-{tool}")), bin).unwrap();
            std::fs::write(d.join(format!("tpl-{tool}")), a_tool_that(as_, false)).unwrap();
            let r = run_night(&home, &mise, "2026-11-26", &|| true);
            assert_eq!(r.failures.len(), 1, "{tool}: {:?}", r.lines);
            assert!(
                r.failures[0].starts_with(&format!("{tool} 1.0.1, still on 1.0.0: ")) && r.failures[0].contains(says),
                "{tool}: {:?}",
                r.failures
            );
            assert_eq!(mise::newest_installed(&mise, tool).as_deref(), Some("1.0.0"), "{tool}");
            assert!(
                records(&home).iter().any(|k| matches!(k,
                    Kind::Failed { tool: t, checked: true, sha256: Some(_), .. } if t == tool)),
                "{tool}: {:?}",
                records(&home)
            );
            // The next night's, failing the same way: logged, not told.
            std::fs::write(d.join(format!("new-{tool}")), "1.0.2\n").unwrap();
            let r = run_night(&home, &mise, "2026-11-27", &|| true);
            assert!(r.failures.is_empty(), "{tool}: told again: {:?}", r.failures);
            assert!(
                r.lines.iter().any(|l| l.contains("1.0.2 failed") && l.contains("so not told again") && l.contains(says)),
                "{tool}: {:?}",
                r.lines
            );
            assert_eq!(mise::newest_installed(&mise, tool).as_deref(), Some("1.0.0"), "{tool}");
            // One that passes is kept.
            std::fs::write(d.join(format!("new-{tool}")), "1.0.3\n").unwrap();
            std::fs::write(d.join(format!("tpl-{tool}")), a_tool_that(as_, true)).unwrap();
            let r = run_night(&home, &mise, "2026-11-28", &|| true);
            assert!(r.failures.is_empty(), "{tool}: {:?}", r.failures);
            assert_eq!(mise::newest_installed(&mise, tool).as_deref(), Some("1.0.3"), "{tool}");
            let sha = sha256_of(&d.join("i").join(tool).join("1.0.3").join(bin)).unwrap();
            assert!(
                r.lines.contains(&format!("{tool} 1.0.0 → 1.0.3, sha256 {sha}")),
                "{tool}: {:?}",
                r.lines
            );
        }
    }

    /// **A failure told before is told again once the reason changes**, or
    /// once the tool has moved since (#2025).
    #[test]
    fn a_failure_is_told_again_when_its_reason_changes_or_the_tool_moved() {
        let failed = |seq, from: &str, to: &str, reason: &str| vilago_core::toolupdates::Entry {
            seq,
            at: seq,
            kind: Kind::Failed {
                tool: "mxr".into(),
                from: from.into(),
                to: to.into(),
                reason: reason.into(),
                checked: true,
                sha256: None,
            },
        };
        let glibc = |v: &str| {
            format!("`mxr --version` failed (exit status: 1): /i/mxr/{v}/mxr: version `GLIBC_2.43' not found")
        };
        let before = vec![failed(1, "0.6.160", "0.6.251", &glibc("0.6.251"))];
        assert!(failed_so_before(
            &before,
            "mxr",
            &glibc("0.6.252"),
            true,
            "0.6.160",
            "0.6.252"
        ));
        assert!(!failed_so_before(
            &before,
            "mxr",
            "its config turns llm.enabled on",
            true,
            "0.6.160",
            "0.6.252"
        ));
        assert!(!failed_so_before(
            &before,
            "other",
            &glibc("0.6.252"),
            true,
            "0.6.160",
            "0.6.252"
        ));
        let mut moved = before.clone();
        moved.push(vilago_core::toolupdates::Entry {
            seq: 2,
            at: 2,
            kind: Kind::Updated {
                tool: "mxr".into(),
                from: "0.6.160".into(),
                to: "0.6.197".into(),
                sha256: None,
            },
        });
        assert!(!failed_so_before(
            &moved,
            "mxr",
            &glibc("0.6.252"),
            true,
            "0.6.197",
            "0.6.252"
        ));
        // `0.6.25` is in `0.6.251`: the longer is taken out first.
        let short = vec![failed(1, "0.6.25", "0.6.251", "at 0.6.251, from 0.6.25")];
        assert!(failed_so_before(
            &short,
            "mxr",
            "at 0.6.252, from 0.6.25",
            true,
            "0.6.25",
            "0.6.252"
        ));
    }

    /// **A tool mise installed after the fact is updated, with no list to
    /// keep** (#2025): installed by hand, never approved, and only in mise's
    /// own list.
    #[test]
    fn a_tool_installed_later_is_picked_up() {
        let (d, home) = scratch("later");
        let (mise, log) = fake_mise(&d);
        has(&d, "claude", "2.1.296", "2.1.296");
        let r = run_night(&home, &mise, "2026-11-26", &|| true);
        assert!(
            !r.lines.iter().any(|l| l.contains("gogcli")),
            "{:?}",
            r.lines
        );
        has(&d, "github:steipete-gogcli", "0.48.0", "0.48.1");
        std::fs::write(d.join("bin-github:steipete-gogcli"), "gog").unwrap();
        let r = run_night(&home, &mise, "2026-11-27", &|| true);
        assert!(
            log_of(&log).contains(&"install --yes github:steipete-gogcli@0.48.1".to_string()),
            "{:?}",
            log_of(&log)
        );
        assert!(
            r.lines
                .iter()
                .any(|l| l.starts_with("github:steipete-gogcli 0.48.0 → 0.48.1, sha256 ")),
            "{:?}",
            r.lines
        );
    }

    /// **A real tool takes its check**, where `VILAGO_CHECK_TOOL` names its
    /// binary (#2025): checked as its name says, confined, with no network.
    /// MEASURED in the image on node, bun, uv, ffmpeg, mxr, stripe, gog and
    /// gh. None is where the suite runs, so it's run by hand.
    #[test]
    #[ignore = "needs a real tool's binary, named by VILAGO_CHECK_TOOL"]
    fn a_real_tool_takes_its_check() {
        let bin = PathBuf::from(std::env::var_os("VILAGO_CHECK_TOOL").expect("a binary"));
        let name = bin.file_name().unwrap().to_string_lossy().into_owned();
        let home = vilago_core::test_support::scratch(&format!("vilago-toolcheck-real-{name}"));
        let p = choose(&name, "real", vec![bin.clone()]);
        let t = std::time::Instant::now();
        let ran = check_picked(&home, &name, &p).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        println!(
            "{name}, checked as {:?} in {:?}: sha256 {}",
            p.as_(),
            t.elapsed(),
            sha256_of(&ran).unwrap()
        );
    }

    /// **A real night, by the real mise** (#2025), where `VILAGO_REAL_NIGHT`
    /// names a home to run it in: every tool mise has, fetched, checked and
    /// kept or refused as a night would. It fetches, so it's run by hand, in
    /// a throwaway container.
    #[test]
    #[ignore = "fetches with the real mise; set VILAGO_REAL_NIGHT and run by hand"]
    fn a_real_night() {
        let home = PathBuf::from(std::env::var_os("VILAGO_REAL_NIGHT").expect("a home"));
        let mise = mise::bin().expect("mise");
        let night = std::env::var("VILAGO_REAL_NIGHT_OF").unwrap_or_else(|_| "2026-11-26".into());
        let r = run_night(&home, &mise, &night, &|| true);
        for l in &r.lines {
            println!("LINE {l}");
        }
        for f in &r.failures {
            println!("TOLD {f}");
        }
        assert!(r.finished);
    }

    /// `tool` installed at `cur`, with `latest` offering `new`.
    fn has(d: &Path, tool: &str, cur: &str, new: &str) {
        let dir = d.join("i").join(tool).join(cur);
        std::fs::create_dir_all(&dir).unwrap();
        vilago_core::test_support::write_script(
            &dir.join(tool),
            &format!("#!/bin/sh\necho {cur}\n"),
        )
        .unwrap();
        std::fs::write(d.join(format!("cur-{tool}")), format!("{cur}\n")).unwrap();
        std::fs::write(d.join(format!("new-{tool}")), format!("{new}\n")).unwrap();
    }

    fn log_of(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn records(home: &Path) -> Vec<Kind> {
        ToolUpdates::open(home)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .map(|e| e.kind)
            .collect()
    }

    fn scratch(tag: &str) -> (PathBuf, PathBuf) {
        let d = vilago_core::test_support::scratch(&format!("vilago-toolupdate-{tag}"));
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        (d, home)
    }

    #[test]
    fn a_newer_version_is_installed_checked_and_recorded() {
        let (d, home) = scratch("newer");
        let (mise, log) = fake_mise(&d);
        has(&d, "claude", "2.1.288", "2.1.289");
        let r = run_night(&home, &mise, "2026-10-07", &|| true);
        assert!(r.finished, "{:?}", r.lines);
        assert!(r.failures.is_empty(), "{:?}", r.failures);
        assert!(
            log_of(&log).contains(&"install --yes claude@2.1.289".to_string()),
            "{:?}",
            log_of(&log)
        );
        let sha = sha256_of(&d.join("i/claude/2.1.289/claude")).unwrap();
        assert!(
            r.lines
                .contains(&format!("claude 2.1.288 → 2.1.289, sha256 {sha}")),
            "{:?}",
            r.lines
        );
        assert_eq!(
            records(&home),
            [
                Kind::Updated {
                    tool: "claude".into(),
                    from: "2.1.288".into(),
                    to: "2.1.289".into(),
                    sha256: Some(sha),
                },
                Kind::Ran {
                    night: "2026-10-07".into()
                }
            ]
        );
        assert_eq!(
            mise::newest_installed(&mise, "claude").as_deref(),
            Some("2.1.289"),
            "and no longer held back once it passed"
        );
    }

    /// **A new version that fails its check is removed**, the tool stays on
    /// the old one, and the failure is what a person is told.
    #[test]
    fn a_version_that_fails_its_check_is_removed_and_said() {
        let (d, home) = scratch("broken");
        let (mise, log) = fake_mise(&d);
        has(&d, "codex", "0.155.1", "0.156.0");
        std::fs::write(d.join("broken-codex"), b"").unwrap();
        let r = run_night(&home, &mise, "2026-10-07", &|| true);
        assert!(
            log_of(&log).contains(&"uninstall codex@0.156.0".to_string()),
            "{:?}",
            log_of(&log)
        );
        assert_eq!(
            mise::newest_installed(&mise, "codex").as_deref(),
            Some("0.155.1")
        );
        assert_eq!(r.failures.len(), 1, "{:?}", r.failures);
        assert!(
            r.failures[0].contains("codex 0.156.0") && r.failures[0].contains("still on 0.155.1"),
            "{:?}",
            r.failures
        );
        assert!(matches!(&records(&home)[0], Kind::Failed { tool, .. } if tool == "codex"));
    }

    /// **mise's words come last, and each failure has its own line**: a
    /// failure's reason ends in mise's quoted lines, so the harness's own
    /// words written after them -- the version a tool is still on, the next
    /// tool that failed -- would read as mise's.
    #[test]
    fn what_mise_said_comes_last_and_alone_in_its_quote() {
        let (d, home) = scratch("refused");
        let (mise, _) = fake_mise(&d);
        has(&d, "codex", "0.155.1", "0.156.0");
        has(&d, "gh", "2.80.0", "2.81.0");
        vilago_core::Installs::open(&home)
            .unwrap()
            .installed_ok(1, "gh", "2.80.0")
            .unwrap();
        std::fs::write(d.join("refused-codex"), b"").unwrap();
        std::fs::write(d.join("refused-gh"), b"").unwrap();
        let r = run_night(&home, &mise, "2026-10-07", &|| true);
        assert_eq!(r.failures.len(), 2, "{:?}", r.failures);
        let text = failure_text("j1", &r.failures);
        let log = r.lines.join("\n");
        for l in text.split('\n').chain(log.split('\n')) {
            if l.starts_with("  > ") {
                assert!(
                    l.ends_with("no asset for linux-x64"),
                    "the harness's words in mise's quote: {l:?}\n{text}\n{log}"
                );
            }
        }
        for own in [
            "codex 0.156.0",
            "still on 0.155.1",
            "gh 2.81.0",
            "still on 2.80.0",
        ] {
            assert!(
                text.split('\n')
                    .any(|l| !l.starts_with("  > ") && l.contains(own)),
                "{own:?} is not on a line of the harness's own: {text}"
            );
        }
    }

    #[test]
    fn a_current_tool_is_left_alone() {
        let (d, home) = scratch("current");
        let (mise, log) = fake_mise(&d);
        has(&d, "claude", "2.1.289", "2.1.289");
        let r = run_night(&home, &mise, "2026-10-07", &|| true);
        assert!(r.finished);
        assert!(!log_of(&log).iter().any(|l| l.starts_with("install")));
        assert!(r.lines.contains(&"claude is current (2.1.289)".to_string()));
    }

    /// **Not idle: nothing is installed, and the night is not recorded**, so
    /// a later tick in the window tries again.
    #[test]
    fn a_busy_install_is_not_updated() {
        let (d, home) = scratch("busy");
        let (mise, log) = fake_mise(&d);
        has(&d, "claude", "2.1.288", "2.1.289");
        let r = run_night(&home, &mise, "2026-10-07", &|| false);
        assert!(!r.finished);
        assert!(!log_of(&log).iter().any(|l| l.starts_with("install")));
        assert!(records(&home).is_empty());
    }

    /// **A tool a person approved** is updated too, and #869's reinstall then
    /// names the updated version.
    #[test]
    fn an_approved_tool_is_updated_and_reinstalled_at_its_new_version() {
        let (d, home) = scratch("approved");
        let (mise, _) = fake_mise(&d);
        has(&d, "gh", "2.80.0", "2.81.0");
        vilago_core::Installs::open(&home)
            .unwrap()
            .installed_ok(1, "gh", "2.80.0")
            .unwrap();
        let r = run_night(&home, &mise, "2026-10-07", &|| true);
        assert!(
            r.lines
                .iter()
                .any(|l| l.starts_with("gh 2.80.0 → 2.81.0, sha256 ")),
            "{:?}",
            r.lines
        );

        // The files are lost, as a container replacement once lost rust's.
        std::fs::remove_dir_all(d.join("i/gh")).unwrap();
        std::fs::create_dir_all(d.join("after")).unwrap();
        let (mise2, log2) = fake_mise(&d.join("after"));
        let said = crate::turn::reinstall_lost_tools(&home, &mise2);
        assert!(
            log_of(&log2).contains(&"install --yes gh@2.81.0".to_string()),
            "{:?} {said:?}",
            log_of(&log2)
        );
    }

    #[test]
    fn versions_older_than_the_newest_two_are_pruned() {
        let (d, home) = scratch("prune");
        let (mise, log) = fake_mise(&d);
        has(&d, "claude", "2.1.288", "2.1.288");
        let store = ToolUpdates::open(&home).unwrap();
        for (from, to) in [("2.1.286", "2.1.287"), ("2.1.287", "2.1.288")] {
            store
                .record(Kind::Updated {
                    tool: "claude".into(),
                    from: from.into(),
                    to: to.into(),
                    sha256: None,
                })
                .unwrap();
        }
        let r = run_night(&home, &mise, "2026-10-07", &|| true);
        let calls = log_of(&log);
        assert!(
            calls.contains(&"uninstall claude@2.1.286".to_string()),
            "{calls:?}"
        );
        assert!(
            !calls.contains(&"uninstall claude@2.1.287".to_string()),
            "the previous stays"
        );
        assert!(r.lines.contains(&"pruned claude 2.1.286".to_string()));
    }

    #[test]
    fn idle_is_no_turn_no_owed_work_and_no_held_process() {
        let home = PathBuf::from("/h");
        let other = PathBuf::from("/other");
        let ours = (home.clone(), MARKER.to_string());
        assert!(
            idle_from(&home, std::slice::from_ref(&ours), false, true),
            "its own marker"
        );
        assert!(
            idle_from(&home, &[(other, "j1".into())], false, true),
            "another home"
        );
        assert!(
            !idle_from(&home, &[(home.clone(), "j1".into())], false, true),
            "a turn"
        );
        assert!(!idle_from(&home, &[], true, true), "owed work");
        assert!(!idle_from(&home, &[], false, false), "a held process");
    }
}

/// **A version check ends what it started** (E3 on #1539).
#[cfg(test)]
mod a_version_check {
    use super::*;
    use std::time::{Duration, Instant};

    /// Whether the process whose pid is in `pidfile` has gone, within 5 s
    /// (#2100: `vilago_core::test_support::gone_within`).
    fn gone(pidfile: &Path) -> bool {
        let pid: u32 = std::fs::read_to_string(pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        vilago_core::test_support::gone_within(pid, Duration::from_secs(5))
    }

    /// At its deadline the whole group is killed, not only its leader -- a
    /// node it forked ran on -- and when it answers, what it left running
    /// is ended too.
    #[test]
    fn a_version_check_ends_what_it_started() {
        let d = vilago_core::test_support::scratch("version-forks");
        for (name, rest, answers) in [
            ("answers", "echo 1.0\n", true),
            ("hangs", "exec sleep 30\n", false),
        ] {
            let bin = d.join(name);
            // In its check's folder: all it may write (#2013).
            let dir = d.join(format!("check-{name}"));
            std::fs::create_dir_all(dir.join("home")).unwrap();
            let helper = dir.join(format!("helper-{name}"));
            vilago_core::test_support::write_script(
                &bin,
                &format!(
                    "#!/bin/sh\nsleep 30 &\necho $! > '{}'\n{rest}",
                    helper.display()
                ),
            )
            .unwrap();
            let started = Instant::now();
            let got = answers_version_within(&bin, name, &dir, Duration::from_secs(1));
            assert_eq!(got.is_ok(), answers, "{name}: {got:?}");
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{name}: {:?}",
                started.elapsed()
            );
            assert!(gone(&helper), "{name}: what it started outlived it");
        }
    }
}
