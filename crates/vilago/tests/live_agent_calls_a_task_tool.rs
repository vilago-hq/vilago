//! Does a REAL agent, through the real transport, actually reach the task store?
//!
//! Every other test proves a layer. This proves the path: a `claude` process
//! spawns the `vilago bridge` relay, the relay dials the MCP socket, the server
//! calls `Registry::call`, and a row lands in the task store. The defect this
//! exists for is n-way's: a tool that works, is unit tested, and is invisible
//! to every agent — where a unit test of the handler proves the handler, not
//! its reachability. That is exactly how 818 lines of task store came to be
//! reached zero times.
//!
//! Gated on `VILAGO_LIVE_AGENT=1`: it spends model tokens and needs the binary.
//! It is not part of the gate, and it must never be made to skip silently
//! without saying why.
//!
//! **Know what this is and is not sensitive to**, because the first mutation
//! aimed at it proved the wrong thing. RENAMING the tool to
//! `assign_task_RENAMED` left it GREEN: the model reads the tool list and
//! simply called the similarly named one, despite the prompt naming
//! `assign_task`. So this asserts *a tool wrote the right row*, not *this
//! tool is named that*.
//!
//! The mutation that does bite is making the tool advertised but unreachable
//! (`Registry::call` filtering it out) — the n-way failure mode exactly.
//! MEASURED: four `no such tool: assign_task` retries and no row, red at
//! "expected exactly one task row, got []". Use that one when checking this
//! test still works.
use std::path::PathBuf;
use std::process::Command;

#[test]
#[ignore = "live: needs VILAGO_LIVE_AGENT=1 and VILAGO_AGENT_BIN (spends model tokens)"]
fn a_real_agent_can_assign_a_task_through_mcp() {
    assert_eq!(
        std::env::var("VILAGO_LIVE_AGENT").ok().as_deref(),
        Some("1"),
        "this live test spends model tokens: set VILAGO_LIVE_AGENT=1 to run it"
    );
    let agent_bin = std::env::var("VILAGO_AGENT_BIN")
        .expect("VILAGO_AGENT_BIN must name the real claude binary");
    let vilago_bin = PathBuf::from(env!("CARGO_BIN_EXE_vilago"));

    let root = vilago_core::test_support::scratch_root()
        .join(format!("vilago-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    // Yuki's j2, in `room1`, with Yuki, j1 and j2 registered.
    let conv = vilago_core::ConvId("room1".into());

    let sock = root.join("scout.sock");
    let srv = vilago_mcp::Server::bind(&sock).unwrap();
    let r2 = root.clone();
    let session = std::sync::Arc::new(vilago_mcp::Session {
        registry: vilago_tools::Registry::standard(),
        ctx: Box::new(move || {
            vilago_tools::ToolCtx::for_test(&r2, "j2", "room1", vilago_tools::Requester::Owner)
        }),
        observe: Box::new(|name, _, outcome| eprintln!("  [tool] {name} -> {outcome:?}")),
        repeats: Default::default(),
        near: None,
    });
    let stop = vilago_mcp::Stop::default();
    let _end = vilago_mcp::StopOnDrop(stop.clone());
    std::thread::spawn(move || srv.serve(session, stop));

    let cfg = root.join("mcp.json");
    std::fs::write(
        &cfg,
        serde_json::to_vec_pretty(&vilago_mcp::mcp_config(&vilago_bin, &sock)).unwrap(),
    )
    .unwrap();

    let out = Command::new(&agent_bin)
        .arg("-p")
        .arg(
            "Use your assign_task tool to give pa a task: verb 'review', pointer '#42', \
             note 'the landlock grant'. Then reply with just the word DONE.",
        )
        .arg("--permission-mode")
        .arg("bypassPermissions")
        .arg("--strict-mcp-config")
        .arg("--mcp-config")
        .arg(&cfg)
        .arg("--model")
        .arg(std::env::var("VILAGO_MODEL").unwrap_or_else(|_| "claude-sonnet-5".into()))
        .current_dir(&root)
        .output()
        .expect("spawn the agent");
    eprintln!("agent said: {}", String::from_utf8_lossy(&out.stdout));
    eprintln!("agent stderr: {}", String::from_utf8_lossy(&out.stderr));

    // The assertion is the STORE, not the agent's words: an agent that says it
    // filed a task and did not is the exact failure being tested for.
    let tasks = vilago_core::Tasks::open(&root).unwrap();
    let rows = tasks.rows().unwrap();
    assert_eq!(rows.len(), 1, "expected exactly one task row, got {rows:?}");
    let r = &rows[0];
    assert_eq!(r.pointer.0, "#42", "{r:?}");
    assert_eq!(r.verb, vilago_core::Verb::Review, "{r:?}");
    assert_eq!(
        r.addressee,
        vilago_core::Party::Agent {
            instance: vilago_core::InstanceKey::new("yuki", "j1")
        },
        "the addressee must be resolved from the registry: {r:?}"
    );

    // And the room's own timeline must carry the reference, so reading the
    // room is complete rather than leaving a hole where the work is.
    let tl = vilago_core::Timeline::open(&root, &conv).unwrap();
    assert!(
        tl.read_all()
            .unwrap()
            .iter()
            .any(|e| matches!(&e.kind, vilago_core::EventKind::Task { .. })),
        "the room timeline must carry the task entry"
    );
    let _ = std::fs::remove_dir_all(&root);
}
