//! **The home's layout** (#1615, #1575 step 7.0): where `state.json`, an
//! agent's own tree and a person's directories are under `$VILAGO_HOME`.
//! Moved as they were from the harness's `config.rs` (`Config`'s person
//! directories), its `state.rs` (`state_path`, `instance_dir`) and this
//! crate's `ids.rs` (`InstanceKey::path`). `Config` keeps its functions, each
//! calling the one here, and `state` re-exports its two, so callers are
//! unchanged.
//!
//! Not the whole layout yet: about 190 `home.join("…")` literals across the
//! harness still write parts of it out (#1615).

use crate::ids::InstanceKey;
use std::path::Path;
use std::path::PathBuf;

pub fn state_path(home: &Path) -> PathBuf {
    home.join("state.json")
}

impl InstanceKey {
    /// Path-safe, collision-free rendering: `h/<human>/<agent>`. A level in the
    /// path rather than a naming convention, so two humans' copies of one
    /// definition are structurally separate.
    pub fn path(&self) -> String {
        format!("h/{}/{}", self.human.0, self.agent.0)
    }
}

/// The instance's own tree. A level in the path, not a naming convention, so
/// two humans' copies of one definition are structurally separate.
pub fn instance_dir(home: &Path, key: &InstanceKey) -> PathBuf {
    home.join(key.path())
}

/// Where a person's own providers live, and the directory their relative
/// paths resolve against.
pub fn person_dir(home: &Path, human: &str) -> PathBuf {
    home.join("h").join(human)
}

pub fn person_path(home: &Path, human: &str) -> PathBuf {
    person_dir(home, human).join("providers.toml")
}

/// **A person's crate registry**, `h/<person>/cargo` (#869): `CARGO_HOME`
/// for every one of their agents' commands, so they download each crate
/// once between them. **Per person, by Yuki's ruling (2026-10-06)**: cargo
/// checks a `.crate` when it downloads it, not the sources it unpacked
/// into `registry/src`, so a registry another person's agents could write
/// would let one person's agent plant code another's then builds and runs.
pub fn cargo_home(home: &Path, human: &str) -> PathBuf {
    person_dir(home, human).join("cargo")
}

/// The root of a person's capability subtree, `h/<human>/capabilities`.
///
/// Mail and calendar live here: their tool config, the credential the
/// harness writes, and the local stores the CLIs sync into. It is a level
/// in the path under the person, so `turn_spawned` grants exactly this
/// person's subtree to this person's agents and no other's -- the same
/// reason `InstanceKey::path` puts the human in the path (#444).
pub fn capabilities_dir(home: &Path, human: &str) -> PathBuf {
    person_dir(home, human).join("capabilities")
}

/// mxr and vdirsyncer config plus the credential file, granted **read-only**
/// to this person's agents: they read the config the harness wrote, they do
/// not rewrite it, and the credential lands here 0600 (never argv, #115).
pub fn capabilities_config_dir(home: &Path, human: &str) -> PathBuf {
    capabilities_dir(home, human).join("config")
}

/// Granted **read-write** to this person's agents (#444). mxr's store is
/// not here: one daemon for the whole install keeps every person's mail
/// in `<home>/mail/`, which no turn is granted, and the harness reads it
/// for them (#449, `mail_read`).
pub fn capabilities_mail_dir(home: &Path, human: &str) -> PathBuf {
    capabilities_dir(home, human).join("mail")
}

/// The synced calendar vdir (vdirsyncer/khal), granted **read-write**.
pub fn capabilities_calendar_dir(home: &Path, human: &str) -> PathBuf {
    capabilities_dir(home, human).join("calendar")
}

/// **A person's share folder** (#627), `h/<human>/share`: read and
/// written by every one of their agents, each in its one-to-one with them
/// (`turn_spawned::share_for`), and theirs to sync to their own devices
/// with a tool of their choosing, which the harness does not run.
///
/// Beside `capabilities`, not inside it, so no grant of it can reach
/// `capabilities/config`. No agent's directory can be called `share`:
/// every agent id is minted by `vilago_core::serial`, letters then a
/// number.
pub fn share_dir(home: &Path, human: &str) -> PathBuf {
    person_dir(home, human).join("share")
}
