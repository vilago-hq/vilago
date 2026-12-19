//! Where a turn's binary comes from when `config.toml` does not say.
//!
//! **These run the real binary against a PATH and a `mise` that the test
//! controls entirely.** Not a unit test of the lookup: what needs pinning is
//! the ORDER in `find_agent_bin`, and a test of either lookup on its own
//! passes when the call site stops consulting one of them. The fake `mise` is
//! a script that answers the two questions the harness asks, so the resolution
//! that comes back is decided by this file and nothing on the machine.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The version the fake mise claims to have installed.
const VERSION: &str = "9.9.9";

#[test]
fn with_nothing_on_path_the_binary_comes_from_mise() {
    let t = Rig::new("viamise");
    t.fake_mise(Some(&t.real_binary("claude")));
    t.config_without_a_pin();
    let out = t.check();
    let said = said(&out);
    assert!(out.status.success(), "should resolve via mise:\n{said}");
    assert!(
        said.contains("(via mise)"),
        "the source is not reported as mise:\n{said}"
    );
    assert!(
        said.contains(&format!("claude/{VERSION}/claude")),
        "the path mise gave is not the one used:\n{said}"
    );
}

/// **The case the fallback exists for.** mise puts a SHIM on PATH, and this
/// harness refuses those -- so before this, an install whose CLI came from
/// mise had to name an exact path in `config.toml`, which is the pin that then
/// stops following upgrades. A shim on PATH is now a miss, not an error.
#[test]
fn a_shim_on_path_falls_through_to_mise_instead_of_failing() {
    let t = Rig::new("shimpath");
    t.shim_on_path("claude");
    t.fake_mise(Some(&t.real_binary("claude")));
    t.config_without_a_pin();
    let out = t.check();
    let said = said(&out);
    assert!(
        out.status.success(),
        "a shim on PATH should fall through, not fail:\n{said}"
    );
    assert!(
        said.contains("(via mise)"),
        "it did not fall through to mise:\n{said}"
    );
}

/// A real binary on PATH wins, because it is more specific than "whatever mise
/// has". If this ever flips, an operator who put a build on PATH deliberately
/// would silently get mise's copy instead.
#[test]
fn a_real_binary_on_path_wins_over_mise() {
    let t = Rig::new("pathwins");
    let on_path = t.binary_on_path("claude");
    t.fake_mise(Some(&t.real_binary("claude")));
    t.config_without_a_pin();
    let out = t.check();
    let said = said(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("(on PATH)"), "PATH did not win:\n{said}");
    assert!(
        said.contains(&on_path.display().to_string()),
        "the PATH binary is not the one used:\n{said}"
    );
}

/// A pin still beats both, or an operator has no way to override.
#[test]
fn a_pin_wins_over_path_and_mise() {
    let t = Rig::new("pinwins");
    t.binary_on_path("claude");
    t.fake_mise(Some(&t.real_binary("claude")));
    let pinned = t.real_binary("pinned-claude");
    t.config_with_pin(&pinned);
    let out = t.check();
    let said = said(&out);
    assert!(out.status.success(), "{said}");
    assert!(
        said.contains("(pinned in config.toml)"),
        "the pin did not win:\n{said}"
    );
    assert!(said.contains("pinned-claude"), "{said}");
}

/// **What it says when there is nothing anywhere.** "not found" on a box where
/// the binary is plainly on PATH, refused for being a shim, is the answer that
/// wastes an hour -- so the refusal names both halves.
#[test]
fn a_shim_on_path_and_no_mise_copy_says_both() {
    let t = Rig::new("neither");
    t.shim_on_path("claude");
    t.fake_mise(None);
    t.config_without_a_pin();
    let out = t.check();
    let said = said(&out);
    assert!(!out.status.success(), "nothing to run should fail:\n{said}");
    assert!(
        said.contains("version manager") || said.contains("script"),
        "the refusal does not say what was wrong with the PATH copy:\n{said}"
    );
    assert!(
        said.contains("mise has no claude installed"),
        "the refusal does not say mise had none either:\n{said}"
    );
    assert!(
        said.contains("mise install claude@latest"),
        "the refusal does not say how to fix it:\n{said}"
    );
}

/// **mise's answer is not taken on trust.** It resolves `--tool=` to a real
/// binary today; a future mise that pointed at its own shim directory would
/// otherwise be believed on its say-so, and the sandbox failure `shim_reason`
/// exists to prevent would come back through the one door nobody was watching.
#[test]
fn a_shim_that_mise_hands_back_is_refused_too() {
    let t = Rig::new("miseshim");
    let shim = t.bin.join("mise-shim-claude");
    std::fs::write(&shim, "#!/bin/sh\nexec mise x -- claude \"$@\"\n").expect("the shim");
    chmod(&shim, 0o755);
    t.mise_script(&format!(
        "case \"$1 $2\" in\n  \"latest claude\") echo \"{VERSION}\" ;;\n  \"which claude\")  echo \"{}\" ;;\n  *) exit 1 ;;\nesac\n",
        shim.display()
    ));
    t.config_without_a_pin();
    let out = t.check();
    let said = said(&out);
    assert!(
        !out.status.success(),
        "a shim from mise was accepted:\n{said}"
    );
    assert!(
        said.contains("mise resolved claude"),
        "the refusal does not say mise was the source:\n{said}"
    );
}

/// **A mise that exited non-zero is not believed, whatever it printed.**
/// The repository's rule is to gate on the exit status rather than on output,
/// and this is the case that tells the two apart: the fake prints a perfectly
/// good version AND exits 1. Reading stdout alone would install against it.
#[test]
fn a_mise_that_failed_is_not_believed_even_with_output() {
    let t = Rig::new("misefail");
    let real = t.real_binary("claude");
    t.mise_script(&format!(
        "case \"$1 $2\" in\n  \"latest claude\") echo \"{VERSION}\"; exit 1 ;;\n  \"which claude\")  echo \"{}\" ;;\n  *) exit 1 ;;\nesac\n",
        real.display()
    ));
    t.config_without_a_pin();
    let out = t.check();
    let said = said(&out);
    assert!(
        !out.status.success(),
        "a failed `mise latest` was trusted because it printed something:\n{said}"
    );
    assert!(
        !said.contains("via mise"),
        "the version from a failed `mise latest` was used anyway:\n{said}"
    );
    assert!(
        said.contains("mise install claude@latest"),
        "the refusal does not say how to fix it:\n{said}"
    );
}

/// **A path mise names but does not have is not a binary.** An interrupted
/// prune leaves the version recorded while the directory is gone, and that is
/// the same dead-pin failure from the other direction -- it would surface as
/// ENOENT on somebody's turn rather than here.
#[test]
fn a_path_mise_names_that_is_not_there_is_not_used() {
    let t = Rig::new("misegone");
    let gone = t.home.join("installs/claude/9.9.9/claude");
    t.mise_script(&format!(
        "case \"$1 $2\" in\n  \"latest claude\") echo \"{VERSION}\" ;;\n  \"which claude\")  echo \"{}\" ;;\n  *) exit 1 ;;\nesac\n",
        gone.display()
    ));
    t.config_without_a_pin();
    let out = t.check();
    let said = said(&out);
    assert!(
        !out.status.success(),
        "a path that is not there was used as the binary:\n{said}"
    );
    assert!(
        !said.contains("via mise"),
        "a path that is not there was reported as resolved:\n{said}"
    );
    assert!(
        !said.contains("9.9.9/claude"),
        "the absent path reached the output as if it were usable:\n{said}"
    );
}

/// **A `mise which` that failed is not believed either.** Same rule as
/// `latest`, and it needs its own case because the two guards cover for each
/// other: an empty path is not a file, so the `is_file` check alone hides a
/// missing status check. Here the path mise prints is real AND it exits 1.
#[test]
fn a_which_that_failed_is_not_believed_even_with_a_real_path() {
    let t = Rig::new("whichfail");
    let real = t.real_binary("claude");
    t.mise_script(&format!(
        "case \"$1 $2\" in\n  \"latest claude\") echo \"{VERSION}\" ;;\n  \"which claude\")  echo \"{}\"; exit 1 ;;\n  *) exit 1 ;;\nesac\n",
        real.display()
    ));
    t.config_without_a_pin();
    let out = t.check();
    let said = said(&out);
    assert!(
        !out.status.success(),
        "a failed `mise which` was trusted because the path it printed exists:\n{said}"
    );
    assert!(
        !said.contains("via mise"),
        "the path from a failed `mise which` was used:\n{said}"
    );
}

/// **Nothing installed is `exit 0` and silence, and it must stop here.**
///
/// MEASURED 2026-09-24: that is what the real `mise latest --installed` does
/// for a tool it knows and has none of -- the fresh-container case. And the
/// next call does NOT catch it: `mise which claude --tool=claude@`, version
/// left empty, exits 0 and hands back the `latest` path. So without the
/// empty-output guard the harness resolves a version it never asked for and
/// reports it as the one it did.
#[test]
fn an_empty_version_is_not_passed_on_as_a_version() {
    let t = Rig::new("emptyver");
    let real = t.real_binary("claude");
    // `latest` succeeds and says nothing; `which` answers ANY version,
    // including the empty one, exactly as the real mise does.
    t.mise_script(&format!(
        "case \"$1 $2\" in\n  \"latest claude\") exit 0 ;;\n  \"which claude\")  echo \"{}\" ;;\n  *) exit 1 ;;\nesac\n",
        real.display()
    ));
    t.config_without_a_pin();
    let out = t.check();
    let said = said(&out);
    assert!(
        !out.status.success(),
        "an empty version was passed to `mise which` and the answer used:\n{said}"
    );
    assert!(
        !said.contains("via mise"),
        "the harness resolved a version it never chose:\n{said}"
    );
}

// ------------------------------------------------------------------ the rig

struct Rig {
    home: PathBuf,
    /// The ONLY directory on the child's PATH.
    bin: PathBuf,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let home = vilago_core::test_support::scratch_root().join(format!(
            "vilago-misefb-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&home);
        let bin = home.join("path");
        std::fs::create_dir_all(&bin).expect("the rig");
        Self { home, bin }
    }

    /// A file `resolve_agent_bin` accepts: it exists, it is executable, it does
    /// not start with `#!`, and its name is not a version manager's. Never run.
    fn real_binary(&self, name: &str) -> PathBuf {
        let d = self.home.join("installs/claude").join(VERSION);
        std::fs::create_dir_all(&d).expect("the install dir");
        let p = d.join(name);
        std::fs::write(&p, b"\x7fELF not really, but not a `#!` either\n").expect("the binary");
        chmod(&p, 0o755);
        p
    }

    /// The same, but on the rig's PATH rather than in mise's tree.
    fn binary_on_path(&self, name: &str) -> PathBuf {
        let p = self.bin.join(name);
        std::fs::write(&p, b"\x7fELF not really, but not a `#!` either\n").expect("the binary");
        chmod(&p, 0o755);
        p
    }

    /// A `#!` script under the tool's name: the first shape `shim_reason`
    /// refuses, and the one mise actually installs on a workstation.
    fn shim_on_path(&self, name: &str) {
        let p = self.bin.join(name);
        std::fs::write(&p, "#!/bin/sh\nexec mise x -- claude \"$@\"\n").expect("the shim");
        chmod(&p, 0o755);
    }

    /// A `mise` answering the two questions the harness asks, and nothing else.
    ///
    /// `None` means it has the tool in its registry but nothing installed.
    ///
    /// **That exits 0 with no output, not 1.** MEASURED 2026-09-24 against the
    /// real mise: `mise latest ripgrep --installed` on a box with no ripgrep
    /// exits 0 and prints nothing; exiting 1 is what an UNKNOWN tool does.
    /// This fixture said 1, which modelled the rare case and left the guard
    /// for the common one unexecuted.
    fn fake_mise(&self, resolves_to: Option<&Path>) {
        match resolves_to {
            Some(p) => self.mise_script(&format!(
                r#"case "$1 $2" in
  "latest claude") echo "{VERSION}" ;;
  "which claude")  echo "{}" ;;
  *) exit 1 ;;
esac
"#,
                p.display()
            )),
            None => self.mise_script("exit 0\n"),
        }
    }

    /// The body of the fake mise, for the failure shapes the convenience
    /// wrapper cannot express. **Each of the three tests using this closed a
    /// mutation that survived**: the wrapper only ever produced mise answers
    /// that were correct, so three guards in `mise.rs` were never executed.
    fn mise_script(&self, body: &str) {
        let p = self.bin.join("mise");
        std::fs::write(&p, format!("#!/bin/sh\n{body}")).expect("the fake mise");
        chmod(&p, 0o755);
    }

    fn config_without_a_pin(&self) {
        self.write_config(
            "[providers.cc]\n\
             kind = \"claude-code\"\n\
             model = \"claude-sonnet-5\"\n",
        );
    }

    fn config_with_pin(&self, bin: &Path) {
        self.write_config(&format!(
            "[providers.cc]\n\
             kind = \"claude-code\"\n\
             bin = \"{}\"\n\
             model = \"claude-sonnet-5\"\n",
            bin.display()
        ));
    }

    fn write_config(&self, text: &str) {
        std::fs::write(self.home.join("config.toml"), text).expect("the config");
    }

    /// **PATH is replaced, not extended.** Inheriting the runner's PATH would
    /// let a real `claude` or `mise` on the machine decide the result, and the
    /// test would pass or fail on whoever is running it.
    fn check(&self) -> Output {
        Command::new(env!("CARGO_BIN_EXE_vilago"))
            .args(["config", "check"])
            .env("VILAGO_HOME", &self.home)
            .env("HOME", &self.home)
            .env("PATH", &self.bin)
            .output()
            .expect("running vilago")
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn chmod(p: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).expect("chmod");
    }
    #[cfg(not(unix))]
    let _ = (p, mode);
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}
