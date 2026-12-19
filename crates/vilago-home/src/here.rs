//! **One install's context, as a function is handed it** (#1701, the
//! architecture review's W3): where it is, its accounts, and the state its
//! caller has, in one `Copy` value, for the functions that took all three.

use crate::accounts::AccountMap;
use crate::state::State;
use std::path::Path;
use vilago_core::install::Install;

/// **Where a function runs, its accounts, and its caller's state** (#1701):
/// what a function that took `home: &Path`, `accounts: &AccountMap` and
/// `st: &State` takes instead, as `here: Here<'_>`. Three pointers, so it's
/// `Copy`, `Send` and `Sync`, and held across an await as they were.
///
/// **[`state`](Here::state) is the caller's own `State`, borrowed: never
/// older than the `&State` it replaces.** While a `Here` made from the loop's
/// state is alive, that state can't change: an `Arc::make_mut` needs it
/// `&mut`, which the borrow forbids. A handler that changes its state makes
/// its `Here` after the change. So don't read [`state::current`] in its
/// place: the handle has a change only once it's saved (#1697), and a spawned
/// task's snapshot is older than it by design. It's the same for
/// [`accounts`](Here::accounts): the loop's change mid-pass too.
///
/// ```
/// # use std::sync::Arc;
/// # use vilago_home::{accounts::AccountMap, here::Here, state::State};
/// # let home = std::path::Path::new("here-doc-after");
/// # let accounts = AccountMap::new();
/// let mut st = Arc::new(State::default());
/// Arc::make_mut(&mut st).rest.insert("changed".into(), true.into());
/// let here = Here::new(home, &accounts, &st);
/// assert!(here.state().rest.contains_key("changed"));
/// ```
///
/// And made before the change, it can't be used after it:
///
/// ```compile_fail
/// # use std::sync::Arc;
/// # use vilago_home::{accounts::AccountMap, here::Here, state::State};
/// # let home = std::path::Path::new("here-doc-before");
/// # let accounts = AccountMap::new();
/// let mut st = Arc::new(State::default());
/// let here = Here::new(home, &accounts, &st);
/// Arc::make_mut(&mut st).rest.insert("changed".into(), true.into());
/// assert!(here.state().rest.contains_key("changed"));
/// ```
///
/// **For readers.** A function that changes state keeps its
/// `&mut Arc<State>` or `&mut State`, and makes a `Here` for the readers it
/// calls after its change.
///
/// **A spawned task keeps its `Arc`** (j2, on #1701). A function that hands
/// an `Arc<State>`, or an owned `AccountMap`, to a spawned task keeps taking
/// that `Arc`. It never makes one with `State::clone()` from
/// [`state`](Here::state): that copies the whole registry, and gives the task
/// a snapshot of another moment than the `Arc` clone it had. The task makes
/// its own `Here` from what it holds, where it calls a reader.
///
/// [`state::current`]: crate::state::current
#[derive(Clone, Copy)]
pub struct Here<'a> {
    install: &'static Install,
    accounts: &'a AccountMap,
    state: &'a State,
}

impl<'a> Here<'a> {
    /// **`home`'s context**, with the accounts and state its caller has.
    pub fn new(home: &Path, accounts: &'a AccountMap, state: &'a State) -> Here<'a> {
        Here {
            install: Install::of(home),
            accounts,
            state,
        }
    }

    /// **The install's home**: the path exactly as given, which is what a
    /// `home` argument was, so nothing keyed by it changes.
    pub fn home(&self) -> &'static Path {
        self.install.home()
    }

    /// **The install**, for a module's own state (`get::<T>()`) without
    /// [`Install::of`]'s lookup.
    pub fn install(&self) -> &'static Install {
        self.install
    }

    /// The accounts its caller has.
    pub fn accounts(&self) -> &'a AccountMap {
        self.accounts
    }

    /// The state its caller has: see [`Here`] for why it isn't
    /// [`state::current`](crate::state::current).
    pub fn state(&self) -> &'a State {
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// **Its state is the very `State` it was made from** (#1701): the
    /// loop's after a change, a spawned task's snapshot from before it, and
    /// not what the handle published.
    #[test]
    fn its_state_is_the_one_it_was_made_from() {
        let home = vilago_core::test_support::scratch("here-state");
        let accounts = AccountMap::new();
        let mut st = Arc::new(State::default());
        // A spawned task's, taken before the loop's change.
        let task = Arc::clone(&st);
        Arc::make_mut(&mut st)
            .rest
            .insert("changed".into(), true.into());
        // And what the handle has: another copy, published.
        let mut published = State::default();
        published.rest.insert("published".into(), true.into());
        crate::state::StateHandle::of(&home).publish(&published);

        let in_the_loop = Here::new(&home, &accounts, &st);
        assert!(std::ptr::eq(in_the_loop.state(), &*st), "the loop's own");
        assert!(in_the_loop.state().rest.contains_key("changed"));
        assert!(!in_the_loop.state().rest.contains_key("published"));

        let in_the_task = Here::new(&home, &accounts, &task);
        assert!(std::ptr::eq(in_the_task.state(), &*task), "the task's own");
        assert!(!in_the_task.state().rest.contains_key("changed"));
    }

    /// **Its home, install and accounts are what it was made with** (#1701):
    /// the home as given, its install, and the very map.
    #[test]
    fn its_home_install_and_accounts_are_what_it_was_given() {
        let home = vilago_core::test_support::scratch("here-given");
        let accounts = AccountMap::new();
        let st = State::default();
        let here = Here::new(&home, &accounts, &st);
        assert_eq!(here.home(), home.as_path());
        assert!(std::ptr::eq(here.install(), Install::of(&home)));
        assert!(std::ptr::eq(here.accounts(), &accounts));
    }

    /// **It's three pointers** (#1701): `Copy`, so it's passed by value, and
    /// `Send` and `Sync`, so it's held across an await in a spawned future.
    #[test]
    fn it_is_copy_send_and_sync() {
        fn is<T: Copy + Send + Sync>() {}
        is::<Here<'static>>();
    }
}
