//! **Every production static is kept for a reason** (#1680, step 9 of
//! #1661). State keyed by home lives in its install,
//! `vilago_core::install::Install` (AGENTS.md, since #1665), and the
//! scattered globals don't grow back: a `static` in production code -- a
//! `thread_local!`'s or a `task_local!`'s too -- fails here unless [`KEPT`]
//! lists it with its reason. An entry whose static is gone fails too, so
//! the list stays exact as code moves.
//!
//! Each reason is the one its step's PR gave under "What stays" (#1674,
//! #1675, #1676, #1677, #1678, #1679, #1681, #1685) or, for files no step covered, what
//! #1661 counted them as: process-wide by nature.

use std::collections::BTreeMap;
use std::path::Path;

/// **The statics kept, and why**: `(file under crates/, name, why)`. One in
/// a function is named `function::NAME`; a file with two of one name lists
/// it twice.
const KEPT: &[(&str, &str, &str)] = &[
    // ---- vilago-board
    ("vilago-board/src/lib.rs", "index_html::PAGE", "the app's page, built once from its compiled-in parts"),
    // ---- vilago-browser: free of vilago-core (#1615; j2's decision on #1673)
    ("vilago-browser/src/copy.rs", "KICK", "the copy keeper's wake channel, one per process"),
    ("vilago-browser/src/host.rs", "lock::L", "vilago-browser stays free of vilago-core (#1615, #1673)"),
    ("vilago-browser/src/host.rs", "turns::T", "vilago-browser stays free of vilago-core (#1615, #1673)"),
    ("vilago-browser/src/host.rs", "marked::M", "vilago-browser stays free of vilago-core (#1615, #1673)"),
    ("vilago-browser/src/host.rs", "starting::S", "vilago-browser stays free of vilago-core (#1615, #1673)"),
    ("vilago-browser/src/host.rs", "ended::E", "vilago-browser stays free of vilago-core (#1615, #1673)"),
    ("vilago-browser/src/host.rs", "idled::I", "vilago-browser stays free of vilago-core (#1615, #1835)"),
    ("vilago-browser/src/host.rs", "spawn::S", "the Chrome spawner's channel, one per process (#1679)"),
    ("vilago-browser/src/relay.rs", "LISTENING", "relays found by the path asked for; vilago-browser stays free of vilago-core (#1615)"),
    // ---- vilago-calls
    ("vilago-calls/src/lib.rs", "trace_on::ON", "an environment switch, read once"),
    // ---- vilago-core
    ("vilago-core/src/atomic.rs", "replace::N", "a counter for temp names"),
    ("vilago-core/src/browser_pay.rs", "lock::L", "one lock for the yes file, keyed by nothing: a read-then-write on it is the whole of spending a yes once (#2040)"),
    ("vilago-core/src/children.rs", "SPAWNED", "this process's own children, by process group"),
    ("vilago-core/src/db/mod.rs", "RECENT", "the databases most recently used: a cap for the whole process (#1679)"),
    ("vilago-core/src/mise.rs", "HELD_BACK", "keyed by the mise binary, not a home: every lookup through it sees a hold (#1677)"),
    ("vilago-core/src/ponto/published.rs", "ACTIVE", "the service list in use: process-wide, as the catalog every reader reads without a home is (#1831)"),
    ("vilago-core/src/provision.rs", "unique::N", "one counter for generated turns and calls in this process"),
    // ---- vilago-home
    ("vilago-home/src/dc.rs", "GATE", "the send gate, registered once at boot"),
    // ---- vilago-integrations
    ("vilago-integrations/src/bluesky.rs", "RENEWALS", "a counter (#1679)"),
    ("vilago-integrations/src/captools.rs", "sha256_of::SEEN", "a file's hash by its path, in mise's shared folder for the release; no home in reach (#1679)"),
    ("vilago-integrations/src/captools.rs", "system_python_version::VERSION", "read once (#1679)"),
    ("vilago-integrations/src/mail_read.rs", "publish_floor::N", "a counter for temp names"),
    ("vilago-integrations/src/mail_read.rs", "owed_lock::L", "a keyless Mutex<()> (#1679)"),
    // ---- vilago-openai
    ("vilago-openai/src/lib.rs", "shared_runtime::RT", "the one runtime every adapter's requests run on"),
    ("vilago-openai/src/lib.rs", "shared_client::CLIENTS", "a client pool, by base URL"),
    // ---- vilago-proxy
    ("vilago-proxy/src/destination.rs", "NOT_PUBLIC", "a table, read once"),
    ("vilago-proxy/src/held.rs", "SPILLS", "a counter for temp names (#1970)"),
    // ---- vilago-sandbox
    ("vilago-sandbox/src/hidden.rs", "here::HERE", "measured once (#1694)"),
    ("vilago-sandbox/src/lib.rs", "machine_files::FILES", "the machine's files, opened once for the process's life"),
    // ---- vilago-tools
    ("vilago-tools/src/lib.rs", "make::MADE", "a counter (#1679)"),
    ("vilago-tools/src/lib.rs", "open_run_log::N", "a counter (#1679)"),
    ("vilago-tools/src/lib.rs", "interned::ALL", "an interner of &'static str, keyed by the string (#1679)"),
    ("vilago-tools/src/tools/agents.rs", "read_skill_description::TEXT", "built once from the compiled-in skills"),
    // ---- vilago
    ("vilago/src/approvals.rs", "NUDGE", "the loop's nudge, for the whole process (#1678)"),
    ("vilago/src/attachments.rs", "in_flight::MAP", "keyed by conversation and Message-ID: no home in the key"),
    ("vilago/src/badge.rs", "blob_sha::SEEN", "a file's hash, by its path, size and time"),
    ("vilago/src/claude_code.rs", "held_agents::HELD", "the CLIs held open, by session id: no home in the key"),
    ("vilago/src/claudelogin.rs", "check::N", "a counter (#1676)"),
    ("vilago/src/cleanup.rs", "RECORD_UNREADABLE_SAID", "a nudge, said once (#1676)"),
    ("vilago/src/codex.rs", "AGENTS_MD_HELD", "a per-file lock, by CODEX_HOME (#1674)"),
    ("vilago/src/codex.rs", "AGENTS_MD_FREED", "the per-file lock's Condvar (#1674)"),
    ("vilago/src/codex.rs", "forks::ASKED", "whether each codex binary has `exec fork`, asked and said once a process, by its path; no home in reach (#2256 PR 3)"),
    ("vilago/src/codex.rs", "compact_at_for::SAID", "the models a launch has said it has no window for: said once a process, by model; no home in reach (#2187)"),
    ("vilago/src/codexlogin.rs", "finish::N", "a counter (#1676)"),
    ("vilago/src/credentials.rs", "codex_refresh_warning::WARNED", "the host's own login, said once a process; no home in reach (#1676)"),
    ("vilago/src/credentials.rs", "kept_lock::LOCKS", "a per-file lock (#1676)"),
    ("vilago/src/egress.rs", "ALLOWED", "measured once (#1676)"),
    ("vilago/src/handoff.rs", "identity::CALLS", "a counter for temp names"),
    ("vilago/src/held.rs", "UNTRUSTING", "keyed by turn: no home in the key"),
    ("vilago/src/held.rs", "KNOWN", "keyed by turn: no home in the key"),
    ("vilago/src/held.rs", "lock::L", "a keyless Mutex<()>"),
    ("vilago/src/holds.rs", "NUDGE", "the loop's nudge, for the whole process"),
    ("vilago/src/inbound.rs", "catalog_key_starts::STARTS", "the catalog's key prefixes, read once (#1674)"),
    ("vilago/src/judge.rs", "SCRATCH", "a counter (#1674)"),
    ("vilago/src/judge.rs", "nonce::N", "this process's nonce (#1674)"),
    ("vilago/src/ladders.rs", "seed::N", "a counter (#1674)"),
    ("vilago/src/mcp_adopt.rs", "keeping::L", "a keyless Mutex<()> (#1677)"),
    ("vilago/src/mcp_adopt.rs", "yeses_lock::L", "a keyless Mutex<()> (#1677)"),
    ("vilago/src/mcp_local.rs", "start::SAID", "a Once: the gaps, said once (#1677)"),
    ("vilago/src/mcp_local.rs", "spawn::S", "the server spawner's channel, one per process (#1677)"),
    ("vilago/src/mcp_local/install.rs", "UNDER_WAY", "no home in reach: mcpb.rs, npm.rs and pypi.rs would have to pass it (#1677)"),
    ("vilago/src/mcp_local/npm.rs", "RUNTIME_LOCK", "a keyless lock: runtimes share their mise (#1672)"),
    ("vilago/src/mcp_local/update.rs", "KEEPING", "a keyless Mutex<()> (#1677)"),
    ("vilago/src/media.rs", "SAID", "transcripts by message key: no home in the key"),
    ("vilago/src/media.rs", "NOT_HEARD_YET", "by Message-ID: no home in the key"),
    ("vilago/src/media.rs", "LOOKED_AT", "pictures by message key: no home in the key"),
    ("vilago/src/media.rs", "FITTING", "one fitting per message: no home in the key"),
    ("vilago/src/media.rs", "fit::DECODES", "how many images decode at once, for the whole process"),
    ("vilago/src/media.rs", "EARS", "the whisper model, loaded once a process"),
    ("vilago/src/pebble/door.rs", "refused::REFUSED", "said at most once an hour"),
    ("vilago/src/pebble/door.rs", "handle::OVER", "said at most once an hour"),
    ("vilago/src/pebble/door.rs", "handle::ONE", "a keyless lock: one request at a time"),
    ("vilago/src/ponto_calls.rs", "lock::L", "a keyless Mutex<()>"),
    ("vilago/src/ponto_setup.rs", "UNDER_WAY", "no home in reach: ponto_code.rs would have to pass it (#1677)"),
    ("vilago/src/prefetch.rs", "lock_of::LOCKS", "one lock per tool's fetch: no home in the key"),
    ("vilago/src/provision.rs", "provider_answers::N", "a counter"),
    ("vilago/src/proxy.rs", "kept_as_linked::SAID", "by connection id, said once a process (#1677)"),
    ("vilago/src/questions.rs", "WAITING", "no home in reach: tell_person_later's callers would have to pass it (#1674)"),
    ("vilago/src/reauth.rs", "started::S", "when this process started"),
    ("vilago/src/renewal.rs", "STARTING", "keyed by agent instance: no home in the key"),
    ("vilago/src/reviews.rs", "give_file::N", "a counter (#1678)"),
    ("vilago/src/ring.rs", "renewals::M", "keyed by agent instance: no home in the key"),
    ("vilago/src/site_asks.rs", "lock::L", "a keyless Mutex<()>"),
    ("vilago/src/ssh_grant.rs", "start_at::SAID", "said once a process"),
    ("vilago/src/ssh_grant.rs", "start_at::SAID", "said once a process"),
    ("vilago/src/ssh_grant.rs", "start_at::SAID", "said once a process"),
    ("vilago/src/ssh_grant.rs", "spawn::S", "the listener spawner's channel, one per process"),
    ("vilago/src/stops.rs", "IDENTITIES", "a counter (#1678)"),
    ("vilago/src/tools_facts.rs", "cached::SEEN", "what mise says of the harness's own tools, the same for every install"),
    ("vilago/src/toolupdate.rs", "STARTED", "when this process started (#1676)"),
    ("vilago/src/turn.rs", "TURN_DEADLINE", "the turn's task-local (#1674)"),
    ("vilago/src/turn.rs", "TURN_NEAR", "the turn's task-local (#1821)"),
    ("vilago/src/work.rs", "WORK_ASSIGNMENT", "the assignment this turn's tools may write (#2253)"),
    ("vilago/src/turn.rs", "TURN_STOP", "the turn's task-local (#1674)"),
    ("vilago/src/turn.rs", "BUDGET_SPENT", "the turn's task-local (#1674)"),
    ("vilago/src/turn.rs", "RUNNING", "the turn's task-local (#1674)"),
    ("vilago/src/turn.rs", "RATE_SEEN", "the turn's task-local (#2256)"),
    ("vilago/src/turn_routed.rs", "compacting::NOW", "a per-file lock, by conversation file (#1674)"),
    ("vilago/src/turn_routed.rs", "said_already::SAID", "which log lines were printed once already, so a line comes once per agent and provider; it holds no install's state (#2188)"),
    ("vilago/src/typed_codes.rs", "notify::NEXT", "a counter"),
    ("vilago/src/typed_codes.rs", "NUDGE", "the loop's nudge, for the whole process"),
    ("vilago/src/walk.rs", "ARRIVALS", "a counter: the order messages arrived, compared only within one room's burst (#1898)"),
    ("vilago/src/work.rs", "WAKE_LANE", "a shim: each lock goes to its key's install (#1675)"),
    ("vilago/src/work.rs", "BOARD_LANE", "a shim: each lock goes to its key's install (#1675)"),
    ("vilago/src/work.rs", "IN_FLIGHT", "a shim: each hold goes to its key's install (#1675)"),
    ("vilago/src/work_guards.rs", "UNFINISHED_CLAIMS", "keyed by conversation and Message-ID, read across homes (#1675)"),
    // ---- Kept by step 3 (#1681).
    (
        "vilago/src/cards.rs",
        "ONE_AT_A_TIME",
        "every post in the process in turn, so signed counters keep dc-core's order (#1681)",
    ),
    (
        "vilago/src/card_taps.rs",
        "unclaimed_kinds::SAID",
        "said once per kind a process; a kind names no home (#1681)",
    ),
    // ---- Kept by step 4 (#1685).
    ("vilago/src/rooms.rs", "joined_in::INDEX", "by an account's database file and chat, reached with the account alone (#1685)"),
    ("vilago/src/floor.rs", "said_once::SAID", "by an account's database file and chat, reached with the account alone (#1685)"),
    ("vilago/src/floor.rs", "told_lock::L", "a keyless Mutex<()> (#1685)"),
];

/// **The one place install state lives**, `Install`'s own registry, and so
/// on no list.
const REGISTRY: (&str, &str) = ("vilago-core/src/install.rs", "registry::R");

/// A file compiled only for tests, by its name, whatever declares it.
fn test_only_file(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    name == "tests.rs"
        || name.ends_with("_tests.rs")
        || name == "hermetic.rs"
        || name == "fake_cli.rs"
        || file.contains("test_support")
}

/// An attribute that makes what follows it test code.
fn tests_only(attr: &str) -> bool {
    attr.starts_with("#[cfg(test)]")
        || attr.starts_with("#[cfg(any(test")
        || attr == "#[test]"
        || attr.starts_with("#[tokio::test")
}

/// The function `line` (trimmed) declares, with any visibility and any of
/// `const`, `async`, `unsafe` and `extern "C"` before `fn`.
fn declares_fn(line: &str) -> Option<&str> {
    let mut t = without_visibility(line);
    for q in ["const ", "async ", "unsafe ", "extern \"C\" "] {
        t = t.strip_prefix(q).unwrap_or(t);
    }
    let rest = t.strip_prefix("fn ")?;
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

fn without_visibility(line: &str) -> &str {
    match line.strip_prefix("pub") {
        Some(r) if r.starts_with(' ') => r.trim_start(),
        Some(r) if r.starts_with('(') => r.split_once(')').map_or(line, |(_, r)| r.trim_start()),
        _ => line,
    }
}

/// The static `line` (trimmed) declares: `static NAME:`, with any
/// visibility and `mut`.
fn declares_static(line: &str) -> Option<&str> {
    let t = without_visibility(line).strip_prefix("static ")?;
    let t = t.strip_prefix("mut ").unwrap_or(t);
    let end = t
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(t.len());
    let name = &t[..end];
    let named = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    (named && t[end..].trim_start().starts_with(':')).then_some(name)
}

/// **The statics one file's production code declares**, each as `NAME` or,
/// inside a function, `function::NAME`. Test code is left out: an item
/// under `#[cfg(test)]`, `#[cfg(any(test, …))]`, `#[test]` or
/// `#[tokio::test]`, through the line that ends it -- its `;`, or the `}`
/// at its own indentation that closes its `{`. Comment lines are skipped.
pub(crate) fn statics_in(code: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut function = String::new();
    // A test item being skipped: its indentation, once its `{` is seen.
    let mut skipping: Option<usize> = None;
    let mut test_item = false;
    let mut in_head: Option<usize> = None;
    for line in code.lines() {
        let t = line.trim_start();
        let indent = line.len() - t.len();
        let end = t.trim_end();
        if let Some(at) = skipping {
            if indent == at && t.starts_with('}') {
                skipping = None;
            }
            continue;
        }
        if let Some(at) = in_head {
            // A test item's first lines, up to its `{`, its `;`, or the `,`
            // that ends a field or an arm at its own indentation. A line
            // indented less is past it.
            if indent < at {
                in_head = None;
            } else {
                if end.ends_with('{') {
                    skipping = Some(at);
                    in_head = None;
                } else if end.ends_with(';') || (indent == at && end.ends_with(',')) {
                    in_head = None;
                }
                continue;
            }
        }
        if tests_only(end) {
            test_item = true;
            continue;
        }
        if test_item {
            if t.starts_with("#[") || t.starts_with("///") || t.starts_with("//") {
                continue;
            }
            test_item = false;
            if end.ends_with('{') {
                skipping = Some(indent);
            } else if !end.ends_with(';') && !end.ends_with(',') {
                in_head = Some(indent);
            }
            continue;
        }
        if line.starts_with('}') {
            function.clear();
        }
        if t.starts_with("//") {
            continue;
        }
        if let Some(f) = declares_fn(t) {
            function = f.to_string();
        }
        if let Some(name) = declares_static(t) {
            found.push(if function.is_empty() {
                name.to_string()
            } else {
                format!("{function}::{name}")
            });
        }
    }
    found
}

/// **Every production static in the workspace**, `(file under crates/,
/// name)`, once per declaration: read from
/// `vilago_core::test_support::production_sources_in`, which leaves out the
/// test modules, less the files only tests compile.
fn production_statics(crates: &Path) -> BTreeMap<(String, String), usize> {
    let mut found = BTreeMap::new();
    for (p, code) in vilago_core::test_support::production_sources_in(crates) {
        let file = p
            .strip_prefix(crates)
            .expect("under the crates directory")
            .display()
            .to_string();
        if test_only_file(&file) {
            continue;
        }
        for name in statics_in(&code) {
            *found.entry((file.clone(), name)).or_insert(0) += 1;
        }
    }
    found
}

/// **Every production static is on [`KEPT`] with its reason, or is
/// `Install`'s registry**, and every entry names a static that's there.
#[test]
fn every_production_static_is_kept_with_a_reason() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the crates directory");
    let mut found = production_statics(crates);
    assert!(
        found.len() > 50,
        "found {} statics: this test is blind",
        found.len()
    );
    let registry = (REGISTRY.0.to_string(), REGISTRY.1.to_string());
    assert_eq!(
        found.remove(&registry),
        Some(1),
        "Install's registry is where it was: {REGISTRY:?}"
    );
    let mut kept: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (file, name, why) in KEPT {
        assert!(
            !why.is_empty() && !why.contains('\n'),
            "{file} {name}: one short line of why"
        );
        *kept
            .entry((file.to_string(), name.to_string()))
            .or_insert(0) += 1;
    }
    let more = |a: &BTreeMap<(String, String), usize>, b: &BTreeMap<(String, String), usize>| {
        a.iter()
            .filter(|(k, n)| b.get(*k).copied().unwrap_or(0) < **n)
            .map(|((f, s), _)| format!("{f} {s}"))
            .collect::<Vec<_>>()
    };
    let unlisted = more(&found, &kept);
    assert!(
        unlisted.is_empty(),
        "statics in production code that aren't kept with a reason. State keyed \
         by home goes in Install::of(home).get::<YourState>() (AGENTS.md); one \
         that's process-wide goes on KEPT, with why: {unlisted:#?}"
    );
    let stale = more(&kept, &found);
    assert!(
        stale.is_empty(),
        "KEPT names statics that aren't there any more; take them off: {stale:#?}"
    );
}

/// **The reading finds a static wherever production code has one**, and
/// none in test code.
#[test]
fn the_reading_finds_production_statics_and_none_in_tests() {
    let code = r#"
use std::sync::Mutex;

/// A doc with static WORDS: in it.
static TOP: Mutex<u8> = Mutex::new(0);
pub(crate) static mut OPEN: u8 = 0;
// static COMMENTED: u8 = 0;

pub fn accessor() -> &'static Mutex<u8> {
    static INSIDE: Mutex<u8> = Mutex::new(0);
    &INSIDE
}

thread_local! {
    static SWITCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

tokio::task_local! {
    pub(crate) static DEADLINE: u64;
}

impl Thing {
    fn method(&self) {
        static IN_A_METHOD: u8 = 0;
    }
}

#[cfg(test)]
static STAND_IN: Mutex<u8> = Mutex::new(0);

#[cfg(any(test, feature = "test-support"))]
fn test_map() -> &'static Mutex<u8> {
    static M: Mutex<u8> = Mutex::new(0);
    &M
}

#[cfg(test)]
#[allow(clippy::type_complexity)]
static LONG: std::sync::LazyLock<
    Mutex<u8>,
> = std::sync::LazyLock::new(Default::default);

fn after() {
    #[cfg(test)]
    let stand_in = STAND_IN
        .lock();
    #[test]
    fn a_test() {
        static IN_A_TEST: u8 = 0;
    }
    static AFTER_THE_TESTS: u8 = 0;
}

struct Fields {
    #[cfg(test)]
    tools: Mutex<u8>,
    #[cfg(test)]
    long: Mutex<
        u8,
    >,
    live: Mutex<u8>,
}

static AFTER_THE_FIELDS: u8 = 0;

static LAST: u8 = 0;
"#;
    assert_eq!(
        statics_in(code),
        [
            "TOP",
            "OPEN",
            "accessor::INSIDE",
            "SWITCH",
            "DEADLINE",
            "method::IN_A_METHOD",
            "after::AFTER_THE_TESTS",
            "AFTER_THE_FIELDS",
            "LAST"
        ]
    );
}
