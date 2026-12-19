//! **`vilago clean-builds`, the real binary, as the harness runs it** (build
//! cleanup LLD §2, #1139). It confines itself to one folder, deletes that
//! folder's old build output, and says each folder on stdout. It needs
//! Landlock, as the gate's bookworm has; without it each test says so and
//! passes.
//!
//! **Every wait has a deadline**, [`WITHIN`]: a child that hangs fails its
//! test instead of holding the gate.

use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

const VILAGO: &str = env!("CARGO_BIN_EXE_vilago");
const WITHIN: Duration = Duration::from_secs(60);
const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# a test's tag\n";

fn landlock() -> bool {
    let ok = vilago_sandbox::abi_version() >= vilago_sandbox::MIN_ABI;
    if !ok {
        eprintln!("no Landlock on this kernel: not run");
    }
    ok
}

/// `p` and everything under it last modified `days` ago, never through a
/// link.
fn aged(p: &Path, days: u64) {
    let t = SystemTime::now() - Duration::from_secs(days * 86_400);
    let mut todo = vec![p.to_path_buf()];
    let mut all = vec![p.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            let m = e.metadata().unwrap();
            if m.is_symlink() {
                continue;
            }
            if m.is_dir() {
                todo.push(e.path());
            }
            all.push(e.path());
        }
    }
    for x in all {
        std::fs::File::open(&x).unwrap().set_modified(t).unwrap();
    }
}

/// A build folder at `at`, tagged as cargo tags `target/`, everything in it
/// last changed `days` ago.
fn build_folder(at: &Path, days: u64) {
    std::fs::create_dir_all(at.join("debug/deps")).unwrap();
    std::fs::write(at.join("CACHEDIR.TAG"), TAG).unwrap();
    std::fs::write(at.join("debug/deps/libx.rlib"), vec![7u8; 8192]).unwrap();
    aged(at, days);
}

/// `--expect`'s word for `p`: its device and inode, as the harness lists it.
fn listed(p: &Path) -> String {
    let m = std::fs::metadata(p).unwrap();
    format!("{}:{}", m.dev(), m.ino())
}

/// `vilago clean-builds <args>`: its exit code, stdout and stderr, within
/// [`WITHIN`]. `VILAGO_HOME` is the test's own, so a binary that doesn't
/// know `clean-builds` yet (the RED run) makes its home there and nowhere
/// else.
fn clean_builds(d: &Path, args: &[&str]) -> (i32, String, String) {
    let mut child = Command::new(VILAGO)
        .arg("clean-builds")
        .args(args)
        .env("VILAGO_HOME", d.join("vilago-home"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + WITHIN;
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("clean-builds didn't end within {WITHIN:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let (mut out, mut err) = (String::new(), String::new());
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    (status.code().unwrap_or(-1), out, err)
}

#[test]
fn a_dry_run_says_the_old_build_folder_and_deletes_nothing() {
    if !landlock() {
        return;
    }
    let d = vilago_core::test_support::scratch("clean-builds-dry");
    let ws = d.join("workspace");
    build_folder(&ws.join("p/target"), 8);
    let (code, out, err) = clean_builds(
        &d,
        &[
            ws.to_str().unwrap(),
            "--days",
            "7",
            "--dry-run",
            "--expect",
            &listed(&ws),
        ],
    );
    assert_eq!(code, 0, "{err}");
    let mut said: Vec<serde_json::Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // Its last line says what it couldn't list (deploy's review of #1144).
    let tally = said.pop().unwrap();
    assert_eq!(tally, serde_json::json!({"unlisted": 0, "capped": false}));
    assert_eq!(said.len(), 1, "{out}");
    assert_eq!(said[0]["folder"], "p/target");
    assert_eq!(said[0]["removed"], false);
    assert!(said[0]["bytes"].as_u64().unwrap() > 0, "{out}");
    assert!(
        ws.join("p/target/CACHEDIR.TAG").exists(),
        "a dry run deletes nothing"
    );
}

#[test]
fn it_deletes_the_old_build_folder_and_keeps_the_rest() {
    if !landlock() {
        return;
    }
    let d = vilago_core::test_support::scratch("clean-builds-real");
    let ws = d.join("workspace");
    build_folder(&ws.join("old/target"), 8);
    build_folder(&ws.join("fresh/target"), 1);
    std::fs::create_dir_all(ws.join("old/src")).unwrap();
    std::fs::write(ws.join("old/src/main.rs"), "fn main() {}").unwrap();
    aged(&ws.join("old/src"), 30);
    build_folder(&d.join("outside/target"), 30);
    std::os::unix::fs::symlink(d.join("outside"), ws.join("planted")).unwrap();
    let (code, out, err) = clean_builds(
        &d,
        &[
            ws.to_str().unwrap(),
            "--days",
            "7",
            "--expect",
            &listed(&ws),
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out.lines().filter(|l| l.contains("\"folder\"")).count(),
        1,
        "{out}"
    );
    assert_eq!(
        out.lines().last(),
        Some("{\"unlisted\":0,\"capped\":false}"),
        "{out}"
    );
    assert!(
        out.contains("\"folder\":\"old/target\"") && out.contains("\"removed\":true"),
        "{out}"
    );
    assert!(!ws.join("old/target").exists());
    assert!(ws.join("fresh/target/CACHEDIR.TAG").exists());
    assert!(ws.join("old/src/main.rs").exists());
    assert!(
        d.join("outside/target/CACHEDIR.TAG").exists(),
        "reached only through a link"
    );
}

/// **A build folder whose name isn't UTF-8 is deleted and said** (#1139's
/// deferred minors, 8), end to end: the child reads names as bytes, and says
/// this one with U+FFFD for the byte that isn't.
#[test]
fn a_build_folder_whose_name_isnt_utf8_is_deleted_and_said() {
    use std::os::unix::ffi::OsStrExt as _;
    if !landlock() {
        return;
    }
    let d = vilago_core::test_support::scratch("clean-builds-not-utf8");
    let ws = d.join("workspace");
    let odd = ws.join(std::ffi::OsStr::from_bytes(b"t\xffarget"));
    build_folder(&odd, 8);
    aged(&ws, 8);
    let (code, out, err) = clean_builds(
        &d,
        &[
            ws.to_str().unwrap(),
            "--days",
            "7",
            "--expect",
            &listed(&ws),
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("\"folder\":\"t\u{FFFD}arget\"") && out.contains("\"removed\":true"),
        "{out}"
    );
    assert!(!odd.exists());
}

/// **A folder that is itself a link is refused** before anything is read:
/// the same path a kernel that can't confine the child takes.
#[test]
fn a_folder_that_is_itself_a_link_is_refused() {
    if !landlock() {
        return;
    }
    let d = vilago_core::test_support::scratch("clean-builds-link");
    build_folder(&d.join("real/target"), 30);
    std::os::unix::fs::symlink(d.join("real"), d.join("workspace")).unwrap();
    let (code, out, err) = clean_builds(
        &d,
        &[
            d.join("workspace").to_str().unwrap(),
            "--days",
            "7",
            "--expect",
            &listed(&d.join("real")),
        ],
    );
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("cannot confine"), "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(d.join("real/target/CACHEDIR.TAG").exists());
}

#[test]
fn zero_days_is_refused() {
    let d = vilago_core::test_support::scratch("clean-builds-zero");
    build_folder(&d.join("ws/target"), 30);
    let (code, _, err) = clean_builds(&d, &[d.join("ws").to_str().unwrap(), "--days", "0"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("usage: vilago clean-builds"), "{err}");
    assert!(d.join("ws/target/CACHEDIR.TAG").exists());
}

/// **A folder that isn't the one the harness listed is refused** (deploy's
/// re-check of #1144, N1): a room's member can swap its `inbox` for a link
/// after the harness lists the room's inboxes, and the child opens its
/// folder by name.
#[test]
fn a_folder_that_isnt_the_one_listed_is_refused() {
    use std::os::unix::fs::MetadataExt as _;
    if !landlock() {
        return;
    }
    let d = vilago_core::test_support::scratch("clean-builds-expect");
    let room = d.join("room");
    build_folder(&room.join("inbox/h/target"), 30);
    let m = std::fs::metadata(room.join("inbox/h")).unwrap();
    let listed = format!("{}:{}", m.dev(), m.ino());
    build_folder(&d.join("elsewhere/h/target"), 30);
    std::fs::rename(room.join("inbox"), room.join("inbox-was")).unwrap();
    std::os::unix::fs::symlink(d.join("elsewhere"), room.join("inbox")).unwrap();
    let (code, out, err) = clean_builds(
        &d,
        &[
            room.join("inbox/h").to_str().unwrap(),
            "--days",
            "7",
            "--expect",
            &listed,
        ],
    );
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("isn't the folder the harness listed"), "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(d.join("elsewhere/h/target/CACHEDIR.TAG").exists());
}

/// **A run without `--expect` is refused** (deploy, after #1144): the
/// check it makes is what bounds every delete to the folder the harness
/// listed.
#[test]
fn a_run_without_expect_is_refused() {
    let d = vilago_core::test_support::scratch("clean-builds-no-expect");
    let ws = d.join("workspace");
    build_folder(&ws.join("p/target"), 30);
    let (code, out, err) = clean_builds(&d, &[ws.to_str().unwrap(), "--days", "7"]);
    assert_eq!(code, 2, "{out}{err}");
    assert!(err.contains("usage: vilago clean-builds"), "{err}");
    assert!(ws.join("p/target/CACHEDIR.TAG").exists());
}
