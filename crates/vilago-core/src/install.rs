//! **One install's in-memory state** (#1661, step 0 in #1662): a registry,
//! one [`Install`] per home, each holding one value of each type a module
//! keeps for that home.
//!
//! **What goes here: state keyed by home.** A table of things said, seen,
//! held or waited on for one install, which until now was a `static` with
//! the home in its key. A module reads it with
//! `Install::of(home).get::<TheirState>()`.
//!
//! **What doesn't:** state that is the process's, not an install's. A regex
//! or a table read once, an id counter, a lock per file, a client pool, a
//! spawn channel, a nudge, a task-local. Those stay as they are.
//!
//! **`&'static`, by leaking once per home and once per slot.** In production
//! there is one home per process. A test makes one per scratch home, which
//! the statics this replaces already kept for ever, so leaking costs nothing
//! new. And it keeps `held::Held`'s `&'static self` API working on a field
//! of a slot, unchanged.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// **One install's in-memory state** (#1661): made once per home, kept for
/// the life of the process, as the per-home entries of the statics it
/// replaces were.
pub struct Install {
    home: PathBuf,
    slots: Mutex<HashMap<TypeId, &'static (dyn Any + Send + Sync)>>,
}

/// Every install made, by its home exactly as given.
fn registry() -> &'static Mutex<BTreeMap<PathBuf, &'static Install>> {
    static R: OnceLock<Mutex<BTreeMap<PathBuf, &'static Install>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// `m` locked, through a poisoned lock: a panic elsewhere while it was held
/// leaves what it holds as whole as any other moment's, as in `held.rs`.
fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Install {
    /// **The install at `home`**, made on first use. Keyed by `home` exactly
    /// as given (no canonicalising), as the statics it replaces were keyed.
    pub fn of(home: &Path) -> &'static Install {
        let mut all = locked(registry());
        if let Some(i) = all.get(home) {
            return i;
        }
        let i: &'static Install = Box::leak(Box::new(Install {
            home: home.to_path_buf(),
            slots: Mutex::new(HashMap::new()),
        }));
        all.insert(home.to_path_buf(), i);
        i
    }

    /// The home this is the install of.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// **A module's own state for this install**, made with `T::default()`
    /// on first use. `&'static`, so `held::Held::claim(&'static self)` works
    /// on a field of it unchanged.
    ///
    /// **`T::default()` runs outside the lock**, so a state whose `Default`
    /// reaches `Install::of` or `get` doesn't deadlock. If two threads race
    /// to make one, one `T` is kept and returned to both, and the other is
    /// dropped, outside the lock too, rather than leaked.
    pub fn get<T: Default + Send + Sync + 'static>(&'static self) -> &'static T {
        let id = TypeId::of::<T>();
        let found = locked(&self.slots).get(&id).copied();
        let kept = match found {
            Some(slot) => slot,
            None => {
                let made = T::default();
                let (kept, loser) = {
                    let mut slots = locked(&self.slots);
                    match slots.get(&id) {
                        Some(slot) => (*slot, Some(made)),
                        None => {
                            let leaked: &'static T = Box::leak(Box::new(made));
                            slots.insert(id, leaked);
                            (leaked as &'static (dyn Any + Send + Sync), None)
                        }
                    }
                };
                drop(loser);
                kept
            }
        };
        kept.downcast_ref::<T>()
            .expect("a slot holds the type it is keyed by")
    }

    /// **Every install this process has made**, for the few reads that span
    /// homes.
    pub fn each() -> Vec<&'static Install> {
        locked(registry()).values().copied().collect()
    }

    /// **Forget `home`'s install**, so the next [`Install::of`] makes a fresh
    /// one: for a test that models a restart. The old one stays leaked, as a
    /// static's entry for that home would have.
    #[cfg(any(test, feature = "test-support"))]
    pub fn forget(home: &Path) {
        locked(registry()).remove(home);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Count(AtomicUsize);

    fn a_home(tag: &str) -> PathBuf {
        crate::test_support::scratch(&format!("install-{tag}"))
    }

    /// **One install per home**: the same home gives the same install, and
    /// two homes give two.
    #[test]
    fn the_same_home_gives_the_same_install_and_two_homes_two() {
        let (a, b) = (a_home("same-a"), a_home("same-b"));
        assert!(std::ptr::eq(Install::of(&a), Install::of(&a)));
        assert!(!std::ptr::eq(Install::of(&a), Install::of(&b)));
        assert_eq!(Install::of(&a).home(), a);
    }

    /// **One `T` per install**, and a different one in each.
    #[test]
    fn a_state_is_one_per_install_and_its_own_in_each() {
        let (a, b) = (a_home("slot-a"), a_home("slot-b"));
        Install::of(&a)
            .get::<Count>()
            .0
            .fetch_add(1, Ordering::SeqCst);
        assert!(std::ptr::eq(
            Install::of(&a).get::<Count>(),
            Install::of(&a).get::<Count>()
        ));
        assert_eq!(Install::of(&a).get::<Count>().0.load(Ordering::SeqCst), 1);
        assert!(!std::ptr::eq(
            Install::of(&a).get::<Count>(),
            Install::of(&b).get::<Count>()
        ));
        assert_eq!(Install::of(&b).get::<Count>().0.load(Ordering::SeqCst), 0);
    }

    /// **`each` lists every install made.**
    #[test]
    fn each_lists_every_install_made() {
        let homes: Vec<PathBuf> = (0..3).map(|n| a_home(&format!("each-{n}"))).collect();
        let made: Vec<&'static Install> = homes.iter().map(|h| Install::of(h)).collect();
        let all = Install::each();
        for i in made {
            assert!(all.iter().any(|j| std::ptr::eq(*j, i)), "{:?}", i.home());
        }
    }

    /// **A forgotten home's next install is fresh**, with fresh slots: a
    /// restart, as a test models one.
    #[test]
    fn forget_makes_the_next_install_fresh() {
        let a = a_home("forget");
        let before = Install::of(&a);
        before.get::<Count>().0.fetch_add(1, Ordering::SeqCst);
        Install::forget(&a);
        let after = Install::of(&a);
        assert!(!std::ptr::eq(before, after));
        assert_eq!(after.get::<Count>().0.load(Ordering::SeqCst), 0);
        assert_eq!(before.get::<Count>().0.load(Ordering::SeqCst), 1);
    }

    /// The home `Outer`'s `Default` reaches: as given, never touched on disk.
    const NESTED: &str = "/nowhere/vilago-install-nested";

    #[derive(Default)]
    struct Inner;

    struct Outer(&'static Inner);

    impl Default for Outer {
        fn default() -> Self {
            Outer(Install::of(Path::new(NESTED)).get::<Inner>())
        }
    }

    /// **A state whose `Default` reaches the registry doesn't deadlock**:
    /// `Default` runs outside the lock. Asked on a thread of its own, so a
    /// deadlock fails here rather than hanging the run.
    #[test]
    fn a_default_that_reaches_the_registry_does_not_deadlock() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let outer = Install::of(Path::new(NESTED)).get::<Outer>();
            let _ = tx.send(std::ptr::eq(
                outer.0,
                Install::of(Path::new(NESTED)).get::<Inner>(),
            ));
        });
        let same = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("deadlocked: Default ran under the registry's lock");
        assert!(same);
    }

    static RACED_MADE: AtomicUsize = AtomicUsize::new(0);
    static RACED_DROPPED: AtomicUsize = AtomicUsize::new(0);

    struct Raced;

    impl Default for Raced {
        fn default() -> Self {
            RACED_MADE.fetch_add(1, Ordering::SeqCst);
            // Long enough for the other threads to arrive while it's made.
            std::thread::sleep(std::time::Duration::from_millis(20));
            Raced
        }
    }

    impl Drop for Raced {
        fn drop(&mut self) {
            RACED_DROPPED.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// **Eight threads at once keep one `T`**: every one is handed the same
    /// value, and each one made beside it is dropped, not leaked.
    #[test]
    fn eight_threads_at_once_keep_one_state() {
        let home = a_home("race");
        let start = std::sync::Arc::new(std::sync::Barrier::new(8));
        let got: Vec<usize> = (0..8)
            .map(|_| {
                let (home, start) = (home.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    Install::of(&home).get::<Raced>() as *const Raced as usize
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        assert!(got.iter().all(|p| *p == got[0]), "{got:?}");
        assert_eq!(
            RACED_MADE.load(Ordering::SeqCst) - RACED_DROPPED.load(Ordering::SeqCst),
            1,
            "one kept"
        );
    }
}
