//! `vilago --version` (#488): one line, the package version and the commit
//! the binary was built from, and no home made to say it.

use std::process::Command;

/// What git says the commit is, as `build.rs` asks it: the short hash, with
/// `+dirty` when the binary's sources differ from it. `None` when git cannot
/// answer here, in which case the binary says `unknown`.
fn commit_per_git() -> Option<String> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let git = |args: &[&str]| {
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
    let hash = git(&["rev-parse", "--short", "HEAD"]).filter(|h| !h.is_empty())?;
    let changed = git(&[
        "status",
        "--porcelain",
        "--",
        "crates",
        "Cargo.toml",
        "Cargo.lock",
    ]);
    Some(match changed {
        Some(c) if c.is_empty() => hash,
        _ => format!("{hash}+dirty"),
    })
}

/// Runs the binary with `flag` and a home of its own that it must not touch.
fn version_with(flag: &str) -> (String, std::path::PathBuf) {
    let home = vilago_core::test_support::scratch_root()
        .join(format!("vilago-version-{flag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_vilago"))
        .arg(flag)
        .env("HOME", &home)
        .env_remove("VILAGO_HOME")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty(), "nothing on stderr: {out:?}");
    (String::from_utf8(out.stdout).unwrap(), home)
}

#[test]
fn version_prints_the_version_and_the_commit() {
    for flag in ["--version", "-V"] {
        let (said, home) = version_with(flag);
        let expected = format!(
            "vilago {} ({})\n",
            env!("CARGO_PKG_VERSION"),
            commit_per_git().unwrap_or_else(|| "unknown".into())
        );
        assert_eq!(said, expected, "{flag}");
        assert!(
            !home.join(".vilago").exists(),
            "{flag} made no home to say it"
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}

/// **The shape a release script reads**: `vilago X.Y.Z (COMMIT)`, the version
/// three dot-separated numbers.
#[test]
fn version_has_the_shape_a_release_script_reads() {
    let (said, home) = version_with("--version");
    let _ = std::fs::remove_dir_all(&home);
    let line = said.strip_suffix('\n').expect("one line");
    let rest = line.strip_prefix("vilago ").expect("starts with the name");
    let (version, commit) = rest.split_once(' ').expect("a version, then a commit");
    let parts: Vec<&str> = version.split('.').collect();
    assert_eq!(parts.len(), 3, "{version}");
    assert!(
        parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())),
        "{version}"
    );
    let commit = commit
        .strip_prefix('(')
        .and_then(|c| c.strip_suffix(')'))
        .expect("the commit in brackets");
    let hash = commit.strip_suffix("+dirty").unwrap_or(commit);
    assert!(
        hash == "unknown" || (hash.len() >= 7 && hash.bytes().all(|b| b.is_ascii_hexdigit())),
        "{commit}"
    );
}
