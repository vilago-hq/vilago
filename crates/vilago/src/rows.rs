use crate::accounts::AccountMap;
use crate::calls::rows_raised_by;
use crate::calls::transcript_with_times;
use crate::calls::NoteWritten;
use crate::cli::said_line;
use crate::dc::Message;
use crate::prompt::hhmm;
use crate::ring::place_owed;
use crate::rooms::InRoom;
use crate::turn::take_turn_bounded;
use crate::turn_spawned::turn_seed;
use crate::turn_types::Phase;
use crate::turn_types::Turn;
use crate::turn_types::Who;
use crate::work::start_work;
use crate::work::Work;
use anyhow::Context as _;
use anyhow::Result;
use std::path::Path;
use vilago_core::json;
use vilago_core::Actor;
use vilago_core::ConvId;
use vilago_core::InstanceKey;
use vilago_core::Timeline;
use vilago_home::here::Here;
use vilago_tools::Requester;

/// Reactions owed but not yet placeable, on disk.
pub(crate) fn passes(home: &Path) -> json::Store<vilago_core::Passes> {
    json::Store::new(home.join("passes.json"))
}

/// Record that an agent owes a pass mark on a message.
pub(crate) fn owe_pass(home: &Path, conv: &ConvId, rfc724: &str, agent: &vilago_core::AgentId) {
    if rfc724.is_empty() {
        // Nothing to file it under. A reaction needs a message that means the
        // same thing on both accounts, and without a Message-ID there is none.
        return;
    }
    let owed = vilago_core::Pass {
        conv: conv.clone(),
        rfc724: rfc724.to_string(),
        agent: agent.clone(),
        emoji: vilago_core::PASS.into(),
        since: vilago_core::now(),
    };
    if let Err(e) = passes(home).update(|q| q.owe(owed)) {
        eprintln!("vilago: could not record {}'s pass: {e:#}", agent.0);
    }
}

/// Owe a mark, and place it at once if the agent already holds the message.
///
/// **The circle-back needs both halves now.** `place_owed` is triggered by a
/// message ARRIVING, which was sound while copies arrived minutes after the
/// walk -- the arrival was always still to come. Delivery is sub-second since
/// the server was fixed, so the copy is usually in hand BEFORE the mark is
/// owed, and that trigger has already fired and gone.
///
/// MEASURED: j2 received a message at 23:43:58, passed at 23:44:55, and its
/// mark was never placed. Two of three marks reached the room, which is worse
/// than none: silence and "nothing to add" are the two things a mark exists to
/// tell apart, and a missing one says the first while meaning the second.
pub(crate) async fn owe_and_place(
    home: &Path,
    accounts: &AccountMap,
    registry: &vilago_core::Humans,
    conv: &ConvId,
    rfc724: &str,
    agent: &vilago_core::AgentId,
    timeline: &Timeline,
) {
    owe_pass(home, conv, rfc724, agent);
    // On the agent's OWN account, which is the only one that can: a reaction is
    // per-account. `place_owed` claims under the store lock and does nothing
    // when the copy is absent, so attempting costs nothing and the arrival
    // trigger still covers a copy that genuinely has not landed.
    let Some(inst) = registry.instances.iter().find(|i| &i.agent == agent) else {
        return;
    };
    let Some(ctx) = accounts.get(&inst.account) else {
        return;
    };
    if let Ok(Some(mine)) = Message::load_by_rfc724_mid_optional(ctx, rfc724).await {
        place_owed(ctx, agent, rfc724, mine.get_id(), home, timeline).await;
    }
}

/// **Put a message's work on the board: one step, once per message, after its
/// first answer** (#278). The same in a one-to-one, a routed round, a walked
/// round and a chorus: triage decides only who answers, the answer turn cannot
/// assign, and this is the only place a message's rows come from.
///
/// **After the reply is in the room.** The row is for work somebody does
/// later; the answer is the round. The rows turn used to run between the
/// answer turn and sending its reply, so the person waited for it: MEASURED in
/// the nine routed rounds of 2026-09-19..21 where the reply followed it, 5.4s
/// to 24.1s, median 6.3s, against the answer turn's median 5.9s.
///
/// **Run as the agent that answered**, so the rows it assigns itself -- the
/// prompt's default -- are the agent's that just said it would do the work.
/// Its context is resolved here, from where that agent sits, the same way
/// `answer_in_chorus` does, because the caller may be another agent's walk.
///
/// **Once per message, not per answerer.** In a round where several agents
/// answer, the work in it is still one piece of work; raising it per answerer
/// would put the same row on the board once per agent.
///
/// Reported, not fatal: a round that answered and failed to raise a row is
/// worse than one that did both and better than one that did neither, and the
/// message is still in the room for a person to act on.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn raise_the_rows(
    at: Here<'_>,
    conv: &ConvId,
    conv_name: &str,
    answerer: &vilago_core::Instance,
    rfc724: &str,
    turn: vilago_core::TurnId,
    requester: &Requester,
    asked_by: Option<&vilago_core::AskedBy>,
    said: &str,
    before: Before,
) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let key = answerer.key();
    if !accounts.contains_key(&answerer.account) {
        eprintln!("vilago: {key} has no account here, so this message's rows were not raised");
        return;
    }
    let mut room = InRoom::read(
        vilago_home::here::Here::new(home, accounts, st),
        answerer,
        conv,
    )
    .await;
    let senders = earlier_senders(home, conv, rfc724);
    room.asked_by = named_for(asked_by, &senders);
    // **Who is here, for a visitor's step** (#971 PR 4b; review of PR 4b-2,
    // I1): a task an envoy gives a resident for them goes only to somebody
    // here, which nothing else in a rows step reads.
    if room.asked_by.is_some() {
        room.here = room.presence.as_ref().map(|p| p.people.clone());
    }
    // Under every name the chat has had (#572).
    let board = room_board(home, &key, conv, &st.registry);
    let (earlier, driving) = rows_earlier(home, conv, &room.who, rfc724);
    let turn = earlier_ring(home, conv, rfc724).unwrap_or(turn);
    // **The least authority of anybody it is shown** (#688): an earlier line
    // of Mia's in the burst, raised under Yuki's requester, would be raised as
    // Yuki's request.
    let requester = &least_requester(requester, &senders, &st.registry, &key);
    // The files this agent's reply queued for this room: the outbox past
    // where it was before the turn (#1056).
    // **And what it put in the reviewer** (#2035): the default way to show a
    // file, which is answered as a download is.
    let sent = vilago_core::Outbox::open(home)
        .and_then(|o| {
            let mut sent = o.sent_after(before.outbox, &key.agent, conv)?;
            sent.extend(o.shown_after(before.outbox, &key.agent, conv)?);
            Ok(sent)
        })
        .unwrap_or_default();
    // And the calls it asked for (#1118).
    let rung: Vec<Rung> = vilago_core::callrequests::CallRequests::open(home)
        .and_then(|c| c.asked_after(before.calls, &key.agent, conv))
        .unwrap_or_default()
        .into_iter()
        .map(|r| Rung {
            person: st
                .registry
                .party_name(&vilago_core::Party::Human { human: r.human }),
            about: r.asked.about,
            call: r.seq,
        })
        .collect();
    let asked = rows_prompt_for_message(
        &key.agent.0,
        &rows_already_there(&board, &st.registry),
        earlier.as_deref(),
        &sent,
        &rung,
        said,
    );
    println!("vilago: {key} is asked whether the message carries rows");
    match take_turn_bounded(Turn {
        room,
        home,
        key: &key,
        conv,
        conv_name,
        turn,
        requester: requester.clone(),
        unattended: false,
        tail: &[],
        offer: false,
        prompt: Some(asked),
        phase: Phase::Rows,
        // The reply is already in the room and was the sign of life, so this
        // step shows none of its own.
        activity: std::sync::Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
            std::time::Instant::now(),
            turn_seed(),
        ))),
    })
    .await
    {
        // **Only once it ran.** A rows step that failed read nothing, so the
        // next one is handed the same messages again rather than skipping them.
        Ok(_) => {
            if let Some(d) = driving {
                advance_rows_cursor(home, conv, d);
            }
        }
        Err(e) => eprintln!("vilago: could not raise the rows for this message: {e:#}"),
    }
}

/// **The rows cursor** (#293): the highest `seq` a rows step has read in one
/// conversation.
///
/// **Per conversation, not per agent.** A message's rows are raised once,
/// whoever answers it, so which messages have been read for rows is a fact
/// about the conversation; keyed per agent, two agents answering one group
/// would each be handed the same earlier message and raise its row twice.
/// Room scope (ADR 0006).
pub(crate) fn rows_cursor(home: &Path, conv: &ConvId) -> json::Store<u64> {
    json::Store::new(home.join(format!("rows-cursor-{}", conv.slug())))
}

/// **What the rows step is handed from before the message it is about**
/// (#293), and the `seq` the cursor moves to once the step has run.
///
/// A burst is coalesced: every message is written down, and only the newest
/// drives a turn. Since #287 the rows step is the only place a message's rows
/// come from and it was handed the driving message alone, so work asked for in
/// an earlier message of the burst was never raised -- in a one-to-one it
/// reached no model call at all. MEASURED 2026-09-24 before #287: seq 48 of
/// j2's 1:1, *"and then cargo metadata in the vilago repo?"*, the first of two
/// typed together, never reached j2's stored conversation. Design:
/// `docs/designs/2026-09-24-memory-and-awareness-lld.md` §4b.
///
/// **No cursor yet is not "everything".** `0` means no rows step has recorded
/// here since this shipped; reading the whole conversation then would hand the
/// step work that was dealt with weeks ago. It starts at this message.
pub(crate) fn rows_earlier(
    home: &Path,
    conv: &ConvId,
    who: &Who,
    rfc724: &str,
) -> (Option<String>, Option<u64>) {
    let Ok(tl) = Timeline::open(home, conv) else {
        return (None, None);
    };
    // **The message by its id, then only what the catch-up reads** (#1043
    // PR 3), where it read the whole conversation.
    let Some(driving) = tl.said_seq(rfc724).ok().flatten() else {
        return (None, None);
    };
    let from = rows_cursor(home, conv).load();
    if from == 0 || from >= driving {
        return (None, Some(driving));
    }
    earlier_from(tl.for_catch_up(from, driving), who, from, driving)
}

/// The lines a catch-up read hands the rows step, and the seq the cursor moves
/// to once the step has run: none, when the read failed.
fn earlier_from(
    read: Result<Vec<vilago_core::Event>>,
    who: &Who,
    from: u64,
    driving: u64,
) -> (Option<String>, Option<u64>) {
    match read {
        Ok(events) => (
            catch_up_lines(who, &events, from, driving, None),
            Some(driving),
        ),
        // **Nothing read, so the cursor stays** (#1043 PR 3's review, M1): a
        // read that failed part-way hands the step nothing from before its
        // message, and the next step is handed the same messages again
        // rather than skipping them, as when the whole read failed (#293).
        Err(e) => {
            eprintln!("vilago: the messages before this one couldn't be read ({e:#}); the rows cursor stays");
            (None, None)
        }
    }
}

/// **Who said each person's line the rows step is shown from before its
/// message** (#688): the signing key and the address, oldest first. The
/// same range [`rows_earlier`] reads, uncapped, so a line the cap dropped
/// still counts.
pub(crate) fn earlier_senders(
    home: &Path,
    conv: &ConvId,
    rfc724: &str,
) -> Vec<(Option<String>, String)> {
    let Ok(tl) = Timeline::open(home, conv) else {
        return Vec::new();
    };
    let Some(driving) = tl.said_seq(rfc724).ok().flatten() else {
        return Vec::new();
    };
    let from = rows_cursor(home, conv).load();
    if from == 0 || from >= driving {
        return Vec::new();
    }
    let events = tl.for_catch_up(from, driving).unwrap_or_default();
    vilago_core::catchup::between(&events, from, driving, None)
        .into_iter()
        .filter_map(|e| match e.actor {
            Actor::Person { address, key } => Some((key, address)),
            _ => None,
        })
        .collect()
}

/// **Who a rows step's rows are for, by name** (#971 PR 4b; review of PR
/// 4b-2, M2): the visitor whose message drives it, only when every earlier
/// line it reads is theirs too. A line of somebody else's in the burst would
/// otherwise raise a row saying the visitor asked for it.
pub(crate) fn named_for(
    asked_by: Option<&vilago_core::AskedBy>,
    earlier: &[(Option<String>, String)],
) -> Option<vilago_core::AskedBy> {
    let v = asked_by?;
    earlier
        .iter()
        .all(|(key, _)| key.as_deref().is_some_and(|k| v.is_key(k)))
        .then(|| v.clone())
}

/// **A ring note among the earlier lines a rows step is shown** (#1023, the
/// grant's final review, I1): its turn, so the step -- and what it raises --
/// runs reduced, as the note's own would have. A note whose walk raised
/// nothing (a pass, a break, a hold) leaves its line for the next message's
/// step, as Yuki's own line: without this its words became full-grant rows.
pub(crate) fn earlier_ring(
    home: &Path,
    conv: &ConvId,
    rfc724: &str,
) -> Option<vilago_core::TurnId> {
    let tl = Timeline::open(home, conv).ok()?;
    let driving = tl.said_seq(rfc724).ok().flatten()?;
    let from = rows_cursor(home, conv).load();
    if from == 0 || from >= driving {
        return None;
    }
    let events = tl.for_catch_up(from, driving).unwrap_or_default();
    vilago_core::catchup::between(&events, from, driving, None)
        .into_iter()
        .find_map(|e| match e.kind {
            vilago_core::EventKind::Said {
                via: Some(vilago_core::Via::Pebble),
                msg: Some(m),
                ..
            } => Some(vilago_core::TurnId::pebble(&m.rfc724)),
            _ => None,
        })
}

/// **The rows step's requester** (#688): the driving message's, unless that
/// is `Owner` and an earlier line it is shown is from somebody else -- then
/// the first such sender's. `Owner` only when every person's line is from
/// the agent's own person.
pub(crate) fn least_requester(
    driving: &Requester,
    earlier: &[(Option<String>, String)],
    registry: &vilago_core::Humans,
    key: &InstanceKey,
) -> Requester {
    if *driving != Requester::Owner {
        return driving.clone();
    }
    earlier
        .iter()
        .map(|(k, a)| crate::renewal::requester_of(registry, k.as_deref(), a, key))
        .find(|r| *r != Requester::Owner)
        .unwrap_or(Requester::Owner)
}

/// Moves the rows cursor forward, never back.
pub(crate) fn advance_rows_cursor(home: &Path, conv: &ConvId, to: u64) {
    if let Err(e) = rows_cursor(home, conv).update(|c| *c = (*c).max(to)) {
        eprintln!(
            "vilago: could not record the rows cursor for {}: {e:#}",
            conv.0
        );
    }
}

/// **What a conversation said between two points**, one line per message as a
/// turn is shown it, within `vilago_core::catchup`'s bounds, and saying what
/// did not fit. `None` when nothing was said. `me` leaves out that agent's own
/// replies.
pub(crate) fn catch_up_lines(
    who: &Who,
    events: &[vilago_core::Event],
    after: u64,
    before: u64,
    me: Option<&InstanceKey>,
) -> Option<String> {
    let here = vilago_core::event::arrived(events);
    let lines: Vec<(u64, String)> = vilago_core::catchup::between(events, after, before, me)
        .iter()
        .filter_map(|e| {
            said_line(who, &here, e)
                .map(|(name, text)| (e.at, format!("{name} {}: {text}", hhmm(e.at))))
        })
        .collect();
    let capped = vilago_core::catchup::cap(lines);
    if capped.is_empty() {
        return None;
    }
    let mut out = String::new();
    if let Some(n) = capped.dropped_notice(hhmm) {
        out.push_str(&n);
        out.push('\n');
    }
    out.push_str(&capped.lines.join("\n"));
    Some(out)
}

/// At most this many characters of awareness block, whole entries only.
pub(crate) const AWARENESS_CHARS: usize = 2_000;

/// The note's topic line and the note without it.
///
/// **Parsing prose for a FILENAME is not parsing prose for work.** ADR 0008 §4
/// forbids the second -- a row exists because a tool was called, never because
/// a sentence was read -- and the reason is that a misread row is work nobody
/// asked for. A misread filename is a badly named file, which is visible, and
/// nothing acts on it. The distinction is worth stating because the rule looks
/// like it covers this and does not.
///
/// Falls back rather than failing: a note with no topic line is still a note,
/// and refusing to write it would lose the call over a naming convention.
pub(crate) fn topic_and_body(text: &str) -> (Option<String>, &str) {
    let t = text.trim_start();
    let Some(rest) = t.strip_prefix("Topic:") else {
        return (None, text.trim());
    };
    let (line, body) = rest.split_once('\n').unwrap_or((rest, ""));
    let topic = line.trim();
    if topic.is_empty() {
        return (None, body.trim());
    }
    (Some(topic.to_string()), body.trim())
}

/// A topic as a path segment: what the model said, with what a filename cannot
/// carry taken out.
///
/// **`/` is the one that matters** -- a topic containing it would write outside
/// the calls folder, and the model chooses this string. The rest is tidying:
/// control characters and newlines because they make a filename unreadable in a
/// listing, and a length bound because a model asked for six words sometimes
/// writes a sentence.
pub(crate) fn topic_as_filename(topic: &str) -> String {
    let cleaned: String = topic
        .chars()
        .map(|c| match c {
            '/' | '\\' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = cleaned.chars().take(60).collect();
    while out.ends_with([' ', '.', '-']) {
        out.pop();
    }
    out
}

/// The rows already on this room's board, for the rows turn to not raise again.
///
/// **Read off the store, never out of anybody's reply** (ADR 0008 §6). The
/// realtime model may already have called `assign_task` DURING the call --
/// both of 2026-09-19's test calls did, raising #t205 and #t209 -- and a turn
/// that cannot see those raises them a second time. The documented failure is
/// `#t31`/`#t32`: one spurious `Failed` row and one duplicate inside a single
/// turn. A call gives the same mistake a wider window.
pub(crate) fn rows_already_there(rows: &[vilago_core::Row], reg: &vilago_core::Humans) -> String {
    let open: Vec<&vilago_core::Row> = rows
        .iter()
        .filter(|r| !matches!(r.state, vilago_core::State::Closed))
        .collect();
    if open.is_empty() {
        return "Nothing is on the board for this room yet.\n".into();
    }
    let mut s = String::from(
        "Already on the board. Do NOT raise any of these again, including a \
         reworded version of one:\n",
    );
    for r in open {
        s.push_str(&format!(
            "  #{} {:?} {} (for {})\n",
            r.id.0,
            r.verb,
            r.pointer.0,
            reg.party_name(&r.addressee)
        ));
    }
    s
}

/// What the call put on the board, as a section for the note.
///
/// **Read back off the store rather than from what the model said it did.**
/// ADR 0008 §4 -- the harness does not read a turn's text for work -- and the
/// same rule decides what the note may claim: a row is in here because it is
/// in the store, so the section cannot describe work that was never raised.
pub(crate) fn rows_raised_section(
    raised: &[vilago_core::TaskId],
    rows: &[vilago_core::Row],
    reg: &vilago_core::Humans,
) -> String {
    let new: Vec<&vilago_core::Row> = raised
        .iter()
        .filter_map(|id| rows.iter().find(|r| &r.id == id))
        .collect();
    if new.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n## Action items\n\n");
    for r in new {
        s.push_str(&format!(
            "- **{}** — for {}\n",
            r.headline(),
            reg.party_name(&r.addressee)
        ));
    }
    s
}

/// **What was jotted on the call, as a section for the note** (j2 on
/// #1895): every jotting with its time, written by the harness the way the
/// action items are. The note model writes the note's own text, and kept a
/// jotting only if it chose to, so a name confirmed on the call could go
/// missing from the one record of it that's read later: room search doesn't
/// read jottings (#1895, measured too slow). Empty with none.
pub(crate) fn jotted_section(jots: &[vilago_tools::Jot], wall: vilago_core::Wall) -> String {
    if jots.is_empty() {
        return String::new();
    }
    let mut s = String::from("\n## Jotted on the call\n\n");
    for j in jots {
        s.push_str(&format!(
            "- {} — {}\n",
            wall.format(j.at, "%H:%M:%S"),
            j.line()
        ));
    }
    s
}

/// Which provider's tool-call syntax a string contains, if any.
///
/// **Names the provider rather than returning a bool**, so the log says which
/// model did it: the answer to "why is there no note" is a different
/// investigation for each one, and a missing note is otherwise invisible.
///
/// Each of these is a literal a model emits when it means to call a tool and
/// the request offered it none. They are matched as text because that is
/// exactly what they are here -- the adapter did not parse them as tool calls,
/// which is why they reached a file.
pub(crate) fn tool_markup(text: &str) -> Option<&'static str> {
    for (needle, provider) in [
        ("\u{ff5c}DSML\u{ff5c}", "DeepSeek"),
        ("<|tool\u{5f}calls\u{5f}begin|>", "DeepSeek"),
        ("<function_calls>", "Anthropic"),
        ("<invoke name=", "Anthropic"),
        ("<tool_call>", "Qwen or Hermes"),
        ("<|python_tag|>", "Llama"),
    ] {
        if text.contains(needle) {
            return Some(provider);
        }
    }
    None
}

/// **A call the reply asked for** (#1118): who it rings, what about, and its
/// number in `calls.jsonl`.
pub(crate) struct Rung {
    pub(crate) person: String,
    pub(crate) about: String,
    pub(crate) call: u64,
}

/// **Where the stores a reply writes to stood before its turn**, so the rows
/// step can be told what the reply already did: the files it sent (#1056) and
/// the calls it asked for (#1118).
pub(crate) struct Before {
    pub(crate) outbox: u64,
    pub(crate) calls: u64,
}

impl Before {
    pub(crate) fn now(home: &Path) -> Result<Self> {
        Ok(Self {
            outbox: vilago_core::Outbox::open(home)?.tip()?,
            calls: vilago_core::callrequests::CallRequests::open(home)?.tip()?,
        })
    }
}

/// What the rows turn is asked. Pure, so the instructions are testable without
/// a model -- and the ownership rule below is the kind a later edit drops.
/// The same job as [`rows_prompt_for`], for a message rather than a call.
///
/// **Not that one with the wording changed.** It opens "You have just finished
/// a phone call", which would be false here -- and a premise a model is handed
/// is read as fact, so the row it raises would be about a call that did not
/// happen.
///
/// Zero rows is the common and correct answer. MEASURED on
/// `evals/extraction`, 47 of 67 items are gold-zero, and over-extraction is the
/// failure that set exists to catch: an agent gave itself a board row to tell a
/// joke, took a 17.8s work turn for it, and closed it.
pub(crate) fn rows_prompt_for_message(
    me: &str,
    board: &str,
    earlier: Option<&str>,
    sent: &[String],
    rung: &[Rung],
    said: &str,
) -> String {
    // **Said before it and read by nothing** (#293): a burst's earlier
    // messages, whose work would otherwise never be raised. Absent -- no
    // section at all -- when there are none, so the ordinary prompt is
    // unchanged.
    let earlier = earlier
        .map(|e| {
            format!(
                "Said here before it, in messages nobody has yet been asked about -- \
                 several messages sent together are answered as one, so these \
                 reached nobody who could raise a row. Work asked for in them \
                 counts too:\n{e}\n\n"
            )
        })
        .unwrap_or_default();
    // **What the reply already sent, read from the outbox** (#1056), as the
    // board is read from the store: a file the answer turn sent with
    // `send_file` is answered, and a row to send it sent it a second time.
    let sent = if sent.is_empty() {
        String::new()
    } else {
        let files: Vec<String> = sent.iter().map(|f| format!("`{f}`")).collect();
        format!(
            "Already done in the reply: it sent {}. Raise nothing for sending it.\n\n",
            files.join(", ")
        )
    };
    // **And the calls it asked for, read from `calls.jsonl`** (#1118): asked
    // to be rung, the reply rings them, and a row for it would only be a
    // second record of the call -- one whose work turn can't ring.
    let rung = if rung.is_empty() {
        String::new()
    } else {
        let calls: Vec<String> = rung
            .iter()
            .map(|r| format!("{} about {} (call #{})", r.person, r.about, r.call))
            .collect();
        format!(
            "Already done in the reply: it asked to ring {}. Raise nothing for the call.\n\n",
            calls.join("; ")
        )
    };
    format!(
        "Somebody in this room has just said the following. **Whether it carries any work \
         is what you are being asked** -- the harness has formed no view, and most messages \
         carry none.\n\n\
         Raise a row for each thing they asked to be DONE that is not already on the board. \
         Use `assign_task`, once per piece of work.\n\n\
         - **Assign every row to yourself, `to: \"{me}\"`**, unless they named somebody else.\n\
         - A pointer is a file, a path, a URL or a name -- something the person taking it can \
           open. Do not invent one.\n\
         - **Raise nothing if there is nothing to do.** A question wanting an answer is not \
           work, and neither is a joke, an opinion, a greeting or somebody saying they will do \
           it themselves. Zero rows is the ordinary answer and a row nobody asked for costs \
           the room more than a missing one.\n\
         - **Sending a file that already exists is not work either:** the reply puts it in \
           the chat's reviewer with `send_for_review`, and sends a download with `send_file` \
           only when they asked for the file itself or it is a picture, PDF, archive, audio \
           or app. Raise nothing for sending it. Making or changing the file first is still \
           a row.\n\
         - **Asking to be rung is not work either:** the reply asks for the call with \
           `call_person`, and the harness rings them right after it. Raise nothing for the \
           call. Work to be done before it, or that it is to report on, is still a row.\n\n\
         Already on the board:\n{board}\n\n\
         {sent}{rung}{earlier}What was said:\n{said}\n"
    )
}

/// **What the call itself recorded, beside its transcript** (#1882): the
/// voice agent's jottings, and how the call ended. Empty, the note and rows
/// prompts are what they were before it, byte for byte.
#[derive(Clone, Debug, Default)]
pub(crate) struct CallRecord {
    pub(crate) jots: Vec<vilago_tools::Jot>,
    pub(crate) ended: Option<String>,
    /// **The call read what others wrote** (j2 on #1895): mail, the
    /// calendar or Bluesky answered one of its tools, so the rows turn is
    /// marked as having read it too.
    pub(crate) read_others: bool,
}

/// **Jottings, one line each with its time** in the person's zone, those
/// `keep` keeps: "15:06:40  agreed (me): ...".
pub(crate) fn jotted_lines(
    jots: &[vilago_tools::Jot],
    wall: vilago_core::Wall,
    keep: impl Fn(&vilago_tools::Jot) -> bool,
) -> String {
    jots.iter()
        .filter(|j| keep(j))
        .map(|j| format!("{}  {}\n", wall.format(j.at, "%H:%M:%S"), j.line()))
        .collect()
}

/// **The note turn's prompt** (ADR 0008 §3; #1882 §2): built on the call's
/// jottings when it has any, with how it ended, then the transcript. With
/// neither, it's the prompt notes had before them.
pub(crate) fn note_prompt_for(lines: &str, call: &CallRecord, wall: vilago_core::Wall) -> String {
    let jotted = jotted_lines(&call.jots, wall, |_| true);
    let jotted = if jotted.is_empty() {
        String::new()
    } else {
        format!(
            "While the call was on, you jotted these down, each as it was settled:\n{jotted}\n\
             Build the note on them: each one is a line of the note, with its time. Use what \
             was said, below, to add what they leave out and to check them. Where what was \
             said and a jotting disagree on a name, a number or a date, the jotting was \
             confirmed on the call: use it, and say the transcript heard it differently.\n\n"
        )
    };
    let ended = call
        .ended
        .as_deref()
        .map(|why| format!("How the call ended: {why}.\n\n"))
        .unwrap_or_default();
    format!(
        "You have just finished a phone call. Below is what was said, one line per \
         utterance, each with the time it was said.\n\n\
         Write a short note for the room, in Markdown.\n\n\
         **Your first line is exactly `Topic: ` and three to six words** saying \
         what the call was about. It names the file, so it should read like a \
         subject line and not a sentence.\n\n\
         Then the note itself:\n\n\
         - **It is a SUMMARY, not a transcript.** Do not write one line per \
           utterance and do not retell the call in order. Group what was said by \
           subject, and for each one say what came of it -- what was decided, \
           asked for, agreed, or left open. A reader who was not on the call \
           should learn what happened in a few lines without reading everything \
           that was said.\n\
         - Leave out what went nowhere. Small talk, a false start, a sentence \
           somebody abandoned and did not return to: none of that is the call.\n\
         - Every claim still cites the time it came from, like `14:03 — ...`. A \
           summary is only checkable because of those.\n\
         - Only what was actually said. Do not infer what anybody meant to do.\n\
         - If something was agreed, say who agreed to it and when.\n\
         - If the call was cut off mid-sentence, say so.\n\
         - Do not add a heading; the file already has one.\n\n\
         **You have no tools on this turn, and nothing to look up.** Everything \
         the note can say is in the lines below. Reply with the topic line and \
         the note, and nothing else.\n\n\
         {jotted}{ended}{lines}"
    )
}

/// **The rows turn's prompt after a call**: the rows to raise, from what was
/// agreed. `jotted` is the call's jottings marked agreed or asked (#1882 §3),
/// its main list; empty, the prompt is what it was before them.
pub(crate) fn rows_prompt_for(me: &str, board: &str, jotted: &str, lines: &str) -> String {
    let jotted = if jotted.is_empty() {
        String::new()
    } else {
        format!(
            "While the call was on, you jotted these down as agreed or asked for:\n{jotted}\n\
             Raise a row for one of these only where what was said, below, bears it out: \
             the caller asked for it or agreed to it on the line, even if the transcript \
             mishears a name. A jotting nothing said supports is not work. Each row is for \
             whoever the jotting says does it (\"me\" is you), as the rules above say, and \
             only if it isn't already on the board. Then anything else that was agreed and \
             isn't jotted.\n\n"
        )
    };
    format!(
        "You have just finished a phone call. Below is what was said, one line per \
         utterance, each with the time it was said.\n\n\
         Raise a row for each thing that was AGREED to be done and is not already \
         on the board. Use `assign_task`, once per piece of work.\n\n\
         - **Assign every row to yourself, `to: \"{me}\"`.** You took this call. \
           The caller rang you, you said you would deal with it, and handing the \
           work to another agent makes that untrue -- they have no idea it was \
           promised and the caller is waiting on you. Assign it elsewhere ONLY if \
           the call explicitly agreed somebody else would do it, by name.\n\
         - Do not assign by who seems best suited. You do not know what the \
           others are doing, and the caller did not ask for a referral.\n\
         - Only what was actually agreed. A thing discussed is not a thing agreed.\n\
         - If nothing was agreed, call nothing and say so in one line.\n\
         - Your reply is not read for work. A row exists only if you call the tool.\n\n\
         {jotted}{board}\n{lines}"
    )
}

/// Derive the note for a call that has just ended, and put it in the room.
///
/// **One ordinary turn, on the agent's own model, at hangup.** ADR 0008 §1:
/// deriving when asked means deriving from a transcript that may no longer fit
/// and giving a different answer each time the question is put. Deriving here
/// makes the answer stable and pays for it once. Nothing about this is
/// latency-sensitive -- which is the opposite trade from the call itself, and
/// why it is NOT the realtime model doing it.
///
/// **No tools, and no rows.** ADR 0008's order of work puts the note first
/// precisely because "a note alone is already useful and has no way to be wrong
/// about the board". Rows are step 3, and they are `assign_task` calls handed
/// the rows that already exist -- never prose parsed out of this text.
///
/// **Pulled, not pushed** (§2). The file is the delivery: asking "what were the
/// action items" is then an ordinary turn reading a file, with no new
/// mechanism and no attention spent on a summary nobody asked for.
// Eight, and each one is a distinct fact about this call rather than a field
// of something larger: where the harness lives, who answered, which room, its
// name, the accounts work can be handed over through, the caller's address and
// the name to call them. `hold_the_call` above carries the same allow for the
// same reason. Bundling them into a struct used once would move the list
// rather than shorten it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn note_the_call(
    home: &Path,
    key: &vilago_core::InstanceKey,
    conv: &ConvId,
    conv_name: &str,
    // Every account, so a row this call raises for the agent itself can be
    // handed over. See `start_work` below.
    accts: &AccountMap,
    // The caller's address, to match their events in the room's log.
    sender: &str,
    // And their key, which matches them first (#655).
    sender_key: Option<&str>,
    // What to call them in the transcript.
    caller: &str,
    evs: &[vilago_core::Event],
    // What the call itself recorded (#1882): its jottings and how it ended.
    call: &CallRecord,
) -> Result<NoteWritten> {
    // **In the person's own zone** (#1882 §5), the transcript and the note's
    // name and heading alike: the container's clock is UTC.
    let wall = vilago_core::Zones::open(home).wall_of(&key.human);
    let lines = transcript_with_times(evs, key, sender, sender_key, caller, wall);
    if lines.trim().is_empty() {
        // **A second guard, and not the same one as the caller's.** The caller
        // skips on `heard == 0`, which is about whether anybody spoke. This is
        // about whether anything survived the filter -- every line could be a
        // typed message or another agent's turn -- and a note derived from no
        // lines is a model asked to summarise nothing.
        return Ok(NoteWritten::none());
    }

    let asked = note_prompt_for(&lines, call, wall);

    // **The same dispatcher an ordinary turn uses**, so the note works on
    // every provider rather than only the ones the harness happens to drive
    // over HTTP. The first version built a `ChatCompletions` here and bailed
    // for anything else, which meant no agent on `claude-code` or `codex` ever
    // got a note -- MEASURED on a 152-second call to pa, which left a
    // transcript and no note at all.
    //
    // A turn nobody addressed, which is the shape `Turn::prompt` already
    // exists for. `Phase::Note` gives it an empty registry and no history, so
    // "you have no tools" above is true on a spawned provider too: that
    // registry is what the MCP socket exposes, and the first version told a
    // spawned agent it had no tools while offering it the full set.
    let st = crate::state::current(home)?;
    let inst = st
        .registry
        .instances
        .iter()
        .find(|i| i.key() == *key)
        .cloned()
        .with_context(|| format!("{key} is not in the registry"))?;
    // Resolved once for both turns below: the room does not change between
    // them, and it is a dc-core round trip. Taken from `accts` rather than a
    // parameter of its own -- #140 gave this function every account, and the
    // agent's own is the one that can answer who is in its room.
    //
    // **The room the call happened in**, so the note and the rows are
    // labelled with who heard them. The rows turn was handed no conversations
    // before #349, so `assign_task`'s duplicate check, which only counts rows
    // in rooms the agent is in, could not see a row another agent had raised
    // in this room.
    let room = InRoom::read(vilago_home::here::Here::new(home, accts, &st), &inst, conv).await;
    let text = take_turn_bounded(Turn {
        room: room.clone(),
        home,
        key,
        conv,
        conv_name,
        turn: vilago_core::TurnId::generated("call-note"),
        // A call is only ever taken from the agent's own person -- the gate in
        // `why_not_now` refuses anybody else -- so the note is derived for the
        // owner and nobody else's authority is in play.
        requester: Requester::Owner,
        unattended: false,
        // Empty on purpose. The transcript is in the prompt, and the room's
        // recent events are exactly what `transcript_with_times` filtered OUT
        // as not being part of the call.
        tail: &[],
        offer: false,
        prompt: Some(asked),
        phase: Phase::Note,
        activity: std::sync::Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
            std::time::Instant::now(),
            turn_seed(),
        ))),
    })
    .await?;

    // **An empty answer is not a note.** Writing the file anyway leaves a
    // heading with nothing under it, which reads as "the call produced
    // nothing" rather than "the model returned nothing" -- and the first is a
    // claim about the conversation that we are in no position to make.
    if text.trim().is_empty() {
        anyhow::bail!("{key}'s model returned an empty note for a call with {caller}");
    }
    // **A note that is a tool call is not a note.** The empty registry is what
    // should prevent this; this is what stops it reaching the room's docs when
    // it does not. A file of raw provider markup is worse than a missing note,
    // because a missing note is visibly missing and this looks like a record.
    if let Some(m) = tool_markup(&text) {
        anyhow::bail!(
            "{key} tried to call a tool while writing the note ({m} markup), \
             so there is no note for the call with {caller}"
        );
    }
    // **A SECOND turn, for the rows** (ADR 0008 §4). Not the same one that
    // wrote the note, and that is measured rather than tidy: "an agent told to
    // answer *and* to assign wrote 'I'm taking it on' and called nothing. A
    // turn asked to do two things does one of them."
    //
    // It is handed the rows already on the board (§6), because the realtime
    // model may have called `assign_task` DURING the call -- both of
    // 2026-09-19's test calls did -- and a turn that cannot see those raises
    // them again.
    //
    // Failing here costs the rows and not the note, so it is said out loud and
    // the note is still written below.
    // **A tip, and rows raised BY THIS AGENT since it** -- not two snapshots
    // of a global store. `Tasks::rows()` folds every transition in
    // `home/tasks.jsonl`, which is one file for the whole deployment: every
    // room, every agent, every person. Diffing two reads of it by id attributes
    // to this call any row that any agent raised anywhere while the turn was in
    // flight, and this PR posts that file into the caller's chat. `taken_rows`
    // is the scoped form and already exists -- `seq > since` plus a party
    // filter -- and it is what the answer phase uses for the same question.
    let board_tip = vilago_core::Tasks::open(home)
        .and_then(|t| t.tip())
        .unwrap_or(0);
    // What this room's board looks like now, for the turn to not repeat.
    // **The room's board, and only rows this agent may see.** The prompt used
    // to carry every open row in the deployment -- other people's rooms, other
    // people's work -- on the one path that is already latency-sensitive.
    // `room_tasks` answers the same question with `board_for` then `may_see`;
    // this now does what that does.
    let here: std::collections::BTreeSet<ConvId> = [conv.clone()].into_iter().collect();
    // The registry from disk: this path has no `State`, and a rename is saved
    // before it is announced, so what is on disk is current.
    let reg = crate::state::current(home)
        .map(|s| s.registry.clone())
        .unwrap_or_default();
    // Under every name the chat has had (#572).
    let board = room_board(home, key, conv, &reg);
    // **The jottings marked agreed or asked**, its main list (#1882 §3).
    let jotted = jotted_lines(&call.jots, wall, |j| {
        matches!(
            j.kind,
            vilago_tools::JotKind::Agreed | vilago_tools::JotKind::Asked
        )
    });
    // **Marked as having read what others wrote, if the call did** (j2 on
    // #1895): a jotting the call made after reading mail is the call's
    // words, not the caller's.
    let rows_turn = vilago_core::TurnId::generated("call-note");
    if call.read_others {
        crate::held::read_untrusted_in(home, &rows_turn);
    }
    let asked_rows = rows_prompt_for(
        &key.agent.0,
        &rows_already_there(&board, &reg),
        &jotted,
        &lines,
    );
    if let Err(e) = take_turn_bounded(Turn {
        room: room.clone(),
        home,
        key,
        conv,
        conv_name,
        turn: rows_turn,
        requester: Requester::Owner,
        unattended: false,
        tail: &[],
        offer: false,
        prompt: Some(asked_rows),
        phase: Phase::Rows,
        activity: std::sync::Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
            std::time::Instant::now(),
            turn_seed(),
        ))),
    })
    .await
    {
        eprintln!("vilago: no rows from {key}'s call: {e:#}");
    }
    let raised_ids = rows_raised_by(home, key, board_tip, &reg);

    // **A call has no walk, so nothing else hands these over.**
    //
    // `wakes_for` suppresses a self-wake -- "nobody wakes themselves", because
    // an agent that posts work to itself during a turn would otherwise be
    // handed a turn to tell itself what it just did, and a turn can post work,
    // so that is a loop with no stop in it. Sound, and it holds because the
    // WALK hands those rows over afterwards: `start_work` runs right after the
    // answering turn replies.
    //
    // A call is not a walk. MEASURED 2026-09-19: a call to pa raised #t224 for
    // pa and nothing ever picked it up -- no wake, because pa posted it, and
    // no walk, because there was no message. It sat until Yuki asked about it
    // by hand, whereupon pa closed it and raised a duplicate for another agent.
    //
    // Before the note is written, so the work starts while the note is being
    // derived rather than after. `start_work` returns immediately -- it spawns
    // and takes the agent's own work lane -- so nothing here waits on it.
    start_work(
        Work {
            handed_on: false,
            home: home.to_path_buf(),
            accounts: accts.clone(),
            st: st.clone(),
            key: key.clone(),
            // **The owner's, and resolved here rather than per row.** A call is
            // only ever taken from the agent's own person, so the authority is
            // theirs -- and an agent that raises a row for itself is its own
            // poster, so reading the row would resolve to the agent instead.
            // The same reasoning as the answering turn's site.
            requester: Some(Requester::Owner),
            unattended: false,
        },
        board_tip,
    );
    let all_rows = vilago_core::Tasks::open(home)
        .and_then(|t| {
            t.view(&vilago_core::Viewer::Agent {
                key,
                member_of: &here,
                names: &reg,
                here: Some(conv),
            })
        })
        .map(vilago_core::View::into_rows)
        .unwrap_or_default();

    let now = vilago_core::now();
    // **Opened refusing a link at `docs` and at `calls`** (#674): both are
    // read-write to every member of the room, and the note is written into
    // them by name.
    let docs = vilago_tools::room_dir(home, conv)?.join("docs");
    let dir = docs.join("calls");
    let calls = vilago_core::atomic::Dir::open_nofollow(&docs)
        .and_then(|d| d.open_dir("calls"))
        .with_context(|| format!("opening {}", dir.display()))?;
    // **Named so a person scanning the folder knows which call it was.**
    // `2026-09-19-171559-j1.md` says when and which agent, which are the two
    // things a reader already knows when they go looking. The topic is the
    // thing they are actually searching for (owner, 2026-09-19).
    //
    // A collision is resolved rather than overwritten: two agents in the same
    // room can hang up in the same minute, and the second note would silently
    // replace the first.
    let (topic, body_text) = topic_and_body(&text);
    // **A topic line with nothing under it is not a note.** The empty check
    // above ran on the whole reply, which a bare `Topic: ...` passes.
    if body_text.is_empty() {
        anyhow::bail!("{key}'s model returned only a topic and no note for the call with {caller}");
    }
    let stem = match topic.as_deref().map(topic_as_filename) {
        Some(t) if !t.is_empty() => {
            format!(
                "{} - call with {caller} about: {t}",
                wall.format(now, "%y-%m-%d %H:%M")
            )
        }
        // No topic line, so fall back to what the name carried before. A call
        // with a badly named file is better than no file.
        _ => format!(
            "{} - call with {caller}",
            wall.format(now, "%y-%m-%d %H:%M")
        ),
    };
    // **The rows come from the store, not from what the rows turn said.**
    // ADR 0008 §4 -- the harness does not read a turn's text for work -- and
    // the same rule decides what the note may claim. A row is in this section
    // because it is in the store, so the note cannot describe work that was
    // never raised.
    let raised = rows_raised_section(&raised_ids, &all_rows, &reg);
    // **And every jotting, from the call and not from the note model**
    // (j2 on #1895), so none can be dropped.
    let jotted = jotted_section(&call.jots, wall);
    let body = format!(
        "# Call with {caller}, {}\n\n\
         *Derived once at hangup by {key}. Times are in {} and cite the log.*\n\n\
         {}\n{jotted}{raised}",
        wall.format(now, "%Y-%m-%d %H:%M"),
        zone_label(&wall, now),
        body_text
    );
    // **A new file, never one that is there** (#674): `create_new` refuses a
    // link planted at the name as it refuses a note already written, and the
    // next number is tried. Checking the name and then writing it would follow
    // a link planted at a name that did not exist yet.
    let mut made = None;
    for n in 1..100 {
        let name = if n == 1 {
            format!("{stem}.md")
        } else {
            format!("{stem} ({n}).md")
        };
        match calls.create_new(&name, 0o644) {
            Ok(f) => {
                made = Some((dir.join(&name), f));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(e).with_context(|| format!("creating {name} in {}", dir.display()))
            }
        }
    }
    let Some((path, mut f)) = made else {
        anyhow::bail!("{} already holds 99 notes named {stem:?}", dir.display());
    };
    std::io::Write::write_all(&mut f, body.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    println!("vilago: note for {key}'s call at {}", path.display());
    Ok(NoteWritten {
        path: Some(path),
        body,
        rows: raised_ids.len(),
    })
}

/// **What a call note's times are in** (#1882 §5), for its heading: the
/// person's zone by name, or, for somebody who never said, the harness's own
/// clock by its offset, so a time is never shown unlabelled.
fn zone_label(wall: &vilago_core::Wall, at: u64) -> String {
    match wall {
        vilago_core::Wall::Person(tz) => tz.name().to_string(),
        vilago_core::Wall::Machine => match wall.format(at, "%:z").as_str() {
            "+00:00" => "UTC".to_string(),
            off => format!("UTC{off}"),
        },
    }
}

/// **The rows step reads what a burst said before its newest message** (#293).
#[cfg(test)]
mod rows_catch_up {
    use super::*;
    use vilago_core::display_for;
    use vilago_core::event::Actor;
    use vilago_core::ChatKey;
    use vilago_core::EventKind;
    use vilago_core::MsgRef;
    use vilago_core::Part;

    fn scratch() -> std::path::PathBuf {
        vilago_core::test_support::scratch("vilagorows")
    }

    fn who() -> Who {
        let mut humans = vilago_core::Humans::default();
        humans.add_human("yuki", "Yuki", "yuki@x");
        humans.add_instance(&vilago_core::HumanId("yuki".into()), "j2", 1, "j2@x");
        Who {
            row_names: Default::default(),
            effort: None,
            name: display_for("j2"),
            key: InstanceKey::new("yuki", "j2"),
            human: "Yuki".into(),
            peers: Vec::new(),
            persona: None,
            soul: vilago_core::soul::Soul::None,
            known: [("yuki@x".to_string(), "Yuki".to_string())]
                .into_iter()
                .collect(),
            humans,
            human_addr: None,
            human_before: Vec::new(),
            chat: None,
        }
    }

    /// The `seq` of the message a walk is about, found by its Message-ID -- the
    /// one identity every account's copy shares. `None` for a walk with no
    /// message, such as a fired job. **The reference `Timeline::said_seq` is
    /// tested against** (#1043 PR 3): it read the whole conversation.
    fn driving_seq(events: &[vilago_core::Event], rfc724: &str) -> Option<u64> {
        if rfc724.is_empty() {
            return None;
        }
        events
            .iter()
            .rev()
            .find(|e| matches!(&e.kind, EventKind::Said { msg: Some(m), .. } if m.rfc724 == rfc724))
            .map(|e| e.seq)
    }

    /// Yuki says `text` as message `id`; returns its `seq`.
    fn yuki_says(t: &Timeline, id: &str, text: &str) -> u64 {
        t.append(
            Actor::Person {
                address: "yuki@x".into(),
                key: None,
            },
            None,
            EventKind::Said {
                parts: vec![Part::text(text)],
                msg: Some(MsgRef {
                    rfc724: id.into(),
                    seen_at: ChatKey::new(vilago_core::AccountId(1), 7),
                    local_id: 1,
                }),
                via: None,
            },
        )
        .unwrap()
        .seq
    }

    /// **The measured shape**, seq 48 of j2's 1:1: two messages typed
    /// together, the second drove the turn, and the rows step was handed the
    /// second alone.
    #[test]
    fn the_first_message_of_a_burst_reaches_the_rows_step() {
        let home = scratch();
        let conv = ConvId("d:j2@x|yuki@x".into());
        let t = Timeline::open(&home, &conv).unwrap();
        let answered = yuki_says(&t, "<46@x>", "as a test can you run cargo --version");
        advance_rows_cursor(&home, &conv, answered);
        yuki_says(&t, "<48@x>", "and then cargo metadata in the vilago repo?");
        let driving = yuki_says(&t, "<49@x>", "can you also clone deltachat-core-rust");

        let (earlier, to) = rows_earlier(&home, &conv, &who(), "<49@x>");
        let earlier = earlier.expect("the burst's first message must be handed to the rows step");
        assert!(
            earlier.contains("and then cargo metadata in the vilago repo?"),
            "{earlier}"
        );
        assert!(earlier.contains("Yuki "), "said by whom: {earlier}");
        assert!(
            !earlier.contains("cargo --version"),
            "already read for rows: {earlier}"
        );
        assert!(
            !earlier.contains("deltachat-core-rust"),
            "that is the message itself: {earlier}"
        );
        assert_eq!(to, Some(driving));

        // And it reaches the prompt, in its own section, above the message.
        let asked = rows_prompt_for_message("j2", "", Some(&earlier), &[], &[], "clone it");
        let at = asked.find("cargo metadata").expect("in the prompt");
        assert!(at < asked.find("What was said:").unwrap(), "{asked}");
    }

    /// **Who said the earlier lines** (#688): the people the rows step is
    /// shown before its message, each with the key that signed, and not the
    /// lines already read nor the message itself.
    #[test]
    fn the_rows_step_knows_who_said_its_earlier_lines() {
        let home = scratch();
        let conv = ConvId("room".into());
        let t = Timeline::open(&home, &conv).unwrap();
        let read = yuki_says(&t, "<1@x>", "already read");
        advance_rows_cursor(&home, &conv, read);
        t.append(
            Actor::Person {
                address: "mia@x".into(),
                key: Some("MIAKEY".into()),
            },
            None,
            EventKind::Said {
                parts: vec![Part::text("and a poster for the bake sale")],
                msg: Some(MsgRef {
                    rfc724: "<2@x>".into(),
                    seen_at: ChatKey::new(vilago_core::AccountId(1), 7),
                    local_id: 2,
                }),
                via: None,
            },
        )
        .unwrap();
        yuki_says(&t, "<3@x>", "thanks");
        assert_eq!(
            earlier_senders(&home, &conv, "<3@x>"),
            vec![(Some("MIAKEY".to_string()), "mia@x".to_string())]
        );
        assert!(
            earlier_senders(&home, &conv, "<9@x>").is_empty(),
            "no such message"
        );
    }

    /// Without a cursor the step would read the whole conversation and raise
    /// rows for work handled weeks ago; it starts at this message instead.
    #[test]
    fn no_cursor_yet_reads_nothing_earlier_and_starts_here() {
        let home = scratch();
        let conv = ConvId("room".into());
        let t = Timeline::open(&home, &conv).unwrap();
        yuki_says(&t, "<1@x>", "an old request, long since done");
        let driving = yuki_says(&t, "<2@x>", "hello");
        let (earlier, to) = rows_earlier(&home, &conv, &who(), "<2@x>");
        assert_eq!(earlier, None);
        assert_eq!(to, Some(driving));
    }

    #[test]
    fn once_read_a_message_is_not_handed_over_again() {
        let home = scratch();
        let conv = ConvId("room".into());
        let t = Timeline::open(&home, &conv).unwrap();
        yuki_says(&t, "<1@x>", "first");
        yuki_says(&t, "<2@x>", "burst one");
        let d = yuki_says(&t, "<3@x>", "burst two");
        advance_rows_cursor(&home, &conv, 1);
        assert!(rows_earlier(&home, &conv, &who(), "<3@x>").0.is_some());
        advance_rows_cursor(&home, &conv, d);
        yuki_says(&t, "<4@x>", "next");
        assert_eq!(rows_earlier(&home, &conv, &who(), "<4@x>").0, None);
    }

    #[test]
    fn the_cursor_never_moves_back() {
        let home = scratch();
        let conv = ConvId("room".into());
        advance_rows_cursor(&home, &conv, 49);
        advance_rows_cursor(&home, &conv, 40);
        assert_eq!(rows_cursor(&home, &conv).load(), 49);
    }

    /// A walk with no message -- a fired job -- has nothing to anchor on, and
    /// must neither read earlier lines nor move the cursor.
    #[test]
    fn a_walk_with_no_message_reads_nothing_and_moves_nothing() {
        let home = scratch();
        let conv = ConvId("room".into());
        let t = Timeline::open(&home, &conv).unwrap();
        yuki_says(&t, "<1@x>", "something");
        assert_eq!(rows_earlier(&home, &conv, &who(), ""), (None, None));
    }

    /// **Showing a file that already exists is not work, and it is shown in
    /// the reviewer** (#2035): the rows step says the reply puts it there with
    /// `send_for_review`, and sends a download only when it was asked for or
    /// for what the reviewer can't show.
    #[test]
    fn showing_an_existing_file_is_the_reviewers_and_raises_nothing() {
        let p = rows_prompt_for_message("j2", "", None, &[], &[], "show me the list");
        assert!(
            p.contains("the reply puts it in the chat's reviewer with `send_for_review`"),
            "{p}"
        );
        assert!(
            p.contains("`send_file` only when they asked for the file itself"),
            "{p}"
        );
        assert!(
            !p.contains("the reply sends it with `send_file`"),
            "no longer the download by default: {p}"
        );
        assert!(p.contains("Raise nothing for sending it"), "{p}");
    }

    /// With nothing earlier the prompt is the one that ran before #293, byte
    /// for byte: no empty section, no changed wording.
    #[test]
    fn with_nothing_earlier_the_prompt_has_no_earlier_section() {
        let p =
            rows_prompt_for_message("j2", "Nothing is on the board yet.\n", None, &[], &[], "hi");
        assert!(!p.contains("Said here before it"), "{p}");
        assert!(
            p.contains(
                "Already on the board:\nNothing is on the board yet.\n\n\nWhat was said:\nhi\n"
            ),
            "{p}"
        );
    }

    // The call site -- that `raise_the_rows` hands the step these lines and
    // moves the cursor only once it ran -- is run for real in
    // `hermetic::what_reaches_the_room`.
    /// **The catch-up lines read narrowly are the ones read from everything**
    /// (#1043 PR 3): what the rows step and a stored conversation are shown,
    /// over many ranges, for an agent and for none; and the message a step is
    /// about, found by its id as [`driving_seq`] found it in everything.
    #[test]
    fn the_catch_up_lines_read_narrowly_are_the_ones_read_from_everything() {
        use vilago_core::test_support::{synthetic_timeline, write_timeline, Mix};
        let home = vilago_core::test_support::scratch("rows-narrow");
        write_timeline(
            &home,
            "narrow",
            &synthetic_timeline("narrow", 1200, 9, Mix::default()),
            false,
        );
        let tl = Timeline::open(&home, &ConvId("narrow".into())).unwrap();
        let all = tl.read_all().unwrap();
        let j1 = vilago_core::InstanceKey::new("yuki", "j1");
        for (after, before) in [(0, 1201), (5, 80), (600, 640), (1100, 1199)] {
            let narrow = tl.for_catch_up(after, before).unwrap();
            for me in [None, Some(&j1)] {
                assert_eq!(
                    catch_up_lines(&who(), &narrow, after, before, me),
                    catch_up_lines(&who(), &all, after, before, me),
                    "({after}, {before}) for {me:?}"
                );
            }
        }
        let ids: Vec<String> = all
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::Said { msg: Some(m), .. } => Some(m.rfc724.clone()),
                _ => None,
            })
            .collect();
        assert!(ids.len() > 50);
        for id in ids
            .iter()
            .step_by(5)
            .map(String::as_str)
            .chain(["", "nobody@x"])
        {
            assert_eq!(tl.said_seq(id).unwrap(), driving_seq(&all, id), "{id}");
        }
    }

    /// **A catch-up read that failed keeps the rows cursor** (#1043 PR 3's
    /// review, M1): the step is handed nothing from before its message, so the
    /// cursor mustn't move past the burst's earlier messages, or work asked for
    /// in them is never raised (#293). A failed whole read did the same.
    #[test]
    fn a_catch_up_read_that_failed_keeps_the_rows_cursor() {
        let failed = Err(anyhow::anyhow!("database disk image is malformed"));
        assert_eq!(super::earlier_from(failed, &who(), 3, 9), (None, None));
    }
}

/// **The rows step runs as the least of the people it is shown** (#688).
#[cfg(test)]
mod named_for_a_visitor {
    use super::*;

    /// Ann's lines alone, hers; with Yuki's among them, nobody's by name; a
    /// line with no key isn't known to be hers.
    #[test]
    fn a_rows_step_names_the_visitor_only_for_her_own_lines() {
        let ann = vilago_core::AskedBy {
            key: "AAAA 1111".into(),
            name: "Ann".into(),
        };
        let hers = (Some("aaaa1111".to_string()), "ann@x".to_string());
        let yukis = (Some("BBBB2222".to_string()), "yuki@x".to_string());
        let keyless = (None, "ann@x".to_string());
        assert_eq!(named_for(Some(&ann), &[]), Some(ann.clone()));
        assert_eq!(
            named_for(Some(&ann), std::slice::from_ref(&hers)),
            Some(ann.clone())
        );
        assert_eq!(named_for(Some(&ann), &[hers.clone(), yukis]), None);
        assert_eq!(named_for(Some(&ann), &[keyless]), None);
        assert_eq!(named_for(None, &[hers]), None);
    }
}

#[cfg(test)]
mod least_authority {
    use super::*;

    const YUKI: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const MIA: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";

    fn reg() -> vilago_core::Humans {
        vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .key(YUKI)
            .agent("j1")
            .person("mia")
            .key(MIA)
            .build()
    }

    fn line(key: &str, addr: &str) -> (Option<String>, String) {
        (Some(key.into()), addr.into())
    }

    #[test]
    fn an_earlier_line_of_mias_makes_the_rows_step_hers() {
        let (r, j1) = (reg(), InstanceKey::new("yuki", "j1"));
        assert_eq!(
            least_requester(&Requester::Owner, &[line(YUKI, "yuki@x")], &r, &j1),
            Requester::Owner,
            "only Yuki's lines"
        );
        let hers = least_requester(
            &Requester::Owner,
            &[line(YUKI, "yuki@x"), line(MIA, "mia@x")],
            &r,
            &j1,
        );
        assert_eq!(
            hers,
            Requester::Other {
                address: "mia@x".into(),
                party: Some(vilago_core::Party::Human {
                    human: vilago_core::HumanId("mia".into()),
                }),
            }
        );
        let strangers = least_requester(
            &Requester::Owner,
            &[line("C".repeat(40).as_str(), "eve@x")],
            &r,
            &j1,
        );
        assert!(
            matches!(strangers, Requester::Other { party: None, .. }),
            "{strangers:?}"
        );
        // The message itself from Mia: hers, whatever came before it.
        assert_eq!(
            least_requester(&hers, &[line(YUKI, "yuki@x")], &r, &j1),
            hers
        );
    }
}

#[cfg(test)]
mod a_note_and_its_topic {

    /// **The exact text that reached the room's docs on the first live call.**
    /// j1, on `deepseek/deepseek-v4.1-flash`, answered the note request by
    /// trying to call `room_tasks` and emitting DeepSeek's markup as literal
    /// text. The adapter had offered no tools, so nothing parsed it -- it was
    /// just a string, and it was written to a file as the record of the call.
    #[test]
    fn a_note_that_is_really_a_tool_call_is_refused() {
        let shipped = "I'll check the board, then write the note.\n\n\
                       <\u{ff5c}DSML\u{ff5c} calls>\n\
                       <\u{ff5c}DSML\u{ff5c} invoke name=\"room_tasks\">\n\
                       </\u{ff5c}DSML\u{ff5c} invoke>\n\
                       </\u{ff5c}DSML\u{ff5c} calls>";
        assert_eq!(crate::rows::tool_markup(shipped), Some("DeepSeek"));
    }

    /// Every provider in the list, because the note is written by whichever
    /// model the agent runs on and the install can point at any of them.
    #[test]
    fn tool_markup_is_recognised_for_each_provider_it_names() {
        for (text, want) in [
            ("<function_calls>\n<invoke name=\"x\">", "Anthropic"),
            ("<tool_call>{\"name\": \"x\"}</tool_call>", "Qwen or Hermes"),
            ("<|python_tag|>x.call()", "Llama"),
        ] {
            assert_eq!(crate::rows::tool_markup(text), Some(want), "{text:?}");
        }
    }

    /// **A real note must not trip it.** A guard that rejects ordinary prose is
    /// worse than no guard: it turns every note into a missing note, and the
    /// failure is silent either way.
    #[test]
    fn an_ordinary_note_is_not_mistaken_for_a_tool_call() {
        let note = "11:06 — Yuki asked whether anything was on the board.\n\
                    11:06 — j1 checked and said nothing was assigned to it; t209 \
                    is closed.\n\
                    11:07 — Yuki said the missing filesystem access was `a big \
                    gap` and would fix it offline.";
        assert_eq!(crate::rows::tool_markup(note), None, "{note}");
        // Including prose that talks ABOUT tools, which a note of this call
        // legitimately would.
        assert_eq!(
            crate::rows::tool_markup("j1 said it has no tools to list files, only room_tasks."),
            None
        );
    }

    /// **The topic names the file and is taken out of the body**, so the note
    /// does not open with a line addressed to the harness.
    #[test]
    fn the_topic_line_names_the_file_and_leaves_the_note() {
        let (topic, body) = crate::rows::topic_and_body(
            "Topic: asteroids webxdc game\n\n17:15 — Yuki asked for an Asteroids game.",
        );
        assert_eq!(topic.as_deref(), Some("asteroids webxdc game"));
        assert!(body.starts_with("17:15"), "{body:?}");
        assert!(!body.contains("Topic:"), "{body:?}");
    }

    /// A note with no topic line is still a note. Refusing to write it would
    /// lose the record of a call over a naming convention.
    #[test]
    fn a_note_without_a_topic_line_is_still_a_note() {
        let (topic, body) =
            crate::rows::topic_and_body("17:15 — Yuki asked for an Asteroids game.");
        assert_eq!(topic, None);
        assert_eq!(body, "17:15 — Yuki asked for an Asteroids game.");
        // And an empty topic is no topic, rather than an empty filename.
        assert_eq!(crate::rows::topic_and_body("Topic:   \nthe note").0, None);
    }

    /// **A topic cannot write outside the calls folder.** The model chooses
    /// this string and it becomes part of a path; `/` is the one character
    /// that turns a filename into a location.
    #[test]
    fn a_topic_cannot_escape_the_folder_it_names() {
        assert_eq!(
            crate::rows::topic_as_filename("../../etc/passwd"),
            "..-..-etc-passwd"
        );
        assert!(!crate::rows::topic_as_filename("a/b").contains('/'));
        assert!(!crate::rows::topic_as_filename("a\\b").contains('\\'));
    }

    /// Asked for six words, a model sometimes writes a sentence. Newlines and
    /// runs of space make a listing unreadable; the bound keeps the name a name.
    #[test]
    fn a_topic_that_is_really_a_sentence_is_cut_to_a_name() {
        let long = crate::rows::topic_as_filename(&"the deploy checklist ".repeat(20));
        assert!(long.chars().count() <= 60, "{long:?}");
        assert!(!long.ends_with(' '), "{long:?}");
        assert_eq!(
            crate::rows::topic_as_filename("two\nlines  here"),
            "two lines here"
        );
    }
}

#[cfg(test)]
mod built_on_the_jottings {
    use crate::rows::{note_prompt_for, rows_prompt_for, CallRecord};
    use vilago_tools::{Jot, JotKind};

    fn la() -> vilago_core::Wall {
        vilago_core::Wall::Person(vilago_core::parse_zone("America/Los_Angeles").unwrap())
    }

    fn at(hms: &str) -> u64 {
        chrono::DateTime::parse_from_rfc3339(&format!("2026-11-14T{hms}Z"))
            .unwrap()
            .timestamp() as u64
    }

    /// **A note is built on the call's jottings, then how it ended, then
    /// what was said** (#1882 §2), each jotting with its time in the
    /// person's zone. With neither, it's the prompt notes had before them,
    /// only added to.
    #[test]
    fn a_note_is_built_on_the_jottings_and_the_ending() {
        let lines = "15:06:00  Yuki: about the feed\n";
        let plain = note_prompt_for(lines, &CallRecord::default(), la());
        assert!(
            plain.ends_with("and nothing else.\n\n15:06:00  Yuki: about the feed\n"),
            "{plain}"
        );
        assert!(!plain.contains("jotted") && !plain.contains("How the call ended"));
        let call = CallRecord {
            jots: vec![Jot {
                at: at("23:06:30"),
                kind: JotKind::Fact,
                text: "The podcast is Owl Hours.".into(),
                who: None,
                task: None,
            }],
            ended: Some("the caller hung up".into()),
            read_others: false,
        };
        let full = note_prompt_for(lines, &call, la());
        let jot = full
            .find("15:06:30  fact: The podcast is Owl Hours.")
            .expect("the jotting, in Yuki's zone");
        let ended = full
            .find("How the call ended: the caller hung up.")
            .expect("how it ended");
        let said = full.find("15:06:00  Yuki: about the feed").unwrap();
        assert!(jot < ended && ended < said, "{full}");
        assert!(
            full.contains("the jotting was confirmed on the call"),
            "{full}"
        );
        assert!(
            full.starts_with(&plain[..plain.len() - lines.len()]),
            "only added to: {full}"
        );
    }

    /// **The rows start from the jottings marked agreed or asked** (#1882
    /// §3), when there are any, and the prompt is as it was when there
    /// aren't.
    #[test]
    fn the_rows_prompt_starts_from_the_jottings() {
        let jotted = "15:06:20  agreed (me): Plan the feed.\n";
        let asked = rows_prompt_for("pa", "Nothing is on the board yet.\n", jotted, "x\n");
        assert!(
            asked.contains(&format!(
                "jotted these down as agreed or asked for:\n{jotted}"
            )),
            "{asked}"
        );
        assert!(
            asked.contains("only where what was said, below, bears it out"),
            "{asked}"
        );
        assert!(asked.contains("Assign every row to yourself"), "{asked}");
        let plain = rows_prompt_for("pa", "Nothing is on the board yet.\n", "", "x\n");
        assert!(!plain.contains("jotted"), "{plain}");
        assert_eq!(
            asked.replace(
                &asked[asked.find("While the call").unwrap()..asked.find("Nothing is on").unwrap()],
                ""
            ),
            plain
        );
    }
}

#[cfg(test)]
mod the_rows_prompt {
    use crate::general_tests::fixtures::a_row;

    /// **The agent that answered the phone owns what it promised.**
    /// MEASURED 2026-09-19: Yuki called pa, pa said "I'll put that on the board
    /// after we hang up" and "I'll take care of it after the call", and then
    /// its rows turn assigned both rows to j1. Yuki's report: "PA isn't taking
    /// up those tasks." The rows existed, on the right board, for the wrong
    /// agent -- and j1 had no idea it had been promised to anybody.
    ///
    /// The prompt is the only lever here, because `assign_task` deliberately
    /// allows any addressee (a call CAN legitimately hand work over, if that is
    /// what was agreed out loud). So this asserts the instruction is present
    /// and names the agent, which is what a later edit would drop.
    #[test]
    fn the_rows_prompt_tells_the_agent_to_keep_the_work() {
        let asked =
            crate::rows::rows_prompt_for("pa", "Nothing is on the board yet.\n", "", "17:56 — x\n");
        assert!(asked.contains("Assign every row to yourself"), "{asked}");
        assert!(
            asked.contains("to: \"pa\""),
            "it has to name the serial the tool takes: {asked}"
        );
        assert!(
            asked.contains("explicitly agreed somebody else"),
            "handing work over stays possible when the call agreed it: {asked}"
        );
        // And the transcript and board still reach it.
        assert!(asked.contains("17:56 — x"), "{asked}");
        assert!(asked.contains("Nothing is on the board yet"), "{asked}");
    }
    /// **A file the reply sent is not work, and the step is told which**
    /// (#1056): the rule is always there, and the fact only when the reply
    /// sent something.
    #[test]
    fn the_rows_step_is_told_a_file_sent_in_the_reply_is_not_work() {
        let sent = ["baseball-duel.xdc".to_string(), "notes.md".to_string()];
        let told = crate::rows::rows_prompt_for_message(
            "j5",
            "Nothing is on the board yet.\n",
            None,
            &sent,
            &[],
            "Can you send me the app?",
        );
        assert!(
            told.contains(
                "Already done in the reply: it sent `baseball-duel.xdc`, `notes.md`. Raise \
                 nothing for sending it."
            ),
            "{told}"
        );
        let plain = crate::rows::rows_prompt_for_message(
            "j5",
            "Nothing is on the board yet.\n",
            None,
            &[],
            &[],
            "Can you send me the app?",
        );
        assert!(!plain.contains("Already done in the reply"), "{plain}");
        assert!(
            plain.contains("Sending a file that already exists is not work either"),
            "the rule is there with no fact: {plain}"
        );
    }

    /// **A call the reply asked for is not work, and the step is told which**
    /// (#1118): the rule is always there, and the fact only when the reply
    /// asked for one.
    #[test]
    fn the_rows_step_is_told_a_call_asked_for_in_the_reply_is_not_work() {
        let rung = [crate::rows::Rung {
            person: "Yuki".into(),
            about: "the green build".into(),
            call: 4,
        }];
        let told = crate::rows::rows_prompt_for_message(
            "j5",
            "Nothing is on the board yet.\n",
            None,
            &[],
            &rung,
            "Can you call me when it's green?",
        );
        assert!(
            told.contains(
                "Already done in the reply: it asked to ring Yuki about the green build \
                 (call #4). Raise nothing for the call."
            ),
            "{told}"
        );
        let plain = crate::rows::rows_prompt_for_message(
            "j5",
            "Nothing is on the board yet.\n",
            None,
            &[],
            &[],
            "Can you call me?",
        );
        assert!(!plain.contains("Already done in the reply"), "{plain}");
        assert!(
            plain.contains(
                "**Asking to be rung is not work either:** the reply asks for the call with \
                 `call_person`"
            ),
            "the rule is there with no fact: {plain}"
        );
        assert!(
            plain
                .contains("Work to be done before it, or that it is to report on, is still a row."),
            "building the thing the call reports on is still work: {plain}"
        );
    }

    /// **The extractor is not told the harness thinks there is work.**
    ///
    /// It used to be, truthfully: `Reading::work` gated the turn, so reaching
    /// it meant the reading had said so. #185 removed the gate and left the
    /// sentence, which then ran on every routed round -- including the ones
    /// where the reading said `work: false`.
    ///
    /// That is a false premise handed to an agent that is deciding whether to
    /// raise a row, and it primes the answer this eval exists to catch: an
    /// agent once gave itself a board row to tell a joke, took a 17.8s work
    /// turn, and closed it. Found in the log the first time the change ran in
    /// a room.
    #[test]
    fn the_rows_prompt_claims_no_opinion_the_harness_does_not_have() {
        let asked = crate::rows::rows_prompt_for_message(
            "j5",
            "Nothing is on the board yet.\n",
            None,
            &[],
            &[],
            "hi",
        );
        assert!(
            !asked.contains("read it as carrying work"),
            "the prompt tells the agent the harness found work, on a turn that \
             now runs whatever the reading said: {asked}"
        );
        assert!(
            asked.contains("is what you are being asked"),
            "the prompt has to put the question, not answer it: {asked}"
        );
        // The counterweight has to survive too -- it is the only thing left
        // pushing back on a row nobody asked for.
        assert!(
            asked.contains("Raise nothing if there is nothing to do"),
            "{asked}"
        );
    }

    /// A raised id with no matching row renders nothing rather than a
    /// half-line. It should not happen; if it does, the note must not invent a
    /// description for a row it cannot read.
    #[test]
    fn a_raised_row_that_cannot_be_read_is_left_out() {
        let s = crate::rows::rows_raised_section(
            &[vilago_core::TaskId("t404".into())],
            &[],
            &vilago_core::Humans::default(),
        );
        assert_eq!(s, "");
    }

    /// A call that agreed nothing adds no section at all, rather than a heading
    /// with nothing under it -- which would read as "the call produced nothing"
    /// where the truth is "nothing was agreed".
    #[test]
    fn a_call_that_raised_nothing_gets_no_action_items_heading() {
        let rows = vec![a_row("t1", "the old thing", vilago_core::State::Claimed)];
        // Nothing raised, though the board is not empty.
        assert_eq!(
            crate::rows::rows_raised_section(&[], &rows, &vilago_core::Humans::default()),
            ""
        );
        assert_eq!(
            crate::rows::rows_raised_section(&[], &[], &vilago_core::Humans::default()),
            ""
        );
    }

    /// **Closed rows are not offered back to the rows turn.** It is told what
    /// not to raise again; a finished row is not a reason to withhold a new
    /// one, and listing every closed row would grow without bound.
    #[test]
    fn the_rows_turn_is_told_what_is_open_and_not_what_is_done() {
        let rows = vec![
            a_row("t1", "still going", vilago_core::State::Claimed),
            a_row("t2", "long finished", vilago_core::State::Closed),
        ];
        let s = crate::rows::rows_already_there(&rows, &vilago_core::Humans::default());
        assert!(s.contains("#t1"), "{s}");
        assert!(
            !s.contains("#t2"),
            "a closed row is not a duplicate risk: {s}"
        );
        assert!(s.contains("Do NOT raise any of these again"), "{s}");
    }

    /// An empty board says so in words. Handing the model a bare heading with
    /// nothing under it invites it to treat the absence as an error.
    #[test]
    fn an_empty_board_is_stated_rather_than_left_blank() {
        let s = crate::rows::rows_already_there(&[], &vilago_core::Humans::default());
        assert!(s.contains("Nothing is on the board"), "{s}");
    }
}

/// **The board a rows or call prompt is shown** (#1022, deploy reviewing
/// #1032): the rows touched in `conv` that its agent may see there
/// ([`vilago_core::may_see`]), under every name the chat has had (#572). Its
/// person's own rows that only moved here are its to see, not this room's to
/// be shown.
pub(crate) fn room_board(
    home: &Path,
    key: &InstanceKey,
    conv: &ConvId,
    names: &vilago_core::Humans,
) -> Vec<vilago_core::Row> {
    let here: std::collections::BTreeSet<ConvId> = [conv.clone()].into();
    let me = vilago_core::Party::Agent {
        instance: key.clone(),
    };
    vilago_core::Tasks::open(home)
        .and_then(|t| {
            t.view(&vilago_core::Viewer::Agent {
                key,
                member_of: &here,
                names,
                here: Some(conv),
            })
        })
        .map(|v| v.board_in(conv, names))
        .unwrap_or_default()
        .into_iter()
        .filter(|r| vilago_core::may_see(r, &me, &here, names))
        .collect()
}

/// **The board a rows or call prompt is shown** (#1022, deploy reviewing
/// #1032): the room's rows its agent may see there, never its person's own
/// rows that merely moved here.
#[cfg(test)]
mod a_rooms_board {
    use super::room_board;
    use vilago_core::{ConvId, InstanceKey, Party, Pointer, TaskAct, Verb};

    #[test]
    fn a_rooms_board_leaves_out_its_persons_own_rows() {
        let home = vilago_core::test_support::scratch("room-board");
        let names = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .agent("j2")
            .build();
        let t = vilago_core::Tasks::open(&home).unwrap();
        let crew = ConvId("crew".into());
        let j2 = Party::Agent {
            instance: InstanceKey::new("yuki", "j2"),
        };
        let seat = names.seat_of(&InstanceKey::new("yuki", "j2")).unwrap();
        let own = t
            .create(vilago_core::NewRow {
                conv: seat.clone(),
                by: Some(j2.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("own").unwrap(),
                to: j2.clone(),
                ..Default::default()
            })
            .unwrap();
        t.append(&own.id, &crew, Some(j2.clone()), TaskAct::Claimed)
            .unwrap();
        let here = t
            .create(vilago_core::NewRow {
                conv: crew.clone(),
                by: Some(j2.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("here").unwrap(),
                to: j2,
                ..Default::default()
            })
            .unwrap();
        let board = room_board(&home, &InstanceKey::new("yuki", "j1"), &crew, &names);
        let ids: Vec<_> = board.iter().map(|r| r.id.clone()).collect();
        assert_eq!(ids, [here.id]);
    }
}
