//! **Remembering without being asked, shadowed** (#302).
//!
//! Writing a memory depends on the model calling `remember` in the middle of a
//! turn. n-way measured that as a coin flip (#80), and `evals/memory` measured
//! an agent answering "Noted -- fish, not bash, everywhere." and storing
//! nothing, in every cell. This is the other shape (design §13): once a
//! conversation has gone quiet, the agent is asked, in a call of its own, what
//! in the stretch since it was last asked is worth keeping beyond the
//! conversation.
//!
//! **Shadowed.** The answer is written to `captured.jsonl` beside the agent's
//! memory, and nothing reads that file. The owner reads a week of it and
//! decides whether any of it should reach `memory.jsonl`, the way ADR 0005
//! introduced the reader.
//!
//! Yuki's decisions, 2026-09-27, on #302:
//! - **When:** after [`QUIET_SECS`] with no event, if the agent answered in
//!   that stretch.
//! - **Where:** a call of its own, handed what was said -- not the agent's own
//!   session. A held CLI is evicted after 15 minutes (`HELD_IDLE_SECS`); this
//!   does not depend on that, and adds nothing to the conversation the agent
//!   resumes.
//! - **From:** any conversation the agent's person is in, not only one-to-ones.
//!   Each record says who else was there, because a capture from a room with
//!   somebody else in it is ADR 0001 §7's laundering case, and whether those
//!   may reach memory is part of what the shadow is for.

use crate::accounts::AccountMap;
use crate::rooms::conv_name_on;
use crate::rooms::InRoom;
use crate::rows::catch_up_lines;
use crate::rows::tool_markup;
use crate::state::instance_dir;
use crate::state::State;
use crate::turn::take_turn_bounded;
use crate::turn_spawned::turn_seed;
use crate::turn_types::Phase;
use crate::turn_types::Turn;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::json;
use vilago_core::ConvId;
use vilago_core::EventKind;
use vilago_core::InstanceKey;
use vilago_core::Timeline;
use vilago_home::here::Here;
use vilago_tools::Requester;

/// How long a conversation has had no event before it is asked about.
pub(crate) const QUIET_SECS: u64 = 20 * 60;

/// How often the harness looks for quiet conversations. A capture happens
/// between [`QUIET_SECS`] and this much later: `Store::conversations` lists
/// every timeline, and there is nothing to gain by doing that every tick.
pub(crate) const CHECK_EVERY_SECS: u64 = 5 * 60;

/// **One capture**: the stretch it was asked about, who was there, and what it
/// said is worth keeping. A capture that kept nothing is written too, because
/// how often the answer is nothing is part of what the owner is reading for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Captured {
    pub(crate) seq: u64,
    pub(crate) at: u64,
    pub(crate) conv: ConvId,
    pub(crate) conv_name: String,
    /// The timeline events asked about: after `after`, up to and including
    /// `through`.
    pub(crate) after: u64,
    pub(crate) through: u64,
    /// Everybody else in the conversation when it was asked, as the crossing
    /// rule counts them: a person's id, or a stranger's address.
    pub(crate) people: Vec<String>,
    /// True when that is the agent's own person and nobody else.
    pub(crate) owner_only: bool,
    /// What it said is worth keeping. Empty is an answer, and the usual one.
    pub(crate) kept: Vec<String>,
}

impl vilago_core::jsonl::Seq for Captured {
    fn seq(&self) -> u64 {
        self.seq
    }
}

/// Where an agent's captures are written: beside `memory.jsonl`.
pub(crate) fn captured_path(home: &Path, key: &InstanceKey) -> PathBuf {
    instance_dir(home, key).join("captured.jsonl")
}

/// **How far each conversation has been asked about**, by conversation id: the
/// highest timeline seq a capture has covered, or decided not to.
fn cursor(home: &Path, key: &InstanceKey) -> json::Store<BTreeMap<String, u64>> {
    json::Store::new(instance_dir(home, key).join("capture-cursor.json"))
}

/// Move `key`'s cursor in `conv` to `to`, never back.
///
/// **The agent's directory is made first.** An agent with no file of its own
/// yet has none, and the store's lock file cannot be opened in a directory
/// that does not exist: the cursor was then never written, so the next check
/// took the conversation as newly seen and asked nothing. Found by the group
/// test failing 2 runs in 8, when its first check came before j1's first turn.
fn advance(home: &Path, key: &InstanceKey, conv: &ConvId, to: u64) {
    if let Err(e) = std::fs::create_dir_all(instance_dir(home, key)) {
        eprintln!("vilago: could not make {key}'s directory for its capture cursor: {e:#}");
        return;
    }
    if let Err(e) = cursor(home, key).update(|m| {
        let at = m.entry(conv.0.clone()).or_insert(0);
        *at = (*at).max(to);
    }) {
        eprintln!("vilago: could not move {key}'s capture cursor in {conv:?}: {e:#}");
    }
}

/// Whether `events` -- everything after the agent's cursor -- is a stretch to
/// ask about at `now`: the newest is at least [`QUIET_SECS`] old, and `key`
/// answered in it at least once.
pub(crate) fn due(events: &[vilago_core::Event], key: &InstanceKey, now: u64) -> bool {
    let Some(last) = events.last() else {
        return false;
    };
    now.saturating_sub(last.at) >= QUIET_SECS
        && events.iter().any(|e| {
            matches!(
                &e.kind,
                EventKind::TurnOutcome { instance, reply: Some(_), ok: true, .. }
                    if instance == key
            )
        })
}

/// What the capture call is asked. `lines` is what was said, one line each.
pub(crate) fn capture_prompt(lines: &str) -> String {
    format!(
        "This conversation has gone quiet. Below is what was said in it since it last \
         went quiet.\n\n\
         **Is anything here worth keeping beyond this conversation?** Something that will \
         still be true and useful later and is not already recorded somewhere else: a \
         preference, a decision, a fact about a person, their work or their setup, a way \
         they want something done.\n\n\
         Not worth keeping: work that was asked for or done (the board holds that), what \
         is in a file, a joke, small talk, a question that was answered and settled, \
         anything that only mattered in this conversation.\n\n\
         **Most conversations hold nothing worth keeping, and nothing is the usual \
         answer.**\n\n\
         Reply with a JSON array of strings and nothing else: one short sentence for each \
         thing, written to make sense on its own months from now. Reply [] when there is \
         nothing.\n\n\
         What was said:\n{lines}"
    )
}

/// The things a capture reply says to keep: its JSON array of strings, with
/// blank entries dropped. An error when the reply holds no such array, which
/// is not the same answer as `[]`.
pub(crate) fn parse_kept(reply: &str) -> Result<Vec<String>> {
    let (Some(a), Some(b)) = (reply.find('['), reply.rfind(']')) else {
        bail!("no JSON array in the reply");
    };
    if b < a {
        bail!("no JSON array in the reply");
    }
    let kept: Vec<String> = serde_json::from_str(&reply[a..=b])
        .context("the reply's array is not a list of strings")?;
    Ok(kept
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

/// **Captures running now**, by agent and conversation, so a check that
/// starts while one is still in its model call does not start a second.
///
/// **Not [`InFlight`] as well, on purpose.** `ship-to-base.sh` waits for turns
/// that take `InFlight::mark`, and a capture does not: it is a background
/// call of up to 600 s that nobody is waiting on, and it should not hold up a
/// deploy. A restart in the middle of one loses it, and because the cursor
/// moves only after the call returns, the same stretch is asked about at the
/// next check. Raised by `deploy` reviewing #410.
///
/// By home as well (#683): a one-to-one's conversation id is made of its two
/// addresses, the same in every test install, so one test's capture of j1's
/// one-to-one with Yuki skipped another's.
///
/// **Per install** (#1661, step 5 in #1670): with the failed attempts below,
/// in the install's registry where both were statics, each by the same key.
#[derive(Default)]
struct Captures {
    capturing: vilago_core::held::Held<(PathBuf, InstanceKey, ConvId)>,
    failures: std::sync::Mutex<Attempts>,
}

fn captures(home: &Path) -> &'static Captures {
    vilago_core::install::Install::of(home).get::<Captures>()
}

/// **Ask every agent about every conversation of its that has gone quiet.**
///
/// Run from the housekeeping tick every [`CHECK_EVERY_SECS`], spawned, because
/// each capture is a model call. Captures run one after another. A failure is
/// said on stderr and never stops the rest.
///
/// **The first time an agent is seen in a conversation, nothing is asked**: its
/// cursor is set to the conversation's tip. Otherwise the first check after
/// this ships would ask about every quiet conversation's whole history at
/// once.
pub(crate) async fn capture_quiet(
    home: PathBuf,
    accts: AccountMap,
    st: std::sync::Arc<State>,
    now: u64,
) {
    let convs = match vilago_core::timeline::Store::open(&home).conversations() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("vilago: could not list conversations to capture from: {e:#}");
            return;
        }
    };
    for conv in convs {
        let Ok(tl) = Timeline::open(&home, &conv) else {
            continue;
        };
        let (Ok(tip), Ok(last)) = (tl.tip(), tl.tail(1)) else {
            continue;
        };
        // Cheap first: nothing below reads more than the newest event of a
        // conversation that is not quiet yet.
        match last.last() {
            Some(e) if now.saturating_sub(e.at) >= QUIET_SECS => {}
            _ => continue,
        }
        for inst in st
            .registry
            .instances
            .iter()
            .filter(|i| accts.contains_key(&i.account))
        {
            let key = inst.key();
            // **Never an envoy's direct chats** (#971 PR 3b, LLD 4.3): what it
            // learns in one is kept nowhere, the shadow included.
            if inst.kind.restricted() && conv.is_direct() {
                continue;
            }
            let Some(from) = cursor(&home, &key).load().get(&conv.0).copied() else {
                advance(&home, &key, &conv, tip);
                continue;
            };
            if tip <= from {
                continue;
            }
            let Ok(events) = tl.since(from) else {
                continue;
            };
            if !due(&events, &key, now) {
                // Quiet, and this agent said nothing in it: nothing to ask.
                advance(&home, &key, &conv, tip);
                continue;
            }
            let Some(_capturing) =
                captures(&home)
                    .capturing
                    .claim((home.clone(), key.clone(), conv.clone()))
            else {
                continue;
            };
            if let Err(e) = capture_one(
                Here::new(&home, &accts, &st),
                inst,
                &conv,
                &events,
                from,
                tip,
            )
            .await
            {
                eprintln!("vilago: {key} could not capture from {conv:?}: {e:#}");
            }
        }
    }
}

/// How many times a stretch is asked about when the call fails -- a 429, a
/// timeout, a CLI that died -- before it is given up on.
const ATTEMPTS: u32 = 3;

/// Failed attempts at a stretch, by home, agent, conversation and where the
/// stretch starts. In memory: a restart starts the count again, which costs
/// at most [`ATTEMPTS`] more calls.
type Attempts = BTreeMap<(PathBuf, InstanceKey, ConvId, u64), u32>;

fn failures(home: &Path) -> &'static std::sync::Mutex<Attempts> {
    &captures(home).failures
}

/// Count one more failed attempt at the stretch from `from`, and return the
/// count; `forget` clears it.
fn failed_again(home: &Path, key: &InstanceKey, conv: &ConvId, from: u64) -> u32 {
    let mut f = failures(home).lock().unwrap_or_else(|e| e.into_inner());
    let n = f
        .entry((home.to_path_buf(), key.clone(), conv.clone(), from))
        .or_insert(0);
    *n += 1;
    *n
}

fn forget(home: &Path, key: &InstanceKey, conv: &ConvId, from: u64) {
    failures(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(home.to_path_buf(), key.clone(), conv.clone(), from));
}

/// Ask one agent about one quiet stretch, and write what it said.
///
/// **The cursor moves past the stretch once an answer comes back**, whatever
/// it is, including one that could not be read: asking again would ask the
/// same question of the same lines. **A call that failed is not an answer**,
/// so it leaves the cursor, and the stretch is asked about again at the next
/// check, up to [`ATTEMPTS`] times before it is given up on. MEASURED on base,
/// 2026-09-29: a 429 from OpenRouter's shared pool moved j1's cursor to the
/// tip and that stretch was never captured. It does not move when the room
/// could not be read either, so that is asked again at the next check.
#[allow(clippy::too_many_arguments)]
async fn capture_one(
    at: Here<'_>,
    inst: &vilago_core::Instance,
    conv: &ConvId,
    events: &[vilago_core::Event],
    from: u64,
    tip: u64,
) -> Result<()> {
    let (home, accts, st) = (at.home(), at.accounts(), at.state());
    let key = inst.key();
    let room = InRoom::read(vilago_home::here::Here::new(home, accts, st), inst, conv).await;
    let Some(presence) = room.presence.clone() else {
        bail!("the room could not be read");
    };
    // **Only where the agent's own person is** (Yuki, 2026-09-27).
    if !presence.humans.contains(&key.human) {
        advance(home, &key, conv, tip);
        return Ok(());
    }
    let Some(lines) = catch_up_lines(&room.who, events, from, tip + 1, None) else {
        advance(home, &key, conv, tip);
        return Ok(());
    };
    let owner = vilago_core::crossing::Person::Human(key.human.clone());
    let owner_only = presence.people.len() == 1 && presence.people.contains(&owner);
    let people: Vec<String> = presence
        .people
        .iter()
        .map(|p| match p {
            vilago_core::crossing::Person::Human(h) => h.0.clone(),
            vilago_core::crossing::Person::Stranger(a) => a.clone(),
        })
        .collect();
    let conv_name = match accts.get(&inst.account) {
        Some(ctx) => conv_name_on(ctx, &st.registry, conv).await,
        None => conv.0.clone(),
    };
    println!("vilago: {key} is asked what is worth keeping from {conv_name}");
    let reply = take_turn_bounded(Turn {
        room,
        home,
        key: &key,
        conv,
        conv_name: &conv_name,
        turn: vilago_core::TurnId::generated("capture"),
        // Nobody asked; the question is the harness's. It has no tools, so no
        // authority is exercised under this.
        requester: Requester::Owner,
        unattended: false,
        // Empty on purpose: what was said is in the prompt.
        tail: &[],
        offer: false,
        prompt: Some(capture_prompt(&lines)),
        phase: Phase::Capture,
        activity: std::sync::Arc::new(std::sync::Mutex::new(vilago_core::activity::State::armed(
            std::time::Instant::now(),
            turn_seed(),
        ))),
    })
    .await;
    let reply = match reply {
        Ok(r) => r,
        Err(e) => {
            let n = failed_again(home, &key, conv, from);
            if n < ATTEMPTS {
                return Err(e.context(format!(
                    "attempt {n} of {ATTEMPTS}; asked again at the next check"
                )));
            }
            forget(home, &key, conv, from);
            advance(home, &key, conv, tip);
            return Err(e.context(format!("given up on this stretch after {n} attempts")));
        }
    };
    forget(home, &key, conv, from);
    advance(home, &key, conv, tip);
    if let Some(m) = tool_markup(&reply) {
        bail!("it tried to call a tool ({m} markup) instead of answering");
    }
    let kept = parse_kept(&reply).with_context(|| {
        format!(
            "its reply could not be read: {:?}",
            vilago_core::text::one_line(&reply, 200)
        )
    })?;
    let n = kept.len();
    std::fs::create_dir_all(instance_dir(home, &key))?;
    vilago_core::jsonl::Appender::<Captured>::new(captured_path(home, &key)).append(|seq| {
        Captured {
            seq,
            at: vilago_core::now(),
            conv: conv.clone(),
            conv_name: conv_name.clone(),
            after: from,
            through: tip,
            people,
            owner_only,
            kept,
        }
    })?;
    println!("vilago: {key} kept {n} from {conv_name} (shadowed, not in memory)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vilago_core::Actor;

    #[test]
    fn a_reply_is_read_for_its_array_and_nothing_else() {
        assert_eq!(parse_kept("[]").unwrap(), Vec::<String>::new());
        assert_eq!(
            parse_kept("```json\n[\"Yuki uses fish, not bash.\", \"  \"]\n```").unwrap(),
            vec!["Yuki uses fish, not bash.".to_string()],
            "fenced, and a blank entry dropped"
        );
        assert!(
            parse_kept("Nothing worth keeping here.").is_err(),
            "prose is not []"
        );
        assert!(parse_kept("[1, 2]").is_err(), "not strings");
        assert!(parse_kept("] then [").is_err());
    }

    fn at(seq: u64, at: u64, kind: EventKind) -> vilago_core::Event {
        vilago_core::Event {
            seq,
            at,
            conv: ConvId("room".into()),
            actor: Actor::Harness,
            cause: None,
            kind,
        }
    }

    fn answered(key: &InstanceKey, ok: bool) -> EventKind {
        EventKind::TurnOutcome {
            instance: key.clone(),
            reply: Some("noted".into()),
            ok,
            note: None,
            usage: None,
        }
    }

    #[test]
    fn a_stretch_is_due_once_quiet_and_only_if_this_agent_answered_in_it() {
        let j1 = InstanceKey::new("yuki", "j1");
        let j2 = InstanceKey::new("yuki", "j2");
        let said = EventKind::Said {
            parts: vec![vilago_core::Part::text("I use fish")],
            msg: None,
            via: None,
        };
        let t = 1_000_000;
        let stretch = vec![at(5, t, said.clone()), at(6, t + 3, answered(&j1, true))];
        assert!(due(&stretch, &j1, t + 3 + QUIET_SECS));
        assert!(!due(&stretch, &j1, t + 3 + QUIET_SECS - 1), "not quiet yet");
        assert!(!due(&stretch, &j2, t + 3 + QUIET_SECS), "j2 did not answer");
        let failed = vec![at(5, t, said), at(6, t + 3, answered(&j1, false))];
        assert!(
            !due(&failed, &j1, t + 3 + QUIET_SECS),
            "a failed turn is no answer"
        );
        assert!(!due(&[], &j1, t + QUIET_SECS));
    }

    /// **An agent with no directory of its own yet still gets a cursor.**
    /// Without one, a conversation it has not answered in is taken as newly
    /// seen at every check, and the first stretch it does answer in is never
    /// asked about.
    #[test]
    fn a_cursor_is_written_for_an_agent_with_no_directory_yet() {
        let home = vilago_core::test_support::scratch("capture-nodir");
        let key = InstanceKey::new("yuki", "j9");
        let conv = ConvId("room".into());
        assert!(!instance_dir(&home, &key).exists(), "the premise");
        advance(&home, &key, &conv, 5);
        assert_eq!(cursor(&home, &key).load().get("room"), Some(&5));
        advance(&home, &key, &conv, 3);
        assert_eq!(
            cursor(&home, &key).load().get("room"),
            Some(&5),
            "never back"
        );
    }

    #[test]
    fn the_prompt_carries_the_lines_and_allows_nothing() {
        let p = capture_prompt("Yuki 10:02: I use fish, not bash");
        assert!(p.contains("Yuki 10:02: I use fish, not bash"));
        assert!(p.contains("Reply [] when there is nothing"));
    }
}

/// **The call site, on real dc-core accounts with no network** (the hermetic
/// tier): a quiet one-to-one is asked about once, its answer is written to
/// `captured.jsonl`, and nothing reaches memory.
#[cfg(test)]
mod a_quiet_conversation {
    use super::*;
    use crate::hermetic::{Install, Says};
    use deltachat::chat;
    use deltachat::chat::ChatId;
    use vilago_core::Actor;

    type Rt = std::sync::Arc<dyn vilago_core::Runtime + Send + Sync>;

    #[tokio::test(flavor = "multi_thread")]
    async fn is_asked_once_what_is_worth_keeping_and_the_answer_is_shadowed() {
        let mut i = Install::new("capture", &[("yuki", &["k1"])]).await;
        let asked = std::sync::Arc::new(Says::new("[\"Yuki uses fish, not bash.\"]"));
        let a = asked.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Answer => std::sync::Arc::new(Says::new("noted")) as Rt,
            Phase::Capture => a.clone() as Rt,
            _ => std::sync::Arc::new(Says::new("")) as Rt,
        });
        let key = i.agent("k1").0.key();
        let st = std::sync::Arc::new(i.st.clone());
        let chat = i.one_to_one("yuki", "k1").await;
        let check = |now: u64| capture_quiet(i.home.clone(), i.accounts.clone(), st.clone(), now);

        i.says("yuki", chat, "hello k1").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        check(vilago_core::now() + QUIET_SECS + 60).await;
        assert!(
            asked.asks().is_empty(),
            "the first time a conversation is seen, nothing is asked: its history is not captured"
        );

        i.says("yuki", chat, "I use fish, not bash, everywhere")
            .await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        check(vilago_core::now()).await;
        assert!(asked.asks().is_empty(), "not quiet yet");

        let later = vilago_core::now() + QUIET_SECS + 60;
        check(later).await;
        let asks = asked.asks();
        assert_eq!(asks.len(), 1, "asked once about the quiet stretch");
        assert!(
            asks[0].message.contains("I use fish, not bash, everywhere"),
            "{}",
            asks[0].message
        );
        assert!(
            !asks[0].message.contains("hello k1"),
            "only the stretch after the cursor"
        );
        assert!(
            asks[0].tools_offered.is_empty(),
            "{:?}",
            asks[0].tools_offered
        );

        let got: Vec<Captured> =
            vilago_core::jsonl::read_file(&captured_path(&i.home, &key)).unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].kept, vec!["Yuki uses fish, not bash.".to_string()]);
        assert!(got[0].owner_only, "{got:?}");
        assert_eq!(got[0].people, vec!["yuki".to_string()]);
        assert!(
            !instance_dir(&i.home, &key).join("memory.jsonl").exists(),
            "shadowed: nothing reaches memory"
        );

        check(later + CHECK_EVERY_SECS).await;
        assert_eq!(asked.asks().len(), 1, "a stretch is asked about once");
    }

    /// **An envoy's direct chats are never captured** (#971 PR 3b, LLD 4.3):
    /// nothing asked and nothing written from its one-to-one; its group still
    /// is, as any agent's.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_envoys_direct_chat_is_never_captured() {
        // An ordinary agent first, the control: the same stretch is asked
        // about once (deploy's review of #1129, M1).
        for envoy in [false, true] {
            let mut i = Install::new(&format!("capture-envoy-{envoy}"), &[("yuki", &["k5"])]).await;
            let asked = std::sync::Arc::new(Says::new("[\"Yuki uses fish, not bash.\"]"));
            let a = asked.clone();
            i.answer_with(move |_, phase| match phase {
                Phase::Answer => std::sync::Arc::new(Says::new("noted")) as Rt,
                Phase::Capture => a.clone() as Rt,
                _ => std::sync::Arc::new(Says::new("")) as Rt,
            });
            let key = i.agent("k5").0.key();
            if envoy {
                i.st.registry
                    .set_instance_kind(&key, vilago_core::AgentKind::Envoy);
                crate::state::save_state(&i.home, &i.st).unwrap();
            }
            let st = std::sync::Arc::new(i.st.clone());
            let chat = i.one_to_one("yuki", "k5").await;
            let check =
                |now: u64| capture_quiet(i.home.clone(), i.accounts.clone(), st.clone(), now);
            for text in ["hello k5", "I use fish, not bash, everywhere"] {
                i.says("yuki", chat, text).await;
                let arrived = i.deliver().await;
                i.walk(&arrived).await;
                check(vilago_core::now() + QUIET_SECS + 60).await;
            }
            assert_eq!(
                asked.asks().len(),
                usize::from(!envoy),
                "envoy {envoy}: asked about its one-to-one"
            );
            assert_eq!(
                captured_path(&i.home, &key).exists(),
                !envoy,
                "envoy {envoy}"
            );
        }

        let (mut i, asked, _) = crew("capture-envoy-crew", "k6").await;
        let key = i.agent("k6").0.key();
        i.st.registry
            .set_instance_kind(&key, vilago_core::AgentKind::Envoy);
        capture_quiet(
            i.home.clone(),
            i.accounts.clone(),
            std::sync::Arc::new(i.st.clone()),
            vilago_core::now() + QUIET_SECS + 60,
        )
        .await;
        assert_eq!(asked.asks().len(), 1, "an envoy's group is captured");
    }

    /// A capture that fails its first `fails` asks, as a provider refusing
    /// with a 429 does, and then answers `reply`.
    struct Flaky {
        fails: usize,
        asked: std::sync::atomic::AtomicUsize,
        reply: String,
    }

    impl vilago_core::Runtime for Flaky {
        fn name(&self) -> &str {
            "flaky"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, _: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            let n = self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if n <= self.fails {
                anyhow::bail!("openrouter-yuki returned 429 Too Many Requests");
            }
            Ok(vilago_core::Answer {
                text: self.reply.clone(),
                added: Vec::new(),
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// Yuki and `agent` in a one-to-one, past its first sight, with a quiet
    /// stretch in which the agent answered; captures are asked of `flaky`.
    async fn a_stretch_asked_of(tag: &str, agent: &str, flaky: Rt) -> (Install, InstanceKey, u64) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        i.answer_with(move |_, phase| match phase {
            Phase::Answer => std::sync::Arc::new(Says::new("noted")) as Rt,
            Phase::Capture => flaky.clone() as Rt,
            _ => std::sync::Arc::new(Says::new("")) as Rt,
        });
        let key = i.agent(agent).0.key();
        let chat = i.one_to_one("yuki", agent).await;
        i.says("yuki", chat, "hello").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        let st = std::sync::Arc::new(i.st.clone());
        capture_quiet(
            i.home.clone(),
            i.accounts.clone(),
            st,
            vilago_core::now() + QUIET_SECS + 60,
        )
        .await;
        i.says("yuki", chat, "I use fish, not bash, everywhere")
            .await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        (i, key, vilago_core::now() + QUIET_SECS + 60)
    }

    fn captured(i: &Install, key: &InstanceKey) -> Vec<Captured> {
        vilago_core::jsonl::read_file(&captured_path(&i.home, key)).unwrap_or_default()
    }

    /// **A stretch whose call failed is asked about again**, and captured
    /// when the call goes through. MEASURED on base, 2026-09-29: a 429 moved
    /// j1's cursor to the tip, and the stretch was never captured.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stretch_whose_call_failed_is_asked_again() {
        let flaky = std::sync::Arc::new(Flaky {
            fails: 2,
            asked: Default::default(),
            reply: "[\"Yuki uses fish, not bash.\"]".into(),
        });
        let (i, key, later) = a_stretch_asked_of("capture-flaky", "f1", flaky.clone()).await;
        let st = std::sync::Arc::new(i.st.clone());
        let check = |now: u64| capture_quiet(i.home.clone(), i.accounts.clone(), st.clone(), now);
        let asks = || flaky.asked.load(std::sync::atomic::Ordering::SeqCst);
        check(later).await;
        assert_eq!(
            (asks(), captured(&i, &key).len()),
            (1, 0),
            "failed, and not captured"
        );
        check(later + CHECK_EVERY_SECS).await;
        assert_eq!((asks(), captured(&i, &key).len()), (2, 0), "asked again");
        check(later + 2 * CHECK_EVERY_SECS).await;
        let got = captured(&i, &key);
        assert_eq!(asks(), 3);
        assert_eq!(got.len(), 1, "captured once the call went through");
        assert_eq!(got[0].kept, ["Yuki uses fish, not bash."]);
        check(later + 3 * CHECK_EVERY_SECS).await;
        assert_eq!(asks(), 3, "and not asked about again");
    }

    /// A capture call that, once armed, waits to be let go: for up to 30 s,
    /// so a failing test cannot leave it waiting for ever.
    #[derive(Default)]
    struct Gate {
        armed: std::sync::atomic::AtomicBool,
        started: std::sync::atomic::AtomicUsize,
        go: std::sync::Mutex<bool>,
        let_go: std::sync::Condvar,
    }

    impl Gate {
        fn release(&self) {
            *self.go.lock().unwrap() = true;
            self.let_go.notify_all();
        }
    }

    impl vilago_core::Runtime for Gate {
        fn name(&self) -> &str {
            "gate"
        }
        fn continuity(&self) -> vilago_core::Continuity {
            vilago_core::Continuity::Harness
        }
        fn tool_reach(&self) -> vilago_core::ToolReach {
            vilago_core::ToolReach::Surface
        }
        fn ask(&self, _: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
            if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
                self.started
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let go = self.go.lock().unwrap();
                let _ = self
                    .let_go
                    .wait_timeout_while(go, std::time::Duration::from_secs(30), |g| !*g)
                    .unwrap();
            }
            Ok(vilago_core::Answer {
                text: "[]".into(),
                added: Vec::new(),
                handle: None,
                usage: None,
                tool_calls: 0,
            })
        }
    }

    /// **A capture running in one install does not hold back the same
    /// agent's capture of the same one-to-one in another** (#683). Both
    /// installs have cg1 in a one-to-one with Yuki, whose conversation is named
    /// the same in both. A's capture is held in its call while B's runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_capture_in_one_install_does_not_hold_back_anothers() {
        let gate = std::sync::Arc::new(Gate::default());
        let (a, key_a, later_a) = a_stretch_asked_of("capture-gate-a", "cg1", gate.clone()).await;
        let flaky = std::sync::Arc::new(Flaky {
            fails: 0,
            asked: Default::default(),
            reply: "[\"Yuki uses fish, not bash.\"]".into(),
        });
        let (b, key_b, later_b) = a_stretch_asked_of("capture-gate-b", "cg1", flaky.clone()).await;
        assert_eq!(key_a, key_b, "the premise: the same agent in both");
        gate.armed.store(true, std::sync::atomic::Ordering::SeqCst);
        let held = tokio::spawn(capture_quiet(
            a.home.clone(),
            a.accounts.clone(),
            std::sync::Arc::new(a.st.clone()),
            later_a,
        ));
        for _ in 0..400 {
            if gate.started.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(
            gate.started.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the premise: A's capture is in its call"
        );
        capture_quiet(
            b.home.clone(),
            b.accounts.clone(),
            std::sync::Arc::new(b.st.clone()),
            later_b,
        )
        .await;
        let b_asked = flaky.asked.load(std::sync::atomic::Ordering::SeqCst);
        gate.release();
        held.await.unwrap();
        assert_eq!(b_asked, 1, "B's capture was skipped while A's ran");
    }

    /// **A stretch is given up on after [`ATTEMPTS`] failed calls**, so a
    /// provider that stays down is not asked at every check for ever.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stretch_is_given_up_on_after_its_attempts() {
        let flaky = std::sync::Arc::new(Flaky {
            fails: usize::MAX,
            asked: Default::default(),
            reply: String::new(),
        });
        let (i, key, later) = a_stretch_asked_of("capture-down", "f2", flaky.clone()).await;
        let st = std::sync::Arc::new(i.st.clone());
        for k in 0..5 {
            capture_quiet(
                i.home.clone(),
                i.accounts.clone(),
                st.clone(),
                later + k * CHECK_EVERY_SECS,
            )
            .await;
        }
        assert_eq!(
            flaky.asked.load(std::sync::atomic::Ordering::SeqCst),
            ATTEMPTS as usize,
            "asked {ATTEMPTS} times, then given up on"
        );
        assert!(captured(&i, &key).is_empty());
    }

    /// **Yuki says `text` in `chat`, and it is delivered until `agent` has
    /// answered it.** One `deliver` does not always carry a group's first
    /// message.
    ///
    /// **Each test here has an agent of its own name.** Records like
    /// [`crate::work::IN_FLIGHT`] are keyed by agent name across the process.
    /// While the ring passed over an agent with a turn running anywhere
    /// (before #621), all three using `j1` made the group test fail 5 runs in
    /// 10 beside its neighbours and 0 in 10 alone. The other hermetic tests do
    /// the same (`c1`, `t1`, `sam`).
    async fn yuki_says_and_is_answered(i: &Install, chat: ChatId, agent: &str, text: &str) {
        let grpid = chat::Chat::load_from_db(i.person("yuki"), chat)
            .await
            .unwrap()
            .grpid;
        let key = i.agent(agent).0.key();
        i.says("yuki", chat, text).await;
        for _ in 0..50 {
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
            let events = Timeline::open(&i.home, &ConvId(grpid.clone()))
                .and_then(|t| t.read_all())
                .unwrap_or_default();
            let said = events.iter().rposition(|e| match &e.kind {
                EventKind::Said { parts, .. } => parts.iter().any(|p| p.as_text() == Some(text)),
                _ => false,
            });
            if let Some(at) = said {
                if events[at..].iter().any(|e| {
                    matches!(&e.kind, EventKind::TurnOutcome { instance, reply: Some(_), .. } if *instance == key)
                }) {
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("{agent} never answered {text:?}");
    }

    /// Yuki and `agent` in a group with Ann, set up and past its first sight.
    async fn crew(tag: &str, agent: &str) -> (Install, std::sync::Arc<Says>, ChatId) {
        let mut i = Install::new(tag, &[("yuki", &[agent]), ("ann", &[])]).await;
        let asked = std::sync::Arc::new(Says::new("[\"Billing runs on Postgres.\"]"));
        let a = asked.clone();
        i.answer_with(move |_, phase| match phase {
            Phase::Answer => std::sync::Arc::new(Says::new("noted")) as Rt,
            Phase::Capture => a.clone() as Rt,
            _ => std::sync::Arc::new(Says::new("")) as Rt,
        });
        let chat = i.group("yuki", "crew", &[agent, "ann"]).await;
        yuki_says_and_is_answered(&i, chat, agent, "hello crew").await;
        let st = std::sync::Arc::new(i.st.clone());
        capture_quiet(
            i.home.clone(),
            i.accounts.clone(),
            st,
            vilago_core::now() + QUIET_SECS + 60,
        )
        .await;
        yuki_says_and_is_answered(&i, chat, agent, "we went with Postgres for billing").await;
        (i, asked, chat)
    }

    /// **Any conversation Yuki is in** (Yuki, 2026-09-27), and the record says
    /// who else heard it: whether a capture from a room with somebody else in
    /// it may reach memory is what the shadow is for.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_yuki_is_in_is_asked_about_and_says_who_else_was_there() {
        let (i, asked, _) = crew("capture-crew", "k2").await;
        let st = std::sync::Arc::new(i.st.clone());
        capture_quiet(
            i.home.clone(),
            i.accounts.clone(),
            st,
            vilago_core::now() + QUIET_SECS + 60,
        )
        .await;
        assert_eq!(asked.asks().len(), 1);
        let key = i.agent("k2").0.key();
        let got: Vec<Captured> =
            vilago_core::jsonl::read_file(&captured_path(&i.home, &key)).unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(!got[0].owner_only, "Ann was there: {got:?}");
        assert_eq!(got[0].people, vec!["ann".to_string(), "yuki".to_string()]);
        // By the name its members see (#678): `Install::group` records no
        // room in `st.rooms`, and this was the grpid.
        assert_eq!(got[0].conv_name, "crew", "{got:?}");
    }

    /// **A quiet stretch the agent took no part in is passed over**: its
    /// cursor moves to the tip, so the next capture is asked about what was
    /// said since then, which is what the prompt says it is. No model and no
    /// room are read on this path, so the events are written directly.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_quiet_stretch_the_agent_took_no_part_in_is_passed_over() {
        let i = Install::new("capture-nopart", &[("yuki", &["k4"])]).await;
        let key = i.agent("k4").0.key();
        let conv = ConvId("a-room-k4-is-quiet-in".into());
        let tl = Timeline::open(&i.home, &conv).unwrap();
        let said = |text: &str| EventKind::Said {
            parts: vec![vilago_core::Part::text(text)],
            msg: None,
            via: None,
        };
        let yuki = || Actor::Person {
            address: crate::hermetic::address("yuki"),
            key: None,
        };
        tl.append(yuki(), None, said("hello")).unwrap();
        let st = std::sync::Arc::new(i.st.clone());
        let check = |now: u64| capture_quiet(i.home.clone(), i.accounts.clone(), st.clone(), now);
        check(vilago_core::now() + QUIET_SECS + 60).await;
        assert_eq!(
            cursor(&i.home, &key).load().get(&conv.0),
            Some(&1),
            "first sight"
        );
        tl.append(yuki(), None, said("anyone?")).unwrap();
        check(vilago_core::now() + QUIET_SECS + 60).await;
        assert_eq!(
            cursor(&i.home, &key).load().get(&conv.0),
            Some(&2),
            "passed over, since k4 did not answer in it"
        );
    }

    /// **Not where the agent's person is not**: Yuki left after j1 answered,
    /// so the stretch is passed over and nothing is asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_group_yuki_has_left_is_not_asked_about() {
        let (i, asked, chat) = crew("capture-left", "k3").await;
        i.leaves("yuki", chat).await;
        i.deliver().await;
        let st = std::sync::Arc::new(i.st.clone());
        capture_quiet(
            i.home.clone(),
            i.accounts.clone(),
            st,
            vilago_core::now() + QUIET_SECS + 60,
        )
        .await;
        assert!(asked.asks().is_empty(), "asked in a room Yuki has left");
        let key = i.agent("k3").0.key();
        assert!(!captured_path(&i.home, &key).exists());
    }
}
