//! `vilago config check` run as a process.
//!
//! Through the binary rather than by calling `config_cmd`, because what is
//! being pinned is the EXIT STATUS. A check that reads a broken config,
//! prints the reason and returns 0 is worse than no check at all — the
//! operator's `&&` carries on — and a test that calls the function and reads
//! its `Result` cannot tell the two apart. `Command::status()` can.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The key in the fixture. It is not a live credential; it is here so a test
/// can demand it never reaches the output.
const KEY: &str = "sk-or-THIS-MUST-NOT-BE-PRINTED";

/// **The CLI provider names an explicit `bin`, always.** Leaving it out sends
/// `resolve_agent_bin` to `which("claude")`, and then the result depends on
/// whether the machine running the test has the CLI installed and whether what
/// it finds is a mise shim. A fixture that passes on this box and fails in CI
/// is not a fixture.
fn good(home: &Path) {
    let bin = fake_cli(home, "claude");
    write(
        home,
        &format!(
            "[agents]\n\
             \"yuki/j2\" = \"openrouter\"\n\
             \n\
             [providers.openrouter]\n\
             kind = \"openai-compatible\"\n\
             base_url = \"https://openrouter.ai/api/v1\"\n\
             api_key = \"{KEY}\"\n\
             model = \"z-ai/glm-5.3-flash\"\n\
             \n\
             [providers.cc]\n\
             kind = \"claude-code\"\n\
             bin = \"{}\"\n\
             model = \"claude-sonnet-5\"\n",
            bin.display()
        ),
    );
}

/// A file that `resolve_agent_bin` accepts: it exists, it is executable, it
/// does not start with `#!`, and its name is not a version manager's. It is
/// never run -- `config check` resolves the path and stops.
fn fake_cli(home: &Path, name: &str) -> PathBuf {
    std::fs::create_dir_all(home).expect("the home");
    let p = home.join(name);
    std::fs::write(&p, b"\x7fELF not really, but not a `#!` either\n").expect("the fake CLI");
    set_x(&p);
    p
}

#[cfg(unix)]
fn set_x(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

#[cfg(not(unix))]
fn set_x(_p: &Path) {}

#[test]
fn a_good_config_loads_and_names_every_provider() {
    let home = scratch("good");
    good(&home);
    let out = check(&home);
    let said = said(&out);
    assert!(
        out.status.success(),
        "a valid config should check clean:\n{said}"
    );
    assert!(
        said.contains("openrouter"),
        "the routed provider is not named:\n{said}"
    );
    assert!(
        said.contains("cc"),
        "the CLI provider is not named:\n{said}"
    );
    assert!(
        said.contains("yuki/j2"),
        "the agent pin is not shown:\n{said}"
    );
}

/// **Whether pictures work, from the command an operator runs** (#504). The
/// fixture's OpenRouter provider holds a key but there is no `[images]`, so
/// the check says pictures are off and which `key_from` turns them on; with
/// that block added, it says they are on and with whose key. Never the key.
#[test]
fn the_check_says_whether_pictures_work_and_with_which_key() {
    let home = scratch("pictures");
    good(&home);
    let out = check(&home);
    let before = said(&out);
    assert!(out.status.success(), "{before}");
    let off = "  pictures: off -- no [images]. `[images]` with `key_from = \"openrouter\"` \
               turns them on with provider openrouter's key";
    assert!(before.lines().any(|l| l == off), "wanted {off:?}\n{before}");

    let with = std::fs::read_to_string(home.join("config.toml")).unwrap()
        + "\n[images]\nkey_from = \"openrouter\"\n";
    write(&home, &with);
    let out = check(&home);
    let after = said(&out);
    assert!(out.status.success(), "{after}");
    let on = "  pictures: on -- google/gemini-3-pro-image at https://openrouter.ai/api/v1, \
              with provider openrouter's key";
    assert!(after.lines().any(|l| l == on), "wanted {on:?}\n{after}");
    assert!(!after.contains(KEY), "the key was printed:\n{after}");
}

/// **An `[images]` at OpenAI's address speaks its Images API, and the check
/// says so** (#2219): with no model named, OpenAI's picture model, and the
/// key's file, never the key.
#[test]
fn the_check_names_openais_images_api_for_an_images_block_at_its_address() {
    let home = scratch("pictures-openai");
    good(&home);
    std::fs::create_dir_all(home.join("secrets")).unwrap();
    std::fs::write(home.join("secrets/openai"), format!("{KEY}\n")).unwrap();
    let with = std::fs::read_to_string(home.join("config.toml")).unwrap()
        + "\n[images]\nbase_url = \"https://api.openai.com/v1\"\napi_key_file = \"secrets/openai\"\n";
    write(&home, &with);
    let out = check(&home);
    let said = said(&out);
    assert!(out.status.success(), "{said}");
    let on = "  pictures: on -- gpt-image-2.6-sunburst at https://api.openai.com/v1 (OpenAI's \
              Images API), with the key in secrets/openai";
    assert!(said.lines().any(|l| l == on), "wanted {on:?}\n{said}");
    assert!(!said.contains(KEY), "the key was printed:\n{said}");
}

/// **A borrowed key for another address is refused, and the check says so**
/// (#508): `[images]` and `[realtime]` both borrow OpenRouter's key but point
/// elsewhere -- `[realtime]` at its default, OpenAI's address. Each line names
/// both addresses and what to change; never the key.
#[test]
fn the_check_names_a_borrowed_key_sent_to_another_address() {
    let home = scratch("key-elsewhere");
    good(&home);
    let with = std::fs::read_to_string(home.join("config.toml")).unwrap()
        + "\n[images]\nkey_from = \"openrouter\"\nbase_url = \"https://images.example.test/v1\"\n\
           \n[realtime]\nkey_from = \"openrouter\"\n";
    write(&home, &with);
    let out = check(&home);
    let said = said(&out);
    let pictures = "  pictures: [images] is set but can't be used: [images] key_from = \"openrouter\" \
                    would send provider \"openrouter\"'s key to https://images.example.test/v1, but \
                    that provider sends it to https://openrouter.ai/api/v1. Set [images] base_url to \
                    https://openrouter.ai/api/v1, or give [images] its own api_key_file";
    assert!(
        said.lines().any(|l| l == pictures),
        "wanted {pictures:?}\n{said}"
    );
    let calls =
        "  live calls: [realtime] is set but can't be used: [realtime] key_from = \"openrouter\" \
                 would send provider \"openrouter\"'s key to https://api.openai.com/v1, but that \
                 provider sends it to https://openrouter.ai/api/v1. Set [realtime] base_url to \
                 https://openrouter.ai/api/v1, or give [realtime] its own api_key_file";
    assert!(said.lines().any(|l| l == calls), "wanted {calls:?}\n{said}");
    assert!(!said.contains(KEY), "the key was printed:\n{said}");
}

/// The pairing is the point. "does not contain the key" passes on a command
/// that prints nothing at all, so it is only worth anything next to an
/// assertion that the command DID print what it is for.
#[test]
fn the_api_key_is_never_printed() {
    let home = scratch("secret");
    good(&home);
    let out = check(&home);
    let said = said(&out);
    assert!(
        said.contains("openrouter"),
        "nothing was printed, so the absence proves nothing:\n{said}"
    );
    assert!(!said.contains(KEY), "the key reached the output:\n{said}");
    assert!(
        !said.contains("sk-or-"),
        "a key-shaped string reached the output:\n{said}"
    );
}

#[test]
fn an_agent_pinned_to_an_undefined_provider_fails() {
    let home = scratch("undefined");
    write(
        &home,
        "[agents]\n\
         \"yuki/j2\" = \"typo\"\n\
         \n\
         [providers.openrouter]\n\
         kind = \"openai-compatible\"\n\
         base_url = \"https://openrouter.ai/api/v1\"\n\
         model = \"z-ai/glm-5.3-flash\"\n",
    );
    let out = check(&home);
    let said = said(&out);
    assert!(
        !out.status.success(),
        "an undefined pin checked clean:\n{said}"
    );
    assert!(
        said.contains("typo"),
        "the reason does not name the bad pin:\n{said}"
    );
}

#[test]
fn a_config_that_is_not_toml_fails() {
    let home = scratch("malformed");
    write(
        &home,
        "[providers.openrouter\nkind = \"openai-compatible\"\n",
    );
    let out = check(&home);
    let said = said(&out);
    assert!(
        !out.status.success(),
        "unparseable TOML checked clean:\n{said}"
    );
}

#[test]
fn a_config_with_no_providers_fails() {
    let home = scratch("empty");
    write(&home, "# nothing here yet\n");
    let out = check(&home);
    let said = said(&out);
    assert!(
        !out.status.success(),
        "a config defining no provider checked clean:\n{said}"
    );
}

/// **An empty `[providers]` is a first run with no AI** (#2123): it checks
/// clean, where a file with no `[providers]` at all still doesn't parse.
#[test]
fn a_config_with_an_empty_providers_table_checks_clean() {
    let home = scratch("no-ai-yet");
    write(&home, "chatmail = \"nine.testrun.org\"\n\n[providers]\n");
    let out = check(&home);
    let said = said(&out);
    assert!(
        out.status.success(),
        "a first run with no AI didn't check clean:\n{said}"
    );
}

#[test]
fn a_missing_config_fails_and_says_where_it_looked() {
    let home = scratch("absent");
    std::fs::create_dir_all(&home).expect("the home");
    let out = check(&home);
    let said = said(&out);
    assert!(
        !out.status.success(),
        "a missing config checked clean:\n{said}"
    );
    assert!(
        said.contains("config.toml"),
        "the reason does not say which file is missing:\n{said}"
    );
}

/// `vilago config` with nothing after it, and `vilago config <typo>`, are the
/// two ways to reach the command and get no check. Both have to be failures:
/// a usage line on stdout and status 0 is the shape that makes `config check`
/// look like it passed when it never ran.
#[test]
fn config_without_a_working_subcommand_fails() {
    for sub in [None, Some("chekc")] {
        let home = scratch(sub.unwrap_or("bare"));
        good(&home);
        let mut c = vilago(&home);
        c.arg("config");
        if let Some(s) = sub {
            c.arg(s);
        }
        let out = c.output().expect("running vilago");
        let said = said(&out);
        assert!(
            !out.status.success(),
            "`vilago config {}` exited 0 without checking anything:\n{said}",
            sub.unwrap_or("")
        );
        assert!(
            said.contains("usage: vilago config <check|show|set"),
            "the refusal does not say what to run instead:\n{said}"
        );
        if let Some(s) = sub {
            assert!(
                said.contains(s),
                "the refusal does not repeat what was typed:\n{said}"
            );
        }
    }
}

/// **#256's trigger, as a test.** `bin` names an exact version; upgrading the
/// CLI leaves the pin behind and mise keeps the old install, so nothing fails
/// until someone prunes it. Before this, the dead pin went through
/// `resolve_agent_bin` untouched -- `shim_reason` returns `None` for a path
/// that is not there -- and surfaced as ENOENT on somebody's turn, saying
/// nothing about `config.toml`.
#[test]
fn a_pin_left_behind_by_an_upgrade_is_found_without_a_restart() {
    let home = scratch("deadpin");
    let gone = home.join("claude/2.1.278/claude");
    write(
        &home,
        &format!(
            "[providers.cc]\n\
             kind = \"claude-code\"\n\
             bin = \"{}\"\n\
             model = \"claude-sonnet-5\"\n",
            gone.display()
        ),
    );
    let out = check(&home);
    let said = said(&out);
    assert!(
        !out.status.success(),
        "a pin at a path that is gone checked clean:\n{said}"
    );
    assert!(
        said.contains("2.1.278"),
        "the reason does not name the path that is gone:\n{said}"
    );
    assert!(
        said.contains("mise which claude"),
        "the reason does not say how to repoint it:\n{said}"
    );
}

#[test]
fn a_pin_at_a_file_nobody_can_execute_is_found() {
    let home = scratch("noexec");
    let bin = fake_cli(&home, "claude");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    }
    write(
        &home,
        &format!(
            "[providers.cc]\n\
             kind = \"claude-code\"\n\
             bin = \"{}\"\n\
             model = \"claude-sonnet-5\"\n",
            bin.display()
        ),
    );
    let out = check(&home);
    let said = said(&out);
    assert!(
        !out.status.success(),
        "a pin at a non-executable file checked clean:\n{said}"
    );
    assert!(
        said.contains("not executable"),
        "the reason does not say what is wrong with it:\n{said}"
    );
}

/// Both of them, in one run. The install this was filed against pins the same
/// stale path under two providers, and a check that stopped at the first would
/// have to be run twice to find out.
#[test]
fn every_broken_provider_is_reported_not_just_the_first() {
    let home = scratch("both");
    write(
        &home,
        &format!(
            "[providers.cc]\n\
             kind = \"claude-code\"\n\
             bin = \"{0}/gone-a/claude\"\n\
             \n\
             [providers.work]\n\
             kind = \"claude-code\"\n\
             bin = \"{0}/gone-b/claude\"\n",
            home.display()
        ),
    );
    let out = check(&home);
    let said = said(&out);
    assert!(
        !out.status.success(),
        "two dead pins checked clean:\n{said}"
    );
    assert!(
        said.contains("gone-a"),
        "the first bad pin is missing:\n{said}"
    );
    assert!(
        said.contains("gone-b"),
        "the second bad pin is missing:\n{said}"
    );
    assert!(
        said.contains("2 provider(s)"),
        "the count does not say how many:\n{said}"
    );
}

/// **A token file named but not there is a provider that cannot work.**
///
/// It passed with exit 0 until now: `deny_unknown_fields` validated the field
/// NAME at load, and nothing validated the PATH until a turn tried to read it.
/// The same half-checked line `bin` was. Found by the merge agent validating a
/// config edit, 2026-09-24.
#[test]
fn a_token_file_that_is_not_there_fails() {
    let home = scratch("notoken");
    write(
        &home,
        "[providers.cc]\n\
         kind = \"claude-code\"\n\
         oauth_token_file = \"secrets/claude-oauth-token\"\n",
    );
    let out = check(&home);
    let said = said(&out);
    assert!(
        !out.status.success(),
        "a token file that is not there checked clean:\n{said}"
    );
    assert!(
        said.contains("claude-oauth-token"),
        "the reason does not name the file:\n{said}"
    );
}

/// **The control the gap needed and did not have.** "exit 0 on a missing file"
/// proves nothing unless a config check can reject anything at all -- a check
/// that accepted every key would give the same result for a different reason.
/// One character off must fail.
#[test]
fn a_misspelled_field_name_is_refused() {
    let home = scratch("typofield");
    write(
        &home,
        "[providers.cc]\n\
         kind = \"claude-code\"\n\
         oauth_token_fil = \"secrets/claude-oauth-token\"\n",
    );
    let out = check(&home);
    let said = said(&out);
    assert!(
        !out.status.success(),
        "a misspelled field was accepted:\n{said}"
    );
    assert!(
        said.contains("oauth_token_fil"),
        "the reason does not name the bad key:\n{said}"
    );
}

/// A token file that IS there is read and reported by path, never by content.
#[test]
fn a_token_file_that_is_there_is_read_and_not_printed() {
    let home = scratch("token");
    std::fs::create_dir_all(home.join("secrets")).expect("the secrets dir");
    std::fs::write(
        home.join("secrets/claude-oauth-token"),
        "sk-ant-oat-NOT-PRINTED\n",
    )
    .expect("the token");
    // **Its own `claude`**, not the host's: without `bin` the check resolves
    // one from PATH or mise, so this passed only on a machine with claude
    // installed. MEASURED 2026-09-24 in rust:1-bookworm, where the gate now
    // runs: "agent binary \"claude\" is not on PATH and mise has none".
    let bin = fake_cli(&home, "claude");
    write(
        &home,
        &format!(
            "[providers.cc]\n\
             kind = \"claude-code\"\n\
             bin = \"{}\"\n\
             oauth_token_file = \"secrets/claude-oauth-token\"\n",
            bin.display()
        ),
    );
    let out = check(&home);
    let said = said(&out);
    assert!(
        out.status.success(),
        "a token that is there should check clean:\n{said}"
    );
    assert!(
        said.contains("token: ") && said.contains("claude-oauth-token"),
        "the token file is not reported at all:\n{said}"
    );
    assert!(
        !said.contains("sk-ant-oat-NOT-PRINTED"),
        "the token CONTENT reached the output:\n{said}"
    );
}

/// **An empty token file is not a token.** `read_oauth_token` refuses one, and
/// the check goes through that same function rather than testing `exists()` --
/// a check with its own idea of a valid token can pass a config the turn
/// refuses.
#[test]
fn an_empty_token_file_fails_the_same_way_a_turn_would() {
    let home = scratch("emptytoken");
    std::fs::create_dir_all(home.join("secrets")).expect("the secrets dir");
    std::fs::write(home.join("secrets/claude-oauth-token"), "   \n").expect("the token");
    // Its own `claude`, so the only thing wrong is the token -- see above.
    let bin = fake_cli(&home, "claude");
    write(
        &home,
        &format!(
            "[providers.cc]\n\
             kind = \"claude-code\"\n\
             bin = \"{}\"\n\
             oauth_token_file = \"secrets/claude-oauth-token\"\n",
            bin.display()
        ),
    );
    let out = check(&home);
    let said = said(&out);
    assert!(
        !out.status.success(),
        "an empty token file checked clean:\n{said}"
    );
    assert!(
        said.contains("empty"),
        "the reason does not say it is empty:\n{said}"
    );
}

/// An ABSOLUTE `oauth_token_file` is used as given.
///
/// **This does NOT tell `under_base` apart from `home.join`, and the first
/// version of this comment claimed it did.** MEASURED 2026-09-24:
/// `Path::join` already replaces the base when handed an absolute path, so
/// the two are identical on both inputs and no test can separate them. A
/// mutation swapping one for the other survives, correctly.
///
/// Kept because the BEHAVIOUR is worth pinning whatever implements it: a
/// check that looked for an absolute path inside the home would report a file
/// that is plainly there as missing.
#[test]
fn an_absolute_token_path_is_used_as_given() {
    let home = scratch("abstoken");
    let elsewhere = scratch("elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("the other dir");
    let token = elsewhere.join("token");
    std::fs::write(&token, "sk-ant-oat-elsewhere\n").expect("the token");
    // Its own `claude` -- see `a_token_file_that_is_there_is_read_and_not_printed`.
    let bin = fake_cli(&home, "claude");
    write(
        &home,
        &format!(
            "[providers.cc]\n\
             kind = \"claude-code\"\n\
             bin = \"{}\"\n\
             oauth_token_file = \"{}\"\n",
            bin.display(),
            token.display()
        ),
    );
    let out = check(&home);
    let said = said(&out);
    assert!(
        out.status.success(),
        "an absolute token path was not found where it plainly is:\n{said}"
    );
    assert!(said.contains(&token.display().to_string()), "{said}");
    let _ = std::fs::remove_dir_all(&elsewhere);
}

/// **A tool a human asked for is granted, and `config check` says so.**
///
/// The unit tests cover the merge rules; this covers the wiring, which is the
/// half that can be deleted with them still green -- `toolchains_for` could
/// stop consulting the store entirely and every `merge_toolchains` test would
/// pass.
///
/// mise is faked and PATH is replaced, so what is reported is decided here and
/// not by what happens to be installed on the machine.
#[test]
fn a_tool_installed_on_request_is_reported_by_config_check() {
    let home = scratch("askedfor");
    let bin = home.join("path");
    std::fs::create_dir_all(&bin).expect("the path dir");
    // Where the fake mise will say go lives, laid out as mise really does.
    let root = home.join("installs/go/1.27.1");
    std::fs::create_dir_all(root.join("bin")).expect("the install dir");
    let go = root.join("bin/go");
    std::fs::write(&go, b"\x7fELF not really\n").expect("the binary");
    set_x(&go);
    // Answers the two questions the harness asks to resolve a tool: the newest
    // INSTALLED version of the spec, and the directory holding its binaries
    // (`bin-paths`) -- which is how the root is found for a tool whose binary
    // is not named after it.
    vilago_core::test_support::write_script(
        &bin.join("mise"),
        &format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n  \"latest core:go\") echo 1.27.1 ;;\n  \
             \"bin-paths core:go@1.27.1\") echo \"{}\" ;;\n  *) exit 1 ;;\nesac\n",
            root.join("bin").display()
        ),
    )
    .expect("the fake mise");

    write(
        &home,
        "[providers.cc]\nkind = \"claude-code\"\nbin = \"/bin/sh\"\nmodel = \"m\"\n",
    );
    // One tool, asked for and installed, by its resolved SPEC. Written as the
    // store writes it.
    std::fs::write(
        home.join("installs.jsonl"),
        "{\"seq\":1,\"kind\":\"proposed\",\"human\":\"yuki\",\"asked_by\":\"yuki/j2\",\
         \"conv\":\"r1\",\"token\":\"000001\",\"turn\":\"m1\",\"at\":1,\"tool\":\"go\",\
         \"version\":\"1.27.1\",\"spec\":\"core:go\"}\n\
         {\"seq\":2,\"kind\":\"asked\",\"proposal\":1,\"msg\":10,\"at\":2}\n\
         {\"seq\":3,\"kind\":\"requested\",\"proposal\":1,\"at\":3}\n\
         {\"seq\":4,\"kind\":\"installed\",\"request\":3,\"tool\":\"go\",\"version\":\"1.27.1\",\"at\":4}\n",
    )
    .expect("the store");

    let out = Command::new(env!("CARGO_BIN_EXE_vilago"))
        .args(["config", "check"])
        .env("VILAGO_HOME", &home)
        .env("HOME", &home)
        .env("PATH", &bin)
        .output()
        .expect("running vilago");
    let said = said(&out);
    assert!(out.status.success(), "should check clean:\n{said}");
    // **The exact line, not a substring of it.** `contains(root)` was true of
    // `<root>/bin` too, because the one is a prefix of the other, and granting
    // the bin directory instead of the root survived a sweep that way.
    let line = format!("    {} (installed on request)", root.display());
    assert!(
        said.lines().any(|l| l == line),
        "the ROOT is not in the grant set, marked as installed on request.\n\
         wanted the line: {line:?}\n{said}"
    );
    assert!(
        !said.contains(&format!("{}/bin", root.display())),
        "it grants the bin directory, where a toolchain needs the root that \
         holds it:\n{said}"
    );
}

/// A tool recorded as installed whose files are gone says so, and does not
/// fail the check: one pruned tool costs its own grant and nothing else.
#[test]
fn a_tool_whose_install_is_gone_is_named_but_does_not_fail_the_check() {
    let home = scratch("prunedtool");
    let bin = home.join("path");
    std::fs::create_dir_all(&bin).expect("the path dir");
    vilago_core::test_support::write_script(&bin.join("mise"), "#!/bin/sh\nexit 1\n")
        .expect("the fake mise");
    write(
        &home,
        "[providers.cc]\nkind = \"claude-code\"\nbin = \"/bin/sh\"\nmodel = \"m\"\n",
    );
    std::fs::write(
        home.join("installs.jsonl"),
        "{\"seq\":1,\"kind\":\"proposed\",\"human\":\"yuki\",\"asked_by\":\"yuki/j2\",\
         \"conv\":\"r1\",\"token\":\"000001\",\"turn\":\"m1\",\"at\":1,\"tool\":\"go\",\
         \"version\":\"1.27.1\"}\n\
         {\"seq\":2,\"kind\":\"requested\",\"proposal\":1,\"at\":2}\n\
         {\"seq\":3,\"kind\":\"installed\",\"request\":2,\"tool\":\"go\",\"version\":\"1.27.1\",\"at\":3}\n",
    )
    .expect("the store");
    let out = Command::new(env!("CARGO_BIN_EXE_vilago"))
        .args(["config", "check"])
        .env("VILAGO_HOME", &home)
        .env("HOME", &home)
        .env("PATH", &bin)
        .output()
        .expect("running vilago");
    let said = said(&out);
    assert!(
        out.status.success(),
        "a pruned tool must not fail the whole check:\n{said}"
    );
    assert!(said.contains("NOT INSTALLED"), "{said}");
}

// ------------------------------------------------------------------ plumbing

fn vilago(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_vilago"));
    c.env("VILAGO_HOME", home);
    // `dirs_home()` is the fallback when neither is set. Clearing HOME would
    // make a mistake in the line above read the operator's real `~/.vilago`.
    c.env("HOME", home);
    c
}

fn check(home: &Path) -> Output {
    vilago(home)
        .arg("config")
        .arg("check")
        .output()
        .expect("running vilago")
}

/// Both streams. `config check` prints its findings on stdout and its refusals
/// on stderr, and a test that read only one would miss half of what it asserts.
fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn write(home: &Path, text: &str) {
    std::fs::create_dir_all(home).expect("the home");
    std::fs::write(home.join("config.toml"), text).expect("the config");
}

fn scratch(tag: &str) -> PathBuf {
    vilago_core::test_support::scratch(&format!("vilago-configcheck-{tag}"))
}

// ---------------------------------------------------------------- config set/show (#256)

fn set(home: &Path, key: &str, value: &str) -> Output {
    vilago(home)
        .arg("config")
        .arg("set")
        .arg(key)
        .arg(value)
        .output()
        .expect("running vilago")
}

fn show(home: &Path) -> Output {
    vilago(home)
        .arg("config")
        .arg("show")
        .output()
        .expect("running vilago")
}

/// **`config set` changes one value, keeps the rest, and backs up first.** The
/// common change the issue names: repointing a claude provider's `bin`.
#[test]
fn set_changes_one_value_preserving_the_file_and_backing_up() {
    let home = scratch("set-bin");
    good(&home); // two providers and an [agents] pin
    let before = std::fs::read_to_string(home.join("config.toml")).unwrap();
    let newbin = fake_cli(&home, "claude-next");
    let out = set(&home, "providers.cc.bin", newbin.to_str().unwrap());
    assert!(out.status.success(), "set failed: {}", said(&out));

    let after = std::fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(
        after.contains(newbin.to_str().unwrap()),
        "the new bin is not in the file:\n{after}"
    );
    assert!(
        after.contains("z-ai/glm-5.3-flash"),
        "an untouched field was lost:\n{after}"
    );
    assert!(
        after.contains(KEY),
        "the api_key was dropped by a set that did not touch it:\n{after}"
    );
    // The old file is kept for a one-step undo.
    let bak = std::fs::read_to_string(home.join("config.toml.bak")).unwrap();
    assert_eq!(bak, before, "config.toml.bak is not the pre-set file");
    // And it check-clean afterwards.
    assert!(
        check(&home).status.success(),
        "the set file no longer checks: {}",
        said(&check(&home))
    );
}

/// **A set that would not load is refused, the file is untouched, and no
/// backup is written.** An openai-compatible provider with an empty model is
/// the kind of invalid the parse catches.
#[test]
fn set_that_would_not_load_writes_nothing() {
    let home = scratch("set-bad");
    good(&home);
    let before = std::fs::read_to_string(home.join("config.toml")).unwrap();
    // Point an agent pin at a provider that does not exist: validate() rejects it.
    let out = set(&home, "agents.\"yuki/j2\"", "nosuchprovider");
    assert!(
        !out.status.success(),
        "an invalid set exited 0: {}",
        said(&out)
    );
    assert_eq!(
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        before,
        "config.toml changed despite the set being refused"
    );
    assert!(
        !home.join("config.toml.bak").exists(),
        "a refused set still wrote a backup"
    );
}

/// **`config set` will not flatten a section into a scalar.** Aiming the key
/// at a provider table, not a field, is refused rather than clobbering it.
#[test]
fn set_refuses_to_overwrite_a_section() {
    let home = scratch("set-section");
    good(&home);
    let before = std::fs::read_to_string(home.join("config.toml")).unwrap();
    let out = set(&home, "providers.cc", "oops");
    assert!(
        !out.status.success(),
        "overwriting a section exited 0: {}",
        said(&out)
    );
    assert!(said(&out).contains("section or a list"), "{}", said(&out));
    assert_eq!(
        std::fs::read_to_string(home.join("config.toml")).unwrap(),
        before
    );
}

/// **`config set` does not invent a section.** A provider that does not exist
/// is an error naming the missing part, not a half-written provider.
#[test]
fn set_does_not_create_a_missing_section() {
    let home = scratch("set-missing");
    good(&home);
    let out = set(&home, "providers.ghost.model", "x");
    assert!(
        !out.status.success(),
        "set created a section: {}",
        said(&out)
    );
    assert!(
        said(&out).contains("ghost"),
        "the error does not name the missing section: {}",
        said(&out)
    );
}

/// **`config show` prints the effective config and never a secret value.**
#[test]
fn show_prints_the_config_with_secrets_elided() {
    let home = scratch("show");
    good(&home);
    let out = show(&home);
    assert!(out.status.success(), "show failed: {}", said(&out));
    let s = said(&out);
    assert!(s.contains("openrouter (openai-compatible)"), "{s}");
    assert!(s.contains("z-ai/glm-5.3-flash"), "the model is shown: {s}");
    assert!(
        s.contains("api_key: set inline"),
        "the inline key is reported as set: {s}"
    );
    assert!(s.contains("yuki/j2 -> openrouter"), "the pin is shown: {s}");
    // The one thing it must never do.
    assert!(!s.contains(KEY), "config show printed the api_key: {s}");
}

/// **A quoted key segment addresses the existing pin, not a new literal key**
/// (deploy's review of #256). `agents."yuki/j2"` must change the `yuki/j2` pin,
/// not write a key named `"yuki/j2"` beside it. A naive `split('.')` kept the
/// quotes and did the latter.
#[test]
fn set_a_quoted_pin_changes_it_and_adds_no_key() {
    let home = scratch("set-quoted");
    good(&home); // has [agents] "yuki/j2" = "openrouter", and providers cc + openrouter
    let out = set(&home, "agents.\"yuki/j2\"", "cc");
    assert!(out.status.success(), "quoted set failed: {}", said(&out));
    let after = std::fs::read_to_string(home.join("config.toml")).unwrap();
    // The real pin changed to cc, and no doubly-quoted literal key appeared.
    let cfg: toml::Value = toml::from_str(&after).unwrap();
    let agents = cfg.get("agents").and_then(|a| a.as_table()).unwrap();
    assert_eq!(
        agents.get("yuki/j2").and_then(|v| v.as_str()),
        Some("cc"),
        "the pin did not change: {after}"
    );
    assert_eq!(agents.len(), 1, "a set wrote an extra key: {agents:?}");
    assert!(
        check(&home).status.success(),
        "the result does not check: {}",
        said(&check(&home))
    );
}

// ------------------------------------------------ `vilago run` refused for its configuration (#256)

/// **What `vilago run` exited with, and everything it printed**, run as the
/// service runs it. Killed after 30 s and reported as `None`: a boot that got
/// past its checks goes on to serve, and would otherwise hold the test for ever.
fn run_briefly(home: &Path) -> (Option<i32>, String) {
    let out = home.join("run.out");
    let err = home.join("run.err");
    let mut child = vilago(home)
        .arg("run")
        .stdout(std::fs::File::create(&out).expect("stdout file"))
        .stderr(std::fs::File::create(&err).expect("stderr file"))
        .spawn()
        .expect("starting vilago run");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let code = loop {
        if let Some(status) = child.try_wait().expect("waiting on vilago run") {
            break status.code();
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let said = format!(
        "{}{}",
        std::fs::read_to_string(&out).unwrap_or_default(),
        std::fs::read_to_string(&err).unwrap_or_default()
    );
    (code, said)
}

/// Boot refuses before it reads the configuration on a kernel without
/// landlock, and exits 1 for that, so these tests cannot say anything there.
///
/// **The system call, not `/sys/kernel/security/lsm`**, which is what
/// `fake_cli::confinable` asks too. The gate's container leaves
/// `/sys/kernel/security` empty while landlock works in it (MEASURED by deploy
/// on #484), so reading the file skipped all three tests in the gate.
fn landlock() -> bool {
    let on = vilago_sandbox::abi_version() >= vilago_sandbox::MIN_ABI;
    if !on {
        eprintln!("skipping: landlock ABI too old");
    }
    on
}

/// Yuki and one agent, j2, in `state.json`, so boot reads j2's definition and
/// provider.
fn one_agent(home: &Path) {
    std::fs::write(
        home.join("state.json"),
        r#"{"registry": {
            "humans": [{"id": "yuki", "display": "Yuki", "addresses": ["yuki@example.org"]}],
            "instances": [{"human": "yuki", "agent": "j2", "account": 1, "address": "j2@example.org"}]
        }}"#,
    )
    .expect("state.json");
}

/// **A `config.toml` that will not load stops the service rather than
/// restarting it**: `vilago run` exits 78, which the unit names in
/// `RestartPreventExitStatus`, and says what is wrong and what to do.
/// Restarting could not change the file; restarting it for ever read as
/// `activating (auto-restart)`.
#[test]
fn run_with_a_config_that_will_not_load_exits_78() {
    if !landlock() {
        return;
    }
    let home = scratch("run-bad-config");
    write(&home, "[providers.cc\nkind = \"claude-code\"\n");
    // Read before the configuration; boot refuses without one.
    std::fs::write(home.join("state.json"), "{}").expect("state.json");
    let (code, said) = run_briefly(&home);
    assert_eq!(code, Some(78), "exit status, from:\n{said}");
    assert!(
        said.contains("the configuration does not load") && said.contains("vilago config check"),
        "it does not say what is wrong and what to do:\n{said}"
    );
    assert!(
        said.contains("config.toml"),
        "it does not name the file:\n{said}"
    );
}

/// **An agent's definition is part of the configuration too**: a
/// `definition.toml` that will not parse exits 78 as well. It is read after
/// `config.toml`, so this is what shows every check boot makes is inside the
/// refusal and not only the first.
#[test]
fn run_with_a_definition_that_will_not_parse_exits_78() {
    if !landlock() {
        return;
    }
    let home = scratch("run-bad-definition");
    good(&home);
    one_agent(&home);
    let dir = home.join("h").join("yuki").join("j2");
    std::fs::create_dir_all(&dir).expect("j2's directory");
    std::fs::write(dir.join("definition.toml"), "persona = [unclosed\n").expect("definition");
    let (code, said) = run_briefly(&home);
    assert_eq!(code, Some(78), "exit status, from:\n{said}");
    assert!(
        said.contains("definition.toml"),
        "it does not name the definition:\n{said}"
    );
}

/// **The control: a refusal that is not the configuration still exits 1**,
/// which the unit restarts as it always has. A `state.json` that will not
/// parse is the harness's own record, read before the configuration.
#[test]
fn run_refused_for_anything_else_exits_1() {
    if !landlock() {
        return;
    }
    let home = scratch("run-bad-state");
    good(&home);
    std::fs::write(home.join("state.json"), "{ this is not json").expect("state.json");
    let (code, said) = run_briefly(&home);
    assert_eq!(code, Some(1), "exit status, from:\n{said}");
    assert!(
        !said.contains("the configuration does not load"),
        "a state.json failure was called a configuration failure:\n{said}"
    );
}
