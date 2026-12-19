//! **When mxr copies a Gmail mailbox again, and the guard that keeps it
//! from starting** (#2012).
//!
//! MEASURED with mxr 0.6.160 against a stand-in Gmail with made-up mail, on
//! build, 2026-11-25 (`logs/j9/m2012/lab`):
//! - **A folder list cut short is taken as whole.** When the server ends the
//!   connection, or says `BYE`, partway through a `LIST`, mxr's list ends
//!   there with no error. Without All Mail listed, it logs "Gmail IMAP
//!   extension advertised but no All Mail folder was discovered; falling back
//!   to folder sync", copies each folder it did list -- mail it already holds,
//!   under new ids, so a search lists it twice -- and keeps a cursor of those
//!   folders in place of All Mail's. Its status says `healthy`, with no error.
//! - **The next sync copies the whole mailbox again**, oldest first. With no
//!   All Mail cursor it logs "No existing Gmail All Mail cursor found;
//!   starting canonical All Mail backfill", and each sync takes the next 500
//!   of All Mail's UIDs. Mail that comes in meanwhile is fetched only once
//!   it's through: about 20 hours on base, three times since October.
//! - **The sign is the cursor's summary in mxr's status**: `… backfill_mailbox=
//!   <All Mail> next_uid=N end_uid=M` while it copies, a first copy too
//!   ([`backfill`]). The harness reads it before each sync ([`look`]).
//! - **Putting the last All Mail cursor back stops it** ([`guard`]): done in
//!   mxr's store between the cut-short list's sync and the next, with mxr
//!   running, the next sync was an ordinary one, and new mail came in at
//!   once. A stdio daemon syncs only when the harness asks, so there is
//!   always that moment.
//!
//! What the harness keeps of it is in `<home>/mail/copying.json`, beside
//! mxr's folders, which no turn is granted and mxr can't write: per account,
//! when it was last caught up, since when mail may be missing, the last All
//! Mail cursor, and what its person is still to be told. A cursor names a
//! folder and UIDs, never mail.

use super::{dirs, readers, Conn, Req, STORE_DB};
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use vilago_core::HumanId;

/// The harness's record, in the daemon's harness-only folder.
const KEPT: &str = "copying.json";

/// The most of it read.
const KEPT_MAX: u64 = 1 << 20;

/// **How many times a day one account's cursor is put back**, at most. A
/// Gmail whose All Mail is hidden from IMAP (its "Show in IMAP" off) lists
/// it never, so mxr falls back every sync: put back each time, it would copy
/// its folders again every minute. Past this the copy is left to run, and
/// said ([`line`]).
const PUT_BACK_MAX: usize = 3;

/// How long mxr's store may be busy before a read or the guard's write
/// gives up for this round.
const STORE_BUSY: Duration = Duration::from_secs(5);

/// **One account's record** (see the module doc).
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct One {
    /// Whose it is, and its address: what its person is told.
    pub(super) person: String,
    pub(super) email: String,
    /// **When it was last caught up**: synced, with no copy running.
    #[serde(default)]
    pub(super) caught_up_at: Option<u64>,
    /// **Since when its mail may be missing**: while a copy runs on an
    /// account that was caught up, the last time it was.
    #[serde(default)]
    pub(super) missing_since: Option<u64>,
    /// **All Mail's name**, as mxr's backfill names it, once one has.
    #[serde(default)]
    pub(super) all_mail: Option<String>,
    /// **The last All Mail cursor it had caught up**, as mxr keeps it: what
    /// [`guard`] puts back.
    #[serde(default)]
    pub(super) cursor: Option<String>,
    /// **Which store's it is**: when mxr made the account's row, kept with
    /// the cursor. A store made again -- deleted on a Disconnect, or by hand
    /// -- copies its mail from the start, which is no loss to put back.
    #[serde(default)]
    pub(super) row_made: Option<String>,
    /// When the guard put it back, within the last day.
    #[serde(default)]
    pub(super) put_back_at: Vec<u64>,
    /// What its person is still to be told.
    #[serde(default)]
    pub(super) say: Vec<Say>,
}

/// What a person is told of their mail being copied again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Say {
    Started,
    Ended,
}

/// Every account's record, by its key.
pub(super) type Kept = BTreeMap<String, One>;

fn kept_path(home: &Path) -> PathBuf {
    dirs(home).harness.join(KEPT)
}

fn load(home: &Path) -> Kept {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    let read =
        std::fs::File::open(kept_path(home)).and_then(|f| f.take(KEPT_MAX).read_to_end(&mut bytes));
    match read {
        Ok(_) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => Kept::default(),
    }
}

/// **Read, change and keep the record**, under the install's lock for it.
fn change<T>(home: &Path, f: impl FnOnce(&mut Kept) -> T) -> T {
    let _held = readers(home)
        .copying
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut k = load(home);
    let before = k.clone();
    let out = f(&mut k);
    if k != before {
        let written = serde_json::to_string(&k)
            .context("its record")
            .and_then(|j| vilago_core::atomic::write_private(&kept_path(home), &j));
        if let Err(e) = written {
            eprintln!("vilago: mail: what it keeps of copying wasn't written: {e:#}");
        }
    }
    out
}

/// `key`'s record, made for `person`'s `email` if it has none.
fn entry<'a>(k: &'a mut Kept, key: &str, person: &HumanId, email: &str) -> &'a mut One {
    let o = k.entry(key.to_string()).or_default();
    o.person = person.0.clone();
    o.email = email.to_string();
    o
}

/// **How far a copy of the mailbox is**, from the cursor's summary in mxr's
/// status (0.6.160's `ImapCursor::describe`): `… backfill_mailbox=<name>
/// next_uid=N end_uid=M` while one runs, a first copy too. The UIDs it has
/// reached and will end at, either 0 if it can't be read; `None` when no
/// copy runs.
pub(super) fn backfill(summary: &str) -> Option<(u64, u64)> {
    let (_, rest) = summary.split_once(" backfill_mailbox=")?;
    let uid = |k: &str| {
        rest.rsplit_once(k)
            .and_then(|(_, v)| v.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
    };
    Some((uid(" next_uid="), uid(" end_uid=")))
}

/// How far through, in percent: never 100 while it runs.
fn percent((next, end): (u64, u64)) -> Option<u64> {
    (end > 0).then(|| (next.saturating_mul(100) / end).min(99))
}

/// **Whether `name` is Gmail's All Mail by mxr's own rule** for a folder
/// with no `\All` (0.6.160's `gmail_all_mail_folder`), for a record from
/// before any backfill named it.
fn looks_like_all_mail(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with("/all mail") || n.ends_with("/all mails") || n == "all mail"
}

/// What [`judge`] makes of the cursor mxr holds now.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Judged {
    /// **All Mail's, caught up**: kept, to put back.
    Good,
    /// **Lost**: a folder fallback's cursor, or a copy again of the same All
    /// Mail from its start. The kept one goes back.
    Lost,
    /// Anything else: a first copy, another provider's, a new UIDVALIDITY.
    Other,
}

/// **What the cursor mxr holds, `now`, is**, beside the one kept, `kept`,
/// and All Mail's name, `all_mail`, when known. Only a Gmail cursor (mxr's
/// `x_gm_ext_1`) is judged at all.
pub(super) fn judge(now: &str, kept: Option<&str>, all_mail: Option<&str>) -> Judged {
    let Ok(v) = serde_json::from_str::<Value>(now) else {
        return Judged::Other;
    };
    if v["capabilities"]["x_gm_ext_1"] != true {
        return Judged::Other;
    }
    let names: Vec<&str> = v["mailboxes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["mailbox"].as_str())
        .collect();
    let backfill = &v["backfill"];
    let is_all_mail = |n: &str| all_mail.map_or_else(|| looks_like_all_mail(n), |a| a == n);
    if backfill.is_null() && matches!(names[..], [one] if is_all_mail(one)) {
        return Judged::Good;
    }
    let Some(k) = kept.and_then(|k| serde_json::from_str::<Value>(k).ok()) else {
        return Judged::Other;
    };
    let kb = &k["mailboxes"][0];
    let (Some(name), Some(validity), Some(next)) = (
        kb["mailbox"].as_str(),
        kb["uid_validity"].as_u64(),
        kb["uid_next"].as_u64(),
    ) else {
        return Judged::Other;
    };
    // The fallback's: All Mail gone from it.
    if backfill.is_null() && !names.contains(&name) {
        return Judged::Lost;
    }
    // A copy again of the same All Mail, from below where it had reached.
    let again = backfill["mailbox"]["mailbox"].as_str() == Some(name)
        && backfill["mailbox"]["uid_validity"].as_u64() == Some(validity)
        && backfill["next_uid"].as_u64().is_some_and(|n| n <= next);
    if again {
        Judged::Lost
    } else {
        Judged::Other
    }
}

/// mxr's store.
fn store(home: &Path) -> PathBuf {
    dirs(home).data.join(STORE_DB)
}

/// **Which store the guard opens** (#2045): the install's own, or a new
/// mxr's check's, in a folder the mxr being checked could write.
#[derive(Clone, Copy)]
pub(super) enum Store<'a> {
    Install,
    /// **A check's, under `within`**: refused unless it's plain files of
    /// the check's own ([`plain_files`]), and opened without following a
    /// link at its name.
    Check {
        within: &'a Path,
    },
}

/// **`home`'s store, opened** as `at` says, to write when `write`.
fn open(home: &Path, at: Store<'_>, write: bool) -> Result<rusqlite::Connection> {
    use rusqlite::OpenFlags as F;
    let p = store(home);
    let mut flags = F::SQLITE_OPEN_NO_MUTEX
        | if write {
            F::SQLITE_OPEN_READ_WRITE
        } else {
            F::SQLITE_OPEN_READ_ONLY
        };
    if let Store::Check { within } = at {
        plain_files(&p, within)?;
        flags |= F::SQLITE_OPEN_NOFOLLOW;
    }
    let db = rusqlite::Connection::open_with_flags(&p, flags)
        .with_context(|| format!("opening {}", p.display()))?;
    db.busy_timeout(STORE_BUSY)?;
    Ok(db)
}

/// **A check's store is plain files of its own** (#2045), or refused:
/// `store` under `within`, no link at any part of the way (`lstat`, as the
/// file tools refuse one), the store a file with one name, and its `-wal`,
/// `-shm` and `-journal`, where there are any, the same. A hard link to a
/// file outside is a second name, which an mxr confined to its folder can't
/// make, and is refused too. An mxr that planted a link there would have
/// had the harness's writes land where it points -- the person's store.
pub(super) fn plain_files(store: &Path, within: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let rel = store.strip_prefix(within).with_context(|| {
        format!(
            "{} isn't in the check's folder {}",
            store.display(),
            within.display()
        )
    })?;
    let link =
        |p: &Path| anyhow::anyhow!("{} is a link, not a file of the check's own", p.display());
    let mut at = within.to_path_buf();
    let parts: Vec<_> = rel.components().collect();
    for (i, c) in parts.iter().enumerate() {
        at.push(c);
        let m =
            std::fs::symlink_metadata(&at).with_context(|| format!("reading {}", at.display()))?;
        if m.file_type().is_symlink() {
            return Err(link(&at));
        }
        let last = i + 1 == parts.len();
        if !last && !m.is_dir() {
            anyhow::bail!("{} isn't a folder", at.display());
        }
    }
    let name = store
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for (p, needed) in std::iter::once((store.to_path_buf(), true)).chain(
        ["-wal", "-shm", "-journal"]
            .iter()
            .map(|x| (store.with_file_name(format!("{name}{x}")), false)),
    ) {
        let m = match std::fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if !needed && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
        };
        if m.file_type().is_symlink() {
            return Err(link(&p));
        }
        if !m.is_file() || m.nlink() != 1 {
            anyhow::bail!("{} isn't a file of the check's own", p.display());
        }
    }
    Ok(())
}

/// **The cursor mxr holds for account `id`**, read from its store, read
/// only, and when mxr made the account's row. `None` with no store yet, or
/// no cursor.
pub(super) fn stored_cursor(home: &Path, id: &str) -> Result<Option<(String, String)>> {
    stored_cursor_in(home, Store::Install, id)
}

/// [`stored_cursor`], in the store `at` says.
pub(super) fn stored_cursor_in(
    home: &Path,
    at: Store<'_>,
    id: &str,
) -> Result<Option<(String, String)>> {
    use rusqlite::OptionalExtension as _;
    if matches!(at, Store::Install) && !store(home).exists() {
        return Ok(None);
    }
    let db = open(home, at, false)?;
    let c: Option<(Option<String>, Option<String>)> = db
        .query_row(
            "SELECT sync_cursor, CAST(created_at AS TEXT) FROM accounts WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .context("reading its cursor")?;
    Ok(c.and_then(|(cursor, made)| Some((cursor?, made.unwrap_or_default()))))
}

/// **The address of account `id`'s row** in the store `at` says (#2045),
/// `None` with no such row: whether mxr's id for an account is the row
/// the store made for it.
pub(super) fn row_email(home: &Path, at: Store<'_>, id: &str) -> Result<Option<String>> {
    use rusqlite::OptionalExtension as _;
    let db = open(home, at, false)?;
    let email: Option<Option<String>> = db
        .query_row("SELECT email FROM accounts WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()
        .context("reading its account's row")?;
    Ok(email.flatten())
}

/// **`good` back as account `id`'s cursor, if it's still `was`**: so a
/// sync that wrote another since is never undone.
pub(super) fn put_back(home: &Path, id: &str, good: &str, was: &str) -> Result<bool> {
    put_back_in(home, Store::Install, id, good, was)
}

/// [`put_back`], in the store `at` says.
pub(super) fn put_back_in(
    home: &Path,
    at: Store<'_>,
    id: &str,
    good: &str,
    was: &str,
) -> Result<bool> {
    let db = open(home, at, true)?;
    let n = db
        .execute(
            "UPDATE accounts SET sync_cursor = ?1 WHERE id = ?2 AND sync_cursor = ?3",
            [good, id, was],
        )
        .context("putting its cursor back")?;
    Ok(n == 1)
}

/// **The guard, for `key`'s account, `id` in mxr** (see the module doc):
/// All Mail's cursor kept while it's caught up, and put back when a folder
/// fallback has replaced it, or a copy again has begun, at most
/// [`PUT_BACK_MAX`] times a day. Whether it was put back.
pub(super) fn guard(
    home: &Path,
    key: &str,
    person: &HumanId,
    email: &str,
    id: &str,
    now: u64,
) -> bool {
    let (held, made) = match stored_cursor(home, id) {
        Ok(Some(c)) => c,
        Ok(None) => return false,
        Err(e) => {
            eprintln!("vilago: mail: {key}'s cursor wasn't read: {e:#}");
            return false;
        }
    };
    // All Mail's name, from a backfill, the first time one shows it.
    let named = serde_json::from_str::<Value>(&held).ok().and_then(|v| {
        v["backfill"]["mailbox"]["mailbox"]
            .as_str()
            .map(str::to_string)
    });
    let (kept, all_mail, recent) = change(home, |k| {
        let o = entry(k, key, person, email);
        if let Some(n) = &named {
            o.all_mail = Some(n.clone());
        }
        o.put_back_at.retain(|t| now.saturating_sub(*t) < 86_400);
        // Only this store's.
        let kept = o
            .cursor
            .clone()
            .filter(|_| o.row_made.as_deref() == Some(made.as_str()));
        (kept, o.all_mail.clone(), o.put_back_at.len())
    });
    match judge(&held, kept.as_deref(), all_mail.as_deref()) {
        Judged::Good => {
            if kept.as_deref() != Some(held.as_str()) {
                change(home, |k| {
                    let o = entry(k, key, person, email);
                    o.cursor = Some(held);
                    o.row_made = Some(made);
                });
            }
            false
        }
        Judged::Lost if recent >= PUT_BACK_MAX => {
            eprintln!(
                "vilago: mail: {key}'s All Mail cursor was lost again, {recent} times today, so \
                 it isn't put back now (#2012)"
            );
            false
        }
        Judged::Lost => {
            let Some(good) = kept else { return false };
            match put_back(home, id, &good, &held) {
                Ok(true) => {
                    change(home, |k| entry(k, key, person, email).put_back_at.push(now));
                    eprintln!(
                        "vilago: mail: {key}'s All Mail cursor was lost, after a folder list cut \
                         short, and is put back, so its mailbox isn't copied again (#2012)"
                    );
                    true
                }
                Ok(false) => false,
                Err(e) => {
                    eprintln!("vilago: mail: {key}'s All Mail cursor wasn't put back: {e:#}");
                    false
                }
            }
        }
        Judged::Other => false,
    }
}

/// **Before each sync of `key`'s account, `id` in mxr**: the [`guard`],
/// then what mxr's status says of a copy, kept, with what its person is to
/// be told: once when a copy begins on an account that was caught up, and
/// once when it's caught up again. A first copy tells nobody.
pub(super) fn look(
    home: &Path,
    conn: &Conn,
    key: &str,
    person: &HumanId,
    email: &str,
    id: &str,
    now: u64,
) {
    if guard(home, key, person, email, id, now) {
        // The status still says what the cursor was: the next look reads it.
        return;
    }
    let Ok(status) = conn.ask(&Req::GetSyncStatus { account_id: id }) else {
        return;
    };
    let sync = &status["sync"];
    let summary = sync["current_cursor_summary"].as_str().unwrap_or("");
    let synced = sync["last_success_at"].is_string();
    change(home, |k| {
        let o = entry(k, key, person, email);
        match backfill(summary) {
            Some(_) => {
                if o.missing_since.is_none() {
                    if let Some(t) = o.caught_up_at {
                        o.missing_since = Some(t);
                        o.say.push(Say::Started);
                    }
                }
            }
            None if synced && summary.starts_with("imap ") => {
                if o.missing_since.take().is_some() {
                    // Not yet told it began: then neither.
                    match o.say.iter().position(|s| *s == Say::Started) {
                        Some(i) => {
                            o.say.remove(i);
                        }
                        None => o.say.push(Say::Ended),
                    }
                }
                o.caught_up_at = Some(now);
            }
            None => {}
        }
    });
}

/// **What `key`'s account's search or read says while its mail is being
/// copied**, from mxr's status for `id` now, and since when mail may be
/// missing, as kept. `None` when no copy runs.
pub(super) fn line(home: &Path, conn: &Conn, key: &str, email: &str, id: &str) -> Option<String> {
    let status = conn.ask(&Req::GetSyncStatus { account_id: id }).ok()?;
    let at = backfill(
        status["sync"]["current_cursor_summary"]
            .as_str()
            .unwrap_or(""),
    )?;
    let through = percent(at).map_or_else(String::new, |p| format!(", {p}% through"));
    let since = change(home, |k| {
        k.get(key).and_then(|o| o.missing_since.or(o.caught_up_at))
    });
    Some(match since {
        Some(t) => format!(
            "Mail to {email} since {} may be missing: the mail reader is copying the mailbox \
             again from the start{through}, and new mail comes in once it's through.",
            stamp(t)
        ),
        None => format!(
            "{email}'s mail is still being copied for the first time, oldest first{through}, so \
             recent mail may not be here yet."
        ),
    })
}

/// `t` in UTC, to the minute.
fn stamp(t: u64) -> String {
    chrono::DateTime::from_timestamp(t as i64, 0).map_or_else(
        || "?".to_string(),
        |d| d.format("%Y-%m-%d %H:%M UTC").to_string(),
    )
}

/// **`key`'s account forgotten** (a Disconnect): its record goes, its
/// address and cursor with it.
pub(super) fn forget(home: &Path, key: &str) {
    change(home, |k| {
        k.remove(key);
    });
}

/// **What each person is to be told** of their mail being copied again,
/// taken: each line once, across restarts too.
pub(super) fn news(home: &Path) -> Vec<(HumanId, String)> {
    change(home, |k| {
        let mut out = Vec::new();
        for o in k.values_mut() {
            for s in std::mem::take(&mut o.say) {
                out.push((HumanId(o.person.clone()), said(s, &o.email)));
            }
        }
        out
    })
}

/// What a person is told, for their `email`.
pub(super) fn said(s: Say, email: &str) -> String {
    match s {
        Say::Started => format!(
            "Your mail reader is copying {email} again from the start, so your agents won't see \
             new mail there until it's through, which can take most of a day. You'll be told \
             when it's caught up."
        ),
        Say::Ended => format!("{email} is caught up again: your agents can see new mail there."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail_read::tests::{ok, stand_in};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    const KEY: &str = "p79756b69z79756b69406578616d706c652e636f6d";
    const ID: &str = "3590f539-1954-539e-bd00-0f9b00bd22cc";
    const EMAIL: &str = "yuki@example.com";
    const NOW: u64 = 1_795_600_000;

    /// **mxr 0.6.160's cursors, as its store kept them** in the lab
    /// (MEASURED; made-up mail): All Mail's caught up, a cut-short list's
    /// fallback, and the copy again it started.
    fn cursor(mailboxes: &str, backfill: &str, gmail: bool) -> String {
        format!(
            r#"{{"v":"1","mailboxes":[{mailboxes}],"capabilities":{{"move_ext":false,"uidplus":true,"idle":false,"condstore":false,"qresync":false,"namespace":false,"list_status":false,"utf8_accept":false,"imap4rev2":false,"x_gm_ext_1":{gmail}}},"backfill":{backfill}}}"#
        )
    }
    const ALL_MAIL: &str =
        r#"{"mailbox":"[Gmail]/All Mail","uid_validity":7,"uid_next":1816,"highest_modseq":null}"#;
    const INBOX: &str =
        r#"{"mailbox":"INBOX","uid_validity":7,"uid_next":66,"highest_modseq":null}"#;
    fn good() -> String {
        cursor(ALL_MAIL, "null", true)
    }
    fn fallback() -> String {
        cursor(INBOX, "null", true)
    }
    fn again(validity: u64) -> String {
        let m = ALL_MAIL.replace(":7,", &format!(":{validity},"));
        cursor(
            &m,
            &format!(r#"{{"mailbox":{m},"next_uid":501,"end_uid":1815,"gmail_all_mail":true}}"#),
            true,
        )
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    /// A scratch home whose mxr store holds `c` as the account's cursor.
    fn home_with(tag: &str, c: &str) -> PathBuf {
        let home = vilago_core::test_support::scratch(tag);
        std::fs::create_dir_all(dirs(&home).data).unwrap();
        let db = rusqlite::Connection::open(store(&home)).unwrap();
        db.execute_batch(
            "CREATE TABLE accounts (id TEXT PRIMARY KEY, sync_cursor TEXT, created_at INTEGER)",
        )
        .unwrap();
        db.execute("INSERT INTO accounts VALUES (?1, ?2, 1795000000)", [ID, c])
            .unwrap();
        home
    }

    fn set(home: &Path, c: &str) {
        let db = rusqlite::Connection::open(store(home)).unwrap();
        db.execute("UPDATE accounts SET sync_cursor = ?1", [c])
            .unwrap();
    }

    fn held(home: &Path) -> String {
        stored_cursor(home, ID).unwrap().unwrap().0
    }

    /// **A copy is read from the cursor's summary in mxr's status**, as
    /// 0.6.160 writes it (MEASURED), a first copy's too; and how far it is.
    #[test]
    fn a_copy_is_read_from_the_status_summary() {
        let copying = "imap uid_validity=7 uid_next=1816 mailboxes=1 \
                       backfill_mailbox=[Gmail]/All Mail next_uid=501 end_uid=1815";
        assert_eq!(backfill(copying), Some((501, 1815)));
        assert_eq!(
            backfill("imap uid_validity=7 uid_next=1816 mailboxes=1"),
            None
        );
        assert_eq!(backfill("initial"), None);
        assert_eq!(backfill(""), None);
        assert_eq!(
            backfill("imap mailboxes=1 backfill_mailbox=x y"),
            Some((0, 0))
        );
        assert_eq!(percent((501, 1815)), Some(27));
        assert_eq!(percent((1815, 1815)), Some(99), "never done while it runs");
        assert_eq!(percent((0, 0)), None);
    }

    /// **A lost All Mail cursor is told from the one kept**: a cut-short
    /// list's fallback, or a copy again of the same All Mail. A first copy,
    /// a new UIDVALIDITY or another provider's is left alone, and so is
    /// anything with nothing kept.
    #[test]
    fn a_lost_all_mail_cursor_is_told_from_the_one_kept() {
        let (g, kept) = (good(), Some(good()));
        let kept = kept.as_deref();
        assert_eq!(judge(&g, None, None), Judged::Good);
        assert_eq!(judge(&fallback(), kept, None), Judged::Lost);
        let several = cursor(
            &format!("{INBOX},{}", INBOX.replace("INBOX", "Receipts")),
            "null",
            true,
        );
        assert_eq!(judge(&several, kept, None), Judged::Lost);
        assert_eq!(
            judge(&again(7), kept, Some("[Gmail]/All Mail")),
            Judged::Lost
        );
        assert_eq!(
            judge(&fallback(), None, None),
            Judged::Other,
            "nothing kept"
        );
        assert_eq!(judge(&again(7), None, None), Judged::Other, "a first copy");
        assert_eq!(
            judge(&again(8), kept, None),
            Judged::Other,
            "a new UIDVALIDITY"
        );
        assert_eq!(
            judge(&cursor(INBOX, "null", false), kept, None),
            Judged::Other,
            "not Gmail"
        );
        assert_eq!(judge("not json", kept, None), Judged::Other);
        // **All Mail by another name**, as a backfill names it: only then.
        let named = cursor(
            &ALL_MAIL.replace("[Gmail]/All Mail", "[Gmail]/Alle Nachrichten"),
            "null",
            true,
        );
        assert_eq!(judge(&named, None, None), Judged::Other);
        assert_eq!(
            judge(&named, None, Some("[Gmail]/Alle Nachrichten")),
            Judged::Good
        );
    }

    /// **The guard keeps All Mail's cursor and puts it back when lost**
    /// (#2012), in a store of mxr's own shape: after a fallback, and after
    /// a copy again began; only over the cursor it saw, so a sync that wrote
    /// another since is never undone; and at most three times a day.
    #[test]
    fn the_guard_puts_a_lost_cursor_back() {
        let home = home_with("copying-guard", &good());
        assert!(!guard(&home, KEY, &yuki(), EMAIL, ID, NOW));
        assert_eq!(load(&home)[KEY].cursor, Some(good()), "kept");
        set(&home, &fallback());
        assert!(guard(&home, KEY, &yuki(), EMAIL, ID, NOW + 60));
        assert_eq!(held(&home), good(), "put back after the fallback");
        set(&home, &again(7));
        assert!(guard(&home, KEY, &yuki(), EMAIL, ID, NOW + 120));
        assert_eq!(held(&home), good(), "put back after a copy again began");
        assert_eq!(
            load(&home)[KEY].all_mail.as_deref(),
            Some("[Gmail]/All Mail")
        );
        assert!(
            !put_back(&home, ID, &good(), "another").unwrap(),
            "only over what it saw"
        );
        set(&home, &fallback());
        assert!(guard(&home, KEY, &yuki(), EMAIL, ID, NOW + 180));
        set(&home, &fallback());
        assert!(
            !guard(&home, KEY, &yuki(), EMAIL, ID, NOW + 240),
            "a fourth today"
        );
        assert_eq!(held(&home), fallback());
        assert!(
            guard(&home, KEY, &yuki(), EMAIL, ID, NOW + 86_400 + 61),
            "a day on"
        );
        assert_eq!(held(&home), good());
        // A new UIDVALIDITY's copy is mxr's own, and left to run.
        set(&home, &again(8));
        assert!(!guard(&home, KEY, &yuki(), EMAIL, ID, NOW + 90_000));
        assert_eq!(held(&home), again(8));
        // **A store made again copies from the start**: its row is new, and
        // its first copy is left to run.
        set(&home, &good());
        assert!(!guard(&home, KEY, &yuki(), EMAIL, ID, NOW + 90_060));
        let db = rusqlite::Connection::open(store(&home)).unwrap();
        db.execute("UPDATE accounts SET created_at = 1795700000", [])
            .unwrap();
        set(&home, &again(7));
        assert!(
            !guard(&home, KEY, &yuki(), EMAIL, ID, NOW + 90_120),
            "another store's"
        );
        assert_eq!(held(&home), again(7));
        // And a Disconnect forgets it all.
        forget(&home, KEY);
        assert!(!load(&home).contains_key(KEY));
    }

    /// A stand-in mxr whose status says, synced, the summary the test last
    /// set.
    fn statuses() -> (Conn, Arc<Mutex<&'static str>>) {
        let says = Arc::new(Mutex::new("initial"));
        let s = says.clone();
        let conn = stand_in(move |req| {
            Some(ok(json!({"kind": "SyncStatus", "sync": {
                "current_cursor_summary": *s.lock().unwrap(),
                "last_success_at": "2026-11-25T00:00:00+00:00",
                "account_id": req["account_id"]}})))
        })
        .0;
        (conn, says)
    }

    const CAUGHT_UP: &str = "imap uid_validity=7 uid_next=1816 mailboxes=1";
    const COPYING: &str = "imap uid_validity=7 uid_next=1816 mailboxes=1 \
                           backfill_mailbox=[Gmail]/All Mail next_uid=501 end_uid=1815";

    /// **A copy again is said once as it begins and once when it's over**
    /// (#2012); a first copy says nothing; one that begins and ends between
    /// two tellings says neither; and while it runs a search's line says
    /// since when mail may be missing.
    #[test]
    fn a_copy_again_is_said_once_as_it_begins_and_once_when_its_over() {
        let home = vilago_core::test_support::scratch("copying-said");
        std::fs::create_dir_all(dirs(&home).harness).unwrap();
        let (conn, says) = statuses();
        let at = |summary: &'static str, t: u64| {
            *says.lock().unwrap() = summary;
            look(&home, &conn, KEY, &yuki(), EMAIL, ID, t);
        };
        at(COPYING, NOW);
        assert!(news(&home).is_empty(), "a first copy tells nobody");
        let first = line(&home, &conn, KEY, EMAIL, ID).unwrap();
        assert!(
            first.contains("still being copied for the first time, oldest first, 27% through"),
            "{first}"
        );
        at(CAUGHT_UP, NOW + 60);
        assert!(news(&home).is_empty());
        assert!(
            line(&home, &conn, KEY, EMAIL, ID).is_none(),
            "caught up: no line"
        );
        at(COPYING, NOW + 120);
        assert_eq!(news(&home), [(yuki(), said(Say::Started, EMAIL))]);
        assert!(news(&home).is_empty(), "said once");
        assert_eq!(
            line(&home, &conn, KEY, EMAIL, ID).unwrap(),
            format!(
                "Mail to {EMAIL} since {} may be missing: the mail reader is copying the \
                 mailbox again from the start, 27% through, and new mail comes in once it's \
                 through.",
                stamp(NOW + 60)
            )
        );
        at(COPYING, NOW + 180);
        assert!(news(&home).is_empty());
        at(CAUGHT_UP, NOW + 240);
        assert_eq!(news(&home), [(yuki(), said(Say::Ended, EMAIL))]);
        // Begun and over before anyone was told: neither is said.
        at(COPYING, NOW + 300);
        at(CAUGHT_UP, NOW + 360);
        assert!(news(&home).is_empty());
        assert!(said(Say::Started, EMAIL).contains(EMAIL));
    }
}
