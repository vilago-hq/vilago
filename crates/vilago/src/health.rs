//! **Whether a provider's credential was last accepted** (#819), so Setup can
//! say "working" or "not signed in". See
//! `docs/designs/2026-10-05-provider-health-lld.md`.
//!
//! `provider-health.json` keeps, per provider entry and by whose it is, the
//! last CONCLUSIVE outcome: a turn the provider answered (`works: true`) or
//! one it refused with [`LoginRefused`] (`works: false`). For a saved OpenAI
//! key, pictures and call starts count too, including a 429 for exhausted
//! credit as a refusal (#2261). Any other failure --
//! a timeout, a 402, a context overflow -- says nothing about the credential
//! and is not recorded: "working" means the credential is accepted, not that
//! turns succeed. A passed sign-in or key check sets `true`; a renewal from
//! chat, which makes no model request, clears the entry back to unknown.
//!
//! Nothing here ever fails the caller. A store that cannot be written is said
//! once, and the turn, sign-in or renewal goes on as before.

use crate::once::say_once;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use vilago_core::HumanId;
use vilago_core::LoginRefused;

const FILE: &str = "provider-health.json";

/// Every provider entry's last known state, by whose it is.
///
/// **Two maps rather than one keyed by an owner string**, so "the install's,
/// shared by everyone who falls back to it" is in the type and not in a
/// sentinel a reader has to know about.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Health {
    /// The install's own providers (`config.toml`), by name.
    #[serde(default)]
    install: BTreeMap<String, Entry>,
    /// A person's own providers, by person id and then name.
    #[serde(default)]
    people: BTreeMap<String, BTreeMap<String, Entry>>,
}

/// A conclusive outcome, or a renewal's clear.
///
/// **A clear is kept, not removed**, because the in-flight check reads when
/// it happened: a refusal from a turn that began on the old token, before the
/// renewal, must not undo it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "lowercase")]
enum Entry {
    Seen(Seen),
    Cleared { at: u64 },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Seen {
    works: bool,
    /// When `works` last CHANGED, in Unix seconds -- not the last turn.
    since: u64,
    /// When the credential was last re-established: a sign-in or key check
    /// passed, or a renewal cleared it (carried in by the first answer after
    /// it). The in-flight check reads this and nothing else (#839).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checked: Option<u64>,
    /// The refusal's text, when `works` is false. For the log; never in the
    /// facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

/// Whose provider entry: [`crate::providers::Chosen::paid_by`].
#[derive(Clone, Copy, Debug)]
pub(crate) enum Whose<'a> {
    /// The install's, from `config.toml`.
    Install,
    /// That person's own.
    Person(&'a HumanId),
}

impl<'a> Whose<'a> {
    pub(crate) fn of(paid_by: Option<&'a HumanId>) -> Whose<'a> {
        paid_by.map_or(Whose::Install, Whose::Person)
    }

    /// For the log: "yuki's", or "the install's".
    fn says(self) -> String {
        match self {
            Whose::Install => "the install's".to_string(),
            Whose::Person(h) => format!("{}'s", h.0),
        }
    }
}

/// What a turn said about its provider's credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The provider answered.
    Accepted,
    /// The provider refused the credential, with its words.
    Refused(String),
}

impl Outcome {
    /// **Only the conclusive ones**: `Ok`, or an error carrying
    /// [`LoginRefused`] (which survives `.context(...)`). Anything else is
    /// `None` and records nothing.
    pub(crate) fn of<T>(r: &anyhow::Result<T>) -> Option<Outcome> {
        match r {
            Ok(_) => Some(Outcome::Accepted),
            Err(e) => e
                .downcast_ref::<LoginRefused>()
                .map(|l| Outcome::Refused(l.0.clone())),
        }
    }
}

fn store(home: &Path) -> vilago_core::json::Store<Health> {
    vilago_core::json::Store::new(home.join(FILE))
}

impl Health {
    pub(crate) fn load(home: &Path) -> Health {
        store(home).load()
    }

    fn entry(&self, whose: Whose<'_>, name: &str) -> Option<&Entry> {
        match whose {
            Whose::Install => self.install.get(name),
            Whose::Person(h) => self.people.get(&h.0)?.get(name),
        }
    }

    fn entries(&mut self, whose: Whose<'_>) -> &mut BTreeMap<String, Entry> {
        match whose {
            Whose::Install => &mut self.install,
            Whose::Person(h) => self.people.entry(h.0.clone()).or_default(),
        }
    }

    /// What the facts say: `Some(true)`, `Some(false)`, or `None` for no
    /// entry or a cleared one.
    pub(crate) fn works(&self, whose: Whose<'_>, name: &str) -> Option<bool> {
        match self.entry(whose, name)? {
            Entry::Seen(s) => Some(s.works),
            Entry::Cleared { .. } => None,
        }
    }
}

/// What `entry` becomes after a turn that began at `began` ended at `now` with
/// `outcome`, or `None` when it stays as it is.
///
/// **`since` moves only when `works` changes.** A refusal is dropped only
/// when the credential was **re-established** at or after the turn began -- a
/// passed check (`checked`), or a renewal's clear -- because that turn ran on
/// the credential before it. **Not a turn's answer**: a turn flipping it to
/// true says nothing about the credential a turn begun the same second ran on
/// (#839, j3: the end-to-end test failed 5 of 12 runs when `since` counted).
/// So a clear's time is carried into `checked` by the first answer after it,
/// and a refusal begun before the renewal is still dropped after that answer.
fn after_turn(entry: Option<&Entry>, began: u64, now: u64, outcome: &Outcome) -> Option<Entry> {
    match (entry, outcome) {
        (Some(Entry::Seen(s)), Outcome::Accepted) if s.works => None,
        (Some(Entry::Cleared { at }), Outcome::Accepted) => Some(Entry::Seen(Seen {
            works: true,
            since: now,
            checked: Some(*at),
            reason: None,
        })),
        (_, Outcome::Accepted) => Some(Entry::Seen(Seen {
            works: true,
            since: now,
            checked: None,
            reason: None,
        })),
        (Some(Entry::Cleared { at }), Outcome::Refused(_)) if *at >= began => None,
        (Some(Entry::Seen(s)), Outcome::Refused(_))
            if s.works && s.checked.is_some_and(|c| c >= began) =>
        {
            None
        }
        (Some(Entry::Seen(s)), Outcome::Refused(why)) if !s.works => {
            (s.reason.as_deref() != Some(why)).then(|| {
                Entry::Seen(Seen {
                    reason: Some(why.clone()),
                    ..s.clone()
                })
            })
        }
        (_, Outcome::Refused(why)) => Some(Entry::Seen(Seen {
            works: false,
            since: now,
            checked: None,
            reason: Some(why.clone()),
        })),
    }
}

/// **Record a turn's outcome** for `whose`'s `name`, from `take_turn`.
///
/// Reads without the lock first: in the steady state -- a working provider
/// answering again -- nothing changes, and that costs a read and no lock.
pub(crate) fn record(
    home: &Path,
    whose: Whose<'_>,
    name: &str,
    began: u64,
    now: u64,
    outcome: &Outcome,
) {
    let h = Health::load(home);
    let was = h.entry(whose, name);
    if after_turn(was, began, now, outcome).is_none() {
        let already_refused = matches!(was, Some(Entry::Seen(s)) if !s.works);
        if matches!(outcome, Outcome::Refused(_)) && !already_refused {
            // Said each time, not once per process: each is its own event,
            // and it is rare -- a credential replaced while a turn was out.
            println!(
                "vilago: {name} ({}) was refused by a turn that began before its \
                 credential was re-established; kept as it is",
                whose.says()
            );
        }
        return;
    }
    let changed = store(home).update(|h| {
        let was = h.entry(whose, name).cloned();
        let next = after_turn(was.as_ref(), began, now, outcome)?;
        h.entries(whose).insert(name.to_string(), next.clone());
        Some((was, next))
    });
    match changed {
        Ok(Some((was, Entry::Seen(s)))) => {
            let flipped = !matches!(was, Some(Entry::Seen(ref w)) if w.works == s.works);
            if flipped && s.works {
                println!("vilago: {name} ({}) works", whose.says());
            } else if flipped {
                println!(
                    "vilago: {name} ({}) is refused: {}",
                    whose.says(),
                    s.reason.as_deref().unwrap_or("")
                );
            }
        }
        Ok(_) => {}
        Err(e) => say_once(
            home,
            format!(
                "vilago: whether {name} ({}) works was not recorded: {e:#}",
                whose.says()
            ),
        ),
    }
}

/// **A sign-in or key check passed** for `whose`'s `name` at `now`: the check
/// made a real request, so the credential works. Stamps `checked`, which the
/// in-flight check reads, even when it already said so.
pub(crate) fn checked(home: &Path, whose: Whose<'_>, name: &str, now: u64) {
    let r = store(home).update(|h| {
        let entries = h.entries(whose);
        let next = match entries.get(name) {
            Some(Entry::Seen(s)) if s.works => Seen {
                checked: Some(now),
                ..s.clone()
            },
            _ => Seen {
                works: true,
                since: now,
                checked: Some(now),
                reason: None,
            },
        };
        entries.insert(name.to_string(), Entry::Seen(next));
    });
    match r {
        Ok(()) => println!("vilago: {name} ({}) passed its check", whose.says()),
        Err(e) => say_once(
            home,
            format!(
                "vilago: {name} ({})'s passed check was not recorded: {e:#}",
                whose.says()
            ),
        ),
    }
    // **And its hold, if it had one** (#957 PR 2): a key or login checked in
    // Setup is the entry changed.
    crate::holds::release_now(home, whose, &[name.to_string()]);
}

/// **A renewal from chat succeeded** for `whose`'s `names` -- every entry on
/// the renewed token file. Back to unknown, not to working: the renewal
/// exchanged a code for a token and asked no model anything.
pub(crate) fn clear(home: &Path, whose: Whose<'_>, names: &[String], now: u64) {
    let r = store(home).update(|h| {
        let entries = h.entries(whose);
        for n in names {
            entries.insert(n.clone(), Entry::Cleared { at: now });
        }
    });
    match r {
        Ok(()) => println!(
            "vilago: {} ({}) renewed; unknown until its next turn",
            names.join(", "),
            whose.says()
        ),
        Err(e) => say_once(
            home,
            format!(
                "vilago: the renewal of {} ({}) was not recorded: {e:#}",
                names.join(", "),
                whose.says()
            ),
        ),
    }
    // **And their holds** (#957 PR 2): a renewal is the login renewed.
    crate::holds::release_now(home, whose, names);
}

/// **The provider is gone**: drop its entry, so one added again by the same
/// name does not inherit it.
// Reached from `ChatProviders::remove`, which nothing outside tests calls yet.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn forget(home: &Path, whose: Whose<'_>, name: &str) {
    let r = store(home).update(|h| {
        h.entries(whose).remove(name);
        if let Whose::Person(p) = whose {
            if h.people.get(&p.0).is_some_and(BTreeMap::is_empty) {
                h.people.remove(&p.0);
            }
        }
    });
    if let Err(e) = r {
        say_once(
            home,
            format!("vilago: {name} ({}) was not forgotten: {e:#}", whose.says()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn refused() -> Outcome {
        Outcome::Refused("Failed to authenticate. API Error: 401".into())
    }

    fn seen(home: &Path, whose: Whose<'_>, name: &str) -> Option<Seen> {
        match Health::load(home).entry(whose, name)? {
            Entry::Seen(s) => Some(s.clone()),
            Entry::Cleared { .. } => None,
        }
    }

    /// **Only `Ok` and `LoginRefused` are conclusive**, and a refusal is
    /// found through `.context(...)`.
    #[test]
    fn only_an_answer_and_a_refused_login_are_conclusive() {
        let ok: anyhow::Result<()> = Ok(());
        assert_eq!(Outcome::of(&ok), Some(Outcome::Accepted));
        let refused: anyhow::Result<()> =
            Err(anyhow::Error::new(LoginRefused("401".into())).context("the turn"));
        assert_eq!(Outcome::of(&refused), Some(Outcome::Refused("401".into())));
        let timeout: anyhow::Result<()> = Err(anyhow::anyhow!("timeout"));
        assert_eq!(Outcome::of(&timeout), None);
    }

    /// **`since` moves only when `works` changes** (test 1). The mutant that
    /// always stores `since: now` fails the second assertion.
    #[test]
    fn since_moves_only_when_works_changes() {
        let home = vilago_core::test_support::scratch("health-since");
        let j = yuki();
        record(
            &home,
            Whose::Person(&j),
            "claude-yuki",
            90,
            100,
            &Outcome::Accepted,
        );
        assert_eq!(
            seen(&home, Whose::Person(&j), "claude-yuki").unwrap().since,
            100
        );
        record(
            &home,
            Whose::Person(&j),
            "claude-yuki",
            190,
            200,
            &Outcome::Accepted,
        );
        let s = seen(&home, Whose::Person(&j), "claude-yuki").unwrap();
        assert!(s.works);
        assert_eq!(s.since, 100, "a second answer is not a change");
    }

    /// **A refusal records false with its reason, and an answer flips it
    /// back**, `since` moving both times (test 2).
    #[test]
    fn a_refusal_and_an_answer_flip_it() {
        let home = vilago_core::test_support::scratch("health-flip");
        let j = yuki();
        let w = Whose::Person(&j);
        record(&home, w, "claude-yuki", 90, 100, &Outcome::Accepted);
        record(&home, w, "claude-yuki", 190, 200, &refused());
        let s = seen(&home, w, "claude-yuki").unwrap();
        assert!(!s.works);
        assert_eq!(s.since, 200);
        assert_eq!(
            s.reason.as_deref(),
            Some("Failed to authenticate. API Error: 401")
        );
        record(&home, w, "claude-yuki", 290, 300, &Outcome::Accepted);
        let s = seen(&home, w, "claude-yuki").unwrap();
        assert!(s.works);
        assert_eq!(s.since, 300);
        assert_eq!(s.reason, None);
        assert_eq!(Health::load(&home).works(w, "claude-yuki"), Some(true));
    }

    /// **The install's provider is one entry, and a person's is theirs**
    /// (test 4): the same name under each does not collide.
    #[test]
    fn the_installs_entry_is_not_a_persons() {
        let home = vilago_core::test_support::scratch("health-whose");
        let j = yuki();
        record(&home, Whose::Install, "claude", 90, 100, &refused());
        record(
            &home,
            Whose::Person(&j),
            "claude",
            90,
            100,
            &Outcome::Accepted,
        );
        let h = Health::load(&home);
        assert_eq!(h.works(Whose::Install, "claude"), Some(false));
        assert_eq!(h.works(Whose::Person(&j), "claude"), Some(true));
        assert_eq!(
            h.works(Whose::Person(&HumanId("ana".into())), "claude"),
            None
        );
    }

    /// **A refusal from a turn that began before the credential was
    /// re-established is dropped** (test 8, with round 2's case): a check
    /// passed while the row already said working still counts.
    #[test]
    fn a_refusal_from_before_a_sign_in_is_ignored() {
        let home = vilago_core::test_support::scratch("health-inflight");
        let j = yuki();
        let w = Whose::Person(&j);
        // Refused, then signed in again at 150: a turn begun at 120 is stale.
        record(&home, w, "a", 90, 100, &refused());
        checked(&home, w, "a", 150);
        record(&home, w, "a", 120, 160, &refused());
        assert_eq!(Health::load(&home).works(w, "a"), Some(true));
        // ...and one begun at 200 is not.
        record(&home, w, "a", 200, 210, &refused());
        assert_eq!(Health::load(&home).works(w, "a"), Some(false));

        // Round 2: working since 100, key replaced at 150 while it still
        // said working; a turn begun at 120 on the old key is stale.
        record(&home, w, "b", 90, 100, &Outcome::Accepted);
        checked(&home, w, "b", 150);
        let s = seen(&home, w, "b").unwrap();
        assert_eq!(
            (s.since, s.checked),
            (100, Some(150)),
            "a check is not a change"
        );
        record(&home, w, "b", 120, 160, &refused());
        assert_eq!(Health::load(&home).works(w, "b"), Some(true));

        // Cleared by a renewal at 150: a turn begun at 120 is stale, and
        // leaves it unknown rather than refused.
        record(&home, w, "c", 90, 100, &refused());
        clear(&home, w, &["c".to_string()], 150);
        record(&home, w, "c", 120, 160, &refused());
        assert_eq!(Health::load(&home).works(w, "c"), None);
        record(&home, w, "c", 200, 210, &refused());
        assert_eq!(Health::load(&home).works(w, "c"), Some(false));
    }

    /// **A turn's answer is not a re-established credential** (#839, j3):
    /// answered at 100, then a turn begun at 100 is refused -- that refusal
    /// stands. The mutant that keeps `since` in the guard fails it.
    #[test]
    fn an_answer_in_the_same_second_does_not_hide_a_refusal() {
        let home = vilago_core::test_support::scratch("health-same-second");
        let j = yuki();
        let w = Whose::Person(&j);
        record(&home, w, "a", 90, 100, &Outcome::Accepted);
        record(&home, w, "a", 100, 101, &refused());
        assert_eq!(Health::load(&home).works(w, "a"), Some(false));
    }

    /// **A renewal's clear is carried past the first answer** (#839): cleared
    /// at 150, answered at 160, and a turn begun at 120 on the old token is
    /// still stale.
    #[test]
    fn a_clear_is_carried_past_the_first_answer() {
        let home = vilago_core::test_support::scratch("health-carried");
        let j = yuki();
        let w = Whose::Person(&j);
        record(&home, w, "a", 90, 100, &refused());
        clear(&home, w, &["a".to_string()], 150);
        record(&home, w, "a", 155, 160, &Outcome::Accepted);
        assert_eq!(seen(&home, w, "a").unwrap().checked, Some(150));
        record(&home, w, "a", 120, 170, &refused());
        assert_eq!(Health::load(&home).works(w, "a"), Some(true));
    }

    /// **A passed check sets true without a turn** (test 6), from refused
    /// and from nothing.
    #[test]
    fn a_passed_check_sets_true() {
        let home = vilago_core::test_support::scratch("health-checked");
        let j = yuki();
        let w = Whose::Person(&j);
        record(&home, w, "a", 90, 100, &refused());
        checked(&home, w, "a", 150);
        let s = seen(&home, w, "a").unwrap();
        assert!(s.works);
        assert_eq!(s.since, 150);
        assert_eq!(s.reason, None);
        checked(&home, w, "fresh", 150);
        assert_eq!(Health::load(&home).works(w, "fresh"), Some(true));
    }

    /// **A renewal clears every name it is given to unknown** (test 7's
    /// store half; the renewal half is in `renewal.rs`).
    #[test]
    fn a_renewal_clears_to_unknown() {
        let home = vilago_core::test_support::scratch("health-clear");
        record(&home, Whose::Install, "claude", 90, 100, &refused());
        record(&home, Whose::Install, "claude-opus", 90, 100, &refused());
        record(&home, Whose::Install, "other", 90, 100, &refused());
        clear(
            &home,
            Whose::Install,
            &["claude".to_string(), "claude-opus".to_string()],
            150,
        );
        let h = Health::load(&home);
        assert_eq!(h.works(Whose::Install, "claude"), None);
        assert_eq!(h.works(Whose::Install, "claude-opus"), None);
        assert_eq!(h.works(Whose::Install, "other"), Some(false));
    }

    /// **`forget` drops the entry** (test 9).
    #[test]
    fn a_forgotten_provider_is_unknown() {
        let home = vilago_core::test_support::scratch("health-forget");
        let j = yuki();
        record(&home, Whose::Person(&j), "a", 90, 100, &refused());
        forget(&home, Whose::Person(&j), "a");
        let h = Health::load(&home);
        assert_eq!(h.works(Whose::Person(&j), "a"), None);
        assert!(h.people.is_empty(), "{h:?}");
    }

    /// **A store that cannot be written does not panic or fail anything**
    /// (test 11's store half): the path is a directory.
    #[test]
    fn a_store_that_cannot_be_written_is_said_not_raised() {
        let home = vilago_core::test_support::scratch("health-unwritable");
        std::fs::create_dir_all(home.join(FILE)).unwrap();
        record(&home, Whose::Install, "claude", 90, 100, &refused());
        checked(&home, Whose::Install, "claude", 150);
        clear(&home, Whose::Install, &["claude".to_string()], 160);
        assert_eq!(Health::load(&home).works(Whose::Install, "claude"), None);
    }

    /// **A login renewed, or a key replaced in Setup, releases the hold at
    /// once** (#957 PR 2, LLD "Releasing"): where health is cleared today.
    #[test]
    fn a_renewal_or_a_new_key_releases_the_hold() {
        let home = vilago_core::test_support::scratch("health-releases");
        let e = crate::holds::Entry {
            paid_by: None,
            name: "cc".into(),
        };
        let r = vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: Some(10_000),
            raw: "x".into(),
        };
        crate::holds::record(&home, &e, Err(&r), 100);
        clear(&home, Whose::Install, &["cc".to_string()], 200);
        assert_eq!(crate::holds::take_due(&home, 200).len(), 1, "renewal");
        crate::holds::record(&home, &e, Err(&r), 300);
        checked(&home, Whose::Install, "cc", 400);
        assert_eq!(
            crate::holds::take_due(&home, 400).len(),
            1,
            "a key checked in Setup"
        );
    }
}
