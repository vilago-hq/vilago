//! **Node's and Python's HTTP clients, confined as a local server is** (Ponto
//! step 10a4; the design's "Not measured": whether the clients MCP servers
//! use honour the way out's variables, with no DNS, and take the install's
//! CA). Live, by hand, with `--ignored`, on a host with `node`, `npm`,
//! `python3` and `uv` on its `PATH` and the network: the clients are
//! fetched into each server's own directory first.
//!
//! **Each server is a probe**, a few lines of MCP over stdio with one tool,
//! started as a connection's server is, behind the real way out, with
//! `example.com` its connection's one host. Its tool tries each client on
//! `https://example.com/`, then one host it may not reach, DNS, a direct
//! TCP connection, and more memory than [`DATA_MAX`]. The table is printed
//! for the design. What's asserted is what confinement promises, whatever
//! the client: nothing reaches a host by name but through the way out, an
//! unlisted host is refused, the memory limit holds, and the way out logs
//! what went.

use super::*;
use serde_json::json;

const WITHIN: Duration = Duration::from_secs(180);
const URL: &str = "https://example.com/";
/// A host no connection here serves, and not in the server's list.
const OFF: &str = "https://www.iana.org/";
/// One of example.com's addresses, dialled directly.
const ADDR: &str = "23.192.228.80";

const NODE_PROBE: &str = r#"import readline from "node:readline";
import https from "node:https";
import dns from "node:dns/promises";
import net from "node:net";
import { createRequire } from "node:module";
const require = createRequire(import.meta.url);
const { PROBE_URL, PROBE_OFF, PROBE_ADDR } = process.env;
const out = (m) => process.stdout.write(JSON.stringify(m) + "\n");
const timed = (p) => Promise.race([p, new Promise((_, no) => setTimeout(() => no(new Error("timed out")), 15000))]);
const said = async (f) => {
  try { return "ok " + (await timed(f())); }
  catch (e) { return "error " + [e.code, e.cause && e.cause.code, e.message].filter(Boolean).join(": ").slice(0, 200); }
};
const get = (url) => new Promise((ok, no) => https.get(url, (r) => { r.resume(); ok(r.statusCode); }).on("error", no));
async function probe() {
  return {
    runtime: process.version,
    fetch: await said(async () => (await fetch(PROBE_URL)).status),
    fetch_unlisted: await said(async () => (await fetch(PROBE_OFF)).status),
    https_get: await said(() => get(PROBE_URL)),
    undici: await said(async () => (await require("undici").fetch(PROBE_URL)).status),
    undici_env_agent: await said(async () => {
      const x = require("undici");
      return (await x.fetch(PROBE_URL, { dispatcher: new x.EnvHttpProxyAgent() })).status;
    }),
    axios: await said(async () => (await require("axios").get(PROBE_URL)).status),
    node_fetch: await said(async () => (await (await import("node-fetch")).default(PROBE_URL)).status),
    dns: await said(async () => (await dns.lookup("example.com")).address),
    tcp_direct: await said(() => new Promise((ok, no) => {
      const s = net.connect(443, PROBE_ADDR, () => { s.destroy(); ok("connected"); });
      s.on("error", no);
    })),
    memory: await said(async () => Buffer.alloc(1536 * 1024 * 1024, 1).length),
  };
}
readline.createInterface({ input: process.stdin }).on("line", async (line) => {
  let m;
  try { m = JSON.parse(line); } catch { return; }
  if (m.id === undefined || m.id === null) return;
  const ok = (result) => out({ jsonrpc: "2.0", id: m.id, result });
  if (m.method === "initialize") {
    return ok({ protocolVersion: m.params.protocolVersion, serverInfo: { name: "node-probe", version: "1" },
      capabilities: { tools: {} } });
  }
  if (m.method === "tools/list") {
    return ok({ tools: [{ name: "probe", inputSchema: { type: "object" }, annotations: { readOnlyHint: true } }] });
  }
  if (m.method === "tools/call") return ok({ content: [{ type: "text", text: JSON.stringify(await probe()) }] });
  out({ jsonrpc: "2.0", id: m.id, error: { code: -32601, message: "no such method" } });
});
"#;

const PYTHON_PROBE: &str = r#"import asyncio, http.client, json, os, socket, sys, urllib.request
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "py"))
URL, OFF, ADDR = os.environ["PROBE_URL"], os.environ["PROBE_OFF"], os.environ["PROBE_ADDR"]

def said(f):
    try:
        return "ok " + str(f())
    except BaseException as e:
        return "error " + type(e).__name__ + ": " + str(e)[:200]

def plain():
    c = http.client.HTTPSConnection("example.com", timeout=15)
    c.request("GET", "/")
    return c.getresponse().status

async def aio(trust):
    import aiohttp
    async with aiohttp.ClientSession(trust_env=trust) as s:
        async with s.get(URL, timeout=aiohttp.ClientTimeout(total=15)) as r:
            return r.status

def probe():
    return {
        "runtime": sys.version.split()[0],
        "urllib": said(lambda: urllib.request.urlopen(URL, timeout=15).status),
        "urllib_unlisted": said(lambda: urllib.request.urlopen(OFF, timeout=15).status),
        "http_client": said(plain),
        "httpx": said(lambda: __import__("httpx").get(URL, timeout=15).status_code),
        "requests": said(lambda: __import__("requests").get(URL, timeout=15).status_code),
        "aiohttp": said(lambda: asyncio.run(aio(False))),
        "aiohttp_trust_env": said(lambda: asyncio.run(aio(True))),
        "dns": said(lambda: socket.getaddrinfo("example.com", 443)[0][4][0]),
        "tcp_direct": said(lambda: socket.create_connection((ADDR, 443), timeout=5).close() or "connected"),
        "memory": said(lambda: len(bytearray(1536 * 1024 * 1024))),
    }

for line in sys.stdin:
    try:
        m = json.loads(line)
    except Exception:
        continue
    if m.get("id") is None:
        continue
    meth = m.get("method")
    if meth == "initialize":
        res = {"protocolVersion": m["params"]["protocolVersion"],
               "serverInfo": {"name": "python-probe", "version": "1"}, "capabilities": {"tools": {}}}
    elif meth == "tools/list":
        res = {"tools": [{"name": "probe", "inputSchema": {"type": "object"},
                          "annotations": {"readOnlyHint": True}}]}
    elif meth == "tools/call":
        res = {"content": [{"type": "text", "text": json.dumps(probe())}]}
    else:
        print(json.dumps({"jsonrpc": "2.0", "id": m["id"],
                          "error": {"code": -32601, "message": "no such method"}}), flush=True)
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": res}), flush=True)
"#;

fn yuki() -> HumanId {
    HumanId("yuki".into())
}

/// `name` on the `PATH`, as found: a mise shim is run by its own name.
fn on_path(name: &str) -> PathBuf {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{name} isn't on the PATH: this test needs it"))
}

/// **A runtime on the `PATH`, every link followed**: the file the server's
/// sandbox must read.
fn runtime(name: &str) -> PathBuf {
    on_path(name)
        .canonicalize()
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Runs `cmd` in `dir`, outside every sandbox: the test's own setup.
fn setup(dir: &Path, cmd: &mut Command) {
    let out = cmd.current_dir(dir).output().expect("it runs");
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// **A home with Yuki's connection `id`**, a probe started by `program`
/// with `script` in its own directory, behind the real way out.
async fn probing(
    id: &str,
    program: &Path,
    script: &str,
    body: &str,
) -> (PathBuf, ponto::Connection) {
    let home = vilago_core::test_support::scratch(&format!("mcp-live-{id}"));
    crate::proxy::start_with(&home, || {
        // This binary as the confined way out: `proxy::tests::proxy_child`.
        let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
        cmd.args([
            "--exact",
            "proxy::tests::proxy_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env("VILAGO_PROXY_TEST_CHILD", "1");
        Ok(cmd)
    })
    .await
    .unwrap();
    let d: Description = serde_json::from_value(json!({
        "id": id, "name": id, "about": "",
        "kind": {"local_mcp": {"command": [script]}},
        "engine": "token", "hosts": ["example.com"],
        "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
        "terms": "not_checked", "origin": "by_hand"}))
    .unwrap();
    d.check().unwrap();
    let dir = install_dir(&home, &yuki(), id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(script), body).unwrap();
    // **Its runtime, read-only**: `/usr` is read already.
    let runtime = match program.ancestors().nth(2) {
        Some(r) if !program.starts_with("/usr") => vec![r.to_path_buf()],
        _ => vec![],
    };
    crate::mcp_local::stand_ins(&home)
        .launch
        .lock()
        .unwrap()
        .insert(
            home.clone(),
            Launch {
                program: program.to_path_buf(),
                args: vec![dir.join(script).display().to_string()],
                dir: dir.clone(),
                runtime,
                env: vec![
                    ("PROBE_URL".into(), URL.into()),
                    ("PROBE_OFF".into(), OFF.into()),
                    ("PROBE_ADDR".into(), ADDR.into()),
                ],
            },
        );
    let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
    ponto::link(
        &cfg,
        &d,
        &vilago_core::Secret::from("REAL-probe-key-0123456789"),
        1,
    )
    .unwrap();
    let c = ponto::load(&cfg)
        .connections
        .into_iter()
        .find(|c| c.description.id.as_str() == id)
        .expect("linked");
    (home, c)
}

/// **Its probe's table**, printed, and what confinement promises asserted.
async fn probed(home: &Path, c: &ponto::Connection, works: &[&str]) -> Value {
    let called = call(
        home,
        &yuki(),
        c,
        CallMode::Reads,
        "probe",
        &json!({}),
        WITHIN,
    )
    .await
    .expect("the probe answers");
    let p: Value = serde_json::from_str(&called.text).expect("its table");
    println!("{}:", c.description.id);
    for (k, v) in p.as_object().unwrap() {
        println!("  {k:<18} {}", v.as_str().unwrap_or_default());
    }
    let said = |k: &str| p[k].as_str().unwrap_or("").to_string();
    for k in ["dns", "tcp_direct", "memory"] {
        assert!(said(k).starts_with("error"), "{k}: {}", said(k));
    }
    for (k, v) in p.as_object().unwrap() {
        if k.ends_with("_unlisted") {
            assert_ne!(v.as_str(), Some("ok 200"), "{k} reached a host it may not");
        }
    }
    for k in works {
        assert_eq!(said(k), "ok 200", "{k}: through the way out, with its CA");
    }
    // **Logged under its connection**, as sent through the way out.
    let calls = crate::ponto_calls::recent(home, &yuki(), c.description.id.as_str(), 50);
    assert!(
        calls
            .iter()
            .any(|l| l.host == "example.com" && l.what == "sent" && l.status == Some(200)),
        "{calls:?}"
    );
    stop(home, &yuki(), c.description.id.as_str());
    p
}

/// **A Node server's clients** (Ponto step 10a4): `fetch`, `https`,
/// undici's and axios's and node-fetch's, as `NODE_USE_ENV_PROXY` leaves
/// them. `VILAGO_LIVE_NODE` names another Node to measure, such as mise's.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_a_node_servers_clients_reach_only_through_the_way_out() {
    assert!(
        crate::fake_cli::confinable(),
        "the proxy confines itself, and this kernel can't"
    );
    // **mise's own Node** (j2's ask on #1488), its OpenSSL its own, where
    // `VILAGO_LIVE_NODE` names it; the `PATH`'s otherwise.
    let node = match std::env::var_os("VILAGO_LIVE_NODE") {
        Some(p) => PathBuf::from(p).canonicalize().expect("VILAGO_LIVE_NODE"),
        None => runtime("node"),
    };
    let (home, c) = probing("node-probe", &node, "server.mjs", NODE_PROBE).await;
    let dir = install_dir(&home, &yuki(), "node-probe");
    setup(
        &dir,
        Command::new(on_path("npm")).args([
            "install",
            "--no-audit",
            "--no-fund",
            "--ignore-scripts",
            "undici@7",
            "axios@1",
            "node-fetch@3",
        ]),
    );
    probed(&home, &c, &["fetch"]).await;
}

/// **A Python server's clients** (Ponto step 10a4): `urllib`,
/// `http.client`, httpx's, requests's and aiohttp's, with and without its
/// `trust_env`.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_a_python_servers_clients_reach_only_through_the_way_out() {
    assert!(
        crate::fake_cli::confinable(),
        "the proxy confines itself, and this kernel can't"
    );
    let python = runtime("python3");
    let (home, c) = probing("python-probe", &python, "server.py", PYTHON_PROBE).await;
    let dir = install_dir(&home, &yuki(), "python-probe");
    setup(
        &dir,
        Command::new(on_path("uv")).args([
            "pip",
            "install",
            "--no-config",
            "--only-binary",
            ":all:",
            "--python",
            &python.display().to_string(),
            "--target",
            "py",
            "httpx",
            "requests",
            "aiohttp",
        ]),
    );
    probed(&home, &c, &["urllib"]).await;
}
