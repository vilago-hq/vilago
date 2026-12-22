//! **The wall round an agent's commands** (Ponto step 16, the room's
//! `docs/2026-10-31-ponto.md#step-16`). Where the container lets a command
//! have a network namespace of its own, each command an agent's turn starts
//! behind the proxy gets one, whose only way out is the proxy (tier 1, step
//! 16b): no other host, no DNS, no UDP, no raw IP. The harness measures that
//! once, at boot, and says which wall is in force ([`boot`]).
//!
//! **How a namespace gets out** ([`vilago_sandbox::netns`]): its loopback
//! listens on `127.0.0.1:<the proxy's port>`, so `HTTPS_PROXY` is the same
//! inside and out, and the harness holds that listener ([`serve`]). Each
//! connection goes whole to the proxy, but for one that asks a Chrome relay
//! for its path (`GET /devtools/browser/<key>`, or the launcher's `GET
//! /vilago/hold/<hold>`): it goes to that relay ([`route`]). agent-browser's
//! Chrome runs in the harness (#1110), its relay on the host's loopback,
//! which a namespace can't reach. The relay is found by its path, whose key
//! is what lets a client in, as it always was. A proxy never gets a path
//! alone, so nothing a proxy would serve is taken.
//!
//! **No relay through the design's unix socket.** It had a bridge in the
//! namespace relay to the proxy's own unix socket. Handing the listener out
//! needs neither: no process of the agent's carries the bytes, and no
//! socket of the proxy's is granted to a sandbox.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::LazyLock;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

/// **Whether a command may have a namespace of its own here**: measured
/// once, by making one ([`vilago_sandbox::netns::probe`]).
static ALLOWED: OnceLock<Result<(), String>> = OnceLock::new();

fn allowed() -> &'static Result<(), String> {
    ALLOWED.get_or_init(|| vilago_sandbox::netns::probe().map_err(|e| format!("{e:#}")))
}

/// **What egress keeps per install** (#1661, step 6 in #1671), in the
/// install's registry where it was a static, by the same key.
#[derive(Default)]
struct Walls {
    /// **The homes whose agents' commands are walled**, with the runtime that
    /// serves their namespaces. Put up at boot ([`boot`]), keyed by home as
    /// the proxy is: tests run many homes in one process.
    walled: Mutex<HashMap<PathBuf, tokio::runtime::Handle>>,
}

fn walled(home: &Path) -> std::sync::MutexGuard<'static, HashMap<PathBuf, tokio::runtime::Handle>> {
    vilago_core::install::Install::of(home)
        .get::<Walls>()
        .walled
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **At boot, after the proxy: put the wall up where it can be, and say
/// which wall is in force** (the design: "the gap is named at boot, never
/// silent"). Nothing for a home with no `[proxy]`: its commands have the
/// network they always had.
pub(crate) fn boot(home: &Path, proxy_on: bool) {
    if !proxy_on {
        return;
    }
    if allowed().is_ok() {
        walled(home).insert(home.to_path_buf(), tokio::runtime::Handle::current());
    }
    println!("{}", said(allowed()));
}

/// The boot line for whether a namespace was allowed.
fn said(allowed: &Result<(), String>) -> String {
    match allowed {
        Ok(()) => "vilago: egress: each command of an agent's turn runs in a network namespace \
                   of its own, whose only way out is the proxy"
            .into(),
        Err(why) => format!(
            "vilago: egress: NOT walled: an agent's command can reach any host itself, not \
             only through the proxy. A network namespace of its own is refused here: {why}. \
             Landlock's wall is Ponto step 16a"
        ),
    }
}

/// **Whether `home`'s agents' commands are walled.**
pub(crate) fn walls(home: &Path) -> bool {
    walled(home).contains_key(home)
}

/// **The wall round what `lease`'s environment runs**, where `home`'s is
/// up: a namespace whose loopback listens on the proxy's port, and is
/// served to that proxy, and to `key`'s own Chrome relays.
pub(crate) fn wall(
    home: &Path,
    key: &vilago_core::InstanceKey,
    lease: &crate::proxy::Lease,
) -> Option<vilago_tools::Wall> {
    let rt = walled(home).get(home).cloned()?;
    Some(wall_to(lease.addr(), &key.to_string(), rt))
}

/// `owner`: the agent instance whose relays the wall finds, as
/// `chrome_start` names it.
fn wall_to(proxy: SocketAddr, owner: &str, rt: tokio::runtime::Handle) -> vilago_tools::Wall {
    let owner: Arc<str> = owner.into();
    vilago_tools::Wall {
        port: proxy.port(),
        serve: Arc::new(move |listener, exited| {
            rt.spawn(serve(listener, exited, proxy, owner.clone()));
        }),
    }
}

/// **The most connections one namespace has through the harness at once**
/// (j2's N1 on #1423). Each is a descriptor of the harness's while it waits
/// for its first bytes, and two for its life, so a command holding
/// thousands open would run the harness out of them, and stall every agent
/// and the chat. One past it is closed as it comes.
const AT_ONCE: usize = 64;

/// **Serves one namespace until its command ends**: `exited`, its pidfd,
/// turns readable. Then the listener goes, and with it the harness's hold
/// on the namespace; what its command left running has no way out at all.
async fn serve(
    listener: std::net::TcpListener,
    exited: OwnedFd,
    proxy: SocketAddr,
    owner: Arc<str>,
) {
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    let (Ok(listener), Ok(exited)) = (
        tokio::net::TcpListener::from_std(listener),
        // SAFETY: `exited` is an owned descriptor, open for as long as the
        // `AsyncFd` that takes it lives. (tokio 1.54 deprecates `AsyncFd::new`,
        // which did the same without saying so.)
        unsafe { tokio::io::unix::AsyncFd::register(exited) },
    ) else {
        return;
    };
    let places = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    let mut said = false;
    loop {
        tokio::select! {
            _ = exited.readable() => return,
            c = listener.accept() => match c {
                Ok((c, _)) => match places.clone().try_acquire_owned() {
                    Ok(place) => {
                        let owner = owner.clone();
                        tokio::spawn(async move {
                            forward(c, proxy, &owner).await;
                            drop(place);
                        });
                    }
                    Err(_) => {
                        if !std::mem::replace(&mut said, true) {
                            println!(
                                "vilago: egress: a command of {owner}'s has {AT_ONCE} connections \
                                 open through the wall at once; more are closed as they come"
                            );
                        }
                        drop(c);
                    }
                },
                // Out of descriptors, say: not a loop that spins on it.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
        }
    }
}

/// The most of a connection's first bytes read to see where it goes. A
/// relay's request line is under 70.
const FIRST_LINE: usize = 256;

/// **How long its first bytes may take** (j2's N1 on #1423): every client
/// of the proxy, and of a relay, speaks first, at once. Till then the
/// connection holds one of [`AT_ONCE`]'s places.
const FIRST_WAIT: Duration = Duration::from_secs(5);

/// What a path that's no relay's is answered.
const NOT_FOUND: &[u8] =
    b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";

/// **One connection from a namespace, taken where it goes** ([`route`]),
/// its first bytes and then the rest, both ways. A relay is `owner`'s only.
async fn forward(mut c: TcpStream, proxy: SocketAddr, owner: &str) {
    let mut first = Vec::with_capacity(FIRST_LINE);
    let to = loop {
        match tokio::time::timeout(FIRST_WAIT, c.read_buf(&mut first)).await {
            Ok(Ok(n)) if n > 0 => {}
            _ => return,
        }
        match route(&first, |p| vilago_browser::relay::port_for(p, owner)) {
            Route::More if first.len() < FIRST_LINE => continue,
            Route::Proxy => break proxy,
            Route::Relay(port) => break SocketAddr::from(([127, 0, 0, 1], port)),
            Route::More | Route::Nowhere => {
                let _ = c.write_all(NOT_FOUND).await;
                return;
            }
        }
    };
    let Ok(mut up) = TcpStream::connect(to).await else {
        return;
    };
    if up.write_all(&first).await.is_ok() {
        let _ = tokio::io::copy_bidirectional(&mut c, &mut up).await;
    }
}

#[derive(Debug, PartialEq)]
enum Route {
    /// Not enough yet to tell.
    More,
    Proxy,
    /// The relay on this port of the host's loopback.
    Relay(u16),
    /// A path no relay serves.
    Nowhere,
}

/// **Where a connection goes, by its first bytes**: a `GET` of a path --
/// never a proxy's request, which names a host -- to the relay `relay`
/// finds by it, or nowhere; everything else to the proxy.
fn route(first: &[u8], relay: impl Fn(&[u8]) -> Option<u16>) -> Route {
    const ASK: &[u8] = b"GET /";
    if first.len() < ASK.len() {
        return if ASK.starts_with(first) {
            Route::More
        } else {
            Route::Proxy
        };
    }
    if !first.starts_with(ASK) {
        return Route::Proxy;
    }
    let path = &first[ASK.len() - 1..];
    let Some(end) = path.iter().position(|b| b" \r\n".contains(b)) else {
        return Route::More;
    };
    relay(&path[..end]).map_or(Route::Nowhere, Route::Relay)
}

/// **`home`'s wall, up**, on a runtime of its own, for a test that needs
/// what's behind it without a boot.
#[cfg(test)]
pub(crate) fn put_up(home: &Path) {
    static RT: LazyLock<tokio::runtime::Runtime> =
        LazyLock::new(|| tokio::runtime::Runtime::new().expect("a runtime"));
    walled(home).insert(home.to_path_buf(), RT.handle().clone());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn a_connection_goes_to_the_proxy_unless_it_asks_a_relay_for_its_path() {
        let relay = |p: &[u8]| (p == b"/devtools/browser/k" || p == b"/vilago/hold/h").then_some(9);
        for (first, to) in [
            (
                &b"CONNECT api.github.com:443 HTTP/1.1\r\n"[..],
                Route::Proxy,
            ),
            (b"GET http://example.com/ HTTP/1.1\r\n", Route::Proxy),
            (b"POST / HTTP/1.1\r\n", Route::Proxy),
            (b"C", Route::Proxy),
            (b"GE", Route::More),
            (b"GET /devtools/brow", Route::More),
            (b"GET /devtools/browser/k HTTP/1.1\r\n", Route::Relay(9)),
            (b"GET /vilago/hold/h HTTP/1.1\r\n", Route::Relay(9)),
            (b"GET /devtools/browser/k2 HTTP/1.1\r\n", Route::Nowhere),
            (b"GET /devtools/browser/ HTTP/1.1\r\n", Route::Nowhere),
            (b"GET / HTTP/1.1\r\n", Route::Nowhere),
        ] {
            assert_eq!(
                route(first, relay),
                to,
                "{}",
                String::from_utf8_lossy(first)
            );
        }
    }

    #[test]
    fn the_boot_line_says_which_wall_is_in_force() {
        assert!(said(&Ok(())).contains("only way out is the proxy"));
        let not = said(&Err("unshare: Operation not permitted".into()));
        assert!(not.contains("NOT walled"), "{not}");
        assert!(not.contains("Operation not permitted"), "{not}");
        assert!(not.contains("16a"), "{not}");
    }

    /// **A namespace is served until its command ends**: its pidfd turns
    /// readable, and the listener goes.
    #[tokio::test]
    async fn a_namespace_is_served_until_its_command_ends() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let mut child = Command::new("sleep").arg("0.3").spawn().unwrap();
        let served = tokio::spawn(serve(listener, pidfd(&child), at, "yuki/j1".into()));
        tokio::time::timeout(Duration::from_secs(10), served)
            .await
            .expect("still served after its command ended")
            .unwrap();
        child.wait().unwrap();
        assert!(
            TcpStream::connect(at).await.is_err(),
            "the listener went with it"
        );
    }

    /// A pidfd of `child`, still unreaped.
    fn pidfd(child: &std::process::Child) -> OwnedFd {
        // SAFETY: pidfd_open on our own child, still unreaped.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) };
        assert!(fd >= 0, "{}", std::io::Error::last_os_error());
        // SAFETY: a new descriptor, owned from here.
        unsafe { <OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd as i32) }
    }

    /// Whether `c` was closed: it reads nothing, or is reset, within a while.
    async fn closed(c: &mut TcpStream) -> bool {
        let mut b = [0u8; 16];
        matches!(
            tokio::time::timeout(Duration::from_secs(3), c.read(&mut b)).await,
            Ok(Ok(0) | Err(_))
        )
    }

    /// **A namespace has at most 64 connections through the harness at
    /// once** (j2's N1 on #1423): one more is closed as it comes. One that
    /// says nothing goes after 5 s, and its place is taken again. j2's
    /// figures, written here rather than read from [`AT_ONCE`] and
    /// [`FIRST_WAIT`], so a test of the cap isn't moved with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_namespaces_connections_at_once_are_capped() {
        // A stand-in proxy: answers each request.
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let to = proxy.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = proxy.accept().await {
                tokio::spawn(async move {
                    let mut b = [0u8; 64];
                    if c.read(&mut b).await.unwrap_or(0) > 0 {
                        let _ = c
                            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                            .await;
                    }
                });
            }
        });
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        tokio::spawn(serve(listener, pidfd(&child), to, "yuki/j1".into()));
        let mut silent = Vec::new();
        for _ in 0..64 {
            silent.push(TcpStream::connect(at).await.unwrap());
        }
        let mut over = TcpStream::connect(at).await.unwrap();
        let _ = over
            .write_all(b"CONNECT example.com:443 HTTP/1.1\r\n\r\n")
            .await;
        assert!(closed(&mut over).await, "one past the cap");
        tokio::time::sleep(Duration::from_secs(6)).await;
        assert!(closed(&mut silent[0]).await, "a silent one, after 5 s");
        let mut again = TcpStream::connect(at).await.unwrap();
        again
            .write_all(b"CONNECT example.com:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let mut b = [0u8; 12];
        tokio::time::timeout(Duration::from_secs(3), again.read_exact(&mut b))
            .await
            .expect("served once a place was free")
            .unwrap();
        assert_eq!(&b, b"HTTP/1.1 200");
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// **Behind the wall, a command reaches the proxy and its Chrome's
    /// relay, and nothing else** (step 16b): through a real namespace, as
    /// the CLI's sandbox is built. Skipped where none is allowed.
    #[tokio::test(flavor = "multi_thread")]
    async fn behind_the_wall_a_command_reaches_the_proxy_and_its_relay_only() {
        if !vilago_sandbox::landlock_for_tests() {
            return;
        }
        if let Err(e) = vilago_sandbox::netns::probe() {
            eprintln!("skipping: no namespace of its own here: {e:#}");
            return;
        }
        // A stand-in proxy: says what it was asked, and closes.
        let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = proxy.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = proxy.accept().await {
                let mut b = [0u8; 64];
                let n = c.read(&mut b).await.unwrap_or(0);
                let line = String::from_utf8_lossy(&b[..n])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                let _ = c
                    .write_all(format!("HTTP/1.1 418 {line}\r\n\r\n").as_bytes())
                    .await;
            }
        });
        // A real relay, with no Chrome behind it: its hold answers.
        let pipe = || {
            let mut fds = [0; 2];
            // SAFETY: pipe2 fills `fds`.
            assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
            // SAFETY: two new descriptors, owned from here.
            unsafe {
                use std::os::fd::FromRawFd as _;
                (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))
            }
        };
        let ((_chrome_reads, to_chrome), (from_chrome, _chrome_writes)) = (pipe(), pipe());
        let relay = vilago_browser::relay::Relay::start(
            to_chrome,
            from_chrome,
            vilago_browser::relay::Options {
                hold_wait: Duration::from_secs(60),
                idle: Duration::from_secs(60),
                backlog: 1 << 20,
                first_look_after: Duration::ZERO,
            },
            Box::new(|_| {}),
        )
        .unwrap();
        relay.owned_by("yuki/j1");
        let w = wall_to(at, "yuki/j1", tokio::runtime::Handle::current());
        let sb = vilago_sandbox::Sandbox::new()
            .ro("/")
            .rw("/dev/null")
            .allow_network()
            .own_network(w.port, w.serve.clone())
            .build()
            .unwrap();
        let script = format!(
            r#"ask() {{ exec 3<>/dev/tcp/127.0.0.1/{port} || return; printf "$1" >&3; timeout 5 head -c "$2" <&3; echo; exec 3>&-; }}
ask 'CONNECT example.com:443 HTTP/1.1\r\n\r\n' 45
ask 'GET /vilago/hold/{hold} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n' 15
ask 'GET /devtools/browser/{nokey} HTTP/1.1\r\n\r\n' 22
(exec 4<>/dev/tcp/127.0.0.1/{other}) 2>/dev/null && echo reached the host || echo not the host
timeout 3 bash -c 'exec 4<>/dev/tcp/192.0.2.1/9' 2>/dev/null && echo reached a host || echo no route
"#,
            port = w.port,
            hold = relay.hold,
            nokey = "0".repeat(32),
            other = relay.port,
        );
        let mut cmd = Command::new("/bin/bash");
        cmd.args(["-c", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        sb.confine(&mut cmd);
        // Each step is bounded in the script too: nothing here holds the gate.
        let out = tokio::time::timeout(
            Duration::from_secs(60),
            tokio::task::spawn_blocking(move || cmd.output()),
        )
        .await
        .expect("the command ended")
        .unwrap()
        .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{said}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            said.lines().collect::<Vec<_>>(),
            [
                "HTTP/1.1 418 CONNECT example.com:443 HTTP/1.1",
                "HTTP/1.1 200 OK",
                "HTTP/1.1 404 Not Found",
                "not the host",
                "no route",
            ],
            "{said}"
        );
    }
}
