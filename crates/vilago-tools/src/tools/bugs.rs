//! **`report_bug`** (#2078; `docs/designs/2026-11-29-report-a-bug.md`):
//! a bug in vilago itself, searched for, filed or added to on its issue repo
//! after its person reads the whole text on a card. Only in the person's own
//! one-to-one with their own agent, on their own turn: never an envoy's,
//! never in a group, never in a turn somebody else asked for.
//!
//! The tool checks who and what was asked. The harness does the rest
//! ([`crate::ReportBugRun`]): the repo from its setting, the footer, the
//! filter, the limit, the card, and the post through the person's GitHub
//! connection on their yes, or a link for them to file it themselves.

use crate::{refused, Authority, BugAsk, Tool, ToolCtx};
use anyhow::Result;
use serde_json::{json, Value};

/// The longest search, in characters.
const SEARCH_MAX: usize = 200;

pub(crate) fn report_bug_tool() -> Tool {
    Tool {
        name: "report_bug",
        description: "Report a bug in vilago itself on its issue repo, after your person reads \
             the whole text on a card: only in your one-to-one with them, and never with \
             anything private in it. Usually they ask (\"report this\", \"that's a bug\", \
             \"Report a problem: ...\"); when you notice vilago doing something wrong \
             yourself, offer in a line. First `search`: the open issues that match, so you \
             add to one about the same thing (`issue` and `body`) rather than file another \
             (`title` and `body`). The title says the symptom. The body says what happened, \
             the steps that led to it and what was expected, in plain words: no chat or mail \
             content, no names, addresses, phone numbers, hosts, IPs, paths or keys -- \
             describe them instead (\"a mail from a contact\"). The harness adds vilago's \
             version, your runtime and model and the time, checks it for what's private, and \
             asks your person on a card with all of it; it's filed through their GitHub \
             connection on their yes. Without one, you're given a link for them to file it \
             from their browser. The report-a-bug skill says more.",
        authority: Authority::OwnerOnly,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "search": {"type": "string", "maxLength": SEARCH_MAX, "description": "Words to look for among the repo's open issues. Alone: nothing is filed."},
                "title": {"type": "string", "maxLength": vilago_core::bug_reports::TITLE_MAX, "description": "A new issue's title, one line: the symptom."},
                "issue": {"type": "integer", "minimum": 1, "description": "An open issue's number, to add `body` to it as a comment instead."},
                "body": {"type": "string", "maxLength": vilago_core::bug_reports::BODY_MAX, "description": "What happened, the steps that led to it, and what was expected."},
                "reason": crate::reason_schema()
            }
        }),
        handler: handle,
    }
}

/// **An argument's text, trimmed**, with a pasted `\r\n` read as a line's
/// end (j2's nit on #2092), as a card shows it.
fn text(args: &Value, k: &str) -> String {
    args.get(k)
        .and_then(Value::as_str)
        .map(|s| s.replace("\r\n", "\n"))
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn handle(ctx: &ToolCtx, args: &Value) -> Result<String> {
    let person = ctx.person_name(&ctx.instance.human);
    // **Only here** (the plan's section 2): their own one-to-one with this
    // agent, which `OwnerOnly` alone doesn't say, and never an envoy's.
    if ctx.envoy() {
        return Err(refused(
            "An envoy doesn't report bugs: its turns answer people who aren't its person's. \
             Nothing was filed.",
        ));
    }
    if !ctx.humans.is_own_one_to_one(&ctx.conv, &ctx.instance) {
        return Err(refused(format!(
            "A bug report is made in my one-to-one with {person}, where they read all of it \
             first: ask me there. Nothing was filed."
        )));
    }
    let search = text(args, "search");
    let (title, body) = (text(args, "title"), text(args, "body"));
    let issue = args.get("issue").and_then(Value::as_u64);
    let ask =
        if !search.is_empty() {
            if !title.is_empty() || !body.is_empty() || issue.is_some() {
                return Err(refused(
                    "`search` goes alone: look first, then file or add with `title` or `issue`, \
                 and `body`. Nothing was filed.",
                ));
            }
            if search.chars().count() > SEARCH_MAX {
                return Err(refused(format!(
                    "A search is at most {SEARCH_MAX} characters."
                )));
            }
            BugAsk::Search { words: search }
        } else {
            if body.is_empty() {
                return Err(refused(
                "Give `body`: what happened, the steps and what was expected. Nothing was filed.",
            ));
            }
            let reason = crate::reason_of(args)?;
            match (issue, title.is_empty()) {
                (Some(_), false) => return Err(refused(
                    "Give `title` for a new issue, or `issue` to add to one, not both. Nothing \
                     was filed.",
                )),
                (Some(n), true) => BugAsk::Add {
                    issue: n,
                    body,
                    reason,
                },
                (None, false) => BugAsk::File {
                    title,
                    body,
                    reason,
                },
                (None, true) => {
                    return Err(refused(
                        "Give `title` for a new issue, or `issue` to add to an open one. Nothing \
                     was filed.",
                    ))
                }
            }
        };
    let Some(run) = ctx.report_bug.clone() else {
        return Ok("Bugs can't be reported from here: there is no harness to ask.".to_string());
    };
    run(ctx, &ask)
}
