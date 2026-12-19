//! **Which kinds of socket a sandbox may open** (#1067; Yuki, 2026-10-18).
//!
//! Landlock's port rules check plain TCP and UDP sockets, and nothing else.
//! MEASURED 2026-10-18 on home (ABI 10): in a child confined with one TCP
//! port granted, an MPTCP socket (`IPPROTO_MPTCP`) connected to a port the
//! rules refused. TCP Fast Open was refused. So a sandbox that hands the
//! network to Landlock also gets this seccomp filter: an allowlist of socket
//! kinds, so a protocol nobody thought of is refused by default. Agents' own
//! turns ([`crate::Sandbox::allow_network`]) get none.
//!
//! The filter only answers "which socket": every other syscall passes, and
//! Landlock decides the rest. Classic BPF, written by [`assemble`] from a few
//! labelled instructions -- there is no crate for it in the tree.

/// What a sandbox may open besides unix sockets, from its port rules.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Kinds {
    /// Plain TCP over IPv4 and IPv6: `SOCK_STREAM`, protocol 0 or 6.
    pub(crate) tcp: bool,
    /// Plain UDP: `SOCK_DGRAM`, protocol 0 or 17.
    pub(crate) udp: bool,
    /// **`listen()` at all** ([`crate::Sandbox::no_listening`]; j2's F4 on
    /// #1485). Landlock's `BIND_TCP` sees `bind()`, not the bind a `listen()`
    /// on an unbound socket makes: MEASURED on home (ABI 10), it listened
    /// on `0.0.0.0` at a port the kernel picked. seccomp can't tell a TCP
    /// socket from a unix one at `listen`, so it's refused for both.
    pub(crate) listen: bool,
}

/// `struct seccomp_data`: the syscall number, its architecture, then six
/// u64 arguments. On a little-endian machine an `int` argument is the low
/// half, at the start of its slot.
const SECCOMP_NR: u32 = 0;
const SECCOMP_ARCH: u32 = 4;
const SECCOMP_ARGS: u32 = 16;

const fn arg(i: u32) -> u32 {
    SECCOMP_ARGS + 8 * i
}

/// The classic-BPF instructions the filter uses.
const LD_ABS: u16 = 0x20; // BPF_LD | BPF_W | BPF_ABS
const AND_K: u16 = 0x54; // BPF_ALU | BPF_AND | BPF_K
const JEQ_K: u16 = 0x15; // BPF_JMP | BPF_JEQ | BPF_K
const JGE_K: u16 = 0x35; // BPF_JMP | BPF_JGE | BPF_K
const RET_K: u16 = 0x06; // BPF_RET | BPF_K

const ALLOW: u32 = 0x7fff_0000; // SECCOMP_RET_ALLOW
/// `SECCOMP_RET_ERRNO` with `EACCES`, the errno a Landlock refusal gives.
const REFUSE: u32 = 0x0005_0000 | libc::EACCES as u32;

/// The low bits of `socket()`'s type that are the type; the rest are
/// `SOCK_NONBLOCK` and `SOCK_CLOEXEC`.
const SOCK_TYPE_MASK: u32 = 0xf;

/// This architecture's numbers: its `AUDIT_ARCH_*`, and the syscalls the
/// filter names.
#[cfg(target_arch = "x86_64")]
mod arch {
    pub(super) const AUDIT: u32 = 0xc000_003e;
    pub(super) const SOCKET: u32 = 41;
    pub(super) const SOCKETPAIR: u32 = 53;
    pub(super) const LISTEN: u32 = 50;
    pub(super) const IO_URING_SETUP: u32 = 425;
    /// The x32 ABI's numbers have this bit set, and another table.
    pub(super) const X32_BIT: Option<u32> = Some(0x4000_0000);
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod arch {
    pub(super) const AUDIT: u32 = 0xc000_00b7;
    pub(super) const SOCKET: u32 = 198;
    pub(super) const SOCKETPAIR: u32 = 199;
    pub(super) const LISTEN: u32 = 201;
    pub(super) const IO_URING_SETUP: u32 = 425;
    pub(super) const X32_BIT: Option<u32> = None;
}

/// Where a jump goes.
#[derive(Clone, Copy)]
enum To {
    Next,
    Allow,
    Refuse,
    Label(&'static str),
}

enum Op {
    Ld(u32),
    And(u32),
    Jeq(u32, To, To),
    Jge(u32, To, To),
    Ret(u32),
    Here(&'static str),
}

/// **The filter for `kinds`**, or None on an architecture with no table here
/// -- where a sandbox that handles the network then fails to build.
///
/// - A syscall from another architecture (i386's `int 0x80` on x86_64) or the
///   x32 range is refused: they number `socket` differently.
/// - `io_uring_setup` is refused: `IORING_OP_SOCKET` makes a socket without
///   `socket()`.
/// - `listen()` is refused where `kinds` says (j2's F4 on #1485).
/// - `socketpair()`: `AF_UNIX` only.
/// - `socket()`: `AF_UNIX` always; `AF_INET` and `AF_INET6` only as plain TCP
///   or plain UDP, and only the ones `kinds` names. MPTCP, ICMP, SCTP,
///   UDP-Lite, raw, netlink and packet sockets are refused.
/// - Everything else passes.
#[allow(clippy::unnecessary_wraps)] // None on the architectures without a table
pub(crate) fn program(kinds: Kinds) -> Option<Vec<libc::sock_filter>> {
    #[cfg(not(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    )))]
    {
        let _ = kinds;
        return None;
    }
    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little")
    ))]
    {
        let mut ops = vec![
            Op::Ld(SECCOMP_ARCH),
            Op::Jeq(arch::AUDIT, To::Next, To::Refuse),
            Op::Ld(SECCOMP_NR),
        ];
        if let Some(x32) = arch::X32_BIT {
            ops.push(Op::Jge(x32, To::Refuse, To::Next));
        }
        if !kinds.listen {
            ops.push(Op::Jeq(arch::LISTEN, To::Refuse, To::Next));
        }
        ops.extend([
            Op::Jeq(arch::IO_URING_SETUP, To::Refuse, To::Next),
            Op::Jeq(arch::SOCKETPAIR, To::Label("pair"), To::Next),
            Op::Jeq(arch::SOCKET, To::Next, To::Allow),
            Op::Ld(arg(0)),
            Op::Jeq(libc::AF_UNIX as u32, To::Allow, To::Next),
        ]);
        if kinds.tcp || kinds.udp {
            ops.extend([
                Op::Jeq(libc::AF_INET as u32, To::Label("inet"), To::Next),
                Op::Jeq(libc::AF_INET6 as u32, To::Label("inet"), To::Refuse),
                Op::Here("inet"),
                Op::Ld(arg(1)),
                Op::And(SOCK_TYPE_MASK),
            ]);
            if kinds.tcp {
                ops.push(Op::Jeq(
                    libc::SOCK_STREAM as u32,
                    To::Label("tcp"),
                    To::Next,
                ));
            }
            if kinds.udp {
                ops.push(Op::Jeq(libc::SOCK_DGRAM as u32, To::Label("udp"), To::Next));
            }
            ops.push(Op::Ret(REFUSE));
            for (label, wanted, protocol) in [
                ("tcp", kinds.tcp, libc::IPPROTO_TCP),
                ("udp", kinds.udp, libc::IPPROTO_UDP),
            ] {
                if wanted {
                    ops.extend([
                        Op::Here(label),
                        Op::Ld(arg(2)),
                        Op::Jeq(0, To::Allow, To::Next),
                        Op::Jeq(protocol as u32, To::Allow, To::Refuse),
                    ]);
                }
            }
        }
        ops.extend([
            Op::Ret(REFUSE),
            // `socketpair`: unix only. Any other family autoloads its module
            // first, and TIPC's pair is not unix sockets (#1113's review).
            Op::Here("pair"),
            Op::Ld(arg(0)),
            Op::Jeq(libc::AF_UNIX as u32, To::Allow, To::Refuse),
            Op::Here("allow"),
            Op::Ret(ALLOW),
            Op::Here("refuse"),
            Op::Ret(REFUSE),
        ]);
        Some(assemble(&ops))
    }
}

/// Labels to offsets. A classic-BPF jump is a forward count of instructions,
/// at most 255, and this program is a few dozen long.
fn assemble(ops: &[Op]) -> Vec<libc::sock_filter> {
    let mut at = std::collections::HashMap::new();
    let mut n = 0usize;
    for op in ops {
        match op {
            Op::Here(label) => {
                at.insert(*label, n);
            }
            _ => n += 1,
        }
    }
    let mut out: Vec<libc::sock_filter> = Vec::with_capacity(n);
    for op in ops {
        let i = out.len();
        let off = |to: To| -> u8 {
            let target = match to {
                To::Next => i + 1,
                To::Allow => at["allow"],
                To::Refuse => at["refuse"],
                To::Label(label) => at[label],
            };
            u8::try_from(target - i - 1).expect("a jump forward, within 255")
        };
        let (code, jt, jf, k) = match *op {
            Op::Here(_) => continue,
            Op::Ld(k) => (LD_ABS, 0, 0, k),
            Op::And(k) => (AND_K, 0, 0, k),
            Op::Jeq(k, t, f) => (JEQ_K, off(t), off(f), k),
            Op::Jge(k, t, f) => (JGE_K, off(t), off(f), k),
            Op::Ret(k) => (RET_K, 0, 0, k),
        };
        out.push(libc::sock_filter { code, jt, jf, k });
    }
    out
}

/// **Installs `filter` on the calling thread.** `NO_NEW_PRIVS` must already
/// be set. One syscall and no allocation, so it is safe between `fork` and
/// `exec`.
pub(crate) fn install(filter: &[libc::sock_filter]) -> std::io::Result<()> {
    let prog = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_ptr() as *mut libc::sock_filter,
    };
    let r = unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER as libc::c_ulong,
            &prog as *const libc::sock_fprog,
        )
    };
    if r != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The verdict `prog` returns for one syscall, found by running it: the
    /// handful of classic-BPF instructions [`program`] emits, and nothing else.
    fn verdict(prog: &[libc::sock_filter], arch: u32, nr: u32, args: [u32; 3]) -> u32 {
        let load = |k: u32| match k {
            SECCOMP_NR => nr,
            SECCOMP_ARCH => arch,
            k => args[((k - SECCOMP_ARGS) / 8) as usize],
        };
        let (mut a, mut pc) = (0u32, 0usize);
        loop {
            let i = prog[pc];
            pc += 1;
            match i.code {
                LD_ABS => a = load(i.k),
                AND_K => a &= i.k,
                JEQ_K => pc += usize::from(if a == i.k { i.jt } else { i.jf }),
                JGE_K => pc += usize::from(if a >= i.k { i.jt } else { i.jf }),
                RET_K => return i.k,
                code => panic!("an instruction the filter never emits: {code:#x}"),
            }
        }
    }

    const OFF: Kinds = Kinds {
        tcp: false,
        udp: false,
        listen: true,
    };
    const TCP: Kinds = Kinds {
        tcp: true,
        udp: false,
        listen: true,
    };
    const BOTH: Kinds = Kinds {
        tcp: true,
        udp: true,
        listen: true,
    };

    /// **`listen()` is refused only where the sandbox says** (j2's F4 on
    /// #1485), for unix sockets too, since the filter can't tell them
    /// apart; and the rest of the filter is as it was.
    #[test]
    fn listen_is_refused_only_where_the_sandbox_says() {
        let listen = |kinds: Kinds| {
            let prog = program(kinds).expect("this architecture has a table");
            verdict(&prog, arch::AUDIT, arch::LISTEN, [3, 4, 0])
        };
        for kinds in [OFF, TCP, BOTH] {
            assert_eq!(listen(kinds), ALLOW, "{kinds:?}");
            let no = Kinds {
                listen: false,
                ..kinds
            };
            assert_eq!(listen(no), REFUSE, "{no:?}");
            assert_eq!(
                socket(no, libc::AF_INET, libc::SOCK_STREAM, 0),
                socket(kinds, libc::AF_INET, libc::SOCK_STREAM, 0),
                "{no:?}: its sockets as they were"
            );
            assert_eq!(socket(no, libc::AF_UNIX, libc::SOCK_STREAM, 0), ALLOW);
        }
    }

    /// `socket(domain, kind, protocol)` under the filter for `kinds`.
    fn socket(kinds: Kinds, domain: i32, kind: i32, protocol: i32) -> u32 {
        let prog = program(kinds).expect("this architecture has a table");
        verdict(
            &prog,
            arch::AUDIT,
            arch::SOCKET,
            [domain as u32, kind as u32, protocol as u32],
        )
    }

    const MPTCP: i32 = 262;
    const SCTP: i32 = 132;
    const UDPLITE: i32 = 136;

    #[test]
    fn unix_sockets_are_always_allowed() {
        for kinds in [OFF, TCP, BOTH] {
            for kind in [libc::SOCK_STREAM, libc::SOCK_DGRAM, libc::SOCK_SEQPACKET] {
                assert_eq!(
                    socket(kinds, libc::AF_UNIX, kind, 0),
                    ALLOW,
                    "{kinds:?} {kind}"
                );
            }
        }
    }

    #[test]
    fn off_the_network_means_unix_sockets_only() {
        for (domain, kind, protocol) in [
            (libc::AF_INET, libc::SOCK_STREAM, 0),
            (libc::AF_INET6, libc::SOCK_STREAM, libc::IPPROTO_TCP),
            (libc::AF_INET, libc::SOCK_DGRAM, 0),
            (libc::AF_INET, libc::SOCK_STREAM, MPTCP),
            (libc::AF_INET, libc::SOCK_DGRAM, libc::IPPROTO_ICMP),
            (libc::AF_NETLINK, libc::SOCK_RAW, 0),
            (libc::AF_PACKET, libc::SOCK_RAW, 0),
        ] {
            assert_eq!(
                socket(OFF, domain, kind, protocol),
                REFUSE,
                "{domain} {kind} {protocol}"
            );
        }
    }

    #[test]
    fn tcp_means_plain_tcp_and_nothing_like_it() {
        for kinds in [TCP, BOTH] {
            for (domain, kind, protocol) in [
                (libc::AF_INET, libc::SOCK_STREAM, 0),
                (libc::AF_INET, libc::SOCK_STREAM, libc::IPPROTO_TCP),
                (libc::AF_INET6, libc::SOCK_STREAM, 0),
                (
                    libc::AF_INET,
                    libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                    0,
                ),
            ] {
                assert_eq!(
                    socket(kinds, domain, kind, protocol),
                    ALLOW,
                    "{kinds:?} {kind} {protocol}"
                );
            }
            for (domain, kind, protocol) in [
                (libc::AF_INET, libc::SOCK_STREAM, MPTCP),
                (libc::AF_INET6, libc::SOCK_STREAM, MPTCP),
                (libc::AF_INET, libc::SOCK_STREAM, SCTP),
                (libc::AF_INET, libc::SOCK_SEQPACKET, SCTP),
                (libc::AF_INET, libc::SOCK_RAW, libc::IPPROTO_TCP),
                (libc::AF_NETLINK, libc::SOCK_RAW, 0),
            ] {
                assert_eq!(
                    socket(kinds, domain, kind, protocol),
                    REFUSE,
                    "{kinds:?} {kind} {protocol}"
                );
            }
        }
        assert_eq!(
            socket(TCP, libc::AF_INET, libc::SOCK_DGRAM, 0),
            REFUSE,
            "UDP without a UDP rule"
        );
    }

    #[test]
    fn udp_means_plain_udp_and_nothing_like_it() {
        for (domain, protocol) in [(libc::AF_INET, 0), (libc::AF_INET6, libc::IPPROTO_UDP)] {
            assert_eq!(socket(BOTH, domain, libc::SOCK_DGRAM, protocol), ALLOW);
        }
        for protocol in [libc::IPPROTO_ICMP, libc::IPPROTO_ICMPV6, UDPLITE] {
            assert_eq!(
                socket(BOTH, libc::AF_INET, libc::SOCK_DGRAM, protocol),
                REFUSE,
                "{protocol}"
            );
        }
    }

    /// **`socketpair` is unix-only too** (#1067, deploy's review of #1113):
    /// a pair of any other family autoloads its module first, and TIPC's
    /// returns sockets that are not unix ones.
    #[test]
    fn socketpair_is_unix_only() {
        for kinds in [OFF, TCP, BOTH] {
            let prog = program(kinds).unwrap();
            let pair = |domain: i32| {
                verdict(
                    &prog,
                    arch::AUDIT,
                    arch::SOCKETPAIR,
                    [domain as u32, libc::SOCK_STREAM as u32, 0],
                )
            };
            assert_eq!(pair(libc::AF_UNIX), ALLOW, "{kinds:?}");
            for domain in [
                libc::AF_TIPC,
                libc::AF_INET,
                libc::AF_INET6,
                libc::AF_NETLINK,
            ] {
                assert_eq!(pair(domain), REFUSE, "{kinds:?} {domain}");
            }
        }
    }

    #[test]
    fn other_syscalls_pass_and_io_uring_does_not() {
        for kinds in [OFF, TCP, BOTH] {
            let prog = program(kinds).unwrap();
            assert_eq!(verdict(&prog, arch::AUDIT, 0, [0; 3]), ALLOW, "syscall 0");
            assert_eq!(
                verdict(&prog, arch::AUDIT, arch::IO_URING_SETUP, [1, 0, 0]),
                REFUSE
            );
        }
    }

    #[test]
    fn another_architectures_syscalls_are_refused() {
        let prog = program(BOTH).unwrap();
        // i386's socketcall, through int 0x80 on x86_64: another number table.
        assert_eq!(verdict(&prog, 0x4000_0003, 102, [0; 3]), REFUSE);
        if let Some(x32) = arch::X32_BIT {
            assert_eq!(
                verdict(&prog, arch::AUDIT, x32 | arch::SOCKET, [2, 1, 0]),
                REFUSE
            );
        }
    }
}
