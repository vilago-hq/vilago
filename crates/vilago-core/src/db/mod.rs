//! **The SQLite store** (docs/designs/2026-10-13-sqlite-store.md, #1043): one
//! file under the install's home that indexes the append-only JSONL stores.
//!
//! **While both are written, the JSONL files are the record**, and this is an
//! index of them that is never behind when read (§2). So nothing here is ever
//! the only copy of anything. A database that won't open is set aside and
//! rebuilt from the files, with no person needed.
//!
//! **The schema version is in the file name** (`vilago-1.db`), and
//! `user_version` inside checks it. A build that needs another schema builds
//! its own file from the JSONL, so rolling back between two builds opens the
//! older build's own file and catches up, rather than meeting a schema it
//! doesn't know.
//!
//! **No agent opens it.** It lives under the install's home, which no sandbox
//! grant names (ADR 0011 §7 item 1).

pub mod timelines;

#[cfg(test)]
mod bench;

use anyhow::{bail, Context, Result};
use rusqlite::{config::DbConfig, Connection, OpenFlags, TransactionBehavior};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// The schema this build reads and writes. A change to it is a new file.
///
/// **A change to what [`timelines::Columns::of`] derives for a kind that
/// already exists is a change to the schema** (#1043 review, I3): rows
/// already imported carry the old derivation, and only a new file rebuilds
/// them. A new kind needs no change: a row of a kind the importing build
/// couldn't read has no derived columns, and every narrowing query counts it
/// in.
pub const SCHEMA: i64 = 1;

/// How long a write waits for another process's write lock (`vilago retract`
/// appends from its own process) before it fails.
const BUSY: Duration = Duration::from_secs(5);

/// **How many homes' databases a process keeps open** after their last user
/// lets go: the most recently used (#1043). The harness has one home, and
/// holds it; a test binary has hundreds.
const KEPT: usize = 32;

/// **How long a home whose database wouldn't open is left before it's tried
/// again** (#1050's re-review, minor 2). While it can't be used, every read
/// and write goes to the files, and each would otherwise try the open again,
/// waiting up to the busy timeout on a tokio worker.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// The databases [`Db::for_home`] hands out. Each home has a slot of its own,
/// locked while it's opened, and when and why its open last failed.
///
/// **One for each install** (#1661, step 8 in #1673), where it was one static
/// for every home: the install at the home's real path, the key it was kept
/// under, so a home named two ways is still one slot. Each map is keyed as
/// before.
#[derive(Default)]
struct Registry {
    homes: HashMap<PathBuf, Arc<Mutex<Weak<Db>>>>,
    failed: HashMap<PathBuf, (std::time::Instant, String)>,
}

/// An install's [`Registry`], in its install's registry.
#[derive(Default)]
struct Open(Mutex<Registry>);

/// The [`Registry`] of the install at `key`, a home's real path.
fn registry(key: &Path) -> std::sync::MutexGuard<'static, Registry> {
    crate::install::Install::of(key)
        .get::<Open>()
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **The [`KEPT`] databases most recently used, whatever their home**: held
/// so a home nothing holds isn't opened and closed on every append, and at
/// most [`KEPT`] for the whole process, as before (#1673). Taken alone, or
/// after a home's [`registry`], never before one.
static RECENT: Mutex<VecDeque<Arc<Db>>> = Mutex::new(VecDeque::new());

/// **An error saying the database's content is damaged** (#1043 review,
/// I-1): not a database, corrupt, another schema, or missing its tables,
/// whether found opening it or later. The JSONL files are the record, so a
/// damaged database is set aside and rebuilt, never repaired by a person.
pub fn damaged(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<Unusable>().is_some()
            || c.downcast_ref::<rusqlite::Error>()
                .and_then(rusqlite::Error::sqlite_error_code)
                .is_some_and(|code| {
                    matches!(
                        code,
                        rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
                    )
                })
    })
}

/// **How large the journal is kept** once checkpointed (#1050's review, M6):
/// a first boot's import leaves it hundreds of megabytes at its high-water
/// mark, and nothing else would give the disk back.
const JOURNAL_LIMIT: i64 = 64 << 20;

/// `vilago-<SCHEMA>.db`.
pub fn file_name() -> String {
    format!("vilago-{SCHEMA}.db")
}

/// One install's database: a write connection, and read connections that never
/// wait on it (WAL).
pub struct Db {
    root: PathBuf,
    path: PathBuf,
    write: Mutex<Connection>,
    readers: Mutex<Vec<Connection>>,
}

impl Db {
    /// **This process's database for the install at `root`**, shared while
    /// anyone holds it. About 80 places open a timeline, and none of them
    /// should open a database to do it.
    ///
    /// - **Keyed by the home's real path** (#1043 review, M1): a home named
    ///   two ways must not be two writers.
    /// - **Kept while held, and for the [`KEPT`] homes used most recently:** a
    ///   test binary's hundreds of homes don't each keep their files open for
    ///   good (M1), and a home nothing holds isn't opened and closed on every
    ///   append. MEASURED on home before it was kept: 128 s for the timeline
    ///   tests, against 2 s. The harness holds its own for the run
    ///   (`serve::catch_up_the_timelines`).
    /// - **Opened under its home's own lock,** so a home is opened once
    ///   (threads opening one new home at once were refused with "database is
    ///   locked" while they all set it up), and one home's open doesn't wait
    ///   on another's: with one lock for every home, a test's tool call
    ///   waited 0.9 s behind other tests' homes being made.
    /// - **A home whose database wouldn't open is left for [`RETRY_AFTER`]**
    ///   (#1050's re-review, minor 2): its reads and writes go to the files
    ///   meanwhile.
    pub fn for_home(root: &Path) -> Result<Arc<Db>> {
        let key =
            std::fs::canonicalize(root).with_context(|| format!("find {}", root.display()))?;
        let slot = registry(&key).homes.entry(key.clone()).or_default().clone();
        let db = {
            let mut held = slot.lock().unwrap_or_else(|e| e.into_inner());
            match held.upgrade() {
                Some(db) => db,
                None => {
                    // Lock order is the slot, then the registry; nothing
                    // holding the registry waits on a slot (`try_lock`).
                    if let Some((when, why)) = registry(&key).failed.get(&key).cloned() {
                        if when.elapsed() < RETRY_AFTER {
                            bail!(
                                "{} didn't open {} s ago ({why}); it's tried again after {} s",
                                key.join(file_name()).display(),
                                when.elapsed().as_secs(),
                                RETRY_AFTER.as_secs()
                            );
                        }
                    }
                    match Db::open(&key) {
                        Ok(db) => {
                            registry(&key).failed.remove(&key);
                            let fresh = Arc::new(db);
                            *held = Arc::downgrade(&fresh);
                            fresh
                        }
                        Err(e) => {
                            registry(&key)
                                .failed
                                .insert(key.clone(), (std::time::Instant::now(), format!("{e:#}")));
                            return Err(e);
                        }
                    }
                }
            }
        };
        let let_go = {
            let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = recent.iter().position(|d| Arc::ptr_eq(d, &db)) {
                recent.remove(i);
            }
            recent.push_front(db.clone());
            (recent.len() > KEPT).then(|| recent.pop_back()).flatten()
        };
        // A home's slot goes once no one holds its database or is opening it:
        // every install's (#1673), as when all were in one registry, each under
        // its own lock in turn. Before `let_go` goes, as before.
        for i in crate::install::Install::each() {
            i.get::<Open>()
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .homes
                .retain(|_, s| {
                    Arc::strong_count(s) > 1 || s.try_lock().map_or(true, |w| w.strong_count() > 0)
                });
        }
        // Closed, if this was its last holder, outside the lock.
        drop(let_go);
        Ok(db)
    }

    /// **Sets this home's database aside, for a fresh one** (#1043 review,
    /// I-1): for one found damaged after it opened, which the open's check of
    /// its first page can't see. The registry lets go of it first. **Only for
    /// a caller that knows nothing else in the process holds it**, the
    /// harness's boot: a connection still open would go on writing to the
    /// file set aside.
    pub fn set_aside_for_home(root: &Path) -> Result<()> {
        let key =
            std::fs::canonicalize(root).with_context(|| format!("find {}", root.display()))?;
        let let_go = {
            let mut r = registry(&key);
            r.homes.remove(&key);
            let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
            let i = recent.iter().position(|d| d.root == key);
            i.and_then(|i| recent.remove(i))
        };
        drop(let_go);
        set_aside(&key.join(file_name()))
    }

    /// Opens `root/vilago-<SCHEMA>.db`, making it if needed. **A file whose
    /// content is unusable** (not a database, corrupt, another schema, or
    /// missing its tables) **is set aside, not deleted**, and a fresh one is
    /// made, for the JSONL files to rebuild.
    ///
    /// **Any other error is returned as it is, and nothing is renamed** (#1043
    /// review, C1). A lock another process holds past the busy timeout, a
    /// file or home this process may not write, or no file descriptors left
    /// says nothing about the file, and renaming a live database would split
    /// that process's reads from its writes.
    pub fn open(root: &Path) -> Result<Db> {
        Self::open_waiting(root, BUSY)
    }

    /// [`open`](Self::open), waiting at most `busy` for another process's
    /// write lock.
    fn open_waiting(root: &Path, busy: Duration) -> Result<Db> {
        let path = root.join(file_name());
        let conn = match open_retrying(&path, busy) {
            Ok(c) => c,
            Err(first) if first.downcast_ref::<Unusable>().is_some() => {
                set_aside(&path)
                    .with_context(|| format!("set aside {} after: {first:#}", path.display()))?;
                eprintln!(
                    "vilago: {} could not be used ({first:#}); it is set aside as {}.aside and \
                     rebuilt from the JSONL files",
                    path.display(),
                    path.display()
                );
                open_retrying(&path, busy)?
            }
            Err(first) => return Err(first),
        };
        Ok(Db {
            root: root.to_path_buf(),
            path,
            write: Mutex::new(conn),
            readers: Mutex::new(Vec::new()),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// **One write transaction**, begun `IMMEDIATE` so it holds the write lock
    /// from its first statement: two writers can't both read a tip and both
    /// write past it. Committed when `f` returns `Ok`, rolled back otherwise.
    pub fn with_write<R>(
        &self,
        f: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<R>,
    ) -> Result<R> {
        let mut conn = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// **A read**, on a connection of its own: in WAL mode it sees the last
    /// commit and never waits on a writer.
    pub fn with_read<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        let pooled = self.readers.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let conn = match pooled {
            Some(c) => c,
            None => self.reader()?,
        };
        let out = f(&conn);
        self.readers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(conn);
        out
    }

    fn reader(&self) -> Result<Connection> {
        let c = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("open {} to read", self.path.display()))?;
        c.busy_timeout(BUSY)?;
        Ok(c)
    }
}

/// [`open_checked`], again while SQLite refuses it as busy, for up to
/// `busy`. **A new file's first open isn't covered by the busy timeout**
/// (#1043): until it is in WAL mode its locks are the rollback journal's, and
/// SQLite refuses at once one of two connections that would wait on each
/// other. The harness and `vilago retract`, or a test and the processes it
/// starts, can make one database at once.
fn open_retrying(path: &Path, busy: Duration) -> Result<Connection> {
    let started = std::time::Instant::now();
    loop {
        match open_checked(path, busy) {
            Err(e) if refused_as_busy(&e) && started.elapsed() < busy => {
                std::thread::sleep(Duration::from_millis(10));
            }
            other => return other,
        }
    }
}

fn refused_as_busy(e: &anyhow::Error) -> bool {
    e.downcast_ref::<rusqlite::Error>()
        .and_then(rusqlite::Error::sqlite_error_code)
        == Some(rusqlite::ErrorCode::DatabaseBusy)
}

/// Opens `path` in WAL mode and makes or checks its schema.
fn open_checked(path: &Path, busy: Duration) -> Result<Connection> {
    let mut conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
    conn.busy_timeout(busy)?;
    // **Made without syncing** (#1043): a database is made from the JSONL
    // files, and one a power cut leaves half made is set aside or made again.
    // Syncing a new file into WAL mode took seconds on a loaded disk, and two
    // tests failed in the suite waiting on it. NORMAL once the schema is there.
    conn.execute_batch("PRAGMA synchronous = OFF;")
        .map_err(|e| sorted(e, path, "set up"))?;
    let mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
        .map_err(|e| sorted(e, path, "read"))?;
    if !mode.eq_ignore_ascii_case("wal") {
        bail!(
            "{} would not go into WAL mode (it is in {mode} mode)",
            path.display()
        );
    }
    // **The journal is kept to a limit** once checkpointed (#1050's review,
    // M6).
    conn.query_row(
        &format!("PRAGMA journal_size_limit = {JOURNAL_LIMIT}"),
        [],
        |_| Ok(()),
    )
    .map_err(|e| sorted(e, path, "set up"))?;
    // **Closing doesn't checkpoint** (#1043): `for_home` closes a database no
    // one holds, and the checkpoint SQLite runs on the last close syncs the
    // disk. MEASURED on home: 42 to 53 ms an append in a home nothing held,
    // against 0.3 ms held. The journal stays for the next open, and is
    // checkpointed as writes go (`wal_autocheckpoint`).
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(|e| sorted(e, path, "set up"))?;
    // **Made or checked under the write lock**: another process may have
    // made the schema between this one opening the file and getting the lock.
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| sorted(e, path, "lock"))?;
    let version: i64 = tx
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| sorted(e, path, "read"))?;
    match version {
        0 => {
            tx.execute_batch(timelines::SCHEMA_SQL)
                .map_err(|e| sorted(e, path, "make the tables of"))?;
            tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA};"))
                .map_err(|e| sorted(e, path, "set the schema of"))?;
        }
        SCHEMA => {}
        other => {
            return Err(Unusable(format!(
                "{} is schema {other}, and this build reads schema {SCHEMA}",
                path.display()
            ))
            .into())
        }
    }
    tx.commit().map_err(|e| sorted(e, path, "commit"))?;
    // A commit survives vilago crashing. A power cut can lose the last few,
    // and catching up restores them from the JSONL files (spec §2).
    conn.execute_batch("PRAGMA synchronous = NORMAL;")
        .map_err(|e| sorted(e, path, "set up"))?;
    let tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('events', 'rooms')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| sorted(e, path, "read"))?;
    if tables != 2 {
        return Err(Unusable(format!("{} is missing its tables", path.display())).into());
    }
    Ok(conn)
}

/// **A file whose content is unusable**: not a database, corrupt, another
/// schema, or missing its tables. Only this is set aside (#1043 review, C1).
#[derive(Debug)]
struct Unusable(String);

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unusable {}

/// Sorts an SQLite error. A file that isn't a database, or is corrupt, is
/// [`Unusable`]. Anything else (a lock held too long, a file this process may
/// not write, no descriptors left) says nothing about the file.
fn sorted(e: rusqlite::Error, path: &Path, doing: &str) -> anyhow::Error {
    match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt) => {
            Unusable(format!("{doing} {}: {e}", path.display())).into()
        }
        _ => anyhow::Error::new(e).context(format!("{doing} {}", path.display())),
    }
}

/// Sets `path` aside with its journal files. The rename is
/// [`crate::atomic::set_aside_with_journal`]'s: `atomic` is the one file that
/// renames files (#356).
fn set_aside(path: &Path) -> Result<()> {
    crate::atomic::set_aside_with_journal(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::scratch;

    fn one(db: &Db, sql: &str) -> i64 {
        db.with_read(|c| Ok(c.query_row(sql, [], |r| r.get(0))?))
            .unwrap()
    }

    #[test]
    fn a_new_database_is_made_in_wal_mode_at_this_schema() {
        let root = scratch("db-new");
        let db = Db::open(&root).unwrap();
        assert_eq!(db.path(), root.join("vilago-1.db"));
        let mode: String = db
            .with_read(|c| Ok(c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(mode, "wal");
        assert_eq!(one(&db, "PRAGMA user_version"), SCHEMA);
        assert_eq!(one(&db, "SELECT count(*) FROM events"), 0);
        assert_eq!(one(&db, "SELECT count(*) FROM rooms"), 0);
    }

    #[test]
    fn what_was_written_is_there_when_it_is_opened_again() {
        let root = scratch("db-reopen");
        {
            let db = Db::open(&root).unwrap();
            db.with_write(|tx| {
                tx.execute(
                    "INSERT INTO rooms (slug, conv, tip, at, len) VALUES ('r', 'r', 3, 0, 10)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        }
        let db = Db::open(&root).unwrap();
        assert_eq!(one(&db, "SELECT tip FROM rooms WHERE slug = 'r'"), 3);
        assert!(
            !root.join("vilago-1.db.aside").exists(),
            "nothing was set aside"
        );
    }

    #[test]
    fn a_file_that_is_not_a_database_is_set_aside_and_a_fresh_one_made() {
        let root = scratch("db-garbage");
        std::fs::write(root.join("vilago-1.db"), b"not a database, just bytes").unwrap();
        let db = Db::open(&root).unwrap();
        assert_eq!(one(&db, "SELECT count(*) FROM events"), 0);
        assert_eq!(
            std::fs::read(root.join("vilago-1.db.aside")).unwrap(),
            b"not a database, just bytes"
        );
    }

    #[test]
    fn a_database_of_another_schema_is_set_aside_and_a_fresh_one_made() {
        let root = scratch("db-schema");
        {
            let c = Connection::open(root.join("vilago-1.db")).unwrap();
            c.execute_batch(
                "CREATE TABLE marker (x); INSERT INTO marker VALUES (7); PRAGMA user_version = 99;",
            )
            .unwrap();
        }
        let db = Db::open(&root).unwrap();
        assert_eq!(one(&db, "PRAGMA user_version"), SCHEMA);
        let aside = Connection::open(root.join("vilago-1.db.aside")).unwrap();
        let x: i64 = aside
            .query_row("SELECT x FROM marker", [], |r| r.get(0))
            .unwrap();
        assert_eq!(x, 7, "the old file is kept, not deleted");
    }

    #[test]
    fn setting_aside_moves_the_journal_files_too_and_replaces_an_older_aside() {
        let root = scratch("db-aside");
        let p = root.join("vilago-1.db");
        std::fs::write(&p, b"db").unwrap();
        std::fs::write(root.join("vilago-1.db-wal"), b"wal").unwrap();
        std::fs::write(root.join("vilago-1.db-shm"), b"shm").unwrap();
        std::fs::write(root.join("vilago-1.db.aside"), b"older").unwrap();
        set_aside(&p).unwrap();
        assert_eq!(
            std::fs::read(root.join("vilago-1.db.aside")).unwrap(),
            b"db"
        );
        assert_eq!(
            std::fs::read(root.join("vilago-1.db.aside-wal")).unwrap(),
            b"wal"
        );
        assert_eq!(
            std::fs::read(root.join("vilago-1.db.aside-shm")).unwrap(),
            b"shm"
        );
        for gone in ["vilago-1.db", "vilago-1.db-wal", "vilago-1.db-shm"] {
            assert!(!root.join(gone).exists(), "{gone} was moved");
        }
    }

    #[test]
    fn a_home_it_cannot_write_is_an_error_and_nothing_is_set_aside() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("db-readonly");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).unwrap();
        let got = Db::open(&root);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = got.err().expect("no database in a home it cannot write");
        assert!(format!("{err:#}").contains("vilago-1.db"), "{err:#}");
        assert!(!root.join("vilago-1.db.aside").exists());
    }

    #[test]
    fn one_database_per_home_in_a_process() {
        let a = scratch("db-home-a");
        let b = scratch("db-home-b");
        let x = Db::for_home(&a).unwrap();
        let y = Db::for_home(&a).unwrap();
        let z = Db::for_home(&b).unwrap();
        assert!(std::sync::Arc::ptr_eq(&x, &y), "the same home shares one");
        assert!(!std::sync::Arc::ptr_eq(&x, &z), "another home has its own");
    }

    /// **Closing doesn't checkpoint** (#1043): a database no one holds is
    /// closed ([`Db::for_home`]), and the checkpoint SQLite runs on the last
    /// close syncs the disk. MEASURED on home: an append in a home nothing held
    /// took 42 to 53 ms, against 0.3 ms held. The journal stays for the next
    /// open, and is checkpointed as writes go.
    #[test]
    fn closing_the_database_leaves_its_journal_for_the_next_open() {
        let root = scratch("db-no-ckpt");
        {
            let db = Db::open(&root).unwrap();
            db.with_write(|tx| {
                tx.execute(
                    "INSERT INTO rooms (slug, conv, tip, at, len) VALUES ('r', 'r', 1, 0, 0)",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        }
        let wal = std::fs::metadata(root.join("vilago-1.db-wal"))
            .map(|m| m.len())
            .unwrap_or(0);
        assert!(wal > 0, "the journal was checkpointed away on close");
        let db = Db::open(&root).unwrap();
        assert_eq!(one(&db, "SELECT tip FROM rooms WHERE slug = 'r'"), 1);
    }

    #[test]
    fn the_journal_is_kept_to_a_limit() {
        let db = Db::open(&scratch("db-journal-limit")).unwrap();
        let limit: i64 = db
            .with_write(|tx| Ok(tx.query_row("PRAGMA journal_size_limit", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(limit, JOURNAL_LIMIT);
    }

    /// **A home named two ways is one database** (#1043 review, M1): a
    /// second `Db` on one file is a second writer, which is the busy wait C1
    /// was about.
    #[test]
    fn a_home_named_two_ways_is_one_database() {
        let root = scratch("db-two-names");
        let link = scratch("db-two-names-link").join("home");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let a = Db::for_home(&root).unwrap();
        let b = Db::for_home(&link).unwrap();
        assert!(std::sync::Arc::ptr_eq(&a, &b));
    }

    /// **A database no one holds is closed once enough other homes are used**
    /// (#1043 review, M1): a test binary opens hundreds of homes, and each kept
    /// open held its files for good. The harness holds its own for the run.
    #[test]
    fn a_database_no_one_holds_is_closed_once_enough_other_homes_are_used() {
        let root = scratch("db-let-go");
        let weak = std::sync::Arc::downgrade(&Db::for_home(&root).unwrap());
        for i in 0..KEPT {
            drop(Db::for_home(&scratch(&format!("db-let-go-{i}"))).unwrap());
        }
        assert!(weak.upgrade().is_none(), "nothing kept it open");
        assert!(Db::for_home(&root).is_ok(), "and it opens again when asked");
    }

    /// **A home used again soon is not opened again** (#1043): in a home
    /// nothing held, every append opened and closed the database. MEASURED on
    /// home: 128 s for the timeline tests, against 2 s, and threads opening one
    /// home at once were refused with "database is locked".
    #[test]
    fn a_home_used_again_soon_is_not_opened_again() {
        let root = scratch("db-kept");
        let weak = std::sync::Arc::downgrade(&Db::for_home(&root).unwrap());
        let again = Db::for_home(&root).unwrap();
        assert!(
            weak.upgrade()
                .is_some_and(|w| std::sync::Arc::ptr_eq(&w, &again)),
            "the same database, still open"
        );
    }

    /// **Connections making one new database at once are none of them
    /// refused** (#1043): the harness and `vilago retract`, or a test and the
    /// processes it starts. Until the file is in WAL mode its locks are the
    /// rollback journal's, and SQLite refuses one of two connections that
    /// would wait on each other without waiting out its busy timeout.
    #[test]
    fn connections_making_one_new_database_at_once_are_none_refused() {
        for round in 0..10 {
            let root = scratch(&format!("db-make-race-{round}"));
            let gate = std::sync::Barrier::new(8);
            std::thread::scope(|s| {
                let hs: Vec<_> = (0..8)
                    .map(|_| {
                        s.spawn(|| {
                            gate.wait();
                            Db::open(&root).map(drop)
                        })
                    })
                    .collect();
                for h in hs {
                    if let Err(e) = h.join().unwrap() {
                        panic!("round {round}: {e:#}");
                    }
                }
            });
        }
    }

    /// **A home slow to open doesn't hold up another home's** (#1043): with
    /// one lock for every home, a test's tool call waited 0.9 s behind other
    /// tests' homes being made, past its 300 ms budget. Here one home's open
    /// waits on a write another connection holds for 1.5 s.
    #[test]
    fn a_home_slow_to_open_does_not_hold_up_another() {
        let slow = scratch("db-slow-open");
        drop(Db::open(&slow).unwrap());
        let other = Connection::open(slow.join(file_name())).unwrap();
        other.execute_batch("BEGIN IMMEDIATE;").unwrap();
        let quick = scratch("db-quick-open");
        std::thread::scope(|s| {
            let waiting = s.spawn(|| Db::for_home(&slow).map(drop));
            std::thread::sleep(Duration::from_millis(200));
            let started = std::time::Instant::now();
            Db::for_home(&quick).unwrap();
            let took = started.elapsed();
            std::thread::sleep(Duration::from_millis(1300));
            other.execute_batch("COMMIT;").unwrap();
            let opened = waiting.join().unwrap();
            assert!(took < Duration::from_millis(500), "waited {took:?}");
            opened.unwrap();
        });
    }

    /// **Threads opening one new home at once share one database**, and none
    /// is refused: a home is opened once, under the registry's lock.
    #[test]
    fn threads_opening_one_new_home_at_once_share_one_database() {
        for round in 0..10 {
            let root = scratch(&format!("db-race-open-{round}"));
            let gate = std::sync::Barrier::new(8);
            let got: Vec<Arc<Db>> = std::thread::scope(|s| {
                let hs: Vec<_> = (0..8)
                    .map(|_| {
                        s.spawn(|| {
                            gate.wait();
                            Db::for_home(&root).unwrap()
                        })
                    })
                    .collect();
                hs.into_iter().map(|h| h.join().unwrap()).collect()
            });
            assert!(got.iter().all(|d| Arc::ptr_eq(d, &got[0])), "round {round}");
        }
    }

    #[test]
    fn a_read_during_a_write_sees_the_last_commit_and_does_not_wait() {
        let root = scratch("db-wal-read");
        let db = std::sync::Arc::new(Db::open(&root).unwrap());
        db.with_write(|tx| {
            tx.execute(
                "INSERT INTO rooms (slug, conv, tip, at, len) VALUES ('r', 'r', 1, 0, 0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        let (held, wait_held) = std::sync::mpsc::channel::<()>();
        let (go, wait_go) = std::sync::mpsc::channel::<()>();
        let writer = {
            let db = db.clone();
            std::thread::spawn(move || {
                db.with_write(|tx| {
                    tx.execute("UPDATE rooms SET tip = 2", [])?;
                    held.send(()).unwrap();
                    wait_go.recv().unwrap();
                    Ok(())
                })
                .unwrap()
            })
        };
        wait_held.recv().unwrap();
        let started = std::time::Instant::now();
        assert_eq!(
            one(&db, "SELECT tip FROM rooms"),
            1,
            "the open write is not seen"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the read did not wait on the writer"
        );
        go.send(()).unwrap();
        writer.join().unwrap();
        assert_eq!(one(&db, "SELECT tip FROM rooms"), 2, "and the commit is");
    }

    /// **A database another process is writing is an error, never set
    /// aside** (#1043 review, C1): a lock held past the busy timeout says
    /// nothing about the file, and renaming a live database would split the
    /// other process's reads from its writes.
    #[test]
    fn a_database_another_process_is_writing_is_an_error_not_set_aside() {
        let root = scratch("db-busy");
        let other = Connection::open(root.join("vilago-1.db")).unwrap();
        other
            .execute_batch("BEGIN IMMEDIATE; CREATE TABLE theirs (x);")
            .unwrap();
        let got = Db::open_waiting(&root, Duration::from_millis(100));
        other.execute_batch("COMMIT;").unwrap();
        assert!(got.is_err(), "the lock is held past the timeout");
        assert!(
            !root.join("vilago-1.db.aside").exists(),
            "nothing was set aside"
        );
        let theirs: i64 = other
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'theirs'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(theirs, 1, "the other process's database is where it was");
    }

    /// **A database this process may not write is never set aside** (#1043
    /// review, C1): another user's file, or one made read-only, is not a
    /// broken one. SQLite opens it read-only, so the open can succeed; the
    /// first write fails, and nothing is renamed either way.
    #[test]
    fn a_database_this_process_may_not_write_is_never_set_aside() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("db-0444");
        drop(Db::open(&root).unwrap());
        let p = root.join("vilago-1.db");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o444)).unwrap();
        let got = Db::open(&root).and_then(|db| {
            db.with_write(|tx| {
                tx.execute(
                    "INSERT INTO rooms (slug, conv, tip, at, len) VALUES ('r', 'r', 1, 0, 0)",
                    [],
                )?;
                Ok(())
            })
        });
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(got.is_err(), "a database it may not write takes no write");
        assert!(
            !root.join("vilago-1.db.aside").exists(),
            "nothing was set aside"
        );
    }

    /// **A home's slot goes once no one holds its database**, at the next
    /// open of any home (#1673): each install keeps its own registry, and the
    /// slot is let go from it as it was from the one for every home.
    #[test]
    fn a_homes_slot_goes_at_another_homes_open_once_no_one_holds_its_database() {
        let root = scratch("db-slot-goes");
        let key = std::fs::canonicalize(&root).unwrap();
        let db = Db::for_home(&root).unwrap();
        let weak = Arc::downgrade(&db);
        assert!(
            registry(&key).homes.contains_key(&key),
            "its slot, while held"
        );
        drop(db);
        for i in 0..KEPT {
            drop(Db::for_home(&scratch(&format!("db-slot-goes-{i}"))).unwrap());
        }
        assert!(weak.upgrade().is_none(), "nothing kept it open");
        drop(Db::for_home(&scratch("db-slot-goes-next")).unwrap());
        assert!(!registry(&key).homes.contains_key(&key), "its slot went");
    }

    /// **A home whose open failed waits [`RETRY_AFTER`], and only that home**
    /// (#1673): another home opens meanwhile; once the wait is over it's tried
    /// again, and a success forgets the failure.
    #[test]
    fn a_failed_open_holds_back_its_own_home_alone_until_its_wait_is_over() {
        let root = scratch("db-backoff-own");
        std::fs::create_dir(root.join(file_name())).unwrap();
        assert!(Db::for_home(&root).is_err());
        assert!(
            Db::for_home(&scratch("db-backoff-another")).is_ok(),
            "another home isn't held back"
        );
        std::fs::remove_dir(root.join(file_name())).unwrap();
        assert!(Db::for_home(&root).is_err(), "not tried again yet");
        let Some(long_ago) =
            std::time::Instant::now().checked_sub(RETRY_AFTER + Duration::from_secs(1))
        else {
            eprintln!("this machine hasn't been up RETRY_AFTER: not run");
            return;
        };
        let key = std::fs::canonicalize(&root).unwrap();
        registry(&key)
            .failed
            .get_mut(&key)
            .expect("its failure is kept")
            .0 = long_ago;
        assert!(
            Db::for_home(&root).is_ok(),
            "tried again once its wait is over"
        );
        assert!(
            !registry(&key).failed.contains_key(&key),
            "and its failure forgotten"
        );
    }

    /// **A home whose database wouldn't open isn't tried again at once**
    /// (#1050's re-review, minor 2): while it can't be used, every read and
    /// write goes to the files, and each would otherwise try the open again,
    /// waiting up to the busy timeout.
    #[test]
    fn a_home_whose_database_would_not_open_is_not_tried_again_at_once() {
        let root = scratch("db-backoff");
        std::fs::create_dir(root.join(file_name())).unwrap();
        assert!(Db::for_home(&root).is_err());
        std::fs::remove_dir(root.join(file_name())).unwrap();
        let again = Db::for_home(&root).err().expect("not tried again yet");
        assert!(format!("{again:#}").contains("tried again"), "{again:#}");
    }
}
