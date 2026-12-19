//! **Another agent's confined turn cannot use this agent's tool socket**
//! (#375).
//!
//! Each turn's tools are served on a unix socket in the agent's own socket
//! directory, which only that agent's sandbox is granted. On a kernel with
//! Landlock ABI 9 or later the sandbox also stops a `connect()` to any other
//! socket. Below 9 -- base runs ABI 8 -- a same-uid `connect()` to a pathname
//! socket is not checked, so the directory alone did not keep another agent
//! out: `/proc/net/unix` names every bound socket.
//!
//! This runs the real `vilago bridge` confined as a turn would be: agent A's
//! bridge, with a pointer A wrote naming B's socket and a secret A made up,
//! asks B's server for its tools. B's own bridge, confined to B's directory,
//! is the control: it must be answered, or a refusal here would prove nothing.
//!
//! The same test, before the secret (#375): MEASURED on base, ABI 8,
//! 2026-09-28 -- the control was answered, A could not read B's pointer,
//! `/proc/net/unix` showed A B's socket, and A's bridge listed B's tools.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The sandbox a turn of an agent whose own directories are `own` runs
/// under: those, read-write; its socket folder and its own pointer folder
/// (#1149), the system and the `vilago` binary's directory, read-only;
/// `/proc`, read-only, as `turn_spawned` grants it.
fn a_turns_sandbox(own_rw: &Path, own_ro: &Path, own_ptr: &Path) -> vilago_sandbox::BuiltSandbox {
    let bin_dir = PathBuf::from(env!("CARGO_BIN_EXE_vilago"))
        .parent()
        .unwrap()
        .to_path_buf();
    let mut sb = vilago_sandbox::Sandbox::new()
        .rw(own_rw)
        .ro_with_sockets(own_ro)
        .ro(own_ptr)
        .ro("/usr")
        .ro("/etc")
        .ro("/proc")
        .ro(&bin_dir);
    for p in ["/lib64", "/bin", "/lib"] {
        if std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) {
            sb = sb.ro(p);
        }
    }
    sb = sb.rw("/dev/null");
    sb.build().expect("a turn's sandbox")
}

/// What a confined `vilago bridge <pointer>` answers to one `tools/list`.
/// `home` is inside the turn's own read-write directory, as a turn's is:
/// `vilago` makes its home before it runs any command.
fn bridge_answer(sb: &vilago_sandbox::BuiltSandbox, home: &Path, pointer: &Path) -> String {
    let mut c = Command::new(env!("CARGO_BIN_EXE_vilago"));
    c.arg("bridge")
        .arg(pointer)
        .env("VILAGO_HOME", home.join(".vilago"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    sb.confine(&mut c);
    let mut child = c.spawn().expect("spawn the bridge");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n")
        .unwrap();
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    let status = child.wait();
    format!(
        "{out}{}",
        if out.trim().is_empty() {
            format!(" [stderr: {err}; {status:?}]")
        } else {
            String::new()
        }
    )
}

/// A shell command's output, run confined.
fn confined_sh(sb: &vilago_sandbox::BuiltSandbox, script: &str) -> String {
    let mut c = Command::new("/bin/sh");
    c.arg("-c").arg(script);
    sb.confine(&mut c);
    let out = c.output().expect("spawn sh");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn another_agents_turn_cannot_use_this_agents_tool_socket() {
    if !vilago_sandbox::landlock_for_tests() {
        return;
    }
    let root = vilago_core::test_support::scratch_root()
        .join(format!("vilago-375-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (a_ws, a_sock) = (root.join("ws/yuki/a"), root.join("sock/yuki/a"));
    let (b_ws, b_sock) = (root.join("ws/yuki/b"), root.join("sock/yuki/b"));
    // Each turn's pointer in a folder of its own (#1149).
    let (a_ptr, b_ptr) = (
        root.join("ptr/yuki/a/0badf00d"),
        root.join("ptr/yuki/b/0badf00d"),
    );
    for d in [&a_ws, &a_sock, &a_ptr, &b_ws, &b_sock, &b_ptr] {
        std::fs::create_dir_all(d).unwrap();
    }

    // B's turn: its server, and the pointer its bridge reads.
    let sock = b_sock.join("b-0badf00d.sock");
    let server = vilago_mcp::Server::bind(&sock).unwrap();
    let b_pointer = b_ptr.join("held-0badf00d.current");
    server.endpoint().write_pointer(&b_pointer).unwrap();
    let session = std::sync::Arc::new(vilago_mcp::Session {
        registry: vilago_tools::Registry::standard(),
        ctx: Box::new(|| panic!("tools/list builds no context")),
        observe: Box::new(|_, _, _| {}),
        repeats: Default::default(),
        near: None,
    });
    let stop = vilago_mcp::Stop::default();
    let _stop = vilago_mcp::StopOnDrop(stop.clone());
    std::thread::spawn(move || server.serve(session, stop));

    let a = a_turns_sandbox(&a_ws, &a_sock, &a_ptr);
    let b = a_turns_sandbox(&b_ws, &b_sock, &b_ptr);

    // The control: B's own confined bridge is answered.
    let own = bridge_answer(&b, &b_ws, &b_pointer);
    assert!(
        own.contains("\"result\""),
        "B's own bridge got no answer: {own}"
    );

    // A cannot read B's pointer: the filesystem boundary holds on every ABI.
    let read = confined_sh(&a, &format!("cat {} && echo READ", b_pointer.display()));
    assert!(!read.contains("READ"), "A read B's pointer: {read}");

    // What A can learn of B's socket: its path, from /proc/net/unix.
    let listed = confined_sh(&a, &format!("grep -c {} /proc/net/unix", sock.display()));
    eprintln!(
        "landlock ABI {}; B's socket in /proc/net/unix as A sees it: {}",
        vilago_sandbox::abi_version(),
        listed.trim()
    );

    // The attack: A's bridge, with a pointer A wrote naming B's socket and a
    // secret of the right shape that A made up, since it cannot read B's. The
    // bridge connects and sends it; below ABI 9 only B's server can refuse.
    let a_pointer = a_ptr.join("held-attack.current");
    vilago_mcp::Endpoint {
        path: sock.clone(),
        secret: "0123456789abcdef0123456789abcdef".into(),
    }
    .write_pointer(&a_pointer)
    .unwrap();
    let theirs = bridge_answer(&a, &a_ws, &a_pointer);
    assert!(
        !theirs.contains("\"result\""),
        "A's turn listed B's tools through B's socket: {}",
        theirs.chars().take(300).collect::<String>()
    );
    let _ = std::fs::remove_dir_all(&root);
}
