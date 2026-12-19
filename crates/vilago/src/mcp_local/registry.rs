//! **A local MCP server found in the MCP registry** (Ponto step 10c1):
//! `registry.modelcontextprotocol.io`, asked through the way out on a grant
//! that reaches that one host, reading, with no key ([`fetch`]), as a
//! bundle is fetched.
//!
//! - **A search** (`ponto.registry {query}`, a word): the registry's latest
//!   active servers whose names have it, each with the ways it can be
//!   installed here. At most [`SHOWN`].
//! - **A name** (`<namespace>/<server>`): that server's latest version, and
//!   for an npm package, its program, from npm's own record of that version.
//! - **Each way is Setup's program form, filled**: `npm:`, `pypi:` or
//!   `mcpb:`, its exact version (a bundle's SHA-256), its program and
//!   arguments, and its values, the one marked secret given the key. What
//!   the registry leaves to its person is said, never guessed: the hosts its
//!   key goes to, and a value it needs with no default.
//! - **The registry's word, shown as its word**: its publisher as the
//!   registry checked it, a GitHub account or a domain, and its
//!   description, cut. Nothing it says runs, and the form is the person's
//!   to change before it's sent.

use super::fetch;
use anyhow::{Context as _, Result};
use serde_json::{json, Value};
use std::path::Path;
use vilago_core::ponto::{Binary, KEY_HERE};
use vilago_core::HumanId;

/// The registry's host.
pub(crate) const HOST: &str = "registry.modelcontextprotocol.io";
/// The most of one answer read: a search's 100 servers.
const ANSWER_MAX: u64 = 8 << 20;
/// The most of npm's record of one version read.
const NPM_MAX: u64 = 4 << 20;
/// **At most this many servers are offered for one search.**
pub(crate) const SHOWN: usize = 10;
/// A description, a title or a hint, cut to this many characters.
const WORDS_MAX: usize = 300;
/// The longest search or name taken.
pub(crate) const QUERY_MAX: usize = 200;
/// **The most of each list a way carries** (j2's N1 on #1498): its
/// arguments and values, past which it isn't offered; what it needs, past
/// which the rest are counted; and its server's ways.
const ARGS_MAX: usize = 40;
const NEEDS_MAX: usize = 20;
const WAYS_MAX: usize = 8;
/// The longest value or argument taken as given: a longer one is its
/// person's to give.
const VALUE_MAX: usize = 300;
/// **The most an answer carries** (j2's N1 on #1498): a status update past
/// dc-core's 100 KiB goes as mail, so the servers past this are dropped,
/// saying so.
pub(crate) const ANSWER_CAP: usize = 64 << 10;

/// **`names`, as a list a person reads**: at most `most`, then how many
/// more.
fn listed(names: &[String], most: usize) -> String {
    let shown: Vec<String> = names.iter().take(most).map(|n| cut(&json!(n))).collect();
    match names.len().saturating_sub(most) {
        0 => shown.join(", "),
        more => format!("{}, and {more} more", shown.join(", ")),
    }
}

/// **Whether `query` can be asked for**: some words, or a name, printable
/// and not too long.
pub(crate) fn query_ok(query: &str) -> bool {
    let q = query.trim();
    !q.is_empty() && q.len() <= QUERY_MAX && q.chars().all(|c| !c.is_control())
}

/// A server's name in the registry, `<namespace>/<server>`, rather than
/// words to search for.
fn is_name(query: &str) -> bool {
    query.contains('/')
}

/// **Where `query` is asked**: a name's latest version, or a search of the
/// latest versions.
pub(crate) fn url_of(query: &str) -> String {
    let q = query.trim();
    let mut u = reqwest::Url::parse(&format!("https://{HOST}/v0/servers")).expect("an address");
    if is_name(q) {
        u.path_segments_mut()
            .expect("an address with a path")
            .push(q)
            .push("versions")
            .push("latest");
    } else {
        u.query_pairs_mut()
            .append_pair("search", q)
            .append_pair("version", "latest")
            .append_pair("limit", "100");
    }
    u.to_string()
}

/// `s`, cut to [`WORDS_MAX`] characters, or "" for none.
fn cut(s: &Value) -> String {
    let s = s.as_str().unwrap_or("").trim();
    match s.char_indices().nth(WORDS_MAX) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// **Its publisher, as the registry checked it**: `io.github.<owner>/…` is a
/// GitHub account, and any other namespace a domain, written the other way
/// round (`com.example/…` is example.com).
pub(crate) fn publisher(name: &str) -> Value {
    let space = name.split('/').next().unwrap_or("");
    match space.strip_prefix("io.github.") {
        Some(owner) => json!({"github": owner}),
        None => json!({"domain": space.split('.').rev().collect::<Vec<_>>().join(".")}),
    }
}

/// **What a way needs that the registry doesn't give, and what it said**,
/// gathered as its values and arguments are read.
#[derive(Default)]
struct Notes {
    /// The secrets it names, and whether each is needed.
    secrets: Vec<(String, bool)>,
    /// Values it can do without, left out.
    optional: Vec<String>,
    /// Values and arguments its person must give, each with its words.
    needs: Vec<Value>,
    /// What else there is to say.
    said: Vec<String>,
}

/// **`value` with its `{variables}` filled**: a secret one is the key's
/// stand-in, `{key}`; another takes its default or value. None, noted, when
/// one has neither, or it isn't one the registry describes.
fn filled(value: &str, variables: &Value, what: &str, notes: &mut Notes) -> Option<String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let name = &after[..close];
        let v = &variables[name];
        if v.is_null() {
            notes.needs.push(json!({"name": what, "about": cut(&json!(format!("It names {{{name}}}, which the registry doesn't describe.")))}));
            return None;
        }
        if v["isSecret"] == true {
            notes.secrets.push((format!("{what}'s {name}"), true));
            out.push_str(KEY_HERE);
        } else if let Some(d) = v["value"].as_str().or(v["default"].as_str()) {
            out.push_str(d);
        } else {
            notes
                .needs
                .push(json!({"name": what, "about": cut(&v["description"])}));
            return None;
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// **Its values**, `NAME=value`, from the registry's environment variables:
/// a secret one given the key, which [`way`] settles; another its value, or
/// its default; one it needs with neither, said, for its person to give;
/// and one it can do without, left out and said.
fn values(vars: &Value, notes: &mut Notes) -> Vec<String> {
    let mut out = Vec::new();
    for v in vars.as_array().into_iter().flatten() {
        let Some(name) = v["name"].as_str().filter(|n| {
            !n.is_empty()
                && n.len() <= 100
                && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        }) else {
            continue;
        };
        let required = v["isRequired"] == true;
        if v["isSecret"] == true {
            notes.secrets.push((name.to_string(), required));
            continue;
        }
        let need = |notes: &mut Notes| {
            notes
                .needs
                .push(json!({"name": name, "about": cut(&v["description"])}))
        };
        match v["value"].as_str().or(v["default"].as_str()) {
            Some(g) => {
                if let Some(g) = filled(g, &v["variables"], name, notes) {
                    if g.is_empty() || g.len() > VALUE_MAX || g.split_whitespace().count() > 1 {
                        need(notes);
                    } else {
                        out.push(format!("{name}={g}"));
                    }
                }
            }
            None if required => need(notes),
            None => notes.optional.push(name.to_string()),
        }
    }
    out
}

/// **Its arguments**, after its program: each the registry fixes, or
/// needs, with its value or its default; a named one as its name then its
/// value. One it needs with neither is said; one it can do without is left
/// out.
fn arguments(args: &Value, notes: &mut Notes) -> Vec<String> {
    let mut out = Vec::new();
    for a in args.as_array().into_iter().flatten() {
        let required = a["isRequired"] == true;
        let named = a["type"] == "named";
        let label = cut(&json!(a["name"]
            .as_str()
            .or(a["valueHint"].as_str())
            .unwrap_or("an argument")));
        let fixed = a["value"].as_str();
        if fixed.is_none() && !required {
            continue;
        }
        let need = |notes: &mut Notes| {
            notes
                .needs
                .push(json!({"name": label, "about": cut(&a["description"])}))
        };
        let Some(given) = fixed.or(a["default"].as_str()) else {
            need(notes);
            continue;
        };
        let Some(v) = filled(given, &a["variables"], &label, notes) else {
            continue;
        };
        if v.is_empty() || v.len() > VALUE_MAX || v.split_whitespace().count() > 1 {
            need(notes);
            continue;
        }
        if named {
            match a["name"]
                .as_str()
                .filter(|n| n.starts_with('-') && !n.contains(char::is_whitespace))
            {
                Some(n) => out.extend([n.to_string(), v]),
                None => need(notes),
            }
        } else {
            out.push(v);
        }
    }
    out
}

/// **One way to install it here**, as Setup's program form takes it: an
/// npm or PyPI package from its own registry, or an MCPB bundle, over
/// stdio, at an exact version. None for any other: an image, another
/// registry's package, or one served over HTTP.
pub(crate) fn way(p: &Value) -> Option<Value> {
    if p["transport"]["type"] != "stdio" {
        return None;
    }
    let id = p["identifier"].as_str()?.trim();
    let base = p["registryBaseUrl"]
        .as_str()
        .map(|b| b.trim().trim_end_matches('/'));
    let (tool, version, program) = match p["registryType"].as_str()? {
        "npm" if base.is_none_or(|b| b == "https://registry.npmjs.org") => (
            format!("npm:{id}"),
            p["version"].as_str()?.trim().to_string(),
            None,
        ),
        // **Its program is named as the package is**, as `uvx` runs it;
        // the install says which it has when that's wrong.
        "pypi" if base.is_none_or(|b| b == "https://pypi.org") => (
            format!("pypi:{id}"),
            p["version"].as_str()?.trim().to_string(),
            Some(id.to_string()),
        ),
        "mcpb" => (
            format!("mcpb:{id}"),
            p["fileSha256"].as_str()?.trim().to_ascii_lowercase(),
            None,
        ),
        _ => return None,
    };
    let bundle = tool.starts_with("mcpb:");
    Binary {
        tool: tool.clone(),
        version: version.clone(),
    }
    .check()
    .ok()?;
    let mut notes = Notes::default();
    // **A bundle's manifest says how it starts** (10b4b), so the registry's
    // arguments aren't its.
    let args = if bundle {
        Vec::new()
    } else {
        arguments(&p["packageArguments"], &mut notes)
    };
    let mut env = values(&p["environmentVariables"], &mut notes);
    // **Flags for its runtime aren't passed** (j2's N4 on #1498): its
    // runtime is the servers' own, so its server may not start without them,
    // which its listing would show.
    let flags: Vec<String> = p["runtimeArguments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            a["name"]
                .as_str()
                .or(a["value"].as_str())
                .map(str::to_string)
        })
        .collect();
    if !flags.is_empty() {
        notes.said.push(format!(
            "Its entry gives its runtime {}, which aren't passed here, so it may not start without them.",
            listed(&flags, 5)
        ));
    }
    let mut w = json!({"tool": tool, "version": version,
        "needs": notes.needs, "said": notes.said});
    if !bundle {
        w["program"] = json!(program);
        w["args"] = json!(args);
    }
    // **One key a connection**: the first secret it needs, or else its
    // first, is given the key; another it can do without is left out, and
    // a second it needs means this way is said, not offered.
    let key = notes
        .secrets
        .iter()
        .position(|(_, needed)| *needed)
        .or((!notes.secrets.is_empty()).then_some(0));
    let mut said: Vec<String> = Vec::new();
    match key {
        None => said.push("It names no secret, so it's connected with no key.".into()),
        Some(k) => {
            let (name, _) = &notes.secrets[k];
            // A secret value, not one inside an argument's or a value's.
            if !name.contains('\'') {
                env.insert(0, format!("{name}={KEY_HERE}"));
            }
            let others: Vec<&(String, bool)> = notes
                .secrets
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != k)
                .map(|(_, s)| s)
                .collect();
            let needed: Vec<&str> = others
                .iter()
                .filter(|(_, n)| *n)
                .map(|(s, _)| s.as_str())
                .collect();
            let spare: Vec<&str> = others
                .iter()
                .filter(|(_, n)| !*n)
                .map(|(s, _)| s.as_str())
                .collect();
            if !needed.is_empty() {
                let needed: Vec<String> = needed.iter().map(|s| s.to_string()).collect();
                w["refused"] = json!(format!(
                    "It needs {} secrets ({}, {}), and a connection holds one key.",
                    needed.len() + 1,
                    cut(&json!(name)),
                    listed(&needed, 5)
                ));
            }
            if !spare.is_empty() {
                let spare: Vec<String> = spare.iter().map(|s| s.to_string()).collect();
                said.push(format!(
                    "Left out, since a connection holds one key: {}.",
                    listed(&spare, 5)
                ));
            }
        }
    }
    if !notes.optional.is_empty() {
        said.push(format!(
            "It can also be given {}.",
            listed(&notes.optional, 10)
        ));
    }
    // **More arguments or values than the form takes**: not offered, since
    // leaving some out would start it otherwise.
    if args_len(&w) > ARGS_MAX || env.len() > ARGS_MAX {
        w["refused"] = json!("It gives more arguments or values than Setup's form takes.");
    }
    w["env"] = json!(env);
    // What's said is a line from each of a few sources, each bounded, so
    // the list needs no bound of its own.
    w["said"]
        .as_array_mut()
        .expect("a list")
        .extend(said.into_iter().map(Value::from));
    let needs = w["needs"].as_array_mut().expect("a list");
    bound(
        needs,
        NEEDS_MAX,
        |more| json!({"name": format!("{more} more"), "about": ""}),
    );
    Some(w)
}

/// How many arguments a way has.
fn args_len(w: &Value) -> usize {
    w["args"].as_array().map_or(0, Vec::len)
}

/// **`list` at most `most` long**, its last saying how many more there were.
fn bound(list: &mut Vec<Value>, most: usize, more: impl Fn(usize) -> Value) {
    if list.len() > most {
        let n = list.len() - (most - 1);
        list.truncate(most - 1);
        list.push(more(n));
    }
}

/// **A server as the card offers it**, or none when it isn't active or has
/// no way to install it here.
pub(crate) fn server(entry: &Value) -> Option<Value> {
    let s = &entry["server"];
    // **A name too long to ask for by** isn't offered (j2's N1 on #1498).
    let name = s["name"].as_str().filter(|n| query_ok(n) && is_name(n))?;
    let status = entry["_meta"]["io.modelcontextprotocol.registry/official"]["status"]
        .as_str()
        .unwrap_or("active");
    if status != "active" {
        return None;
    }
    let ways: Vec<Value> = s["packages"]
        .as_array()?
        .iter()
        .filter_map(way)
        .take(WAYS_MAX)
        .collect();
    if ways.is_empty() {
        return None;
    }
    let repository = s["repository"]["url"]
        .as_str()
        .filter(|u| u.starts_with("https://") && u.len() <= 300);
    Some(
        json!({"name": name, "title": cut(&s["title"]), "about": cut(&s["description"]),
        "version": cut(&s["version"]), "publisher": publisher(name), "repository": repository,
        "ways": ways}),
    )
}

/// The most of a package's whole record read: every version's.
const PACKAGE_MAX: u64 = 32 << 20;

/// When an RFC 3339 time was, Unix seconds.
fn unix(t: &str) -> Option<u64> {
    chrono::DateTime::parse_from_rfc3339(t)
        .ok()
        .and_then(|t| u64::try_from(t.timestamp()).ok())
}

/// **The version to install of those `published`**, each with when it was
/// (Ponto step 10c4): the newest release out a week by `now`, which the
/// install takes as it is (10b4a); and the newest of all, when that's
/// newer and so under a week old. None when no release is out a week.
fn week_old(published: &[(String, u64)], now: u64) -> (Option<String>, Option<String>) {
    let week = now.saturating_sub(crate::mcp_local::COOLDOWN);
    let newest = |out: &dyn Fn(u64) -> bool| {
        published
            .iter()
            .filter(|(v, at)| !super::update::prerelease(v) && out(*at))
            .map(|(v, _)| v.clone())
            .reduce(|a, b| {
                if super::update::newer_than(&b, &a) {
                    b
                } else {
                    a
                }
            })
    };
    let installs = newest(&|at| at <= week);
    let latest = newest(&|_| true).filter(|l| {
        installs
            .as_ref()
            .is_none_or(|i| super::update::newer_than(l, i))
    });
    (installs, latest)
}

/// **A version core takes for `tool`** (j2's N1 on #1505): one version,
/// never a range or a word, as 10c1's ways are checked.
fn one_version(tool: &str, version: &str) -> bool {
    Binary {
        tool: tool.to_string(),
        version: version.to_string(),
    }
    .check()
    .is_ok()
}

/// **A package's one way, as Setup's form takes it** (Ponto step 10c4):
/// its version the newest a week old, and the newer one said; refused when
/// none is a week old yet.
fn package_way(
    tool: String,
    installs: Option<String>,
    latest: Option<String>,
    program: Option<String>,
) -> Value {
    let mut said: Vec<String> = Vec::new();
    if let Some(l) = &latest {
        said.push(format!(
            "{} is newer, and under a week old: to install it now, give its version and say so below.",
            cut(&json!(l))
        ));
    }
    let mut w = json!({"tool": tool, "version": installs.clone().unwrap_or_default(),
        "program": program, "args": [], "env": [], "needs": [], "said": said});
    if installs.is_none() {
        w["refused"] = json!("No release of it has been out a week yet.");
    }
    w
}

/// **An npm package, from npm's own record** (Ponto step 10c4): its
/// version the newest release out a week, none deprecated and none above
/// its `latest` tag; its program as `npx` runs it; and its words. npm's registry, not the MCP registry, so no publisher is
/// checked.
fn npm_package(get: &mut dyn fetch::Get, name: &str, now: u64) -> Result<Value> {
    Binary {
        tool: format!("npm:{name}"),
        version: "1.0.0".into(),
    }
    .check()
    .with_context(|| format!("{name:?} isn't an npm package's name"))?;
    let mut u = reqwest::Url::parse("https://registry.npmjs.org/").expect("an address");
    u.path_segments_mut()
        .expect("an address with a path")
        .pop_if_empty()
        .push(name);
    let v = fetch::json(get, u.as_str(), PACKAGE_MAX).map_err(|e| {
        if format!("{e:#}").contains("answered 404") {
            anyhow::anyhow!("npm has no package called {name}")
        } else {
            e.context("asking npm")
        }
    })?;
    // **Its maintainers' word on its newest** (j2's F1 on #1505): none
    // newer by number than its `latest` tag, so a date version left above a
    // new scheme isn't taken, and none deprecated.
    let tag = v["dist-tags"]["latest"].as_str();
    let published: Vec<(String, u64)> = v["versions"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(ver, rec)| {
            rec["deprecated"].as_str().is_none_or(str::is_empty)
                && tag.is_none_or(|t| !super::update::newer_than(ver, t))
                && one_version(&format!("npm:{name}"), ver)
        })
        .filter_map(|(ver, _)| Some((ver.clone(), unix(v["time"][ver].as_str()?)?)))
        .collect();
    let (installs, latest) = week_old(&published, now);
    let mut w = package_way(format!("npm:{name}"), installs.clone(), latest, None);
    if let Some(i) = &installs {
        bin_of(&v["versions"][i]["bin"], name, &mut w);
    }
    let repository = v["repository"]["url"]
        .as_str()
        .map(|u| u.trim_start_matches("git+"))
        .filter(|u| u.starts_with("https://") && u.len() <= 300);
    Ok(
        json!({"name": format!("npm:{name}"), "title": cut(&json!(name)), "about": cut(&v["description"]),
        "version": installs.unwrap_or_default(), "publisher": {"npm": cut(&json!(name))},
        "repository": repository, "ways": [w]}),
    )
}

/// **A PyPI package, from PyPI's own record** (Ponto step 10c4): its
/// version the newest release whose first wheel, not yanked, has been out
/// a week; its program named as the package is, as `uvx` runs it; and its
/// words.
fn pypi_package(get: &mut dyn fetch::Get, name: &str, now: u64) -> Result<Value> {
    Binary {
        tool: format!("pypi:{name}"),
        version: "1.0.0".into(),
    }
    .check()
    .with_context(|| format!("{name:?} isn't a PyPI package's name"))?;
    let mut u = reqwest::Url::parse("https://pypi.org/pypi/").expect("an address");
    u.path_segments_mut()
        .expect("an address with a path")
        .pop_if_empty()
        .push(name)
        .push("json");
    let v = fetch::json(get, u.as_str(), PACKAGE_MAX).map_err(|e| {
        if format!("{e:#}").contains("answered 404") {
            anyhow::anyhow!("PyPI has no package called {name}")
        } else {
            e.context("asking PyPI")
        }
    })?;
    let published: Vec<(String, u64)> = v["releases"]
        .as_object()
        .into_iter()
        .flatten()
        // **By its first wheel's upload**: uv takes wheels only, and holds
        // back each file by its own upload (10b4a).
        .filter(|(ver, _)| one_version(&format!("pypi:{name}"), ver))
        .filter_map(|(ver, files)| {
            let first = files
                .as_array()?
                .iter()
                .filter(|f| f["packagetype"] == "bdist_wheel" && f["yanked"] != true)
                .filter_map(|f| f["upload_time_iso_8601"].as_str().and_then(unix))
                .min()?;
            Some((ver.clone(), first))
        })
        .collect();
    let (installs, latest) = week_old(&published, now);
    let w = package_way(
        format!("pypi:{name}"),
        installs.clone(),
        latest,
        Some(name.to_string()),
    );
    Ok(
        json!({"name": format!("pypi:{name}"), "title": cut(&json!(name)), "about": cut(&v["info"]["summary"]),
        "version": installs.unwrap_or_default(), "publisher": {"pypi": cut(&json!(name))},
        "repository": null, "ways": [w]}),
    )
}

/// **An npm package's program, from npm's record of that version**: its
/// one program, or the one named as the package is, as `npx` runs it.
/// None, with the names it has said, when it has several.
fn npm_program(get: &mut dyn fetch::Get, name: &str, version: &str, w: &mut Value) -> Result<()> {
    let mut u = reqwest::Url::parse("https://registry.npmjs.org/").expect("an address");
    u.path_segments_mut()
        .expect("an address with a path")
        .pop_if_empty()
        .push(name)
        .push(version);
    let v = fetch::json(get, u.as_str(), NPM_MAX)?;
    bin_of(&v["bin"], name, w);
    Ok(())
}

/// **The program in a version's `bin`**, put in `w`: its one program, or
/// the one named as the package is, as `npx` runs it. Several, or none,
/// said instead.
fn bin_of(bin: &Value, name: &str, w: &mut Value) {
    let plain = name.rsplit('/').next().unwrap_or(name);
    let bins: Vec<String> = match bin {
        Value::String(_) => vec![plain.to_string()],
        Value::Object(m) => m.keys().cloned().collect(),
        _ => Vec::new(),
    };
    // **Names a program could have** (j2's N1 on #1498), as core takes one.
    let bins: Vec<String> = bins
        .into_iter()
        .filter(|b| {
            !b.is_empty()
                && b.len() <= 128
                && b != "."
                && b != ".."
                && !b.contains('/')
                && b.bytes().all(|c| c.is_ascii_graphic())
        })
        .collect();
    let program = match bins.as_slice() {
        [one] => Some(one.clone()),
        many => many.iter().find(|b| *b == plain).cloned(),
    };
    match program {
        Some(p) => w["program"] = json!(p),
        None => w["said"]
            .as_array_mut()
            .expect("a list")
            .push(json!(if bins.is_empty() {
                "npm's record of it names no program.".to_string()
            } else {
                format!("It has programs {}: say which it runs.", listed(&bins, 10))
            })),
    }
}

/// **What the registry has for `query`**: a search's servers, at most
/// [`SHOWN`]; or a name's, with its npm programs filled from npm, each
/// host asked on a grant of its own. An unknown name is said.
fn find(get: &mut dyn fetch::Get, query: &str) -> Result<Vec<Value>> {
    let q = query.trim();
    // **A package by its own registry's name** (Ponto step 10c4).
    if let Some(name) = q.strip_prefix("npm:") {
        return npm_package(get, name.trim(), vilago_core::now()).map(|s| vec![s]);
    }
    if let Some(name) = q.strip_prefix("pypi:") {
        return pypi_package(get, name.trim(), vilago_core::now()).map(|s| vec![s]);
    }
    let doc = fetch::json(get, &url_of(q), ANSWER_MAX).map_err(|e| {
        if is_name(q) && format!("{e:#}").contains("answered 404") {
            anyhow::anyhow!("the MCP registry has no server called {q}")
        } else {
            e.context("asking the MCP registry")
        }
    })?;
    if !is_name(q) {
        return Ok(doc["servers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(server)
            .take(SHOWN)
            .collect());
    }
    // **One that isn't active is said so** (j2's N3 on #1498).
    let status = doc["_meta"]["io.modelcontextprotocol.registry/official"]["status"]
        .as_str()
        .unwrap_or("active");
    if status != "active" {
        anyhow::bail!(
            "{q} is {} in the MCP registry, so it isn't offered",
            cut(&json!(status))
        );
    }
    let Some(mut s) = server(&doc) else {
        anyhow::bail!("{q} has no npm, PyPI or bundle package that runs over stdio, so it can't be installed here");
    };
    for w in s["ways"].as_array_mut().expect("a list") {
        if let Some(name) = w["tool"]
            .as_str()
            .and_then(|t| t.strip_prefix("npm:"))
            .map(str::to_string)
        {
            let version = w["version"].as_str().unwrap_or("").to_string();
            npm_program(get, &name, &version, w)
                .with_context(|| format!("asking npm for {name}'s program"))?;
        }
    }
    Ok(vec![s])
}

/// **`ponto.registry`, answered**: `ponto.registry_found`, with the servers
/// found, or what to say.
pub(crate) fn found_json(request: &str, query: &str, found: Result<Vec<Value>>) -> Value {
    match found {
        Ok(found) => {
            // **At most [`ANSWER_CAP`] of servers** (j2's N1 on #1498).
            let (mut servers, mut size) = (Vec::new(), 0);
            for s in &found {
                size += serde_json::to_vec(s).map_or(ANSWER_CAP, |b| b.len());
                if size > ANSWER_CAP {
                    break;
                }
                servers.push(s.clone());
            }
            let said = if found.is_empty() {
                format!(
                    "The MCP registry has no server named with {:?} that can be installed here.",
                    cut(&json!(query))
                )
            } else if servers.len() < found.len() {
                format!(
                    "{} more weren't shown, since their entries are too big.",
                    found.len() - servers.len()
                )
            } else {
                String::new()
            };
            json!({"v": 1, "kind": "ponto.registry_found", "request": request,
                "query": query, "ok": true, "said": said, "servers": servers})
        }
        Err(e) => json!({"v": 1, "kind": "ponto.registry_found", "request": request,
            "query": query, "ok": false, "said": format!("{e:#}."), "servers": []}),
    }
}

/// **`ponto.registry`, answered** (`person`'s Setup asking): through the
/// way out, off the runtime, each host on a grant named
/// `find.<person>.registry.<nonce>`.
pub(crate) async fn look_up(home: &Path, person: &HumanId, request: &str, query: &str) -> Value {
    let (h, who, q) = (home.to_path_buf(), person.clone(), query.to_string());
    let found = tokio::task::spawn_blocking(move || {
        let mut get = fetch::getter("find", &h, &who, "registry");
        find(&mut *get, &q)
    })
    .await
    .unwrap_or_else(|_| Err(anyhow::anyhow!("the look stopped before it ended")));
    println!("vilago: {} looked in the MCP registry", person.0);
    found_json(request, query, found)
}

#[cfg(test)]
mod tests;
