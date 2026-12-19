//! For this workspace's tests. Nothing in the harness uses it.

use std::path::{Path, PathBuf};

mod smtp_sink;
pub use smtp_sink::{Caught, SmtpSink};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// **Where a source file's code ends**: at its first `#[cfg(test)]` that
/// opens an inline module, whatever its visibility -- not at a `#[cfg(test)]`
/// on a function, a field or a `mod x;` declaration, after which the file's
/// code goes on (#514, #683).
pub fn code_ends(f: &str) -> usize {
    f.match_indices("\n#[cfg(test)]\n")
        .map(|(at, _)| at + 1)
        .find(|&at| f[at..].lines().nth(1).is_some_and(opens_a_module))
        .unwrap_or(f.len())
}

/// **A source file without its inline test modules** (#683): each
/// `#[cfg(test)]` in the first column that opens an inline module is left
/// out with the module, up to the `}` rustfmt closes it with in the first
/// column, and the code after it is kept. Cut at the first such module, as
/// [`code_ends`] does, the guards could not see 1,146 lines of code in 7
/// files that come after one (MEASURED 2026-10-03), among them `task.rs`'s
/// `fold_rows` and `turn_spawned.rs`'s `grant_person_capabilities`.
pub fn without_test_modules(f: &str) -> String {
    let mut out = String::with_capacity(f.len());
    let mut lines = f.split_inclusive('\n').peekable();
    while let Some(l) = lines.next() {
        let opens_tests = l.trim_end() == "#[cfg(test)]"
            && lines.peek().is_some_and(|n| opens_a_module(n.trim_end()));
        if opens_tests {
            for skipped in lines.by_ref() {
                if skipped.trim_end() == "}" {
                    break;
                }
            }
            continue;
        }
        out.push_str(l);
    }
    out
}

/// Whether `line` opens an inline module: `mod x {`, with any visibility.
pub fn opens_a_module(line: &str) -> bool {
    let l = line.trim_start();
    let l = match l.strip_prefix("pub") {
        Some(r) if r.starts_with(' ') => r.trim_start(),
        Some(r) if r.starts_with('(') => r.split_once(')').map_or(l, |(_, r)| r.trim_start()),
        _ => l,
    };
    l.starts_with("mod ") && l.ends_with(" {")
}

/// **Every production source file in the workspace, without its test
/// modules** (#683), for the tests that read the source to forbid something.
///
/// Every `.rs` under every crate's `src/`, read from disk when the test runs,
/// so a file added later is read too. Two guards had their own reading: one a
/// hand-kept list of 29 files, which left out among others `keycard.rs`,
/// `agentcard.rs`, `handoff.rs` and `providers.rs` -- the files that write
/// keys and credentials; the other cut each file at its first `#[cfg(test)]`
/// of any kind, which hid 4,133 lines of code that come after a
/// `#[cfg(test)]` on one item. A test that searches what it cannot see passes.
///
/// **A module compiled only for tests** -- `#[cfg(test)] mod x;` in the file
/// that declares it -- is left out whole, and an inline one is left out
/// wherever it is in the file ([`without_test_modules`]).
pub fn production_sources() -> Vec<(PathBuf, String)> {
    production_sources_in(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the crates directory"),
    )
}

/// [`production_sources`] for the crates under `crates`: each one's `src/`,
/// judged on the path below `crates`, so where the checkout lives does not
/// change what is read.
pub fn production_sources_in(crates: &Path) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    let mut dirs = vec![crates.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).expect("a source directory").flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n != "target") {
                    dirs.push(p);
                }
            } else if p.extension().is_some_and(|x| x == "rs")
                // **Under a crate's own `src/`, judged from the crates
                // directory down** (deploy, reviewing #700): the absolute path
                // of a checkout under `~/src/` has a `src` in it for every
                // file, so `crates/*/tests/` was read as production code.
                && p.strip_prefix(crates)
                    .is_ok_and(|r| r.components().any(|c| c.as_os_str() == "src"))
            {
                files.push(p);
            }
        }
    }
    files.sort();
    let text: Vec<(PathBuf, String)> = files
        .into_iter()
        .map(|p| {
            let t = std::fs::read_to_string(&p).expect("a source file");
            (p, t)
        })
        .collect();
    let test_only: std::collections::BTreeSet<PathBuf> = text
        .iter()
        .flat_map(|(p, t)| test_only_modules(p, t))
        .collect();
    text.into_iter()
        .filter(|(p, _)| !test_only.contains(p))
        .map(|(p, t)| {
            let code = without_test_modules(&t);
            (p, code)
        })
        .collect()
}

/// **One call made in production code**: the file it is in, under the
/// crates directory (`vilago/src/keycard.rs`), its crate, and the function.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Site {
    pub file: String,
    pub krate: String,
    /// The function the call is in, or empty outside any.
    pub function: String,
    pub call: &'static str,
}

/// **Every place each of `calls` is made in the workspace's production code**
/// (#683): one [`Site`] per occurrence, read from [`production_sources`] with
/// comment lines left out.
///
/// A call is credited to the function it is in: the last `fn` declared
/// above it, whatever its visibility and whether `const`, `async` or
/// `unsafe`, until a `}` in the first column ends the item. A function's own
/// declaration is not a call of it. Keyed by function, a list of callers
/// stays as it is when a function moves to another file of its crate, and a
/// new caller or a renamed one still changes it.
pub fn production_calls(calls: &[&'static str]) -> Vec<Site> {
    production_calls_in(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the crates directory"),
        calls,
    )
}

/// [`production_calls`] for the crates under `crates`.
pub fn production_calls_in(crates: &Path, calls: &[&'static str]) -> Vec<Site> {
    let mut sites = Vec::new();
    for (p, code) in production_sources_in(crates) {
        let file = p
            .strip_prefix(crates)
            .expect("under the crates directory")
            .display()
            .to_string();
        let krate = file.split('/').next().unwrap_or_default().to_string();
        let mut function = String::new();
        for line in code.lines() {
            if line.starts_with('}') {
                function.clear();
            }
            let t = line.trim_start();
            if t.starts_with("//") {
                continue;
            }
            if let Some(name) = declares_fn(t) {
                function = name.to_string();
            }
            for &call in calls {
                let n = t.matches(call).count() - t.matches(&format!("fn {call}")).count();
                for _ in 0..n {
                    sites.push(Site {
                        file: file.clone(),
                        krate: krate.clone(),
                        function: function.clone(),
                        call,
                    });
                }
            }
        }
    }
    sites
}

/// The name of the function `line` declares, with any visibility and any of
/// `const`, `async` and `unsafe` before `fn`.
fn declares_fn(line: &str) -> Option<&str> {
    let mut t = match line.strip_prefix("pub") {
        Some(r) if r.starts_with(' ') => r.trim_start(),
        Some(r) if r.starts_with('(') => r.split_once(')').map_or(line, |(_, r)| r.trim_start()),
        _ => line,
    };
    for q in ["const ", "async ", "unsafe "] {
        t = t.strip_prefix(q).unwrap_or(t);
    }
    let rest = t.strip_prefix("fn ")?;
    rest.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()
        .filter(|n| !n.is_empty())
}

/// The files of the modules `path` declares as `#[cfg(test)] mod x;`, and as
/// `#[cfg(test)] #[path = "p"] mod x;` (#1576), whose `p` is from the
/// declaring file's own directory.
fn test_only_modules(path: &Path, text: &str) -> Vec<PathBuf> {
    let dir = match path.file_name().and_then(|n| n.to_str()) {
        Some("lib.rs" | "main.rs" | "mod.rs") => path.parent().map(Path::to_path_buf),
        _ => path.parent().zip(path.file_stem()).map(|(d, s)| d.join(s)),
    };
    let Some(dir) = dir else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let declares = |l: &str| {
        let l = l.strip_prefix("pub(crate) ").unwrap_or(l);
        l.strip_prefix("mod ")?
            .strip_suffix(';')
            .map(str::to_string)
    };
    let mut files: Vec<PathBuf> = lines
        .windows(2)
        .filter(|w| w[0] == "#[cfg(test)]")
        .filter_map(|w| declares(w[1]))
        .flat_map(|m| [dir.join(format!("{m}.rs")), dir.join(&m).join("mod.rs")])
        .collect();
    if let Some(here) = path.parent() {
        files.extend(
            lines
                .windows(3)
                .filter(|w| w[0] == "#[cfg(test)]" && declares(w[2]).is_some())
                .filter_map(|w| w[1].strip_prefix("#[path = \"")?.strip_suffix("\"]"))
                .map(|p| here.join(p)),
        );
    }
    files
}

/// This test binary's scratch root, once made.
static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// [`scratch_root`]'s name, before its pid.
const ROOT_PREFIX: &str = "vilago-tests-";

/// [`short_scratch`]'s root's name, before its pid: short, for Chrome.
const SHORT_PREFIX: &str = "vilago-c-";

/// **Where a test puts its scratch: a directory of this process's own, removed
/// when the process exits** (#314).
///
/// Tests used to make their scratch directly in `std::env::temp_dir`,
/// named with the pid so runs could not collide, and removed it at the START
/// of the next run under the same name -- which, with a new pid every run,
/// never came. MEASURED 2026-09-25: 166,132 `/tmp/vilago*` directories, and
/// the per-user quota on the 7.5 GB `/tmp` tmpfs reached, so dc-core tests
/// failed with "Disk quota exceeded" and so did `sort` and the shell's `pwd`.
///
/// Now every scratch path is under `$TMPDIR/vilago-tests-<pid>`, so a run's
/// scratch is one directory, and:
///
/// - **it is removed when the test binary exits**, by an `atexit` handler.
///   libtest ends the process through `exit`, which runs them, whether the
///   tests passed or failed;
/// - **a run that did not exit** -- killed, or aborted -- leaves its root, and
///   the next binary to start removes every `vilago-tests-<pid>` whose process
///   is gone. One whose pid has been reused by something else waits for a
///   later run.
///
/// Callers keep their own naming and their own create-and-remove below it;
/// only the base changes, so each test's layout is exactly what it was.
pub fn scratch_root() -> PathBuf {
    ROOT.get_or_init(|| {
        let base = std::env::temp_dir();
        remove_roots_of_gone_processes(&base, ROOT_PREFIX);
        let root = base.join(format!("{ROOT_PREFIX}{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("make this test binary's scratch root");
        #[cfg(unix)]
        // SAFETY: registers a plain `extern "C" fn` with no arguments.
        unsafe {
            libc::atexit(remove_this_root);
        }
        root
    })
    .clone()
}

/// **A fresh, empty directory for one test**: `<tag>-<n>` under
/// [`scratch_root`], where `n` counts this process's calls, so no two calls
/// return the same directory (#358). The tag is only for a person reading the
/// directory listing.
///
/// There were about fifty copies of this, each with its own counter, naming
/// and pid. The pid is not needed: [`scratch_root`] is already this process's
/// own.
///
/// **A counter, not a timestamp.** Some copies named the directory after
/// `SystemTime::now()`. `cargo test` runs a binary's tests on several threads,
/// and two reads of a clock closer together than its resolution return the
/// same value, so two tests got one directory and shared a `tasks.jsonl`.
/// MEASURED 2026-09-20: `each_row_names_its_own_room` failed once with
/// `left: 4, right: 2`, its two rows plus a neighbour's two, and passed on a
/// re-run.
///
/// **Emptied before it is returned.** The counter restarts at 0 in every
/// process, and the kernel reuses pids. A run killed before its `atexit`
/// cleanup leaves its root, and [`scratch_root`] does not remove the root of
/// its own pid, so a later process given that pid lands on the same paths.
/// The stores append rather than truncate, so it would read the earlier run's
/// rows. Raised by the reviewer on #164.
pub fn scratch(tag: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    scratch_at(tag, N.fetch_add(1, Ordering::Relaxed))
}

/// The directory [`scratch`] makes for counter value `n`. Split out so a test
/// can land on one path twice, which is what the emptying is for.
fn scratch_at(tag: &str, n: usize) -> PathBuf {
    let d = scratch_root().join(format!("{tag}-{n}"));
    // Ignored on error: the ordinary case is that it is not there.
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("make a test's scratch directory");
    d
}

/// This test binary's short scratch root, once made.
static SHORT_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// **A fresh, empty directory whose path is short enough for the home a
/// Chrome runs under** (#1200's follow-up): `/tmp/vilago-c-<pid>/<n>`.
///
/// Chrome binds a socket 81 bytes below the harness's home, and a socket's
/// path is at most 107, so `vilago_browser::host` refuses a home over 26
/// bytes. A [`scratch`] directory is about 50. This is at most 26 for any
/// pid and the first 10,000 calls: under `/tmp` itself, since `$TMPDIR` may
/// be long, with no tag. Its root goes as [`scratch_root`]'s does, when the
/// process exits, or else when the next test binary to make one starts.
pub fn short_scratch() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let root = SHORT_ROOT.get_or_init(|| {
        let base = Path::new("/tmp");
        remove_roots_of_gone_processes(base, SHORT_PREFIX);
        let root = base.join(format!("{SHORT_PREFIX}{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("make this test binary's short scratch root");
        #[cfg(unix)]
        // SAFETY: registers a plain `extern "C" fn` with no arguments.
        unsafe {
            libc::atexit(remove_short_root);
        }
        root
    });
    let d = root.join(N.fetch_add(1, Ordering::Relaxed).to_string());
    // Emptied, as `scratch_at`'s is: a reused pid lands on the same paths.
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("make a test's short scratch directory");
    d
}

#[cfg(unix)]
extern "C" fn remove_this_root() {
    if let Some(root) = ROOT.get() {
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(unix)]
extern "C" fn remove_short_root() {
    if let Some(root) = SHORT_ROOT.get() {
        let _ = std::fs::remove_dir_all(root);
    }
}

/// Remove `<prefix><pid>` under `base` for every pid that is not running.
fn remove_roots_of_gone_processes(base: &Path, prefix: &str) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let me = std::process::id();
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix(prefix))
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        if pid != me && !running(pid) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Whether a process with this pid exists. `kill(pid, 0)` sends nothing; it
/// fails with `ESRCH` only when there is no such process (and with `EPERM` for
/// one that exists and is somebody else's, which counts as running).
#[cfg(unix)]
fn running(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 checks for the process and delivers nothing.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn running(_pid: u32) -> bool {
    true
}

/// **Write `body` to `path` as an executable script, and return once it can
/// be run.**
///
/// A script written and then run straight away fails now and then with
/// ETXTBSY, "Text file busy". If another test thread forks while this one has
/// the file open for writing, the child keeps a writable descriptor to it
/// until the child execs, and Linux will not execute a file that anything has
/// open for writing. MEASURED 2026-09-24: 2 of 6 full runs of the vilago
/// tests failed this way, in `doing_the_install`.
///
/// So after writing, this runs the script until the kernel stops refusing.
/// Once one run succeeds, nothing holds it open for writing, and nothing can
/// start to: only this function writes it. The run itself does nothing: a line
/// added after the `#!` line exits at once when `TEST_SCRIPT_PROBE` is set,
/// so a fake that logs its arguments logs nothing for it.
///
/// `body` must start with a `#!` line. Writing the same path again goes
/// through here again.
#[cfg(unix)]
pub fn write_script(path: &Path, body: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    let Some((shebang, rest)) = body.split_once('\n').filter(|(l, _)| l.starts_with("#!")) else {
        return Err(std::io::Error::other("a script starts with a #! line"));
    };
    // Once: a test that reads a script back, edits it and writes it again
    // passes a body that already has it.
    let probe = "[ -n \"$TEST_SCRIPT_PROBE\" ] && exit 0\n";
    let rest = rest.strip_prefix(probe).unwrap_or(rest);
    std::fs::write(path, format!("{shebang}\n{probe}{rest}"))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    for _ in 0..400 {
        match Command::new(path)
            .env("TEST_SCRIPT_PROBE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => {
                std::thread::sleep(std::time::Duration::from_millis(5))
            }
            Err(e) => return Err(e),
            Ok(_) => return Ok(()),
        }
    }
    Err(std::io::Error::other(format!(
        "{} was still busy after 2s",
        path.display()
    )))
}

/// **A wait that gives up only when nothing moves** (#987): a deadline that
/// starts again each time what it watches changes -- a queue's head moving
/// on, say. A long queue on a loaded machine is waited for as long as it
/// moves; a stuck one is given up `limit` after it last moved. For what a
/// count of polls once bounded -- only a time in disguise, and the time is
/// what a loaded machine outlasts.
pub struct Stall {
    limit: std::time::Duration,
    last: Option<u64>,
    since: std::time::Instant,
}

impl Stall {
    pub fn new(limit: std::time::Duration) -> Stall {
        Stall {
            limit,
            last: None,
            since: std::time::Instant::now(),
        }
    }

    /// Whether to keep waiting, with what it watches at `position`:
    /// [`Stall::waiting_at`] now.
    pub fn waiting(&mut self, position: u64) -> bool {
        self.waiting_at(position, std::time::Instant::now())
    }

    /// Whether to keep waiting, with what it watches at `position` at `now`:
    /// any change starts the limit again (#987 review: a queue that grows
    /// while it drains is moving).
    pub fn waiting_at(&mut self, position: u64, now: std::time::Instant) -> bool {
        if self.last != Some(position) {
            self.last = Some(position);
            self.since = now;
            return true;
        }
        now.saturating_duration_since(self.since) < self.limit
    }
}

/// **Whether process `pid` has ended, waiting up to `within`** (#2100): see
/// [`ended`]. Decided on the reading that ended the wait, never on a second
/// one. A check that took only `Z` for ended, and read again after its loop,
/// caught `X` while the container's init reaped the process, called it
/// alive, and failed at once under load.
pub fn gone_within(pid: u32, within: std::time::Duration) -> bool {
    let until = std::time::Instant::now() + within;
    loop {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok();
        if ended(stat.as_deref()) {
            return true;
        }
        if std::time::Instant::now() >= until {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// **Whether a process's `/proc/<pid>/stat` says it has ended** (#2100): no
/// such process (`None`), a zombie (`Z`), or dead and being reaped (`X`; `x`
/// on older kernels). Its state is the first field after the last `)`, as a
/// command's name may hold one. One it can't read a state from is not ended,
/// so a wait reads it again.
pub fn ended(stat: Option<&str>) -> bool {
    let Some(st) = stat else {
        return true;
    };
    st.rsplit(')')
        .next()
        .and_then(|r| r.trim_start().chars().next())
        .is_some_and(|s| matches!(s, 'Z' | 'X' | 'x'))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// **A wait gives up only when nothing moves** (#987): each time what it
    /// watches changes, the deadline starts again, so a long queue on a
    /// loaded machine is waited for as long as it moves, and a stuck one is
    /// given up `limit` after it last moved. Any change is a move (#987
    /// review): a queue's head moving on while new rows join behind it.
    #[test]
    fn a_stall_gives_up_only_when_nothing_moves() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        let mut w = Stall::new(Duration::from_secs(60));
        assert!(w.waiting_at(5, at(0)));
        assert!(w.waiting_at(5, at(59)), "within the limit");
        assert!(!w.waiting_at(5, at(60)), "nothing moved for the limit");
        let mut w = Stall::new(Duration::from_secs(60));
        assert!(w.waiting_at(5, at(0)));
        assert!(w.waiting_at(7, at(50)), "it moved");
        assert!(w.waiting_at(7, at(109)), "the limit runs from the move");
        assert!(!w.waiting_at(7, at(110)));
        let mut long = Stall::new(Duration::from_secs(60));
        for i in 0..100u64 {
            assert!(long.waiting_at(i, at(i * 50)), "at {i}");
        }
    }

    /// **No test makes scratch outside `scratch_root` again** (#314). Walks
    /// every `.rs` under `crates/` and fails on a direct call of the process
    /// temp dir anywhere but here -- a new test written the old way would put
    /// its scratch back where nothing removes it.
    ///
    /// The needle is assembled at run time so this file's own text is not a
    /// match; and it is asserted to be found exactly once in this file first,
    /// so an absence elsewhere is one the search could have found.
    #[test]
    fn only_scratch_root_asks_for_the_temp_dir() {
        let needle = ["std::env::", "temp_dir()"].concat();
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let here = include_str!("test_support.rs");
        assert_eq!(
            here.matches(&needle).count(),
            1,
            "the search cannot find its own target"
        );
        let mut stack = vec![crates];
        let mut offenders = Vec::new();
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                let name = e.file_name();
                if p.is_dir() {
                    if name != "target" && name != "node_modules" {
                        stack.push(p);
                    }
                } else if p.extension().is_some_and(|x| x == "rs")
                    && !p.ends_with("vilago-core/src/test_support.rs")
                {
                    let text = std::fs::read_to_string(&p).unwrap_or_default();
                    if text.contains(&needle) {
                        offenders.push(p.display().to_string());
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "make test scratch under test_support::scratch_root(), not the temp dir: {offenders:?}"
        );
    }

    /// **A root whose process is gone is removed; any other is kept** --
    /// this process's own, one whose process is still running, and anything
    /// that is not a `vilago-tests-<pid>` at all.
    #[test]
    fn only_the_roots_of_gone_processes_are_swept() {
        let base = scratch_root().join("sweep-base");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        // A pid that is certainly not running: a child that has exited.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let gone = child.id();
        child.wait().unwrap();
        let parent = std::os::unix::process::parent_id();
        for name in [
            format!("vilago-tests-{gone}"),
            format!("vilago-tests-{}", std::process::id()),
            format!("vilago-tests-{parent}"),
            "vilago-tests-notapid".to_string(),
            "vilago-something-else".to_string(),
            format!("{SHORT_PREFIX}{gone}"),
        ] {
            std::fs::create_dir_all(base.join(name)).unwrap();
        }
        remove_roots_of_gone_processes(&base, ROOT_PREFIX);
        let left: std::collections::BTreeSet<String> = std::fs::read_dir(&base)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!left.contains(&format!("vilago-tests-{gone}")), "{left:?}");
        assert!(left.contains(&format!("vilago-tests-{}", std::process::id())));
        assert!(
            left.contains(&format!("vilago-tests-{parent}")),
            "a running process's"
        );
        assert!(left.contains("vilago-tests-notapid") && left.contains("vilago-something-else"));
        assert!(
            left.contains(&format!("{SHORT_PREFIX}{gone}")),
            "another prefix's"
        );
        remove_roots_of_gone_processes(&base, SHORT_PREFIX);
        assert!(!base.join(format!("{SHORT_PREFIX}{gone}")).exists());
    }

    /// **A short scratch directory leaves room for Chrome's socket**
    /// (#1200's follow-up): fresh, its own each call, and at most 26 bytes
    /// for the longest pid and the first 10,000 calls.
    #[test]
    fn a_short_scratch_leaves_room_for_chromes_socket() {
        let (a, b) = (short_scratch(), short_scratch());
        assert_ne!(a, b);
        for d in [&a, &b] {
            assert!(d.starts_with(SHORT_ROOT.get().unwrap()), "{}", d.display());
            assert_eq!(std::fs::read_dir(d).unwrap().count(), 0, "{}", d.display());
        }
        // pid_max is at most 2^22, seven digits.
        let longest = Path::new("/tmp")
            .join(format!("{SHORT_PREFIX}4194304"))
            .join("9999");
        assert!(
            longest.as_os_str().len() <= 26,
            "{} is {} bytes",
            longest.display(),
            longest.as_os_str().len()
        );
    }

    /// **A scratch directory never holds an earlier run's files**, even when
    /// its path repeats.
    #[test]
    fn a_scratch_path_used_before_comes_back_empty() {
        // A counter value no ordinary run reaches, so no concurrent test in
        // this binary can land on it.
        let first = scratch_at("stale", 90_001);
        std::fs::write(first.join("tasks.jsonl"), "an earlier run's row\n").unwrap();
        assert!(first.join("tasks.jsonl").exists(), "the positive control");
        let again = scratch_at("stale", 90_001);
        assert_eq!(first, again, "the fixture must reproduce ONE path");
        assert!(again.is_dir());
        assert_eq!(
            std::fs::read_dir(&again).unwrap().count(),
            0,
            "a later run saw an earlier run's file"
        );
    }

    #[test]
    fn two_calls_with_one_tag_get_two_directories() {
        let (a, b) = (scratch("same"), scratch("same"));
        assert_ne!(a, b);
        assert!(a.is_dir() && b.is_dir());
        assert!(a.starts_with(scratch_root()));
    }

    /// The probe run leaves no trace, and an ordinary run does everything the
    /// body says.
    #[test]
    fn the_probe_runs_nothing_and_a_real_run_runs_everything() {
        let d = scratch("probe");
        let log = d.join("log");
        let s = d.join("s");
        write_script(
            &s,
            &format!("#!/bin/sh\necho \"$*\" >> \"{}\"\n", log.display()),
        )
        .unwrap();
        assert!(!log.exists(), "the probe ran the body");
        let ok = std::process::Command::new(&s)
            .arg("hello")
            .status()
            .unwrap();
        assert!(ok.success());
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "hello\n");
    }

    /// **The race, reproduced.** Four threads start processes continuously --
    /// what a parallel test run does -- while this one writes a fresh script
    /// and runs it at once, 300 times, first with a plain write and then
    /// through `write_script`. Ignored because it is a measurement, not a
    /// check: run it with `--ignored --nocapture` to see the counts.
    #[test]
    #[ignore]
    fn the_race_is_reproduced_by_a_plain_write_and_not_by_write_script() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        let d = scratch("race");
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let forkers: Vec<_> = (0..4)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let _ = std::process::Command::new("/bin/true").status();
                    }
                })
            })
            .collect();
        let busy = |e: &std::io::Error| e.raw_os_error() == Some(libc::ETXTBSY);
        let (mut plain, mut helped) = (0, 0);
        for i in 0..300 {
            let p = d.join(format!("plain-{i}"));
            std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            if let Err(e) = std::process::Command::new(&p).status() {
                plain += busy(&e) as u32;
            }
            let h = d.join(format!("helped-{i}"));
            write_script(&h, "#!/bin/sh\nexit 0\n").unwrap();
            if let Err(e) = std::process::Command::new(&h).status() {
                helped += busy(&e) as u32;
            }
        }
        stop.store(true, Ordering::Relaxed);
        for f in forkers {
            f.join().unwrap();
        }
        println!("Text file busy: plain write {plain}/300, write_script {helped}/300");
        assert_eq!(helped, 0);
    }

    /// **A file's code ends at its first inline test module**, not at a
    /// `#[cfg(test)]` on one item or on a `mod x;` declaration (#683).
    #[test]
    fn code_ends_at_the_first_inline_test_module() {
        let f = "fn a() {}\n#[cfg(test)]\nstatic HOOK: u8 = 0;\nfn b() {}\n#[cfg(test)]\nmod x;\n\
                 fn c() {}\n#[cfg(test)]\npub(crate) mod tests {\n}\n";
        let code = &f[..code_ends(f)];
        assert!(code.contains("fn c()"), "{code}");
        assert!(!code.contains("mod tests"), "{code}");
        assert_eq!(code_ends("fn a() {}\n"), "fn a() {}\n".len());
    }

    /// **The code after a test module is kept, and every test module goes**
    /// (#683), wherever it is; a `#[cfg(test)]` on one item, or indented
    /// inside a module of code, leaves the code as it is.
    #[test]
    fn the_code_after_a_test_module_is_kept() {
        let f = "fn a() {}\n#[cfg(test)]\nmod one {\n    fn t1() {}\n}\nfn b() {}\n\
                 #[cfg(test)]\nfn helper() {}\nmod inner {\n    #[cfg(test)]\n    mod t {\n    }\n\
                 fn c() {}\n}\n#[cfg(test)]\npub(crate) mod two {\n}\nfn d() {}\n";
        let code = without_test_modules(f);
        for kept in [
            "fn a()",
            "fn b()",
            "fn helper()",
            "fn c()",
            "fn d()",
            "    mod t {",
        ] {
            assert!(code.contains(kept), "{kept} was dropped: {code}");
        }
        for gone in ["fn t1()", "mod one", "mod two"] {
            assert!(!code.contains(gone), "{gone} was kept: {code}");
        }
    }

    /// **Each call is credited to the function it is in** (#683), however
    /// that function is declared; a comment, a declaration and a test module
    /// are not calls, and code after a test module is read.
    #[test]
    fn a_call_is_credited_to_its_function() {
        let root = scratch("production-calls");
        let file = root.join("x/src/lib.rs");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            "fn go() {}\nfn a() {\n    go();\n}\npub(crate) async fn b() {\n    go(); go();\n    \
             // go();\n}\nimpl X {\n    pub const fn m(&self) {\n        go();\n    }\n}\n\
             static S: u8 = go();\n#[cfg(test)]\nmod tests {\n    fn t() { go(); }\n}\n\
             unsafe fn c() {\n    go();\n}\n",
        )
        .unwrap();
        let got: Vec<(String, String)> = production_calls_in(&root, &["go("])
            .into_iter()
            .map(|s| {
                assert_eq!((s.file.as_str(), s.krate.as_str()), ("x/src/lib.rs", "x"));
                (s.function, s.call.to_string())
            })
            .collect();
        let want: Vec<(String, String)> = ["a", "b", "b", "m", "", "c"]
            .iter()
            .map(|f| (f.to_string(), "go(".to_string()))
            .collect();
        assert_eq!(got, want);
    }

    /// **Every crate's code is read, the code after a `#[cfg(test)]` item
    /// included, and a test-only module not at all** (#683). `keycard.rs`'s
    /// first `#[cfg(test)]` is on one item near its top, and the cut that
    /// stopped there hid what comes after it: `send_key_cards` since #1578,
    /// `hand_off_update` before.
    #[test]
    fn the_workspaces_code_is_read_and_its_test_only_modules_are_not() {
        let files = production_sources();
        let code_of = |end: &str| {
            files
                .iter()
                .find(|(p, _)| p.ends_with(end))
                .map(|(_, c)| c.as_str())
                .unwrap_or_else(|| panic!("{end} was not read"))
        };
        assert!(code_of("vilago/src/keycard.rs").contains("fn send_key_cards("));
        // After a test module (#683): `task.rs`'s first, until #1576 moved
        // `fold_rows` into `task/fold.rs`, and `media.rs`'s `decoding` now.
        assert!(code_of("vilago-core/src/task/fold.rs").contains("fn fold_rows("));
        assert!(code_of("vilago/src/media.rs").contains("fn note_what_it_showed("));
        assert!(code_of("vilago-core/src/atomic.rs").contains("pub fn replace("));
        assert!(
            !code_of("vilago-core/src/atomic.rs")
                .contains("fn concurrent_replaces_each_land_whole"),
            "a test module is not code"
        );
        for test_only in [
            "vilago/src/hermetic.rs",
            "vilago/src/fake_cli.rs",
            "vilago/src/general_tests.rs",
            // Behind a `#[path]` (#1576).
            "vilago-core/src/task/tests/between_people.rs",
        ] {
            assert!(
                !files.iter().any(|(p, _)| p.ends_with(test_only)),
                "{test_only} is compiled only for tests"
            );
        }
        // Nor a crate's integration tests.
        let integration = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
        assert!(integration.is_dir(), "the premise: vilago-core has tests/");
        assert!(
            !files.iter().any(|(p, _)| p.starts_with(&integration)),
            "an integration test is read as code"
        );
    }

    /// **A crate's `src/` is judged below the crates directory, wherever the
    /// checkout is** (deploy, reviewing #700). Here the tree itself sits under
    /// a directory named `src`, as a checkout under `~/src/` does: every
    /// file's absolute path has a `src` in it, and only the crate's own
    /// `src/a.rs` is code.
    #[test]
    fn src_is_judged_below_the_crates_directory() {
        let root = scratch("sources-under-src").join("src").join("crates");
        for f in ["x/src/a.rs", "x/tests/b.rs", "x/build.rs"] {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "fn f() {}\n").unwrap();
        }
        let read: Vec<PathBuf> = production_sources_in(&root)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert_eq!(read, vec![root.join("x/src/a.rs")]);
    }

    /// Written, read back and written again, it still has one probe line.
    #[test]
    fn rewriting_a_script_keeps_one_probe_line() {
        let d = scratch("rewrite");
        let s = d.join("s");
        write_script(&s, "#!/bin/sh\necho one\n").unwrap();
        let back = std::fs::read_to_string(&s).unwrap().replace("one", "two");
        write_script(&s, &back).unwrap();
        let now = std::fs::read_to_string(&s).unwrap();
        assert_eq!(now.matches("TEST_SCRIPT_PROBE").count(), 1, "{now}");
        assert!(now.contains("echo two"));
    }

    #[test]
    fn a_body_with_no_shebang_is_refused() {
        let d = scratch("noshebang");
        assert!(write_script(&d.join("s"), "echo hi\n").is_err());
        assert!(!d.join("s").exists(), "it wrote something anyway");
    }
}

/// **A registry for a test** (#683): people, their agents, and their keys.
///
/// About ten tests built theirs line by line, each a little differently, and
/// one more thing a person needs (#655's keys) meant a line in each of them.
/// Here every value has a default that can be replaced: a person `yuki` is
/// "Yuki" at `yuki@x`, with no key; an agent `j1` is on the next account
/// number at `j1@x`, with no key. [`HumansBuilder::shown`], `at`, `key`
/// and `account` change the person or agent added last.
#[derive(Default)]
pub struct HumansBuilder {
    people: Vec<PersonSpec>,
}

struct PersonSpec {
    id: String,
    display: String,
    address: String,
    keys: Vec<String>,
    agents: Vec<AgentSpec>,
}

struct AgentSpec {
    name: String,
    account: Option<u32>,
    address: String,
    key: Option<String>,
}

impl HumansBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// A person `id`, shown as `id` with its first letter upper-case, at
    /// `{id}@x`. The agents added after it are theirs.
    pub fn person(mut self, id: &str) -> Self {
        let mut shown = id.chars();
        let display = shown
            .next()
            .map(|c| c.to_uppercase().chain(shown).collect())
            .unwrap_or_default();
        self.people.push(PersonSpec {
            id: id.into(),
            display,
            address: format!("{id}@x"),
            keys: Vec::new(),
            agents: Vec::new(),
        });
        self
    }

    /// An agent `name` of the person added last, on the next account number,
    /// at `{name}@x`.
    pub fn agent(mut self, name: &str) -> Self {
        let p = self
            .people
            .last_mut()
            .expect("an agent belongs to a person");
        p.agents.push(AgentSpec {
            name: name.into(),
            account: None,
            address: format!("{name}@x"),
            key: None,
        });
        self
    }

    /// The person added last is shown as `display`.
    pub fn shown(mut self, display: &str) -> Self {
        self.last_person().display = display.into();
        self
    }

    /// The person or agent added last is at `address`.
    pub fn at(mut self, address: &str) -> Self {
        match self.last_agent() {
            Some(a) => a.address = address.into(),
            None => self.last_person().address = address.into(),
        }
        self
    }

    /// The person or agent added last holds the key `fingerprint`. A person
    /// may be given more than one.
    pub fn key(mut self, fingerprint: &str) -> Self {
        match self.last_agent() {
            Some(a) => a.key = Some(fingerprint.into()),
            None => self.last_person().keys.push(fingerprint.into()),
        }
        self
    }

    /// The agent added last is on `account`.
    pub fn account(mut self, account: u32) -> Self {
        self.last_agent().expect("an account is an agent's").account = Some(account);
        self
    }

    fn last_person(&mut self) -> &mut PersonSpec {
        self.people.last_mut().expect("a person first")
    }

    /// The agent added last, if it was added after the person added last.
    fn last_agent(&mut self) -> Option<&mut AgentSpec> {
        self.people.last_mut().and_then(|p| p.agents.last_mut())
    }

    /// The registry: each person in the order added, then their agents. An
    /// agent with no account given takes the lowest number after every one
    /// given or taken before it.
    pub fn build(self) -> crate::Humans {
        let mut h = crate::Humans::default();
        let mut next = 1;
        for p in &self.people {
            let id = h.add_human(&p.id, &p.display, &p.address);
            for k in &p.keys {
                h.note_key(&id, k, &p.address);
            }
            for a in &p.agents {
                let account = a.account.unwrap_or(next);
                next = next.max(account + 1);
                h.add_instance(&id, &a.name, account, &a.address);
                if let Some(k) = &a.key {
                    h.set_instance_key(&crate::InstanceKey::new(&p.id, &a.name), k);
                }
            }
        }
        h
    }
}

#[cfg(test)]
mod humans_builder {
    use super::HumansBuilder;
    use crate::{HumanId, InstanceKey};

    /// **The defaults, and each one replaced** (#683).
    #[test]
    fn a_registry_is_built_from_defaults_and_what_is_given() {
        let h = HumansBuilder::new()
            .person("yuki")
            .at("yuki@blaze.org")
            .key("A0A0A0")
            .agent("j2")
            .account(2)
            .agent("j1")
            .account(1)
            .key("D1D1D1")
            .person("mia")
            .shown("Mia M.")
            .agent("m3")
            .at("m3@elsewhere")
            .build();
        let yuki = &h.humans[0];
        assert_eq!(
            (yuki.id.0.as_str(), yuki.display.as_str()),
            ("yuki", "Yuki")
        );
        assert!(h.is_owner_by_key(Some("a0a0a0"), &InstanceKey::new("yuki", "j1")));
        assert_eq!(h.humans[1].display, "Mia M.");
        assert_eq!(
            h.humans[1].addresses,
            ["mia@x"],
            "an agent's address is its own"
        );
        assert!(h.humans[1].fingerprints.is_empty(), "no key unless given");
        let accounts: Vec<(&str, u32, &str)> = h
            .instances
            .iter()
            .map(|i| (i.agent.0.as_str(), i.account, i.address.as_str()))
            .collect();
        assert_eq!(
            accounts,
            [
                ("j2", 2, "j2@x"),
                ("j1", 1, "j1@x"),
                ("m3", 3, "m3@elsewhere")
            ],
            "an account not given follows every one given before it"
        );
        let j1 = h.instances.iter().find(|i| i.agent.0 == "j1").unwrap();
        assert_eq!(j1.key.as_deref(), Some("D1D1D1"));
        assert_eq!(
            h.human_by_key(Some("A0A0A0")).map(|p| &p.id),
            Some(&HumanId("yuki".into()))
        );
    }
}

/// **Every `test/*.test.mjs` of a card crate, run under node** -- and at
/// least one of them. Fails rather than skips when node is missing: a skip in
/// the gate's container would pass without running anything. Each card's own
/// `the_cards_own_tests_pass_under_node` calls this, so a second test file is
/// run the day it is added rather than silently left out, which naming
/// `test/app.test.mjs` alone did (deploy, 2026-10-07).
pub fn run_node_tests(crate_dir: &str, card: &str) {
    run_node_tests_with(crate_dir, card, &[]);
}

/// [`run_node_tests`], **with these variables in node's environment**: a
/// card's tests run against the page as it ships (`BOARD_PAGE`, #971).
pub fn run_node_tests_with(crate_dir: &str, card: &str, env: &[(&str, &str)]) {
    let dir = Path::new(crate_dir).join("test");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{card}: no test directory at {}: {e}", dir.display()))
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".test.mjs"))
        })
        .collect();
    files.sort();
    assert!(
        !files.is_empty(),
        "{card}: no test/*.test.mjs in {}",
        dir.display()
    );
    // **TAP, named**: node's default reporter is `spec` in some places
    // (`ℹ pass 2`) and TAP in others (`# pass 2`) -- MEASURED, the gate's
    // container printed spec -- and the count below is read from TAP.
    let out = std::process::Command::new("node")
        .args(["--test", "--test-reporter=tap"])
        .args(&files)
        .envs(env.iter().copied())
        .output()
        .unwrap_or_else(|e| panic!("node is needed to run {card}'s own tests: {e}"));
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{said}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // **And something ran**: a file whose tests all failed to register
    // passes `node --test` with nothing to show for it.
    let passed: usize = said
        .lines()
        .find_map(|l| l.strip_prefix("# pass "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0);
    assert!(passed > 0, "{card}: node ran no tests\n{said}");
}

#[cfg(test)]
mod node_tests {
    use super::*;

    fn card_with(tag: &str, files: &[&str]) -> PathBuf {
        let root = scratch(tag);
        std::fs::create_dir_all(root.join("test")).unwrap();
        for f in files {
            std::fs::write(
                root.join("test").join(f),
                format!("import test from 'node:test';\ntest('{f} runs', () => {{}});\n"),
            )
            .unwrap();
        }
        root
    }

    /// **Every file runs, not only `app.test.mjs`**: a failing test in a
    /// second file fails the card, which it can only do if it was run.
    #[test]
    #[should_panic(expected = "second.test.mjs fails")]
    fn every_test_file_of_a_card_is_run() {
        let root = card_with("node-two", &["app.test.mjs"]);
        std::fs::write(
            root.join("test/second.test.mjs"),
            "import test from 'node:test';\nimport assert from 'node:assert';\n\
             test('second.test.mjs fails', () => { assert.fail('ran'); });\n",
        )
        .unwrap();
        run_node_tests(root.to_str().unwrap(), "a card");
    }

    /// And one that passes passes, with its count read.
    #[test]
    fn a_card_whose_tests_pass_passes() {
        let root = card_with("node-ok", &["app.test.mjs", "second.test.mjs", "notes.mjs"]);
        run_node_tests(root.to_str().unwrap(), "a card");
    }

    /// **No test file is a failure, not a pass.**
    #[test]
    #[should_panic(expected = "no test/*.test.mjs")]
    fn a_card_with_no_test_file_fails() {
        let root = card_with("node-none", &["notes.mjs"]);
        run_node_tests(root.to_str().unwrap(), "a card");
    }
}

/// **The golden timeline**: one line of every `EventKind`
/// (`tests/stores/timeline.jsonl`, which `tests/store_lines.rs` keeps
/// complete). Synthetic timelines are made of copies of its lines, so every
/// kind a build has is one a synthetic timeline can hold.
pub const GOLDEN_TIMELINE: &str = include_str!("../tests/stores/timeline.jsonl");

/// When synthetic timelines begin: Unix seconds, one entry a second after.
pub const SYNTHETIC_START: u64 = 1_760_000_000;

/// How common each kind is, roughly as in a live room. Mostly decisions:
/// MEASURED 2026-09-16, the last twenty entries of a live room held 17.
const SYNTHETIC_WEIGHTS: [(&str, u64); 15] = [
    ("decision", 50),
    ("said", 20),
    ("turn_outcome", 10),
    ("delivery", 5),
    ("was_read", 3),
    ("task", 3),
    ("fired", 2),
    ("reacted", 2),
    ("app_said", 1),
    ("arrived", 1),
    ("changed", 1),
    ("work_outcome", 1),
    ("app_action", 1),
    ("retracted", 1),
    ("stopped", 1),
];

/// A small deterministic generator (xorshift64*), so a seed names one
/// timeline everywhere.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number in `0..n`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n.max(1)
    }
}

/// How a synthetic timeline is mixed.
#[derive(Clone, Copy, Debug)]
pub struct Mix {
    /// Every this-many-th line is of a kind no build knows, as a newer build
    /// writes before a rollback. 0 for none.
    pub unknown_every: usize,
    /// The length of the text a `said` or `decision` carries, in characters,
    /// picked evenly from this range.
    pub text: (usize, usize),
}

impl Default for Mix {
    fn default() -> Self {
        Mix {
            unknown_every: 0,
            text: (40, 3000),
        }
    }
}

/// **`n` entries of one conversation**, seq `1..=n`, a second apart from
/// [`SYNTHETIC_START`], each a golden line of a kind picked by
/// [`SYNTHETIC_WEIGHTS`], with its seq, time and conversation set. Retractions
/// name up to five entries before them. Arrivals, reactions and reads name a
/// message said earlier; outcomes are `j1`'s or `j2`'s, and half of an agent's
/// lines repeat one of its replies, as its mail copy does.
pub fn synthetic_timeline(conv: &str, n: usize, seed: u64, mix: Mix) -> Vec<serde_json::Value> {
    use serde_json::{json, Value};
    let mut kinds: std::collections::BTreeMap<String, Vec<Value>> = Default::default();
    for l in GOLDEN_TIMELINE.lines().filter(|l| !l.trim().is_empty()) {
        let v: Value = serde_json::from_str(l).expect("the golden timeline parses");
        let kind = v["kind"]
            .as_str()
            .expect("every golden line has a kind")
            .to_owned();
        kinds.entry(kind).or_default().push(v);
    }
    let total: u64 = SYNTHETIC_WEIGHTS.iter().map(|w| w.1).sum();
    let mut rng = Rng::new(seed);
    let mut out = Vec::with_capacity(n);
    // **Messages and replies so far** (#1043, PR 1's M9, and PR 3): an
    // arrival, a reaction or a read names one of them, and an agent's mail
    // copy repeats one of its replies, as a live room's do.
    const AGENTS: [&str; 2] = ["j1", "j2"];
    let mut ids: Vec<String> = Vec::new();
    let mut replies: Vec<(&str, String)> = Vec::new();
    for i in 0..n {
        let seq = i as u64 + 1;
        let at = SYNTHETIC_START + seq;
        if mix.unknown_every > 0 && seq.is_multiple_of(mix.unknown_every as u64) {
            out.push(json!({
                "seq": seq, "at": at, "conv": conv, "actor": {"origin": "harness"},
                "cause": null, "kind": "from_a_newer_build", "note": "a kind this build does not know",
            }));
            continue;
        }
        let mut pick = rng.below(total);
        let mut kind = SYNTHETIC_WEIGHTS
            .iter()
            .find(|&&(_, w)| {
                if pick < w {
                    true
                } else {
                    pick -= w;
                    false
                }
            })
            .expect("the pick is below the total")
            .0;
        // A retraction names earlier entries, so there must be one.
        if kind == "retracted" && seq < 2 {
            kind = "decision";
        }
        let choices = &kinds[kind];
        let mut v = choices[rng.below(choices.len() as u64) as usize].clone();
        v["seq"] = seq.into();
        v["at"] = at.into();
        v["conv"] = conv.into();
        let pad =
            mix.text.0 + rng.below((mix.text.1.saturating_sub(mix.text.0) + 1) as u64) as usize;
        match kind {
            "said" => {
                if v["actor"]["origin"] == "agent" {
                    let who = AGENTS[rng.below(2) as usize];
                    v["actor"]["instance"]["agent"] = who.into();
                    let theirs: Vec<String> = replies
                        .iter()
                        .filter(|(a, _)| *a == who)
                        .map(|(_, r)| r.clone())
                        .collect();
                    if !theirs.is_empty() && rng.below(2) == 0 {
                        let copy = theirs[rng.below(theirs.len() as u64) as usize].clone();
                        v["parts"] = json!([{"part": "text", "text": copy, "readiness": {"state": "ready"}}]);
                    }
                } else if let Some(t) = v["parts"]
                    .as_array_mut()
                    .and_then(|ps| ps.iter_mut().find(|p| p["part"] == "text"))
                {
                    t["text"] = filler(&mut rng, pad).into();
                }
                if v["msg"].is_object() {
                    let id = format!("{:016x}@synthetic", rng.next_u64());
                    v["msg"]["rfc724"] = id.clone().into();
                    ids.push(id);
                }
            }
            "decision" => v["reason"] = filler(&mut rng, pad).into(),
            "retracted" => {
                let to = seq - 1;
                let from = to.saturating_sub(rng.below(5)).max(1);
                v["from"] = from.into();
                v["to"] = to.into();
            }
            "arrived" | "was_read" | "reacted" if !ids.is_empty() => {
                let id = ids[rng.below(ids.len() as u64) as usize].clone();
                if kind == "reacted" {
                    v["target"]["rfc724"] = id.into();
                } else {
                    v["rfc724"] = id.into();
                }
            }
            "turn_outcome" | "work_outcome" | "changed" | "stopped" => {
                let who = AGENTS[rng.below(2) as usize];
                v["instance"]["agent"] = who.into();
                if v["actor"]["origin"] == "agent" {
                    v["actor"]["instance"]["agent"] = who.into();
                }
                if kind == "turn_outcome" {
                    if rng.below(4) == 0 {
                        v["reply"] = Value::Null;
                    } else {
                        let len = 20 + rng.below(200) as usize;
                        let reply = filler(&mut rng, len);
                        v["reply"] = reply.clone().into();
                        replies.push((who, reply));
                    }
                }
            }
            _ => {}
        }
        out.push(v);
    }
    out
}

/// Words, for text of a given length.
fn filler(rng: &mut Rng, len: usize) -> String {
    const WORDS: [&str; 12] = [
        "the", "plan", "dates", "check", "hotel", "agent", "room", "done", "review", "Thursday",
        "file", "answer",
    ];
    let mut s = String::with_capacity(len + 10);
    while s.len() < len {
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(WORDS[rng.below(WORDS.len() as u64) as usize]);
    }
    s.truncate(len);
    s
}

/// **Writes `lines` as `root/conv/<slug>.jsonl`**, one to a line, where
/// `Timeline::open` would find them. With `torn`, it adds half of one more
/// line and no newline: a write cut short.
pub fn write_timeline(root: &Path, conv: &str, lines: &[serde_json::Value], torn: bool) -> PathBuf {
    use std::io::Write;
    let dir = root.join("conv");
    std::fs::create_dir_all(&dir).expect("make conv/");
    let path = dir.join(format!(
        "{}.jsonl",
        crate::ids::ConvId(conv.to_owned()).slug()
    ));
    let mut w = std::io::BufWriter::new(std::fs::File::create(&path).expect("create the timeline"));
    for l in lines {
        serde_json::to_writer(&mut w, l).expect("write a line");
        w.write_all(b"\n").expect("end the line");
    }
    if torn {
        w.write_all(br#"{"seq":999999,"at":17600"#)
            .expect("write a torn line");
    }
    w.flush().expect("flush the timeline");
    path
}

#[cfg(test)]
mod synthetic_timeline_tests {
    use super::*;
    use crate::event::Event;

    #[test]
    fn the_same_seed_makes_the_same_timeline() {
        let a = synthetic_timeline("r", 300, 7, Mix::default());
        assert_eq!(a, synthetic_timeline("r", 300, 7, Mix::default()));
        assert_ne!(a, synthetic_timeline("r", 300, 8, Mix::default()));
    }

    #[test]
    fn every_line_but_the_unknown_ones_reads_as_an_event() {
        let mix = Mix {
            unknown_every: 50,
            ..Mix::default()
        };
        let lines = synthetic_timeline("r", 500, 1, mix);
        for (i, l) in lines.iter().enumerate() {
            let seq = i as u64 + 1;
            assert_eq!(l["seq"].as_u64(), Some(seq));
            let parsed = serde_json::from_value::<Event>(l.clone());
            if seq.is_multiple_of(50) {
                assert!(parsed.is_err(), "seq {seq} is of a kind no build knows");
            } else {
                assert_eq!(parsed.unwrap().conv.0, "r", "seq {seq}");
            }
        }
    }

    #[test]
    fn a_long_timeline_has_every_kind_the_golden_one_has() {
        let golden: std::collections::BTreeSet<String> = GOLDEN_TIMELINE
            .lines()
            .map(|l| {
                serde_json::from_str::<serde_json::Value>(l).unwrap()["kind"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        let made: std::collections::BTreeSet<String> =
            synthetic_timeline("r", 3000, 3, Mix::default())
                .iter()
                .map(|l| l["kind"].as_str().unwrap().to_owned())
                .collect();
        assert_eq!(made, golden);
    }

    /// **About a kilobyte and a half a line**, as home's largest room is
    /// (MEASURED 2026-10-12: 2.6 MB in 1,652 lines).
    #[test]
    fn lines_average_about_a_kilobyte_and_a_half() {
        let lines = synthetic_timeline("r", 2000, 4, Mix::default());
        let bytes: usize = lines.iter().map(|l| l.to_string().len() + 1).sum();
        let avg = bytes / lines.len();
        assert!((1000..=2200).contains(&avg), "average line {avg} bytes");
    }

    #[test]
    fn a_retraction_names_only_earlier_entries() {
        for l in synthetic_timeline("r", 3000, 5, Mix::default()) {
            if l["kind"] == "retracted" {
                let (seq, from, to) = (
                    l["seq"].as_u64().unwrap(),
                    l["from"].as_u64().unwrap(),
                    l["to"].as_u64().unwrap(),
                );
                assert!(1 <= from && from <= to && to < seq, "{l}");
            }
        }
    }

    #[test]
    fn a_written_timeline_reads_back_with_its_torn_line_skipped() {
        let root = scratch("synth-write");
        let lines = synthetic_timeline("a room", 120, 6, Mix::default());
        let path = write_timeline(&root, "a room", &lines, true);
        assert_eq!(path, root.join("conv").join("a_room.jsonl"));
        let back: Vec<Event> = crate::jsonl::read_file(&path).unwrap();
        assert_eq!(back.len(), 120);
    }

    /// **What a synthetic timeline points at is in it** (#1043, PR 1's M9):
    /// every message has its own id, and an arrival, a reaction or a read
    /// names one said earlier in the same timeline.
    #[test]
    fn arrivals_reactions_and_reads_name_a_message_said_earlier() {
        let lines = synthetic_timeline("r", 3000, 5, Mix::default());
        let mut said = std::collections::HashSet::new();
        let mut named = 0usize;
        for v in &lines {
            let id = match v["kind"].as_str() {
                Some("said") => {
                    if let Some(r) = v["msg"]["rfc724"].as_str() {
                        assert!(said.insert(r.to_owned()), "{r} is said twice");
                    }
                    continue;
                }
                Some("arrived" | "was_read") => &v["rfc724"],
                Some("reacted") => &v["target"]["rfc724"],
                _ => continue,
            };
            let id = id.as_str().unwrap();
            assert!(
                said.contains(id) || id.ends_with("@x"),
                "{id} names nothing said before it"
            );
            named += usize::from(said.contains(id));
        }
        assert!(named > 100, "only {named} name a message said here");
    }

    /// **Two agents, and their replies come back as mail** (#1043 PR 3): the
    /// digest's "this agent's own" and the catch-up's reply copies need both.
    #[test]
    fn two_agents_answer_and_their_replies_come_back() {
        let lines = synthetic_timeline("r", 3000, 6, Mix::default());
        let mut replied = std::collections::HashSet::new();
        let mut agents = std::collections::BTreeSet::new();
        let mut copies = 0usize;
        for v in &lines {
            match v["kind"].as_str() {
                Some("turn_outcome") => {
                    let who = v["instance"]["agent"].as_str().unwrap().to_owned();
                    agents.insert(who.clone());
                    if let Some(r) = v["reply"].as_str() {
                        replied.insert((who, r.to_owned()));
                    }
                }
                Some("said") if v["actor"]["origin"] == "agent" => {
                    let who = v["actor"]["instance"]["agent"].as_str().unwrap().to_owned();
                    if let Some(t) = v["parts"][0]["text"].as_str() {
                        copies += usize::from(replied.contains(&(who, t.to_owned())));
                    }
                }
                _ => {}
            }
        }
        assert_eq!(agents.into_iter().collect::<Vec<_>>(), ["j1", "j2"]);
        assert!(copies > 10, "only {copies} copies of a reply");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod a_process_gone {
    use super::*;
    use std::time::{Duration, Instant};

    /// **Ended is no process, a zombie, or one being reaped** (#2100): `X`
    /// was taken for alive, which failed a check at once under load.
    #[test]
    fn ended_is_no_process_a_zombie_or_one_being_reaped() {
        assert!(ended(None));
        let stat = |s: &str| format!("41 (sleep) {s} 1 41 41 0 -1 4194560");
        for s in ["Z", "X", "x"] {
            assert!(ended(Some(&stat(s))), "{s}");
        }
        for s in ["R", "S", "D", "T", "t", "I"] {
            assert!(!ended(Some(&stat(s))), "{s}");
        }
        assert!(!ended(Some("41 (a) Z) S 1")), "the last ) ends its name");
        assert!(ended(Some("41 (a) S) Z 1")));
        assert!(!ended(Some("")), "no state read is read again");
    }

    /// **A process that stays isn't gone, and one that ends is** (#2100):
    /// waited for, not looked at once, and not past the deadline.
    #[test]
    fn gone_within_waits_for_an_exit_and_not_past_its_deadline() {
        let mut stays = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let t = Instant::now();
        assert!(!gone_within(stays.id(), Duration::from_millis(300)));
        assert!(t.elapsed() >= Duration::from_millis(300));
        let mut ends = std::process::Command::new("sleep")
            .arg("0.3")
            .spawn()
            .unwrap();
        assert!(
            gone_within(ends.id(), Duration::from_secs(10)),
            "a zombie has ended"
        );
        ends.wait().unwrap();
        assert!(gone_within(ends.id(), Duration::ZERO), "no such process");
        stays.kill().unwrap();
        assert!(gone_within(stays.id(), Duration::from_secs(10)));
        stays.wait().unwrap();
    }
}
