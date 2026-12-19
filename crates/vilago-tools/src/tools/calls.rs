//! **Ringing the agent's own person** (#935).
//!
//! The tool only asks: it records the call in `calls.jsonl`, and the harness
//! rings once the turn has replied -- a call is a session, not a tool result,
//! and placing one needs the agent's Delta Chat account, which no tool holds.

use serde_json::{json, Value};

use crate::{refused, Authority, Tool};

/// The longest `about` may be: one line, said aloud first.
const ABOUT_MAX: usize = 120;

/// The longest `brief` may be: a few spoken sentences, and the message sent
/// instead when nobody picks up.
const BRIEF_MAX: usize = 2_000;

pub(crate) fn call_person_tool() -> Tool {
    Tool {
        name: "call_person",
        description: "Ring your person on Delta Chat and tell them something by voice: \
             when they ask you to call them, from a job they set up to ring them, \
             or on your own if they let you. Give `about` -- one line, why you are \
             calling, said first -- and `brief` -- what you are calling to tell \
             them. The harness rings them from your one-to-one right after this \
             turn, and the call lasts at most 10 minutes. If they do not pick up, \
             `brief` is sent to them in your one-to-one as a message instead, so \
             do not also send it yourself. Unless they asked just now, it never \
             rings in their quiet hours (21:00-08:00) or more than 3 times a day.",
        // **Its own person, and only as they allowed** (#935 1b): their
        // message in their one-to-one, now; or, with nobody asking, a job they
        // set up to ring them, or an agent they let ring them on its own. Not
        // `OwnerInPerson`, which refuses every unattended turn: the handler
        // says which unattended turns may ring, and a call changes nothing
        // they set up.
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "about": {
                    "type": "string",
                    "description": "One line: why you are calling. Said first, as \"calling about ...\"."
                },
                "brief": {
                    "type": "string",
                    "description": "What you are calling to tell them, in a few sentences. Sent as a message if they do not pick up."
                }
            },
            "required": ["about", "brief"]
        }),
        handler: |ctx, args| {
            let said = |k: &str| {
                args.get(k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string()
            };
            let (about, brief) = (said("about"), said("brief"));
            if about.is_empty() || brief.is_empty() {
                return Ok("Give both `about` and `brief`. Nothing was rung.".to_string());
            }
            if about.chars().count() > ABOUT_MAX || about.contains('\n') {
                return Ok(format!(
                    "`about` is one line of at most {ABOUT_MAX} characters -- it is \
                     said first. Put the rest in `brief`. Nothing was rung."
                ));
            }
            if brief.chars().count() > BRIEF_MAX {
                return Ok(format!(
                    "`brief` is at most {BRIEF_MAX} characters: it is said on a \
                     phone. Nothing was rung."
                ));
            }
            let person = ctx.humans.party_name(&vilago_core::Party::Human {
                human: ctx.instance.human.clone(),
            });
            // **Asked here, by them, now** (#935): their own message started
            // this turn, in their one-to-one with me.
            let in_person = ctx.their_message_here() && !ctx.unattended;
            if !in_person {
                // A message, but somewhere else: a call would ring them about
                // a room the call cannot see. They ask in our one-to-one.
                if ctx.turn.is_message() {
                    return Err(refused(format!(
                        "I ring {person} only when they ask me to in our one-to-one. \
                         Nothing was rung."
                    )));
                }
                // **Nobody asking, now** (#935 1b, Yuki 2026-10-09): a job of
                // theirs, or my own switch, which they turn on. **Any job of
                // theirs** (#1045; Yuki, 2026-10-13: "drop it for jobs"): what
                // it does says whether to ring them, as their own words do,
                // and the guard below keeps it to daytime and three a day.
                // `may_call` is no longer read. Never a job an envoy set up
                // or a visitor asked for (#971): neither is theirs.
                let job = match ctx.turn.schedule() {
                    Some(id) => ctx.schedules.get(&id)?.is_some_and(|s| {
                        s.created_by == ctx.instance.human
                            && s.envoy.is_none()
                            && s.visitor.is_none()
                    }),
                    None => false,
                };
                if !job && !ctx.may_call {
                    return Err(refused(format!(
                        "{person} has not asked me to ring them for this. They can ask \
                         me to call in our one-to-one, set a job up to ring them, or \
                         let me ring them on my own. Nothing was rung; say it in \
                         your reply instead."
                    )));
                }
            }
            let Some(seat) = ctx.humans.seat_of(&ctx.instance) else {
                return Err(refused(format!(
                    "I have no one-to-one with {person} to ring from. Nothing was rung."
                )));
            };
            let store = vilago_core::callrequests::CallRequests::open(&ctx.home)?;
            // **Their quiet hours and the daily cap** (#935 1b), checked here so
            // the turn can say it instead; the harness checks again as it rings.
            let zone = vilago_core::Zones::open(&ctx.home).of(&ctx.instance.human);
            let now = vilago_core::now();
            let today = store.placed_today(&ctx.instance.human, &ctx.instance.agent, zone, now)?;
            if let Err(no) = vilago_core::callrequests::may_ring(now, zone, in_person, today) {
                return Ok(format!(
                    "No call: {no}. Nothing was rung; tell {person} in your reply \
                     instead."
                ));
            }
            let seq = store.request(
                &ctx.instance.human,
                &ctx.instance.agent,
                &seat,
                &ctx.turn,
                vilago_core::callrequests::Asked {
                    about: about.clone(),
                    brief,
                    in_person,
                    written: false,
                },
            )?;
            Ok(format!(
                "I will ring {person} right after this turn, about {about} (call #{seq}). \
                 If they do not pick up, the brief is sent to our one-to-one as a \
                 message, so do not send it yourself. Say you are about to call; do \
                 not say you have called."
            ))
        },
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::{ctx_in, root};
    use crate::*;
    use serde_json::json;

    fn one_to_one() -> String {
        vilago_core::ConvId::direct("j1@x", "yuki@x").0
    }

    fn asked() -> serde_json::Value {
        json!({"about": "the green build", "brief": "Main is green and the deploy is queued."})
    }

    /// **Yuki asks j1 to call him, in their one-to-one** (#935): the call is
    /// recorded for the harness to place, and nothing is rung by the tool.
    #[test]
    fn a_call_the_person_asked_for_is_recorded_to_be_placed() {
        let root = root();
        let c = ctx_in(&root, "j1", &one_to_one(), Requester::Owner);
        let out = Registry::standard().call(&c, "call_person", &asked());
        assert!(out.is_ok(), "{}", out.text());
        assert!(
            out.text().contains("right after this turn"),
            "{}",
            out.text()
        );
        let waiting = vilago_core::callrequests::CallRequests::open(&root)
            .unwrap()
            .unsent()
            .unwrap();
        assert_eq!(waiting.len(), 1);
        let r = &waiting[0];
        assert_eq!((r.human.0.as_str(), r.asked_by.0.as_str()), ("yuki", "j1"));
        assert_eq!(r.asked.about, "the green build");
        assert!(r.asked.in_person);
    }

    /// **Never from a group** (#935): the person asking in a group is the
    /// person, but a call rings them about a room the call cannot see.
    #[test]
    fn a_call_is_not_placed_from_a_group() {
        let root = root();
        let c = ctx_in(&root, "j1", "room1", Requester::Owner);
        let out = Registry::standard().call(&c, "call_person", &asked());
        assert!(matches!(out, Outcome::Refused { .. }), "{}", out.text());
        assert!(out.text().contains("one-to-one"), "{}", out.text());
        assert!(vilago_core::callrequests::CallRequests::open(&root)
            .unwrap()
            .unsent()
            .unwrap()
            .is_empty());
    }

    /// **Never unattended, and never for anybody else** (#935): a scheduled
    /// or work turn, or a stranger's message, rings nobody.
    #[test]
    fn a_call_needs_its_person_asking_in_person() {
        let root = root();
        let mut unattended = ctx_in(&root, "j1", &one_to_one(), Requester::Owner);
        unattended.unattended = true;
        let out = Registry::standard().call(&unattended, "call_person", &asked());
        assert!(!out.is_ok(), "{}", out.text());
        let stranger = ctx_in(
            &root,
            "j1",
            &one_to_one(),
            Requester::Other {
                address: "sam@x".into(),
                party: None,
            },
        );
        let out = Registry::standard().call(&stranger, "call_person", &asked());
        assert!(!out.is_ok(), "{}", out.text());
        assert!(vilago_core::callrequests::CallRequests::open(&root)
            .unwrap()
            .unsent()
            .unwrap()
            .is_empty());
    }

    /// A zone whose clock reads `hour` now: a fixed `Etc/GMT` offset, so a
    /// test of quiet hours does not depend on when it runs. `Etc/GMT-3` is
    /// three hours AHEAD of UTC, as the tz database spells it.
    fn a_zone_at(hour: u64) -> String {
        let utc = (vilago_core::now() / 3600) % 24;
        let ahead = ((hour + 24 - utc) % 24) as i64;
        let ahead = if ahead > 12 { ahead - 24 } else { ahead };
        match ahead {
            0 => "Etc/GMT".to_string(),
            a if a > 0 => format!("Etc/GMT-{a}"),
            a => format!("Etc/GMT+{}", -a),
        }
    }

    /// A turn of Yuki's job in `conv`, set up as every job now is: without
    /// `may_call` (#1045).
    fn a_jobs_turn(root: &std::path::Path, conv: &str) -> ToolCtx {
        let c = ctx_in(root, "j1", conv, Requester::Owner);
        let s = c
            .schedules
            .create(
                vilago_core::ConvId(conv.into()),
                "0 9 * * *".into(),
                "the digest, then call me".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        fired(c, &s.id)
    }

    /// `c`, as the unattended turn job `id` fired.
    fn fired(mut c: ToolCtx, id: &vilago_core::ScheduleId) -> ToolCtx {
        c.turn = vilago_core::TurnId::scheduled(id, vilago_core::now());
        c.unattended = true;
        c
    }

    fn yuki_is_at(root: &std::path::Path, hour: u64) {
        vilago_core::Zones::open(root)
            .set(
                &vilago_core::HumanId("yuki".into()),
                &a_zone_at(hour),
                vilago_core::now(),
            )
            .unwrap();
    }

    fn waiting(
        root: &std::path::Path,
    ) -> Vec<vilago_core::cardrequests::Request<vilago_core::callrequests::Asked>> {
        vilago_core::callrequests::CallRequests::open(root)
            .unwrap()
            .unsent()
            .unwrap()
    }

    /// **Any job of Yuki's may ring him, from his one-to-one** (#1045; Yuki,
    /// 2026-10-13: "drop it for jobs"): what it does says whether to, as
    /// his own words do, wherever the job runs -- here, a group -- and not
    /// as if he asked now. Before, only a job set up with `may_call` could.
    #[test]
    fn any_job_of_his_rings_from_the_one_to_one() {
        let root = root();
        yuki_is_at(&root, 12);
        let c = a_jobs_turn(&root, "room1");
        let out = Registry::standard().call(&c, "call_person", &asked());
        assert!(out.is_ok(), "{}", out.text());
        let w = waiting(&root);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].conv.0, one_to_one(), "rung from the one-to-one");
        assert!(!w[0].asked.in_person);
    }

    /// **A turn that isn't his job rings nobody** (#1045): a job nobody has,
    /// one his envoy set up, one a visitor asked for, or another person's
    /// (#971: none is his). The switch alone lets any of its turns ring.
    #[test]
    fn a_turn_that_isnt_his_job_rings_nobody() {
        let root = root();
        yuki_is_at(&root, 12);
        let base = || ctx_in(&root, "j1", &one_to_one(), Requester::Owner);
        let job = |by: &str, envoy: bool| {
            base()
                .schedules
                .create_as(
                    vilago_core::ConvId(one_to_one()),
                    "0 9 * * *".into(),
                    "call me".into(),
                    true,
                    vilago_core::HumanId(by.into()),
                    None,
                    None,
                    false,
                    false,
                    envoy.then(|| base().instance.clone()),
                    vilago_core::now(),
                )
                .unwrap()
                .id
        };
        let visitors = base()
            .schedules
            .create_for_a_visitor(
                vilago_core::ConvId(one_to_one()),
                "0 9 * * *".into(),
                "call me".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                base().instance.clone(),
                vilago_core::AskedBy {
                    key: "AAAA1111".into(),
                    name: "Ann".into(),
                },
                vilago_core::now(),
            )
            .unwrap()
            .id;
        for (why, id) in [
            ("nobody's", vilago_core::ScheduleId("s999".into())),
            ("his envoy's", job("yuki", true)),
            ("a visitor's", visitors),
            ("Mia's", job("mia", false)),
        ] {
            let out = Registry::standard().call(&fired(base(), &id), "call_person", &asked());
            assert!(
                matches!(out, Outcome::Refused { .. }),
                "{why}: {}",
                out.text()
            );
        }
        assert!(waiting(&root).is_empty());
        let mut c = fired(base(), &vilago_core::ScheduleId("s999".into()));
        c.may_call = true;
        let out = Registry::standard().call(&c, "call_person", &asked());
        assert!(out.is_ok(), "the switch: {}", out.text());
        assert_eq!(waiting(&root).len(), 1);
    }

    /// **Quiet hours, unless he asked just now** (#935 1b).
    #[test]
    fn quiet_hours_hold_a_job_but_not_his_own_ask() {
        let root = root();
        yuki_is_at(&root, 23);
        let c = a_jobs_turn(&root, &one_to_one());
        let out = Registry::standard().call(&c, "call_person", &asked());
        assert!(
            out.text().starts_with("No call: it is 23:"),
            "{}",
            out.text()
        );
        assert!(waiting(&root).is_empty(), "nothing rings");
        let asking = ctx_in(&root, "j1", &one_to_one(), Requester::Owner);
        let out = Registry::standard().call(&asking, "call_person", &asked());
        assert!(out.is_ok(), "{}", out.text());
        assert_eq!(waiting(&root).len(), 1);
    }

    /// **Three a day** (#935 1b): his own asks count towards it, and a job's
    /// fourth call is held.
    #[test]
    fn a_fourth_call_today_is_held() {
        let root = root();
        yuki_is_at(&root, 12);
        let store = vilago_core::callrequests::CallRequests::open(&root).unwrap();
        for n in 0..3 {
            let seq = store
                .request(
                    &vilago_core::HumanId("yuki".into()),
                    &vilago_core::AgentId("j1".into()),
                    &vilago_core::ConvId(one_to_one()),
                    &vilago_core::TurnId::message(&format!("m{n}@x")),
                    vilago_core::callrequests::Asked {
                        about: format!("call {n}"),
                        brief: "b".into(),
                        in_person: true,
                        written: false,
                    },
                )
                .unwrap();
            store.claim(seq).unwrap();
            store.placed(seq, 1, seq as u32).unwrap();
        }
        let c = a_jobs_turn(&root, &one_to_one());
        let out = Registry::standard().call(&c, "call_person", &asked());
        assert!(
            out.text().contains("already rung them 3 times today"),
            "{}",
            out.text()
        );
    }

    /// **A job doesn't ring him while his zone isn't known** (#935 1b):
    /// nobody can tell whether it is quiet hours where he is.
    #[test]
    fn an_unknown_zone_holds_a_job() {
        let root = root();
        let c = a_jobs_turn(&root, &one_to_one());
        let out = Registry::standard().call(&c, "call_person", &asked());
        assert!(
            out.text()
                .starts_with("No call: I do not know their time zone"),
            "{}",
            out.text()
        );
        assert!(waiting(&root).is_empty(), "nothing rings");
    }

    /// A reason that is a paragraph is refused: it is said first, aloud.
    #[test]
    fn about_is_one_short_line() {
        let root = root();
        let c = ctx_in(&root, "j1", &one_to_one(), Requester::Owner);
        let long = json!({"about": "x".repeat(200), "brief": "b"});
        let out = Registry::standard().call(&c, "call_person", &long);
        assert!(out.text().contains("Nothing was rung"), "{}", out.text());
    }
}
