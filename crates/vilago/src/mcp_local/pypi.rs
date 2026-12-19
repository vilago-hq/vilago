//! **A PyPI package's MCP server, installed in a sandbox of its own** (Ponto
//! step 10b3; the design's "Installing a server", Yuki's answer to question
//! 16). As npm's is (10b2), each step is confined ([`confined::Step`]): it
//! writes only the server's new directory, and the one that downloads
//! reaches PyPI's index and its files' host and nothing else.
//!
//! **None of the package's code is meant to run:**
//! - uv installs **wheels only** (`--no-build`), so no `setup.py` runs;
//! - it reads **no config** (`--no-config`) and no `UV_*`, since its
//!   environment is cleared;
//! - it uses **PyPI's index alone**, its own cache, and **copies files**
//!   rather than linking them to that cache (j2's B4 on #1477);
//! - it never downloads a Python of its own.
//!
//! **Bytecode is compiled afterwards, inside the sandbox**, by the runtime's
//! own Python as `python -I -S -m compileall`. `-S` loads no `site`, so no
//! `.pth` line a wheel ships runs, as uv's `--compile-bytecode` would let it
//! (MEASURED by j2). Nothing of uv, and no Python of the environment, ever
//! runs on the server's directory outside a sandbox.
//!
//! **Then checked:** the version installed is the one asked for; nothing
//! came from a URL rather than the index (`direct_url.json`); and the
//! program is one of the package's own console scripts.
//!
//! **Its Python and uv are mise's**, in the servers' own mise under
//! `<home>/mcp-runtimes`, at exact versions: Python 3.13's newest, from
//! mise's prebuilt builds, which the connection records, and uv's newest.

use super::install::{self, read_written, rel, remove, UnderWay, SMALL_MAX};
use super::npm::{ensure_whole, runtime_dir, runtimes, RUNTIME_LOCK};
use super::{confinable, confined, install_dir};
use anyhow::{bail, Context as _, Result};
use std::path::{Path, PathBuf};
use std::process::Command;
use vilago_core::mise;
use vilago_core::ponto::{Binary, Runtime};
use vilago_core::HumanId;

/// **PyPI's index**, and the host its files are on: the two an install
/// reaches.
pub(crate) const INDEX: &str = "https://pypi.org/simple";
const HOSTS: [&str; 2] = ["pypi.org", "files.pythonhosted.org"];
/// **What's only for the install** in the server's directory: uv's cache,
/// its home and temporary files. Removed after.
const SCRATCH: &str = ".pypi-install";
/// The environment the package goes in, in the server's own directory.
pub(crate) const VENV: &str = "venv";
/// **Its lockfile** (10b4), in its own directory: every package's exact
/// version and its hashes, as uv resolved them, which the install then
/// takes and nothing else.
pub(crate) const LOCK: &str = "pypi.lock";
/// **Python's line**: 3.13, its newest, pinned to an exact version as it's
/// installed.
const PYTHON: &str = "python@3.13";

/// **The Python a PyPI server runs on, and the uv that installs it**: each
/// mise's newest in its line, installed in the servers' own mise if it
/// isn't there yet. The Python's directory, and uv's program.
fn python_and_uv(home: &Path, mise: &Path) -> Result<(Runtime, PathBuf, PathBuf)> {
    #[cfg(test)]
    if crate::mcp_local::stand_ins(home)
        .runtime
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(home)
    {
        let rt = Runtime {
            tool: "python".into(),
            version: "0.0.0-test".into(),
        };
        let dir = runtime_dir(home, &rt);
        let uv = dir.join("bin/uv");
        return Ok((rt, dir, uv));
    }
    let _one = RUNTIME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = runtimes(home);
    std::fs::create_dir_all(&root).with_context(|| format!("making {}", root.display()))?;
    let own = mise::Own::new(&root);
    let scratch_gone = || -> Result<()> {
        for s in mise::Own::SCRATCH {
            crate::cleanup_child::remove_beneath(home, &Path::new("mcp-runtimes").join(s))
                .with_context(|| format!("removing the runtime install's {s}"))?;
        }
        Ok(())
    };
    let version = own
        .latest(mise, PYTHON)
        .context("mise couldn't say which Python 3.13 is the newest")?;
    let rt = Runtime {
        tool: "python".into(),
        version,
    };
    rt.check()?;
    let dir = runtime_dir(home, &rt);
    ensure_whole(home, &dir, python_whole, || {
        mise::room_for(&root, mise::needs("python"))?;
        own.install(mise, "python", &rt.version)?;
        scratch_gone()
    })
    .with_context(|| format!("Python {}", rt.version))?;
    let uv_version = own
        .latest(mise, "uv")
        .context("mise couldn't say which uv is the newest")?;
    let found = |bins: Vec<PathBuf>| {
        bins.into_iter()
            .map(|b| b.join("uv"))
            .find(|u| u.is_file())
            .and_then(|u| u.canonicalize().ok())
    };
    let uv = match found(own.bin_paths(mise, "uv", &uv_version)) {
        Some(u) => u,
        None => {
            mise::room_for(&root, mise::needs("uv"))?;
            own.install(mise, "uv", &uv_version)?;
            scratch_gone()?;
            found(own.bin_paths(mise, "uv", &uv_version))
                .with_context(|| format!("mise installed uv {uv_version} without its program"))?
        }
    };
    if !uv.starts_with(&root) {
        bail!("uv {uv_version} isn't in the servers' own mise");
    }
    Ok((rt, dir, uv))
}

/// Whether a Python's directory has its interpreter and its library.
fn python_whole(dir: &Path) -> bool {
    dir.join("bin/python3").is_file() && dir.join("lib").is_dir()
}

/// **A name as PyPI compares it** (PEP 503): lower case, each run of `-`,
/// `_` and `.` one `-`.
pub(crate) fn normalized(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut sep = false;
    for c in name.chars() {
        if "-_.".contains(c) {
            sep = true;
            continue;
        }
        if sep && !out.is_empty() {
            out.push('-');
        }
        sep = false;
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// **Installs PyPI package `b` as `person`'s connection `id`'s server**,
/// fresh, and says where `program` is in it, and what runs it. Whatever an
/// earlier install left there goes first. Nothing is left when it fails.
#[allow(clippy::too_many_arguments)]
pub(crate) fn install(
    home: &Path,
    person: &HumanId,
    id: &str,
    b: &Binary,
    program: &str,
    mise: &Path,
    before: Option<&str>,
    now: bool,
) -> Result<(String, Runtime)> {
    confinable(home)?;
    b.check()?;
    let name = b.pypi().context("it isn't a PyPI package")?;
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
        mise::room_for(&dir, mise::needs("pypi-package"))?;
        let (rt, py, uv) = python_and_uv(home, mise)?;
        let uv_dir = uv.parent().context("uv has no folder")?.to_path_buf();
        let venv = dir.join(VENV);
        let step = |reach: Vec<&'static str>, what: &'static str, doing: String| confined::Step {
            home,
            person,
            id,
            dir: &dir,
            scratch: &scratch,
            reads: vec![py.clone(), uv_dir.clone()],
            reach,
            what,
            doing,
            says_why: |l| !l.trim().is_empty(),
        };
        // **Its environment**, on the runtime's Python, reaching nothing.
        step(vec![], "uv", "make its environment".into()).run(|_| {
            let mut cmd = Command::new(&uv);
            cmd.args([
                "venv",
                "--no-config",
                "--no-python-downloads",
                "--link-mode",
                "copy",
                "--python",
            ])
            .arg(py.join("bin/python3"))
            .arg(&venv);
            cmd
        })?;
        // **What it needs, resolved to a lockfile with every hash** (10b4):
        // wheels from PyPI alone, published a week before unless its person
        // said now.
        let wanted = scratch.join("requirements.in");
        std::fs::write(&wanted, format!("{name}=={}\n", b.version))?;
        let common = |cmd: &mut Command, g: &confined::Given| {
            cmd.args([
                "--no-config",
                "--no-python-downloads",
                "--no-build",
                "--index-url",
                INDEX,
                "--cache-dir",
            ])
            .arg(scratch.join("cache"))
            .arg("--cert")
            .arg(g.bundle())
            .arg("--python")
            .arg(venv.join("bin/python"));
            if let Some(b) = before {
                cmd.arg("--exclude-newer").arg(b);
            }
            // **Said now, the package alone is let through** (10b4): what
            // it needs still waits a week.
            if now {
                cmd.arg("--exclude-newer-package").arg(format!(
                    "{name}={}",
                    install::cooled_since(vilago_core::now() + install::COOLDOWN)
                ));
            }
        };
        step(
            HOSTS.to_vec(),
            "uv",
            format!("resolve {name}=={}", b.version),
        )
        .run(|g| {
            let mut cmd = Command::new(&uv);
            cmd.args(["pip", "compile"]);
            common(&mut cmd, g);
            cmd.args(["--generate-hashes", "--output-file"])
                .arg(dir.join(LOCK))
                .arg(&wanted);
            cmd
        })
        .map_err(|e| {
            // **Under a week old**, or not on PyPI at all: uv can't tell
            // them apart, holding back what's newer.
            if before.is_some() && format!("{e:#}").contains("No solution found") {
                e.context(format!(
                    "PyPI had no {name}=={} with dependencies a week old: a version under \
                         a week old waits a week, unless you say to install it now",
                    b.version
                ))
            } else {
                e
            }
        })?;
        // **Exactly what's locked**, each file checked against its hash.
        step(
            HOSTS.to_vec(),
            "uv",
            format!("install {name}=={}", b.version),
        )
        .run(|g| {
            let mut cmd = Command::new(&uv);
            cmd.args(["pip", "install"]);
            common(&mut cmd, g);
            cmd.args(["--link-mode", "copy", "--require-hashes", "--no-deps", "-r"])
                .arg(dir.join(LOCK));
            cmd
        })?;
        // **Its bytecode, by its runtime's Python with no `site`**, so no
        // `.pth` line runs, reaching nothing.
        step(vec![], "Python", "compile its bytecode".into()).run(|_| {
            let mut cmd = Command::new(py.join("bin/python3"));
            cmd.args(["-I", "-S", "-m", "compileall", "-q"])
                .arg(venv.join("lib"));
            cmd
        })?;
        let site = site_packages(&venv)?;
        let got = installed_version(&dir, &site, name)?;
        if got != b.version {
            bail!(
                "uv took {} to mean {got}: give {got}, its exact version, to install that",
                b.version
            );
        }
        from_the_index(&dir, &site)?;
        let found = program_in(&dir, &venv, &site, program, name)?;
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

/// **The environment's `site-packages`**: its one `lib/python3.*`'s.
fn site_packages(venv: &Path) -> Result<PathBuf> {
    let lib = venv.join("lib");
    let mut all: Vec<PathBuf> = std::fs::read_dir(&lib)
        .with_context(|| format!("uv made no {}", lib.display()))?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("python3"))
        .map(|e| e.path().join("site-packages"))
        .filter(|p| p.is_dir())
        .collect();
    match all.len() {
        1 => Ok(all.remove(0)),
        0 => bail!("its environment has no site-packages"),
        _ => bail!("its environment has more than one Python's site-packages"),
    }
}

/// **Each `.dist-info` installed**, and its `METADATA`'s name and version,
/// read without trusting it (j2's F1 on #1493): beneath `dir`, through no
/// link, at most [`SMALL_MAX`].
fn dists(dir: &Path, site: &Path) -> Result<Vec<(PathBuf, String, String)>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(site)
        .context("reading site-packages")?
        .flatten()
    {
        let p = e.path();
        if !p.extension().is_some_and(|x| x == "dist-info") {
            continue;
        }
        let Some(meta) = read_written(dir, &p.join("METADATA"), SMALL_MAX)? else {
            continue;
        };
        let meta = String::from_utf8_lossy(&meta);
        let field = |k: &str| {
            meta.lines()
                .take_while(|l| !l.is_empty())
                .find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()))
        };
        if let (Some(n), Some(v)) = (field("Name:"), field("Version:")) {
            out.push((p, n, v));
        }
    }
    Ok(out)
}

/// **The version of `name` installed**, as its own metadata says.
fn installed_version(dir: &Path, site: &Path, name: &str) -> Result<String> {
    dists(dir, site)?
        .into_iter()
        .find(|(_, n, _)| normalized(n) == normalized(name))
        .map(|(_, _, v)| v)
        .with_context(|| format!("uv installed no {name}"))
}

/// **Nothing installed came from a URL rather than the index**: a
/// `direct_url.json` says one did (PEP 610).
pub(crate) fn from_the_index(dir: &Path, site: &Path) -> Result<()> {
    for (p, n, _) in dists(dir, site)? {
        if let Some(d) = read_written(dir, &p.join("direct_url.json"), SMALL_MAX)? {
            let url = serde_json::from_slice::<serde_json::Value>(&d)
                .ok()
                .and_then(|v| v["url"].as_str().map(str::to_string))
                .unwrap_or_else(|| "a URL".into());
            bail!("{n} came from {url}, not PyPI's index");
        }
    }
    Ok(())
}

/// **`program` among the package's own console scripts**, as its
/// `entry_points.txt` gives them, never a dependency's that `bin` also
/// holds. As a path in `dir`: the script uv wrote, which its runtime runs.
pub(crate) fn program_in(
    dir: &Path,
    venv: &Path,
    site: &Path,
    program: &str,
    name: &str,
) -> Result<String> {
    let (p, _, _) = dists(dir, site)?
        .into_iter()
        .find(|(_, n, _)| normalized(n) == normalized(name))
        .with_context(|| format!("uv installed no {name}"))?;
    let text = |f: &str| -> Result<String> {
        Ok(read_written(dir, &p.join(f), SMALL_MAX)?
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default())
    };
    let entry = text("entry_points.txt")?;
    let mut scripts = Vec::new();
    let mut in_scripts = false;
    for l in entry.lines().map(str::trim) {
        if l.starts_with('[') {
            in_scripts = l == "[console_scripts]";
        } else if in_scripts {
            if let Some((k, _)) = l.split_once('=') {
                scripts.push(k.trim().to_string());
            }
        }
    }
    if !scripts.iter().any(|s| s == program) {
        scripts.sort();
        scripts.truncate(12);
        if scripts.is_empty() {
            bail!("{name} has no program to run");
        }
        bail!(
            "{name} has no program called {program}. It has {}",
            scripts.join(", ")
        );
    }
    let script = venv.join("bin").join(program);
    // **The script its own wheel says it wrote** (j2's note on #1492): its
    // RECORD lists it with its hash, so a dependency's of the same name
    // can't stand in.
    let record = text("RECORD")?;
    let listed = record.lines().find_map(|l| {
        let mut f = l.split(',');
        let (at, hash) = (f.next()?, f.next()?);
        (lexical(&site.join(at)) == lexical(&script)).then(|| hash.to_string())
    });
    let Some(hash) = listed else {
        bail!("{name}'s RECORD doesn't list its {program}, so it isn't run");
    };
    // **A regular file in its own directory, through no link**, read to
    // its bound: never `/dev/zero` behind a link (j2's F1 on #1493).
    let bytes = read_written(dir, &script, SMALL_MAX)?
        .with_context(|| format!("{name}'s {program} isn't there"))?;
    if hash != record_hash(&bytes) {
        bail!("{program} isn't the one {name} installed, so it isn't run");
    }
    let real = script
        .canonicalize()
        .with_context(|| format!("{name}'s {program} isn't there"))?;
    let root = dir.canonicalize().context("finding its directory")?;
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

/// **`p` with every `.` and `..` taken away**, never asking the disk.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// **A file's hash as a wheel's RECORD gives it** (PEP 376): `sha256=`, then
/// URL-safe base64 with no padding.
pub(crate) fn record_hash(bytes: &[u8]) -> String {
    use base64::Engine as _;
    use sha2::Digest as _;
    format!(
        "sha256={}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(bytes))
    )
}

/// **The console script the fake writes**: its bytes fixed, so its RECORD
/// line can give its hash.
#[cfg(test)]
pub(crate) const FAKE_SCRIPT: &str = "#!/usr/bin/python3\nfrom demo_mcp import main\nmain()\n";

/// **A fake uv and Python, doing what they would**: in one folder's `bin`.
/// uv logs its arguments and its environment in the install's directory.
/// `venv` makes an environment. `pip compile` locks the package asked for,
/// at the version uv would take the asked-for one to mean (`1` as `1.9.0`),
/// or fails as uv does when `fails`. `pip install -r` installs what's
/// locked: a `demo-mcp` console script its RECORD lists with its hash, and
/// a `helper` one of a dependency's. `extra` is shell run after, in the
/// package's `.dist-info`, with `$v` its environment. The Python logs that
/// it compiled.
#[cfg(test)]
pub(crate) fn fake_python(home: &Path, extra: &str, fails: bool) -> PathBuf {
    let rt = home.join("fake-python");
    std::fs::create_dir_all(rt.join("bin")).unwrap();
    std::fs::create_dir_all(rt.join("lib")).unwrap();
    let fail = if fails {
        "echo '  x No solution found when resolving dependencies:' >&2; echo '  `-> Because demo-mcp==1.2.3 was not found in the package registry' >&2; exit 1"
    } else {
        ""
    };
    let record = format!(
        "../../../bin/demo-mcp,{},{}",
        record_hash(FAKE_SCRIPT.as_bytes()),
        FAKE_SCRIPT.len()
    );
    let script = FAKE_SCRIPT.replace('\n', "\\n");
    vilago_core::test_support::write_script(
        &rt.join("bin/uv"),
        &format!(
            "#!/bin/sh\n\
             {{ echo \"args $*\"; env | sort; }} >> \"$PWD/uv-fake.log\"\n\
             if echo x > \"$PWD/../../../uv-outside\" 2>/dev/null; then echo outside=written; else echo outside=refused; fi >> \"$PWD/uv-fake.log\"\n\
             here=$(dirname \"$0\")\n\
             py=''; out=''; req=''; last=''; sub=\"$2\"\n\
             for a in \"$@\"; do case \"$prev\" in --python) py=\"$a\";; --output-file) out=\"$a\";; -r) req=\"$a\";; esac; prev=\"$a\"; last=\"$a\"; done\n\
             case \"$1 $sub\" in\n\
             venv*) mkdir -p \"$last/bin\" \"$last/lib/python3.13/site-packages\"; ln -sf \"$here/python3\" \"$last/bin/python\" ;;\n\
             'pip compile') {fail}\n\
             \x20 want=$(head -n1 \"$last\"); pkg=\"${{want%%==*}}\"; ver=\"${{want##*==}}\"; [ \"$ver\" = 1 ] && ver=1.9.0\n\
             \x20 printf '%s==%s \\\\\\n    --hash=sha256:abc\\n' \"$pkg\" \"$ver\" > \"$out\" ;;\n\
             'pip install')\n\
             \x20 want=$(head -n1 \"$req\" | cut -d' ' -f1); pkg=\"${{want%%==*}}\"; ver=\"${{want##*==}}\"\n\
             \x20 v=$(dirname \"$(dirname \"$py\")\"); s=\"$v/lib/python3.13/site-packages\"; d=\"$s/demo_mcp-$ver.dist-info\"\n\
             \x20 mkdir -p \"$d\" \"$s/helper-1.0.dist-info\"\n\
             \x20 printf 'Metadata-Version: 2.1\\nName: %s\\nVersion: %s\\n\\nA demo.\\n' \"$pkg\" \"$ver\" > \"$d/METADATA\"\n\
             \x20 printf '[console_scripts]\\ndemo-mcp = demo_mcp:main\\n' > \"$d/entry_points.txt\"\n\
             \x20 printf '%s\\n' '{record}' > \"$d/RECORD\"\n\
             \x20 printf 'Metadata-Version: 2.1\\nName: helper\\nVersion: 1.0\\n' > \"$s/helper-1.0.dist-info/METADATA\"\n\
             \x20 printf '[console_scripts]\\nhelper = helper:main\\n' > \"$s/helper-1.0.dist-info/entry_points.txt\"\n\
             \x20 printf '{script}' > \"$v/bin/demo-mcp\"; cp \"$v/bin/demo-mcp\" \"$v/bin/helper\"\n\
             \x20 (cd \"$d\" && {extra}) ;;\n\
             esac\n",
        ),
    )
    .unwrap();
    vilago_core::test_support::write_script(
        &rt.join("bin/python3"),
        "#!/bin/sh\necho \"python $*\" >> \"$PWD/uv-fake.log\"\n",
    )
    .unwrap();
    rt
}

#[cfg(test)]
mod tests;
