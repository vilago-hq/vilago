//! **Chrome's domain** (#1067 §3, #1110 LLD §4.3): what an agent's Chrome
//! may reach. Since #1110 the harness applies it to a Chrome it starts, so
//! it is the whole of Chrome's confinement, not a second domain inside an
//! agent's. Every grant is a subset of what an agent has (`vilago`'s
//! `chrome_devices_are_an_agents` test), and DevTools go over a pipe, so
//! there is no TCP bind.

use std::path::{Path, PathBuf};

/// **Chrome's whole environment** (#1067 §2): six names, and nothing from
/// the agent's turn or the harness. That leaves out `GH_TOKEN`,
/// `GITHUB_TOKEN`, git's settings, the CLI's config folder and the tools
/// pointer, and since #1110 everything the harness holds: the harness clears
/// the rest. `home` is inside the profile, and so are the `XDG_` folders.
/// MEASURED by j1: Chrome writes `~/.config/.../Crash Reports/settings.dat`
/// even with `--user-data-dir`, and aborts when refused.
pub fn chrome_env(home: &Path, tmp: &Path, term: Option<&str>) -> Vec<(String, String)> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut env = vec![
        ("HOME".to_string(), s(home)),
        ("XDG_CONFIG_HOME".to_string(), s(&home.join(".config"))),
        ("XDG_CACHE_HOME".to_string(), s(&home.join(".cache"))),
        ("TMPDIR".to_string(), s(tmp)),
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
    ];
    if let Some(t) = term {
        env.push(("TERM".to_string(), t.to_string()));
    }
    env
}

/// The system's part of Chrome's read grants (#1067 §3). Each one is granted
/// only where it exists, as an agent's resolver paths are, since leaving one
/// out only narrows. MEASURED 2026-10-19 in the trial image (Chrome for
/// Testing 155.0.8059.84, agent-browser 0.39.1), each taken out alone:
/// - `/usr`: the libraries #1066 put there. Not taken out.
/// - `/etc/fonts`: every check passes without it, but fontconfig then finds
///   none of #1066's fonts, and a screenshot of boxes still passes. Kept.
/// - `/etc/resolv.conf`: without it, no name resolves (a DNS error page).
/// - `/etc/localtime`: every check passes without it, but a page's clock
///   falls back to UTC, which no check sees. Kept.
/// - `/proc`: without it, Chrome dies at start ("CDP response channel
///   closed").
///
/// Taken out by the same trial, with every check still passing: `/lib` and
/// `/lib64` (links into `/usr` in bookworm), `/etc/ssl` (Chrome has its own
/// roots), `/etc/hosts` and `/etc/nsswitch.conf`.
pub const SYSTEM_READ: [&str; 5] = [
    "/usr",
    "/etc/fonts",
    "/etc/resolv.conf",
    "/etc/localtime",
    "/proc",
];

/// The device nodes Chrome writes. Each is one every agent has (`DEV_NODES`).
/// MEASURED 2026-10-19 (the same trial): without `/dev/null` or
/// `/dev/urandom`, Chrome dies at start. `/dev/zero` and `/dev/random` were
/// taken out, with every check passing in two runs.
pub const DEVICES: [&str; 2] = ["/dev/null", "/dev/urandom"];

/// **The one port Chrome connects out on** (Yuki, 2026-10-18): 443, not 80.
/// Leaving out 80 also keeps cloud metadata addresses out of reach.
/// MEASURED 2026-10-19 (the same trial): a page on 127.0.0.1:18099 gets
/// `ERR_NETWORK_ACCESS_DENIED`, and an `http://` page `ERR_BLOCKED_BY_CLIENT`.
pub const WEB_PORT: u16 = 443;

/// DNS. QUIC (UDP 443) is refused, so Chrome falls back to TCP 443.
pub const DNS_PORT: u16 = 53;

/// **Chrome's domain** (#1067 §3, #1110 LLD §4.3): what Chrome may reach.
#[derive(Debug, Clone, PartialEq)]
pub struct Domain {
    /// Read and execute.
    pub read: Vec<PathBuf>,
    /// Read, write, create, delete.
    pub write: Vec<PathBuf>,
    pub connect_tcp: Vec<u16>,
    pub bind_udp: Vec<u16>,
    pub send_udp: Vec<u16>,
}

/// Chrome's domain, for the copy in `chrome_dir` with this profile and temp
/// folder. No TCP bind: DevTools go over `--remote-debugging-pipe` (#1110).
pub fn domain(chrome_dir: &Path, profile: &Path, tmp: &Path) -> Domain {
    let present = |p: &&str| Path::new(p).exists();
    let mut read = vec![chrome_dir.to_path_buf()];
    read.extend(
        SYSTEM_READ
            .iter()
            .copied()
            .filter(present)
            .map(PathBuf::from),
    );
    let mut write = vec![profile.to_path_buf(), tmp.to_path_buf()];
    write.extend(DEVICES.iter().copied().filter(present).map(PathBuf::from));
    Domain {
        read,
        write,
        connect_tcp: vec![WEB_PORT],
        // A send auto-binds its socket, so DNS needs port 0 to bind from
        // (vilago-sandbox's `bind_udp`). MEASURED 2026-10-19: without the
        // UDP rules, no name resolves (a DNS error page).
        bind_udp: vec![0],
        send_udp: vec![DNS_PORT],
    }
}

impl Domain {
    pub fn sandbox(&self) -> vilago_sandbox::Sandbox {
        let mut sb = vilago_sandbox::Sandbox::new();
        for p in &self.read {
            sb = sb.ro(p);
        }
        for p in &self.write {
            sb = sb.rw(p);
        }
        for &p in &self.connect_tcp {
            sb = sb.connect_tcp(p);
        }
        for &p in &self.bind_udp {
            sb = sb.bind_udp(p);
        }
        for &p in &self.send_udp {
            sb = sb.send_udp(p);
        }
        sb
    }
}

/// **What Landlock can't hold below ABI 9** (Yuki, 2026-10-19: allow Chrome
/// there, and name the gap). A unix socket can be dialled by path whatever
/// the grants: every agent's agent-browser daemon in the container
/// (`.agent-browser/<session>.sock` in each workspace, one uid, and no key),
/// and any other pathname socket. So a page that breaks into Chrome could
/// drive any agent's daemon, and through it reach that agent's files and
/// pages. MEASURED 2026-10-19 in the trial image, and agent-browser's
/// `cli/src/connection.rs` sends no key.
pub fn unix_gap(abi: i64) -> Option<&'static str> {
    (abi < vilago_sandbox::ABI_RESOLVE_UNIX)
        .then_some("unix sockets by path, every agent's agent-browser among them (needs ABI 9)")
}

/// **What Landlock can't hold at any ABI yet** (j2's F4 on #1485): a
/// `listen()` on a socket never bound has the kernel bind it itself, at a
/// port it picks on every address, and Landlock's `BIND_TCP` sees `bind()`
/// only. MEASURED in Chrome's domain on home (ABI 10, 2026-11-07): an
/// explicit `bind(0.0.0.0:0)` was refused, and a `listen()` with none got
/// `0.0.0.0:36915` and `[::]:50895`.
///
/// **Not refused for Chrome, as it is for a local MCP server**
/// (`Sandbox::no_listening`): seccomp can't tell a unix socket from a TCP
/// one at `listen`, and Chrome's process singleton listens on a unix socket
/// in its profile. MEASURED on home's host with Chrome for Testing 152:
/// with `listen()` refused it traps at start, right after making its
/// `Singleton*` files.
///
/// So a page that breaks into Chrome could listen on a port of its own.
/// The containers publish no ports, so it's reached from inside the
/// container, the host and the docker bridge, not from the network. The
/// same code already reaches any host on 443.
pub const LISTEN_GAP: &str =
    "listening on any TCP port, by a listen() with no bind() (no Landlock ABI sees it yet)";

/// **Chrome's gaps on a kernel at `abi`**, for the harness's boot log
/// (#1067; Yuki, 2026-10-19). Chrome's domain always handles the network, so
/// its network gaps are vilago-sandbox's for whether [`domain`] grants UDP;
/// the unix-socket gap is [`unix_gap`]'s, and [`LISTEN_GAP`] is on every
/// kernel so far.
pub fn gaps_at(abi: i64) -> Vec<&'static str> {
    let d = domain(
        Path::new("/chrome"),
        Path::new("/profile"),
        Path::new("/tmp"),
    );
    let mut gaps = vilago_sandbox::network_gaps_for(abi, true, !d.send_udp.is_empty());
    gaps.extend(unix_gap(abi));
    gaps.push(LISTEN_GAP);
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_domain() -> Domain {
        domain(
            Path::new("/v/chrome/chrome-1.2.3.4"),
            Path::new("/v/run/chrome/ab/p"),
            Path::new("/v/run/chrome/ab/t"),
        )
    }

    #[test]
    fn chrome_reaches_the_web_on_443_and_dns_only() {
        let d = a_domain();
        assert_eq!(d.connect_tcp, [443]);
        assert_eq!(d.send_udp, [53]);
        assert_eq!(d.bind_udp, [0]);
    }

    #[test]
    fn chrome_writes_its_profile_its_temp_and_two_devices_only() {
        let d = a_domain();
        assert_eq!(
            d.write[..2],
            [
                PathBuf::from("/v/run/chrome/ab/p"),
                PathBuf::from("/v/run/chrome/ab/t")
            ]
        );
        for dev in &d.write[2..] {
            assert!(DEVICES.contains(&dev.to_str().unwrap()), "{dev:?}");
        }
        assert_eq!(d.read[0], PathBuf::from("/v/chrome/chrome-1.2.3.4"));
        for p in &d.read[1..] {
            assert!(
                ["/usr", "/etc", "/proc"]
                    .iter()
                    .any(|top| p.starts_with(top)),
                "{p:?} is outside what an agent has"
            );
        }
    }

    #[test]
    fn chromes_environment_is_six_names_and_its_home_is_in_the_profile() {
        let home = Path::new("/t/p/home");
        let env = chrome_env(home, Path::new("/t/cr.abc"), Some("xterm"));
        let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "HOME",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "TMPDIR",
                "PATH",
                "TERM"
            ]
        );
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("HOME"), Some("/t/p/home"));
        assert_eq!(get("XDG_CONFIG_HOME"), Some("/t/p/home/.config"));
        assert_eq!(get("TMPDIR"), Some("/t/cr.abc"));
        let no_term = chrome_env(home, Path::new("/t/cr.abc"), None);
        assert!(!no_term.iter().any(|(k, _)| k == "TERM"));
    }

    #[test]
    fn below_abi_9_the_unix_socket_gap_is_named() {
        let gap = unix_gap(8).expect("ABI 8 can't hold unix sockets by path");
        assert!(
            gap.contains("agent-browser") && gap.contains("ABI 9"),
            "{gap}"
        );
        assert_eq!(unix_gap(9), None);
        assert_eq!(unix_gap(10), None);
    }

    #[test]
    fn the_boot_log_names_chromes_gaps_by_abi() {
        let unix = unix_gap(8).unwrap();
        let udp = "UDP to any port (needs ABI 10)";
        assert_eq!(gaps_at(8), [udp, unix, LISTEN_GAP]);
        assert_eq!(gaps_at(9), [udp, LISTEN_GAP]);
        assert_eq!(gaps_at(10), [LISTEN_GAP]);
        assert_eq!(gaps_at(11), [LISTEN_GAP], "base's kernel");
    }

    /// **The gap the boot log names is there** (j2's F4 on #1485): inside
    /// Chrome's domain, a `listen()` with no `bind()` listens, on a port the
    /// kernel picks, though an explicit bind is refused. Should a kernel
    /// ever see it, this fails, and [`LISTEN_GAP`] can go by ABI as the
    /// others do.
    #[test]
    fn inside_chromes_domain_a_listen_without_a_bind_listens() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        if std::env::var_os(LISTEN_CHILD).is_some() {
            let root = std::path::PathBuf::from(std::env::var(LISTEN_CHILD).unwrap());
            domain(
                &root.join("chrome"),
                &root.join("profile"),
                &root.join("tmp"),
            )
            .sandbox()
            .build()
            .unwrap()
            .apply_to_self()
            .unwrap();
            assert!(
                std::net::TcpListener::bind("0.0.0.0:0").is_err(),
                "an explicit bind is Landlock's to refuse"
            );
            let port = unsafe {
                let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
                assert!(fd >= 0, "{}", std::io::Error::last_os_error());
                assert_eq!(
                    libc::listen(fd, 4),
                    0,
                    "{}",
                    std::io::Error::last_os_error()
                );
                let mut sa: libc::sockaddr_in = std::mem::zeroed();
                let mut len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
                libc::getsockname(fd, (&raw mut sa).cast(), &mut len);
                libc::close(fd);
                u16::from_be(sa.sin_port)
            };
            assert_ne!(port, 0);
            return;
        }
        let root = vilago_core::test_support::scratch("chrome-listen-gap");
        for d in ["chrome", "profile", "tmp"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "domain::tests::inside_chromes_domain_a_listen_without_a_bind_listens",
                "--test-threads=1",
            ])
            .env(LISTEN_CHILD, &root)
            .output()
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{said}");
        assert!(said.contains("1 passed"), "the child ran no test: {said}");
    }

    const LISTEN_CHILD: &str = "VILAGO_BROWSER_LISTEN_CHILD";
}
