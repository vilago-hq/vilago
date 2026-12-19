//! **Tags on tasks** (#2080; `docs/designs/2026-11-29-tags-on-tasks.md`,
//! sections 1 to 3): a word a task is filed under, `#parents`.
//!
//! **A tag belongs to the task.** There's no list of tags and no owner of a
//! word: the tags in use are the ones on the rows a viewer can see. So
//! nothing here reads who may see what, and a tag never changes it:
//! [`may_see`](super::may_see), [`all_may_see`](super::all_may_see) and
//! [`readers`](super::readers) read no tag.

use super::model::Row;

/// **At most this many tags on a task** (#2080, pick 6).
pub const TAGS_MAX: usize = 5;

/// **The longest tag**, in characters after its `#`: a letter, then up to 31.
pub const TAG_MAX: usize = 32;

/// **`word` as a tag, in the form it's kept in**, or `None` (#2080, §1): an
/// optional `#`, a letter, then up to 31 of `a-z`, `0-9`, `_` and `-`, in
/// lower case, so `#Parents` is `parents`. **Not a number, nor a task id**:
/// `#2080` starts with a digit, and `#t123` is a `t` and only digits, so both
/// stay text in a title.
pub fn tag_of(word: &str) -> Option<String> {
    let w = word.strip_prefix('#').unwrap_or(word);
    let mut rest = w.chars();
    if !rest.next()?.is_ascii_alphabetic() || w.len() > TAG_MAX {
        return None;
    }
    if !rest.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    let kept = w.to_ascii_lowercase();
    let a_task_id =
        kept.len() > 1 && kept.starts_with('t') && kept[1..].bytes().all(|b| b.is_ascii_digit());
    (!a_task_id).then_some(kept)
}

/// **`tag` added to `tags`**, in its kept form (#2080, §2): when it is a tag,
/// isn't there already, and there are fewer than [`TAGS_MAX`]. Whether it
/// was: a duplicate or a sixth changes nothing.
pub fn add_tag(tags: &mut Vec<String>, tag: &str) -> bool {
    match tag_of(tag) {
        Some(t) if tags.len() < TAGS_MAX && !tags.contains(&t) => {
            tags.push(t);
            true
        }
        _ => false,
    }
}

/// **`tag` taken off `tags`** (#2080, §2). Whether it was there.
pub fn remove_tag(tags: &mut Vec<String>, tag: &str) -> bool {
    let Some(t) = tag_of(tag) else {
        return false;
    };
    let had = tags.len();
    tags.retain(|x| *x != t);
    tags.len() != had
}

/// **A title with its tags lifted out**, and the tags (#2080, §1, pick 1):
/// each `#word` in [`tag_of`]'s form, at the start of the title or after a
/// space, is taken out, and the spaces either side close up -- "Call the
/// bank #parents" is "Call the bank", tagged `parents`. `C#`, `#2080`, and a
/// `#word` with more after it ("#parents,") stay. A second `#parents` is the
/// same tag, and a sixth stays in the title. **A title that would be left
/// empty keeps its words**, and is tagged as well.
///
/// **The harness lifts from every title a row is made with**, in
/// [`NewRow`](super::NewRow)'s one `Created`, so a person's New task and an
/// agent's `assign_task`, `take_on` and a stop's `then` agree. A `#word` in a
/// note, or in a person's notes, stays text. **The title it's made with keeps
/// the words** only while [`LIFT_REMOVES_FROM_TITLE`] is off: see [`title_and_tags`].
pub fn lift_tags(title: &str) -> (String, Vec<String>) {
    let mut tags = Vec::new();
    let mut kept = Vec::new();
    for word in title.split(' ') {
        match word.starts_with('#').then(|| tag_of(word)).flatten() {
            Some(t) if tags.contains(&t) => {}
            Some(t) if tags.len() < TAGS_MAX => tags.push(t),
            _ => kept.push(word),
        }
    }
    let rest = kept.join(" ");
    let rest = rest.trim();
    if tags.is_empty() || rest.is_empty() {
        (title.to_string(), tags)
    } else {
        (rest.to_string(), tags)
    }
}

/// **Whether a row's title loses the tags lifted from it** (j2 on #2091):
/// it does now the Board draws them as chips (#2087), so "Call the bank
/// #parents" is "Call the bank", tagged `parents`. It was `false` until that
/// PR, so a word wasn't simply gone where nothing showed a tag. The tests
/// are written for either value.
pub const LIFT_REMOVES_FROM_TITLE: bool = true;

/// **A title as a row is made with it, and the tags lifted from it** (#2080,
/// §1; j2 on #2091): [`lift_tags`]'s tags, and its title without them when
/// `removes`, else the title as typed. A row is made with
/// [`LIFT_REMOVES_FROM_TITLE`].
pub fn title_and_tags(title: &str, removes: bool) -> (String, Vec<String>) {
    let (rest, tags) = lift_tags(title);
    if removes {
        (rest, tags)
    } else {
        (title.to_string(), tags)
    }
}

// ---- PR B (#2085): what the tools read of tags ------------------------------

/// **At most this many tags in a reader's "Tags in use"** (#2080, §5).
pub const TAGS_IN_USE_MAX: usize = 20;

/// **What's left's open rows at most** (#2080, §4, §6): past that, the newest,
/// and the count of all.
pub const LEFT_OPEN_MAX: usize = 100;

/// **What's left's ended rows, a page** (#2080, §4).
pub const LEFT_ENDED_PAGE: usize = 20;

/// **Whether a row counts as open for its tags** (#2080, §4): open, claimed,
/// asked or put off, Someday included.
pub fn tag_open(r: &Row) -> bool {
    !r.state.is_terminal() && !r.dropped
}

/// **Whether it counts as done** (#2080, §4): closed, decided, failed,
/// declined or cancelled. Not a deleted one.
pub fn tag_done(r: &Row) -> bool {
    r.state.is_terminal() && !r.dropped
}

/// **The tags in use on `rows`** (#2080, §5): each tag on an open one, with
/// how many, most first and then by name, at most [`TAGS_IN_USE_MAX`]. Only
/// `rows`' own: a reader gives it the rows its answer is drawn from, so it
/// never names a tag on a row the reader can't see.
pub fn tags_in_use(rows: &[Row]) -> Vec<(String, usize)> {
    let mut open: std::collections::BTreeMap<&str, usize> = Default::default();
    for r in rows.iter().filter(|r| tag_open(r)) {
        for t in &r.tags {
            *open.entry(t).or_default() += 1;
        }
    }
    let mut out: Vec<(String, usize)> = open.into_iter().map(|(t, n)| (t.to_string(), n)).collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(TAGS_IN_USE_MAX);
    out
}

/// **"Tags in use: #hashtags (3 open), #gemini (2 open)"** (#2080, §5): the
/// line a reader starts with, from [`tags_in_use`], or `None` when no row of
/// `rows` has an open tag.
pub fn tags_in_use_line(rows: &[Row]) -> Option<String> {
    let used = tags_in_use(rows);
    (!used.is_empty()).then(|| {
        let said: Vec<String> = used
            .iter()
            .map(|(t, n)| format!("#{t} ({n} open)"))
            .collect();
        format!("Tags in use: {}", said.join(", "))
    })
}

/// **A new tag one letter off one in `had`**, or the same with an `s`
/// (#2080, decision 5): the tag it's close to, so the answer can say "#parent
/// is new: you have #parents". `None` when `tag` is in `had`, or close to
/// none of them. A warning, never a refusal.
pub fn near_miss<'a>(tag: &str, had: &'a [String]) -> Option<&'a String> {
    let t = tag_of(tag)?;
    if had.contains(&t) {
        return None;
    }
    had.iter().find(|h| one_edit_apart(&t, h))
}

/// Whether two tags (ASCII) are one letter changed, added or taken apart.
fn one_edit_apart(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    match a.len().abs_diff(b.len()) {
        0 => a.iter().zip(b).filter(|(x, y)| x != y).count() == 1,
        1 => {
            let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
            let same = short.iter().zip(long).take_while(|(x, y)| x == y).count();
            short[same..] == long[same + 1..]
        }
        _ => false,
    }
}

/// **What's left for a tag** (#2080, §4, decision 4): its open rows among
/// `rows`, newest first, at most [`LEFT_OPEN_MAX`]; how many there are, and
/// in how many chats; how many are done; and the newest `ended_max` of
/// those, with whether there are more.
#[derive(Clone, Debug, PartialEq)]
pub struct WhatsLeft {
    pub tag: String,
    pub open: usize,
    pub done: usize,
    pub chats: usize,
    pub rows: Vec<Row>,
    pub ended: Vec<Row>,
    pub more: bool,
}

/// **What's left for `tag` among `rows`** -- a person's own view (#2080,
/// decision 4): **one function**, which `person_tasks {tag}` calls and the
/// Board's page will (#2086), so the two can't disagree. `None` when `tag`
/// isn't one.
pub fn whats_left(rows: &[Row], tag: &str, ended_max: usize) -> Option<WhatsLeft> {
    let tag = tag_of(tag)?;
    let newest = |r: &&Row| {
        std::cmp::Reverse((
            r.created_at,
            r.id.0.trim_start_matches('t').parse::<u64>().unwrap_or(0),
        ))
    };
    let mut open: Vec<&Row> = rows
        .iter()
        .filter(|r| r.tags.contains(&tag) && tag_open(r))
        .collect();
    let mut done: Vec<&Row> = rows
        .iter()
        .filter(|r| r.tags.contains(&tag) && tag_done(r))
        .collect();
    open.sort_by_key(newest);
    done.sort_by_key(|r| std::cmp::Reverse((r.ended_at, r.last_moved)));
    let chats = open
        .iter()
        .map(|r| &r.origin)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    Some(WhatsLeft {
        open: open.len(),
        done: done.len(),
        chats,
        more: done.len() > ended_max,
        rows: open.into_iter().take(LEFT_OPEN_MAX).cloned().collect(),
        ended: done.into_iter().take(ended_max).cloned().collect(),
        tag,
    })
}
