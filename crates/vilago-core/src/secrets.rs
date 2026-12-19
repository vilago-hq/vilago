//! Credentials for the things an agent's commands reach, resolved per instance.
//!
//! **Per instance FIRST, then the install's.** All four agents share one today
//! and that is a deliberate starting point, not the shape: separate GitHub
//! accounts mean an email, a second factor and (in an organisation) a paid seat
//! each, which is more friction than the product can carry at install time.
//!
//! What makes that reversible is that the LOOKUP is per instance from the
//! start. Going from one credential to one per agent is writing more files, not
//! changing any call site -- and a single `GH_TOKEN` in the environment file, or
//! one global key in `config.toml`, would have made it a refactor instead.
//!
//! ## What a shared credential actually costs
//!
//! **A tool grant is not a wall against an agent that has `run`.** An agent
//! refused `gh` by the registry can reach the same endpoint with `curl` and the
//! same token. So the registry grant is what keeps a well-behaved agent in its
//! lane, and the credential's OWN scope is the only thing that holds when one
//! is not. With a shared credential every agent's reach is the credential's
//! reach, whatever their definition says.
//!
//! That is a reason to scope the credential narrowly, not a reason the shape is
//! wrong -- and it is why this file resolves per instance even while there is
//! one file to find.

use crate::ids::InstanceKey;
use std::path::{Path, PathBuf};

/// Where an instance's own credentials live, beside its memory and definition.
pub fn dir_for(home: &Path, key: &InstanceKey) -> PathBuf {
    home.join(key.path()).join("secrets")
}

/// The install-wide credentials, shared by every instance that has none of its
/// own.
pub fn shared_dir(home: &Path) -> PathBuf {
    home.join("secrets")
}

/// One named credential for one instance, or nothing.
///
/// **Never returns an error, and never logs the value.** A missing credential
/// is an ordinary state -- most installs have no GitHub token -- and the caller
/// decides what to do without it. The value is a secret, so nothing here writes
/// it anywhere; where it was looked for is safe to say and is what a person
/// needs.
///
/// Trimmed, because a file written by `echo` or an editor ends in a newline and
/// a bearer token with a newline in it is rejected with an authentication error
/// that says nothing about why. Empty after trimming counts as absent: a
/// touched-but-unwritten file is somebody who has not finished, not somebody
/// who meant the empty string.
pub fn find(home: &Path, key: &InstanceKey, name: &str) -> Option<String> {
    for p in [dir_for(home, key).join(name), shared_dir(home).join(name)] {
        if let Ok(raw) = std::fs::read_to_string(&p) {
            let v = raw.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Where `find` looked, for a message to a person. Values are never included.
pub fn looked_in(home: &Path, key: &InstanceKey, name: &str) -> String {
    format!(
        "{} or {}",
        dir_for(home, key).join(name).display(),
        shared_dir(home).join(name).display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        crate::test_support::scratch("vilagosec")
    }

    fn write(p: PathBuf, v: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, v).unwrap();
    }

    /// The property that keeps one-credential-for-now from being a one-way
    /// door: the lookup is per instance already, so splitting later is writing
    /// files rather than changing call sites.
    #[test]
    fn an_instances_own_credential_wins_over_the_shared_one() {
        let (h, k) = (home(), InstanceKey::new("yuki", "j1"));
        write(shared_dir(&h).join("github"), "shared-token\n");
        assert_eq!(find(&h, &k, "github").as_deref(), Some("shared-token"));

        write(dir_for(&h, &k).join("github"), "j1-token\n");
        assert_eq!(find(&h, &k, "github").as_deref(), Some("j1-token"));
        // And another agent still gets the shared one.
        assert_eq!(
            find(&h, &InstanceKey::new("yuki", "j2"), "github").as_deref(),
            Some("shared-token")
        );
    }

    #[test]
    fn a_missing_credential_is_an_ordinary_state_and_not_an_error() {
        assert!(find(&home(), &InstanceKey::new("yuki", "j1"), "github").is_none());
    }

    /// A touched-but-unwritten file is somebody who has not finished, not
    /// somebody who meant the empty string -- and an empty bearer token fails
    /// with an authentication error that says nothing about why.
    #[test]
    fn a_blank_credential_counts_as_absent_and_falls_through() {
        let (h, k) = (home(), InstanceKey::new("yuki", "j1"));
        write(dir_for(&h, &k).join("github"), "   \n");
        write(shared_dir(&h).join("github"), "shared-token\n");
        assert_eq!(find(&h, &k, "github").as_deref(), Some("shared-token"));
    }

    #[test]
    fn a_trailing_newline_is_not_part_of_the_credential() {
        let (h, k) = (home(), InstanceKey::new("yuki", "j1"));
        write(shared_dir(&h).join("github"), "ghp_abc123\n");
        assert_eq!(find(&h, &k, "github").as_deref(), Some("ghp_abc123"));
    }

    /// Errors and logs name where we looked, never what we found.
    #[test]
    fn where_we_looked_is_sayable_and_carries_no_value() {
        let (h, k) = (home(), InstanceKey::new("yuki", "j1"));
        write(shared_dir(&h).join("github"), "ghp_secret\n");
        let said = looked_in(&h, &k, "github");
        assert!(!said.contains("ghp_secret"));
        assert!(said.contains("h/yuki/j1/secrets/github"), "{said}");
    }
}

/// A credential, which `{:?}` renders as `Secret(redacted)` and never as itself.
///
/// **It exists to make the mistake un-typeable rather than to be remembered.**
/// Almost every type in this workspace gets `Debug` from a derive, and a
/// derived `Debug` on a struct holding a bare `String` credential writes that
/// credential into whatever is being formatted — a log line, a panic message,
/// an `assert_eq!` failure, an `anyhow` context. No call site did, which is the
/// point: the guard has to hold for the line somebody writes next year, and a
/// comment asking them not to would not.
///
/// **It lives in core so that every crate can use one type.** The first version
/// was a newtype inside the `vilago` binary, which fixed one field and left the
/// same shape unguarded in `vilago-core`, `vilago-openai` and `vilago-calls` —
/// including the TURN relay credential on [`crate::IceServer`], which a derived
/// `Debug` on `Ringing` reaches transitively across three crates.
///
/// `#[serde(transparent)]` with a private field: it deserialises from a plain
/// string, so no configuration format changes, and outside this module the only
/// way to read it is [`Secret::expose`], which is named so a call site reads as
/// what it is.
///
/// **`PartialEq` is here because `IceServer` derives it** and comparing two
/// relay lists is a configuration question, not an authentication one. Nothing
/// should use it to check a credential against a presented value.
#[derive(Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    /// The value itself, for the callers that have to send it.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether there is nothing here — asked without reading it, because
    /// "absent" and "present but blank" are different configuration mistakes
    /// and neither needs the value to tell them apart.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<T: Into<String>> From<T> for Secret {
    fn from(s: T) -> Self {
        Secret(s.into())
    }
}

/// **Never the value**, however it is formatted.
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() {
            "Secret(empty)"
        } else {
            "Secret(redacted)"
        })
    }
}

#[cfg(test)]
mod a_secret_is_not_printable {
    use super::*;

    const KEY: &str = "sk-do-not-print-me-0123456789";

    /// The whole reason the type exists.
    #[test]
    fn formatting_one_never_yields_the_value() {
        let s = Secret::from(KEY);
        assert_eq!(format!("{s:?}"), "Secret(redacted)");
        assert!(!format!("{s:?}").contains(KEY));
    }

    /// **Inside a derived `Debug`, which is where the risk actually is.** A
    /// hand-written impl on the secret is worth nothing if the surrounding
    /// derive does not use it, and every holder in this workspace is a derive.
    #[test]
    fn a_derived_debug_on_a_holder_redacts_it_too() {
        // Read only through `Debug`, which the lint does not count.
        #[allow(dead_code)]
        #[derive(Debug)]
        struct Holder {
            name: String,
            credential: Secret,
        }
        let shown = format!(
            "{:?}",
            Holder {
                name: "relay".into(),
                credential: Secret::from(KEY),
            }
        );
        assert!(!shown.contains(KEY), "a key reached a formatter: {shown}");
        // Positive controls: without these this would pass against a `Debug`
        // that printed nothing at all.
        assert!(
            shown.contains("relay"),
            "the rest must stay debuggable: {shown}"
        );
        assert!(
            shown.contains("redacted"),
            "and a present value must not look absent: {shown}"
        );
    }

    /// Absent and blank are different configuration mistakes, and telling them
    /// apart must not need the value.
    #[test]
    fn an_empty_one_says_so_without_saying_what() {
        assert_eq!(format!("{:?}", Secret::default()), "Secret(empty)");
        assert!(Secret::default().is_empty());
        assert!(!Secret::from(KEY).is_empty());
    }

    /// It reads from a plain string, so no configuration format changes.
    #[test]
    fn it_deserialises_from_a_bare_string() {
        let s: Secret = serde_json::from_str(&format!("\"{KEY}\"")).unwrap();
        assert_eq!(s.expose(), KEY);
    }
}
