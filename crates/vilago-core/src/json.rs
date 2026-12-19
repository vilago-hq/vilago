//! One whole-file JSON store, read and replaced **without another writer able
//! to get in between**.
//!
//! Five files in the harness held a value that was read, changed in memory and
//! written back whole: `passes.json`, `rings.json`, `cards.json`, and the two
//! cursors. That is safe while one task does it at a time, and every one of
//! them was written when one task did.
//!
//! Walks now run concurrently — one per room, and offers within a walk — so
//! two of them read the same file, each changes its own part, and whichever
//! writes second writes a value that never had the first one's change in it.
//! MEASURED once, with an earlier form of the test at the foot of this file
//! that ran 8 threads × 50 increments of one counter through the old
//! read/change/write: between 2 and 25 of the 400 applied over five runs.
//! Eight threads with no work between writes is far more contended than the
//! harness ever is — the measurement says the loss is real, not that it
//! happens at that rate. The test now forces the interleaving instead, so it
//! shows the loss every time rather than measuring a rate.
//!
//! [`Store::update`] does the read, the change and the write while holding an
//! exclusive lock, so the value a closure is handed is the one on disk at that
//! moment and nothing can replace it before the closure's result is written.
//!
//! This is the same fix [`crate::jsonl`] made for append-only files, and for
//! the same reason — it is separate because the shapes are different, not
//! because the hazard is.

use anyhow::{Context as _, Result};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::path::PathBuf;

/// A file holding one JSON value.
pub struct Store<T> {
    path: PathBuf,
    /// Whether a person is expected to open this file.
    ///
    /// Pretty-printing is worth it for the small stores somebody reads while
    /// debugging -- the ring, the owed marks, the card index. It is not worth
    /// it for a machine-only store rewritten on every message: indentation and
    /// a line per entry roughly double what has to be serialised, written and
    /// fsynced each time.
    pretty: bool,
    /// The file's mode when written: `None` for the umask's, `Some(0o600)`
    /// for a store only the harness reads ([`Store::private`]).
    mode: Option<u32>,
    _t: std::marker::PhantomData<fn() -> T>,
}

impl<T: Serialize + DeserializeOwned + Default> Store<T> {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            pretty: true,
            mode: None,
            _t: std::marker::PhantomData,
        }
    }

    /// **For a store only the harness reads** (#1023): written 0600, as a
    /// secret is.
    pub fn private(mut self) -> Self {
        self.mode = Some(0o600);
        self
    }

    /// For a store no person opens, rewritten often enough that its size is a
    /// cost rather than a convenience.
    pub fn compact(mut self) -> Self {
        self.pretty = false;
        self
    }

    /// The current value, or the default if the file is missing or unreadable.
    ///
    /// Takes no lock, and does not need one: [`Store::update`] puts the new
    /// value in place with `rename`, so a reader gets either the whole previous
    /// content or the whole new content. There is no moment at which the file
    /// is half-written.
    ///
    /// **A parse failure reads as "no value".** A harness that refused to start
    /// because a pass mark was unreadable would be worse than one that forgets
    /// the mark. The bytes are not lost, though: the next [`Store::update`]
    /// moves them aside before it writes (#676), because some of these stores
    /// hold what nothing rebuilds -- a person's card choices, the CLI session
    /// for every agent.
    pub fn load(&self) -> T {
        std::fs::read(&self.path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// **[`Store::update`], refused when the file is there and doesn't parse**
    /// (#971 dedicated envoys; deploy's review of #1160): for a store whose
    /// emptiness would mean something -- an envoy with no group -- so bytes
    /// that don't parse are left as they are, and nothing is written, until
    /// they do. Checked under the same lock as the write.
    pub fn update_if_parses<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&mut T) -> R,
    {
        let lock = crate::atomic::Locked::take(&self.path)?;
        // **Only a missing file is an empty store** (deploy's second pass on
        // #1160): one that can't be read is left as it is, as one that
        // doesn't parse is.
        let on_disk = match std::fs::read(&self.path) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "{} can't be read, so it is left as it is",
                        self.path.display()
                    )
                })
            }
        };
        let mut v: T = match &on_disk {
            Some(b) => serde_json::from_slice(b).with_context(|| {
                format!(
                    "{} doesn't parse, so it is left as it is",
                    self.path.display()
                )
            })?,
            None => T::default(),
        };
        let out = f(&mut v);
        let bytes = if self.pretty {
            serde_json::to_vec_pretty(&v)
        } else {
            serde_json::to_vec(&v)
        }
        .context("serialise the store")?;
        if on_disk.as_deref() != Some(&bytes[..]) {
            lock.replace(&bytes, self.mode)?;
        }
        Ok(out)
    }

    /// Read the value, let `f` change it, and write it back — with no other
    /// `update` on the same file able to run in between.
    ///
    /// Whatever `f` returns is returned here, so a caller that needs to know
    /// what it took out (the marks it claimed, the wakes it is now responsible
    /// for) gets that from inside the lock rather than by reading again after.
    ///
    /// **Nothing is written when the result is what the file already holds**
    /// (#363). The bytes read are kept and compared with the bytes that would
    /// be written, so the check costs a comparison and not a second
    /// serialisation -- and a write is a synced temporary and a rename. It was
    /// always written: `seen.json` once per copy of every message on every
    /// account, most of them claims that changed nothing, and `passes.json`
    /// every 30 s while idle. A file that is missing or does not parse is
    /// still written, as before: its bytes are not what would be written.
    pub fn update<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&mut T) -> R,
    {
        // **One lock across the read, the change and the write.** Taking it for
        // the write alone would let another writer's change land between this
        // read and this replace, and be lost. The write -- and the sweep of
        // temps a killed writer left, which is only safe under this lock -- is
        // `Locked::replace`, which cannot be called without it (#270).
        let lock = crate::atomic::Locked::take(&self.path)?;
        let on_disk = std::fs::read(&self.path).ok();
        let parsed: Option<T> = on_disk
            .as_deref()
            .and_then(|b| serde_json::from_slice(b).ok());
        // **Bytes that do not parse are moved aside, not written over** (#676).
        // This used to carry on from the default and replace the file with it,
        // so a rollback, a field whose type changed, or a hand edit lost the
        // whole store with nothing said. Renamed under the lock, so no other
        // writer is between the read and the rename; then the default is
        // written as before.
        if let (Some(_), None) = (&on_disk, &parsed) {
            let aside = lock.keep_aside()?;
            eprintln!(
                "vilago: {} did not parse; it is kept as {}, and the store starts empty",
                self.path.display(),
                aside.display()
            );
        }
        let mut v: T = parsed.unwrap_or_default();
        let out = f(&mut v);
        let bytes = if self.pretty {
            serde_json::to_vec_pretty(&v)
        } else {
            serde_json::to_vec(&v)
        }
        .context("serialise the store")?;
        if on_disk.as_deref() != Some(&bytes[..]) {
            lock.replace(&bytes, self.mode)?;
        }
        Ok(out)
    }
}

/// **A JSON `null` is not an absent field**: for
/// `#[serde(default, deserialize_with = "vilago_core::json::null_is_absent")]`.
///
/// `#[serde(default)]` fills a MISSING key. A key that is present and `null`
/// still has to deserialise, and `null` is not a `String` -- so the whole
/// struct fails, and whatever holds it fails with it. In the reviewer that
/// dropped a review's comments silently; in `models::Catalog` it would fail
/// all of models.dev for one model's `"cost": null` (deploy's review of #629).
///
/// This shape has bitten this codebase four times; see `imagegen.rs`, where a
/// null `content` discarded a paid generation. Apply it to every non-`Option`
/// field read from someone else's JSON, not only to the one that was caught.
pub fn null_is_absent<'de, D, T>(d: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de> + Default,
{
    Ok(<Option<T> as serde::Deserialize>::deserialize(d)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        crate::test_support::scratch("vilagojson")
    }

    /// On a real directory: the stranded temp goes, everything else stays,
    /// and the write it rode along with still lands.
    #[test]
    fn an_update_clears_a_temp_stranded_by_a_killed_writer() {
        let d = tmp();
        let path = d.join("sessions.json");
        std::fs::write(&path, "[\"before\"]").unwrap();
        // What the live box had: complete, parseable, from a long-dead pid.
        let stranded = d.join(".sessions.json.2301543.tmp");
        std::fs::write(&stranded, "[\"half-finished\"]").unwrap();
        let untouched = [
            ".other.json.2301543.tmp",
            ".sessions.json.notes",
            "sessions.json.lock",
            ".sessions.json.12a.tmp",
        ];
        for f in untouched {
            std::fs::write(d.join(f), "x").unwrap();
        }

        let s: Store<Vec<String>> = Store::new(path.clone());
        s.update(|v| v.push("after".into())).unwrap();

        assert!(!stranded.exists(), "the stranded temp survived the update");
        for f in untouched {
            assert!(
                d.join(f).exists(),
                "the sweep removed {f}, which is not its to remove"
            );
        }
        assert_eq!(s.load(), vec!["before".to_string(), "after".into()]);
    }

    /// **Nor writes over a file it can't read** (deploy's second pass on
    /// #1160): only a missing file is an empty store. Run as the user, as
    /// the tests are; root reads anything, and finds nothing to test.
    #[cfg(unix)]
    #[test]
    fn update_if_parses_refuses_a_file_it_cant_read() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::test_support::scratch("json-cant-read");
        let path = dir.join("s.json");
        std::fs::write(&path, b"{\"a\":1}").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            return;
        }
        let s: Store<std::collections::BTreeMap<String, u32>> = Store::new(path.clone());
        let r = s.update_if_parses(|m| {
            m.insert("b".into(), 2);
        });
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(r.is_err(), "written over a file it couldn't read");
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"a\":1}");
    }

    /// **`update_if_parses` leaves a file that doesn't parse as it is** (#971
    /// dedicated envoys; deploy's review of #1160): refused, nothing written
    /// and nothing set aside; a missing file is written as `update` writes it.
    #[test]
    fn update_if_parses_leaves_a_file_that_doesnt_parse() {
        let dir = crate::test_support::scratch("json-if-parses");
        let path = dir.join("s.json");
        std::fs::write(&path, b"{not json").unwrap();
        let s: Store<std::collections::BTreeMap<String, u32>> = Store::new(path.clone());
        let r = s.update_if_parses(|m| {
            m.insert("a".into(), 1);
        });
        assert!(r.is_err(), "written over a file that doesn't parse");
        assert_eq!(std::fs::read(&path).unwrap(), b"{not json");
        let aside = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains("unreadable"));
        assert!(!aside, "set aside");
        let fresh: Store<std::collections::BTreeMap<String, u32>> =
            Store::new(dir.join("new.json"));
        fresh
            .update_if_parses(|m| {
                m.insert("a".into(), 1);
            })
            .unwrap();
        assert_eq!(fresh.load().get("a"), Some(&1));
    }

    /// **`update` holds ONE lock across the read, the change and the write,
    /// and writes only through it.**
    ///
    /// This replaces a test `deploy` asked for on #271, which pinned that a
    /// private `replace` had `update` as its one caller -- the only thing then
    /// keeping temps behind the lock. That is now the type's job:
    /// `atomic::Locked::replace` needs a `Locked`, and there is no other way to
    /// get one. What the type cannot see is whether `update` takes the lock
    /// BEFORE it reads, and whether this file still writes anything by hand --
    /// so those are what is checked here, on the production half only, since
    /// this test's own text contains the strings it looks for.
    #[test]
    fn update_holds_one_lock_across_the_read_and_writes_only_through_it() {
        let src = include_str!("json.rs");
        let (prod, _) = src
            .split_once("#[cfg(test)]")
            .expect("json.rs has no tests");
        let body = prod
            .split_once("    pub fn update<F, R>(&self, f: F) -> Result<R>")
            .expect("update moved or was renamed; this test is now blind")
            .1;
        let lock = body
            .find("atomic::Locked::take(&self.path)")
            .expect("update does not lock");
        // The read is of the bytes, kept to compare with what would be written
        // (#363), rather than `self.load()`.
        let read = body
            .find("std::fs::read(&self.path)")
            .expect("update does not read");
        let write = body
            .find("lock.replace(")
            .expect("update does not write through the lock");
        assert!(
            lock < read,
            "the lock is taken after the read: a change can land between"
        );
        assert!(read < write);
        for by_hand in ["rename(", "File::create(", ".tmp"] {
            assert!(
                !prod.contains(by_hand),
                "json.rs writes a file by hand (`{by_hand}`), outside the lock that makes \
                 the sweep safe"
            );
        }
    }

    /// **An update that changes nothing writes nothing** (#363): the file is
    /// not replaced, which a write -- a temporary renamed over it -- would do.
    /// A change is written.
    #[test]
    fn an_update_that_changes_nothing_leaves_the_file_alone() {
        use std::os::unix::fs::MetadataExt;
        let d = tmp();
        let s: Store<u64> = Store::new(d.join("n.json"));
        s.update(|n| *n = 5).unwrap();
        let ino = || std::fs::metadata(d.join("n.json")).unwrap().ino();
        let first = ino();
        s.update(|n| *n = 5).unwrap();
        assert_eq!(ino(), first, "unchanged, so not rewritten");
        s.update(|n| *n = 6).unwrap();
        assert_ne!(ino(), first, "changed, so written");
        assert_eq!(s.load(), 6);
    }

    /// **A store that does not parse is kept aside, not written over**
    /// (#676). The update goes on from the default, as before, so a store
    /// this build cannot read does not stop the harness; what the file held
    /// is kept beside it, once, for a person to look at.
    #[test]
    fn an_unreadable_store_is_kept_aside_and_not_written_over() {
        let d = tmp();
        let s: Store<u64> = Store::new(d.join("n.json"));
        std::fs::write(d.join("n.json"), "not json").unwrap();
        s.update(|_| ()).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("n.json")).unwrap(), "0");
        let kept: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("n.json.unreadable-")
            })
            .collect();
        assert_eq!(kept.len(), 1, "the unreadable bytes are kept once");
        assert_eq!(std::fs::read_to_string(kept[0].path()).unwrap(), "not json");
    }

    #[test]
    fn a_name_with_no_extension_still_gets_a_sensible_lock() {
        let d = tmp();
        let s: Store<u64> = Store::new(d.join("wake-cursor"));
        s.update(|n| *n = 1).unwrap();
        assert!(d.join(".wake-cursor.vilago-lock").exists());
    }

    #[test]
    fn a_missing_file_reads_as_the_default() {
        let s: Store<u64> = Store::new(tmp().join("n.json"));
        assert_eq!(s.load(), 0);
    }

    #[test]
    fn unparseable_content_reads_as_the_default() {
        let p = tmp().join("n.json");
        std::fs::write(&p, b"not json").unwrap();
        let s: Store<u64> = Store::new(p);
        assert_eq!(s.load(), 0);
    }

    #[test]
    fn update_returns_what_the_closure_returned() {
        let s: Store<Vec<String>> = Store::new(tmp().join("v.json"));
        let taken = s
            .update(|v| {
                v.push("a".into());
                v.push("b".into());
                std::mem::take(v)
            })
            .unwrap();
        assert_eq!(taken, vec!["a".to_string(), "b".into()]);
        // The closure emptied it, so that is what is on disk.
        assert!(s.load().is_empty());
    }

    /// The whole point. This fails on the read/change/write it replaces.
    #[test]
    fn concurrent_increments_are_all_applied() {
        let path = tmp().join("counter.json");
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let path = path.clone();
                scope.spawn(move || {
                    let s: Store<u64> = Store::new(path);
                    for _ in 0..50 {
                        s.update(|n| *n += 1).unwrap();
                    }
                });
            }
        });
        let s: Store<u64> = Store::new(path);
        assert_eq!(s.load(), 400);
    }

    /// A cursor was a bare decimal number in a file before this module existed.
    /// `serde_json` writes and reads a `u64` as exactly those bytes, so the
    /// files already on disk keep working and so does going back.
    #[test]
    fn a_number_is_on_disk_as_plain_digits() {
        let p = tmp().join("cursor");
        std::fs::write(&p, "97").unwrap();
        let s: Store<u64> = Store::new(p.clone());
        assert_eq!(s.load(), 97);
        s.update(|n| *n = 98).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "98");
    }

    /// The lock must not be mistaken for the store, and the temporary file must
    /// not be left behind: `load` would read either as the value.
    #[test]
    fn the_lock_is_a_separate_file_and_nothing_else_is_left() {
        let d = tmp();
        let p = d.join("s.json");
        let s: Store<u64> = Store::new(p.clone());
        s.update(|n| *n = 5).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "5");
        let mut left: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            vec![".s.json.vilago-lock".to_string(), "s.json".into()]
        );
    }

    /// **A rename that fails must not leave the temp file behind.**
    ///
    /// The cleanup in `replace` guarded `write_all` and `sync_all` only, so
    /// everything after them -- the rename -- could fail with the temp already
    /// written and synced, and nothing removed it.
    ///
    /// The store path is a DIRECTORY here, so the write and the sync both
    /// succeed and `rename` is what fails. That is the only ordering that
    /// reaches the cleanup: a failure earlier means no temp was ever created,
    /// which is why the test above cannot catch this.
    #[test]
    fn a_failed_rename_leaves_nothing_behind() {
        let d = tmp();
        let p = d.join("s.json");
        std::fs::create_dir(&p).unwrap();
        let s: Store<u64> = Store::new(p.clone());
        let err = s.update(|n| *n = 5).unwrap_err();
        assert!(
            format!("{err:#}").contains("s.json"),
            "the error names the store: {err:#}"
        );
        let left: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "a temp file was left behind: {left:?}");
    }
}

#[cfg(test)]
mod what_it_replaces {
    use super::*;
    use std::path::Path;

    fn tmp() -> PathBuf {
        crate::test_support::scratch("vilagoold")
    }

    /// The read/change/write this module replaces, in its two halves: read
    /// the whole file, and write the whole file back with one added. Exactly
    /// what `load_passes` / `save_passes` and the three others did. Split, so
    /// the test can hold the two halves apart.
    fn old_read(path: &Path) -> u64 {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    fn old_write(path: &Path, n: u64) {
        let _ = std::fs::write(path, serde_json::to_vec_pretty(&(n + 1)).unwrap());
    }

    /// Not a test of this module — a test of the bug it fixes, which the
    /// module doc's measurement measured once with an earlier form of this
    /// test. The interleaving is forced, not likely: two threads read the
    /// counter, meet at a barrier, then each writes what it read plus one.
    /// Both read 0 and both write 1, so **one increment of the two is lost
    /// every time** — the scheduler could otherwise run them one after
    /// another and lose nothing, as it did once, under load, in #1722's
    /// first gate.
    #[test]
    fn the_old_read_change_write_loses_increments() {
        let path = tmp().join("counter.json");
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                let path = path.clone();
                let barrier = &barrier;
                scope.spawn(move || {
                    // Read first, then meet: both hold the same value.
                    let n = old_read(&path);
                    barrier.wait();
                    old_write(&path, n);
                });
            }
        });
        let got: u64 = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        // Two increments were asked for; one is lost.
        assert_eq!(got, 1, "two threads raced; one of the two should be lost");
    }
}
