//! **A projection of [`vilago_tools::Registry`] onto MCP.** Not the tool surface
//! itself — `docs/architecture.md` §4.
//!
//! Serves one unix socket per turn, in the instance's own socket directory,
//! which the sandbox grants to that instance and no other. On a kernel with
//! Landlock ABI 9 or later that alone decides who can connect: `vilago-sandbox`
//! handles `FS_RESOLVE_UNIX` -- see `docs/spikes/2026-09-12-mcp-over-socket.md`,
//! where the `landlock` crate left socket connect unmediated while reporting
//! `FullyEnforced`.
//!
//! **Below ABI 9 it does not, so every connection must also bring the turn's
//! secret** (#375). A same-uid `connect()` to a pathname socket is not checked
//! there, and `/proc/net/unix` names every bound socket: MEASURED on base,
//! ABI 8, 2026-09-28, another agent's confined bridge listed this agent's
//! tools. The secret is in the bridge's pointer ([`Endpoint`]), a file in the
//! instance's socket directory, and Landlock's filesystem rules -- which do
//! hold at ABI 4 and up -- keep every other agent from reading it.
//!
//! This layer carries **no policy**. Authority and disclosure are enforced in
//! `Registry::call`, below the transport split, so a routed agent with no MCP
//! at all gets the same checks.

use anyhow::{Context as _, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vilago_tools::Registry;

/// Builds the per-call context. A closure rather than a value because the
/// requester and conversation belong to the *turn*, not to the connection.
pub use vilago_tools::CtxFn;
/// Sees every outcome, so a refusal is recorded and not only delivered into the
/// agent's reply (n-way #1069).
pub use vilago_tools::ObserveFn;

/// Everything a connection needs to serve one instance's tools.
pub struct Session {
    pub registry: Registry,
    pub ctx: CtxFn,
    pub observe: ObserveFn,
    /// **The turn's last calls, for the #545 note** (#589): a third identical
    /// call with the same result is told so, as a routed turn's is. Per
    /// session, which is per turn; the bridge dials once per request, so a
    /// connection holds nothing across calls.
    pub repeats: std::sync::Mutex<vilago_core::Repeats>,
    /// **Told once, near a work turn's ceiling, to note its progress**
    /// (#1821), on its next result: `None` for any other turn.
    pub near: Option<vilago_core::runtime::NearTheEnd>,
}

/// Ends a [`Server`]. Cloned to the owner of the turn; dropping every clone
/// stops the server, so a turn that panics still takes its listener with it.
#[derive(Clone, Default)]
pub struct Stop(Arc<std::sync::atomic::AtomicBool>);

impl Stop {
    pub fn stop(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn stopped(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Stops the server when the turn's handle goes out of scope, however it goes —
/// including a panic or an early return, which is where a plain `stop()` call
/// at the end of a function does not reach.
pub struct StopOnDrop(pub Stop);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

pub struct Server {
    path: PathBuf,
    listener: UnixListener,
    secret: String,
}

/// **What a turn's bridge needs to reach its server**: the socket, and the
/// secret the server wants as the first line of every connection (#375).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub path: PathBuf,
    pub secret: String,
}

impl Endpoint {
    /// What the bridge's pointer holds: the socket on the first line, the
    /// secret on the second.
    pub fn pointer_text(&self) -> String {
        format!("{}\n{}\n", self.path.display(), self.secret)
    }

    /// Write [`Endpoint::pointer_text`] to `pointer`, readable by this uid
    /// only: the file now holds the secret, and the socket directory it sits
    /// in is made with the default mode. The mode is set after the open, which
    /// has just emptied the file, and before the secret is written; so it
    /// covers a new file and one an older build left wider alike.
    ///
    /// Truncated and rewritten in place, not replaced by rename: nothing reads
    /// a pointer while it is written. The harness writes it before it spawns
    /// the CLI, or, for a held one, before it sends the turn's message -- and
    /// the bridge reads it only for a tool call, which a held CLI makes only
    /// while a message is being answered.
    pub fn write_pointer(&self, pointer: &Path) -> Result<()> {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt as _;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(pointer)
            .with_context(|| format!("open the tool-socket pointer {}", pointer.display()))?;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("make {} private", pointer.display()))?;
        f.write_all(self.pointer_text().as_bytes())
            .with_context(|| format!("write the tool-socket pointer {}", pointer.display()))
    }

    /// A pointer's contents read back, or `None` for one without both lines.
    pub fn from_pointer(text: &str) -> Option<Endpoint> {
        let mut lines = text.lines().map(str::trim);
        let path = lines.next().filter(|l| !l.is_empty())?;
        let secret = lines.next().filter(|l| !l.is_empty())?;
        Some(Endpoint {
            path: PathBuf::from(path),
            secret: secret.to_string(),
        })
    }
}

/// A new secret: 32 hex digits from the kernel's random source.
fn fresh_secret() -> Result<String> {
    use std::io::Read as _;
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .context("reading /dev/urandom for a socket secret")?;
    Ok(vilago_core::hex::encode(&b))
}

/// `a == b`, taking as long whatever the first difference is.
fn same(a: &str, b: &str) -> bool {
    vilago_core::same(a.as_bytes(), b.as_bytes())
}

/// **How long a connection has to send the turn's secret** (#375). The bridge
/// sends it as soon as it has connected. Without a deadline, a peer that
/// connects and sends nothing holds a server thread for ever, and another
/// agent below ABI 9 can do that as often as it likes.
const SECRET_WAIT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_secs(1)
} else {
    std::time::Duration::from_secs(5)
};

/// **A connection read against one deadline for everything read, not for each
/// `read`.** The socket's own timeout restarts on every `read`, so a peer
/// sending one byte just inside it each time never trips it, and can hold the
/// first-line read for up to `FIRST_LINE_MAX` x `SECRET_WAIT` (`deploy`,
/// reviewing #466). This sets the socket's timeout to what is left before
/// every `read`, so one that starts after the deadline fails.
/// `deadline: None` reads with no timeout.
struct Until {
    stream: UnixStream,
    deadline: Option<std::time::Instant>,
}

impl std::io::Read for Until {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(d) = self.deadline {
            // Past the deadline `left` is zero, which `set_read_timeout`
            // refuses with an error: the read fails, as it should.
            let left = d.saturating_duration_since(std::time::Instant::now());
            self.stream.set_read_timeout(Some(left))?;
        }
        std::io::Read::read(&mut self.stream, buf)
    }
}

/// The most read of a connection's first line: the secret is 32 hex digits
/// and a newline. Read unbounded, one first line with no newline in it is
/// held in memory until the harness runs out.
const FIRST_LINE_MAX: u64 = 64;

/// The most read of any later line, which is one request. `write_file` sends
/// a whole file in one line; one tool call is one model reply, which is
/// bounded by the model's output tokens and far below this. The same 16 MiB
/// bounds a chat client's response body.
const REQUEST_MAX: u64 = 16 << 20;

/// The next line from `r`, of at most `max` bytes, without its newline.
/// `None` at the end of the stream; an error for a line longer than `max`,
/// for one that is not UTF-8, and for a read that timed out.
fn bounded_line(r: &mut impl BufRead, max: u64) -> Result<Option<String>> {
    use std::io::Read as _;
    let mut buf = Vec::new();
    let n = (&mut *r).take(max).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    } else if n as u64 == max {
        anyhow::bail!("a line longer than {max} bytes");
    }
    Ok(Some(
        String::from_utf8(buf).context("a line that is not UTF-8")?,
    ))
}

impl Server {
    /// Binds the instance's socket, replacing a stale one from a previous run.
    pub fn bind(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // A leftover socket file from a killed harness is not a live server;
        // binding over it is correct, and failing to would wedge every restart.
        let _ = std::fs::remove_file(&path);
        let listener =
            UnixListener::bind(&path).with_context(|| format!("bind {}", path.display()))?;
        Ok(Self {
            path,
            listener,
            secret: fresh_secret()?,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Where this server is and the secret it wants: what its turn writes
    /// into the bridge's pointer.
    pub fn endpoint(&self) -> Endpoint {
        Endpoint {
            path: self.path.clone(),
            secret: self.secret.clone(),
        }
    }

    /// Accepts until [`Stop`] is triggered, one thread per connection.
    ///
    /// **A server must not outlive the turn it was opened for.** Its `ctx`
    /// closure captures that turn's `Requester`, so a listener left running
    /// keeps answering with a stale `Owner` — MEASURED: after one owner turn,
    /// a later dial of the same socket executed an `OwnerOnly` tool. ADR 0001
    /// §7's gate is not bypassed there; it is handed an answer from the past.
    pub fn serve(self, session: Arc<Session>, stop: Stop) {
        // A short poll rather than a blocking accept, so a stop is noticed
        // without needing to dial our own socket to wake it.
        let _ = self.listener.set_nonblocking(true);
        while !stop.stopped() {
            match self.listener.accept() {
                Ok((s, _)) => {
                    let _ = s.set_nonblocking(false);
                    let session = Arc::clone(&session);
                    let secret = self.secret.clone();
                    let stop = stop.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = handle(s, &session, &secret, &stop) {
                            eprintln!("vilago-mcp: connection ended: {e:#}");
                        }
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                Err(e) => {
                    eprintln!("vilago-mcp: accept failed: {e}");
                    return;
                }
            }
        }
        // Dropping `self` unlinks the socket, so nothing can dial it afterwards.
    }
}

/// The socket file goes when the server does.
///
/// This mattered little while the name was the instance's and was reused every
/// turn. The harness now gives each turn its own name, because two turns for
/// one agent can overlap and `bind` unlinks whatever is already at the path --
/// so a left-behind file is now one per turn ever taken, not one per instance.
impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn handle(stream: UnixStream, session: &Session, secret: &str, stop: &Stop) -> Result<()> {
    let mut out = stream.try_clone()?;
    let mut reader = BufReader::new(Until {
        stream,
        deadline: Some(std::time::Instant::now() + SECRET_WAIT),
    });
    // **The turn's secret first, or nothing** (#375). A connection that
    // does not open with it came from something that could not read the
    // pointer -- on a kernel below Landlock ABI 9, another agent's turn -- and
    // is closed before any request on it is read. Only `FIRST_LINE_MAX` bytes
    // are read, and only until `SECRET_WAIT` after the connection was taken,
    // because that peer is exactly who the check is for.
    match bounded_line(&mut reader, FIRST_LINE_MAX) {
        Ok(Some(first)) if same(first.trim(), secret) => {}
        _ => {
            eprintln!("vilago-mcp: a connection without this turn's secret was closed");
            return Ok(());
        }
    }
    // The deadline is for the secret only. After it a client may take as long
    // as it likes between requests, as before #375; each request is bounded
    // in size, not in time.
    reader.get_mut().deadline = None;
    reader.get_ref().stream.set_read_timeout(None)?;
    while let Some(line) = bounded_line(&mut reader, REQUEST_MAX)? {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req): std::result::Result<Value, _> = serde_json::from_str(&line) else {
            continue;
        };
        // A notification has no id and takes no response. Answering one anyway
        // desynchronises a strict client.
        let Some(id) = req.get("id").cloned() else {
            continue;
        };
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(json!({}));

        // **Nothing is run once the turn has ended** (#708). Stopping the
        // server stopped its accepting only: a connection opened before -- the
        // bridge of a CLI still running -- went on being served until the CLI
        // was killed, 30 s past the turn's ceiling, with the turn's requester.
        // A request after the stop is answered as an error, not run, and the
        // connection is closed.
        if stop.stopped() {
            let ended = "This turn has ended, so this was not run. Do not call any more tools.";
            let reply = if method == "tools/call" {
                json!({"jsonrpc": "2.0", "id": id, "result": {
                    "content": [{"type": "text", "text": ended}], "isError": true}})
            } else {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": ended}})
            };
            writeln!(out, "{reply}")?;
            out.flush()?;
            return Ok(());
        }

        let _reply;
        let result = match method {
            "initialize" => json!({
                "protocolVersion": params.get("protocolVersion")
                    .and_then(Value::as_str).unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "vilago", "version": env!("CARGO_PKG_VERSION")}
            }),
            "tools/list" => json!({
                "tools": session.registry.offered().map(|t| json!({
                    "name": t.name,
                    "description": t.description,
                    "inputSchema": t.schema,
                    // **Whether it only reads, and whether it may destroy**
                    // (#918): MCP's standard hints, from the tool's own
                    // declaration.
                    "annotations": {
                        "readOnlyHint": t.read_only,
                        "destructiveHint": t.destructive,
                    },
                })).collect::<Vec<_>>()
            }),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                // **Not for a tool served to programs** (#1053): an unlisted
                // tool (`mail_json`) answers the `mxr` shim, whose programs
                // parse its JSON. The #545 note is for a model, and appended
                // to a third identical answer it broke the parse: j3's
                // newsletter job did nothing. Its calls don't count towards a
                // model's run either.
                let served = session.registry.unlisted_names().contains(&name);
                // **Not run once the turn has withheld it** (#1217): refused
                // again and again, it is answered with why, as an error, as a
                // routed turn's is. A CLI's list of tools can't be changed
                // mid-turn, so it is answered rather than taken off the list.
                let withheld = if served {
                    None
                } else {
                    session
                        .repeats
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .withheld(name)
                };
                if let Some(why) = withheld {
                    json!({"content": [{"type": "text", "text": why}], "isError": true})
                } else {
                    let ctx = (session.ctx)();
                    _reply = ctx.move_reply(name, &args);
                    let (outcome, code) = session.registry.call_coded(&ctx, name, &args);
                    (session.observe)(name, &args, &outcome);
                    let text = if served {
                        outcome.text().to_string()
                    } else {
                        let (said, newly) = {
                            let mut r = session.repeats.lock().unwrap_or_else(|e| e.into_inner());
                            let said = r.after(
                                name,
                                &args.to_string(),
                                vilago_tools::told(&outcome, code),
                            );
                            (said, r.newly_withheld())
                        };
                        // **Recorded when it withheld one** (#1227's review,
                        // m5): the harness's log and the timeline, as every
                        // outcome is.
                        for w in newly {
                            (session.observe)(
                                &w.tool,
                                &serde_json::Value::Null,
                                &vilago_tools::Outcome::Refused {
                                    reason: w.describe(),
                                },
                            );
                        }
                        said
                    };
                    // **Near a work turn's ceiling** (#1821): see `near`.
                    let text = match &session.near {
                        Some(near) if !served => near.after(text),
                        _ => text,
                    };
                    json!({
                        "content": [{"type": "text", "text": text}],
                        // A refused or failed call must read as an error to the
                        // model, or it will believe it succeeded and say so.
                        "isError": !outcome.is_ok(),
                    })
                }
            }
            "ping" => json!({}),
            _ => json!({}),
        };
        writeln!(
            out,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "result": result})
        )?;
        out.flush()?;
    }
    Ok(())
}

/// The `--mcp-config` a spawned agent is given. `bridge_bin` relays the agent's
/// stdio to whichever socket `pointer` names, because Claude Code's stdio
/// transport spawns a command and cannot dial a unix socket itself.
///
/// **A pointer rather than the socket, since #233.** The CLI reads this file
/// once, at startup, and spawns the bridge then -- so a bridge given a socket
/// path is pinned to the turn that spawned it. That was invisible while every
/// turn spawned a fresh CLI. Now that a process is held across turns, a pinned
/// bridge means every tool call from turn 2 onward dials a socket whose server
/// ended with turn 1: an agent with no tools, and nothing naming the cause.
pub fn mcp_config(bridge_bin: &Path, pointer: &Path) -> Value {
    json!({
        "mcpServers": {
            "vilago": {
                "type": "stdio",
                "command": bridge_bin.to_string_lossy(),
                "args": bridge_argv(pointer),
            }
        }
    })
}

/// **The argv that starts the bridge, in one place.**
///
/// Two spawned runtimes now name it and they take it in different shapes:
/// Claude Code reads [`mcp_config`]'s JSON, and codex takes `-c
/// mcp_servers.vilago.args=[…]` on the command line. Written out twice they
/// agreed by inspection, and the cost of that is drift with no compile error
/// and no failing test: a flag added here would leave every codex agent
/// starting the old argv, whose symptom is an agent with no tools rather than
/// anything naming the cause.
pub fn bridge_argv(pointer: &Path) -> Vec<String> {
    vec!["bridge".to_string(), pointer.to_string_lossy().into_owned()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use vilago_tools::ToolCtx;

    fn rpc(s: &mut UnixStream, body: Value) -> Value {
        writeln!(s, "{body}").unwrap();
        s.flush().unwrap();
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while s.read_exact(&mut byte).is_ok() {
            if byte[0] == b'\n' {
                break;
            }
            buf.push(byte[0]);
        }
        serde_json::from_slice(&buf).unwrap()
    }

    fn start(requester: vilago_tools::Requester) -> (PathBuf, UnixStream) {
        let (sock, s, _, _) = start_stoppable(requester);
        (sock, s)
    }

    /// [`start`], with the server's `Stop` and its scratch root.
    fn start_stoppable(requester: vilago_tools::Requester) -> (PathBuf, UnixStream, Stop, PathBuf) {
        let root = vilago_core::test_support::scratch("vilagomcp");
        std::fs::create_dir_all(&root).unwrap();
        let sock = root.join("i.sock");
        let srv = Server::bind(&sock).unwrap();
        let r2 = root.clone();
        let session = Arc::new(Session {
            registry: Registry::standard(),
            ctx: Box::new(move || ToolCtx::for_test(&r2, "j2", "room1", requester.clone())),
            observe: Box::new(|_, _, _| {}),
            repeats: Default::default(),
            near: None,
        });
        let stop = Stop::default();
        let endpoint = srv.endpoint();
        let s2 = stop.clone();
        std::thread::spawn(move || srv.serve(session, s2));
        // Bind happened before the thread started, so connecting is safe.
        let mut s = UnixStream::connect(&sock).unwrap();
        writeln!(s, "{}", endpoint.secret).unwrap();
        (sock, s, stop, root)
    }

    /// A server with no tools a test can call, and its endpoint.
    fn a_bare_server(tag: &str) -> (Endpoint, Stop) {
        let root = vilago_core::test_support::scratch(tag);
        let srv = Server::bind(root.join("s.sock")).unwrap();
        let endpoint = srv.endpoint();
        let session = Arc::new(Session {
            registry: Registry::standard(),
            ctx: Box::new(|| panic!("tools/list builds no context")),
            observe: Box::new(|_, _, _| {}),
            repeats: Default::default(),
            near: None,
        });
        let stop = Stop::default();
        let s2 = stop.clone();
        std::thread::spawn(move || srv.serve(session, s2));
        (endpoint, stop)
    }

    /// What one `tools/list` on a connection that first sends `opening`
    /// gets back: the reply line, or nothing.
    fn listed_after(endpoint: &Endpoint, opening: Option<&str>) -> String {
        let mut s = UnixStream::connect(&endpoint.path).unwrap();
        if let Some(o) = opening {
            writeln!(s, "{o}").unwrap();
        }
        writeln!(
            s,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
        )
        .unwrap();
        s.shutdown(std::net::Shutdown::Write).unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }

    /// **Only a connection that opens with the turn's secret is served**
    /// (#375): no secret, or another one, and the request is never read.
    #[test]
    fn a_connection_without_the_turns_secret_is_not_served() {
        let (endpoint, stop) = a_bare_server("mcp-secret");
        let _stop = StopOnDrop(stop);
        assert!(listed_after(&endpoint, Some(&endpoint.secret)).contains("\"result\""));
        assert_eq!(listed_after(&endpoint, None), "", "served with no secret");
        let other = "0".repeat(endpoint.secret.len());
        assert_eq!(
            listed_after(&endpoint, Some(&other)),
            "",
            "served with another secret"
        );
        assert_eq!(
            listed_after(&endpoint, Some("")),
            "",
            "served with an empty line"
        );
    }

    /// A connection to `endpoint` whose reads and writes give up after ten
    /// seconds, so a server that never closes fails the test instead of
    /// hanging it.
    fn a_bounded_connection(endpoint: &Endpoint) -> UnixStream {
        let s = UnixStream::connect(&endpoint.path).unwrap();
        let ten = Some(std::time::Duration::from_secs(10));
        s.set_read_timeout(ten).unwrap();
        s.set_write_timeout(ten).unwrap();
        s
    }

    /// **A first line is read only as far as a secret could reach** (#375):
    /// another agent below ABI 9 can connect, and a first line with no end
    /// would be held in memory until the harness ran out. The server stops
    /// reading after `FIRST_LINE_MAX` bytes and closes, so writing 4 MiB --
    /// more than a unix socket buffers -- fails part way.
    #[test]
    fn a_first_line_longer_than_a_secret_is_not_read() {
        let (endpoint, stop) = a_bare_server("mcp-secret-long");
        let _stop = StopOnDrop(stop);
        let mut s = a_bounded_connection(&endpoint);
        let wrote = s.write_all(&vec![b'a'; 4 << 20]);
        assert!(
            wrote.is_err(),
            "the server read 4 MiB of a first line with no newline"
        );
    }

    /// **A connection that sends nothing is closed after `SECRET_WAIT`**,
    /// rather than holding its server thread for ever.
    #[test]
    fn a_connection_that_sends_nothing_is_closed() {
        let (endpoint, stop) = a_bare_server("mcp-secret-silent");
        let _stop = StopOnDrop(stop);
        let mut s = a_bounded_connection(&endpoint);
        let t = std::time::Instant::now();
        let mut out = String::new();
        let read = s.read_to_string(&mut out);
        assert!(
            read.is_ok() && out.is_empty(),
            "the server did not close a silent connection: {read:?} after {:?}",
            t.elapsed()
        );
        assert!(
            t.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            t.elapsed()
        );
    }

    /// **A request is bounded too**, after the secret: the turn's own agent
    /// can read its pointer, so it can send the secret and then a line with no
    /// end.
    #[test]
    fn a_request_longer_than_the_bound_ends_the_connection() {
        let (endpoint, stop) = a_bare_server("mcp-secret-request");
        let _stop = StopOnDrop(stop);
        let mut s = a_bounded_connection(&endpoint);
        writeln!(s, "{}", endpoint.secret).unwrap();
        let wrote = s.write_all(&vec![b'a'; (REQUEST_MAX + (4 << 20)) as usize]);
        assert!(
            wrote.is_err(),
            "the server read past REQUEST_MAX of one request"
        );
    }

    /// **The deadline is for the whole first line, not for each read**: a
    /// client sending one byte every 200 ms, well inside `SECRET_WAIT` each,
    /// is closed once `SECRET_WAIT` has passed. 40 bytes stay under
    /// `FIRST_LINE_MAX`, so only the deadline can close it.
    #[test]
    fn a_first_line_sent_a_byte_at_a_time_is_closed_at_the_deadline() {
        let (endpoint, stop) = a_bare_server("mcp-secret-drip");
        let _stop = StopOnDrop(stop);
        let mut s = a_bounded_connection(&endpoint);
        let t = std::time::Instant::now();
        let mut closed_at = None;
        for _ in 0..40 {
            if s.write_all(b"a").is_err() {
                closed_at = Some(t.elapsed());
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        assert!(
            closed_at.is_some_and(|at| at < SECRET_WAIT * 3),
            "a byte-drip first line was still being read after {:?}: {closed_at:?}",
            t.elapsed()
        );
    }

    /// **The deadline is for the secret only**: a client that has sent it may
    /// pause longer than `SECRET_WAIT` before its request and is still
    /// answered.
    #[test]
    fn a_client_past_the_secret_may_pause() {
        let (endpoint, stop) = a_bare_server("mcp-secret-pause");
        let _stop = StopOnDrop(stop);
        let mut s = a_bounded_connection(&endpoint);
        writeln!(s, "{}", endpoint.secret).unwrap();
        std::thread::sleep(SECRET_WAIT + std::time::Duration::from_millis(500));
        writeln!(
            s,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
        )
        .unwrap();
        s.shutdown(std::net::Shutdown::Write).unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        assert!(out.contains("\"result\""), "{out}");
    }

    #[test]
    fn a_pointer_carries_the_socket_and_the_secret() {
        let (a, stop) = a_bare_server("mcp-secret-pointer");
        let _stop = StopOnDrop(stop);
        let (b, stop) = a_bare_server("mcp-secret-pointer-b");
        let _stop2 = StopOnDrop(stop);
        assert_eq!(a.secret.len(), 32);
        assert_ne!(a.secret, b.secret, "two servers, one secret");
        assert_eq!(Endpoint::from_pointer(&a.pointer_text()), Some(a.clone()));
        assert_eq!(
            Endpoint::from_pointer(&format!("{}\n", a.path.display())),
            None
        );
    }

    #[test]
    fn tools_list_offers_the_registry() {
        let (_p, mut s) = start(vilago_tools::Requester::Owner);
        let r = rpc(
            &mut s,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        );
        let names: Vec<String> = r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        assert!(names.contains(&"remember".to_string()), "{names:?}");
        assert!(names.contains(&"recall".to_string()), "{names:?}");
    }

    /// **`tools/list` says which tools only read and which may destroy**
    /// (#918): MCP's `readOnlyHint` and `destructiveHint`, on every tool, from
    /// the registry's own declaration.
    #[test]
    fn tools_list_says_which_tools_only_read_and_which_may_destroy() {
        let (_p, mut s) = start(vilago_tools::Requester::Owner);
        let r = rpc(
            &mut s,
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        );
        let listed = r["result"]["tools"].as_array().unwrap();
        let registry = Registry::standard();
        assert_eq!(listed.len(), registry.tools().len());
        for (l, t) in listed.iter().zip(registry.tools()) {
            assert_eq!(l["name"], t.name);
            assert_eq!(
                l["annotations"],
                json!({"readOnlyHint": t.read_only, "destructiveHint": t.destructive}),
                "{}",
                t.name
            );
        }
        let hint = |name: &str, which: &str| {
            listed.iter().find(|l| l["name"] == name).unwrap()["annotations"][which].clone()
        };
        assert_eq!(hint("recall", "readOnlyHint"), json!(true));
        assert_eq!(hint("write_file", "destructiveHint"), json!(true));
        assert_eq!(hint("send_file", "readOnlyHint"), json!(false));
        assert_eq!(hint("send_file", "destructiveHint"), json!(false));
    }

    /// **`tools/list` leaves out what the registry withholds** (#2191): a CLI
    /// started for a turn nobody is in is not shown what needs its person
    /// present, and builds no context to be told so.
    #[test]
    fn tools_list_leaves_out_what_the_registry_withholds() {
        let root = vilago_core::test_support::scratch("mcp-withheld");
        let srv = Server::bind(root.join("s.sock")).unwrap();
        let endpoint = srv.endpoint();
        let session = Arc::new(Session {
            registry: Registry::standard().withholding_in_person_tools(),
            ctx: Box::new(|| panic!("tools/list builds no context")),
            observe: Box::new(|_, _, _| {}),
            repeats: Default::default(),
            near: None,
        });
        let stop = Stop::default();
        let s2 = stop.clone();
        std::thread::spawn(move || srv.serve(session, s2));
        let _stop = StopOnDrop(stop);
        let reply = listed_after(&endpoint, Some(&endpoint.secret));
        let v: Value = serde_json::from_str(reply.lines().next().unwrap()).unwrap();
        let names: Vec<&str> = v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for gone in ["remember", "forget", "schedule_job", "delete_schedule"] {
            assert!(!names.contains(&gone), "{gone} is listed: {names:?}");
        }
        assert!(names.contains(&"recall"), "{names:?}");
        assert_eq!(
            names,
            Registry::standard()
                .withholding_in_person_tools()
                .offered_names()
        );
    }

    /// **A work turn near its ceiling is told, once, on its next result, to
    /// note its progress** (#1821): a spawned CLI's calls to the harness's
    /// tools come here. Its arguments reach the observer too.
    #[test]
    fn a_work_turn_near_its_ceiling_is_told_once_to_note_its_progress() {
        let root = vilago_core::test_support::scratch("vilagomcp-near");
        std::fs::create_dir_all(&root).unwrap();
        let sock = root.join("i.sock");
        let srv = Server::bind(&sock).unwrap();
        let args = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let (r2, args2) = (root.clone(), args.clone());
        let now = std::time::Instant::now();
        let session = Arc::new(Session {
            registry: Registry::standard(),
            ctx: Box::new(move || {
                ToolCtx::for_test(&r2, "j2", "room1", vilago_tools::Requester::Owner)
            }),
            observe: Box::new(move |_, a, _| args2.lock().unwrap().push(a.clone())),
            repeats: Default::default(),
            near: Some(vilago_core::runtime::NearTheEnd::new(
                now - std::time::Duration::from_secs(1),
                now + std::time::Duration::from_secs(300),
            )),
        });
        let stop = Stop::default();
        let endpoint = srv.endpoint();
        let s2 = stop.clone();
        std::thread::spawn(move || srv.serve(session, s2));
        let mut s = UnixStream::connect(&sock).unwrap();
        writeln!(s, "{}", endpoint.secret).unwrap();
        let remember = |id: u32| {
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                   "params":{"name":"remember","arguments":{"text":format!("fact {id}")}}})
        };
        let text = |r: Value| {
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let first = text(rpc(&mut s, remember(1)));
        assert!(
            first.contains("minute(s) left in this turn. Note on the row now"),
            "{first}"
        );
        let second = text(rpc(&mut s, remember(2)));
        assert!(!second.contains("left in this turn"), "once: {second}");
        assert_eq!(
            args.lock().unwrap()[0]["text"],
            json!("fact 1"),
            "the observer sees the arguments"
        );
        stop.stop();
    }

    /// **A tool refused three times running is not run again this turn**
    /// (#1217): the fourth call is answered with why, as an error, and is not
    /// run, as a routed turn's is. Spawned Claude Code and Codex turns both
    /// reach the harness's tools here.
    #[test]
    fn a_tool_refused_three_times_running_is_not_run_again() {
        let root = vilago_core::test_support::scratch("vilagomcp-withheld");
        std::fs::create_dir_all(&root).unwrap();
        let sock = root.join("i.sock");
        let srv = Server::bind(&sock).unwrap();
        // What was observed: each call that ran, and what the turn withheld.
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let (r2, seen2) = (root.clone(), seen.clone());
        let session = Arc::new(Session {
            registry: Registry::standard(),
            ctx: Box::new(move || {
                ToolCtx::for_test(&r2, "j2", "room1", vilago_tools::Requester::Owner)
            }),
            observe: Box::new(move |_, _, o| seen2.lock().unwrap().push(o.text().to_string())),
            repeats: Default::default(),
            near: None,
        });
        let stop = Stop::default();
        let endpoint = srv.endpoint();
        let s2 = stop.clone();
        std::thread::spawn(move || srv.serve(session, s2));
        let mut s = UnixStream::connect(&sock).unwrap();
        writeln!(s, "{}", endpoint.secret).unwrap();
        let take_on = |id: u32, verb: &str| {
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                   "params":{"name":"take_on","arguments":
                       {"title":"x","pointer":"y","verb":verb,"options":["a","b"]}}})
        };
        let mut said = Vec::new();
        for (id, verb) in [(1, "do"), (2, "find_out"), (3, "answer"), (4, "do")] {
            let r = rpc(&mut s, take_on(id, verb));
            assert_eq!(r["result"]["isError"], json!(true), "{r}");
            said.push(
                r["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
        }
        assert!(!said[1].contains("offered again"), "{}", said[1]);
        assert!(
            said[2].contains("isn't offered again this turn"),
            "{}",
            said[2]
        );
        assert!(said[3].contains("take_on was not run"), "{}", said[3]);
        let seen = seen.lock().unwrap().clone();
        let (record, ran): (Vec<&String>, Vec<&String>) = seen
            .iter()
            .partition(|s| s.starts_with("withheld for the rest of the turn"));
        assert_eq!(ran.len(), 3, "the fourth was not run: {seen:?}");
        // And recorded once (#1227's review, m5).
        assert_eq!(record.len(), 1, "{seen:?}");
        assert!(record[0].contains("take_on"), "{}", record[0]);
        stop.stop();
    }

    /// **A connection opened before the turn ended is not served after it**
    /// (#708). A call after the stop is answered as an error and not run, and
    /// the connection is closed. The call before it ran; the one after it is
    /// in no file under the server's root.
    #[test]
    fn a_call_on_an_open_connection_after_the_stop_is_not_run() {
        let (_p, mut s, stop, root) = start_stoppable(vilago_tools::Requester::Owner);
        let remember = |id: u32, text: &str| {
            json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                   "params":{"name":"remember","arguments":{"text":text}}})
        };
        let before = rpc(&mut s, remember(1, "said before the stop"));
        assert_eq!(before["result"]["isError"], json!(false), "{before}");
        stop.stop();
        let after = rpc(&mut s, remember(2, "said after the stop"));
        assert_eq!(after["result"]["isError"], json!(true), "{after}");
        assert!(
            after["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("has ended"),
            "{after}"
        );
        let mut rest = String::new();
        let _ = s.read_to_string(&mut rest);
        assert!(rest.is_empty(), "the connection was closed: {rest:?}");
        let mut written = String::new();
        let mut dirs = vec![root.clone()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.is_file() {
                    written.push_str(&String::from_utf8_lossy(&std::fs::read(&p).unwrap()));
                }
            }
        }
        assert!(
            written.contains("said before the stop"),
            "the premise: a call is written"
        );
        assert!(
            !written.contains("said after the stop"),
            "a call after the stop ran"
        );
    }

    #[test]
    fn a_call_reaches_the_handler_and_round_trips() {
        let (_p, mut s) = start(vilago_tools::Requester::Owner);
        let r = rpc(
            &mut s,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
                   "params":{"name":"remember","arguments":{"text":"the budget is 40k"}}}),
        );
        assert_eq!(r["result"]["isError"], json!(false));
        let r = rpc(
            &mut s,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
                   "params":{"name":"recall","arguments":{"query":"budget"}}}),
        );
        assert!(r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("40k"));
    }

    /// **A third identical call with the same result is told so over MCP**
    /// (#589), in the words a routed turn is told (#545). The first two are
    /// answered plainly; a different call in between resets the run.
    #[test]
    fn a_third_identical_call_is_told_so_over_mcp() {
        let (_p, mut s) = start(vilago_tools::Requester::Owner);
        let recall = |s: &mut std::os::unix::net::UnixStream, id: u32| {
            rpc(
                s,
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                       "params":{"name":"recall","arguments":{"query":"nothing here"}}}),
            )["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let first = recall(&mut s, 1);
        assert_eq!(recall(&mut s, 2), first);
        assert_eq!(
            recall(&mut s, 3),
            format!(
                "{first}\n\n[this is the third identical call with the same result; it will \
                 not change by asking again]"
            )
        );
    }

    #[test]
    fn the_transport_does_not_get_to_bypass_the_authority_check() {
        // The whole point of the split: MCP carries no policy, so a call
        // arriving over it is refused exactly as one arriving in-process is.
        let (_p, mut s) = start(vilago_tools::Requester::Other {
            address: "bob@x".into(),
            party: None,
        });
        let r = rpc(
            &mut s,
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call",
                   "params":{"name":"remember","arguments":{"text":"x"}}}),
        );
        assert_eq!(
            r["result"]["isError"],
            json!(true),
            "a refusal must read as an error"
        );
        assert!(r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("bob@x"));
    }

    #[test]
    fn a_notification_gets_no_response() {
        // `notifications/initialized` has no id. Answering it desynchronises a
        // strict client, and the failure would look like a hung tool call.
        let (_p, mut s) = start(vilago_tools::Requester::Owner);
        writeln!(
            s,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        s.flush().unwrap();
        // The next request must still line up with its own id.
        let r = rpc(&mut s, json!({"jsonrpc":"2.0","id":9,"method":"ping"}));
        assert_eq!(r["id"], json!(9));
    }

    #[test]
    fn binding_replaces_a_stale_socket_file() {
        let root = vilago_core::test_support::scratch_root()
            .join(format!("vilagomcp-stale-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let sock = root.join("s.sock");
        let first = Server::bind(&sock).unwrap();
        drop(first);
        std::fs::write(&sock, b"not a socket").unwrap();
        assert!(
            Server::bind(&sock).is_ok(),
            "a leftover file must not wedge a restart"
        );
    }

    #[test]
    fn the_mcp_config_names_the_bridge_and_the_pointer() {
        // The POINTER, not a socket: the CLI reads this file once and spawns
        // the bridge then, so a socket path here pins the bridge to one turn.
        let c = mcp_config(
            Path::new("/usr/local/bin/vilago"),
            Path::new("/run/vilago/a.current"),
        );
        assert_eq!(
            c["mcpServers"]["vilago"]["command"],
            json!("/usr/local/bin/vilago")
        );
        assert_eq!(
            c["mcpServers"]["vilago"]["args"],
            json!(["bridge", "/run/vilago/a.current"])
        );
    }
}
