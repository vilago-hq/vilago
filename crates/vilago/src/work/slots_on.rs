//! **Slots on** (#2256 PR 5): section 10's tests 1, 2, 6, 7, 8 and 11 at
//! `"slots"`, which a config with no `mode` now is, through the
//! dispatcher; D7's taper; and j2's should on #2293 that a clash note on a
//! running row in a group says nothing there and wakes nobody.
//!
//! Each install here has a config that loads, with no `mode`: a home with
//! none is a test's, read as `"per-chat"` (`slots::Settings::read`), which
//! is how the lane tests before PR 5 stay as they are.

use super::*;
use crate::hermetic::{Install, Says};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vilago_core::{HumanId, Party, Pointer, TaskId};

/// **Pause and Remove stop the agent's running work** (#2256 PR 6). Its own
/// `cfg(test)`, so the production-source walk knows it for a test's.
#[cfg(test)]
mod pausing;

type Rt = Arc<dyn vilago_core::Runtime + Send + Sync>;

/// Every wait here is bounded, well short of how long a held turn holds.
const WITHIN: Duration = Duration::from_secs(20);

/// A provider that loads, so the `[work]` after it is read.
const PROVIDER: &str = "[providers.local]\nkind = \"openai-compatible\"\n\
                        base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n";

/// **A work runtime that holds each row's first turn until let go**, then
/// closes the row; a later turn on it closes it at once. A turn may write
/// a file first, as a turn on a row in the room's folder would.
#[derive(Default)]
struct Holds {
    /// Every turn's row, as it started.
    seen: Mutex<Vec<String>>,
    /// The rows whose first turn is held: taken as it starts.
    hold: Mutex<BTreeSet<String>>,
    /// The rows whose held turn may end.
    go: Mutex<BTreeSet<String>>,
    /// Every held turn may end.
    all_go: AtomicBool,
    /// What a row's turn writes as it starts: the path, and the text.
    writes: Mutex<BTreeMap<String, (std::path::PathBuf, String)>>,
}

impl vilago_core::Runtime for Holds {
    fn name(&self) -> &str {
        "holds"
    }
    fn continuity(&self) -> vilago_core::Continuity {
        vilago_core::Continuity::Harness
    }
    fn tool_reach(&self) -> vilago_core::ToolReach {
        vilago_core::ToolReach::Surface
    }
    fn ask(&self, ask: vilago_core::Ask<'_>) -> Result<vilago_core::Answer> {
        let id = ask
            .message
            .split('[')
            .filter_map(|s| s.split(']').next())
            .find(|s| s.starts_with('t') && s[1..].chars().all(|c| c.is_ascii_digit()))
            .unwrap_or("?")
            .to_string();
        self.seen.lock().unwrap().push(id.clone());
        if let Some((path, text)) = self.writes.lock().unwrap().remove(&id) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        }
        if self.hold.lock().unwrap().remove(&id) {
            // Past every wait here, so a failing test ends soon after.
            let until = std::time::Instant::now() + WITHIN + Duration::from_secs(5);
            while !self.go.lock().unwrap().contains(&id)
                && !self.all_go.load(Ordering::SeqCst)
                && std::time::Instant::now() < until
            {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        ask.tools.call(
            "task_act",
            &serde_json::json!({"id": id, "act": "close", "note": "Done."}),
        );
        Ok(vilago_core::Answer {
            text: "done".into(),
            added: vec![
                vilago_core::history::Entry::user(ask.message),
                vilago_core::history::Entry::assistant("done"),
            ],
            handle: None,
            usage: None,
            tool_calls: 1,
        })
    }
}

/// An install with Yuki's agents, their work turns on one [`Holds`], and a
/// config with `work` after its provider.
struct On {
    i: Install,
    rt: Arc<Holds>,
    keys: Vec<InstanceKey>,
}

async fn install(tag: &str, agents: &[&str], work: &str) -> On {
    let mut i = Install::new(tag, &[("yuki", agents)]).await;
    let keys: Vec<InstanceKey> = agents.iter().map(|a| i.agent(a).0.key()).collect();
    let rt = Arc::new(Holds::default());
    let (r, mine) = (rt.clone(), keys.clone());
    i.answer_with(move |k, phase| -> Rt {
        match phase {
            Phase::Work { .. } if mine.contains(k) => r.clone(),
            _ => Arc::new(Says::new("done")),
        }
    });
    as_if_its_wake_started_it(&i.home);
    std::fs::write(i.home.join("config.toml"), format!("{PROVIDER}{work}")).unwrap();
    On { i, rt, keys }
}

impl On {
    /// The one-to-one of Yuki's with agent `a`.
    fn seat(&self, a: usize) -> ConvId {
        seat_of(&self.i.st.registry, &self.keys[a]).unwrap()
    }

    /// Yuki's group with agent `a` in it, said hello in: its chat, and its
    /// room.
    async fn group(&self, a: usize, name: &str) -> (deltachat::chat::ChatId, ConvId) {
        let agent = self.keys[a].agent.0.clone();
        let chat = self.i.group("yuki", name, &[agent.as_str()]).await;
        self.i.says("yuki", chat, "hello").await;
        self.i.deliver().await;
        let room = ConvId(
            deltachat::chat::Chat::load_from_db(self.i.person("yuki"), chat)
                .await
                .unwrap()
                .grpid,
        );
        (chat, room)
    }

    /// A row of Yuki's for agent `a`, raised in `room`, its first turn held.
    fn row(&self, a: usize, room: &ConvId, pointer: &str) -> TaskId {
        let id = vilago_core::Tasks::open(&self.i.home)
            .unwrap()
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(yuki()),
                verb: vilago_core::Verb::Do,
                pointer: Pointer::new(pointer).unwrap(),
                to: Party::Agent {
                    instance: self.keys[a].clone(),
                },
                ..Default::default()
            })
            .unwrap()
            .id;
        self.rt.hold.lock().unwrap().insert(id.0.clone());
        id
    }

    /// Agent `a`'s rows handed to its work.
    fn hand(&self, a: usize, ids: &[&TaskId]) {
        work_each_room(
            Work {
                handed_on: false,
                home: self.i.home.clone(),
                accounts: self.i.accounts.clone(),
                st: Arc::new(self.i.st.clone()),
                key: self.keys[a].clone(),
                requester: Some(Requester::Owner),
                unattended: false,
            },
            ids.iter().map(|id| (*id).clone()).collect(),
            Again::Always,
        );
    }

    /// Yuki marks `id` on his card's path.
    fn mark(&self, id: &TaskId, room: &ConvId, action: vilago_core::Action) {
        vilago_core::Tasks::open(&self.i.home)
            .unwrap()
            .apply(
                id,
                room,
                &yuki(),
                action,
                vilago_core::mark(action, HumanId("yuki".into())).unwrap(),
                None,
                None,
            )
            .unwrap();
    }

    fn let_go(&self, id: &TaskId) {
        self.rt.go.lock().unwrap().insert(id.0.clone());
    }

    /// The rows whose turn has started, each once.
    fn started(&self) -> BTreeSet<String> {
        self.rt.seen.lock().unwrap().iter().cloned().collect()
    }

    fn seen(&self) -> Vec<String> {
        self.rt.seen.lock().unwrap().clone()
    }

    /// The rows with a slot now.
    fn running(&self) -> BTreeSet<String> {
        slots::running(&self.i.home)
            .into_iter()
            .map(|r| r.row.0)
            .filter(|r| !r.starts_with("|next "))
            .collect()
    }

    fn row_now(&self, id: &TaskId) -> vilago_core::Row {
        vilago_core::Tasks::open(&self.i.home)
            .unwrap()
            .row(id)
            .unwrap()
            .unwrap()
    }

    /// Wait until `now` holds, or fail saying `what`.
    async fn until(&self, what: &str, now: impl Fn() -> bool) {
        let until = std::time::Instant::now() + WITHIN;
        while !now() {
            assert!(
                std::time::Instant::now() < until,
                "{what}: started {:?}, running {:?}, waiting {:?}",
                self.started(),
                self.running(),
                dispatcher::waiting(&self.i.home)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Why `id` waits in its queue, once the dispatcher has said.
    async fn waits_for(&self, id: &TaskId) -> slots::Wait {
        let until = std::time::Instant::now() + WITHIN;
        loop {
            let now = dispatcher::waiting(&self.i.home);
            if let Some((_, Some(w))) = now.iter().find(|(r, _)| *r == id.0) {
                return w.clone();
            }
            assert!(
                std::time::Instant::now() < until,
                "{} never waited: {now:?}",
                id.0
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Every held turn let go, and all the work done.
    async fn done(&self) {
        self.rt.all_go.store(true, Ordering::SeqCst);
        tokio::time::timeout(WITHIN, until_no_work_is_owed(&self.i.home))
            .await
            .expect("the work is done");
    }
}

fn yuki() -> Party {
    Party::Human {
        human: HumanId("yuki".into()),
    }
}

fn set(ids: &[&TaskId]) -> BTreeSet<String> {
    ids.iter().map(|r| r.0.clone()).collect()
}

/// The decisions said in `room` that hold `part`, now.
fn said_now(home: &Path, room: &ConvId, part: &str) -> Vec<String> {
    Timeline::open(home, room)
        .unwrap()
        .read_all()
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.kind {
            EventKind::Decision { what, .. } if what.contains(part) => Some(what),
            _ => None,
        })
        .collect()
}

/// The same, once there is one, or none after [`WITHIN`].
async fn said_in(home: &Path, room: &ConvId, part: &str) -> Vec<String> {
    let until = std::time::Instant::now() + WITHIN;
    loop {
        let said = said_now(home, room, part);
        if !said.is_empty() || std::time::Instant::now() > until {
            return said;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// **Three rows in one chat run at once, and a fourth waits with its line**
/// (section 10's test 1, and j2's must through the dispatcher). With no
/// `mode`, q1 runs three of its rows in Yuki's one-to-one
/// before any ends. The fourth waits for q1's cap, unclaimed, and its chat
/// is told once, naming the three by title and no count (Q5). It starts
/// when one ends.
#[tokio::test(flavor = "multi_thread")]
async fn three_rows_in_one_chat_run_at_once_and_a_fourth_waits_with_its_line() {
    let s = install("slots-three", &["q1"], "[work]\ninstall_at_once = 8\n").await;
    let seat = s.seat(0);
    let r: Vec<TaskId> = ["one.md", "two.md", "three.md", "four.md"]
        .iter()
        .map(|p| s.row(0, &seat, p))
        .collect();
    s.hand(0, &r.iter().collect::<Vec<_>>());
    s.until("three start before any ends", || {
        s.started() == set(&[&r[0], &r[1], &r[2]])
    })
    .await;
    assert_eq!(s.waits_for(&r[3]).await, slots::Wait::Agent(3));
    assert_eq!(s.row_now(&r[3]).state, vilago_core::State::Open);
    assert_eq!(
        said_in(&s.i.home, &seat, "waits: I'm already on").await,
        vec![
            "[q1] ⏸️ \"four.md\" waits: I'm already on \"one.md\", \"two.md\" and \"three.md\". \
             I'll start it when one's done."
                .to_string()
        ]
    );
    assert_eq!(
        s.running(),
        set(&[&r[0], &r[1], &r[2]]),
        "the fourth still waits"
    );
    s.let_go(&r[1]);
    s.until("the fourth starts when one ends", || {
        s.started().contains(&r[3].0)
    })
    .await;
    s.done().await;
    for id in &r {
        assert_eq!(s.row_now(id).state, vilago_core::State::Closed, "{}", id.0);
    }
    assert_eq!(
        said_now(&s.i.home, &seat, "waits: I'm already on").len(),
        1,
        "said once"
    );
}

/// **The caps** (section 10's test 2). Every agent's cap is 3, and nobody
/// sets it (the owner, 20 Dec 22:57). At `install_at_once = 4`, q1's
/// fourth row waits for q1 and gets one line; q2's first row takes the
/// server's last place, and its second waits for the server, across
/// agents, with its own line. When one of q1's ends, its fourth starts,
/// being first in line, and q2's still waits for room; when q2's first
/// ends, its second starts.
#[tokio::test(flavor = "multi_thread")]
async fn at_a_cap_the_next_row_waits_with_one_line_and_the_install_cap_holds_across_agents() {
    let s = install("slots-caps", &["q1", "q2"], "[work]\ninstall_at_once = 4\n").await;
    let (s1, s2) = (s.seat(0), s.seat(1));
    let a: Vec<TaskId> = ["a1.md", "a2.md", "a3.md", "a4.md"]
        .iter()
        .map(|p| s.row(0, &s1, p))
        .collect();
    let b: Vec<TaskId> = ["b1.md", "b2.md"]
        .iter()
        .map(|p| s.row(1, &s2, p))
        .collect();
    s.hand(0, &a.iter().collect::<Vec<_>>());
    s.until("q1 runs three", || {
        s.started() == set(&[&a[0], &a[1], &a[2]])
    })
    .await;
    assert_eq!(s.waits_for(&a[3]).await, slots::Wait::Agent(3));
    s.hand(1, &b.iter().collect::<Vec<_>>());
    s.until("q2 runs one, filling the server", || {
        s.started() == set(&[&a[0], &a[1], &a[2], &b[0]])
    })
    .await;
    assert_eq!(s.waits_for(&b[1]).await, slots::Wait::Install(4));
    assert_eq!(
        said_in(&s.i.home, &s1, "\"a4.md\" waits").await,
        vec![
            "[q1] ⏸️ \"a4.md\" waits: I'm already on \"a1.md\", \"a2.md\" and \"a3.md\". \
             I'll start it when one's done."
                .to_string()
        ]
    );
    assert_eq!(
        said_in(&s.i.home, &s2, "\"b2.md\" waits").await,
        vec![
            "[q2] ⏸️ \"b2.md\" waits: this server is running as much work as it can. I'll \
             start it when there's room."
                .to_string()
        ]
    );
    s.let_go(&a[0]);
    s.until("q1's fourth starts", || s.started().contains(&a[3].0))
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !s.started().contains(&b[1].0),
        "q2's second started past the server's cap"
    );
    s.let_go(&b[0]);
    s.until("q2's second starts", || s.started().contains(&b[1].0))
        .await;
    s.done().await;
    for id in a.iter().chain(&b) {
        assert_eq!(s.row_now(id).state, vilago_core::State::Closed, "{}", id.0);
    }
    assert_eq!(said_now(&s.i.home, &s1, "\"a4.md\" waits").len(), 1);
    assert_eq!(said_now(&s.i.home, &s2, "\"b2.md\" waits").len(), 1);
}

/// **Stops** (section 10's test 6; D6). Of three rows running, Yuki's
/// cancel stops only its own. A stat with a free slot pauses nothing. A
/// stat at the cap pauses exactly one: the newest plain row in its chat,
/// not the older ones. The stat starts, with no "waits" line, and the
/// paused row goes back first, ahead of a plain row that waited before it,
/// saying nothing of the cap either. An agent has one stat at a time, so
/// the first ends before the second is marked.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_stops_only_its_row_and_a_stat_pauses_one_only_at_the_cap() {
    let s = install("slots-stops", &["q1"], "[work]\ninstall_at_once = 8\n").await;
    let seat = s.seat(0);
    let (a, b, c) = (
        s.row(0, &seat, "a.md"),
        s.row(0, &seat, "b.md"),
        s.row(0, &seat, "c.md"),
    );
    s.hand(0, &[&a, &b, &c]);
    s.until("three run", || s.started() == set(&[&a, &b, &c]))
        .await;
    vilago_core::Tasks::open(&s.i.home)
        .unwrap()
        .append(
            &a,
            &seat,
            Some(yuki()),
            vilago_core::TaskAct::Cancelled {
                note: None,
                stopped_for: None,
                replaced_by: None,
            },
        )
        .unwrap();
    s.until("the cancelled row's turn stops", || {
        s.running() == set(&[&b, &c])
    })
    .await;
    for id in [&b, &c] {
        assert_eq!(s.row_now(id).state, vilago_core::State::Claimed);
    }
    // A stat with a free slot.
    let first = s.row(0, &seat, "first-stat.md");
    s.mark(&first, &seat, vilago_core::Action::Stat);
    s.hand(0, &[&first]);
    s.until("the stat starts beside them", || {
        s.started().contains(&first.0)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(
        s.running(),
        set(&[&b, &c, &first]),
        "a stat with room paused one"
    );
    for id in [&b, &c] {
        assert!(s.row_now(id).paused.is_none(), "{} was paused", id.0);
    }
    s.let_go(&first);
    s.until("the first stat ends", || {
        s.row_now(&first).state == vilago_core::State::Closed && s.running() == set(&[&b, &c])
    })
    .await;
    // Three plain rows run, a fourth waits at the cap, and then a stat comes.
    let e = s.row(0, &seat, "e.md");
    s.hand(0, &[&e]);
    s.until("three run again", || s.started().contains(&e.0))
        .await;
    let d = s.row(0, &seat, "d.md");
    s.rt.hold.lock().unwrap().remove(&d.0);
    s.hand(0, &[&d]);
    assert_eq!(s.waits_for(&d).await, slots::Wait::Agent(3));
    let second = s.row(0, &seat, "second-stat.md");
    s.mark(&second, &seat, vilago_core::Action::Stat);
    s.hand(0, &[&second]);
    s.until("the stat at the cap starts", || {
        s.started().contains(&second.0)
    })
    .await;
    s.until("the newest is paused", || {
        s.running() == set(&[&b, &c, &second])
    })
    .await;
    let paused = s.row_now(&e);
    assert_eq!(
        paused.paused.as_ref(),
        Some(&second),
        "the newest plain row"
    );
    assert_eq!(paused.state, vilago_core::State::Claimed);
    for id in [&b, &c] {
        assert!(s.row_now(id).paused.is_none(), "{} was paused too", id.0);
    }
    assert!(
        said_now(&s.i.home, &seat, "\"second-stat.md\" waits").is_empty(),
        "the stat said it waits"
    );
    // The paused row goes back first.
    s.let_go(&b);
    s.until("the paused row and the plain one run", || {
        s.row_now(&e).state == vilago_core::State::Closed
            && s.row_now(&d).state == vilago_core::State::Closed
    })
    .await;
    let seen = s.seen();
    let back = seen.iter().rposition(|r| *r == e.0).unwrap();
    let plain = seen.iter().position(|r| *r == d.0).unwrap();
    assert!(
        back < plain,
        "the paused row went back after the plain one: {seen:?}"
    );
    assert!(
        said_now(&s.i.home, &seat, "\"e.md\" waits").is_empty(),
        "the paused row was told of the cap"
    );
    assert_eq!(said_now(&s.i.home, &seat, "\"d.md\" waits").len(), 1);
    s.done().await;
    assert_eq!(
        s.row_now(&a).state,
        vilago_core::State::Cancelled,
        "the cancel stands"
    );
}

/// **Deploys** (section 10's test 7; D7). With three of q1's rows running,
/// an update's hold starts none new, though one has ended and its slot is
/// free; the running ones finish. q1's in-flight marker, which the deploy
/// reads, is there until the last of them ends, and the held row starts
/// once the hold is gone.
#[tokio::test(flavor = "multi_thread")]
async fn with_three_running_an_update_starts_none_new_and_the_marker_clears_after_the_last() {
    let s = install("slots-update", &["q1"], "[work]\ninstall_at_once = 8\n").await;
    let seat = s.seat(0);
    let r: Vec<TaskId> = ["r1.md", "r2.md", "r3.md"]
        .iter()
        .map(|p| s.row(0, &seat, p))
        .collect();
    s.hand(0, &r.iter().collect::<Vec<_>>());
    // Started: the turn marks it in flight before it asks.
    s.until("three run", || s.started() == set(&[&r[0], &r[1], &r[2]]))
        .await;
    let marker = in_flight_dir(&s.i.home).join(&s.keys[0].agent.0);
    assert!(marker.exists(), "q1 is in flight");
    crate::updating::hold_since(&s.i.home, vilago_core::now());
    s.let_go(&r[0]);
    s.until("the first ends", || !s.running().contains(&r[0].0))
        .await;
    let later = s.row(0, &seat, "later.md");
    s.hand(0, &[&later]);
    assert_eq!(s.waits_for(&later).await, slots::Wait::Update);
    s.let_go(&r[1]);
    s.until("the second ends", || !s.running().contains(&r[1].0))
        .await;
    assert!(marker.exists(), "the marker cleared under a running turn");
    s.let_go(&r[2]);
    s.until("the last ends", || s.running().is_empty()).await;
    assert!(!marker.exists(), "the marker outlived the last turn");
    assert!(
        !s.started().contains(&later.0),
        "a turn started under the hold"
    );
    std::fs::remove_file(s.i.home.join(crate::updating::MARKER)).unwrap();
    s.let_go(&later);
    s.done().await;
    assert_eq!(s.row_now(&later).state, vilago_core::State::Closed);
}

/// **Restarts** (section 10's test 8; D7). Four of q1's rows were being
/// worked when the process stopped. Boot hands each back once, to the
/// queues: three start, within the cap, and the fourth waits for one. Each
/// is counted once toward giving up, and each is worked once.
#[tokio::test(flavor = "multi_thread")]
async fn interrupted_rows_are_each_picked_up_once_within_the_cap() {
    let s = install("slots-restart", &["q1"], "[work]\ninstall_at_once = 8\n").await;
    let seat = s.seat(0);
    let tasks = vilago_core::Tasks::open(&s.i.home).unwrap();
    let r: Vec<TaskId> = ["r1.md", "r2.md", "r3.md", "r4.md"]
        .iter()
        .map(|p| {
            let id = s.row(0, &seat, p);
            tasks
                .append(
                    &id,
                    &seat,
                    Some(Party::Agent {
                        instance: s.keys[0].clone(),
                    }),
                    vilago_core::TaskAct::Claimed,
                )
                .unwrap();
            id
        })
        .collect();
    recover_dropped_work(vilago_home::here::Here::new(
        &s.i.home,
        &s.i.accounts,
        &s.i.st,
    ))
    .await
    .unwrap();
    s.until("three start", || s.started() == set(&[&r[0], &r[1], &r[2]]))
        .await;
    assert_eq!(s.waits_for(&r[3]).await, slots::Wait::Agent(3));
    for id in &r {
        let resumed = tasks
            .history(id)
            .unwrap()
            .iter()
            .filter(|t| vilago_core::resumed(t))
            .count();
        assert_eq!(resumed, 1, "{} counted {resumed} times", id.0);
    }
    s.done().await;
    let seen = s.seen();
    for id in &r {
        assert_eq!(
            seen.iter().filter(|x| **x == id.0).count(),
            1,
            "{} worked other than once: {seen:?}",
            id.0
        );
        assert_eq!(s.row_now(id).state, vilago_core::State::Closed);
    }
}

/// **Privacy** (section 10's test 11; #1826). q1 runs a row in Yuki's
/// one-to-one and two in a group. A third in the group waits for q1's cap,
/// and the group is told the two it may see by title, and the other as
/// "one in another chat": never the one-to-one's title.
#[tokio::test(flavor = "multi_thread")]
async fn a_cap_line_in_a_group_names_no_row_its_people_cant_see() {
    let s = install("slots-privacy", &["q1"], "[work]\ninstall_at_once = 8\n").await;
    let seat = s.seat(0);
    let (chat, crew) = s.group(0, "crew").await;
    let secret = s.row(0, &seat, "SECRETMARKER.md");
    s.hand(0, &[&secret]);
    s.until("the one-to-one's row runs", || {
        s.running() == set(&[&secret])
    })
    .await;
    let c: Vec<TaskId> = ["crew-one.md", "crew-two.md", "crew-three.md"]
        .iter()
        .map(|p| s.row(0, &crew, p))
        .collect();
    s.hand(0, &c.iter().collect::<Vec<_>>());
    s.until("two of the group's run", || {
        s.running() == set(&[&secret, &c[0], &c[1]])
    })
    .await;
    assert_eq!(s.waits_for(&c[2]).await, slots::Wait::Agent(3));
    assert_eq!(
        said_in(&s.i.home, &crew, "waits: I'm already on").await,
        vec![
            "[q1] ⏸️ \"crew-three.md\" waits: I'm already on \"crew-one.md\", \"crew-two.md\" \
             and one in another chat. I'll start it when one's done."
                .to_string()
        ]
    );
    // The line is on the timeline before it's sent: wait for it to land.
    let until = std::time::Instant::now() + WITHIN;
    let texts = loop {
        s.i.deliver().await;
        let texts = s.i.texts("yuki", chat).await;
        if texts.iter().any(|t| t.contains("crew-three.md")) {
            break texts;
        }
        assert!(
            std::time::Instant::now() < until,
            "the line never reached the group: {texts:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        !texts.iter().any(|t| t.contains("SECRETMARKER")),
        "{texts:?}"
    );
    s.done().await;
}

/// **The taper** (D7). At noon q1 runs two rows. From 02:00, in the
/// operator's time, they go on running, but a third waits, saying until
/// when, and still waits after one ends: q1 counts as 1. It starts once
/// both have.
#[tokio::test(flavor = "multi_thread")]
async fn in_the_taper_running_turns_go_on_and_a_new_one_waits_until_its_cap_of_one() {
    let s = install("slots-taper", &["q1"], "[work]\ninstall_at_once = 8\n").await;
    let seat = s.seat(0);
    let (a, b) = (s.row(0, &seat, "a.md"), s.row(0, &seat, "b.md"));
    s.hand(0, &[&a, &b]);
    s.until("two run", || s.running() == set(&[&a, &b])).await;
    slots::set_minute(&s.i.home, 2 * 60 + 30);
    let c = s.row(0, &seat, "c.md");
    s.hand(0, &[&c]);
    assert_eq!(s.waits_for(&c).await, slots::Wait::Taper);
    assert_eq!(
        said_in(&s.i.home, &seat, "\"c.md\" waits").await,
        vec!["[q1] ⏸️ \"c.md\" waits until after tonight's update, about 03:45.".to_string()]
    );
    assert_eq!(s.running(), set(&[&a, &b]), "a running turn was stopped");
    s.let_go(&a);
    s.until("one ends", || !s.running().contains(&a.0)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!s.started().contains(&c.0), "started past the taper's 1");
    s.let_go(&b);
    s.until("the third starts", || s.started().contains(&c.0))
        .await;
    s.done().await;
    assert_eq!(said_now(&s.i.home, &seat, "\"c.md\" waits").len(), 1);
}

/// **A clash note on a running row in a group says nothing there and wakes
/// nobody** (j2's should on #2293; D10). Two of q1's rows run in a group;
/// the later changes `docs/shared.md`. When the earlier ends, both rows get
/// the note, the later while it still runs, and its turn isn't stopped. The
/// group gets no line of it, and handing out wakes starts no turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_clash_note_in_a_group_says_nothing_there_and_wakes_nobody() {
    let s = install(
        "slots-clash-group",
        &["q1"],
        "[work]\ninstall_at_once = 8\n",
    )
    .await;
    let (chat, crew) = s.group(0, "crew").await;
    let folder = vilago_tools::room_dir(&s.i.home, &crew).unwrap();
    let (a, b) = (s.row(0, &crew, "a.md"), s.row(0, &crew, "b.md"));
    s.rt.writes
        .lock()
        .unwrap()
        .insert(b.0.clone(), (folder.join("docs/shared.md"), "b's".into()));
    s.hand(0, &[&a]);
    s.until("the first runs", || s.started() == set(&[&a]))
        .await;
    s.hand(0, &[&b]);
    s.until("both run", || s.started() == set(&[&a, &b])).await;
    s.let_go(&a);
    let noted = |id: &TaskId| {
        s.row_now(id).notes.iter().any(|n| {
            n.text
                .contains("`docs/shared.md` changed while two of your turns ran here")
        })
    };
    s.until("both rows are noted", || noted(&a) && noted(&b))
        .await;
    s.until("the earlier's slot is given back", || {
        s.running() == set(&[&b])
    })
    .await;
    assert_eq!(s.row_now(&b).state, vilago_core::State::Claimed);
    let before = s.seen();
    tokio::time::timeout(WITHIN, deliver_wakes(&s.i.home, &s.i.accounts, &s.i.st))
        .await
        .unwrap()
        .unwrap();
    s.i.deliver().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(s.seen(), before, "a turn was woken");
    let texts = s.i.texts("yuki", chat).await;
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("changed while") || t.contains("shared.md")),
        "{texts:?}"
    );
    s.done().await;
}

/// **Near a plan limit on `local`'s entry until `until`**, as a Claude
/// turn's warning leaves it (#2256 PR 9).
fn near(s: &On, until: u64) {
    crate::holds::note_rates(
        &s.i.home,
        &crate::holds::Entry {
            paid_by: None,
            name: "local".into(),
        },
        &[crate::holds::Rate {
            level: crate::holds::Level::Warning,
            kind: "five_hour".into(),
            resets_at: Some(until),
        }],
        vilago_core::now(),
    );
}

/// What the line near a plan limit says for `title`, the reset in Yuki's
/// time as the taper's line is.
fn near_line(s: &On, title: &str, until: u64) -> String {
    let when = crate::refusals::clock(&s.i.home, &HumanId("yuki".into()))(until);
    format!(
        "[q1] ⏸️ \"{title}\" waits: your Claude plan is near its limit, so I'm doing one task \
         at a time until {when}."
    )
}

/// **Near a plan limit, work goes one at a time, and says so once** (#2256
/// PR 9, D9; section 10's test 10). With the entry near, the first row
/// starts, and the next two wait for it, each told once in its chat. The
/// running one isn't stopped. One starts when it ends, and the other still
/// waits: one at a time, though the caps allow three.
#[tokio::test(flavor = "multi_thread")]
async fn near_a_plan_limit_work_goes_one_at_a_time_with_one_line_each() {
    let s = install("slots-near", &["q1"], "[work]\ninstall_at_once = 8\n").await;
    let seat = s.seat(0);
    let until = vilago_core::now() + 3 * 3600;
    near(&s, until);
    let (a, b, c) = (
        s.row(0, &seat, "a.md"),
        s.row(0, &seat, "b.md"),
        s.row(0, &seat, "c.md"),
    );
    s.hand(0, &[&a]);
    s.until("a runs", || s.running() == set(&[&a])).await;
    s.hand(0, &[&b, &c]);
    assert_eq!(s.waits_for(&b).await, slots::Wait::Near(1));
    assert_eq!(s.waits_for(&c).await, slots::Wait::Near(1));
    for (t, _) in [("b.md", &b), ("c.md", &c)] {
        assert_eq!(
            said_in(&s.i.home, &seat, &format!("\"{t}\" waits")).await,
            vec![near_line(&s, t, until)]
        );
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(s.running(), set(&[&a]), "one at a time, a not stopped");
    s.let_go(&a);
    s.until("one of them starts", || {
        s.started().contains(&b.0) || s.started().contains(&c.0)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !(s.started().contains(&b.0) && s.started().contains(&c.0)),
        "both started: {:?}",
        s.started()
    );
    s.done().await;
    for t in ["b.md", "c.md"] {
        assert_eq!(
            said_now(&s.i.home, &seat, &format!("\"{t}\" waits")).len(),
            1,
            "said once"
        );
    }
}

/// **An `allowed` for the same type clears it, and the waiting rows start
/// within the caps** (#2256 PR 9, D9), the running one still running; and a
/// warning that has reached its reset is no warning.
#[tokio::test(flavor = "multi_thread")]
async fn an_allowed_event_ends_the_back_off_and_the_waiting_rows_start() {
    let s = install(
        "slots-near-clears",
        &["q1"],
        "[work]\ninstall_at_once = 8\n",
    )
    .await;
    let seat = s.seat(0);
    near(&s, vilago_core::now() + 3 * 3600);
    let (a, b, c) = (
        s.row(0, &seat, "a.md"),
        s.row(0, &seat, "b.md"),
        s.row(0, &seat, "c.md"),
    );
    s.hand(0, &[&a]);
    s.until("a runs", || s.running() == set(&[&a])).await;
    s.hand(0, &[&b, &c]);
    assert_eq!(s.waits_for(&b).await, slots::Wait::Near(1));
    crate::holds::note_rates(
        &s.i.home,
        &crate::holds::Entry {
            paid_by: None,
            name: "local".into(),
        },
        &[crate::holds::Rate {
            level: crate::holds::Level::Allowed,
            kind: "five_hour".into(),
            resets_at: None,
        }],
        vilago_core::now(),
    );
    s.until("all three run", || s.running() == set(&[&a, &b, &c]))
        .await;
    s.done().await;
}

/// **At `"per-chat"` too, near holds work on the entry to one at a time**
/// (#2256 PR 9, D9): a row in another chat, which the lanes would run
/// beside, waits for the one running.
#[tokio::test(flavor = "multi_thread")]
async fn at_per_chat_near_a_plan_limit_still_holds_work_to_one_at_a_time() {
    let s = install(
        "slots-near-per-chat",
        &["q1"],
        "[work]\nmode = \"per-chat\"\n",
    )
    .await;
    let seat = s.seat(0);
    let (_, group) = s.group(0, "crew").await;
    near(&s, vilago_core::now() + 3 * 3600);
    let (a, b) = (s.row(0, &seat, "a.md"), s.row(0, &group, "b.md"));
    s.hand(0, &[&a]);
    s.until("a runs", || s.running() == set(&[&a])).await;
    s.hand(0, &[&b]);
    assert_eq!(s.waits_for(&b).await, slots::Wait::Near(1));
    s.let_go(&a);
    s.until("b starts when a ends", || s.started().contains(&b.0))
        .await;
    s.done().await;
}

/// **At the reset a held entry's rows start within the caps, not all at
/// once** (#2256 PR 9, D9; section 10's test 10). Four rows wait unclaimed
/// on a held entry, and none is asked. When the hold falls due and its rows
/// are handed back, three start (the agent's cap) and the fourth waits for
/// one to end.
#[tokio::test(flavor = "multi_thread")]
async fn at_the_reset_a_held_entrys_rows_start_within_the_caps_not_all_at_once() {
    let s = install("slots-held-reset", &["q1"], "[work]\ninstall_at_once = 8\n").await;
    let seat = s.seat(0);
    let entry = crate::holds::Entry {
        paid_by: None,
        name: "local".into(),
    };
    let until = vilago_core::now() + 3600;
    crate::holds::record(
        &s.i.home,
        &entry,
        Err(&vilago_core::Refused {
            service: vilago_core::Service::Claude,
            kind: vilago_core::Kind::UsageLimit,
            until: Some(until),
            raw: "x".into(),
        }),
        vilago_core::now(),
    );
    let rows: Vec<TaskId> = ["a.md", "b.md", "c.md", "d.md"]
        .iter()
        .map(|p| s.row(0, &seat, p))
        .collect();
    s.hand(0, &rows.iter().collect::<Vec<_>>());
    s.until("all four are kept by the hold", || {
        crate::holds::held_rows(&s.i.home).len() == 4
    })
    .await;
    assert!(
        s.running().is_empty() && s.started().is_empty(),
        "asked while held"
    );
    // The reset.
    let due = crate::holds::take_due(&s.i.home, until + 1);
    assert_eq!(due.len(), 1);
    for (_, h) in &due {
        crate::work::hand_back_held(
            vilago_home::here::Here::new(&s.i.home, &s.i.accounts, &s.i.st),
            &h.work,
        );
    }
    s.until("three start", || s.running().len() == 3).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(s.running().len(), 3, "not all at once: {:?}", s.running());
    let fourth = rows.iter().find(|r| !s.running().contains(&r.0)).unwrap();
    assert_eq!(s.waits_for(fourth).await, slots::Wait::Agent(3));
    s.done().await;
    assert_eq!(s.started().len(), 4, "the fourth started when one ended");
}
