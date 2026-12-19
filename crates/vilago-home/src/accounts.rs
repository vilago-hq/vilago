//! **The agents' dc-core accounts as a plain map** (#685), which most of the
//! harness reaches other accounts through. It was in `serve.rs`, and several
//! modules imported `serve` for this alone.

use crate::dc::Accounts;
use crate::dc::Context;

/// The accounts as a plain map, by account id.
///
/// A turn needs to reach other agents' accounts, and nothing more. Taking the
/// manager by reference is what tied a turn's lifetime to the event loop's
/// iteration; `Context` is a handle, so cloning this is cheap and a turn can
/// hold it for as long as it runs.
pub type AccountMap = std::collections::BTreeMap<u32, Context>;

pub fn account_snapshot(accounts: &Accounts) -> AccountMap {
    accounts
        .get_all()
        .into_iter()
        .filter_map(|id| accounts.get_account(id).map(|c| (id, c)))
        .collect()
}

/// **An account's context, from the loop's manager or a snapshot of it**
/// (#1533, C1): what a new agent's hello reads its account through. It runs
/// in a task of its own now, which holds a snapshot -- the manager is the
/// loop's -- and the loop's own callers still pass the manager.
pub trait ContextOf {
    fn context_of(&self, account: u32) -> Option<Context>;
}

impl ContextOf for Accounts {
    fn context_of(&self, account: u32) -> Option<Context> {
        self.get_account(account)
    }
}

impl ContextOf for AccountMap {
    fn context_of(&self, account: u32) -> Option<Context> {
        self.get(&account).cloned()
    }
}
