//! **New turns held while an update waits** (#1637). The deploy replaces the
//! harness only when no turn is in flight (`ship.sh` refuses while
//! `in-flight/` holds a marker), and on a busy install some agent nearly
//! always is: base missed its 03:00 windows on 2026-11-14 and 11-15, held
//! from one long turn to the next. Nothing stopped a new turn from starting
//! while the update waited, so the gap never came.
//!
//! So the deploy writes [`MARKER`] in the home, holding `since <unix
//! seconds>`, and while it is there and under [`HOLD_AT_MOST`] old the
//! harness starts no new turn. A turn already running finishes. Held work
//! isn't lost:
//! - **a message** is kept in `held-for-update.json`, and queued by the tick
//!   once the hold is over, or at the next boot ([`crate::walk::queue_what_was_held`]);
//! - **a row** waits at the top of `work_turn`, untouched, and runs when the
//!   hold ends; a restart meanwhile finds it at boot as any row whose turn
//!   never began;
//! - **a next step, or a walk's next turn**, waits where it is, as a row
//!   does;
//! - **a scheduled job** stays due: the scheduler doesn't move its cursor
//!   while the hold lasts, so it fires once the hold is over.
//!
//! Nothing is said in chat: it is minutes at night, and a person sees a reply
//! a little later. The log says when a hold starts and ends, and when a
//! marker too old to keep is ignored.

use std::path::{Path, PathBuf};
use vilago_core::json;

/// The deploy's marker, in the home: `since <unix seconds>`.
pub(crate) const MARKER: &str = "updating";

/// **Past this, a marker is ignored** (#1637), with one line in the log: a
/// deploy that died without removing it can't stall the install. Boot
/// removes it besides.
pub(crate) const HOLD_AT_MOST: u64 = 90 * 60;

/// How often a held turn looks at the marker again.
#[cfg(not(test))]
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(15);
#[cfg(test)]
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(20);

/// What a home's marker says now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    None,
    Holding,
    TooOld,
}

/// **What the update's hold keeps per install** (#1661, step 6 in #1671), in
/// the install's registry where it was a static, by the same key.
#[derive(Default)]
struct Holds {
    /// **What the log last said of each home's hold**, so a start, an end and a
    /// marker too old are each said once. By home: the tests run many in one
    /// process.
    said: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Hold>>,
}

fn holds(home: &Path) -> &'static Holds {
    vilago_core::install::Install::of(home).get::<Holds>()
}

/// **Whether an update holds new turns in `home` now** (#1637): its marker
/// is there and under [`HOLD_AT_MOST`] old.
pub(crate) fn holding(home: &Path) -> bool {
    holding_at(home, vilago_core::now())
}

fn holding_at(home: &Path, now: u64) -> bool {
    let path = home.join(MARKER);
    // **When it was written**: as it says, or else when the file was made,
    // so a marker that says nothing readable still ends.
    let since = std::fs::read_to_string(&path).ok().map(|text| {
        text.trim()
            .strip_prefix("since ")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .or_else(|| {
                let made = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
                Some(made.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs())
            })
            .unwrap_or(now)
    });
    let hold = match since {
        None => Hold::None,
        Some(s) if now.saturating_sub(s) < HOLD_AT_MOST => Hold::Holding,
        Some(_) => Hold::TooOld,
    };
    say(home, hold, since.unwrap_or(now), now);
    hold == Hold::Holding
}

/// One line when `home`'s hold changes.
fn say(home: &Path, hold: Hold, since: u64, now: u64) {
    let mut said = holds(home).said.lock().unwrap_or_else(|e| e.into_inner());
    let before = said.get(home).copied().unwrap_or(Hold::None);
    if before == hold {
        return;
    }
    said.insert(home.to_path_buf(), hold);
    match hold {
        Hold::Holding => println!(
            "vilago: an update is waiting (since {since}): no new turn starts until it is \
             done, and running ones finish"
        ),
        Hold::None => println!("vilago: the update is no longer waiting; held work runs now"),
        Hold::TooOld => eprintln!(
            "vilago: {MARKER} is {} minutes old, past {}: ignored, and work goes on",
            now.saturating_sub(since) / 60,
            HOLD_AT_MOST / 60
        ),
    }
}

/// **Wait while an update holds new turns in `home`** (#1637): what a turn
/// that is about to start calls first. Returns at once when nothing holds.
pub(crate) async fn wait_out(home: &Path) {
    while holding(home) {
        tokio::time::sleep(LOOK_AGAIN).await;
    }
}

/// **Boot clears the marker** (#1637): a process that starts is the update
/// done, or a restart the deploy didn't make, and either way nothing waits.
pub(crate) fn clear_at_boot(home: &Path) {
    let path = home.join(MARKER);
    match std::fs::remove_file(&path) {
        Ok(()) => println!("vilago: an update's hold was left from before this boot; cleared"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!("vilago: could not clear {}: {e}", path.display()),
    }
    holds(home)
        .said
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(home);
}

/// The messages that came while an update waited: `(account, message id)`,
/// oldest first.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Held {
    #[serde(default)]
    messages: Vec<(u32, u32)>,
}

fn held(home: &Path) -> json::Store<Held> {
    json::Store::new(home.join("held-for-update.json"))
}

/// **Keep a message that came while an update waits** (#1637), on disk, so a
/// restart under the hold answers it too.
pub(crate) fn hold_message(home: &Path, account: u32, msg: u32) {
    let kept = held(home).update(|h| {
        if !h.messages.contains(&(account, msg)) {
            h.messages.push((account, msg));
        }
    });
    match kept {
        Ok(()) => {
            println!("vilago: message {msg} on account {account} waits for the update to be done")
        }
        Err(e) => eprintln!(
            "vilago: message {msg} on account {account} came while an update waited, and \
             could not be kept for later: {e:#}"
        ),
    }
}

/// **Take what an update's hold kept** (#1637), oldest first. Taken, not
/// read, before any of it runs, as `redo.json` is at boot.
pub(crate) fn take_held(home: &Path) -> Vec<(u32, u32)> {
    if !home.join("held-for-update.json").exists() {
        return Vec::new();
    }
    match held(home).update(|h| std::mem::take(&mut h.messages)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("vilago: could not read the messages an update's hold kept: {e:#}");
            Vec::new()
        }
    }
}

/// Write `home`'s marker as the deploy does: since `at`.
#[cfg(test)]
pub(crate) fn hold_since(home: &Path, at: u64) {
    std::fs::write(home.join(MARKER), format!("since {at}\n")).unwrap();
}

#[cfg(test)]
mod a_hold {
    use super::*;

    fn home(tag: &str) -> PathBuf {
        let h = vilago_core::test_support::scratch(tag);
        std::fs::create_dir_all(&h).unwrap();
        h
    }

    /// **Held under 90 minutes, and not from then on** (#1637): a deploy
    /// that died without removing its marker can't stall the install.
    #[test]
    fn a_marker_holds_for_ninety_minutes_and_no_longer() {
        let h = home("hold-cap");
        let now = 1_800_000_000;
        assert!(!holding_at(&h, now), "no marker, no hold");
        hold_since(&h, now);
        assert!(holding_at(&h, now));
        assert!(holding_at(&h, now + HOLD_AT_MOST - 1));
        assert!(!holding_at(&h, now + HOLD_AT_MOST), "too old: ignored");
        std::fs::remove_file(h.join(MARKER)).unwrap();
        assert!(!holding_at(&h, now));
    }

    /// **A marker that says nothing readable holds from when it was made**,
    /// so it still ends.
    #[test]
    fn a_marker_without_a_time_holds_from_when_it_was_made() {
        let h = home("hold-garbled");
        std::fs::write(h.join(MARKER), "soon").unwrap();
        let now = vilago_core::now();
        assert!(holding_at(&h, now));
        assert!(!holding_at(&h, now + HOLD_AT_MOST + 5));
    }

    /// **Boot clears the marker** (#1637): nothing holds after it.
    #[test]
    fn boot_clears_the_marker() {
        let h = home("hold-boot");
        hold_since(&h, vilago_core::now());
        assert!(holding(&h));
        clear_at_boot(&h);
        assert!(!h.join(MARKER).exists());
        assert!(!holding(&h));
        clear_at_boot(&h);
    }

    /// **A message kept under the hold is taken once** (#1637).
    #[test]
    fn a_kept_message_is_taken_once() {
        let h = home("hold-kept");
        assert!(take_held(&h).is_empty());
        hold_message(&h, 3, 41);
        hold_message(&h, 3, 41);
        hold_message(&h, 4, 41);
        assert_eq!(take_held(&h), [(3, 41), (4, 41)]);
        assert!(take_held(&h).is_empty());
    }
}

/// **Held work runs afterwards** (#1637): a message and a row that come
/// under the hold, once it is over and once after a restart under it.
#[cfg(test)]
mod held_work {
    use crate::hermetic::{address, Install, Says};
    use std::sync::Arc;

    /// An install where `agent` answers Yuki with `says`, and their one-to-one.
    async fn yuki_and(tag: &str, agent: &str) -> (Install, Arc<Says>, crate::dc::ChatId) {
        let mut i = Install::new(tag, &[("yuki", &[agent])]).await;
        let says = Arc::new(Says::new("after the update"));
        {
            let says = says.clone();
            i.answer_with(move |_, _| says.clone() as Arc<dyn vilago_core::Runtime + Send + Sync>);
        }
        let chat = i.one_to_one("yuki", agent).await;
        (i, says, chat)
    }

    /// Yuki's message to `agent`, arrived and queued as the event loop queues
    /// it; the walk it started has ended.
    async fn yuki_says(i: &Install, agent: &str, chat: crate::dc::ChatId, text: &str) {
        i.says("yuki", chat, text).await;
        let arrived = i.deliver().await;
        let a = arrived
            .iter()
            .find(|a| a.account.is_some())
            .expect("it reached the agent");
        let (inst, ctx) = i.agent(agent);
        let st = Arc::new(i.st.clone());
        let walk = crate::serve::queue_for_the_room(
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
        .await;
        walk.await.expect("the walk");
    }

    /// What the tick and boot queue (`queue_what_was_held`), on a process's
    /// own queues; how many walks it started, each ended.
    async fn queue_what_was_held(i: &Install) -> usize {
        let drains = crate::walk::queue_what_was_held(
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

    /// How many of Yuki's texts in `chat` are the agent's answer.
    async fn answers(i: &Install, chat: crate::dc::ChatId) -> usize {
        i.deliver().await;
        i.texts("yuki", chat)
            .await
            .iter()
            .filter(|t| t.contains("after the update"))
            .count()
    }

    /// **Under the hold no walk starts, and once it is over the message is
    /// answered**, once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_under_the_hold_is_answered_once_it_is_over() {
        let (i, says, chat) = yuki_and("hold-msg", "uh1").await;
        super::hold_since(&i.home, vilago_core::now());
        yuki_says(&i, "uh1", chat, "are you there?").await;
        assert!(says.asks().is_empty(), "a turn started under the hold");
        assert_eq!(queue_what_was_held(&i).await, 0, "queued while it holds");
        assert_eq!(answers(&i, chat).await, 0);
        std::fs::remove_file(i.home.join(super::MARKER)).unwrap();
        assert_eq!(queue_what_was_held(&i).await, 1, "queued once it was over");
        assert!(!says.asks().is_empty(), "its turn ran");
        assert_eq!(answers(&i, chat).await, 1);
        assert_eq!(queue_what_was_held(&i).await, 0, "and only once");
    }

    /// **A restart under the hold answers it at boot**: the marker is still
    /// there, boot clears it and queues what the hold kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_under_the_hold_is_answered_after_a_restart() {
        let (i, says, chat) = yuki_and("hold-msg-restart", "uh2").await;
        super::hold_since(&i.home, vilago_core::now());
        yuki_says(&i, "uh2", chat, "are you there?").await;
        assert!(says.asks().is_empty(), "a turn started under the hold");
        // The next process boots, as `run_inner` does: the hold cleared,
        // then what it kept queued.
        super::clear_at_boot(&i.home);
        assert_eq!(queue_what_was_held(&i).await, 1, "queued at boot");
        assert_eq!(answers(&i, chat).await, 1);
    }

    /// **A row under the hold waits untouched**: no turn, no claim, and it is
    /// among what boot hands out (`unhanded`) if the process restarts now.
    /// Once the hold is over, its turn runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_row_under_the_hold_waits_untouched_and_runs_once_it_is_over() {
        let (i, says, _) = yuki_and("hold-row", "uh3").await;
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
        super::hold_since(&i.home, vilago_core::now());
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
            "claimed under the hold"
        );
        assert!(says.asks().is_empty(), "a turn started under the hold");
        let vilago_core::Swept { all, rows } = t.sweep(vilago_core::Sweep::Boot).unwrap();
        assert!(
            vilago_core::unhanded(&all, &rows).contains(&id),
            "a restart now wouldn't hand it out at boot"
        );
        std::fs::remove_file(i.home.join(super::MARKER)).unwrap();
        turn.await.expect("the turn").ok();
        crate::work::until_no_work_is_owed(&i.home).await;
        assert!(
            !says.asks().is_empty(),
            "its turn ran once the hold was over"
        );
        assert_ne!(
            t.row(&id).unwrap().unwrap().state,
            vilago_core::State::Open,
            "not taken up"
        );
    }
}
