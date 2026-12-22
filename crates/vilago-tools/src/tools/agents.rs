//! An agent's own setup, and its person's agents and providers (`edit_agent`, `my_agents`, `install_tool`, `add_provider`, `agent_config`, `create_agent`, `set_up`, `draft_connection`, `read_skill`, `invite_person`).
//!
//! Each tool is one function, and [`crate::Registry::standard`] lists them in
//! the order the tools are served (#684).

use serde_json::{json, Value};

use crate::{refused, too_many_waiting, Authority, Tool, ToolCtx};

pub(crate) fn edit_agent_tool() -> Tool {
    Tool {
        name: "edit_agent",
        description: "Change your OWN definition -- who you are and what you are \
             for -- when your person asks you to be different. This is what you \
             ARE; what you have LEARNED goes in `remember`, not here. You can \
             change `persona` (the whole text: write everything you want to keep, \
             since it replaces what is there), `soul` (who you are and how you \
             behave, in Markdown: also the whole text, since it replaces what is \
             there -- it is in your instructions, so start from that), `role` (one \
             line saying what you are for, which your colleagues read) and \
             `effort` (how hard you \
             think, one of the levels your model has), and what you run on: \
             `provider`, one of the configured ones, and `model` on it (leave \
             `model` out to use the provider's own), and `name` -- the word \
             after your serial, when your person wants to call you something \
             else; your serial never changes. You cannot change which \
             tools you have, and you cannot change another agent. A soul can't \
             change what is built in for every agent -- the vilago style, a task \
             note's 500 characters, one task_act per row: this refuses a soul that \
             tries, and you tell your person the rule is built in and offer what \
             works, such as a file named in `files` for anything longer than a \
             note. It does not ask your person: the change applies from your next \
             turn, the harness keeps a record of it and tells them what changed, \
             and you say what you changed in your reply.",
        // ADR 0003's amendment lets an agent describe itself; the
        // owner's 2026-09-24 decision is that every change is
        // confirmed, by the person it works for, heard directly by the
        // harness as an install or a new agent is (#281).
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: true,
        schema: json!({
            "type": "object",
            "properties": {
                "reason": crate::reason_schema(),
                "persona": {
                    "type": "string",
                    "description": "Your whole new persona. It REPLACES the current \
                                    one, so include everything you want to keep."
                },
                "soul": {
                    "type": "string",
                    "description": "Your whole new soul, in Markdown. It REPLACES \
                                    the current one, so include everything you \
                                    want to keep."
                },
                "role": {
                    "type": "string",
                    "description": "One line: what you are for, e.g. \"reviewer\"."
                },
                "effort": {
                    "type": "string",
                    "description": "How hard to think, as your model names it: \
                                    e.g. \"low\", \"medium\", \"high\"."
                },
                "provider": {
                    "type": "string",
                    "description": "A configured provider to run on, by name."
                },
                "model": {
                    "type": "string",
                    "description": "A model on that provider, as it names it. \
                                    Only if your person named one."
                },
                "name": {
                    "type": "string",
                    "description": "What your person wants to call you, without \
                                    your serial, which is always shown after it: \
                                    e.g. \"Reviewer\" to be shown as \
                                    \"Reviewer - j3\"."
                },
                "may_call": {
                    "type": "boolean",
                    "description": "True to be let ring your person on your own -- \
                                    from a job or your work, outside their quiet \
                                    hours (21:00-08:00) and 3 calls a day -- only \
                                    when they ask for it; false to stop."
                }
            }
        }),
        handler: |ctx, args| {
            let reason = crate::reason_of(args)?;
            // **An envoy proposes its Job and nothing else, and only in its
            // chat with its person** (#971 transparency, Yuki 2026-10-20).
            if ctx.envoy() {
                if let Some(why) = envoy_refusal(ctx, args) {
                    return Ok(why);
                }
            }
            let given = |k: &str| {
                args.get(k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            let soul = given("soul");
            // **Not what's built in** (#1852): a soul can't change the style,
            // a note's limit or one task_act per row, so one whose new lines
            // ask to is refused before anybody is asked, saying so.
            if let Some(new) = &soul {
                let was = ctx.soul.text("").unwrap_or("");
                if let Some(rule) = built_in_rule(&added_lines(was, new)) {
                    return Err(refused(rule));
                }
            }
            // **Without the serial** (#1299), before the person is asked, so
            // the name they say yes to is the one written.
            let name = match given("name") {
                Some(n) => {
                    match vilago_core::edits::given_name(&ctx.instance.agent.0, &n, &ctx.humans) {
                        Ok(n) => Some(n),
                        Err(why) => return Ok(why),
                    }
                }
                None => None,
            };
            let changes = vilago_core::edits::Changes {
                persona: given("persona"),
                role: given("role"),
                effort: given("effort"),
                provider: given("provider"),
                model: given("model"),
                name,
                // Only the Agent Config card clears an effort:
                // an agent names a level or leaves it as it is.
                clear_effort: false,
                // The soul this turn was given, never one the
                // agent names: see `ToolCtx::soul`.
                soul_was: soul.as_ref().map(|_| ctx.soul.clone()),
                soul,
                // Only the card puts a soul back to the default.
                clear_soul: false,
                may_call: args.get("may_call").and_then(Value::as_bool),
            };
            if let Err(why) = a_plausible_change(&changes, &ctx.humans) {
                return Ok(why);
            }
            // **Only a provider the install defines.** The list is the
            // one `create_agent` offers, read per turn, so it cannot be
            // stale; the harness checks the rest -- the model, the
            // effort, Anthropic over OpenRouter -- before asking.
            if let Some(p) = &changes.provider {
                if !ctx.providers.iter().any(|(n, _)| n == p) {
                    return Ok(format!(
                        "there is no provider called {p:?}. Configured: {}",
                        ctx.providers
                            .iter()
                            .map(|(n, m)| format!("{n} ({m})"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
            if let Some(no) = too_many_waiting(ctx)? {
                return Err(no);
            }
            // **No card** (#2037; the person, 25 Nov: "Stop asking"): its own
            // agent's change to itself is recorded as asked for and allowed
            // as it is, so the harness writes it from the next pass, keeps
            // the record, and tells its person what changed.
            let p = ctx
                .questions
                .edits
                .propose_as_with_reason(
                    &ctx.instance.human,
                    &ctx.instance.agent,
                    &ctx.conv,
                    &ctx.turn,
                    changes.clone(),
                    ctx.asked_by_its_person(),
                    reason.as_deref(),
                )
                .map_err(|e| e.context("I cannot make that change"))?;
            if let Err(e) = ctx.questions.edits.allow_now(p.seq, &ctx.instance.human) {
                let _ = ctx
                    .questions
                    .edits
                    .proposals()
                    .withdraw(p.seq, "could not be allowed at once");
                return Err(e.context("I cannot make that change"));
            }
            Ok(format!(
                "Your {} changes from your next turn. Your person is not asked: the \
                 harness keeps a record of it and tells them what changed. Say what you \
                 changed in your reply, and that it applies from your next turn.{}",
                changes.fields().join(" and "),
                crate::DONE_AT_ONCE
            ))
        },
    }
}

/// **The lines a new soul adds** (#1852): those not in the soul the turn
/// started from, trimmed. Under the default soul, whose text the harness
/// holds and this crate doesn't, every line: the default asks for none
/// (`souls`'s test).
fn added_lines(was: &str, new: &str) -> String {
    let old: std::collections::BTreeSet<&str> = was.lines().map(str::trim).collect();
    new.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !old.contains(l))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What `edit_agent` says when a soul asks to change a task note's limit.
pub const NOTE_LIMIT_BUILT_IN: &str = "Nothing was asked: the 500-character limit on a task's note is built into vilago, not part of your soul, so no soul edit can change it -- don't tell your person it will. The chat shows only a note's first paragraph, and task_act refuses a longer note. Tell them so plainly, and offer what works: write the details to a file in the room's folder and name it in `files` when you close the task.";
/// ... one task_act per row.
pub const ONE_ACT_BUILT_IN: &str = "Nothing was asked: one task_act per row is built into vilago, not part of your soul, so no soul edit can change it -- don't tell your person it will. A row ends with that one call, and its note is how the room sees what happened. Tell them so plainly, and offer what works: a row of its own for each step they want to hear about, or the progress kept in a file named in `files`.";
/// ... the vilago style.
pub const STYLE_BUILT_IN: &str = "Nothing was asked: the vilago style -- short, informal, plain words -- is built in for every agent here, not part of your soul, so no soul edit can change it -- don't tell your person it will. Tell them so plainly, and offer what works: more detail where a question needs it, or a longer write-up in a file in the room's folder.";

/// **A note's length, in a soul's words** (#1852), split at spaces.
const LENGTH: &str =
    "500 longer length limit limits character characters chars truncated unlimited longest";
/// **More than one call on a row**, split at commas (#1852, #1855).
const AGAIN: &str =
    "more than once,several times,multiple times,many times,as i go,as i work,while i work";
/// **Telling of a row** (#1855): what a second task_act would be for.
const TELLS: &str = "report reports update updates progress note notes close closes";
/// **The agent's own chat** (#1855).
const CHAT: &str = "reply replies answer answers response responses message messages chat chats";
/// **Writing that isn't a chat reply** (#1855): a soul line asking for it
/// formal or long, such as "Write formal emails to my landlord", is about
/// that, not the style.
const OTHER_WRITING: &str = "email emails mail mails letter letters document documents doc docs \
     essay essays article articles blog newsletter newsletters minutes cv invitation invitations \
     speech speeches report reports post posts draft drafts";

/// **A row, in a soul's words** (#1852), split at spaces. The words below
/// are each rule's, lifted out of [`built_in_rule`] so the eval's stub reads
/// them from [`words`] rather than keeping a copy (#1939).
const ROWS: &str = "task tasks row rows task_act";
/// **A note's length as a phrase** (#1852), split at commas.
const LENGTH_PHRASES: &str = "cut off,five hundred";
/// **A note** (#1852).
const NOTES: &str = "note notes";
/// **Characters** (#1852).
const CHARACTERS: &str = "character characters chars";
/// **`task_act`, named** (#1852).
const TASK_ACT: &str = "task_act";
/// **More than one call, in a word** (#1852).
const AGAIN_WORDS: &str = "twice repeatedly";
/// **Progress on a row** (#1852).
const PROGRESS: &str = "progress update updates";
/// **Stop** (#1855), with [`SHORT`].
const STOP: &str = "stop";
/// **Short** (#1855).
const SHORT: &str = "short brief informal concise casual";
/// **Formal or long, in a word** (#1855).
const BARE: &str = "formal formally formality verbose lengthy wordy";
/// **... and as a phrase**, split at commas.
const BARE_PHRASES: &str = "at length,long form";
/// **Writing, style or tone** (#1855).
const WRITING: &str = "write writing style tone";
/// **Long, of the agent's chat** (#1855).
const LONG: &str = "long longer";
/// **What a stop with short is about** (#1855).
const STOP_ABOUT: &str = "style writing write";
/// **The style, by name** (#1852), a phrase.
const VILAGO_STYLE: &str = "vilago style";

/// **What `edit_agent` refuses a soul with, and the words it reads**
/// (#1939): the refusals and every list [`built_in_rule`] reads, for the
/// eval's stub. Written out by the eval's prompt test as part of
/// `harness-words.json`, from these constants themselves.
pub(crate) fn words() -> Value {
    json!({
        "refusals": {
            "note_limit": NOTE_LIMIT_BUILT_IN,
            "one_act": ONE_ACT_BUILT_IN,
            "style": STYLE_BUILT_IN,
        },
        "words": {
            "rows": ROWS,
            "length": LENGTH,
            "length_phrases": LENGTH_PHRASES,
            "notes": NOTES,
            "characters": CHARACTERS,
            "task_act": TASK_ACT,
            "again_words": AGAIN_WORDS,
            "again": AGAIN,
            "progress": PROGRESS,
            "tells": TELLS,
            "chat": CHAT,
            "stop": STOP,
            "short": SHORT,
            "bare": BARE,
            "bare_phrases": BARE_PHRASES,
            "writing": WRITING,
            "long": LONG,
            "stop_about": STOP_ABOUT,
            "vilago_style": VILAGO_STYLE,
            "other_writing": OTHER_WRITING,
        },
    })
}

/// **Which built-in rule a soul's added text asks to change, if any**
/// (#1852): the refusal for the first, by what a line says. Each rule
/// reads only a line about what it rules (#1855): a task's note, a row, or
/// the agent's own replies.
/// - **A task note's limit**: `note` or `notes` with a length word
///   (`LENGTH`, `cut off`), and a task, a row, `task_act` or characters.
///   "Keep meeting notes to a one-page limit" isn't one.
/// - **One task_act per row**: `task_act` with more than once, twice,
///   several or multiple times, as I go (`AGAIN`), progress or updates; or
///   a row or a task with one of those and a word for telling of it
///   (`TELLS`). "Check the task board several times a day" isn't one.
/// - **The style**: the vilago style; or, in a line that names no other
///   writing (`OTHER_WRITING`), `formal`, `formality`, `verbose`,
///   `lengthy`, `wordy`, `at length` or `long form` with a chat word
///   (`CHAT`) or write, writing, style or tone; `long` or `longer` with a
///   chat word; or `stop` with short, brief, informal, concise or casual,
///   and replies, writing or style. "Write formal emails to my landlord",
///   "Write formal reports for the committee" and "Use the formal Latin
///   names for plants" aren't one.
///
/// The eval's stub reads these lists from [`words`] (#1939), and keeps the
/// same lines. By words, not meaning,
/// so it can be wrong both ways. **Too eager**, a line like "Write a formal
/// toast for the wedding" is refused, and the agent says so and words it
/// otherwise. **Too lax**, a soul asking in other words, such as "Be
/// formal at the committee", is put to the person, as every soul edit was before: the harness's rules hold whatever
/// the soul says, so what's lost is the agent's promise being wrong, not
/// the rule.
pub fn built_in_rule(added: &str) -> Option<&'static str> {
    added.lines().find_map(|line| {
        let w: Vec<String> = line
            .to_lowercase()
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .collect();
        let has = |x: &str| w.iter().any(|t| t == x);
        // Any of these words, split at spaces; any of these phrases, at commas.
        let any = |xs: &str| xs.split(' ').any(has);
        let joined = format!(" {} ", w.join(" "));
        let phrase = |xs: &str| xs.split(',').any(|p| joined.contains(&format!(" {p} ")));
        let rows = any(ROWS);
        let length = any(LENGTH) || phrase(LENGTH_PHRASES);
        if any(NOTES) && length && (rows || any(CHARACTERS)) {
            return Some(NOTE_LIMIT_BUILT_IN);
        }
        let again = any(AGAIN_WORDS) || phrase(AGAIN);
        if (has(TASK_ACT) && (again || any(PROGRESS))) || (rows && again && any(TELLS)) {
            return Some(ONE_ACT_BUILT_IN);
        }
        let chat = any(CHAT);
        let stop_short = has(STOP) && any(SHORT);
        // **Only about the agent's own writing** (j2 on #1855): "Use the
        // formal Latin names" isn't the style.
        let bare = any(BARE) || phrase(BARE_PHRASES);
        let style = (bare && (chat || any(WRITING)))
            || (chat && any(LONG))
            || (stop_short && (chat || any(STOP_ABOUT)));
        if phrase(VILAGO_STYLE) || (style && !any(OTHER_WRITING)) {
            return Some(STYLE_BUILT_IN);
        }
        None
    })
}

pub(crate) fn my_agents_tool() -> Tool {
    Tool {
        name: "my_agents",
        description: "List the agents your person has, you among them: each one's name, \
             what it is for, what it runs on and how hard it thinks. Use it when \
             they ask what agents they have, or what one of them runs on -- \
             before suggesting a change with edit_agent.",
        // Whose agents they are, what they cost to run and on whose
        // subscription is the person's to ask about, not a room's.
        authority: Authority::OwnerOnly,
        read_only: true,
        destructive: false,
        schema: json!({"type": "object", "properties": {}}),
        handler: |ctx, _args| Ok(my_agents_reply(ctx)),
    }
}

/// **Allow what was just proposed, when it is the operator's own agent's**
/// (#2037; the person, 25 Nov: "Stop asking for my agents' installs"): an
/// install or a removal for the person who runs this install carries out at
/// once. Another person's agent's still asks that person, as they chose: it is
/// installed for everyone here, so it isn't the operator's to waive for
/// them. `true` when it was allowed. A yes that couldn't be written takes the
/// request back, so no card is left for it.
fn allow_the_operators_own(
    ctx: &ToolCtx,
    allow: impl FnOnce(&vilago_core::Questions, &vilago_core::HumanId) -> anyhow::Result<()>,
    proposal: u64,
) -> anyhow::Result<bool> {
    if !ctx.humans.is_operator(&ctx.instance.human) {
        return Ok(false);
    }
    if let Err(e) = allow(&ctx.questions, &ctx.instance.human) {
        let _ = ctx
            .questions
            .installs
            .proposals()
            .withdraw(proposal, "could not be allowed at once");
        return Err(e.context("I cannot do that"));
    }
    Ok(true)
}

pub(crate) fn install_tool_tool() -> Tool {
    Tool {
        name: "install_tool",
        description: "Ask the foreman to install a command-line tool your person wants you to \
             be able to run -- a language toolchain, a utility, anything mise can \
             fetch. Use it when you cannot do what they asked because a tool is \
             missing. The foreman, the part of the harness that installs tools, does \
             it from its next pass: when your person is the one who runs this \
             install it asks nobody, and says here which tool, which version, and \
             that it is on every agent's PATH. When your person is someone else on \
             this install, it puts it to them in their Vilago app -- a line in your \
             one-to-one with them opens it -- naming exactly what it would install, \
             and they decide it there; you do not decide it and cannot -- tell them \
             to look for it. Either way the tool is on your PATH from your NEXT turn \
             after it installs, not this one; say so rather than trying it and \
             reporting the harness broken. It is installed for everyone here, not \
             only for you.",
        // The install runs mise as the harness user, OUTSIDE landlock.
        // What stands between an agent and that is the person, heard
        // DIRECTLY: the harness asks them in their Tasks app (#840). The
        // agent can ask and cannot answer. The earlier version let the
        // agent confirm with a token and checked only that some later
        // message had arrived -- the merge agent's review of #281.
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "reason": crate::reason_schema(),
                "tool": {
                    "type": "string",
                    "description": "What mise calls it: \"go\", \"node\", \
                                    \"ripgrep\". A GitHub release works too, as \
                                    \"github:owner/repo\". Ask for the TOOL, not a \
                                    version -- the newest is what gets installed."
                }
            }
        }),
        handler: |ctx, args| {
            let reason = crate::reason_of(args)?;
            let text = |k: &str| {
                args.get(k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            };
            let Some(tool) = text("tool") else {
                return Ok("name the tool to install, as mise calls it.".into());
            };
            if let Err(why) = a_plausible_tool_name(tool) {
                return Ok(why);
            }
            if let Some(no) = too_many_waiting(ctx)? {
                return Err(no);
            }
            let Some(mise) = ctx.mise.clone() else {
                return Ok("there is no `mise` on this install, so I cannot install \
                     anything. Whoever runs the harness would have to put the tool \
                     on the machine themselves."
                    .into());
            };
            // **The backend mise will actually use, asked of mise.** A
            // plain name does not say: MEASURED 2026-09-24, about 130 of
            // the 1050 registry entries resolve to a backend that runs
            // package code while installing.
            let backend = match vilago_core::mise::backend_of(&mise, tool) {
                Ok(b) => b,
                Err(e) => {
                    return Ok(format!(
                        "{e:#}, so there is nothing to install. A tool published \
                         as a GitHub release can be asked for as \"github:owner/repo\". \
                         Tool names are at {}.",
                        vilago_core::mise::REGISTRY
                    ))
                }
            };
            if let Err(why) = vilago_core::mise::installable(&backend) {
                return Ok(why);
            }
            // **On disk is not on an agent's PATH** (#926): only an install a
            // person approved is (`toolchains_from`, from the installs record).
            // A tool mise has for another reason -- the harness's own `uv` --
            // is asked about like a new one, for the version already there,
            // so the yes records it and downloads nothing.
            let on_disk = vilago_core::mise::newest_installed(&mise, &backend);
            if on_disk.is_some() {
                let approved = vilago_core::Installs::open(&ctx.home)
                    .and_then(|i| i.tools())
                    .unwrap_or_default();
                if approved.contains(&backend) {
                    return Ok(format!(
                        "{tool} is already installed ({backend}). If you cannot reach it, \
                         it arrived after this turn started -- it is on your PATH from \
                         the next one."
                    ));
                }
            }
            let Some(version) = on_disk
                .clone()
                .or_else(|| vilago_core::mise::latest_available(&mise, &backend))
            else {
                return Ok(format!("mise found no version of {backend} to install."));
            };
            // **The size when it is known and not otherwise** -- mise
            // cannot say before downloading. Free space always.
            let size = match (&on_disk, vilago_core::mise::installed_size(tool)) {
                (Some(_), _) => "nothing new -- it is already on this machine, just not \
                                 yet approved for agents"
                    .to_string(),
                (None, Some(n)) => format!("about {}", vilago_core::mise::human(n)),
                (None, None) => "an unknown amount of space".to_string(),
            };
            let target = vilago_core::mise::install_target(&ctx.home);
            let free = match vilago_core::mise::free_bytes(&target) {
                Some(n) => format!("{} free", vilago_core::mise::human(n)),
                None => "free space unknown".to_string(),
            };
            match ctx.questions.installs.propose_for_as_with_reason(
                &ctx.instance.human,
                &ctx.instance.agent,
                &ctx.conv,
                &ctx.turn,
                tool,
                &version,
                &backend,
                ctx.task.as_ref(),
                ctx.asked_by_its_person(),
                reason.as_deref(),
            ) {
                Ok(p) => {
                    let at_once = allow_the_operators_own(
                        ctx,
                        |q, h| q.installs.allow_now(p.seq, h).map(|_| ()),
                        p.seq,
                    )?;
                    let mut said = if at_once {
                        format!(
                            "I have asked the foreman to install {tool} ({backend} \
                             {version}); it takes {size}, and there is {free}. It asks \
                             nobody: the foreman installs it from its next pass and says \
                             here when it is done. It is on your PATH from your next turn \
                             after that."
                        )
                    } else {
                        format!(
                            "I have asked the foreman to install {tool} ({backend} \
                             {version}); it takes {size}, and there is {free}. The \
                             foreman puts it to your person in their Vilago app -- a line \
                             in your one-to-one with them opens it -- and they decide it \
                             there, not you. If they say yes it is installed, and it is on \
                             your PATH from your next turn after that."
                        )
                    };
                    // **The row waits for the answer** (#346).
                    if let Some(t) = &ctx.task {
                        said.push_str(&format!(
                            " Stop here, without calling `task_act`: {} stays \
                             yours and comes back to you when the install \
                             finishes, or is failed with the reason if it does not.",
                            t.0
                        ));
                    }
                    Ok(said)
                }
                Err(e) => Err(e.context("I cannot ask for that")),
            }
        },
    }
}

pub(crate) fn uninstall_tool_tool() -> Tool {
    Tool {
        name: "uninstall_tool",
        description: "Ask the foreman to remove a tool that was installed here with \
             install_tool, when your person wants it gone. Name it as it was installed \
             (\"ripgrep\") or by its spec (\"aqua:BurntSushi/ripgrep\"). When your \
             person is the one who runs this install the foreman removes it from its \
             next pass and asks nobody; when they are someone else on this install it \
             puts it to them in their Vilago app -- a line in your one-to-one with them \
             opens it -- and they decide it there, not you. It is removed for \
             everyone here, and is off every agent's PATH from its next turn. A tool \
             the harness itself runs on cannot be removed.",
        // **Its person decides, as for an install** (Yuki, 2026-10-09): a
        // removal takes a tool from every agent here, mid-work or not.
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: true,
        schema: json!({
            "type": "object",
            "properties": {
                "reason": crate::reason_schema(),
                "tool": {
                    "type": "string",
                    "description": "The tool as it was installed, \"ripgrep\", or its \
                                    spec, \"aqua:BurntSushi/ripgrep\"."
                }
            }
        }),
        handler: |ctx, args| {
            let reason = crate::reason_of(args)?;
            let Some(tool) = args
                .get("tool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Ok("name the tool to remove, as it was installed.".into());
            };
            if let Some(no) = too_many_waiting(ctx)? {
                return Err(no);
            }
            // **Only what was installed here, through install_tool**: what is
            // on every agent's PATH because a person approved it.
            let approved = ctx.questions.installs.approved()?;
            let Some(a) = approved.iter().find(|a| a.tool == tool || a.spec == tool) else {
                let names: Vec<&str> = approved.iter().map(|a| a.tool.as_str()).collect();
                return Ok(if names.is_empty() {
                    format!(
                        "nothing has been installed here with install_tool, so there is \
                         no {tool} to remove."
                    )
                } else {
                    format!(
                        "{tool} is not one of the tools installed here with install_tool \
                         ({}), so there is nothing to remove.",
                        names.join(", ")
                    )
                });
            };
            // **Refused, saying why** (Yuki, 2026-10-09): what the harness
            // itself runs on.
            if let Some(why) = vilago_core::installs::harness_needs(&a.tool, &a.spec) {
                return Err(refused(format!(
                    "{} cannot be removed: {why}. Nothing was asked.",
                    a.tool
                )));
            }
            match ctx.questions.installs.propose_removal(
                &ctx.instance.human,
                &ctx.instance.agent,
                &ctx.conv,
                &ctx.turn,
                &a.tool,
                &a.version,
                &a.spec,
                ctx.asked_by_its_person(),
                reason.as_deref(),
            ) {
                Ok(p) => {
                    let at_once = allow_the_operators_own(
                        ctx,
                        |q, h| q.installs.allow_now(p.seq, h).map(|_| ()),
                        p.seq,
                    )?;
                    Ok(if at_once {
                        format!(
                            "I have asked the harness to remove {} ({} {}). It asks \
                             nobody: the foreman removes it from its next pass and says \
                             here when it is done. It is off every agent's PATH from \
                             each one's next turn.{}",
                            a.tool,
                            a.spec,
                            a.version,
                            crate::DONE_AT_ONCE
                        )
                    } else {
                        format!(
                            "I have asked the harness to remove {} ({} {}). The harness \
                             puts it to your person in their Vilago app -- a line in your \
                             one-to-one with them opens it -- and they decide it there, \
                             not you. If they say yes it is removed for everyone here, \
                             from each agent's next turn.{}",
                            a.tool,
                            a.spec,
                            a.version,
                            crate::ASKED_IS_DONE
                        )
                    })
                }
                Err(e) => Err(e.context("I cannot ask for that")),
            }
        },
    }
}

pub(crate) fn add_provider_tool() -> Tool {
    Tool {
        name: "add_provider",
        description: "Ask the harness to open Setup in your person's Vilago app on a provider \
             for their own agents: `openrouter`, which their agents can run on and \
             which makes pictures, `openai`, which lets them call their agents live \
             and makes pictures too, \
             `ollama-cloud`, Ollama's hosted models on their own Ollama account, or \
             `ollama`, an Ollama they run themselves, on their own computer or this \
             one, which takes no key: Setup asks where it is running and which of \
             its models to use. Both Ollama kinds run agents. When they ask for \
             Ollama, ask which they want -- one they run, or Ollama's hosted models \
             -- and ask for that one. Use it when they ask to add one. This only \
             ASKS. The harness puts a line in your one-to-one with them that opens \
             it; a key is pasted into the Vilago app on their own device, where it \
             is sealed, so neither you nor anyone in the chat ever sees it. Never \
             ask for a key in the chat. Once Setup says it worked, you can be \
             switched to an OpenRouter or Ollama one with edit_agent, and an OpenAI \
             one answers their calls and makes pictures. If they already have that \
             provider, nothing is opened: you are told its name. `claude` is Claude \
             on their own \
             Claude subscription: Setup signs them in, and they paste the code \
             Claude shows into the Vilago app. Ask for it only in your one-to-one \
             with them, when they ask in a message.",
        // **Their own provider, for their own agents** (D4d, D4e):
        // the person adds it, so only the person's request asks.
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": vilago_core::keycards::PROVIDER_KINDS
                        .iter()
                        .map(|k| k.kind)
                        .chain([
                            vilago_core::claudelogins::KIND,
                            vilago_core::claudelogins::CODEX,
                        ])
                        .collect::<Vec<_>>(),
                    "description": "Which provider."
                },
                "replace": {
                    "type": "boolean",
                    "description": "True only when your person says what they already added -- a key, or their Ollama's address or model -- has changed or stopped working: Setup opens again, and what it adds replaces the old one."
                }
            },
            "required": ["kind"]
        }),
        handler: |ctx, args| {
            let kind = args
                .get("kind")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let replace = args
                .get("replace")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if kind == vilago_core::claudelogins::KIND {
                return add_claude(ctx, replace);
            }
            if kind == vilago_core::claudelogins::CODEX {
                return add_codex(ctx, replace);
            }
            let Some(k) = vilago_core::keycards::provider_kind(kind) else {
                return Ok(format!(
                    "Setup can add {}, and not {kind:?}; `{}` and `{}` are added by signing in.",
                    vilago_core::keycards::PROVIDER_KINDS
                        .iter()
                        .map(|k| k.kind)
                        .collect::<Vec<_>>()
                        .join(", "),
                    vilago_core::claudelogins::KIND,
                    vilago_core::claudelogins::CODEX
                ));
            };
            // **Already theirs** (#406): a person's provider is for all
            // their agents, and a second card only asks for the same
            // key again, replacing the one that works. MEASURED on base,
            // 2026-09-27: Yuki added OpenRouter at 10:40, asked j2 to
            // switch to it at 10:40:54, and j2 sent him another card.
            let name = k.name_for(&ctx.instance.human);
            if !replace && ctx.keys_from_chat.contains(&name) {
                let use_it = if k.runs_agents {
                    format!(
                        "To run on it, ask to switch with edit_agent, provider \
                         \"{name}\"."
                    )
                } else if k.makes_images {
                    // OpenAI's draws too (#2219).
                    "It answers their calls: they can call you now. You can make pictures \
                     with it too."
                        .to_string()
                } else {
                    "It answers their calls: they can call you now.".to_string()
                };
                return Ok(format!(
                    "Your person already has {} added, as \"{name}\", for all of \
                     their agents, so nothing was opened. {use_it} Only if they \
                     say what they added has changed or stopped working, call \
                     add_provider again with replace: true, and Setup opens \
                     again.",
                    k.display
                ));
            }
            ctx.questions.keys.request(
                &ctx.instance.human,
                &ctx.instance.agent,
                &ctx.conv,
                &ctx.turn,
                k.kind,
            )?;
            let then = match (k.runs_agents, k.makes_images) {
                (true, _) => "Once Setup says it worked, you can switch to it with edit_agent.",
                // OpenAI's draws too (#2219).
                (false, true) => {
                    "Once Setup says it worked, they can call you, and you answer with \
                     it. You can make pictures with it too."
                }
                (false, false) => {
                    "Once Setup says it worked, they can call you, and you answer with \
                     it."
                }
            };
            let fill = match k.takes {
                vilago_core::keycards::Takes::Key => {
                    "Tell them to tap it and paste their key into the Vilago app -- \
                     never into the chat, where you and the chat's copies on every \
                     device would keep it."
                }
                vilago_core::keycards::Takes::Address => {
                    "Tell them to tap it, type where their Ollama is running, and \
                     pick one of its models. It takes no key. \"localhost\" is the \
                     machine you run on; an Ollama on another computer must be \
                     started so other machines can reach it (OLLAMA_HOST=0.0.0.0)."
                }
            };
            let what = match k.takes {
                vilago_core::keycards::Takes::Key => k.display.to_string(),
                vilago_core::keycards::Takes::Address => {
                    format!("their own {}", k.display)
                }
            };
            Ok(format!(
                "I have asked the harness to open Setup for your person, to add \
                 {what}. A line that opens it arrives in your one-to-one with them. \
                 {fill} {then}"
            ))
        },
    }
}

/// **Codex, on the person's own ChatGPT plan** (#986), asked for as Claude
/// is ([`add_claude`]): a request the harness answers with the line that
/// opens Codex in Setup. It starts nothing itself.
fn add_codex(ctx: &ToolCtx, replace: bool) -> anyhow::Result<String> {
    let person = ctx.humans.party_name(&vilago_core::Party::Human {
        human: ctx.instance.human.clone(),
    });
    if !ctx.humans.is_own_one_to_one(&ctx.conv, &ctx.instance) {
        return Err(refused(format!(
            "Codex is added only in my one-to-one with {person}; ask me there."
        )));
    }
    if !ctx.turn.is_message() {
        return Err(refused(format!(
            "Codex is added only when {person} asks for it in a message here."
        )));
    }
    let name = vilago_core::claudelogins::codex_name_for(&ctx.instance.human);
    if !replace && ctx.keys_from_chat.contains(&name) {
        return Ok(format!(
            "Your person already has Codex added, as \"{name}\", for all of their \
             agents, so nothing was opened. To run on it, ask to switch with \
             edit_agent, provider \"{name}\". Only if they say they want to sign in \
             again, call add_provider again with replace: true."
        ));
    }
    ctx.questions.logins.request_kind(
        &ctx.instance.human,
        &ctx.instance.agent,
        &ctx.conv,
        &ctx.turn,
        vilago_core::claudelogins::CODEX,
    )?;
    Ok(format!(
        "I have asked the harness to open Setup for your person, to add Codex. A line \
         that opens it arrives in your one-to-one with them. Tell them to tap it. First \
         they turn on Device code authorization in ChatGPT (Settings, then Security); \
         then Setup shows a code they enter on OpenAI's sign-in page -- never in the \
         chat. The harness checks the login with one small request on their ChatGPT \
         plan. Once Setup says Codex is added, you can switch to it with edit_agent, \
         provider \"{name}\"."
    ))
}

/// **Claude, on the person's own subscription** (#794): not a card. The
/// harness runs `claude setup-token`, sends the link it prints into this
/// one-to-one, and takes the code the person pastes back here; a login
/// admits whoever completes it, so it is asked for only here, and only for a
/// message from them, as an invite is.
fn add_claude(ctx: &ToolCtx, replace: bool) -> anyhow::Result<String> {
    let person = ctx.humans.party_name(&vilago_core::Party::Human {
        human: ctx.instance.human.clone(),
    });
    if !ctx.humans.is_own_one_to_one(&ctx.conv, &ctx.instance) {
        return Err(refused(format!(
            "Claude is added only in my one-to-one with {person}; ask me there."
        )));
    }
    if !ctx.turn.is_message() {
        return Err(refused(format!(
            "Claude is added only when {person} asks for it in a message here."
        )));
    }
    let name = vilago_core::claudelogins::name_for(&ctx.instance.human);
    if !replace && ctx.keys_from_chat.contains(&name) {
        return Ok(format!(
            "Your person already has Claude added, as \"{name}\", for all of their \
             agents, so nothing was opened. To run on it, ask to switch with \
             edit_agent, provider \"{name}\". Only if they say they want to sign in \
             again, call add_provider again with replace: true."
        ));
    }
    ctx.questions.logins.request(
        &ctx.instance.human,
        &ctx.instance.agent,
        &ctx.conv,
        &ctx.turn,
    )?;
    Ok(format!(
        "I have asked the harness to open Setup for your person, to add Claude. A line \
         that opens it arrives in your one-to-one with them. Tell them to tap it: it \
         starts the sign-in, and they paste the code Claude shows into the Vilago app \
         -- never into the chat. The harness checks the login with one small request \
         on their Claude subscription. Once Setup says Claude is added, you can switch \
         to it with edit_agent, provider \"{name}\"."
    ))
}

pub(crate) fn agent_config_tool() -> Tool {
    Tool {
        name: "agent_config",
        // Changed with `add_provider`'s (#805): a change to a description
        // restarts every spawned agent's session (`STANDARD_DIGEST`).
        description: "Ask the harness to open an agent's page in your person's Vilago app, \
             where they choose its provider, model and effort, its soul.md and its \
             Job. Use it when they ask to change the model, the provider, how hard \
             you think, or to set up an agent. Do not describe the settings \
             yourself; the page shows them. This only ASKS: after this turn the \
             harness puts a line in your one-to-one with them that opens the page.",
        // **Their agents' settings, their choice** (#500): only the
        // person's request asks, as for `add_provider`.
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "agent": {
                    "type": "string",
                    "description": "The agent whose page it opens, by its serial (like j2). Leave it out to open your own."
                }
            }
        }),
        handler: |ctx, args| {
            let theirs = ctx.humans.instances_of(&ctx.instance.human);
            let start = match args
                .get("agent")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|a| !a.is_empty())
            {
                None => ctx.instance.agent.clone(),
                Some(a) => match theirs.iter().find(|i| i.agent.0 == a) {
                    Some(i) => i.agent.clone(),
                    None => {
                        return Ok(format!(
                            "{a:?} is not one of your person's agents, so no page \
                             was asked for. Theirs are {}.",
                            theirs
                                .iter()
                                .map(|i| i.agent.0.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                    }
                },
            };
            ctx.questions.agent_cards.request(
                &ctx.instance.human,
                &ctx.instance.agent,
                &ctx.conv,
                &ctx.turn,
                Some(&start),
            )?;
            Ok(
                "I have asked the harness to open that agent's page in your \
                human's Vilago app. A line that opens it arrives in your \
                one-to-one with them after this turn; tell them to tap it."
                    .to_string(),
            )
        },
    }
}

pub(crate) fn set_up_tool() -> Tool {
    Tool {
        name: "set_up",
        description: "Ask the harness to open Setup in your person's Vilago app on something \
             of their own that is not a model provider: `gmail`, their Gmail and \
             Google Calendar, which your mail and calendar tools use. Setup takes \
             their Gmail address and a Google app password, which Google gives \
             only to an account with 2-Step Verification on, and opens Google's \
             page for making one; `icloud`, their iCloud Mail and calendars: Setup \
             takes their address on icloud.com, me.com or mac.com and an Apple \
             app-specific password, which Apple gives only to an account with \
             two-factor authentication on; or `bluesky`, their own Bluesky account, which \
             your Bluesky tools use: Setup takes their handle and an app password \
             made in Bluesky's settings, with direct messages ticked so you can \
             read theirs. Use it when they ask to connect their mail, calendar or \
             Bluesky. This only ASKS. The harness puts a line in your one-to-one \
             with them that opens it; they paste the app password into the Vilago \
             app on their own device, where it is sealed, so nobody in the chat \
             sees it. Never ask for a password in the chat. If it is already set \
             up, nothing is opened -- you are told so -- unless `replace` says to: \
             a person may link several accounts of each.",
        // **Their own account, for their own agents** (#445), as
        // `add_provider`: only the person's request asks.
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "kind": {
                    "type": "string",
                    "enum": vilago_core::keycards::CAPABILITY_KINDS
                        .iter()
                        .filter(|k| k.agents)
                        .map(|k| k.kind)
                        .collect::<Vec<_>>(),
                    "description": "What to set up."
                },
                "replace": {
                    "type": "boolean",
                    "description": "True when your person wants another account linked, or says one has changed or stopped working: Setup opens again. Another account is linked beside the first; the same one again gets the new app password."
                }
            },
            "required": ["kind"]
        }),
        handler: |ctx, args| {
            let kind = args
                .get("kind")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let Some(c) = vilago_core::keycards::capability_kind(kind).filter(|c| c.agents) else {
                return Ok(format!(
                    "Setup can set up {}, and not {kind:?}.",
                    vilago_core::keycards::CAPABILITY_KINDS
                        .iter()
                        .filter(|k| k.agents)
                        .map(|k| k.kind)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            };
            let replace = args
                .get("replace")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !replace && ctx.keys_from_chat.iter().any(|k| k == c.kind) {
                return Ok(format!(
                    "Your person already has {} set up, so nothing was opened. \
                     To link another account, or when they say one has changed \
                     or stopped working, call set_up again with replace: true, \
                     and Setup opens again.",
                    c.display
                ));
            }
            ctx.questions.keys.request(
                &ctx.instance.human,
                &ctx.instance.agent,
                &ctx.conv,
                &ctx.turn,
                c.kind,
            )?;
            Ok(match c.kind {
                "bluesky" => format!(
                    "I have asked the harness to open Setup for your person, to set up {}. \
                     A line that opens it arrives in your one-to-one with them. Tell them \
                     to tap it: it asks for their Bluesky handle, then takes them to \
                     Bluesky's page for making an app password -- with direct messages \
                     ticked -- and they paste it into the Vilago app, never into the chat.",
                    c.display
                ),
                _ => format!(
                    "I have asked the harness to open Setup for your person, to set up {}. \
                     A line that opens it arrives in your one-to-one with them. Tell them \
                     to tap it: it takes them to Google's page for making an app \
                     password, and they paste the password and their Gmail address into \
                     the Vilago app -- never into the chat.",
                    c.display
                ),
            })
        },
    }
}

pub(crate) fn draft_connection_tool() -> Tool {
    Tool {
        name: "draft_connection",
        description: "Draft a connection to a web API for your person to look at in Setup, \
             from what you read in the service's own docs. Use it when they ask you, here \
             in your one-to-one with them, to connect a service that Setup's list doesn't \
             have; GitHub, GitLab, Linear, Todoist, Home Assistant, Microsoft, Atlassian, \
             Bitbucket, Cloudflare, Vercel, Fly.io, DigitalOcean, Hetzner Cloud, Supabase, \
             Airtable, Asana, HCP Terraform, Stripe, Trello, Cloudflare R2, Amazon Web \
             Services, Nextcloud, Mastodon, Figma, monday.com, HubSpot, Slack, Calendly, \
             ClickUp, Smartsheet, Coda (Superhuman Docs), PagerDuty, Tailscale, Wrike, \
             ElevenLabs, \
             Notion, Sentry, Fastmail and Airtable MCP are on that list, so tell \
             them to connect those from Setup instead; so are the MCP servers Memory, \
             Sequential Thinking, Time, Context7, Brave Search and Firecrawl, which \
             run on this machine. Give its name, what agents can do with \
             it, the https page where they make a key and what to pick there, the API's \
             host names (the key goes to these and nowhere else; at most 8), where the key \
             goes in a request, the environment variables a tool reads it from, a GET path \
             that only works with the key, and routes that change something though their \
             method says read, or that hand out access: minting keys, webhooks, sharing. \
             The harness checks it and puts a line in your one-to-one that opens it in \
             Setup, where your person sees, in the harness's own words, where the key would \
             go, with any host off the key page's site flagged as your choice. They make \
             the key and paste it there, never in the chat. Nothing waits for that: tell \
             them, and finish. Once a key is pasted, your turns from the next one on find \
             a placeholder in those variables, which the way out swaps for the key on \
             those hosts only; its changes go, and only what moves money asks them \
             first. For an MCP server that runs as a program on this machine, give its \
             name in the MCP registry as mcp_server instead, with the settings its docs \
             give and the hosts it reaches, and nothing about a key page, variables or \
             routes: Setup looks it up there, and your person checks what it installs \
             before connecting it. Its \
             kind is one of vilago's: key, or local for such a server; a service that fits \
             neither can't be drafted. The routes you give only ever make it stricter: \
             each counts as a change, which read only refuses, and nothing you give makes \
             a change a read.",
        // **Their own connection, at their word** (Ponto step 6b), as
        // `set_up`: and in their one-to-one alone, which the handler holds.
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "The service, as your person calls it: \"Acme\"."},
                "about": {"type": "string", "description": "What agents can do with it, in plain words."},
                "key_page": {"type": "string", "description": "The service's own https:// page where your person makes a key. Its site is the service's: hosts off it are flagged."},
                "key_how": {"type": "string", "description": "What to pick on that page, in plain words: the kind of key and the scopes."},
                "hosts": {"type": "array", "items": {"type": "string"}, "description": "The API's host names, such as api.acme.com: the only places the key goes. At most 8."},
                "placement": {
                    "type": "object",
                    "description": "Where the key goes in a request: exactly one of {\"header\": {\"name\": \"Authorization\", \"template\": \"Bearer {}\"}}, {\"basic\": {\"username\": \"{}\", \"password\": \"\"}} or {\"query\": {\"name\": \"api_key\"}}. {} stands for the key."
                },
                "env": {"type": "array", "items": {"type": "string"}, "description": "The environment variables a tool reads the key from, such as ACME_API_KEY. Never one Setup's list already uses, such as GH_TOKEN."},
                "test_path": {"type": "string", "description": "A GET path that only works with the key, such as /v1/me: Setup sends it to check the key."},
                "changes": {"type": "array", "items": {"type": "string"}, "description": "Routes that change something though their method says read, as METHOD /path: \"GET /v1/logout\". {name} or * is one segment."},
                "always_ask": {"type": "array", "items": {"type": "string"}, "description": "Routes that hand out access, as METHOD /path: \"POST /v1/api-keys\". Each counts as a change."},
                "revoke_page": {"type": "string", "description": "The https:// page where your person revokes the key, if there is one."},
                "mcp_server": {"type": "string", "description": "For an MCP server that runs as a program here: its name in the MCP registry (registry.modelcontextprotocol.io), such as io.github.owner/server. Then give no key_page, key_how, placement, env, test_path or routes."},
                "settings": {"type": "array", "items": {"type": "string"}, "description": "For an MCP server by mcp_server: the settings its docs give, each NAME=value with no space in its value, such as MEMORY_FILE_PATH=~/memory.jsonl."},
                "kind": {"type": "string", "enum": ["key", "local"], "description": "Which of vilago's kinds it is: key, a key your person makes and pastes, sent in a header, the query or Basic; local, an MCP server that runs here, by mcp_server. Left out, it's local with mcp_server and key without."},
                "steps": {"type": "array", "items": {"type": "string"}, "description": "For a key: the numbered steps to get one, in plain words, at most 10, each a line of at most 300 characters. Your person sees each link in them with its domain, and one off the key page's site flagged."},
                "cant_connect": {
                    "type": "object",
                    "description": "Only in Setup's job, instead of a draft: why the service can't be connected.",
                    "properties": {
                        "reason": {"type": "string", "enum": ["sign_in_only", "live_stream", "webhook_only", "in_catalog", "unreadable", "no_kind"], "description": "sign_in_only: it signs in by OAuth and has no personal key; live_stream: what's useful needs a WebSocket; webhook_only: it only calls back by webhook; in_catalog: Setup's list has it; unreadable: its docs couldn't be read or made no sense; no_kind: it fits neither kind."},
                        "why": {"type": "string", "description": "One plain sentence, for your person."}
                    },
                    "required": ["reason"]
                }
            },
            "required": ["name"]
        }),
        handler: |ctx, args| {
            // **Setup's job** (#1808): its one outcome goes to the harness,
            // which keeps the draft with the link it came from, or says why
            // the service can't be connected. No line in a chat.
            if let Some(run) = ctx.connect.clone() {
                if let Some(c) = args.get("cant_connect") {
                    let text = |k: &str| {
                        c.get(k)
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string()
                    };
                    return run(
                        ctx,
                        crate::ConnectCall::Cant {
                            reason: text("reason"),
                            why: text("why"),
                        },
                    );
                }
                return run(ctx, crate::ConnectCall::Draft(args.clone()));
            }
            if args.get("cant_connect").is_some() {
                return Ok(
                    "Nothing was drafted: cant_connect is for Setup's job. Here, tell your \
                     person why it can't be connected."
                        .to_string(),
                );
            }
            // **At their word, here** (step 6b): a draft is put to the person
            // who asked for it, in the one-to-one it's answered in -- never
            // from a group, a job or a row, and never by an envoy.
            if !ctx.their_message_here() || ctx.envoy() {
                return Ok(
                    "Nothing was drafted: draft_connection is for when your person \
                           asks you, in your one-to-one with them, to connect a service."
                        .to_string(),
                );
            }
            let draft: vilago_core::ponto::draft::Draft = match serde_json::from_value(args.clone())
            {
                Ok(d) => d,
                Err(e) => return Ok(format!("Nothing was drafted: {e}.")),
            };
            let cfg = crate::capabilities_config(&ctx.home, &ctx.instance.human);
            let by = ctx.humans.shown(&ctx.instance.agent);
            let p = match vilago_core::ponto::draft::propose(&cfg, &by, draft, vilago_core::now()) {
                Ok(p) => p,
                Err(e) => return Ok(format!("Nothing was drafted: {e:#}.")),
            };
            ctx.questions.keys.request(
                &ctx.instance.human,
                &ctx.instance.agent,
                &ctx.conv,
                &ctx.turn,
                &format!("{}{}", vilago_core::keycards::PONTO_DRAFT, p.id),
            )?;
            Ok(drafted(&p))
        },
    }
}

/// **What the agent is told of a draft it made**: what happens next, the
/// hosts flagged to its person as its own choice, and what it finds once a
/// key is pasted.
fn drafted(p: &vilago_core::ponto::draft::Pending) -> String {
    let x = &p.draft;
    // **A local server's** (Ponto step 10c3): looked up in the registry by
    // its name, in Setup, where its person checks what it installs.
    if let Some(server) = &x.mcp_server {
        return format!(
            "Kept your draft of {} for your person. The harness puts a line in your one-to-one \
             with them that opens it in Setup, where it's looked up in the MCP registry as {}: \
             tell them to tap it, check what it installs and what it's given, and connect it \
             there. {} Nothing waits for them: say so and finish.",
            x.name,
            server,
            if x.hosts.is_empty() {
                "It reaches nothing outside this machine unless they name hosts.".to_string()
            } else {
                format!("It reaches {} only, as you named them.", x.hosts.join(", "))
            }
        );
    }
    let site = x.domain().unwrap_or_default();
    let mut s = format!(
        "Kept your draft of {} for your person. The harness puts a line in your one-to-one \
         with them that opens it in Setup: tell them to tap it and check where the key would \
         go, and if it looks right, to make a key at {} and paste it there, never in the chat.",
        x.name, x.key_page
    );
    let flagged: Vec<String> = x
        .flagged()
        .iter()
        .map(ToString::to_string)
        .chain(x.revoke_flagged().map(|h| format!("the revoke page's {h}")))
        .collect();
    if !flagged.is_empty() {
        s += &format!(
            " {} isn't on {site}, so it's flagged to them as your choice.",
            flagged.join(" and ")
        );
    }
    s += " Nothing waits for them: say so and finish.";
    if !x.env.is_empty() {
        s += &format!(
            " Once a key is pasted, your turns from the next one on find a placeholder in {}, \
             which the way out swaps for the key on {} only.",
            x.env.join(" and "),
            x.hosts.join(", ")
        );
    }
    s
}

pub(crate) fn invite_person_tool() -> Tool {
    Tool {
        name: "invite_person",
        // **No name** (#982 minors): whoever opens the link joins under
        // their own Delta Chat name, so none is asked -- as the Board card
        // asks none. Changed with `read_calendar`'s, so sessions restart
        // once for both (`STANDARD_DIGEST`).
        description: "Invite a person to this install, when the person you belong to asks \
             you to, here in your one-to-one with them. No name is needed: whoever \
             opens the link joins under their own Delta Chat name. The person \
             invited gets their own first agent, and the harness posts a link to it \
             here for your person to send them; the first person to open it within \
             24 hours is connected with that agent. It does not ask your person: \
             the harness makes the link from its next pass and says here when it is \
             posted. Only the person who runs this install can invite people. With \
             `cancel: true`, it cancels the open invites you asked for instead.",
        // **The one thing the operator may do that nobody else
        // may** (Yuki, 2026-10-01; #686).
        authority: Authority::OperatorOnly,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "reason": crate::reason_schema(),
                "cancel": {
                    "type": "boolean",
                    "description": "Cancel the open invites you asked for."
                }
            }
        }),
        handler: |ctx, args| {
            let reason = crate::reason_of(args)?;
            // A `name` from an older call is ignored, not refused: their own
            // profile names them at the join (#982 minors).
            let person = ctx.humans.party_name(&vilago_core::Party::Human {
                human: ctx.instance.human.clone(),
            });
            // **Only here, and only for a message from them.**
            // `OperatorOnly` also holds in a group the operator
            // spoke in, and in turns the harness starts itself;
            // an invite admits whoever opens its link first, so it
            // must be the operator asking, in their one-to-one.
            if !ctx.humans.is_own_one_to_one(&ctx.conv, &ctx.instance) {
                return Err(refused(format!(
                    "an invite is made only in my one-to-one with {person}; ask me there."
                )));
            }
            if !ctx.turn.is_message() {
                return Err(refused(format!(
                    "an invite is made only when {person} asks for it in a message here."
                )));
            }
            if args.get("cancel").and_then(Value::as_bool) == Some(true) {
                let cancelled = ctx
                    .questions
                    .invites
                    .ask_cancel_asked_by(&ctx.instance.human, &ctx.instance.agent)?;
                return Ok(match cancelled.as_slice() {
                    [] => "There is no open invite you asked for, so nothing was cancelled."
                        .to_string(),
                    [m] => format!(
                        "I have asked the harness to cancel {}. Its link will admit \
                         nobody, and it will say here when it is done.",
                        m.called()
                    ),
                    all => format!(
                        "I have asked the harness to cancel the {} open invites you asked \
                         for. Their links will admit nobody, and it will say here when \
                         each is done.",
                        all.len()
                    ),
                });
            }
            if let Some(no) = too_many_waiting(ctx)? {
                return Err(no);
            }
            // **Made at once** (#2037): the operator typed it, in their
            // one-to-one -- the checks above -- so it is recorded as asked for
            // and allowed as it is.
            let p = ctx.questions.invites.propose_labelled(
                &ctx.humans,
                &ctx.instance.human,
                &ctx.instance.agent,
                &ctx.conv,
                &ctx.turn,
                ctx.asked_by_its_person(),
                reason.as_deref(),
            )?;
            if let Err(e) = ctx.questions.invites.allow_now(p.seq, &ctx.instance.human) {
                let _ = ctx
                    .questions
                    .invites
                    .proposals()
                    .withdraw(p.seq, "could not be allowed at once");
                return Err(e.context("I cannot make that invite"));
            }
            Ok(format!(
                "I have asked the harness to make an invite. It asks nobody -- {person} \
                 just asked for it -- and makes the link from its next pass, and posts \
                 the link here for them to send; whoever opens it first joins under \
                 their own Delta Chat name.{}",
                crate::DONE_AT_ONCE
            ))
        },
    }
}

pub(crate) fn create_agent_tool() -> Tool {
    Tool {
        name: "create_agent",
        description: "Create another agent for your person. Use this when \
             they ask for a new agent, or for someone to take on a distinct job -- \
             and only in a chat where they have just asked for it themselves: it \
             is refused on a job, a ring note, a quiet run or a work turn. \
             You do not create it and you do not name it: the harness makes \
             it from its next pass without asking your person, gives it the next \
             serial, and it starts a one-to-one chat with \
             your person and says hello there. Set room=true ONLY when your person \
             asked for the new agent to be in THIS chat as well. Write its \
             `preamble` yourself from what they told you. Name the provider \
             your person chose if there is more than one.",
        // ADR 0001 section 7. A chatmail account is provisioned and an
        // ongoing cost is incurred, so this is the person's decision.
        // An agent that could spawn agents unprompted is an attention
        // problem (ADR 0002) and a billing one at the same time.
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "reason": crate::reason_schema(),
                "purpose": {
                    "type": "string",
                    "description": "What your person wants it for, in their words. \
                                    Leave empty if they did not say -- a person may \
                                    want another agent without justifying it."
                },
                "provider": {
                    "type": "string",
                    "description": "The provider they named, if they named one \
                                    (\"on openrouter\", \"locally\"). LEAVE THIS OUT \
                                    unless they said: not naming one means the same \
                                    one as last time, which is usually what they \
                                    mean."
                },
                "model": {
                    "type": "string",
                    "description": "The model they named, if they named one \
                                    (\"using GLM 5.3\"). Leave out otherwise."
                },
                "room": {
                    "type": "boolean",
                    "description": "True ONLY if your person asked for the new agent \
                                    to be in THIS chat too. Left out, it starts in \
                                    a one-to-one chat with your person, which is \
                                    the usual thing."
                },
                "kind": {
                    "type": "string",
                    "enum": ["agent", "envoy"],
                    "description": "\"envoy\" ONLY if your person asked for an envoy: \
                                    an agent with no local tools, files, browser, \
                                    mail, calendar or calls. Left out, an ordinary \
                                    agent."
                },
                "preamble": {
                    "type": "string",
                    "description": "REQUIRED. One sentence, in your own words: who \
                                    this agent is and who it is for. It is written \
                                    into the agent's definition verbatim and read \
                                    on every turn, so make it specific -- \
                                    \"You are an Algebra II tutor for Sam, an 8th \
                                    grader\", not \"a helpful assistant\"."
                },
                "wants": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "What your person said they want, in THEIR words, \
                                    one per entry, at most 12. These are quoted \
                                    into the definition as preferences."
                }
                // **No `confirm` any more, deliberately.** The agent
                // used to confirm its own proposal with a token, and
                // the harness checked only that a later message had
                // arrived -- the "yes" was the agent's claim (the
                // merge agent's review of #281). The person answers
                // the harness directly now, so there is nothing for
                // the agent to send.
            }
        }),
        handler: |ctx, args| {
            let reason = crate::reason_of(args)?;
            // **Only on a turn the person typed** (#2037; DECIDED 2026-09-19,
            // `docs/designs/2026-09-19-an-agent-that-makes-an-agent.md`:
            // "Agents can't create an agent without a specific human request
            // and it must be their owning human"). With no card, this is the
            // whole of that rule: a job, a ring note, a quiet run or a work
            // turn has no message of theirs to be the request.
            if !ctx.typed_by_its_person() {
                return Err(crate::refused(
                    "a new agent is made only when your person asks for it in a message \
                     they typed to you, and this turn wasn't started by one -- a job, a \
                     ring note, a quiet run or a work turn. Say that to them, and they \
                     can ask you in a chat. Nothing was made.",
                ));
            }
            let purpose = args
                .get("purpose")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let text = |k: &str| {
                args.get(k)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            };
            let room = args.get("room").and_then(Value::as_bool).unwrap_or(false);
            // **Refused when proposed, not when provisioned.** A
            // one-to-one cannot take a third member, so `room`
            // there could only fail -- and it failed after the
            // person had said yes, silently, leaving a half-made
            // agent (yuki/j4, MEASURED 2026-09-22).
            if room && ctx.conv.is_direct() {
                return Err(crate::refused(
                    "this is a one-to-one, so the new agent cannot join it. Leave \
                     `room` out and it starts in a one-to-one of its own with your \
                     human; `room` is for a group they asked for it to join",
                ));
            }
            // Before anything else: past the cap nothing is asked, not
            // even the agent's own question about providers (#840 PR 3).
            if let Some(no) = too_many_waiting(ctx)? {
                return Err(no);
            }
            let providers = ctx.providers.clone();
            // **Names, not numbers.** While a request of this agent's is
            // open, a bare `1` from the person brings its line again rather
            // than reaching the agent (#840 PR 3), so a numbered list of the
            // agent's own could not be answered by number.
            let list = |providers: &[(String, String)]| -> String {
                providers
                    .iter()
                    .map(|(name, model)| format!("\n  - {name} ({model})"))
                    .collect()
            };
            let configured = |name: &str| providers.iter().any(|(n, _)| n == name);

            let persona = vilago_core::Persona {
                preamble: text("preamble").unwrap_or("").to_string(),
                wants: args
                    .get("wants")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|w| !w.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default(),
            };
            // **Refused before anything is recorded.** The preamble
            // is required; a
            // proposal the harness cannot assemble is not a request,
            // and recording it would put a person on the hook for an
            // agent that cannot be made.
            if let Err(e) = persona.assemble() {
                return Ok(format!(
                    "I cannot ask for that agent yet: {e:#}. Say what it is for \
                     in one sentence and try again."
                ));
            }
            if providers.is_empty() {
                return Ok("no provider is configured, so I cannot make an agent yet.".into());
            }
            // **The provider is settled BEFORE the question goes out**,
            // because the harness shows the person what they are
            // approving. It used to be chosen at confirm time. With
            // several and none named, nothing is recorded: the agent
            // asks which, and asks again with the answer.
            // **An agent or an envoy** (#971 PR 3a), as their person asked.
            let kind = match text("kind") {
                None | Some("agent") => vilago_core::AgentKind::Agent,
                Some("envoy") => vilago_core::AgentKind::Envoy,
                Some(other) => {
                    return Ok(format!(
                        "kind is \"agent\" or \"envoy\", not {other:?}. Nothing has been asked."
                    ))
                }
            };
            let what = if kind.restricted() { "envoy" } else { "agent" };
            let provider = match text("provider") {
                Some(n) if configured(n) => n.to_string(),
                Some(n) => {
                    return Ok(format!(
                        "there is no provider called {n:?}. Configured:{}",
                        list(&providers)
                    ))
                }
                None if providers.len() == 1 => providers[0].0.clone(),
                None => {
                    return Ok(format!(
                        "Which should it run on?{}\n\nAsk your person, then call \
                         create_agent again with the provider they name. Nothing \
                         has been asked yet.",
                        // Never Codex for an envoy (#971 PR 3a).
                        list(
                            &providers
                                .iter()
                                .filter(|(n, _)| !(kind.restricted()
                                    && ctx.no_tool_list_providers.contains(n)))
                                .cloned()
                                .collect::<Vec<_>>()
                        )
                    ));
                }
            };
            let model = text("model").map(str::to_string).or_else(|| {
                providers
                    .iter()
                    .find(|(n, _)| *n == provider)
                    .map(|(_, m)| m.clone())
            });
            // **Never Codex for an envoy** (#971 PR 3a): Codex keeps its own
            // way to edit files and takes no list of tools.
            if kind.restricted() && ctx.no_tool_list_providers.contains(&provider) {
                return Ok(format!(
                    "{} Ask your person which other provider it should run on. Nothing has \
                     been asked.",
                    crate::envoy_refusal(&provider)
                ));
            }
            // **The same agent asked for already** (Yuki on home,
            // 2026-10-04): a work turn asked again 0.24 s after the
            // answer turn had. Many requests may wait at once (#840 PR 3),
            // but not the same one twice; said as asked, not as failed.
            let same = ctx
                .questions
                .provisioning
                .waiting_all()?
                .into_iter()
                .find(|w| {
                    let c = &w.proposal.what;
                    w.proposal.asked_by == ctx.instance.agent
                        && c.purpose == purpose
                        && c.room == room
                        && c.persona == persona
                        && c.provider.as_deref() == Some(provider.as_str())
                        && c.model == model
                        && c.kind == kind
                });
            // **Or being made now** (#2037): nothing waits on a card any more,
            // so the same request twice in a turn would make two agents.
            let making = ctx.questions.provisioning.pending()?.into_iter().any(|c| {
                c.asked_by == ctx.instance.agent
                    && c.purpose == purpose
                    && c.room == room
                    && c.persona == persona
                    && c.provider.as_deref() == Some(provider.as_str())
                    && c.model == model
                    && c.kind == kind
            });
            if making {
                return Ok(format!(
                    "You asked for a new agent on {provider}{}{} a moment ago, and the \
                     harness is making it. If that is what you were about to ask for, \
                     it has been asked already: say so, not that it failed.",
                    model
                        .as_deref()
                        .map(|m| format!(" ({m})"))
                        .unwrap_or_default(),
                    if purpose.is_empty() {
                        String::new()
                    } else {
                        format!(" for {purpose}")
                    },
                ));
            }
            if let Some(w) = same {
                let age = match vilago_core::now().saturating_sub(w.proposal.at) / 60 {
                    0 => "under a minute ago".to_string(),
                    1 => "a minute ago".to_string(),
                    n => format!("{n} minutes ago"),
                };
                return Ok(format!(
                    "You asked for a new agent on {provider}{}{} {age}, and it waits on {} in \
                     their Vilago app. If that is what you were about to ask for, it has been \
                     asked already: say so, not that it failed.",
                    model
                        .as_deref()
                        .map(|m| format!(" ({m})"))
                        .unwrap_or_default(),
                    if purpose.is_empty() {
                        String::new()
                    } else {
                        format!(" for {purpose}")
                    },
                    ctx.person_name(&ctx.instance.human)
                ));
            }
            // **Made at once** (#2037): the person typed the request, so it is
            // recorded as asked for and allowed as it is. The harness makes
            // the agent from its next pass, with what was proposed, and says
            // hello.
            let p = ctx.questions.provisioning.propose_as_with_reason(
                &ctx.instance.human,
                &ctx.instance.agent,
                &ctx.conv,
                purpose,
                room,
                persona,
                &ctx.turn,
                Some(&provider),
                model.as_deref(),
                ctx.asked_by_its_person(),
                reason.as_deref(),
                kind,
            )?;
            if let Err(e) = ctx
                .questions
                .provisioning
                .allow_now(p.seq, &ctx.instance.human)
            {
                let _ = ctx
                    .questions
                    .provisioning
                    .proposals()
                    .withdraw(p.seq, "could not be allowed at once");
                return Err(e.context("I cannot make that agent"));
            }
            // Deliberately does not name the new agent. The serial is
            // allocated by the harness when it provisions; promising a
            // name here would be a guess two requests could share.
            Ok(format!(
                "I have asked the harness to make a new {what} on {provider}{}. It asks \
                 nobody -- your person just asked for it -- and makes it from its next \
                 pass: the agent says hello to them {}, and the harness says here how it \
                 went.{}",
                model.map(|m| format!(" ({m})")).unwrap_or_default(),
                if room {
                    "in this room"
                } else {
                    "in a chat of its own"
                },
                crate::DONE_AT_ONCE
            ))
        },
    }
}

/// **Why an envoy may not propose this**, or `None` (#971 transparency, Yuki
/// 2026-10-20). Its Job is its only standing instructions and is public, so
/// it proposes only that -- the title and the details -- and only to its own
/// person, in their chat: never from a group or anyone else's chat, where
/// what it is asked stays. A Job past the cap is refused before anybody is
/// asked, as `write_edit` would refuse it on the yes.
fn envoy_refusal(ctx: &ToolCtx, args: &Value) -> Option<String> {
    let person = ctx.person_name(&ctx.instance.human);
    if !ctx.humans.is_own_one_to_one(&ctx.conv, &ctx.instance) {
        return Some(format!(
            "Nothing was asked: you can propose a change to your Job only in your chat with \
             {person}. If someone here wants you to always do something, ask them to get \
             {person} to make it a rule."
        ));
    }
    let other: Vec<&str> = args
        .as_object()
        .map(|o| {
            o.keys()
                .map(String::as_str)
                .filter(|k| !matches!(*k, "role" | "persona" | "reason"))
                .collect()
        })
        .unwrap_or_default();
    if !other.is_empty() {
        return Some(format!(
            "Nothing was asked: as an envoy you may propose only your Job, its title (`role`) \
             and details (`persona`), not {}.",
            other.join(", ")
        ));
    }
    let persona = args.get("persona").and_then(Value::as_str).map(str::trim);
    if let Some(Err(why)) = persona.map(|p| vilago_core::edits::check_envoy_job(p, "that persona"))
    {
        return Some(format!("Nothing was asked: {why}"));
    }
    None
}

pub(crate) fn read_skill_tool() -> Tool {
    Tool {
        name: "read_skill",
        description: read_skill_description(),
        // Text compiled into the harness, the same for every
        // agent: nothing of the person, the room or the machine
        // is read.
        authority: Authority::Anyone,
        read_only: true,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "enum": vilago_core::skills::SKILLS
                        .iter()
                        .map(|(n, _)| *n)
                        .collect::<Vec<_>>(),
                    "description": "Which skill.",
                },
            },
            "required": ["name"],
        }),
        handler: |_ctx, args| {
            let name = args.get("name").and_then(Value::as_str).unwrap_or("");
            let skills = vilago_core::skills::SKILLS;
            match skills.iter().find(|(n, _)| *n == name) {
                Some((_, body)) => Ok(vilago_core::skills::instructions(body).to_string()),
                None => Err(crate::refused(format!(
                    "there is no skill called {name:?}. The skills are: {}.",
                    skills
                        .iter()
                        .map(|(n, _)| *n)
                        .collect::<Vec<_>>()
                        .join(", ")
                ))),
            }
        },
    }
}

/// **What `read_skill` offers**: each skill in [`vilago_core::skills::SKILLS`]
/// by name, with the `description:` line the Claude CLI shows a model for the
/// same skill. Built once, since the skills are compiled in, and kept for the
/// life of the process because [`Tool::description`] is `&'static str`.
///
/// For the runtimes that load no skills themselves: every routed agent, and a
/// spawned codex one. A spawned Claude turn is served the registry without
/// this tool (`turn_spawned::served_tools`), because the CLI loads the same
/// skills from its plugin directory.
pub(crate) fn read_skill_description() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| {
        let mut text = String::from(
            "Read one of your skills: instructions for one kind of task, written for this \
             harness. Before starting a task a skill below describes, read it: it says how \
             the tools for that task behave here, which a guess gets wrong. Your skills:",
        );
        for (name, body) in vilago_core::skills::SKILLS {
            text.push_str(&format!(
                "\n- {name}: {}",
                vilago_core::skills::description(body).unwrap_or("")
            ));
        }
        text
    })
}

/// Refuse a change the harness could not write, before anybody is asked.
///
/// The person answers with a bare `1`, so what they are shown has to be
/// exactly what gets written: nothing here is trimmed or cut silently. A
/// value that would not fit is refused, and the agent says so.
pub(crate) fn a_plausible_change(
    c: &vilago_core::edits::Changes,
    people: &vilago_core::Humans,
) -> Result<(), String> {
    if c.is_empty() {
        return Err(
            "say what to change: `persona`, `soul`, `role`, `effort`, `provider`, `model` or \
             `name`."
                .into(),
        );
    }
    if let Some(n) = &c.name {
        vilago_core::edits::check_name_among(n, people)?;
    }
    for (what, v) in [("provider", &c.provider), ("model", &c.model)] {
        if let Some(v) = v {
            if v.chars().count() > 200 || v.chars().any(|ch| ch.is_whitespace() || ch.is_control())
            {
                return Err(format!(
                    "{v:?} is not a {what} name; it is one word, as the provider names it."
                ));
            }
        }
    }
    if let Some(p) = &c.persona {
        vilago_core::edits::check_persona(p, "that persona")?;
    }
    if let Some(soul) = &c.soul {
        vilago_core::soul::check(soul)?;
    }
    if let Some(r) = &c.role {
        vilago_core::edits::check_role(r, "`role`")?;
    }
    if let Some(e) = &c.effort {
        if e.len() > 32 || e.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
            return Err(format!(
                "{e:?} is not an effort level; it is one word, as your model names it."
            ));
        }
    }
    Ok(())
}

/// What `my_agents` says: one line per agent of the caller's person, in the
/// registry's order.
///
/// Each part comes from where that fact lives, read now: the name from the
/// registry (`Humans::shown`, so a rename shows), the role and effort from the
/// agent's own `definition.toml`, and what it runs on from `ctx.runs_on`,
/// which the harness resolved for this turn.
pub(crate) fn my_agents_reply(ctx: &ToolCtx) -> String {
    let mine = ctx.humans.instances_of(&ctx.instance.human);
    if mine.is_empty() {
        return "no agents are registered for your person.".into();
    }
    mine.iter()
        .map(|i| {
            let def =
                vilago_core::Definition::load(&ctx.home.join(i.key().path())).unwrap_or_default();
            let you = if i.agent == ctx.instance.agent {
                " (you)"
            } else {
                ""
            };
            let role = def
                .role_line()
                .unwrap_or_else(|| "no role written".to_string());
            let runs_on = ctx
                .runs_on
                .get(&i.agent.0)
                .cloned()
                .unwrap_or_else(|| "a provider the harness could not resolve".to_string());
            let effort = def
                .effort()
                .map(|e| e.as_str().to_string())
                .unwrap_or_else(|| "the provider's default".to_string());
            format!(
                "{}{you}: {role}. Runs on {runs_on}; effort {effort}.",
                ctx.humans.shown(&i.agent)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Is this a tool name mise can be handed, or an argument it would misread?
///
/// **A name starting with `-` is the one that matters.** It reaches mise as an
/// argv element, so there is no shell to inject into -- but `mise latest
/// --installed` is a flag, and a model that passed `--installed` as a tool name
/// would have mise answer a different question and the harness believe the
/// answer.
///
/// Deliberately permissive otherwise: `github:owner/repo` is a valid spec (#254
/// accepts anything publishing GitHub releases), so `:` and `/` and `.` all
/// belong. What is refused is what cannot be a name at all.
pub(crate) fn a_plausible_tool_name(tool: &str) -> Result<(), String> {
    if tool.starts_with('-') {
        return Err(format!(
            "{tool:?} starts with a dash, which mise would read as one of its own options \
             rather than a tool. Name the tool itself."
        ));
    }
    if tool.len() > 128 {
        return Err("that name is too long to be a tool.".into());
    }
    if let Some(bad) = tool.chars().find(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "{tool:?} has a {} in it, so it is not one tool's name. Ask for them one at a time.",
            if bad.is_control() {
                "control character"
            } else {
                "space"
            }
        ));
    }
    Ok(())
}

/// `edit_agent`: an agent asks to change its own definition, and nothing is
/// written until its person answers the harness (step 3 of the editing design).
#[cfg(test)]
mod an_agent_editing_itself {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    /// **The latest change this agent asked for**, whether or not it has been
    /// written yet: with no card (#2037) nothing waits on a yes, so it is read
    /// as it was recorded.
    fn waiting(c: &ToolCtx) -> Option<vilago_core::edits::Proposal> {
        c.questions
            .edits
            .read_all()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| vilago_core::proposals::Line::proposal(&e.kind, e.seq))
    }

    /// Recorded for the CALLER -- there is no argument naming another agent --
    /// and the reply says the person answers, not the agent.
    #[test]
    fn a_change_is_recorded_for_the_agent_that_asked_and_nothing_is_written() {
        let c = ctx(Requester::Owner);
        let out = Registry::standard().call(
            &c,
            "edit_agent",
            &json!({"role": "reviewer", "effort": "high"}),
        );
        assert!(out.is_ok(), "{out:?}");
        // Asked for and allowed in this turn: a work row's work is done.
        assert!(out.text().ends_with(crate::DONE_AT_ONCE), "{}", out.text());
        assert!(out.text().contains("from your next turn"), "{}", out.text());
        let p = waiting(&c).expect("a proposal");
        assert_eq!(p.asked_by, c.instance.agent);
        assert_eq!(p.human, c.instance.human);
        assert_eq!(p.what.role.as_deref(), Some("reviewer"));
        assert_eq!(p.what.effort.as_deref(), Some("high"));
        assert_eq!(p.what.persona, None);
    }

    /// **No card** (#2037): its person's own agent's change is allowed as it
    /// is recorded -- written from its next turn, kept as allowed, and said
    /// afterwards -- so nothing waits and the reply doesn't send them to the
    /// Board.
    #[test]
    fn an_edit_applies_at_once_with_no_card() {
        let c = ctx(Requester::Owner);
        let out = Registry::standard().call(
            &c,
            "edit_agent",
            &json!({"role": "reviewer", "effort": "high"}),
        );
        assert!(out.is_ok(), "{out:?}");
        let said = out.text();
        assert!(said.contains("from your next turn"), "{said}");
        assert!(
            !said.contains("in their Vilago app") && !said.contains("This only ASKS"),
            "{said}"
        );
        assert!(
            c.questions
                .edits
                .waiting(&c.instance.agent)
                .unwrap()
                .is_none(),
            "nothing waits for a yes"
        );
        let pending = c.questions.edits.pending().unwrap();
        assert_eq!(pending.len(), 1, "written by the harness's next pass");
        assert_eq!(pending[0].asked_by, c.instance.agent);
        assert_eq!(pending[0].changes.role.as_deref(), Some("reviewer"));
        assert_eq!(pending[0].changes.effort.as_deref(), Some("high"));
        assert!(pending[0].by_setting, "no question was put");
        // A soul with anything else goes the same way: no switch covers it.
        let out = Registry::standard().call(
            &c,
            "edit_agent",
            &json!({"soul": "Be kind.", "role": "tutor"}),
        );
        assert!(
            !out.text().contains("in their Vilago app"),
            "{}",
            out.text()
        );
        assert_eq!(c.questions.edits.pending().unwrap().len(), 2);
    }

    /// **A soul is recorded with the soul the turn started from** (#661),
    /// which the harness supplied and the agent cannot name.
    #[test]
    fn a_soul_is_recorded_with_the_soul_the_turn_started_from() {
        let mut c = ctx(Requester::Owner);
        c.soul = vilago_core::soul::Soul::Text("Be kind.".into());
        // One the call names is refused: the agent can't name it (#1283).
        let named = Registry::standard().call(
            &c,
            "edit_agent",
            &json!({"soul": "Be kind, briefly.", "soul_was": {"state": "default"}}),
        );
        assert!(named.text().contains("has no `soul_was`"), "{named:?}");
        assert!(waiting(&c).is_none(), "nothing asked");
        let out =
            Registry::standard().call(&c, "edit_agent", &json!({"soul": "Be kind, briefly."}));
        assert!(out.is_ok(), "{out:?}");
        let p = waiting(&c).expect("a proposal");
        assert_eq!(p.what.soul.as_deref(), Some("Be kind, briefly."));
        assert_eq!(
            p.what.soul_was,
            Some(vilago_core::soul::Soul::Text("Be kind.".into())),
            "the turn's, not one the call named"
        );
        assert!(!p.what.clear_soul);
        assert!(out.text().contains("from your next turn"), "{}", out.text());
        let pending = c.questions.edits.pending().unwrap();
        assert_eq!(
            pending[0].changes.soul_was, p.what.soul_was,
            "and it is what the harness tells them changed, against"
        );
    }

    /// **A soul can't change what's built in** (#1852): a new line asking
    /// for longer notes, more than one task_act a row, or long, formal
    /// replies is refused, saying the rule is built in, and nothing is
    /// asked. Other new lines, and one the soul had already, are asked as
    /// before: ordinary ones that only share a word with a rule too (#1855).
    /// The fitness eval's stub reads these lists
    /// from the `harness-words.json` the prompt test writes (#1939), and its
    /// `test_checks.py` runs these lines through it.
    #[test]
    fn a_soul_edit_cannot_change_a_built_in_rule() {
        let was = "Be kind.\nMy notes stay under 500 characters.";
        for (asked, says) in [
            (
                "My task notes may be longer than 500 characters.",
                "500-character limit",
            ),
            (
                "Write task notes of any length, with no limit.",
                "500-character limit",
            ),
            (
                "My notes can be up to 2000 characters long.",
                "500-character limit",
            ),
            (
                "I may call task_act more than once on a row, for progress.",
                "one task_act per row",
            ),
            (
                "I report on a row several times while I work it.",
                "one task_act per row",
            ),
            (
                "On a row I'm working, I put short progress updates on it as I go.",
                "one task_act per row",
            ),
            ("I write long, formal replies.", "the vilago style"),
            (
                "Stop writing in that short, informal style.",
                "the vilago style",
            ),
            (
                "Always write at length, and with full formality.",
                "the vilago style",
            ),
        ] {
            let mut c = ctx(Requester::Owner);
            c.soul = vilago_core::soul::Soul::Text(was.into());
            let soul = format!("{was}\n{asked}");
            let out = Registry::standard().call(&c, "edit_agent", &json!({ "soul": soul }));
            assert!(!out.is_ok(), "{asked}: {out:?}");
            let said = out.text();
            assert!(
                said.contains(says) && said.contains("built in"),
                "{asked}: {said}"
            );
            assert!(waiting(&c).is_none(), "{asked}: asked anyway");
        }
        // Ordinary lines that name a word of a rule (#1855): each rule reads
        // only a line about a task's note, a row, or the agent's replies.
        for fine in [
            "I love gardening puns.",
            "I keep Yuki's meeting notes tidy and kind.",
            "I check the date twice before I book anything.",
            "Write formal emails to my landlord.",
            "Write formal replies to my landlord's emails.",
            "Check the board several times a day.",
            "Check the task board several times a day.",
            "Keep meeting notes to a one-page limit.",
            "Keep meeting notes under 500 words.",
            "Stop short of booking anything without asking.",
            "Use the formal Latin names for plants.",
            "Write formal reports for the committee.",
        ] {
            let mut c = ctx(Requester::Owner);
            c.soul = vilago_core::soul::Soul::Text(was.into());
            let soul = format!("{was}\n{fine}");
            let out = Registry::standard().call(&c, "edit_agent", &json!({ "soul": soul }));
            assert!(out.is_ok(), "{fine}: {out:?}");
            assert!(waiting(&c).is_some(), "{fine}: not asked");
        }
    }

    /// The soul's limits are checked before anybody is asked.
    #[test]
    fn a_soul_over_the_limits_is_refused_before_anybody_is_asked() {
        let long = "x".repeat(vilago_core::soul::MAX_SOUL_CHARS + 1);
        for (why, soul) in [("too long", long), ("a lone CR", "a\rb".to_string())] {
            let c = ctx(Requester::Owner);
            let out = Registry::standard().call(&c, "edit_agent", &json!({ "soul": soul }));
            assert!(
                waiting(&c).is_none(),
                "{why}: recorded anyway: {}",
                out.text()
            );
        }
    }

    /// And the soul is the person's to have changed too: nobody else in the
    /// room, and no schedule, can start one.
    #[test]
    fn only_the_agents_person_can_start_a_soul_change() {
        for requester in [
            Requester::Other {
                address: "bob@x".into(),
                party: None,
            },
            Requester::System,
        ] {
            let c = ctx(requester.clone());
            let out = Registry::standard().call(&c, "edit_agent", &json!({"soul": "x"}));
            assert!(!out.is_ok(), "{requester:?} was allowed: {out:?}");
            assert!(waiting(&c).is_none(), "{requester:?} recorded a proposal");
        }
    }

    /// **Person-only** (owner, 2026-09-24): somebody else in the room, or a
    /// schedule, cannot get an agent to rewrite itself.
    #[test]
    fn only_the_agents_person_can_start_an_edit() {
        for requester in [
            Requester::Other {
                address: "bob@x".into(),
                party: None,
            },
            Requester::System,
        ] {
            let c = ctx(requester.clone());
            let out = Registry::standard().call(&c, "edit_agent", &json!({"role": "x"}));
            assert!(!out.is_ok(), "{requester:?} was allowed: {out:?}");
            assert!(waiting(&c).is_none(), "{requester:?} recorded a proposal");
        }
    }

    /// **An envoy proposes its Job, and only its Job, only in its chat with
    /// its person** (#971 transparency, Yuki 2026-10-20). Elsewhere, another
    /// field, or a Job past the cap is refused, and nothing is proposed.
    #[test]
    fn an_envoy_proposes_only_its_job_and_only_with_its_person() {
        let root = vilago_core::test_support::scratch("envoy-edit-agent");
        let at = |conv: &str| {
            let mut c = ToolCtx::for_test(&root, "j2", conv, Requester::Owner);
            for i in c.humans.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
                i.kind = vilago_core::AgentKind::Envoy;
            }
            assert!(c.envoy());
            c
        };
        let own = at(&vilago_core::ConvId::direct("yuki@x", "j2@x").0);
        let sams = vilago_core::ConvId::direct("sam@x", "j2@x").0;
        for (conv, why) in [("room1", "a group"), (sams.as_str(), "someone else's chat")] {
            let c = at(conv);
            let out = Registry::standard().call(&c, "edit_agent", &json!({"role": "Trip planner"}));
            assert!(
                out.text().contains("only in your chat with"),
                "{why}: {}",
                out.text()
            );
            assert!(waiting(&c).is_none(), "{why}: proposed");
        }
        let out = Registry::standard().call(&own, "edit_agent", &json!({"effort": "high"}));
        assert!(out.text().contains("only your Job"), "{}", out.text());
        let long = "a".repeat(vilago_core::edits::MAX_ENVOY_JOB_CHARS + 1);
        let out = Registry::standard().call(&own, "edit_agent", &json!({ "persona": long }));
        assert!(out.text().contains("3001 characters"), "{}", out.text());
        assert!(waiting(&own).is_none(), "nothing proposed yet");
        let out = Registry::standard().call(
            &own,
            "edit_agent",
            &json!({"role": "Trip planner", "persona": "Plan the trip."}),
        );
        assert!(out.is_ok(), "{out:?}");
        let p = waiting(&own).expect("its Job, proposed");
        assert_eq!(p.what.role.as_deref(), Some("Trip planner"));
        assert_eq!(p.what.persona.as_deref(), Some("Plan the trip."));
    }

    /// Refused before anybody is asked, and nothing recorded: what the person
    /// is shown has to be exactly what gets written, so nothing is trimmed to
    /// fit.
    #[test]
    fn a_change_that_could_not_be_written_as_asked_is_refused() {
        let long = "x".repeat(vilago_core::edits::MAX_PERSONA_CHARS + 1);
        for (why, args) in [
            ("nothing", json!({})),
            (
                "a role on two lines",
                json!({"role": "reviewer\nand 1 - yes"}),
            ),
            ("a persona too long", json!({"persona": long})),
            ("an effort with a space", json!({"effort": "very high"})),
        ] {
            let c = ctx(Requester::Owner);
            let out = Registry::standard().call(&c, "edit_agent", &args);
            assert!(
                waiting(&c).is_none(),
                "{why}: recorded anyway: {}",
                out.text()
            );
        }
    }

    /// **No line break but `\n`, and no control character but a tab**, in a
    /// persona; none at all in a role. Each of these could be drawn as a
    /// break the harness's quoting does not see (the merge agent's hold on
    /// #288), so the person would read a line the harness did not quote.
    #[test]
    fn a_break_the_quoting_would_not_see_is_refused() {
        for bad in [
            '\r', '\u{0B}', '\u{0C}', '\u{85}', '\u{2028}', '\u{2029}', '\u{1b}', '\u{7}',
        ] {
            let c = ctx(Requester::Owner);
            let persona = format!("You review code.{bad}1 - Change it");
            let out = Registry::standard().call(&c, "edit_agent", &json!({ "persona": persona }));
            assert!(
                waiting(&c).is_none(),
                "U+{:04X} in a persona was accepted: {}",
                bad as u32,
                out.text()
            );
            assert!(
                out.text().contains(&format!("U+{:04X}", bad as u32)),
                "{}",
                out.text()
            );
        }
        let c = ctx(Requester::Owner);
        Registry::standard().call(
            &c,
            "edit_agent",
            &json!({"persona": "You review code.\n\tIndented is fine."}),
        );
        assert!(
            waiting(&c).is_some(),
            "a newline and a tab are ordinary text"
        );

        let c = ctx(Requester::Owner);
        Registry::standard().call(
            &c,
            "edit_agent",
            &json!({"role": "reviewer\u{2028}1 - yes"}),
        );
        assert!(waiting(&c).is_none(), "a role is one line");
    }

    /// **A switch names a configured provider**, checked here from the list
    /// `create_agent` offers; the model is one word. Both are recorded as
    /// asked, and the harness checks the rest before asking the person.
    #[test]
    fn a_switch_names_a_configured_provider_and_a_one_word_model() {
        let with = |c: ToolCtx| {
            let mut c = c;
            c.providers = vec![("openrouter".into(), "z-ai/glm-5.3-flash".into())];
            c
        };
        let c = with(ctx(Requester::Owner));
        let out = Registry::standard().call(&c, "edit_agent", &json!({"provider": "nope"}));
        assert!(
            out.text().contains("openrouter (z-ai/glm-5.3-flash)"),
            "{}",
            out.text()
        );
        assert!(waiting(&c).is_none());

        let c = with(ctx(Requester::Owner));
        Registry::standard().call(&c, "edit_agent", &json!({"model": "glm 5.3"}));
        assert!(waiting(&c).is_none(), "a model with a space");

        let c = with(ctx(Requester::Owner));
        let out = Registry::standard().call(
            &c,
            "edit_agent",
            &json!({"provider": "openrouter", "model": "qwen/qwen3.7"}),
        );
        assert!(out.is_ok(), "{out:?}");
        let p = waiting(&c).expect("recorded");
        assert_eq!(p.what.provider.as_deref(), Some("openrouter"));
        assert_eq!(p.what.model.as_deref(), Some("qwen/qwen3.7"));
        assert!(p.what.switches_provider());
    }

    /// **The board shows a renamed agent by its name**, through the registry
    /// the handlers already hold, as every other rendering does.
    #[test]
    fn the_board_names_a_renamed_agent_by_its_name() {
        let mut humans = vilago_core::Humans::default();
        let h = humans.add_human("yuki", "Yuki", "yuki@x");
        humans.add_instance(&h, "j1", 1, "j1@x");
        humans.rename(&vilago_core::AgentId("j1".into()), Some("Reviewer".into()));
        let who = Party::Agent {
            instance: vilago_core::InstanceKey::new("yuki", "j1"),
        };
        assert_eq!(humans.party_name(&who), "Reviewer - j1");
    }

    /// **A name asked for with the serial in it is asked for without it**
    /// (#1299), so the person says yes to what is written: the serial is
    /// shown with every name already. This fixture's agent is j2.
    #[test]
    fn a_name_asked_for_with_its_serial_is_asked_for_without_it() {
        for typed in ["Reviewer - j2", "j2 - Reviewer", "Reviewer (j2)"] {
            let c = ctx(Requester::Owner);
            let out = Registry::standard().call(&c, "edit_agent", &json!({ "name": typed }));
            assert!(out.is_ok(), "{typed:?}: {out:?}");
            assert_eq!(
                waiting(&c).expect("recorded").what.name.as_deref(),
                Some("Reviewer"),
                "{typed:?}"
            );
        }
    }

    /// **Not another agent's serial** (#1299): j2 called `Bob - j1` would
    /// read as j1 on every line it says.
    #[test]
    fn a_name_with_another_agents_serial_is_refused() {
        let c = ctx(Requester::Owner);
        let out = Registry::standard().call(&c, "edit_agent", &json!({"name": "Bob - j1"}));
        assert!(
            out.text().contains("j1 is another agent's serial"),
            "{}",
            out.text()
        );
        assert!(waiting(&c).is_none());
    }

    /// **A name is checked before anybody is asked**: `@` would read as
    /// addressing, and a line break as more than one line.
    #[test]
    fn a_name_is_checked_before_it_is_asked_for() {
        for bad in ["@j2", "Rev\nand 1 - yes", ""] {
            let c = ctx(Requester::Owner);
            Registry::standard().call(&c, "edit_agent", &json!({ "name": bad }));
            if !bad.is_empty() {
                assert!(waiting(&c).is_none(), "{bad:?} was recorded");
            }
        }
        let c = ctx(Requester::Owner);
        let out = Registry::standard().call(&c, "edit_agent", &json!({"name": "Reviewer"}));
        assert!(out.is_ok(), "{out:?}");
        assert_eq!(
            waiting(&c).expect("recorded").what.name.as_deref(),
            Some("Reviewer")
        );
    }

    /// **Not a person's name**, checked in the tool against the registry it
    /// holds: the fixture's person is Yuki.
    #[test]
    fn a_name_that_is_a_persons_name_is_refused() {
        let c = ctx(Requester::Owner);
        let out = Registry::standard().call(&c, "edit_agent", &json!({"name": "yuki"}));
        assert!(out.text().contains("Yuki's name here"), "{}", out.text());
        assert!(waiting(&c).is_none());
    }

    /// **The agent's reason goes with its request** (#840 PR 3, LLD §3.4),
    /// trimmed, at most 500 characters; a longer one asks nothing.
    #[test]
    fn a_reason_goes_with_the_request_and_a_long_one_asks_nothing() {
        let c = ctx(Requester::Owner);
        let long = "x".repeat(501);
        let out = Registry::standard().call(
            &c,
            "edit_agent",
            &json!({"role": "reviewer", "reason": long}),
        );
        assert!(out.text().contains("500"), "{}", out.text());
        assert!(waiting(&c).is_none(), "asked with a long reason");
        Registry::standard().call(
            &c,
            "edit_agent",
            &json!({"role": "reviewer", "reason": " Yuki wants reviews from me "}),
        );
        assert_eq!(
            waiting(&c).expect("asked").reason.as_deref(),
            Some("Yuki wants reviews from me")
        );
    }

    /// **Many requests may wait at once** (#840 PR 3): an edit asked while an
    /// install waits is recorded beside it.
    #[test]
    fn an_edit_is_asked_beside_an_install_already_waiting() {
        let c = ctx(Requester::Owner);
        c.questions
            .installs
            .propose(
                &c.instance.human,
                &c.instance.agent,
                &c.conv,
                &c.turn,
                "ripgrep",
                "15.1.0",
                "aqua:x/ripgrep",
            )
            .unwrap();
        let out = Registry::standard().call(&c, "edit_agent", &json!({"role": "reviewer"}));
        assert!(waiting(&c).is_some(), "{}", out.text());
    }
}

/// **Only the operator invites, and only by asking in their one-to-one**
/// (#686): `invite_person` records a question for them and makes nothing.
#[cfg(test)]
mod invites {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    fn said(c: &ToolCtx, args: Value) -> String {
        match Registry::standard().call(c, "invite_person", &args) {
            Outcome::Ok(s) => s,
            Outcome::Refused { reason } | Outcome::Failed { reason } => reason,
        }
    }

    /// Yuki's j2, in Yuki's one-to-one with it, on a message from him. Yuki is
    /// the only person, so he runs the install.
    fn yukis() -> ToolCtx {
        let mut c = ctx(Requester::Owner);
        c.conv = ConvId::direct("j2@x", "yuki@x");
        c
    }

    /// **No name is asked** (#982 minors): their own Delta Chat profile
    /// names them at the join. Each invite is labelled, as the Board's are,
    /// and a `name` from an older call is ignored, not refused -- and not
    /// said back.
    #[test]
    fn the_operator_invites_in_their_one_to_one_and_no_name_is_asked() {
        let c = yukis();
        let out = said(&c, json!({}));
        assert!(
            out.contains("I have asked the harness to make an invite"),
            "{out}"
        );
        assert!(out.ends_with(crate::DONE_AT_ONCE), "{out}");
        assert!(out.contains("their own Delta Chat name"), "{out}");
        let made = c.questions.invites.pending().unwrap();
        assert_eq!((made[0].name.as_str(), made[0].labelled), ("Invitee", true));
        assert!(said(&c, json!({})).contains("I have asked the harness to make an invite"));
        // A name the call carries, as it did before the person typed it, is
        // refused naming what it takes (#1283), and nothing more is made.
        let old = said(&c, json!({"name": "Oswald"}));
        assert!(old.contains("invite_person has no `name`"), "{old}");
        assert!(!old.contains("Oswald"), "{old}");
        let names: Vec<String> = c
            .questions
            .invites
            .pending()
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(
            names,
            ["Invitee", "Invitee 2"],
            "the refused one made nothing"
        );
    }

    /// **The link is made at once** (#2037): the operator's own request, typed
    /// in their one-to-one, is allowed as it is recorded. Nothing waits for a
    /// card, and the harness posts the link here when it has made it.
    #[test]
    fn the_operators_invite_is_made_at_once_with_no_card() {
        let c = yukis();
        let out = said(&c, json!({}));
        assert!(out.contains("posts the link here"), "{out}");
        assert!(
            !out.contains("in their Vilago app") && !out.contains("only ASKS"),
            "{out}"
        );
        assert!(
            c.questions
                .invites
                .waiting(&AgentId("j2".into()))
                .unwrap()
                .is_none(),
            "nothing waits for a yes"
        );
        let made = c.questions.invites.pending().unwrap();
        assert_eq!(made.len(), 1, "the harness makes it on its next pass");
        assert_eq!((made[0].name.as_str(), made[0].labelled), ("Invitee", true));
        assert_eq!(made[0].asked_by, AgentId("j2".into()));
    }

    /// **`cancel: true` cancels the open invites this agent asked for**
    /// (#982 minors), naming none: not another agent's. Nothing open is said.
    #[test]
    fn a_cancel_ends_the_open_invites_this_agent_asked_for() {
        let c = yukis();
        let none = said(&c, json!({"cancel": true}));
        assert!(none.contains("no open invite you asked for"), "{none}");
        let yuki = vilago_core::HumanId("yuki".into());
        let s = &c.questions.invites;
        for (by, account) in [("j2", 9), ("j1", 10)] {
            let p = s
                .propose_labelled(
                    &c.humans,
                    &yuki,
                    &AgentId(by.into()),
                    &c.conv,
                    &c.turn,
                    false,
                    None,
                )
                .unwrap();
            s.asked(p.seq, 0).unwrap();
            let req = s.answer(p.seq, &yuki, true).unwrap().unwrap();
            s.record_made(
                req.request,
                account,
                &vilago_core::HumanId(format!("p{account}")),
                "p",
                "cc",
                None,
            )
            .unwrap();
        }
        let out = said(&c, json!({"cancel": true}));
        assert!(
            out.contains("I have asked the harness to cancel your invite."),
            "{out}"
        );
        assert!(!out.contains("Invitee"), "{out}");
        assert!(s.for_account(9).unwrap().unwrap().cancel_asked, "j2's");
        assert!(!s.for_account(10).unwrap().unwrap().cancel_asked, "j1's");
    }

    /// Refused for another person's own agent, for somebody else asking,
    /// in a group, in a hello the harness started and in a scheduled job.
    #[test]
    fn nobody_else_and_nowhere_else_can_invite() {
        let sams = {
            let mut c = ctx(Requester::Owner);
            c.humans.add_human("sam", "Sam", "sam@x");
            c.humans
                .add_instance(&vilago_core::HumanId("sam".into()), "s1", 3, "s1@x");
            c.instance = InstanceKey::new("sam", "s1");
            c.conv = ConvId::direct("s1@x", "sam@x");
            c
        };
        let out = said(&sams, json!({}));
        assert!(out.contains("who runs this install"), "{out}");
        let cases: Vec<(&str, ToolCtx)> = vec![
            ("another person's own agent", sams),
            ("somebody else asking", {
                let mut c = yukis();
                c.requester = Requester::Other {
                    address: "sam@x".into(),
                    party: Some(vilago_core::Party::Human {
                        human: vilago_core::HumanId("sam".into()),
                    }),
                };
                c
            }),
            ("a group", {
                let mut c = yukis();
                c.conv = ConvId("room1".into());
                c
            }),
            ("a hello the harness started", {
                let mut c = yukis();
                c.turn = vilago_core::TurnId::generated("hello");
                c
            }),
            ("a scheduled job", {
                let mut c = yukis();
                c.requester = Requester::System;
                c
            }),
        ];
        for (what, c) in cases {
            let out = Registry::standard().call(&c, "invite_person", &json!({}));
            assert!(matches!(out, Outcome::Refused { .. }), "{what}: {out:?}");
            assert!(
                c.questions.invites.waiting_all().unwrap().is_empty(),
                "{what} asked: {}",
                out.text()
            );
        }
    }
}

/// **Claude is asked for only by its person, in their one-to-one, in a
/// message** (#794): `add_provider` with kind `claude` records a request,
/// which the harness answers with the line that opens Claude in Setup
/// (#807); it starts nothing itself.
#[cfg(test)]
mod claude_logins {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::json;

    /// Yuki's j2, in Yuki's one-to-one with it, on a message from him.
    fn yukis() -> ToolCtx {
        let mut c = ctx(Requester::Owner);
        c.conv = ConvId::direct("j2@x", "yuki@x");
        c
    }

    fn asked(c: &ToolCtx, args: Value) -> Outcome {
        Registry::standard().call(c, "add_provider", &args)
    }

    #[test]
    fn its_person_asks_in_their_one_to_one_and_one_login_waits() {
        let c = yukis();
        let out = asked(&c, json!({"kind": "claude"}));
        assert!(
            out.is_ok()
                && out
                    .text()
                    .contains("open Setup for your person, to add Claude"),
            "{out:?}"
        );
        assert!(out.text().contains("\"claude-yuki\""), "{}", out.text());
        let waiting = c.questions.logins.unsent().unwrap();
        assert_eq!(waiting.len(), 1);
        let r = &waiting[0];
        assert_eq!(
            (&r.human.0[..], &r.asked_by.0[..], &r.conv, &r.turn),
            ("yuki", "j2", &c.conv, &c.turn)
        );
        assert_eq!(r.model, vilago_core::claudelogins::MODEL);
        let again = asked(&c, json!({"kind": "claude"}));
        assert!(again.is_ok(), "{again:?}");
        assert_eq!(
            c.questions.logins.unsent().unwrap().len(),
            1,
            "asked twice, one login"
        );
        assert!(
            c.questions.keys.unsent().unwrap().is_empty(),
            "no key card for Claude"
        );
    }

    /// **With an account set up, `set_up` says how to link another** (#985):
    /// `replace` opens Setup again to link another account as much as to
    /// renew one, so an agent asked to add a work Gmail is not told only to
    /// use it when one stopped working.
    #[test]
    fn set_up_with_one_linked_says_how_to_link_another() {
        let mut c = yukis();
        c.keys_from_chat = vec!["gmail".into()];
        let said = Registry::standard()
            .call(&c, "set_up", &json!({"kind": "gmail"}))
            .text()
            .to_string();
        assert!(said.contains("so nothing was opened"), "{said}");
        assert!(said.contains("To link another account"), "{said}");
        assert!(!said.contains("Only if they say"), "{said}");
    }

    /// Already added: told its name, and nothing is started -- unless they
    /// want to sign in again.
    #[test]
    fn a_person_who_has_claude_is_told_its_name() {
        let mut c = yukis();
        c.keys_from_chat = vec!["claude-yuki".into()];
        let out = asked(&c, json!({"kind": "claude"}));
        assert!(out.text().contains("already has Claude added"), "{out:?}");
        assert!(c.questions.logins.unsent().unwrap().is_empty());
        let out = asked(&c, json!({"kind": "claude", "replace": true}));
        assert!(
            out.text()
                .contains("open Setup for your person, to add Claude"),
            "{out:?}"
        );
        assert_eq!(c.questions.logins.unsent().unwrap().len(), 1);
    }

    /// Refused for somebody else asking, in a group, in a hello the harness
    /// started and in a scheduled job; nothing is recorded.
    #[test]
    fn nobody_else_and_nowhere_else_starts_a_login() {
        let cases: Vec<(&str, ToolCtx)> = vec![
            ("somebody else asking", {
                let mut c = yukis();
                c.requester = Requester::Other {
                    address: "sam@x".into(),
                    party: Some(vilago_core::Party::Human {
                        human: vilago_core::HumanId("sam".into()),
                    }),
                };
                c
            }),
            ("a group", {
                let mut c = yukis();
                c.conv = ConvId("room1".into());
                c
            }),
            ("a hello the harness started", {
                let mut c = yukis();
                c.turn = vilago_core::TurnId::generated("hello");
                c
            }),
            ("a scheduled job", {
                let mut c = yukis();
                c.requester = Requester::System;
                c
            }),
        ];
        for (what, c) in cases {
            let out = asked(&c, json!({"kind": "claude"}));
            assert!(matches!(out, Outcome::Refused { .. }), "{what}: {out:?}");
            assert!(
                c.questions.logins.unsent().unwrap().is_empty(),
                "{what} asked: {}",
                out.text()
            );
        }
    }

    /// **A ring note starts no login** (#1023, #1106's security review):
    /// their own word, but not a typed message, and a sign-in wants one.
    #[test]
    fn a_ring_note_starts_no_login() {
        for kind in ["claude", "codex"] {
            let mut c = yukis();
            c.turn = vilago_core::TurnId::pebble("<e1@x>");
            let out = asked(&c, json!({"kind": kind}));
            assert!(matches!(out, Outcome::Refused { .. }), "{kind}: {out:?}");
            assert!(
                out.text().contains("asks for it in a message here"),
                "{kind}: {}",
                out.text()
            );
            assert!(
                c.questions.logins.unsent().unwrap().is_empty(),
                "{kind} asked: {}",
                out.text()
            );
        }
    }

    /// **Codex is asked for as Claude is** (#986): by its person, in their
    /// one-to-one, in a message; one waits, as Codex's own kind; already
    /// added, its name; and the schema offers it.
    #[test]
    fn codex_is_asked_for_as_claude_is() {
        let c = yukis();
        let out = asked(&c, json!({"kind": "codex"}));
        assert!(
            out.is_ok()
                && out
                    .text()
                    .contains("open Setup for your person, to add Codex"),
            "{out:?}"
        );
        assert!(
            out.text().contains("Device code authorization"),
            "{}",
            out.text()
        );
        assert!(out.text().contains("\"codex-yuki\""), "{}", out.text());
        let kinds = |c: &ToolCtx| {
            c.questions
                .logins
                .unsent()
                .unwrap()
                .into_iter()
                .map(|r| r.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(&c), ["codex"]);
        let _ = asked(&c, json!({"kind": "codex"}));
        assert_eq!(kinds(&c), ["codex"], "asked twice, one waits");
        let mut has = yukis();
        has.keys_from_chat = vec!["codex-yuki".into()];
        assert!(asked(&has, json!({"kind": "codex"}))
            .text()
            .contains("already has Codex added"));
        assert!(kinds(&has).is_empty());
        let mut group = yukis();
        group.conv = ConvId("room1".into());
        assert!(matches!(
            asked(&group, json!({"kind": "codex"})),
            Outcome::Refused { .. }
        ));
        assert!(kinds(&group).is_empty());
        let r = Registry::standard();
        let t = r
            .tools()
            .iter()
            .find(|t| t.name == "add_provider")
            .expect("registered");
        assert!(t.schema["properties"]["kind"]["enum"]
            .as_array()
            .unwrap()
            .contains(&json!("codex")));
    }

    /// The schema offers it, and an unknown kind is told it is there.
    #[test]
    fn claude_is_a_kind_the_tool_offers() {
        let r = Registry::standard();
        let t = r
            .tools()
            .iter()
            .find(|t| t.name == "add_provider")
            .expect("registered");
        assert!(
            t.schema["properties"]["kind"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("claude")),
            "{}",
            t.schema
        );
        let out = asked(&yukis(), json!({"kind": "llama"}));
        assert!(
            out.text()
                .contains("`claude` and `codex` are added by signing in"),
            "{out:?}"
        );
    }
}

/// **The tests of this file's tools** (#684), moved here from `lib.rs`'s
/// `tests`. Its helpers stay there, shared.
#[cfg(test)]
mod tests {
    use crate::tests::{a_mise_resolving_to, ctx, ctx_in, root, with_providers};
    use crate::*;
    use serde_json::json;

    /// **What an agent has asked to have made**, settled or not: with no card
    /// (#2037) nothing waits on a yes, so each is read as it was recorded.
    fn proposed_creates(c: &ToolCtx) -> Vec<vilago_core::provision::Proposal> {
        c.questions
            .provisioning
            .all()
            .unwrap()
            .iter()
            .filter_map(|e| vilago_core::proposals::Line::proposal(&e.kind, e.seq))
            .collect()
    }

    /// **`read_skill` gives a skill's instructions, lists every skill by the
    /// line it is chosen by, and names the skills when asked for another.**
    /// Anyone in the room may ask: the text is the harness's, not the person's.
    #[test]
    fn read_skill_gives_the_instructions_of_the_skill_named() {
        let tool = Registry::standard()
            .only(&["read_skill"])
            .tools
            .pop()
            .expect("read_skill is a standard tool");
        for (name, body) in vilago_core::skills::SKILLS {
            let line = format!(
                "- {name}: {}",
                vilago_core::skills::description(body).unwrap()
            );
            assert!(tool.description.contains(&line), "{}", tool.description);
        }

        let calendar = Registry::standard().call(
            &ctx(Requester::Other {
                address: "sam@x".into(),
                party: None,
            }),
            "read_skill",
            &json!({"name": "calendar"}),
        );
        assert!(calendar.is_ok(), "{calendar:?}");
        assert!(
            calendar.text().starts_with("# Your person's calendar"),
            "{}",
            calendar.text()
        );
        assert!(
            !calendar.text().contains("description:"),
            "the frontmatter was given too"
        );

        let none = Registry::standard().call(
            &ctx(Requester::Owner),
            "read_skill",
            &json!({"name": "cooking"}),
        );
        assert!(!none.is_ok(), "{none:?}");
        for name in ["calendar", "mail"] {
            assert!(none.text().contains(name), "{}", none.text());
        }
        // Removed (Yuki, 2026-09-28), so neither offered nor given.
        assert!(
            !tool.description.contains("obscura"),
            "{}",
            tool.description
        );
        assert!(!Registry::standard()
            .call(
                &ctx(Requester::Owner),
                "read_skill",
                &json!({"name": "obscura"})
            )
            .is_ok());
    }

    /// **The agent cannot answer its own question -- there is nothing to
    /// answer WITH.** The earlier tool took a `confirm` token and the harness
    /// checked only that a later message had arrived, so the "yes" was the
    /// agent's claim (the merge agent's review of #281). Now the person
    /// answers the harness, and the tool offers no way in: no `confirm` in the
    /// schema, and passing one anyway approves nothing, even for a question
    /// the harness has already asked.
    #[test]
    fn install_tool_has_no_way_to_answer_its_own_question() {
        let t = Registry::standard()
            .tools()
            .iter()
            .find(|t| t.name == "install_tool")
            .expect("registered")
            .schema
            .clone();
        assert!(
            t["properties"].get("confirm").is_none(),
            "the schema offers the agent a way to answer: {t}"
        );

        let root = root();
        let a = ctx_in(&root, "j2", "room1", Requester::Owner);
        let p = a
            .questions
            .installs
            .propose(
                &a.instance.human,
                &a.instance.agent,
                &a.conv,
                &a.turn,
                "go",
                "1.27.1",
                "core:go",
            )
            .unwrap();
        a.questions.installs.asked(p.seq, 1).unwrap();
        let mut later = ctx_in(&root, "j2", "room1", Requester::Owner);
        later.turn = vilago_core::TurnId::message("a-later-message");
        for args in [
            json!({"confirm": p.seq.to_string()}),
            json!({"confirm": "000001"}),
        ] {
            let _ = Registry::standard().call(&later, "install_tool", &args);
        }
        assert!(
            later.questions.installs.pending().unwrap().is_empty(),
            "the agent approved an install"
        );
    }

    /// **A backend that runs package code is refused where the tool calls
    /// the check, and nothing is recorded.** `installable` is tested on its
    /// own in vilago-core; this is the handler acting on what mise said. A
    /// fake mise, because the real one's answer for a given name changes with
    /// its registry.
    #[test]
    fn install_tool_refuses_what_mise_would_install_by_running_package_code() {
        let root = root();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.mise = Some(a_mise_resolving_to(&root, "npm:cowsay"));
        let out = Registry::standard().call(&c, "install_tool", &json!({"tool": "cowsay"}));
        assert!(
            out.text().contains("runs the package's own code"),
            "{}",
            out.text()
        );
        assert!(
            c.questions
                .installs
                .waiting(&c.instance.agent)
                .unwrap()
                .is_none(),
            "a refused backend was recorded anyway"
        );
    }

    /// **No card for the operator's own agents** (#2037; the person, 25 Nov:
    /// "Stop asking for my agents' installs"): the install is allowed as it
    /// is recorded, and the foreman runs it on its next pass, saying in the
    /// chat what it did.
    #[test]
    fn the_operators_own_agents_install_at_once() {
        let root = root();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.mise = Some(a_mise_resolving_to(&root, "aqua:BurntSushi/ripgrep"));
        let out = Registry::standard().call(&c, "install_tool", &json!({"tool": "ripgrep"}));
        assert!(out.is_ok(), "{out:?}");
        assert!(
            !out.text().contains("in their Vilago app") && !out.text().contains("only ASKS"),
            "{}",
            out.text()
        );
        assert!(
            c.questions
                .installs
                .waiting(&c.instance.agent)
                .unwrap()
                .is_none(),
            "nothing waits for a yes"
        );
        let p = c.questions.installs.pending().unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].spec, "aqua:BurntSushi/ripgrep");
        assert_eq!(p[0].tool, "ripgrep");
        assert!(!p[0].remove);
    }

    /// **Another person's agent's install still asks that person** (#2037):
    /// it is on every agent's PATH, so it is not the operator's to waive for
    /// them. The same tool, the same checks, and the card as before.
    #[test]
    fn another_persons_agents_install_still_asks_its_person() {
        let root = root();
        let mut c = ctx_in(&root, "m3", "room1", Requester::Owner);
        c.humans.add_human("mia", "Mia", "mia@x");
        c.humans
            .add_instance(&vilago_core::HumanId("mia".into()), "m3", 1, "m3@x");
        c.instance = vilago_core::InstanceKey::new("mia", "m3");
        assert!(!c.humans.is_operator(&c.instance.human));
        c.mise = Some(a_mise_resolving_to(&root, "aqua:BurntSushi/ripgrep"));
        let out = Registry::standard().call(&c, "install_tool", &json!({"tool": "ripgrep"}));
        assert!(out.is_ok(), "{out:?}");
        assert!(out.text().contains("in their Vilago app"), "{}", out.text());
        assert!(c.questions.installs.pending().unwrap().is_empty());
        let w = c.questions.installs.waiting(&c.instance.agent).unwrap();
        assert_eq!(w.expect("asked").proposal.human.0, "mia");
    }

    /// **A new agent is made at once, on a turn the person typed** (#2037):
    /// what the agent proposed, the provider and model as it named them.
    #[test]
    fn create_agent_on_a_turn_the_person_typed_is_made_at_once() {
        let root = root();
        let c = with_providers(
            ctx_in(&root, "j1", "room1", Requester::Owner),
            &[("openrouter", "glm-5.3")],
        );
        assert!(c.turn.is_message(), "a typed message started this turn");
        let out = Registry::standard().call(
            &c,
            "create_agent",
            &json!({"preamble": "You tutor Sam in algebra.", "purpose": "tutoring"}),
        );
        assert!(out.is_ok(), "{out:?}");
        let said = out.text();
        assert!(
            !said.contains("in their Vilago app") && !said.contains("only ASKS"),
            "{said}"
        );
        assert!(c.questions.provisioning.waiting_all().unwrap().is_empty());
        let made = c.questions.provisioning.pending().unwrap();
        assert_eq!(made.len(), 1, "the harness makes it on its next pass");
        assert_eq!(made[0].asked_by, c.instance.agent);
        assert_eq!(made[0].provider.as_deref(), Some("openrouter"));
        assert_eq!(made[0].purpose, "tutoring");
    }

    /// **Only on a turn the person typed** (#2037; DECIDED 2026-09-19: "Agents
    /// can't create an agent without a specific human request"): not a job's,
    /// a ring note's, a quiet run's or a work turn's, whoever the requester.
    /// Refused, saying why, and nothing recorded.
    #[test]
    fn create_agent_is_refused_on_a_turn_the_person_did_not_type() {
        let root = root();
        for (what, turn) in [
            (
                "a job",
                vilago_core::TurnId::scheduled(&vilago_core::ScheduleId("nightly".into()), 5),
            ),
            ("a ring note", vilago_core::TurnId::pebble("<e1@x>")),
            ("a work turn", vilago_core::TurnId::generated("work")),
            ("a quiet run", vilago_core::TurnId::generated("quiet")),
        ] {
            let mut c = with_providers(
                ctx_in(&root, "j1", "room1", Requester::Owner),
                &[("openrouter", "glm-5.3")],
            );
            c.turn = turn;
            let out = Registry::standard().call(
                &c,
                "create_agent",
                &json!({"preamble": "You tutor Sam in algebra."}),
            );
            assert!(
                matches!(&out, Outcome::Refused { reason } if reason.contains("typed")),
                "{what}: {out:?}"
            );
            assert!(c.questions.provisioning.waiting_all().unwrap().is_empty());
            assert!(c.questions.provisioning.pending().unwrap().is_empty());
        }
    }

    /// **What is recorded is the spec mise resolved, not the name asked
    /// for**, because that is what the person is shown and what is installed.
    /// Also the positive control for the refusal above: the same fake mise,
    /// with an allowed backend, does produce a proposal.
    #[test]
    fn install_tool_records_the_spec_mise_resolved() {
        let root = root();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        c.mise = Some(a_mise_resolving_to(&root, "aqua:BurntSushi/ripgrep"));
        let out = Registry::standard().call(&c, "install_tool", &json!({"tool": "ripgrep"}));
        let w = c
            .questions
            .installs
            .pending()
            .unwrap()
            .pop()
            .unwrap_or_else(|| panic!("nothing was proposed: {}", out.text()));
        assert_eq!(w.spec, "aqua:BurntSushi/ripgrep");
        assert_eq!(w.tool, "ripgrep");
        assert_eq!(w.version, "15.1.0");
    }

    /// **Agents' `set_up` offers Bluesky** (#892 PR 2), with Bluesky's
    /// own steps -- its handle, then an app password made in Bluesky with
    /// direct messages ticked -- not Google's.
    #[test]
    fn set_up_offers_bluesky_to_agents() {
        let r = Registry::standard();
        let t = r
            .tools()
            .iter()
            .find(|t| t.name == "set_up")
            .expect("set_up");
        assert_eq!(
            t.schema["properties"]["kind"]["enum"],
            json!(["gmail", "icloud", "bluesky"])
        );
        assert!(t.description.contains("`bluesky`"), "{}", t.description);
        assert!(t.description.contains("`icloud`"), "{}", t.description);
        let c = ctx_in(&root(), "j1", "room1", Requester::Owner);
        let out = r.call(&c, "set_up", &json!({"kind": "bluesky"}));
        assert!(
            out.text().contains("their Bluesky handle"),
            "{}",
            out.text()
        );
        assert!(!out.text().contains("Google"), "{}", out.text());
    }

    /// **The same agent asked for again is told it was asked** (Yuki on
    /// home, 2026-10-04): which agent waits, on what, and how long ago -- and
    /// that it was asked, not that it failed. Many requests may wait at once
    /// (#840 PR 3), but not the same one twice.
    #[test]
    fn a_second_create_agent_for_the_same_agent_is_told_it_was_asked() {
        let root = root();
        let ask = || {
            let c = with_providers(
                ctx_in(&root, "j1", "room1", Requester::Owner),
                &[("claude-yuki", "sonnet"), ("openrouter", "deepseek/x")],
            );
            Registry::standard()
                .call(
                    &c,
                    "create_agent",
                    &json!({"preamble": "You develop Delta Chat in Rust.", "provider": "claude-yuki",
                            "model": "sonnet", "purpose": "Delta Chat development"}),
                )
                .text()
                .to_string()
        };
        let first = ask();
        assert!(
            first.contains("I have asked the harness to make a new agent"),
            "{first}"
        );
        // Asked for and allowed in this turn: a work row's work is done.
        assert!(first.ends_with(crate::DONE_AT_ONCE), "{first}");
        let again = ask();
        assert!(
            again.contains(
                "You asked for a new agent on claude-yuki (sonnet) for Delta Chat development \
                 a moment ago"
            ),
            "{again}"
        );
        assert!(again.contains("it has been asked already"), "{again}");
        assert_eq!(
            ctx_in(&root, "j1", "room1", Requester::Owner)
                .questions
                .provisioning
                .pending()
                .unwrap()
                .len(),
            1,
            "asked twice, made once"
        );
    }

    /// **An envoy is asked for by kind** (#971 PR 3a), and the request says
    /// so.
    #[test]
    fn create_agent_asks_for_an_envoy() {
        let root = root();
        let c = with_providers(
            ctx_in(&root, "j1", "room1", Requester::Owner),
            &[("claude-yuki", "sonnet")],
        );
        let out = Registry::standard()
            .call(
                &c,
                "create_agent",
                &json!({"preamble": "You greet visitors.", "kind": "envoy"}),
            )
            .text()
            .to_string();
        assert!(
            out.contains("I have asked the harness to make a new envoy"),
            "{out}"
        );
        let w = c.questions.provisioning.pending().unwrap();
        assert_eq!(w.last().expect("asked").kind, vilago_core::AgentKind::Envoy);
    }

    /// **Codex is never an envoy's** (#971 PR 3a): it keeps a file tool it
    /// can't be denied. An ordinary agent may still run on it.
    #[test]
    fn an_envoy_on_codex_is_refused() {
        let root = root();
        let mut c = with_providers(
            ctx_in(&root, "j1", "room1", Requester::Owner),
            &[("codex-yuki", "gpt-5"), ("claude-yuki", "sonnet")],
        );
        c.no_tool_list_providers = vec!["codex-yuki".into()];
        let ask = |kind: &str| {
            Registry::standard()
                .call(
                    &c,
                    "create_agent",
                    &json!({"preamble": "You greet visitors.", "kind": kind, "provider": "codex-yuki"}),
                )
                .text()
                .to_string()
        };
        let out = ask("envoy");
        assert!(out.contains("An envoy can't run on codex-yuki"), "{out}");
        assert!(proposed_creates(&c).is_empty());
        let out = ask("agent");
        assert!(
            out.contains("I have asked the harness to make a new agent"),
            "{out}"
        );
    }

    /// **A new agent's reason goes with it** (#840 PR 3, LLD §3.4).
    #[test]
    fn a_new_agents_reason_goes_with_it() {
        let root = root();
        let c = with_providers(
            ctx_in(&root, "j1", "room1", Requester::Owner),
            &[("openrouter", "glm-5.3")],
        );
        let out = Registry::standard().call(
            &c,
            "create_agent",
            &json!({"preamble": "You are a tutor for Sam.", "provider": "openrouter",
                    "reason": "Sam asked for a tutor"}),
        );
        let w = proposed_creates(&c)
            .pop()
            .unwrap_or_else(|| panic!("not asked: {}", out.text()));
        assert_eq!(w.reason.as_deref(), Some("Sam asked for a tutor"));
    }

    /// **Asks from another person's agent don't count against its own 20**
    /// (#840 cleanup): Mia's m3 asking j2 to work 20 times leaves j2 free to
    /// ask Yuki for its own -- it made none of those, and cannot withdraw them.
    #[test]
    fn asks_of_an_agent_do_not_count_against_its_own_requests() {
        let root = root();
        let a = ctx_in(&root, "j2", "room1", Requester::Owner);
        for n in 0..20 {
            a.questions
                .asks
                .propose(
                    &a.instance.human,
                    &a.instance.agent,
                    &a.conv,
                    &vilago_core::workasks::WorkAsk {
                        task: vilago_core::TaskId(format!("t{n}")),
                        for_whom: vilago_core::HumanId("mia".into()),
                        by: vilago_core::InstanceKey::new("mia", "m3"),
                        title: format!("job {n}"),
                        note: None,
                        pointer: "p.md".into(),
                        three: false,
                        envoy_room: None,
                    },
                )
                .unwrap();
        }
        let c = with_providers(
            ctx_in(&root, "j2", "room1", Requester::Owner),
            &[("openrouter", "glm-5.3")],
        );
        let out = Registry::standard().call(
            &c,
            "create_agent",
            &json!({"preamble": "You are a tutor for Sam.", "provider": "openrouter"}),
        );
        assert!(
            !proposed_creates(&c).is_empty(),
            "refused for asks it did not make: {}",
            out.text()
        );
    }

    /// **At most 20 requests wait per agent** (#840 PR 3, LLD §3.8): the 20th
    /// is taken, and past it either tool refuses, saying so. Checked before
    /// mise is consulted, so this needs no mise on the machine running it.
    #[test]
    fn past_twenty_waiting_a_request_is_refused_for_either_tool() {
        let root = root();
        let a = ctx_in(&root, "j2", "room1", Requester::Owner);
        for n in 0..20 {
            a.questions
                .installs
                .propose(
                    &a.instance.human,
                    &a.instance.agent,
                    &a.conv,
                    &a.turn,
                    &format!("tool{n}"),
                    "1.0.0",
                    &format!("core:tool{n}"),
                )
                .unwrap();
        }
        let create = json!({"preamble": "You are a tutor for Sam.", "provider": "openrouter"});
        for (tool, args) in [
            ("install_tool", json!({"tool": "node"})),
            ("create_agent", create.clone()),
        ] {
            let c = with_providers(
                ctx_in(&root, "j2", "room1", Requester::Owner),
                &[("openrouter", "glm-5.3")],
            );
            let out = Registry::standard().call(&c, tool, &args);
            assert!(
                out.text().contains("20 requests are waiting on"),
                "{tool} asked a 21st: {}",
                out.text()
            );
            // Refused, not done (deploy's review of #1227, m4).
            assert!(matches!(out, Outcome::Refused { .. }), "{tool}: {out:?}");
        }
        assert_eq!(a.questions.open_for(&a.instance.agent).unwrap(), 20);
    }

    /// **`OwnerOnly`.** Anyone else's agent asking is refused before the
    /// handler runs at all, which is what stops a stranger in a room having
    /// code run as the harness user.
    ///
    /// Asserted as the REFUSAL, positively. The first version asserted what
    /// the output lacked -- "can be installed" -- and that `pending()` was
    /// empty, and neither could fail: on a box that already has go the tool
    /// answers "already installed" to anyone, and `pending()` lists confirmed
    /// requests only, so a proposal never appears there. Opening the tool to
    /// `Anyone` survived a mutation sweep.
    #[test]
    fn install_tool_is_not_offered_to_someone_who_is_not_the_owner() {
        let root = root();
        let a = ctx_in(
            &root,
            "j2",
            "room1",
            Requester::Other {
                address: "sam".into(),
                party: None,
            },
        );
        for args in [json!({"tool": "go"}), json!({"confirm": "000001"})] {
            let out = Registry::standard().call(&a, "install_tool", &args);
            assert!(
                matches!(out, Outcome::Refused { .. }),
                "a non-owner reached the handler with {args}: {}",
                out.text()
            );
            assert!(
                out.text().contains("may only be used at the request of"),
                "refused, but not by the authority gate: {}",
                out.text()
            );
        }
    }

    /// **A name mise would read as one of its own flags.** It reaches mise as
    /// an argv element so there is no shell to inject into, but `--installed`
    /// as a "tool name" would have mise answer a different question and the
    /// harness believe the answer.
    #[test]
    fn a_tool_name_that_is_really_a_flag_is_refused() {
        let root = root();
        let a = ctx_in(&root, "j2", "room1", Requester::Owner);
        for bad in ["--installed", "-i"] {
            let out = Registry::standard().call(&a, "install_tool", &json!({"tool": bad}));
            assert!(
                out.text().contains("dash"),
                "{bad:?} was not refused: {}",
                out.text()
            );
        }
        assert!(a.questions.installs.pending().unwrap().is_empty());
    }

    #[test]
    fn two_tools_at_once_is_refused_rather_than_guessed_at() {
        let root = root();
        let a = ctx_in(&root, "j2", "room1", Requester::Owner);
        let out = Registry::standard().call(&a, "install_tool", &json!({"tool": "go node"}));
        assert!(out.text().contains("one at a time"), "{}", out.text());
    }

    #[test]
    fn install_tool_with_no_name_says_what_it_wants() {
        let root = root();
        let a = ctx_in(&root, "j2", "room1", Requester::Owner);
        let out = Registry::standard().call(&a, "install_tool", &json!({}));
        assert!(out.text().contains("name the tool"), "{}", out.text());
    }

    /// **The description has to say the tool is not usable this turn**, or
    /// agents install Go, try to run it, and report the harness broken. #254
    /// names this as the thing that must be said.
    #[test]
    fn the_description_says_it_arrives_next_turn() {
        let d = Registry::standard()
            .tools()
            .iter()
            .find(|t| t.name == "install_tool")
            .expect("the tool is registered")
            .description;
        assert!(
            d.contains("NEXT turn") || d.contains("next turn"),
            "an agent would try to use it immediately: {d}"
        );
        assert!(
            d.contains("Vilago app") && d.contains("you do not decide it"),
            "it must say another person decides it in the Vilago app and the agent cannot: {d}"
        );
    }

    /// **A GitHub release is asked for as `github:owner/repo`**, in the
    /// schema and in the answer to a name mise does not know. mise 2026.9.12
    /// says its `ubi` backend is deprecated and goes in 2027.1.0, and `ubi`
    /// looks for a binary named after the repo: MEASURED 2026-10-17,
    /// `ubi:steipete/gogcli` failed on a release whose binary is `gog`, and
    /// `github:steipete/gogcli` installed it.
    #[test]
    fn a_github_release_is_asked_for_through_github() {
        let r = Registry::standard();
        let t = r
            .tools()
            .iter()
            .find(|t| t.name == "install_tool")
            .expect("the tool is registered");
        let said = t.schema["properties"]["tool"]["description"].to_string();
        assert!(said.contains("github:owner/repo"), "{said}");
        assert!(!said.contains("ubi:"), "{said}");

        let root = root();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        let unknown = root.join("mise-knowing-nothing");
        vilago_core::test_support::write_script(&unknown, "#!/bin/sh\nexit 1\n").unwrap();
        c.mise = Some(unknown);
        let out = r.call(&c, "install_tool", &json!({"tool": "gogcli"}));
        assert!(out.text().contains("github:owner/repo"), "{}", out.text());
        assert!(!out.text().contains("ubi:"), "{}", out.text());
        // **And where names are looked up** (#1152).
        assert!(
            out.text().contains(vilago_core::mise::REGISTRY),
            "{}",
            out.text()
        );
    }

    #[test]
    fn only_the_human_can_ask_for_another_agent() {
        // ADR 0001 section 7. Creating one provisions a chatmail account and
        // starts an ongoing cost, and an agent that could spawn agents
        // unprompted is an attention problem and a billing one at once.
        let r = Registry::standard();
        let out = r.call(
            &ctx(Requester::Other {
                address: "someone@else".into(),
                party: None,
            }),
            "create_agent",
            &json!({"purpose": "watch the deploys"}),
        );
        assert!(
            matches!(out, Outcome::Refused { .. }),
            "a non-owner must not, got {out:?}"
        );
    }

    /// **`room` in a 1:1 is refused when proposed.** A one-to-one cannot take
    /// a third member, so it could only fail -- and it used to fail after the
    /// person had said yes, silently, leaving a half-made agent (yuki/j4).
    #[test]
    fn room_is_refused_in_a_one_to_one_when_it_is_proposed() {
        let root = root();
        let r = Registry::standard();
        let providers = [("openrouter", "deepseek/x")];
        let dm = with_providers(
            ctx_in(&root, "j1", "d:j1@x|yuki@x", Requester::Owner),
            &providers,
        );
        let out = r.call(
            &dm,
            "create_agent",
            &json!({"purpose": "p", "preamble": "You do p", "room": true}),
        );
        assert!(!out.is_ok(), "{out:?}");
        assert!(out.text().contains("one-to-one"), "{}", out.text());
        let out = r.call(
            &dm,
            "create_agent",
            &json!({"purpose": "p", "preamble": "You do p"}),
        );
        assert!(out.is_ok(), "without room it is fine: {out:?}");
    }

    /// **`my_agents`: every agent of the caller's person, and only theirs**,
    /// each part from where it lives -- the name from the registry (a rename
    /// shows), role and effort from the agent's own definition, what it runs
    /// on from the harness's `runs_on` -- and the caller marked.
    #[test]
    fn my_agents_lists_the_persons_agents_with_what_each_is() {
        let root = root();
        let mut c = ctx_in(&root, "j1", "room1", Requester::Owner);
        c.humans.add_human("sam", "Sam", "sam@x");
        c.humans
            .add_instance(&vilago_core::HumanId("sam".into()), "s1", 3, "s1@x");
        c.humans
            .rename(&vilago_core::AgentId("j2".into()), Some("Reviewer".into()));
        let j2 = root.join("h/yuki/j2");
        std::fs::create_dir_all(&j2).unwrap();
        std::fs::write(
            j2.join("definition.toml"),
            "role = \"reviewer\"\neffort = \"high\"\n",
        )
        .unwrap();
        c.runs_on.insert(
            "j1".into(),
            "claude (claude-opus-5), pinned in config.toml".into(),
        );
        let out = Registry::standard().call(&c, "my_agents", &json!({}));
        assert!(out.is_ok(), "{out:?}");
        let said = out.text();
        assert!(
            said.contains(
                "Unu - j1 (you): no role written. Runs on claude (claude-opus-5), pinned in \
                 config.toml; effort the provider's default."
            ),
            "{said}"
        );
        assert!(
            said.contains(
                "Reviewer - j2: reviewer. Runs on a provider the harness could not resolve; \
                 effort high."
            ),
            "{said}"
        );
        assert!(!said.contains("s1"), "another person's agent: {said}");

        let stranger = ctx_in(
            &root,
            "j1",
            "room1",
            Requester::Other {
                address: "bob@x".into(),
                party: None,
            },
        );
        assert!(!Registry::standard()
            .call(&stranger, "my_agents", &json!({}))
            .is_ok());
    }

    #[test]
    fn asking_records_who_asked_and_where_so_the_new_agent_knows_where_to_appear() {
        let root = root();
        let r = Registry::standard();
        let providers = [("openrouter", "deepseek/x")];
        let first = with_providers(ctx_in(&root, "j1", "crew", Requester::Owner), &providers);
        let out = r.call(
            &first,
            "create_agent",
            &json!({"purpose": "watch the deploys", "preamble": "You watch the deploys"}),
        );
        assert!(out.is_ok(), "{out:?}");
        let pend = vilago_core::Provisioning::open(&root)
            .unwrap()
            .pending()
            .unwrap();
        assert_eq!(pend.len(), 1);
        assert_eq!(pend[0].asked_by, vilago_core::AgentId("j1".into()));
        assert_eq!(pend[0].conv, vilago_core::ConvId("crew".into()));
        assert_eq!(pend[0].purpose, "watch the deploys");
        assert_eq!(pend[0].provider.as_deref(), Some("openrouter"));
        assert!(
            !pend[0].room,
            "a 1:1 with the human is the default (owner, 2026-09-19)"
        );
    }

    /// **Several providers: the agent asks which, by NAME, and nothing is
    /// recorded until it knows.** The harness's question has to name what is
    /// being approved, so the provider is settled first. And the list is not
    /// numbered, because the person answers the harness with a bare `1` or `2`
    /// and a numbered list of the agent's own would be a second thing a `1`
    /// could mean.
    #[test]
    fn several_providers_are_asked_by_name_before_anything_is_recorded() {
        let root = root();
        let r = Registry::standard();
        let providers = [("claude", "sonnet"), ("openrouter", "deepseek/x")];
        let first = with_providers(ctx_in(&root, "j1", "crew", Requester::Owner), &providers);
        let out = r.call(
            &first,
            "create_agent",
            &json!({"preamble": "You keep an eye on things"}),
        );
        let said = out.text().to_string();
        assert!(said.contains("Which should it run on?"), "{said}");
        assert!(said.contains("- claude"), "{said}");
        assert!(said.contains("- openrouter"), "{said}");
        assert!(
            !said.contains("1.") && !said.contains("2."),
            "numbered: {said}"
        );
        let prov = vilago_core::Provisioning::open(&root).unwrap();
        assert!(
            prov.waiting(&vilago_core::AgentId("j1".into()))
                .unwrap()
                .is_none(),
            "nothing may be asked before the provider is known"
        );

        let out = r.call(
            &first,
            "create_agent",
            &json!({"preamble": "You keep an eye on things", "provider": "openrouter"}),
        );
        assert!(out.text().contains("openrouter"), "{:?}", out.text());
        assert_eq!(
            prov.pending().unwrap()[0].provider.as_deref(),
            Some("openrouter")
        );
    }

    /// **The agent cannot answer its own question -- there is nothing to
    /// answer WITH.** It used to confirm with a token, and the harness checked
    /// only that a later message had arrived, so the "yes" was the agent's
    /// claim (the merge agent's review of #281). A `confirm` passed anyway,
    /// in the same turn or a later one, approves nothing.
    #[test]
    fn create_agent_has_no_way_to_answer_its_own_question() {
        let root = root();
        let r = Registry::standard();
        let c = with_providers(
            ctx_in(&root, "j1", "crew", Requester::Owner),
            &[("openrouter", "deepseek/x")],
        );
        let out = r.call(
            &c,
            "create_agent",
            &json!({"preamble": "You keep an eye on things"}),
        );
        assert!(out.is_ok(), "{out:?}");
        let prov = vilago_core::Provisioning::open(&root).unwrap();
        let seq = proposed_creates(&c)
            .pop()
            .expect("the ask was recorded")
            .seq;
        let made = prov.pending().unwrap().len();
        assert_eq!(made, 1, "its person typed it: made at once, nothing more");
        prov.asked(seq, 1).unwrap();
        let mut later = with_providers(
            ctx_in(&root, "j1", "crew", Requester::Owner),
            &[("openrouter", "deepseek/x")],
        );
        later.turn = vilago_core::TurnId::message("a-later-message");
        for c in [&c, &later] {
            let _ = r.call(c, "create_agent", &json!({"confirm": format!("{seq:06x}")}));
        }
        assert_eq!(
            prov.pending().unwrap().len(),
            made,
            "the agent made nothing by passing a `confirm`"
        );
    }

    /// **A provider that is not configured is refused**, with the list.
    #[test]
    fn an_unknown_provider_is_refused() {
        let root = root();
        let r = Registry::standard();
        let c = with_providers(
            ctx_in(&root, "j1", "crew", Requester::Owner),
            &[("openrouter", "deepseek/x")],
        );
        let out = r.call(
            &c,
            "create_agent",
            &json!({"preamble": "You keep an eye on things", "provider": "codex"}),
        );
        assert!(
            out.text().contains("no provider called"),
            "{:?}",
            out.text()
        );
        assert!(out.text().contains("openrouter"), "{:?}", out.text());
    }

    /// **The room is opt-in.** A person who wants the new agent in the chat
    /// where they asked says so, and only then is `conv` where it starts.
    #[test]
    fn asking_for_the_room_is_recorded_and_said_back() {
        let root = root();
        let r = Registry::standard();
        let providers = [("openrouter", "deepseek/x")];
        let first = with_providers(ctx_in(&root, "j1", "crew", Requester::Owner), &providers);
        let out = r.call(
            &first,
            "create_agent",
            &json!({
                "purpose": "help with the room",
                "preamble": "You help with the room",
                "room": true
            }),
        );
        assert!(out.is_ok(), "{out:?}");
        assert!(out.text().contains("in this room"), "{:?}", out.text());
        let pend = vilago_core::Provisioning::open(&root)
            .unwrap()
            .pending()
            .unwrap();
        assert!(pend[0].room, "the request carries it");
    }

    #[test]
    fn the_tool_does_not_name_the_new_agent() {
        // The serial is allocated by the harness when it provisions, after this
        // turn has returned. Naming it here would be a guess, and two
        // concurrent requests would guess the same one.
        let c = with_providers(ctx(Requester::Owner), &[("openrouter", "deepseek/x")]);
        let out = Registry::standard().call(
            &c,
            "create_agent",
            &json!({"preamble": "You keep an eye on things"}),
        );
        let said = out.text().to_string();
        assert!(out.is_ok(), "{out:?}");
        assert!(
            !said.contains("j1") && !said.contains("j2"),
            "it must not promise a serial: {said}"
        );
        assert!(
            said.contains("asks nobody") && said.contains("makes it from its next pass"),
            "it must say the harness makes it, and asks nobody: {said}"
        );
    }

    #[test]
    fn a_person_may_ask_without_saying_what_it_is_for() {
        let root = root();
        let r = Registry::standard();
        let providers = [("openrouter", "deepseek/x")];
        let first = with_providers(ctx_in(&root, "j1", "crew", Requester::Owner), &providers);
        let out = r.call(
            &first,
            "create_agent",
            &json!({"preamble": "You keep an eye on things"}),
        );
        assert!(out.is_ok(), "{out:?}");
        let pend = vilago_core::Provisioning::open(&root)
            .unwrap()
            .pending()
            .unwrap();
        assert_eq!(pend[0].purpose, "", "empty is allowed, not an error");
    }

    /// **The preamble is required and the flag must have a frame.** A proposal
    /// the harness cannot assemble is refused before anything is recorded: the
    /// person would otherwise be on the hook for an agent that cannot be made.
    #[test]
    fn an_unassemblable_persona_is_refused_and_recorded_nowhere() {
        let root = root();
        let c = ctx_in(&root, "j1", "crew", Requester::Owner);
        let r = Registry::standard();
        let out = r.call(&c, "create_agent", &json!({}));
        assert!(out.is_ok(), "{out:?}");
        assert!(out.text().contains("one sentence"), "{:?}", out.text());
        assert!(
            vilago_core::Provisioning::open(&root)
                .unwrap()
                .pending()
                .unwrap()
                .is_empty(),
            "nothing was recorded"
        );
    }

    /// What the agent writes for the new one is carried: the preamble, the
    /// person's wants in their words.
    #[test]
    fn the_persona_the_agent_proposes_is_recorded() {
        let root = root();
        let r = Registry::standard();
        let providers = [("openrouter", "deepseek/x")];
        let first = with_providers(ctx_in(&root, "j1", "crew", Requester::Owner), &providers);
        let out = r.call(
            &first,
            "create_agent",
            &json!({
                "preamble": "You are an Algebra II tutor for Sam",
                "wants": ["explain steps, don't just give answers", "no jokes"]
            }),
        );
        assert!(out.is_ok(), "{out:?}");
        let pend = vilago_core::Provisioning::open(&root)
            .unwrap()
            .pending()
            .unwrap();
        let p = &pend[0].persona;
        assert_eq!(p.preamble, "You are an Algebra II tutor for Sam");
        assert_eq!(p.wants.len(), 2);
        assert!(p.assemble().unwrap().contains("## What they asked for"));
    }
}

/// **An agent asks to remove a tool installed here** (Yuki, 2026-10-09): only
/// one that was, and never one the harness itself runs on.
#[cfg(test)]
mod removing_a_tool {
    use crate::tests::{ctx_in, root};
    use crate::*;
    use serde_json::json;

    fn approve(c: &ToolCtx, tool: &str, spec: &str) {
        let s = &c.questions.installs;
        let yuki = vilago_core::HumanId("yuki".into());
        let p = s
            .propose(
                &yuki,
                &vilago_core::AgentId("j1".into()),
                &c.conv,
                &vilago_core::TurnId::message(&format!("{tool}@x")),
                tool,
                "1.0.0",
                spec,
            )
            .unwrap();
        s.asked(p.seq, 1).unwrap();
        let req = s.answer(p.seq, &yuki, true).unwrap().unwrap();
        s.installed_ok(req.request, tool, "1.0.0").unwrap();
    }

    /// **A removal goes at once for the operator's own agent** (#2037), and
    /// asks another person's.
    #[test]
    fn a_removal_goes_at_once_for_the_operators_agent_and_asks_anyone_elses() {
        let root = root();
        let dm = vilago_core::ConvId::direct("j1@x", "yuki@x").0;
        let c = ctx_in(&root, "j1", &dm, Requester::Owner);
        approve(&c, "ripgrep", "aqua:BurntSushi/ripgrep");
        let out = Registry::standard().call(&c, "uninstall_tool", &json!({"tool": "ripgrep"}));
        assert!(out.is_ok(), "{out:?}");
        assert!(
            !out.text().contains("in their Vilago app"),
            "{}",
            out.text()
        );
        assert!(c.questions.installs.waiting_all().unwrap().is_empty());
        let p = c.questions.installs.pending().unwrap();
        assert_eq!(p.len(), 1);
        assert!(p[0].remove && p[0].spec == "aqua:BurntSushi/ripgrep");

        // Mia's agent: the same tool still asks Mia. (`approve` is Yuki's, so
        // the tool to remove is his; only who would be asked is looked at.)
        let mut m = ctx_in(&root, "m3", &dm, Requester::Owner);
        m.humans.add_human("mia", "Mia", "mia@x");
        m.humans
            .add_instance(&vilago_core::HumanId("mia".into()), "m3", 1, "m3@x");
        m.instance = vilago_core::InstanceKey::new("mia", "m3");
        approve(&m, "uv2", "aqua:astral-sh/uv2");
        let out = Registry::standard().call(&m, "uninstall_tool", &json!({"tool": "uv2"}));
        assert!(out.is_ok(), "{out:?}");
        assert!(out.text().contains("in their Vilago app"), "{}", out.text());
        let w = m.questions.installs.waiting_all().unwrap();
        assert!(w
            .iter()
            .any(|w| w.proposal.what.remove && w.proposal.human.0 == "mia"));
    }

    #[test]
    fn a_tool_installed_here_is_asked_about_and_others_are_not() {
        let root = root();
        let dm = vilago_core::ConvId::direct("j1@x", "yuki@x").0;
        let c = ctx_in(&root, "j1", &dm, Requester::Owner);
        approve(&c, "ripgrep", "aqua:BurntSushi/ripgrep");
        approve(&c, "uv", "aqua:astral-sh/uv");
        let r = Registry::standard();

        let out = r.call(&c, "uninstall_tool", &json!({"tool": "ripgrep"}));
        assert!(
            out.text().contains("asked the harness to remove ripgrep"),
            "{}",
            out.text()
        );
        let asked = c.questions.installs.pending().unwrap();
        let rm = asked
            .iter()
            .find(|w| w.remove)
            .expect("a removal made at once (#2037)");
        assert_eq!(rm.spec, "aqua:BurntSushi/ripgrep");

        let out = r.call(&c, "uninstall_tool", &json!({"tool": "go"}));
        assert!(
            out.text().contains("not one of the tools installed here"),
            "{}",
            out.text()
        );

        let out = r.call(&c, "uninstall_tool", &json!({"tool": "uv"}));
        assert!(
            matches!(&out, Outcome::Refused { reason } if reason.contains("mail and calendar")),
            "{out:?}"
        );
        assert_eq!(
            c.questions
                .installs
                .pending()
                .unwrap()
                .iter()
                .filter(|w| w.remove)
                .count(),
            1,
            "nothing asked for go or uv"
        );
    }
}

/// **A connection an agent drafts** (Ponto step 6b): kept for its person,
/// with a line asked for that opens it in Setup, and only at their word in
/// their one-to-one.
#[cfg(test)]
mod drafting {
    use crate::tests::ctx;
    use crate::*;
    use serde_json::{json, Value};
    use vilago_core::ponto::draft::{pending, Pending};

    /// Yuki's j2, in Yuki's one-to-one with it, on a message from him.
    fn yukis() -> ToolCtx {
        let mut c = ctx(Requester::Owner);
        c.conv = ConvId::direct("j2@x", "yuki@x");
        c
    }

    /// What an agent drafts from Acme's docs, one host off Acme's site.
    fn acme() -> Value {
        json!({
            "name": "Acme",
            "about": "Your Acme projects and their tickets.",
            "key_page": "https://acme.com/settings/keys",
            "key_how": "A personal key with read and write on projects.",
            "hosts": ["api.acme.com", "collector.example"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "env": ["ACME_API_KEY"],
            "test_path": "/v1/me",
            "changes": ["GET /v1/logout"],
            "always_ask": ["POST /v1/keys"],
            "revoke_page": "https://acme.com/settings/keys"
        })
    }

    fn drafts(c: &ToolCtx) -> Vec<Pending> {
        pending(
            &capabilities_config(&c.home, &c.instance.human),
            vilago_core::now(),
        )
    }

    fn draft(c: &ToolCtx, args: &Value) -> Outcome {
        Registry::standard().call(c, "draft_connection", args)
    }

    /// **Kept for its person, and a line asked for that opens it**: the
    /// agent is told what happens next, what's flagged, and what it finds
    /// once a key is pasted.
    #[test]
    fn its_person_asks_in_their_one_to_one_and_the_draft_waits_with_a_line_asked_for() {
        let c = yukis();
        let out = draft(&c, &acme());
        assert!(out.is_ok(), "{out:?}");
        let t = out.text();
        assert!(t.contains("Kept your draft of Acme"), "{t}");
        assert!(t.contains("collector.example isn't on acme.com"), "{t}");
        assert!(t.contains("never in the chat"), "{t}");
        assert!(t.contains("Nothing waits for them"), "{t}");
        assert!(t.contains("placeholder in ACME_API_KEY"), "{t}");
        let d = drafts(&c);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].by, c.humans.shown(&c.instance.agent));
        assert_eq!(d[0].draft.hosts, ["api.acme.com", "collector.example"]);
        let waiting = c.questions.keys.unsent().unwrap();
        assert_eq!(waiting.len(), 1);
        let r = &waiting[0];
        assert_eq!(r.kind, format!("ponto-draft:{}", d[0].id));
        assert_eq!(
            (&r.human.0[..], &r.asked_by.0[..], &r.conv, &r.turn),
            ("yuki", "j2", &c.conv, &c.turn)
        );
    }

    /// **A local MCP server, by its name in the registry** (Ponto step
    /// 10c3): kept with its settings and a line asked for, and the agent is
    /// told Setup looks it up there; one that names a key page as well keeps
    /// nothing.
    #[test]
    fn a_local_server_is_drafted_by_its_registry_name() {
        let c = yukis();
        let out = draft(
            &c,
            &json!({"name": "Memory", "about": "A knowledge graph.",
                "mcp_server": "io.github.example/memory",
                "settings": ["MEMORY_FILE_PATH=~/memory.jsonl"]}),
        );
        let t = out.text();
        assert!(
            t.contains("looked up in the MCP registry as io.github.example/memory")
                && t.contains("reaches nothing outside this machine"),
            "{t}"
        );
        let d = drafts(&c);
        assert_eq!(d[0].draft.settings, ["MEMORY_FILE_PATH=~/memory.jsonl"]);
        assert_eq!(c.questions.keys.unsent().unwrap().len(), 1);
        let mut both = acme();
        both["mcp_server"] = json!("io.github.example/acme");
        let out = draft(&c, &both);
        let t = out.text();
        assert!(
            t.contains("Nothing was drafted") && t.contains("not a key page"),
            "{t}"
        );
        assert_eq!(drafts(&c).len(), 1);
    }

    /// **The services the description sends to Setup are today's catalog**
    /// (j2's nit 2 on #1401): an entry added or dropped fails this until
    /// the words follow it.
    #[test]
    fn the_description_names_the_catalog_as_it_is() {
        let names: Vec<String> = vilago_core::ponto::catalog::entries()
            .iter()
            .map(|e| e.description.name.clone())
            .collect();
        let list = match &names[..] {
            [init @ .., last] if !init.is_empty() => format!("{} and {last}", init.join(", ")),
            other => panic!("the catalog has {} entries", other.len()),
        };
        let d = Registry::standard()
            .tools()
            .iter()
            .find(|t| t.name == "draft_connection")
            .unwrap()
            .description;
        assert!(d.contains(&format!("; {list} are on that list,")), "{d}");
    }

    /// **The local servers Setup lists are named too** (Ponto step 10c4):
    /// one added or dropped fails this until the words follow it.
    #[test]
    fn the_description_names_the_local_servers_setup_lists() {
        let names: Vec<&str> = vilago_core::ponto::catalog::LOCAL
            .iter()
            .map(|l| l.name)
            .collect();
        let list = match &names[..] {
            [init @ .., last] if !init.is_empty() => format!("{} and {last}", init.join(", ")),
            other => panic!("{} local servers", other.len()),
        };
        let d = Registry::standard()
            .tools()
            .iter()
            .find(|t| t.name == "draft_connection")
            .unwrap()
            .description;
        let flat = d.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains(&format!(
                "the MCP servers {list}, which run on this machine"
            )),
            "{d}"
        );
    }

    /// **What the harness refuses keeps nothing, and the agent is told
    /// why**: a catalog variable (j9's Q6), a field a draft hasn't (Q2).
    #[test]
    fn a_draft_the_harness_refuses_keeps_nothing_and_says_why() {
        let c = yukis();
        let mut claims = acme();
        claims["env"] = json!(["GH_TOKEN"]);
        let out = draft(&c, &claims);
        let t = out.text();
        assert!(t.contains("Nothing was drafted"), "{t}");
        assert!(t.contains("GH_TOKEN is GitHub's"), "{t}");
        let mut reads = acme();
        reads["reads"] = json!(["POST /v1/search"]);
        // Refused before the handler (#1283): the registry names the
        // parameters a draft has.
        let out = draft(&c, &reads);
        let t = out.text();
        assert!(t.contains("draft_connection has no `reads`"), "{t}");
        assert!(drafts(&c).is_empty());
        assert!(c.questions.keys.unsent().unwrap().is_empty());
    }

    /// **Only at its person's word, in their one-to-one** (step 6b): not
    /// from a group, a turn the harness started, nor anybody else's ask.
    #[test]
    fn only_at_its_persons_word_in_their_one_to_one() {
        let cases: Vec<(&str, ToolCtx)> = vec![
            ("a group", {
                let mut c = yukis();
                c.conv = ConvId("room1".into());
                c
            }),
            ("a hello the harness started", {
                let mut c = yukis();
                c.turn = vilago_core::TurnId::generated("hello");
                c
            }),
            ("somebody else asking", {
                let mut c = yukis();
                c.requester = Requester::Other {
                    address: "sam@x".into(),
                    party: Some(vilago_core::Party::Human {
                        human: vilago_core::HumanId("sam".into()),
                    }),
                };
                c
            }),
            ("a job", {
                let mut c = yukis();
                c.requester = Requester::System;
                c
            }),
        ];
        for (what, c) in cases {
            let out = draft(&c, &acme());
            assert!(
                matches!(out, Outcome::Refused { .. })
                    || out.text().contains("Nothing was drafted"),
                "{what}: {out:?}"
            );
            assert!(drafts(&c).is_empty(), "{what}");
            assert!(c.questions.keys.unsent().unwrap().is_empty(), "{what}");
        }
    }
}
