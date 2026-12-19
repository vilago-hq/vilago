//! Driving a real harness against real accounts, and asserting on what it wrote.
//!
//! **Unit tests do not prove the wiring.** Every defect found in this harness
//! over the last week came from a person watching a live room: marks placed
//! twice or not at all, an agent unable to see its predecessor, a wake that
//! woke nobody and announced itself under the wrong name, rows created and
//! never worked, two tools disagreeing about where a path is. The unit suite
//! stayed green through all of them, because each was an assumption about
//! ordering or identity ACROSS processes and a single-process test cannot
//! express one.
//!
//! ## What this is, and what it refuses to be
//!
//! **It reuses a provisioned home; it never provisions.** `VILAGO_RIG_HOME`
//! names one. Chatmail accounts are a finite resource on a real server, and a
//! rig that mints them per run is a rig that stops working on the day it is
//! most needed. A run says which home it used.
//!
//! **It asserts on the log and the store, never on wall-clock timing.** The
//! delivery latency on this server has been measured at up to nine minutes a
//! hop for reasons that had nothing to do with this code; any assertion phrased
//! as "within N seconds" would have been red for the wrong reason. Settling is
//! detected from what the harness WROTE -- see [`Rig::settle`].
//!
//! **One run per home at a time**, held by an `flock` the kernel drops when the
//! run dies. Two runs sharing a home would race on the ring, the dedupe claim
//! and the task store, and the symptom would look like a harness defect rather
//! than a dirty lane. An `flock` rather than a lockfile with a pid in it,
//! because a run that is SIGKILLed is routine and there is then no staleness
//! heuristic to tune -- n-way's lane ruling, and the reason it gives.
//!
//! ## Getting a home ready, once
//!
//! `VILAGO_HOME=~/.vilago-rig vilago pitch --dev` mints two agents and a
//! simulated human, unattended, and says how many accounts were new. Then the
//! home needs `[agents]` pins in its `config.toml` -- a fresh install has no
//! provider for its agents, because a real one learns that from somebody asking
//! in a chat.
//!
//! **And then it needs warming up before it can be driven.** MEASURED: the
//! group is created at pitch, and the agents' own accounts do not have a copy
//! of it for some time afterwards. Until they do, a walk records
//! `rig-human/r1 could not answer :: it is not a member of this conversation`
//! and the room answers nobody. That is the harness behaving correctly -- a
//! member nobody can post for is skipped and RECORDED rather than silently
//! dropped -- but it means a home is not usable the minute it is pitched. Run
//! the harness against it until the agents have accepted the group, once.
//!
//! ## A second person, for the multi-human tests
//!
//! Every rule that says an agent may not do something because of WHOSE it is
//! returns early on an install with one human -- `its_human_is_here` checks
//! `registry.humans.len() < 2` first, which is every install in production
//! today. So a rig home with one person cannot exercise any of them, and the
//! tests that need two say so rather than skipping:
//!
//! ```text
//! VILAGO_HOME=~/.vilago-rig vilago admit --dev "Sam"
//! VILAGO_HOME=~/.vilago-rig vilago room both --with sam,r1,s1
//! VILAGO_HOME=~/.vilago-rig vilago room sam-only --as sam --with r1,s1
//! ```
//!
//! `admit --dev` mints Sam's agent and a stand-in account for Sam in the same
//! `devhuman` directory, exchanging vCards with everybody already here rather
//! than waiting for a scan -- the same trade `pitch --dev` makes, for the same
//! reason. The serials are derived from the people's names, so run the tests
//! once and they print the commands with this home's actual serials in them.
//!
//! **The agent serials in those commands are not fixed**, and no test hardcodes
//! one: [`Home::agent_of`] reads them off `state.json`. The commands above are
//! what a home whose operator is `rig-human` needs; [`Home::needs`] prints the
//! right ones for any home.
//!
//! **Two steps, and a room is checked rather than created.** Admitting spends
//! two chatmail accounts, which this module will not do on its own. Opening a
//! room spends none -- but it sends a message into the room, and a harness
//! started straight afterwards ingests that message and walks the room for it,
//! producing events indistinguishable from the test's own. A rig that opened
//! its own rooms would be flaky on exactly the first run against any new home.
//!
//! **Sam's agent needs a provider like everybody else's.** With one provider on
//! the install it falls back to it, which is the decision `live_two_people_-
//! share_a_room` exercises. With several, pin it in `config.toml` under
//! `[agents]`; the harness log says so in as many words when it cannot choose.
//!
//! **Several homes is the growth path and is deliberately not here yet.**
//! n-way allocates lanes lazily -- take the first free one, create another only
//! when every existing lane is busy -- so "the chatmail bill equals peak
//! concurrency rather than the configured maximum", and one person working
//! alone reuses one lane for ever. That matters when branches run concurrently.
//! Creating a lane means provisioning real accounts, so it is a deliberate
//! step rather than something a test should do on its own.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// **The harness binary a live test starts** (#2164). `VILAGO_RUNTHROUGH_BIN`
/// names a command that runs the SHIPPED image's `vilago`
/// (`dev/runthrough-bin.sh`), so the daily run-through tests what base will
/// run. Unset, it is the one cargo built, as it always was.
pub fn vilago_bin() -> std::path::PathBuf {
    match std::env::var_os("VILAGO_RUNTHROUGH_BIN") {
        Some(b) if !b.is_empty() => b.into(),
        _ => env!("CARGO_BIN_EXE_vilago").into(),
    }
}

/// A live harness, running, with the lane held.
pub struct Rig {
    pub home: PathBuf,
    pub room: String,
    child: Child,
    _lane: std::fs::File,
}

/// Why a rig did not start.
///
/// **Only one of these is a skip.** Not being asked to run is a choice a person
/// made; being asked and failing to start is a red test. The first version made
/// both skip and MEASURED the cost immediately: the harness could not start at
/// all -- no provider was pinned for the rig's agents -- and the run printed
/// "skipping" and reported `ok`. That is exactly the failure n-way's log
/// contract exists to prevent: *a live test that has quietly stopped matching
/// does not go red, it goes green.*
enum NoRig {
    NotAsked,
    Unusable(String),
}

impl Rig {
    /// Start a harness on a one-person room, or say why not.
    ///
    /// `None` means the rig was not asked for. Anything else PANICS: a rig that
    /// was asked to run and could not is a failure, not a skip. Two phases when
    /// the test has to ask who is on the install first -- see [`Home`].
    pub fn start(room: &str) -> Self {
        Home::claim().run(room)
    }

    /// Everything in the room's timeline, oldest first.
    pub fn events(&self) -> Vec<vilago_core::Event> {
        self.events_in(&self.room)
    }

    /// The same, for a room that is not the one `says` speaks into.
    ///
    /// **A two-human test needs two rooms at once**: the one whose rule is
    /// under test, and one where the same people behave ordinarily. Without
    /// both, a refusal and a harness that is simply not working look the same.
    pub fn events_in(&self, room: &str) -> Vec<vilago_core::Event> {
        let Some(conv) = self.conv_of(room) else {
            return Vec::new();
        };
        vilago_core::Timeline::open(&self.home, &conv)
            .and_then(|t| t.read_all())
            .unwrap_or_default()
    }

    pub fn conv(&self) -> Option<vilago_core::ConvId> {
        self.conv_of(&self.room)
    }

    pub fn conv_of(&self, room: &str) -> Option<vilago_core::ConvId> {
        let st: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(self.home.join("state.json")).ok()?)
                .ok()?;
        st.get("rooms")?
            .as_array()?
            .iter()
            .find(|r| r.get("name").and_then(|n| n.as_str()) == Some(room))
            .and_then(|r| r.get("grpid"))
            .and_then(|g| g.as_str())
            .map(|g| vilago_core::ConvId(g.to_string()))
    }

    /// Every agent this install has.
    ///
    /// **Not the same as "how many turns a walk owes", once there are two
    /// people.** A walk offers the floor to the agents in the ROOM whose own
    /// person is in it too, which is ADR 0001 §5 on the offering side; an
    /// install-wide list includes agents that are in no room at all. Callers
    /// that mean a room say so -- [`Rig::agents_of`] for one person's, and
    /// [`Rig::settle_these`] to wait for a named set.
    ///
    /// MEASURED: `live_no_key_on_the_argv` waited out its whole five-minute
    /// deadline on `sam/s1`, which is not in `main` and was never going to
    /// answer there.
    pub fn agents(&self) -> Vec<String> {
        self.instances()
            .into_iter()
            .map(|(_, agent)| agent)
            .collect()
    }

    /// One person's agents, by serial.
    pub fn agents_of(&self, person: &str) -> Vec<String> {
        self.instances()
            .into_iter()
            .filter(|(human, _)| human.eq_ignore_ascii_case(person))
            .map(|(_, agent)| agent)
            .collect()
    }

    /// Who runs this install -- the same reading [`Home::operator`] makes.
    pub fn operator(&self) -> String {
        let st = self.state();
        let people: Vec<String> = st["registry"]["humans"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|h| h["id"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        st["registry"]["operator"]
            .as_str()
            .map(String::from)
            .filter(|o| people.contains(o))
            .or_else(|| people.first().cloned())
            .unwrap_or_default()
    }

    fn state(&self) -> serde_json::Value {
        std::fs::read_to_string(self.home.join("state.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(serde_json::Value::Null)
    }

    /// Every `(human, agent)` on this install, in registry order.
    fn instances(&self) -> Vec<(String, String)> {
        self.state()["registry"]["instances"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|i| {
                        Some((
                            i["human"].as_str()?.to_string(),
                            i["agent"].as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Say something as the person, and return the timeline tip from before it.
    ///
    /// The tip is what makes an assertion about THIS message possible: anything
    /// with a greater seq belongs to the walk it starts.
    pub fn says(&self, text: &str) -> anyhow::Result<u64> {
        self.says_in(&self.room, None, text)
    }

    /// Say something as a named person, in a named room.
    ///
    /// `who` is `None` for the operator, which is every single-person install
    /// and so is what [`Rig::says`] has always meant. A person who was admitted
    /// by a real scan cannot be spoken as -- only the harness knows their
    /// address, not their key -- and `vilago say` refuses rather than sending
    /// from the wrong account.
    pub fn says_in(&self, room: &str, who: Option<&str>, text: &str) -> anyhow::Result<u64> {
        let before = self.tip_in(room);
        let mut cmd = Command::new(vilago_bin());
        cmd.args(["say", "--room", room]);
        if let Some(w) = who {
            cmd.args(["--as", w]);
        }
        let out = cmd.arg(text).env("VILAGO_HOME", &self.home).output()?;
        anyhow::ensure!(
            out.status.success(),
            "say failed: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(before)
    }

    pub fn tip(&self) -> u64 {
        self.tip_in(&self.room)
    }

    pub fn tip_in(&self, room: &str) -> u64 {
        self.events_in(room).last().map(|e| e.seq).unwrap_or(0)
    }

    /// Wait until the walk that followed `since` has finished, or give up.
    ///
    /// **Settling is read off the log, never timed.** A walk is done when every
    /// agent has recorded a `TurnOutcome` after `since` -- which is what the
    /// harness writes whether an agent answered or passed. Delivery on this
    /// server has been measured at minutes a hop for reasons unrelated to this
    /// code, so a deadline here is a generous backstop against a hang, not the
    /// thing being asserted.
    pub fn settle(
        &self,
        since: u64,
        give_up_after: Duration,
    ) -> anyhow::Result<Vec<vilago_core::Event>> {
        let all = self.agents();
        let want: Vec<&str> = all.iter().map(String::as_str).collect();
        self.settle_these(&self.room, since, &want, give_up_after)
    }

    /// Wait until each of `want` has accounted for itself in `room`.
    ///
    /// **Named agents rather than all of them, because a refusal never
    /// arrives.** An agent that is refused a room its person is not in records
    /// a harness `Decision` and nothing of its own -- it did not read the
    /// message, so it has no turn to have an outcome from. Waiting for every
    /// agent on the install would burn the whole deadline on exactly the test
    /// that rule exists for, and report it as a hang.
    pub fn settle_these(
        &self,
        room: &str,
        since: u64,
        want: &[&str],
        give_up_after: Duration,
    ) -> anyhow::Result<Vec<vilago_core::Event>> {
        let deadline = Instant::now() + give_up_after;
        loop {
            let seen = self.accounted_for_in(room, since);
            if want.iter().all(|w| seen.iter().any(|s| s == w)) {
                return Ok(self
                    .events_in(room)
                    .into_iter()
                    .filter(|e| e.seq > since)
                    .collect());
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "the walk did not settle in {room:?}: waiting for {want:?}, \
                 accounted for so far {seen:?}",
            );
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Which agents have ACCOUNTED FOR THEMSELVES since `seq`.
    ///
    /// **Two shapes, because a pass is not a `TurnOutcome`.** An agent that
    /// answers records one; an agent that passes records a `Decision` and a
    /// `Reacted` — the 😶 that exists so *"they had nothing to add"* and
    /// *"they were never asked"* stop being the same observation.
    ///
    /// MEASURED 2026-09-17: counting only outcomes made a completed walk look
    /// unfinished. r1 answered "I am here." and r2 passed with 😶, both within
    /// four seconds, and the rig waited out its whole five-minute deadline
    /// because one of the two had left no outcome to find.
    ///
    /// Matched on the event KIND, never on the wording of a decision. A rig
    /// that greps a log line for "passed" is one that goes quietly green the
    /// day somebody rephrases it — the failure the log contract exists to make
    /// expensive, so it should not be introduced here on purpose.
    pub fn accounted_for(&self, seq: u64) -> Vec<String> {
        self.accounted_for_in(&self.room, seq)
    }

    pub fn accounted_for_in(&self, room: &str, seq: u64) -> Vec<String> {
        let mut who: Vec<String> = self
            .events_in(room)
            .into_iter()
            .filter(|e| e.seq > seq)
            .filter_map(|e| match e.kind {
                vilago_core::EventKind::TurnOutcome { instance, .. } => Some(instance.agent.0),
                // A reaction is per account, so its actor IS the agent that
                // placed it.
                vilago_core::EventKind::Reacted { .. } => match &e.actor {
                    vilago_core::Actor::Agent { instance } => Some(instance.agent.0.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        who.sort();
        who.dedup();
        who
    }

    /// Every task transition written since `seq` was the store's tip.
    pub fn rows_after(&self, seq: u64) -> Vec<vilago_core::Transition> {
        vilago_core::Tasks::open(&self.home)
            .and_then(|t| t.all())
            .unwrap_or_default()
            .into_iter()
            .filter(|t| t.seq > seq)
            .collect()
    }

    /// Every harness `Decision` written into `room` since `seq`.
    ///
    /// **Refusals are recorded with their reason** -- ADR 0001 §9, and the
    /// only way a refusal is visible at all, since the refused agent leaves no
    /// turn behind. Returned as `(what, reason)` so a test can match the
    /// instance in `what`, which is a key and not prose, and assert only that
    /// the reason is there rather than what it says.
    pub fn decisions_in(&self, room: &str, seq: u64) -> Vec<(String, String)> {
        self.events_in(room)
            .into_iter()
            .filter(|e| e.seq > seq)
            .filter(|e| matches!(e.actor, vilago_core::Actor::Harness))
            .filter_map(|e| match e.kind {
                vilago_core::EventKind::Decision { what, reason } => Some((what, reason)),
                _ => None,
            })
            .collect()
    }

    /// Who spoke in `room` since `seq`, by agent serial.
    pub fn spoke_in(&self, room: &str, seq: u64) -> Vec<String> {
        self.events_in(room)
            .into_iter()
            .filter(|e| e.seq > seq)
            .filter(|e| matches!(e.kind, vilago_core::EventKind::Said { .. }))
            .filter_map(|e| match &e.actor {
                vilago_core::Actor::Agent { instance } => Some(instance.agent.0.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn task_tip(&self) -> u64 {
        vilago_core::Tasks::open(&self.home)
            .and_then(|t| t.all())
            .unwrap_or_default()
            .last()
            .map(|t| t.seq)
            .unwrap_or(0)
    }

    /// Everything the harness has printed this run.
    pub fn log(&self) -> String {
        std::fs::read_to_string(self.home.join("rig.log")).unwrap_or_default()
    }

    /// Wait until the harness says every account is listening.
    ///
    /// **Read from what it printed, not guessed at.** The first version polled
    /// `state.json` for the room, which on a REUSED home is true before the
    /// harness has started at all -- so it waited for nothing and a message
    /// could be said into a room nobody was watching yet. n-way hit the
    /// mirror-image of this and measured it: without a marker to wait on, a
    /// resumed run blocked for its whole six-minute timeout, 82% of the
    /// scenario's wall clock, while the harness had been ready in seconds.
    fn wait_until_listening(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.conv().is_some(),
            "no room named {:?} in this home",
            self.room
        );
        let want = self.agents().len();
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let log = std::fs::read_to_string(self.home.join("rig.log")).unwrap_or_default();
            let listening = log.lines().filter(|l| l.contains("listening as")).count();
            if listening >= want {
                eprintln!("rig: harness up, {listening} accounts listening");
                return Ok(());
            }
            // **A harness that has already said why it will not start must not
            // be waited out.** MEASURED: a stray harness held `harness.lock`,
            // the new one printed "another harness is already running" and
            // exited in under a second, and this loop waited the full two
            // minutes before blaming the harness for not coming up. Same shape
            // as n-way's resumed channel, which existed because a run blocked
            // for its whole six-minute timeout on an answer it already had.
            if let Some(refusal) = log.lines().find(|l| l.starts_with("Error: ")) {
                anyhow::bail!("the harness refused to start: {}", refusal.trim());
            }
            anyhow::ensure!(
                Instant::now() < deadline,
                "only {listening} of {want} accounts came up:\n{}",
                log_tail(&self.home, 20)
            );
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

// ---------------------------------------------------------------- the home

/// A claimed rig home, before anything is started.
///
/// **Two phases, because a multi-human test has to ask who is on the install
/// before it can say what it needs.** An agent's serial is derived from its
/// person's name -- `r1` under `rig-human`, `s1` under `sam` -- so no test can
/// hardcode one, and a test that names a room member has to read it off
/// `state.json` first. [`Home::claim`] takes the lane and stops there;
/// [`Home::run`] resets the episode and starts the harness.
pub struct Home {
    pub path: PathBuf,
    lane: std::fs::File,
}

/// A room a test needs, and who is in it.
///
/// Only ever used to CHECK, and when it is missing to print the command that
/// would make it -- see [`Home::needs`].
pub struct Wanted<'a> {
    pub name: &'a str,
    /// Who opens it. `None` is the operator.
    pub by: Option<&'a str>,
    /// Members besides the opener: agent serials or people, as `--with` takes
    /// them.
    pub with: Vec<String>,
}

impl Home {
    /// Claim the rig home. **The tests that call this are `#[ignore]`d**, so
    /// they only run when somebody asked, and then a missing home is a
    /// failure: they used to return early and count as passed in every gate
    /// (#2164).
    pub fn claim() -> Home {
        match Self::try_claim() {
            Ok(h) => h,
            Err(NoRig::NotAsked) => panic!(
                "this live test was run, and VILAGO_RIG_HOME is not set: give it a home \
                 provisioned with `vilago pitch --dev` (spends model tokens and uses real accounts)"
            ),
            Err(NoRig::Unusable(why)) => panic!("the rig was asked to run and could not: {why}"),
        }
    }

    fn try_claim() -> Result<Home, NoRig> {
        let Ok(home) = std::env::var("VILAGO_RIG_HOME") else {
            return Err(NoRig::NotAsked);
        };
        let path = PathBuf::from(home);
        for needed in ["state.json", "config.toml"] {
            if !path.join(needed).exists() {
                return Err(NoRig::Unusable(format!(
                    "{} has no {needed}; provision it with `vilago pitch --dev`",
                    path.display()
                )));
            }
        }
        // **The lane, before anything is started.** An `flock` rather than a
        // lockfile with a pid in it: the kernel drops this one when the process
        // dies, so a run killed mid-test does not leave the home unusable.
        let lane = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.join("rig.lane"))
            .map_err(|e| NoRig::Unusable(format!("cannot open the rig lane: {e}")))?;
        //
        // **It QUEUES rather than failing.** Every live test file is its own
        // binary and `cargo test` runs binaries concurrently, so a suite with
        // five of them would have four fail on the lane and report it as a
        // harness fault. Non-blocking with a retry rather than a blocking
        // `flock`, so a wait that is never going to end says so instead of
        // hanging the run with no output.
        let fd = std::os::unix::io::AsRawFd::as_raw_fd(&lane);
        let deadline = Instant::now() + Duration::from_secs(30 * 60);
        let mut announced = false;
        while unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            if Instant::now() >= deadline {
                return Err(NoRig::Unusable(format!(
                    "another run has held {} for thirty minutes",
                    path.join("rig.lane").display()
                )));
            }
            if !announced {
                eprintln!(
                    "rig: waiting for {} -- one run per home at a time",
                    path.join("rig.lane").display()
                );
                announced = true;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        eprintln!("rig: using {} (reused, never provisioned)", path.display());
        Ok(Home { path, lane })
    }

    fn state(&self) -> serde_json::Value {
        std::fs::read_to_string(self.path.join("state.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(serde_json::Value::Null)
    }

    fn humans(&self) -> Vec<(String, String)> {
        self.state()["registry"]["humans"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|h| {
                        (
                            h["id"].as_str().unwrap_or_default().to_string(),
                            h["display"].as_str().unwrap_or_default().to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Who runs this install -- recorded since #120, the first human otherwise,
    /// which is the same fallback the registry itself makes.
    pub fn operator(&self) -> String {
        let st = self.state();
        let people = self.humans();
        st["registry"]["operator"]
            .as_str()
            .map(String::from)
            .filter(|o| people.iter().any(|(id, _)| id == o))
            .or_else(|| people.first().map(|(id, _)| id.clone()))
            .unwrap_or_default()
    }

    /// A person's first agent, by serial. `None` if they have none, which is
    /// what a person admitted but never given one looks like.
    pub fn agent_of(&self, person: &str) -> Option<String> {
        self.state()["registry"]["instances"]
            .as_array()?
            .iter()
            .find(|i| {
                i["human"]
                    .as_str()
                    .is_some_and(|h| h.eq_ignore_ascii_case(person))
            })
            .and_then(|i| i["agent"].as_str())
            .map(String::from)
    }

    pub fn has_person(&self, who: &str) -> bool {
        self.humans()
            .iter()
            .any(|(id, display)| id.eq_ignore_ascii_case(who) || display.eq_ignore_ascii_case(who))
    }

    /// **A person's id, by the name they joined as** (#983): an id is a
    /// prefix now, given at the join, so a test looks it up.
    pub fn id_of(&self, display: &str) -> Option<String> {
        self.humans()
            .into_iter()
            .find(|(_, d)| d.eq_ignore_ascii_case(display))
            .map(|(id, _)| id)
    }

    pub fn has_room(&self, name: &str) -> bool {
        self.state()["rooms"]
            .as_array()
            .is_some_and(|a| a.iter().any(|r| r["name"].as_str() == Some(name)))
    }

    /// Require people and rooms, or fail with the commands that would make them.
    ///
    /// **The rig checks and refuses; it does not create.** Admitting a person
    /// spends two chatmail accounts, which is the thing this module will not do
    /// on its own. A room spends none -- but opening one sends a message into
    /// it, and a harness started straight afterwards ingests that message and
    /// walks the room for it. Those events are indistinguishable from the
    /// test's own, so a rig that opened its own rooms would be flaky on exactly
    /// the first run against any new home. Setting a home up is a step a person
    /// takes once, and this prints it.
    pub fn needs(&self, people: &[&str], rooms: &[Wanted<'_>]) {
        let mut missing = Vec::new();
        for who in people {
            if !self.has_person(who) {
                missing.push(format!("vilago admit --dev {who:?}"));
            }
        }
        for want in rooms {
            if self.has_room(want.name) {
                continue;
            }
            let as_who = match want.by {
                Some(w) => format!(" --as {w}"),
                None => String::new(),
            };
            missing.push(format!(
                "vilago room {}{as_who} --with {}",
                want.name,
                want.with.join(",")
            ));
        }
        if missing.is_empty() {
            return;
        }
        // Unusable rather than a skip: being asked to run and not being able to
        // is a failure. A live test that has quietly stopped matching does not
        // go red, it goes green.
        panic!(
            "the rig was asked to run and could not: {} is not set up for this test. \
             Run, once:\n{}",
            self.path.display(),
            missing
                .iter()
                .map(|c| format!("  VILAGO_HOME={} {c}", self.path.display()))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    /// Reset the episode and start the harness, speaking into `room` by default.
    pub fn run(self, room: &str) -> Rig {
        if !self.has_room(room) {
            panic!(
                "the rig was asked to run and could not: no room named {room:?} in {}",
                self.path.display()
            );
        }
        reset_episode(&self.path)
            .unwrap_or_else(|e| panic!("the rig was asked to run and could not reset: {e}"));
        let child = harness(&self.path)
            .unwrap_or_else(|e| panic!("the rig was asked to run and could not start: {e}"));
        let rig = Rig {
            home: self.path,
            room: room.to_string(),
            child,
            _lane: self.lane,
        };
        if let Err(e) = rig.wait_until_listening() {
            panic!("the rig was asked to run and the harness did not come up: {e}");
        }
        rig
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // **The group AND the child, and SIGKILL after SIGTERM.** The group is
        // what reaches the agent processes the harness spawned -- leaving those
        // running against a home the next run will lock reads as a dirty lane
        // rather than as a leak.
        //
        // But `kill(-pid)` needs the group to exist, which it does not until the
        // child has run `setpgid` in `pre_exec`; a rig that starts and drops
        // quickly can miss it entirely, and `wait()` then blocks with no bound
        // and hangs the test suite. And a harness that ignores TERM does the
        // same. So: the group, then the child, then KILL, then wait.
        let pid = self.child.id() as i32;
        unsafe { libc::kill(-pid, libc::SIGTERM) };
        let _ = self.child.kill();
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        let _ = self.child.wait();
    }
}

fn harness(home: &Path) -> std::io::Result<Child> {
    use std::os::unix::process::CommandExt;
    let log = std::fs::File::create(home.join("rig.log"))?;
    let mut cmd = Command::new(vilago_bin());
    cmd.arg("run")
        .env("VILAGO_HOME", home)
        // **A panic's location is inside tokio, not inside us.** The hook says
        // which thread and where it fired; only a backtrace names the frame
        // that dropped the thing. A rig run is where that is affordable.
        .env("RUST_BACKTRACE", "1")
        .stdout(log.try_clone()?)
        .stderr(log)
        .stdin(std::process::Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            // Its own group, so Drop can take the agents with it.
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()
}

/// What the harness logged, for a failure message a person can act on.
pub fn log_tail(home: &Path, lines: usize) -> String {
    let text = std::fs::read_to_string(home.join("rig.log")).unwrap_or_default();
    let all: Vec<&str> = text.lines().filter(|l| l.contains("vilago:")).collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Assert, and put the harness's own log in the failure.
#[macro_export]
macro_rules! rig_assert {
    ($rig:expr, $cond:expr, $($arg:tt)+) => {
        if !$cond {
            panic!("{}\n\n--- harness log ---\n{}", format!($($arg)+), $crate::rig::log_tail(&$rig.home, 40));
        }
    };
}

/// Throw away the previous run's EPISODE and keep its IDENTITY.
///
/// **The two layers have opposite profiles**, which is n-way's ruling and the
/// reason it gives. Identity -- chatmail accounts, the room, who is in it -- is
/// slow to rebuild and carries no contamination: an account is just a name, and
/// the ones this rig minted linger on a real server for months. Episode --
/// the timeline, the board, the ring, the stored sessions -- is free to rebuild
/// and contaminates everything, because *a fact from a previous run is
/// indistinguishable from one the system just learned*.
///
/// So this keeps `accounts/`, `devhuman/`, `state.json`, `config.toml` and
/// `secrets/`, and removes the rest.
///
/// **What it cannot reset, said out loud: dc-core's own message history.** The
/// chats live inside the account databases and there is no public way to clear
/// them from outside the crate. So a long-lived rig home accumulates chat
/// history that an agent's turn can still see, even though every store this
/// rig asserts on is fresh. Two runs are independent in what they ASSERT and
/// not in what the models READ. Delete the home and re-pitch if that starts to
/// matter -- it costs three accounts.
fn reset_episode(home: &Path) -> std::io::Result<()> {
    for dir in ["conv", "shared"] {
        let p = home.join(dir);
        if p.exists() {
            std::fs::remove_dir_all(&p)?;
        }
    }
    // **`h/` is BOTH, so it is emptied by name rather than removed.**
    //
    // It used to be deleted whole, which contradicted this function's own
    // contract: an agent's `definition.toml` is the most identity-shaped thing
    // in the install -- it is what makes an engineer an engineer -- and
    // `memory.jsonl` and a per-instance `secrets/` are identity too. Deleting
    // them would have meant a rig home set up to test the four roles quietly
    // testing four identical agents, and a person debugging the personas.
    //
    // Named rather than inverted: a new EPISODE directory that nobody adds here
    // survives a reset, which is a stale test. A new IDENTITY file that nobody
    // adds here gets deleted, which is somebody's credentials. Erring toward
    // the first is the cheaper mistake.
    for human in read_dir(home.join("h")) {
        for agent in read_dir(human) {
            for episode in ["workspace", "briefs", "digests", "config"] {
                let p = agent.join(episode);
                if p.exists() {
                    std::fs::remove_dir_all(&p)?;
                }
            }
        }
    }
    for file in [
        "tasks.jsonl",
        "rings.json",
        "seen.json",
        "sessions.json",
        "passes.json",
        "cards.json",
        "wake-cursor",
        "held-wakes.json",
        "provision.jsonl",
        "rig.log",
    ] {
        let p = home.join(file);
        if p.exists() {
            std::fs::remove_file(&p)?;
        }
        // The lock files beside them, or the next run inherits a lock naming a
        // process that no longer exists -- under the name `atomic` uses now,
        // and the `{file}.lock` it used before #356.
        for l in [
            vilago_core::atomic::lock_path_for(&p),
            home.join(format!("{file}.lock")),
        ] {
            if l.exists() {
                std::fs::remove_file(l)?;
            }
        }
    }
    Ok(())
}

/// Directories inside one, or nothing. Missing is ordinary: a home that has
/// never run has no `h/`.
fn read_dir(at: PathBuf) -> Vec<PathBuf> {
    std::fs::read_dir(at)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default()
}

/// **The reset must keep what is expensive to rebuild.**
#[cfg(test)]
mod what_a_reset_keeps {
    use super::*;

    fn home() -> PathBuf {
        let h = vilago_core::test_support::scratch("vilagoreset");
        let agent = h.join("h/yuki/j1");
        std::fs::create_dir_all(agent.join("workspace")).unwrap();
        std::fs::create_dir_all(agent.join("secrets")).unwrap();
        std::fs::create_dir_all(agent.join("briefs")).unwrap();
        std::fs::create_dir_all(h.join("conv")).unwrap();
        std::fs::write(agent.join("definition.toml"), "persona = \"the engineer\"").unwrap();
        std::fs::write(agent.join("memory.jsonl"), "{}").unwrap();
        std::fs::write(agent.join("secrets/github"), "ghp_x").unwrap();
        std::fs::write(agent.join("workspace/scratch.txt"), "from the last run").unwrap();
        std::fs::write(agent.join("briefs/old.md"), "stale").unwrap();
        std::fs::write(h.join("conv/room.jsonl"), "{}").unwrap();
        std::fs::write(h.join("tasks.jsonl"), "{}").unwrap();
        h
    }

    /// **Identity is what is slow to rebuild and carries no contamination.** An
    /// agent's definition is the most identity-shaped thing in an install -- it
    /// is what makes an engineer an engineer -- and this used to delete `h/`
    /// whole. A rig home set up to test the four roles would have quietly
    /// tested four identical agents, and the persona would have been debugged
    /// rather than the reset.
    #[test]
    fn a_reset_keeps_the_definition_the_memory_and_the_credentials() {
        let h = home();
        reset_episode(&h).unwrap();
        let agent = h.join("h/yuki/j1");
        for kept in ["definition.toml", "memory.jsonl", "secrets/github"] {
            assert!(agent.join(kept).exists(), "a reset destroyed {kept}");
        }
    }

    /// And the other half, or it would pass by doing nothing at all: episode
    /// state contaminates, because a fact from a previous run is
    /// indistinguishable from one the system just learned.
    #[test]
    fn a_reset_removes_the_previous_run() {
        let h = home();
        reset_episode(&h).unwrap();
        let agent = h.join("h/yuki/j1");
        for gone in ["workspace/scratch.txt", "briefs/old.md"] {
            assert!(!agent.join(gone).exists(), "a reset kept {gone}");
        }
        assert!(!h.join("conv/room.jsonl").exists());
        assert!(!h.join("tasks.jsonl").exists());
    }
}
