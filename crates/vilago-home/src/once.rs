use std::path::Path;
use std::path::PathBuf;

/// **Each line once per home** (#683): for a failure that recurs on every
/// tick or every turn, so it is said and not repeated. Per home, because a
/// line names an agent or a provider, the same in every test install, so one
/// test's failure silenced another's.
///
/// Moved here from `badge.rs` when `health.rs` needed it too (#819).
pub fn say_once(home: &Path, line: String) {
    if first_time(home, &line) {
        eprintln!("{line}");
    }
}

/// **What has been said, per home** (#1662): the install's own, where it was
/// a static. Its key is `(home, line)` as before: the move is of where the
/// state lives, not of its key (#1661).
#[derive(Default)]
struct Said(std::sync::Mutex<std::collections::BTreeSet<(PathBuf, String)>>);

/// Whether `line` is new for `home`, and recorded if it is.
fn first_time(home: &Path, line: &str) -> bool {
    vilago_core::install::Install::of(home)
        .get::<Said>()
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((home.to_path_buf(), line.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Once per home and line, and not silenced across homes** (#683):
    /// the same line twice in one home is said once, and a second home says
    /// it again.
    #[test]
    fn a_line_is_said_once_per_home_and_again_in_another() {
        let a = vilago_core::test_support::scratch("once-a");
        let b = vilago_core::test_support::scratch("once-b");
        assert!(first_time(&a, "vilago: x failed"));
        assert!(!first_time(&a, "vilago: x failed"));
        assert!(first_time(&a, "vilago: y failed"));
        assert!(first_time(&b, "vilago: x failed"));
        assert!(!first_time(&b, "vilago: x failed"));
    }
}
