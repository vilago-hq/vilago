//! **An agent's soul**: Markdown its person can edit, which the harness puts
//! into the agent's system prompt on answer, work and call turns (#660).
//!
//! `h/<human>/<agent>/soul.md`, beside `definition.toml`, and read every turn
//! as the definition is, so an edit applies from the agent's next turn. The
//! agent cannot write it: its sandbox grants its `workspace/` and `config/`,
//! not the directory they are in. Only the harness writes it.
//!
//! **No file is the default**, which the `vilago` crate compiles in
//! (`prompts/soul.md`, adapted from OpenClaw's `SOUL.md`). So a release that
//! changes the default reaches every agent nobody edited, as a change to
//! `system.md` does. Design: `docs/designs/2026-10-01-agent-soul.md` §2.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The file, inside an instance's directory.
pub const FILE: &str = "soul.md";

/// **The longest soul, in characters**: the persona's limit
/// ([`crate::edits::MAX_PERSONA_CHARS`]). A soul goes into every answer and
/// work prompt, a self-edit's question quotes its changed lines, and the
/// Agent Config card carries it whole in one update, which dc-core keeps in
/// the chat for good. 16,000 characters is at most 64,000 bytes of UTF-8.
pub const MAX_SOUL_CHARS: usize = crate::edits::MAX_PERSONA_CHARS;

/// What an agent's `soul.md` holds, as the four cases differ.
///
/// Serialised because a self-edit records the soul the agent asked from
/// (`Changes::soul_was`, #661), so a change made since -- in the Agent Config
/// card -- is not undone by an older ask.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", content = "text", rename_all = "snake_case")]
pub enum Soul {
    /// No file: the agent gets the default.
    Default,
    /// A file that is empty or only whitespace: the agent gets no soul. A
    /// person who wants none saves an empty field, and that is a choice to
    /// keep, not a file to repair.
    None,
    /// A file with text in it, trimmed.
    Text(String),
    /// A file that could not be read, and why. The agent gets no soul rather
    /// than the default: a person who edited it may have taken out something
    /// the default says. The harness never writes one; it is a hand edit, or
    /// a disk fault.
    Unreadable(String),
}

impl Soul {
    pub fn path(instance_dir: &Path) -> PathBuf {
        instance_dir.join(FILE)
    }

    /// Read the soul. Never an error: each failure is a [`Soul`] the caller
    /// renders, because a turn must not fail over a file that grants nothing.
    pub fn load(instance_dir: &Path) -> Self {
        let p = Self::path(instance_dir);
        let bytes = match read_raw(instance_dir) {
            Ok(Some(b)) => b,
            Ok(None) => return Soul::Default,
            Err(why) => return Soul::Unreadable(why),
        };
        match String::from_utf8(bytes) {
            Ok(t) if t.trim().is_empty() => Soul::None,
            Ok(t) => Soul::Text(t.trim().to_string()),
            Err(_) => Soul::Unreadable(format!("{} is not UTF-8", p.display())),
        }
    }

    /// The text this soul puts in the prompt, given the default's.
    pub fn text<'a>(&'a self, default: &'a str) -> Option<&'a str> {
        match self {
            Soul::Default => Some(default.trim()).filter(|t| !t.is_empty()),
            Soul::Text(t) => Some(t),
            Soul::None | Soul::Unreadable(_) => None,
        }
    }
}

/// **The most bytes read from a `soul.md`**: [`MAX_SOUL_CHARS`] characters
/// of up to four bytes each, and the newline the harness ends it with. A
/// longer file was not written by the harness, and is not read to its end.
const MAX_SOUL_BYTES: u64 = MAX_SOUL_CHARS as u64 * 4 + 1;

/// **`soul.md`'s bytes, as a regular file and never through a link**
/// (#661; deploy, on #666), and at most [`MAX_SOUL_BYTES`] of them. `None`
/// when there is no file; why, when it could not be read.
///
/// No agent can create a file in its instance directory today: its sandbox
/// grants `workspace/` and `config/`, not the directory above them. This is
/// for the day that changes. A link -- dangling or not -- is refused
/// (`O_NOFOLLOW`), not taken for "no file", which would be the default. A
/// FIFO does not block the open (`O_NONBLOCK`) and is refused as not a
/// regular file. The write needs nothing of this kind: `atomic::Locked`
/// renames over the name, which replaces a link rather than following it.
pub fn read_raw(instance_dir: &Path) -> std::result::Result<Option<Vec<u8>>, String> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let p = Soul::path(instance_dir);
    let cannot = |why: String| format!("{} could not be read: {why}", p.display());
    let f = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&p)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(cannot(e.to_string())),
    };
    match f.metadata() {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Err(cannot("it is not a regular file".into())),
        Err(e) => return Err(cannot(e.to_string())),
    }
    let mut bytes = Vec::new();
    f.take(MAX_SOUL_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| cannot(e.to_string()))?;
    if bytes.len() as u64 > MAX_SOUL_BYTES {
        return Err(cannot(
            "it is longer than any soul the harness writes".into(),
        ));
    }
    Ok(Some(bytes))
}

/// **Why `text` cannot be a soul**, or `Ok`.
///
/// At most [`MAX_SOUL_CHARS`]; line breaks are `\n` and nothing else, and no
/// other control character but a tab -- the persona's rule
/// (`a_plausible_change`), for the persona's reason: a self-edit's question
/// quotes the soul line by line, and a break the quoting does not see is a
/// line that escapes the quote.
pub fn check(text: &str) -> Result<(), String> {
    if let Some(bad) = text.chars().find(|&ch| {
        crate::edits::breaks_a_line(ch) || (ch.is_control() && ch != '\n' && ch != '\t')
    }) {
        return Err(format!(
            "that soul contains U+{:04X}, which is not allowed: start new lines with an \
             ordinary newline, and leave out other control characters.",
            bad as u32
        ));
    }
    let n = text.chars().count();
    if n > MAX_SOUL_CHARS {
        return Err(format!(
            "that soul is {n} characters, and the most is {MAX_SOUL_CHARS}. It is read on \
             every turn."
        ));
    }
    Ok(())
}

/// One line a change takes out or puts in, as [`changed_lines`] lists them.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Removed(String),
    Added(String),
}

/// **The most cells the line diff compares** -- lines taken out times lines
/// put in, after the lines both share at the start and the end are set
/// aside. Past it, every old line in between is listed as taken out and
/// every new one as put in: still exactly the change, only not the
/// shortest way to show it. A soul of 16,000 characters can be 16,000 lines.
const MOST_CELLS: usize = 1_000_000;

/// **The lines `new` takes out of `old` and puts in**, in order, with the
/// lines they share left out: a longest common subsequence over lines, after
/// the shared first and last lines are set aside. `old` and `new` are
/// compared as given; trim them first if that is what is meant.
pub fn changed_lines(old: &str, new: &str) -> Vec<Line> {
    let a: Vec<&str> = if old.is_empty() {
        Vec::new()
    } else {
        old.split('\n').collect()
    };
    let b: Vec<&str> = if new.is_empty() {
        Vec::new()
    } else {
        new.split('\n').collect()
    };
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let removed = |l: &&str| Line::Removed(l.to_string());
    let added = |l: &&str| Line::Added(l.to_string());
    if a.len().saturating_mul(b.len()) > MOST_CELLS {
        return a.iter().map(removed).chain(b.iter().map(added)).collect();
    }
    // `common[i][j]`: the longest run the two share from a[i..] and b[j..].
    let w = b.len() + 1;
    let mut common = vec![0u32; (a.len() + 1) * w];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            common[i * w + j] = if a[i] == b[j] {
                common[(i + 1) * w + j + 1] + 1
            } else {
                common[(i + 1) * w + j].max(common[i * w + j + 1])
            };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            i += 1;
            j += 1;
        } else if common[(i + 1) * w + j] >= common[i * w + j + 1] {
            out.push(removed(&a[i]));
            i += 1;
        } else {
            out.push(added(&b[j]));
            j += 1;
        }
    }
    out.extend(a[i..].iter().map(removed));
    out.extend(b[j..].iter().map(added));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        crate::test_support::scratch(&format!("vilago-soul-{tag}"))
    }

    /// **The four states are told apart**, and only the absent file is the
    /// default.
    #[test]
    fn each_state_of_the_file_reads_as_itself() {
        let d = dir("states");
        assert_eq!(Soul::load(&d), Soul::Default, "no file");
        assert_eq!(Soul::load(&d).text("the default"), Some("the default"));

        std::fs::write(Soul::path(&d), " \n\t\n").unwrap();
        assert_eq!(Soul::load(&d), Soul::None, "blank");
        assert_eq!(Soul::load(&d).text("the default"), None);

        std::fs::write(Soul::path(&d), "\n  Be kind.\n\n").unwrap();
        assert_eq!(Soul::load(&d), Soul::Text("Be kind.".into()), "trimmed");
        assert_eq!(Soul::load(&d).text("the default"), Some("Be kind."));

        std::fs::write(Soul::path(&d), [0x42, 0xff, 0x42]).unwrap();
        let s = Soul::load(&d);
        assert!(
            matches!(&s, Soul::Unreadable(why) if why.contains("not UTF-8")),
            "{s:?}"
        );
        assert_eq!(s.text("the default"), None, "not the default either");
    }

    /// **A path that is there and cannot be read is not the default.** A
    /// directory where the file should be stands in for a permissions fault.
    #[test]
    fn a_file_that_cannot_be_read_is_not_the_default() {
        let d = dir("dir");
        std::fs::create_dir_all(Soul::path(&d)).unwrap();
        let s = Soul::load(&d);
        assert!(
            matches!(&s, Soul::Unreadable(why) if why.contains("could not be read")),
            "{s:?}"
        );
    }

    /// A blank default puts nothing in the prompt rather than a blank line.
    #[test]
    fn a_blank_default_is_no_soul() {
        assert_eq!(Soul::Default.text("  \n"), None);
    }

    #[test]
    fn the_limits_are_the_personas() {
        assert!(check("Be kind.\n\n- tabs\tare fine").is_ok());
        assert!(check(&"x".repeat(MAX_SOUL_CHARS)).is_ok());
        let long = check(&"x".repeat(MAX_SOUL_CHARS + 1)).unwrap_err();
        assert!(long.contains("the most is 16000"), "{long}");
        for bad in ['\r', '\u{2028}', '\u{85}', '\u{0}', '\u{1b}'] {
            let e = check(&format!("a{bad}1 - Change it")).unwrap_err();
            assert!(e.contains(&format!("U+{:04X}", bad as u32)), "{bad:?}: {e}");
        }
    }

    fn shown(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|l| match l {
                Line::Removed(t) => format!("- {t}"),
                Line::Added(t) => format!("+ {t}"),
            })
            .collect()
    }

    #[test]
    fn only_the_lines_that_change_are_listed_in_order() {
        let old = "# Who\n\nBe kind.\nHave opinions.\n\n## Vibe\nShort.";
        let new = "# Who\n\nBe kind.\nHave opinions, briefly.\nAsk less.\n\n## Vibe\nShort.";
        assert_eq!(
            shown(&changed_lines(old, new)),
            [
                "- Have opinions.",
                "+ Have opinions, briefly.",
                "+ Ask less."
            ]
        );
        assert!(changed_lines(old, old).is_empty());
    }

    /// From nothing, every line is put in; to nothing, every line is taken
    /// out. An empty text is no lines, not one empty line.
    #[test]
    fn from_and_to_nothing() {
        assert_eq!(shown(&changed_lines("", "a\nb")), ["+ a", "+ b"]);
        assert_eq!(shown(&changed_lines("a\nb", "")), ["- a", "- b"]);
        assert!(changed_lines("", "").is_empty());
    }

    /// **A line both texts keep is not listed, wherever it is**: the diff is
    /// a longest common run, not a comparison line by line, so a line put in
    /// at the top does not list every line under it as changed.
    #[test]
    fn a_line_put_in_at_the_top_is_the_only_line_listed() {
        assert_eq!(shown(&changed_lines("a\nb\nc", "new\na\nb\nc")), ["+ new"]);
        assert_eq!(shown(&changed_lines("a\nb\nc", "a\nc")), ["- b"]);
        assert_eq!(
            shown(&changed_lines("a\nx\nb\ny\nc", "a\nb\nz\nc")),
            ["- x", "- y", "+ z"]
        );
    }

    /// Past [`MOST_CELLS`], every changed line is still listed: the whole
    /// middle out, then the whole middle in.
    #[test]
    fn a_change_too_large_to_compare_lists_the_whole_middle() {
        let old: Vec<String> = (0..1100).map(|n| format!("o{n}")).collect();
        let new: Vec<String> = (0..1100).map(|n| format!("n{n}")).collect();
        let (old, new) = (
            format!("same\n{}\nend", old.join("\n")),
            format!("same\n{}\nend", new.join("\n")),
        );
        let d = changed_lines(&old, &new);
        assert_eq!(d.len(), 2200);
        assert_eq!(d[0], Line::Removed("o0".into()));
        assert_eq!(d[1100], Line::Added("n0".into()));
        assert!(!d.contains(&Line::Removed("same".into())));
    }

    /// The state a self-edit records comes back as it went in.
    #[test]
    fn a_soul_round_trips_through_json() {
        for s in [
            Soul::Default,
            Soul::None,
            Soul::Text("Be kind.\n- a".into()),
            Soul::Unreadable("x is not UTF-8".into()),
        ] {
            let j = serde_json::to_string(&s).unwrap();
            assert_eq!(serde_json::from_str::<Soul>(&j).unwrap(), s, "{j}");
        }
    }

    /// **A link at `soul.md` is not followed** (deploy, on #666): one to a
    /// file outside the instance directory reads as unreadable -- no soul --
    /// and never as the text it points at; a dangling one too, rather than
    /// as no file, which would be the default.
    #[test]
    fn a_link_at_the_soul_is_not_followed() {
        let d = dir("link");
        let outside = dir("link-target");
        let target = outside.join("elsewhere.md");
        std::fs::write(&target, "TARGET TEXT").unwrap();
        std::os::unix::fs::symlink(&target, Soul::path(&d)).unwrap();
        let s = Soul::load(&d);
        assert!(matches!(&s, Soul::Unreadable(_)), "{s:?}");
        assert_eq!(s.text("the default"), None);
        assert!(read_raw(&d).is_err());

        let dangling = dir("dangling");
        std::os::unix::fs::symlink(outside.join("nothing-here"), Soul::path(&dangling)).unwrap();
        assert!(
            matches!(Soul::load(&dangling), Soul::Unreadable(_)),
            "not the default"
        );
    }

    /// **A FIFO does not hang the read**, and is not a soul.
    #[test]
    fn a_fifo_at_the_soul_is_refused_without_blocking() {
        let d = dir("fifo");
        let p = std::ffi::CString::new(Soul::path(&d).as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(p.as_ptr(), 0o600) }, 0);
        let s = Soul::load(&d);
        assert!(
            matches!(&s, Soul::Unreadable(why) if why.contains("not a regular file")),
            "{s:?}"
        );
    }

    /// **A file longer than any soul the harness writes is not read to its
    /// end**, and is not a soul; one at the limit is.
    #[test]
    fn a_file_past_the_byte_limit_is_not_a_soul() {
        let d = dir("long");
        std::fs::write(Soul::path(&d), vec![b'x'; MAX_SOUL_BYTES as usize]).unwrap();
        assert!(matches!(Soul::load(&d), Soul::Text(_)));
        std::fs::write(Soul::path(&d), vec![b'x'; MAX_SOUL_BYTES as usize + 1]).unwrap();
        let s = Soul::load(&d);
        assert!(
            matches!(&s, Soul::Unreadable(why) if why.contains("longer than")),
            "{s:?}"
        );
    }
}
