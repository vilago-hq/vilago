//! Puts the commit this binary is built from in `VILAGO_COMMIT`, which
//! `vilago --version` prints (#488).
//!
//! The value is `VILAGO_BUILD_COMMIT` when the build is given one, which is how
//! the container image names its commit: its build context is a copy of the
//! tree with no `.git` (deploy, smoke-testing the image on 2026-10-03, found it
//! said `unknown`). Otherwise it is git's short hash of HEAD, with `+dirty`
//! when a file the binary is built from (`SOURCES`) differs from that commit or
//! is untracked there, and `unknown` when git cannot answer: no `.git` in a
//! source tarball, no git in a container, or a checkout git refuses as owned by
//! someone else.

use std::path::Path;
use std::process::Command;

/// What the binary is built from, relative to the workspace root. A change in
/// any of them reruns this script, so `+dirty` follows an edit to them.
const SOURCES: [&str; 3] = ["crates", "Cargo.toml", "Cargo.lock"];

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let root = Path::new(&manifest).join("../..");
    for s in SOURCES {
        watch(&root.join(s));
    }
    let git = |args: &[&str]| -> Option<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    // HEAD, and the branch file it names, so a commit or a checkout reruns
    // this. `--git-path` finds them in a worktree too, where HEAD is in the
    // worktree's own git directory and the branch in the shared one.
    for name in ["HEAD", "packed-refs"] {
        if let Some(p) = git(&["rev-parse", "--git-path", name]) {
            watch(&root.join(p));
        }
    }
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        if let Some(p) = git(&["rev-parse", "--git-path", &branch]) {
            watch(&root.join(p));
        }
    }
    println!("cargo:rerun-if-env-changed=VILAGO_BUILD_COMMIT");
    if let Ok(given) = std::env::var("VILAGO_BUILD_COMMIT") {
        let given = given.trim();
        if is_a_commit(given) {
            println!("cargo:rustc-env=VILAGO_COMMIT={given}");
            return;
        }
        if !given.is_empty() {
            println!(
                "cargo:warning=VILAGO_BUILD_COMMIT={given:?} is not a commit hash; asking git instead"
            );
        }
    }
    let commit = match git(&["rev-parse", "--short", "HEAD"]) {
        Some(hash) if !hash.is_empty() => {
            let mut status = vec!["status", "--porcelain", "--"];
            status.extend(SOURCES);
            match git(&status) {
                Some(changed) if changed.is_empty() => hash,
                _ => format!("{hash}+dirty"),
            }
        }
        _ => "unknown".to_string(),
    };
    println!("cargo:rustc-env=VILAGO_COMMIT={commit}");
}

/// Rerun when `path` changes, **if it exists**: cargo counts a missing path
/// as changed on every build, which would rebuild the crate every time. A
/// branch whose ref is only in `packed-refs` has no file of its own.
fn watch(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// A commit hash as `vilago --version` prints one: 7 to 40 hex digits, and
/// `+dirty` after them when the tree had changes.
fn is_a_commit(s: &str) -> bool {
    let hash = s.strip_suffix("+dirty").unwrap_or(s);
    (7..=40).contains(&hash.len()) && hash.chars().all(|c| c.is_ascii_hexdigit())
}
