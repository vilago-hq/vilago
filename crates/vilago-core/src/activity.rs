//! **When a slow turn should show a sign of life, and which one.**
//!
//! Ported from n-way's `internal/activity` (#414), whose rule is the whole
//! design and is kept exactly:
//!
//! > ONE REACTION AT THE START, AND AT MOST ONE MORE PER TURN PER MINUTE.
//! > Tool events RECORD; they never send.
//!
//! **That bound is not tidiness.** Every reaction is a separate encrypted SMTP
//! send. n-way records what the unthrottled version cost in dc-claude-channel:
//! a long multi-step turn *"easily generates 30-50 reactions per user message"*,
//! and throttling *"keeps the chatmail server from rate-limiting the account"*.
//! We have just spent a night proving how little slack that server has.
//!
//! The acknowledgement is separate from the beat and fires once per TURN, at
//! once. Without it the first minute of every message is indistinguishable from
//! nothing having happened -- and since a pass became a reaction, the reaction
//! channel carries a pass mark, an activity mark, and an absence, where absence
//! meant "working, under a minute" OR "nobody took it" OR "the harness is
//! down". The acknowledgement collapses that third reading.
//!
//! Pure: no dc-core, no clock of its own. Everything that needs the time is
//! given it, so a test can drive an hour of a turn in a microsecond.

use std::time::{Duration, Instant};

/// How long after a turn is armed the FIRST beat may fire -- "how long until
/// the room learns this turn is slow". The acknowledgement is not on this
/// clock; it fires at once.
pub const FIRST_DELAY: Duration = Duration::from_secs(60);

/// The cadence between beats after that -- "how often may the turn say more".
/// This is the number the SMTP argument is about.
pub const BEAT: Duration = Duration::from_secs(60);

/// What the turn is doing, as coarsely as one emoji can say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Before any tool runs, AND the reading tools. From outside they are the
    /// same thing -- the agent is working something out.
    Thinking,
    Coding,
    Running,
    Web,
    Delegating,
}

/// The class a tool belongs to, if it has one.
///
/// **One map across BOTH tool surfaces**, because they mean the same work and a
/// second map is a second place to forget. It carries our own registry, the
/// Claude Code CLI's names, and the routed names a workspace tool set would use
/// -- the last of those ahead of the tools themselves, so the indicator does not
/// have to be revisited when they land.
///
/// A tool that is not here maps to nothing and LEAVES THE CLASS ALONE, which is
/// right for a tool nobody has thought about: an unfamiliar name should not
/// claim the turn is thinking when it might be writing. `assign_task` and
/// `task_act` are deliberately absent -- the board already announces those, and
/// saying it twice in two channels is the noise this bound exists to stop.
pub fn class_of(tool: &str) -> Option<Class> {
    Some(match tool {
        // Ours, today. A routed agent has only these, so it reads as thinking
        // throughout -- accurate now, and the thing to revisit when it gets
        // tools that touch something.
        "recall" | "my_tasks" | "room_tasks" | "remember" => Class::Thinking,
        "create_agent" => Class::Delegating,
        // The Claude Code CLI's.
        "Read" | "Grep" | "Glob" | "LS" => Class::Thinking,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => Class::Coding,
        "Bash" => Class::Running,
        "WebFetch" | "WebSearch" => Class::Web,
        "Agent" | "Task" => Class::Delegating,
        // A routed workspace tool set, when it exists.
        "read_file" | "grep" | "glob" | "list_dir" => Class::Thinking,
        "write_file" | "edit_file" => Class::Coding,
        "run" => Class::Running,
        "fetch" => Class::Web,
        _ => return None,
    })
}

/// The emoji for each class.
///
/// n-way's palette by way of dc-claude-channel, minus its todo-step keycaps
/// (never debounced there, and the noisiest part of it). The AI-magic emoji --
/// sparkles, crystal ball, wand -- are deliberately absent: they undercut the
/// "actually doing work" tone of everything else.
pub fn pool(class: Class) -> &'static [&'static str] {
    match class {
        Class::Thinking => &["🤔", "💭", "🧠", "💡", "🔍", "🔎"],
        Class::Coding => &["✏️", "🖊️", "🎨", "🪡"],
        Class::Running => &["⚙️", "🔨", "🔧", "⛏️"],
        Class::Web => &["🌐"],
        Class::Delegating => &["🤝"],
    }
}

/// Scrambles a counter so its low bits are usable as a pool index.
///
/// The MurmurHash3 finalizer: public domain, no state, four lines. A whole hash
/// crate would be a dependency for three multiplications.
///
/// **Not decoration.** The seed is used modulo a pool's length -- 4 for most, 6
/// for Thinking -- so a raw nanosecond count hands that modulus the CLOCK'S LOW
/// BITS, and those are not uniform. A platform with microsecond granularity
/// produces multiples of 1000, and 1000 mod 4 is 0, so every turn would draw the
/// same emoji and the bug this exists to fix would come back wearing a
/// timestamp. n-way measured it on a fixture striding 137us: every
/// acknowledgement identical before the mix, varied after.
fn mix(mut v: u64) -> u64 {
    v ^= v >> 33;
    v = v.wrapping_mul(0xff51_afd7_ed55_8ccd);
    v ^= v >> 33;
    v = v.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    v ^ (v >> 33)
}

/// One turn's sign-of-life state.
#[derive(Debug)]
pub struct State {
    class: Class,
    /// Whether any tool has run. The acknowledgement fires before one has, and
    /// says so by drawing from Thinking.
    tool_ran: bool,
    /// When the last reaction went out, so a beat is a whole cadence after it
    /// rather than after the turn began.
    last: Option<Instant>,
    /// Which emoji of the class's pool comes next, so a turn that beats several
    /// times does not repeat itself.
    nth: usize,
    acknowledged: bool,
    /// Whether the first tool's reaction has already gone out -- see
    /// [`tool_seen`](Self::tool_seen). Separate from `tool_ran`, which says
    /// only that a tool HAS run.
    tool_shown: bool,
    /// Set when the turn is over. `due` returns None from then on.
    stopped: bool,
}

impl State {
    /// A turn beginning. `now` is when it was armed; `seed` varies per turn.
    ///
    /// **The selector does NOT start at zero.** A per-turn counter gives variety
    /// only within one turn, and most turns never reach a second beat -- so
    /// every slow turn in the system shows the same emoji, forever. n-way
    /// shipped exactly that and its owner noticed (#550); so did ours.
    ///
    /// `seed` is the caller's, so this module keeps no clock and no random
    /// source: a test can drive an hour in a microsecond, and there is nothing
    /// to seed or to keep deterministic. Pass something that varies per turn --
    /// the wall clock in nanoseconds is what the harness uses.
    pub fn armed(now: Instant, seed: u64) -> Self {
        Self {
            class: Class::Thinking,
            tool_ran: false,
            last: Some(now),
            nth: (mix(seed) % 1_000_000) as usize,
            acknowledged: false,
            tool_shown: false,
            stopped: false,
        }
    }

    /// The one reaction that fires AT ONCE, once per turn.
    ///
    /// Draws from Thinking rather than a pool of its own: a turn's first
    /// reaction is always sent before any tool has run, so it IS a thinking
    /// beat, one that fires immediately instead of after a minute. n-way gave
    /// it a separate pool and dropped it -- the distinction it bought ("did
    /// anybody take this" versus "this is what it is doing") is one nobody
    /// asked for, at the cost of a second palette.
    ///
    /// It does NOT move the beat clock: the first beat is still due a whole
    /// `FIRST_DELAY` after the turn began.
    pub fn acknowledge(&mut self) -> Option<&'static str> {
        if self.acknowledged {
            return None;
        }
        self.acknowledged = true;
        // READS the selector and does not advance it: the acknowledgement must
        // leave both the clock and the beat sequence as it found them, or the
        // throttle stops being stateable.
        let p = pool(Class::Thinking);
        Some(p[self.nth % p.len()])
    }

    /// A tool ran. **Records, never sends** -- the sending is `tool_seen`,
    /// asked for by whatever holds the account and the message.
    pub fn tool(&mut self, name: &str) {
        self.tool_ran = true;
        if let Some(c) = class_of(name) {
            self.class = c;
        }
    }

    /// The reaction owed for the FIRST tool of this turn, once.
    ///
    /// **Without it the class this module computes is never shown.** `tool`
    /// sets the class and only `due` can carry it, which needs a whole [`BEAT`]
    /// of turn to have elapsed. MEASURED across every turn this harness has
    /// ever run: the longest was 49.76s, so not one beat has ever come due, and
    /// the tool classes have been computed and thrown away every time. What a
    /// person saw was the opening thinking emoji, for the whole turn, whatever
    /// the agent went on to do. n-way found the same thing (#566) -- "in
    /// practice NOTHING showed for it except the reply itself".
    ///
    /// ONCE, not per tool. A turn makes many calls and every reaction is a
    /// separate encrypted send to every member of the room; the unthrottled
    /// version of this measured 30-50 sends for one message. The transition
    /// worth paying for is thinking to doing, and there is only one of those.
    ///
    /// It counts as a beat and RESETS THE CLOCK to itself, so the next beat is
    /// a full [`BEAT`] after this reaction rather than after the turn began --
    /// otherwise a tool running a second before the first beat was due produces
    /// two reactions back to back.
    pub fn tool_seen(&mut self, now: Instant) -> Option<&'static str> {
        if self.stopped || !self.tool_ran || self.tool_shown {
            return None;
        }
        self.tool_shown = true;
        self.last = Some(now);
        let p = pool(self.class);
        let e = p[self.nth % p.len()];
        self.nth += 1;
        Some(e)
    }

    /// The turn is over: no further beat is due, whatever the clock says.
    ///
    /// **This is what keeps the last mark last.** A turn's final reaction --
    /// the 😶 of a pass, or the empty string that takes the mark down -- is
    /// sent by the caller right after this. Without the flag, a beat that came
    /// due in the meantime would be selected on the next tick and sent OVER
    /// that final mark, because dc-core keeps one reaction per author: the
    /// room would be told an agent is still thinking about a message it has
    /// already finished with.
    pub fn stop(&mut self) {
        self.stopped = true;
    }

    /// The beat, if one is due -- at most one per [`BEAT`], and none once the
    /// turn has [`stop`](Self::stop)ped.
    pub fn due(&mut self, now: Instant) -> Option<&'static str> {
        if self.stopped {
            return None;
        }
        let since = now.saturating_duration_since(self.last?);
        if since < BEAT {
            return None;
        }
        self.last = Some(now);
        let p = pool(self.class);
        let e = p[self.nth % p.len()];
        self.nth += 1;
        Some(e)
    }

    /// What the turn is doing now.
    pub fn class(&self) -> Class {
        self.class
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_acknowledgement_fires_once_and_at_once() {
        let t0 = Instant::now();
        let mut s = State::armed(t0, 0);
        assert!(s.acknowledge().is_some(), "at once, before any tool");
        assert_eq!(s.acknowledge(), None, "and once per turn, never again");
        // And it did not move the beat clock: the first beat is still a whole
        // delay away.
        assert_eq!(s.due(t0 + Duration::from_secs(59)), None);
        assert!(s.due(t0 + FIRST_DELAY).is_some());
    }

    /// **The whole bound.** Every reaction is a separate encrypted send, and the
    /// unthrottled version of this produced 30-50 per message.
    #[test]
    fn a_tool_records_and_never_sends() {
        let t0 = Instant::now();
        let mut s = State::armed(t0, 0);
        for _ in 0..30 {
            s.tool("Bash");
        }
        assert_eq!(s.class(), Class::Running, "the class moved");
        assert_eq!(
            s.due(t0 + Duration::from_secs(30)),
            None,
            "and sent nothing"
        );
        assert!(s.due(t0 + BEAT).is_some(), "the beat carries it, once");
    }

    #[test]
    fn the_first_tool_shows_at_once_and_only_once() {
        let t0 = Instant::now();
        let mut s = State::armed(t0, 7);
        s.acknowledge();

        assert_eq!(
            s.tool_seen(t0),
            None,
            "nothing is owed before a tool has actually run"
        );
        s.tool("Bash");
        let shown = s
            .tool_seen(t0 + Duration::from_secs(3))
            .expect("the first tool shows at once, not a whole BEAT later");
        assert!(
            pool(Class::Running).contains(&shown),
            "Bash ran, so the mark says Running, not Thinking: {shown}"
        );
        assert_eq!(
            s.tool_seen(t0 + Duration::from_secs(4)),
            None,
            "a second tool must not send again -- every reaction is an encrypted \
             send to the whole room, and per-tool measured 30-50 for one message"
        );
    }

    #[test]
    fn the_first_tool_resets_the_beat_clock() {
        // A tool that runs just before the first beat was due would otherwise
        // produce two reactions a second apart.
        let t0 = Instant::now();
        let mut s = State::armed(t0, 7);
        s.tool("Bash");
        let at = t0 + BEAT - Duration::from_secs(1);
        assert!(s.tool_seen(at).is_some());
        assert_eq!(
            s.due(at + Duration::from_secs(1)),
            None,
            "the original beat must not fire a second after the tool's mark"
        );
        assert!(
            s.due(at + BEAT).is_some(),
            "a full cadence after THIS reaction, the beat resumes"
        );
    }

    #[test]
    fn a_stopped_turn_shows_no_tool_either() {
        let t0 = Instant::now();
        let mut s = State::armed(t0, 7);
        s.tool("Bash");
        s.stop();
        assert_eq!(
            s.tool_seen(t0 + Duration::from_secs(1)),
            None,
            "a tool reaction after the turn ended would be sent over its final mark"
        );
    }

    #[test]
    fn a_stopped_turn_beats_no_more() {
        let t0 = Instant::now();
        let mut s = State::armed(t0, 7);
        s.stop();
        assert_eq!(
            s.due(t0 + BEAT),
            None,
            "a beat after the turn ended would be sent OVER its final mark"
        );
        assert_eq!(s.due(t0 + BEAT + BEAT), None, "and stays stopped");
    }

    #[test]
    fn stopping_does_not_rewrite_what_was_already_shown() {
        // The acknowledgement has gone out and the room can see it. `stop`
        // bounds what comes NEXT; it is not a retraction, which is the
        // caller's send of the empty reaction.
        let t0 = Instant::now();
        let mut s = State::armed(t0, 7);
        let shown = s.acknowledge().expect("armed turns acknowledge");
        s.stop();
        assert!(pool(Class::Thinking).contains(&shown));
    }

    #[test]
    fn a_beat_is_at_most_one_per_cadence() {
        let t0 = Instant::now();
        let mut s = State::armed(t0, 0);
        assert!(s.due(t0 + BEAT).is_some());
        assert_eq!(s.due(t0 + BEAT + Duration::from_secs(1)), None);
        assert!(s.due(t0 + BEAT + BEAT).is_some(), "a whole cadence later");
    }

    #[test]
    fn beats_walk_the_pool_rather_than_repeating() {
        let t0 = Instant::now();
        let mut s = State::armed(t0, 0);
        let a = s.due(t0 + BEAT).unwrap();
        let b = s.due(t0 + BEAT + BEAT).unwrap();
        assert_ne!(a, b, "a turn that beats twice should not look stuck");
    }

    /// **Two turns in a row must not open on the same emoji.** A per-turn
    /// counter starting at zero gives variety only WITHIN a turn, and most
    /// turns never reach a second beat -- so every slow turn in the system
    /// shows the same face forever. n-way shipped that and its owner noticed
    /// (#550); so did ours.
    #[test]
    fn turns_do_not_all_open_on_the_same_emoji() {
        let t0 = Instant::now();
        let seen: std::collections::BTreeSet<&str> = (0..400)
            .map(|i| State::armed(t0, i).acknowledge().unwrap())
            .collect();
        assert!(
            seen.len() >= 5,
            "400 turns drew only {} of 6 thinking emoji: {seen:?}",
            seen.len()
        );
    }

    /// **The trap in the fix.** The seed is used modulo a pool length, so a raw
    /// clock hands that modulus its LOW BITS -- and a platform with microsecond
    /// granularity produces multiples of 1000, where 1000 mod 4 is 0. Unmixed,
    /// every turn draws the same emoji again, wearing a timestamp.
    #[test]
    fn a_coarse_clock_still_varies_because_the_seed_is_mixed() {
        let t0 = Instant::now();
        // Nanosecond values as a microsecond-granular clock would produce them.
        let seen: std::collections::BTreeSet<&str> = (0..200)
            .map(|i| State::armed(t0, i * 1_000).acknowledge().unwrap())
            .collect();
        assert!(
            seen.len() >= 5,
            "a coarse clock collapsed the pool: {seen:?}"
        );

        // And the same seed is stable -- this is a scramble, not a random.
        assert_eq!(
            State::armed(t0, 12345).acknowledge(),
            State::armed(t0, 12345).acknowledge()
        );
    }

    /// An unfamiliar tool leaves the class alone rather than claiming the turn
    /// is thinking when it might be writing.
    #[test]
    fn an_unknown_tool_does_not_move_the_class() {
        let mut s = State::armed(Instant::now(), 0);
        s.tool("Bash");
        s.tool("some_tool_nobody_has_thought_about");
        assert_eq!(s.class(), Class::Running);
    }

    /// The board announces these itself; saying it twice in two channels is the
    /// noise the bound exists to stop.
    #[test]
    fn the_board_tools_have_no_class_of_their_own() {
        assert_eq!(class_of("assign_task"), None);
        assert_eq!(class_of("task_act"), None);
        assert_eq!(class_of("recall"), Some(Class::Thinking));
    }

    #[test]
    fn both_tool_surfaces_are_in_one_map() {
        for (a, b) in [
            ("Read", "read_file"),
            ("Bash", "run"),
            ("WebFetch", "fetch"),
        ] {
            assert_eq!(class_of(a), class_of(b), "{a} and {b} are the same work");
            assert!(class_of(a).is_some());
        }
    }
}
