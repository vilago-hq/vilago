//! **A person's integrations** (#1633, #1575 step 7.1): their linked
//! accounts (`connections`), the calendar and mail tools the harness
//! installs for them (`captools`), their calendars (`calendar`), their
//! mail, read (`mail_read`) and sent (`mail_send`), and Bluesky (`bluesky`).
//! Moved from `crates/vilago` as they were.
//! vilago re-exports each module at its root, so a `crate::connections::X`
//! there is unchanged.
//!
//! The harness's code, so the harness's licence: AGPL-3.0-or-later, not the
//! library crates' MPL-2.0 (`LICENSE`).

pub mod bluesky;
pub mod calendar;
pub mod captools;
pub mod connections;
pub mod mail_read;
pub mod mail_send;
