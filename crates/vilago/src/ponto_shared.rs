//! **Connections for everyone on the vilago** (#1830; Yuki, 19 Nov): a
//! service the catalog lets be shared ([`vilago_core::ponto::catalog::shareable`]),
//! connected by the install's operator for every person's agents. Brave
//! Search, for now.
//!
//! **Kept install-wide, never in a person's config:** `<home>/everyone/`,
//! a capabilities config of its own, which no turn is granted, with the same
//! `ponto/<id>/` a person's has, so linking, loading and unlinking are
//! `ponto`'s own. Never under `h/`, which is walked as people.
//!
//! **Its owner, where a path is keyed by a person,** is [`OWNER`]: its
//! server's install (`mcp-servers/vilago-wide/<id>`) and its kept tool list.
//! It goes into the way out's user names (`local.vilago-wide.<id>.…`), so
//! it's only what a proxy URL's user name holds as it is.
//! Each person's agents run their own instance of its server, on its key,
//! so their calls are kept as theirs (`ponto_calls`), and the operator sees
//! only how many each person made ([`crate::ponto_calls::by_person`]).
//!
//! **A person's own connection to the same service wins** for their agents
//! ([`own_wins`]): the same id, the same program, or a host they share --
//! however they named it (j2's review).

use std::path::{Path, PathBuf};
use vilago_core::ponto::{self, Connection, Description};
use vilago_core::HumanId;

/// **Whose a shared connection is**, where a path is keyed by a person: no
/// person's, since a person's id is letters and digits alone (their prefix,
/// #983), and this has a `-`. Only letters, digits and `-`, which a proxy
/// URL's user name holds as they are (`proxy::safe`; j2's review: `@` would
/// end it).
pub(crate) const OWNER: &str = "vilago-wide";

/// [`OWNER`], as a person's id.
pub(crate) fn owner() -> HumanId {
    HumanId(OWNER.into())
}

/// Whether `p` is [`OWNER`].
pub(crate) fn is_owner(p: &HumanId) -> bool {
    p.0 == OWNER
}

/// **The install-wide store**: `<home>/everyone/`.
pub(crate) fn dir(home: &Path) -> PathBuf {
    home.join("everyone")
}

/// **A person's capabilities config, or the store for [`OWNER`]**: where a
/// connection of theirs, its tool list and its calls are kept.
pub(crate) fn cfg_of(home: &Path, person: &HumanId) -> PathBuf {
    if is_owner(person) {
        dir(home)
    } else {
        crate::config::Config::capabilities_config_dir(home, &person.0)
    }
}

/// **The connections for everyone**, as kept.
pub(crate) fn load(home: &Path) -> Vec<Connection> {
    ponto::load(&dir(home)).connections
}

/// **Whether `a` and `b` are the same service** (j2's review): the same id,
/// the same program, or a host they share, whatever each is named.
pub(crate) fn same_service(a: &Description, b: &Description) -> bool {
    let program = |d: &Description| match &d.kind {
        ponto::Kind::LocalMcp {
            binary: Some(bin), ..
        } => Some(bin.tool.clone()),
        _ => None,
    };
    let hosts = b.hosts_now();
    a.id == b.id
        || program(a).is_some_and(|p| program(b) == Some(p))
        || a.hosts_now().iter().any(|h| hosts.contains(h))
}

/// **Whether `own`, a person's own connections, has one for the service `d`
/// is** ([`same_service`]). Theirs wins for their agents.
pub(crate) fn own_wins(own: &[Connection], d: &Description) -> bool {
    own.iter().any(|c| same_service(&c.description, d))
}

/// **The connections for everyone that `person`'s turns see**: each one no
/// connection of their own wins over. None for [`OWNER`].
pub(crate) fn for_person(home: &Path, person: &HumanId) -> Vec<Connection> {
    if is_owner(person) {
        return Vec::new();
    }
    let own = ponto::load(&cfg_of(home, person)).connections;
    load(home)
        .into_iter()
        .filter(|c| !own_wins(&own, &c.description))
        .collect()
}

/// **Whose connection `id` is, for `person`**: their own where they have one
/// by that id, or are setting one up -- its id held while it's installed
/// and listed (j2's review: their own lists on their own install) --
/// everyone's where it's shared and they don't, and theirs otherwise. What
/// a path keyed by a person and a connection is made from.
pub(crate) fn owner_of(home: &Path, person: &HumanId, id: &str) -> HumanId {
    let own = cfg_of(home, person);
    if is_owner(person)
        || ponto::root(&own).join(id).is_dir()
        || crate::ponto_setup::held_ids(&own)
            .iter()
            .any(|h| h.as_str() == id)
    {
        return person.clone();
    }
    if ponto::root(&dir(home)).join(id).is_dir() {
        owner()
    } else {
        person.clone()
    }
}

/// **The people on the install, and their names**, read from `state.json`
/// alone: who a shared connection reaches. Empty where it can't be read.
pub(crate) fn people(home: &Path) -> Vec<(HumanId, String)> {
    let Some(v) = std::fs::read(crate::state::state_path(home))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
    else {
        return Vec::new();
    };
    let Ok(r) = serde_json::from_value::<vilago_core::Humans>(v["registry"].clone()) else {
        return Vec::new();
    };
    r.human_names().into_iter().collect()
}

/// The file of shared connections the operator disconnected, in the store.
const ENDED: &str = "ended.json";

/// **How long a disconnected shared connection is said**, once, on each
/// person's Setup: a week.
const ENDED_FOR: u64 = 7 * 24 * 3600;

/// **A shared connection the operator disconnected** (#1830): what each
/// person's Setup says once.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Ended {
    pub(crate) id: String,
    pub(crate) name: String,
    /// The operator's name.
    pub(crate) by: String,
    pub(crate) at: u64,
}

fn read_ended(home: &Path) -> Vec<Ended> {
    std::fs::read(dir(home).join(ENDED))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// **Note that the operator disconnected `name`** at `at`, keeping the last
/// week's.
pub(crate) fn note_ended(home: &Path, e: Ended) -> anyhow::Result<()> {
    let mut all: Vec<Ended> = read_ended(home)
        .into_iter()
        .filter(|o| o.at + ENDED_FOR > e.at && o.id != e.id)
        .collect();
    all.push(e);
    std::fs::create_dir_all(dir(home))?;
    vilago_core::atomic::replace(
        &dir(home).join(ENDED),
        &serde_json::to_vec(&all)?,
        Some(0o600),
    )
}

/// **What `person`'s Setup says ended** (#1830): the shared connections the
/// operator disconnected in the last week, unless they're the operator, or
/// it's shared again.
pub(crate) fn ended_for(home: &Path, person: &HumanId, now: u64) -> Vec<Ended> {
    if crate::ponto_setup::operator(home).is_some_and(|(op, _)| &op == person) {
        return Vec::new();
    }
    let shared: Vec<String> = load(home)
        .iter()
        .map(|c| c.description.id.to_string())
        .collect();
    read_ended(home)
        .into_iter()
        .filter(|e| e.at + ENDED_FOR > now && !shared.contains(&e.id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The owner is a proxy URL's user name as it is, and no person's id**
    /// (j2's review of #1845): letters, digits and `-` alone, as the way
    /// out's names keep them; and a `-`, which a person's id, their prefix,
    /// never has.
    #[test]
    fn the_owner_is_url_safe_and_no_persons_id() {
        assert!(OWNER.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        assert!(OWNER.contains('-'));
        let mut r = vilago_core::Humans::default();
        for name in ["Vilago Wide", "vilago-wide", "Everyone"] {
            let h = r.add_person(name, &format!("{}@x", name.len()));
            assert!(h.0.chars().all(|c| c.is_ascii_alphanumeric()), "{h:?}");
            assert_ne!(h.0, OWNER);
        }
    }
}
