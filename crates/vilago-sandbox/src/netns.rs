//! **A network namespace of its own for a child** (Ponto step 16b, the
//! design's tier 1): its only way out is what the parent serves.
//!
//! Between fork and exec, before Landlock, the child `unshare`s a user and a
//! network namespace, maps its own user and group to themselves, brings its
//! loopback up, and listens on `127.0.0.1:<port>` there. It hands that
//! listener out over a socket pair, with a pidfd of itself, and execs. The
//! parent accepts on the listener -- a socket stays in the namespace it was
//! made in, whoever holds it -- and decides where each connection goes
//! ([`Serve`]). The child has no other route: no other interface, no DNS,
//! no other host.
//!
//! MEASURED 2026-11-02 in the gate's container (podman's seccomp profile),
//! with a Python stand-in: inside, uid and gid unchanged and no
//! capabilities after the exec; `1.1.1.1:443` and the docker bridge
//! unreachable (`ENETUNREACH`), no name resolves, `127.0.0.1:<port>` reaches
//! the parent's accept, and binding that port is `EADDRINUSE`. Outside, the
//! port isn't on the host's loopback. Docker's default seccomp refuses the
//! `unshare` (`EPERM`, base's probe of 2026-11-01), and [`probe`] says so.

use anyhow::{Context, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

/// **What the parent does with a child's listener**, and a pidfd that turns
/// readable when the child exits: called once per child, on a thread of its
/// own, as soon as the child hands them over.
pub type Serve = Arc<dyn Fn(std::net::TcpListener, OwnedFd) + Send + Sync>;

/// **A child's own namespace**: the port its loopback listens on, and who
/// serves it ([`crate::Sandbox::own_network`]).
#[derive(Clone)]
pub(crate) struct Namespace {
    pub(crate) port: u16,
    pub(crate) serve: Serve,
}

/// Where a pidfd and a listener go in the message: both fit in this.
const HANDED: usize = 2;

/// **Arms `cmd` to start in a namespace of its own**, before every later
/// `pre_exec` (Landlock's among them: the maps are written to `/proc`).
///
/// Everything the child does is a syscall on memory made here, which is
/// what async-signal-safety after `fork` asks. A thread waits for what the
/// child hands over and gives it to `ns.serve`; it ends with nothing when
/// `cmd` is dropped unspawned, since the child's end of the pair is held by
/// `cmd` until then. **One spawn per arm**: a second child's listener would
/// find nobody waiting.
pub(crate) fn arm(cmd: &mut Command, ns: &Namespace) -> std::io::Result<()> {
    let (ours, theirs) = pair()?;
    // SAFETY: getuid and getgid can't fail.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    // **Each as itself, never root** (Claude Code refuses to skip its
    // permission checks as root, and a file of the agent's stays its own).
    let uid_map = format!("{uid} {uid} 1").into_bytes();
    let gid_map = format!("{gid} {gid} 1").into_bytes();
    let port = ns.port;
    unsafe {
        cmd.pre_exec(move || {
            let theirs = theirs.as_raw_fd();
            if libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNET) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            write_proc(c"/proc/self/setgroups", b"deny")?;
            write_proc(c"/proc/self/uid_map", &uid_map)?;
            write_proc(c"/proc/self/gid_map", &gid_map)?;
            loopback_up()?;
            let listener = listen_on(port)?;
            let me = libc::syscall(libc::SYS_pidfd_open, libc::getpid(), 0) as RawFd;
            if me < 0 {
                let e = std::io::Error::last_os_error();
                libc::close(listener);
                return Err(e);
            }
            let sent = hand(theirs, [listener, me]);
            libc::close(listener);
            libc::close(me);
            sent
        });
    }
    let serve = ns.serve.clone();
    std::thread::Builder::new()
        .name("netns-handed".into())
        .spawn(move || match take(&ours) {
            Ok(Some((listener, exited))) => serve(listener, exited),
            Ok(None) => {}
            Err(e) => eprintln!("vilago-sandbox: a namespace's listener didn't arrive: {e}"),
        })?;
    Ok(())
}

/// **Whether a child may have a namespace of its own here**, measured by
/// starting one (`true`, at once) and waiting for its listener.
pub fn probe() -> Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let ns = Namespace {
        port: 0,
        serve: Arc::new(move |_listener, _exited| {
            let _ = tx.send(());
        }),
    };
    let bin = ["/bin/true", "/usr/bin/true"]
        .into_iter()
        .find(|b| std::path::Path::new(b).exists())
        .unwrap_or("/bin/true");
    let mut cmd = Command::new(bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    arm(&mut cmd, &ns).context("arm a child")?;
    let mut child = cmd
        .spawn()
        .context("a user and network namespace of its own")?;
    let _ = child.wait();
    drop(cmd);
    rx.recv_timeout(Duration::from_secs(10))
        .context("the namespace's listener never arrived")
}

/// A unix stream pair, both ends closed at exec: the parent's, then the
/// child's.
fn pair() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: socketpair(2) fills `fds`.
    if unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
            0,
            fds.as_mut_ptr(),
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: both are new descriptors, owned from here.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Write `what` to a file in `/proc`, in the child: syscalls only.
pub(crate) fn write_proc(path: &std::ffi::CStr, what: &[u8]) -> std::io::Result<()> {
    // SAFETY: open, write and close on a path and a buffer that outlive them.
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let n = libc::write(fd, what.as_ptr().cast(), what.len());
        let e = std::io::Error::last_os_error();
        libc::close(fd);
        if n != what.len() as isize {
            return Err(e);
        }
    }
    Ok(())
}

/// **The namespace's loopback, up**: a new one starts down, and nothing
/// connects to `127.0.0.1` until it is. The child holds `CAP_NET_ADMIN` in
/// the namespace's own user namespace until it execs.
fn loopback_up() -> std::io::Result<()> {
    // SAFETY: a socket, two ioctls on a zeroed `ifreq` naming `lo`, a close.
    unsafe {
        let s = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        if s < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut ifr: libc::ifreq = std::mem::zeroed();
        for (d, b) in ifr.ifr_name.iter_mut().zip(b"lo") {
            *d = *b as libc::c_char;
        }
        let mut r = libc::ioctl(s, libc::SIOCGIFFLAGS as _, &mut ifr as *mut libc::ifreq);
        if r == 0 {
            ifr.ifr_ifru.ifru_flags |= libc::IFF_UP as libc::c_short;
            r = libc::ioctl(s, libc::SIOCSIFFLAGS as _, &ifr as *const libc::ifreq);
        }
        let e = std::io::Error::last_os_error();
        libc::close(s);
        if r != 0 {
            return Err(e);
        }
    }
    Ok(())
}

/// A TCP listener on the namespace's `127.0.0.1:<port>`, closed at exec.
fn listen_on(port: u16) -> std::io::Result<RawFd> {
    // SAFETY: a socket, bound to an address on the stack, then listening.
    unsafe {
        let s = libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        if s < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut at: libc::sockaddr_in = std::mem::zeroed();
        at.sin_family = libc::AF_INET as libc::sa_family_t;
        at.sin_port = port.to_be();
        at.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
        let bound = libc::bind(
            s,
            std::ptr::addr_of!(at).cast(),
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
        );
        if bound != 0 || libc::listen(s, 128) != 0 {
            let e = std::io::Error::last_os_error();
            libc::close(s);
            return Err(e);
        }
        Ok(s)
    }
}

/// The room a message's descriptors take, aligned as a `cmsghdr` wants.
#[repr(C, align(8))]
struct Control([u8; 64]);

/// **Hand `fds` over `to`**, in the child: one byte, and the descriptors
/// beside it.
fn hand(to: RawFd, fds: [RawFd; HANDED]) -> std::io::Result<()> {
    let mut byte = [1u8];
    let mut iov = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut control = Control([0; 64]);
    let len = std::mem::size_of_val(&fds) as libc::c_uint;
    // SAFETY: a zeroed msghdr, pointed at buffers on this stack, with one
    // SCM_RIGHTS header that fits in `control`.
    unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.0.as_mut_ptr().cast();
        msg.msg_controllen = libc::CMSG_SPACE(len) as _;
        let h = libc::CMSG_FIRSTHDR(&msg);
        (*h).cmsg_level = libc::SOL_SOCKET;
        (*h).cmsg_type = libc::SCM_RIGHTS;
        (*h).cmsg_len = libc::CMSG_LEN(len) as _;
        std::ptr::copy_nonoverlapping(fds.as_ptr(), libc::CMSG_DATA(h).cast(), HANDED);
        if libc::sendmsg(to, &msg, libc::MSG_NOSIGNAL) != 1 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// **What the child handed over**, in the parent: its listener and its
/// pidfd, or `None` if it ended without handing anything.
fn take(from: &OwnedFd) -> std::io::Result<Option<(std::net::TcpListener, OwnedFd)>> {
    let mut byte = [0u8];
    let mut iov = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut control = Control([0; 64]);
    // SAFETY: an all-zero msghdr is valid, and recvmsg(2) fills it.
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.0.as_mut_ptr().cast();
    msg.msg_controllen = control.0.len() as _;
    let n = loop {
        // SAFETY: `msg` points at buffers that live across the call.
        let n = unsafe { libc::recvmsg(from.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        break n;
    };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut got = Vec::new();
    // SAFETY: the kernel wrote `msg_controllen` bytes of headers.
    unsafe {
        let mut h = libc::CMSG_FIRSTHDR(&msg);
        while !h.is_null() {
            if (*h).cmsg_level == libc::SOL_SOCKET && (*h).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(h).cast::<RawFd>();
                let count = ((*h).cmsg_len as usize - libc::CMSG_LEN(0) as usize)
                    / std::mem::size_of::<RawFd>();
                for i in 0..count {
                    got.push(OwnedFd::from_raw_fd(data.add(i).read_unaligned()));
                }
            }
            h = libc::CMSG_NXTHDR(&msg, h);
        }
    }
    if n == 0 && got.is_empty() {
        return Ok(None);
    }
    let mut got = got.into_iter();
    match (got.next(), got.next(), got.next()) {
        (Some(listener), Some(exited), None) => {
            Ok(Some((std::net::TcpListener::from(listener), exited)))
        }
        _ => Err(std::io::Error::other(
            "the child handed something other than a listener and itself",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Sandbox;
    use std::io::{ErrorKind, Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};

    /// Whether this host lets a child have a namespace of its own: the
    /// gate's container does, under podman's seccomp profile.
    fn allowed() -> bool {
        if !crate::landlock_for_tests() {
            return false;
        }
        match probe() {
            Ok(()) => true,
            Err(e) => {
                eprintln!("skipping: no namespace of its own here: {e:#}");
                false
            }
        }
    }

    fn var<T: std::str::FromStr>(name: &str) -> T
    where
        T::Err: std::fmt::Debug,
    {
        std::env::var(name).unwrap().parse().unwrap()
    }

    /// **A child in a namespace of its own reaches what it's served, and
    /// nothing else** (Ponto step 16b): not a host outside, not the host's
    /// loopback, and not its served port to bind. It is still itself, and
    /// its pidfd says when it ended. Through [`Sandbox::confine`], so the
    /// namespace comes before Landlock takes `/proc`'s writes away.
    #[test]
    fn a_child_in_its_own_namespace_reaches_only_what_it_is_served() {
        if !allowed() {
            return;
        }
        let outside = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let (tx, rx) = std::sync::mpsc::channel();
        let sb = Sandbox::new()
            .ro("/")
            .allow_network()
            .own_network(
                port,
                Arc::new(move |l, exited| {
                    let _ = tx.send((l, exited));
                }),
            )
            .build()
            .unwrap();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "netns::tests::in_its_own_namespace",
            "--ignored",
            "--test-threads=1",
        ])
        .env("VSB_PORT", port.to_string())
        .env(
            "VSB_OUTSIDE",
            outside.local_addr().unwrap().port().to_string(),
        )
        // SAFETY: getuid can't fail.
        .env("VSB_UID", unsafe { libc::getuid() }.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        sb.confine(&mut cmd);
        let child = cmd.spawn().unwrap();
        drop(cmd);
        let (listener, exited) = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the child's listener");
        let served = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut heard = [0u8; 5];
            c.read_exact(&mut heard).unwrap();
            c.write_all(b"world").unwrap();
            heard
        });
        let out = child.wait_with_output().unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{said}");
        assert!(said.contains("1 passed"), "the child ran no test: {said}");
        assert_eq!(&served.join().unwrap(), b"hello");
        let mut p = libc::pollfd {
            fd: exited.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one pollfd, on a descriptor this holds.
        assert_eq!(unsafe { libc::poll(&mut p, 1, 5000) }, 1, "its pidfd");
    }

    #[test]
    #[ignore = "run by a_child_in_its_own_namespace_reaches_only_what_it_is_served, in a child"]
    fn in_its_own_namespace() {
        let (port, outside, uid): (u16, u16, u32) =
            (var("VSB_PORT"), var("VSB_OUTSIDE"), var("VSB_UID"));
        // SAFETY: getuid can't fail.
        assert_eq!(unsafe { libc::getuid() }, uid, "itself, not root");
        let far = "192.0.2.1:9".parse().unwrap();
        let e = TcpStream::connect_timeout(&far, Duration::from_secs(3)).expect_err("a host");
        assert_eq!(e.raw_os_error(), Some(libc::ENETUNREACH), "{e}");
        let e = TcpStream::connect(("127.0.0.1", outside)).expect_err("the host's loopback");
        assert_eq!(e.kind(), ErrorKind::ConnectionRefused, "{e}");
        let mut c = TcpStream::connect(("127.0.0.1", port)).expect("its served port");
        c.write_all(b"hello").unwrap();
        let mut answer = [0u8; 5];
        c.read_exact(&mut answer).unwrap();
        assert_eq!(&answer, b"world");
        let e = TcpListener::bind(("127.0.0.1", port)).expect_err("the served port");
        assert_eq!(e.kind(), ErrorKind::AddrInUse, "{e}");
    }

    /// **A namespace is made for a child**: a sandbox applied to the
    /// calling thread refuses one rather than run without it.
    #[test]
    fn a_namespace_is_never_applied_to_self() {
        if !crate::landlock_for_tests() {
            return;
        }
        let sb = Sandbox::new()
            .own_network(1, Arc::new(|_, _| {}))
            .build()
            .unwrap();
        let e = sb.apply_to_self().expect_err("applied to self");
        assert!(format!("{e:#}").contains("for a child"), "{e:#}");
    }
}
