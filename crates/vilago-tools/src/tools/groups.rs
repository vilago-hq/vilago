//! Groups and their icons (`create_group`, `change_icon`).
//!
//! Each tool is one function, and [`crate::Registry::standard`] lists them in
//! the order the tools are served (#684).

use serde_json::{json, Value};
use vilago_core::{InstanceKey, Party};

use crate::{refused, Authority, Requester, Tool, ToolCtx};

pub(crate) fn create_group_tool() -> Tool {
    Tool {
        name: "create_group",
        description: "Make a Delta Chat group with your person, when they ask for one: \
             with some of their other agents, and with other people on this \
             install and their agents if your person names them. Give it a name, \
             name the people by name in `people`, name the agents by their serial \
             (like j2) -- another person's agent only if that person is in \
             `people` -- and write its opening line yourself: the first message in \
             the group, sent from you, saying what it is for and who is in it, in \
             your own words and without @-mentions. This only ASKS: the harness \
             makes the group right after your reply, gives it its icon, and posts \
             your opening line. Another person's agent is added at once, and that \
             person is told in their own one-to-one with it. Tell your person it \
             will appear in a moment.",
        // **Their group, their request** (#644): only the person
        // asks. And only in an answer turn (`Phase::registry`): a
        // row the agent posted counts as its person's, so a work
        // turn could otherwise make a group nobody asked for.
        authority: Authority::OwnerInPerson,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "The group's name, one line."
                },
                "people": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Other people on this install to add, by name, when your person names them."
                },
                "agents": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Agents to add, by serial (like j2): your person's, or another person's named in `people`. You are in it whether named or not."
                },
                "message": {
                    "type": "string",
                    "description": "The opening line, in your own words."
                }
            },
            "required": ["name", "message"]
        }),
        handler: |ctx, args| {
            let text = |k: &str| {
                args.get(k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
            };
            let name = vilago_core::text::one_line(text("name"), 64);
            if name.is_empty() {
                return Ok("A group needs a name, and none was given, so nothing \
                           was made."
                    .to_string());
            }
            let message = text("message");
            if message.is_empty() {
                return Ok("A group needs an opening line in your own words, and \
                           none was given, so nothing was made."
                    .to_string());
            }
            if message.chars().count() > 4000 {
                return Ok("That opening line is longer than 4000 characters; \
                           nothing was made. Make it shorter."
                    .to_string());
            }
            // **No `@<serial>`** (the design's §3): in the group it
            // would address that agent (`reading::addressed`).
            if let Some(tok) = mentions(&ctx.humans, &format!("{name} {message}")) {
                return Ok(format!(
                    "{tok} in the name or the opening line would address that agent \
                     in the group. Nothing was made; write it without @-mentions."
                ));
            }
            // **Other people, by name** (#687): anybody on the
            // install but your own person.
            let mut people: Vec<vilago_core::HumanId> = Vec::new();
            for n in args
                .get("people")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty())
            {
                let answering: Vec<&vilago_core::Human> = ctx
                    .humans
                    .humans
                    .iter()
                    .filter(|h| {
                        h.display.trim().eq_ignore_ascii_case(n) || h.id.0.eq_ignore_ascii_case(n)
                    })
                    .collect();
                // **Never the first of two** (#983): two people may answer to
                // one name, and the group would be made with whoever came
                // first.
                if answering.len() > 1 {
                    return Ok(format!(
                        "{n:?} could be any of {}, so no group was made. Name one of \
                         them as written here.",
                        answering
                            .iter()
                            .map(|h| format!("{} ({})", h.display.trim(), h.id.0))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                let Some(h) = answering.first() else {
                    return Ok(format!(
                        "{n:?} is nobody on this install, so no group was made. The \
                         people here are {}.",
                        ctx.humans
                            .humans
                            .iter()
                            .map(|h| h.display.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                };
                if h.id != ctx.instance.human && !people.contains(&h.id) {
                    people.push(h.id.clone());
                }
            }
            let mut agents: Vec<vilago_core::AgentId> = Vec::new();
            let mut others: Vec<InstanceKey> = Vec::new();
            for a in args
                .get("agents")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|a| !a.is_empty())
            {
                let Some(i) = ctx.humans.agent_written(a, &ctx.humans.instances) else {
                    return Ok(format!(
                        "{a:?} is not an agent on this install, so no group was made."
                    ));
                };
                if i.human == ctx.instance.human {
                    if i.agent != ctx.instance.agent && !agents.contains(&i.agent) {
                        agents.push(i.agent.clone());
                    }
                    continue;
                }
                // **Another person's agent only with that person
                // there** (#687): an agent is refused any room its
                // person is not in, and dc-core would still keep
                // every message of it on the agent's account.
                if !people.contains(&i.human) {
                    return Err(refused(format!(
                        "{} is {}'s agent, and {} is not in `people`, so no group \
                         was made. Name them in `people` to ask for their agent.",
                        i.agent.0,
                        ctx.humans.party_name(&Party::Human {
                            human: i.human.clone()
                        }),
                        i.human.0
                    )));
                }
                if !others.contains(&i.key()) {
                    others.push(i.key());
                }
            }
            ctx.questions.groups.request_with(
                &ctx.instance.human,
                &ctx.instance.agent,
                &ctx.conv,
                &ctx.turn,
                &name,
                &agents,
                message,
                &people,
                &others,
            )?;
            let mut named: Vec<String> = vec!["you".into(), "your person".into()];
            named.extend(people.iter().map(|p| {
                ctx.humans
                    .humans
                    .iter()
                    .find(|h| h.id == *p)
                    .map(|h| h.display.clone())
                    .unwrap_or_else(|| p.0.clone())
            }));
            named.extend(agents.iter().map(|a| a.0.clone()));
            let and = |names: &[String]| match names {
                [] => String::new(),
                [one] => one.clone(),
                [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            };
            let with = and(&named);
            let asked = if others.is_empty() {
                String::new()
            } else {
                let theirs: Vec<String> = others.iter().map(|k| k.agent.0.clone()).collect();
                // **With no card** (#2038): added at once, and its person told.
                format!(
                    " Each of {} is added at once, and its own person is told in their \
                     one-to-one with it.",
                    and(&theirs)
                )
            };
            Ok(format!(
                "I have asked the harness to make the group {name:?}, with {with} in \
                 it, and to post your opening line there. It appears in a moment, \
                 right after this reply.{asked}"
            ))
        },
    }
}

pub(crate) fn change_icon_tool() -> Tool {
    Tool {
        name: "change_icon",
        description: "Change an icon when someone asks. An icon here is a \
             colour and a pattern, never a picture: nothing is drawn, and no \
             image can be set as one. In a group, it changes the group's icon: \
             its colour -- one of rose, brick, terracotta, apricot, walnut, \
             ochre, moss, sage, teal, lake, sky, heather, plum, stone, or a \
             colour word or a hue from 0 to 359 on the colour wheel, which \
             gives the nearest of those, or `default` -- and its pattern: \
             `another`, or one of checker, dots, v-stripes, h-stripes, \
             diagonal, pie, rings, spokes. Everyone in the group sees a notice \
             that the group's icon changed. In your one-to-one with your \
             person, it changes only YOUR pattern: your colour comes from your \
             model, and your ring from your effort. Call it now, in this turn; \
             the harness makes the change right after your reply.",
        // **Checked in the handler, by the chat** (#645): a group's
        // icon is the room's, so any person in it may ask; an
        // agent's own pattern is its person's call alone.
        authority: Authority::Anyone,
        read_only: false,
        destructive: true,
        schema: json!({
            "type": "object",
            "properties": {
                "colour": {
                    "type": "string",
                    "description": "Groups only. One of rose, brick, terracotta, apricot, walnut, ochre, moss, sage, teal, lake, sky, heather, plum, stone; another colour word or a hue from 0 to 359, for the nearest of them; or `default`."
                },
                "pattern": {
                    "type": "string",
                    // **An enum, so a model that is sent no description still
                    // has the list** (#2197): a routed model's parameters lose
                    // theirs, and one invented "garden", "leaves" and "scales".
                    // From the families themselves, so a new one follows.
                    "enum": pattern_names(),
                    "description": "`another`, or one of checker, dots, v-stripes, h-stripes, diagonal, pie, rings, spokes."
                }
            }
        }),
        handler: |ctx, args| {
            use vilago_core::icons::Ask;
            let said = |k: &str| {
                args.get(k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            };
            let colour = match said("colour") {
                None => None,
                Some(c) => match colour_asked(c) {
                    Some(a) => Some(a),
                    None => {
                        return Ok(format!(
                            "I don't know the colour {c:?}. Give one of rose, brick, \
                             terracotta, apricot, walnut, ochre, moss, sage, teal, \
                             lake, sky, heather, plum or stone, a common colour word, \
                             a hue from 0 to 359 on the colour wheel, or `default`. \
                             Nothing was changed."
                        ))
                    }
                },
            };
            let pattern = match said("pattern") {
                None => None,
                Some(p) => match pattern_asked(p) {
                    Some(a) => Some(a),
                    None => {
                        return Ok(format!(
                            "{p:?} is not a pattern. Say `another`, or one of \
                             checker, dots, v-stripes, h-stripes, diagonal, pie, \
                             rings, spokes. Nothing was changed."
                        ))
                    }
                },
            };
            if colour.is_none() && pattern.is_none() {
                return Ok("Say a colour, a pattern, or both. Nothing was changed.".to_string());
            }
            let ask = if ctx.conv.is_direct() {
                if !matches!(ctx.requester, Requester::Owner) {
                    return Err(refused(
                        "Only my person can change my pattern, in their \
                         one-to-one with me. Nothing was changed.",
                    ));
                }
                let Some(pattern) = pattern else {
                    return Ok("My colour comes from my model, and for a model with \
                               no colour of its own, my person picks it on my \
                               page in the Vilago app. My pattern I can change: say \
                               `another` or a pattern name. Nothing was changed."
                        .to_string());
                };
                if colour.is_some() {
                    return Ok("Only my pattern can change here: my colour comes \
                               from my model, or from my page in the Vilago app \
                               for a model with no colour of its own. Ask again with just \
                               the pattern. Nothing was changed."
                        .to_string());
                }
                Ask::Own { pattern }
            } else {
                if let Err(why) = may_change_the_room(ctx) {
                    return Err(refused(format!("{why} Nothing was changed.")));
                }
                Ask::Group { colour, pattern }
            };
            let own = matches!(ask, Ask::Own { .. });
            ctx.questions.icons.request(
                &ctx.instance.human,
                &ctx.instance.agent,
                &ctx.conv,
                &ctx.turn,
                ask,
            )?;
            Ok(if own {
                "I've asked for a new pattern. My avatar changes within a minute, \
                 and goes out with my next message."
            } else {
                "I've asked for the group's icon to change. It changes right after \
                 this reply, and everyone here sees a notice that the group's icon \
                 changed."
            }
            .to_string())
        },
    }
}

/// **The first `@<serial>` in `text` that names an agent here**, ending at a
/// boundary so `@j1` is not found in `@j12` -- the rule `reading::addressed`
/// applies to what a person writes (#644).
pub(crate) fn mentions(humans: &vilago_core::Humans, text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    for inst in &humans.instances {
        let tok = format!("@{}", inst.agent.0.to_lowercase());
        let mut from = 0;
        while let Some(rel) = lower[from..].find(&tok) {
            let at = from + rel;
            if lower[at + tok.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric())
            {
                return Some(format!("@{}", inst.agent.0));
            }
            from = at + tok.len();
        }
    }
    None
}

/// **A colour asked of `change_icon`** (#645): `default`, or one of the 14
/// (#1868) -- by its name, by a colour word, or as the nearest to a hue from
/// 0 to 359.
pub(crate) fn colour_asked(c: &str) -> Option<vilago_core::icons::ColourAsk> {
    use vilago_core::icons::ColourAsk;
    if c.eq_ignore_ascii_case("default") {
        return Some(ColourAsk::Default);
    }
    if let Ok(h) = c.parse::<u16>() {
        return (h < 360).then(|| {
            ColourAsk::Colour(vilago_core::badge::GroupColour::Palette(
                vilago_core::badge::Warm::nearest_hue(f64::from(h)),
            ))
        });
    }
    vilago_core::badge::colour_word(c).map(ColourAsk::Colour)
}

/// **The patterns `change_icon` takes, as its schema lists them** (#2197):
/// `another`, then each family's name as the avatars store it.
pub(crate) fn pattern_names() -> Vec<String> {
    std::iter::once("another".to_string())
        .chain(
            vilago_core::badge::Family::ALL
                .iter()
                .filter_map(|f| serde_json::to_value(f).ok())
                .filter_map(|v| v.as_str().map(str::to_string)),
        )
        .collect()
}

/// **A pattern asked of `change_icon`**: `another`, or a family's name as the
/// avatars store it.
pub(crate) fn pattern_asked(p: &str) -> Option<vilago_core::icons::PatternAsk> {
    use vilago_core::icons::PatternAsk;
    let p = p.trim().to_lowercase();
    if p == "another" {
        return Some(PatternAsk::Another);
    }
    serde_json::from_value::<vilago_core::badge::Family>(Value::String(p))
        .ok()
        .map(PatternAsk::Family)
}

/// **Whether this turn may change the group's icon** (#645): asked by the
/// agent's own person, or by a person in this group. Never by a schedule, a
/// wake, another agent, or a key the harness does not know -- whose address
/// may be anybody's (#655). Decided from the requester's `party`, which the
/// harness resolved by key, and never from its address.
pub(crate) fn may_change_the_room(ctx: &ToolCtx) -> Result<(), &'static str> {
    match &ctx.requester {
        Requester::Owner => Ok(()),
        Requester::System => Err("An icon changes only when a person asks."),
        Requester::Other { party, .. } => {
            let human = match party {
                Some(vilago_core::Party::Human { human }) => human,
                Some(vilago_core::Party::Agent { .. }) => {
                    return Err(
                        "Only a person in this group can have its icon changed, not an agent.",
                    )
                }
                None => return Err("Only someone in this group can change its icon."),
            };
            let Some(here) = &ctx.here else {
                return Err("I can't tell who is in this group just now.");
            };
            if here.contains(&vilago_core::crossing::Person::Human(human.clone())) {
                Ok(())
            } else {
                Err("Only someone in this group can change its icon.")
            }
        }
    }
}

/// **`change_icon`'s checks** (#645): what it records, where, and for whom.
#[cfg(test)]
mod change_icon {
    use crate::tests::ctx_in;
    use crate::tools::groups::colour_asked;
    use crate::*;
    use serde_json::json;
    use vilago_core::badge::{Family, GroupColour, Warm};
    use vilago_core::icons::{Ask, ColourAsk, PatternAsk};

    fn call(ctx: &ToolCtx, args: Value) -> String {
        let out = Registry::standard().call(ctx, "change_icon", &args);
        assert!(out.is_ok(), "the tool failed: {}", out.text());
        out.text().to_string()
    }

    /// A call refused for who asked (#684): `Refused`, not an `Ok` that
    /// says so.
    fn refusal(ctx: &ToolCtx, args: Value) -> String {
        match Registry::standard().call(ctx, "change_icon", &args) {
            Outcome::Refused { reason } => reason,
            other => panic!("not refused: {other:?}"),
        }
    }

    fn asked(ctx: &ToolCtx) -> Vec<Ask> {
        ctx.questions
            .icons
            .claim()
            .unwrap()
            .into_iter()
            .map(|j| j.ask)
            .collect()
    }

    /// Yuki's agent j1 in a group, with Yuki and Sam here, asked by `who`.
    fn in_a_group(tag: &str, who: Requester) -> ToolCtx {
        let root = vilago_core::test_support::scratch(tag);
        let mut ctx = ctx_in(&root, "j1", "grp-abc", who);
        ctx.humans.add_human("sam", "Sam", "sam@x");
        ctx.here = Some(
            [
                vilago_core::crossing::Person::Human(vilago_core::HumanId("yuki".into())),
                vilago_core::crossing::Person::Human(vilago_core::HumanId("sam".into())),
            ]
            .into_iter()
            .collect(),
        );
        ctx
    }

    /// **An icon is a colour and a pattern, never a picture** (#2191): said
    /// first, because an agent asked for a group's icon drew one with
    /// `generate_image`. And a group's icon changes, not its image.
    #[test]
    fn the_description_says_an_icon_is_never_a_picture() {
        let d = Registry::standard()
            .tools()
            .iter()
            .find(|t| t.name == "change_icon")
            .unwrap()
            .description;
        assert!(
            d.starts_with(
                "Change an icon when someone asks. An icon here is a colour and a pattern, \
                 never a picture: nothing is drawn, and no image can be set as one."
            ),
            "{d}"
        );
        assert!(!d.contains("group image"), "{d}");
        assert!(d.contains("a notice that the group's icon changed"), "{d}");
        let said = call(
            &in_a_group("ci-words", Requester::Owner),
            json!({"colour": "teal"}),
        );
        assert!(
            said.contains("a notice that the group's icon changed"),
            "{said}"
        );
        assert!(!said.contains("group image"), "{said}");
    }

    /// **The pattern is an enum in the schema, of what the handler takes**
    /// (#2197): `another` and each family, so a model sent no parameter
    /// descriptions still has the list. The colour stays a free string: it
    /// takes colour words and hues too.
    #[test]
    fn the_pattern_is_an_enum_of_what_the_handler_takes() {
        let r = Registry::standard();
        let t = r.tools().iter().find(|t| t.name == "change_icon").unwrap();
        let allowed: Vec<&str> = t.schema["properties"]["pattern"]["enum"]
            .as_array()
            .expect("the pattern is an enum")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(allowed.len(), 1 + Family::ALL.len(), "{allowed:?}");
        assert_eq!(allowed[0], "another");
        for p in &allowed {
            assert!(super::pattern_asked(p).is_some(), "{p} is not taken");
        }
        for f in Family::ALL {
            let name = serde_json::to_value(f).unwrap();
            assert!(allowed.contains(&name.as_str().unwrap()), "{name}");
        }
        assert!(t.schema["properties"]["colour"].get("enum").is_none());
    }

    /// **A pattern outside the enum is still refused by the handler**
    /// (#2197), in today's words: the enum is what is offered, and not what
    /// enforces it. DeepSeek, sent none, called with "garden", "leaves" and
    /// "scales".
    #[test]
    fn a_pattern_outside_the_enum_is_still_refused_by_the_handler() {
        let ctx = in_a_group("ci-garden", Requester::Owner);
        for p in ["garden", "leaves", "scales"] {
            let said = call(&ctx, json!({"pattern": p}));
            assert!(said.contains("is not a pattern"), "{said}");
            assert!(said.contains("Nothing was changed"), "{said}");
        }
        assert!(asked(&ctx).is_empty(), "nothing was asked for");
    }

    /// **In a group, a colour word, a hue and a pattern are recorded** for the
    /// harness, and the person is told the room will see a notice.
    #[test]
    fn a_group_icon_change_is_recorded() {
        let ctx = in_a_group("ci-group", Requester::Owner);
        let said = call(&ctx, json!({"colour": "teal", "pattern": "dots"}));
        assert!(said.contains("everyone here sees a notice"), "{said}");
        assert_eq!(
            asked(&ctx),
            vec![Ask::Group {
                colour: Some(ColourAsk::Colour(GroupColour::Palette(Warm::Teal))),
                pattern: Some(PatternAsk::Family(Family::Dots)),
            }]
        );
        call(&ctx, json!({"colour": "200"}));
        call(&ctx, json!({"colour": "default", "pattern": "another"}));
        assert_eq!(
            asked(&ctx),
            vec![Ask::Group {
                colour: Some(ColourAsk::Default),
                pattern: Some(PatternAsk::Another),
            }],
            "two asks in one chat merge, the later winning"
        );
    }

    /// **A colour asked is one of the 14** (#1868): "make it red" is Brick, a
    /// brown Walnut, a grey Stone, a hue the nearest, a name itself.
    #[test]
    fn a_colour_asked_is_one_of_the_14() {
        for (said, want) in [
            ("red", Warm::Brick),
            (" RED colour", Warm::Brick),
            ("brown", Warm::Walnut),
            ("silver", Warm::Stone),
            ("graphite", Warm::Stone),
            ("200", Warm::Teal),
            ("0", Warm::Rose),
            ("heather", Warm::Heather),
            ("gold", Warm::Ochre),
        ] {
            assert_eq!(
                colour_asked(said),
                Some(ColourAsk::Colour(GroupColour::Palette(want))),
                "{said:?}"
            );
        }
        assert_eq!(colour_asked("360"), None);
        assert_eq!(colour_asked("default"), Some(ColourAsk::Default));
    }

    /// **Another person in the group may ask; a stranger, a schedule and an
    /// agent may not** -- an agent whose owner is here included.
    #[test]
    fn only_a_person_here_may_change_a_groups_icon() {
        let blue = json!({"colour": "blue"});
        let sam = in_a_group(
            "ci-sam",
            Requester::Other {
                address: "sam@x".into(),
                party: Some(vilago_core::Party::Human {
                    human: vilago_core::HumanId("sam".into()),
                }),
            },
        );
        call(&sam, blue.clone());
        assert_eq!(asked(&sam).len(), 1, "Sam is here");
        for (tag, who) in [
            (
                "ci-stranger",
                Requester::Other {
                    address: "eve@x".into(),
                    party: None,
                },
            ),
            ("ci-system", Requester::System),
            (
                "ci-agent",
                Requester::Other {
                    address: "j2@x".into(),
                    party: Some(vilago_core::Party::Agent {
                        instance: vilago_core::InstanceKey::new("yuki", "j2"),
                    }),
                },
            ),
        ] {
            let ctx = in_a_group(tag, who);
            let said = refusal(&ctx, blue.clone());
            assert!(said.contains("Nothing was changed"), "{tag}: {said}");
            assert!(asked(&ctx).is_empty(), "{tag}: nothing recorded");
        }
        let mut unknown = in_a_group(
            "ci-unknown",
            Requester::Other {
                address: "sam@x".into(),
                party: None,
            },
        );
        unknown.here = None;
        refusal(&unknown, blue);
        assert!(asked(&unknown).is_empty(), "who is here is unknown");
    }

    /// **In the agent's one-to-one, only its own pattern**, and only its
    /// person; a colour is refused with the reason.
    #[test]
    fn a_one_to_one_changes_only_the_agents_pattern() {
        let root = vilago_core::test_support::scratch("ci-direct");
        let direct = vilago_core::ConvId::direct("j1@x", "yuki@x");
        let ctx = ctx_in(&root, "j1", &direct.0, Requester::Owner);
        let said = call(&ctx, json!({"colour": "teal"}));
        assert!(said.contains("comes from my model"), "{said}");
        assert!(asked(&ctx).is_empty());
        let said = call(&ctx, json!({"colour": "teal", "pattern": "rings"}));
        assert!(said.contains("Nothing was changed"), "{said}");
        assert!(
            asked(&ctx).is_empty(),
            "a colour refuses the whole ask, pattern and all"
        );
        call(&ctx, json!({"pattern": "rings"}));
        assert_eq!(
            asked(&ctx),
            vec![Ask::Own {
                pattern: PatternAsk::Family(Family::Rings)
            }]
        );
        let sam = ctx_in(
            &root,
            "j1",
            &direct.0,
            Requester::Other {
                address: "sam@x".into(),
                party: None,
            },
        );
        refusal(&sam, json!({"pattern": "another"}));
        assert!(asked(&sam).is_empty(), "only the agent's person");
    }

    /// Words, hues and patterns it does not know are refused, saying what it
    /// does take.
    #[test]
    fn what_it_does_not_know_is_refused() {
        let ctx = in_a_group("ci-unknown-words", Requester::Owner);
        for args in [
            json!({"colour": "blurple"}),
            json!({"colour": "360"}),
            json!({"pattern": "stripes"}),
            json!({}),
        ] {
            let said = call(&ctx, args.clone());
            assert!(said.contains("Nothing was changed"), "{args}: {said}");
        }
        assert!(asked(&ctx).is_empty());
    }
}

/// **Who may change a group's icon** (#645, #655): decided from the
/// requester's party, which the harness resolved by key, never from the
/// address it shows.
#[cfg(test)]
mod who_may_change_the_icon {
    use super::may_change_the_room;
    use crate::tests::ctx;
    use crate::*;

    #[test]
    fn a_person_here_may_and_nobody_else_may() {
        let sam = vilago_core::HumanId("sam".into());
        let here: vilago_core::crossing::People =
            [vilago_core::crossing::Person::Human(sam.clone())]
                .into_iter()
                .collect();
        let asked = |party: Option<vilago_core::Party>| {
            let mut c = ctx(Requester::Other {
                address: "sam@x".into(),
                party,
            });
            c.here = Some(here.clone());
            may_change_the_room(&c)
        };
        assert!(asked(Some(vilago_core::Party::Human { human: sam })).is_ok());
        assert!(asked(None).is_err(), "another key under Sam's address");
        assert!(asked(Some(vilago_core::Party::Agent {
            instance: vilago_core::InstanceKey::new("sam", "s1"),
        }))
        .is_err());
        assert!(
            asked(Some(vilago_core::Party::Human {
                human: vilago_core::HumanId("ann".into()),
            }))
            .is_err(),
            "a person who is not here"
        );
        assert!(may_change_the_room(&ctx(Requester::Owner)).is_ok());
        assert!(may_change_the_room(&ctx(Requester::System)).is_err());
    }
}
