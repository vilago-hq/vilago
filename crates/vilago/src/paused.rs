//! **An agent its person paused** (#2214). A paused agent answers nobody,
//! takes no turn and sends nothing of its own; what comes for it waits, and
//! it answers once its person resumes it. Remove (`removing.rs`) is the same
//! hold, for good.
//!
//! The update hold (`updating.rs`, #1637) is the pattern, per agent:
//! - **a message** is kept in `held-while-paused.json`, before its walk
//!   claims it, and queued again -- oldest first, so a chat's run of them is
//!   one burst and one answer -- once the agent is resumed
//!   ([`crate::walk::queue_what_was_held_while_paused`]);
//! - **a row** waits at the top of its work turn, untouched, and stays open;
//! - **a next step, or a walk's next turn**, waits where it is;
//! - **a scheduled job** is skipped: a recurring one takes its next slot, and
//!   a one-time one that falls due during a pause is recorded as missed;
//! - **the ring** leaves it out, as it does an agent that only watches;
//! - and `take_turn_bounded` refuses a turn of its own, as the backstop.
//!
//! **A work turn already running is stopped** (#2256 PR 6; D6), in every
//! chat, when the pause is carried out: its row gets a `Held` line, stays
//! `Claimed`, holds no slot while the agent is paused, and goes first in its
//! queue. **A resume starts them at once**, as many as its caps allow, held
//! rows first, each on its own branch where it had one. An answer or
//! next-step turn already running finishes.
//!
//! **Asked on the card, done on the tick.** A card's tap only has the
//! installation's published state, and `State` keeps one writer, so a tap
//! writes a request ([`ask`]) and the housekeeping tick carries it out
//! ([`carry_out`]), saving the registry. Until it has, the request itself
//! holds ([`is_paused_in`] reads it first), so there is no gap in which a
//! message is answered after the person tapped Pause.
//!
//! **One line, once.** The first message to a paused agent in each chat,
//! in each pause, gets "<name> is paused" from the agent's own account -- in a
//! group only if the message names it. Nothing is said for an agent that is
//! being removed.

use crate::dc::{ChatId, Context, Message, MsgId};
use serde::{Deserialize, Serialize};
use std::path::Path;
use vilago_core::{json, Instance, InstanceKey};

use crate::state::State;

/// What the pause keeps: the messages that came for a paused agent, oldest
/// first, and where it has already said it is paused.
#[derive(Default, Serialize, Deserialize)]
struct Held {
    /// `(account, message id)`.
    #[serde(default)]
    messages: Vec<(u32, u32)>,
    /// Where each agent has said "paused", for the pause it was said in.
    #[serde(default)]
    told: Vec<Told>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Told {
    agent: String,
    since: u64,
    chat: String,
}

fn held(home: &Path) -> json::Store<Held> {
    json::Store::new(home.join("held-while-paused.json"))
}

/// What a person asked of one agent from its page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Want {
    Pause,
    Resume,
    /// For good: `removing::carry_out` takes it step by step.
    Remove,
}

/// One ask, waiting for the tick.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Request {
    pub(crate) human: String,
    pub(crate) agent: String,
    pub(crate) want: Want,
    pub(crate) at: u64,
    /// How far a removal has got (`removing::Step`), so a restart carries on
    /// where it was.
    #[serde(default)]
    pub(crate) step: u32,
}

impl Request {
    pub(crate) fn key(&self) -> InstanceKey {
        InstanceKey::new(&self.human, &self.agent)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Requests {
    #[serde(default)]
    list: Vec<Request>,
}

fn requests(home: &Path) -> json::Store<Requests> {
    json::Store::new(home.join("agent-changes.json"))
}

/// **Every ask still waiting**, oldest first.
pub(crate) fn pending(home: &Path) -> Vec<Request> {
    requests(home).load().list
}

/// **Ask for `want` of `key`.** A second pause of one that is paused, or a
/// resume of one that isn't, adds nothing; nothing is added for an agent
/// that is being removed. `true` when it was written.
pub(crate) fn ask(
    home: &Path,
    registry: &vilago_core::Humans,
    key: &InstanceKey,
    want: Want,
) -> bool {
    if intent(home, key) == Some(Want::Remove) {
        return false;
    }
    let paused = is_paused_in(home, registry, key);
    match want {
        Want::Pause if paused => return false,
        Want::Resume if !paused => return false,
        _ => {}
    }
    let at = vilago_core::now();
    requests(home)
        .update(|r| {
            r.list.push(Request {
                human: key.human.0.clone(),
                agent: key.agent.0.clone(),
                want,
                at,
                step: 0,
            })
        })
        .map_err(|e| eprintln!("vilago: could not keep a request for {key}: {e:#}"))
        .is_ok()
}

/// **What `key`'s person last asked of it, if the tick hasn't carried it
/// out yet.**
pub(crate) fn intent(home: &Path, key: &InstanceKey) -> Option<Want> {
    if !home.join("agent-changes.json").exists() {
        return None;
    }
    let all = requests(home).load().list;
    // A removal is for good, whatever was asked after it.
    if all
        .iter()
        .any(|r| &r.key() == key && r.want == Want::Remove)
    {
        return Some(Want::Remove);
    }
    all.iter().rev().find(|r| &r.key() == key).map(|r| r.want)
}

/// **Whether `key` is paused or being removed**, as asked and as saved:
/// a request not yet carried out counts.
pub(crate) fn is_paused_in(home: &Path, registry: &vilago_core::Humans, key: &InstanceKey) -> bool {
    match intent(home, key) {
        Some(Want::Pause | Want::Remove) => true,
        Some(Want::Resume) => false,
        None => registry.is_paused(key),
    }
}

/// [`is_paused_in`], by the installation's published registry.
pub(crate) fn is_paused(home: &Path, key: &InstanceKey) -> bool {
    // A home with no `state.json` has no registry to read: only a request
    // can pause there.
    let published = if home.join("state.json").exists() {
        crate::state::current(home)
    } else {
        Err(anyhow::anyhow!("no state.json"))
    };
    match published {
        Ok(st) => is_paused_in(home, &st.registry, key),
        // A registry that can't be read pauses nobody; the request still
        // holds, which is what `intent` says.
        Err(_) => matches!(intent(home, key), Some(Want::Pause | Want::Remove)),
    }
}

/// **Whether `key` is going for good.**
pub(crate) fn is_being_removed(home: &Path, key: &InstanceKey) -> bool {
    intent(home, key) == Some(Want::Remove)
}

/// **When `key`'s pause began**, for what was said in it.
fn since_of(home: &Path, registry: &vilago_core::Humans, key: &InstanceKey) -> u64 {
    pending(home)
        .iter()
        .rev()
        .find(|r| &r.key() == key && r.want == Want::Pause)
        .map(|r| r.at)
        .or_else(|| {
            registry
                .instances
                .iter()
                .find(|i| &i.key() == key)
                .and_then(|i| i.paused_at)
        })
        .unwrap_or(0)
}

/// **Whether `key` is going or gone**: a removal asked and not yet carried
/// out, or an agent the published registry no longer has. A paused agent
/// is neither: it comes back.
pub(crate) fn is_gone(home: &Path, key: &InstanceKey) -> bool {
    if is_being_removed(home, key) {
        return true;
    }
    if !home.join("state.json").exists() {
        return false;
    }
    // A registry that can't be read says nothing of who is gone.
    crate::state::current(home)
        .map(|st| !st.registry.instances.iter().any(|i| &i.key() == key))
        .unwrap_or(false)
}

/// **Whether a turn for `key` must not start**: paused, going or gone.
pub(crate) fn holds_off(home: &Path, key: &InstanceKey) -> bool {
    is_gone(home, key) || is_paused(home, key)
}

/// **Wait while `key` is paused**: what a turn that is about to start
/// calls first, as it calls `updating::wait_out`. `true` once the agent
/// answers. **`false` when it is being removed, or is gone from the published
/// registry** -- the wait ends, and the turn is dropped: the request that
/// held it is taken off when a removal finishes, so a loop on `is_paused`
/// alone would let the turn through to an agent that is no more.
pub(crate) async fn wait_out(home: &Path, key: &InstanceKey) -> bool {
    loop {
        if is_gone(home, key) {
            return false;
        }
        if !is_paused(home, key) {
            return true;
        }
        tokio::time::sleep(LOOK_AGAIN).await;
    }
}

#[cfg(not(test))]
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(15);
#[cfg(test)]
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(20);

/// **How many messages wait for `account`'s agent.**
pub(crate) fn waiting_for(home: &Path, account: u32) -> usize {
    if !home.join("held-while-paused.json").exists() {
        return 0;
    }
    held(home)
        .load()
        .messages
        .iter()
        .filter(|(a, _)| *a == account)
        .count()
}

/// **Keep a message that came for a paused agent**, and say once, in its
/// chat, that the agent is paused. Instead of its walk: the handle is a task
/// that has already ended.
pub(crate) async fn hold(
    home: &Path,
    ctx: &Context,
    registry: &vilago_core::Humans,
    inst: &Instance,
    chat_id: ChatId,
    msg_id: MsgId,
) -> tokio::task::JoinHandle<()> {
    let key = inst.key();
    let kept = held(home).update(|h| {
        if !h.messages.contains(&(inst.account, msg_id.to_u32())) {
            h.messages.push((inst.account, msg_id.to_u32()));
        }
    });
    match kept {
        Ok(()) => println!(
            "vilago: message {} on account {} waits: {key} is paused",
            msg_id.to_u32(),
            inst.account
        ),
        Err(e) => eprintln!(
            "vilago: message {} came for {key}, who is paused, and could not be kept: {e:#}",
            msg_id.to_u32()
        ),
    }
    if !is_being_removed(home, &key) {
        tell_once(home, ctx, registry, inst, chat_id, msg_id).await;
    }
    tokio::spawn(async {})
}

/// **"<name> is paused"**, from its own account, the first time in each chat
/// in each pause. In a group only when the message names it.
async fn tell_once(
    home: &Path,
    ctx: &Context,
    registry: &vilago_core::Humans,
    inst: &Instance,
    chat_id: ChatId,
    msg_id: MsgId,
) {
    let key = inst.key();
    let Ok(chat) = crate::dc::chat(ctx, chat_id).await else {
        return;
    };
    let direct = chat.grpid.is_empty();
    if !direct {
        let named = match Message::load_from_db(ctx, msg_id).await {
            Ok(m) => crate::reading::addressed(&m.get_text(), registry).contains(&inst.agent),
            Err(_) => false,
        };
        if !named {
            return;
        }
    }
    let told = Told {
        agent: key.to_string(),
        since: since_of(home, registry, &key),
        chat: if direct {
            format!("direct:{}", chat_id.to_u32())
        } else {
            chat.grpid.clone()
        },
    };
    let first = held(home).update(|h| {
        if h.told.contains(&told) {
            false
        } else {
            h.told.push(told.clone());
            true
        }
    });
    if !matches!(first, Ok(true)) {
        return;
    }
    let name = registry.shown(&inst.agent);
    let line = if direct {
        format!("{name} is paused. It answers once you resume it.")
    } else {
        format!("{name} is paused. It answers once its person resumes it.")
    };
    if let Err(e) = crate::dc::send_text(ctx, chat_id, line).await {
        eprintln!("vilago: could not say {key} is paused: {e:#}");
    }
}

/// **What waited for agents that answer now, taken**, oldest first; the rest
/// stay. A message for an account that no agent has any more is dropped with
/// it.
pub(crate) fn take_for_resumed(home: &Path, st: &State) -> Vec<(u32, u32)> {
    if !home.join("held-while-paused.json").exists() {
        return Vec::new();
    }
    let seen = held(home).load();
    if seen.messages.is_empty() {
        return Vec::new();
    }
    let answers = |account: u32| -> Option<bool> {
        let inst = st.registry.instance_for_account(account)?;
        Some(!is_paused_in(home, &st.registry, &inst.key()))
    };
    let taken = held(home).update(|h| {
        let mut out = Vec::new();
        h.messages.retain(|&(account, msg)| match answers(account) {
            Some(true) => {
                out.push((account, msg));
                false
            }
            Some(false) => true,
            None => false,
        });
        // What was told is forgotten once the agent answers, so its next
        // pause says it again.
        h.told.retain(|t| {
            st.registry.instances.iter().any(|i| {
                i.key().to_string() == t.agent && is_paused_in(home, &st.registry, &i.key())
            })
        });
        out
    });
    match taken {
        Ok(t) => t,
        Err(e) => {
            eprintln!("vilago: could not read the messages a pause kept: {e:#}");
            Vec::new()
        }
    }
}

/// **Drop what a removed agent's account held**: its waiting messages and
/// where it had spoken. Nothing is answered, and nothing is said.
pub(crate) fn drop_for(home: &Path, account: u32, key: &InstanceKey) {
    let name = key.to_string();
    let _ = held(home).update(|h| {
        h.messages.retain(|(a, _)| *a != account);
        h.told.retain(|t| t.agent != name);
    });
}

/// **Carry out the pauses and resumes asked on a card**: the registry
/// saved, the request taken off. **A pause stops the agent's running work
/// turns** and **a resume starts what waited** (#2256 PR 6; see the
/// module's doc). A removal is `removing`'s. Returns whether the registry
/// changed (and was saved).
pub(crate) fn carry_out(home: &Path, st: &mut State) -> bool {
    let asked = pending(home);
    if !asked.iter().any(|r| r.want != Want::Remove) {
        return false;
    }
    let mut changed = false;
    let mut done: Vec<Request> = Vec::new();
    for r in asked.iter().filter(|r| r.want != Want::Remove) {
        let key = r.key();
        let reg = &mut st.registry;
        let did = match r.want {
            Want::Pause => reg.pause(&key, r.at),
            Want::Resume => reg.resume(&key),
            Want::Remove => false,
        };
        changed |= did;
        done.push(r.clone());
    }
    if changed {
        if let Err(e) = crate::state::save_state(home, st) {
            // Left asked: the next tick tries again, and the request holds
            // meanwhile.
            eprintln!("vilago: could not save a pause or resume: {e:#}");
            return false;
        }
    }
    let _ = requests(home).update(|r| r.list.retain(|q| !done.contains(q)));
    let mut resumed = false;
    for r in &done {
        println!(
            "vilago: {} is {}",
            r.key(),
            if r.want == Want::Pause {
                "paused"
            } else {
                "resumed"
            }
        );
        match r.want {
            Want::Pause => {
                crate::work::dispatcher::stop_every_turn_of(
                    home,
                    &st.registry,
                    &r.key(),
                    crate::work::dispatcher::Why::Paused,
                );
            }
            Want::Resume => resumed = true,
            Want::Remove => {}
        }
    }
    // **Now, not at the dispatcher's next look** (D6): what waited for the
    // resume starts in its queues' order, held rows first.
    if resumed {
        crate::work::dispatcher::dispatch(home);
    }
    changed
}

/// **Whether anything is asked and waiting**: a tick that finds nothing
/// leaves its state alone.
pub(crate) fn something_asked(home: &Path) -> bool {
    home.join("agent-changes.json").exists() && !pending(home).is_empty()
}

/// **Take a removal's request off**: it has finished.
pub(crate) fn finish(home: &Path, key: &InstanceKey) {
    let _ = requests(home).update(|q| {
        q.list
            .retain(|r| !(&r.key() == key && r.want == Want::Remove))
    });
}

/// **Record how far a removal has got.**
pub(crate) fn progress(home: &Path, key: &InstanceKey, step: u32) {
    let _ = requests(home).update(|q| {
        for r in q
            .list
            .iter_mut()
            .filter(|r| &r.key() == key && r.want == Want::Remove)
        {
            r.step = step;
        }
    });
}

/// **A paused agent answers nobody, and answers once it is resumed** (#2214).
#[cfg(test)]
mod a_pause {
    use super::*;
    use crate::hermetic::{address, Install, Says};
    use std::sync::Arc;

    async fn yuki_and(tag: &str, agent: &str) -> (Install, Arc<Says>, ChatId) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        let says = Arc::new(Says::new("back now"));
        {
            let says = says.clone();
            i.answer_with(move |_, _| says.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        }
        let chat = i.one_to_one("yuki", agent).await;
        (i, says, chat)
    }

    /// Yuki's message to `agent`, arrived and queued as the loop queues it;
    /// the walk it started has ended.
    async fn yuki_says(i: &Install, agent: &str, chat: ChatId, text: &str) {
        i.says("yuki", chat, text).await;
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached the agent");
        let (inst, ctx) = i.agent(agent);
        let st = Arc::new(i.st.clone());
        crate::serve::queue_for_the_room(
            &i.home,
            &i.accounts,
            &st,
            &crate::serve::Queues::default(),
            &crate::cli::Lanes::new(),
            &ctx,
            &inst,
            a.chat_id,
            a.msg_id,
        )
        .await
        .await
        .expect("the walk");
    }

    async fn queue_what_was_held(i: &Install) -> usize {
        let drains = crate::walk::queue_what_was_held_while_paused(
            &i.home,
            &i.accounts,
            &Arc::new(i.st.clone()),
            &crate::serve::Queues::default(),
            &crate::cli::Lanes::new(),
        )
        .await;
        let n = drains.len();
        for d in drains {
            d.await.expect("the walk");
        }
        n
    }

    async fn texts(i: &Install, chat: ChatId) -> Vec<String> {
        i.deliver().await;
        i.texts("yuki", chat).await
    }

    /// **A message to a paused agent starts no turn, is kept, and is
    /// answered after the resume; "paused" is said once.**
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_waits_is_told_once_and_is_answered_after_the_resume() {
        let (mut i, says, chat) = yuki_and("pause-msg", "uh1").await;
        let key = InstanceKey::new("yuki", "uh1");
        assert!(ask(&i.home, &i.st.registry, &key, Want::Pause));
        yuki_says(&i, "uh1", chat, "are you there?").await;
        yuki_says(&i, "uh1", chat, "hello?").await;
        assert!(says.asks().is_empty(), "a turn started while it was paused");
        let said = texts(&i, chat).await;
        assert_eq!(
            said.iter().filter(|t| t.contains("is paused")).count(),
            1,
            "told once: {said:?}"
        );
        assert!(said.iter().all(|t| !t.contains("back now")), "{said:?}");
        let account = i.agent("uh1").0.account;
        assert_eq!(waiting_for(&i.home, account), 2);
        assert_eq!(
            queue_what_was_held(&i).await,
            0,
            "nothing while it is paused"
        );
        // Resumed.
        assert!(carry_out(&i.home, &mut i.st));
        assert!(ask(&i.home, &i.st.registry, &key, Want::Resume));
        assert!(carry_out(&i.home, &mut i.st));
        assert_eq!(queue_what_was_held(&i).await, 2, "both are queued again");
        assert!(!says.asks().is_empty(), "its turn ran");
        let said = texts(&i, chat).await;
        assert!(said.iter().any(|t| t.contains("back now")), "{said:?}");
        assert_eq!(waiting_for(&i.home, account), 0);
        assert_eq!(queue_what_was_held(&i).await, 0, "and only once");
        // A later pause says it again.
        assert!(ask(&i.home, &i.st.registry, &key, Want::Pause));
        carry_out(&i.home, &mut i.st);
        yuki_says(&i, "uh1", chat, "again?").await;
        let said = texts(&i, chat).await;
        assert_eq!(
            said.iter().filter(|t| t.contains("is paused")).count(),
            2,
            "{said:?}"
        );
    }

    /// **An agent being removed says nothing**, and what came for it is
    /// dropped with its account.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_being_removed_says_nothing_and_its_messages_are_dropped() {
        let (i, says, chat) = yuki_and("pause-removing", "uh2").await;
        let key = InstanceKey::new("yuki", "uh2");
        assert!(ask(&i.home, &i.st.registry, &key, Want::Remove));
        assert!(
            !ask(&i.home, &i.st.registry, &key, Want::Resume),
            "a removal is for good"
        );
        yuki_says(&i, "uh2", chat, "are you there?").await;
        assert!(says.asks().is_empty());
        let said = texts(&i, chat).await;
        assert!(
            said.iter().all(|t| !t.contains("paused")),
            "no line from it: {said:?}"
        );
        let account = i.agent("uh2").0.account;
        assert_eq!(waiting_for(&i.home, account), 1);
        drop_for(&i.home, account, &key);
        assert_eq!(waiting_for(&i.home, account), 0);
    }

    /// **A wait that began under a pause ends, `false`, once the agent is
    /// removed**: the request that held it is taken off when a removal
    /// finishes and its line goes from the registry, and the turn waiting
    /// must be dropped, not let through.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_wait_ends_false_once_the_agent_is_removed() {
        let (mut i, _, _) = yuki_and("pause-wait-removed", "uh4").await;
        let key = InstanceKey::new("yuki", "uh4");
        crate::state::save_state(&i.home, &i.st).unwrap();
        assert!(!is_gone(&i.home, &key));
        assert!(ask(&i.home, &i.st.registry, &key, Want::Pause));
        let home = i.home.clone();
        let k = key.clone();
        let waiting = tokio::spawn(async move { wait_out(&home, &k).await });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!waiting.is_finished(), "it waits while paused");
        // The removal finishes: the request is taken off, the line is gone.
        requests(&i.home).update(|r| r.list.clear()).unwrap();
        i.st.registry.remove_instance(&key);
        crate::state::save_state(&i.home, &i.st).unwrap();
        let answers = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
            .await
            .expect("the wait ended")
            .unwrap();
        assert!(!answers, "a gone agent takes no turn");
        assert!(is_gone(&i.home, &key));
        assert!(holds_off(&i.home, &key));
    }

    /// **A row waits, untouched, while its agent is paused**, and runs once
    /// it is resumed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_waits_while_its_agent_is_paused_and_runs_after() {
        let (i, says, _) = yuki_and("pause-row", "uh3").await;
        let (inst, _) = i.agent("uh3");
        let conv = vilago_core::ConvId::direct(&inst.address, &address("yuki"));
        let id = vilago_core::Tasks::open(&i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: conv.clone(),
                by: Some(vilago_core::Party::Human {
                    human: vilago_core::HumanId("yuki".into()),
                }),
                verb: vilago_core::Verb::Do,
                pointer: vilago_core::Pointer::new("src/fib.go").unwrap(),
                to: vilago_core::Party::Agent {
                    instance: inst.key(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        crate::work::as_if_its_wake_started_it(&i.home);
        assert!(ask(&i.home, &i.st.registry, &inst.key(), Want::Pause));
        let work = crate::work::Work {
            handed_on: false,
            home: i.home.clone(),
            accounts: i.accounts.clone(),
            st: Arc::new(i.st.clone()),
            key: inst.key(),
            requester: Some(vilago_tools::Requester::Owner),
            unattended: false,
        };
        let row = id.clone();
        let turn = tokio::spawn(async move { crate::work::work_turn(&work, &row).await });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let t = vilago_core::Tasks::open(&i.home).unwrap();
        assert_eq!(
            t.row(&id).unwrap().unwrap().state,
            vilago_core::State::Open,
            "claimed while paused"
        );
        assert!(says.asks().is_empty(), "a turn started while paused");
        assert!(ask(&i.home, &i.st.registry, &inst.key(), Want::Resume));
        turn.await.expect("the turn").ok();
        crate::work::until_no_work_is_owed(&i.home).await;
        assert!(!says.asks().is_empty(), "its turn ran once it was resumed");
    }

    /// **A job that falls due while its agent is paused is skipped**: a
    /// recurring one takes its slot, a one-time one is recorded as missed,
    /// and no turn runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_due_while_its_agent_is_paused_is_skipped() {
        let (i, says, chat) = yuki_and("pause-job", "uh4").await;
        // The chat reaches the agent's account once it has been spoken in.
        yuki_says(&i, "uh4", chat, "hello").await;
        let (inst, _) = i.agent("uh4");
        let conv = vilago_core::ConvId::direct(&address("uh4"), &address("yuki"));
        let before = says.asks().len();
        let store = vilago_core::Schedules::open(&i.home).unwrap();
        let recurring = store
            .create(
                conv.clone(),
                "0 9 * * *".into(),
                "water".into(),
                true,
                vilago_core::HumanId("yuki".into()),
                None,
                None,
                false,
                vilago_core::now(),
            )
            .unwrap();
        let once = store
            .create(
                conv,
                "0 9 * * *".into(),
                "once".into(),
                false,
                vilago_core::HumanId("yuki".into()),
                None,
                Some(vilago_core::now()),
                false,
                vilago_core::now(),
            )
            .unwrap();
        assert!(ask(&i.home, &i.st.registry, &inst.key(), Want::Pause));
        let lanes = crate::cli::Lanes::new();
        let st = Arc::new(i.st.clone());
        for s in [&recurring, &once] {
            crate::serve::fire_due(&i.home, &i.accounts, &st, &lanes, s, vilago_core::now()).await;
        }
        assert_eq!(
            says.asks().len(),
            before,
            "a turn ran for a paused agent's job"
        );
        let acts = std::fs::read_to_string(i.home.join("schedules.jsonl")).unwrap();
        assert_eq!(
            acts.matches(r#""act":"fired""#).count(),
            1,
            "the recurring job's slot: {acts}"
        );
        assert!(
            acts.contains("was paused"),
            "the one-time job is missed, and why: {acts}"
        );
    }

    /// **In a group a paused agent takes no turn, is left out of the ring,
    /// and says it is paused only where it is named.**
    #[tokio::test(flavor = "multi_thread")]
    async fn in_a_group_it_takes_no_turn_and_speaks_only_when_named() {
        let mut i = Install::new("pause-group", &[("yuki", &["uh1", "uh2"])]).await;
        let log = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        {
            let log = log.clone();
            i.answer_with(move |key, _| {
                log.lock().unwrap().push(key.agent.0.clone());
                Arc::new(Says::new("here")) as Arc<dyn vilago_core::Runtime + Send + Sync>
            });
        }
        let crew = i.group("yuki", "crew", &["uh1", "uh2"]).await;
        let paused = InstanceKey::new("yuki", "uh2");
        assert!(ask(&i.home, &i.st.registry, &paused, Want::Pause));
        // Said to everybody: nothing from it, and nothing said for it.
        i.says("yuki", crew, "morning all").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        i.deliver().await;
        assert!(
            !log.lock().unwrap().iter().any(|a| a == "uh2"),
            "{:?}",
            log.lock().unwrap()
        );
        let said = i.texts("yuki", crew).await;
        assert!(
            said.iter().all(|t| !t.contains("is paused")),
            "told without being named: {said:?}"
        );
        // Named: still no turn, and it says it is paused, once.
        for text in ["@uh2 are you there?", "@uh2 hello?"] {
            i.says("yuki", crew, text).await;
            let arrived = i.deliver().await;
            i.walk(&arrived).await;
        }
        i.deliver().await;
        assert!(
            !log.lock().unwrap().iter().any(|a| a == "uh2"),
            "{:?}",
            log.lock().unwrap()
        );
        let said = i.texts("yuki", crew).await;
        assert_eq!(
            said.iter().filter(|t| t.contains("is paused")).count(),
            1,
            "{said:?}"
        );
        // The other one still answers when it is named.
        i.says("yuki", crew, "@uh1 are you there?").await;
        let arrived = i.deliver().await;
        i.walk(&arrived).await;
        assert!(
            log.lock().unwrap().iter().any(|a| a == "uh1"),
            "{:?}",
            log.lock().unwrap()
        );
    }
}
