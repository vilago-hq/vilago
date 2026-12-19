//! **The harness's confined child processes** (#1634, from `crates/vilago`):
//! one grant's SSH agent, run as `vilago ssh-agent` ([`ssh_broker`], Ponto
//! step 17a), and the clean-up of agents' build folders, run as
//! `vilago clean-builds` ([`cleanup_child`]). Each confines itself before it
//! reads anything it was given. The harness binary runs them, and keeps them
//! at their old paths (`crate::ssh_broker`, `crate::cleanup_child`).
//!
//! Each module's tests start this crate's test binary as its child by its
//! path here (`ssh_broker::tests::ssh_agent_child`,
//! `cleanup_child::tests::as_a_confined_child`), so the paths are kept.

pub mod cleanup_child;
pub mod ssh_broker;
