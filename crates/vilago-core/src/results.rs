//! **What an agent produced, as a person reads it** (#1022 PR 8, #1020).
//!
//! - **What a result is** ([`kind`], #1073, #2035): a text file ([`TEXT`],
//!   Markdown among them) opens in the chat's reviewer, code ([`CODE`]) and
//!   a file with no extension are left off, and any other file -- a
//!   picture, a PDF, an archive, audio, an app -- comes into the chat as a
//!   file. For code, the pull request is the link.
//! - **Links are https only** ([`check_links`]).
//! - **A path starts from the agent or room it belongs to** ([`shown`],
//!   [`in_text`]): `j2/suv-comparison.md`, `Trip/docs/plan.md`. The machine's
//!   folders and ids never show, and a folder the viewer may not see shows
//!   the file's name alone. Only what is shown changes: the stored row keeps
//!   what was written, so old rows read the same way.

use crate::ids::{ConvId, InstanceKey};
use crate::task::{Party, Row};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// At most this many links on one close.
pub const LINKS_MAX: usize = 10;
/// Each link at most this many characters.
pub const LINK_MAX: usize = 500;

/// **What is never a result: code** (#1073, LLD §5). For code, the pull
/// request is the link. A configuration or data file is a file.
pub const CODE: &[&str] = &[
    "rs", "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "go", "c", "h", "cc", "cpp", "hpp", "java",
    "kt", "swift", "rb", "php", "pl", "lua", "sh", "bash", "zsh", "fish", "ps1", "sql", "html",
    "htm", "css", "scss", "vue", "svelte",
];

/// **What is read in the reviewer, besides Markdown** (#2035; Yuki, 25 Nov):
/// the text files, by extension. The reviewer shows any text, Markdown as
/// prose and anything else as source with line numbers. Short, and only what
/// is plainly text: a file that isn't here comes as a file, and one that is
/// but the reviewer can't take (too big, not UTF-8) does too.
pub const TEXT: &[&str] = &[
    "txt", "text", "csv", "tsv", "json", "jsonl", "ndjson", "yaml", "yml", "toml", "log", "xml",
    "ini", "cfg", "conf", "rst", "adoc", "srt",
];

/// **How a result opens** (Yuki, 2026-10-13).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Opens {
    /// Into the chat's reviewer, where comments go back to the agent.
    Reviewer,
    /// Into the chat as a file.
    File,
}

/// **What a result is, by its extension** (#1073, #2035): markdown and the
/// other text files ([`TEXT`]) open in the reviewer; code, and a file with no
/// extension, isn't shown (`None`); anything else comes into the chat as a
/// file.
pub fn kind(path: &str) -> Option<Opens> {
    let ext = std::path::Path::new(path)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    if ext == "md" {
        Some(Opens::Reviewer)
    } else if CODE.contains(&ext.as_str()) {
        None
    } else if TEXT.contains(&ext.as_str()) {
        Some(Opens::Reviewer)
    } else {
        Some(Opens::File)
    }
}

/// **A close's links, checked before anything is written**: https only, at
/// most [`LINKS_MAX`], each at most [`LINK_MAX`] characters with no spaces.
/// The card draws them as links, so nothing else ever reaches it.
pub fn check_links(links: &[String]) -> Result<(), String> {
    if links.len() > LINKS_MAX {
        return Err(format!("at most {LINKS_MAX} links on a result"));
    }
    for l in links {
        let said: String = l.chars().take(60).collect();
        let host = l
            .strip_prefix("https://")
            .and_then(|r| r.split(['/', '?', '#']).next());
        if host.is_none_or(str::is_empty) {
            return Err(format!("{said:?} isn't a link: a link starts https://"));
        }
        if l.chars().count() > LINK_MAX {
            return Err(format!("{said:?}… is longer than {LINK_MAX} characters"));
        }
        if l.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!("{said:?} has a space in it, and a link has none"));
        }
        // **Nothing the card drops, and nothing hidden** (#1052's
        // follow-ups): the card draws only what it can escape plainly, and
        // an invisible character can make one link read as another.
        if l.chars()
            .any(|c| matches!(c, '"' | '\'' | '<' | '>' | '`') || hidden(c))
        {
            return Err(format!(
                "{said:?} has a character a link can't hold: quotes, <, > or an invisible one"
            ));
        }
    }
    Ok(())
}

/// **An invisible formatting character**: a direction override or isolate,
/// a zero-width one, or a soft hyphen.
fn hidden(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// **What a card's viewer may see of the install's folders**, built by the
/// harness for each card: on a seat card, its person's agents and the rooms
/// they are in; on a group card, that room alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PathView {
    /// The install's own folder, as a path in a note names it.
    pub home: String,
    /// The agents whose own folders the viewer may see: a seat card's
    /// person's.
    pub own: Vec<InstanceKey>,
    /// The install's other agents: an inbox in a room the viewer may see is
    /// named by its agent. Never split on `-`, since an id may hold one.
    pub others: Vec<InstanceKey>,
    /// The rooms whose folders the viewer may see, each with the name it
    /// shows as: a group's name, or a seat's agent.
    pub rooms: BTreeMap<ConvId, String>,
}

/// **What a room's folder is shown with** (#1055, Yuki 2026-10-22) when its
/// name doesn't begin with an emoji of its own: a one-to-one's, whose name is
/// its agent's, included.
pub const ROOM_MARK: &str = "💬";
/// **The person's share folder's mark** (#1055).
pub const SHARE_MARK: &str = "📂";
/// **An agent's own folder's mark** (#1055; Yuki: a home).
pub const HOME_MARK: &str = "🏠";

/// **`rest` in the room named `name`**, as a card shows it (#1055): with the
/// room's emoji, which is the one its name begins with, or [`ROOM_MARK`].
fn in_room(name: &str, rest: &str) -> String {
    if begins_with_emoji(name) {
        format!("{name}/{rest}")
    } else {
        format!("{ROOM_MARK} {name}/{rest}")
    }
}

/// **Whether `name` begins with an emoji**: its first character as a reader
/// sees one (a grapheme) is a pictograph or a flag, or is drawn as an emoji
/// (a keycap, or a character with the emoji presentation selector).
fn begins_with_emoji(name: &str) -> bool {
    use unicode_segmentation::UnicodeSegmentation as _;
    let Some(first) = name.graphemes(true).next() else {
        return false;
    };
    first.chars().any(|c| {
        matches!(
            c as u32,
            0x1F000..=0x1FAFF | 0x2300..=0x23FF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0xFE0F | 0x20E3
        )
    })
}

/// An agent's own folder, `rest` in it (#1055): [`HOME_MARK`].
fn at_home(agent: &str, rest: &[&str]) -> String {
    format!("{HOME_MARK} {agent}/{}", rest.join("/"))
}

/// **One result, as a viewer reads it**: its text, and how it opens -- `None`
/// for code, and for a folder the viewer may not see.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub text: String,
    pub opens: Option<Opens>,
}

/// **Where a result is, and who named it** (deploy's review of #1052): the
/// room whose folder holds it, and the party of the act that last named it.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub room: ConvId,
    pub by: Option<Party>,
    /// **When it was named**, a unix time (#1052's follow-ups): their own
    /// agent's inbox outside what they may see is theirs only as it was
    /// then.
    pub at: u64,
}

/// **A row's result `file`, at `at`, as `view` reads it.** An inbox is its
/// agent's in a room the viewer may see, or -- in any room -- when it is
/// their own agent's and that agent named the file (deploy's review of
/// #1052, I1): any member of its room can write into it.
pub fn shown(file: &str, at: &Place, view: &PathView) -> Shown {
    let alone = || Shown {
        text: last(file).to_string(),
        opens: None,
    };
    let Some(rel) = clean(file) else {
        return alone();
    };
    let visible = view.rooms.get(&at.room);
    let theirs = |k: &InstanceKey| {
        view.own.contains(k) && matches!(&at.by, Some(Party::Agent { instance }) if instance == k)
    };
    let text = match inbox(&rel, view) {
        Some((k, rest)) if visible.is_some() || theirs(k) => {
            format!("{}/{rest}", k.agent.0)
        }
        Some(_) => return alone(),
        None => match visible {
            Some(name) => in_room(name, &rel),
            None => return alone(),
        },
    };
    Shown {
        text,
        opens: kind(&rel),
    }
}

/// **The machine paths in a title or note, as `view` reads them**: a path in
/// the install's folder is shown from its agent or room, or by its name
/// alone. Anything else is left as written.
pub fn in_text(text: &str, view: &PathView) -> String {
    in_text_noting(text, view, &mut |_, _| {})
}

/// [`in_text`], telling `note` each path it shows differently: as shown,
/// and as written.
fn in_text_noting(text: &str, view: &PathView, note: &mut impl FnMut(&str, &str)) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            out.push_str(&rewrite_word(&word, view, note));
            word.clear();
            out.push(c);
        } else {
            word.push(c);
        }
    }
    out.push_str(&rewrite_word(&word, view, note));
    out
}

/// **A title edited on a card, its paths as they were written** (deploy's
/// check on #1055): the card's title box starts from `stored` as [`in_text`]
/// shows it to `view`, so a path in it comes back marked, or as its name
/// alone. Each one its person left as shown, wherever they moved it, goes
/// back to the path written there; two that read alike go back each to its
/// own, in the order they were written. One they changed, or that is part
/// of another word or path, is kept as typed.
pub fn as_written(edited: &str, stored: &str, view: &PathView) -> String {
    let mut left: Vec<(String, String)> = Vec::new();
    in_text_noting(stored, view, &mut |shown, written| {
        if !shown.is_empty() && shown != written {
            left.push((shown.to_string(), written.to_string()));
        }
    });
    let mut out = String::with_capacity(edited.len());
    let mut i = 0;
    while let Some(c) = edited[i..].chars().next() {
        let (before, here) = edited.split_at(i);
        // The longest that is whole here, and the first of those alike.
        let mut found: Option<usize> = None;
        if starts_there(before) {
            for (k, (shown, _)) in left.iter().enumerate() {
                if here.strip_prefix(shown.as_str()).is_some_and(ends_there)
                    && found.is_none_or(|f| shown.len() > left[f].0.len())
                {
                    found = Some(k);
                }
            }
        }
        match found {
            Some(k) => {
                let (shown, written) = left.remove(k);
                out.push_str(&written);
                i += shown.len();
            }
            None => {
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    out
}

/// Whether a path shown in words may begin after `before`: not inside
/// another word or path.
fn starts_there(before: &str) -> bool {
    before.chars().next_back().is_none_or(|c| !goes_on(c))
}

/// Whether a path shown in words may end where `after` begins: at a space,
/// the end, or punctuation -- a stop only when its word ends there too.
fn ends_there(after: &str) -> bool {
    let mut cs = after.chars();
    match cs.next() {
        None => true,
        Some('.' | ':' | '!' | '?') => ends_there(cs.as_str()),
        Some(c) => !goes_on(c),
    }
}

/// A character a word or a path goes on through.
fn goes_on(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '/' | '.' | '-' | '~' | '\\')
}

/// **Where each of `row`'s results is**, by index, and who named it. A
/// handed item's are its child's, in the child's room (#1022 PR 7 carries
/// them as written), the newest child first; `children` may hold any rows,
/// and only `row`'s own are read.
pub fn rooms_of(row: &Row, children: &[Row]) -> Vec<Option<Place>> {
    let n = |r: &Row| r.id.0.trim_start_matches('t').parse::<u64>().unwrap_or(0);
    let mut kids: Vec<&Row> = children
        .iter()
        .filter(|c| c.parent.as_ref() == Some(&row.id))
        .collect();
    kids.sort_by_key(|c| std::cmp::Reverse(n(c)));
    row.produced
        .iter()
        .map(|f| {
            kids.iter()
                .find_map(|c| c.produced_in.get(f))
                .or_else(|| row.produced_in.get(f))
                .cloned()
        })
        .collect()
}

/// **A path's last part**: what shows of a file whose room is unknown.
pub fn name_of(path: &str) -> &str {
    last(path)
}

/// The last part of a path: what shows of a folder the viewer may not see.
fn last(path: &str) -> &str {
    let p = path.trim().trim_end_matches('/');
    p.rsplit('/').next().unwrap_or(p)
}

/// A room-relative path, with no way out of the folder: `None` for an
/// absolute one, or one with `..`.
fn clean(file: &str) -> Option<String> {
    let f = file.trim();
    if f.starts_with('/') || f.contains('\\') {
        return None;
    }
    let mut parts = Vec::new();
    for p in f.split('/') {
        match p {
            "" | "." => {}
            ".." => return None,
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// `inbox/<human>-<agent>/rest`, for an agent of the install.
fn inbox<'a>(rel: &'a str, view: &'a PathView) -> Option<(&'a InstanceKey, &'a str)> {
    let rest = rel.strip_prefix("inbox/")?;
    let (seg, rest) = rest.split_once('/')?;
    if rest.is_empty() {
        return None;
    }
    view.own
        .iter()
        .chain(&view.others)
        .find(|k| format!("{}-{}", k.human.0, k.agent.0) == seg)
        .map(|k| (k, rest))
}

/// One word of a note: its path rewritten, its punctuation kept.
fn rewrite_word(word: &str, view: &PathView, note: &mut impl FnMut(&str, &str)) -> String {
    // **A machine path anywhere in it** (the final review's I1): inside a
    // markdown link, bold, `key=` or a `file://` URL as much as alone.
    let home = view.home.trim_end_matches('/');
    if !home.is_empty() && word.contains(&format!("{home}/")) {
        return rewrite_inside(word, home, view, note);
    }
    const OPEN: &[char] = &['(', '[', '{', '<', '"', '\'', '`', '*', '_'];
    const CLOSE: &[char] = &[
        ')', ']', '}', '>', '"', '\'', '`', '.', ',', ';', ':', '!', '?', '*', '_',
    ];
    let core = word.trim_start_matches(OPEN);
    let lead = &word[..word.len() - core.len()];
    let core_end = core.trim_end_matches(CLOSE);
    let tail = &core[core_end.len()..];
    if core_end.is_empty() || core_end.contains("://") {
        return word.to_string();
    }
    match rewrite_path(core_end, view) {
        Some(p) => {
            note(&p, core_end);
            format!("{lead}{p}{tail}")
        }
        None => word.to_string(),
    }
}

/// Each `home` path inside `word`, rewritten up to the character that ends
/// it; everything around it kept.
fn rewrite_inside(
    word: &str,
    home: &str,
    view: &PathView,
    note: &mut impl FnMut(&str, &str),
) -> String {
    const ENDS: &[char] = &[
        ')', ']', '}', '>', '<', '(', '[', '"', '\'', '`', ',', ';', '|', '*',
    ];
    let needle = format!("{home}/");
    let mut out = String::new();
    let mut rest = word;
    while let Some(at) = rest.find(&needle) {
        let before = &rest[..at];
        let start = ["file://localhost", "file://"]
            .iter()
            .find(|s| before.ends_with(**s))
            .map_or(at, |s| at - s.len());
        out.push_str(&rest[..start]);
        let tail = &rest[at..];
        let mut end = tail.find(ENDS).unwrap_or(tail.len());
        // A sentence's stop, or emphasis, after it is not the path's.
        while end > 0 && tail[..end].ends_with(['.', ':', '!', '?', '_', '*']) {
            end -= 1;
        }
        let path = &tail[..end];
        let shown = rewrite_path(path, view).unwrap_or_else(|| last(path).to_string());
        // As written: with its `file://`, which isn't shown.
        note(&shown, &rest[start..at + end]);
        out.push_str(&shown);
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// A path in the install's folder, as `view` reads it; `None` for anything
/// that isn't one, which is left as written.
fn rewrite_path(p: &str, view: &PathView) -> Option<String> {
    let home = view.home.trim_end_matches('/');
    let (rel, under_home) = match p.strip_prefix(home).and_then(|r| r.strip_prefix('/')) {
        Some(r) if !home.is_empty() => (r, true),
        _ => (p, false),
    };
    let segs: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    let alone = || Some(last(p).to_string());
    if segs.contains(&"..") {
        return if under_home || is_ours(&segs) {
            alone()
        } else {
            None
        };
    }
    match segs.as_slice() {
        // **An envoy's notes** (#971 PR 3c): its own, without the chat's
        // folder, whose name holds a one-to-one's addresses.
        ["h", human, agent, "notes", _chat, rest @ ..] if !rest.is_empty() => {
            let k = InstanceKey::new(human, agent);
            if view.own.contains(&k) {
                Some(at_home(agent, rest))
            } else {
                alone()
            }
        }
        ["h", _, _, "chats", ..] => alone(),
        ["h", human, agent, "workspace", rest @ ..] if !rest.is_empty() => {
            let k = InstanceKey::new(human, agent);
            if view.own.contains(&k) {
                Some(at_home(agent, rest))
            } else {
                alone()
            }
        }
        // **The person's share folder** (#1055), `h/<human>/share`: shown
        // only to its own person, as an agent's own folder is. A group card
        // sees no one's.
        ["h", human, "share", rest @ ..] if !rest.is_empty() => {
            if view.own.iter().any(|k| k.human.0.as_str() == *human) {
                Some(format!("{SHARE_MARK} share/{}", rest.join("/")))
            } else {
                alone()
            }
        }
        ["shared", slug, rest @ ..] if !rest.is_empty() => {
            let room = view.rooms.iter().find(|(c, _)| c.slug() == *slug);
            let rest = rest.join("/");
            // An inbox is its agent's in a room the viewer may see; who
            // wrote a path in words is nobody's word for whose it is
            // (deploy's review of #1052, I1).
            match inbox(&rest, view) {
                Some((k, r)) if room.is_some() => Some(format!("{}/{r}", k.agent.0)),
                Some(_) => alone(),
                None => match room {
                    Some((_, name)) => Some(in_room(name, &rest)),
                    None => alone(),
                },
            }
        }
        // Its room unknown, so its name alone.
        ["inbox", ..] => match inbox(rel, view) {
            Some(_) => alone(),
            None => under_home.then(|| last(p).to_string()),
        },
        // **The machine's own folders never show.**
        _ if under_home => alone(),
        _ => None,
    }
}

/// Whether these parts begin like one of the install's own paths.
/// Past any `.` and `..` it starts with (#1052's follow-ups).
fn is_ours(segs: &[&str]) -> bool {
    matches!(
        segs.iter().find(|s| !matches!(**s, "." | "..")),
        Some(&"h") | Some(&"shared") | Some(&"inbox")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{ConvId, HumanId, InstanceKey};
    use crate::task::{NewRow, Party, Pointer, TaskAct, Tasks, Verb};
    use crate::test_support::scratch;

    fn j2() -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", "j2"),
        }
    }
    fn trip() -> ConvId {
        ConvId("trip".into())
    }
    fn seat() -> ConvId {
        ConvId("seat-j2".into())
    }
    /// Yuki's seat card: his agents' folders, Trip's, and his seat with j2.
    fn yukis() -> PathView {
        PathView {
            home: "/home/vilago/.vilago".into(),
            own: vec![
                InstanceKey::new("yuki", "j1"),
                InstanceKey::new("yuki", "j2"),
            ],
            others: vec![InstanceKey::new("mia", "m3")],
            rooms: [(trip(), "Trip".to_string()), (seat(), "j2".to_string())]
                .into_iter()
                .collect(),
        }
    }
    fn close(links: &[&str], files: &[&str]) -> TaskAct {
        TaskAct::Closed {
            note: Some("done".into()),
            files: files.iter().map(|f| f.to_string()).collect(),
            decided: false,
            links: links.iter().map(|l| l.to_string()).collect(),
        }
    }

    /// Review Focus 5.
    #[test]
    fn a_link_is_https_only() {
        assert!(check_links(&["https://github.com/vilago-hq/vilago/pull/1".into()]).is_ok());
        for bad in [
            "javascript:alert(1)",
            "http://x.org",
            "https://a b",
            "https://",
            "ftp://x.org",
            "https://x.org/\ny",
            " https://x.org",
        ] {
            assert!(check_links(&[bad.to_string()]).is_err(), "{bad:?}");
        }
        let long = format!("https://x.org/{}", "a".repeat(LINK_MAX));
        assert!(
            check_links(&[long]).is_err(),
            "at most {LINK_MAX} characters"
        );
        let many: Vec<String> = (0..=LINKS_MAX)
            .map(|i| format!("https://x.org/{i}"))
            .collect();
        assert!(check_links(&many).is_err(), "at most {LINKS_MAX}");
        assert!(check_links(&many[..LINKS_MAX]).is_ok());
    }

    #[test]
    fn links_accumulate_on_the_row() {
        let t = Tasks::open(&scratch("results-links")).unwrap();
        let m = t
            .create(NewRow {
                conv: trip(),
                verb: Verb::FindOut,
                pointer: Pointer::new("suvs").unwrap(),
                to: j2(),
                ..Default::default()
            })
            .unwrap();
        t.append(
            &m.id,
            &trip(),
            Some(j2()),
            close(&["https://x.org/1"], &["docs/a.md"]),
        )
        .unwrap();
        t.append(&m.id, &trip(), None, TaskAct::Reopened { note: None })
            .unwrap();
        t.append(
            &m.id,
            &seat(),
            Some(j2()),
            close(&["https://x.org/2", "https://x.org/1"], &["b.pdf"]),
        )
        .unwrap();
        let r = t.row_raw(&m.id).unwrap().unwrap();
        assert_eq!(
            r.links,
            vec!["https://x.org/1".to_string(), "https://x.org/2".to_string()],
            "accumulated, once each"
        );
        assert_eq!(
            r.produced_in.get("docs/a.md").map(|p| (&p.room, &p.by)),
            Some((&trip(), &Some(j2()))),
            "each file in the folder of the room its act was recorded in, and who named it"
        );
        assert!(r.produced_in.values().all(|p| p.at > 0), "and when");
        assert_eq!(r.produced_in.get("b.pdf").map(|p| &p.room), Some(&seat()));
    }

    /// **Each finish keeps its own files and links** (#1096): what the page
    /// draws under that finish's words, matched by the act's sequence number.
    #[test]
    fn each_finish_keeps_its_own_files_and_links() {
        let t = Tasks::open(&scratch("results-outputs")).unwrap();
        let m = t
            .create(NewRow {
                conv: trip(),
                verb: Verb::FindOut,
                pointer: Pointer::new("suvs").unwrap(),
                to: j2(),
                ..Default::default()
            })
            .unwrap();
        let reopen = || {
            t.append(&m.id, &trip(), None, TaskAct::Reopened { note: None })
                .unwrap()
        };
        let first = t
            .append(
                &m.id,
                &trip(),
                Some(j2()),
                close(&["https://x.org/1"], &["docs/a.md"]),
            )
            .unwrap();
        reopen();
        let second = t
            .append(
                &m.id,
                &seat(),
                Some(j2()),
                close(&["https://x.org/2", "https://x.org/1"], &["b.pdf"]),
            )
            .unwrap();
        // A finish that made nothing lists nothing.
        reopen();
        let third = t
            .append(&m.id, &trip(), Some(j2()), close(&[], &[]))
            .unwrap();
        let r = t.row_raw(&m.id).unwrap().unwrap();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            r.outputs
                .iter()
                .map(|o| (o.seq, o.by.clone(), o.files.clone(), o.links.clone()))
                .collect::<Vec<_>>(),
            vec![
                (
                    first.seq,
                    Some(j2()),
                    s(&["docs/a.md"]),
                    s(&["https://x.org/1"])
                ),
                (
                    second.seq,
                    Some(j2()),
                    s(&["b.pdf"]),
                    s(&["https://x.org/2", "https://x.org/1"])
                ),
            ]
        );
        // And each finish's words say which act they came with.
        assert_eq!(
            r.notes
                .iter()
                .filter(|n| n.act == "finished")
                .map(|n| n.seq)
                .collect::<Vec<_>>(),
            vec![first.seq, second.seq, third.seq]
        );
    }

    /// #1052's follow-ups, 5: nothing the card would drop, and nothing
    /// invisible that could make a link read as another.
    #[test]
    fn a_link_holds_nothing_the_card_drops_or_hides() {
        for bad in [
            "https://x.org/\"onmouseover=x",
            "https://x.org/<b>",
            "https://x.org/a'b",
            "https://x.org/>",
            "https://x.org/\u{202e}gpj.exe",
            "https://x.org/a\u{200b}b",
            "https://x.org/a\u{2066}b",
        ] {
            assert!(check_links(&[bad.to_string()]).is_err(), "{bad:?}");
        }
        assert!(check_links(&["https://x.org/a?b=c&d=e#f".into()]).is_ok());
    }

    /// #1052's follow-ups, 4: more of the forms a path is written in.
    #[test]
    fn more_machine_path_forms_show_as_the_viewer_reads_them() {
        let v = yukis();
        let said = |t: &str| in_text(t, &v);
        assert_eq!(
            said("file://localhost/home/vilago/.vilago/h/mia/m3/workspace/x.pdf"),
            "x.pdf"
        );
        assert_eq!(said("../../h/mia/m3/workspace/plan.md"), "plan.md");
        assert_eq!(said("**h/yuki/j2/workspace/suv.md**"), "**🏠 j2/suv.md**");
        assert_eq!(said("_h/yuki/j2/workspace/suv.md_"), "_🏠 j2/suv.md_");
        assert_eq!(
            said("__/home/vilago/.vilago/h/mia/m3/workspace/x.md__"),
            "__x.md__"
        );
        assert_eq!(said("see ../src/x.rs"), "see ../src/x.rs", "not ours");
    }

    /// **An envoy's notes show as its own, never by the chat's folder** (#971
    /// PR 3c): a one-to-one's folder name holds both addresses. Its config
    /// and the rest of a chat's folder show as the file's name alone.
    #[test]
    fn an_envoys_notes_show_without_the_chats_folder() {
        let v = yukis();
        let said = |t: &str| in_text(t, &v);
        assert_eq!(
            said("h/yuki/j2/notes/d_j2_x_yuki_x/plan.md"),
            "🏠 j2/plan.md"
        );
        assert_eq!(
            said("/home/vilago/.vilago/h/yuki/j2/notes/g1/a/b.md"),
            "🏠 j2/a/b.md"
        );
        assert_eq!(said("h/mia/m3/notes/d_m3_x_mia_x/plan.md"), "plan.md");
        assert_eq!(said("h/yuki/j2/chats/d_j2_x_yuki_x/home/x.txt"), "x.txt");
    }

    /// **Three kinds** (#1073, LLD §5): markdown opens in the reviewer, code
    /// is never a result, and any other file with an extension comes into
    /// the chat. A file with no extension isn't shown.
    #[test]
    fn a_result_is_markdown_a_file_or_left_off() {
        assert_eq!(kind("docs/plan.md"), Some(Opens::Reviewer));
        assert_eq!(kind("Plan.MD"), Some(Opens::Reviewer), "whatever its case");
        // **Any text file is read in the reviewer** (#2035), by extension.
        for f in [
            "notes.txt",
            "data.csv",
            "plan.json",
            "config.yaml",
            "a.yml",
            "a.toml",
            "a.tsv",
            "a.log",
            "a.xml",
            "a.ini",
            "A.TXT",
            "x/y/z.JSON",
        ] {
            assert_eq!(kind(f), Some(Opens::Reviewer), "{f}");
        }
        // What the reviewer can't show still comes as a file.
        for f in [
            "photo.png",
            "report.pdf",
            "bundle.zip",
            "game.xdc",
            "a.mp3",
            "a.docx",
            "a.jpg",
        ] {
            assert_eq!(kind(f), Some(Opens::File), "{f}");
        }
        for code in CODE {
            assert_eq!(kind(&format!("x.{code}")), None, "{code}");
        }
        for none in [
            "Makefile",
            "README",
            ".md",
            "x.md.go",
            "src/main.go",
            "index.html",
        ] {
            assert_eq!(kind(none), None, "{none}");
        }
    }

    #[test]
    fn a_path_shows_as_its_agent_or_room() {
        let v = yukis();
        let s = |f: &str, room: &ConvId| {
            shown(
                f,
                &Place {
                    room: room.clone(),
                    by: None,
                    at: 0,
                },
                &v,
            )
        };
        let is = |text: &str, opens: Option<Opens>| Shown {
            text: text.into(),
            opens,
        };
        // A non-member's inbox is its agent's.
        assert_eq!(
            s("inbox/yuki-j2/suv.md", &trip()),
            is("j2/suv.md", Some(Opens::Reviewer))
        );
        // A room's own folder is the room's.
        assert_eq!(
            s("docs/plan.md", &trip()),
            is("💬 Trip/docs/plan.md", Some(Opens::Reviewer))
        );
        // A seat's folder is its agent's.
        assert_eq!(
            s("notes.pdf", &seat()),
            is("💬 j2/notes.pdf", Some(Opens::File))
        );
        // A room the viewer may not see: its name alone, opening nowhere.
        let work = ConvId("work".into());
        assert_eq!(s("docs/plan.md", &work), is("plan.md", None));
        assert_eq!(s("inbox/mia-m3/x.md", &work), is("x.md", None));
        // An inbox in a room they may see is that room's, and named by its agent.
        assert_eq!(
            s("inbox/mia-m3/x.md", &trip()),
            is("m3/x.md", Some(Opens::Reviewer))
        );
        // Code shows, and never opens.
        assert_eq!(s("src/main.go", &trip()), is("💬 Trip/src/main.go", None));
        // Never a way out of the folder.
        assert_eq!(
            s("../../h/mia/m3/workspace/secret.md", &trip()),
            is("secret.md", None)
        );
        assert_eq!(s("docs/../../work/plan.md", &trip()), is("plan.md", None));
        assert_eq!(s("/etc/hosts.txt", &trip()), is("hosts.txt", None));
    }

    /// Deploy's review of #1052, I1: their own agent's inbox in a room they
    /// may not see is theirs only when that agent named the file -- any
    /// member there can write into it.
    #[test]
    fn an_inbox_is_trusted_only_from_its_own_agent() {
        let v = yukis();
        let family = ConvId("family".into());
        let by = |h: &str, a: &str| Place {
            room: family.clone(),
            by: Some(Party::Agent {
                instance: InstanceKey::new(h, a),
            }),
            at: 0,
        };
        assert_eq!(
            shown("inbox/yuki-j1/report.pdf", &by("yuki", "j1"), &v),
            Shown {
                text: "j1/report.pdf".into(),
                opens: Some(Opens::File)
            },
            "j1 named it"
        );
        assert_eq!(
            shown("inbox/yuki-j1/report.pdf", &by("mia", "m3"), &v),
            Shown {
                text: "report.pdf".into(),
                opens: None
            },
            "m3 put it there"
        );
        let nobody = Place {
            room: family.clone(),
            by: None,
            at: 0,
        };
        assert_eq!(shown("inbox/yuki-j1/report.pdf", &nobody, &v).opens, None);
        // In words, an inbox is its agent's only in a room they may see.
        assert_eq!(
            in_text(
                "/home/vilago/.vilago/shared/family/inbox/yuki-j1/report.pdf",
                &v
            ),
            "report.pdf"
        );
    }

    #[test]
    fn machine_paths_in_words_show_as_the_viewer_reads_them() {
        let v = yukis();
        let said = |t: &str| in_text(t, &v);
        assert_eq!(
            said("see /home/vilago/.vilago/h/yuki/j2/workspace/suv.md for it"),
            "see 🏠 j2/suv.md for it"
        );
        assert_eq!(
            said("(/home/vilago/.vilago/shared/trip/docs/plan.md)."),
            "(💬 Trip/docs/plan.md)."
        );
        assert_eq!(said("h/yuki/j1/workspace/out/a.pdf"), "🏠 j1/out/a.pdf");
        assert_eq!(
            said("/home/vilago/.vilago/h/mia/m3/workspace/plan.md"),
            "plan.md",
            "another person's agent's folder"
        );
        assert_eq!(
            said("/home/vilago/.vilago/shared/work/docs/plan.md"),
            "plan.md",
            "a room they may not see"
        );
        assert_eq!(
            said("/home/vilago/.vilago/shared/trip/inbox/yuki-j2/x.md"),
            "j2/x.md"
        );
        assert_eq!(said("inbox/yuki-j2/x.md"), "x.md", "its room unknown");
        assert_eq!(
            said("/home/vilago/.vilago/tasks.jsonl"),
            "tasks.jsonl",
            "the machine's own folders never show"
        );
        let kept = "edit src/shared/x.rs, see https://github.com/h/yuki/j2/workspace/x; 1/2 done";
        assert_eq!(said(kept), kept, "anything else is left as written");
    }

    /// The final review's I1: a machine path inside markdown or other
    /// punctuation is rewritten too.
    #[test]
    fn machine_paths_inside_markdown_show_as_the_viewer_reads_them() {
        let v = yukis();
        let said = |t: &str| in_text(t, &v);
        assert_eq!(
            said("Done: [plan](/home/vilago/.vilago/h/mia/m3/workspace/plan.md)."),
            "Done: [plan](plan.md)."
        );
        assert_eq!(
            said("**/home/vilago/.vilago/h/yuki/j2/workspace/suv.md**"),
            "**🏠 j2/suv.md**"
        );
        assert_eq!(
            said("path=/home/vilago/.vilago/shared/trip/docs/plan.md,"),
            "path=💬 Trip/docs/plan.md,"
        );
        assert_eq!(
            said("file:///home/vilago/.vilago/h/mia/m3/workspace/x.pdf"),
            "x.pdf"
        );
        assert_eq!(
            said("href=\"/home/vilago/.vilago/tasks.jsonl\""),
            "href=\"tasks.jsonl\""
        );
        assert_eq!(
            said("a=/home/vilago/.vilago/h/yuki/j1/workspace/a.md;b=/home/vilago/.vilago/shared/work/b.md"),
            "a=🏠 j1/a.md;b=b.md"
        );
    }

    /// **A title edited on a card keeps its paths** (deploy's check on
    /// #1055): the card's title box starts from the title as [`in_text`]
    /// shows it, so each path its person left as shown -- marked, or its
    /// name alone -- goes back to the one written there, wherever they moved
    /// it; two that read alike go back each to its own, in order; and one
    /// they changed, or that is part of another word, is kept as typed.
    #[test]
    fn a_title_edited_on_a_card_keeps_its_paths() {
        let v = yukis();
        let back = |edited: &str, stored: &str| as_written(edited, stored, &v);
        let mine = "read /home/vilago/.vilago/h/yuki/j2/workspace/suv.md";
        assert_eq!(in_text(mine, &v), "read 🏠 j2/suv.md");
        assert_eq!(
            back("read 🏠 j2/suv.md tonight", mine),
            "read /home/vilago/.vilago/h/yuki/j2/workspace/suv.md tonight"
        );
        assert_eq!(back(&in_text(mine, &v), mine), mine, "left as it was");
        // Moved, in other punctuation, with a room's folder beside it.
        let two = "(h/yuki/j1/workspace/a.md) and shared/trip/docs/plan.md.";
        assert_eq!(in_text(two, &v), "(🏠 j1/a.md) and 💬 Trip/docs/plan.md.");
        assert_eq!(
            back("first 💬 Trip/docs/plan.md, then **🏠 j1/a.md**!", two),
            "first shared/trip/docs/plan.md, then **h/yuki/j1/workspace/a.md**!"
        );
        // Inside markdown, and a file:// link, as written.
        let linked = "[plan](/home/vilago/.vilago/h/mia/m3/workspace/plan.md) \
                      file:///home/vilago/.vilago/h/yuki/j2/workspace/x.pdf";
        assert_eq!(in_text(linked, &v), "[plan](plan.md) 🏠 j2/x.pdf");
        assert_eq!(
            back("[the plan](plan.md) 🏠 j2/x.pdf", linked),
            "[the plan](/home/vilago/.vilago/h/mia/m3/workspace/plan.md) \
             file:///home/vilago/.vilago/h/yuki/j2/workspace/x.pdf"
        );
        // Two that read alike, each back to its own, and no more of them
        // than were written.
        let alike = "h/mia/m3/workspace/a/plan.md vs h/mia/m3/workspace/b/plan.md";
        assert_eq!(in_text(alike, &v), "plan.md vs plan.md");
        assert_eq!(
            back("plan.md, plan.md, plan.md", alike),
            "h/mia/m3/workspace/a/plan.md, h/mia/m3/workspace/b/plan.md, plan.md"
        );
        // Changed, or part of another word or path: kept as typed.
        assert_eq!(back("read 🏠 j2/suv2.md", mine), "read 🏠 j2/suv2.md");
        assert_eq!(
            back("myplan.md, docs/plan.md, plan.md.bak", alike),
            "myplan.md, docs/plan.md, plan.md.bak"
        );
    }

    /// **Only the paths the old title had go back** (deploy's review): a path
    /// typed in its shown form -- marked, or a name alone -- stays as typed,
    /// so nobody points a title at another chat's folder by writing how one
    /// is shown.
    #[test]
    fn a_path_typed_as_shown_stays_as_typed() {
        let v = yukis();
        let back = |edited: &str, stored: &str| as_written(edited, stored, &v);
        for typed in [
            "call 🏠 j2/suv.md",
            "call 💬 Trip/docs/plan.md",
            "call 📂 share/x.md",
            "call j2/x.md",
            "call plan.md",
        ] {
            assert_eq!(
                back(typed, "call the bank"),
                typed,
                "no path in the old title"
            );
        }
        // The one the old title had goes back; one typed beside it doesn't.
        assert_eq!(
            back(
                "read 🏠 j2/suv.md and 💬 Trip/docs/plan.md",
                "read h/yuki/j2/workspace/suv.md"
            ),
            "read h/yuki/j2/workspace/suv.md and 💬 Trip/docs/plan.md"
        );
    }

    /// **Each kind of folder reads differently** (#1055, Yuki 2026-10-22):
    /// - a room's folder with the room's emoji, the one its name begins with,
    ///   or 💬 when it has none -- a one-to-one's name is its agent's;
    /// - the person's share folder with 📂, theirs only;
    /// - an agent's own folder with 🏠.
    ///
    /// An inbox in a room stays named by its agent, unmarked, and a folder
    /// the viewer may not see keeps the file's name alone.
    #[test]
    fn each_kind_of_folder_reads_differently() {
        let mut v = yukis();
        for (c, name) in [
            ("ski", "🎿 Ski week"),
            ("jp", "🇯🇵 Japan"),
            ("one", "1️⃣ First"),
        ] {
            v.rooms.insert(ConvId(c.into()), name.into());
        }
        let said = |t: &str| in_text(t, &v);
        let room = |slug: &str| format!("/home/vilago/.vilago/shared/{slug}/docs/plan.md");
        assert_eq!(said(&room("trip")), "💬 Trip/docs/plan.md");
        assert_eq!(
            said(&room("ski")),
            "🎿 Ski week/docs/plan.md",
            "not a second"
        );
        assert_eq!(said(&room("jp")), "🇯🇵 Japan/docs/plan.md", "a flag");
        assert_eq!(said(&room("one")), "1️⃣ First/docs/plan.md", "a keycap");
        assert_eq!(said(&room("seat-j2")), "💬 j2/docs/plan.md", "a one-to-one");
        assert_eq!(
            said("/home/vilago/.vilago/h/yuki/share/menu.md"),
            "📂 share/menu.md"
        );
        assert_eq!(
            said("wrote /home/vilago/.vilago/h/yuki/share/trip/menu.md."),
            "wrote 📂 share/trip/menu.md."
        );
        assert_eq!(
            said("/home/vilago/.vilago/h/mia/share/menu.md"),
            "menu.md",
            "Mia's"
        );
        assert_eq!(
            said("/home/vilago/.vilago/h/yuki/j2/workspace/suv.md"),
            "🏠 j2/suv.md"
        );
        assert_eq!(
            said("/home/vilago/.vilago/shared/trip/inbox/yuki-j2/x.md"),
            "j2/x.md"
        );
        // A group card sees no one's own folders: a share is its name alone.
        let group = PathView {
            own: Vec::new(),
            ..yukis()
        };
        assert_eq!(
            in_text("/home/vilago/.vilago/h/yuki/share/menu.md", &group),
            "menu.md"
        );
        // A card's results read the same way, and still open.
        let at = |c: &str| Place {
            room: ConvId(c.into()),
            by: None,
            at: 0,
        };
        let ski = shown("docs/plan.md", &at("ski"), &v);
        assert_eq!(ski.text, "🎿 Ski week/docs/plan.md");
        assert_eq!(ski.opens, Some(Opens::Reviewer));
        assert_eq!(
            shown("docs/plan.md", &at("trip"), &v).text,
            "💬 Trip/docs/plan.md"
        );
    }

    /// A handed item's results are its child's, in the child's room
    /// (#1022 PR 7 carries them as written).
    #[test]
    fn a_handed_items_result_is_in_its_childs_room() {
        let t = Tasks::open(&scratch("results-rooms")).unwrap();
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        let it = t
            .create(NewRow {
                conv: trip(),
                verb: Verb::FindOut,
                pointer: Pointer::new("suvs").unwrap(),
                to: yuki.clone(),
                ..Default::default()
            })
            .unwrap();
        let j1 = Party::Agent {
            instance: InstanceKey::new("yuki", "j1"),
        };
        t.append(
            &it.id,
            &trip(),
            Some(j1.clone()),
            TaskAct::Failed {
                note: Some("half".into()),
                files: vec!["docs/draft.md".into()],
            },
        )
        .unwrap();
        t.append(
            &it.id,
            &trip(),
            Some(yuki.clone()),
            TaskAct::Reopened { note: None },
        )
        .unwrap();
        let child = t
            .create_checked(
                NewRow {
                    conv: seat(),
                    by: Some(yuki.clone()),
                    verb: Verb::FindOut,
                    pointer: Pointer::new("suvs").unwrap(),
                    to: j2(),
                    parent: Some(it.id.clone()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        t.append(&child.id, &seat(), Some(j2()), close(&[], &["suv.md"]))
            .unwrap();
        // The settle's copy, recorded where the item was raised.
        t.append(&it.id, &trip(), Some(j2()), close(&[], &["suv.md"]))
            .unwrap();
        let item = t.row_raw(&it.id).unwrap().unwrap();
        let kids = vec![t.row_raw(&child.id).unwrap().unwrap()];
        assert_eq!(
            rooms_of(&item, &kids)
                .into_iter()
                .map(|p| p.map(|p| (p.room, p.by)))
                .collect::<Vec<_>>(),
            vec![Some((trip(), Some(j1))), Some((seat(), Some(j2())))],
            "the item's own file in its room, the child's in the child's"
        );
    }
}
