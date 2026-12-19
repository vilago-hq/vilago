//! **A person's ring link** (#1023, `docs/designs/2026-10-18-pebble-ring-lld.md`
//! §2): one secret URL each, `<url>/pebble/<token>`, kept only as the
//! token's SHA-256, in one file only the harness reads (0600, in the home,
//! which no turn is granted). Renewing makes a new token and the old one
//! stops working at once; Disconnect forgets it.
//!
//! **One file for the install**, not one per person: the listener resolves
//! a token by comparing it with every person's hash, without a directory
//! walk per request.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use vilago_core::{AgentId, HumanId};

pub(crate) const FILE: &str = "pebble-links.json";
/// How many deliveries are remembered per person, and for how long: the app
/// resends a recording after it restarts, not a week later.
pub(crate) const SEEN_KEEP: usize = 100;
pub(crate) const SEEN_FOR: u64 = 7 * 24 * 3600;

/// One person's link.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Link {
    /// The token's SHA-256, hex. The token itself is never kept.
    pub(crate) hash: String,
    /// The agent they chose; their first when `None` or no longer theirs.
    #[serde(default)]
    pub(crate) agent: Option<String>,
    pub(crate) made: u64,
    /// When the ring was last heard from, and whether a test has come.
    #[serde(default)]
    pub(crate) heard: Option<u64>,
    #[serde(default)]
    pub(crate) tested: bool,
    /// The chat message that carried the link: (account, message id), to
    /// delete once it has been used.
    #[serde(default)]
    pub(crate) message: Option<(u32, u32)>,
    /// Deliveries seen, `(key, at)`, newest last.
    #[serde(default)]
    pub(crate) seen: Vec<(String, u64)>,
    /// Notes echoed and not yet walked to an end.
    #[serde(default)]
    pub(crate) pending: Vec<Pending>,
}

/// **A note echoed, waiting for its walk**: what a restart needs to record
/// it and walk it (#1023, LLD §4 step 9).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pending {
    pub(crate) echo: String,
    pub(crate) words: String,
    /// The echo's id on the account it was sent from: `agent`'s.
    pub(crate) local_id: u32,
    #[serde(default)]
    pub(crate) agent: String,
    /// When it was echoed: a note pending past `PENDING_FOR` is said to
    /// have been missed, not answered as if new.
    #[serde(default)]
    pub(crate) at: u64,
}

/// How long a pending note stays worth answering.
pub(crate) const PENDING_FOR: u64 = 6 * 3600;

pub(crate) fn store(home: &Path) -> vilago_core::json::Store<BTreeMap<String, Link>> {
    vilago_core::json::Store::new(home.join(FILE)).private()
}

/// A new token: 32 bytes from the kernel, as 64 lowercase hex digits.
pub(crate) fn token() -> Result<String> {
    vilago_core::hex::random(32).map_err(|e| anyhow::anyhow!("no randomness for a ring link: {e}"))
}

/// The token's SHA-256, as lowercase hex.
pub(crate) fn hash(token: &str) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(token.as_bytes())
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn is_token(t: &str) -> bool {
    t.len() == 64
        && t.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// **A new link for `person`** (Connect, New link): the token, once, for
/// the link message, and the old link message to delete, if there was one.
/// The chosen agent stays unless one is given; heard, tested and seen start
/// again, as for a new ring.
pub(crate) fn make(
    home: &Path,
    person: &HumanId,
    agent: Option<&AgentId>,
    now: u64,
) -> Result<(String, Option<(u32, u32)>)> {
    let t = token()?;
    let h = hash(&t);
    let gone = store(home).update(|all| {
        let was = all.remove(&person.0);
        all.insert(
            person.0.clone(),
            Link {
                hash: h,
                agent: agent
                    .map(|a| a.0.clone())
                    .or_else(|| was.as_ref().and_then(|w| w.agent.clone())),
                made: now,
                pending: was.as_ref().map(|w| w.pending.clone()).unwrap_or_default(),
                ..Link::default()
            },
        );
        was.and_then(|w| w.message)
    })?;
    Ok((t, gone))
}

/// **Whose link `token` is** (LLD §2): compared in constant time with every
/// person's hash, with no early exit. `None` for anything else, including a
/// string that is not a token at all.
pub(crate) fn resolve(home: &Path, token: &str) -> Option<(HumanId, Link)> {
    if !is_token(token) {
        return None;
    }
    let h = hash(token);
    let mut found = None;
    for (person, link) in store(home).load() {
        if vilago_core::same(h.as_bytes(), link.hash.as_bytes()) && found.is_none() {
            found = Some((HumanId(person), link));
        }
    }
    found
}

/// Disconnect: the link forgotten. Returns it, for its message to delete.
pub(crate) fn remove(home: &Path, person: &HumanId) -> Result<Option<Link>> {
    store(home).update(|all| all.remove(&person.0))
}

/// The agent notes go to; `false` when there is no link.
pub(crate) fn set_agent(home: &Path, person: &HumanId, agent: &AgentId) -> Result<bool> {
    store(home).update(|all| match all.get_mut(&person.0) {
        Some(l) => {
            l.agent = Some(agent.0.clone());
            true
        }
        None => false,
    })
}

pub(crate) fn set_message(
    home: &Path,
    person: &HumanId,
    message: Option<(u32, u32)>,
) -> Result<()> {
    store(home).update(|all| {
        if let Some(l) = all.get_mut(&person.0) {
            l.message = message;
        }
    })
}

/// A delivery's key as kept: its hash, whatever the app sent (the final
/// review's M9).
fn kept_key(key: &str) -> String {
    hash(key)[..32].to_string()
}

/// **Whether `key` is a delivery not seen before**, recording it if so:
/// under the store's lock, so two copies at once give one `true`.
pub(crate) fn seen(home: &Path, person: &HumanId, key: &str, now: u64) -> Result<bool> {
    let key = kept_key(key);
    store(home).update(|all| {
        let Some(l) = all.get_mut(&person.0) else {
            return true;
        };
        l.seen.retain(|(_, at)| now.saturating_sub(*at) <= SEEN_FOR);
        if l.seen.iter().any(|(k, _)| *k == key) {
            return false;
        }
        l.seen.push((key, now));
        let over = l.seen.len().saturating_sub(SEEN_KEEP);
        l.seen.drain(..over);
        true
    })
}

/// **A delivery forgotten** (the final review's I3): the note was not kept,
/// so the app's retry must be one.
pub(crate) fn unsee(home: &Path, person: &HumanId, key: &str) -> Result<()> {
    let key = kept_key(key);
    store(home).update(|all| {
        if let Some(l) = all.get_mut(&person.0) {
            l.seen.retain(|(k, _)| *k != key);
        }
    })
}

/// **The ring was heard from** (a note, or a test when `tested`): and the
/// link message, used now, handed back once to delete.
pub(crate) fn heard(
    home: &Path,
    person: &HumanId,
    now: u64,
    tested: bool,
) -> Result<Option<(u32, u32)>> {
    store(home).update(|all| {
        let l = all.get_mut(&person.0)?;
        l.heard = Some(now);
        l.tested |= tested;
        l.message.take()
    })
}

/// A note pending (`Some`) or walked (`None`), by its echo.
pub(crate) fn set_pending(
    home: &Path,
    person: &HumanId,
    note: Option<Pending>,
    echo: &str,
) -> Result<()> {
    store(home).update(|all| {
        if let Some(l) = all.get_mut(&person.0) {
            l.pending.retain(|p| p.echo != echo);
            l.pending.extend(note);
        }
    })
}

/// Every note pending, for a boot to walk: `(person, chosen agent, note)`.
pub(crate) fn all_pending(home: &Path) -> Vec<(HumanId, Option<String>, Pending)> {
    store(home)
        .load()
        .into_iter()
        .flat_map(|(person, l)| {
            let agent = l.agent.clone();
            l.pending
                .into_iter()
                .map(move |p| (HumanId(person.clone()), agent.clone(), p))
        })
        .collect()
}

pub(crate) fn of(home: &Path, person: &HumanId) -> Option<Link> {
    store(home).load().remove(&person.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    /// **A token resolves to its person, and nothing else does** (#1023,
    /// LLD §2): not a shorter one, not zeros, not nothing.
    #[test]
    fn a_token_resolves_to_its_person_and_nothing_else_does() {
        let home = vilago_core::test_support::scratch("pebble-link");
        let (t, _) = make(&home, &yuki(), None, 1).unwrap();
        assert_eq!(t.len(), 64);
        assert!(t
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
        make(&home, &HumanId("mia".into()), None, 1).unwrap();
        assert_eq!(resolve(&home, &t).map(|(p, _)| p), Some(yuki()));
        assert!(resolve(&home, &t[..63]).is_none());
        assert!(resolve(&home, &t.to_uppercase()).is_none());
        assert!(resolve(&home, &"0".repeat(64)).is_none());
        assert!(resolve(&home, "").is_none());
    }

    /// **Only the hash is kept, where only the harness reads it** (LLD §2).
    #[test]
    fn only_the_hash_is_kept_and_only_the_harness_reads_it() {
        let home = vilago_core::test_support::scratch("pebble-link-hash");
        let (t, _) = make(&home, &yuki(), None, 1).unwrap();
        let path = home.join(FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&t), "the token is on disk");
        assert!(text.contains(&hash(&t)));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// **A new link ends the old one; Disconnect ends both** (LLD §3): the
    /// old link message is handed back to delete, and the chosen agent
    /// stays.
    #[test]
    fn a_new_link_ends_the_old_one_and_disconnect_ends_both() {
        let home = vilago_core::test_support::scratch("pebble-link-renew");
        let (old, _) = make(&home, &yuki(), Some(&AgentId("j2".into())), 1).unwrap();
        set_message(&home, &yuki(), Some((3, 40))).unwrap();
        let (new, gone) = make(&home, &yuki(), None, 2).unwrap();
        assert_eq!(gone, Some((3, 40)));
        assert!(resolve(&home, &old).is_none());
        assert_eq!(
            resolve(&home, &new).unwrap().1.agent.as_deref(),
            Some("j2"),
            "the choice stays"
        );
        assert!(set_agent(&home, &yuki(), &AgentId("j1".into())).unwrap());
        assert_eq!(of(&home, &yuki()).unwrap().agent.as_deref(), Some("j1"));
        let removed = remove(&home, &yuki()).unwrap();
        assert!(removed.is_some());
        assert!(resolve(&home, &new).is_none());
        assert!(
            !set_agent(&home, &yuki(), &AgentId("j1".into())).unwrap(),
            "no link"
        );
    }

    /// **A delivery is seen once, for a week, and the list stays small**
    /// (LLD §4 step 7).
    #[test]
    fn a_delivery_is_seen_once_and_the_seen_list_is_bounded() {
        let home = vilago_core::test_support::scratch("pebble-link-seen");
        make(&home, &yuki(), None, 1).unwrap();
        assert!(seen(&home, &yuki(), "d1", 10).unwrap());
        assert!(!seen(&home, &yuki(), "d1", 11).unwrap(), "the app's resend");
        for n in 0..150 {
            seen(&home, &yuki(), &format!("k{n}"), 20).unwrap();
        }
        assert!(of(&home, &yuki()).unwrap().seen.len() <= SEEN_KEEP);
        assert!(
            seen(&home, &yuki(), "k149", 20 + SEEN_FOR + 1).unwrap(),
            "forgotten after a week"
        );
    }

    /// **A delivery is kept as a hash, and a note not kept can come again**
    /// (the final review's I3, M9).
    #[test]
    fn a_delivery_is_kept_as_a_hash_and_can_be_unseen() {
        let home = vilago_core::test_support::scratch("pebble-link-unseen");
        make(&home, &yuki(), None, 1).unwrap();
        let key = "d1".repeat(4000);
        assert!(seen(&home, &yuki(), &key, 10).unwrap());
        let kept = &of(&home, &yuki()).unwrap().seen[0].0;
        assert!(kept.len() <= 64 && !kept.contains("d1d1"), "{kept}");
        unsee(&home, &yuki(), &key).unwrap();
        assert!(
            seen(&home, &yuki(), &key, 11).unwrap(),
            "seen again after unsee"
        );
    }

    /// **Heard and tested are kept, and the link message comes back once to
    /// delete** (LLD §2, §4 step 6).
    #[test]
    fn hearing_hands_back_the_link_message_once() {
        let home = vilago_core::test_support::scratch("pebble-link-heard");
        make(&home, &yuki(), None, 1).unwrap();
        set_message(&home, &yuki(), Some((2, 9))).unwrap();
        assert_eq!(heard(&home, &yuki(), 50, true).unwrap(), Some((2, 9)));
        assert_eq!(heard(&home, &yuki(), 60, false).unwrap(), None);
        let l = of(&home, &yuki()).unwrap();
        assert_eq!(l.heard, Some(60));
        assert!(l.tested);
    }

    /// **A note is pending from its echo until its walk ends**: what a
    /// restart needs to record and walk it is kept, in the harness's own
    /// file.
    #[test]
    fn a_note_is_pending_until_its_walk_ends() {
        let home = vilago_core::test_support::scratch("pebble-link-pending");
        make(&home, &yuki(), Some(&AgentId("j2".into())), 1).unwrap();
        let p = Pending {
            echo: "<e1@x>".into(),
            words: "call me".into(),
            local_id: 7,
            agent: "j2".into(),
            at: 5,
        };
        set_pending(&home, &yuki(), Some(p.clone()), "<e1@x>").unwrap();
        assert_eq!(
            all_pending(&home),
            vec![(yuki(), Some("j2".to_string()), p)]
        );
        set_pending(&home, &yuki(), None, "<e1@x>").unwrap();
        assert!(all_pending(&home).is_empty());
    }
}
