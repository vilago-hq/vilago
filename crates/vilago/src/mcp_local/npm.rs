//! **An npm package's MCP server, installed in a sandbox of its own** (Ponto
//! step 10b2; the design's "Installing a server", Yuki's answer to question
//! 16). The install is a process of its own, confined as a server is: it
//! writes only the server's new directory, and its one way out is a grant
//! of the way out's that reaches npm's registry and nothing else.
//!
//! **None of the package's code is meant to run** (`--ignore-scripts`, a
//! config of its own and nobody else's), and **the sandbox confines it if
//! any does** (j2's B3 on #1477): a dependency from git or a tarball's
//! address can't be fetched at all, and the lockfile is checked anyway, so
//! that every package in it came from the registry with its hash
//! ("PackageGate"). One that needs its install script is refused, saying
//! so: none ever runs here.
//!
//! **Its Node is mise's** (`core:node`), the newest LTS at its exact version,
//! in a mise of the servers' own under `<home>/mcp-runtimes`, which the
//! nightly update (#808) never moves. The connection records it, and the
//! server runs on it until it's updated (10b5). MEASURED in 10b1: mise's
//! Node behaves under the server's sandbox as the system's does.

use super::install::{read_written, rel, remove, UnderWay, LOCK_MAX, SMALL_MAX};
use super::{confinable, confined, install_dir};
use anyhow::{bail, Context as _, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use vilago_core::mise;
use vilago_core::ponto::{Binary, Runtime};
use vilago_core::HumanId;

/// **npm's registry**, the one host an install reaches.
pub(crate) const REGISTRY: &str = "registry.npmjs.org";
const REGISTRY_URL: &str = "https://registry.npmjs.org/";
/// **What's only for the install** in the server's directory: npm's cache,
/// its empty configs, its home and its temporary files. Removed after.
const SCRATCH: &str = ".npm-install";
/// Where the package and its tree go, in the server's own directory.
const TREE: &str = "npm";
/// **Node's line**: its newest LTS, pinned to an exact version as it's
/// installed.
const NODE: &str = "node@lts";

/// **Where local servers' runtimes are**: a mise of their own, beside the
/// shared one, which the nightly update never moves.
pub(super) fn runtimes(home: &Path) -> PathBuf {
    home.join("mcp-runtimes")
}

/// **Where `rt` is installed**, read-only to the servers that run on it.
pub(crate) fn runtime_dir(home: &Path, rt: &Runtime) -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = crate::mcp_local::stand_ins(home)
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
    {
        return dir.clone();
    }
    mise::Own::new(&runtimes(home))
        .data_dir()
        .join("installs")
        .join(&rt.tool)
        .join(&rt.version)
}

/// npm itself, in a Node's directory.
fn npm_cli(node: &Path) -> PathBuf {
    node.join("lib/node_modules/npm/bin/npm-cli.js")
}

/// One install of a runtime at a time: they share its mise.
pub(super) static RUNTIME_LOCK: Mutex<()> = Mutex::new(());

/// **The Node an npm server runs on**: mise's newest LTS, installed in the
/// servers' own mise if it isn't there yet, and its directory.
pub(super) fn node(home: &Path, mise: &Path) -> Result<(Runtime, PathBuf)> {
    #[cfg(test)]
    if crate::mcp_local::stand_ins(home)
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(home)
    {
        let rt = Runtime {
            tool: "node".into(),
            version: "0.0.0-test".into(),
        };
        let dir = runtime_dir(home, &rt);
        return Ok((rt, dir));
    }
    let _one = RUNTIME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = runtimes(home);
    std::fs::create_dir_all(&root).with_context(|| format!("making {}", root.display()))?;
    let own = mise::Own::new(&root);
    let version = own
        .latest(mise, NODE)
        .context("mise couldn't say which Node is the newest LTS")?;
    let rt = Runtime {
        tool: "node".into(),
        version,
    };
    rt.check()?;
    let dir = runtime_dir(home, &rt);
    ensure_whole(home, &dir, node_whole, || {
        mise::room_for(&root, mise::needs("node"))?;
        own.install(mise, "node", &rt.version)?;
        for s in mise::Own::SCRATCH {
            crate::cleanup_child::remove_beneath(home, &Path::new("mcp-runtimes").join(s))
                .with_context(|| format!("removing the runtime install's {s}"))?;
        }
        Ok(())
    })
    .with_context(|| format!("Node {}", rt.version))?;
    Ok((rt, dir))
}

/// Whether a Node's directory has Node and npm.
fn node_whole(dir: &Path) -> bool {
    dir.join("bin/node").is_file() && npm_cli(dir).is_file()
}

/// **`dir` holds a runtime whole, or it's installed there** (j2's N3 on
/// #1490): one half there, as an install cut off would leave it, is removed
/// first, through directory handles, so it's installed fresh rather than
/// taken for done.
pub(super) fn ensure_whole(
    home: &Path,
    dir: &Path,
    whole: fn(&Path) -> bool,
    install: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if whole(dir) {
        return Ok(());
    }
    if dir.exists() {
        let rel = dir
            .strip_prefix(home)
            .context("a runtime outside the home")?;
        crate::cleanup_child::remove_beneath(home, rel)
            .context("removing what a cut-off install left")?;
    }
    install()?;
    if !whole(dir) {
        bail!(
            "it was installed somewhere other than {}, or not whole",
            dir.display()
        );
    }
    Ok(())
}

/// **Installs npm package `b` as `person`'s connection `id`'s server**,
/// fresh, and says where `program` is in it, and what runs it. Whatever an
/// earlier install left there goes first. Nothing is left when it fails.
pub(crate) fn install(
    home: &Path,
    person: &HumanId,
    id: &str,
    b: &Binary,
    program: &str,
    mise: &Path,
    before: Option<&str>,
) -> Result<(String, Runtime)> {
    confinable(home)?;
    b.check()?;
    let name = b.npm().context("it isn't an npm package")?;
    if program.is_empty() || program == "." || program == ".." || program.contains('/') {
        bail!("{program:?} isn't a program's name");
    }
    let dir = install_dir(home, person, id);
    let _under_way = UnderWay::begin(&dir)?;
    remove(home, person, id).context("removing what an earlier install left")?;
    let scratch = dir.join(SCRATCH);
    for d in ["cache", "home", "tmp"] {
        std::fs::create_dir_all(scratch.join(d))
            .with_context(|| format!("making {}", dir.display()))?;
    }
    let installed = (|| -> Result<(String, Runtime)> {
        // Empty, so nobody's config is read: npm's user and global ones.
        for c in ["userconfig", "globalconfig"] {
            std::fs::write(scratch.join(c), b"")?;
        }
        mise::room_for(&dir, mise::needs("npm-package"))?;
        let (rt, node) = node(home, mise)?;
        run(home, person, id, &dir, &node, name, &b.version, before).map_err(|e| {
            // **Under a week old**, or not npm's at all: npm can't tell them
            // apart, holding back what's newer.
            let said = format!("{e:#}");
            if before.is_some()
                && (said.contains("ETARGET") || said.contains("No matching version"))
            {
                e.context(format!(
                    "npm's registry had no {name}@{} a week ago: a version under a week old \
                     waits a week, unless you say to install it now",
                    b.version
                ))
            } else {
                e
            }
        })?;
        let tree = dir.join(TREE);
        // **Read without trusting it** (j2's F1 on #1493), as every file an
        // install wrote is.
        let lock = read_written(&dir, &tree.join("package-lock.json"), LOCK_MAX)?
            .context("npm wrote no lockfile")?;
        checked(
            &serde_json::from_slice(&lock).context("its lockfile isn't JSON")?,
            &tree,
        )?;
        let got = installed_version(&dir, &tree, name)?;
        if got.trim_start_matches('v') != b.version.trim_start_matches('v') {
            bail!(
                "npm took {} to mean {got}: give {got}, its exact version, to install that",
                b.version
            );
        }
        let found = program_in(&dir, &tree, program, name)?;
        crate::cleanup_child::remove_beneath(home, &rel(person, id).join(SCRATCH))
            .context("removing the install's own files")?;
        Ok((found, rt))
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

/// **npm, confined** ([`confined::Step`]): its one way out a grant that
/// reaches the registry and nothing else.
#[allow(clippy::too_many_arguments)]
fn run(
    home: &Path,
    person: &HumanId,
    id: &str,
    dir: &Path,
    node: &Path,
    name: &str,
    version: &str,
    before: Option<&str>,
) -> Result<()> {
    let scratch = dir.join(SCRATCH);
    confined::Step {
        home,
        person,
        id,
        dir,
        scratch: &scratch,
        reads: vec![node.to_path_buf()],
        reach: vec![REGISTRY],
        what: "npm",
        doing: format!("install {name}@{version}"),
        says_why: |l| l.starts_with("npm error") || l.starts_with("npm ERR!"),
    }
    .run(|g| {
        let mut cmd = Command::new(node.join("bin/node"));
        cmd.arg(npm_cli(node))
            .arg("install")
            .arg("--prefix")
            .arg(dir.join(TREE))
            .args([
                "--ignore-scripts",
                "--no-audit",
                "--no-fund",
                "--no-update-notifier",
                "--omit=dev",
                "--save-exact",
                "--registry",
                REGISTRY_URL,
            ])
            .arg("--userconfig")
            .arg(scratch.join("userconfig"))
            .arg("--globalconfig")
            .arg(scratch.join("globalconfig"))
            .arg("--cache")
            .arg(scratch.join("cache"))
            .arg("--https-proxy")
            .arg(g.url())
            .arg("--proxy")
            .arg(g.url());
        // **Only what was published a week before** (10b4): the package and
        // every dependency.
        if let Some(b) = before {
            cmd.arg("--before").arg(b);
        }
        cmd.arg(format!("{name}@{version}"));
        cmd
    })
}

/// **Every package in the lockfile came from the registry, with its hash**
/// (the design's "PackageGate"), none is a link to elsewhere, and none that
/// was installed needs its install script. An optional one not installed
/// here, a package for another system, doesn't count.
pub(crate) fn checked(lock: &Value, tree: &Path) -> Result<()> {
    let all = lock["packages"]
        .as_object()
        .context("its lockfile lists no packages")?;
    for (at, p) in all {
        if at.is_empty() {
            continue;
        }
        let name = at.rsplit("node_modules/").next().unwrap_or(at);
        if p["link"] == true {
            bail!("{name} links to somewhere else, not a package from npm's registry");
        }
        let here = tree.join(at).join("package.json").is_file();
        if p["optional"] == true && !here {
            continue;
        }
        if p["hasInstallScript"] == true {
            bail!(
                "{name} needs its install script to run, and no package's script runs here, \
                 so it can't be installed"
            );
        }
        // **Bundled inside another**, whose own hash covers it.
        if p["inBundle"] == true {
            continue;
        }
        let resolved = p["resolved"].as_str().unwrap_or("");
        if !resolved.starts_with(REGISTRY_URL) {
            bail!(
                "{name} comes from {}, not npm's registry",
                if resolved.is_empty() {
                    "nowhere its lockfile names"
                } else {
                    resolved
                }
            );
        }
        if !p["integrity"]
            .as_str()
            .is_some_and(|i| i.starts_with("sha512-") || i.starts_with("sha1-"))
        {
            bail!("{name} has no hash in its lockfile");
        }
    }
    Ok(())
}

/// **The version of `name` installed**, as its own `package.json` says.
fn installed_version(dir: &Path, tree: &Path, name: &str) -> Result<String> {
    let p = tree.join("node_modules").join(name).join("package.json");
    let v: Value = serde_json::from_slice(
        &read_written(dir, &p, SMALL_MAX)?.with_context(|| format!("npm installed no {name}"))?,
    )
    .with_context(|| format!("{name}'s package.json isn't JSON"))?;
    v["version"]
        .as_str()
        .map(str::to_string)
        .with_context(|| format!("{name}'s package.json gives no version"))
}

/// **`program` among the package's own programs** (j2's N2 on #1490): its
/// `package.json`'s `bin`, never a dependency's that `.bin` also links. As
/// a path in `dir`, every link followed: a script inside the package, which
/// its runtime runs. A `bin` that's one path is named as npm names it, by
/// the package's name without its scope.
pub(crate) fn program_in(dir: &Path, tree: &Path, program: &str, name: &str) -> Result<String> {
    let root = dir
        .canonicalize()
        .with_context(|| format!("finding {}", dir.display()))?;
    let pkg = tree.join("node_modules").join(name);
    let v: Value = serde_json::from_slice(
        &read_written(dir, &pkg.join("package.json"), SMALL_MAX)?
            .with_context(|| format!("npm installed no {name}"))?,
    )
    .with_context(|| format!("{name}'s package.json isn't JSON"))?;
    let bins: Vec<(String, String)> = match &v["bin"] {
        Value::String(p) => vec![(
            name.rsplit('/').next().unwrap_or(name).to_string(),
            p.clone(),
        )],
        Value::Object(m) => m
            .iter()
            .filter_map(|(k, p)| p.as_str().map(|p| (k.clone(), p.to_string())))
            .collect(),
        _ => Vec::new(),
    };
    let Some((_, at)) = bins.iter().find(|(k, _)| k == program) else {
        let mut have: Vec<&str> = bins.iter().map(|(k, _)| k.as_str()).collect();
        have.sort_unstable();
        have.truncate(12);
        if have.is_empty() {
            bail!("{name} has no program to run");
        }
        bail!(
            "{name} has no program called {program}. It has {}",
            have.join(", ")
        );
    };
    let real = pkg
        .join(at)
        .canonicalize()
        .with_context(|| format!("{name}'s {program} isn't there"))?;
    let own = pkg
        .canonicalize()
        .with_context(|| format!("finding {name}"))?;
    if !real.starts_with(&own) {
        bail!("{program} leads out of {name}, so it isn't run");
    }
    let Ok(inside) = real.strip_prefix(&root) else {
        bail!("{program} leads out of its own directory, so it isn't run");
    };
    if !real.is_file() {
        bail!("{program} isn't a script its runtime can run");
    }
    inside
        .to_str()
        .map(str::to_string)
        .with_context(|| format!("{program}'s path isn't text"))
}

/// **A fake Node, doing what npm would**: it logs its arguments and its
/// environment in the install's directory, then installs the package it's
/// asked for with a `demo-mcp` program, at the version npm would take the
/// asked-for one to mean (`1` as `1.9.0`). `extra` is more of the
/// lockfile's packages; `fails` makes it fail as npm does.
#[cfg(test)]
pub(crate) fn fake_node(home: &Path, extra: &str, fails: bool) -> PathBuf {
    let node = home.join("fake-node");
    std::fs::create_dir_all(node.join("lib/node_modules/npm/bin")).unwrap();
    std::fs::create_dir_all(node.join("bin")).unwrap();
    std::fs::write(node.join("lib/node_modules/npm/bin/npm-cli.js"), b"").unwrap();
    let fail = if fails {
        "echo 'npm error code E404' >&2; echo 'npm error 404 Not Found - GET https://registry.npmjs.org/@x%2fdemo-mcp' >&2; exit 1"
    } else {
        ""
    };
    vilago_core::test_support::write_script(
        &node.join("bin/node"),
        &format!(
            "#!/bin/sh\n\
             shift\n\
             {{ echo \"args $*\"; env | sort; }} >> \"$PWD/npm-fake.log\"\n\
             if echo x > \"$PWD/../../../npm-outside\" 2>/dev/null; then echo outside=written; else echo outside=refused; fi >> \"$PWD/npm-fake.log\"\n\
             {fail}\n\
             prefix=''; last=''\n\
             while [ $# -gt 0 ]; do case \"$1\" in --prefix) prefix=\"$2\"; shift 2;; *) last=\"$1\"; shift;; esac; done\n\
             pkg=\"${{last%@*}}\"; ver=\"${{last##*@}}\"; [ \"$ver\" = 1 ] && ver=1.9.0\n\
             m=\"$prefix/node_modules/$pkg\"\n\
             mkdir -p \"$m/dist\" \"$prefix/node_modules/.bin\"\n\
             printf '{{\"name\":\"%s\",\"version\":\"%s\",\"bin\":{{\"demo-mcp\":\"dist/index.js\"}}}}' \"$pkg\" \"$ver\" > \"$m/package.json\"\n\
             printf '#!/usr/bin/env node\\n' > \"$m/dist/index.js\"\n\
             ln -sf \"../$pkg/dist/index.js\" \"$prefix/node_modules/.bin/demo-mcp\"\n\
             printf '{{\"lockfileVersion\":3,\"packages\":{{\"\":{{}},\"node_modules/%s\":{{\"version\":\"%s\",\"resolved\":\"https://registry.npmjs.org/%s/-/demo-mcp-%s.tgz\",\"integrity\":\"sha512-abc\"}}{extra}}}}}' \"$pkg\" \"$ver\" \"$pkg\" \"$ver\" > \"$prefix/package-lock.json\"\n",
        ),
    )
    .unwrap();
    node
}

#[cfg(test)]
mod tests;
