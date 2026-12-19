//! **The conversation timelines in the database** (spec §3): the `events` and
//! `rooms` tables, and bringing them up to the JSONL files.

use crate::event::{Actor, Event, EventKind};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The timeline tables. **`events` is keyed by a line's byte offset in its
/// file, not by seq**: today's readers follow file order, and a timeline
/// written before the append lock (`Timeline::append`) can hold one seq twice.
/// `seq` has its own index.
///
/// **`rooms` is one row per file**: the conversation of its first entry (what
/// `Store::conversations` reads today), the highest seq, the last entry's
/// `at`, how many bytes of the file have been imported, and where the last
/// imported line starts, so a rewrite under it can be noticed.
pub const SCHEMA_SQL: &str = "
CREATE TABLE events (
    slug         TEXT    NOT NULL,
    off          INTEGER NOT NULL,
    seq          INTEGER NOT NULL,
    conv         TEXT,
    at           INTEGER,
    kind         TEXT,
    actor_origin TEXT,
    actor_id     TEXT,
    instance     TEXT,
    convo        INTEGER,
    spoken       INTEGER,
    rfc724       TEXT,
    line         TEXT    NOT NULL,
    PRIMARY KEY (slug, off)
);
CREATE INDEX events_seq ON events (slug, seq);
CREATE INDEX events_kind ON events (slug, kind, off);
CREATE INDEX events_convo ON events (slug, convo, off);
CREATE INDEX events_rfc724 ON events (rfc724) WHERE rfc724 IS NOT NULL;
CREATE TABLE rooms (
    slug     TEXT    PRIMARY KEY,
    conv     TEXT,
    tip      INTEGER NOT NULL,
    at       INTEGER NOT NULL,
    len      INTEGER NOT NULL,
    last_off INTEGER
);
";

/// **What a line puts in `events`'s index columns**, every one read from the
/// line itself (ADR 0011 §7 item 8). The readers still decide everything in
/// Rust: these only narrow what they read.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Columns {
    pub seq: u64,
    pub conv: Option<String>,
    pub at: Option<u64>,
    pub kind: Option<String>,
    /// `person`, `agent`, `core`, `harness` or `app`.
    pub actor_origin: Option<String>,
    /// A person's address, an agent's `human/agent`, or an app's name.
    pub actor_id: Option<String>,
    /// The agent a `TurnOutcome`, `WorkOutcome` or `Changed` is about.
    pub instance: Option<String>,
    /// [`EventKind::is_conversation`]. It can't be derived from `kind` alone:
    /// a `TurnOutcome` counts only with a reply.
    pub convo: Option<bool>,
    /// Spoken on a call: a `Said` with no message behind it.
    pub spoken: Option<bool>,
    /// The message a `Said`, `Reacted`, `WasRead` or `Arrived` is about.
    pub rfc724: Option<String>,
}
// **An empty column means the importing build couldn't say**: the line was
// of a kind it didn't know. So every query that narrows by a column counts
// those rows in, and returns a superset of what the Rust rule passes, never
// fewer (ADR 0011 §7 item 3): a later build sharing this file may know the
// kind. What an existing kind derives is fixed by `db::SCHEMA` (#1043
// review, I3).

impl Columns {
    /// `None` for a line with no seq, which isn't a record at all, and is
    /// skipped as the file readers skip it. A line of a kind this build
    /// doesn't know keeps its seq, kind, `at` and conversation, and nothing
    /// else.
    pub fn of(line: &[u8]) -> Option<Columns> {
        let v: Value = serde_json::from_slice(line).ok()?;
        let mut c = Columns {
            seq: v.get("seq")?.as_u64()?,
            conv: v.get("conv").and_then(Value::as_str).map(str::to_owned),
            at: v.get("at").and_then(Value::as_u64),
            kind: v.get("kind").and_then(Value::as_str).map(str::to_owned),
            ..Columns::default()
        };
        let Ok(e) = serde_json::from_value::<Event>(v) else {
            return Some(c);
        };
        let (origin, id) = match &e.actor {
            Actor::Person { address, .. } => ("person", Some(address.clone())),
            Actor::Agent { instance } => ("agent", Some(instance.to_string())),
            Actor::Core => ("core", None),
            Actor::Harness => ("harness", None),
            Actor::App { app } => ("app", Some(app.clone())),
        };
        c.actor_origin = Some(origin.to_owned());
        c.actor_id = id;
        c.convo = Some(e.kind.is_conversation());
        c.spoken = Some(e.is_call_utterance());
        c.instance = match &e.kind {
            EventKind::TurnOutcome { instance, .. }
            | EventKind::WorkOutcome { instance, .. }
            | EventKind::Changed { instance, .. }
            | EventKind::Stopped { instance, .. } => Some(instance.to_string()),
            _ => None,
        };
        c.rfc724 = match &e.kind {
            EventKind::Said { msg: Some(m), .. } => Some(m.rfc724.clone()),
            EventKind::Reacted { target, .. } => Some(target.rfc724.clone()),
            EventKind::WasRead { rfc724, .. } | EventKind::Arrived { rfc724, .. } => {
                Some(rfc724.clone())
            }
            _ => None,
        }
        .filter(|r| !r.is_empty());
        Some(c)
    }
}

/// A timeline's file: `root/conv/<slug>.jsonl`, as `Timeline::open` names it.
pub fn file_of(root: &Path, slug: &str) -> PathBuf {
    root.join("conv").join(format!("{slug}.jsonl"))
}

/// Every room's slug, sorted, with what [`catch_up_all`] found.
pub type EveryRoom = Vec<(String, Caught)>;

/// What [`catch_up`] found: the room's tip, and how many lines it imported.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Caught {
    /// The highest seq the room has had. It never goes down (spec §2).
    pub tip: u64,
    /// Lines this call imported.
    pub lines: u64,
}

fn upsert_room(
    conn: &Connection,
    slug: &str,
    conv: &Option<String>,
    tip: u64,
    at: u64,
    len: u64,
    last_off: Option<u64>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO rooms (slug, conv, tip, at, len, last_off) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT (slug) DO UPDATE SET conv = excluded.conv, tip = excluded.tip, \
         at = excluded.at, len = excluded.len, last_off = excluded.last_off",
        params![
            slug,
            conv,
            tip as i64,
            at as i64,
            len as i64,
            last_off.map(|o| o as i64)
        ],
    )?;
    Ok(())
}

/// **Whether `f`, at `off`, holds `line` and its newline**, byte for byte. A
/// file that ends first doesn't; **a read that fails is an error** (#1043
/// review, Minor 2): a disk that can't be read says nothing about what the
/// file holds.
fn holds(f: &mut std::fs::File, file: &Path, off: u64, line: &str) -> Result<bool> {
    f.seek(SeekFrom::Start(off))?;
    let mut there = vec![0u8; line.len() + 1];
    match f.read_exact(&mut there) {
        Ok(()) => Ok(there[..line.len()] == *line.as_bytes() && there[line.len()] == b'\n'),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e).with_context(|| format!("read {}", file.display())),
    }
}

/// **Where the file and what the database read of it still agree**: the
/// last line of the longest run of lines read, from the first, that the file
/// `now` bytes long still holds whole, byte for byte, as its offset, `at`,
/// and where it ends. `None` when they agree on no line.
///
/// - **A power cut leaves a prefix,** so the last line read that the file
///   holds whole is checked first, and is the answer when it holds.
/// - **Otherwise every line read is checked from the first** (Yuki,
///   2026-10-14, on #1050's I1): a backup was put back, or an older build
///   wrote over lines a power cut had taken.
fn agreed(conn: &Connection, file: &Path, slug: &str, now: u64) -> Result<Option<(u64, u64, u64)>> {
    let mut f = std::fs::File::open(file).with_context(|| format!("open {}", file.display()))?;
    let row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(u64, u64, String)> {
        Ok((
            r.get::<_, i64>(0)? as u64,
            r.get::<_, Option<i64>>(1)?.unwrap_or(0) as u64,
            r.get(2)?,
        ))
    };
    // Whole when its newline, at `off + len`, is in the file too.
    let whole = |off: u64, line: &str| off + (line.len() as u64) < now;
    let mut last = None;
    {
        let mut st = conn.prepare(
            "SELECT off, at, line FROM events WHERE slug = ?1 AND off < ?2 ORDER BY off DESC",
        )?;
        let mut rows = st.query(params![slug, now as i64])?;
        while let Some(r) = rows.next()? {
            let (off, at, line) = row(r)?;
            if whole(off, &line) {
                last = Some((off, at, line));
                break;
            }
        }
    }
    let Some((off, at, line)) = last else {
        return Ok(None);
    };
    if holds(&mut f, file, off, &line)? {
        return Ok(Some((off, at, off + line.len() as u64 + 1)));
    }
    let mut st = conn.prepare("SELECT off, at, line FROM events WHERE slug = ?1 ORDER BY off")?;
    let mut rows = st.query([slug])?;
    let mut kept = None;
    while let Some(r) = rows.next()? {
        let (off, at, line) = row(r)?;
        if !whole(off, &line) || !holds(&mut f, file, off, &line)? {
            break;
        }
        kept = Some((off, at, off + line.len() as u64 + 1));
    }
    Ok(kept)
}

/// **Brings the database up to `conv/<slug>.jsonl`** and returns the room's
/// tip and how many lines it imported. Call it inside
/// [`super::Db::with_write`], so that two processes can't both import the
/// same lines.
///
/// - **One `stat` when nothing changed.** The file's length is compared with
///   the length last imported.
/// - **Only whole lines.** A line with no newline yet is still being written,
///   and is imported once it has one.
/// - **A line with no seq is skipped,** as the file readers skip it. A line
///   of a kind this build doesn't know is kept, with its seq.
/// - **The file is the record, and is always followed** (Yuki, 2026-10-13 on
///   PR 1's I2, and 2026-10-14 on #1050's I1). Where the file and what was
///   read part, the lines they agree on are kept ([`agreed`]), the rest
///   dropped and read again from the file, and the tip kept. A file that is
///   gone is an empty one. Before reading on from a file that has grown, the
///   last line read is checked byte for byte, so a rewrite under it is seen.
pub fn catch_up(conn: &Connection, root: &Path, slug: &str) -> Result<Caught> {
    // **Only inside a write transaction** (#1043 review, M4): in autocommit
    // mode a failure partway would leave events without their room's row,
    // and every later catch-up would fail on the key.
    if conn.is_autocommit() {
        anyhow::bail!("catch_up runs inside Db::with_write, not on a bare connection");
    }
    let file = file_of(root, slug);
    let known = conn
        .query_row(
            "SELECT conv, tip, at, len, last_off FROM rooms WHERE slug = ?1",
            [slug],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, i64>(2)? as u64,
                    r.get::<_, i64>(3)? as u64,
                    r.get::<_, Option<i64>>(4)?.map(|o| o as u64),
                ))
            },
        )
        .optional()?;
    let (mut conv, mut tip, mut at, mut len, mut last_off) = known.unwrap_or((None, 0, 0, 0, None));
    let now = match std::fs::metadata(&file) {
        // **Only a file is a timeline** (#1043 review, Minor 2): a directory
        // there can say its size is 0, and would be followed as an empty file.
        Ok(m) if !m.is_file() => anyhow::bail!("{} is not a file", file.display()),
        Ok(m) => Some(m.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("stat {}", file.display())),
    };
    let size = now.unwrap_or(0);
    if size == len {
        return Ok(Caught { tip, lines: 0 });
    }
    // **Grown on from what was read?** Its last line read, byte for byte.
    let grown_on = size > len
        && match last_off {
            None => true,
            Some(off) => {
                let stored: String = conn.query_row(
                    "SELECT line FROM events WHERE slug = ?1 AND off = ?2",
                    params![slug, off as i64],
                    |r| r.get(0),
                )?;
                let mut f = std::fs::File::open(&file)
                    .with_context(|| format!("open {}", file.display()))?;
                holds(&mut f, &file, off, &stored)?
            }
        };
    let mut repaired = false;
    if !grown_on {
        // **The file is the record, and the database only its copy** (Yuki,
        // 2026-10-13 on PR 1's I2, and 2026-10-14 on #1050's I1). A power cut
        // cut it short, a backup was put back, or an older build appended
        // where a power cut left off: what they agree on is kept, the rest
        // dropped and read again from the file. The tip stays, so this build
        // hands out none of those seqs again; a line the file holds now may
        // carry one already handed out, and that is said. A file that is gone
        // is an empty one (the plan's ruling 2).
        let kept = match now {
            Some(n) => agreed(conn, &file, slug, n)?,
            None => None,
        };
        let new_len = kept.map(|k| k.2).unwrap_or(0);
        let (dropped, first, last): (i64, Option<i64>, Option<i64>) = conn.query_row(
            "SELECT count(*), min(seq), max(seq) FROM events WHERE slug = ?1 AND off >= ?2",
            params![slug, new_len as i64],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        conn.execute(
            "DELETE FROM events WHERE slug = ?1 AND off >= ?2",
            params![slug, new_len as i64],
        )?;
        eprintln!(
            "vilago: {} {} and the database had read {len} bytes of it. They agree on the \
             first {new_len}; the {dropped} lines it had past them{} are dropped, and the file \
             is read from there. Seqs up to {tip} were handed out, so a line the file holds now \
             may carry one again.",
            file.display(),
            match now {
                Some(n) => format!("is {n} bytes,"),
                None => "is gone,".to_owned(),
            },
            match (first, last) {
                (Some(a), Some(b)) => format!(" (seqs {a} to {b})"),
                _ => String::new(),
            },
        );
        repaired = true;
        len = new_len;
        last_off = kept.map(|k| k.0);
        at = kept.map(|k| k.1).unwrap_or(0);
        // With no line left, nothing names the room, and the room list leaves
        // it out as a directory listing leaves out a file that is gone.
        if kept.is_none() {
            conv = None;
        }
        if now.is_none() || size == len {
            upsert_room(conn, slug, &conv, tip, at, len, last_off)?;
            return Ok(Caught { tip, lines: 0 });
        }
    }
    let mut f = std::fs::File::open(&file).with_context(|| format!("open {}", file.display()))?;
    f.seek(SeekFrom::Start(len))?;
    let mut lines = std::io::BufReader::new(f);
    let mut insert = conn.prepare_cached(
        "INSERT INTO events (slug, off, seq, conv, at, kind, actor_origin, actor_id, instance, \
         convo, spoken, rfc724, line) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )?;
    let mut off = len;
    let mut buf = Vec::new();
    let mut lines_in = 0u64;
    loop {
        buf.clear();
        let n = lines.read_until(b'\n', &mut buf)?;
        // The end, or a line still being written: it's imported once whole.
        if n == 0 || buf.last() != Some(&b'\n') {
            break;
        }
        let here = off;
        off += n as u64;
        let line = &buf[..n - 1];
        let Some(c) = Columns::of(line) else { continue };
        let Ok(text) = std::str::from_utf8(line) else {
            continue;
        };
        insert.execute(params![
            slug,
            here as i64,
            c.seq as i64,
            c.conv,
            c.at.map(|a| a as i64),
            c.kind,
            c.actor_origin,
            c.actor_id,
            c.instance,
            c.convo,
            c.spoken,
            c.rfc724,
            text,
        ])?;
        lines_in += 1;
        tip = tip.max(c.seq);
        if let Some(a) = c.at {
            at = a;
        }
        // **Named by its first line this build can read** (#1043 review,
        // M8), as `Store::conversations` names it.
        if conv.is_none() && c.actor_origin.is_some() {
            conv = c.conv;
        }
        last_off = Some(here);
    }
    // **Nothing new, nothing written** (#1043 review, M2): a line still being
    // written leaves the room as it was.
    if off == len && !repaired {
        return Ok(Caught { tip, lines: 0 });
    }
    upsert_room(conn, slug, &conv, tip, at, off, last_off)?;
    Ok(Caught {
        tip,
        lines: lines_in,
    })
}

/// **Every timeline in `conv/`, caught up**, including files the database
/// hasn't seen yet (one an older build made while rolled back) and rooms it
/// has read whose file is now gone. Each file is caught up in its own
/// transaction, and only when its file's length has moved. Returns each slug,
/// sorted, with what was caught up. A damaged database
/// ([`super::damaged`]) stops it with that error; a file that can't be read
/// is said and left out.
pub fn catch_up_all(db: &super::Db) -> Result<EveryRoom> {
    let dir = db.root().join("conv");
    let mut slugs = std::collections::BTreeSet::new();
    match std::fs::read_dir(&dir) {
        Ok(entries) => {
            for entry in entries {
                let p = entry?.path();
                if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                if let Some(slug) = p.file_stem().and_then(|s| s.to_str()) {
                    slugs.insert(slug.to_owned());
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("list {}", dir.display())),
    }
    // **And every room already read, whose file may be gone** (#1043
    // review, I1): it's followed down to nothing at the start, not on some
    // later read of that room.
    let read: std::collections::HashMap<String, (u64, u64)> = db.with_read(|c| {
        let mut st = c.prepare("SELECT slug, tip, len FROM rooms")?;
        let v = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    (r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u64),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    })?;
    slugs.extend(read.keys().cloned());
    let mut out = Vec::with_capacity(slugs.len());
    for slug in slugs {
        // **Nothing changed, no write lock** (#1050's review, M5): the room
        // list runs this on every capture tick, and a write lock a room held
        // up every other write. One `stat`, against the length last read.
        if let Some(&(tip, len)) = read.get(&slug) {
            let size = match std::fs::metadata(file_of(db.root(), &slug)) {
                Ok(m) if m.is_file() => Some(m.len()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(0),
                _ => None,
            };
            if size == Some(len) {
                out.push((slug, Caught { tip, lines: 0 }));
                continue;
            }
        }
        match db.with_write(|tx| catch_up(tx, db.root(), &slug)) {
            Ok(caught) => out.push((slug, caught)),
            Err(e) if super::damaged(&e) => return Err(e),
            // **One timeline that can't be read doesn't stop the rest**
            // (#1043 review, Minor 3): before the store only that room
            // failed. Its first read or write tries again.
            Err(e) => eprintln!(
                "vilago: {} isn't caught up ({e:#}); its first read or write tries again",
                file_of(db.root(), &slug).display()
            ),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN: &str = include_str!("../../tests/stores/timeline.jsonl");

    fn golden(seq: u64) -> Columns {
        let line = GOLDEN
            .lines()
            .find(|l| {
                serde_json::from_str::<serde_json::Value>(l).unwrap()["seq"].as_u64() == Some(seq)
            })
            .unwrap();
        Columns::of(line.as_bytes()).unwrap()
    }

    fn s(v: &str) -> Option<String> {
        Some(v.to_owned())
    }

    /// **Every column comes from the line itself** (ADR 0011 §7 item 8), one
    /// line of each shape the golden timeline has.
    #[test]
    #[allow(clippy::type_complexity)]
    fn the_columns_come_from_the_line_itself() {
        // (seq, kind, origin, id, instance, convo, spoken, rfc724)
        let want: &[(
            u64,
            &str,
            &str,
            Option<&str>,
            Option<&str>,
            bool,
            bool,
            Option<&str>,
        )] = &[
            (
                1,
                "said",
                "person",
                Some("yuki@x"),
                None,
                true,
                false,
                Some("m1@x"),
            ),
            (2, "said", "agent", Some("yuki/j1"), None, true, true, None),
            (
                4,
                "reacted",
                "person",
                Some("yuki@x"),
                None,
                false,
                false,
                Some("m1@x"),
            ),
            (
                5,
                "was_read",
                "harness",
                None,
                None,
                false,
                false,
                Some("m1@x"),
            ),
            (
                7,
                "app_action",
                "app",
                Some("tasks"),
                None,
                false,
                false,
                None,
            ),
            (
                8,
                "turn_outcome",
                "agent",
                Some("yuki/j1"),
                Some("yuki/j1"),
                true,
                false,
                None,
            ),
            (
                9,
                "work_outcome",
                "agent",
                Some("yuki/j2"),
                Some("yuki/j2"),
                false,
                false,
                None,
            ),
            (
                10,
                "changed",
                "harness",
                None,
                Some("yuki/j1"),
                false,
                false,
                None,
            ),
            (
                14,
                "app_said",
                "app",
                Some("tasks"),
                None,
                true,
                false,
                None,
            ),
            (
                15,
                "arrived",
                "core",
                None,
                None,
                false,
                false,
                Some("m3@x"),
            ),
            (
                3,
                "said",
                "person",
                Some("ann@x"),
                None,
                true,
                false,
                Some("m2@x"),
            ),
            (
                6,
                "was_read",
                "harness",
                None,
                None,
                false,
                false,
                Some("m1@x"),
            ),
            (
                11,
                "changed",
                "harness",
                None,
                Some("yuki/j1"),
                false,
                false,
                None,
            ),
            (12, "delivery", "core", None, None, false, false, None),
            (
                13,
                "task",
                "person",
                Some("yuki@x"),
                None,
                false,
                false,
                None,
            ),
            (18, "retracted", "harness", None, None, false, false, None),
            (
                19,
                "stopped",
                "harness",
                None,
                Some("yuki/j1"),
                false,
                false,
                None,
            ),
            (
                20,
                "stopped",
                "harness",
                None,
                Some("yuki/j1"),
                false,
                false,
                None,
            ),
            (16, "fired", "harness", None, None, true, false, None),
            (17, "decision", "harness", None, None, false, false, None),
        ];
        assert_eq!(
            want.len(),
            GOLDEN.lines().count(),
            "every golden line is here"
        );
        // **The columns are saved**, so a change to what an existing kind
        // derives leaves every row already imported stale (#1043 review, I3).
        let bump = "a change to an existing kind's columns needs db::SCHEMA bumped";
        for &(seq, kind, origin, id, instance, convo, spoken, rfc724) in want {
            let c = golden(seq);
            assert_eq!(c.seq, seq);
            assert_eq!(c.conv, s("room-1"), "seq {seq}: {bump}");
            assert_eq!(c.at, Some(1_759_399_999 + seq), "seq {seq}: {bump}");
            assert_eq!(c.kind, s(kind), "seq {seq}: {bump}");
            assert_eq!(c.actor_origin, s(origin), "seq {seq}: {bump}");
            assert_eq!(c.actor_id.as_deref(), id, "seq {seq}: {bump}");
            assert_eq!(c.instance.as_deref(), instance, "seq {seq}: {bump}");
            assert_eq!(c.convo, Some(convo), "seq {seq}: {bump}");
            assert_eq!(c.spoken, Some(spoken), "seq {seq}: {bump}");
            assert_eq!(c.rfc724.as_deref(), rfc724, "seq {seq}: {bump}");
        }
    }

    #[test]
    fn a_turn_outcome_with_no_reply_is_not_conversation() {
        let line = br#"{"seq":3,"at":9,"conv":"c","actor":{"origin":"agent","instance":{"human":"yuki","agent":"j1"}},"cause":null,"kind":"turn_outcome","instance":{"human":"yuki","agent":"j1"},"reply":null,"ok":true,"note":null,"usage":null}"#;
        assert_eq!(Columns::of(line).unwrap().convo, Some(false));
    }

    /// **A line with no seq is not a record** (#676): a torn write, bytes that
    /// are not UTF-8, or no JSON at all. The file readers skip it, and so does
    /// the import.
    #[test]
    fn a_line_with_no_seq_is_not_a_record() {
        assert!(Columns::of(br#"{"at":1,"conv":"c"}"#).is_none());
        assert!(Columns::of(br#"{"seq":19,"at":17"#).is_none());
        assert!(Columns::of(b"not json").is_none());
        assert!(Columns::of(&[b'{', 0xff, 0xfe, b'}']).is_none());
        assert!(Columns::of(b"").is_none());
    }

    /// **A line of a kind this build doesn't know keeps what any line has**:
    /// its seq, above all, which is never handed out again (#676).
    #[test]
    fn a_line_of_an_unknown_kind_keeps_only_what_any_line_has() {
        let c = Columns::of(br#"{"seq":19,"at":5,"conv":"c","actor":{"origin":"harness"},"cause":null,"kind":"from_a_newer_build"}"#).unwrap();
        assert_eq!(c.seq, 19);
        assert_eq!(c.kind, s("from_a_newer_build"));
        assert_eq!(c.at, Some(5));
        assert_eq!(c.conv, s("c"));
        assert_eq!(
            (
                c.actor_origin,
                c.actor_id,
                c.instance,
                c.convo,
                c.spoken,
                c.rfc724
            ),
            (None, None, None, None, None, None)
        );
    }

    use crate::db::Db;
    use crate::event::{Actor, EventKind};
    use crate::ids::ConvId;
    use crate::test_support::scratch;
    use crate::timeline::Timeline;
    use std::io::Write;

    fn home_with(tag: &str, slug: &str, bytes: &[u8]) -> (std::path::PathBuf, Db) {
        let root = scratch(tag);
        std::fs::create_dir_all(root.join("conv")).unwrap();
        std::fs::write(file_of(&root, slug), bytes).unwrap();
        let db = Db::open(&root).unwrap();
        (root, db)
    }

    fn up(db: &Db, slug: &str) -> anyhow::Result<u64> {
        db.with_write(|tx| catch_up(tx, db.root(), slug).map(|c| c.tip))
    }

    fn all(db: &Db) -> Vec<String> {
        catch_up_all(db)
            .unwrap()
            .into_iter()
            .map(|(s, _)| s)
            .collect()
    }

    fn seqs(db: &Db, slug: &str) -> Vec<u64> {
        db.with_read(|c| {
            let mut st = c.prepare("SELECT seq FROM events WHERE slug = ?1 ORDER BY off")?;
            let v = st
                .query_map([slug], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            Ok(v.into_iter().map(|n| n as u64).collect())
        })
        .unwrap()
    }

    /// (conv, tip, at, len)
    fn room(db: &Db, slug: &str) -> (Option<String>, u64, u64, u64) {
        db.with_read(|c| {
            Ok(c.query_row(
                "SELECT conv, tip, at, len FROM rooms WHERE slug = ?1",
                [slug],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, i64>(1)? as u64,
                        r.get::<_, i64>(2)? as u64,
                        r.get::<_, i64>(3)? as u64,
                    ))
                },
            )?)
        })
        .unwrap()
    }

    fn append_raw(root: &std::path::Path, slug: &str, bytes: &[u8]) {
        std::fs::OpenOptions::new()
            .append(true)
            .open(file_of(root, slug))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    #[test]
    fn every_line_of_a_file_is_imported_in_file_order() {
        let (root, db) = home_with("tl-all", "room-1", GOLDEN.as_bytes());
        assert_eq!(up(&db, "room-1").unwrap(), 20);
        assert_eq!(seqs(&db, "room-1"), (1..=20).collect::<Vec<_>>());
        let len = std::fs::metadata(file_of(&root, "room-1")).unwrap().len();
        assert_eq!(
            room(&db, "room-1"),
            (Some("room-1".into()), 20, 1_759_400_019, len)
        );
    }

    /// **Only what was appended since is read**, through the writer the
    /// harness uses.
    #[test]
    fn only_the_lines_after_the_last_import_are_imported() {
        let (root, db) = home_with("tl-more", "room-1", GOLDEN.as_bytes());
        up(&db, "room-1").unwrap();
        let tl = Timeline::open(&root, &ConvId("room-1".into())).unwrap();
        tl.append(
            Actor::Harness,
            None,
            EventKind::Decision {
                what: "w".into(),
                reason: "r".into(),
            },
        )
        .unwrap();
        assert_eq!(up(&db, "room-1").unwrap(), 21);
        assert_eq!(seqs(&db, "room-1"), (1..=21).collect::<Vec<_>>());
        assert_eq!(up(&db, "room-1").unwrap(), 21, "and nothing twice");
        assert_eq!(seqs(&db, "room-1").len(), 21);
    }

    #[test]
    fn a_line_still_being_written_waits_until_it_is_whole() {
        let (root, db) = home_with("tl-partial", "room-1", GOLDEN.as_bytes());
        let len = std::fs::metadata(file_of(&root, "room-1")).unwrap().len();
        append_raw(
            &root,
            "room-1",
            br#"{"seq":21,"at":1759400020,"conv":"room-1","#,
        );
        assert_eq!(up(&db, "room-1").unwrap(), 20);
        assert_eq!(
            room(&db, "room-1").3,
            len,
            "the half line is not counted as read"
        );
        append_raw(
            &root,
            "room-1",
            b"\"actor\":{\"origin\":\"harness\"},\"cause\":null,\"kind\":\"decision\",\"what\":\"w\",\"reason\":\"r\"}\n",
        );
        assert_eq!(up(&db, "room-1").unwrap(), 21);
    }

    /// **A write cut short is skipped, and the import goes on** (#676): the
    /// next append ends the torn line first, so it reads as one bad line.
    #[test]
    fn a_torn_line_is_skipped_and_what_follows_it_is_imported() {
        let (root, db) = home_with("tl-torn", "room-1", GOLDEN.as_bytes());
        append_raw(&root, "room-1", br#"{"seq":21,"at":17"#);
        let tl = Timeline::open(&root, &ConvId("room-1".into())).unwrap();
        let e = tl
            .append(
                Actor::Harness,
                None,
                EventKind::Decision {
                    what: "w".into(),
                    reason: "r".into(),
                },
            )
            .unwrap();
        assert_eq!(up(&db, "room-1").unwrap(), e.seq);
        let got = seqs(&db, "room-1");
        assert_eq!(got.len(), 21, "the torn line is not a record: {got:?}");
        assert_eq!(*got.last().unwrap(), e.seq);
    }

    #[test]
    fn a_line_of_a_kind_this_build_does_not_know_keeps_its_seq() {
        let mut bytes = GOLDEN.as_bytes().to_vec();
        bytes.extend_from_slice(
            b"{\"seq\":21,\"at\":1759400020,\"conv\":\"room-1\",\"actor\":{\"origin\":\"harness\"},\"cause\":null,\"kind\":\"from_a_newer_build\"}\n",
        );
        let (_root, db) = home_with("tl-unknown", "room-1", &bytes);
        assert_eq!(up(&db, "room-1").unwrap(), 21);
        let kind: String = db
            .with_read(|c| {
                Ok(c.query_row(
                    "SELECT kind FROM events WHERE slug = 'room-1' AND seq = 21",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(kind, "from_a_newer_build");
    }

    /// **A timeline written before the append lock can hold one seq twice**
    /// (`Timeline::append`: "three appends produced two distinct seqs"). Both
    /// lines are kept, in file order, as the file readers keep them.
    #[test]
    fn a_file_written_before_the_append_lock_keeps_both_lines_of_a_seq() {
        let line = |seq: u64| {
            format!(
                "{{\"seq\":{seq},\"at\":1,\"conv\":\"r\",\"actor\":{{\"origin\":\"harness\"}},\"cause\":null,\"kind\":\"decision\",\"what\":\"w\",\"reason\":\"r\"}}\n"
            )
        };
        let bytes = [line(1), line(2), line(2), line(3)].concat();
        let (_root, db) = home_with("tl-dup", "r", bytes.as_bytes());
        assert_eq!(up(&db, "r").unwrap(), 3);
        assert_eq!(seqs(&db, "r"), vec![1, 2, 2, 3]);
    }

    /// (tip in rooms, lines in events)
    fn kept(db: &Db, slug: &str) -> (u64, usize) {
        (room(db, slug).1, seqs(db, slug).len())
    }

    /// The byte length of the golden file's first `n` lines.
    fn first_lines(n: usize) -> usize {
        GOLDEN.split_inclusive('\n').take(n).map(str::len).sum()
    }

    /// **A file cut short is followed** (Yuki, 2026-10-13, the review's I2): a
    /// power cut lost lines the database kept. What the file still has is
    /// what was read, so the rows past its end are dropped, and the tip stays,
    /// so their seqs are never handed out again.
    #[test]
    fn a_file_cut_short_keeps_the_lines_it_still_has_and_its_tip() {
        let (root, db) = home_with("tl-cut", "room-1", GOLDEN.as_bytes());
        up(&db, "room-1").unwrap();
        std::fs::write(
            file_of(&root, "room-1"),
            &GOLDEN.as_bytes()[..first_lines(12)],
        )
        .unwrap();
        assert_eq!(up(&db, "room-1").unwrap(), 20, "the tip stays");
        assert_eq!(seqs(&db, "room-1"), (1..=12).collect::<Vec<_>>());
        assert_eq!(room(&db, "room-1").3, first_lines(12) as u64);
    }

    /// **Cut in the middle of a line**, the whole lines before it are kept,
    /// and the half line waits, as one still being written does.
    #[test]
    fn a_file_cut_in_the_middle_of_a_line_keeps_the_whole_lines_before_it() {
        let (root, db) = home_with("tl-cut-mid", "room-1", GOLDEN.as_bytes());
        up(&db, "room-1").unwrap();
        let cut = first_lines(12) + 20;
        std::fs::write(file_of(&root, "room-1"), &GOLDEN.as_bytes()[..cut]).unwrap();
        up(&db, "room-1").unwrap();
        assert_eq!(seqs(&db, "room-1"), (1..=12).collect::<Vec<_>>());
        assert_eq!(room(&db, "room-1").3, first_lines(12) as u64);
    }

    /// **A file that is gone is an empty one** (the plan's ruling 2): the
    /// room's rows go, its tip stays, and a file put back later is read again.
    #[test]
    fn a_file_that_is_gone_empties_its_room_and_keeps_its_tip() {
        let (root, db) = home_with("tl-gone", "room-1", GOLDEN.as_bytes());
        up(&db, "room-1").unwrap();
        std::fs::remove_file(file_of(&root, "room-1")).unwrap();
        assert_eq!(up(&db, "room-1").unwrap(), 20);
        assert_eq!(kept(&db, "room-1"), (20, 0));
        assert_eq!(
            room(&db, "room-1").0,
            None,
            "no line names it, so the room list leaves it out, as a directory listing does"
        );
        std::fs::write(file_of(&root, "room-1"), GOLDEN).unwrap();
        up(&db, "room-1").unwrap();
        assert_eq!(seqs(&db, "room-1").len(), 20, "put back, it is read again");
        assert_eq!(
            room(&db, "room-1").0,
            Some("room-1".into()),
            "and named again"
        );
    }

    /// **Catching up every timeline follows one whose file is gone** (the I1
    /// case, now followed rather than refused).
    #[test]
    fn catching_up_every_timeline_follows_one_whose_file_is_gone() {
        let (root, db) = home_with("tl-every-gone", "room-1", GOLDEN.as_bytes());
        std::fs::write(file_of(&root, "room-2"), GOLDEN.replace("room-1", "room-2")).unwrap();
        all(&db);
        std::fs::remove_file(file_of(&root, "room-2")).unwrap();
        assert_eq!(all(&db), vec!["room-1", "room-2"]);
        assert_eq!(kept(&db, "room-2"), (20, 0));
    }

    /// **A shorter file that differs is followed from where they agree**
    /// (Yuki, 2026-10-14, on #1050's I1): the file is the record and the
    /// database only its copy. The lines both still hold are kept, the rest
    /// read again from the file, and the tip stays.
    #[test]
    fn a_shorter_file_that_differs_is_followed_from_where_they_agree() {
        let (root, db) = home_with("tl-cut-differs", "room-1", GOLDEN.as_bytes());
        up(&db, "room-1").unwrap();
        let mut other = GOLDEN.as_bytes()[..first_lines(12)].to_vec();
        let twelfth = first_lines(11);
        // The twelfth line's seq, 12, becomes 92.
        let at = twelfth + other[twelfth..].iter().position(|&b| b == b'1').unwrap();
        other[at] = b'9';
        std::fs::write(file_of(&root, "room-1"), other).unwrap();
        assert_eq!(up(&db, "room-1").unwrap(), 92);
        let mut want: Vec<u64> = (1..=11).collect();
        want.push(92);
        assert_eq!(seqs(&db, "room-1"), want);
        assert_eq!(room(&db, "room-1").3, first_lines(12) as u64);
    }

    /// **A file rewritten under the last line read is followed** too, when it
    /// is longer now: a restored backup that has since grown, or an older
    /// build's appends after a power cut (#1050's I1).
    #[test]
    fn a_file_rewritten_under_the_last_line_read_is_followed_from_where_they_agree() {
        let (root, db) = home_with("tl-rewritten", "room-1", GOLDEN.as_bytes());
        up(&db, "room-1").unwrap();
        let mut other = GOLDEN.replace("\"seq\":20,", "\"seq\":81,").into_bytes();
        other.extend_from_slice(
            b"{\"seq\":82,\"at\":1,\"conv\":\"room-1\",\"actor\":{\"origin\":\"harness\"},\"cause\":null,\"kind\":\"decision\",\"what\":\"w\",\"reason\":\"r\"}\n",
        );
        std::fs::write(file_of(&root, "room-1"), &other).unwrap();
        assert_eq!(up(&db, "room-1").unwrap(), 82);
        let mut want: Vec<u64> = (1..=19).collect();
        want.extend([81, 82]);
        assert_eq!(seqs(&db, "room-1"), want);
        assert_eq!(room(&db, "room-1").3, other.len() as u64);
    }

    /// **Nothing changed, no write lock** (#1050's review, M5): the room list
    /// catches every timeline up on each capture tick, and a write lock a
    /// room, with nothing to import, held up every other write.
    #[test]
    fn catching_up_every_timeline_takes_no_write_lock_when_nothing_changed() {
        let (_root, db) = home_with("tl-no-lock", "room-1", GOLDEN.as_bytes());
        all(&db);
        let other = rusqlite::Connection::open(db.path()).unwrap();
        other.execute_batch("BEGIN IMMEDIATE;").unwrap();
        let started = std::time::Instant::now();
        let listed = all(&db);
        let took = started.elapsed();
        other.execute_batch("COMMIT;").unwrap();
        assert_eq!(listed, vec!["room-1"]);
        assert!(
            took < std::time::Duration::from_secs(2),
            "waited {took:?} on the write lock"
        );
    }

    /// **A file that can't be read is an error, and nothing is dropped**
    /// (#1043 review, Minor 2): a directory there can say its size is 0, and
    /// would be followed as an empty file.
    #[test]
    fn a_file_that_cannot_be_read_is_an_error_and_nothing_is_dropped() {
        let (root, db) = home_with("tl-unreadable", "room-1", GOLDEN.as_bytes());
        up(&db, "room-1").unwrap();
        std::fs::remove_file(file_of(&root, "room-1")).unwrap();
        std::fs::create_dir(file_of(&root, "room-1")).unwrap();
        assert!(up(&db, "room-1").is_err(), "a directory is no timeline");
        assert_eq!(seqs(&db, "room-1").len(), 20);
    }

    /// **One timeline that can't be read doesn't stop the rest** (#1043
    /// review, Minor 3): it is said and skipped, and its first read or write
    /// tries again. Before the store, only that room failed.
    #[test]
    fn catching_up_every_timeline_skips_one_that_cannot_be_read() {
        let (root, db) = home_with("tl-skip", "room-1", GOLDEN.as_bytes());
        std::fs::create_dir(file_of(&root, "room-2")).unwrap();
        assert_eq!(all(&db), vec!["room-1"]);
        assert_eq!(seqs(&db, "room-1").len(), 20);
    }

    #[test]
    fn a_room_with_no_file_and_nothing_read_is_empty() {
        let root = scratch("tl-none");
        let db = Db::open(&root).unwrap();
        assert_eq!(up(&db, "never").unwrap(), 0);
    }

    /// **Two conversations whose ids share a slug share one file today**
    /// (`ConvId::slug` is lossy). The room keeps the file's, named by its first
    /// entry, as `Store::conversations` does.
    #[test]
    fn two_conversations_in_one_file_are_one_room_named_by_its_first() {
        let line = |seq: u64, conv: &str| {
            format!(
                "{{\"seq\":{seq},\"at\":1,\"conv\":\"{conv}\",\"actor\":{{\"origin\":\"harness\"}},\"cause\":null,\"kind\":\"decision\",\"what\":\"w\",\"reason\":\"r\"}}\n"
            )
        };
        let bytes = [line(1, "a b"), line(2, "a_b"), line(3, "a b")].concat();
        let (_root, db) = home_with("tl-collide", "a_b", bytes.as_bytes());
        assert_eq!(up(&db, "a_b").unwrap(), 3);
        assert_eq!(room(&db, "a_b").0, Some("a b".into()));
        assert_eq!(seqs(&db, "a_b"), vec![1, 2, 3]);
    }

    /// **Two processes catching up one file at once import each line once**:
    /// the harness and `vilago retract` (PR 2). Two `Db`s on one home are two
    /// connections, as two processes would have.
    #[test]
    fn two_writers_catching_up_at_once_import_each_line_once() {
        let (root, a) = home_with("tl-race", "room-1", GOLDEN.as_bytes());
        let b = Db::open(&root).unwrap();
        let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
        std::thread::scope(|s| {
            for db in [&a, &b] {
                let gate = gate.clone();
                s.spawn(move || {
                    gate.wait();
                    up(db, "room-1").unwrap();
                });
            }
        });
        assert_eq!(seqs(&a, "room-1").len(), 20);
        let len = std::fs::metadata(file_of(&root, "room-1")).unwrap().len();
        assert_eq!(room(&a, "room-1").3, len);
    }

    /// **Every file in `conv/`, a new one included**: a room an older build
    /// made while rolled back is imported at the next start (spec §2).
    #[test]
    fn every_timeline_in_conv_is_caught_up_and_a_new_one_too() {
        let (root, db) = home_with("tl-every", "room-1", GOLDEN.as_bytes());
        std::fs::write(file_of(&root, "room-2"), GOLDEN.replace("room-1", "room-2")).unwrap();
        std::fs::write(root.join("conv").join("notes.txt"), b"not a timeline").unwrap();
        assert_eq!(all(&db), vec!["room-1", "room-2"]);
        assert_eq!(seqs(&db, "room-2").len(), 20);
        std::fs::write(file_of(&root, "room-3"), GOLDEN.replace("room-1", "room-3")).unwrap();
        assert_eq!(all(&db), vec!["room-1", "room-2", "room-3"]);
        assert_eq!(room(&db, "room-3").0, Some("room-3".into()));
    }

    #[test]
    fn no_conv_directory_is_no_timelines() {
        let root = scratch("tl-noconv");
        let db = Db::open(&root).unwrap();
        assert!(all(&db).is_empty());
    }

    /// **Only inside a write transaction** (#1043 review, M4): in autocommit
    /// mode a failure partway would leave events without their room's row.
    #[test]
    fn catching_up_outside_a_transaction_is_refused() {
        let (root, db) = home_with("tl-autocommit", "room-1", GOLDEN.as_bytes());
        let c = rusqlite::Connection::open(db.path()).unwrap();
        let err = catch_up(&c, &root, "room-1").unwrap_err();
        assert!(format!("{err:#}").contains("with_write"), "{err:#}");
    }

    /// **What a room is named by is its first line this build can read**
    /// (#1043 review, M8), as `Store::conversations` has always named it.
    #[test]
    fn a_room_is_named_by_its_first_readable_line() {
        let bytes = [
            "{\"seq\":1,\"at\":1,\"conv\":\"newer\",\"actor\":{\"origin\":\"harness\"},\"cause\":null,\"kind\":\"from_a_newer_build\"}\n",
            "{\"seq\":2,\"at\":2,\"conv\":\"room-1\",\"actor\":{\"origin\":\"harness\"},\"cause\":null,\"kind\":\"decision\",\"what\":\"w\",\"reason\":\"r\"}\n",
        ]
        .concat();
        let (_root, db) = home_with("tl-named", "room-1", bytes.as_bytes());
        up(&db, "room-1").unwrap();
        assert_eq!(room(&db, "room-1").0, Some("room-1".into()));
    }

    /// **Nothing new, nothing written** (#1043 review, M2): a line still being
    /// written leaves the room's row as it was, so a read that finds it does
    /// not write the WAL every time.
    #[test]
    fn a_catch_up_that_reads_nothing_writes_nothing() {
        let (root, db) = home_with("tl-nothing", "room-1", GOLDEN.as_bytes());
        up(&db, "room-1").unwrap();
        append_raw(&root, "room-1", br#"{"seq":21,"at":1759400020"#);
        let changed = db
            .with_write(|tx| {
                let before = tx.total_changes();
                catch_up(tx, db.root(), "room-1")?;
                Ok(tx.total_changes() - before)
            })
            .unwrap();
        assert_eq!(changed, 0);
    }

    /// **How many lines a catch-up read**, for the boot's log line (spec §2).
    #[test]
    fn a_catch_up_says_how_many_lines_it_read() {
        let (_root, db) = home_with("tl-count", "room-1", GOLDEN.as_bytes());
        let c = db
            .with_write(|tx| catch_up(tx, db.root(), "room-1"))
            .unwrap();
        assert_eq!(c, Caught { tip: 20, lines: 20 });
        let again = db
            .with_write(|tx| catch_up(tx, db.root(), "room-1"))
            .unwrap();
        assert_eq!(again, Caught { tip: 20, lines: 0 });
    }

    /// **A line's `convo` is empty exactly when its `actor_origin` is**
    /// (#1043 PR 4): both are filled when this build reads the line and
    /// neither when it can't, so `convo IS NULL` finds the rows it couldn't
    /// read through `events_convo`, as a sparse read does.
    #[test]
    fn convo_and_origin_are_empty_together() {
        let lines = crate::test_support::synthetic_timeline(
            "both",
            600,
            3,
            crate::test_support::Mix {
                unknown_every: 7,
                ..Default::default()
            },
        );
        let mut unread = 0;
        for l in &lines {
            let c = Columns::of(l.to_string().as_bytes()).unwrap();
            assert_eq!(c.convo.is_none(), c.actor_origin.is_none(), "{l}");
            unread += usize::from(c.convo.is_none());
        }
        assert!(
            unread > 50,
            "the lines include ones no build knows: {unread}"
        );
    }
}
