//! **The Board's Scheduled Jobs tab** (#965; docs/designs/2026-10-10-board-lld.md
//! §12-13): the person's own scheduled jobs in their seat facts, and Delete
//! and Edit (#1045) from their own seat card.
//!
//! **Seat facts only**, because a status update reaches everyone in the chat:
//! a person's jobs go to their own one-to-ones and never to a group.
//!
//! **Delete is the person's own act.** A tap on their own seat card is them,
//! present -- as their zone report and their Allow are -- so #915's refusal of
//! an unattended request does not arise: a tap is not a turn, and no agent can
//! send one (the card is the harness's, and no tool posts status updates).
//! Only the person who set a job up may delete it, or edit it.

use crate::dc::Context;
use crate::state::State;
use std::path::Path;
use vilago_core::HumanId;
use vilago_home::here::Here;

/// The longest prompt the facts carry, in characters. Every post stays in the
/// chat's log, and the sheet shows the start of a long one. **As long as an
/// edit may save** (#1045), so a prompt the editor opens is all there.
const PROMPT_SHOWN: usize = vilago_core::JOB_PROMPT_MAX;
/// The longest title, in characters, before it is cut with "…".
const TITLE_MAX: usize = 60;
/// **Fires this close together, or closer, carry no `next`** (LLD §13): every
/// facts post is kept for good, and `next` moves at every fire. A job an hour
/// apart or less says how often instead ("every 5 minutes"); one two hours
/// apart costs at most 12 posts a day per seat card. **Its first fire after a
/// longer pause says it** (#1045): the mockups Yuki approved show an
/// every-30-minutes job overnight as "next tomorrow 7:00".
const NEXT_SHOWN_ABOVE: u64 = 3600;

/// A job's title: the first line of what it asks, cut to [`TITLE_MAX`]. A job
/// has no title of its own; asking for one would change `schedule_job`'s
/// schema, and with it every session (`STANDARD_DIGEST`).
pub(crate) fn title_of(prompt: &str) -> String {
    let line = prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("a scheduled job");
    if line.chars().count() <= TITLE_MAX {
        return line.to_string();
    }
    let cut: String = line.chars().take(TITLE_MAX - 1).collect();
    format!("{}…", cut.trim_end())
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max - 1).collect();
    format!("{cut}…")
}

/// When the job next runs, on its person's clock, or `None` when it runs too
/// often to say ([`NEXT_SHOWN_ABOVE`]) or its timing cannot be read.
fn next_of(s: &vilago_core::Schedule, wall: &vilago_core::Wall, now: u64) -> Option<u64> {
    let first = wall.next_run(s, now).ok()??;
    if !s.recurring {
        return Some(first);
    }
    // Asked of `first` alone, so the facts move only when it does, at a fire.
    let after_a_pause = wall
        .next_run(s, first.saturating_sub(NEXT_SHOWN_ABOVE + 1))
        .is_ok_and(|n| n == Some(first));
    match wall.next_run(s, first) {
        Ok(Some(second)) if second.saturating_sub(first) <= NEXT_SHOWN_ABOVE && !after_a_pause => {
            None
        }
        _ => Some(first),
    }
}

/// A group's name, as the seat's account knows it; `None` when that account is
/// not in the group. The board's rows name other chats the same way
/// (`board::rooms_for`), and the facts must be the same whichever path builds
/// them, or every post would differ from the last.
async fn group_name(
    ctx: &Context,
    registry: &vilago_core::Humans,
    conv: &vilago_core::ConvId,
) -> Option<String> {
    match crate::rooms::reach_conv(ctx, registry, conv).await {
        Ok(Some(id)) => crate::dc::chat(ctx, id)
            .await
            .ok()
            .map(|c| c.get_name().to_string()),
        _ => None,
    }
}

/// **The seat's person's live scheduled jobs, as the Scheduled Jobs tab
/// reads them**, oldest first: `{id, title, prompt, when, next, timing,
/// agent, group, here, chat, calls}` (docs/agent-config-wire-format.md).
/// `ctx` is the seat's account. A store that cannot be read gives none, and
/// says so.
///
/// **Which chat each runs in** (#1909; Yuki, 22 Nov): `here` when it runs in
/// the seat's own chat, its agent's one-to-one with its person, where the
/// card is; and `chat`, that chat's name as the card shows it -- the agent's,
/// or the group's, or `null` when the seat's account isn't in the group.
pub(crate) async fn jobs_facts(
    home: &Path,
    ctx: &Context,
    st: &State,
    seat: &vilago_core::InstanceKey,
    now: u64,
) -> Vec<serde_json::Value> {
    let human = &seat.human;
    let live = match vilago_core::Schedules::open(home).and_then(|s| s.live(now)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!(
                "vilago: {}'s scheduled jobs could not be read for their card: {e:#}",
                human.0
            );
            return Vec::new();
        }
    };
    let wall = vilago_core::Zones::open(home).wall_of(human);
    let mut out = Vec::new();
    for s in live.into_iter().filter(|s| &s.created_by == human) {
        // A one-to-one runs on the agent in it; a group by its ring, so only
        // the group is named.
        let (agent, group) = match s.conv.pair() {
            Some((a, b)) => (
                st.registry
                    .instance_by_recorded_address(a)
                    .or_else(|| st.registry.instance_by_recorded_address(b))
                    .map(|i| i.agent.clone()),
                None,
            ),
            None => (None, group_name(ctx, &st.registry, &s.conv).await),
        };
        let chat = match (&agent, &group) {
            (Some(a), _) => Some(st.registry.shown(a)),
            (None, g) => g.clone(),
        };
        // **The job Setup's question makes** (#2019, step 3) is titled by its
        // first line and shown without it, and is the one "Turn it off" is for.
        let replies = s.is_mail_replies();
        out.push(serde_json::json!({
            "id": s.id.0,
            "title": title_of(&s.prompt),
            "prompt": if replies {
                clip(s.prompt.split_once('\n').map_or("", |(_, rest)| rest.trim()), PROMPT_SHOWN)
            } else {
                clip(&s.prompt, PROMPT_SHOWN)
            },
            // **A quiet job** (#1933), what it says only when (its news), and
            // whether mail wakes it: for the Jobs tab and the job's sheet.
            "quiet": s.quiet,
            "says": s.news.as_deref().filter(|_| s.quiet),
            "mail": s.on_mail.is_some(),
            "replies": replies,
            "when": s.when_said(),
            "next": next_of(&s, &wall, now),
            // What the editor opens with, or null for a timing it can't
            // show (#1045).
            "timing": wall.editor_timing(&s),
            "agent": agent.map(|a| a.0),
            "group": group,
            "here": st.registry.is_own_one_to_one(&s.conv, seat),
            "chat": chat,
            // No paused state (Yuki, 2026-10-10): a fire refused while its
            // room was unattended is said in the room, as before.
            "calls": s.may_call,
        }));
    }
    out
}

/// What Delete on the person's own card came to: whether it was deleted, and
/// what to tell them.
pub(crate) fn delete_from_card(
    home: &Path,
    person: &HumanId,
    id: &str,
    now: u64,
) -> (bool, String) {
    let store = match vilago_core::Schedules::open(home) {
        Ok(s) => s,
        Err(e) => return (false, format!("The jobs could not be read: {e:#}.")),
    };
    let live = match store.live(now) {
        Ok(l) => l,
        Err(e) => return (false, format!("The jobs could not be read: {e:#}.")),
    };
    let id = vilago_core::ScheduleId(id.to_string());
    let Some(s) = live.into_iter().find(|s| s.id == id) else {
        return (false, "That job is not scheduled any more.".to_string());
    };
    if &s.created_by != person {
        return (false, "That job is not yours to delete.".to_string());
    }
    match store.delete_by(&id, now, person) {
        Ok(()) => (
            true,
            format!(
                "Deleted \"{}\". It won't run again; a run already going finishes.",
                title_of(&s.prompt)
            ),
        ),
        Err(e) => (false, format!("That job could not be deleted: {e:#}.")),
    }
}

/// What Save on the person's own card came to (#1045): whether it was saved,
/// and what to tell them. `prompt` and `timing` are what the editor sent; one
/// that is as it was is no change.
pub(crate) fn edit_from_card(
    home: &Path,
    person: &HumanId,
    id: &str,
    prompt: Option<String>,
    timing: Option<vilago_core::Timing>,
    now: u64,
) -> (bool, String) {
    let store = match vilago_core::Schedules::open(home) {
        Ok(s) => s,
        Err(e) => {
            return (
                false,
                format!("Not saved: the jobs could not be read: {e:#}."),
            )
        }
    };
    let live = match store.live(now) {
        Ok(l) => l,
        Err(e) => {
            return (
                false,
                format!("Not saved: the jobs could not be read: {e:#}."),
            )
        }
    };
    let id = vilago_core::ScheduleId(id.to_string());
    let Some(s) = live.into_iter().find(|s| s.id == id) else {
        return (
            false,
            if store.deleted(&id).unwrap_or(false) {
                "Not saved: this job was deleted while you were editing it."
            } else {
                "Not saved: this job isn't scheduled any more."
            }
            .to_string(),
        );
    };
    if &s.created_by != person {
        return (
            false,
            "Not saved: that job is not yours to edit.".to_string(),
        );
    }
    let prompt = prompt.filter(|p| *p != s.prompt);
    // **Only what was shown whole is rewritten**: the facts carry the first
    // `PROMPT_SHOWN` characters, and saving those would drop the rest.
    if prompt.is_some() && s.prompt.chars().count() > PROMPT_SHOWN {
        return (
            false,
            "Not saved: what this job does is too long to change here. To change it, ask an \
             agent."
                .to_string(),
        );
    }
    let wall = vilago_core::Zones::open(home).wall_of(person);
    let timing = match timing.filter(|t| Some(t) != wall.editor_timing(&s).as_ref()) {
        None => None,
        Some(t) => match wall.retimed(t, now) {
            Ok(r) => Some(r),
            Err(why) => return (false, format!("Not saved: {why}.")),
        },
    };
    if prompt.is_none() && timing.is_none() {
        return (true, format!("\"{}\" is as it was.", title_of(&s.prompt)));
    }
    match store.edit(&id, person, prompt, timing, now) {
        Ok(after) => (
            true,
            format!(
                "Saved \"{}\": {}.",
                title_of(&after.prompt),
                after.when_said()
            ),
        ),
        Err(e) => (false, format!("Not saved: {e:#}.")),
    }
}

/// **Delete, from the person's own seat card** (#965). Read by
/// `work::on_card_tap` beside the seat's other handlers; a group's card is
/// nobody's seat and never gets here.
pub(crate) fn on_seat_updates<'a>(
    home: &'a Path,
    accounts: &'a crate::accounts::AccountMap,
    st: &'a State,
    account: u32,
    msg: u32,
    seat: &'a vilago_core::InstanceKey,
    items: &'a [serde_json::Value],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>> {
    Box::pin(seat_updates(
        Here::new(home, accounts, st),
        account,
        msg,
        seat,
        items,
    ))
}

async fn seat_updates(
    at: Here<'_>,
    account: u32,
    msg: u32,
    seat: &vilago_core::InstanceKey,
    items: &[serde_json::Value],
) -> anyhow::Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let taps: Vec<&serde_json::Value> = items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| vilago_board::kinds::takes(vilago_board::kinds::Handler::Jobs, p))
        .collect();
    if taps.is_empty() {
        return Ok(());
    }
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let card = crate::dc::MsgId::new(msg);
    // **Their own one-to-one, still** (#807's check): a card forwarded into a
    // group is the same message id with other people reading it.
    if !crate::keycard::still_their_one_to_one(&ctx, st, card, &seat.human).await? {
        eprintln!(
            "vilago: {}'s Board card is not in their one-to-one; its schedule taps are not answered",
            seat.human.0
        );
        return Ok(());
    }
    let mut changed = false;
    for p in taps {
        let kind = p["kind"].as_str().unwrap_or("");
        let request = p["request"].as_str().unwrap_or("");
        let Some(id) = p["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 32)
        else {
            eprintln!(
                "vilago: {}'s Board card sent a {kind} without a job; not answered",
                seat.human.0
            );
            continue;
        };
        if p["v"] != 1 || request.len() != 16 || !request.bytes().all(|b| b.is_ascii_hexdigit()) {
            eprintln!(
                "vilago: {}'s Board card sent a {kind} it cannot have; not answered",
                seat.human.0
            );
            continue;
        }
        let (ok, said) = if kind == "schedule.edit" {
            edit_tap(home, &seat.human, id, p)
        } else {
            delete_from_card(home, &seat.human, id, vilago_core::now())
        };
        changed |= ok;
        crate::cards::post(home, &ctx, card, result_json(request, id, ok, &said), None).await?;
    }
    // **Fresh facts with the answer**: the job leaves the tab, or changes, on
    // every card of its person's, not only this one.
    if changed {
        crate::agentcard::refresh_agent_cards(vilago_home::here::Here::new(home, accounts, st))
            .await?;
    }
    Ok(())
}

/// **One Save from the editor** (#1045): what it changes, read from the tap,
/// then [`edit_from_card`]. A timing this build can't read is refused, not
/// guessed at.
fn edit_tap(home: &Path, person: &HumanId, id: &str, p: &serde_json::Value) -> (bool, String) {
    let prompt = p["prompt"].as_str().map(str::to_string);
    let timing = match p.get("timing").filter(|t| !t.is_null()) {
        None => None,
        Some(t) => match serde_json::from_value::<vilago_core::Timing>(t.clone()) {
            Ok(t) => Some(t),
            Err(_) => {
                return (
                    false,
                    "Not saved: the card sent a timing this build can't read.".to_string(),
                )
            }
        },
    };
    edit_from_card(home, person, id, prompt, timing, vilago_core::now())
}

/// The answer to one Delete or Save (`schedule.result`).
pub(crate) fn result_json(request: &str, id: &str, ok: bool, said: &str) -> serde_json::Value {
    serde_json::json!({"v": 1, "kind": "schedule.result", "request": request, "id": id, "ok": ok, "said": said})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_the_prompts_first_line_cut_to_sixty() {
        assert_eq!(
            title_of("\n  News briefing  \nfrom my feeds"),
            "News briefing"
        );
        let long = "x".repeat(80);
        let t = title_of(&long);
        assert_eq!(t.chars().count(), 60, "{t}");
        assert!(t.ends_with('…'));
        assert_eq!(title_of(""), "a scheduled job");
    }

    fn store(tag: &str) -> (std::path::PathBuf, vilago_core::Schedules) {
        let home = vilago_core::test_support::scratch(tag);
        let s = vilago_core::Schedules::open(&home).unwrap();
        (home, s)
    }

    fn make(s: &vilago_core::Schedules, who: &str, prompt: &str) -> vilago_core::Schedule {
        s.create(
            vilago_core::ConvId("crew".into()),
            "0 9 * * *".into(),
            prompt.into(),
            true,
            HumanId(who.into()),
            None,
            None,
            false,
            1,
        )
        .unwrap()
    }

    /// **Only the person who set a job up deletes it**, only while it is
    /// live, and it says what it did.
    #[test]
    fn delete_from_a_card_is_the_creators_alone() {
        let (home, s) = store("jobs-delete");
        let yukis = make(&s, "yuki", "standup notes");
        let yuki = HumanId("yuki".into());
        let mia = HumanId("mia".into());
        assert_eq!(
            delete_from_card(&home, &mia, &yukis.id.0, 2),
            (false, "That job is not yours to delete.".to_string())
        );
        assert_eq!(s.live(3).unwrap().len(), 1, "still there");
        let (ok, said) = delete_from_card(&home, &yuki, &yukis.id.0, 2);
        assert!(ok, "{said}");
        assert!(
            said.contains("\"standup notes\"") && said.contains("a run already going finishes"),
            "{said}"
        );
        assert!(s.live(3).unwrap().is_empty());
        assert_eq!(
            delete_from_card(&home, &yuki, &yukis.id.0, 4),
            (false, "That job is not scheduled any more.".to_string())
        );
        assert_eq!(
            delete_from_card(&home, &yuki, "s999", 4),
            (false, "That job is not scheduled any more.".to_string())
        );
    }

    /// **Save on the person's own card** (#1045): only their own live job;
    /// what changed is saved and said, the timing the editor opened with is
    /// no change, and a refusal says why, as the sheet shows it.
    #[test]
    fn an_edit_from_the_card_saves_only_the_persons_own_job_and_says_why_not() {
        let home = vilago_core::test_support::scratch("jobs-edit");
        let s = vilago_core::Schedules::open(&home).unwrap();
        let (yuki, mia) = (HumanId("yuki".into()), HumanId("mia".into()));
        let now = 1_790_000_000;
        let make = |prompt: &str| {
            s.create(
                vilago_core::ConvId("c".into()),
                "0 9 * * *".into(),
                prompt.into(),
                true,
                yuki.clone(),
                None,
                None,
                false,
                now,
            )
            .unwrap()
        };
        let yukis = make("Morning news\nthe top 5 headlines");
        let edit = |who: &HumanId, prompt: Option<&str>, timing: Option<vilago_core::Timing>| {
            edit_from_card(
                &home,
                who,
                &yukis.id.0,
                prompt.map(Into::into),
                timing,
                now + 10,
            )
        };
        let timing =
            |v: serde_json::Value| serde_json::from_value::<vilago_core::Timing>(v).unwrap();
        let job = || s.get(&yukis.id).unwrap().unwrap();
        assert_eq!(
            edit(&mia, Some("mine now"), None),
            (
                false,
                "Not saved: that job is not yours to edit.".to_string()
            )
        );

        // What it does.
        let (ok, said) = edit(
            &yuki,
            Some("Morning news\nthe top 5 headlines and the weather"),
            None,
        );
        assert!(ok, "{said}");
        assert_eq!(said, "Saved \"Morning news\": every day at 9:00.");
        assert_eq!(
            job().prompt,
            "Morning news\nthe top 5 headlines and the weather"
        );
        // The timing the editor opened with is no change: the cron stays.
        let shown = vilago_core::Zones::open(&home)
            .wall_of(&yuki)
            .editor_timing(&job())
            .expect("a daily cron is shown");
        assert_eq!(
            edit(&yuki, None, Some(shown)),
            (true, "\"Morning news\" is as it was.".to_string())
        );
        assert_eq!(job().timing, None);
        // A new one.
        let weekdays = timing(serde_json::json!({"kind": "repeat",
            "repeat": {"rule": {"type": "weekly", "every": 1,
                "days": ["mon", "tue", "wed", "thu", "fri"]}},
            "times": ["07:30"], "from": "2026-09-21"}));
        let (ok, said) = edit(&yuki, None, Some(weekdays.clone()));
        assert!(ok, "{said}");
        assert_eq!(
            said,
            "Saved \"Morning news\": Every week on Mon, Tue, Wed, Thu and Fri at 7:30."
        );
        assert_eq!(job().timing, Some(weekdays));

        // Refusals, said as the sheet shows them.
        let seven = timing(serde_json::json!({"kind": "repeat",
            "repeat": {"rule": {"type": "daily", "every": 1}},
            "times": ["01:00", "02:00", "03:00", "04:00", "05:00", "06:00", "07:00"],
            "from": "2026-09-21"}));
        assert_eq!(
            edit(&yuki, None, Some(seven)).1,
            "Not saved: a job runs at 1 to 6 times a day, not 7."
        );
        let past = timing(serde_json::json!({"kind": "once", "day": "2026-01-01", "at": "08:30"}));
        assert_eq!(
            edit(&yuki, None, Some(past)).1,
            "Not saved: that time has passed."
        );
        assert_eq!(
            edit(&yuki, Some(" "), None).1,
            "Not saved: what it does can't be empty."
        );
        assert_eq!(
            edit_tap(
                &home,
                &yuki,
                &yukis.id.0,
                &serde_json::json!({"timing": {"kind": "weekly"}})
            )
            .1,
            "Not saved: the card sent a timing this build can't read."
        );

        // A prompt longer than the card is sent isn't rewritten from it.
        let long = make(&"x".repeat(PROMPT_SHOWN + 1));
        let (ok, said) = edit_from_card(
            &home,
            &yuki,
            &long.id.0,
            Some("short".into()),
            None,
            now + 10,
        );
        assert!(!ok);
        assert!(said.contains("too long to change here"), "{said}");

        s.delete_by(&yukis.id, now + 30, &yuki).unwrap();
        assert_eq!(
            edit(&yuki, Some("again"), None),
            (
                false,
                "Not saved: this job was deleted while you were editing it.".to_string()
            )
        );
    }

    /// **`next` is left out for a job an hour apart or less** (LLD §13), and
    /// kept for one further apart; a one-shot's is its time.
    #[test]
    fn next_is_said_only_for_jobs_more_than_an_hour_apart() {
        let wall = vilago_core::Wall::Machine;
        let job = |cron: &str, recurring: bool, fire_at: Option<u64>| vilago_core::Schedule {
            id: vilago_core::ScheduleId("s1".into()),
            conv: vilago_core::ConvId("c".into()),
            cron: cron.into(),
            prompt: "p".into(),
            recurring,
            created_at: 0,
            created_by: HumanId("yuki".into()),
            expires_at: None,
            fire_at,
            last_fired: None,
            told_refused: false,
            quiet: false,
            news: None,
            last_note: None,
            last_told: None,
            failing_since: None,
            failing_said: None,
            ended: None,
            on_mail: None,
            mail_seen: Vec::new(),
            mail_baseline: None,
            mail_woke_at: None,
            may_call: false,
            reduced: false,
            envoy: None,
            visitor: None,
            timing: None,
            edited_at: None,
            agent: None,
        };
        let now = 1_790_000_000;
        assert_eq!(next_of(&job("*/5 * * * *", true, None), &wall, now), None);
        assert_eq!(
            next_of(&job("0 * * * *", true, None), &wall, now),
            None,
            "exactly hourly"
        );
        assert!(next_of(&job("0 */2 * * *", true, None), &wall, now).is_some());
        assert!(next_of(&job("0 9 * * *", true, None), &wall, now).is_some());
        assert_eq!(
            next_of(&job("0 9 * * *", false, Some(now + 60)), &wall, now),
            Some(now + 60)
        );
    }

    /// **A timed job's words and next are its timing's** (#1045), and its
    /// next is said whenever it is more than an hour off: the mockups show
    /// an every-30-minutes job overnight as "next tomorrow 7:00".
    #[test]
    fn a_timed_jobs_next_is_its_timings() {
        use chrono::TimeZone as _;
        let la = vilago_core::parse_zone("America/Los_Angeles").unwrap();
        let wall = vilago_core::Wall::Person(la);
        let at = |d: u32, h: u32, m: u32| {
            la.with_ymd_and_hms(2026, 10, d, h, m, 0)
                .unwrap()
                .timestamp() as u64
        };
        let job = vilago_core::Schedule {
            id: vilago_core::ScheduleId("s1".into()),
            conv: vilago_core::ConvId("c".into()),
            cron: "0 9 * * *".into(),
            prompt: "p".into(),
            recurring: true,
            created_at: 0,
            created_by: HumanId("yuki".into()),
            expires_at: None,
            fire_at: None,
            last_fired: None,
            told_refused: false,
            quiet: false,
            news: None,
            last_note: None,
            last_told: None,
            failing_since: None,
            failing_said: None,
            ended: None,
            on_mail: None,
            mail_seen: Vec::new(),
            mail_baseline: None,
            mail_woke_at: None,
            may_call: false,
            reduced: false,
            envoy: None,
            visitor: None,
            timing: Some(vilago_core::Timing::Hourly {
                every_min: 30,
                between: Some(vilago_core::Between {
                    from: "07:00".into(),
                    to: "22:00".into(),
                }),
                until: None,
            }),
            edited_at: None,
            agent: None,
        };
        assert_eq!(job.when_said(), "Every 30 minutes, between 7:00 and 22:00");
        assert_eq!(
            next_of(&job, &wall, at(30, 12, 0)),
            None,
            "every 30 minutes"
        );
        assert_eq!(
            next_of(&job, &wall, at(30, 21, 45)),
            Some(at(30, 22, 0)),
            "the day's last"
        );
        assert_eq!(
            next_of(&job, &wall, at(30, 22, 30)),
            Some(at(31, 7, 0)),
            "tomorrow 7:00"
        );
        assert_eq!(
            next_of(&job, &wall, at(31, 6, 10)),
            Some(at(31, 7, 0)),
            "until it runs, not until it is an hour off"
        );
        assert_eq!(
            next_of(&job, &wall, at(31, 7, 10)),
            None,
            "then every 30 minutes"
        );
    }
}

/// **Delete, from the person's own seat card, end to end** (#965): a real
/// card tap through `work::on_card_tap`.
#[cfg(test)]
mod end_to_end {
    use crate::approvals::deciding::answers_of_kind;
    use crate::hermetic::Install;
    use crate::keycard::end_to_end::{a_nonce, on_seat, seat_card};
    use vilago_core::{ConvId, HumanId};

    /// **Which chat each job is in** (#1909; Yuki, 22 Nov): on Yuki's card in
    /// his one-to-one with j1, a job there is `here`, one in his one-to-one
    /// with j2 and one in his group Family aren't, and each names its chat as
    /// the card shows it. On j2's card, it's j2's that is `here`.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_seat_facts_say_which_chat_each_job_is_in() {
        let i = Install::new("jobs-here", &[("yuki", &["j1", "j2"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let (j1, ctx1) = i.agent("j1");
        let (j2, ctx2) = i.agent("j2");
        // Family, which j1's account knows once a message there reached it.
        let family = i.group("yuki", "Family", &["j1"]).await;
        i.says("yuki", family, "hello").await;
        i.deliver().await;
        let grpid = crate::dc::chat(i.person("yuki"), family)
            .await
            .unwrap()
            .grpid;
        let now = vilago_core::now();
        let store = vilago_core::Schedules::open(&i.home).unwrap();
        let make = |conv: ConvId, prompt: &str| {
            store
                .create(
                    conv,
                    "0 9 * * *".into(),
                    prompt.into(),
                    true,
                    HumanId("yuki".into()),
                    None,
                    None,
                    false,
                    now,
                )
                .unwrap()
                .id
                .0
        };
        let with_j1 = make(
            crate::rooms::seat_of(&i.st.registry, &j1.key()).unwrap(),
            "With j1",
        );
        let with_j2 = make(
            crate::rooms::seat_of(&i.st.registry, &j2.key()).unwrap(),
            "With j2",
        );
        let in_family = make(ConvId(grpid), "In Family");
        let cfg = crate::providers::load_config(&i.home).unwrap();
        for (seat, ctx, here) in [(&j1, &ctx1, &with_j1), (&j2, &ctx2, &with_j2)] {
            let f = crate::agentcard::seat_facts(&i.home, &cfg, &i.st, &seat.key(), ctx)
                .await
                .unwrap();
            let name = |agent: &str| {
                f["agents"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|a| a["agent"] == agent)
                    .map(|a| a["name"].clone())
                    .unwrap()
            };
            let jobs = f["jobs"].as_array().unwrap();
            let job = |id: &str| jobs.iter().find(|j| j["id"] == id).cloned().unwrap();
            for id in [&with_j1, &with_j2, &in_family] {
                assert_eq!(job(id)["here"], id == here, "{}: {id}", seat.agent.0);
            }
            assert_eq!(job(&with_j1)["chat"], name("j1"), "{}", seat.agent.0);
            assert_eq!(job(&with_j2)["chat"], name("j2"), "{}", seat.agent.0);
            if seat.agent.0 == "j1" {
                // j1's account is in Family; j2's isn't, so its card has no
                // name for it, as it has no `group`.
                assert_eq!(job(&in_family)["chat"], "Family");
                assert_eq!(job(&in_family)["group"], "Family");
            } else {
                assert_eq!(job(&in_family)["chat"], serde_json::Value::Null);
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_seat_facts_carry_the_persons_jobs_and_delete_takes_only_theirs() {
        let i = Install::new("jobs-seat", &[("yuki", &["j1"]), ("mia", &["m3"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let (j1, ctx) = i.agent("j1");
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &j1.key(), &[])
            .await
            .unwrap();
        i.deliver().await;
        let (account, msg) = seat_card(&i, "yuki");
        let now = vilago_core::now();
        let store = vilago_core::Schedules::open(&i.home).unwrap();
        let yukis_chat = crate::rooms::seat_of(&i.st.registry, &j1.key()).unwrap();
        let yukis = store
            .create(
                yukis_chat,
                "0 9 * * *".into(),
                "News briefing\nfrom my feeds".into(),
                true,
                HumanId("yuki".into()),
                None,
                None,
                true,
                now,
            )
            .unwrap();
        let mias = store
            .create(
                ConvId("crew".into()),
                "0 8 * * *".into(),
                "Mia's standup".into(),
                true,
                HumanId("mia".into()),
                None,
                None,
                false,
                now,
            )
            .unwrap();

        // Yuki's facts carry his job, and not Mia's.
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let f = crate::agentcard::seat_facts(&i.home, &cfg, &i.st, &j1.key(), &ctx)
            .await
            .unwrap();
        let jobs = f["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 1, "{jobs:?}");
        let j = &jobs[0];
        assert_eq!(j["id"], yukis.id.0.as_str());
        assert_eq!(j["title"], "News briefing");
        assert_eq!(j["when"], "every day at 9:00");
        assert_eq!(j["agent"], "j1");
        assert_eq!(j["group"], serde_json::Value::Null);
        assert_eq!(j["calls"], true);
        assert!(j.get("paused").is_none(), "no paused state: {j}");
        assert!(j["next"].as_u64().is_some_and(|n| n > now), "{j}");
        assert_eq!(j["timing"]["kind"], "repeat", "a daily cron is shown: {j}");

        // Mia's, from Yuki's card: refused, and it stays.
        let tap = |id: &str| serde_json::json!({"v": 1, "kind": "schedule.delete", "request": a_nonce(), "id": id});
        on_seat(&i, account, msg, tap(&mias.id.0)).await;
        let said = answers_of_kind(&i, account, msg, "schedule.result").await;
        let last = said.last().expect("an answer");
        assert_eq!(last["ok"], false, "{last}");
        assert_eq!(last["said"], "That job is not yours to delete.");
        assert_eq!(store.live(vilago_core::now()).unwrap().len(), 2);

        // His own, edited (#1045): saved, said, and the facts that follow say
        // what it does and when, as he set it.
        let edit = serde_json::json!({"v": 1, "kind": "schedule.edit", "request": a_nonce(),
            "id": yukis.id.0, "prompt": "News briefing\nfrom my feeds, and the weather",
            "timing": {"kind": "repeat", "repeat": {"rule": {"type": "weekly", "every": 1,
                "days": ["mon", "tue", "wed", "thu", "fri"]}}, "times": ["07:00"],
                "from": "2026-10-30"}});
        on_seat(&i, account, msg, edit).await;
        let said = answers_of_kind(&i, account, msg, "schedule.result").await;
        let last = said.last().expect("an answer");
        assert_eq!(last["ok"], true, "{last}");
        assert_eq!(
            last["said"],
            "Saved \"News briefing\": Every week on Mon, Tue, Wed, Thu and Fri at 7:00."
        );
        let facts = answers_of_kind(&i, account, msg, "agentconfig.facts").await;
        let j = &facts.last().expect("facts after the edit")["jobs"][0];
        assert_eq!(
            j["when"],
            "Every week on Mon, Tue, Wed, Thu and Fri at 7:00"
        );
        assert_eq!(j["prompt"], "News briefing\nfrom my feeds, and the weather");
        assert_eq!(j["timing"]["times"], serde_json::json!(["07:00"]));

        // His own: deleted, said, and the facts that follow have no jobs.
        on_seat(&i, account, msg, tap(&yukis.id.0)).await;
        let said = answers_of_kind(&i, account, msg, "schedule.result").await;
        let last = said.last().expect("an answer");
        assert_eq!(last["ok"], true, "{last}");
        assert_eq!(last["id"], yukis.id.0.as_str());
        let live = store.live(vilago_core::now()).unwrap();
        assert_eq!(live.len(), 1, "only Mia's is left");
        assert_eq!(live[0].id, mias.id);
        let facts = answers_of_kind(&i, account, msg, "agentconfig.facts").await;
        assert_eq!(
            facts.last().expect("facts after the delete")["jobs"],
            serde_json::json!([]),
            "the job left the tab"
        );
    }
}
