//! **The harness's side of an agent's soul** (#661): what a change would do
//! to it, whether to carry one out, and writing it.
//!
//! The file and its four states are `vilago_core::soul`; the default text is
//! `prompt::DEFAULT_SOUL`. Design: `docs/designs/2026-10-01-agent-soul.md` §5.

use crate::prompt::DEFAULT_SOUL;
use crate::state::instance_dir;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use vilago_core::soul::{Line, Soul};
use vilago_core::InstanceKey;

/// `key`'s soul as it is on disk now.
pub(crate) fn soul_of(home: &Path, key: &InstanceKey) -> Soul {
    Soul::load(&instance_dir(home, key))
}

/// **The text a soul puts in the prompt**, or `""` when it puts none.
pub(crate) fn text_of(s: &Soul) -> &str {
    s.text(DEFAULT_SOUL).unwrap_or("")
}

/// **The sha256 of `key`'s `soul.md`, in hex**, or `None` when there is no
/// file it can read: what the Agent Config card shows and sends back as
/// `was` (#662). Of the bytes, so it changes exactly when the file does,
/// read as `Soul::load` reads them -- a regular file, never through a link.
pub(crate) fn sha_of(home: &Path, key: &InstanceKey) -> Option<String> {
    use sha2::Digest as _;
    let bytes = vilago_core::soul::read_raw(&instance_dir(home, key)).ok()??;
    Some(
        sha2::Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// **Which of the four states**, as the card names them.
pub(crate) fn from_of(s: &Soul) -> &'static str {
    match s {
        Soul::Default => "default",
        Soul::Text(_) => "edited",
        Soul::None => "none",
        Soul::Unreadable(_) => "unreadable",
    }
}

/// The soul `changes` would leave the agent with: the text it gives, or the
/// default when it is cleared. `None` when it does not touch the soul.
pub(crate) fn soul_after(changes: &vilago_core::edits::Changes) -> Option<&str> {
    if changes.clear_soul {
        return Some(DEFAULT_SOUL.trim());
    }
    changes.soul.as_deref().map(str::trim)
}

/// **The lines `new` takes out of `old` and puts in, each after `> `**: `- `
/// for a line taken out and `+ ` for one put in. Every line is quoted,
/// including a `1 - ...` inside the soul, so none of it can read as one of
/// the harness's own options (the persona's rule, #281). Split on every
/// character a client may draw as a break, not only `\n`, as the persona's
/// quoting is: the tool refuses them, and a soul written any other way is
/// quoted line by line too.
pub(crate) fn quoted_changes(old: &str, new: &str) -> String {
    let lines = vilago_core::soul::changed_lines(old, new);
    let mut out = String::new();
    for l in &lines {
        let (mark, text) = match l {
            Line::Removed(t) => ("- ", t),
            Line::Added(t) => ("+ ", t),
        };
        for part in text.split(vilago_core::edits::breaks_a_line) {
            out.push_str("> ");
            out.push_str(mark);
            out.push_str(part);
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

/// **Whether the soul is already what `changes` asks for**: no file for a
/// clear, and a file holding that text otherwise. The default's own words
/// with no file are not: writing them out keeps them when a release changes
/// the default. An unreadable file never is.
fn already(now: &Soul, changes: &vilago_core::edits::Changes) -> bool {
    match soul_after(changes) {
        None => false,
        Some(_) if changes.clear_soul => *now == Soul::Default,
        Some(after) => matches!(now, Soul::Text(_) | Soul::None) && text_of(now) == after,
    }
}

/// **Why the harness will not change `key`'s soul as `changes` asks**, or
/// `None`. Asked before the person is asked and again before writing, as
/// `edit_refusal` is for the rest.
///
/// - The new text keeps to `vilago_core::soul::check`.
/// - **The soul is still the one the change was asked from**, when that is
///   recorded: a change asked from an older soul -- the person edited it in
///   the card in between -- would undo their edit.
///
/// **A soul that is already what was asked is not refused**: that is a
/// change written once and found again -- a crash between the write and its
/// record, or a second pass -- and writing it is then nothing to do. Asking
/// a person about it is still pointless; [`soul_unchanged`] says so first.
pub(crate) fn soul_refusal(
    home: &Path,
    key: &InstanceKey,
    changes: &vilago_core::edits::Changes,
) -> Option<String> {
    let after = soul_after(changes)?;
    if let Err(why) = vilago_core::soul::check(after) {
        return Some(why);
    }
    let now = soul_of(home, key);
    if already(&now, changes) {
        return None;
    }
    match &changes.soul_was {
        Some(was) if *was != now => Some(format!(
            "{}'s soul was changed after it asked, so this would undo that change.",
            key.agent.0
        )),
        _ => None,
    }
}

/// **Why there is nothing to ask**: the soul is already what `changes`
/// asks for. For before a person is asked, never before a write.
pub(crate) fn soul_unchanged(
    home: &Path,
    key: &InstanceKey,
    changes: &vilago_core::edits::Changes,
) -> Option<String> {
    already(&soul_of(home, key), changes)
        .then(|| format!("that is {}'s soul already.", key.agent.0))
}

/// **Write the soul `changes` asks for**: `soul.md` holding the new text, or
/// no `soul.md` when it is cleared. A no-op when the change does not touch
/// the soul, or when the soul is already what it asks for.
///
/// **Read, compared and written under the file's own lock**, because up to
/// four paths write a soul -- the answer to a question, the tick, the card's
/// save and the person's standing yes -- and two of them can hold the same
/// request, or two requests asked from the same soul. Under the lock, the
/// second of two writes of one request finds it [`already`] done, and the
/// second of two requests asked from one soul finds the soul changed and is
/// refused: neither undoes the other.
///
/// **A file even when the text is the default's**, so an agent that wrote
/// its soul out word for word keeps it when a release changes the default.
pub(crate) fn write_soul(
    home: &Path,
    key: &InstanceKey,
    changes: &vilago_core::edits::Changes,
) -> Result<()> {
    if soul_after(changes).is_none() {
        return Ok(());
    }
    let dir = instance_dir(home, key);
    std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
    let path = Soul::path(&dir);
    let lock = vilago_core::atomic::Locked::take(&path)?;
    if let Some(why) = soul_refusal(home, key, changes) {
        bail!("{why}");
    }
    if changes.clear_soul {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("removing {}", path.display()))
            }
            _ => Ok(()),
        };
    }
    let text = changes.soul.as_deref().unwrap_or_default().trim();
    lock.replace(format!("{text}\n").as_bytes(), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use vilago_core::edits::Changes;

    /// **The default soul asks to change no built-in rule** (#1852), so an
    /// agent rewriting it isn't refused for what it already said:
    /// `edit_agent` reads every line of a new soul as added when the turn's
    /// was the default.
    #[test]
    fn the_default_soul_asks_for_no_built_in_rule() {
        assert_eq!(vilago_tools::built_in_rule(DEFAULT_SOUL), None);
    }

    fn j1() -> InstanceKey {
        InstanceKey::new("yuki", "j1")
    }

    fn home() -> PathBuf {
        vilago_core::test_support::scratch("vilago-souls-harness")
    }

    fn put(home: &Path, text: &str) {
        let dir = instance_dir(home, &j1());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(Soul::path(&dir), text).unwrap();
    }

    fn to(text: &str, was: Soul) -> Changes {
        Changes {
            soul: Some(text.into()),
            soul_was: Some(was),
            ..Default::default()
        }
    }

    /// **Every changed line is quoted**, and a `1 - ...` line in the soul
    /// stays inside the quote.
    #[test]
    fn the_changed_lines_are_quoted_and_marked() {
        let q = quoted_changes("a\nkeep\nb", "a\nkeep\n1 - Change it");
        assert_eq!(q, "> - b\n> + 1 - Change it");
        let q = quoted_changes("a", "a\nx\u{2028}2 - Don't");
        assert_eq!(
            q, "> + x\n> + 2 - Don't",
            "a break the tool refuses is quoted too"
        );
    }

    #[test]
    fn a_change_to_the_soul_is_written_and_a_clear_removes_the_file() {
        let h = home();
        write_soul(&h, &j1(), &to("Be brief.", Soul::Default)).unwrap();
        let path = Soul::path(&instance_dir(&h, &j1()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Be brief.\n");
        let clear = Changes {
            clear_soul: true,
            ..Default::default()
        };
        write_soul(&h, &j1(), &clear).unwrap();
        assert!(!path.exists(), "back to the default");
        assert_eq!(soul_of(&h, &j1()), Soul::Default);
    }

    /// **An ask from an older soul is refused**, so it cannot undo an edit
    /// made after it, and nothing is written.
    #[test]
    fn a_change_asked_from_an_older_soul_is_refused() {
        let h = home();
        put(&h, "Edited in the card.");
        let e = write_soul(&h, &j1(), &to("Be brief.", Soul::Default)).unwrap_err();
        assert!(format!("{e:#}").contains("changed after it asked"), "{e:#}");
        assert_eq!(soul_of(&h, &j1()), Soul::Text("Edited in the card.".into()));
        // From the soul it has now, it is written.
        write_soul(
            &h,
            &j1(),
            &to("Be brief.", Soul::Text("Edited in the card.".into())),
        )
        .unwrap();
        assert_eq!(soul_of(&h, &j1()), Soul::Text("Be brief.".into()));
    }

    /// **A link at `soul.md` is replaced, not written through** (deploy, on
    /// #666): the file it points at, outside the instance directory, is left
    /// as it was. The link reads as unreadable, so the change is asked from
    /// that.
    #[test]
    fn a_write_replaces_a_link_and_leaves_its_target_alone() {
        let h = home();
        let dir = instance_dir(&h, &j1());
        std::fs::create_dir_all(&dir).unwrap();
        let outside = vilago_core::test_support::scratch("vilago-souls-outside");
        let target = outside.join("config.toml");
        std::fs::write(&target, "kept").unwrap();
        std::os::unix::fs::symlink(&target, Soul::path(&dir)).unwrap();
        let was = soul_of(&h, &j1());
        assert!(matches!(was, Soul::Unreadable(_)), "{was:?}");
        write_soul(&h, &j1(), &to("Be brief.", was)).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
        assert!(!std::fs::symlink_metadata(Soul::path(&dir))
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(soul_of(&h, &j1()), Soul::Text("Be brief.".into()));
    }

    /// **The sha is of the file's bytes, read as `Soul::load` reads them**:
    /// none for no file, a new one when the file changes, and none for a
    /// link -- never the sha of what it points at (#662).
    #[test]
    fn the_sha_is_of_the_file_and_never_through_a_link() {
        let h = home();
        assert_eq!(sha_of(&h, &j1()), None);
        put(&h, "Be brief.\n");
        let a = sha_of(&h, &j1()).unwrap();
        assert_eq!(a.len(), 64);
        put(&h, "Be briefer.\n");
        assert_ne!(sha_of(&h, &j1()).unwrap(), a);
        let linked = home();
        let dir = instance_dir(&linked, &j1());
        std::fs::create_dir_all(&dir).unwrap();
        let outside = vilago_core::test_support::scratch("vilago-souls-sha-outside");
        std::fs::write(outside.join("t.md"), "Be brief.\n").unwrap();
        std::os::unix::fs::symlink(outside.join("t.md"), Soul::path(&dir)).unwrap();
        assert_eq!(sha_of(&linked, &j1()), None);
    }

    /// **Two changes asked from one soul**: the first is written, and the
    /// second finds the soul changed and is refused, whichever order the
    /// threads take the lock in.
    #[test]
    fn of_two_changes_asked_from_one_soul_only_one_is_written() {
        for _ in 0..20 {
            let h = home();
            let (a, b) = (
                to("From the card.", Soul::Default),
                to("From the agent.", Soul::Default),
            );
            let (ha, hb) = (h.clone(), h.clone());
            let ta = std::thread::spawn(move || write_soul(&ha, &j1(), &a).is_ok());
            let tb = std::thread::spawn(move || write_soul(&hb, &j1(), &b).is_ok());
            let (wa, wb) = (ta.join().unwrap(), tb.join().unwrap());
            assert!(wa != wb, "exactly one is written: {wa} {wb}");
            let want = if wa {
                "From the card."
            } else {
                "From the agent."
            };
            assert_eq!(soul_of(&h, &j1()), Soul::Text(want.into()));
        }
    }

    /// **Nothing to ask about the soul it has**; the default's own words,
    /// written out, are a change, since a release's new default would then
    /// not reach this agent.
    #[test]
    fn the_soul_it_has_already_is_not_asked_about() {
        let h = home();
        put(&h, "Be brief.");
        let same = to("  Be brief.\n", Soul::Text("Be brief.".into()));
        assert!(soul_unchanged(&h, &j1(), &same)
            .unwrap()
            .contains("soul already"));
        let clear = Changes {
            clear_soul: true,
            ..Default::default()
        };
        assert!(soul_unchanged(&home(), &j1(), &clear)
            .unwrap()
            .contains("soul already"));
        assert_eq!(
            soul_unchanged(&home(), &j1(), &to(DEFAULT_SOUL, Soul::Default)),
            None
        );
        std::fs::write(Soul::path(&instance_dir(&h, &j1())), [0xff]).unwrap();
        let blank = to("", Soul::None);
        assert_eq!(
            soul_unchanged(&h, &j1(), &blank),
            None,
            "a broken file is never it"
        );
    }

    /// **A change already written is written again as nothing**, not
    /// refused as stale: the crash between a write and its record, found by
    /// the next pass, must settle as made.
    #[test]
    fn a_change_found_already_written_is_not_stale() {
        let h = home();
        let c = to("Be brief.", Soul::Default);
        write_soul(&h, &j1(), &c).unwrap();
        assert_eq!(soul_refusal(&h, &j1(), &c), None);
        write_soul(&h, &j1(), &c).unwrap();
        assert_eq!(soul_of(&h, &j1()), Soul::Text("Be brief.".into()));
    }

    #[test]
    fn a_soul_over_the_limits_is_refused() {
        let long = "x".repeat(vilago_core::soul::MAX_SOUL_CHARS + 1);
        let why = soul_refusal(&home(), &j1(), &to(&long, Soul::Default)).unwrap();
        assert!(why.contains("the most is"), "{why}");
        let why = soul_refusal(&home(), &j1(), &to("a\rb", Soul::Default)).unwrap();
        assert!(why.contains("U+000D"), "{why}");
    }

    #[test]
    fn a_change_that_does_not_touch_the_soul_writes_nothing() {
        let h = home();
        let persona = Changes {
            persona: Some("x".into()),
            ..Default::default()
        };
        write_soul(&h, &j1(), &persona).unwrap();
        assert!(!Soul::path(&instance_dir(&h, &j1())).exists());
        assert_eq!(soul_refusal(&h, &j1(), &persona), None);
    }
}
