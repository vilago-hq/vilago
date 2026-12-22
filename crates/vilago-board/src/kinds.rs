//! **Every kind of update on a card, in one table** (#1643, the architecture
//! review's U3): what each side sends, which handler takes a card's, which is
//! a person's tap, which holds a flow open, and which only an older card
//! still sends.
//!
//! The harness reads it for a card's renewal ([`crate::tally`]) and for what
//! each seat handler takes (`vilago`'s `card_taps` hands every handler the
//! whole batch, and each takes the kinds the table gives it). The page is
//! given its own kinds of send from it as `OWN_KINDS` ([`with_kinds`]), as
//! it is given `WORDS`.

use serde_json::Value;

/// Which field of an update names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// `kind`: the flows' and the agent pages' protocols.
    Kind,
    /// `type`: the board's own (`docs/board-wire-format.md`) and the envoy's.
    Type,
}

/// Who sends an update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sender {
    /// The card, for something a person did on it.
    Card,
    /// The harness.
    Harness,
    /// **Both: the card asks, and the harness answers with `answer` set.**
    /// An ask has no `answer`: that is how the harness tells it from its own.
    Both { answer: &'static str },
}

/// **The handler that takes a card's update** (`vilago`'s `card_taps`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handler {
    /// The board's own `type`s, which `card_taps` reads itself.
    Board,
    /// The agent pages (`agentcard`).
    AgentPages,
    /// Setup's flows (`keycard`).
    Setup,
    /// The Claude sign-in (`claudelogin`).
    ClaudeSignIn,
    /// The Codex sign-in (`codexlogin`).
    CodexSignIn,
    /// Allow or Don't allow (`approvals`).
    Approvals,
    /// A scheduled job's Save and Delete (`jobs`).
    Jobs,
    /// The Watching tab's switches and asks (`watching`, #1987 step 6).
    Watching,
    /// A Ponto connection's pages (`ponto_setup`).
    PontoSetup,
    /// A Ponto connection's sign-in (`ponto_device`).
    PontoDevice,
    /// Invite someone (`village`).
    Invites,
    /// Make a visitor (`visiting`, from `village`'s).
    Visitors,
    /// The service list's signing key (`signing`, #2074).
    Signing,
}

/// **One row of [`CARD_KINDS`].**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardKind {
    /// Its `kind`, or its `type` (`key`).
    pub name: &'static str,
    pub key: Key,
    pub sender: Sender,
    /// What takes it when a card sends it. None for the harness's own, and
    /// for an older card's that nothing answers any more.
    pub handler: Option<Handler>,
    /// **A person's tap**, when the card sends it: a big card's renewal
    /// waits for quiet after one (the final review's M3, #1042).
    pub tap: bool,
    /// **A flow under way**, from either side: a big card isn't renewed
    /// while one is open (a Setup flow, a sign-in, an agent page).
    pub flow: bool,
    /// **Only an older card sends it** (#1643): kept, because old cards on
    /// phones still do, and the page no longer writes it.
    pub legacy: bool,
    /// **What it does changes the Connections row Setup shows** (#892), so
    /// Setup's facts follow at once.
    pub connections: bool,
    /// **Taken by the harness ahead of the card that sends it** (#1808; j2
    /// on #1822): the harness's side of a change landed first, so the page
    /// doesn't write it yet, and it isn't among the page's own kinds. Never
    /// one the page sends: the table's test fails once the card writes it,
    /// and the mark comes off in that change.
    pub ahead: bool,
}

impl CardKind {
    const fn new(name: &'static str, key: Key, sender: Sender, handler: Option<Handler>) -> Self {
        CardKind {
            name,
            key,
            sender,
            handler,
            tap: false,
            flow: false,
            legacy: false,
            connections: false,
            ahead: false,
        }
    }
    const fn tap(self) -> Self {
        CardKind { tap: true, ..self }
    }
    const fn flow(self) -> Self {
        CardKind { flow: true, ..self }
    }
    const fn legacy(self) -> Self {
        CardKind {
            legacy: true,
            ..self
        }
    }
    const fn connections(self) -> Self {
        CardKind {
            connections: true,
            ..self
        }
    }
    // No row is `ahead` now (the signing kinds were the last, #2074); the mark
    // stays for the next change that lands the harness's side first.
    #[allow(dead_code)]
    const fn ahead(self) -> Self {
        CardKind {
            ahead: true,
            ..self
        }
    }

    /// **Whether the card sent `p`**, by this row: a [`Sender::Both`]
    /// update is the card's when it is an ask.
    pub fn from_card(&self, p: &Value) -> bool {
        match self.sender {
            Sender::Card => true,
            Sender::Harness => false,
            Sender::Both { answer } => p.get(answer).is_none(),
        }
    }
}

/// A `kind` the card sends, taken by `handler`.
const fn card(name: &'static str, handler: Handler) -> CardKind {
    CardKind::new(name, Key::Kind, Sender::Card, Some(handler))
}

/// A `kind` only an older card sends, which nothing answers any more.
const fn retired(name: &'static str) -> CardKind {
    CardKind::new(name, Key::Kind, Sender::Card, None).legacy()
}

/// A `kind` the harness posts.
const fn harness(name: &'static str) -> CardKind {
    CardKind::new(name, Key::Kind, Sender::Harness, None)
}

/// A board `type` from `sender`.
const fn typed(name: &'static str, sender: Sender) -> CardKind {
    let handler = match sender {
        Sender::Harness => None,
        _ => Some(Handler::Board),
    };
    CardKind::new(name, Key::Type, sender, handler)
}

use Handler::{
    AgentPages, Approvals, ClaudeSignIn, CodexSignIn, Invites, Jobs, PontoDevice, PontoSetup,
    Setup, Signing, Visitors, Watching,
};

/// **Every kind of update on a card** (#1643): each once, by its [`Key`]
/// and name. Add a kind here, or a page's button sends what no handler takes
/// (`card_taps` says so in the log) and the card drops it back unsigned.
pub const CARD_KINDS: &[CardKind] = &[
    // **The board's own** (`docs/board-wire-format.md`).
    typed("act", Sender::Card).tap(),
    typed("add", Sender::Card).tap(),
    typed("open", Sender::Card).tap(),
    typed("opened", Sender::Card).tap(),
    typed("more", Sender::Card).tap(),
    typed("standing", Sender::Card).tap(),
    typed("version_mismatch", Sender::Card).tap(),
    // **The newer card, asked for** (#1741): its Update line.
    typed("update", Sender::Card).tap(),
    // The device's time zone (`vilago_core::xdc::report_zone`).
    typed("zone", Sender::Card).tap(),
    typed("giving", Sender::Both { answer: "people" }).tap(),
    // Asked from the new agent's page when an envoy is picked: a tap like
    // the rest (#1643).
    typed("envoyGroups", Sender::Both { answer: "groups" }).tap(),
    // **What's left for a tag** (#2080, §4): asked from a seat card, and
    // answered with its counts.
    typed("left", Sender::Both { answer: "open" }).tap(),
    // **An ended row's notes, asked when it is opened** (#2221 part F3):
    // answered with its details in `row`.
    typed("rowNotes", Sender::Both { answer: "row" }).tap(),
    typed("facts", Sender::Harness),
    typed("factsDelta", Sender::Harness),
    typed("page", Sender::Harness),
    typed("refused", Sender::Harness),
    // **An envoy's notes** (`docs/envoy-wire-format.md`, #971).
    typed("envoyNotes", Sender::Both { answer: "notes" }),
    typed("envoyNote", Sender::Both { answer: "text" }),
    // **The agent pages** (`docs/agent-config-wire-format.md`): each a flow
    // but the harness's facts push.
    card("agentconfig.apply", AgentPages).flow(),
    card("agentconfig.ask_facts", AgentPages).flow(),
    card("agentconfig.ask_job", AgentPages).flow(),
    card("agentconfig.ask_models", AgentPages).flow(),
    card("agentconfig.ask_picture", AgentPages).flow(),
    // **Pause, resume, remove** (#2214): the taps on an agent's page, and
    // what it is told of each; the counts the Remove page shows are asked.
    card("agentconfig.ask_removal", AgentPages).flow(),
    card("agentconfig.ask_soul", AgentPages).flow(),
    card("agentconfig.ask_speeds", AgentPages).flow(),
    card("agentconfig.color", AgentPages).flow(),
    card("agentconfig.create", AgentPages).flow(),
    card("agentconfig.icon", AgentPages).flow(),
    card("agentconfig.job_set", AgentPages).flow(),
    card("agentconfig.pause", AgentPages).flow(),
    card("agentconfig.prefs", AgentPages).flow(),
    card("agentconfig.remove", AgentPages).flow(),
    card("agentconfig.resume", AgentPages).flow(),
    card("agentconfig.soul_set", AgentPages).flow(),
    harness("agentconfig.facts"),
    harness("agentconfig.changed").flow(),
    harness("agentconfig.created").flow(),
    harness("agentconfig.creating").flow(),
    harness("agentconfig.icon_saved").flow(),
    harness("agentconfig.job").flow(),
    harness("agentconfig.job_saved").flow(),
    harness("agentconfig.models").flow(),
    harness("agentconfig.picture_is").flow(),
    harness("agentconfig.removal").flow(),
    harness("agentconfig.result").flow(),
    harness("agentconfig.soul").flow(),
    harness("agentconfig.soul_saved").flow(),
    harness("agentconfig.speeds").flow(),
    // **Allow or Don't allow** (`docs/approval-wire-format.md`).
    card("approval.decide", Approvals).tap(),
    harness("approval.result"),
    // **The sign-ins** (#807, #986).
    card("claude.start", ClaudeSignIn).flow(),
    harness("claude.failed").flow(),
    harness("claude.fetching").flow(),
    harness("claude.link").flow(),
    card("codex.start", CodexSignIn).flow(),
    harness("codex.failed").flow(),
    harness("codex.fetching").flow(),
    harness("codex.link").flow(),
    harness("codex.result").flow(),
    // **Setup's flows** (`docs/handoff-wire-format.md`, #805).
    card("handoff.request", Setup).flow(),
    card("handoff.submit", Setup).flow().connections(),
    harness("handoff.bundle").flow(),
    harness("handoff.progress").flow(),
    harness("handoff.result").flow(),
    card("keycard.list_models", Setup).flow(),
    harness("keycard.models").flow(),
    card("connection.disconnect", Setup).tap().connections(),
    card("connection.main", Setup).tap().connections(),
    harness("connection.result"),
    card("pebble.agent", Setup).connections(),
    card("pebble.connect", Setup).connections(),
    card("pebble.disconnect", Setup).connections(),
    card("pebble.renew", Setup).connections(),
    harness("pebble.result"),
    // A website login's page: its use log (#1110 2c), and a code typed in
    // for it, given up.
    card("site.uses", Setup).tap(),
    harness("site.failed"),
    harness("site.result"),
    // **Setup's question after mail is set up** (#2019, step 3): Yes makes a
    // quiet job woken by any mail, Not now makes nothing.
    card("mail.drafts", Setup).tap(),
    harness("mail.drafts.result"),
    // **A job's Save and Delete** (#965, #1045).
    card("schedule.delete", Jobs).tap(),
    card("schedule.edit", Jobs).tap(),
    harness("schedule.result"),
    // **The Watching tab** (#1987, step 6): a watch's pause, resume and stop,
    // its standing instruction, a correction deleted, and the card's asks for
    // the day's counts and the list of what was skipped. The harness answers.
    card("watch.pause", Watching).tap(),
    card("watch.resume", Watching).tap(),
    card("watch.stop", Watching).tap(),
    card("watch.change", Watching).tap(),
    card("watch.undo", Watching).tap(),
    card("watch.day", Watching),
    card("watch.skipped", Watching),
    harness("watch.result"),
    harness("watch.day.result"),
    harness("watch.skipped.result"),
    // **Invite someone** (#966), **and make a visitor**.
    card("invite.request", Invites).tap(),
    harness("invite.result"),
    card("visitor.make", Visitors).tap(),
    harness("visitor.result"),
    // **The service list's signing key** (#2074, PR 1): Make, Forget and Ask
    // me each time, from the operator's Setup. The harness's side landed first
    // (`ahead`); the page sends them now (j5, PR 2), so the marks are off.
    card("signing.make", Signing).tap(),
    card("signing.forget", Signing).tap(),
    card("signing.ask_again", Signing).tap(),
    harness("signing.result"),
    // **A Ponto connection's pages** (Ponto step 5): Change rules,
    // Disconnect and Take back of an "always" yes are taps.
    card("ponto.agents", PontoSetup),
    // **Setup's job of working out a connection** (#1808): a pasted link
    // starts it, and Cancel stops or clears it. The card sends them now
    // (#1808's card side), so their ahead marks are off.
    card("ponto.connect", PontoSetup),
    card("ponto.connect_cancel", PontoSetup).tap(),
    card("ponto.approve_tools", PontoSetup),
    // **OK, where vilago's list now sends a connection's key** (#1831):
    // the harness's side first, ahead of the page that shows the move.
    card("ponto.accept_move", PontoSetup),
    card("ponto.dismiss", PontoSetup),
    // **Retired** (#2039): no "always" yes is kept; an older card's Take
    // back is answered with a refusal and writes nothing.
    card("ponto.forget_always", PontoSetup).tap().legacy(),
    // **Retired** (#1947): the switch is gone; an older card's tap is
    // answered with a refusal and writes nothing.
    card("ponto.hand_in", PontoSetup).legacy(),
    // **Retired** (#2039): Always allow a connection (#1950) went; an older
    // card's switch is answered with a refusal and writes nothing.
    card("ponto.service", PontoSetup).tap().legacy(),
    card("ponto.registry", PontoSetup),
    card("ponto.revert", PontoSetup),
    card("ponto.rules", PontoSetup).tap(),
    card("ponto.ssh_link", PontoSetup),
    card("ponto.ssh_rules", PontoSetup),
    card("ponto.ssh_scan", PontoSetup),
    card("ponto.ssh_unlink", PontoSetup),
    card("ponto.unlink", PontoSetup).tap(),
    card("ponto.update", PontoSetup),
    harness("ponto.registry_found"),
    harness("ponto.result"),
    harness("ponto.ssh_keys"),
    // **Its sign-in** (#1643): the person signs in on the service's page
    // and pastes its address back into this card, within `ponto_code::LIFE`;
    // renewed between, they would paste into nothing. The paste ends it.
    card("ponto.sign_in", PontoDevice).flow(),
    card("ponto.paste", PontoDevice).tap(),
    card("ponto.probe", PontoDevice),
    harness("ponto.authorize"),
    harness("ponto.code"),
    harness("ponto.probed"),
    // **Retired** (#1643): only an older card sends these.
    //
    // Log in again now, on a website login's page (#1110 2c).
    card("site.again", Setup).tap().connections().legacy(),
    // The old key card's asks (#1065).
    retired("keycard.request_fresh").flow(),
    retired("keycard.report_unavailable").flow(),
    // An older card's mail flows, by name (#1042).
    retired("gmail").flow(),
    retired("icloud").flow(),
];

/// **The row for `name` under `key`**, if the table has one.
pub fn row(key: Key, name: &str) -> Option<&'static CardKind> {
    CARD_KINDS.iter().find(|r| r.key == key && r.name == name)
}

/// **The rows `p` is**: by its `type`, and by its `kind`.
pub fn rows_of(p: &Value) -> impl Iterator<Item = &'static CardKind> + '_ {
    [(Key::Type, "type"), (Key::Kind, "kind")]
        .into_iter()
        .filter_map(|(key, field)| row(key, p.get(field)?.as_str()?))
}

/// **What takes a card's `kind`**, retired or not.
pub fn handler_of(kind: &str) -> Option<Handler> {
    row(Key::Kind, kind)
        .filter(|r| r.sender == Sender::Card)
        .and_then(|r| r.handler)
}

/// **Whether `handler` takes the card's update `p`**: its `kind` is one the
/// table gives it.
pub fn takes(handler: Handler, p: &Value) -> bool {
    p["kind"]
        .as_str()
        .is_some_and(|k| handler_of(k) == Some(handler))
}

/// **What the page sends as a `kind`**, as it is given them (`OWN_KINDS`):
/// not the retired, which it no longer writes.
pub fn own_kinds() -> Value {
    Value::Array(
        CARD_KINDS
            .iter()
            .filter(|r| r.key == Key::Kind && r.sender == Sender::Card && !r.legacy && !r.ahead)
            .map(|r| Value::from(r.name))
            .collect(),
    )
}

/// **The kinds the harness sends**, as the page is given them
/// (`/*HARNESS_KINDS*/`): what Setup's test holds its `takes` to, so the
/// registry and the table cannot drift (#1623, #1575 step 5.3 PR 2).
pub fn harness_kinds() -> Value {
    Value::Array(
        CARD_KINDS
            .iter()
            .filter(|r| {
                r.key == Key::Kind && matches!(r.sender, Sender::Harness | Sender::Both { .. })
            })
            .map(|r| Value::from(r.name))
            .collect(),
    )
}

/// Where [`crate::card`] writes [`own_kinds`], the page's `OWN_KINDS`.
pub(crate) const KINDS_BEGIN: &str = "/*KINDS*/";
pub(crate) const KINDS_END: &str = "/*KINDS_END*/";
/// **And the kinds the harness sends** (#1623): what Setup's test reads.
pub(crate) const HARNESS_BEGIN: &str = "/*HARNESS_KINDS*/";
pub(crate) const HARNESS_END: &str = "/*HARNESS_KINDS_END*/";

/// **`page` with [`own_kinds`] as its `OWN_KINDS`** (#1643), so the card
/// takes back unsigned what the table has it send; refused unless the page
/// carries the markers once.
pub fn with_kinds(page: &str) -> anyhow::Result<String> {
    crate::between(page, KINDS_BEGIN, KINDS_END, &own_kinds())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    /// **What the page writes after `at`**, up to `q`, in each place.
    fn after<'a>(page: &'a str, at: &'a str, q: char) -> impl Iterator<Item = &'a str> + 'a {
        page.match_indices(at)
            .filter_map(move |(i, m)| page[i + m.len()..].split(q).next())
    }

    /// `x.y`, each part lower case, as `53-wire.test.mjs` reads a kind: a
    /// whole one, not the start of one the page builds (`"pebble." + act`).
    fn a_kind(k: &str) -> bool {
        k.split('.').count() > 1
            && k.split('.')
                .all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
    }

    /// **The kinds the page sends**: `kind: "x.y"` or `kind: 'x.y'`, as the
    /// parts write them, and Pebble's, named by variable
    /// (`<${PebbleButton} act="connect"`, `pebbleSend("pebble.agent")`). As
    /// `53-wire.test.mjs` reads them.
    fn the_page_sends() -> BTreeSet<String> {
        let page = crate::index_html();
        let mut kinds: BTreeSet<String> = ['"', '\'']
            .into_iter()
            .flat_map(|q| after(page, if q == '"' { "kind: \"" } else { "kind: '" }, q))
            .map(str::to_string)
            .collect();
        // The ring's acts, by their button (#1869 step 8: `PebbleButton`).
        kinds.extend(after(page, "PebbleButton} act=\"", '"').map(|k| format!("pebble.{k}")));
        kinds.extend(after(page, "pebbleSend(\"", '"').map(str::to_string));
        kinds.retain(|k| a_kind(k));
        kinds
    }

    /// The table's rows for `name` under `key`.
    fn rows(key: Key, name: &str) -> Vec<&'static CardKind> {
        CARD_KINDS
            .iter()
            .filter(|r| r.key == key && r.name == name)
            .collect()
    }

    /// **Each kind is in the table once**, so a card's update has one
    /// handler at most, and one answer to whether it is a tap.
    #[test]
    fn each_kind_is_in_the_table_once() {
        let mut seen = BTreeSet::new();
        let twice: Vec<String> = CARD_KINDS
            .iter()
            .map(|r| format!("{:?} {}", r.key, r.name))
            .filter(|k| !seen.insert(k.clone()))
            .collect();
        assert!(twice.is_empty(), "in the table twice: {twice:?}");
    }

    /// **Every kind the card sends is claimed by exactly one handler**
    /// (#1643): each `kind` the page writes is the card's, in the table
    /// once, with its handler; and each the table has the card send, the
    /// page still writes, or it is marked retired.
    #[test]
    fn every_kind_the_card_sends_has_one_handler() {
        let sent = the_page_sends();
        assert!(sent.len() >= 45, "the page's kinds weren't read: {sent:?}");
        for k in &sent {
            let r = rows(Key::Kind, k);
            assert_eq!(r.len(), 1, "{k} is in the table {} times", r.len());
            assert_eq!(r[0].sender, Sender::Card, "{k}");
            assert!(r[0].handler.is_some(), "no handler takes {k}");
            assert!(!r[0].legacy, "{k} is marked retired, and the page sends it");
        }
        let kept: BTreeSet<String> = CARD_KINDS
            .iter()
            .filter(|r| r.key == Key::Kind && r.sender == Sender::Card && !r.legacy && !r.ahead)
            .map(|r| r.name.to_string())
            .collect();
        let unsent: Vec<&String> = kept.difference(&sent).collect();
        assert!(
            unsent.is_empty(),
            "the page no longer sends these; mark them retired: {unsent:?}"
        );
    }

    /// **A kind ahead of its card isn't one the page sends** (#1808; j2 on
    /// #1822): once the card writes it, its `ahead` mark comes off, and it
    /// is held to the rule above like any other. It is the card's, with a
    /// handler, and never retired.
    #[test]
    fn a_kind_ahead_of_its_card_isnt_sent_yet() {
        let sent = the_page_sends();
        let ahead: Vec<&CardKind> = CARD_KINDS.iter().filter(|r| r.ahead).collect();
        // **Empty is fine** (#1808's card side): both of #1822's kinds are
        // sent now, so none is ahead. The loop still holds any future one.
        for r in ahead {
            assert!(
                !sent.contains(r.name),
                "the page sends {} now: take its ahead mark off",
                r.name
            );
            assert_eq!((r.key, r.sender), (Key::Kind, Sender::Card), "{}", r.name);
            assert!(r.handler.is_some() && !r.legacy, "{}", r.name);
        }
    }

    /// **Retired kinds stay** (#1643): old cards on phones still send them,
    /// and what took one still does. Only the card's are retired.
    #[test]
    fn a_retired_kind_is_still_taken() {
        let sent = the_page_sends();
        let retired: Vec<&CardKind> = CARD_KINDS.iter().filter(|r| r.legacy).collect();
        assert!(!retired.is_empty());
        for r in retired {
            assert_eq!(r.sender, Sender::Card, "{}", r.name);
            assert!(!sent.contains(r.name), "{} is sent", r.name);
        }
        assert_eq!(handler_of("site.again"), Some(Handler::Setup));
        assert!(takes(
            Handler::Setup,
            &json!({"v": 1, "kind": "site.again"})
        ));
    }

    /// **Every kind the page reads is in the table**, so whether the
    /// harness's answer holds a flow open is said there.
    #[test]
    fn every_kind_the_page_reads_is_in_the_table() {
        let page = crate::index_html();
        let read: BTreeSet<&str> = ["kind === ", "kind !== "]
            .into_iter()
            .flat_map(|at| {
                ['"', '\''].into_iter().flat_map(move |q| {
                    page.match_indices(at).filter_map(move |(i, m)| {
                        page[i + m.len()..].strip_prefix(q)?.split(q).next()
                    })
                })
            })
            .filter(|k| a_kind(k))
            .collect();
        assert!(read.len() >= 40, "the page's reads weren't read: {read:?}");
        let missing: Vec<&&str> = read
            .iter()
            .filter(|k| rows(Key::Kind, k).is_empty())
            .collect();
        assert!(
            missing.is_empty(),
            "the page reads kinds the table hasn't: {missing:?}"
        );
    }

    /// **The harness's own are nobody's to take, and no tap**; and only
    /// Setup's change its Connections row.
    #[test]
    fn the_harnesss_own_are_no_taps() {
        for r in CARD_KINDS.iter().filter(|r| r.sender == Sender::Harness) {
            assert!(r.handler.is_none() && !r.tap && !r.legacy, "{r:?}");
        }
        for r in CARD_KINDS.iter().filter(|r| r.connections) {
            assert_eq!(r.handler, Some(Handler::Setup), "{r:?}");
        }
        assert!(!takes(
            Handler::Jobs,
            &json!({"v": 1, "kind": "schedule.result"})
        ));
        assert!(takes(
            Handler::Jobs,
            &json!({"v": 1, "kind": "schedule.edit"})
        ));
        assert!(!takes(
            Handler::Jobs,
            &json!({"v": 1, "kind": "approval.decide"})
        ));
    }

    /// **An ask is the card's, and a tap; its answer is the harness's**
    /// (#1643): the envoy groups' as the giving's.
    #[test]
    fn an_ask_is_a_tap_and_its_answer_is_not() {
        let tally = |p: Value| crate::tally(&json!([{"serial": 1, "payload": p}]).to_string());
        assert!(tally(json!({"type": "envoyGroups"})).tapped);
        assert!(!tally(json!({"type": "envoyGroups", "groups": []})).tapped);
        assert!(tally(json!({"type": "giving", "for": "t2"})).tapped);
        assert!(!tally(json!({"type": "giving", "people": []})).tapped);
        let flow = tally(json!({"v": 1, "kind": "claude.link"}));
        assert!(flow.flowed && !flow.tapped, "{flow:?}");
        assert!(!tally(json!({"v": 1, "kind": "agentconfig.facts"})).flowed);
        let none = tally(json!({"v": 1, "kind": "made.up"}));
        assert!(!none.tapped && !none.flowed, "{none:?}");
    }

    /// **The page is given its kinds** as it is given `WORDS`: its own copy,
    /// which its tests read, is the table's, byte for byte. A page without
    /// the markers, or with two, is refused.
    #[test]
    fn the_page_is_given_its_kinds() {
        let want = format!(
            "const OWN_KINDS = new Set({KINDS_BEGIN}{}{KINDS_END});",
            own_kinds()
        );
        let page = crate::index_html();
        assert!(page.contains(&want), "54-history.js should carry {want}");
        assert_eq!(with_kinds(page).unwrap(), page);
        assert_eq!(
            with_kinds(&format!(
                "const OWN_KINDS = new Set({KINDS_BEGIN}[]{KINDS_END});"
            ))
            .unwrap(),
            want,
            "the markers' copy is replaced by the table"
        );
        assert!(with_kinds("const OWN_KINDS = new Set([]);").is_err());
        let twice = format!("{KINDS_BEGIN}[]{KINDS_END} {KINDS_BEGIN}[]{KINDS_END}");
        assert!(with_kinds(&twice).is_err());
    }
}
