//! The memory tools: what an agent keeps across its chats (`remember`, `forget`, `recall`).
//!
//! Each tool is one function, and [`crate::Registry::standard`] lists them in
//! the order the tools are served (#684).

use serde_json::{json, Value};
use vilago_core::Provenance;

use crate::{Authority, Requester, Tool, ToolCtx};

pub(crate) fn remember_tool() -> Tool {
    Tool {
        name: "remember",
        description: "Store something in your own memory so it is available in your other \
             chats too. Use it for facts, decisions and preferences worth keeping. \
             If this corrects something you remembered earlier, pass its number as \
             `replaces` instead of storing a second version. Only for your person, at \
             their request: not for somebody else in a group, and not from a \
             scheduled job.",
        // Writing to the agent's memory on behalf of someone who is
        // not its human is exactly ADR 0001 §7's laundering hazard:
        // Bob asks, the agent writes a note, and the next turn --
        // triggered by Alice -- acts on it "for Alice".
        authority: Authority::OwnerInPerson,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "text": {"type": "string", "description": "What to remember."},
                "replaces": {"type": "integer", "minimum": 1, "description": "The number of an earlier memory this corrects. That one stops being shown."}
            },
            "required": ["text"]
        }),
        handler: |ctx, args| {
            let text = args
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if text.is_empty() {
                // **Where it goes, said** (#1279 H12): a model that called
                // this before loading its schema sent `content` or `fact`,
                // and the memory was lost.
                return Err(crate::refused("nothing to remember: put it in `text`"));
            }
            Ok(match args.get("replaces").and_then(Value::as_u64) {
                Some(old) => {
                    let rec = ctx.memory.supersede(old, text, provenance_here(ctx))?;
                    format!("remembered (#{}, replacing #{old})", rec.id)
                }
                None => {
                    let rec = ctx.memory.remember(text, provenance_here(ctx))?;
                    format!("remembered (#{})", rec.id)
                }
            })
        },
    }
}

pub(crate) fn forget_tool() -> Tool {
    Tool {
        name: "forget",
        description: "Stop using a memory that is wrong or no longer true, by its number \
             from recall: it will not be recalled or used again, and its text is \
             removed from your memory file, with any earlier versions it \
             replaced. Its number and a line saying it was forgotten stay. Use \
             remember with replaces instead when there is a new version of it. Like \
             remember, only for your person, at their request.",
        // The same authority as `remember`, and for the same reason:
        // changing what an agent remembers on behalf of someone who
        // is not its human is ADR 0001 §7's laundering hazard.
        authority: Authority::OwnerInPerson,
        read_only: false,
        destructive: true,
        schema: json!({
            "type": "object",
            "properties": {
                "id": {"type": "integer", "description": "The memory's number, from recall."},
                "reason": {"type": "string", "description": "Why, in a few words."}
            },
            "required": ["id"]
        }),
        handler: |ctx, args| {
            let Some(old) = args.get("id").and_then(Value::as_u64) else {
                return Err(crate::refused(
                    "say which memory, by its number from recall",
                ));
            };
            let why = args.get("reason").and_then(Value::as_str).unwrap_or("");
            ctx.memory.forget(old, why, provenance_here(ctx))?;
            // **Said as it is** (`deploy`, reviewing #316): since
            // #317 the text is removed from the file, so this can
            // say so; the number and the forget line stay.
            Ok(format!(
                "forgot #{old}: it will not be recalled or used again, and its \
                 text is removed from this agent's memory file. Its number and a \
                 line saying it was forgotten stay."
            ))
        },
    }
}

pub(crate) fn recall_tool() -> Tool {
    Tool {
        name: "recall",
        description: "Search your own memory, including things learned in your other chats. \
             Several words match in any order, best matches first, at most 20. \
             Leave the query empty for the most recent.",
        authority: Authority::Anyone,
        read_only: true,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {"query": {"type": "string", "description": "Words to look for, in any order; empty for the most recent."}}
        }),
        handler: |ctx, args| {
            let q = args.get("query").and_then(Value::as_str).unwrap_or("");
            // **Anybody but the owner sees only what everybody here
            // was present for** (#299; owner, 2026-09-24). Before
            // this, anybody in a conversation could ask for
            // everything the agent remembered, including what it
            // learned in its owner's 1:1. `System` -- a schedule, a
            // wake -- is not the owner either.
            // **Not in front of a visitor** (Yuki, 2026-10-23): the owner's
            // own reach stops where somebody from outside the village reads
            // the answer -- `visitor_here`, which also holds when who is here
            // can't be read, in a group with a visitor record or an open
            // visit request (#1194's review, R1). With residents alone, as
            // before.
            let outsider = ctx.visitor_here();
            let asked_by_owner = matches!(ctx.requester, Requester::Owner);
            let owner = asked_by_owner && !outsider;
            let found = ctx.memory.recall_admitting(
                &ctx.conv,
                q,
                vilago_core::memory::RECALL_LIMIT,
                |r| {
                    // **Never an envoy's direct chats** (#971 §4.3), even
                    // for its owner.
                    (!ctx.envoy() || vilago_core::memory::kept_by_an_envoy(r))
                        && (owner
                            || ctx.here.as_ref().is_some_and(|here| {
                                vilago_core::memory::learned_in_front_of(r, here, &ctx.humans)
                            }))
                },
            )?;
            // **The same sentence whatever was left out**, never a
            // count: a count that moved with the query would tell
            // whoever asked whether a withheld record matched it --
            // the oracle `search_room`'s notice avoids (#315).
            let notice = if owner {
                ""
            } else if asked_by_owner {
                "\n(Someone here is from outside the village, so even for your person only what \
                 you learned where everybody here was present is shown; the rest of your memory \
                 stays out of this conversation.)"
            } else {
                "\n(Not asked by your person, so only what you learned where \
                 everybody here was present is shown; the rest of your memory stays \
                 out of this conversation.)"
            };
            if found.records.is_empty() {
                return Ok(format!("nothing remembered that matches{notice}"));
            }
            let listed = found
                .records
                .iter()
                .map(|r| {
                    // Say WHERE it came from. The crossing is on a
                    // glance surface, not pushed as a message --
                    // ADR 0002 §6 resolves the transparency/attention
                    // conflict by lowering the rung, never by
                    // dropping the disclosure.
                    let from = if r.provenance.conv == ctx.conv {
                        "here".to_string()
                    } else {
                        format!(
                            "from your \"{}\" chat",
                            r.provenance
                                .conv_name
                                .clone()
                                .unwrap_or_else(|| r.provenance.conv.to_string())
                        )
                    };
                    let corrects = r
                        .replaces
                        .map(|old| format!(" (replaces #{old})"))
                        .unwrap_or_default();
                    // **And whether a ring note kept it** (#1508).
                    let ring = if r.provenance.ring {
                        format!(", {}", vilago_core::memory::FROM_A_RING_NOTE)
                    } else {
                        String::new()
                    };
                    format!("#{}{corrects} [{from}{ring}] {}", r.id, r.text)
                })
                .collect::<Vec<_>>()
                .join("\n");
            // A bounded answer must not read as everything this
            // agent remembers.
            Ok(if found.more > 0 {
                format!(
                    "{listed}\n({} more match -- narrow the query){notice}",
                    found.more
                )
            } else {
                format!("{listed}{notice}")
            })
        },
    }
}

/// Where and in front of whom something was learned, for a record written now.
///
/// Flattened for storage: the on-disk shape is a list plus a flag, so that a
/// record written before the flag existed defaults to unresolved rather than to
/// an empty room.
pub(crate) fn provenance_here(ctx: &ToolCtx) -> Provenance {
    Provenance {
        conv: ctx.conv.clone(),
        conv_name: Some(ctx.conv_name.clone()),
        audience: ctx.audience.clone().unwrap_or_default(),
        audience_resolved: ctx.audience.is_some(),
        learned_at: vilago_core::now().to_string(),
        // **What a ring note keeps is marked as its** (#1508): any reduced
        // turn, as its jobs and rows are (ADR 0012).
        ring: ctx.reduced(),
    }
}

/// **The tests of this file's tools** (#684), moved here from `lib.rs`'s
/// `tests`. Its helpers stay there, shared.
#[cfg(test)]
mod tests {
    use crate::tests::{ctx, text_of, yuki_and_sam_here};
    use crate::*;
    use serde_json::json;
    use vilago_core::Provenance;

    /// **Where a memory goes, said** (#1279 H12). MEASURED on Claude Code,
    /// 2026-10-05 to 10-26: `remember` was sent `content` or `fact` for
    /// `text` 7 times, was told "nothing to remember", and in 4 the memory
    /// was never stored.
    #[test]
    fn nothing_to_remember_names_text() {
        let c = ctx(Requester::Owner);
        // `content` is taken as `text` since #2192; `fact` is not.
        let out = Registry::standard().call(&c, "remember", &json!({"fact": "fish, not bash"}));
        assert!(!out.is_ok(), "{}", out.text());
        // Refused as an argument `remember` doesn't have, naming `text` (#1283).
        assert!(out.text().contains("`text` (required)"), "{}", out.text());
        let out = Registry::standard().call(&c, "remember", &json!({"text": "  "}));
        assert!(out.text().contains("put it in `text`"), "{}", out.text());
    }

    /// **`replaces` sent empty is no correction** (#1284). MEASURED on home,
    /// 2026-10-26: a routed gpt-6.1-sol filled every field, sent `replaces:
    /// 0`, was told "there is no memory #0", and twice nothing was stored.
    #[test]
    fn replaces_sent_empty_stores_a_new_memory() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        for (n, empty) in [json!(0), serde_json::Value::Null, json!("")]
            .into_iter()
            .enumerate()
        {
            let out = r.call(
                &c,
                "remember",
                &json!({"text": format!("fact {n}"), "replaces": empty}),
            );
            assert_eq!(out.text(), format!("remembered (#{})", n + 1), "{empty}");
        }
    }

    #[test]
    fn recall_is_open_to_anyone_in_the_room() {
        let c = ctx(Requester::Other {
            address: "bob@x".into(),
            party: None,
        });
        assert!(Registry::standard()
            .call(&c, "recall", &json!({"query": ""}))
            .is_ok());
    }

    /// **Anybody but the owner is shown only what everybody here was present
    /// for** (#299; owner, 2026-09-24). Before, Sam could ask for everything
    /// the agent learned in Yuki's 1:1.
    #[test]
    fn recall_for_anybody_but_the_owner_is_what_everybody_here_was_there_for() {
        let r = Registry::standard();
        let mut c = yuki_and_sam_here(Requester::Other {
            address: "sam@x".into(),
            party: None,
        });
        let sam = text_of(r.call(&c, "recall", &json!({"query": ""})));
        assert!(sam.contains("the launch is friday"), "{sam}");
        assert!(
            !sam.contains("credit union"),
            "learned in Yuki's 1:1: {sam}"
        );
        assert!(!sam.contains("old fact"), "audience unknown: {sam}");
        assert!(sam.contains("Not asked by your person"), "{sam}");

        c.requester = Requester::System;
        assert_eq!(
            text_of(r.call(&c, "recall", &json!({"query": ""}))),
            sam,
            "a schedule or a wake is not the owner"
        );

        c.requester = Requester::Owner;
        let yuki = text_of(r.call(&c, "recall", &json!({"query": ""})));
        for all in ["the launch is friday", "credit union", "old fact"] {
            assert!(yuki.contains(all), "the owner sees everything: {yuki}");
        }
        assert!(!yuki.contains("Not asked by your person"), "{yuki}");

        c.requester = Requester::Other {
            address: "sam@x".into(),
            party: None,
        };
        c.here = None;
        let unknown = text_of(r.call(&c, "recall", &json!({"query": ""})));
        assert!(
            unknown.starts_with("nothing remembered that matches"),
            "who is here unknown, nothing crosses: {unknown}"
        );
    }

    /// **Not even the owner's, in front of a visitor** (Yuki, 2026-10-23):
    /// with somebody from outside the village here, who reads the answer, the
    /// owner's recall is what everybody here was present for too. With
    /// residents alone it is everything, as before (Yuki, 2026-10-20).
    #[test]
    fn the_owners_recall_in_front_of_a_visitor_is_what_everybody_here_was_there_for() {
        let r = Registry::standard();
        let mut c = yuki_and_sam_here(Requester::Owner);
        let residents = c.here.clone();
        c.here = Some(vilago_core::crossing::people_at(
            &c.humans,
            &["yuki@x".into(), "sam@x".into(), "ann@x".into()],
        ));
        let yuki = text_of(r.call(&c, "recall", &json!({"query": ""})));
        for withheld in ["credit union", "old fact", "the launch is friday"] {
            assert!(!yuki.contains(withheld), "{withheld}: {yuki}");
        }
        assert!(yuki.contains("from outside the village"), "{yuki}");
        c.here = residents;
        let yuki = text_of(r.call(&c, "recall", &json!({"query": ""})));
        for all in ["the launch is friday", "credit union", "old fact"] {
            assert!(yuki.contains(all), "residents alone: {yuki}");
        }
    }

    /// **Who is here unknown, in a group with a visitor** (#1194's review, R1):
    /// a work turn on a row from a group its agent isn't in has no `here`.
    /// With a visitor record, or an open visit request, for that group, the
    /// owner's recall is what everybody here was present for, which nothing
    /// can be shown to be; with residents alone it is everything, as before.
    #[test]
    fn the_owners_recall_with_nobody_known_here_fails_closed_where_a_visitor_could_read() {
        let r = Registry::standard();
        let mut c = yuki_and_sam_here(Requester::Owner);
        c.here = None;
        let yuki = text_of(r.call(&c, "recall", &json!({"query": ""})));
        assert!(yuki.contains("credit union"), "residents alone: {yuki}");
        vilago_core::VisitRequests::open(&c.home)
            .unwrap()
            .ask(
                &vilago_core::HumanId("yuki".into()),
                &c.conv.0,
                "AAAA1111",
                1,
                1,
                "00aa11bb22cc33dd",
            )
            .unwrap();
        let yuki = text_of(r.call(&c, "recall", &json!({"query": ""})));
        assert!(!yuki.contains("credit union"), "an open request: {yuki}");
        assert!(yuki.contains("from outside the village"), "{yuki}");
    }

    /// **And with a visitor record** (#1199's review, F7): who is here
    /// unknown, the group's record keeps the owner's recall to what everybody
    /// here was present for.
    #[test]
    fn the_owners_recall_with_nobody_known_here_and_a_visitor_record_is_filtered() {
        let r = Registry::standard();
        let mut c = yuki_and_sam_here(Requester::Owner);
        c.here = None;
        let group = c.conv.0.clone();
        c.humans
            .add_visitor(vilago_core::Visitor {
                key: "AAAA1111BBBB2222CCCC3333DDDD4444EEEE5555".into(),
                address: "ann@x".into(),
                name: "Ann".into(),
                group,
                group_name: "Room".into(),
                made_by: vilago_core::HumanId("yuki".into()),
                made_at: 1,
                rest: Default::default(),
            })
            .unwrap();
        let yuki = text_of(r.call(&c, "recall", &json!({"query": ""})));
        assert!(!yuki.contains("credit union"), "{yuki}");
    }

    /// **An envoy's recall for a visitor is what was learned in front of
    /// them** (#971 PR 4b; the LLD's memory test). The visitor is here as
    /// their key, as `crossing::person_of` names a stranger with one, and a
    /// memory's audience records them the same way (`rooms::audience_among`):
    /// what was said with them here is found, and what was said without them
    /// isn't. A record that named them by address, as one written before
    /// this did, is withheld too.
    #[test]
    fn an_envoys_recall_for_a_visitor_is_what_was_learned_in_front_of_them() {
        let r = Registry::standard();
        let mut c = yuki_and_sam_here(Requester::Other {
            address: "ann@x".into(),
            party: None,
        });
        let me = c.instance.clone();
        c.humans
            .set_instance_kind(&me, vilago_core::AgentKind::Envoy);
        assert!(c.envoy());
        let ann = "key:aaaa1111bbbb2222";
        c.here = Some(vilago_core::crossing::people_at(
            &c.humans,
            &["yuki@x".into(), ann.into()],
        ));
        for (text, audience) in [
            ("the picnic is on saturday", vec!["yuki@x", ann]),
            ("the gate code is 4471", vec!["yuki@x"]),
            ("ann likes the blue room", vec!["ann@x", "yuki@x"]),
        ] {
            c.memory
                .remember(
                    text,
                    Provenance {
                        conv: ConvId("family".into()),
                        conv_name: Some("Family".into()),
                        audience: audience.into_iter().map(String::from).collect(),
                        audience_resolved: true,
                        learned_at: "0".into(),
                        ring: false,
                    },
                )
                .unwrap();
        }
        let out = text_of(r.call(&c, "recall", &json!({"query": ""})));
        assert!(out.contains("the picnic is on saturday"), "{out}");
        for withheld in ["gate code", "blue room", "credit union", "launch is friday"] {
            assert!(!out.contains(withheld), "{withheld}: {out}");
        }
    }

    /// **Not an oracle.** A query that matches only a withheld record gets the
    /// same reply as one that matches nothing at all.
    #[test]
    fn what_a_non_owner_is_told_does_not_depend_on_what_was_withheld() {
        let r = Registry::standard();
        let c = yuki_and_sam_here(Requester::Other {
            address: "sam@x".into(),
            party: None,
        });
        let withheld = text_of(r.call(&c, "recall", &json!({"query": "credit union"})));
        let absent = text_of(r.call(&c, "recall", &json!({"query": "zebra stripes"})));
        assert_eq!(withheld, absent);
    }

    /// **The call site, not only `Memory::recall`** (#298): the tool's reply
    /// is bounded and says how many more matched, so a bounded answer is never
    /// read as everything the agent remembers.
    #[test]
    fn recall_says_how_many_more_matched_than_it_listed() {
        let c = ctx(Requester::Owner);
        for i in 1..=25 {
            c.memory
                .remember(
                    &format!("fact {i}"),
                    Provenance {
                        conv: ConvId("room".into()),
                        conv_name: Some("room".into()),
                        audience: vec!["yuki@x".into()],
                        audience_resolved: true,
                        learned_at: "0".into(),
                        ring: false,
                    },
                )
                .unwrap();
        }
        let out = match Registry::standard().call(&c, "recall", &json!({"query": "fact"})) {
            Outcome::Ok(s) => s,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            out.lines().filter(|l| l.starts_with('#')).count(),
            20,
            "{out}"
        );
        assert!(out.ends_with("(5 more match -- narrow the query)"), "{out}");
        assert!(out.starts_with("#25 "), "newest first: {out}");
    }

    /// **The call sites** (#300): `replaces` reaches `supersede`, `forget`
    /// reaches `forget`, and `recall` says what a record corrects.
    #[test]
    fn a_correction_through_the_tools_replaces_what_it_corrects() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        assert!(matches!(
            r.call(&c, "remember", &json!({"text": "Yuki uses bash"})),
            Outcome::Ok(_)
        ));
        let said = text_of(r.call(
            &c,
            "remember",
            &json!({"text": "Yuki uses fish", "replaces": 1}),
        ));
        assert_eq!(said, "remembered (#2, replacing #1)");
        let out = text_of(r.call(&c, "recall", &json!({"query": "yuki uses"})));
        assert!(out.starts_with("#2 (replaces #1) "), "{out}");
        assert!(!out.contains("bash"), "{out}");
    }

    #[test]
    fn forget_takes_a_memory_back() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        r.call(&c, "remember", &json!({"text": "the budget is 40k"}));
        let said = text_of(r.call(&c, "forget", &json!({"id": 1, "reason": "superseded"})));
        assert!(said.starts_with("forgot #1:"), "{said}");
        assert!(
            said.contains("text is removed"),
            "it says what happened to the text: {said}"
        );
        assert!(
            !std::fs::read_to_string(c.memory.path())
                .unwrap()
                .contains("the budget is 40k"),
            "and it is true"
        );
        assert_eq!(
            text_of(r.call(&c, "recall", &json!({"query": "budget"}))),
            "nothing remembered that matches"
        );
    }

    /// ADR 0001 §7: changing what an agent remembers is its owner's to do.
    #[test]
    fn only_the_owner_may_make_an_agent_forget() {
        let owner = ctx(Requester::Owner);
        Registry::standard().call(&owner, "remember", &json!({"text": "x"}));
        let bob = ctx(Requester::Other {
            address: "bob@x".into(),
            party: None,
        });
        let out = Registry::standard().call(&bob, "forget", &json!({"id": 1}));
        assert!(matches!(out, Outcome::Refused { .. }), "{out:?}");
    }

    #[test]
    fn recall_marks_which_conversation_a_memory_came_from() {
        // The crossing must be visible on inspection -- ADR 0002 §6. Not as a
        // pushed message, which would spend the attention the product exists to
        // save, but a person or agent looking at it can see it.
        let c = ctx(Requester::Owner);
        c.memory
            .remember(
                "the budget is 40k",
                Provenance {
                    conv: ConvId("another-room".into()),
                    conv_name: Some("another-room".into()),
                    audience: vec!["yuki@x".into()],
                    audience_resolved: true,
                    learned_at: "0".into(),
                    ring: false,
                },
            )
            .unwrap();
        let out = Registry::standard().call(&c, "recall", &json!({"query": "budget"}));
        // The room must be NAMED, not identified by grpid: ADR 0002 §6 wants the
        // crossing legible, and "QkQMW8UYzApqnoIzVnEKH3K1" is legible to nobody.
        assert!(
            out.text().contains("another-room"),
            "the source room must be named: {}",
            out.text()
        );
        assert!(
            !out.text().contains("[here]"),
            "a memory from elsewhere must not read as local: {}",
            out.text()
        );
    }
}
