//! What does the container do when it starts?
//!
//! `deploy/entrypoint.sh` decides between "serve this install" and "create
//! one", and getting it wrong is not a visible failure: the image used to run
//! `vilago run` directly, which on a fresh volume exits with "no state at
//! .../state.json" and, under `restart: always`, does that for ever. The
//! opposite mistake is worse and quieter -- provisioning a second install
//! because a volume was mounted wrong.
//!
//! So the script is tested here rather than only by building an image, which
//! takes minutes and is not part of the gate. `VILAGO_BIN` lets these point it
//! at a stub that records its argv; the default stays the absolute path the
//! image installs.
//!
//! **What this is and is not sensitive to.** It does not test the Containerfile
//! wiring -- that the ENTRYPOINT is this script and `CMD` is still `["run"]` --
//! so a Containerfile that stopped calling it would leave these green. That
//! pairing is asserted separately in `the_image_calls_the_entrypoint`.
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    // CARGO_MANIFEST_DIR is crates/vilago.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/vilago has two ancestors")
        .to_path_buf()
}

struct Case {
    dir: PathBuf,
}

impl Case {
    /// A home directory and a stub `vilago` that writes its argv where the test
    /// can read it.
    fn new(tag: &str) -> Self {
        let dir = vilago_core::test_support::scratch_root().join(format!(
            "vilago-entry-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("home")).unwrap();

        let stub = dir.join("vilago-stub");
        vilago_core::test_support::write_script(
            &stub,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}/argv\n",
                dir.display()
            ),
        )
        .unwrap();
        Self { dir }
    }

    fn with_state(self) -> Self {
        std::fs::write(self.dir.join("home/state.json"), "{}").unwrap();
        self
    }

    /// Run the entrypoint. `args` stands in for the container's CMD.
    fn run(&self, args: &[&str], first_run: Option<&str>) -> std::process::Output {
        let mut c = Command::new("/bin/sh");
        c.arg(repo_root().join("deploy/entrypoint.sh"));
        c.args(args);
        c.env("VILAGO_BIN", self.dir.join("vilago-stub"));
        c.env("VILAGO_HOME", self.dir.join("home"));
        c.env_remove("VILAGO_FIRST_RUN");
        if let Some(v) = first_run {
            c.env("VILAGO_FIRST_RUN", v);
        }
        c.output().expect("the entrypoint runs")
    }

    /// What the stub was invoked with, or None if it was never reached.
    fn argv(&self) -> Option<Vec<String>> {
        std::fs::read_to_string(self.dir.join("argv"))
            .ok()
            .map(|s| s.lines().map(str::to_string).collect())
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The crashloop this file exists to stop: no install, no flag, so refuse --
/// and refuse in a way that says which of the two mistakes it might be.
#[test]
fn an_empty_home_without_the_flag_refuses_instead_of_serving() {
    let c = Case::new("empty");
    let out = c.run(&["run"], None);
    assert!(
        !out.status.success(),
        "an empty home must not start; it did, with {:?}",
        c.argv()
    );
    assert_eq!(
        c.argv(),
        None,
        "vilago was invoked despite there being no install"
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("VILAGO_FIRST_RUN"),
        "the refusal must say how to do a first run: {err}"
    );
    assert!(
        err.contains("volume"),
        "the refusal must raise the wrong-volume case, which is the quiet one: {err}"
    );
}

/// Opt in, and it provisions. `setup` and not `run`, because `run` cannot
/// create an install.
#[test]
fn the_flag_turns_an_empty_home_into_a_first_run() {
    let c = Case::new("first");
    let out = c.run(&["run"], Some("1"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(c.argv(), Some(vec!["setup".to_string()]));
}

/// Only exactly `1`. A flag left set to something else is not consent.
#[test]
fn any_other_value_of_the_flag_is_not_consent() {
    for v in ["0", "true", "yes", ""] {
        let c = Case::new("notconsent");
        let out = c.run(&["run"], Some(v));
        assert!(
            !out.status.success(),
            "VILAGO_FIRST_RUN={v:?} started a first run"
        );
        assert_eq!(c.argv(), None, "VILAGO_FIRST_RUN={v:?} reached vilago");
    }
}

/// An install that exists is served, and the flag does not change that -- it
/// stays set in compose.yaml after the first boot, and must not re-provision.
#[test]
fn an_existing_install_is_served_even_with_the_flag_still_set() {
    for flag in [None, Some("1")] {
        let c = Case::new("existing").with_state();
        let out = c.run(&["run"], flag);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(c.argv(), Some(vec!["run".to_string()]), "flag={flag:?}");
    }
}

/// The image is still a normal CLI. A subcommand that is not `run` goes
/// straight through, install or no install, so `compose run --rm vilago setup`
/// and `... --help` keep working.
#[test]
fn any_other_subcommand_passes_through_untouched() {
    let c = Case::new("passthrough");
    let out = c.run(&["setup", "--no-serve", "--json"], None);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        c.argv(),
        Some(vec![
            "setup".to_string(),
            "--no-serve".to_string(),
            "--json".to_string()
        ])
    );
}

/// `run` with flags is still `run`.
#[test]
fn run_keeps_its_arguments() {
    let c = Case::new("runargs").with_state();
    let out = c.run(&["run", "--home", "/somewhere"], None);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        c.argv(),
        Some(vec![
            "run".to_string(),
            "--home".to_string(),
            "/somewhere".to_string()
        ])
    );
}

/// Everything after the runtime `FROM`. The builder stage installs plenty that
/// never reaches the shipped image, so a bare `contains` over the whole file
/// answers the wrong question.
fn runtime_stage(cf: &str) -> &str {
    let (_, rt) = cf
        .split_once("FROM docker.io/library/ubuntu:26.04@sha256:")
        .expect("the runtime stage starts at the pinned Ubuntu 26.04 FROM");
    rt
}

/// One `KEY=value` line, as the Containerfile writes it.
fn directive<'a>(cf: &'a str, key: &str) -> &'a str {
    cf.lines()
        .find_map(|l| l.trim().strip_prefix(key))
        .unwrap_or_else(|| panic!("no `{key}` line in the Containerfile"))
        .trim()
}

/// **mise is pinned, like every other thing this image fetches.** A floating
/// tag makes the image's contents depend on when it was built, which the
/// `DC_CORE_REV` pin exists to prevent.
#[test]
fn mise_comes_from_a_pinned_version() {
    let cf = std::fs::read_to_string(repo_root().join("deploy/Containerfile"))
        .expect("deploy/Containerfile is readable");
    let v = directive(&cf, "ARG MISE_VERSION=");
    assert!(
        !v.is_empty() && v != "latest" && v != "main",
        "MISE_VERSION must name a release, not a floating tag: {v:?}"
    );
    assert!(
        v.chars().next().is_some_and(|c| c.is_ascii_digit()),
        "MISE_VERSION should look like a version: {v:?}"
    );
    assert!(
        cf.contains("FROM ghcr.io/jdx/mise:${MISE_VERSION} AS mise"),
        "the mise stage must use the pin, or the pin decides nothing"
    );
}

/// **The runtime's base is pinned by digest** (#2041), as mise and dc-core
/// are pinned: a tag alone makes the image's contents depend on when it was
/// built. And it keeps the harness at uid and gid 1000, which an existing
/// volume's files belong to, though Ubuntu's image has its own user there,
/// and GNU's coreutils, though it ships another's.
#[test]
fn the_runtime_base_is_pinned_and_keeps_the_harness_at_1000() {
    let cf = std::fs::read_to_string(repo_root().join("deploy/Containerfile"))
        .expect("deploy/Containerfile is readable");
    let from = cf
        .lines()
        .find(|l| l.starts_with("FROM docker.io/library/ubuntu:"))
        .expect("an Ubuntu runtime FROM");
    let digest = from
        .split_once("@sha256:")
        .map(|(_, d)| d.trim())
        .expect("pinned by digest");
    assert!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "a whole sha256: {from}"
    );
    let rt = runtime_stage(&cf);
    let user = rt
        .find("useradd ")
        .map(|at| &rt[at..at + rt[at..].find('\n').unwrap_or(0)])
        .expect("a useradd line");
    assert!(
        user.contains("--uid 1000") && user.contains("--gid 1000") && user.ends_with("vilago"),
        "{user}"
    );
    assert!(
        rt.contains("userdel --remove ubuntu") && rt.contains("groupadd --gid 1000 vilago"),
        "Ubuntu's own user at 1000 goes first"
    );
    // **GNU coreutils, not uutils** (j2's review of #2055): 26.04's image
    // ships the Rust rewrite as `ls`, `date`, `stat` and the rest, which no
    // shell, script or agent here has met. Swapped in the apt layer, and the
    // build refuses an image whose `ls` isn't GNU's.
    assert!(
        rt.contains("--allow-remove-essential coreutils-from-gnu coreutils-from-uutils-"),
        "the runtime stage installs coreutils-from-gnu in uutils' place"
    );
    assert!(
        rt.contains("grep -q 'GNU coreutils'"),
        "the build checks the coreutils are GNU's"
    );
    // 26.04's build-essential Depends on coreutils-from-uutils, so it would
    // put uutils back: its parts are installed by name instead.
    let installs: Vec<&str> = rt
        .lines()
        .map(|l| l.trim().trim_end_matches('\\').trim())
        .collect();
    assert!(
        !installs.contains(&"build-essential"),
        "build-essential brings uutils back"
    );
    for part in [
        "libc6-dev",
        "gcc",
        "g++",
        "make",
        "dpkg-dev",
        "libcrypt-dev",
    ] {
        assert!(
            installs.contains(&part),
            "build-essential's {part} is installed"
        );
    }
}

/// **The binary has to land in the SHIPPED image, not the builder.** Copying
/// it in the builder stage would leave the runtime without it while every
/// string in this file still read correctly.
#[test]
fn mise_is_copied_into_the_image_that_ships() {
    let cf = std::fs::read_to_string(repo_root().join("deploy/Containerfile"))
        .expect("deploy/Containerfile is readable");
    assert!(
        runtime_stage(&cf).contains("COPY --from=mise /usr/local/bin/mise /usr/local/bin/mise"),
        "mise must be copied in after the runtime FROM, not before it"
    );
}

/// **The tool directory has to be UNDER the volume, and this asserts the
/// relationship rather than either string.**
///
/// mise defaults to `$HOME/.local/share/mise`, which is the container layer:
/// it survives `--restart=always` and is lost on every image update, so a
/// 222 MB runtime re-downloads each upgrade. Nothing fails when that happens,
/// which is why it needs a test -- and why the test compares the two paths
/// instead of matching one of them, since the failure is the two moving apart.
#[test]
fn the_tool_directory_is_inside_the_volume() {
    let cf = std::fs::read_to_string(repo_root().join("deploy/Containerfile"))
        .expect("deploy/Containerfile is readable");
    let rt = runtime_stage(&cf);
    let data = directive(rt, "ENV MISE_DATA_DIR=");
    let volume = directive(rt, "VOLUME ");
    assert!(
        data.starts_with(&format!("{volume}/")),
        "MISE_DATA_DIR ({data}) must be under the VOLUME ({volume}), \
         or installed tools are lost on every image update"
    );
}

/// **mise's rust homes are under the volume too** (#869): rustup keeps the
/// toolchain outside `MISE_DATA_DIR`, and in the container layer it was lost
/// on every image update, leaving `installs/rust/<v>` a dangling link.
#[test]
fn mises_rust_is_inside_the_volume() {
    let cf = std::fs::read_to_string(repo_root().join("deploy/Containerfile"))
        .expect("deploy/Containerfile is readable");
    let rt = runtime_stage(&cf);
    let volume = directive(rt, "VOLUME ");
    for var in ["ENV MISE_RUSTUP_HOME=", "ENV MISE_CARGO_HOME="] {
        let at = directive(rt, var);
        assert!(
            at.starts_with(&format!("{volume}/")),
            "{var}{at} must be under the VOLUME ({volume}), or the shared Rust is lost \
             on every image update"
        );
    }
}

/// The tests above prove the script. This proves the image runs the script --
/// the half that would otherwise let a Containerfile quietly stop calling it
/// while everything stayed green.
#[test]
fn the_image_calls_the_entrypoint() {
    let cf = std::fs::read_to_string(repo_root().join("deploy/Containerfile"))
        .expect("deploy/Containerfile is readable");
    assert!(
        cf.contains(r#"ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]"#),
        "the image must run the entrypoint, or none of the above applies to it"
    );
    assert!(
        cf.contains(r#"CMD ["run"]"#),
        "CMD must stay `run`: the entrypoint's default branch is what reads it"
    );
    assert!(
        cf.contains("deploy/entrypoint.sh"),
        "the entrypoint has to be copied into the image"
    );
}

/// **The image puts a file in the home, as `vilago`, before the VOLUME line**
/// (#793). Docker 29 with the containerd store makes a new volume root-owned
/// when the image has nothing under the mount point to copy in, and the image
/// runs as uid 1000, so a first run could not write its own home. MEASURED in
/// the Containerfile's note. Written after the VOLUME line, the file would be
/// discarded by the build; written as root, it would be copied in root-owned.
#[test]
fn a_new_volume_is_copied_in_owned_by_the_harness() {
    let cf = std::fs::read_to_string(repo_root().join("deploy/Containerfile"))
        .expect("deploy/Containerfile is readable");
    let rt = runtime_stage(&cf);
    let volume = directive(rt, "VOLUME ");
    let before = &rt[..rt.find("\nVOLUME ").expect("a VOLUME line")];
    let user = before
        .rfind("\nUSER ")
        .map(|at| before[at..].lines().nth(1).unwrap_or_default().trim())
        .expect("a USER line before the VOLUME");
    assert_eq!(
        user, "USER vilago",
        "the file is written as the harness's user"
    );
    assert!(
        before.contains(&format!("> {volume}/.volume")),
        "a file is written into {volume} before its VOLUME line, or a new volume is \
         root-owned"
    );
}
