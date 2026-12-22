//! One append-only JSONL store, shared by the timeline and the task store.
//!
//! Both hold an ordered, append-only record with a monotonic sequence number,
//! and both had **the same three defects** written independently:
//!
//! - the next seq derived by reading the whole file, making N writes O(N²);
//! - the seq assigned outside any lock, so two writers hand out the same one;
//! - `writeln!`, which issues a syscall per fragment, so two writers can split
//!   each other's lines into halves the reader then discards.
//!
//! They are fixed once, here, rather than twice — the second copy is how the
//! first fix rots. MEASURED before this existed, on the timeline: three appends
//! produced two distinct seqs, and 8 threads × 25 appends wrote 197 lines.

use anyhow::{bail, Context, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A record that carries its own sequence number.
pub trait Seq {
    fn seq(&self) -> u64;
}

/// The store's file, open for append, with its advisory exclusive lock held.
///
/// `flock` is per *open file description*, and every append opens the file
/// afresh, so this excludes other threads and other processes alike — which
/// matters because `vilago retract` appends to a timeline from its own process.
/// (`vilago say` writes none: it sends through Delta Chat, and the harness
/// records the message when it arrives.)
///
/// **Unlocks, then closes**: `drop` runs before the `File` field is dropped,
/// so the unlock can never reach a descriptor number already reused.
struct LockedFile {
    file: File,
}

impl Drop for LockedFile {
    fn drop(&mut self) {
        unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Open `path` for append and take its lock -- **on the file the path names
/// once the lock is held** (#317).
///
/// [`Appender::rewrite`] replaces the file by rename while holding its lock.
/// An append that opened the path before that rename waits on the OLD file's
/// lock, and when it gets it the path names a new file: writing to its own
/// descriptor would write into the unlinked one, and the line would be lost --
/// reproduced by `an_append_waiting_while_the_file_is_replaced_is_not_lost`.
/// So after locking, the open file is compared with what the path names now,
/// and on a difference it starts again.
fn open_locked(path: &Path) -> Result<LockedFile> {
    use std::os::unix::fs::MetadataExt;
    loop {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(path)
            .with_context(|| format!("open {}", path.display()))?;
        // Blocking: an append that gave up would have to either lose the entry
        // or write it unordered, and both are worse than waiting.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error()).context("lock the store for append");
        }
        let locked = LockedFile { file };
        let held = locked.file.metadata()?;
        match std::fs::metadata(path) {
            Ok(now) if now.ino() == held.ino() && now.dev() == held.dev() => return Ok(locked),
            // Replaced (or removed) while this waited: unlock and go again.
            _ => continue,
        }
    }
}

pub struct Appender<T> {
    path: PathBuf,
    /// Last assigned seq **and the file length it was observed at**. A length
    /// that moved means somebody else appended and the cached tip is a lie.
    tip: Mutex<Option<(u64, u64)>>,
    _t: std::marker::PhantomData<fn() -> T>,
}

/// **Every file [`Appender::append_durable`] synced, for tests.** A test
/// cannot see whether a line reached the disk, so this records that the sync
/// was asked for, keyed by path so tests running at once do not see each
/// other's.
///
/// **Not on the install** (#1700): an appender has its file's path and no
/// home, and this module's own test appends in a bare folder.
#[cfg(test)]
pub(crate) static SYNCED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

impl<T: Serialize + DeserializeOwned + Seq> Appender<T> {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            tip: Mutex::new(None),
            _t: std::marker::PhantomData,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// **Assigning the seq and writing the line are one critical section.**
    ///
    /// `build` is handed the sequence number and returns the record, so a
    /// caller cannot assign one itself and cannot observe the number before it
    /// is committed.
    ///
    /// The line is written as one buffer including its newline. That part is
    /// defence in depth and nothing tests it: MEASURED, reverting it to
    /// `writeln!` while the lock stands leaves every test green. It is kept
    /// because it costs nothing and bounds the damage if a future writer ever
    /// reaches the file without the lock.
    pub fn append<F>(&self, build: F) -> Result<T>
    where
        F: FnOnce(u64) -> T,
    {
        self.append_then(build, false)
    }

    /// **As [`append`](Self::append), and the line is on disk when this
    /// returns** (#676): `sync_data` after the write, under the same lock.
    /// For a record a crash must not lose while something written before it
    /// survives -- see `Timeline::append`. It costs a disk flush, so it is
    /// asked for by the record, not done for every line.
    pub fn append_durable<F>(&self, build: F) -> Result<T>
    where
        F: FnOnce(u64) -> T,
    {
        self.append_then(build, true)
    }

    /// **What was appended is on disk when this returns** (#676), for a
    /// writer that appended under a lock of its own and syncs once it has let
    /// that go: `Timeline::append` holds the store's write lock while it
    /// appends, and a sync inside it held up every room's writes (#1043).
    pub fn sync_data(&self) -> Result<()> {
        File::open(&self.path)
            .and_then(|f| f.sync_data())
            .with_context(|| format!("sync {}", self.path.display()))?;
        #[cfg(test)]
        SYNCED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(self.path.clone());
        Ok(())
    }

    fn append_then<F>(&self, build: F, durable: bool) -> Result<T>
    where
        F: FnOnce(u64) -> T,
    {
        let mut locked = open_locked(&self.path)?;
        let f = &mut locked.file;

        // Lock ordering is always flock -> mutex, never the reverse.
        let mut cached = self.tip.lock().unwrap_or_else(|e| e.into_inner());
        let len = f.metadata()?.len();
        let prev = match *cached {
            Some((seq, seen_len)) if seen_len == len => seq,
            _ => last_seq::<T>(f, len, &self.path)?,
        };
        let rec = build(prev + 1);
        let line = line_after(f, len, &rec)?;
        f.write_all(&line)?;
        f.flush()?;
        if durable {
            f.sync_data()?;
            #[cfg(test)]
            SYNCED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(self.path.clone());
        }
        *cached = Some((rec.seq(), f.metadata()?.len()));
        Ok(rec)
    }

    /// **Read, decide and append under one lock.**
    ///
    /// [`append`](Self::append)'s builder cannot fail and cannot see the file,
    /// which is right for a write with no precondition. A caller whose decision
    /// depends on what is already in the store — *has this proposal been
    /// answered?* — must not read outside the lock and append inside it: two
    /// callers can both pass the check and both append. The shape this exists
    /// for is two deliveries of one yes provisioning two accounts.
    ///
    /// `decide` is handed every record this build can read and the sequence
    /// number the new record will carry; it returns the record to append or an
    /// error, and **nothing is written when it errors**.
    pub fn update<F>(&self, decide: F) -> Result<T>
    where
        F: FnOnce(&[T], u64) -> Result<T>,
    {
        let mut locked = open_locked(&self.path)?;
        let f = &mut locked.file;

        // Lock ordering is always flock -> mutex, never the reverse.
        let mut cached = self.tip.lock().unwrap_or_else(|e| e.into_inner());
        let len = f.metadata()?.len();
        let prev = match *cached {
            Some((seq, seen_len)) if seen_len == len => seq,
            _ => last_seq::<T>(f, len, &self.path)?,
        };
        let all: Vec<T> = read_file(&self.path)?;
        let rec = decide(&all, prev + 1)?;
        let line = line_after(f, len, &rec)?;
        f.write_all(&line)?;
        f.flush()?;
        *cached = Some((rec.seq(), f.metadata()?.len()));
        Ok(rec)
    }

    /// **[`update`](Self::update), for several records at once** (#1296,
    /// step 5): `decide` is handed every record and the first sequence number,
    /// and returns the records to append, numbered from it in order. They are
    /// written as one buffer, so a reader sees all of them or none: a stop and
    /// the row that replaces it are one move. **Nothing is written when it
    /// errors**, returns nothing, or numbers them otherwise.
    ///
    /// **Not synced**, as [`update`](Self::update) isn't (deploy's review of
    /// #1324, N5): a crash mid-write can leave the first records whole and a
    /// later one torn, which readers skip. For a stop, that is the
    /// replacement, written first, without the stop that names it.
    pub fn update_many<F>(&self, decide: F) -> Result<Vec<T>>
    where
        F: FnOnce(&[T], u64) -> Result<Vec<T>>,
    {
        let mut locked = open_locked(&self.path)?;
        let f = &mut locked.file;

        // Lock ordering is always flock -> mutex, never the reverse.
        let mut cached = self.tip.lock().unwrap_or_else(|e| e.into_inner());
        let len = f.metadata()?.len();
        let prev = match *cached {
            Some((seq, seen_len)) if seen_len == len => seq,
            _ => last_seq::<T>(f, len, &self.path)?,
        };
        let all: Vec<T> = read_file(&self.path)?;
        let recs = decide(&all, prev + 1)?;
        anyhow::ensure!(!recs.is_empty(), "nothing to write");
        for (i, r) in recs.iter().enumerate() {
            anyhow::ensure!(
                r.seq() == prev + 1 + i as u64,
                "record {i} is numbered {} where {} comes next",
                r.seq(),
                prev + 1 + i as u64
            );
        }
        let mut bytes = line_after(f, len, &recs[0])?;
        for r in &recs[1..] {
            serde_json::to_writer(&mut bytes, r)?;
            bytes.push(b'\n');
        }
        f.write_all(&bytes)?;
        f.flush()?;
        *cached = Some((prev + recs.len() as u64, f.metadata()?.len()));
        Ok(recs)
    }

    /// **Replace every record, under the append lock** (#317).
    ///
    /// For the one change an append cannot express: taking text back out of
    /// the file. `change` is handed every record and the sequence number a new
    /// one would carry, and returns the records to write and a value for the
    /// caller; **nothing is written when it errors**.
    ///
    /// The new file is written beside the old and renamed over it
    /// ([`crate::atomic::replace_holding`]) while this holds the old file's
    /// lock. An append already waiting on that lock finds, once it has it,
    /// that the path names a different file, and appends there instead
    /// ([`open_locked`]). A reader without the lock sees the old file or the
    /// new one, never part of either.
    pub fn rewrite<F, R>(&self, change: F) -> Result<R>
    where
        F: FnOnce(Vec<T>, u64) -> Result<(Vec<T>, R)>,
    {
        let mut locked = open_locked(&self.path)?;
        let f = &mut locked.file;

        // Lock ordering is always flock -> mutex, never the reverse.
        let mut cached = self.tip.lock().unwrap_or_else(|e| e.into_inner());
        let len = f.metadata()?.len();
        let prev = match *cached {
            Some((seq, seen_len)) if seen_len == len => seq,
            _ => last_seq::<T>(f, len, &self.path)?,
        };
        let all: Vec<T> = read_file(&self.path)?;
        let (records, out) = change(all, prev + 1)?;
        let mut bytes = Vec::new();
        for r in &records {
            bytes.extend(serde_json::to_vec(r)?);
            bytes.push(b'\n');
        }
        crate::atomic::replace_holding(&self.path, &bytes)?;
        // The length moved; the next append re-reads the tip from the file.
        *cached = None;
        Ok(out)
    }

    /// **This store moved to `to` when it holds lines and this build can read
    /// none of them** ([`read_file`]'s error; #971 F-f). Under its lock, so a
    /// line another writer is half way through isn't taken for one that can't
    /// be read. `true` when it was moved; one that reads stays as it is. One
    /// that can't be opened or read is an error, and nothing moves.
    pub fn set_aside_unreadable(&self, to: &Path) -> Result<bool> {
        let _locked = open_locked(&self.path)?;
        // **Only for lines it can read none of** ([`ReadsNone`]; #1234's
        // review): a failed read moves nothing.
        match read_file::<T>(&self.path) {
            Ok(_) => return Ok(false),
            Err(e) if e.downcast_ref::<ReadsNone>().is_some() => {}
            Err(e) => return Err(e),
        }
        crate::atomic::move_aside(&self.path, to)?;
        *self.tip.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(true)
    }

    /// The highest sequence number written, or 0.
    pub fn tip(&self) -> Result<u64> {
        let mut cached = self.tip.lock().unwrap_or_else(|e| e.into_inner());
        let len = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        if let Some((seq, seen_len)) = *cached {
            if seen_len == len {
                return Ok(seq);
            }
        }
        let mut f = match File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                *cached = Some((0, 0));
                return Ok(0);
            }
            Err(e) => return Err(e).with_context(|| format!("open {}", self.path.display())),
        };
        let t = last_seq::<T>(&mut f, len, &self.path)?;
        *cached = Some((t, len));
        Ok(t)
    }

    pub fn read_all(&self) -> Result<Vec<T>> {
        read_file(&self.path)
    }
}

/// **`rec` as the line to append to a file `len` bytes long**: with a newline
/// in front when the file's last byte is not one (#676).
///
/// A write cut short -- a full disk, a killed process -- leaves a last line
/// with no newline. Appended straight after, the next record joined it, and
/// the two read as one line that parses as neither: a record whose writer
/// was told it was written, skipped. Ended first, only the torn line is lost.
pub fn line_after<T: Serialize>(f: &mut File, len: u64, rec: &T) -> Result<Vec<u8>> {
    let mut line = Vec::new();
    if len > 0 {
        let mut last = [0u8; 1];
        f.seek(SeekFrom::Start(len - 1))?;
        f.read_exact(&mut last)?;
        if last[0] != b'\n' {
            line.push(b'\n');
        }
    }
    serde_json::to_writer(&mut line, rec)?;
    line.push(b'\n');
    Ok(line)
}

/// The lines of a file, as bytes.
///
/// **Bytes, not `String`s** (#676): `BufRead::lines` fails the whole read on
/// one line that is not UTF-8, so a write torn inside a multi-byte character
/// made every later read of the store fail. Such a line is now one that does
/// not parse, and is skipped like any other.
fn byte_lines(path: &Path) -> Result<impl Iterator<Item = std::io::Result<Vec<u8>>>> {
    use std::io::BufRead;
    let f = File::open(path).with_context(|| format!("open {}", path.display()))?;
    Ok(std::io::BufReader::new(f).split(b'\n'))
}

/// **The first entry of a file that parses**, reading no further than that
/// (#302). What [`read_file`] would put first: a line that does not parse is
/// skipped, and a file with lines of which none parse is the same error.
pub fn read_first<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    if !path.exists() {
        return Ok(None);
    }
    let mut seen = 0usize;
    let mut first_err: Option<String> = None;
    for line in byte_lines(path)? {
        let line = line?;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        seen += 1;
        match serde_json::from_slice::<T>(&line) {
            Ok(v) => return Ok(Some(v)),
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e.to_string());
                }
            }
        }
    }
    if seen > 0 {
        bail!(
            "{} holds {seen} entries and this build can read none of them. That is a \
             format change, not corruption, and carrying on would write over history it \
             cannot see. First error: {}. Move the file aside and restart.",
            path.display(),
            first_err.unwrap_or_default()
        );
    }
    Ok(None)
}

/// **A store with lines, none of which this build can read**:
/// [`read_file`]'s error, typed, so a caller can tell it from a failed read
/// (#1234's review).
#[derive(Debug)]
pub struct ReadsNone {
    pub path: PathBuf,
    pub seen: usize,
    pub first_err: String,
}

impl std::fmt::Display for ReadsNone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} holds {} entries and this build can read none of them. That is a \
             format change, not corruption, and carrying on would write over history it \
             cannot see. First error: {}. Move the file aside and restart.",
            self.path.display(),
            self.seen,
            self.first_err
        )
    }
}

impl std::error::Error for ReadsNone {}

/// Every record in the file, oldest first.
///
/// A line this build cannot parse is **skipped**; a file it can parse *none* of
/// is an **error**. The distinction is the whole point: one bad line among good
/// ones is damage to one entry, but a file that yields nothing is a format
/// change, and returning an empty history there would let the caller append
/// from seq 1 over records it cannot see.
pub fn read_file<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut seen = 0usize;
    let mut first_err: Option<String> = None;
    for line in byte_lines(path)? {
        let line = line?;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        seen += 1;
        match serde_json::from_slice::<T>(&line) {
            Ok(v) => out.push(v),
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e.to_string());
                }
            }
        }
    }
    if seen > 0 && out.is_empty() {
        return Err(anyhow::Error::new(ReadsNone {
            path: path.to_path_buf(),
            seen,
            first_err: first_err.unwrap_or_default(),
        }));
    }
    Ok(out)
}

/// **Records from the end of `path`, newest first, until `stop` says so**
/// (#361).
///
/// `stop` is called with each record read from the end, and the record it
/// returns `true` for is the last one returned. A caller that wants the last
/// few records of a long file reads only those, where `read_file` parses every
/// line from the first.
///
/// The same rules as [`read_file`]: a blank line is skipped, a line that does
/// not parse is skipped, and a file holding lines of which none parses is
/// refused -- which a read that stopped early cannot have been, since it
/// stopped on a record it parsed.
pub fn read_back<T: DeserializeOwned>(
    path: &Path,
    mut stop: impl FnMut(&T) -> bool,
) -> Result<Vec<T>> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("open {}", path.display())),
    };
    const CHUNK: u64 = 64 * 1024;
    let mut pos = f.metadata()?.len();
    let mut out = Vec::new();
    let mut seen = 0usize;
    let mut first_err: Option<String> = None;
    // The start of a line whose beginning is further back than what has
    // been read so far.
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let start = pos.saturating_sub(CHUNK);
        let mut chunk = vec![0u8; (pos - start) as usize];
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(&mut chunk)?;
        chunk.extend_from_slice(&carry);
        let (partial, whole) = if start == 0 {
            (0, &chunk[..])
        } else {
            match chunk.iter().position(|&c| c == b'\n') {
                Some(i) => (i, &chunk[i + 1..]),
                None => {
                    carry = chunk;
                    pos = start;
                    continue;
                }
            }
        };
        for line in whole.split(|&c| c == b'\n').rev() {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            seen += 1;
            match serde_json::from_slice::<T>(line) {
                Ok(v) => {
                    let done = stop(&v);
                    out.push(v);
                    if done {
                        return Ok(out);
                    }
                }
                Err(e) => {
                    first_err.get_or_insert_with(|| e.to_string());
                }
            }
        }
        if start == 0 {
            break;
        }
        carry = chunk[..partial].to_vec();
        pos = start;
    }
    if seen > 0 && out.is_empty() {
        return Err(anyhow::Error::new(ReadsNone {
            path: path.to_path_buf(),
            seen,
            first_err: first_err.unwrap_or_default(),
        }));
    }
    Ok(out)
}

/// The highest `seq` field on any line that is JSON at all, whatever record
/// it is.
fn any_seq(path: &Path) -> Result<Option<u64>> {
    let mut max = None;
    for line in byte_lines(path)? {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&line?) else {
            continue;
        };
        if let Some(s) = v.get("seq").and_then(serde_json::Value::as_u64) {
            max = max.max(Some(s));
        }
    }
    Ok(max)
}

/// The highest sequence number in the file.
///
/// Scans **backwards** for the last line rather than reading the whole file:
/// deriving the tip by a full read is what made writing N entries O(N²).
///
/// If that last line does not parse — a torn write from before the lock
/// existed, or a half-written line from a killed process — it falls back to a
/// full read and takes the **maximum** seq rather than the last one. Taking the
/// last would let one unreadable tail entry hand out a number already in use,
/// which is the defect the lock exists to stop.
fn last_seq<T: DeserializeOwned + Seq>(f: &mut File, len: u64, path: &Path) -> Result<u64> {
    if len == 0 {
        return Ok(0);
    }
    const CHUNK: u64 = 8192;
    let mut buf: Vec<u8> = Vec::new();
    let mut pos = len;
    loop {
        let start = pos.saturating_sub(CHUNK);
        let mut head = vec![0u8; (pos - start) as usize];
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(&mut head)?;
        head.extend_from_slice(&buf);
        buf = head;

        // Ignore trailing newlines: the file ends with one by construction.
        let mut end = buf.len();
        while end > 0 && (buf[end - 1] == b'\n' || buf[end - 1] == b'\r') {
            end -= 1;
        }
        let trimmed = &buf[..end];
        let line = match trimmed.iter().rposition(|&c| c == b'\n') {
            Some(i) => Some(&trimmed[i + 1..]),
            None if start == 0 => Some(trimmed),
            None => None, // need more of the file
        };
        if let Some(line) = line {
            return match serde_json::from_slice::<T>(line) {
                Ok(v) => Ok(v.seq()),
                // A torn tail is tolerable; a file nothing parses is not.
                // read_file refuses that outright, and it must refuse it here
                // too — answering 0 would hand out seq 1 over history this
                // build cannot see, which is the whole hazard.
                //
                // **The highest `seq` on any line, not only the lines this
                // build parses** (#676). A last line of a kind this build does
                // not know -- written by a newer one before a rollback -- has a
                // seq, and skipping it handed that number out again.
                Err(_) => {
                    let typed = read_file::<T>(path)?.iter().map(|v| v.seq()).max();
                    Ok(typed.max(any_seq(path)?).unwrap_or(0))
                }
            };
        }
        if start == 0 {
            return Ok(0);
        }
        pos = start;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Good lines and a torn last one stay where they are** (#1234's
    /// review): the torn line is skipped, and the rest read.
    #[test]
    fn good_lines_and_a_torn_last_one_stay_put() {
        let d = crate::test_support::scratch("jsonl-torn-last");
        let p = d.join("s.jsonl");
        std::fs::write(&p, "{\"seq\":1,\"text\":\"a\"}\n{\"seq\":2,\"te").unwrap();
        let a: Appender<Line> = Appender::new(p.clone());
        assert!(!a.set_aside_unreadable(&d.join("s.aside")).unwrap());
        assert!(p.exists());
    }

    /// **A store this build can read none of is moved aside** (#971 F-f): one
    /// it reads stays, and one that can't be opened is an error and stays
    /// where it is.
    #[test]
    fn a_store_that_reads_as_none_is_set_aside() {
        let d = crate::test_support::scratch("jsonl-set-aside");
        let p = d.join("s.jsonl");
        std::fs::write(&p, "not json\n").unwrap();
        let a: Appender<Line> = Appender::new(p.clone());
        let to = d.join("s.aside");
        assert!(a.set_aside_unreadable(&to).unwrap());
        assert!(!p.exists());
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "not json\n");
        a.append(|seq| Line {
            seq,
            text: "x".into(),
        })
        .unwrap();
        assert!(
            !a.set_aside_unreadable(&d.join("s.again")).unwrap(),
            "it reads"
        );
        assert!(p.exists());
        let dir = d.join("dir.jsonl");
        std::fs::create_dir(&dir).unwrap();
        let b: Appender<Line> = Appender::new(dir.clone());
        assert!(b.set_aside_unreadable(&d.join("dir.aside")).is_err());
        assert!(dir.is_dir());
    }

    /// **`read_first` stops at the first entry that parses** (#302): a bad
    /// line before it is skipped, as `read_file` skips it, and what follows it
    /// is never read. A line that is not UTF-8 is skipped by both (#676).
    #[test]
    fn read_first_returns_the_first_entry_that_parses_and_reads_no_further() {
        let d = crate::test_support::scratch("jsonl-first");
        let p = d.join("f.jsonl");
        let mut bytes = b"not json\n{\"seq\":7,\"text\":\"first\"}\n".to_vec();
        bytes.extend_from_slice(&[0xff, 0xfe, b'\n']);
        std::fs::write(&p, &bytes).unwrap();
        let first: Option<Line> = read_first(&p).unwrap();
        assert_eq!(first.map(|l| l.seq), Some(7));
        assert_eq!(
            read_file::<Line>(&p).unwrap(),
            vec![Line {
                seq: 7,
                text: "first".into()
            }],
            "a line that is not UTF-8 is skipped, not a failed read (#676)"
        );
        assert!(read_first::<Line>(&d.join("absent.jsonl"))
            .unwrap()
            .is_none());
        std::fs::write(&p, "not json\nnor this\n").unwrap();
        assert!(
            read_first::<Line>(&p).is_err(),
            "lines, none readable: read_file's error"
        );
    }
    /// **A torn last line costs only itself** (#676). A write cut short left
    /// a last line with no newline; the next append joined onto it and was
    /// lost although its writer was told it was written. Torn inside a
    /// multi-byte character, every later read of the store failed.
    #[test]
    fn an_append_after_a_torn_line_is_kept() {
        for (what, torn) in [
            ("ascii", b"{\"seq\":2,\"te".to_vec()),
            ("inside a character", vec![b'{', 0xe2, 0x82]),
        ] {
            let d = crate::test_support::scratch("jsonl-torn");
            let p = d.join("t.jsonl");
            let mut bytes = b"{\"seq\":1,\"text\":\"a\"}\n".to_vec();
            bytes.extend_from_slice(&torn);
            std::fs::write(&p, &bytes).unwrap();
            let a: Appender<Line> = Appender::new(p.clone());
            let rec = a
                .append(|seq| Line {
                    seq,
                    text: "after".into(),
                })
                .unwrap();
            assert_eq!(rec.seq, 2, "{what}");
            assert_eq!(
                read_file::<Line>(&p).unwrap(),
                vec![
                    Line {
                        seq: 1,
                        text: "a".into()
                    },
                    Line {
                        seq: 2,
                        text: "after".into()
                    }
                ],
                "{what}: the torn line is skipped and the append is read back"
            );
        }
    }

    /// **The next seq is past every line's seq, not only the lines this build
    /// reads** (#676): a last line of a kind a newer build wrote, read after a
    /// rollback, carries a number, and it was handed out again.
    #[test]
    fn a_line_this_build_cannot_read_still_holds_its_seq() {
        let d = crate::test_support::scratch("jsonl-unknown-kind");
        let p = d.join("u.jsonl");
        std::fs::write(
            &p,
            "{\"seq\":1,\"text\":\"a\"}\n{\"seq\":2,\"kind\":\"from a newer build\"}\n",
        )
        .unwrap();
        let a: Appender<Line> = Appender::new(p.clone());
        let rec = a
            .append(|seq| Line {
                seq,
                text: "b".into(),
            })
            .unwrap();
        assert_eq!(rec.seq, 3);
    }

    use serde::Deserialize;

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct Line {
        seq: u64,
        text: String,
    }

    impl Seq for Line {
        fn seq(&self) -> u64 {
            self.seq
        }
    }

    fn dir(tag: &str) -> PathBuf {
        crate::test_support::scratch(&format!("vilago-jsonl-{tag}"))
    }

    /// How many of this process's descriptors are open on `path` -- the file
    /// the path names now, not one it named before a rename.
    fn fds_on(path: &Path) -> usize {
        let target = path.canonicalize().unwrap();
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| std::fs::read_link(e.path()).is_ok_and(|l| l == target))
            .count()
    }

    /// **`read_back` keeps `read_file`'s rules** (#361): a blank line and a
    /// line that does not parse are skipped; a file whose lines none parse is
    /// refused; a missing file is no records; a line longer than the 64 KiB a
    /// read takes is still one record.
    #[test]
    fn reading_back_skips_what_read_file_skips_and_refuses_what_it_refuses() {
        let d = dir("back");
        let path = d.join("s.jsonl");
        assert!(
            read_back::<Line>(&path, |_| false).unwrap().is_empty(),
            "missing"
        );

        let long = "y".repeat(200_000);
        let body = format!(
            "{{\"seq\":1,\"text\":\"a\"}}\n\n{{\"seq\":2,\"text\":\"{long}\"}}\nnot json\n{{\"seq\":3,\"text\":\"c\"}}\n{{\"seq\":4,\"te"
        );
        std::fs::write(&path, body).unwrap();
        let got: Vec<u64> = read_back::<Line>(&path, |_| false)
            .unwrap()
            .iter()
            .map(|l| l.seq)
            .collect();
        assert_eq!(
            got,
            [3, 2, 1],
            "newest first, the torn and the bad line skipped"
        );
        assert_eq!(
            read_file::<Line>(&path)
                .unwrap()
                .iter()
                .map(|l| l.seq)
                .collect::<Vec<_>>(),
            [1, 2, 3],
            "the same records read_file finds"
        );
        let first_two: Vec<u64> = read_back::<Line>(&path, |l| l.seq == 2)
            .unwrap()
            .iter()
            .map(|l| l.seq)
            .collect();
        assert_eq!(first_two, [3, 2], "and it stops on the record `stop` names");

        std::fs::write(&path, "one\ntwo\n").unwrap();
        assert!(
            read_back::<Line>(&path, |_| false).is_err(),
            "nothing readable is refused"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Wait until another thread has `path` open as well as `held`.
    fn wait_until_open_twice(path: &Path) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while fds_on(path) < 2 {
            assert!(
                std::time::Instant::now() < until,
                "the append never opened the file"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// **An append waiting on the lock while the file is replaced lands in
    /// the new file** (#317).
    ///
    /// Forced, not raced: this test holds the file's lock itself, starts an
    /// append in another thread, waits until that thread has the OLD file open
    /// (it shows in `/proc/self/fd`), replaces the file by rename the way a
    /// rewrite does, and only then lets go. An append that writes to the
    /// descriptor it opened writes into the unlinked file, and the line is
    /// gone.
    #[test]
    fn an_append_waiting_while_the_file_is_replaced_is_not_lost() {
        let d = dir("replaced");
        let path = d.join("s.jsonl");
        let a = Appender::<Line>::new(path.clone());
        a.append(|seq| Line {
            seq,
            text: "first".into(),
        })
        .unwrap();

        let held = open_locked(&path).unwrap();
        let p = path.clone();
        let waiting = std::thread::spawn(move || {
            Appender::<Line>::new(p)
                .append(|seq| Line {
                    seq,
                    text: "second".into(),
                })
                .unwrap()
        });
        wait_until_open_twice(&path);

        let tmp = d.join("s.new");
        std::fs::copy(&path, &tmp).unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        drop(held);
        let second = waiting.join().unwrap();

        let got: Vec<Line> = read_file(&path).unwrap();
        assert!(
            got.contains(&second),
            "the append was written to the replaced file and lost: {got:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A rewrite keeps an append that waited on it, and its own change.**
    /// The real interleaving: `change` runs while `rewrite` holds the lock, and
    /// returns only once another thread's append has the old file open.
    #[test]
    fn a_rewrite_keeps_an_append_that_waited_on_it() {
        let d = dir("rewrite");
        let path = d.join("s.jsonl");
        let a = Appender::<Line>::new(path.clone());
        for text in ["one", "two"] {
            a.append(|seq| Line {
                seq,
                text: text.into(),
            })
            .unwrap();
        }
        let p = path.clone();
        let mut waiting = None;
        let next = a
            .rewrite(|mut all, next| {
                waiting = Some(std::thread::spawn(move || {
                    Appender::<Line>::new(p)
                        .append(|seq| Line {
                            seq,
                            text: "three".into(),
                        })
                        .unwrap()
                }));
                wait_until_open_twice(&path);
                all[0].text.clear();
                Ok((all, next))
            })
            .unwrap();
        let three = waiting.unwrap().join().unwrap();

        let got: Vec<Line> = read_file(&path).unwrap();
        assert_eq!(
            got.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["", "two", "three"],
            "the rewrite's change and the waiting append both landed: {got:?}"
        );
        assert_eq!(next, 3, "rewrite is handed the next seq");
        assert_eq!(three.seq, 3, "and the append after it takes that seq");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **After a rewrite the next append re-reads the tip**, even when the
    /// file came out the same length. The cached tip is keyed on length: a
    /// rewrite that removes exactly as many bytes as its new line adds would
    /// otherwise leave the cached seq one behind, and the next append would
    /// reuse the new line's id.
    #[test]
    fn an_append_after_a_same_length_rewrite_takes_the_next_seq() {
        let d = dir("same-length");
        let path = d.join("s.jsonl");
        let a = Appender::<Line>::new(path.clone());
        // The new line below serialises to 20 bytes with its newline, so a
        // 20-character text removed keeps the file's length.
        let added = serde_json::to_string(&Line {
            seq: 3,
            text: String::new(),
        })
        .unwrap()
        .len()
            + 1;
        a.append(|seq| Line {
            seq,
            text: "x".repeat(added),
        })
        .unwrap();
        a.append(|seq| Line {
            seq,
            text: "b".into(),
        })
        .unwrap();
        let before = std::fs::metadata(&path).unwrap().len();
        a.rewrite(|mut all, next| {
            all[0].text.clear();
            all.push(Line {
                seq: next,
                text: String::new(),
            });
            Ok((all, ()))
        })
        .unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            before,
            "the fixture is the same length, or it tests nothing"
        );
        let after = a
            .append(|seq| Line {
                seq,
                text: "c".into(),
            })
            .unwrap();
        assert_eq!(after.seq, 4, "the append after the rewrite reused an id");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **A durable append is an append, and the plain one is not synced**
    /// (#676): both write the line under the one lock and take the next seq,
    /// so they interleave, and only `append_durable` asks for the sync. That
    /// the sync reaches the disk is the kernel's, and no test here sees it.
    #[test]
    fn a_durable_append_takes_its_turn_in_the_seq_and_is_synced() {
        let d = dir("durable");
        let p = d.join("d.jsonl");
        let synced = || SYNCED.lock().unwrap().iter().filter(|q| **q == p).count();
        let a = Appender::<Line>::new(p.clone());
        let line = |text: &str| {
            let text = text.to_string();
            move |seq| Line { seq, text }
        };
        a.append(line("plain")).unwrap();
        assert_eq!(synced(), 0, "a plain append asked for a sync");
        assert_eq!(a.append_durable(line("durable")).unwrap().seq, 2);
        assert_eq!(synced(), 1, "a durable append did not ask for a sync");
        assert_eq!(a.append(line("after")).unwrap().seq, 3);
        assert_eq!(
            read_file::<Line>(&p)
                .unwrap()
                .iter()
                .map(|l| (l.seq, l.text.as_str()))
                .collect::<Vec<_>>(),
            [(1, "plain"), (2, "durable"), (3, "after")]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// **Several records, as one write** (#1296, step 5): numbered from the
    /// next seq in order, all of them read back, and the next append takes
    /// the seq after the last. Refused, or numbered wrong, nothing is written.
    #[test]
    fn update_many_writes_all_of_them_or_none() {
        let d = dir("many");
        let p = d.join("m.jsonl");
        let a = Appender::<Line>::new(p.clone());
        let line = |seq, text: &str| Line {
            seq,
            text: text.to_string(),
        };
        a.append(|seq| line(seq, "first")).unwrap();
        let wrote = a
            .update_many(|all, seq| {
                assert_eq!(all.len(), 1);
                Ok(vec![line(seq, "made"), line(seq + 1, "stopped")])
            })
            .unwrap();
        assert_eq!(wrote.iter().map(|l| l.seq).collect::<Vec<_>>(), [2, 3]);
        assert!(a.update_many(|_, _| bail!("refused")).is_err());
        assert!(a
            .update_many(|_, seq| Ok(vec![line(seq + 1, "skips one")]))
            .is_err());
        assert!(a.update_many(|_, _| Ok(Vec::new())).is_err());
        assert_eq!(a.append(|seq| line(seq, "after")).unwrap().seq, 4);
        assert_eq!(
            read_file::<Line>(&p)
                .unwrap()
                .iter()
                .map(|l| (l.seq, l.text.as_str()))
                .collect::<Vec<_>>(),
            [(1, "first"), (2, "made"), (3, "stopped"), (4, "after")]
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
