//! **The standard tools, one function each, by area** (#684).
//!
//! Until #684 they were one `vec!` inside `Registry::standard`, 3,183 lines
//! long. `Registry::standard` still decides the order they are served in, and
//! `the_standard_tools_are_the_ones_sessions_recorded` fails if moving one
//! changes its name, description or schema.

pub(crate) mod agents;
pub(crate) mod browser;
pub(crate) mod bugs;
pub(crate) mod calls;
pub(crate) mod connections;
pub(crate) mod files;
pub(crate) mod groups;
pub(crate) mod images;
pub(crate) mod jot;
pub(crate) mod mail_attachments;
pub(crate) mod memory;
pub(crate) mod personal;
pub(crate) mod room;
pub(crate) mod run;
pub(crate) mod schedules;
pub(crate) mod service_list;
pub(crate) mod signing;
pub(crate) mod tasks;
pub(crate) mod watches;
