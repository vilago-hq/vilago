//! **`vilago clean-builds`: the child that deletes one folder's old build
//! output** (LLD `docs/designs/2026-10-20-build-cleanup-lld.md` §2, #1139).
//! The harness runs one per agent's workspace, per room's folder and per
//! room inbox (the harness's `cleanup`, in `crates/vilago`).
//!
//! - **It confines itself first**, before it reads anything ([`confine`]).
//!   Landlock grants it that one folder, opened without following a link,
//!   and no network.
//! - **What goes:** a folder holding a `CACHEDIR.TAG` that begins with the
//!   standard's signature (cargo writes one into every `target/`), and, in
//!   the container only, agent-browser's Chrome downloads at
//!   `.agent-browser/browsers/chrome-*`, and the temp folders agents' own
//!   Chromes left at `.tmp/org.chromium.Chromium.*`. Each goes only when
//!   nothing in it changed in the given number of days.
//! - **The walk only reads; each delete is reached safely**
//!   ([`remove_build_folder`]): from the folder's handle, one name at a time,
//!   never through a link or onto another filesystem, and only while it is
//!   still the folder the walk chose (deploy's review of #1144, C1).
//! - **It says each folder** on stdout, one JSON line ([`Said`]), then what
//!   it couldn't list ([`Tally`]).

use std::ffi::{CStr, CString, OsStr, OsString};
use std::io::{Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The Cache Directory Tagging signature a tag file begins with
/// (<https://bford.info/cachedir/>).
const SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// The tag's name.
const TAG: &str = "CACHEDIR.TAG";

/// **A delete under way** (deploy's review of #1144): written into a chosen
/// folder before anything in it goes. A delete cut short -- a turn, 05:30,
/// an error -- touches the folder, and a remnant judged by its age would
/// wait another week. A tagged folder holding this is taken again the next
/// night, whatever its age; the mark alone makes nothing old.
pub(crate) const DELETING: &str = ".vilago-deleting";

/// **How deep the walk looks for build folders.** A `target/` is a few
/// levels down; this bounds only a pathological tree.
const MAX_DEPTH: usize = 24;

/// **How deep a delete goes.** A deeper tree keeps its tag, and is said.
const MAX_DELETE_DEPTH: usize = 256;

/// **The most folders one run says**, so a workspace holding a million
/// tagged folders can't flood the harness's log.
pub const MAX_FOLDERS: usize = 1000;

/// One folder chosen: where it is under the root, what its files take on
/// disk, and which folder it is to the filesystem, so a delete takes only
/// this one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Found {
    pub(crate) folder: PathBuf,
    pub(crate) bytes: u64,
    pub(crate) dev: u64,
    pub(crate) ino: u64,
}

/// What a walk chose, and what it couldn't look at.
#[derive(Debug, Default)]
pub(crate) struct Listing {
    pub(crate) found: Vec<Found>,
    /// Folders it couldn't read, which may hold build folders it didn't say.
    pub(crate) unlisted: usize,
    /// It stopped at [`MAX_FOLDERS`].
    pub(crate) capped: bool,
}

/// What a run may take besides tagged folders, and what it doesn't walk.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Options {
    /// **agent-browser's own Chrome downloads, and Chrome's old temp
    /// folders** ([`chrome_temp`]): only in the container,
    /// where agent-browser runs the harness's Chrome. On a host it runs its
    /// own, and using it changes no modification time (deploy's review of
    /// #1144, I1).
    pub(crate) browsers: bool,
    /// **Top-level folders it doesn't walk**: a room's `inbox/`, whose
    /// folders are each a place of their own, so each is confined to what
    /// its one writer can reach (deploy's review of #1144, C1).
    pub(crate) skip: Vec<String>,
}

/// **What the child says about one folder**, as a JSON line on stdout.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Said {
    /// Under the folder the child was given. An agent chose the name, so
    /// whoever shows it quotes it.
    pub folder: String,
    pub bytes: u64,
    pub removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// **What the child couldn't list**, its last line (deploy's review of
/// #1144): folders it couldn't read, and whether it stopped at
/// [`MAX_FOLDERS`]. Either way there may be build folders it didn't say.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tally {
    pub unlisted: usize,
    pub capped: bool,
}

/// `vilago clean-builds`'s arguments.
#[derive(Debug)]
struct Args {
    folder: PathBuf,
    days: u64,
    dry_run: bool,
    options: Options,
    /// The folder's device and inode as the harness listed it: required.
    expect: (u64, u64),
}

/// `<folder> --days <n> --expect <dev>:<ino> [--dry-run] [--browsers]
/// [--skip <name>]...`, nothing else. **`--expect` is required** (deploy,
/// after #1144): the check it makes bounds every delete. **`--days 0` is
/// refused**, and so is a number of days too big to count in seconds:
/// either would take every build folder.
fn parse(args: &[String]) -> Option<Args> {
    let (mut folder, mut days, mut dry_run) = (None, None, false);
    let mut options = Options::default();
    let mut expect = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--days" => days = Some(it.next()?.parse::<u64>().ok()?),
            "--dry-run" => dry_run = true,
            "--browsers" => options.browsers = true,
            "--skip" => options.skip.push(it.next()?.clone()),
            "--expect" => {
                let (dev, ino) = it.next()?.split_once(':')?;
                expect = Some((dev.parse().ok()?, ino.parse().ok()?));
            }
            _ if folder.is_none() && !a.starts_with('-') => folder = Some(PathBuf::from(a)),
            _ => return None,
        }
    }
    Some(Args {
        folder: folder?,
        days: days.filter(|d| *d > 0 && d.checked_mul(86_400).is_some())?,
        dry_run,
        options,
        expect: expect?,
    })
}

/// **Landlock: `folder` and nothing else, and no network**, on this
/// thread. `vilago clean-builds` runs before the harness starts any other
/// thread (`main.rs`), and everything it does is on this one. The folder
/// is opened without following a link, so a link in its place fails here.
pub(crate) fn confine(folder: &Path) -> anyhow::Result<()> {
    vilago_sandbox::Sandbox::new()
        .rw_dir_exact(folder)
        .build()?
        .apply_to_self()
}

/// **The disk at idle priority** (deploy's review of #1144): nice covers
/// the CPU only, and deleting 20 GB can stall a turn's disk. Best effort.
fn idle_io() {
    // IOPRIO_WHO_PROCESS is 1; IOPRIO_CLASS_IDLE is 3, shifted by
    // IOPRIO_CLASS_SHIFT, 13.
    unsafe { libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13) };
}

/// **`vilago clean-builds <folder> --days <n> [--dry-run] [--browsers]
/// [--skip <name>]...`**: confine, choose, delete unless a dry run, and say
/// each folder, then what couldn't be listed. Exits 0 when it got that far,
/// 1 when it couldn't confine itself or read the folder, and 2 on a usage
/// error.
pub fn main(args: &[String]) -> i32 {
    let Some(a) = parse(args) else {
        eprintln!(
            "usage: vilago clean-builds <folder> --days <n> --expect <dev>:<ino> [--dry-run] [--browsers] [--skip <name>]..."
        );
        return 2;
    };
    idle_io();
    if let Err(e) = confine(&a.folder) {
        eprintln!(
            "vilago clean-builds: cannot confine to {:?}: {e:#}",
            a.folder
        );
        return 1;
    }
    let root = match Root::open(&a.folder) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("vilago clean-builds: cannot open {:?}: {e}", a.folder);
            return 1;
        }
    };
    // **Only the folder the harness listed** (deploy's re-check of #1144,
    // N1): a room's member can swap its `inbox` for a link after the
    // harness listed it, and this opened the folder by name. Every delete is
    // reached from `root`, so this alone bounds them.
    if (root.dev, root.ino) != a.expect {
        eprintln!(
            "vilago clean-builds: {:?} isn't the folder the harness listed",
            a.folder
        );
        return 1;
    }
    // **The walk starts from `root`'s handle** (deploy, after #1144), not
    // the folder's name, which a member could swap twice between the check
    // above and the walk.
    if unsafe { libc::fchdir(root.fd.as_raw_fd()) } != 0 {
        eprintln!(
            "vilago clean-builds: cannot enter {:?}: {}",
            a.folder,
            std::io::Error::last_os_error()
        );
        return 1;
    }
    let age = Duration::from_secs(a.days * 86_400);
    let listing = match chosen(Path::new("."), SystemTime::now(), age, &a.options) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("vilago clean-builds: cannot read {:?}: {e}", a.folder);
            return 1;
        }
    };
    let mut out = std::io::stdout().lock();
    for f in &listing.found {
        let error = if a.dry_run {
            None
        } else {
            remove_build_folder(&root, f).err().map(|e| e.to_string())
        };
        // Said lossily, since the line is JSON; deleted by its real name.
        let said = Said {
            folder: f.folder.to_string_lossy().into_owned(),
            bytes: f.bytes,
            removed: !a.dry_run && error.is_none(),
            error,
        };
        let Ok(line) = serde_json::to_string(&said) else {
            continue;
        };
        if writeln!(out, "{line}").is_err() {
            return 1;
        }
    }
    let tally = Tally {
        unlisted: listing.unlisted,
        capped: listing.capped,
    };
    match serde_json::to_string(&tally) {
        Ok(line) if writeln!(out, "{line}").is_ok() => 0,
        _ => 1,
    }
}

/// **The folders under `root` to delete**: tagged build folders, and (with
/// [`Options::browsers`]) agent-browser's Chrome downloads and Chrome's old
/// temp folders, whose every
/// entry last changed before `now - age`. It only reads: never through a
/// link, never onto another filesystem, never into a folder `options`
/// skips, and never a folder inside one already chosen. Sorted, at most
/// [`MAX_FOLDERS`]; what it couldn't read is counted.
pub(crate) fn chosen(
    root: &Path,
    now: SystemTime,
    age: Duration,
    options: &Options,
) -> std::io::Result<Listing> {
    let cutoff = now.checked_sub(age).unwrap_or(SystemTime::UNIX_EPOCH);
    let dev = std::fs::symlink_metadata(root)?.dev();
    std::fs::read_dir(root)?;
    let mut l = Listing::default();
    let mut todo = vec![(PathBuf::new(), 0usize)];
    while let Some((rel, depth)) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&rel)) else {
            l.unlisted += 1;
            continue;
        };
        for e in entries {
            let Ok(e) = e else {
                l.unlisted += 1;
                continue;
            };
            // From the directory itself: a link is a link, and no file is
            // looked at (deploy's review of #1144).
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            if depth == 0 && options.skip.iter().any(|s| e.file_name() == s.as_str()) {
                continue;
            }
            let sub = rel.join(e.file_name());
            let abs = root.join(&sub);
            let Ok(m) = std::fs::symlink_metadata(&abs) else {
                continue;
            };
            if !m.is_dir() || m.dev() != dev {
                continue;
            }
            // **A virtual environment is never taken** (the final review,
            // I3): some tools tag the venvs they make, and a venv in daily
            // use changes no modification time. Nor is it walked.
            if is_file(&abs.join("pyvenv.cfg")) {
                continue;
            }
            let is_tagged = tagged(&abs);
            if is_tagged || (options.browsers && (chrome_download(&sub) || chrome_temp(&sub))) {
                // **The mark counts only on a tagged folder** (deploy, on the
                // fixes for #1144): alone it makes nothing old.
                let marked = if is_tagged {
                    marked_at(&abs.join(DELETING))
                } else {
                    None
                };
                match measure(&abs, dev, cutoff, marked) {
                    Measured::Old(bytes) => {
                        l.found.push(Found {
                            folder: sub,
                            bytes,
                            dev: m.dev(),
                            ino: m.ino(),
                        });
                        if l.found.len() >= MAX_FOLDERS {
                            l.capped = true;
                            l.found.sort_by(|a, b| a.folder.cmp(&b.folder));
                            return Ok(l);
                        }
                    }
                    Measured::Fresh => {}
                    Measured::Unreadable => l.unlisted += 1,
                }
                continue;
            }
            if depth + 1 < MAX_DEPTH {
                todo.push((sub, depth + 1));
            }
        }
    }
    l.found.sort_by(|a, b| a.folder.cmp(&b.folder));
    Ok(l)
}

/// Whether `p` is a regular file, not through a link.
fn is_file(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file())
}

/// When the mark at `p` was made, if it is one: a regular file, not
/// through a link.
fn marked_at(p: &Path) -> Option<SystemTime> {
    std::fs::symlink_metadata(p)
        .ok()
        .filter(|m| m.is_file())
        .and_then(|m| m.modified().ok())
}

/// **The folder the child was given, held open** (deploy's review of
/// #1144, C1): every delete is reached from here, one name at a time.
pub(crate) struct Root {
    fd: OwnedFd,
    dev: u64,
    ino: u64,
}

impl Root {
    pub(crate) fn open(path: &Path) -> std::io::Result<Root> {
        let fd = open_dir(None, path.as_os_str())?;
        let st = fstat(&fd)?;
        Ok(Root {
            fd,
            dev: st.st_dev,
            ino: st.st_ino,
        })
    }
}

/// **Delete one chosen folder: the one the walk chose, reached safely, its
/// tag last** (deploy's review of #1144, C1; the final review, I1).
///
/// - **Reached from the root one name at a time**, never through a link or
///   onto another filesystem, and only while it is the folder the walk
///   chose (its device and inode). The walk only read, so an agent may have
///   swapped a folder for a link since: a non-member's inbox is inside a
///   room's folder, and a link there to the room would have taken the
///   room. This takes nothing it didn't choose.
/// - **Deleted through its handle**, each entry as itself ([`remove_entry`]).
/// - **Marked first, its tag last**: a delete cut short keeps the tag, and
///   the mark ([`DELETING`]) has a later night take the rest, unless
///   something is written into it again ([`measure`]).
pub(crate) fn remove_build_folder(root: &Root, f: &Found) -> std::io::Result<()> {
    let names: Vec<&OsStr> = f.folder.iter().collect();
    let Some((last, parents)) = names.split_last() else {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    };
    let mut parent = root.fd.try_clone()?;
    for n in parents {
        parent = sub_dir(&parent, n, root.dev)?;
    }
    let dir = sub_dir(&parent, last, root.dev)?;
    let st = fstat(&dir)?;
    if (st.st_dev, st.st_ino) != (f.dev, f.ino) {
        return Err(std::io::Error::other("it isn't the folder chosen any more"));
    }
    mark(&dir)?;
    let mut first = None;
    for n in names_in(&dir)? {
        if n == TAG || n == DELETING {
            continue;
        }
        if let Err(e) = remove_entry(&dir, &n, root.dev, 0) {
            first.get_or_insert(e);
        }
    }
    if let Some(e) = first {
        return Err(e);
    }
    for n in [TAG, DELETING] {
        match unlink(&dir, OsStr::new(n), 0) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    drop(dir);
    unlink(&parent, last, libc::AT_REMOVEDIR)
}

/// **`rel` below `root`, removed as itself, whatever is in it** (Ponto step
/// 10a2; j2's B1 on #1469): reached from `root` one name at a time, never
/// through a link or onto another filesystem, and emptied through its
/// handle ([`remove_entry`]). For a folder a sandboxed process wrote, such
/// as a local MCP server's data directory. One that's gone already is done.
pub fn remove_beneath(root: &Path, rel: &Path) -> std::io::Result<()> {
    let names: Vec<&OsStr> = rel
        .components()
        .map(|c| match c {
            std::path::Component::Normal(n) => Ok(n),
            _ => Err(std::io::Error::from(std::io::ErrorKind::InvalidInput)),
        })
        .collect::<std::io::Result<_>>()?;
    let Some((last, parents)) = names.split_last() else {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    };
    let r = Root::open(root)?;
    let mut parent = r.fd.try_clone()?;
    for n in parents {
        parent = match sub_dir(&parent, n, r.dev) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            d => d?,
        };
    }
    remove_entry(&parent, last, r.dev, 0)
}

/// **`name` in `dir`, removed as itself** (deploy's review of #1144, C1): a
/// folder on this filesystem emptied through its handle, then removed;
/// anything else -- a link, a file -- unlinked, never followed. A folder on
/// another filesystem is left, and said.
fn remove_entry(dir: &OwnedFd, name: &OsStr, dev: u64, depth: usize) -> std::io::Result<()> {
    // **Gone is gone** (deploy's re-check of #1144): an entry that went
    // while this ran isn't an error that keeps the tag and the mark.
    match remove_entry_as_found(dir, name, dev, depth) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

fn remove_entry_as_found(
    dir: &OwnedFd,
    name: &OsStr,
    dev: u64,
    depth: usize,
) -> std::io::Result<()> {
    match sub_dir(dir, name, dev) {
        Ok(sub) => {
            if depth >= MAX_DELETE_DEPTH {
                return Err(std::io::Error::other("folders too deep to delete"));
            }
            let mut first = None;
            for n in names_in(&sub)? {
                if let Err(e) = remove_entry(&sub, &n, dev, depth + 1) {
                    first.get_or_insert(e);
                }
            }
            drop(sub);
            if let Some(e) = first {
                return Err(e);
            }
            unlink(dir, name, libc::AT_REMOVEDIR)
        }
        Err(e) if matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
            unlink(dir, name, 0)
        }
        Err(e) => Err(e),
    }
}

/// `name` opened as a folder, from `at` (or as a path), never through a
/// link: `O_NOFOLLOW` refuses one at the name.
fn open_dir(at: Option<&OwnedFd>, name: &OsStr) -> std::io::Result<OwnedFd> {
    let c = CString::new(name.as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let at = at.map_or(libc::AT_FDCWD, |d| d.as_raw_fd());
    let fd = unsafe {
        libc::openat(
            at,
            c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The folder `name` in `dir`, on `dev`'s filesystem, or why not.
fn sub_dir(dir: &OwnedFd, name: &OsStr, dev: u64) -> std::io::Result<OwnedFd> {
    let d = open_dir(Some(dir), name)?;
    if fstat(&d)?.st_dev != dev {
        return Err(std::io::Error::from_raw_os_error(libc::EXDEV));
    }
    Ok(d)
}

fn fstat(fd: &OwnedFd) -> std::io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(st)
}

/// The names in `dir`, read through its handle: the child can't reach
/// `/proc/self/fd`.
fn names_in(dir: &OwnedFd) -> std::io::Result<Vec<OsString>> {
    let fd = unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let d = unsafe { libc::fdopendir(fd) };
    if d.is_null() {
        let e = std::io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(e);
    }
    let mut out = Vec::new();
    loop {
        unsafe { *libc::__errno_location() = 0 };
        let ent = unsafe { libc::readdir(d) };
        if ent.is_null() {
            let errno = unsafe { *libc::__errno_location() };
            unsafe { libc::closedir(d) };
            if errno != 0 {
                return Err(std::io::Error::from_raw_os_error(errno));
            }
            return Ok(out);
        }
        let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) }.to_bytes();
        if name != b"." && name != b".." {
            out.push(OsStr::from_bytes(name).to_os_string());
        }
    }
}

/// `unlinkat(dir, name, flags)`.
fn unlink(dir: &OwnedFd, name: &OsStr, flags: libc::c_int) -> std::io::Result<()> {
    let c = CString::new(name.as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    if unsafe { libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), flags) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// **Write [`DELETING`] into `dir`, afresh** (deploy's re-check of #1144,
/// N2): whatever has the name goes first -- a FIFO planted there would
/// have blocked an open for good -- and the mark is made new (`O_EXCL`),
/// never through a link. Its time is this attempt's, which [`measure`]
/// judges a marked folder's files against.
fn mark(dir: &OwnedFd) -> std::io::Result<()> {
    match unlink(dir, OsStr::new(DELETING), 0) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let c = CString::new(DELETING).expect("no NUL in the mark's name");
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            c.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    drop(unsafe { OwnedFd::from_raw_fd(fd) });
    Ok(())
}

/// Whether `dir` holds a `CACHEDIR.TAG` that's a regular file beginning
/// with the signature. Opened without following a link, and without
/// blocking on a FIFO planted at the name.
fn tagged(dir: &Path) -> bool {
    let Ok(f) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(TAG))
    else {
        return false;
    };
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return false;
    }
    let mut head = [0u8; SIGNATURE.len()];
    f.take(SIGNATURE.len() as u64).read_exact(&mut head).is_ok() && head == SIGNATURE
}

/// **agent-browser's own Chrome downloads**:
/// `.agent-browser/browsers/chrome-<version>` at the top of the folder,
/// since agent-browser's HOME is the agent's workspace.
fn chrome_download(rel: &Path) -> bool {
    let parts: Vec<_> = rel.iter().collect();
    parts.len() == 3
        && parts[0] == ".agent-browser"
        && parts[1] == "browsers"
        && parts[2].to_str().is_some_and(|n| n.starts_with("chrome-"))
}

/// **Chrome's own temp folders from before the harness ran it** (deploy,
/// 2026-10-23): `.tmp/org.chromium.Chromium.*` at the top of the folder,
/// where an agent's own Chrome bound its singleton socket in its TMPDIR.
/// Since #1146 a Chrome's temp folder is its own, under the harness's
/// `run/chrome/`, which boot sweeps; these were left, and the backup skips
/// each socket.
fn chrome_temp(rel: &Path) -> bool {
    let parts: Vec<_> = rel.iter().collect();
    parts.len() == 2
        && parts[0] == ".tmp"
        && parts[1]
            .to_str()
            .is_some_and(|n| n.starts_with("org.chromium.Chromium."))
}

/// What [`measure`] found.
enum Measured {
    /// Nothing in it changed since the cutoff: the bytes its files take.
    Old(u64),
    /// Something in it did.
    Fresh,
    /// A part couldn't be read, or holds part of another filesystem.
    Unreadable,
}

/// **Whether every entry in `dir`, `dir` included, last changed before
/// `cutoff`, and the bytes its files take**, each file once however many
/// links it has. Never through a link. It stops at the first newer entry:
/// that folder is in use (deploy's review of #1144).
///
/// **`marked`, a tagged folder whose delete was cut short,** is judged by
/// its regular files alone, against the mark's time (deploy's re-check of
/// #1144): the delete touched its folders, and a file written since means
/// it's in use again. The mark itself isn't judged.
fn measure(dir: &Path, dev: u64, cutoff: SystemTime, marked: Option<SystemTime>) -> Measured {
    let mark = dir.join(DELETING);
    let fresh = |m: &std::fs::Metadata| match marked {
        // Newer than both the mark and the week (deploy, after #1144): a
        // rebuild after the mark keeps the folder while it's recent.
        Some(since) => m.is_file() && !m.modified().is_ok_and(|t| t < since.max(cutoff)),
        None => !m.modified().is_ok_and(|t| t < cutoff),
    };
    let Ok(top) = std::fs::symlink_metadata(dir) else {
        return Measured::Unreadable;
    };
    if fresh(&top) {
        return Measured::Fresh;
    }
    let mut bytes = 0u64;
    let mut seen = std::collections::HashSet::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            return Measured::Unreadable;
        };
        for e in entries {
            let Ok(e) = e else {
                return Measured::Unreadable;
            };
            let Ok(m) = e.metadata() else {
                return Measured::Unreadable;
            };
            if m.dev() != dev {
                return Measured::Unreadable;
            }
            if marked.is_some() && e.path() == mark {
                continue;
            }
            if fresh(&m) {
                return Measured::Fresh;
            }
            if seen.insert(m.ino()) {
                bytes += m.blocks() * 512;
            }
            if m.is_dir() {
                todo.push(e.path());
            }
        }
    }
    Measured::Old(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAG_TEXT: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# a test's tag\n";
    const WEEK: Duration = Duration::from_secs(7 * 86_400);

    fn scratch(tag: &str) -> PathBuf {
        vilago_core::test_support::scratch(&format!("vilago-clean-{tag}"))
    }

    /// `p` and everything under it last modified `days` ago, never through a
    /// link.
    fn aged(p: &Path, days: u64) {
        let t = SystemTime::now() - Duration::from_secs(days * 86_400);
        let mut todo = vec![p.to_path_buf()];
        let mut all = vec![p.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let e = e.unwrap();
                let m = e.metadata().unwrap();
                if m.is_symlink() {
                    continue;
                }
                if m.is_dir() {
                    todo.push(e.path());
                }
                all.push(e.path());
            }
        }
        for x in all {
            set_modified(&x, t);
        }
    }

    /// `p`'s modification time set to `t`, never through a link: a socket
    /// can't be opened to set it (`ENXIO`).
    fn set_modified(p: &Path, t: SystemTime) {
        let d = t.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        let times = [
            libc::timespec {
                tv_sec: 0,
                tv_nsec: libc::UTIME_OMIT,
            },
            libc::timespec {
                tv_sec: d.as_secs() as libc::time_t,
                tv_nsec: d.subsec_nanos() as libc::c_long,
            },
        ];
        let c = CString::new(p.as_os_str().as_bytes()).unwrap();
        // SAFETY: a NUL-terminated path and two timespecs, as utimensat takes.
        let r = unsafe {
            libc::utimensat(
                libc::AT_FDCWD,
                c.as_ptr(),
                times.as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        assert_eq!(r, 0, "{}: {}", p.display(), std::io::Error::last_os_error());
    }

    /// A build folder at `at`, tagged as cargo tags `target/`, with an 8 KB
    /// file in it, everything last changed `days` ago.
    fn build_folder(at: &Path, days: u64) {
        std::fs::create_dir_all(at.join("debug/deps")).unwrap();
        std::fs::write(at.join("CACHEDIR.TAG"), TAG_TEXT).unwrap();
        std::fs::write(at.join("debug/deps/libx.rlib"), vec![7u8; 8192]).unwrap();
        aged(at, days);
    }

    /// Everything a run in the container may take.
    fn everything() -> Options {
        Options {
            browsers: true,
            skip: Vec::new(),
        }
    }

    fn listing(root: &Path) -> Listing {
        chosen(root, SystemTime::now(), WEEK, &everything()).unwrap()
    }

    fn names(root: &Path) -> Vec<String> {
        listing(root)
            .found
            .into_iter()
            .map(|f| f.folder.display().to_string())
            .collect()
    }

    /// The chosen folder at `rel`.
    fn found(root: &Path, rel: &str) -> Found {
        listing(root)
            .found
            .into_iter()
            .find(|f| f.folder == Path::new(rel))
            .unwrap_or_else(|| panic!("{rel} wasn't chosen"))
    }

    /// The folder at `rel` as a walk would have chosen it, whatever its age.
    fn as_found(root: &Path, rel: &str) -> Found {
        let m = std::fs::symlink_metadata(root.join(rel)).unwrap();
        Found {
            folder: PathBuf::from(rel),
            bytes: 0,
            dev: m.dev(),
            ino: m.ino(),
        }
    }

    fn not_root() -> bool {
        let ok = unsafe { libc::geteuid() } != 0;
        if !ok {
            eprintln!("as root, a folder's mode stops nothing: not run");
        }
        ok
    }

    #[test]
    fn an_old_build_folder_is_chosen_and_a_fresh_or_untagged_one_is_not() {
        let ws = scratch("choose").join("workspace");
        build_folder(&ws.join("old/target"), 8);
        build_folder(&ws.join("fresh/target"), 1);
        std::fs::create_dir_all(ws.join("notes")).unwrap();
        std::fs::write(ws.join("notes/a.md"), "kept").unwrap();
        aged(&ws.join("notes"), 30);
        build_folder(&ws.join("fake/target"), 30);
        std::fs::write(ws.join("fake/target/CACHEDIR.TAG"), "not the signature").unwrap();
        aged(&ws.join("fake/target"), 30);
        assert_eq!(names(&ws), ["old/target"]);
    }

    /// **One new file keeps the whole folder**: a build in progress
    /// touches only some of its files.
    #[test]
    fn one_new_file_keeps_a_build_folder() {
        let ws = scratch("one-new").join("workspace");
        build_folder(&ws.join("p/target"), 8);
        std::fs::write(ws.join("p/target/debug/deps/new.o"), b"now").unwrap();
        assert!(names(&ws).is_empty());
    }

    #[test]
    fn a_build_folder_inside_a_chosen_one_is_not_said_twice() {
        let ws = scratch("nested").join("workspace");
        build_folder(&ws.join("p/target/package/x/target"), 30);
        build_folder(&ws.join("p/target"), 30);
        assert_eq!(names(&ws), ["p/target"]);
    }

    /// **A link is never followed**, to a tagged folder or to a tree that
    /// holds one.
    #[test]
    fn a_link_is_never_followed() {
        let d = scratch("links");
        let ws = d.join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        build_folder(&d.join("outside/target"), 30);
        std::os::unix::fs::symlink(d.join("outside"), ws.join("tree")).unwrap();
        std::os::unix::fs::symlink(d.join("outside/target"), ws.join("target")).unwrap();
        assert!(names(&ws).is_empty());
    }

    /// **agent-browser's own Chrome downloads**, which carry no tag: at the
    /// top of the workspace (its HOME), and old.
    #[test]
    fn agent_browsers_old_chrome_downloads_are_chosen() {
        let ws = scratch("browsers").join("workspace");
        for (rel, days) in [
            (".agent-browser/browsers/chrome-140.0.1", 8),
            (".agent-browser/browsers/chrome-141.0.2", 1),
            (".agent-browser/browsers/other", 30),
            ("x/.agent-browser/browsers/chrome-139", 30),
        ] {
            std::fs::create_dir_all(ws.join(rel)).unwrap();
            std::fs::write(ws.join(rel).join("chrome"), b"binary").unwrap();
            aged(&ws.join(rel), days);
        }
        assert_eq!(names(&ws), [".agent-browser/browsers/chrome-140.0.1"]);
    }

    /// **Chrome's own old temp folders** (deploy, 2026-10-23): what an agent's
    /// own Chrome left in `.tmp/` before the harness ran Chrome, each holding
    /// the socket the backup skips. At the top of the workspace, and old, in
    /// the container only; and removed, socket and all.
    #[test]
    fn chromes_old_temp_folders_are_chosen_and_removed() {
        // Short, for the socket: a Unix socket's path is at most 107 bytes.
        let ws = vilago_core::test_support::short_scratch().join("w");
        for (rel, days) in [
            (".tmp/org.chromium.Chromium.gjbK8y", 8),
            (".tmp/org.chromium.Chromium.aEpKXc", 1),
            (".tmp/agent-browser-chrome-1", 30),
            ("x/.tmp/org.chromium.Chromium.PPw39p", 30),
        ] {
            let d = ws.join(rel);
            std::fs::create_dir_all(&d).unwrap();
            drop(std::os::unix::net::UnixListener::bind(d.join("SingletonSocket")).unwrap());
            aged(&d, days);
        }
        assert_eq!(names(&ws), [".tmp/org.chromium.Chromium.gjbK8y"]);
        let on_a_host = chosen(&ws, SystemTime::now(), WEEK, &Options::default()).unwrap();
        assert!(on_a_host.found.is_empty(), "{:?}", on_a_host.found);
        let f = found(&ws, ".tmp/org.chromium.Chromium.gjbK8y");
        remove_build_folder(&Root::open(&ws).unwrap(), &f).unwrap();
        assert!(!ws.join(".tmp/org.chromium.Chromium.gjbK8y").exists());
        assert!(ws
            .join(".tmp/org.chromium.Chromium.aEpKXc/SingletonSocket")
            .exists());
    }

    /// **A file linked twice is counted once**: cargo hard-links each binary
    /// into `target/debug` from `deps`.
    #[test]
    fn a_file_linked_twice_is_counted_once() {
        let ws = scratch("bytes").join("workspace");
        build_folder(&ws.join("a/target"), 30);
        build_folder(&ws.join("b/target"), 30);
        std::fs::hard_link(
            ws.join("b/target/debug/deps/libx.rlib"),
            ws.join("b/target/debug/x"),
        )
        .unwrap();
        aged(&ws.join("b/target"), 30);
        let found = listing(&ws).found;
        assert_eq!(found.len(), 2);
        // > 0, not >= 8192: home's btrfs compresses, so blocks can be fewer.
        assert!(found[0].bytes > 0, "{found:?}");
        assert_eq!(found[0].bytes, found[1].bytes, "{found:?}");
    }

    #[test]
    fn its_arguments_are_a_folder_and_a_number_of_days() {
        let a = |v: &[&str]| parse(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let ok = a(&["/w", "--days", "7", "--dry-run", "--expect", "1:2"]).unwrap();
        assert_eq!(
            (ok.folder.as_path(), ok.days, ok.dry_run),
            (Path::new("/w"), 7, true)
        );
        assert_eq!(ok.options, Options::default());
        let all = a(&[
            "/w",
            "--days",
            "7",
            "--browsers",
            "--skip",
            "inbox",
            "--expect",
            "1:2",
        ])
        .unwrap();
        assert_eq!(
            all.options,
            Options {
                browsers: true,
                skip: vec!["inbox".into()]
            }
        );
        assert_eq!(
            a(&["/w", "--days", "7", "--expect", "5:7"]).map(|p| p.expect),
            Some((5, 7))
        );
        assert!(a(&["/w", "--days", "7", "--expect", "5"]).is_none());
        assert!(a(&["/w", "--days", "7", "--expect", "x:7"]).is_none());
        // **Required** (deploy, after #1144): a child run without it would
        // skip the check that bounds every delete.
        assert!(a(&["/w", "--days", "7"]).is_none(), "no --expect: refused");
        assert!(
            a(&["/w", "--days", "0"]).is_none(),
            "0 days would take every build folder"
        );
        assert!(
            a(&["/w", "--days", &u64::MAX.to_string()]).is_none(),
            "nor would days too many to count in seconds"
        );
        assert!(a(&["/w"]).is_none(), "no days");
        assert!(a(&["/w", "/x", "--days", "7"]).is_none(), "two folders");
        assert!(
            a(&["/w", "--days", "7", "--force"]).is_none(),
            "an unknown flag"
        );
    }

    /// **Confined, the child deletes beneath its folder and nothing beside
    /// it, and has no network.** Run in a child copy of this test binary,
    /// since Landlock can't be lifted once applied.
    #[test]
    fn confined_it_can_delete_only_beneath_its_folder() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        let d = scratch("confined");
        std::fs::create_dir_all(d.join("inside/gone")).unwrap();
        std::fs::create_dir_all(d.join("outside/kept")).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "cleanup_child::tests::as_a_confined_child",
                "--ignored",
                "--test-threads=1",
            ])
            .env("VILAGO_CLEAN_TEST_DIR", &d)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                panic!("the confined child didn't end within 60 s");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let out = child.wait_with_output().unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{said}");
        assert!(said.contains("1 passed"), "the child ran no test: {said}");
        assert!(!d.join("inside/gone").exists());
        assert!(d.join("outside/kept").exists());
    }

    #[test]
    #[ignore = "run by confined_it_can_delete_only_beneath_its_folder, in a child"]
    fn as_a_confined_child() {
        let Some(d) = std::env::var_os("VILAGO_CLEAN_TEST_DIR").map(PathBuf::from) else {
            return;
        };
        confine(&d.join("inside")).unwrap();
        let e = std::fs::remove_dir_all(d.join("outside/kept")).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}");
        std::fs::remove_dir_all(d.join("inside/gone")).unwrap();
        assert!(
            std::net::TcpListener::bind("127.0.0.1:0").is_err(),
            "no network"
        );
    }

    /// **A virtual environment is never taken, even tagged** (the final
    /// review, I3): some tools tag the venvs they make, and a venv in daily
    /// use changes no modification time.
    #[test]
    fn a_virtual_environment_is_never_taken_even_tagged() {
        let ws = scratch("venv").join("workspace");
        build_folder(&ws.join("p/.venv"), 30);
        std::fs::write(ws.join("p/.venv/pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        aged(&ws.join("p/.venv"), 30);
        assert!(names(&ws).is_empty(), "{:?}", names(&ws));
    }

    /// **A delete that stops partway keeps the tag** (the final review, I1):
    /// cargo writes `CACHEDIR.TAG` first and never again, so a remnant that
    /// lost its tag would never be chosen again. A locked file stands in for
    /// a kill partway.
    #[test]
    fn a_delete_that_stops_partway_keeps_the_tag() {
        use std::os::unix::fs::PermissionsExt as _;
        if !not_root() {
            return;
        }
        let ws = scratch("tag-last").join("workspace");
        let t = ws.join("p/target");
        build_folder(&t, 30);
        // After the tag, so a delete in creation order reaches the tag first.
        let locked = t.join("zz/locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("f"), b"x").unwrap();
        aged(&t, 30);
        let f = found(&ws, "p/target");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let gone = remove_build_folder(&Root::open(&ws).unwrap(), &f);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(gone.is_err(), "the locked file can't go");
        assert!(tagged(&t), "still tagged, so a later night takes the rest");
        assert!(!t.join("debug").exists(), "and the rest went");
    }

    /// **A link inside a chosen folder is removed as itself**, never
    /// followed (the final review, M12): the shape of `remove_dir_all`'s
    /// old CVE, against the delete's own loop.
    #[test]
    fn a_link_inside_a_chosen_folder_is_removed_and_never_followed() {
        let d = scratch("link-inside");
        let ws = d.join("workspace");
        let t = ws.join("p/target");
        build_folder(&t, 30);
        std::fs::create_dir_all(d.join("outside/kept")).unwrap();
        std::fs::write(d.join("outside/kept/f"), b"x").unwrap();
        std::os::unix::fs::symlink(d.join("outside"), t.join("out")).unwrap();
        std::os::unix::fs::symlink(d.join("outside/kept/f"), t.join("debug/f-link")).unwrap();
        remove_build_folder(&Root::open(&ws).unwrap(), &as_found(&ws, "p/target")).unwrap();
        assert!(!t.exists());
        assert!(d.join("outside/kept/f").exists());
    }

    /// **A folder swapped for a link after the walk takes nothing outside
    /// it** (deploy's review of #1144, C1): a non-member's inbox is inside a
    /// room's folder, and its owner can swap a chosen folder for a link to
    /// the room between the walk and the delete.
    #[test]
    fn a_folder_swapped_for_a_link_after_the_walk_takes_nothing_outside_it() {
        let room = scratch("swap").join("room");
        std::fs::create_dir_all(room.join("docs")).unwrap();
        std::fs::write(room.join("docs/plan.md"), "kept").unwrap();
        let t = room.join("inbox/yuki-x/t");
        build_folder(&t, 30);
        let root = Root::open(&room).unwrap();
        let f = found(&room, "inbox/yuki-x/t");
        std::fs::rename(&t, room.join("inbox/yuki-x/t-was")).unwrap();
        std::os::unix::fs::symlink(&room, &t).unwrap();
        assert!(remove_build_folder(&root, &f).is_err());
        assert_eq!(
            std::fs::read_to_string(room.join("docs/plan.md")).unwrap(),
            "kept"
        );
        assert!(room.join("inbox/yuki-x/t-was/CACHEDIR.TAG").exists());
    }

    /// **A folder replaced after the walk is left alone** (deploy's review of
    /// #1144, C1): only the folder the walk chose is deleted, by its device
    /// and inode, not whatever has its name now.
    #[test]
    fn a_folder_replaced_after_the_walk_is_left_alone() {
        let ws = scratch("replaced").join("workspace");
        let t = ws.join("p/target");
        build_folder(&t, 30);
        let root = Root::open(&ws).unwrap();
        let f = found(&ws, "p/target");
        std::fs::rename(&t, ws.join("p/target-was")).unwrap();
        build_folder(&t, 30);
        std::fs::write(t.join("new.txt"), "new").unwrap();
        assert!(remove_build_folder(&root, &f).is_err());
        assert!(t.join("new.txt").exists());
    }

    /// **A delete cut short is taken again the next night, whatever its
    /// age** (deploy's review of #1144): the delete touched the folder, so
    /// by its age it would wait another week.
    #[test]
    fn a_delete_cut_short_is_taken_again_the_next_night_whatever_its_age() {
        use std::os::unix::fs::PermissionsExt as _;
        if !not_root() {
            return;
        }
        let ws = scratch("cut-short").join("workspace");
        let t = ws.join("p/target");
        build_folder(&t, 30);
        let locked = t.join("zz/locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("f"), b"x").unwrap();
        aged(&t, 30);
        let f = found(&ws, "p/target");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let gone = remove_build_folder(&Root::open(&ws).unwrap(), &f);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(gone.is_err());
        assert_eq!(
            names(&ws),
            ["p/target"],
            "taken again, though the delete touched it today"
        );
    }

    /// **The mark makes nothing old on its own** (deploy, on the fixes for
    /// #1144): only a tagged folder's delete is taken up again.
    #[test]
    fn a_mark_without_a_tag_makes_nothing_old() {
        let ws = scratch("mark-alone").join("workspace");
        std::fs::create_dir_all(ws.join("notes")).unwrap();
        std::fs::write(ws.join("notes").join(DELETING), b"").unwrap();
        let b = ws.join(".agent-browser/browsers/chrome-142.0.1");
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join("chrome"), b"binary").unwrap();
        std::fs::write(b.join(DELETING), b"").unwrap();
        assert!(names(&ws).is_empty(), "{:?}", names(&ws));
    }

    /// **agent-browser's downloads are taken only in the container**
    /// (deploy's review of #1144, I1): on a host, agent-browser runs its own
    /// Chrome, and using it changes no modification time.
    #[test]
    fn agent_browsers_downloads_are_taken_only_in_the_container() {
        let ws = scratch("browsers-host").join("workspace");
        let b = ws.join(".agent-browser/browsers/chrome-140.0.1");
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join("chrome"), b"binary").unwrap();
        aged(&b, 30);
        let on_a_host = chosen(&ws, SystemTime::now(), WEEK, &Options::default()).unwrap();
        assert!(on_a_host.found.is_empty(), "{:?}", on_a_host.found);
        assert_eq!(names(&ws), [".agent-browser/browsers/chrome-140.0.1"]);
    }

    /// **A skipped top-level folder isn't walked** (deploy's review of
    /// #1144, C1): a room's `inbox/` folders are each a place of their own.
    #[test]
    fn a_skipped_top_level_folder_is_not_walked() {
        let room = scratch("skip").join("room");
        build_folder(&room.join("src/p/target"), 30);
        build_folder(&room.join("inbox/yuki-x/target"), 30);
        let l = chosen(
            &room,
            SystemTime::now(),
            WEEK,
            &Options {
                browsers: false,
                skip: vec!["inbox".into()],
            },
        )
        .unwrap();
        let got: Vec<String> = l
            .found
            .iter()
            .map(|f| f.folder.display().to_string())
            .collect();
        assert_eq!(got, ["src/p/target"]);
    }

    /// **A folder that can't be read is counted** (deploy's review of
    /// #1144): it may hold build folders the run didn't say.
    #[test]
    fn a_folder_that_cannot_be_read_is_counted() {
        use std::os::unix::fs::PermissionsExt as _;
        if !not_root() {
            return;
        }
        let ws = scratch("unreadable").join("workspace");
        let closed = ws.join("closed");
        std::fs::create_dir_all(closed.join("p")).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let l = listing(&ws);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(l.unlisted, 1);
    }

    /// **The walk says when it stopped at the cap** (deploy's review of
    /// #1144): there may be more it didn't say.
    #[test]
    fn the_walk_says_when_it_stopped_at_the_cap() {
        let ws = scratch("cap").join("workspace");
        for i in 0..=MAX_FOLDERS {
            let t = ws.join(format!("p{i}/target"));
            std::fs::create_dir_all(&t).unwrap();
            std::fs::write(t.join("CACHEDIR.TAG"), TAG_TEXT).unwrap();
            aged(&t, 30);
        }
        let l = listing(&ws);
        assert!(l.capped);
        assert_eq!(l.found.len(), MAX_FOLDERS);
    }

    /// **A FIFO named like the mark doesn't stall a delete** (deploy's
    /// re-check of #1144, N2): opened to write, with no reader, it would
    /// block for good, and every night after with it.
    #[test]
    fn a_fifo_named_like_the_mark_does_not_stall_a_delete() {
        use std::os::unix::ffi::OsStrExt as _;
        let ws = scratch("fifo-mark").join("workspace");
        let t = ws.join("p/target");
        build_folder(&t, 30);
        let c = CString::new(t.join(DELETING).as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let f = as_found(&ws, "p/target");
        let (tx, rx) = std::sync::mpsc::channel();
        let w = ws.clone();
        std::thread::spawn(move || {
            let r = remove_build_folder(&Root::open(&w).unwrap(), &f).map_err(|e| e.to_string());
            let _ = tx.send(r);
        });
        let done = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the delete stalled on a FIFO");
        assert!(done.is_ok(), "{done:?}");
        assert!(!t.exists());
    }

    /// **A marked folder is judged by its files since the mark** (deploy's
    /// re-check of #1144): taken while nothing in it is newer, left once
    /// something is written into it again.
    #[test]
    fn a_marked_folder_is_left_once_something_is_written_into_it() {
        let ws = scratch("marked").join("workspace");
        let t = ws.join("p/target");
        build_folder(&t, 30);
        std::fs::write(t.join(DELETING), b"").unwrap();
        assert_eq!(
            names(&ws),
            ["p/target"],
            "its files are older than the mark"
        );
        std::fs::write(t.join("debug/deps/new.o"), b"rebuilt").unwrap();
        assert!(names(&ws).is_empty(), "in use again: {:?}", names(&ws));
    }

    /// **An entry gone mid-delete is gone** (deploy's re-check of #1144),
    /// not an error that keeps the tag and the mark.
    #[test]
    fn an_entry_gone_mid_delete_is_gone() {
        let ws = scratch("gone").join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let root = Root::open(&ws).unwrap();
        remove_entry(&root.fd, OsStr::new("not-there"), root.dev, 0).unwrap();
    }

    /// **A marked folder's file counts as new only if it's newer than both
    /// the mark and the week** (deploy, after #1144): a folder rebuilt into
    /// after a cut-short delete is left while that's recent, and taken again
    /// once it's a week old, like any other.
    #[test]
    fn a_marked_folder_rebuilt_more_than_a_week_ago_is_taken() {
        let ws = scratch("marked-old").join("workspace");
        let t = ws.join("p/target");
        build_folder(&t, 30);
        let mark = t.join(DELETING);
        std::fs::write(&mark, b"").unwrap();
        std::fs::File::open(&mark)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(10 * 86_400))
            .unwrap();
        let rebuilt = t.join("debug/deps/rebuilt.o");
        std::fs::write(&rebuilt, b"x").unwrap();
        std::fs::File::open(&rebuilt)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(8 * 86_400))
            .unwrap();
        assert_eq!(
            names(&ws),
            ["p/target"],
            "newer than the mark, but older than the week"
        );
    }
}
