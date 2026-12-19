//! **Setup's side of SSH connections** (Ponto step 17a, part 3; the
//! design's "Step 17: the SSH broker"): from the person's own seat card, in
//! their one-to-one, as every Setup flow is (#805).
//!
//! - **`ponto.ssh_scan`** asks a server for its host keys, with
//!   `ssh-keyscan` from the harness, and answers `ponto.ssh_keys`: each key
//!   the broker can check, with its fingerprint. What comes back is
//!   whatever answered at that address, so the person compares the
//!   fingerprints with the server's own (`ssh-keygen -lf
//!   /etc/ssh/ssh_host_ed25519_key.pub` there) before they pin one. They
//!   may paste a line from a `known_hosts` they trust instead.
//! - **`ponto.ssh_link`** links a new SSH connection, its servers each with
//!   the host keys the person pinned, and **makes its key**: Ed25519, a
//!   seed from the kernel, which never leaves the harness. Its page then
//!   shows the line for each server's `authorized_keys`, starting
//!   `restrict` (question 14).
//! - **`ponto.ssh_rules`** sets its switch for groups.
//! - **`ponto.ssh_unlink`** forgets it and its key. Nothing upstream can
//!   be revoked: the person takes its line out of each server's
//!   `authorized_keys`, which the answer says.
//!
//! The last three are answered `ponto.result`, and fresh facts follow.
//! **What the device sends is never trusted as is**: every field is
//! checked here, and every host key with the broker's own parser.

use anyhow::{bail, Context as _, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use vilago_core::ponto::{ssh, Id};
use vilago_core::HumanId;

/// **The longest a scan may take**, `ssh-keyscan`'s own timeout within it.
const SCAN_WITHIN: Duration = Duration::from_secs(20);
/// The most of `ssh-keyscan`'s output read.
const SCAN_OUT_MAX: usize = 64 * 1024;

fn cfg(home: &Path, person: &HumanId) -> PathBuf {
    crate::config::Config::capabilities_config_dir(home, &person.0)
}

/// **A host key's fingerprint**, as `ssh-keygen -l` shows it:
/// `SHA256:` and the blob's SHA-256 in base64, unpadded.
pub(crate) fn fingerprint(line: &str) -> Option<String> {
    use base64::Engine as _;
    use sha2::Digest as _;
    let blob = crate::ssh_broker::host_key_blob(line).ok()?;
    Some(format!(
        "SHA256:{}",
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(sha2::Sha256::digest(&blob))
    ))
}

/// **Whether a turn here could use an SSH connection** (j2's D1 on #1470):
/// Landlock ABI 9 or later.
fn usable_at(abi: i64) -> bool {
    abi >= vilago_sandbox::ABI_RESOLVE_UNIX
}

/// **Why no turn here can use an SSH connection, for Setup, or `None`
/// where one can**: the kernel (j2's D1 on #1470), or the network wall
/// (#1521 B18), behind which `ssh_grant` withholds every one.
fn why_not_at(home: &Path, abi: i64) -> Option<String> {
    if !usable_at(abi) {
        return Some(format!(
            "This kernel can't keep one agent from another's broker (it needs Landlock ABI {}), \
             so no agent signs in with it here.",
            vilago_sandbox::ABI_RESOLVE_UNIX
        ));
    }
    crate::egress::walls(home).then(|| {
        let mut s = crate::ssh_grant::WALLED.to_string();
        if let Some(c) = s.get_mut(..1) {
            c.make_ascii_uppercase();
        }
        s + "."
    })
}

/// **The person's SSH connections, for Setup**: each with its servers,
/// their pinned host keys and fingerprints, the line for `authorized_keys`,
/// its switch for groups, whether a turn here can use it -- and why not
/// (`why_not`, #1521 B18) -- and its latest sign-ins. Never its key.
pub(crate) fn facts(home: &Path, person: &HumanId) -> Vec<Value> {
    let why_not = why_not_at(home, vilago_sandbox::abi_version());
    let usable = why_not.is_none();
    ssh::load(&cfg(home, person))
        .0
        .iter()
        .map(|l| {
            let c = &l.connection;
            json!({
                "kind": "ponto_ssh", "id": c.id, "name": c.name, "groups": c.groups,
                "linked_at": l.linked_at, "usable": usable, "why_not": why_not,
                "servers": c.servers.iter().map(|s| json!({
                    "name": s.name, "address": s.address, "port": s.port, "users": s.users,
                    "host_keys": s.host_keys.iter()
                        .map(|k| json!({"line": k, "fingerprint": fingerprint(k)}))
                        .collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "authorized": crate::ssh_grant::authorized_line(&c.id, &l.seed).ok(),
                "calls": crate::ponto_calls::recent(home, person, c.id.as_str(),
                    crate::ponto_calls::SHOWN),
            })
        })
        .collect()
}

/// **`ponto.ssh_scan`, answered**: `ponto.ssh_keys`, with the keys found
/// or what to say.
pub(crate) async fn scan(p: &Value) -> Value {
    let request = p["request"].as_str().unwrap_or("");
    let id = p["id"].as_str().unwrap_or("");
    let address = p["address"].as_str().unwrap_or("");
    let port = p["port"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&n| n > 0);
    let found = match port {
        None => Err(anyhow::anyhow!("that port isn't one")),
        Some(port) => scan_keys(address, port).await,
    };
    match found {
        Ok(keys) => keys_json(request, id, true, "", &keys),
        Err(e) => keys_json(request, id, false, &format!("{e:#}"), &[]),
    }
}

/// The answer to a scan (`ponto.ssh_keys`).
pub(crate) fn keys_json(
    request: &str,
    id: &str,
    ok: bool,
    said: &str,
    keys: &[(String, String)],
) -> Value {
    json!({"v": 1, "kind": "ponto.ssh_keys", "request": request, "id": id, "ok": ok,
        "said": said, "keys": keys.iter()
            .map(|(line, print)| json!({"line": line, "fingerprint": print}))
            .collect::<Vec<_>>()})
}

/// **What answers at `address`:`port`**, each host key the broker can
/// check, once, with its fingerprint.
async fn scan_keys(address: &str, port: u16) -> Result<Vec<(String, String)>> {
    ssh::check_address(address)?;
    let bin = keyscan().context("ssh-keyscan isn't here to ask it")?;
    let mut cmd = std::process::Command::new(&bin);
    cmd.args([
        "-T",
        "10",
        "-p",
        &port.to_string(),
        "-t",
        "ed25519,ecdsa,rsa",
    ])
    .arg(address)
    .env_clear()
    .stdin(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    // **Confined, as khal is** (j2's N1 on #1481): it reads whatever
    // answers at an address the person typed, so a bug in its parser
    // reaches the system's files and the network, and nothing of the
    // harness's.
    // Held until it has run: its rules are applied in the child, from it.
    let sb = confined(&bin)?;
    sb.confine(&mut cmd);
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.kill_on_drop(true);
    let out = tokio::time::timeout(SCAN_WITHIN, cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("{address} didn't answer in time"))?
        .context("ssh-keyscan didn't start")?;
    drop(sb);
    parse_scan(&out.stdout[..out.stdout.len().min(SCAN_OUT_MAX)])
        .with_context(|| format!("nothing at {address} port {port} gave a host key"))
}

/// **Where `ssh-keyscan` is**: the system's, from OpenSSH's client.
fn keyscan() -> Option<PathBuf> {
    [
        "/usr/bin/ssh-keyscan",
        "/bin/ssh-keyscan",
        "/usr/local/bin/ssh-keyscan",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
}

/// **What a scan runs in** (j2's N1 on #1481): `calendar::tool_sandbox`, as
/// khal's and vdirsyncer's, with the network open and nothing granted
/// beyond the system's own files: no `~/.vilago`, no workspace.
fn confined(bin: &Path) -> Result<vilago_sandbox::BuiltSandbox> {
    crate::calendar::tool_sandbox(bin, &[], &[], true)?
        .build()
        .context("confining ssh-keyscan")
}

/// `ssh-keyscan`'s lines, `<host> <type> <base64>`: the keys the broker can
/// check, once each, with their fingerprints. None is an error.
fn parse_scan(out: &[u8]) -> Result<Vec<(String, String)>> {
    let mut keys: Vec<(String, String)> = Vec::new();
    for l in String::from_utf8_lossy(out).lines() {
        if l.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = l.split_whitespace().collect();
        let [_, kind, b64] = f.as_slice() else {
            continue;
        };
        let line = format!("{kind} {b64}");
        if ssh::check_host_key(&line).is_err() {
            continue;
        }
        let Some(print) = fingerprint(&line) else {
            continue;
        };
        if !keys.iter().any(|(k, _)| *k == line) {
            keys.push((line, print));
        }
    }
    if keys.is_empty() {
        bail!("no host key the broker can check");
    }
    Ok(keys)
}

/// **`ponto.ssh_link`**: a new SSH connection, its key made, or why not.
pub(crate) fn link(home: &Path, person: &HumanId, p: &Value) -> (bool, String) {
    match link_at(home, person, p, vilago_sandbox::abi_version()) {
        Ok(()) => (true, String::new()),
        Err(e) => (false, format!("{e:#}")),
    }
}

fn link_at(home: &Path, person: &HumanId, p: &Value, abi: i64) -> Result<()> {
    if !usable_at(abi) {
        bail!(
            "an SSH connection needs Landlock ABI {} or later, and this kernel has {abi}: no \
             turn could use one here",
            vilago_sandbox::ABI_RESOLVE_UNIX
        );
    }
    let c = ssh::SshConnection {
        id: Id::parse(p["id"].as_str().unwrap_or("")).context("its id")?,
        name: p["name"].as_str().unwrap_or("").trim().to_string(),
        servers: serde_json::from_value(p["servers"].clone())
            .context("its servers aren't in the shape Setup sends")?,
        groups: p["groups"].as_bool().unwrap_or(false),
    };
    c.check()?;
    for s in &c.servers {
        for k in &s.host_keys {
            crate::ssh_broker::host_key_blob(k)
                .with_context(|| format!("{}'s host key isn't one the broker can check", s.name))?;
        }
    }
    let cfg = cfg(home, person);
    // **One server per name across the person's SSH connections**: a turn's
    // config takes the first `Host` of a name, so a second would be left out.
    let (others, _) = ssh::load(&cfg);
    for o in others.iter().filter(|o| o.connection.id != c.id) {
        for s in &c.servers {
            if o.connection.servers.iter().any(|t| t.name == s.name) {
                bail!(
                    "your SSH connection {} names a server {} already: give this one another name",
                    o.connection.name,
                    s.name
                );
            }
        }
    }
    ssh::link(
        &cfg,
        &c,
        Some(&crate::ssh_grant::new_seed()),
        vilago_core::now(),
    )?;
    Ok(())
}

/// The linked SSH connection a tap names, or what to say.
fn linked(cfg: &Path, p: &Value) -> Result<ssh::Linked> {
    let id = Id::parse(p["id"].as_str().unwrap_or("")).context("its id")?;
    ssh::load(cfg)
        .0
        .into_iter()
        .find(|l| l.connection.id == id)
        .with_context(|| format!("{id} isn't connected any more"))
}

/// **`ponto.ssh_rules`**: its switch for groups, its key kept.
pub(crate) fn rules(home: &Path, person: &HumanId, p: &Value) -> (bool, String) {
    let cfg = cfg(home, person);
    let done = linked(&cfg, p).and_then(|l| {
        let Some(groups) = p["groups"].as_bool() else {
            bail!("it says nothing of groups");
        };
        let mut c = l.connection;
        c.groups = groups;
        ssh::link(&cfg, &c, None, vilago_core::now()).map(|_| ())
    });
    match done {
        Ok(()) => (true, String::new()),
        Err(e) => (false, format!("{e:#}")),
    }
}

/// **`ponto.ssh_unlink`**: Disconnect. Its key is forgotten, so no turn
/// signs in with it again; the person takes its line out of each server.
pub(crate) fn unlink(home: &Path, person: &HumanId, p: &Value) -> (bool, String) {
    let cfg = cfg(home, person);
    let done = linked(&cfg, p).and_then(|l| {
        ssh::unlink(&cfg, &l.connection.id)?;
        let servers: Vec<&str> = l
            .connection
            .servers
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        Ok(format!(
            "Disconnected: vilago has forgotten its key, so no agent signs in with it again. Take \
             the line ending vilago:{} out of the authorized_keys on {}.",
            l.connection.id,
            servers.join(", ")
        ))
    });
    match done {
        Ok(said) => (true, said),
        Err(e) => (false, format!("{e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ED: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOx0wd4m4zEhSYV0hQGZ6Yk4sT3U5HtnN4vT5bTq3H3S";

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn doc_ex(name: &str) -> Value {
        let doc = include_str!("../../../docs/handoff-wire-format.md");
        let at = format!("```json example={name}\n");
        let body = doc.split(at.as_str()).nth(1).expect(name);
        serde_json::from_str(body.split("```").next().unwrap()).unwrap()
    }

    /// **The doc's SSH taps are what Setup takes** (`docs/handoff-wire-
    /// format.md`): the link makes a connection and its key, the rules
    /// change its switch, the scan's answer is the doc's shape, and
    /// Disconnect forgets it and says what to take out where.
    #[test]
    fn the_wire_formats_ssh_taps_link_change_and_disconnect() {
        let home = vilago_core::test_support::scratch("ssh-setup-wire");
        let ex = doc_ex("ponto_ssh_link");
        assert_eq!(
            link_at(&home, &yuki(), &ex, 11).map_err(|e| e.to_string()),
            Ok(())
        );
        let f = facts(&home, &yuki());
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0]["id"], "home");
        assert_eq!(f[0]["groups"], false);
        let line = f[0]["authorized"].as_str().unwrap();
        assert!(
            line.starts_with("restrict ssh-ed25519 ") && line.ends_with(" vilago:home"),
            "{line}"
        );
        let key = &f[0]["servers"][0]["host_keys"][0];
        assert_eq!(key["line"], ex["servers"][0]["host_keys"][0]);
        assert!(key["fingerprint"].as_str().unwrap().starts_with("SHA256:"));
        // Linked again under its id: refused, its key kept.
        assert!(link_at(&home, &yuki(), &ex, 11).is_err());
        assert_eq!(facts(&home, &yuki())[0]["authorized"].as_str(), Some(line));
        assert_eq!(
            rules(&home, &yuki(), &doc_ex("ponto_ssh_rules")),
            (true, String::new())
        );
        assert_eq!(facts(&home, &yuki())[0]["groups"], true);
        assert_eq!(facts(&home, &yuki())[0]["authorized"].as_str(), Some(line));
        let k = keys_json(
            "0123456789abcdef",
            "home",
            true,
            "",
            &[(ED.into(), fingerprint(ED).unwrap())],
        );
        let want = doc_ex("ponto_ssh_keys");
        assert_eq!(k["kind"], want["kind"]);
        assert_eq!(
            k.as_object().unwrap().keys().collect::<Vec<_>>(),
            want.as_object().unwrap().keys().collect::<Vec<_>>()
        );
        let scan = doc_ex("ponto_ssh_scan");
        assert!(
            scan["port"].as_u64().is_some()
                && ssh::check_address(scan["address"].as_str().unwrap()).is_ok()
        );
        let (ok, said) = unlink(&home, &yuki(), &doc_ex("ponto_ssh_unlink"));
        assert!(
            ok && said.contains("vilago:home") && said.contains("home"),
            "{said}"
        );
        assert!(facts(&home, &yuki()).is_empty());
        assert!(!unlink(&home, &yuki(), &doc_ex("ponto_ssh_unlink")).0);
    }

    /// **Setup's connections list carries it** (`agentcard`'s
    /// connections): the person's seat card gets their SSH connection with
    /// the rest.
    #[test]
    fn the_seat_cards_connections_carry_it() {
        let home = vilago_core::test_support::scratch("ssh-setup-card");
        link_at(&home, &yuki(), &doc_ex("ponto_ssh_link"), 11).unwrap();
        let all = crate::agentcard::connections_of(&home, &yuki());
        assert!(
            all.iter()
                .any(|c| c["kind"] == "ponto_ssh" && c["id"] == "home"),
            "{all:?}"
        );
    }

    /// **What isn't linked**: below ABI 9, a host key the broker can't
    /// parse though its shape passes, a server's name another connection
    /// has, and anything `check` refuses.
    #[test]
    fn what_cant_be_linked_is_said() {
        let home = vilago_core::test_support::scratch("ssh-setup-refused");
        let ex = doc_ex("ponto_ssh_link");
        let e = link_at(&home, &yuki(), &ex, 8).unwrap_err().to_string();
        assert!(e.contains("Landlock ABI 9"), "{e}");
        let mut odd = ex.clone();
        odd["servers"][0]["host_keys"][0] = json!(ED.replacen("ssh-ed25519", "ssh-rsa", 1));
        let e = format!("{:#}", link_at(&home, &yuki(), &odd, 11).unwrap_err());
        assert!(e.contains("isn't one the broker can check"), "{e}");
        let mut bad = ex.clone();
        bad["servers"][0]["address"] = json!("-oProxyCommand");
        assert!(link_at(&home, &yuki(), &bad, 11).is_err());
        let mut extra = ex.clone();
        extra["servers"][0]["shell"] = json!("/bin/sh");
        assert!(
            link_at(&home, &yuki(), &extra, 11).is_err(),
            "an unknown field"
        );
        link_at(&home, &yuki(), &ex, 11).unwrap();
        let mut again = ex.clone();
        again["id"] = json!("lab");
        let e = format!("{:#}", link_at(&home, &yuki(), &again, 11).unwrap_err());
        assert!(e.contains("names a server home already"), "{e}");
        assert_eq!(facts(&home, &yuki()).len(), 1);
    }

    /// **A scan's lines**: each key the broker can check, once, with its
    /// fingerprint; comments, odd lines and other types left out.
    #[test]
    fn a_scans_lines_are_read() {
        let out = format!(
            "# 127.0.0.1:22 SSH-2.0-OpenSSH_10.6\n[127.0.0.1]:2222 {ED}\n127.0.0.1 {ED}\n\
             127.0.0.1 ecdsa-sha2-nistp521 AAAAE2VjZHNhLXNoYTItbmlzdHA1MjE=\nnot a line\n"
        );
        let keys = parse_scan(out.as_bytes()).unwrap();
        assert_eq!(keys.len(), 1, "{keys:?}");
        assert_eq!(keys[0].0, ED);
        assert_eq!(Some(keys[0].1.clone()), fingerprint(ED));
        assert!(parse_scan(b"# nothing\n").is_err());
    }

    /// **A scan is confined** (j2's N1 on #1481): what runs in its sandbox
    /// reads the system's files, but nothing of the harness's home.
    #[test]
    fn a_scan_runs_confined() {
        let home = vilago_core::test_support::scratch("ssh-setup-confined");
        std::fs::write(home.join("secret"), "x").unwrap();
        let sb = confined(Path::new("/bin/sh")).unwrap();
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.arg("-c").arg(format!(
            "cat /etc/hostname >/dev/null && echo system; cat {} 2>/dev/null && echo home",
            home.join("secret").display()
        ));
        sb.confine(&mut cmd);
        let out = cmd.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(said.contains("system"), "{said}");
        assert!(!said.contains("home"), "{said}");
    }

    /// **The fingerprint is `ssh-keygen -l`'s**: for the key in the room's
    /// live check's shape, the SHA-256 of the blob, unpadded base64.
    #[test]
    fn a_fingerprint_is_ssh_keygens() {
        use base64::Engine as _;
        use sha2::Digest as _;
        let blob = base64::engine::general_purpose::STANDARD
            .decode(ED.split(' ').nth(1).unwrap())
            .unwrap();
        let want = base64::engine::general_purpose::STANDARD
            .encode(sha2::Sha256::digest(&blob))
            .trim_end_matches('=')
            .to_string();
        assert_eq!(fingerprint(ED), Some(format!("SHA256:{want}")));
        assert_eq!(fingerprint("ssh-ed25519 !!"), None);
    }

    /// **Live, against a real sshd** (with `--ignored`, by the room's
    /// `tmp/j9/ssh17a3/live.sh`): a scan of it finds its host key, with the
    /// fingerprint `ssh-keygen -l` gives.
    #[test]
    #[ignore = "needs an sshd on loopback: the room's tmp/j9/ssh17a3/live.sh runs it"]
    fn live_a_scan_finds_the_servers_key() {
        let d = PathBuf::from(std::env::var("VILAGO_SSH_LIVE").expect("the live check's folder"));
        let port: u16 = std::fs::read_to_string(d.join("port"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let want = std::fs::read_to_string(d.join("fingerprint")).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let keys = rt.block_on(scan_keys("127.0.0.1", port)).unwrap();
        assert!(
            keys.iter().any(|(_, f)| want.contains(f.as_str())),
            "{keys:?} {want}"
        );
        println!("live: scanned {}", keys[0].1);
    }
}
