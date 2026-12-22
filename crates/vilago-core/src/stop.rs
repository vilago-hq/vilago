//! **A turn's stop** (#1296; step 1 of `docs/designs/2026-10-29-supersession.md`).
//!
//! A turn the conversation has moved past is stopped through a [`Stop`]: a
//! token made when the turn starts, set by whatever stops it (step 1: a
//! row's cancel or reassignment, seen by the work lane's watch), and read by
//! the turn's runtime and by `take_turn_bounded`'s wait.
//!
//! **The token says how its runtime ends a turn** ([`Mode`]), because the
//! wait can't see which runtime a turn is on. A runtime that ignores the
//! token leaves it unset, and nothing acts on an unset token: that turn runs
//! to its end, as before. **A stop is not a failure:** [`Superseded`] carries
//! its [`Cause`] out, so whoever handles the error can say what stopped it.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// **How the runtime that took a token ends a stopped turn.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// It ends its own process, and returns [`Superseded`]: a spawned CLI,
    /// whether Claude Code's held process, which its `say` ends, or a Codex
    /// run, ended by the wait in `child` that owns it (step 1b). The wait
    /// keeps waiting for it, bounded, so the lane is held until the process
    /// is reaped.
    EndsItself,
    /// It can be dropped at once: a routed turn, whose HTTP read can't be
    /// stopped and whose answer is never stored.
    DropAtOnce,
}

/// **How a turn was stopped.** Names only: never a person's words, which
/// would reach the work outcome's note and the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum How {
    /// The person wrote again (the watcher, from step 3), or in a group one
    /// of this install's agents did (step 4). `asker`: whether who wrote is
    /// whom the turn answers, which ends its walk; anybody else who may stop
    /// it, the agent's own person, stops only that turn.
    WroteAgain { asker: bool },
    /// The row was cancelled.
    Cancelled,
    /// The row was given to somebody else, by name.
    HandedTo(String),
    /// **Its agent stopped it for its person** (step 5), named: the person's
    /// next message replaced the work, and the agent's answer turn said so.
    StoppedFor(String),
    /// **Paused for a stat task** (#1649): its title. The row stays its
    /// agent's, and goes first after the stat.
    PausedFor(String),
    /// **Its agent paused by its person** (#2256 PR 6; D6), named: the row
    /// stays the agent's, `Claimed`, and goes first when it is resumed.
    Held(String),
    /// **Its agent removed by its person** (#2256 PR 6; D6), named: the row
    /// is cancelled next.
    Removed(String),
    /// **Its phase's ceiling** (#1816): the turn ran its whole time, and its
    /// runtime is told to end its process before the next turn starts.
    Ceiling,
}

/// **What stopped a turn:** who, by the name the room knows them by, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cause {
    pub by: String,
    pub how: How,
}

impl Cause {
    /// **Whether the turn's walk ends with it** (#1296, step 4): only when
    /// whom it answers wrote again. Their message drives the next walk.
    pub fn ends_the_walk(&self) -> bool {
        matches!(self.how, How::WroteAgain { asker: true })
    }
}

impl std::fmt::Display for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.how {
            How::WroteAgain { .. } => write!(f, "stopped: {} wrote again", self.by),
            How::Cancelled => write!(f, "stopped: {} cancelled it", self.by),
            How::HandedTo(to) => write!(f, "stopped: {} gave it to {to}", self.by),
            How::StoppedFor(them) => write!(f, "stopped: {} stopped it for {them}", self.by),
            How::Ceiling => write!(f, "stopped: {} ended it at its time limit", self.by),
            How::Held(agent) => write!(f, "stopped: {} paused {agent}", self.by),
            How::Removed(agent) => write!(f, "stopped: {} removed {agent}", self.by),
            How::PausedFor(stat) => write!(
                f,
                "stopped: {} paused it for the stat task \"{stat}\"",
                self.by
            ),
        }
    }
}

/// **A turn that was stopped**, as an error: not a failure, and never
/// retried. Its text is the cause's, which is what a work outcome's note says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Superseded(pub Cause);

impl std::fmt::Display for Superseded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for Superseded {}

/// A token's mode, as stored: 0 is unset.
const ENDS_ITSELF: u8 = 1;
const DROP_AT_ONCE: u8 = 2;

/// **One turn's stop token.** Cheap to clone: every clone is the same token.
#[derive(Clone, Default)]
pub struct Stop(Arc<Inner>);

#[derive(Default)]
struct Inner {
    /// How many times it was stopped: 0 or 1, since the first stop wins.
    /// Read lock-free by a runtime between slices of its wait.
    generation: AtomicU64,
    /// A [`Mode`], or 0 for none.
    mode: AtomicU8,
    cause: Mutex<Option<Cause>>,
    /// Woken on a stop and on a mode being set.
    notify: tokio::sync::Notify,
    /// The moves this turn made itself, which don't stop it.
    own: OwnMoves,
}

impl Stop {
    pub fn new() -> Self {
        Self::default()
    }

    /// **Stop the turn, for `cause`.** The first stop wins: a later one is
    /// ignored and returns false, so the cause is what stopped it first.
    pub fn stop(&self, cause: Cause) -> bool {
        let mut c = self.0.cause.lock().unwrap_or_else(|e| e.into_inner());
        if c.is_some() {
            return false;
        }
        *c = Some(cause);
        self.0.generation.fetch_add(1, Ordering::SeqCst);
        drop(c);
        self.0.notify.notify_waiters();
        true
    }

    /// Whether it was stopped, whatever its mode.
    pub fn is_stopped(&self) -> bool {
        self.0.generation.load(Ordering::SeqCst) > 0
    }

    /// The stop, as the error a stopped turn returns, if it was stopped.
    pub fn superseded(&self) -> Option<Superseded> {
        self.0
            .cause
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .map(Superseded)
    }

    /// **Say how this turn's runtime ends a stopped turn.** Wakes the wait, so
    /// a stop that landed before the mode was set is acted on now.
    pub fn set_mode(&self, mode: Mode) {
        let m = match mode {
            Mode::EndsItself => ENDS_ITSELF,
            Mode::DropAtOnce => DROP_AT_ONCE,
        };
        self.0.mode.store(m, Ordering::SeqCst);
        self.0.notify.notify_waiters();
    }

    /// The mode its runtime set, or `None` for a runtime that ignores it.
    pub fn mode(&self) -> Option<Mode> {
        match self.0.mode.load(Ordering::SeqCst) {
            ENDS_ITSELF => Some(Mode::EndsItself),
            DROP_AT_ONCE => Some(Mode::DropAtOnce),
            _ => None,
        }
    }

    /// **The only stop anything acts on:** a stopped token whose runtime said
    /// how it ends a turn. An unset token's turn runs to its end.
    pub fn acted_on(&self) -> Option<Superseded> {
        self.mode()?;
        self.superseded()
    }

    /// **A future that resolves at the next stop or mode change.** Pin it and
    /// call `enable` on it before checking the token, so a change between the
    /// check and the wait isn't missed.
    pub fn changed(&self) -> tokio::sync::futures::Notified<'_> {
        self.0.notify.notified()
    }

    /// The moves this turn made itself (see [`OwnMoves`]).
    pub fn own_moves(&self) -> OwnMoves {
        self.0.own.clone()
    }
}

/// **The board moves a turn made itself**, by sequence number: recorded by
/// the turn's own [`crate::Tasks`] handle, which every write of its tools
/// goes through, and asked by the work lane's watch, which ignores them.
///
/// **No window between a move and its record:** a write holds
/// [`OwnMoves::writing`] from before it appends until its seq is recorded,
/// and [`OwnMoves::is_own`] asks under the same lock. So the watch can't see
/// a turn's own cancel before it knows the cancel was the turn's.
#[derive(Clone, Default)]
pub struct OwnMoves(Arc<OwnInner>);

#[derive(Default)]
struct OwnInner {
    replies: AtomicU64,
    writing: Mutex<()>,
    seqs: Mutex<Vec<u64>>,
}

/// Keep a self-handoff running through the tool response, including the
/// socket flush for a spawned CLI. Dropped on errors as well.
pub struct MoveReply(Arc<OwnInner>);

impl Drop for MoveReply {
    fn drop(&mut self) {
        self.0.replies.fetch_sub(1, Ordering::SeqCst);
    }
}

impl OwnMoves {
    pub fn replying(&self) -> MoveReply {
        self.0.replies.fetch_add(1, Ordering::SeqCst);
        MoveReply(self.0.clone())
    }

    pub fn reply_pending(&self) -> bool {
        self.0.replies.load(Ordering::SeqCst) != 0
    }

    /// Held by a write, across the append and [`OwnMoves::record`].
    pub fn writing(&self) -> MutexGuard<'_, ()> {
        self.0.writing.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn record(&self, seq: u64) {
        self.0
            .seqs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(seq);
    }

    /// **Every move this turn made itself**, once any write in flight has
    /// recorded its seq (#1296, step 6): what a stopped turn's `Stopped` line
    /// names its rows from.
    pub fn seqs(&self) -> std::collections::BTreeSet<u64> {
        let _writing = self.writing();
        self.0
            .seqs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .copied()
            .collect()
    }

    /// Whether the move at `seq` was this turn's own, once any write in
    /// flight has recorded its seq.
    pub fn is_own(&self, seq: u64) -> bool {
        let _writing = self.writing();
        self.0
            .seqs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cancelled_by(who: &str) -> Cause {
        Cause {
            by: who.into(),
            how: How::Cancelled,
        }
    }

    #[test]
    fn the_first_stop_wins_and_its_cause_is_kept() {
        let s = Stop::new();
        assert!(!s.is_stopped());
        assert!(s.superseded().is_none());
        assert!(s.stop(cancelled_by("Yuki")));
        assert!(!s.stop(cancelled_by("Mia")), "a second stop is ignored");
        assert!(s.is_stopped());
        assert_eq!(s.superseded(), Some(Superseded(cancelled_by("Yuki"))));
    }

    #[test]
    fn a_clone_is_the_same_token() {
        let s = Stop::new();
        let c = s.clone();
        c.stop(cancelled_by("Yuki"));
        c.set_mode(Mode::DropAtOnce);
        assert!(s.is_stopped());
        assert_eq!(s.mode(), Some(Mode::DropAtOnce));
    }

    /// **Nothing acts on an unset token** (step 1): a runtime that ignores the
    /// token never said how it ends a turn, so its turn runs to its end.
    #[test]
    fn an_unset_token_is_never_acted_on() {
        let s = Stop::new();
        s.stop(cancelled_by("Yuki"));
        assert!(s.is_stopped());
        assert_eq!(s.acted_on(), None, "unset: not acted on");
        s.set_mode(Mode::EndsItself);
        assert_eq!(s.acted_on(), Some(Superseded(cancelled_by("Yuki"))));
    }

    #[test]
    fn the_cause_says_who_and_how_and_nothing_else() {
        let cause = |how| Cause {
            by: "Yuki".into(),
            how,
        };
        assert_eq!(
            cause(How::Cancelled).to_string(),
            "stopped: Yuki cancelled it"
        );
        assert_eq!(
            cause(How::HandedTo("j2".into())).to_string(),
            "stopped: Yuki gave it to j2"
        );
        assert_eq!(
            cause(How::WroteAgain { asker: true }).to_string(),
            "stopped: Yuki wrote again"
        );
        let agents = Cause {
            by: "j1".into(),
            how: How::StoppedFor("Yuki".into()),
        };
        assert_eq!(agents.to_string(), "stopped: j1 stopped it for Yuki");
        assert_eq!(
            Superseded(cause(How::Cancelled)).to_string(),
            "stopped: Yuki cancelled it"
        );
        // **Only whom it answers ends the walk** (step 4), and says it the
        // same way as anybody else who may stop it.
        assert!(cause(How::WroteAgain { asker: true }).ends_the_walk());
        assert!(!cause(How::WroteAgain { asker: false }).ends_the_walk());
        assert_eq!(
            cause(How::WroteAgain { asker: false }).to_string(),
            "stopped: Yuki wrote again"
        );
        assert!(!cause(How::Cancelled).ends_the_walk());
    }

    /// Whether `f` is ready on its first poll: what an enabled waiter is once
    /// its change has happened. No runtime, so no wait to bound.
    fn ready(f: std::pin::Pin<&mut tokio::sync::futures::Notified<'_>>) -> bool {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        std::future::Future::poll(f, &mut cx).is_ready()
    }

    /// **A change between the check and the wait isn't missed**: the waiter
    /// is enabled before the check, as the wait does it.
    #[test]
    fn a_waiter_enabled_before_a_stop_is_woken_by_it() {
        let s = Stop::new();
        let changed = s.changed();
        let mut changed = std::pin::pin!(changed);
        changed.as_mut().enable();
        assert!(!s.is_stopped());
        assert!(!ready(changed.as_mut()), "nothing has changed yet");
        s.stop(cancelled_by("Yuki"));
        assert!(ready(changed.as_mut()), "woken by the stop");
    }

    #[test]
    fn setting_the_mode_wakes_a_waiter() {
        let s = Stop::new();
        let changed = s.changed();
        let mut changed = std::pin::pin!(changed);
        changed.as_mut().enable();
        s.set_mode(Mode::EndsItself);
        assert!(ready(changed.as_mut()), "woken by the mode");
    }

    #[test]
    fn own_moves_are_known_by_seq() {
        let own = Stop::new().own_moves();
        assert!(!own.is_own(7));
        {
            let _w = own.writing();
            own.record(7);
        }
        assert!(own.is_own(7));
        assert!(!own.is_own(8));
        assert_eq!(own.seqs(), [7].into_iter().collect());
    }

    /// **The watch waits for a write in flight** before it answers: a
    /// thread holding `writing` records its seq, and `is_own` asked meanwhile
    /// answers only once it has.
    #[test]
    fn is_own_waits_for_a_write_in_flight() {
        let own = Stop::new().own_moves();
        let writer = own.clone();
        let (held, wait) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let _w = writer.writing();
            held.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(200));
            writer.record(42);
        });
        wait.recv_timeout(std::time::Duration::from_secs(5))
            .expect("the writer holds the lock");
        assert!(own.is_own(42), "asked mid-write, answered after the record");
        t.join().unwrap();
    }
}
