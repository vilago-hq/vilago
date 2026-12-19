//! Scheduled jobs (`schedule_job`, `list_schedules`, `delete_schedule`).
//!
//! Each tool is one function, and [`crate::Registry::standard`] lists them in
//! the order the tools are served (#684).

use serde_json::{json, Value};

use crate::{Authority, Tool, ToolCtx};

/// **Where this turn's jobs live** (#1372): this chat, except on a work
/// turn whose agent isn't seated in its row's chat ([`ToolCtx::seated`]).
/// That one's go to the agent's own one-to-one with its person, its seat. A
/// row can come from another agent's one-to-one with the person: j9 raised
/// j2's review rows in Yuki's chat with j9 (2026-10-31), so the merge jobs j2
/// set while working them were bound there, and the first fired as a j9
/// turn, which j2 never saw. A row from a group the agent is in keeps its
/// jobs there: "post the open PRs here every morning" is for the group
/// (deploy's review of #1476, B1). Either way a work turn's job records its
/// agent, and fires on it alone (`Schedule::agent`). An envoy's are its
/// group's, as before. `None` on a work turn whose seat can't be named.
fn jobs_chat(ctx: &ToolCtx) -> Option<vilago_core::ConvId> {
    if in_the_seat(ctx) {
        ctx.humans.seat_of(&ctx.instance)
    } else {
        Some(ctx.conv.clone())
    }
}

/// A work turn whose jobs are its agent's own ([`Schedule::agent`]).
///
/// [`Schedule::agent`]: vilago_core::Schedule::agent
fn on_a_work_turn(ctx: &ToolCtx) -> bool {
    ctx.task.is_some() && !ctx.envoy()
}

/// A work turn whose jobs go to its agent's own chat ([`jobs_chat`]).
fn in_the_seat(ctx: &ToolCtx) -> bool {
    on_a_work_turn(ctx) && !ctx.seated
}

/// [`jobs_chat`] as the tools say it.
fn jobs_chat_said(ctx: &ToolCtx) -> String {
    if in_the_seat(ctx) {
        format!(
            "your own chat with {}",
            ctx.person_name(&ctx.instance.human)
        )
    } else {
        "this chat".into()
    }
}

/// **Whether the job `s` is this turn's to list and delete** (#1372): one in
/// `chat`, by the name that chat goes by now, so a seat named before its
/// person's address moved is still the seat (deploy's review of #1476, N1).
/// **And on a work turn its person asked for, its own agent's from any
/// chat**: a later work turn finds what an earlier one set, wherever either
/// row came from. Never on one somebody else asked for ([`its_person_asked`]).
fn in_reach(ctx: &ToolCtx, chat: Option<&vilago_core::ConvId>, s: &vilago_core::Schedule) -> bool {
    let now = |c: &vilago_core::ConvId| ctx.humans.current_name(c);
    chat.is_some_and(|c| now(c) == now(&s.conv))
        || (on_a_work_turn(ctx) && its_person_asked(ctx) && s.agent.as_ref() == Some(&ctx.instance))
}

/// **Whether this turn may be shown its person's jobs from beyond this
/// chat** (deploy's review of #1476, B2): only when its person asked for it,
/// with no visitor here, as `recall` draws the same line (#299; Yuki,
/// 2026-10-23). A work turn can be somebody else's: a row Sam asked j2 for
/// is worked as `Requester::Other`, and what it says, Sam reads. Shown
/// Yuki's jobs from Yuki's chat with j2, prompts and all, it would pass them
/// on. `list_schedules` is anybody's to call; `schedule_job` and
/// `delete_schedule` are its person's in person already.
fn its_person_asked(ctx: &ToolCtx) -> bool {
    matches!(ctx.requester, crate::Requester::Owner) && !ctx.visitor_here()
}

/// **What `schedule_job` says**, before its quiet jobs: a macro, so
/// [`schedule_job_tool`] can join it to the quiet words as one
/// `&'static str`.
macro_rules! schedule_job_words {
    () => {
        "Ask the harness to run a prompt in THIS chat on a cron schedule. \
             The prompt becomes a real turn here when it comes due: the same \
             agents, the same board, and the room sees the reply. Use it when \
             the person asks for something recurring or at a set time -- a \
             standup, a check every Monday, a reminder. The expression has five \
             fields, minutes first: `0 9 * * 1-5` is 09:00 Monday to Friday. \
             Set recurring=false for a one-shot; it fires at the expression's \
             next match. The schedule belongs to this chat and fires here. \
             Times are on the person's own clock: if they have not told you \
             their time zone, a schedule at a time of day is refused until you \
             ask them and call set_time_zone. To have it ring them, say so in \
             the prompt (\"check the price, and call me if it drops\"): a turn \
             a job fires may call_person them, in daytime and up to 3 calls a \
             day. On a work turn, the job fires as you: here if you are in \
             this chat, or else in your own chat with your person."
    };
}

/// **What `schedule_job`'s description says of quiet jobs** (#1933).
macro_rules! quiet_words {
    () => {
        concat!(
            " With `quiet`, its runs post nothing unless they find news, which `news` says \
             in the person's words: set it whenever the person wants to hear only when \
             something happens, and never promise that without it. Without `quiet`, the \
             room sees every run's reply. A quiet job can be woken by mail instead of a \
             clock: give `on_mail` and no `cron`, and a new mail in your person's own mail \
             from that address wakes its run within about ",
            // How often the mail is synced (#2022): the one number.
            vilago_core::mail_sync_minutes!(),
            " minutes, and at most every 10 \
             minutes, with what came meanwhile. Use it for \"tell me \
             when Ana emails\", \"as soon as\" or \"the moment\", only in your one-to-one \
             with your person. Or any mail that may ask them something, `on_mail` \
             with `any: true` and no `from`: it wakes within about ",
            vilago_core::mail_sync_minutes!(),
            " minutes, from 8am to \
             8pm their time unless `hours` says another window, and the harness drops \
             newsletters, receipts, notifications, no-reply senders and their own mail \
             before you run. A time or a summary (\"tonight, tell me if Ana wrote\") \
             stays a job on a clock, whose run searches the mail."
        )
    };
}

/// **Whether `schedule_job` offers quiet jobs** (#1933): since step 3, when
/// a quiet job can say its check broke. Its failing is said once, then once
/// a day while it lasts, and once when it works again; `trouble` and `done`
/// are `job_speaks`'s. Step 2 held it off, since a quiet job whose source was
/// down would have said nothing for days (j2 on #1967). Off, its schema and
/// description don't name `quiet` or `news`, and a call that passes them is
/// refused with nothing made.
pub(crate) const QUIET_OFFERED: bool = true;

/// **What makes a quiet job, or why it can't be** (#1933): `news`, at most
/// [`vilago_core::JOB_NEWS_MAX`] characters, and for a recurring one runs at
/// least [`vilago_core::QUIET_FLOOR_SECS`] apart, `gap` being its shortest
/// in the next week. The refusal says what to change.
///
/// **Only the next week is looked at** (j2 on #1957): `0,5 9 1 * *`, two
/// runs 5 minutes apart on the 1st, passes when the 1st is further off.
/// That's left: the floor is about cost, and a job that rarely runs twice
/// close together costs little.
pub(crate) fn quiet_news(
    expr: &str,
    news: Option<&str>,
    recurring: bool,
    gap: Option<u64>,
) -> Result<String, String> {
    let news = news.map(str::trim).unwrap_or("");
    if news.is_empty() {
        return Err(
            "nothing was scheduled: a quiet job needs `news`, what counts as news, \
             in the person's words: \"the departure time, the gate or the status changes\""
                .into(),
        );
    }
    let n = news.chars().count();
    if n > vilago_core::JOB_NEWS_MAX {
        return Err(format!(
            "nothing was scheduled: `news` is at most {} characters, not {n}: say what \
             counts as news in a sentence",
            vilago_core::JOB_NEWS_MAX
        ));
    }
    if let Some(g) = gap.filter(|g| recurring && *g < vilago_core::QUIET_FLOOR_SECS) {
        return Err(format!(
            "nothing was scheduled: a quiet job runs at most every {} minutes, and \
             {expr:?} runs {} minute(s) apart. Every run is a model turn: pick an \
             expression at least {} minutes apart",
            vilago_core::QUIET_FLOOR_SECS / 60,
            g / 60,
            vilago_core::QUIET_FLOOR_SECS / 60
        ));
    }
    Ok(news.to_string())
}

pub(crate) fn schedule_job_tool() -> Tool {
    let mut t = schedule_job_base();
    if QUIET_OFFERED {
        offer_quiet(&mut t);
    }
    t
}

/// **`schedule_job` with quiet jobs offered** (#1933): its description's
/// words and its schema's `quiet` and `news`. What [`QUIET_OFFERED`] turns
/// on.
pub(crate) fn offer_quiet(t: &mut Tool) {
    t.description = concat!(schedule_job_words!(), quiet_words!());
    t.handler = |ctx, args| schedule_job_with(ctx, args, true);
    if let Some(p) = t.schema["properties"].as_object_mut() {
        p.insert(
            "quiet".into(),
            json!({
                "type": "boolean",
                "description": "True for a quiet job: its runs post nothing unless they \
                                find news. Needs `news`."
            }),
        );
        p.insert(
            "news".into(),
            json!({
                "type": "string",
                "description": "For a quiet job: what counts as news, in the person's \
                                words."
            }),
        );
        // **Woken by mail** (#1933, step 4; Yuki's pick 5).
        p.insert(
            "on_mail".into(),
            json!({
                "type": "object",
                "description": concat!(
                    "For a quiet job woken by mail, not a clock: leave `cron` out. A new \
                     mail in your person's own mail from one of `from` wakes its run within \
                     about ",
                    vilago_core::mail_sync_minutes!(),
                    " minutes, at most every 10 minutes; with `subject`, only one whose \
                     subject has all its words."
                ),
                "properties": {
                    "from": {"type": "array", "items": {"type": "string"},
                             "description": "The addresses it's woken by, at most 5. \
                                             Leave it out with `any`."},
                    "subject": {"type": "string",
                                "description": "Optional words its subject must have."},
                    "any": {"type": "boolean",
                            "description": "True to wake for any mail that may ask them \
                                            something, not a named sender's: no `from`. \
                                            Newsletters, receipts, notifications and \
                                            their own mail never wake it."},
                    "hours": {"type": "string",
                              "description": "With `any`: when it may wake, in their \
                                              time zone, such as \"08:00-20:00\" (the \
                                              default). Mail from outside them wakes one \
                                              run when they open."}
                },
                "required": []
            }),
        );
    }
    // **No clock needed for one woken by mail** (#1933, step 4).
    t.schema["required"] = json!(["prompt"]);
}

fn schedule_job_base() -> Tool {
    Tool {
        name: "schedule_job",
        description: schedule_job_words!(),
        // ADR 0001 section 7, and n-way's ruling: only a person may
        // schedule. The requester is resolved by the harness from
        // the message sender, so an agent can call this only in a
        // turn the owner triggered -- and the turn a job fires is
        // `Requester::System`, so it cannot schedule more. **Or an
        // envoy answering a visitor's own message, for that visitor**
        // (#971 PR 4b): `Registry::call` lets this and
        // `delete_schedule` through for it, and a fired job's turn is
        // never a message's.
        authority: Authority::OwnerInPerson,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "cron": {
                    "type": "string",
                    "description": "Five fields, minutes first: minute hour \
                                    day-of-month month day-of-week. For example \
                                    `0 9 * * 1-5` is every weekday at 09:00."
                },
                "prompt": {
                    "type": "string",
                    "description": "What the room is asked when the job fires, in \
                                    the person's words where possible."
                },
                "recurring": {
                    "type": "boolean",
                    "description": "Default true. False fires once, at the first \
                                    time the expression matches."
                },
                "expires_at": {
                    "type": "string",
                    "description": "Optional RFC3339 instant after which a \
                                    recurring schedule stops, e.g. \
                                    2026-09-30T09:00:00-07:00."
                },
            },
            "required": ["cron", "prompt"]
        }),
        handler: |ctx, args| schedule_job_with(ctx, args, QUIET_OFFERED),
    }
}

/// **`schedule_job`'s handler**, offering quiet jobs or not (#1933): the
/// standard tool passes [`QUIET_OFFERED`]; [`offer_quiet`]'s passes true.
fn schedule_job_with(ctx: &ToolCtx, args: &Value, offered: bool) -> anyhow::Result<String> {
    // **Woken by mail, not a clock** (#1933, step 4): its own path.
    if let Some(m) = args.get("on_mail").filter(|v| !v.is_null()) {
        if !offered {
            return Err(crate::refused(
                "nothing was scheduled: quiet jobs aren't here yet, so a job can't be \
                 woken by mail.",
            ));
        }
        return schedule_on_mail(ctx, args, m);
    }
    let expr = args
        .get("cron")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if expr.is_empty() {
        return Err(crate::refused(
            "a cron expression is required, unless `on_mail` wakes a quiet job",
        ));
    }
    let prompt = args
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if prompt.is_empty() {
        return Err(crate::refused(
            "a prompt is required: it is what the room is asked when \
                 the job fires",
        ));
    }
    let recurring = args
        .get("recurring")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    // **A quiet job** (#1933): its runs post nothing unless they find news.
    let quiet = args.get("quiet").and_then(Value::as_bool).unwrap_or(false);
    let news_given = args.get("news").and_then(Value::as_str);
    // **Not offered yet** (#1933): a call that asks for one makes nothing,
    // so no agent can promise quiet before the harness can keep it.
    if (quiet || news_given.is_some()) && !offered {
        return Err(crate::refused(
            "nothing was scheduled: quiet jobs aren't here yet. A job's every run \
                 posts its reply, so don't promise one that stays quiet.",
        ));
    }
    // **`news` alone isn't quiet** (j2 on #1957): made, it would be an
    // ordinary job whose every run posts, with the promise dropped.
    if news_given.is_some() && !quiet {
        return Err(crate::refused(
            "`news` needs `quiet: true`: nothing was scheduled. Pass both for a job \
                 that tells them only when there's news, or neither for one whose \
                 every run posts.",
        ));
    }
    let Some(chat) = jobs_chat(ctx) else {
        return Err(crate::refused(format!(
            "nothing was scheduled: a job set on a work turn is yours, \
                 in your own chat with {}, and that chat can't be named \
                 here.",
            ctx.person_name(&ctx.instance.human)
        )));
    };
    let parsed = vilago_core::parse_cron(expr)?;
    let now = vilago_core::now();
    // **The owner's clock, not the container's** (#825). The schedule's
    // owner is `ctx.instance.human` -- the store records it as
    // `created_by` below -- and the scheduler reads it against the same
    // person's zone, so what is said here is when it fires.
    let wall = vilago_core::Zones::open(&ctx.home).wall_of(&ctx.instance.human);
    // **Asked BEFORE, not after** (Yuki, 2026-10-05). With no zone, "at
    // 9" can only mean the harness's clock -- UTC in the container --
    // so creating it and telling the agent to ask afterwards stores the
    // wrong time first. Nothing is created; the agent asks, calls
    // `set_time_zone`, and schedules again. An expression that names
    // no time of day (`*/5 * * * *`) means the same on
    // every clock and goes through.
    if wall == vilago_core::Wall::Machine
        && vilago_core::pins_a_wall_time(expr)
        && ctx.for_a_visitor_in_person()
    {
        // **A visitor can't give it** (the review of 4b-3, M2): their
        // job is on the envoy's person's clock, which only that
        // person sets.
        return Err(crate::refused(format!(
            "nothing was scheduled: a visitor's job runs on {}'s clock, and \
                 {} hasn't said what time zone they are in, so {expr:?} can't \
                 be set up yet. Tell the visitor so; an expression with no \
                 time of day (every 30 minutes, say) can be set up now.",
            ctx.person_name(&ctx.instance.human),
            ctx.person_name(&ctx.instance.human)
        )));
    }
    if wall == vilago_core::Wall::Machine && vilago_core::pins_a_wall_time(expr) {
        return Err(crate::refused(format!(
            "nothing was scheduled: {} has not said what time zone they \
                 are in, and {expr:?} runs at a time of day, which means a \
                 different moment in every zone. Ask them -- \"what time \
                 zone are you in?\" -- or use one they already gave (\"8am \
                 here in Berlin\") and confirm it; call set_time_zone; then \
                 call schedule_job again.",
            ctx.instance.human.0
        )));
    }
    let expires_at = match args
        .get("expires_at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => Some(vilago_core::parse_time(s)?),
        None => None,
    };
    let fire_at = if recurring {
        None
    } else {
        match wall.one_shot_time(&parsed, now) {
            Some(t) => Some(t),
            None => {
                return Err(crate::refused(format!(
                    "{expr:?} has no future match, so there is no time for \
                     a one-shot to fire. Write an expression that matches a \
                     time that has not passed."
                )))
            }
        }
    };
    let news = if quiet {
        Some(
            quiet_news(expr, news_given, recurring, wall.shortest_gap(&parsed, now))
                .map_err(crate::refused)?,
        )
    } else {
        None
    };
    // **A ring note's job fires as the note ran** (#1023): reduced.
    // **And an envoy's as nobody's** (#971 M5): see `Schedule::envoy`.
    // **And a visitor's as theirs** (#971 PR 4b): see
    // `Schedule::visitor`. On the envoy's person's clock.
    // **And one set on a work turn as its agent, in its own chat**
    // (#1372): see `Schedule::agent`.
    let s = match (ctx.for_a_visitor_in_person(), &ctx.asked_by) {
        // **Quiet** (#1933): made as the arm below it would be, and
        // marked in the same act. **A visitor's isn't reduced**, as
        // `create_for_a_visitor` stores it: their job is set in person,
        // which a ring note never is.
        (visiting, asked_by) if news.is_some() => {
            let visitor = asked_by.clone().filter(|_| visiting);
            ctx.schedules.create_quiet(
                chat,
                expr.to_string(),
                prompt.to_string(),
                recurring,
                ctx.instance.human.clone(),
                expires_at,
                fire_at,
                visitor.is_none() && ctx.reduced(),
                (ctx.envoy() || visitor.is_some()).then(|| ctx.instance.clone()),
                visitor,
                on_a_work_turn(ctx).then(|| ctx.instance.clone()),
                news.as_deref().unwrap_or_default(),
                now,
            )?
        }
        _ if on_a_work_turn(ctx) => ctx.schedules.create_for_its_agent(
            chat,
            expr.to_string(),
            prompt.to_string(),
            recurring,
            ctx.instance.human.clone(),
            expires_at,
            fire_at,
            ctx.reduced(),
            ctx.instance.clone(),
            now,
        )?,
        (true, Some(v)) => ctx.schedules.create_for_a_visitor(
            chat,
            expr.to_string(),
            prompt.to_string(),
            recurring,
            ctx.instance.human.clone(),
            expires_at,
            fire_at,
            ctx.instance.clone(),
            v.clone(),
            now,
        )?,
        _ => ctx.schedules.create_as(
            chat,
            expr.to_string(),
            prompt.to_string(),
            recurring,
            ctx.instance.human.clone(),
            expires_at,
            fire_at,
            // **No switch for calling** (#1045; Yuki, 2026-10-13):
            // what the job does says whether to ring, and
            // `call_person` lets any of its person's own jobs. Kept
            // false in the store, which an older build reads.
            false,
            ctx.reduced(),
            ctx.envoy().then(|| ctx.instance.clone()),
            now,
        )?,
    };
    let next = if recurring {
        wall.next_match(&parsed, now)
    } else {
        fire_at
    };
    let mut out = match next {
        Some(t) => format!("scheduled {}: next {}", s.id.0, wall.rfc3339(t)),
        None => format!("scheduled {}", s.id.0),
    };
    // **Where, when it isn't here** (#1372).
    if s.agent.is_some() && s.conv != ctx.conv {
        out.push_str(&format!(
            " -- in {}, where it runs as you",
            jobs_chat_said(ctx)
        ));
    }
    // **Whose clock** (the review of 4b-3, M2): a visitor's "9am" is
    // the envoy's person's.
    if s.visitor.is_some() {
        out.push_str(&format!(
            " -- on {}'s clock",
            ctx.person_name(&ctx.instance.human)
        ));
    }
    // **The promise, as the schedule keeps it** (#1933), on its own line
    // under the time. One full stop, whoever ended the sentence.
    if let Some(n) = &s.news {
        let stop = if n.ends_with(['.', '!', '?']) {
            ""
        } else {
            "."
        };
        out.push_str(&format!(
            "\nQuiet: its runs post nothing unless there's news: {n}{stop}"
        ));
        if let Some(e) = s.expires_at {
            out.push_str(&format!(" It ends {}.", wall.rfc3339(e)));
        }
    }
    let fires = wall.fires_in_the_next_week(&parsed, now);
    if fires > 30 {
        out.push_str(&format!(
            "\nwarning: that fires {fires} times in the next week. A \
                 fired job does not count as a person speaking, so a \
                 frequent one is a standing reason the room's agents keep \
                 running."
        ));
    }
    Ok(out)
}

/// **A quiet job woken by mail** (#1933, step 4; the design's question
/// 9): a new mail from one of `on_mail`'s addresses, in its person's own
/// mail, wakes its run, within about the harness's mail sync's interval
/// (`vilago_core::MAIL_SYNC_EVERY_SECS`, #2022). **Only in its person's own
/// one-to-one, on their own turn**: mail
/// is private, and the run reads it. No envoy's or ring note's either, and
/// only where their mail is set up. It has no clock, so no `cron`.
fn schedule_on_mail(ctx: &ToolCtx, args: &Value, on_mail: &Value) -> anyhow::Result<String> {
    let person = ctx.person_name(&ctx.instance.human);
    let prompt = args
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if prompt.is_empty() {
        return Err(crate::refused(
            "a prompt is required: it is what the run is asked when a mail wakes it",
        ));
    }
    if args.get("quiet").and_then(Value::as_bool) != Some(true) {
        return Err(crate::refused(
            "nothing was scheduled: a job woken by mail is a quiet one. Pass `quiet: true` \
             and `news` with `on_mail`.",
        ));
    }
    let news = quiet_news("", args.get("news").and_then(Value::as_str), false, None)
        .map_err(crate::refused)?;
    if args
        .get("cron")
        .and_then(Value::as_str)
        .is_some_and(|c| !c.trim().is_empty())
    {
        return Err(crate::refused(
            "nothing was scheduled: a job woken by mail has no clock. Leave `cron` out, or \
             leave `on_mail` out for a job on a clock whose run searches the mail.",
        ));
    }
    let own = ctx.humans.is_own_one_to_one(&ctx.conv, &ctx.instance)
        && matches!(ctx.requester, crate::Requester::Owner)
        && !ctx.envoy()
        && !ctx.visitor_here();
    if !own {
        return Err(crate::refused(format!(
            "nothing was scheduled: a job woken by mail reads {person}'s mail, so it's set \
             only in your one-to-one with {person}, when {person} asks there. Offer it \
             there."
        )));
    }
    if ctx.reduced() {
        return Err(crate::refused(format!(
            "nothing was scheduled: a job woken by mail isn't set from a ring note. Ask \
             {person} to say it in a typed message here."
        )));
    }
    if !ctx.mail_linked {
        return Err(crate::refused(format!(
            "nothing was scheduled: {person}'s mail isn't set up, so nothing could wake the \
             job. A job on a clock can run meanwhile, or {person} can link their mail in \
             Setup."
        )));
    }
    let any = on_mail.get("any").and_then(Value::as_bool) == Some(true);
    let from: Vec<String> = match on_mail.get("from") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(|f| f.trim().to_lowercase())
            .filter(|f| !f.is_empty())
            .collect(),
        Some(Value::String(f)) => f
            .split([',', ' '])
            .map(|f| f.trim().to_lowercase())
            .filter(|f| !f.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    let bad = from
        .iter()
        .find(|f| f.matches('@').count() != 1 || f.starts_with('@') || f.ends_with('@'));
    if any && !from.is_empty() {
        return Err(crate::refused(
            "nothing was scheduled: `on_mail` with `any` names no `from`: it is for any \
             mail that may ask them something. Leave `any` out for named senders.",
        ));
    }
    let hours = match (any, on_mail.get("hours").and_then(Value::as_str)) {
        (true, Some(h)) => Some(vilago_core::Hours::parse(h).ok_or_else(|| {
            crate::refused(
                "nothing was scheduled: `on_mail`'s `hours` is a window in their time \
                 zone, such as \"08:00-20:00\", the start before the end",
            )
        })?),
        (true, None) => Some(vilago_core::Hours::MAIL),
        (false, Some(_)) => {
            return Err(crate::refused(
                "nothing was scheduled: `hours` is for a job woken by `any` mail",
            ))
        }
        (false, None) => None,
    };
    if !any && (from.is_empty() || from.len() > vilago_core::MAIL_FROM_MAX || bad.is_some()) {
        return Err(crate::refused(format!(
            "nothing was scheduled: `on_mail`'s `from` is one to {} mail addresses, such as \
             [\"ana@example.org\"]{}",
            vilago_core::MAIL_FROM_MAX,
            bad.map(|b| format!(", and {b:?} isn't one"))
                .unwrap_or_default()
        )));
    }
    let subject: Vec<String> = on_mail
        .get("subject")
        .and_then(Value::as_str)
        .map(|w| w.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default();
    if subject.len() > 10 {
        return Err(crate::refused(
            "nothing was scheduled: `on_mail`'s `subject` is a few words its subject must \
             have, at most 10",
        ));
    }
    let Some(chat) = jobs_chat(ctx) else {
        return Err(crate::refused(format!(
            "nothing was scheduled: a job set on a work turn is yours, in your own chat \
             with {person}, and that chat can't be named here."
        )));
    };
    let expires_at = match args
        .get("expires_at")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(s) => Some(vilago_core::parse_time(s)?),
        None => None,
    };
    let wake = vilago_core::MailWake {
        from,
        subject,
        any,
        hours,
    };
    let s = ctx.schedules.create_on_mail(
        chat,
        prompt.to_string(),
        ctx.instance.human.clone(),
        expires_at,
        on_a_work_turn(ctx).then(|| ctx.instance.clone()),
        &news,
        wake.clone(),
        vilago_core::now(),
    )?;
    let wall = vilago_core::Zones::open(&ctx.home).wall_of(&ctx.instance.human);
    let stop = if news.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    };
    let mut out = format!(
        "scheduled {}: woken {}, within about {} minutes of it arriving, and at most every {} \
         minutes\nQuiet: its runs \
         post nothing unless there's news: {news}{stop}",
        s.id.0,
        wake.said().trim_end_matches(" arrives"),
        vilago_core::MAIL_SYNC_EVERY_SECS / 60,
        vilago_core::QUIET_FLOOR_SECS / 60
    );
    if let Some(e) = s.expires_at {
        out.push_str(&format!(" It ends {}.", wall.rfc3339(e)));
    }
    Ok(out)
}

pub(crate) fn list_schedules_tool() -> Tool {
    Tool {
        name: "list_schedules",
        description: "List the scheduled jobs bound to THIS chat, with the id to delete \
             one by and when each next fires. A schedule created in another \
             room is not shown here: ask there. On a work turn, it lists \
             every job your work turns set, too, and if you aren't in this \
             chat, your own chat with your person's in place of its.",
        authority: Authority::Anyone,
        read_only: true,
        destructive: false,
        schema: json!({"type": "object", "properties": {}}),
        handler: |ctx, _args| {
            let now = vilago_core::now();
            // **The agent's own chat is its person's** (deploy's review of
            // #1476, B2): a work turn somebody else asked for lists its
            // row's chat, as every turn did before #1372.
            let seat_shown = in_the_seat(ctx) && its_person_asked(ctx);
            let chat = if in_the_seat(ctx) && !seat_shown {
                Some(ctx.conv.clone())
            } else {
                jobs_chat(ctx)
            };
            let mine: Vec<_> = ctx
                .schedules
                .live(now)?
                .into_iter()
                .filter(|s| in_reach(ctx, chat.as_ref(), s))
                .collect();
            if mine.is_empty() {
                let said = if seat_shown {
                    jobs_chat_said(ctx)
                } else {
                    "this chat".into()
                };
                return Ok(format!("nothing is scheduled in {said}"));
            }
            let zones = vilago_core::Zones::open(&ctx.home);
            // **What a quiet job's runs kept** (#1933): on its person's own
            // turn, in their one-to-one or a personal group, with no visitor.
            let private = its_person_asked(ctx)
                && (ctx.humans.is_own_one_to_one(&ctx.conv, &ctx.instance)
                    || ctx.humans.is_personal_here(&ctx.conv, &ctx.instance));
            let mut lines = Vec::new();
            for s in mine {
                // Each on its OWNER's clock, which is the one it fires on.
                let wall = zones.wall_of(&s.created_by);
                // **"next never" is not an answer.** A row whose
                // expression this build cannot read would otherwise
                // read as present and idle, with the reason only in
                // the harness's stderr.
                let next = match wall.next_run(&s, now) {
                    // **Woken by mail** (#1933, step 4): no clock to say.
                    _ if s.on_mail.is_some() => "on a matching mail".into(),
                    Ok(Some(t)) => wall.rfc3339(t),
                    Ok(None) => "never".into(),
                    Err(e) => format!("UNREADABLE: {e}"),
                };
                // A timing its person set on the Board (#1045) in its words,
                // not the cron it replaced.
                let when = match (&s.timing, &s.on_mail) {
                    (Some(t), _) => format!("{:?}", t.said()),
                    (None, Some(m)) => format!("{:?}", m.said()),
                    (None, None) => s.cron.clone(),
                };
                // **Where, for one of its own from another chat** (#1372).
                let mut line = format!(
                    "{}  {}  {}  next {}  {:?}",
                    s.id.0,
                    match (s.on_mail.is_some(), s.recurring) {
                        (true, _) => "woken by mail",
                        (false, true) => "recurring",
                        (false, false) => "one-shot",
                    },
                    when,
                    next,
                    s.prompt,
                );
                if let (true, Some(n)) = (s.quiet, &s.news) {
                    line.push_str(&format!("  quiet: tells them only when: {n}"));
                    if private {
                        line.push_str(&quiet_kept(&s, &wall));
                    }
                }
                let now_named = |c: &vilago_core::ConvId| ctx.humans.current_name(c);
                if chat.as_ref().map(now_named) != Some(now_named(&s.conv)) {
                    let seat = ctx.humans.seat_of(&ctx.instance);
                    line.push_str(
                        if seat.as_ref().map(now_named) == Some(now_named(&s.conv)) {
                            "  (in your own chat with your person)"
                        } else {
                            "  (in another chat)"
                        },
                    );
                }
                lines.push(line);
            }
            Ok(lines.join("\n"))
        },
    }
}

/// **What a quiet job's runs kept, as `list_schedules` says it** (#1933):
/// its last note, what it last told, and since when it's been failing, each
/// on its owner's clock. Only where its person's private things may be read.
fn quiet_kept(s: &vilago_core::Schedule, wall: &vilago_core::Wall) -> String {
    let mut out = String::new();
    if let Some(n) = &s.last_note {
        out.push_str(&format!(
            "\n    last checked {}: {}",
            wall.rfc3339(n.at),
            n.text
        ));
    }
    if let Some(t) = &s.last_told {
        out.push_str(&format!(
            "\n    last told {}: {}",
            wall.rfc3339(t.at),
            t.text
        ));
    }
    if let Some(f) = s.failing_since {
        out.push_str(&format!("\n    failing since {}", wall.rfc3339(f)));
    }
    out
}

pub(crate) fn delete_schedule_tool() -> Tool {
    Tool {
        name: "delete_schedule",
        description: "Delete one scheduled job from THIS chat, by the id list_schedules \
             shows. A schedule bound to another room is refused; ask in the \
             room it was created in. On a work turn, also any job your work \
             turns set; if you aren't in this chat, from your own chat with \
             your person in place of it.",
        authority: Authority::OwnerInPerson,
        read_only: false,
        destructive: true,
        schema: json!({
            "type": "object",
            "properties": {
                "id": {
                    "type": "string",
                    "description": "The schedule's id, as list_schedules shows it."
                }
            },
            "required": ["id"]
        }),
        handler: |ctx, args| {
            let raw = args
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if raw.is_empty() {
                return Err(crate::refused(
                    "an id is required, as list_schedules shows it",
                ));
            }
            let id = vilago_core::ScheduleId(raw.trim_start_matches('#').to_string());
            let now = vilago_core::now();
            let Some(s) = ctx.schedules.live(now)?.into_iter().find(|s| s.id == id) else {
                return Err(crate::refused(format!(
                    "no schedule {} is live in this install",
                    id.0
                )));
            };
            // **The object is checked, not only the requester.**
            // `OwnerOnly` says who may ask; it says nothing about
            // which schedule. Without this, an owner talking to
            // their agent in one room could delete another room's.
            if !in_reach(ctx, jobs_chat(ctx).as_ref(), &s) {
                return Err(crate::refused(format!(
                    "schedule {} is bound to another conversation, so it is \
                     not yours to delete from here. Ask in the room it was \
                     created in.",
                    id.0
                )));
            }
            // **And whose it is** (deploy, reviewing the Board LLD #962): a
            // group holds several people's jobs, and the room check above let
            // anybody whose agent is in it delete another person's. A job is
            // its creator's (`created_by`, always a person), so only they
            // delete it.
            if s.created_by != ctx.instance.human {
                return Err(crate::refused(format!(
                    "schedule {} was set up by somebody else, so it is not yours \
                     to delete. Ask them.",
                    id.0
                )));
            }
            // **A visitor takes down only their own** (#971 PR 4b): the
            // envoy's person set up every job here, so who asked is checked
            // too.
            if ctx.for_a_visitor_in_person() {
                let theirs = match (&ctx.asked_by, &s.visitor) {
                    (Some(asking), Some(v)) => asking.is_key(&v.key),
                    _ => false,
                };
                if !theirs {
                    return Err(crate::refused(format!(
                        "schedule {} isn't one this visitor asked for, so it is not \
                         theirs to delete.",
                        id.0
                    )));
                }
            }
            ctx.schedules.delete(&id, now)?;
            Ok(format!("deleted {}", id.0))
        },
    }
}

/// **How a quiet job's run tells its person** (#1933): one line, posted
/// in the job's chat as the agent's, at most once a run. Offered on that
/// run alone ([`crate::Registry::quiet_run`]); anywhere else it's refused.
/// It's posted when the run ends, before any card a proposal made after it
/// (`ToolCtx::quiet`). `news`; `trouble`, said only when the job isn't
/// already failing; and `done`, which ends the job (step 3).
pub(crate) fn job_speaks_tool() -> Tool {
    Tool {
        name: "job_speaks",
        description: "Tell your person what this quiet job found: one short line, posted in \
                      the job's chat as yours, at most once a run. `news`: what the job counts \
                      as news happened. `trouble`: you couldn't check, saying why; it's said \
                      once while the check keeps failing. `done`: there's nothing left to \
                      watch; the line is posted and the job ends. Without it, nothing of this \
                      run is posted.",
        authority: Authority::Anyone,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "message": {
                    "type": "string",
                    "description": "The line they read: what changed, in a sentence. At \
                                    most 500 characters."
                },
                "kind": {
                    "type": "string",
                    "enum": ["news", "trouble", "done"],
                    "description": "`news`: what this job counts as news happened. \
                                    `trouble`: you couldn't check. `done`: nothing is left \
                                    to watch, and the job ends."
                }
            },
            "required": ["message", "kind"]
        }),
        handler: job_speaks,
    }
}

fn job_speaks(ctx: &ToolCtx, args: &Value) -> anyhow::Result<String> {
    let Some(run) = &ctx.quiet else {
        return Err(crate::refused(
            "job_speaks is only for a quiet job's run, and this turn isn't one: say it in \
             your reply.",
        ));
    };
    let message = args
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if message.is_empty() {
        return Err(crate::refused(
            "`message` is the line they read: say what changed",
        ));
    }
    let n = message.chars().count();
    if n > vilago_core::JOB_TOLD_MAX {
        return Err(crate::refused(format!(
            "`message` is at most {} characters, not {n}: say what changed in a sentence",
            vilago_core::JOB_TOLD_MAX
        )));
    }
    let kind = args.get("kind").and_then(Value::as_str).unwrap_or("news");
    if !matches!(kind, "news" | "trouble" | "done") {
        return Err(crate::refused(format!(
            "`kind` is `news`, `trouble` or `done`, and {kind:?} isn't one"
        )));
    }
    if !run.say(crate::JobSaid {
        kind: kind.to_string(),
        message: message.to_string(),
    }) {
        return Err(crate::refused(
            "you've told them once this run, and a run says one thing: put anything else \
             in your reply, which is kept for the job's next run",
        ));
    }
    Ok(match kind {
        "done" => "told: it's posted in this chat as yours when this run ends, and the job \
                   ends then"
            .to_string(),
        "trouble" => "told: it's posted when this run ends, unless they've already been told \
                      this check is failing"
            .to_string(),
        _ => "told: it's posted in this chat as yours when this run ends".to_string(),
    })
}

pub(crate) fn set_time_zone_tool() -> Tool {
    Tool {
        name: "set_time_zone",
        description: "Record the time zone the person you belong to is in, so their \
             schedules fire on their own clock. Use the IANA name for where they \
             are -- America/Los_Angeles, Europe/Berlin -- never an abbreviation \
             like PST. Call it when they tell you, or when they mention where \
             they are (\"8am here in Berlin\") and confirm it when you ask. \
             Their recurring schedules follow it from the next fire.",
        // **Only the person whose zone it is.** The zone is stored for
        // `ctx.instance.human`, the agent's owner, and `OwnerOnly` makes the
        // requester that same person -- so nobody else in a room can move
        // somebody's standup by telling their agent a zone.
        authority: Authority::OwnerInPerson,
        read_only: false,
        destructive: true,
        schema: json!({
            "type": "object",
            "properties": {
                "time_zone": {
                    "type": "string",
                    "description": "An IANA time zone name, like America/Los_Angeles."
                }
            },
            "required": ["time_zone"]
        }),
        handler: |ctx, args| {
            let name = args.get("time_zone").and_then(Value::as_str).unwrap_or("");
            let now = vilago_core::now();
            let tz = vilago_core::Zones::open(&ctx.home).set(&ctx.instance.human, name, now)?;
            let wall = vilago_core::Wall::Person(tz);
            Ok(format!(
                "{} is in {}: it is {} there now",
                ctx.instance.human.0,
                tz.name(),
                wall.rfc3339(now)
            ))
        },
    }
}

/// **The tests of this file's tools** (#684), moved here from `lib.rs`'s
/// `tests`. Its helpers stay there, shared.
#[cfg(test)]
mod tests {
    use crate::tests::{ctx, ctx_in, root};
    use crate::*;
    use serde_json::json;

    /// The owner has told their agent a zone, so a time of day is scheduled
    /// rather than asked about (#825).
    fn zoned(c: &ToolCtx) {
        vilago_core::Zones::open(&c.home)
            .set(&c.instance.human, "Europe/Berlin", 0)
            .unwrap();
    }

    /// **What `schedule_job` promises of mail follows the sync's interval**
    /// (#2022; Yuki, 25 Nov: every 15 minutes): its description and
    /// `on_mail`'s say "within about 15 minutes", made from
    /// `mail_sync_minutes!`, and none says "a minute" any more.
    #[test]
    fn the_mail_words_follow_the_sync_interval() {
        assert_eq!(vilago_core::MAIL_SYNC_EVERY_SECS, 15 * 60);
        let t = super::schedule_job_tool();
        let within = format!(
            "within about {} minutes",
            vilago_core::MAIL_SYNC_EVERY_SECS / 60
        );
        let on_mail = t.schema["properties"]["on_mail"]["description"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        for (what, words) in [
            ("the description", t.description.to_string()),
            ("on_mail", on_mail),
        ] {
            assert!(words.contains(&within), "{what}: {words}");
            assert!(!words.contains("a minute"), "{what}: {words}");
        }
    }

    /// **The any-mail words follow the sync's interval too** (#2020, on
    /// #2033's `the_mail_words_follow_the_sync_interval`): the description's
    /// sentence for `any` says "within about 15 minutes", made from
    /// `mail_sync_minutes!`, and says nothing of a minute.
    #[test]
    fn the_any_mail_words_follow_the_sync_interval() {
        let t = super::schedule_job_tool();
        let m = vilago_core::MAIL_SYNC_EVERY_SECS / 60;
        let d = t.description.to_string();
        let at = d.find("`any: true`").expect("the any-mail sentence");
        let sentence = &d[at..d[at..]
            .find("A time or a summary")
            .map_or(d.len(), |n| at + n)];
        assert!(
            sentence.contains(&format!("it wakes within about {m} minutes, from 8am")),
            "{sentence}"
        );
        assert!(!sentence.contains("a minute"), "{sentence}");
    }

    /// **Quiet jobs are offered, now a failing check can say so** (#1933,
    /// step 3): `quiet` and `news` in `schedule_job`'s schema and its words
    /// in the description, and a call through the registry makes one. The
    /// handler offered nothing still refuses one, as step 2's did.
    #[test]
    fn schedule_job_offers_quiet_jobs_now_a_failing_check_can_say_so() {
        let r = Registry::standard();
        let t = r.tools().iter().find(|t| t.name == "schedule_job").unwrap();
        let props = t.schema["properties"].as_object().unwrap();
        assert!(props.contains_key("quiet") && props.contains_key("news"));
        assert!(
            t.description.contains("never promise that without it"),
            "{}",
            t.description
        );
        let c = ctx(Requester::Owner);
        zoned(&c);
        let args = json!({"cron": "0 9 * * *", "prompt": "check UA 123", "quiet": true,
                          "news": "a gate change"});
        let e = format!(
            "{:#}",
            super::schedule_job_with(&c, &args, false).unwrap_err()
        );
        assert!(e.contains("don't promise"), "{e}");
        assert!(c.schedules.live(0).unwrap().is_empty(), "made unoffered");
        let out = r.call(&c, "schedule_job", &args);
        assert!(out.text().contains("\nQuiet: "), "{}", out.text());
        let jobs = c.schedules.live(0).unwrap();
        assert!(jobs.len() == 1 && jobs[0].quiet, "{jobs:?}");
    }

    /// **What makes a quiet job, or why not** (#1933): its news, at most
    /// 500 characters, and a recurring one at least 10 minutes between runs.
    /// A one-shot has no runs to space.
    #[test]
    fn a_quiet_job_needs_news_and_ten_minutes_between_runs() {
        use super::quiet_news;
        let e = quiet_news("0 9 * * *", None, true, Some(86_400)).unwrap_err();
        assert!(e.contains("needs `news`"), "{e}");
        let e = quiet_news("0 9 * * *", Some("   "), true, Some(86_400)).unwrap_err();
        assert!(e.contains("needs `news`"), "{e}");
        let long = "x".repeat(vilago_core::JOB_NEWS_MAX + 1);
        let e = quiet_news("0 9 * * *", Some(&long), true, Some(86_400)).unwrap_err();
        assert!(e.contains("at most 500 characters"), "{e}");
        let e = quiet_news("*/5 * * * *", Some("a gate change"), true, Some(300)).unwrap_err();
        assert!(
            e.contains("at most every 10 minutes") && e.contains("5 minute"),
            "{e}"
        );
        assert_eq!(
            quiet_news("*/10 * * * *", Some(" a gate change "), true, Some(600)).as_deref(),
            Ok("a gate change")
        );
        assert!(quiet_news("*/5 * * * *", Some("a gate change"), false, Some(300)).is_ok());
    }

    /// **`schedule_job` makes a quiet job and repeats the promise** (#1933),
    /// through the tool's own handler; and refuses one it can't keep.
    #[test]
    fn offered_a_quiet_job_is_made_and_its_promise_repeated() {
        let mut t = super::schedule_job_tool();
        super::offer_quiet(&mut t);
        assert!(t.schema["properties"]
            .as_object()
            .unwrap()
            .contains_key("news"));
        assert!(t.description.contains("never promise that without it"));
        let c = ctx(Requester::Owner);
        zoned(&c);
        let out = (t.handler)(
            &c,
            &json!({"cron": "*/15 * * * *", "prompt": "check UA 123",
                    "quiet": true, "news": "the time, gate or status changes"}),
        )
        .unwrap();
        assert!(
            out.contains("Quiet: its runs post nothing unless there's news: the time, gate or status changes."),
            "{out}"
        );
        let jobs = c.schedules.live(0).unwrap();
        assert_eq!(jobs.len(), 1);
        assert!(jobs[0].quiet);
        assert_eq!(
            jobs[0].news.as_deref(),
            Some("the time, gate or status changes")
        );
        for (args, says) in [
            (
                json!({"cron": "*/15 * * * *", "prompt": "p", "quiet": true}),
                "needs `news`",
            ),
            (
                json!({"cron": "*/5 * * * *", "prompt": "p", "quiet": true, "news": "n"}),
                "at most every 10 minutes",
            ),
            // **`news` alone isn't quiet** (j2 on #1957): it would make an
            // ordinary job whose every run posts, with no "Quiet:" line.
            (
                json!({"cron": "*/15 * * * *", "prompt": "p", "news": "n"}),
                "`news` needs `quiet: true`: nothing was scheduled",
            ),
            (
                json!({"cron": "*/15 * * * *", "prompt": "p", "quiet": false, "news": "n"}),
                "`news` needs `quiet: true`: nothing was scheduled",
            ),
        ] {
            let e = format!("{:#}", (t.handler)(&c, &args).unwrap_err());
            assert!(e.contains(says), "{args}: {e}");
        }
        assert_eq!(
            c.schedules.live(0).unwrap().len(),
            1,
            "a refused one was made"
        );
        // **One full stop** (j2 on #1957): news that ends a sentence itself
        // isn't given a second.
        let out = (t.handler)(
            &c,
            &json!({"cron": "*/15 * * * *", "prompt": "check UA 124",
                    "quiet": true, "news": "The gate changes."}),
        )
        .unwrap();
        assert!(
            out.contains("news: The gate changes.") && !out.contains(".."),
            "{out}"
        );
    }

    /// **`job_speaks` is the quiet run's alone, and says one thing** (#1933):
    /// refused on any other turn; on a quiet run it keeps one line of news,
    /// at most 500 characters, and refuses a second.
    #[test]
    fn job_speaks_keeps_one_line_of_news_on_a_quiet_run_only() {
        let speak = |c: &ToolCtx, args: serde_json::Value| {
            Registry::quiet_run().call(c, "job_speaks", &args)
        };
        assert!(!Registry::standard().names().contains(&"job_speaks"));
        assert!(Registry::quiet_run().names().contains(&"job_speaks"));
        let mut c = ctx(Requester::Owner);
        let out = speak(
            &c,
            json!({"message": "UA 123 leaves at 2:05", "kind": "news"}),
        );
        assert!(
            matches!(out, Outcome::Refused { .. }) && out.text().contains("isn't one"),
            "{}",
            out.text()
        );
        let run = std::sync::Arc::new(QuietRun::new(vilago_core::ScheduleId("s1".into())));
        c.quiet = Some(run.clone());
        let long = "x".repeat(vilago_core::JOB_TOLD_MAX + 1);
        for (args, says) in [
            (json!({"message": long, "kind": "news"}), "at most 500"),
            (
                json!({"message": "it's late", "kind": "later"}),
                "isn't one",
            ),
        ] {
            let out = speak(&c, args.clone());
            assert!(out.text().contains(says), "{args}: {}", out.text());
        }
        assert_eq!(run.said(), None, "a refused one was kept");
        assert!(!run.spoke_news());
        let out = speak(
            &c,
            json!({"message": " UA 123 now leaves at 2:05 pm. ", "kind": "news"}),
        );
        assert!(out.is_ok(), "{}", out.text());
        let out = speak(&c, json!({"message": "and gate B9", "kind": "news"}));
        assert!(out.text().contains("once this run"), "{}", out.text());
        assert_eq!(
            run.said(),
            Some(JobSaid {
                kind: "news".into(),
                message: "UA 123 now leaves at 2:05 pm.".into()
            })
        );
        assert!(run.spoke_news());
    }

    /// **`trouble` and `done` are lines too, and neither opens a proposal**
    /// (#1933, step 3): each is kept as the run's one line; only `news` lets
    /// a proposal or a call through.
    #[test]
    fn job_speaks_keeps_trouble_and_done_and_only_news_opens_proposals() {
        for (kind, says) in [
            ("trouble", "unless they've already"),
            ("done", "the job ends"),
        ] {
            let mut c = ctx(Requester::Owner);
            let run = std::sync::Arc::new(QuietRun::new(vilago_core::ScheduleId("s1".into())));
            c.quiet = Some(run.clone());
            let out = Registry::quiet_run().call(
                &c,
                "job_speaks",
                &json!({"message": "The airline's page wouldn't load.", "kind": kind}),
            );
            assert!(
                out.is_ok() && out.text().contains(says),
                "{kind}: {}",
                out.text()
            );
            assert_eq!(run.said().map(|s| s.kind), Some(kind.to_string()));
            assert!(!run.spoke_news(), "{kind} opened proposals");
        }
    }

    /// **A quiet run writes nothing but its line, and sends only after
    /// news** (#1933; Yuki, 23 Nov; #2036): what writes the chat, the board or
    /// the room is refused with the quiet run's reason, whoever it runs as; a
    /// mail, a post or a call waits for `job_speaks` to have said news, and
    /// then a mail goes at once, with no card.
    #[test]
    fn a_quiet_run_is_refused_the_writers_and_proposes_only_after_news() {
        let r = Registry::quiet_run();
        let mut c = ctx(Requester::Owner);
        c.unattended = true;
        let run = std::sync::Arc::new(QuietRun::new(vilago_core::ScheduleId("s1".into())));
        c.quiet = Some(run.clone());
        for name in crate::QUIET_REFUSES {
            if !r.names().contains(name) {
                continue;
            }
            let out = r.call(&c, name, &json!({}));
            assert!(
                out.text().contains("isn't used on a quiet run"),
                "{name}: {}",
                out.text()
            );
        }
        let take = r.call(&c, "take_on", &json!({"title": "book a taxi"}));
        assert!(
            take.text().contains("Tell them with `job_speaks`"),
            "{}",
            take.text()
        );
        // As the harness fills the person's own From in.
        c.mail_prepare = Some(std::sync::Arc::new(|mut m, _| {
            m.from = Some("yuki@example.org".into());
            Ok(m)
        }));
        let mail = json!({"to": ["ana@example.org"], "subject": "Thursday", "body": "Yes."});
        let waiting = |c: &ToolCtx| c.questions.actions.live().unwrap().len();
        let going = |c: &ToolCtx| c.questions.actions.pending().unwrap().len();
        let before = r.call(&c, "send_mail", &mail);
        assert!(
            matches!(before, Outcome::Refused { .. })
                && before.text().contains("waits for news on a quiet run"),
            "{}",
            before.text()
        );
        assert_eq!((waiting(&c), going(&c)), (0, 0), "a mail before the news");
        assert!(run.say(JobSaid {
            kind: "news".into(),
            message: "Ana asked about Thursday.".into()
        }));
        let after = r.call(&c, "send_mail", &mail);
        assert!(
            after
                .text()
                .starts_with("The harness is going to send this mail")
                && after.text().contains("with no card"),
            "sent, under the news: {}",
            after.text()
        );
        assert_eq!((waiting(&c), going(&c)), (0, 1), "a card, not a send");
        // **No such gate on an answer turn**, which has no quiet run.
        c.quiet = None;
        let answer = Registry::standard().call(&c, "take_on", &json!({"title": "x"}));
        assert!(!answer.text().contains("quiet run"), "{}", answer.text());
    }

    /// **A quiet run changes nothing before news, and says why** (#1933; j2
    /// on #1967): it reads, it checks (a command, a browser, `call_api`
    /// through connections the proxy holds to reads there, a calendar
    /// sync), and it says what it found with `job_speaks`. Every other tool
    /// that isn't a read is refused, each kind with its reason: the agent or
    /// the install, its memory, files, a sign-in, the chat and the board, and
    /// a proposal until there's news. Every tool a quiet run has is one or
    /// the other, and none falls to the undecided default today, so a tool
    /// added later is decided on purpose.
    #[test]
    fn a_quiet_run_changes_nothing_before_news_and_says_why() {
        let r = Registry::quiet_run();
        let mut c = ctx(Requester::Owner);
        c.unattended = true;
        c.quiet = Some(std::sync::Arc::new(QuietRun::new(vilago_core::ScheduleId(
            "s1".into(),
        ))));
        for (name, why) in [
            ("edit_agent", "changes you or this install"),
            ("agent_config", "changes you or this install"),
            ("create_agent", "changes you or this install"),
            ("set_time_zone", "changes you or this install"),
            ("install_tool", "changes you or this install"),
            ("uninstall_tool", "changes you or this install"),
            ("set_up", "changes you or this install"),
            ("add_provider", "changes you or this install"),
            ("draft_connection", "changes you or this install"),
            ("remember", "keeps nothing in your memory"),
            ("forget", "keeps nothing in your memory"),
            ("write_file", "writes no files"),
            ("generate_image", "writes no files"),
            ("site_login", "signs in nowhere"),
            ("take_on", "this is a check, not a reply"),
            ("send_mail", "waits for news on a quiet run"),
        ] {
            // Through the registry, as a run calls it, where a quiet run has
            // the tool; its reason alone where it doesn't.
            if r.names().contains(&name) {
                let out = r.call(&c, name, &json!({}));
                assert!(
                    matches!(out, Outcome::Refused { .. }) && out.text().contains(why),
                    "{name}: {}",
                    out.text()
                );
            } else {
                let (_, said) = crate::quiet_refusal(name, name, false, false, "Yuki")
                    .unwrap_or_else(|| panic!("{name} isn't refused"));
                assert!(said.contains(why), "{name}: {said}");
            }
        }
        for t in r.tools() {
            let refused = crate::quiet_refusal(t.name, t.name, t.read_only, false, "Yuki");
            if t.read_only || t.name == "job_speaks" || crate::QUIET_CHECKS.contains(&t.name) {
                assert!(refused.is_none(), "{} is refused: {refused:?}", t.name);
            } else {
                let (_, why) = refused.unwrap_or_else(|| panic!("{} isn't refused", t.name));
                assert!(!why.contains("isn't decided"), "{why}");
            }
        }
        // **An undecided tool is refused too**, saying it changes something.
        let (_, why) = crate::quiet_refusal("new_writer", "new_writer", false, false, "Yuki")
            .expect("refused");
        assert!(why.contains("changes something"), "{why}");
        // **And after news, a mail goes** (#2036), and a memory still doesn't.
        assert!(crate::quiet_refusal("send_mail", "send_mail", false, true, "Yuki").is_none());
        assert!(crate::quiet_refusal("remember", "remember", false, true, "Yuki").is_some());
    }

    /// **A job woken by mail, only in its person's one-to-one, where their
    /// mail is set up** (#1933, step 4): refused in a group, where mail
    /// isn't set up, on someone else's turn, with a `cron`, without `quiet`,
    /// and for something that isn't an address. Made, it has no clock and
    /// says what wakes it; and the registry asks no `cron` of it.
    #[test]
    fn a_job_woken_by_mail_is_set_only_in_its_persons_one_to_one() {
        let root = root();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        zoned(&c);
        let t = super::schedule_job_tool();
        let ask = json!({"prompt": "tell me when Ana emails", "quiet": true,
                         "news": "a mail from Ana", "on_mail": {"from": ["Ana@Example.org"]}});
        let refused = |c: &ToolCtx, args: &serde_json::Value| {
            format!("{:#}", (t.handler)(c, args).unwrap_err())
        };
        assert!(
            refused(&c, &ask).contains("only in your one-to-one"),
            "a group"
        );
        c.conv = c.humans.seat_of(&c.instance).unwrap();
        assert!(refused(&c, &ask).contains("isn't set up"));
        c.mail_linked = true;
        let with = |k: &str, v: serde_json::Value| {
            let mut a = ask.clone();
            a[k] = v;
            a
        };
        for (args, says) in [
            (with("cron", json!("0 9 * * *")), "has no clock"),
            (with("quiet", json!(false)), "is a quiet one"),
            (
                with("on_mail", json!({"from": ["ana at example"]})),
                "isn't one",
            ),
            (
                with("on_mail", json!({"from": []})),
                "one to 5 mail addresses",
            ),
        ] {
            assert!(
                refused(&c, &args).contains(says),
                "{args}: {}",
                refused(&c, &args)
            );
        }
        c.requester = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        assert!(
            refused(&c, &ask).contains("only in your one-to-one"),
            "Bob's turn"
        );
        c.requester = Requester::Owner;
        assert!(
            c.schedules.live(0).unwrap().is_empty(),
            "a refused one was made"
        );
        let out = (t.handler)(&c, &ask).unwrap();
        assert!(
            out.contains(&format!(
                "woken when mail from ana@example.org, within about {} minutes of it \
                 arriving, and at most every 10 minutes",
                vilago_core::MAIL_SYNC_EVERY_SECS / 60
            )) && out
                .contains("\nQuiet: its runs post nothing unless there's news: a mail from Ana."),
            "{out}"
        );
        let made = Registry::standard().call(
            &c,
            "schedule_job",
            &json!({"prompt": "tell me when Ana writes about Thursday", "quiet": true,
                    "news": "her mail", "on_mail": {"from": ["ana@example.org"],
                    "subject": "Thursday"}}),
        );
        assert!(made.is_ok(), "{}", made.text());
        let jobs = c.schedules.live(0).unwrap();
        assert_eq!(jobs.len(), 2);
        assert!(jobs.iter().all(|j| j.cron.is_empty() && !j.recurring));
        assert_eq!(
            jobs[1]
                .on_mail
                .as_ref()
                .map(|w| (w.from.clone(), w.subject.clone())),
            Some((
                vec!["ana@example.org".to_string()],
                vec!["Thursday".to_string()]
            ))
        );
        let listed = Registry::standard().call(&c, "list_schedules", &json!({}));
        assert!(
            listed.text().contains("woken by mail")
                && listed
                    .text()
                    .contains("when mail from ana@example.org arrives"),
            "{}",
            listed.text()
        );
    }

    /// **A visitor's quiet job: the clock, then the promise** (j2 on #1957):
    /// "-- on Yuki's clock" stays beside "next …", and the "Quiet:" line
    /// comes under it. And it's stored as `create_for_a_visitor` stores
    /// one, not reduced.
    #[test]
    fn a_visitors_quiet_job_says_whose_clock_before_its_promise() {
        let root = root();
        let c = for_ann(&root, true);
        let mut t = super::schedule_job_tool();
        super::offer_quiet(&mut t);
        let out = (t.handler)(
            &c,
            &json!({"cron": "0 9 * * *", "prompt": "the pool's hours",
                    "quiet": true, "news": "the hours change"}),
        )
        .unwrap();
        let clock = out.find("-- on Yuki's clock").expect(&out);
        let quiet = out.find("\nQuiet: ").expect(&out);
        assert!(clock < quiet, "{out}");
        assert!(!out[..quiet].contains('\n'), "{out}");
        let jobs = c.schedules.live(0).unwrap();
        assert_eq!(jobs[0].visitor, Some(ann()));
        assert!(jobs[0].quiet && !jobs[0].reduced, "{:?}", jobs[0].reduced);
    }

    /// **`list_schedules` shows a quiet job's mark to anyone in its chat, and
    /// what its runs kept only to its person in private** (#1933): Yuki, in
    /// his one-to-one with j2 or a personal group, sees the last note, last
    /// told and failing state. Yuki in a group with others, and Bob's turn,
    /// see the mark and the news only.
    #[test]
    fn list_schedules_shows_a_quiet_jobs_note_only_to_its_person_in_private() {
        let root = root();
        let probe = ctx_in(&root, "j2", "room1", Requester::Owner);
        let seat = probe.humans.seat_of(&probe.instance).unwrap();
        let bob = Requester::Other {
            address: "bob@x".into(),
            party: None,
        };
        let mark = |conv: &vilago_core::ConvId| {
            let s = probe
                .schedules
                .create_quiet(
                    conv.clone(),
                    "*/15 * * * *".into(),
                    "check UA 123".into(),
                    true,
                    probe.instance.human.clone(),
                    None,
                    None,
                    false,
                    None,
                    None,
                    None,
                    "the gate changes",
                    vilago_core::now(),
                )
                .unwrap();
            probe
                .schedules
                .noted(&s.id, vilago_core::now(), "gate B9, on time")
                .unwrap();
            probe
                .schedules
                .told(&s.id, vilago_core::now(), "the gate moved to B9")
                .unwrap();
            probe
                .schedules
                .failing(&s.id, vilago_core::now(), true)
                .unwrap();
        };
        mark(&seat);
        mark(&vilago_core::ConvId("room1".into()));
        let list = |conv: &str, requester: Requester, personal: bool| {
            let mut c = ctx_in(&root, "j2", conv, requester);
            if personal {
                c.humans
                    .personal_here
                    .insert((c.conv.clone(), c.instance.clone()));
            }
            Registry::standard()
                .call(&c, "list_schedules", &json!({}))
                .text()
                .to_string()
        };
        for (what, out, private) in [
            (
                "Yuki, in his one-to-one",
                list(&seat.0, Requester::Owner, false),
                true,
            ),
            (
                "Yuki, in a personal group",
                list("room1", Requester::Owner, true),
                true,
            ),
            (
                "Yuki, in a group with others",
                list("room1", Requester::Owner, false),
                false,
            ),
            (
                "Bob, in the group",
                list("room1", bob.clone(), false),
                false,
            ),
        ] {
            assert!(
                out.contains("quiet: tells them only when: the gate changes"),
                "{what}: {out}"
            );
            for kept in [
                "last checked",
                "gate B9, on time",
                "last told",
                "failing since",
            ] {
                assert_eq!(out.contains(kept), private, "{what}: {kept}: {out}");
            }
        }
    }

    /// **A job a ring note makes fires reduced** (#1023, Yuki 2026-10-18):
    /// stored so, its fire is refused the person's mail, and a job made in a
    /// typed message is not.
    /// **An envoy's job never rings** (#971 PR 3a, the review's I1).
    #[test]
    fn an_envoys_job_never_rings() {
        let root = root();
        let probe = ctx_in(&root, "j2", "room1", Requester::Owner);
        let seat = probe.humans.seat_of(&probe.instance).unwrap();
        let mut c = ctx_in(&root, "j2", &seat.0, Requester::Owner);
        c.turn = vilago_core::TurnId::message("<m1@x>");
        for i in c.humans.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
            i.kind = vilago_core::AgentKind::Envoy;
        }
        zoned(&c);
        let made = Registry::standard().call(
            &c,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "call me"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        let jobs = c.schedules.live(0).unwrap();
        assert_eq!(jobs.len(), 1, "made");
        // `call_person` reads the envoy off it (#1045, `calls.rs`).
        assert_eq!(jobs[0].envoy, Some(c.instance.clone()), "an envoy's job");
    }

    /// **A job has no switch for calling** (#1045; Yuki, 2026-10-13: "drop
    /// it for jobs"): calling is what its prompt says it does. The schema
    /// has no `may_call`, a call that sends one is told what the tool takes
    /// (#1283), and a job is written without it.
    #[test]
    fn a_job_has_no_switch_for_calling() {
        let c = ctx(Requester::Owner);
        zoned(&c);
        let r = Registry::standard();
        let tool = r.tools.iter().find(|t| t.name == "schedule_job").unwrap();
        assert!(
            tool.schema["properties"].get("may_call").is_none(),
            "{}",
            tool.schema
        );
        assert!(
            !tool.description.contains("may_call"),
            "{}",
            tool.description
        );
        let sent = r.call(
            &c,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "check x, then call me", "may_call": true}),
        );
        assert!(
            sent.text().starts_with("schedule_job has no `may_call`"),
            "{}",
            sent.text()
        );
        let made = r.call(
            &c,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "check x, then call me"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        let jobs = c.schedules.live(0).unwrap();
        assert_eq!(jobs.len(), 1);
        assert!(!jobs[0].may_call);
        let listed = r.call(&c, "list_schedules", &json!({}));
        assert!(!listed.text().contains("may ring"), "{}", listed.text());
    }

    /// **An envoy's job is recorded as its envoy's** (#971 M5), and a job its
    /// person's other agents set as nobody's in particular.
    #[test]
    fn an_envoys_job_is_recorded_as_its_envoys() {
        let root = root();
        let probe = ctx_in(&root, "j2", "room1", Requester::Owner);
        let seat = probe.humans.seat_of(&probe.instance).unwrap();
        for envoy in [true, false] {
            let mut c = ctx_in(&root, "j2", &seat.0, Requester::Owner);
            c.turn = vilago_core::TurnId::message("<m1@x>");
            if envoy {
                for i in c.humans.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
                    i.kind = vilago_core::AgentKind::Envoy;
                }
            }
            zoned(&c);
            let prompt = format!("envoy {envoy}");
            let made = Registry::standard().call(
                &c,
                "schedule_job",
                &json!({"cron": "0 9 * * *", "prompt": prompt}),
            );
            assert!(made.is_ok(), "{}", made.text());
            let job = c
                .schedules
                .live(0)
                .unwrap()
                .into_iter()
                .find(|s| s.prompt == prompt)
                .expect("made");
            assert_eq!(job.envoy, envoy.then(|| c.instance.clone()), "{prompt}");
        }
    }

    #[test]
    fn a_job_made_on_a_ring_note_fires_reduced() {
        let root = root();
        let probe = ctx_in(&root, "j2", "room1", Requester::Owner);
        let seat = probe.humans.seat_of(&probe.instance).unwrap();
        let in_seat = |turn: vilago_core::TurnId| {
            let mut c = ctx_in(&root, "j2", &seat.0, Requester::Owner);
            c.turn = turn;
            c
        };
        let ring = in_seat(vilago_core::TurnId::pebble("<e1@x>"));
        zoned(&ring);
        let r = Registry::standard();
        let made = r.call(
            &ring,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "call me"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        let typed = in_seat(vilago_core::TurnId::message("<m1@x>"));
        let made = r.call(
            &typed,
            "schedule_job",
            &json!({"cron": "0 10 * * *", "prompt": "standup"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        let jobs: Vec<_> = ring.schedules.live(0).unwrap();
        let from_ring = jobs.iter().find(|s| s.prompt == "call me").unwrap();
        let from_typed = jobs.iter().find(|s| s.prompt == "standup").unwrap();
        assert!(from_ring.reduced && !from_typed.reduced);
        let mut fired = in_seat(vilago_core::TurnId::scheduled(&from_ring.id, 200));
        fired.unattended = true;
        assert!(fired.reduced(), "the ring's job fires reduced");
        let out = r.call(&fired, "read_mail", &json!({}));
        assert!(
            out.text().contains("ask me in a typed message"),
            "{}",
            out.text()
        );
        let mut other = in_seat(vilago_core::TurnId::scheduled(&from_typed.id, 200));
        other.unattended = true;
        assert!(!other.reduced(), "a typed message's job doesn't");
    }

    /// **A schedule is bound to the room it was asked in.** The store is one
    /// per install, so the scope is a check the tools make rather than a key —
    /// and `OwnerOnly` alone would not make it: it gates who asks, never what
    /// is acted on.
    #[test]
    fn a_schedule_belongs_to_the_room_it_was_asked_in() {
        let root = root();
        let a = ctx_in(&root, "j2", "room-a", Requester::Owner);
        let b = ctx_in(&root, "j2", "room-b", Requester::Owner);
        zoned(&a);
        let r = Registry::standard();
        let made = r.call(
            &a,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "standup"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        assert!(made.text().contains("s1"), "{}", made.text());

        let here = r.call(&a, "list_schedules", &json!({}));
        assert!(here.text().contains("standup"), "{}", here.text());
        let elsewhere = r.call(&b, "list_schedules", &json!({}));
        assert!(
            elsewhere.text().contains("nothing is scheduled"),
            "another room's schedule was listed: {}",
            elsewhere.text()
        );

        let stolen = r.call(&b, "delete_schedule", &json!({"id": "s1"}));
        assert!(!stolen.is_ok(), "{stolen:?}");
        assert!(
            stolen.text().contains("another conversation"),
            "{}",
            stolen.text()
        );

        let own = r.call(&a, "delete_schedule", &json!({"id": "s1"}));
        assert!(own.is_ok(), "{}", own.text());
    }

    /// **A job set on a work turn is its agent's, in its own chat** (#1372):
    /// j2, working a row raised in Yuki's chat with j9, sets a job. It is
    /// bound to j2's own one-to-one with Yuki and records j2, so it fires
    /// there as j2, not in the row's chat as j9. A later work turn lists and
    /// deletes it wherever its row is, as does Yuki in that chat. The row's
    /// chat shows nothing of it.
    #[test]
    fn a_job_set_on_a_work_turn_is_its_agents_in_its_own_chat() {
        let root = root();
        let j9s = vilago_core::ConvId::direct("j9@x", "yuki@x");
        let mut work = ctx_in(&root, "j2", &j9s.0, Requester::Owner);
        work.task = Some(vilago_core::TaskId("t7".into()));
        // j2 isn't in Yuki's chat with j9.
        work.seated = false;
        work.member_of.clear();
        zoned(&work);
        let seat = work.humans.seat_of(&work.instance).unwrap();
        assert_eq!(seat, vilago_core::ConvId::direct("j2@x", "yuki@x"));
        let r = Registry::standard();
        let made = r.call(
            &work,
            "schedule_job",
            &json!({"cron": "5 17 * * *", "prompt": "gate and merge #1367", "recurring": false}),
        );
        assert!(made.is_ok(), "{}", made.text());
        assert!(
            made.text()
                .contains("in your own chat with Yuki, where it runs as you"),
            "{}",
            made.text()
        );
        let job = work.schedules.live(0).unwrap().pop().expect("made");
        assert_eq!(job.conv, seat, "bound to j2's own chat, not the row's");
        assert_eq!(job.agent, Some(work.instance.clone()), "and j2's");
        assert_eq!(job.created_by, work.instance.human, "still Yuki's job");

        // Not in the row's chat, to anybody there.
        let j9 = ctx_in(&root, "j9", &j9s.0, Requester::Owner);
        let there = r.call(&j9, "list_schedules", &json!({}));
        assert!(
            there.text().contains("nothing is scheduled in this chat"),
            "{}",
            there.text()
        );
        let theirs = r.call(&j9, "delete_schedule", &json!({"id": &job.id.0}));
        assert!(
            theirs.text().contains("another conversation"),
            "{}",
            theirs.text()
        );

        // A later work turn, on a row from a group j2 is in, finds it, and
        // says where it is.
        let mut later = ctx_in(&root, "j2", "crew", Requester::Owner);
        later.task = Some(vilago_core::TaskId("t8".into()));
        let listed = r.call(&later, "list_schedules", &json!({}));
        assert!(
            listed.text().contains("gate and merge #1367"),
            "{}",
            listed.text()
        );
        assert!(
            listed
                .text()
                .contains("(in your own chat with your person)"),
            "{}",
            listed.text()
        );
        // And so does Yuki, in his chat with j2.
        let yuki = ctx_in(&root, "j2", &seat.0, Requester::Owner);
        let listed = r.call(&yuki, "list_schedules", &json!({}));
        assert!(
            listed.text().contains("gate and merge #1367"),
            "{}",
            listed.text()
        );
        let gone = r.call(&later, "delete_schedule", &json!({"id": &job.id.0}));
        assert!(gone.is_ok(), "{}", gone.text());
        let none = r.call(&work, "list_schedules", &json!({}));
        assert!(
            none.text()
                .contains("nothing is scheduled in your own chat with Yuki"),
            "{}",
            none.text()
        );
    }

    /// **A work turn seated in its row's chat sets its job there** (deploy's
    /// review of #1476, B1): "post the open PRs here every morning", asked in
    /// a group j2 is in, is for the group. The job records j2, so it fires
    /// as j2 there, and the group lists it and its person deletes it there,
    /// as any job of the group's.
    #[test]
    fn a_job_set_on_a_work_turn_in_its_rows_chat_stays_there() {
        let root = root();
        let mut work = ctx_in(&root, "j2", "crew", Requester::Owner);
        work.task = Some(vilago_core::TaskId("t9".into()));
        assert!(work.seated, "j2 and Yuki are both in crew");
        zoned(&work);
        let r = Registry::standard();
        let made = r.call(
            &work,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "post the open PRs"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        assert!(!made.text().contains("your own chat"), "{}", made.text());
        let job = work.schedules.live(0).unwrap().pop().expect("made");
        assert_eq!(job.conv, work.conv, "in the group");
        assert_eq!(job.agent, Some(work.instance.clone()), "and j2's");
        let typed = ctx_in(&root, "j2", "crew", Requester::Owner);
        let listed = r.call(&typed, "list_schedules", &json!({}));
        assert!(
            listed.text().contains("post the open PRs"),
            "{}",
            listed.text()
        );
        assert!(!listed.text().contains("(in "), "{}", listed.text());
        let gone = r.call(&typed, "delete_schedule", &json!({"id": &job.id.0}));
        assert!(gone.is_ok(), "{}", gone.text());
    }

    /// **A work turn somebody else asked for is shown none of its person's
    /// jobs from beyond its chat** (deploy's review of #1476, B2): Sam's row,
    /// worked by j2, lists the row's chat's jobs, seated or not, and never
    /// the job j2 set for Yuki in its own chat with him.
    #[test]
    fn a_work_turn_for_somebody_else_lists_only_its_rows_chat() {
        let root = root();
        let r = Registry::standard();
        // Yuki's: a job in crew, typed there, and one j2 set on a work turn
        // that went to its own chat with Yuki.
        let typed = ctx_in(&root, "j2", "crew", Requester::Owner);
        zoned(&typed);
        let made = r.call(
            &typed,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "crew standup"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        let mut yukis = ctx_in(&root, "j2", "elsewhere", Requester::Owner);
        yukis.task = Some(vilago_core::TaskId("t1".into()));
        yukis.seated = false;
        let made = r.call(
            &yukis,
            "schedule_job",
            &json!({"cron": "0 8 * * *", "prompt": "Yuki's private reminder"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        assert!(made.text().contains("your own chat"), "{}", made.text());
        let sam = || Requester::Other {
            address: "sam@x".into(),
            party: None,
        };
        // Seated in crew: crew's jobs, and not Yuki's from his chat with j2.
        let mut seated = ctx_in(&root, "j2", "crew", sam());
        seated.task = Some(vilago_core::TaskId("t2".into()));
        let listed = r.call(&seated, "list_schedules", &json!({}));
        assert!(listed.text().contains("crew standup"), "{}", listed.text());
        assert!(!listed.text().contains("private"), "{}", listed.text());
        // Not seated: the row's chat's, and still not Yuki's.
        let mut away = ctx_in(&root, "j2", "sams-room", sam());
        away.task = Some(vilago_core::TaskId("t3".into()));
        away.seated = false;
        let listed = r.call(&away, "list_schedules", &json!({}));
        assert!(
            listed.text().contains("nothing is scheduled in this chat"),
            "{}",
            listed.text()
        );
        // The same turn asked by Yuki sees both.
        let mut his = ctx_in(&root, "j2", "crew", Requester::Owner);
        his.task = Some(vilago_core::TaskId("t4".into()));
        let listed = r.call(&his, "list_schedules", &json!({}));
        assert!(
            listed.text().contains("crew standup") && listed.text().contains("private"),
            "{}",
            listed.text()
        );
    }

    /// **A seat is its seat by the name it goes by now** (deploy's review of
    /// #1476, N1): a job set in Yuki's chat with j2 before his address moved
    /// is listed and deleted from a work turn whose jobs go there.
    #[test]
    fn a_seat_named_before_an_address_moved_is_still_the_seat() {
        let root = root();
        let mut work = ctx_in(&root, "j2", "elsewhere", Requester::Owner);
        work.task = Some(vilago_core::TaskId("t3".into()));
        work.seated = false;
        for h in work.humans.humans.iter_mut().filter(|h| h.id.0 == "yuki") {
            h.addresses.push("yuki-old@x".into());
        }
        let old_seat = vilago_core::ConvId::direct("j2@x", "yuki-old@x");
        assert_ne!(
            Some(&old_seat),
            work.humans.seat_of(&work.instance).as_ref()
        );
        let job = work
            .schedules
            .create(
                old_seat,
                "*/30 * * * *".into(),
                "check the build".into(),
                true,
                work.instance.human.clone(),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        let r = Registry::standard();
        let listed = r.call(&work, "list_schedules", &json!({}));
        assert!(
            listed.text().contains("check the build"),
            "{}",
            listed.text()
        );
        let gone = r.call(&work, "delete_schedule", &json!({"id": &job.id.0}));
        assert!(gone.is_ok(), "{}", gone.text());
    }

    /// **Only a work turn's job is its agent's** (#1372): one set in a typed
    /// message stays in the chat it was asked in and records no agent, and
    /// so does an envoy's on a work turn, whose jobs are its group's.
    #[test]
    fn a_job_set_off_a_work_turn_stays_in_its_chat() {
        let root = root();
        for (task, envoy) in [(false, false), (true, true)] {
            let mut c = ctx_in(&root, "j2", "crew", Requester::Owner);
            c.task = task.then(|| vilago_core::TaskId("t7".into()));
            if envoy {
                for i in c.humans.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
                    i.kind = vilago_core::AgentKind::Envoy;
                }
            }
            zoned(&c);
            let prompt = format!("task {task} envoy {envoy}");
            let made = Registry::standard().call(
                &c,
                "schedule_job",
                &json!({"cron": "0 9 * * *", "prompt": prompt}),
            );
            assert!(made.is_ok(), "{}", made.text());
            assert!(!made.text().contains("your own chat"), "{}", made.text());
            let job = c
                .schedules
                .live(0)
                .unwrap()
                .into_iter()
                .find(|s| s.prompt == prompt)
                .expect("made");
            assert_eq!(job.conv, c.conv, "{prompt}");
            assert_eq!(job.agent, None, "{prompt}");
        }
    }

    /// **A job is deleted only by the person who set it up** (deploy,
    /// reviewing the Board LLD #962): a group holds several people's jobs,
    /// and the room check alone let anybody whose agent is in it delete
    /// another person's.
    #[test]
    fn a_schedule_is_deleted_only_by_the_person_who_set_it_up() {
        let root = root();
        let yukis = ctx_in(&root, "j2", "crew", Requester::Owner);
        zoned(&yukis);
        let r = Registry::standard();
        let made = r.call(
            &yukis,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "standup"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        // Mia's agent, in the same group, asked by Mia herself.
        let mut mias = ctx_in(&root, "m3", "crew", Requester::Owner);
        mias.instance = vilago_core::InstanceKey::new("mia", "m3");
        let stolen = r.call(&mias, "delete_schedule", &json!({"id": "s1"}));
        assert!(!stolen.is_ok(), "{stolen:?}");
        assert!(stolen.text().contains("somebody else"), "{}", stolen.text());
        assert_eq!(
            yukis.schedules.live(vilago_core::now()).unwrap().len(),
            1,
            "Yuki's job is still there"
        );
        let own = r.call(&yukis, "delete_schedule", &json!({"id": "s1"}));
        assert!(own.is_ok(), "{}", own.text());
    }

    /// **Only at the owner's request**, and a fired turn is not one: n-way's
    /// ruling is that an agent-schedulable job would hand agents the beat the
    /// airbag reset was bought with. The turn a job fires is `System`, so it
    /// cannot schedule more.
    #[test]
    fn an_agent_cannot_schedule_and_neither_can_a_fired_turn() {
        let r = Registry::standard();
        for requester in [
            Requester::Other {
                address: "bob@x".into(),
                party: None,
            },
            Requester::System,
        ] {
            let c = ctx(requester.clone());
            let out = r.call(
                &c,
                "schedule_job",
                &json!({"cron": "0 9 * * *", "prompt": "x"}),
            );
            match &out {
                Outcome::Refused { reason } => assert!(
                    reason.contains("bob@x") || reason.contains("a scheduled action"),
                    "{requester:?}: {reason}"
                ),
                other => panic!("{requester:?} was not refused: {other:?}"),
            }
            assert!(c.schedules.live(0).unwrap().is_empty(), "written anyway");
        }
    }

    #[test]
    fn the_five_field_dialect_is_what_the_tool_takes() {
        let c = ctx(Requester::Owner);
        zoned(&c);
        let r = Registry::standard();
        let bad = r.call(
            &c,
            "schedule_job",
            &json!({"cron": "0 0 9 * * 1-5", "prompt": "x"}),
        );
        assert!(
            !bad.is_ok() && bad.text().contains("SECONDS"),
            "{}",
            bad.text()
        );
        let good = r.call(
            &c,
            "schedule_job",
            &json!({"cron": "0 9 * * 1-5", "prompt": "x"}),
        );
        assert!(good.is_ok(), "{}", good.text());
    }

    /// **With no zone, a time of day is asked about BEFORE it is scheduled**
    /// (#825, Yuki 2026-10-05): nothing is created on the harness's clock. An
    /// expression with no time of day needs no zone and goes through.
    #[test]
    fn with_no_zone_a_time_of_day_is_refused_until_the_agent_asks() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        let at_nine = r.call(
            &c,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "a"}),
        );
        assert!(!at_nine.is_ok(), "{at_nine:?}");
        assert!(
            at_nine.text().contains("set_time_zone"),
            "{}",
            at_nine.text()
        );
        assert!(c.schedules.live(0).unwrap().is_empty(), "created anyway");
        let every_five = r.call(
            &c,
            "schedule_job",
            &json!({"cron": "*/5 * * * *", "prompt": "b"}),
        );
        assert!(every_five.is_ok(), "{}", every_five.text());
    }

    /// **A schedule is said on its owner's clock once they have told their
    /// agent a zone** (#825), and listed on it too.
    #[test]
    fn a_schedule_is_said_and_listed_on_the_owners_clock() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        let set = r.call(&c, "set_time_zone", &json!({"time_zone": "Asia/Kolkata"}));
        assert!(set.is_ok(), "{}", set.text());
        assert!(set.text().contains("Asia/Kolkata"), "{}", set.text());

        let made = r.call(
            &c,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "b"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        // India has one offset all year, so the next 09:00 there is +05:30
        // whatever the date the test runs on.
        assert!(made.text().contains("T09:00:00+05:30"), "{}", made.text());
        let listed = r.call(&c, "list_schedules", &json!({}));
        assert!(
            listed.text().contains("T09:00:00+05:30"),
            "{}",
            listed.text()
        );
    }

    /// **A timed job is listed by its timing** (#1045): its words and its
    /// next, not the cron it replaced.
    #[test]
    fn a_timed_job_is_listed_by_its_timing() {
        let c = ctx(Requester::Owner);
        let r = Registry::standard();
        let set = r.call(&c, "set_time_zone", &json!({"time_zone": "Asia/Kolkata"}));
        assert!(set.is_ok(), "{}", set.text());
        let made = r.call(
            &c,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "b"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        let s = c.schedules.live(vilago_core::now()).unwrap().remove(0);
        let timed = vilago_core::Schedule {
            id: vilago_core::ScheduleId("s99".into()),
            timing: Some(vilago_core::Timing::Repeat {
                repeat: vilago_core::Repeat {
                    rule: vilago_core::Rule::Daily { every: 1 },
                    until: None,
                },
                times: vec!["08:00".into()],
                from: "2026-01-01".into(),
            }),
            ..s
        };
        // As the editor's save writes it (#1045 PR 2).
        let line = serde_json::to_string(&vilago_core::ScheduleAct::Created {
            seq: 99,
            at: timed.created_at,
            schedule: timed,
        })
        .unwrap();
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(c.schedules.path())
            .unwrap();
        writeln!(file, "{line}").unwrap();
        let listed = r.call(&c, "list_schedules", &json!({}));
        let listed = listed.text();
        let timed = listed
            .lines()
            .find(|l| l.starts_with("s99"))
            .unwrap_or_else(|| panic!("{listed}"));
        assert!(timed.contains("\"Every day at 8:00\""), "{timed}");
        assert!(timed.contains("T08:00:00+05:30"), "{timed}");
        assert!(!timed.contains("0 9 * * *"), "{timed}");
    }

    /// **An abbreviation is refused, and only the owner can set their zone.**
    #[test]
    fn set_time_zone_takes_an_iana_name_from_the_owner_only() {
        let r = Registry::standard();
        let c = ctx(Requester::Owner);
        let pst = r.call(&c, "set_time_zone", &json!({"time_zone": "PST"}));
        assert!(!pst.is_ok(), "{pst:?}");
        assert!(pst.text().contains("America/Los_Angeles"), "{}", pst.text());
        let other = ctx(Requester::Other {
            address: "bob@x".into(),
            party: None,
        });
        let out = r.call(
            &other,
            "set_time_zone",
            &json!({"time_zone": "Europe/Berlin"}),
        );
        assert!(matches!(out, Outcome::Refused { .. }), "{out:?}");
        assert_eq!(
            vilago_core::Zones::open(&other.home).of(&other.instance.human),
            None
        );
    }

    fn ann() -> vilago_core::AskedBy {
        vilago_core::AskedBy {
            key: "AAAA1111".into(),
            name: "Ann".into(),
        }
    }

    /// Yuki's j2 in room1, `envoy` or not, answering Ann, a visitor, in
    /// person.
    fn for_ann(root: &std::path::Path, envoy: bool) -> ToolCtx {
        let mut c = ctx_in(
            root,
            "j2",
            "room1",
            Requester::Other {
                address: "ann@x".into(),
                party: None,
            },
        );
        c.turn = vilago_core::TurnId::message("<m1@x>");
        if envoy {
            for i in c.humans.instances.iter_mut().filter(|i| i.agent.0 == "j2") {
                i.kind = vilago_core::AgentKind::Envoy;
            }
        }
        c.asked_by = Some(ann());
        zoned(&c);
        c
    }

    /// **An envoy schedules a job a visitor asks for** (#971 PR 4b; Yuki,
    /// 2026-10-26 and 2026-10-27): theirs, in this group, set up by the envoy.
    #[test]
    fn an_envoy_schedules_a_job_a_visitor_asks_for() {
        let root = root();
        let c = for_ann(&root, true);
        let made = Registry::standard().call(
            &c,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "the pool's hours"}),
        );
        assert!(made.is_ok(), "{}", made.text());
        let jobs = c.schedules.live(0).unwrap();
        assert_eq!(jobs.len(), 1, "made");
        assert_eq!(jobs[0].visitor, Some(ann()));
        assert_eq!(jobs[0].envoy, Some(c.instance.clone()));
        assert_eq!(jobs[0].conv, c.conv);
        assert!(made.text().contains("on Yuki's clock"), "{}", made.text());
    }

    /// **With no time zone, a visitor is told so, not sent to a tool they
    /// can't use** (the review of 4b-3, M2).
    #[test]
    fn a_visitors_job_waits_for_yukis_time_zone() {
        let root = root();
        let mut c = for_ann(&root, true);
        c.home = root.join("no-zone");
        std::fs::create_dir_all(&c.home).unwrap();
        let out = Registry::standard().call(
            &c,
            "schedule_job",
            &json!({"cron": "0 9 * * *", "prompt": "the pool"}),
        );
        assert!(
            out.text().contains("runs on Yuki's clock"),
            "{}",
            out.text()
        );
        assert!(!out.text().contains("call set_time_zone"), "{}", out.text());
    }

    /// **Only an envoy, only in person, only these two** (#971 PR 4b): an
    /// ordinary agent she asks doesn't schedule, nor does an envoy's turn
    /// for her that isn't her message, nor one that doesn't know it is
    /// hers; and nothing else that needs Yuki opens for her.
    #[test]
    fn nothing_else_that_needs_yuki_opens_for_a_visitor() {
        let root = root();
        let owner_only = "may only be used at the request of";
        let job = json!({"cron": "0 9 * * *", "prompt": "x"});
        let ordinary = for_ann(&root, false);
        let mut work = for_ann(&root, true);
        work.turn = vilago_core::TurnId::generated("work");
        let mut unnamed = for_ann(&root, true);
        unnamed.asked_by = None;
        let mut fired = for_ann(&root, true);
        fired.turn = vilago_core::TurnId::scheduled(&vilago_core::ScheduleId("s1".into()), 1);
        for (why, c) in [
            ("ordinary", &ordinary),
            ("work", &work),
            ("unnamed", &unnamed),
            ("a fired job", &fired),
        ] {
            let out = Registry::standard().call(c, "schedule_job", &job);
            assert!(out.text().contains(owner_only), "{why}: {}", out.text());
        }
        let c = for_ann(&root, true);
        let out = Registry::standard().call(&c, "set_time_zone", &json!({"name": "Europe/Paris"}));
        assert!(out.text().contains(owner_only), "{}", out.text());
        assert!(c.schedules.live(0).unwrap().is_empty());
    }

    /// **A visitor deletes only their own jobs** (#971 PR 4b): not Yuki's in
    /// the same group, nor another visitor's.
    #[test]
    fn a_visitor_deletes_only_their_own_jobs() {
        let root = root();
        let c = for_ann(&root, true);
        let visitors = |prompt: &str, who: vilago_core::AskedBy| {
            c.schedules
                .create_for_a_visitor(
                    c.conv.clone(),
                    "0 9 * * *".into(),
                    prompt.into(),
                    true,
                    c.instance.human.clone(),
                    None,
                    None,
                    c.instance.clone(),
                    who,
                    1,
                )
                .unwrap()
        };
        let hers = visitors("hers", ann());
        let bobs = visitors(
            "bobs",
            vilago_core::AskedBy {
                key: "BBBB2222".into(),
                name: "Bob".into(),
            },
        );
        let yukis = c
            .schedules
            .create(
                c.conv.clone(),
                "0 9 * * *".into(),
                "yukis".into(),
                true,
                c.instance.human.clone(),
                None,
                None,
                false,
                1,
            )
            .unwrap();
        for s in [&yukis, &bobs] {
            let out = Registry::standard().call(&c, "delete_schedule", &json!({"id": s.id.0}));
            assert!(!out.is_ok(), "{}: {}", s.prompt, out.text());
        }
        let out = Registry::standard().call(&c, "delete_schedule", &json!({"id": hers.id.0}));
        assert!(out.is_ok(), "{}", out.text());
        let live: Vec<String> = c
            .schedules
            .live(2)
            .unwrap()
            .into_iter()
            .map(|s| s.prompt)
            .collect();
        assert_eq!(live.len(), 2, "{live:?}");
        assert!(!live.contains(&"hers".to_string()), "{live:?}");
    }

    /// **A job woken by any mail** (#2019): no `from`, 8am to 8pm unless
    /// `hours` says another window; refused with named senders, with bad
    /// hours, and with hours but no `any`; and said in its words.
    #[test]
    fn a_job_woken_by_any_mail_has_no_sender_and_its_hours() {
        let root = root();
        let mut c = ctx_in(&root, "j2", "room1", Requester::Owner);
        zoned(&c);
        c.conv = c.humans.seat_of(&c.instance).unwrap();
        c.mail_linked = true;
        let t = super::schedule_job_tool();
        let ask = |on_mail: serde_json::Value| {
            json!({"prompt": "draft replies to mail that asks me something", "quiet": true,
                   "news": "a mail that asks me something", "on_mail": on_mail})
        };
        let refused =
            |args: serde_json::Value| format!("{:#}", (t.handler)(&c, &args).unwrap_err());
        assert!(
            refused(ask(json!({"any": true, "from": ["ana@example.org"]})))
                .contains("names no `from`")
        );
        assert!(refused(ask(json!({"any": true, "hours": "20:00-08:00"})))
            .contains("start before the end"));
        assert!(
            refused(ask(json!({"any": true, "hours": "late"}))).contains("start before the end")
        );
        assert!(refused(ask(
            json!({"from": ["ana@example.org"], "hours": "08:00-20:00"})
        ))
        .contains("is for a job woken by `any`"));
        assert!(refused(ask(json!({"any": false}))).contains("one to 5 mail addresses"));
        assert!(
            c.schedules.live(0).unwrap().is_empty(),
            "a refused one was made"
        );
        let out = (t.handler)(&c, &ask(json!({"any": true}))).unwrap();
        // **How soon is the sync's interval** (#2022), not a minute: the one number.
        let m = vilago_core::MAIL_SYNC_EVERY_SECS / 60;
        assert!(
            out.contains(&format!(
                "woken when new mail comes, 8:00 to 20:00, within about {m} minutes"
            )),
            "{out}"
        );
        assert!(!out.contains("a minute"), "{out}");
        let made = Registry::standard().call(
            &c,
            "schedule_job",
            &ask(json!({"any": true, "hours": "9:00-17:30"})),
        );
        assert!(made.is_ok(), "{}", made.text());
        let jobs = c.schedules.live(0).unwrap();
        assert_eq!(jobs.len(), 2);
        let w = |n: usize| jobs[n].on_mail.clone().unwrap();
        assert!(w(0).any && w(0).from.is_empty() && w(0).hours == Some(vilago_core::Hours::MAIL));
        assert_eq!(w(1).hours, vilago_core::Hours::parse("09:00-17:30"));
        let listed = Registry::standard().call(&c, "list_schedules", &json!({}));
        assert!(
            listed.text().contains("when new mail comes, 8:00 to 20:00"),
            "{}",
            listed.text()
        );
    }
}
