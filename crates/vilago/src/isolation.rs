//! **How the harness keeps a login away from a desktop**: on a host's
//! namespaces, or as the container (#770). Moved from `reauth.rs` as it was
//! (#1585, #1575 step 1d); `reauth` re-exports it, so its callers are
//! unchanged.

/// The variable the container image sets, to `1`, to say it is the container.
pub(crate) const IN_CONTAINER: &str = "VILAGO_IN_CONTAINER";

/// **How a renewal keeps the login away from a desktop.**
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Isolation {
    /// On a host: private user, mount and PID namespaces with `/run/user` and
    /// the X11 directory hidden, and the whole login killed through its PID
    /// namespace. A host where they cannot be set up refuses the renewal.
    Namespaces,
    /// In the container image (#770): nothing to hide and no namespaces to be
    /// had, so the login gets an emptied environment and a `HOME` of its own,
    /// and is killed on drop by that `HOME` (see `Renewal::drop`).
    Container,
}

impl Isolation {
    /// What this process runs as: [`Isolation::Container`] only when the
    /// image has said so with `VILAGO_IN_CONTAINER=1`, and namespaces
    /// everywhere else, so a host that sets nothing keeps them.
    pub fn here() -> Isolation {
        Isolation::from_setting(std::env::var(IN_CONTAINER).ok().as_deref())
    }

    /// The rule [`Isolation::here`] applies to `VILAGO_IN_CONTAINER`: exactly
    /// `1`, and nothing else, is the container.
    pub fn from_setting(value: Option<&str>) -> Isolation {
        if value == Some("1") {
            Isolation::Container
        } else {
            Isolation::Namespaces
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Exactly `1` is the container**, and anything else -- unset, `0`, a
    /// word -- keeps the namespaces, so a host that sets nothing keeps them.
    #[test]
    fn only_vilago_in_container_1_runs_the_login_without_namespaces() {
        assert_eq!(Isolation::from_setting(Some("1")), Isolation::Container);
        for other in [None, Some("0"), Some(""), Some("true"), Some("yes")] {
            assert_eq!(
                Isolation::from_setting(other),
                Isolation::Namespaces,
                "{other:?}"
            );
        }
    }

    /// **The image sets the variable this reads, to the value it takes.**
    /// Either renamed alone, the container would run renewals with namespaces
    /// docker refuses, and every one would fail.
    #[test]
    fn the_container_image_says_it_is_the_container() {
        let containerfile = include_str!("../../../deploy/Containerfile");
        let line = format!("ENV {IN_CONTAINER}=1");
        assert!(
            containerfile.lines().any(|l| l.trim() == line),
            "deploy/Containerfile does not set {line}"
        );
    }
}
