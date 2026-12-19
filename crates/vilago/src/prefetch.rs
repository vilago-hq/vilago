//! **Claude Code and codex, fetched in the background** (#809).
//!
//! Yuki, 2026-10-04: "to speed up configuration maybe we do a background
//! install of Claude code and codex as part of the initial setup so that
//! they're already on disk by the time the user may request a new AI provider
//! configuration." MEASURED on home that day: a first "add provider claude"
//! waited 9.1 s on a 108.7 MB download before the sign-in link could go out,
//! and a slower line waits in proportion.
//!
//! **The trade, made on purpose.** `deploy/Containerfile` keeps both out of
//! the image so an install pays for a CLI only when it configures one (#252).
//! This keeps the image as it is and spends about 577 MB of the volume (223 MB
//! and 354 MB installed, MEASURED 2026-09-24) whether or not either is used.
//!
//! - **Never in anybody's way.** A thread of its own, a minute after start,
//!   at low CPU priority, one tool after the other. A turn, the invite and
//!   setup never wait for it.
//! - **A convenience, so it gives up quietly.** No mise, or not room for twice
//!   the install ([`vilago_core::mise::needs`]): one line, and a later "add
//!   Claude" fetches it then, or says why it cannot.
//! - **One fetch of a tool at a time** ([`one_at_a_time`]): somebody adding
//!   Claude while this is fetching it waits for this fetch rather than start
//!   a second `mise install` of the same tool, and is told it is still
//!   downloading ([`is_fetching`]).
//! - **Never cut halfway, never left half there** (deploy's review): the
//!   install holds `in-flight/.prefetch`, so a deploy waits for it rather
//!   than cut it, and the new version is uninstalled unless it passes
//!   `toolupdate::check`. Mise names a version as installed while its
//!   directory is still empty (#880's measurement), so a cut install would
//!   otherwise stay in the volume looking like one. The check runs
//!   `--version`, what a turn passes the tool, and, where a Claude Code judge
//!   is on, what the supersession judge passes claude.
//! - **Kept current by the nightly update** (#808), like everything mise
//!   installs.

use anyhow::Result;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The in-flight marker held while a tool is installed, so a deploy refuses
/// rather than cutting it: named like the tool update's, with a dot so no
/// agent can share it.
pub(crate) const MARKER: &str = ".prefetch";

/// **One tool, installed and proved, or not at all.** Holds `marker` in
/// flight for the whole install -- [`MARKER`] for the background fetch,
/// `.install-<tool>` for one somebody asked for -- refuses without room for
/// twice the install, takes mise's latest version, and keeps it only if it
/// passes [`crate::toolupdate::check`] -- `--version`; for claude and codex
/// what a turn passes them; and for claude, where a Claude Code judge is on,
/// what the supersession judge passes it -- otherwise it is uninstalled and
/// the reason returned.
pub(crate) fn fetch_one(home: &Path, mise: &Path, tool: &str, marker: &str) -> Result<PathBuf> {
    let _marker = crate::work::InFlight::mark(home, &vilago_core::AgentId(marker.into()));
    vilago_core::mise::room_for(
        &vilago_core::mise::install_target(home),
        vilago_core::mise::needs(tool),
    )?;
    let v = vilago_core::mise::latest_available(mise, tool)
        .ok_or_else(|| anyhow::anyhow!("mise does not know a tool called {tool}"))?;
    let proved = vilago_core::mise::install(mise, tool, &v)
        .and_then(|()| crate::toolupdate::check(home, mise, tool, &v).map(|_| ()));
    if let Err(e) = proved {
        // **Said as it is**: removed only when the removal worked.
        let removed = match vilago_core::mise::uninstall(mise, tool, &v) {
            Ok(()) => "and was removed",
            Err(u) => {
                println!("vilago: {tool} {v} could not be removed after failing: {u:#}");
                "and could not be removed"
            }
        };
        return Err(e.context(format!("{tool} {v} did not pass, {removed}")));
    }
    vilago_core::mise::which_version(mise, tool, &v)
        .ok_or_else(|| anyhow::anyhow!("{tool} {v} installed but its binary cannot be found"))
}

/// The binary of `tool` as installed now, if it is.
fn installed_binary(mise: &Path, tool: &str) -> Option<PathBuf> {
    vilago_core::mise::newest_installed(mise, tool)
        .and_then(|v| vilago_core::mise::which_version(mise, tool, &v))
}

/// **The binary `provider` needs, fetched and proved if it is not here**
/// (deploy, after #907): what adding Claude from chat and `setup` use in place
/// of `mise::ensure`. They install outside any turn too, so a deploy could cut
/// them as it could the background fetch, and leave a version mise calls
/// installed in an empty directory. Callers hold [`one_at_a_time`].
pub(crate) fn ensure_proved(
    home: &Path,
    mise: &Path,
    tool: &str,
    provider: &str,
) -> Result<PathBuf> {
    if let Some(p) = installed_binary(mise, tool) {
        return Ok(p);
    }
    println!(
        "vilago: provider {provider:?} needs {tool}; fetching it with mise ({})",
        match vilago_core::mise::installed_size(tool) {
            Some(n) => format!("about {}", vilago_core::mise::human(n)),
            None => "size not known before download".to_string(),
        }
    );
    let p = fetch_one(home, mise, tool, &format!(".install-{tool}"))?;
    println!(
        "vilago: {tool} is at {} (for provider {provider:?})",
        p.display()
    );
    Ok(p)
}

/// What is fetched, in order: the smaller first.
pub(crate) const TOOLS: &[&str] = &["claude", "codex"];

/// How long after start the fetch begins: boot's own work goes first.
const AFTER_START: std::time::Duration = std::time::Duration::from_secs(60);

/// **One lock per tool, made the first time it's named** (#1040): two tools'
/// fetches never wait on each other, and a test's own name shares no lock.
/// Every name but `claude` and `codex` used to share one. Each lock lives for
/// the process; there are a handful of tools.
fn lock_of(tool: &str) -> &'static Mutex<()> {
    static LOCKS: std::sync::OnceLock<
        Mutex<std::collections::HashMap<String, &'static Mutex<()>>>,
    > = std::sync::OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    locks
        .entry(tool.to_owned())
        .or_insert_with(|| Box::leak(Box::new(Mutex::new(()))))
}

/// **Run `f` as the one fetch of `tool` in this process.** A second caller
/// waits for the first to finish; `ensure` then finds the tool installed and
/// fetches nothing.
pub(crate) fn one_at_a_time<R>(tool: &str, f: impl FnOnce() -> R) -> R {
    let _held = lock_of(tool).lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// Whether a fetch of `tool` is running now, so a person can be told it is
/// still downloading rather than that it is starting.
pub(crate) fn is_fetching(tool: &str) -> bool {
    matches!(
        lock_of(tool).try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    )
}

/// What one tool came to.
#[derive(Debug, PartialEq)]
pub(crate) enum Came {
    AlreadyThere,
    Fetched,
    Skipped(String),
}

/// **Each of [`TOOLS`] not yet installed, fetched one after the other.** The
/// install check and the fetch are passed in: production passes mise's,
/// and a test passes its own rather than a fake mise.
pub(crate) fn fetch_missing(
    installed: impl Fn(&str) -> bool,
    fetch: impl Fn(&str) -> Result<PathBuf>,
) -> Vec<(&'static str, Came)> {
    let mut out = Vec::new();
    for tool in TOOLS {
        let came = one_at_a_time(tool, || {
            if installed(tool) {
                return Came::AlreadyThere;
            }
            let started = std::time::Instant::now();
            match fetch(tool) {
                Ok(p) => {
                    println!(
                        "vilago: fetched {tool} in the background in {:.0}s, at {} (#809)",
                        started.elapsed().as_secs_f32(),
                        p.display()
                    );
                    Came::Fetched
                }
                Err(e) => {
                    let why = format!("{e:#}");
                    println!("vilago: did not fetch {tool} in the background: {why}");
                    Came::Skipped(why)
                }
            }
        });
        out.push((*tool, came));
    }
    out
}

/// **Start the background fetch** (#809), once, from `serve`. Returns at
/// once. Nothing happens without a mise to fetch with.
pub(crate) fn start(home: &Path) {
    let home = home.to_path_buf();
    std::thread::spawn(move || {
        std::thread::sleep(AFTER_START);
        let Some(mise) = vilago_core::mise::bin() else {
            println!("vilago: no mise, so claude and codex are fetched only when needed");
            return;
        };
        // **Low priority, for this thread and what it starts.** Linux keeps a
        // nice value per thread, and a child inherits its parent thread's,
        // so the `mise install` this runs is niced too.
        // SAFETY: `setpriority` on the calling thread (`who` 0), no pointers.
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
        }
        fetch_missing(
            |tool| installed_binary(&mise, tool).is_some(),
            |tool| fetch_one(&home, &mise, tool, MARKER),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mise keeping state in `d`, as the tool update's tests' does: `new-<tool>`
    /// is what `latest` offers, `broken-<tool>` makes the installed binary fail
    /// `--version`, `stall-<tool>` makes its install hang, `slow-<tool>` makes
    /// `latest` take 1.5 s, as a loaded gate's did (#2065), and every call is
    /// logged with whether the marker was held.
    fn stub_mise(d: &Path, home: &Path) -> (PathBuf, PathBuf) {
        let log = d.join("mise.log");
        let mise = d.join("mise");
        let script = r#"#!/bin/sh
held=no; ls -A "HOME/in-flight/" 2>/dev/null | grep -q . && held=$(ls -A "HOME/in-flight/" | tr '\n' ',')
echo "$* marker=$held" >> "LOG"
D="DIR"
spec() { if [ "$2" = "--yes" ]; then echo "$3"; else echo "$2"; fi; }
case "$1" in
  latest) [ -f "$D/slow-$2" ] && sleep 1.5
    if [ "$3" = "--installed" ]; then cat "$D/cur-$2" 2>/dev/null; else cat "$D/new-$2" 2>/dev/null; fi ;;
  install)
    s=$(spec "$@"); t=${s%@*}; v=${s##*@}
    if [ -f "$D/stall-$t" ]; then exec sleep 30; fi
    mkdir -p "$D/i/$t/$v"
    if [ -f "$D/broken-$t" ]; then printf '#!/bin/sh\nexit 3\n' > "$D/i/$t/$v/$t"
    elif [ -f "$D/tpl-$t" ]; then cp "$D/tpl-$t" "$D/i/$t/$v/$t"
    else printf '#!/bin/sh\necho %s\n' "$v" > "$D/i/$t/$v/$t"; fi
    chmod +x "$D/i/$t/$v/$t" ;;
  uninstall) t=${2%@*}; v=${2##*@}; rm -rf "$D/i/$t/$v" ;;
  bin-paths) t=${2%@*}; v=${2##*@}; [ -d "$D/i/$t/$v" ] && echo "$D/i/$t/$v" ;;
  which) t=$2; v=${3##*@}; if [ -x "$D/i/$t/$v/$t" ]; then echo "$D/i/$t/$v/$t"; else exit 1; fi ;;
  *) exit 1 ;;
esac
"#
        .replace("LOG", &log.display().to_string())
        .replace("DIR", &d.display().to_string())
        .replace("HOME", &home.display().to_string());
        vilago_core::test_support::write_script(&mise, &script).unwrap();
        // **A claude that answers every check** (deploy's review of #1314,
        // B1): one that only echoed its version failed the judge's.
        std::fs::write(d.join("tpl-claude"), crate::toolupdate::claude_that("good")).unwrap();
        (mise, log)
    }

    /// **Installed under the marker, kept when it answers, removed when it
    /// does not** (deploy's review of #907).
    #[test]
    fn a_fetch_holds_the_marker_and_keeps_only_a_version_that_answers() {
        let d = vilago_core::test_support::scratch("prefetch-stub");
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let (mise, log) = stub_mise(&d, &home);
        std::fs::write(d.join("new-claude"), "2.1.290").unwrap();
        let p = fetch_one(&home, &mise, "claude", MARKER).unwrap();
        assert!(p.ends_with("claude/2.1.290/claude"), "{}", p.display());
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("install --yes claude@2.1.290 marker=.prefetch,"),
            "{calls}"
        );
        assert!(
            !home.join("in-flight").join(MARKER).exists(),
            "the marker outlived the fetch"
        );

        std::fs::write(d.join("new-codex"), "0.160.0").unwrap();
        std::fs::write(d.join("broken-codex"), "").unwrap();
        let e = fetch_one(&home, &mise, "codex", MARKER).unwrap_err();
        assert!(
            format!("{e:#}").contains("did not pass, and was removed"),
            "{e:#}"
        );
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("uninstall codex@0.160.0 marker=.prefetch,"),
            "{calls}"
        );
        assert!(
            !d.join("i/codex/0.160.0").exists(),
            "the broken version was left"
        );
    }

    /// **A stalled install fails by its deadline and gives its marker back**
    /// (C6 on #1539): it held `in-flight/` for good, so every deploy, and
    /// every later night's update, refused. **Only the install meets the
    /// short deadline** (#2065): under a loaded gate the stand-in's `mise
    /// latest`, the step before, took over the second too, and the fetch
    /// failed there instead; so here it takes 1.5 s.
    #[test]
    fn a_stalled_install_fails_by_its_deadline_and_gives_back_its_marker() {
        let d = vilago_core::test_support::scratch("prefetch-stalled");
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let (mise, _) = stub_mise(&d, &home);
        std::fs::write(d.join("new-claude"), "2.1.292").unwrap();
        std::fs::write(d.join("stall-claude"), "").unwrap();
        std::fs::write(d.join("slow-claude"), "").unwrap();
        let started = std::time::Instant::now();
        let e =
            vilago_core::mise::install_within_for_a_test(std::time::Duration::from_secs(1), || {
                fetch_one(&home, &mise, "claude", MARKER)
            })
            .unwrap_err();
        assert!(format!("{e:#}").contains("no answer within 1 s"), "{e:#}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        assert!(
            !home.join("in-flight").join(MARKER).exists(),
            "the marker outlived the install"
        );
    }

    /// **An install somebody asked for is guarded the same way** (deploy,
    /// after #907): what is there is used as it is, and what is not is
    /// fetched under `.install-<tool>`.
    #[test]
    fn an_asked_for_install_is_used_or_fetched_under_its_own_marker() {
        let d = vilago_core::test_support::scratch("prefetch-asked");
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let (mise, log) = stub_mise(&d, &home);
        std::fs::write(d.join("new-claude"), "2.1.291").unwrap();
        let p = ensure_proved(&home, &mise, "claude", "claude-yuki").unwrap();
        assert!(p.ends_with("claude/2.1.291/claude"), "{}", p.display());
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("install --yes claude@2.1.291 marker=.install-claude,"),
            "{calls}"
        );
        assert!(!home.join("in-flight").join(".install-claude").exists());
        // Installed now: used as it is, nothing fetched.
        std::fs::write(d.join("cur-claude"), "2.1.291").unwrap();
        let before = calls.lines().filter(|l| l.starts_with("install")).count();
        ensure_proved(&home, &mise, "claude", "claude-yuki").unwrap();
        let after = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            after.lines().filter(|l| l.starts_with("install")).count(),
            before,
            "{after}"
        );
    }

    /// **What is installed is left; what is not is fetched; a refusal skips
    /// that tool and the next is still tried** (#809).
    #[test]
    fn each_missing_tool_is_fetched_and_a_refusal_skips_only_it() {
        let asked = Mutex::new(Vec::new());
        let came = fetch_missing(
            |tool| tool == "codex",
            |tool| {
                asked.lock().unwrap().push(tool.to_string());
                Ok(PathBuf::from(format!("/m/{tool}")))
            },
        );
        assert_eq!(
            came,
            [("claude", Came::Fetched), ("codex", Came::AlreadyThere)]
        );
        assert_eq!(*asked.lock().unwrap(), ["claude"]);

        let came = fetch_missing(
            |_| false,
            |tool| {
                if tool == "claude" {
                    anyhow::bail!("/data has 100 MiB free and this needs about 446 MiB")
                }
                Ok(PathBuf::from("/m/codex"))
            },
        );
        assert!(matches!(&came[0], ("claude", Came::Skipped(w)) if w.contains("free")));
        assert_eq!(came[1], ("codex", Came::Fetched));
    }

    /// **A fetch of one tool doesn't make another look fetching** (#1040):
    /// each tool has its own lock. Every name but `claude` and `codex` shared
    /// one, so a test's own name still met setup's fetches, and the test
    /// below, which used `codex`, met `codexlogin`'s and the background
    /// fetch's, and failed under load when one held it at its last check.
    #[test]
    fn a_fetch_of_one_tool_does_not_make_another_look_fetching() {
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let held = std::thread::spawn(move || {
            one_at_a_time("prefetch-test-one", || {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            })
        });
        started_rx.recv().unwrap();
        assert!(is_fetching("prefetch-test-one"));
        assert!(
            !is_fetching("prefetch-test-another"),
            "two tools share a lock"
        );
        go_tx.send(()).unwrap();
        held.join().unwrap();
    }

    /// **One fetch of a tool at a time**: while one runs, it is seen as
    /// running, and a second waits for it rather than start its own.
    #[test]
    fn a_second_fetch_of_a_tool_waits_for_the_first() {
        // A tool name of the test's own, so no other test shares its lock
        // (#1040: it was `codex`, which `codexlogin` and the background fetch
        // take too).
        let tool = "prefetch-test-second";
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let first = std::thread::spawn(move || {
            one_at_a_time(tool, || {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
                "first"
            })
        });
        started_rx.recv().unwrap();
        assert!(is_fetching(tool));
        let order = std::sync::Arc::new(Mutex::new(Vec::new()));
        let o = order.clone();
        let second =
            std::thread::spawn(move || one_at_a_time(tool, || o.lock().unwrap().push("second")));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            order.lock().unwrap().is_empty(),
            "the second ran while the first held it"
        );
        order.lock().unwrap().push("first done");
        go_tx.send(()).unwrap();
        assert_eq!(first.join().unwrap(), "first");
        second.join().unwrap();
        assert_eq!(*order.lock().unwrap(), ["first done", "second"]);
        assert!(!is_fetching(tool));
    }
}
