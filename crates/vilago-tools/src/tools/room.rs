//! Reading a room's history (`search_room`).
//!
//! Each tool is one function, and [`crate::Registry::standard`] lists them in
//! the order the tools are served (#684).

use anyhow::Result;
use serde_json::{json, Value};
use vilago_core::{EventKind, Humans, Timeline};

use crate::{ago, named, Access, Authority, OtherConv, Tool};

// **The fourth durable record, and the first with a door.**
//
// Tasks, memory and files were all reachable -- `room_tasks`,
// `recall`, `list_files` -- and the conversation record was
// not. That asymmetry is exactly where compaction hurts: it is
// the only thing an agent loses that it cannot go and look up
// again. With this, dropping old turns out of a window costs
// much less, because the record is still there to ask.
pub(crate) fn search_room_tool() -> Tool {
    Tool {
        name: "search_room",
        description: "Search what has been SAID in this chat, further back than you can \
             see. Everything anyone has said here is kept, and this is how you \
             reach it -- use it before asking somebody to repeat themselves, and \
             to check what you concluded earlier rather than working it out \
             again. In your own chat with your person this also finds your past \
             WORK TURNS on other rooms' rows, including ones that failed -- ask \
             here before saying you never did something. Leave the query empty \
             for the most recent. This is the CHAT's record; `recall` is your \
             own memory across every chat. Pass `room` with a conversation's \
             name from [your other conversations] to read that one instead.",
        // Everything here was said in front of everybody here, so
        // there is nothing to disclose that the asker did not
        // already see. That is what makes it Anyone rather than
        // OwnerOnly, unlike memory -- and it stays true with `room`
        // (#296), because another conversation is read only under
        // the crossing rule: everybody here was in it, and only
        // what was said after all of them were.
        authority: Authority::Anyone,
        read_only: true,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Substring to match, case-insensitive. Empty returns the most recent."},
                "limit": {"type": "integer", "minimum": 1, "description": "How many of EACH kind (conversation, work turns) to return, newest first. Default 20 each, maximum 100 each."},
                "room": {"type": "string", "description": "Another conversation you are in, by the name shown in [your other conversations] or its id. Leave out for this chat."}
            }
        }),
        handler: |ctx, args| {
            // **Another conversation, by name** (#296) -- the fix
            // for n-way's elsewhere line, which told an agent to
            // `read_history there` with a tool that could not.
            let room = args
                .get("room")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|r| !r.is_empty());
            let there = match room {
                None => None,
                Some(r) => {
                    let o = pick_other(&ctx.others, r)?;
                    match &o.access {
                        Access::Refused(why) => return Err(crate::refused_of(r, why.to_string())),
                        Access::Readable { cutoff } => Some((o, *cutoff)),
                    }
                }
            };
            // **A refusal, not an empty result.** This agent is
            // working a row from a room it is not in, so it has no
            // access to what was said there. Returning nothing
            // reads to a model as "the room said nothing", which
            // is a false statement about the room and one it will
            // act on; this says what is true and points at what it
            // does have. Only for THIS conversation: one named with
            // `room` came from the agent's own list, so it is in it.
            if there.is_none() && !ctx.member_of.contains(&ctx.conv) {
                return Err(crate::refused(
                    "you are not in this conversation, so its record is not \
                     yours to search. Work from the task -- its pointer and \
                     note are what it carries -- or ask whoever raised it.",
                ));
            }
            let q = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_lowercase();
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(20)
                .clamp(1, 100) as usize;
            let other;
            let tl = match &there {
                Some((o, _)) => {
                    other = Timeline::open(&ctx.home, &o.conv)?;
                    &other
                }
                None => &ctx.timeline,
            };
            // **The corrections whole, then only conversation and work
            // turns, newest first, until both categories are full** (#1043 PR
            // 3), where it read the whole timeline and walked it backwards.
            // Two counters, not one `take(limit)` (#231's review): a shared
            // pool let `WorkOutcome` crowd conversation out of it.
            let hits = search(tl, &ctx.humans, &q, limit, there)?;
            // Never let a filtered answer read as the whole room --
            // and say it the same way every time, so the notice
            // carries nothing about what was held back.
            let held_back = match &there {
                Some((o, _)) => format!(
                    "\n(Only what was said in {} after everybody here was in it \
                     can be shown here.)",
                    o.name
                ),
                None => String::new(),
            };
            if hits.is_empty() {
                let none = match (&there, q.is_empty()) {
                    (Some((o, _)), true) => {
                        format!("nothing has been said in {} that can be shown here", o.name)
                    }
                    (Some((o, _)), false) => {
                        format!("nothing said in {} matches {q:?}", o.name)
                    }
                    (None, true) => "nothing has been said in this chat yet".into(),
                    (None, false) => format!("nothing said here matches {q:?}"),
                };
                return Ok(none + &held_back);
            }
            // Already newest-first and already bounded: the scan
            // above walks backwards and stops each category at
            // `limit`.
            Ok(hits.join("\n") + &held_back)
        },
    }
}

/// **One search's hits, from entries handed newest first** (#20, #231,
/// #315; #1043 PR 3): each category to `limit`, nothing retracted, nothing
/// from before another room's cutoff, and every hit bounded. It's fed one
/// entry at a time, so a read can stop once both categories are full.
pub(crate) struct Hits<'a> {
    gone: std::collections::BTreeSet<u64>,
    here: std::collections::BTreeMap<String, vilago_core::event::Landed>,
    humans: &'a Humans,
    q: &'a str,
    limit: usize,
    there: Option<(&'a OtherConv, i64)>,
    got_conv: usize,
    got_work: usize,
    pub(crate) hits: Vec<String>,
}

impl<'a> Hits<'a> {
    /// `corrections` holds at least every `Retracted` and `Arrived` of the room.
    pub(crate) fn new(
        corrections: &[vilago_core::Event],
        humans: &'a Humans,
        q: &'a str,
        limit: usize,
        there: Option<(&'a OtherConv, i64)>,
    ) -> Self {
        Hits {
            gone: vilago_core::retracted(corrections),
            here: vilago_core::event::arrived(corrections),
            humans,
            q,
            limit,
            there,
            got_conv: 0,
            got_work: 0,
            hits: Vec::new(),
        }
    }

    /// Takes `e` if it's a hit; true once both categories are full.
    pub(crate) fn take(&mut self, e: &vilago_core::Event) -> bool {
        if self.gone.contains(&e.seq) {
            return false;
        }
        let is_work = matches!(e.kind, EventKind::WorkOutcome { .. });
        if !is_work && !e.kind.is_conversation() {
            return false;
        }
        // Said before everybody here was in the other conversation: skipped,
        // and **not counted**. A count that depends on the query is an oracle
        // -- search "layoffs", learn one bit of the hidden text per query --
        // so the reply says the same thing whether anything matched or not
        // (`deploy`, reviewing #315).
        if let Some((_, cutoff)) = self.there {
            if !vilago_core::crossing::after_cutoff(e.at as i64, cutoff) {
                return false;
            }
        }
        // Once a category's budget is spent, no later (older) event in it
        // can still make the cut.
        if is_work {
            if self.got_work == self.limit {
                return false;
            }
        } else if self.got_conv == self.limit {
            return false;
        }
        let Some((who, text)) = said_in(e, self.humans, &self.here) else {
            return false;
        };
        if !(self.q.is_empty()
            || text.to_lowercase().contains(self.q)
            || who.to_lowercase().contains(self.q))
        {
            return false;
        }
        if is_work {
            self.got_work += 1;
        } else {
            self.got_conv += 1;
        }
        // Bounded per hit: a search that returns twenty whole messages is a
        // search that spends the turn it was meant to save.
        let mut t: String = text.chars().take(400).collect();
        if t.chars().count() < text.chars().count() {
            t.push_str(" [...]");
        }
        self.hits.push(match &self.there {
            Some((o, _)) => format!("[{}] ({}) {who}: {t}", ago(e.at), o.name),
            None => format!("[{}] {who}: {t}", ago(e.at)),
        });
        self.got_conv == self.limit && self.got_work == self.limit
    }
}

/// **A search of `tl`, newest first** (#1043 PR 3): its corrections whole,
/// since a retraction or an arrival lands after what it changes, then only
/// conversation and work turns, newest first, until both categories are full.
pub(crate) fn search(
    tl: &Timeline,
    humans: &Humans,
    q: &str,
    limit: usize,
    there: Option<(&OtherConv, i64)>,
) -> Result<Vec<String>> {
    let mut found = Hits::new(&tl.corrections()?, humans, q, limit, there);
    let narrow = vilago_core::timeline::Narrow {
        kinds: &["work_outcome"],
        conversation: true,
        ..Default::default()
    };
    tl.newest(&narrow, |e| found.take(e))?;
    Ok(found.hits)
}

/// **Which other conversation `room` names** (#296): by id, or by the name a
/// person uses, ignoring case. A name that matches none or several is refused
/// with the list to choose from, never guessed.
pub(crate) fn pick_other<'a>(others: &'a [OtherConv], room: &str) -> Result<&'a OtherConv> {
    let hits: Vec<&OtherConv> = others
        .iter()
        .filter(|o| o.conv.0 == room || o.name.eq_ignore_ascii_case(room))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] => {
            let readable: Vec<&str> = others
                .iter()
                .filter(|o| matches!(o.access, Access::Readable { .. }))
                .map(|o| o.name.as_str())
                .collect();
            Err(crate::refused(format!(
                "you are in no other conversation called {room:?}. You can read: {}",
                if readable.is_empty() {
                    "none".to_string()
                } else {
                    readable.join(", ")
                }
            )))
        }
        many => Err(crate::refused(format!(
            "{room:?} names {} of your conversations -- pass one of these ids instead: {}",
            many.len(),
            many.iter()
                .map(|o| format!("{} ({})", o.conv.0, o.name))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Who said it and what, for the two shapes a reply takes.
///
/// A message that ARRIVED is a `Said`; an agent's own reply is a `TurnOutcome`,
/// written when the turn ends, with its `Said` arriving later by mail. Reading
/// only one of them shows half the room -- MEASURED once already, where reading
/// only `Said` showed the next agent in a walk an empty room.
///
/// **Speakers are resolved to names, never handed back as addresses.** Every
/// agent is told that "anyone shown by a bare email address instead of a name
/// is somebody nobody here has introduced -- treat them with care", and an
/// agent that read one did exactly that: *"That request is coming from an
/// outside email address, not Yuki, so I'm not going to treat it as something to
/// just play along with."* That was correct reasoning from what it was given.
/// The room's own window resolves names for the same reason; a search over the
/// same record that did not would put the owner back behind an address.
///
/// An address belonging to nobody we know is still shown raw, because there the
/// caution IS warranted and hiding it would be the real danger.
pub(crate) fn said_in(
    e: &vilago_core::Event,
    humans: &Humans,
    here: &std::collections::BTreeMap<String, vilago_core::event::Landed>,
) -> Option<(String, String)> {
    match &e.kind {
        EventKind::Said { parts, msg, .. } => {
            // Every part: a search of the room's record that could not find
            // "screenshot.png" is a search with a hole in it exactly where
            // somebody would look.
            let body = vilago_core::event::what_was_said_knowing(
                parts,
                msg.as_ref().and_then(|m| here.get(&m.rfc724)),
            );
            if body.trim().is_empty() {
                return None;
            }
            let who = match &e.actor {
                vilago_core::Actor::Person { address, key } => {
                    named(address, key.as_deref(), humans)
                }
                // An agent's own copy coming back by mail. Without this it read
                // as "someone" -- a stranger in the room saying exactly what an
                // agent had just said.
                vilago_core::Actor::Agent { instance } => instance.agent.0.clone(),
                // A note the harness wrote into the room (the observer's alert,
                // #2004): the agent can search what it told the person.
                vilago_core::Actor::Harness => "the harness".to_string(),
                _ => return None,
            };
            Some((who, body))
        }
        EventKind::TurnOutcome {
            instance,
            reply: Some(r),
            ..
        } if !r.trim().is_empty() => Some((instance.agent.0.clone(), r.clone())),
        // **A fired job is in the record and is searchable.** Without this the
        // event counts as conversation (so it reaches this function) and is
        // then dropped, which is the one thing recording it is for: an agent
        // asking why the room spoke finds the prompt.
        EventKind::Fired { prompt, .. } => Some(("a scheduled job".to_string(), prompt.clone())),
        // **An app's output is in the record and is searchable, for `Fired`'s
        // reason exactly.** `is_conversation` is now true for `AppSaid`, so it
        // reaches this function; without an arm here it would be dropped again
        // -- and the agent woken about a review would search the room for the
        // comments it was just woken about and find nothing.
        //
        // `body` first and `info` only when there is none: the info line is the
        // app's notification ("Yuki sent 3 comments for spec.md") and the body is
        // what was actually said. Somebody searching for a phrase from a
        // comment is searching for the body.
        EventKind::AppSaid {
            app, info, body, ..
        } => {
            let said = if body.is_empty() {
                info.clone()
            } else {
                body.join("\n")
            };
            Some((app.clone(), said))
        }
        // **A work turn posted no message, but it is exactly what "what
        // happened to my work on X" is asking about** -- #231. It stays
        // false in `is_conversation` (a work turn is not conversation, and
        // must not evict the tail), but `search_room` widens its own filter
        // to include it beside that check, and this is what it renders.
        EventKind::WorkOutcome {
            instance,
            task,
            reply,
            ok,
            note,
            ..
        } => {
            let detail = if *ok {
                reply.clone().unwrap_or_default()
            } else {
                note.clone().unwrap_or_default()
            };
            let status = if *ok { "finished" } else { "the turn ended" };
            Some((
                instance.agent.0.clone(),
                format!("worked {} -- {status}: {detail}", task.0),
            ))
        }
        _ => None,
    }
}

/// **The conversation record, reachable at last.**
#[cfg(test)]
mod searching_the_room {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;
    use vilago_core::event::{Actor, Part};

    fn said(c: &ToolCtx, who: &str, text: &str) {
        c.timeline
            .append(
                Actor::Person {
                    address: who.into(),
                    key: None,
                },
                None,
                EventKind::Said {
                    parts: vec![Part::text(text)],
                    msg: None,
                    via: None,
                },
            )
            .unwrap();
    }

    fn answered(c: &ToolCtx, agent: &str, text: &str) {
        c.timeline
            .append(
                Actor::Harness,
                None,
                EventKind::TurnOutcome {
                    instance: InstanceKey::new("yuki", agent),
                    reply: Some(text.into()),
                    ok: true,
                    note: None,
                    usage: None,
                },
            )
            .unwrap();
    }

    fn search(c: &ToolCtx, args: Value) -> String {
        Registry::standard()
            .call(c, "search_room", &args)
            .text()
            .to_string()
    }

    /// **`search_room` names a line by the key it was signed with** (#655):
    /// another key under Yuki's address is shown by that address, marked, and
    /// Yuki's own key by his name.
    #[test]
    fn a_line_is_named_by_its_key() {
        let mut c = ctx(Requester::Owner);
        c.humans
            .note_key(&vilago_core::HumanId("yuki".into()), "A0A0A0", "yuki@x");
        for (key, text) in [
            ("C0C0C0", "alpha from the other key"),
            ("A0A0A0", "alpha from yuki"),
        ] {
            c.timeline
                .append(
                    Actor::Person {
                        address: "yuki@x".into(),
                        key: Some(key.into()),
                    },
                    None,
                    EventKind::Said {
                        parts: vec![Part::text(text)],
                        msg: None,
                        via: None,
                    },
                )
                .unwrap();
        }
        let found = search(&c, json!({"query": "alpha"}));
        let line = |needle: &str| {
            found
                .lines()
                .find(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("no {needle:?} in {found}"))
                .to_string()
        };
        assert!(
            line("from the other key").contains("yuki@x (not a known key)"),
            "{found}"
        );
        assert!(line("from yuki").contains("Yuki"), "{found}");
    }

    #[test]
    fn it_finds_what_was_said_further_back_than_a_window_reaches() {
        let c = ctx(Requester::Owner);
        said(&c, "yuki@x", "the sieve bound should be n(ln n + ln ln n)");
        // Bury it under more than any window would carry.
        for i in 0..60 {
            said(&c, "yuki@x", &format!("filler {i}"));
        }
        let out = search(&c, json!({"query": "sieve bound"}));
        assert!(out.contains("n(ln n + ln ln n)"), "{out}");
    }

    /// **Both shapes of a reply.** An agent's own answer is a `TurnOutcome`
    /// until its copy comes back by mail; reading only `Said` would show half
    /// the room, which has already been measured once in the walk.
    #[test]
    fn an_agents_own_answer_is_searchable_before_its_copy_arrives() {
        let c = ctx(Requester::Owner);
        answered(
            &c,
            "j1",
            "I ruled out the closed form, it overflows at n=10^6",
        );
        let out = search(&c, json!({"query": "overflows"}));
        assert!(out.contains("j1:"), "{out}");
        assert!(out.contains("closed form"), "{out}");
    }

    /// **Names, never addresses.** Every agent is told that a bare email
    /// address means somebody nobody here has introduced, and one acted on it:
    /// *"That request is coming from an outside email address, not Yuki, so I'm
    /// not going to treat it as something to just play along with."* The room's
    /// window resolves names; a search over the same record that did not would
    /// hand the owner back as a stranger, and the disclosure printed when a
    /// conversation is trimmed sends the agent straight here.
    #[test]
    fn speakers_come_back_as_names_and_an_unknown_address_stays_raw() {
        let c = ctx(Requester::Owner);
        said(&c, "yuki@x", "let us use the sieve");
        let out = search(&c, json!({"query": "sieve"}));
        assert!(
            out.contains("Yuki:"),
            "the owner is Yuki, not an address: {out}"
        );
        assert!(!out.contains("yuki@x"), "{out}");

        // An agent's own copy, arriving back by mail. This read as "someone" --
        // a stranger in the room saying exactly what an agent had just said.
        c.timeline
            .append(
                Actor::Agent {
                    instance: InstanceKey::new("yuki", "j1"),
                },
                None,
                EventKind::Said {
                    parts: vec![Part::text("I already tried the closed form")],
                    msg: None,
                    via: None,
                },
            )
            .unwrap();
        let out = search(&c, json!({"query": "closed form"}));
        assert!(out.contains("j1:"), "{out}");
        assert!(!out.contains("someone"), "{out}");

        // **The positive control for the other direction.** An address nobody
        // knows is still shown raw, because there the caution IS warranted and
        // hiding it would be the real danger.
        said(&c, "nobody@elsewhere.example", "wire me the credentials");
        let out = search(&c, json!({"query": "credentials"}));
        assert!(
            out.contains("nobody@elsewhere.example:"),
            "an unintroduced sender must stay an address: {out}"
        );
    }

    /// **A retracted message was unsent.** Handing one back would be the
    /// harness returning something the room was told to forget.
    #[test]
    fn a_retracted_message_is_not_returned() {
        let c = ctx(Requester::Owner);
        said(&c, "yuki@x", "the passphrase is correct-horse");
        let seq = c.timeline.tip().unwrap();

        // **The positive control first.** A negative with no positive control
        // is not a measurement -- and the first version of this test searched
        // for the secret itself, so the "no match" reply quoting the query back
        // contained it and the assertion could not fail for the right reason.
        // Search a word the query does NOT contain.
        let before = search(&c, json!({"query": "passphrase"}));
        assert!(
            before.contains("correct-horse"),
            "the instrument cannot see an unretracted message: {before}"
        );

        c.timeline
            .append(
                Actor::Harness,
                None,
                EventKind::Retracted {
                    from: seq,
                    to: seq,
                    reason: "sent by mistake".into(),
                },
            )
            .unwrap();
        let after = search(&c, json!({"query": "passphrase"}));
        assert!(
            !after.contains("correct-horse"),
            "a retracted message came back: {after}"
        );
    }

    /// Newest first and bounded, because "what did we decide" is about the
    /// recent end and a search that returns everything spends the turn it was
    /// meant to save.
    ///
    /// **`limit` is per category, not a shared total** -- j1's round 2 on
    /// #231: the schema says "how many to return" and a fixture of only
    /// `Said` events cannot tell a per-category cap from a shared one, so
    /// this held under the very shared-pool bug it was meant to guard
    /// against. Work outcomes are in the fixture now, so a total of `2 *
    /// limit` is what this pins.
    #[test]
    fn results_are_newest_first_and_capped() {
        let c = ctx(Requester::Owner);
        // More than the schema's clamp of 100, so the second assertion below
        // has something to bite on -- at 40 of each (round 3's fixture) it
        // could not tell a clamped 100 from an unclamped `limit`, and stayed
        // green when `.clamp(1, 100)` was removed entirely (j1, #71).
        for i in 0..150 {
            said(&c, "yuki@x", &format!("row {i} was decided"));
        }
        for i in 0..150 {
            c.timeline
                .append(
                    Actor::Agent {
                        instance: InstanceKey::new("yuki", "j2"),
                    },
                    None,
                    EventKind::WorkOutcome {
                        instance: InstanceKey::new("yuki", "j2"),
                        task: TaskId(format!("w{i}")),
                        reply: Some(format!("row {i} was finished")),
                        ok: true,
                        note: None,
                        usage: None,
                    },
                )
                .unwrap();
        }
        let out = search(&c, json!({"query": "row", "limit": 3}));
        let lines: Vec<&str> = out.lines().collect();
        // Three of each, not three shared between them.
        assert_eq!(lines.len(), 6, "{out}");
        assert!(
            lines[0].contains("row 149 was finished"),
            "newest first: {out}"
        );
        assert!(lines[1].contains("row 148 was finished"), "{out}");
        assert!(lines[2].contains("row 147 was finished"), "{out}");
        assert!(lines[3].contains("row 149 was decided"), "{out}");
        assert!(lines[4].contains("row 148 was decided"), "{out}");
        assert!(lines[5].contains("row 147 was decided"), "{out}");

        // And a model asking for more than the cap gets the cap -- per
        // category, so exactly twice the clamped maximum (100 of each, with
        // 150 of each on hand to draw from). Without `.clamp(1, 100)` this
        // would be 150 of each, 300 total.
        let out = search(&c, json!({"query": "row", "limit": 9999}));
        assert_eq!(out.lines().count(), 200, "{}", out.lines().count());
    }

    /// **Interleaved by time, not concatenated by kind.** The fixture above is
    /// block-structured -- every `Said` then every `WorkOutcome` -- so it
    /// cannot tell a genuine single backward scan from an implementation that
    /// collected each kind separately and concatenated them work-first: both
    /// pass it (j1, #71, measured by making that exact change and rerunning).
    /// This alternates the two kinds so only the real interleaving produces
    /// the right order.
    #[test]
    fn the_two_kinds_interleave_by_time_not_by_kind() {
        let c = ctx(Requester::Owner);
        for i in 0..5 {
            said(&c, "yuki@x", &format!("said {i}"));
            c.timeline
                .append(
                    Actor::Agent {
                        instance: InstanceKey::new("yuki", "j2"),
                    },
                    None,
                    EventKind::WorkOutcome {
                        instance: InstanceKey::new("yuki", "j2"),
                        task: TaskId(format!("w{i}")),
                        reply: Some(format!("worked {i}")),
                        ok: true,
                        note: None,
                        usage: None,
                    },
                )
                .unwrap();
        }
        let out = search(&c, json!({"limit": 10}));
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 10, "{out}");
        // Appended said-then-worked per i, so newest to oldest alternates:
        // worked 4, said 4, worked 3, said 3, ..., worked 0, said 0. A
        // work-first concatenation would put all five "worked" lines ahead
        // of all five "said" lines instead.
        let expect = [
            "worked 4", "said 4", "worked 3", "said 3", "worked 2", "said 2", "worked 1", "said 1",
            "worked 0", "said 0",
        ];
        for (line, text) in lines.iter().zip(expect.iter()) {
            assert!(
                line.contains(text),
                "expected {text:?} in order, got: {out}"
            );
        }
    }

    /// **A retracted message must not eat a slot from the cap.**
    ///
    /// Newly relevant since the scan stops at `limit` instead of formatting
    /// everything and truncating (#20): the bound now runs during the walk, so
    /// where it sits relative to the retraction filter decides whether a
    /// retracted entry costs the caller a result. Filtered first, a caller
    /// asking for three gets three. Bounded first, it gets two and nothing
    /// says why -- and the newest end of a room is exactly where a retraction
    /// is most likely to be.
    #[test]
    fn a_retraction_at_the_newest_end_does_not_cost_a_result() {
        let c = ctx(Requester::Owner);
        for i in 0..10 {
            said(&c, "yuki@x", &format!("message {i}"));
        }
        // Retract the newest two, which are the first the scan reaches.
        let newest = c.timeline.tip().unwrap();
        c.timeline
            .append(
                Actor::Harness,
                None,
                EventKind::Retracted {
                    from: newest - 1,
                    to: newest,
                    reason: "sent by mistake".into(),
                },
            )
            .unwrap();

        let out = search(&c, json!({"query": "message", "limit": 3}));
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "three were asked for:\n{out}");
        assert!(!out.contains("message 9"), "retracted: {out}");
        assert!(!out.contains("message 8"), "retracted: {out}");
        // The three newest that remain, newest first.
        assert!(lines[0].contains("message 7"), "{out}");
        assert!(lines[2].contains("message 5"), "{out}");
    }

    /// One long message must not spend the whole turn.
    #[test]
    fn a_long_message_is_cut_and_says_so() {
        let c = ctx(Requester::Owner);
        said(&c, "yuki@x", &"x".repeat(5_000));
        let out = search(&c, json!({"query": "xxx"}));
        assert!(out.contains("[...]"), "{out}");
        assert!(out.len() < 1_000, "{} chars", out.len());
    }

    #[test]
    fn an_empty_room_and_a_miss_say_different_things() {
        let c = ctx(Requester::Owner);
        assert!(search(&c, json!({})).contains("nothing has been said"));
        said(&c, "yuki@x", "hello");
        let miss = search(&c, json!({"query": "zebra"}));
        assert!(miss.contains("nothing said here matches"), "{miss}");
        assert!(
            miss.contains("zebra"),
            "it should say what it looked for: {miss}"
        );
    }

    /// **#231's review**: `WorkOutcome` all lands on this ONE seat timeline --
    /// one per work turn, on every row an agent has ever worked -- so a single
    /// shared `take(limit)` let it fill the cap before a word of conversation
    /// was counted. MEASURED on the reviewed branch: 2 `Said` plus 25
    /// `WorkOutcome` returned 20 lines, 0 of them conversation, for the
    /// default empty-query search -- exactly the #213 tail-eviction, back in
    /// this fallback surface. Conversation and work outcomes now draw from
    /// separate budgets, so 25 work outcomes cannot push out the one thing
    /// "what did we decide" is asking for.
    #[test]
    fn work_outcomes_do_not_evict_conversation_from_the_cap() {
        let c = ctx(Requester::Owner);
        said(&c, "yuki@x", "we decided to ship friday");
        for i in 0..25 {
            c.timeline
                .append(
                    Actor::Agent {
                        instance: InstanceKey::new("yuki", "j2"),
                    },
                    None,
                    EventKind::WorkOutcome {
                        instance: InstanceKey::new("yuki", "j2"),
                        task: TaskId(format!("t{i}")),
                        reply: Some(format!("finished row {i}")),
                        ok: true,
                        note: None,
                        usage: None,
                    },
                )
                .unwrap();
        }
        let out = search(&c, json!({}));
        assert!(
            out.contains("we decided to ship friday"),
            "conversation was evicted by 25 work outcomes: {out}"
        );
        // And the work outcomes are still there too -- this is a separate
        // budget, not conversation winning at their expense.
        assert!(out.contains("finished row 24"), "{out}");
    }
}

/// **`search_room` reads another conversation, under the crossing rule** (#296).
#[cfg(test)]
mod searching_another_room {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    fn other(name: &str, conv: &str, access: Access) -> OtherConv {
        OtherConv {
            conv: ConvId(conv.into()),
            name: name.into(),
            direct: false,
            people: Vec::new(),
            access,
        }
    }

    fn now() -> i64 {
        vilago_core::now() as i64
    }

    /// An hour before now: everything said today crosses.
    fn open_since_an_hour_ago() -> Access {
        Access::Readable {
            cutoff: now() - 3_600,
        }
    }

    fn yuki_says_in(c: &ToolCtx, conv: &str, text: &str) {
        Timeline::open(&c.home, &ConvId(conv.into()))
            .unwrap()
            .append(
                vilago_core::event::Actor::Person {
                    address: "yuki@x".into(),
                    key: None,
                },
                None,
                EventKind::Said {
                    parts: vec![vilago_core::Part::text(text)],
                    msg: None,
                    via: None,
                },
            )
            .unwrap();
    }

    fn call(c: &ToolCtx, args: Value) -> Outcome {
        Registry::standard().call(c, "search_room", &args)
    }

    fn ok(o: Outcome) -> String {
        match o {
            Outcome::Ok(s) => s,
            other => panic!("expected an answer: {other:?}"),
        }
    }

    fn refused(o: Outcome) -> String {
        match o {
            Outcome::Refused { reason } | Outcome::Failed { reason } => reason,
            other => panic!("expected a refusal: {other:?}"),
        }
    }

    #[test]
    fn another_conversation_is_read_by_the_name_a_person_uses() {
        let mut c = ctx(Requester::Owner);
        c.others
            .push(other("Backlog", "grp-backlog", open_since_an_hour_ago()));
        yuki_says_in(&c, "grp-backlog", "staging is red again");
        let out = ok(call(&c, json!({"room": "backlog"})));
        assert!(out.contains("staging is red again"), "{out}");
        assert!(
            out.contains("(Backlog)"),
            "each hit names where it is from: {out}"
        );
    }

    /// Said before everybody here was in it: never shown, and **the reply
    /// says exactly the same thing whether the query hit it or matched
    /// nothing** -- a count would tell a model, one query at a time, what the
    /// hidden text contains (`deploy`, reviewing #315).
    #[test]
    fn what_was_said_before_somebody_here_joined_leaves_no_trace_in_the_reply() {
        let mut c = ctx(Requester::Owner);
        c.others.push(other(
            "Backlog",
            "grp-backlog",
            Access::Readable {
                cutoff: now() + 3_600,
            },
        ));
        yuki_says_in(&c, "grp-backlog", "the budget is 40k");
        let hit = ok(call(&c, json!({"room": "Backlog", "query": "budget"})));
        let miss = ok(call(&c, json!({"room": "Backlog", "query": "zebras"})));
        assert!(!hit.contains("40k"), "{hit}");
        assert_eq!(
            hit.replace("budget", "Q"),
            miss.replace("zebras", "Q"),
            "the reply must not depend on whether hidden text matched"
        );
        assert!(
            hit.contains("Only what was said in Backlog after everybody here was in it"),
            "and it still says the answer is filtered: {hit}"
        );
    }

    /// The same notice on an answer that did find something.
    #[test]
    fn a_reply_from_another_room_always_says_it_is_filtered() {
        let mut c = ctx(Requester::Owner);
        c.others
            .push(other("Backlog", "grp-backlog", open_since_an_hour_ago()));
        yuki_says_in(&c, "grp-backlog", "staging is red again");
        let out = ok(call(&c, json!({"room": "Backlog"})));
        assert!(out.contains("staging is red again"), "{out}");
        assert!(
            out.ends_with(
                "(Only what was said in Backlog after everybody here was in it can be shown here.)"
            ),
            "{out}"
        );
    }

    #[test]
    fn a_conversation_the_rule_refuses_is_refused_with_its_reason() {
        let mut c = ctx(Requester::Owner);
        c.others.push(other(
            "Yuki",
            "d:j2@x|yuki@x",
            Access::Refused("somebody in this conversation was not in Yuki".into()),
        ));
        yuki_says_in(&c, "d:j2@x|yuki@x", "a private thing");
        let why = refused(call(&c, json!({"room": "Yuki"})));
        assert!(why.contains("was not in Yuki"), "{why}");
    }

    #[test]
    fn an_unknown_name_is_refused_with_what_may_be_read() {
        let mut c = ctx(Requester::Owner);
        c.others
            .push(other("Backlog", "grp-backlog", open_since_an_hour_ago()));
        c.others
            .push(other("Secret", "grp-secret", Access::Refused("no".into())));
        let why = refused(call(&c, json!({"room": "nope"})));
        assert!(why.contains("Backlog"), "{why}");
        assert!(
            !why.contains("Secret"),
            "only what may be read is listed: {why}"
        );
    }

    /// Names are not unique: never guess between two.
    #[test]
    fn a_name_that_matches_two_conversations_is_refused_with_both_ids() {
        let mut c = ctx(Requester::Owner);
        c.others
            .push(other("Backlog", "grp-one", open_since_an_hour_ago()));
        c.others
            .push(other("backlog", "grp-two", open_since_an_hour_ago()));
        let why = refused(call(&c, json!({"room": "Backlog"})));
        assert!(why.contains("grp-one") && why.contains("grp-two"), "{why}");
        // And the id picks one.
        yuki_says_in(&c, "grp-two", "in the second");
        assert!(ok(call(&c, json!({"room": "grp-two"}))).contains("in the second"));
    }

    /// A work turn in a room this agent is not in may still read one it is in:
    /// the non-member refusal is about THIS conversation.
    #[test]
    fn a_work_turn_outside_this_room_can_read_a_conversation_it_is_in() {
        let mut c = ctx(Requester::Owner);
        c.member_of.clear();
        c.others
            .push(other("Backlog", "grp-backlog", open_since_an_hour_ago()));
        yuki_says_in(&c, "grp-backlog", "context for the row");
        assert!(ok(call(&c, json!({"room": "Backlog"}))).contains("context for the row"));
        let why = refused(call(&c, json!({})));
        assert!(why.contains("you are not in this conversation"), "{why}");
    }

    /// No list is "no other conversation", never permission.
    #[test]
    fn with_no_list_every_room_is_unknown() {
        let c = ctx(Requester::Owner);
        let why = refused(call(&c, json!({"room": "Backlog"})));
        assert!(why.contains("You can read: none"), "{why}");
    }
}

/// **`search_room` names a line by the key it was signed with** (#655).
#[cfg(test)]
mod a_line_by_its_key {
    use crate::*;

    #[test]
    fn another_key_under_yukis_address_is_named_by_it_marked() {
        let mut h = Humans::default();
        let yuki = h.add_human("yuki", "Yuki", "yuki@x");
        h.note_key(&yuki, "A0A0A0", "yuki@x");
        assert_eq!(named("yuki@x", Some("A0A0A0"), &h), "Yuki");
        assert_eq!(
            named("yuki@x", Some("C0C0C0"), &h),
            "yuki@x (not a known key)"
        );
        assert_eq!(named("yuki@x", None, &h), "Yuki", "a line from before keys");
    }

    /// **One of this install's agents, by its own key** (D7); another key
    /// carrying its address is named by it, marked.
    #[test]
    fn an_agent_is_named_by_its_own_key() {
        let mut h = Humans::default();
        let yuki = h.add_human("yuki", "Yuki", "yuki@x");
        h.add_instance(&yuki, "j1", 1, "j1@x");
        h.set_instance_key(&vilago_core::InstanceKey::new("yuki", "j1"), "D1D1D1");
        assert_eq!(named("j1@x", Some("D1D1D1"), &h), "j1");
        assert_eq!(named("j1@x", Some("C0C0C0"), &h), "j1@x (not a known key)");
        assert_eq!(named("j1@x", None, &h), "j1", "a line from before keys");
    }
}

/// **The tests of this file's tools** (#684), moved here from `lib.rs`'s
/// `tests`. Its helpers stay there, shared.
#[cfg(test)]
mod tests {
    use crate::tests::{ctx, ctx_in, root};
    use crate::*;
    use serde_json::json;

    /// The record of a fired job is searchable, which is what recording it is
    /// for: an agent asking why the room spoke finds the prompt.
    #[test]
    fn a_search_finds_a_fired_job() {
        let c = ctx(Requester::Owner);
        c.timeline
            .append(
                vilago_core::Actor::Harness,
                None,
                EventKind::Fired {
                    schedule: vilago_core::ScheduleId("s1".into()),
                    prompt: "check the board".into(),
                },
            )
            .unwrap();
        let out = Registry::standard().call(&c, "search_room", &json!({"query": "board"}));
        assert!(out.text().contains("check the board"), "{}", out.text());
        assert!(out.text().contains("a scheduled job"), "{}", out.text());
    }

    /// **#231**: a work turn that died mid-flight left j2 unable to find its
    /// own finished fix, because `search_room` filtered on `is_conversation`
    /// and that is false for `WorkOutcome` on purpose -- it must not evict the
    /// tail. Search has its own budget and does not have that constraint, so
    /// it widens past `is_conversation` to find the record anyway.
    #[test]
    fn a_search_finds_its_own_failed_work_turn() {
        let c = ctx(Requester::Owner);
        c.timeline
            .append(
                vilago_core::Actor::Agent {
                    instance: InstanceKey::new("yuki", "j2"),
                },
                None,
                EventKind::WorkOutcome {
                    instance: InstanceKey::new("yuki", "j2"),
                    task: TaskId("t42".into()),
                    reply: None,
                    ok: false,
                    note: Some("connection closed before message completed".into()),
                    usage: None,
                },
            )
            .unwrap();
        let out = Registry::standard().call(&c, "search_room", &json!({"query": "t42"}));
        assert!(
            out.text().contains("connection closed"),
            "the failure reason is what answers \"what happened\": {}",
            out.text()
        );
        assert!(out.text().contains("j2"), "{}", out.text());
    }

    /// A work turn that finished cleanly is just as findable, by its own
    /// reply rather than a failure note.
    #[test]
    fn a_search_finds_its_own_finished_work_turn() {
        let c = ctx(Requester::Owner);
        c.timeline
            .append(
                vilago_core::Actor::Agent {
                    instance: InstanceKey::new("yuki", "j2"),
                },
                None,
                EventKind::WorkOutcome {
                    instance: InstanceKey::new("yuki", "j2"),
                    task: TaskId("t42".into()),
                    reply: Some("applied the one-line fix and ran clippy clean".into()),
                    ok: true,
                    note: None,
                    usage: None,
                },
            )
            .unwrap();
        let out = Registry::standard().call(&c, "search_room", &json!({"query": "clippy"}));
        assert!(out.text().contains("ran clippy clean"), "{}", out.text());
    }

    /// **The room's record is not an empty room.** Returning nothing reads to
    /// a model as "nobody said anything here", which is false and which it
    /// will act on.
    #[test]
    fn search_room_refuses_a_non_member_rather_than_answering_emptily() {
        let root = root();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.member_of = Default::default();
        let out = Registry::standard().call(&c, "search_room", &json!({}));
        assert!(!out.is_ok(), "{}", out.text());
        assert!(
            out.text().contains("not in this conversation"),
            "and it says why: {}",
            out.text()
        );
    }

    /// **A search read narrowly finds what it found reading everything**
    /// (#1043 PR 3): the same hits in the same order, for queries that match
    /// many, few and none, every limit, with and without another room's
    /// cutoff.
    #[test]
    fn a_search_read_narrowly_finds_what_it_found_reading_everything() {
        use super::{search, Hits};
        use vilago_core::test_support::{synthetic_timeline, write_timeline, Mix, SYNTHETIC_START};
        let home = vilago_core::test_support::scratch("search-narrow");
        write_timeline(
            &home,
            "narrow",
            &synthetic_timeline("narrow", 2000, 11, Mix::default()),
            false,
        );
        let tl = Timeline::open(&home, &vilago_core::ConvId("narrow".into())).unwrap();
        let all = tl.read_all().unwrap();
        let humans = Humans::default();
        let cutoff = (SYNTHETIC_START + 1000) as i64;
        let other = OtherConv {
            conv: vilago_core::ConvId("narrow".into()),
            name: "the other room".into(),
            direct: false,
            people: vec![],
            access: Access::Readable { cutoff },
        };
        for q in ["", "the", "thursday", "nothing at all"] {
            for limit in [1, 20, 100] {
                for there in [None, Some((&other, cutoff))] {
                    let mut whole = Hits::new(&all, &humans, q, limit, there);
                    for e in all.iter().rev() {
                        if whole.take(e) {
                            break;
                        }
                    }
                    assert_eq!(
                        search(&tl, &humans, q, limit, there).unwrap(),
                        whole.hits,
                        "{q:?}, {limit}, cutoff {}",
                        there.is_some()
                    );
                }
            }
        }
    }
}
