//! **The Claude logins `add_provider` asked for** (#794): who asked for one,
//! which message carried its link, or why none could be started.
//! `claudelogins.jsonl`, beside `keycards.jsonl`; its lines are
//! `cardrequests::Line`.
//!
//! A Claude provider is not added with a card. The harness runs `claude
//! setup-token`, sends the link it prints into the person's one-to-one, and
//! takes the code they paste back there. This file holds only the requests
//! and what answered them; the login waiting for its code is held in memory
//! by the harness, as a renewal is.

use crate::cardrequests::Requests;
use crate::{AgentId, ConvId, HumanId, TurnId};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// What `add_provider` is given, and the typed ask names: `add provider
/// claude`.
pub const KIND: &str = "claude";

/// **Codex, on the person's own ChatGPT plan** (#986): what `add_provider`
/// is given, and the typed ask names, for it -- `add provider codex`. Asked
/// for in this store as its own kind, and answered with the line that opens
/// Codex in Setup.
pub const CODEX: &str = "codex";

/// **The name `human`'s Codex provider is added as**: `codex-<person>`.
pub fn codex_name_for(human: &HumanId) -> String {
    format!("{CODEX}-{}", human.0)
}

/// The model a Claude provider added from chat runs on, as `vilago setup`'s
/// does (`docs/running-it.md`). Changed per agent on the Agent Config card.
pub const MODEL: &str = "sonnet";

/// **The name `human`'s Claude provider is added as**: `claude-<person>`,
/// shaped as a key card's provider is named (`ProviderKind::name_for`).
pub fn name_for(human: &HumanId) -> String {
    format!("{KIND}-{}", human.0)
}

/// What a login's request asks for: the model the provider is added with.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Asked {
    pub model: String,
    /// **Which provider** (#986): [`KIND`] or [`CODEX`]. Left out of a
    /// Claude line, so every line written before kinds reads, and is
    /// written, as it was. Codex's `model` is empty: it is the account's top
    /// model, picked at sign-in.
    #[serde(default = "claude_kind", skip_serializing_if = "is_claude")]
    pub kind: String,
}

fn claude_kind() -> String {
    KIND.to_string()
}

fn is_claude(k: &str) -> bool {
    k == KIND
}

/// What a login's `sent` line adds: nothing. The message is the link, and
/// the link is not kept.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Linked {}

/// One line of `claudelogins.jsonl`.
pub type Line = crate::cardrequests::Line<Asked, Linked>;

/// A request for a login.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub seq: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub turn: TurnId,
    pub model: String,
    /// [`KIND`] or [`CODEX`] (#986).
    pub kind: String,
}

impl From<crate::cardrequests::Request<Asked>> for Request {
    fn from(r: crate::cardrequests::Request<Asked>) -> Self {
        Request {
            seq: r.seq,
            human: r.human,
            asked_by: r.asked_by,
            conv: r.conv,
            turn: r.turn,
            model: r.asked.model,
            kind: r.asked.kind,
        }
    }
}

pub struct ClaudeLogins {
    requests: Requests<Asked, Linked>,
}

impl ClaudeLogins {
    pub fn open(root: &Path) -> Result<Self> {
        Ok(Self {
            requests: Requests::open(root, "claudelogins.jsonl")?,
        })
    }

    /// **Record that `human` asked for a Claude login**, and return the
    /// request's number. Asked again while one is still waiting for its
    /// link, the waiting one is returned and nothing is written: one login
    /// per person at a time, however often it is asked.
    pub fn request(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
    ) -> Result<u64> {
        self.request_kind(human, asked_by, conv, turn, KIND)
    }

    /// **Record that `human` asked for `kind`'s sign-in** (#986): [`KIND`]
    /// or [`CODEX`]. One waiting per person per kind.
    pub fn request_kind(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        kind: &str,
    ) -> Result<u64> {
        self.requests.request(
            human,
            asked_by,
            conv,
            turn,
            Asked {
                model: if kind == KIND {
                    MODEL.to_string()
                } else {
                    String::new()
                },
                kind: kind.to_string(),
            },
            |a, b| a.kind == b.kind,
        )
    }

    /// Every request with no link sent and none refused, oldest first.
    pub fn unsent(&self) -> Result<Vec<Request>> {
        Ok(self
            .requests
            .unsent()?
            .into_iter()
            .map(Request::from)
            .collect())
    }

    /// Record that message `msg` on `account` carried `request`'s link.
    pub fn sent(&self, request: u64, account: u32, msg: u32) -> Result<()> {
        self.requests.sent(request, account, msg, Linked {})
    }

    /// Record that no login could be started for `request`, and why.
    pub fn refused(&self, request: u64, why: &str) -> Result<()> {
        self.requests.refused(request, why)
    }

    /// Claim `request` before its answer is sent (#878); see
    /// `cardrequests::Requests::claim`.
    pub fn claim(&self, request: u64) -> Result<bool> {
        self.requests.claim(request)
    }

    /// Each Claude login request claimed and never answered, for boot to refuse
    /// and say (#878).
    pub fn unfinished(&self) -> Result<Vec<Request>> {
        Ok(self
            .requests
            .unfinished()?
            .into_iter()
            .map(Request::from)
            .collect())
    }

    /// Why `request` was refused, or `None` while it waits or once its link
    /// was sent.
    pub fn refusal(&self, request: u64) -> Result<Option<String>> {
        self.requests.refusal(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(tag: &str) -> ClaudeLogins {
        ClaudeLogins::open(&crate::test_support::scratch(&format!(
            "vilago-claudelogins-{tag}"
        )))
        .unwrap()
    }

    fn ask(s: &ClaudeLogins, human: &str, agent: &str) -> u64 {
        s.request(
            &HumanId(human.into()),
            &AgentId(agent.into()),
            &ConvId("d:x".into()),
            &TurnId::generated("t"),
        )
        .unwrap()
    }

    /// One waiting per person, whichever of their agents asks; a person's
    /// next ask after one is answered or refused is a new request.
    #[test]
    fn one_login_waits_per_person() {
        let s = store("one");
        let a = ask(&s, "yuki", "j1");
        assert_eq!(ask(&s, "yuki", "j2"), a, "the waiting one stands");
        let sam = ask(&s, "sam", "s1");
        assert_ne!(sam, a);
        let unsent = s.unsent().unwrap();
        assert_eq!(unsent.len(), 2);
        assert_eq!(unsent[0].model, MODEL);
        s.sent(a, 1, 10).unwrap();
        assert_eq!(s.unsent().unwrap().len(), 1);
        assert_eq!(s.refusal(a).unwrap(), None);
        let again = ask(&s, "yuki", "j1");
        assert_ne!(again, a, "answered: a new ask is a new request");
        s.refused(again, "no mise").unwrap();
        assert_eq!(s.refusal(again).unwrap().as_deref(), Some("no mise"));
        assert_eq!(s.unsent().unwrap().len(), 1, "Sam's still waits");
    }

    /// **Codex is asked for in the same store, as its own kind** (#986):
    /// one waiting per person per kind. Claude's lines are written as they
    /// were, with no kind, and a line from before kinds reads as Claude's.
    #[test]
    fn codex_waits_beside_claude_as_its_own_kind() {
        let s = store("codex");
        let claude = ask(&s, "yuki", "j1");
        let codex = |agent: &str| {
            s.request_kind(
                &HumanId("yuki".into()),
                &AgentId(agent.into()),
                &ConvId("d:x".into()),
                &TurnId::generated("t"),
                CODEX,
            )
            .unwrap()
        };
        let first = codex("j1");
        assert_ne!(first, claude, "Codex does not wait behind Claude");
        assert_eq!(codex("j2"), first, "one Codex waits");
        let kinds: Vec<String> = s.unsent().unwrap().into_iter().map(|r| r.kind).collect();
        assert_eq!(kinds, ["claude", "codex"]);
        let claudes = Asked {
            model: MODEL.into(),
            kind: KIND.into(),
        };
        assert_eq!(
            serde_json::to_value(&claudes).unwrap(),
            serde_json::json!({"model": "sonnet"})
        );
        let codexes = Asked {
            model: String::new(),
            kind: CODEX.into(),
        };
        assert_eq!(serde_json::to_value(&codexes).unwrap()["kind"], "codex");
        let old: Asked = serde_json::from_str(r#"{"model":"sonnet"}"#).unwrap();
        assert_eq!(old.kind, KIND);
    }

    #[test]
    fn the_name_is_the_kind_and_the_person() {
        assert_eq!(name_for(&HumanId("yuki".into())), "claude-yuki");
    }
}

/// **A request is claimed before its answer is sent, and once** (#878), for
/// every store built on `cardrequests`.
#[cfg(test)]
mod claimed_before_sending {
    use super::*;

    #[test]
    fn a_claimed_request_is_answered_once_or_found_unfinished() {
        let d = crate::test_support::scratch("claude-logins-claimed");
        let s = ClaudeLogins::open(&d).unwrap();
        // One request per person: a second ask by the same person is the
        // same request, so the two here are two people's.
        let ask = |person: &str| {
            s.request(
                &HumanId(person.into()),
                &AgentId("j1".into()),
                &ConvId("c".into()),
                &TurnId::message(&format!("{person}@x")),
            )
            .unwrap()
        };
        let (a, b) = (ask("yuki"), ask("mia"));
        assert!(s.claim(a).unwrap(), "the first claim wins");
        assert!(!s.claim(a).unwrap(), "a second run loses");
        let unsent: Vec<u64> = s.unsent().unwrap().iter().map(|r| r.seq).collect();
        assert_eq!(unsent, [b], "a claimed request is not unsent");
        let unfinished: Vec<u64> = s.unfinished().unwrap().iter().map(|r| r.seq).collect();
        assert_eq!(unfinished, [a]);
        assert_eq!(ask("yuki"), a, "asked again while claimed, it stands");
        s.refused(a, "answered").unwrap();
        assert!(s.unfinished().unwrap().is_empty());
        assert!(
            !s.claim(a).unwrap(),
            "an answered request cannot be claimed"
        );
    }
}
