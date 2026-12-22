//! **Pause and Remove stop the agent's running work** (#2256 PR 6; D6 of
//! `docs/designs/2026-12-20-several-work-turns.md`). D6's test, at the
//! fixed cap of 3: a pause stops all three of an agent's running rows and
//! holds them, a resume starts them first, and a removal stops them and
//! cancels each once. Then j2's musts: only that agent's rows, both modes,
//! a row that ends before its `Held` line, and a stopped turn that ends
//! after its rows were cancelled. And a turn entered just as its agent is
//! paused, which the pause had no turn to stop for.
//!
//! On [`super::Holds`]: a routed runtime, whose turn a stop drops at once.

use super::*;
use crate::paused::{self, Want};

/// `[work]` at `"slots"`, room for every turn here.
const SLOTS: &str = "[work]\ninstall_at_once = 8\n";

/// How many of `id`'s transitions are `act`.
fn acts(s: &On, id: &TaskId, act: fn(&vilago_core::TaskAct) -> bool) -> usize {
    vilago_core::Tasks::open(&s.i.home)
        .unwrap()
        .history(id)
        .unwrap()
        .iter()
        .filter(|t| act(&t.act))
        .count()
}

fn held(a: &vilago_core::TaskAct) -> bool {
    matches!(a, vilago_core::TaskAct::Held { .. })
}

fn cancelled(a: &vilago_core::TaskAct) -> bool {
    matches!(a, vilago_core::TaskAct::Cancelled { .. })
}

/// How many of `room`'s failed work outcomes say q1's turn was stopped
/// for `how`: "stopped: Yuki paused ... q1".
fn stopped(s: &On, room: &ConvId, how: &str) -> usize {
    Timeline::open(&s.i.home, room)
        .unwrap()
        .read_all()
        .unwrap()
        .into_iter()
        .filter(|e| match &e.kind {
            EventKind::WorkOutcome {
                note: Some(n),
                ok: false,
                ..
            } => n.starts_with("stopped: ") && n.contains(how) && n.ends_with("q1"),
            _ => false,
        })
        .count()
}

/// **The wakes their rows' creation owes, delivered**, as a running install
/// delivers them at once: rows these tests hand by hand otherwise have them
/// pending, and the first turn's end would hand its rows back by a wake. A
/// held row must come back by its run's end alone.
async fn woken(s: &On) {
    tokio::time::timeout(WITHIN, deliver_wakes(&s.i.home, &s.i.accounts, &s.i.st))
        .await
        .unwrap()
        .unwrap();
}

/// Yuki asks it of agent `a`, and the tick carries it out.
fn tap(s: &mut On, a: usize, want: Want) {
    let key = s.keys[a].clone();
    assert!(paused::ask(&s.i.home, &s.i.st.registry, &key, want));
    paused::carry_out(&s.i.home, &mut s.i.st);
}

impl On {
    /// How many turns `id` has started.
    fn runs(&self, id: &TaskId) -> usize {
        self.seen().iter().filter(|r| **r == id.0).count()
    }

    /// Every row in `ids` waits, for `why`.
    async fn all_wait(&self, ids: &[&TaskId], why: slots::Wait) {
        self.until("every row waits", || {
            let now = dispatcher::waiting(&self.i.home);
            ids.iter().all(|id| {
                now.iter()
                    .any(|(r, w)| *r == id.0 && w.as_ref() == Some(&why))
            })
        })
        .await;
    }
}

/// **Pause stops all three, and resume starts them first** (D6's test, with
/// the fixed 3). Four of q1's rows: three run and one waits. Pause stops the
/// three: each gets one `Held` line and stays Claimed, and q1 holds no slot.
/// Nothing starts while it's paused, the fourth is still queued, and the
/// chat is told nothing. Resume starts the three held rows at once, ahead
/// of the fourth, though it was marked urgent meanwhile; it starts when one
/// ends. Each stopped turn's outcome
/// says who paused whom.
#[tokio::test(flavor = "multi_thread")]
async fn pause_stops_all_three_and_resume_starts_them_first() {
    let mut s = install("pause-three", &["q1"], SLOTS).await;
    // A resume must start them: the dispatcher's own look doesn't.
    dispatcher::no_looks_again(&s.i.home);
    let seat = s.seat(0);
    let r: Vec<TaskId> = ["one.md", "two.md", "three.md", "four.md"]
        .iter()
        .map(|p| s.row(0, &seat, p))
        .collect();
    s.hand(0, &r.iter().collect::<Vec<_>>());
    s.until("three run", || s.started() == set(&[&r[0], &r[1], &r[2]]))
        .await;
    assert_eq!(s.waits_for(&r[3]).await, slots::Wait::Agent(3));
    woken(&s).await;
    tap(&mut s, 0, Want::Pause);
    s.until("q1 holds no slot", || s.running().is_empty()).await;
    for id in &r[..3] {
        assert_eq!(acts(&s, id, held), 1, "{}'s Held lines", id.0);
        let row = s.row_now(id);
        assert_eq!(row.state, vilago_core::State::Claimed, "{}", id.0);
        assert_eq!(row.held.as_deref(), Some("paused"), "{}", id.0);
    }
    assert_eq!(acts(&s, &r[3], held), 0, "the fourth wasn't running");
    assert_eq!(s.row_now(&r[3]).state, vilago_core::State::Open);
    s.all_wait(&r.iter().collect::<Vec<_>>(), slots::Wait::Paused)
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(s.seen().len(), 3, "a turn started while q1 was paused");
    assert!(s.running().is_empty());
    assert!(
        said_now(&s.i.home, &seat, "paused").is_empty(),
        "the chat was told of the hold"
    );
    assert_eq!(stopped(&s, &seat, " paused "), 3);
    // The fourth, marked urgent meanwhile, still goes after a held row.
    s.mark(&r[3], &seat, vilago_core::Action::Urgent);
    // Resumed: the three held rows start at once, first, held again.
    for id in &r[..3] {
        s.rt.hold.lock().unwrap().insert(id.0.clone());
    }
    tap(&mut s, 0, Want::Resume);
    assert_eq!(
        s.running(),
        set(&[&r[0], &r[1], &r[2]]),
        "the resume didn't start the held rows at once"
    );
    assert_eq!(s.waits_for(&r[3]).await, slots::Wait::Agent(3));
    s.until("the three run again", || {
        r[..3].iter().all(|id| s.runs(id) == 2)
    })
    .await;
    assert_eq!(s.runs(&r[3]), 0, "the fourth went ahead of a held row");
    s.let_go(&r[1]);
    s.until("the fourth starts when one ends", || s.runs(&r[3]) == 1)
        .await;
    s.done().await;
    for id in &r {
        assert_eq!(s.row_now(id).state, vilago_core::State::Closed, "{}", id.0);
    }
}

/// **Only that agent's work, in every chat, at `"per-chat"` too** (j2's
/// musts 2 and 3). At `"per-chat"`, base's mode, q1 runs a row in Yuki's
/// one-to-one and one in a group, and q2 runs one in the same group. Pause
/// q1: both of q1's rows stop and are held. q2's row runs on, unheld, and
/// so does an answer turn of q1's own. Resume, and all of it is done.
#[tokio::test(flavor = "multi_thread")]
async fn at_per_chat_pause_stops_its_row_in_each_chat_and_nobody_elses() {
    let mut s = install(
        "pause-per-chat",
        &["q1", "q2"],
        "[work]\nmode = \"per-chat\"\n",
    )
    .await;
    let seat = s.seat(0);
    let chat = s.i.group("yuki", "crew", &["q1", "q2"]).await;
    s.i.says("yuki", chat, "hello").await;
    s.i.deliver().await;
    let crew = ConvId(
        deltachat::chat::Chat::load_from_db(s.i.person("yuki"), chat)
            .await
            .unwrap()
            .grpid,
    );
    let (a, b, c) = (
        s.row(0, &seat, "mine.md"),
        s.row(0, &crew, "ours.md"),
        s.row(1, &crew, "theirs.md"),
    );
    s.hand(0, &[&a, &b]);
    s.hand(1, &[&c]);
    s.until("one row in each chat runs", || {
        s.started() == set(&[&a, &b, &c])
    })
    .await;
    woken(&s).await;
    // q1 answering Yuki in its one-to-one meanwhile.
    let asked = crate::stops::Answering {
        excerpt: "how's it going?".into(),
        asker: Some(crate::stops::By::Person(HumanId("yuki".into()))),
    };
    let (answer, _entered) =
        crate::stops::register(&s.i.home, &seat, &s.keys[0], &Phase::Answer, Some(asked))
            .expect("an answer turn is entered");
    tap(&mut s, 0, Want::Pause);
    s.until("q1's rows stop, in both chats", || {
        s.running() == set(&[&c])
    })
    .await;
    for id in [&a, &b] {
        assert_eq!(acts(&s, id, held), 1, "{}'s Held lines", id.0);
        assert_eq!(s.row_now(id).state, vilago_core::State::Claimed);
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(s.running(), set(&[&c]), "q2's row was stopped");
    assert_eq!(acts(&s, &c, held), 0, "q2's row was held");
    assert_eq!(s.runs(&c), 1);
    assert!(!answer.is_stopped(), "q1's answer turn was stopped");
    tap(&mut s, 0, Want::Resume);
    s.done().await;
    for id in [&a, &b, &c] {
        assert_eq!(s.row_now(id).state, vilago_core::State::Closed, "{}", id.0);
    }
    assert_eq!((s.runs(&a), s.runs(&b), s.runs(&c)), (2, 2, 1));
}

/// **A turn paused while it's being set up is held as it's entered**
/// (#2256 PR 6). The pause is carried out once q1's row has its slot and
/// before its turn is entered, so there's no turn to stop yet. The turn
/// asks nothing: it's stopped as it's entered, held, and goes back, holding
/// no slot; the resume runs it.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_paused_while_it_is_set_up_is_held_as_it_is_entered() {
    let mut s = install("pause-setup", &["q1"], SLOTS).await;
    let seat = s.seat(0);
    let a = s.row(0, &seat, "a.md");
    let key = s.keys[0].clone();
    {
        let (home, key) = (s.i.home.clone(), key.clone());
        let mut st = s.i.st.clone();
        before_the_claim(&s.i.home).lock().unwrap().insert(
            s.i.home.clone(),
            Box::new(move || {
                assert!(paused::ask(&home, &st.registry, &key, Want::Pause));
                paused::carry_out(&home, &mut st);
            }),
        );
    }
    s.hand(0, &[&a]);
    s.all_wait(&[&a], slots::Wait::Paused).await;
    assert!(s.running().is_empty(), "it holds a slot while paused");
    assert_eq!(s.runs(&a), 0, "its turn asked while q1 was paused");
    assert_eq!(acts(&s, &a, held), 1);
    assert_eq!(s.row_now(&a).state, vilago_core::State::Claimed);
    // As the hook's carry-out saved it.
    s.i.st.registry.pause(&key, 1);
    tap(&mut s, 0, Want::Resume);
    s.done().await;
    assert_eq!(s.row_now(&a).state, vilago_core::State::Closed);
    assert_eq!(s.runs(&a), 1);
}

/// **A turn entered between the tap and the tick is held too** (#2256 PR
/// 6). Pause is asked, and not yet carried out, as q1's row's turn is
/// entered: the turn isn't failed for it, as it was. It's stopped and held
/// as it's entered, asks nothing, and the resume runs it.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_entered_between_the_tap_and_the_tick_is_held_too() {
    let mut s = install("pause-tapped", &["q1"], SLOTS).await;
    let seat = s.seat(0);
    let a = s.row(0, &seat, "a.md");
    {
        let (home, key) = (s.i.home.clone(), s.keys[0].clone());
        let registry = s.i.st.registry.clone();
        before_the_claim(&s.i.home).lock().unwrap().insert(
            s.i.home.clone(),
            Box::new(move || {
                assert!(paused::ask(&home, &registry, &key, Want::Pause));
            }),
        );
    }
    s.hand(0, &[&a]);
    s.all_wait(&[&a], slots::Wait::Paused).await;
    assert!(s.running().is_empty(), "it holds a slot while paused");
    assert_eq!(s.runs(&a), 0, "its turn asked while q1 was paused");
    assert_eq!(acts(&s, &a, held), 1);
    assert_eq!(s.row_now(&a).state, vilago_core::State::Claimed);
    // The tick carries the pause out; then the resume.
    paused::carry_out(&s.i.home, &mut s.i.st);
    tap(&mut s, 0, Want::Resume);
    s.done().await;
    assert_eq!(s.row_now(&a).state, vilago_core::State::Closed);
    assert_eq!(s.runs(&a), 1);
}

/// **A row that ends between its stop and its `Held` line gets none**
/// (j2's must). Two of q1's rows run; the first one the pause stops is
/// closed before its line is written. It gets no `Held` line, and isn't put
/// back or run again; the other is held as any is.
#[tokio::test(flavor = "multi_thread")]
async fn a_row_that_ends_before_its_held_line_gets_none() {
    let mut s = install("pause-ended", &["q1"], SLOTS).await;
    let seat = s.seat(0);
    let (a, b) = (s.row(0, &seat, "a.md"), s.row(0, &seat, "b.md"));
    s.hand(0, &[&a, &b]);
    s.until("both run", || s.started() == set(&[&a, &b])).await;
    let ended = Arc::new(Mutex::new(None::<TaskId>));
    {
        let (home, q1, ended) = (s.i.home.clone(), s.keys[0].clone(), ended.clone());
        dispatcher::before_the_hold(
            &s.i.home,
            Box::new(move |id: &TaskId| {
                let t = vilago_core::Tasks::open(&home).unwrap();
                let room = t.row(id).unwrap().unwrap().origin;
                t.append(
                    id,
                    &room,
                    Some(Party::Agent { instance: q1 }),
                    vilago_core::TaskAct::Closed {
                        note: Some("Done.".into()),
                        files: Vec::new(),
                        decided: false,
                        links: Vec::new(),
                    },
                )
                .unwrap();
                *ended.lock().unwrap() = Some(id.clone());
            }),
        );
    }
    tap(&mut s, 0, Want::Pause);
    let first = ended.lock().unwrap().clone().expect("the hook ran");
    let other = if first == a { &b } else { &a };
    s.until("both stop", || s.running().is_empty()).await;
    assert_eq!(acts(&s, &first, held), 0, "a row that ended was held");
    assert_eq!(s.row_now(&first).state, vilago_core::State::Closed);
    assert_eq!(acts(&s, other, held), 1);
    tap(&mut s, 0, Want::Resume);
    s.done().await;
    assert_eq!(s.runs(&first), 1, "an ended row was run again");
    assert_eq!(s.runs(other), 2);
}

/// **Remove with three running** (D6's test; j2's must 1). Its first pass
/// stops all three, then cancels each: one `Cancelled` each, counted as
/// transitions, and no `Held` line. None goes back in a queue or runs again,
/// and the stopped turns' outcomes say who removed it.
#[tokio::test(flavor = "multi_thread")]
async fn remove_stops_all_three_and_cancels_each_once() {
    let mut s = install("remove-three", &["q1", "q2"], SLOTS).await;
    let seat = s.seat(0);
    let r: Vec<TaskId> = ["one.md", "two.md", "three.md"]
        .iter()
        .map(|p| s.row(0, &seat, p))
        .collect();
    s.hand(0, &r.iter().collect::<Vec<_>>());
    s.until("three run", || s.started() == set(&[&r[0], &r[1], &r[2]]))
        .await;
    let key = s.keys[0].clone();
    assert!(paused::ask(&s.i.home, &s.i.st.registry, &key, Want::Remove));
    let home = s.i.home.clone();
    {
        let (accounts, st) = s.i.agents_and_state();
        tokio::time::timeout(WITHIN, crate::removing::carry_out(&home, accounts, st))
            .await
            .expect("the removal's pass ended");
    }
    for id in &r {
        assert_eq!(acts(&s, id, cancelled), 1, "{}'s cancels", id.0);
        assert_eq!(acts(&s, id, held), 0, "{} was held", id.0);
        assert_eq!(s.row_now(id).state, vilago_core::State::Cancelled);
    }
    s.until("its slots are given back", || s.running().is_empty())
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let waiting = dispatcher::waiting(&s.i.home);
    for id in &r {
        assert_eq!(s.runs(id), 1, "{} ran again", id.0);
        assert!(
            !waiting.iter().any(|(w, _)| *w == id.0),
            "{} went back: {waiting:?}",
            id.0
        );
        assert_eq!(acts(&s, id, cancelled), 1, "{}'s cancels, later", id.0);
    }
    assert_eq!(stopped(&s, &seat, " removed "), 3);
    s.done().await;
}

/// **A held turn that ends after its rows are cancelled writes nothing and
/// goes nowhere** (j2's must 1). q1 is paused with two rows running, and
/// their runs end only after its removal's first pass has cancelled both
/// rows. Each keeps the one `Held` line its pause wrote, before its one
/// `Cancelled`, and neither is put back or run again.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_turn_that_ends_after_its_row_is_cancelled_writes_nothing_and_goes_nowhere() {
    let mut s = install("remove-late", &["q1", "q2"], SLOTS).await;
    let seat = s.seat(0);
    let (a, b) = (s.row(0, &seat, "a.md"), s.row(0, &seat, "b.md"));
    s.hand(0, &[&a, &b]);
    s.until("both run", || s.started() == set(&[&a, &b])).await;
    // Each stopped run ends this long after its turn: past the removal's
    // first pass.
    post_turn_waits(&s.i.home)
        .lock()
        .unwrap()
        .insert(s.i.home.clone(), Duration::from_secs(5));
    tap(&mut s, 0, Want::Pause);
    let key = s.keys[0].clone();
    assert!(paused::ask(&s.i.home, &s.i.st.registry, &key, Want::Remove));
    let home = s.i.home.clone();
    {
        let (accounts, st) = s.i.agents_and_state();
        tokio::time::timeout(WITHIN, crate::removing::carry_out(&home, accounts, st))
            .await
            .expect("the removal's pass ended");
    }
    assert_eq!(
        s.running(),
        set(&[&a, &b]),
        "the runs ended before the rows were cancelled"
    );
    s.until("the runs end", || s.running().is_empty()).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let t = vilago_core::Tasks::open(&s.i.home).unwrap();
    let waiting = dispatcher::waiting(&s.i.home);
    for id in [&a, &b] {
        let h = t.history(id).unwrap();
        let at = |act: fn(&vilago_core::TaskAct) -> bool| {
            h.iter()
                .filter(|x| act(&x.act))
                .map(|x| x.seq)
                .collect::<Vec<_>>()
        };
        let (helds, cancels) = (at(held), at(cancelled));
        assert_eq!((helds.len(), cancels.len()), (1, 1), "{}", id.0);
        assert!(helds[0] < cancels[0], "{} was held after its cancel", id.0);
        assert_eq!(s.row_now(id).state, vilago_core::State::Cancelled);
        assert_eq!(s.runs(id), 1, "{} ran again", id.0);
        assert!(!waiting.iter().any(|(w, _)| *w == id.0), "{waiting:?}");
    }
    s.done().await;
}

/// **No row of an agent that is going goes back** (j2's must 1), at the
/// one place that decides it: a held row whose run ends goes back while
/// its agent is only paused, and not once its removal is asked, though
/// its row is still `Claimed` then.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_row_of_an_agent_being_removed_doesnt_go_back() {
    let s = install("remove-not-back", &["q1", "q2"], SLOTS).await;
    let seat = s.seat(0);
    let id = s.row(0, &seat, "a.md");
    let key = s.keys[0].clone();
    let tasks = vilago_core::Tasks::open(&s.i.home).unwrap();
    tasks
        .append(
            &id,
            &seat,
            Some(Party::Agent {
                instance: key.clone(),
            }),
            vilago_core::TaskAct::Claimed,
        )
        .unwrap();
    let w = Arc::new(Work {
        handed_on: false,
        home: s.i.home.clone(),
        accounts: s.i.accounts.clone(),
        st: Arc::new(s.i.st.clone()),
        key: key.clone(),
        requester: Some(Requester::Owner),
        unattended: false,
    });
    let lane: LaneKey = (s.i.home.clone(), key.clone(), seat.clone());
    let back = || {
        lane_queues(&s.i.home)
            .lock()
            .unwrap()
            .entry(lane.clone())
            .or_default()
            .held_now
            .insert(id.clone());
        let tip = tasks.tip().unwrap();
        let q = Queued {
            id: id.clone(),
            w: Arc::clone(&w),
            came: 1,
            _turn: take_row_turn(&s.i.home, &key, &id, tip, Vec::new, Again::Always)
                .expect("a turn on the row"),
            _owed: OwedWork::on(&s.i.home, &key),
        };
        paused_this_run(&lane, &q)
    };
    assert!(paused::ask(&s.i.home, &s.i.st.registry, &key, Want::Pause));
    assert_eq!(back(), Back::Held, "a held row of a paused agent");
    assert!(paused::ask(&s.i.home, &s.i.st.registry, &key, Want::Remove));
    assert_eq!(s.row_now(&id).state, vilago_core::State::Claimed);
    assert_eq!(back(), Back::No, "a held row of an agent being removed");
}
