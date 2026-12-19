//! **The harness's bottom layer** (#1641, #1575 step 7.3): its state
//! (`state`), the schema of its configuration (`config`), its accounts
//! (`accounts`), its door to dc-core (`dc`), and what is said once per home
//! (`once`), with the room lanes' type (`Lanes`). And the context a function
//! is handed in place of those three (`here`, #1701). Moved from `crates/vilago`
//! as they were. vilago re-exports each at its root, so a `crate::state::X`
//! there is unchanged.
//!
//! **Nothing here names the harness above it** (#1648): the send gate is
//! registered at boot, `owner_of` is core's, and the providers check is
//! vilago's `providers::load_config`.
//!
//! The harness's code, so the harness's licence: AGPL-3.0-or-later, not the
//! library crates' MPL-2.0 (`LICENSE`).

pub mod accounts;
pub mod config;
pub mod dc;
pub mod here;
pub mod once;
pub mod state;

/// One `tokio` mutex per conversation, keyed by vilago's
/// `rooms::lane_key_for`.
///
/// Every stimulus that can start a turn in a conversation takes this: a
/// message, a fired job, and a review coming back. They must take the SAME one
/// or two walks race on the ring and the timeline.
///
/// A lane is removed once nothing holds or waits for it (#353): one per room is
/// small, but one per 1:1 chat is one per contact request, and those arrive
/// from anywhere.
pub type Lanes = vilago_core::held::KeyedLocks<String>;

/// **A real dc-core account for a test** (#685), as vilago's own: in a
/// scratch directory, with no network.
#[cfg(test)]
mod a_real_dc_core_account {
    use crate::dc::{Accounts, Context};

    pub(super) async fn one() -> (deltachat::accounts::Accounts, Context) {
        let dir = vilago_core::test_support::scratch("vilagodc");
        let mut accounts = Accounts::new(dir, true).await.expect("accounts");
        let id = accounts.add_account().await.expect("account");
        let ctx = accounts.get_account(id).expect("context");
        (accounts, ctx)
    }
}
