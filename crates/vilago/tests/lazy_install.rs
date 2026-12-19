//! When does the harness fetch a runtime, and when must it not?
//!
//! **The expensive answer is the wrong one.** `setup` with no `--provider`
//! probes openrouter, claude, codex and ollama in order and takes the first
//! that authenticates. Installing inside that loop would download 223 MB to
//! answer "is claude available" -- and answer it wrong, because it would be,
//! afterwards, having chosen for the person.
//!
//! These drive the real binary against a `mise` the test writes, which RECORDS
//! every invocation. The probe fails in all of them, because a fake `claude`
//! cannot answer `efforts::ask_claude` -- and that is fine. What is being
//! asserted is what the harness ASKED MISE TO DO on the way there, which is
//! the decision under test. A test that needed the probe to succeed would need
//! a real logged-in CLI and would not run anywhere.

use std::path::{Path, PathBuf};
use std::process::Command;

#[test]
fn naming_a_provider_installs_the_runtime_it_needs() {
    let t = Rig::new("named");
    t.fake_mise_with_nothing_installed();
    let out = t.setup(&["--provider", "claude", "--no-serve"]);
    let log = t.mise_log();
    assert!(
        log.iter().any(|l| l.starts_with("install ")),
        "naming claude did not install it.\nmise saw: {log:#?}\nvilago said: {out}"
    );
    assert!(
        log.iter().any(|l| l.contains("claude@")),
        "the install did not name claude: {log:#?}"
    );
}

/// **The one that keeps `setup` cheap.** If this ever goes red, a bare
/// `vilago setup` downloads a 223 MB runtime to decide whether it is available.
#[test]
fn detection_never_installs_anything() {
    let t = Rig::new("detect");
    t.fake_mise_with_nothing_installed();
    let out = t.setup(&["--no-serve"]);
    let log = t.mise_log();
    // **Not vacuous.** "nothing was installed" is trivially true if detection
    // never reached claude at all, so this first asserts that it DID -- the
    // probe asks mise whether claude is there before deciding it is not
    // available. MEASURED: detection asks about claude and then codex.
    assert!(
        log.iter().any(|l| l.starts_with("latest claude")),
        "detection never got as far as claude, so proving it did not install \
         claude proves nothing.\nmise saw: {log:#?}\nvilago said: {out}"
    );
    let installs: Vec<&String> = log.iter().filter(|l| l.starts_with("install ")).collect();
    assert!(
        installs.is_empty(),
        "detection installed something.\nmise saw: {log:#?}\nvilago said: {out}"
    );
}

/// An operator who named a binary has answered the question already. Fetching
/// another copy would be slow and would ignore what they said.
#[test]
fn an_explicit_bin_installs_nothing() {
    let t = Rig::new("withbin");
    t.fake_mise_with_nothing_installed();
    let bin = t.real_binary("claude");
    let out = t.setup(&[
        "--provider",
        "claude",
        "--bin",
        &bin.display().to_string(),
        "--no-serve",
    ]);
    let log = t.mise_log();
    assert!(
        !log.iter().any(|l| l.starts_with("install ")),
        "a named --bin still triggered an install.\nmise saw: {log:#?}\nvilago said: {out}"
    );
}

/// Already installed is already installed. This is the second run of the same
/// `setup`, and it must not re-download.
#[test]
fn a_runtime_that_is_already_there_is_not_fetched_again() {
    let t = Rig::new("already");
    let bin = t.real_binary("claude");
    t.fake_mise_resolving_to(&bin);
    let out = t.setup(&["--provider", "claude", "--no-serve"]);
    let log = t.mise_log();
    assert!(
        !log.iter().any(|l| l.starts_with("install ")),
        "an installed runtime was fetched again.\nmise saw: {log:#?}\nvilago said: {out}"
    );
    assert!(
        log.iter().any(|l| l.starts_with("latest claude")),
        "it did not even check whether claude was installed: {log:#?}"
    );
}

/// **The line says what ARRIVES, not what the disk must hold.**
///
/// It printed `needs()` once -- twice the install size -- so a claude fetch
/// announced "about 446.0 MiB" for a 223 MB CLI, and a person reading it would
/// think the CLI had doubled. Nothing caught that, because nothing read the
/// output; a mutation putting `need` back survived a whole sweep.
#[test]
fn the_fetch_line_reports_the_download_and_not_the_headroom() {
    let t = Rig::new("fetchline");
    t.fake_mise_with_nothing_installed();
    let out = t.setup(&["--provider", "claude", "--no-serve"]);
    assert!(
        out.contains("fetching it with mise"),
        "the fetch line was never printed, so this proves nothing:\n{out}"
    );
    assert!(
        out.contains("223.0 MiB"),
        "the line does not name the download size:\n{out}"
    );
    assert!(
        !out.contains("446.0 MiB"),
        "the line reports the disk headroom as if it were the download:\n{out}"
    );
    assert!(
        out.contains("\"claude\""),
        "the line does not say which provider it is for:\n{out}"
    );
}

// ------------------------------------------------------------------ the rig

struct Rig {
    home: PathBuf,
    bin: PathBuf,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let home = vilago_core::test_support::scratch_root().join(format!(
            "vilago-lazy-{tag}-{}-{}",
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

    /// A `mise` that records every call and has nothing installed.
    ///
    /// **`latest <tool> --installed` exits 0 printing nothing**, which is what
    /// the real mise does for a tool it knows and has none of -- MEASURED, and
    /// the case a fixture saying "exit 1" would miss.
    fn fake_mise_with_nothing_installed(&self) {
        self.mise_script(
            r#"case "$1" in
  latest)  [ "$3" = "--installed" ] && exit 0 ; echo "9.9.9" ;;
  which)   exit 1 ;;
  install) exit 1 ;;
  *) exit 1 ;;
esac
"#,
        );
    }

    /// A `mise` that already has the tool, resolving to `p`.
    fn fake_mise_resolving_to(&self, p: &Path) {
        self.mise_script(&format!(
            r#"case "$1" in
  latest)  echo "9.9.9" ;;
  which)   echo "{}" ;;
  install) exit 1 ;;
  *) exit 1 ;;
esac
"#,
            p.display()
        ));
    }

    /// Every fake mise logs its whole argv first. The log is the assertion
    /// surface: what the harness ASKED FOR is the decision under test, and it
    /// is observable without a real download.
    fn mise_script(&self, body: &str) {
        let p = self.bin.join("mise");
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\necho \"$*\" >> \"{}\"\n{body}",
                self.home.join("mise.log").display()
            ),
        )
        .expect("the fake mise");
        chmod(&p, 0o755);
    }

    fn mise_log(&self) -> Vec<String> {
        std::fs::read_to_string(self.home.join("mise.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// A file `resolve_agent_bin` accepts: exists, executable, not a `#!`
    /// script, and its name is not a version manager's.
    fn real_binary(&self, name: &str) -> PathBuf {
        let p = self.bin.join(name);
        std::fs::write(&p, b"\x7fELF not really, but not a `#!` either\n").expect("the binary");
        chmod(&p, 0o755);
        p
    }

    /// **PATH is replaced, not extended**, so a real `claude` or `mise` on the
    /// machine cannot decide the result. stdin is closed, so `choose_or_ask`
    /// sees a non-terminal and returns the probe failure rather than prompting.
    fn setup(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_vilago"))
            .arg("setup")
            .args(args)
            .env("VILAGO_HOME", &self.home)
            .env("HOME", &self.home)
            .env("PATH", &self.bin)
            .env_remove("OPENROUTER_API_KEY")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("running vilago setup");
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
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
