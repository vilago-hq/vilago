//! Tests of a local MCP server found in the MCP registry (Ponto step 10c1).

use super::*;
use crate::mcp_local::fetch::StandIn;

const SHA: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

/// One registry entry: `name`, active unless `status` says, with `packages`.
fn entry(name: &str, status: &str, packages: Value) -> Value {
    json!({"server": {"name": name, "title": "Demo", "description": "Its notes.", "version": "1.2.3",
        "repository": {"url": "https://github.com/example/demo", "source": "github"},
        "packages": packages},
        "_meta": {"io.modelcontextprotocol.registry/official": {"status": status, "isLatest": true}}})
}

fn npm(id: &str, env: Value, args: Value) -> Value {
    json!({"registryType": "npm", "identifier": id, "version": "1.2.3", "transport": {"type": "stdio"},
        "runtimeHint": "npx", "environmentVariables": env, "packageArguments": args})
}

/// **Where it's asked**: a search's words and a name, each escaped.
#[test]
fn a_search_and_a_name_are_asked_where_the_registry_answers() {
    assert_eq!(
        url_of(" memory graph "),
        "https://registry.modelcontextprotocol.io/v0/servers?search=memory+graph&version=latest&limit=100"
    );
    assert_eq!(
        url_of("io.github.example/demo"),
        "https://registry.modelcontextprotocol.io/v0/servers/io.github.example%2Fdemo/versions/latest"
    );
    assert_eq!(
        url_of("a/b?c#d"),
        "https://registry.modelcontextprotocol.io/v0/servers/a%2Fb%3Fc%23d/versions/latest"
    );
    assert!(query_ok("memory") && query_ok("io.github.example/demo"));
    for bad in ["", "  ", "a\nb", &"x".repeat(QUERY_MAX + 1)] {
        assert!(!query_ok(bad), "{bad:?}");
    }
}

/// **Its publisher, as the registry checked it**: a GitHub account, or a
/// domain the right way round.
#[test]
fn its_publisher_is_a_github_account_or_a_domain() {
    assert_eq!(
        publisher("io.github.octo-cat/demo"),
        json!({"github": "octo-cat"})
    );
    assert_eq!(
        publisher("com.example.mcp/demo"),
        json!({"domain": "mcp.example.com"})
    );
    assert_eq!(
        publisher("ai.smartmemory/x"),
        json!({"domain": "smartmemory.ai"})
    );
}

/// **Each way is the form, filled**: its one secret given the key, a
/// default given, one it needs with none said, one it can do without left
/// out and said; its fixed and needed arguments, a named one as its name
/// then its value, with a secret variable given the key.
#[test]
fn an_npm_package_fills_the_form_and_says_what_it_needs() {
    let w = way(&npm(
        "@example/demo-mcp",
        json!([
            {"name": "DEMO_TOKEN", "isSecret": true, "isRequired": true, "description": "Its token"},
            {"name": "DEMO_REGION", "default": "eu", "description": "Where"},
            {"name": "DEMO_URL", "isRequired": true, "description": "Your instance's address"},
            {"name": "DEMO_DEBUG", "description": "Say more"},
            {"name": "DEMO_GREETING", "default": "hello there"},
            {"name": "bad name", "default": "x"},
        ]),
        json!([
            {"type": "positional", "value": "stdio"},
            {"type": "named", "name": "--port", "value": "8080"},
            {"type": "named", "name": "--verbose", "description": "optional, left out"},
            {"type": "positional", "valueHint": "workspace", "isRequired": true, "description": "A folder"},
            {"type": "named", "name": "--mode", "isRequired": true, "default": "fast"},
        ]),
    ))
    .unwrap();
    assert_eq!(w["tool"], "npm:@example/demo-mcp");
    assert_eq!(w["version"], "1.2.3");
    assert!(w["program"].is_null(), "npm's record says");
    assert_eq!(
        w["args"],
        json!(["stdio", "--port", "8080", "--mode", "fast"])
    );
    assert_eq!(w["env"], json!(["DEMO_TOKEN={key}", "DEMO_REGION=eu"]));
    let needs: Vec<&str> = w["needs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert_eq!(needs, ["workspace", "DEMO_URL", "DEMO_GREETING"]);
    assert_eq!(w["needs"][1]["about"], "Your instance's address");
    assert_eq!(w["said"], json!(["It can also be given DEMO_DEBUG."]));
    assert!(w.get("refused").is_none());
}

/// **One key a connection**: a second secret it can do without is left
/// out; a second it needs means the way is said, not offered; none at all
/// is said; and a secret inside an argument is the key there.
#[test]
fn a_way_holds_one_key() {
    let env = |vars: Value| way(&npm("demo", vars, json!([]))).unwrap();
    let spare = env(json!([
        {"name": "A_KEY", "isSecret": true},
        {"name": "B_KEY", "isSecret": true, "isRequired": true},
    ]));
    assert_eq!(spare["env"], json!(["B_KEY={key}"]));
    assert_eq!(
        spare["said"],
        json!(["Left out, since a connection holds one key: A_KEY."])
    );
    let two = env(json!([
        {"name": "A_KEY", "isSecret": true, "isRequired": true},
        {"name": "B_KEY", "isSecret": true, "isRequired": true},
    ]));
    assert_eq!(
        two["refused"],
        "It needs 2 secrets (A_KEY, B_KEY), and a connection holds one key."
    );
    let none = env(json!([]));
    assert_eq!(none["env"], json!([]));
    assert!(none["said"][0]
        .as_str()
        .unwrap()
        .starts_with("It names no secret, so it's connected with no key."));
    let inside = way(&npm(
        "demo",
        json!([]),
        json!([{"type": "named", "name": "--token", "isRequired": true, "value": "tok_{token}",
            "variables": {"token": {"isSecret": true}}}]),
    ))
    .unwrap();
    assert_eq!(inside["args"], json!(["--token", "tok_{key}"]));
    // A named argument whose name isn't a flag is its person's to give.
    let bare = way(&npm(
        "demo",
        json!([]),
        json!([{"type": "named", "name": "port", "value": "8080"}]),
    ))
    .unwrap();
    assert_eq!(bare["args"], json!([]));
    assert_eq!(bare["needs"][0]["name"], "port");
    // One with a space is too, since the form's fields split on spaces.
    let spaced = way(&npm(
        "demo",
        json!([]),
        json!([{"type": "positional", "valueHint": "greeting", "value": "hello there"}]),
    ))
    .unwrap();
    assert_eq!(spaced["args"], json!([]));
    assert_eq!(spaced["needs"][0]["name"], "greeting");
    assert_eq!(inside["env"], json!([]), "the key is in its argument");
    assert!(inside["said"].as_array().unwrap().is_empty(), "{inside}");
    // A variable the registry doesn't describe is said.
    let unknown = way(&npm(
        "demo",
        json!([{"name": "A_KEY", "isSecret": true}]),
        json!([{"type": "positional", "value": "{nowhere}"}]),
    ))
    .unwrap();
    assert_eq!(unknown["args"], json!([]));
    assert!(unknown["needs"][0]["about"]
        .as_str()
        .unwrap()
        .contains("{nowhere}"));
}

/// **What can be installed here**: npm and PyPI from their own registries,
/// and bundles, over stdio, at an exact version; a PyPI package's program
/// named as it is; a bundle's version its SHA-256, with no program.
#[test]
fn only_what_installs_here_is_a_way() {
    let pypi = way(
        &json!({"registryType": "pypi", "identifier": "mcp-server-time", "version": "2026.11.4",
        "transport": {"type": "stdio"}, "registryBaseUrl": "https://pypi.org/",
        "environmentVariables": [{"name": "TZ_KEY", "isSecret": true}]}),
    )
    .unwrap();
    assert_eq!(
        (&pypi["tool"], &pypi["program"], &pypi["env"]),
        (
            &json!("pypi:mcp-server-time"),
            &json!("mcp-server-time"),
            &json!(["TZ_KEY={key}"])
        )
    );
    let bundle = way(&json!({"registryType": "mcpb", "transport": {"type": "stdio"},
        "identifier": "https://github.com/example/demo/releases/download/v1/demo.mcpb",
        "fileSha256": SHA.to_ascii_uppercase(), "packageArguments": [{"type": "positional", "value": "x"}]}))
    .unwrap();
    assert_eq!(bundle["version"], SHA);
    assert!(bundle.get("program").is_none() && bundle.get("args").is_none());
    for (p, why) in [
        (
            json!({"registryType": "oci", "identifier": "ghcr.io/x/y:1", "transport": {"type": "stdio"}}),
            "an image",
        ),
        (
            json!({"registryType": "npm", "identifier": "demo", "version": "1.2.3",
            "transport": {"type": "streamable-http", "url": "http://localhost:3000/mcp"}}),
            "over HTTP",
        ),
        (
            json!({"registryType": "npm", "identifier": "demo", "version": "1.2.3",
            "transport": {"type": "stdio"}, "registryBaseUrl": "https://npm.example.com"}),
            "another registry",
        ),
        (
            json!({"registryType": "pypi", "identifier": "demo", "version": "1.2.3",
                "transport": {"type": "stdio"}, "registryBaseUrl": "https://test.pypi.org"}),
            "another index",
        ),
        (
            json!({"registryType": "npm", "identifier": "demo", "version": "latest",
            "transport": {"type": "stdio"}}),
            "not an exact version",
        ),
        (
            json!({"registryType": "npm", "identifier": "demo", "transport": {"type": "stdio"}}),
            "no version",
        ),
        (
            json!({"registryType": "mcpb", "identifier": "http://example.com/demo.mcpb", "fileSha256": SHA,
            "transport": {"type": "stdio"}}),
            "a bundle not on https",
        ),
        (
            json!({"registryType": "mcpb", "identifier": "https://example.com/demo.mcpb",
            "transport": {"type": "stdio"}}),
            "a bundle with no hash",
        ),
        (
            json!({"registryType": "nuget", "identifier": "Demo", "version": "1.0.0",
            "transport": {"type": "stdio"}}),
            "NuGet",
        ),
    ] {
        assert!(way(&p).is_none(), "{why}");
    }
}

/// **A search**: active servers with a way to install them here, at most
/// [`SHOWN`], each with its publisher, its words cut and its repository
/// when it's an https:// one.
#[test]
fn a_search_offers_the_active_servers_that_install_here() {
    let one = |n: usize| {
        entry(
            &format!("io.github.example/demo-{n}"),
            "active",
            json!([npm("demo", json!([]), json!([]))]),
        )
    };
    let mut servers = vec![
        entry(
            "com.example/old",
            "deprecated",
            json!([npm("demo", json!([]), json!([]))]),
        ),
        json!({"server": {"name": "com.example/remote", "remotes": [{"type": "streamable-http", "url": "https://x.example.com/mcp"}]}}),
        entry(
            "com.example/image",
            "active",
            json!([{"registryType": "oci", "identifier": "ghcr.io/x/y:1",
            "transport": {"type": "stdio"}}]),
        ),
    ];
    servers.extend((0..SHOWN + 2).map(one));
    servers[3]["server"]["description"] = json!("x".repeat(400));
    servers[3]["server"]["repository"]["url"] = json!("javascript:alert(1)");
    let url = url_of("demo");
    let mut get = StandIn(vec![(
        url,
        200,
        None,
        serde_json::to_vec(&json!({"servers": servers, "metadata": {"count": servers.len()}}))
            .unwrap(),
    )]);
    let found = find(&mut get, "demo").unwrap();
    assert_eq!(found.len(), SHOWN);
    assert_eq!(found[0]["name"], "io.github.example/demo-0");
    assert_eq!(found[0]["publisher"], json!({"github": "example"}));
    assert_eq!(
        found[0]["about"].as_str().unwrap().chars().count(),
        WORDS_MAX + 1
    );
    assert!(found[0]["repository"].is_null());
    assert_eq!(found[1]["repository"], "https://github.com/example/demo");
    assert!(
        found[0]["ways"][0]["program"].is_null(),
        "a search asks npm nothing"
    );
    let said = found_json("0123456789abcdef", "demo", Ok(vec![]));
    assert!(said["said"]
        .as_str()
        .unwrap()
        .contains("no server named with \"demo\""));
}

/// **A name**: its latest, with an npm package's program from npm's
/// record of that version, its one program or the one named as the
/// package is; several are said. An unknown name, and one with nothing to
/// install here, are said.
#[test]
fn a_name_fills_its_npm_program_from_npm() {
    let name = "io.github.example/demo";
    let doc = entry(
        name,
        "active",
        json!([
            npm("@example/demo-mcp", json!([]), json!([])),
            npm("other", json!([]), json!([])),
            npm("many", json!([]), json!([])),
            npm("@example/plain", json!([]), json!([]))
        ]),
    );
    let mut get = StandIn(vec![
        (url_of(name), 200, None, serde_json::to_vec(&doc).unwrap()),
        (
            "https://registry.npmjs.org/@example%2Fdemo-mcp/1.2.3".into(),
            200,
            None,
            br#"{"bin": {"demo-server": "dist/index.js"}}"#.to_vec(),
        ),
        (
            "https://registry.npmjs.org/other/1.2.3".into(),
            200,
            None,
            br#"{"bin": "cli.js"}"#.to_vec(),
        ),
        (
            "https://registry.npmjs.org/many/1.2.3".into(),
            200,
            None,
            br#"{"bin": {"many-a": "a.js", "many-b": "b.js"}}"#.to_vec(),
        ),
        (
            "https://registry.npmjs.org/@example%2Fplain/1.2.3".into(),
            200,
            None,
            br#"{"bin": {"plain-admin": "a.js", "plain": "b.js"}}"#.to_vec(),
        ),
    ]);
    let found = find(&mut get, &format!(" {name} ")).unwrap();
    let ways = found[0]["ways"].as_array().unwrap();
    assert_eq!(ways[0]["program"], "demo-server");
    assert_eq!(ways[1]["program"], "other");
    assert!(ways[2]["program"].is_null());
    assert_eq!(
        ways[3]["program"], "plain",
        "the one named as the package is"
    );
    assert!(ways[2]["said"]
        .as_array()
        .unwrap()
        .contains(&json!("It has programs many-a, many-b: say which it runs.")));
    let mut nothing = StandIn(vec![(
        url_of("io.github.nope/x"),
        404,
        None,
        b"{}".to_vec(),
    )]);
    let said = found_json(
        "0123456789abcdef",
        "io.github.nope/x",
        find(&mut nothing, "io.github.nope/x"),
    );
    assert_eq!(said["ok"], false);
    assert_eq!(
        said["said"],
        "the MCP registry has no server called io.github.nope/x."
    );
    let image = entry(
        name,
        "active",
        json!([{"registryType": "oci", "identifier": "ghcr.io/x/y:1",
        "transport": {"type": "stdio"}}]),
    );
    let mut get = StandIn(vec![(
        url_of(name),
        200,
        None,
        serde_json::to_vec(&image).unwrap(),
    )]);
    assert!(format!("{:#}", find(&mut get, name).unwrap_err()).contains("can't be installed here"));
}

/// **Everything an answer carries is bounded** (j2's N1 on #1498): a long
/// value is its person's to give; more arguments than the form takes isn't
/// offered; what it needs and what's said are counted past their most; a
/// server's ways, a name too long to ask by and a long list of programs;
/// and the whole answer, past which servers are dropped, saying so.
#[test]
fn everything_an_answer_carries_is_bounded() {
    let long = way(&npm(
        "demo",
        json!([{"name": "A_KEY", "isSecret": true}, {"name": "LONG", "default": "x".repeat(VALUE_MAX + 1)}]),
        json!([{"type": "positional", "value": "y".repeat(VALUE_MAX + 1)}]),
    ))
    .unwrap();
    assert_eq!(
        (&long["args"], &long["env"]),
        (&json!([]), &json!(["A_KEY={key}"]))
    );
    assert_eq!(long["needs"].as_array().unwrap().len(), 2);
    let many_args: Vec<Value> = (0..ARGS_MAX + 1)
        .map(|i| json!({"type": "positional", "value": format!("a{i}")}))
        .collect();
    let refused = way(&npm("demo", json!([]), json!(many_args))).unwrap();
    assert!(refused["refused"]
        .as_str()
        .unwrap()
        .contains("more arguments or values"));
    let many_needs: Vec<Value> = (0..NEEDS_MAX + 5)
        .map(|i| json!({"name": format!("N{i}"), "isRequired": true}))
        .collect();
    let needs = way(&npm("demo", json!(many_needs), json!([]))).unwrap();
    let needs = needs["needs"].as_array().unwrap();
    assert_eq!(needs.len(), NEEDS_MAX);
    assert_eq!(needs[NEEDS_MAX - 1]["name"], "6 more");
    let optional: Vec<Value> = (0..15).map(|i| json!({"name": format!("O{i}")})).collect();
    let said = way(&npm("demo", json!(optional), json!([]))).unwrap();
    assert!(said["said"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t.as_str().unwrap().ends_with("O9, and 5 more.")));
    // A server's ways, and a name too long to ask by.
    let ways: Vec<Value> = (0..WAYS_MAX + 3)
        .map(|i| npm(&format!("p{i}"), json!([]), json!([])))
        .collect();
    let s = server(&entry("io.github.example/demo", "active", json!(ways))).unwrap();
    assert_eq!(s["ways"].as_array().unwrap().len(), WAYS_MAX);
    let long_name = format!("io.github.example/{}", "x".repeat(QUERY_MAX));
    assert!(server(&entry(
        &long_name,
        "active",
        json!([npm("demo", json!([]), json!([]))])
    ))
    .is_none());
    // A long list of programs.
    let bins: serde_json::Map<String, Value> = (0..14)
        .map(|i| (format!("tool-{i}"), json!("x.js")))
        .chain([("../up".to_string(), json!("x.js"))])
        .collect();
    let name = "io.github.example/demo";
    let mut get = StandIn(vec![
        (
            url_of(name),
            200,
            None,
            serde_json::to_vec(&entry(
                name,
                "active",
                json!([npm("demo", json!([]), json!([]))]),
            ))
            .unwrap(),
        ),
        (
            "https://registry.npmjs.org/demo/1.2.3".into(),
            200,
            None,
            serde_json::to_vec(&json!({"bin": bins})).unwrap(),
        ),
    ]);
    let found = find(&mut get, name).unwrap();
    let programs = found[0]["ways"][0]["said"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|t| t.as_str().filter(|t| t.starts_with("It has programs")))
        .unwrap()
        .to_string();
    assert!(
        programs.contains("and 4 more") && !programs.contains("../up"),
        "{programs}"
    );
    // The whole answer.
    let big =
        |i: usize| json!({"name": format!("io.github.example/s{i}"), "about": "x".repeat(20_000)});
    let answer = found_json("0123456789abcdef", "demo", Ok((0..10).map(big).collect()));
    let shown = answer["servers"].as_array().unwrap().len();
    assert!(shown < 10 && serde_json::to_vec(&answer).unwrap().len() < ANSWER_CAP + 1024);
    assert_eq!(
        answer["said"],
        format!(
            "{} more weren't shown, since their entries are too big.",
            10 - shown
        )
    );
}

/// **A name that isn't active says so** (j2's N3 on #1498), and **flags
/// for its runtime are said** (j2's N4), since they aren't passed.
#[test]
fn a_name_not_active_and_runtime_flags_are_said() {
    let name = "io.github.example/old";
    let mut get = StandIn(vec![(
        url_of(name),
        200,
        None,
        serde_json::to_vec(&entry(
            name,
            "deprecated",
            json!([npm("demo", json!([]), json!([]))]),
        ))
        .unwrap(),
    )]);
    assert_eq!(
        format!("{:#}", find(&mut get, name).unwrap_err()),
        "io.github.example/old is deprecated in the MCP registry, so it isn't offered"
    );
    let mut p = npm("demo", json!([]), json!([]));
    p["runtimeArguments"] = json!([{"type": "named", "name": "--experimental-vm-modules"}, {"type": "positional", "value": "-y"}]);
    let w = way(&p).unwrap();
    assert!(w["said"].as_array().unwrap().contains(&json!(
        "Its entry gives its runtime --experimental-vm-modules, -y, which aren't passed here, so it may not start without them."
    )), "{w}");
}

/// When, `days` before now, as npm and PyPI write it.
fn days_ago(days: u64) -> String {
    let at = vilago_core::now() - days * 86_400;
    chrono::DateTime::from_timestamp(at as i64, 0)
        .unwrap()
        .to_rfc3339()
}

/// **An npm package by its own registry's name** (Ponto step 10c4): its
/// newest release out a week, past a pre-release and a newer one under a
/// week, which is said; its program from that version's `bin`; its owner
/// said as one the MCP registry hasn't checked. One with no release out a
/// week is refused, an unknown one said, and a name npm can't have
/// refused before anything is asked.
#[test]
fn an_npm_package_is_its_newest_release_out_a_week() {
    let doc = json!({"name": "@example/demo", "description": "Its notes.",
        "repository": {"url": "git+https://github.com/example/demo.git"},
        "versions": {"1.0.0": {"bin": {"demo-mcp": "a.js"}},
            "1.1.0": {"bin": {"demo-mcp": "a.js", "demo": "b.js"}},
            "2.0.0-rc.1": {}, "2.0.0": {"bin": "x.js"}},
        "time": {"1.0.0": days_ago(30), "1.1.0": days_ago(10), "2.0.0-rc.1": days_ago(9),
            "2.0.0": days_ago(3)}});
    let mut get = StandIn(vec![(
        "https://registry.npmjs.org/@example%2Fdemo".into(),
        200,
        None,
        serde_json::to_vec(&doc).unwrap(),
    )]);
    let found = find(&mut get, " npm:@example/demo ").unwrap();
    let s = &found[0];
    let w = &s["ways"][0];
    assert_eq!(
        (
            w["tool"].as_str(),
            w["version"].as_str(),
            w["program"].as_str()
        ),
        (Some("npm:@example/demo"), Some("1.1.0"), Some("demo"))
    );
    assert!(
        w["said"][0]
            .as_str()
            .unwrap()
            .starts_with("2.0.0 is newer, and under a week old"),
        "{w}"
    );
    assert!(w.get("refused").is_none());
    assert_eq!(
        (&s["publisher"], &s["repository"], &s["about"]),
        (
            &json!({"npm": "@example/demo"}),
            &json!("https://github.com/example/demo.git"),
            &json!("Its notes.")
        )
    );
    let young = json!({"versions": {"1.0.0": {}}, "time": {"1.0.0": days_ago(2)}});
    let mut get = StandIn(vec![(
        "https://registry.npmjs.org/young".into(),
        200,
        None,
        serde_json::to_vec(&young).unwrap(),
    )]);
    let s = &find(&mut get, "npm:young").unwrap()[0];
    assert!(s["ways"][0]["refused"]
        .as_str()
        .unwrap()
        .contains("out a week"));
    let mut none = StandIn(vec![(
        "https://registry.npmjs.org/nope".into(),
        404,
        None,
        b"{}".to_vec(),
    )]);
    assert_eq!(
        format!("{:#}", find(&mut none, "npm:nope").unwrap_err()),
        "npm has no package called nope"
    );
    assert!(
        format!("{:#}", find(&mut StandIn(vec![]), "npm:a b").unwrap_err())
            .contains("isn't an npm package's name")
    );
}

/// **npm's newest is its `latest` tag, and none deprecated** (j2's F1 on
/// #1505), as memory's record is shaped: date versions, deprecated and
/// bigger by number, above the semver it resumed; `latest` under a week
/// old; and a deprecated one under it. The newest semver out a week is
/// taken, and `latest` said newer.
#[test]
fn an_npm_package_follows_its_latest_tag_past_deprecated_ones() {
    let gone = "Date-based versions are no longer published.";
    let doc = json!({"name": "@modelcontextprotocol/server-memory",
        "dist-tags": {"latest": "2.1.0"},
        "versions": {"2025.9.1": {"deprecated": gone}, "2026.8.31": {"deprecated": gone, "bin": {"x": "a.js"}},
            "1.0.0": {"bin": {"mcp-server-memory": "dist/index.js"}},
            "2.0.1": {"bin": {"mcp-server-memory": "dist/index.js"}},
            "2.0.2": {"deprecated": "Broken release.", "bin": {"mcp-server-memory": "dist/index.js"}},
            "2.1.0": {"bin": {"mcp-server-memory": "dist/index.js"}},
            "2.2.0-beta": {}, "3.0.0": {}},
        "time": {"2025.9.1": days_ago(400), "2026.8.31": days_ago(70), "1.0.0": days_ago(29),
            "2.0.1": days_ago(12), "2.0.2": days_ago(8), "2.1.0": days_ago(5), "2.2.0-beta": days_ago(30), "3.0.0": days_ago(40)}});
    let mut get = StandIn(vec![(
        "https://registry.npmjs.org/@modelcontextprotocol%2Fserver-memory".into(),
        200,
        None,
        serde_json::to_vec(&doc).unwrap(),
    )]);
    let s = &find(&mut get, "npm:@modelcontextprotocol/server-memory").unwrap()[0];
    let w = &s["ways"][0];
    assert_eq!(
        (w["version"].as_str(), w["program"].as_str()),
        (Some("2.0.1"), Some("mcp-server-memory")),
        "{w}"
    );
    assert!(
        w["said"][0].as_str().unwrap().starts_with("2.1.0 is newer"),
        "{w}"
    );
}

/// **A version core wouldn't take is never offered** (j2's N1 on #1505).
#[test]
fn a_version_core_wouldnt_take_is_never_offered() {
    // Bigger by number than what's taken, and not a pre-release by its
    // look, so only the check keeps it out.
    let doc = json!({"dist-tags": {"latest": "2.0.0"},
        "versions": {"1.0.0": {}, "1.5.0+x;y": {}, "2.0.0": {}},
        "time": {"1.0.0": days_ago(30), "1.5.0+x;y": days_ago(20), "2.0.0": days_ago(3)}});
    let mut get = StandIn(vec![(
        "https://registry.npmjs.org/odd".into(),
        200,
        None,
        serde_json::to_vec(&doc).unwrap(),
    )]);
    let w = &find(&mut get, "npm:odd").unwrap()[0]["ways"][0];
    assert_eq!(w["version"], "1.0.0", "{w}");
}

/// **A PyPI package by its own registry's name** (Ponto step 10c4): its
/// newest release whose first wheel, not yanked, is out a week; one with
/// only a source, a yanked wheel or a new wheel beside an old source, and
/// a pre-release, passed over; its program named as the package is.
#[test]
fn a_pypi_package_is_its_newest_wheel_out_a_week() {
    let f = |kind: &str, days: u64, yanked: bool| json!({"packagetype": kind, "upload_time_iso_8601": days_ago(days), "yanked": yanked});
    let doc = json!({"info": {"summary": "Time tools.", "version": "2026.11.4"},
        "releases": {
            "2026.6.4": [f("bdist_wheel", 150, false)],
            "2026.8.18": [f("sdist", 81, false), f("bdist_wheel", 80, false), f("bdist_wheel", 2, false)],
            "2026.10.20": [f("sdist", 10, false), f("bdist_wheel", 3, false)],
            "2026.9.1": [f("sdist", 60, false)],
            "2026.10.1": [f("bdist_wheel", 30, true)],
            "2026.11.0a1": [f("bdist_wheel", 20, false)],
            "2026.9.9+x;y": [f("bdist_wheel", 60, false)],
            "2026.11.4": [f("bdist_wheel", 5, false)]}});
    let mut get = StandIn(vec![(
        "https://pypi.org/pypi/mcp-server-time/json".into(),
        200,
        None,
        serde_json::to_vec(&doc).unwrap(),
    )]);
    let s = &find(&mut get, "pypi:mcp-server-time").unwrap()[0];
    let w = &s["ways"][0];
    assert_eq!(
        (
            w["tool"].as_str(),
            w["version"].as_str(),
            w["program"].as_str()
        ),
        (
            Some("pypi:mcp-server-time"),
            Some("2026.8.18"),
            Some("mcp-server-time")
        )
    );
    assert!(
        w["said"][0]
            .as_str()
            .unwrap()
            .starts_with("2026.11.4 is newer"),
        "{w}"
    );
    assert_eq!(s["publisher"], json!({"pypi": "mcp-server-time"}));
    assert_eq!(s["about"], "Time tools.");
}

fn doc_ex(name: &str) -> Value {
    let doc = include_str!("../../../../../docs/handoff-wire-format.md");
    let at = format!("```json example={name}\n");
    let body = doc.split(at.as_str()).nth(1).expect(name);
    serde_json::from_str(body.split("```").next().unwrap()).unwrap()
}

/// **The doc's lookup is answered as the doc says** (`docs/handoff-wire-
/// format.md`), through the getter Setup's tap uses: its query a name, its
/// answer the doc's, field for field.
#[tokio::test]
async fn the_wire_formats_lookup_is_answered_as_it_says() {
    let ask = doc_ex("ponto_registry");
    let want = doc_ex("ponto_registry_found");
    let name = ask["query"].as_str().unwrap();
    assert!(query_ok(name));
    let home = vilago_core::test_support::scratch("mcp-registry-wire");
    let doc = entry(
        name,
        "active",
        json!([npm(
            "@example/demo-mcp",
            json!([
                {"name": "DEMO_TOKEN", "isSecret": true, "isRequired": true},
                {"name": "DEMO_REGION", "default": "eu"},
                {"name": "DEMO_URL", "isRequired": true, "description": "Your instance's address"},
                {"name": "DEMO_DEBUG", "description": "Say more"},
            ]),
            json!([{"type": "positional", "value": "stdio"}]),
        )]),
    );
    crate::mcp_local::stand_ins(&home)
        .fetch
        .lock()
        .unwrap()
        .insert(
            home.clone(),
            vec![
                (url_of(name), 200, None, serde_json::to_vec(&doc).unwrap()),
                (
                    "https://registry.npmjs.org/@example%2Fdemo-mcp/1.2.3".into(),
                    200,
                    None,
                    br#"{"bin": {"demo-mcp": "dist/index.js"}}"#.to_vec(),
                ),
            ],
        );
    let got = look_up(
        &home,
        &vilago_core::HumanId("yuki".into()),
        ask["request"].as_str().unwrap(),
        name,
    )
    .await;
    assert_eq!(got, want);
}

/// **A lookup, live** (Ponto step 10c1; on home by hand, with `--ignored`
/// and the network): through the real way out, a search finds servers that
/// install here; asked by name, an npm one's program comes from npm; and an
/// unknown name is said.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_finds_servers_in_the_mcp_registry() {
    assert!(
        crate::fake_cli::confinable(),
        "the proxy confines itself, and this kernel can't"
    );
    let home = vilago_core::test_support::scratch("mcp-registry-live");
    crate::proxy::start_with(&home, || {
        let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
        cmd.args([
            "--exact",
            "proxy::tests::proxy_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env("VILAGO_PROXY_TEST_CHILD", "1");
        Ok(cmd)
    })
    .await
    .unwrap();
    let yuki = vilago_core::HumanId("yuki".into());
    let query = std::env::var("VILAGO_LIVE_REGISTRY_SEARCH").unwrap_or_else(|_| "memory".into());
    let started = std::time::Instant::now();
    let a = look_up(&home, &yuki, "0123456789abcdef", &query).await;
    let names: Vec<String> = a["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| format!("{} {}", s["name"], s["ways"][0]["tool"]))
        .collect();
    println!("searched {query:?} in {:?}: {names:#?}", started.elapsed());
    assert_eq!(a["ok"], true, "{a}");
    let npm: Vec<&str> = a["servers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| {
            s["ways"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["tool"].as_str().unwrap().starts_with("npm:"))
        })
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    let mut programs = 0;
    for name in npm.iter().take(3) {
        let started = std::time::Instant::now();
        let b = look_up(&home, &yuki, "0123456789abcdef", name).await;
        println!(
            "{name} in {:?}: {}",
            started.elapsed(),
            serde_json::to_string_pretty(&b["servers"][0]["ways"]).unwrap()
        );
        assert_eq!(b["ok"], true, "{b}");
        programs += b["servers"][0]["ways"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["program"].is_string())
            .count();
    }
    assert!(programs > 0, "no npm program came from npm");
    let none = look_up(&home, &yuki, "0123456789abcdef", "io.github.nope-0/nothing").await;
    assert_eq!(
        none["said"],
        "the MCP registry has no server called io.github.nope-0/nothing."
    );
}
