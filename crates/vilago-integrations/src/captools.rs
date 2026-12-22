//! Installing the mail and calendar tools, harness-run, once per capability.
//!
//! **Why these are not the agent's `install_tool` (#446).** `install_tool`
//! refuses backends that run the package's own code at install (`pypi`, `uv
//! tool`, `cargo`), because an agent may name any of them. `mxr` and `uv` are
//! prebuilt binaries and go through mise like any toolchain -- but `vdirsyncer`
//! and `khal` are Python with no single-binary release, so the only way to get
//! them is to run their install code. Yuki's decision (2026-09-27) is to keep
//! that code run by the HARNESS, on those two fixed tools, when the person sets
//! up Gmail & Gcal -- not by an agent, and not on a package it chose.
//!
//! What runs where:
//! - `mxr` -- see [`MXR`]: `mise install github:planetaryescape/mxr@<version>`
//!   -- a prebuilt binary, its own sha256 checked too. Harness-run only: the
//!   read daemon and each send.
//! - `uv` via `mise install aqua:astral-sh/uv@<UV_VERSION>` -- a prebuilt
//!   binary, used only to install the two Python tools.
//!
//! **Both move with the nightly update** (#2025; the person, 2026-11-25: "add
//! all the tools installed by mise to the nightly update"). That's their
//! decision, and it replaces the pins below as what runs: [`MXR`] and
//! [`UV_VERSION`] are what's installed where there's none, and what runs
//! when a newer one wasn't checked. Each new release is checked by the
//! update before anything here runs it -- mxr as mail runs it
//! (`mail_read::check_new_mxr`) -- and **the sha256 goes with the pin**:
//! the update records each one's, and an mxr is run only by the sha256 it
//! was checked by ([`runnable_release`]). The trade-off is the person's: a
//! release is no longer read by anybody before it runs with their Gmail app
//! password, only checked.
//! - `vdirsyncer` and `khal` each in a venv of its own, installed with
//!   `uv pip install --require-hashes` from a pinned, hashed requirements file,
//!   with the system Python ([`SYSTEM_PYTHON`]). `vdirsyncer` is harness-run
//!   (calendar sync);
//!   `khal` is agent-run (reads the vdir).
//!
//! **Every version was pinned, and every download is checked** (#462,
//! `deploy` reviewing #460). These tools run with the person's Gmail app
//! password, so "latest at setup" would hand it to whatever was released
//! last. Until #2025 a bump was an edit to this file, which somebody
//! reviewed; the Python tools' still is, as mise doesn't install them. MEASURED
//! on base, 2026-09-27, mise 2026.9.13 and uv 0.12.19:
//! - mise reports `ubi:planetaryescape/mxr` as checking nothing
//!   (`security: []`) and `github:planetaryescape/mxr` as `checksum (sha256)`:
//!   it verifies the `.sha256` mxr publishes beside each asset. uv's aqua
//!   package is checked by checksum and by GitHub's build attestation.
//! - `uv tool install --constraints` installed with one dependency's hashes
//!   zeroed out -- it does not check them -- while `uv pip install
//!   --require-hashes -r` refused the same file ("Computed: sha256:…"). Hence
//!   a venv per tool rather than `uv tool install`.
//!
//! `khal` is made reachable to every turn through the ordinary toolchain
//! grants: [`capability_roots`] hands `turn.rs`'s `toolchains_from` the uv tree
//! to grant read-only and put on PATH. `vdirsyncer` sits in the same tree and
//! is granted too, but without its config -- which is harness-only
//! (`capabilities/config`) -- it is inert in a turn. **mxr is not granted to
//! any turn**: agents do not run it (Yuki, 2026-09-28) -- the harness reads mail
//! for them over its own daemon (#449) and sends through a one-shot instance
//! (#471).

use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;

/// mxr: a prebuilt release, installed through mise's `github` backend, which
/// checks the `.sha256` mxr publishes beside each asset (the module doc);
/// [`release_mxr`] checks the binary's own sha256 too.
pub const MXR_SPEC: &str = "github:planetaryescape/mxr";

/// **Where the mxr the harness runs comes from.** Pinned either way (#462).
#[derive(Debug, PartialEq, Eq)]
// One of the two is never built in a given version of this file: the other is
// kept so switching back is a one-line change.
#[allow(dead_code)]
pub enum MxrSource {
    /// A release, installed through mise, which checks the `.sha256` mxr
    /// publishes beside it. `sha256` is the binary's, checked here
    /// too ([`release_mxr`]), so a release published again under the same
    /// tag is refused.
    Release {
        version: &'static str,
        sha256: &'static str,
    },
    /// **A build of our own** (0.6.40 with `sync_since` was one, until
    /// 2026-10-24). Not downloaded: the operator places it at
    /// [`local_mxr_path`], and it is refused unless its sha256 is `sha256`.
    Local {
        build: &'static str,
        sha256: &'static str,
    },
}

/// **The mxr installed where there's none: the v0.6.160 release**, and run
/// until the nightly update has checked a newer one (#2025;
/// [`runnable_release`]). Yuki, 2026-10-23:
/// "upgrade the base debian image first so we can run regular mxr"). Its
/// Linux binary is built on Ubuntu 24.04 and needs glibc 2.39, which the image
/// has from Debian 13 on. It has no `sync_since` (planetaryescape/mxr#251 is
/// still open), so a person's first sync fetches their whole mailbox: Yuki's
/// choice ("yes full first sync is fine", 2026-10-23). MEASURED on home: a
/// store our 0.6.40 build made opens in it with the same accounts and
/// messages, so mail already fetched is kept.
pub const MXR: MxrSource = MxrSource::Release {
    version: "0.6.160",
    // MEASURED: the `mxr` in mxr-v0.6.160-linux-x86_64.tar.gz, whose own
    // sha256 is a79672953fe3f02b5a2601742a32fa2ad59f47e5c57e68ccccf5a8b46122dd9f.
    sha256: "4cbda54a2ce7e67307cccf0feb075c674f7570342d9f82d0e7af9c2c3b8850f8",
};
/// uv: a prebuilt binary, the installer for the two Python tools.
const UV_SPEC: &str = "aqua:astral-sh/uv";
/// **The uv installed where there's none**, MEASURED installing and checking
/// both pin files on base. The newest installed is used, the nightly
/// update's (#2025; [`provision`]).
const UV_VERSION: &str = "0.12.19";
/// **The Python tools, each with its pinned requirements**: the tool, every
/// dependency, each at one version, with the sha256 of every distribution of
/// it. Made with
/// `uv pip compile --universal --generate-hashes --python-version 3.11 -o <tool>.txt <tool>.in`,
/// where `<tool>.in` is `vdirsyncer==0.20.0` (what base ran, #459) or
/// `khal==0.14.1` (what #463's skill was measured with). `--universal`, so one
/// file serves Python 3.11 (the image) and 3.12 (base's `/usr/bin/python3`),
/// both MEASURED installing.
/// `vdirsyncer` first: `khal` reads the vdir it writes.
const PINNED: [(&str, &str); 2] = [
    ("vdirsyncer", include_str!("captools/vdirsyncer.txt")),
    ("khal", include_str!("captools/khal.txt")),
];

/// **The Python every venv is made with**: the distribution's, under `/usr`,
/// which every sandbox grants read-only.
///
/// By absolute path, not `python3`. MEASURED on base, 2026-09-28: the service's
/// PATH finds Homebrew's Python 3.14 first, so khal's venv was made on it
/// (`pyvenv.cfg` `home = /home/linuxbrew/.linuxbrew/opt/python@3.14/bin`). No
/// turn is granted `/home/linuxbrew`, so khal failed in every turn with
/// "Permission denied", exit 126.
const SYSTEM_PYTHON: &str = "/usr/bin/python3";

/// The paths to the installed tools, for the caller that runs them.
///
/// `khal` is also on a spawned turn's PATH via [`capability_roots`];
/// `vdirsyncer` and `mxr` are run only by the harness.
#[derive(Debug)]
pub struct CalendarMailTools {
    pub uv: PathBuf,
    pub vdirsyncer: PathBuf,
    pub khal: PathBuf,
    /// The directory holding `vdirsyncer` and `khal` -- what `calendar::sync`
    /// puts on the harness's PATH to run them.
    pub bin_dir: PathBuf,
}

/// The home-local tree the Python tools install into: `<home>/uv-tools`.
///
/// Under `home`, not the operator's `~/.local`, so it is granted to a turn as
/// one root and torn down with the install. Install-wide, not per-person:
/// `khal` is a shared binary like any toolchain; the per-person fence is on the
/// mail and calendar DATA (`capabilities/mail`, `capabilities/calendar`), not on
/// the reader.
pub(crate) fn uv_tools_root(home: &Path) -> PathBuf {
    home.join("uv-tools")
}

fn uv_bin_dir(home: &Path) -> PathBuf {
    uv_tools_root(home).join("bin")
}

/// **khal, if it is installed**, without installing it (#853): a call reads
/// the calendar mid-sentence, and an install is minutes. `None` until the
/// install begun when Gmail & Gcal was set up has finished.
pub fn khal_if_installed(home: &Path) -> Option<PathBuf> {
    Some(uv_bin_dir(home).join("khal")).filter(|k| k.is_file())
}

/// Roots to grant a spawned turn read-only and place on its PATH, so agent-run
/// `khal` resolves: the uv tree, once it is installed, so a home without the
/// capability set up grants nothing here. Called by `turn::toolchains_from`.
///
/// **Not mxr**, which this used to add (deploy, reviewing #443): no agent runs
/// it, and a turn is granted nothing it does not use. Nor is mise asked here,
/// so what a turn gets does not depend on what this machine's mise holds.
pub fn capability_roots(home: &Path) -> Vec<PathBuf> {
    // The uv tree (khal + vdirsyncer entrypoints and their venvs) as one root;
    // `toolchain_path` puts its `bin/` on PATH, `grant_toolchains` grants the
    // whole tree so khal's venv is readable.
    if uv_bin_dir(home).is_dir() {
        vec![uv_tools_root(home)]
    } else {
        Vec::new()
    }
}

/// Install mxr, uv, vdirsyncer and khal if they are not already there, and
/// return where they landed.
///
/// **Idempotent and serialized per home.** An exclusive flock means the lazy
/// call at the top of `calendar::sync` waits for the background call started at
/// card setup rather than launching a second install; a call that finds every
/// tool present does no work. Errors are phrased for a turn to repeat, since
/// `sync_calendar` hands them to the agent.
pub fn ensure_calendar_mail_tools(home: &Path) -> Result<CalendarMailTools> {
    let root = uv_tools_root(home);
    std::fs::create_dir_all(&root).with_context(|| format!("create {}", root.display()))?;
    let _guard = lock(&root.join("install.lock"))?;
    let mise = vilago_core::mise::bin()
        .context("mise is not installed, so the mail and calendar tools cannot be set up")?;
    provision(home, &mise)
}

/// The install itself, with mise handed in so a test can stand it in.
fn provision(home: &Path, mise: &Path) -> Result<CalendarMailTools> {
    // **The newest installed** (#2025): the nightly update's, checked, and
    // held on the one before while a newer is (`mise::HeldBack`). None,
    // and [`UV_VERSION`] is installed.
    let newest = vilago_core::mise::newest_installed(mise, UV_SPEC)
        .and_then(|v| pinned_binary(mise, UV_SPEC, &v, "uv"));
    let uv = match newest {
        Some(uv) => uv,
        None => ensure_mise_tool(mise, UV_SPEC, UV_VERSION, "uv")?,
    };

    let bin_dir = uv_bin_dir(home);
    for (tool, requirements) in PINNED {
        install_pinned(&uv, home, tool, requirements)?;
    }
    let vdirsyncer = bin_dir.join("vdirsyncer");
    let khal = bin_dir.join("khal");
    for (name, p) in [("vdirsyncer", &vdirsyncer), ("khal", &khal)] {
        if !p.exists() {
            bail!(
                "installing {name} reported success but {} is missing",
                p.display()
            );
        }
    }
    Ok(CalendarMailTools {
        uv,
        vdirsyncer,
        khal,
        bin_dir,
    })
}

/// **The mxr to run, per [`MXR`]**: a release, installed through mise if it
/// is not there, or our build, checked against its sha256.
///
/// Separate from [`ensure_calendar_mail_tools`], which the calendar needs and
/// mxr is no part of: a missing mxr build must not stop a calendar sync.
pub fn ensure_mxr(home: &Path) -> Result<PathBuf> {
    match MXR {
        MxrSource::Release { version, sha256 } => {
            release_runs_on(std::env::consts::ARCH)?;
            let root = uv_tools_root(home);
            std::fs::create_dir_all(&root).with_context(|| format!("create {}", root.display()))?;
            let _guard = lock(&root.join("install.lock"))?;
            // **And mxr's own, while it is installed** (#1218): what
            // [`installing`] looks for, which the calendar tools' install,
            // under the lock above, doesn't take.
            let _mxr = lock(&root.join(MXR_INSTALL_LOCK))?;
            let mise = vilago_core::mise::bin()
                .context("mise is not installed, so mxr cannot be set up")?;
            // **A newer one the update checked, if there is one** (#2025);
            // else the release pinned, installed if it isn't.
            if let Some(newer) = checked_newer(home, &mise, version) {
                return Ok(newer);
            }
            release_mxr(&mise, version, sha256)
        }
        MxrSource::Local { build, sha256, .. } => local_mxr(home, build, sha256),
    }
}

/// **The release, if its binary is the one pinned**: installed through mise
/// if it is not there, then checked as our own build is ([`local_mxr`]).
///
/// **One that isn't is removed and fetched once more** (#1218; deploy's
/// review of PR B, n4): a binary mise left half unpacked comes whole. One
/// still not the one pinned -- a release published again under its tag --
/// is removed, so nothing runs it, and refused.
fn release_mxr(mise: &Path, version: &str, sha256: &str) -> Result<PathBuf> {
    let path = ensure_mise_tool(mise, MXR_SPEC, version, "mxr")?;
    if check_release(&path, version, sha256).is_ok() {
        return Ok(path);
    }
    vilago_core::mise::uninstall(mise, MXR_SPEC, version)?;
    let path = ensure_mise_tool(mise, MXR_SPEC, version, "mxr")?;
    if let Err(e) = check_release(&path, version, sha256) {
        let _ = vilago_core::mise::uninstall(mise, MXR_SPEC, version);
        return Err(e.context(
            "fetched again and still not the one pinned, so it was removed: mxr's release \
             may have been published again under its tag",
        ));
    }
    Ok(path)
}

/// **The pinned release runs on `arch`** (deploy's review of PR B, n4): its
/// sha256 is the x86_64 Linux binary's, so another machine is refused
/// plainly, not as a binary that is not the one pinned.
fn release_runs_on(arch: &str) -> Result<()> {
    if arch != "x86_64" {
        bail!(
            "the pinned mxr is the x86_64 Linux release, and this machine is {arch}, so mail \
             is off here"
        );
    }
    Ok(())
}

/// **mxr's own install lock**, beside the tools' (#1218): held while
/// [`ensure_mxr`] installs or checks the release.
const MXR_INSTALL_LOCK: &str = "mxr-install.lock";

/// **mxr is being installed for `home`**, by this harness or anything else
/// (#1218): its install lock is held. mise names a version installed while
/// it is still unpacking it, so a binary there now may be half written, and
/// isn't checked. Mail's tick doesn't start the reader meanwhile (#2167).
pub(crate) fn installing(home: &Path) -> bool {
    let Ok(f) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(uv_tools_root(home).join(MXR_INSTALL_LOCK))
    else {
        return false;
    };
    // SAFETY: flock(2) on a descriptor this function holds; it is released
    // when `f` closes, here.
    unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) != 0 }
}

/// **The background installs of mxr, per home** (#1218): which are running,
/// and when the last one failed, and why.
#[derive(Default)]
struct Installs {
    running: std::collections::HashSet<PathBuf>,
    failed: std::collections::HashMap<PathBuf, (std::time::Instant, String)>,
}

/// **What captools keeps per install** (#1661, step 8 in #1673): its mxr
/// installs, in the install's registry where they were a static, by the same
/// key.
#[derive(Default)]
struct Captools {
    installs: std::sync::Mutex<Installs>,
}

fn installs(home: &Path) -> std::sync::MutexGuard<'static, Installs> {
    vilago_core::install::Install::of(home)
        .get::<Captools>()
        .installs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **How long a failed install waits for the next** (#1218): a release that
/// can't be fetched -- the network down, or one published again under its
/// tag -- isn't fetched again on every ask.
const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// **Why mail can't be read yet** (#1218): the last install's failure while
/// the next waits, or that it is being installed, and how the last try ended
/// if it failed.
fn not_ready(home: &Path) -> anyhow::Error {
    let failed = installs(home)
        .failed
        .get(home)
        .map(|(at, why)| (RETRY_AFTER.saturating_sub(at.elapsed()), why.clone()));
    match failed {
        Some((wait, why)) if !wait.is_zero() => anyhow::anyhow!(
            "mail isn't ready: installing its program, mxr, failed ({why}). It is tried again \
             in about {} minutes.",
            wait.as_secs().div_ceil(60)
        ),
        Some((_, why)) => anyhow::anyhow!(
            "mail is getting ready: its program, mxr, is being installed again (the last try \
             failed: {why}). Ask again in a few minutes."
        ),
        None => anyhow::anyhow!(
            "mail is getting ready: its program, mxr, is being installed. Ask again in a few \
             minutes."
        ),
    }
}

/// **What the mxr at `path` is called**: its version or build -- the folder
/// it's in, as mise installs a release and our builds are placed
/// ([`local_mxr_path`]) -- and its sha256. A release that ships a launcher,
/// `<version>/bin/mxr` beside `bin/mxr-runtime` (from 0.6.312), is named by
/// the folder above `bin`, not by `bin` (#2206). What a store records as last
/// opened by (`mail_read`'s first `Ping`): since #2025 the mxr run isn't
/// always the one pinned, so it's the one at hand's.
pub fn mxr_label(path: &Path) -> String {
    let mut folder = path.parent();
    if folder.and_then(Path::file_name).is_some_and(|n| n == "bin") {
        folder = folder.and_then(Path::parent);
    }
    let version = folder
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let sha256 = sha256_of(path).unwrap_or_else(|e| format!("unread ({e})"));
    format!("{version} {sha256}")
}

/// **The mxr to run, by what checked it** (#2025): the newest mise has
/// installed, where that's the release pinned -- by its sha256 here -- or
/// one the nightly update checked, by the sha256 it recorded
/// (`tool-updates.jsonl`); else the release pinned, if it's installed. A
/// newer one with none recorded -- installed by hand, or never checked --
/// isn't run. `None` while neither is installed.
fn runnable_release(
    home: &Path,
    mise: &Path,
    version: &str,
    sha256: &str,
) -> Result<Option<PathBuf>> {
    if let Some(newer) = checked_newer(home, mise, version) {
        return Ok(Some(newer));
    }
    installed_release(mise, version, sha256)
}

/// **The version of the mxr mail runs now** (#2041): what
/// [`runnable_release`] picks -- a newer one the night checked, else the
/// release pinned, by its sha256. `None` while neither is installed.
pub fn mxr_version_running(home: &Path, mise: &Path) -> Option<String> {
    let MxrSource::Release { version, sha256 } = MXR else {
        return None;
    };
    version_running(home, mise, version, sha256)
}

/// [`mxr_version_running`], with `version` pinned by `sha256`.
fn version_running(home: &Path, mise: &Path, version: &str, sha256: &str) -> Option<String> {
    if checked_newer(home, mise, version).is_some() {
        return vilago_core::mise::newest_installed(mise, MXR_SPEC);
    }
    installed_release(mise, version, sha256)
        .ok()
        .flatten()
        .map(|_| version.to_string())
}

/// **The newest mxr installed, where it's newer than `pinned` and the
/// nightly update checked it** (#2025), held to the sha256 it was checked
/// by. Why one isn't is said, and the pinned one is run. **Newer, by its
/// numbers** (#2045): a pin bumped above a version the night checked is
/// run, not the older one. **What the night holds it on** is the newest
/// here: an mxr that failed on the real store is held back from
/// (`toolupdate`'s fallback), and so is one recorded as failing since it was
/// checked ([`vilago_core::toolupdates::checked_sha256`]).
fn checked_newer(home: &Path, mise: &Path, pinned: &str) -> Option<PathBuf> {
    let newest = vilago_core::mise::newest_installed(mise, MXR_SPEC)
        .filter(|v| vilago_core::mise::newer_version(v, pinned))?;
    let updates = vilago_core::toolupdates::ToolUpdates::open(home)
        .and_then(|u| u.read_all())
        .unwrap_or_default();
    let Some(sha) = vilago_core::toolupdates::checked_sha256(&updates, MXR_SPEC, &newest) else {
        eprintln!(
            "vilago: mxr {newest} is installed, but the nightly update never checked it, so it \
             isn't run; {pinned} is"
        );
        return None;
    };
    match installed_release(mise, &newest, &sha) {
        Ok(found) => found,
        Err(e) => {
            eprintln!("vilago: {e:#}; {pinned} is run instead");
            None
        }
    }
}

/// **The released mxr if it is installed and is the one pinned**, without
/// installing it: `None` while mise doesn't have it (deploy's review of PR B,
/// m2: an ask must not wait on a download). mise is handed in so a test can
/// stand it in.
fn installed_release(mise: &Path, version: &str, sha256: &str) -> Result<Option<PathBuf>> {
    let Some(path) = pinned_binary(mise, MXR_SPEC, version, "mxr") else {
        return Ok(None);
    };
    check_release(&path, version, sha256)?;
    Ok(Some(path))
}

/// `path` is the release pinned, by its sha256, or it is refused, saying how
/// to clear it (deploy's review of PR B, n4).
fn check_release(path: &Path, version: &str, sha256: &str) -> Result<()> {
    let got = sha256_of(path)?;
    if got != sha256 {
        bail!(
            "{} is not the mxr {version} that is pinned: its sha256 is {got}, not {sha256}. \
             It is not run. `mise uninstall {MXR_SPEC}@{version}` removes it, and the next \
             use installs it again",
            path.display()
        );
    }
    Ok(())
}

/// **The mxr to run, or why not yet**, never waiting on a download: the
/// install, checked ([`runnable_release`]), or -- not there yet -- an install begun in the
/// background and an error saying to ask again. For the mail reader and each
/// send, which hold locks an install of minutes must not be held under
/// (deploy's review of PR B, m2). Our own build is never downloaded: a
/// missing one says where it goes.
pub fn installed_or_installing(home: &Path) -> Result<PathBuf> {
    match MXR {
        MxrSource::Release { version, sha256 } => {
            release_runs_on(std::env::consts::ARCH)?;
            // **Not looked at while it is installed** (#1218): see
            // [`installing`].
            if let (false, Some(mise)) = (installing(home), vilago_core::mise::bin()) {
                match runnable_release(home, &mise, version, sha256) {
                    Ok(Some(p)) => return Ok(p),
                    Ok(None) => {}
                    // Not the one pinned: the install replaces it
                    // ([`release_mxr`]).
                    Err(e) => eprintln!("vilago: {e:#}; installing it again"),
                }
            }
            install_mxr_in_background(home);
            Err(not_ready(home))
        }
        MxrSource::Local { build, sha256 } => local_mxr(home, build, sha256),
    }
}

/// **[`ensure_mxr`] on a thread of its own**, unless one is running for
/// `home` already; what it found is logged. Boot calls it where mail is
/// linked, so the first ask finds mxr there.
///
/// **One that failed is noted** (#1218), and said to the asks that find mail
/// not ready ([`not_ready`]); the next waits [`RETRY_AFTER`].
pub fn install_mxr_in_background(home: &Path) {
    install_in_background(home, ensure_mxr);
}

/// [`install_mxr_in_background`], installing with `install`.
fn install_in_background(home: &Path, install: fn(&Path) -> Result<PathBuf>) {
    {
        let mut all = installs(home);
        let waits = all
            .failed
            .get(home)
            .is_some_and(|(at, _)| at.elapsed() < RETRY_AFTER);
        if waits || !all.running.insert(home.to_path_buf()) {
            return;
        }
    }
    let h = home.to_path_buf();
    std::thread::spawn(move || {
        // **Off the running list whatever happens** (#1218): a panic in the
        // install left the home installing for the life of the process.
        struct Done(PathBuf);
        impl Drop for Done {
            fn drop(&mut self) {
                installs(&self.0).running.remove(&self.0);
            }
        }
        let _done = Done(h.clone());
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| install(&h)))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("the install panicked")));
        match got {
            Ok(p) => {
                installs(&h).failed.remove(&h);
                eprintln!("vilago: mxr ready: {}", p.display());
            }
            Err(e) => {
                eprintln!("vilago: mxr wasn't installed: {e:#}");
                installs(&h)
                    .failed
                    .insert(h.clone(), (std::time::Instant::now(), format!("{e:#}")));
            }
        }
    });
}

/// Where our mxr build `build` is placed: `<home>/mxr-builds/<build>/mxr`.
/// Its own directory, so the daemon's sandbox, which grants the binary's
/// install root, is granted that and nothing more of the home.
pub(crate) fn local_mxr_path(home: &Path, build: &str) -> PathBuf {
    home.join("mxr-builds").join(build).join("mxr")
}

/// **Our build, if it is there and is the one pinned.** A missing file says
/// where it goes; one whose sha256 is not `sha256` is refused.
fn local_mxr(home: &Path, build: &str, sha256: &str) -> Result<PathBuf> {
    let path = local_mxr_path(home, build);
    if !path.is_file() {
        bail!(
            "mxr {build} is not installed: it is a build of our own, not a download. \
             Put it at {}, then Gmail can be read.",
            path.display()
        );
    }
    let got = sha256_of(&path)?;
    if got != sha256 {
        bail!(
            "{} is not the mxr {build} that is pinned: its sha256 is {got}, not {sha256}",
            path.display()
        );
    }
    Ok(path)
}

/// The sha256 of `path` in hex, remembered for as long as the file keeps
/// its length and modification time, so a daemon start, a send and a check
/// after it hash a large binary once.
fn sha256_of(path: &Path) -> Result<String> {
    use sha2::Digest as _;
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Seen = HashMap<PathBuf, (u64, std::time::SystemTime, String)>;
    static SEEN: OnceLock<Mutex<Seen>> = OnceLock::new();
    let meta = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
    let stamp = (meta.len(), meta.modified()?);
    let seen = SEEN.get_or_init(Default::default);
    if let Some((len, when, hex)) = seen.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
        if (*len, *when) == stamp {
            return Ok(hex.clone());
        }
    }
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let hex: String = sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    seen.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf(), (stamp.0, stamp.1, hex.clone()));
    Ok(hex)
}

/// Install a mise tool at `version` if that version is not installed, and
/// return its binary. Resolved through mise, never a composed path (#244).
/// Never `latest`: a newer release is the nightly update's to fetch, and
/// check (#2025).
fn ensure_mise_tool(mise: &Path, spec: &str, version: &str, binary: &str) -> Result<PathBuf> {
    if pinned_binary(mise, spec, version, binary).is_none() {
        vilago_core::mise::install(mise, spec, version)
            .with_context(|| format!("installing {binary} {version}"))?;
    }
    pinned_binary(mise, spec, version, binary)
        .with_context(|| format!("{binary} {version} is installed but its binary was not found"))
}

/// `binary` of `spec` at exactly `version`, when that version is installed.
fn pinned_binary(mise: &Path, spec: &str, version: &str, binary: &str) -> Option<PathBuf> {
    vilago_core::mise::bin_paths(mise, spec, version)
        .into_iter()
        .map(|d| d.join(binary))
        .find(|p| p.exists())
}

/// **`tool` in a venv of its own, from its pinned requirements**, with the
/// system Python, and `<tree>/bin/<tool>` linked to it.
///
/// The venv is `<tree>/tools/<tool>`; the requirements it was built from are
/// kept in it as `.vilago-requirements.txt`, with the version of the Python
/// it was made on ([`kept_requirements`]). When they are the pinned ones on
/// the system Python's version now, the tool is linked, and the venv was made
/// on [`SYSTEM_PYTHON`], nothing runs -- which is what makes the lazy
/// `calendar::sync` call cheap. Otherwise -- first setup, a bump of the pins,
/// a tree `uv tool install` made before #462, a venv made on another Python,
/// or on another version of the system one (the image's move to Debian 13) --
/// the venv is made afresh.
///
/// `UV_PYTHON=/usr/bin/python3` with `UV_PYTHON_DOWNLOADS=never` makes the venv
/// on the system Python -- under `/usr`, already granted to a turn read-only --
/// so agent-run `khal` needs only the uv tree granted, and uv never fetches a
/// Python of its own.
/// `HOME` and `XDG_CACHE_HOME` are pinned under the tree so uv writes its cache
/// there, not into the operator's home.
fn install_pinned(uv: &Path, home: &Path, tool: &str, requirements: &str) -> Result<()> {
    let root = uv_tools_root(home);
    let venv = root.join("tools").join(tool);
    let kept = venv.join(".vilago-requirements.txt");
    let link = uv_bin_dir(home).join(tool);
    let requirements = kept_requirements(requirements);
    let built_from_these = std::fs::read_to_string(&kept).is_ok_and(|k| k == requirements);
    if built_from_these && made_on_system_python(&venv) && link.exists() {
        return Ok(());
    }
    if venv.exists() {
        std::fs::remove_dir_all(&venv)
            .with_context(|| format!("removing the old {}", venv.display()))?;
    }
    let run = |args: &[&std::ffi::OsStr]| -> Result<()> {
        let out = std::process::Command::new(uv)
            .args(args)
            .env("UV_PYTHON", SYSTEM_PYTHON)
            .env("UV_PYTHON_DOWNLOADS", "never")
            .env("UV_NO_MODIFY_PATH", "1")
            .env("HOME", home)
            .env("XDG_CACHE_HOME", root.join("cache"))
            .output()
            .with_context(|| format!("running uv for {tool}"))?;
        if !out.status.success() {
            // The words a turn repeats: uv's own reason, trimmed.
            let why = String::from_utf8_lossy(&out.stderr);
            bail!("installing {tool} failed: {}", why.trim());
        }
        Ok(())
    };
    run(&["venv".as_ref(), venv.as_os_str()])?;
    std::fs::write(&kept, &requirements).with_context(|| format!("writing {}", kept.display()))?;
    let python = venv.join("bin").join("python");
    run(&[
        "pip".as_ref(),
        "install".as_ref(),
        "--python".as_ref(),
        python.as_os_str(),
        "--require-hashes".as_ref(),
        "-r".as_ref(),
        kept.as_os_str(),
    ])?;
    let installed = venv.join("bin").join(tool);
    if !installed.exists() {
        bail!(
            "installing {tool} reported success but {} is missing",
            installed.display()
        );
    }
    std::fs::create_dir_all(uv_bin_dir(home))?;
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&installed, &link)
        .with_context(|| format!("linking {}", link.display()))?;
    Ok(())
}

/// **What a venv keeps as `.vilago-requirements.txt`**: its pins, and a last
/// line naming the `major.minor` of the system Python it is made on. Debian
/// 13's `python3` is 3.13 in the same `/usr/bin` as Debian 12's 3.11, so
/// `pyvenv.cfg`'s `home` is the same, but a venv keeps its packages under
/// `python3.11` and on 3.13 none of them is found (Yuki, 2026-10-23). Here,
/// not read from `pyvenv.cfg`, so a rollback is covered too: a vilago from
/// before this compares the file with the bare pins, and makes the venv again
/// on its own Python.
fn kept_requirements(pins: &str) -> String {
    let version = system_python_version().unwrap_or("unknown");
    format!("{pins}# made on Python {version}\n")
}

/// **The system Python's `major.minor`**, asked of it once. `None` when it
/// can't be run: the kept line then names no version, and making the venv
/// again says why it can't be.
fn system_python_version() -> Option<&'static str> {
    static VERSION: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    VERSION
        .get_or_init(|| {
            let out = std::process::Command::new(SYSTEM_PYTHON)
                .args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"])
                .output()
                .ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
                .filter(|v| !v.is_empty())
        })
        .as_deref()
}

/// Whether `venv` was made on [`SYSTEM_PYTHON`]: its `pyvenv.cfg` has a
/// `home = ` line naming the directory that Python is in. MEASURED on base: uv
/// writes `home = /usr/bin` for `/usr/bin/python3`.
fn made_on_system_python(venv: &Path) -> bool {
    let want = Path::new(SYSTEM_PYTHON).parent();
    std::fs::read_to_string(venv.join("pyvenv.cfg")).is_ok_and(|cfg| {
        cfg.lines().any(|l| {
            l.split_once('=')
                .is_some_and(|(k, v)| k.trim() == "home" && Some(Path::new(v.trim())) == want)
        })
    })
}

/// **Whether the calendar tools were ever installed here**: a venv tree under
/// [`uv_tools_root`]. What boot asks before making them ready (Debian 13;
/// deploy), so a home that never set mail up installs nothing.
pub fn tools_were_installed(home: &Path) -> bool {
    uv_tools_root(home).join("tools").is_dir()
}

/// **`vilago tools`: the mail and calendar tools made ready now** (Debian
/// 13; deploy): what a mail setup starts in the background, and boot again
/// where they were installed. For an operator after an image change; sync,
/// since it spawns mise and uv.
pub fn tools_cmd(home: &Path) -> Result<()> {
    let t = ensure_calendar_mail_tools(home)?;
    println!(
        "vilago: calendar tools ready: uv {}, vdirsyncer {}, khal {} (in {})",
        t.uv.display(),
        t.vdirsyncer.display(),
        t.khal.display(),
        t.bin_dir.display()
    );
    match ensure_mxr(home) {
        Ok(p) => println!("vilago: mxr ready: {}", p.display()),
        Err(e) => println!("vilago: mxr isn't ready: {e:#}"),
    }
    Ok(())
}

/// An exclusive flock held for the lifetime of the returned file; closing it
/// (on drop) releases the lock. Blocks until it is held, so a second caller
/// waits for the first install rather than starting its own.
fn lock(path: &Path) -> Result<File> {
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("lock {}", path.display()));
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in mise, driven by files under `<dir>/installs/<spec-slug>`,
    /// logging every call to `<dir>/mise.log`.
    ///
    /// It answers `install --yes <spec>@<v>` and `bin-paths <spec>@<v>` (and
    /// `latest`, which `provision` must never ask), and on installing uv
    /// writes a stand-in uv that logs to `<dir>/uv.log` and fakes `uv venv
    /// <dir>` and `uv pip install --python <venv>/bin/python --require-hashes
    /// -r <file>` -- refusing a pip install without `--require-hashes`.
    /// Everything is a file the test can inspect; nothing reaches the
    /// network.
    fn fake_mise(dir: &Path) -> PathBuf {
        let script = format!(
            r#"#!/usr/bin/env bash
set -euo pipefail
ROOT="{root}"
slug() {{ printf '%s' "$1" | tr '/:' '__'; }}
echo "$*" >> "$ROOT/mise.log"
cmd="$1"; shift
case "$cmd" in
  latest)
    spec="$1"; shift || true
    d="$ROOT/installs/$(slug "$spec")"
    if [ "${{1:-}}" = "--installed" ]; then
      [ -f "$d/version" ] && cat "$d/version" || true
    else
      echo "9.9.9"
    fi
    ;;
  install)
    # install --yes <spec>@<version>
    shift # --yes
    specver="$1"
    spec="${{specver%@*}}"; ver="${{specver#*@}}"
    d="$ROOT/installs/$(slug "$spec")"
    mkdir -p "$d/bin"
    echo "$ver" > "$d/version"
    case "$spec" in
      *mxr*) printf '#!/bin/sh\ntrue\n' > "$d/bin/mxr"; chmod +x "$d/bin/mxr" ;;
      *uv*)
        # A stand-in uv: `venv <dir>` makes <dir>/bin/python, and a
        # pyvenv.cfg whose `home` is the directory of UV_PYTHON, as uv writes
        # it for an interpreter named by path; `pip install
        # --python <venv>/bin/python --require-hashes -r <file>` makes
        # <venv>/bin/<tool>, <tool> being the venv's name.
        cat > "$d/bin/uv" <<UV
#!/usr/bin/env bash
set -euo pipefail
echo "\$*" >> "$ROOT/uv.log"
case "\$1" in
  venv) mkdir -p "\$2/bin"; : > "\$2/bin/python"
    printf 'home = %s\\n' "\$(dirname "\$UV_PYTHON")" > "\$2/pyvenv.cfg" ;;
  pip)
    [ "\$2" = install ] && [ "\$3" = --python ] && [ "\$5" = --require-hashes ] && [ "\$6" = -r ] \
      || {{ echo "unexpected uv pip call: \$*" >&2; exit 2; }}
    venv=\$(dirname "\$(dirname "\$4")")
    tool=\$(basename "\$venv")
    printf '#!/bin/sh\\ntrue\\n' > "\$venv/bin/\$tool"; chmod +x "\$venv/bin/\$tool" ;;
  *) echo "unexpected uv call: \$*" >&2; exit 2 ;;
esac
UV
        chmod +x "$d/bin/uv"
        ;;
    esac
    ;;
  bin-paths)
    specver="$1"; spec="${{specver%@*}}"
    echo "$ROOT/installs/$(slug "$spec")/bin"
    ;;
  uninstall)
    specver="$1"; spec="${{specver%@*}}"
    rm -rf "$ROOT/installs/$(slug "$spec")"
    ;;
  *) echo "unexpected mise call: $cmd $*" >&2; exit 2 ;;
esac
"#,
            root = dir.display()
        );
        let mise = dir.join("mise");
        vilago_core::test_support::write_script(&mise, &script).unwrap();
        mise
    }

    #[test]
    fn provision_installs_the_calendar_tools_and_returns_where_they_landed() {
        let home = vilago_core::test_support::scratch("captools-provision");
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        let mise = fake_mise(&home);

        let tools = provision(&home, &mise).expect("provision succeeds");

        assert!(tools.uv.exists(), "uv binary at {}", tools.uv.display());
        assert_eq!(tools.vdirsyncer, uv_bin_dir(&home).join("vdirsyncer"));
        assert_eq!(tools.khal, uv_bin_dir(&home).join("khal"));
        assert!(tools.vdirsyncer.exists(), "vdirsyncer was installed");
        assert!(tools.khal.exists(), "khal was installed");
    }

    /// A second call with everything present runs no uv -- what makes the
    /// lazy `calendar::sync` call cheap. Proven by breaking uv after the first
    /// call: only the tool whose link is gone is installed again, and fails.
    #[test]
    fn a_second_call_reinstalls_nothing() {
        let home = vilago_core::test_support::scratch("captools-idempotent");
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        let mise = fake_mise(&home);

        provision(&home, &mise).expect("first provision");
        // Break uv so any attempt to install again would error.
        std::fs::remove_file(uv_bin_dir(&home).join("vdirsyncer")).unwrap_or(());
        std::fs::write(
            home.join("installs/aqua_astral-sh_uv/bin/uv"),
            "#!/bin/sh\nexit 3\n",
        )
        .unwrap();
        // vdirsyncer is gone, so the second call WILL try to install it, and the
        // broken uv makes that fail -- proving the guard runs uv only when a
        // tool is missing (khal is still present and is not reinstalled).
        let err = provision(&home, &mise).unwrap_err().to_string();
        assert!(
            err.contains("installing vdirsyncer failed"),
            "the missing tool is reinstalled and the present one is not: {err}"
        );
    }

    /// **What these install is what a removal refuses** (Yuki, 2026-10-09):
    /// `installs::HARNESS_NEEDS` names the harness's own uv and mxr, by the
    /// specs installed here.
    #[test]
    fn the_harness_needs_what_captools_installs() {
        for spec in [UV_SPEC, MXR_SPEC] {
            assert!(
                vilago_core::installs::harness_needs("", spec).is_some(),
                "{spec} is not in HARNESS_NEEDS"
            );
        }
    }

    /// **Only the pinned versions are installed** (#462): with no uv, mise
    /// installs it at `UV_VERSION` -- nothing newer is fetched here, which is
    /// the nightly update's to do (#2025), and mxr is not this install's
    /// ([`ensure_mxr`]) -- and each Python tool is installed into its own venv
    /// with `--require-hashes` from its pinned file, kept beside it.
    #[test]
    fn only_the_pinned_versions_are_installed() {
        let home = vilago_core::test_support::scratch("captools-pinned");
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        let mise = fake_mise(&home);
        let tools = provision(&home, &mise).expect("provision succeeds");

        let asked = std::fs::read_to_string(home.join("mise.log")).unwrap();
        assert!(
            !asked.contains("mxr"),
            "mxr is installed with the calendar tools: {asked}"
        );
        assert!(
            asked.contains(&format!("install --yes aqua:astral-sh/uv@{UV_VERSION}")),
            "{asked}"
        );
        assert!(
            !asked
                .lines()
                .any(|l| l.starts_with("latest") && !l.ends_with("--installed")),
            "what's newest to fetch was asked: {asked}"
        );

        let ran = std::fs::read_to_string(home.join("uv.log")).unwrap();
        for (tool, requirements) in PINNED {
            let venv = uv_tools_root(&home).join("tools").join(tool);
            assert!(
                ran.contains(&format!(
                    "pip install --python {} --require-hashes -r {}",
                    venv.join("bin/python").display(),
                    venv.join(".vilago-requirements.txt").display()
                )),
                "{tool}: {ran}"
            );
            assert_eq!(
                std::fs::read_to_string(venv.join(".vilago-requirements.txt")).unwrap(),
                kept_now(requirements)
            );
            assert_eq!(
                std::fs::read_link(uv_bin_dir(&home).join(tool)).unwrap(),
                venv.join("bin").join(tool)
            );
        }
        assert_eq!(
            std::fs::read_link(&tools.khal)
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap(),
            uv_tools_root(&home).join("tools/khal")
        );
    }

    /// **A venv built from other pins is made again** (#462): a bump of a
    /// requirements file, or a tree #460's unpinned `uv tool install` made,
    /// is not kept because its link exists.
    #[test]
    fn a_venv_from_other_pins_is_made_again() {
        let home = vilago_core::test_support::scratch("captools-repin");
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        let mise = fake_mise(&home);
        provision(&home, &mise).expect("first provision");
        let kept = uv_tools_root(&home).join("tools/khal/.vilago-requirements.txt");
        std::fs::write(&kept, "khal==0.13.0 --hash=sha256:old\n").unwrap();
        let before = std::fs::read_to_string(home.join("uv.log"))
            .unwrap()
            .lines()
            .count();

        provision(&home, &mise).expect("second provision");
        let after: Vec<String> = std::fs::read_to_string(home.join("uv.log"))
            .unwrap()
            .lines()
            .skip(before)
            .map(str::to_string)
            .collect();
        assert_eq!(after.len(), 2, "khal alone is made again: {after:?}");
        assert!(after.iter().all(|l| l.contains("tools/khal")), "{after:?}");
        assert_eq!(
            std::fs::read_to_string(&kept).unwrap(),
            kept_now(PINNED[1].1)
        );
    }

    /// **A venv made on another Python is made again, on the system one**:
    /// base's khal venv was made on Homebrew's Python, which no turn is
    /// granted, and its pins and link were both right.
    #[test]
    fn a_venv_on_another_python_is_made_again_on_the_system_one() {
        let home = vilago_core::test_support::scratch("captools-python");
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        let mise = fake_mise(&home);
        provision(&home, &mise).expect("first provision");
        let tools = uv_tools_root(&home).join("tools");
        for (tool, _) in PINNED {
            assert_eq!(
                std::fs::read_to_string(tools.join(tool).join("pyvenv.cfg")).unwrap(),
                "home = /usr/bin\n",
                "{tool} was not made on {SYSTEM_PYTHON}"
            );
        }
        std::fs::write(
            tools.join("khal/pyvenv.cfg"),
            "home = /home/linuxbrew/.linuxbrew/opt/python@3.14/bin\nversion_info = 3.14.7\n",
        )
        .unwrap();
        let before = std::fs::read_to_string(home.join("uv.log"))
            .unwrap()
            .lines()
            .count();

        provision(&home, &mise).expect("second provision");
        let after: Vec<String> = std::fs::read_to_string(home.join("uv.log"))
            .unwrap()
            .lines()
            .skip(before)
            .map(str::to_string)
            .collect();
        assert_eq!(after.len(), 2, "khal alone is made again: {after:?}");
        assert!(after.iter().all(|l| l.contains("tools/khal")), "{after:?}");
        assert_eq!(
            std::fs::read_to_string(tools.join("khal/pyvenv.cfg")).unwrap(),
            "home = /usr/bin\n"
        );
    }

    /// The system Python's `major.minor`, asked here rather than of the code
    /// under test.
    fn python_here() -> String {
        let out = std::process::Command::new(SYSTEM_PYTHON)
            .args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{SYSTEM_PYTHON} didn't run");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// What a venv made now keeps as `.vilago-requirements.txt`.
    fn kept_now(requirements: &str) -> String {
        format!("{requirements}# made on Python {}\n", python_here())
    }

    /// `provision` again after `kept` was written as `khal`'s
    /// `.vilago-requirements.txt`: the uv calls it made.
    fn provision_after_khal_kept(home: &Path, mise: &Path, kept: &str) -> Vec<String> {
        let file = uv_tools_root(home).join("tools/khal/.vilago-requirements.txt");
        std::fs::write(&file, kept).unwrap();
        let log = || {
            std::fs::read_to_string(home.join("uv.log"))
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        let before = log().len();
        provision(home, mise).expect("provision again");
        log().into_iter().skip(before).collect()
    }

    /// **A venv a vilago from before Debian 13 made is made again** (Yuki,
    /// 2026-10-23): it kept the bare pins, and was made on bookworm's Python
    /// 3.11. Debian 13's `python3` is 3.13 in the same `/usr/bin`, so its
    /// `pyvenv.cfg` looks right, but its packages are under `python3.11`.
    #[test]
    fn a_venv_kept_by_a_vilago_from_before_debian_13_is_made_again() {
        let home = vilago_core::test_support::scratch("captools-before-13");
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        let mise = fake_mise(&home);
        provision(&home, &mise).expect("first provision");
        let after = provision_after_khal_kept(&home, &mise, PINNED[1].1);
        assert_eq!(after.len(), 2, "khal alone is made again: {after:?}");
        assert!(after.iter().all(|l| l.contains("tools/khal")), "{after:?}");
    }

    /// **Rolled back, a vilago from before Debian 13 makes these venvs
    /// again** on its own Python: it makes again any venv whose kept file is
    /// not the bare pins, so this one's never is.
    #[test]
    fn a_vilago_from_before_debian_13_would_make_these_venvs_again() {
        let home = vilago_core::test_support::scratch("captools-rollback");
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        provision(&home, &fake_mise(&home)).expect("provision");
        for (tool, requirements) in PINNED {
            let kept = uv_tools_root(&home)
                .join("tools")
                .join(tool)
                .join(".vilago-requirements.txt");
            assert_ne!(
                std::fs::read_to_string(kept).unwrap(),
                requirements,
                "{tool}: an older vilago would keep it"
            );
        }
    }

    /// **A venv made on another version of the system Python is made again**,
    /// and one made on this version is left alone.
    #[test]
    fn a_venv_made_on_another_version_of_the_system_python_is_made_again() {
        let home = vilago_core::test_support::scratch("captools-python-version");
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        let mise = fake_mise(&home);
        provision(&home, &mise).expect("first provision");
        let other = format!("{}# made on Python 2.7\n", PINNED[1].1);
        let after = provision_after_khal_kept(&home, &mise, &other);
        assert_eq!(after.len(), 2, "khal alone is made again: {after:?}");
        assert!(after.iter().all(|l| l.contains("tools/khal")), "{after:?}");
        let same = provision_after_khal_kept(&home, &mise, &kept_now(PINNED[1].1));
        assert_eq!(same, Vec::<String>::new(), "made again on the same Python");
    }

    /// **Boot makes the calendar tools again only where they were installed**
    /// (Debian 13; deploy): a home that never set mail up gets nothing.
    #[test]
    fn the_tools_count_as_installed_once_provisioned() {
        let home = vilago_core::test_support::scratch("captools-installed");
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        assert!(!tools_were_installed(&home), "a home with none");
        let mise = fake_mise(&home);
        provision(&home, &mise).expect("provision");
        assert!(tools_were_installed(&home), "once provisioned");
    }

    /// **Each pinned file pins its tool, and every requirement has a hash**:
    /// what `--require-hashes` needs, and what a regenerated file must keep.
    #[test]
    fn each_pinned_file_pins_its_tool_with_a_hash_for_every_requirement() {
        for (tool, version, requirements) in [
            ("vdirsyncer", "0.20.0", PINNED[0].1),
            ("khal", "0.14.1", PINNED[1].1),
        ] {
            assert!(
                requirements
                    .lines()
                    .any(|l| l.starts_with(&format!("{tool}=={version} "))),
                "{tool} is not pinned at {version}"
            );
            let mut pins = 0;
            let mut current: Option<String> = None;
            let mut hashed = std::collections::BTreeSet::new();
            for line in requirements.lines() {
                if line
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                {
                    let name = line.split("==").next().unwrap().to_string();
                    assert!(
                        line.contains("=="),
                        "{tool}: {line} is not pinned to one version"
                    );
                    pins += 1;
                    current = Some(name);
                } else if line.trim_start().starts_with("--hash=sha256:") {
                    hashed.insert(current.clone().expect("a hash before any requirement"));
                }
            }
            assert!(pins > 1, "{tool}: its dependencies are not pinned");
            assert_eq!(hashed.len(), pins, "{tool}: a requirement has no hash");
        }
    }

    /// **The pinned install, for real**: mise, uv and PyPI, into
    /// `VILAGO_LIVE_TOOLS_HOME`. Run by hand, with `MISE_DATA_DIR` and friends
    /// pointing at scratch so nothing lands in the operator's mise.
    #[test]
    #[ignore = "downloads mxr, uv and the Python tools; run by hand"]
    fn live_the_pinned_install() {
        let Some(home) = std::env::var_os("VILAGO_LIVE_TOOLS_HOME").map(PathBuf::from) else {
            return;
        };
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        let mise = vilago_core::mise::bin().expect("mise on PATH");
        let tools = provision(&home, &mise).unwrap();
        for (name, bin) in [
            ("uv", &tools.uv),
            ("vdirsyncer", &tools.vdirsyncer),
            ("khal", &tools.khal),
        ] {
            let out = std::process::Command::new(bin)
                .arg("--version")
                .output()
                .unwrap();
            println!(
                "LIVE: {name} {} -> {}",
                bin.display(),
                String::from_utf8_lossy(&out.stdout).trim()
            );
        }
        let again = std::time::Instant::now();
        provision(&home, &mise).unwrap();
        println!("LIVE: a second provision took {:?}", again.elapsed());
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::Digest as _;
        sha2::Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// **Our mxr build is used only when it is the one pinned**: a missing
    /// file says where it goes, a file with another sha256 is refused, and a
    /// file changed after it was checked is checked again.
    #[test]
    fn our_mxr_build_is_used_only_when_it_is_the_pinned_one() {
        let home = vilago_core::test_support::scratch("captools-local-mxr");
        let build = "0.6.40-test";
        let path = local_mxr_path(&home, build);
        let right = sha256_hex(b"the pinned build");

        let e = local_mxr(&home, build, &right).unwrap_err().to_string();
        assert!(e.contains("not installed"), "{e}");
        assert!(
            e.contains(&path.display().to_string()),
            "it says where: {e}"
        );

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"the pinned build").unwrap();
        assert_eq!(local_mxr(&home, build, &right).unwrap(), path);

        let e = local_mxr(&home, build, &sha256_hex(b"another"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("is not the mxr"), "{e}");

        std::fs::write(&path, b"a different build, a different length").unwrap();
        let e = local_mxr(&home, build, &right).unwrap_err().to_string();
        assert!(
            e.contains("is not the mxr"),
            "a changed file was not hashed again: {e}"
        );
    }

    /// **A released mxr is used only when its binary is the one pinned**:
    /// mise checks the file it downloads against GitHub's digest, and this
    /// checks the binary against [`MXR`]'s own, so a release published again
    /// under the same tag is refused.
    ///
    /// **One that is still not the one pinned once fetched again is removed**
    /// (#1218; deploy's review of PR B, n4), so nothing runs it, and the
    /// refusal says how it would be cleared.
    #[test]
    fn a_released_mxr_is_used_only_when_its_binary_is_the_pinned_one() {
        let home = vilago_core::test_support::scratch("captools-release-mxr");
        let mise = fake_mise(&home);
        let pinned = sha256_hex(b"#!/bin/sh\ntrue\n");
        let p = release_mxr(&mise, "0.6.160", &pinned).expect("the pinned binary");
        assert!(p.ends_with("bin/mxr"), "{}", p.display());
        let e = format!(
            "{:#}",
            release_mxr(&mise, "0.6.160", &sha256_hex(b"another")).unwrap_err()
        );
        assert!(e.contains("is not the mxr 0.6.160 that is pinned"), "{e}");
        assert!(
            e.contains("still not the one pinned, so it was removed"),
            "{e}"
        );
        assert!(
            e.contains("mise uninstall github:planetaryescape/mxr@0.6.160"),
            "{e}"
        );
        assert!(!p.exists(), "the binary not pinned stayed");
        let asked = std::fs::read_to_string(home.join("mise.log")).unwrap();
        assert_eq!(
            asked
                .matches("install --yes github:planetaryescape/mxr@0.6.160")
                .count(),
            2,
            "{asked}"
        );
    }

    /// **A half-written install is fetched again** (#1218): a binary mise
    /// left unpacked part way isn't the one pinned, so it is removed and
    /// fetched whole, and the whole one is used.
    #[test]
    fn a_half_written_mxr_is_fetched_again() {
        let home = vilago_core::test_support::scratch("captools-half-mxr");
        let mise = fake_mise(&home);
        let pinned = sha256_hex(b"#!/bin/sh\ntrue\n");
        let p = release_mxr(&mise, "0.6.160", &pinned).unwrap();
        std::fs::write(&p, b"#!/bin/sh\n").unwrap();
        assert_eq!(release_mxr(&mise, "0.6.160", &pinned).unwrap(), p);
        assert_eq!(sha256_hex(&std::fs::read(&p).unwrap()), pinned);
        let asked = std::fs::read_to_string(home.join("mise.log")).unwrap();
        assert!(
            asked.contains("uninstall github:planetaryescape/mxr@0.6.160"),
            "{asked}"
        );
    }

    /// **The pinned release is x86_64 Linux's**: another machine is refused
    /// plainly (deploy's review of PR B, n4), not as a binary "not pinned".
    #[test]
    fn another_machine_is_refused_plainly() {
        release_runs_on("x86_64").unwrap();
        let e = release_runs_on("aarch64").unwrap_err().to_string();
        assert!(e.contains("x86_64") && e.contains("aarch64"), "{e}");
    }

    /// **An ask while mxr is installed says it is getting ready** (#1218):
    /// mise names a version installed while it is still unpacking it, so the
    /// binary isn't looked at while mxr's install lock is held -- by this
    /// harness or anything else -- and is once it is free.
    #[test]
    fn mxr_is_installing_while_its_lock_is_held() {
        let home = vilago_core::test_support::scratch("captools-installing");
        assert!(!installing(&home), "no install has run");
        let root = uv_tools_root(&home);
        std::fs::create_dir_all(&root).unwrap();
        let held = lock(&root.join(MXR_INSTALL_LOCK)).unwrap();
        assert!(installing(&home));
        drop(held);
        assert!(!installing(&home));
    }

    /// **A failed install is said, and the next waits** (#1218): with the
    /// network down an ask says why mail isn't ready rather than "getting
    /// ready" each time, and doesn't start another install until
    /// [`RETRY_AFTER`]; a panic in the install is a failure too, and leaves
    /// nothing marked as running. One that succeeds clears the failure.
    #[test]
    fn a_failed_install_is_said_and_the_next_waits() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static TRIED: AtomicUsize = AtomicUsize::new(0);
        fn failing(_: &Path) -> Result<PathBuf> {
            TRIED.fetch_add(1, Ordering::SeqCst);
            bail!("the network is down")
        }
        fn panicking(_: &Path) -> Result<PathBuf> {
            panic!("an install that panics")
        }
        let settled = |home: &Path| {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while installs(home).running.contains(home) && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(
                !installs(home).running.contains(home),
                "still marked as running"
            );
        };
        let home = vilago_core::test_support::scratch("captools-install-failed");
        let said = not_ready(&home).to_string();
        assert!(said.contains("is being installed."), "{said}");
        install_in_background(&home, failing);
        settled(&home);
        let said = not_ready(&home).to_string();
        assert!(
            said.contains("failed (the network is down)") && said.contains("tried again in about"),
            "{said}"
        );
        install_in_background(&home, failing);
        settled(&home);
        assert_eq!(TRIED.load(Ordering::SeqCst), 1, "tried again at once");
        // Once the wait is over, tried again, saying how the last ended.
        installs(&home).failed.get_mut(&home).unwrap().0 =
            std::time::Instant::now().checked_sub(RETRY_AFTER).unwrap();
        let said = not_ready(&home).to_string();
        assert!(
            said.contains("the last try failed: the network is down"),
            "{said}"
        );
        install_in_background(&home, panicking);
        settled(&home);
        let said = not_ready(&home).to_string();
        assert!(said.contains("the install panicked"), "{said}");
        installs(&home).failed.remove(&home);
        install_in_background(&home, |_| Ok(PathBuf::from("/x/mxr")));
        settled(&home);
        assert!(!installs(&home).failed.contains_key(&home));
    }

    /// **The newest uv installed is used** (#2025): the nightly update's, and
    /// the pinned one isn't installed beside it.
    #[test]
    fn the_newest_uv_installed_is_used() {
        let home = vilago_core::test_support::scratch("captools-newest-uv");
        std::fs::create_dir_all(uv_tools_root(&home)).unwrap();
        let mise = fake_mise(&home);
        vilago_core::mise::install(&mise, UV_SPEC, "0.13.9").unwrap();
        let tools = provision(&home, &mise).expect("provision succeeds");
        assert!(tools.uv.ends_with("bin/uv"), "{}", tools.uv.display());
        let asked = std::fs::read_to_string(home.join("mise.log")).unwrap();
        assert!(
            !asked.contains(&format!("install --yes aqua:astral-sh/uv@{UV_VERSION}")),
            "{asked}"
        );
    }

    /// **The version mail runs** (#2041), what a freeze keeps it on: the
    /// release pinned, then a newer one the night checked; none while
    /// neither is installed.
    #[test]
    fn the_version_mail_runs_is_the_one_frozen() {
        let home = vilago_core::test_support::scratch("captools-running-mxr");
        let mise = fake_mise(&home);
        let pinned = sha256_hex(b"#!/bin/sh\ntrue\n");
        assert_eq!(version_running(&home, &mise, "0.6.160", &pinned), None);
        let p = release_mxr(&mise, "0.6.160", &pinned).unwrap();
        assert_eq!(
            version_running(&home, &mise, "0.6.160", &pinned).as_deref(),
            Some("0.6.160")
        );
        let slug = home.join("installs").join("github_planetaryescape_mxr");
        std::fs::write(slug.join("version"), "0.6.170\n").unwrap();
        let newer = b"#!/bin/sh\n# 0.6.170\n";
        std::fs::write(&p, newer).unwrap();
        vilago_core::toolupdates::ToolUpdates::open(&home)
            .unwrap()
            .record(vilago_core::toolupdates::Kind::Updated {
                tool: MXR_SPEC.into(),
                from: "0.6.160".into(),
                to: "0.6.170".into(),
                sha256: Some(sha256_hex(newer)),
            })
            .unwrap();
        assert_eq!(
            version_running(&home, &mise, "0.6.160", &pinned).as_deref(),
            Some("0.6.170")
        );
    }

    /// **A newer mxr is run only by the sha256 the nightly update checked**
    /// (#2025): one it never checked isn't -- nor taken for the release
    /// pinned, which it isn't -- nor one recorded with another sha256; one
    /// recorded with its own is.
    #[test]
    fn a_newer_mxr_is_run_only_by_the_sha256_the_update_checked() {
        let home = vilago_core::test_support::scratch("captools-newer-mxr");
        let mise = fake_mise(&home);
        let pinned = sha256_hex(b"#!/bin/sh\ntrue\n");
        let p = release_mxr(&mise, "0.6.160", &pinned).unwrap();
        assert_eq!(
            runnable_release(&home, &mise, "0.6.160", &pinned).unwrap(),
            Some(p.clone())
        );
        // The update's, as mise then has it.
        let slug = home.join("installs").join("github_planetaryescape_mxr");
        std::fs::write(slug.join("version"), "0.6.170\n").unwrap();
        let newer = b"#!/bin/sh\n# 0.6.170\n";
        std::fs::write(&p, newer).unwrap();
        assert!(
            runnable_release(&home, &mise, "0.6.160", &pinned).is_err(),
            "one never checked was run"
        );
        let store = vilago_core::toolupdates::ToolUpdates::open(&home).unwrap();
        let updated = |sha: &[u8]| vilago_core::toolupdates::Kind::Updated {
            tool: MXR_SPEC.into(),
            from: "0.6.160".into(),
            to: "0.6.170".into(),
            sha256: Some(sha256_hex(sha)),
        };
        store.record(updated(b"another")).unwrap();
        assert!(
            runnable_release(&home, &mise, "0.6.160", &pinned).is_err(),
            "one checked by another sha256 was run"
        );
        store.record(updated(newer)).unwrap();
        assert_eq!(
            runnable_release(&home, &mise, "0.6.160", &pinned).unwrap(),
            Some(p.clone())
        );
        // **A newer pin wins** (#2045): bumped above the one the night
        // checked, the older one isn't run, though it's the newest here --
        // the pinned one is looked for, and this stand-in's mise answers
        // with the one binary it has.
        let e = runnable_release(&home, &mise, "0.6.200", &pinned)
            .map_err(|e| e.to_string())
            .unwrap_err();
        assert!(e.contains("is not the mxr 0.6.200 that is pinned"), "{e}");
        // **Nor one that failed since it was checked** (#2045): on the
        // real store, after its check passed.
        store
            .record(vilago_core::toolupdates::Kind::Failed {
                tool: MXR_SPEC.into(),
                from: "0.6.160".into(),
                to: "0.6.170".into(),
                reason: "the reader couldn't start on it".into(),
                checked: true,
                sha256: Some(sha256_hex(newer)),
            })
            .unwrap();
        assert!(
            runnable_release(&home, &mise, "0.6.160", &pinned).is_err(),
            "one that failed on the real store was run"
        );
        store.record(updated(newer)).unwrap();
        assert_eq!(
            runnable_release(&home, &mise, "0.6.160", &pinned).unwrap(),
            Some(p),
            "checked again, and passed"
        );
    }

    /// **An installed mxr is found without installing it** (deploy's review
    /// of PR B, m2): nothing before mise has it -- so an ask never waits on a
    /// download -- then the binary once it is installed, and a refusal when
    /// it is not the one pinned.
    #[test]
    fn an_installed_mxr_is_found_without_installing_it() {
        let home = vilago_core::test_support::scratch("captools-installed-mxr");
        let mise = fake_mise(&home);
        let pinned = sha256_hex(b"#!/bin/sh\ntrue\n");
        assert!(installed_release(&mise, "0.6.160", &pinned)
            .unwrap()
            .is_none());
        let asked = std::fs::read_to_string(home.join("mise.log")).unwrap_or_default();
        assert!(!asked.contains("install "), "it installed: {asked}");
        let p = release_mxr(&mise, "0.6.160", &pinned).unwrap();
        assert_eq!(
            installed_release(&mise, "0.6.160", &pinned).unwrap(),
            Some(p)
        );
        let e = installed_release(&mise, "0.6.160", &sha256_hex(b"another"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("is not the mxr 0.6.160 that is pinned"), "{e}");
    }

    /// **`ensure_mxr` follows [`MXR`]**: with our build pinned, a home without
    /// it says where it goes, and mise is never asked.
    #[test]
    fn ensure_mxr_follows_the_pinned_source() {
        let home = vilago_core::test_support::scratch("captools-ensure-mxr");
        match MXR {
            MxrSource::Local { build, .. } => {
                let e = ensure_mxr(&home).unwrap_err().to_string();
                assert!(
                    e.contains(&local_mxr_path(&home, build).display().to_string()),
                    "{e}"
                );
            }
            // What it asks mise for: this version of this spec, then a binary
            // checked against a sha256 (deploy's review of PR B, n3).
            MxrSource::Release { version, sha256 } => {
                assert_eq!(
                    (MXR_SPEC, version),
                    ("github:planetaryescape/mxr", "0.6.160")
                );
                assert!(
                    sha256.len() == 64 && sha256.chars().all(|c| c.is_ascii_hexdigit()),
                    "{sha256}"
                );
                let mise = fake_mise(&home);
                release_mxr(&mise, version, &sha256_hex(b"#!/bin/sh\ntrue\n")).unwrap();
                let asked = std::fs::read_to_string(home.join("mise.log")).unwrap();
                assert!(
                    asked.contains(&format!("install --yes {MXR_SPEC}@{version}")),
                    "{asked}"
                );
            }
        }
    }

    /// `capability_roots` is empty until the tools are there, then names the uv
    /// tree and nothing else -- not mxr, which no agent runs, even on a
    /// machine whose mise has it installed.
    #[test]
    fn capability_roots_appear_only_once_installed() {
        let home = vilago_core::test_support::scratch("captools-roots");
        assert!(
            capability_roots(&home).is_empty(),
            "nothing granted before setup"
        );
        std::fs::create_dir_all(uv_bin_dir(&home)).unwrap();
        assert_eq!(
            capability_roots(&home),
            vec![uv_tools_root(&home)],
            "the uv tree, and only it"
        );
    }

    /// **An mxr is named by its install folder, never by `bin`** (#2206):
    /// `<version>/mxr` (what mise unpacks, up to 0.6.261) and
    /// `mxr-builds/<build>/mxr` (ours) by the folder the binary is in, and
    /// `<version>/bin/mxr` (a release that ships a launcher beside its
    /// `mxr-runtime`, from 0.6.312) by the folder above `bin`. The sha256 is
    /// always the file's at the path, which for the launcher layout is
    /// `bin/mxr`, not the runtime beside it.
    #[test]
    fn an_mxr_is_named_by_its_install_folder_not_by_bin() {
        let home = vilago_core::test_support::scratch("captools-label");
        let put = |rel: &str, body: &[u8]| -> PathBuf {
            let p = home.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, body).unwrap();
            p
        };
        let release = put("installs/0.6.261/mxr", b"release");
        let ours = put("mxr-builds/0.6.312-b1/mxr", b"ours");
        let launcher = put("installs/0.6.312/bin/mxr", b"launcher");
        put("installs/0.6.312/bin/mxr-runtime", b"runtime");
        assert_eq!(
            mxr_label(&release),
            format!("0.6.261 {}", sha256_hex(b"release"))
        );
        assert_eq!(
            mxr_label(&ours),
            format!("0.6.312-b1 {}", sha256_hex(b"ours"))
        );
        assert_eq!(
            mxr_label(&launcher),
            format!("0.6.312 {}", sha256_hex(b"launcher"))
        );
    }
}
