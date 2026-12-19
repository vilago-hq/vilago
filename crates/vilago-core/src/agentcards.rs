//! **The Agent Config cards** (#499): who asked for one, and which card went
//! out where. `agentcards.jsonl`, beside `keycards.jsonl`; both files' lines
//! are `cardrequests::Line`.
//!
//! A card is told apart from every other app by the message the harness sent
//! it as -- `(account, msg)` -- never by its name. One card per person is
//! live: the newest sent. The harness answers only the live one, and tells
//! the others they have been replaced.

use crate::cardrequests::{Requests, Sent};
use crate::{AgentId, ConvId, HumanId, TurnId};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// What an Agent Config card's request asks for: the agent it opens on.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Asked {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<AgentId>,
}

/// What an Agent Config card's `sent` line adds: the card's version.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Version {
    pub version: String,
}

/// One line of `agentcards.jsonl`.
pub type Line = crate::cardrequests::Line<Asked, Version>;

/// A request for the card.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub seq: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub turn: TurnId,
    pub start: Option<AgentId>,
}

impl From<crate::cardrequests::Request<Asked>> for Request {
    fn from(r: crate::cardrequests::Request<Asked>) -> Self {
        Request {
            seq: r.seq,
            human: r.human,
            asked_by: r.asked_by,
            conv: r.conv,
            turn: r.turn,
            start: r.asked.start,
        }
    }
}

/// A card that went out: message `msg` on `account`, at `version`, for
/// `human`.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub human: HumanId,
    pub account: u32,
    pub msg: u32,
    pub version: String,
}

impl From<Sent<Asked, Version>> for Card {
    fn from(s: Sent<Asked, Version>) -> Self {
        Card {
            human: s.request.human,
            account: s.account,
            msg: s.msg,
            version: s.sent.version,
        }
    }
}

pub struct AgentCards {
    requests: Requests<Asked, Version>,
}

impl AgentCards {
    pub fn open(root: &Path) -> Result<Self> {
        Ok(Self {
            requests: Requests::open(root, "agentcards.jsonl")?,
        })
    }

    /// **Record that `human` asked for the card**, and return the request's
    /// number. Asked again while one is still waiting, the waiting one is
    /// returned and nothing is written: one card per ask, however often.
    pub fn request(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        start: Option<&AgentId>,
    ) -> Result<u64> {
        // One waiting request per person, whatever agent it opens on.
        self.requests.request(
            human,
            asked_by,
            conv,
            turn,
            Asked {
                start: start.cloned(),
            },
            |_, _| true,
        )
    }

    /// Every request not yet answered, oldest first.
    pub fn unsent(&self) -> Result<Vec<Request>> {
        Ok(self
            .requests
            .unsent()?
            .into_iter()
            .map(Request::from)
            .collect())
    }

    pub fn sent(&self, request: u64, account: u32, msg: u32, version: &str) -> Result<()> {
        self.requests.sent(
            request,
            account,
            msg,
            Version {
                version: version.to_string(),
            },
        )
    }

    pub fn refused(&self, request: u64, why: &str) -> Result<()> {
        self.requests.refused(request, why)
    }

    /// Claim `request` before its answer is sent (#878); see
    /// `cardrequests::Requests::claim`.
    pub fn claim(&self, request: u64) -> Result<bool> {
        self.requests.claim(request)
    }

    /// Each Agent Config card request claimed and never answered, for boot to refuse
    /// and say (#878).
    pub fn unfinished(&self) -> Result<Vec<Request>> {
        Ok(self
            .requests
            .unfinished()?
            .into_iter()
            .map(Request::from)
            .collect())
    }

    /// **The card that is message `msg` on `account`**, if the harness sent
    /// one there. `None` for every other message, whatever it calls itself.
    pub fn card(&self, account: u32, msg: u32) -> Result<Option<Card>> {
        Ok(self.requests.card(account, msg)?.map(Card::from))
    }

    /// Every card `human` was sent, oldest first, each once.
    pub fn cards_of(&self, human: &HumanId) -> Result<Vec<Card>> {
        Ok(cards(self.requests.sends()?)
            .into_iter()
            .filter(|c| c.human == *human)
            .collect())
    }

    /// **`human`'s live card**: the last one a request was answered with.
    pub fn live(&self, human: &HumanId) -> Result<Option<Card>> {
        Ok(live_cards(self.requests.sends()?)
            .into_iter()
            .find(|c| c.human == *human))
    }

    /// Every person's live card, from one read of the file.
    pub fn all_live(&self) -> Result<Vec<Card>> {
        Ok(live_cards(self.requests.sends()?))
    }
}

/// The last card each person's requests were answered with.
fn live_cards(sends: Vec<Sent<Asked, Version>>) -> Vec<Card> {
    let mut out: Vec<Card> = Vec::new();
    for s in sends.into_iter().rev() {
        if out.iter().any(|c| c.human == s.request.human) {
            continue;
        }
        out.push(s.into());
    }
    out
}

/// Every card sent, each `(account, msg)` once, in the order first sent.
fn cards(sends: Vec<Sent<Asked, Version>>) -> Vec<Card> {
    let mut out: Vec<Card> = Vec::new();
    for s in sends {
        if out.iter().any(|c| c.account == s.account && c.msg == s.msg) {
            continue;
        }
        out.push(s.into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(tag: &str) -> AgentCards {
        AgentCards::open(&crate::test_support::scratch(&format!(
            "vilago-agentcards-{tag}"
        )))
        .unwrap()
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn ask(s: &AgentCards, human: &HumanId, agent: &str) -> u64 {
        s.request(
            human,
            &AgentId(agent.into()),
            &ConvId("d:x".into()),
            &TurnId::generated("t"),
            None,
        )
        .unwrap()
    }

    #[test]
    fn one_request_waits_per_person() {
        let s = store("one");
        let a = ask(&s, &yuki(), "j1");
        assert_eq!(
            ask(&s, &yuki(), "j2"),
            a,
            "asked again: the waiting one stands"
        );
        let elsewhere = s
            .request(
                &yuki(),
                &AgentId("j1".into()),
                &ConvId("d:x".into()),
                &TurnId::generated("t"),
                Some(&AgentId("j2".into())),
            )
            .unwrap();
        assert_eq!(
            elsewhere, a,
            "asked to open on another agent: the waiting one still stands"
        );
        let sam = ask(&s, &HumanId("sam".into()), "s1");
        assert_ne!(sam, a);
        assert_eq!(s.unsent().unwrap().len(), 2);
        s.sent(a, 1, 10, "0.01").unwrap();
        assert_eq!(s.unsent().unwrap().len(), 1);
        assert_ne!(
            ask(&s, &yuki(), "j1"),
            a,
            "answered, a new ask is a new request"
        );
    }

    #[test]
    fn the_live_card_is_the_last_sent_and_a_card_is_found_only_by_its_message() {
        let s = store("live");
        let first = ask(&s, &yuki(), "j1");
        s.sent(first, 1, 10, "0.01").unwrap();
        let second = ask(&s, &yuki(), "j1");
        s.sent(second, 1, 20, "0.01").unwrap();
        // A third request answered by bringing the first card back.
        let third = ask(&s, &yuki(), "j1");
        s.sent(third, 1, 10, "0.01").unwrap();
        let live = s.live(&yuki()).unwrap().unwrap();
        assert_eq!((live.account, live.msg), (1, 10));
        assert_eq!(s.cards_of(&yuki()).unwrap().len(), 2, "each card once");
        assert_eq!(s.card(1, 20).unwrap().unwrap().human, yuki());
        assert!(s.card(1, 30).unwrap().is_none());
        assert!(
            s.card(2, 10).unwrap().is_none(),
            "another account's message 10"
        );
        assert!(s.live(&HumanId("sam".into())).unwrap().is_none());
        let sams = ask(&s, &HumanId("sam".into()), "s1");
        s.sent(sams, 2, 5, "0.01").unwrap();
        let all: Vec<(String, u32, u32)> = s
            .all_live()
            .unwrap()
            .into_iter()
            .map(|c| (c.human.0, c.account, c.msg))
            .collect();
        assert_eq!(all, [("sam".into(), 2, 5), ("yuki".into(), 1, 10)]);
    }

    #[test]
    fn a_refused_request_is_answered() {
        let s = store("refused");
        let a = ask(&s, &yuki(), "j1");
        s.refused(a, "no such agent").unwrap();
        assert!(s.unsent().unwrap().is_empty());
        assert!(s.live(&yuki()).unwrap().is_none());
    }
}
