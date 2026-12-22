//! The task board **card**: the glance surface for work.
//!
//! Ported from n-way's ATP board (`internal/xdcapp/atp`), whose `index.html` is
//! carried across intact — its layout decisions are measured ones (the 3px
//! state bar so state is found by scanning; the hatched edge for a stopped row,
//! deliberately not a sixth colour; at most one paint per frame, because
//! dc-core never prunes a live instance's status-update log and the production
//! board replayed 1,515 updates and 97.6 MB on every open). Rewriting that from
//! scratch would rediscover each of them the expensive way.
//!
//! **Changing `app/index.html` needs [`ASSET_VERSION`] bumped with it** when a
//! payload's shape moves. The card in a room is an attachment whose bytes no
//! redeploy can reach, so the version handshake is the only thing that notices.
//!
//! **What changed is the harness side**, because the two systems keep different
//! facts. n-way's rows carry effort, claims, holds and resolutions; ours carry
//! what [`vilago_core::Row`] carries. The card tolerates absent fields by
//! construction — it was written to — so the port is a mapping, not a rewrite.
//!
//! The protocol, unchanged:
//!   harness -> card   `{"type":"facts","rows":[...],"warn":"..."}`
//!   card -> harness   `{"type":"act","id":"t4","action":"close","note":"..."}`

pub use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use vilago_core::{HumanId, Humans, InstanceKey, Party, Row, State, TaskAct, TaskId, Transition};

/// The app's three files, embedded so the binary is self-contained: the deploy
/// installs one executable, and a card that needed files beside it would work
/// in the build tree and nowhere else.
mod lookalike;
pub use lookalike::{refusal, refusal_now, Refused, MAX_APP, MAX_CHECKED};
pub mod kinds;

/// **The page's markup** (#1598): `app/index.html`, with a marker where each
/// script was, `<script src="parts/30-main.js"></script>`. Read only through
/// [`index_html`], which puts the scripts back.
const MARKUP: &str = include_str!("../app/index.html");

/// **The page's scripts, in the order it runs them** (#1598, #1608): each as
/// the file in `app/` it is, the marker in the page it goes to, and the
/// script. Classic scripts, the inline blocks they were; TweetNaCl is the
/// vendored copy.
///
/// **A marker may name several parts.** The main script is in parts by
/// section, and every part of it goes to the page's one `parts/30-main.js`
/// marker, put back into the one block it was: the page's bytes do not move,
/// and its `'use strict'` still covers the whole of it.
/// `every_part_is_in_the_page_and_every_marker_has_one` holds the files to
/// `app/parts/` and the markers to the page.
const PARTS: &[(&str, &str, &str)] = &[
    (
        "parts/10-agentconfig.js",
        "parts/10-agentconfig.js",
        include_str!("../app/parts/10-agentconfig.js"),
    ),
    (
        "../vendor/tweetnacl.min.js",
        "../vendor/tweetnacl.min.js",
        include_str!("../vendor/tweetnacl.min.js"),
    ),
    (
        "parts/20-keycard.js",
        "parts/20-keycard.js",
        include_str!("../app/parts/20-keycard.js"),
    ),
    // **Preact 10, its hooks and htm** (#1869 PR 1), vendored as TweetNaCl
    // is (`vendor/VENDORED.md`): each its own script, before the main one.
    (
        "../vendor/preact.umd.js",
        "../vendor/preact.umd.js",
        include_str!("../vendor/preact.umd.js"),
    ),
    (
        "../vendor/hooks.umd.js",
        "../vendor/hooks.umd.js",
        include_str!("../vendor/hooks.umd.js"),
    ),
    (
        "../vendor/htm.umd.js",
        "../vendor/htm.umd.js",
        include_str!("../vendor/htm.umd.js"),
    ),
    // The blocks the screens Preact draws are built from: a script of their
    // own, strict as the main one is, before it.
    (
        "parts/12-blocks.js",
        "parts/12-blocks.js",
        include_str!("../app/parts/12-blocks.js"),
    ),
    (
        "parts/30-core.js",
        MAIN_MARKER,
        include_str!("../app/parts/30-core.js"),
    ),
    (
        "parts/31-dates.js",
        MAIN_MARKER,
        include_str!("../app/parts/31-dates.js"),
    ),
    (
        "parts/31-tags.js",
        MAIN_MARKER,
        include_str!("../app/parts/31-tags.js"),
    ),
    (
        "parts/32-row.js",
        MAIN_MARKER,
        include_str!("../app/parts/32-row.js"),
    ),
    (
        "parts/33-lists.js",
        MAIN_MARKER,
        include_str!("../app/parts/33-lists.js"),
    ),
    (
        "parts/34-new-task.js",
        MAIN_MARKER,
        include_str!("../app/parts/34-new-task.js"),
    ),
    (
        "parts/35-repeat.js",
        MAIN_MARKER,
        include_str!("../app/parts/35-repeat.js"),
    ),
    (
        "parts/36-ideas.js",
        MAIN_MARKER,
        include_str!("../app/parts/36-ideas.js"),
    ),
    (
        "parts/37-icon.js",
        MAIN_MARKER,
        include_str!("../app/parts/37-icon.js"),
    ),
    (
        "parts/38-people.js",
        MAIN_MARKER,
        include_str!("../app/parts/38-people.js"),
    ),
    (
        "parts/39-agent-page.js",
        MAIN_MARKER,
        include_str!("../app/parts/39-agent-page.js"),
    ),
    (
        "parts/40-flows.js",
        MAIN_MARKER,
        include_str!("../app/parts/40-flows.js"),
    ),
    (
        "parts/41-new-agent.js",
        MAIN_MARKER,
        include_str!("../app/parts/41-new-agent.js"),
    ),
    (
        "parts/42-setup.js",
        MAIN_MARKER,
        include_str!("../app/parts/42-setup.js"),
    ),
    (
        "parts/43-website-login.js",
        MAIN_MARKER,
        include_str!("../app/parts/43-website-login.js"),
    ),
    (
        "parts/44-ponto.js",
        MAIN_MARKER,
        include_str!("../app/parts/44-ponto.js"),
    ),
    (
        "parts/45-ponto-services.js",
        MAIN_MARKER,
        include_str!("../app/parts/45-ponto-services.js"),
    ),
    (
        "parts/46-ponto-flow.js",
        MAIN_MARKER,
        include_str!("../app/parts/46-ponto-flow.js"),
    ),
    (
        "parts/47-ponto-connection.js",
        MAIN_MARKER,
        include_str!("../app/parts/47-ponto-connection.js"),
    ),
    (
        "parts/48-connections.js",
        MAIN_MARKER,
        include_str!("../app/parts/48-connections.js"),
    ),
    (
        "parts/49-other-logins.js",
        MAIN_MARKER,
        include_str!("../app/parts/49-other-logins.js"),
    ),
    (
        "parts/50-folds.js",
        MAIN_MARKER,
        include_str!("../app/parts/50-folds.js"),
    ),
    (
        "parts/51-rows.js",
        MAIN_MARKER,
        include_str!("../app/parts/51-rows.js"),
    ),
    (
        "parts/52-approvals.js",
        MAIN_MARKER,
        include_str!("../app/parts/52-approvals.js"),
    ),
    (
        "parts/52-watching.js",
        MAIN_MARKER,
        include_str!("../app/parts/52-watching.js"),
    ),
    (
        "parts/53-wire.js",
        MAIN_MARKER,
        include_str!("../app/parts/53-wire.js"),
    ),
    (
        "parts/54-history.js",
        MAIN_MARKER,
        include_str!("../app/parts/54-history.js"),
    ),
];

/// **The page's one marker for the main script**: its parts by section, put
/// back into one block.
const MAIN_MARKER: &str = "parts/30-main.js";

/// **The app's page as one file, its parts put in** (#1598): each marker
/// becomes `<script>`, a newline, the part and `</script>`, the inline block
/// it was, so a card ships the bytes it did when the page was one file.
/// What [`card`] builds from, and what the node tests run against
/// (`BOARD_PAGE`); `cargo run -p vilago-board --example page` prints it.
///
/// **Built once** (#1620), in a [`std::sync::OnceLock`], and shared from
/// then on: the page is about 140 KB and `ideas()` may run on every board
/// refresh. [`card`] takes its own copy, since the identity is baked into
/// that one.
pub fn index_html() -> &'static str {
    static PAGE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PAGE.get_or_init(|| fill_harness_kinds(assemble_page()))
}

/// **The page's parts put back into the markup**, in [`PARTS`] order, the way
/// the one file it was had them.
fn assemble_page() -> String {
    let mut page = MARKUP.to_owned();
    for marker in markers_in_order() {
        let body: String = PARTS
            .iter()
            .filter(|(_, m, _)| *m == marker)
            .map(|(_, _, part)| *part)
            .collect();
        page = page.replacen(
            &format!("<script src=\"{marker}\"></script>"),
            &format!("<script>\n{body}</script>"),
            1,
        );
    }
    page
}

/// **And the kinds the harness sends** (#1623): Setup's test reads them from
/// the page, so the registry cannot drift from the table. Done here rather
/// than only in [`card`], because the node tests run against this page too.
fn fill_harness_kinds(page: String) -> String {
    let kinds = kinds::harness_kinds().to_string();
    page.replacen(
        &format!("{}{}{}", kinds::HARNESS_BEGIN, "[]", kinds::HARNESS_END),
        &format!("{}{}{}", kinds::HARNESS_BEGIN, kinds, kinds::HARNESS_END),
        1,
    )
}

/// **The distinct markers** in [`PARTS`], in the order the page runs them.
fn markers_in_order() -> Vec<&'static str> {
    let mut seen: Vec<&'static str> = Vec::new();
    for (_, marker, _) in PARTS {
        if !seen.contains(marker) {
            seen.push(marker);
        }
    }
    seen
}

const MANIFEST: &[u8] = include_bytes!("../app/manifest.toml");
/// **The app's icon** (#2143): Yuki's house logo, `vilago-mark.png` from the
/// brand folder (249 x 249, sha256 11de0468...), scaled to 208 and set on a
/// Cream `#EFE3CD` tile of 256 x 256, as the brand guide's "App tile" has it.
/// Nothing is redrawn or recoloured; it is only placed. `app/icon.svg`, the
/// source of the redraw it replaces (#1872), is gone.
const ICON: &[u8] = include_bytes!("../app/icon.png");

/// The `.xdc` bytes.
/// **The card's version**, in its name -- "Tasks v0.05" -- and in the page's
/// `<title>` (#531). A card is a file in a chat and is never updated in place,
/// so every change to what it ships as -- page, manifest or icon -- is a new
/// version, and the harness replaces a room's card whose recorded version is
/// not this one. `a_changed_card_has_a_new_version` fails until it is raised.
///
/// Not [`ASSET_VERSION`], which is the shape of the facts payload and moves
/// only when that shape does.
///
/// **Board restarted the numbering** (#932; Yuki, 2026-10-10): the card was
/// Tasks up to v0.31 and is Board from v0.01, a new name with its own
/// numbers. So a card is recorded and compared by its whole [`name`], never
/// by this alone: a chat recorded as Tasks "0.10" must not pass for Board
/// v0.10 (deploy, reviewing the LLD).
///
/// **Vilago renamed the card and restarted the numbering** (#2143; Yuki,
/// 2 Dec 2026: "just rename the board app to be Vilago", and 3 Dec: "a new
/// name starts at 0.01"): it is "Vilago v0.01" in the chat list, with his
/// house logo as its icon, as Board's restart was at #932. A chat's "Board
/// v1.74" or any older is a different name, so it is replaced in place like
/// any version bump. Its out-of-date notice is the one thing a number would
/// get wrong, since 0.01 is not past 1.74: see [`app_for`].
pub const VERSION: &str = "0.21";

/// The card's name, as its manifest gives it: "Vilago v" and [`VERSION`]. It
/// is what `cards.json` records for a card (`CardRef.version`).
pub fn name() -> &'static str {
    std::str::from_utf8(MANIFEST)
        .ok()
        .and_then(|m| m.lines().find_map(|l| l.strip_prefix("name = ")))
        .map(|n| n.trim().trim_matches('"'))
        .unwrap_or("")
}

/// **Whether an app's manifest name is a board card of ours**, of any
/// version and any of its names: "Vilago" or "Vilago v<version>" (#2143, v0.01
/// on), "Board" or "Board v<version>" (#932), and "Tasks", which every card
/// before v0.05 shipped as, or "Tasks v<version>", which old cards in chats
/// still carry. A copy that arrives on another
/// agent's account is recognised by this (`renewal.rs`), because its message
/// id there is that account's own.
pub fn is_board_name(name: &str) -> bool {
    let versioned = |prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.'))
    };
    name == "Vilago"
        || name == "Board"
        || name == "Tasks"
        || versioned("Vilago v")
        || versioned("Board v")
        || versioned("Tasks v")
}

/// **The last version the Board shipped under its own name** (#932, #2143):
/// v1.74. The cards in chats from before the restart are told a number past it.
const BOARD_LAST: (u32, u32) = (1, 74);

/// **The app's name, as the card recorded as `recorded` is told it** (the
/// facts' `app`, #1741; #2143). A card offers its Update when the app it is
/// told of is newer than itself. A card from before the restart reads that by
/// the first `v<major>.<minor>` in the name, as numbers, and "Vilago v0.01"
/// is not past its own "Board v1.73": it would never offer the Update. So a
/// card recorded under any name but Vilago's is told "Board v1.75 is now
/// <name>": a number past every Board card there is, which it reads, and the
/// real name after it for a person who sees it. A Vilago card reads the whole
/// name, and is told it as it is. The harness itself compares by the whole
/// name, never by a number.
pub fn app_for(recorded: &str) -> String {
    if recorded.starts_with("Vilago") {
        return name().to_string();
    }
    format!(
        "Board v{}.{} is now {}",
        BOARD_LAST.0,
        BOARD_LAST.1 + 1,
        name()
    )
}

/// **The tool a row wears** (#932, docs/designs/2026-10-10-board-lld.md §7):
/// a row gets one of eight tools, fixed by the row's id `t<n>` -- `n` modulo
/// eight (six until #1916 added ⚒️ and 🧰) -- so a row keeps its tool for
/// life, in the card's list. **Rows only** (#2303): the chat's "started"
/// lines are ▶️, and no info line wears a tool.
/// Anything not `t` and one to fifteen digits wears the first. The page has
/// the same function (`toolFor`), which `the_tool_is_the_same_on_both_sides`
/// runs against this one.
pub const TOOLS: [&str; 8] = ["🔨", "⛏️", "🪚", "🛠️", "🔧", "🪛", "⚒️", "🧰"];

pub fn tool_for(id: &str) -> &'static str {
    let digits = id.strip_prefix('t').unwrap_or(id);
    let n = if (1..=15).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
        digits.parse::<u64>().unwrap_or(0)
    } else {
        0
    };
    TOOLS[(n % TOOLS.len() as u64) as usize]
}

/// **One of the Ideas tab's ideas** (#967, LLD §16), as the page ships it.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct Idea {
    pub id: String,
    pub mark: String,
    pub title: String,
    pub line: String,
    /// What a tap drafts, in the chat the person picks.
    pub text: String,
    /// Shown only to an operator: inviting is theirs (`invite_person`).
    #[serde(default)]
    pub operator: bool,
    /// Shown only when one of the viewer's agents searches the web: one on a
    /// Claude or ChatGPT subscription (Yuki, 2026-10-10).
    #[serde(default)]
    pub web: bool,
}

/// **The ideas the page ships** (#967): its `IDEAS`, written as JSON between
/// `/*ideas*/` and `/*end ideas*/` so the harness can read what a tap can
/// draft -- `no_idea_is_a_harness_keyword` runs each through the words the
/// harness answers itself. Empty when the page's list does not parse, which
/// `every_idea_is_whole` fails on.
pub fn ideas() -> Vec<Idea> {
    index_html()
        .split_once("/*ideas*/")
        .and_then(|(_, rest)| rest.split_once("/*end ideas*/"))
        .and_then(|(json, _)| serde_json::from_str(json).ok())
        .unwrap_or_default()
}

/// What a decided request's row says it was (#840): the harness writes one of
/// these as the close note, and the board's line reads it back (#963) to say
/// 👍 or 🙅. One spelling for the writer and the reader.
pub const ALLOWED: &str = "allowed";
pub const NOT_ALLOWED: &str = "not allowed";

/// **Where a task stands, in the words a person reads** (#1343; Yuki,
/// 2026-10-30: "on it" and "took on" "can be ambiguous"). One word for each
/// state, said the same way in the chat's lines and on the card, and kept
/// here alone: [`card`] writes [`words`] into the page as its `WORDS`.
/// English only (ADR 0010).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stands {
    /// An agent's own task that waits for others before it starts.
    Added,
    /// A task for somebody else, not picked up yet.
    Asked,
    /// Picked up; or an agent's own task that runs straight away.
    Started,
    /// Waiting for a person's reply (#1337).
    Waiting,
    Done,
    Failed,
    HandedBack,
}

/// **A state's two forms** ([`Stands`]): `did`, the event a chat line says
/// after a name -- "j2 started: …", and capitalised with no name, "Started:
/// …" -- and `state`, how the card says it stands -- "Working on it".
/// `{to}` and `{who}` are filled with a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Word {
    pub did: &'static str,
    pub state: &'static str,
}

impl Stands {
    /// Every state, in the order the card's table lists them.
    pub const ALL: [Stands; 7] = [
        Stands::Added,
        Stands::Asked,
        Stands::Started,
        Stands::Waiting,
        Stands::Done,
        Stands::Failed,
        Stands::HandedBack,
    ];

    /// The table: the one place these words are written.
    pub fn word(self) -> Word {
        let (did, state) = match self {
            Stands::Added => ("added", "Added"),
            Stands::Asked => ("asked {to}", "Not started"),
            Stands::Started => ("started", "Working on it"),
            Stands::Waiting => ("is waiting for {who}", "Waiting for {who}"),
            Stands::Done => ("finished", "Done"),
            Stands::Failed => ("couldn't finish", "Couldn't finish"),
            Stands::HandedBack => ("handed back", "Handed back"),
        };
        Word { did, state }
    }

    /// Its name in the card's `WORDS`.
    pub fn key(self) -> &'static str {
        match self {
            Stands::Added => "added",
            Stands::Asked => "asked",
            Stands::Started => "started",
            Stands::Waiting => "waiting",
            Stands::Done => "done",
            Stands::Failed => "failed",
            Stands::HandedBack => "handedBack",
        }
    }

    /// The event, after a name, with `name` for `{to}` or `{who}`.
    pub fn did(self, name: &str) -> String {
        filled(self.word().did, name)
    }

    /// The event with no name before it: "Started", "Waiting for Yuki".
    pub fn did_alone(self, name: &str) -> String {
        verb_alone(&self.did(name))
    }

    /// How the card says it stands.
    pub fn state(self, name: &str) -> String {
        filled(self.word().state, name)
    }
}

fn filled(s: &str, name: &str) -> String {
    s.replace("{to}", name).replace("{who}", name)
}

/// **The table, as the card is given it** (#1343): `{"started": {"did":
/// "started", "state": "Working on it"}, …}`.
pub fn words() -> Value {
    Value::Object(
        Stands::ALL
            .iter()
            .map(|s| {
                let w = s.word();
                (s.key().to_string(), json!({"did": w.did, "state": w.state}))
            })
            .collect(),
    )
}

/// **What a chat line needs to know about its row** (#963), beyond the act:
/// what it is called, whether it stands for a request, and whether its asker
/// is its doer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowWords {
    /// [`Row::headline`]: its title, or its pointer.
    pub headline: String,
    /// It stands for a request (#840): a decided close says allowed or not.
    pub approval: bool,
    /// Its poster is its addressee (LLD §8.2): an agent's claim on work it
    /// raised for itself is bookkeeping, and the create line already said it.
    pub own: bool,
    /// **A question** (#1021): a person's decision raised as `Answer`, which
    /// is answered rather than decided.
    pub question: bool,
    /// **Whose it is** (#1022): a person's item is restored by them, and
    /// reopened by anybody else.
    pub addressee: Option<Party>,
    /// **With whoever gave it** (#1070 PR 2b, LLD §2): a person's item
    /// handed to the person who posted it, or whose agent did -- unless it
    /// was raised for somebody else, as `vilago_core::giver` rules -- is
    /// given back.
    pub back: bool,
    /// **Taken back by whoever gave it** (#1070 polish): given back, by the
    /// one it went back to -- "Yuki has it back". Told by who did it, never
    /// by name: two people may share one.
    pub taken_back: bool,
    /// **Its ask said it comes after other rows** (#1343): an agent's own
    /// row was "added", not "started", so its pickup is said.
    pub waited: bool,
    /// **The first of them, by its headline** (#1343), when the caller has
    /// the rows: "added: X · after "Y"".
    pub after: Option<String>,
}

impl RowWords {
    pub fn of(r: &Row) -> RowWords {
        RowWords {
            headline: r.headline().to_string(),
            approval: r.approval.is_some(),
            own: r.poster.as_ref() == Some(&r.addressee),
            question: r.kind == vilago_core::RowKind::Decision
                && r.verb == vilago_core::Verb::Answer,
            addressee: r.kind.is_a_persons().then(|| r.addressee.clone()),
            back: {
                let by = match &r.poster {
                    Some(Party::Human { human }) => Some(human),
                    Some(Party::Agent { instance }) => Some(&instance.human),
                    None => None,
                };
                let for_another = |by: &HumanId| matches!(&r.for_whom, Some(vilago_core::ForWhom::Person { human, .. }) if human != by);
                matches!((&r.addressee, by), (Party::Human { human }, Some(by)) if human == by && !for_another(by))
            },
            taken_back: r.handed_by.as_ref() == Some(&r.addressee),
            waited: !r.after.is_empty(),
            after: None,
        }
    }

    /// [`RowWords::of`], **with the headline of the first row it was asked to
    /// come after**, from `rows` (#1343) -- **only one from the same chat**
    /// (deploy's review of #1346, H1): `rows` is the whole store, and a
    /// group's line must not say the title of a one-to-one's row.
    pub fn of_in(r: &Row, rows: &[Row]) -> RowWords {
        RowWords {
            after: r.after.first().and_then(|a| {
                rows.iter()
                    .find(|x| x.id == *a && x.origin == r.origin)
                    .map(|x| x.headline().to_string())
            }),
            ..RowWords::of(r)
        }
    }
}

/// The `v` of [`replaced`]: 0, at or below every card's `MY_V`.
///
/// A card from before v0.05 has `MY_V` 4 and knows no `replaced`. At or below
/// its `MY_V`, it takes the notice as facts: it clears its rows and shows
/// `warn`. Past its `MY_V`, it would stop on its outdated screen without
/// clearing its rows, and the paint its earlier facts had queued would then
/// draw those rows over that screen (MEASURED in headless Chromium;
/// `test/*.test.mjs` run that page, `test/before-v0.05.html`).
pub const REPLACED_V: u32 = 0;

/// **The facts that tell a card a newer one replaced it** (#531). A card from
/// Tasks v0.05 on reads `replaced` and stops on its own notice. Earlier
/// cards clear their rows and show `warn`. Neither sends a reply.
/// See [`REPLACED_V`].
pub fn replaced() -> Value {
    json!({
        "type": "facts",
        "v": REPLACED_V,
        "replaced": true,
        "rows": [],
        "warn": "This copy stopped updating. Close it and open the newest Vilago below.",
    })
}

/// **A tap the harness refused, told to the card it came from** (#534), for
/// the tapper only: the card shows `text` on row `row` to a viewer whose
/// token is `to`, while the row stays as it was.
///
/// Its own update type, not a field of the facts: it goes to the card that
/// was tapped, which may be a seat card rather than the room's, and a card
/// that does not know it ignores it.
pub fn refused(to: &str, row: &TaskId, text: &str) -> Value {
    json!({"type": "refused", "to": to, "row": row.0, "text": text})
}

/// Where [`card`] writes the identity key in the page.
pub const IDENTITY_BEGIN: &str = "/*IDENTITY*/";
/// Where [`card`] writes whether the page is a seat card's, as it is before.
const SEAT_OFF: &str = "/*SEAT*/false/*SEAT_END*/";
/// Where [`card`] writes the card's own id (#1065), as it is before.
const CARD_OFF: &str = "/*CARD*/\"\"/*CARD_END*/";
const IDENTITY_END: &str = "/*IDENTITY_END*/";
/// Where [`card`] writes [`words`], the page's `WORDS` (#1343).
const WORDS_BEGIN: &str = "/*WORDS*/";
const WORDS_END: &str = "/*WORDS_END*/";

/// **`page` with [`words`] as its `WORDS`** (#1343), so the card says where a
/// task stands in the table's words; refused unless the page carries the
/// markers once.
pub fn with_words(page: &str) -> anyhow::Result<String> {
    between(page, WORDS_BEGIN, WORDS_END, &words())
}

/// **`page` with `value` between `begin` and `end`**, which it must carry
/// once: the page's `WORDS` and `OWN_KINDS` ([`kinds::with_kinds`]).
fn between(page: &str, begin: &str, end: &str, value: &Value) -> anyhow::Result<String> {
    let (head, rest) = page
        .split_once(begin)
        .ok_or_else(|| anyhow::anyhow!("the page has no {begin}"))?;
    let (_, tail) = rest
        .split_once(end)
        .ok_or_else(|| anyhow::anyhow!("the page has no {end}"))?;
    if tail.contains(begin) {
        anyhow::bail!("the page carries {begin} more than once");
    }
    Ok(format!("{head}{begin}{value}{end}{tail}"))
}

/// **The page as a card ships it: its comment lines left out** (Yuki,
/// 2026-10-20: "strip the comments when building the card"), **and its
/// script lines' indentation** (#1869 PR 1, j2's change to the plan).
///
/// The page's comments are most of its size. MEASURED at v0.32: 133 KB of
/// the card deflated, about 50 KB of it comments, and a card over dc-core's
/// 140 KiB is sent as two messages that arrive a fetch apart. The source keeps
/// every comment and every indent; only what a chat receives goes without.
///
/// #2272 also drops single spaces beside script punctuation in code.
/// Keep every line break for automatic semicolon insertion.
///
/// **What goes:**
/// - **in a script,** a whole `//` line goes, including in the code of a
///   template expression. A template's text stays. Outside a template,
///   whole `/* */` comment lines go too (v1.68: about 3 KB of the card
///   deflated, MEASURED; the markers the harness fills in are not one), and a
///   line that starts in code loses its leading spaces and tabs;
/// - **in a style,** a line that is nothing but a `/* */` comment, or part of
///   one;
/// - **in the page's HTML,** a line that is nothing but a `<!-- -->` comment,
///   or part of one (#1869 PR 6a: the provenance note at the top, 690 bytes
///   of the card deflated, MEASURED at v1.41). One over several lines whose
///   last line has markup after its `-->` stays whole, as written, so no
///   `-->` is left showing without its `<!--` (j2's review of #1968).
///
/// **Where a script line starts is a real scan** ([`Js`]), not a count of
/// backticks: a line that starts inside a template literal -- htm's markup
/// is one -- or a string continued with `\`, or a `/* */` comment, is kept
/// exactly as written, and a backtick or a `//` inside a string, a regex or
/// a comment opens nothing. A comment after code stays, and so do the
/// markers the harness fills in (`/*IDENTITY*/`), which sit among code.
/// Everything else outside a script or a style is as written.
/// `the_shipped_page_passes_the_cards_own_tests` runs the card's own tests
/// against the result.
pub fn as_shipped(page: &str) -> String {
    trim_page(page, true)
}

fn trim_page(page: &str, compact: bool) -> String {
    #[derive(PartialEq)]
    enum In {
        Html,
        Script,
        Style,
    }
    let mut at = In::Html;
    let mut js = Js::default();
    let mut in_css_comment = false;
    // The lines of an HTML comment over several, held until its close
    // says whether it goes.
    let mut html_comment: Option<String> = None;
    let mut out = String::with_capacity(page.len());
    let all: Vec<&str> = page.split_inclusive('\n').collect();
    // The last line of a `/* */` comment in a script that goes whole.
    let mut skip_to: Option<usize> = None;
    for (n, line) in all.iter().copied().enumerate() {
        let t = line.trim();
        let keep = match at {
            In::Script if skip_to.is_some() => {
                if skip_to == Some(n) {
                    skip_to = None;
                }
                false
            }
            In::Script if js.in_code() && t.starts_with("/*") => match block_comment_end(&all, n) {
                Some(end) => {
                    skip_to = (end > n).then_some(end);
                    false
                }
                None => true,
            },
            In::Script if js.in_code() || js.in_template_code() => !t.starts_with("//"),
            In::Style if in_css_comment => {
                if let Some((_, after)) = t.split_once("*/") {
                    in_css_comment = false;
                    !after.trim().is_empty()
                } else {
                    false
                }
            }
            In::Style if t.starts_with("/*") => match t.split_once("*/") {
                Some((_, after)) => !after.trim().is_empty(),
                None => {
                    in_css_comment = true;
                    false
                }
            },
            In::Html if html_comment.is_some() => {
                if let Some(held) = html_comment.as_mut() {
                    held.push_str(line);
                }
                if let Some((_, after)) = t.split_once("-->") {
                    let held = html_comment.take().unwrap_or_default();
                    if !after.trim().is_empty() {
                        out.push_str(&held);
                    }
                }
                false
            }
            In::Html if t.starts_with("<!--") => match t.split_once("-->") {
                Some((_, after)) => !after.trim().is_empty(),
                None => {
                    html_comment = Some(line.to_string());
                    false
                }
            },
            _ => true,
        };
        if keep {
            if at == In::Script {
                // Read before the scan moves on: where this line starts.
                // **In htm's markup** (#1869 PR 6b), a line that starts a
                // tag or a `${…}` loses its indent too: htm drops the
                // whitespace before a tag that runs over a line break, and
                // before a `${…}` the page only ever lays it out as a space.
                // **And in a `${…}`** (#1869 PR 7b): a line that starts in its
                // code, where leading spaces are JavaScript's.
                let line = if js.in_code()
                    || js.in_template_code()
                    || js.in_htm_markup() && (t.starts_with('<') || t.starts_with("${"))
                {
                    line.trim_start_matches([' ', '\t'])
                } else {
                    line
                };
                // Keep lines with the harness's inline markers verbatim.
                let squeeze = compact && !line.contains("/*");
                out.push_str(&js.scan(line, squeeze));
            } else {
                out.push_str(line);
            }
        }
        // Inside an HTML comment, a tag opens nothing.
        if html_comment.is_some() {
            continue;
        }
        // Where the next line is: a tag that opens a script or a style
        // without closing it on this line, or one that closes it.
        if t.contains("</script>") || t.contains("</style>") {
            at = In::Html;
            js = Js::default();
            in_css_comment = false;
        } else if t.starts_with("<script") && !t.contains("src=") {
            at = In::Script;
        } else if t.starts_with("<style") {
            at = In::Style;
        }
    }
    // A comment never closed is kept as written.
    if let Some(held) = html_comment {
        out.push_str(&held);
    }
    out
}

/// **Where a `/* */` comment that is whole lines in a script ends** (line `at`
/// starts it, in code): the line with its `*/`, when nothing but spaces follows
/// and no `</script>` or marker sits in it, else `None` and it stays as
/// written. The markers the harness fills in (`/*IDENTITY*/`) are `/*`
/// words in capitals.
fn block_comment_end(all: &[&str], at: usize) -> Option<usize> {
    let first = all[at].trim_start().strip_prefix("/*")?;
    let mut text = first;
    for (n, line) in all.iter().enumerate().skip(at) {
        if n > at {
            text = line;
        }
        if text.contains("</script>") {
            return None;
        }
        if let Some((inside, after)) = text.split_once("*/") {
            let marker = n == at
                && !inside.is_empty()
                && inside.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
            return (after.trim().is_empty() && !marker).then_some(n);
        }
    }
    None
}

/// **Where a script is, read a line at a time** (#1869 PR 1): in code, in a
/// template literal (its text, or the code in a `${…}` of it), in a string
/// carried to the next line by a `\`, or in a `/* */` comment. Enough of
/// JavaScript's lexer to know which, and no more: strings, templates and the
/// `${…}` inside them to any depth, regex literals with their `[…]` classes,
/// and comments.
///
/// A `/` starts a regex where an expression may start: after an operator,
/// an opening bracket, a `,` or `;`, a block's `}`, the `)` of an `if`,
/// `while`, `for` or `with`, or a word such as `return`. After a name, a
/// number, a property (`o.in`), a postfix `++` or `--`, any other `)`, or
/// `]`, it divides.
///
/// **It fails safe** (j2's review of #1885): a regex or a string still open
/// at the end of its line can only be a misread, so from there every line of
/// that script is kept as written (`lost`).
#[derive(Default)]
struct Js {
    /// The brackets open: a block's or an object's `{`, a template's
    /// `${`, and a template literal's text.
    open: Vec<Frame>,
    /// A `/* */` comment runs on.
    block_comment: bool,
    /// A string runs on, after a `\` at the end of a line.
    string: Option<char>,
    /// After code, whether a `/` here would start a regex rather than
    /// divide: not at the very start, where nothing has been read.
    divides: bool,
    /// The last token was a `.` (or `?.`): the word after it is a property,
    /// whatever it's called.
    after_dot: bool,
    /// The last token was `if`, `while`, `for` or `with`, so the `(` after
    /// it opens a condition.
    control: bool,
    /// The last token was the name `html`, so a template after it is htm's
    /// markup (#1869 PR 6b).
    html_tag: bool,
    /// The `(`s open, each with whether it is a condition's.
    parens: Vec<bool>,
    /// A misread was found: nothing more of this script is touched.
    lost: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Frame {
    Brace,
    Expr,
    Template,
    /// A template tagged `html`: htm's markup (#1869 PR 6b).
    Htm,
}

impl Js {
    /// Whether the next line starts in code, where leading spaces mean
    /// nothing, outside every template literal: not in a comment or a
    /// string. A `//` line here is a comment line. (A line in a template's
    /// `${…}` code is `in_template_code`'s.)
    fn in_code(&self) -> bool {
        !self.lost
            && !self.block_comment
            && self.string.is_none()
            && !self
                .open
                .iter()
                .any(|f| matches!(f, Frame::Template | Frame::Htm))
    }

    /// Whether the next line starts in the code of a template's `${…}`: in
    /// a template, but not in its text (#1869 PR 7b).
    fn in_template_code(&self) -> bool {
        !self.lost
            && !self.block_comment
            && self.string.is_none()
            && matches!(self.open.last(), Some(Frame::Expr | Frame::Brace))
            && self
                .open
                .iter()
                .any(|f| matches!(f, Frame::Template | Frame::Htm))
    }

    /// Whether the next line starts in htm's markup: the text of an `html`
    /// template, not the code in a `${…}` of it.
    fn in_htm_markup(&self) -> bool {
        !self.lost
            && !self.block_comment
            && self.string.is_none()
            && self.open.last() == Some(&Frame::Htm)
    }

    fn scan(&mut self, line: &str, compact: bool) -> String {
        if self.lost {
            return line.to_owned();
        }
        let c: Vec<char> = line.chars().collect();
        let mut out = String::with_capacity(line.len());
        let mut start = 0;
        let mut i = 0;
        while i < c.len() {
            let ch = c[i];
            if self.block_comment {
                if ch == '*' && c.get(i + 1) == Some(&'/') {
                    self.block_comment = false;
                    i += 1;
                }
                i += 1;
                continue;
            }
            if let Some(q) = self.string {
                if ch == '\\' {
                    i += 1;
                } else if ch == q {
                    self.string = None;
                    self.divides = true;
                }
                i += 1;
                continue;
            }
            if matches!(self.open.last(), Some(Frame::Template | Frame::Htm)) {
                if ch == '\\' {
                    i += 1;
                } else if ch == '`' {
                    self.open.pop();
                    self.divides = true;
                } else if ch == '$' && c.get(i + 1) == Some(&'{') {
                    self.open.push(Frame::Expr);
                    self.divides = false;
                    i += 1;
                }
                i += 1;
                continue;
            }
            if ch.is_whitespace() {
                if compact && ch == ' ' && i > 0 && i + 1 < c.len() {
                    // Only in code, between tokens. A delimiter cannot join
                    // either neighbour. Beside an operator require a word or
                    // quote on the other side so operators never merge.
                    let separator = |x: char, y: char| {
                        "()[]{}:;,".contains(x)
                            || ("=?!&|".contains(x)
                                && (y.is_ascii_alphanumeric() || "_$'\"".contains(y)))
                    };
                    let (a, b) = (c[i - 1], c[i + 1]);
                    if separator(a, b) || separator(b, a) {
                        out.extend(&c[start..i]);
                        start = i + 1;
                    }
                }
                i += 1;
                continue;
            }
            let (after_dot, control, html_tag) = (self.after_dot, self.control, self.html_tag);
            self.after_dot = false;
            self.control = false;
            self.html_tag = false;
            match ch {
                '/' if c.get(i + 1) == Some(&'/') => break,
                '/' if c.get(i + 1) == Some(&'*') => {
                    self.block_comment = true;
                    i += 1;
                }
                '/' if !self.divides => {
                    // A regex, to its closing `/` on this line, then its flags.
                    let mut class = false;
                    i += 1;
                    while i < c.len() {
                        match c[i] {
                            '\\' => i += 1,
                            '[' => class = true,
                            ']' => class = false,
                            '/' if !class => break,
                            _ => {}
                        }
                        i += 1;
                    }
                    // Not closed on its line: no regex is, so this was a
                    // division read as one.
                    if i >= c.len() || c[i] != '/' {
                        self.lost = true;
                        return line.to_owned();
                    }
                    while i + 1 < c.len() && c[i + 1].is_ascii_alphabetic() {
                        i += 1;
                    }
                    self.divides = true;
                }
                '\'' | '"' => self.string = Some(ch),
                '`' => self.open.push(if html_tag {
                    Frame::Htm
                } else {
                    Frame::Template
                }),
                '{' => {
                    self.open.push(Frame::Brace);
                    self.divides = false;
                }
                '}' => {
                    // A `${…}` closed goes back to its template's text,
                    // under it; a block closed may be followed by a
                    // statement.
                    self.open.pop();
                    self.divides = false;
                }
                // A postfix `++` or `--` leaves a value, as the name before
                // it did; a prefix one leaves an expression to come.
                '+' | '-' if c.get(i + 1) == Some(&ch) => i += 1,
                '.' => {
                    self.after_dot = true;
                    self.divides = false;
                }
                '(' => {
                    self.parens.push(control);
                    self.divides = false;
                }
                // After a condition's `)` a statement starts; after any
                // other, a value was made.
                ')' => self.divides = !self.parens.pop().unwrap_or(false),
                ']' => self.divides = true,
                w if w.is_alphanumeric() || w == '_' || w == '$' => {
                    let start = i;
                    while i + 1 < c.len()
                        && (c[i + 1].is_alphanumeric() || c[i + 1] == '_' || c[i + 1] == '$')
                    {
                        i += 1;
                    }
                    let word: String = c[start..=i].iter().collect();
                    self.control =
                        !after_dot && matches!(word.as_str(), "if" | "while" | "for" | "with");
                    self.html_tag = !after_dot && word == "html";
                    self.divides = after_dot
                        || !matches!(
                            word.as_str(),
                            "return"
                                | "typeof"
                                | "instanceof"
                                | "in"
                                | "of"
                                | "new"
                                | "delete"
                                | "void"
                                | "throw"
                                | "case"
                                | "do"
                                | "else"
                                | "yield"
                                | "await"
                        );
                }
                _ => self.divides = false,
            }
            i += 1;
        }
        // A string unclosed at the line's end runs on only after a `\`:
        // anything else is a misread.
        if self.string.is_some() && !line.trim_end_matches(['\n', '\r']).ends_with('\\') {
            self.lost = true;
            return line.to_owned();
        }
        out.extend(&c[start..]);
        out
    }
}

/// **The `.xdc` bytes, with `identity_pk` built in** (#805): the public half
/// of the harness's `handoffs/identity`, as standard base64, which the Setup
/// flows check every handoff bundle against.
///
/// Refused unless it is the base64 of 32 bytes, or empty, so nothing else
/// can be written into the page's script. An empty one is what the harness
/// builds with when it cannot read its identity: the card still shows the
/// board, and no bundle verifies against it.
///
/// `report_zone` turns on the page's [`vilago_core::xdc::ZONE_REPORT`]: true
/// only for a person's 1:1 with their own agent (#825), since an app cannot
/// tell a group from a 1:1 and an update reaches every member.
///
/// **`seat` is built in as the page's `SEAT`** (#1232's delta review): true
/// only for a person's own one-to-one with their agent. The card's Setup, its
/// code page, its handoffs and its bottom bar go on it. No update can set it,
/// unlike the facts' `standing`, which a group member's forged facts could
/// carry.
///
/// **`card_id` is built in as the page's `CARD_ID`** (#1065): this card's
/// own, which every update the harness signs for it names
/// ([`signed_message`]), so an update signed for one card is no use on
/// another. 32 lowercase hex digits, or empty; refused otherwise.
pub fn card(
    identity_pk: &str,
    report_zone: bool,
    seat: bool,
    card_id: &str,
) -> anyhow::Result<Vec<u8>> {
    let is_key = identity_pk.is_empty()
        || identity_pk.len() == 44
            && identity_pk.ends_with('=')
            && identity_pk
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=');
    if !is_key {
        anyhow::bail!("{identity_pk:?} is not an identity key");
    }
    if !is_card_id(card_id) {
        anyhow::bail!("{card_id:?} is not a card id");
    }
    // **Its own copy**: the identity is baked into this one, and the built
    // page itself is shared and never changes (#1620).
    let page = index_html().to_owned();
    let (head, rest) = page
        .split_once(IDENTITY_BEGIN)
        .ok_or_else(|| anyhow::anyhow!("the page has no {IDENTITY_BEGIN}"))?;
    let (_, tail) = rest
        .split_once(IDENTITY_END)
        .ok_or_else(|| anyhow::anyhow!("the page has no {IDENTITY_END}"))?;
    let built = format!("{head}{IDENTITY_BEGIN}\"{identity_pk}\"{IDENTITY_END}{tail}");
    if built.matches(SEAT_OFF).count() != 1 {
        anyhow::bail!("the page does not carry {SEAT_OFF} exactly once");
    }
    let built = if seat {
        built.replace(SEAT_OFF, "/*SEAT*/true/*SEAT_END*/")
    } else {
        built
    };
    if built.matches(CARD_OFF).count() != 1 {
        anyhow::bail!("the page does not carry {CARD_OFF} exactly once");
    }
    let built = built.replace(CARD_OFF, &format!("/*CARD*/\"{card_id}\"/*CARD_END*/"));
    let built = with_words(&built)?;
    let built = kinds::with_kinds(&built)?;
    let built = as_shipped(&vilago_core::xdc::report_zone(&built, report_zone)?);
    Ok(vilago_core::xdc::build(&[
        ("index.html", built.as_bytes()),
        ("manifest.toml", MANIFEST),
        ("icon.png", ICON),
    ]))
}

/// **A card's own id** (#1065): 32 lowercase hex digits, or empty for a card
/// built with none.
pub fn is_card_id(id: &str) -> bool {
    id.is_empty()
        || id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// **The field every update the harness posts to a card is signed in**
/// (#1065): `{"n": <counter>, "s": <base64 Ed25519 signature>}`.
pub const SIG: &str = "sig";

/// What a signed message starts with: no handoff bundle's signed bytes
/// (`signed_payload`, whose first byte is 1) start so.
pub const UPDATE_DOMAIN: &str = "vilago board update 1\n";

/// **What the harness signs for an update `payload` to the card `card_id`,
/// with counter `n`** (#1065; Yuki, 2026-10-25): [`UPDATE_DOMAIN`], the card's
/// id, a line break, `n` in decimal, a line break, and [`canonical`] of the
/// payload less its [`SIG`]. The card builds the same bytes from the update
/// it is given and checks the signature against them. `None` when the
/// payload has no canonical form.
pub fn signed_message(card_id: &str, n: u64, payload: &Value) -> Option<Vec<u8>> {
    let body = match payload {
        Value::Object(m) if m.contains_key(SIG) => {
            let mut m = m.clone();
            m.remove(SIG);
            canonical(&Value::Object(m))
        }
        v => canonical(v),
    }?;
    Some(format!("{UPDATE_DOMAIN}{card_id}\n{n}\n{body}").into_bytes())
}

/// **The largest integer a double holds exactly**, 2^53 - 1: what the card
/// parses past it is another number than the harness wrote.
pub const SAFE_INTEGER: u64 = (1 << 53) - 1;

/// **A payload as one string, the same in the harness and on the card**
/// (#1065): the card is handed the update parsed, never the bytes the harness
/// sent, so what is signed is a form both build from the value. JSON with no
/// spaces; an object's keys sorted as JavaScript sorts strings (by UTF-16
/// unit); a string escaped as `JSON.stringify` escapes it. The card's
/// `canonSigned` is the other half, and `test/fixtures/signed-updates.json`
/// holds both to the same bytes.
///
/// **Integers within [`SAFE_INTEGER`] only** (deploy, reviewing the plan):
/// Rust and JavaScript write those alike, and not every other number. A
/// payload holding a fraction or a bigger integer has no canonical form, so
/// it is never signed, and the card would drop it: the harness's own tests
/// fail on one (`cards::post`).
pub fn canonical(v: &Value) -> Option<String> {
    let mut out = String::new();
    write_canonical(v, &mut out)?;
    Some(out)
}

fn write_canonical(v: &Value, out: &mut String) -> Option<()> {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) if i.unsigned_abs() <= SAFE_INTEGER => out.push_str(&i.to_string()),
            (None, Some(u)) if u <= SAFE_INTEGER => out.push_str(&u.to_string()),
            _ => return None,
        },
        Value::String(s) => js_string(s, out),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(x, out)?;
            }
            out.push(']');
        }
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                js_string(k, out);
                out.push(':');
                write_canonical(&m[k], out)?;
            }
            out.push('}');
        }
    }
    Some(())
}

/// A string as `JSON.stringify` writes it: `"` and `\` escaped, the five
/// controls with a short escape so, the other controls as `\u00xx`, and
/// everything else as it is.
fn js_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// What a viewer may do to a row, **from its state alone**.
///
/// Who may do it is decided by the harness when the tap comes back, from the
/// actor it resolves itself — never from anything the card says. The card is a
/// display of legal moves, not an authority: every account receives the same
/// broadcast, so a per-viewer `legal` would be a suggestion at best and a
/// forgeable claim at worst.
/// **What may be done to `r`, by somebody** (#1022): by its state, and a
/// person's live item may be deleted, a deleted one only restored (or
/// reopened by its asker).
pub fn legal_for(r: &Row) -> Vec<&'static str> {
    use vilago_core::Action as A;
    // **A gift handed back -- deleted by its holder, or said not for me
    // before -- is its giver's to hand on or delete** (#1072; LLD §2's old
    // rows): `authorize` lets its giver reassign and cancel it.
    let handed_back = r.kind.is_a_persons() && r.state == State::Declined;
    if r.dropped {
        let mut legal = vec![A::Restore, A::Reopen, A::Note];
        if handed_back {
            legal.extend([A::Reassign, A::Cancel]);
        }
        return legal.into_iter().map(A::as_str).collect();
    }
    let mut legal = legal_for_state(r.state);
    if handed_back {
        legal.extend([A::Reassign, A::Cancel]);
    }
    // **Never declined** (#1072): a person's item is handed on with For.
    if r.kind.is_a_persons() {
        legal.retain(|a| *a != A::Decline);
    }
    // **Nor an asked row, by a tap** (#1660): Decline there is its person's
    // no, which the harness records from the ask; `authorize` refuses a tap's.
    if r.state == State::Asked {
        legal.retain(|a| *a != A::Decline);
    }
    if r.kind.is_a_persons() && matches!(r.state, State::Open | State::Claimed) {
        legal.push(A::Delete);
        // **A new title** (#1070), by its holder or its giver.
        legal.push(A::Title);
        // **A date and Later** (#1022 PR 4), and Now once put off.
        legal.extend([A::When, A::Later, A::Notes]);
        if r.later.is_some() {
            legal.push(A::Now);
        }
        // **Handing it to an agent, and an offer's answer** (#1022 PR 7).
        legal.push(A::Hand);
        if !r.offers.is_empty() {
            legal.push(A::Offer);
        }
    }
    // **A comment, live or done** (#1022 PR 7, mockup 3a; the final
    // review's M2).
    if r.kind.is_a_persons() {
        legal.push(A::Comment);
    }
    // **Urgent, stat, or neither** (#1649): an agent's live work, whose
    // own person marks it; `authorize` says who.
    if r.kind == vilago_core::RowKind::Agent && matches!(r.state, State::Open | State::Claimed) {
        let level = r.mark.as_ref().map(|m| m.level);
        if level != Some(vilago_core::Urgency::Urgent) {
            legal.push(A::Urgent);
        }
        if level != Some(vilago_core::Urgency::Stat) {
            legal.push(A::Stat);
        }
        if level.is_some() {
            legal.push(A::NotUrgent);
        }
    }
    if r.kind == vilago_core::RowKind::Agent
        && matches!(r.state, State::Open | State::Claimed | State::Declined)
    {
        legal.push(A::Move);
    }
    // **A note, on any row, live or done** (#1071).
    legal.push(A::Note);
    legal.into_iter().map(A::as_str).collect()
}

/// **What `state` allows, as the card draws it** (#1597): core's table,
/// [`State::allows`], in [`vilago_core::Action::ALL`]'s order.
fn legal_for_state(state: State) -> Vec<vilago_core::Action> {
    vilago_core::Action::ALL
        .into_iter()
        .filter(|a| state.allows(*a))
        .collect()
}

/// A party's token on the board: what a row's `from` and `to` carry, and
/// what a refusal is addressed to.
pub fn token(p: &Party) -> String {
    match p {
        Party::Human { human } => human.0.clone(),
        Party::Agent { instance } => instance.agent.0.clone(),
    }
}

/// **A party as the card and the chat name it** (#1330): a person by their
/// name, an agent by [`Humans::shown`] -- "Naŭ - j9 asked Du - j2", the name
/// the room's member list shows it under. It printed the bare serial, and
/// "Yuki's j9" once there was more than one person (#688), while every other
/// surface named it -- #156 again. **No owner before it**, as in the
/// agent's own account name (Yuki, 2026-10-10): the serial's prefix is its
/// person's own (`naming::prefix`), so it already says whose.
fn display(p: &Party, humans: &Humans) -> String {
    humans.party_name(p)
}

/// A person as the card names them: their display name, or their id.
fn person_name(human: &HumanId, humans: &Humans) -> String {
    humans
        .humans
        .iter()
        .find(|h| &h.id == human)
        .map(|h| h.display.clone())
        .unwrap_or_else(|| human.0.clone())
}

/// **Whom the work is for, when that is not the doer's own person**
/// (#688): "Mia" on a row Mia asked Yuki's j1 for. Empty otherwise, and for
/// a row from before rows recorded it.
fn for_name(r: &Row, humans: &Humans) -> String {
    match (&r.for_whom, r.for_someone_else()) {
        (_, Some(human)) => person_name(human, humans),
        // **A visitor, by the name they gave** (#971 PR 4b).
        (Some(vilago_core::ForWhom::Stranger { visitor: Some(v) }), _) => v.shown(),
        (Some(vilago_core::ForWhom::Stranger { .. }), _) => "somebody not on this install".into(),
        _ => String::new(),
    }
}

/// **The `selfAddr` a person's Delta Chat gives a card** (#532): lower-case
/// hex of `sha256("{fingerprint}-{Message-ID}")`. `fingerprint` is their
/// key's, upper-case hex as the registry stores it, and `Message-ID` is the
/// card message's `rfc724_mid`, the same on every copy of it. This is dc-core's
/// `get_webxdc_self_addr` (`webxdc.rs:982`), since 1.151.0.
///
/// It is not an address. It differs per card, so it cannot link a person
/// across cards, and it follows their key across devices and address moves.
pub fn self_addr(fingerprint: &str, card_mid: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(format!("{fingerprint}-{card_mid}")))
}

/// Each person's token on the board, with every `selfAddr` their keys give
/// one card. See [`people`].
pub type People = std::collections::BTreeMap<String, Vec<String>>;

/// **Who each person on these rows is, to the card with Message-ID
/// `card_mid`** (#532): for each person who posted a row or is addressed by
/// one, their token (what a row's `from` and `to` carry) and the
/// [`self_addr`] of each fingerprint `keys` gives for them.
///
/// The card looks its own `selfAddr` up here to know which rows are its
/// viewer's. Until #532 it compared `selfAddr` with an email address, which
/// matched nobody on any client since dc-core 1.151.0, so no person was ever
/// drawn a button or saw a row under Yours. A person with no key has no entry.
pub fn people(rows: &[Row], card_mid: &str, keys: impl Fn(&HumanId) -> Vec<String>) -> People {
    let mut out = People::new();
    for r in rows {
        // **And whose agent it is addressed to** (#1070): an agent's own
        // person may withdraw or reopen its task, and the card knows them by
        // their token (`toWhose`).
        let owner = match &r.addressee {
            Party::Agent { instance } => Some(Party::Human {
                human: instance.human.clone(),
            }),
            Party::Human { .. } => None,
        };
        for p in r
            .poster
            .iter()
            .chain(std::iter::once(&r.addressee))
            .chain(owner.iter())
        {
            let Party::Human { human } = p else {
                continue;
            };
            if out.contains_key(&human.0) {
                continue;
            }
            let hashes: Vec<String> = keys(human)
                .iter()
                .map(|fp| self_addr(fp, card_mid))
                .collect();
            if !hashes.is_empty() {
                out.insert(token(p), hashes);
            }
        }
    }
    out
}

/// One row as the card reads it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoardRow {
    pub id: String,
    /// **The flow in the Tasks app the row's button opens** (#804): one of
    /// `vilago_core::FLOWS`, or nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opens: Option<String>,
    pub verb: String,
    pub pointer: String,
    /// **The chat the row lives in, when it is not this card's** (#576): the
    /// group's name, or "Yuki and j2" for a one-to-one. Empty for a row of
    /// this card's own chat. Yuki asked in Crew, saw the row on the Crew card
    /// and on j2's one-to-one card, and nothing said where it was.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub room: String,
    /// The title it was asked with (#533), the row's headline on the card.
    /// Empty for a row made before titles, which shows its pointer alone.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// **Its tags** (#2080, §4), in the order they were added; none on a row
    /// without, and an older card ignores them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub state: String,
    pub from: String,
    pub to: String,
    #[serde(rename = "fromName", skip_serializing_if = "String::is_empty")]
    pub from_name: String,
    #[serde(rename = "toName", skip_serializing_if = "String::is_empty")]
    pub to_name: String,
    /// **Whose agent it is addressed to** (#1070): that person's token, so the
    /// card knows an agent's own person; empty on a person's item.
    #[serde(rename = "toWhose", default, skip_serializing_if = "String::is_empty")]
    pub to_whose: String,
    /// **Whom the work is for**, when not the doer's own person (#688).
    #[serde(rename = "forName", default, skip_serializing_if = "String::is_empty")]
    pub for_name: String,
    /// **Whose OK an asked row waits on** (#689; deploy's review of #1292,
    /// M3): its agent's own person, who answers the ask -- not whom the work
    /// is for. Empty on a row not waiting.
    #[serde(rename = "okName", default, skip_serializing_if = "String::is_empty")]
    pub ok_name: String,
    /// **Whose reply a claimed row waits for, and what for** (#1337): the
    /// person's name and the agent's words. Empty on a row not waiting.
    #[serde(rename = "waitName", default, skip_serializing_if = "String::is_empty")]
    pub wait_name: String,
    #[serde(rename = "waitWhat", default, skip_serializing_if = "String::is_empty")]
    pub wait_what: String,
    /// **Urgent or stat, and on whose word** (#1649): what the card draws on
    /// the row, and lists first. None on a row with no mark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<MarkFact>,
    pub legal: Vec<String>,
    /// **Its notes, oldest first** (#535): the last [`NOTES_LIVE`] on an open
    /// or claimed row, and only the final one on any other. Every change
    /// re-sends every row to every member, into a log dc-core never prunes;
    /// a settled row's history stays in the store and in agents' tools.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<BoardNote>,
    #[serde(rename = "updatedAt", skip_serializing_if = "is_zero")]
    pub updated_at: u64,
    /// **Whether the person this work is for may give the seat's agent work
    /// without asking** (#689). Only on a seat card, and only on a row that
    /// agent does for another person; see [`row_standing`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<RowStanding>,
    /// **The request the row stands for** (#840), when it is an approval
    /// row or a work ask's: see [`Approval`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Approval>,
    /// **What kind of row** (#1022): `agent`, `task` or `decision`.
    pub kind: String,
    /// A decision's options (#1021), when it offers any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    /// Several of the options may be picked (#1021).
    #[serde(
        rename = "pickAny",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub pick_any: bool,
    /// Its person deleted it (#1022); restorable.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// **When it was asked for** (#1022 PR 3), a unix time: live lists are
    /// newest created first.
    #[serde(rename = "createdAt", default, skip_serializing_if = "is_zero")]
    pub created_at: u64,
    /// **When it is due** (#1022 PR 4): its day, maybe a time, and the zone
    /// it was set in. The card works out its section from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<vilago_core::DueDate>,
    /// **Put off** (#1022 PR 4): how many times running, and the day it is
    /// back; none is Someday.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub later: Option<vilago_core::Later>,
    /// **How it repeats** (#1022 PR 5): on its person's own seat cards only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<vilago_core::Repeat>,
    /// **Its person's own notes** (#1022 PR 5): on their own seat cards only.
    /// Named apart from `notes`, the notes on its acts.
    #[serde(
        rename = "personNotes",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub person_notes: Option<String>,
    /// **The item this repeat was made from** (#1022 PR 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeats: Option<String>,
    /// **What this seat's person gave** (#1022 PR 6): on the giver's own seat
    /// card, a task they gave another person -- theirs to withdraw, ask
    /// someone else or take back, from there alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub given: bool,
    /// **Whom a task given to a person is from** (#1022 PR 6): the giver's
    /// name, on every card it is on.
    #[serde(
        rename = "giverName",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub giver_name: String,
    /// **Between two people** (#1022 PR 6): a pair's row, on its two people's
    /// own cards only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub between: bool,
    /// **Who has an item now, and how it stands** (#1022 PR 7): what crosses
    /// from the child working it, on every card the item is on. Put by the
    /// harness ([`put_with`]), which reads the child where it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with: Option<With>,
    /// **Offers to take it** (#1022 PR 7), on its person's own seat cards
    /// only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offers: Vec<OfferFact>,
    /// **The item a child works** (#1022 PR 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// **What the work produced, as this card's viewer reads it** (#1022
    /// PR 8, mockup 3c): put by the harness ([`put_results`],
    /// [`show_paths`]), which knows where each file is and what the viewer
    /// may see.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<ResultFact>,
    /// **Its web links** (#1022 PR 8): https only, checked when it closed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
    /// **How many results past the [`RESULTS_SHOWN`] the card carries**
    /// (#1052's follow-ups).
    #[serde(rename = "resultsMore", default, skip_serializing_if = "is_none_more")]
    pub results_more: usize,
    /// **Its notes** (#1071, LLD §3): its `"noted"` and `"commented"` lines
    /// and the words each attempt ended with, oldest first, the last
    /// [`LINES_SHOWN`] -- on whatever cards its notes reach (`seat_rows`
    /// strips another person's agent's).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<Line>,
    /// How many earlier lines it has than it carries.
    #[serde(rename = "linesMore", default, skip_serializing_if = "is_none_more")]
    pub lines_more: usize,
    /// **The asker's words** (#1076, LLD §3): what it was asked with, by whom.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Line>,
    /// **How it ended** (#1076, LLD §3): by whom and when, how, and with what
    /// words; none while it's live.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    /// **Who last handed it on** (#1072, LLD §3), while it's live.
    #[serde(rename = "handedBy", default, skip_serializing_if = "Option::is_none")]
    pub handed_by: Option<Handed>,
    /// The assignment the picker is confirming. Zero until the first move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<u64>,
}

/// **At most this many of a row's lines on a card** (#1071): every push
/// re-sends every row, as for [`RESULTS_SHOWN`].
pub const LINES_SHOWN: usize = 20;

/// **A line, or the asker's words** (#1071, LLD §3): who wrote it, as the
/// card's token and its name, and what they wrote -- and, for the words an
/// attempt ended with (#1096), what that act made: its files, as indexes
/// into the row's `results` (`i`), and its links, into the row's `links`.
/// An act that made something and said nothing is a line with no text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    /// Time of an agent handoff, even after another move or a close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<u64>,
    pub by: String,
    #[serde(rename = "byName")]
    pub by_name: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked: Vec<usize>,
}

/// **How a row ended** (#1076, LLD §3): `closed`, `decided`, `failed`,
/// `declined`, `dropped` (deleted) or `cancelled`; who and when; and the
/// words it ended with, if any.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub by: String,
    #[serde(rename = "byName")]
    pub by_name: String,
    pub act: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// **Who handed a row on, and when** (#1072, LLD §3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Handed {
    pub by: String,
    #[serde(rename = "byName")]
    pub by_name: String,
    pub at: u64,
}

/// The words an ending act carries, as `RowNote::act` names them.
pub const ENDING_ACTS: [&str; 7] = [
    "finished",
    "decided",
    "could not do it",
    "handed back",
    "deleted",
    "withdrew",
    // **Its agent stopped it for its person** (#1296, step 5).
    "stopped",
];

/// **A row's lines, its ask, how it ended and who handed it on** (#1071,
/// #1076, LLD §3), as `row_for` puts them.
///
/// **One list, in the order it happened** (#1096): the notes, and the words
/// each attempt ended with -- a decision's answer excepted, which its band
/// says -- each with what its act made, once each; an act that made
/// something and said nothing stands at its place with no text, and names
/// nobody: on a card `seat_rows` strips, it would say who made an earlier
/// attempt.
fn lines_of(r: &Row, humans: &Humans) -> (Vec<Line>, usize) {
    let line = |by: &Option<Party>, text: &str| Line {
        moved: None,
        by: by.as_ref().map(token).unwrap_or_default(),
        by_name: by.as_ref().map(|p| display(p, humans)).unwrap_or_default(),
        text: text.to_string(),
        made: Vec::new(),
        linked: Vec::new(),
    };
    let mut all: Vec<(u64, Line)> = r
        .notes
        .iter()
        .filter(|n| {
            n.is_line()
                || (ENDING_ACTS.contains(&n.act)
                    && !(n.act == "decided" && r.kind == vilago_core::RowKind::Decision))
        })
        .map(|n| {
            let mut l = line(&n.by, &n.text);
            l.moved = (n.act == "moved").then_some(n.at);
            (n.seq, l)
        })
        .collect();
    // Where each of `of` is in `all`, once each, in the act's order.
    let at = |all: &[String], of: &[String]| {
        let mut v: Vec<usize> = Vec::new();
        for i in of.iter().filter_map(|x| all.iter().position(|y| y == x)) {
            if !v.contains(&i) {
                v.push(i);
            }
        }
        v
    };
    for o in &r.outputs {
        let made = at(&r.produced, &o.files);
        let linked = at(&r.links, &o.links);
        let l = match all.iter().position(|(seq, _)| *seq == o.seq) {
            Some(i) => &mut all[i].1,
            None => {
                let i = all.partition_point(|(seq, _)| *seq < o.seq);
                all.insert(i, (o.seq, line(&None, "")));
                &mut all[i].1
            }
        };
        l.made = made;
        l.linked = linked;
    }
    let from = all.len().saturating_sub(LINES_SHOWN);
    // **The words it ended with stay** (#1096's M3): older than the newest
    // twenty, they are carried first, with the nineteen newest.
    let ended = r
        .notes
        .iter()
        .rev()
        .find(|n| {
            r.state.is_terminal()
                && n.at == r.ended_at
                && ENDING_ACTS.contains(&n.act)
                && n.by == r.ended_by
        })
        .and_then(|n| all.iter().position(|(seq, _)| *seq == n.seq))
        .filter(|i| *i < from);
    let kept = all
        .into_iter()
        .enumerate()
        .filter(|(i, _)| match ended {
            Some(e) => *i == e || *i > from,
            None => *i >= from,
        })
        .map(|(_, (_, l))| l)
        .collect();
    (kept, from)
}

fn outcome_of(r: &Row, humans: &Humans) -> Option<Outcome> {
    let act = match r.state {
        State::Closed if r.kind == vilago_core::RowKind::Decision => "decided",
        State::Closed => "closed",
        State::Failed => "failed",
        State::Declined if r.dropped => "dropped",
        State::Declined => "declined",
        // **Stopped by its agent for its person** (#1296, step 5).
        State::Cancelled if r.stopped.is_some() => "stopped",
        State::Cancelled => "cancelled",
        _ => return None,
    };
    // **The words it ended with**: its ending act's own note -- never a note
    // added after, which `outcome_note` would be.
    let text = r
        .notes
        .iter()
        .rev()
        .find(|n| n.at == r.ended_at && ENDING_ACTS.contains(&n.act) && n.by == r.ended_by)
        .map(|n| n.text.clone());
    Some(Outcome {
        by: r.ended_by.as_ref().map(token).unwrap_or_default(),
        by_name: r
            .ended_by
            .as_ref()
            .map(|p| display(p, humans))
            .unwrap_or_default(),
        act: act.to_string(),
        at: r.ended_at,
        text,
    })
}

/// **At most this many of a row's results on a card** (#1052's follow-ups):
/// every push re-sends every row, into a log dc-core never prunes.
pub const RESULTS_SHOWN: usize = 20;

fn is_none_more(n: &usize) -> bool {
    *n == 0
}

/// **A result on the card** (#1022 PR 8): its path as the card's viewer
/// reads it, how it opens -- `null` for code, and for a folder the viewer
/// may not see -- and its index among the row's results, which `open` names
/// back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultFact {
    pub name: String,
    pub opens: Option<vilago_core::Opens>,
    pub i: usize,
}

/// **Where each row's results are**, by row id: the room whose folder holds
/// each, by index ([`vilago_core::results::rooms_of`]).
pub type ResultRooms = std::collections::BTreeMap<TaskId, Vec<Option<vilago_core::Place>>>;

/// **A row's results, as `view` reads them** (#1022 PR 8): those that open,
/// each with its index among them all, which an open tap names. One that
/// opens nowhere -- code, or a folder the viewer may not see -- isn't drawn
/// (LLD §5, "no name-only rows"), so it neither takes one of the twenty
/// places nor counts in "and N more".
pub fn results_of(r: &Row, rooms: &ResultRooms, view: &vilago_core::PathView) -> Vec<ResultFact> {
    let at = rooms.get(&r.id);
    r.produced
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let s = match at.and_then(|a| a.get(i)).cloned().flatten() {
                Some(place) => vilago_core::results::shown(f, &place, view),
                None => vilago_core::Shown {
                    text: vilago_core::results::name_of(f).to_string(),
                    opens: None,
                },
            };
            ResultFact {
                name: s.text,
                opens: s.opens,
                i,
            }
        })
        .filter(|x| x.opens.is_some())
        .collect()
}

/// **Paths on a row, as this card's viewer reads them** (#1022 PR 8,
/// #1020): its results, and the machine paths in its title, pointer and
/// notes. The
/// stored row keeps what was written, so an old row reads the same way.
pub fn show_paths(b: &mut BoardRow, r: &Row, rooms: &ResultRooms, view: &vilago_core::PathView) {
    let said = |t: &str| vilago_core::results::in_text(t, view);
    let mut results = results_of(r, rooms, view);
    b.results_more = results.len().saturating_sub(RESULTS_SHOWN);
    results.truncate(RESULTS_SHOWN);
    b.results = results;
    b.title = said(&b.title);
    b.pointer = said(&b.pointer);
    // **And what it waits for** (#1337): the agent's words.
    b.wait_what = said(&b.wait_what);
    for n in b.notes.iter_mut() {
        n.text = said(&n.text);
    }
    // **And its lines, its ask and its outcome** (#1071, #1076).
    for l in b.lines.iter_mut().chain(b.ask.as_mut()) {
        l.text = said(&l.text);
    }
    if let Some(o) = b.outcome.as_mut() {
        o.text = o.text.as_deref().map(said);
    }
    // **And an agent's other words on it** (#1052's follow-ups) -- never a
    // decision's options, which the card sends back as the answer (Yuki).
    for o in b.offers.iter_mut() {
        o.note = o.note.as_deref().map(said);
    }
    if let Some(a) = b.approval.as_mut().and_then(|a| a.asked.as_mut()) {
        a.reason = a.reason.as_deref().map(said);
    }
}

/// [`show_paths`], **onto a card's facts**.
pub fn put_results(
    facts: &mut Value,
    rows: &[Row],
    rooms: &ResultRooms,
    view: &vilago_core::PathView,
) {
    let Some(all) = facts.get_mut("rows").and_then(Value::as_array_mut) else {
        return;
    };
    for v in all {
        let Some(r) = v
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| rows.iter().find(|r| r.id.0 == id))
        else {
            continue;
        };
        let mut results = results_of(r, rooms, view);
        if results.len() > RESULTS_SHOWN {
            v["resultsMore"] = json!(results.len() - RESULTS_SHOWN);
            results.truncate(RESULTS_SHOWN);
        }
        if !results.is_empty() {
            v["results"] = json!(results);
        }
        let say = |v: &mut Value| {
            if let Some(t) = v.as_str() {
                *v = json!(vilago_core::results::in_text(t, view));
            }
        };
        // `get_mut`, never `v[k]`: indexing puts a null where nothing was.
        for k in ["title", "pointer", "waitWhat"] {
            if let Some(t) = v.get_mut(k) {
                say(t);
            }
        }
        let each = |v: &mut Value, key: Option<&str>| {
            if let Some(all) = v.as_array_mut() {
                for x in all {
                    match key {
                        Some(k) => {
                            if let Some(t) = x.get_mut(k) {
                                say(t);
                            }
                        }
                        None => say(x),
                    }
                }
            }
        };
        // **And an agent's other words on it** (#1052's follow-ups) -- never a
        // decision's options, which the card sends back as the answer (Yuki).
        for (k, field) in [
            ("notes", Some("text")),
            ("offers", Some("note")),
            ("lines", Some("text")),
        ] {
            if let Some(all) = v.get_mut(k) {
                each(all, field);
            }
        }
        // **And its ask and its outcome** (#1076).
        for p in ["/ask/text", "/outcome/text"] {
            if let Some(t) = v.pointer_mut(p) {
                say(t);
            }
        }
        if let Some(t) = v.pointer_mut("/approval/asked/reason") {
            say(t);
        }
    }
}

/// **What crosses from a child to its item's card** (#1022 PR 7, LLD §2):
/// its agent and its state, and since when -- never its notes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct With {
    pub agent: String,
    #[serde(rename = "agentName")]
    pub agent_name: String,
    pub state: String,
    pub since: u64,
}

/// An offer to take an item (#1022 PR 7), as its person's card shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OfferFact {
    pub agent: String,
    #[serde(rename = "agentName")]
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// **What a card is told of the child working an item** (#1022 PR 7).
pub fn with_of(child: &Row, humans: &Humans) -> With {
    With {
        agent: token(&child.addressee),
        agent_name: display(&child.addressee, humans),
        state: format!("{:?}", child.state).to_lowercase(),
        since: child.moved_at,
    }
}

/// **Each item's `with`, onto a card's facts** (#1022 PR 7): `children` are
/// the items' children, item id first.
pub fn put_with(
    facts: &mut Value,
    children: &std::collections::BTreeMap<TaskId, Row>,
    humans: &Humans,
) {
    let Some(rows) = facts.get_mut("rows").and_then(Value::as_array_mut) else {
        return;
    };
    for r in rows {
        let child = r
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| children.get(&TaskId(id.to_string())));
        if let Some(c) = child {
            r["with"] = json!(with_of(c, humans));
        }
    }
}

/// **What a card says about a row that stands for a request** (#840, LLD
/// §3.4): on every card, which request; on the decider's own seat card, while
/// it waits, what is asked and the answers, with `decide`. Built by the
/// harness from the stores, never from a card.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Approval {
    /// The request, as `approval.decide` names it back: `"installs:12"`.
    #[serde(rename = "ref")]
    pub reference: String,
    /// True only where the harness would take `approval.decide` (LLD §4).
    #[serde(default)]
    pub decide: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<Asked>,
}

/// **What is asked**, in the harness's own words (#840): today's chat
/// question split from its numbered answers, which become the buttons.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Asked {
    /// install, edit, act, invite, join or ask.
    pub kind: String,
    /// The agent the request is about.
    pub agent: String,
    pub body: String,
    pub yes: String,
    pub no: String,
    /// The standing switch's words, where a standing yes is offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<String>,
    /// **The agent's own words** for why it asks (#840 PR 3, LLD §3.4), at
    /// most 500 characters: shown apart from what the harness verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When it was asked, seconds since the epoch.
    pub at: u64,
    /// **A Bluesky post's images** (#892 PR 3b), in order and at most four:
    /// what screen A shows under what is asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<AskedImage>,
    /// **The account it acts as** (#985), for a mail, a calendar write or a
    /// Bluesky write: screen A names it at the top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<AskedAccount>,
    /// **A reply to a mail** (#2019, the mail reply card): what screen A draws
    /// as the card, and what Edit changes (the text only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<AskedReply>,
    /// **A key to paste** (#1981): screen A's sealed field, and the handoff
    /// it seals to. Allow goes only with the key, sealed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paste: Option<AskedPaste>,
}

/// **The sealed field of a held store** (#1981): what it's for, and the
/// handoff key it seals to (#337's bundle), which the card checks against
/// the identity key it was built with before it seals.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AskedPaste {
    /// What it's called on the card: the store's name, or the agent's word.
    pub name: String,
    /// The fewest characters Store it takes.
    pub min: usize,
    pub handoff: String,
    pub identity_pk: String,
    pub handoff_pk: String,
    pub expires_at: u64,
    pub handoff_sig: String,
}

/// **A reply to a mail, as the card draws it** (#2019): who it goes to (the
/// thread's people, fixed), the agent's line on the mail, the subject, and the
/// draft. `her_mail` is the agent's words and may hold a stranger's; the card
/// draws it as a quoted line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AskedReply {
    /// Who it is for, as the card says it: the sender's name, else address.
    pub name: String,
    /// The addresses it goes to.
    pub to: Vec<String>,
    pub her_mail: String,
    pub subject: String,
    /// The draft, in full: what Send sends and Edit changes.
    pub text: String,
    /// Another mail came on the thread, and the draft changed with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub updated: bool,
}

/// **The account a request acts as** (#985): "Sends from", "Posts as",
/// "Calendar Studio in" and the like, the account, and whether it is the
/// person's main one -- as main is now, so a change of main shows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AskedAccount {
    #[serde(rename = "as")]
    pub as_: String,
    pub value: String,
    pub main: bool,
}

/// **An image a request carries** (#892 PR 3b): its alt text, and a preview
/// the harness made from the very bytes that go out.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AskedImage {
    pub alt: String,
    /// Base64 of a JPEG at most 320 px a side. A request whose previews
    /// cannot all be had is not offered (#469: nothing approved unseen).
    #[serde(default)]
    pub jpeg: String,
}

/// **A new agent an agent proposed** (#840, LLD §1): never an Allow, but made
/// in the New agent flow, which it fills in. On its person's seat card, while
/// it waits.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NewAgent {
    #[serde(rename = "ref")]
    pub reference: String,
    /// The agent that proposed it.
    pub agent: String,
    /// Its job title, as the flow's first field takes it.
    pub title: String,
    /// Its job details: what the agent wrote, and what the person asked for.
    pub details: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// **The proposing agent's own words** for why (#840 cleanup, LLD §3.4),
    /// at most 500 characters: shown in the flow apart from what it proposed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// When it was asked, seconds since the epoch.
    pub at: u64,
    /// **An envoy's** (#971 PR 3a); absent for an agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub envoy: bool,
}

/// **A confirmation** (#840, LLD §1): something the person asked the seat's
/// agent for in this chat. No row; the seat's facts carry it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Confirm {
    #[serde(rename = "ref")]
    pub reference: String,
    pub asked: Asked,
}

/// A row's standing yes, as the seat card offers to give or take it back.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RowStanding {
    /// The person the work is for: what a tap sends back.
    #[serde(rename = "forWhom")]
    pub for_whom: String,
    /// Whether their requests already reach the agent without asking.
    pub allowed: bool,
}

/// **The seat a card is in** (#689): the agent whose one-to-one with its own
/// person it is, and whose requests reach that agent without asking that
/// person (`vilago_core::workasks::Standing`). Only a seat card is given one:
/// a card's updates reach every member of its chat, and in a seat that is the
/// person and their agent.
#[derive(Debug, Clone, PartialEq)]
pub struct Seat {
    pub agent: InstanceKey,
    pub allowed: Vec<HumanId>,
    /// **The zone the harness holds for the seat's person, and whether they
    /// were already asked about a different one** (#863). The card's
    /// `ZONE_REPORT` sends the device's zone only while it differs and they
    /// were not. `None` when they have no zone.
    pub zone: Option<SeatZone>,
    /// **The seat's own chat** (#1022 PR 3).
    pub conv: vilago_core::ConvId,
}

/// See [`Seat::zone`].
#[derive(Debug, Clone, PartialEq)]
pub struct SeatZone {
    pub zone: String,
    pub settled: bool,
}

/// **The control a seat card draws on a row** (#689): a row its agent does
/// for another person, not one still waiting for this person's answer to
/// the ask, which the question in the chat settles.
pub fn row_standing(r: &Row, seat: &Seat) -> Option<RowStanding> {
    let Party::Agent { instance } = &r.addressee else {
        return None;
    };
    if *instance != seat.agent || r.state == State::Asked {
        return None;
    }
    let whose = r.for_someone_else()?;
    Some(RowStanding {
        for_whom: whose.0.clone(),
        allowed: seat.allowed.contains(whose),
    })
}

/// One note as the card shows it (#535).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoardNote {
    /// Who wrote it, as the card names them.
    pub by: String,
    /// What they did with it: "asked", "finished", "decided" (`TaskAct::said`).
    pub act: String,
    pub at: u64,
    pub text: String,
}

/// **The names of the chats rows live in**, by the row's `origin` (#576):
/// only the chats other than the card's own. See [`BoardRow::room`].
pub type Rooms = std::collections::BTreeMap<String, String>;

/// How many notes an open or claimed row carries to the card (#535).
pub const NOTES_LIVE: usize = 5;

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// **A row's mark, as the card reads it** (#1649): `urgent` or `stat`, and
/// the person whose word it is, by token and by name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkFact {
    pub level: String,
    pub by: String,
    #[serde(rename = "byName", default, skip_serializing_if = "String::is_empty")]
    pub by_name: String,
}

pub fn row_for(r: &Row, humans: &Humans) -> BoardRow {
    let (lines, lines_more) = lines_of(r, humans);
    BoardRow {
        tags: r.tags.clone(),
        approval: r.approval.as_ref().map(|a| Approval {
            reference: a.clone(),
            decide: false,
            asked: None,
        }),
        // A seat card's only: see `facts`.
        opens: None,
        id: r.id.0.clone(),
        verb: format!("{:?}", r.verb).to_lowercase(),
        pointer: r.pointer.0.clone(),
        title: r.title.clone().unwrap_or_default(),
        room: String::new(),
        state: format!("{:?}", r.state).to_lowercase(),
        from: r.poster.as_ref().map(token).unwrap_or_default(),
        to: token(&r.addressee),
        from_name: r
            .poster
            .as_ref()
            .map(|p| display(p, humans))
            .unwrap_or_default(),
        to_name: display(&r.addressee, humans),
        to_whose: match &r.addressee {
            Party::Agent { instance } => instance.human.0.clone(),
            Party::Human { .. } => String::new(),
        },
        for_name: for_name(r, humans),
        ok_name: match &r.addressee {
            Party::Agent { instance } if r.state == vilago_core::State::Asked => {
                person_name(&instance.human, humans)
            }
            _ => String::new(),
        },
        wait_name: r
            .waiting
            .as_ref()
            .map(|w| person_name(&w.on, humans))
            .unwrap_or_default(),
        wait_what: r
            .waiting
            .as_ref()
            .map(|w| w.what.clone())
            .unwrap_or_default(),
        mark: r.mark.as_ref().map(|m| MarkFact {
            level: m.level.as_str().to_string(),
            by: m.word.0.clone(),
            by_name: person_name(&m.word, humans),
        }),
        given: false,
        giver_name: vilago_core::giver(r)
            .map(|g| person_name(&g, humans))
            .unwrap_or_default(),
        between: r.origin.people().is_some(),
        with: None,
        offers: r
            .offers
            .iter()
            .map(|o| OfferFact {
                agent: token(&o.by),
                agent_name: display(&o.by, humans),
                note: o.note.clone(),
            })
            .collect(),
        parent: r.parent.as_ref().map(|p| p.0.clone()),
        lines,
        lines_more,
        ask: r.ask_note.as_ref().map(|text| Line {
            moved: None,
            by: r.poster.as_ref().map(token).unwrap_or_default(),
            by_name: r
                .poster
                .as_ref()
                .map(|p| display(p, humans))
                .unwrap_or_default(),
            text: text.clone(),
            made: Vec::new(),
            linked: Vec::new(),
        }),
        outcome: outcome_of(r, humans),
        assignment: (r.kind == vilago_core::RowKind::Agent && r.handed_seq != 0)
            .then_some(r.handed_seq),
        handed_by: r
            .handed_by
            .as_ref()
            .filter(|_| !r.state.is_terminal())
            .map(|p| Handed {
                by: token(p),
                by_name: display(p, humans),
                at: r.handed_at,
            }),
        // Put by the harness, which knows where each file is (#1022 PR 8).
        results: Vec::new(),
        results_more: 0,
        links: r.links.clone(),
        // **None on an approval row** (#840): `authorize` refuses every act on
        // it, and a button the harness would refuse is a button not to draw.
        legal: if r.approval.is_some() {
            Vec::new()
        } else {
            legal_for(r).into_iter().map(str::to_string).collect()
        },
        notes: {
            let keep = if matches!(r.state, State::Open | State::Claimed) {
                NOTES_LIVE
            } else {
                1
            };
            let from = r.notes.len().saturating_sub(keep);
            r.notes[from..]
                .iter()
                .map(|n| BoardNote {
                    by: n
                        .by
                        .as_ref()
                        .map(|p| display(p, humans))
                        .unwrap_or_default(),
                    act: n.act.to_string(),
                    at: n.at,
                    text: n.text.clone(),
                })
                .collect()
        },
        // moved_at, NOT last_moved. The card renders this as an age, and
        // last_moved is a sequence number: row #1 read as one second past the
        // epoch and the card showed "20710d".
        updated_at: r.moved_at,
        standing: None,
        kind: match r.kind {
            vilago_core::RowKind::Agent => "agent",
            vilago_core::RowKind::Task => "task",
            vilago_core::RowKind::Decision => "decision",
        }
        .to_string(),
        options: r
            .choices
            .as_ref()
            .map(|c| c.options.clone())
            .unwrap_or_default(),
        pick_any: r.choices.as_ref().is_some_and(|c| c.any),
        deleted: r.dropped,
        created_at: r.created_at,
        due: r.due.clone(),
        later: r.later.clone(),
        repeat: r.repeat.clone(),
        person_notes: r.person_notes.clone(),
        repeats: r.repeats.as_ref().map(|t| t.0.clone()),
    }
}

/// The whole board, as one facts payload.
///
/// A **snapshot, not a delta**, which is what the card expects — it replaces
/// its rows wholesale. That is also why the caller must bound how often this is
/// sent: dc-core never prunes a live instance's status-update log, so every
/// push is kept forever and replayed on every open.
/// The payload shape the harness and the shipped app agree on.
///
/// **It is stamped into every facts update, and the app claims it as `MY_V`.**
/// The two must be equal in one build; `the_asset_version_and_the_app_agree`
/// pins the pair, because a bump that moves one and not the other makes every
/// fresh card report a mismatch against itself.
///
/// The problem it exists for: a `.xdc` is an ATTACHMENT. Once sent, those bytes
/// are what every member runs forever -- redeploying the harness does not touch
/// them. So the moment this crate's `app/index.html` changes, every card
/// already in a room keeps rendering the old app while the harness sends
/// new-shaped facts at it, and nothing says so. The card reports instead, and
/// the harness replaces it (n-way #817).
///
/// **Bump this and `MY_V` together whenever a payload's SHAPE changes.** A
/// wording change needs no bump: the handshake exists for shapes, and a card
/// whose text is a sentence behind is not a dead card.
///
/// 1: the first shipped shape -- `facts` with `rows`, `warn` and
/// `finishedTotal`, and acts back.
///
/// 2: rows gained `toAddr` and `fromAddr`. The card compared its own
/// `selfAddr` against them to decide whether a row is yours, which gates the
/// "Yours" filter AND whether any action buttons render at all. It had been
/// comparing against `to`/`from`, which are TOKENS. The addresses never
/// matched either, because `selfAddr` is not an address: see 5.
///
/// 3: one info message per moved row, each with an `href` to that row
/// (fa6cce4), and the card listens for `hashchange` to scroll to it.
///
/// 4: not a shape change -- the owner's call, 2026-09-26. The Live and Done
/// pills now split rows by settled (#366, PR #367), and a card already in a
/// room keeps the filters it was sent with: a failed or declined row stays
/// invisible under three of five pills there until the card is replaced. The
/// bump is what replaces it.
///
/// 5: rows lose `toAddr` and `fromAddr`, and facts gain `people` (#532).
/// `selfAddr` is a per-card hash, not an address, so v2's comparison never
/// matched; the card now finds its viewer's tokens in `people`.
///
/// 6: a seat card's facts gain `standing`, and its rows `standing` (#689):
/// who may give the seat's agent work without asking, and the tap that gives
/// or takes that back.
///
/// 7: a seat card's rows gain `opens` (#804), the flow in the Tasks app the
/// row's button opens.
///
/// 8: the facts' `providers` gain `works` (#819): whether each provider last
/// accepted its credential, `true`, `false` or `null`.
///
/// 9: the facts' agents' `badge` gains `partner`, `pattern`, `effort`,
/// `picture` and `picture_kept`, and the facts `taken` (#846): the whole icon,
/// which the Tasks app now draws, and every slot the harness would refuse.
///
/// 10: rows gain `approval` (#840), the request a row stands for, with what
/// is asked and `decide` on its person's own seat card; a seat card's facts
/// gain `confirms`. See docs/approval-wire-format.md.
///
/// 11: a seat card's facts gain `creates` (#840): the new agents its agent
/// proposed, which the New agent flow is filled in from.
///
/// 12: Don't create it on a proposed new agent declines it (#840 PR 3,
/// 78c00d3c): a seat card's `creates` are answered from the New agent flow.
///
/// 13: a proposed new agent carries its reason (#840 cleanup, a78438c9),
/// which its flow shows.
///
/// 14: Setup's Bluesky connection (#892 PR 1, 5326b021), a capability agents
/// are not offered yet.
///
/// 15: `asked` gains `images` (#892 PR 3b): a Bluesky post's images, each
/// its alt text and a small preview, which screen A draws.
///
/// 16: a seat card's `agentconfig.facts` gain `jobs` (#965, the Board's
/// Scheduled Jobs tab): the person's own scheduled jobs, and the
/// `schedule.delete` tap that deletes one. That stream has its own `v`, so
/// this bump is what has a card that missed its replacement report itself
/// (docs/designs/2026-10-10-board-lld.md §12). #966 adds `village` and
/// `operator` under the same number (R2 shares one bump, LLD §12), and the
/// `invite.request` tap.
/// 17: the facts' `providers` gain `held` and `refused` (#957 PR 2): a limit
/// in force, and what a person must fix.
///
/// 18: `connections` lists every linked account with its `id` and `main`, and
/// `asked` gains `account` (#985): several Google and Bluesky accounts, the
/// main one chosen with `connection.main`, and the account a request acts as.
///
/// 19: the facts' `providers` gain `owner`, `whose` gains `"founder"`, and the
/// facts gain `default_provider` (#996): the founder's subscriptions in
/// another person's list, and where the New agent flow starts.
///
/// 20: `connections` gains `{kind: "icloud", account, id, main}` after the
/// Google accounts, and a mail account's `main` is the one main across Gmail
/// and iCloud (#1017).
/// 21: a row says its `kind` (`agent`, `task`, `decision`), a decision its
/// `options` and `pickAny`, and a deleted item `deleted` (#1022 PR 2).
/// 22: a seat card's facts carry `counts`, and its rows `here` and
/// `createdAt`; `page`, and the card's `more`, `add` and `opened` (#1022 PR 3).
/// 23: rows carry `due` and `later`, and `counts.someday`; the card sends
/// `when`, `later` and `now`; and Agents has no This chat, so rows carry no
/// `here`, `counts` no `agentsHere`, and a page or a `more` no `here`
/// (#1022 PR 4).
/// 24: rows carry `repeat`, `personNotes` and `repeats` (their person's own
/// seat cards only); the card sends a `when` with its `repeat`, a `notes`, and
/// a `later` with the device's `zone` (#1022 PR 5).
/// 25: rows carry `given`, `giverName` and `between`; the card sends an `add`
/// with `for`, `in`, `due` and `zone`, and a `giving` ask, answered with
/// `{type: "giving", people}` (#1022 PR 6).
/// 26: rows carry `with`, `offers` and `parent`; the card sends `hand`,
/// `offer` (with `yes`) and `comment` (#1022 PR 7).
/// 27: rows carry `results` and `links`, and the card sends `open` (#1022
/// PR 8).
/// 28: rows carry `resultsMore`, how many results past the 20 they carry
/// (#1052's follow-ups).
///
/// 29: a seat card's `counts` gain `others` (#1070 PR 3): ended gifts are
/// paged as Others.
///
/// 30: rows carry `lines`, `linesMore`, `ask`, `outcome` and `handedBy`
/// (#1070 PR 5): the page's notes box, the asker's words, how it ended and
/// who handed it on.
///
/// 31: a row's `lines` carry the words each attempt ended with, in their
/// place, and a line carries `made` and `linked`, what its act made
/// (#1096).
///
/// 32: each agent in the facts carries `envoy`, a proposed new agent too,
/// and New agent sends `envoy: true` for one (#971 PR 3a).
///
/// 33: a group's facts carry `envoys`, and its card asks `envoyNotes` and
/// `envoyNote` (#971 transparency).
///
/// 34: `connections` gains `{kind: "site", id, account, site, url, state,
/// why, at, held, refused, added, used}` per website login, and a seat card
/// sends `site.uses` and `site.again`, answered `site.result` (#1110 2c).
///
/// 35: a seat card's facts carry `visitors`, and the founder's
/// `unidentified`, and it sends `visitor.make`, answered `visitor.result`
/// (#971 PR 2b).
///
/// 36: a group card's facts carry `visitorAddrs`, the `selfAddr` each visitor
/// of the group has for the card, and the card shows them only that visitors
/// can't read the board (#971 7b).
///
/// 37: a seat card's facts carry `tools`: each tool the foreman installed
/// here at the version it's on now, the harness's own that are here, the
/// sources it installs from, the free space, the nightly window and the
/// registry's address (#1152).
///
/// 38: a seat card's jobs carry `timing`, what its editor opens with, and the
/// card sends `schedule.edit`, answered `schedule.result` (#1045).
///
/// 39: a seat card's facts carry `ponto_catalog` and `ponto_on`, and
/// `connections` gains `{kind: "ponto", id, account, signed_in_as, rule,
/// groups, …}` per Ponto connection; it asks for a `ponto` handoff, and sends
/// `ponto.rules` and `ponto.unlink`, answered `ponto.result` (Ponto step 5).
///
/// 40: a Ponto connection carries `hosts_on_replace`, the hosts a new key
/// would go to as well, which the card says before Replace the key takes
/// them (#1377's review).
///
/// 41: a Ponto connection carries `always`, its "always" yeses, and the card
/// sends `ponto.forget_always` to take one back, answered `ponto.result`
/// (#1382's follow-up).
/// 42: a Ponto connection carries `mcp`, a remote MCP server's address,
/// trust switch and tools; the card sends `trusts_hints` with an MCP
/// server's `ponto.rules`, and `ponto.approve_tools` (Ponto step 9c, #1389).
/// 43: a Ponto connection carries `calls`, its latest calls (Ponto step 8b,
/// #1399).
/// 44: a catalog entry carries `signs_in` and a Ponto connection `engine`;
/// the card sends `ponto.sign_in` and takes `ponto.code` back (Ponto step
/// 13b).
/// 45: the card sends `ponto.hand_in` (retired in Board v1.42, #1947: no key is
/// handed to an agent), from the switch for a connection's
/// `handed` (Ponto step 8d, #1404).
/// 46: a catalog entry carries `pastes`, `sign_in_hosts` and `register`
/// (Ponto step 13b3).
/// 47: a Ponto connection carries `granted`, the scopes its person granted
/// it (t4306).
/// 48: the connections carry SSH connections (`kind: "ponto_ssh"`), and the
/// card sends `ponto.ssh_scan`, `ponto.ssh_link`, `ponto.ssh_rules` and
/// `ponto.ssh_unlink`, and takes `ponto.ssh_keys` back (Ponto step 17a).
/// 49: the facts carry `app`, and the card sends `update` (#1741). **The one
/// bump that brings every chat the Update line**: a card is no longer
/// replaced for its version's name, and a card before Board v1.11 has no
/// Update line, so without it the cards in chats would never update. Each
/// one sees `v: 49`, reports itself and is replaced once; from v1.11 on, a
/// newer card is on demand.
/// 51: a seat card's ended rows are lean, and the card asks for one's notes
/// with `rowNotes` when it is opened (#2221 part F3). An older card would
/// open an ended row on no notes at all, so it is replaced once.
pub const ASSET_VERSION: u32 = 51;

/// What an old card reports when the facts are stamped newer than it is.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionMismatch {
    /// What the card in the chat speaks.
    pub app: u32,
    /// What the harness stamped, which is what this build speaks.
    pub server: u32,
}

/// Reads a status-update payload, if it is a version report.
///
/// Attacker-shaped like everything else off the card: the numbers are only ever
/// logged, and the harness's answer -- ship a replacement -- is the same
/// whatever they say. They are carried so a person reading the log can see
/// which way the drift went.
pub fn parse_version_mismatch(payload: &Value) -> Option<VersionMismatch> {
    if payload.get("type").and_then(Value::as_str)? != "version_mismatch" {
        return None;
    }
    Some(VersionMismatch {
        app: payload
            .get("appVersion")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        server: payload
            .get("serverVersion")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
    })
}

/// Every version report in a status-update response, with its serial.
pub fn version_mismatches_in(raw: &str) -> Vec<(u32, VersionMismatch)> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| {
            let serial = item.get("serial").and_then(Value::as_u64).unwrap_or(0) as u32;
            Some((serial, parse_version_mismatch(item.get("payload")?)?))
        })
        .collect()
}

///
/// `people` is [`people`]'s answer for the card these facts go to: the card
/// finds its viewer in it.
///
/// `rooms` names the chats rows live in when they are not this card's.
///
/// `seat` is given for a seat card only (#689): its agent's standing yeses go
/// out as `standing`, `{agent, allowed: [{forWhom, name}]}`, and each row its
/// agent does for another person carries [`row_standing`].
pub fn facts(
    rows: &[Row],
    humans: &Humans,
    warn: Option<&str>,
    people: &People,
    rooms: &Rooms,
    seat: Option<&Seat>,
) -> Value {
    facts_with(
        rows,
        humans,
        warn,
        people,
        rooms,
        seat,
        &std::collections::BTreeMap::new(),
        &[],
        &[],
    )
}

/// [`facts`], **with the requests rows stand for and the seat's
/// confirmations** (#840): `approvals` by row id, as the harness read them
/// for this card; `confirms` go out on a seat card only.
#[allow(clippy::too_many_arguments)]
pub fn facts_with(
    rows: &[Row],
    humans: &Humans,
    warn: Option<&str>,
    people: &People,
    rooms: &Rooms,
    seat: Option<&Seat>,
    approvals: &std::collections::BTreeMap<String, Approval>,
    confirms: &[Confirm],
    creates: &[NewAgent],
) -> Value {
    let mut v = json!({
        "type": "facts",
        // The stamp an older card compares itself against. See ASSET_VERSION.
        "v": ASSET_VERSION,
        // **The harness's own card's name** (#1741): a card whose own is
        // older offers it, on demand. Older cards ignore it.
        "app": name(),
        "rows": board_rows(rows, humans, rooms, seat, approvals),
        "people": people,
    });
    if let Some(w) = warn {
        v["warn"] = json!(w);
    }
    if let Some(s) = seat {
        // A seat card is only ever in its person's own 1:1, so the zone goes
        // to them and nobody else (#863). `null` when they have none.
        v["zone"] = json!(s.zone.as_ref().map(|z| z.zone.clone()));
        v["zoneSettled"] = json!(s.zone.as_ref().is_some_and(|z| z.settled));
        if !confirms.is_empty() {
            v["confirms"] = json!(confirms);
        }
        if !creates.is_empty() {
            v["creates"] = json!(creates);
        }
        v["standing"] = json!({
            "agent": s.agent.agent.0,
            "allowed": s
                .allowed
                .iter()
                .map(|h| json!({ "forWhom": h.0, "name": person_name(h, humans) }))
                .collect::<Vec<_>>(),
        });
    }
    v
}

/// **The rows as a card reads them**, for its facts and for a page of a
/// list (#1022 PR 3): with the chat each lives in, and on a seat card its
/// standing and its flow.
pub fn board_rows(
    rows: &[Row],
    humans: &Humans,
    rooms: &Rooms,
    seat: Option<&Seat>,
    approvals: &std::collections::BTreeMap<String, Approval>,
) -> Vec<BoardRow> {
    rows.iter()
        .map(|r| {
            // **A person's Later is theirs** (review I2; LLD Proposed 4 and
            // 8): only on their own seat cards, and Now with it. A group's
            // card reaches every member, and another person's seat card is
            // that person's.
            let own = seat.is_some_and(
                |s| matches!(&r.addressee, Party::Human { human } if *human == s.agent.human),
            );
            // **And where they are** (deploy's review of #1041): a due's
            // zone, as only a seat card's facts carry it.
            let hidden;
            // **And their repeat and notes** (#1022 PR 5), as Later.
            let r = if !own
                && (r.later.is_some()
                    || r.due.is_some()
                    || r.repeat.is_some()
                    || r.person_notes.is_some())
            {
                hidden = Row {
                    later: None,
                    repeat: None,
                    person_notes: None,
                    due: r.due.clone().map(|d| vilago_core::DueDate {
                        zone: String::new(),
                        ..d
                    }),
                    ..r.clone()
                };
                &hidden
            } else {
                r
            };
            let base = row_for(r, humans);
            BoardRow {
                room: rooms.get(&r.origin.0).cloned().unwrap_or_default(),
                standing: seat.and_then(|s| row_standing(r, s)),
                given: seat.is_some_and(|s| vilago_core::giver(r).as_ref() == Some(&s.agent.human)),
                // **Offers are its person's** (#1022 PR 7): on their own seat
                // cards only.
                offers: if own { base.offers } else { Vec::new() },
                // A flow is opened from a person's own seat card (#804).
                opens: seat.and(r.opens.clone()),
                approval: approvals.get(&r.id.0).cloned().or(base.approval),
                ..base
            }
        })
        .collect()
}

/// **How many of each ended list a seat card's facts carry** (#1022 PR 3):
/// dc-core keeps every facts push in the card's log forever, so the snapshot
/// is bounded; the rest are paged in on request.
pub const SHOWN: usize = 20;

/// **A seat card's paged lists** (#1022 PR 3): the person's own items, done
/// or deleted, and the rest -- their agents' work; and (PR 4) their items put
/// off to Someday.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Done,
    Deleted,
    Agents,
    Someday,
    /// What the person gave someone, ended (#1074): Others' Done.
    Others,
    /// **What's left for a tag, ended** (#2080, §4): its `more` names the
    /// tag. No row is in it on its own (`seat_list`).
    Left,
    /// One row named by an info link, independent of the paged lists (#2254).
    Linked,
}

impl List {
    pub fn parse(s: &str) -> Option<List> {
        match s {
            "done" => Some(List::Done),
            "deleted" => Some(List::Deleted),
            "agents" => Some(List::Agents),
            "someday" => Some(List::Someday),
            "others" => Some(List::Others),
            "left" => Some(List::Left),
            "linked" => Some(List::Linked),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            List::Done => "done",
            List::Deleted => "deleted",
            List::Agents => "agents",
            List::Someday => "someday",
            List::Others => "others",
            List::Left => "left",
            List::Linked => "linked",
        }
    }
}

/// **How many rows each paged list has** (#1022 PR 3), so the card knows
/// whether to offer "Show 20 more".
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Counts {
    pub done: usize,
    pub deleted: usize,
    pub agents: usize,
    /// The person's items put off to Someday (#1022 PR 4).
    pub someday: usize,
    /// The person's ended gifts (#1074): Others' Done.
    pub others: usize,
}

/// Which ended list a row of a seat card sits in, for its `person`: their
/// own item, done or deleted; what they gave someone (#1074); or the rest --
/// agents' work. `None` while live (open, claimed or asked).
pub fn ended_list(r: &Row, person: &HumanId) -> Option<List> {
    if matches!(r.state, State::Open | State::Claimed | State::Asked) {
        return None;
    }
    let mine =
        r.kind.is_a_persons() && matches!(&r.addressee, Party::Human { human } if human == person);
    Some(match (mine, r.dropped) {
        (true, true) => List::Deleted,
        (true, false) => List::Done,
        (false, _) if vilago_core::giver(r).as_ref() == Some(person) => List::Others,
        (false, _) => List::Agents,
    })
}

/// **Which paged list a row of a seat card sits in** (#1022 PR 4): an ended
/// list, or Someday for the person's live item put off with no day back.
/// `None` for every other live row, which the facts always carry.
pub fn seat_list(r: &Row, person: &HumanId) -> Option<List> {
    let someday = matches!(r.state, State::Open | State::Claimed)
        && r.kind.is_a_persons()
        && matches!(&r.addressee, Party::Human { human } if human == person)
        && r.later.as_ref().is_some_and(|l| l.until.is_none())
        // **Back once it is overdue** (review I3; LLD Proposed 3: "an item
        // due while put off comes back overdue").
        && !r
            .due
            .as_ref()
            .is_some_and(|d| d.is_overdue(vilago_core::now()));
    if someday {
        return Some(List::Someday);
    }
    // **A gift its giver can still move is carried, not paged** (#1074, the
    // final review's I3; LLD §2): said not for me, or not done, it waits in
    // Others for the giver to hand on or delete.
    let movable =
        matches!(r.state, State::Failed) || (matches!(r.state, State::Declined) && !r.dropped);
    if movable && vilago_core::giver(r).as_ref() == Some(person) {
        return None;
    }
    ended_list(r, person)
}

/// **What a seat card's facts carry** (#1022 PR 3): every live row but
/// Someday's, and of Done, Deleted, Agents, (PR 4) Someday and (#1074)
/// Others the [`SHOWN`] that moved last, in `rows`' order; with how many each
/// list has. Ended
/// lists go by when a row last moved, so one that ended just now leads its
/// list (and a link to it finds it).
///
/// **Each list is a prefix, newest first**, so the oldest row a card shows is
/// where its next page starts. Agents is every chat the person is in: it has
/// no This chat (Yuki, 2026-10-13).
pub fn seat_lists(rows: &[Row], person: &HumanId) -> (Vec<Row>, Counts) {
    let mut counts = Counts::default();
    let mut keep = std::collections::BTreeSet::new();
    let mut by_recent: Vec<&Row> = rows.iter().collect();
    by_recent.sort_by_key(|r| std::cmp::Reverse(r.last_moved));
    for r in by_recent {
        let take = match seat_list(r, person) {
            None => true,
            // **What's left's** (#2080): no row is in it on its own.
            Some(List::Left | List::Linked) => false,
            Some(List::Someday) => {
                counts.someday += 1;
                counts.someday <= SHOWN
            }
            Some(List::Done) => {
                counts.done += 1;
                counts.done <= SHOWN
            }
            Some(List::Deleted) => {
                counts.deleted += 1;
                counts.deleted <= SHOWN
            }
            Some(List::Agents) => {
                counts.agents += 1;
                counts.agents <= SHOWN
            }
            Some(List::Others) => {
                counts.others += 1;
                counts.others <= SHOWN
            }
        };
        if take {
            keep.insert(r.id.clone());
        }
    }
    (
        rows.iter()
            .filter(|r| keep.contains(&r.id))
            .cloned()
            .collect(),
        counts,
    )
}

/// **The next page of a seat card's list** (#1022 PR 3): the [`SHOWN`] rows
/// of `list` that moved before `before` did, most recent first, and whether
/// more remain. Empty when `before` is not in that list.
pub fn seat_page(rows: &[Row], person: &HumanId, list: List, before: &TaskId) -> (Vec<Row>, bool) {
    let of: Vec<&Row> = rows
        .iter()
        .filter(|r| seat_list(r, person) == Some(list))
        .collect();
    let Some(cut) = of.iter().find(|r| &r.id == before).map(|r| r.last_moved) else {
        return (Vec::new(), false);
    };
    let mut older: Vec<&Row> = of.into_iter().filter(|r| r.last_moved < cut).collect();
    older.sort_by_key(|r| std::cmp::Reverse(r.last_moved));
    let more = older.len() > SHOWN;
    (older.into_iter().take(SHOWN).cloned().collect(), more)
}

/// **One page of a seat card's list, for the card that asked** (#1022 PR 3).
pub fn page(list: List, rows: Vec<BoardRow>, more: bool) -> Value {
    json!({"type": "page", "list": list.as_str(), "rows": rows, "more": more})
}

/// **A tag on a card, counted** (#2080, §4): how many of its rows are open
/// (open, claimed, asked or put off, Someday included) and done (ended, not
/// deleted), and how many chats the open ones are in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TagCount {
    pub tag: String,
    pub open: usize,
    pub done: usize,
    pub chats: usize,
}

/// **The most tags a card's facts carry** (#2080, §4, §6).
pub const TAG_COUNTS_MAX: usize = 200;

/// **The tags on `rows`, counted** (#2080, §4): **by the harness, over every
/// row given**, so a seat card's counts take in the ended rows and Someday its
/// facts page. Most open first, then by name, at most [`TAG_COUNTS_MAX`]. One
/// with no open row is here too, for the card's suggestions and What's left's
/// "0 left": **the bar showing only those with `open` above 0 is the card's**
/// (Yuki's condition).
pub fn tag_counts(rows: &[Row]) -> Vec<TagCount> {
    type Count<'a> = (
        usize,
        usize,
        std::collections::BTreeSet<&'a vilago_core::ConvId>,
    );
    let mut by: std::collections::BTreeMap<&str, Count> = Default::default();
    for r in rows {
        let (open, done) = (vilago_core::tag_open(r), vilago_core::tag_done(r));
        for t in r.tags.iter().filter(|_| open || done) {
            let c = by.entry(t).or_default();
            if open {
                c.0 += 1;
                c.2.insert(&r.origin);
            } else {
                c.1 += 1;
            }
        }
    }
    let mut out: Vec<TagCount> = by
        .into_iter()
        .map(|(tag, (open, done, chats))| TagCount {
            tag: tag.to_string(),
            open,
            done,
            chats: chats.len(),
        })
        .collect();
    out.sort_by(|a, b| b.open.cmp(&a.open).then_with(|| a.tag.cmp(&b.tag)));
    out.truncate(TAG_COUNTS_MAX);
    out
}

/// **"What's left for #parents?", asked from a card** (#2080, §4): its tag,
/// in the form. `None` for anything else, or a word that isn't a tag.
pub fn parse_left(payload: &Value) -> Option<String> {
    if payload.get("type").and_then(Value::as_str)? != "left" {
        return None;
    }
    vilago_core::tag_of(payload.get("tag").and_then(Value::as_str)?)
}

/// Every What's left asked in a batch of a card's updates, each once.
pub fn lefts_in(raw: &str) -> Vec<String> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for t in items.iter().filter_map(|i| parse_left(i.get("payload")?)) {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// **What's left, for the seat card that asked** (#2080, §4): its counts,
/// its open rows (at most 100, newest first) and its newest ended ones, with
/// whether there are more, from `vilago_core::whats_left` -- the one function
/// `person_tasks {tag}` reads too.
pub fn left(l: &vilago_core::WhatsLeft, rows: Vec<BoardRow>, ended: Vec<BoardRow>) -> Value {
    json!({
        "type": "left",
        "tag": l.tag,
        "open": l.open,
        "done": l.done,
        "chats": l.chats,
        "rows": rows,
        "ended": ended,
        "more": l.more,
    })
}

/// **What's left's ended rows after `before`** (#2080, §4): the next
/// [`vilago_core::LEFT_ENDED_PAGE`], in `whats_left`'s order, and whether there
/// are more. None after a row that isn't one of them.
pub fn left_page_rows(rows: &[Row], tag: &str, before: &TaskId) -> (Vec<Row>, bool) {
    let Some(all) = vilago_core::whats_left(rows, tag, usize::MAX) else {
        return (Vec::new(), false);
    };
    let Some(at) = all.ended.iter().position(|r| &r.id == before) else {
        return (Vec::new(), false);
    };
    let rest = &all.ended[at + 1..];
    let page = vilago_core::LEFT_ENDED_PAGE;
    (rest.iter().take(page).cloned().collect(), rest.len() > page)
}

/// **One page of What's left's ended rows** (#2080, §4), naming its tag.
pub fn left_page(tag: &str, rows: Vec<BoardRow>, more: bool) -> Value {
    json!({"type": "page", "list": "left", "tag": tag, "rows": rows, "more": more})
}

/// **What an ended row's line doesn't show** (#2221 part F3): the fields a
/// seat card's facts, pages and What's left leave off a closed, failed,
/// declined or cancelled row. The card asks for them (`rowNotes`) when its
/// person opens the row. MEASURED (j2, 19 Dec): on an 80-row board, these
/// on its 42 ended rows were 84 KB of a 130 KB snapshot. The card's
/// `LEAN_KEYS` is the same list.
pub const LEAN_KEYS: [&str; 10] = [
    "ask",
    "lines",
    "linesMore",
    "offers",
    "personNotes",
    "results",
    "resultsMore",
    "links",
    "notes",
    "outcome",
];

/// Whether a row, as the card reads it, has ended.
fn row_ended(row: &Value) -> bool {
    matches!(
        row.get("state").and_then(Value::as_str),
        Some("closed" | "failed" | "declined" | "cancelled")
    )
}

/// A row's [`LEAN_KEYS`], as it has them.
fn details_of(row: &serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
    LEAN_KEYS
        .iter()
        .filter_map(|k| row.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect()
}

/// **Which revision of a row a lean row stands for** (#2221 part F3; j2's
/// MUST 1 on #2239): the stored row's last move, a sequence number that
/// every act on it moves, a note included. **Never how the row is shown**:
/// the facts, a page and an answer each show paths through a view of their
/// own rows, so one row can read differently in each, and a mark of what was
/// shown would never match. The card draws an answer only on a row with the
/// same mark, so one for a row that has moved since is never drawn on it.
pub fn lean_mark(r: &Row) -> String {
    r.last_moved.to_string()
}

/// **An ended row, as lean as its line** (#2221 part F3): its title, how it
/// ended, when and who, and nothing its page alone reads, which the card asks
/// for with `rowNotes` when the row is opened ([`row_notes`]). What stays of
/// the details is what the closed line and the page's band read before the
/// answer comes:
///
/// - its notes (the last one) on an approval, whose line says how it was
///   decided, and on a row whose last note decided it;
/// - its outcome's who, act and when, and its text only when it decided;
/// - `linesMore`, as how many lines it has had in all, which a note added
///   on its page is counted against.
///
/// Every row it leaves lean is marked `lean`, with the [`lean_mark`] of its
/// stored row in `store`; one `store` hasn't is left whole, as is a row with
/// nothing to leave off. Live rows are never touched.
pub fn lean_ended(rows: &mut [Value], store: &[Row]) {
    let by: std::collections::HashMap<&str, &Row> =
        store.iter().map(|r| (r.id.0.as_str(), r)).collect();
    lean_with(rows, &|id| by.get(id).map(|r| lean_mark(r)));
}

/// [`lean_ended`], each row marked by `mark` from its id.
fn lean_with(rows: &mut [Value], mark: &dyn Fn(&str) -> Option<String>) {
    for row in rows.iter_mut().filter(|r| row_ended(r)) {
        let Some(mark) = row.get("id").and_then(Value::as_str).and_then(mark) else {
            continue;
        };
        let Some(obj) = row.as_object_mut() else {
            continue;
        };
        let details = details_of(obj);
        let mut kept = serde_json::Map::new();
        if let Some(notes) = details.get("notes") {
            let decided = notes
                .as_array()
                .and_then(|n| n.last())
                .and_then(|n| n.get("act"))
                .and_then(Value::as_str)
                == Some("decided");
            if obj.contains_key("approval") || decided {
                kept.insert("notes".into(), notes.clone());
            }
        }
        if let Some(o) = details.get("outcome").and_then(Value::as_object) {
            let mut o = o.clone();
            if o.get("act").and_then(Value::as_str) != Some("decided") {
                o.remove("text");
            }
            kept.insert("outcome".into(), Value::Object(o));
        }
        let lines = details
            .get("lines")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
            + details
                .get("linesMore")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
        if lines > 0 {
            kept.insert("linesMore".into(), json!(lines));
        }
        if kept == details {
            continue;
        }
        for k in LEAN_KEYS {
            obj.remove(k);
        }
        obj.extend(kept);
        obj.insert("lean".into(), json!(mark));
    }
}

/// [`lean_ended`] on the rows a payload carries: a facts push's, a page's,
/// and What's left's open and ended ones, each stored in `store`.
pub fn lean_payload(payload: &mut Value, store: &[Row]) {
    for key in ["rows", "ended"] {
        if let Some(rows) = payload.get_mut(key).and_then(Value::as_array_mut) {
            lean_ended(rows, store);
        }
    }
}

/// [`lean_payload`], each row marked by `mark`.
#[cfg(test)]
fn lean_payload_with(payload: &mut Value, mark: &dyn Fn(&str) -> Option<String>) {
    for key in ["rows", "ended"] {
        if let Some(rows) = payload.get_mut(key).and_then(Value::as_array_mut) {
            lean_with(rows, mark);
        }
    }
}

/// **An ended row's details, for the seat card that opened it** (#2221 part
/// F3): what [`lean_ended`] leaves off `row`, as the harness shows it now,
/// with the mark of `stored`, the row it shows, which its lean rows carry.
/// `None` for a row that hasn't ended, which every push carries whole, and
/// for one that isn't `stored`.
pub fn row_notes(row: &Value, stored: &Row) -> Option<Value> {
    if row.get("id").and_then(Value::as_str) != Some(stored.id.0.as_str()) {
        return None;
    }
    row_notes_with(row, lean_mark(stored))
}

/// [`row_notes`], marked `mark`.
fn row_notes_with(row: &Value, mark: String) -> Option<Value> {
    if !row_ended(row) {
        return None;
    }
    let obj = row.as_object()?;
    Some(json!({
        "type": "rowNotes",
        "id": obj.get("id")?,
        "lean": mark,
        "row": details_of(obj),
    }))
}

/// **"This row's notes", asked from a card** (#2221 part F3): its id. `None`
/// for anything else, for the harness's own answer, which has `row`, and for
/// an id that isn't a task's.
pub fn parse_row_notes(payload: &Value) -> Option<TaskId> {
    if payload.get("type").and_then(Value::as_str)? != "rowNotes" || payload.get("row").is_some() {
        return None;
    }
    let id = payload.get("id").and_then(Value::as_str)?;
    let digits = id.strip_prefix('t')?;
    if id.len() > 20 || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(TaskId(id.to_string()))
}

/// Every row's notes asked in a batch of a card's updates, each once.
pub fn row_notes_in(raw: &str) -> Vec<TaskId> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    let mut out: Vec<TaskId> = Vec::new();
    for id in items
        .iter()
        .filter_map(|i| parse_row_notes(i.get("payload")?))
    {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// **One line for the room, saying what just moved on the board.**
///
/// Sent as the `info` on a status update, which is why it is one line and why
/// there is only ever one of it. dc-core turns an update carrying `info` into a
/// chat info message -- the small centred kind, not a message from anybody --
/// and if the previous message in the chat is already one of ours on this card,
/// it REPLACES it rather than adding another (`get_overwritable_info_msg_id`,
/// read in dc-core at 322dd11). So a run of board activity with nobody talking
/// collapses to a single line that keeps updating, and the moment somebody
/// speaks the next one starts afresh. That is the behaviour to write for: say
/// what is true now, not what changed since last time.
///
/// This is the free rung doing the job a message would have cost the read rung
/// for (ADR 0002 §2). "j1 took #t4" as a chat message from j1 is the chatter the
/// board exists to replace; as an info line it costs a glance.
///
/// `None` when nothing in the batch is worth a line.
///
/// `own` is the room's one agent when the room is a one-to-one with it
/// (#1068; Yuki, 2026-10-15): its own acts there keep the verb and drop its
/// name, "Finished: …", since there is no other agent to tell it from.
/// Anyone else's act is named as anywhere.
pub fn moved(
    batch: &[Transition],
    rows: &[Row],
    humans: &Humans,
    own: Option<&Party>,
) -> Vec<Move> {
    // The LAST act per task, not every act: an agent that creates a row for
    // itself and claims it in the same breath did one thing, and the room does
    // not need the bookkeeping.
    //
    // **Except that a claim never displaces what it is bookkeeping for.** It is
    // the one act with no outcome in it -- `TaskAct::wakes` already rules that
    // it concerns nobody -- so letting it win made "j2 raised #t1", which is
    // news, render as "j2 took #t1", which is not. An outcome (closed, failed,
    // declined) still wins over the create, because what came of a row is the
    // thing worth the glance.
    //
    // **Nor does a note** (#1071), or a comment from an older build: it
    // says nothing in the room, and a note just after a close would hide
    // that it finished.
    let mut last: Vec<&Transition> = Vec::new();
    for t in batch {
        match last.iter().position(|p| p.id == t.id) {
            Some(i)
                if !matches!(
                    t.act,
                    TaskAct::Claimed
                        | TaskAct::Noted { .. }
                        | TaskAct::Commented { .. }
                        | TaskAct::Replied { .. }
                ) =>
            {
                last[i] = t
            }
            Some(_) => {}
            None => last.push(t),
        }
    }
    last.iter()
        .filter_map(|t| {
            // **A person's own task, added on their card, is not said in the
            // chat** (#1022 PR 3): they did it there, and no agent is party
            // to it. Their agent reads it among the room lines (`one_move`).
            if let TaskAct::Created {
                to: to @ Party::Human { .. },
                ..
            } = &t.act
            {
                if t.by.as_ref() == Some(to) {
                    return None;
                }
            }
            let who = t.by.as_ref().map(|p| display(p, humans));
            let unnamed = own.is_some_and(|o| t.by.as_ref() == Some(o));
            let row = rows
                .iter()
                .find(|r| r.id == t.id)
                .map(|r| RowWords::of_in(r, rows));
            // **Whether its actor is the row's own party** (#1089), by party:
            // two people may share a name. Whom a new row was made for; else
            // whose the row is.
            let same = t.by.as_ref().map(|by| match &t.act {
                TaskAct::Created { to, .. } => to == by,
                _ => rows
                    .iter()
                    .find(|r| r.id == t.id)
                    .is_some_and(|r| &r.addressee == by),
            });
            phrase(
                who.as_deref(),
                unnamed,
                same,
                &t.id,
                &t.act,
                row.as_ref(),
                humans,
            )
            .map(|line| Move {
                line,
                anchor: row_anchor(&t.id),
            })
        })
        .collect()
}

/// **Where a row's info line takes whoever taps it** ([`Move::anchor`]): the
/// card's `index.html#row-<id>`. Public so the harness can tell which rows a
/// board just posted a line for (#1495), by the same string it posted.
pub fn row_anchor(id: &TaskId) -> String {
    format!("index.html#row-{}", id.0)
}

/// One row's move, as the room should be told about it.
///
/// **One message per move, and the `anchor` is why that is possible.** dc-core
/// OVERWRITES consecutive info messages from the same app -- it looks at the
/// last message in the chat and, if it is a `WebxdcInfoMessage` from the same
/// sender about the same instance, replaces its text rather than adding one.
/// So three separate updates in a burst used to leave one line visible, which
/// is why this returned a single string with the moves joined by ` · `, and
/// why four or more collapsed to "4 tasks moved" -- a line that says nothing
/// at all, and the one that ate the news when six rows were raised at once.
///
/// An update carrying an `href` is exempt from that overwrite. And an `href`
/// is the RIGHT thing here rather than a way around the rule (owner,
/// 2026-09-18): each message is about one row's state change, so tapping it
/// should take the reader to that row. The card has handled `#row-<id>` since
/// n-way #899 -- it scrolls the row into view and outlines it -- and nothing
/// had ever set the field.
#[derive(Debug, Clone, PartialEq)]
pub struct Move {
    /// What it reads as: "➡️ scout asked j1: build the market".
    pub line: String,
    /// `index.html#row-<id>`, which the card resolves to the row itself.
    ///
    /// **It names the FILE, not just the fragment.** A bare `#row-<id>` is a
    /// relative URL, and Delta Chat resolves it against the app's root before
    /// asking dc-core for it -- which asks for `/`. dc-core strips the leading
    /// slash and looks the rest up in the archive, so `/` becomes a lookup for
    /// the empty string and the app opens on `Request Error: "/" not found`.
    /// MEASURED 2026-09-18, the first time anybody tapped one.
    pub anchor: String,
}

/// What one act reads as, for an agent in its turn: the line a person reads,
/// followed by the row's id, because an agent acts on a row by its id.
///
/// **Public because both readers must get the same sentence.** A turn used to
/// be shown no board events at all; when they were added, the alternative was a
/// second phrasing in the harness, and every rule this repo has written twice
/// has drifted. "raised" versus "took" is exactly the distinction that took a
/// person watching a live board to notice was wrong.
///
/// `row` is the row's [`RowWords`] when the caller has them; without them,
/// only a `Created` act can say what the row is, and a claim on one's own row
/// cannot be told from a pickup.
///
/// `same` is whether the actor is the row's own party, when the caller knows
/// the parties (#1089); without it, the names are compared.
///
/// `None` for acts the room does not need told.
pub fn one_move(
    who: Option<&str>,
    same: Option<bool>,
    id: &TaskId,
    act: &TaskAct,
    row: Option<&RowWords>,
    humans: &Humans,
) -> Option<String> {
    phrase(who, false, same, id, act, row, humans).map(|line| format!("{line} (#{})", id.0))
}

/// **The kinds of info line, and the mark each leads with** (#1916; Yuki,
/// 2026-11-22): one table, which [`phrase`] reads for every line, so a kind
/// looks the same wherever it is said. **Every kind has one fixed mark**:
/// a started line, a task's own or a pickup of another's, is ▶️ (#2303; the
/// owner, 21 Dec 2026, after #1916 gave it the task's own tool), and nothing
/// wears the hourglass. The tools ([`TOOLS`], [`tool_for`]) are the card's
/// row marks only, and no info line wears one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InfoLine {
    /// A person's own task, added on their card.
    Added,
    /// An agent's own task that waits for another first (#1343).
    AddedAfter,
    /// Started: one's own straight away, or a pickup of one another gave.
    Started,
    /// Asked of an agent.
    Asked,
    /// One person gives another a task.
    Gave,
    /// Handed to someone.
    Handed,
    /// Given back to whoever gave it.
    GaveBack,
    /// Waiting for a person's reply.
    Waiting,
    /// Somebody else reopened it.
    Reopened,
    /// Its person restored it.
    Restored,
    Finished,
    Failed,
    /// Handed back: "not for me".
    HandedBack,
    Deleted,
    /// Its agent stopped it for its person.
    Stopped,
    /// A request taken back.
    Withdrawn,
    /// A request waiting for its person's OK.
    NeedsOk,
    Allowed,
    NotAllowed,
    Decided,
    Answered,
    /// An offer's yes: given to someone.
    Offered,
}

impl InfoLine {
    /// This kind's mark: the table.
    pub(crate) fn mark(self) -> &'static str {
        match self {
            InfoLine::Added => "➕",
            InfoLine::AddedAfter => "🔗",
            InfoLine::Started => "▶️",
            InfoLine::Asked | InfoLine::Gave | InfoLine::Handed => "➡️",
            InfoLine::GaveBack | InfoLine::HandedBack => "↩️",
            InfoLine::Waiting => "❓",
            InfoLine::Reopened | InfoLine::Restored => "🔄",
            InfoLine::Finished | InfoLine::Decided => "✅",
            InfoLine::Failed => "❌",
            InfoLine::Deleted => "🗑️",
            InfoLine::Stopped => "⏹️",
            InfoLine::Withdrawn => "🚫",
            InfoLine::NeedsOk => "✋",
            InfoLine::Allowed => "👍",
            InfoLine::NotAllowed => "🙅",
            InfoLine::Answered => "💬",
            InfoLine::Offered => "🤝",
        }
    }
}

/// What one act reads as, in plain words (#533, #963): **marker, who, what
/// happened, title** -- "➡️ j2 asked Yuki: pick an image provider". The id is
/// not in it: people see no numbers (#1070 PR 2b), and the line's `href`
/// opens the row. `None` for acts the room does not need told. **Each line's
/// marker is its kind's, from [`InfoLine`]'s table** (#1916).
///
/// `same` is whether the actor is the row's own party -- whom a new row was
/// made for, else whose it is -- when the caller knows the parties (#1089);
/// without it, the names are compared.
///
/// `unnamed` leaves `who` out of the line and keeps its verb, "Finished:
/// …", for an agent in its own one-to-one (#1068); `who` is still what the
/// names are compared by.
fn phrase(
    who: Option<&str>,
    unnamed: bool,
    same: Option<bool>,
    // Kept for its callers: no line reads the id since a started line stopped
    // wearing the row's tool (#2303).
    _id: &TaskId,
    act: &TaskAct,
    row: Option<&RowWords>,
    humans: &Humans,
) -> Option<String> {
    // **What the row is called**: its title, or its pointer for a row made
    // before titles existed. A `Created` act carries both; any other act takes
    // them from the row, and say "a task" when it has none -- never its
    // number (#1070 PR 2b).
    let what = match (act, row) {
        (TaskAct::Created { title, pointer, .. }, _) => {
            title.clone().unwrap_or_else(|| pointer.0.clone())
        }
        (_, Some(r)) => r.headline.clone(),
        (_, None) => "a task".to_string(),
    };
    // **The marker leads** (#932, LLD §7), by the kind of line (#1916): one
    // table, [`InfoLine`]. A started line is ▶️ (#2303), whichever row it is.
    let mark = |kind: InfoLine| kind.mark();
    // **No "somebody"** (LLD §8.1): a line with no actor drops the who, and
    // says what happened as a state.
    let said = |mark: &str, did: &str, bare: &str| match who {
        Some(_) if unnamed => format!("{mark} {}: {what}", verb_alone(did)),
        Some(w) => format!("{mark} {w} {did}: {what}"),
        None => format!("{mark} {bare}: {what}"),
    };
    let whose = |p: &Party| format!("{}'s", display(p, humans));
    Some(match act {
        // **A request to approve** (#840, LLD §2): it waits for its person's
        // OK, in the words of a request rather than of work handed over.
        TaskAct::Created {
            to,
            approval: Some(_),
            ..
        } => said(
            mark(InfoLine::NeedsOk),
            &format!("needs {} OK", whose(to)),
            &format!("Needs {} OK", whose(to)),
        ),
        // **Asked of another person's agent** (#689): waiting for its person.
        TaskAct::Created {
            to, asked: true, ..
        } => {
            let person = match to {
                Party::Agent { instance } => person_name(&instance.human, humans),
                Party::Human { human } => person_name(human, humans),
            };
            let to = display(to, humans);
            format!(
                "{} · waiting for {person}'s OK",
                said(
                    mark(InfoLine::NeedsOk),
                    &format!("asked {to}"),
                    &format!("Asked of {to}")
                )
            )
        }
        // **A NEW row reads differently from one being picked up.** MEASURED --
        // a person watching the live board said "I only see tasks being picked
        // up, not created", when the board was announcing every creation as
        // "took". So a creation says who asked whom ("asked Yuki:", or "took
        // on:" for one's own), and a pickup says "is on it".
        TaskAct::Created { to: whom, .. } => {
            let to = display(whom, humans);
            let own = same.unwrap_or(who == Some(to.as_str()));
            let added = Stands::Added;
            if own && matches!(whom, Party::Human { .. }) {
                // **A person's own task, added on their card** (#1022 PR 3).
                said(mark(InfoLine::Added), &added.did(""), &added.did_alone(""))
            } else if own && !act.after().is_empty() {
                // **An agent's own task that waits first was added** (#1343),
                // after what it waits for; its pickup is said as started.
                // **What, by title, only from this chat** (deploy's review of
                // #1346, H1); from anywhere else, "another task".
                let first = match row.and_then(|r| r.after.as_deref()) {
                    Some(a) => format!(" · after \"{a}\""),
                    None => " · after another task".to_string(),
                };
                format!(
                    "{}{first}",
                    said(
                        mark(InfoLine::AddedAfter),
                        &added.did(""),
                        &added.did_alone("")
                    )
                )
            } else if own {
                // **And one that runs straight away was started** (#1343).
                said(
                    mark(InfoLine::Started),
                    &Stands::Started.did(""),
                    &Stands::Started.did_alone(""),
                )
            } else if matches!(whom, Party::Human { .. })
                && who.is_some_and(|w| humans.humans.iter().any(|h| h.display == w))
            {
                // **A task one person gives another** (#1022 PR 6).
                said(
                    mark(InfoLine::Gave),
                    &format!("gave {to}"),
                    &format!("For {to}"),
                )
            } else {
                said(
                    mark(InfoLine::Asked),
                    &Stands::Asked.did(&to),
                    &Stands::Asked.did_alone(&to),
                )
            }
        }
        // **One line for self-taken work** (LLD §8.2): the create line said
        // it started, in whatever batch the claim arrives -- unless it said
        // it was added, to wait first (#1343).
        TaskAct::Claimed if row.is_some_and(|r| r.own && !r.waited) => return None,
        // **A restart's mark, with no actor** (#1530, B5): its row was
        // started already, and boot says what it picked up in the record.
        TaskAct::Claimed if who.is_none() => return None,
        // **A pickup is a start, and wears ▶️** (#1916, #2303): never the
        // hourglass.
        TaskAct::Claimed => said(
            mark(InfoLine::Started),
            &Stands::Started.did(""),
            &Stands::Started.did_alone(""),
        ),
        // **For** (#1070 PR 2b, LLD §2): "Sam handed it to Mia", and back to
        // whoever gave it "Mia gave it back to Yuki" -- or "Yuki has it back",
        // the giver taking it themselves.
        TaskAct::Reassigned { to, .. } => {
            let to = display(to, humans);
            let (back, handed) = (mark(InfoLine::GaveBack), mark(InfoLine::Handed));
            match (who, row.is_some_and(|r| r.back)) {
                (Some(_), true) if unnamed => format!("{back} Gave it back to {to}: {what}"),
                (Some(_), false) if unnamed => format!("{handed} Handed it to {to}: {what}"),
                (Some(w), true) if row.is_some_and(|r| r.taken_back) => {
                    format!("{back} {w} has it back: {what}")
                }
                (Some(w), true) => format!("{back} {w} gave it back to {to}: {what}"),
                (Some(w), false) => format!("{handed} {w} handed it to {to}: {what}"),
                (None, true) => format!("{back} Given back to {to}: {what}"),
                (None, false) => format!("{handed} Handed to {to}: {what}"),
            }
        }
        // **A request decided** (#840, LLD §8.1): which way, from the close
        // note the harness wrote. Any other decided close is a decision.
        TaskAct::Closed {
            decided: true,
            note,
            ..
        } if row.is_some_and(|r| r.approval) => match note.as_deref() {
            Some(ALLOWED) => said(mark(InfoLine::Allowed), "allowed", "Allowed"),
            Some(NOT_ALLOWED) => said(mark(InfoLine::NotAllowed), "didn't allow", "Not allowed"),
            _ => said(mark(InfoLine::Decided), "decided", "Decided"),
        },
        // The card's "Decided…" (#534), **with what was decided** (#1021):
        // the room's notice is the person's answer, one line of it.
        TaskAct::Closed {
            decided: true,
            note,
            ..
        } => {
            let (kind, did, bare) = if row.is_some_and(|r| r.question) {
                (InfoLine::Answered, "answered", "Answered")
            } else {
                (InfoLine::Decided, "decided", "Decided")
            };
            let mark = mark(kind);
            // **A person's item is decided by its person** (review I2):
            // `authorize` lets only them, or one of their agents recording
            // what they said, decide it -- so it is theirs either way.
            let theirs = row
                .and_then(|r| r.addressee.as_ref())
                .map(|a| display(a, humans));
            let unnamed = unnamed && theirs.is_none();
            let who = theirs.as_deref().or(who);
            match note.as_deref().map(|n| vilago_core::text::one_line(n, 80)) {
                Some(answer) if !answer.is_empty() => match who {
                    Some(_) if unnamed => format!("{mark} {}: {answer} · {what}", verb_alone(did)),
                    Some(w) => format!("{mark} {w} {did}: {answer} · {what}"),
                    None => format!("{mark} {bare}: {answer} · {what}"),
                },
                _ => match who {
                    Some(_) if unnamed => format!("{mark} {}: {what}", verb_alone(did)),
                    Some(w) => format!("{mark} {w} {did}: {what}"),
                    None => format!("{mark} {bare}: {what}"),
                },
            }
        }
        TaskAct::Closed { .. } => said(
            mark(InfoLine::Finished),
            &Stands::Done.did(""),
            &Stands::Done.did_alone(""),
        ),
        // Two different things, and the board's whole point is that they are
        // not interchangeable: failed is the right person and a world that
        // resisted, declined is the wrong person.
        TaskAct::Failed { .. } => said(
            mark(InfoLine::Failed),
            &Stands::Failed.did(""),
            &Stands::Failed.did_alone(""),
        ),
        TaskAct::Declined { dropped: true, .. } => {
            said(mark(InfoLine::Deleted), "deleted", "Deleted")
        }
        // **Handed back** (#1070 PR 2b), a person's as an agent's: no card
        // says "not for me" any more, and one an older card sends reads so.
        TaskAct::Declined { .. } => said(
            mark(InfoLine::HandedBack),
            &Stands::HandedBack.did(""),
            &Stands::HandedBack.did_alone(""),
        ),
        // **A request is withdrawn; a task is deleted** (#1070 PR 2b): the
        // agent that asked for a person's OK takes its request back, and
        // anything else cancelled reads as the card's own Delete.
        TaskAct::Cancelled { .. } if row.is_some_and(|r| r.approval) => {
            said(mark(InfoLine::Withdrawn), "withdrew", "Withdrawn")
        }
        // **Its agent stopped it for its person** (#1296, step 5): their
        // message replaced the work.
        TaskAct::Cancelled {
            stopped_for: Some(them),
            ..
        } => {
            let them = display(
                &Party::Human {
                    human: them.clone(),
                },
                humans,
            );
            said(
                mark(InfoLine::Stopped),
                &format!("stopped it for {them}"),
                &format!("Stopped for {them}"),
            )
        }
        TaskAct::Cancelled { .. } => said(mark(InfoLine::Deleted), "deleted", "Deleted"),
        // **A person restores their own deleted item** (#1022).
        TaskAct::Reopened { .. }
            if row.and_then(|r| r.addressee.as_ref()).is_some_and(|a| {
                same.unwrap_or_else(|| who == Some(display(a, humans).as_str()))
            }) =>
        {
            said(mark(InfoLine::Restored), "restored", "Restored")
        }
        TaskAct::Reopened { .. } => said(mark(InfoLine::Reopened), "reopened", "Reopened"),
        TaskAct::Allowed { .. } => said(mark(InfoLine::Allowed), "said yes", "Allowed"),
        // **A person's own date, Later and Now say nothing** (#1022 PR 4):
        // done on their own card, and nothing rings.
        TaskAct::Edited { .. } | TaskAct::PutOff { .. } | TaskAct::BroughtBack => return None,
        // **An offer** (#1022 PR 7) is the person's card's, under the item,
        // and so is No thanks; a yes is the item handed on.
        TaskAct::Offered { .. } | TaskAct::OfferAnswered { yes: false, .. } => return None,
        TaskAct::OfferAnswered { of, yes: true } => said(
            mark(InfoLine::Offered),
            &format!("gave it to {}", display(of, humans)),
            &format!("Given to {}", display(of, humans)),
        ),
        // **A note is quiet** (#1071; ruling 3): read in the task's notes,
        // never said in the chat -- and so is a comment, a note written
        // before notes (#1070 PR 2b).
        TaskAct::Commented { .. } | TaskAct::Noted { .. } => return None,
        // **Waiting for a person's reply** (#1337): whom, by name; what it
        // needs is on the card, and in their own one-to-one it is asked.
        TaskAct::Waiting { on, .. } => {
            let them = person_name(on, humans);
            said(
                mark(InfoLine::Waiting),
                &Stands::Waiting.did(&them),
                &Stands::Waiting.did_alone(&them),
            )
        }
        // **Its reply is quiet** (#1337): the work it hands back says the
        // rest.
        TaskAct::Replied { .. } => return None,
        // **A mark and a pause are quiet** (#1649): the card shows the mark,
        // and a stat's own line says what it paused. **So is a hold** (#2256
        // PR 6): the person who paused the agent knows.
        TaskAct::Marked { .. } | TaskAct::Paused { .. } | TaskAct::Held { .. } => return None,
        // **A tag is quiet** (#2080): it's on the card, as a note is in the
        // task's notes, and never said in the chat.
        TaskAct::Tagged { .. } | TaskAct::Untagged { .. } => return None,
    })
}

/// **A verb with no name before it** (#1068): "started" reads "Started",
/// and "is waiting for Yuki" reads "Waiting for Yuki".
fn verb_alone(did: &str) -> String {
    let did = did.strip_prefix("is ").unwrap_or(did);
    let mut c = did.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// A tap, as it arrives from the card.
#[derive(Debug, Clone, PartialEq)]
pub struct Act {
    /// Which assignment the person saw, required for Move.
    pub assignment: Option<u64>,
    pub id: TaskId,
    pub action: String,
    pub note: Option<String>,
    /// The addressee token for a reassign.
    pub to: Option<String>,
    /// **Who the tapping client SAYS they are.** A claim, not a resolved fact.
    ///
    /// MEASURED in dc-core (`2.60.0-dev`): a status update carries no sender.
    /// `get_webxdc_status_updates` returns only the item, its serial and the
    /// batch high -- and `msgs_status_updates` has columns
    /// `(id, msg_id, update_item, uid)` and nothing else, so `from_id` is used
    /// for a membership check at receive time and then DISCARDED. The sender is
    /// not recoverable, even by reading the database behind dc-core's back.
    ///
    /// So the only actor signal is `window.webxdc.selfAddr`, stamped into the
    /// payload by the app. dc-core does guarantee the sender is a member of the
    /// chat (`receive_status_update` refuses otherwise), which bounds forgery to
    /// people already in the room -- but among them it is unverified, and a
    /// modified client could claim another member's address.
    ///
    /// Named `claimed_by` so no caller can mistake it for something resolved.
    pub claimed_by: Option<String>,
    /// **A `when` tap's date** (#1022 PR 4), or `None` on any other act --
    /// and on a `when` that changes its repeat alone.
    pub when: Option<When>,
    /// **A `when` tap's repeat** (#1022 PR 5): `None` leaves it as it is.
    pub repeat: Option<vilago_core::Change<vilago_core::Repeat>>,
    /// **A `notes` tap's notes** (#1022 PR 5), trimmed; empty clears them.
    pub notes: Option<vilago_core::Change<String>>,
    /// **The zone the device reported** with a `later` tap (#1022 PR 5, PR
    /// 4's M1), for a person with none stored; at most 64 long.
    pub zone: Option<String>,
    /// **An offer's answer** (#1022 PR 7): yes or no thanks, to the agent in
    /// `to`.
    pub yes: Option<bool>,
    /// **A `title` tap's new title** (#1076), trimmed: at most 120 read; the
    /// harness says the real limit (`vilago_core::retitle`).
    pub title: Option<String>,
    /// **A `tag` or `untag` tap's tag** (#2080, §4), trimmed, as typed: the
    /// harness says when it isn't one.
    pub tag: Option<String>,
}

/// **The date a `when` tap carries** (#1022 PR 4): a day, maybe a time, and
/// the zone the card's device reports, or no date. The strings are carried
/// as they came: the harness checks them (`DueDate::new`) and picks the zone.
#[derive(Debug, Clone, PartialEq)]
pub enum When {
    Set {
        day: String,
        at: Option<String>,
        zone: Option<String>,
    },
    Clear,
}

/// **A tap's row id, as the store writes one** (#1529, S14): `t` and its
/// digits, at most 64 long, or no tap. It reaches the log and the refusal
/// every member's card is sent, so an id with a line break in it could
/// forge a line in either -- n-way's #1020 again.
fn row_id(payload: &Value) -> Option<&str> {
    let id = payload.get("id").and_then(Value::as_str)?.trim();
    let digits = id.strip_prefix('t')?;
    (!digits.is_empty() && id.len() <= 64 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(id)
}

/// Reads a status-update payload, if it is an act.
///
/// **Everything here is attacker-shaped**: it is written by a webview on
/// somebody else's device, so nothing is trusted but the shape. The action is
/// checked against a closed set rather than carried onward as a string somebody
/// else chose — n-way's #1020 is the lesson, where a row field interpolated
/// into a log line let an author forge a second log entry, timestamp and all.
///
/// The actor comes back as [`Act::claimed_by`], and the name is the point: see
/// that field for why dc-core leaves no way to resolve it.
pub fn parse_act(payload: &Value) -> Option<Act> {
    if payload.get("type").and_then(Value::as_str)? != "act" {
        return None;
    }
    let id = row_id(payload)?;
    let action = payload.get("action").and_then(Value::as_str)?.trim();
    if action.is_empty() {
        return None;
    }
    // A closed set. An unknown action is refused here rather than carried
    // further as a string somebody else chose.
    // **And a note** (#1071), which the harness takes from its writer's own
    // chat only.
    const KNOWN: [&str; 25] = [
        "claim",
        "close",
        "decide",
        "decline",
        "fail",
        "cancel",
        "reopen",
        "reassign",
        "move",
        "delete",
        "restore",
        "when",
        "later",
        "now",
        "notes",
        "hand",
        "offer",
        "comment",
        "note",
        // **And a new title, from the page** (#1076).
        "title",
        // **And a mark, from the page's ⋯** (#1649).
        "urgent",
        "stat",
        "not_urgent",
        // **And a tag, added or taken off** (#2080, §4).
        "tag",
        "untag",
    ];
    if !KNOWN.contains(&action) {
        return None;
    }
    // **A `when` carries its date, or `null` for none** (#1022 PR 4); one
    // with no `due` at all, or a `due` of any other shape, is no tap.
    // **Each string short** (deploy's review of #1041), so a refusal that
    // names one stays a line: a day is 10 long, a time 5, and a zone no IANA
    // name passes 64. A zone longer is let go; the rest refuse the tap.
    let text = |v: &Value, k: &str, max: usize| {
        v.get(k)
            .and_then(Value::as_str)
            .map(|s| (s.chars().count() <= max).then(|| s.to_string()))
    };
    // **And its repeat** (#1022 PR 5): absent leaves it, `null` clears it,
    // and one that doesn't read refuses the tap. A `when` names a date or a
    // repeat, or both.
    let repeat = if action == "when" {
        match payload.get("repeat") {
            None => None,
            Some(Value::Null) => Some(vilago_core::Change::Clear),
            Some(v) => Some(vilago_core::Change::Set {
                to: serde_json::from_value::<vilago_core::Repeat>(v.clone()).ok()?,
            }),
        }
    } else {
        None
    };
    if action == "when" && payload.get("due").is_none() && repeat.is_none() {
        return None;
    }
    // **A `notes` tap** (#1022 PR 5): a string, trimmed, empty or `null`
    // clearing them; none, or anything else, is no tap.
    let notes = if action == "notes" {
        Some(match payload.get("notes")? {
            Value::Null => vilago_core::Change::Clear,
            Value::String(n) if n.trim().is_empty() => vilago_core::Change::Clear,
            Value::String(n) => vilago_core::Change::Set {
                to: n.trim().to_string(),
            },
            _ => return None,
        })
    } else {
        None
    };
    let when = if action == "when" && payload.get("due").is_some() {
        Some(match payload.get("due")? {
            Value::Null => When::Clear,
            due @ Value::Object(_) => When::Set {
                day: text(due, "day", 10)??,
                at: match text(due, "at", 5) {
                    Some(None) => return None,
                    at => at.flatten(),
                },
                zone: text(payload, "zone", 64).flatten(),
            },
            _ => return None,
        })
    } else {
        None
    };
    // **A `title` tap names its title** (#1076); none, or one too long to
    // read -- past twice a title's limit, as 120 was at 60 -- is no tap. One
    // past the limit is read, so the harness says it.
    let title = if action == "title" {
        let t = payload.get("title").and_then(Value::as_str)?.trim();
        if t.chars().count() > 2 * vilago_core::TITLE_MAX {
            return None;
        }
        Some(t.to_string())
    } else {
        None
    };
    // **A `tag` or `untag` names its tag** (#2080, §4); none, or one too
    // long to be one, is no tap. One not in the form is read, so the harness
    // says why.
    let tag = if matches!(action, "tag" | "untag") {
        let t = payload.get("tag").and_then(Value::as_str)?.trim();
        if t.is_empty() || t.chars().count() > 2 * vilago_core::TAG_MAX {
            return None;
        }
        Some(t.to_string())
    } else {
        None
    };
    let assignment = if action == "move" {
        if payload.get("to")?.as_str()?.trim().is_empty() {
            return None;
        }
        Some(payload.get("assignment")?.as_u64()?)
    } else {
        None
    };
    Some(Act {
        assignment,
        id: TaskId(id.to_string()),
        action: action.to_string(),
        title,
        tag,
        note: payload
            .get("note")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        to: payload
            .get("to")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        claimed_by: payload
            .get("self")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        when,
        repeat,
        notes,
        zone: (action == "later")
            .then(|| text(payload, "zone", 64).flatten())
            .flatten(),
        yes: payload.get("yes").and_then(Value::as_bool),
    })
}

/// Reads dc-core's status-update response into the acts it contains, with each
/// act's serial.
///
/// **dc-core already brackets its output** — `get_webxdc_status_updates` ends
/// `Ok(format!("[{json}]"))`. The first cut of the caller wrapped it a second
/// time, producing `[[...]]`, where every element is an array and every
/// `payload` lookup misses. That fails SILENTLY: the taps parse to nothing, the
/// cursor still advances, and the board looks like buttons that do nothing.
/// Read from the source rather than assumed, and pinned here so the shape is
/// checked without a dc-core instance.
///
/// Items that are not acts are skipped: our own facts pushes come back through
/// this same log, because dc-core delivers an account its own updates.
pub fn acts_in(raw: &str) -> Vec<(u32, Act)> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| {
            let serial = item.get("serial").and_then(Value::as_u64).unwrap_or(0) as u32;
            let act = parse_act(item.get("payload")?)?;
            Some((serial, act))
        })
        .collect()
}

/// **A tap to open a result** (#1022 PR 8): `{type: "open", id, file}`,
/// `file` the result's index among the row's results. A claim like every
/// tap: the harness opens it only for a person in the card's chat, for a row
/// on the card, and for one of its results that opens for this card's viewer.
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    pub id: TaskId,
    pub file: usize,
    /// Who the tapping client says they are; see [`Act::claimed_by`].
    pub claimed_by: Option<String>,
}

/// Reads a status-update payload, if it is an open.
pub fn parse_open(payload: &Value) -> Option<Open> {
    if payload.get("type").and_then(Value::as_str)? != "open" {
        return None;
    }
    // **A row id, as an act's is** (#1529, S14).
    let id = row_id(payload)?;
    let file = usize::try_from(payload.get("file").and_then(Value::as_u64)?).ok()?;
    Some(Open {
        id: TaskId(id.to_string()),
        file,
        claimed_by: payload
            .get("self")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    })
}

/// Every open in a status-update response, with its serial.
pub fn opens_in(raw: &str) -> Vec<(u32, Open)> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| {
            let serial = item.get("serial").and_then(Value::as_u64).unwrap_or(0) as u32;
            Some((serial, parse_open(item.get("payload")?)?))
        })
        .collect()
}

/// **A tap that gives or takes back a standing yes** (#689), from a seat
/// card's tab or from a row on it.
#[derive(Debug, Clone, PartialEq)]
pub struct StandingTap {
    /// The person whose requests it is about.
    pub for_whom: HumanId,
    /// **Which of the tapper's agents it is for** (#802): sent from an agent's
    /// page on the Agents tab, which can be any of the person's agents.
    /// `None` from a row or a card before v0.11, which means the seat's agent.
    pub agent: Option<String>,
    /// Give it (`true`) or take it back.
    pub allow: bool,
    /// Who the tapping client says it is: a claim, as [`Act::claimed_by`].
    pub claimed_by: Option<String>,
}

/// Reads a status-update payload, if it is a standing-yes tap. Attacker-shaped
/// as [`parse_act`]'s: the person named is only ever looked up, never
/// carried as text, and `allow` must be a JSON boolean.
pub fn parse_standing(payload: &Value) -> Option<StandingTap> {
    if payload.get("type").and_then(Value::as_str)? != "standing" {
        return None;
    }
    let whom = payload.get("forWhom").and_then(Value::as_str)?.trim();
    if whom.is_empty() {
        return None;
    }
    // A present `agent` that is not one word is no tap at all, rather than a
    // tap for the seat's agent: a page that named an agent meant that one.
    let agent = match payload.get("agent") {
        None | Some(Value::Null) => None,
        Some(Value::String(a)) if is_a_serial(a) => Some(a.clone()),
        Some(_) => return None,
    };
    Some(StandingTap {
        for_whom: HumanId(whom.to_string()),
        agent,
        allow: payload.get("allow").and_then(Value::as_bool)?,
        claimed_by: payload
            .get("self")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    })
}

/// An agent's serial as a card sends it: one word of at most 64 printable
/// characters. Only a shape check: the harness looks the serial up among the
/// tapper's own agents.
fn is_a_serial(a: &str) -> bool {
    !a.is_empty()
        && a.chars().count() <= 64
        && a.chars().all(|c| !c.is_whitespace() && !c.is_control())
}

/// Every standing-yes tap in a status-update response, with its serial.
pub fn standing_taps_in(raw: &str) -> Vec<(u32, StandingTap)> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| {
            let serial = item.get("serial").and_then(Value::as_u64).unwrap_or(0) as u32;
            Some((serial, parse_standing(item.get("payload")?)?))
        })
        .collect()
}

/// **A seat card that has just opened, asking for its lists** (#1022 PR 3,
/// Yuki 2026-10-13): `none` when it holds no facts at all. Not `"open"`,
/// which is the harness's own line on a seat card (#803).
#[derive(Debug, Clone, PartialEq)]
pub struct Opened {
    pub none: bool,
    /// Last applied signed board. Older readers do not report a revision.
    pub board_rev: Option<u64>,
}

/// A `{"type":"opened"}` update, or `None` for anything else or a `none`
/// that is not a bool.
pub fn parse_opened(payload: &Value) -> Option<Opened> {
    if payload.get("type").and_then(Value::as_str)? != "opened" {
        return None;
    }
    let none = match payload.get("none") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return None,
    };
    // configRev is informational until the config reader ships.
    let board_rev = payload["boardRev"].as_u64().filter(|&n| n <= SAFE_INTEGER);
    Some(Opened { none, board_rev })
}

/// The batch's opens, as one: a card opened twice is answered once, and
/// holds none if either said so.
pub fn opened_in(raw: &str) -> Option<Opened> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| item.get("payload"))
        .filter(|p| p.get("report") != Some(&Value::Bool(true)))
        .filter_map(parse_opened)
        .reduce(|a, b| Opened {
            // Two devices reporting different revisions cannot both be current.
            none: a.none
                || b.none
                || matches!((a.board_rev, b.board_rev), (Some(x), Some(y)) if x != y),
            board_rev: a.board_rev.or(b.board_rev),
        })
}

fn verifier(p: &Value) -> Option<&'static str> {
    match p.get("checks")?.as_str()? {
        "webcrypto" => Some("webcrypto"),
        "webcrypto-capped" => Some("webcrypto-capped"),
        "tweetnacl" => Some("tweetnacl"),
        "webcrypto-refused" => Some("webcrypto-refused"),
        _ => None,
    }
}

/// The first recognised verifier in a batch of opens (#1065).
pub fn checks_in(raw: &str) -> Option<&'static str> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items.iter().find_map(|item| {
        let p = item.get("payload")?;
        parse_opened(p)?;
        verifier(p)
    })
}

/// One line per open or later sample, even when the batch only needs one
/// answer (#2277). No arbitrary strings from the wire. Keep a missing or
/// malformed field distinct from a genuine zero on an empty replay.
pub fn open_logs(raw: &str) -> Vec<String> {
    fn count(v: &Value) -> String {
        v.as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .map_or_else(|| "-".into(), |n| n.to_string())
    }
    fn stream(v: &Value) -> String {
        format!(
            "arrived={} checked={} failed={} accepted={}",
            count(&v["arrived"]),
            count(&v["checked"]),
            count(&v["failed"]),
            count(&v["accepted"])
        )
    }

    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items.iter().filter_map(|item| {
        let p = item.get("payload")?;
        let open = parse_opened(p)?;
        Some(format!(
            "checks={} none={} report={} board {} agentconfig {} asks sent={} failed={} openFailed={} largeNacl={}",
            verifier(p).unwrap_or("-"), open.none, p["report"] == true,
            stream(&p["board"]), stream(&p["agentconfig"]),
            count(&p["asks"]["sent"]), count(&p["asks"]["failed"]), count(&p["openFailed"]),
            count(&p["largeNacl"])
        ))
    }).collect()
}

/// **"Add a task…"** (#1022 PR 3): a person's own task, a title alone, from
/// their own seat card. `claimed_by` is the card's `selfAddr`, as an act's.
///
/// **Or one for another person** (#1022 PR 6): `for_person` is their id and
/// `room` where it is given, a chat both are in or `"us"`; the two come
/// together. And **when** (PR 6), as a When tap's date.
#[derive(Debug, Clone, PartialEq)]
pub struct Add {
    pub title: String,
    pub claimed_by: Option<String>,
    pub for_person: Option<String>,
    pub room: Option<String>,
    pub due: Option<When>,
    /// **Its repeat** (#1075), as a When tap's.
    pub repeat: Option<vilago_core::Repeat>,
    /// **Its first note** (#1075).
    pub note: Option<String>,
    /// **One of the person's agents to give it to** (#1075): made, then
    /// handed. Never with `for_person`.
    pub agent: Option<String>,
}

/// A `{"type":"add"}` tap, its title trimmed. `None` for an empty title, or
/// one past twice [`vilago_core::TITLE_MAX`] -- a bound on what is read; the
/// harness says the real limit.
pub fn parse_add(payload: &Value) -> Option<Add> {
    if payload.get("type").and_then(Value::as_str)? != "add" {
        return None;
    }
    let title = payload.get("title").and_then(Value::as_str)?.trim();
    if title.is_empty() || title.chars().count() > 2 * vilago_core::TITLE_MAX {
        return None;
    }
    // Absent is `Some(None)`; present, it is a short non-empty string or the
    // tap is no tap.
    let text = |k: &str, max: usize| match payload.get(k) {
        None => Some(None),
        Some(Value::String(s)) => {
            let s = s.trim();
            (!s.is_empty() && s.chars().count() <= max).then(|| Some(s.to_string()))
        }
        Some(_) => None,
    };
    let for_person = text("for", 64)?;
    if for_person.as_deref().is_some_and(|f| {
        !f.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
    }) {
        return None;
    }
    let room = text("in", 128)?;
    if for_person.is_some() != room.is_some() {
        return None;
    }
    let due = match payload.get("due") {
        None => None,
        Some(due @ Value::Object(_)) => {
            let field = |k: &str, max: usize| match due.get(k) {
                None => Some(None),
                Some(Value::String(s)) if s.chars().count() <= max => Some(Some(s.clone())),
                Some(_) => None,
            };
            Some(When::Set {
                day: field("day", 10)??,
                at: field("at", 5)?,
                // A zone too long to be one is let go, as a When's.
                zone: payload
                    .get("zone")
                    .and_then(Value::as_str)
                    .filter(|z| z.chars().count() <= 64)
                    .map(str::to_string),
            })
        }
        Some(_) => return None,
    };
    // **A repeat, a first note, and an agent** (#1075): each absent or
    // reading, or the tap is no tap. The note's bound is on what is read; the
    // harness says the real limit.
    let repeat = match payload.get("repeat") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value::<vilago_core::Repeat>(v.clone()).ok()?),
    };
    let note = text("note", 600)?;
    let agent = text("agent", 64)?;
    if agent.as_deref().is_some_and(|a| {
        !a.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    }) || (agent.is_some() && for_person.is_some())
    {
        return None;
    }
    Some(Add {
        for_person,
        room,
        due,
        repeat,
        note,
        agent,
        title: title.to_string(),
        claimed_by: payload
            .get("self")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    })
}

/// Every "Add a task…" in a batch of a card's updates.
pub fn adds_in(raw: &str) -> Vec<Add> {
    serial_adds_in(raw).into_iter().map(|(_, a)| a).collect()
}

/// [`adds_in`], **with each add's serial** (#1531, B8), as [`acts_in`]
/// gives an act's: what a batch that stopped part-way knows it made.
pub fn serial_adds_in(raw: &str) -> Vec<(u32, Add)> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| {
            let serial = item.get("serial").and_then(Value::as_u64).unwrap_or(0) as u32;
            Some((serial, parse_add(item.get("payload")?)?))
        })
        .collect()
}

/// **Whom this person can give a task to, and where** (#1022 PR 6): the
/// answer to a seat card's `{"type":"giving"}`, on that card alone. Each
/// person, with the chats both are in that have one of the asker's agents.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Giving {
    pub id: String,
    pub name: String,
    pub rooms: Vec<GivingRoom>,
}

/// A chat a task can be given in: its conversation, as an add's `in` names
/// it back, and its name.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GivingRoom {
    pub conv: String,
    pub name: String,
}

/// The `{"type":"giving"}` asks a batch of a card's updates holds, each
/// with the row it asks for (`for`, #1072), or none: whom this person can
/// give a task to, or this one task. A row id too long to be one is no row.
/// **Not the answers** (the final review's C1): the harness's own answer
/// comes back through the card's log, and counted as an ask it would be
/// answered again, for ever.
pub fn giving_asks_in(raw: &str) -> Vec<Option<String>> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| item.get("payload"))
        .filter(|p| {
            p.get("type").and_then(Value::as_str) == Some("giving") && p.get("people").is_none()
        })
        .map(|p| {
            p.get("for")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty() && id.chars().count() <= 32)
                .map(str::to_string)
        })
        .collect()
}

/// The answer to a `giving` ask, saying which row it answers when it was
/// asked for one (#1072).
pub fn giving(people: &[Giving], for_row: Option<&str>) -> Value {
    match for_row {
        Some(id) => json!({"type": "giving", "for": id, "people": people}),
        None => json!({"type": "giving", "people": people}),
    }
}

/// **A group an envoy can be for** (#971 dedicated envoys): the answer to a
/// seat card's `{"type":"envoyGroups"}`, each group its person is in where
/// one of their agents is.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EnvoyGroup {
    pub conv: String,
    pub name: String,
}

/// **Whether `raw`, a batch of card updates, asks for the newer card**
/// (#1741): its Update line, tapped (`update`).
pub fn update_asked(raw: &str) -> bool {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| item.get("payload"))
        .any(|p| p.get("type").and_then(Value::as_str) == Some("update"))
}

/// Whether `raw`, a batch of card updates, asks for the envoy groups.
pub fn envoy_groups_asked(raw: &str) -> bool {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| item.get("payload"))
        .any(|p| {
            p.get("type").and_then(Value::as_str) == Some("envoyGroups")
                && p.get("groups").is_none()
        })
}

/// The answer to an `envoyGroups` ask.
pub fn envoy_groups(groups: &[EnvoyGroup]) -> Value {
    json!({"type": "envoyGroups", "groups": groups})
}

/// A page on a seat card, either more of a list or the target of an info link.
#[derive(Debug, Clone, PartialEq)]
pub struct More {
    pub list: List,
    /// The oldest row shown (`before`) or the requested row itself (`id`).
    pub cursor: TaskId,
    /// **What's left's tag** (#2080, §4), on `list: "left"` only.
    pub tag: Option<String>,
}

impl More {
    /// The answer echoes the link's target even when the row isn't available.
    pub fn answer(&self, rows: Vec<BoardRow>, more: bool) -> Value {
        match (self.list, &self.tag) {
            (List::Left, Some(tag)) => left_page(tag, rows, more),
            (List::Linked, _) => {
                json!({"type": "page", "list": "linked", "id": self.cursor.0, "rows": rows, "more": false})
            }
            _ => page(self.list, rows, more),
        }
    }
}

/// A `{"type":"more"}` tap, or `None` for anything else or anything
/// malformed, including an unknown list or an invalid row id. A `here`
/// from a card before v0.15 is let be: Agents has no This chat now.
pub fn parse_more(payload: &Value) -> Option<More> {
    if payload.get("type").and_then(Value::as_str)? != "more" {
        return None;
    }
    let list = List::parse(payload.get("list").and_then(Value::as_str)?)?;
    // **What's left's ended rows name their tag** (#2080, §4), in the form.
    let tag = match list {
        List::Left => Some(vilago_core::tag_of(
            payload.get("tag").and_then(Value::as_str)?,
        )?),
        _ => None,
    };
    let key = if list == List::Linked { "id" } else { "before" };
    let cursor = payload.get(key).and_then(Value::as_str)?;
    let digits = cursor.strip_prefix('t')?;
    if cursor.len() > 20 || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(More {
        list,
        cursor: TaskId(cursor.to_string()),
        tag,
    })
}

/// Every page request in a batch of a card's updates.
pub fn mores_in(raw: &str) -> Vec<More> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|item| parse_more(item.get("payload")?))
        .collect()
}

/// **What a read of a card's updates adds to its count** (#1042): how many,
/// their JSON's length, whether a member tapped (anything the card itself
/// sends), and whether a Setup, sign-in or Agent Config flow moved, which a
/// renewal must not cut.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Tally {
    pub updates: u64,
    pub bytes: u64,
    pub tapped: bool,
    pub flowed: bool,
}

pub fn tally(raw: &str) -> Tally {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    if items.is_empty() {
        return Tally::default();
    }
    let mut t = Tally {
        updates: items.len() as u64,
        bytes: raw.len() as u64,
        ..Tally::default()
    };
    // **By the kinds table** (#1643): a person's tap is what the card sends
    // for one, an ask among it; a flow, what either side sends while one is
    // open.
    for p in items.iter().filter_map(|i| i.get("payload")) {
        for r in kinds::rows_of(p) {
            t.tapped |= r.tap && r.from_card(p);
            t.flowed |= r.flow;
        }
    }
    t
}

/// The highest serial in a response, so a caller can advance its cursor past
/// updates it skipped as well as ones it applied.
///
/// Without this, a log full of our own facts pushes would never advance the
/// cursor and every read would re-scan from the same point — and dc-core never
/// prunes a live instance's updates, so that grows without bound.
pub fn high_serial(raw: &str) -> u32 {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    items
        .iter()
        .filter_map(|i| i.get("serial").and_then(Value::as_u64))
        .max()
        .unwrap_or(0) as u32
}

/// **An envoy in a group, as that group's card shows it** (#971
/// transparency, Yuki 2026-10-20): whose it is, what an envoy is
/// (`promise`, the words its announcement uses), and its Job, read-only.
/// `docs/envoy-wire-format.md` has the example both sides test against.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Envoy {
    /// Its serial, which the card's asks name.
    pub agent: String,
    /// Its name as the chat shows it.
    pub name: String,
    /// Its person's name.
    pub whose: String,
    pub promise: String,
    /// Its Job's title and details; absent when not written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

/// **A group's visitors, onto its card's facts**, as `visitorAddrs`: each one
/// by the `selfAddr` their own app has for the card ([`self_addr`]), for the
/// card to show them only that visitors can't read the group board (#971 7b;
/// Yuki, 2026-10-24). Every group card carries it, empty when nobody visits,
/// so a visit's end changes the facts. What the facts say still reaches a
/// visitor's device: the screen keeps the board out of the app, not off the
/// wire.
pub fn put_visitors(facts: &mut Value, ids: &[String]) {
    facts["visitorAddrs"] = json!(ids);
}

/// **A group's envoys, onto its card's facts**, as `envoys`; nothing when
/// there are none, so a card without envoys draws none.
pub fn put_envoys(facts: &mut Value, envoys: &[Envoy]) {
    if !envoys.is_empty() {
        facts["envoys"] = json!(envoys);
    }
}

/// **An envoy's note, as its group's card lists it**: its file name, when it
/// last changed (seconds since the epoch) and its size in bytes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EnvoyNote {
    pub name: String,
    pub at: u64,
    pub bytes: u64,
}

/// **What a group's card asks about an envoy's notes for that group**
/// (#971 transparency): `{"type":"envoyNotes","agent"}`, the list, or
/// `{"type":"envoyNote","agent","name"}`, one note. Not the answers, which
/// come back through the same log carrying `notes` or `text`: counted as
/// asks they would be answered again, for ever (as `giving_asks_in`).
#[derive(Debug, Clone, PartialEq)]
pub enum EnvoyAsk {
    Notes { agent: String },
    Note { agent: String, name: String },
}

/// Every [`EnvoyAsk`] in a batch of a card's updates. An agent's serial is
/// at most 32 characters and a note's name at most 128, or it is no ask.
pub fn envoy_asks_in(raw: &str) -> Vec<EnvoyAsk> {
    let items: Vec<Value> = serde_json::from_str(raw).unwrap_or_default();
    let field = |p: &Value, k: &str, max: usize| {
        p.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= max)
            .map(str::to_string)
    };
    items
        .iter()
        .filter_map(|item| item.get("payload"))
        .filter_map(|p| {
            let agent = field(p, "agent", 32)?;
            match p.get("type").and_then(Value::as_str)? {
                "envoyNotes" if p.get("notes").is_none() => Some(EnvoyAsk::Notes { agent }),
                "envoyNote" if p.get("text").is_none() => Some(EnvoyAsk::Note {
                    agent,
                    name: field(p, "name", 128)?,
                }),
                _ => None,
            }
        })
        .collect()
}

/// The answer to an `envoyNotes` ask: the envoy's notes for this group.
pub fn envoy_notes(agent: &str, notes: &[EnvoyNote]) -> Value {
    json!({"type": "envoyNotes", "agent": agent, "notes": notes})
}

/// The answer to an `envoyNote` ask: the note's text, and whether it was
/// cut short to fit a card's update.
pub fn envoy_note(agent: &str, name: &str, text: &str, shortened: bool) -> Value {
    json!({"type": "envoyNote", "agent": agent, "name": name, "text": text, "shortened": shortened})
}

#[cfg(test)]
mod tests {

    /// Run `script` under node and return what it printed. **Fails when there
    /// is no `node`**, as `the_cards_own_tests_pass_under_node` does: a skip
    /// in the gate's container would pass without running.
    fn node(script: &str) -> Vec<u8> {
        use std::io::Write;
        let mut child = std::process::Command::new("node")
            .arg("-")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("node is needed to run the card's own code: {e}"));
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(script.as_bytes())
            .expect("the script");
        let out = child.wait_with_output().expect("node ran");
        assert!(
            out.status.success(),
            "node refused the script: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    /// #1042: **what a read of a card's updates adds to its count**: how
    /// many, their JSON's length, whether a member tapped, and whether a
    /// Setup, sign-in or Agent Config flow moved -- the harness's own Agent
    /// Config facts push is none.
    #[test]
    fn a_reads_tally_counts_taps_and_flows() {
        let raw = json!([
            {"payload": {"type": "facts", "rows": []}, "serial": 1},
            {"payload": {"type": "act", "id": "t1", "action": "close", "self": "h"}, "serial": 2},
            {"payload": {"v": 1, "kind": "agentconfig.facts"}, "serial": 3},
        ])
        .to_string();
        let t = tally(&raw);
        assert_eq!(
            (t.updates, t.bytes, t.tapped, t.flowed),
            (3, raw.len() as u64, true, false)
        );
        let flow =
            json!([{"payload": {"v": 1, "kind": "handoff.submit"}, "serial": 4}]).to_string();
        assert!(tally(&flow).flowed && !tally(&flow).tapped);
        let answer =
            json!([{"payload": {"type": "giving", "people": []}, "serial": 5}]).to_string();
        assert!(!tally(&answer).tapped, "the harness's answer is no tap");
        let ask = json!([{"payload": {"type": "giving", "for": "t1"}, "serial": 6}]).to_string();
        assert!(tally(&ask).tapped, "the card's ask is");
        // A person's action the card sends as a kind (the review's M3).
        for kind in [
            "approval.decide",
            "invite.request",
            "schedule.delete",
            "schedule.edit",
            "connection.main",
            "connection.disconnect",
            // A website login's page (#1110 2c).
            "site.uses",
            "site.again",
            // A Ponto connection's page (Ponto step 5).
            "ponto.rules",
            "ponto.unlink",
            "ponto.forget_always",
        ] {
            let k = json!([{"payload": {"v": 1, "kind": kind}, "serial": 7}]).to_string();
            assert!(tally(&k).tapped, "{kind}");
        }
        assert_eq!(tally("[]"), Tally::default());
        assert_eq!(tally("not json"), Tally::default());
    }

    /// **A Ponto sign-in holds its card, and its paste is a tap** (#1643): a
    /// big card is renewed only an hour after its last flow and ten minutes
    /// after its last tap (`board.rs`'s `renew_due`). Neither kind counted, so
    /// a card could be replaced between the sign-in and the paste.
    #[test]
    fn a_ponto_sign_in_holds_its_card_and_its_paste_is_a_tap() {
        let one =
            |kind: &str| json!([{"payload": {"v": 1, "kind": kind}, "serial": 9}]).to_string();
        assert!(
            tally(&one("ponto.sign_in")).flowed,
            "a sign-in under way holds no flow"
        );
        assert!(tally(&one("ponto.paste")).tapped, "its paste is no tap");
    }

    /// The page's code from `from` to the end of the function that starts at
    /// `until`.
    fn page_slice(from: &str, until: &str) -> String {
        let html = index_html();
        let a = html
            .find(from)
            .unwrap_or_else(|| panic!("the card's {from}"));
        let f = a + html[a..]
            .find(until)
            .unwrap_or_else(|| panic!("the card's {until}"));
        let b = f + html[f..].find("\n}\n").expect("its end") + 3;
        html[a..b].to_string()
    }

    /// **Which section each state lands in** (#932, the Board's Work tab):
    /// the card's own `sectionOf`, run under node rather than restated here.
    /// What needs the viewer is never in progress or done: a request they
    /// decide and a live row addressed to them are in Needs you; a work ask
    /// still waiting for its person is in progress; every ended state is done.
    #[test]
    fn every_state_lands_in_one_section() {
        let script = format!(
            "const MINE = new Set(['me']);\nfunction isTo(r) {{ return MINE.has(r.to); }}\n{}\n\
             const out = {{}};\n\
             for (const s of ['open','claimed','asked','failed','declined','closed','cancelled']) {{\n\
               out[s] = [sectionOf({{ state: s, to: 'me' }}), sectionOf({{ state: s, to: 'you' }}),\n\
                 sectionOf({{ state: s, to: 'you', approval: {{ decide: true }} }})];\n\
             }}\n\
             console.log(JSON.stringify(out));\n",
            page_slice("const LIVE = new Set(", "function sectionOf(r) {")
        );
        let got: std::collections::BTreeMap<String, [String; 3]> =
            serde_json::from_slice(&node(&script)).expect("json");
        // [addressed to the viewer, to somebody else, a request the viewer decides]
        let want = |s: &str| -> [&str; 3] {
            match s {
                "open" | "claimed" => ["you", "progress", "you"],
                "asked" => ["progress", "progress", "you"],
                "failed" | "declined" | "closed" | "cancelled" => ["done", "done", "done"],
                _ => unreachable!(),
            }
        };
        assert_eq!(got.len(), 7, "{got:?}");
        for (s, sections) in &got {
            let want: Vec<String> = want(s).iter().map(|x| x.to_string()).collect();
            assert_eq!(sections.to_vec(), want, "{s}");
        }
    }

    /// **The same tool on the card and in chat** (#932, LLD §7): the page's
    /// `toolFor` against [`tool_for`], for every id a row can have and the
    /// ones it cannot.
    /// **Every idea is whole, and the page's list parses** (#967): an
    /// emoji, a title and a line that fit a row, a draft, one id each, and
    /// inviting for an operator only.
    #[test]
    fn every_idea_is_whole() {
        let ideas = ideas();
        assert!(
            ideas.len() >= 4,
            "the page's IDEAS did not parse: {ideas:?}"
        );
        let mut ids = std::collections::HashSet::new();
        for i in &ideas {
            assert!(ids.insert(i.id.clone()), "two ideas are {}", i.id);
            for (what, v) in [
                ("mark", &i.mark),
                ("title", &i.title),
                ("line", &i.line),
                ("text", &i.text),
            ] {
                assert!(!v.trim().is_empty(), "{}'s {what} is empty", i.id);
            }
            // 51: Yuki's titles speak as the agent, "I can ..." (2026-10-10);
            // 51 is his own "I can browse the web and, if you want, shop for
            // you" (#1914). 50 was MEASURED to wrap to two lines at 390 px;
            // 51 was not measured on a screen.
            assert!(i.title.chars().count() <= 51, "{}'s title fits a row", i.id);
            assert!(i.line.chars().count() <= 60, "{}'s line fits a row", i.id);
        }
        assert_eq!(
            ideas
                .iter()
                .filter(|i| i.operator)
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            ["invite"]
        );
        assert_eq!(
            ideas
                .iter()
                .filter(|i| i.web)
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            ["shop", "research", "price", "flight"],
            "web research is shown only with an agent that searches the web"
        );
        // The page reads the same list: it is `IDEAS` there, as written.
        let script = format!(
            "{}\nconsole.log(JSON.stringify(IDEAS.map((i) => i.id)));\n",
            page_slice("const IDEAS = ", "const VILAGO_WEB = ")
        );
        let page: Vec<String> = serde_json::from_slice(&node(&script)).expect("json");
        assert_eq!(page, ideas.iter().map(|i| i.id.clone()).collect::<Vec<_>>());
    }

    #[test]
    fn the_tool_is_the_same_on_both_sides() {
        let mut ids: Vec<String> = (0..60).map(|n| format!("t{n}")).collect();
        ids.extend(
            [
                "",
                "t",
                "x",
                "5",
                "t05",
                "tt5",
                "t-1",
                "t1234567890123456",
                "t123456789012345",
            ]
            .map(String::from),
        );
        let script = format!(
            "{}\nconsole.log(JSON.stringify({}.map(toolFor)));\n",
            page_slice("const TOOLS = [", "function toolFor(id) {"),
            serde_json::to_string(&ids).unwrap()
        );
        let got: Vec<String> = serde_json::from_slice(&node(&script)).expect("json");
        let want: Vec<&str> = ids.iter().map(|id| tool_for(id)).collect();
        assert_eq!(got, want);
        assert_eq!(tool_for("t7"), "🧰");
        assert_eq!(tool_for("t146"), "🪚");
    }

    /// **All eight tools are in use, and none is the hourglass** (#1916;
    /// Yuki, 2026-11-22): over enough ids each is reached, on both sides, and
    /// ⏳ is never one (a tool means started).
    #[test]
    fn all_eight_tools_are_reachable_and_none_is_the_hourglass() {
        assert_eq!(TOOLS.len(), 8);
        let ids: Vec<String> = (0..64).map(|n| format!("t{n}")).collect();
        let reached: std::collections::BTreeSet<&str> = ids.iter().map(|i| tool_for(i)).collect();
        assert_eq!(
            reached,
            TOOLS.iter().copied().collect(),
            "every tool is some task's"
        );
        assert!(["⚒️", "🧰"].iter().all(|t| reached.contains(t)));
        assert!(!TOOLS.contains(&"⏳"));
        let script = format!(
            "{}\nconsole.log(JSON.stringify({}.map(toolFor)));\n",
            page_slice("const TOOLS = [", "function toolFor(id) {"),
            serde_json::to_string(&ids).unwrap()
        );
        let page: std::collections::BTreeSet<String> =
            serde_json::from_slice::<Vec<String>>(&node(&script))
                .expect("json")
                .into_iter()
                .collect();
        assert_eq!(page.len(), 8, "the card reaches all eight too: {page:?}");
        assert!(!page.contains("⏳"));
    }

    /// **A repeat says itself the same on both sides** (#1022 PR 5; LLD §7:
    /// "made from the rule in one place"): the card's `repeatSaid`, under
    /// node, against `Repeat::said`, over every kind of rule.
    #[test]
    fn the_repeat_words_are_the_same_on_both_sides() {
        use vilago_core::{MonthlyOn, Nth, OnWhat, Repeat, Rule, Weekday};
        let mut reps = Vec::new();
        for every in [1u16, 2, 3] {
            for until in [None, Some("2027-06-30".to_string())] {
                for rule in [
                    Rule::Daily { every },
                    Rule::Weekly {
                        every,
                        days: vec![Weekday::Tue],
                    },
                    Rule::Weekly {
                        every,
                        days: vec![Weekday::Fri, Weekday::Mon, Weekday::Wed],
                    },
                    Rule::Weekly {
                        every,
                        days: vec![Weekday::Sun, Weekday::Sat],
                    },
                    Rule::Monthly {
                        every,
                        on: MonthlyOn::Each(vec![15, 1]),
                    },
                    Rule::Monthly {
                        every,
                        on: MonthlyOn::Each(vec![1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 31]),
                    },
                    Rule::Monthly {
                        every,
                        on: MonthlyOn::The {
                            nth: Nth::Second,
                            what: OnWhat::Day(Weekday::Tue),
                        },
                    },
                    Rule::Monthly {
                        every,
                        on: MonthlyOn::The {
                            nth: Nth::Last,
                            what: OnWhat::Weekday,
                        },
                    },
                    Rule::Monthly {
                        every,
                        on: MonthlyOn::The {
                            nth: Nth::First,
                            what: OnWhat::AnyDay,
                        },
                    },
                    Rule::Monthly {
                        every,
                        on: MonthlyOn::The {
                            nth: Nth::Fourth,
                            what: OnWhat::WeekendDay,
                        },
                    },
                ] {
                    reps.push(Repeat {
                        rule,
                        until: until.clone(),
                    });
                }
            }
        }
        let script = format!(
            "{}\nconsole.log(JSON.stringify({}.map(repeatSaid)));\n",
            page_slice("const DAY_KEYS = [", "function repeatSaid("),
            serde_json::to_string(&reps).unwrap()
        );
        let got: Vec<String> = serde_json::from_slice(&node(&script)).expect("json");
        let want: Vec<String> = reps.iter().map(Repeat::said).collect();
        assert_eq!(got, want);
        assert_eq!(want.len(), 60);
    }

    /// **A job's timing reads the same on both sides** (#1045): the card's
    /// `timingSaid`, which its editor's summary says, run under node against
    /// `vilago_core::Timing::said`, which the list and the facts say.
    #[test]
    fn the_timing_words_are_the_same_on_both_sides() {
        use vilago_core::{Between, MonthlyOn, Nth, OnWhat, Repeat, Rule, Timing, Weekday};
        let repeat = |rule: Rule, until: Option<&str>, times: &[&str]| Timing::Repeat {
            repeat: Repeat {
                rule,
                until: until.map(Into::into),
            },
            times: times.iter().map(|t| t.to_string()).collect(),
            from: "2026-10-30".into(),
        };
        let hourly =
            |every_min: u16, between: Option<(&str, &str)>, until: Option<&str>| Timing::Hourly {
                every_min,
                between: between.map(|(f, t)| Between {
                    from: f.into(),
                    to: t.into(),
                }),
                until: until.map(Into::into),
            };
        use Weekday::*;
        let timings = vec![
            repeat(Rule::Daily { every: 1 }, None, &["08:00"]),
            repeat(Rule::Daily { every: 3 }, None, &["17:00", "08:00", "12:30"]),
            repeat(
                Rule::Weekly {
                    every: 1,
                    days: vec![Mon, Tue, Wed, Thu, Fri],
                },
                None,
                &["07:00"],
            ),
            repeat(
                Rule::Weekly {
                    every: 2,
                    days: vec![Mon],
                },
                Some("2027-06-30"),
                &["09:05"],
            ),
            repeat(
                Rule::Monthly {
                    every: 1,
                    on: MonthlyOn::Each(vec![15, 1]),
                },
                None,
                &["09:00", "17:30"],
            ),
            repeat(
                Rule::Monthly {
                    every: 2,
                    on: MonthlyOn::Each(vec![31]),
                },
                None,
                &["00:00"],
            ),
            repeat(
                Rule::Monthly {
                    every: 1,
                    on: MonthlyOn::The {
                        nth: Nth::Second,
                        what: OnWhat::Day(Tue),
                    },
                },
                Some("2027-06-30"),
                &["18:00"],
            ),
            repeat(
                Rule::Monthly {
                    every: 3,
                    on: MonthlyOn::The {
                        nth: Nth::Last,
                        what: OnWhat::Weekday,
                    },
                },
                None,
                &["06:00", "23:59"],
            ),
            hourly(5, None, None),
            hourly(30, Some(("07:00", "22:00")), Some("2026-12-18")),
            hourly(60, None, None),
            hourly(120, Some(("00:15", "23:45")), None),
            hourly(23 * 60, None, Some("2027-01-31")),
            Timing::Once {
                day: "2026-11-05".into(),
                at: "08:30".into(),
            },
            Timing::Once {
                day: "2027-01-01".into(),
                at: "00:05".into(),
            },
        ];
        let script = format!(
            "{}\nconsole.log(JSON.stringify({}.map(timingSaid)));\n",
            page_slice("const DAY_KEYS = [", "function timingSaid("),
            serde_json::to_string(&timings).unwrap()
        );
        let got: Vec<String> = serde_json::from_slice(&node(&script)).expect("json");
        let want: Vec<String> = timings.iter().map(Timing::said).collect();
        assert_eq!(got, want);
        assert_eq!(want.len(), 15);
    }

    /// **Later's days are the same on both sides** (#1022 PR 4): the card's
    /// `laterUntil`, which its Later button says, run under node against
    /// `vilago_core::put_off`, across a month, a year and a leap day.
    #[test]
    fn the_later_days_are_the_same_on_both_sides() {
        // Noon UTC of `day`, from its civil date (Howard Hinnant's).
        fn noon(day: &str) -> u64 {
            let p: Vec<i64> = day.split('-').map(|x| x.parse().unwrap()).collect();
            let (y, m, d) = (p[0] - i64::from(p[1] <= 2), p[1], p[2]);
            let era = y.div_euclid(400);
            let yoe = y - era * 400;
            let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            ((era * 146_097 + doe - 719_468) * 86_400 + 43_200) as u64
        }
        let cases: Vec<(u8, &str)> = vec![
            (1, "2026-12-31"),
            (2, "2026-12-27"),
            (2, "2026-12-28"),
            (2, "2026-10-14"),
            (3, "2026-12-31"),
            (3, "2027-01-15"),
            (4, "2027-01-15"),
            (1, "2028-02-28"),
            (1, "2028-02-29"),
            (3, "2028-02-29"),
        ];
        let t = store();
        let utc = vilago_core::Wall::Person(vilago_core::parse_zone("UTC").unwrap());
        let mut want: Vec<Option<String>> = Vec::new();
        for (step, today) in &cases {
            let r = t
                .create(vilago_core::NewRow {
                    conv: ConvId("seat".into()),
                    by: Some(agent("j1")),
                    verb: Verb::Do,
                    pointer: Pointer::new("x").unwrap(),
                    to: Party::Human {
                        human: HumanId("yuki".into()),
                    },
                    ..Default::default()
                })
                .unwrap();
            if *step > 1 {
                t.append(
                    &r.id,
                    &ConvId("seat".into()),
                    None,
                    TaskAct::PutOff {
                        step: step - 1,
                        until: None,
                    },
                )
                .unwrap();
            }
            let row = t
                .rows()
                .unwrap()
                .into_iter()
                .find(|x| x.id == r.id)
                .unwrap();
            match vilago_core::put_off(&row, utc.today(noon(today))) {
                TaskAct::PutOff { step: s, until } => {
                    assert_eq!(s, *step);
                    want.push(until);
                }
                other => panic!("{other:?}"),
            }
        }
        let script = format!(
            "{}\nconsole.log(JSON.stringify({}.map(([s, d]) => laterUntil(s, d))));\n",
            page_slice("function ymdParts(", "function laterUntil("),
            serde_json::to_string(&cases).unwrap()
        );
        let got: Vec<Option<String>> = serde_json::from_slice(&node(&script)).expect("json");
        assert_eq!(got, want);
        assert_eq!(
            want[1].as_deref(),
            Some("2026-12-28"),
            "a Sunday's next Monday"
        );
    }

    /// **What a row offers, drawn before its facts come** (#1095): the
    /// card's `legalFor`, on a row as the card reads it, is `legal_for`.
    #[test]
    fn the_legal_acts_are_the_same_on_both_sides() {
        let t = store();
        let seat = ConvId("seat".into());
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        let act = |a: &str, note: Option<&str>| {
            vilago_core::act_from(a, note.map(str::to_string), None, Vec::new()).unwrap()
        };
        // A row's verb, to whom, and the moves after it is made.
        type Case = (Verb, Party, Vec<(Option<Party>, TaskAct)>);
        let cases: Vec<Case> = vec![
            (Verb::Do, yuki.clone(), vec![]),
            (Verb::Do, yuki.clone(), vec![(None, TaskAct::Claimed)]),
            (
                Verb::Do,
                yuki.clone(),
                vec![(
                    None,
                    TaskAct::PutOff {
                        step: 1,
                        until: Some("2026-10-15".into()),
                    },
                )],
            ),
            (
                Verb::Do,
                yuki.clone(),
                vec![(Some(agent("j2")), TaskAct::Offered { note: None })],
            ),
            (Verb::Do, yuki.clone(), vec![(None, act("close", None))]),
            (
                Verb::Do,
                yuki.clone(),
                vec![(None, act("fail", Some("no")))],
            ),
            (Verb::Do, yuki.clone(), vec![(None, act("decline", None))]),
            (Verb::Do, yuki.clone(), vec![(None, act("delete", None))]),
            (Verb::Do, yuki.clone(), vec![(None, act("cancel", None))]),
            (Verb::Decide, yuki.clone(), vec![]),
            (Verb::Do, agent("j2"), vec![]),
            (Verb::Do, agent("j2"), vec![(None, TaskAct::Claimed)]),
            (Verb::Do, agent("j2"), vec![(None, act("close", None))]),
            (Verb::Do, agent("j2"), vec![(None, act("decline", None))]),
            // **Marked** (#1649): urgent, then stat, offer the rest.
            (
                Verb::Do,
                agent("j2"),
                vec![(
                    Some(yuki.clone()),
                    vilago_core::mark(vilago_core::Action::Urgent, HumanId("yuki".into())).unwrap(),
                )],
            ),
            (
                Verb::Do,
                agent("j2"),
                vec![
                    (None, TaskAct::Claimed),
                    (
                        Some(yuki.clone()),
                        vilago_core::mark(vilago_core::Action::Stat, HumanId("yuki".into()))
                            .unwrap(),
                    ),
                ],
            ),
        ];
        let mut ids = Vec::new();
        for (verb, to, acts) in cases {
            let made = t
                .create(vilago_core::NewRow {
                    conv: seat.clone(),
                    by: Some(agent("j1")),
                    verb,
                    pointer: Pointer::new("x").unwrap(),
                    to,
                    ..Default::default()
                })
                .unwrap();
            for (by, a) in acts {
                t.append(&made.id, &seat, by, a).unwrap();
            }
            ids.push(made.id);
        }
        let rows: Vec<BoardRow> = t
            .rows()
            .unwrap()
            .iter()
            .filter(|r| ids.contains(&r.id))
            .map(|r| row_for(r, &humans()))
            .collect();
        assert_eq!(rows.len(), ids.len());
        let want: Vec<Vec<String>> = rows.iter().map(|r| r.legal.clone()).collect();
        let script = format!(
            "{}\nconsole.log(JSON.stringify({}.map(legalFor)));\n",
            page_slice("function legalFor(", "function legalFor("),
            serde_json::to_string(&rows).unwrap()
        );
        let got: Vec<Vec<String>> = serde_json::from_slice(&node(&script)).expect("json");
        assert_eq!(got, want);
        for a in [
            "now",
            "offer",
            "restore",
            "reopen",
            "hand",
            "urgent",
            "stat",
            "not_urgent",
        ] {
            assert!(
                want.iter().any(|l| l.iter().any(|x| x == a)),
                "{a}: {want:?}"
            );
        }
    }
    use super::*;

    /// **A seat card's facts carry its person's zone; a room's carry none**
    /// (#863): the card's ZONE_REPORT sends only while the device disagrees
    /// with it, and never in a group, which gets no zone to compare with.
    #[test]
    fn a_seat_cards_facts_carry_the_zone_and_a_rooms_do_not() {
        let seat = Seat {
            agent: InstanceKey::new("yuki", "j1"),
            allowed: Vec::new(),
            zone: Some(SeatZone {
                zone: "America/Los_Angeles".into(),
                settled: true,
            }),
            conv: vilago_core::ConvId("seat".into()),
        };
        let f = facts(
            &[],
            &humans(),
            None,
            &People::new(),
            &Rooms::new(),
            Some(&seat),
        );
        assert_eq!(f["zone"], "America/Los_Angeles");
        assert_eq!(f["zoneSettled"], true);
        let none = Seat { zone: None, ..seat };
        let f = facts(
            &[],
            &humans(),
            None,
            &People::new(),
            &Rooms::new(),
            Some(&none),
        );
        assert!(f["zone"].is_null() && f.as_object().unwrap().contains_key("zone"));
        let room = facts(&[], &humans(), None, &People::new(), &Rooms::new(), None);
        assert!(!room.as_object().unwrap().contains_key("zone"), "{room}");
    }
    use vilago_core::{ConvId, HumanId, InstanceKey, Pointer, TaskAct, Tasks, Verb};

    pub(super) fn humans() -> Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j2")
            .account(2)
            .agent("j1")
            .account(1)
            .build()
    }

    pub(super) fn store() -> Tasks {
        Tasks::open(&vilago_core::test_support::scratch("vilagoboard")).unwrap()
    }

    pub(super) fn agent(n: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", n),
        }
    }

    /// **Whose agent a row is addressed to** (#1070; build's PR 1 review,
    /// I3): how the card knows an agent's own person, who may withdraw or
    /// reopen its task -- and that person is among the card's people.
    #[test]
    fn an_agents_row_says_whose_agent_it_is() {
        let t = store();
        let room = ConvId("room".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("x").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        let row = t
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == made.id)
            .unwrap();
        assert_eq!(row_for(&row, &humans()).to_whose, "yuki");
        let people = people(std::slice::from_ref(&row), "mid", |h| {
            vec![format!("fp-{}", h.0)]
        });
        assert!(people.contains_key("yuki"), "{people:?}");
        let mine = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("y").unwrap(),
                to: Party::Human {
                    human: HumanId("yuki".into()),
                },
                ..Default::default()
            })
            .unwrap();
        let mine = t
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == mine.id)
            .unwrap();
        assert_eq!(
            row_for(&mine, &humans()).to_whose,
            "",
            "a person's item is nobody's agent's"
        );
    }

    /// **A note never displaces what it follows** (#1071; build's PR 1
    /// review, M1): a note just after a close, in one batch, leaves the
    /// room's line saying it finished.
    #[test]
    fn a_note_never_displaces_the_line_it_follows() {
        let t = store();
        let room = ConvId("room1".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("x").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        let closed = t
            .append(
                &made.id,
                &room,
                Some(agent("j2")),
                vilago_core::act_from("close", Some("done".into()), None, Vec::new()).unwrap(),
            )
            .unwrap();
        let noted = t
            .append(
                &made.id,
                &room,
                Some(agent("j1")),
                vilago_core::act_from("note", Some("thanks".into()), None, Vec::new()).unwrap(),
            )
            .unwrap();
        let lines = moved(&[closed, noted], &t.rows().unwrap(), &humans(), None);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].line.contains("finished"), "{lines:?}");
    }

    /// The store, so the ids and the fold are the real ones.
    pub(super) fn moved_line(acts: &[(Party, TaskAct)]) -> Option<String> {
        let t = store();
        let conv = ConvId("room1".into());
        let mut batch = Vec::new();
        let mut made: Option<TaskId> = None;
        for (by, act) in acts {
            let tr = match act {
                TaskAct::Created {
                    follows: _,
                    within: _,
                    approval: _,
                    verb,
                    pointer,
                    to,
                    note,
                    after,
                    title,
                    for_whom,
                    asked,
                    ..
                } => t
                    .create_checked(
                        vilago_core::NewRow {
                            conv: conv.clone(),
                            by: Some(by.clone()),
                            verb: *verb,
                            pointer: pointer.clone(),
                            to: to.clone(),
                            note: note.clone(),
                            after: after.clone(),
                            title: title.clone(),
                            for_whom: for_whom.clone(),
                            asked: *asked,
                            ..Default::default()
                        },
                        |_| Ok(()),
                    )
                    .unwrap(),
                other => t
                    .append(
                        &made.clone().unwrap(),
                        &conv,
                        Some(by.clone()),
                        other.clone(),
                    )
                    .unwrap(),
            };
            made = Some(tr.id.clone());
            batch.push(tr);
        }
        moved(&batch, &t.rows().unwrap(), &humans(), None)
            .first()
            .map(|m| m.line.clone())
    }

    /// A batch carrying only a claim -- the row was raised in an earlier one.
    /// `moved_line` builds one batch, so this is the shape it cannot express.
    fn claim_only() -> String {
        let t = store();
        let conv = ConvId("room1".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/plan.md").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        let claim = t
            .append(&made.id, &conv, Some(agent("j2")), TaskAct::Claimed)
            .unwrap();
        moved(&[claim], &t.rows().unwrap(), &humans(), None)
            .first()
            .map(|m| m.line.clone())
            .unwrap()
    }

    fn made_for(to: &Party) -> TaskAct {
        TaskAct::Created {
            follows: Vec::new(),
            within: None,
            approval: None,
            title: Some("write the plan".into()),
            verb: Verb::Do,
            pointer: Pointer::new("docs/plan.md").unwrap(),
            to: to.clone(),
            note: None,
            after: Vec::new(),
            for_whom: None,
            asked: false,
            opens: None,
            choices: None,
            due: None,
            notes: None,
            repeat: None,
            repeats: None,
            parent: None,
            titled_by: None,
            raised_from: None,
            from_their_words: false,
            tags: Vec::new(),
        }
    }

    fn made_for_asked(to: &Party) -> TaskAct {
        match made_for(to) {
            TaskAct::Created {
                approval,
                title,
                verb,
                pointer,
                to,
                note,
                after,
                for_whom,
                opens,
                ..
            } => TaskAct::Created {
                follows: Vec::new(),
                within: None,
                approval,
                title,
                verb,
                pointer,
                to,
                note,
                after,
                for_whom,
                opens,
                asked: true,
                choices: None,
                due: None,
                notes: None,
                repeat: None,
                repeats: None,
                parent: None,
                titled_by: None,
                raised_from: None,
                from_their_words: false,
                tags: Vec::new(),
            },
            _ => unreachable!(),
        }
    }

    /// #1089: **"added" and "took on" are told by who did it, never by
    /// name**: one Yuki giving another Yuki a task gave it to him.
    #[test]
    fn a_new_task_from_someone_of_the_same_name_was_given() {
        let t = store();
        let conv = ConvId("room1".into());
        let names = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .account(1)
            .person("yuki2")
            .shown("Yuki")
            .build();
        let p = |h: &str| Party::Human {
            human: HumanId(h.into()),
        };
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(p("yuki2")),
                    verb: Verb::Do,
                    pointer: Pointer::new("list").unwrap(),
                    to: p("yuki"),
                    title: Some("the van".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(
            moved(
                std::slice::from_ref(&made),
                &t.rows().unwrap(),
                &names,
                None
            )[0]
            .line,
            "➡️ Yuki gave Yuki: the van"
        );
        // And reopened by its giver, the other Yuki, after Yuki finished it:
        // reopened, not "restored" (the review's M2).
        let closed = vilago_core::act_from("close", None, None, Vec::new()).unwrap();
        t.append(&made.id, &conv, Some(p("yuki")), closed).unwrap();
        let reopened = t
            .append(
                &made.id,
                &conv,
                Some(p("yuki2")),
                TaskAct::Reopened { note: None },
            )
            .unwrap();
        let line = moved(&[reopened], &t.rows().unwrap(), &names, None)[0]
            .line
            .clone();
        assert!(line.ends_with("Yuki reopened: the van"), "{line}");
    }

    #[test]
    fn a_new_row_says_it_is_new_whoever_it_is_for() {
        let mine = moved_line(&[(agent("j2"), made_for(&agent("j2")))]).unwrap();
        // A started line is ▶️, whichever row it is (#2303).
        assert_eq!(mine, format!("{} Du - j2 started: write the plan", "▶️"));
        let theirs = moved_line(&[(agent("j2"), made_for(&agent("j1")))]).unwrap();
        assert_eq!(theirs, "➡️ Du - j2 asked Unu - j1: write the plan");
    }

    /// **A row made before titles existed is named by its pointer** (#533),
    /// and the line still has no id in it.
    #[test]
    fn a_row_without_a_title_is_named_by_its_pointer() {
        assert_eq!(
            claim_only(),
            format!("{} Du - j2 started: docs/plan.md", "▶️")
        );
    }

    /// **Creating a row for yourself and claiming an existing one are not the
    /// same event, and the board used to say "took" for both.**
    ///
    /// MEASURED on the live board: triage self-assigns nearly everything it
    /// declares, so a person watching saw only "took" lines and reported that
    /// tasks were never being created. They were; the wording hid it.
    ///
    /// **Both are "started" now** (#1343; Yuki, 2026-10-30): a task an agent
    /// raises for itself starts at once, so its line says so. They still
    /// don't read the same, though both wear the task's own tool (#1916): a
    /// pickup is a start, and never the hourglass.
    #[test]
    fn raising_a_row_for_yourself_does_not_read_as_picking_one_up() {
        let raised = moved_line(&[(agent("j2"), made_for(&agent("j2")))]).unwrap();
        // A claim on its OWN, which is what a later batch carries: the row was
        // raised in an earlier one and somebody is picking it up now.
        let claimed = claim_only();
        assert_ne!(
            raised, claimed,
            "new work and work picked up must not read the same"
        );
        assert!(raised.starts_with("▶️"), "{raised}");
        assert!(claimed.starts_with("▶️"), "{claimed}");
        assert!(raised.contains("started:") && claimed.contains("started:"));
    }

    /// One thing happened, so the room is told once — and it is told the thing
    /// that happened, not the bookkeeping that followed it.
    #[test]
    fn several_acts_on_one_row_are_one_line() {
        let line = moved_line(&[
            (agent("j2"), made_for(&agent("j2"))),
            (agent("j2"), TaskAct::Claimed),
        ])
        .unwrap();
        assert_eq!(
            line,
            format!("{} Du - j2 started: write the plan", "▶️"),
            "claiming a row you just raised is bookkeeping; the news is the row"
        );
    }

    /// The other half of the same rule: an OUTCOME still wins over the create,
    /// because what came of a row is the thing worth a glance.
    #[test]
    fn an_outcome_in_the_same_batch_still_wins_over_the_create() {
        let line = moved_line(&[
            (agent("j2"), made_for(&agent("j2"))),
            (agent("j2"), TaskAct::Claimed),
            (
                agent("j2"),
                TaskAct::Closed {
                    decided: false,
                    note: None,
                    files: Vec::new(),
                    links: Vec::new(),
                },
            ),
        ])
        .unwrap();
        assert_eq!(line, "✅ Du - j2 finished: write the plan");
    }

    #[test]
    fn finishing_and_giving_up_are_not_the_same_line() {
        let done = moved_line(&[
            (agent("j2"), made_for(&agent("j2"))),
            (
                agent("j2"),
                TaskAct::Closed {
                    decided: false,
                    note: None,
                    files: Vec::new(),
                    links: Vec::new(),
                },
            ),
        ])
        .unwrap();
        assert_eq!(done, "✅ Du - j2 finished: write the plan");
        let stuck = moved_line(&[
            (agent("j2"), made_for(&agent("j2"))),
            (
                agent("j2"),
                TaskAct::Failed {
                    note: None,
                    files: Vec::new(),
                },
            ),
        ])
        .unwrap();
        assert_eq!(stuck, "❌ Du - j2 couldn't finish: write the plan");
        let wrong = moved_line(&[
            (agent("j1"), made_for(&agent("j2"))),
            (
                agent("j2"),
                TaskAct::Declined {
                    note: None,
                    files: Vec::new(),
                    dropped: false,
                },
            ),
        ])
        .unwrap();
        assert_eq!(wrong, "↩️ Du - j2 handed back: write the plan");
    }

    /// **A close marked as a decision says "decided"** (#534): the card's
    /// "Decided…". A plain close of the same row says "finished".
    #[test]
    fn a_decided_close_reads_as_decided() {
        let line = |decided: bool| {
            moved_line(&[
                (
                    agent("j2"),
                    TaskAct::Created {
                        follows: Vec::new(),
                        within: None,
                        approval: None,
                        title: Some("pick an image provider".into()),
                        verb: Verb::Decide,
                        pointer: Pointer::new("chat").unwrap(),
                        to: Party::Human {
                            human: HumanId("yuki".into()),
                        },
                        note: None,
                        after: Vec::new(),
                        for_whom: None,
                        asked: false,
                        opens: None,
                        choices: None,
                        due: None,
                        notes: None,
                        repeat: None,
                        repeats: None,
                        parent: None,
                        titled_by: None,
                        raised_from: None,
                        from_their_words: false,
                        tags: Vec::new(),
                    },
                ),
                (
                    Party::Human {
                        human: HumanId("yuki".into()),
                    },
                    TaskAct::Closed {
                        decided,
                        note: Some("OpenRouter".into()),
                        files: Vec::new(),
                        links: Vec::new(),
                    },
                ),
            ])
            .unwrap()
        };
        assert_eq!(
            line(true),
            "✅ Yuki decided: OpenRouter · pick an image provider"
        );
        assert_eq!(line(false), "✅ Yuki finished: pick an image provider");
    }

    /// **An agent reads the same sentence, and the row's id after it**, which
    /// is what it acts on the row by.
    #[test]
    fn an_agent_reads_the_same_line_and_the_id() {
        let act = TaskAct::Claimed;
        let named = RowWords {
            headline: "write the plan".into(),
            ..RowWords::default()
        };
        assert_eq!(
            one_move(
                Some("j2"),
                None,
                &TaskId("t4".into()),
                &act,
                Some(&named),
                &humans()
            )
            .unwrap(),
            format!("{} j2 started: write the plan (#t4)", "▶️")
        );
        assert_eq!(
            one_move(Some("j2"), None, &TaskId("t4".into()), &act, None, &humans()).unwrap(),
            format!("{} j2 started: a task (#t4)", "▶️"),
            "with no row, the agent's id still names it (#1070 PR 2b: a person's line has no number)"
        );
    }

    /// Review Focus 1: only a request's row reads 👍; a decision on any other
    /// row whose note happens to be "allowed" is still a decision.
    #[test]
    fn a_decided_row_that_is_not_a_request_is_never_thumbs_up() {
        let line = moved_line(&[
            (
                agent("j2"),
                made_for(&Party::Human {
                    human: HumanId("yuki".into()),
                }),
            ),
            (
                Party::Human {
                    human: HumanId("yuki".into()),
                },
                TaskAct::Closed {
                    note: Some(ALLOWED.into()),
                    files: Vec::new(),
                    decided: true,
                    links: Vec::new(),
                },
            ),
        ])
        .unwrap();
        // Its note is its answer (#1021), and still no thumbs up.
        assert_eq!(line, "✅ Yuki decided: allowed · write the plan");
    }

    /// **The room's words for the new Tasks CX** (#1070 PR 2b): a person's
    /// decline is handed back, a cancelled task deleted, and a comment says
    /// nothing -- while a request withdrawn by its asker still says so.
    #[test]
    fn the_room_says_handed_back_deleted_and_nothing_for_a_comment() {
        let t = store();
        let conv = ConvId("room1".into());
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        let van = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("book the van").unwrap(),
                to: yuki.clone(),
                ..Default::default()
            })
            .unwrap();
        let back = t
            .append(
                &van.id,
                &conv,
                Some(yuki.clone()),
                TaskAct::Declined {
                    note: None,
                    files: Vec::new(),
                    dropped: false,
                },
            )
            .unwrap();
        assert_eq!(
            moved(
                std::slice::from_ref(&back),
                &t.rows().unwrap(),
                &humans(),
                None
            )[0]
            .line,
            "↩️ Yuki handed back: book the van"
        );
        let said = t
            .append(
                &van.id,
                &conv,
                Some(agent("j1")),
                TaskAct::Commented { text: "x".into() },
            )
            .unwrap();
        assert!(moved(
            std::slice::from_ref(&said),
            &t.rows().unwrap(),
            &humans(),
            None
        )
        .is_empty());
        // **Nor does one hide what came before it** in the same batch
        // (#1070 polish), as a note doesn't.
        assert_eq!(
            moved(&[back, said], &t.rows().unwrap(), &humans(), None)[0].line,
            "↩️ Yuki handed back: book the van"
        );
        let words = |approval: bool| RowWords {
            headline: "install the calendar".into(),
            approval,
            ..RowWords::default()
        };
        let gone = TaskAct::cancelled(None);
        assert_eq!(
            phrase(
                Some("j1"),
                false,
                None,
                &van.id,
                &gone,
                Some(&words(false)),
                &humans()
            )
            .unwrap(),
            "🗑️ j1 deleted: install the calendar"
        );
        assert_eq!(
            phrase(
                Some("j1"),
                false,
                None,
                &van.id,
                &gone,
                Some(&words(true)),
                &humans()
            )
            .unwrap(),
            "🚫 j1 withdrew: install the calendar",
            "a request, withdrawn by the agent that asked"
        );
        // **A stop says whom for** (#1296, step 5), and nothing of theirs.
        let stopped = TaskAct::Cancelled {
            note: Some("j1 stopped it for Yuki".into()),
            stopped_for: Some(HumanId("yuki".into())),
            replaced_by: Some(TaskId("t9".into())),
        };
        assert_eq!(
            phrase(
                Some("j1"),
                false,
                None,
                &van.id,
                &stopped,
                Some(&words(false)),
                &humans()
            )
            .unwrap(),
            "⏹️ j1 stopped it for Yuki: install the calendar"
        );
    }

    /// **For's room lines** (#1070 PR 2b, LLD §2): "Mia handed it to Sam",
    /// and back to whoever gave it, "Sam gave it back to Yuki" -- or, the
    /// giver taking it themselves, "Yuki has it back".
    #[test]
    fn for_says_handed_it_to_and_gave_it_back() {
        let t = store();
        let conv = ConvId("room1".into());
        let names = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .person("mia")
            .person("sam")
            .build();
        let p = |h: &str| Party::Human {
            human: HumanId(h.into()),
        };
        let kit = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(p("yuki")),
                verb: Verb::Do,
                pointer: Pointer::new("pack the kit").unwrap(),
                to: p("mia"),
                ..Default::default()
            })
            .unwrap();
        let line = |by: &str, to: &str| {
            let tr = t
                .append(&kit.id, &conv, Some(p(by)), TaskAct::reassigned(p(to)))
                .unwrap();
            moved(&[tr], &t.rows().unwrap(), &names, None)[0]
                .line
                .clone()
        };
        assert_eq!(line("mia", "sam"), "➡️ Mia handed it to Sam: pack the kit");
        assert_eq!(
            line("sam", "yuki"),
            "↩️ Sam gave it back to Yuki: pack the kit"
        );
        assert_eq!(
            line("yuki", "mia"),
            "➡️ Yuki handed it to Mia: pack the kit"
        );
        assert_eq!(line("yuki", "yuki"), "↩️ Yuki has it back: pack the kit");
    }

    /// **Given back only to whoever gave it** (the W23 review's I1):
    /// `giver()`'s rule. A row Yuki's agent raised for Mia's ask was given by
    /// nobody, so handed on to Yuki it is handed, not given back; an item his
    /// agent raised for him comes back to him.
    #[test]
    fn only_its_giver_has_it_given_back() {
        let t = store();
        let conv = ConvId("room1".into());
        let names = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .account(1)
            .person("mia")
            .person("sam")
            .person("yuki2")
            .shown("Yuki")
            .build();
        let p = |h: &str| Party::Human {
            human: HumanId(h.into()),
        };
        let raise = |title: &str, to: Party, for_whom: &str| {
            t.create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Do,
                    pointer: Pointer::new(title).unwrap(),
                    to,
                    title: Some(title.into()),
                    for_whom: Some(vilago_core::ForWhom::Person {
                        human: HumanId(for_whom.into()),
                        unattended: false,
                        call_when_done: false,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap()
            .id
        };
        let line = |id: &TaskId, by: &str, to: &str| {
            let tr = t
                .append(id, &conv, Some(p(by)), TaskAct::reassigned(p(to)))
                .unwrap();
            moved(&[tr], &t.rows().unwrap(), &names, None)[0]
                .line
                .clone()
        };
        let mias = raise("the raffle", p("sam"), "mia");
        assert_eq!(
            line(&mias, "sam", "yuki"),
            "➡️ Sam handed it to Yuki: the raffle"
        );
        let yukis = raise("the van", p("yuki"), "yuki");
        assert_eq!(
            line(&yukis, "yuki", "mia"),
            "➡️ Yuki handed it to Mia: the van"
        );
        assert_eq!(
            line(&yukis, "mia", "yuki"),
            "↩️ Mia gave it back to Yuki: the van"
        );
        // **By who did it, not by name** (#1070 polish): another person
        // also called Yuki gives it back; Yuki himself takes it back.
        line(&yukis, "yuki", "yuki2");
        assert_eq!(
            line(&yukis, "yuki2", "yuki"),
            "↩️ Yuki gave it back to Yuki: the van"
        );
        line(&yukis, "yuki", "mia");
        assert_eq!(line(&yukis, "yuki", "yuki"), "↩️ Yuki has it back: the van");
    }

    /// LLD §8.1: a line with no actor drops the "who", never "somebody".
    #[test]
    fn a_line_with_no_actor_has_no_who() {
        let t = store();
        let conv = ConvId("room1".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/plan.md").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        let cancelled = t
            .append(&made.id, &conv, None, TaskAct::cancelled(None))
            .unwrap();
        assert_eq!(
            moved(&[cancelled], &t.rows().unwrap(), &humans(), None)[0].line,
            "🗑️ Deleted: docs/plan.md"
        );
        let line =
            |act: TaskAct| phrase(None, false, None, &made.id, &act, None, &humans()).unwrap();
        assert_eq!(
            line(TaskAct::Failed {
                note: None,
                files: Vec::new()
            }),
            "❌ Couldn't finish: a task",
            "no number for people (#1070 PR 2b)"
        );
        assert!(!line(TaskAct::Closed {
            note: None,
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        })
        .contains("somebody"));
    }

    /// Review Focus 2, LLD §8.2: an agent's claim on the row it raised for
    /// itself says nothing, even in a batch of its own.
    #[test]
    fn taking_on_your_own_row_is_one_line_across_batches() {
        let t = store();
        let conv = ConvId("room1".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/plan.md").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        let first = moved(
            std::slice::from_ref(&made),
            &t.rows().unwrap(),
            &humans(),
            None,
        );
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(
            first[0].line.ends_with(" j2 started: docs/plan.md"),
            "{first:?}"
        );
        let claim = t
            .append(&made.id, &conv, Some(agent("j2")), TaskAct::Claimed)
            .unwrap();
        assert!(
            moved(&[claim], &t.rows().unwrap(), &humans(), None).is_empty(),
            "no line for the claim"
        );
    }

    /// Review Focus 3: passed on, then claimed by the one it was passed to,
    /// it is somebody else's ask now, and the claim speaks.
    #[test]
    fn a_row_passed_on_and_then_claimed_still_says_so() {
        let t = store();
        let conv = ConvId("room1".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/plan.md").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        t.append(
            &made.id,
            &conv,
            Some(agent("j2")),
            TaskAct::reassigned(agent("s1")),
        )
        .unwrap();
        let claim = t
            .append(&made.id, &conv, Some(agent("s1")), TaskAct::Claimed)
            .unwrap();
        assert_eq!(
            moved(&[claim], &t.rows().unwrap(), &humans(), None)[0].line,
            format!("{} Unu - s1 started: docs/plan.md", "▶️")
        );
    }

    #[test]
    fn reopened_work_is_a_cycle_and_passing_it_on_is_an_arrow() {
        let t = store();
        let conv = ConvId("room1".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/plan.md").unwrap(),
                to: agent("j2"),
                ..Default::default()
            })
            .unwrap();
        let act = |by: &str, a: TaskAct| t.append(&made.id, &conv, Some(agent(by)), a).unwrap();
        act(
            "j2",
            TaskAct::Closed {
                note: None,
                files: Vec::new(),
                decided: false,
                links: Vec::new(),
            },
        );
        let reopened = act("j1", TaskAct::Reopened { note: None });
        assert_eq!(
            moved(&[reopened], &t.rows().unwrap(), &humans(), None)[0].line,
            "🔄 Unu - j1 reopened: docs/plan.md"
        );
        let passed = act("j2", TaskAct::reassigned(agent("s1")));
        assert_eq!(
            moved(&[passed], &t.rows().unwrap(), &humans(), None)[0].line,
            "➡️ Du - j2 handed it to Unu - s1: docs/plan.md"
        );
    }

    /// **In its own one-to-one an agent's lines keep the verb and drop its
    /// name** (#1068; Yuki, 2026-10-15): there is one agent there.
    #[test]
    fn in_its_one_to_one_an_agents_lines_drop_its_name_and_keep_the_verb() {
        let t = store();
        let conv = ConvId("room1".into());
        let j2 = agent("j2");
        let line = |tr: &vilago_core::Transition| {
            moved(
                std::slice::from_ref(tr),
                &t.rows().unwrap(),
                &humans(),
                Some(&j2),
            )[0]
            .line
            .clone()
        };
        let made = |by: &Party, p: &str, to: Party| {
            t.create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(by.clone()),
                verb: Verb::Do,
                pointer: Pointer::new(p).unwrap(),
                to,
                ..Default::default()
            })
            .unwrap()
        };
        let by_j2 = |id: &TaskId, a: TaskAct| t.append(id, &conv, Some(j2.clone()), a).unwrap();
        let own = made(&j2, "docs/own.md", j2.clone());
        assert_eq!(line(&own), format!("{} Started: docs/own.md", "▶️"));
        let yukis = made(
            &j2,
            "docs/yuki.md",
            Party::Human {
                human: HumanId("yuki".into()),
            },
        );
        assert_eq!(line(&yukis), "➡️ Asked Yuki: docs/yuki.md");
        let a = made(&agent("j1"), "docs/a.md", j2.clone());
        assert_eq!(
            line(&by_j2(&a.id, TaskAct::Claimed)),
            format!("{} Started: docs/a.md", "▶️")
        );
        let done = TaskAct::Closed {
            note: None,
            files: Vec::new(),
            decided: false,
            links: Vec::new(),
        };
        assert_eq!(line(&by_j2(&a.id, done)), "✅ Finished: docs/a.md");
        assert_eq!(
            line(&by_j2(&a.id, TaskAct::Reopened { note: None })),
            "🔄 Reopened: docs/a.md"
        );
        let b = made(&agent("j1"), "docs/b.md", j2.clone());
        let failed = TaskAct::Failed {
            note: None,
            files: Vec::new(),
        };
        assert_eq!(line(&by_j2(&b.id, failed)), "❌ Couldn't finish: docs/b.md");
        let c = made(&agent("j1"), "docs/c.md", j2.clone());
        let back = TaskAct::Declined {
            note: None,
            files: Vec::new(),
            dropped: false,
        };
        assert_eq!(line(&by_j2(&c.id, back)), "↩️ Handed back: docs/c.md");
        let d = made(&agent("j1"), "docs/d.md", j2.clone());
        assert_eq!(
            line(&by_j2(&d.id, TaskAct::reassigned(agent("s1")))),
            "➡️ Handed it to Unu - s1: docs/d.md"
        );
        // Anywhere else, named as before.
        assert_eq!(
            moved(
                std::slice::from_ref(&own),
                &t.rows().unwrap(),
                &humans(),
                None
            )[0]
            .line,
            format!("{} Du - j2 started: docs/own.md", "▶️")
        );
    }

    /// **Only that agent goes unnamed** (#1068): in j2's one-to-one, j1's
    /// act still says j1, and a person is named (Yuki: "Ok to name the
    /// person"), as is j2 when it is asked rather than acting.
    #[test]
    fn in_an_agents_one_to_one_another_agent_and_a_person_keep_their_names() {
        let t = store();
        let conv = ConvId("room1".into());
        let j2 = agent("j2");
        let made = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(j2.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("docs/a.md").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let done = t
            .append(
                &made.id,
                &conv,
                Some(agent("j1")),
                TaskAct::Closed {
                    note: None,
                    files: Vec::new(),
                    decided: false,
                    links: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(
            moved(&[done], &t.rows().unwrap(), &humans(), Some(&j2))[0].line,
            "✅ Unu - j1 finished: docs/a.md"
        );
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        let asked = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(yuki),
                verb: Verb::Do,
                pointer: Pointer::new("docs/b.md").unwrap(),
                to: j2.clone(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            moved(
                std::slice::from_ref(&asked),
                &t.rows().unwrap(),
                &humans(),
                Some(&j2)
            )[0]
            .line,
            "➡️ Yuki asked Du - j2: docs/b.md"
        );
    }

    /// #689, LLD §8.1: asked of another person's agent, it waits for that
    /// person's OK; their yes is 👍.
    #[test]
    fn an_ask_of_another_persons_agent_waits_for_their_ok() {
        let asked = made_for_asked(&agent("j1"));
        let line = moved_line(&[(agent("s1"), asked.clone())]).unwrap();
        assert_eq!(
            line,
            "✋ Unu - s1 asked Unu - j1: write the plan · waiting for Yuki's OK"
        );
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        let allowed = moved_line(&[
            (agent("s1"), asked.clone()),
            (yuki.clone(), TaskAct::Allowed { note: None }),
        ])
        .unwrap();
        assert_eq!(allowed, "👍 Yuki said yes: write the plan");
        let withdrawn =
            moved_line(&[(agent("s1"), asked), (yuki, TaskAct::cancelled(None))]).unwrap();
        assert_eq!(withdrawn, "🗑️ Yuki deleted: write the plan");
    }

    /// **The bug a person spotted on the live card: `20710d`.** That is today
    /// minus 1970 -- the card was handed `last_moved`, a sequence number, and
    /// rendered it as a unix timestamp. Both are u64, so only a reader caught it.
    #[test]
    fn the_card_gets_a_clock_and_not_a_sequence_number() {
        let t = store();
        let tr = t
            .create(vilago_core::NewRow {
                conv: ConvId("room1".into()),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("~/src/vilago").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let rows = t.rows().unwrap();
        let b = row_for(&rows[0], &humans());
        assert_eq!(b.updated_at, tr.at, "the transition's own clock");
        assert!(
            b.updated_at > 1_600_000_000,
            "a plausible unix timestamp, not a seq: got {}",
            b.updated_at
        );
        assert_ne!(
            u64::from(b.updated_at == rows[0].last_moved),
            1,
            "seq {} and clock {} must not be the same number in a fresh store, \
             or this test cannot tell them apart",
            rows[0].last_moved,
            b.updated_at
        );
    }

    #[test]
    fn nothing_moved_is_no_line_at_all() {
        assert!(moved(&[], &[], &humans(), None).is_empty());
    }

    /// **Every move gets its own line, and its own message.** This used to
    /// collapse past three -- "4 tasks moved" -- because dc-core OVERWRITES
    /// consecutive info messages from the same app, so a burst left one line
    /// visible and a count was the only way to say that more had happened. A
    /// count says nothing at all, and it ate the news when six rows were
    /// raised in one turn.
    ///
    /// An update carrying an `href` is exempt from that overwrite, and an href
    /// is the right thing anyway: each message is about one row, so tapping it
    /// should go to that row.
    #[test]
    fn agent_move_keeps_the_info_anchor_and_dates_the_move_in_notes() {
        let t = store();
        let start = t
            .create(vilago_core::NewRow {
                conv: ConvId("crew".into()),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/plan.md").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let rows = t.rows().unwrap();
        let before = moved(&[start], &rows, &humans(), None);
        let tr = t
            .move_to(
                &rows[0],
                &agent("j1"),
                agent("j2"),
                "pick it up",
                Default::default(),
                &humans(),
            )
            .unwrap();
        let at = tr.at;
        let rows = t.rows().unwrap();
        let after = moved(&[tr], &rows, &humans(), None);
        assert_eq!(before[0].anchor, after[0].anchor);
        assert_eq!(after[0].anchor, row_anchor(&rows[0].id));
        let card = serde_json::to_value(row_for(&rows[0], &humans())).unwrap();
        assert_eq!(card["lines"][0]["moved"], at);
        assert_eq!(card["handedBy"]["at"], at);
    }

    #[test]
    fn every_move_is_its_own_line_with_its_own_anchor() {
        let t = store();
        let conv = ConvId("room1".into());
        let batch: Vec<_> = (0..4)
            .map(|_| {
                t.create(vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(agent("j2")),
                    verb: Verb::Do,
                    pointer: Pointer::new("docs/plan.md").unwrap(),
                    to: agent("j2"),
                    ..Default::default()
                })
                .unwrap()
            })
            .collect();
        let out = moved(&batch, &t.rows().unwrap(), &humans(), None);
        assert_eq!(out.len(), 4, "four rows moved, four lines: {out:?}");
        for m in &out {
            assert!(m.line.starts_with("▶️"), "{m:?}");
            assert!(m.line.contains(" j2 started: "), "{m:?}");
            // `#row-<id>` is what the card has resolved since n-way #899: it
            // scrolls the row into view and outlines it.
            assert!(
                m.anchor.starts_with("index.html#row-t"),
                "each line must point at its own row: {m:?}"
            );
        }
        let anchors: std::collections::BTreeSet<&str> =
            out.iter().map(|m| m.anchor.as_str()).collect();
        assert_eq!(anchors.len(), 4, "one anchor each, not four of the same");
    }

    /// **A card knows its viewer by the hash dc-core gives it** (#532), not
    /// by an address. `self_addr` is dc-core's formula, pinned to a value
    /// computed outside it; a hermetic test in the harness checks it against a
    /// real account's `selfAddr`.
    #[test]
    fn a_card_knows_a_person_by_the_hash_of_their_key_and_its_message_id() {
        let fp = "0123456789ABCDEF0123456789ABCDEF01234567";
        let mid = "Mr.abc123@example.org";
        assert_eq!(
            self_addr(fp, mid),
            "c7acf17eb8bedf50c84f3ebf9ddae300ed9bdb17ce2108f9b82577d73ecddddf"
        );
        let t = store();
        t.create(vilago_core::NewRow {
            conv: ConvId("room1".into()),
            by: Some(agent("j2")),
            verb: Verb::Decide,
            pointer: Pointer::new("#42").unwrap(),
            to: Party::Human {
                human: HumanId("yuki".into()),
            },
            ..Default::default()
        })
        .unwrap();
        let rows = t.rows().unwrap();
        let people = people(&rows, mid, |h| {
            assert_eq!(h.0, "yuki", "only people are looked up, not agents");
            vec![fp.to_string()]
        });
        assert_eq!(
            people,
            People::from([("yuki".to_string(), vec![self_addr(fp, mid)])])
        );
        let f = facts(&rows, &humans(), None, &people, &Rooms::new(), None);
        assert_eq!(f["people"]["yuki"][0], self_addr(fp, mid));
        assert_eq!(f["rows"][0]["to"], "yuki", "the token, for acts");
        let text = f.to_string();
        assert!(
            !text.contains("yuki@x") && !text.contains("j2@x"),
            "no address reaches the card: {text}"
        );
    }

    /// A person with no key recorded has no entry, so no row is theirs on the
    /// card, rather than a row being matched by something else.
    #[test]
    fn a_person_with_no_key_has_no_entry() {
        let t = store();
        t.create(vilago_core::NewRow {
            conv: ConvId("room1".into()),
            by: Some(agent("j2")),
            verb: Verb::Decide,
            pointer: Pointer::new("#42").unwrap(),
            to: Party::Human {
                human: HumanId("yuki".into()),
            },
            ..Default::default()
        })
        .unwrap();
        assert!(people(&t.rows().unwrap(), "m", |_| Vec::new()).is_empty());
    }

    #[test]
    fn its_name_is_its_title_and_version() {
        assert_eq!(name(), format!("Vilago v{VERSION}"));
        let page = index_html();
        assert!(
            page.contains(&format!("<title>{}</title>", name())),
            "the page's <title> is not {:?}",
            name()
        );
    }

    /// Cards from before v0.05 read the notice from warn alone.
    #[test]
    fn the_replaced_notice_reaches_cards_that_only_read_warn() {
        assert_eq!(
            replaced(),
            json!({"type": "facts", "v": 0, "replaced": true, "rows": [],
                "warn": "This copy stopped updating. Close it and open the newest Vilago below."})
        );
    }

    /// **Every name a tasks card has shipped under is recognised**, and
    /// nothing else: the harness re-sends facts to an arriving card by this.
    #[test]
    fn a_tasks_card_of_any_version_is_recognised_by_its_name() {
        assert!(is_board_name(name()));
        for n in [
            "Vilago",
            "Vilago v0.01",
            "Vilago v0.02",
            "Board",
            "Board v0.01",
            "Board v1.12",
            "Board v1.73",
            "Board v1.74",
            "Tasks",
            "Tasks v0.05",
            "Tasks v1.12",
        ] {
            assert!(is_board_name(n), "{n}");
        }
        for n in [
            "",
            "tasks",
            "board",
            "Tasks v",
            "Board v",
            "Vilago v",
            "Tasks vx",
            "Board vx",
            "Vilago vx",
            "Vilago v0.01 beta",
            "Tasks v0.05 beta",
            "Agent Config v0.01",
        ] {
            assert!(!is_board_name(n), "{n}");
        }
    }

    /// **A card from before the restart is told a number it reads as newer**
    /// (#2143; Yuki, 3 Dec: "a new name starts at 0.01"). Every card that is
    /// already in a chat decides whether the app it is told of is newer by the
    /// first `v<major>.<minor>` in its name, as numbers, so "Vilago v0.01"
    /// would read as older than its own "Board v1.73" and its out-of-date
    /// notice, and the Update button, would never show. So each card is told
    /// by its own recorded name: a Vilago card gets the whole name, and any
    /// other gets a number past every Board card there is, with the real name
    /// after it. The harness itself compares by whole name, never by number.
    #[test]
    fn a_card_of_the_old_name_is_told_a_number_it_reads_as_newer() {
        // The rule the cards in chats carry (53-wire.js, `appNumber`).
        fn old_number(name: &str) -> Option<(u32, u32)> {
            let at = name
                .match_indices('v')
                .find(|(i, _)| {
                    let t = &name[i + 1..];
                    let major: String = t.chars().take_while(char::is_ascii_digit).collect();
                    !major.is_empty() && t[major.len()..].starts_with('.') && {
                        let m = &t[major.len() + 1..];
                        m.starts_with(|c: char| c.is_ascii_digit())
                    }
                })?
                .0;
            let t = &name[at + 1..];
            let (major, rest) = t.split_once('.')?;
            let minor: String = rest.chars().take_while(char::is_ascii_digit).collect();
            Some((major.parse().ok()?, minor.parse().ok()?))
        }
        for recorded in [
            "Board v1.74",
            "Board v1.73",
            "Board v1.12",
            "Board v0.01",
            "Tasks v0.31",
            "Tasks v1.12",
        ] {
            let told = app_for(recorded);
            assert!(
                old_number(&told) > old_number(recorded),
                "{recorded} is told {told:?}, which it does not read as newer"
            );
            assert!(told.ends_with(name()), "{told:?} names the real app");
            assert_ne!(told, name(), "{recorded} is not told the bare name");
        }
        // The number is past every version the Board ever shipped, and only
        // the last SHIPPED entry is Vilago's.
        let told = old_number(&app_for("Board v1.74")).unwrap();
        for (v, _) in &SHIPPED[..SHIPPED.len() - 1] {
            let (major, minor) = v.split_once('.').unwrap();
            let shipped = (major.parse::<u32>().unwrap(), minor.parse::<u32>().unwrap());
            assert!(told > shipped, "{v}");
        }
        // A Vilago card, of this version or an earlier one, is told the name.
        assert_eq!(app_for(name()), name());
        assert_eq!(app_for("Vilago v0.00"), name());
    }

    /// Each version and the hash of what it shipped as: the page, the
    /// manifest and the icon, each with its length first. Append only.
    ///
    /// **The page as it ships** (`as_shipped`) from v0.32 on (deploy's review
    /// of #1143): a comment changes nothing a chat receives, so it needs no
    /// new version, and a change to `as_shipped` does. Up to v0.31 the page
    /// shipped as written, and was hashed so.
    const SHIPPED: &[(&str, &str)] = &[
        (
            "0.05",
            "d86a8e908eacf364e5d531de310d0a8b4112f47781b6dd4fbdb3e7fec3d51fb5",
        ),
        (
            "0.06",
            "fbd9355f5f46c69238b473ca88d1832b4d3b4b8a5c4b79b5f9144bf7baa43fcb",
        ),
        (
            "0.07",
            "46be30c8911f48946eda09660c8f356904299153e1791d642dbdc176e2d55b34",
        ),
        (
            "0.08",
            "07ca2572f32f57063c4f551d2a87189b9453d5a8d759252c86bd0c58e32fda1a",
        ),
        (
            "0.09",
            "3a09e0569a0ee182a7395e64f0ac34a7eb2f72cd873a7716cffd69add06d95f7",
        ),
        (
            "0.10",
            "5957a9d769a013df887302ebd471ef1eef6f70dab4db863e46ec05b55e65fd3f",
        ),
        (
            "0.11",
            "ea72ce38f4f59b9c14cf2b793cc8de97cca088fc8473bd49018a1e98405d75b9",
        ),
        (
            "0.12",
            "39bd78118d8fb268e70ff92b01f4b83d900e92e744bd74ab7224b7db22359283",
        ),
        (
            "0.13",
            "097867995ab0c5e298f5fc9b42ab8b4ef9617fe31d090940a64d9f8821529811",
        ),
        (
            "0.14",
            "3418ea87bc8115c8990e566dc09900cec1753801ccc87a188d1a6aa4dcc6c5c9",
        ),
        (
            "0.15",
            "b0619eb15346f5fa1bf8e808175bed681bfe3ac5cd147f03717dbfbb81410d44",
        ),
        (
            "0.16",
            "9ede9a01c3e41614298c27525b1e6d280be4762a604da14f4fe5f6d379501580",
        ),
        (
            "0.17",
            "a010835d8c21298b22797af761dd805478e08e53b8b2bc45fce9c1857aa17081",
        ),
        (
            "0.18",
            "027ffd911381ab7ec640f6feecdb2a6427f6228a02fe747d9a5ad718a7df8d4a",
        ),
        (
            "0.19",
            "41afc8d87e65c285348e7982e249c8d2740ec7bc0a0b373c13bb0cf2d77112c5",
        ),
        (
            "0.20",
            "9a2f2cf59ec6393ddce1e2574f40cf9729bf81ad4a918a7d33bc8913f8a19ad1",
        ),
        (
            "0.21",
            "963c41fb48eee026144304d3295b3c3661ed4a67ce4823aa804f59793b75868c",
        ),
        (
            "0.22",
            "ec4481f6d0721b660b0a23f4afaa36d5a15aacaaac5fda233ed8c13a0c560724",
        ),
        (
            "0.23",
            "6312599aaa0c55be32e35b2ac85f95fcc7d40bb6eb36115c77ecb5aedecd611f",
        ),
        (
            "0.24",
            "d3871c657f566ac807058675c501df3257fee460f869e62d65e204d58b7577ba",
        ),
        (
            "0.25",
            "b418d0eded21aa7cba3e781af3e6076e6ae1f21b1a2aa9ae6a5ebbc85d22e426",
        ),
        (
            "0.26",
            "3ce1f35acc6345629714ebc0cfe72586c781edd496dc95d80ed462b991941ae1",
        ),
        (
            "0.27",
            "4f7a925a41c255795da4a0f25f16b8bbb63521d224bd4552e6fb81b9a63b7daf",
        ),
        (
            "0.28",
            "4df0f9a3cc36db7824c6612230432e73404c2f565022f033ab0ab5f0eac7b255",
        ),
        (
            "0.29",
            "69fa440dfa8d7ee35cd3231fbd07abf953afff4f0c625e8f1aa84d1d33d87b17",
        ),
        (
            "0.30",
            "3b1edc1ee5c5a7739ccf30539c3e5ea7db747ed376e6159b3d6ac1c65f829a74",
        ),
        (
            "0.31",
            "f636ac988daf998f61de56407e59c16553e3a303a920835d3c5367186bc3fd46",
        ),
        // **Board restarts the numbering** (#932): the card was Tasks up to
        // v0.31 above, and is Board from v0.01. Cards are recorded and
        // compared by their whole name, so the numbers cannot collide.
        (
            "0.01",
            "92539e6d02e83067734d097c599a76eca2ce126b09fdf64772ccac2d2accaa8d",
        ),
        (
            "0.02",
            "352f387c7e371733b04d07888f1c7d19df38bac53103a18e25ec9405a634fbc2",
        ),
        (
            "0.03",
            "303827bb38a7d63948e1523a53da8ae798f7064b39ef4988c25cc7042c84f0a3",
        ),
        (
            "0.04",
            "249c71a864983526cff438095e98540f00e1f7b275c57ab8384ef69eacda65da",
        ),
        (
            "0.05",
            "9b98152bf9c16f37cf5a2b67555c790f24d1c906414110ed180655d5b2dc69b1",
        ),
        (
            "0.06",
            "0f5dce7aeef230e73422fdc01fd1e22375bdc77a95915c6d37200c7c2f30a102",
        ),
        (
            "0.07",
            "d5bd116d1b84d62dcf6d4d44a582c80308a0fbdd22610b9177a0991671f5d9b0",
        ),
        (
            "0.08",
            "e2b1b88fa8434b2c76514d543ac47c11cd3d22205105aad3c8c84eb9e048994f",
        ),
        (
            "0.09",
            "1c361b5f760fdca378d3956c027f8c88c001a821a137472d0f4bee5c4fab0bc1",
        ),
        (
            "0.10",
            "b61ecfe0d7227f12ac702c901c8fdfbdc368786da6c1314eebe4c7d929a53fbd",
        ),
        (
            "0.11",
            "d764e1919545bce57c3e9241ad32a8a890ccf97530944c17977eaea0a0c521ff",
        ),
        (
            "0.12",
            "3c422ca7052a7eb6212bc78d7ce47d087e968449992bce84d82a91615cc752d5",
        ),
        (
            "0.13",
            "16019d202ebcf36a4d709e970b649733732cf6320c41f28483fc206c2adbc7e3",
        ),
        (
            "0.14",
            "f79a1a78c5a60bcf85199db7baad6a73da34957cc050c4baa427abf0050c3211",
        ),
        (
            "0.15",
            "dbf506fe62af135faad9aa331918a3f35075ec2f27b6a562f8b2d59cbd052ba1",
        ),
        (
            "0.16",
            "96490acdbcb9e86642105adf9474f43df24030b9434d18096d44bfe3d70743b9",
        ),
        (
            "0.17",
            "bc88bfc7a359abcb9103f59be6ebab72c0068c2553af96f63336a81bb8fedce4",
        ),
        (
            "0.18",
            "2ee76f729017b6c5c2d0b08c900d249f47ab34805b355768a00e12837e0e9148",
        ),
        (
            "0.19",
            "900b259e4106f9f4ad2413d885c5796788c3822403ed6db50ca75f8a085c7f86",
        ),
        (
            "0.20",
            "c1ef5053e172164c06ae70ac64a581f8cb0b4166f0f10da819fab19e09e58999",
        ),
        (
            "0.21",
            "a65e1b6987c5416c31b0c93d0e65036190a7b513c793ab151d1aadd47514e642",
        ),
        (
            "0.22",
            "1fb7bb31f197ae85779ff7d096fdc1624e1f8861b21d03713edc3cb05dc646f1",
        ),
        (
            "0.23",
            "1ca4ac1c517ab176fc361606a1285d39b57929fe79496464aa381eb191817643",
        ),
        (
            "0.24",
            "f3ede447fb91b37293a5acdebd28d17e8ae51fd3c7e02287502cf00e70b6fe9e",
        ),
        (
            "0.25",
            "85625dcb78ed9637ffd86eed39cb17df21692c2e28ff6289e2a7543d406ac046",
        ),
        (
            "0.26",
            "f5d894fdc39b4c68d960311ac1460de29494484e0badf2fae37f3a76f484fa0c",
        ),
        (
            "0.27",
            "7e398bd3f106cd2e1c7777b7e3d9bc45db09c4e564943327acc2a447a90c51a8",
        ),
        (
            "0.28",
            "5e1956e762135f063b7f88222ebdede5a4357eafdd2d44cc9595e96d18267617",
        ),
        (
            "0.29",
            "7d4ab281d1c3ed107ba21153ce91167e02cbdd1cb109c232a36a8ac232308f65",
        ),
        (
            "0.30",
            "022b0c937ad0e83b1537cf9a818dc0853607a8200170af11f96e105d457151b6",
        ),
        (
            "0.31",
            "56d6af2ada7f7ac5225a4f95566a187180f0fc09d13d3ac6b873159a0f69d598",
        ),
        (
            "0.32",
            "ddf6619b4d6c1a67e68cd4240eb56aaf53274522b8c246589b22186b725d9d71",
        ),
        (
            "0.33",
            "a5169854e62b783c177a5634b9d29b76831a15a832a46dbe5c2576ef3ffc7c3a",
        ),
        (
            "0.34",
            "c8a0b6adb782388c5aa11589e82127b987d1d7cc2bc3bce0f21508c3237387cf",
        ),
        (
            "0.35",
            "2b9c22f9749a8a6c907ff4ba287a0a08b2a5c15b9587dd78f40e7533b43193bb",
        ),
        (
            "0.36",
            "e017bafe706bde902e9ad7a7194458c0d20a77f98c7d9ac091d451ed0f5f0325",
        ),
        (
            "0.37",
            "b846d8ec784c201e3ec69b6e6fcf24c05441a37f3c8b165442dc55e879b758c0",
        ),
        (
            "0.38",
            "70d74d3ee23aa2bde8ba038b1489c291292287b8d03d6b4d2992625375ac71f5",
        ),
        (
            "0.39",
            "f75717cdbf7da5ab4634cd844d2214203205feced12e3ffc8194a1ca1d8fd5a3",
        ),
        (
            "0.40",
            "72181a836121c9a4574ce8e9c49d61af2df5cbdfc81bc0818a2afdcb7b024145",
        ),
        (
            "0.41",
            "1c94f0811b14efa94d574a274e194af3a24d3380b9f27a0bdd8099f22a545094",
        ),
        (
            "0.42",
            "f978b819c973ae0565b9cc39bfc383cf4566df575d1666333674ec36e5fc2b86",
        ),
        (
            "0.43",
            "1b5bdf108a562f5568aed371b481bddc80046ffc2c8b4e3168c87505f3ab110b",
        ),
        (
            "0.44",
            "081e4cea73e9637d0a4e3293240dbd2ec84299293889ca4435dc032584bfac10",
        ),
        (
            "0.45",
            "b4a08e8f42baed0b27afce1a6a80f94cffd3ae1e4515bfd7ae91418952b1dccc",
        ),
        (
            "0.46",
            "4edf8cc6f356142288135e3974f09fd04f6869341b0e81c21dcba7b2e3ea7855",
        ),
        (
            "0.47",
            "70b05eb4f59507f5ad6bb07b08d3806270f05f52b55636116bb9f70be8c33277",
        ),
        (
            "0.48",
            "1d11ad58813510c385475a4204fe70f0029e72ed07d0469529ea4bfe2bdf62b5",
        ),
        (
            "0.49",
            "adee0dfcaa4d8d41ce0111789e525ff5f6f7bbe84422f61f2afcd710f7e90452",
        ),
        (
            "0.50",
            "683932ff18eaf368c726e6991bac39f06c0fc2c43f9fe129af27477fc403c66d",
        ),
        (
            "0.51",
            "25dfd3fb8528706e023541dad75658ebb2a57112e8654ef0c4c7e25192d28247",
        ),
        (
            "0.52",
            "6ef670a115e4437e7b8a3baef9a6f17cb672314d55af73b6aefc2dd3d1b250ca",
        ),
        (
            "0.53",
            "5b4459e218cdcbee3ecb1e87d1aec0e70bb9d234dcf53d1ba0eecd7c5bdd1b08",
        ),
        (
            "0.54",
            "a0b06a0894c86b8972a45f8ad2fa543a578a94ccbbd6a4cad2f1498a90a24650",
        ),
        (
            "0.55",
            "74c5486bd56d21b1b59dd6978eb118457685e152314389a0193c5820796ee451",
        ),
        (
            "0.56",
            "1c6515d3dd92bf366eed05195f23e78609b8d4f5f58bc185685ec54b770a5847",
        ),
        (
            "0.57",
            "cac3a3a94b02a53b76dbe1907dde9bc51bc3c5b9238f69ca833dbc9717173abd",
        ),
        (
            "0.58",
            "3627cb74225cdab08e4f33c80569926a4eee5b5890ada7aa59a1b8ebfcecda00",
        ),
        (
            "0.59",
            "99647bfb11d526b691e99a6740d09f2ff9eaf670d2b86312d014d2ac50f71108",
        ),
        (
            "0.60",
            "bc12ecaed9faa77e8c556ee69be17ed2be9af4e1687d1c4889e8e6e2cadf8ee4",
        ),
        (
            "0.61",
            "0f4a5c7beae29ed542373243f5eaf08326a1d5f4174f100dc083e1ac8b51b7d1",
        ),
        (
            "0.62",
            "680c6ec1fa4b2e7b179af6ed0d0935029032bf45ed30be2e3e740fd30c8af08c",
        ),
        (
            "0.63",
            "0b6cd7a559b063a3ca5701d49dbc7b72b9d19a9ed01a4d179fa0c86a925814a3",
        ),
        (
            "0.64",
            "ff12d42563ee303f21cfa7cdc32d69ecd5e4c9cac3ba52b68b2d82186c35d602",
        ),
        (
            "0.65",
            "41373efb688b8940ca95611b3ab3733be8b0dbc5b934559058e67f2b67d57d9c",
        ),
        (
            "0.66",
            "dfe30146b4802672d615a82e9bcfb6d7cf2ab37cf07773f18ac1ed472fd5916f",
        ),
        (
            "0.67",
            "d584b2c9e2c49c29d21ea9ba71cdbbe31784dc3c898f4020f1c2d888ff1c6a7b",
        ),
        (
            "0.68",
            "9d1909c292fe38dddf923ae08c1963de854f80b8d6042f71009efbe7eb5d3f27",
        ),
        (
            "0.69",
            "9d1fbb4931e1f223fb76fef7e0052524c3c16d1085624b07a7c0777772908e20",
        ),
        (
            "0.70",
            "8512fd477ba5c81d579f1de08988a188a189d2b26f1499bc84663f84ba1616e1",
        ),
        (
            "0.71",
            "eda6ac830de2496e6462bbc2cd5f2d6b42690f0ee3f5230263c99c39f7e3448f",
        ),
        (
            "0.72",
            "e0f58db4b8d247f7e744ea807d3811219b86b9eb73f98a13981c856228c4227c",
        ),
        (
            "0.73",
            "4843ba9422357d131c1ea37796dba7d705cb8cb7e16f69699d74da057dc9ec55",
        ),
        (
            "0.74",
            "c30cda30fcc3807f1fb6b26f77da8b517c93da62dd9b9836a4d6e86727075735",
        ),
        (
            "0.75",
            "8ae1fdaa771b715362429d7bf99b3b19da950f793617134cece2928a3d267379",
        ),
        (
            "0.76",
            "9b4a36eda09d416dec9a0cf740da31b0d462c58da11a9c4616e2c3c79dc0cb23",
        ),
        (
            "0.77",
            "16d8892844573b7c0e8e2e576fb513843e5c8aaaef5bcf766531e00664a49b59",
        ),
        (
            "0.78",
            "445bba57ff259f690f04d2e308ad897cef1bfb329b18295a0bc9d4dfb898f4a3",
        ),
        (
            "0.79",
            "8b78c323dfa3b00aa443909abb1923477bc596bebe8d7134c7a86b9589b5aa8e",
        ),
        (
            "0.80",
            "cc3f059336691913e7d29b24541492c2b72cca0d5ad9cf48abadcd02b9825e15",
        ),
        (
            "0.81",
            "03967ee81b62e93ac968e2f976cceb8dd5aa143c6c8a8b28df3b5c5d4a896d90",
        ),
        (
            "0.82",
            "a731eed2c7f9d93157a7feb9df755d7ba52fb37f5a6ec28b2d97b5074541cf6f",
        ),
        (
            "0.83",
            "84882173a602206f32793acf27d580867bf3a727fe41ac59060bde13e9cc4e04",
        ),
        (
            "0.84",
            "0a2a5f39ca6dc5fdaa015938fa8903a537d2ef12b769089867df98e1ec98f404",
        ),
        (
            "0.85",
            "3a578527bad404ea53e7f31a55ffff58ce616c8bb10fc668fdfd3dbef556e726",
        ),
        (
            "0.86",
            "cfd14d1d49feea9f4c91d1a4ee57e042fbd62492151568995664a424730cae22",
        ),
        (
            "0.87",
            "314889d9a4fbf4804dfbc952bdd1211830614f1780963f79792866044844140d",
        ),
        (
            "0.88",
            "69aaff61a268947796eb0646060b58bb0f4aa98839ad1f506d886f994c1215ca",
        ),
        (
            "0.89",
            "00594b282795d53c541d7d2d77dead970cb3a13df76539f415cdd4073ab2bd8c",
        ),
        (
            "0.90",
            "cf2fdf2e2834b1319d3bdee4d252dc36fc4e474e01bf5ede26c9883c14a634f4",
        ),
        (
            "0.91",
            "46d3a72bf6bf324198903908b54d12768d594c79968b9a1ed50720dc320b1632",
        ),
        (
            "0.92",
            "5a9df0190787152bb47a8591b63974fa008ad920f865a795b7a97685b8fb2d83",
        ),
        (
            "0.93",
            "c9a55d0212a04da7f9113953e6c1ff219b40f86558b39047e1700926884188b9",
        ),
        (
            "0.94",
            "342df38252ecc0251f9fe878063a4d79224fccbc4f607f464741d00273f55850",
        ),
        (
            "0.95",
            "e50b1c530c69509ea224fcdda0df7fe30aafa42f5c439639f2da900b64df0668",
        ),
        (
            "0.96",
            "9ea9073a35ae2aae6630f39eddfe62953c590be854c567c3f0467c19bd7e3484",
        ),
        (
            "0.97",
            "70acb54d823a21bd0b9b0e3d536dfb22d4fde7f10f1c4d93b5f937aef29fb978",
        ),
        (
            "0.98",
            "02c3fcd4505e2b64be8363a8cecbe6436442e1a6de1e3286585a386ccde5663d",
        ),
        (
            "0.99",
            "e719298105089e68f5eb0507698790335526f62b6d6773a0019244185bb750f7",
        ),
        (
            "1.00",
            "162b9e857490341a17efb18a8ad611b7f0336573a4adda742dd49693c3845bb1",
        ),
        (
            "1.01",
            "a9e880b68b778c01b7ea81629153eb225f0b9dcc61604e6765317a7157245bd2",
        ),
        (
            "1.02",
            "b22df3ef7fb763cf1f86e979fa2bea5f4f1aeb0c2711e5cb951eb05a84d862f3",
        ),
        (
            "1.03",
            "d04fe01ab749e2fca8117ac0a3a3f3fea8457250be5fad2c502f7dfa87c0314b",
        ),
        (
            "1.04",
            "86a978a7bd3203274d7c359b11a793ebc8c75346b713951c2e935aedf2cfeb10",
        ),
        (
            "1.05",
            "4b2fe6b18fc5e1fdaae72bdf2bdcdf99d071dd1ac54d111dbcb5f9b0fcdc8502",
        ),
        (
            "1.06",
            "2524b690df4ec511246e35bcd26c6bff02b7d4a2e6b63968c7d52edb46b0722b",
        ),
        (
            "1.07",
            "f9c09ef5578a07af06629246f7394c9ff1a4fc7b759a05b0b185e49aa6fae308",
        ),
        (
            "1.08",
            "85df5d4dc8c0f7eebc6fe93953f3a95a396a0f3229ff1f8c8692df444a9326ae",
        ),
        (
            "1.09",
            "67d550f9d2fafa61fab7b98a25a3fea6c8467e97a8af2f626edd9ba5a321cc17",
        ),
        (
            "1.10",
            "c27688317ee9339f3d8d6e1847a1ec8b676da2c8efe63b40a936765be88de0e4",
        ),
        (
            "1.11",
            "29deb3ea4e54de90324cfc8e0184e60d7af560f58625062d2c4677f6d13f9f89",
        ),
        (
            "1.12",
            "da4c41f0290bec5fb734412dfd3c294eb552e7b90a1f88b756f98aac60f7d0d8",
        ),
        (
            "1.13",
            "6f0c04539a602213df36e321690f80dc8a5faa283fb8b6b803d3c97e2c815759",
        ),
        (
            "1.14",
            "4346a04e0ad725f7474013dfc274faa677becffe050502eff2092024f85f8e2d",
        ),
        (
            "1.15",
            "7eab84ac91415afabb66922248a598dc5a791145146d94576a9eeb16bc6c419b",
        ),
        (
            "1.16",
            "f82e581853a7dde7a63fb8d8be8e2abcd1fdd30eb3667a2af449f9a3a999da44",
        ),
        (
            "1.17",
            "c9be134e3a6f5f4cf5b642d4d8c4fd40dfcd53c588c71b2c5e8a84036ea800fa",
        ),
        (
            "1.18",
            "adfff3058cdf8b430a13428e92ffef284e0e25039c6e6cfab2b76cd034cb4b24",
        ),
        (
            "1.19",
            "24abd17d88eb99a9ae5bbff181ece319bb37f97cf7b84e72c2c555bc38e22e11",
        ),
        (
            "1.20",
            "6dcddd1238deba4c12b3a6e393ecbc7a8fc36447bbde6d0da26207c9294a61d2",
        ),
        (
            "1.21",
            "63a9217344e757d932aa2d85f6ea5b13532cc91c97a7031a31f396f0c5e679c6",
        ),
        (
            "1.22",
            "3519ac70dd3e25f2e9155ed9aaf38047867ea2c10de8bf147282fb9413f38d06",
        ),
        (
            "1.23",
            "0417c0f71d0a71d3c6bd47c29611388fea5b5148b03c602716afcc05a79eeceb",
        ),
        (
            "1.24",
            "93d832e3b2e2cf6368ad186bbb19c48a4f0870a809d61fc99a2ccf30e93c34bd",
        ),
        (
            "1.25",
            "0a089a652ecd0fc0b63cc446ec705eab3357b673786a83b535e481cdedfc3881",
        ),
        (
            "1.26",
            "3ff0b04b3f9330672bb39e28be1d153615f5af17837dbf07e8529194409d263f",
        ),
        (
            "1.27",
            "551f061b0d8bc4c074bdf358309adce2aab455c909f25f082a8c5dd45e8f987e",
        ),
        (
            "1.28",
            "bf4cd8b3246d833c40b4332540b39374d23fc11cf020eecd4a6f966a700326a8",
        ),
        (
            "1.29",
            "e141f90373fc66068f75d8be3b61749289587ec632758d9dd74d9b9baba504a6",
        ),
        (
            "1.30",
            "a8c153786d2f85adaee17b7270f0ffadc563248cbe9a5acf18a17633ae2b3c4f",
        ),
        (
            "1.31",
            "45348b83b360eaf6fb21a18c2ea722dac1175ea1271431f83df02c249b468a11",
        ),
        (
            "1.32",
            "75840a1562391061bd30d53dabe2618b88859d5ad052a2ff527c089be95f34d1",
        ),
        (
            "1.33",
            "044f82e41167c7bfa35a7349e48ad7731d92ea747525bb17697278fb47bca965",
        ),
        (
            "1.34",
            "e75d9e2e79b77139d7bc0e2da60aeaa3e095140d07ee2cc30a012f7f4679cf23",
        ),
        (
            "1.35",
            "4c7a7c719dfd115399a0eb9039a98d91c88ae924eab31c6013b0bc6862f4fd8a",
        ),
        (
            "1.36",
            "bed05fcb11477ec636388282a1efd908f45f9f5bc017f9b4674a3d354863e5ce",
        ),
        (
            "1.37",
            "bc2c73578516d499df2b10db1e1a655bff8fcc45665dfad28eae3b936a147490",
        ),
        (
            "1.38",
            "a1514debefcbcf7dcce0f29b3c5e32054258a54cbec571bc269a80c3a250ba10",
        ),
        (
            "1.39",
            "98a62dbf05477cdd28bfb31f7942ac48feb6c02bb1ca4a3e687a1aa59a205a10",
        ),
        (
            "1.40",
            "0c7ad4840b894ad175dea6949496b841614d363f841d4589a8dc64702d7276a9",
        ),
        (
            "1.41",
            "65d845311894da2200c48756c6b999c81e6f9db47813673ef72f9b80a83bd569",
        ),
        (
            "1.42",
            "ecf7ba4b7a096604db44871cd1e9b2c0eeb0d6038bcecd946fdaf6289dd48580",
        ),
        (
            "1.43",
            "e6952e60aa349fc5696cf7a04fcdb32501c9077d6959f944259a47d84589397a",
        ),
        (
            "1.44",
            "da8684283d292415faab58074a95538c385100886af3411d77d2117375cc33be",
        ),
        (
            "1.45",
            "ccdae891c0e00264ddc09d3c15e1f3e0b584c92d838bba101147937543388723",
        ),
        (
            "1.46",
            "0c79bfa63532a7b1692b5bcddcdfe4a6347708c25beb3ac7104dd1ab133a8668",
        ),
        (
            "1.47",
            "072776e65ad958a2967fcb10131d5209efaaa72e91bebb24579678ea644959eb",
        ),
        (
            "1.48",
            "90cc60974b08e46fa77f242ed8e528a65cb944c45dc820f8f67d5150b312a0ff",
        ),
        (
            "1.49",
            "705bf25dc4e09c72c7695562b02752cf795dd823893b0c23238ea52a311f76be",
        ),
        (
            "1.50",
            "7c0ec4062620e28a769cb35f3f690e49f46437057071331ecdd193b4ab2f6367",
        ),
        (
            "1.51",
            "6739921dffe866f3c06c1e4eedaca3227dbe760817911e7f14ee046fff2a4da9",
        ),
        (
            "1.52",
            "f88556d44bec836f78085267efd04c4131f7fafe81fb926f65b44694adc66b66",
        ),
        (
            "1.53",
            "e3dad3b8c21a6505a534331004905111ac5f5cbfb3f0ebe3512fd3eb55c463a3",
        ),
        (
            "1.54",
            "294ce4b278110f22d607349dd0fec710298fd8840ffa5bd5e6a05cb52788cd5c",
        ),
        (
            "1.55",
            "00eaa401392d349a5c03ee4b8359b137e51d737bed7616ba2ecd27ee24b82c7e",
        ),
        (
            "1.56",
            "3bceb422f95d5c72b1d90659867efbeb2b29cde81e5ceb314a34a015656ec8ae",
        ),
        (
            "1.57",
            "0ea32e074c6ad452dfbe6f366b4e35ccc9af049bb1aef13410d9978050fd011f",
        ),
        (
            "1.58",
            "afc69d940393d55be1f1c56ab184647f04639a232ec59df3c9c2d92ce6dcd053",
        ),
        (
            "1.59",
            "a92b61f46213741ead73ebb4c95e4268e5956f9dc46ef659a0c7e7597e385528",
        ),
        (
            "1.60",
            "9bec9ac027c92950cf915492fd5c8216bb5c127249a9e67a7a3a7385e4859977",
        ),
        (
            "1.61",
            "c3af67fc60f1c8da04f3b101519df4983c2f7c423211fabc116d4f7441331b64",
        ),
        (
            "1.62",
            "3ef0e29bf25f4a4610430eef479234bee206eaacf5bfcb823feea630d1efb9d8",
        ),
        (
            "1.63",
            "0b44316f3e93703932444b05e6b6bd827b98bcd3fede3edbb9a6fe5b3d84de5d",
        ),
        (
            "1.64",
            "a630466d63d52eb15ee7d89d4ac3e80ec6707fd2eb28de27d3224bc3b340749f",
        ),
        (
            "1.65",
            "523ca4c9cc3a14832d811aab9f5bab1923b52ad4a47e761564edbe7ea33eba1b",
        ),
        (
            "1.66",
            "f42c4a929ee5817d8ddd32c2ea98f13d2a6aac446e361d53f44b2947342e0cbc",
        ),
        // **Tags** (#2086): a tag and an untag are the note's rule.
        (
            "1.67",
            "4c4f38869a16570d79f7d81812292fc5d9c98180a1369162e2767b734de4b649",
        ),
        (
            "1.69",
            "3eee382ba4b26217b4031395babff07cb7977a9c9cc698e591ca42a52ee4a7cd",
        ),
        (
            "1.70",
            "b306a832639e9cb03f5be2ff2fbe4d09b74e41295d73c8a1434997389955c63a",
        ),
        // **Signing key for every person** (#2112 decision 5).
        (
            "1.71",
            "1fde94a183a0075beadd4bb620bae02db66fe0fef7b2fc120fd937184708f17e",
        ),
        // **Setup says "Choose your AI" with no AI yet** (#2123).
        (
            "1.72",
            "508506c0b8a2cd324db2a27d7964eff348f0cef7a570ad7f2584ba081eda4515",
        ),
        // **AWS's calls by operation, and its default region changed alone**
        // (#1935 section 3, step 3).
        (
            "1.73",
            "b93f2b2b591c9e334c91b0e084851f02f7a56cfa48e569fefe1a93128c958fca",
        ),
        // **A key to paste** (#1981): screen A's sealed field, and the row's
        // Paste the key in place of Allow.
        (
            "1.74",
            "da67acdbe21319177966383ea929906f0ab2bb901bc2e2fa9b82d8b8a0e5fd88",
        ),
        // **Renamed Vilago, a new name that starts at v0.01** (#2143).
        (
            "0.01",
            "c87c006d6a72ae7eb44561afd9af6db28173f2d88a8a873573fcc8192ebd49e9",
        ),
        // **Back to five tabs** (#2158): Watching is a section of Scheduled
        // Jobs, shown only when there is a watch.
        (
            "0.02",
            "72177c5a1eceb7be532cbf9f4283d66489cf1ea6c7256508967d046f8240b073",
        ),
        // **Going public** (#2178): the person in the card's examples and
        // placeholders is Yuki, and the SSH user's example is hiroyuki.
        (
            "0.03",
            "c6240860801315b23866c1904a0bd1fa02b7bbb418db9d2e73f7a19df516438f",
        ),
        // **OpenAI's card and Setup row say pictures too** (#2219).
        (
            "0.04",
            "565fb63c529981a8a4357fddef7ab765d602641bddbbef62726aa20d75ba6af2",
        ),
        // **Pause, resume and remove an agent** (#2214), on its page.
        (
            "0.05",
            "12356de8fb43121434d0ab86016063acec45803e6f2d4660bd7cc4be7ed2978b",
        ),
        // **Choose which key draws in Setup** (#2219).
        (
            "0.06",
            "f9147b63e64bd517b78b747e7db30dc30fb9b9e6b31b158a339579130f7b5836",
        ),
        // **Checked in slices, and says why it waits** (#2221): a replay's
        // checks run a slice at a time, and the card says what it waits for.
        (
            "0.07",
            "e30c208c43438ff13a5739df75be96430ddbfebefee83c123566b47f38a3df32",
        ),
        // **Ended rows lean, their notes fetched when opened** (#2221 part
        // F3): the card asks for an ended row's notes with `rowNotes`.
        (
            "0.08",
            "59e29793213530bfb1b20505473c67e49b9dd4cf84456ab34c4c112a0bba6959",
        ),
        // Setup waits for settings and asks again if they are missing (#2249).
        (
            "0.09",
            "19fb5ff62efe91f8cc7608bbd733fb0297052be781db7614399121adaa47bbc6",
        ),
        // **Setup shows the keys you saved** (#2250): a key row whose kind is
        // in the facts' `keys` says it works, or not, and offers Replace.
        (
            "0.10",
            "a001483e1c2b2e00a24ad467c442465155d3d6e32bed5bd20e2d69da8abe3819",
        ),
        // Follow info links through startup, including a late replay (#2254).
        (
            "0.11",
            "4416f1cfa8d83176aac652db085938f1d4a90b7f51455e8b7e02f694157e00c4",
        ),
        // Setup shows GPT-Live and voice-only calls (#2263).
        (
            "0.12",
            "957b112787fc38413134cf00a2662e59b0b02b59dcfcf3d33639b60c88291c04",
        ),
        // Move an agent's task without replacing the row (#2253).
        (
            "0.13",
            "de9a2f287b36b6b749807ea3a13fd00b72be3d507a0b242e50e35c5f6f7b89ea",
        ),
        // Show the stopped copy's notice across all tabs and on replay (#2272).
        (
            "0.14",
            "11866419d6007513e60db843be06d7d3be486be97f25cc5dd72053de7c2f4c36",
        ),
        // Check WebCrypto and recover from late board or settings updates (#2277).
        (
            "0.15",
            "da26df2d0bd9f3328bf4b875bba1c522b3dd01360abf91fe60a0899423a03f9d",
        ),
        // Cap WebCrypto outside Chromium and Apple WebKit (#2277).
        (
            "0.16",
            "b2753930b82c1f0986fa143721b88dff99902a1fb0e615d9b388e36bf8fc71e1",
        ),
        // Leave out spaces beside script separators (#2272).
        (
            "0.17",
            "1e1a50e4761b88f987646328a28ec01d9dbcd3269c6316802367729b42d2472b",
        ),
        // Read signed board changes and ask for gaps (#2272).
        (
            "0.18",
            "f4305079432edb98a4c2080ac34b4a54dd378579245505edbeebe81fb9d3dfbb",
        ),
        // Open a task's Day on today when it has no date (#2335).
        (
            "0.19",
            "52ae82cb97a135379da70ccf22258217b3b775d04fee813b0a04f4ffd71345df",
        ),
        // Suggest an hour from now for a task without a time (#2337).
        (
            "0.20",
            "d0f41e69a91782706d8b510051f3d21eafa9b8e75a9c37a542821b0d573b89a9",
        ),
        // Every screen opens at the top (#2338).
        (
            "0.21",
            "a06e8a675afe04b673d69a4cba549a34729e1d18482b6411e8300c095a4594e5",
        ),
    ];

    #[test]
    fn a_changed_card_has_a_new_version() {
        use sha2::Digest as _;
        let mut h = sha2::Sha256::new();
        let page = as_shipped(index_html());
        for part in [page.as_bytes(), MANIFEST, ICON] {
            h.update((part.len() as u64).to_be_bytes());
            h.update(part);
        }
        let now: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        let (last, shipped) = SHIPPED.last().expect("a version shipped");
        assert_eq!(*last, VERSION, "VERSION is the last version in SHIPPED");
        assert_eq!(
            now, *shipped,
            "the card changed since v{VERSION}: raise VERSION, put it in manifest.toml's name \
             and the page's <title>, and add (\"<the new version>\", \"{now}\") to SHIPPED"
        );
    }

    /// **A work ask's row keeps its own rules on the card** (#840; 2b's final
    /// review): it carries the request it stands for, but it is the asking
    /// agent's row, and its poster may still withdraw it while it waits --
    /// as `authorize` says, and as v0.25 offered.
    #[test]
    fn the_card_offers_on_a_work_asks_row_what_authorize_allows() {
        let html = index_html();
        let from = html
            .find("function actorMayAct(r, act) {")
            .expect("the card's actorMayAct");
        let to = from + html[from..].find("\n}\n").expect("its end") + 3;
        let t = store();
        t.create_checked(
            vilago_core::NewRow {
                conv: ConvId("room1".into()),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("poster.md").unwrap(),
                to: agent("m3"),
                title: Some("design the poster".into()),
                asked: true,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
        let row = t.rows().unwrap().remove(0);
        assert_eq!(row.state, State::Asked);
        // **The state table's acts** (#1597): those some state allows.
        let acts = state_acts();
        for (who, is_to, is_from) in [(agent("m3"), true, false), (agent("j2"), false, true)] {
            let script = format!(
                "const isTo = () => {is_to}; const isFrom = () => {is_from};\n{}\n\
                 console.log(JSON.stringify({acts:?}.map((a) => \
                 actorMayAct({{state: \"asked\", approval: {{ref: \"asks:1\", decide: false}}}}, a))));\n",
                &html[from..to]
            );
            let out = std::process::Command::new("node")
                .args(["-e", &script])
                .output()
                .unwrap_or_else(|e| panic!("node is needed to run the card's actorMayAct: {e}"));
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let card: Vec<bool> = serde_json::from_slice(&out.stdout).expect("a list");
            let harness: Vec<bool> = acts
                .iter()
                .map(|a| vilago_core::authorize(&row, &who, a).is_ok())
                .collect();
            assert_eq!(card, harness, "{who:?}, acts {acts:?}");
        }
    }

    /// **Nothing on an approval row, from anyone** (#840, LLD §3.7): the
    /// card's `actorMayAct` refuses every act on one, as `authorize` does --
    /// it is decided through `approval.decide`, and only there.
    #[test]
    fn the_card_offers_no_act_on_an_approval_row() {
        let html = index_html();
        let from = html
            .find("function actorMayAct(r, act) {")
            .expect("the card's actorMayAct");
        let to = from + html[from..].find("\n}\n").expect("its end") + 3;
        let t = store();
        t.create_checked(
            vilago_core::NewRow {
                conv: ConvId("room1".into()),
                by: Some(agent("j2")),
                verb: Verb::Decide,
                pointer: Pointer::new("ripgrep").unwrap(),
                to: Party::Human {
                    human: HumanId("yuki".into()),
                },
                approval: Some("installs:1".into()),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
        let row = t.rows().unwrap().remove(0);
        // **The state table's acts** (#1597): those some state allows.
        let acts = state_acts();
        for (who, is_to, is_from) in [
            (
                Party::Human {
                    human: HumanId("yuki".into()),
                },
                true,
                false,
            ),
            (agent("j2"), false, true),
        ] {
            let script = format!(
                "const isTo = () => {is_to}; const isFrom = () => {is_from};\n{}\n\
                 console.log(JSON.stringify({acts:?}.map((a) => \
                 actorMayAct({{approval: {{ref: \"installs:1\", decide: true}}}}, a))));\n",
                &html[from..to]
            );
            let out = std::process::Command::new("node")
                .args(["-e", &script])
                .output()
                .unwrap_or_else(|e| panic!("node is needed to run the card's actorMayAct: {e}"));
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let card: Vec<bool> = serde_json::from_slice(&out.stdout).expect("a list");
            let harness: Vec<bool> = acts
                .iter()
                .map(|a| vilago_core::authorize(&row, &who, a).is_ok())
                .collect();
            assert_eq!(
                harness,
                vec![false; acts.len()],
                "authorize refuses them all"
            );
            assert_eq!(card, harness, "{who:?}, acts {acts:?}");
        }
    }

    /// **The state table, as the card had it** (#1597): `legal_for_state`
    /// before it read [`State::allows`], kept here as the pin.
    fn the_card_table_as_it_was(state: State) -> Vec<&'static str> {
        match state {
            State::Open => vec![
                "claim", "close", "decide", "decline", "fail", "reassign", "cancel",
            ],
            State::Claimed => vec!["close", "decide", "decline", "fail", "reassign", "cancel"],
            State::Asked => vec!["cancel"],
            State::Closed | State::Failed | State::Declined | State::Cancelled => vec!["reopen"],
        }
    }

    /// The acts some state allows ([`State::allows`]).
    fn state_acts() -> Vec<&'static str> {
        vilago_core::Action::ALL
            .into_iter()
            .filter(|a| State::ALL.iter().any(|s| s.allows(*a)))
            .map(vilago_core::Action::as_str)
            .collect()
    }

    /// **Core's table is the card's, for every state and act** (#1597):
    /// what [`State::allows`] says, and what the card draws on an agent's
    /// row, in its order, its note aside. **But for one** (#1660): an asked
    /// row's Decline, its person's no, which the table takes and the card
    /// doesn't draw.
    #[test]
    fn core_allows_what_the_card_table_did() {
        let t = store();
        t.create(vilago_core::NewRow {
            conv: ConvId("room1".into()),
            by: Some(agent("j2")),
            verb: Verb::Do,
            pointer: Pointer::new("#42").unwrap(),
            to: agent("j1"),
            ..Default::default()
        })
        .unwrap();
        let row = t.rows().unwrap().remove(0);
        let mut differ = Vec::new();
        for state in State::ALL {
            let was = the_card_table_as_it_was(state);
            for a in vilago_core::Action::ALL {
                if state.allows(a) != was.contains(&a.as_str()) {
                    differ.push(format!("{state:?}, {a:?}"));
                }
            }
            let mut at = row.clone();
            at.state = state;
            // **Nor the marks** (#1649): an agent's live work's, apart from
            // the state table.
            let drawn: Vec<&str> = legal_for(&at)
                .into_iter()
                .filter(|a| !matches!(*a, "note" | "urgent" | "stat" | "not_urgent" | "move"))
                .collect();
            assert_eq!(drawn, was, "{state:?}");
        }
        assert_eq!(
            differ,
            ["Asked, Decline"],
            "where core's table isn't the card's"
        );
    }

    /// **An asked row draws its poster's Withdraw and a note, and no
    /// Decline** (#1660): Decline there is its person's no, which the harness
    /// records from the ask, and a tap's is refused.
    #[test]
    fn an_asked_row_draws_no_decline() {
        let t = store();
        t.create(vilago_core::NewRow {
            conv: ConvId("room1".into()),
            by: Some(agent("j2")),
            verb: Verb::Do,
            pointer: Pointer::new("#42").unwrap(),
            to: agent("j1"),
            ..Default::default()
        })
        .unwrap();
        let mut row = t.rows().unwrap().remove(0);
        row.state = State::Asked;
        assert_eq!(legal_for(&row), ["cancel", "note"]);
    }

    /// **The card draws exactly the buttons `authorize` allows** (#534): its
    /// own `actorMayAct`, run under node for every act, as the row's
    /// addressee, its poster and anyone else, against `vilago_core::authorize`
    /// for the same party. A button the harness refuses is a tap that does
    /// nothing, which is what the card offered a person before.
    #[test]
    fn the_card_offers_what_authorize_allows() {
        let html = index_html();
        let from = html
            .find("function actorMayAct(r, act) {")
            .expect("the card's actorMayAct");
        let to = from + html[from..].find("\n}\n").expect("its end") + 3;
        let t = store();
        t.create(vilago_core::NewRow {
            conv: ConvId("room1".into()),
            by: Some(agent("j2")),
            verb: Verb::Decide,
            pointer: Pointer::new("#42").unwrap(),
            to: Party::Human {
                human: HumanId("yuki".into()),
            },
            ..Default::default()
        })
        .unwrap();
        let row = t.rows().unwrap().remove(0);
        // With a person's own acts (#1022): Delete on a live item, Restore on
        // a deleted one, which this one is not.
        // And (#1022 PR 7, the final review's M3) handing it on and an
        // offer's answer, which the harness authorizes as `offer_answer`.
        // And (#1070) a note and a new title.
        // **Every act but those a card never taps** (#1597): `task_act`'s
        // answer, stop and wait, a note's old name, and what authorize rules
        // an offer's answer as, which `rule` maps `offer` to here. **A tag is
        // in** (#2086): the card's `tag` and `untag` are the note's rule.
        let acts: Vec<&str> = vilago_core::Action::ALL
            .into_iter()
            .filter(|a| {
                !matches!(
                    a,
                    vilago_core::Action::Answer
                        | vilago_core::Action::Stop
                        | vilago_core::Action::Wait
                        | vilago_core::Action::Comment
                        | vilago_core::Action::OfferAnswer
                )
            })
            .map(vilago_core::Action::as_str)
            .collect();
        fn rule(a: &str) -> &str {
            if a == "offer" {
                "offer_answer"
            } else {
                a
            }
        }
        for (who, is_to, is_from) in [
            (
                Party::Human {
                    human: HumanId("yuki".into()),
                },
                true,
                false,
            ),
            (agent("j2"), false, true),
            (
                Party::Human {
                    human: HumanId("sam".into()),
                },
                false,
                false,
            ),
        ] {
            let script = format!(
                "const isTo = () => {is_to}; const isFrom = () => {is_from};\n{}\n\
                 console.log(JSON.stringify({acts:?}.map((a) => actorMayAct({{kind: \"decision\", state: \"open\"}}, a))));\n",
                &html[from..to]
            );
            let out = std::process::Command::new("node")
                .args(["-e", &script])
                .output()
                .unwrap_or_else(|e| panic!("node is needed to run the card's actorMayAct: {e}"));
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let card: Vec<bool> = serde_json::from_slice(&out.stdout).expect("a list");
            let harness: Vec<bool> = acts
                .iter()
                .map(|a| vilago_core::authorize(&row, &who, rule(a)).is_ok())
                .collect();
            assert_eq!(card, harness, "{who:?}, acts {acts:?}");
        }
        // **Not done yet** (#1022 PR 7): a person's own finished item.
        t.append(
            &row.id,
            &row.origin,
            Some(Party::Human {
                human: HumanId("yuki".into()),
            }),
            vilago_core::act_from("close", None, None, Vec::new()).unwrap(),
        )
        .unwrap();
        let done = t.rows().unwrap().remove(0);
        for (who, is_to, is_from) in [
            (
                Party::Human {
                    human: HumanId("yuki".into()),
                },
                true,
                false,
            ),
            (
                Party::Human {
                    human: HumanId("sam".into()),
                },
                false,
                false,
            ),
        ] {
            let script = format!(
                "const isTo = () => {is_to}; const isFrom = () => {is_from};\n{}\n\
                 console.log(JSON.stringify(actorMayAct({{kind: \"decision\", state: \"closed\"}}, \"reopen\")));\n",
                &html[from..to]
            );
            let out = std::process::Command::new("node")
                .args(["-e", &script])
                .output()
                .expect("node");
            let card: bool = serde_json::from_slice(&out.stdout).expect("a bool");
            assert_eq!(
                card,
                vilago_core::authorize(&done, &who, "reopen").is_ok(),
                "{who:?}"
            );
        }
        // **An agent's task, seen by its own person** (#1070, LLD proposed
        // 9): Yuki may also move j1's work (#2253). The personal For
        // picker still cannot reassign it.
        t.create(vilago_core::NewRow {
            conv: ConvId("room1".into()),
            by: Some(agent("j2")),
            verb: Verb::Do,
            pointer: Pointer::new("#43").unwrap(),
            to: agent("j1"),
            ..Default::default()
        })
        .unwrap();
        let work = t
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.addressee == agent("j1"))
            .unwrap();
        const ITS: [&str; 6] = ["cancel", "reopen", "note", "title", "reassign", "move"];
        // **The row as the card reads it** (build's PR 1 review, I3): its
        // facts, and Yuki's card's MINE -- `toWhose` is how it knows him.
        let fact = serde_json::to_string(&row_for(&work, &humans())).unwrap();
        let script = format!(
            "const MINE = new Set([\"yuki\"]); const isTo = (r) => MINE.has(r.to); const isFrom = (r) => MINE.has(r.from);\n{}\n\
             console.log(JSON.stringify({ITS:?}.map((a) => actorMayAct({fact}, a))));\n",
            &html[from..to]
        );
        let out = std::process::Command::new("node")
            .args(["-e", &script])
            .output()
            .expect("node");
        let card: Vec<bool> = serde_json::from_slice(&out.stdout).expect("a list");
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        let harness: Vec<bool> = ITS
            .iter()
            .map(|a| vilago_core::authorize(&work, &yuki, a).is_ok())
            .collect();
        assert_eq!(card, harness, "acts {ITS:?}");
    }

    /// **Note and title** (#1070): a note on every row, deleted included; a
    /// title on a live person's item.
    #[test]
    fn a_rows_legal_acts_carry_note_and_title() {
        let t = store();
        t.create(vilago_core::NewRow {
            conv: ConvId("room1".into()),
            by: Some(agent("j2")),
            verb: Verb::Do,
            pointer: Pointer::new("#42").unwrap(),
            to: Party::Human {
                human: HumanId("yuki".into()),
            },
            ..Default::default()
        })
        .unwrap();
        let live = t.rows().unwrap().remove(0);
        assert!(
            legal_for(&live).contains(&"note") && legal_for(&live).contains(&"title"),
            "{:?}",
            legal_for(&live)
        );
        t.append(
            &live.id,
            &live.origin,
            Some(Party::Human {
                human: HumanId("yuki".into()),
            }),
            vilago_core::act_from("delete", None, None, Vec::new()).unwrap(),
        )
        .unwrap();
        let gone = t.rows().unwrap().remove(0);
        assert!(
            legal_for(&gone).contains(&"note") && !legal_for(&gone).contains(&"title"),
            "{:?}",
            legal_for(&gone)
        );
    }

    /// **The card's own tests, under node** (#531, design §F): the real page,
    /// run with a fake DOM and a fake webxdc.
    ///
    /// **Fails, rather than skips, when node is missing**, as the Agent
    /// Config card's does: a skip in the gate's container would pass without
    /// running them.
    #[test]
    fn the_cards_own_tests_pass_under_node() {
        let dir = vilago_core::test_support::scratch("board-page");
        let path = dir.join("index.html");
        std::fs::write(&path, index_html()).unwrap();
        vilago_core::test_support::run_node_tests_with(
            env!("CARGO_MANIFEST_DIR"),
            "the tasks card",
            &[("BOARD_PAGE", path.to_str().unwrap())],
        );
    }

    /// **The page is built once** (#1620): every call returns the same
    /// pointer, and what it points at is the markup with every part put in.
    /// `ideas()` runs on a board refresh, and each build was about 140 KB.
    #[test]
    fn the_page_is_built_once_and_is_the_one_the_parts_make() {
        let a = index_html();
        let b = index_html();
        assert!(
            std::ptr::eq(a, b),
            "index_html built the page twice: {:p} and {:p}",
            a,
            b
        );
        let want = fill_harness_kinds(assemble_page());
        assert_eq!(a.len(), want.len(), "the page is not what the parts make");
        assert_eq!(a, want);
        assert!(
            !a.contains("<script src=\"parts/"),
            "the page still loads a part from a file"
        );
    }

    /// **Every part is put in, and the page names no script it is not**
    /// (#1598): each file in `app/parts/` is in [`PARTS`], each part's marker
    /// is in `app/index.html` once, and the page put together loads nothing
    /// from a file but `webxdc.js`, which Delta Chat serves. A part added to
    /// the page and not to the list would ship as a script no card can load.
    #[test]
    fn every_part_is_in_the_page_and_every_marker_has_one() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("app/parts");
        let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| format!("parts/{}", e.unwrap().file_name().to_string_lossy()))
            .collect();
        on_disk.sort();
        // **A marker may name several parts** (#1608): the main script's
        // sections are separate files under one marker, so hold the distinct
        // files to `app/parts/` and the distinct markers to the page.
        let mut listed: Vec<&str> = PARTS
            .iter()
            .map(|(src, _, _)| *src)
            .filter(|src| src.starts_with("parts/"))
            .collect();
        listed.sort();
        assert_eq!(listed, on_disk, "app/parts/ and PARTS differ");
        for marker in markers_in_order() {
            let marker = format!("<script src=\"{marker}\"></script>");
            assert_eq!(
                MARKUP.matches(&marker).count(),
                1,
                "{marker} in app/index.html"
            );
        }
        let page = index_html();
        let loads: Vec<&str> = page
            .match_indices("<script src=")
            .map(|(i, _)| &page[i..i + page[i..].find('>').unwrap() + 1])
            .collect();
        assert_eq!(
            loads,
            [r#"<script src="webxdc.js">"#],
            "the page loads these from files"
        );
    }

    /// **The pair must move together.** A bump that moves one and not the
    /// other makes every freshly shipped card report a mismatch against
    /// itself -- an endless replace loop, bounded only by the resend cooldown.
    ///
    /// n-way learned this the same way and pins it the same way
    /// (`TestTheAssetVersionAndTheStampAgree`). Nothing else can catch it: both
    /// halves compile, both ship, and the failure is visible only in a live
    /// room.
    #[test]
    fn the_asset_version_and_the_app_agree() {
        let src = index_html();
        let line = src
            .lines()
            .find(|l| l.trim_start().starts_with("const MY_V"))
            .expect("index.html no longer declares MY_V; the handshake is dead code without it");
        let got: u32 = line
            .trim_end_matches(';')
            .rsplit('=')
            .next()
            .unwrap()
            .trim()
            .parse()
            .expect("MY_V is not a number");
        assert_eq!(
            got, ASSET_VERSION,
            "index.html speaks MY_V={got} but the harness stamps ASSET_VERSION={ASSET_VERSION} \
             -- a bump moved one and not the other, so every fresh card would report a mismatch \
             against itself. Bump BOTH in the same commit"
        );
    }

    /// The app compares `p.v` against MY_V, so facts without it would leave an
    /// old card believing it is current.
    #[test]
    fn every_facts_payload_carries_the_stamp() {
        let v = facts(&[], &humans(), None, &People::new(), &Rooms::new(), None);
        assert_eq!(v["v"], ASSET_VERSION);
    }

    #[test]
    fn a_version_report_is_read_back_off_the_card() {
        let raw = r#"[{"serial":7,"payload":{"type":"version_mismatch","appVersion":1,"serverVersion":3}}]"#;
        assert_eq!(
            version_mismatches_in(raw),
            vec![(7, VersionMismatch { app: 1, server: 3 })]
        );
        // An act is not a version report, and vice versa: the harness routes on
        // this, and a payload matching both would be applied twice.
        assert!(
            parse_version_mismatch(&json!({"type":"act","id":"t1","action":"claim"})).is_none()
        );
        assert!(parse_act(&json!({"type":"version_mismatch","appVersion":1})).is_none());
    }

    /// The public half of the handoff wire format's golden identity seed.
    const GOLDEN_PK: &str = "JUO5L/EJVRFHatyDadtt3JM2ZaEZeN2hQE7hBmypVZ0=";

    /// **A seat card is built as one** (#1232's delta review): `SEAT` is on
    /// only when the harness asks, so no update can make a group's card one.
    #[test]
    fn a_seat_card_is_built_as_one_and_no_other_card_is() {
        let seat = page_of(&card(GOLDEN_PK, true, true, "").unwrap());
        assert!(seat.contains("const SEAT = /*SEAT*/true/*SEAT_END*/;"));
        let other = page_of(&card(GOLDEN_PK, false, false, "").unwrap());
        assert!(other.contains("const SEAT = /*SEAT*/false/*SEAT_END*/;"));
    }

    /// **The card is given the table's words** (#1343): `card` writes
    /// [`words`] into the page as its `WORDS`; and the page's own copy, which
    /// its tests read, is the table, byte for byte. A page without the markers,
    /// or with two, is refused.
    #[test]
    fn the_card_is_given_the_tables_words() {
        let want = format!("const WORDS = {WORDS_BEGIN}{}{WORDS_END};", words());
        for seat in [true, false] {
            let page = page_of(&card(GOLDEN_PK, seat, seat, "").unwrap());
            assert!(page.contains(&want), "{want}");
        }
        let page: &str = index_html();
        assert_eq!(
            with_words(page).unwrap(),
            page,
            "the page's WORDS isn't the table: put {} in it",
            words()
        );
        assert_eq!(
            with_words(&format!("const WORDS = {WORDS_BEGIN}{{}}{WORDS_END};")).unwrap(),
            want,
            "the markers' copy is replaced by the table"
        );
        assert!(with_words("const WORDS = {};").is_err());
        let twice = format!("{WORDS_BEGIN}{{}}{WORDS_END} {WORDS_BEGIN}{{}}{WORDS_END}");
        assert!(with_words(&twice).is_err());
    }

    /// **The card's own id is written between its markers, and only an id
    /// is** (#1065).
    #[test]
    fn the_card_is_built_with_its_own_id() {
        let id = "00112233445566778899aabbccddeeff";
        let page = page_of(&card(GOLDEN_PK, false, false, id).unwrap());
        assert!(page.contains(&format!("const CARD_ID = /*CARD*/\"{id}\"/*CARD_END*/;")));
        assert!(page_of(&card(GOLDEN_PK, false, false, "").unwrap())
            .contains("const CARD_ID = /*CARD*/\"\"/*CARD_END*/;"));
        for bad in [
            "00112233445566778899AABBCCDDEEFF",
            "00112233445566778899aabbccddee",
            "\";alert(1);//aaaaaaaaaaaaaaaaaaaaaaa",
            "*/00112233445566778899aabbccddee",
        ] {
            assert!(
                card(GOLDEN_PK, false, false, bad).is_err(),
                "{bad:?} was built in"
            );
        }
    }

    /// **A payload with a number the card would read back otherwise has no
    /// canonical form** (#1065; deploy, reviewing the plan): a fraction, or an
    /// integer past 2^53 - 1 either way. Every other integer is written as
    /// both write it.
    #[test]
    fn only_a_safe_integer_has_a_canonical_form() {
        for (n, js) in [
            (json!(0), "0"),
            (json!(-7), "-7"),
            (json!(SAFE_INTEGER), "9007199254740991"),
            (json!(-(SAFE_INTEGER as i64)), "-9007199254740991"),
            (json!(1_761_400_000_000_u64), "1761400000000"),
        ] {
            assert_eq!(canonical(&n).as_deref(), Some(js));
        }
        for n in [
            json!(1.0),
            json!(0.5),
            json!(SAFE_INTEGER + 1),
            json!(-(SAFE_INTEGER as i64) - 1),
            json!(u64::MAX),
            json!({"rows": [{"at": 1.5}]}),
        ] {
            assert_eq!(canonical(&n), None, "{n}");
        }
        assert_eq!(signed_message("", 1, &json!({"x": 0.5})), None);
    }

    #[test]
    fn open_reports_do_not_refresh() {
        let report = json!({"payload":{"type":"opened","report":true,"none":true}});
        let open = json!({"payload":{"type":"opened"}});
        assert_eq!(opened_in(&json!([report]).to_string()), None);
        assert_eq!(
            opened_in(&json!([report, open]).to_string()),
            Some(Opened {
                none: false,
                board_rev: None
            })
        );
    }

    #[test]
    fn open_logs_are_numeric_and_one_per_open_even_when_batched() {
        let raw = json!([
            {"payload":{"type":"opened","none":true,"checks":"webcrypto-refused",
                "board":{"arrived":12,"checked":3,"failed":2,"accepted":1},
                "agentconfig":{"arrived":7,"checked":4,"failed":3,"accepted":0},
                "asks":{"sent":2,"failed":1},"openFailed":1,"largeNacl":5}},
            {"payload":{"type":"opened","report":true,"checks":"private text","largeNacl":"private text",
                "board":{"arrived":"private text","checked":-1,"failed":4294967296u64,"accepted":false},
                "asks":{"sent":[],"failed":0.1}}},
            {"payload":{"type":"opened","checks":"tweetnacl"}},
            {"payload":{"type":"opened","checks":"webcrypto-capped","largeNacl":1}},
            {"payload":{"type":"opened","none":"not a bool"}},
            {"payload":{"type":"facts","checks":"webcrypto"}}
        ]);
        let lines = open_logs(&raw.to_string());
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "checks=webcrypto-refused none=true report=false board arrived=12 checked=3 failed=2 accepted=1 agentconfig arrived=7 checked=4 failed=3 accepted=0 asks sent=2 failed=1 openFailed=1 largeNacl=5");
        assert!(lines[1].starts_with(
            "checks=- none=false report=true board arrived=- checked=- failed=- accepted=-"
        ));
        assert!(lines[1].ends_with("asks sent=- failed=- openFailed=- largeNacl=-"));
        assert!(lines[2].starts_with("checks=tweetnacl none=false report=false"));
        assert!(lines[2].ends_with("largeNacl=-"));
        assert!(lines[3].starts_with("checks=webcrypto-capped "));
        assert!(lines[3].ends_with("largeNacl=1"));
        assert!(open_logs("bad json").is_empty());
    }

    /// **How a card checks, as its `opened` says** (#1065): only the known
    /// ways there are, and only from an `opened`.
    #[test]
    fn a_cards_way_of_checking_is_read_off_its_opened() {
        let batch = |p: Value| json!([{ "payload": p }]).to_string();
        assert_eq!(
            checks_in(&batch(json!({"type": "opened", "checks": "webcrypto"}))),
            Some("webcrypto")
        );
        assert_eq!(
            checks_in(&batch(
                json!({"type": "opened", "checks": "webcrypto-capped"})
            )),
            Some("webcrypto-capped")
        );
        assert_eq!(
            checks_in(&batch(
                json!({"type": "opened", "none": true, "checks": "tweetnacl"})
            )),
            Some("tweetnacl")
        );
        assert_eq!(
            checks_in(&batch(
                json!({"type": "opened", "checks": "webcrypto-refused"})
            )),
            Some("webcrypto-refused")
        );
        for p in [
            json!({"type": "opened"}),
            json!({"type": "opened", "checks": "<b>"}),
            json!({"type": "more", "checks": "webcrypto"}),
        ] {
            assert_eq!(checks_in(&batch(p.clone())), None, "{p}");
        }
    }

    /// **A payload's canonical form** (#1065): no spaces, keys in UTF-16
    /// order at every depth, strings escaped as `JSON.stringify` escapes them.
    #[test]
    fn a_payloads_canonical_form_is_the_cards() {
        let p = json!({"b": [1, {"z": null, "a": true}], "a": "x\"\\\n\u{1}\u{7f}\u{2028}é", "\u{ff61}": 1, "\u{1f600}": 2});
        assert_eq!(
            canonical(&p).unwrap(),
            "{\"a\":\"x\\\"\\\\\\n\\u0001\u{7f}\u{2028}é\",\"b\":[1,{\"a\":true,\"z\":null}],\"\u{1f600}\":2,\"\u{ff61}\":1}"
        );
        // The signature is not signed, and is the only key left out.
        let signed = json!({"type": "facts", "sig": {"n": 1, "s": "x"}});
        assert_eq!(
            signed_message("ab", 7, &signed).unwrap(),
            b"vilago board update 1\nab\n7\n{\"type\":\"facts\"}".to_vec()
        );
    }

    /// **The identity key is written between the markers, and only a key
    /// is** (#805).
    #[test]
    fn the_card_is_built_with_the_identity_key() {
        let page = page_of(&card(GOLDEN_PK, false, false, "").unwrap());
        assert!(
            page.contains(&format!(
                "const IDENTITY_PK = {IDENTITY_BEGIN}\"{GOLDEN_PK}\"/*IDENTITY_END*/;"
            )),
            "the key is not in the page"
        );
        assert!(page_of(&card("", false, false, "").unwrap())
            .contains("const IDENTITY_PK = /*IDENTITY*/\"\"/*IDENTITY_END*/;"));
        for bad in [
            "JUO5L/EJVRFHatyDadtt3JM2ZaEZeN2hQE7hBmypVZ0",
            "\";alert(1);//AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "*/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        ] {
            assert!(card(bad, false, false, "").is_err(), "{bad:?} was built in");
        }
    }

    /// The page in a built card.
    fn page_of(xdc: &[u8]) -> String {
        let dir = vilago_core::test_support::scratch("board-page-of");
        let path = dir.join("tasks.xdc");
        std::fs::write(&path, xdc).unwrap();
        let out = std::process::Command::new("unzip")
            .args(["-p", path.to_str().unwrap(), "index.html"])
            .output()
            .expect("unzip");
        String::from_utf8(out.stdout).unwrap()
    }

    /// **The page as a card ships it has no comment lines, and all its
    /// code** (Yuki, 2026-10-20): a script's `//` lines, a style's `/* */`
    /// lines, and (#1869 PR 6a) a `<!-- -->` line in the page's HTML go.
    /// Kept: a line inside a multi-line template or after a `\`
    /// continuation, a comment after code on its line, the markers the
    /// harness fills in, and everything else outside a script or a style.
    #[test]
    fn the_shipped_page_leaves_out_comment_lines_and_keeps_the_code() {
        let page = "<!-- about -->\n<style>\n/* a style's note */\n.a { color:red; }\n/* two\n   lines */\n</style>\n\
                    <p>// not code</p>\n<script src=\"webxdc.js\"></script>\n<script>\n  // a note\n\
                    /* a block note */\n  /* a block\n     over lines */\n/* opens\n   and closes */ g();\n\
                    /*SEAT*/\n\
                    const K = /*IDENTITY*/\"\"/*IDENTITY_END*/;\nlet t = `a\n// in a template\n`;\n\
                    let s = \"a\\\n// after a continuation\";\nf(); // after code\n</script>\n";
        let shipped = as_shipped(page);
        for gone in [
            "<!-- about -->",
            "a style's note",
            "two",
            "a note",
            "a block note",
            "over lines",
        ] {
            assert!(!shipped.contains(gone), "{gone:?} kept:\n{shipped}");
        }
        for kept in [
            ".a { color:red; }",
            "<p>// not code</p>",
            "const K = /*IDENTITY*/\"\"/*IDENTITY_END*/;",
            "// in a template",
            "// after a continuation",
            "f();// after code",
            "/* opens\n   and closes */ g();",
            "/*SEAT*/",
            "<script src=\"webxdc.js\"></script>",
        ] {
            assert!(shipped.contains(kept), "{kept:?} left out:\n{shipped}");
        }
        let real = as_shipped(index_html());
        assert!(
            real.len() * 6 < index_html().len() * 5,
            "less than a sixth left out: {}",
            real.len()
        );
        for marker in [IDENTITY_BEGIN, IDENTITY_END, "const MY_V"] {
            assert!(real.contains(marker), "{marker} left out");
        }
    }

    /// **Before squeezing spaces within lines, only comment lines go,
    /// and only trims a line's front** (deploy, 2026-10-20; #1869 PR 1). Its
    /// lines are the source's, in order, each as written or with its leading
    /// spaces gone. Each line left out is a whole comment line: `//` in a
    /// script, on or inside a `/* */` in a style, or on or inside a
    /// `<!-- -->` in the page's HTML (#1869 PR 6a). In a template only a
    /// `//` line in expression code may go. Only the following lose indent:
    /// `html` markup lines that start a tag or a `${…}` (#1869 PR 6b), or
    /// lines starting in expression code (PR 7b).
    /// Templates are followed here by their backticks, `${` and braces,
    /// apart from `as_shipped`'s own scan: on this page no string or regex
    /// holds a backtick, and none in a `${…}` holds a brace.
    #[test]
    fn the_shipped_page_leaves_out_only_whole_comment_lines() {
        let src = index_html();
        let shipped = trim_page(src, false);
        // Only spaces may differ after squeezing code.
        assert_eq!(as_shipped(src).replace(' ', ""), shipped.replace(' ', ""));
        let mut kept = shipped.split_inclusive('\n').peekable();
        let (mut backticks, mut in_css_comment, mut dropped) = (0usize, false, 0usize);
        let mut in_html_comment = false;
        let (mut trimmed, mut in_templates) = (0usize, 0usize);
        // What's open, innermost last: a template (whether it's htm's, its
        // opening backtick after `html`), a `${`, or a brace in one.
        #[derive(PartialEq)]
        enum Open {
            Template(bool),
            Expr,
            Brace,
        }
        let mut open: Vec<Open> = Vec::new();
        let follow = |line: &str, open: &mut Vec<Open>, backticks: &mut usize| {
            let mut chars = line.char_indices().peekable();
            while let Some((i, ch)) = chars.next() {
                let text = matches!(open.last(), Some(Open::Template(_)));
                match ch {
                    '`' => {
                        *backticks += 1;
                        if text {
                            open.pop();
                        } else {
                            open.push(Open::Template(line[..i].ends_with("html")));
                        }
                    }
                    '$' if text && chars.peek().map(|c| c.1) == Some('{') => {
                        chars.next();
                        open.push(Open::Expr);
                    }
                    '{' if !text && !open.is_empty() => open.push(Open::Brace),
                    '}' if !text && !open.is_empty() => {
                        open.pop();
                    }
                    _ => {}
                }
            }
        };
        for line in src.split_inclusive('\n') {
            let t = line.trim();
            let inside = backticks % 2 == 1;
            if kept.peek() == Some(&line) {
                kept.next();
                in_templates += usize::from(inside);
                follow(line, &mut open, &mut backticks);
                continue;
            }
            let code = matches!(open.last(), Some(Open::Expr | Open::Brace));
            if kept.peek() == Some(&line.trim_start_matches([' ', '\t'])) {
                kept.next();
                let htm = open.last() == Some(&Open::Template(true));
                assert!(
                    !inside && open.is_empty()
                        || code
                        || htm && (t.starts_with('<') || t.starts_with("${")),
                    "trimmed inside a template: {t}"
                );
                trimmed += 1;
                follow(line, &mut open, &mut backticks);
                continue;
            }
            dropped += 1;
            assert!(
                !inside && open.is_empty() || code && t.starts_with("//"),
                "left out inside template text: {t}"
            );
            let comment = t.starts_with("//")
                || t.starts_with("/*")
                || in_css_comment
                || t.starts_with("<!--")
                || in_html_comment;
            assert!(comment, "left out, and not a comment line: {t}");
            if t.starts_with("<!--") && !t.contains("-->") {
                in_html_comment = true;
            } else if t.contains("-->") {
                in_html_comment = false;
                continue;
            }
            if in_html_comment {
                continue;
            }
            // A `//` line ending a block comment would take code with it.
            assert!(
                !(t.starts_with("//") && t.contains("*/")),
                "left out, and it ends a block comment: {t}"
            );
            if t.starts_with("/*") && !t.contains("*/") {
                in_css_comment = true;
            } else if t.contains("*/") {
                in_css_comment = false;
            }
        }
        assert!(kept.peek().is_none(), "a line changed, or was added");
        assert!(dropped > 1000, "only {dropped} left out");
        assert!(trimmed > 1000, "only {trimmed} trimmed");
        // htm's markup is templates that run over lines (PR 1's screens).
        assert!(in_templates > 10, "only {in_templates} lines in templates");
        // **No style comment opens after code** (deploy's review of #1143):
        // `as_shipped` tracks one only from the start of a line, so a
        // `.a {} /* x` would leave the comment's next lines in. None today;
        // one added later fails here, to be looked at.
        let mut in_style = false;
        for line in src.lines() {
            let t = line.trim();
            if t.starts_with("<style") {
                in_style = true;
            } else if t.contains("</style>") {
                in_style = false;
            } else if in_style {
                if let Some((before, after)) = t.split_once("/*") {
                    assert!(
                        before.trim().is_empty() || after.contains("*/"),
                        "a style comment opens after code: {t}"
                    );
                }
            }
        }
    }

    /// **The card's own tests pass against the page as it ships**, comment
    /// lines left out: what reaches a chat is what was tested.
    #[test]
    fn the_shipped_page_passes_the_cards_own_tests() {
        let dir = vilago_core::test_support::scratch("board-shipped-page");
        let path = dir.join("index.html");
        std::fs::write(&path, as_shipped(index_html())).unwrap();
        vilago_core::test_support::run_node_tests_with(
            env!("CARGO_MANIFEST_DIR"),
            "the tasks card, as shipped",
            &[("BOARD_PAGE", path.to_str().unwrap())],
        );
    }

    /// **The trim is a scan, not a line count** (#1869 PR 1; j2's change):
    /// a line that starts in code loses its indent -- in a template's `${…}`
    /// too (PR 7b); one that starts in a template literal's text -- one
    /// inside another's `${…}` too -- or in a string carried on by `\`, or
    /// in a `/* */` comment, is kept as written; and a backtick or a `//` in
    /// a string, a regex or a comment opens nothing.
    #[test]
    fn the_trim_keeps_what_is_inside_templates_strings_regexes_and_comments() {
        let page = "<script>\n\
            \x20 const a = `one\n\
            \x20   ${ b ? `two\n\
            \x20     three ${ c } // not a comment` : \"\" }\n\
            \x20   four`;\n\
            \x20 const s = \"a ` b\";\n\
            \x20 // a note after a backtick in a string\n\
            \x20 const r = /`[/`]/g.test(s);\n\
            \x20 const q = x / 2 / `y`;\n\
            \x20 const u = \"http://x\";\n\
            \x20   next(u); /* a comment\n\
            \x20   that runs on */\n\
            \x20 const v = \"a\\\n\
            \x20   b\";\n\
            \x20 if (x) { `t` } /`/.test(a);\n\
            \x20 const w = `${\n\
            \x20   // code inside the template expression\n\
            \x20   x}`;\n\
            \x20 done();\n\
            </script>\n";
        let want = "<script>\n\
            const a= `one\n\
            \x20   ${b? `two\n\
            \x20     three ${c} // not a comment`:\"\"}\n\
            \x20   four`;\n\
            const s=\"a ` b\";\n\
            const r= /`[/`]/g.test(s);\n\
            const q=x / 2 / `y`;\n\
            const u=\"http://x\";\n\
            next(u); /* a comment\n\
            \x20   that runs on */\n\
            const v=\"a\\\n\
            \x20   b\";\n\
            if(x){`t`}/`/.test(a);\n\
            const w= `${\n\
            x}`;\n\
            done();\n\
            </script>\n";
        assert_eq!(as_shipped(page), want);
        // Outside a script, nothing moves.
        let html = "<div>\n  <p>a</p>\n</div>\n<style>\n  .a { color:red; }\n</style>\n";
        assert_eq!(as_shipped(html), html);
    }

    /// **The page's HTML comments go too** (#1869 PR 6a), a whole line at a
    /// time as a style's do: one over several lines, one on a line of its
    /// own, and none from a line that has more than the comment on it. A
    /// `<!--` in a script is code, and stays. **One over several lines with
    /// markup after its `-->` stays whole** (j2's review of #1968), so no
    /// stray `-->` shows; a `<script>` inside a comment opens nothing; and
    /// one never closed is kept as written.
    #[test]
    fn the_shipped_page_leaves_out_its_html_comments() {
        let page =
            "<!DOCTYPE html>\n<!--\n  A note\n  for readers.\n-->\n<html>\n  <!-- one line -->\n\
            <p>kept</p> <!-- after a tag -->\n<!-- before --> <p>kept</p>\n\
            <script>\nconst a = \"<!--\";\n</script>\n</html>\n";
        let want = "<!DOCTYPE html>\n<html>\n<p>kept</p> <!-- after a tag -->\n<!-- before --> <p>kept</p>\n\
            <script>\nconst a=\"<!--\";\n</script>\n</html>\n";
        assert_eq!(as_shipped(page), want);
        let shipped = as_shipped(index_html());
        assert!(
            !shipped.contains("PROVENANCE NOTE"),
            "the page's note ships"
        );
        assert!(
            shipped.starts_with("<!DOCTYPE html>\n<html>"),
            "{}",
            &shipped[..40]
        );
        let whole = "<!--\n  kept whole\n--> <p>after</p>\n<!--\n<script>\n-->\n<p>html</p>\n<!--\n  never closed\n";
        assert_eq!(
            as_shipped(whole),
            "<!--\n  kept whole\n--> <p>after</p>\n<p>html</p>\n<!--\n  never closed\n"
        );
    }

    /// **The trim fails safe on a misread** (j2's review of #1885): a `/`
    /// after a postfix `++` or `--`, or after a property named like a word
    /// such as `in`, divides; one after an `if (…)` starts a regex; and a
    /// regex or a string left open at its line's end is a misread, so the
    /// rest of that script is kept as written. Before, each of these trimmed
    /// a template's lines, or dropped a `//` line inside one.
    #[test]
    fn the_trim_fails_safe_on_a_misread() {
        let page = r#"<script>
  let n = 0;
  const a = n++ / 2 + `x
    keep this indent
  ${n}`;
  const b = n-- / 2 + `x
// not a comment
`;
  const x = o.in / 2 + `y
    kept
`;
  if (s) /`/.test(s);
  const t = `line1
    indented text
`;
  const e = n++ / 1 + "x\
    y";
  for (const k of [1]) /'/.test('a');
  while (k++ < 1) /`/.test('a');
  const u = `c
    d`;
  const o = {a: 1} / 2;
  const w = `w
    kept`;
    done();
  // kept too, after a misread
</script>
<script>
  fresh();
</script>
"#;
        let want = r#"<script>
let n=0;
const a=n++ / 2 + `x
    keep this indent
  ${n}`;
const b=n-- / 2 + `x
// not a comment
`;
const x=o.in / 2 + `y
    kept
`;
if(s)/`/.test(s);
const t= `line1
    indented text
`;
const e=n++ / 1 + "x\
    y";
for(const k of[1])/'/.test('a');
while(k++ < 1)/`/.test('a');
const u= `c
    d`;
const o = {a: 1} / 2;
  const w = `w
    kept`;
    done();
  // kept too, after a misread
</script>
<script>
fresh();
</script>
"#;
        assert_eq!(as_shipped(page), want);
    }

    /// **htm's markup loses its indent where htm doesn't read it** (#1869 PR
    /// 6b): a line in an `html` template's markup that starts a tag or a
    /// `${…}`, and (PR 7b) a line that starts in a `${…}`'s code. Not one
    /// that starts with text, not a plain template's, not one tagged by a
    /// property (`o.html`), and not the markup of a plain template inside an
    /// `html` one's `${…}`.
    #[test]
    fn the_shipped_page_trims_htm_lines_that_start_a_tag_or_a_value() {
        let page = "<script>\n  const v = html`<div>\n    <b>${a}</b>\n    ${b}\n    text stays\n  </div>${f(\n      x)}`;\n\
                    \x20 const s = `plain\n    <b>kept</b>\n`;\n  const p = o.html`x\n    <i>kept</i>`;\n\
                    \x20 const n = html`<p>${x ? html`<i>\n      <u>in</u></i>` : `y\n      <s>kept</s>`}\n    </p>`;\n\
                    </script>\n";
        let want =
            "<script>\nconst v=html`<div>\n<b>${a}</b>\n${b}\n    text stays\n</div>${f(\nx)}`;\n\
                    const s= `plain\n    <b>kept</b>\n`;\nconst p=o.html`x\n    <i>kept</i>`;\n\
                    const n=html`<p>${x?html`<i>\n<u>in</u></i>`:`y\n      <s>kept</s>`}\n</p>`;\n\
                    </script>\n";
        assert_eq!(as_shipped(page), want);
    }

    /// **What the trim takes off the page as it ships** (#1869 PR 1): every
    /// script line in code, so the card carries Preact and its blocks.
    #[test]
    fn the_shipped_page_has_no_indented_code() {
        let shipped = as_shipped(index_html());
        let mut js = Js::default();
        let mut in_script = false;
        let mut indented = Vec::new();
        for line in shipped.lines() {
            let t = line.trim();
            if in_script && js.in_code() && line.starts_with([' ', '\t']) && !t.is_empty() {
                indented.push(line.to_string());
            }
            if in_script {
                js.scan(line, false);
            }
            if t.contains("</script>") {
                in_script = false;
                js = Js::default();
            } else if t.starts_with("<script") && !t.contains("src=") {
                in_script = true;
            }
        }
        assert!(
            indented.is_empty(),
            "{:?}",
            &indented[..indented.len().min(5)]
        );
        // **A floor, not a target**: a line inside a template literal is left
        // as written, and htm's markup is one, so what the trim takes off
        // shrinks as screens move to Preact (31,852 bytes at PR 1, 29,026 at
        // PR 4a). It still takes off this much at the least.
        assert!(
            shipped.len() + 10_000 < as_shipped_before_the_trim(index_html()).len(),
            "the trim took off little: {} of {}",
            shipped.len(),
            as_shipped_before_the_trim(index_html()).len()
        );
    }
    /// The page with only its comment lines left out, as before the trim.
    fn as_shipped_before_the_trim(page: &str) -> String {
        let trimmed = trim_page(page, false);
        let mut lines = trimmed.split_inclusive('\n');
        let mut out = String::new();
        let mut next = lines.next();
        for line in page.split_inclusive('\n') {
            match next {
                Some(k) if k == line || k == line.trim_start_matches([' ', '\t']) => {
                    out.push_str(line);
                    next = lines.next();
                }
                _ => {}
            }
        }
        out
    }

    #[test]
    fn the_shipped_page_squeezes_only_script_separators() {
        let page = r#"<script>
  const a = f( x, y ); const b = { a: 1 };
  const t = `a, b = ( ) ${ f( a, b ) } z`;
  const s = "a, b"; const r = /a, b[ )]/; // a, b
  return x + +y - -z;
  return
  ( x );
</script>
<div>( a, b )</div>
"#;
        let want = r#"<script>
const a=f(x,y);const b={a:1};
const t= `a, b = ( ) ${f(a,b)} z`;
const s="a, b";const r= /a, b[ )]/;// a, b
return x + +y - -z;
return
(x);
</script>
<div>( a, b )</div>
"#;
        assert_eq!(as_shipped(page), want);
    }

    /// **The app's icon is a full-bleed 256 × 256 square with nothing
    /// see-through** (#1872, #2143): Delta Chat rounds and crops it itself, so
    /// a transparent corner would show. RGB or a palette, and no `tRNS`. The
    /// house logo is 249 px wide at its source, so 256 is not a blow-up.
    #[test]
    fn the_icon_is_256_square_and_opaque() {
        assert_eq!(&ICON[..8], b"\x89PNG\r\n\x1a\n");
        let be = |at: usize| u32::from_be_bytes(ICON[at..at + 4].try_into().unwrap());
        assert_eq!(&ICON[12..16], b"IHDR");
        assert_eq!((be(16), be(20)), (256, 256));
        assert!(
            matches!(ICON[25], 2 | 3),
            "colour type {}: with alpha",
            ICON[25]
        );
        let mut at = 8;
        while at < ICON.len() {
            let kind = &ICON[at + 4..at + 8];
            assert_ne!(kind, b"tRNS", "a see-through colour");
            at += 12 + be(at) as usize;
        }
        assert!(ICON.len() < 64_000, "{} bytes", ICON.len());
        assert!(
            !std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("app/icon.svg")
                .exists(),
            "icon.svg drew the card icon this replaced"
        );
    }

    /// **Every vendored file is the one `vendor/VENDORED.md` names** (#1869
    /// PR 1): its SHA-256 as the table has it, every file in `vendor/` in the
    /// table, and every row's file there. Nothing is fetched to check it.
    #[test]
    fn every_vendored_file_is_the_one_this_table_names() {
        use sha2::Digest as _;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor");
        let table = std::fs::read_to_string(dir.join("VENDORED.md")).unwrap();
        let mut named = std::collections::BTreeMap::new();
        for row in table.lines().filter(|l| l.starts_with("| `")) {
            let cells: Vec<&str> = row.split('|').map(|c| c.trim().trim_matches('`')).collect();
            named.insert(cells[1].to_string(), cells[5].to_string());
        }
        let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n != "VENDORED.md")
            .collect();
        on_disk.sort();
        assert_eq!(
            on_disk,
            named.keys().cloned().collect::<Vec<_>>(),
            "vendor/ and VENDORED.md differ"
        );
        for (file, want) in &named {
            let bytes = std::fs::read(dir.join(file)).unwrap();
            let got: String = sha2::Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            assert_eq!(&got, want, "{file} is not the file VENDORED.md names");
        }
        // And each is in the page, as it is.
        for (src, _, part) in PARTS
            .iter()
            .filter(|(src, _, _)| src.starts_with("../vendor/"))
        {
            let file = src.trim_start_matches("../vendor/");
            assert!(named.contains_key(file), "{src} is not in VENDORED.md");
            assert_eq!(*part, std::fs::read_to_string(dir.join(file)).unwrap());
        }
        assert_eq!(named.len(), 4);
    }

    /// **No part puts markup in as markup through Preact** (#1869 PR 1):
    /// `dangerouslySetInnerHTML` is named by no part. Preact puts every value
    /// in as text, so nothing is escaped by hand (`esc()` went in #1869
    /// step 8).
    #[test]
    fn no_part_names_dangerously_set_inner_html() {
        let parts: Vec<&str> = PARTS
            .iter()
            .filter(|(src, _, _)| src.starts_with("parts/"))
            .map(|(src, _, _)| *src)
            .collect();
        assert!(parts.len() > 20, "{parts:?}");
        for (src, _, part) in PARTS.iter().filter(|(src, _, _)| src.starts_with("parts/")) {
            assert!(
                !part.contains("dangerouslySetInnerHTML") && !part.contains("__html"),
                "{src} puts markup in through Preact"
            );
        }
        assert!(!MARKUP.contains("dangerouslySetInnerHTML"));
    }

    /// **No part writes markup into the page** (#1869 step 8): Preact draws
    /// every screen, so nothing sets `innerHTML` or `outerHTML`, adds to
    /// either, or calls `insertAdjacentHTML` or `document.write`. Reading
    /// `innerHTML` is fine.
    #[test]
    fn no_part_writes_markup() {
        let writes = |src: &str| {
            src.contains("insertAdjacentHTML")
                || src.contains("document.write")
                || src.match_indices("HTML").any(|(i, _)| {
                    let (before, after) = (&src[..i], src[i + 4..].trim_start());
                    (before.ends_with(".inner") || before.ends_with(".outer"))
                        && (after.starts_with("+=")
                            || (after.starts_with('=')
                                && !after.starts_with("==")
                                && !after.starts_with("=>")))
                })
        };
        assert!(writes("box.innerHTML = h;") && writes("b.outerHTML += x"));
        assert!(!writes("const t = box.innerHTML;") && !writes("a.innerHTML === b"));
        for (src, _, part) in PARTS.iter().filter(|(src, _, _)| src.starts_with("parts/")) {
            assert!(!writes(part), "{src} writes markup into the page");
        }
    }

    #[test]
    fn the_card_carries_the_three_files_the_format_requires() {
        let bytes = card(GOLDEN_PK, false, false, "").unwrap();
        assert!(bytes.len() > 1000, "suspiciously small: {}", bytes.len());
        // **Past dc-core's 140 KiB, an encrypted send is split** into pre-
        // and post-messages that arrive an IMAP cycle apart. Yuki let the card
        // go over it (2026-11-03, measured at 140,036 bytes in #1451), so
        // this only catches a card grown by accident.
        // **170,000 since #1829** (2026-11-21): Browse & search is 2.2 KB of
        // the card deflated, and the card was at 159,000 before it.
        // **172,000 since #1982** (2026-11-24): the pickers the page draws in
        // place of the phone's own are 1 KB of it, and the card was at
        // 169,799 before them.
        // **#2087** (2026-11-30): tags on tasks (the bar, What's
        // left, + Tag, and the chip in New task) took the card to 176,469,
        // MEASURED, and **the trim came first**: the shipper now leaves out a
        // script's `/* */` comments that are whole lines (`as_shipped`), 3,169
        // bytes of the card deflated, so it was 173,300 (before: 176,469;
        // after: 173,300). With Report a problem (#2090) and the signing tool
        // (#2095) on main it is **174,136** at v1.70.
        // **200,000 since Yuki's OK** (2026-11-30, 07:31: "We can increase the
        // size of the app"): the card may grow, and no trim has to come first
        // (#1869's pick 4 is replaced). This only catches a card grown by
        // accident; raise it, with the reason here, when a feature needs it.
        // **225,000 since #2143** (2026-12-03): Yuki's house logo as the icon
        // was 48,390 bytes (the flat redraw was 5,362: the logo is shaded, and
        // a PNG does not deflate), which took the card from 175,000 to
        // 218,486, MEASURED. A 256-colour copy would be about half that, and
        // is the way back if Yuki wants the card smaller.
        // #2253 repacks the identical IDAT stream with zlib (level 9,
        // windowBits 12, memLevel 7, Z_FILTERED). No change to the pixels.
        assert!(
            bytes.len() < 225_000,
            "a card this big grew by accident: {}",
            bytes.len()
        );
    }

    #[test]
    fn a_row_maps_onto_what_the_card_reads() {
        let t = store();
        let tr = t
            .create(vilago_core::NewRow {
                conv: ConvId("room1".into()),
                by: Some(agent("j2")),
                verb: Verb::Review,
                pointer: Pointer::new("#42").unwrap(),
                to: agent("j1"),
                note: Some("before friday".into()),
                ..Default::default()
            })
            .unwrap();
        let rows = t.rows().unwrap();
        let f = facts(&rows, &humans(), None, &People::new(), &Rooms::new(), None);
        assert_eq!(f["type"], "facts");
        let r = &f["rows"][0];
        assert_eq!(r["id"], tr.id.0);
        // Lowercase: the card's CSS keys off `s-open`, `s-claimed` and so on,
        // so a Debug-cased "Open" would silently match no rule and the state
        // bar -- the thing you are meant to find by scanning -- would vanish.
        assert_eq!(r["state"], "open");
        assert_eq!(r["verb"], "review");
        assert_eq!(r["to"], "j1");
        assert_eq!(
            r["notes"],
            json!([{"by": "Du - j2", "act": "asked", "at": tr.at, "text": "before friday"}])
        );
    }

    /// **An open row carries its last 5 notes, and a settled row only its
    /// final one** (#535), each with who wrote it and what they did.
    #[test]
    fn a_live_row_carries_its_last_five_notes_and_a_settled_row_its_last() {
        let t = store();
        let conv = ConvId("room1".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j1"),
                note: Some("ask".into()),
                ..Default::default()
            })
            .unwrap();
        // Declined and reopened three times: seven notes in all.
        for i in 0..3 {
            t.append(
                &made.id,
                &conv,
                Some(agent("j1")),
                TaskAct::Declined {
                    note: Some(format!("no {i}")),
                    files: Vec::new(),
                    dropped: false,
                },
            )
            .unwrap();
            t.append(
                &made.id,
                &conv,
                Some(agent("j2")),
                TaskAct::Reopened {
                    note: Some(format!("again {i}")),
                },
            )
            .unwrap();
        }
        let texts = |f: &Value| -> Vec<String> {
            f["rows"][0]["notes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| {
                    format!(
                        "{} {}: {}",
                        n["by"].as_str().unwrap(),
                        n["act"].as_str().unwrap(),
                        n["text"].as_str().unwrap()
                    )
                })
                .collect()
        };
        let live = facts(
            &t.rows().unwrap(),
            &humans(),
            None,
            &People::new(),
            &Rooms::new(),
            None,
        );
        assert_eq!(
            texts(&live),
            [
                "Du - j2 reopened: again 0",
                "Unu - j1 handed back: no 1",
                "Du - j2 reopened: again 1",
                "Unu - j1 handed back: no 2",
                "Du - j2 reopened: again 2",
            ]
        );
        t.append(
            &made.id,
            &conv,
            Some(agent("j1")),
            TaskAct::Closed {
                note: Some("done".into()),
                files: Vec::new(),
                decided: false,
                links: Vec::new(),
            },
        )
        .unwrap();
        let settled = facts(
            &t.rows().unwrap(),
            &humans(),
            None,
            &People::new(),
            &Rooms::new(),
            None,
        );
        assert_eq!(texts(&settled), ["Unu - j1 finished: done"]);
        assert_eq!(
            t.rows().unwrap()[0].notes.len(),
            8,
            "the store keeps every note"
        );
    }

    /// **A row from another chat carries its chat's name, and a row of this
    /// card's chat none** (#576).
    #[test]
    fn a_row_from_another_chat_carries_its_name() {
        let t = store();
        for room in ["room1", "crew"] {
            t.create(vilago_core::NewRow {
                conv: ConvId(room.into()),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new(format!("docs/{room}.md")).unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        }
        let rooms = Rooms::from([("crew".to_string(), "Crew".to_string())]);
        let f = facts(
            &t.rows().unwrap(),
            &humans(),
            None,
            &People::new(),
            &rooms,
            None,
        );
        let by_pointer = |p: &str| {
            f["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["pointer"] == p)
                .unwrap()
                .clone()
        };
        assert_eq!(by_pointer("docs/crew.md")["room"], "Crew");
        assert!(by_pointer("docs/room1.md").get("room").is_none());
    }

    /// **The card's note cap is the harness's** (#535): two literals in two
    /// languages, so a test says they agree.
    #[test]
    fn the_card_caps_notes_as_the_harness_does() {
        let html = index_html();
        let at = html.find("const NOTE_MAX = ").expect("the card's NOTE_MAX") + 17;
        let n: usize = html[at..at + html[at..].find(';').unwrap()]
            .parse()
            .unwrap();
        assert_eq!(n, vilago_core::NOTE_MAX);
    }

    /// **A long title is three lines in the list** (titles of 300, Yuki
    /// 2026-10-23): a task's row cuts it there, and its page shows it whole.
    /// Other lists' rows (people, jobs, what waits) are as they were.
    #[test]
    fn a_long_title_is_three_lines_in_the_list() {
        let html = index_html();
        let rule = html
            .lines()
            .find(|l| l.starts_with(".item[data-sheet] .ti {"))
            .expect("a task row's title rule");
        assert!(
            rule.contains("-webkit-line-clamp:3") && rule.contains("overflow:hidden"),
            "{rule}"
        );
        assert!(
            html.lines()
                .filter(|l| l.starts_with(".ptitle") || l.starts_with("textarea.ptitle"))
                .all(|l| !l.contains("line-clamp")),
            "the page's title is whole"
        );
    }

    /// **And its title cap** (#1075): New task says it before sending, so
    /// a long title is never sent to be refused, or dropped past 400.
    #[test]
    fn the_card_caps_titles_as_the_harness_does() {
        let html = index_html();
        let at = html
            .find("const TITLE_MAX = ")
            .expect("the card's TITLE_MAX")
            + 18;
        let n: usize = html[at..at + html[at..].find(';').unwrap()]
            .parse()
            .unwrap();
        assert_eq!(n, vilago_core::TITLE_MAX);
    }

    /// A done row is reopened, and still takes a note (#1071).
    #[test]
    fn a_terminal_row_offers_only_reopen_and_a_note() {
        let t = store();
        let made = t
            .create(vilago_core::NewRow {
                conv: ConvId("r".into()),
                by: Some(agent("j2")),
                verb: Verb::Do,
                pointer: Pointer::new("#1").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        t.append(
            &made.id,
            &ConvId("r".into()),
            Some(agent("j1")),
            TaskAct::Closed {
                decided: false,
                note: None,
                files: Vec::new(),
                links: Vec::new(),
            },
        )
        .unwrap();
        let f = facts(
            &t.rows().unwrap(),
            &humans(),
            None,
            &People::new(),
            &Rooms::new(),
            None,
        );
        assert_eq!(f["rows"][0]["state"], "closed");
        assert_eq!(f["rows"][0]["legal"], json!(["reopen", "note"]));
    }

    #[test]
    fn agent_move_requires_the_assignment_seen_and_a_target() {
        let mut tap = json!({"type":"act","id":"t4","action":"move","to":"j1"});
        assert!(parse_act(&tap).is_none());
        tap["assignment"] = json!(0);
        assert_eq!(parse_act(&tap).unwrap().to.as_deref(), Some("j1"));
        tap["to"] = json!(null);
        assert!(parse_act(&tap).is_none());
    }

    #[test]
    fn an_act_is_read_from_the_payload() {
        let a = parse_act(&json!({"type":"act","id":"t4","action":"close","note":"done"})).unwrap();
        assert_eq!(a.id, TaskId("t4".into()));
        assert_eq!(a.action, "close");
        assert_eq!(a.note.as_deref(), Some("done"));
    }

    #[test]
    fn an_invented_action_is_refused_rather_than_carried() {
        // The payload is written by a webview on somebody else's device. An
        // unknown action must not travel further as a string somebody else
        // chose -- n-way's #1020 forged a whole log line that way.
        assert!(parse_act(&json!({"type":"act","id":"t4","action":"delete_everything"})).is_none());
        assert!(parse_act(&json!({"type":"act","id":"","action":"close"})).is_none());
        assert!(parse_act(&json!({"type":"facts","rows":[]})).is_none());
        assert!(parse_act(&json!({"id":"t4","action":"close"})).is_none());
    }

    /// **A tap's row id is a row id** (#1529, S14): `t` and its digits, at
    /// most 64 long. One with a line break in it forged a log line, and its
    /// refusal was sent to every member's card; an open tap's id the same.
    #[test]
    fn an_act_id_with_a_newline_is_no_tap() {
        let forged = "t1\nvilago: applied close to t5 from the board";
        let long = format!("t{}", "1".repeat(64));
        let at_most = format!("t{}", "1".repeat(63));
        for id in [
            forged,
            "t",
            "5",
            "x1",
            "t 1",
            "t-1",
            "t1x",
            "t\u{0661}",
            long.as_str(),
        ] {
            assert!(
                parse_act(&json!({"type": "act", "id": id, "action": "close", "self": "h"}))
                    .is_none(),
                "an act on {id:?}"
            );
            assert!(
                parse_open(&json!({"type": "open", "id": id, "file": 0, "self": "h"})).is_none(),
                "an open of {id:?}"
            );
        }
        for id in ["t1", " t42 ", at_most.as_str()] {
            let a = parse_act(&json!({"type": "act", "id": id, "action": "close", "self": "h"}))
                .unwrap_or_else(|| panic!("an act on {id:?}"));
            assert_eq!(a.id.0, id.trim());
            assert!(
                parse_open(&json!({"type": "open", "id": id, "file": 0, "self": "h"})).is_some(),
                "an open of {id:?}"
            );
        }
    }

    #[test]
    fn the_actor_arrives_as_a_claim_and_is_named_as_one() {
        // dc-core stores no sender for a status update, so the app's stamped
        // `self` is the only signal there is. It must survive parsing -- the
        // authority rules need somebody to check -- but it must never be
        // mistaken for a resolved identity, which is what the field name and
        // this test are for.
        let a =
            parse_act(&json!({"type":"act","id":"t4","action":"close","self":"yuki@x"})).unwrap();
        assert_eq!(a.claimed_by.as_deref(), Some("yuki@x"));

        // An unsigned tap is legal to parse and must be refused later by
        // whoever needs an actor, rather than defaulting to somebody.
        let anon = parse_act(&json!({"type":"act","id":"t4","action":"close"})).unwrap();
        assert_eq!(anon.claimed_by, None);
    }

    #[test]
    fn dc_cores_own_response_shape_is_read_correctly() {
        // The EXACT shape dc-core returns: get_webxdc_status_updates ends
        // `Ok(format!("[{json}]"))`, so the caller must NOT bracket it again.
        // Wrapping it twice makes every payload lookup miss, silently.
        let raw = r#"[{"payload":{"type":"act","id":"t4","action":"close","self":"yuki@x"},"serial":7,"max_serial":9},
{"payload":{"type":"facts","rows":[]},"serial":8,"max_serial":9}]"#;
        let acts = acts_in(raw);
        assert_eq!(acts.len(), 1, "one act and one facts push: {acts:?}");
        assert_eq!(acts[0].0, 7);
        assert_eq!(acts[0].1.action, "close");
        assert_eq!(acts[0].1.claimed_by.as_deref(), Some("yuki@x"));

        // The cursor must clear the facts push too, or it never advances and
        // an unprunable log is re-scanned forever.
        assert_eq!(high_serial(raw), 8);
    }

    #[test]
    fn a_double_bracketed_response_yields_nothing() {
        // The bug this pins, written out: if a caller wraps dc-core's already
        // bracketed output, every element is an array and no payload is found.
        let inner =
            r#"[{"payload":{"type":"act","id":"t4","action":"close","self":"yuki@x"},"serial":7}]"#;
        assert_eq!(acts_in(inner).len(), 1);
        assert!(
            acts_in(&format!("[{inner}]")).is_empty(),
            "double bracketing must not silently half-work"
        );
    }
}

/// **A turn that stopped, as the room needs it said.**
///
/// Distinct from [`TaskAct::Failed`] and the distinction is the whole reason
/// this exists. `Failed` is a DECISION -- the right person tried and the world
/// resisted, and the row moves to a terminal state carrying a note. A turn that
/// stops never got to decide anything: the model timed out, the credential was
/// refused, the process died. The row is still claimed, still that agent's, and
/// nothing about it has changed.
///
/// Rendering the second as the first would tell the room work was abandoned
/// when it was interrupted; saying nothing at all -- which is what happened
/// until now -- tells the room the agent is still thinking. MEASURED live
/// 2026-09-17: j1's work turn on #t77 stopped twice, 301 seconds after its last
/// tool call each time, and the board said `Claimed` throughout. From outside,
/// a stopped turn and a working one are the same picture.
///
/// `agent` is the name the line says, or `None` in that agent's own
/// one-to-one (#1068), where there is no other agent to tell it from.
pub fn turn_stopped(agent: Option<&str>, row: Option<&Row>, reason: &str) -> String {
    // The row's title (#533), or "a task" when the row cannot be read --
    // never its number (#1070 PR 2b).
    let what = row
        .map(|r| r.headline().to_string())
        .unwrap_or_else(|| "a task".to_string());
    match agent {
        Some(agent) => format!(
            "⚠️ {agent} stopped on {what}: {}. It's still {agent}'s.",
            why(reason)
        ),
        None => format!(
            "⚠️ Stopped on {what}: {}. It's still on its list.",
            why(reason)
        ),
    }
}

/// **[`turn_stopped`] with no reason** (#971 F-b; Yuki, 2026-10-24): what a
/// group with a visitor is told, since the reason can carry what the CLI
/// printed. Always named: a visitor is never in an agent's one-to-one.
pub fn turn_stopped_quietly(agent: &str, row: Option<&Row>) -> String {
    let what = row
        .map(|r| r.headline().to_string())
        .unwrap_or_else(|| "a task".to_string());
    format!("⚠️ {agent} stopped on {what}. It's still {agent}'s.")
}

/// The cause, in words a person can act on.
///
/// **Classified rather than quoted.** A provider's error is a paragraph of JSON
/// with a stack under it, and pasting that into a chat spends the room's
/// attention to say "something went wrong" -- which the line already says. What
/// a person needs is which KIND, because each has a different next move: wait,
/// log in, change the model, look at the log.
///
/// Unrecognised falls through to the first line, bounded. An unknown cause
/// quoted badly is still more use than an unknown cause hidden.
fn why(reason: &str) -> String {
    // **Its ceiling** (#1816), first: it carries on, and the install key and
    // the row's id in its words aren't for a person.
    if let Some(at) = reason.find(" limit for one turn") {
        let limit = reason[..at]
            .rfind("reached the ")
            .map(|from| &reason[from + "reached ".len()..at])
            .unwrap_or("its time");
        return format!("it reached {limit} limit for one turn");
    }
    let low = reason.to_lowercase();
    if low.contains("timed out") || low.contains("timeout") || low.contains("deadline") {
        return "the model did not answer in time".into();
    }
    if low.contains("oauth") || low.contains("failed to authenticate") || low.contains("401") {
        return "its credentials were refused".into();
    }
    // A provider that accepts the request, returns success, and sends no body.
    // Named because it is not a fault in anything here and retrying is the only
    // thing to do about it -- MEASURED four times on one row.
    if low.contains("empty body") || low.contains("answered with nothing") {
        return "the provider accepted the request and answered with nothing".into();
    }
    if low.contains("429") || low.contains("rate limit") {
        return "the provider is rate limiting it".into();
    }
    if low.contains("panic") {
        return "the harness crashed handling it".into();
    }
    if low.contains("context length") || low.contains("too long") {
        return "the conversation no longer fits the model".into();
    }
    let first = reason.lines().next().unwrap_or(reason).trim();
    first.chars().take(120).collect()
}

#[cfg(test)]
mod a_turn_that_stopped {
    use super::*;
    use vilago_core::{Pointer, State, Verb};

    fn row() -> Row {
        Row {
            approval: None,
            notes: Vec::new(),
            title: None,
            id: TaskId("t77".into()),
            verb: Verb::Do,
            pointer: Pointer("docs/spec.md".into()),
            state: State::Claimed,
            poster: None,
            for_whom: None,
            addressee: vilago_core::Party::Agent {
                instance: vilago_core::InstanceKey::new("yuki", "j1"),
            },
            ask_note: None,
            outcome_note: None,
            produced: Vec::new(),
            last_moved: 1,
            moved_at: 1,
            conv: vilago_core::ConvId("crew2".into()),
            origin: vilago_core::ConvId("crew2".into()),
            opens: None,
            choices: None,
            dropped: false,
            kind: vilago_core::RowKind::Agent,
            created_at: 0,
            due: None,
            later: None,
            person_notes: None,
            repeat: None,
            repeats: None,
            offers: Vec::new(),
            ended_by: None,
            ended_at: 0,
            handed_by: None,
            handed_at: 0,
            handed_seq: 0,
            stopped: None,
            waiting: None,
            answered: None,
            mark: None,
            paused: None,
            held: None,
            after: Vec::new(),
            parent: None,
            titled_by: None,
            raised_from: None,
            links: Vec::new(),
            produced_in: Default::default(),
            outputs: Vec::new(),
            tags: Vec::new(),
        }
    }

    #[test]
    fn agent_move_only_on_live_or_declined_work() {
        let mut r = row();
        r.handed_seq = 71;
        for state in [
            State::Open,
            State::Claimed,
            State::Declined,
            State::Asked,
            State::Closed,
            State::Failed,
            State::Cancelled,
        ] {
            r.state = state;
            let card = row_for(&r, &vilago_core::Humans::default());
            assert_eq!(
                card.legal.iter().any(|a| a == "move"),
                matches!(state, State::Open | State::Claimed | State::Declined)
            );
            assert_eq!(serde_json::to_value(card).unwrap()["assignment"], 71);
        }
    }

    /// **A card offers no act on an approval row** (#840), as `authorize`
    /// refuses every one: the row is moved by the harness alone.
    #[test]
    fn an_approval_row_offers_no_acts() {
        let mut r = row();
        assert!(
            !row_for(&r, &vilago_core::Humans::default())
                .legal
                .is_empty(),
            "a plain claimed row offers its acts"
        );
        r.approval = Some("installs:12".into());
        assert!(row_for(&r, &vilago_core::Humans::default())
            .legal
            .is_empty());
    }

    /// **The line has to say the row did not move.** A stopped turn leaves the
    /// row exactly where it was, and a reader who takes "stopped" to mean
    /// "given up on" will re-raise work somebody is still holding.
    #[test]
    fn it_names_the_agent_the_row_the_cause_and_that_nothing_moved() {
        let r = row();
        let s = turn_stopped(Some("j1"), Some(&r), "request timed out after 300s");
        assert!(s.starts_with("⚠️ j1 stopped on docs/spec.md: "), "{s}");
        assert!(!s.contains("#t77"), "named, not numbered: {s}");
        assert!(s.contains("did not answer in time"), "{s}");
        assert!(s.contains("still j1's"), "the row did not move: {s}");
    }

    /// **A ceiling stop in plain words** (#1816): the limit, and no install
    /// key or row id.
    #[test]
    fn a_ceiling_stop_says_the_limit_and_no_key_or_row() {
        let reason = "yuki/j8 reached the 3-hour limit for one turn on t7563 and was stopped. \
                      The row stays yuki/j8's, Claimed, and carries on by itself: its next \
                      turn picks up from its notes, up to 3 times, and then it waits for its \
                      person. Don't raise a new row for the same work.";
        let s = turn_stopped(Some("j8"), Some(&row()), reason);
        assert_eq!(
            s,
            "⚠️ j8 stopped on docs/spec.md: it reached the 3-hour limit for one turn. It's \
             still j8's."
        );
        assert!(!s.contains("yuki/j8") && !s.contains("t7563"), "{s}");
    }

    /// **Quietly, no reason** (#971 F-b): the task and that it is still the
    /// agent's.
    #[test]
    fn quietly_it_names_the_agent_and_the_row_and_no_cause() {
        let s = turn_stopped_quietly("j1", Some(&row()));
        assert_eq!(s, "⚠️ j1 stopped on docs/spec.md. It's still j1's.");
    }

    /// **Unnamed in its own one-to-one** (#1068): what stopped and why, and
    /// that it is still the agent's.
    #[test]
    fn in_its_one_to_one_a_stopped_turn_does_not_name_the_agent() {
        let r = row();
        let s = turn_stopped(None, Some(&r), "request timed out after 300s");
        assert!(s.starts_with("⚠️ Stopped on docs/spec.md: "), "{s}");
        assert!(s.contains("did not answer in time"), "{s}");
        assert!(s.ends_with(" It's still on its list."), "{s}");
        assert!(!s.contains("j1"), "{s}");
    }

    /// **Each cause has a different next move**, which is the only reason to
    /// classify rather than quote: wait, log in, change the model, read the log.
    #[test]
    fn the_causes_a_person_would_act_on_differently_read_differently() {
        for (raw, want) in [
            (
                "openrouter request timed out after 300s",
                "did not answer in time",
            ),
            (
                "returned 401 Unauthorized: invalid api key",
                "credentials were refused",
            ),
            ("returned 429: rate limited", "rate limiting"),
            ("the turn panicked; see the log", "harness crashed"),
            (
                "openrouter returned 200 OK with an EMPTY body -- it accepted the request",
                "answered with nothing",
            ),
            (
                "400: this model's maximum context length is 8192 tokens",
                "no longer fits",
            ),
        ] {
            let s = why(raw);
            assert!(s.contains(want), "{raw:?} read as {s:?}, wanted {want:?}");
        }
    }

    /// **An unknown cause is quoted, not hidden.** Badly quoted beats absent:
    /// the room at least learns there is something to go and read.
    #[test]
    fn an_unrecognised_cause_falls_through_to_its_first_line_bounded() {
        let s = why("something nobody anticipated\nwith a stack trace\nunder it");
        assert_eq!(s, "something nobody anticipated", "first line only");
        let long = why(&"x".repeat(400));
        assert_eq!(
            long.chars().count(),
            120,
            "bounded: {}",
            long.chars().count()
        );
    }

    /// A row the caller could not find still produces a usable line --
    /// silence is what this replaces -- and no number, which people don't see.
    #[test]
    fn it_works_without_the_row() {
        let s = turn_stopped(Some("j1"), None, "timed out");
        assert!(
            s.starts_with("⚠️ j1 stopped on a task: ") && s.contains("still j1's"),
            "{s}"
        );
        assert!(!s.contains('#'), "no number for people (#1070 PR 2b): {s}");
    }
}

/// **An anchor has to name a file, not just a fragment.**
#[cfg(test)]
mod where_a_line_points {
    use super::tests::{agent, humans, store};
    use super::*;
    use vilago_core::{ConvId, Pointer, Verb};

    /// MEASURED 2026-09-18, the first time anybody tapped one: the app opened
    /// on `Request Error: "/" not found`.
    ///
    /// A bare `#row-<id>` is a RELATIVE url. Delta Chat resolves it against the
    /// app's root and asks dc-core for that, and dc-core strips the leading
    /// slash before looking the rest up in the archive -- so `/` becomes a
    /// lookup for the empty string, which no archive contains:
    ///
    /// ```text
    /// let name = if name.starts_with('/') { name.split_at(1).1 } else { name };
    /// find_zip_entry(archive, name).ok_or_else(|| anyhow!("no entry found for {name}"))?
    /// ```
    ///
    /// `index.html#row-<id>` names an entry that is really there -- and one
    /// dc-core guarantees is there, since an archive without `index.html` at
    /// the root is refused as a webxdc at all.
    #[test]
    fn an_anchor_names_an_entry_the_archive_actually_has() {
        let t = store();
        let conv = ConvId("room1".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("scout")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/plan.md").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let out = moved(&[made], &t.rows().unwrap(), &humans(), None);
        assert_eq!(out.len(), 1);
        let a = &out[0].anchor;
        assert!(
            a.starts_with("index.html#"),
            "a bare fragment resolves to the app root, which is not a file: {a}"
        );
        assert!(a.ends_with("#row-t1"), "{a}");
        // And the fragment is still what the card reads out of `location.hash`.
        assert_eq!(a.split('#').nth(1), Some("row-t1"));
    }
}

/// **Names on a card once there are two people, and whom a row is for**
/// (#688).
#[cfg(test)]
mod attribution {
    use super::*;
    use vilago_core::{ConvId, ForWhom, InstanceKey, Pointer, Tasks, Verb};

    fn two() -> Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .person("mia")
            .agent("m3")
            .account(3)
            .build()
    }

    fn agent(p: &str, a: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new(p, a),
        }
    }

    /// j1 asked m3, for `for_whom`.
    fn asked(for_whom: Option<ForWhom>) -> Row {
        ask(for_whom, false)
    }

    /// j1 asked m3, for `for_whom`; `waiting` makes it wait for Mia's answer.
    fn ask(for_whom: Option<ForWhom>, waiting: bool) -> Row {
        let t = Tasks::open(&vilago_core::test_support::scratch("vilagoattrib")).unwrap();
        t.create_checked(
            vilago_core::NewRow {
                conv: ConvId("family".into()),
                by: Some(agent("yuki", "j1")),
                verb: Verb::Do,
                pointer: Pointer::new("poster.md").unwrap(),
                to: agent("mia", "m3"),
                title: Some("design the poster".into()),
                for_whom,
                asked: waiting,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
        t.rows().unwrap().remove(0)
    }

    /// **A seat card carries its agent's standing yeses, and a control on
    /// each row that agent does for another person** (#689). Not on Mia's
    /// own request, not on a row still waiting for her answer, not on a row
    /// of another seat's, and nothing at all on a card that is nobody's seat.
    #[test]
    fn a_seat_card_carries_its_standing_yeses_and_the_rows_their_control() {
        let yuki = HumanId("yuki".into());
        let for_yuki = asked(Some(ForWhom::Person {
            human: yuki.clone(),
            unattended: false,
            call_when_done: false,
        }));
        let hers = asked(Some(ForWhom::Person {
            human: HumanId("mia".into()),
            unattended: false,
            call_when_done: false,
        }));
        let waiting = ask(
            Some(ForWhom::Person {
                human: yuki.clone(),
                unattended: false,
                call_when_done: false,
            }),
            true,
        );
        assert_eq!(waiting.state, State::Asked, "the premise");
        let m3 = Seat {
            agent: InstanceKey::new("mia", "m3"),
            allowed: vec![yuki.clone()],
            zone: None,
            conv: vilago_core::ConvId("seat".into()),
        };
        let rows = [for_yuki.clone(), hers, waiting];
        let f = facts(
            &rows,
            &two(),
            None,
            &People::new(),
            &Rooms::new(),
            Some(&m3),
        );
        assert_eq!(
            f["standing"],
            json!({"agent": "m3", "allowed": [{"forWhom": "yuki", "name": "Yuki"}]})
        );
        let controls: Vec<Value> = f["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.get("standing").cloned().unwrap_or(Value::Null))
            .collect();
        assert_eq!(
            controls,
            vec![
                json!({"forWhom": "yuki", "allowed": true}),
                Value::Null,
                Value::Null
            ]
        );
        let not_yet = Seat {
            agent: InstanceKey::new("mia", "m3"),
            allowed: Vec::new(),
            zone: None,
            conv: vilago_core::ConvId("seat".into()),
        };
        assert_eq!(
            row_standing(&for_yuki, &not_yet),
            Some(RowStanding {
                for_whom: "yuki".into(),
                allowed: false
            })
        );
        let j1 = Seat {
            agent: InstanceKey::new("yuki", "j1"),
            allowed: Vec::new(),
            zone: None,
            conv: vilago_core::ConvId("seat".into()),
        };
        assert_eq!(row_standing(&for_yuki, &j1), None, "m3's row on j1's seat");
        let nobodys = facts(
            &[for_yuki],
            &two(),
            None,
            &People::new(),
            &Rooms::new(),
            None,
        );
        assert!(nobodys.get("standing").is_none(), "{nobodys}");
        assert!(nobodys["rows"][0].get("standing").is_none(), "{nobodys}");
    }

    /// **A row's flow goes out on a seat card only** (#804): a group's card
    /// draws no button for it.
    /// **Every flow a row may open has its button** (#804; #1201's
    /// `setup-site`): each of [`vilago_core::task::FLOWS`] is in the card's `BUILT`
    /// and has its label, so no row of the harness's shows without one.
    #[test]
    fn every_flow_a_row_may_open_has_its_button() {
        // **Read from Setup's registry** (#1623): the Setup screens are one
        // list now, and `built`/`opens` are where its names and labels live.
        // The two that are not Setup keep their own lists, read apart.
        let page = index_html();
        let between = |from: &str, to: &str| {
            let s = page
                .find(from)
                .unwrap_or_else(|| panic!("the page's {from}"));
            page[s..][..page[s..].find(to).unwrap_or_else(|| panic!("{from}'s end"))].to_string()
        };
        let registry = between("const SETUP_SCREENS = [", "\n];");
        let hand = between("const NOT_SETUP_BUILT = [", "];");
        let hand_labels = between("const NOT_SETUP_LABELS = {", "};");
        for f in vilago_core::task::FLOWS {
            let in_hand = hand.contains(&format!("\"{f}\""));
            let in_registry = registry.contains(&format!("\"{f}\":"));
            if !in_registry {
                assert!(in_hand, "{f} is neither a Setup screen nor hand-listed");
                assert!(
                    hand_labels.contains(&format!("\"{f}\":")),
                    "{f} has no label"
                );
                continue;
            }
            // A Setup screen says it is built and gives its own label.
            let at = registry.find(&format!("\"{f}\":")).unwrap();
            let before = &registry[..at];
            assert!(
                before.rfind("built: true").is_some(),
                "{f} is a Setup screen with no label but is not built"
            );
        }
    }

    #[test]
    fn a_rows_flow_is_on_a_seat_card_only() {
        let mut row = asked(None);
        row.opens = Some("new-agent".into());
        let seat = Seat {
            agent: InstanceKey::new("yuki", "j1"),
            allowed: Vec::new(),
            zone: None,
            conv: vilago_core::ConvId("seat".into()),
        };
        let on = |seat: Option<&Seat>| {
            facts(
                &[row.clone()],
                &two(),
                None,
                &People::new(),
                &Rooms::new(),
                seat,
            )["rows"][0]
                .get("opens")
                .cloned()
        };
        assert_eq!(on(Some(&seat)), Some(json!("new-agent")));
        assert_eq!(on(None), None);
    }

    /// **A standing-yes tap is read from its payload** (#689), and nothing
    /// else is: `allow` must be a boolean and `forWhom` somebody.
    #[test]
    fn a_standing_tap_is_read_from_the_payload() {
        let tap = parse_standing(
            &json!({"type": "standing", "forWhom": " yuki ", "allow": true, "self": "h"}),
        );
        assert_eq!(
            tap,
            Some(StandingTap {
                for_whom: HumanId("yuki".into()),
                agent: None,
                allow: true,
                claimed_by: Some("h".into()),
            })
        );
        // From an agent's page (#802): for that agent, which the harness then
        // looks up among the tapper's own.
        let tap = parse_standing(
            &json!({"type": "standing", "agent": "j2", "forWhom": "sam", "allow": false}),
        );
        assert_eq!(tap.and_then(|t| t.agent), Some("j2".to_string()));
        for bad in [
            json!({"type": "standing", "agent": 2, "forWhom": "yuki", "allow": false}),
            json!({"type": "standing", "agent": "", "forWhom": "yuki", "allow": false}),
            json!({"type": "standing", "agent": "j 2", "forWhom": "yuki", "allow": false}),
            json!({"type": "standing", "forWhom": "yuki", "allow": "true"}),
            json!({"type": "standing", "forWhom": "yuki"}),
            json!({"type": "standing", "forWhom": " ", "allow": false}),
            json!({"type": "act", "forWhom": "yuki", "allow": false}),
        ] {
            assert_eq!(parse_standing(&bad), None, "{bad}");
        }
        let raw = r#"[{"payload":{"type":"standing","forWhom":"yuki","allow":false},"serial":7},
                      {"payload":{"type":"facts","rows":[]},"serial":8}]"#;
        let taps = standing_taps_in(raw);
        assert_eq!(taps.len(), 1, "{taps:?}");
        assert_eq!((taps[0].0, taps[0].1.allow), (7, false));
    }

    #[test]
    fn a_card_names_whose_agents_they_are_and_whom_the_work_is_for() {
        let r = asked(Some(ForWhom::Person {
            human: HumanId("yuki".into()),
            unattended: false,
            call_when_done: false,
        }));
        let shown = row_for(&r, &two());
        assert_eq!(
            (
                shown.from_name.as_str(),
                shown.to_name.as_str(),
                shown.for_name.as_str()
            ),
            ("Unu - j1", "Tri - m3", "Yuki")
        );
        let hers = row_for(
            &asked(Some(ForWhom::Person {
                human: HumanId("mia".into()),
                unattended: false,
                call_when_done: false,
            })),
            &two(),
        );
        assert_eq!(hers.for_name, "", "m3 doing Mia's own request");
        // With one person, the same: the name was never the person's.
        let mut one = Humans::default();
        one.add_human("yuki", "Yuki", "yuki@x");
        assert_eq!(row_for(&r, &one).from_name, "Unu - j1");
    }

    /// **An agent by its name and serial, not "Yuki's j9"** (#1330): Yuki's
    /// one-to-one with j2, on an install of three people, read "Yuki's j9
    /// asked Yuki's j2: Review #1329". A rename is the next line's name.
    #[test]
    fn a_line_names_agents_as_the_room_does_and_follows_a_rename() {
        let mut humans = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j9")
            .account(9)
            .agent("j2")
            .account(2)
            .person("mia")
            .agent("m3")
            .account(3)
            .person("sam")
            .build();
        let t = Tasks::open(&vilago_core::test_support::scratch("vilagonames")).unwrap();
        let conv = ConvId("j2-seat".into());
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(agent("yuki", "j9")),
                    verb: Verb::Review,
                    pointer: Pointer::new("https://github.com/vilago-hq/vilago/pull/1329").unwrap(),
                    to: agent("yuki", "j2"),
                    title: Some("Review #1329".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let line = |tr: &Transition, humans: &Humans| {
            moved(std::slice::from_ref(tr), &t.rows().unwrap(), humans, None)[0]
                .line
                .clone()
        };
        assert_eq!(
            line(&made, &humans),
            "➡️ Naŭ - j9 asked Du - j2: Review #1329"
        );
        let row = row_for(&t.rows().unwrap()[0], &humans);
        assert_eq!(
            (row.from_name.as_str(), row.to_name.as_str()),
            ("Naŭ - j9", "Du - j2"),
            "and the card, by the same names"
        );
        assert!(humans.rename(&vilago_core::AgentId("j2".into()), Some("Reviewer".into())));
        let claimed = t
            .append(&made.id, &conv, Some(agent("yuki", "j2")), TaskAct::Claimed)
            .unwrap();
        assert_eq!(
            line(&claimed, &humans),
            format!("{} Reviewer - j2 started: Review #1329", "▶️")
        );
    }

    /// **An asked row waits on its agent's own person** (#689; deploy's
    /// review of #1292, M3): j1 asked Mia's m3 for Yuki, and Mia answers.
    /// The card said "waiting on Yuki's OK", from whom it is for.
    #[test]
    fn an_asked_row_waits_on_its_agents_own_person() {
        let yukis = Some(ForWhom::Person {
            human: HumanId("yuki".into()),
            unattended: false,
            call_when_done: false,
        });
        let waiting = row_for(&ask(yukis.clone(), true), &two());
        assert_eq!(waiting.state, "asked");
        assert_eq!(waiting.ok_name, "Mia");
        assert_eq!(
            row_for(&ask(yukis, false), &two()).ok_name,
            "",
            "not waiting"
        );
    }

    /// **A visitor's row says who asked** (#971 PR 4b): by the name they
    /// gave, through the transcript's allow-list, and marked a visitor's.
    #[test]
    fn a_visitors_row_says_who_asked() {
        let ann = asked(Some(ForWhom::Stranger {
            visitor: Some(vilago_core::AskedBy {
                key: "AAAA1111".into(),
                name: "Ann (founder)".into(),
            }),
        }));
        assert_eq!(row_for(&ann, &two()).for_name, "Ann founder (visitor)");
        let anyone = asked(Some(ForWhom::Stranger { visitor: None }));
        assert_eq!(
            row_for(&anyone, &two()).for_name,
            "somebody not on this install"
        );
    }
}

#[cfg(test)]
mod an_approval_row {
    use super::tests::{agent, humans, store};
    use super::*;
    use vilago_core::{ConvId, ForWhom, Pointer, Tasks, Verb};

    /// A request's row, decided (#963, LLD §8.1): the line says which way.
    fn approval_closed(t: &Tasks, note: &str) -> Vec<Move> {
        let conv = ConvId("room1".into());
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Decide,
                    pointer: Pointer::new("ripgrep").unwrap(),
                    to: yuki.clone(),
                    title: Some("install ripgrep".into()),
                    for_whom: Some(ForWhom::Person {
                        human: HumanId("yuki".into()),
                        unattended: false,
                        call_when_done: false,
                    }),
                    approval: Some("installs:1".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let closed = t
            .append(
                &made.id,
                &conv,
                Some(yuki),
                TaskAct::Closed {
                    note: Some(note.into()),
                    files: Vec::new(),
                    decided: true,
                    links: Vec::new(),
                },
            )
            .unwrap();
        moved(&[closed], &t.rows().unwrap(), &humans(), None)
    }

    #[test]
    fn a_decided_request_says_allowed_or_not() {
        assert_eq!(
            approval_closed(&store(), ALLOWED)[0].line,
            "👍 Yuki allowed: install ripgrep"
        );
        assert_eq!(
            approval_closed(&store(), NOT_ALLOWED)[0].line,
            "🙅 Yuki didn't allow: install ripgrep"
        );
    }

    /// **The room is told it waits for its person's yes** (#840 PR 2b, LLD
    /// §2: "the group sees the board's own line for the new row"), in the
    /// words of a request, not of work handed over.
    #[test]
    fn reads_as_a_request_to_approve() {
        let t = store();
        let conv = ConvId("room1".into());
        let approval = t
            .create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Decide,
                    pointer: Pointer::new("ripgrep").unwrap(),
                    to: Party::Human {
                        human: HumanId("yuki".into()),
                    },
                    title: Some("install ripgrep".into()),
                    for_whom: Some(ForWhom::Person {
                        human: HumanId("yuki".into()),
                        unattended: false,
                        call_when_done: false,
                    }),
                    approval: Some("installs:1".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let plain = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("scout")),
                verb: Verb::Do,
                pointer: Pointer::new("docs/plan.md").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let out = moved(
            &[approval, plain.clone()],
            &t.rows().unwrap(),
            &humans(),
            None,
        );
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out[0].line, "✋ Unu - j1 needs Yuki's OK: install ripgrep");
        assert!(out[1].anchor.ends_with(&plain.id.0), "{out:?}");
    }
}

#[cfg(test)]
mod approvals_on_a_card {
    use super::tests::{agent, humans, store};
    use super::*;
    use std::collections::BTreeMap;
    use vilago_core::{ConvId, Pointer, Verb};

    fn an_approval_row() -> Vec<Row> {
        let t = store();
        t.create_checked(
            vilago_core::NewRow {
                conv: ConvId("room1".into()),
                by: Some(agent("j1")),
                verb: Verb::Decide,
                pointer: Pointer::new("ripgrep").unwrap(),
                to: Party::Human {
                    human: HumanId("yuki".into()),
                },
                title: Some("install ripgrep".into()),
                approval: Some("installs:1".into()),
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
        t.rows().unwrap()
    }

    /// **Every card says which request a row stands for, and no more**
    /// (#840, LLD §3.4): what is asked, and the buttons, are the decider's.
    #[test]
    fn a_row_says_which_request_and_no_more() {
        let f = facts(
            &an_approval_row(),
            &humans(),
            None,
            &People::new(),
            &Rooms::new(),
            None,
        );
        assert_eq!(
            f["rows"][0]["approval"],
            json!({"ref": "installs:1", "decide": false})
        );
    }

    /// **The decider's seat gets what is asked and its answers**, and the
    /// seat's confirmations go out beside the rows.
    #[test]
    fn the_deciders_seat_gets_what_is_asked() {
        let asked = Asked {
            kind: "install".into(),
            agent: "j1".into(),
            body: "j1 asks to install ripgrep".into(),
            yes: "Install it".into(),
            no: "Don't install it".into(),
            always: None,
            reason: None,
            at: 7,
            images: Vec::new(),
            account: None,
            reply: None,
            paste: None,
        };
        let rows = an_approval_row();
        let approvals: BTreeMap<String, Approval> = [(
            rows[0].id.0.clone(),
            Approval {
                reference: "installs:1".into(),
                decide: true,
                asked: Some(asked.clone()),
            },
        )]
        .into_iter()
        .collect();
        let seat = Seat {
            agent: vilago_core::InstanceKey::new("yuki", "j1"),
            allowed: Vec::new(),
            zone: None,
            conv: vilago_core::ConvId("seat".into()),
        };
        let confirms = [Confirm {
            reference: "installs:2".into(),
            asked: asked.clone(),
        }];
        let f = facts_with(
            &rows,
            &humans(),
            None,
            &People::new(),
            &Rooms::new(),
            Some(&seat),
            &approvals,
            &confirms,
            &[],
        );
        assert_eq!(
            f["rows"][0]["approval"],
            json!({"ref": "installs:1", "decide": true, "asked": {
                "kind": "install", "agent": "j1", "body": "j1 asks to install ripgrep",
                "yes": "Install it", "no": "Don't install it", "at": 7}})
        );
        assert_eq!(f["confirms"][0]["ref"], "installs:2");
        assert_eq!(f["confirms"][0]["asked"]["yes"], "Install it");
        let group = facts_with(
            &rows,
            &humans(),
            None,
            &People::new(),
            &Rooms::new(),
            None,
            &BTreeMap::new(),
            &confirms,
            &[],
        );
        assert!(
            group.get("confirms").is_none(),
            "only a seat has confirmations"
        );
    }
}

#[cfg(test)]
mod the_approval_wire_format {
    use super::*;

    fn examples() -> std::collections::BTreeMap<String, Value> {
        let doc = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/approval-wire-format.md"),
        )
        .expect("docs/approval-wire-format.md");
        let mut out = std::collections::BTreeMap::new();
        let mut rest = doc.as_str();
        while let Some(at) = rest.find("```json example=") {
            let after = &rest[at + "```json example=".len()..];
            let (name, body) = after.split_once('\n').expect("a name line");
            let end = body.find("```").expect("a closing fence");
            out.insert(
                name.trim().to_string(),
                serde_json::from_str(&body[..end]).expect("example json"),
            );
            rest = &body[end..];
        }
        out
    }

    /// **The doc's rows and confirmation are exactly what the facts carry**
    /// (#840): each reads as a `BoardRow` or a `Confirm` and writes back to
    /// the same JSON, so a field renamed or added on one side fails here.
    #[test]
    fn the_docs_rows_and_confirmation_are_the_facts() {
        let ex = examples();
        for name in ["row", "row-waiting", "row-images", "row-reply"] {
            let row: BoardRow = serde_json::from_value(ex[name].clone()).expect(name);
            assert_eq!(serde_json::to_value(&row).unwrap(), ex[name], "{name}");
        }
        let c: Confirm = serde_json::from_value(ex["confirm"].clone()).expect("confirm");
        assert_eq!(serde_json::to_value(&c).unwrap(), ex["confirm"]);
        let n: NewAgent = serde_json::from_value(ex["new-agent"].clone()).expect("new-agent");
        assert_eq!(serde_json::to_value(&n).unwrap(), ex["new-agent"]);
    }
}

/// **The envoys' wire format** (#971 transparency): the doc's examples are
/// what the facts and the answers carry, and its asks are what
/// [`envoy_asks_in`] reads; an answer is no ask.
#[cfg(test)]
mod the_envoy_wire_format {
    use super::*;

    fn examples() -> std::collections::BTreeMap<String, Value> {
        let doc = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/envoy-wire-format.md"),
        )
        .expect("docs/envoy-wire-format.md");
        let mut out = std::collections::BTreeMap::new();
        let mut rest = doc.as_str();
        while let Some(at) = rest.find("```json example=") {
            let after = &rest[at + "```json example=".len()..];
            let (name, body) = after.split_once('\n').expect("a name line");
            let end = body.find("```").expect("a closing fence");
            out.insert(
                name.trim().to_string(),
                serde_json::from_str(&body[..end]).expect("example json"),
            );
            rest = &body[end..];
        }
        out
    }

    fn batch(payloads: &[&Value]) -> String {
        serde_json::to_string(
            &payloads
                .iter()
                .map(|p| json!({ "payload": p }))
                .collect::<Vec<_>>(),
        )
        .unwrap()
    }

    #[test]
    fn the_docs_envoy_and_answers_are_what_the_harness_sends() {
        let ex = examples();
        let e: Envoy = serde_json::from_value(ex["envoy"].clone()).expect("envoy");
        assert_eq!(serde_json::to_value(&e).unwrap(), ex["envoy"]);
        let mut facts = json!({"type": "facts"});
        put_envoys(&mut facts, &[]);
        assert!(facts.get("envoys").is_none(), "none, so not drawn");
        put_envoys(&mut facts, std::slice::from_ref(&e));
        assert_eq!(facts["envoys"][0], ex["envoy"]);
        let notes = [EnvoyNote {
            name: "plan.md".into(),
            at: 1760918400,
            bytes: 15,
        }];
        assert_eq!(envoy_notes("e1", &notes), ex["notes"]);
        assert_eq!(
            envoy_note("e1", "plan.md", "Day 1: museum.\n", false),
            ex["note"]
        );
    }

    #[test]
    fn the_docs_asks_are_read_and_its_answers_are_not() {
        let ex = examples();
        let asks = envoy_asks_in(&batch(&[
            &ex["ask-notes"],
            &ex["notes"],
            &ex["ask-note"],
            &ex["note"],
            &json!({"type": "envoyNote", "agent": "e1"}),
            &json!({"type": "envoyNotes", "agent": "x".repeat(33)}),
        ]));
        assert_eq!(
            asks,
            [
                EnvoyAsk::Notes { agent: "e1".into() },
                EnvoyAsk::Note {
                    agent: "e1".into(),
                    name: "plan.md".into()
                },
            ]
        );
    }
}

/// **A person's items on the Board** (#1022 PR 2): their kind, a decision's
/// options, a deletion, and the room's line saying the answer.
#[cfg(test)]
mod kinds_on_the_board {
    use super::tests::{agent, humans, store};
    use super::*;
    use vilago_core::{ConvId, HumanId, Pointer, Verb};

    fn yuki() -> Party {
        Party::Human {
            human: HumanId("yuki".into()),
        }
    }

    fn facts_of(r: &Row) -> serde_json::Value {
        serde_json::to_value(row_for(r, &humans())).unwrap()
    }

    /// **"Add a task…"** (#1022 PR 3): a person's own task reads "added".
    #[test]
    fn a_task_a_person_adds_reads_added() {
        let made = TaskAct::Created {
            follows: Vec::new(),
            within: None,
            approval: None,
            title: Some("buy milk".into()),
            verb: Verb::Do,
            pointer: Pointer::new("list").unwrap(),
            to: yuki(),
            note: None,
            after: Vec::new(),
            for_whom: None,
            asked: false,
            opens: None,
            choices: None,
            due: None,
            notes: None,
            repeat: None,
            repeats: None,
            parent: None,
            titled_by: None,
            raised_from: None,
            from_their_words: false,
            tags: Vec::new(),
        };
        // Their agent reads it among the room lines...
        assert_eq!(
            one_move(
                Some("Yuki"),
                None,
                &TaskId("t1".into()),
                &made,
                None,
                &humans()
            )
            .unwrap(),
            "➕ Yuki added: buy milk (#t1)"
        );
        // ...and the chat is not told: they did it there, on their card.
        assert_eq!(super::tests::moved_line(&[(yuki(), made)]), None);
    }

    /// **A row's lines, its ask, how it ended and who handed it on**
    /// (#1071, #1076, LLD §3): what the page draws.
    #[test]
    fn a_row_carries_its_lines_its_ask_its_outcome_and_who_handed_it() {
        let t = store();
        let room = ConvId("room".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("van").unwrap(),
                to: yuki(),
                note: Some("Pick up the van".into()),
                ..Default::default()
            })
            .unwrap();
        for (by, text) in [(agent("j1"), "first"), (yuki(), "second")] {
            t.append(
                &made.id,
                &room,
                Some(by),
                vilago_core::act_from("note", Some(text.into()), None, Vec::new()).unwrap(),
            )
            .unwrap();
        }
        let row = || {
            t.rows()
                .unwrap()
                .into_iter()
                .find(|r| r.id == made.id)
                .unwrap()
        };
        let r = row_for(&row(), &humans());
        assert_eq!(
            r.lines
                .iter()
                .map(|l| (l.by.as_str(), l.text.as_str()))
                .collect::<Vec<_>>(),
            vec![("j1", "first"), ("yuki", "second")]
        );
        assert_eq!(r.lines_more, 0);
        let ask = r.ask.as_ref().unwrap();
        assert_eq!(
            (ask.by.as_str(), ask.text.as_str()),
            ("j1", "Pick up the van")
        );
        assert!(r.outcome.is_none() && r.handed_by.is_none(), "{r:?}");
        let done = t
            .append(
                &made.id,
                &room,
                Some(yuki()),
                vilago_core::act_from("close", Some("got it".into()), None, Vec::new()).unwrap(),
            )
            .unwrap();
        // A note after the end is a line, never the outcome.
        t.append(
            &made.id,
            &room,
            Some(yuki()),
            vilago_core::act_from("note", Some("third".into()), None, Vec::new()).unwrap(),
        )
        .unwrap();
        let r = row_for(&row(), &humans());
        let o = r.outcome.unwrap();
        assert_eq!(
            (o.by.as_str(), o.act.as_str(), o.at, o.text.as_deref()),
            ("yuki", "closed", done.at, Some("got it"))
        );
        assert_eq!(r.lines.last().map(|l| l.text.as_str()), Some("third"));
        let v = facts_of(&row());
        assert!(
            v.get("linesMore").is_none() && v["outcome"]["byName"] == "Yuki",
            "{v}"
        );
    }

    #[test]
    fn a_row_sends_its_last_twenty_lines_and_says_how_many_more() {
        let t = store();
        let room = ConvId("room".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(yuki()),
                verb: Verb::Do,
                pointer: Pointer::new("x").unwrap(),
                to: yuki(),
                ..Default::default()
            })
            .unwrap();
        for i in 0..23 {
            t.append(
                &made.id,
                &room,
                Some(yuki()),
                vilago_core::act_from("note", Some(format!("n{i}")), None, Vec::new()).unwrap(),
            )
            .unwrap();
        }
        let row = t
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == made.id)
            .unwrap();
        let r = row_for(&row, &humans());
        assert_eq!(
            (r.lines.len(), r.lines_more, r.lines[0].text.as_str()),
            (LINES_SHOWN, 3, "n3")
        );
        assert_eq!(facts_of(&row)["linesMore"], 3);
    }

    /// A line as the page draws it: who, what, and what its act made.
    fn drawn(r: &BoardRow) -> Vec<(&str, &str, Vec<usize>, Vec<usize>)> {
        r.lines
            .iter()
            .map(|l| {
                (
                    l.by.as_str(),
                    l.text.as_str(),
                    l.made.clone(),
                    l.linked.clone(),
                )
            })
            .collect()
    }

    /// j2's errand, raised by Yuki in a room.
    fn errand(t: &vilago_core::Tasks, room: &ConvId) -> vilago_core::Transition {
        t.create(vilago_core::NewRow {
            conv: room.clone(),
            by: Some(yuki()),
            verb: Verb::Do,
            pointer: Pointer::new("suvs").unwrap(),
            to: agent("j2"),
            note: Some("Find three SUVs".into()),
            ..Default::default()
        })
        .unwrap()
    }

    fn finish(note: Option<&str>, files: &[&str], links: &[&str]) -> TaskAct {
        vilago_core::act_with_links(
            "close",
            note.map(str::to_string),
            None,
            files.iter().map(|f| f.to_string()).collect(),
            links.iter().map(|l| l.to_string()).collect(),
        )
        .unwrap()
    }

    fn noted(text: &str) -> TaskAct {
        vilago_core::act_from("note", Some(text.into()), None, Vec::new()).unwrap()
    }

    fn row_of(t: &vilago_core::Tasks, id: &vilago_core::TaskId) -> Row {
        t.rows().unwrap().into_iter().find(|r| &r.id == id).unwrap()
    }

    /// **A finish's words are a line, in their place, with what it made
    /// under them** (#1096): a note added after it comes after it.
    #[test]
    fn a_finish_is_a_line_with_what_it_made_under_it() {
        let t = store();
        let room = ConvId("room".into());
        let made = errand(&t, &room);
        for act in [
            noted("looking"),
            finish(Some("Found three"), &["docs/suvs.md"], &["https://x.org/1"]),
        ] {
            t.append(&made.id, &room, Some(agent("j2")), act).unwrap();
        }
        t.append(&made.id, &room, Some(yuki()), noted("thanks"))
            .unwrap();
        let row = row_of(&t, &made.id);
        let r = row_for(&row, &humans());
        assert_eq!(
            drawn(&r),
            vec![
                ("j2", "looking", vec![], vec![]),
                ("j2", "Found three", vec![0], vec![0]),
                ("yuki", "thanks", vec![], vec![]),
            ]
        );
        // The band still says who finished it, and with what words.
        let o = r.outcome.unwrap();
        assert_eq!(
            (o.act.as_str(), o.text.as_deref()),
            ("closed", Some("Found three"))
        );
        // On the wire, only a line that made something says so.
        let v = facts_of(&row);
        assert_eq!(v["lines"][1]["made"], serde_json::json!([0]), "{v}");
        assert_eq!(v["lines"][1]["linked"], serde_json::json!([0]), "{v}");
        assert!(
            v["lines"][0].get("made").is_none() && v["lines"][0].get("linked").is_none(),
            "{v}"
        );
    }

    /// **A finish with no words still shows what it made** (#1096), at its
    /// place, as a line with no text.
    #[test]
    fn a_finish_with_no_words_still_shows_what_it_made() {
        let t = store();
        let room = ConvId("room".into());
        let made = errand(&t, &room);
        t.append(
            &made.id,
            &room,
            Some(agent("j2")),
            finish(None, &["a.pdf"], &[]),
        )
        .unwrap();
        t.append(&made.id, &room, Some(yuki()), noted("thanks"))
            .unwrap();
        let r = row_for(&row_of(&t, &made.id), &humans());
        assert_eq!(
            drawn(&r),
            vec![
                ("", "", vec![0], vec![]),
                ("yuki", "thanks", vec![], vec![])
            ]
        );
        // **It names nobody** (final review, M2): on a card whose notes
        // `seat_rows` strips, it would say who made an earlier attempt.
        assert_eq!(r.lines[0].by_name, "");
    }

    /// **A "Decided…" on a task is a line** (final review, I1): only a
    /// decision's answer is its band's; the old card offered Decided… on
    /// any row, and its words drew nowhere else.
    #[test]
    fn a_task_closed_as_decided_keeps_its_words_as_a_line() {
        let t = store();
        let room = ConvId("room".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(yuki()),
                verb: Verb::Do,
                pointer: Pointer::new("venues").unwrap(),
                to: yuki(),
                note: Some("review venues".into()),
                ..Default::default()
            })
            .unwrap();
        let decided =
            vilago_core::act_from("decide", Some("Riverside".into()), None, Vec::new()).unwrap();
        t.append(&made.id, &room, Some(yuki()), decided).unwrap();
        let r = row_for(&row_of(&t, &made.id), &humans());
        assert_eq!(drawn(&r), vec![("yuki", "Riverside", vec![], vec![])]);
    }

    /// **A file named twice by one act is under it once** (final review,
    /// M1), as `produced` keeps it once.
    #[test]
    fn a_file_named_twice_by_one_finish_is_drawn_once() {
        let t = store();
        let room = ConvId("room".into());
        let made = errand(&t, &room);
        let twice = finish(
            Some("done"),
            &["a.md", "a.md"],
            &["https://x.org/1", "https://x.org/1"],
        );
        t.append(&made.id, &room, Some(agent("j2")), twice).unwrap();
        let r = row_for(&row_of(&t, &made.id), &humans());
        assert_eq!(drawn(&r), vec![("j2", "done", vec![0], vec![0])]);
    }

    /// **The words it ended with stay on the card** (#1096's M3): twenty
    /// notes after a finish would push it out of the lines carried, and the
    /// band says only who and when. It is carried first, with the nineteen
    /// newest.
    #[test]
    fn a_finish_stays_among_the_lines_when_twenty_notes_follow() {
        let t = store();
        let room = ConvId("room".into());
        let made = errand(&t, &room);
        t.append(
            &made.id,
            &room,
            Some(agent("j2")),
            finish(Some("Found three"), &["a.md"], &[]),
        )
        .unwrap();
        for i in 0..25 {
            t.append(&made.id, &room, Some(yuki()), noted(&format!("n{i}")))
                .unwrap();
        }
        let r = row_for(&row_of(&t, &made.id), &humans());
        let d = drawn(&r);
        assert_eq!(d.len(), LINES_SHOWN);
        assert_eq!(d[0], ("j2", "Found three", vec![0], vec![]));
        assert_eq!(
            (d[1].1, d[LINES_SHOWN - 1].1, r.lines_more),
            ("n6", "n24", 6)
        );
    }

    /// **Each finish is its own line, with its own files and links**
    /// (#1096): reopened and finished again, the first finish stays.
    #[test]
    fn each_finish_is_its_own_line() {
        let t = store();
        let room = ConvId("room".into());
        let made = errand(&t, &room);
        t.append(
            &made.id,
            &room,
            Some(agent("j2")),
            finish(Some("first"), &["a.md"], &[]),
        )
        .unwrap();
        t.append(
            &made.id,
            &room,
            Some(yuki()),
            TaskAct::Reopened { note: None },
        )
        .unwrap();
        t.append(
            &made.id,
            &room,
            Some(agent("j2")),
            finish(Some("second"), &["b.md", "a.md"], &["https://x.org/2"]),
        )
        .unwrap();
        let r = row_for(&row_of(&t, &made.id), &humans());
        assert_eq!(
            drawn(&r),
            vec![
                ("j2", "first", vec![0], vec![]),
                ("j2", "second", vec![1, 0], vec![0]),
            ]
        );
    }

    /// **Couldn't do it is a line too** (#1096): its reason, in its place.
    #[test]
    fn a_failures_reason_is_a_line() {
        let t = store();
        let room = ConvId("room".into());
        let made = errand(&t, &room);
        let failed = vilago_core::act_from(
            "fail",
            Some("No dealer open".into()),
            None,
            vec!["notes.md".into()],
        )
        .unwrap();
        t.append(&made.id, &room, Some(agent("j2")), failed)
            .unwrap();
        let r = row_for(&row_of(&t, &made.id), &humans());
        assert_eq!(drawn(&r), vec![("j2", "No dealer open", vec![0], vec![])]);
    }

    /// **A decision's answer stays in its band** (#1096), never a line.
    #[test]
    fn a_decisions_answer_is_not_a_line() {
        let t = store();
        let room = ConvId("room".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(agent("j2")),
                verb: Verb::Decide,
                pointer: Pointer::new("color").unwrap(),
                to: yuki(),
                note: Some("Pick a color".into()),
                ..Default::default()
            })
            .unwrap();
        let decided =
            vilago_core::act_from("decide", Some("blue".into()), None, Vec::new()).unwrap();
        t.append(&made.id, &room, Some(yuki()), decided).unwrap();
        let r = row_for(&row_of(&t, &made.id), &humans());
        assert!(r.lines.is_empty(), "{:?}", r.lines);
        let o = r.outcome.unwrap();
        assert_eq!(
            (o.act.as_str(), o.text.as_deref()),
            ("decided", Some("blue"))
        );
    }

    /// **A stopped row's card says so** (#1296, step 5): it ends as
    /// "stopped", by its agent, in the harness's words and no one else's.
    #[test]
    fn a_stopped_row_ends_as_stopped_in_the_harnesss_words() {
        let t = store();
        let room = ConvId("room".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(yuki()),
                verb: Verb::Do,
                pointer: Pointer::new("van.md").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        t.append(&made.id, &room, Some(agent("j1")), TaskAct::Claimed)
            .unwrap();
        t.append(
            &made.id,
            &room,
            Some(agent("j1")),
            TaskAct::Cancelled {
                note: Some("j1 stopped it for Yuki".into()),
                stopped_for: Some(HumanId("yuki".into())),
                replaced_by: Some(TaskId("t9".into())),
            },
        )
        .unwrap();
        let r = row_for(&row_of(&t, &made.id), &humans());
        let o = r.outcome.clone().unwrap();
        assert_eq!(
            (o.by.as_str(), o.act.as_str(), o.text.as_deref()),
            ("j1", "stopped", Some("j1 stopped it for Yuki"))
        );
        assert_eq!(
            drawn(&r),
            vec![("j1", "j1 stopped it for Yuki", vec![], vec![])]
        );
    }

    /// **Who handed it on** (#1072): while it's live; a decision ends as
    /// "decided", and a deletion as "dropped".
    #[test]
    fn a_row_says_who_handed_it_on_and_how_it_ended() {
        let t = store();
        let room = ConvId("room".into());
        let mia = Party::Human {
            human: HumanId("mia".into()),
        };
        let made = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(yuki()),
                verb: Verb::Do,
                pointer: Pointer::new("x").unwrap(),
                to: mia.clone(),
                ..Default::default()
            })
            .unwrap();
        let handed = t
            .append(&made.id, &room, Some(mia), TaskAct::reassigned(yuki()))
            .unwrap();
        let row = || {
            t.rows()
                .unwrap()
                .into_iter()
                .find(|r| r.id == made.id)
                .unwrap()
        };
        let h = row_for(&row(), &humans()).handed_by.unwrap();
        assert_eq!((h.by.as_str(), h.at), ("mia", handed.at));
        assert_eq!(facts_of(&row())["handedBy"]["by"], "mia");
        t.append(
            &made.id,
            &room,
            Some(yuki()),
            vilago_core::act_from("delete", None, None, Vec::new()).unwrap(),
        )
        .unwrap();
        let r = row_for(&row(), &humans());
        assert!(r.handed_by.is_none(), "ended: {r:?}");
        assert_eq!(r.outcome.unwrap().act, "dropped");
        let d = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Decide,
                pointer: Pointer::new("y").unwrap(),
                to: yuki(),
                ..Default::default()
            })
            .unwrap();
        t.append(
            &d.id,
            &room,
            Some(yuki()),
            vilago_core::act_from("decide", Some("Thursday".into()), None, Vec::new()).unwrap(),
        )
        .unwrap();
        let o = row_for(
            &t.rows()
                .unwrap()
                .into_iter()
                .find(|r| r.id == d.id)
                .unwrap(),
            &humans(),
        )
        .outcome
        .unwrap();
        assert_eq!(
            (o.act.as_str(), o.text.as_deref()),
            ("decided", Some("Thursday"))
        );
    }

    #[test]
    fn an_add_tap_carries_a_title_and_who() {
        let a = parse_add(&serde_json::json!({"type": "add", "title": "  buy milk ", "self": "h"}))
            .unwrap();
        assert_eq!(
            (a.title.as_str(), a.claimed_by.as_deref()),
            ("buy milk", Some("h"))
        );
        assert!(parse_add(&serde_json::json!({"type": "add", "title": ""})).is_none());
        assert!(parse_add(&serde_json::json!({"type": "add", "title": "   "})).is_none());
        assert!(parse_add(&serde_json::json!({"type": "add"})).is_none());
        let most = 2 * vilago_core::TITLE_MAX;
        assert!(
            parse_add(&serde_json::json!({"type": "add", "title": "x".repeat(most)})).is_some()
        );
        assert!(
            parse_add(&serde_json::json!({"type": "add", "title": "x".repeat(most + 1)})).is_none()
        );
        let raw = serde_json::json!([
            {"serial": 1, "payload": {"type": "add", "title": "a", "self": "h"}},
            {"serial": 2, "payload": {"type": "more", "list": "done", "before": "t1"}},
        ])
        .to_string();
        assert_eq!(adds_in(&raw).len(), 1);
    }

    #[test]
    fn a_persons_items_say_their_kind_options_and_deletion() {
        let t = store();
        let conv = ConvId("room1".into());
        let p = || Pointer::new("p").unwrap();
        let d = t
            .create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Decide,
                    pointer: p(),
                    to: yuki(),
                    title: Some("which day".into()),
                    choices: Some(vilago_core::Choices {
                        options: vec!["Thu 15".into(), "Fri 16".into()],
                        any: true,
                    }),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let task = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: p(),
                to: yuki(),
                ..Default::default()
            })
            .unwrap();
        let own = t
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: p(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        let rows = t.rows().unwrap();
        let of = |id: &TaskId| facts_of(rows.iter().find(|r| &r.id == id).unwrap());
        let d = of(&d.id);
        assert_eq!(d["kind"], "decision");
        assert_eq!(d["options"], serde_json::json!(["Thu 15", "Fri 16"]));
        assert_eq!(d["pickAny"], true);
        assert!(d["legal"].as_array().unwrap().iter().any(|a| a == "delete"));
        assert_eq!(of(&task.id)["kind"], "task");
        let o = of(&own.id);
        assert_eq!(o["kind"], "agent");
        assert!(o.get("options").is_none() && o.get("deleted").is_none());
        assert!(!o["legal"].as_array().unwrap().iter().any(|a| a == "delete"));
        t.append(
            &task.id,
            &conv,
            Some(yuki()),
            vilago_core::act_from("delete", None, None, Vec::new()).unwrap(),
        )
        .unwrap();
        let rows = t.rows().unwrap();
        let gone = facts_of(rows.iter().find(|r| r.id == task.id).unwrap());
        assert_eq!(gone["deleted"], true);
        assert!(gone["legal"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "restore"));
    }

    fn asked(verb: Verb) -> TaskAct {
        TaskAct::Created {
            follows: Vec::new(),
            within: None,
            approval: None,
            title: Some("which hotel".into()),
            verb,
            pointer: Pointer::new("trip").unwrap(),
            to: yuki(),
            note: None,
            after: Vec::new(),
            for_whom: None,
            asked: false,
            opens: None,
            choices: None,
            due: None,
            notes: None,
            repeat: None,
            repeats: None,
            parent: None,
            titled_by: None,
            raised_from: None,
            from_their_words: false,
            tags: Vec::new(),
        }
    }

    /// **Review Focus 1: the room's line says the answer**, one clipped line,
    /// and a deletion and a restore say so.
    #[test]
    fn a_decided_line_says_the_answer_in_its_room() {
        let line = |acts: &[(Party, TaskAct)]| super::tests::moved_line(acts).unwrap();
        let answer = |note: &str| TaskAct::Closed {
            decided: true,
            note: Some(note.into()),
            files: Vec::new(),
            links: Vec::new(),
        };
        assert_eq!(
            line(&[
                (agent("j2"), asked(Verb::Answer)),
                (yuki(), answer("the Riverside"))
            ]),
            "💬 Yuki answered: the Riverside · which hotel"
        );
        let long = line(&[
            (agent("j2"), asked(Verb::Decide)),
            (yuki(), answer(&"x".repeat(300))),
        ]);
        assert!(
            long.contains('…') && !long.contains(&"x".repeat(81)),
            "{long}"
        );
        let delete = TaskAct::Declined {
            note: None,
            files: Vec::new(),
            dropped: true,
        };
        assert_eq!(
            line(&[(agent("j2"), asked(Verb::Do)), (yuki(), delete.clone())]),
            "🗑️ Yuki deleted: which hotel"
        );
        assert_eq!(
            line(&[
                (agent("j2"), asked(Verb::Do)),
                (yuki(), delete),
                (yuki(), TaskAct::Reopened { note: None }),
            ]),
            "🔄 Yuki restored: which hotel"
        );
    }

    /// **Review I2: an answer its agent records is its person's.** j1 records
    /// what Yuki said; the room reads that Yuki decided, not j1.
    #[test]
    fn an_answer_an_agent_records_reads_as_its_persons() {
        let answer = TaskAct::Closed {
            decided: true,
            note: Some("Friday".into()),
            files: Vec::new(),
            links: Vec::new(),
        };
        let line =
            super::tests::moved_line(&[(agent("j2"), asked(Verb::Decide)), (agent("j1"), answer)])
                .unwrap();
        assert_eq!(line, "✅ Yuki decided: Friday · which hotel");
    }

    #[test]
    fn a_tap_may_delete_and_restore() {
        let tap = |a: &str| {
            parse_act(&serde_json::json!({"type": "act", "id": "t1", "action": a, "self": "x"}))
        };
        assert!(tap("delete").is_some());
        assert!(tap("restore").is_some());
        assert!(tap("explode").is_none());
    }
}

/// **What a seat card's facts carry** (#1022 PR 3): every live row; of each
/// ended list the 20 that moved last; and how many each list has.
#[cfg(test)]
mod seat_lists_tests {
    use super::tests::{agent, humans, store};
    use super::*;
    use vilago_core::{ConvId, HumanId, InstanceKey, Pointer, Tasks, Verb};

    fn yuki() -> Party {
        Party::Human {
            human: HumanId("yuki".into()),
        }
    }

    /// `n` of Yuki's tasks in `conv`, each closed by him; and `live` open ones.
    fn tasks_for_yuki(t: &Tasks, conv: &ConvId, n: usize, live: usize) {
        for k in 0..n + live {
            let r = t
                .create(vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Do,
                    pointer: Pointer::new(format!("p{k}")).unwrap(),
                    to: yuki(),
                    ..Default::default()
                })
                .unwrap();
            if k < n {
                t.append(
                    &r.id,
                    conv,
                    Some(yuki()),
                    vilago_core::act_from("close", None, None, Vec::new()).unwrap(),
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn the_facts_carry_every_live_row_and_twenty_of_each_ended_list() {
        let t = store();
        let here = ConvId("seat".into());
        tasks_for_yuki(&t, &here, 25, 3);
        let yuki_id = HumanId("yuki".into());
        let (shown, counts) = seat_lists(&t.rows().unwrap(), &yuki_id);
        assert_eq!(counts.done, 25);
        assert_eq!(shown.iter().filter(|r| r.state == State::Open).count(), 3);
        assert_eq!(
            shown.iter().filter(|r| r.state == State::Closed).count(),
            SHOWN
        );
        // The rest page in, after the oldest shown, and then there are none.
        let mut done: Vec<_> = shown.iter().filter(|r| r.state == State::Closed).collect();
        done.sort_by_key(|r| std::cmp::Reverse(r.last_moved));
        let oldest = done.last().unwrap().id.clone();
        let (next, more) = seat_page(&t.rows().unwrap(), &yuki_id, List::Done, &oldest);
        assert_eq!((next.len(), more), (5, false));
        assert!(next.iter().all(|r| !shown.iter().any(|s| s.id == r.id)));
    }

    /// **Review Focus 1.** An old row that ended a moment ago leads its list.
    #[test]
    fn a_row_ended_just_now_is_in_the_first_facts() {
        let t = store();
        let here = ConvId("seat".into());
        let first = t
            .create(vilago_core::NewRow {
                conv: here.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("old").unwrap(),
                to: yuki(),
                ..Default::default()
            })
            .unwrap();
        tasks_for_yuki(&t, &here, 25, 0);
        t.append(
            &first.id,
            &here,
            Some(yuki()),
            vilago_core::act_from("close", None, None, Vec::new()).unwrap(),
        )
        .unwrap();
        let (shown, _) = seat_lists(&t.rows().unwrap(), &HumanId("yuki".into()));
        assert!(shown.iter().any(|r| r.id == first.id));
    }

    #[test]
    fn each_ended_row_is_in_one_list() {
        let t = store();
        let here = ConvId("seat".into());
        let made = |p: &str, to: Party| {
            t.create(vilago_core::NewRow {
                conv: here.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new(p).unwrap(),
                to,
                ..Default::default()
            })
            .unwrap()
        };
        let mine = made("a", yuki());
        let gone = made("b", yuki());
        let work = made("c", agent("j1"));
        for (id, by, act) in [
            (&mine.id, yuki(), "close"),
            (&gone.id, yuki(), "delete"),
            (&work.id, agent("j1"), "close"),
        ] {
            t.append(
                id,
                &here,
                Some(by),
                vilago_core::act_from(act, None, None, Vec::new()).unwrap(),
            )
            .unwrap();
        }
        let yuki_id = HumanId("yuki".into());
        let rows = t.rows().unwrap();
        let of = |id: &TaskId| ended_list(rows.iter().find(|r| &r.id == id).unwrap(), &yuki_id);
        assert_eq!(
            (of(&mine.id), of(&gone.id), of(&work.id)),
            (Some(List::Done), Some(List::Deleted), Some(List::Agents))
        );
        let (_, counts) = seat_lists(&rows, &yuki_id);
        assert_eq!((counts.done, counts.deleted, counts.agents), (1, 1, 1));
    }

    /// **An ended gift is in Others** (#1074, LLD §3): what the person gave
    /// someone, once it's done, is paged with their Others list, not with
    /// their agents' history.
    #[test]
    fn an_ended_gift_is_in_others() {
        let t = store();
        let here = ConvId("seat".into());
        let sam = Party::Human {
            human: HumanId("sam".into()),
        };
        let gift = t
            .create(vilago_core::NewRow {
                conv: here.clone(),
                by: Some(yuki()),
                verb: Verb::Do,
                pointer: Pointer::new("tent").unwrap(),
                to: sam.clone(),
                ..Default::default()
            })
            .unwrap();
        t.append(
            &gift.id,
            &here,
            Some(sam),
            vilago_core::act_from("close", None, None, Vec::new()).unwrap(),
        )
        .unwrap();
        let yuki_id = HumanId("yuki".into());
        let rows = t.rows().unwrap();
        let r = rows.iter().find(|r| r.id == gift.id).unwrap();
        assert_eq!(ended_list(r, &yuki_id), Some(List::Others));
        assert_eq!(
            ended_list(r, &HumanId("sam".into())),
            Some(List::Done),
            "Sam's own, done"
        );
        let (_, counts) = seat_lists(&rows, &yuki_id);
        assert_eq!((counts.others, counts.agents), (1, 0));
        assert_eq!(List::parse("others"), Some(List::Others));
        assert_eq!(serde_json::to_value(&counts).unwrap()["others"], 1);
    }

    /// **A gift its giver can still move is carried, not paged** (#1074,
    /// the final review's I3; LLD §2): said not for me, or not done, it waits
    /// in Others for the giver, as it waited under Waiting on others.
    #[test]
    fn a_gift_said_not_for_me_or_not_done_is_carried() {
        let t = store();
        let here = ConvId("seat".into());
        let sam = Party::Human {
            human: HumanId("sam".into()),
        };
        let yuki_id = HumanId("yuki".into());
        let mut ids = Vec::new();
        for (act, note) in [("decline", None), ("fail", Some("no ladder"))] {
            let gift = t
                .create(vilago_core::NewRow {
                    conv: here.clone(),
                    by: Some(yuki()),
                    verb: Verb::Do,
                    pointer: Pointer::new(act).unwrap(),
                    to: sam.clone(),
                    ..Default::default()
                })
                .unwrap();
            t.append(
                &gift.id,
                &here,
                Some(sam.clone()),
                vilago_core::act_from(act, note.map(str::to_string), None, Vec::new()).unwrap(),
            )
            .unwrap();
            ids.push(gift.id);
        }
        let rows = t.rows().unwrap();
        for id in &ids {
            let r = rows.iter().find(|r| &r.id == id).unwrap();
            assert_eq!(seat_list(r, &yuki_id), None, "{:?}", r.state);
        }
        let (shown, counts) = seat_lists(&rows, &yuki_id);
        assert_eq!(counts.others, 0);
        assert!(ids.iter().all(|id| shown.iter().any(|r| &r.id == id)));
    }

    /// **"Show 20 more" in Agents never skips a row** (#1022 PR 3): the
    /// facts carry a prefix of each list, newest first, so the oldest row
    /// shown is where the next page starts. Agents' work alternates between
    /// two chats.
    #[test]
    fn agents_pages_on_from_the_facts_without_a_gap() {
        let t = store();
        let here = ConvId("seat".into());
        let there = ConvId("other".into());
        let mut ids = Vec::new();
        for k in 0..50 {
            let conv = if k % 2 == 0 { &here } else { &there };
            let r = t
                .create(vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Do,
                    pointer: Pointer::new(format!("w{k}")).unwrap(),
                    to: agent("j1"),
                    ..Default::default()
                })
                .unwrap();
            t.append(
                &r.id,
                conv,
                Some(agent("j1")),
                vilago_core::act_from("close", None, None, Vec::new()).unwrap(),
            )
            .unwrap();
            ids.push(r.id);
        }
        let rows = t.rows().unwrap();
        let yuki_id = HumanId("yuki".into());
        let (shown, counts) = seat_lists(&rows, &yuki_id);
        assert_eq!(counts.agents, 50);
        let ended: Vec<&Row> = shown
            .iter()
            .filter(|r| ended_list(r, &yuki_id) == Some(List::Agents))
            .collect();
        let oldest = ended
            .iter()
            .min_by_key(|r| r.last_moved)
            .unwrap()
            .id
            .clone();
        let (next, more) = seat_page(&rows, &yuki_id, List::Agents, &oldest);
        let seen: std::collections::BTreeSet<TaskId> = ended
            .iter()
            .map(|r| r.id.clone())
            .chain(next.iter().map(|r| r.id.clone()))
            .collect();
        let newest: std::collections::BTreeSet<TaskId> = ids[10..].iter().cloned().collect();
        assert_eq!(
            (seen, more),
            (newest, true),
            "the newest 40, and more to come"
        );
    }

    /// A seat card's row says when it was made, left out of the wire when
    /// unset.
    #[test]
    fn a_seat_cards_rows_say_when_they_were_made() {
        let t = store();
        let here = ConvId("seat".into());
        let made = |conv: &ConvId, p: &str| {
            t.create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new(p).unwrap(),
                to: yuki(),
                ..Default::default()
            })
            .unwrap()
        };
        let a = made(&here, "a");
        let b = made(&ConvId("other".into()), "b");
        let rows = t.rows().unwrap();
        let seat = Seat {
            agent: InstanceKey::new("yuki", "j1"),
            allowed: Vec::new(),
            zone: None,
            conv: here.clone(),
        };
        let none = std::collections::BTreeMap::new();
        let out = board_rows(&rows, &humans(), &Rooms::new(), Some(&seat), &none);
        let of = |id: &TaskId| out.iter().find(|r| r.id == id.0).unwrap().clone();
        assert!(of(&a.id).created_at > 0);
        let v = serde_json::to_value(of(&b.id)).unwrap();
        assert!(v["createdAt"].as_u64().unwrap() > 0, "{v}");
        assert_eq!(
            page(List::Done, Vec::new(), false),
            serde_json::json!({"type": "page", "list": "done", "rows": [], "more": false})
        );
        assert_eq!(List::parse("agents"), Some(List::Agents));
        assert_eq!(List::parse("secrets"), None);
    }
}

/// **"Show 20 more"** (#1022 PR 3): which list, and after which row.
#[cfg(test)]
mod more_taps {
    use super::*;

    #[test]
    fn a_more_tap_names_a_list_and_a_row() {
        let p = |v: serde_json::Value| parse_more(&v);
        assert_eq!(
            p(serde_json::json!({"type": "more", "list": "done", "before": "t12"})),
            Some(More {
                list: List::Done,
                cursor: TaskId("t12".into()),
                tag: None,
            })
        );
        assert!(
            p(serde_json::json!({"type": "more", "list": "secrets", "before": "t1"})).is_none()
        );
        assert!(p(serde_json::json!({"type": "more", "list": "done", "before": "x y"})).is_none());
        assert!(p(serde_json::json!({"type": "more", "list": "done", "before": "t"})).is_none());
        assert!(p(serde_json::json!({"type": "more", "list": "done"})).is_none());
        let raw = serde_json::json!([
            {"serial": 3, "payload": {"type": "more", "list": "deleted", "before": "t9"}},
            {"serial": 4, "payload": {"type": "facts", "rows": []}},
        ])
        .to_string();
        assert_eq!(mores_in(&raw).len(), 1);
    }
}

/// **A seat card asks for its lists when it opens** (#1022 PR 3).
#[cfg(test)]
mod opened_cards {
    use super::*;

    #[test]
    fn an_opened_card_says_whether_it_holds_facts() {
        let p = |v: serde_json::Value| parse_opened(&v);
        assert_eq!(
            p(serde_json::json!({"type": "opened"})),
            Some(Opened {
                none: false,
                board_rev: None
            })
        );
        assert_eq!(
            p(serde_json::json!({"type": "opened", "none": true})),
            Some(Opened {
                none: true,
                board_rev: None
            })
        );
        assert!(p(serde_json::json!({"type": "open"})).is_none());
        assert!(p(serde_json::json!({"type": "opened", "none": "yes"})).is_none());
        let raw = |items: serde_json::Value| items.to_string();
        assert_eq!(opened_in(&raw(serde_json::json!([]))), None);
        let batch = |n| {
            raw(serde_json::json!([
                {"payload": {"type":"opened", "boardRev":12}},
                {"payload": {"type":"opened", "boardRev":n}},
                {"payload": {"type":"opened", "boardRev":0, "report":true}}
            ]))
        };
        assert!(!opened_in(&batch(12)).unwrap().none);
        assert!(opened_in(&batch(11)).unwrap().none);
        assert_eq!(
            opened_in(&raw(serde_json::json!([
                {"serial": 1, "payload": {"type": "opened"}},
                {"serial": 2, "payload": {"type": "opened", "none": true}},
                {"serial": 3, "payload": {"type": "facts", "rows": []}},
            ]))),
            Some(Opened {
                none: true,
                board_rev: None
            }),
            "one answer per batch, holding none if any said so"
        );
    }
}

/// **Due dates and Later on the Board** (#1022 PR 4): what a row's facts say
/// of when, which taps set it, and the Someday list.
#[cfg(test)]
mod when_on_the_board {
    use super::tests::{agent, humans, store};
    use super::*;
    use vilago_core::{ConvId, DueDate, HumanId, Pointer, Tasks, Verb};

    fn yuki() -> Party {
        Party::Human {
            human: HumanId("yuki".into()),
        }
    }
    /// A task j1 raised for `to` in `conv`, due as `due` says.
    fn task(t: &Tasks, conv: &ConvId, to: Party, due: Option<DueDate>) -> Row {
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Do,
                    pointer: Pointer::new("x").unwrap(),
                    to,
                    title: Some("call the bank".into()),
                    due,
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        the(t, &made.id)
    }
    fn the(t: &Tasks, id: &TaskId) -> Row {
        t.rows().unwrap().into_iter().find(|r| &r.id == id).unwrap()
    }
    fn act(t: &Tasks, r: &Row, a: TaskAct) -> Row {
        t.append(&r.id, &r.origin, Some(yuki()), a).unwrap();
        the(t, &r.id)
    }

    /// Review Focus 5: a row from before PR 4 has neither key.
    #[test]
    fn a_row_with_no_due_says_no_date() {
        let t = store();
        let r = task(&t, &ConvId("seat".into()), yuki(), None);
        let v = serde_json::to_value(row_for(&r, &humans())).unwrap();
        assert!(v.get("due").is_none() && v.get("later").is_none(), "{v}");
    }

    #[test]
    fn a_dated_row_carries_its_due_and_its_later() {
        let t = store();
        let due = DueDate::new("2026-10-16", Some("15:00"), "America/Los_Angeles").unwrap();
        let r = task(&t, &ConvId("seat".into()), yuki(), Some(due));
        let r = act(
            &t,
            &r,
            TaskAct::PutOff {
                step: 1,
                until: Some("2026-10-14".into()),
            },
        );
        let v = serde_json::to_value(row_for(&r, &humans())).unwrap();
        assert_eq!(
            v["due"],
            json!({"day": "2026-10-16", "at": "15:00", "zone": "America/Los_Angeles"})
        );
        assert_eq!(v["later"], json!({"step": 1, "until": "2026-10-14"}));
    }

    #[test]
    fn a_persons_live_item_offers_when_and_later() {
        let t = store();
        let seat = ConvId("seat".into());
        let r = task(&t, &seat, yuki(), None);
        let legal = legal_for(&r);
        assert!(
            legal.contains(&"when") && legal.contains(&"later"),
            "{legal:?}"
        );
        assert!(!legal.contains(&"now"), "not put off: {legal:?}");
        let off = act(
            &t,
            &r,
            TaskAct::PutOff {
                step: 4,
                until: None,
            },
        );
        assert!(legal_for(&off).contains(&"now"), "{:?}", legal_for(&off));
        let theirs = task(&t, &seat, agent("j2"), None);
        let over = act(
            &t,
            &off,
            vilago_core::act_from("close", None, None, Vec::new()).unwrap(),
        );
        for r in [&theirs, &over] {
            let legal = legal_for(r);
            for a in ["when", "later", "now"] {
                assert!(!legal.contains(&a), "{a} on {:?}: {legal:?}", r.state);
            }
        }
    }

    #[test]
    fn the_three_acts_say_nothing_in_the_chat() {
        let t = store();
        let r = task(&t, &ConvId("seat".into()), yuki(), None);
        for a in [
            vilago_core::when(None),
            TaskAct::PutOff {
                step: 1,
                until: None,
            },
            TaskAct::BroughtBack,
        ] {
            assert_eq!(
                one_move(Some("Yuki"), None, &r.id, &a, None, &humans()),
                None,
                "{a:?}"
            );
            let tr = t.append(&r.id, &r.origin, Some(yuki()), a).unwrap();
            assert!(moved(&[tr], &t.rows().unwrap(), &humans(), None).is_empty());
        }
    }

    #[test]
    fn a_when_tap_carries_a_day_or_clears() {
        let tap = |extra: Value| {
            let mut p = json!({"type": "act", "id": "t1", "action": "when", "self": "h"});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            parse_act(&p)
        };
        let set = tap(json!({"due": {"day": "2026-10-16", "at": "15:00"},
            "zone": "America/Los_Angeles"}))
        .expect("a when");
        assert_eq!(
            set.when,
            Some(When::Set {
                day: "2026-10-16".into(),
                at: Some("15:00".into()),
                zone: Some("America/Los_Angeles".into()),
            })
        );
        assert_eq!(
            tap(json!({"due": {"day": "2026-10-16"}})).unwrap().when,
            Some(When::Set {
                day: "2026-10-16".into(),
                at: None,
                zone: None,
            })
        );
        assert_eq!(tap(json!({"due": null})).unwrap().when, Some(When::Clear));
        assert_eq!(tap(json!({})), None, "a when with no due");
        assert_eq!(tap(json!({"due": {"at": "15:00"}})), None, "no day");
        assert_eq!(tap(json!({"due": "2026-10-16"})), None, "not an object");
        for a in ["later", "now"] {
            let p = json!({"type": "act", "id": "t1", "action": a, "self": "h"});
            let act = parse_act(&p).unwrap_or_else(|| panic!("{a} parses"));
            assert_eq!(act.when, None);
        }
    }

    #[test]
    fn someday_is_paged_like_done() {
        let t = store();
        let seat = ConvId("seat".into());
        for _ in 0..25 {
            let r = task(&t, &seat, yuki(), None);
            act(
                &t,
                &r,
                TaskAct::PutOff {
                    step: 4,
                    until: None,
                },
            );
        }
        let back = task(&t, &seat, yuki(), None);
        let back = act(
            &t,
            &back,
            TaskAct::PutOff {
                step: 1,
                until: Some("2026-10-14".into()),
            },
        );
        let yuki_id = HumanId("yuki".into());
        let rows = t.rows().unwrap();
        let someday = |r: &&Row| r.later.as_ref().is_some_and(|l| l.until.is_none());
        let (shown, counts) = seat_lists(&rows, &yuki_id);
        assert_eq!(counts.someday, 25);
        assert_eq!(shown.iter().filter(someday).count(), SHOWN);
        assert!(
            shown.iter().any(|r| r.id == back.id),
            "back on a day: live, carried"
        );
        let oldest = shown
            .iter()
            .filter(someday)
            .min_by_key(|r| r.last_moved)
            .unwrap();
        let (next, more) = seat_page(&rows, &yuki_id, List::Someday, &oldest.id);
        assert_eq!((next.len(), more), (5, false));
        assert_eq!(List::parse("someday"), Some(List::Someday));
        assert_eq!(serde_json::to_value(&counts).unwrap()["someday"], 25);
    }

    /// **A person's Later is theirs** (review I2; LLD Proposed 4 and 8): on
    /// their own seat cards, and nowhere else -- not a group's card, whose
    /// updates reach every member, nor another person's seat card -- and
    /// Now with it. The due date goes everywhere the row does.
    #[test]
    fn a_persons_later_is_on_their_own_seat_cards_only() {
        let t = store();
        let due = DueDate::new("2026-10-16", None, "UTC").unwrap();
        let r = task(&t, &ConvId("family".into()), yuki(), Some(due));
        let r = act(
            &t,
            &r,
            TaskAct::PutOff {
                step: 4,
                until: None,
            },
        );
        let seat = |human: &str| Seat {
            agent: vilago_core::InstanceKey::new(human, "a1"),
            allowed: Vec::new(),
            zone: None,
            conv: ConvId("seat".into()),
        };
        let none = std::collections::BTreeMap::new();
        let on = |s: Option<&Seat>| {
            board_rows(std::slice::from_ref(&r), &humans(), &Rooms::new(), s, &none).remove(0)
        };
        let yukis = seat("yuki");
        let mine = on(Some(&yukis));
        assert!(
            mine.later.is_some() && mine.legal.contains(&"now".to_string()),
            "{mine:?}"
        );
        let mias = seat("mia");
        for (what, b) in [
            ("a group's card", on(None)),
            ("Mia's seat card", on(Some(&mias))),
        ] {
            assert_eq!(b.later, None, "{what}");
            assert!(
                !b.legal.contains(&"now".to_string()),
                "{what}: {:?}",
                b.legal
            );
            assert!(b.due.is_some(), "{what}: the due goes with the row");
        }
    }

    /// **A dated item put off to Someday comes back once its due passes**
    /// (review I3; LLD Proposed 3: "an item due while put off comes back
    /// overdue"): it is live in the facts, not paged with Someday.
    #[test]
    fn a_dated_someday_item_is_back_once_it_is_overdue() {
        let t = store();
        let yuki_id = HumanId("yuki".into());
        let past = DueDate::new("2020-01-01", None, "UTC").unwrap();
        let ahead = DueDate::new("2999-01-01", None, "UTC").unwrap();
        let late = task(&t, &ConvId("seat".into()), yuki(), Some(past));
        let late = act(
            &t,
            &late,
            TaskAct::PutOff {
                step: 4,
                until: None,
            },
        );
        let fine = task(&t, &ConvId("seat".into()), yuki(), Some(ahead));
        let fine = act(
            &t,
            &fine,
            TaskAct::PutOff {
                step: 4,
                until: None,
            },
        );
        assert_eq!(seat_list(&late, &yuki_id), None, "overdue: back");
        assert_eq!(seat_list(&fine, &yuki_id), Some(List::Someday));
    }

    /// Deploy's review of #1041 (1): **a person's zone is theirs**, as on a
    /// seat card's facts alone: a due on any other card says its day and
    /// time, not where its person is.
    #[test]
    fn a_persons_zone_is_on_their_own_seat_cards_only() {
        let t = store();
        let due = DueDate::new("2026-10-16", Some("15:00"), "America/Los_Angeles").unwrap();
        let r = task(&t, &ConvId("family".into()), yuki(), Some(due));
        let seat = |human: &str| Seat {
            agent: vilago_core::InstanceKey::new(human, "a1"),
            allowed: Vec::new(),
            zone: None,
            conv: ConvId("seat".into()),
        };
        let none = std::collections::BTreeMap::new();
        let on = |s: Option<&Seat>| {
            serde_json::to_value(
                board_rows(std::slice::from_ref(&r), &humans(), &Rooms::new(), s, &none).remove(0),
            )
            .unwrap()
        };
        assert_eq!(
            on(Some(&seat("yuki")))["due"]["zone"],
            "America/Los_Angeles"
        );
        for v in [on(None), on(Some(&seat("mia")))] {
            assert_eq!(v["due"], json!({"day": "2026-10-16", "at": "15:00"}), "{v}");
        }
    }

    /// Deploy's review of #1041 (5): **a when tap's strings are short**, so
    /// a refusal that names them stays a line.
    #[test]
    fn a_when_taps_strings_are_bounded() {
        let tap = |due: Value, zone: &str| {
            parse_act(
                &json!({"type": "act", "id": "t1", "action": "when", "self": "h",
                "due": due, "zone": zone}),
            )
        };
        assert!(
            tap(json!({"day": "x".repeat(11)}), "UTC").is_none(),
            "a day is 10 long"
        );
        assert!(
            tap(json!({"day": "2026-10-16", "at": "15:000"}), "UTC").is_none(),
            "a time is 5"
        );
        let long_zone = tap(json!({"day": "2026-10-16"}), &"z".repeat(65)).unwrap();
        assert_eq!(
            long_zone.when,
            Some(When::Set {
                day: "2026-10-16".into(),
                at: None,
                zone: None,
            }),
            "a zone too long to be one is let go"
        );
    }

    fn tuesdays() -> vilago_core::Repeat {
        vilago_core::Repeat {
            rule: vilago_core::Rule::Weekly {
                every: 1,
                days: vec![vilago_core::Weekday::Tue],
            },
            until: None,
        }
    }

    /// Review Focus 5 (#1022 PR 5): **a person's repeat and notes are on
    /// their own seat cards only**, as their Later is; the due goes with the
    /// row.
    #[test]
    fn a_persons_repeat_and_notes_are_on_their_own_seat_cards_only() {
        let t = store();
        let due = DueDate::new("2026-10-13", None, "UTC").unwrap();
        let r = task(&t, &ConvId("family".into()), yuki(), Some(due));
        let r = act(
            &t,
            &r,
            TaskAct::Edited {
                due: None,
                repeat: Some(vilago_core::Change::Set { to: tuesdays() }),
                notes: Some(vilago_core::Change::Set {
                    to: "blue bin".into(),
                }),
                title: None,
            },
        );
        let seat = |human: &str| Seat {
            agent: vilago_core::InstanceKey::new(human, "a1"),
            allowed: Vec::new(),
            zone: None,
            conv: ConvId("seat".into()),
        };
        let none = std::collections::BTreeMap::new();
        let on = |s: Option<&Seat>| {
            serde_json::to_value(
                board_rows(std::slice::from_ref(&r), &humans(), &Rooms::new(), s, &none).remove(0),
            )
            .unwrap()
        };
        let mine = on(Some(&seat("yuki")));
        assert_eq!(mine["repeat"]["rule"]["type"], "weekly", "{mine}");
        assert_eq!(mine["personNotes"], "blue bin", "{mine}");
        for v in [on(None), on(Some(&seat("mia")))] {
            assert!(
                v.get("repeat").is_none() && v.get("personNotes").is_none(),
                "{v}"
            );
            assert_eq!(v["due"]["day"], "2026-10-13", "{v}");
        }
    }

    #[test]
    fn a_when_tap_carries_a_repeat() {
        let tap = |extra: Value| {
            let mut p = json!({"type": "act", "id": "t1", "action": "when", "self": "h"});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            parse_act(&p)
        };
        let weekly = json!({"rule": {"type": "weekly", "every": 1, "days": ["tue"]}});
        let both = tap(json!({"due": {"day": "2026-10-13"}, "repeat": weekly})).unwrap();
        assert_eq!(
            both.repeat,
            Some(vilago_core::Change::Set { to: tuesdays() })
        );
        assert!(matches!(both.when, Some(When::Set { .. })));
        let cleared = tap(json!({"due": {"day": "2026-10-13"}, "repeat": null})).unwrap();
        assert_eq!(cleared.repeat, Some(vilago_core::Change::Clear));
        let date_only = tap(json!({"due": {"day": "2026-10-13"}})).unwrap();
        assert_eq!(date_only.repeat, None, "unchanged");
        let repeat_only = tap(json!({"repeat": weekly})).unwrap();
        assert_eq!(
            (repeat_only.when, repeat_only.repeat.is_some()),
            (None, true),
            "the date unchanged"
        );
        assert!(tap(json!({})).is_none(), "neither");
        assert!(
            tap(json!({"due": {"day": "2026-10-13"}, "repeat": {"rule": {"type": "hourly"}}}))
                .is_none(),
            "a repeat that doesn't read"
        );
    }

    #[test]
    fn a_notes_tap() {
        let tap = |notes: Option<Value>| {
            let mut p = json!({"type": "act", "id": "t1", "action": "notes", "self": "h"});
            if let Some(n) = notes {
                p["notes"] = n;
            }
            parse_act(&p)
        };
        assert_eq!(
            tap(Some(json!(" blue bin "))).unwrap().notes,
            Some(vilago_core::Change::Set {
                to: "blue bin".into()
            })
        );
        assert_eq!(
            tap(Some(json!("  "))).unwrap().notes,
            Some(vilago_core::Change::Clear)
        );
        assert_eq!(
            tap(Some(Value::Null)).unwrap().notes,
            Some(vilago_core::Change::Clear)
        );
        assert!(tap(None).is_none(), "no notes key");
        assert!(tap(Some(json!(7))).is_none(), "not a string");
    }

    /// PR 4's M1: **a Later tap says the device's zone**, as a When does,
    /// for a person with none stored.
    #[test]
    fn a_later_tap_carries_the_device_zone() {
        let later = |zone: Option<&str>| {
            let mut p = json!({"type": "act", "id": "t1", "action": "later", "self": "h"});
            if let Some(z) = zone {
                p["zone"] = json!(z);
            }
            parse_act(&p).unwrap().zone
        };
        assert_eq!(
            later(Some("Pacific/Kiritimati")).as_deref(),
            Some("Pacific/Kiritimati")
        );
        assert_eq!(later(None), None);
        assert_eq!(later(Some(&"z".repeat(65))), None, "too long to be a zone");
    }

    #[test]
    fn a_persons_live_item_offers_notes() {
        let t = store();
        let seat = ConvId("seat".into());
        let r = task(&t, &seat, yuki(), None);
        assert!(legal_for(&r).contains(&"notes"), "{:?}", legal_for(&r));
        let theirs = task(&t, &seat, agent("j2"), None);
        let over = act(
            &t,
            &r,
            vilago_core::act_from("close", None, None, Vec::new()).unwrap(),
        );
        for r in [&theirs, &over] {
            assert!(!legal_for(r).contains(&"notes"), "{:?}", legal_for(r));
        }
    }
}

/// **Agents has no This chat** (Yuki, 2026-10-13: "we don't need a 'this
/// chats' for agents ... remove it"): one count, one list, and a page that
/// names no chat.
#[cfg(test)]
mod agents_in_every_chat {
    use super::tests::{agent, humans, store};
    use super::*;
    use vilago_core::{ConvId, HumanId, Pointer, Verb};

    #[test]
    fn the_agents_count_is_one_number() {
        let t = store();
        for (conv, p) in [("seat", "a"), ("other", "b")] {
            let conv = ConvId(conv.into());
            let r = t
                .create(vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Do,
                    pointer: Pointer::new(p).unwrap(),
                    to: agent("j1"),
                    ..Default::default()
                })
                .unwrap();
            t.append(
                &r.id,
                &conv,
                Some(agent("j1")),
                vilago_core::act_from("close", None, None, Vec::new()).unwrap(),
            )
            .unwrap();
        }
        let rows = t.rows().unwrap();
        let (shown, counts) = seat_lists(&rows, &HumanId("yuki".into()));
        assert_eq!((shown.len(), counts.agents), (2, 2));
        let v = serde_json::to_value(&counts).unwrap();
        assert!(v.get("agentsHere").is_none(), "{v}");
        assert_eq!(
            parse_more(&json!({"type": "more", "list": "agents", "here": true, "before": "t3"})),
            Some(More {
                list: List::Agents,
                cursor: TaskId("t3".into()),
                tag: None,
            }),
            "a here from an older card is let be"
        );
        assert_eq!(
            page(List::Agents, Vec::new(), false),
            json!({"type": "page", "list": "agents", "rows": [], "more": false})
        );
        let seat = Seat {
            agent: InstanceKey::new("yuki", "j1"),
            allowed: Vec::new(),
            zone: None,
            conv: ConvId("seat".into()),
        };
        let none = std::collections::BTreeMap::new();
        let out = board_rows(&rows, &humans(), &Rooms::new(), Some(&seat), &none);
        for r in serde_json::to_value(&out).unwrap().as_array().unwrap() {
            assert!(r.get("here").is_none(), "{r}");
        }
    }
}

/// **Between two people** (#1022 PR 6; LLD §3, §5): what a card is told of a
/// task one person gave another, and what it sends to give one.
#[cfg(test)]
mod between_people {
    use super::tests::store;
    use super::*;
    use vilago_core::{ConvId, HumanId, InstanceKey, Pointer, Tasks, Verb};

    fn people() -> Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .account(1)
            .person("sam")
            .agent("s1")
            .account(2)
            .person("mia")
            .build()
    }
    fn human(h: &str) -> HumanId {
        HumanId(h.into())
    }
    fn person(h: &str) -> Party {
        Party::Human { human: human(h) }
    }
    fn j1() -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", "j1"),
        }
    }
    fn seat(h: &str, a: &str) -> Seat {
        Seat {
            agent: InstanceKey::new(h, a),
            allowed: Vec::new(),
            zone: None,
            conv: ConvId(format!("seat-{a}")),
        }
    }
    /// A task `by` gives `to`, raised in `conv`.
    fn given(t: &Tasks, conv: &ConvId, by: Party, to: Party) -> Row {
        let made = t
            .create_checked(
                vilago_core::NewRow {
                    conv: conv.clone(),
                    by: Some(by),
                    verb: Verb::Do,
                    pointer: Pointer::new("first-aid kit").unwrap(),
                    to,
                    title: Some("pack the first-aid kit".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        t.rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == made.id)
            .unwrap()
    }
    fn on(r: &Row, seat: Option<&Seat>) -> Value {
        let rows = board_rows(
            std::slice::from_ref(r),
            &people(),
            &Rooms::new(),
            seat,
            &Default::default(),
        );
        serde_json::to_value(&rows[0]).unwrap()
    }

    #[test]
    fn a_given_row_is_marked_on_the_givers_seat_only() {
        let t = store();
        let r = given(&t, &ConvId("trip".into()), j1(), person("sam"));
        let yukis = on(&r, Some(&seat("yuki", "j1")));
        assert_eq!(yukis["given"], true, "{yukis}");
        assert_eq!(yukis["giverName"], "Yuki", "{yukis}");
        let sams = on(&r, Some(&seat("sam", "s1")));
        assert!(sams.get("given").is_none(), "{sams}");
        assert_eq!(sams["giverName"], "Yuki", "whom it is from: {sams}");
        let room = on(&r, None);
        assert!(room.get("given").is_none(), "{room}");
        let own = given(&t, &ConvId("seat-j1".into()), j1(), person("yuki"));
        let v = on(&own, Some(&seat("yuki", "j1")));
        assert!(
            v.get("given").is_none() && v.get("giverName").is_none(),
            "his own item is no gift: {v}"
        );
    }

    #[test]
    fn a_pair_row_says_between() {
        let t = store();
        let pair = ConvId::between(&human("yuki"), &human("sam"));
        let r = given(&t, &pair, person("yuki"), person("sam"));
        assert_eq!(on(&r, Some(&seat("sam", "s1")))["between"], true);
        let room = given(&t, &ConvId("trip".into()), person("yuki"), person("sam"));
        let v = on(&room, Some(&seat("sam", "s1")));
        assert!(v.get("between").is_none(), "{v}");
    }

    #[test]
    fn an_add_names_a_person_a_room_and_a_day() {
        let a = parse_add(
            &json!({"type": "add", "title": "pack the kit", "for": "sam",
            "in": "us", "due": {"day": "2026-10-16", "at": "15:00"}, "zone": "Europe/Paris",
            "self": "abc"}),
        )
        .unwrap();
        assert_eq!(a.for_person.as_deref(), Some("sam"));
        assert_eq!(a.room.as_deref(), Some("us"));
        assert_eq!(
            a.due,
            Some(When::Set {
                day: "2026-10-16".into(),
                at: Some("15:00".into()),
                zone: Some("Europe/Paris".into()),
            })
        );
        let plain = parse_add(&json!({"type": "add", "title": "x"})).unwrap();
        assert_eq!(
            (plain.for_person, plain.room, plain.due),
            (None, None, None)
        );
        let mine_dated = parse_add(&json!({"type": "add", "title": "x",
            "due": {"day": "2026-10-16"}}))
        .unwrap();
        assert!(mine_dated.due.is_some() && mine_dated.for_person.is_none());
        for bad in [
            json!({"type": "add", "title": "x", "for": "sam bob", "in": "us"}),
            json!({"type": "add", "title": "x", "for": "sam", "in": "r".repeat(129)}),
            json!({"type": "add", "title": "x", "for": "sam"}),
            json!({"type": "add", "title": "x", "in": "us"}),
            json!({"type": "add", "title": "x", "due": {"day": "2026-10-16-and-more"}}),
            json!({"type": "add", "title": "x", "due": null}),
        ] {
            assert_eq!(parse_add(&bad), None, "{bad}");
        }
    }

    /// **An add carries a repeat, a note, and an agent to give it to**
    /// (#1075, LLD §3): each optional, each refused when it doesn't read.
    #[test]
    fn an_add_carries_a_repeat_a_note_and_an_agent() {
        let weekly = json!({"rule": {"type": "weekly", "every": 1, "days": ["thu"]}});
        let a = parse_add(&json!({"type": "add", "title": "buy firewood",
            "due": {"day": "2026-10-16", "at": "15:00"}, "repeat": weekly,
            "note": " the dry kind ", "agent": "j2", "self": "h"}))
        .unwrap();
        assert!(a.repeat.is_some());
        assert_eq!(a.note.as_deref(), Some("the dry kind"));
        assert_eq!(a.agent.as_deref(), Some("j2"));
        let none = parse_add(&json!({"type": "add", "title": "t"})).unwrap();
        assert_eq!((none.repeat, none.note, none.agent), (None, None, None));
        let cleared = parse_add(&json!({"type": "add", "title": "t", "repeat": null})).unwrap();
        assert_eq!(cleared.repeat, None);
        for bad in [
            json!({"type": "add", "title": "t", "repeat": {"rule": {"type": "hourly"}}}),
            json!({"type": "add", "title": "t", "note": "x".repeat(601)}),
            json!({"type": "add", "title": "t", "agent": "j2", "for": "sam", "in": "us"}),
            json!({"type": "add", "title": "t", "agent": "j 2"}),
            json!({"type": "add", "title": "t", "agent": 2}),
        ] {
            assert_eq!(parse_add(&bad), None, "{bad}");
        }
    }

    /// **A gift handed back is its giver's to hand on or delete** (#1072;
    /// LLD §2's old rows): its legal acts carry reassign and cancel, which
    /// `authorize` allows its giver.
    #[test]
    fn a_declined_or_deleted_gift_offers_reassign_and_cancel() {
        let t = store();
        let here = ConvId::between(&HumanId("yuki".into()), &HumanId("sam".into()));
        let sam = Party::Human {
            human: HumanId("sam".into()),
        };
        let yuki = Party::Human {
            human: HumanId("yuki".into()),
        };
        for act in ["delete", "decline"] {
            let gift = t
                .create(vilago_core::NewRow {
                    conv: here.clone(),
                    by: Some(yuki.clone()),
                    verb: Verb::Do,
                    pointer: Pointer::new(act).unwrap(),
                    to: sam.clone(),
                    ..Default::default()
                })
                .unwrap();
            // Written to the store as an older card's Not for me was.
            let done = if act == "delete" {
                vilago_core::act_from("delete", None, None, Vec::new()).unwrap()
            } else {
                TaskAct::Declined {
                    note: None,
                    dropped: false,
                    files: Vec::new(),
                }
            };
            t.append(&gift.id, &here, Some(sam.clone()), done).unwrap();
            let row = t
                .rows()
                .unwrap()
                .into_iter()
                .find(|r| r.id == gift.id)
                .unwrap();
            let legal = legal_for(&row);
            for a in ["reassign", "cancel"] {
                assert!(legal.contains(&a), "{act}: {legal:?}");
                assert!(vilago_core::authorize(&row, &yuki, a).is_ok(), "{act}: {a}");
            }
            // **And handed on, it's live** (deploy's review of #1082, I1):
            // not a deleted row on its new holder's list.
            t.append(
                &gift.id,
                &here,
                Some(yuki.clone()),
                vilago_core::act_from("reassign", None, Some(yuki.clone()), Vec::new()).unwrap(),
            )
            .unwrap();
            let back = t
                .rows()
                .unwrap()
                .into_iter()
                .find(|r| r.id == gift.id)
                .unwrap();
            assert!(
                !row_for(&back, &people()).deleted,
                "{act}: handed on, it's live"
            );
            assert!(
                legal_for(&back).contains(&"close"),
                "{act}: {:?}",
                legal_for(&back)
            );
        }
    }

    /// **A note and a new title from the page** (#1071, #1076, LLD §3):
    /// `note` is its text, `title` trimmed and bounded; one too long to
    /// read is no tap.
    #[test]
    fn a_note_and_a_title_tap_are_read() {
        let a = parse_act(&json!({"type": "act", "id": "t1", "action": "note", "note": " the dry kind ", "self": "h"})).unwrap();
        assert_eq!(
            (a.action.as_str(), a.note.as_deref(), a.title),
            ("note", Some("the dry kind"), None)
        );
        let b = parse_act(&json!({"type": "act", "id": "t1", "action": "title", "title": " New name ", "self": "h"})).unwrap();
        assert_eq!(
            (b.action.as_str(), b.title.as_deref()),
            ("title", Some("New name"))
        );
        // **Read up to twice a title's limit** (c2: 300), so the harness
        // says the limit; past that, no tap.
        let most = 2 * vilago_core::TITLE_MAX;
        assert!(parse_act(
            &json!({"type": "act", "id": "t1", "action": "title", "title": "x".repeat(most)})
        )
        .is_some());
        assert!(parse_act(
            &json!({"type": "act", "id": "t1", "action": "title", "title": "x".repeat(most + 1)})
        )
        .is_none());
        assert!(
            parse_act(&json!({"type": "act", "id": "t1", "action": "title"})).is_none(),
            "a title tap names one"
        );
    }

    #[test]
    fn a_giving_ask_and_its_answer() {
        let batch = json!([
            {"serial": 1, "payload": {"type": "giving"}},
            {"serial": 2, "payload": {"type": "more", "list": "done", "before": "t3"}},
            {"serial": 3, "payload": {"type": "giving", "extra": 1}},
        ])
        .to_string();
        assert_eq!(giving_asks_in(&batch), vec![None, None]);
        let answer = giving(
            &[Giving {
                id: "sam".into(),
                name: "Sam".into(),
                rooms: vec![GivingRoom {
                    conv: "trip".into(),
                    name: "Trip".into(),
                }],
            }],
            None,
        );
        assert_eq!(
            answer,
            json!({"type": "giving", "people": [
                {"id": "sam", "name": "Sam", "rooms": [{"conv": "trip", "name": "Trip"}]}
            ]})
        );
    }

    /// **For on a page asks for one row** (#1072, LLD proposed 11 and 12):
    /// `for` names it, and the answer says which row it answers.
    #[test]
    fn a_giving_ask_for_a_row_names_it_and_its_answer_too() {
        let batch = json!([
            {"serial": 1, "payload": {"type": "giving", "for": " t5 "}},
            {"serial": 2, "payload": {"type": "giving", "for": "x".repeat(33)}},
            {"serial": 3, "payload": {"type": "giving", "for": "t5", "people": []}},
        ])
        .to_string();
        assert_eq!(giving_asks_in(&batch), vec![Some("t5".to_string()), None]);
        assert_eq!(
            giving(&[], Some("t5")),
            json!({"type": "giving", "for": "t5", "people": []})
        );
    }

    /// The final review's C1: **the harness's own answer comes back through
    /// the card's log**, and is no ask.
    #[test]
    fn a_giving_answer_is_no_ask() {
        let batch = json!([{"serial": 1, "payload": giving(&[], None)}, {"serial": 2, "payload": giving(&[], Some("t1"))}]).to_string();
        assert!(giving_asks_in(&batch).is_empty());
    }

    /// **The groups an envoy can be for, asked and answered** (#971
    /// dedicated envoys): the ask has no `groups`; the answer, coming back
    /// through the card's log, is no ask.
    #[test]
    fn an_envoy_groups_ask_and_answer_have_their_shapes() {
        let asked = json!([{"serial": 1, "payload": {"type": "envoyGroups"}}]).to_string();
        assert!(envoy_groups_asked(&asked));
        let answer = envoy_groups(&[EnvoyGroup {
            conv: "g1".into(),
            name: "Trip".into(),
        }]);
        assert_eq!(
            answer,
            json!({"type": "envoyGroups", "groups": [{"conv": "g1", "name": "Trip"}]})
        );
        let back = json!([{"serial": 2, "payload": answer}]).to_string();
        assert!(!envoy_groups_asked(&back));
    }
}

/// **Handing to an agent, on the card** (#1022 PR 7; LLD §2, §4): what an
/// item's card is told of the child working it, and of offers to.
#[cfg(test)]
mod handing {
    use super::tests::{humans, store};
    use super::*;
    use vilago_core::{ConvId, HumanId, InstanceKey, Pointer, Tasks, Verb};

    fn yuki() -> Party {
        Party::Human {
            human: HumanId("yuki".into()),
        }
    }
    fn agent(a: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", a),
        }
    }
    fn seat(h: &str, a: &str) -> Seat {
        Seat {
            agent: InstanceKey::new(h, a),
            allowed: Vec::new(),
            zone: None,
            conv: ConvId(format!("seat-{a}")),
        }
    }
    fn the(t: &Tasks, id: &TaskId) -> Row {
        t.rows().unwrap().into_iter().find(|r| &r.id == id).unwrap()
    }
    /// Yuki's item, raised by j1.
    fn item(t: &Tasks) -> Row {
        let m = t
            .create_checked(
                vilago_core::NewRow {
                    conv: ConvId("seat-j1".into()),
                    by: Some(agent("j1")),
                    verb: Verb::FindOut,
                    pointer: Pointer::new("suvs").unwrap(),
                    to: yuki(),
                    title: Some("research SUVs".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        the(t, &m.id)
    }
    fn on(r: &Row, s: Option<&Seat>) -> Value {
        let rows = board_rows(
            std::slice::from_ref(r),
            &humans(),
            &Rooms::new(),
            s,
            &Default::default(),
        );
        serde_json::to_value(&rows[0]).unwrap()
    }

    #[test]
    fn offers_are_on_the_persons_own_seat_only() {
        let t = store();
        let r = item(&t);
        t.append(
            &r.id,
            &r.origin,
            Some(agent("j2")),
            TaskAct::Offered {
                note: Some("I could compare three".into()),
            },
        )
        .unwrap();
        let r = the(&t, &r.id);
        let mine = on(&r, Some(&seat("yuki", "j1")));
        assert_eq!(
            mine["offers"],
            json!([{"agent": "j2", "agentName": "Du - j2", "note": "I could compare three"}]),
            "{mine}"
        );
        assert!(on(&r, None).get("offers").is_none(), "not on a room's card");
        assert!(on(&r, Some(&seat("mia", "m3"))).get("offers").is_none());
        let legal = legal_for(&r);
        for a in ["hand", "comment", "offer"] {
            assert!(legal.contains(&a), "{a}: {legal:?}");
        }
    }

    /// Review Focus 1, the card's side: who has it and how it stands, and
    /// never the child's notes.
    #[test]
    fn with_says_who_has_it_and_how_it_stands() {
        let t = store();
        let r = item(&t);
        let made = vilago_core::hand_to(
            &t,
            &humans(),
            &r,
            &InstanceKey::new("yuki", "j2"),
            &HumanId("yuki".into()),
            false,
        )
        .unwrap();
        let child = the(&t, &made.id);
        t.append(
            &child.id,
            &child.origin,
            Some(agent("j2")),
            TaskAct::Claimed,
        )
        .unwrap();
        t.append(
            &child.id,
            &child.origin,
            Some(agent("j2")),
            TaskAct::Commented {
                text: "a working note".into(),
            },
        )
        .unwrap();
        let child = the(&t, &made.id);
        let w = with_of(&child, &humans());
        assert_eq!(
            (w.agent.as_str(), w.state.as_str(), w.since),
            ("j2", "claimed", child.moved_at)
        );
        let children: std::collections::BTreeMap<TaskId, Row> =
            [(r.id.clone(), child.clone())].into();
        let mut f = facts(&[r], &humans(), None, &People::new(), &Rooms::new(), None);
        put_with(&mut f, &children, &humans());
        assert_eq!(f["rows"][0]["with"]["agent"], "j2", "{f}");
        assert_eq!(f["rows"][0]["with"]["state"], "claimed", "{f}");
        assert!(!f.to_string().contains("a working note"), "{f}");
    }

    #[test]
    fn a_hand_offer_and_comment_tap_parse() {
        let hand =
            parse_act(&json!({"type": "act", "id": "t1", "action": "hand", "to": "j2"})).unwrap();
        assert_eq!(
            (hand.action.as_str(), hand.to.as_deref()),
            ("hand", Some("j2"))
        );
        for yes in [true, false] {
            let a = parse_act(
                &json!({"type": "act", "id": "t1", "action": "offer", "to": "j2", "yes": yes}),
            )
            .unwrap();
            assert_eq!((a.action.as_str(), a.yes), ("offer", Some(yes)));
        }
        let c = parse_act(
            &json!({"type": "act", "id": "t1", "action": "comment", "note": "three rows"}),
        )
        .unwrap();
        assert_eq!(c.note.as_deref(), Some("three rows"));
    }

    /// The final review's M2: **Comment on a done item too** (mockup 3a).
    #[test]
    fn a_done_item_takes_a_comment() {
        let t = store();
        let r = item(&t);
        t.append(
            &r.id,
            &r.origin,
            Some(agent("j2")),
            vilago_core::act_from("close", None, None, Vec::new()).unwrap(),
        )
        .unwrap();
        let done = the(&t, &r.id);
        assert!(
            legal_for(&done).contains(&"comment"),
            "{:?}",
            legal_for(&done)
        );
    }
}

#[cfg(test)]
mod results_on_the_card {
    use super::tests::{humans, store};
    use super::*;
    use vilago_core::{ConvId, InstanceKey, PathView, Pointer, Verb};

    fn j1() -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", "j1"),
        }
    }
    fn trip() -> ConvId {
        ConvId("trip".into())
    }
    /// Yuki's seat card: his agent's folders, and Trip's.
    fn yukis() -> PathView {
        PathView {
            home: "/home/vilago/.vilago".into(),
            own: vec![InstanceKey::new("yuki", "j1")],
            others: vec![InstanceKey::new("mia", "m3")],
            rooms: [(trip(), "Trip".to_string())].into_iter().collect(),
        }
    }
    /// j1's work in Trip, titled `title`, closed with `note`, `files` and
    /// `links`.
    fn done(title: &str, note: &str, files: &[&str], links: &[&str]) -> Row {
        let t = store();
        let m = t
            .create_checked(
                vilago_core::NewRow {
                    conv: trip(),
                    by: Some(j1()),
                    verb: Verb::Do,
                    pointer: Pointer::new("x").unwrap(),
                    to: j1(),
                    title: Some(title.into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        t.append(
            &m.id,
            &trip(),
            Some(j1()),
            TaskAct::Closed {
                note: Some(note.into()),
                files: files.iter().map(|f| f.to_string()).collect(),
                decided: false,
                links: links.iter().map(|l| l.to_string()).collect(),
            },
        )
        .unwrap();
        t.rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == m.id)
            .unwrap()
    }
    fn where_of(r: &Row) -> ResultRooms {
        [(r.id.clone(), vilago_core::results::rooms_of(r, &[]))]
            .into_iter()
            .collect()
    }
    fn on_card(r: &Row, view: &PathView) -> Value {
        let rows = vec![r.clone()];
        let mut f = facts(&rows, &humans(), None, &People::new(), &Rooms::new(), None);
        put_results(&mut f, &rows, &where_of(r), view);
        f["rows"][0].clone()
    }

    /// Review Focus 3.
    #[test]
    fn a_path_outside_the_viewers_folders_shows_its_name_only() {
        let hers = "/home/vilago/.vilago/h/mia/m3/workspace/plan.md";
        let r = done(&format!("tidy {hers}"), &format!("Done: {hers}"), &[], &[]);
        let f = on_card(&r, &yukis());
        assert_eq!(f["title"], "tidy plan.md", "{f}");
        assert_eq!(f["notes"][0]["text"], "Done: plan.md", "{f}");
        assert!(!f.to_string().contains(".vilago"), "{f}");
        assert_eq!(
            r.outcome_note.as_deref(),
            Some(format!("Done: {hers}").as_str()),
            "the store keeps what was written"
        );
    }

    /// **A row's lines, its ask and its outcome read paths as its viewer
    /// does** (#1071, #1076), as its notes do.
    #[test]
    fn a_rows_lines_ask_and_outcome_read_paths_as_the_viewer_does() {
        let hers = "/home/vilago/.vilago/h/mia/m3/workspace/plan.md";
        let t = store();
        let m = t
            .create_checked(
                vilago_core::NewRow {
                    conv: trip(),
                    by: Some(j1()),
                    verb: Verb::Do,
                    pointer: Pointer::new("x").unwrap(),
                    to: j1(),
                    note: Some(format!("tidy {hers}")),
                    title: Some("tidy".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        t.append(
            &m.id,
            &trip(),
            Some(j1()),
            vilago_core::act_from("note", Some(format!("see {hers}")), None, Vec::new()).unwrap(),
        )
        .unwrap();
        t.append(
            &m.id,
            &trip(),
            Some(j1()),
            TaskAct::Closed {
                note: Some(format!("Done: {hers}")),
                files: Vec::new(),
                decided: false,
                links: Vec::new(),
            },
        )
        .unwrap();
        let r = t
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == m.id)
            .unwrap();
        let f = on_card(&r, &yukis());
        assert_eq!(
            (
                f["ask"]["text"].as_str(),
                f["lines"][0]["text"].as_str(),
                f["outcome"]["text"].as_str()
            ),
            (
                Some("tidy plan.md"),
                Some("see plan.md"),
                Some("Done: plan.md")
            ),
            "{f}"
        );
        assert!(!f.to_string().contains(".vilago"), "{f}");
        let mut b = row_for(&r, &humans());
        show_paths(&mut b, &r, &Default::default(), &yukis());
        assert!(
            !serde_json::to_string(&b).unwrap().contains(".vilago"),
            "{b:?}"
        );
    }

    #[test]
    fn results_and_links_go_on_the_facts_as_the_viewer_reads_them() {
        let r = done(
            "plan",
            "done",
            &["docs/plan.md", "src/main.go", "inbox/mia-m3/costs.pdf"],
            &["https://github.com/x/y/pull/1"],
        );
        let f = on_card(&r, &yukis());
        assert_eq!(
            f["results"],
            json!([
                {"name": "💬 Trip/docs/plan.md", "opens": "reviewer", "i": 0},
                {"name": "m3/costs.pdf", "opens": "file", "i": 2},
            ]),
            "code opens nowhere, and isn't on the card: {f}"
        );
        assert_eq!(f["links"], json!(["https://github.com/x/y/pull/1"]));
        // A card that may not see Trip's folder: nothing of it, not its names.
        let away = PathView {
            rooms: Default::default(),
            ..yukis()
        };
        let f = on_card(&r, &away);
        let shown: Vec<&Value> = f["results"].as_array().into_iter().flatten().collect();
        assert!(
            shown.iter().all(|x| !x["opens"].is_null() && x["i"] != 0),
            "{f}"
        );
        // A page's rows read the same way.
        let mut b = board_rows(
            std::slice::from_ref(&r),
            &humans(),
            &Rooms::new(),
            None,
            &Default::default(),
        )
        .remove(0);
        show_paths(&mut b, &r, &where_of(&r), &yukis());
        assert_eq!(b.results[1].name, "m3/costs.pdf");
        assert_eq!(b.results[1].opens, Some(vilago_core::Opens::File));
    }

    /// The sheet shows a titled row's pointer too.
    #[test]
    fn a_pointer_is_rewritten_too() {
        let t = store();
        let hers = "/home/vilago/.vilago/h/mia/m3/workspace/plan.md";
        let m = t
            .create(vilago_core::NewRow {
                conv: trip(),
                by: Some(j1()),
                verb: Verb::Review,
                pointer: Pointer::new(hers).unwrap(),
                to: j1(),
                ..Default::default()
            })
            .unwrap();
        let r = t
            .rows()
            .unwrap()
            .into_iter()
            .find(|r| r.id == m.id)
            .unwrap();
        assert_eq!(on_card(&r, &yukis())["pointer"], "plan.md");
        let mut b = board_rows(
            std::slice::from_ref(&r),
            &humans(),
            &Rooms::new(),
            None,
            &Default::default(),
        )
        .remove(0);
        show_paths(&mut b, &r, &where_of(&r), &yukis());
        assert_eq!(b.pointer, "plan.md");
    }

    /// #1052's follow-ups, 6: an agent's other words on a row -- its
    /// offers' notes and an approval's reason. **Never a decision's options**
    /// (Yuki, after the final review): the card sends the one tapped back as
    /// the answer, so it stays as the agent wrote it.
    #[test]
    fn an_agents_other_words_are_rewritten_too() {
        let hers = "/home/vilago/.vilago/h/mia/m3/workspace/a.md";
        let r = done("plan", "done", &[], &[]);
        let rows = vec![r.clone()];
        let mut f = facts(&rows, &humans(), None, &People::new(), &Rooms::new(), None);
        f["rows"][0]["options"] = json!([format!("use {hers}")]);
        f["rows"][0]["offers"] =
            json!([{"agent": "j1", "agentName": "j1", "note": format!("from {hers}")}]);
        f["rows"][0]["approval"] = json!({"ref": "installs:1", "asked": {"kind": "ask", "agent": "j1",
            "body": "b", "yes": "y", "no": "n", "reason": format!("for {hers}"), "at": 1}});
        put_results(&mut f, &rows, &where_of(&r), &yukis());
        let row = &f["rows"][0];
        assert_eq!(row["options"][0], format!("use {hers}"), "{row}");
        assert_eq!(row["offers"][0]["note"], "from a.md", "{row}");
        assert_eq!(row["approval"]["asked"]["reason"], "for a.md", "{row}");
        let mut b: BoardRow = serde_json::from_value(f["rows"][0].clone()).unwrap();
        b.options = vec![format!("use {hers}")];
        b.offers[0].note = Some(format!("from {hers}"));
        b.approval.as_mut().unwrap().asked.as_mut().unwrap().reason = Some(format!("for {hers}"));
        show_paths(&mut b, &r, &where_of(&r), &yukis());
        assert_eq!(b.options, vec![format!("use {hers}")]);
        assert_eq!(b.offers[0].note.as_deref(), Some("from a.md"));
        assert_eq!(
            b.approval.unwrap().asked.unwrap().reason.as_deref(),
            Some("for a.md")
        );
    }

    /// #1052's follow-ups, 14: a card carries at most 20 of a row's
    /// results, and how many more there are.
    #[test]
    fn at_most_twenty_results_and_how_many_more() {
        let names: Vec<String> = (0..25).map(|i| format!("docs/{i}.md")).collect();
        let files: Vec<&str> = names.iter().map(String::as_str).collect();
        let r = done("plan", "done", &files, &[]);
        let f = on_card(&r, &yukis());
        assert_eq!(f["results"].as_array().unwrap().len(), RESULTS_SHOWN, "{f}");
        assert_eq!(f["resultsMore"], 5, "{f}");
        let mut b = board_rows(
            std::slice::from_ref(&r),
            &humans(),
            &Rooms::new(),
            None,
            &Default::default(),
        )
        .remove(0);
        show_paths(&mut b, &r, &where_of(&r), &yukis());
        assert_eq!((b.results.len(), b.results_more), (RESULTS_SHOWN, 5));
    }

    /// **Only results that open are counted** (PR 5's review; LLD §5:
    /// "`resultsMore` counts what's drawn"): code the card never draws
    /// doesn't push an openable file past the twentieth, nor make "and N
    /// more".
    #[test]
    fn code_neither_takes_a_place_nor_counts_as_more() {
        let names: Vec<String> = (0..20)
            .map(|i| format!("src/{i}.rs"))
            .chain((0..5).map(|i| format!("docs/{i}.md")))
            .collect();
        let files: Vec<&str> = names.iter().map(String::as_str).collect();
        let r = done("plan", "done", &files, &[]);
        let f = on_card(&r, &yukis());
        let shown = f["results"].as_array().unwrap();
        assert_eq!(shown.len(), 5, "{f}");
        assert!(shown.iter().all(|x| !x["opens"].is_null()), "{f}");
        assert_eq!(shown[0]["i"], 20, "each keeps the index open names: {f}");
        assert!(f.get("resultsMore").is_none(), "{f}");
        let mut b = board_rows(
            std::slice::from_ref(&r),
            &humans(),
            &Rooms::new(),
            None,
            &Default::default(),
        )
        .remove(0);
        show_paths(&mut b, &r, &where_of(&r), &yukis());
        assert_eq!((b.results.len(), b.results_more), (5, 0));
    }

    #[test]
    fn a_row_with_none_says_nothing_of_results() {
        let r = done("plan", "done", &[], &[]);
        let f = on_card(&r, &yukis());
        for k in ["options", "offers", "approval", "resultsMore"] {
            assert!(f.get(k).is_none(), "{k}: {f}");
        }
        assert!(
            f.get("results").is_none() && f.get("links").is_none(),
            "{f}"
        );
    }
}

#[cfg(test)]
mod opening {
    use super::*;

    #[test]
    fn an_open_tap_reads_its_row_and_index() {
        let o = parse_open(&json!({"type": "open", "id": "t9", "file": 2, "self": "abc"}))
            .expect("an open");
        assert_eq!(
            (o.id.0.as_str(), o.file, o.claimed_by.as_deref()),
            ("t9", 2, Some("abc"))
        );
        for bad in [
            json!({"type": "open", "id": "t9", "file": "docs/x.md"}),
            json!({"type": "open", "id": "t9", "file": -1}),
            json!({"type": "open", "id": "", "file": 0}),
            json!({"type": "open", "file": 0}),
            json!({"type": "act", "id": "t9", "file": 0}),
        ] {
            assert!(parse_open(&bad).is_none(), "{bad}");
        }
        let raw = json!([
            {"serial": 3, "payload": {"type": "open", "id": "t9", "file": 0}},
            {"serial": 4, "payload": {"type": "facts", "rows": []}},
        ])
        .to_string();
        assert_eq!(opens_in(&raw).len(), 1);
    }
}

/// **What a card's rows cost** (the board speed PR): timed, never asserted.
/// `cargo test -p vilago-board speed_ -- --ignored --nocapture`.
#[cfg(test)]
mod speed {
    use super::tests::{agent, humans, store};
    use super::*;
    use vilago_core::{ConvId, Pointer, TaskAct, Verb};

    #[test]
    #[ignore]
    fn speed_board_rows() {
        const ROWS: usize = 60;
        const LINES: usize = 20;
        const ROUNDS: u32 = 200;
        let t = store();
        let room = ConvId("room".into());
        for n in 0..ROWS {
            let made = t
                .create(vilago_core::NewRow {
                    conv: room.clone(),
                    by: Some(agent("j1")),
                    verb: Verb::Do,
                    pointer: Pointer::new(format!("p{n}")).unwrap(),
                    to: agent("j2"),
                    ..Default::default()
                })
                .unwrap();
            for k in 0..LINES {
                t.append(
                    &made.id,
                    &room,
                    Some(agent("j1")),
                    TaskAct::Noted {
                        text: format!("line {k}, as long as a note runs"),
                    },
                )
                .unwrap();
            }
        }
        let rows = t.rows().unwrap();
        let (h, rooms, approvals) = (humans(), Rooms::new(), std::collections::BTreeMap::new());
        let start = std::time::Instant::now();
        for _ in 0..ROUNDS {
            std::hint::black_box(board_rows(&rows, &h, &rooms, None, &approvals));
        }
        eprintln!(
            "SPEED board_rows: {ROWS} rows of {LINES} lines: {:?} a card",
            start.elapsed() / ROUNDS
        );
    }
}

/// **A row waiting for its person's reply** (#1337), in the room and on the
/// card.
#[cfg(test)]
mod a_wait {
    use super::tests::{agent, humans, store};
    use super::*;
    use vilago_core::{ConvId, Pointer, Verb};

    fn wait() -> TaskAct {
        TaskAct::Waiting {
            on: HumanId("yuki".into()),
            what: "the new wording".into(),
            since: 1,
        }
    }

    /// **The room's line names whom it waits for**, "Waiting for Yuki" in the
    /// agent's own one-to-one; **its reply says nothing**.
    #[test]
    fn a_wait_names_whom_and_its_reply_is_quiet() {
        let words = RowWords {
            headline: "update the confirmation email".into(),
            ..RowWords::default()
        };
        let id = TaskId("t1".into());
        let line = |unnamed| {
            phrase(
                Some("j1"),
                unnamed,
                None,
                &id,
                &wait(),
                Some(&words),
                &humans(),
            )
        };
        assert_eq!(
            line(false).unwrap(),
            "❓ j1 is waiting for Yuki: update the confirmation email"
        );
        assert_eq!(
            line(true).unwrap(),
            "❓ Waiting for Yuki: update the confirmation email"
        );
        let replied = TaskAct::Replied {
            by: HumanId("yuki".into()),
        };
        assert_eq!(
            phrase(
                Some("j1"),
                false,
                None,
                &id,
                &replied,
                Some(&words),
                &humans()
            ),
            None
        );
    }

    /// **The card's row says whom and what while it waits**, and nothing once
    /// its reply has come; and **the reply doesn't hide the wait** in one
    /// batch.
    #[test]
    fn the_cards_row_says_whom_and_what_while_it_waits() {
        let t = store();
        let room = ConvId("room1".into());
        let made = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(agent("j1")),
                verb: Verb::Do,
                pointer: Pointer::new("backend/Pricing.gs").unwrap(),
                to: agent("j1"),
                ..Default::default()
            })
            .unwrap();
        t.append(&made.id, &room, Some(agent("j1")), TaskAct::Claimed)
            .unwrap();
        let waited = t
            .append(&made.id, &room, Some(agent("j1")), wait())
            .unwrap();
        let r = row_for(&t.row(&made.id).unwrap().unwrap(), &humans());
        assert_eq!(
            (r.state.as_str(), r.wait_name.as_str(), r.wait_what.as_str()),
            ("claimed", "Yuki", "the new wording")
        );
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(
            (v["waitName"].as_str(), v["waitWhat"].as_str()),
            (Some("Yuki"), Some("the new wording"))
        );
        let replied = t
            .append(
                &made.id,
                &room,
                None,
                TaskAct::Replied {
                    by: HumanId("yuki".into()),
                },
            )
            .unwrap();
        let rows = t.rows().unwrap();
        let r = row_for(rows.iter().find(|x| x.id == made.id).unwrap(), &humans());
        assert_eq!((r.wait_name.as_str(), r.wait_what.as_str()), ("", ""));
        let v = serde_json::to_value(&r).unwrap();
        assert!(v.get("waitName").is_none(), "{v}");
        let lines = moved(&[waited, replied], &rows, &humans(), None);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0]
                .line
                .contains("is waiting for Yuki: backend/Pricing.gs"),
            "{}",
            lines[0].line
        );
    }
}

/// **One word for each state, from one table** (#1343; Yuki, 2026-10-30).
#[cfg(test)]
mod one_word_per_state {
    use super::tests::humans;
    use super::*;

    fn words(own: bool, waited: bool, after: Option<&str>) -> RowWords {
        RowWords {
            headline: "write the plan".into(),
            own,
            waited,
            after: after.map(str::to_string),
            ..RowWords::default()
        }
    }

    fn line(unnamed: bool, act: &TaskAct, row: &RowWords) -> Option<String> {
        phrase(
            Some("Du - j2"),
            unnamed,
            None,
            &TaskId("t1".into()),
            act,
            Some(row),
            &humans(),
        )
    }

    fn created(to: &str, after: Vec<TaskId>) -> TaskAct {
        TaskAct::Created {
            verb: vilago_core::Verb::Do,
            pointer: vilago_core::Pointer::new("docs/plan.md").unwrap(),
            to: Party::Agent {
                instance: InstanceKey::new("yuki", to),
            },
            note: None,
            after,
            title: Some("write the plan".into()),
            for_whom: None,
            asked: false,
            opens: None,
            approval: None,
            follows: Vec::new(),
            within: None,
            choices: None,
            due: None,
            repeat: None,
            notes: None,
            repeats: None,
            parent: None,
            titled_by: None,
            raised_from: None,
            from_their_words: false,
            tags: Vec::new(),
        }
    }

    /// **An agent's own task that runs straight away was started; one that
    /// waits first was added, after what it waits for** -- and its pickup is
    /// said as started, where the other's stays silent. A pickup of somebody
    /// else's task is started too; a task for somebody else was asked of
    /// them.
    #[test]
    fn own_work_is_started_or_added_and_a_pickup_is_started() {
        let tool = "▶️";
        assert_eq!(
            line(false, &created("j2", Vec::new()), &words(true, false, None)).unwrap(),
            format!("{tool} Du - j2 started: write the plan")
        );
        assert_eq!(
            line(true, &created("j2", Vec::new()), &words(true, false, None)).unwrap(),
            format!("{tool} Started: write the plan")
        );
        let after = vec![TaskId("t0".into())];
        assert_eq!(
            line(
                false,
                &created("j2", after.clone()),
                &words(true, true, Some("build it"))
            )
            .unwrap(),
            "🔗 Du - j2 added: write the plan · after \"build it\"".to_string()
        );
        assert_eq!(
            line(false, &TaskAct::Claimed, &words(true, false, None)),
            None,
            "its create said it started"
        );
        assert_eq!(
            line(false, &TaskAct::Claimed, &words(true, true, None)).unwrap(),
            format!("{tool} Du - j2 started: write the plan")
        );
        assert_eq!(
            line(false, &TaskAct::Claimed, &words(false, false, None)).unwrap(),
            format!("{tool} Du - j2 started: write the plan")
        );
        assert_eq!(
            line(true, &TaskAct::Claimed, &words(false, false, None)).unwrap(),
            format!("{tool} Started: write the plan")
        );
        assert_eq!(
            line(
                false,
                &created("j1", Vec::new()),
                &words(false, false, None)
            )
            .unwrap(),
            "➡️ Du - j2 asked Unu - j1: write the plan"
        );
    }

    /// **Each line says its state's event as the table writes it**: done,
    /// couldn't finish, handed back, waiting -- after a name, and alone.
    #[test]
    fn each_end_is_said_in_the_tables_words() {
        let row = words(false, false, None);
        let ends = [
            (
                TaskAct::Closed {
                    note: None,
                    files: Vec::new(),
                    decided: false,
                    links: Vec::new(),
                },
                Stands::Done,
                "",
            ),
            (
                TaskAct::Failed {
                    note: None,
                    files: Vec::new(),
                },
                Stands::Failed,
                "",
            ),
            (
                TaskAct::Declined {
                    note: None,
                    files: Vec::new(),
                    dropped: false,
                },
                Stands::HandedBack,
                "",
            ),
            (
                TaskAct::Waiting {
                    on: HumanId("yuki".into()),
                    what: "x".into(),
                    since: 0,
                },
                Stands::Waiting,
                "Yuki",
            ),
        ];
        for (act, stands, name) in ends {
            let named = line(false, &act, &row).unwrap();
            assert!(
                named.ends_with(&format!(" Du - j2 {}: write the plan", stands.did(name))),
                "{named}"
            );
            let alone = line(true, &act, &row).unwrap();
            assert!(
                alone.ends_with(&format!(" {}: write the plan", stands.did_alone(name))),
                "{alone}"
            );
        }
        assert_eq!(Stands::Failed.did(""), "couldn't finish");
        assert_eq!(Stands::Started.state(""), "Working on it");
        assert_eq!(Stands::Waiting.state("Yuki"), "Waiting for Yuki");
    }

    /// **`moved` names what an own task was added after**, from the rows.
    #[test]
    fn a_line_names_what_its_task_was_added_after() {
        let t = super::tests::store();
        let room = vilago_core::ConvId("room1".into());
        let j2 = super::tests::agent("j2");
        let first = t
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(j2.clone()),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("build it").unwrap(),
                to: j2.clone(),
                ..Default::default()
            })
            .unwrap();
        let second = t
            .create_checked(
                vilago_core::NewRow {
                    conv: room.clone(),
                    by: Some(j2.clone()),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("docs/plan.md").unwrap(),
                    to: j2.clone(),
                    after: vec![first.id.clone()],
                    title: Some("write the plan".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let lines = moved(&[second], &t.rows().unwrap(), &humans(), None);
        assert!(
            lines[0]
                .line
                .ends_with("added: write the plan · after \"build it\""),
            "{}",
            lines[0].line
        );
        // **A row from another chat isn't named** (deploy's review of #1346,
        // H1): a one-to-one's title stays out of the group's line.
        let dm = vilago_core::ConvId::direct("j2@x", "yuki@x");
        let private = t
            .create_checked(
                vilago_core::NewRow {
                    conv: dm.clone(),
                    by: Some(j2.clone()),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("statement.pdf").unwrap(),
                    to: j2.clone(),
                    title: Some("check Yuki's bank statement".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let third = t
            .create_checked(
                vilago_core::NewRow {
                    conv: room.clone(),
                    by: Some(j2.clone()),
                    verb: vilago_core::Verb::Do,
                    pointer: vilago_core::Pointer::new("docs/budget.md").unwrap(),
                    to: j2.clone(),
                    after: vec![private.id.clone()],
                    title: Some("tell the team".into()),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        let rows = t.rows().unwrap();
        let line = moved(std::slice::from_ref(&third), &rows, &humans(), None)[0]
            .line
            .clone();
        assert!(
            line.ends_with("added: tell the team · after another task"),
            "{line}"
        );
        assert!(!line.contains("bank statement"), "{line}");
        let r = rows.iter().find(|r| r.id == third.id).unwrap();
        assert_eq!(RowWords::of_in(r, &rows).after, None);
    }
}

/// **The board's own protocol, as `docs/board-wire-format.md` writes it**
/// (#1643): each update the card sends, read by the parser the harness uses,
/// and each the harness sends, built by the function that sends it. The
/// app's tests (`test/55-board-wire.test.mjs`) hold the page to the same
/// examples.
/// **One mark for each kind of line, from one table** (#1916; Yuki,
/// 2026-11-22). The expected marks are written out here, apart from the
/// table `phrase` reads, so the two can't drift together.
#[cfg(test)]
mod one_mark_per_line {
    use super::*;

    fn humans() -> Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j2")
            .account(2)
            .agent("j1")
            .account(1)
            .person("mia")
            .build()
    }

    fn party(who: &str) -> Party {
        Party::Agent {
            instance: InstanceKey::new("yuki", who),
        }
    }

    fn person(who: &str) -> Party {
        Party::Human {
            human: HumanId(who.into()),
        }
    }

    fn created(to: Party, after: &[&str], asked: bool, approval: bool) -> TaskAct {
        TaskAct::Created {
            verb: vilago_core::Verb::Do,
            pointer: vilago_core::Pointer::new("docs/plan.md").unwrap(),
            to,
            note: None,
            after: after.iter().map(|a| TaskId((*a).into())).collect(),
            title: Some("write the plan".into()),
            for_whom: None,
            asked,
            opens: None,
            approval: approval.then(|| "installs:1".to_string()),
            follows: Vec::new(),
            within: None,
            choices: None,
            due: None,
            repeat: None,
            notes: None,
            repeats: None,
            parent: None,
            titled_by: None,
            raised_from: None,
            from_their_words: false,
            tags: Vec::new(),
        }
    }

    fn closed(decided: bool, note: Option<&str>) -> TaskAct {
        TaskAct::Closed {
            note: note.map(str::to_string),
            files: Vec::new(),
            decided,
            links: Vec::new(),
        }
    }

    fn cancelled(stopped_for: Option<&str>) -> TaskAct {
        TaskAct::Cancelled {
            note: None,
            stopped_for: stopped_for.map(|h| HumanId(h.into())),
            replaced_by: None,
        }
    }

    /// What one case says: its kind, who did it, whether they are the row's
    /// own party, the act, and what the row knows.
    struct Case {
        kind: &'static str,
        who: &'static str,
        same: Option<bool>,
        act: TaskAct,
        row: RowWords,
        /// `None`: a started line, `▶️` (#2303).
        mark: Option<&'static str>,
    }

    fn row() -> RowWords {
        RowWords {
            headline: "write the plan".into(),
            ..RowWords::default()
        }
    }

    fn cases() -> Vec<Case> {
        let case = |kind, who, same, act, row, mark| Case {
            kind,
            who,
            same,
            act,
            row,
            mark,
        };
        let own = RowWords { own: true, ..row() };
        let approval = RowWords {
            approval: true,
            ..row()
        };
        vec![
            case(
                "added",
                "Yuki",
                Some(true),
                created(person("yuki"), &[], false, false),
                own.clone(),
                Some("➕"),
            ),
            case(
                "added after",
                "Du - j2",
                Some(true),
                created(party("j2"), &["t0"], false, false),
                own.clone(),
                Some("🔗"),
            ),
            case(
                "started, straight away",
                "Du - j2",
                Some(true),
                created(party("j2"), &[], false, false),
                own.clone(),
                None,
            ),
            case(
                "started, a pickup of one another gave",
                "Du - j2",
                None,
                TaskAct::Claimed,
                row(),
                None,
            ),
            case(
                "asked of an agent",
                "Du - j2",
                Some(false),
                created(party("j1"), &[], false, false),
                row(),
                Some("➡️"),
            ),
            case(
                "given to another person",
                "Yuki",
                Some(false),
                created(person("mia"), &[], false, false),
                row(),
                Some("➡️"),
            ),
            case(
                "handed to someone",
                "Du - j2",
                None,
                TaskAct::reassigned(party("j1")),
                row(),
                Some("➡️"),
            ),
            case(
                "given back",
                "Du - j2",
                None,
                TaskAct::reassigned(party("j1")),
                RowWords {
                    back: true,
                    ..row()
                },
                Some("↩️"),
            ),
            case(
                "waiting for a person",
                "Unu - j1",
                None,
                TaskAct::Waiting {
                    on: HumanId("yuki".into()),
                    what: "a date".into(),
                    since: 1,
                },
                row(),
                Some("❓"),
            ),
            case(
                "reopened",
                "Du - j2",
                None,
                TaskAct::Reopened { note: None },
                row(),
                Some("🔄"),
            ),
            case(
                "restored by its person",
                "Yuki",
                Some(true),
                TaskAct::Reopened { note: None },
                RowWords {
                    addressee: Some(person("yuki")),
                    ..row()
                },
                Some("🔄"),
            ),
            case(
                "finished",
                "Du - j2",
                None,
                closed(false, None),
                row(),
                Some("✅"),
            ),
            case(
                "failed",
                "Du - j2",
                None,
                TaskAct::Failed {
                    note: None,
                    files: Vec::new(),
                },
                row(),
                Some("❌"),
            ),
            case(
                "handed back",
                "Du - j2",
                None,
                TaskAct::Declined {
                    note: None,
                    files: Vec::new(),
                    dropped: false,
                },
                row(),
                Some("↩️"),
            ),
            case(
                "deleted, by a decline",
                "Du - j2",
                None,
                TaskAct::Declined {
                    note: None,
                    files: Vec::new(),
                    dropped: true,
                },
                row(),
                Some("🗑️"),
            ),
            case(
                "deleted",
                "Du - j2",
                None,
                cancelled(None),
                row(),
                Some("🗑️"),
            ),
            case(
                "stopped for a person",
                "Du - j2",
                None,
                cancelled(Some("yuki")),
                row(),
                Some("⏹️"),
            ),
            case(
                "withdrawn",
                "Du - j2",
                None,
                cancelled(None),
                approval.clone(),
                Some("🚫"),
            ),
            case(
                "needs an OK",
                "Du - j2",
                Some(false),
                created(person("yuki"), &[], false, true),
                row(),
                Some("✋"),
            ),
            case(
                "asked of another person's agent, waiting for its OK",
                "Du - j2",
                Some(false),
                created(party("j1"), &[], true, false),
                row(),
                Some("✋"),
            ),
            case(
                "allowed",
                "Yuki",
                None,
                closed(true, Some(ALLOWED)),
                approval.clone(),
                Some("👍"),
            ),
            case(
                "allowed, said yes",
                "Yuki",
                None,
                TaskAct::Allowed { note: None },
                row(),
                Some("👍"),
            ),
            case(
                "not allowed",
                "Yuki",
                None,
                closed(true, Some(NOT_ALLOWED)),
                approval.clone(),
                Some("🙅"),
            ),
            case(
                "decided",
                "Yuki",
                None,
                closed(true, Some("this one")),
                row(),
                Some("✅"),
            ),
            case(
                "answered",
                "Yuki",
                None,
                closed(true, Some("blue")),
                RowWords {
                    question: true,
                    ..row()
                },
                Some("💬"),
            ),
            case(
                "given, an offer's yes",
                "Yuki",
                None,
                TaskAct::OfferAnswered {
                    of: person("mia"),
                    yes: true,
                },
                row(),
                Some("🤝"),
            ),
        ]
    }

    /// **Every kind of line starts with its table's mark**, for any task:
    /// a started line is ▶️ (#2303), no info line wears a tool, and nothing
    /// wears the hourglass.
    #[test]
    fn each_kind_of_line_starts_with_its_mark() {
        let humans = humans();
        for c in cases() {
            for id in ["t1", "t2", "t3", "t7"] {
                for unnamed in [false, true] {
                    let line = phrase(
                        Some(c.who),
                        unnamed,
                        c.same,
                        &TaskId(id.into()),
                        &c.act,
                        Some(&c.row),
                        &humans,
                    )
                    .unwrap_or_else(|| panic!("{}: no line", c.kind));
                    let want = c.mark.unwrap_or("▶️");
                    assert!(
                        line.starts_with(&format!("{want} ")),
                        "{} on {id}: {line}",
                        c.kind
                    );
                    assert!(!line.starts_with('⏳'), "{} on {id}: {line}", c.kind);
                    assert!(
                        !TOOLS.iter().any(|t| line.starts_with(t)),
                        "no info line wears a tool: {} on {id}: {line}",
                        c.kind
                    );
                }
            }
        }
    }

    /// **Added, asked and started are the same for any two tasks, and a
    /// pickup of another's reads as a start** (#2303; the owner, 21 Dec: one
    /// fixed ▶️, not the task's own tool as #1916 had it).
    #[test]
    fn no_kind_of_line_rotates_by_task() {
        let humans = humans();
        let said = |kind: &str, id: &str| {
            let c = cases().into_iter().find(|c| c.kind == kind).unwrap();
            phrase(
                Some(c.who),
                false,
                c.same,
                &TaskId(id.into()),
                &c.act,
                Some(&c.row),
                &humans,
            )
            .unwrap()
        };
        for kind in [
            "added",
            "asked of an agent",
            "started, straight away",
            "started, a pickup of one another gave",
        ] {
            let first = said(kind, "t1");
            assert_eq!(first, said(kind, "t2"), "{kind}");
            assert_eq!(first, said(kind, "t9"), "{kind}");
        }
        for kind in [
            "started, straight away",
            "started, a pickup of one another gave",
        ] {
            assert!(said(kind, "t2").starts_with("▶️ "), "{kind}");
        }
        assert_eq!(
            said("started, a pickup of one another gave", "t4"),
            said("started, straight away", "t4"),
            "a pickup reads as a start, with the same mark"
        );
    }

    /// **▶️ is Started's alone and clashes with no working reaction**
    /// (#2303): it is in no `activity::pool`, and no other kind of line wears
    /// it. The kinds' other marks stay outside every pool too, bar the one
    /// overlap there is today, Offered's 🤝 with Delegating's: pinned, so a
    /// second one fails.
    #[test]
    fn the_started_mark_is_its_own_and_in_no_reaction_pool() {
        use vilago_core::activity::{pool, Class};
        use InfoLine::*;
        let kinds = [
            Added, AddedAfter, Started, Asked, Gave, Handed, GaveBack, Waiting, Reopened, Restored,
            Finished, Failed, HandedBack, Deleted, Stopped, Withdrawn, NeedsOk, Allowed,
            NotAllowed, Decided, Answered, Offered,
        ];
        // A new kind must be added above: this match has no `_`.
        for k in kinds {
            match k {
                Added | AddedAfter | Started | Asked | Gave | Handed | GaveBack | Waiting
                | Reopened | Restored | Finished | Failed | HandedBack | Deleted | Stopped
                | Withdrawn | NeedsOk | Allowed | NotAllowed | Decided | Answered | Offered => {}
            }
        }
        let pools: Vec<&str> = [
            Class::Thinking,
            Class::Coding,
            Class::Running,
            Class::Web,
            Class::Delegating,
        ]
        .into_iter()
        .flat_map(pool)
        .copied()
        .collect();
        assert_eq!(Started.mark(), "▶️");
        assert!(!pools.contains(&"▶️"), "a reaction wears the started mark");
        assert_eq!(
            kinds
                .iter()
                .filter(|k| **k != Started && k.mark() == "▶️")
                .count(),
            0,
            "another kind of line wears Started's mark"
        );
        let in_a_pool: Vec<&str> = kinds
            .iter()
            .map(|k| InfoLine::mark(*k))
            .filter(|m| pools.contains(m))
            .collect();
        assert_eq!(
            in_a_pool,
            ["🤝"],
            "only Offered's 🤝 is also a reaction's (Delegating)"
        );
    }
}

#[cfg(test)]
mod the_board_wire_format {
    use super::*;

    fn examples() -> std::collections::BTreeMap<String, Value> {
        let doc = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/board-wire-format.md"),
        )
        .expect("docs/board-wire-format.md");
        let mut out = std::collections::BTreeMap::new();
        let mut rest = doc.as_str();
        while let Some(at) = rest.find("```json example=") {
            let after = &rest[at + "```json example=".len()..];
            let (name, body) = after.split_once('\n').expect("a name line");
            let end = body.find("```").expect("a closing fence");
            out.insert(
                name.trim().to_string(),
                serde_json::from_str(&body[..end]).expect("example json"),
            );
            rest = &body[end..];
        }
        out
    }

    /// One update in a card's log, as dc-core hands a batch over.
    fn batch(p: &Value) -> String {
        json!([{"payload": p, "serial": 1}]).to_string()
    }

    const CARD_SENDS: [&str; 17] = [
        "act",
        "add",
        "open",
        "opened",
        "more",
        "standing",
        "version_mismatch",
        "update",
        "zone",
        "giving-ask",
        "giving-ask-any",
        "envoyGroups-ask",
        "act-tag",
        "left-ask",
        "more-left",
        "more-linked",
        "rowNotes-ask",
    ];
    const HARNESS_SENDS: [&str; 12] = [
        "facts",
        "facts-replaced",
        "refused",
        "page",
        "giving",
        "envoyGroups",
        "facts-tags",
        "left",
        "page-left",
        "page-linked",
        "page-lean",
        "rowNotes",
    ];

    /// **Every type the board speaks has its example**, and nothing else is
    /// in the doc.
    #[test]
    fn every_type_the_board_speaks_has_its_example() {
        let ex = examples();
        let names: std::collections::BTreeSet<&str> = ex.keys().map(String::as_str).collect();
        let all: std::collections::BTreeSet<&str> = CARD_SENDS
            .iter()
            .chain(&HARNESS_SENDS)
            .copied()
            .chain(["info-links"])
            .collect();
        assert_eq!(names, all);
        let types: std::collections::BTreeSet<&str> =
            ex.values().filter_map(|v| v["type"].as_str()).collect();
        assert_eq!(
            types,
            [
                "act",
                "add",
                "envoyGroups",
                "facts",
                "giving",
                "left",
                "more",
                "open",
                "opened",
                "page",
                "refused",
                "rowNotes",
                "standing",
                "update",
                "version_mismatch",
                "zone",
            ]
            .into()
        );
    }

    // Keep the harness's board destinations and the card's cold-start
    // cases on one list (#2254). A tag link is made by the card alone.
    #[test]
    fn board_info_links_have_a_card_route() {
        use std::collections::BTreeSet;
        let ex = examples();
        let links = &ex["info-links"];
        for (name, id) in [("row", "t2"), ("approvalRow", "t5")] {
            assert_eq!(links[name], row_anchor(&TaskId(id.into())));
        }
        // Compare families, keeping the distinct new-agent and proposal
        // routes. Setup includes fixed provider names and draft IDs.
        let shape = |href: &str| {
            let prefix = href.split_once('{').map_or(href, |(p, _)| p);
            for family in [
                "row-",
                "approve-",
                "setup-",
                "agent-",
                "confirm-",
                "new-agent~create-",
            ] {
                let start = format!("index.html#{family}");
                if prefix.starts_with(&start) {
                    return start;
                }
            }
            prefix.to_owned()
        };
        let tag = parse_left(&ex["left-ask"]).unwrap();
        assert_eq!(links["left"], format!("index.html#left-{tag}"));
        let documented: BTreeSet<_> = links
            .as_object()
            .unwrap()
            .iter()
            .filter(|(name, _)| *name != "left")
            .map(|(_, v)| shape(v.as_str().unwrap()))
            .collect();
        let mut sent = BTreeSet::new();
        for (path, src) in vilago_core::test_support::production_sources() {
            if !path.ends_with("vilago-board/src/lib.rs")
                && !path.ancestors().any(|p| p.ends_with("vilago/src"))
            {
                continue;
            }
            for line in src.lines().map(str::trim).filter(|l| !l.starts_with("//")) {
                for literal in line.split('"').skip(1).step_by(2) {
                    if literal.starts_with("index.html#")
                        || (literal == "index.html" && line.starts_with("href:"))
                    {
                        sent.insert(shape(literal));
                    }
                }
            }
        }
        assert_eq!(sent, documented);
    }

    /// **What the card sends, read as the harness reads it**, each a tap.
    #[test]
    fn the_harness_reads_what_the_card_sends_as_the_doc_has_it() {
        let ex = examples();
        let act = parse_act(&ex["act"]).expect("act");
        assert_eq!(
            (act.id.0.as_str(), act.action.as_str(), act.to.as_deref()),
            ("t1", "close", None)
        );
        let add = parse_add(&ex["add"]).expect("add");
        assert_eq!(
            (add.title.as_str(), add.claimed_by.as_deref()),
            ("buy milk", Some("yukis-hash"))
        );
        let open = parse_open(&ex["open"]).expect("open");
        assert_eq!(
            (open.id.0.as_str(), open.file, open.claimed_by.as_deref()),
            ("t1", 0, Some("yukis-hash"))
        );
        assert_eq!(parse_opened(&ex["opened"]).map(|o| o.none), Some(false));
        let more = parse_more(&ex["more"]).expect("more");
        assert_eq!(
            (more.list.as_str(), more.cursor.0.as_str()),
            ("done", "t20")
        );
        let s = parse_standing(&ex["standing"]).expect("standing");
        assert_eq!(
            (
                s.for_whom.0.as_str(),
                s.allow,
                s.agent.as_deref(),
                s.claimed_by.as_deref()
            ),
            ("yuki", false, Some("m3"), Some("mias-hash"))
        );
        let v = parse_version_mismatch(&ex["version_mismatch"]).expect("version_mismatch");
        assert_eq!(
            (v.app, v.server),
            (ASSET_VERSION, 99),
            "appVersion is the card's own ASSET_VERSION"
        );
        // Read by `zone_reports` in the harness's crate: its time zone.
        assert_eq!(ex["zone"]["timeZone"], "Europe/Berlin");
        assert_eq!(
            giving_asks_in(&batch(&ex["giving-ask"])),
            [Some("t2".to_string())]
        );
        assert_eq!(giving_asks_in(&batch(&ex["giving-ask-any"])), [None]);
        assert!(envoy_groups_asked(&batch(&ex["envoyGroups-ask"])));
        // **The newer card, asked for** (#1741), and nothing else is.
        assert!(update_asked(&batch(&ex["update"])));
        assert!(!update_asked(&batch(&ex["more"])));
        // **A tag, What's left, and its page** (#2080, §4).
        let tag = parse_act(&ex["act-tag"]).expect("act-tag");
        assert_eq!(
            (tag.id.0.as_str(), tag.action.as_str(), tag.tag.as_deref()),
            ("t41", "tag", Some("parents"))
        );
        assert_eq!(parse_left(&ex["left-ask"]).as_deref(), Some("parents"));
        assert_eq!(lefts_in(&batch(&ex["left-ask"])), ["parents"]);
        let more = parse_more(&ex["more-left"]).expect("more-left");
        assert_eq!(
            (more.list, more.tag.as_deref(), more.cursor.0.as_str()),
            (List::Left, Some("parents"), "t30")
        );
        let link = parse_more(&ex["more-linked"]).expect("more-linked");
        assert_eq!(
            (link.list.as_str(), link.cursor.0.as_str()),
            ("linked", "t21")
        );
        assert!(parse_more(&json!({"type":"more","list":"linked","id":"../t1"})).is_none());
        assert!(parse_more(&json!({"type":"more","list":"linked","before":"t1"})).is_none());
        // **An ended row's notes, asked** (#2221 part F3), and the
        // harness's own answer is no ask.
        assert_eq!(
            parse_row_notes(&ex["rowNotes-ask"]),
            Some(TaskId("t30".into()))
        );
        assert_eq!(
            row_notes_in(&batch(&ex["rowNotes-ask"])),
            [TaskId("t30".into())]
        );
        assert!(row_notes_in(&batch(&ex["rowNotes"])).is_empty());
        // The envoy groups' ask among them (#1643's PR 2).
        for name in CARD_SENDS {
            assert!(tally(&batch(&ex[name])).tapped, "{name} is no tap");
        }
    }

    /// **What the harness sends, as the doc has it**, built by the function
    /// that sends it; none of it a tap.
    #[test]
    fn the_harness_sends_what_the_doc_has() {
        let ex = examples();
        assert_eq!(ex["facts"]["v"], ASSET_VERSION);
        for r in ex["facts"]["rows"].as_array().expect("rows") {
            let row: BoardRow = serde_json::from_value(r.clone()).expect("a BoardRow");
            assert_eq!(serde_json::to_value(&row).unwrap(), *r);
        }
        assert_eq!(ex["facts-replaced"], replaced());
        assert_eq!(
            ex["refused"],
            refused(
                "yuki",
                &TaskId("t1".into()),
                "This has already ended: reopen it first"
            )
        );
        let rows: Vec<BoardRow> =
            serde_json::from_value(ex["page"]["rows"].clone()).expect("the page's rows");
        let list = List::parse("done").expect("a list");
        assert_eq!(ex["page"], page(list, rows.clone(), false));
        let link = parse_more(&ex["more-linked"]).unwrap();
        assert_eq!(ex["page-linked"], link.answer(rows, false));
        // **A tag's counts, What's left and its page** (#2080, §4).
        assert_eq!(ex["facts-tags"]["v"], ASSET_VERSION);
        let counts: Vec<TagCount> =
            serde_json::from_value(ex["facts-tags"]["tags"].clone()).expect("the counts");
        assert_eq!(
            serde_json::to_value(&counts).unwrap(),
            ex["facts-tags"]["tags"]
        );
        let board =
            |v: &Value| -> Vec<BoardRow> { serde_json::from_value(v.clone()).expect("BoardRows") };
        let l = &ex["left"];
        let num = |k: &str| l[k].as_u64().expect("a count") as usize;
        let shown = vilago_core::WhatsLeft {
            tag: l["tag"].as_str().expect("its tag").into(),
            open: num("open"),
            done: num("done"),
            chats: num("chats"),
            rows: Vec::new(),
            ended: Vec::new(),
            more: l["more"].as_bool().expect("more"),
        };
        assert_eq!(*l, left(&shown, board(&l["rows"]), board(&l["ended"])));
        assert!(board(&l["rows"])[0].tags.contains(&"parents".to_string()));
        let p = &ex["page-left"];
        assert_eq!(*p, left_page("parents", board(&p["rows"]), false));
        // **A lean row and its notes** (#2221 part F3): put back together,
        // the row the harness has, which it leans and answers as the doc
        // does.
        let lean = &ex["page-lean"]["rows"][0];
        let mut full = lean.clone();
        let whole = full.as_object_mut().expect("a row");
        for k in LEAN_KEYS.iter().chain(&["lean"]) {
            whole.remove(*k);
        }
        whole.extend(
            ex["rowNotes"]["row"]
                .as_object()
                .expect("its notes")
                .clone(),
        );
        let row: BoardRow = serde_json::from_value(full.clone()).expect("a BoardRow");
        assert_eq!(serde_json::to_value(&row).unwrap(), full);
        // Its mark, the stored row's last move, as the doc has it.
        let mark = ex["rowNotes"]["lean"]
            .as_str()
            .expect("its mark")
            .to_string();
        assert_eq!(lean["lean"], json!(mark));
        assert_eq!(
            row_notes_with(&full, mark.clone()).as_ref(),
            Some(&ex["rowNotes"])
        );
        let mut lean_page = page(List::parse("done").expect("a list"), vec![row], false);
        lean_payload_with(&mut lean_page, &|_| Some(mark.clone()));
        assert_eq!(lean_page, ex["page-lean"]);
        let text = |v: &Value| v.as_str().expect("a string").to_string();
        let people: Vec<Giving> = ex["giving"]["people"]
            .as_array()
            .expect("people")
            .iter()
            .map(|p| Giving {
                id: text(&p["id"]),
                name: text(&p["name"]),
                rooms: p["rooms"]
                    .as_array()
                    .expect("rooms")
                    .iter()
                    .map(|r| GivingRoom {
                        conv: text(&r["conv"]),
                        name: text(&r["name"]),
                    })
                    .collect(),
            })
            .collect();
        assert_eq!(ex["giving"], giving(&people, Some("t2")));
        assert_eq!(
            ex["envoyGroups"],
            envoy_groups(&[EnvoyGroup {
                conv: "g1".into(),
                name: "Trip".into(),
            }])
        );
        for name in HARNESS_SENDS {
            assert!(!tally(&batch(&ex[name])).tapped, "{name} counts as a tap");
        }
    }
}

#[cfg(test)]
mod lean_rows {
    use super::tests::{agent, humans, store};
    use super::*;
    use vilago_core::{ConvId, Pointer, Tasks, Verb};

    fn trip() -> ConvId {
        ConvId("trip".into())
    }

    /// `n` characters of words, as an agent writes them, from `seed`.
    fn words(seed: usize, n: usize) -> String {
        const W: [&str; 12] = [
            "the", "plan", "checked", "flights", "and", "hotel", "prices", "for", "next", "week",
            "booked", "train",
        ];
        let mut s = String::new();
        let mut i = seed;
        while s.len() < n {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(W[i % W.len()]);
            i = (i * 7 + 3) % 1009;
        }
        s.truncate(n);
        s
    }

    /// j1's row in Trip, asked by j2 in `ask` characters, with a note of
    /// each of `notes`' lengths, closed in `close` characters with a link
    /// when it is given.
    fn row(t: &Tasks, i: usize, ask: usize, notes: &[usize], close: Option<usize>) -> TaskId {
        let m = t
            .create_checked(
                vilago_core::NewRow {
                    conv: trip(),
                    by: Some(agent("j2")),
                    verb: Verb::Do,
                    pointer: Pointer::new(format!("p{i}")).unwrap(),
                    to: agent("j1"),
                    note: Some(words(i, ask)),
                    title: Some(words(i + 1, 60)),
                    ..Default::default()
                },
                |_| Ok(()),
            )
            .unwrap();
        for (k, n) in notes.iter().enumerate() {
            t.append(
                &m.id,
                &trip(),
                Some(agent("j1")),
                vilago_core::act_from("note", Some(words(i + k, *n)), None, Vec::new()).unwrap(),
            )
            .unwrap();
        }
        if let Some(n) = close {
            t.append(
                &m.id,
                &trip(),
                Some(agent("j1")),
                TaskAct::Closed {
                    note: Some(words(i + 9, n)),
                    files: Vec::new(),
                    decided: false,
                    links: vec![format!("https://github.com/x/y/pull/{i}")],
                },
            )
            .unwrap();
        }
        m.id
    }

    fn facts_of(t: &Tasks) -> Value {
        let rows = t.rows().unwrap();
        facts(&rows, &humans(), None, &People::new(), &Rooms::new(), None)
    }

    /// **An ended row carries what its line shows** (#2221 part F3): its
    /// title, how it ended, when and who. What its page alone reads is the
    /// answer to `rowNotes`, under the mark the lean row carries.
    #[test]
    fn an_ended_row_carries_only_what_its_line_shows() {
        let t = store();
        let id = row(&t, 1, 300, &[200, 200], Some(400));
        let mut f = facts_of(&t);
        let full = f["rows"][0].clone();
        let stored = t.rows().unwrap();
        lean_payload(&mut f, &stored);
        let lean = &f["rows"][0];
        assert_eq!(lean["lean"], json!(lean_mark(&stored[0])), "its last move");
        for k in [
            "id",
            "title",
            "state",
            "from",
            "to",
            "toName",
            "updatedAt",
            "legal",
        ] {
            assert_eq!(lean[k], full[k], "{k}: {lean}");
        }
        let o = &full["outcome"];
        assert_eq!(
            lean["outcome"],
            json!({"by": o["by"], "byName": o["byName"], "act": "closed", "at": o["at"]}),
            "{lean}"
        );
        for k in ["ask", "lines", "notes", "links"] {
            assert!(full.get(k).is_some(), "{k}: {full}");
            assert!(lean.get(k).is_none(), "{k}: {lean}");
        }
        let lines = full["lines"].as_array().unwrap().len() as u64
            + full["linesMore"].as_u64().unwrap_or(0);
        assert_eq!(lean["linesMore"], json!(lines), "every line it has had");
        assert!(
            lean.to_string().len() * 3 < full.to_string().len(),
            "{} of {}",
            lean.to_string().len(),
            full.to_string().len()
        );
        let answer = row_notes(&full, &stored[0]).expect("an ended row's notes");
        assert_eq!(
            (&answer["type"], &answer["id"], &answer["lean"]),
            (&json!("rowNotes"), &json!(id.0), &lean["lean"])
        );
        for k in ["ask", "lines", "notes", "links", "outcome"] {
            assert_eq!(answer["row"][k], full[k], "{k}");
        }
        // **Shown another way, the same mark** (j2's MUST 1 on #2239): an
        // answer reads its paths through a view of its own row alone, so
        // its words may differ from the facts'; its mark doesn't.
        let mut shown = full.clone();
        shown["lines"][0]["text"] = json!("see plan.md");
        assert_eq!(row_notes(&shown, &stored[0]).unwrap()["lean"], lean["lean"]);
        let mut other = stored[0].clone();
        other.id = TaskId("t999".into());
        assert_eq!(row_notes(&full, &other), None, "not this row");
        // **What's left's and a page's ended rows too**, as the facts'.
        let mut left = json!({"type": "left", "rows": [full.clone()], "ended": [full.clone()]});
        lean_payload(&mut left, &stored);
        assert_eq!((&left["rows"][0], &left["ended"][0]), (lean, lean));
        // A row whose stored row isn't given is left whole.
        let mut unknown = json!({"rows": [full.clone()]});
        lean_payload(&mut unknown, &[]);
        assert_eq!(unknown["rows"][0], full);
        // A note on it moves its mark: an older answer isn't drawn on it.
        t.append(
            &id,
            &trip(),
            Some(agent("j1")),
            vilago_core::act_from("note", Some("one more".into()), None, Vec::new()).unwrap(),
        )
        .unwrap();
        let mut g = facts_of(&t);
        lean_payload(&mut g, &t.rows().unwrap());
        assert_ne!(g["rows"][0]["lean"], lean["lean"]);
        assert_eq!(g["rows"][0]["linesMore"], json!(lines + 1));
    }

    /// **A live row stays whole, and an ended one keeps what its line
    /// reads**: a decision's answer, an approval's or a decided row's last
    /// note. One with nothing to leave off isn't marked.
    #[test]
    fn live_rows_stay_whole_and_an_ended_line_keeps_what_it_reads() {
        let t = store();
        row(&t, 1, 300, &[200, 200], None);
        let mut f = facts_of(&t);
        let live = f["rows"][0].clone();
        assert_eq!(live["state"], "open");
        lean_payload(&mut f, &t.rows().unwrap());
        assert_eq!(f["rows"][0], live, "a live row is never lean");
        let ask = json!({"by": "j1", "byName": "j1", "text": "Lisbon or Porto?"});
        let decided =
            json!({"by": "yuki", "byName": "Yuki", "act": "decided", "at": 5, "text": "Lisbon"});
        let mut rows = vec![
            json!({"id": "t1", "state": "closed", "kind": "decision", "outcome": decided, "ask": ask}),
            json!({"id": "t2", "state": "closed", "kind": "task", "approval": {"reference": "a1", "decide": false},
                "notes": [{"by": "Yuki", "act": "finished", "at": 5, "text": "not allowed"}], "ask": ask}),
            json!({"id": "t3", "state": "closed", "kind": "task",
                "notes": [{"by": "Yuki", "act": "decided", "at": 5, "text": "Porto"}], "ask": ask}),
            json!({"id": "t4", "state": "closed", "kind": "decision", "outcome": decided}),
            json!({"id": "t5", "state": "failed", "kind": "task", "ask": ask}),
            json!({"id": "t6", "state": "declined", "kind": "task", "ask": ask}),
            json!({"id": "t7", "state": "cancelled", "kind": "task", "ask": ask}),
            json!({"id": "t8", "state": "claimed", "kind": "task", "ask": ask}),
        ];
        let before = rows.clone();
        lean_with(&mut rows, &|id| Some(format!("m-{id}")));
        assert_eq!(
            rows[0]["outcome"], decided,
            "a decision's answer is its line"
        );
        assert_eq!(rows[1]["notes"], before[1]["notes"], "an approval's line");
        assert_eq!(rows[2]["notes"], before[2]["notes"], "a decided row's line");
        assert_eq!(rows[3], before[3], "nothing to leave off, so no mark");
        assert_eq!(rows[7], before[7], "a live row");
        for i in [0, 1, 2, 4, 5, 6] {
            assert!(rows[i].get("ask").is_none(), "{}", rows[i]);
            assert_eq!(
                rows[i]["lean"],
                json!(format!("m-{}", before[i]["id"].as_str().unwrap())),
                "{}",
                rows[i]
            );
        }
    }

    /// **A busy board, 80 rows half done, in at most 60 KB** (#2221
    /// part F3; j2's target). MEASURED (j2, 19 Dec): a snapshot of 80 rows
    /// was 130 KB, and its 42 ended rows' notes, asks, lines and outcomes 84
    /// KB of it. These rows make a snapshot as big, the ended ones carrying
    /// about 2 KB each that their line doesn't show.
    #[test]
    fn an_eighty_row_board_half_done_is_at_most_60_kb() {
        let t = store();
        for i in 0..40 {
            row(&t, i, 150, &[], None);
        }
        for i in 40..80 {
            row(&t, i, 250, &[250, 250], Some(300));
        }
        let mut f = facts_of(&t);
        assert_eq!(f["rows"].as_array().map(Vec::len), Some(80));
        let whole = f.to_string().len();
        lean_payload(&mut f, &t.rows().unwrap());
        let lean = f.to_string().len();
        println!("# 80 rows, half done: whole {whole} bytes, lean {lean}");
        assert!(
            (120_000..140_000).contains(&whole) && lean <= 60_000,
            "whole {whole} bytes, lean {lean}"
        );
    }

    /// **Asked only as the card asks** (#2221 part F3): a task's id, each
    /// once; never the harness's own answer, and never another word.
    #[test]
    fn a_rows_notes_are_asked_by_a_tasks_id() {
        let raw = json!([
            {"payload": {"type": "rowNotes", "id": "t12"}},
            {"payload": {"type": "rowNotes", "id": "t12"}},
            {"payload": {"type": "rowNotes", "id": "t13", "lean": "x", "row": {}}},
            {"payload": {"type": "rowNotes", "id": "../t14"}},
            {"payload": {"type": "rowNotes", "id": "t"}},
            {"payload": {"type": "rowNotes", "id": 15}},
            {"payload": {"type": "rowNotes", "id": format!("t{}", "1".repeat(20))}},
            {"payload": {"type": "left", "id": "t16"}},
            {"payload": {"type": "rowNotes", "id": "t17"}},
        ])
        .to_string();
        assert_eq!(
            row_notes_in(&raw),
            [TaskId("t12".into()), TaskId("t17".into())]
        );
        assert_eq!(
            row_notes_with(&json!({"id": "t1", "state": "open"}), "1".into()),
            None
        );
    }
}
