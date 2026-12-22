//! **What a routed model is sent of the tools** (#1737; Yuki, 2026-11-22:
//! "ship that").
//!
//! A routed agent -- one the harness runs itself, on OpenRouter, Ollama or
//! any OpenAI-format server -- is sent every tool's definition on every round
//! of every turn. So it is sent the harness's own tools short: each
//! description cut to its first sentence, and no parameter's description,
//! but for the few sentences a rule lives in ([`KEPT`]).
//!
//! MEASURED 2026-11-21/22 (#1737, the agent behaviour eval's `tools-lean`,
//! three runs a side on today's prompts, judged by Opus): DeepSeek v4.1 Flash
//! passed 46, 42 and 38 of 65 with the whole tools and 43, 41 and 42 with the
//! short ones; Hy4 Flash 41, 37 and 38, and 40, 37 and 39. The means are the
//! same, 42.0 and 38.7, and each run read 56% less: 5.9M tokens to 2.6M, and
//! 5.0M to 2.2M. The cut here is that variant's (#1737 step 3's
//! `variants.py`, in this repo's history before #1945: its
//! `tools_first_sentence` and `strip_descriptions`), so what a routed agent
//! is sent is what was measured, and the kept sentences besides.
//!
//! **A spawned CLI is served the whole tools**, over MCP: Claude Code loads
//! ours only when it needs one, so a cut saves it nothing (#1737 Step 3), and
//! Codex wasn't measured. **An adopted tool is sent as its server wrote it**
//! (Ponto step 9b): its description is all a model knows of it, and none was
//! measured.

use serde_json::{Map, Value};

use crate::{Registry, Tool};

/// **Where a rule lives in a tool's definition**, kept whole when the rest of
/// it is cut: the tool's sentences that start so, and the parameters whose
/// descriptions stay.
pub(crate) struct Kept {
    pub tool: &'static str,
    pub sentences: &'static [&'static str],
    pub parameters: &'static [&'static str],
}

/// The rules a routed agent would lose with the cut (Yuki, 2026-11-22). A
/// change to one of these sentences that no longer starts so fails
/// `every_kept_sentence_and_parameter_is_still_there`, rather than dropping
/// the rule from every routed turn without a word. One entry per tool.
pub(crate) const KEPT: [Kept; 7] = [
    // Routed agents get no plugin. Keep the offer to help with a public
    // bug report and the name they need to read the skill (#2341).
    Kept {
        tool: "read_skill",
        sentences: &["report-a-bug: "],
        parameters: &[],
    },
    // A note's summary first, its 500 characters, a wait's note is the
    // question; the documents a close names. And urgent, stat and not_urgent
    // are your person's word (Yuki, 2026-11-22, j2's point 3 on #1877).
    Kept {
        tool: "task_act",
        sentences: &["Urgent, stat and not_urgent are your person's word"],
        parameters: &["note", "files", "to"],
    },
    // A soul can't change a built-in rule (#1852, part 3).
    Kept {
        tool: "edit_agent",
        sentences: &["A soul can't change what is built in for every agent"],
        parameters: &[],
    },
    // Urgent and stat only when your person, here, says so (Yuki, 2026-11-22,
    // j2's point 3 on #1877), and a call when done only when they ask (Yuki,
    // the same day, t8944). The code refuses each off their word anyway
    // (`tasks`' `their_word`, and `call_when_done`'s own check); this is so a
    // routed agent doesn't try.
    //
    // And related tasks share one tag (#2080, §5a; Yuki, 29 Nov, 19:09), and a
    // tag your person names goes in `tags`, not in the title (§5).
    Kept {
        tool: "assign_task",
        sentences: &[
            "Use `after` when this must wait",
            "Related tasks share one tag",
        ],
        parameters: &["urgent", "stat", "call_when_done", "tags"],
    },
    Kept {
        tool: "take_on",
        sentences: &[
            "Use `after` when this must wait",
            "Related tasks share one tag",
        ],
        parameters: &["urgent", "stat", "call_when_done", "tags"],
    },
    // **An icon is a colour and a pattern, never a picture** (#2191, #2197):
    // a routed model sent only "Change an icon when someone asks." raised a
    // row to draw one. And in a one-to-one it changes the agent's own pattern
    // only. Which patterns exist is the schema's enum, which the cut keeps.
    Kept {
        tool: "change_icon",
        sentences: &[
            "An icon here is a colour and a pattern, never a picture",
            "In your one-to-one with your person, it changes only YOUR pattern",
        ],
        parameters: &[],
    },
    Kept {
        tool: "generate_image",
        sentences: &["Not for an icon"],
        parameters: &[],
    },
];

/// **The tools of `registry` as a routed model is sent them**: the
/// harness's own cut by [`routed_def`], and an adopted one whole.
pub fn routed_defs(registry: &Registry) -> Vec<vilago_core::ToolDef> {
    let adopted = registry.adopted_names();
    registry
        .offered()
        .map(|t| {
            if adopted.contains(&t.name) {
                whole(t)
            } else {
                routed_def(t)
            }
        })
        .collect()
}

/// One of the harness's own tools, as a routed model is sent it.
pub fn routed_def(t: &Tool) -> vilago_core::ToolDef {
    let kept = KEPT.iter().find(|k| k.tool == t.name);
    let mut description = first_sentence(t.description).to_string();
    for start in kept.map_or(&[][..], |k| k.sentences) {
        if let Some(s) = sentence_from(t.description, start) {
            if !description.contains(s) {
                description.push(' ');
                description.push_str(s);
            }
        }
    }
    let mut schema = without_descriptions(&t.schema);
    for p in kept.map_or(&[][..], |k| k.parameters) {
        if let (Some(whole), Some(props)) = (
            t.schema.get("properties").and_then(|ps| ps.get(*p)),
            schema.get_mut("properties").and_then(Value::as_object_mut),
        ) {
            props.insert((*p).to_string(), whole.clone());
        }
    }
    vilago_core::ToolDef {
        name: t.name.to_string(),
        description,
        schema,
    }
}

/// `t` as the MCP server lists it: how an adopted tool is sent, and every
/// tool on a call (`Surface::new`).
pub(crate) fn whole(t: &Tool) -> vilago_core::ToolDef {
    vilago_core::ToolDef {
        name: t.name.to_string(),
        description: t.description.to_string(),
        schema: t.schema.clone(),
    }
}

/// `text` up to and with the first `.`, `!` or `?` that whitespace follows,
/// or all of it: `re.split(r"(?<=[.!?])\s", text, maxsplit=1)[0]`, as the
/// measured variant cut it.
pub(crate) fn first_sentence(text: &str) -> &str {
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if matches!(c, '.' | '!' | '?') && chars.peek().is_some_and(|(_, n)| n.is_whitespace()) {
            return &text[..i + c.len_utf8()];
        }
    }
    text
}

/// The sentence of `text` that starts with `start`, if it has one.
fn sentence_from<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    text.find(start).map(|at| first_sentence(&text[at..]))
}

/// `schema` with every `description` taken out, but not a property named
/// so: under `properties` each key is a parameter's name.
pub(crate) fn without_descriptions(schema: &Value) -> Value {
    match schema {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(k, _)| k.as_str() != "description")
                .map(|(k, v)| {
                    let v = match (k.as_str(), v) {
                        ("properties", Value::Object(ps)) => Value::Object(
                            ps.iter()
                                .map(|(n, s)| (n.clone(), without_descriptions(s)))
                                .collect::<Map<_, _>>(),
                        ),
                        _ => without_descriptions(v),
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(without_descriptions).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool<'a>(r: &'a Registry, name: &str) -> &'a Tool {
        r.tools()
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("{name} is a standard tool"))
    }

    fn has_a_description(v: &Value) -> bool {
        match v {
            Value::Object(m) => m.iter().any(|(k, v)| {
                k == "description"
                    || match (k.as_str(), v) {
                        ("properties", Value::Object(ps)) => ps.values().any(has_a_description),
                        _ => has_a_description(v),
                    }
            }),
            Value::Array(a) => a.iter().any(has_a_description),
            _ => false,
        }
    }

    /// The cut is the measured variant's: up to the first sentence's end,
    /// where whitespace follows the stop, and not at a stop inside a word.
    #[test]
    fn a_description_is_cut_after_its_first_sentence() {
        assert_eq!(first_sentence("Move a task. Then more."), "Move a task.");
        assert_eq!(first_sentence("Is it? Yes."), "Is it?");
        assert_eq!(first_sentence("Read v1.2 now.\nMore."), "Read v1.2 now.");
        assert_eq!(first_sentence("No stop at all"), "No stop at all");
        assert_eq!(first_sentence("Ends here."), "Ends here.");
        assert_eq!(first_sentence("Héllo wörld! Next"), "Héllo wörld!");
    }

    /// Every description goes, nested ones too, and a parameter that happens
    /// to be called `description` stays, without its own.
    #[test]
    fn a_schema_loses_every_description_but_not_a_parameter_named_so() {
        let schema = json!({
            "type": "object",
            "description": "the whole",
            "properties": {
                "description": {"type": "string", "description": "the event's text"},
                "items": {"type": "array", "items": {"type": "string", "description": "a path"}},
                "then": {"type": "object", "description": "a task",
                         "properties": {"note": {"type": "string", "description": "a line"}}}
            },
            "required": ["description"]
        });
        assert_eq!(
            without_descriptions(&schema),
            json!({
                "type": "object",
                "properties": {
                    "description": {"type": "string"},
                    "items": {"type": "array", "items": {"type": "string"}},
                    "then": {"type": "object", "properties": {"note": {"type": "string"}}}
                },
                "required": ["description"]
            })
        );
    }

    /// **Each of the harness's tools is sent short**: its first sentence, and
    /// not one parameter's description, but where [`KEPT`] says.
    #[test]
    fn a_routed_model_is_sent_each_tool_short() {
        let r = Registry::standard();
        for t in r.tools() {
            let d = routed_def(t);
            assert_eq!(d.name, t.name);
            if KEPT.iter().any(|k| k.tool == t.name) {
                continue;
            }
            assert_eq!(d.description, first_sentence(t.description), "{}", t.name);
            assert!(!has_a_description(&d.schema), "{}: {}", t.name, d.schema);
            assert_eq!(d.schema, without_descriptions(&t.schema), "{}", t.name);
        }
        let whole: usize = r.tools().iter().map(|t| t.description.len()).sum();
        let short: usize = r
            .tools()
            .iter()
            .map(|t| routed_def(t).description.len())
            .sum();
        assert!(short * 3 < whole, "{short} of {whole} characters");
    }

    /// **The rules stay whole** (Yuki, 2026-11-22): `task_act`'s note and
    /// files and its sentence that urgent and stat are your person's word,
    /// and `edit_agent`'s sentence that a soul can't change what is built in.
    #[test]
    fn the_rules_in_task_act_and_edit_agent_are_sent_whole() {
        let r = Registry::standard();
        let task_act = tool(&r, "task_act");
        let sent = routed_def(task_act);
        for p in ["note", "files", "to"] {
            assert_eq!(
                sent.schema["properties"][p], task_act.schema["properties"][p],
                "task_act's {p}"
            );
            assert!(sent.schema["properties"][p]["description"].is_string());
        }
        assert!(sent.schema["properties"]["links"]
            .get("description")
            .is_none());
        assert!(sent.schema["properties"]["then"]["properties"]["note"]
            .get("description")
            .is_none());
        assert_eq!(
            sent.description,
            format!(
                "{} Urgent, stat and not_urgent are your person's word, said to you here: urgent \
                 puts it next in its agent's queue in its room, stat starts it at once, pausing \
                 one task that agent runs if it has no room for another, and not_urgent puts it \
                 back in turn.",
                first_sentence(task_act.description)
            )
        );

        let edit_agent = tool(&r, "edit_agent");
        let sent = routed_def(edit_agent);
        assert_eq!(
            sent.description,
            format!(
                "{} A soul can't change what is built in for every agent -- the vilago style, \
                 a task note's 500 characters, one task_act per row: this refuses a soul that \
                 tries, and you tell your person the rule is built in and offer what works, \
                 such as a file named in `files` for anything longer than a note.",
                first_sentence(edit_agent.description)
            )
        );
        assert!(!has_a_description(&sent.schema), "{}", sent.schema);
    }

    /// **Urgent, stat and a call when done are your person's word** (Yuki,
    /// 2026-11-22, j2's point 3 on #1877 and t8944): `assign_task`'s and
    /// `take_on`'s `urgent`, `stat` and `call_when_done` keep their "True only
    /// when your person, here, ..." whole, and their other parameters are cut
    /// as any are. The code refuses each off their word anyway; this is so a
    /// routed agent doesn't try.
    #[test]
    fn urgent_stat_and_call_when_done_are_sent_as_your_persons_word() {
        let r = Registry::standard();
        for name in ["assign_task", "take_on"] {
            let t = tool(&r, name);
            let sent = routed_def(t);
            for p in ["urgent", "stat", "call_when_done"] {
                assert_eq!(
                    sent.schema["properties"][p], t.schema["properties"][p],
                    "{name}'s {p}"
                );
                let said = sent.schema["properties"][p]["description"]
                    .as_str()
                    .unwrap_or_default();
                assert!(
                    said.starts_with("True only when your person, here, "),
                    "{name}'s {p}: {said:?}"
                );
            }
            // Each has a description to cut (j2 on #1884): a parameter the
            // tool hasn't got has none either, and would pass unseen.
            for p in ["title", "pointer"] {
                assert!(
                    t.schema["properties"][p]["description"].is_string(),
                    "{name} has a {p} with a description"
                );
                assert!(
                    sent.schema["properties"][p].get("description").is_none(),
                    "{name}'s {p}"
                );
            }
            // **And `after`'s rule** (#2256 PR 4) **and related tasks share
            // one tag** (#2080, §5a), each kept whole.
            let sentence = |start: &str| {
                t.description
                    .find(start)
                    .map(|at| first_sentence(&t.description[at..]))
                    .expect("the sentence")
            };
            assert_eq!(
                sent.description,
                format!(
                    "{} {} {}",
                    first_sentence(t.description),
                    sentence("Use `after` when this must wait"),
                    sentence("Related tasks share one tag")
                ),
                "{name}"
            );
        }
    }

    /// **A routed model is sent what an icon is, and which patterns exist**
    /// (#2197): `change_icon`'s sentence that it is a colour and a pattern,
    /// never a picture, and its one-to-one sentence; the `pattern` enum, with
    /// no description, and `colour` still a plain string; and
    /// `generate_image`'s "Not for an icon". Evals #39: DeepSeek, sent only
    /// the first sentences, invented patterns, and a Sonnet run raised a row
    /// to draw the icon.
    #[test]
    fn a_routed_model_is_sent_what_an_icon_is_and_which_patterns_exist() {
        let r = Registry::standard();
        let icon = routed_def(tool(&r, "change_icon"));
        assert!(
            icon.description
                .starts_with("Change an icon when someone asks. "),
            "{}",
            icon.description
        );
        for s in [
            "An icon here is a colour and a pattern, never a picture: nothing is drawn, \
             and no image can be set as one.",
            "In your one-to-one with your person, it changes only YOUR pattern: your \
             colour comes from your model, and your ring from your effort.",
        ] {
            assert!(icon.description.contains(s), "{}", icon.description);
        }
        assert!(!icon.description.contains("brick"), "the colours stay cut");
        let patterns: Vec<Value> = [
            "another",
            "checker",
            "dots",
            "v-stripes",
            "h-stripes",
            "diagonal",
            "pie",
            "rings",
            "spokes",
        ]
        .iter()
        .map(|p| json!(p))
        .collect();
        assert_eq!(
            icon.schema["properties"]["pattern"],
            json!({"type": "string", "enum": patterns})
        );
        assert_eq!(
            icon.schema["properties"]["colour"],
            json!({"type": "string"})
        );
        assert!(!has_a_description(&icon.schema), "{}", icon.schema);

        let image = routed_def(tool(&r, "generate_image"));
        assert!(
            image.description.ends_with(
                "Not for an icon: a group's icon, or your own, is a colour and a pattern set \
                 with `change_icon`, and a picture can't become one."
            ),
            "{}",
            image.description
        );
        assert!(!has_a_description(&image.schema), "{}", image.schema);
    }

    /// **[`KEPT`] names each tool once** (j2 on #1884): [`routed_def`] takes
    /// the first entry a tool has, so a second would be ignored without a
    /// word.
    #[test]
    fn kept_names_each_tool_once() {
        let mut seen = std::collections::BTreeSet::new();
        for k in &KEPT {
            assert!(seen.insert(k.tool), "{} is in KEPT twice", k.tool);
        }
    }

    /// **A kept rule can't drop out unseen**: each tool [`KEPT`] names is a
    /// standard tool, each sentence it keeps starts exactly once in that
    /// tool's description, and each parameter is the tool's, with a
    /// description.
    #[test]
    fn every_kept_sentence_and_parameter_is_still_there() {
        let r = Registry::standard();
        for k in &KEPT {
            let t = tool(&r, k.tool);
            for s in k.sentences {
                assert_eq!(t.description.matches(s).count(), 1, "{}: {s:?}", k.tool);
                assert!(routed_def(t).description.contains(s), "{}: {s:?}", k.tool);
            }
            for p in k.parameters {
                assert!(
                    t.schema["properties"][*p]["description"].is_string(),
                    "{}'s {p}",
                    k.tool
                );
            }
        }
    }

    /// **A routed turn's surface is short, and any other whole** (j2 on
    /// #1877): `Surface::routed` lists what [`routed_defs`] makes, reserve
    /// and all, and `Surface::new`, which a call uses, each tool as it is.
    #[test]
    fn a_routed_surface_is_short_and_a_calls_whole() {
        use crate::tests::ctx;
        use crate::{Requester, Surface};
        use vilago_core::ToolSurface as _;
        let r = || Registry::standard().only(&["search_room", "task_act"]);
        let named = |defs: &[vilago_core::ToolDef], n: &str| {
            defs.iter().find(|d| d.name == n).cloned().unwrap()
        };
        let routed = Surface::routed(r(), Box::new(|| ctx(Requester::Owner)));
        assert_eq!(routed.list(), routed_defs(&r()).as_slice());
        assert_eq!(
            routed.list_within(0),
            &[named(&routed_defs(&r()), "task_act")][..]
        );
        let plain = Surface::new(r(), Box::new(|| ctx(Requester::Owner)));
        let standard = r();
        assert_eq!(plain.list().len(), 2);
        for (d, t) in plain.list().iter().zip(standard.tools()) {
            assert_eq!(d, &whole(t), "{}", t.name);
        }
        let why = "use it before asking somebody to repeat themselves";
        assert!(named(plain.list(), "search_room").description.contains(why));
        assert!(!named(routed.list(), "search_room")
            .description
            .contains(why));
    }

    /// **An adopted tool is sent as its server wrote it**, beside the
    /// harness's own cut ones.
    #[test]
    fn an_adopted_tool_is_sent_whole() {
        let schema = json!({"type": "object", "properties": {
            "q": {"type": "string", "description": "What to look for. Any words."}}});
        let r = Registry::standard().with_adopted(vec![crate::AdoptedTool {
            name: "notes_search".into(),
            description: "Search the notes. Matches words anywhere.".into(),
            schema: schema.clone(),
            read_only: true,
            destructive: false,
            connection: "notes".into(),
            tool: "search".into(),
        }]);
        let defs = routed_defs(&r);
        let adopted = defs.iter().find(|d| d.name == "notes_search").unwrap();
        assert_eq!(
            adopted.description,
            "Search the notes. Matches words anywhere."
        );
        assert_eq!(adopted.schema, schema);
        let recall = defs.iter().find(|d| d.name == "recall").unwrap();
        assert_eq!(recall, &routed_def(tool(&r, "recall")));
    }
}
