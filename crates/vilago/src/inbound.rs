//! **An observed message, handled** (#1585, #1575 step 1d): `on_message`,
//! the admission gate, the dedupe claim and the append and what follows, and
//! what takes no turn, and the guard for a key pasted into a chat. Moved from
//! `renewal.rs` as it was; `renewal` re-exports what its callers import from
//! it, so they are unchanged.

use crate::board::cards;
use crate::dc::Message;
use crate::dc::Viewtype;
use crate::media::fetch_if_stubbed;
use crate::media::media_kind;
use crate::media::media_readiness;
use crate::onboarding::its_human_is_here;
use crate::questions::answer_of;
use crate::reading::addressed;
use crate::reading::exchange_partner;
use crate::reauth;
use crate::renewal::renewal_reply;
use crate::ring::place_owed;
use crate::ring::walk_the_room;
use crate::ring::Walk;
use crate::serve::dedupe;
use crate::serve::message_key;
use crate::serve::Observed;
use crate::work::Claimed;
use anyhow::Result;
use vilago_core::Actor;
use vilago_core::ChatKey;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::MsgRef;
use vilago_core::Part;
use vilago_core::Readiness;
use vilago_core::Timeline;
use vilago_tools::Requester;

/// **What a pasted key is for** (#341, #892; S13 on #1537), which says what
/// the person is told to do with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pasted {
    /// A model provider's key, handed over again with "add provider".
    Provider(&'static str),
    /// A key for a service agents connect to, connected again from Setup.
    Connection(String),
    /// An app password, set up again by its kind: Bluesky's or Google's.
    AppPassword(crate::connections::Service),
    /// **A Delta Chat secret key, an export of one, or a backup** (#2112 PR
    /// D, decision 10): never on the server, and never read by a turn.
    ChatKey { backup: bool },
}

impl Pasted {
    /// What it looked like, for the record: "a key for GitHub".
    pub(crate) fn what(&self) -> String {
        match self {
            Pasted::Provider(who) => format!("a key for {who}"),
            Pasted::Connection(who) => format!("a key for {who}"),
            Pasted::AppPassword(s) => format!("a {} app password", s.provider()),
            Pasted::ChatKey { backup: false } => "a Delta Chat secret key".to_string(),
            Pasted::ChatKey { backup: true } => "a Delta Chat backup".to_string(),
        }
    }

    /// **What the person is told**: it was deleted here, and since it went
    /// through the chat, to make a new one and hand that over in Setup.
    pub(crate) fn told(&self) -> String {
        const DELETED: &str = "so I deleted it on my side before anything read it. Please \
                               delete it on yours too, and since it went through this chat,";
        const SEALED: &str = "sealed on your own device, where nobody in the chat sees it.";
        match self {
            Pasted::Provider(who) => format!(
                "That looked like a key for {who}, {DELETED} delete that key at {who} and make \
                 a new one. Then ask me to add the provider: I will open Setup in the Vilago app \
                 for you to paste it into, {SEALED}"
            ),
            Pasted::Connection(who) => format!(
                "That looked like a key for {who}, {DELETED} delete that key at {who} and make \
                 a new one. Then connect {who} from Setup in the Vilago app, and paste the new \
                 one there: it's {SEALED}"
            ),
            Pasted::AppPassword(crate::connections::Service::Bluesky) => bluesky_pasted(),
            Pasted::AppPassword(s) => format!(
                "That looked like a {} app password, {DELETED} revoke it at {} and make a new \
                 one. Then type \"set up {}\": Setup opens in the Vilago app for you to paste it \
                 into, {SEALED}",
                s.provider(),
                s.app_passwords(),
                s.kind()
            ),
            // **Said as the plan says it** (#2112, decision 10): there's no
            // Setup for it, since it never comes to the server at all.
            Pasted::ChatKey { .. } => self.told_of_a_chat_key(true),
        }
    }

    /// **What the person is told of a Delta Chat secret key or backup**
    /// (#2112, decision 10), by whether this agent's copy was deleted: a
    /// copy that couldn't be is never said to be gone (j2's review of
    /// #2122, 8).
    pub(crate) fn told_of_a_chat_key(&self, deleted: bool) -> String {
        let what = match self {
            Pasted::ChatKey { backup: true } => {
                "That looked like a Delta Chat backup, which holds your secret key and your chats."
            }
            _ => "That was your Delta Chat secret key.",
        };
        let mine = if deleted {
            "I deleted my copy without reading it. Please delete it from this chat too"
        } else {
            "I couldn't delete my copy, though nothing here read it. Please delete it from this \
             chat yourself, for everyone"
        };
        format!("{what} {mine}: whoever has it can read your chats and write as you.")
    }
}

/// **A Delta Chat secret key, an export of one, or a backup, by its words
/// or its file's name** (#2112 PR D, decision 10): an armored secret key
/// anywhere in the text, a file named as Delta Chat names its key exports
/// (`private-key-*.asc`) or its backups (`delta-chat-backup-*`). A public
/// key (`public-key-*.asc`, `BEGIN PGP PUBLIC KEY BLOCK`) is none.
pub(crate) fn pasted_chat_key(text: &str, file: Option<&str>) -> Option<Pasted> {
    let name = file
        .map(|f| f.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if name.starts_with("delta-chat-backup") {
        return Some(Pasted::ChatKey { backup: true });
    }
    let named = name.starts_with("private-key-") && name.ends_with(".asc");
    (named || SECRET_ARMOR.iter().any(|a| text.contains(a)))
        .then_some(Pasted::ChatKey { backup: false })
}

/// The armor an OpenPGP secret key is written in: RFC 9580's, and the older
/// name some tools still write.
const SECRET_ARMOR: [&str; 2] = [
    "-----BEGIN PGP PRIVATE KEY BLOCK-----",
    "-----BEGIN PGP SECRET KEY BLOCK-----",
];

/// **How much of a file is read to tell a secret key by**: the armor may
/// come after a note, and a tar's first header is 512 bytes.
pub(crate) const SECRET_HEAD: usize = 4096;

/// **What a message carries that's a Delta Chat secret key or backup**: its
/// words, its file's name, or its file's first [`SECRET_HEAD`] bytes, read
/// as they are on this account now (a stub has no file yet).
pub(crate) fn secret_key_in(ctx: &crate::dc::Context, msg: &Message, text: &str) -> Option<Pasted> {
    pasted_chat_key(text, msg.get_filename().as_deref()).or_else(|| {
        let path = msg.get_file(ctx)?;
        let mut head = Vec::with_capacity(SECRET_HEAD);
        std::io::Read::read_to_end(
            &mut std::io::Read::take(std::fs::File::open(path).ok()?, SECRET_HEAD as u64),
            &mut head,
        )
        .ok()?;
        file_holds_a_secret_key(&head)
    })
}

/// **Whether a file's first bytes are a Delta Chat secret key or backup,
/// whatever it's called** (j2's review of #2122, 1 and 7): a backup's tar,
/// whose first entry is its database; the armor anywhere in the head, in
/// UTF-8 (a BOM or a note before it) or UTF-16 either way round; or a
/// binary secret-key packet.
pub(crate) fn file_holds_a_secret_key(head: &[u8]) -> Option<Pasted> {
    if head.starts_with(b"dc_database_backup.sqlite\0") {
        return Some(Pasted::ChatKey { backup: true });
    }
    let armored = SECRET_ARMOR.iter().any(|a| {
        let le: Vec<u8> = a.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = a.encode_utf16().flat_map(u16::to_be_bytes).collect();
        [a.as_bytes(), &le, &be]
            .iter()
            .any(|n| head.windows(n.len()).any(|w| w == *n))
    });
    (armored || starts_as_a_secret_key(head)).then_some(Pasted::ChatKey { backup: false })
}

/// **Whether a file starts with an OpenPGP secret-key packet** (tag 5, or 7
/// for a subkey): a whole packet header read, not its first byte (j2's
/// review of #2122, 1: 0xC5 is also Ś's, Š's and Ł's first byte in UTF-8,
/// and 0x94-0x97 are cp1252's ”, •, – and —). Its length, in either packet
/// format, is one a key's could be; its body starts with key version 4, 5 or
/// 6, a creation time, and a public-key algorithm RFC 9580 names; and a v5
/// or v6 key's material fits in the packet.
pub(crate) fn starts_as_a_secret_key(head: &[u8]) -> bool {
    let at = |i: usize| head.get(i).copied().map(usize::from);
    let be = |from: usize, n: usize| -> Option<usize> {
        head.get(from..from + n)
            .map(|b| b.iter().fold(0usize, |acc, &x| (acc << 8) | usize::from(x)))
    };
    let Some(first) = at(0) else {
        return false;
    };
    if first & 0x80 == 0 {
        return false;
    }
    let (tag, body, len) = if first & 0x40 != 0 {
        let tag = first & 0x3F;
        match at(1) {
            Some(l) if l < 192 => (tag, 2, Some(l)),
            Some(l) if l < 224 => (tag, 3, at(2).map(|l2| ((l - 192) << 8) + l2 + 192)),
            Some(255) => (tag, 6, be(2, 4)),
            // A partial length, which no key packet may have.
            _ => return false,
        }
    } else {
        let tag = (first >> 2) & 0x0F;
        match first & 0x03 {
            0 => (tag, 2, at(1)),
            1 => (tag, 3, be(1, 2)),
            2 => (tag, 5, be(1, 4)),
            // An indeterminate length, which no key packet has.
            _ => return false,
        }
    };
    let Some(len) = len else {
        return false;
    };
    if !matches!(tag, 5 | 7) || !(12..=64 * 1024).contains(&len) {
        return false;
    }
    // Version, then a four-byte creation time, then the algorithm.
    let (Some(version), Some(algorithm)) = (at(body), at(body + 5)) else {
        return false;
    };
    let known = matches!(algorithm, 1..=3 | 16..=19 | 22 | 25..=28);
    match version {
        4 => known,
        // A v5 or v6 key says how long its public material is.
        5 | 6 => known && be(body + 6, 4).is_some_and(|m| m > 0 && m + 10 < len),
        _ => false,
    }
}

/// **What the person is told for a pasted Bluesky app password** (#892):
/// revoke it in Bluesky, and hand a new one over with "set up bluesky".
pub(crate) fn bluesky_pasted() -> String {
    "That looked like a Bluesky app password, so I deleted it on my side before anything \
     read it. Please delete it on yours too, and since it went through this chat, revoke it \
     in Bluesky (Settings → App passwords) and make a new one. Then type \"set up bluesky\": \
     Setup opens in the Vilago app for you to paste it into, sealed on your own device, where \
     nobody in the chat sees it."
        .to_string()
}

/// **Whether `token` is shaped like a Bluesky app password** (#892): four
/// groups of four letters or digits joined by hyphens, a digit among them.
fn bluesky_shaped(token: &str) -> bool {
    let groups: Vec<&str> = token.split('-').collect();
    groups.len() == 4
        && groups
            .iter()
            .all(|g| g.len() == 4 && g.chars().all(|c| c.is_ascii_alphanumeric()))
        && token.chars().any(|c| c.is_ascii_digit())
}

/// **Whether a line of `text` is a Google app password** (S13 on #1537):
/// sixteen lowercase letters in four groups of four, as Google shows it,
/// alone on its line or after a label's colon. A line of four four-letter
/// words is prose too -- "sure that will work" -- so one group must be no
/// word: three letters in a row that aren't vowels, `y` counted as one,
/// which a four-letter word hardly ever has and all but about one random
/// password in 27 does. **Nor one of chat's own** ([`CHATS_OWN`]; j2's
/// review of #1564): "send http logs back" was deleted as a password.
fn google_app_password_shaped(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.rsplit(':').next().unwrap_or(line);
        let line = line.trim().trim_matches(['`', '"', '\'']);
        let groups: Vec<&str> = line.split_whitespace().collect();
        groups.len() == 4
            && groups
                .iter()
                .all(|g| g.len() == 4 && g.bytes().all(|b| b.is_ascii_lowercase()))
            && groups.iter().any(|g| {
                !CHATS_OWN.contains(g)
                    && g.as_bytes()
                        .windows(3)
                        .any(|w| w.iter().all(|b| !b"aeiouy".contains(b)))
            })
    })
}

/// **Four-letter words of chat with three letters in a row that aren't
/// vowels**: the acronyms and sounds that made a line of four four-letter
/// words look like a Google app password (j2's review of #1564) -- "lgtm
/// then push this", "fix html page here". A random password's group is one
/// of these about once in 14,000.
const CHATS_OWN: &[&str] = &[
    "brrr", "cmds", "ctrl", "dbms", "grpc", "grrr", "hmmm", "html", "http", "jpgs", "kthx", "lgtm",
    "mmmm", "msgs", "nfts", "nvme", "pdfs", "pfft", "pkgs", "pngs", "psst", "rfcs", "rpms", "rtfm",
    "sftp", "shhh", "smth", "smtp", "svgs", "thnx", "tldr", "xmpp", "zzzz",
];

/// **The prefixes of the keys Setup's Connect list takes** (S13 on #1537):
/// the catalog's own [`key_starts`], with the name of the service each is
/// for. Read once.
///
/// [`key_starts`]: vilago_core::ponto::catalog::Entry::key_starts
fn catalog_key_starts() -> &'static [(String, String)] {
    static STARTS: std::sync::LazyLock<Vec<(String, String)>> = std::sync::LazyLock::new(|| {
        vilago_core::ponto::catalog::entries()
            .into_iter()
            .flat_map(|e| {
                let name = e.description.name;
                e.key_starts.into_iter().map(move |p| (p, name.clone()))
            })
            .collect()
    });
    &STARTS
}

/// **Which key `text` holds**, if any token in it looks like one: a known
/// prefix, then only the characters keys are made of, long enough to be a
/// key and with a digit in it. The prefix alone is not enough -- `sk-learn`
/// is a library -- and a bare `sk-` needs more length than the prefixes that
/// say whose it is. Then a Bluesky or Google app password, by its shape.
///
/// Most specific first, so an OpenRouter key is not reported as OpenAI's.
pub(crate) fn pasted_key(text: &str) -> Option<Pasted> {
    const PROVIDERS: &[(&str, &str, usize)] = &[
        ("sk-or-", "OpenRouter", 32),
        ("sk-ant-", "Anthropic", 32),
        ("sk-proj-", "OpenAI", 32),
        ("sk-svcacct-", "OpenAI", 32),
        ("gsk_", "Groq", 32),
        ("xai-", "xAI", 32),
        ("pplx-", "Perplexity", 32),
        ("hf_", "Hugging Face", 32),
        ("AIza", "Google", 35),
        ("sk-", "OpenAI", 40),
    ];
    // **The tokens of the services agents connect to** (S13 on #1537), which
    // Setup's Connect list invites a person to make.
    const CONNECTIONS: &[(&str, &str, usize)] = &[
        ("github_pat_", "GitHub", 40),
        ("ghp_", "GitHub", 40),
        ("gho_", "GitHub", 40),
        ("ghu_", "GitHub", 40),
        ("ghs_", "GitHub", 40),
        ("ghr_", "GitHub", 40),
        ("glpat-", "GitLab", 26),
        ("lin_api_", "Linear", 40),
        ("lin_oauth_", "Linear", 40),
        ("xoxb-", "Slack", 32),
        ("xoxp-", "Slack", 32),
        ("xapp-", "Slack", 32),
        ("ntn_", "Notion", 40),
    ];
    text.split(|c: char| c.is_whitespace() || "\"'`<>()[]{},;".contains(c))
        .find_map(|token| {
            let token = token.trim_end_matches(['.', ':', '!', '?']);
            let keylike = token
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                && token.chars().any(|c| c.is_ascii_digit());
            if !keylike {
                return None;
            }
            if bluesky_shaped(token) {
                return Some(Pasted::AppPassword(crate::connections::Service::Bluesky));
            }
            let fits = |p: &str, min: usize| token.starts_with(p) && token.len() >= min;
            if let Some((_, who, _)) = PROVIDERS.iter().find(|(p, _, min)| fits(p, *min)) {
                return Some(Pasted::Provider(who));
            }
            if let Some((_, who, _)) = CONNECTIONS.iter().find(|(p, _, min)| fits(p, *min)) {
                return Some(Pasted::Connection(who.to_string()));
            }
            catalog_key_starts()
                .iter()
                .find(|(p, _)| fits(p, 32))
                .map(|(_, who)| Pasted::Connection(who.clone()))
        })
        .or_else(|| {
            google_app_password_shaped(text)
                .then_some(Pasted::AppPassword(crate::connections::Service::Google))
        })
}

/// **Whether `on_message` may refuse a message, or answer it itself with no
/// turn**, by its words alone (`text`, and the file's name, `file`): a pasted
/// key (#341) or a renewal's code, or one of the asks it answers by name --
/// a renewal, the Agent Config card, a new agent, Claude, Codex, a provider
/// or a connection -- a bare `1`, `2` or `3`, or a schedules file. A
/// superset: whether it would, given who sent it and what is open, is
/// `on_message`'s to decide. **So any single token of 16 to 2,048
/// characters is one** (`reauth::looks_like_a_code`): a bare link, say, is
/// never judged (deploy's approval of #1317, 5).
///
/// **What the supersession watcher never judges** (deploy's review of #1317,
/// B1). The judge's provider reads what it is given, so a key judged would
/// have been read before #341's guard deleted it; and an ask `on_message`
/// answers with no turn would stop the answer it replaces, leaving nothing to
/// answer either. So keep this beside the checks in `on_message` it mirrors.
pub(crate) fn may_take_no_turn(text: &str, file: Option<&str>) -> bool {
    answered_without_an_agent(text, file) || reauth::looks_like_a_code(text)
}

/// **What `on_message` answers itself, carrying nothing for an agent**, by
/// its words (j2's review of #1557): [`may_take_no_turn`] but a renewal's
/// code, whose shape -- any single token of 16 to 2,048 characters -- is a
/// bare link's, an id's and a hash's too. A burst's drivers are chosen
/// without these (`serve::read_burst`); a token stays in the running, so a
/// question with a link pasted after it is answered with the link. A
/// question before a renewal's code is still left unanswered, as it was.
pub(crate) fn answered_without_an_agent(text: &str, file: Option<&str>) -> bool {
    pasted_key(text).is_some()
        || pasted_chat_key(text, file).is_some()
        || reauth::is_the_ask(text)
        || crate::agentcard::is_the_ask(text)
        || crate::agentcard::is_new_agent(text)
        || crate::claudelogin::is_the_ask(text)
        || crate::codexlogin::is_the_ask(text)
        || crate::keycard::provider_asked(text).is_some()
        || crate::keycard::connection_asked(text).is_some()
        || answer_of(text).is_some()
        || file.is_some_and(crate::import_schedules::is_a_schedules_file)
}

/// Which items of a burst may drive a turn, by Message-ID.
///
/// **BY MESSAGE, NOT BY POSITION.** A turn needs two gates that are decided in
/// two different places: `drive`, here, from the burst's shape, and `first`,
/// inside `on_message`, from the dedupe claim. This used to pick ONE index --
/// the first copy of the newest message -- which bet that the index which
/// drives is also the one that claims. Nothing enforced it: a message whose
/// copies span two bursts is claimed in the first and driven in the second, so
/// the second's driver stops at `!first` and NOBODY plans. MEASURED by its
/// absence: not one "offering to nobody" decision exists in the room's whole
/// history. (An agent's reply arriving started no plan at all from 6583b0f
/// until #775, which lets one through only when it @-names an agent.)
///
/// Marking every copy of the newest message makes the bet unnecessary --
/// whichever copy claims also drives, and the rest stop at `!first` as before,
/// so it is still exactly one turn. The comment this replaces already warned
/// that "WHICH ITEM DRIVES is not simply the last one, and getting that wrong
/// means NOBODY ANSWERS"; it was right about the class and fixed one instance.
///
/// Newest means LAST ARRIVED, not a timestamp: a burst is what accumulated
/// while the previous walk ran, and the thing somebody is waiting on is the
/// one that landed last. **Arrived, not queued** (#1898): each copy joins the
/// queue from a task of its own, so the drain puts its burst back in the
/// order the event loop handed the messages on (`walk::Queued::arrived`).
///
/// **PER SENDER, because two people are not one person typing.** The rule this
/// implements was written as "three messages typed in a row are one thing
/// said", which is true of one person and false of two: with a single newest
/// message driving the whole burst, one of two people speaking at once was
/// observed, written to the timeline, and never answered. Nothing logged it as
/// a drop, because from the inside it is the coalescing working.
///
/// `group` is [`coalesces_with`]: every person is their own group, and all
/// agents share one.
///
/// The rule as its tests state it: [`drivers_among`], every message one that
/// may take a turn. The harness reads a burst with `serve::read_burst`.
#[cfg(test)]
pub(crate) fn drivers(items: &[(String, String)]) -> Vec<bool> {
    let all: Vec<(String, String, bool)> = items
        .iter()
        .map(|(g, id)| (g.clone(), id.clone(), true))
        .collect();
    drivers_among(&all)
}

/// [`drivers`], **where some messages take no turn of their own** (#1534,
/// B12): `(group, id, candidate)`. A sender's newest *candidate* drives, so
/// a question followed by a rename -- an info message dc-core gives its
/// person's own sender -- or by an ask the harness answers itself (a bare
/// `1`, a code, "Agent Config") is answered. It was only written down: the
/// rename drove, and returns before any turn.
///
/// **A sender with no candidate keeps their newest**: what takes no turn is
/// a superset (`renewal::may_take_no_turn`), so a lone bare link, say, still
/// drives, and `on_message` decides, as before.
pub(crate) fn drivers_among(items: &[(String, String, bool)]) -> Vec<bool> {
    // The last-queued message id within each group, and the last that may
    // take a turn; later entries win.
    let mut newest: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    let mut takes: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for (group, id, candidate) in items {
        newest.insert(group, id);
        if *candidate {
            takes.insert(group, id);
        }
    }
    items
        .iter()
        .map(|(group, id, _)| {
            let g = group.as_str();
            takes.get(g).or(newest.get(g)) == Some(&id.as_str())
        })
        .collect()
}

/// The group a burst item coalesces within -- see [`drivers`].
///
/// Agents share ONE group, for the messages that coalesce: an agent's message
/// starts a round only when it is an answer that @-names another agent (#775),
/// and `on_message` never lets the newest of the group drop one of those --
/// two agents each naming another are two requests.
///
/// An agent is recognised by the key its account signs with (#655, D7).
/// Everybody else gets their own group, keyed by their key where the message
/// had one -- two keys under one address are two senders -- and by address
/// otherwise. An unknown sender counts as a person, which is the safe
/// direction: the cost of a spurious group is one extra plan, and the cost of
/// wrongly sharing one is a person's message silently never answered.
pub(crate) fn coalesces_with(
    sender: &str,
    key: Option<&str>,
    registry: &vilago_core::Humans,
) -> String {
    match registry.instance_by_key(key) {
        // Not an address or a key, so it cannot collide with one.
        Some(_) => "\u{0}agents".into(),
        None => key.unwrap_or(sender).to_string(),
    }
}

/// The homes whose message walks a test makes panic (#1535, B22).
#[cfg(test)]
pub(crate) fn walk_panics(
) -> &'static std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>> {
    static P: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>>,
    > = std::sync::OnceLock::new();
    P.get_or_init(Default::default)
}

/// Returns whether this message was from a PERSON, so a burst can union it.
/// **This agent's copy of a Delta Chat secret key, deleted**, locally and
/// on the server (#2112 PR D). Whether it went: a person is never told it
/// did when it didn't (j2's review of #2122, 8).
pub(crate) async fn delete_a_secret_key(
    agent: &crate::dc::Context,
    msg_id: crate::dc::MsgId,
    key: &InstanceKey,
) -> bool {
    match crate::dc::delete_messages(agent, &[msg_id], false).await {
        Ok(()) => true,
        Err(e) => {
            eprintln!("vilago: could not delete a secret key from {key}'s account: {e:#}");
            false
        }
    }
}

/// **A secret key's deletion, recorded and told**: the timeline says it
/// happened, never the key; the chat is told, unless this agent only
/// watches there, and a tell that fails is logged, not handed back.
async fn tell_of_a_secret_key(
    timeline: &Timeline,
    agent: &crate::dc::Context,
    chat_id: crate::dc::ChatId,
    key: &InstanceKey,
    pasted: &Pasted,
    deleted: bool,
    watching: bool,
) -> Result<()> {
    timeline.append(
        Actor::Harness,
        None,
        EventKind::Decision {
            what: format!(
                "a message to {key} shaped like {} was {}",
                pasted.what(),
                if deleted {
                    "deleted"
                } else {
                    "kept from every turn, but couldn't be deleted"
                }
            ),
            reason: "a Delta Chat secret key never comes to the server, and a turn must never \
                     read one (#2112)"
                .into(),
        },
    )?;
    if !watching {
        let told = pasted.told_of_a_chat_key(deleted);
        if let Err(e) = crate::dc::send_text(agent, chat_id, told).await {
            eprintln!("vilago: {key} could not say a secret key was deleted: {e:#}");
        }
    }
    Ok(())
}

/// **A message edited into a Delta Chat secret key** (j2's review of #2122,
/// 7): dc-core rewrites an edited message's stored text in place and says
/// only `MsgsChanged`, so `on_message` never sees it. Each account deletes
/// its own copy; the first to claim it tells the chat. Not this account's
/// own messages, and not one that wasn't edited.
pub(crate) async fn secret_key_edited_in(
    home: &std::path::Path,
    registry: &vilago_core::Humans,
    agent: &crate::dc::Context,
    msg_id: crate::dc::MsgId,
) {
    let Ok(m) = Message::load_from_db(agent, msg_id).await else {
        return;
    };
    if !m.is_edited() || m.get_from_id() == crate::dc::ContactId::SELF || m.get_chat_id().is_trash()
    {
        return;
    }
    let Some(pasted) = pasted_chat_key(&m.get_text(), None) else {
        return;
    };
    let Some(inst) = registry
        .instances
        .iter()
        .find(|i| i.account == agent.get_id())
    else {
        return;
    };
    let key = inst.key();
    let deleted = delete_a_secret_key(agent, msg_id, &key).await;
    let claim = format!("secret key edited in {}", m.rfc724_mid());
    if dedupe(home).update(|d| d.claim(claim)).unwrap_or(false) {
        let told = pasted.told_of_a_chat_key(deleted);
        if let Err(e) = crate::dc::send_text(agent, m.get_chat_id(), told).await {
            eprintln!("vilago: {key} could not say a secret key was deleted: {e:#}");
        }
    }
}

pub(crate) async fn on_message(o: Observed) -> Result<bool> {
    let Observed {
        home,
        accounts,
        agent,
        inst,
        st,
        chat_id,
        msg_id,
        spoken,
        drive,
        person_earlier,
        resume,
    } = o;
    // Owned above so the walk can be spawned; borrowed here so the body below
    // reads exactly as it did when the loop owned it. The snapshots are kept
    // whole as well: a work turn outlives the walk and needs them.
    let owned = (home.clone(), accounts.clone(), st.clone());
    let home = home.as_path();
    let agent = &agent;
    let inst = &inst;
    let st = &*st;
    let key = inst.key();
    #[cfg(test)]
    if walk_panics().lock().unwrap().contains(home) {
        panic!("a test asked for this walk to panic");
    }
    let msg = Message::load_from_db(agent, msg_id).await?;
    let text = msg.get_text();
    let chat = crate::dc::chat(agent, chat_id).await?;
    // **A Delta Chat secret key is deleted before anything else** (#2112 PR
    // D; j2's review of #2122, 5): before the returns below for a key nobody
    // here has, a room the person isn't in, an envoy's arrival or a message
    // nobody can route, each of which would leave it in this account, its
    // blobs and its mailbox. What's said of it is said below, once the claim
    // says who says it.
    let chat_key = secret_key_in(agent, &msg, &text);
    let chat_key_deleted = match chat_key {
        Some(_) => delete_a_secret_key(agent, msg_id, &key).await,
        None => false,
    };

    // **The key first, the address second.** dc-core resolved this contact
    // from the key that signed the message, then overwrote its address with
    // whatever the message carried (`receive_imf.rs`, unconditional). So the
    // fingerprint is the identity and the address is a label that moves.
    let contact = crate::dc::Contact::get_by_id(agent, msg.get_from_id())
        .await
        .ok();
    let sender = contact
        .as_ref()
        .map(|c| c.get_addr().to_string())
        .unwrap_or_default();
    let sender_key = contact
        .as_ref()
        .and_then(|c| c.fingerprint())
        .map(|f| f.hex());

    // A 1:1 has no grpid — only encrypted GROUPS have one — so it is named by
    // the pair of addresses instead, ordered so both sides derive the same id.
    // This is the human's first conversation with their PA, so treating "no
    // grpid" as unroutable would make the whole onboarding path silent.
    //
    // **Named only from a key the install knows** (#655, `direct_conv`). A
    // one-to-one from any other key -- a stranger, or another key carrying a
    // person's address -- is not accepted, recorded or answered, and nobody
    // is told: it is logged, here, before `accept` below. A chat left a
    // contact request is also not one dc-core prefers when it looks a person
    // up by address.
    let conv = match ConvId::from_grpid(&chat.grpid) {
        Some(c) => c,
        None if contact.is_some() && !sender.is_empty() => {
            match crate::rooms::direct_conv(agent, &st.registry, contact.as_ref().unwrap()).await? {
                Some(c) => c,
                None => {
                    println!(
                        "vilago: {key} did not read a one-to-one from {sender} (key {}): not \
                         a key this install knows",
                        sender_key.as_deref().unwrap_or("none")
                    );
                    return Ok(false);
                }
            }
        }
        None => {
            // **The one legitimate `unrouted`, and it is a log rather than a
            // room.** Nothing runs here: this records why a message was
            // ignored and returns. The other two uses were a fallback that a
            // TURN then ran inside -- a room folder is keyed by the turn's
            // conversation, so the work landed in `shared/unrouted/` and the
            // real room was never told. If you find yourself reaching for this
            // name anywhere a turn or a wake can reach, that is the defect
            // coming back; see `Row::conv`.
            let timeline = Timeline::open(home, &ConvId("unrouted".into()))?;
            timeline.append(
                Actor::Harness,
                None,
                EventKind::Decision {
                    what: format!("ignored message {msg_id} in chat {chat_id}"),
                    reason:
                        "no grpid and no resolvable sender, so there is no conversation to name"
                            .into(),
                },
            )?;
            return Ok(false);
        }
    };

    // Accept before anything else: dc-core will not let this account send into
    // a chat it has not accepted, and every instance must accept its own copy.
    chat_id.accept(agent).await.ok();

    let timeline = Timeline::open(home, &conv)?;

    // **An agent may not be in a room its own person is not in** -- ADR 0001
    // §5, #123.
    //
    // The invariant is *"every agent's memory derives only from rooms its human
    // was in"*, and it is not mode-specific: an agent somewhere its person is
    // not knows more than they do, which is the case §4 calls restricted and §5
    // exists to make empty. Under one human it is vacuous -- they are in every
    // room their agents are. With two it is what stops "Yuki adds Sam's agent to
    // a room Sam is not in" quietly becoming the absent-human observer R2
    // rejected for v1, arriving by accident and with no tier to govern it.
    //
    // **Here, before the claim and before any turn**, because §8 puts
    // enforcement at ingestion: the transport delivers first and policy runs
    // second, so by the time a disallowed agent leaves it has already received
    // everything said. Leaving is hygiene; this is the boundary.
    //
    // **Refused is recorded with its reason** (§9). n-way's #1069 cost three
    // live runs because a refusal went somewhere that was not the log, which
    // from every log on the box is indistinguishable from the event vanishing.
    // It costs a person nothing -- ADR 0002 §7 puts the operator log off the
    // attention ladder entirely.
    match its_human_is_here(agent, chat_id, &st.registry, &inst.human).await {
        Some(true) => {}
        here => {
            timeline.append(
                Actor::Harness,
                None,
                EventKind::Decision {
                    what: format!("{} did not read this message", inst.key()),
                    reason: match here {
                        // `Some(true)` took the arm above; this is the two
                        // refusing cases, kept apart because "not here" and
                        // "cannot tell" send the next reader somewhere
                        // different.
                        Some(_) => format!(
                            "{} is not in this conversation, and an agent may not be \
                             somewhere its own person is not (ADR 0001 §5)",
                            inst.human.0
                        ),
                        // Unknown is refused, not admitted. A membership that
                        // cannot be read is not a membership.
                        None => format!(
                            "could not read who is in this conversation, so whether {} \
                             is here is unknown -- refused rather than assumed",
                            inst.human.0
                        ),
                    },
                },
            )?;
            return Ok(false);
        }
    }

    // **An envoy reads only its group and its person's own** (#971
    // dedicated envoys): in any other group it reads nothing, here at
    // ingestion as for a room its person isn't in, and its person is told
    // once. Its first outside group becomes its group here.
    if !conv.is_direct() && st.registry.is_envoy(&key) {
        // **Claimed only on a message from someone known** (deploy's second
        // pass on #1160): never on a member-added or member-removed line,
        // which a stranger's leaving is.
        let may_claim = !msg.is_info() && st.registry.known_in(sender_key.as_deref(), conv.group());
        if let Some(why) = crate::envoy_group::on_arrival(
            home,
            &st.registry,
            agent,
            inst,
            chat_id,
            &chat.grpid,
            may_claim,
        )
        .await
        {
            timeline.append(
                Actor::Harness,
                None,
                EventKind::Decision {
                    what: format!("{key} did not read this message"),
                    reason: why,
                },
            )?;
            return Ok(false);
        }
    }

    // **An envoy shows its Job where it has just arrived** (#971
    // transparency): the member-added line, or the first message, is the
    // first an envoy sees of a group, and its Job goes out then rather than
    // at its first answer. Asked as any send is (`floor::may_speak`), which
    // is where it is shown, so a silent group is shown nothing yet.
    if !conv.is_direct() && st.registry.is_envoy(&key) {
        if let Err(e) = crate::floor::may_speak(agent, chat_id).await {
            if !crate::floor::is_silent(&e) {
                eprintln!("vilago: {key} did not show its Job in {}: {e:#}", conv.0);
            }
        }
    }

    // **Whether this agent only watches this group** (#1987): then it leaves
    // no trace in it. Its sends are refused at the gate, and the three traces
    // that aren't sends are guarded below: a read receipt, a transcript echoed
    // into the group, and the wait for a late file, which puts a ⏳ on the message.
    let watching = !conv.is_direct() && crate::observing::watching_instance(home, inst, &conv.0);

    // **A dc-core info message starts no round** (#645): a group image
    // changed, a member added or removed, a rename. dc-core delivers each as
    // an `IncomingMsg`, so a `change_icon` sent from one agent's account
    // offered the floor to every other agent in the group. The chat is
    // accepted above, so it is still taken on; nothing else happens.
    if msg.is_info() {
        return Ok(false);
    }

    // Exactly-once: the first instance to observe this message writes it. The
    // others still fold the same log, so nothing is lost by not claiming.
    // Exactly-once across restarts as well as across accounts: `update` does
    // the read, the check and the write under one lock, so two walks landing
    // on two copies of one message cannot both come away first.
    let claim_key = message_key(&conv, &msg, &sender);
    let first = dedupe(home).update(|d| d.claim(claim_key.clone()))?;
    // **Held for as long as this walk runs.** The claim is already written; this
    // records that nothing has been delivered for it yet, so a SIGTERM before
    // the reply hands it back instead of leaving the message permanently
    // unanswered. Dropped when the walk returns, however it returns.
    let _claimed =
        first.then(|| Claimed::new(claim_key.clone(), home, inst.account, msg_id.to_u32()));
    // **A message claimed and then not recorded is handed back** (#675).
    // Everything from here on is run as one block, so an error anywhere in it
    // reaches the end of this function. One before the message was written
    // down -- a timeline that could not be appended to, a send in one of the
    // harness's own answers that failed -- used to leave the claim in place:
    // no other copy, and no restart, answered the message. It is now handed
    // back as a stop hands back an unfinished claim: the claim forgotten, the
    // message queued for the next process. An early return that answered the
    // message is not an error, and an error after it was recorded is the
    // walk's to handle.
    let mut recorded = false;
    let out: Result<bool> = async {
        // What follows is mirrored, by its words, in `may_take_no_turn`, which
        // the supersession watcher reads before it judges anything (#1317's
        // review, B1): a check added here goes there too.
        //
        // **A Delta Chat secret key never reaches a turn, in any chat** (#2112
        // PR D, decision 10): pasted, as a key export, as a backup, or as a
        // file that starts as one whatever it's called. Each agent deleted its
        // own copy, locally and on the server, as soon as it loaded it (above);
        // the first records that it happened, never the key, and says so in
        // the chat -- as does a turn resumed for a file that came late, which
        // claims nothing -- unless it only watches there. A secret key read in
        // a group is as exposed as anywhere. Saying so can fail (a silent
        // group): that isn't an error to hand back. `may_take_no_turn` mirrors
        // this by the words and the file's name; a binary key under another
        // name is found only here, by its bytes.
        if let Some(pasted) = chat_key {
            if first || resume.is_some() {
                tell_of_a_secret_key(
                    &timeline,
                    agent,
                    chat_id,
                    &key,
                    &pasted,
                    chat_key_deleted,
                    watching,
                )
                .await?;
            }
            return Ok(true);
        }
        //
        // **A key pasted into a one-to-one never reaches a turn** (#341). Here,
        // before the message is written anywhere a turn reads and before any
        // turn runs. The agent's copy is deleted -- locally and on the server --
        // and the person is told to delete theirs: dc-core deletes a message for
        // everyone only when it is the account's OWN ("Can delete only own
        // messages for others", `delete_msgs_ext` at 322dd11), and this one is
        // the person's. What is recorded says that it happened, never the key.
        if first && chat.get_type() == crate::dc::Chattype::Single {
            if let Some(pasted) = pasted_key(&text) {
                if let Err(e) = crate::dc::delete_messages(agent, &[msg_id], false).await {
                    eprintln!("vilago: could not delete a pasted key from {key}'s account: {e:#}");
                }
                timeline.append(
                    Actor::Harness,
                    None,
                    EventKind::Decision {
                        what: format!(
                            "a message to {key} shaped like {} was deleted",
                            pasted.what()
                        ),
                        reason: "a key is handed over only in the harness's card, and a turn must \
                             never read one (#341)"
                            .into(),
                    },
                )?;
                crate::dc::send_text(agent, chat_id, pasted.told()).await?;
                return Ok(true);
            }
        }
        // **A login renewal is the harness's to answer, not the agent's** (#258).
        // The agent cannot take a turn about it: the reason it is being asked is
        // that its model login no longer works. So the ask, and the code pasted
        // after it, are answered here and never become a turn.
        //
        // Only in a one-to-one, and only from the agent's own person -- matched on
        // the signing key first, as every other ownership check is. In a group the
        // words are ordinary conversation, and a stranger cannot start or finish a
        // renewal of somebody else's login.
        if reauth::may_renew(
            first,
            chat.get_type() == crate::dc::Chattype::Single,
            st.registry.is_owner_by_key(sender_key.as_deref(), &key),
        ) {
            // **The Agent Config card, asked for by name** (#500): answered here
            // for the reason a renewal is -- no turn is taken, so it works while
            // the agent's model does not. It opens on this agent.
            if crate::agentcard::is_the_ask(&text) {
                let turn = vilago_core::TurnId::message(msg.rfc724_mid());
                let said = crate::agentcard::asked_by_name(
                    vilago_home::here::Here::new(home, &accounts, st),
                    &key,
                    &conv,
                    &turn,
                )
                .await?;
                if let Some(said) = said {
                    crate::dc::send_text(agent, chat_id, said).await?;
                }
                return Ok(true);
            }
            // **New agent, asked for by name** (#804): a line that opens the
            // Tasks app's flow, with no turn.
            if crate::agentcard::is_new_agent(&text) {
                crate::agentcard::new_agent_asked(home, &accounts, st, &key, agent, chat_id)
                    .await?;
                return Ok(true);
            }
            // **A renewal's code** (#794): answered here, so it works while the
            // agent's model does not. A Claude code from Setup comes sealed to
            // the Tasks app instead (#807).
            if let Some(reply) = renewal_reply(home, st, &key, &text).await {
                crate::dc::send_text(agent, chat_id, reply).await?;
                return Ok(true);
            }
            // **Claude, asked for by name** (#807): the line that opens it in
            // Setup, before the providers' words, which do not know Claude.
            if crate::claudelogin::is_the_ask(&text) {
                crate::claudelogin::asked_by_name(home, &accounts, st, &key, agent, chat_id)
                    .await?;
                return Ok(true);
            }
            // **Codex, asked for by name** (#986), as Claude is.
            if crate::codexlogin::is_the_ask(&text) {
                crate::codexlogin::asked_by_name(home, &accounts, st, &key, agent, chat_id).await?;
                return Ok(true);
            }
            // **A provider of their own, asked for by name** (#687): answered
            // here, so it works while the agent's model does not -- which is
            // when a person is told to say it.
            if let Some(kind) = crate::keycard::provider_asked(&text) {
                let said = match kind {
                    Ok(k) => crate::keycard::asked_by_name(home, &accounts, st, &key, k)
                        .await
                        .unwrap_or_else(|e| Some(format!("I could not open Setup: {e:#}."))),
                    Err(why) => Some(why),
                };
                // `None`: the line that opens Setup is the answer.
                if let Some(said) = said {
                    crate::dc::send_text(agent, chat_id, said).await?;
                }
                return Ok(true);
            }
            // **Gmail & Calendar, asked for by name** (#806), as a provider is.
            if let Some(c) = crate::keycard::connection_asked(&text) {
                if let Some(said) =
                    crate::keycard::connection_asked_by_name(home, &accounts, st, &key, c).await
                {
                    crate::dc::send_text(agent, chat_id, said).await?;
                }
                return Ok(true);
            }
            // **A bare `1`, `2` or `3` while a request of this agent's is open**
            // (#840 PR 3, LLD §6): requests are answered in the Tasks app, so it
            // is no answer -- but it was plainly meant as one, so the line that
            // opens each open request is posted again, once per request, and no
            // turn runs. Otherwise, or a second time, it is conversation.
            // Never silence (its final review): a store that will not read
            // leaves the `1` to the agent.
            if answer_of(&text).is_some()
                && crate::approvals::remind_once(
                    vilago_home::here::Here::new(home, &accounts, st),
                    &key,
                )
                .await
                .unwrap_or_else(|e| {
                    eprintln!("vilago: could not bring {key}'s requests back: {e:#}");
                    false
                })
            {
                return Ok(true);
            }
        }
        // **A schedules export, sent by the agent's own person** (#874): its jobs
        // are imported into this chat, with no turn -- n-way's way in, and the
        // file n-way and dc-claude-channel export. In a group or a one-to-one;
        // the claim (`first`) makes one agent's copy the one that imports.
        if first
            && st.registry.is_owner_by_key(sender_key.as_deref(), &key)
            && msg
                .get_filename()
                .is_some_and(|n| crate::import_schedules::is_a_schedules_file(&n))
        {
            // **Not into a silent room** (#971; deploy, reviewing #1122): nothing
            // can be said there, so the import would be done again at every retry
            // of the refused reply, and its jobs couldn't run there.
            match crate::floor::may_speak(agent, chat_id).await {
                Ok(()) => {
                    let said =
                        crate::import_schedules::import(home, agent, &msg, &conv, &inst.human)
                            .await;
                    crate::dc::send_text(agent, chat_id, said).await?;
                    return Ok(true);
                }
                Err(e) => eprintln!("vilago: no schedules imported into {}: {e:#}", conv.0),
            }
        }
        // The one identifier that means the same thing on every account, and so the
        // only key a reaction owed by an agent that has no copy can be filed under.
        let rfc724 = msg.rfc724_mid().to_string();
        let observer_key = inst.key();
        // **The circle-back.** This account's copy has just arrived, which is the
        // only moment a mark it owes on this message can be placed. No polling and
        // no waiting: the arrival IS the trigger.
        place_owed(agent, &inst.agent, &rfc724, msg_id, home, &timeline).await;

        // **A CARD THAT HAS JUST ARRIVED HAS NO FACTS, AND WILL NEVER ASK FOR ANY.**
        //
        // MEASURED here, four times in one run: dc-core logs
        //
        //   receive_imf.rs:846: Received webxdc update, but cannot assign it to message.
        //
        // and throws the update away. There is no queue and no retry -- the branch
        // is an `else` with a warning in it. The card is 83 KB and the facts update
        // that follows it 4.7 KB, so whenever the server hands a recipient the
        // small one first, that recipient's card is filled by nothing. It renders
        // its initial "waiting for the harness..." and stops, because the app only
        // listens; it never asks. Ours was ported from n-way's and neither does.
        //
        // So the harness has to notice instead. This is the arrival n-way calls
        // adoption (`AdoptApp` -> `adoptApp`, harness.go:12395), and the rule it
        // states there is the one that matters: **no dedupe claim, deliberately.**
        // The usual rule is that N accounts observing one message act once. Here
        // every account SHOULD act, because a dropped update is per-account and no
        // other account can repair it.
        //
        // A push repairs every copy at once, not just this account's: a status
        // update goes to the whole chat. That is what reaches a PERSON's Delta
        // Chat, which never tells us anything and whose card would otherwise wait
        // for the next task to move -- or forever, on a board nobody is using yet.
        if msg.get_viewtype() == Viewtype::Webxdc
        // A card must already be recorded for this room. Without this, a
        // webxdc somebody ELSE sent would send refresh_board looking for a
        // card, find none, and ship one -- an app posted into the room as a
        // side effect of an app being posted into the room.
        && cards(home)
            .load()
            .by_conv
            .contains_key(&crate::board::card_conv(&st.registry, &conv).slug())
        // The manifest name, read back off the archive, which is how n-way
        // tells its own card from any other app (`IsBoardName`). The viewtype
        // alone says "an app", not "the board".
        && msg
            .get_webxdc_info(agent)
            .await
            .is_ok_and(|i| vilago_board::is_board_name(&i.name))
        {
            // The facts again even when they have not changed: this copy missed
            // the ones posted before it arrived (#681).
            match crate::board::resend_board(home, &accounts, st, &conv).await {
                Ok(true) => println!("vilago: {observer_key}'s card arrived; re-sent the facts"),
                Ok(false) => {
                    println!(
                        "vilago: {observer_key}'s card arrived in a room no agent here reaches"
                    )
                }
                Err(e) => eprintln!("vilago: could not re-send the board facts: {e:#}"),
            }
        }

        // Mark seen, which is what sends the read receipt a person reads as the
        // second tick. Only the claiming instance does it: every agent in a group
        // receives its own copy, and N receipts for one message would be N pieces
        // of noise for one fact. This is ADR 0002's FREE rung — it tells the person
        // their message landed at no attention cost at all, and its absence is why
        // the harness has looked unresponsive even while answering.

        // A BOARD INFO LINE IS NOT A PROMPT, and nothing here has to exclude it:
        // dc-core creates those locally when a status update carrying `info`
        // arrives, and `emit_incoming_msg` has one call site which that path does
        // not reach. VERIFIED empirically as well as by reading -- 59 turns against
        // 8 task transitions today, with no correlation. Written down because it is
        // a dc-core behaviour we depend on and would otherwise rediscover as a ring
        // round per task movement.
        //
        // **AN AGENT'S ANSWER THAT @-NAMES ANOTHER AGENT STARTS A ROUND** (#775;
        // Yuki, 2026-10-03), and no other message from an agent does.
        //
        // Every agent in the room is offered a person's message in ONE walk, in
        // process, and each reads the answers before its own turn -- so an answer
        // has already reached every agent after it in that round. Letting every
        // answer start a round would offer it again to agents that read it, and
        // to every agent that passed, at a triage call each. An `@` is the one
        // thing the walk does not deliver: a request to an agent that passed
        // before it was written, or that a routed round never asked.
        //
        // The message is still RECORDED as an agent's rather than a person's:
        // `from_a_person` stays false, so it does not clear the beat, does not
        // reopen the room, and every turn it drives counts against the unattended
        // bound -- which is what stops two agents that keep naming each other.
        // One of this install's agents, by the key its account signs with (#655,
        // D7): another key carrying an agent's address is not that agent.
        if let Some(peer) = st.registry.instance_by_key(sender_key.as_deref()) {
            if first {
                timeline.append(
                    Actor::Agent {
                        instance: peer.key(),
                    },
                    None,
                    EventKind::Decision {
                        what: format!("{key} heard {}", peer.key()),
                        reason: "an agent's answer offers the floor to the agents it @-names, \
                             and nothing else an agent sends does"
                            .into(),
                    },
                )?;
            }
        }

        // **An attachment that arrived as a stub is fetched before the turn sees
        // it.** Without this the readiness recorded below is `AwaitingDownload`
        // for ever: dc-core hands back a placeholder, nothing here ever asked for
        // the rest, and an agent is told about a file whose bytes never come.
        let msg = fetch_if_stubbed(agent, msg).await;
        // **Checked again once the file is here** (j2's review of #2122, 2): a
        // file over dc-core's split comes after its words, so a key in it was
        // out of reach above. Before `copy_once`, which would put it in the
        // room's folder for the turn.
        if let Some(pasted) = secret_key_in(agent, &msg, &text) {
            let deleted = delete_a_secret_key(agent, msg_id, &key).await;
            if first || resume.is_some() {
                tell_of_a_secret_key(&timeline, agent, chat_id, &key, &pasted, deleted, watching)
                    .await?;
            }
            return Ok(true);
        }
        // **The copy for the agent, before the parts are built** (#832). The claim
        // is already held (`first`), so a group message that every account
        // receives is copied once, by the one instance that writes the timeline --
        // and the `Said` below carries its result, which is what every reader
        // folds. `NotTried` otherwise: stubs, stickers, the board card, kinds
        // with no file, and every account but the claiming one.
        //
        // **With the room lane held**, like `fetch_if_stubbed`'s network wait
        // just above. The LLD §4 measures the hold on home; the alternative is
        // moving the copy to the per-message task, which would have to re-run
        // ADR 0001 §5's admission check and the info-message skip to keep from
        // copying files the harness then refuses.
        // **Boxed** (#882's red main): its state on the heap, not inlined into
        // this function's, which is the deepest frame of every walk.
        let copied = if first && crate::attachments::copyable(agent, &msg).await {
            Box::pin(crate::attachments::copy_once(
                home,
                &conv,
                &claim_key,
                agent,
                &msg,
                crate::attachments::Limits::load(home),
            ))
            .await
        } else {
            vilago_core::attach::Copied::NotTried
        };
        // Before the parts are built, because the transcript IS the message as far
        // as a turn is concerned.
        // **Only the claiming account, and this is not an optimisation.** Every
        // agent's account receives its own copy of every group message -- which is
        // what the dedupe claim above exists for -- so without this a note in a
        // room of four would be transcribed four times and echoed four times. The
        // whisper runs are the smaller half of that: the room would see the same
        // transcript from four different senders.
        //
        // Safe because only the claiming instance writes the timeline entry, so
        // the others' parts are never recorded; they fold the same log afterwards.
        // **Resolved before the queue, not here.** Whisper must not run with the
        // room lane held -- see `words_of`. Only the claiming copy uses it: the
        // others neither record the parts nor echo, so a room of four sees one
        // transcript rather than four.
        // **And the turn a voice note's file was waited for** (B21 on #1538):
        // its message was recorded from the words-less pre-message, so its
        // words are heard only now, and recorded below as they arrive.
        let heard_late = !first && resume == Some(crate::latefiles::Resume::Arrived);
        let spoken = if first || heard_late {
            // **Named where the name is knowable.** The echo goes into the chat
            // from an agent's ACCOUNT, so without the speaker in the text the room
            // sees an agent apparently saying what somebody else spoke. Named by
            // the key that signed it (#655); a key nobody here has is shown by its
            // address, raw -- the same rule `speaker_name` follows, and for the
            // same reason.
            let who = st
                .registry
                .human_by_key(sender_key.as_deref())
                .map(|h| h.display.clone())
                .unwrap_or_else(|| sender.clone());
            spoken.map(|words| vilago_voice::as_spoken_by(&who, &words))
        } else {
            None
        };
        // **Said back to the room, because the sender cannot see it otherwise.**
        // The transcript becomes the message every agent answers, and the person
        // who spoke has only their own audio in front of them -- so a mishearing
        // shows up as an agent answering something they did not say, with no way
        // to tell whether the harness or the agent got it wrong. MEASURED
        // 2026-09-18: 21.1s transcribed correctly and the owner said "I didn't get
        // to see what the transcription was", because it existed only in the log
        // and only the first 60 characters of it.
        if let Some(said) = spoken.as_ref().filter(|_| !watching) {
            // Best-effort: failing to echo must not cost the turn the transcript
            // was for. Sent from the account that received it, and it is not an
            // answer recorded in `answers`, so it cannot start a walk of its own
            // even when the words spoken @-name an agent.
            if let Err(e) = crate::dc::send_text(agent, chat_id, said.clone()).await {
                eprintln!("vilago: could not echo a transcript: {e:#}");
            }
        }

        let kind: Option<EventKind> = {
            let chat_key = ChatKey::new(vilago_core::AccountId(agent.get_id()), chat_id.to_u32());
            // Parts, not a text field. A message carrying no words is still a
            // message (ADR 0004), so the empty-text guard that discarded n-way's
            // captionless voice notes has nowhere here to live.
            let mut parts = Vec::new();
            if !text.trim().is_empty() {
                parts.push(Part::Text {
                    text: text.clone(),
                    // **Never let a short message look whole** (#9). dc-core cuts
                    // inbound text at 38 lines, appends `[...]` and records that
                    // it modified the MIME; nothing here read either signal, so
                    // the first 38 lines of a briefing reached a turn marked
                    // `Ready` and indistinguishable from a briefing that fits.
                    //
                    // **After the dedupe claim**, which is at `claim_key` above
                    // and hashes `msg.get_text()`. That ordering is load-bearing:
                    // changing the text a message is identified by would make one
                    // message hash two ways and break exactly-once across a
                    // restart. Nothing here touches `text` before the claim -- the
                    // readiness is a second fact about the same bytes.
                    readiness: if vilago_core::event::cut_by_the_transport(&text, msg.has_html()) {
                        Readiness::cut_by_the_transport()
                    } else {
                        Readiness::Ready
                    },
                });
            }
            if let Some(kind) = media_kind(&msg) {
                parts.push(Part::Media {
                    kind,
                    name: msg.get_filename(),
                    bytes: None,
                    // #832: where the harness copied it for the agent, or why it
                    // didn't. Set by `attachments::copy_once` above, on the
                    // claiming instance only.
                    copied,
                    // Read AFTER the fetch above, not before: the whole point is
                    // that the readiness recorded here is the one that is true.
                    //
                    // **And after the transcription, for the same reason.** A voice
                    // part starts `AwaitingTranscription`, `Event::can_act` requires
                    // EVERY part to be actionable, and `AwaitingTranscription` is
                    // not -- so a note whose words were already in hand still held
                    // its own turn. MEASURED 2026-09-18: 21.1s transcribed
                    // correctly in 1.8s, and the harness recorded "no turn yet".
                    // The transcription it was waiting for had happened; nothing
                    // had told the part.
                    readiness: match (&spoken, media_readiness(&msg, kind)) {
                        (Some(_), Readiness::AwaitingTranscription) => Readiness::Ready,
                        // **Not heard yet, rather than not heard** (B21 on
                        // #1538): its file landed after `words_of` stopped
                        // waiting for it, so nothing tried to hear it. It
                        // waits for its words as a late file is waited for.
                        (None, Readiness::AwaitingTranscription)
                            if first && crate::media::still_to_be_heard(&rfc724) =>
                        {
                            Readiness::AwaitingTranscription
                        }
                        // **No transcript is not "later"** (#883): `words_of` ran
                        // before the walk and nothing transcribes it again, so a
                        // note it could not transcribe -- no model, a failed
                        // decode -- held its turn for ever. Said instead.
                        (None, Readiness::AwaitingTranscription) => Readiness::Degraded {
                            reason: "the voice note could not be transcribed, so its words are \
                                 not here; ask what it said, or listen to it if you have it"
                                .into(),
                        },
                        (_, r) => r,
                    },
                });
            } else if let Some((kind, name, bytes)) = crate::media::coming_file(agent, &msg).await {
                // **A file still on its way** (#832): the pre-message dc-core
                // sends ahead of a large file has no file of its own, so without
                // this part nothing waits for the file and nothing notices it
                // land. MEASURED on base, 2026-10-09: Yuki's 8.9 MB PDF to j1 was
                // recorded as words alone.
                parts.push(Part::Media {
                    kind,
                    name: Some(name),
                    bytes,
                    copied: vilago_core::attach::Copied::NotTried,
                    readiness: Readiness::AwaitingDownload,
                });
            }
            // **The transcript goes in FRONT**, marked as a transcript. See
            // `vilago_voice::SPOKEN`: everything downstream reads this as though it
            // were typed, and it came through a model that mishears names.
            if let Some(said) = &spoken {
                parts.insert(0, Part::text(said.clone()));
            }

            Some(EventKind::Said {
                parts,
                msg: Some(MsgRef {
                    rfc724: msg.rfc724_mid().to_string(),
                    seen_at: chat_key,
                    local_id: msg_id.to_u32(),
                }),
                via: None,
            })
        };

        // **WHO SAID IT, and an agent is not a person.** Everything written here
        // used to be `Actor::Person`, which was true while an agent's message was
        // discarded before this point. It is not discarded any more -- an agent's
        // reply offers the floor to the next agent -- so a joke scout told was
        // going into the record as something a PERSON said, at j2's address.
        // The conversation file is the spine; anything reading it for who spoke
        // would have believed it.
        let actor = match st.registry.instance_by_key(sender_key.as_deref()) {
            Some(peer) => Actor::Agent {
                instance: peer.key(),
            },
            // **With the key it was signed with** (#655), which is what names
            // the line and matches it to its sender later.
            None => Actor::Person {
                address: sender.clone(),
                key: sender_key.clone(),
            },
        };
        let Some(kind) = kind else { return Ok(false) };

        // Every instance decides from the SAME event; only the claiming one writes
        // it. seq 0 marks this copy as a view rather than the record — real
        // sequence numbers start at 1 and are the timeline's to assign.
        let ev = vilago_core::Event {
            seq: 0,
            at: 0,
            conv: conv.clone(),
            actor: actor.clone(),
            cause: None,
            kind: kind.clone(),
        };
        if first {
            timeline.append(actor, None, kind)?;
            recorded = true;
            // **Noted for a watch** (#1987): only the copy that claimed it can
            // look up what it quotes.
            if !conv.is_direct() {
                crate::observing::note_reply(home, st, agent, &msg, &conv, &rfc724).await;
            }
            // A message handed back earlier and recorded now leaves `redo.json`
            // (#697).
            crate::work::recorded(home, &claim_key);
            // **AFTER the record, not before.** The claim is durable now, so the
            // window between claiming a message and writing it down is a window in
            // which a crash loses it for good -- no other copy will claim it again.
            // Sending the receipt first put a network round trip inside that
            // window for no reason; recording then acknowledging is also the
            // honest order. What remains inside it is `place_owed`'s one small
            // write, which cannot move: a media-only message records no event and
            // still owes its marks.
            // **Not for somebody unknown in a group** (#971; deploy, reviewing
            // #1122): a read receipt tells them the agents read it, and the
            // agents say nothing there.
            let unknown_here =
                !conv.is_direct() && !st.registry.known_in(sender_key.as_deref(), conv.group());
            // **Nor from an agent that only watches here** (#1987): a receipt
            // tells the sender it was read.
            if !unknown_here && !watching {
                if let Err(e) = crate::dc::mark_seen(agent, vec![msg_id]).await {
                    eprintln!("vilago: could not mark {msg_id} seen: {e:#}");
                }
            }
        }

        // **A voice note's words heard once its file landed** (B21 on #1538),
        // recorded beside the message for every reader to fold in front of
        // it, as a transcript in hand on receipt is. Before the turn, which
        // reads them there.
        if heard_late {
            if let Some(words) = &spoken {
                timeline.append(
                    Actor::Core,
                    None,
                    EventKind::Arrived {
                        rfc724: rfc724.clone(),
                        copied: vilago_core::attach::Copied::NotTried,
                        words: Some(words.clone()),
                    },
                )?;
            }
        }

        // ADR 0004's rule, asked of the thing the ADR is about. This replaced
        // `if text.trim().is_empty() { return }` — the exact guard the ADR exists
        // to forbid, which had been written twenty-four lines below a comment
        // saying it "has nowhere here to live". A captionless voice note reached it
        // and was dropped.
        // **Whom an agent's answer @-names** (#775): empty for a person's or an
        // app's message, and for every message from an agent that is not one of
        // its recorded answers -- an echo, a notice, a card, a file.
        let requested = match &ev.actor {
            Actor::Agent { .. } => crate::answers::answers(home).load().named_by(&rfc724),
            _ => Vec::new(),
        };
        // **The turn a held message waited for** (#832): its ⏳ comes down first,
        // and one that waited in vain says so in the record. See `latefiles`.
        if let Some(why) = resume {
            crate::latefiles::resumed(agent, msg_id, &timeline, &conv, why).await;
        }
        if !crate::answers::starts_a_round(&ev, &requested) {
            return Ok(false);
        }
        if !ev.can_act() && resume.is_none() {
            // **A watching agent still holds the message** (#1987): its turn
            // is the other agents', and nobody else holds it. The ⏳ and the
            // line below are sends, which the gate refuses for it.
            // Something has not arrived. Say what, rather than answering about a
            // file nobody has read or falling silent.
            //
            // **A file still coming is waited for** (#832; Yuki, 2026-10-09:
            // "Wait, then answer"): a ⏳ on the message, and the turn runs when the
            // file lands or ten minutes pass. Anything else that has not arrived
            // still gets no turn, which is a stated gap and not a silent one.
            // **Or for a voice note's words** (B21 on #1538), still to be heard.
            let waits_for_words = crate::media::still_to_be_heard(&rfc724)
                && ev.pending().iter().all(|p| {
                    matches!(
                        p.readiness(),
                        Readiness::AwaitingDownload | Readiness::AwaitingTranscription
                    )
                });
            if first && (ev.waits_only_for_files() || waits_for_words) {
                crate::latefiles::hold(
                    home,
                    agent,
                    inst.account,
                    msg_id,
                    &rfc724,
                    &timeline,
                    &conv,
                    vilago_core::now(),
                )
                .await?;
            } else if first {
                timeline.append(
                    Actor::Harness,
                    None,
                    EventKind::Decision {
                        what: format!("no turn yet in {conv}"),
                        reason: format!(
                            "{} part(s) have not arrived: {:?}",
                            ev.pending().len(),
                            ev.pending()
                                .iter()
                                .map(|p| p.readiness())
                                .collect::<Vec<_>>()
                        ),
                    },
                )?;
            }
            return Ok(false);
        }

        // Who should answer? Addressing is explicit; an unaddressed message goes to
        // the PA, which is what a chief of staff is for. Two agents both answering
        // everything is the noise machine this product exists to contradict, so
        // "everyone replies" is not an acceptable default even temporarily.
        // From the parts, so a message whose words arrived by transcription or
        // repair is addressed on what the turn will actually see.
        let said_text = match &ev.kind {
            EventKind::Said { parts, .. } => parts
                .iter()
                .filter_map(|p| p.as_text())
                .collect::<Vec<_>>()
                .join(" "),
            _ => String::new(),
        };
        // An agent's request names whom its WHOLE answer named, recorded when it
        // was sent: a long answer arrives as a file whose text is its lead line.
        let named = if requested.is_empty() {
            addressed(&said_text, &st.registry)
        } else {
            requested.clone()
        };
        // **ONE observation decides, and it drives whoever should answer.**
        //
        // This used to be per-instance: each agent looked at its OWN copy and
        // answered if the message was for it. That makes answering depend on the
        // answerer's copy arriving, which is not something the conversation
        // controls. MEASURED here: a group message reached j2's account and
        // never reached the PA's -- the PA's `crew` chat ended 24 minutes earlier
        // -- so an unaddressed message was written to the timeline, correctly
        // marked "the PA answers", and then nobody answered it. From the room it
        // was indistinguishable from being ignored.
        //
        // The timeline was already established from the FIRST observation in the
        // conversation, whichever account made it. The turn now follows the same
        // rule: the claiming observer decides, and drives the answering instance
        // on ITS account. A late or missing copy no longer costs an answer, and a
        // copy that arrives on three accounts no longer risks three turns.
        // **A resumed turn claims nothing** (#832): the claim was taken, and the
        // message recorded, when it first arrived.
        if !first && resume.is_none() {
            // Only worth a line when this copy WOULD have driven: a copy that is
            // neither first nor driving is the ordinary case, three times per
            // message, and saying so would bury the log.
            if drive {
                println!("vilago: {rfc724} drives nothing here; another copy claimed it first");
            }
            return Ok(false);
        }
        let direct = chat.grpid.is_empty();
        let sender_human = st
            .registry
            .human_by_key(sender_key.as_deref())
            .map(|h| h.id.clone());
        // **A visitor of this group** (#971 §4.4): known here and a person to
        // the ring, and nobody's `HumanId`. Their message is offered to the
        // group's envoys alone.
        let visitor = conv
            .group()
            .and_then(|g| st.registry.visitor_of(sender_key.as_deref(), g))
            .cloned();
        let from_a_person = sender_human.is_some() || visitor.is_some();

        // EVERYTHING ABOVE IS PER MESSAGE -- the timeline entry, the read receipt,
        // the owed marks. Everything below is per BURST, and only the last message
        // of one drives it. Three messages typed in a row are one thing said, and
        // answering each separately is three times the reading for one thought.
        // **An agent's request is never coalesced away.** Every agent shares one
        // group in `drivers`, so a newer answer from ANY agent would drop it, and
        // two agents each naming another are two requests.
        if !drive && requested.is_empty() {
            // This message was observed and written down, and something NEWER in
            // the same burst is about to be answered instead -- which is the
            // coalescing working, not a loss. Said out loud because the two gates
            // above are the only way a message can be seen and never answered, and
            // an hour went into establishing from the outside which of them a round
            // had stopped at.
            println!("vilago: {rfc724} was observed; a newer message in the burst drives");
            return Ok(from_a_person);
        }

        // **A 1:1 has exactly one agent in it, and that agent answers.** Addressing
        // is a group question; a one-to-one has nothing to decide.
        // **Everything a walk needs, and nothing else.** The message path fills
        // the message-shaped fields; the scheduler fills them empty and sets
        // `schedule`. The three places a fired job differs from a message are all
        // inside `walk_the_room` -- see its own note.
        let author = st
            .registry
            .instance_by_key(sender_key.as_deref())
            .map(|i| i.agent.clone());
        let (quoted_agent, partner) = if direct {
            (None, None)
        } else {
            let recent = timeline.tail(100).unwrap_or_default();
            let partner = exchange_partner(&recent, &sender, sender_key.as_deref(), &st.registry);
            let quoted = match msg.quoted_message(agent).await {
                Ok(Some(q)) => crate::dc::Contact::get_by_id(agent, q.get_from_id())
                    .await
                    .ok()
                    .and_then(|c| {
                        let fp = c.fingerprint().map(|f| f.hex());
                        st.registry.instance_by_key(fp.as_deref()).cloned()
                    })
                    .map(|i| i.agent),
                _ => None,
            };
            (quoted, partner)
        };
        // **Who the walk answers, not yet whose request it is** (#673): each
        // agent that takes a turn resolves it for itself.
        let asker = crate::ring::Asker::Signed {
            key: sender_key.clone(),
            address: sender.clone(),
        };
        let walk = Walk {
            agent,
            inst,
            conv: &conv,
            chat_id,
            timeline: &timeline,
            chat: chat.clone(),
            rfc724: Some(rfc724),
            sender: sender.clone(),
            sender_human: sender_human.clone(),
            sender_known: sender_human.is_some() || author.is_some() || visitor.is_some(),
            author,
            quoted: quoted_agent,
            exchange: partner,
            visitor,
            text: said_text.clone(),
            named: named.clone(),
            person_earlier,
            asker,
            schedule: None,
            claim: first.then(|| claim_key.clone()),
        };
        let _ = walk_the_room(home, &accounts, owned.2.clone(), walk).await?;
        Ok::<bool, anyhow::Error>(from_a_person)
    }
    .await;
    if let (Err(e), true, false) = (&out, first, recorded) {
        if crate::work::hand_back(home, &claim_key, inst.account, msg_id.to_u32()) {
            crate::work::say_it_waits(agent, chat_id, msg_id, &timeline, &sender, &inst.agent.0, e)
                .await;
        }
    }
    out
}

/// **What counts as a pasted key** (#341).
/// **Who asked, for a message to `instance`** (#655): its owner when the key
/// that signed the message is theirs. Otherwise somebody else, resolved by
/// that key to a person, one of this install's agents, or nobody, with the
/// address kept for what a refusal shows. Nothing decides from the address:
/// another key can carry anybody's.
pub(crate) fn requester_of(
    registry: &vilago_core::Humans,
    key: Option<&str>,
    sender: &str,
    instance: &InstanceKey,
) -> Requester {
    if registry.is_owner_by_key(key, instance) {
        Requester::Owner
    } else {
        Requester::Other {
            address: sender.to_string(),
            party: registry.party_of(key),
        }
    }
}

/// **A message's requester, by its key** (#655).
#[cfg(test)]
mod who_asked {
    use super::requester_of;
    use vilago_core::{HumanId, InstanceKey, Party};
    use vilago_tools::Requester;

    fn registry() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .key("A0A0A0")
            .agent("j1")
            .key("D1D1D1")
            .person("sam")
            .key("B0B0B0")
            .build()
    }

    #[test]
    fn the_owner_is_their_key_and_everybody_else_is_resolved_by_theirs() {
        let r = registry();
        let j1 = InstanceKey::new("yuki", "j1");
        assert_eq!(
            requester_of(&r, Some("a0a0a0"), "yuki@x", &j1),
            Requester::Owner
        );
        assert_eq!(
            requester_of(&r, Some("B0B0B0"), "sam@x", &j1),
            Requester::Other {
                address: "sam@x".into(),
                party: Some(Party::Human {
                    human: HumanId("sam".into())
                }),
            }
        );
        for key in [Some("C0C0C0"), None] {
            assert_eq!(
                requester_of(&r, key, "yuki@x", &j1),
                Requester::Other {
                    address: "yuki@x".into(),
                    party: None,
                },
                "Yuki's address under {key:?} is nobody"
            );
        }
        let s1 = InstanceKey::new("sam", "s1");
        assert_eq!(
            requester_of(&r, Some("d1d1d1"), "j1@x", &s1),
            Requester::Other {
                address: "j1@x".into(),
                party: Some(Party::Agent { instance: j1 }),
            },
            "one of this install's agents, by its own key (D7)"
        );
        for key in [Some("C0C0C0"), None] {
            assert_eq!(
                requester_of(&r, key, "j1@x", &s1),
                Requester::Other {
                    address: "j1@x".into(),
                    party: None,
                },
                "j1's address under {key:?} is nobody"
            );
        }
    }
}

#[cfg(test)]
mod which_copies_drive {
    use super::*;

    #[test]
    fn every_copy_of_the_newest_message_may_drive() {
        // One sender, so the grouping is out of the way and this is the old
        // rule: within one person's run, only the newest drives.
        let ids = |v: &[&str]| {
            v.iter()
                .map(|s| ("yuki@x".to_string(), s.to_string()))
                .collect::<Vec<_>>()
        };

        // Three copies of one message: all three may drive, and the dedupe
        // claim picks which one actually does.
        assert_eq!(drivers(&ids(&["a", "a", "a"])), vec![true, true, true]);

        // Two messages: only the newest drives, on every copy it has. The
        // older one is observed and coalesced away, which is the feature.
        assert_eq!(
            drivers(&ids(&["a", "b", "a", "b"])),
            vec![false, true, false, true]
        );

        // **THE CASE THAT BROKE IT.** `b`'s first copy landed in an earlier
        // burst and claimed there; this burst holds only its later copies. By
        // position the driver was index 0 -- a copy that cannot claim, so it
        // returned at the `!first` gate and nothing planned at all. By message,
        // both copies may drive and whichever claims does.
        assert_eq!(drivers(&ids(&["b", "b"])), vec![true, true]);

        assert!(drivers(&[]).is_empty(), "an empty burst drives nothing");
    }

    #[test]
    fn two_people_speaking_at_once_are_not_one_thing_said() {
        let g = |v: &[(&str, &str)]| {
            v.iter()
                .map(|(w, i)| (w.to_string(), i.to_string()))
                .collect::<Vec<_>>()
        };

        // **THE BUG.** Two people type at the same time and land in one burst.
        // With a single newest message driving the whole thing, ann's question
        // was observed, written to the timeline, and never answered -- and
        // nothing logged a drop, because from the inside it is the coalescing
        // working as designed.
        assert_eq!(
            drivers(&g(&[("ann@x", "a1"), ("bob@x", "b1")])),
            vec![true, true],
            "each person's newest drives; neither is folded into the other"
        );

        // Coalescing still applies WITHIN one person's run -- three messages
        // typed in a row really are one thing said.
        assert_eq!(
            drivers(&g(&[("ann@x", "a1"), ("ann@x", "a2"), ("bob@x", "b1")])),
            vec![false, true, true],
            "ann's older message yields to her newer one, bob's does not"
        );

        // Copies of one message all qualify, per sender, so whichever copy
        // claims the dedupe also drives -- the property the previous fix added.
        assert_eq!(
            drivers(&g(&[("ann@x", "a1"), ("ann@x", "a1"), ("bob@x", "b1")])),
            vec![true, true, true]
        );

        // Agents share one group: their copies land after an in-process walk
        // has already given everyone a turn, and a second one driving re-plans
        // a finished round -- which MARKS the agents it passed over, so the
        // redundancy would be paid in encrypted sends.
        let agents = "\u{0}agents";
        assert_eq!(
            drivers(&g(&[(agents, "x1"), (agents, "y1"), ("ann@x", "a1")])),
            vec![false, true, true],
            "one agent message drives, and ann is never folded in with them"
        );
    }

    /// **What takes no turn gives way to the sender's message that does**
    /// (#1534, B12): Yuki's question, then a rename -- or a bare `1` -- in one
    /// burst. The question drives, on every copy; the rename is written down.
    /// A sender whose messages all take no turn keeps their newest, and
    /// another sender's are untouched.
    #[test]
    fn a_message_that_takes_no_turn_gives_way_to_the_one_that_does() {
        let g = |v: &[(&str, &str, bool)]| {
            v.iter()
                .map(|(w, i, c)| (w.to_string(), i.to_string(), *c))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            drivers_among(&g(&[("yuki@x", "q", true), ("yuki@x", "rename", false)])),
            vec![true, false],
            "the question drives"
        );
        assert_eq!(
            drivers_among(&g(&[
                ("yuki@x", "q", true),
                ("yuki@x", "q", true),
                ("yuki@x", "1", false),
                ("mia@x", "m", true),
            ])),
            vec![true, true, false, true],
            "every copy of it, and Mia's as before"
        );
        assert_eq!(
            drivers_among(&g(&[("yuki@x", "link", false)])),
            vec![true],
            "alone, it drives, and on_message decides"
        );
        assert_eq!(
            drivers_among(&g(&[("yuki@x", "1", false), ("yuki@x", "2", false)])),
            vec![false, true],
            "none that may: the newest, as before"
        );
        assert_eq!(
            drivers_among(&g(&[("yuki@x", "a", true), ("yuki@x", "b", true)])),
            drivers(&[("yuki@x".into(), "a".into()), ("yuki@x".into(), "b".into())]),
            "all of them may: drivers' rule"
        );
    }

    /// **The group a burst item coalesces within, by its sender's key**
    /// (#655, D7): this install's agents, by their own keys, share one;
    /// another key carrying an agent's address is a sender of its own, and
    /// two keys carrying Yuki's address are two senders -- so the other key's
    /// newer message cannot fold Yuki's into it and leave his unanswered.
    #[test]
    fn a_burst_item_coalesces_by_its_senders_key() {
        let mut reg = vilago_core::Humans::default();
        let yuki = reg.add_human("yuki", "Yuki", "yuki@x");
        reg.note_key(&yuki, "A0A0A0", "yuki@x");
        reg.add_instance(&yuki, "j1", 1, "j1@x");
        reg.add_instance(&yuki, "j2", 2, "j2@x");
        reg.set_instance_key(&vilago_core::InstanceKey::new("yuki", "j1"), "D1D1D1");
        reg.set_instance_key(&vilago_core::InstanceKey::new("yuki", "j2"), "D2D2D2");
        let g = |addr: &str, key: Option<&str>| super::coalesces_with(addr, key, &reg);
        assert_eq!(
            g("j1@x", Some("D1D1D1")),
            g("j2@x", Some("D2D2D2")),
            "our agents share one"
        );
        for key in [Some("C0C0C0"), None] {
            assert_ne!(
                g("j1@x", key),
                g("j1@x", Some("D1D1D1")),
                "j1's address under {key:?} is not one of our agents"
            );
        }
        assert_ne!(
            g("yuki@x", Some("C0C0C0")),
            g("yuki@x", Some("A0A0A0")),
            "two keys under Yuki's address are two senders"
        );
    }
}

/// **What `on_message` may answer with no turn is never judged** (deploy's
/// review of #1317, B1): each kind it checks, by its words.
#[cfg(test)]
mod what_takes_no_turn {
    use super::answered_without_an_agent;
    use super::may_take_no_turn;

    /// **Every branch of `on_message` that answers by the words alone, with
    /// no turn, is in [`may_take_no_turn`]** (#1696, code review F3): a row
    /// per branch, in `on_message`'s order, with the check it makes and
    /// words that take it. B12 (#1534) survived because the checks, their
    /// mirror and a burst's drivers sat in three files; they're in this one
    /// now, and this holds them together. **As many rows as branches**,
    /// counted in `on_message`'s source: a branch added there and not here
    /// fails this, and so does a row whose check it no longer makes.
    #[test]
    fn every_no_turn_branch_of_on_message_is_in_may_take_no_turn() {
        // A renewal's code: any single token of 16 to 2,048 characters.
        const CODE: &str = "0123456789abcdefghij#state";
        // What takes a branch: its words, and a file's name.
        type Takes = &'static [(&'static str, Option<&'static str>)];
        let branches: &[(&str, Takes)] = &[
            (
                "if let Some(pasted) = chat_key {",
                &[
                    ("-----BEGIN PGP PRIVATE KEY BLOCK-----\n\nxVgE", None),
                    ("", Some("private-key-default-1.asc")),
                    ("", Some("delta-chat-backup-2026-12-01-00-yuki.tar")),
                ],
            ),
            (
                "pasted_key(&text)",
                &[(
                    "here it is: `sk-or-v1-0123456789abcdef0123456789abcdef`.",
                    None,
                )],
            ),
            (
                "crate::agentcard::is_the_ask(&text)",
                &[(crate::agentcard::ASK, None)],
            ),
            (
                "crate::agentcard::is_new_agent(&text)",
                &[(crate::agentcard::NEW_AGENT, None)],
            ),
            (
                "renewal_reply(home, st, &key, &text)",
                &[(crate::reauth::ASK, None), (CODE, None)],
            ),
            (
                "crate::claudelogin::is_the_ask(&text)",
                &[(crate::claudelogin::ASK, None)],
            ),
            (
                "crate::codexlogin::is_the_ask(&text)",
                &[(crate::codexlogin::ASK, None)],
            ),
            (
                "crate::keycard::provider_asked(&text)",
                &[(crate::keycard::ADD_ASK, None)],
            ),
            (
                "crate::keycard::connection_asked(&text)",
                &[("set up gmail", None)],
            ),
            (
                "answer_of(&text)",
                &[("1", None), ("2", None), ("3.", None)],
            ),
            (
                "crate::import_schedules::is_a_schedules_file(&n)",
                &[("here they are", Some("jobs.schedules.yaml"))],
            ),
        ];
        let src = include_str!("inbound.rs");
        let body = &src[src
            .find("pub(crate) async fn on_message(o: Observed)")
            .expect("on_message moved; this test is now blind")..];
        let start = body
            .find("What follows is mirrored, by its words, in `may_take_no_turn`")
            .expect("on_message's mirrored stretch has lost its opening; this test is now blind");
        let end = start
            + body[start..]
                .find("The one identifier that means the same thing on every account")
                .expect("on_message's mirrored stretch has lost its end; this test is now blind");
        let stretch = &body[start..end];
        assert_eq!(
            stretch.matches("return Ok(true);").count(),
            branches.len(),
            "on_message answers by the words with no turn in a branch this table hasn't got, or \
             this table has one it no longer makes: a row per branch, and the check in \
             may_take_no_turn too"
        );
        for (check, takes) in branches {
            assert!(
                stretch.contains(check),
                "on_message no longer makes {check}"
            );
            for (text, file) in *takes {
                assert!(
                    may_take_no_turn(text, *file),
                    "{check} answers {text:?} ({file:?}) with no turn, and may_take_no_turn \
                     doesn't know it"
                );
                // A burst's drivers pass over it (`drivers_among`), but for a
                // renewal's code, whose shape is a link's too.
                assert_eq!(
                    answered_without_an_agent(text, *file),
                    *text != CODE,
                    "{check}: {text:?}"
                );
            }
        }
    }

    #[test]
    fn every_kind_on_message_answers_itself_takes_no_turn() {
        for text in [
            // In a sentence, so only the key's shape tells it.
            "here it is: `sk-or-v1-0123456789abcdef0123456789abcdef`.",
            crate::agentcard::ASK,
            "2",
            "renew login",
        ] {
            assert!(may_take_no_turn(text, None), "{text}");
        }
        assert!(may_take_no_turn(
            "here they are",
            Some("jobs.schedules.yaml")
        ));
        assert!(!may_take_no_turn("no, Friday instead", None));
        assert!(!may_take_no_turn(
            "book the room for Thursday",
            Some("notes.txt")
        ));
    }
}

#[cfg(test)]
mod pasted_keys {
    use super::bluesky_pasted;
    use super::pasted_key;
    use super::Pasted;
    use crate::connections::Service;

    #[test]
    fn keys_are_told_by_their_prefix_and_shape() {
        for (text, who) in [
            (
                "sk-or-v1-0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                "OpenRouter",
            ),
            (
                "here it is: `sk-or-v1-0123456789abcdef0123456789abcdef`.",
                "OpenRouter",
            ),
            (
                "sk-ant-api03-AbCdEf0123456789AbCdEf0123456789-xyz",
                "Anthropic",
            ),
            ("sk-proj-AbCdEf0123456789AbCdEf0123456789", "OpenAI"),
            ("gsk_AbCdEf0123456789AbCdEf0123456789xyz", "Groq"),
            ("AIzaSyA0123456789abcdefghijklmnopqrstu", "Google"),
            (
                "key:\nsk-AbCdEf0123456789AbCdEf0123456789AbCdEf01",
                "OpenAI",
            ),
        ] {
            assert_eq!(pasted_key(text), Some(Pasted::Provider(who)), "{text}");
        }
    }

    /// **A Bluesky app password is a key too** (#892): four groups of four,
    /// with a digit; a hyphenated phrase, a UUID and four words are not.
    #[test]
    fn a_bluesky_app_password_is_a_key() {
        for text in ["here: abcd-12ef-gh34-ij56", "ABCD-12EF-GH34-IJ56."] {
            assert_eq!(
                pasted_key(text),
                Some(Pasted::AppPassword(Service::Bluesky)),
                "{text}"
            );
        }
        for text in [
            "well-done-with-that",
            "abcd-efgh-ijkl-mnop",
            "550e8400-e29b-41d4-a716-446655440000",
            "abc1-def2-ghi3",
        ] {
            assert_eq!(pasted_key(text), None, "{text}");
        }
    }

    /// **The keys Setup's Connect list invites are keys too** (S13 on
    /// #1537): GitHub's, GitLab's, Linear's, Slack's and Notion's tokens, and
    /// every prefix the catalog says its keys start with -- and a Google app
    /// password for mail, as Google shows it. Each is answered with where to
    /// hand it over instead.
    #[test]
    fn ponto_and_mail_credentials_are_keys() {
        for (text, who) in [
            ("ghp_AbCdEf0123456789AbCdEf0123456789AbCd", "GitHub"),
            (
                "github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUV012345",
                "GitHub",
            ),
            ("my token: glpat-AbCd1234EfGh5678IjKl", "GitLab"),
            ("lin_api_AbCdEf0123456789AbCdEf0123456789AbCdEf01", "Linear"),
            (
                "xoxb-123456789012-1234567890123-AbCdEfGhIjKlMnOpQrStUvWx",
                "Slack",
            ),
            (
                "xoxp-123456789012-1234567890123-AbCdEfGhIjKlMnOpQrStUvWx",
                "Slack",
            ),
            (
                "here: `ntn_123456789012AbCdEfGhIjKlMnOpQrStUvWxYz0123456789`.",
                "Notion",
            ),
        ] {
            assert_eq!(
                pasted_key(text),
                Some(Pasted::Connection(who.into())),
                "{text}"
            );
        }
        let mut starts = 0;
        for e in vilago_core::ponto::catalog::entries() {
            for p in &e.key_starts {
                let text = format!("{p}AbCdEf0123456789AbCdEf0123456789");
                assert_eq!(
                    pasted_key(&text),
                    Some(Pasted::Connection(e.description.name.clone())),
                    "{text}"
                );
                starts += 1;
            }
        }
        assert!(starts > 0, "the catalog has no key_starts to test");

        for text in [
            "qhzn wbtx mfkp ravd",
            "my app password: qhzn wbtx mfkp ravd",
            "here it is\n`qhzn wbtx mfkp ravd`",
        ] {
            assert_eq!(
                pasted_key(text),
                Some(Pasted::AppPassword(Service::Google)),
                "{text}"
            );
        }
        let told = Pasted::AppPassword(Service::Google).told();
        assert!(
            told.starts_with("That looked like a Google app password")
                && told.contains("myaccount.google.com/apppasswords")
                && told.contains("set up gmail"),
            "{told}"
        );
        let told = Pasted::Connection("GitHub".into()).told();
        assert!(
            told.starts_with("That looked like a key for GitHub, so I deleted it")
                && told.contains("connect GitHub from Setup"),
            "{told}"
        );
    }

    /// **What looks like them in prose is not** (S13 on #1537): a prefix
    /// named, a short or digitless token after one, and lines of four
    /// four-letter words, which a Google app password's shape also fits.
    #[test]
    fn prose_like_ponto_and_mail_credentials_is_not_a_key() {
        for text in [
            "is ghp_ GitHub's prefix?",
            "my token starts glpat- and I won't paste it",
            "ghp_1234",
            "xoxb-token-for-the-team-workspace-bot",
            "sure that will work",
            "have some time this",
            "Okay that will work",
            "with this from your\nbest",
            "QHZN WBTX MFKP RAVD",
            "qhzn wbtx mfkp",
            "qhzn wbtx mfkp ravd more",
            // Chat's own acronyms and sounds (j2's review of #1564).
            "send http logs back",
            "lgtm then push this",
            "fix html page here",
            "copy pdfs onto nvme",
            "hmmm that went well",
            "tldr sftp beat smtp",
        ] {
            assert_eq!(pasted_key(text), None, "{text}");
        }
    }

    /// **A pasted Bluesky app password is answered with what to do for it**
    /// (#892): revoked in Bluesky, and set up with `set up bluesky`.
    #[test]
    fn a_pasted_bluesky_app_password_is_answered_with_what_to_do() {
        let b = bluesky_pasted();
        assert!(
            b.starts_with("That looked like a Bluesky app password"),
            "{b}"
        );
        assert!(
            b.contains("Settings → App passwords") && b.contains("set up bluesky"),
            "{b}"
        );
    }

    #[test]
    fn prose_is_not_a_key() {
        for text in [
            "use sk-learn for that",
            "my key starts with sk-or- but I won't paste it",
            "sk-or-this-is-a-long-hyphenated-phrase-with-no-digits",
            "the sk- prefix is OpenAI's",
            "sk-12345",
            "",
        ] {
            assert_eq!(pasted_key(text), None, "{text}");
        }
    }

    /// **A Delta Chat secret key, its export or a backup, by its words or
    /// its name** (#2112 PR D): the armor anywhere in a message, Delta
    /// Chat's names for an export and a backup in any case; never a public
    /// key, its export, or words about keys.
    #[test]
    fn a_delta_chat_secret_key_is_found_by_its_armor_or_its_name() {
        use super::pasted_chat_key;
        let key = Some(Pasted::ChatKey { backup: false });
        for (text, file) in [
            (
                "mine:\n-----BEGIN PGP PRIVATE KEY BLOCK-----\n\nxVgEZ...",
                None,
            ),
            ("-----BEGIN PGP SECRET KEY BLOCK-----\n\nlQOY", None),
            ("", Some("private-key-default-1.asc")),
            ("", Some("Private-Key-default-12.ASC")),
        ] {
            assert_eq!(pasted_chat_key(text, file), key, "{text:?} {file:?}");
        }
        assert_eq!(
            pasted_chat_key(
                "",
                Some("delta-chat-backup-2026-12-01-00-yuki@example.org.tar")
            ),
            Some(Pasted::ChatKey { backup: true })
        );
        for (text, file) in [
            ("-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nxjME", None),
            ("", Some("public-key-default-1.asc")),
            ("where's my private key? the export says private-key", None),
            ("", Some("private-key-notes.txt")),
        ] {
            assert_eq!(pasted_chat_key(text, file), None, "{text:?} {file:?}");
        }
    }

    /// **A file is a secret key by a whole packet header, never by one byte**
    /// (j2's review of #2122, 1): a real Delta Chat key's packet, in the new
    /// format and the old, as a subkey, and a v6 header, is one; text starting
    /// with Ś, Š, Ł, Ż, Ž or Œ in UTF-8, or with ”, •, – or — in cp1252, a
    /// public key, and 2,000 heads of noise are none.
    #[test]
    fn a_file_is_a_secret_key_by_a_whole_packet_header() {
        use super::starts_as_a_secret_key;
        use pgp::ser::Serialize as _;
        let key =
            deltachat::internals_for_benches::create_dummy_keypair("yuki@example.org").unwrap();
        let new_format = key.to_bytes().unwrap();
        assert_eq!(new_format[0], 0xC5, "rPGP writes the new format");
        let (len, at) = match usize::from(new_format[1]) {
            l if l < 192 => (l, 2),
            l => (((l - 192) << 8) + usize::from(new_format[2]) + 192, 3),
        };
        let mut old_format = vec![0x95, (len >> 8) as u8, len as u8];
        old_format.extend_from_slice(&new_format[at..]);
        let mut subkey = new_format.clone();
        subkey[0] = 0xC7;
        let mut v6 = vec![0xC5, 0x4B, 6, 0x67, 0x2B, 0x3C, 0x00, 27, 0, 0, 0, 32];
        v6.extend_from_slice(&[7; 64]);
        for head in [&new_format[..], &old_format, &subkey, &v6] {
            assert!(starts_as_a_secret_key(head), "{:02X?}", &head[..8]);
        }
        let mut too_much = v6.clone();
        too_much[11] = 0x80;
        let public = key.to_public_key().to_bytes().unwrap();
        let mut noise = 0x2545_F491_4F6C_DD1Du64;
        let heads: Vec<Vec<u8>> = (0..2000)
            .map(|_| {
                (0..64)
                    .map(|_| {
                        noise ^= noise << 13;
                        noise ^= noise >> 7;
                        noise ^= noise << 17;
                        noise as u8
                    })
                    .collect()
            })
            .collect();
        let texts: Vec<Vec<u8>> = ["Śląsk", "Šta je to", "Łódź, 1 Dec", "Żółw", "Žena", "Œuvre"]
            .iter()
            .map(|t| t.as_bytes().to_vec())
            .chain([0x94u8, 0x95, 0x96, 0x97].iter().map(|b| {
                let mut t = vec![*b];
                t.extend_from_slice(b" milk, eggs\r\n\x95 bread\r\n");
                t
            }))
            .collect();
        let others: [&[u8]; 4] = [&too_much, &public, b"hello", &[]];
        for head in texts.iter().chain(&heads).map(Vec::as_slice).chain(others) {
            assert!(
                !starts_as_a_secret_key(head),
                "{:02X?}",
                &head[..head.len().min(8)]
            );
        }
        // Every first byte, before text.
        for b in 0x80..=0xFFu8 {
            let mut t = vec![b];
            t.extend_from_slice("lsk notes: a list of things to do this week".as_bytes());
            assert!(!starts_as_a_secret_key(&t), "{b:02X}");
        }
    }

    /// **The armor anywhere in a file's head, however it's encoded, and a
    /// backup renamed** (j2's review of #2122, 7): after a BOM or a note,
    /// in UTF-16 either way round, under its older name; a tar whose first
    /// entry is Delta Chat's database. Never a public key, nor another tar.
    #[test]
    fn a_file_holds_a_secret_key_wherever_its_armor_is() {
        use super::file_holds_a_secret_key;
        let armor = "-----BEGIN PGP PRIVATE KEY BLOCK-----\n\nxVgE";
        let key = Some(Pasted::ChatKey { backup: false });
        let utf16 = |be: bool| -> Vec<u8> {
            armor
                .encode_utf16()
                .flat_map(|u| if be { u.to_be_bytes() } else { u.to_le_bytes() })
                .collect()
        };
        let mut le = vec![0xFF, 0xFE];
        le.extend(utf16(false));
        let with_bom = [&[0xEF, 0xBB, 0xBF][..], armor.as_bytes()].concat();
        let after_a_note = format!("{}keep this safe:\n{armor}", "notes\n".repeat(400));
        let older = "-----BEGIN PGP SECRET KEY BLOCK-----\n";
        let be = utf16(true);
        let heads: [&[u8]; 5] = [
            &with_bom,
            after_a_note.as_bytes(),
            &le,
            &be,
            older.as_bytes(),
        ];
        for head in heads {
            assert_eq!(
                file_holds_a_secret_key(head),
                key,
                "{:?}",
                String::from_utf8_lossy(head)
            );
        }
        let mut tar = b"dc_database_backup.sqlite".to_vec();
        tar.resize(512, 0);
        assert_eq!(
            file_holds_a_secret_key(&tar),
            Some(Pasted::ChatKey { backup: true })
        );
        let mut other = b"photos/2026-12-01.jpg".to_vec();
        other.resize(512, 0);
        let none: [&[u8]; 3] = [
            &other,
            b"-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nxjME",
            b"how do I export my private key block?",
        ];
        for head in none {
            assert_eq!(file_holds_a_secret_key(head), None);
        }
    }

    /// **A copy that couldn't be deleted is never said to be gone** (j2's
    /// review of #2122, 8).
    #[test]
    fn a_secret_key_that_stays_is_never_said_to_be_deleted() {
        for backup in [false, true] {
            let p = Pasted::ChatKey { backup };
            assert!(p.told_of_a_chat_key(true).contains("I deleted my copy"));
            let kept = p.told_of_a_chat_key(false);
            assert!(
                kept.contains("I couldn't delete my copy") && !kept.contains("I deleted"),
                "{kept}"
            );
            assert!(kept.contains("delete it from this chat yourself, for everyone"));
        }
    }
}
