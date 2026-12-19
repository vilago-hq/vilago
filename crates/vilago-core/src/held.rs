//! **Keys held by guards, and async locks taken by key** (#353).
//!
//! The harness had seven guards that each kept a process-wide set or map and a
//! struct whose `Drop` removed its key, about twenty lines apiece and written
//! out again each time. One (`Installing`, `5a4e844`) built its guard with
//! `then_some` even when the claim lost; dropping that guard took the lock the
//! claim still held, and the next tick deadlocked. [`Held`] is that pattern
//! once.
//!
//! [`KeyedLocks`] is the same for the async locks that walks and work turns take
//! by key: one per key, shared by everything asking for that key, and removed
//! from the map once nothing holds or waits on it. One map was pruned by a
//! sweep in the event loop; another was never pruned.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// **A process-wide set of keys, each held by the guards that took it.**
///
/// A key is taken one of two ways: [`Held::claim`] refuses it while anything
/// holds it, and [`Held::hold`] counts, so the key stays held until every
/// guard taken for it has dropped. The same `Held` may be used both ways.
pub struct Held<K: Ord> {
    counts: Mutex<BTreeMap<K, usize>>,
    /// Run under the lock when a key goes from held by nothing to held.
    on_first: Option<fn(&K)>,
    /// Run under the lock when the last guard for a key drops.
    on_last: Option<fn(&K)>,
}

impl<K: Ord + Clone> Held<K> {
    pub const fn new() -> Self {
        Held {
            counts: Mutex::new(BTreeMap::new()),
            on_first: None,
            on_last: None,
        }
    }

    /// With `on_first` run when a key becomes held and `on_last` when it stops
    /// being held, each under the lock, so two guards starting and ending at
    /// once cannot run them out of order.
    pub const fn with_hooks(on_first: fn(&K), on_last: fn(&K)) -> Self {
        Held {
            counts: Mutex::new(BTreeMap::new()),
            on_first: Some(on_first),
            on_last: Some(on_last),
        }
    }

    fn counts(&self) -> MutexGuard<'_, BTreeMap<K, usize>> {
        self.counts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// **Exclusive**: a guard on `key`, or `None` while anything holds it.
    ///
    /// The guard is built only when the claim won. Building one on the losing
    /// path and dropping it would release a key somebody else holds.
    pub fn claim(&'static self, key: K) -> Option<Hold<K>> {
        let mut m = self.counts();
        if m.contains_key(&key) {
            return None;
        }
        m.insert(key.clone(), 1);
        if let Some(f) = self.on_first {
            f(&key);
        }
        Some(Hold {
            held: self,
            key,
            holders: 1,
        })
    }

    /// **Counted**: a guard on `key`, which stays held until every guard taken
    /// for it has dropped.
    pub fn hold(&'static self, key: K) -> Hold<K> {
        let mut m = self.counts();
        let n = m.entry(key.clone()).or_insert(0);
        *n += 1;
        let holders = *n;
        if holders == 1 {
            if let Some(f) = self.on_first {
                f(&key);
            }
        }
        Hold {
            held: self,
            key,
            holders,
        }
    }

    /// Every key held now.
    pub fn keys(&self) -> Vec<K> {
        self.counts().keys().cloned().collect()
    }

    /// How many guards hold `key` now.
    pub fn holders(&self, key: &K) -> usize {
        self.counts().get(key).copied().unwrap_or(0)
    }
}

impl<K: Ord + Clone> Default for Held<K> {
    fn default() -> Self {
        Self::new()
    }
}

/// One guard on a key of a [`Held`]. Dropping it lets the key go.
pub struct Hold<K: Ord + Clone + 'static> {
    held: &'static Held<K>,
    key: K,
    holders: usize,
}

impl<K: Ord + Clone> Hold<K> {
    pub fn key(&self) -> &K {
        &self.key
    }

    /// How many guards held the key once this one was taken, this one
    /// included. More than 1 from [`Held::hold`] means it was already held.
    pub fn holders_when_taken(&self) -> usize {
        self.holders
    }
}

impl<K: Ord + Clone> Drop for Hold<K> {
    fn drop(&mut self) {
        let mut m = self.held.counts();
        if let Some(n) = m.get_mut(&self.key) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                m.remove(&self.key);
                if let Some(f) = self.held.on_last {
                    f(&self.key);
                }
            }
        }
    }
}

type Locks<K> = BTreeMap<K, Arc<tokio::sync::Mutex<()>>>;

/// **One async lock per key**, shared by everything that asks for that key,
/// and removed from the map once nothing holds it or waits for it.
///
/// Cloning shares the map: every clone hands out the same lock for a key.
pub struct KeyedLocks<K: Ord> {
    map: Arc<Mutex<Locks<K>>>,
}

impl<K: Ord> Clone for KeyedLocks<K> {
    fn clone(&self) -> Self {
        KeyedLocks {
            map: Arc::clone(&self.map),
        }
    }
}

impl<K: Ord + Clone> Default for KeyedLocks<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Ord + Clone> KeyedLocks<K> {
    pub fn new() -> Self {
        KeyedLocks {
            map: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn map(&self) -> MutexGuard<'_, Locks<K>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `key`'s lock, added to the map if it is not there.
    fn entry(&self, key: &K) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(
            self.map()
                .entry(key.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Remove `key`'s lock if the map holds the only reference to it: nothing
    /// holds it and nothing waits for it. Checked under the map's lock, which
    /// `entry` also takes, so a caller cannot get the lock between the check
    /// and the removal.
    fn prune(&self, key: &K) {
        let mut m = self.map();
        if m.get(key).is_some_and(|l| Arc::strong_count(l) == 1) {
            m.remove(key);
        }
    }

    /// Wait for `key`'s lock.
    pub async fn lock(&self, key: K) -> KeyGuard<K> {
        let mut waiting = Waiting {
            locks: self,
            key: &key,
            lock: Some(self.entry(&key)),
        };
        let lock = waiting.lock.clone().expect("set above");
        let guard = lock.lock_owned().await;
        waiting.lock = None;
        drop(waiting);
        KeyGuard {
            guard: Some(guard),
            locks: self.clone(),
            key,
        }
    }

    /// `key`'s lock if nothing holds it now, without waiting.
    pub fn try_lock(&self, key: K) -> Option<KeyGuard<K>> {
        let lock = self.entry(&key);
        match lock.try_lock_owned() {
            Ok(guard) => Some(KeyGuard {
                guard: Some(guard),
                locks: self.clone(),
                key,
            }),
            Err(_) => {
                self.prune(&key);
                None
            }
        }
    }

    /// How many keys have a lock in the map now.
    pub fn len(&self) -> usize {
        self.map().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A caller waiting for a lock. If the wait is abandoned -- its future
/// dropped -- the lock it added is removed again when nothing else wants it.
struct Waiting<'a, K: Ord + Clone> {
    locks: &'a KeyedLocks<K>,
    key: &'a K,
    lock: Option<Arc<tokio::sync::Mutex<()>>>,
}

impl<K: Ord + Clone> Drop for Waiting<'_, K> {
    fn drop(&mut self) {
        if self.lock.take().is_some() {
            self.locks.prune(self.key);
        }
    }
}

/// A held lock from [`KeyedLocks`]. Dropping it releases the lock, and removes
/// it from the map when nothing else holds or waits for it.
pub struct KeyGuard<K: Ord + Clone> {
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    locks: KeyedLocks<K>,
    key: K,
}

impl<K: Ord + Clone> Drop for KeyGuard<K> {
    fn drop(&mut self) {
        // The guard first: it holds a reference to the lock, and `prune` keeps
        // any lock something still references.
        self.guard.take();
        self.locks.prune(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claimed_key_is_refused_until_its_guard_drops() {
        static H: Held<&str> = Held::new();
        let first = H.claim("a").expect("nothing holds it");
        assert!(H.claim("a").is_none(), "a second claim on a held key");
        assert!(H.claim("b").is_some(), "another key is free");
        drop(first);
        assert!(H.claim("a").is_some(), "free again once its guard dropped");
    }

    /// **A losing claim releases nothing.** `Installing` once built its guard
    /// on the losing path and dropped it, which released the winner's key.
    #[test]
    fn a_losing_claim_does_not_release_the_winner() {
        static H: Held<&str> = Held::new();
        let winner = H.claim("a").expect("the first");
        for _ in 0..3 {
            assert!(H.claim("a").is_none());
        }
        assert_eq!(H.holders(&"a"), 1, "still held by the winner");
        drop(winner);
    }

    #[test]
    fn a_counted_key_is_held_until_its_last_guard_drops() {
        static H: Held<&str> = Held::new();
        let a = H.hold("k");
        let b = H.hold("k");
        assert_eq!((a.holders_when_taken(), b.holders_when_taken()), (1, 2));
        drop(a);
        assert_eq!(H.keys(), ["k"], "one guard still holds it");
        drop(b);
        assert!(H.keys().is_empty(), "and the last one lets it go");
    }

    /// **The hooks run on the first holder and after the last**, and not in
    /// between. `InFlight` writes its marker file on the first and removes it
    /// on the last, so a second turn for one agent ending first does not
    /// remove the marker of one still running.
    #[test]
    fn the_hooks_run_on_the_first_holder_and_the_last() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static FIRST: AtomicUsize = AtomicUsize::new(0);
        static LAST: AtomicUsize = AtomicUsize::new(0);
        fn first(_: &&str) {
            FIRST.fetch_add(1, Ordering::SeqCst);
        }
        fn last(_: &&str) {
            LAST.fetch_add(1, Ordering::SeqCst);
        }
        static H: Held<&str> = Held::with_hooks(first, last);
        let a = H.hold("k");
        let b = H.hold("k");
        assert_eq!(FIRST.load(Ordering::SeqCst), 1);
        drop(a);
        assert_eq!(LAST.load(Ordering::SeqCst), 0, "one turn is still running");
        drop(b);
        assert_eq!(LAST.load(Ordering::SeqCst), 1);
        let _c = H.claim("k").expect("free");
        assert_eq!(
            FIRST.load(Ordering::SeqCst),
            2,
            "a claim is a first holder too"
        );
    }

    #[tokio::test]
    async fn one_key_is_one_lock_and_it_is_removed_once_released() {
        let locks: KeyedLocks<String> = KeyedLocks::new();
        let held = locks.lock("room".into()).await;
        assert!(locks.try_lock("room".into()).is_none(), "the same lock");
        assert!(locks.try_lock("other".into()).is_some(), "a different key");
        assert_eq!(
            locks.len(),
            1,
            "a failed try and a released one leave no entry"
        );
        drop(held);
        assert!(locks.is_empty(), "nothing holds it, so nothing is kept");
    }

    /// **A waiter keeps the lock in the map**, so it is the same lock when the
    /// holder lets go, and the one waiting gets it.
    #[tokio::test]
    async fn a_waiter_gets_the_lock_its_holder_releases() {
        let locks: KeyedLocks<String> = KeyedLocks::new();
        let held = locks.lock("room".into()).await;
        let l2 = locks.clone();
        let waiter = tokio::spawn(async move {
            let _g = l2.lock("room".into()).await;
        });
        tokio::task::yield_now().await;
        drop(held);
        waiter.await.expect("the waiter got the lock");
        assert!(locks.is_empty());
    }

    /// **An abandoned wait does not leave its lock behind**, when it is the
    /// last thing that wanted it. The holder lets go while the waiter still
    /// waits, so the holder's own clean-up keeps the entry for the waiter;
    /// the waiter is then abandoned before it runs, and only its own clean-up
    /// can remove the entry.
    #[tokio::test]
    async fn an_abandoned_wait_leaves_nothing() {
        let locks: KeyedLocks<String> = KeyedLocks::new();
        let held = locks.lock("room".into()).await;
        let l2 = locks.clone();
        let waiter = tokio::spawn(async move {
            let _g = l2.lock("room".into()).await;
        });
        tokio::task::yield_now().await;
        drop(held);
        assert_eq!(locks.len(), 1, "kept for the waiter");
        waiter.abort();
        let _ = waiter.await;
        assert!(locks.is_empty(), "{} left", locks.len());
    }
}
