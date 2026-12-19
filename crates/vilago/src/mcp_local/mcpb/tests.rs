//! **An MCPB bundle installed** (Ponto step 10b4b): fetched from a
//! stand-in for the way out, checked by its hash, unpacked by this test
//! binary as `vilago mcpb-unpack` in the install's real sandbox, and its
//! manifest read.

use super::fetch::Answers;
use super::*;
use serde_json::json;
use std::path::PathBuf;
use vilago_core::unzip::test_zip;

/// **What tells this test binary it's `vilago mcpb-unpack`**: a filter
/// libtest is given that names no test.
pub(super) const CHILD: &str = "mcpb-unpack-test-child";

/// `vilago mcpb-unpack`, when a test here starts this binary as it, in the
/// install's sandbox; otherwise nothing.
#[test]
fn unpack_child() {
    if !std::env::args().any(|a| a == CHILD) {
        return;
    }
    // libtest's `test ... ` has no newline yet.
    let _ = std::io::stdout().write_all(b"\n");
    let _ = std::io::stdout().flush();
    // **What its sandbox lets it do**, for the test that started it: write
    // beside the home's servers, outside its own directory, and the `PATH`
    // it's given.
    let outside = std::fs::write("../../../mcpb-outside", b"x").is_ok();
    let path = std::env::var("PATH").unwrap_or_default();
    let _ = std::fs::write("probe.txt", format!("outside={outside}\nPATH={path}\n"));
    std::process::exit(unpack_main());
}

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

const URL: &str = "https://github.com/o/demo/releases/download/v1/demo.mcpb";
const ASSET: &str = "https://release-assets.githubusercontent.com/demo?sig=1";
const NO_MISE: &str = "/nonexistent/mise";

fn sha(b: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(b)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn bundle(b: &[u8]) -> Binary {
    Binary {
        tool: format!("mcpb:{URL}"),
        version: sha(b),
    }
}

/// **A Node server's manifest**, its key and an optional value in its
/// user_config, Linux's command its own.
fn node_manifest() -> Value {
    json!({
        "manifest_version": "0.3",
        "name": "demo",
        "version": "1.0.0",
        "server": {
            "type": "node",
            "entry_point": "server/index.js",
            "mcp_config": {
                "command": "node",
                "args": ["${__dirname}/server/index.js", "--token", "${user_config.api_key}",
                    "${user_config.unset}"],
                "env": {"DEMO_KEY": "${user_config.api_key}", "LOG": "${HOME}${/}log.txt",
                    "OPT": "${user_config.unset}", "LIMIT": "${user_config.limit}"},
                "platform_overrides": {"win32": {"command": "node.exe"}},
            }
        },
        "user_config": {
            "api_key": {"type": "string", "title": "API key", "sensitive": true, "required": true},
            "unset": {"type": "string", "required": false},
            "limit": {"type": "number", "default": 5},
        },
        "compatibility": {"platforms": ["darwin", "linux"], "runtimes": {"node": ">=18.0.0"}},
    })
}

fn zip_of(manifest: &Value, more: &[(&str, u32, &[u8])]) -> Vec<u8> {
    let m = serde_json::to_vec(manifest).unwrap();
    let mut all: Vec<(&str, u32, &[u8])> = vec![("manifest.json", 0o100_644, &m)];
    all.extend_from_slice(more);
    test_zip(&all)
}

fn node_zip() -> Vec<u8> {
    zip_of(
        &node_manifest(),
        &[
            ("server/", 0o040_755, b""),
            ("server/index.js", 0o100_644, b"console.log(1)\n"),
            ("node_modules/x/index.js", 0o644, b"module.exports = 1\n"),
        ],
    )
}

/// **A home whose bundles come from `answers`**, whose way out is only its
/// pipe, and whose Node is the test's.
fn home_with(tag: &str, answers: Answers) -> (PathBuf, crate::proxy::Fake) {
    let home = vilago_core::test_support::scratch(tag);
    let fake = crate::proxy::Fake::on(&home);
    std::fs::create_dir_all(vilago_tools::proxy_trust_dir(&home)).unwrap();
    crate::mcp_local::stand_ins(&home)
        .fetch
        .lock()
        .unwrap()
        .insert(home.clone(), answers);
    let node = npm::fake_node(&home, "", false);
    crate::mcp_local::stand_ins(&home)
        .runtime
        .lock()
        .unwrap()
        .insert(home.clone(), node);
    (home, fake)
}

/// The bundle, behind GitHub's redirect.
fn redirected(z: &[u8]) -> Answers {
    vec![
        (URL.into(), 302, Some(ASSET.into()), vec![]),
        (ASSET.into(), 200, None, z.to_vec()),
    ]
}

fn given(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// **Fetched, checked, unpacked confined, and run as its manifest says**:
/// through GitHub's redirect; its Node script with its arguments, its
/// user_config filled from what the person gave, an optional one nobody
/// gave left out, a default given, `${HOME}` its data directory, and the
/// person's own value beside. Its tree is in its own directory, files that
/// run as they did, and nothing of the install is left. The unpacking
/// reached nothing: no grant.
#[test]
fn a_bundle_is_fetched_checked_unpacked_confined_and_run_as_its_manifest_says() {
    if !runs_here() {
        return;
    }
    let z = node_zip();
    let (home, mut fake) = home_with("mcpb-install", redirected(&z));
    let b = install(
        &home,
        &yuki(),
        "demo",
        &bundle(&z),
        &given(&[("api_key", KEY_HERE), ("EXTRA", "1")]),
        Path::new(NO_MISE),
    )
    .unwrap();
    assert_eq!(b.command, ["mcpb/server/index.js", "--token", KEY_HERE]);
    let data = home.join("mcp/yuki/demo");
    assert_eq!(
        b.env,
        given(&[
            ("DEMO_KEY", KEY_HERE),
            ("EXTRA", "1"),
            ("LIMIT", "5"),
            ("LOG", &format!("{}/log.txt", data.display())),
        ])
    );
    assert_eq!(b.runtime.as_ref().map(|r| r.tool.as_str()), Some("node"));
    let dir = install_dir(&home, &yuki(), "demo");
    assert_eq!(
        std::fs::read(dir.join("mcpb/node_modules/x/index.js")).unwrap(),
        b"module.exports = 1\n"
    );
    assert!(dir.join("mcpb/manifest.json").is_file());
    assert!(
        !dir.join(SCRATCH).exists(),
        "the install's own files are left"
    );
    // **Unpacked by a process of its own, confined**: it couldn't write
    // outside its directory, and its program isn't on its `PATH`.
    let probe = std::fs::read_to_string(dir.join("probe.txt")).unwrap();
    assert!(probe.contains("outside=false"), "{probe}");
    assert!(!home.join("mcpb-outside").exists());
    assert!(probe.contains("PATH=/usr/bin:/bin\n"), "{probe}");
    let (grants, revoked) = fake.sent();
    assert!(grants.is_empty() && revoked.is_empty(), "{grants:?}");
    // **A program of its own**, that runs as its zip says.
    let m = json!({"manifest_version": "0.2", "server": {"type": "binary",
        "mcp_config": {"command": "${__dirname}/bin/demo", "args": ["serve"],
            "env": {"KEY": "${user_config.k}"}}},
        "user_config": {"k": {"type": "string", "sensitive": true}}});
    let z = zip_of(&m, &[("bin/demo", 0o100_755, b"\x7fELF")]);
    let (home, _fake) = home_with("mcpb-binary", vec![(URL.into(), 200, None, z.clone())]);
    let b = install(
        &home,
        &yuki(),
        "demo",
        &bundle(&z),
        &given(&[("k", KEY_HERE)]),
        Path::new(NO_MISE),
    )
    .unwrap();
    assert_eq!(b.command, ["mcpb/bin/demo", "serve"]);
    assert_eq!(b.env, given(&[("KEY", KEY_HERE)]));
    assert!(b.runtime.is_none());
    let dir = install_dir(&home, &yuki(), "demo");
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(dir.join("mcpb/bin/demo"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111, "{mode:o}");
    let mode = std::fs::metadata(dir.join("mcpb/manifest.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0, "{mode:o}");
}

/// **What isn't the bundle given, or isn't one the harness runs, is
/// refused, and nothing is left**: another hash; a path out of it, which
/// the unpacker says in its words; no manifest; a script or a program that
/// isn't there, or doesn't run; a Python bundle; and a kernel below ABI 9.
#[test]
fn what_isnt_the_bundle_given_is_refused_and_nothing_is_left() {
    if !runs_here() {
        return;
    }
    let refused = |z: &[u8], b: &Binary, abi: Option<i64>| {
        let (home, _fake) = home_with("mcpb-refused", redirected(z));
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
                b,
                &given(&[("api_key", KEY_HERE)]),
                Path::new(NO_MISE)
            )
            .unwrap_err()
        );
        assert!(
            !install_dir(&home, &yuki(), "demo").exists(),
            "{said}: its directory is left"
        );
        said
    };
    let z = node_zip();
    let other = Binary {
        version: sha(b"another"),
        ..bundle(&z)
    };
    let said = refused(&z, &other, None);
    assert!(
        said.contains("it isn't the bundle that was published"),
        "{said}"
    );
    let evil = zip_of(&node_manifest(), &[("../../evil", 0o644, b"x")]);
    let said = refused(&evil, &bundle(&evil), None);
    assert!(
        said.contains("vilago couldn't unpack demo.mcpb")
            && said.contains("\"../../evil\" isn't a path inside it"),
        "{said}"
    );
    let none = test_zip(&[("server/index.js", 0o644, b"")]);
    let said = refused(&none, &bundle(&none), None);
    assert!(said.contains("has no manifest.json"), "{said}");
    let no_script = zip_of(&node_manifest(), &[]);
    let said = refused(&no_script, &bundle(&no_script), None);
    assert!(
        said.contains("script, mcpb/server/index.js, isn't a file"),
        "{said}"
    );
    let binary = json!({"manifest_version": "0.3", "server": {"type": "binary",
        "mcp_config": {"command": "${__dirname}/bin/demo"}}});
    let still = zip_of(&binary, &[("bin/demo", 0o100_644, b"")]);
    let said = refused(&still, &bundle(&still), None);
    assert!(
        said.contains("program, mcpb/bin/demo, isn't one in its bundle that runs"),
        "{said}"
    );
    let missing = zip_of(&binary, &[]);
    let said = refused(&missing, &bundle(&missing), None);
    assert!(said.contains("isn't one in its bundle that runs"), "{said}");
    let python = json!({"manifest_version": "0.3", "server": {"type": "python",
        "mcp_config": {"command": "python3", "args": ["${__dirname}/server.py"]}}});
    let py = zip_of(&python, &[("server.py", 0o644, b"")]);
    let said = refused(&py, &bundle(&py), None);
    assert!(said.contains("Python bundle"), "{said}");
    let said = refused(&z, &bundle(&z), Some(vilago_sandbox::ABI_RESOLVE_UNIX - 1));
    assert!(said.contains("ABI 9 or later"), "{said}");
}

/// What `runs` says of `m`, refused.
fn refused_by(m: &Value, given_: &[(&str, &str)]) -> String {
    format!(
        "{:#}",
        runs(m, &given(given_), Path::new("/d")).unwrap_err()
    )
}

/// `node_manifest`, with `f` done to it.
fn changed(f: impl FnOnce(&mut Value)) -> Value {
    let mut m = node_manifest();
    f(&mut m);
    m
}

/// **What its manifest says, held to**: its version; a bundle for another
/// system; a server that isn't Node's or a program in the bundle; a value
/// it asks for that nobody gave; a folder or a file on this machine; a
/// value that isn't its type; its own folder anywhere but its program's
/// path; a variable the harness doesn't give; a key put where it uses
/// nothing; and Linux's own command, where it gives one.
#[test]
fn a_manifest_says_what_runs_and_is_held_to_it() {
    let key = [("api_key", KEY_HERE)];
    let ok = runs(&node_manifest(), &given(&key), Path::new("/d")).unwrap();
    assert!(ok.node);
    assert_eq!(ok.needs.as_deref(), Some(">=18.0.0"));
    assert_eq!(ok.env["LOG"], "/d/log.txt");
    let dxt = changed(|m| {
        m.as_object_mut().unwrap().remove("manifest_version");
        m["dxt_version"] = json!("0.1");
    });
    runs(&dxt, &given(&key), Path::new("/d")).unwrap();
    for (m, says) in [
        (
            changed(|m| m["manifest_version"] = json!("1.0")),
            "version \"1.0\"",
        ),
        (
            changed(|m| {
                m.as_object_mut().unwrap().remove("manifest_version");
            }),
            "no manifest_version",
        ),
        (
            changed(|m| m["compatibility"]["platforms"] = json!(["darwin", "win32"])),
            "for macOS and Windows only, not Linux",
        ),
        (
            changed(|m| m["compatibility"]["platforms"] = json!(["beos"])),
            "another system only",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["command"] = json!("npx")),
            "starts as \"npx\", not as node",
        ),
        (
            changed(|m| {
                m["server"]["mcp_config"]["args"] = json!(["--lite-mode", "${__dirname}/s.js"])
            }),
            "first argument, \"--lite-mode\", isn't its script",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["args"] = json!([])),
            "names no script",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["args"] = json!(["${__dirname}/../x.js"])),
            "isn't its script",
        ),
        (
            changed(|m| {
                m["server"]["mcp_config"]["args"] = json!(["${__dirname}/${user_config.x}"])
            }),
            "isn't its script",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["args"] = json!(["${__dirname}/a.js", 5])),
            "isn't one the harness reads",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["env"] = json!({"A": 1})),
            "isn't one the harness reads",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["env"] = json!([])),
            "isn't one the harness reads",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["args"] = json!("x")),
            "isn't one the harness reads",
        ),
        (
            changed(|m| {
                m["server"]["mcp_config"]
                    .as_object_mut()
                    .unwrap()
                    .remove("command");
            }),
            "names no command",
        ),
        (
            changed(|m| {
                m["server"].as_object_mut().unwrap().remove("mcp_config");
            }),
            "has no mcp_config",
        ),
        (
            changed(|m| m["server"]["type"] = json!("uv")),
            "Python bundle",
        ),
        (
            changed(|m| m["server"]["type"] = json!("docker")),
            "type is \"docker\"",
        ),
        (
            changed(|m| m["user_config"]["dir"] = json!({"type": "directory", "required": true})),
            "dir, a directory on this machine",
        ),
        (
            changed(|m| {
                m["user_config"]["needed"] =
                    json!({"type": "string", "title": "The\nthing", "required": true})
            }),
            "asks for needed (Thething): give it as needed=…",
        ),
        (
            changed(|m| m["user_config"]["needed"] = json!({"type": "string", "required": true})),
            "asks for needed: give it",
        ),
        (
            changed(|m| m["user_config"]["a-b"] = json!({"type": "string", "required": true})),
            "by a name the harness can't give: \"a-b\"",
        ),
        (
            changed(|m| m["user_config"]["limit"]["default"] = json!("many")),
            "limit is a number, and \"many\" isn't one",
        ),
        (
            changed(|m| m["user_config"] = json!([])),
            "user_config isn't one",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["env"]["W"] = json!("${__dirname}/w")),
            "only as its program's path",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["env"]["W"] = json!("${DESKTOP}/w")),
            "names ${DESKTOP}, which the harness doesn't give",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["env"]["W"] = json!("${user_config.nope}")),
            "names \"nope\", which its user_config doesn't",
        ),
        (
            changed(|m| m["server"]["mcp_config"]["env"]["W"] = json!("${HOME")),
            "has a ${ with no }",
        ),
    ] {
        let said = refused_by(&m, &key);
        assert!(said.contains(says), "{says:?}: {said}");
    }
    // **A folder the person gives** is refused too; one optional and not
    // given is left out.
    let dir = changed(|m| m["user_config"]["dir"] = json!({"type": "file"}));
    assert!(refused_by(&dir, &[("api_key", KEY_HERE), ("dir", "/etc")])
        .contains("a file on this machine"));
    runs(&dir, &given(&key), Path::new("/d")).unwrap();
    // **A default that names a variable isn't one**: an optional value
    // nobody gave, left out.
    let named = changed(|m| {
        m["user_config"]["logs"] = json!({"type": "string", "default": "${HOME}/logs"});
        m["server"]["mcp_config"]["env"]["LOGS"] = json!("${user_config.logs}");
    });
    let r = runs(&named, &given(&key), Path::new("/d")).unwrap();
    assert!(!r.env.contains_key("LOGS"), "{r:?}");
    // **Its type held to**, as given.
    let flag = changed(|m| m["user_config"]["on"] = json!({"type": "boolean"}));
    assert!(refused_by(&flag, &[("api_key", KEY_HERE), ("on", "yes")]).contains("on is a boolean"));
    runs(
        &flag,
        &given(&[("api_key", KEY_HERE), ("on", "false")]),
        Path::new("/d"),
    )
    .unwrap();
    assert!(
        refused_by(&node_manifest(), &[("api_key", KEY_HERE), ("limit", "inf")])
            .contains("isn't one")
    );
    // **Its key put where it uses nothing**: said, and where it goes.
    let said = refused_by(
        &changed(|m| {
            m["server"]["mcp_config"] = json!({"command": "node", "args": ["${__dirname}/s.js"]})
        }),
        &key,
    );
    assert!(
        said.contains("uses none of the values its key was put in: give it as api_key={key}"),
        "{said}"
    );
    let unkeyed = changed(|m| m["user_config"]["api_key"]["sensitive"] = json!(false));
    let said = refused_by(
        &json!({"manifest_version": "0.3", "user_config": unkeyed["user_config"],
            "server": {"type": "node", "mcp_config": {"command": "node", "args": ["${__dirname}/s.js"]}}}),
        &key,
    );
    assert!(said.ends_with("its key was put in"), "{said}");
    // **Linux's own**, in place of its command, arguments and values.
    let linux = changed(|m| {
        m["server"]["type"] = json!("binary");
        m["server"]["mcp_config"]["platform_overrides"]["linux"] = json!({"command": "${__dirname}/bin/linux", "args": ["--x", "${user_config.api_key}"], "env": {}, "name": "x"});
    });
    let r = runs(&linux, &given(&key), Path::new("/d")).unwrap();
    assert_eq!((r.node, r.program.as_str()), (false, "mcpb/bin/linux"));
    assert_eq!(r.args, ["--x", KEY_HERE]);
    assert!(r.env.is_empty() && r.needs.is_none(), "{r:?}");
    let off = changed(|m| {
        m["server"]["mcp_config"]["platform_overrides"]["linux"] = json!({"command": "/bin/sh"})
    });
    assert!(refused_by(&off, &key).contains("starts as \"/bin/sh\""));
    // **A binary's program in its bundle**, or it's refused.
    let shell = changed(|m| {
        m["server"]["type"] = json!("binary");
        m["server"]["mcp_config"]["command"] = json!("/bin/sh");
    });
    assert!(refused_by(&shell, &key).contains("its program, \"/bin/sh\", isn't one in its bundle"));
}

/// **Node's version, against npm's ranges**: each kind of part, two that
/// both hold, two of which one does, and one it can't read.
#[test]
fn nodes_version_is_held_to_its_range() {
    for (range, fits) in [
        (">=18.0.0", true),
        (">=26.13.1", false),
        (">= 26", true),
        (">26", false),
        (">25.99", true),
        ("<27", true),
        ("<26", false),
        ("<=26", true),
        ("<=25", false),
        ("=26.13.0", true),
        ("26", true),
        ("26.12", false),
        ("^26.1", true),
        ("^24", false),
        ("^27", false),
        ("~26.13", true),
        ("~26.12", false),
        ("~26", true),
        (">=22.15 <27", true),
        (">=22.15 <26", false),
        ("^20 || ^26", true),
        ("^20 || ^22", false),
        ("v26.13.0", true),
    ] {
        assert_eq!(node_fits("26.13.0", range), Some(fits), "{range}");
    }
    for unread in ["18.x", "*", "", "latest", ">=", "1.2.3.4", "26 || "] {
        assert_eq!(node_fits("26.13.0", unread), None, "{unread:?}");
    }
    assert_eq!(node_fits("0.0.0-test", ">=18"), None);
    assert_eq!(node_fits("26", ">=26.0.0"), Some(true));
}

/// **What the unpacker writes**: the bundle's files and folders, and none
/// where one is already.
#[test]
fn the_unpacker_writes_its_files_as_new() {
    let dir = vilago_core::test_support::scratch("mcpb-unpack");
    let z = test_zip(&[
        ("a/b.txt", 0o644, b"one"),
        ("run", 0o755, b"#!"),
        ("e/", 0o040_755, b""),
    ]);
    std::fs::write(dir.join("z"), &z).unwrap();
    assert_eq!(unpack(&dir.join("z"), &dir.join("t")).unwrap(), 3);
    assert_eq!(std::fs::read(dir.join("t/a/b.txt")).unwrap(), b"one");
    assert!(dir.join("t/e").is_dir());
    let said = format!("{:#}", unpack(&dir.join("z"), &dir.join("t")).unwrap_err());
    assert!(said.contains("making"), "{said}");
}
