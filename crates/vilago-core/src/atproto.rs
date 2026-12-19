//! **The AT Protocol's own rules for text** (#892 PR 3a): Bluesky's handles,
//! how it counts a post's length, its record keys, and the spans a post's
//! mentions and links become. Pure, so a request is checked before anything
//! reaches the network -- [`crate::bluesky`], behind `fetch`, talks to it.

use unicode_segmentation::UnicodeSegmentation;

/// **A handle as Bluesky takes it**: a leading `@` dropped, lower-cased, a
/// domain name -- dotted, letters, digits and hyphens. `None` for anything
/// else.
pub fn handle(s: &str) -> Option<String> {
    let t = s.trim().trim_start_matches('@').to_ascii_lowercase();
    let ok = t.len() <= 253
        && t.contains('.')
        && !t.starts_with(['.', '-'])
        && !t.ends_with(['.', '-'])
        && !t.contains("..")
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        // Each label at most 63, and the last starts with a letter: a number
        // such as "6.30" or an address is not one (#892 PR 3a review).
        && t.split('.').all(|l| l.len() <= 63)
        && t.rsplit('.')
            .next()
            .is_some_and(|l| l.starts_with(|c: char| c.is_ascii_alphabetic()));
    ok.then_some(t)
}

/// Base32-sortable: a TID's alphabet, in order.
const S32: &[u8; 32] = b"234567abcdefghijklmnopqrstuvwxyz";

/// **What a mention or a link in a text is**, by its UTF-8 byte range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Span {
    /// `@handle`, as [`handle`] takes it.
    Mention(String),
    /// `http(s)://…`, without the punctuation that ends a sentence.
    Link(String),
}

/// **How long a text is, as Bluesky counts it**: graphemes -- what a reader
/// sees as one character, an accented letter or a family emoji alike.
pub fn graphemes(s: &str) -> usize {
    s.graphemes(true).count()
}

/// **A record key as Bluesky makes them** (a TID): 53 bits of microseconds
/// since the epoch and a 10-bit clock id, thirteen characters that sort as
/// the times do.
pub fn tid(micros: u64, clock: u16) -> String {
    let v = ((micros & ((1u64 << 53) - 1)) << 10) | u64::from(clock & 0x3FF);
    (0..13)
        .rev()
        .map(|i| S32[((v >> (i * 5)) & 31) as usize] as char)
        .collect()
}

/// **Each mention and link in `text`**, by its UTF-8 byte range, as a post's
/// facets name them. A mention is an `@` not after a letter, digit, `.`,
/// `@` or `/`, then a handle; a link runs from `http://` or `https://` to
/// whitespace, less the punctuation that ends a sentence.
pub fn facet_spans(text: &str) -> Vec<(usize, usize, Span)> {
    let starts_word = |i: usize| {
        text[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '.' | '@' | '/')))
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if rest.starts_with('@') && starts_word(i) {
            let len = rest[1..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
                .unwrap_or(rest.len() - 1);
            let mut end = i + 1 + len;
            while end > i + 1 && text[..end].ends_with(['.', '-']) {
                end -= 1;
            }
            if let Some(h) = handle(&text[i + 1..end]) {
                out.push((i, end, Span::Mention(h)));
                i = end;
                continue;
            }
        } else if (rest.starts_with("https://") || rest.starts_with("http://")) && starts_word(i) {
            let mut end = i + rest.find(char::is_whitespace).unwrap_or(rest.len());
            // The sentence's punctuation is not the link's; a closing
            // parenthesis or bracket is the link's when it opened one, and an
            // angle bracket never is (#892 PR 3a review).
            loop {
                let u = &text[i..end];
                let unopened = |open: char, close: char| {
                    u.ends_with(close) && u.matches(open).count() < u.matches(close).count()
                };
                if end > i
                    && (u.ends_with(['.', ',', ';', ':', '!', '?', '"', '\'', '>'])
                        || unopened('(', ')')
                        || unopened('[', ']'))
                {
                    end -= 1;
                } else {
                    break;
                }
            }
            let uri = &text[i..end];
            if !matches!(uri, "http://" | "https://") {
                out.push((i, end, Span::Link(uri.to_string())));
                i = end;
                continue;
            }
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Length as a reader sees it**: an accent on a letter, or a family
    /// emoji, is one.
    #[test]
    fn graphemes_count_what_a_reader_sees() {
        assert_eq!(graphemes("e\u{301}"), 1);
        assert_eq!(graphemes("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"), 1);
        assert_eq!(graphemes("abc"), 3);
        assert_eq!(graphemes(""), 0);
    }

    /// **A TID is thirteen characters that sort as the times do.**
    #[test]
    fn a_tid_is_thirteen_sortable_chars() {
        assert_eq!(tid(0, 0), "2222222222222");
        let t = tid(1_700_000_000_000_000, 5);
        assert_eq!(t.len(), 13);
        assert!(t.bytes().all(|b| S32.contains(&b)), "{t}");
        for (a, b) in [
            (1u64, 2u64),
            (1_700_000_000_000_000, 1_700_000_000_000_001),
            (999, 1_000_000),
        ] {
            assert!(tid(a, 0) < tid(b, 0), "{a} {b}");
        }
        assert_ne!(tid(5, 1), tid(5, 2), "the clock id tells two apart");
    }

    /// **A link keeps its own parentheses** (#892 PR 3a review): a closing
    /// one is the sentence's only when the link opened none; an angle
    /// bracket around a link is never part of it.
    #[test]
    fn a_link_keeps_its_own_parentheses() {
        let link = |t: &str| match facet_spans(t).into_iter().next() {
            Some((_, _, Span::Link(u))) => u,
            other => panic!("{t}: {other:?}"),
        };
        assert_eq!(
            link("see https://en.wikipedia.org/wiki/Mercury_(planet) today"),
            "https://en.wikipedia.org/wiki/Mercury_(planet)"
        );
        assert_eq!(
            link("(see https://en.wikipedia.org/wiki/Mercury_(planet))."),
            "https://en.wikipedia.org/wiki/Mercury_(planet)"
        );
        assert_eq!(link("(https://a.org/b)"), "https://a.org/b");
        assert_eq!(link("<https://a.org/b>"), "https://a.org/b");
    }

    /// **A number is not a handle** (#892 PR 3a review): a handle's last
    /// label starts with a letter, and no label is longer than 63 -- so
    /// "see you @6.30" posts, rather than being refused for a mention.
    #[test]
    fn a_number_is_not_a_handle() {
        for not in [
            "6.30",
            "192.168.1.1",
            "yuki.1com",
            &format!("{}.com", "a".repeat(64)),
        ] {
            assert_eq!(handle(not), None, "{not}");
        }
        for yes in [
            "yuki.bsky.social",
            "a.b-c.dev",
            "j1.example.com",
            &format!("{}.com", "a".repeat(63)),
        ] {
            assert_eq!(handle(yes).as_deref(), Some(yes), "{yes}");
        }
        assert!(facet_spans("see you @6.30").is_empty());
    }

    /// **Facets are UTF-8 byte ranges** (Review Focus 3): right after an
    /// accent and an emoji; a link without the sentence's full stop; an
    /// address and a name with no dot are not mentions.
    #[test]
    fn facets_are_utf8_byte_ranges() {
        let text = "héllo 👋 @Bob.Bsky.Social see https://example.com/x?y=1.";
        let spans = facet_spans(text);
        assert_eq!(spans.len(), 2, "{spans:?}");
        let (s, e, m) = &spans[0];
        assert_eq!(&text[*s..*e], "@Bob.Bsky.Social");
        assert_eq!(m, &Span::Mention("bob.bsky.social".into()));
        let (s, e, l) = &spans[1];
        assert_eq!(&text[*s..*e], "https://example.com/x?y=1");
        assert_eq!(l, &Span::Link("https://example.com/x?y=1".into()));
        assert!(facet_spans("email me@x.com today").is_empty());
        assert!(facet_spans("hi @nodot and (see https://a.org/b)").len() == 1);
        assert_eq!(
            facet_spans("(see https://a.org/b)")[0].2,
            Span::Link("https://a.org/b".into())
        );
        assert_eq!(
            facet_spans("end with @bob.bsky.social.")[0].2,
            Span::Mention("bob.bsky.social".into())
        );
    }
}
