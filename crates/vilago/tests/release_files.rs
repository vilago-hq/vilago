//! The files a release is made from agree with each other (#2213).
//!
//! `deploy/release.sh` and `deploy/licenses.sh` are run by hand and tested by
//! hand (`deploy/release-test.sh`, `deploy/licenses-test.sh`, each on a
//! throwaway Docker), and an image build takes minutes: none of that is part
//! of the gate. What the gate can hold is that the pieces name the same
//! things, so that one moved alone fails here, on the PR, and not on the day a
//! release is made.
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is crates/vilago.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/vilago has two ancestors")
        .to_path_buf()
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo_root().join(rel))
        .unwrap_or_else(|e| panic!("{rel} is readable: {e}"))
}

/// **The image carries the licences where `release.sh` looks for them.** It
/// opens the built image, and refuses a release whose image has no
/// `/usr/share/doc/vilago/` with our three LICENSE files, as the tree has
/// them, and the list of third-party licences. A Containerfile that stopped
/// copying one would otherwise be found by a release that refuses.
#[test]
fn the_image_carries_the_licences_where_release_sh_looks_for_them() {
    let cf = read("deploy/Containerfile");
    let rel = read("deploy/release.sh");
    assert!(
        rel.contains("DOC=/usr/share/doc/vilago"),
        "release.sh looks for the licences in /usr/share/doc/vilago"
    );
    for f in ["LICENSE", "LICENSE-AGPL-3.0.txt", "LICENSE-MPL-2.0.txt"] {
        assert!(
            repo_root().join(f).is_file(),
            "{f} is in the repository's top folder"
        );
        assert!(
            cf.lines().any(|l| l.starts_with("COPY ")
                && l.split_whitespace().any(|w| w == f)
                && l.trim_end().ends_with(" /usr/share/doc/vilago/")),
            "the Containerfile copies {f} into /usr/share/doc/vilago/"
        );
        assert!(rel.contains(f), "release.sh checks {f} is in the image");
    }
    assert!(
        cf.lines().any(|l| l.starts_with("COPY --from=licenses ")
            && l.contains("THIRD-PARTY-LICENSES.txt")
            && l.trim_end()
                .ends_with("/usr/share/doc/vilago/THIRD-PARTY-LICENSES.txt")),
        "the Containerfile copies the list of third-party licences, made in its `licenses` stage"
    );
    assert!(
        rel.contains("THIRD-PARTY-LICENSES.txt"),
        "release.sh checks the list is in the image"
    );
    // **No `--chmod` on them.** On `COPY` it applies to the directory `COPY`
    // makes as well: at 0644 that directory can't be entered, and nothing in
    // it can be read or copied out (MEASURED on the first end-to-end build).
    // The files are 0644 as they are.
    for l in cf
        .lines()
        .filter(|l| l.starts_with("COPY ") && l.contains("/usr/share/doc/vilago/"))
    {
        assert!(
            !l.contains("--chmod"),
            "a --chmod on a COPY into /usr/share/doc/vilago/ also sets the directory's mode: {l}"
        );
    }
    // The licence files are in the build context, which `.dockerignore` makes.
    let ignore = read(".dockerignore");
    for f in [
        "LICENSE",
        "LICENSE-AGPL-3.0.txt",
        "LICENSE-MPL-2.0.txt",
        "deploy",
    ] {
        assert!(
            !ignore.lines().any(|l| l.trim().trim_end_matches('/') == f),
            ".dockerignore leaves {f} in the build context"
        );
    }
}

/// **The list is made in the build, with a pinned cargo-about, and runs.** The
/// Containerfile calls `deploy/licenses.sh` directly, so it has to be
/// executable, and so does `release.sh`, which deploy runs the same way.
#[test]
fn the_licence_list_is_made_by_a_pinned_tool_in_the_build() {
    let cf = read("deploy/Containerfile");
    let v = cf
        .lines()
        .find_map(|l| l.trim().strip_prefix("ARG CARGO_ABOUT_VERSION="))
        .expect("an ARG CARGO_ABOUT_VERSION= line")
        .trim();
    assert!(
        cf.contains("cargo install --locked --features cli --root /opt/about \"cargo-about@${CARGO_ABOUT_VERSION}\""),
        "the pin decides which cargo-about is installed, and the `cli` feature is what makes the binary"
    );
    assert_eq!(v, "0.9.3", "review and the image use the approved version");
    let (_, licenses) = cf
        .split_once("FROM source AS licenses")
        .expect("the licences can be checked without compiling vilago");
    let (stage, build) = licenses
        .split_once("FROM licenses AS builder")
        .expect("the image builds from the checked sources");
    assert!(
        stage.contains("COPY --from=about /opt/about/bin/cargo-about /usr/local/bin/cargo-about")
    );
    assert!(stage.contains("deploy/licenses.sh /out/licenses"));
    assert!(build.contains("cargo build --locked --release -p vilago --bin vilago"));
    for script in ["deploy/licenses.sh", "deploy/release.sh"] {
        let mode = std::fs::metadata(repo_root().join(script))
            .unwrap_or_else(|e| panic!("{script} exists: {e}"))
            .permissions()
            .mode();
        assert!(mode & 0o111 != 0, "{script} is executable (mode {mode:o})");
    }
    // The licences cargo-about is told to accept are read from this file.
    let licenses = read("deploy/licenses.sh");
    assert!(
        licenses.contains("about.toml") && licenses.contains("about.hbs"),
        "licenses.sh uses the config and the template beside it"
    );
}

/// **A crate of ours under the AGPL is named in `about.toml`, and no other is
/// accepted under it.** The list is checked in the image build, which fails for
/// a licence that isn't accepted: a new AGPL crate of ours that isn't named
/// there would fail the next release's build, and the global list, which is
/// every crate's, must not take the AGPL, or a third-party crate under it would
/// pass.
#[test]
fn the_agpl_is_accepted_for_our_own_agpl_crates_only() {
    let mut ours: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(repo_root().join("crates")).expect("crates/ is readable") {
        let manifest = entry.unwrap().path().join("Cargo.toml");
        let Ok(text) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        if text
            .lines()
            .any(|l| l.trim() == "license = \"AGPL-3.0-or-later\"")
        {
            let name = text
                .lines()
                .find_map(|l| l.trim().strip_prefix("name = \""))
                .and_then(|r| r.strip_suffix('"'))
                .unwrap_or_else(|| panic!("{} names its package", manifest.display()));
            ours.push(name.to_string());
        }
    }
    ours.sort();
    assert!(
        !ours.is_empty(),
        "some crates of ours are AGPL-3.0-or-later"
    );

    let about = read("deploy/about.toml");
    let mut named: Vec<String> = Vec::new();
    let mut table = String::new();
    let mut global = String::new();
    for line in about.lines() {
        let t = line.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            table = name.to_string();
        } else if table.is_empty() && !t.starts_with('#') {
            global.push_str(line);
            global.push('\n');
        } else if t == "accepted = [\"AGPL-3.0-or-later\"]" {
            named.push(table.clone());
        }
    }
    named.sort();
    assert_eq!(
        named, ours,
        "about.toml accepts the AGPL for exactly the AGPL crates of ours"
    );
    assert!(
        !global.contains("GPL"),
        "the global accepted list takes no GPL-family licence"
    );
    assert!(
        global.contains("\"MPL-2.0\"")
            && global.contains("\"MIT\"")
            && global.contains("\"Apache-2.0\""),
        "the global list takes MPL-2.0 (our libraries') and the usual permissive licences"
    );
}

/// **The version `release.sh` reads is one it takes**: the workspace's, in
/// `[workspace.package]`, as X.Y.Z (#488), and the script reads that table.
#[test]
fn the_workspace_version_is_one_a_release_can_name() {
    let cargo = read("Cargo.toml");
    let mut in_table = false;
    let mut version = None;
    for line in cargo.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_table = t == "[workspace.package]";
        } else if in_table {
            if let Some(v) = t.strip_prefix("version") {
                version = v
                    .trim_start()
                    .strip_prefix('=')
                    .map(|v| v.trim().trim_matches('"').to_string());
                break;
            }
        }
    }
    let version = version.expect("[workspace.package] has a version");
    let parts: Vec<&str> = version.split('.').collect();
    assert!(
        parts.len() == 3
            && parts.iter().all(|p| !p.is_empty()
                && p.chars().all(|c| c.is_ascii_digit())
                && (*p == "0" || !p.starts_with('0'))),
        "the workspace version is X.Y.Z, three numbers, which release.sh takes: {version:?}"
    );
    assert!(
        read("deploy/release.sh").contains("[workspace.package]"),
        "release.sh reads the version from the table this test reads"
    );
}
