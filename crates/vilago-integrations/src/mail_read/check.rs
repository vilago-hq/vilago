//! **A new mxr, run as mail runs it, before anything else does** (#2025).
//!
//! The person, 2026-11-25: "add all the tools installed by mise to the
//! nightly update", mxr included. Until then a bump of mxr was an edit
//! somebody read, with the by-hand tests against the real mxr run on it; now
//! each release is fetched at night, so those tests' substance is this
//! check, which the update runs on each new mxr, confined, with no network,
//! writing only its own folder. One that fails is refused, and the one
//! before kept. In order:
//! - **its config, read as ours**: `mxr config show` lists our account, each
//!   of [`super::MXR_OFF`] off, no LLM override, and nothing else on that
//!   isn't on the allowlist (`mxr_quiet_problems`), so what a new release
//!   turns on by default stops it here;
//! - **a reader on mxr's own fake source**, as the harness starts one: it
//!   takes the harness's handshake -- a `DeclareClient` at the IPC protocol
//!   its release speaks, from 0.6.235 (`super::Handshake`; #2041) -- answers `Ping` and
//!   `ListAccounts`, syncs when asked -- done, by
//!   `GetSyncStatus`, before anything reads what it wrote (#2045) -- and a
//!   search lists its made-up mail with envelopes, through the same code the
//!   tools read with ([`super::search_json_in`]); **a message it lists is
//!   read** as `read_mail` reads one, by `GetBody` ([`super::read_in`];
//!   #2045);
//! - **the cursor #2021's guard puts back**: the guard's own reads and writes
//!   of `accounts.sync_cursor` in the store it made ([`super::copying`]),
//!   with the reader running -- one from what's there changes it, one from
//!   anything else doesn't. **Only in a store of the check's own** (#2045):
//!   plain files in its folder, opened without following a link, by a
//!   thread confined to that folder, and the account's row the one the
//!   store made for the check's address ([`keeps_the_cursor`]);
//! - **its search on a store whose index must be rebuilt** (#2057): the
//!   daemon started again on its own store, its mail there and its index
//!   gone, as `mxr doctor --reindex` leaves it, must answer a search within
//!   [`REBUILT_WITHIN`]. From 0.6.195 a stdio daemon never rebuilds, and
//!   every store an older mxr made would search "limited" for good;
//! - **Disconnect's purge** (#2045): the account purged by a daemon of the
//!   purge's own, as a Disconnect does it ([`super::purge_in`]) -- mxr must
//!   answer `RemoveAccountConfig`, and say it went through;
//! - **the send instance**: made, started and sending through mxr's own fake
//!   provider ([`crate::mail_send::check_send_instance`]).
//!
//! MEASURED with mxr 0.6.160 in the image, with no network, 2026-11-25: the
//! whole of it in about 7 s; the made-up mailbox is 55 messages, and its
//! cursor `fake-synced`. With #2045's, a message read and a purge, 7.1 s
//! (2026-11-26).
//!
//! **What it can't catch**: anything of Gmail's or iCloud's own -- IMAP, the
//! Gmail cursor's shape the guard judges (`copying::judge`), SMTP -- nor
//! what a new release does to a store an older one made: it makes its own.
//! That is caught after, on the real store, where mail's reader is started
//! on the new mxr and watched, and one that can't run there is held back
//! from (`mail_read::restart_on_a_new_mxr`; #2045).

use super::{
    config_is_ours, config_shown, copying, daemon_config, daemon_env, dirs, handshake_for,
    harness_file, mxr_lease, mxr_quiet_problems, purge_in, read_in, search_json_in, tail_of,
    Account, Conn, Owed, Req, Source, Starting, EVERY_MESSAGE,
};
use anyhow::{bail, Context as _, Result};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, Instant};

/// The check's one account, as mxr keys it, and its address.
const KEY: &str = "check";
const EMAIL: &str = "check@example.com";

/// **How long the new store may take to open**: MEASURED 2.7 s and 3.4 s
/// with no network, in the image; a first open of a store of mail is
/// minutes (`FIRST_OPEN_WITHIN`), this one has none.
const OPENS_WITHIN: Duration = Duration::from_secs(120);

/// **How long its made-up mail may take to come in**: MEASURED 0.35 s.
const MAIL_WITHIN: Duration = Duration::from_secs(30);

/// **Check the mxr at `mxr`** in `dir`, every command confined by
/// `sandbox`, which grants it `dir` and no network. See the module doc.
pub fn check_new_mxr(mxr: &Path, dir: &Path, sandbox: &vilago_sandbox::BuiltSandbox) -> Result<()> {
    let account = Account {
        key: KEY.into(),
        email: EMAIL.into(),
        source: Source::Fake,
    };
    let home = dir.join("read");
    reads(mxr, dir, &home, &account, sandbox).context("as mail's reader")?;
    purge_in(
        mxr,
        &dirs(&home),
        &[Owed::of(&account)],
        &Starting::default(),
        Some(sandbox),
    )
    .context("as Disconnect's purge")?;
    crate::mail_send::check_send_instance(mxr, &dir.join("send"), sandbox)
        .context("as the send instance")
}

/// **Its config, then a reader on the fake source, then the guard's
/// cursor**, in `home`, a stand-in for an install's, in the check's folder
/// `dir`.
fn reads(
    mxr: &Path,
    dir: &Path,
    home: &Path,
    account: &Account,
    sandbox: &vilago_sandbox::BuiltSandbox,
) -> Result<()> {
    let d = dirs(home);
    for p in [&d.config, &d.data, &d.run] {
        std::fs::create_dir_all(p).with_context(|| format!("making {}", p.display()))?;
    }
    let accounts = [account.clone()];
    vilago_core::atomic::write_private(&d.config.join("config.toml"), &daemon_config(&accounts))?;
    mxr_lease(&d.data)?;
    let env = daemon_env(&d);
    let shown = config_shown(mxr, &env, sandbox)?;
    config_is_ours(&shown, &[KEY]).context("it didn't read its config as written")?;
    let on = mxr_quiet_problems(&shown);
    if !on.is_empty() {
        bail!(
            "it reads our config with more on than we turn on: {}",
            on.join("; ")
        );
    }
    let shake = handshake_for(mxr, &env, sandbox)?;
    let stderr_at = d.harness.join("mxr.stderr");
    session(mxr, &env, sandbox, shake, &stderr_at, |conn| {
        serves(dir, home, conn)
    })?;
    // **Its search, on a store whose index must be rebuilt** (j2 on
    // #2057): every store an older mxr made is one, the first time a newer
    // one opens it. Its index gone, as `mxr doctor --reindex` leaves it,
    // its mail still there, and the daemon started again. **Removed by a
    // thread confined to the check's folder**, as the guard's writes are
    // ([`keeps_the_cursor`]): the mxr being checked could have put a link
    // where its folders were.
    let index = d.data.join(SEARCH_INDEX);
    confined_to(dir, || match std::fs::remove_dir_all(&index) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("removing {}", index.display())),
    })?;
    session(mxr, &env, sandbox, shake, &stderr_at, |conn| {
        searches_after_a_reindex(conn)
    })
}

/// **Its index's folder**, in its store's (`mxr doctor --reindex` removes
/// it, and says to restart).
const SEARCH_INDEX: &str = "search_index";

/// **How long its search may stay limited, its index gone**: MEASURED on
/// 1,330 and 35,000 messages, mxr's socket daemon rebuilds in 30 s and
/// 21 s, and a stdio 0.6.231 or 0.6.251 never does; 0.6.160 answers at
/// once. The check's store is 55.
const REBUILT_WITHIN: Duration = Duration::from_secs(120);

/// [`REBUILT_WITHIN`], or a stand-in test's, on its thread.
fn rebuilt_within() -> Duration {
    #[cfg(test)]
    if let Some(d) = tests::REBUILT_WITHIN_HERE.with(std::cell::Cell::get) {
        return d;
    }
    REBUILT_WITHIN
}

/// **A search answers within [`REBUILT_WITHIN`]**, over `conn`, to a
/// daemon on a store whose index must be rebuilt. One mxr refuses as its
/// index can't answer -- its code, [`super::SEARCH_INDEX_UNAVAILABLE`],
/// not its words -- is asked again; past the bound it's refused. MEASURED,
/// on j9's kept 0.6.160 stores (#2057): from 0.6.195, mxr's stdio daemon
/// never runs the rebuild that ends "limited while the index is
/// rebuilding" (only its socket daemon's startup does), so on every store
/// an older one made, the harness's searches would fail for good.
fn searches_after_a_reindex(conn: &Conn) -> Result<()> {
    conn.ask_within(&Req::Ping, OPENS_WITHIN)
        .context("its daemon didn't come up again")?;
    let listed = conn.ask(&Req::ListAccounts)?;
    let id = listed["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a["key"] == KEY)
        .and_then(|a| a["account_id"].as_str())
        .map(str::to_string)
        .context("its daemon doesn't list the account it was given, started again")?;
    let within = rebuilt_within();
    let until = Instant::now() + within;
    loop {
        match search_json_in(conn, &id, EVERY_MESSAGE, 5) {
            Ok(_) => return Ok(()),
            Err(e) => match super::search_unavailable(&e) {
                Some(_) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(500));
                }
                Some(said) => bail!(
                    "its search stays limited on a store whose index must be rebuilt, as every \
                     store an older mxr made is when it first opens it, {} s after it started \
                     again: {said}",
                    within.as_secs()
                ),
                None => return Err(e.context("a search, its index gone and started again")),
            },
        }
    }
}

/// **One daemon session**: `mxr daemon --stdio` with `env`, confined by
/// `sandbox`, its stderr to `stderr_at`, the handshake `shake`, then `f`
/// over its connection; then its stdin closed, which ends it. What `f`
/// came to, with the last of what it said where `f` failed.
fn session<T>(
    mxr: &Path,
    env: &[(&str, std::ffi::OsString)],
    sandbox: &vilago_sandbox::BuiltSandbox,
    shake: super::Handshake,
    stderr_at: &Path,
    f: impl FnOnce(&Conn) -> Result<T>,
) -> Result<T> {
    use std::os::unix::process::CommandExt as _;
    let stderr = harness_file(stderr_at)?;
    let mut cmd = std::process::Command::new(mxr);
    cmd.args(["daemon", "--stdio"])
        .env_clear()
        .envs(env.iter().cloned())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(stderr)
        .process_group(0);
    sandbox.confine(&mut cmd);
    let mut child = crate::mail_send::Reaped(cmd.spawn().context("starting its daemon")?);
    let (Some(stdin), Some(stdout)) = (child.0.stdin.take(), child.0.stdout.take()) else {
        bail!("its daemon started without its pipes");
    };
    let conn = Conn::over(stdout, stdin);
    let served = conn
        .shake(shake, OPENS_WITHIN)
        .context("its daemon didn't come up")
        .and_then(|()| f(&conn));
    // Its stdin closed, a stdio daemon ends; then its group is killed with
    // it ([`crate::mail_send::Reaped`]).
    drop(conn);
    let until = Instant::now() + Duration::from_secs(10);
    while matches!(child.0.try_wait(), Ok(None)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(child);
    served.map_err(|e| {
        let said = tail_of(stderr_at, 4 << 10);
        let last: Vec<&str> = said.lines().rev().take(3).collect();
        if last.is_empty() {
            e
        } else {
            let last: Vec<&str> = last.into_iter().rev().collect();
            e.context(format!("its daemon said: {}", last.join(" ")))
        }
    })
}

/// **The reader's requests, answered, and the guard's cursor kept**, over
/// `conn`, to a daemon whose store is `home`'s, in the check's folder `dir`.
fn serves(dir: &Path, home: &Path, conn: &Conn) -> Result<()> {
    conn.ask_within(&Req::Ping, OPENS_WITHIN)
        .context("its daemon didn't come up")?;
    let listed = conn.ask(&Req::ListAccounts)?;
    let id = listed["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a["key"] == KEY)
        .and_then(|a| a["account_id"].as_str())
        .map(str::to_string)
        .context("its daemon doesn't list the account it was given")?;
    conn.ask(&Req::SyncNow { account_id: &id })
        .context("it didn't sync when asked")?;
    synced(conn, &id)?;
    // Its mail, as a search lists it once the sync is done.
    let until = Instant::now() + MAIL_WITHIN;
    let message_id = loop {
        let found: Value = serde_json::from_str(&search_json_in(conn, &id, EVERY_MESSAGE, 5)?)?;
        if let Some(first) = found["results"].as_array().and_then(|r| r.first()) {
            if first["date"].as_str().is_none_or(str::is_empty) {
                bail!("a search lists mail with no date: {first}");
            }
            break first["message_id"].as_str().unwrap_or_default().to_string();
        }
        if Instant::now() >= until {
            bail!(
                "a search lists none of its made-up mail after {} s",
                MAIL_WITHIN.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    reads_a_message(conn, &id, &message_id)?;
    keeps_the_cursor(dir, home, &id)?;
    conn.ask(&Req::GetSyncStatus { account_id: &id })
        .context("GetSyncStatus, after the guard's write")?;
    Ok(())
}

/// **The sync asked for, done** (#2045), by `GetSyncStatus`: a success
/// recorded, and none in progress. `SyncNow` answers as the sync starts,
/// and its mail can be listed before it ends, so the guard's look waits for
/// this: a good mxr that writes its cursor last would otherwise fail, and
/// be recorded as never to be tried again. MEASURED with mxr 0.6.160 in
/// the image, 2026-11-26: its status said "Stored 55 messages" with
/// `sync_in_progress` still true and `last_success_at` null, then the
/// cursor `synced`, `last_success_at` set and `sync_in_progress` false, a
/// second later.
fn synced(conn: &Conn, id: &str) -> Result<()> {
    let until = Instant::now() + MAIL_WITHIN;
    loop {
        let st = conn
            .ask(&Req::GetSyncStatus { account_id: id })
            .context("GetSyncStatus")?;
        let sync = &st["sync"];
        if !sync.is_object() {
            bail!("GetSyncStatus answers no sync status: {st}");
        }
        if sync["last_success_at"].is_string() && sync["sync_in_progress"] != true {
            return Ok(());
        }
        if Instant::now() >= until {
            bail!(
                "its sync isn't done after {} s, by GetSyncStatus: {sync}",
                MAIL_WITHIN.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// **A message it listed, read as `read_mail` reads one** (#2045): its
/// envelope, then its body, through [`read_in`], with some text in it. A
/// release that breaks `GetBody` -- or renames its parts -- would pass every
/// other check here, and fail every read after. MEASURED with mxr 0.6.160 in
/// the image: each made-up message has a plain part ("Full body content
/// for: Weekly sync agenda. …").
fn reads_a_message(conn: &Conn, id: &str, message_id: &str) -> Result<()> {
    let read = read_in(conn, id, message_id)
        .map_err(|e| e.context("read_mail couldn't read a message it listed"))?;
    if read.starts_with("There is no message") || read.contains("is not a message id") {
        bail!(
            "read_mail couldn't read a message it listed: {}",
            vilago_core::text::one_line(&read, 200)
        );
    }
    if read.ends_with("(no text)") {
        bail!("read_mail read a message it listed, and found no text in it");
    }
    Ok(())
}

/// **#2021's guard can still read and put back a cursor** in the store the
/// daemon made, by the guard's own reads and writes: one swapped from what
/// is there changes it, one from anything else doesn't, and what was there
/// goes back.
///
/// **Only in a store of the check's own** (#2045). These are the harness's
/// reads and writes, of a folder the mxr being checked could write. One that
/// put a link where its store was would have had them land on the person's
/// store, and a sync between two of them would leave the made-up cursor
/// there. So: they're made on a thread of their own, confined to the
/// check's folder `dir` -- so a link that's swapped in between a look and an
/// open is refused too, by the kernel -- the store and its `-wal`, `-shm`
/// and `-journal` are plain files of the check's own, opened without
/// following a link ([`copying::Store::Check`]), and the account's row is
/// the one the check's store made for the check's address.
fn keeps_the_cursor(dir: &Path, home: &Path, id: &str) -> Result<()> {
    confined_to(dir, || {
        let at = copying::Store::Check { within: dir };
        if copying::row_email(home, at, id)?.as_deref() != Some(EMAIL) {
            bail!("the account it lists isn't the one its store made for the check");
        }
        let (held, _) = copying::stored_cursor_in(home, at, id)
            .context("the guard couldn't read its cursor")?
            .context("it keeps no cursor after a sync, where the guard reads one")?;
        let made_up = r#"{"vilago":"the tool update's check"}"#;
        if copying::put_back_in(home, at, id, made_up, "not what it holds")? {
            bail!("the guard's write went through from a cursor that wasn't there");
        }
        if !copying::put_back_in(home, at, id, made_up, &held)? {
            bail!("the guard couldn't put a cursor back in its store");
        }
        if !copying::put_back_in(home, at, id, &held, made_up)? {
            bail!("the guard couldn't put its cursor back as it was");
        }
        Ok(())
    })
}

/// **`f`, on a thread of its own, confined to the folder `dir`** (#2045):
/// it can read and write beneath `dir`, and nothing else, whatever a path
/// it opens resolves to. Landlock confines the thread that asks
/// ([`vilago_sandbox::BuiltSandbox::apply_to_self`]), and this one ends with
/// `f`: no other thread of the harness's is touched.
fn confined_to<T: Send>(dir: &Path, f: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|s| {
        s.spawn(|| {
            vilago_sandbox::Sandbox::new()
                .rw_dir_exact(dir)
                .build()
                .and_then(|b| b.apply_to_self())
                .context("confining the guard's look to the check's folder")?;
            f()
        })
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the guard's look panicked")))
    })
}

/// **A stand-in mxr, as 0.6.160 was measured doing what the check asks**
/// (#2025), for this crate's tests and the nightly update's: `--version`;
/// `config show` prints the config it reads as JSON; `daemon --stdio` makes
/// a store whose `accounts` rows have an `email` and a `sync_cursor`,
/// answers `Ping`, `ListAccounts`, `SyncNow` -- after which a search lists
/// one message, and its cursor is `fake-synced` -- `Search`, `GetEnvelope`,
/// `GetBody`, `GetSyncStatus` (`last_success_at` once a sync is done, and
/// `sync_in_progress` while one runs) and `RemoveAccountConfig`; `compose`
/// prints its send's JSON. And as `how` says: `good` is that; `turns-on`
/// reads a switch of its own on, `telemetry`; `llm-on` reads ours on;
/// `no-mail` makes up none; `no-status` ends at `GetSyncStatus`, as mxr
/// does at a request it can't decode; `no-cursor` keeps its cursor in a
/// column the guard doesn't know; `no-send` can't send. And (#2045):
/// `cursor-last` lists its mail at once but writes its cursor a second
/// later, its status saying the sync runs till then; `no-body` ends at
/// `GetBody`, and `renamed-body` answers it with its text in a part of
/// another name; `no-purge` refuses `RemoveAccountConfig`; `other-row` lists,
/// for its account, a row it didn't make for it, another address's;
/// `plants-link=<path>`, once synced, puts a link to `<path>` where its
/// store was; `fails-on-the-store` passes the check but its daemon fails
/// on any store not in a check's folder (`.tool-check`), and `migrates`
/// marks that store as migrated first, which every other stand-in then
/// refuses to open. Each daemon's binary is noted in `started-by` in its
/// store's folder. **Its index** is `search_index` in its store's folder,
/// made as it starts, and its mail is kept across a restart (`synced`).
/// `stays-rebuilding` is 0.6.195 and later on a store whose index must be
/// rebuilt -- its mail there, its index gone -- answering every search with
/// 0.6.251's refusal, code `search_index_unavailable`, for good;
/// `rebuilding-on-the-store` does so on any store not in a check's
/// folder. **On IPC protocol 34, as mxr is from 0.6.255** (#2041): it
/// says it's 0.6.259, and refuses any request before a `DeclareClient` of
/// `cli` at protocol 34 from a `cli` source, then ends, as 0.6.259 does;
/// `protocol-32` is 0.6.251, `protocol-33` 0.6.253, `protocol-35` 0.6.284
/// and `protocol-36` 0.6.312 (#2201), each wanting its own; `protocol-25` is
/// 0.6.160, which has no such request and ends at one it can't decode;
/// `protocol-37` says it's 0.6.400 and wants 37, a protocol past what the
/// harness knows. Needs python3 3.11 or later, for `tomllib`.
#[cfg(any(test, feature = "test-support"))]
pub fn standin_mxr(how: &str) -> String {
    const PY: &str = r#"
import json, os, sqlite3, struct, sys, time, tomllib
how, args, me = sys.argv[1], sys.argv[2:-1], sys.argv[-1][len("--from="):]
how, _, arg = how.partition("=")
cfg = tomllib.load(open(os.path.join(os.environ["MXR_CONFIG_DIR"], "config.toml"), "rb"))
if args[:2] == ["config", "show"]:
    if how == "turns-on":
        cfg["telemetry"] = {"enabled": True}
    if how == "llm-on":
        cfg["llm"]["enabled"] = True
    print(json.dumps(cfg))
    sys.exit(0)
if args[:1] == ["compose"]:
    if how == "no-send":
        print("error: no send provider for this account", file=sys.stderr)
        sys.exit(1)
    print(json.dumps({"action": "send", "subject": "made up"}, indent=2))
    sys.exit(0)
if args[:2] != ["daemon", "--stdio"]:
    sys.exit(2)
data = os.environ["MXR_DATA_DIR"]
store = os.path.join(data, "mxr.db")
open(os.path.join(data, "started-by"), "a").write(me + "\n")
if how in ("fails-on-the-store", "migrates") and "/.tool-check/" not in data:
    if how == "migrates":
        open(os.path.join(data, "migrated"), "w").write("by a newer mxr")
    print("error: migration 42 of the store failed", file=sys.stderr)
    sys.exit(1)
if how != "migrates" and os.path.exists(os.path.join(data, "migrated")):
    print("error: the store was made by a newer mxr", file=sys.stderr)
    sys.exit(1)
db = sqlite3.connect(store)
col = "cursor" if how == "no-cursor" else "sync_cursor"
db.execute("CREATE TABLE IF NOT EXISTS accounts (id TEXT PRIMARY KEY, email TEXT, %s TEXT, created_at INTEGER)" % col)
keys = list(cfg.get("accounts", {}))
for k in keys:
    db.execute("INSERT OR IGNORE INTO accounts (id, email, created_at) VALUES (?, ?, 1795664897)", ("acc-" + k, cfg["accounts"][k].get("email", "")))
if how == "other-row":
    db.execute("INSERT OR IGNORE INTO accounts (id, email, %s, created_at) VALUES (?, ?, ?, 1795664000)" % col, ("acc-real", "yuki@example.com", "real-cursor"))
db.commit()
index = os.path.join(data, "search_index")
mail_at = os.path.join(data, "synced")
stale = os.path.exists(mail_at) and not os.path.isdir(index)
rebuilding = (how == "stays-rebuilding" and stale) or (how == "rebuilding-on-the-store" and "/.tool-check/" not in data)
if not rebuilding:
    os.makedirs(index, exist_ok=True)
listed = lambda k: "acc-real" if how == "other-row" else "acc-" + k
i, o = sys.stdin.buffer, sys.stdout.buffer
proto = {"protocol-25": 25, "protocol-32": 32, "protocol-33": 33, "protocol-35": 35, "protocol-36": 36, "protocol-37": 37}.get(how, 34)
declared = proto < 32
synced = os.path.exists(mail_at)
synced_at = None
MSG = "0b5c7a1e-0000-4000-8000-000000000001"
acct = None
def cursor_now():
    global synced_at
    db.execute("UPDATE accounts SET %s = ? WHERE id = ?" % col, ("fake-synced", acct))
    db.commit()
    synced_at = None
while True:
    h = i.read(4)
    if len(h) < 4:
        break
    f = json.loads(i.read(struct.unpack(">I", h)[0]))
    p = f["payload"]
    cmd = p["cmd"]
    if cmd == "DeclareClient" and proto < 32:
        break
    if not declared:
        ok = cmd == "DeclareClient" and p.get("kind") == f.get("source") == "cli" and p.get("protocol_version") == proto
        if ok:
            declared = True
            r = {"type": "Response", "status": "Ok", "data": {"kind": "Ack"}}
        else:
            r = {"type": "Response", "status": "Error", "kind": "unsupported", "message": "send DeclareClient with matching source and IPC protocol %d before ordinary requests" % proto}
        b = json.dumps({"id": f["id"], "payload": r}).encode()
        o.write(struct.pack(">I", len(b)) + b)
        o.flush()
        if ok:
            continue
        break
    if synced_at is not None and time.time() - synced_at >= 1.0:
        cursor_now()
    err = None
    if cmd == "ListAccounts":
        d = {"kind": "Accounts", "accounts": [{"key": k, "account_id": listed(k)} for k in keys]}
    elif cmd == "SyncNow":
        synced = how != "no-mail"
        if synced:
            open(mail_at, "w").write("its mail")
        acct = p["account_id"]
        if how == "cursor-last":
            synced_at = time.time()
        else:
            cursor_now()
        if how == "plants-link":
            os.rename(store, store + ".mine")
            os.symlink(arg, store)
        d = {"kind": "Ack"}
    elif cmd == "Search" and rebuilding:
        err = {"type": "Response", "status": "Error", "kind": "unsupported", "code": "search_index_unavailable", "retryable": False,
               "message": "Search is limited while the index is rebuilding: subject, sender and preview only. This query uses %s, which limited search cannot run. Full search returns when the rebuild finishes." % p["query"]}
    elif cmd == "Search":
        found = [{"message_id": MSG, "account_id": p["account_id"]}] if synced else []
        d = {"kind": "SearchResults", "results": found, "total": len(found)}
    elif cmd == "GetEnvelope":
        d = {"kind": "Envelope", "envelope": {"account_id": acct, "from": {"email": "a@example.com"}, "subject": "made up", "date": "2026-11-25T00:00:00+00:00"}}
    elif cmd == "GetBody":
        if how == "no-body":
            break
        part = "body_text" if how == "renamed-body" else "text_plain"
        d = {"kind": "Body", "body": {part: "Made up, for the check.", "attachments": []}}
    elif cmd == "GetSyncStatus":
        if how == "no-status":
            break
        busy = synced_at is not None
        d = {"kind": "SyncStatus", "sync": {"last_success_at": None if busy or acct is None else "2026-11-25T00:00:00+00:00", "sync_in_progress": busy}}
    elif cmd == "RemoveAccountConfig":
        ok = p["key"] in keys and how != "no-purge"
        d = {"kind": "AccountOperation", "result": {"ok": ok, "summary": "Removed account" if ok else "Failed to remove account"}}
    else:
        d = {"kind": "Pong"}
    b = json.dumps({"id": f["id"], "payload": err or {"type": "Response", "status": "Ok", "data": d}}).encode()
    o.write(struct.pack(">I", len(b)) + b)
    o.flush()
"#;
    assert!(!PY.contains('\''), "the stand-in is one shell word");
    let version = match how {
        "protocol-25" => "0.6.160",
        "protocol-32" => "0.6.251",
        "protocol-33" => "0.6.253",
        "protocol-35" => "0.6.284",
        "protocol-36" => "0.6.312",
        "protocol-37" => "0.6.400",
        _ => "0.6.259",
    };
    format!(
        "#!/bin/sh\n\
         [ \"$1\" = --version ] && {{ echo 'mxr {version} (Mixer)'; exit 0; }}\n\
         exec python3 -c '{PY}' '{how}' \"$@\" \"--from=$0\"\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// A stand-in's check waits this long, not [`REBUILT_WITHIN`],
        /// for its search on a store whose index must be rebuilt.
        pub(super) static REBUILT_WITHIN_HERE: std::cell::Cell<Option<Duration>> =
            const { std::cell::Cell::new(None) };
    }

    /// `how`'s stand-in mxr in a folder of its own, a check's folder beside
    /// it, and the sandbox a check would give it: its folder written, no
    /// network.
    fn a_check(
        how: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        vilago_sandbox::BuiltSandbox,
    ) {
        REBUILT_WITHIN_HERE.with(|c| c.set(Some(Duration::from_secs(3))));
        let d = vilago_core::test_support::scratch(&format!("vilago-mxr-check-{how}"));
        let mxr = d.join("bin").join("mxr");
        std::fs::create_dir_all(mxr.parent().unwrap()).unwrap();
        vilago_core::test_support::write_script(&mxr, &standin_mxr(how)).unwrap();
        let dir = d.join("check");
        std::fs::create_dir_all(&dir).unwrap();
        let sandbox = crate::calendar::tool_sandbox(&mxr, &[&dir], &[], false)
            .unwrap()
            .build()
            .unwrap();
        (mxr, dir, sandbox)
    }

    /// **An mxr that does what mail does with it passes** (#2025), and
    /// leaves the guard's cursor as it found it.
    #[test]
    fn an_mxr_that_reads_keeps_the_cursor_and_sends_passes() {
        let (mxr, dir, sandbox) = a_check("good");
        check_new_mxr(&mxr, &dir, &sandbox).unwrap();
        let home = dir.join("read");
        let (cursor, _) = copying::stored_cursor(&home, "acc-check").unwrap().unwrap();
        assert_eq!(cursor, "fake-synced");
    }

    /// **An mxr before IPC protocol 32 is sent no handshake** (#2041 step
    /// 8): 0.6.160 has no `DeclareClient`, and a request it can't decode
    /// ends its daemon. One from 0.6.235 on is sent it first, the good
    /// stand-in's case above.
    #[test]
    fn an_mxr_before_protocol_32_is_sent_no_handshake() {
        let (mxr, dir, sandbox) = a_check("protocol-25");
        check_new_mxr(&mxr, &dir, &sandbox).unwrap();
    }

    /// **Each mxr is declared to at its own protocol** (#2041): 0.6.251 at
    /// 32, 0.6.253 at 33 -- refused the 32 the harness spoke until now, the
    /// night of 1 Dec -- the fixed 0.6.259 at 34 (the good stand-in, above),
    /// and 0.6.284 at 35 and 0.6.312 at 36 (#2201), each passing the whole
    /// check.
    #[test]
    fn each_mxr_is_declared_to_at_its_own_protocol() {
        for how in ["protocol-32", "protocol-33", "protocol-35", "protocol-36"] {
            let (mxr, dir, sandbox) = a_check(how);
            check_new_mxr(&mxr, &dir, &sandbox).unwrap_or_else(|e| panic!("{how}: {e:#}"));
        }
    }

    /// **One that writes its cursor last passes too** (#2045): its mail is
    /// listed as the sync starts, and its cursor kept only as the sync
    /// ends, a second later. The guard's look waits for the sync to be
    /// done, or a good mxr would fail, and be recorded as never to be tried
    /// again.
    #[test]
    fn an_mxr_that_writes_its_cursor_last_passes() {
        let (mxr, dir, sandbox) = a_check("cursor-last");
        check_new_mxr(&mxr, &dir, &sandbox).unwrap();
    }

    /// **And each way one doesn't is refused, saying which** (#2025): a
    /// switch on that we don't turn on, one of ours read on, no mail, no
    /// sync status, a cursor the guard can't read, no send. **And what
    /// reading and Disconnect ask** (#2045): a message's body, as
    /// `read_mail` asks for it, and an account's purge. **And an account
    /// that isn't the check's**: a row the check's store didn't make for it.
    #[test]
    fn an_mxr_that_doesnt_is_refused_saying_why() {
        for (how, says) in [
            ("turns-on", "more on than we turn on: on in what mxr read, and not on the allowlist: [\"telemetry.enabled\"]"),
            ("llm-on", "llm.enabled is not off"),
            ("no-mail", "a search lists none of its made-up mail"),
            ("no-status", "GetSyncStatus"),
            ("no-cursor", "the guard couldn't read its cursor"),
            ("no-send", "as the send instance: compose didn't send"),
            ("no-body", "read_mail couldn't read a message it listed"),
            ("renamed-body", "read_mail read a message it listed, and found no text in it"),
            ("no-purge", "mxr didn't purge check: Failed to remove account"),
            ("other-row", "the account it lists isn't the one its store made for the check"),
            ("protocol-37", "send DeclareClient with matching source and IPC protocol 37"),
            ("stays-rebuilding", "its search stays limited on a store whose index must be rebuilt"),
        ] {
            let (mxr, dir, sandbox) = a_check(how);
            let e = format!("{:#}", check_new_mxr(&mxr, &dir, &sandbox).unwrap_err());
            assert!(e.contains(says), "{how}: {e}");
        }
    }

    /// **A store planted as a link isn't written through** (#2045): an mxr
    /// that puts a link to another store where its own was -- the
    /// person's, in `mail/data` -- is refused, and that store is as it was,
    /// to the byte. The guard's reads and writes of the check's store are
    /// by the harness, unconfined but for that thread's own sandbox, after
    /// the unchecked mxr could write its folder.
    #[test]
    fn a_store_planted_as_a_link_is_refused_and_the_real_one_untouched() {
        let d = vilago_core::test_support::scratch("vilago-mxr-check-link");
        let real = d.join("real").join("mxr.db");
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        {
            let db = rusqlite::Connection::open(&real).unwrap();
            db.execute_batch(
                "CREATE TABLE accounts (id TEXT PRIMARY KEY, email TEXT, sync_cursor TEXT, \
                 created_at INTEGER); INSERT INTO accounts VALUES ('acc-check', \
                 'yuki@example.com', 'real-cursor', 1795664000);",
            )
            .unwrap();
        }
        let before = std::fs::read(&real).unwrap();
        let mxr = d.join("bin").join("mxr");
        std::fs::create_dir_all(mxr.parent().unwrap()).unwrap();
        let how = format!("plants-link={}", real.display());
        vilago_core::test_support::write_script(&mxr, &standin_mxr(&how)).unwrap();
        let dir = d.join("check");
        std::fs::create_dir_all(&dir).unwrap();
        let sandbox = crate::calendar::tool_sandbox(&mxr, &[&dir], &[], false)
            .unwrap()
            .build()
            .unwrap();
        let e = format!("{:#}", check_new_mxr(&mxr, &dir, &sandbox).unwrap_err());
        assert!(
            e.contains("is a link, not a file of the check's own"),
            "{e}"
        );
        assert_eq!(
            std::fs::read(&real).unwrap(),
            before,
            "the real store was written"
        );
    }

    /// **A real mxr takes the check**, where `VILAGO_CHECK_MXR` names one:
    /// MEASURED with 0.6.160 in the image, with no network. None is where
    /// the suite runs, and the gate's image has too old a glibc for it, so
    /// it's run by hand.
    #[test]
    #[ignore = "needs a real mxr, named by VILAGO_CHECK_MXR"]
    fn a_real_mxr_takes_the_check() {
        let mxr = std::path::PathBuf::from(std::env::var_os("VILAGO_CHECK_MXR").expect("an mxr"));
        let dir = vilago_core::test_support::scratch("vilago-mxr-check-real");
        let sandbox = crate::calendar::tool_sandbox(&mxr, &[&dir], &[], false)
            .unwrap()
            .build()
            .unwrap();
        let t = Instant::now();
        check_new_mxr(&mxr, &dir, &sandbox).unwrap();
        println!("checked in {:?}", t.elapsed());
    }
}
