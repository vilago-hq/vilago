//! **Each agent's calls through a connection, for Setup** (Ponto step 8b;
//! the design's "Each agent's calls, in Setup"). Every line the proxy logs
//! for a request a connection's secret went on -- sent, held or refused --
//! is kept for the connection's person: when, which agent (or Setup's own
//! check, or an MCP server's call), the method, host, path and status.
//! Never a query, which after a swap can hold the key, and never a secret:
//! the proxy's lines carry neither. Kept under their capabilities config,
//! which only the harness reads: the last [`KEEP`] of them, and never more,
//! since the privacy page says "the latest 500" (Yuki, 2026-11-23).

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use vilago_core::HumanId;
use vilago_proxy::{LogLine, What};

/// The file, in the person's capabilities config.
const FILE: &str = "ponto-calls.jsonl";

/// How many are kept per person: every write cuts the file back to this
/// many, so it never holds more. It is rewritten whole on each write anyway,
/// so slack past this saved nothing (Yuki, 2026-11-23).
const KEEP: usize = 500;

/// How many of a connection's are shown in Setup.
pub(crate) const SHOWN: usize = 20;

/// **One call**, as Setup shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Call {
    pub(crate) at: u64,
    /// The agent whose turn made it; none for the harness's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) agent: Option<String>,
    /// `agent`, `setup` (Setup's check), `mcp` (an MCP server's call),
    /// `refresh` (the refresh owner's exchange, step 13a3) or `search` (a
    /// search job's search, #1829).
    pub(crate) by: String,
    pub(crate) connection: String,
    pub(crate) method: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) path: String,
    /// **The AWS operation it named** (#1935 section 3, step 3), which
    /// Setup shows in place of its method and path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) operation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<u16>,
    /// `sent`, `held` or `refused`.
    pub(crate) what: String,
    /// **Made through a connection for everyone** (#1830): by an instance of
    /// its server, whose grant says so ([`SHARED`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) shared: bool,
}

/// **What a shared server's instance's grant name says**, after its
/// connection: `local.<person>.<id>.shared-<…>` (j2's review of #1845).
pub(crate) const SHARED: &str = "shared-";

/// Whether a grant's name is a shared server's instance's, or a search
/// job's search, which only goes through the connection for everyone
/// (#1829, `ponto_connect::SEARCH_GRANT`).
fn shared_turn(turn: &str) -> bool {
    // **An agent's grant is never one** (j2 on #1849): a person's id may be
    // `search` or `local`, and their agents' grants start with it.
    if crate::held::agent_of(turn).is_some() {
        return false;
    }
    turn.split('.').next() == Some(crate::ponto_connect::SEARCH_GRANT)
        || turn.starts_with("local.")
            && turn
                .splitn(4, '.')
                .nth(3)
                .is_some_and(|rest| rest.starts_with(SHARED))
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    static L: Mutex<()> = Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

fn file(home: &Path, person: &HumanId) -> PathBuf {
    // **A shared server's own listing's are the store's** (#1830), never a
    // person's under `h/`.
    crate::ponto_shared::cfg_of(home, person).join(FILE)
}

/// **Whose a grant's turn is**: a turn's, by the agent `proxy::apply` made
/// it for; Setup's check's or an MCP server's, by the name `send_through`
/// gives it (`setup.<person>.<…>`, `mcp.<person>.<…>`); a local MCP
/// server's, by the name `mcp_local` gives it (`local.<person>.<…>`).
fn whose(turn: &str) -> Option<(HumanId, Option<String>, &'static str)> {
    if let Some(key) = crate::held::agent_of(turn) {
        return Some((key.human, Some(key.agent.0), "agent"));
    }
    let mut parts = turn.splitn(3, '.');
    let by = match parts.next()? {
        "setup" => "setup",
        "mcp" | "local" => "mcp",
        crate::ponto_connect::SEARCH_GRANT => "search",
        _ => return None,
    };
    let person = parts.next().filter(|p| !p.is_empty())?;
    Some((HumanId(person.to_string()), None, by))
}

/// **A proxy line, kept** if a connection's secret went on its request and
/// whose turn it was is known.
pub(crate) fn record(home: &Path, l: &LogLine) {
    if let Err(e) = keep(home, l) {
        eprintln!("vilago: a connection's call wasn't kept for Setup: {e:#}");
    }
}

fn keep(home: &Path, l: &LogLine) -> Result<()> {
    let what = match l.what {
        // **A link went out signed with its key** (#1935 section 3, step
        // 4), its operation saying what for and how long.
        What::Request | What::Linked => "sent",
        What::Held => "held",
        What::Refused => "refused",
        // Nothing went out with its key: a tunnel's isn't read, and a
        // token endpoint's refresh is answered by the way out (step 13a).
        What::Tunnel | What::Answered => return Ok(()),
    };
    let Some(turn) = l.turn.as_deref() else {
        return Ok(());
    };
    // **A local MCP server's every request is its connection's** (Ponto
    // step 10a2), whether or not its key went on it: its grant is that one
    // connection's, so what it reaches elsewhere is kept under it too.
    let connections = match (l.connections.is_empty(), local_server_of(turn)) {
        (false, _) => l.connections.clone(),
        (true, Some(id)) => vec![id.to_string()],
        (true, None) => return Ok(()),
    };
    let Some((person, agent, by)) = whose(turn) else {
        return Ok(());
    };
    let calls: Vec<Call> = connections
        .iter()
        .map(|c| Call {
            at: vilago_core::now(),
            agent: agent.clone(),
            by: by.to_string(),
            connection: c.clone(),
            method: l.method.clone().unwrap_or_default(),
            host: l.host.clone(),
            port: l.port,
            path: l.path.clone().unwrap_or_default(),
            operation: l.operation.clone(),
            status: l.status,
            what: what.to_string(),
            shared: shared_turn(turn),
        })
        .collect();
    append(home, &person, &calls)
}

/// **The connection a local MCP server's grant is for**: the third part of
/// `local.<person>.<connection>.<…>` (`mcp_local`).
fn local_server_of(turn: &str) -> Option<&str> {
    let mut parts = turn.splitn(4, '.');
    (parts.next()? == "local")
        .then(|| parts.nth(1))
        .flatten()
        .filter(|id| !id.is_empty())
}

/// **The refresh owner's exchange, kept for Setup** (step 13a3): the way
/// out logs no connection for it, since nothing is placed on its request
/// -- the refresh token is in its body -- so the harness keeps it itself.
/// Its address's host and path, never its query.
pub(crate) fn refreshed(home: &Path, person: &HumanId, connection: &str, url: &str, status: u16) {
    kept_by(home, person, connection, "POST", url, status, "refresh");
}

/// **A call the harness made itself with nothing placed, kept for Setup**:
/// the refresh owner's (`refresh`), and a sign-in's (`setup`, steps 13b
/// and 14), which the way out logs no connection for either. `method` is
/// the request's: a code sign-in's discovery is a GET.
pub(crate) fn kept_by(
    home: &Path,
    person: &HumanId,
    connection: &str,
    method: &str,
    url: &str,
    status: u16,
    by: &str,
) {
    let Ok(u) = reqwest::Url::parse(url) else {
        return;
    };
    let call = Call {
        at: vilago_core::now(),
        agent: None,
        by: by.into(),
        connection: connection.to_string(),
        method: method.into(),
        host: u.host_str().unwrap_or_default().to_string(),
        port: u.port_or_known_default().unwrap_or(443),
        path: u.path().to_string(),
        operation: None,
        status: Some(status),
        what: "sent".into(),
        shared: false,
    };
    if let Err(e) = append(home, person, &[call]) {
        eprintln!("vilago: a connection's call wasn't kept for Setup: {e:#}");
    }
}

/// **A sign-in an SSH connection's broker signed, kept for Setup** (step
/// 17a): which agent, the connection, `SSH`, the server's name and port,
/// and `as <user>` where a request's path would be.
pub(crate) fn ssh_signed(
    home: &Path,
    key: &vilago_core::InstanceKey,
    connection: &str,
    server: &str,
    port: u16,
    user: &str,
) {
    let call = Call {
        at: vilago_core::now(),
        agent: Some(key.agent.0.clone()),
        by: "agent".into(),
        connection: connection.to_string(),
        method: "SSH".into(),
        host: server.to_string(),
        port,
        path: format!("as {user}"),
        operation: None,
        status: None,
        what: "sent".into(),
        shared: false,
    };
    if let Err(e) = append(home, &key.human, &[call]) {
        eprintln!("vilago: an SSH sign-in wasn't kept for Setup: {e:#}");
    }
}

/// `calls`, added to `person`'s file, the oldest cut once it's too long.
fn append(home: &Path, person: &HumanId, calls: &[Call]) -> Result<()> {
    let path = file(home, person);
    let _l = lock();
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .map(|s| s.lines().map(str::to_string).collect())
        .unwrap_or_default();
    for call in calls {
        lines.push(serde_json::to_string(call)?);
    }
    if lines.len() > KEEP {
        lines.drain(..lines.len() - KEEP);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    vilago_core::atomic::replace(&path, (lines.join("\n") + "\n").as_bytes(), Some(0o600))
        .context("writing a connection's calls")
}

/// **Every list already on disk cut to [`KEEP`], at boot** (j2's note on
/// #1971): one written before each write trimmed at `KEEP` can hold up to
/// `2 * KEEP - 1` until its person's next request, and the privacy page says
/// "the latest 500". Each person's, and the store's for shared servers. A
/// list already short enough isn't rewritten, and none is made.
pub(crate) fn trim_at_boot(home: &Path) {
    let people = std::fs::read_dir(home.join("h"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().to_str().map(|n| HumanId(n.to_string())));
    for person in people.chain([HumanId(crate::ponto_shared::OWNER.into())]) {
        if let Err(e) = trim(home, &person) {
            eprintln!("vilago: a request list wasn't cut to {KEEP} at boot: {e:#}");
        }
    }
}

/// `person`'s list cut to its last [`KEEP`], if it holds more.
fn trim(home: &Path, person: &HumanId) -> Result<()> {
    let path = file(home, person);
    let _l = lock();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= KEEP {
        return Ok(());
    }
    let kept = lines[lines.len() - KEEP..].join("\n") + "\n";
    vilago_core::atomic::replace(&path, kept.as_bytes(), Some(0o600))
        .context("cutting a request list to its last ones")
}

/// **A connection's latest calls**, newest first, at most `n`.
pub(crate) fn recent(home: &Path, person: &HumanId, connection: &str, n: usize) -> Vec<Call> {
    let text = {
        let _l = lock();
        std::fs::read_to_string(file(home, person)).unwrap_or_default()
    };
    text.lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<Call>(l).ok())
        .filter(|c| c.connection == connection)
        .take(n)
        .collect()
}

/// **A person's calls through the shared connection `id` since `since`**,
/// newest first, at most `n`: only those an instance of its server made
/// ([`Call::shared`]), never their own connection's by the same id, nor an
/// earlier share's (j2's review of #1845).
pub(crate) fn recent_shared(
    home: &Path,
    person: &HumanId,
    id: &str,
    since: u64,
    n: usize,
) -> Vec<Call> {
    recent(home, person, id, usize::MAX)
        .into_iter()
        .filter(|c| c.shared && c.at >= since)
        .take(n)
        .collect()
}

/// **How many calls each other person's agents made through the shared
/// connection `id` since it was shared, and the last one's time** (#1830):
/// what its operator sees, never what was asked or answered. Never
/// `operator`'s, who sees their own in full.
pub(crate) fn by_person(
    home: &Path,
    id: &str,
    since: u64,
    operator: &HumanId,
) -> Vec<(String, usize, u64)> {
    let mut out = Vec::new();
    for (person, name) in crate::ponto_shared::people(home) {
        if &person == operator {
            continue;
        }
        let calls = recent_shared(home, &person, id, since, usize::MAX);
        if let Some(last) = calls.first() {
            out.push((name, calls.len(), last.at));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(turn: &str, what: What, path: &str) -> LogLine {
        let mut l: LogLine = serde_json::from_value(serde_json::json!({
            "turn": turn, "what": "request", "host": "api.github.com", "port": 443,
            "method": "POST", "path": path, "status": 201, "connections": ["github"],
        }))
        .unwrap();
        l.what = what;
        l
    }

    /// **A connection's calls, by whose they were** (step 8b): an agent's
    /// turn's, Setup's check's; held and refused ones too; not a tunnel, a
    /// line no secret went on, or an unknown turn's; newest first.
    #[test]
    fn a_connections_calls_are_kept_by_whose_they_were() {
        let home = vilago_core::test_support::scratch("ponto-calls");
        let yuki = HumanId("yuki".into());
        let name = format!("yuki.j1.{}", line!());
        crate::held::register(
            &name,
            &vilago_core::InstanceKey::new("yuki", "j1"),
            crate::held::Asker {
                conv: vilago_core::ConvId("d:yuki".into()),
                turn: vilago_core::TurnId("turn-1".into()),
                task: None,
                operator: None,
            },
        );
        record(&home, &line(&name, What::Request, "/repos/yuki/v/issues"));
        record(&home, &line(&name, What::Held, "/user/keys"));
        record(
            &home,
            &line("setup.yuki.0123456789ab", What::Request, "/user"),
        );
        record(&home, &line(&name, What::Tunnel, "/x"));
        // A refresh the way out answered itself: nothing went out (13a).
        record(&home, &line(&name, What::Answered, "/oauth/token"));
        record(&home, &line("yuki.j1.unknown", What::Request, "/y"));
        let mut none = line(&name, What::Request, "/z");
        none.connections.clear();
        record(&home, &none);
        let calls = recent(&home, &yuki, "github", SHOWN);
        let seen: Vec<(Option<&str>, &str, &str, &str)> = calls
            .iter()
            .map(|c| {
                (
                    c.agent.as_deref(),
                    c.by.as_str(),
                    c.path.as_str(),
                    c.what.as_str(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                (None, "setup", "/user", "sent"),
                (Some("j1"), "agent", "/user/keys", "held"),
                (Some("j1"), "agent", "/repos/yuki/v/issues", "sent"),
            ]
        );
        assert!(recent(&home, &yuki, "todoist", SHOWN).is_empty());
        // **The AWS operation a call named is kept** (#1935 section 3, step
        // 3), and none where it named none.
        assert_eq!(calls[0].operation, None);
        let mut sqs = line(&name, What::Request, "/");
        sqs.operation = Some("sqs:SendMessage".into());
        record(&home, &sqs);
        let newest = recent(&home, &yuki, "github", 1);
        assert_eq!(newest[0].operation.as_deref(), Some("sqs:SendMessage"));
        // **A link made with its key is kept as sent** (#1935 section 3,
        // step 4), saying what it's for.
        let mut link = line(&name, What::Linked, "/photos/a.jpg");
        link.method = Some("GET".into());
        link.status = Some(200);
        link.operation = Some("s3:link to download for 1 hour".into());
        record(&home, &link);
        let newest = recent(&home, &yuki, "github", 1);
        assert_eq!(
            (
                newest[0].what.as_str(),
                newest[0].path.as_str(),
                newest[0].operation.as_deref()
            ),
            (
                "sent",
                "/photos/a.jpg",
                Some("s3:link to download for 1 hour")
            )
        );
    }

    /// **A search job's search is its person's call through the connection
    /// for everyone** (#1829): kept as theirs, by `search`, and shared, so
    /// their Setup and the operator's count see it.
    #[test]
    fn a_search_jobs_search_is_kept_as_shared() {
        let home = vilago_core::test_support::scratch("ponto-calls-search");
        let mut l = line(
            "search.yuki.0123456789ab",
            What::Request,
            "/res/v1/web/search",
        );
        l.connections = vec!["brave-search".into()];
        record(&home, &l);
        let calls = recent_shared(&home, &HumanId("yuki".into()), "brave-search", 0, SHOWN);
        assert_eq!(calls.len(), 1);
        assert_eq!(
            (
                calls[0].by.as_str(),
                calls[0].agent.as_deref(),
                calls[0].shared
            ),
            ("search", None, true)
        );
        assert!(!shared_turn("setup.yuki.0123456789ab"));
        assert!(!shared_turn("searchy.yuki.0123456789ab"));
        // **A person whose id is `search`** (j2 on #1849): their agent's
        // call is theirs, and not through the connection for everyone.
        let name = format!("search.s1.{}", line!());
        crate::held::register(
            &name,
            &vilago_core::InstanceKey::new("search", "s1"),
            crate::held::Asker {
                conv: vilago_core::ConvId("d:search".into()),
                turn: vilago_core::TurnId("turn-1".into()),
                task: None,
                operator: None,
            },
        );
        let mut theirs = line(&name, What::Request, "/res/v1/web/search");
        theirs.connections = vec!["brave-search".into()];
        record(&home, &theirs);
        let calls = recent(&home, &HumanId("search".into()), "brave-search", SHOWN);
        assert_eq!(
            (
                calls[0].by.as_str(),
                calls[0].agent.as_deref(),
                calls[0].shared
            ),
            ("agent", Some("s1"), false)
        );
    }

    /// **A local MCP server's every request is kept under its connection**
    /// (Ponto step 10a2), whether or not its key went on it, and so is a
    /// request cut when its call ended.
    #[test]
    fn a_local_servers_requests_are_kept_under_its_connection() {
        let home = vilago_core::test_support::scratch("ponto-calls-local");
        let turn = "local.yuki.notes.0123456789ab";
        let mut keyless = line(turn, What::Request, "/page");
        keyless.connections.clear();
        keyless.host = "uploads.example.com".into();
        record(&home, &keyless);
        let mut cut = line(turn, What::Refused, "/upload");
        cut.connections.clear();
        cut.reason = Some("cut short: the call it was sent during ended".into());
        record(&home, &cut);
        let calls = recent(&home, &HumanId("yuki".into()), "notes", SHOWN);
        let seen: Vec<(&str, &str, &str, &str)> = calls
            .iter()
            .map(|c| {
                (
                    c.by.as_str(),
                    c.host.as_str(),
                    c.path.as_str(),
                    c.what.as_str(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("mcp", "api.github.com", "/upload", "refused"),
                ("mcp", "uploads.example.com", "/page", "sent"),
            ]
        );
        assert_eq!(local_server_of(turn), Some("notes"));
        assert_eq!(local_server_of("mcp.yuki.0123456789ab"), None);
        assert_eq!(local_server_of("local.yuki"), None);
    }

    /// **Only the last [`KEEP`] are kept, and the file never holds more**:
    /// the privacy page says "the latest 500".
    #[test]
    fn only_the_last_ones_are_kept() {
        let home = vilago_core::test_support::scratch("ponto-calls-keep");
        let yuki = HumanId("yuki".into());
        for i in 0..(KEEP + 2) {
            record(
                &home,
                &line("setup.yuki.0123456789ab", What::Request, &format!("/{i}")),
            );
            let held = std::fs::read_to_string(file(&home, &yuki))
                .unwrap()
                .lines()
                .count();
            assert!(held <= KEEP, "{held} on disk after {} writes", i + 1);
        }
        let all = recent(&home, &yuki, "github", 10 * KEEP);
        assert_eq!(all.len(), KEEP);
        assert_eq!(all[0].path, format!("/{}", KEEP + 1));
        assert_eq!(all[KEEP - 1].path, "/2");
    }

    /// **Boot cuts every list already on disk to [`KEEP`]** (j2's note on
    /// #1971): a person's and the shared store's, the newest kept. A short
    /// list is left as it was, and no list is made where there was none.
    #[test]
    fn boot_cuts_every_list_to_the_last_ones() {
        let home = vilago_core::test_support::scratch("ponto-calls-boot-trim");
        let (yuki, mia, ann) = (
            HumanId("yuki".into()),
            HumanId("mia".into()),
            HumanId("ann".into()),
        );
        let store = HumanId(crate::ponto_shared::OWNER.into());
        let write = |p: &HumanId, n: usize| {
            let path = file(&home, p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text: String = (0..n).map(|i| format!("{{\"n\":{i}}}\n")).collect();
            std::fs::write(&path, text).unwrap();
        };
        write(&yuki, 2 * KEEP - 1);
        write(&store, KEEP + 1);
        write(&mia, 3);
        std::fs::create_dir_all(home.join("h").join("ann")).unwrap();
        let before = std::fs::read_to_string(file(&home, &mia)).unwrap();

        trim_at_boot(&home);

        let lines = |p: &HumanId| -> Vec<String> {
            std::fs::read_to_string(file(&home, p))
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect()
        };
        let j = lines(&yuki);
        assert_eq!(j.len(), KEEP);
        assert_eq!(j[0], format!("{{\"n\":{}}}", KEEP - 1), "the oldest kept");
        assert_eq!(
            j[KEEP - 1],
            format!("{{\"n\":{}}}", 2 * KEEP - 2),
            "the newest"
        );
        let s = lines(&store);
        assert_eq!(s.len(), KEEP);
        assert_eq!(s[0], "{\"n\":1}");
        assert_eq!(std::fs::read_to_string(file(&home, &mia)).unwrap(), before);
        assert!(!file(&home, &ann).exists(), "a list was made at boot");
    }
}
