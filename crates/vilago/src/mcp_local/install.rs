//! **A local MCP server's program, installed in its own directory** (Ponto
//! step 10a3; j2's R2 on #1477): `<home>/mcp-servers/<person>/<connection>/`,
//! at its exact version, from one of the backends `install_tool` allows.
//! Those fetch a built release and run nothing of it while installing.
//!
//! **Never the shared tools' directory.** The nightly update (#808) moves
//! everything `install_tool` installed to its latest. A server stays at the
//! version its person chose (question 17), so mise is run with a directory
//! of its own ([`mise::Own`]), which the update never reaches. Nothing else
//! of the shared mise is read: its config, its cache and its installs.
//!
//! **What's kept is the program's path in that directory**, with every
//! link followed. It must stay in the directory, run, and be at the version
//! asked for: mise takes `1` to mean the newest `1.x`, so a version it took
//! to mean another is refused, saying which. The harness always starts the
//! server from that path, and never asks mise again.
//!
//! **What's only for the install is removed after it** ([`mise::Own::SCRATCH`]),
//! and so is the whole directory when the install fails, or on Disconnect:
//! through directory handles, as a folder written by somebody else is.

use super::install_dir;
use anyhow::{bail, Context as _, Result};
use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use vilago_core::mise;
use vilago_core::ponto::Binary;
use vilago_core::HumanId;

/// Its directory, below the home.
pub(super) fn rel(person: &HumanId, id: &str) -> PathBuf {
    Path::new("mcp-servers").join(&person.0).join(id)
}

/// **The installs under way**, by directory: a second one into the same
/// directory is refused, never run beside the first.
static UNDER_WAY: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

/// One install's place in [`UNDER_WAY`], given up when it ends.
pub(super) struct UnderWay(PathBuf);

impl UnderWay {
    pub(super) fn begin(dir: &Path) -> Result<UnderWay> {
        let mut all = UNDER_WAY.lock().unwrap_or_else(|e| e.into_inner());
        if !all.insert(dir.to_path_buf()) {
            bail!("it's being installed already: try again once that's done");
        }
        Ok(UnderWay(dir.to_path_buf()))
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        UNDER_WAY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

/// **Installs `b` as `person`'s connection `id`'s server**, fresh, and says
/// where `program` is in it: the path to keep as its command's first.
/// Whatever an earlier install left there goes first. Nothing is left when
/// it fails.
pub(crate) fn install(
    home: &Path,
    person: &HumanId,
    id: &str,
    b: &Binary,
    program: &str,
    mise: &Path,
) -> Result<String> {
    b.check()?;
    // **A name, never a path**: it's looked for in what was installed.
    if program.is_empty() || program == "." || program == ".." || program.contains('/') {
        bail!("{program:?} isn't a program's name");
    }
    let dir = install_dir(home, person, id);
    let _under_way = UnderWay::begin(&dir)?;
    remove(home, person, id).context("removing what an earlier install left")?;
    std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
    let installed = (|| -> Result<String> {
        mise::room_for(&dir, mise::needs(&b.tool))?;
        let own = mise::Own::new(&dir);
        let backend = own.backend_of(mise, &b.tool)?;
        mise::installable(&backend).map_err(anyhow::Error::msg)?;
        own.install(mise, &b.tool, &b.version)?;
        let found = find(&dir, &own.bin_paths(mise, &b.tool, &b.version), program, b)?;
        for s in mise::Own::SCRATCH {
            crate::cleanup_child::remove_beneath(home, &rel(person, id).join(s))
                .with_context(|| format!("removing the install's {s}"))?;
        }
        Ok(found)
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

/// **How long a dependency must have been out** (Ponto step 10b4; j2's N1
/// on #1477, with question 17): a week. The chalk and debug compromise
/// reached people through dependencies resolved on the day.
pub(crate) const COOLDOWN: u64 = 7 * 24 * 3600;

/// **The newest a dependency may be published**, a week before `now`
/// (Unix seconds), as RFC 3339: npm's `--before`, uv's `--exclude-newer`.
pub(crate) fn cooled_since(now: u64) -> String {
    chrono::DateTime::from_timestamp(now.saturating_sub(COOLDOWN) as i64, 0)
        .map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}

/// The most entries a tree hashed may have.
const TREE_MAX: usize = 500_000;

/// **A hash of the tree in `dir`** (Ponto step 10b4), kept so a change to
/// it can be told: every entry below it, in order, by its path, its kind,
/// and a file's contents or a link's target, never followed. SHA-256, in
/// hex. Not when anything changed, which a copy keeps or loses.
pub(crate) fn tree_hash(dir: &Path) -> Result<String> {
    use sha2::{Digest as _, Sha256};
    use std::io::Read as _;
    let mut all: Vec<PathBuf> = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        for e in std::fs::read_dir(dir.join(&rel))
            .with_context(|| format!("reading {}", rel.display()))?
        {
            let r = rel.join(e?.file_name());
            if std::fs::symlink_metadata(dir.join(&r))?.is_dir() {
                todo.push(r.clone());
            }
            all.push(r);
            if all.len() > TREE_MAX {
                bail!("its tree has more than {TREE_MAX} entries");
            }
        }
    }
    all.sort_by(|a, b| {
        a.as_os_str()
            .as_encoded_bytes()
            .cmp(b.as_os_str().as_encoded_bytes())
    });
    let mut h = Sha256::new();
    for r in &all {
        let p = dir.join(r);
        let meta = std::fs::symlink_metadata(&p)?;
        h.update(r.as_os_str().as_encoded_bytes());
        h.update([0]);
        if meta.file_type().is_symlink() {
            h.update(b"l");
            h.update(std::fs::read_link(&p)?.as_os_str().as_encoded_bytes());
        } else if meta.is_dir() {
            h.update(b"d");
        } else if !meta.is_file() {
            // **A FIFO, a socket or a device** (j2's F1 on #1493): never
            // opened, since a FIFO would block the open for ever. No install
            // has a reason to leave one.
            bail!(
                "{} isn't a file, a folder or a link, which no install leaves",
                r.display()
            );
        } else {
            h.update(if meta.permissions().mode() & 0o111 != 0 {
                b"x"
            } else {
                b"f"
            });
            // **Beneath its directory, through no link, never blocking.**
            let mut f = vilago_core::atomic::open_regular_beneath(dir, r)
                .with_context(|| format!("reading {}", r.display()))?;
            let mut buf = [0u8; 65536];
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
        }
        h.update([0]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// **The most a small file an install wrote may hold** (j2's F1 on #1493):
/// a `package.json`, a `METADATA`, a `RECORD`, a script.
pub(crate) const SMALL_MAX: u64 = 1 << 20;
/// **The most a lockfile an install wrote may hold.**
pub(crate) const LOCK_MAX: u64 = 64 << 20;

/// **A file an install wrote, read without trusting it** (j2's F1 on
/// #1493). The install's sandbox can leave a FIFO, or a link to
/// `/dev/zero`, at any path in its directory. So the file is opened beneath
/// `dir` with no link anywhere on the way (`openat2`, `RESOLVE_BENEATH` and
/// no links), `O_NONBLOCK` so a FIFO can't block it, a regular file only,
/// and read to at most `max` bytes: a bigger one is refused, saying so. A
/// file that isn't there is `None`.
pub(crate) fn read_written(dir: &Path, path: &Path, max: u64) -> Result<Option<Vec<u8>>> {
    use std::io::Read as _;
    let rel = path
        .strip_prefix(dir)
        .with_context(|| format!("{} isn't in its own directory", path.display()))?;
    let f = match vilago_core::atomic::open_regular_beneath(dir, rel) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(e).with_context(|| format!("{} can't be read as it should", rel.display()))
        }
    };
    let too_big = || {
        anyhow::anyhow!(
            "{} is bigger than the {} bytes it may be",
            rel.display(),
            max
        )
    };
    let mut out = Vec::new();
    f.take(max + 1).read_to_end(&mut out)?;
    if out.len() as u64 > max {
        return Err(too_big());
    }
    Ok(Some(out))
}

/// **Whether a file an install wrote is there, and runs** (10b4b): opened
/// as [`read_written`] opens one, and never read. `None` when it isn't
/// there.
pub(crate) fn file_written(dir: &Path, path: &Path) -> Result<Option<bool>> {
    let rel = path
        .strip_prefix(dir)
        .with_context(|| format!("{} isn't in its own directory", path.display()))?;
    match vilago_core::atomic::open_regular_beneath(dir, rel) {
        Ok(f) => Ok(Some(f.metadata()?.permissions().mode() & 0o111 != 0)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("{} can't be read as it should", rel.display())),
    }
}

/// **Removes every folder `person`'s connection `id` was installed in**
/// (10b5): its own, and each an update put beside it, `<id>.<n>`.
pub(crate) fn remove_all(home: &Path, person: &HumanId, id: &str) -> std::io::Result<()> {
    let servers = home.join("mcp-servers").join(&person.0);
    let names: Vec<String> = match std::fs::read_dir(&servers) {
        Ok(all) => all
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|n| {
                n == id
                    || n.strip_prefix(id)
                        .and_then(|r| r.strip_prefix('.'))
                        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
            })
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for n in names {
        remove(home, person, &n)?;
    }
    Ok(())
}

/// **Removes `person`'s connection `id`'s install**, whatever is in it,
/// through directory handles. One that's gone already is done.
pub(crate) fn remove(home: &Path, person: &HumanId, id: &str) -> std::io::Result<()> {
    crate::cleanup_child::remove_beneath(home, &rel(person, id))
}

/// **`program` in what was installed**, as a path in `dir`: in the first of
/// `bins` that has it, every link followed. Only a file that runs, that
/// stays in `dir`, and that is at `b`'s version.
fn find(dir: &Path, bins: &[PathBuf], program: &str, b: &Binary) -> Result<String> {
    let root = dir
        .canonicalize()
        .with_context(|| format!("finding {}", dir.display()))?;
    let mut others = Vec::new();
    for bin in bins {
        let Ok(real) = bin.join(program).canonicalize() else {
            if let Ok(names) = std::fs::read_dir(bin) {
                others.extend(
                    names
                        .flatten()
                        .map(|n| n.file_name().to_string_lossy().into_owned()),
                );
            }
            continue;
        };
        let Ok(inside) = real.strip_prefix(&root) else {
            bail!("{program} leads out of its own directory, so it isn't run");
        };
        let meta = std::fs::metadata(&real).with_context(|| format!("reading {program}"))?;
        if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
            bail!("{program} isn't a program that runs");
        }
        // **At the version asked for**: `mise/installs/<tool>/<version>/…`.
        let parts: Vec<&str> = inside
            .components()
            .map(|c| match c {
                Component::Normal(n) => n.to_str().unwrap_or(""),
                _ => "",
            })
            .collect();
        let got = match parts.as_slice() {
            ["mise", "installs", _, v, ..] => *v,
            _ => bail!("{program} isn't where mise installs a version"),
        };
        if got.trim_start_matches('v') != b.version.trim_start_matches('v') {
            bail!(
                "mise took {} to mean {got}: give {got}, its exact version, to install that",
                b.version
            );
        }
        return inside
            .to_str()
            .map(str::to_string)
            .with_context(|| format!("{program}'s path isn't text"));
    }
    others.sort();
    others.dedup();
    others.truncate(12);
    if others.is_empty() {
        bail!(
            "{} {} installed no program called {program}",
            b.tool,
            b.version
        );
    }
    bail!(
        "{} {} installed no program called {program}. It has {}",
        b.tool,
        b.version,
        others.join(", ")
    )
}

/// **A fake mise** that installs `demo-mcp` at the version mise would
/// take the asked-for one to mean (`1` as `1.9.0`), says its backend is
/// `backend`, and logs each call. `extra` is shell run after installing.
#[cfg(test)]
pub(crate) fn fake_mise(home: &Path, backend: &str, extra: &str) -> PathBuf {
    let mise = home.join("fake-mise");
    let log = home.join("mise.log");
    vilago_core::test_support::write_script(
        &mise,
        &format!(
            "#!/bin/sh\n\
             echo \"$*\" >> \"{log}\"\n\
             v=${{2#*@}}; [ \"$v\" = 1 ] && v=1.9.0; v=${{v#v}}\n\
             at=\"$MISE_DATA_DIR/installs/demo-mcp/$v\"\n\
             case \"$1\" in\n\
             \x20 tool) echo '{{\"backend\": \"{backend}\"}}' ;;\n\
             \x20 install) v=${{3#*@}}; [ \"$v\" = 1 ] && v=1.9.0; v=${{v#v}}\n\
             \x20   at=\"$MISE_DATA_DIR/installs/demo-mcp/$v\"\n\
             \x20   mkdir -p \"$at/bin\" \"$MISE_CACHE_DIR\" \"$MISE_TMP_DIR\"\n\
             \x20   printf '#!/bin/sh\\n' > \"$at/bin/demo-mcp\" && chmod +x \"$at/bin/demo-mcp\"\n\
             \x20   touch \"$at/bin/README\" \"$MISE_CACHE_DIR/archive.tar.gz\"\n\
             \x20   {extra} ;;\n\
             \x20 bin-paths) [ -d \"$at/bin\" ] && echo \"$at/bin\" ;;\n\
             \x20 latest) echo 1.9.0 ;;\n\
             esac\n",
            log = log.display()
        ),
    )
    .unwrap();
    mise
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn demo(version: &str) -> Binary {
        Binary {
            tool: "github:example/demo-mcp".into(),
            version: version.into(),
        }
    }

    /// **Installed in its own directory, at its version**: the program's
    /// path is kept as one in that directory, and what was only for the
    /// install is gone. Asked again, it's installed fresh.
    #[test]
    fn a_program_is_installed_in_its_own_directory_at_its_version() {
        let home = vilago_core::test_support::scratch("mcp-install");
        let mise = fake_mise(&home, "github:example/demo-mcp", "true");
        let at = install(&home, &yuki(), "demo", &demo("v1.2.3"), "demo-mcp", &mise).unwrap();
        assert_eq!(at, "mise/installs/demo-mcp/1.2.3/bin/demo-mcp");
        let dir = install_dir(&home, &yuki(), "demo");
        assert!(dir.join(&at).is_file());
        for s in mise::Own::SCRATCH {
            assert!(!dir.join(s).exists(), "{s} is left");
        }
        // **Fresh each time**: what an earlier one left is gone.
        std::fs::write(dir.join("left-over"), b"x").unwrap();
        install(&home, &yuki(), "demo", &demo("1.2.3"), "demo-mcp", &mise).unwrap();
        assert!(!dir.join("left-over").exists());
        remove(&home, &yuki(), "demo").unwrap();
        assert!(!dir.exists());
        remove(&home, &yuki(), "demo").unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **What isn't installed as asked is refused, and nothing is left**: a
    /// backend that runs package code, a version mise took to mean another,
    /// a program it didn't install (saying which it did), one that doesn't
    /// run, and one that leads out of its directory.
    #[test]
    fn what_isnt_installed_as_asked_is_refused_and_nothing_is_left() {
        let home = vilago_core::test_support::scratch("mcp-install-refused");
        let dir = install_dir(&home, &yuki(), "demo");
        let refused = |mise: &Path, b: &Binary, program: &str| {
            let said = format!(
                "{:#}",
                install(&home, &yuki(), "demo", b, program, mise).unwrap_err()
            );
            assert!(!dir.exists(), "{said}: its directory is left");
            said
        };
        let npm = fake_mise(&home, "npm:demo-mcp", "true");
        let said = refused(&npm, &demo("1.2.3"), "demo-mcp");
        assert!(said.contains("runs the package's own code"), "{said}");
        assert!(
            !std::fs::read_to_string(home.join("mise.log"))
                .unwrap()
                .lines()
                .any(|l| l.starts_with("install")),
            "it was installed before its backend was asked"
        );
        let ok = fake_mise(&home, "github:example/demo-mcp", "true");
        let said = refused(&ok, &demo("1"), "demo-mcp");
        assert!(
            said.contains("mise took 1 to mean 1.9.0: give 1.9.0"),
            "{said}"
        );
        let said = refused(&ok, &demo("1.2.3"), "demo");
        assert!(
            said.contains("no program called demo. It has README, demo-mcp"),
            "{said}"
        );
        let said = refused(&ok, &demo("1.2.3"), "README");
        assert!(said.contains("isn't a program that runs"), "{said}");
        let out = fake_mise(
            &home,
            "github:example/demo-mcp",
            "rm \"$at/bin/demo-mcp\"; ln -s /bin/sh \"$at/bin/demo-mcp\"",
        );
        let said = refused(&out, &demo("1.2.3"), "demo-mcp");
        assert!(said.contains("leads out of its own directory"), "{said}");
        let said = refused(&ok, &demo("latest"), "demo-mcp");
        assert!(said.contains("exact version"), "{said}");
        let said = refused(&ok, &demo("1.2.3"), "bin/demo-mcp");
        assert!(said.contains("isn't a program's name"), "{said}");
        let _ = std::fs::remove_dir_all(&home);
    }

    /// **A tree's hash is its paths, kinds and contents** (10b4): the same
    /// tree hashes the same whenever it's read, and a byte changed, a file
    /// made runnable, a link moved or a file added changes it.
    #[test]
    fn a_trees_hash_changes_with_what_it_holds() {
        let dir = vilago_core::test_support::scratch("tree-hash");
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/f"), b"one").unwrap();
        std::fs::write(dir.join("g"), b"two").unwrap();
        std::os::unix::fs::symlink("a/b/f", dir.join("l")).unwrap();
        let first = tree_hash(&dir).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(tree_hash(&dir).unwrap(), first, "read again");
        let changed = |f: &dyn Fn()| {
            f();
            let now = tree_hash(&dir).unwrap();
            assert_ne!(now, first);
            now
        };
        changed(&|| std::fs::write(dir.join("a/b/f"), b"One").unwrap());
        std::fs::write(dir.join("a/b/f"), b"one").unwrap();
        assert_eq!(tree_hash(&dir).unwrap(), first, "put back");
        changed(&|| {
            std::fs::set_permissions(dir.join("g"), std::fs::Permissions::from_mode(0o755)).unwrap()
        });
        std::fs::set_permissions(dir.join("g"), std::fs::Permissions::from_mode(0o644)).unwrap();
        changed(&|| {
            std::fs::remove_file(dir.join("l")).unwrap();
            std::os::unix::fs::symlink("g", dir.join("l")).unwrap();
        });
        std::fs::remove_file(dir.join("l")).unwrap();
        std::os::unix::fs::symlink("a/b/f", dir.join("l")).unwrap();
        assert_eq!(tree_hash(&dir).unwrap(), first);
        changed(&|| std::fs::write(dir.join("a/new"), b"").unwrap());
    }

    /// Runs `f` on a thread of its own, failing if it doesn't end soon: a
    /// read that blocks fails the test, never hangs it.
    fn in_time<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("it blocked")
    }

    /// **What an install wrote is read without trusting it** (j2's F1 on
    /// #1493): a FIFO, a link to `/dev/zero`, a link to a folder outside on
    /// the way, and a file past the bound are each refused at once; a file
    /// that isn't there is none; a small one is read.
    #[test]
    fn what_an_install_wrote_is_read_without_trusting_it() {
        let dir = vilago_core::test_support::scratch("read-written");
        let outside = vilago_core::test_support::scratch("read-written-outside");
        std::fs::write(outside.join("secret"), b"not the install's").unwrap();
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join("a/ok.json"), b"{}").unwrap();
        let fifo =
            std::ffi::CString::new(dir.join("a/fifo").as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
        std::os::unix::fs::symlink("/dev/zero", dir.join("a/zero")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("out")).unwrap();
        std::fs::write(dir.join("a/big"), vec![b'x'; 2048]).unwrap();
        let d = dir.clone();
        let said = |rel: &'static str, max: u64| {
            let d = d.clone();
            in_time(move || format!("{:#}", read_written(&d, &d.join(rel), max).unwrap_err()))
        };
        assert!(said("a/fifo", SMALL_MAX).contains("a/fifo can't be read as it should"));
        assert!(said("a/zero", SMALL_MAX).contains("a/zero can't be read as it should"));
        assert!(said("out/secret", SMALL_MAX).contains("can't be read as it should"));
        assert!(said("a/big", 1024).contains("bigger than the 1024 bytes"));
        assert_eq!(
            read_written(&dir, &dir.join("a/ok.json"), SMALL_MAX).unwrap(),
            Some(b"{}".to_vec())
        );
        assert_eq!(
            read_written(&dir, &dir.join("a/none"), SMALL_MAX).unwrap(),
            None
        );
        assert!(
            read_written(&dir, &outside.join("secret"), SMALL_MAX).is_err(),
            "a path outside"
        );
    }

    /// **A tree with a FIFO in it is refused, not hashed for ever** (j2's
    /// F1 on #1493).
    #[test]
    fn a_tree_with_a_fifo_is_refused_at_once() {
        let dir = vilago_core::test_support::scratch("tree-fifo");
        std::fs::write(dir.join("f"), b"x").unwrap();
        let fifo = std::ffi::CString::new(dir.join("p").as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
        let d = dir.clone();
        let said = in_time(move || format!("{:#}", tree_hash(&d).unwrap_err()));
        assert!(
            said.contains("p isn't a file, a folder or a link"),
            "{said}"
        );
    }

    /// **Every folder of a connection's, and only its**, on Disconnect
    /// (10b5): its own and its updates', never another's that starts the
    /// same.
    #[test]
    fn every_folder_of_a_connections_is_removed_and_only_its() {
        let home = vilago_core::test_support::scratch("mcp-remove-all");
        for n in [
            "demo", "demo.1", "demo.12", "demo-2", "demo-2.1", "demo.x", "demox", "demo.",
        ] {
            std::fs::create_dir_all(install_dir(&home, &yuki(), n).join("bin")).unwrap();
        }
        remove_all(&home, &yuki(), "demo").unwrap();
        let mut left: Vec<String> = std::fs::read_dir(home.join("mcp-servers/yuki"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["demo-2", "demo-2.1", "demo.", "demo.x", "demox"]);
        remove_all(&home, &yuki(), "nobody").unwrap();
        remove_all(
            &vilago_core::test_support::scratch("mcp-remove-none"),
            &yuki(),
            "demo",
        )
        .unwrap();
    }

    /// **A week before**, as npm and uv take a date.
    #[test]
    fn a_dependency_is_a_week_old() {
        assert_eq!(cooled_since(1_794_096_000), "2026-11-01T00:00:00Z");
    }

    /// **One install into a directory at a time**: a second, while the
    /// first is under way, is refused and leaves the first's alone.
    #[test]
    fn a_second_install_into_the_same_directory_is_refused() {
        let home = vilago_core::test_support::scratch("mcp-install-twice");
        let dir = install_dir(&home, &yuki(), "demo");
        let first = UnderWay::begin(&dir).unwrap();
        let mise = fake_mise(&home, "github:example/demo-mcp", "true");
        let said = format!(
            "{:#}",
            install(&home, &yuki(), "demo", &demo("1.2.3"), "demo-mcp", &mise).unwrap_err()
        );
        assert!(said.contains("being installed already"), "{said}");
        drop(first);
        install(&home, &yuki(), "demo", &demo("1.2.3"), "demo-mcp", &mise).unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }
}
