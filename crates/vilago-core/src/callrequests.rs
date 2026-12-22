//! **Calls an agent asked to place** (#935): which agent asked to ring its
//! person, about what, and the call that went out -- or why none did.
//!
//! `calls.jsonl`, in the shape of the card requests (`cardrequests::Line`):
//! the tool writes `requested`; the harness writes `claimed` before it rings
//! (#878), then `sent` with the call's message, or `refused` with why.
//!
//! **The `sent` lines are the count ADR 0007 §6 asked for** before any call
//! went out -- "an outbound call is the one delivery that must not ship
//! before the thing that counts it": which agent rang whom, and when.

use crate::cardrequests::{Request, Requests, Sent};
use crate::{AgentId, ConvId, HumanId, TurnId};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// **No ringing from this hour** on the callee's clock (#935 1b, Yuki
/// 2026-10-09)...
pub const QUIET_FROM: u32 = 21;
/// ...**until this one**.
pub const QUIET_UNTIL: u32 = 8;
/// **At most this many calls a day from one agent to its person** (#935 1b).
pub const PER_DAY: usize = 3;

/// Why a call nobody asked for just now may not ring.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoCall {
    /// Quiet hours where they are; `local` is their time now.
    Quiet { local: String },
    /// This agent has rung them [`PER_DAY`] times today already.
    Enough,
    /// Their time zone is not known, so quiet hours cannot be told.
    NoZone,
}

impl std::fmt::Display for NoCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NoCall::Quiet { local } => write!(
                f,
                "it is {local} where they are, inside their quiet hours \
                 ({QUIET_FROM:02}:00-{QUIET_UNTIL:02}:00)"
            ),
            NoCall::Enough => write!(f, "I have already rung them {PER_DAY} times today"),
            NoCall::NoZone => write!(
                f,
                "I do not know their time zone, so I cannot tell whether it is quiet hours"
            ),
        }
    }
}

/// **Whether a call may ring now** (#935 1b, Yuki 2026-10-09). One the person
/// asked for in person always may: quiet hours do not apply to it, and it is
/// counted but never capped. Any other rings only outside quiet hours on
/// their clock, and while this agent has rung them fewer than [`PER_DAY`]
/// times today (`today`).
pub fn may_ring(
    now: u64,
    zone: Option<chrono_tz::Tz>,
    in_person: bool,
    today: usize,
) -> std::result::Result<(), NoCall> {
    use chrono::Timelike as _;
    if in_person {
        return Ok(());
    }
    let tz = zone.ok_or(NoCall::NoZone)?;
    let local = chrono::DateTime::from_timestamp(now as i64, 0)
        .unwrap_or_default()
        .with_timezone(&tz);
    if local.hour() >= QUIET_FROM || local.hour() < QUIET_UNTIL {
        return Err(NoCall::Quiet {
            local: local.format("%H:%M").to_string(),
        });
    }
    if today >= PER_DAY {
        return Err(NoCall::Enough);
    }
    Ok(())
}

/// What the agent asked to ring its person about.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Asked {
    /// One line: why it is calling. Said first on the call.
    pub about: String,
    /// What it is calling to tell them. Sent as a message instead when they
    /// do not pick up.
    pub brief: String,
    /// **The person asked for this call themselves, just now** (#935): their
    /// message or ring note, or a task handed to this agent within ten
    /// minutes of the work turn starting (#2308). Still counted when placed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_person: bool,
    /// **What the call is for is in the chat already** (#935 piece 3): a
    /// row's end, whose line #931 posts. Not picked up, held or not placed,
    /// nothing more is sent -- the line is there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub written: bool,
    /// The board row that asked for this call, if any (#2308).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<crate::TaskId>,
}

/// What a placed call's `sent` line adds: nothing yet. The call is the
/// message `(account, msg)` the line already names.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Placed {}

/// One line of `calls.jsonl`.
pub type Line = crate::cardrequests::Line<Asked, Placed>;

/// The calls asked for, and what became of each.
pub struct CallRequests {
    requests: Requests<Asked, Placed>,
}

impl CallRequests {
    pub fn open(root: &Path) -> Result<Self> {
        Ok(Self {
            requests: Requests::open(root, "calls.jsonl")?,
        })
    }

    /// **Record that `asked_by` wants to ring `human`**, and return the
    /// request's number. The same ask while it still waits is the same
    /// request: one call, however often the turn repeats itself.
    pub fn request(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        asked: Asked,
    ) -> Result<u64> {
        self.requests
            .request(human, asked_by, conv, turn, asked, |a, b| a == b)
    }

    /// Where `calls.jsonl` stands: taken before a turn, so the rows step
    /// after it can be told which calls the reply asked for (#1118).
    pub fn tip(&self) -> Result<u64> {
        self.requests.tip()
    }

    /// **The calls `by` asked for in `conv` after `after`** (#1118), oldest
    /// first, rung by now or not.
    pub fn asked_after(
        &self,
        after: u64,
        by: &AgentId,
        conv: &ConvId,
    ) -> Result<Vec<Request<Asked>>> {
        self.requests.requested_after(after, by, conv)
    }

    /// The calls asked for and not yet claimed, oldest first.
    pub fn unsent(&self) -> Result<Vec<Request<Asked>>> {
        self.requests.unsent()
    }

    /// Claim `request` before ringing (#878): `false` when it is answered or
    /// another run has it.
    pub fn claim(&self, request: u64) -> Result<bool> {
        self.requests.claim(request)
    }

    /// Claimed and never answered: the last run stopped while ringing.
    pub fn unfinished(&self) -> Result<Vec<Request<Asked>>> {
        self.requests.unfinished()
    }

    /// The call for `request` is message `msg` on `account`.
    pub fn placed(&self, request: u64, account: u32, msg: u32) -> Result<()> {
        self.requests.sent(request, account, msg, Placed {})
    }

    /// No call was placed for `request`, and why.
    pub fn refused(&self, request: u64, why: &str) -> Result<()> {
        self.requests.refused(request, why)
    }

    /// Every call placed, with the request it answered, oldest first.
    pub fn calls(&self) -> Result<Vec<Sent<Asked, Placed>>> {
        self.requests.sends()
    }

    /// **How many calls `agent` has placed to `human` today** (#935 1b), on
    /// their clock (`zone`; UTC when it is not known), by when each was
    /// asked -- a call is placed right after it is asked.
    pub fn placed_today(
        &self,
        human: &HumanId,
        agent: &AgentId,
        zone: Option<chrono_tz::Tz>,
        now: u64,
    ) -> Result<usize> {
        let day = |t: u64| {
            let utc = chrono::DateTime::from_timestamp(t as i64, 0).unwrap_or_default();
            match zone {
                Some(tz) => utc.with_timezone(&tz).date_naive(),
                None => utc.date_naive(),
            }
        };
        let today = day(now);
        Ok(self
            .calls()?
            .iter()
            .filter(|c| {
                c.request.human == *human
                    && c.request.asked_by == *agent
                    && day(c.request.at) == today
            })
            .count())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(about: &str) -> Asked {
        Asked {
            about: about.into(),
            brief: "the brief".into(),
            in_person: true,
            written: false,
            row: None,
        }
    }

    /// **One call per ask** (#935): the same ask again while it waits is the
    /// same request, and a different one is its own.
    #[test]
    fn the_same_ask_again_is_the_same_call() {
        let root = crate::test_support::scratch("vilago-callrequests-same");
        let c = CallRequests::open(&root).unwrap();
        let (yuki, j1) = (HumanId("yuki".into()), AgentId("j1".into()));
        let (conv, turn) = (ConvId("dm".into()), TurnId("m:1@x".into()));
        let one = c
            .request(&yuki, &j1, &conv, &turn, ask("the build"))
            .unwrap();
        let again = c
            .request(&yuki, &j1, &conv, &turn, ask("the build"))
            .unwrap();
        let other = c
            .request(&yuki, &j1, &conv, &turn, ask("the deploy"))
            .unwrap();
        assert_eq!(one, again);
        assert_ne!(one, other);
        assert_eq!(c.unsent().unwrap().len(), 2);
    }

    /// **What a turn asked for is read after its tip** (#1118): only this
    /// agent's, only in this room, and still there once it is rung.
    #[test]
    fn the_calls_asked_after_the_tip_are_this_agents_in_this_room() {
        let root = crate::test_support::scratch("vilago-callrequests-after");
        let c = CallRequests::open(&root).unwrap();
        let (yuki, j1, j2) = (
            HumanId("yuki".into()),
            AgentId("j1".into()),
            AgentId("j2".into()),
        );
        let (dm, group, turn) = (
            ConvId("dm".into()),
            ConvId("group".into()),
            TurnId("m:1@x".into()),
        );
        c.request(&yuki, &j1, &dm, &turn, ask("before")).unwrap();
        let tip = c.tip().unwrap();
        let mine = c.request(&yuki, &j1, &dm, &turn, ask("the build")).unwrap();
        c.request(&yuki, &j2, &dm, &turn, ask("j2's")).unwrap();
        c.request(&yuki, &j1, &group, &turn, ask("elsewhere"))
            .unwrap();
        assert!(c.claim(mine).unwrap());
        c.placed(mine, 1, 7).unwrap();
        let asked = c.asked_after(tip, &j1, &dm).unwrap();
        assert_eq!(
            asked
                .iter()
                .map(|r| r.asked.about.as_str())
                .collect::<Vec<_>>(),
            ["the build"]
        );
        assert_eq!(asked[0].seq, mine);
    }

    /// **Quiet hours and the cap** (#935 1b, Yuki 2026-10-09), on the
    /// callee's clock; a call asked for in person is exempt from both.
    #[test]
    fn a_call_nobody_asked_for_now_keeps_quiet_hours_and_the_cap() {
        use chrono::TimeZone as _;
        let la: chrono_tz::Tz = "America/Los_Angeles".parse().unwrap();
        let at = |h: u32, m: u32| {
            la.with_ymd_and_hms(2026, 10, 9, h, m, 0)
                .unwrap()
                .timestamp() as u64
        };
        for (h, m) in [(8, 0), (12, 0), (20, 59)] {
            assert_eq!(may_ring(at(h, m), Some(la), false, 0), Ok(()), "{h}:{m}");
        }
        for (h, m) in [(21, 0), (23, 30), (3, 0), (7, 59)] {
            assert!(
                matches!(
                    may_ring(at(h, m), Some(la), false, 0),
                    Err(NoCall::Quiet { .. })
                ),
                "{h}:{m}"
            );
        }
        assert_eq!(
            may_ring(at(23, 30), Some(la), false, 0)
                .unwrap_err()
                .to_string(),
            "it is 23:30 where they are, inside their quiet hours (21:00-08:00)"
        );
        assert_eq!(may_ring(at(12, 0), Some(la), false, 2), Ok(()));
        assert_eq!(may_ring(at(12, 0), Some(la), false, 3), Err(NoCall::Enough));
        assert_eq!(may_ring(at(12, 0), None, false, 0), Err(NoCall::NoZone));
        // In person: neither quiet hours, nor the cap, nor a zone.
        assert_eq!(may_ring(at(23, 30), None, true, 9), Ok(()));
    }

    /// **Today is their day** (#935 1b): a call is counted on the day it
    /// was asked on their clock, for its agent and its person only.
    #[test]
    fn calls_are_counted_by_their_day_their_agent_and_their_person() {
        let root = crate::test_support::scratch("vilago-callrequests-today");
        let c = CallRequests::open(&root).unwrap();
        let (yuki, j1, j2) = (
            HumanId("yuki".into()),
            AgentId("j1".into()),
            AgentId("j2".into()),
        );
        let (conv, turn) = (ConvId("dm".into()), TurnId("m:1@x".into()));
        for (who, about) in [(&j1, "a"), (&j1, "b"), (&j2, "c")] {
            let seq = c.request(&yuki, who, &conv, &turn, ask(about)).unwrap();
            c.claim(seq).unwrap();
            c.placed(seq, 1, seq as u32).unwrap();
        }
        let now = crate::now();
        assert_eq!(c.placed_today(&yuki, &j1, None, now).unwrap(), 2);
        assert_eq!(c.placed_today(&yuki, &j2, None, now).unwrap(), 1);
        assert_eq!(
            c.placed_today(&yuki, &j1, None, now + 2 * 86_400).unwrap(),
            0
        );
    }

    /// **A placed call is counted and no longer waits** (#935, ADR 0007 §6):
    /// claimed, then placed, it is in `calls` and not in `unsent`.
    #[test]
    fn a_placed_call_is_counted() {
        let root = crate::test_support::scratch("vilago-callrequests-placed");
        let c = CallRequests::open(&root).unwrap();
        let seq = c
            .request(
                &HumanId("yuki".into()),
                &AgentId("j1".into()),
                &ConvId("dm".into()),
                &TurnId("m:1@x".into()),
                ask("the build"),
            )
            .unwrap();
        assert!(c.claim(seq).unwrap());
        assert!(!c.claim(seq).unwrap(), "claimed once");
        c.placed(seq, 1, 42).unwrap();
        assert!(c.unsent().unwrap().is_empty());
        let calls = c.calls().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!((calls[0].account, calls[0].msg), (1, 42));
        assert_eq!(calls[0].request.asked.about, "the build");
    }
}
