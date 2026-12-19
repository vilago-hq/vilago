//! Identifiers.
//!
//! Two rules are encoded in the types rather than remembered:
//!
//! **Every id is keyed by human, from the first commit.** v1 has exactly one
//! human, and partitioning between humans is deliberately not enforced yet
//! (`docs/product-brief.md`). But retrofitting a tenancy key into every table,
//! path and id is the worst refactor in this class of system — n-way had to do
//! it, replacing a boolean "is this the owner" with a registry after the fact.
//! Adding the field now costs nothing.
//!
//! **A dc-core id means nothing without the account it came from.** Chat ids
//! and contact ids are per-account; the same number is a different thing on a
//! different account. n-way records the dangerous shape: a lookup on one
//! account feeding an operation on another — it read a contact off the owner's
//! account and used it on the caller's, so every participant's first group died
//! with `contact Contact#17 not found`. Here the account is *inside* the id, so
//! that mistake does not compile.

use serde::{Deserialize, Serialize};
use std::fmt;

/// The person an instance belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct HumanId(pub String);

/// An agent *definition* — the name of a persona, not a running thing.
/// A definition is a template; an instance is a contact. n-way records these
/// two being conflated repeatedly, including by code working on the code that
/// depends on the distinction.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AgentId(pub String);

/// One human's running copy of one definition: an account, a workspace, a
/// memory. This is what takes a turn.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InstanceKey {
    pub human: HumanId,
    pub agent: AgentId,
}

impl InstanceKey {
    pub fn new(human: &str, agent: &str) -> Self {
        Self {
            human: HumanId(human.into()),
            agent: AgentId(agent.into()),
        }
    }
}

impl fmt::Display for InstanceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.human.0, self.agent.0)
    }
}

/// A dc-core account id. Newtyped so it cannot be mixed with a chat id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AccountId(pub u32);

/// A chat, qualified by the account it was read on. **The account is part of
/// the identity**, which is what makes the cross-account misuse uncompilable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChatKey {
    pub account: AccountId,
    pub chat: u32,
}

impl ChatKey {
    pub fn new(account: AccountId, chat: u32) -> Self {
        Self { account, chat }
    }
}

impl fmt::Display for ChatKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "acct{}/chat{}", self.account.0, self.chat)
    }
}

/// A conversation: the harness's own name for a room, stable across the
/// accounts that observe it. Derived from dc-core's `grpid` where there is one
/// — which, unlike over JSON-RPC, is a plain field read (see
/// `docs/spikes/2026-09-12-dccore-linked.md`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ConvId(pub String);

impl ConvId {
    /// **The conversation a task between two people belongs to** (#1022 PR 6,
    /// LLD §1): `pair:<a>|<b>`, the ids sorted. No chat, card or member list
    /// is ever named so, so an older build, which judges a row by its origin,
    /// shows a pair's row to nobody but its parties (LLD §8).
    pub fn between(a: &HumanId, b: &HumanId) -> Self {
        let (lo, hi) = if a.0 <= b.0 { (a, b) } else { (b, a) };
        ConvId(format!("pair:{}|{}", lo.0, hi.0))
    }

    /// The two people of a [`ConvId::between`], or `None` for any other.
    pub fn people(&self) -> Option<(&str, &str)> {
        self.0.strip_prefix("pair:")?.split_once('|')
    }

    /// **A group's grpid**, or `None` for a one-to-one or a pair (#971 §2):
    /// what a visitor's record names.
    pub fn group(&self) -> Option<&str> {
        (!self.is_direct() && self.people().is_none() && !self.0.is_empty()).then_some(&self.0)
    }

    /// A group's conversation id is its grpid. Empty grpid means dc-core does
    /// not consider it an encrypted group, which n-way's agents never meet:
    /// key-contacts cannot be added to unencrypted chats.
    pub fn from_grpid(grpid: &str) -> Option<Self> {
        (!grpid.is_empty()).then(|| ConvId(grpid.to_string()))
    }

    /// A 1:1 has no grpid, so it is named by the pair of addresses, ordered so
    /// both sides derive the same string.
    pub fn direct(a: &str, b: &str) -> Self {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        ConvId(format!("d:{lo}|{hi}"))
    }

    /// Whether this names a one-to-one rather than a group.
    ///
    /// The wire format is `d:` plus two addresses; nothing outside this type
    /// should have to know that, and six call sites had open-coded it.
    pub fn is_direct(&self) -> bool {
        self.0.starts_with("d:")
    }

    /// The two addresses of a one-to-one, ordered, **or `None` for anything
    /// else** — a group, or a `d:`-prefixed string that is not a pair at all.
    ///
    /// The `None` for a malformed `d:` is load-bearing: a caller must fall back
    /// to the grpid walk rather than treat it as a direct conversation it
    /// cannot resolve, which would make the conversation unreachable.
    pub fn pair(&self) -> Option<(&str, &str)> {
        self.0.strip_prefix("d:")?.split_once('|')
    }

    /// Safe as a single path segment.
    ///
    /// **A group can't name another conversation's place** (#1134's review,
    /// M9; Yuki, 2026-10-23). A group's id is whatever 11 to 32 URL-safe
    /// characters its maker's client chose, so one could read as a pair's
    /// slug (`pair_...`) or a short one-to-one's (`d_...`), and share its
    /// timeline, Board card, sessions and folders. Such a group's slug starts
    /// `g.`: a `.` is in no other slug and in no group's id. Both installs
    /// were counted first, and neither had one.
    pub fn slug(&self) -> String {
        let s: String = self
            .0
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if self.group().is_some() && (s.starts_with("d_") || s.starts_with("pair_")) {
            format!("g.{s}")
        } else {
            s
        }
    }
}

impl fmt::Display for ConvId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_path_is_per_human() {
        let a = InstanceKey::new("yuki", "j3");
        let b = InstanceKey::new("sam", "j3");
        assert_eq!(a.path(), "h/yuki/j3");
        assert_ne!(a.path(), b.path(), "same definition, two humans, two paths");
    }

    #[test]
    fn a_chat_key_carries_its_account() {
        // The same dc-core number on two accounts is two different chats. If
        // these compared equal, the n-way bug this type exists to prevent
        // would be reachable again.
        let on_a = ChatKey::new(AccountId(1), 12);
        let on_b = ChatKey::new(AccountId(2), 12);
        assert_ne!(on_a, on_b);
    }

    #[test]
    fn direct_conv_id_is_order_independent() {
        assert_eq!(ConvId::direct("a@x", "b@y"), ConvId::direct("b@y", "a@x"));
    }

    #[test]
    fn an_empty_grpid_is_not_a_conversation() {
        assert!(ConvId::from_grpid("").is_none());
        assert!(ConvId::from_grpid("abc").is_some());
    }

    /// **A group can't name another conversation's place** (#1134's review,
    /// M9; Yuki, 2026-10-23): dc-core takes any 11 to 32 URL-safe characters
    /// as a group's id, so one made to read `pair_sam_yuki`, or a short
    /// one-to-one's `d_...`, slugged as that pair or that chat. Such a
    /// group's slug is marked; every other is as it was.
    #[test]
    fn a_group_cant_name_another_conversations_place() {
        let pair = ConvId::between(&HumanId("yuki".into()), &HumanId("sam".into()));
        let direct = ConvId::direct("a@x.io", "b@y.io");
        assert_eq!(pair.slug(), "pair_sam_yuki");
        assert_eq!(direct.slug(), "d_a_x_io_b_y_io");
        for (group, other) in [("pair_sam_yuki", &pair), ("d_a_x_io_b_y_io", &direct)] {
            let g = ConvId(group.into());
            assert_ne!(g.slug(), other.slug(), "{group}");
            assert!(!g.slug().contains('/'), "{group}");
        }
        assert_eq!(ConvId("Ab3_x-Yz9QrS".into()).slug(), "Ab3_x-Yz9QrS");
        assert_eq!(ConvId("planned".into()).slug(), "planned");
    }

    #[test]
    fn a_slug_is_one_path_segment() {
        let s = ConvId("d:a@x|b@y".into()).slug();
        assert!(
            !s.contains('/') && !s.contains('|') && !s.contains('@'),
            "got {s}"
        );
    }

    #[test]
    fn a_group_is_neither_a_one_to_one_nor_a_pair() {
        assert_eq!(ConvId("Gr0up1d".into()).group(), Some("Gr0up1d"));
        assert_eq!(ConvId::direct("a@x", "b@x").group(), None);
        assert_eq!(
            ConvId::between(&HumanId("a".into()), &HumanId("b".into())).group(),
            None
        );
        assert_eq!(ConvId(String::new()).group(), None);
    }
}
