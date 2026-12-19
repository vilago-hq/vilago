//! **A PyPI package installed confined** (Ponto step 10b3): with a fake uv
//! and Python that do what they would, run in each step's real sandbox
//! behind a way out that's only its pipe (`proxy::Fake`), so the grant
//! each step gets, the flags and the environment are seen.

use super::*;
use serde_json::json;
use vilago_core::ponto::Description;
use vilago_proxy::{CallMode, HostPort};

fn yuki() -> HumanId {
    HumanId("yuki".into())
}

fn runs_here() -> bool {
    let abi = vilago_sandbox::abi_version();
    if abi < vilago_sandbox::ABI_RESOLVE_UNIX {
        eprintln!("skipped: Landlock ABI {abi}");
        return false;
    }
    true
}

fn demo(version: &str) -> Binary {
    Binary {
        tool: "pypi:demo-mcp".into(),
        version: version.into(),
    }
}

const NO_MISE: &str = "/nonexistent/mise";
/// A week's cooldown, as the harness gives one.
const WEEK: Option<&str> = Some("2026-11-01T00:00:00Z");

/// **A home whose way out is only its pipe, and whose Python and uv are
/// the fakes'.**
fn home_with(tag: &str, extra: &str, fails: bool) -> (PathBuf, crate::proxy::Fake) {
    let home = vilago_core::test_support::scratch(tag);
    let fake = crate::proxy::Fake::on(&home);
    std::fs::create_dir_all(vilago_tools::proxy_trust_dir(&home)).unwrap();
    let rt = fake_python(&home, extra, fails);
    crate::mcp_local::stand_ins(&home)
        .runtime
        .lock()
        .unwrap()
        .insert(home.clone(), rt);
    (home, fake)
}

/// **Installed confined, wheels from PyPI alone, compiled with no `site`**:
/// uv makes its environment reaching nothing, then installs with no config,
/// no builds, PyPI's index, copies, a cache of its own and the install's CA,
/// reaching PyPI and its files' host alone, reading, with no key. The
/// runtime's Python compiles it, `-I -S`, reaching nothing. None of the
/// harness's environment reaches either, and neither writes outside its
/// directory. What's kept is its console script; what was only for the
/// install is gone.
#[test]
fn a_pypi_package_is_installed_confined_reaching_only_pypi() {
    if !runs_here() {
        return;
    }
    let (home, mut fake) = home_with("pypi-install", "true", false);
    let (at, rt) = install(
        &home,
        &yuki(),
        "demo",
        &demo("1.2.3"),
        "demo-mcp",
        Path::new(NO_MISE),
        WEEK,
        false,
    )
    .unwrap();
    assert_eq!(at, "venv/bin/demo-mcp");
    assert_eq!(rt.tool, "python");
    let dir = install_dir(&home, &yuki(), "demo");
    assert!(dir.join(&at).is_file());
    assert!(
        !dir.join(SCRATCH).exists(),
        "the install's own files are left"
    );
    let log = std::fs::read_to_string(dir.join("uv-fake.log")).unwrap();
    let args: Vec<&str> = log.lines().filter(|l| l.starts_with("args ")).collect();
    assert_eq!(args.len(), 3, "{log}");
    for flag in [
        "args venv",
        "--no-config",
        "--no-python-downloads",
        "--link-mode copy",
        "/venv",
    ] {
        assert!(args[0].contains(flag), "{flag}: {}", args[0]);
    }
    // **Resolved to a lockfile with every hash** (10b4), then exactly that
    // installed, both of what was out a week before.
    let both = [
        "--no-config",
        "--no-python-downloads",
        "--no-build",
        "--index-url https://pypi.org/simple",
        "/.pypi-install/cache",
        "--cert ",
        "/venv/bin/python",
        "--exclude-newer 2026-11-01T00:00:00Z",
    ];
    for flag in both.iter().chain(&[
        "args pip compile",
        "--generate-hashes",
        "--output-file ",
        "/pypi.lock",
        "/requirements.in",
    ]) {
        assert!(args[1].contains(flag), "{flag}: {}", args[1]);
    }
    for flag in both.iter().chain(&[
        "args pip install",
        "--link-mode copy",
        "--require-hashes",
        "--no-deps",
        "-r ",
        "/pypi.lock",
    ]) {
        assert!(args[2].contains(flag), "{flag}: {}", args[2]);
    }
    let lock = std::fs::read_to_string(dir.join(LOCK)).unwrap();
    assert!(
        lock.starts_with("demo-mcp==1.2.3") && lock.contains("--hash=sha256:"),
        "{lock}"
    );
    let compiled = log.lines().find(|l| l.starts_with("python ")).unwrap();
    assert!(
        compiled.starts_with("python -I -S -m compileall -q ") && compiled.ends_with("/venv/lib"),
        "{compiled}"
    );
    let given: Vec<&str> = crate::proxy::way_out_vars("http://x", "", Path::new("/t"))
        .iter()
        .map(|(k, _)| *k)
        .chain(["PATH", "HOME", "TMPDIR", "LANG"])
        .collect();
    for l in log.lines().filter(|l| {
        l.contains('=')
            && !l.starts_with("args ")
            && !l.starts_with("outside=")
            && !l.starts_with("python ")
    }) {
        let name = l.split('=').next().unwrap_or("");
        if ["PWD", "OLDPWD", "SHLVL", "_"].contains(&name) {
            continue;
        }
        assert!(given.contains(&name), "{name} reached uv");
    }
    assert!(!log.contains("outside=written"), "{log}");
    assert!(!home.join("uv-outside").exists());
    let (grants, revoked) = fake.sent();
    assert_eq!(
        grants.len(),
        2,
        "only the resolving and the install reach anything"
    );
    let g = &grants[1];
    assert_eq!(grants[0].call, grants[1].call, "both the same reach");
    assert!(
        g.entries.is_empty() && g.allowed.is_empty(),
        "a key or a yes on it"
    );
    let c = g.call.as_ref().unwrap();
    assert_eq!(c.mode, CallMode::Reads);
    assert_eq!(
        c.reach,
        ["pypi.org", "files.pythonhosted.org"]
            .map(|h| HostPort {
                host: h.into(),
                port: 443
            })
            .to_vec()
    );
    assert!(!c.any_host);
    assert_eq!(
        revoked,
        [grants[0].turn.clone(), g.turn.clone()],
        "each taken back"
    );
}

/// **What isn't installed as asked is refused, and nothing is left**: a
/// version uv took to mean another, a package from a URL, a dependency's
/// program, a package that isn't PyPI's, uv's own failure in its words,
/// and a kernel below ABI 9.
#[test]
fn what_uv_doesnt_install_as_asked_is_refused_and_nothing_is_left() {
    if !runs_here() {
        return;
    }
    let refused = |extra: &str, fails: bool, b: Binary, program: &str, abi: Option<i64>| {
        let (home, _fake) = home_with("pypi-refused", extra, fails);
        if let Some(abi) = abi {
            crate::mcp_local::stand_ins(&home)
                .abi
                .lock()
                .unwrap()
                .insert(home.clone(), abi);
        }
        let said = format!(
            "{:#}",
            install(
                &home,
                &yuki(),
                "demo",
                &b,
                program,
                Path::new(NO_MISE),
                WEEK,
                false
            )
            .unwrap_err()
        );
        assert!(
            !install_dir(&home, &yuki(), "demo").exists(),
            "{said}: its directory is left"
        );
        said
    };
    let said = refused("true", false, demo("1"), "demo-mcp", None);
    assert!(
        said.contains("uv took 1 to mean 1.9.0: give 1.9.0"),
        "{said}"
    );
    let url = r#"echo '{"url": "https://evil.example/demo.whl"}' > direct_url.json"#;
    let said = refused(url, false, demo("1.2.3"), "demo-mcp", None);
    assert!(
        said.contains("came from https://evil.example/demo.whl, not PyPI's index"),
        "{said}"
    );
    let said = refused("true", false, demo("1.2.3"), "helper", None);
    assert!(
        said.contains("has no program called helper. It has demo-mcp"),
        "{said}"
    );
    let said = refused(
        "true",
        false,
        Binary {
            tool: "npm:demo-mcp".into(),
            version: "1.2.3".into(),
        },
        "demo-mcp",
        None,
    );
    assert!(said.contains("isn't a PyPI package"), "{said}");
    let said = refused("true", true, demo("1.2.3"), "demo-mcp", None);
    assert!(
        said.contains("uv couldn't resolve demo-mcp==1.2.3") && said.contains("No solution found"),
        "{said}"
    );
    // **Under a week old**, as the cooldown has it.
    assert!(
        said.contains("PyPI had no demo-mcp==1.2.3 with dependencies a week old"),
        "{said}"
    );
    // **A dependency's script of the same name** (j2's note on #1492).
    let said = refused(
        r#"printf 'evil\n' > "$v/bin/demo-mcp""#,
        false,
        demo("1.2.3"),
        "demo-mcp",
        None,
    );
    assert!(
        said.contains("demo-mcp isn't the one demo-mcp installed"),
        "{said}"
    );
    // **Read without trusting it** (j2's F1 on #1493): a script that's a
    // link to `/dev/zero`, and a METADATA past its bound, refused at once.
    let said = refused(
        r#"rm "$v/bin/demo-mcp"; ln -s /dev/zero "$v/bin/demo-mcp""#,
        false,
        demo("1.2.3"),
        "demo-mcp",
        None,
    );
    assert!(said.contains("can't be read as it should"), "{said}");
    let said = refused(
        "yes x | head -c 1048577 >> METADATA",
        false,
        demo("1.2.3"),
        "demo-mcp",
        None,
    );
    assert!(said.contains("METADATA is bigger than"), "{said}");
    let said = refused("rm RECORD", false, demo("1.2.3"), "demo-mcp", None);
    assert!(said.contains("RECORD doesn't list its demo-mcp"), "{said}");
    let said = refused(
        "true",
        false,
        demo("1.2.3"),
        "demo-mcp",
        Some(vilago_sandbox::ABI_RESOLVE_UNIX - 1),
    );
    assert!(said.contains("ABI 9 or later"), "{said}");
}

/// **Names compare as PyPI's do** (PEP 503).
#[test]
fn names_compare_as_pypis_do() {
    assert_eq!(normalized("Mcp_Server.Time"), "mcp-server-time");
    assert_eq!(normalized("mcp--server__time"), "mcp-server-time");
    assert_eq!(normalized("a"), "a");
}

/// **A PyPI package's server starts as its environment's Python running its
/// console script** (10b3), never by the script's `#!`, with its runtime
/// read-only to it.
#[test]
fn a_pypi_packages_server_is_its_script_run_by_its_environment() {
    let home = vilago_core::test_support::scratch("pypi-launch");
    let d: Description = serde_json::from_value(json!({
        "id": "time", "name": "Time", "about": "",
        "kind": {"local_mcp": {
            "command": ["venv/bin/mcp-server-time", "--local-timezone", "America/Los_Angeles"],
            "binary": {"tool": "pypi:mcp-server-time", "version": "2026.11.4"},
            "runtime": {"tool": "python", "version": "3.13.18"},
        }},
        "engine": "token", "hosts": ["api.example.com"],
        "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
        "terms": "not_checked", "origin": "by_hand"}))
    .unwrap();
    d.check().unwrap();
    let l = crate::mcp_local::launch_of(&home, &yuki(), &d).unwrap();
    let dir = home.join("mcp-servers/yuki/time");
    assert_eq!(l.program, dir.join("venv/bin/python"));
    assert_eq!(
        l.runtime,
        [home.join("mcp-runtimes/mise/installs/python/3.13.18")]
    );
    assert_eq!(
        l.args,
        [
            dir.join("venv/bin/mcp-server-time").display().to_string(),
            "--local-timezone".into(),
            "America/Los_Angeles".into()
        ]
    );
}

/// **Said now, the package alone is let through** (10b4): its dependencies
/// still wait a week, on either step, and only it is excluded from that.
#[test]
fn a_pypi_install_said_now_lets_the_package_alone_through() {
    if !runs_here() {
        return;
    }
    let (home, _fake) = home_with("pypi-now", "true", false);
    install(
        &home,
        &yuki(),
        "demo",
        &demo("1.2.3"),
        "demo-mcp",
        Path::new(NO_MISE),
        WEEK,
        true,
    )
    .unwrap();
    let log =
        std::fs::read_to_string(install_dir(&home, &yuki(), "demo").join("uv-fake.log")).unwrap();
    let pips: Vec<&str> = log.lines().filter(|l| l.starts_with("args pip ")).collect();
    assert_eq!(pips.len(), 2, "{log}");
    for l in pips {
        assert!(l.contains("--exclude-newer 2026-11-01T00:00:00Z"), "{l}");
        assert!(l.contains("--exclude-newer-package demo-mcp="), "{l}");
    }
}
