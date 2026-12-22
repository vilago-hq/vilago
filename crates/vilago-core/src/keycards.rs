//! **Key cards asked for, and sent** (#340): the record behind `add_provider`.
//!
//! An agent asked to add a provider calls `add_provider(kind)`, which records
//! a request here and returns; it never sees a key. The harness then makes a
//! handoff (#337), sends the key card (#338) into that person's own
//! one-to-one with the agent, and records here which message it sent. That
//! record is how a status update is recognised as a submission: **the harness
//! acts only on updates to the exact message it sent for a handoff**, looked
//! up here by account and message id -- never by the app's name, which any
//! `.xdc` can claim.

use crate::cardrequests::Requests;
use crate::{AgentId, ConvId, HumanId, TurnId};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// **A provider a key card can add.** `kind` is what `add_provider` and the
/// card call it; the rest is what the harness needs to reach it and a person
/// needs to read.
#[derive(Debug)]
pub struct ProviderKind {
    pub kind: &'static str,
    pub display: &'static str,
    pub base_url: &'static str,
    /// The model the key is used with: for a kind agents run on, the one an
    /// agent switched onto it runs until it is asked for another --
    /// `edit_agent` changes it; for a kind that answers calls, the realtime
    /// model.
    pub model: &'static str,
    /// **Whether agents run on it** (#416): offered to `edit_agent` and
    /// `create_agent` as one of the person's providers. A key for calls only
    /// is not.
    pub runs_agents: bool,
    /// **Whether a key of this kind also makes pictures** (#407): an agent of
    /// the person who added it makes images with it, through
    /// `vilago_core::imagegen`, ahead of the install's `[images]` (#837).
    pub makes_images: bool,
    /// **Whether it answers live calls** (#416): a call to an agent of the
    /// person who added it is answered with this key and `model`, ahead of
    /// the install's `[realtime]` (#837).
    pub answers_calls: bool,
    /// How a key of this kind is checked before it is kept.
    pub check: KeyCheck,
    /// What the card asks the person for: a key, or where their own server
    /// is (#437).
    pub takes: Takes,
}

/// **What a card of this kind asks for.**
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    /// A key, sealed on the person's device. `base_url` and `model` are the
    /// kind's own.
    Key,
    /// The address of a server the person runs, and one of its models, and no
    /// key. `base_url` and `model` are empty here: both come from the card.
    Address,
}

/// **How a key is checked before it is kept**: asked of the provider, with
/// the key, so a key that does not work is written nowhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCheck {
    /// One generation with the kind's `model`. OpenRouter's: its `/models`
    /// answers without a key, so listing them proves nothing.
    Generation,
    /// `GET {base_url}/models/{model}` with the key: it costs nothing, and a
    /// 200 shows both that the key is accepted and that its project can use
    /// the model it will be used with. OpenAI's: its realtime model does not
    /// answer a chat request. Listing every model instead showed only the
    /// first (deploy, reviewing #417; #419).
    SeesTheModel,
    /// `GET {address}/api/tags`, with no key, lists the model the person
    /// picked. Ollama's: nothing is generated, because a model on a CPU can
    /// take longer to say "OK" than a card waits -- MEASURED on base,
    /// 2026-09-27, `qwen3:4b` took 11.6 s warm to answer five words with its
    /// thinking off, and gave no answer in 10 minutes with it on.
    Listed,
}

impl ProviderKind {
    /// The name a person's provider of this kind is kept under:
    /// `openrouter-yuki`, not `openrouter`, because an install's config.toml
    /// is likely to have an `openrouter` of its own, and a chat provider of
    /// that name would be shadowed by it and never used (#339).
    pub fn name_for(&self, person: &HumanId) -> String {
        format!("{}-{}", self.kind, person.0)
    }
}

/// The providers a key card can add. The card's own table must list the
/// same kinds; each side refuses one it does not know.
pub const PROVIDER_KINDS: &[ProviderKind] = &[
    ProviderKind {
        kind: "openrouter",
        display: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        // **One default for OpenRouter, here and in `vilago setup`** (#591,
        // Yuki 2026-09-30, decision 2). The model the evals measured most:
        // `answer-work`, `single-turn` and `extraction`, and no worse than
        // `glm-5.3-flash` where both ran (tools 5 of 7 each, reader 94.1%
        // against 93.1%). Setup reads it from this row. A provider already
        // added keeps the model recorded in `providers.jsonl`.
        model: "deepseek/deepseek-v4.1-flash",
        runs_agents: true,
        // OpenRouter serves the image model `imagegen` defaults to, at the
        // same address and with the same key.
        makes_images: true,
        answers_calls: false,
        check: KeyCheck::Generation,
        takes: Takes::Key,
    },
    // **For live calls** (#416, Yuki 2026-09-27: "a card for live calling and
    // an openai key"), **and pictures** (#2219, Yuki 2026-12-19: "pictures
    // should work with an OpenAI key too"), through OpenAI's Images API,
    // which `imagegen` speaks at this address. Not offered to agents to run
    // on. The model is `[realtime]`'s default, which a test in the harness
    // holds equal; pictures use `imagegen`'s own.
    ProviderKind {
        kind: "openai",
        display: "OpenAI",
        base_url: "https://api.openai.com/v1",
        model: "gpt-live-1.2",
        runs_agents: false,
        makes_images: true,
        answers_calls: true,
        check: KeyCheck::SeesTheModel,
        takes: Takes::Key,
    },
    // **Ollama's hosted models** (#432, Yuki 2026-09-27: "does Ollama need an
    // API key? Let's set that up if they need it as well"). An Ollama the
    // person runs needs none and is `ollama`, below; Ollama Cloud takes a bearer key at
    // an OpenAI-compatible /v1 (its docs, not measured with a key). Its
    // model list answers without a key -- MEASURED 2026-09-27 -- so a
    // listing proves nothing, and the key is checked with one generation.
    // `glm-5.3-flash` is in that list.
    ProviderKind {
        kind: "ollama-cloud",
        display: "Ollama Cloud",
        base_url: "https://ollama.com/v1",
        model: "glm-5.3-flash",
        runs_agents: true,
        makes_images: false,
        answers_calls: false,
        check: KeyCheck::Generation,
        takes: Takes::Key,
    },
    // **An Ollama the person runs** (#437, Yuki 2026-09-27: "we should allow
    // BOTH remote keys and local ollama, so we should ask what the customer
    // wants to do"). No key: the card asks where it is, the harness asks that
    // address for its models from the box, and the person picks one.
    ProviderKind {
        kind: "ollama",
        display: "Ollama",
        base_url: "",
        model: "",
        runs_agents: true,
        makes_images: false,
        answers_calls: false,
        check: KeyCheck::Listed,
        takes: Takes::Address,
    },
];

/// **Whose key draws, for a person with more than one that makes pictures**
/// (#2219). Setup's choice comes first when available. This is the default
/// order for everyone else and the fallback when the chosen key is removed.
pub const PICTURES_FROM: &[&str] = &["openrouter", "openai"];

/// The kinds whose keys make pictures, in [`PICTURES_FROM`]'s order.
pub fn picture_kinds() -> impl Iterator<Item = &'static ProviderKind> {
    PICTURES_FROM
        .iter()
        .filter_map(|k| provider_kind(k))
        .filter(|k| k.makes_images)
}

/// **The flow of a Ponto connection's key** (Ponto step 5): one for every
/// connection, since which one it's for is sealed with the key.
pub const PONTO_KEY: &str = "ponto";

/// **What a request to open a drafted connection in Setup starts with**
/// (Ponto step 6b): `ponto-draft:d-0123456789abcdef`. `draft_connection`
/// asks for it, and the harness answers with a line in the agent's
/// one-to-one that opens the draft, as `set_up`'s are answered.
pub const PONTO_DRAFT: &str = "ponto-draft:";

/// **The draft a request opens**, when `kind` is one.
pub fn ponto_draft(kind: &str) -> Option<&str> {
    kind.strip_prefix(PONTO_DRAFT)
        .filter(|id| crate::ponto::draft::is_id(id))
}

pub fn provider_kind(kind: &str) -> Option<&'static ProviderKind> {
    PROVIDER_KINDS.iter().find(|k| k.kind == kind)
}

/// **Something of a person's own that the Setup card sets up, and that is
/// not a provider** (#445): it runs no agents, makes no pictures and answers
/// no calls, so it is not in [`PROVIDER_KINDS`]. What its card collects is
/// kept in the person's capabilities config directory, for the tools that
/// use it.
#[derive(Debug)]
pub struct CapabilityKind {
    pub kind: &'static str,
    pub display: &'static str,
    /// What its Setup line and Connections row call it: "Gmail & Calendar".
    pub line: &'static str,
    /// The kind of secret its Setup flow seals.
    pub secret_type: &'static str,
    /// **Whether agents' `set_up` offers it** (#892): Bluesky is not offered
    /// until its tools are (PR 2), so the tool's schema -- and every
    /// session's digest -- does not move before then.
    pub agents: bool,
}

/// The capabilities a card can set up. The card's own table must list the
/// same kinds; each side refuses one it does not know.
pub const CAPABILITY_KINDS: &[CapabilityKind] = &[
    // **Gmail & Gcal** (#445, the mail and calendar series): the person's
    // Gmail address and one Google app password, which mxr uses for Gmail's
    // IMAP and vdirsyncer for Google's CalDAV. MEASURED 2026-09-27 with
    // Yuki's account: the app password logs in to IMAP and SMTP, and to
    // CalDAV at `www.google.com/calendar/dav/<account>/events` -- not at the
    // documented `apidata.googleusercontent.com/caldav/v2`, which answers 401.
    CapabilityKind {
        kind: "gmail",
        display: "Gmail & Gcal",
        line: "Gmail & Calendar",
        secret_type: "google-app-password",
        agents: true,
    },
    // **iCloud Mail & Calendar** (#1017,
    // docs/designs/2026-10-12-icloud-lld.md): the person's iCloud address and
    // one Apple app-specific password, which the harness checks with Apple
    // and alone keeps, for iCloud's IMAP, SMTP and CalDAV. MEASURED
    // 2026-10-12 with Yuki's account.
    CapabilityKind {
        kind: "icloud",
        display: "iCloud Mail & Calendar",
        line: "iCloud Mail & Calendar",
        secret_type: "icloud-app-password",
        agents: true,
    },
    // **Bluesky** (#892, docs/designs/2026-10-08-bluesky.md): the person's
    // handle and one Bluesky app password, which the harness checks by
    // logging in and alone keeps. Offered to agents since its tools came
    // (PR 2).
    CapabilityKind {
        kind: "bluesky",
        display: "Bluesky",
        line: "Bluesky",
        secret_type: "bluesky-app-password",
        agents: true,
    },
    // **A website login** (#1110, docs/designs/2026-10-19-website-logins-lld.md
    // §4.9): the address of the page the person logs in on, their username
    // there and its password, which the harness checks by logging in once,
    // in a browser no agent reaches, and alone keeps. The kind is `site`, as
    // the sealed `provider` is. Added only in Setup: no agent's `set_up`
    // offers it.
    CapabilityKind {
        kind: "site",
        display: "Website login",
        line: "Website logins",
        secret_type: "site-login",
        agents: false,
    },
];

pub fn capability_kind(kind: &str) -> Option<&'static CapabilityKind> {
    CAPABILITY_KINDS.iter().find(|k| k.kind == kind)
}

/// **A Google app password, as pasted**: 16 letters or digits once spaces
/// are taken out -- Google shows it in four groups of four. `None` for
/// anything else. Not checked with Google: Yuki, 2026-09-27, has run mxr and
/// vdirsyncer on one in nway.
pub fn google_app_password(pasted: &str) -> Option<String> {
    let p: String = pasted.split_whitespace().collect();
    (p.len() == 16 && p.chars().all(|c| c.is_ascii_alphanumeric())).then_some(p)
}

/// **An email address, as typed**: one `@`, something before it, a domain
/// with a dot after it, and no spaces. `None` otherwise. It becomes a file's
/// contents and a login name, never a path.
pub fn email_address(typed: &str) -> Option<String> {
    let t = typed.trim();
    let (local, domain) = t.split_once('@')?;
    let ok = !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains('@')
        && t.len() <= 254
        && !t.chars().any(|c| c.is_whitespace() || c.is_control());
    ok.then(|| t.to_string())
}

/// **The domains an iCloud Mail address is on** (#1017): Apple's own three.
/// A custom domain on iCloud+ is refused for now.
pub const ICLOUD_DOMAINS: [&str; 3] = ["icloud.com", "me.com", "mac.com"];

/// **An iCloud Mail address, as typed** (#1017): [`email_address`] with the
/// domain one of [`ICLOUD_DOMAINS`], in any case, given back lower-cased --
/// the account's id, its folder and the name it logs in with. MEASURED
/// 2026-10-12: Apple's IMAP, SMTP and CalDAV take the full address on any of
/// the three.
pub fn icloud_address(typed: &str) -> Option<String> {
    let a = email_address(typed)?.to_lowercase();
    let (_, domain) = a.rsplit_once('@')?;
    ICLOUD_DOMAINS.contains(&domain).then_some(a)
}

/// **An Apple app-specific password, as pasted** (#1017): 16 ASCII letters
/// once spaces and dashes are out, in any case, given back lower-cased in
/// the form Apple shows it and every login of the probes used,
/// `xxxx-xxxx-xxxx-xxxx`. `None` for anything else.
pub fn apple_app_password(pasted: &str) -> Option<String> {
    let p: String = pasted
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if p.len() != 16 || !p.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let p = p.to_ascii_lowercase();
    Some(format!(
        "{}-{}-{}-{}",
        &p[0..4],
        &p[4..8],
        &p[8..12],
        &p[12..16]
    ))
}

/// **Where a person's own server is**, from what they typed into the card
/// (#437): `http://` put in front when they left the scheme off, and no
/// trailing `/`, `/v1` or `/api`, which a pasted address often carries.
///
/// Refused: a scheme other than `http` or `https`; no machine; a name and
/// password, which would be kept in `providers.jsonl` as written; a query or
/// a fragment. The port is left as typed -- Ollama's is 11434, and an address
/// without one is port 80, which the listing then says it could not reach.
#[cfg(feature = "fetch")]
pub fn server_address(typed: &str) -> Result<String> {
    use anyhow::{bail, Context as _};
    let t = typed.trim();
    if t.is_empty() {
        bail!("no address was given");
    }
    if t.chars().count() > 300 {
        bail!("that address is too long");
    }
    let with_scheme = if t.contains("://") {
        t.to_string()
    } else {
        format!("http://{t}")
    };
    let u =
        reqwest::Url::parse(&with_scheme).with_context(|| format!("{t:?} is not an address"))?;
    if !matches!(u.scheme(), "http" | "https") {
        bail!(
            "an address starts http:// or https://, not {}://",
            u.scheme()
        );
    }
    let Some(host) = u.host_str().filter(|h| !h.is_empty()) else {
        bail!("{t:?} names no machine");
    };
    if !u.username().is_empty() || u.password().is_some() {
        bail!("an address with a name or password in it is not taken: it would be kept as written");
    }
    if u.query().is_some() || u.fragment().is_some() {
        bail!("an address with ? or # in it is not taken");
    }
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    let mut path = u.path().trim_end_matches('/');
    for tail in ["/v1", "/api"] {
        if let Some(p) = path.strip_suffix(tail) {
            path = p.trim_end_matches('/');
            break;
        }
    }
    Ok(format!("{}://{host}{port}{path}", u.scheme()))
}

/// The most model names a listing passes on to the card.
#[cfg(feature = "fetch")]
pub const MAX_MODELS: usize = 200;

/// **The models an Ollama at `address` has**: `GET {address}/api/tags`, with
/// no key, and each entry's `name`, in the server's order. `address` is one
/// [`server_address`] returned. Blocking.
///
/// An answer that is not Ollama's list is an error rather than an empty
/// list: an empty list is an Ollama with nothing pulled, and the card says
/// so differently.
#[cfg(feature = "fetch")]
pub fn models_at(address: &str, timeout: std::time::Duration) -> Result<Vec<String>> {
    use anyhow::Context as _;
    let body = crate::http::get_json_without_key(&format!("{address}/api/tags"), timeout)?;
    let not_a_list = || format!("{address} answered, but not with Ollama's list of models");
    let v: serde_json::Value = serde_json::from_str(&body).with_context(not_a_list)?;
    let list = v
        .get("models")
        .and_then(serde_json::Value::as_array)
        .with_context(not_a_list)?;
    Ok(list
        .iter()
        .filter_map(|m| m.get("name").and_then(serde_json::Value::as_str))
        .filter(|n| !n.is_empty() && n.chars().count() <= 200)
        .take(MAX_MODELS)
        .map(str::to_string)
        .collect())
}

/// What a key card's request is for: the provider or capability `kind`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Asked {
    pub kind: String,
}

/// What a key card's `sent` line adds: the handoff baked into the card.
///
/// **On a seat card** (#805) the Tasks app asks for a handoff when its Setup
/// flow reaches the secret, and the line records it as that card's: `flow`
/// is what it is for, and `row` the task row the flow began from. Such a
/// line answers no request -- its `request` is 0, and the store numbers
/// lines from 1 -- so it is never taken for a key card.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Baked {
    pub handoff: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
}

/// A handoff the Tasks app asked for on a seat card (#805).
#[derive(Clone, Debug, PartialEq)]
pub struct SeatHandoff {
    pub handoff: String,
    pub flow: String,
    pub row: Option<String>,
    pub at: u64,
}

/// One line of `keycards.jsonl`.
pub type Line = crate::cardrequests::Line<Asked, Baked>;

/// A request not yet answered with a card.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub seq: u64,
    pub human: HumanId,
    pub asked_by: AgentId,
    pub conv: ConvId,
    pub turn: TurnId,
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
            kind: r.asked.kind,
        }
    }
}

/// A card that went out, and the request it answered.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub request: Request,
    pub handoff: String,
    pub account: u32,
    pub msg: u32,
}

pub struct KeyCards {
    requests: Requests<Asked, Baked>,
}

impl KeyCards {
    pub fn open(root: &Path) -> Result<Self> {
        Ok(Self {
            requests: Requests::open(root, "keycards.jsonl")?,
        })
    }

    /// **Record that `asked_by` asked for a card to add `kind` for
    /// `human`**, and return the request's number. Asked again while one is
    /// still waiting for its card, the waiting one is returned and nothing is
    /// written: one card per ask, however many times the agent calls.
    pub fn request(
        &self,
        human: &HumanId,
        asked_by: &AgentId,
        conv: &ConvId,
        turn: &TurnId,
        kind: &str,
    ) -> Result<u64> {
        // A provider it adds, or something of the person's own it sets up
        // (#445).
        // Or a draft an agent made, to look at (Ponto step 6b).
        if provider_kind(kind).is_none()
            && capability_kind(kind).is_none()
            && ponto_draft(kind).is_none()
        {
            anyhow::bail!("a Setup card cannot add {kind:?}");
        }
        // One waiting request per person and kind.
        self.requests.request(
            human,
            asked_by,
            conv,
            turn,
            Asked {
                kind: kind.to_string(),
            },
            |waiting, asked| waiting == asked,
        )
    }

    /// Every request with no card sent and none refused, oldest first.
    pub fn unsent(&self) -> Result<Vec<Request>> {
        Ok(self
            .requests
            .unsent()?
            .into_iter()
            .map(Request::from)
            .collect())
    }

    pub fn sent(&self, request: u64, handoff: &str, account: u32, msg: u32) -> Result<()> {
        self.requests.sent(
            request,
            account,
            msg,
            Baked {
                handoff: handoff.to_string(),
                flow: None,
                row: None,
            },
        )
    }

    /// **Record `handoff` as the seat card's** -- message `msg` on
    /// `account` -- for `flow`, begun from `row` if from one (#805).
    pub fn seat_handoff(
        &self,
        account: u32,
        msg: u32,
        flow: &str,
        handoff: &str,
        row: Option<&str>,
    ) -> Result<()> {
        // A provider's key, a connection's password, Claude's sign-in code
        // (#807), or a Ponto connection's key (Ponto step 5). A website's
        // sign-in code is asked in chat now (#1992).
        if provider_kind(flow).is_none()
            && capability_kind(flow).is_none()
            && flow != crate::claudelogins::KIND
            && flow != PONTO_KEY
        {
            anyhow::bail!("the Tasks app cannot add {flow:?}");
        }
        self.requests.sent(
            0,
            account,
            msg,
            Baked {
                handoff: handoff.to_string(),
                flow: Some(flow.to_string()),
                row: row.map(str::to_string),
            },
        )
    }

    /// **The handoffs recorded as the seat card's** -- message `msg` on
    /// `account` -- oldest first (#805).
    pub fn seat_handoffs(&self, account: u32, msg: u32) -> Result<Vec<SeatHandoff>> {
        Ok(self
            .requests
            .unanswered_sends()?
            .into_iter()
            .filter(|s| s.account == account && s.msg == msg)
            .filter_map(|s| {
                Some(SeatHandoff {
                    handoff: s.sent.handoff,
                    flow: s.sent.flow?,
                    row: s.sent.row,
                    at: s.at,
                })
            })
            .collect())
    }

    pub fn refused(&self, request: u64, why: &str) -> Result<()> {
        self.requests.refused(request, why)
    }

    /// Claim `request` before its answer is sent (#878); see
    /// `cardrequests::Requests::claim`.
    pub fn claim(&self, request: u64) -> Result<bool> {
        self.requests.claim(request)
    }

    /// Each key card request claimed and never answered, for boot to refuse
    /// and say (#878).
    pub fn unfinished(&self) -> Result<Vec<Request>> {
        Ok(self
            .requests
            .unfinished()?
            .into_iter()
            .map(Request::from)
            .collect())
    }

    /// **Why request `request` was refused**: its `Refused` line's reason, or
    /// `None` while it waits or once a card was sent for it.
    pub fn refusal(&self, request: u64) -> Result<Option<String>> {
        self.requests.refusal(request)
    }

    /// **The card that is message `msg` on `account`**, if the harness sent
    /// one there. `None` for every other message, whatever it calls itself.
    pub fn card(&self, account: u32, msg: u32) -> Result<Option<Card>> {
        Ok(self.requests.card(account, msg)?.map(|s| Card {
            request: s.request.into(),
            handoff: s.sent.handoff,
            account: s.account,
            msg: s.msg,
        }))
    }
}

#[cfg(test)]
mod tests {
    /// **Website logins are Setup's alone** (#1110 2c): a `site` kind, sealed
    /// as `site-login`, which no agent's `set_up` offers.
    #[test]
    fn website_logins_are_set_up_in_setup_alone() {
        let k = super::capability_kind("site").expect("a site kind");
        assert_eq!(k.secret_type, "site-login");
        assert!(!k.agents);
    }

    /// **Every kind whose key makes pictures is in the order, once, and
    /// OpenRouter's draws first** (#2219): a kind left out would never draw,
    /// and changing the default would affect everyone who hasn't chosen.
    #[test]
    fn every_key_that_makes_pictures_is_ordered_and_openrouter_draws_first() {
        let mut makes: Vec<&str> = PROVIDER_KINDS
            .iter()
            .filter(|k| k.makes_images)
            .map(|k| k.kind)
            .collect();
        let mut ordered: Vec<&str> = picture_kinds().map(|k| k.kind).collect();
        assert_eq!(ordered.first(), Some(&"openrouter"));
        assert_eq!(ordered.len(), PICTURES_FROM.len(), "{PICTURES_FROM:?}");
        makes.sort_unstable();
        ordered.sort_unstable();
        assert_eq!(makes, ordered);
        assert!(provider_kind("openai").unwrap().makes_images);
    }

    use super::*;

    /// **A pasted app password is its 16 letters or digits**, spaces taken
    /// out, and anything else is refused (#445).
    #[test]
    fn an_app_password_is_sixteen_letters_or_digits() {
        assert_eq!(
            google_app_password(" abcd efgh ijkl mnop\n").as_deref(),
            Some("abcdefghijklmnop")
        );
        assert_eq!(
            google_app_password("abcd1234ijkl5678").as_deref(),
            Some("abcd1234ijkl5678")
        );
        for bad in [
            "abcd efgh ijkl",
            "abcd efgh ijkl mno",
            "abcd efgh ijkl mnopq",
            "abcd-efgh-ijkl-mnop",
            "",
        ] {
            assert_eq!(google_app_password(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn an_email_address_is_one_at_and_a_dotted_domain() {
        assert_eq!(
            email_address("  yuki@gmail.com ").as_deref(),
            Some("yuki@gmail.com")
        );
        for bad in [
            "yuki",
            "@gmail.com",
            "yuki@gmail",
            "yuki@.com",
            "yuki@gmail.",
            "yuki@@gmail.com",
            "jo e@gmail.com",
            "yuki@gmail.com\n/../x",
        ] {
            assert_eq!(email_address(bad), None, "{bad:?}");
        }
    }

    /// **What a person types is made an address, or refused with why**
    /// (#437).
    #[cfg(feature = "fetch")]
    #[test]
    fn a_typed_address_is_made_one_address_or_refused() {
        for (typed, want) in [
            ("localhost:11434", "http://localhost:11434"),
            ("  http://localhost:11434/  ", "http://localhost:11434"),
            ("http://192.168.1.20:11434/v1", "http://192.168.1.20:11434"),
            ("http://192.168.1.20:11434/v1/", "http://192.168.1.20:11434"),
            ("http://box.local:11434/api", "http://box.local:11434"),
            (
                "https://ollama.example.org/me/",
                "https://ollama.example.org/me",
            ),
            ("http://[::1]:11434", "http://[::1]:11434"),
        ] {
            assert_eq!(server_address(typed).unwrap(), want, "{typed:?}");
        }
        for (typed, why) in [
            ("", "no address"),
            ("   ", "no address"),
            ("ftp://box:11434", "http:// or https://"),
            ("http://yuki:pw@box:11434", "name or password"),
            ("http://box:11434/?x=1", "? or #"),
            ("http://box:11434/#top", "? or #"),
            ("http://:11434", "not an address"),
        ] {
            let e = format!("{:#}", server_address(typed).unwrap_err());
            assert!(e.contains(why), "{typed:?}: {e}");
        }
    }

    /// **An Ollama's list, asked for with no key**: each model's name, and
    /// an answer that is not the list is an error rather than no models.
    #[cfg(feature = "fetch")]
    #[test]
    fn the_models_are_read_from_ollamas_list() {
        let (base, seen) = crate::http::tests::answer_once(
            "200 OK",
            r#"{"models":[{"name":"qwen3:4b","size":2497293931},{"name":"gemma4:4b"},{"size":1}]}"#,
        );
        let got = models_at(&base, std::time::Duration::from_secs(10)).unwrap();
        assert_eq!(got, ["qwen3:4b", "gemma4:4b"]);
        let req = seen.join().unwrap();
        assert!(req.starts_with("GET /api/tags "), "{req}");
        assert!(!req.to_ascii_lowercase().contains("authorization"), "{req}");

        let (base, _) = crate::http::tests::answer_once("200 OK", r#"{"models":[]}"#);
        assert!(models_at(&base, std::time::Duration::from_secs(10))
            .unwrap()
            .is_empty());
        let (base, _) = crate::http::tests::answer_once("200 OK", r#"{"data":[]}"#);
        let e = format!(
            "{:#}",
            models_at(&base, std::time::Duration::from_secs(10)).unwrap_err()
        );
        assert!(e.contains("not with Ollama's list"), "{e}");
    }

    /// **A redirect from a typed address is not followed** (deploy,
    /// reviewing #439): the server there answers 302 to a second one, and
    /// the second is never asked -- the harness would otherwise request any
    /// address its machine can reach.
    #[cfg(feature = "fetch")]
    #[test]
    fn a_listing_follows_no_redirect() {
        use std::io::{Read as _, Write as _};
        let second = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        second.set_nonblocking(true).unwrap();
        let elsewhere = format!("http://{}/api/tags", second.local_addr().unwrap());
        let first = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", first.local_addr().unwrap());
        let answered = std::thread::spawn(move || {
            let (mut s, _) = first.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            write!(
                s,
                "HTTP/1.1 302 Found\r\nLocation: {elsewhere}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
        });
        let e = format!(
            "{:#}",
            models_at(&address, std::time::Duration::from_secs(3)).unwrap_err()
        );
        answered.join().unwrap();
        assert!(e.contains("302"), "{e}");
        assert!(
            matches!(second.accept(), Err(ref x) if x.kind() == std::io::ErrorKind::WouldBlock),
            "the redirect was followed"
        );
    }

    /// A stand-in that answers 200 and then sends its body a piece every
    /// `every`, for `for_at_most` or until the reader hangs up, then closes.
    /// **It always stops**, so a listing without its limit or its deadline
    /// fails here in a few seconds. MEASURED on base, 2026-09-27: a version
    /// of this test whose stand-in never stopped, run with the size limit
    /// taken out, read for 16 minutes and held 6.5 GB before it was killed.
    #[cfg(feature = "fetch")]
    fn a_body_that_keeps_coming(
        piece: usize,
        every: std::time::Duration,
        for_at_most: std::time::Duration,
    ) -> String {
        use std::io::{Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{{\"models\":[{{\"name\":\""
            );
            let started = std::time::Instant::now();
            let bytes = vec![b'x'; piece];
            while started.elapsed() < for_at_most && s.write_all(&bytes).is_ok() {
                std::thread::sleep(every);
            }
        });
        address
    }

    /// **A listing reads no more than its limit**: an answer that keeps
    /// coming fast is refused as too long as soon as it passes the limit,
    /// and one exactly at the limit is read.
    #[cfg(feature = "fetch")]
    #[test]
    fn a_listing_reads_no_more_than_its_limit() {
        // 8 KiB a millisecond, for at most 1 s: 8 MB, past the limit in
        // about 40 ms.
        let address = a_body_that_keeps_coming(
            8192,
            std::time::Duration::from_millis(1),
            std::time::Duration::from_secs(1),
        );
        let e = format!(
            "{:#}",
            models_at(&address, std::time::Duration::from_secs(10)).unwrap_err()
        );
        assert!(e.contains("longer than 262144 bytes"), "{e}");

        let limit = crate::http::OPEN_GET_LIMIT as usize;
        let pad = limit - r#"{"models":[{"name":"m"}],"pad":""}"#.len();
        let at: &'static str = Box::leak(
            format!(
                "{{\"models\":[{{\"name\":\"m\"}}],\"pad\":\"{}\"}}",
                "x".repeat(pad)
            )
            .into_boxed_str(),
        );
        assert_eq!(at.len(), limit);
        let (base, _) = crate::http::tests::answer_once("200 OK", at);
        assert_eq!(
            models_at(&base, std::time::Duration::from_secs(10)).unwrap(),
            ["m"]
        );
    }

    /// **A listing ends at its deadline** however slowly the answer keeps
    /// coming: a byte every 100 ms never lets one read wait out the timeout,
    /// so only the deadline between reads ends it -- within about twice the
    /// timeout, not when the server stops.
    #[cfg(feature = "fetch")]
    #[test]
    fn a_listing_ends_at_its_deadline() {
        let address = a_body_that_keeps_coming(
            1,
            std::time::Duration::from_millis(100),
            std::time::Duration::from_secs(30),
        );
        let started = std::time::Instant::now();
        let e = format!(
            "{:#}",
            models_at(&address, std::time::Duration::from_secs(1)).unwrap_err()
        );
        assert!(e.contains("took longer than"), "{e}");
        // Unbounded, it reads the 30 s body to its end; the deadline is 1 s
        // (#848: a bound a few seconds under the broken case fails a correct build under load).
        assert!(
            started.elapsed() < std::time::Duration::from_secs(15),
            "{:?}",
            started.elapsed()
        );
    }

    fn store(tag: &str) -> KeyCards {
        KeyCards::open(&crate::test_support::scratch(&format!("keycards-{tag}"))).unwrap()
    }

    fn ask(s: &KeyCards, human: &str, kind: &str) -> Result<u64> {
        s.request(
            &HumanId(human.into()),
            &AgentId("j1".into()),
            &ConvId("d:yuki".into()),
            &TurnId::generated("t"),
            kind,
        )
    }

    /// **A card is asked for a provider or for something of the person's
    /// own it sets up, and for nothing else** (#445).
    #[test]
    fn a_card_is_asked_only_for_a_kind_it_knows() {
        let s = store("kinds");
        assert!(ask(&s, "yuki", "openrouter").is_ok());
        assert!(ask(&s, "sam", "gmail").is_ok());
        let e = format!("{:#}", ask(&s, "ann", "nowhere").unwrap_err());
        assert!(e.contains("cannot add \"nowhere\""), "{e}");
    }

    /// **Or a draft to look at, by its id alone** (Ponto step 6b): one
    /// request per draft, and nothing that only starts like one.
    #[test]
    fn a_line_is_asked_for_a_draft_by_its_id_alone() {
        let s = store("drafts");
        let kind = format!("{PONTO_DRAFT}d-0123456789abcdef");
        assert_eq!(ponto_draft(&kind), Some("d-0123456789abcdef"));
        let first = ask(&s, "yuki", &kind).unwrap();
        assert_eq!(ask(&s, "yuki", &kind).unwrap(), first, "one per draft");
        assert_ne!(
            ask(&s, "yuki", "ponto-draft:d-fedcba9876543210").unwrap(),
            first
        );
        for bad in [
            "ponto-draft:",
            "ponto-draft:d-0123",
            "ponto-draft:../ponto/github",
            "ponto-draft:D-0123456789ABCDEF",
            "ponto-draft:d-0123456789abcdef/x",
            "ponto",
        ] {
            assert_eq!(ponto_draft(bad), None, "{bad}");
            assert!(ask(&s, "yuki", bad).is_err(), "{bad}");
        }
    }

    /// **Asked, sent, and found again by its message** -- and by nothing
    /// else.
    #[test]
    fn a_request_is_answered_by_one_card_found_by_its_message() {
        let s = store("sent");
        let r = ask(&s, "yuki", "openrouter").unwrap();
        assert_eq!(s.unsent().unwrap().len(), 1);
        s.sent(r, "00112233445566778899aabbccddeeff", 3, 41)
            .unwrap();
        assert!(s.unsent().unwrap().is_empty());
        let card = s.card(3, 41).unwrap().expect("the card");
        assert_eq!(card.request.seq, r);
        assert_eq!(card.request.human, HumanId("yuki".into()));
        assert_eq!(card.handoff, "00112233445566778899aabbccddeeff");
        assert!(s.card(3, 42).unwrap().is_none(), "another message");
        assert!(
            s.card(4, 41).unwrap().is_none(),
            "the same number on another account"
        );
    }

    /// **One card per ask**, however many times the agent calls.
    #[test]
    fn asking_again_while_waiting_returns_the_waiting_request() {
        let s = store("again");
        let a = ask(&s, "yuki", "openrouter").unwrap();
        assert_eq!(ask(&s, "yuki", "openrouter").unwrap(), a);
        assert_eq!(s.unsent().unwrap().len(), 1);
        assert_ne!(
            ask(&s, "yuki", "gmail").unwrap(),
            a,
            "the same person asks for another kind"
        );
        let b = ask(&s, "sam", "openrouter").unwrap();
        assert_ne!(a, b, "another person asks for their own");
        s.refused(a, "no one-to-one").unwrap();
        assert_ne!(
            ask(&s, "yuki", "openrouter").unwrap(),
            a,
            "a refused ask can be made again"
        );
    }

    /// **A refusal is read back for its own request only** (#681): not for
    /// one still waiting, nor for one a card was sent for.
    #[test]
    fn a_refusal_is_read_back_for_its_own_request() {
        let s = store("refusal");
        let a = ask(&s, "yuki", "openrouter").unwrap();
        let b = ask(&s, "sam", "openrouter").unwrap();
        s.refused(a, "no one-to-one").unwrap();
        assert_eq!(s.refusal(a).unwrap().as_deref(), Some("no one-to-one"));
        assert_eq!(s.refusal(b).unwrap(), None, "still waiting");
        s.sent(b, "00112233445566778899aabbccddeeff", 3, 41)
            .unwrap();
        assert_eq!(s.refusal(b).unwrap(), None, "sent");
    }

    /// **A card whose request cannot be read is nobody's** (#681): a torn
    /// `requested` line is skipped by `jsonl::read_file`, and the `sent`
    /// line after it must not be joined to another person's request.
    #[test]
    fn a_card_whose_request_cannot_be_read_is_nobodys() {
        let root = crate::test_support::scratch("keycards-torn");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("keycards.jsonl"),
            concat!(
                r#"{"event":"requested","seq":1,"at":1,"human":"sam","asked_by":"s1","conv":"d:sam","turn":"m:a@x","kind":"openrouter"}"#,
                "\n",
                r#"{"event":"requested","seq":2,"at":2,"human":"yuki","asked_by":"j1","conv":"d:yuki","tu"#,
                "\n",
                r#"{"event":"sent","seq":3,"at":3,"request":2,"account":1,"msg":60,"handoff":"h-0002"}"#,
                "\n",
            ),
        )
        .unwrap();
        let s = KeyCards::open(&root).unwrap();
        assert_eq!(s.unsent().unwrap().len(), 1, "sam's request is read");
        assert!(s.card(1, 60).unwrap().is_none());
    }

    #[test]
    fn a_provider_no_card_can_add_is_refused() {
        let s = store("kind");
        assert!(ask(&s, "yuki", "anthropic").is_err());
        assert!(s.unsent().unwrap().is_empty());
    }

    /// **An iCloud address is on one of Apple's three domains** (#1017), in
    /// any case, kept lower case; any other address is refused.
    #[test]
    fn an_icloud_address_is_on_apples_three_domains() {
        for (typed, kept) in [
            (" Yuki@iCloud.com ", "yuki@icloud.com"),
            ("jexample@me.com", "jexample@me.com"),
            ("JExample@MAC.COM", "jexample@mac.com"),
        ] {
            assert_eq!(icloud_address(typed).as_deref(), Some(kept), "{typed:?}");
        }
        for bad in [
            "yuki@gmail.com",
            "yuki@icloud.com.evil.example",
            "yuki@evil-icloud.com",
            "yuki@sub.icloud.com",
            "yuki@icloud",
            "yuki",
            "",
        ] {
            assert_eq!(icloud_address(bad), None, "{bad:?}");
        }
    }

    /// **An app-specific password is 16 letters, kept as Apple shows it**
    /// (#1017): with dashes, spaces or neither, in any case, it is kept as
    /// `xxxx-xxxx-xxxx-xxxx` in lower case; 15 or 17 letters, or a digit, are
    /// refused.
    #[test]
    fn an_app_specific_password_is_sixteen_letters_kept_dashed() {
        for pasted in [
            "abcd-efgh-ijkl-mnop",
            "abcd efgh ijkl mnop",
            "abcdefghijklmnop",
            " ABCD-EFGH-ijkl-mnop\n",
        ] {
            assert_eq!(
                apple_app_password(pasted).as_deref(),
                Some("abcd-efgh-ijkl-mnop"),
                "{pasted:?}"
            );
        }
        for bad in [
            "abcd-efgh-ijkl-mno",
            "abcd-efgh-ijkl-mnopq",
            "abcd-efgh-ijkl-mn0p",
            "abcd_efgh_ijkl_mnop",
            "",
        ] {
            assert_eq!(apple_app_password(bad), None, "{bad:?}");
        }
    }
}
