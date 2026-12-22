//! What an agent is called.
//!
//! Two parts, and they do different jobs:
//!
//! - a **serial** — `j1`, `j2` — the human's first initial and a number. This
//!   is the [`AgentId`](crate::AgentId): short, typed often, and what appears in
//!   paths, config and addressing.
//! - a **display name** — `Ariel - j1` — its name and then its serial, which is
//!   what a person sees in a chat. New agents take the first free name on
//!   [`LIST`]. The serial stays the same when the name changes.
//!
//! **The name first** (Yuki, 2026-10-28, #1299): a person reads an agent by
//! what it is called, and the serial is the part they type. Composed here
//! alone ([`compose`]), so no surface can put them the other way round. What
//! somebody wrote is read back by
//! [`Humans::agent_written`](crate::Humans::agent_written), which also takes
//! the older `j1 - Unu`: old messages, notes and models' habits still write it.
//!
//! Ported from n-way, where the same convention was used.
//!
//! **Why a serial rather than a chosen name.** An agent is created by asking for
//! one, often mid-conversation, and stopping to name it is friction at exactly
//! the wrong moment. A serial is available immediately, never collides, and
//! never means something in a room it was not meant to. A person who wants
//! `scout` can still have it — this is the default, not a restriction.
//!
//! **Why Esperanto.** The number has to be pronounceable so people can say it
//! aloud, and it should not read as an English word that means something else
//! in a room. Esperanto numerals are regular, so the mapping stays mechanical
//! at any size rather than becoming a table someone has to extend.
//!
//! **Why the list, from 19 Dec 2026.** The owner wanted friendlier names than
//! a number, however pronounceable: a new agent now takes the first name on
//! [`LIST`] that none of its person's agents is called, and the Esperanto
//! number carries on once the hundred are used. Fairies, house spirits and
//! Norse dwarves, all folklore, Shakespeare or Drayton's 1627 *Nymphidia*, so
//! free to use, and none clearly a man's or a woman's. The name is **stored**
//! when the agent is made, as if its person had given it: were the list to
//! replace [`word_for`], every agent would be renamed at the next start, and
//! a later change to the list would rename them again. The agents that
//! predate the list were renamed once, behind a marker
//! ([`Humans::rename_defaults`](crate::Humans::rename_defaults)), and the
//! number word they had still finds them.

/// **The hundred friendly names, in the order they are given.** The owner
/// chose the names on 19 Dec 2026 and reordered the first ten on 20 Dec 2026.
/// Ariel, Nisse, Brownie, Tomte and Puck come first, followed by Pease,
/// Moth, Blossom, Cobweb and Mustardseed.
///
/// The list draws on Shakespeare's fairies, house spirits, Queen Mab's maids,
/// kinds of fairy, then Norse dwarves spelled plainly. Names owned by
/// companies or estates are left out on purpose, and so are dwarf names that
/// mean something grim or read as Tolkien's. Stored names survive reordering.
pub const LIST: [&str; 100] = [
    "Ariel",
    "Nisse",
    "Brownie",
    "Tomte",
    "Puck",
    "Pease",
    "Moth",
    "Blossom",
    "Cobweb",
    "Mustardseed",
    "Hob",
    "Menehune",
    "Kodama",
    "Kobold",
    "Heinzel",
    "Domovoi",
    "Duende",
    "Lutin",
    "Follet",
    "Tonttu",
    "Bwbach",
    "Aziza",
    "Bucca",
    "Spriggan",
    "Muryan",
    "Hop",
    "Mop",
    "Drop",
    "Pip",
    "Trip",
    "Skip",
    "Tib",
    "Pinch",
    "Pin",
    "Tick",
    "Quick",
    "Jin",
    "Win",
    "Pixie",
    "Sprite",
    "Wisp",
    "Nixie",
    "Robin",
    "Pillywiggin",
    "Gnome",
    "Sylph",
    "Zashiki",
    "Haltija",
    "Ellyll",
    "Elf",
    "Nori",
    "Ori",
    "Dori",
    "Fili",
    "Kili",
    "Oin",
    "Austri",
    "Vestri",
    "Nordri",
    "Sudri",
    "Nyi",
    "Nidi",
    "Dis",
    "Vitr",
    "Litr",
    "Nyr",
    "Thekk",
    "Frosti",
    "Bifur",
    "Yngvi",
    "Alf",
    "Ai",
    "Anar",
    "Vindalf",
    "Fundin",
    "Har",
    "Hefti",
    "Vili",
    "Hanar",
    "Frar",
    "Loni",
    "Jari",
    "Gloi",
    "Skirfir",
    "Virfir",
    "Hornbori",
    "Draupnir",
    "Regin",
    "Andvari",
    "Brokk",
    "Eitri",
    "Sindri",
    "Alvis",
    "Nabbi",
    "Lofar",
    "Berling",
    "Grer",
    "Veig",
    "Nyrad",
    "Ivaldi",
];

/// **The first name on [`LIST`] that none of `taken` is**, ASCII case aside:
/// what a person's next agent is called. `None` once every one is taken,
/// when the Esperanto number carries on. Per person: the caller passes the
/// names that person's agents have, so a freed name is given again and a
/// person with none gets `Ariel`.
pub fn next_list_name<'a>(taken: impl IntoIterator<Item = &'a str>) -> Option<&'static str> {
    let taken: Vec<&str> = taken.into_iter().collect();
    LIST.iter()
        .copied()
        .find(|n| !taken.iter().any(|t| t.trim().eq_ignore_ascii_case(n)))
}

/// The Esperanto numerals this builds from. Regular above twenty, which is the
/// property that keeps this mechanical.
const UNITS: [&str; 10] = [
    "", "unu", "du", "tri", "kvar", "kvin", "ses", "sep", "ok", "naŭ",
];

/// The number, in Esperanto, lowercase.
///
/// Returns `None` above 9999, where the convention stops being useful and a
/// caller should say so rather than print something confident and wrong.
pub fn esperanto(n: u32) -> Option<String> {
    if n == 0 || n > 9999 {
        return None;
    }
    let mut out = String::new();
    let mut push = |s: &str| {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(s);
    };

    let thousands = n / 1000;
    if thousands > 0 {
        // "mil", not "unu mil", at exactly one thousand.
        if thousands == 1 {
            push("mil");
        } else {
            push(&format!("{}mil", UNITS[thousands as usize]));
        }
    }
    let hundreds = (n / 100) % 10;
    if hundreds > 0 {
        if hundreds == 1 {
            push("cent");
        } else {
            push(&format!("{}cent", UNITS[hundreds as usize]));
        }
    }
    let tens = (n / 10) % 10;
    if tens > 0 {
        if tens == 1 {
            push("dek");
        } else {
            push(&format!("{}dek", UNITS[tens as usize]));
        }
    }
    let units = n % 10;
    if units > 0 {
        push(UNITS[units as usize]);
    }
    Some(out)
}

/// A short, unique stand-in for a person, used as the front of their agents'
/// serials: `j` for Yuki, `ak` for Andrej Karpathy.
///
/// **Uniqueness lives here, not in the number.** Everyone's first agent is
/// number one — `Unu - j1` and `Unu - a1` — because a person should not have to
/// explain why their first agent is called four. Two people cannot share a
/// prefix, so the serials stay distinct without the numbering being global.
///
/// Tried in order, first one free wins: the first initial, then first-and-last
/// initials, then a growing prefix of the first name, then that first initial
/// with a spare letter. **Asking would be better** than the last two — a person
/// knows what they would like to be called — and this is what the harness does
/// when there is nobody to ask.
///
/// **Allocated once and stored.** Recomputing it later would silently rename
/// every agent a person has the moment somebody with the same initial joins.
pub fn prefix(name: &str, taken: &[&str]) -> String {
    let words: Vec<&str> = name
        .split_whitespace()
        .filter(|w| w.chars().any(|c| c.is_ascii_alphabetic()))
        .collect();
    let letters = |w: &str| -> Vec<char> {
        w.chars()
            .filter(|c| c.is_ascii_alphabetic())
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };

    let mut tries: Vec<String> = Vec::new();
    if let Some(first) = words.first().map(|w| letters(w)) {
        if let Some(c) = first.first() {
            tries.push(c.to_string());
        }
        if words.len() > 1 {
            if let (Some(a), Some(b)) = (first.first(), letters(words[words.len() - 1]).first()) {
                tries.push(format!("{a}{b}"));
            }
        }
        for k in 2..=first.len().min(4) {
            tries.push(first[..k].iter().collect());
        }
    }
    if tries.is_empty() {
        // A name with no letters in it at all. A serial has to be usable in a
        // path and an address, so an arbitrary letter beats refusing to name
        // somebody's agents.
        tries.push("a".to_string());
    }
    for t in &tries {
        if !taken.contains(&t.as_str()) {
            return t.clone();
        }
    }
    // Nothing derived from the name is free. A letter appended to the initial
    // still reads as theirs, where a number would collide with a serial.
    let base = tries.first().cloned().unwrap_or_else(|| "a".to_string());
    for c in 'a'..='z' {
        let t = format!("{base}{c}");
        if !taken.contains(&t.as_str()) {
            return t;
        }
    }
    base
}

/// The serial for a person's nth agent: their prefix and the number.
pub fn serial(prefix: &str, n: u32) -> String {
    format!("{prefix}{n}")
}

/// The number in a serial, if it is one. The inverse of [`serial`].
///
/// **Beside `serial` so the two cannot drift**, which is the whole reason this
/// exists rather than each caller taking the string apart itself.
///
/// [`prefix`] allocates ONE TO FOUR letters — `j`, `ak`, `yuki`, `yukis` — so
/// recovering the number means stripping every leading letter and not just the
/// first. A caller that strips one letter gets `"k1"` from `ak1`, fails to
/// parse it, and concludes the string is not a serial at all; it then shows
/// `ak1` where the account's own display name is `Unu - ak1`, and a person
/// reading the room is told there is no Unu in it. That was live for everybody
/// past the first person with a given initial.
pub fn number(serial_: &str) -> Option<u32> {
    let digits = serial_.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    // All digits and no prefix is not a serial, and neither is all letters.
    if digits.is_empty() || digits.len() == serial_.len() {
        return None;
    }
    digits.parse().ok()
}

/// **An agent's name and its serial, as every surface shows them**:
/// `Reviewer - j3`. The one place the order is decided (#1299).
///
/// A name that is empty, or is the serial itself, shows the serial alone
/// rather than `j3 - j3`.
pub fn compose(serial_: &str, name: &str) -> String {
    let name = name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case(serial_) {
        return serial_.to_string();
    }
    format!("{name} - {serial_}")
}

/// **The number word an agent is called until its person names it**: `Tri`
/// for `j3`, capitalised. `None` for a chosen name, which has no number, and
/// above the range [`esperanto`] covers.
pub fn word_for(serial_: &str) -> Option<String> {
    word(number(serial_)?)
}

/// The number in Esperanto, capitalised: `Dek du` for 12.
fn word(n: u32) -> Option<String> {
    let word = esperanto(n)?;
    let mut c = word.chars();
    Some(match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => word,
    })
}

/// What a person sees: `Unu - j1`.
///
/// Falls back to the serial alone above the range [`esperanto`] covers, rather
/// than inventing a word.
pub fn display(serial_: &str, n: u32) -> String {
    match word(n) {
        Some(w) => compose(serial_, &w),
        None => serial_.to_string(),
    }
}

/// **Where the serial may be in what somebody wrote for an agent**, in the
/// order to look: the last part, as `Unu - j1` is shown since #1299, then the
/// first, as `j1 - Unu` was before -- which old messages, task notes and
/// models' habits still write. What was written, trimmed, when it has no
/// `" - "`.
///
/// **Which of them is a serial is the caller's to say**, from the agents it
/// knows ([`Humans::agent_written`](crate::Humans::agent_written)): `Area51`
/// in `j3 - Area51` reads like a serial and is j3's name, and `scout` is a
/// serial with no number at all. Two callers took the part before `" - "` as
/// the serial, which is right only while the serial comes first.
pub fn serial_ends(written: &str) -> Vec<&str> {
    let t = written.trim();
    match (t.rsplit_once(" - "), t.split_once(" - ")) {
        (Some((_, last)), Some((first, _))) => vec![last.trim(), first.trim()],
        _ => vec![t],
    }
}

/// **A name as somebody typed it, with the agent's own serial taken out**
/// (#1299): `Bob - j3`, `j3 - Bob`, `Bob (j3)` and `j3: Bob` are all `Bob`
/// for `j3`, because the serial is shown with every name anyway and a name
/// that carries it would show it twice.
///
/// Only the whole serial, in any case: `j30` and `Mj3` are left alone. The
/// separators around it go with it, and brackets that held nothing else.
/// Empty when the serial was all there was.
pub fn without_serial(serial_: &str, typed: &str) -> String {
    // What may sit between a name and its serial: `Bob - j3`, `j3: Bob`.
    let separates =
        |c: char| c.is_whitespace() || matches!(c, '-' | '–' | '—' | ':' | ',' | '|' | '/');
    let before = |at: usize| typed[..at].chars().next_back();
    let after = |at: usize| typed[at..].chars().next();
    let len = serial_.len();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while !serial_.is_empty() && at + len <= typed.len() {
        // A serial is ASCII, so a match is too, and ends on a char boundary.
        let whole = typed.is_char_boundary(at)
            && typed.as_bytes()[at..at + len].eq_ignore_ascii_case(serial_.as_bytes())
            && !before(at).is_some_and(char::is_alphanumeric)
            && !after(at + len).is_some_and(char::is_alphanumeric);
        if !whole {
            at += 1;
            continue;
        }
        // Out over its separators, and the brackets that held only it and
        // them, until neither is next to it: `Bob ( j3 )` is `Bob`.
        let (mut from, mut to) = (at, at + len);
        loop {
            while let Some(c) = before(from).filter(|c| separates(*c)) {
                from -= c.len_utf8();
            }
            while let Some(c) = after(to).filter(|c| separates(*c)) {
                to += c.len_utf8();
            }
            match (before(from), after(to)) {
                (Some('('), Some(')')) | (Some('['), Some(']')) => (from, to) = (from - 1, to + 1),
                _ => break,
            }
        }
        spans.push((from.max(spans.last().map_or(0, |s| s.1)), to));
        at = to;
    }
    if spans.is_empty() {
        return typed.trim().to_string();
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut from = 0;
    for (a, b) in spans.iter().copied().chain([(typed.len(), typed.len())]) {
        let piece = typed[from..a].trim();
        if !piece.is_empty() {
            kept.push(piece);
        }
        from = b;
    }
    kept.join(" ")
}

/// **The name [`Humans::rename`](crate::Humans::rename) keeps of `given`**
/// for `serial_`, among the install's `agents` (#1299, #1301):
/// [`without_serial`], and **any other agent's serial taken out too**,
/// since a name kept with one -- `Bob - j2` on j3, shown `Bob - j2 - j3` --
/// reads as that agent. A numbered serial goes wherever it is a whole word,
/// as this one's does; a chosen one (`helper`) only when it is the whole
/// name, so `Code helper` stays a name: the test
/// [`given_name`](crate::edits::given_name) refuses a typed name by. `None`,
/// the number word, when nothing is left.
///
/// For a name nobody is there to refuse, a name saved before #1300 or one
/// that follows a group. Here so a caller that compares a name with the one
/// saved, as an envoy's name following its group does, compares what would
/// be saved: comparing what it was given renamed that envoy on every tick.
pub fn name_kept_among<'a>(
    serial_: &str,
    given: &str,
    agents: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    let others: Vec<&str> = agents
        .into_iter()
        .filter(|a| !a.eq_ignore_ascii_case(serial_))
        .collect();
    let mut kept = without_serial(serial_, given);
    // Every numbered serial first, then the whole name against the chosen
    // ones, so what is left doesn't hang on the order the agents come in.
    for a in others.iter().filter(|a| number(a).is_some()) {
        kept = without_serial(a, &kept);
    }
    if others
        .iter()
        .any(|a| number(a).is_none() && kept.eq_ignore_ascii_case(a))
    {
        kept.clear();
    }
    (!kept.is_empty()).then_some(kept)
}

/// What a room shows an agent under, from its serial alone: `j1` becomes
/// `Unu - j1`, and a chosen name is itself.
///
/// **One implementation, in core, because two disagreed.** It lived in the
/// `vilago` binary and `vilago-tools` could not reach it, so the board rendered
/// a bare `j1` while every line of the chat said `j1 - Unu` — #156, and the
/// same identity mismatch #73 was about, one surface along. An agent that
/// cannot match a name to a speaker cannot follow the room, and a row in a note
/// naming somebody the room does not call that is exactly that failure.
///
/// **[`number`], not a hand-rolled strip.** [`prefix`] allocates one to FOUR
/// letters, so taking one letter off reads `ak1` as `k1`, fails to parse it,
/// and calls a serial a chosen name. The room then labels that agent `ak1`
/// while its own account display name is `Unu - ak1` — live for everybody
/// except the first person with each initial.
pub fn display_for(agent: &str) -> String {
    match number(agent) {
        Some(n) => display(agent, n),
        None => agent.to_string(),
    }
}

/// The next free number for a prefix, given the serials that already exist.
///
/// Safe to pass every serial in the install: prefixes are unique per person, so
/// filtering by one selects exactly that person's agents. `ak1` does not match
/// prefix `a`, because what is left after stripping it is not a number.
///
/// **Counts from the highest taken, not from how many there are.** Deleting an
/// agent must not make the next one reuse its serial: a name that has appeared
/// in a room, in a task assignment and in a timeline should not come back
/// attached to something else.
pub fn next_number(prefix: &str, existing: impl IntoIterator<Item = impl AsRef<str>>) -> u32 {
    existing
        .into_iter()
        .filter_map(|s| s.as_ref().strip_prefix(prefix)?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The list is a hundred distinct names**, in the owner's order, and
    /// none reads as a number word or carries a space (they are typed).
    #[test]
    fn the_list_is_a_hundred_distinct_names_in_order() {
        assert_eq!(LIST.len(), 100);
        let mut seen = std::collections::BTreeSet::new();
        for n in LIST {
            assert!(seen.insert(n.to_lowercase()), "{n} twice");
            assert!(n.chars().all(|c| c.is_ascii_alphabetic()), "{n} is plain");
            assert!(
                n.chars().next().unwrap().is_uppercase(),
                "{n} is capitalised"
            );
            assert!(
                (1..=9999).all(|k| esperanto(k).as_deref() != Some(&n.to_lowercase())),
                "{n} is a number word"
            );
        }
        assert_eq!(
            LIST[..10],
            [
                "Ariel",
                "Nisse",
                "Brownie",
                "Tomte",
                "Puck",
                "Pease",
                "Moth",
                "Blossom",
                "Cobweb",
                "Mustardseed"
            ]
        );
        assert_eq!(LIST[50], "Nori", "the dwarves are 51 to 100");
        assert_eq!(LIST[99], "Ivaldi");
    }

    /// **The next free name**: the first not taken, case aside; `None` when
    /// all are.
    #[test]
    fn the_next_list_name_is_the_first_one_not_taken() {
        assert_eq!(next_list_name([]), Some("Ariel"));
        assert_eq!(next_list_name(["Tri", "Du"]), Some("Ariel"));
        assert_eq!(next_list_name(["ariel", " NISSE "]), Some("Brownie"));
        assert_eq!(
            next_list_name(["Nisse"]),
            Some("Ariel"),
            "a freed name comes back"
        );
        assert_eq!(next_list_name(LIST), None);
        assert_eq!(next_list_name(LIST[..99].iter().copied()), Some("Ivaldi"));
    }

    /// **Another agent's serial goes too, where nobody is there to refuse
    /// it** (#1301): a name saved before #1300, or one following a group. A
    /// numbered serial wherever it is a whole word; a chosen one only as the
    /// whole name, so `Code helper` stays a name; nothing left is the number
    /// word (`None`). Kept twice, it is the same.
    #[test]
    fn a_name_kept_among_the_agents_loses_any_agents_serial() {
        let agents = ["j2", "j3", "e1", "helper"];
        let kept = |serial: &str, given: &str| name_kept_among(serial, given, agents);
        assert_eq!(kept("j3", "Bob - j2").as_deref(), Some("Bob"));
        assert_eq!(kept("j3", "Bob - j2 - j3").as_deref(), Some("Bob"));
        assert_eq!(kept("j3", "J2: Bob (j3)").as_deref(), Some("Bob"));
        assert_eq!(
            kept("e1", "Trip j2 envoy (Yuki)").as_deref(),
            Some("Trip envoy (Yuki)")
        );
        assert_eq!(kept("j3", "j2"), None, "only j2's serial: the number word");
        assert_eq!(kept("j3", "Code helper").as_deref(), Some("Code helper"));
        assert_eq!(
            kept("j3", "helper"),
            None,
            "a chosen serial as the whole name"
        );
        assert_eq!(
            kept("j3", "Bob - j20").as_deref(),
            Some("Bob - j20"),
            "j20 isn't j2"
        );
        assert_eq!(
            kept("j3", "Bob - j9").as_deref(),
            Some("Bob - j9"),
            "no agent j9"
        );
        for given in [
            "Bob - j2",
            "Trip j2 envoy (Yuki)",
            "Code helper",
            "j2 helper j2",
        ] {
            let once = kept("j3", given).unwrap_or_default();
            assert_eq!(
                kept("j3", &once).unwrap_or_default(),
                once,
                "{given:?} again"
            );
        }
    }

    /// **A person's prefix is at most four letters** (#1200's follow-up):
    /// it is their id too, and in every socket path of theirs, whose length
    /// counts. However long the name, and however many are taken.
    #[test]
    fn a_prefix_is_at_most_four_letters() {
        let mut taken: Vec<String> = Vec::new();
        for name in [
            "Bartholomew Montgomery-Smith",
            "Bartholomew",
            "Maximiliana Wolfeschlegelsteinhausenbergerdorff",
            "B",
            "Ångström Øster",
            "123 456",
        ] {
            for _ in 0..40 {
                let refs: Vec<&str> = taken.iter().map(String::as_str).collect();
                let p = prefix(name, &refs);
                assert!(p.len() <= 4, "{name:?}: {p:?}");
                taken.push(p);
            }
        }
        assert!(taken.iter().any(|p| p.len() == 4), "the longest is reached");
    }

    #[test]
    fn everyones_first_agent_is_number_one() {
        // The point of putting uniqueness in the prefix: nobody has to explain
        // why their first agent is called four.
        assert_eq!(display(&serial("j", 1), 1), "Unu - j1");
        assert_eq!(display(&serial("a", 1), 1), "Unu - a1");
        assert_eq!(display(&serial("ak", 1), 1), "Unu - ak1");
        assert_eq!(display(&serial("j", 2), 2), "Du - j2");
    }

    #[test]
    fn a_free_initial_is_all_anyone_needs() {
        assert_eq!(prefix("Yuki", &[]), "y");
        assert_eq!(prefix("Alice", &["y"]), "a");
    }

    #[test]
    fn a_taken_initial_falls_back_to_first_and_last() {
        // Alice already has `a`, so Andrej Karpathy is `ak`.
        assert_eq!(prefix("Andrej Karpathy", &["j", "a"]), "ak");
    }

    #[test]
    fn one_name_with_a_taken_initial_grows_instead() {
        // No surname to draw a second letter from.
        assert_eq!(prefix("Andrej", &["j", "a"]), "an");
        assert_eq!(prefix("Andrej", &["j", "a", "an"]), "and");
    }

    #[test]
    fn when_nothing_derived_from_the_name_is_free_it_still_returns_something() {
        // Refusing to name a person's agents is worse than a letter they did
        // not pick. Asking would be better and is the harness's fallback only.
        let taken = ["a", "ab", "abc", "abcd"];
        let got = prefix("Abcdef", &taken);
        assert!(!taken.contains(&got.as_str()), "got {got}");
        assert!(got.starts_with('a'), "still recognisably theirs: {got}");
    }

    #[test]
    fn a_name_with_no_letters_still_gets_a_usable_prefix() {
        assert_eq!(prefix("42", &[]), "a");
        assert_eq!(prefix("", &[]), "a");
    }

    #[test]
    fn the_numerals_are_regular_all_the_way_up() {
        for (n, want) in [
            (1, "unu"),
            (9, "naŭ"),
            (10, "dek"),
            (11, "dek unu"),
            (19, "dek naŭ"),
            (20, "dudek"),
            (21, "dudek unu"),
            (99, "naŭdek naŭ"),
            (100, "cent"),
            (101, "cent unu"),
            (110, "cent dek"),
            (200, "ducent"),
            (999, "naŭcent naŭdek naŭ"),
            (1000, "mil"),
            (2026, "dumil dudek ses"),
        ] {
            assert_eq!(esperanto(n).unwrap(), want, "{n}");
        }
    }

    #[test]
    fn out_of_range_says_so_rather_than_inventing_a_word() {
        assert!(esperanto(0).is_none());
        assert!(esperanto(10_000).is_none());
        assert_eq!(display("j10000", 10_000), "j10000");
    }

    #[test]
    fn the_next_number_is_one_past_the_highest_and_not_a_count() {
        assert_eq!(next_number("j", Vec::<String>::new()), 1);
        assert_eq!(next_number("j", ["j1"]), 2);
        assert_eq!(next_number("j", ["j1", "j2"]), 3);
    }

    #[test]
    fn a_deleted_agents_serial_is_not_handed_to_the_next_one() {
        // j2 was deleted. Its name has appeared in a room, in task assignments
        // and in a timeline; handing it to something else would make the record
        // read as one agent that changed behaviour.
        assert_eq!(next_number("j", ["j1", "j3"]), 4);
    }

    #[test]
    fn a_longer_prefix_does_not_consume_a_shorter_ones_numbering() {
        // Alice is `a` and Andrej Karpathy is `ak`. Passing every serial in the
        // install must still give each of them their own sequence.
        let all = ["a1", "a2", "ak1", "j1"];
        assert_eq!(next_number("a", all), 3, "ak1 is not one of Alice's");
        assert_eq!(next_number("ak", all), 2);
        assert_eq!(next_number("j", all), 2);
    }

    #[test]
    fn a_chosen_name_does_not_break_the_numbering() {
        // **A CHOSEN NAME, deliberately not a serial.** The serial is the
        // default and not a restriction: somebody who wants to call an agent
        // "scout" can, and it simply does not participate in the numbering.
        //
        // Left as a word on purpose. A sweep that renamed every fixture to a
        // serial turned this into `next_number("j", ["j1", "j2", "j1"])` and
        // the answer moved from 2 to 3 -- the test still passed something, and
        // it was no longer the rule it exists for.
        assert_eq!(next_number("j", ["j1", "scout", "j1"]), 2);
    }

    /// **`number` is the inverse of `serial` for every prefix `prefix` can
    /// allocate**, which is the property that matters and not a handful of
    /// examples. `prefix` returns one to four letters, so a reader that strips
    /// a single letter is right only for the first person with each initial.
    #[test]
    fn a_serials_number_survives_a_multi_letter_prefix() {
        for p in ["j", "ak", "yuki", "yukis"] {
            for n in [1u32, 2, 9, 10, 137] {
                let s = serial(p, n);
                assert_eq!(number(&s), Some(n), "{s} should read back as {n}");
            }
        }
    }

    /// **What a room shows an agent under**, and the only implementation of it.
    ///
    /// Asserted on the literal string rather than by calling `display_for`
    /// again, so that this and `vilago-tools`' matching test are two
    /// independent statements of the same expected output. Changing one and
    /// not the other is how #156 happened: two renderings of one agent, in two
    /// crates, and nothing that compared them.
    #[test]
    fn an_agent_is_shown_under_the_name_the_room_uses() {
        assert_eq!(display_for("j1"), "Unu - j1");
        assert_eq!(display_for("s2"), "Du - s2");
    }

    /// A chosen name is itself: there is no number to read, so there is nothing
    /// to append.
    #[test]
    fn a_chosen_name_is_shown_as_it_is() {
        assert_eq!(display_for("scout"), "scout");
    }

    /// **A four-letter prefix still parses.** `prefix` allocates up to four, so
    /// a hand-rolled "strip one letter" reads `ak1` as `k1`, fails to parse it
    /// and calls a serial a chosen name -- and the room then labels that agent
    /// `ak1` while its own account says `Unu - ak1`. Live for everybody except
    /// the first person with each initial.
    #[test]
    fn a_long_prefix_is_still_a_serial() {
        assert_eq!(display_for("ak1"), "Unu - ak1");
        // Only the first letter is capitalised, so "dek du" becomes "Dek du".
        assert_eq!(display_for("abcd12"), "Dek du - abcd12");
    }

    /// The case that was live: `ak1` came back as "not a serial", so the room
    /// showed `ak1` while the account's display name was `Unu - ak1`.
    #[test]
    fn the_second_person_with_an_initial_still_gets_a_display_name() {
        assert_eq!(number("ak1"), Some(1));
        assert_eq!(display("ak1", number("ak1").unwrap()), "Unu - ak1");
    }

    /// A chosen name is not a serial, and must not be dressed up as one.
    /// `scout` has no number; `display_for` has to leave it alone.
    #[test]
    fn a_chosen_name_is_not_a_serial() {
        for not in ["scout", "", "42", "j", "j1x", "j-1"] {
            assert_eq!(number(not), None, "{not:?} is not a serial");
        }
    }

    #[test]
    fn agents_are_named_after_whoever_they_belong_to() {
        for (owner, other) in [("Alice Smith", "Yuki"), ("Yuki", "Alice Smith")] {
            let p = prefix(owner, &[]);
            let first = serial(&p, 1);
            let second = serial(&p, 2);
            assert_ne!(first, second, "two agents, two serials");
            assert!(
                first.starts_with(&p) && first.ends_with('1'),
                "a serial is the owner's prefix and a number: {first}"
            );
            assert_ne!(
                prefix(other, &[]),
                p,
                "and a different owner gets a different prefix, which is the \
                 whole reason these cannot be constants"
            );
        }
    }

    /// **The name, then the serial** (Yuki, 2026-10-28, #1299), from the one
    /// composer every surface goes through.
    #[test]
    fn the_name_comes_before_the_serial() {
        assert_eq!(compose("j3", "Reviewer"), "Reviewer - j3");
        assert_eq!(compose("j3", " Reviewer "), "Reviewer - j3");
        assert_eq!(compose("e1", "Trip envoy (Yuki)"), "Trip envoy (Yuki) - e1");
        assert_eq!(display_for("j12"), "Dek du - j12");
        assert_eq!(word_for("j3").as_deref(), Some("Tri"));
        assert_eq!(word_for("scout"), None, "a chosen name has no number word");
    }

    /// No `j3 - j3`: a name that is nothing, or is the serial, shows the
    /// serial alone.
    #[test]
    fn a_name_that_is_the_serial_is_not_shown_twice() {
        assert_eq!(compose("j3", ""), "j3");
        assert_eq!(compose("j3", "J3"), "j3");
        assert_eq!(compose("scout", "scout"), "scout");
    }

    /// **Both ends, the last first** (#1299): the shown form puts the serial
    /// last, and what was written before put it first. Which one is a serial
    /// is left to who knows the agents: `Area51` is a name.
    #[test]
    fn the_serial_may_be_at_either_end() {
        for (written, want) in [
            ("j1", vec!["j1"]),
            ("Unu - j1", vec!["j1", "Unu"]),
            ("j1 - Unu", vec!["Unu", "j1"]),
            ("  Reviewer - j3 ", vec!["j3", "Reviewer"]),
            ("j3 - Area51", vec!["Area51", "j3"]),
            ("A - B - j7", vec!["j7", "A"]),
            ("Leader - scout", vec!["scout", "Leader"]),
            (" scout ", vec!["scout"]),
        ] {
            assert_eq!(serial_ends(written), want, "{written:?}");
        }
    }

    /// **A name typed with its serial in it loses the serial** (#1299), in
    /// whatever form it was typed, since it is shown with every name anyway.
    #[test]
    fn a_name_typed_with_its_serial_keeps_only_the_name() {
        for typed in [
            "Bob - j3",
            "j3 - Bob",
            "Bob (j3)",
            "(j3) Bob",
            "j3: Bob",
            "J3 Bob",
            "Bob-j3",
            "Bob – j3",
            "Bob [j3]",
            " Bob  j3 ",
            "Bob ( j3 )",
            "Bob - (j3)",
        ] {
            assert_eq!(without_serial("j3", typed), "Bob", "{typed:?}");
        }
        assert_eq!(without_serial("j3", "Bob - j3 - Builder"), "Bob Builder");
        assert_eq!(without_serial("j3", "j3"), "", "nothing but the serial");
        assert_eq!(without_serial("j3", " - j3 - "), "");
    }

    /// Only the whole serial: another number, a word it is part of, and a
    /// name with nothing to take out are left as they were typed.
    #[test]
    fn a_name_without_its_serial_is_left_alone() {
        for typed in [
            "j30 Bob",
            "Mj3",
            "Bob",
            "Bob-Lee",
            "(Bob)",
            "Code Reviewer",
            "j3x",
        ] {
            assert_eq!(without_serial("j3", typed), typed, "{typed:?}");
        }
        assert_eq!(
            without_serial("ak1", "AK1 - Una"),
            "Una",
            "any case, a long prefix"
        );
    }
}
