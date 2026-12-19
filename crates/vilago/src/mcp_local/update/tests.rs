//! **A newer version, looked for** (Ponto step 10b5): what npm's registry,
//! PyPI and mise say is newest, from stand-ins; whether it's newer; and
//! what's kept of the look.

use super::*;
use crate::mcp_local::fetch::StandIn;
use serde_json::{json, Value};

fn yuki() -> HumanId {
    HumanId("yuki".into())
}

fn b(tool: &str, version: &str) -> Binary {
    Binary {
        tool: tool.into(),
        version: version.into(),
    }
}

/// A local server's description, installed as `tool` at `version`.
fn described(tool: &str, version: &str, dir: Option<&str>, tree: Option<&str>) -> Description {
    let d: Description = serde_json::from_value(json!({
        "id": "demo", "name": "Demo", "about": "",
        "kind": {"local_mcp": {
            "command": ["bin/demo-mcp"],
            "binary": {"tool": tool, "version": version},
            "program": "demo-mcp",
            "dir": dir,
            "tree": tree,
        }},
        "engine": "token", "hosts": ["api.example.com"],
        "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
        "terms": "not_checked", "origin": "by_hand"}))
    .unwrap();
    d.check().unwrap();
    d
}

/// **Newer, as registries number them**: by each number, `v` or not, a
/// release after its own pre-release, never a pre-release after its
/// release, and a post-release counted as its release.
#[test]
fn a_version_is_newer_by_its_numbers() {
    for (a, b, newer) in [
        ("2.2.0", "2.1.0", true),
        ("2.1.0", "2.1.0", false),
        ("2.0.9", "2.1.0", false),
        ("2.10.0", "2.9.0", true),
        ("v1.0.1", "1.0.0", true),
        ("1.0.1", "v1.0.0", true),
        ("1.1", "1.0.5", true),
        ("1.0", "1.0.0", false),
        ("1.0.0", "1.0.0-rc.1", true),
        ("1.0.0-rc.2", "1.0.0", false),
        ("2026.11.4", "2025.12.30", true),
        ("2.0", "2.0a1", true),
        ("1.0.post1", "1.0", false),
        ("1.0", "1.0.post1", false),
        ("1.0", "1.0.0-rc.1", true),
        ("1.0.0+build.2", "1.0.0", false),
    ] {
        assert_eq!(newer_than(a, b), newer, "{a} after {b}");
    }
}

/// **Its next update's folder**: one past the one it's in.
#[test]
fn its_next_update_goes_one_folder_on() {
    assert_eq!(
        next_dir(&described("npm:demo-mcp", "1.0.0", None, None)),
        "demo.1"
    );
    assert_eq!(
        next_dir(&described("npm:demo-mcp", "1.0.0", Some("demo.1"), None)),
        "demo.2"
    );
    assert_eq!(
        next_dir(&described("npm:demo-mcp", "1.0.0", Some("demo.41"), None)),
        "demo.42"
    );
}

/// **What each registry says is newest**: npm's `latest` and when it was
/// published, by its scoped name's address; PyPI's version and its first
/// file's upload; mise's newest program; none for a bundle; and one that
/// isn't a version, or a registry that names none, refused.
#[test]
fn each_registry_says_its_newest() {
    let home = vilago_core::test_support::scratch("mcp-newest");
    let npm_url = "https://registry.npmjs.org/@x%2fdemo-mcp";
    let mut npm = StandIn(vec![(
        npm_url.into(),
        200,
        None,
        serde_json::to_vec(
            &json!({"dist-tags": {"latest": "2.2.0", "next": "3.0.0-rc.1"},
            "time": {"2.2.0": "2026-11-01T00:00:00.000Z", "2.1.0": "2026-10-01T00:00:00.000Z"}}),
        )
        .unwrap(),
    )]);
    assert_eq!(
        newest(&mut npm, &home, None, &b("npm:@x/demo-mcp", "2.1.0")).unwrap(),
        Looked {
            newest: Some(Newer {
                version: "2.2.0".into(),
                published: Some(1_793_491_200)
            }),
            ..Looked::default()
        }
    );
    let pypi_url = "https://pypi.org/pypi/demo-mcp/json";
    let mut pypi = StandIn(vec![(
        pypi_url.into(),
        200,
        None,
        serde_json::to_vec(&json!({"info": {"version": "2026.11.4"},
            "urls": [{"upload_time_iso_8601": "2026-11-04T10:00:01.123456Z"},
                {"upload_time_iso_8601": "2026-11-04T10:00:00.000000Z"}]}))
        .unwrap(),
    )]);
    assert_eq!(
        newest(&mut pypi, &home, None, &b("pypi:demo-mcp", "2026.10.1")).unwrap(),
        Looked {
            newest: Some(Newer {
                version: "2026.11.4".into(),
                published: Some(1_793_786_400)
            }),
            ..Looked::default()
        }
    );
    let mise = crate::mcp_local::fake_mise(&home, "github:example/demo-mcp", "true");
    let mut none = StandIn(vec![]);
    assert_eq!(
        newest(
            &mut none,
            &home,
            Some(&mise),
            &b("github:example/demo-mcp", "1.2.3")
        )
        .unwrap(),
        Looked {
            newest: Some(Newer {
                version: "1.9.0".into(),
                published: None
            }),
            ..Looked::default()
        }
    );
    assert!(std::fs::read_to_string(home.join("mise.log"))
        .unwrap()
        .contains("latest github:example/demo-mcp"));
    let sha = "ab".repeat(32);
    assert_eq!(
        newest(
            &mut none,
            &home,
            None,
            &b("mcpb:https://example.com/x.mcpb", &sha)
        )
        .unwrap(),
        Looked::default()
    );
    let said = |answer: Value, tool: &str| {
        let url = if tool.starts_with("npm:") {
            npm_url
        } else {
            pypi_url
        };
        let mut s = StandIn(vec![(
            url.into(),
            200,
            None,
            serde_json::to_vec(&answer).unwrap(),
        )]);
        format!(
            "{:#}",
            newest(&mut s, &home, None, &b(tool, "1.0.0")).unwrap_err()
        )
    };
    assert!(said(json!({"dist-tags": {}}), "npm:@x/demo-mcp").contains("names no latest version"));
    assert!(said(json!({"info": {}}), "pypi:demo-mcp").contains("PyPI names no version"));
    assert!(said(
        json!({"dist-tags": {"latest": "latest"}}),
        "npm:@x/demo-mcp"
    )
    .contains("isn't one version"));
    assert!(format!(
        "{:#}",
        newest(
            &mut none,
            &home,
            None,
            &b("github:example/demo-mcp", "1.2.3")
        )
        .unwrap_err()
    )
    .contains("has no mise"));
}

/// **npm's deprecation of the version installed, said** (j2's N3 on
/// #1505): its words as one bounded line, an empty one undoing it. A look
/// then offers npm's `latest` though it's lower, unless that's deprecated
/// too, and keeps which version the words are about.
#[test]
fn a_deprecated_install_is_said_and_npms_latest_offered() {
    let home = vilago_core::test_support::scratch("mcp-deprecated");
    let url = "https://registry.npmjs.org/demo-mcp";
    let answer = |versions: Value| {
        StandIn(vec![(
            url.into(),
            200,
            None,
            serde_json::to_vec(&json!({"dist-tags": {"latest": "2.1.0"}, "versions": versions}))
                .unwrap(),
        )])
    };
    let d = described("npm:demo-mcp", "2026.8.31", None, None);
    let said = |versions: Value| {
        look(&home, &yuki(), &d, &mut answer(versions), None).unwrap();
        let k = kept(&home, &yuki(), "demo");
        (k.newer.map(|n| n.version), k.deprecated)
    };
    assert_eq!(
        said(
            json!({"2026.8.31": {"deprecated": "Use 1.0.0 and on,\n\tthe new scheme"},
            "2.1.0": {}})
        ),
        (
            Some("2.1.0".to_string()),
            Some(Deprecated {
                version: "2026.8.31".into(),
                said: "Use 1.0.0 and on, the new scheme".into()
            })
        )
    );
    // **A look that fails forgets it**, as it forgets the newer one.
    look(&home, &yuki(), &d, &mut StandIn(vec![]), None).unwrap();
    assert_eq!(kept(&home, &yuki(), "demo").deprecated, None);
    let (newer, deprecated) = said(json!({"2026.8.31": {"deprecated": "Gone"},
        "2.1.0": {"deprecated": "Gone too"}}));
    assert_eq!(newer, None, "its latest is deprecated too");
    assert_eq!(deprecated.map(|x| x.said).as_deref(), Some("Gone"));
    assert_eq!(
        said(json!({"2026.8.31": {"deprecated": ""}, "2.1.0": {}})),
        (None, None),
        "an empty one undoes it, and 2.1.0 is lower"
    );
    // **On its latest itself**, it's said, and nothing's offered.
    let d = described("npm:demo-mcp", "2.1.0", None, None);
    look(
        &home,
        &yuki(),
        &d,
        &mut answer(json!({"2.1.0": {"deprecated": "Unmaintained"}})),
        None,
    )
    .unwrap();
    let k = kept(&home, &yuki(), "demo");
    assert_eq!(k.newer, None);
    assert_eq!(
        k.deprecated.map(|x| x.said).as_deref(),
        Some("Unmaintained")
    );
    // **Its words, one bounded line**, control characters left out.
    let words = |w: &str| deprecation(&json!({"versions": {"1.0.0": {"deprecated": w}}}), "1.0.0");
    let long = words(&"x".repeat(500)).unwrap();
    assert_eq!(long.chars().count(), SAID_MAX);
    assert!(long.ends_with('…'));
    assert_eq!(words(&"x".repeat(SAID_MAX)).unwrap(), "x".repeat(SAID_MAX));
    assert_eq!(words("\u{1b}[31mred").as_deref(), Some("[31mred"));
    assert_eq!(words(" \n ").as_deref(), Some("no reason given"));
    assert_eq!(deprecation(&json!({"versions": {}}), "1.0.0"), None);
}

/// **What's offered in place of the version installed**: newer by its
/// numbers; or, when it's deprecated, any other, never itself.
#[test]
fn a_deprecated_one_is_offered_any_other_version() {
    for (a, installed, deprecated, offers) in [
        ("1.1", "1.0", false, true),
        ("0.9", "1.0", false, false),
        ("0.9", "1.0", true, true),
        ("1.0", "1.0", true, false),
        ("v1.0", "1.0", true, false),
        ("1.0", "v1.0", true, false),
    ] {
        assert_eq!(
            offered(a, installed, deprecated),
            offers,
            "{a} for {installed}, deprecated {deprecated}"
        );
    }
}

/// **What a look keeps**: a newer version, or none when the newest is its
/// own; why it found nothing, when it couldn't look; and whether its tree
/// changed since it was installed, in the folder it's in.
#[test]
fn a_look_keeps_what_it_found() {
    let home = vilago_core::test_support::scratch("mcp-look");
    let url = "https://registry.npmjs.org/demo-mcp";
    let answer = |latest: &str| {
        StandIn(vec![(
            url.into(),
            200,
            None,
            serde_json::to_vec(&json!({"dist-tags": {"latest": latest}})).unwrap(),
        )])
    };
    let dir = install_dir(&home, &yuki(), "demo.1");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("bin/demo-mcp"), b"#!/bin/sh\n").unwrap();
    let tree = install::tree_hash(&dir).unwrap();
    let d = described("npm:demo-mcp", "2.1.0", Some("demo.1"), Some(&tree));
    look(&home, &yuki(), &d, &mut answer("2.2.0"), None).unwrap();
    let k = kept(&home, &yuki(), "demo");
    assert_eq!(k.newer.map(|n| n.version).as_deref(), Some("2.2.0"));
    assert!(!k.changed && k.said.is_none());
    assert!(k.looked_at + 5 >= vilago_core::now());
    look(&home, &yuki(), &d, &mut answer("2.1.0"), None).unwrap();
    assert!(
        kept(&home, &yuki(), "demo").newer.is_none(),
        "its own isn't newer"
    );
    std::fs::write(dir.join("bin/demo-mcp"), b"#!/bin/sh\necho changed\n").unwrap();
    look(&home, &yuki(), &d, &mut StandIn(vec![]), None).unwrap();
    let k = kept(&home, &yuki(), "demo");
    assert!(k.changed, "its tree changed");
    assert!(k.said.unwrap().contains("wasn't asked for"));
    // **The description it replaced, kept beside**, and forgotten.
    change(&home, &yuki(), "demo", |k| k.previous = Some(d.clone())).unwrap();
    assert_eq!(kept(&home, &yuki(), "demo").previous, Some(d.clone()));
    forget(&home, &yuki(), "demo");
    assert!(kept(&home, &yuki(), "demo").previous.is_none());
    forget(&home, &yuki(), "demo");
    let web: Description = serde_json::from_value(json!({
        "id": "web", "name": "Web", "about": "", "kind": "web_api",
        "engine": "token", "hosts": ["api.example.com"],
        "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
        "terms": "not_checked", "origin": "by_hand"}))
    .unwrap();
    assert!(look(&home, &yuki(), &web, &mut StandIn(vec![]), None).is_err());
}

/// **Each server due a look is looked for, once a day**: one looked for
/// an hour ago isn't, nor one with no name to install by, and another
/// person's are too.
#[test]
fn the_days_look_is_for_each_server_due_one() {
    let home = vilago_core::test_support::scratch("mcp-look-all");
    crate::mcp_local::stand_ins(&home)
        .fetch
        .lock()
        .unwrap()
        .insert(
            home.clone(),
            vec![(
                "https://registry.npmjs.org/demo-mcp".into(),
                200,
                None,
                serde_json::to_vec(&json!({"dist-tags": {"latest": "9.0.0"}})).unwrap(),
            )],
        );
    let link = |person: &str, d: &Description| {
        let cfg = crate::config::Config::capabilities_config_dir(&home, person);
        vilago_core::ponto::link(
            &cfg,
            d,
            &vilago_core::Secret::from("madeup-0123456789abcdef"),
            0,
        )
        .unwrap();
        std::fs::create_dir_all(home.join("mcp-servers").join(person)).unwrap();
    };
    let mut keyed = described("npm:demo-mcp", "1.0.0", None, None);
    if let Kind::LocalMcp { env, .. } = &mut keyed.kind {
        env.insert("KEY".into(), vilago_core::ponto::KEY_HERE.into());
    }
    link("yuki", &keyed);
    link("ann", &keyed);
    // **One installed before 10b5** has no program to install by (j2's N2
    // on #1497).
    let mut unnamed = keyed.clone();
    if let Kind::LocalMcp { program, .. } = &mut unnamed.kind {
        *program = None;
    }
    link("bob", &unnamed);
    change(&home, &HumanId("ann".into()), "demo", |k| {
        k.looked_at = vilago_core::now() - 3600
    })
    .unwrap();
    look_all(&home, None);
    assert_eq!(
        kept(&home, &yuki(), "demo")
            .newer
            .map(|n| n.version)
            .as_deref(),
        Some("9.0.0")
    );
    assert!(
        kept(&home, &HumanId("ann".into()), "demo").newer.is_none(),
        "looked for an hour ago"
    );
    assert_eq!(
        kept(&home, &HumanId("bob".into()), "demo").looked_at,
        0,
        "looked for with no name to install by"
    );
}

/// **The tick looks at most once an hour, and only with the way out
/// running**: a second tick within the hour looks for nothing, and a home
/// whose way out isn't running isn't looked for.
#[tokio::test(flavor = "multi_thread")]
async fn the_tick_looks_at_most_once_an_hour_with_the_way_out() {
    let linked = |tag: &str| {
        let home = vilago_core::test_support::scratch(tag);
        crate::mcp_local::stand_ins(&home)
            .fetch
            .lock()
            .unwrap()
            .insert(
                home.clone(),
                vec![(
                    "https://registry.npmjs.org/demo-mcp".into(),
                    200,
                    None,
                    serde_json::to_vec(&json!({"dist-tags": {"latest": "9.0.0"}})).unwrap(),
                )],
            );
        let mut d = described("npm:demo-mcp", "1.0.0", None, None);
        if let Kind::LocalMcp { env, .. } = &mut d.kind {
            env.insert("KEY".into(), vilago_core::ponto::KEY_HERE.into());
        }
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        vilago_core::ponto::link(
            &cfg,
            &d,
            &vilago_core::Secret::from("madeup-0123456789abcdef"),
            0,
        )
        .unwrap();
        std::fs::create_dir_all(home.join("mcp-servers/yuki")).unwrap();
        home
    };
    let home = linked("mcp-look-tick");
    let _way_out = crate::proxy::Fake::on(&home);
    on_tick(&home);
    let mut waited = 0;
    while kept(&home, &yuki(), "demo").looked_at == 0 && waited < 200 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        waited += 1;
    }
    assert_eq!(
        kept(&home, &yuki(), "demo")
            .newer
            .map(|n| n.version)
            .as_deref(),
        Some("9.0.0")
    );
    change(&home, &yuki(), "demo", |k| k.looked_at = 0).unwrap();
    on_tick(&home);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        kept(&home, &yuki(), "demo").looked_at,
        0,
        "looked for again within the hour"
    );
    let off = linked("mcp-look-tick-off");
    on_tick(&off);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        kept(&off, &yuki(), "demo").looked_at,
        0,
        "looked for with no way out"
    );
}
