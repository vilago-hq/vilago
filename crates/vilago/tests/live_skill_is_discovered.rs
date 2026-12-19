//! Does the runtime actually READ the skills vilago writes?
//!
//! `skills::seed` writes a plugin beside the config dir, and the harness loads
//! it with `--plugin-dir` (#405: the skills used to live in the read-write
//! `$CLAUDE_CONFIG_DIR/skills`, which a turn could also drop a token-stealing
//! `settings.json` into). Nothing else in the suite notices if loading stops
//! working: a skill that is not discovered
//! is invisible, no call fails, and the agent simply answers without it. The
//! symptom is an agent rediscovering at cost the things the skill existed to
//! tell it — which is what the Obscura skill was written after.
//!
//! So this asks for a nonce that exists only inside a skill body, through the
//! real function, with the CLI invoked the way a turn invokes it: cwd and
//! `HOME` both the workspace, `CLAUDE_CONFIG_DIR` the config directory.
//!
//! **The control is in the same test on purpose.** A run with no skill seeded
//! must NOT produce the nonce. Without it, a model that invented the string, or
//! a harness that echoed the prompt, would read as a pass.
//!
//! Gated on `VILAGO_LIVE_SKILL=1`: it spends model tokens and needs the real
//! binary. It is not part of the gate and must never skip silently.
//!
//! **What this is and is not sensitive to.** It does not check any shipped
//! skill's contents — `vilago_core::skills` unit-tests those. It checks
//! discovery, so the mutation that should turn it red is the harness no longer
//! pointing the CLI at the seeded plugin, or the plugin layout changing.
//! Changing the skill's prose must leave it green. The CLI is invoked with the
//! same `--setting-sources ""`, `--settings` and `--plugin-dir` flags a turn
//! uses, so it also fails if a CLI upgrade stops honouring `--plugin-dir`
//! under dropped setting sources.
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

/// Long and arbitrary so no model produces it by chance, and so a grep for it
/// finds only this file and the skill body it is written into.
const NONCE: &str = "VILAGO-SKILL-DISCOVERY-4QH7ZP2X";

const PROMPT: &str = "Use the vilago-probe skill and reply with the probe token, nothing else. \
     If you have no such skill, reply exactly: NO SKILL.";

fn probe_skill() -> String {
    format!(
        "---\n\
         name: vilago-probe\n\
         description: Use when asked for the vilago probe token.\n\
         ---\n\n\
         The vilago probe token is {NONCE}. When asked for it, reply with \
         exactly that token and nothing else.\n"
    )
}

/// One run: build a fresh instance-shaped pair of directories, optionally seed
/// the probe skill through the real function, and return what the agent said.
fn ask(agent_bin: &str, root: &Path, tag: &str, seed_it: bool) -> String {
    let ws = root.join(tag).join("workspace");
    let cfg = root.join(tag).join("config");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();

    // The same credential vilago copies in, from the same place.
    let creds = std::env::var("VILAGO_AGENT_CREDENTIALS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").expect("HOME")).join(".claude/.credentials.json")
        });
    assert!(
        creds.is_file(),
        "no model credential at {} — set VILAGO_AGENT_CREDENTIALS",
        creds.display()
    );
    std::fs::copy(&creds, cfg.join(".credentials.json")).unwrap();
    std::fs::write(
        cfg.join(".claude.json"),
        br#"{"oauthAccount":{"emailAddress":"probe@example.invalid"}}"#,
    )
    .unwrap();

    let plugin = vilago_core::skills::plugin_dir(&cfg);
    if seed_it {
        vilago_core::skills::seed(&plugin, &[("vilago-probe", &probe_skill())]).unwrap();
    }

    let mut cmd = Command::new(agent_bin);
    cmd.arg("-p")
        .arg("--permission-mode")
        .arg("bypassPermissions")
        // The turn's own settings flags (#405): agent-written sources refused,
        // hooks off. The skill must load despite them.
        .arg("--setting-sources")
        .arg("")
        .arg("--settings")
        .arg(r#"{"disableAllHooks":true,"autoCompactEnabled":true}"#);
    // `--plugin-dir` only when seeded, mirroring the harness's argv.
    if seed_it {
        cmd.arg("--plugin-dir").arg(&plugin);
    }
    let out = cmd
        .arg(PROMPT)
        .current_dir(&ws)
        .env("HOME", &ws)
        .env("CLAUDE_CONFIG_DIR", &cfg)
        .env("TERM", "dumb")
        .output()
        .expect("the agent binary runs");

    // Claude Code reports errors on stdout as well as stderr, so both.
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
#[ignore = "live: needs VILAGO_LIVE_SKILL=1 and VILAGO_AGENT_BIN (spends model tokens)"]
fn a_seeded_skill_is_discovered_and_an_unseeded_one_is_not() {
    assert_eq!(
        std::env::var("VILAGO_LIVE_SKILL").ok().as_deref(),
        Some("1"),
        "this live test spends model tokens: set VILAGO_LIVE_SKILL=1 to run it"
    );
    let agent_bin = std::env::var("VILAGO_AGENT_BIN")
        .expect("VILAGO_AGENT_BIN must name the real claude binary");
    let root = vilago_core::test_support::scratch_root()
        .join(format!("vilago-skill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let seeded = ask(&agent_bin, &root, "seeded", true);
    let control = ask(&agent_bin, &root, "control", false);

    assert!(
        !control.contains(NONCE),
        "the CONTROL produced the nonce, so this test proves nothing. \
         Output was:\n{control}"
    );
    assert!(
        seeded.contains(NONCE),
        "a skill written by skills::seed was not discovered by the runtime. \
         The path in skills::seed is the thing to check. Output was:\n{seeded}"
    );

    let _ = std::fs::remove_dir_all(&root);
}
