//! **Whether what was said in one conversation may be put in front of a turn
//! in another** -- the crossing rule (#296).
//!
//! The rule: everybody who would read it in the destination already heard it
//! where it was said. Design: `docs/designs/2026-09-24-memory-and-awareness-lld.md`
//! §6 and §6a. It is `the-second-person.md` §8's rule for `my_tasks` and n-way
//! #129's for its elsewhere line (*"a 1:1 nudge lands in the agent's prompt and
//! comes straight back out of its mouth"*), stated once.
//!
//! **Two halves: who, and since when.** Membership now says who is in a
//! conversation now; a person who joined later never heard what was said
//! before -- Delta Chat sends a new member nothing earlier (ADR 0006) -- so a
//! line crosses only when it is also after the latest time everybody in the
//! destination is known to have been present ([`cutoff`]). Found reviewing
//! #292.
//!
//! Pure: dc-core is read by the harness, and what it reads is handed in here,
//! because a dc-core `Context` cannot be built in this crate's tests.

use crate::ids::HumanId;
use std::collections::{BTreeMap, BTreeSet};

/// Who would learn what is said in a conversation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Person {
    /// A person the registry knows -- or the owner of an agent that is present,
    /// because what an agent reads its person can learn.
    Human(HumanId),
    /// **Anybody else**: by their key, as `key:<fingerprint>` lowercased,
    /// when they have one, else by lowercased address. The registry dropping
    /// a contact it does not know is how an unadmitted friend in a group would
    /// read as nobody, and the owner's 1:1 would cross in front of them.
    Stranger(String),
}

/// Everybody in one conversation, the agent itself left out.
pub type People = BTreeSet<Person>;

/// The *who* half: true only when everybody in `to` is also in `from`.
pub fn may_cross(from: &People, to: &People) -> bool {
    to.is_subset(from)
}

/// **Who a member is, for the crossing rule** (#296): a person the registry
/// knows **by the member's key** (#655), the owner of an agent that is present
/// -- what an agent reads its person can learn -- or a stranger. **A
/// stranger with a key is that key** (deploy's review of #1194; before
/// visitors open): the address is the sender's to choose, so by address a
/// visitor writing from another stranger's would count as them, and what was
/// said in front of that stranger would cross to the visitor. By address only
/// with no key. A memory's audience records the same string (the harness's
/// `rooms::audience_among`, since #971 PR 4b; by address before it), so
/// [`people_at`] reads it back as the same stranger; one recorded by address
/// before then matches no keyed stranger, and crosses less, never more.
///
/// An agent is recognised by the key its account signs with too (D7).
///
/// The third arm is the one the harness's `humans_among` and `agents_among` do
/// not have: both drop a contact the registry does not know, and nothing keeps
/// one out of a group, so built from them an unadmitted friend would read as
/// nobody and the owner's 1:1 would cross in front of them.
///
/// Here rather than in the harness since #299, because `recall` in
/// `vilago-tools` asks the same question of a memory's audience.
pub fn person_of(registry: &crate::humans::Registry, key: Option<&str>, addr: &str) -> Person {
    if let Some(h) = registry.human_by_key(key) {
        Person::Human(h.id.clone())
    } else if let Some(i) = registry.instance_by_key(key) {
        Person::Human(i.human.clone())
    } else {
        let key: String = key
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_lowercase();
        if key.is_empty() {
            Person::Stranger(addr.trim().to_lowercase())
        } else {
            Person::Stranger(format!("key:{key}"))
        }
    }
}

/// Everybody a list of RECORDED addresses names, as the rule counts them
/// (#299): a memory's audience, which is written as addresses, or a stranger's key.
/// Read through `Registry::person_by_recorded_address` (#655), because the
/// audience was written from members presence had already admitted by key.
/// A stranger with a key is written as `key:<fingerprint>` (#971 PR 4b), which
/// no address matches, so it reads back as that stranger ([`person_of`]).
pub fn people_at(registry: &crate::humans::Registry, addrs: &[String]) -> People {
    addrs
        .iter()
        .map(|a| {
            if let Some(h) = registry.person_by_recorded_address(a) {
                Person::Human(h.id.clone())
            } else if let Some(i) = registry.instance_by_recorded_address(a) {
                Person::Human(i.human.clone())
            } else {
                Person::Stranger(a.trim().to_lowercase())
            }
        })
        .collect()
}

/// How far after the cutoff a line must be to count as after it. The two
/// times compared are a dc-core message timestamp and a timeline `at`, which
/// are not one clock read.
pub const MARGIN_SECS: i64 = 60;

/// What one account's copy of a conversation says about who arrived when.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Joined {
    /// Each person's newest `MemberAddedToGroup`, as a timestamp.
    pub added: BTreeMap<Person, i64>,
    /// The newest add whose contact could not be named. It says somebody
    /// arrived then without saying who, so it moves the cutoff for everybody.
    pub unnamed: Option<i64>,
    /// The oldest message this account holds. Somebody with no add message was
    /// there before this copy began, and the account cannot vouch for anything
    /// earlier than it.
    pub oldest: Option<i64>,
}

impl Joined {
    /// One message this account holds, oldest to newest or in any order.
    pub fn saw_message(&mut self, at: i64) {
        self.oldest = Some(self.oldest.map_or(at, |o| o.min(at)));
    }

    /// One `MemberAddedToGroup`: `who` is `None` when its contact did not
    /// resolve.
    pub fn saw_add(&mut self, who: Option<Person>, at: i64) {
        self.saw_message(at);
        match who {
            Some(p) => {
                let e = self.added.entry(p).or_insert(at);
                *e = (*e).max(at);
            }
            None => self.unnamed = Some(self.unnamed.map_or(at, |u| u.max(at))),
        }
    }
}

/// The *since when* half: the latest time from which everybody in `here` is
/// known to have been in the conversation `joined` describes.
///
/// Per person: their newest add, or the oldest message this account holds when
/// there is none. Then the latest of those, and never earlier than an add
/// nobody could name. A conversation this account holds nothing of vouches for
/// nothing.
pub fn cutoff(joined: &Joined, here: &People) -> i64 {
    let base = joined.oldest.unwrap_or(i64::MAX);
    let mut c = here
        .iter()
        .map(|p| joined.added.get(p).copied().unwrap_or(base))
        .max()
        .unwrap_or(base);
    if let Some(u) = joined.unnamed {
        c = c.max(u);
    }
    c
}

/// Whether a line said at `at` may cross, given the cutoff.
pub fn after_cutoff(at: i64, cutoff: i64) -> bool {
    at >= cutoff.saturating_add(MARGIN_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A memory's audience is read through the recorded address** (#655):
    /// written as addresses with no key, from members presence had admitted
    /// by key, it names a registered person as themselves.
    #[test]
    fn a_recorded_audience_names_the_people_it_was_written_from() {
        let mut r = crate::humans::Registry::default();
        let sam = r.add_human("sam", "Sam", "sam@x");
        r.note_key(&sam, "B0B0B0", "sam@x");
        assert_eq!(
            people_at(&r, &["sam@x".into(), "eve@x".into()]),
            [Person::Human(sam), Person::Stranger("eve@x".into())]
                .into_iter()
                .collect()
        );
    }

    fn h(id: &str) -> Person {
        Person::Human(HumanId(id.into()))
    }
    fn people(p: &[Person]) -> People {
        p.iter().cloned().collect()
    }

    /// With one person, every conversation an agent may be in holds only its
    /// owner, so everything crosses -- the rule costs nothing today.
    #[test]
    fn only_the_owner_everywhere_crosses_everything() {
        let yuki = people(&[h("yuki")]);
        assert!(may_cross(&yuki, &yuki));
    }

    #[test]
    fn the_owners_1to1_does_not_cross_into_a_group_with_sam_but_the_group_crosses_back() {
        let one_to_one = people(&[h("yuki")]);
        let group = people(&[h("yuki"), h("sam")]);
        assert!(!may_cross(&one_to_one, &group));
        assert!(may_cross(&group, &one_to_one));
    }

    /// The case the first draft missed: an unadmitted friend is somebody.
    #[test]
    fn a_stranger_in_the_destination_stops_the_crossing() {
        let one_to_one = people(&[h("yuki")]);
        let group = people(&[h("yuki"), Person::Stranger("friend@x".into())]);
        assert!(!may_cross(&one_to_one, &group));
    }

    /// Sam joined `from` at 1_000; a line before that was never heard by Sam.
    #[test]
    fn a_line_from_before_somebody_joined_does_not_cross_to_them() {
        let mut j = Joined::default();
        j.saw_message(100);
        j.saw_add(Some(h("sam")), 1_000);
        let here = people(&[h("yuki"), h("sam")]);
        let c = cutoff(&j, &here);
        assert_eq!(c, 1_000);
        assert!(!after_cutoff(500, c));
        assert!(after_cutoff(1_000 + MARGIN_SECS, c));
    }

    #[test]
    fn a_line_just_after_the_cutoff_counts_as_before_it() {
        assert!(!after_cutoff(1_030, 1_000));
    }

    /// Somebody with no add message was there before this account's copy
    /// began, which is as far back as the account can vouch for.
    #[test]
    fn with_no_add_message_the_oldest_message_held_is_the_cutoff() {
        let mut j = Joined::default();
        j.saw_message(300);
        j.saw_message(200);
        assert_eq!(cutoff(&j, &people(&[h("yuki")])), 200);
    }

    /// `deploy`'s note on #292: an add whose contact cannot be named would
    /// otherwise fall back to the oldest message and pass everything.
    #[test]
    fn an_add_nobody_can_name_moves_the_cutoff_for_everybody() {
        let mut j = Joined::default();
        j.saw_message(100);
        j.saw_add(None, 900);
        assert_eq!(cutoff(&j, &people(&[h("yuki")])), 900);
    }

    #[test]
    fn the_newest_add_of_a_person_counts() {
        let mut j = Joined::default();
        j.saw_add(Some(h("sam")), 400);
        j.saw_add(Some(h("sam")), 800);
        j.saw_add(Some(h("sam")), 600);
        assert_eq!(cutoff(&j, &people(&[h("sam")])), 800);
    }

    #[test]
    fn a_conversation_this_account_holds_nothing_of_vouches_for_nothing() {
        let c = cutoff(&Joined::default(), &people(&[h("yuki")]));
        assert!(!after_cutoff(i64::MAX - 1, c));
    }
}
