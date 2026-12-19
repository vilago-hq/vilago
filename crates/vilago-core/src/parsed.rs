//! **A file's parse, kept while it is the same file** (#971's before-open
//! list, F-f; deploy's review): `state.json` was read and parsed whole on
//! every tool call (`vilago_tools::live_visitors`) and every send into a group
//! (`floor::registry_of`), though it changes rarely.
//!
//! **Why a kept parse can't miss a change.** Every writer of a file read this
//! way replaces it by rename ([`crate::atomic::replace`]: nothing else in the
//! code renames a file into place, as
//! `atomic::tests::nothing_but_this_file_renames_a_file_into_place` holds),
//! so each version is a new inode. And an entry keeps the file it read open,
//! so that inode can't be freed and handed to a later version while the
//! entry stands: a version not yet read always has another `(device, inode)`,
//! whatever its length and modified time. Those are compared too, for a file
//! written in place, as a test may.

use anyhow::Result;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// How many files one cache keeps: a process reads one install's, a test
/// binary many.
const KEPT: usize = 8;

/// Device, inode, length, and modified time in seconds and nanoseconds.
type Stamp = (u64, u64, u64, i64, i64);

struct Entry<T> {
    path: PathBuf,
    stamp: Stamp,
    /// Held open, so its inode isn't reused while this entry stands.
    _held: File,
    value: Arc<T>,
}

/// The parses of some files, each kept while its file is the one read.
pub struct ByFile<T> {
    entries: Mutex<Vec<Entry<T>>>,
}

impl<T> Default for ByFile<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ByFile<T> {
    pub const fn new() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
        }
    }

    /// **`path` parsed by `parse`, or the parse kept from when it was this
    /// same file**; `None` when there is no file. The bytes and the stamp are
    /// read from one open file, so they are of one version. One that won't
    /// parse is an error, and nothing is kept for it.
    pub fn get(
        &self,
        path: &Path,
        parse: impl FnOnce(&[u8]) -> Result<T>,
    ) -> Result<Option<Arc<T>>> {
        let mut file = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.lock().retain(|e| e.path != path);
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        };
        let m = file.metadata()?;
        let stamp = (m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec());
        if let Some(e) = self
            .lock()
            .iter()
            .find(|e| e.path == path && e.stamp == stamp)
        {
            return Ok(Some(e.value.clone()));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let value = Arc::new(parse(&bytes)?);
        let mut entries = self.lock();
        entries.retain(|e| e.path != path);
        if entries.len() >= KEPT {
            entries.remove(0);
        }
        entries.push(Entry {
            path: path.to_path_buf(),
            stamp,
            _held: file,
            value: value.clone(),
        });
        Ok(Some(value))
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Entry<T>>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn counted(n: &AtomicUsize) -> impl FnOnce(&[u8]) -> Result<String> + '_ {
        move |b| {
            n.fetch_add(1, Ordering::SeqCst);
            Ok(String::from_utf8(b.to_vec())?)
        }
    }

    /// **Parsed once while the file is the same**, and again once it is
    /// replaced.
    #[test]
    fn a_file_is_parsed_once_while_it_is_the_same() {
        let d = crate::test_support::scratch("parsed-once");
        let p = d.join("state.json");
        crate::atomic::replace(&p, b"one", None).unwrap();
        let cache = ByFile::new();
        let n = AtomicUsize::new(0);
        for _ in 0..3 {
            assert_eq!(*cache.get(&p, counted(&n)).unwrap().unwrap(), "one");
        }
        assert_eq!(n.load(Ordering::SeqCst), 1, "parsed again unchanged");
        crate::atomic::replace(&p, b"two!", None).unwrap();
        assert_eq!(*cache.get(&p, counted(&n)).unwrap().unwrap(), "two!");
        assert_eq!(n.load(Ordering::SeqCst), 2);
    }

    /// **A replacement of the same length, with the same modified time, is
    /// read** (deploy's review): `atomic::replace` makes a new inode, and the
    /// kept entry holds the old one open, so it can't come back as the new
    /// file's.
    #[test]
    fn a_replacement_of_the_same_length_and_time_is_read() {
        let d = crate::test_support::scratch("parsed-same-stamp");
        let p = d.join("state.json");
        crate::atomic::replace(&p, b"aaaa", None).unwrap();
        let when = std::fs::metadata(&p).unwrap().modified().unwrap();
        let cache = ByFile::new();
        let n = AtomicUsize::new(0);
        assert_eq!(*cache.get(&p, counted(&n)).unwrap().unwrap(), "aaaa");
        crate::atomic::replace(&p, b"bbbb", None).unwrap();
        File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(when)
            .unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().modified().unwrap(), when);
        assert_eq!(*cache.get(&p, counted(&n)).unwrap().unwrap(), "bbbb");
    }

    /// **No file is `None`, and one that won't parse is an error that keeps
    /// nothing**: the next good version is read.
    #[test]
    fn no_file_is_none_and_a_bad_one_keeps_nothing() {
        let d = crate::test_support::scratch("parsed-none-bad");
        let p = d.join("state.json");
        let cache: ByFile<String> = ByFile::new();
        assert!(cache.get(&p, |_| unreachable!()).unwrap().is_none());
        crate::atomic::replace(&p, b"bad", None).unwrap();
        assert!(cache.get(&p, |_| anyhow::bail!("won't parse")).is_err());
        crate::atomic::replace(&p, b"good", None).unwrap();
        let n = AtomicUsize::new(0);
        assert_eq!(*cache.get(&p, counted(&n)).unwrap().unwrap(), "good");
    }
}
