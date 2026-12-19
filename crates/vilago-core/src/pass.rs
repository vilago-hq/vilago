//! Reactions an agent owes but **cannot place yet**.
//!
//! A reaction in Delta Chat is placed on a MESSAGE, and a message is
//! per-account: an agent can only react to *its own copy*. So an agent offered
//! a message it wants to pass on frequently cannot say so — its copy has not
//! arrived over IMAP yet, and may be seconds or minutes behind the account that
//! observed the message first.
//!
//! n-way hit this and answered it by **not showing the pass at all**: a decliner
//! with no copy was counted "unshown" and the room got a text line instead. That
//! is the wrong trade twice over — it spends a message on what a reaction is for,
//! and it makes the cheapest disclosure in the system unreliable exactly when a
//! room is busy.
//!
//! Here the intent is **remembered and placed when the copy lands**. The trigger
//! needs no polling and no private API: the agent's copy arriving IS an
//! `IncomingMsg` on that agent's account, and the RFC 5322 Message-ID is the one
//! identifier that means the same thing on every account — so "this is the
//! message you owed a reaction on" is a map lookup at exactly the moment it
//! becomes true.
//!
//! What is owed is **bounded and expires**. A copy that never arrives must not
//! leave an agent silently owing a mark forever; giving up is an outcome and is
//! recorded like any other.

use crate::ids::{AgentId, ConvId};
use serde::{Deserialize, Serialize};

/// One reaction an agent owes on one message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pass {
    pub conv: ConvId,
    /// The RFC 5322 Message-ID: the only identifier that means the same thing
    /// on every account. A dc-core message id would be the wrong key here by
    /// construction, since the whole problem is that the agent has no such id
    /// for this message yet.
    pub rfc724: String,
    pub agent: AgentId,
    pub emoji: String,
    /// When it was owed, so it can be given up on.
    pub since: u64,
}

/// Everything owed, across conversations.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Passes {
    #[serde(default)]
    pending: Vec<Pass>,
}

/// More than this and something is wrong upstream; an unbounded queue is a leak
/// with a long fuse.
const MAX_PENDING: usize = 512;

impl Passes {
    /// Record that `p.agent` owes a mark on `p.rfc724`.
    ///
    /// Returns false if it was already owed: an agent offered the same message
    /// twice owes one reaction, not two, and dc-core would treat the second as
    /// replacing the first anyway.
    pub fn owe(&mut self, p: Pass) -> bool {
        if self
            .pending
            .iter()
            .any(|x| x.rfc724 == p.rfc724 && x.agent == p.agent)
        {
            return false;
        }
        self.pending.push(p);
        // Oldest first out: a mark nobody placed in 512 messages is not going
        // to be placed now, and the expiry below will not have reached it.
        while self.pending.len() > MAX_PENDING {
            self.pending.remove(0);
        }
        true
    }

    /// Everything `agent` owes on this message, removed from the queue.
    ///
    /// Called the moment that agent's own copy arrives, which is the only
    /// moment it becomes placeable.
    pub fn claim(&mut self, agent: &AgentId, rfc724: &str) -> Vec<Pass> {
        let (mine, rest): (Vec<Pass>, Vec<Pass>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| &p.agent == agent && p.rfc724 == rfc724);
        self.pending = rest;
        mine
    }

    /// Give up on marks older than `max_age` seconds, returning them so the
    /// caller can record that they were never shown.
    ///
    /// **Giving up is an outcome.** A copy that never arrives would otherwise
    /// leave an agent owing a mark forever, and a queue that only grows is
    /// indistinguishable from one that is working.
    pub fn expire(&mut self, now: u64, max_age: u64) -> Vec<Pass> {
        let (old, rest): (Vec<Pass>, Vec<Pass>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| now.saturating_sub(p.since) >= max_age);
        self.pending = rest;
        old
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

/// What an agent leaves on a message it was offered and did not take.
///
/// Same glyph n-way settled on, deliberately: the vocabulary is shared with
/// anybody who has used that system, and "no comment" is exactly what a pass
/// means. It is a REACTION and never a message — a pass that cost a chat line
/// would spend the attention the ring exists to ration.
pub const PASS: &str = "😶";

#[cfg(test)]
mod tests {
    use super::*;

    fn p(agent: &str, mid: &str, at: u64) -> Pass {
        Pass {
            conv: ConvId("room".into()),
            rfc724: mid.into(),
            agent: AgentId(agent.into()),
            emoji: PASS.into(),
            since: at,
        }
    }

    #[test]
    fn a_mark_owed_before_the_copy_arrives_is_placed_when_it_does() {
        // The whole point. n-way dropped this case and put a text line in the
        // room instead, which spends a message on what a reaction is for.
        let mut q = Passes::default();
        assert!(q.owe(p("j2", "<m1@h>", 0)));
        assert_eq!(q.len(), 1, "owed, not lost");

        // j2's own copy lands.
        let got = q.claim(&AgentId("j2".into()), "<m1@h>");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].emoji, PASS);
        assert!(q.is_empty(), "and it is no longer owed");
    }

    #[test]
    fn another_agents_copy_arriving_does_not_place_your_mark() {
        // A reaction is per-account: only the owing agent's own copy can carry
        // it, so j3's copy landing must leave scout still owing.
        let mut q = Passes::default();
        q.owe(p("j2", "<m1@h>", 0));
        assert!(q.claim(&AgentId("j3".into()), "<m1@h>").is_empty());
        assert_eq!(q.len(), 1, "still j2's to place");
    }

    #[test]
    fn a_different_message_arriving_does_not_place_it_either() {
        let mut q = Passes::default();
        q.owe(p("j2", "<m1@h>", 0));
        assert!(q.claim(&AgentId("j2".into()), "<m2@h>").is_empty());
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn the_same_mark_is_owed_once() {
        let mut q = Passes::default();
        assert!(q.owe(p("j2", "<m1@h>", 0)));
        assert!(!q.owe(p("j2", "<m1@h>", 5)), "already owed");
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn several_agents_can_owe_a_mark_on_one_message() {
        // A ring walk where two members pass is the ordinary case.
        let mut q = Passes::default();
        q.owe(p("j2", "<m1@h>", 0));
        q.owe(p("j3", "<m1@h>", 0));
        assert_eq!(q.claim(&AgentId("j2".into()), "<m1@h>").len(), 1);
        assert_eq!(q.claim(&AgentId("j3".into()), "<m1@h>").len(), 1);
        assert!(q.is_empty());
    }

    #[test]
    fn a_copy_that_never_arrives_is_given_up_on_and_says_so() {
        // Giving up is an outcome. A queue that only grows is
        // indistinguishable from one that is working.
        let mut q = Passes::default();
        q.owe(p("j2", "<old@h>", 100));
        q.owe(p("j2", "<new@h>", 900));
        let gone = q.expire(1000, 600);
        assert_eq!(gone.len(), 1);
        assert_eq!(gone[0].rfc724, "<old@h>");
        assert_eq!(q.len(), 1, "the recent one is still owed");
    }

    #[test]
    fn the_queue_is_bounded() {
        let mut q = Passes::default();
        for i in 0..(MAX_PENDING + 50) {
            q.owe(p("j2", &format!("<m{i}@h>"), i as u64));
        }
        assert_eq!(q.len(), MAX_PENDING);
        // The oldest went, not the newest: a recent mark is the one still
        // worth placing.
        assert!(q.claim(&AgentId("j2".into()), "<m0@h>").is_empty());
        assert_eq!(
            q.claim(&AgentId("j2".into()), &format!("<m{}@h>", MAX_PENDING + 49))
                .len(),
            1
        );
    }
}
