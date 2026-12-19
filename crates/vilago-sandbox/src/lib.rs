//! Landlock confinement for spawned agent processes.
//!
//! Measured basis: `docs/spikes/2026-09-12-landlock.md` and
//! `docs/spikes/2026-09-12-mcp-over-socket.md`.
//!
//! **Raw syscalls, not the `landlock` crate, and that is not a style choice.**
//! The crate at 0.4.7 — the latest published — knows ABI 5; this kernel reports
//! ABI 10, and three rights above that line are exactly the ones separating one
//! agent from another: `FS_RESOLVE_UNIX` (pathname unix sockets),
//! `SCOPE_ABSTRACT_UNIX_SOCKET` (abstract sockets have no path, so no path rule
//! could ever bound them) and `SCOPE_SIGNAL`. Worse, the crate reports
//! `FullyEnforced` while leaving them unhandled, because "fully" means every
//! right *it* knows about. MEASURED: a confined process connected to a socket
//! whose directory it could neither list nor read.
//!
//! **An unhandled right is an unchecked right, so what is unchecked is named.**
//! [`Sandbox::build`] handles only the rights the running ABI carries (the ABI
//! each right arrived at is in `rights_for`), and [`unenforced`] lists the gaps
//! for a person; the harness prints them at every boot. The floor is ABI 4 —
//! the oldest kernel a stock cloud image runs — which keeps the whole
//! filesystem boundary and gives up the IPC one; see
//! `docs/adr/0009-the-sandbox-floor-is-four.md`.

use anyhow::{bail, Context, Result};
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod hidden;
pub mod netns;
mod sockets;

const SYS_CREATE: libc::c_long = 444;
const SYS_ADD_RULE: libc::c_long = 445;
const SYS_RESTRICT: libc::c_long = 446;
const RULE_PATH_BENEATH: libc::c_int = 1;

const FS_BASE: u64 = 0x1fff; // EXECUTE..MAKE_SYM
const FS_REFER: u64 = 1 << 13;
const FS_TRUNCATE: u64 = 1 << 14;
const FS_IOCTL_DEV: u64 = 1 << 15;
const FS_RESOLVE_UNIX: u64 = 1 << 16;

const FS_EXECUTE: u64 = 1 << 0;
const FS_WRITE_FILE: u64 = 1 << 1;
const FS_READ_FILE: u64 = 1 << 2;
const FS_READ_DIR: u64 = 1 << 3;

/// The rights that mean anything on a **file**. Everything else — MAKE_*,
/// REMOVE_*, READ_DIR, REFER — describes operations *within a directory*, and
/// the kernel rejects a rule offering them on a non-directory with `EINVAL`.
///
/// MEASURED: granting `/dev/null` with the full mask fails
/// `add_rule "/dev/null": Invalid argument (os error 22)`. Every turn would
/// have failed at spawn, loudly — but only once something needed to grant a
/// single file rather than a tree, which is exactly what narrowing `/dev` from
/// a directory to its nodes required.
const FS_FILE_ONLY: u64 = FS_EXECUTE | FS_WRITE_FILE | FS_READ_FILE | FS_TRUNCATE | FS_IOCTL_DEV;

const NET_ALL: u64 = 0b1111;
const SCOPE_ABSTRACT_UNIX: u64 = 1 << 0;
const SCOPE_SIGNAL: u64 = 1 << 1;

/// A rule on one port, `landlock_net_port_attr` (#1067).
const RULE_NET_PORT: libc::c_int = 2;
/// The TCP rights, from ABI 4. `NET_ALL` is these and the two UDP ones.
const NET_BIND_TCP: u64 = 1 << 0;
const NET_CONNECT_TCP: u64 = 1 << 1;
/// The UDP rights, from ABI 10: bind to a local port, and set or send to a
/// remote one (`LANDLOCK_ACCESS_NET_CONNECT_SEND_UDP`).
const NET_BIND_UDP: u64 = 1 << 2;
const NET_SEND_UDP: u64 = 1 << 3;

/// The oldest ABI this harness will run on.
///
/// **A decision, not a capability limit** (owner, 2026-09-19): Ubuntu 24.04
/// LTS reports ABI 4, and refusing it meant the harness would not serve on a
/// stock cloud image at all. ABI 4 still enforces every FILESYSTEM right — the
/// boundary that keeps an agent out of the operator's files and another agent's
/// workspace. What it cannot enforce is named by [`unenforced`] and printed at
/// every boot. Below 4 the kernel predates network rights and is not carried.
pub const MIN_ABI: i64 = 4;

/// The ABI at which each right this crate handles arrived.
///
/// From `/usr/include/linux/landlock.h`'s per-right "available since" notes.
/// MEASURED 2026-09-19: `landlock_create_ruleset` rejects a handled bit the
/// kernel does not know with `EINVAL` — an ABI-10 kernel accepted bit 16 and
/// refused a never-defined bit 20 — so a mask that ignored these would fail to
/// build rather than under-confine.
const ABI_REFER: i64 = 2;
const ABI_TRUNCATE: i64 = 3;
const ABI_NET_TCP: i64 = 4;
const ABI_IOCTL_DEV: i64 = 5;
const ABI_SCOPED: i64 = 6;
pub const ABI_RESOLVE_UNIX: i64 = 9;
const ABI_NET_UDP: i64 = 10;

#[repr(C)]
#[derive(Clone, Copy)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

/// `landlock_net_port_attr`: two u64s, so not packed. The port is in host
/// order (the header says so).
#[repr(C)]
struct NetPortAttr {
    allowed_access: u64,
    port: u64,
}

/// What the kernel offers. Read it before deciding anything.
pub fn abi_version() -> i64 {
    unsafe { libc::syscall(SYS_CREATE, std::ptr::null::<u8>(), 0usize, 1u32) as i64 }
}

/// **The variable that makes a test needing Landlock fail where there's none**
/// (#1919), rather than skip: the gate sets it, so a test of the sandbox
/// can't pass on a host with no sandbox to test. Anything but empty or `0`.
pub const NEED_LANDLOCK: &str = "VILAGO_TESTS_NEED_LANDLOCK";

/// **Whether a test that needs Landlock runs here** (#1919): true where this
/// kernel has it ([`MIN_ABI`]). Where it hasn't, the test is skipped, and
/// says so -- unless [`NEED_LANDLOCK`] is set, and then it fails. Every test
/// that would return early without Landlock asks this.
pub fn landlock_for_tests() -> bool {
    landlock_for_tests_at(abi_version(), std::env::var_os(NEED_LANDLOCK))
}

/// [`landlock_for_tests`], for a kernel's `abi` and the variable's value.
pub fn landlock_for_tests_at(abi: i64, need: Option<std::ffi::OsString>) -> bool {
    if abi >= MIN_ABI {
        return true;
    }
    let need = need.is_some_and(|v| !v.is_empty() && v != "0");
    assert!(
        !need,
        "{NEED_LANDLOCK} is set, and this kernel has no Landlock ABI {MIN_ABI} (it has {abi}): \
         a test of the sandbox can't run here, so it fails rather than skip"
    );
    eprintln!("skipping: no Landlock ABI {MIN_ABI}");
    false
}

/// **Whether a sandbox built without [`Sandbox::allow_network`] is off the
/// network at `abi`** (#1023): every way out checked -- TCP (ABI 4), a
/// pathname unix socket (ABI 9, and another agent's MCP socket is one), and
/// UDP, which is DNS too (ABI 10, so 9 with it). Below that, a command can
/// still reach out. **Landlock alone is not enough** (#1067): MEASURED
/// 2026-10-18, an MPTCP socket went round its port rules, so every sandbox
/// built without `allow_network` also gets the socket allowlist
/// (`sockets.rs`) -- unix sockets only -- and this holds for the two
/// together.
pub fn off_the_network_at(abi: i64) -> bool {
    const _: () = assert!(ABI_NET_UDP >= ABI_RESOLVE_UNIX);
    abi >= ABI_NET_UDP
}

/// The rights an ABI can carry, and the ruleset size it understands.
struct Rights {
    fs: u64,
    net: u64,
    scoped: u64,
    /// The `scoped` field arrived at ABI 6; passing a larger struct than the
    /// kernel knows is not the extensibility mechanism — the size IS.
    size: usize,
}

/// The rights `abi` carries, built from the ABI each one arrived at.
fn rights_for(abi: i64) -> Rights {
    let mut fs = FS_BASE;
    if abi >= ABI_REFER {
        fs |= FS_REFER;
    }
    if abi >= ABI_TRUNCATE {
        fs |= FS_TRUNCATE;
    }
    if abi >= ABI_IOCTL_DEV {
        fs |= FS_IOCTL_DEV;
    }
    if abi >= ABI_RESOLVE_UNIX {
        fs |= FS_RESOLVE_UNIX;
    }
    Rights {
        fs,
        net: if abi >= ABI_NET_UDP {
            NET_ALL
        } else if abi >= ABI_NET_TCP {
            NET_ALL & 0b11
        } else {
            0
        },
        scoped: if abi >= ABI_SCOPED {
            SCOPE_ABSTRACT_UNIX | SCOPE_SIGNAL
        } else {
            0
        },
        size: if abi >= ABI_SCOPED {
            std::mem::size_of::<RulesetAttr>()
        } else {
            2 * std::mem::size_of::<u64>()
        },
    }
}

/// The port rules `abi` can hold (#1067). A rule naming a right the kernel
/// doesn't know is `EINVAL`, so it is left out, and
/// [`BuiltSandbox::network_gaps`] says what that leaves open.
fn ports_for(abi: i64, asked: &[(u64, u16)]) -> Vec<(u64, u16)> {
    let carried = rights_for(abi).net;
    asked
        .iter()
        .copied()
        .filter(|&(right, _)| right & carried == right)
        .collect()
}

/// [`BuiltSandbox::network_gaps`] for `abi`. A sandbox that leaves the network
/// unhandled has no gap here: its whole network is open by design
/// (`docs/architecture.md` §6).
pub fn network_gaps_for(abi: i64, handles_network: bool, udp_granted: bool) -> Vec<&'static str> {
    // Without a UDP rule the socket filter refuses UDP, so nothing is open
    // (#1113's review).
    if handles_network && udp_granted && abi < ABI_NET_UDP {
        vec!["UDP to any port (needs ABI 10)"]
    } else {
        Vec::new()
    }
}

/// What this ABI cannot carry, in the words a boot log should use.
///
/// One line per thing an agent could do and the sandbox would not stop. The
/// harness prints these at every boot; a gap that is only in a comment is a gap
/// nobody remembers. See `docs/adr/0009-the-sandbox-floor-is-four.md`.
pub fn unenforced(abi: i64) -> Vec<&'static str> {
    unenforced_with(
        abi,
        Path::new(hidden::RUN_USER).is_dir() && hidden::here().is_err(),
    )
}

/// [`unenforced`], where `run_user_open` says whether a child sees
/// [`hidden::RUN_USER`] as it is: it's there, and this host can't hide it
/// (#1694). Below ABI 9 a socket in it is then dialled whatever is granted,
/// `systemd --user`'s among them, and `systemd-run --user` starts a process
/// outside the sandbox.
pub fn unenforced_with(abi: i64, run_user_open: bool) -> Vec<&'static str> {
    let mut out = Vec::new();
    if abi < ABI_IOCTL_DEV {
        out.push("ioctl on the granted device files (needs ABI 5)");
    }
    if abi < ABI_SCOPED {
        out.push("signals to other processes of this user (needs ABI 6)");
        out.push("abstract unix sockets (needs ABI 6)");
    }
    if abi < ABI_RESOLVE_UNIX {
        out.push(
            "connect to pathname unix sockets, including another agent's MCP \
             socket (needs ABI 9)",
        );
        if run_user_open {
            out.push(
                "the user's own services in /run/user, whose `systemd-run --user` \
                 starts a process outside the sandbox (needs ABI 9, or a mount \
                 namespace to hide /run/user)",
            );
        }
    }
    out
}

/// **The machine's files in `/proc`, which are no process's** (#971): its
/// processors, memory, load and kernel. MEASURED on home, 2026-10-22, with
/// Claude Code 2.1.292 and Node 26: without them a turn still runs, but Node
/// counts no processors and the CLI's check for WSL fails.
const PROC_MACHINE_FILES: [&str; 6] = [
    "/proc/cpuinfo",
    "/proc/meminfo",
    "/proc/stat",
    "/proc/uptime",
    "/proc/loadavg",
    "/proc/version",
];

/// **Grants the calling process its own `/proc/<pid>` in ruleset `rs`**,
/// read only: `/proc/self` resolves to it. Only syscalls and a static path,
/// for `pre_exec`.
///
/// **The folder is held open for the process's life** (deploy's review of
/// #1179, R1): a rule is on an inode, and procfs makes a new one each time
/// `/proc/<pid>` is looked up after the kernel let its dentry go -- under
/// memory pressure, mid-life. The open folder keeps the one the rule names.
/// Not closed at exec, and moved above the descriptors a later `pre_exec`
/// hands over (the token's is 3).
fn add_own_proc(rs: i32, rights: u64) -> std::io::Result<()> {
    let opened = unsafe { libc::open(c"/proc/self".as_ptr(), libc::O_PATH | libc::O_DIRECTORY) };
    if opened < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let fd = unsafe { libc::fcntl(opened, libc::F_DUPFD, OWN_PROC_FD_FLOOR) };
    let e = std::io::Error::last_os_error();
    unsafe { libc::close(opened) };
    if fd < 0 {
        return Err(e);
    }
    let rule = PathBeneathAttr {
        allowed_access: rights,
        parent_fd: fd,
    };
    let r = unsafe { libc::syscall(SYS_ADD_RULE, rs, RULE_PATH_BENEATH, &rule as *const _, 0u32) };
    if r < 0 {
        let e = std::io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(e);
    }
    Ok(())
}

/// The lowest descriptor a child's own `/proc` folder is held on.
const OWN_PROC_FD_FLOOR: libc::c_int = 10;

/// **The machine's files, each opened once and held for the harness's
/// life** (deploy's review of #1179, R1): procfs makes a new inode each time
/// one is looked up after the kernel let its dentry go, and a rule is on an
/// inode, so every rule on them is made from these.
fn machine_files() -> &'static [OwnedFd] {
    static FILES: std::sync::OnceLock<Vec<OwnedFd>> = std::sync::OnceLock::new();
    FILES.get_or_init(|| {
        PROC_MACHINE_FILES
            .iter()
            .filter_map(|p| {
                let c = CString::new(*p).ok()?;
                let fd = unsafe { libc::open(c.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
                (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
            })
            .collect()
    })
}

/// A ruleset, built in the parent and applied to a child at `pre_exec`.
///
/// The parent is never confined: the harness holds dc-core, the timeline and the
/// memory store, and must keep reaching all of them.
pub struct Sandbox {
    rw: Vec<PathBuf>,
    /// Read-write folders granted only as themselves, never through a link
    /// ([`Sandbox::rw_dir_exact`]).
    rw_exact: Vec<PathBuf>,
    /// Regular files granted read and write as themselves, never through a
    /// link ([`Sandbox::rw_file_exact`]).
    rw_files: Vec<PathBuf>,
    ro: Vec<PathBuf>,
    /// Read-only folders whose unix sockets may be dialled
    /// ([`Sandbox::ro_with_sockets`]).
    ro_sockets: Vec<PathBuf>,
    allow_net: bool,
    /// Single-port grants: a right and the port ([`Sandbox::connect_tcp`]).
    ports: Vec<(u64, u16)>,
    /// The child's own `/proc` ([`Sandbox::own_proc`]).
    own_proc: bool,
    /// The child's own network namespace ([`Sandbox::own_network`]).
    netns: Option<netns::Namespace>,
    /// `listen()` refused ([`Sandbox::no_listening`]).
    no_listen: bool,
    /// Folders the child sees empty ([`Sandbox::hide`]).
    hide: Vec<PathBuf>,
}

impl Sandbox {
    pub fn new() -> Self {
        Self {
            rw: Vec::new(),
            rw_exact: Vec::new(),
            rw_files: Vec::new(),
            ro: Vec::new(),
            ro_sockets: Vec::new(),
            allow_net: false,
            ports: Vec::new(),
            own_proc: false,
            netns: None,
            no_listen: false,
            hide: Vec::new(),
        }
    }

    /// Read, write, create, delete beneath `p`.
    pub fn rw(mut self, p: impl AsRef<Path>) -> Self {
        self.rw.push(p.as_ref().to_path_buf());
        self
    }

    /// **Read, write, create, delete beneath the folder `p` itself** (#985
    /// review): `p` must be a folder and not a link. A plain [`Sandbox::rw`]
    /// grants whatever its path resolves to when the sandbox is built, so a
    /// folder someone else can write the parent of -- an agent's calendar
    /// folder -- could be swapped for a link and the grant would land on the
    /// link's target. This one is opened without following a link, and a
    /// link in its place fails the build.
    pub fn rw_dir_exact(mut self, p: impl AsRef<Path>) -> Self {
        self.rw_exact.push(p.as_ref().to_path_buf());
        self
    }

    /// **Read and write the regular file `p`, as itself** (deploy's review of
    /// PR B, 2026-10-24): opened without following a link, refused unless it
    /// is a regular file, and granted reading, writing and truncating it --
    /// not running it, which a plain [`Sandbox::rw`] of a file allows. For one
    /// file a tool must write in a folder it isn't granted.
    pub fn rw_file_exact(mut self, p: impl AsRef<Path>) -> Self {
        self.rw_files.push(p.as_ref().to_path_buf());
        self
    }

    /// Read and execute beneath `p`. **No unix socket under it can be
    /// dialled** (#1067, deploy's review of #1114): a socket another process
    /// left in a read-only workspace is not a way out of a turn that has no
    /// network. A grant whose purpose is a socket is
    /// [`Sandbox::ro_with_sockets`].
    pub fn ro(mut self, p: impl AsRef<Path>) -> Self {
        self.ro.push(p.as_ref().to_path_buf());
        self
    }

    /// **Read and execute beneath `p`, and dial the unix sockets in it**
    /// (#1067, deploy's review of #1114): for a grant whose purpose is a
    /// socket -- the resolver's, a turn's tool socket.
    pub fn ro_with_sockets(mut self, p: impl AsRef<Path>) -> Self {
        self.ro_sockets.push(p.as_ref().to_path_buf());
        self
    }

    /// Leave network rights **unhandled**, which means unchecked.
    ///
    /// Required today: the agent must reach its model API, and Landlock's
    /// network rights are port-scoped (`CONNECT_TCP` and friends), not
    /// host-scoped, so they cannot express "the model API and nothing else".
    /// This is a stated gap, not an oversight — `docs/architecture.md` §6.
    pub fn allow_network(mut self) -> Self {
        self.allow_net = true;
        self
    }

    /// **Connect out over TCP to `port`, and no other** (#1067). A sandbox
    /// that doesn't call [`Sandbox::allow_network`] hands the network to
    /// Landlock, which refuses every port not granted. This grants one.
    pub fn connect_tcp(mut self, port: u16) -> Self {
        self.ports.push((NET_CONNECT_TCP, port));
        self
    }

    /// **Bind a TCP socket to `port`** (#1067). Port 0 is "the kernel picks
    /// one", which is all a listener needs when it only has to exist, such as
    /// a DevTools port.
    pub fn bind_tcp(mut self, port: u16) -> Self {
        self.ports.push((NET_BIND_TCP, port));
        self
    }

    /// **Bind a UDP socket to `port`** (#1067). A send auto-binds its socket
    /// to an ephemeral port, so a sandbox that sends needs `bind_udp(0)`
    /// (the header's own note, `/usr/include/linux/landlock.h`). From ABI 10;
    /// below it, UDP is unchecked, and [`BuiltSandbox::network_gaps`] says so.
    pub fn bind_udp(mut self, port: u16) -> Self {
        self.ports.push((NET_BIND_UDP, port));
        self
    }

    /// **Send UDP to `port`, or connect a UDP socket to it** (#1067). From ABI
    /// 10, as [`Sandbox::bind_udp`].
    pub fn send_udp(mut self, port: u16) -> Self {
        self.ports.push((NET_SEND_UDP, port));
        self
    }

    /// **No `listen()`, on any socket** (j2's F4 on #1485): for a child that
    /// has no reason to serve, such as a stdio MCP server. Landlock's
    /// `BIND_TCP` sees `bind()`, but a `listen()` on a socket never bound
    /// binds it itself: MEASURED on home (ABI 10), it listened on
    /// `0.0.0.0` at a port the kernel picked, which anything on the host
    /// could reach. The socket filter refuses `listen` with `EACCES`, for
    /// unix sockets too, since seccomp can't tell them apart. Only with
    /// the network handled, where the filter is: a sandbox that also calls
    /// [`Sandbox::allow_network`] fails to build.
    pub fn no_listening(mut self) -> Self {
        self.no_listen = true;
        self
    }

    /// **The child's own `/proc`, and the machine's, never another
    /// process's** (#971, before envoys answer visitors; Yuki, 2026-10-22).
    /// `/proc` whole shows every process's command line to every turn, all
    /// one user's. A child's `/proc/<pid>` can't be named before it exists,
    /// so [`BuiltSandbox::confine`] grants it in the child, between fork and
    /// exec -- its own only: what it starts gets no `/proc` of its own.
    ///
    /// MEASURED on home, 2026-10-22, with Claude Code 2.1.292: a turn with its
    /// file tools runs on this, and with no `/proc` at all the CLI does not
    /// start. [`BuiltSandbox::apply_to_self`] grants no `/proc` of its own.
    pub fn own_proc(mut self) -> Self {
        self.own_proc = true;
        self
    }

    /// **A network namespace of the child's own, whose only way out is
    /// `serve`'s** (Ponto step 16b): its loopback listens on `127.0.0.1:
    /// <port>`, and `serve` gets that listener and decides where each
    /// connection goes ([`netns`]). Nothing else leaves: no other host, no
    /// DNS. Beside the rest, not instead: a sandbox that also calls
    /// [`Sandbox::allow_network`] leaves the namespace's own ports to the
    /// child. Only for [`BuiltSandbox::confine`]: a namespace is made
    /// between fork and exec.
    pub fn own_network(mut self, port: u16, serve: netns::Serve) -> Self {
        self.netns = Some(netns::Namespace { port, serve });
        self
    }

    /// **`dir` empty to the child** (#1694): an empty tmpfs over it, in a
    /// mount namespace of the child's own ([`hidden`]), where it's there and
    /// this host allows one ([`hidden::here`]). Where it doesn't, nothing is
    /// hidden, and [`unenforced`] names the gap for [`hidden::RUN_USER`].
    /// Only for [`BuiltSandbox::confine`]: the namespace is made between
    /// fork and exec.
    pub fn hide(mut self, dir: impl AsRef<Path>) -> Self {
        self.hide.push(dir.as_ref().to_path_buf());
        self
    }

    /// What [`Sandbox::hide`] was asked to hide, for a test of a recipe.
    pub fn hides(&self) -> &[PathBuf] {
        &self.hide
    }

    /// **What it grants, one line a rule, sorted** (#1525): for a test to
    /// pin a recipe, and to tell two recipes apart. Never for deciding.
    pub fn rules(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut each = |tag: &str, ps: &[PathBuf]| {
            out.extend(ps.iter().map(|p| format!("{tag} {}", p.display())));
        };
        each("rw", &self.rw);
        each("rw-exact", &self.rw_exact);
        each("rw-file", &self.rw_files);
        each("ro", &self.ro);
        each("ro+sockets", &self.ro_sockets);
        if self.allow_net {
            out.push("network".into());
        }
        out.extend(self.ports.iter().map(|(r, p)| format!("port {r} {p}")));
        if self.own_proc {
            out.push("own /proc".into());
        }
        if let Some(n) = &self.netns {
            out.push(format!("own network {}", n.port));
        }
        if self.no_listen {
            out.push("no listening".into());
        }
        out.sort();
        out
    }

    /// Builds the ruleset. Fails rather than under-confining.
    pub fn build(self) -> Result<BuiltSandbox> {
        self.build_at(abi_version())
    }

    /// [`Sandbox::build`] for a kernel at `abi` (#1067 review). A kernel
    /// accepts an older ABI's mask, so a test on this one can build what an
    /// older kernel would get -- which no gate host otherwise runs.
    fn build_at(self, abi: i64) -> Result<BuiltSandbox> {
        if self.allow_net && !self.ports.is_empty() {
            bail!("a sandbox leaves the network unchecked or grants single ports, never both");
        }
        if self.allow_net && self.no_listen {
            bail!("a sandbox refuses listen() only where it handles the network");
        }
        if abi < MIN_ABI {
            bail!(
                "landlock ABI {abi} < {MIN_ABI}: too old to run agents under — see \
                 docs/adr/0009-the-sandbox-floor-is-four.md"
            );
        }

        // **The mask follows the kernel, because a handled bit it does not know
        // is `EINVAL`.** A right this ABI cannot carry is left unhandled —
        // unchecked — and [`unenforced`] is what says so out loud.
        let rights = rights_for(abi);
        let fs = rights.fs;
        let net = if self.allow_net { 0 } else { rights.net };
        // **Which sockets, beside which ports** (#1067; Yuki, 2026-10-18):
        // Landlock checks plain TCP and UDP only, so a sandbox that handles
        // the network also gets the socket allowlist (`sockets.rs`).
        let udp_granted = self
            .ports
            .iter()
            .any(|&(right, _)| right & (NET_BIND_UDP | NET_SEND_UDP) != 0);
        let sockets = if self.allow_net {
            None
        } else {
            let kinds = sockets::Kinds {
                tcp: self
                    .ports
                    .iter()
                    .any(|&(right, _)| right & (NET_BIND_TCP | NET_CONNECT_TCP) != 0),
                udp: udp_granted,
                listen: !self.no_listen,
            };
            Some(sockets::program(kinds).context("no socket filter for this architecture")?)
        };
        let attr = RulesetAttr {
            handled_access_fs: fs,
            handled_access_net: net,
            scoped: rights.scoped,
        };

        let rs = create_ruleset(&attr, rights.size)?;
        let mut guard = BuiltSandbox {
            ruleset_fd: rs,
            abi,
            handles_network: !self.allow_net,
            udp_granted,
            sockets,
            own_proc_rights: if self.own_proc {
                (FS_READ_FILE | FS_READ_DIR) & fs
            } else {
                0
            },
            netns: self.netns.clone(),
            hidden: if self.hide.is_empty() || hidden::here().is_err() {
                Vec::new()
            } else {
                hidden::there(&self.hide)
            },
            again: None,
        };

        let read_rights = (FS_EXECUTE | FS_READ_FILE | FS_READ_DIR) & fs;
        let dial_rights = read_rights | (FS_RESOLVE_UNIX & fs);
        let mut opened = Vec::new();
        for (paths, rights) in [
            (&self.ro, read_rights),
            (&self.ro_sockets, dial_rights),
            (&self.rw, fs),
        ] {
            for p in paths {
                opened.push(guard.add_path(p, rights, true)?);
            }
        }
        for p in &self.rw_exact {
            opened.push(guard.add_path(p, fs, false)?);
        }
        for p in &self.rw_files {
            opened
                .push(guard.add_file_exact(p, (FS_READ_FILE | FS_WRITE_FILE | FS_TRUNCATE) & fs)?);
        }
        let ports = ports_for(abi, &self.ports);
        for &(right, port) in &ports {
            guard.add_port(right, port)?;
        }
        if self.own_proc {
            guard.add_machine_files(fs)?;
            guard.again = Some(Again {
                attr,
                size: rights.size,
                opened,
                ports,
            });
        }
        Ok(guard)
    }
}

impl Default for Sandbox {
    fn default() -> Self {
        Self::new()
    }
}

/// A ruleset fd ready to be applied to children.
pub struct BuiltSandbox {
    ruleset_fd: i32,
    abi: i64,
    /// Whether the network is Landlock's: false for [`Sandbox::allow_network`].
    handles_network: bool,
    /// Whether a UDP rule was asked for: the socket filter then allows UDP.
    udp_granted: bool,
    /// The socket allowlist (`sockets.rs`) a sandbox that handles the network
    /// installs beside the ruleset. None for [`Sandbox::allow_network`].
    sockets: Option<Vec<libc::sock_filter>>,
    /// The rights on a child's own `/proc`, or 0 for none
    /// ([`Sandbox::own_proc`]).
    own_proc_rights: u64,
    /// A child's own network namespace ([`Sandbox::own_network`]).
    netns: Option<netns::Namespace>,
    /// The folders a child sees empty, where this host can hide them
    /// ([`Sandbox::hide`]).
    hidden: Vec<CString>,
    /// **What to make this ruleset again from, for children with their own
    /// `/proc`**: each is confined by one made for it alone
    /// ([`BuiltSandbox::confine`]).
    again: Option<Again>,
}

/// **What a ruleset is made of, kept to make it again** (#971): its folders
/// and files as opened when it was built, so nothing is resolved by name a
/// second time -- a grant made through a folder's handle (#570's
/// `/proc/self/fd/N`) names nothing once that handle is closed.
struct Again {
    attr: RulesetAttr,
    size: usize,
    opened: Vec<(OwnedFd, u64)>,
    ports: Vec<(u64, u16)>,
}

/// A new, empty ruleset handling what `attr` says.
fn create_ruleset(attr: &RulesetAttr, size: usize) -> Result<i32> {
    let rs = unsafe { libc::syscall(SYS_CREATE, attr as *const _, size, 0u32) } as i32;
    if rs < 0 {
        return Err(std::io::Error::last_os_error()).context("landlock_create_ruleset");
    }
    Ok(rs)
}

impl BuiltSandbox {
    pub fn abi(&self) -> i64 {
        self.abi
    }

    /// **What this sandbox's network rules leave open on this kernel**, in a
    /// log's words (#1067): below ABI 10 there are no UDP rights, so a sandbox
    /// that handles the network still leaves UDP to every port.
    pub fn network_gaps(&self) -> Vec<&'static str> {
        network_gaps_for(self.abi, self.handles_network, self.udp_granted)
    }

    /// Add `p` to the ruleset, and return it as opened, with the rights its
    /// rule has, to make the rule again ([`Again`]). `follow`: a final link
    /// is followed, and the rule is on its target; else `p` must be a folder
    /// that is not a link, and a link fails here ([`Sandbox::rw_dir_exact`]).
    fn add_path(&self, p: &Path, rights: u64, follow: bool) -> Result<(OwnedFd, u64)> {
        // Narrow to what applies. A rule is `path_beneath`, and "beneath" a
        // file is nothing — so directory rights on one are not merely useless,
        // they are refused.
        let is_dir = p.is_dir();
        let rights = if is_dir || !follow {
            rights
        } else {
            rights & FS_FILE_ONLY
        };
        let c = CString::new(p.as_os_str().to_string_lossy().as_bytes())
            .with_context(|| format!("path with NUL: {}", p.display()))?;
        // O_PATH does not require read permission. It FOLLOWS a final link,
        // so the rule is on what the path resolves to now (#985 review: the
        // comment here said it never did). An exact grant adds O_NOFOLLOW and
        // O_DIRECTORY, which refuse a link -- ENOTDIR -- rather than open it.
        let flags = if follow {
            libc::O_PATH | libc::O_CLOEXEC
        } else {
            libc::O_PATH | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_DIRECTORY
        };
        let fd = unsafe { libc::open(c.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("open {} for a landlock rule", p.display()));
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        self.add_opened(fd.as_raw_fd(), rights)
            .with_context(|| format!("landlock_add_rule {}", p.display()))?;
        Ok((fd, rights))
    }

    /// Add the regular file `p`, opened as itself: a link, or anything but a
    /// regular file, fails here ([`Sandbox::rw_file_exact`]).
    fn add_file_exact(&self, p: &Path, rights: u64) -> Result<(OwnedFd, u64)> {
        let c = CString::new(p.as_os_str().to_string_lossy().as_bytes())
            .with_context(|| format!("path with NUL: {}", p.display()))?;
        // O_PATH|O_NOFOLLOW opens a final link as itself rather than refusing
        // it, so what was opened is looked at: a regular file, or nothing.
        let fd = unsafe {
            libc::open(
                c.as_ptr(),
                libc::O_PATH | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("open {} for a landlock rule", p.display()));
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // SAFETY: an all-zero stat is valid, and fstat(2) fills it.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fstat(2) on a descriptor we hold.
        if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } != 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("fstat {}", p.display()));
        }
        if st.st_mode & libc::S_IFMT != libc::S_IFREG {
            bail!(
                "{} is not a regular file, so it is not granted",
                p.display()
            );
        }
        self.add_opened(fd.as_raw_fd(), rights)
            .with_context(|| format!("landlock_add_rule {}", p.display()))?;
        Ok((fd, rights))
    }

    /// **The machine's files, read only** ([`machine_files`]).
    fn add_machine_files(&self, fs: u64) -> Result<()> {
        for fd in machine_files() {
            self.add_opened(fd.as_raw_fd(), FS_READ_FILE & fs)
                .context("landlock_add_rule, a machine file in /proc")?;
        }
        Ok(())
    }

    /// Add a rule on the opened folder or file `fd`.
    fn add_opened(&self, fd: i32, rights: u64) -> std::io::Result<()> {
        let rule = PathBeneathAttr {
            allowed_access: rights,
            parent_fd: fd,
        };
        let r = unsafe {
            libc::syscall(
                SYS_ADD_RULE,
                self.ruleset_fd,
                RULE_PATH_BENEATH,
                &rule as *const _,
                0u32,
            )
        };
        if r < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// **The same rules in a new ruleset, for one child**, or `None` for a
    /// sandbox that confines every child with its own ([`Again`]).
    fn again(&self) -> Result<Option<BuiltSandbox>> {
        let Some(a) = &self.again else {
            return Ok(None);
        };
        let one = BuiltSandbox {
            ruleset_fd: create_ruleset(&a.attr, a.size)?,
            abi: self.abi,
            handles_network: self.handles_network,
            udp_granted: self.udp_granted,
            sockets: self.sockets.clone(),
            own_proc_rights: self.own_proc_rights,
            netns: None,
            hidden: Vec::new(),
            again: None,
        };
        for (fd, rights) in &a.opened {
            one.add_opened(fd.as_raw_fd(), *rights)
                .context("landlock_add_rule, made again")?;
        }
        for &(right, port) in &a.ports {
            one.add_port(right, port)?;
        }
        one.add_machine_files(a.attr.handled_access_fs)?;
        Ok(Some(one))
    }

    /// Add a rule allowing `right` on `port`.
    fn add_port(&self, right: u64, port: u16) -> Result<()> {
        let rule = NetPortAttr {
            allowed_access: right,
            port: u64::from(port),
        };
        let r = unsafe {
            libc::syscall(
                SYS_ADD_RULE,
                self.ruleset_fd,
                RULE_NET_PORT,
                &rule as *const _,
                0u32,
            )
        };
        if r < 0 {
            return Err(std::io::Error::last_os_error())
                .with_context(|| format!("landlock_add_rule port {port}"));
        }
        Ok(())
    }

    /// **Confines the calling thread, and whatever it execs** (#1067): the
    /// launcher's way, where [`BuiltSandbox::confine`] is a parent's way for a
    /// child. Landlock confines the thread that asks, and an exec keeps only
    /// that thread, so call it on the thread that will exec, once nothing
    /// before the exec needs what it takes away.
    pub fn apply_to_self(&self) -> Result<()> {
        if self.netns.is_some() {
            bail!("a network namespace of its own is made for a child: confine a command");
        }
        if !self.hidden.is_empty() {
            bail!("a folder is hidden from a child, in its own namespace: confine a command");
        }
        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
            return Err(std::io::Error::last_os_error()).context("no_new_privs");
        }
        if let Some(filter) = &self.sockets {
            sockets::install(filter).context("the socket filter")?;
        }
        if unsafe { libc::syscall(SYS_RESTRICT, self.ruleset_fd, 0u32) } != 0 {
            return Err(std::io::Error::last_os_error()).context("landlock_restrict_self");
        }
        Ok(())
    }

    /// Arranges for `cmd` to be confined between fork and exec.
    ///
    /// The ruleset and the socket filter are fully built here in the parent,
    /// so the `pre_exec` closure does only syscalls and allocates nothing —
    /// which is what async-signal-safety after `fork` requires. The closure
    /// owns its copy of the filter, so the child never reads freed memory.
    /// One rule is added in the child, by syscalls too: its own `/proc`
    /// ([`Sandbox::own_proc`]), which can't be named before it exists.
    ///
    /// **One spawn of `cmd` per call** for a sandbox with its own `/proc`:
    /// the ruleset made for this call would confine a second spawn of the
    /// same `cmd` too, with the first child's `/proc` in it. And for one
    /// with its own network namespace: a second child's listener would find
    /// nobody waiting ([`netns`]). No caller spawns a `Command` twice.
    pub fn confine(&self, cmd: &mut Command) {
        // **Its own network namespace first** (Ponto step 16b): its maps are
        // written to `/proc`, which Landlock then takes away.
        if let Some(ns) = &self.netns {
            if let Err(e) = netns::arm(cmd, ns) {
                eprintln!(
                    "vilago-sandbox: a child is not started: its network namespace could \
                     not be armed: {e}"
                );
                unsafe {
                    cmd.pre_exec(|| Err(std::io::Error::from_raw_os_error(libc::ENOTRECOVERABLE)));
                }
                return;
            }
        }
        // **Its folders hidden next** (#1694), in a mount namespace of its own:
        // Landlock refuses a mount once it confines the thread.
        if !self.hidden.is_empty() {
            hidden::arm(cmd, self.hidden.clone());
        }
        // **A ruleset of its own for each child with its own `/proc`** (#971):
        // the rule naming that `/proc` is added in the child, and to this
        // ruleset -- one object, shared across the fork -- it would pass to
        // every later child, which could then read this one's while it ran.
        // MEASURED on home, 2026-10-22.
        match self.again() {
            Ok(Some(own)) => {
                let (rs, filter, rights) =
                    (own.ruleset_fd, own.sockets.clone(), own.own_proc_rights);
                arm(cmd, rs, filter, rights, Some(own));
            }
            Ok(None) => arm(
                cmd,
                self.ruleset_fd,
                self.sockets.clone(),
                self.own_proc_rights,
                None,
            ),
            Err(e) => {
                eprintln!(
                    "vilago-sandbox: a child is not started: its ruleset could not be \
                     made again: {e:#}"
                );
                unsafe {
                    cmd.pre_exec(|| Err(std::io::Error::from_raw_os_error(libc::ENOTRECOVERABLE)));
                }
            }
        }
    }
}

/// **Confines `cmd`'s child to ruleset `rs` between fork and exec**, with
/// its own `/proc` when `own` names rights. `keep`, a ruleset built for this
/// child alone, is held until `cmd` is dropped.
fn arm(
    cmd: &mut Command,
    rs: i32,
    filter: Option<Vec<libc::sock_filter>>,
    own: u64,
    keep: Option<BuiltSandbox>,
) {
    unsafe {
        cmd.pre_exec(move || {
            // Held, not read: a ruleset built for this child alone stays
            // open until `cmd` is dropped.
            let _held = &keep;
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if own != 0 {
                add_own_proc(rs, own)?;
            }
            if let Some(filter) = &filter {
                sockets::install(filter)?;
            }
            if libc::syscall(SYS_RESTRICT, rs, 0u32) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// The nice value an agent's processes start at (#842).
pub const AGENT_NICE: i32 = 10;

/// The `oom_score_adj` they start at (#842), as the bytes written.
const AGENT_OOM_ADJ: &[u8] = b"500";

/// **An agent's process below the harness's** (#842): nice [`AGENT_NICE`],
/// and `oom_score_adj` +500, so under memory pressure the kernel kills an
/// agent's `rustc` before `vilago run`. MEASURED on home, 2026-10-05: an
/// agent's in-container `cargo test` took the box to load 78 with kswapd busy;
/// 2026-10-07, a gate alone peaked at 7.2 GiB of 15.
///
/// **Register it before [`BuiltSandbox::confine`]**: the sandbox grants
/// `/proc` read-only, so the write must come first. Both are unprivileged --
/// raising one's own nice value and `oom_score_adj` needs no capability -- and
/// neither failing stops the command: it would only run at the harness's
/// priority, as everything did before this.
pub fn below_the_harness(cmd: &mut Command) {
    unsafe {
        cmd.pre_exec(|| {
            // Async-signal-safe only: two syscalls, and a static path.
            libc::setpriority(libc::PRIO_PROCESS, 0, AGENT_NICE);
            let fd = libc::open(
                c"/proc/self/oom_score_adj".as_ptr(),
                libc::O_WRONLY | libc::O_CLOEXEC,
            );
            if fd >= 0 {
                libc::write(fd, AGENT_OOM_ADJ.as_ptr().cast(), AGENT_OOM_ADJ.len());
                libc::close(fd);
            }
            Ok(())
        });
    }
}

impl Drop for BuiltSandbox {
    fn drop(&mut self) {
        unsafe { libc::close(self.ruleset_fd) };
    }
}

#[cfg(test)]
mod below_the_harness_tests {
    use super::*;

    /// **What the child reads of itself** (#842): nice 10 and
    /// `oom_score_adj` 500, set before it runs.
    #[test]
    fn a_child_starts_below_the_harness() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "cat /proc/self/oom_score_adj; cut -d' ' -f19 /proc/self/stat",
        ]);
        below_the_harness(&mut cmd);
        let out = cmd.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(lines, ["500", "10"], "{said}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    fn kernel_ok() -> bool {
        landlock_for_tests()
    }

    fn run(sb: &BuiltSandbox, script: &str) -> String {
        let mut c = Command::new("/usr/bin/bash");
        c.arg("-c")
            .arg(script)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        sb.confine(&mut c);
        let out = c.output().expect("spawn");
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    #[test]
    fn the_parent_is_not_confined_by_building_a_sandbox() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilagosb-parent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _sb = Sandbox::new().rw(&dir).ro("/usr").build().unwrap();
        // If building confined the parent, this read of an ungranted path fails.
        assert!(
            std::fs::metadata("/etc/hostname").is_ok(),
            "parent must stay unconfined"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_child_is_confined_to_what_was_granted() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let ws = vilago_core::test_support::scratch_root()
            .join(format!("vilagosb-ws-{}", std::process::id()));
        let secret = vilago_core::test_support::scratch_root()
            .join(format!("vilagosb-secret-{}", std::process::id()));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::write(secret.join("canary.txt"), "CANARY").unwrap();

        // Positive control first: the canary is readable when nothing confines.
        assert_eq!(
            std::fs::read_to_string(secret.join("canary.txt")).unwrap(),
            "CANARY"
        );

        let sb = Sandbox::new()
            .rw(&ws)
            .ro("/usr")
            .ro("/etc")
            .ro("/lib64")
            .build()
            .unwrap();
        let inside = run(&sb, &format!("cat {}/canary.txt", secret.display()));
        assert!(
            inside.contains("Permission denied"),
            "canary should be refused, got: {inside}"
        );

        let allowed = run(
            &sb,
            &format!(
                "echo ok > {}/w.txt && cat {}/w.txt",
                ws.display(),
                ws.display()
            ),
        );
        assert!(
            allowed.contains("ok"),
            "workspace write should work, got: {allowed}"
        );

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&secret);
    }

    #[test]
    fn a_symlink_planted_after_confinement_does_not_escape() {
        // The TOCTOU case n-way needed openat2 + RESOLVE_BENEATH to close.
        // Landlock resolves at open time, so it is closed by construction.
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let ws = vilago_core::test_support::scratch_root()
            .join(format!("vilagosb-link-{}", std::process::id()));
        let out = vilago_core::test_support::scratch_root()
            .join(format!("vilagosb-out-{}", std::process::id()));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("target.txt"), "original").unwrap();

        let sb = Sandbox::new()
            .rw(&ws)
            .ro("/usr")
            .ro("/etc")
            .ro("/lib64")
            .build()
            .unwrap();
        let r = run(
            &sb,
            &format!(
                "ln -sfn {}/target.txt {}/late; echo PWNED > {}/late",
                out.display(),
                ws.display(),
                ws.display()
            ),
        );
        assert!(
            r.contains("Permission denied"),
            "write through a fresh symlink should fail: {r}"
        );
        assert_eq!(
            std::fs::read_to_string(out.join("target.txt")).unwrap(),
            "original"
        );

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&out);
    }

    /// **An exact grant does not follow a link** (#985 review): a folder
    /// granted with [`Sandbox::rw_dir_exact`] that has been swapped for a
    /// link -- into a place the child must not reach -- fails the build,
    /// and grants nothing; the folder itself builds. A plain `rw` follows
    /// the same link, which is what the exact grant is for.
    #[test]
    fn an_exact_grant_is_refused_through_a_link() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let root = vilago_core::test_support::scratch_root()
            .join(format!("vilagosb-exact-{}", std::process::id()));
        let real = root.join("real");
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("link")).unwrap();

        assert!(Sandbox::new().rw_dir_exact(&real).build().is_ok());
        let e = Sandbox::new()
            .rw_dir_exact(root.join("link"))
            .build()
            .err()
            .expect("a link was granted");
        assert!(format!("{e:#}").contains("link"), "{e:#}");
        assert!(Sandbox::new().rw(root.join("link")).build().is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// **One file granted as itself** (deploy's review of PR B, m1): a link in
    /// its place, or a folder, fails the build. The file builds, and a
    /// confined child can write it, but not run it or make a file beside it.
    #[test]
    fn an_exact_file_grant_is_the_file_and_nothing_else() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let root = vilago_core::test_support::scratch_root()
            .join(format!("vilagosb-exact-file-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("lease");
        std::fs::write(&file, "#!/usr/bin/bash\necho RAN\n").unwrap();
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        std::os::unix::fs::symlink(&file, root.join("link")).unwrap();

        for (p, what) in [(root.join("link"), "a link"), (root.clone(), "a folder")] {
            let e = Sandbox::new()
                .rw_file_exact(&p)
                .build()
                .err()
                .unwrap_or_else(|| panic!("{what} was granted"));
            assert!(
                format!("{e:#}").contains("not a regular file"),
                "{what}: {e:#}"
            );
        }
        let sb = Sandbox::new()
            .rw_file_exact(&file)
            .ro("/usr")
            .ro("/etc")
            .ro("/lib64")
            .build()
            .unwrap();
        let out = run(
            &sb,
            &format!(
                "echo hi >> {f} && echo WROTE; {f} || echo NOT-RUN; echo x > {d}/beside && echo MADE",
                f = file.display(),
                d = root.display()
            ),
        );
        assert!(out.contains("WROTE"), "{out}");
        assert!(out.contains("NOT-RUN") && !out.contains("RAN"), "{out}");
        assert!(!out.contains("MADE"), "{out}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_single_file_can_be_granted() {
        // Landlock refuses directory-only rights on a non-directory with
        // EINVAL, so granting one device node needs the mask narrowed. Without
        // this, narrowing /dev from the tree to its nodes fails every spawn.
        if !kernel_ok() {
            return;
        }
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilagosb-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sb = Sandbox::new()
            .rw(&dir)
            .rw("/dev/null")
            .rw("/dev/urandom")
            .ro("/usr")
            .ro("/etc")
            .ro("/lib64")
            .build()
            .expect("granting a single file must not be refused");
        let out = run(
            &sb,
            "echo x > /dev/null && head -c4 /dev/urandom >/dev/null && echo BOTH-OK",
        );
        assert!(
            out.contains("BOTH-OK"),
            "granted device nodes must work: {out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn granting_dev_nodes_does_not_grant_dev_shm() {
        // The landlock spike's own /tmp finding, one directory over: /dev/shm
        // is a world-writable tmpfs, so `.rw("/dev")` is a channel between
        // agents. MEASURED before the fix: agent A wrote it, agent B read it.
        if !kernel_ok() {
            return;
        }
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilagosb-shm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sb = Sandbox::new()
            .rw(&dir)
            .rw("/dev/null")
            .ro("/usr")
            .ro("/etc")
            .ro("/lib64")
            .build()
            .unwrap();
        let out = run(
            &sb,
            "echo secret > /dev/shm/vilago-sb-probe 2>&1; cat /dev/shm/vilago-sb-probe 2>&1",
        );
        assert!(
            out.contains("Permission denied"),
            "/dev/shm must be closed: {out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **The floor is a decision, and the gaps it leaves are named.**
    ///
    /// This used to assert `MIN_ABI >= 7` — "RESOLVE_UNIX is what it exists to
    /// guarantee". The owner lowered it to 4 on 2026-09-19 so a stock cloud
    /// image can run at all (ADR 0009), which turns that guarantee into a
    /// printed gap: the mask leaves the right unhandled, and `unenforced` says
    /// what an agent could then do. A constant, on purpose: whoever lowers the
    /// floor further has to come here and read the list.
    #[allow(clippy::assertions_on_constants)]
    #[test]
    fn the_floor_is_four_and_what_it_drops_is_named() {
        assert_eq!(MIN_ABI, 4, "the owner's floor, ADR 0009");
        let gaps = unenforced_with(MIN_ABI, false);
        assert_eq!(gaps.len(), 4, "{gaps:?}");
        assert!(
            gaps.iter().any(|g| g.contains("MCP")),
            "the socket gap is the one that matters: {gaps:?}"
        );
        assert!(unenforced(10).is_empty(), "ABI 10 has no gaps");
    }

    /// **The mask follows the ABI.** A handled bit the kernel does not know is
    /// `EINVAL` (MEASURED: an ABI-10 kernel accepted bit 16 and refused a
    /// never-defined bit 20), so anything above the running ABI must be left
    /// out — and the ruleset size must not carry `scoped` to a kernel that
    /// predates the field.
    #[test]
    fn the_mask_follows_the_abi() {
        let four = rights_for(4);
        assert_eq!(four.fs & (FS_IOCTL_DEV | FS_RESOLVE_UNIX), 0);
        assert_eq!(four.scoped, 0);
        assert_eq!(four.net, NET_ALL & 0b11);
        assert_eq!(four.size, 2 * std::mem::size_of::<u64>());
        assert_eq!(
            four.fs & (FS_BASE | FS_REFER | FS_TRUNCATE),
            FS_BASE | FS_REFER | FS_TRUNCATE,
            "the filesystem rights are what ABI 4 keeps"
        );
        let nine = rights_for(9);
        assert_eq!(
            nine.fs & (FS_IOCTL_DEV | FS_RESOLVE_UNIX),
            FS_IOCTL_DEV | FS_RESOLVE_UNIX
        );
        assert_eq!(nine.scoped, SCOPE_ABSTRACT_UNIX | SCOPE_SIGNAL);
        assert_eq!(nine.size, std::mem::size_of::<RulesetAttr>());
    }

    /// **Off the network only where every way out is checked** (#1023): TCP
    /// from ABI 4, but UDP -- and so DNS -- from 10, and a pathname unix
    /// socket from 9. Base's ABI 8 is not.
    #[test]
    fn off_the_network_needs_udp_and_unix_sockets_checked() {
        assert!(!off_the_network_at(4));
        assert!(!off_the_network_at(8));
        assert!(!off_the_network_at(9));
        assert!(off_the_network_at(10));
        assert!(off_the_network_at(12));
    }
}

/// **Port rules, measured in a child** (#1067). Each probe is an ignored test
/// that a copy of this test binary runs alone: it confines itself with
/// [`BuiltSandbox::apply_to_self`], which no test thread could undo, and the
/// other tests share this process.
#[cfg(test)]
mod port_tests {
    use super::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};

    fn kernel_ok() -> bool {
        landlock_for_tests()
    }

    /// Runs the ignored test `name` in a child copy of this binary, with `env`.
    fn in_a_child(name: &str, env: &[(&str, String)]) {
        let filter = format!("port_tests::{name}");
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", filter.as_str(), "--ignored", "--test-threads=1"]);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{said}");
        assert!(said.contains("1 passed"), "the child ran no test: {said}");
    }

    /// A port a parent passed down.
    fn port(var: &str) -> u16 {
        std::env::var(var).unwrap().parse().unwrap()
    }

    /// **A `listen()` with no `bind()` is refused under
    /// [`Sandbox::no_listening`]** (j2's F4 on #1485), on a TCP socket and
    /// a unix one. Without it, the kernel binds the TCP socket itself, at
    /// a port it picks, which Landlock's `BIND_TCP` never sees: MEASURED on
    /// home (ABI 10), and the second child prints what it got.
    #[test]
    fn a_listen_without_a_bind_is_refused_where_the_sandbox_says() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let granted = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = granted.local_addr().unwrap().port().to_string();
        in_a_child(
            "listen_without_bind_child",
            &[("VSB_GRANTED", p.clone()), ("VSB_NO_LISTEN", "1".into())],
        );
        in_a_child("listen_without_bind_child", &[("VSB_GRANTED", p)]);
    }

    /// `listen()` on a socket never bound, and its errno: 0 where it listened.
    fn listen_unbound(domain: i32) -> (i32, i32, u16) {
        unsafe {
            let fd = libc::socket(domain, libc::SOCK_STREAM, 0);
            assert!(fd >= 0, "{}", std::io::Error::last_os_error());
            let r = libc::listen(fd, 4);
            let errno = if r == 0 {
                0
            } else {
                std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
            };
            let mut sa: libc::sockaddr_in = std::mem::zeroed();
            let mut len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
            libc::getsockname(fd, (&raw mut sa).cast(), &mut len);
            libc::close(fd);
            (r, errno, u16::from_be(sa.sin_port))
        }
    }

    #[test]
    #[ignore = "run by a_listen_without_a_bind_is_refused_where_the_sandbox_says, in a child"]
    fn listen_without_bind_child() {
        let no = std::env::var_os("VSB_NO_LISTEN").is_some();
        let mut sb = Sandbox::new().connect_tcp(port("VSB_GRANTED"));
        if no {
            sb = sb.no_listening();
        }
        sb.build().unwrap().apply_to_self().unwrap();
        // A bound one is Landlock's to refuse, either way.
        assert!(TcpListener::bind("127.0.0.1:0").is_err());
        let (r, errno, port) = listen_unbound(libc::AF_INET);
        if no {
            assert_eq!((r, errno), (-1, libc::EACCES), "it listened on {port}");
            let (r, errno, _) = listen_unbound(libc::AF_UNIX);
            assert_eq!((r, errno), (-1, libc::EACCES), "a unix socket listened");
        } else {
            eprintln!(
                "abi {}: listen() unbound, without no_listening: r={r} errno={errno} port={port}",
                abi_version()
            );
        }
    }

    /// Landlock's refusal: `EACCES`.
    fn refused(e: &std::io::Error) -> bool {
        e.kind() == std::io::ErrorKind::PermissionDenied
    }

    #[test]
    fn tcp_reaches_the_granted_port_only() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let granted = TcpListener::bind("127.0.0.1:0").unwrap();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        in_a_child(
            "tcp_connect_probe",
            &[
                (
                    "VSB_GRANTED",
                    granted.local_addr().unwrap().port().to_string(),
                ),
                ("VSB_OTHER", other.local_addr().unwrap().port().to_string()),
            ],
        );
    }

    #[test]
    #[ignore = "run by tcp_reaches_the_granted_port_only, in a child"]
    fn tcp_connect_probe() {
        let (granted, other) = (port("VSB_GRANTED"), port("VSB_OTHER"));
        // Positive control: unconfined, the other port answers.
        TcpStream::connect(("127.0.0.1", other)).expect("unconfined, any port");
        Sandbox::new()
            .connect_tcp(granted)
            .build()
            .unwrap()
            .apply_to_self()
            .unwrap();
        TcpStream::connect(("127.0.0.1", granted)).expect("the granted port");
        let e = TcpStream::connect(("127.0.0.1", other)).expect_err("a port not granted");
        assert!(refused(&e), "{e}");
    }

    #[test]
    fn tcp_over_ipv6_is_held_the_same() {
        if !kernel_ok() {
            return;
        }
        let (Ok(granted), Ok(other)) = (TcpListener::bind("[::1]:0"), TcpListener::bind("[::1]:0"))
        else {
            eprintln!("skipping: no ::1 here");
            return;
        };
        in_a_child(
            "tcp_ipv6_probe",
            &[
                (
                    "VSB_GRANTED",
                    granted.local_addr().unwrap().port().to_string(),
                ),
                ("VSB_OTHER", other.local_addr().unwrap().port().to_string()),
            ],
        );
    }

    #[test]
    #[ignore = "run by tcp_over_ipv6_is_held_the_same, in a child"]
    fn tcp_ipv6_probe() {
        let (granted, other) = (port("VSB_GRANTED"), port("VSB_OTHER"));
        Sandbox::new()
            .connect_tcp(granted)
            .build()
            .unwrap()
            .apply_to_self()
            .unwrap();
        TcpStream::connect(("::1", granted)).expect("the granted port");
        let e = TcpStream::connect(("::1", other)).expect_err("a port not granted");
        assert!(refused(&e), "{e}");
    }

    #[test]
    fn tcp_binds_port_zero_only() {
        if !kernel_ok() {
            return;
        }
        // A port that was free a moment ago. Landlock checks before the
        // address is looked at, so a refusal is the sandbox's even if
        // something else takes the port in between.
        let fixed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        in_a_child("tcp_bind_probe", &[("VSB_FIXED", fixed.to_string())]);
    }

    #[test]
    #[ignore = "run by tcp_binds_port_zero_only, in a child"]
    fn tcp_bind_probe() {
        let fixed = port("VSB_FIXED");
        Sandbox::new()
            .bind_tcp(0)
            .build()
            .unwrap()
            .apply_to_self()
            .unwrap();
        TcpListener::bind("127.0.0.1:0").expect("port 0, the kernel's pick");
        let e = TcpListener::bind(("127.0.0.1", fixed)).expect_err("a fixed port");
        assert!(refused(&e), "{e}");
    }

    #[test]
    fn allow_network_still_leaves_every_port_open() {
        if !kernel_ok() {
            return;
        }
        let any = TcpListener::bind("127.0.0.1:0").unwrap();
        in_a_child(
            "allow_network_probe",
            &[("VSB_ANY", any.local_addr().unwrap().port().to_string())],
        );
    }

    #[test]
    #[ignore = "run by allow_network_still_leaves_every_port_open, in a child"]
    fn allow_network_probe() {
        Sandbox::new()
            .allow_network()
            .build()
            .unwrap()
            .apply_to_self()
            .unwrap();
        TcpStream::connect(("127.0.0.1", port("VSB_ANY")))
            .expect("an agent's sandbox leaves the network to it");
    }

    #[test]
    fn with_no_port_granted_every_port_is_refused() {
        if !kernel_ok() {
            return;
        }
        let any = TcpListener::bind("127.0.0.1:0").unwrap();
        in_a_child(
            "no_port_probe",
            &[("VSB_ANY", any.local_addr().unwrap().port().to_string())],
        );
    }

    #[test]
    #[ignore = "run by with_no_port_granted_every_port_is_refused, in a child"]
    fn no_port_probe() {
        Sandbox::new().build().unwrap().apply_to_self().unwrap();
        let e = TcpStream::connect(("127.0.0.1", port("VSB_ANY"))).expect_err("no port granted");
        assert!(refused(&e), "{e}");
    }

    #[test]
    fn allow_network_and_a_port_rule_do_not_mix() {
        let e = Sandbox::new()
            .allow_network()
            .connect_tcp(443)
            .build()
            .err()
            .expect("both were accepted");
        assert!(format!("{e:#}").contains("never both"), "{e:#}");
    }

    /// **No listening needs the network handled** (j2's F4 on #1485): the
    /// socket filter that refuses it is there only then.
    #[test]
    fn no_listening_needs_the_network_handled() {
        let e = Sandbox::new()
            .allow_network()
            .no_listening()
            .build()
            .err()
            .expect("an unchecked network that refuses listen() was accepted");
        assert!(
            format!("{e:#}").contains("where it handles the network"),
            "{e:#}"
        );
    }

    #[test]
    fn tcp_rules_are_carried_from_abi_4() {
        let asked = [(NET_CONNECT_TCP, 443), (NET_BIND_TCP, 0)];
        assert_eq!(ports_for(4, &asked), asked);
        assert_eq!(ports_for(10, &asked), asked);
        assert!(ports_for(3, &asked).is_empty());
    }

    #[test]
    fn udp_reaches_the_granted_port_only() {
        if abi_version() < ABI_NET_UDP {
            eprintln!("skipping: landlock ABI {} has no UDP rights", abi_version());
            return;
        }
        let granted = UdpSocket::bind("127.0.0.1:0").unwrap();
        granted
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        in_a_child(
            "udp_send_probe",
            &[
                (
                    "VSB_GRANTED",
                    granted.local_addr().unwrap().port().to_string(),
                ),
                ("VSB_OTHER", other.local_addr().unwrap().port().to_string()),
            ],
        );
        let mut buf = [0u8; 16];
        for want in [&b"probe"[..], b"unbound"] {
            let (n, _) = granted
                .recv_from(&mut buf)
                .expect("the granted port's datagram");
            assert_eq!(&buf[..n], want);
        }
    }

    /// A UDP socket bound to no port yet, as a resolver's is before its first
    /// `connect` (#1067 review): std binds every socket it makes.
    fn unbound_udp() -> UdpSocket {
        use std::os::fd::FromRawFd as _;
        let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
        assert!(fd >= 0, "socket: {}", std::io::Error::last_os_error());
        unsafe { UdpSocket::from_raw_fd(fd) }
    }

    #[test]
    #[ignore = "run by udp_reaches_the_granted_port_only, in a child"]
    fn udp_send_probe() {
        let (granted, other) = (port("VSB_GRANTED"), port("VSB_OTHER"));
        Sandbox::new()
            .bind_udp(0)
            .send_udp(granted)
            .build()
            .unwrap()
            .apply_to_self()
            .unwrap();
        let s = UdpSocket::bind("127.0.0.1:0").expect("port 0 to send from");
        s.send_to(b"probe", ("127.0.0.1", granted))
            .expect("the granted port");
        let e = s
            .send_to(b"probe", ("127.0.0.1", other))
            .expect_err("a port not granted");
        assert!(refused(&e), "send_to: {e}");
        let e = s
            .connect(("127.0.0.1", other))
            .expect_err("connect to a port not granted");
        assert!(refused(&e), "connect: {e}");
        // As a resolver sends: an unbound socket, connected, then sent on. The
        // connect binds it to port 0, which `bind_udp(0)` grants.
        let r = unbound_udp();
        r.connect(("127.0.0.1", granted))
            .expect("connect from an unbound socket");
        r.send(b"unbound").expect("send from an unbound socket");
    }

    #[test]
    fn a_udp_send_needs_port_zero_to_bind_from() {
        if abi_version() < ABI_NET_UDP {
            return;
        }
        let granted = UdpSocket::bind("127.0.0.1:0").unwrap();
        in_a_child(
            "udp_no_bind_probe",
            &[(
                "VSB_GRANTED",
                granted.local_addr().unwrap().port().to_string(),
            )],
        );
    }

    #[test]
    #[ignore = "run by a_udp_send_needs_port_zero_to_bind_from, in a child"]
    fn udp_no_bind_probe() {
        Sandbox::new()
            .send_udp(port("VSB_GRANTED"))
            .build()
            .unwrap()
            .apply_to_self()
            .unwrap();
        let granted = port("VSB_GRANTED");
        // The header's note: a send or a connect from an unbound socket binds
        // it to port 0 first, and that bind is refused without `bind_udp(0)`.
        let e = unbound_udp()
            .send_to(b"probe", ("127.0.0.1", granted))
            .expect_err("send from an unbound socket");
        assert!(refused(&e), "send_to: {e}");
        let e = unbound_udp()
            .connect(("127.0.0.1", granted))
            .expect_err("connect from an unbound socket");
        assert!(refused(&e), "connect: {e}");
        let e = UdpSocket::bind("127.0.0.1:0").expect_err("no port to bind from");
        assert!(refused(&e), "{e}");
    }

    #[test]
    fn udp_rules_are_carried_from_abi_10_and_named_below_it() {
        let asked = [
            (NET_CONNECT_TCP, 443),
            (NET_SEND_UDP, 53),
            (NET_BIND_UDP, 0),
        ];
        assert_eq!(ports_for(10, &asked), asked);
        assert_eq!(ports_for(9, &asked), [(NET_CONNECT_TCP, 443)]);
        assert_eq!(
            network_gaps_for(9, true, true),
            ["UDP to any port (needs ABI 10)"]
        );
        assert!(network_gaps_for(10, true, true).is_empty());
        assert!(
            network_gaps_for(9, true, false).is_empty(),
            "no UDP rule: the socket filter refuses UDP, so nothing is open"
        );
        assert!(
            network_gaps_for(9, false, true).is_empty(),
            "allow_network leaves the network open, and the architecture says so"
        );
    }

    /// **A kernel below ABI 10 gets the TCP rules and is told UDP is open**
    /// (#1067 review). Built as for ABI 9 on this kernel, which accepts an
    /// older ABI's mask, a sandbox with UDP rules builds -- no `EINVAL` -- and
    /// names the gap. One that leaves the network to the agent names none,
    /// and neither does ABI 10.
    #[test]
    fn below_abi_10_udp_rules_are_left_out_and_named() {
        if abi_version() < ABI_NET_UDP {
            eprintln!("skipping: landlock ABI {} < {ABI_NET_UDP}", abi_version());
            return;
        }
        let nine = Sandbox::new()
            .connect_tcp(443)
            .bind_udp(0)
            .send_udp(53)
            .build_at(9)
            .expect("an ABI 9 ruleset asked for UDP rules");
        assert_eq!(nine.network_gaps(), ["UDP to any port (needs ABI 10)"]);
        let agents = Sandbox::new().allow_network().build_at(9).unwrap();
        assert!(agents.network_gaps().is_empty());
        let ten = Sandbox::new()
            .connect_tcp(443)
            .send_udp(53)
            .build_at(10)
            .unwrap();
        assert!(ten.network_gaps().is_empty());
    }

    /// 127.0.0.1:`port` as a `sockaddr_in`, for the raw-socket probes.
    fn loopback(port: u16) -> libc::sockaddr_in {
        libc::sockaddr_in {
            sin_family: libc::AF_INET as libc::sa_family_t,
            sin_port: port.to_be(),
            sin_addr: libc::in_addr {
                s_addr: u32::from_be_bytes([127, 0, 0, 1]).to_be(),
            },
            sin_zero: [0; 8],
        }
    }

    /// A stream socket of `protocol` connected to 127.0.0.1:`port`, or why not.
    fn stream_connect(protocol: libc::c_int, port: u16) -> std::io::Result<()> {
        let addr = loopback(port);
        unsafe {
            let fd = libc::socket(
                libc::AF_INET,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                protocol,
            );
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let r = libc::connect(
                fd,
                (&addr as *const libc::sockaddr_in).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            );
            let e = std::io::Error::last_os_error();
            libc::close(fd);
            if r == 0 {
                Ok(())
            } else {
                Err(e)
            }
        }
    }

    /// TCP Fast Open: a `sendto` with `MSG_FASTOPEN` connects as it sends.
    fn fast_open(port: u16) -> std::io::Result<()> {
        let addr = loopback(port);
        unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let r = libc::sendto(
                fd,
                b"x".as_ptr().cast(),
                1,
                libc::MSG_FASTOPEN,
                (&addr as *const libc::sockaddr_in).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            );
            let e = std::io::Error::last_os_error();
            libc::close(fd);
            if r >= 0 {
                Ok(())
            } else {
                Err(e)
            }
        }
    }

    /// **Plain TCP is what a port rule is known to hold** (#1067 review). An
    /// MPTCP socket (`IPPROTO_MPTCP`) and TCP Fast Open (`sendto` with
    /// `MSG_FASTOPEN`) reach a port another way. This measures each against a
    /// port that isn't granted, and any that gets through must be named by
    /// [`BuiltSandbox::network_gaps`].
    #[test]
    fn mptcp_and_fast_open_are_held_or_named() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let granted = TcpListener::bind("127.0.0.1:0").unwrap();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        in_a_child(
            "tcp_side_doors_probe",
            &[
                (
                    "VSB_GRANTED",
                    granted.local_addr().unwrap().port().to_string(),
                ),
                ("VSB_OTHER", other.local_addr().unwrap().port().to_string()),
            ],
        );
    }

    #[test]
    #[ignore = "run by mptcp_and_fast_open_are_held_or_named, in a child"]
    fn tcp_side_doors_probe() {
        let (granted, other) = (port("VSB_GRANTED"), port("VSB_OTHER"));
        // Positive controls, unconfined: each way reaches the other port, or
        // this kernel doesn't offer it.
        let before = [stream_connect(libc::IPPROTO_MPTCP, other), fast_open(other)];
        let sb = Sandbox::new().connect_tcp(granted).build().unwrap();
        let gaps = sb.network_gaps();
        sb.apply_to_self().unwrap();
        let after = [stream_connect(libc::IPPROTO_MPTCP, other), fast_open(other)];
        let names = ["MPTCP", "TCP Fast Open"];
        for ((name, before), after) in names.iter().zip(&before).zip(&after) {
            eprintln!("MEASURED {name}: unconfined {before:?}, confined {after:?}");
        }
        for ((name, before), after) in names.iter().zip(before).zip(after) {
            if before.is_err() {
                eprintln!("skipping {name}: not offered here");
                continue;
            }
            match after {
                Ok(()) => assert!(
                    gaps.iter().any(|g| g.contains(name)),
                    "{name} reached a port not granted, and network_gaps doesn't say so: {gaps:?}"
                ),
                Err(e) => assert!(refused(&e), "{name}: {e}"),
            }
        }
    }

    /// Whether `socket(domain, kind, protocol)` may be made, closed at once.
    fn open(domain: libc::c_int, kind: libc::c_int, protocol: libc::c_int) -> std::io::Result<()> {
        let fd = unsafe { libc::socket(domain, kind | libc::SOCK_CLOEXEC, protocol) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        unsafe { libc::close(fd) };
        Ok(())
    }

    /// Whether an io_uring may be set up, closed at once.
    fn io_uring() -> std::io::Result<()> {
        let mut params = [0u8; 120]; // struct io_uring_params, zeroed
        let fd = unsafe { libc::syscall(libc::SYS_io_uring_setup, 1u32, params.as_mut_ptr()) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        unsafe { libc::close(fd as libc::c_int) };
        Ok(())
    }

    /// Each kind of socket a probe tries, and which sandboxes may open it:
    /// `off` (no network), `tcp` (a TCP rule), `both` (TCP and UDP rules),
    /// `agent` (`allow_network`, untouched).
    #[allow(clippy::type_complexity)]
    fn socket_kinds() -> Vec<(
        &'static str,
        fn() -> std::io::Result<()>,
        &'static [&'static str],
    )> {
        vec![
            (
                "unix",
                || open(libc::AF_UNIX, libc::SOCK_STREAM, 0),
                &["off", "tcp", "both", "agent"],
            ),
            (
                "tcp",
                || open(libc::AF_INET, libc::SOCK_STREAM, 0),
                &["tcp", "both", "agent"],
            ),
            (
                "tcp6",
                || open(libc::AF_INET6, libc::SOCK_STREAM, libc::IPPROTO_TCP),
                &["tcp", "both", "agent"],
            ),
            (
                "udp",
                || open(libc::AF_INET, libc::SOCK_DGRAM, 0),
                &["both", "agent"],
            ),
            (
                "mptcp",
                || open(libc::AF_INET, libc::SOCK_STREAM, libc::IPPROTO_MPTCP),
                &["agent"],
            ),
            (
                "icmp",
                || open(libc::AF_INET, libc::SOCK_DGRAM, libc::IPPROTO_ICMP),
                &["agent"],
            ),
            (
                "sctp",
                || open(libc::AF_INET, libc::SOCK_STREAM, 132),
                &["agent"],
            ),
            (
                "udplite",
                || open(libc::AF_INET, libc::SOCK_DGRAM, 136),
                &["agent"],
            ),
            (
                "netlink",
                || open(libc::AF_NETLINK, libc::SOCK_RAW, 0),
                &["agent"],
            ),
            ("io_uring", io_uring, &["agent"]),
        ]
    }

    /// **Each kind of sandbox opens the sockets it is meant to, and no
    /// other** (#1067; Yuki, 2026-10-18). Landlock checks plain TCP and UDP
    /// only, so the rest is the socket filter's. Run in a child per kind.
    #[test]
    fn each_sandbox_opens_only_its_kinds_of_socket() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        for sandbox in ["off", "tcp", "both", "agent"] {
            in_a_child(
                "socket_kinds_probe",
                &[("VSB_SANDBOX", sandbox.to_string())],
            );
        }
    }

    #[test]
    #[ignore = "run by each_sandbox_opens_only_its_kinds_of_socket, in a child"]
    fn socket_kinds_probe() {
        let sandbox = std::env::var("VSB_SANDBOX").expect("set by the parent test");
        // Positive controls, unconfined: what this kernel and container offer.
        let offered: Vec<bool> = socket_kinds()
            .iter()
            .map(|(_, try_it, _)| try_it().is_ok())
            .collect();
        let sb = match sandbox.as_str() {
            "off" => Sandbox::new(),
            "tcp" => Sandbox::new().connect_tcp(1),
            "both" => Sandbox::new().connect_tcp(1).bind_udp(0).send_udp(1),
            "agent" => Sandbox::new().allow_network(),
            other => panic!("no sandbox {other}"),
        };
        sb.build().unwrap().apply_to_self().unwrap();
        for ((name, try_it, may), offered) in socket_kinds().into_iter().zip(offered) {
            let got = try_it();
            eprintln!("MEASURED {sandbox} {name}: offered {offered}, confined {got:?}");
            if !offered {
                continue;
            }
            if may.contains(&sandbox.as_str()) {
                assert!(got.is_ok(), "{sandbox} must open {name}: {got:?}");
            } else {
                let e = got.expect_err(&format!("{sandbox} opened {name}"));
                assert!(refused(&e), "{sandbox} {name}: {e}");
            }
        }
    }

    /// **A child confined at `pre_exec` gets the socket filter too** (#1067):
    /// the way the harness confines every command, not only the launcher's
    /// `apply_to_self`. MPTCP is the kind Landlock alone lets through.
    #[test]
    fn a_child_confined_at_exec_has_its_sockets_filtered() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let sb = Sandbox::new().ro("/").build().unwrap();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "port_tests::confined_at_exec_probe",
            "--ignored",
            "--test-threads=1",
        ]);
        sb.confine(&mut cmd);
        let out = cmd.output().unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{said}");
        assert!(said.contains("1 passed"), "the child ran no test: {said}");
    }

    #[test]
    #[ignore = "run by a_child_confined_at_exec_has_its_sockets_filtered, confined"]
    fn confined_at_exec_probe() {
        open(libc::AF_UNIX, libc::SOCK_STREAM, 0).expect("a unix socket");
        let e = open(libc::AF_INET, libc::SOCK_STREAM, libc::IPPROTO_MPTCP)
            .expect_err("MPTCP from a child confined at exec");
        assert!(refused(&e), "{e}");
    }

    /// A connected pair of `domain` sockets, closed at once, or why not.
    fn pair(domain: libc::c_int, kind: libc::c_int) -> std::io::Result<()> {
        let mut fds = [0 as libc::c_int; 2];
        let r = unsafe { libc::socketpair(domain, kind | libc::SOCK_CLOEXEC, 0, fds.as_mut_ptr()) };
        if r < 0 {
            return Err(std::io::Error::last_os_error());
        }
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
        Ok(())
    }

    /// **`socketpair` is unix-only in a sandbox** (#1067, deploy's review of
    /// #1113), even in the widest one short of an agent's. No unconfined
    /// check for TIPC: it would load the module on this host's kernel.
    #[test]
    fn socketpair_is_unix_only_in_a_sandbox() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        in_a_child("socketpair_probe", &[]);
    }

    #[test]
    #[ignore = "run by socketpair_is_unix_only_in_a_sandbox, in a child"]
    fn socketpair_probe() {
        Sandbox::new()
            .connect_tcp(1)
            .bind_udp(0)
            .send_udp(1)
            .build()
            .unwrap()
            .apply_to_self()
            .unwrap();
        pair(libc::AF_UNIX, libc::SOCK_STREAM).expect("a unix pair");
        for (domain, kind) in [
            (libc::AF_TIPC, libc::SOCK_RDM),
            (libc::AF_INET, libc::SOCK_STREAM),
        ] {
            let e = pair(domain, kind).expect_err("a pair that is not unix");
            assert!(refused(&e), "{domain}: {e}");
        }
    }

    /// **A unix socket under a read-only grant is not dialled** (#1067,
    /// deploy's review of #1114): only under `ro_with_sockets`, which the
    /// grants whose purpose is a socket use. Below ABI 9 there is no such
    /// right, and `unenforced` says so.
    #[test]
    fn a_socket_under_a_read_only_grant_is_not_dialled() {
        if abi_version() < ABI_RESOLVE_UNIX {
            eprintln!(
                "skipping: landlock ABI {} < {ABI_RESOLVE_UNIX}",
                abi_version()
            );
            return;
        }
        let dir = vilago_core::test_support::scratch("vsb-dial");
        let path = dir.join("s");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        for grant in ["ro", "ro_with_sockets"] {
            in_a_child(
                "dial_probe",
                &[
                    ("VSB_SOCKET", path.display().to_string()),
                    ("VSB_GRANT", grant.to_string()),
                ],
            );
        }
    }

    #[test]
    #[ignore = "run by a_socket_under_a_read_only_grant_is_not_dialled, in a child"]
    fn dial_probe() {
        let path = PathBuf::from(std::env::var("VSB_SOCKET").expect("set by the parent test"));
        let dir = path.parent().unwrap().to_path_buf();
        let grant = std::env::var("VSB_GRANT").expect("set by the parent test");
        let sb = match grant.as_str() {
            "ro" => Sandbox::new().ro(&dir),
            _ => Sandbox::new().ro_with_sockets(&dir),
        };
        sb.build().unwrap().apply_to_self().unwrap();
        let got = std::os::unix::net::UnixStream::connect(&path);
        if grant == "ro" {
            let e = got.expect_err("a socket dialled under a read-only grant");
            assert!(refused(&e), "{e}");
        } else {
            got.expect("a socket under ro_with_sockets");
        }
    }
}

/// **A child's own `/proc`, and nobody else's** (#971, before envoys answer
/// visitors; Yuki, 2026-10-22). Run for real under Landlock.
#[cfg(test)]
mod own_proc_tests {
    use super::*;
    use std::process::Stdio;

    fn kernel_ok() -> bool {
        landlock_for_tests()
    }

    fn sandbox() -> BuiltSandbox {
        Sandbox::new()
            .ro("/usr")
            .ro("/etc")
            .ro("/lib64")
            // As a turn's is: a redirect to it would otherwise fail, and a
            // failed one would read as a denial.
            .rw("/dev/null")
            .own_proc()
            .build()
            .unwrap()
    }

    fn run(sb: &BuiltSandbox, script: &str) -> String {
        let mut c = Command::new("/usr/bin/bash");
        c.arg("-c")
            .arg(script)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        sb.confine(&mut c);
        let out = c.output().expect("spawn");
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    /// Bash is the confined child: its `/proc/$$` and the machine's files are
    /// read, and its parent's -- this test's -- command line is not.
    #[test]
    fn a_child_reads_its_own_proc_and_the_machines_but_not_anothers() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        // The control: unconfined, this process's command line reads.
        assert!(std::fs::read(format!("/proc/{}/cmdline", std::process::id())).is_ok());
        let out = run(
            &sandbox(),
            "head -1 /proc/$$/status; \
             for f in cpuinfo meminfo stat uptime loadavg version; do \
               head -c 1 /proc/$f >/dev/null && echo $f-read; \
             done; \
             echo x 2>&1 > /proc/$$/comm | grep -q 'Permission denied' && echo comm-refused; \
             cat /proc/$PPID/cmdline 2>&1 >/dev/null | grep -q 'Permission denied' \
             && echo parent-denied || echo parent-read; \
             kill -0 $PPID 2>&1 | grep -q 'not permitted' && echo signal-refused",
        );
        assert!(out.contains("Name:\tbash"), "its own: {out}");
        for f in PROC_MACHINE_FILES {
            let name = f.trim_start_matches("/proc/");
            assert!(
                out.contains(&format!("{name}-read")),
                "the machine's {name}: {out}"
            );
        }
        assert!(out.contains("comm-refused"), "its own, written: {out}");
        assert!(out.contains("parent-denied"), "another's: {out}");
        // Landlock's signal scope, from ABI 6, in a ruleset made again.
        if abi_version() >= 6 {
            assert!(out.contains("signal-refused"), "a signal out: {out}");
        }
    }

    /// **Its own `/proc` folder is held open for its life** (deploy's review
    /// of #1179, R1): procfs makes a new inode each time `/proc/<pid>` is
    /// looked up after its dentry was let go, and the rule names the old
    /// one. An open folder keeps it. Whether the kernel lets it go under
    /// memory pressure is argued from its source, not measured here.
    #[test]
    fn the_child_holds_its_own_proc_folder_open() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let out = run(
            &sandbox(),
            "for f in /proc/$$/fd/*; do [ \"$(readlink $f)\" = /proc/$$ ] && echo held; done",
        );
        assert!(
            out.contains("held"),
            "no descriptor on its own /proc: {out}"
        );
    }

    /// **And the machine's files for the harness's life** (R1), each opened
    /// once: every rule on them is made from these.
    #[test]
    fn the_machines_files_are_held_open_once() {
        let there: Vec<&str> = PROC_MACHINE_FILES
            .into_iter()
            .filter(|f| Path::new(f).exists())
            .collect();
        let held: Vec<PathBuf> = machine_files()
            .iter()
            .map(|fd| std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd())).unwrap())
            .collect();
        assert_eq!(held, there.iter().map(PathBuf::from).collect::<Vec<_>>());
        assert!(
            std::ptr::eq(machine_files(), machine_files()),
            "opened twice"
        );
    }

    /// **Each child a ruleset of its own**: the rule naming a child's `/proc`
    /// is added in that child, and a ruleset shared with the parent would
    /// carry it into the next child, which could then read the first's while
    /// it ran -- MEASURED on home, 2026-10-22, before this.
    #[test]
    fn a_second_child_of_the_same_sandbox_cannot_read_the_firsts() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        let sb = sandbox();
        let mut first = Command::new("/usr/bin/sleep");
        first.arg("30");
        sb.confine(&mut first);
        let mut a = first.spawn().expect("the first child");
        let out = run(
            &sb,
            &format!(
                "head -1 /proc/$$/status; \
                 cat /proc/{}/cmdline 2>&1 >/dev/null | grep -q 'Permission denied' \
                 && echo first-denied || echo first-read",
                a.id()
            ),
        );
        let _ = a.kill();
        let _ = a.wait();
        assert!(out.contains("Name:\tbash"), "its own: {out}");
        assert!(out.contains("first-denied"), "the first child's: {out}");
    }

    /// **A grant made through a folder's handle holds for every child**
    /// (#570's `/proc/self/fd/N`): the handle is closed once the sandbox is
    /// built, so each child's ruleset is made from the folders as opened
    /// then, never from their names again.
    #[test]
    fn a_grant_through_a_closed_handle_holds_for_each_child() {
        if !kernel_ok() {
            eprintln!("skipping: landlock ABI {} < {MIN_ABI}", abi_version());
            return;
        }
        use std::os::fd::AsRawFd;
        let dir = vilago_core::test_support::scratch_root()
            .join(format!("vilagosb-handle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("canary"), "CANARY").unwrap();
        let handle = std::fs::File::open(&dir).unwrap();
        let sb = Sandbox::new()
            .ro("/usr")
            .ro("/etc")
            .ro("/lib64")
            .rw("/dev/null")
            .ro(format!("/proc/self/fd/{}", handle.as_raw_fd()))
            .own_proc()
            .build()
            .unwrap();
        drop(handle);
        for child in ["first", "second"] {
            let out = run(&sb, &format!("cat {}/canary", dir.display()));
            assert!(out.contains("CANARY"), "the {child} child: {out}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// **A test needing Landlock skips without it, or fails where the gate says
/// it must run** (#1919).
#[cfg(test)]
mod tests_needing_landlock {
    use super::*;

    #[test]
    fn it_runs_where_the_kernel_has_landlock() {
        assert!(landlock_for_tests_at(MIN_ABI, None));
        assert!(landlock_for_tests_at(MIN_ABI, Some("1".into())));
    }

    #[test]
    fn without_landlock_it_skips_unless_the_gate_needs_it() {
        assert!(!landlock_for_tests_at(0, None));
        assert!(!landlock_for_tests_at(MIN_ABI - 1, Some("".into())));
        assert!(!landlock_for_tests_at(-1, Some("0".into())));
    }

    #[test]
    #[should_panic(expected = "fails rather than skip")]
    fn where_the_gate_needs_landlock_and_theres_none_it_fails() {
        landlock_for_tests_at(0, Some("1".into()));
    }
}
