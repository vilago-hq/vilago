//! Replacing a file whole, under a lock, with nothing left behind.
//!
//! **One implementation for every file the harness replaces by rename.** It
//! used to be three: `json::Store`, `config::write_private` and
//! `reauth::write_secret` each wrote a temp, synced it and renamed it, and each
//! carried its own subset of the fixes -- #260 made one clean up on a failed
//! rename, #266 the next, #271 taught one to sweep what a killed writer left.
//! The other two never got the sweep, and they are the two that hold secrets
//! (#270). A fix that lives in one of three copies is how that happens.
//!
//! **The temp write needs a [`Locked`], so it cannot run without the lock.**
//! #271's sweep is only safe because every temp for a file is written while
//! holding that file's exclusive lock: holding it, no other process can be
//! mid-write on any of them, so every one present was left by a writer that
//! died. `deploy` held #271 until a test pinned that `json::Store::replace`
//! stayed private with one caller, since nothing else enforced it. Here the
//! compiler does: [`Locked::replace`] takes `&self`, and the only way to get a
//! `Locked` is [`Locked::take`], which blocks until it has the lock.
//!
//! **What this does not cover: a writer of the same path that skips this
//! module.** It would write its temp without the lock, and a sweep here would
//! delete it between its sync and its rename. So every writer of a path must
//! come through here. Nothing else in the tree writes `.{name}.{pid}.tmp`, and
//! `the_temp_name_is_formed_only_here` keeps it that way (`planner`, reviewing
//! the plan for #270: "the kind of thing that stops being true quietly").

use anyhow::{Context as _, Result};
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

/// An exclusive lock on one file, and the only way to replace it.
///
/// Taken on a **sidecar** `<name>.lock`, not on the file itself, because the
/// file is replaced by rename: `flock` belongs to an open file, and after a
/// rename two writers would be holding locks on two different files, both
/// believing they had the only one. The sidecar is never renamed, so it is the
/// same file for everybody.
///
/// `flock` is per open file description and each lock opens the sidecar
/// afresh, so this excludes other threads and other processes alike -- which
/// matters because `vilago say` and the harness are separate processes.
pub struct Locked {
    path: PathBuf,
    sidecar: File,
}

impl Locked {
    /// Block until this process holds the exclusive lock for `path`.
    pub fn take(path: &Path) -> Result<Self> {
        Self::take_at(path, &lock_path_for(path))
    }

    /// **The lock for a file in a folder a turn can write, kept out of that
    /// folder** (#1003): [`lock_path_outside`], in the folder's parent. The
    /// sidecar beside the file is one the turn can open and hold -- from a
    /// process that outlives the turn -- and [`Locked::take`] then waits for
    /// ever, on whichever thread asked. For a folder whose parent only the
    /// harness writes, as an agent's `config/` is.
    pub fn take_outside(path: &Path) -> Result<Self> {
        let lock = lock_path_outside(path)
            .with_context(|| format!("no folder above {} to lock it in", path.display()))?;
        Self::take_at(path, &lock)
    }

    fn take_at(path: &Path, lock: &Path) -> Result<Self> {
        // **Not through a link** (#457): the sidecar can sit in a directory
        // a turn writes -- an agent's `config/`, a person's `calendar/` -- and
        // a link there to a FIFO would hang the writer. A link is refused
        // with ELOOP instead.
        use std::os::unix::fs::OpenOptionsExt;
        let sidecar = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW)
            .open(lock)
            .with_context(|| format!("open {}", lock.display()))?;
        // Blocking: a writer that gave up would have to drop its change, and
        // these files hold pass marks, ring pointers and credentials that
        // nothing re-derives.
        if unsafe { libc::flock(sidecar.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("lock {}", lock.display()));
        }
        Ok(Self {
            path: path.to_path_buf(),
            sidecar,
        })
    }

    /// The file this lock is for.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Replace the file with `bytes`, in a way nothing can catch half-done.
    ///
    /// The bytes go to `.{name}.{pid}.tmp` in the same directory, are synced
    /// to the device, and are renamed over the file in one step the filesystem
    /// cannot show partially. Writing in place would let a reader -- or a
    /// crash -- see a truncated file.
    ///
    /// `mode`, when given, is set on the temp before the rename, so the file
    /// never exists in place with wider permissions than asked for. It is set
    /// after opening as well as at creation: creation modes are filtered by
    /// the umask, and only apply to a file that did not already exist.
    ///
    /// Temps left by a writer killed before its rename are swept first -- see
    /// [`sweep_stranded`]. A failure removes this call's own temp, including a
    /// failure of the rename itself (#260, #266).
    pub fn replace(&self, bytes: &[u8], mode: Option<u32>) -> Result<()> {
        write_and_rename(&self.path, bytes, mode)
    }

    /// **Move the file aside, keeping its bytes** (#676): renamed to
    /// `<name>.unreadable-<nanoseconds>` beside it, and that path returned.
    /// For a store this build cannot read, before it is replaced with a value
    /// that does not hold what the file held. Under this lock, so no other
    /// writer is between the caller's read and the rename.
    pub fn keep_aside(&self) -> Result<PathBuf> {
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let aside = self
            .path
            .with_file_name(format!("{}.unreadable-{at}", file_name(&self.path)));
        std::fs::rename(&self.path, &aside).with_context(|| {
            format!(
                "moving {} aside to {}",
                self.path.display(),
                aside.display()
            )
        })?;
        Ok(aside)
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        unsafe { libc::flock(self.sidecar.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// **Create the temp: a new file, never one that is there** (#457).
///
/// The harness writes into directories turns can write, and the temp's name
/// is predictable -- a turn reads the harness's pid from /proc -- so a link
/// planted there was followed: `deploy` MEASURED the file it pointed at
/// truncated, overwritten and chmodded 0644. `create_new` refuses anything
/// already at the name, a link included, and `O_NOFOLLOW` refuses a link
/// outright. Something planted since the sweep is removed -- the link, not
/// what it points at -- and the create tried once more; planted again, the
/// create fails rather than follows.
fn create_temp(tmp: &Path, mode: Option<u32>) -> std::io::Result<File> {
    let open = || {
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = OpenOptions::new();
        opts.write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW);
        if let Some(m) = mode {
            opts.mode(m);
        }
        opts.open(tmp)
    };
    match open() {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(tmp);
            open()
        }
        other => other,
    }
}

/// The write every holder of a file's lock shares: temp, sync, rename.
///
/// **Its caller holds the lock every writer of `path` takes** -- a [`Locked`]
/// sidecar, or the append lock [`crate::jsonl::Appender::rewrite`] holds on
/// the data file itself. That is what makes [`sweep_stranded`] safe here.
fn write_and_rename(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = file_name(path);
    sweep_stranded(dir, name);
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let put = (|| -> Result<()> {
        let mut f = create_temp(&tmp, mode).with_context(|| format!("create {}", tmp.display()))?;
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(m))
                .with_context(|| format!("set the mode of {}", tmp.display()))?;
        }
        let wrote = f
            .write_all(bytes)
            .and_then(|()| f.sync_all())
            .with_context(|| format!("write {}", tmp.display()));
        // Closed before the rename either way; the sync has happened.
        drop(f);
        wrote?;
        std::fs::rename(&tmp, path).with_context(|| format!("put {} in place", path.display()))
    })();
    if let Err(e) = put {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// **Replace `path` for a caller already holding the lock every writer of it
/// takes**, when that lock is not a [`Locked`] sidecar: a
/// [`crate::jsonl::Appender`] file, whose appends lock the data file itself
/// (#317). The same temp name, sync, sweep and rename as [`Locked::replace`];
/// taking a sidecar lock here as well would exclude nobody who appends.
pub(crate) fn replace_holding(path: &Path, bytes: &[u8]) -> Result<()> {
    write_and_rename(path, bytes, None)
}

/// Lock `path`, replace it with `bytes` at `mode`, and unlock.
///
/// For a writer that does not read the file first. One that reads, changes and
/// writes back holds a [`Locked`] across all three, as `json::Store::update`
/// does -- taking the lock only for the write would let another writer's
/// change land between the read and the replace and be lost.
pub fn replace(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    Locked::take(path)?.replace(bytes, mode)
}

/// [`replace`] for a file in a folder a turn can write, under
/// [`Locked::take_outside`] (#1003).
pub fn replace_outside(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()> {
    Locked::take_outside(path)?.replace(bytes, mode)
}

/// **Moves an SQLite database aside with its journal** (#1043): `path`, and
/// the `-wal` and `-shm` SQLite keeps beside it, renamed to `<path>.aside`,
/// `.aside-wal` and `.aside-shm`, replacing an older aside copy. For a
/// database the store can't use, which it rebuilds from the JSONL files.
///
/// **The journal files move with it**, to the names SQLite looks for beside
/// the aside copy: left behind, the new file would read them as its own. It
/// is here because this is the one file that renames (#356), though nothing
/// is renamed into `path`: a missing file is skipped, not an error.
pub fn set_aside_with_journal(path: &Path) -> Result<()> {
    let with = |suffix: &str| {
        let mut s = path.as_os_str().to_owned();
        s.push(suffix);
        PathBuf::from(s)
    };
    for suffix in ["", "-wal", "-shm"] {
        let from = with(suffix);
        let to = with(&format!(".aside{suffix}"));
        match std::fs::remove_file(&to) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("remove {}", to.display())),
        }
        match std::fs::rename(&from, &to) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("rename {} to {}", from.display(), to.display()))
            }
        }
    }
    Ok(())
}

/// **Moves `path` to `to`, keeping its bytes** (#971 F-f): for a store this
/// build can read none of, under the store's own lock, which its caller holds
/// ([`crate::jsonl::Appender::set_aside_unreadable`]). Here because this is
/// the one file that renames (#356); nothing is renamed into a file's place.
pub fn move_aside(path: &Path, to: &Path) -> Result<()> {
    std::fs::rename(path, to)
        .with_context(|| format!("move {} aside to {}", path.display(), to.display()))
}

/// **The locks [`Locked::take_outside`] kept for files in `dir`, removed**,
/// for a folder made for one use and now gone, whose locks would otherwise
/// stay in its parent for good (#1003's review). Only `.{folder}-*` lock
/// files; best effort.
pub fn remove_outside_locks(dir: &Path) {
    let (Some(parent), Some(folder)) = (dir.parent(), dir.file_name().and_then(|n| n.to_str()))
    else {
        return;
    };
    let prefix = format!(".{folder}-");
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for e in entries.flatten() {
        if let Ok(n) = e.file_name().into_string() {
            if n.starts_with(&prefix) && n.ends_with(".vilago-lock") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// **Where [`Locked::take_outside`] keeps the lock for `path`**:
/// `.{folder}-{name}.vilago-lock` in the parent of `path`'s folder, so
/// `h/yuki/j1/config/.claude.json` is locked at
/// `h/yuki/j1/.config-.claude.json.vilago-lock`.
pub fn lock_path_outside(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    let folder = dir.file_name()?.to_str()?;
    Some(
        dir.parent()?
            .join(format!(".{folder}-{}.vilago-lock", file_name(path))),
    )
}

/// **Where the lock for `path` lives: `.{name}.vilago-lock` beside it** (#356).
///
/// Not `{name}.lock`, which it was. That is proper-lockfile's convention, and
/// the Claude Code CLI uses it for its own lock on `.claude.json` -- as a
/// DIRECTORY, made with `mkdir`. A regular file of ours at that path makes the
/// CLI's `mkdir` fail with `EEXIST`, and once the file is older than its ten-
/// second staleness, its `rmdir` fail with `ENOTDIR`; it then writes unlocked
/// for good (deploy, reading the CLI 2.1.281 bundle, on PR #372). A name in
/// our own namespace collides with nobody's convention.
///
/// Appended to the whole name, not set as an extension: `with_extension` on a
/// cursor file with no extension would give `wake-cursor..lock`.
pub fn lock_path_for(path: &Path) -> PathBuf {
    let name = file_name(path);
    path.with_file_name(format!(".{name}.vilago-lock"))
}

fn file_name(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
}

/// Remove temps left in `dir` by a writer of `name` killed before its rename.
///
/// **The lock decides what is garbage, not the pid.** This runs only from
/// [`write_and_rename`], whose caller holds the lock every writer of `name`
/// takes, and every temp for `name` is written there under that lock. Holding it, no other process
/// can be mid-write on any of them: every one present is stranded, whichever
/// pid wrote it and whether or not that pid has since been reused. So pid reuse
/// and a container's pid namespace restarting at 1 -- #265's open questions --
/// never have to be answered.
///
/// MEASURED 2026-09-24: `~/.vilago/.sessions.json.2301543.tmp`, complete and
/// parseable, with the mtime of the second systemd stopped the service --
/// killed between the sync and the rename, where no cleanup can run. For a
/// file written at 0600 the same stray is a second copy of a secret.
///
/// Best effort: a temp that cannot be removed waits for the next write rather
/// than failing this one. MEASURED: listing `~/.vilago` (50 entries) is about
/// 18µs, against the sync every replace already pays.
fn sweep_stranded(dir: &Path, name: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if e.file_name()
            .to_str()
            .is_some_and(|f| is_stranded_temp_of(name, f))
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Whether `file` is a temp [`Locked::replace`] writes for the file `store`.
///
/// Exactly `.` + name + `.` + ASCII digits + `.tmp`. The all-digits middle is
/// what stops a file named `a` touching `.a.json.123.tmp`, which belongs to the
/// file named `a.json`, and it never matches the `.lock` sidecar.
fn is_stranded_temp_of(store: &str, file: &str) -> bool {
    file.strip_prefix('.')
        .and_then(|f| f.strip_prefix(store))
        .and_then(|f| f.strip_prefix('.'))
        .and_then(|f| f.strip_suffix(".tmp"))
        .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()))
}

/// **No link, anywhere on the way** (#574): what every resolution of an
/// agent's path uses. `RESOLVE_NO_SYMLINKS` refuses a link at ANY component,
/// not only the last as `O_NOFOLLOW` does, and `RESOLVE_NO_MAGICLINKS` refuses
/// `/proc/<pid>/fd` paths, which name whatever that descriptor holds now.
const NO_LINKS: u64 = libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_MAGICLINKS;

/// `openat2`, which resolves a path under the rules in `resolve` and in one
/// step, so nothing can be swapped between a check and the open (Linux 5.6).
fn openat2(
    dirfd: std::os::fd::RawFd,
    path: &Path,
    flags: i32,
    mode: u32,
    resolve: u64,
) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (flags | libc::O_CLOEXEC) as u64;
    how.mode = mode as u64;
    how.resolve = resolve;
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            dirfd,
            c.as_ptr(),
            &how as *const libc::open_how,
            std::mem::size_of::<libc::open_how>(),
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as i32) })
}

/// The directory a relative path is resolved beneath. `root` itself is the
/// harness's choice -- a workspace, a room's folder, or a pinned inbox's
/// `/proc/self/fd` path -- so it is followed; nothing under it is.
fn open_root(root: &Path) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(root.as_os_str().as_bytes())?;
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) })
}

fn regular(f: File, what: &Path) -> std::io::Result<File> {
    if !f.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", what.display()),
        ));
    }
    Ok(f)
}

/// **An agent's file, opened for reading beneath `root` with no link on the
/// way** (#574): `rel` is resolved inside `root` and may not cross a link at
/// any component, nor climb out. A regular file only, and `O_NONBLOCK` so a
/// planted FIFO cannot block the open.
pub fn open_regular_beneath(root: &Path, rel: &Path) -> std::io::Result<File> {
    let r = open_root(root)?;
    let fd = openat2(
        r.as_raw_fd(),
        rel,
        libc::O_RDONLY | libc::O_NONBLOCK,
        0,
        libc::RESOLVE_BENEATH | NO_LINKS,
    )?;
    regular(File::from(fd), rel)
}

/// All of an agent's file, read as [`open_regular_beneath`] opens it.
pub fn read_beneath(root: &Path, rel: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut out = Vec::new();
    open_regular_beneath(root, rel)?.read_to_end(&mut out)?;
    Ok(out)
}

/// **A directory beneath `root`, opened with no link on the way**: for
/// listing it through its `/proc/self/fd` path.
pub fn open_dir_beneath(root: &Path, rel: &Path) -> std::io::Result<Dir> {
    let r = open_root(root)?;
    let fd = openat2(
        r.as_raw_fd(),
        rel,
        libc::O_RDONLY | libc::O_DIRECTORY,
        0,
        libc::RESOLVE_BENEATH | NO_LINKS,
    )?;
    Ok(Dir(fd))
}

/// **A file beneath `root` removed, with no link on the way to it** (j2's 5
/// on #2095): its directory opened beneath the root as
/// [`open_dir_beneath`] opens one, then its name unlinked there. The name
/// itself goes, a link or not, never what a link points at.
pub fn remove_beneath(root: &Path, rel: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let bad = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a file's path beneath the root", rel.display()),
        )
    };
    if rel
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(bad());
    }
    let name = rel.file_name().ok_or_else(bad)?;
    let parent = rel.parent().unwrap_or(Path::new(""));
    let mut dir = open_root(root)?;
    if !parent.as_os_str().is_empty() {
        dir = openat2(
            dir.as_raw_fd(),
            parent,
            libc::O_PATH | libc::O_DIRECTORY,
            0,
            libc::RESOLVE_BENEATH | NO_LINKS,
        )?;
    }
    let c = std::ffi::CString::new(name.as_bytes())?;
    if unsafe { libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), 0) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// **An agent's file, created or truncated beneath `root`, with every
/// directory on the way made one at a time and none of them a link** (#574).
/// Each directory is made with `mkdirat` in the one before it and then opened
/// beneath it; a link at any of them, or at the file, refuses.
pub fn create_beneath(root: &Path, rel: &Path) -> std::io::Result<File> {
    use std::os::unix::ffi::OsStrExt;
    // **Only plain names, and anything else refused, not dropped** (#584).
    // Dropping them made `a/../b` create `a/b`, and `/etc/x` create `etc/x`
    // beneath the root: somewhere other than the path named, with no error.
    // (`Path::components` already folds away a `.` that is not first.)
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    for c in rel.components() {
        match c {
            std::path::Component::Normal(n) => parts.push(n),
            other => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "{} is not a path beneath the root: it has {:?}",
                        rel.display(),
                        other.as_os_str()
                    ),
                ));
            }
        }
    }
    let mut dir = open_root(root)?;
    let Some((file, parents)) = parts.split_last() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "no file name",
        ));
    };
    for p in parents {
        let c = std::ffi::CString::new(p.as_bytes())?;
        if unsafe { libc::mkdirat(dir.as_raw_fd(), c.as_ptr(), 0o755) } < 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EEXIST) {
                return Err(e);
            }
        }
        dir = openat2(
            dir.as_raw_fd(),
            Path::new(p),
            libc::O_PATH | libc::O_DIRECTORY,
            0,
            libc::RESOLVE_BENEATH | NO_LINKS,
        )?;
    }
    // **A regular file only, and a FIFO never waited on** (#1003). The name
    // is in a folder a turn can write, and opening a FIFO for writing waits
    // for a reader -- on an async worker, for ever. With `O_NONBLOCK` one with
    // no reader refuses (`ENXIO`), and anything but a regular file is refused
    // before a byte is written.
    let fd = openat2(
        dir.as_raw_fd(),
        Path::new(file),
        libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_NONBLOCK,
        0o644,
        libc::RESOLVE_BENEATH | NO_LINKS,
    )?;
    regular(File::from(fd), rel)
}

/// **Folders made beneath `root`, one at a time, none of them a link**
/// (deploy, 2026-10-24): each is made with `mkdirat` in the one before it and
/// then opened beneath it with no link on the way, as [`create_beneath`]
/// makes a file's folders. A link at any of them, a file, or a path that
/// leaves `root` refuses, and nothing is made where a link points. One there
/// already is kept. The last is returned, opened: what is written in it through
/// that handle stays in it, whatever is put at its path afterwards (deploy's
/// review of #1220).
pub fn make_dirs_beneath(root: &Path, rel: &Path) -> std::io::Result<Dir> {
    use std::os::unix::ffi::OsStrExt;
    let mut dir = open_root(root)?;
    for c in rel.components() {
        let std::path::Component::Normal(p) = c else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "{} is not a path beneath the root: it has {:?}",
                    rel.display(),
                    c.as_os_str()
                ),
            ));
        };
        let name = std::ffi::CString::new(p.as_bytes())?;
        if unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o755) } < 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EEXIST) {
                return Err(e);
            }
        }
        dir = openat2(
            dir.as_raw_fd(),
            Path::new(p),
            libc::O_RDONLY | libc::O_DIRECTORY,
            0,
            libc::RESOLVE_BENEATH | NO_LINKS,
        )?;
    }
    Ok(Dir(dir))
}

/// [`create_beneath`], then `bytes` written into it.
pub fn write_beneath(root: &Path, rel: &Path, bytes: &[u8]) -> std::io::Result<()> {
    create_beneath(root, rel)?.write_all(bytes)
}

/// **The real path of a file this process has open**, read back from
/// `/proc/self/fd`: what a later open should reach, recorded from the file
/// that was actually opened rather than from the name that was asked for.
pub fn real_path(f: &File) -> std::io::Result<PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{}", f.as_raw_fd()))
}

/// **A file opened by an absolute path with no link anywhere on it** (#574):
/// for a path recorded as [`real_path`] gave it, opened later -- after a turn
/// -- when any directory on it may since have been replaced by a link. A
/// `/proc/self/fd` path is refused too (`RESOLVE_NO_MAGICLINKS`). A regular
/// file only.
pub fn open_regular_resolved(abs: &Path) -> std::io::Result<File> {
    if !abs.is_absolute() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not an absolute path", abs.display()),
        ));
    }
    let fd = openat2(
        libc::AT_FDCWD,
        abs,
        libc::O_RDONLY | libc::O_NONBLOCK,
        0,
        NO_LINKS,
    )?;
    regular(File::from(fd), abs)
}

/// **A directory opened without following a link at its name, and written
/// only through that handle** (#542).
///
/// For a directory a turn can write, such as a workspace's `.tmp`: a link
/// planted at the directory's name refuses the open (`O_NOFOLLOW`), and every
/// name inside it is resolved against the handle, never by path again, so
/// swapping the directory for a link after the open reaches nothing.
#[derive(Debug)]
pub struct Dir(std::os::fd::OwnedFd);

impl Dir {
    /// Open `path`, refusing it if it is a link rather than a directory.
    pub fn open_nofollow(path: &Path) -> std::io::Result<Dir> {
        use std::os::fd::FromRawFd;
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        let fd = unsafe {
            libc::open(
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Dir(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) }))
    }

    fn name(name: &str) -> std::io::Result<std::ffi::CString> {
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{name:?} is not a plain file name"),
            ));
        }
        Ok(std::ffi::CString::new(name)?)
    }

    /// **Create `name` in this directory: a new file, never one that is
    /// there** -- `O_CREAT | O_EXCL | O_NOFOLLOW`, so a link or a file planted
    /// at the name refuses the create rather than being written through.
    pub fn create_new(&self, name: &str, mode: u32) -> std::io::Result<File> {
        use std::os::fd::FromRawFd;
        let c = Self::name(name)?;
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                c.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                mode as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    /// **The directory `name` in this one, made if it is not there, and opened
    /// without following a link** (#570): `mkdirat`, then `openat` with
    /// `O_DIRECTORY | O_NOFOLLOW`. A link planted at the name -- to anywhere,
    /// or nowhere -- refuses the open rather than being walked through.
    pub fn open_dir(&self, name: &str) -> std::io::Result<Dir> {
        use std::os::fd::FromRawFd;
        let c = Self::name(name)?;
        if unsafe { libc::mkdirat(self.0.as_raw_fd(), c.as_ptr(), 0o755) } < 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EEXIST) {
                return Err(e);
            }
        }
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Dir(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) }))
    }

    /// **`name` here as a folder of this directory's own** (deploy's review of
    /// #1220): made if missing. Anything else at the name -- a link, dangling
    /// or not, or a file -- is first renamed to `aside` in this directory, as
    /// itself (`renameat2`, never replacing what is at `aside`), and `aside` is
    /// returned. Nothing is followed, and nothing is deleted.
    pub fn folder_here(&self, name: &str, aside: &str) -> std::io::Result<(Dir, Option<String>)> {
        let c = Self::name(name)?;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let there = unsafe {
            libc::fstatat(
                self.0.as_raw_fd(),
                c.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } == 0;
        let moved = if there && st.st_mode & libc::S_IFMT != libc::S_IFDIR {
            let a = Self::name(aside)?;
            let r = unsafe {
                libc::renameat2(
                    self.0.as_raw_fd(),
                    c.as_ptr(),
                    self.0.as_raw_fd(),
                    a.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            };
            if r < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Some(aside.to_string())
        } else {
            None
        };
        Ok((self.open_dir(name)?, moved))
    }

    /// **A path that reaches this directory through its handle**:
    /// `/proc/self/fd/N`. Every path under it resolves from the directory the
    /// handle holds, so a link planted afterwards at any name on the way to it
    /// changes nothing (#570). Only this process can use it, and only while
    /// the handle is open: a child keeps it until `exec`, which is enough for
    /// `current_dir`, and a Landlock rule is made from it in this process.
    pub fn fd_path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }

    /// **Open `name` in this directory for reading: a regular file, never
    /// through a link** (#566). `O_NOFOLLOW` refuses a link at the name, and
    /// `O_NONBLOCK` keeps a FIFO planted there from blocking the open; anything
    /// but a regular file is then refused.
    pub fn open_read(&self, name: &str) -> std::io::Result<File> {
        use std::os::fd::FromRawFd;
        let c = Self::name(name)?;
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let f = unsafe { File::from_raw_fd(fd) };
        if !f.metadata()?.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{name} is not a regular file"),
            ));
        }
        Ok(f)
    }

    /// **An unnamed file in this directory** (`O_TMPFILE`), for a write that
    /// is only ever named by an explicit later step (#832): a crash leaves
    /// nothing behind, because the file has no name until it is linked.
    /// `NotTmpFile` tells the caller to fall back when the filesystem refuses
    /// `O_TMPFILE` (`EOPNOTSUPP`, or `EISDIR` on old kernels).
    pub fn tmpfile(&self, mode: u32) -> std::result::Result<File, (std::io::Error, bool)> {
        use std::os::fd::FromRawFd;
        let flags = libc::O_WRONLY | libc::O_TMPFILE | libc::O_CLOEXEC;
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                c".".as_ptr(),
                flags,
                mode as libc::c_uint,
            )
        };
        if fd < 0 {
            let e = std::io::Error::last_os_error();
            // `supported` says whether the failure is the FILESYSTEM's
            // (`EOPNOTSUPP`, `EISDIR`) rather than this directory's.
            let supported = matches!(
                e.raw_os_error(),
                Some(libc::EOPNOTSUPP) | Some(libc::EISDIR)
            );
            return Err((e, supported));
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    /// **Name the open file `name` in this directory, never replacing what is
    /// there** (#832): `linkat` from `/proc/self/fd/N`, which needs no
    /// capability (the same procfs `fd_path` already relies on) and refuses
    /// an existing target, so no-replace is native. What gets the name is the
    /// inode that was written and fsynced, whatever happens to the names in
    /// between.
    pub fn link_as(&self, f: &File, name: &str) -> std::io::Result<()> {
        let c = Self::name(name)?;
        let src = std::ffi::CString::new(format!("/proc/self/fd/{}", f.as_raw_fd()))?;
        if unsafe {
            libc::linkat(
                libc::AT_FDCWD,
                src.as_ptr().cast(),
                self.0.as_raw_fd(),
                c.as_ptr(),
                libc::AT_SYMLINK_FOLLOW,
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// **fsync the directory itself**, so names linked into it survive a
    /// crash (LLD §5 step 5).
    pub fn sync(&self) -> std::io::Result<()> {
        if unsafe { libc::fsync(self.0.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// The raw handle, for a caller that needs a syscall this type does not
    /// carry (`fstatvfs` in #832).
    pub fn as_raw_fd(&self) -> i32 {
        self.0.as_raw_fd()
    }

    /// **Replace `name` in this directory with `bytes`, at `mode`, through
    /// this handle** (#1000): a temp made new here, synced, and renamed over
    /// `name` with `renameat` -- every step against the handle, so a link
    /// swapped in for the directory after it was opened reaches nothing, and
    /// none at the name or the temp's is followed. No lock: for a writer that
    /// is already alone, as a sync holding its account's lock is.
    pub fn replace(&self, name: &str, bytes: &[u8], mode: u32) -> std::io::Result<()> {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt as _;
        let to = Self::name(name)?;
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let (tmp, mut f) = loop {
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // Not `.tmp`: that is the sweep's, for writers under a lock.
            let tmp = format!(".{name}.replacing-{n}-{}", std::process::id());
            match self.create_new(&tmp, mode) {
                Ok(f) => break (tmp, f),
                // Something planted at the name: the next one.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n % 1000 != 999 => {
                    continue
                }
                Err(e) => return Err(e),
            }
        };
        let put = (|| {
            f.write_all(bytes)?;
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
            f.sync_all()?;
            let from = Self::name(&tmp)?;
            if unsafe {
                libc::renameat(
                    self.0.as_raw_fd(),
                    from.as_ptr(),
                    self.0.as_raw_fd(),
                    to.as_ptr(),
                )
            } < 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        })();
        if put.is_err() {
            let _ = self.remove(&tmp);
        }
        put
    }

    /// Remove `name` from this directory -- a link itself, never what it
    /// points at.
    pub fn remove(&self, name: &str) -> std::io::Result<()> {
        let c = Self::name(name)?;
        if unsafe { libc::unlinkat(self.0.as_raw_fd(), c.as_ptr(), 0) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// **Remove the entries named `prefix...suffix` last changed more than
    /// `age` ago**, returning how many went. Each is looked at with
    /// `fstatat(AT_SYMLINK_NOFOLLOW)` and removed with `unlinkat`, so a link is
    /// judged and removed as itself, and nothing it points at is touched.
    /// Directories are left alone.
    pub fn remove_older_than(
        &self,
        prefix: &str,
        suffix: &str,
        age: std::time::Duration,
    ) -> std::io::Result<usize> {
        let fd = self.0.as_raw_fd();
        let cutoff = std::time::SystemTime::now()
            .checked_sub(age)
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        // Listed through the handle itself, not the path it was opened at.
        let mut gone = 0;
        for entry in std::fs::read_dir(format!("/proc/self/fd/{fd}"))? {
            let Ok(entry) = entry else { continue };
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !name.starts_with(prefix) || !name.ends_with(suffix) {
                continue;
            }
            let Ok(c) = Self::name(&name) else { continue };
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstatat(fd, c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } < 0 {
                continue;
            }
            if st.st_mode & libc::S_IFMT == libc::S_IFDIR || st.st_mtime >= cutoff {
                continue;
            }
            if unsafe { libc::unlinkat(fd, c.as_ptr(), 0) } == 0 {
                gone += 1;
            }
        }
        Ok(gone)
    }
}

/// Write `contents` to `path` so that a crash cannot leave half a file behind.
///
/// Through `vilago_core::atomic`: an exclusive lock on a `<name>.lock`
/// sidecar, a temporary file in the same directory, `sync_all`, then renamed
/// over the target.
///
/// **Under a lock, so a killed write leaves no copy of the key (#270).** This
/// used to write `.{name}.{pid}.tmp` with no lock and no sweep. A kill between
/// the sync and the rename left that temp for ever -- mode 600, holding every
/// byte, and for a key file that is a second copy of the secret, one more per
/// kill. `atomic::Locked::replace` sweeps such temps before it writes, which is
/// safe only because every writer of the path holds the same lock; this
/// function is how the two callers in `setup.rs` write, and the harness never
/// writes `config.toml` (`planner`, on #270).
///
/// **What actually makes the result 600**, because the comment that used to be
/// here named the wrong line and a mutation sweep caught it:
///
/// - `OpenOptions::mode(0o600)` is masked by the umask like any other create.
///   MEASURED 2026-09-23: under `umask 0277` it produces 0400, not 0600.
/// - Setting the mode after opening is therefore load-bearing, and is the only
///   thing that makes the mode independent of whatever umask the caller
///   inherited. It is now done inside `atomic::Locked::replace`, for every
///   caller that asks for a mode.
/// - `rename` replaces the directory entry, so the file that ends up at `path`
///   IS the temp file, carrying the temp file's mode. MEASURED the same day:
///   renaming a 0600 file over a 0644 one leaves 0600.
///
/// A file that was already there with a looser mode does not keep it -- but
/// not because the mode is reasserted afterwards. It does not keep it because
/// it is gone, replaced inode and all. A `set_mode(path, 0o600)` used to
/// follow the rename with that reason written beside it; it could not change
/// anything under any umask, and deleting it left every test green.
///
/// **It writes `contents.trim()` and one `\n`, not `contents` verbatim.** That
/// came from the key-file caller, where a stray newline in what the operator
/// pasted becomes a bearer token the server rejects. It is kept because the
/// other caller wants it too -- a `config.toml` ending in exactly one newline
/// -- but it means this is not a general `fs::write`, and a caller with
/// significant leading or trailing whitespace needs a different function.
///
/// **This was `setup::write_private`, used for key files, while `config.toml`
/// was written with a plain `fs::write` eight lines away.** Same shape, one
/// file over -- and the consequence is worse for the config than for a key: a
/// truncated `config.toml` is one the harness refuses to parse, and it then
/// restart-loops while reading as `active (auto-restart)`. Moved here and used
/// for both, so the next file that needs writing safely has one function to
/// find rather than a choice between two.
pub fn write_private(path: &Path, contents: &str) -> Result<()> {
    let mut bytes = contents.trim().as_bytes().to_vec();
    bytes.push(b'\n');
    crate::atomic::replace(path, &bytes, Some(0o600))
}

#[cfg(unix)]
pub fn set_mode(p: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
        .with_context(|| format!("chmod {mode:o} {}", p.display()))
}

#[cfg(not(unix))]
pub fn set_mode(_p: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp() -> PathBuf {
        crate::test_support::scratch("vilago-atomic")
    }

    /// A file only the test can read, which a replace must never reach.
    fn a_victim(dir: &Path) -> PathBuf {
        let v = dir.join("victim.toml");
        std::fs::write(&v, "VICTIM ORIGINAL").unwrap();
        std::fs::set_permissions(&v, std::fs::Permissions::from_mode(0o600)).unwrap();
        v
    }

    fn untouched(v: &Path) {
        assert_eq!(std::fs::read_to_string(v).unwrap(), "VICTIM ORIGINAL");
        assert_eq!(
            std::fs::metadata(v).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// **The temp is created new, never through a link** (#457): a link
    /// planted at its name is removed and a file of its own made there, and
    /// the file the link pointed at keeps its contents and its mode. Tested at
    /// the create itself, because `write_and_rename` sweeps a link planted
    /// before it is called -- a plant-then-replace test passes on the old
    /// create-and-truncate too (`deploy`, reviewing #456).
    #[test]
    fn the_temp_is_created_new_and_never_through_a_link() {
        let dir = tmp();
        let victim = a_victim(&dir);
        let planted = dir.join(".khal.conf.1.tmp");
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        let mut f = create_temp(&planted, Some(0o644)).unwrap();
        f.write_all(b"KHAL").unwrap();
        drop(f);
        untouched(&victim);
        let meta = std::fs::symlink_metadata(&planted).unwrap();
        assert!(meta.file_type().is_file(), "{meta:?}");
        assert_eq!(meta.permissions().mode() & 0o777, 0o644);
        assert_eq!(std::fs::read(&planted).unwrap(), b"KHAL");
    }

    /// **A turn that keeps planting the link never reaches the victim**:
    /// deploy's probe, which won on its first try before #457. A replace may
    /// fail while the link keeps coming back; the victim never changes.
    #[test]
    fn a_link_planted_over_and_over_never_reaches_the_victim() {
        let dir = tmp();
        let victim = a_victim(&dir);
        let agent = dir.join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let target = agent.join("khal.conf");
        let pid = std::process::id();
        let planted = agent.join(format!(".khal.conf.{pid}.tmp"));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let planter = {
            let (stop, victim, planted) = (stop.clone(), victim.clone(), planted.clone());
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = std::os::unix::fs::symlink(&victim, &planted);
                }
            })
        };
        for i in 0..300 {
            let _ = Locked::take(&target)
                .and_then(|l| l.replace(format!("KHAL {i}").as_bytes(), Some(0o644)));
            untouched(&victim);
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        planter.join().unwrap();
        untouched(&victim);
    }

    /// **A link at the lock's name is refused**, not followed: it could
    /// point at a FIFO and hang the writer.
    #[test]
    fn a_link_at_the_lock_name_is_refused() {
        let dir = tmp();
        let victim = a_victim(&dir);
        let target = dir.join("khal.conf");
        std::os::unix::fs::symlink(&victim, lock_path_for(&target)).unwrap();
        assert!(Locked::take(&target).is_err());
        untouched(&victim);
    }

    /// **What must NOT be swept is the point of this table.** A sweep that
    /// deletes files does its damage on the names it wrongly matches.
    #[test]
    fn only_this_files_own_pid_temps_are_recognised() {
        assert!(is_stranded_temp_of(
            "sessions.json",
            ".sessions.json.2301543.tmp"
        ));
        assert!(is_stranded_temp_of("wake-cursor", ".wake-cursor.7.tmp"));
        for (store, file, why) in [
            ("s.json", "s.json", "the file itself"),
            ("s.json", "s.json.lock", "the lock sidecar"),
            ("s.json", ".s.json.lock", "a dotted lock"),
            (
                "s.json",
                ".s.json.vilago-lock",
                "the lock sidecar, as it is named now",
            ),
            ("s.json", ".s.json.tmp", "no pid"),
            ("s.json", ".s.json..tmp", "an empty pid"),
            ("s.json", ".s.json.12a.tmp", "a pid that is not digits"),
            ("s.json", "s.json.123.tmp", "no leading dot"),
            ("s.json", ".s.json.123.tmp.bak", "not ending in .tmp"),
            ("s.json", ".s.json.123", "no .tmp at all"),
            ("s.json", ".other.json.123.tmp", "another file's temp"),
            (
                "a",
                ".a.json.123.tmp",
                "a name that is a prefix of another's",
            ),
            (
                "claude-oauth-token",
                ".claude-oauth-token.renewing",
                "the old token temp",
            ),
        ] {
            assert!(
                !is_stranded_temp_of(store, file),
                "{why}: {store} matched {file}"
            );
        }
    }

    /// On a real directory: the stranded temp goes, everything else stays,
    /// and the write it rode along with lands.
    #[test]
    fn a_replace_clears_a_temp_stranded_by_a_killed_writer() {
        let d = tmp();
        let path = d.join("sessions.json");
        std::fs::write(&path, "before").unwrap();
        let stranded = d.join(".sessions.json.2301543.tmp");
        std::fs::write(&stranded, "half-finished").unwrap();
        let untouched = [
            ".other.json.2301543.tmp",
            ".sessions.json.notes",
            ".sessions.json.12a.tmp",
        ];
        for f in untouched {
            std::fs::write(d.join(f), "x").unwrap();
        }
        replace(&path, b"after", None).unwrap();
        assert!(!stranded.exists(), "the stranded temp survived");
        for f in untouched {
            assert!(
                d.join(f).exists(),
                "the sweep removed {f}, which is not its to remove"
            );
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after");
    }

    /// **A secret written at 0600 is never visible wider, and leaves no copy.**
    ///
    /// The case #270 exists for. A stray from a killed writer at 0600 is swept
    /// the next time the same file is written, rather than staying as a second
    /// copy of the key for ever.
    #[test]
    fn a_private_write_is_0600_and_sweeps_a_stray_copy_of_the_secret() {
        let d = tmp();
        let path = d.join("openrouter");
        let stray = d.join(".openrouter.99999.tmp");
        std::fs::write(&stray, "sk-old-key").unwrap();
        std::fs::set_permissions(&stray, std::fs::Permissions::from_mode(0o600)).unwrap();

        replace(&path, b"sk-new-key\n", Some(0o600)).unwrap();

        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!stray.exists(), "a 0600 copy of the old key survived");
        let left: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|f| f.contains(".tmp"))
            .collect();
        assert!(left.is_empty(), "temps left behind: {left:?}");
    }

    /// The mode is set after opening too: a creation mode is filtered by the
    /// umask and does not apply to a file that already existed. Asked for 0600,
    /// the file must BE 0600 whatever the umask allowed.
    #[test]
    fn the_mode_asked_for_is_the_mode_the_file_has() {
        let d = tmp();
        let path = d.join("f");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        replace(&path, b"new", Some(0o600)).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// A rename that fails removes this call's own temp (#260, #266).
    #[test]
    fn a_failed_rename_leaves_nothing_behind() {
        let d = tmp();
        // A directory where the file should be makes the rename fail.
        let path = d.join("occupied");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("inside"), "x").unwrap();
        assert!(replace(&path, b"data", Some(0o600)).is_err());
        let temps: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|f| f.ends_with(".tmp"))
            .collect();
        assert!(temps.is_empty(), "a failed replace left {temps:?}");
    }

    /// **The lock is never at `{name}.lock`**, proper-lockfile's path and the
    /// Claude Code CLI's lock directory for `.claude.json` (#356). The
    /// expected name is spelled out rather than asked of `lock_path_for`, so a
    /// change to it has to change this line too.
    #[test]
    fn the_lock_is_not_where_another_programs_lock_would_be() {
        // A name, not a place: `lock_path_for` touches no file.
        let d = Path::new("/some/agent/config");
        assert_eq!(
            lock_path_for(&d.join(".claude.json")),
            d.join("..claude.json.vilago-lock")
        );
        assert_eq!(
            lock_path_for(&d.join("wake-cursor")),
            d.join(".wake-cursor.vilago-lock")
        );
        assert_ne!(
            lock_path_for(&d.join(".claude.json")),
            d.join(".claude.json.lock")
        );
    }

    /// **No production code outside this file replaces a file by rename**
    /// (#356). The search above looks for one spelling of the temp name in a
    /// list of files; hand-rolled writers used others (`.part`,
    /// `.json.tmp.{tag}`, `.claude.json.vilago-tmp`) and passed it. This reads
    /// every crate's source, cut at its first `#[cfg(test)]`, for the call
    /// itself.
    ///
    /// Its positive control: the same read must find this file's own rename,
    /// or it is a search that cannot match.
    #[test]
    fn nothing_but_this_file_renames_a_file_into_place() {
        // Every crate's code, each file cut where its code ends (#683): this
        // cut at the first `#[cfg(test)]` of any kind, which hid the code
        // after one on a single item.
        let files = crate::test_support::production_sources();
        let needle = ["fs::rename", "("].concat();
        assert!(files.len() > 20, "the walk read {} files", files.len());
        let mut own = false;
        for (f, code) in &files {
            let found = code.contains(&needle);
            if f.ends_with("vilago-core/src/atomic.rs") {
                own = found;
            } else {
                assert!(
                    !found,
                    "{} renames a file into place itself; use `atomic::replace`",
                    f.display()
                );
            }
        }
        assert!(own, "the search did not find atomic.rs's own rename");
    }

    /// **Every file replaced by rename comes through here.**
    ///
    /// The sweep is safe only if no writer of a path writes its temp without
    /// the path's lock. A second hand-rolled `.{name}.{pid}.tmp` writer anywhere
    /// would be exactly that -- and a sweep would delete its temp between its
    /// sync and its rename. So the pid-temp name must be formed in this file
    /// and nowhere else, and the two secret writers must call this module.
    ///
    /// The needle is assembled at run time so this test's own text does not
    /// contain it; and it is asserted to match here exactly once first, so an
    /// absence elsewhere is an absence of something the search CAN find.
    #[test]
    fn the_temp_name_is_formed_only_here() {
        let needle = [".tmp\"", ", std::process::id()"].concat();
        let here = include_str!("atomic.rs");
        assert_eq!(
            here.matches(&needle).count(),
            1,
            "the search cannot find its own target"
        );

        // **Every crate's code, not a list** (#683). The list held the 29
        // files this guard was written with, and the ones added since -- among
        // them `keycard.rs`, `agentcard.rs` and `handoff.rs`, which write keys
        // -- were not read.
        let files = crate::test_support::production_sources();
        for must in [
            "vilago/src/keycard.rs",
            "vilago/src/agentcard.rs",
            "vilago/src/handoff.rs",
        ] {
            assert!(
                files.iter().any(|(p, _)| p.ends_with(must)),
                "the walk did not read {must}"
            );
        }
        for (path, code) in &files {
            if path.ends_with("vilago-core/src/atomic.rs") {
                continue;
            }
            assert!(
                !code.contains(&needle),
                "{} forms its own `.{{name}}.{{pid}}.tmp`: a temp written without the \
                 lock, which a sweep here would delete mid-write",
                path.display()
            );
        }

        for (name, src, head, through) in [
            (
                "atomic::write_private",
                include_str!("atomic.rs"),
                "pub fn write_private(",
                "crate::atomic::replace(",
            ),
            (
                "reauth::write_secret",
                include_str!("../../vilago/src/reauth.rs"),
                "fn write_secret(",
                "vilago_core::atomic::replace(",
            ),
        ] {
            let body = src
                .split_once(head)
                .unwrap_or_else(|| panic!("{name} moved or was renamed; this test is now blind"))
                .1;
            let body = &body[..body.find("\n}\n").unwrap_or(body.len())];
            assert!(
                body.contains(through),
                "{name} no longer writes through the lock"
            );
            assert!(
                !body.contains("rename("),
                "{name} renames a file by hand again"
            );
        }
    }

    /// Two threads replacing the same file through their own locks never
    /// interleave: every write lands whole, and nothing is left.
    #[test]
    fn concurrent_replaces_each_land_whole() {
        let d = tmp();
        let path = d.join("c");
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let p = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        replace(
                            &p,
                            format!("writer-{i}-{}", "x".repeat(4096)).as_bytes(),
                            None,
                        )
                        .unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let got = std::fs::read_to_string(&path).unwrap();
        assert!(got.starts_with("writer-") && got.len() == "writer-0-".len() + 4096);
        let temps = std::fs::read_dir(&d)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(temps, 0);
    }
}

/// **The directory handle never writes or removes through a link** (#542).
#[cfg(test)]
mod through_a_handle {
    use super::*;

    /// Set a path's own modification time, a link's included.
    fn age(p: &Path, secs_ago: i64) {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
        let t = libc::timespec {
            tv_sec: crate::now() as i64 - secs_ago,
            tv_nsec: 0,
        };
        let r = unsafe {
            libc::utimensat(
                libc::AT_FDCWD,
                c.as_ptr(),
                [t, t].as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        assert_eq!(r, 0, "{}", std::io::Error::last_os_error());
    }

    /// A link planted at the directory's name refuses the open; one planted
    /// at a file's name refuses the create. Neither target is touched.
    #[test]
    fn a_planted_link_refuses_the_open_and_the_create() {
        let base = crate::test_support::scratch("vilago-dir-links");
        let elsewhere = base.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, base.join(".tmp")).unwrap();
        assert!(Dir::open_nofollow(&base.join(".tmp")).is_err());

        let real = base.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let victim = base.join("victim");
        std::fs::write(&victim, "ORIGINAL").unwrap();
        std::os::unix::fs::symlink(&victim, real.join("run-1.log")).unwrap();
        let d = Dir::open_nofollow(&real).unwrap();
        assert!(d.create_new("run-1.log", 0o600).is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "ORIGINAL");
        assert!(
            d.create_new("../escape.log", 0o600).is_err(),
            "a path is not a name"
        );
        let mut f = d.create_new("run-2.log", 0o600).unwrap();
        f.write_all(b"ok").unwrap();
        assert_eq!(
            std::fs::read_to_string(real.join("run-2.log")).unwrap(),
            "ok"
        );
        assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none());
    }

    /// **What isn't a folder at a folder's name is moved aside, as itself**
    /// (deploy's review of #1220): a dangling link, or a file with what the
    /// agent wrote in it, is renamed, never deleted or followed, and the folder
    /// is made; a folder there already is kept.
    #[test]
    fn what_isnt_a_folder_is_moved_aside_and_the_folder_made() {
        let base = crate::test_support::scratch("vilago-folder-here");
        let ws = base.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let w = Dir::open_nofollow(&ws).unwrap();
        std::os::unix::fs::symlink(base.join("gone"), ws.join(".tmp")).unwrap();
        let (_, moved) = w.folder_here(".tmp", ".tmp.aside-1").unwrap();
        assert_eq!(moved.as_deref(), Some(".tmp.aside-1"));
        assert!(ws.join(".tmp").is_dir());
        assert!(std::fs::symlink_metadata(ws.join(".tmp.aside-1"))
            .unwrap()
            .file_type()
            .is_symlink());
        std::fs::write(ws.join("t2"), "the agent's").unwrap();
        let (_, moved) = w.folder_here("t2", "t2.aside").unwrap();
        assert_eq!(moved.as_deref(), Some("t2.aside"));
        assert_eq!(
            std::fs::read_to_string(ws.join("t2.aside")).unwrap(),
            "the agent's"
        );
        let (_, moved) = w.folder_here(".tmp", ".tmp.aside-2").unwrap();
        assert_eq!(moved, None, "a folder there is kept");
        assert!(
            !base.join("gone").exists(),
            "nothing made where the link pointed"
        );
    }

    /// **Folders made beneath a root, none of them a link** (deploy,
    /// 2026-10-24): a link at any of them refuses, and nothing is made where
    /// it points; a file at one refuses; folders there already are kept.
    #[test]
    fn folders_made_beneath_a_root_follow_no_link() {
        let base = crate::test_support::scratch("vilago-dirs-beneath");
        let root = base.join("root");
        let target = base.join("target");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        make_dirs_beneath(&root, Path::new("a/b")).unwrap();
        make_dirs_beneath(&root, Path::new("a/b")).unwrap();
        assert!(root.join("a/b").is_dir());
        std::os::unix::fs::symlink(&target, root.join("ring")).unwrap();
        assert!(make_dirs_beneath(&root, Path::new("ring/.tmp")).is_err());
        std::fs::create_dir_all(root.join("r2")).unwrap();
        std::os::unix::fs::symlink(&target, root.join("r2/.tmp")).unwrap();
        assert!(make_dirs_beneath(&root, Path::new("r2/.tmp")).is_err());
        std::fs::write(root.join("file"), "x").unwrap();
        assert!(make_dirs_beneath(&root, Path::new("file/.tmp")).is_err());
        assert!(make_dirs_beneath(&root, Path::new("../out")).is_err());
        assert_eq!(
            std::fs::read_dir(&target).unwrap().count(),
            0,
            "something was made where a link points"
        );
    }

    /// **A file removed beneath a root follows no link** (j2's 5 on #2095):
    /// one in its folder goes; a folder swapped for a link to somewhere
    /// else refuses, and what's there stays; a link at the name is itself
    /// what goes, not what it points at; `..` refuses.
    #[test]
    fn a_file_removed_beneath_a_root_follows_no_link() {
        let base = crate::test_support::scratch("vilago-remove-beneath");
        let (root, outside) = (base.join("root"), base.join("outside"));
        std::fs::create_dir_all(root.join("dir")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("dir/v1.json.sig"), "sig").unwrap();
        remove_beneath(&root, Path::new("dir/v1.json.sig")).unwrap();
        assert!(!root.join("dir/v1.json.sig").exists());
        std::fs::write(outside.join("v1.json.sig"), "theirs").unwrap();
        std::fs::remove_dir(root.join("dir")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("dir")).unwrap();
        assert!(remove_beneath(&root, Path::new("dir/v1.json.sig")).is_err());
        assert!(
            outside.join("v1.json.sig").exists(),
            "removed through a link"
        );
        std::os::unix::fs::symlink(outside.join("v1.json.sig"), root.join("named")).unwrap();
        remove_beneath(&root, Path::new("named")).unwrap();
        assert!(
            outside.join("v1.json.sig").exists(),
            "what a link points at went"
        );
        assert!(remove_beneath(&root, Path::new("../outside/v1.json.sig")).is_err());
        assert!(outside.join("v1.json.sig").exists());
    }

    /// **Beneath a root, no link is followed at any component, and a path
    /// recorded as the real path of an opened file opens only while nothing on
    /// it is a link** (#574).
    #[test]
    fn beneath_a_root_no_link_is_followed_and_a_real_path_stays_real() {
        let base = crate::test_support::scratch("vilago-beneath");
        let root = base.join("root");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a/f"), "in").unwrap();
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("f"), "SECRET").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();

        assert_eq!(read_beneath(&root, Path::new("a/f")).unwrap(), b"in");
        assert!(
            read_beneath(&root, Path::new("link/f")).is_err(),
            "through a directory link"
        );
        assert!(
            read_beneath(&root, Path::new("../outside/f")).is_err(),
            "climbing out"
        );
        assert!(
            read_beneath(&root, Path::new("/etc/hostname")).is_err(),
            "absolute"
        );

        write_beneath(&root, Path::new("x/y/z.txt"), b"deep").unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("x/y/z.txt")).unwrap(),
            "deep"
        );
        assert!(write_beneath(&root, Path::new("link/new/z.txt"), b"x").is_err());
        assert!(
            !outside.join("new").exists(),
            "made a directory through the link"
        );

        let f = open_regular_beneath(&root, Path::new("a/f")).unwrap();
        let real = real_path(&f).unwrap();
        assert_eq!(real, root.canonicalize().unwrap().join("a/f"));
        assert!(open_regular_resolved(&real).is_ok());
        std::fs::rename(root.join("a"), root.join("a.gone")).unwrap();
        std::os::unix::fs::symlink(root.join("a.gone"), root.join("a")).unwrap();
        assert!(
            open_regular_resolved(&real).is_err(),
            "a directory on it is now a link"
        );
        let d = Dir::open_nofollow(&root).unwrap();
        let magic = d.fd_path().join("x/y/z.txt");
        assert!(
            std::fs::metadata(&magic).is_ok(),
            "the file is there by the handle"
        );
        assert!(
            open_regular_resolved(&magic).is_err(),
            "a /proc fd path is refused"
        );
        assert!(open_regular_resolved(Path::new("relative")).is_err());
    }

    /// **A directory is made and opened through the handle, never through a
    /// link at its name** (#570).
    #[test]
    fn a_directory_is_opened_through_the_handle_and_never_through_a_link() {
        let base = crate::test_support::scratch("vilago-dir-open");
        let room = base.join("room");
        std::fs::create_dir_all(&room).unwrap();
        let d = Dir::open_nofollow(&room).unwrap();
        let inbox = d.open_dir("inbox").unwrap();
        assert!(room.join("inbox").is_dir(), "made when missing");
        assert!(d.open_dir("inbox").is_ok(), "and opened when there");
        std::fs::write(inbox.fd_path().join("f"), "x").unwrap();
        assert_eq!(std::fs::read_to_string(room.join("inbox/f")).unwrap(), "x");

        let elsewhere = base.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, room.join("linked")).unwrap();
        assert!(d.open_dir("linked").is_err());
        std::os::unix::fs::symlink(base.join("nowhere"), room.join("dangling")).unwrap();
        assert!(d.open_dir("dangling").is_err());
        assert!(
            !base.join("nowhere").exists(),
            "made through a dangling link"
        );
    }

    /// **A read through the handle takes a regular file only** (#566): a link
    /// at the name is refused, and so is a FIFO -- without blocking on it.
    #[test]
    fn a_read_takes_a_regular_file_and_nothing_else() {
        use std::io::Read as _;
        let base = crate::test_support::scratch("vilago-dir-read");
        let dir = base.join("ws");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(base.join("secret"), "SECRET").unwrap();
        std::fs::write(dir.join("ok.png"), "picture").unwrap();
        std::os::unix::fs::symlink(base.join("secret"), dir.join("link.png")).unwrap();
        let fifo = std::ffi::CString::new(dir.join("fifo.png").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);

        let d = Dir::open_nofollow(&dir).unwrap();
        let mut got = String::new();
        d.open_read("ok.png")
            .unwrap()
            .read_to_string(&mut got)
            .unwrap();
        assert_eq!(got, "picture");
        assert!(d.open_read("link.png").is_err(), "a link was followed");
        assert!(
            d.open_read("fifo.png").is_err(),
            "a FIFO was taken as a file"
        );
        assert!(d.open_read("../secret").is_err(), "a path is not a name");
    }

    /// Old entries go, new ones stay, and an old link goes as itself: what it
    /// points at is untouched.
    #[test]
    fn old_entries_are_removed_as_themselves() {
        let base = crate::test_support::scratch("vilago-dir-old");
        let dir = base.join("tmp");
        std::fs::create_dir_all(&dir).unwrap();
        let target = base.join("precious");
        std::fs::write(&target, "KEEP").unwrap();
        age(&target, 30 * 86_400);
        std::fs::write(dir.join("run-old.log"), "x").unwrap();
        age(&dir.join("run-old.log"), 8 * 86_400);
        std::fs::write(dir.join("run-new.log"), "x").unwrap();
        std::fs::write(dir.join("other-old.txt"), "x").unwrap();
        age(&dir.join("other-old.txt"), 8 * 86_400);
        std::os::unix::fs::symlink(&target, dir.join("run-link.log")).unwrap();
        age(&dir.join("run-link.log"), 8 * 86_400);

        let d = Dir::open_nofollow(&dir).unwrap();
        let gone = d
            .remove_older_than("run-", ".log", std::time::Duration::from_secs(7 * 86_400))
            .unwrap();
        assert_eq!(gone, 2, "the old log and the old link");
        assert!(!dir.join("run-old.log").exists());
        assert!(
            dir.join("run-link.log").symlink_metadata().is_err(),
            "the link went"
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "KEEP",
            "not what it pointed at"
        );
        assert!(dir.join("run-new.log").exists());
        assert!(
            dir.join("other-old.txt").exists(),
            "another name is not touched"
        );
    }
}

/// **A replace through a handle reaches the folder that was opened** (#1000):
/// the folder's path swapped for a link to another folder afterwards, the new
/// file is in the first, the other is untouched, and nothing is left beside it.
#[cfg(test)]
mod a_replace_through_a_handle {
    use super::*;

    #[test]
    fn it_reaches_the_folder_that_was_opened() {
        let root = crate::test_support::scratch("dir-replace");
        let (mine, theirs) = (root.join("mine"), root.join("theirs"));
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(theirs.join("khal.conf"), "THEIRS").unwrap();
        let dir = Dir::open_nofollow(&mine).unwrap();
        let kept = root.join("kept");
        std::fs::rename(&mine, &kept).unwrap();
        std::os::unix::fs::symlink(&theirs, &mine).unwrap();

        dir.replace("khal.conf", b"MINE", 0o644).unwrap();
        dir.replace("khal.conf", b"MINE AGAIN", 0o644).unwrap();
        assert_eq!(
            std::fs::read_to_string(kept.join("khal.conf")).unwrap(),
            "MINE AGAIN"
        );
        assert_eq!(
            std::fs::read_to_string(theirs.join("khal.conf")).unwrap(),
            "THEIRS"
        );
        let names: Vec<String> = std::fs::read_dir(&kept)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["khal.conf"], "a temp was left");
    }
}

/// **A FIFO where a file is written is refused, never waited on** (#1003).
/// The harness writes into folders a turn can write -- an inbox, a
/// workspace -- and opening a FIFO for writing waits for a reader. On one of
/// tokio's workers that wait parks the worker, and a few of them stop the
/// harness for everybody.
#[cfg(test)]
mod a_fifo_is_not_waited_on {
    use super::*;
    use std::os::unix::ffi::OsStrExt as _;

    fn mkfifo(p: &Path) {
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
    }

    /// `f` on a thread of its own, which must return within five seconds.
    fn within<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("it waited on the FIFO")
    }

    #[test]
    fn a_fifo_at_the_name_is_refused_with_or_without_a_reader() {
        let root = crate::test_support::scratch("fifo-beneath");
        std::fs::create_dir_all(root.join("a")).unwrap();
        mkfifo(&root.join("a/f"));
        let r = root.clone();
        assert!(
            within(move || write_beneath(&r, Path::new("a/f"), b"x").is_err()),
            "no reader: refused"
        );
        // A reader holding it open, so the open itself would not wait.
        let c = std::ffi::CString::new(root.join("a/f").as_os_str().as_bytes()).unwrap();
        let reader = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK) };
        assert!(reader >= 0);
        let r = root.clone();
        assert!(
            within(move || create_beneath(&r, Path::new("a/f")).is_err()),
            "a FIFO is not a regular file"
        );
        unsafe { libc::close(reader) };
    }
}

/// **`create_beneath` refuses a path that is not plain names** (#584), and
/// creates nothing for it.
#[cfg(test)]
mod a_path_that_is_not_plain_names {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    #[test]
    fn is_refused_and_nothing_is_created() {
        let root = crate::test_support::scratch("vilago-beneath-plain");
        std::fs::create_dir_all(root.join("a")).unwrap();
        // Each of these used to lose its odd part and be created elsewhere:
        // `b` or `a/b`, `etc/x`, `c`, `a/d`.
        for rel in ["", "..", "a/../b", "/etc/x", "./c", "a/../../d"] {
            let e = create_beneath(&root, Path::new(rel)).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{rel:?}: {e}");
        }
        assert_eq!(names(&root), ["a"], "nothing created beneath the root");
        assert!(names(&root.join("a")).is_empty(), "nor in a");
        // A `.` inside a path is folded away by `Path::components`, and
        // names the same place.
        write_beneath(&root, Path::new("a/./e"), b"x").unwrap();
        assert_eq!(names(&root.join("a")), ["e"]);
    }
}
