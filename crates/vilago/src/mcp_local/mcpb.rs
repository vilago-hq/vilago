//! **An MCPB bundle's MCP server** (Ponto step 10b4b; the design's
//! "Installing a server"): a zip its maker built with the server and
//! everything it needs, and a `manifest.json` saying how it starts.
//!
//! **Fetched by the harness, checked by its hash, unpacked confined.** The
//! harness fetches it through the way out, each hop on a grant of its own
//! that reaches that one host, reading, with no key, and checks it against
//! the SHA-256 its registry entry gives (`fileSha256`) before anything reads
//! it. Then `vilago mcpb-unpack` unpacks it, a process of its own in the
//! install's sandbox, which reaches nothing and writes only the server's
//! new directory. It refuses links and any path out of the bundle
//! (`vilago_core::unzip`). Nothing of the bundle runs while it's installed.
//!
//! **Its manifest says what runs**, read as every file an install wrote is
//! (`install::read_written`): a Node script run by the servers' own Node, or
//! the bundle's own program. Python bundles aren't run yet, nor one for
//! another system. What the person gives fills its `user_config`, and the
//! connection keeps the command and values as the harness read them, which
//! its page shows.

use super::install::{file_written, read_written, rel, remove, UnderWay, SMALL_MAX};
use super::{confinable, confined, data_rel, fetch, install_dir, npm};
use anyhow::{anyhow, bail, Context as _, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::process::Command;
use vilago_core::ponto::{Binary, Runtime, KEY_HERE};
use vilago_core::unzip;
use vilago_core::HumanId;

/// Where the bundle is unpacked, in the server's own directory: its
/// `${__dirname}`.
pub(crate) const TREE: &str = "mcpb";
/// **What's only for the install**: the bundle as fetched, and the
/// unpacker's home and temporary files. Removed after.
const SCRATCH: &str = ".mcpb-install";
const BUNDLE: &str = "bundle.mcpb";
/// **The most a bundle may be.** MEASURED 2026-11-08: of 70 bundles from
/// the registry, the biggest was 76 MB, 177 MB unpacked; half were under
/// 3 MB.
pub(crate) const BUNDLE_MAX: u64 = 256 << 20;
/// How the unpacker starts what it says: the lines that say why it failed.
pub(crate) const SAID: &str = "vilago mcpb-unpack: ";
/// The manifest versions it reads (MCPB's `manifest_version`, DXT's
/// `dxt_version` before it).
const VERSIONS: [&str; 4] = ["0.1", "0.2", "0.3", "0.4"];

/// **A bundle's server, as installed**: its command in its own directory,
/// the values it's given, and the Node that runs it, or none for a program.
#[derive(Debug)]
pub(crate) struct Bundled {
    pub(crate) command: Vec<String>,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) runtime: Option<Runtime>,
}

/// **Installs bundle `b` as `person`'s connection `id`'s server**, fresh,
/// with `given` the values its person gave: those its manifest's
/// `user_config` names fill it, and the rest are values of its own.
/// Whatever an earlier install left there goes first. Nothing is left when
/// it fails.
pub(crate) fn install(
    home: &Path,
    person: &HumanId,
    id: &str,
    b: &Binary,
    given: &BTreeMap<String, String>,
    mise: &Path,
) -> Result<Bundled> {
    confinable(home)?;
    b.check()?;
    let url = b.mcpb().context("it isn't an MCPB bundle")?;
    let dir = install_dir(home, person, id);
    let _under_way = UnderWay::begin(&dir)?;
    remove(home, person, id).context("removing what an earlier install left")?;
    let scratch = dir.join(SCRATCH);
    for d in ["home", "tmp"] {
        std::fs::create_dir_all(scratch.join(d))
            .with_context(|| format!("making {}", dir.display()))?;
    }
    let installed = (|| -> Result<Bundled> {
        vilago_core::mise::room_for(&dir, vilago_core::mise::needs("mcpb"))?;
        fetch::fetched(
            &mut *fetch::getter("install", home, person, id),
            url,
            &b.version,
            &scratch.join(BUNDLE),
            BUNDLE_MAX,
        )?;
        unpacked(home, person, id, &dir, url)?;
        let manifest = read_written(&dir, &dir.join(TREE).join("manifest.json"), SMALL_MAX)?
            .context("its bundle has no manifest.json")?;
        let m: Value =
            serde_json::from_slice(&manifest).context("its bundle's manifest.json isn't JSON")?;
        // `${HOME}` is its data directory, its `HOME` as it runs.
        let r = runs(&m, given, &home.join(data_rel(person, id)))?;
        let found = file_written(&dir, &dir.join(&r.program))?;
        let runtime = if r.node {
            if found.is_none() {
                bail!(
                    "its manifest's script, {}, isn't a file in its bundle",
                    r.program
                );
            }
            let (rt, _) = npm::node(home, mise)?;
            if let Some(range) = &r.needs {
                if node_fits(&rt.version, range) == Some(false) {
                    bail!(
                        "it needs Node {range:?}, and the Node local servers run on is {}",
                        rt.version
                    );
                }
            }
            Some(rt)
        } else {
            if found != Some(true) {
                bail!(
                    "its manifest's program, {}, isn't one in its bundle that runs",
                    r.program
                );
            }
            None
        };
        crate::cleanup_child::remove_beneath(home, &rel(person, id).join(SCRATCH))
            .context("removing the install's own files")?;
        Ok(Bundled {
            command: std::iter::once(r.program).chain(r.args).collect(),
            env: r.env,
            runtime,
        })
    })();
    if installed.is_err() {
        if let Err(e) = remove(home, person, id) {
            println!(
                "vilago: mcp: {}'s {id}: a failed install wasn't all removed: {e}",
                person.0
            );
        }
    }
    installed
}

// ---------------------------------------------------------------------------
// Unpacked
// ---------------------------------------------------------------------------

/// **`vilago mcpb-unpack`, confined** ([`confined::Step`]): reaching
/// nothing, writing only the server's new directory, reading only itself
/// besides `/usr`.
fn unpacked(home: &Path, person: &HumanId, id: &str, dir: &Path, url: &str) -> Result<()> {
    let exe = std::env::current_exe().context("finding the harness's own program")?;
    let name = url.rsplit('/').next().unwrap_or(BUNDLE).to_string();
    confined::Step {
        home,
        person,
        id,
        dir,
        scratch: &dir.join(SCRATCH),
        reads: vec![exe.clone()],
        reach: vec![],
        what: "vilago",
        doing: format!("unpack {name}"),
        says_why: |l| l.starts_with(SAID),
    }
    .run(|_| {
        let mut cmd = Command::new(&exe);
        #[cfg(test)]
        cmd.args([
            "--exact",
            "mcp_local::mcpb::tests::unpack_child",
            "--nocapture",
            "--test-threads=1",
            tests::CHILD,
        ]);
        #[cfg(not(test))]
        cmd.arg("mcpb-unpack");
        cmd
    })
}

/// **`vilago mcpb-unpack`**, in its sandbox, in the server's new directory:
/// the bundle there unpacked into [`TREE`]. The status is whether it was.
pub(crate) fn unpack_main() -> i32 {
    match unpack(&Path::new(SCRATCH).join(BUNDLE), Path::new(TREE)) {
        Ok(n) => {
            println!("{SAID}{n} entries unpacked");
            0
        }
        Err(e) => {
            eprintln!("{SAID}{e:#}");
            1
        }
    }
}

/// **`bundle` unpacked into `to`**, a folder it makes, every entry checked
/// before anything is written (`unzip::entries`), each file made new.
fn unpack(bundle: &Path, to: &Path) -> Result<usize> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let f = std::fs::File::open(bundle).context("opening the bundle")?;
    let all = unzip::entries(&f)?;
    std::fs::create_dir(to).with_context(|| format!("making {}", to.display()))?;
    for e in &all {
        let at = to.join(&e.path);
        match e.kind {
            unzip::Kind::Folder => std::fs::create_dir_all(&at)?,
            unzip::Kind::File { runs } => {
                if let Some(p) = at.parent() {
                    std::fs::create_dir_all(p)?;
                }
                let data = unzip::read(&f, e)?;
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(if runs { 0o755 } else { 0o644 })
                    .open(&at)
                    .with_context(|| format!("writing {}", e.path.display()))?
                    .write_all(&data)?;
            }
        }
    }
    Ok(all.len())
}

// ---------------------------------------------------------------------------
// Its manifest
// ---------------------------------------------------------------------------

/// **What a bundle's manifest says runs**, as the harness gives it.
#[derive(Debug, PartialEq)]
pub(crate) struct Runs {
    /// Node runs `program`; or it runs itself.
    pub(crate) node: bool,
    /// Its program, or Node's script: a path in the server's directory.
    pub(crate) program: String,
    pub(crate) args: Vec<String>,
    pub(crate) env: BTreeMap<String, String>,
    /// The Node it says it needs, such as `>=18.0.0`.
    pub(crate) needs: Option<String>,
}

/// A name a value of the person's can have, as the form takes one.
fn nameable(k: &str) -> bool {
    k.len() <= 128
        && k.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// **Its `user_config`, filled**: each value the person gave, or its
/// default; `None` for one that's optional and nobody gave. A folder or a
/// file on this machine is never given: its server can't reach one.
fn filled(m: &Value, given: &BTreeMap<String, String>) -> Result<BTreeMap<String, Option<String>>> {
    let config = match &m["user_config"] {
        Value::Null => serde_json::Map::new(),
        Value::Object(o) => o.clone(),
        _ => bail!("its manifest's user_config isn't one the harness reads"),
    };
    let mut out = BTreeMap::new();
    for (k, def) in &config {
        let kind = def["type"].as_str().unwrap_or("string");
        let required = def["required"].as_bool().unwrap_or(false);
        let mine = given.get(k).cloned();
        if !nameable(k) && required {
            bail!("its bundle asks for a value by a name the harness can't give: {k:?}");
        }
        let default = match &def["default"] {
            Value::String(s) if !s.contains("${") => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        };
        let v = if matches!(kind, "directory" | "file") {
            if mine.is_some() || required {
                bail!(
                    "its bundle asks for {k}, a {kind} on this machine, which its server can't \
                     reach: it reads only its own folder, and writes only its data"
                );
            }
            None
        } else {
            match mine.or(default) {
                Some(v) => {
                    let fits = match kind {
                        "number" => v.parse::<f64>().is_ok_and(f64::is_finite),
                        "boolean" => v == "true" || v == "false",
                        _ => true,
                    };
                    if !fits {
                        bail!("its bundle's {k} is a {kind}, and {v:?} isn't one");
                    }
                    Some(v)
                }
                None if required => {
                    let title = def["title"].as_str().unwrap_or("").chars().take(80);
                    let title: String = title.filter(|c| !c.is_control()).collect();
                    bail!(
                        "its bundle asks for {k}{}: give it as {k}=… in what it's given",
                        if title.is_empty() {
                            String::new()
                        } else {
                            format!(" ({title})")
                        }
                    );
                }
                None => None,
            }
        };
        out.insert(k.clone(), v);
    }
    Ok(out)
}

/// **One of its manifest's strings, its variables given**: `${HOME}` is
/// its data directory, `${/}` a slash, and `${user_config.<name>}` the
/// value filled. `None` when it's only a value nobody gave.
fn given_in(
    s: &str,
    vals: &BTreeMap<String, Option<String>>,
    data: &Path,
) -> Result<Option<String>> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let j = after
            .find('}')
            .with_context(|| format!("{s:?} has a ${{ with no }}"))?;
        let var = &after[..j];
        match var {
            "HOME" => out.push_str(&data.display().to_string()),
            "/" | "pathSeparator" => out.push('/'),
            "__dirname" => bail!(
                "{s:?} names its bundle's own folder, which the harness gives only as its \
                 program's path"
            ),
            _ => match var.strip_prefix("user_config.").map(|k| (k, vals.get(k))) {
                Some((_, Some(Some(v)))) => out.push_str(v),
                Some((_, Some(None))) if s == format!("${{{var}}}") => return Ok(None),
                Some((_, Some(None))) => {}
                Some((k, None)) => bail!("{s:?} names {k:?}, which its user_config doesn't"),
                None => bail!("{s:?} names ${{{var}}}, which the harness doesn't give"),
            },
        }
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    Ok(Some(out))
}

/// **A path in the bundle**, as `${__dirname}/<path>` names one: a path in
/// the server's directory, down from [`TREE`].
fn in_bundle(s: &str) -> Option<String> {
    let rel = s.strip_prefix("${__dirname}/")?;
    let fine = !rel.contains("${")
        && !rel.contains('\\')
        && rel
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.chars().any(char::is_control));
    fine.then(|| format!("{TREE}/{rel}"))
}

/// **What runs, from its manifest**, with `given` the values the person
/// gave and `data` its data directory.
pub(crate) fn runs(m: &Value, given: &BTreeMap<String, String>, data: &Path) -> Result<Runs> {
    let version = m["manifest_version"]
        .as_str()
        .or(m["dxt_version"].as_str())
        .context("its manifest names no manifest_version")?;
    if !VERSIONS.contains(&version) {
        bail!("its manifest is version {version:?}, which the harness doesn't read yet");
    }
    if let Some(p) = m["compatibility"]["platforms"].as_array() {
        if !p.iter().any(|p| *p == "linux") {
            let mut names: Vec<&str> = p
                .iter()
                .filter_map(Value::as_str)
                .map(|p| match p {
                    "darwin" => "macOS",
                    "win32" => "Windows",
                    _ => "another system",
                })
                .collect();
            names.dedup();
            bail!("its bundle is for {} only, not Linux", names.join(" and "));
        }
    }
    let server = &m["server"];
    let mut config = server["mcp_config"]
        .as_object()
        .cloned()
        .context("its manifest has no mcp_config")?;
    // **Linux's own**, where it gives one.
    if let Some(o) = config
        .get("platform_overrides")
        .and_then(|p| p.get("linux"))
        .and_then(Value::as_object)
        .cloned()
    {
        for (k, v) in o {
            if ["command", "args", "env"].contains(&k.as_str()) {
                config.insert(k, v);
            }
        }
    }
    let unread = || anyhow!("its manifest's mcp_config isn't one the harness reads");
    let command = config
        .get("command")
        .and_then(Value::as_str)
        .context("its mcp_config names no command")?;
    let args: Vec<&str> = match config.get("args") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a
            .iter()
            .map(|a| a.as_str().ok_or_else(unread))
            .collect::<Result<_>>()?,
        _ => return Err(unread()),
    };
    let env: Vec<(&String, &str)> = match config.get("env") {
        None | Some(Value::Null) => vec![],
        Some(Value::Object(o)) => o
            .iter()
            .map(|(k, v)| v.as_str().map(|v| (k, v)).ok_or_else(unread))
            .collect::<Result<_>>()?,
        _ => return Err(unread()),
    };
    let vals = filled(m, given)?;
    let (node, program, rest) = match server["type"].as_str().unwrap_or("") {
        "node" => {
            if command != "node" {
                bail!("its Node server starts as {command:?}, not as node");
            }
            let (first, rest) = args
                .split_first()
                .context("its Node server names no script")?;
            let script = in_bundle(first).with_context(|| {
                format!(
                    "its Node server's first argument, {first:?}, isn't its script in the bundle, \
                     as ${{__dirname}}/<path>"
                )
            })?;
            (true, script, rest)
        }
        "binary" => {
            let program = in_bundle(command)
                .with_context(|| format!("its program, {command:?}, isn't one in its bundle"))?;
            (false, program, &args[..])
        }
        "python" | "uv" => bail!(
            "it's a Python bundle, which the harness doesn't run yet: its PyPI package, if it \
             has one, installs as pypi:<its name>"
        ),
        t => bail!("its server's type is {t:?}, which the harness doesn't run"),
    };
    let mut out_args = Vec::new();
    for a in rest {
        if let Some(a) = given_in(a, &vals, data)? {
            out_args.push(a);
        }
    }
    let mut out_env = BTreeMap::new();
    for (k, v) in env {
        if let Some(v) = given_in(v, &vals, data)? {
            out_env.insert(k.clone(), v);
        }
    }
    // **The person's own values beside**, which its user_config doesn't name.
    for (k, v) in given {
        if !vals.contains_key(k) {
            out_env.insert(k.clone(), v.clone());
        }
    }
    // **Its key where the person put it**: in a value its manifest uses.
    let keyed = |v: &String| v.contains(KEY_HERE);
    if given.values().any(keyed) && !out_args.iter().chain(out_env.values()).any(keyed) {
        let secret: Vec<&str> = m["user_config"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, d)| d["sensitive"].as_bool() == Some(true) && nameable(k))
            .map(|(k, _)| k.as_str())
            .collect();
        bail!(
            "its manifest uses none of the values its key was put in{}",
            secret
                .first()
                .map(|k| format!(": give it as {k}={KEY_HERE}"))
                .unwrap_or_default()
        );
    }
    Ok(Runs {
        node,
        program,
        args: out_args,
        env: out_env,
        needs: node
            .then(|| {
                m["compatibility"]["runtimes"]["node"]
                    .as_str()
                    .map(str::to_string)
            })
            .flatten(),
    })
}

/// **Whether Node `have` is in `range`**, as npm's ranges say one: `>=`,
/// `>`, `<`, `<=`, `=`, `^` and `~`, a version by itself, a space between
/// two that both hold, and `||` between two of which one does. `None` for
/// one it can't read, which isn't held to.
pub(crate) fn node_fits(have: &str, range: &str) -> Option<bool> {
    let num = |s: &str| -> Option<Vec<u64>> {
        let parts: Vec<u64> = s
            .trim_start_matches('v')
            .split('.')
            .map(|p| p.parse().ok())
            .collect::<Option<_>>()?;
        (1..=3).contains(&parts.len()).then_some(parts)
    };
    let mut have = num(have)?;
    have.resize(3, 0);
    const OPS: [&str; 7] = [">=", "<=", ">", "<", "=", "^", "~"];
    let mut any = false;
    for alt in range.split("||") {
        let mut toks: Vec<String> = Vec::new();
        for t in alt.split_whitespace() {
            match toks.last_mut() {
                Some(last) if OPS.contains(&last.as_str()) => last.push_str(t),
                _ => toks.push(t.to_string()),
            }
        }
        if toks.is_empty() {
            return None;
        }
        let mut all = true;
        for t in &toks {
            let (op, v) = OPS
                .iter()
                .find_map(|op| t.strip_prefix(op).map(|v| (*op, v)))
                .unwrap_or(("=", t.as_str()));
            let want = num(v)?;
            // **Only the parts it names**: `<27` is below 27.0.0, `18` any 18.
            let mine = &have[..want.len()];
            all &= match op {
                ">=" => mine >= &want[..],
                "<=" => mine <= &want[..],
                ">" => mine > &want[..],
                "<" => mine < &want[..],
                "^" => mine >= &want[..] && have[0] == want[0],
                "~" => mine >= &want[..] && have[..want.len().min(2)] == want[..want.len().min(2)],
                _ => mine == &want[..],
            };
        }
        any |= all;
    }
    Some(any)
}

#[cfg(test)]
mod tests;
