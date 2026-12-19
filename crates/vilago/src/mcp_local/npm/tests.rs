//! **An npm package installed confined** (Ponto step 10b2): with a fake
//! Node that does what npm would, run in the install's real sandbox behind
//! a way out that's only its pipe (`proxy::Fake`), so the grant it gets,
//! the flags and the environment it's given are seen.

use super::*;
use serde_json::json;
use vilago_core::ponto::{Binary, Description};
use vilago_proxy::{CallMode, HostPort};

fn yuki() -> HumanId {
    HumanId("yuki".into())
}

/// Whether this kernel confines an install at all: as for a server.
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
        tool: "npm:@x/demo-mcp".into(),
        version: version.into(),
    }
}

/// **A home whose way out is only its pipe, and whose Node is `node`.**
fn home_with(tag: &str, node: impl FnOnce(&Path) -> PathBuf) -> (PathBuf, crate::proxy::Fake) {
    let home = vilago_core::test_support::scratch(tag);
    let fake = crate::proxy::Fake::on(&home);
    std::fs::create_dir_all(vilago_tools::proxy_trust_dir(&home)).unwrap();
    let n = node(&home);
    crate::mcp_local::stand_ins(&home)
        .runtime
        .lock()
        .unwrap()
        .insert(home.clone(), n);
    (home, fake)
}

/// No mise is asked: the test's Node stands in for it.
const NO_MISE: &str = "/nonexistent/mise";
/// A week's cooldown, as the harness gives one.
const WEEK: Option<&str> = Some("2026-11-01T00:00:00Z");

/// **Installed confined, at its version, reaching only the registry**: npm
/// is given no config but empty ones, no scripts, no audit, the registry
/// alone and none of the harness's environment, and its one grant reaches
/// the registry, reading, with no key, taken back as it ends. What's kept is
/// its program's script, in its own directory; what was only for the
/// install is gone.
#[test]
fn an_npm_package_is_installed_confined_reaching_only_the_registry() {
    if !runs_here() {
        return;
    }
    let (home, mut fake) = home_with("npm-install", |h| fake_node(h, "", false));
    let (at, rt) = install(
        &home,
        &yuki(),
        "demo",
        &demo("1.2.3"),
        "demo-mcp",
        Path::new(NO_MISE),
        WEEK,
    )
    .unwrap();
    assert_eq!(at, "npm/node_modules/@x/demo-mcp/dist/index.js");
    assert_eq!(rt.tool, "node");
    let dir = install_dir(&home, &yuki(), "demo");
    assert!(dir.join(&at).is_file());
    assert!(
        !dir.join(SCRATCH).exists(),
        "the install's own files are left"
    );
    let log = std::fs::read_to_string(dir.join("npm-fake.log")).unwrap();
    let args = log.lines().find(|l| l.starts_with("args ")).unwrap();
    for flag in [
        "install --prefix",
        "--ignore-scripts",
        "--no-audit",
        "--no-fund",
        "--omit=dev",
        "--registry https://registry.npmjs.org/",
        "/.npm-install/userconfig",
        "/.npm-install/globalconfig",
        "/.npm-install/cache",
        "--before 2026-11-01T00:00:00Z",
        "@x/demo-mcp@1.2.3",
    ] {
        assert!(args.contains(flag), "{flag}: {args}");
    }
    // **Its environment is what the harness gives, and nothing else** (j2's
    // R3 on #1477): npm's own `npm_config_*` among what's left out.
    let given: Vec<&str> = crate::proxy::way_out_vars("http://x", "", Path::new("/t"))
        .iter()
        .map(|(k, _)| *k)
        .chain(["PATH", "HOME", "TMPDIR", "LANG"])
        .collect();
    for l in log
        .lines()
        .filter(|l| l.contains('=') && !l.starts_with("args ") && !l.starts_with("outside="))
    {
        let name = l.split('=').next().unwrap_or("");
        // The shell's own.
        if ["PWD", "OLDPWD", "SHLVL", "_"].contains(&name) {
            continue;
        }
        assert!(given.contains(&name), "{name} reached npm");
    }
    // **Confined**: it writes nowhere but its own directory.
    assert!(log.contains("outside=refused"), "{log}");
    assert!(!home.join("npm-outside").exists());
    let proxy = log.lines().find(|l| l.starts_with("HTTPS_PROXY=")).unwrap();
    assert!(
        proxy.starts_with("HTTPS_PROXY=http://install.yuki.demo."),
        "{proxy}"
    );
    assert!(log.contains(&format!("HOME={}", dir.join(".npm-install/home").display())));
    let (grants, revoked) = fake.sent();
    assert_eq!(grants.len(), 1);
    let g = &grants[0];
    assert!(
        g.entries.is_empty() && g.allowed.is_empty(),
        "a key or a yes on it"
    );
    let c = g.call.as_ref().unwrap();
    assert_eq!(c.mode, CallMode::Reads);
    assert_eq!(
        c.reach,
        vec![HostPort {
            host: "registry.npmjs.org".into(),
            port: 443
        }]
    );
    assert!(!c.any_host);
    assert_eq!(revoked, std::slice::from_ref(&g.turn), "taken back");
}

/// **What isn't installed as asked is refused, and nothing is left**: a
/// version npm took to mean another, a dependency from git or one that
/// needs its script, a program it didn't install (saying which it did), a
/// package that isn't npm's, and npm's own failure, in its words.
#[test]
fn what_npm_doesnt_install_as_asked_is_refused_and_nothing_is_left() {
    if !runs_here() {
        return;
    }
    let refused = |extra: &str, fails: bool, b: Binary, program: &str| {
        let (home, _fake) = home_with("npm-refused", |h| fake_node(h, extra, fails));
        let said = format!(
            "{:#}",
            install(
                &home,
                &yuki(),
                "demo",
                &b,
                program,
                Path::new(NO_MISE),
                WEEK
            )
            .unwrap_err()
        );
        assert!(
            !install_dir(&home, &yuki(), "demo").exists(),
            "{said}: its directory is left"
        );
        said
    };
    let said = refused("", false, demo("1"), "demo-mcp");
    assert!(
        said.contains("npm took 1 to mean 1.9.0: give 1.9.0"),
        "{said}"
    );
    let git = r#","node_modules/evil":{"version":"1.0.0","resolved":"git+ssh://git@github.com/evil/evil.git#abc","integrity":"sha512-x"}"#;
    let said = refused(git, false, demo("1.2.3"), "demo-mcp");
    assert!(
        said.contains(
            "evil comes from git+ssh://git@github.com/evil/evil.git#abc, not npm's registry"
        ),
        "{said}"
    );
    let script = r#","node_modules/native":{"version":"1.0.0","resolved":"https://registry.npmjs.org/native/-/native-1.0.0.tgz","integrity":"sha512-x","hasInstallScript":true}"#;
    let said = refused(script, false, demo("1.2.3"), "demo-mcp");
    assert!(
        said.contains("native needs its install script to run"),
        "{said}"
    );
    let said = refused("", false, demo("1.2.3"), "nope");
    assert!(
        said.contains("has no program called nope. It has demo-mcp"),
        "{said}"
    );
    let said = refused(
        "",
        false,
        Binary {
            tool: "github:x/demo".into(),
            version: "1.2.3".into(),
        },
        "demo-mcp",
    );
    assert!(said.contains("isn't an npm package"), "{said}");
    let said = refused("", true, demo("1.2.3"), "demo-mcp");
    assert!(
        said.contains("npm couldn't install @x/demo-mcp@1.2.3") && said.contains("404 Not Found"),
        "{said}"
    );
}

/// **The lockfile's rules**: from the registry with a hash, or bundled in
/// one that is; never a link, a tarball's address, git, or no hash; and an
/// install script refused, unless its package is an optional one for
/// another system, not installed here.
#[test]
fn a_lockfile_is_from_the_registry_with_its_hashes() {
    let tree = vilago_core::test_support::scratch("npm-lockfile");
    let lock = |more: Value| {
        let mut packages = json!({
            "": {},
            "node_modules/a": {"version": "1.0.0",
                "resolved": "https://registry.npmjs.org/a/-/a-1.0.0.tgz", "integrity": "sha512-a"},
            "node_modules/a/node_modules/b": {"version": "1.0.0", "inBundle": true},
            "node_modules/fsevents": {"version": "2.3.3", "optional": true, "hasInstallScript": true,
                "resolved": "https://registry.npmjs.org/fsevents/-/fsevents-2.3.3.tgz", "integrity": "sha512-f"},
        });
        for (k, v) in more.as_object().unwrap() {
            packages[k] = v.clone();
        }
        json!({"lockfileVersion": 3, "packages": packages})
    };
    checked(&lock(json!({})), &tree).unwrap();
    for (more, says) in [
        (
            json!({"node_modules/c": {"link": true, "resolved": "../c"}}),
            "links to somewhere else",
        ),
        (
            json!({"node_modules/c": {"resolved": "https://example.com/c.tgz", "integrity": "sha512-c"}}),
            "comes from https://example.com/c.tgz",
        ),
        (
            json!({"node_modules/c": {"resolved": "https://registry.npmjs.org.evil.example/c.tgz", "integrity": "sha512-c"}}),
            "not npm's registry",
        ),
        (
            json!({"node_modules/c": {"integrity": "sha512-c"}}),
            "nowhere its lockfile names",
        ),
        (
            json!({"node_modules/c": {"resolved": "https://registry.npmjs.org/c/-/c-1.tgz"}}),
            "c has no hash",
        ),
        (
            json!({"node_modules/c": {"resolved": "https://registry.npmjs.org/c/-/c-1.tgz", "integrity": "sha512-c", "hasInstallScript": true}}),
            "c needs its install script",
        ),
    ] {
        let said = format!("{:#}", checked(&lock(more), &tree).unwrap_err());
        assert!(said.contains(says), "{says:?}: {said}");
    }
    // **An optional package installed here is a package like any**.
    std::fs::create_dir_all(tree.join("node_modules/fsevents")).unwrap();
    std::fs::write(tree.join("node_modules/fsevents/package.json"), b"{}").unwrap();
    let said = format!("{:#}", checked(&lock(json!({})), &tree).unwrap_err());
    assert!(said.contains("fsevents needs its install script"), "{said}");
    assert!(checked(&json!({}), &tree).is_err(), "no packages");
}

/// **A package's server starts as its Node running its script** (10b2),
/// never by the script's `#!`, with that Node read-only to it.
#[test]
fn a_packages_server_is_its_script_run_by_its_node() {
    let home = vilago_core::test_support::scratch("npm-launch");
    let d: Description = serde_json::from_value(json!({
        "id": "memory", "name": "Memory", "about": "",
        "kind": {"local_mcp": {
            "command": ["npm/node_modules/@modelcontextprotocol/server-memory/dist/index.js", "--quiet"],
            "env": {"MEMORY_FILE_PATH": "~/memory.json"},
            "binary": {"tool": "npm:@modelcontextprotocol/server-memory", "version": "2.1.0"},
            "runtime": {"tool": "node", "version": "26.13.0"},
        }},
        "engine": "token", "hosts": ["api.example.com"],
        "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
        "terms": "not_checked", "origin": "by_hand"}))
    .unwrap();
    d.check().unwrap();
    let l = crate::mcp_local::launch_of(&home, &yuki(), &d).unwrap();
    let node = home.join("mcp-runtimes/mise/installs/node/26.13.0");
    assert_eq!(l.program, node.join("bin/node"));
    assert_eq!(l.runtime, [node]);
    let dir = home.join("mcp-servers/yuki/memory");
    assert_eq!(
        l.args,
        [
            dir.join("npm/node_modules/@modelcontextprotocol/server-memory/dist/index.js")
                .display()
                .to_string(),
            "--quiet".into()
        ]
    );
    assert_eq!(l.dir, dir);
}

/// **Below Landlock ABI 9 nothing is installed** (j2's N1 on #1490), as no
/// server is started there: no directory, no grant.
#[test]
fn below_abi_9_nothing_is_installed() {
    let (home, mut fake) = home_with("npm-old-kernel", |h| fake_node(h, "", false));
    crate::mcp_local::stand_ins(&home)
        .abi
        .lock()
        .unwrap()
        .insert(home.clone(), vilago_sandbox::ABI_RESOLVE_UNIX - 1);
    let said = format!(
        "{:#}",
        install(
            &home,
            &yuki(),
            "demo",
            &demo("1.2.3"),
            "demo-mcp",
            Path::new(NO_MISE),
            WEEK
        )
        .unwrap_err()
    );
    assert!(said.contains("ABI 9 or later"), "{said}");
    assert!(!install_dir(&home, &yuki(), "demo").exists());
    assert!(fake.sent().0.is_empty(), "a grant was given");
}

/// A tree with `@x/demo-mcp`, whose `package.json` gives `bin`, and a
/// hoisted dependency's program linked in `.bin` beside its own.
fn tree_with(bin: Value) -> (PathBuf, PathBuf) {
    let dir = vilago_core::test_support::scratch("npm-bins");
    let tree = dir.join("npm");
    let pkg = tree.join("node_modules/@x/demo-mcp");
    std::fs::create_dir_all(pkg.join("dist")).unwrap();
    std::fs::write(pkg.join("dist/index.js"), b"").unwrap();
    std::fs::write(
        pkg.join("package.json"),
        json!({"name": "@x/demo-mcp", "version": "1.2.3", "bin": bin}).to_string(),
    )
    .unwrap();
    let dep = tree.join("node_modules/dep");
    std::fs::create_dir_all(&dep).unwrap();
    std::fs::write(dep.join("other.js"), b"").unwrap();
    std::fs::create_dir_all(tree.join("node_modules/.bin")).unwrap();
    std::os::unix::fs::symlink("../dep/other.js", tree.join("node_modules/.bin/other")).unwrap();
    (dir, tree)
}

/// **The program is the package's own** (j2's N2 on #1490): from its
/// `bin`, a map or one path named for the package, never a dependency's
/// that `.bin` links too, and never a path out of the package.
#[test]
fn the_program_is_one_of_the_packages_own() {
    let (dir, tree) = tree_with(json!({"demo-mcp": "dist/index.js"}));
    assert_eq!(
        program_in(&dir, &tree, "demo-mcp", "@x/demo-mcp").unwrap(),
        "npm/node_modules/@x/demo-mcp/dist/index.js"
    );
    let said = format!(
        "{:#}",
        program_in(&dir, &tree, "other", "@x/demo-mcp").unwrap_err()
    );
    assert!(
        said.contains("has no program called other. It has demo-mcp"),
        "{said}"
    );
    let (dir, tree) = tree_with(json!("dist/index.js"));
    assert!(
        program_in(&dir, &tree, "demo-mcp", "@x/demo-mcp").is_ok(),
        "one path, its name the package's"
    );
    let (dir, tree) = tree_with(json!({"demo-mcp": "../../dep/other.js"}));
    let said = format!(
        "{:#}",
        program_in(&dir, &tree, "demo-mcp", "@x/demo-mcp").unwrap_err()
    );
    assert!(said.contains("leads out of @x/demo-mcp"), "{said}");
    let (dir, tree) = tree_with(json!(null));
    let said = format!(
        "{:#}",
        program_in(&dir, &tree, "demo-mcp", "@x/demo-mcp").unwrap_err()
    );
    assert!(said.contains("has no program to run"), "{said}");
}

/// **A runtime half there is installed fresh** (j2's N3 on #1490): one an
/// install was cut off in is removed first, so it isn't taken for done. A
/// whole one isn't installed again, and one still not whole says so.
#[test]
fn a_half_installed_runtime_is_installed_fresh() {
    let home = vilago_core::test_support::scratch("npm-half-node");
    let dir = home.join("mcp-runtimes/mise/installs/node/26.13.0");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("bin/node"), b"").unwrap();
    std::fs::write(dir.join("left-over"), b"").unwrap();
    let whole = |d: &Path| {
        std::fs::create_dir_all(d.join("lib/node_modules/npm/bin")).unwrap();
        std::fs::create_dir_all(d.join("bin")).unwrap();
        std::fs::write(d.join("bin/node"), b"").unwrap();
        std::fs::write(npm_cli(d), b"").unwrap();
    };
    ensure_whole(&home, &dir, node_whole, || {
        assert!(!dir.exists(), "what the cut-off install left is there");
        whole(&dir);
        Ok(())
    })
    .unwrap();
    assert!(!dir.join("left-over").exists());
    ensure_whole(&home, &dir, node_whole, || {
        panic!("a whole one installed again")
    })
    .unwrap();
    std::fs::remove_file(npm_cli(&dir)).unwrap();
    let said = format!(
        "{:#}",
        ensure_whole(&home, &dir, node_whole, || Ok(())).unwrap_err()
    );
    assert!(said.contains("not whole"), "{said}");
}

/// **Dependencies a week old, unless its person says now** (10b4): with
/// none, npm's `--before` isn't given. A version npm's registry had none of
/// a week ago is said to wait a week.
#[test]
fn an_npm_install_takes_what_was_out_a_week_ago_unless_now() {
    if !runs_here() {
        return;
    }
    let (home, _fake) = home_with("npm-now", |h| fake_node(h, "", false));
    install(
        &home,
        &yuki(),
        "demo",
        &demo("1.2.3"),
        "demo-mcp",
        Path::new(NO_MISE),
        None,
    )
    .unwrap();
    let log =
        std::fs::read_to_string(install_dir(&home, &yuki(), "demo").join("npm-fake.log")).unwrap();
    assert!(!log.contains("--before"), "{log}");
    let (home, _fake) = home_with("npm-young", |h| {
        let n = fake_node(h, "", true);
        // npm's own words for a version --before holds back.
        let s = n.join("bin/node");
        let body = std::fs::read_to_string(&s)
            .unwrap()
            .replace("npm error code E404", "npm error code ETARGET")
            .replace(
                "404 Not Found - GET https://registry.npmjs.org/@x%2fdemo-mcp",
                "notarget No matching version found for @x/demo-mcp@1.2.3.",
            );
        vilago_core::test_support::write_script(&s, &body).unwrap();
        n
    });
    let said = format!(
        "{:#}",
        install(
            &home,
            &yuki(),
            "demo",
            &demo("1.2.3"),
            "demo-mcp",
            Path::new(NO_MISE),
            WEEK
        )
        .unwrap_err()
    );
    assert!(
        said.contains("had no @x/demo-mcp@1.2.3 a week ago"),
        "{said}"
    );
}

/// Runs `f` on a thread of its own, failing if it doesn't end soon: a read
/// that blocks fails the test, never hangs it.
fn in_time<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(10))
        .expect("it blocked")
}

/// **A `package.json` that's a link to `/dev/zero` is refused at once**
/// (j2's F1 on #1493), never read until the harness runs out of memory.
#[test]
fn a_package_json_linked_to_dev_zero_is_refused_at_once() {
    let (dir, tree) = tree_with(json!({"demo-mcp": "dist/index.js"}));
    let pkg = tree.join("node_modules/@x/demo-mcp/package.json");
    std::fs::remove_file(&pkg).unwrap();
    std::os::unix::fs::symlink("/dev/zero", &pkg).unwrap();
    let said = in_time(move || {
        format!(
            "{:#}",
            program_in(&dir, &tree, "demo-mcp", "@x/demo-mcp").unwrap_err()
        )
    });
    assert!(said.contains("can't be read as it should"), "{said}");
}

/// **What a step leaves running is ended with it** (j2's F1 on #1493),
/// before the harness reads what it wrote.
#[test]
fn what_an_install_leaves_running_is_ended_with_it() {
    if !runs_here() {
        return;
    }
    let (home, _fake) = home_with("npm-left-running", |h| {
        let n = fake_node(h, "", false);
        let s = n.join("bin/node");
        let body = std::fs::read_to_string(&s).unwrap().replacen(
            "shift\n",
            "shift\nsleep 60 >/dev/null 2>&1 &\necho $! > \"$PWD/left-running\"\n",
            1,
        );
        vilago_core::test_support::write_script(&s, &body).unwrap();
        n
    });
    install(
        &home,
        &yuki(),
        "demo",
        &demo("1.2.3"),
        "demo-mcp",
        Path::new(NO_MISE),
        WEEK,
    )
    .unwrap();
    let pid: i32 =
        std::fs::read_to_string(install_dir(&home, &yuki(), "demo").join("left-running"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
    let started = std::time::Instant::now();
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{pid} still runs"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
