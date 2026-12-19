//! **The Board's Watching tab** (#1987, step 6; docs/designs/2026-11-24-the-observer.md
//! §1, §6, §7): the person's watches on their own seat card, with pause,
//! resume, stop, the standing instruction and the corrections, and the day's
//! counts, close calls and every skipped message.
//!
//! **Seat card only.** A watch is private: its group's name and the person's
//! words about it go in the seat facts (`watching`), which are posted to
//! their one-to-ones and never to a group's card. A tap is taken only from a
//! seat card that is still in the person's own one-to-one
//! ([`crate::keycard::still_their_one_to_one`]), for their own watch; a group's
//! card is nobody's seat, and its taps are said and not answered.
//!
//! **Every act is the watch store's own** (`pause`, `resume`, `stop`, `change`,
//! `undo_correction`), so it is kept in `watches.jsonl` as a chat one is. And
//! the watching agent is told in its one-to-one by the harness's line
//! ([`crate::observing::keep_in`]), so its next turn knows. **Nothing is ever
//! posted in the group**, by any tap here.
//!
//! **Starting stays in the one-to-one,** with the agent: the tab says how.
//!
//! **What changes with every batch isn't in the facts.** Every facts post is
//! kept for good in the chat, and a busy group's counts and the judge's note
//! change every few minutes, so the facts carry only what a person sets (the
//! instruction, the corrections, the state), and the day (`watch.day`) and the
//! full list of skipped messages (`watch.skipped`) are asked for by the card
//! and answered to it.

use crate::state::State;
use serde_json::{json, Value};
use std::path::Path;
use vilago_core::observe;
use vilago_core::watches::{State as WatchState, Watch, WatchId, Watches};
use vilago_core::{HumanId, InstanceKey};
use vilago_home::here::Here;

/// **How many skipped messages one answer lists**; the card asks for the next
/// page by how many it has.
pub(crate) const SKIPPED_PAGE: usize = 100;
/// **How many ended watches the tab still shows**, newest first, for as long as
/// a skipped message's words are kept.
const ENDED_SHOWN: usize = 5;

/// **A person's own watches**, live ones first, then those that ended within
/// [`observe::RETAIN_QUOTES_SECS`].
fn watches_of(home: &Path, person: &HumanId, now: u64) -> Vec<Watch> {
    let all = match Watches::open(home).and_then(|s| s.all()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!(
                "vilago: {}'s watches could not be read for their card: {e:#}",
                person.0
            );
            return Vec::new();
        }
    };
    let mine = all.into_iter().filter(|w| &w.human == person);
    let (live, mut ended): (Vec<Watch>, Vec<Watch>) = mine.partition(Watch::is_live);
    ended.retain(|w| {
        w.ended
            .as_ref()
            .is_some_and(|e| now.saturating_sub(e.at) <= observe::RETAIN_QUOTES_SECS)
    });
    ended.sort_by_key(|w| std::cmp::Reverse(w.ended.as_ref().map_or(0, |e| e.at)));
    ended.truncate(ENDED_SHOWN);
    live.into_iter().chain(ended).collect()
}

/// **The person's watches, as the seat facts carry them** (`watching`):
/// `{id, group, agent, agent_name, state, why, instruction, directly,
/// corrections, used, kept}`, where `state` is `on`, `paused` or `stopped`,
/// `why` says why it is paused or stopped, and each correction is `{id, kind,
/// rule, example}`. **Only what a person sets,** so a facts post changes when
/// they do, not with every batch.
pub(crate) fn facts(home: &Path, st: &State, seat: &InstanceKey, now: u64) -> Vec<Value> {
    watches_of(home, &seat.human, now)
        .into_iter()
        .map(|w| {
            let (state, why) = match (&w.ended, w.state) {
                (Some(e), _) => ("stopped", Some(e.why.clone())),
                (None, WatchState::Paused) => ("paused", w.paused_why.clone()),
                (None, WatchState::On) => ("on", None),
            };
            json!({
                "id": w.id.0,
                "group": w.name,
                "agent": w.agent.0,
                "agent_name": st.registry.shown(&w.agent),
                "state": state,
                "why": why,
                "instruction": w.instruction,
                "directly": w.directly,
                "corrections": w.corrections.iter().map(|c| json!({
                    "id": c.id, "kind": c.kind, "rule": c.rule, "example": c.example,
                })).collect::<Vec<_>>(),
                "used": w.corrections.len().min(observe::CORRECTIONS_SHOWN),
                "kept": w.corrections.len(),
            })
        })
        .collect()
}

/// The person's clock: the day a time falls in, and a time of day.
struct Clock {
    wall: vilago_core::Wall,
}

impl Clock {
    fn of(home: &Path, person: &HumanId) -> Self {
        Clock {
            wall: vilago_core::Zones::open(home).wall_of(person),
        }
    }
    fn day(&self, at: u64) -> String {
        self.wall.format(at, "%Y-%m-%d")
    }
    fn time(&self, at: u64) -> String {
        self.wall.format(at, "%-I:%M %P")
    }
    fn stamp(&self, at: u64) -> String {
        self.wall.format(at, "%a %-d %b, %-I:%M %P")
    }
}

/// One message's record as the card shows it: **text only**, whatever it
/// says. Its words are other people's.
fn shown_json(s: &observe::Shown, when: String) -> Value {
    json!({
        "at": s.at, "when": when, "who": s.who, "tag": s.tag,
        "quote": s.quote, "reason": s.reason,
    })
}

/// **The day for each of the person's live watches** (`watch.day`'s answer):
/// the counts and the close calls from [`observe::day_facts`], the one list
/// `digest` is written from, with what wasn't read and what couldn't be seen,
/// and the judge's note while it is fresh. No model is asked.
pub(crate) fn day_json(home: &Path, st: &State, person: &HumanId, now: u64) -> Vec<Value> {
    let clock = Clock::of(home, person);
    let day = clock.day(now);
    let recs = observe::Records::open(home)
        .and_then(|r| r.all())
        .unwrap_or_default();
    watches_of(home, person, now)
        .into_iter()
        .filter(Watch::is_live)
        .map(|w| {
            let (seen, unseen) = vilago_tools::watch_record(home, &st.registry, &w);
            let d = observe::day_facts(&w, &day, &seen, &unseen, &recs, &|at| clock.day(at));
            let close: Vec<Value> = d
                .close
                .iter()
                .take(observe::DIGEST_CLOSE_SHOWN)
                .map(|s| shown_json(s, clock.time(s.at)))
                .collect();
            json!({
                "id": w.id.0,
                "day": d.day,
                "read": d.read,
                "told": d.told,
                "close": d.close.len(),
                "skipped": d.skipped.len(),
                "tags": d.tags.iter().map(|(t, n)| json!([t, n])).collect::<Vec<_>>(),
                "unread": d.unread,
                "cant": d.cant,
                "close_calls": close,
                "note": w.fresh_note(now),
            })
        })
        .collect()
}

/// **Every message a watch skipped, newest first** (`watch.skipped`'s answer):
/// `from` of them already shown, [`SKIPPED_PAGE`] more, with their tag. The
/// words of those older than [`observe::RETAIN_QUOTES_SECS`] are gone, and
/// those are counted, not listed (`older`). `more` is how many newer-than-that
/// are still to list.
pub(crate) fn skipped_json(home: &Path, w: &Watch, from: usize, now: u64) -> Value {
    let clock = Clock::of(home, &w.human);
    let recs = observe::Records::open(home)
        .and_then(|r| r.all())
        .unwrap_or_default();
    let mut kept: Vec<observe::Shown> = Vec::new();
    let mut older = 0usize;
    for r in &recs {
        if let observe::Rec::Verdict {
            watch,
            msg,
            who,
            quote,
            score: 0,
            tag,
            reason,
            at,
            ..
        } = r
        {
            if watch != &w.id {
                continue;
            }
            if now.saturating_sub(*at) > observe::RETAIN_QUOTES_SECS {
                older += 1;
            } else {
                kept.push(observe::Shown {
                    msg: *msg,
                    at: *at,
                    who: who.clone(),
                    quote: quote.clone(),
                    score: 0,
                    tag: tag.clone(),
                    reason: reason.clone(),
                });
            }
        }
    }
    kept.sort_by_key(|s| std::cmp::Reverse((s.at, s.msg)));
    let total = kept.len();
    let items: Vec<Value> = kept
        .iter()
        .skip(from)
        .take(SKIPPED_PAGE)
        .map(|s| shown_json(s, clock.stamp(s.at)))
        .collect();
    json!({
        "items": items,
        "from": from,
        "more": total.saturating_sub(from + SKIPPED_PAGE),
        "total": total,
        "older": older,
    })
}

// ---- the card's taps

/// **The tab's taps on the person's own seat card** (#1987, step 6). Read by
/// `card_taps` beside the seat's other handlers; a group's card is nobody's
/// seat and never gets here.
pub(crate) fn on_seat_updates<'a>(
    home: &'a Path,
    accounts: &'a crate::accounts::AccountMap,
    st: &'a State,
    account: u32,
    msg: u32,
    seat: &'a InstanceKey,
    items: &'a [Value],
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
    seat: &InstanceKey,
    items: &[Value],
) -> anyhow::Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let taps: Vec<&Value> = items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| vilago_board::kinds::takes(vilago_board::kinds::Handler::Watching, p))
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
            "vilago: {}'s Board card is not in their one-to-one; its watching taps are not answered",
            seat.human.0
        );
        return Ok(());
    }
    let mut changed = false;
    for p in taps {
        let kind = p["kind"].as_str().unwrap_or("");
        let request = p["request"].as_str().unwrap_or("");
        if p["v"] != 1 || request.len() != 16 || !request.bytes().all(|b| b.is_ascii_hexdigit()) {
            eprintln!(
                "vilago: {}'s Board card sent a {kind} it cannot have; not answered",
                seat.human.0
            );
            continue;
        }
        let now = vilago_core::now();
        if kind == "watch.day" {
            let days = day_json(home, st, &seat.human, now);
            let said = json!({"v": 1, "kind": "watch.day.result", "request": request,
                "ok": true, "days": days});
            crate::cards::post(home, &ctx, card, said, None).await?;
            continue;
        }
        let Some(id) = p["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 32)
        else {
            eprintln!(
                "vilago: {}'s Board card sent a {kind} without a watch; not answered",
                seat.human.0
            );
            continue;
        };
        if kind == "watch.skipped" {
            let said = match own_watch(home, &seat.human, id) {
                Ok(w) => {
                    let from = p["from"].as_u64().unwrap_or(0).min(1_000_000) as usize;
                    let mut r = skipped_json(home, &w, from, now);
                    r["v"] = json!(1);
                    r["kind"] = json!("watch.skipped.result");
                    r["request"] = json!(request);
                    r["id"] = json!(id);
                    r["ok"] = json!(true);
                    r
                }
                Err(why) => json!({"v": 1, "kind": "watch.skipped.result", "request": request,
                    "id": id, "ok": false, "said": why}),
            };
            crate::cards::post(home, &ctx, card, said, None).await?;
            continue;
        }
        let (ok, said) = act(home, st, &seat.human, id, kind, p, now);
        changed |= ok;
        crate::cards::post(
            home,
            &ctx,
            card,
            json!({"v": 1, "kind": "watch.result", "request": request, "id": id,
                "ok": ok, "said": said}),
            None,
        )
        .await?;
    }
    // **Fresh facts with the answer**: the watch changes on every card of its
    // person's, not only this one.
    if changed {
        crate::agentcard::refresh_agent_cards(Here::new(home, accounts, st)).await?;
    }
    Ok(())
}

/// **The person's own watch by its id**, or why not. Another person's is
/// "not yours"; an unknown one is "not there".
fn own_watch(home: &Path, person: &HumanId, id: &str) -> Result<Watch, String> {
    match Watches::open(home).and_then(|s| s.get(&WatchId(id.to_string()))) {
        Ok(Some(w)) if &w.human == person => Ok(w),
        Ok(Some(_)) => Err("That watch is not yours.".to_string()),
        Ok(None) => Err("That watch isn't there any more.".to_string()),
        Err(e) => Err(format!("The watches couldn't be read just now: {e:#}.")),
    }
}

/// **One switch or edit from the tab**, through the store's own acts: `(done,
/// what to say)`. A change that took is written in the watching agent's
/// one-to-one as the harness's line.
pub(crate) fn act(
    home: &Path,
    st: &State,
    person: &HumanId,
    id: &str,
    kind: &str,
    p: &Value,
    now: u64,
) -> (bool, String) {
    let w = match own_watch(home, person, id) {
        Ok(w) => w,
        Err(why) => return (false, why),
    };
    let store = match Watches::open(home) {
        Ok(s) => s,
        Err(e) => {
            return (
                false,
                format!("The watches couldn't be opened just now: {e:#}."),
            )
        }
    };
    let wid = &w.id;
    let name = vilago_core::text::one_line(&w.name, observe::GROUP_CHARS);
    let who = st
        .registry
        .humans
        .iter()
        .find(|h| h.id == w.human)
        .map_or_else(|| w.human.0.clone(), |h| h.display.clone());
    // What was done, and the harness's line for the agent.
    let (said, line): (String, String) = match kind {
        "watch.pause" => match store.pause(wid, "you paused it", now) {
            Ok(true) => (
                format!("Paused. Nothing is read in {name} while it's paused."),
                format!("{who} paused the {name} watch in the Vilago app."),
            ),
            Ok(false) => return (false, format!("{name} is paused already, or has ended.")),
            Err(e) => return (false, format!("Not paused: {e:#}.")),
        },
        "watch.resume" => match store.resume(wid, now) {
            Ok(true) => (
                format!("Watching {name} again, from now."),
                format!("{who} resumed the {name} watch in the Vilago app."),
            ),
            Ok(false) => return (false, format!("{name} isn't paused.")),
            Err(e) => return (false, format!("Not resumed: {e:#}.")),
        },
        "watch.stop" => match store.stop(wid, "you stopped it", now) {
            Ok(true) => (
                format!("Stopped. Nothing was posted in {name}."),
                format!(
                    "{who} stopped the {name} watch in the Vilago app. Nothing was posted in the group."
                ),
            ),
            Ok(false) => return (false, format!("{name} has ended already.")),
            Err(e) => return (false, format!("Not stopped: {e:#}.")),
        },
        "watch.change" => {
            let words = p["instruction"].as_str().unwrap_or("").trim();
            if words.is_empty() {
                return (
                    false,
                    "Not saved: say what to tell you, in your words.".into(),
                );
            }
            match store.change(wid, Some(words), None, now) {
                Ok(true) => (
                    format!("Saved. For {name} I now tell you: {words}"),
                    format!(
                        "{who} changed what the {name} watch tells them, in the Vilago app. It now \
                         reads: {}",
                        vilago_core::text::one_line(
                            words,
                            vilago_core::watches::MAX_INSTRUCTION_CHARS
                        )
                    ),
                ),
                Ok(false) => return (false, "That is what it already says.".into()),
                Err(e) => return (false, format!("Not saved: {e}.")),
            }
        }
        "watch.undo" => {
            let Some(which) = p["correction"].as_u64() else {
                return (false, "Not deleted: the card named no correction.".into());
            };
            match store.undo_correction(wid, which, now) {
                Ok(Some(c)) => (
                    format!("Deleted: {}", c.rule),
                    format!(
                        "{who} deleted a correction on the {name} watch, in the Vilago app: {}. It is \
                         no longer given to the judge.",
                        c.rule
                    ),
                ),
                Ok(None) => return (false, "That correction isn't there any more.".into()),
                Err(e) => return (false, format!("Not deleted: {e:#}.")),
            }
        }
        _ => return (false, "That isn't something Watching does.".into()),
    };
    // **The watching agent's one-to-one**, one harness line, so its next turn
    // knows (the step 2 path an alert is kept by). Never the group.
    if let Some(seat) = st.registry.seat_of(&InstanceKey {
        human: w.human.clone(),
        agent: w.agent.clone(),
    }) {
        if let Err(e) = crate::observing::keep_in(home, &seat, &line) {
            eprintln!(
                "vilago: a Board act on {}'s watch wasn't kept in their one-to-one: {e:#}",
                w.human.0
            );
        }
    }
    (true, said)
}

/// **The Watching tab, end to end** (#1987, step 6): the facts a seat card is
/// posted, a real tap through `work::on_card_tap`, the watch store's own acts,
/// the harness's line in the watching agent's one-to-one, and nothing in the
/// group.
#[cfg(test)]
mod end_to_end {
    use super::*;
    use crate::approvals::deciding::answers_of_kind;
    use crate::hermetic::Install;
    use crate::keycard::end_to_end::{a_nonce, on_seat, seat_card};
    use vilago_core::observe::{Rec, Records};
    use vilago_core::{AgentId, ConvId};

    /// A home with Yuki (agent j1, in a real group Family) and Mia, and the card
    /// Yuki's seat is posted. Made-up names and words throughout.
    struct Home {
        i: Install,
        family: ConvId,
        chat: crate::dc::ChatId,
        account: u32,
        msg: u32,
    }

    async fn home(tag: &str) -> Home {
        let i = Install::new(tag, &[("yuki", &["j1"]), ("mia", &["m3"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let chat = i.group("yuki", "Family", &["j1"]).await;
        i.says("yuki", chat, "hello family").await;
        i.deliver().await;
        let family = ConvId(crate::dc::chat(i.person("yuki"), chat).await.unwrap().grpid);
        let (j1, _) = i.agent("j1");
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &j1.key(), &[])
            .await
            .unwrap();
        i.deliver().await;
        let (account, msg) = seat_card(&i, "yuki");
        Home {
            i,
            family,
            chat,
            account,
            msg,
        }
    }

    fn start(h: &Home, person: &str, agent: &str, words: &str) -> Watch {
        Watches::open(&h.i.home)
            .unwrap()
            .start(
                &HumanId(person.into()),
                &AgentId(agent.into()),
                &h.family,
                "Family",
                words,
                0,
                vilago_core::now(),
            )
            .unwrap()
    }

    fn tap(kind: &str, id: &str) -> Value {
        json!({"v": 1, "kind": kind, "request": a_nonce(), "id": id})
    }

    /// The one-to-one's last harness line, and how many lines it holds.
    fn last_harness_line(h: &Home) -> (usize, Option<String>) {
        let (j1, _) = h.i.agent("j1");
        let seat = h.i.st.registry.seat_of(&j1.key()).unwrap();
        let events = vilago_core::Timeline::open(&h.i.home, &seat)
            .unwrap()
            .tail(500)
            .unwrap();
        let said: Vec<String> = events
            .iter()
            .filter(|e| matches!(e.actor, vilago_core::Actor::Harness))
            .filter_map(|e| match &e.kind {
                vilago_core::EventKind::Said { parts, .. } => parts.iter().find_map(|p| match p {
                    vilago_core::event::Part::Text { text, .. } => Some(text.clone()),
                    _ => None,
                }),
                _ => None,
            })
            .collect();
        (said.len(), said.last().cloned())
    }

    /// What the group holds: its timeline's records and its chat's messages.
    async fn group_holds(h: &Home) -> (usize, usize) {
        let events = vilago_core::Timeline::open(&h.i.home, &h.family)
            .unwrap()
            .tail(5_000)
            .unwrap()
            .len();
        (events, h.i.texts("yuki", h.chat).await.len())
    }

    /// The last `watch.result` the card was answered.
    async fn last_result(h: &Home) -> Value {
        let all = answers_of_kind(&h.i, h.account, h.msg, "watch.result").await;
        all.last().cloned().expect("an answer")
    }

    fn verdict(w: &Watch, msg: u64, score: u8, tag: &str, quote: &str, at: u64) -> Rec {
        Rec::Verdict {
            watch: w.id.clone(),
            msg,
            who: "Ana".into(),
            quote: quote.into(),
            score,
            tag: tag.into(),
            reason: "made up".into(),
            model: "m".into(),
            at,
        }
    }

    /// **The seat facts carry the person's own watches, and only what they
    /// set** (#1987): the group, the agent, its state and why, the
    /// instruction, the corrections and how many are used and kept; another
    /// person's watch isn't there, and nothing a batch changes (counts, the
    /// judge's note) is.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_seat_facts_carry_the_persons_watches_and_nothing_a_batch_changes() {
        let h = home("watching-facts").await;
        let w = start(&h, "yuki", "j1", "tell me when they settle on a date");
        let mia = Watches::open(&h.i.home)
            .unwrap()
            .start(
                &HumanId("mia".into()),
                &AgentId("m3".into()),
                &ConvId("g-other".into()),
                "Mia's club",
                "tell me about the fees",
                0,
                1,
            )
            .unwrap();
        let store = Watches::open(&h.i.home).unwrap();
        for n in 0..13 {
            store
                .correct(&w.id, "too_much", &format!("rule {n}"), Some("a quote"), 5)
                .unwrap();
        }
        store.note(&w.id, "they are choosing a day", 6).unwrap();
        let (j1, _) = h.i.agent("j1");
        let f = facts(&h.i.home, &h.i.st, &j1.key(), vilago_core::now());
        assert_eq!(f.len(), 1, "only Yuki's: {f:?}");
        let f = &f[0];
        assert_eq!(f["id"], w.id.0.as_str());
        assert_eq!(f["group"], "Family");
        assert_eq!(f["agent"], "j1");
        assert_eq!(f["state"], "on");
        assert_eq!(f["instruction"], "tell me when they settle on a date");
        assert_eq!(
            (f["used"].clone(), f["kept"].clone()),
            (12.into(), 13.into())
        );
        assert_eq!(f["corrections"].as_array().unwrap().len(), 13);
        assert!(!f.to_string().contains("Mia's club"), "{f}");
        assert!(
            !f.to_string().contains("choosing a day"),
            "the note changes with every batch: {f}"
        );
        // Paused and stopped say why.
        store.pause(&w.id, "you paused it", 7).unwrap();
        let f = facts(&h.i.home, &h.i.st, &j1.key(), vilago_core::now());
        assert_eq!(
            (f[0]["state"].clone(), f[0]["why"].clone()),
            ("paused".into(), "you paused it".into())
        );
        store
            .stop(&w.id, "you stopped it", vilago_core::now())
            .unwrap();
        let f = facts(&h.i.home, &h.i.st, &j1.key(), vilago_core::now());
        assert_eq!(
            (f[0]["state"].clone(), f[0]["why"].clone()),
            ("stopped".into(), "you stopped it".into())
        );
        let _ = mia;
    }

    /// **A busy group's records don't grow the facts** (design §7; the brief's
    /// measure): 200 messages a day for 14 days, 2,800 records, and the facts a
    /// seat card is posted are the same bytes; the day is one answer of
    /// bounded size and the full list is 100 a page.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_busy_groups_records_leave_the_facts_the_same_and_the_answers_bounded() {
        let h = home("watching-size").await;
        let w = start(&h, "yuki", "j1", "tell me when they settle on a date");
        let (j1, _) = h.i.agent("j1");
        let now = vilago_core::now();
        let before = serde_json::to_string(&facts(&h.i.home, &h.i.st, &j1.key(), now)).unwrap();
        let recs = Records::open(&h.i.home).unwrap();
        let mut batch = Vec::new();
        for day in 0..14u64 {
            for n in 0..200u64 {
                let (score, tag) = match n {
                    0 | 1 => (2, "date"),
                    2..=9 => (1, "logistics"),
                    _ => (0, if n % 2 == 0 { "chit-chat" } else { "banter" }),
                };
                batch.push(verdict(
                    &w,
                    day * 1000 + n,
                    score,
                    tag,
                    &"made-up words in a made-up group chat message ".repeat(3),
                    now.saturating_sub(day * 86_400) - n * 10,
                ));
            }
        }
        recs.add_all(batch).unwrap();
        let after = serde_json::to_string(&facts(&h.i.home, &h.i.st, &j1.key(), now)).unwrap();
        assert_eq!(before, after, "the facts don't change with the records");
        let day =
            serde_json::to_string(&day_json(&h.i.home, &h.i.st, &HumanId("yuki".into()), now))
                .unwrap();
        let page = serde_json::to_string(&skipped_json(&h.i.home, &w, 0, now)).unwrap();
        eprintln!(
            "watching sizes: facts {} B, the day {} B, one page of 100 skipped {} B",
            after.len(),
            day.len(),
            page.len()
        );
        assert!(after.len() < 1_000, "{}", after.len());
        assert!(day.len() < 8_000, "{}", day.len());
        assert!(page.len() < 40_000, "{}", page.len());
        let p = skipped_json(&h.i.home, &w, 0, now);
        assert_eq!(p["items"].as_array().unwrap().len(), SKIPPED_PAGE);
        assert!(p["more"].as_u64().unwrap() > 1_000, "{}", p["more"]);
    }

    /// **The tab's counts and close calls are `digest`'s for the same day**:
    /// one list, built by `day_facts`, said in words by `digest` and sent to
    /// the card by `day_json`.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_days_counts_and_close_calls_match_the_digest() {
        let h = home("watching-day").await;
        let w = start(&h, "yuki", "j1", "tell me when they settle on a date");
        let now = vilago_core::now();
        let recs = Records::open(&h.i.home).unwrap();
        recs.add_all(vec![
            verdict(&w, 1, 2, "date", "it is Thursday", now - 50),
            verdict(&w, 2, 1, "flagged", "are you free for lunch?", now - 40),
            verdict(&w, 3, 0, "chit-chat", "lol", now - 30),
            verdict(&w, 4, 0, "chit-chat", "same", now - 20),
            verdict(&w, 5, 0, "logistics", "I'll bring the salad", now - 10),
        ])
        .unwrap();
        let yuki = HumanId("yuki".into());
        let days = day_json(&h.i.home, &h.i.st, &yuki, now);
        assert_eq!(days.len(), 1);
        let d = &days[0];
        let clock = Clock::of(&h.i.home, &yuki);
        let all = recs.all().unwrap();
        let said = observe::digest(
            &w,
            &clock.day(now),
            false,
            &[],
            &[],
            &all,
            now,
            &|at| clock.day(at),
            &|at| clock.time(at),
        );
        assert!(
            said.contains(&format!(
                "Read {}: told {}, close calls {}, skipped {}.",
                d["read"], d["told"], d["close"], d["skipped"]
            )),
            "{said}\n{d}"
        );
        assert_eq!(
            (
                d["read"].clone(),
                d["told"].clone(),
                d["close"].clone(),
                d["skipped"].clone()
            ),
            (5.into(), 1.into(), 1.into(), 3.into())
        );
        assert!(said.contains("chit-chat 2, logistics 1"), "{said}");
        assert_eq!(d["tags"], json!([["chit-chat", 2], ["logistics", 1]]));
        let c = &d["close_calls"][0];
        assert!(said.contains(c["quote"].as_str().unwrap()), "{said}");
        assert_eq!(
            (c["who"].clone(), c["tag"].clone()),
            ("Ana".into(), "flagged".into())
        );
        assert_eq!(c["when"], clock.time(now - 40).as_str());
    }

    /// **Pause, resume, change, a correction deleted and stop from the Board
    /// land as the store's acts**, each answered and kept in the watching
    /// agent's one-to-one as the harness's line, and **nothing is ever
    /// posted in the group**.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_boards_acts_land_in_the_store_and_the_agent_is_told_not_the_group() {
        let h = home("watching-acts").await;
        let w = start(&h, "yuki", "j1", "tell me when they settle on a date");
        let store = Watches::open(&h.i.home).unwrap();
        let c = store
            .correct(
                &w.id,
                "too_much",
                "skip who brings what",
                Some("the salad"),
                9,
            )
            .unwrap()
            .unwrap();
        let group_before = group_holds(&h).await;
        let (lines_before, _) = last_harness_line(&h);

        on_seat(&h.i, h.account, h.msg, tap("watch.pause", &w.id.0)).await;
        let r = last_result(&h).await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["id"], w.id.0.as_str());
        let got = store.get(&w.id).unwrap().unwrap();
        assert_eq!(got.state, WatchState::Paused);
        assert_eq!(got.paused_why.as_deref(), Some("you paused it"));
        assert_eq!(
            last_harness_line(&h).1.as_deref(),
            Some("Yuki paused the Family watch in the Vilago app.")
        );

        on_seat(&h.i, h.account, h.msg, tap("watch.resume", &w.id.0)).await;
        assert_eq!(last_result(&h).await["ok"], true);
        assert_eq!(store.get(&w.id).unwrap().unwrap().state, WatchState::On);

        let mut change = tap("watch.change", &w.id.0);
        change["instruction"] = "tell me only about the fees".into();
        on_seat(&h.i, h.account, h.msg, change).await;
        assert_eq!(last_result(&h).await["ok"], true);
        assert_eq!(
            store.get(&w.id).unwrap().unwrap().instruction,
            "tell me only about the fees"
        );
        assert!(last_harness_line(&h)
            .1
            .unwrap()
            .ends_with("It now reads: tell me only about the fees"));

        // Too long, or empty: said, and nothing changes.
        for bad in ["x".repeat(1_001), "   ".to_string()] {
            let mut t = tap("watch.change", &w.id.0);
            t["instruction"] = bad.into();
            on_seat(&h.i, h.account, h.msg, t).await;
            let r = last_result(&h).await;
            assert_eq!(r["ok"], false, "{r}");
            assert!(r["said"].as_str().unwrap().starts_with("Not saved"), "{r}");
        }
        assert_eq!(
            store.get(&w.id).unwrap().unwrap().instruction,
            "tell me only about the fees"
        );

        let mut undo = tap("watch.undo", &w.id.0);
        undo["correction"] = c.id.into();
        on_seat(&h.i, h.account, h.msg, undo).await;
        let r = last_result(&h).await;
        assert_eq!(r["ok"], true, "{r}");
        assert!(store.get(&w.id).unwrap().unwrap().corrections.is_empty());
        let line = last_harness_line(&h).1.unwrap();
        assert!(
            line.contains("deleted a correction") && line.contains("skip who brings what"),
            "{line}"
        );

        on_seat(&h.i, h.account, h.msg, tap("watch.stop", &w.id.0)).await;
        assert_eq!(last_result(&h).await["ok"], true);
        let got = store.get(&w.id).unwrap().unwrap();
        assert_eq!(got.ended.as_ref().unwrap().why, "you stopped it");
        assert_eq!(last_harness_line(&h).0, lines_before + 5, "one line each");
        // A stopped watch takes no more.
        on_seat(&h.i, h.account, h.msg, tap("watch.resume", &w.id.0)).await;
        assert_eq!(last_result(&h).await["ok"], false);

        assert_eq!(
            group_holds(&h).await,
            group_before,
            "nothing new in the group"
        );
        // And the facts that followed say so.
        let facts = answers_of_kind(&h.i, h.account, h.msg, "agentconfig.facts").await;
        assert_eq!(facts.last().unwrap()["watching"][0]["state"], "stopped");
    }

    /// **Only the person's own watch**: Mia's, from Yuki's card, is refused and
    /// stays as it was, and so is one that isn't there; and a card that is no
    /// longer in Yuki's own one-to-one answers nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_persons_watch_cant_be_acted_on_from_the_card() {
        let h = home("watching-theirs").await;
        let mias = Watches::open(&h.i.home)
            .unwrap()
            .start(
                &HumanId("mia".into()),
                &AgentId("m3".into()),
                &ConvId("g-mias".into()),
                "Mia's club",
                "tell me about the fees",
                0,
                1,
            )
            .unwrap();
        for kind in ["watch.pause", "watch.stop", "watch.change", "watch.undo"] {
            let mut t = tap(kind, &mias.id.0);
            t["instruction"] = "x".into();
            t["correction"] = 1.into();
            on_seat(&h.i, h.account, h.msg, t).await;
            let all = answers_of_kind(&h.i, h.account, h.msg, "watch.result").await;
            let r = all.last().expect("an answer");
            assert_eq!(r["ok"], false, "{kind}: {r}");
            assert_eq!(r["said"], "That watch is not yours.");
        }
        let got = Watches::open(&h.i.home)
            .unwrap()
            .get(&mias.id)
            .unwrap()
            .unwrap();
        assert_eq!(got.state, WatchState::On);
        assert!(got.ended.is_none() && got.instruction == "tell me about the fees");
        // Nor can its skipped list be had.
        let mut ask = tap("watch.skipped", &mias.id.0);
        ask["from"] = 0.into();
        on_seat(&h.i, h.account, h.msg, ask).await;
        let all = answers_of_kind(&h.i, h.account, h.msg, "watch.skipped.result").await;
        let r = all.last().expect("an answer");
        assert_eq!(r["ok"], false, "{r}");
        assert!(r.get("items").is_none(), "{r}");
        // One that isn't there.
        on_seat(&h.i, h.account, h.msg, tap("watch.pause", "w999")).await;
        let all = answers_of_kind(&h.i, h.account, h.msg, "watch.result").await;
        assert_eq!(
            all.last().unwrap()["said"],
            "That watch isn't there any more."
        );
    }

    /// **The card asks for the day and the list, and is answered**: the day for
    /// each live watch, and a page of what was skipped, newest first, with
    /// their tag, by `from`.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_card_is_answered_the_day_and_the_skipped_list() {
        let h = home("watching-asks").await;
        let w = start(&h, "yuki", "j1", "tell me when they settle on a date");
        let now = vilago_core::now();
        let recs = Records::open(&h.i.home).unwrap();
        recs.add_all(
            (0..130u64)
                .map(|n| {
                    verdict(
                        &w,
                        n,
                        0,
                        "banter",
                        &format!("made-up line {n}"),
                        now - 1000 + n,
                    )
                })
                .collect(),
        )
        .unwrap();
        let ask = json!({"v": 1, "kind": "watch.day", "request": a_nonce()});
        on_seat(&h.i, h.account, h.msg, ask.clone()).await;
        let all = answers_of_kind(&h.i, h.account, h.msg, "watch.day.result").await;
        let r = all.last().expect("the day");
        assert_eq!(r["request"], ask["request"]);
        assert_eq!(r["days"][0]["id"], w.id.0.as_str());
        assert_eq!(r["days"][0]["skipped"], 130);
        let mut first = tap("watch.skipped", &w.id.0);
        first["from"] = 0.into();
        on_seat(&h.i, h.account, h.msg, first).await;
        let all = answers_of_kind(&h.i, h.account, h.msg, "watch.skipped.result").await;
        let r = all.last().expect("a page");
        assert_eq!(r["items"].as_array().unwrap().len(), 100);
        assert_eq!(r["items"][0]["quote"], "made-up line 129", "newest first");
        assert_eq!(r["items"][0]["tag"], "banter");
        assert_eq!(
            (r["more"].clone(), r["total"].clone()),
            (30.into(), 130.into())
        );
        let mut next = tap("watch.skipped", &w.id.0);
        next["from"] = 100.into();
        on_seat(&h.i, h.account, h.msg, next).await;
        let all = answers_of_kind(&h.i, h.account, h.msg, "watch.skipped.result").await;
        let r = all.last().expect("the next page");
        assert_eq!(r["items"].as_array().unwrap().len(), 30);
        assert_eq!(r["more"], 0);
        // Asking changes nothing: the store and the group are as they were.
        assert_eq!(
            Watches::open(&h.i.home)
                .unwrap()
                .get(&w.id)
                .unwrap()
                .unwrap()
                .state,
            WatchState::On
        );
    }
}
