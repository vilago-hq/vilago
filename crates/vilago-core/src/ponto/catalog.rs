//! **The catalog** (the design's "Where a description comes from", 1): the
//! services vilago ships a description for. Each entry's terms were checked
//! before it was offered, on the day its [`Terms::Checked`] line says.
//!
//! **Setup links a catalog entry by its id and the person's [`Choices`],
//! never by a description the device sends** (j2's N1 on #1358).
//! [`Entry::describe`] is the only way Setup makes `origin: catalog`, and
//! with it [`Terms::Checked`] and [`Rule::ReadAndChange`], so those come from
//! this build and not from a description's word.
//!
//! **GitLab is in since 2026-11-01** (Yuki's answer on its
//! terms, `docs/gitlab-terms-oauth.md`): signed in to through vilago's own
//! app, or a pasted token, and never handed to an agent ([`Entry::hand_in`]).
//! **The core list's code hosts and hosting are in since 2026-11-03**
//! (`docs/ponto-catalog-list.md`): Bitbucket, never handed in either, under
//! Atlassian's Developer Terms; Cloudflare, Vercel, Fly.io and DigitalOcean.
//! Vercel is offered by Yuki's call on its API Terms (2026-11-03), only on an
//! install that serves one person (t4188), and never handed in: they make
//! tokens non-transferable (§4.1). **Then Hetzner
//! Cloud and Supabase** (batch 2); Supabase's never handed in either, its
//! access being non-transferable. HCP Terraform and Stripe wait on Yuki's
//! call on their terms for an install serving several people. Atlassian's
//! Jira and Confluence are in too (#1447), with the person's own email and
//! site beside the key.
//! **Airtable and Asana are in since 2026-11-03** (Yuki's answer on an
//! install that serves several people): their terms keep several people's
//! personal tokens for apps that sign in by OAuth, so each is offered only
//! on an install that serves one person ([`Entry::personal_only`]), and
//! never handed in.
//! **HCP Terraform and Stripe are in since 2026-11-03** (Yuki's answer on
//! them): neither handed in; Stripe's restricted keys only. HCP Terraform
//! only on an install that serves one person. **Stripe on any install since
//! 16 Nov** (Yuki, #1708): each person connects their own key, and only their
//! own agents use it.
//! **Nextcloud and Mastodon are in since 2026-11-04** (j2's terms on
//! t4204): each on a host its person names ([`super::Asks::host`]), one
//! public name that no other entry or connection names. Mastodon's token is
//! never handed in, its servers' rules varying.
//! **Notion's and Sentry's MCP servers are in since 2026-11-03** (step
//! 11b): signed in to through the browser, never pasted, their tools listed
//! and pinned as any MCP server's are, and never handed in. Notion's is
//! offered by Yuki's call on its Developer Terms
//! (`docs/2026-11-03-notion-developer-terms.md`).
//!
//! **What always asks** (step 4, D4): each entry marks the routes that hand
//! the account to someone else or outlive the turn -- keys and tokens,
//! webhooks, collaborators and members, sharing, what can't be taken back --
//! in the way out's grammar, GitHub's mutation fields as `GRAPHQL <field>`
//! (G1 on #1364). **"Read and change freely" is offered** for GitHub,
//! Todoist and Home Assistant ([`Entry::changes_freely`]; Yuki, 2026-10-31:
//! asking before every write is unusable). Not for Linear, which changes
//! only through GraphQL and has no mutation field marked yet.
//!
//! **Signing in instead of pasting a key** (step 13b): an entry with a
//! [`DeviceSignIn`] can be connected with RFC 8628's device grant, on the
//! project's public client id shipped here (question 6). One whose client id
//! isn't registered yet isn't offered it.
//!
//! **Microsoft is signed in to, never pasted** (step 13b3): Graph has no key
//! a person makes, so its entry doesn't [`Entry::pastes`]. Its app is the
//! install operator's until the project's is verified (question 6), and its
//! [`Register`] checklist says how to make one.
//!
//! **Who a service may be for** (#1830; Yuki, 19 Nov): a person's own, as
//! every connection is, unless its entry is [`Entry::shareable`] or
//! [`Local::shareable`]. Then the install's operator may connect it for
//! everyone on the vilago. Only a service whose key is a plan or a quota,
//! and whose answers are nobody's own data, is: Brave Search. Never mail or
//! a calendar, a website login, money, a code host, a cloud, SSH, anything
//! signed in to as a person, or a draft, whose safety fields come only from
//! here (#1808's design rule). [`shareable`] says it of a description.
//!
//! **Setup lists the everyday services first** (Yuki, 2026-11-04, option 1
//! on t4389's card), and the developer tools ([`Entry::developer`]) folded
//! below them. **A service with several ways in is one row**
//! ([`Entry::row_of`]): Airtable's API and its MCP server, Cloudflare's API
//! and R2.

use super::{
    Ask, Asks, Description, Engine, Host, Id, Kind, Origin, Placeholder, Placement, PrivateHost,
    Revoke, Rule, Shape, Terms, TestRequest,
};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

/// **Where Setup's Browse & search lists a service** (#1829; Yuki, 19 Nov,
/// mockup v2): one of these, for each entry and listed server. Catalog
/// data, not a safety field, so a list can move one ([`super::published`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    WorkDocs,
    Developer,
    Money,
    MeetingsNotes,
    SocialMessages,
    HomeDevices,
    FilesData,
    AiServices,
}

/// **Payment and banking services the catalog has no entry for yet**, by
/// their API's domains (#2039, D8): a connection made by hand on one of
/// them, or under it, is a money service, every change asking, as one on
/// Stripe's hosts is. PayPal, Wise (TransferWise), Square and Plaid, and
/// Stripe's own domain for any host of it no entry names. **And** (j2's 5
/// on #2054) Braintree, its REST and GraphQL APIs; Adyen, its test and
/// live hosts; Mollie; GoCardless; Coinbase, its exchange and commerce
/// APIs; and Checkout.com.
pub const MONEY_DOMAINS: &[&str] = &[
    "paypal.com",
    "wise.com",
    "transferwise.com",
    "transferwise.tech",
    "squareup.com",
    "squareupsandbox.com",
    "plaid.com",
    "stripe.com",
    "braintreegateway.com",
    "braintree-api.com",
    "adyen.com",
    "adyenpayments.com",
    "mollie.com",
    "gocardless.com",
    "coinbase.com",
    "checkout.com",
];

/// **A host's site**: its last two labels, or three under a two-letter
/// country code's second level (`co.uk`, `com.au`). What says an MCP
/// server is its service's: `mcp.supabase.com` is `supabase.com`'s.
pub fn site_of(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    let keep = if n >= 3 && labels[n - 1].len() == 2 && labels[n - 2].len() <= 3 {
        3
    } else {
        2
    };
    labels[n.saturating_sub(keep)..].join(".")
}

/// **Whether `host` is one of [`MONEY_DOMAINS`], or under one**:
/// `api-m.paypal.com`, `production.plaid.com`.
pub fn on_a_money_domain(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    MONEY_DOMAINS
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// **The categories in Setup's order**, each with its name as the page
/// shows it.
pub const CATEGORIES: &[(Category, &str)] = &[
    (Category::WorkDocs, "Work & docs"),
    (Category::Developer, "Developer"),
    (Category::Money, "Money"),
    (Category::MeetingsNotes, "Meetings & notes"),
    (Category::SocialMessages, "Social & messages"),
    (Category::HomeDevices, "Home & devices"),
    (Category::FilesData, "Files & data"),
    (Category::AiServices, "AI services"),
];

impl Category {
    /// Its id in the facts, as serde writes it: `work_docs`.
    pub fn id(self) -> &'static str {
        match self {
            Category::WorkDocs => "work_docs",
            Category::Developer => "developer",
            Category::Money => "money",
            Category::MeetingsNotes => "meetings_notes",
            Category::SocialMessages => "social_messages",
            Category::HomeDevices => "home_devices",
            Category::FilesData => "files_data",
            Category::AiServices => "ai_services",
        }
    }
}

/// **A call that stores a secret in a service** (#1947 PR 2): `route` as the
/// entry's `always_ask` writes one, and where in its JSON body the secret's
/// value goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretStore {
    pub route: String,
    pub paths: Vec<SecretPath>,
}

/// **Where a stored secret's value is in a store call's body**: its keys from
/// the top, `.` between, `*` for any one key or array index; only where a
/// sibling says it is a secret (`when`, a key and what it is); and what names
/// it (`name`: a sibling key, `^` for the key its object is under, or `{x}`
/// for a segment of the route's path).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretPath {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A store path in the catalog's own words: `(path, when, name)`.
type PathSpec<'a> = (&'a str, Option<(&'a str, &'a str)>, Option<&'a str>);

/// A store in the catalog's own words: `route`, then its paths.
fn store(route: &str, paths: &[PathSpec<'_>]) -> SecretStore {
    SecretStore {
        route: route.into(),
        paths: paths
            .iter()
            .map(|(p, w, n)| SecretPath {
                path: (*p).into(),
                when: w.map(|(k, v)| (k.into(), v.into())),
                name: n.map(Into::into),
            })
            .collect(),
    }
}

/// **One service the catalog offers**: its description, and what Setup
/// tells the person to get a key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// With the person's choices at their defaults.
    pub description: Description,
    /// **Where the person makes a key**, on the provider's own site.
    pub key_page: String,
    /// What to pick there, in plain words.
    pub key_how: String,
    /// **Whether the person names the host**: Home Assistant runs on their
    /// own network, so its entry has no host of its own. **One that asks a
    /// server of theirs** ([`super::Asks::host`]) takes either: Nextcloud,
    /// at a public name or only on their own network (Yuki's call on t4407,
    /// N1 on #1462).
    pub asks_private_host: bool,
    /// **The routes a person could always allow** on a held request's card
    /// (part C; Yuki, 2026-10-31). **Not read since #2039**, which took every
    /// yes but a yes once away: kept as the signed list's entries have it.
    pub always: Vec<String>,
    /// **Whether "read and change freely" was offered.** **Not read since
    /// #2039**: every connection may change freely. Kept as the signed
    /// list's entries have it.
    pub changes_freely: bool,
    /// **Its device sign-in** (step 13b), where it has one.
    pub device: Option<DeviceSignIn>,
    /// **Its sign-in through the browser** (step 14), where it has one.
    pub code: Option<CodeSignIn>,
    /// **Whether a person pastes a key for it.** Not Microsoft's: Graph has
    /// no key a person makes, so it's signed in to or not at all (step 13b3).
    pub pastes: bool,
    /// **The reads that answer with what other people wrote** (Yuki,
    /// 2026-11-01: "count listed reads of others' writing"): issues, pull
    /// requests, comments, mail, invitations -- routes in the way out's
    /// grammar, and `GRAPHQL <field>`s a query names anywhere. A turn that
    /// reads one loses its yeses for more than once, as reading mail does
    /// (part C). The way out marks it, whether a CLI or `call_api` sent it.
    pub others_writing: Vec<String>,
    /// **Whether its key may be handed in to an agent** (step 8d). Not
    /// GitLab's: its API Terms (1.3.2) forbid sharing a token with a third
    /// party, which a model's provider would be once an agent holds it
    /// (Yuki, 2026-11-01).
    ///
    /// **Nothing is handed in since #1947** (Yuki, 2026-11-23: agents never
    /// hold a key); this is the data's name for **"its key may be stored in
    /// another service"** (#1947 PR 2): not Stripe's, nor GitLab's.
    pub hand_in: bool,
    /// **The calls that move money** (#1950; Yuki, 23-24 Nov), apart from
    /// [`always_ask`](Description::always_ask): buying, registering or
    /// transferring in a domain, a plan or subscription, a reservation, a
    /// sponsorship. **No "Always allow" covers one**, though it covers every
    /// other call of the service, what always asks included. A call may be on
    /// both lists, and then it asks. Routes as `always_ask` writes them, and
    /// `OP service:Name` and `GRAPHQL field` too. A connection that is money
    /// whole (Stripe's) needs none: it has no "Always allow" at all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub money: Vec<String>,
    /// **The calls that store a secret in this service** (#1947 PR 2): where
    /// another connection's key can be put without any agent holding it. A
    /// store call carrying that connection's placeholder where the service
    /// keeps a secret is asked about, store by store, and then goes out
    /// carrying the real key in that one field. Empty for a service with no
    /// secret store of its own: Hetzner Cloud's API has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stores: Vec<SecretStore>,
    /// **Offered only on an install that serves one person** (Yuki,
    /// 2026-11-03): an entry whose terms keep several people's personal keys
    /// for apps that sign in by OAuth. An install that serves several people
    /// would be receiving each person's key, so Setup there refuses its
    /// paste, and a key by hand or drafted for its hosts. Signing in, where
    /// an entry has a sign-in, is offered everywhere.
    pub personal_only: bool,
    /// **Whether the operator may connect it for everyone on the vilago**
    /// (#1830): only for a key that is a plan or a quota, whose answers are
    /// nobody's own. False for every entry today; [`shareable`] reads it.
    pub shareable: bool,
    /// **Where Setup's Browse & search lists it** (#1829): one of
    /// [`CATEGORIES`]. Data, not a safety field.
    pub category: Category,
    /// **What a pasted key must start with**, where an entry takes only one
    /// kind of the service's keys: Stripe's restricted keys, `rk_`, never its
    /// secret keys. Empty takes any. Setup refuses another.
    pub key_starts: Vec<String>,
    /// **Listed with the developer tools** (Yuki, 2026-11-04, option 1 on
    /// t4389's card): code hosts, hosting and clouds, error tracking and
    /// payments. Setup's Connect list shows the everyday services first, and
    /// these folded below them, with an MCP server and Another service.
    pub developer: bool,
    /// **The entry whose row it shares** (Yuki, 2026-11-04): another way into
    /// the same service, such as Airtable's MCP server beside its API. Setup
    /// lists it on that entry's row, which opens to both; `None` for a row
    /// of its own. It names an entry with a row of its own, in the same part
    /// of the list.
    pub row_of: Option<Id>,
}

/// **How a person signs in to an entry on another device** (RFC 8628, step
/// 13b): where the harness asks for the codes, where it spends the device
/// code and later the refresh token, on whose client id, for what. Every
/// endpoint is `https://` on one of the entry's hosts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSignIn {
    /// RFC 8628 §3.1's device authorization endpoint.
    pub device_endpoint: String,
    /// The token endpoint: the device code, then the refresh token, go here.
    pub token_endpoint: String,
    /// **The project's public client id** (question 6), with no secret;
    /// `None` until it's registered, and then the sign-in isn't offered.
    pub client_id: Option<String>,
    pub scopes: Vec<String>,
    /// **Where the person may be sent to type the code**: the hosts its
    /// verification address may be on.
    pub verify_hosts: Vec<Host>,
    /// Where a connection signed in this way is revoked: its authorized apps.
    pub revoke: Revoke,
    /// **How the install's operator registers the app**, where it's theirs
    /// to register (Microsoft's, step 13b3): Setup shows it to them while no
    /// client id is set.
    pub register: Option<Register>,
}

/// **The checklist for registering a sign-in's app** (step 13b3): the
/// console's page, and each step in plain words. The operator does it; an
/// agent can explain it, but doesn't click through a console (the design's
/// "Who registers the app", 3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Register {
    pub page: String,
    pub steps: Vec<String>,
}

impl DeviceSignIn {
    /// **Whether this sign-in fits `d`**: its endpoints `https://` on `d`'s
    /// hosts, and a client id and scopes the grant can keep.
    pub fn check(&self, d: &Description) -> Result<()> {
        for (what, url) in [
            ("its device endpoint", &self.device_endpoint),
            ("its token endpoint", &self.token_endpoint),
        ] {
            let h = super::https_host(url).map_err(|e| e.context(what))?;
            if !d.hosts.contains(&h) || url.contains(['#', '?']) {
                bail!("{what} isn't a plain address on one of {}'s hosts", d.name);
            }
        }
        if self.verify_hosts.is_empty() {
            bail!("{}'s sign-in names nowhere to type its code", d.name);
        }
        if let Some(r) = &self.register {
            if !r.page.starts_with("https://") || r.steps.is_empty() {
                bail!("{}'s checklist names no page or no steps", d.name);
            }
        }
        if let Some(c) = &self.client_id {
            if c.is_empty()
                || c.len() > 256
                || !c
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            {
                bail!("{}'s client id isn't one", d.name);
            }
        }
        if self.scopes.iter().any(|s| {
            s.is_empty()
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
        }) {
            bail!("{}'s sign-in names a scope that isn't one", d.name);
        }
        Ok(())
    }
}

/// **How a person signs in to an entry through their browser** (step 14,
/// the design's "OAuth without a callback", 3): an authorization code with
/// PKCE, on vilago's own client id -- its client document at
/// `auth.vilago.dev` -- with the code pasted back from the relay page. Its
/// endpoints are found where [`Discovery`] says, never written here, and
/// must be on the entry's hosts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeSignIn {
    pub found_at: Discovery,
    pub scopes: Vec<String>,
    /// Where a connection signed in this way is revoked when its server
    /// names no revocation endpoint: its authorized apps.
    pub revoke: Revoke,
    /// **Signed in on the install's operator's app** (#1503), where the
    /// service takes nothing else; `None` on vilago's client document, or a
    /// registration (step 11).
    pub operators_app: Option<OperatorsApp>,
}

/// **The install's operator's own app, for a sign-in through the browser**
/// (#1503; the design's "Who registers the app", 3; step 15): for a service
/// that takes neither vilago's client document nor a registration, and only
/// clients with a secret -- Google's. The operator registers it once for the
/// install from [`OperatorsApp::register`]'s checklist. Its client id goes
/// in `config.toml` under `[ponto.client_ids]` by [`OperatorsApp::name`], and
/// its secret in the install's own `secrets/ponto-<name>`, out of every
/// agent's reach. The secret is sent with the code's exchange and each
/// refresh, and nowhere else. Until both are there, the entry isn't signed
/// in to, and Setup shows the operator the checklist.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorsApp {
    /// **Its key in `[ponto.client_ids]`**, and its secret's file's: one app
    /// may serve several entries, as Google's serves Gmail, Drive and
    /// Calendar.
    pub name: String,
    pub register: Register,
    /// **What its sign-in page is also asked for**, beside OAuth's own:
    /// Google's `access_type=offline`, without which it gives no refresh
    /// token, and `prompt=consent`, without which signing in again gives
    /// none either.
    pub authorize_with: Vec<(String, String)>,
}

/// **What a sign-in page is asked for by OAuth itself**, which an
/// [`OperatorsApp`] doesn't ask again.
const OAUTHS_OWN: &[&str] = &[
    "response_type",
    "client_id",
    "redirect_uri",
    "state",
    "code_challenge",
    "code_challenge_method",
    "scope",
    "resource",
];

impl OperatorsApp {
    /// **Whether this app can be kept and asked for**, for `d`: a plain
    /// name, a checklist on an `https://` page, and only asks OAuth itself
    /// doesn't make.
    pub fn check(&self, d: &Description) -> Result<()> {
        if self.name.is_empty()
            || self.name.len() > 64
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            bail!("{}'s app has no name it can be kept by", d.name);
        }
        if !self.register.page.starts_with("https://") || self.register.steps.is_empty() {
            bail!("{}'s checklist names no page or no steps", d.name);
        }
        let plain = |s: &str, extra: &[u8]| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || extra.contains(&b))
        };
        if self
            .authorize_with
            .iter()
            .any(|(k, v)| OAUTHS_OWN.contains(&k.as_str()) || !plain(k, b"_") || !plain(v, b"_-."))
        {
            bail!("{}'s sign-in asks its page for something it can't", d.name);
        }
        Ok(())
    }
}

/// **Where a sign-in's endpoints are found.**
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Discovery {
    /// An authorization server's metadata (RFC 8414), by its issuer.
    Issuer(String),
    /// An MCP server's protected resource metadata (RFC 9728), which names
    /// its authorization server; the resource is sent with the sign-in
    /// (RFC 8707).
    Resource(String),
}

impl Discovery {
    pub fn url(&self) -> &str {
        match self {
            Discovery::Issuer(u) | Discovery::Resource(u) => u,
        }
    }
}

impl CodeSignIn {
    /// **Whether this sign-in fits `d`**: where it's found is a plain
    /// `https://` address on one of `d`'s hosts, and its scopes can be kept.
    pub fn check(&self, d: &Description) -> Result<()> {
        let url = self.found_at.url();
        let h = super::https_host(url).map_err(|e| e.context("where its sign-in is found"))?;
        if !d.hosts.contains(&h) || url.contains(['#', '?']) {
            bail!(
                "where its sign-in is found isn't a plain address on one of {}'s hosts",
                d.name
            );
        }
        if self.scopes.iter().any(|s| {
            s.is_empty()
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
        }) {
            bail!("{}'s sign-in names a scope that isn't one", d.name);
        }
        if let Some(a) = &self.operators_app {
            a.check(d)?;
        }
        Ok(())
    }
}

/// **What the person chooses in Setup.** Everything else is the entry's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    pub rule: Rule,
    pub groups: bool,
    /// For an entry that asks for one, and only then.
    pub private_host: Option<PrivateHost>,
    /// What they fill in, for an entry that asks ([`super::Asks`]).
    pub filled: Filled,
}

/// **What a person filled in** for an entry that asks: Atlassian's email
/// and site.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filled {
    pub username: Option<String>,
    pub site: Option<String>,
    /// Trello's API key ([`super::Asks::value`]).
    pub value: Option<String>,
    /// Their own server's host ([`super::Asks::host`]).
    pub host: Option<String>,
    /// **Their default region** ([`super::Asks::region`]), where it's
    /// asked: AWS's.
    pub region: Option<String>,
}

impl Entry {
    pub fn id(&self) -> &Id {
        &self.description.id
    }

    /// **The description Setup links** for this entry's pasted key, with the
    /// person's choices on it, or why those choices don't fit it. One that
    /// isn't pasted is refused: it's signed in to (step 13b3).
    pub fn describe(&self, c: &Choices) -> Result<Description> {
        if !self.pastes {
            bail!(
                "{} is signed in to, not given a key: sign in instead",
                self.description.name
            );
        }
        self.with_choices(c)
    }

    /// The description with the person's choices on it, however it's linked.
    fn with_choices(&self, c: &Choices) -> Result<Description> {
        let mut d = self.description.clone();
        // **A server of theirs, or its address on their network instead**
        // (N1 on #1462); `Description::check` refuses both.
        let or_server = d.asks.host.is_some();
        match (&c.private_host, self.asks_private_host) {
            (Some(h), true) => d.private_host = Some(h.clone()),
            (None, true) if or_server => {}
            (None, true) => bail!(
                "{} needs its address on your network, such as http://homeassistant.local:8123",
                d.name
            ),
            (Some(_), false) => bail!("{} isn't on your own network: it takes no address", d.name),
            (None, false) => {}
        }
        d.rule = c.rule;
        d.groups = c.groups;
        d.asks = d.asks.filled(
            &d.name,
            c.filled.username.as_deref(),
            c.filled.site.as_deref(),
        )?;
        // **Only a site its service runs, where there are few** (j2 on
        // #2144): Wrike's four data centers, so a mistyped label that someone
        // else serves under wrike.com never gets the key, on Setup's check or
        // after.
        if let Some(allowed) = site_choices(d.id.as_str()) {
            let site = d.asks.site.as_ref().and_then(|a| a.value.as_deref());
            if let Some(s) = site.filter(|s| !allowed.contains(s)) {
                bail!(
                    "{s} isn't one of {}'s addresses: it's {}",
                    d.name,
                    or_list(allowed)
                );
            }
        }
        d.asks = d.asks.valued(&d.name, c.filled.value.as_deref())?;
        d.asks = d.asks.hosted(&d.name, c.filled.host.as_deref())?;
        d.asks = d.asks.regioned(&d.name, c.filled.region.as_deref())?;
        d.check()?;
        Ok(d)
    }

    /// **The description a device sign-in links** (step 13b): [`describe`]'s,
    /// signed in with [`Engine::DeviceGrant`], revoked where its authorized
    /// apps are. `None` for an entry with no sign-in offered: none, or no
    /// client id registered yet.
    ///
    /// [`describe`]: Entry::describe
    pub fn describe_signed_in(&self, c: &Choices) -> Result<Option<(Description, DeviceSignIn)>> {
        let Some(s) = self.device.clone().filter(|s| s.client_id.is_some()) else {
            return Ok(None);
        };
        let mut d = self.with_choices(c)?;
        d.engine = Engine::DeviceGrant;
        d.revoke = Some(s.revoke.clone());
        s.check(&d)?;
        d.check()?;
        Ok(Some((d, s)))
    }

    /// **The description a sign-in through the browser links** (step 14):
    /// [`describe`]'s, signed in with [`Engine::CodeWithPkce`], revoked where
    /// its authorized apps are until its server names an endpoint. `None`
    /// for an entry without one.
    ///
    /// [`describe`]: Entry::describe
    pub fn describe_code_signed_in(
        &self,
        c: &Choices,
    ) -> Result<Option<(Description, CodeSignIn)>> {
        let Some(s) = self.code.clone() else {
            return Ok(None);
        };
        let mut d = self.with_choices(c)?;
        d.engine = Engine::CodeWithPkce;
        d.revoke = Some(s.revoke.clone());
        s.check(&d)?;
        d.check()?;
        Ok(Some((d, s)))
    }
}

/// **Every entry**, in the order Setup lists them within each part of its
/// list: the everyday services, then the developer tools
/// ([`Entry::developer`]). One that shares another's row
/// ([`Entry::row_of`]) is listed on it.
///
/// **The signed list's, where the harness took one** (#1831,
/// [`super::published`]): a newer list from vilago.dev than this build's.
/// Else [`built_in`].
pub fn entries() -> Vec<Entry> {
    super::published::active_entries().unwrap_or_else(built_in)
}

/// **The local servers Setup lists**: the signed list's, where the harness
/// took one (#1831), else [`LOCAL`].
pub fn local() -> &'static [Local] {
    super::published::active_local().unwrap_or(LOCAL)
}

/// **This build's own entries** (#1831): what `vilago catalog export`
/// writes, and what [`entries`] gives while no newer signed list is taken.
pub fn built_in() -> Vec<Entry> {
    vec![
        github(),
        gitlab(),
        linear(),
        todoist(),
        home_assistant(),
        microsoft(),
        // **Its person fills in their email and site** (#1443).
        atlassian(),
        // **The core list's code hosts and hosting** (2026-11-03), in its
        // order.
        bitbucket(),
        cloudflare(),
        vercel(),
        fly(),
        digitalocean(),
        hetzner(),
        supabase(),
        // **The core list's work tools** (2026-11-03), each offered only on
        // an install that serves one person.
        airtable(),
        asana(),
        // **HCP Terraform and Stripe** (2026-11-03): HCP Terraform offered
        // only on an install that serves one person, and Stripe on any since
        // 16 Nov (#1708), as Yuki chose for them.
        hcp_terraform(),
        stripe(),
        // **Trello** (2026-11-03): its API key beside its token.
        trello(),
        // **Cloudflare R2** (step 18c): S3-compatible storage, signed with
        // SigV4 and signed again by the way out.
        cloudflare_r2(),
        // **AWS itself** (step 18c, part 2): S3 and the APIs that name
        // their operations, one key at a time beside R2's.
        aws(),
        // **Nextcloud and Mastodon** (2026-11-03): on the person's own
        // server, at a host they name.
        nextcloud(),
        mastodon(),
        // **Named by OpenAI's Dots, Claude Duet and xAI's Grok Bot**
        // (t12761), each by a key its person makes.
        figma(),
        monday(),
        hubspot(),
        // **Batch 2** (t12761): each by a key its person makes.
        slack(),
        calendly(),
        clickup(),
        smartsheet(),
        coda(),
        pagerduty(),
        tailscale(),
        // **Batch 3** (t12761): Wrike and ElevenLabs, whose reads that
        // spend aren't held yet (#2142).
        wrike(),
        elevenlabs(),
        // **MCP servers, signed in to through the browser** (step 11b).
        notion(),
        sentry(),
        // **Fastmail's and Airtable's MCP servers** (2026-11-03), each on
        // vilago's client document, on every install.
        fastmail(),
        airtable_mcp(),
        // **Google's own Gmail, Drive and Calendar MCP servers** (#1503; Yuki,
        // 2026-11-09), for Google Workspace accounts, on the install's
        // operator's app.
        gmail(),
        google_drive(),
        google_calendar(),
    ]
}

/// **What Figma reads that's others' writing** (t12761): a file's layers,
/// comments and their reactions, version notes and dev resources, which
/// collaborators wrote, and the events its webhooks delivered.
const FIGMA_OTHERS_WRITING: &[&str] = &[
    "GET /v1/files/{key}",
    "GET /v1/files/{key}/nodes",
    "GET /v1/files/{key}/comments",
    "GET /v1/files/{key}/comments/{id}/reactions",
    "GET /v1/files/{key}/versions",
    "GET /v1/files/{key}/dev_resources",
    "GET /v1/files/{key}/meta",
    "GET /v1/files/{key}/variables/local",
    "GET /v1/projects/{id}/files",
    "GET /v1/teams/{id}/components",
    "GET /v1/teams/{id}/styles",
    "GET /v1/components/{key}",
    "GET /v1/styles/{key}",
    "GET /v2/webhooks/{id}/requests",
];

/// **Figma** (t12761: Dots and Duet both name it; Figma's developer docs
/// checked 2026-12-02): a personal access token, at most 90 days since
/// April 2025, in `X-Figma-Token` on api.figma.com. Every read is a `GET`,
/// and nothing a personal token reaches spends money.
fn figma() -> Entry {
    Entry {
        description: Description {
            id: id("figma"),
            name: "Figma".into(),
            about: "Your Figma files, comments and components, through Figma's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.figma.com")],
            private_host: None,
            // A personal token in its own header: `Bearer` is for OAuth's.
            placement: Placement::Header {
                name: "X-Figma-Token".into(),
                template: "{}".into(),
            },
            placeholder: Placeholder {
                // Figma's Code Connect CLI, and Framelink's MCP server.
                env: vec!["FIGMA_ACCESS_TOKEN".into(), "FIGMA_API_KEY".into()],
                shape: Shape::Plain,
            },
            // With `current_user:read`, which its words ask for.
            test: Some(TestRequest {
                host: Some(host("api.figma.com")),
                path: "/v1/me".into(),
                query: None,
                name_at: Some("/handle".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://help.figma.com/hc/en-us/articles/8085703771159".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: Figma's Developer Terms (5 May 2026) name a personal \
                 access token for one person's own scripts and tools, and keep keys from \
                 being shared, so it's offered where one person's agents use it."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://help.figma.com/hc/en-us/articles/8085703771159".into(),
        key_how: "In Figma, open Settings, then Security, and generate a personal access \
                  token. Tick current_user:read, so Setup can check it, and the file scopes \
                  your agents need. It lasts at most 90 days, so make a new one then."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(FIGMA_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::WorkDocs,
        // **Not stored in another service** (j2 on #2134): its terms keep
        // keys from being shared, as every one-person entry's do.
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **What monday.com reads that's others' writing** (t12761): updates and
/// their replies, items and their columns, docs, an item's emails and
/// activity, a notetaker's meetings, notifications and the logs, as GraphQL
/// fields anywhere in a query.
const MONDAY_OTHERS_WRITING: &[&str] = &[
    "GRAPHQL updates",
    "GRAPHQL replies",
    "GRAPHQL items",
    "GRAPHQL items_page",
    "GRAPHQL items_page_by_column_values",
    "GRAPHQL next_items_page",
    "GRAPHQL docs",
    "GRAPHQL blocks",
    "GRAPHQL export_markdown_from_doc",
    "GRAPHQL timeline_item",
    "GRAPHQL notetaker",
    "GRAPHQL notifications",
    "GRAPHQL activity_logs",
    "GRAPHQL audit_logs",
];

/// **What spends money at monday.com** (t12761): AI credits, by a prompt
/// run, an agent run (said for agents connected to monday, so asked about
/// too) and the Models API's gateway; and users past the seats the plan
/// pays for, which upgrades it after five days: invited, brought back, or
/// made members from viewers or guests (j2 on #2134).
/// **And its file address** (j2's MUST 3 on #2134): `/v2/file` takes a
/// multipart GraphQL `query`, which the way out doesn't read, and monday's
/// docs (checked 2026-12-02) don't say only its file mutations run there.
/// So each upload asks once, rather than a paid mutation going past.
const MONDAY_MONEY: &[&str] = &[
    "GRAPHQL run_prompt",
    "GRAPHQL run_agent",
    "GRAPHQL invite_users",
    "GRAPHQL activate_users",
    "GRAPHQL update_users_role",
    "* /platform-ai-gateway/**",
    "POST /v2/file",
];

/// **monday.com** (t12761: Duet and Grok Bot both name it; checked
/// 2026-12-02): a personal API token, sent bare in `Authorization` to its
/// GraphQL API, `api.monday.com/v2`. A `query` reads, a `mutation` changes.
fn monday() -> Entry {
    Entry {
        description: Description {
            id: id("monday"),
            name: "monday.com".into(),
            about: "Your monday.com boards, items and updates, through monday's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.monday.com")],
            private_host: None,
            // A personal token goes bare.
            placement: Placement::Header {
                name: "Authorization".into(),
                template: "{}".into(),
            },
            placeholder: Placeholder {
                // monday's MCP server, monday's own agent skill, and a third
                // party's MCP server.
                env: vec![
                    "MONDAY_TOKEN".into(),
                    "MONDAY_API_TOKEN".into(),
                    "MONDAY_API_KEY".into(),
                ],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.monday.com")),
                path: "/v2".into(),
                query: Some("{ me { name } }".into()),
                name_at: Some("/data/me/name".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://developer.monday.com/api-reference/docs/authentication".into(),
            )),
            also: vec![],
            graphql: Some("/v2".into()),
            terms: Terms::Checked(
                "Checked 2026-12-02: monday.com's terms (5 May 2026) count what the AI \
                 agents you authorise do with your account as done by you (2.7), and keep \
                 its API to your own business's use (5.6)."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://developer.monday.com/api-reference/docs/authentication".into(),
        key_how: "In monday.com, click your profile picture, then Developers, and copy the \
                  token under API token. It reaches everything you can, and works until you \
                  regenerate it there, which is also how to revoke it."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(MONDAY_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: true,
        money: routes(MONDAY_MONEY),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **What only reads at HubSpot, though it's a `POST`** (t12761): a search
/// and a batch read, of any CRM object, its associations, its properties
/// and its lists, by the version in their path (`v3`, or a date such as
/// `2026-09`).
const HUBSPOT_READS: &[&str] = &[
    "POST /crm/v3/objects/{object}/search",
    "POST /crm/v3/objects/{object}/batch/read",
    "POST /crm/objects/{version}/{object}/search",
    "POST /crm/objects/{version}/{object}/batch/read",
    "POST /crm/v4/associations/{from}/{to}/batch/read",
    "POST /crm/associations/{version}/{from}/{to}/batch/read",
    "POST /crm/v3/properties/{object}/batch/read",
    "POST /crm/properties/{version}/{object}/batch/read",
    "POST /crm/v3/lists/search",
    "POST /crm/lists/{version}/search",
];

/// **What HubSpot reads that's others' writing** (t12761): a CRM is mostly
/// what leads and customers wrote -- forms, emails, notes, calls, tickets --
/// so all of it; conversations, engagements, form submissions, comments,
/// and its GraphQL collector.
const HUBSPOT_OTHERS_WRITING: &[&str] = &[
    "GET /crm/**",
    "POST /crm/v3/objects/{object}/search",
    "POST /crm/v3/objects/{object}/batch/read",
    "POST /crm/objects/{version}/{object}/search",
    "POST /crm/objects/{version}/{object}/batch/read",
    "GET /conversations/**",
    "GET /engagements/**",
    "GET /form-integrations/**",
    "GET /comments/**",
    "POST /collector/v3/graphql",
];

/// **What costs money at HubSpot** (t12761): marketing contacts, which
/// count toward the contact tier it bills (a single send makes its
/// recipients marketing contacts, and so can an import); paid seats; and
/// charging the person's own customers, by a payment link, an invoice, a
/// subscription or a quote published with payment on (j2's nit on #2134).
/// **Each object by its name and by its type id** (j2's MUST 2 on #2134):
/// HubSpot takes `0-53` for invoices, `0-69` for subscriptions and `0-14`
/// for quotes anywhere the name goes.
const HUBSPOT_MONEY: &[&str] = &[
    "POST /marketing/v4/email/single-send",
    "POST /marketing/email-campaigns/{version}/single-send",
    "POST /crm/v3/imports",
    "POST /crm/imports/{version}",
    "POST /settings/v3/users",
    "PUT /settings/v3/users/{user}",
    "POST /settings/users/{version}",
    "PUT /settings/users/{version}/{user}",
    "POST /commerce/payment-links/**",
    "PATCH /commerce/payment-links/**",
    "POST /crm/v3/objects/invoices",
    "PATCH /crm/v3/objects/invoices/{id}",
    "POST /crm/v3/objects/invoices/batch/create",
    "POST /crm/v3/objects/invoices/batch/update",
    "POST /crm/v3/objects/invoices/batch/upsert",
    "POST /crm/objects/{version}/invoices",
    "PATCH /crm/objects/{version}/invoices/{id}",
    "POST /crm/objects/{version}/invoices/batch/create",
    "POST /crm/objects/{version}/invoices/batch/update",
    "POST /crm/objects/{version}/invoices/batch/upsert",
    "POST /crm/v3/objects/0-53",
    "PATCH /crm/v3/objects/0-53/{id}",
    "POST /crm/v3/objects/0-53/batch/create",
    "POST /crm/v3/objects/0-53/batch/update",
    "POST /crm/v3/objects/0-53/batch/upsert",
    "POST /crm/objects/{version}/0-53",
    "PATCH /crm/objects/{version}/0-53/{id}",
    "POST /crm/objects/{version}/0-53/batch/create",
    "POST /crm/objects/{version}/0-53/batch/update",
    "POST /crm/objects/{version}/0-53/batch/upsert",
    "POST /crm/v3/objects/subscriptions",
    "PATCH /crm/v3/objects/subscriptions/{id}",
    "POST /crm/v3/objects/subscriptions/batch/create",
    "POST /crm/v3/objects/subscriptions/batch/update",
    "POST /crm/v3/objects/subscriptions/batch/upsert",
    "POST /crm/objects/{version}/subscriptions",
    "PATCH /crm/objects/{version}/subscriptions/{id}",
    "POST /crm/objects/{version}/subscriptions/batch/create",
    "POST /crm/objects/{version}/subscriptions/batch/update",
    "POST /crm/objects/{version}/subscriptions/batch/upsert",
    "POST /crm/v3/objects/0-69",
    "PATCH /crm/v3/objects/0-69/{id}",
    "POST /crm/v3/objects/0-69/batch/create",
    "POST /crm/v3/objects/0-69/batch/update",
    "POST /crm/v3/objects/0-69/batch/upsert",
    "POST /crm/objects/{version}/0-69",
    "PATCH /crm/objects/{version}/0-69/{id}",
    "POST /crm/objects/{version}/0-69/batch/create",
    "POST /crm/objects/{version}/0-69/batch/update",
    "POST /crm/objects/{version}/0-69/batch/upsert",
    "POST /crm/v3/objects/quotes",
    "PATCH /crm/v3/objects/quotes/{id}",
    "POST /crm/v3/objects/quotes/batch/create",
    "POST /crm/v3/objects/quotes/batch/update",
    "POST /crm/v3/objects/quotes/batch/upsert",
    "POST /crm/objects/{version}/quotes",
    "PATCH /crm/objects/{version}/quotes/{id}",
    "POST /crm/objects/{version}/quotes/batch/create",
    "POST /crm/objects/{version}/quotes/batch/update",
    "POST /crm/objects/{version}/quotes/batch/upsert",
    "POST /crm/v3/objects/0-14",
    "PATCH /crm/v3/objects/0-14/{id}",
    "POST /crm/v3/objects/0-14/batch/create",
    "POST /crm/v3/objects/0-14/batch/update",
    "POST /crm/v3/objects/0-14/batch/upsert",
    "POST /crm/objects/{version}/0-14",
    "PATCH /crm/objects/{version}/0-14/{id}",
    "POST /crm/objects/{version}/0-14/batch/create",
    "POST /crm/objects/{version}/0-14/batch/update",
    "POST /crm/objects/{version}/0-14/batch/upsert",
];

/// **HubSpot** (t12761: Dots, Duet and Grok Bot all name it; checked
/// 2026-12-02): a service key, which replaced private apps for new keys in
/// October 2026 (a private app's token still works), as `Bearer` on its
/// API's hosts; api.hubspot.com is where its answers' next pages point.
/// **Checked by its owners list,** with `crm.objects.owners.read`, which
/// its words ask for: its who-am-I wants the `oauth` scope, which a service
/// key may not carry, so it says no name.
fn hubspot() -> Entry {
    Entry {
        description: Description {
            id: id("hubspot"),
            name: "HubSpot".into(),
            about: "Your HubSpot CRM: contacts, companies, deals, tickets and their emails \
                    and notes, through HubSpot's API."
                .into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.hubapi.com"), host("api.hubspot.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                // HubSpot's Agent CLI, and its MCP server package.
                env: vec![
                    "HUBSPOT_ACCESS_TOKEN".into(),
                    "PRIVATE_APP_ACCESS_TOKEN".into(),
                ],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.hubapi.com")),
                path: "/crm/v3/owners".into(),
                query: None,
                name_at: None,
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: routes(HUBSPOT_READS),
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://developers.hubspot.com/docs/apps/developer-platform/build-apps/\
                 authentication/account-service-keys"
                    .into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: HubSpot's Developer Terms (4 May 2026) cover a customer \
                 building for their own use, agents included; its acceptable use policy \
                 limits how fast automated requests come."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://developers.hubspot.com/docs/apps/developer-platform/build-apps/\
                   authentication/account-service-keys"
            .into(),
        key_how: "In HubSpot, open Development, then Keys, then Service keys, and create a \
                  key with the scopes your agents need, and crm.objects.owners.read so Setup \
                  can check it. Only super admins and people with developer tools access can. \
                  Copy it with Show. A private app's token made before October 2026 works too."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(HUBSPOT_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: true,
        money: routes(HUBSPOT_MONEY),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **Slack's Web API methods that only read, by `POST` too** (t12761): the
/// 39 its tools use most, of the 118 reads among the 370 methods in its
/// docs (2 Dec 2026). By `GET` every method not listed as a change reads,
/// so a read left out here only reads by `GET` on a read-only connection,
/// within the 200 routes an entry may name.
const SLACK_READ_METHODS: &[&str] = &[
    "api.test",
    "auth.test",
    "conversations.history",
    "conversations.replies",
    "conversations.list",
    "conversations.info",
    "conversations.members",
    "users.list",
    "users.info",
    "users.lookupByEmail",
    "users.conversations",
    "users.getPresence",
    "users.profile.get",
    "users.identity",
    "search.all",
    "search.messages",
    "search.files",
    "chat.getPermalink",
    "chat.scheduledMessages.list",
    "reactions.get",
    "reactions.list",
    "pins.list",
    "files.info",
    "files.list",
    "bookmarks.list",
    "usergroups.list",
    "usergroups.users.list",
    "team.info",
    "team.profile.get",
    "emoji.list",
    "bots.info",
    "dnd.info",
    "reminders.list",
    "reminders.info",
    "canvases.getContent",
    "canvases.sections.lookup",
    "assistant.search.context",
    "slackLists.items.list",
    "slackLists.items.info",
];

/// **Slack's methods that change something, as a `GET` too** (t12761):
/// Slack takes `chat.postMessage` by `GET` as by `POST`, so each of its 160
/// non-admin writes is a change whichever way it's sent, and a read-only
/// connection refuses it. **Its `admin.*` methods are one route**, `GET
/// /api/admin`, which the way out matches with its extension (j2 on #2137):
/// every one Slack has and adds later. A method Slack adds later outside
/// `admin.*` reads by `GET` until it's listed.
const SLACK_CHANGE_METHODS: &[&str] = &[
    "agents.conversations.archive",
    "agents.conversations.create",
    "agents.conversations.removeView",
    "agents.conversations.setCanvasContent",
    "agents.conversations.setCommands",
    "agents.conversations.setProperties",
    "agents.conversations.setView",
    "agents.sessions.rename",
    "agents.sessions.setStatus",
    "apps.auth.external.delete",
    "apps.auth.external.get",
    "apps.connections.open",
    "apps.datastore.bulkDelete",
    "apps.datastore.bulkPut",
    "apps.datastore.delete",
    "apps.datastore.put",
    "apps.datastore.update",
    "apps.icon.set",
    "apps.managed.permissions.set",
    "apps.manifest.create",
    "apps.manifest.delete",
    "apps.manifest.update",
    "apps.uninstall",
    "apps.user.connection.bulkUpdate",
    "apps.user.connection.requestAuth",
    "apps.user.connection.update",
    "assistant.threads.setStatus",
    "assistant.threads.setSuggestedPrompts",
    "assistant.threads.setTitle",
    "auth.revoke",
    "bookmarks.add",
    "bookmarks.edit",
    "bookmarks.remove",
    "calls.add",
    "calls.end",
    "calls.participants.add",
    "calls.participants.remove",
    "calls.update",
    "canvases.access.delete",
    "canvases.access.set",
    "canvases.create",
    "canvases.delete",
    "canvases.edit",
    "chat.appendStream",
    "chat.delete",
    "chat.deleteScheduledMessage",
    "chat.meMessage",
    "chat.postEphemeral",
    "chat.postMessage",
    "chat.scheduleMessage",
    "chat.startStream",
    "chat.stopStream",
    "chat.unfurl",
    "chat.update",
    "conversations.acceptSharedInvite",
    "conversations.approveSharedInvite",
    "conversations.archive",
    "conversations.canvases.create",
    "conversations.close",
    "conversations.create",
    "conversations.declineSharedInvite",
    "conversations.externalInvitePermissions.set",
    "conversations.invite",
    "conversations.inviteShared",
    "conversations.join",
    "conversations.kick",
    "conversations.leave",
    "conversations.mark",
    "conversations.open",
    "conversations.rename",
    "conversations.requestSharedInvite.approve",
    "conversations.requestSharedInvite.deny",
    "conversations.setPurpose",
    "conversations.setTopic",
    "conversations.unarchive",
    "dialog.open",
    "dnd.endDnd",
    "dnd.endSnooze",
    "dnd.setSnooze",
    "entity.acknowledgeCommentAction",
    "entity.presentComments",
    "entity.presentDetails",
    "files.comments.delete",
    "files.completeUploadExternal",
    "files.delete",
    "files.getUploadURLExternal",
    "files.remote.add",
    "files.remote.remove",
    "files.remote.share",
    "files.remote.update",
    "files.revokePublicURL",
    "files.sharedPublicURL",
    "files.upload",
    "functions.completeError",
    "functions.completeSuccess",
    "functions.distributions.permissions.add",
    "functions.distributions.permissions.remove",
    "functions.distributions.permissions.set",
    "functions.workflows.steps.responses.export",
    "oauth.access",
    "oauth.v2.access",
    "oauth.v2.beginShortTokenRotation",
    "oauth.v2.completeShortTokenRotation",
    "oauth.v2.exchange",
    "oauth.v2.user.access",
    "openid.connect.token",
    "pins.add",
    "pins.remove",
    "reactions.add",
    "reactions.remove",
    "reminders.add",
    "reminders.complete",
    "reminders.delete",
    "rtm.connect",
    "rtm.start",
    "slackLists.access.delete",
    "slackLists.access.set",
    "slackLists.create",
    "slackLists.download.start",
    "slackLists.items.create",
    "slackLists.items.delete",
    "slackLists.items.deleteMultiple",
    "slackLists.items.update",
    "slackLists.update",
    "slackbot.skillSets.create",
    "slackbot.skillSets.delete",
    "slackbot.skillSets.items.add",
    "slackbot.skillSets.items.remove",
    "slackbot.skillSets.library.add",
    "slackbot.skillSets.library.remove",
    "slackbot.skillSets.update",
    "slackbot.skills.create",
    "slackbot.skills.delete",
    "slackbot.skills.library.add",
    "slackbot.skills.library.remove",
    "slackbot.skills.update",
    "stars.add",
    "stars.remove",
    "team.externalTeams.disconnect",
    "tooling.tokens.rotate",
    "usergroups.create",
    "usergroups.disable",
    "usergroups.enable",
    "usergroups.update",
    "usergroups.users.update",
    "users.deletePhoto",
    "users.profile.set",
    "users.setActive",
    "users.setPhoto",
    "users.setPresence",
    "views.open",
    "views.publish",
    "views.push",
    "views.update",
    "workflows.featured.add",
    "workflows.featured.remove",
    "workflows.featured.set",
    "workflows.triggers.permissions.add",
    "workflows.triggers.permissions.remove",
    "workflows.triggers.permissions.set",
];

/// **Slack's methods by route**, a list of method names put under `/api/`.
fn slack_routes(method: &str, names: &[&str]) -> Vec<String> {
    names.iter().map(|m| format!("{method} /api/{m}")).collect()
}

/// **What Slack reads that's others' writing** (t12761): messages and their
/// threads, searches, pins, saved items, reactions, canvases, files and
/// their contents on files.slack.com, lists, reminders and statuses.
const SLACK_OTHERS_WRITING: &[&str] = &[
    "* /api/conversations.history",
    "* /api/conversations.replies",
    "* /api/conversations.info",
    "* /api/search.all",
    "* /api/search.messages",
    "* /api/search.files",
    "* /api/assistant.search.context",
    "* /api/pins.list",
    "* /api/stars.list",
    "* /api/reactions.get",
    "* /api/reactions.list",
    "* /api/chat.scheduledMessages.list",
    "* /api/canvases.getContent",
    "* /api/files.info",
    "* /api/files.list",
    "* /api/slackLists.items.list",
    "* /api/slackLists.items.info",
    "* /api/slackLists.download.get",
    "* /api/reminders.list",
    "* /api/reminders.info",
    "* /api/users.profile.get",
    "GET /files-pri/**",
];

/// **What may add a billed seat at Slack** (t12761), on Enterprise Grid,
/// asked about to be safe: Slack's docs don't say. Nothing else it does
/// costs money. **Sent by `GET` it isn't held yet**, as the way out holds
/// no `GET`: #2140. A read-only connection refuses it by `GET`
/// (`GET /api/admin`, among its changes).
const SLACK_MONEY: &[&str] = &[
    "* /api/admin.users.invite",
    "* /api/admin.users.assign",
    "* /api/admin.users.setRegular",
];

/// **What Calendly reads that's others' writing** (t12761): invitees' answers
/// and notes on events, routing forms, meeting recaps and transcripts,
/// notes, contacts, the texts and mails it sent, and its activity log.
const CALENDLY_OTHERS_WRITING: &[&str] = &[
    "GET /scheduled_events/**",
    "GET /routing_form_submissions/**",
    "GET /meeting_recaps/**",
    "GET /notes/**",
    "GET /contacts/**",
    "GET /outgoing_communications/**",
    "GET /activity_log_entries",
];

/// **What adds a paid seat at ClickUp** (t12761): a member or guest invited
/// or changed, a guest given a task, list or folder, a user group made or
/// changed ("a new member seat is automatically added"), and anything
/// shared ("sharing an item may incur charges"), by its access list.
const CLICKUP_MONEY: &[&str] = &[
    "POST /api/v2/team/{team}/user",
    "PUT /api/v2/team/{team}/user/{user}",
    "POST /api/v2/team/{team}/guest",
    "PUT /api/v2/team/{team}/guest/{guest}",
    "POST /api/v2/task/{id}/guest/{guest}",
    "POST /api/v2/list/{id}/guest/{guest}",
    "POST /api/v2/folder/{id}/guest/{guest}",
    "POST /api/v2/team/{team}/group",
    "PUT /api/v2/group/{group}",
    "PATCH /api/v3/workspaces/{id}/{kind}/{object}/acls",
];

/// **What ClickUp reads that's others' writing** (t12761): tasks and their
/// descriptions, comments and replies, chat, and docs.
const CLICKUP_OTHERS_WRITING: &[&str] = &[
    "GET /api/v2/task/**",
    "GET /api/v2/list/{id}/task",
    "GET /api/v2/team/{id}/task",
    "GET /api/v2/view/{id}/task",
    "GET /api/v2/list/{id}/comment",
    "GET /api/v2/view/{id}/comment",
    "GET /api/v2/comment/{id}/reply",
    "GET /api/v3/workspaces/{id}/chat/**",
    "GET /api/v3/workspaces/{id}/docs/**",
];

/// **What adds a paid seat at Smartsheet** (t12761): a user made a paid
/// member, added, changed or brought back, and anything shared or a group
/// grown, where the plan's auto-upgrade adds seats to the next bill.
const SMARTSHEET_MONEY: &[&str] = &[
    "POST /2.0/users/{user}/plans/{plan}/upgrade",
    "POST /2.0/users",
    "PUT /2.0/users/{user}",
    "POST /2.0/users/{user}/reactivate",
    "POST /2.0/shares",
    "PUT /2.0/shares/{share}",
    // **And by the item shared** (j2 on #2137): a sheet's, a report's, a
    // dashboard's or a workspace's, made or raised.
    "POST /2.0/{kind}/{id}/shares",
    "PUT /2.0/{kind}/{id}/shares/{share}",
    "POST /2.0/groups",
    "POST /2.0/groups/{group}/members",
];

/// **What Smartsheet reads that's others' writing** (t12761): sheets, their
/// rows, comments and discussions, reports, searches, events and update
/// requests.
const SMARTSHEET_OTHERS_WRITING: &[&str] = &[
    "GET /2.0/sheets/**",
    "GET /2.0/reports/**",
    "GET /2.0/search/**",
    "GET /2.0/events",
    "POST /2.0/filteredEvents",
    "GET /2.0/updaterequests/**",
    "GET /2.0/sentupdaterequests/**",
];

/// **What costs money at Coda** (t12761): a paid Doc Maker made (a role
/// set, or an Editor making a doc, which promotes them), by the admin API
/// too with or without its workspace; and a button pushed or an automation
/// run, which may run a Pack's paid action.
const CODA_MONEY: &[&str] = &[
    "POST /apis/v1/workspaces/{id}/users/role",
    "POST /apis/v1/docs",
    "POST /apis/v1/docs/{doc}/tables/{table}/rows/{row}/buttons/{column}",
    "POST /apis/v1/docs/{doc}/hooks/automation/{rule}",
    "POST /apis/admin/v1/organizations/{org}/users",
    "PUT /apis/admin/v1/organizations/{org}/users/{user}",
    "POST /apis/admin/v1/organizations/{org}/users/{user}/activate",
    "POST /apis/admin/v1/organizations/{org}/workspaces/{ws}/users",
    "PUT /apis/admin/v1/organizations/{org}/workspaces/{ws}/users/{user}",
];

/// **What Coda reads that's others' writing** (t12761): tables and rows,
/// pages, formulas and controls, and Packs' logs.
const CODA_OTHERS_WRITING: &[&str] = &[
    "GET /apis/v1/docs/{doc}/tables/**",
    "GET /apis/v1/docs/{doc}/pages/**",
    "GET /apis/v1/docs/{doc}/formulas/**",
    "GET /apis/v1/docs/{doc}/controls/**",
    "GET /apis/v1/packs/**",
];

/// **What only reads at PagerDuty, though it's a `POST`** (t12761): its
/// analytics, a schedule previewed without saving, a template rendered.
const PAGERDUTY_READS: &[&str] = &[
    "POST /analytics/metrics/**",
    "POST /analytics/raw/**",
    "POST /schedules/preview",
    "POST /templates/{id}/render",
];

/// **What PagerDuty reads that's others' writing** (t12761): incidents,
/// their notes, alerts and reviews, the log, status posts and change
/// events.
const PAGERDUTY_OTHERS_WRITING: &[&str] = &[
    "GET /incidents/**",
    "GET /log_entries/**",
    "GET /status_pages/{id}/posts/**",
    "GET /change_events/**",
    "POST /analytics/raw/**",
];

/// **What adds a paid seat at Tailscale** (t12761): a user invited, an
/// invite sent again, a user approved or restored; a seat is added when a
/// user logs in while the seats are full.
const TAILSCALE_MONEY: &[&str] = &[
    "POST /api/v2/tailnet/{tailnet}/user-invites",
    "POST /api/v2/user-invites/{id}/resend",
    "POST /api/v2/users/{id}/approve",
    "POST /api/v2/users/{id}/restore",
];

/// **Slack** (t12761: Dots, Duet and Grok Bot all name it; its terms read
/// 2026-12-02): an app the person makes in their own workspace, its bot or
/// user token as `Bearer` on its Web API and its file host. **Its methods
/// are ruled by name** ([`SLACK_READ_METHODS`], [`SLACK_CHANGE_METHODS`]):
/// it takes each by `GET` or `POST`. Its check is `auth.test`, which a key
/// it doesn't take answers `ok: false`.
fn slack() -> Entry {
    Entry {
        description: Description {
            id: id("slack"),
            name: "Slack".into(),
            about: "Your Slack messages, channels and files, through an app of your own in your \
                    workspace."
                .into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("slack.com"), host("files.slack.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec![
                    "SLACK_BOT_TOKEN".into(),
                    "SLACK_USER_TOKEN".into(),
                    "SLACK_TOKEN".into(),
                ],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("slack.com")),
                path: "/api/auth.test".into(),
                query: None,
                name_at: Some("/user".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: slack_routes("*", SLACK_READ_METHODS),
            changes: [
                slack_routes("GET", SLACK_CHANGE_METHODS),
                routes(&["GET /api/admin"]),
            ]
            .concat(),
            groups: false,
            revoke: Some(Revoke::Page("https://api.slack.com/apps".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: Slack's API Terms (10 Oct 2025) keep their data rules to \
                 apps used outside your organisation, and its Developer Policy bans training on \
                 its data and passing data or access to others, so it's one person's own app, \
                 never trained on."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://api.slack.com/apps".into(),
        key_how: "Make an app for your own workspace at api.slack.com/apps, add the scopes your \
                  agents need under OAuth & Permissions, install it, and copy its token. A user \
                  token acts as you, a bot token as the app. If your workspace needs an admin's \
                  approval, they're asked."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(SLACK_OTHERS_WRITING),
        key_starts: vec!["xox".into()],
        personal_only: true,
        shareable: false,
        category: Category::SocialMessages,
        hand_in: false,
        money: routes(SLACK_MONEY),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **Calendly** (t12761: Grok Bot's marketplace names it; checked
/// 2026-12-02): a personal access token as `Bearer` on its API. **Nothing
/// it does costs money:** an invite fills a seat already paid for, or is
/// refused, a paid event can't be booked by the API, and its texts come
/// from credits a plan includes.
fn calendly() -> Entry {
    Entry {
        description: Description {
            id: id("calendly"),
            name: "Calendly".into(),
            about: "Your Calendly events, invitees and availability, through Calendly's API."
                .into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.calendly.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["CALENDLY_API_KEY".into(), "CALENDLY_ACCESS_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.calendly.com")),
                path: "/users/me".into(),
                query: None,
                name_at: Some("/resource/name".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://calendly.com/app/developer?tab=personal_access_tokens".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: Calendly's developer docs name a personal access token for \
                 your own private app, and its Customer Terms (5 Aug 2026) keep credentials to \
                 one user."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://calendly.com/app/developer?tab=personal_access_tokens".into(),
        key_how: "Create a personal access token there, with the scopes your agents need and \
                  users:read so Setup can check it, and enter the code Calendly mails you. It \
                  lasts until you delete it, or change how you log in."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(CALENDLY_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::MeetingsNotes,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **ClickUp** (t12761: Grok Bot's marketplace names it; checked
/// 2026-12-02): a personal token, bare in `Authorization`, on its v2 and v3
/// APIs. A seat is what costs money.
fn clickup() -> Entry {
    Entry {
        description: Description {
            id: id("clickup"),
            name: "ClickUp".into(),
            about: "Your ClickUp tasks, lists, docs and chat, through ClickUp's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.clickup.com")],
            private_host: None,
            placement: Placement::Header {
                name: "Authorization".into(),
                template: "{}".into(),
            },
            placeholder: Placeholder {
                env: vec![
                    "CLICKUP_API_KEY".into(),
                    "CLICKUP_API_TOKEN".into(),
                    "CLICKUP_TOKEN".into(),
                ],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.clickup.com")),
                path: "/api/v2/user".into(),
                query: None,
                name_at: Some("/user/username".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: routes(&["POST /api/v3/workspaces/{id}/auditlogs"]),
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page("https://app.clickup.com/settings/apps".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: ClickUp's developer docs name a personal token for your own \
                 use, and its Developer Terms (16 Jul 2024) keep the platform from being offered \
                 to others."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://app.clickup.com/settings/apps".into(),
        key_how: "Under API Token, generate a personal token and copy it. It reaches what you \
                  can, and works until you regenerate it there."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(CLICKUP_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: false,
        money: routes(CLICKUP_MONEY),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **Smartsheet** (t12761: Grok Bot's marketplace names it; checked
/// 2026-12-02): an API token as `Bearer` on its US host; its EU, AU and Gov
/// hosts take tokens of their own, so they're later. **An admin's token
/// can act as any user** with `Assume-User`, a header the way out doesn't
/// rule.
fn smartsheet() -> Entry {
    Entry {
        description: Description {
            id: id("smartsheet"),
            name: "Smartsheet".into(),
            about: "Your Smartsheet sheets, reports and workspaces, through Smartsheet's API."
                .into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.smartsheet.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec![
                    "SMARTSHEET_ACCESS_TOKEN".into(),
                    "SMARTSHEET_API_TOKEN".into(),
                ],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.smartsheet.com")),
                path: "/2.0/users/me".into(),
                query: None,
                name_at: Some("/email".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: routes(&["POST /2.0/filteredEvents", "POST /2.0/imageurls"]),
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://help.smartsheet.com/articles/2482389-generate-API-key".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: Smartsheet's acceptable use policy (2 Dec 2026) allows \
                 human-supervised, productivity-oriented access, and its docs and User Agreement \
                 keep a token to one person."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://help.smartsheet.com/articles/2482389-generate-API-key".into(),
        key_how: "In Smartsheet, open Personal Settings, then API Access, and generate a token. \
                  It needs a Business or Enterprise plan, reaches what you can, and works until \
                  you revoke it there. Europe's, Australia's and Gov's accounts aren't here yet."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(SMARTSHEET_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: false,
        money: routes(SMARTSHEET_MONEY),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **Coda, now Superhuman Docs** (t12761: Grok Bot's marketplace names it;
/// checked 2026-12-02): an API token as `Bearer` on both its hosts, which
/// serve the same API. What costs money is a Doc Maker's seat, and a Pack's
/// action run by a button or an automation.
fn coda() -> Entry {
    Entry {
        description: Description {
            id: id("coda"),
            name: "Coda (Superhuman Docs)".into(),
            about: "Your Coda docs, tables and pages, through its API, now Superhuman Docs'."
                .into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("docs.superhuman.com"), host("coda.io")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec![
                    "CODA_API_TOKEN".into(),
                    "CODA_API_KEY".into(),
                    "CODA_TOKEN".into(),
                ],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("docs.superhuman.com")),
                path: "/apis/v1/whoami".into(),
                query: None,
                name_at: Some("/name".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: routes(&[
                "POST /apis/v1/docs/{doc}/pages/{page}/export",
                "POST /apis/v1/packs/{pack}/nextVersion",
            ]),
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page("https://docs.superhuman.com/account".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: Coda's Developer Terms (29 Oct 2025) take calls a person \
                 asks for, and keep an access key from being used for hosting or a service \
                 provider's purposes."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://docs.superhuman.com/account".into(),
        key_how: "Under API connections, generate a token, read and write or read only, for all \
                  your docs or the ones your agents need. It works until you revoke it there."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(CODA_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: false,
        money: routes(CODA_MONEY),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **PagerDuty** (t12761: Grok Bot names it; checked 2026-12-02): a user
/// token as `Token token=…` on its US and EU hosts. A full user is what
/// it bills; paging someone isn't.
fn pagerduty() -> Entry {
    Entry {
        description: Description {
            id: id("pagerduty"),
            name: "PagerDuty".into(),
            about: "Your PagerDuty incidents, schedules and services, through PagerDuty's API."
                .into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.pagerduty.com"), host("api.eu.pagerduty.com")],
            private_host: None,
            placement: Placement::Header {
                name: "Authorization".into(),
                template: "Token token={}".into(),
            },
            placeholder: Placeholder {
                env: vec![
                    "PAGERDUTY_TOKEN".into(),
                    "PAGERDUTY_USER_TOKEN".into(),
                    "PAGERDUTY_USER_API_KEY".into(),
                ],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.pagerduty.com")),
                path: "/users/me".into(),
                query: None,
                name_at: Some("/user/name".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: routes(PAGERDUTY_READS),
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://docs.pagerduty.com/account-admin/api-access-keys".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: PagerDuty's terms (17 Dec 2025) are for your internal \
                 purposes, and keep a user's subscription from being shared."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://docs.pagerduty.com/account-admin/api-access-keys".into(),
        key_how: "In PagerDuty, open My Profile, then User Settings, and create an API user \
                  token. It needs a plan with Advanced Permissions, and reaches what you can. The \
                  US host takes an EU account's token too."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(PAGERDUTY_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::Developer,
        hand_in: false,
        money: routes(&["POST /users", "PUT /users/{id}"]),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **Tailscale** (t12761: Grok Bot names it; checked 2026-12-02): an API
/// access token, `tskey-api-`, as `Bearer` on its API. Its check lists the
/// person's keys: it has no who-am-I. A seat is what costs money.
fn tailscale() -> Entry {
    Entry {
        description: Description {
            id: id("tailscale"),
            name: "Tailscale".into(),
            about: "Your tailnet's devices, users and policy, through Tailscale's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.tailscale.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["TAILSCALE_API_KEY".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.tailscale.com")),
                path: "/api/v2/tailnet/-/keys".into(),
                query: None,
                name_at: None,
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: routes(&[
                "POST /api/v2/tailnet/{tailnet}/acl/preview",
                "POST /api/v2/tailnet/{tailnet}/acl/validate",
            ]),
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://login.tailscale.com/admin/settings/keys".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: Tailscale's terms (25 Aug 2026) are for your own or your \
                 business's use, and say nothing against a key kept by your tools."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://login.tailscale.com/admin/settings/keys".into(),
        key_how: "Generate an API access token there; only owners and admins can. It lasts from 1 \
                  to 90 days, as you choose, so make a new one then."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(&["GET /api/v2/tailnet/{tailnet}/acl"]),
        key_starts: vec!["tskey-api-".into()],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: true,
        money: routes(TAILSCALE_MONEY),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **What Wrike reads that's others' writing** (t12761): comments, tasks and
/// folders and their history, attachments, approvals, timelogs, and a
/// search of all of it.
const WRIKE_OTHERS_WRITING: &[&str] = &[
    "GET /api/v4/comments/**",
    "GET /api/v4/tasks/**",
    "GET /api/v4/folders/**",
    "GET /api/v4/spaces/**",
    "GET /api/v4/attachments/**",
    "GET /api/v4/approvals/**",
    "GET /api/v4/timelogs/**",
    "POST /api/v4/ediscovery_search",
];

/// **What adds a paid seat at Wrike** (t12761): an invitation made or
/// changed, and a user's type changed or brought back. **The same by `GET`
/// with `?method=` isn't held** (Yuki, 2 Dec 2026: "not ask the user for
/// now"): it waits for the check on the person's own words, #2142.
const WRIKE_MONEY: &[&str] = &[
    "POST /api/v4/invitations",
    "PUT /api/v4/invitations/{id}",
    "PUT /api/v4/users/{id}",
];

/// **Wrike** (t12761: Grok Bot's marketplace names it; checked 2026-12-02):
/// a permanent access token as `Bearer`, on the host of the data center its
/// account is in (`www`, `app-us2`, `app-eu` or `app-ap` `.wrike.com`), which
/// its person names. **A `GET` with `?method=POST|PUT|DELETE` is Wrike's own
/// way to write**, so it's a change, which a read-only connection refuses
/// (`GET /api/v4/**?method`); it isn't money yet (#2142).
fn wrike() -> Entry {
    Entry {
        description: Description {
            id: id("wrike"),
            name: "Wrike".into(),
            about: "Your Wrike tasks, folders and comments, through Wrike's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["WRIKE_ACCESS_TOKEN".into(), "WRIKE_API_TOKEN".into()],
                shape: Shape::Plain,
            },
            // **At its data center's host**, which `hosts_now` puts first.
            test: Some(TestRequest {
                host: None,
                path: "/api/v4/contacts?me=true".into(),
                query: None,
                name_at: Some("/data/0/firstName".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: routes(&[
                "POST /api/v4/ediscovery_search",
                "POST /api/v4/request_forms/{id}/prefill_url",
            ]),
            changes: routes(&["GET /api/v4/**?method"]),
            groups: false,
            revoke: Some(Revoke::Page("https://www.wrike.com/appconsole.htm".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: Wrike's docs say a permanent token is for one person, not a \
                 multi-user app, and sharing it equals sharing your password; its terms keep a \
                 login to one user."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Asks {
                site: Some(Ask {
                    label: "Your Wrike address, the part before .wrike.com in your browser: www, \
                            app-us2, app-eu or app-ap"
                        .into(),
                    template: Some("{site}.wrike.com".into()),
                    env: vec!["WRIKE_HOST".into()],
                    value: None,
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
        key_page: "https://www.wrike.com/appconsole.htm".into(),
        key_how: "In Wrike's App Console, open or make an app, then get a permanent access \
                  token and copy it; it's shown once. It reaches what you can, and never \
                  expires until you revoke it there."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(WRIKE_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: false,
        money: routes(WRIKE_MONEY),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **What ElevenLabs reads that's others' writing** (t12761): its agents'
/// conversations and their transcripts, the generation history, transcripts,
/// dubbing and the knowledge base.
const ELEVENLABS_OTHERS_WRITING: &[&str] = &[
    "GET /v1/convai/conversations/**",
    "GET /v1/history/**",
    "GET /v1/speech-to-text/transcripts/**",
    "GET /v1/dubbing/**",
    "GET /v1/convai/knowledge-base/**",
];

/// **What costs ElevenLabs money beyond a plan's credits** (t12761): a seat
/// (a workspace invite), a production order ("the workspace will be
/// charged"), a usage limit raised, and a music finetune ($1.50 each). **A
/// generation spends the plan's credits, and isn't money here** (Yuki, 2 Dec
/// 2026: "not ask the user for now"): a key's own credit quota, which
/// ElevenLabs sets per key, is the limit until #2142.
const ELEVENLABS_MONEY: &[&str] = &[
    "POST /v1/workspace/invites/**",
    "POST /v1/reception/team/invites",
    "POST /v1/productions/orders/{id}/submit",
    "PUT /v1/workspace/members/{member}/usage-limit",
    "PUT /v1/workspace/groups/{group}/usage-limit",
    "POST /v1/music/finetunes",
];

/// **ElevenLabs** (t12761: Duet names it; checked 2026-12-02): an API key in
/// `xi-api-key`, on its API and its US one; its data-residency hosts take
/// keys of their own. **Its agents' session tokens are minted by `GET`**
/// (`get-signed-url`, `token`) and start a session billed outside the way
/// out: a change, which a read-only connection refuses, and not held yet
/// (#2142). Its WebSocket streams don't pass the way out, which drops
/// `Upgrade` on a connection's host.
fn elevenlabs() -> Entry {
    Entry {
        description: Description {
            id: id("elevenlabs"),
            name: "ElevenLabs".into(),
            about: "Your ElevenLabs voices, speech, music and voice agents, through its API."
                .into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.elevenlabs.io"), host("api.us.elevenlabs.io")],
            private_host: None,
            placement: Placement::Header {
                name: "xi-api-key".into(),
                template: "{}".into(),
            },
            placeholder: Placeholder {
                env: vec!["ELEVENLABS_API_KEY".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.elevenlabs.io")),
                path: "/v1/user".into(),
                query: None,
                name_at: Some("/first_name".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: routes(&[
                "POST /v1/workspace/analytics/**",
                "POST /v1/convai/llm-usage/calculate",
                "POST /v1/convai/agent/{id}/llm-usage/calculate",
                "POST /v1/history/download",
            ]),
            changes: routes(&[
                "GET /v1/convai/conversation/get-signed-url",
                "GET /v1/convai/conversation/get_signed_url",
                "GET /v1/convai/conversation/token",
            ]),
            groups: false,
            revoke: Some(Revoke::Page(
                "https://elevenlabs.io/app/settings/api-keys".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-12-02: ElevenLabs' terms (9 Oct 2026) count use for another \
                 person as theirs, and keep your account's credentials from being shared or \
                 used by others."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://elevenlabs.io/app/settings/api-keys".into(),
        key_how: "Create an API key there and copy it. Give it a credit quota: every \
                  generation spends credits, and vilago doesn't ask before one does. Limit \
                  what it reaches if your agents need less."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(ELEVENLABS_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::AiServices,
        hand_in: false,
        money: routes(ELEVENLABS_MONEY),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **The sites an entry's service runs, where they're few** (j2 on #2144),
/// by its id. In code, not in the signed list, whose schema has no field for
/// it: a list's entry with this id is held to them too. Wrike's four data
/// centers, each its own API host.
const SITE_CHOICES: &[(&str, &[&str])] = &[("wrike", &["www", "app-us2", "app-eu", "app-ap"])];

/// **The sites `id`'s service runs** ([`SITE_CHOICES`]), or `None` for any
/// one-label site.
pub fn site_choices(id: &str) -> Option<&'static [&'static str]> {
    SITE_CHOICES
        .iter()
        .find(|(e, _)| *e == id)
        .map(|(_, sites)| *sites)
}

/// `a, b, c or d`.
fn or_list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_string(),
        [init @ .., last] => format!("{} or {last}", init.join(", ")),
    }
}

/// The entry `id`, when the catalog has one.
pub fn find(id: &str) -> Option<Entry> {
    entries().into_iter().find(|e| e.id().as_str() == id)
}

/// **The catalog's entries whose hosts a connection by hand, or drafted,
/// reaches** (#1708, PR 3): what a key for a catalog service's host keeps
/// to, whichever way it was connected -- the entry's key rule, and what
/// always asks and what changes there. None for a catalog connection, which
/// is its own entry.
pub fn entries_on_its_hosts(d: &Description) -> Vec<Entry> {
    if d.origin == Origin::Catalog {
        return Vec::new();
    }
    let hosts = d.hosts_now();
    entries()
        .into_iter()
        .filter(|e| e.description.hosts.iter().any(|h| hosts.contains(h)))
        .collect()
}

/// **The built-in list's entries whose hosts a connection by hand, or
/// drafted, reaches** (#1947 PR 2): [`entries_on_its_hosts`] on this build's
/// own entries, whatever list is in use, so a list that leaves one out can't
/// unsay what this build knows of it.
pub fn built_in_entries_on_its_hosts(d: &Description) -> Vec<Entry> {
    if d.origin == Origin::Catalog {
        return Vec::new();
    }
    let hosts = d.hosts_now();
    built_in()
        .into_iter()
        .filter(|e| e.description.hosts.iter().any(|h| hosts.contains(h)))
        .collect()
}

/// **A connection linked from the catalog, as today's entry has it** (j8 on
/// #1374): a fix to an entry -- where its key goes, the routes that always
/// ask, read or change, its GraphQL path -- reaches a connection linked
/// before it, which keeps what it was linked with even through Replace key.
/// **The person's own choices stay:** their rule, the groups switch, the
/// address on their network, and any always-ask route beyond today's.
///
/// **Its hosts only narrow** (deploy's N1 on #1376): a host the entry drops
/// is dropped at once, and one it adds waits until the person replaces the
/// key on a page that shows it ([`renew`]). **"Read and change freely"
/// drops to "ask before changes"** where the entry no longer offers it
/// (N2).
///
/// `None` when it isn't the catalog's, when its id is gone from this
/// build's catalog, or when today's entry doesn't fit their choices: the
/// stored description stands.
pub fn follow(stored: &Description) -> Option<Description> {
    from_today(stored, false)
}

/// **As [`follow`], with today's hosts in full**: what Replace key keeps,
/// since its page shows the entry's hosts.
pub fn renew(stored: &Description) -> Option<Description> {
    from_today(stored, true)
}

fn from_today(stored: &Description, all_hosts: bool) -> Option<Description> {
    if stored.origin != Origin::Catalog {
        return None;
    }
    let d = from_entry(stored, find(stored.id.as_str())?, all_hosts)?;
    // **Where its key goes waits for its person** (#1831): a signed list's
    // move is held until its page's OK, which is [`renew`]'s.
    if all_hosts {
        Some(d)
    } else {
        super::published::held(stored, d)
    }
}

/// [`from_today`] on `entry`, whichever list it's from.
pub(crate) fn from_entry(
    stored: &Description,
    entry: Entry,
    all_hosts: bool,
) -> Option<Description> {
    let today = entry.description;
    let mut d = stored.clone();
    d.hosts = if all_hosts {
        today.hosts
    } else {
        today
            .hosts
            .into_iter()
            .filter(|h| stored.hosts.contains(h))
            .collect()
    };
    d.placement = today.placement;
    d.also = today.also;
    // **The person's values stay**, under today's labels and template.
    d.asks = today.asks.kept_from(&stored.asks);
    d.reads = today.reads;
    d.changes = today.changes;
    d.graphql = today.graphql;
    let mut asks = today.always_ask;
    for r in &stored.always_ask {
        if !asks.contains(r) {
            asks.push(r.clone());
        }
    }
    d.always_ask = asks;
    d.check().ok()?;
    Some(d)
}

/// **What a Microsoft sign-in always asks about** (step 13b3; j2's F1 on
/// #1414): each one that hands the account's words or files to someone
/// else, by the person's own address and by any user's. Never a task's yes
/// for these, so each is asked:
/// - mail sent, replied to or forwarded -- by message, by folder at any
///   depth (with the inbox rules there), or in a batch;
/// - the mailbox settings that forward it on;
/// - an event forwarded;
/// - a file shared, by any addressing.
///
/// **A route's literal can't hold `$batch`'s `$`, nor the `root:` of a drive
/// item addressed by its path,** so wider routes cover them: every POST two
/// segments deep -- `$batch`, and subscriptions (webhooks) and invitations
/// (guests) with it -- and every POST in a drive. **Creating an event with
/// attendees mails them invitations,** and is left to the rule: its card
/// shows them, and the person's own calendar is the everyday use.
const MICROSOFT_ALWAYS_ASK: &[&str] = &[
    "POST /{version}/*",
    "POST /{version}/me/sendMail",
    "POST /{version}/me/messages/{id}/send",
    "POST /{version}/me/messages/{id}/reply",
    "POST /{version}/me/messages/{id}/replyAll",
    "POST /{version}/me/messages/{id}/forward",
    "POST /{version}/me/mailFolders/**",
    "PATCH /{version}/me/mailFolders/{folder}/messageRules/{id}",
    "PATCH /{version}/me/mailboxSettings",
    "POST /{version}/me/events/{id}/forward",
    "POST /{version}/me/calendar/events/{id}/forward",
    "POST /{version}/me/calendars/{calendar}/events/{id}/forward",
    "POST /{version}/me/drive/**",
    "POST /{version}/drives/**",
    "POST /{version}/shares/**",
    "POST /{version}/users/{user}/sendMail",
    "POST /{version}/users/{user}/messages/{id}/send",
    "POST /{version}/users/{user}/messages/{id}/reply",
    "POST /{version}/users/{user}/messages/{id}/replyAll",
    "POST /{version}/users/{user}/messages/{id}/forward",
    "POST /{version}/users/{user}/mailFolders/**",
    "PATCH /{version}/users/{user}/mailFolders/{folder}/messageRules/{id}",
    "PATCH /{version}/users/{user}/mailboxSettings",
    "POST /{version}/users/{user}/events/{id}/forward",
    "POST /{version}/users/{user}/calendar/events/{id}/forward",
    "POST /{version}/users/{user}/calendars/{calendar}/events/{id}/forward",
    "POST /{version}/users/{user}/drive/**",
];

/// **Microsoft, through Graph** (step 13b3): a personal account's Outlook.com
/// mail and calendar, contacts, OneDrive and To Do. Signed in to on
/// Microsoft's own page with a code, on the install operator's app, never
/// pasted. Personal accounts only (`consumers`): a work or school account's
/// admin must consent to mail and calendar for it (the design's "OAuth
/// without a callback").
fn microsoft() -> Entry {
    Entry {
        description: Description {
            id: id("microsoft"),
            name: "Microsoft".into(),
            about:
                "Your Outlook.com mail and calendar, contacts, OneDrive files and To Do, through \
                    Microsoft Graph."
                    .into(),
            kind: Kind::WebApi,
            engine: Engine::DeviceGrant,
            // The refresh token goes to the token endpoint, so its host is
            // one of the connection's.
            hosts: vec![
                host("graph.microsoft.com"),
                host("login.microsoftonline.com"),
            ],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["MICROSOFT_GRAPH_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("graph.microsoft.com")),
                path: "/v1.0/me".into(),
                query: None,
                name_at: Some("/userPrincipalName".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(MICROSOFT_ALWAYS_ASK),
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://account.live.com/consent/Manage".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-01: Microsoft's API terms (October 2025) allow Graph for what \
                 each person grants, with the least permissions (3.b.5). Whoever registers the app \
                 accepts them, keeps a privacy statement linking to account.live.com/consent/Manage \
                 (5.d-e), and resells nothing (3.b.14)."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://microsoft.com/devicelogin".into(),
        key_how: "Sign in with your Microsoft account on its own page, and type the code Setup \
                  shows. Personal accounts only: a work or school account needs its admin."
            .into(),
        asks_private_host: false,
        always: vec![],
        changes_freely: false,
        code: None,
        device: Some(DeviceSignIn {
            device_endpoint: "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode"
                .into(),
            token_endpoint: "https://login.microsoftonline.com/consumers/oauth2/v2.0/token".into(),
            // **The operator's app** (question 6), in `[ponto.client_ids]`,
            // until the project's is verified.
            client_id: None,
            // The least that does what agents are for (the terms' 3.b.5),
            // and `offline_access` for the refresh token.
            scopes: [
                "offline_access",
                "User.Read",
                "Mail.ReadWrite",
                "Mail.Send",
                "Calendars.ReadWrite",
                "Contacts.Read",
                "Files.ReadWrite",
                "Tasks.ReadWrite",
            ]
            .map(String::from)
            .to_vec(),
            verify_hosts: vec![host("microsoft.com"), host("www.microsoft.com")],
            revoke: Revoke::Page("https://account.live.com/consent/Manage".into()),
            register: Some(Register {
                page: "https://entra.microsoft.com/".into(),
                steps: [
                    "Sign in with the Microsoft account that will own the app, then open App \
                     registrations and choose New registration.",
                    "Name it vilago, and for who can use it pick Personal Microsoft accounts \
                     only. Leave the redirect empty.",
                    "Under Authentication, turn on Allow public client flows. Make no client \
                     secret: the app needs none.",
                    "Under API permissions, add Microsoft Graph's delegated permissions \
                     offline_access, User.Read, Mail.ReadWrite, Mail.Send, Calendars.ReadWrite, \
                     Contacts.Read, Files.ReadWrite and Tasks.ReadWrite.",
                    "Copy its Application (client) ID into config.toml as microsoft under \
                     [ponto.client_ids]. Setup offers Sign in with Microsoft from then on.",
                    "Microsoft's API terms ask whoever registers the app to keep a privacy \
                     statement for the people who use it, linking to \
                     account.live.com/consent/Manage.",
                ]
                .map(String::from)
                .to_vec(),
            }),
        }),
        pastes: false,
        others_writing: routes(MICROSOFT_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: true,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **What a GitHub token always asks about** (D4; deploy's nit on #1356),
/// though it changes freely: what hands the account to somebody else or
/// outlives the turn, and what can't be taken back; and a branch's settings
/// and rulesets (deploy's N4 on #1364), each a security setting a free change
/// shouldn't loosen. **One list for the install's own token
/// (`vilago::proxy`) and a person's own GitHub** (#1517 S5; the architecture
/// review's P2): two copies had drifted, and a person's asked on neither an
/// organization's rulesets nor a branch whose name has a slash.
pub const GITHUB_ALWAYS_ASK: &[&str] = &[
    // Deploy keys, and the account's own keys and tokens.
    "POST /repos/{owner}/{repo}/keys",
    "POST /user/keys",
    "POST /user/gpg_keys",
    "POST /user/ssh_signing_keys",
    "POST /authorizations",
    // Webhooks.
    "POST /repos/{owner}/{repo}/hooks",
    "PATCH /repos/{owner}/{repo}/hooks/{id}",
    "POST /orgs/{org}/hooks",
    "PATCH /orgs/{org}/hooks/{id}",
    // Collaborators and members.
    "PUT /repos/{owner}/{repo}/collaborators/{user}",
    "PUT /orgs/{org}/memberships/{user}",
    "POST /orgs/{org}/invitations",
    "PUT /orgs/{org}/teams/{team}/memberships/{user}",
    // Share links, and a repository's settings, its visibility among them.
    "POST /gists",
    "PATCH /repos/{owner}/{repo}",
    // A repository given away or deleted.
    "POST /repos/{owner}/{repo}/transfer",
    "DELETE /repos/{owner}/{repo}",
    // A branch's settings -- its protection, its name -- and rulesets, a
    // repository's and an organization's. `**`, not `{branch}`: a branch's
    // name can have a slash in it, sent unescaped, and `**` matches none.
    "PUT /repos/{owner}/{repo}/branches/**",
    "POST /repos/{owner}/{repo}/branches/**",
    "PATCH /repos/{owner}/{repo}/branches/**",
    "DELETE /repos/{owner}/{repo}/branches/**",
    "POST /repos/{owner}/{repo}/rulesets/**",
    "PUT /repos/{owner}/{repo}/rulesets/**",
    "DELETE /repos/{owner}/{repo}/rulesets/**",
    "POST /orgs/{org}/rulesets/**",
    "PUT /orgs/{org}/rulesets/**",
    "DELETE /orgs/{org}/rulesets/**",
];

/// **What any GitHub token always asks about in CI** (Yuki, 2026-11-02:
/// "Always ask for both"): a secret or a variable set, and a run started.
/// A run has the repository's secrets, so either can carry them out. The
/// catalog's GitHub and the install's own token (`vilago::proxy`) both
/// ask about these, the token though it changes freely.
pub const GITHUB_CI_ALWAYS_ASK: &[&str] = &[
    // Secrets: Actions', an environment's, an organization's and which
    // repositories it reaches, Dependabot's and Codespaces'.
    "PUT /repos/{owner}/{repo}/actions/secrets/{name}",
    "PUT /repos/{owner}/{repo}/environments/{env}/secrets/{name}",
    "PUT /orgs/{org}/actions/secrets/{name}",
    "PUT /orgs/{org}/actions/secrets/{name}/repositories/**",
    "PUT /repos/{owner}/{repo}/dependabot/secrets/{name}",
    "PUT /orgs/{org}/dependabot/secrets/{name}",
    "PUT /orgs/{org}/dependabot/secrets/{name}/repositories/**",
    "PUT /repos/{owner}/{repo}/codespaces/secrets/{name}",
    "PUT /orgs/{org}/codespaces/secrets/{name}",
    "PUT /user/codespaces/secrets/{name}",
    // Variables: a repository's, an environment's, an organization's.
    "POST /repos/{owner}/{repo}/actions/variables",
    "PATCH /repos/{owner}/{repo}/actions/variables/{name}",
    "POST /repos/{owner}/{repo}/environments/{env}/variables",
    "PATCH /repos/{owner}/{repo}/environments/{env}/variables/{name}",
    "POST /orgs/{org}/actions/variables",
    "PATCH /orgs/{org}/actions/variables/{name}",
    "PUT /orgs/{org}/actions/variables/{name}/repositories/**",
    // Runs started: a workflow or a repository dispatched, a run or a job
    // run again, a fork's run or a deployment approved, checks asked again.
    "POST /repos/{owner}/{repo}/actions/workflows/{id}/dispatches",
    "POST /repos/{owner}/{repo}/dispatches",
    "POST /repos/{owner}/{repo}/actions/runs/{run}/rerun",
    "POST /repos/{owner}/{repo}/actions/runs/{run}/rerun-failed-jobs",
    "POST /repos/{owner}/{repo}/actions/jobs/{job}/rerun",
    "POST /repos/{owner}/{repo}/actions/runs/{run}/approve",
    "POST /repos/{owner}/{repo}/actions/runs/{run}/pending_deployments",
    "POST /repos/{owner}/{repo}/check-suites/{suite}/rerequest",
    "POST /repos/{owner}/{repo}/check-runs/{run}/rerequest",
    // **And by other means** (j2's note 2 on #1425): a runner registered
    // gets every job, secrets and all; the Actions settings widen what a
    // run's own token may do; and a workflow written through the API runs
    // with the secrets.
    "POST /repos/{owner}/{repo}/actions/runners/registration-token",
    "POST /repos/{owner}/{repo}/actions/runners/generate-jitconfig",
    "POST /orgs/{org}/actions/runners/registration-token",
    "POST /orgs/{org}/actions/runners/generate-jitconfig",
    "POST /enterprises/{enterprise}/actions/runners/registration-token",
    "POST /enterprises/{enterprise}/actions/runners/generate-jitconfig",
    "PUT /repos/{owner}/{repo}/actions/permissions/**",
    "PUT /orgs/{org}/actions/permissions/**",
    "PUT /repos/{owner}/{repo}/contents/.github/**",
];

/// **What GitHub always asks about through GraphQL** (deploy's G1 on #1364),
/// by mutation field, from GitHub's schema: the same kinds of thing as
/// [`GITHUB_ALWAYS_ASK`]. `gh`'s own, such as `createPullRequest`,
/// `mergePullRequest` and `addComment`, stay free. The install's own token
/// (`vilago::proxy`) asks about these too.
pub const GITHUB_GRAPHQL_ALWAYS_ASK: &[&str] = &[
    // A repository's settings, access, archiving and migration away.
    "GRAPHQL updateRepository",
    "GRAPHQL archiveRepository",
    "GRAPHQL unarchiveRepository",
    "GRAPHQL updateTeamsRepository",
    "GRAPHQL removeOutsideCollaborator",
    "GRAPHQL updateRepositoryWebCommitSignoffSetting",
    "GRAPHQL startRepositoryMigration",
    "GRAPHQL startOrganizationMigration",
    "GRAPHQL transferEnterpriseOrganization",
    // Branch protection and rulesets.
    "GRAPHQL createBranchProtectionRule",
    "GRAPHQL updateBranchProtectionRule",
    "GRAPHQL deleteBranchProtectionRule",
    "GRAPHQL createRepositoryRuleset",
    "GRAPHQL updateRepositoryRuleset",
    "GRAPHQL deleteRepositoryRuleset",
    // Members, admins and invitations.
    "GRAPHQL inviteEnterpriseAdmin",
    "GRAPHQL inviteEnterpriseMember",
    "GRAPHQL addEnterpriseOrganizationMember",
    "GRAPHQL updateEnterpriseAdministratorRole",
    "GRAPHQL updateEnterpriseOwnerOrganizationRole",
    "GRAPHQL grantMigratorRole",
    "GRAPHQL grantEnterpriseOrganizationsMigratorRole",
    // Keys, sign-in, two-factor and the IP allow list.
    "GRAPHQL updateEnterpriseDeployKeySetting",
    "GRAPHQL setEnterpriseIdentityProvider",
    "GRAPHQL removeEnterpriseIdentityProvider",
    "GRAPHQL regenerateEnterpriseIdentityProviderRecoveryCodes",
    "GRAPHQL updateEnterpriseTwoFactorAuthenticationRequiredSetting",
    "GRAPHQL updateEnterpriseTwoFactorAuthenticationDisallowedMethodsSetting",
    "GRAPHQL createIpAllowListEntry",
    "GRAPHQL updateIpAllowListEntry",
    "GRAPHQL deleteIpAllowListEntry",
    "GRAPHQL updateIpAllowListEnabledSetting",
    "GRAPHQL updateIpAllowListForInstalledAppsEnabledSetting",
    "GRAPHQL updateIpAllowListUserLevelEnforcementEnabledSetting",
    // CI's runs started (Yuki, 2026-11-02), as [`GITHUB_CI_ALWAYS_ASK`]'s.
    "GRAPHQL rerequestCheckSuite",
    "GRAPHQL approveDeployments",
];

/// **What a Todoist token always asks about** (read in Todoist's API v1
/// reference, 2026-10-31): its sync endpoint, which shares projects, removes
/// collaborators, invites workspace members and changes the account's email
/// and password among its commands; a token minted or revoked; and OAuth
/// app credentials registered.
const TODOIST_ALWAYS_ASK: &[&str] = &[
    "POST /api/v1/sync",
    "POST /api/v1/access_tokens/migrate_personal_token",
    "DELETE /api/v1/access_tokens",
    "POST /api/v1/revoke",
    "POST /oauth/register",
];

/// **What a Home Assistant token always asks about**: its configuration --
/// automations, scripts, scenes, integrations -- which outlives the turn and
/// can send its data anywhere. Home Assistant's documented REST API mints no
/// token and adds no user or webhook (read 2026-10-31); these routes are its
/// frontend's.
const HOME_ASSISTANT_ALWAYS_ASK: &[&str] = &["POST /api/config/**", "DELETE /api/config/**"];

/// **GitHub's others' writing**: issues and pull requests with their
/// comments and reviews, discussions, releases, notifications, gists and
/// search -- in REST, and by the GraphQL fields `gh` asks for them with.
const GITHUB_OTHERS_WRITING: &[&str] = &[
    "GET /repos/{owner}/{repo}/issues/**",
    "GET /repos/{owner}/{repo}/pulls/**",
    "GET /repos/{owner}/{repo}/comments/**",
    "GET /repos/{owner}/{repo}/commits/{sha}/comments",
    "GET /repos/{owner}/{repo}/discussions/**",
    "GET /repos/{owner}/{repo}/releases/**",
    "GET /repos/{owner}/{repo}/notifications",
    "GET /notifications/**",
    "GET /issues",
    "GET /user/issues",
    "GET /orgs/{org}/issues",
    "GET /gists/**",
    "GET /search/**",
    "GRAPHQL issue",
    "GRAPHQL issues",
    "GRAPHQL pullRequest",
    "GRAPHQL pullRequests",
    "GRAPHQL comments",
    "GRAPHQL reviews",
    "GRAPHQL discussion",
    "GRAPHQL discussions",
    "GRAPHQL release",
    "GRAPHQL releases",
    "GRAPHQL gist",
    "GRAPHQL gists",
    "GRAPHQL search",
];

/// **Microsoft's others' writing**: mail, and calendar events (an
/// invitation is someone else's words), by the person's own address and by
/// any user's.
const MICROSOFT_OTHERS_WRITING: &[&str] = &[
    "GET /{version}/me/messages/**",
    "GET /{version}/me/mailFolders/**",
    "GET /{version}/me/events/**",
    "GET /{version}/me/calendar/**",
    "GET /{version}/me/calendars/**",
    "GET /{version}/me/calendarView/**",
    "GET /{version}/users/{user}/messages/**",
    "GET /{version}/users/{user}/mailFolders/**",
    "GET /{version}/users/{user}/events/**",
    "GET /{version}/users/{user}/calendar/**",
    "GET /{version}/users/{user}/calendars/**",
    "GET /{version}/users/{user}/calendarView/**",
];

/// **Linear's others' writing**, by the GraphQL fields that return issues,
/// comments and documents.
const LINEAR_OTHERS_WRITING: &[&str] = &[
    "GRAPHQL issue",
    "GRAPHQL issues",
    "GRAPHQL issueSearch",
    "GRAPHQL searchIssues",
    "GRAPHQL comment",
    "GRAPHQL comments",
    "GRAPHQL document",
    "GRAPHQL documents",
];

/// **Todoist's others' writing**: comments, which a shared project's
/// collaborators write.
const TODOIST_OTHERS_WRITING: &[&str] = &["GET /api/v1/comments/**"];

fn routes(r: &[&str]) -> Vec<String> {
    r.iter().map(|r| r.to_string()).collect()
}

/// **Each of a repository's routes, by its id as well** (j2's note 1 on
/// #1425): GitHub takes `/repositories/{id}/…` for `/repos/{owner}/{repo}/…`,
/// so a list that only tightens -- what always asks, what reads others'
/// writing -- holds for both forms. Every route is kept; a repository's is
/// followed by its other form. The catalog's GitHub and the install's own
/// token (`vilago::proxy`) both read their lists through this.
pub fn with_repository_ids(r: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for route in r {
        let other = route.split_once(' ').and_then(|(method, path)| {
            let id = if path == "/repos/{owner}/{repo}" {
                Some(String::new())
            } else {
                path.strip_prefix("/repos/{owner}/{repo}")
                    .filter(|t| t.starts_with('/'))
                    .map(str::to_string)
            }?;
            Some(format!("{method} /repositories/{{id}}{id}"))
        });
        for r in std::iter::once(route.to_string()).chain(other) {
            if !out.contains(&r) {
                out.push(r);
            }
        }
    }
    out
}

fn id(s: &str) -> Id {
    Id::parse(s).expect("a catalog id is an id")
}

fn host(s: &str) -> Host {
    Host::parse(s).expect("a catalog host is a host")
}

fn bearer() -> Placement {
    Placement::Header {
        name: "Authorization".into(),
        template: "Bearer {}".into(),
    }
}

fn github() -> Entry {
    Entry {
        description: Description {
            id: id("github"),
            name: "GitHub".into(),
            about: "Your repositories, issues and pull requests, with gh, git and GitHub's API."
                .into(),
            kind: Kind::Cli {
                install: "aqua:cli/cli".into(),
            },
            engine: Engine::Token,
            // As the install's token has them (j2's N1 on #1360): uploads
            // for `gh release upload`, raw for a private repo's files.
            hosts: vec![
                host("api.github.com"),
                host("github.com"),
                host("uploads.github.com"),
                host("raw.githubusercontent.com"),
            ],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["GH_TOKEN".into(), "GITHUB_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.github.com")),
                path: "/user".into(),
                query: None,
                name_at: Some("/login".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: with_repository_ids(GITHUB_ALWAYS_ASK)
                .into_iter()
                .chain(with_repository_ids(GITHUB_CI_ALWAYS_ASK))
                .chain(routes(GITHUB_GRAPHQL_ALWAYS_ASK))
                .collect(),
            // **git's fetch is a read** (j9, 2026-10-31): clone, fetch and
            // pull POST to `git-upload-pack`, which only sends a pack back,
            // so "ask before changes" doesn't hold every fetch. A push's
            // `git-receive-pack` stays a change. `{repo}` is one segment,
            // `.git` and all.
            reads: routes(&["POST /{owner}/{repo}/git-upload-pack"]),
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://github.com/settings/personal-access-tokens".into(),
            )),
            // git sends the token as Basic's password; gh and scripts send
            // it in the header, whatever word comes before it.
            also: vec![Placement::Basic {
                username: "x".into(),
                password: "{}".into(),
            }],
            // **gh reads through GraphQL** (`gh pr list`): a query there is a
            // read, and a mutation a change.
            graphql: Some("/graphql".into()),
            terms: Terms::Checked(
                "Checked 2026-10-31: GitHub's terms (27 April 2026) let you use your own token \
                 in tools that act for you. It's for one person, and isn't shared to get past \
                 rate limits."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://github.com/settings/personal-access-tokens/new".into(),
        key_how: "Make a fine-grained token for the repositories agents may use, with Issues and \
                  Pull requests set to Read and write, and Contents too if they push. Pick an \
                  expiry: when it runs out, replace the key here."
            .into(),
        always: routes(&[
            "POST /repos/{owner}/{repo}/issues",
            "PATCH /repos/{owner}/{repo}/issues/{number}",
            "POST /repos/{owner}/{repo}/issues/{number}/comments",
            "POST /repos/{owner}/{repo}/pulls",
            "PATCH /repos/{owner}/{repo}/pulls/{number}",
            "POST /repos/{owner}/{repo}/pulls/{number}/reviews",
            "POST /{owner}/{repo}/git-receive-pack",
        ]),
        asks_private_host: false,
        changes_freely: true,
        // **GitHub's device flow**, on the project's OAuth app (question 6),
        // with "Expire user access tokens" on, so it gives refresh tokens
        // (j9's answer, 2026-11-01). Its client id is Yuki's to register:
        // until it's here, GitHub is a pasted token only, unless an
        // install's operator names an app of their own.
        code: None,
        device: Some(DeviceSignIn {
            device_endpoint: "https://github.com/login/device/code".into(),
            token_endpoint: "https://github.com/login/oauth/access_token".into(),
            client_id: None,
            scopes: vec!["repo".into(), "read:org".into(), "read:user".into()],
            verify_hosts: vec![host("github.com")],
            revoke: Revoke::Page("https://github.com/settings/applications".into()),
            register: None,
        }),
        pastes: true,
        others_writing: with_repository_ids(GITHUB_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: true,
        // **And what bills while it runs or is held** (j2's 4 on #2054): a
        // codespace, made or started, a Copilot seat, a larger hosted
        // runner.
        money: routes(&["GRAPHQL createSponsorship", "GRAPHQL createSponsorships"])
            .into_iter()
            .chain(with_repository_ids(&[
                "POST /repos/{owner}/{repo}/codespaces",
                "POST /repos/{owner}/{repo}/pulls/{number}/codespaces",
            ]))
            .chain(routes(&[
                "POST /user/codespaces",
                "POST /user/codespaces/{codespace}/start",
                "POST /orgs/{org}/copilot/billing/selected_users",
                "POST /orgs/{org}/copilot/billing/selected_teams",
                "POST /orgs/{org}/actions/hosted-runners",
            ]))
            .collect(),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

fn linear() -> Entry {
    Entry {
        description: Description {
            id: id("linear"),
            name: "Linear".into(),
            about: "Your Linear issues, projects and comments, through Linear's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.linear.app")],
            private_host: None,
            // A personal key goes bare: `Bearer` is for OAuth tokens.
            placement: Placement::Header {
                name: "Authorization".into(),
                template: "{}".into(),
            },
            placeholder: Placeholder {
                env: vec!["LINEAR_API_KEY".into()],
                shape: Shape::Plain,
            },
            // GraphQL only: there is no GET to ask who signed in.
            test: Some(TestRequest {
                host: Some(host("api.linear.app")),
                path: "/graphql".into(),
                query: Some("{ viewer { name } }".into()),
                name_at: Some("/data/viewer/name".into()),
            }),
            rule: Rule::ReadAndChange,
            // **None it can mark yet**: Linear's API is GraphQL alone, and an
            // always-ask form for mutations is G1's on #1364.
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://linear.app/settings/account/security".into(),
            )),
            also: vec![],
            graphql: Some("/graphql".into()),
            terms: Terms::Checked(
                "Checked 2026-10-31: Linear's acceptable use policy (9 June 2026) allows \
                 automated use of its published API within its rate limits."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://linear.app/settings/account/security".into(),
        key_how: "Under Personal API keys, make a new key with Read and Write, limited to the \
                  teams agents may use. If you aren't Linear's admin, they may need to allow \
                  member keys first."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: false,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(LINEAR_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: true,
        money: Vec::new(),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **GitLab's endpoints that always ask**: keys and tokens -- the
/// account's, a project's, a group's -- members, invitations and sharing,
/// webhooks, and what can't be taken back or makes a project someone
/// else's. A project's `{id}` may be its number or its escaped path
/// (`group%2Fproject`), which the way out reads both ways.
const GITLAB_ALWAYS_ASK: &[&str] = &[
    "POST /api/v4/user/keys",
    "POST /api/v4/user/gpg_keys",
    "POST /api/v4/user/personal_access_tokens",
    "POST /api/v4/personal_access_tokens/**",
    "POST /api/v4/projects/{id}/access_tokens/**",
    "POST /api/v4/groups/{id}/access_tokens/**",
    "POST /api/v4/projects/{id}/deploy_keys/**",
    "POST /api/v4/projects/{id}/deploy_tokens",
    "POST /api/v4/groups/{id}/deploy_tokens",
    "POST /api/v4/projects/{id}/members",
    "PUT /api/v4/projects/{id}/members/{user}",
    "POST /api/v4/groups/{id}/members",
    "PUT /api/v4/groups/{id}/members/{user}",
    "POST /api/v4/projects/{id}/invitations",
    "POST /api/v4/groups/{id}/invitations",
    "POST /api/v4/projects/{id}/share",
    "POST /api/v4/groups/{id}/share",
    "POST /api/v4/projects/{id}/hooks",
    "PUT /api/v4/projects/{id}/hooks/{hook}",
    "POST /api/v4/groups/{id}/hooks",
    "PUT /api/v4/groups/{id}/hooks/{hook}",
    "PUT /api/v4/projects/{id}/transfer",
    "DELETE /api/v4/projects/{id}",
    "DELETE /api/v4/groups/{id}",
    // **As GitHub's list has them** (j2's F1 on #1421): a project's or a
    // group's settings, its visibility among them; a snippet, GitLab's gist,
    // which can be shared by its link; and a protected branch made or
    // loosened, as well as removed.
    "PUT /api/v4/projects/{id}",
    "PUT /api/v4/groups/{id}",
    "POST /api/v4/snippets",
    "POST /api/v4/projects/{id}/snippets",
    "POST /api/v4/projects/{id}/protected_branches",
    "PATCH /api/v4/projects/{id}/protected_branches/{name}",
    "DELETE /api/v4/projects/{id}/protected_branches/{name}",
    // **CI's variables set, and its runs started** (Yuki, 2026-11-02:
    // "Always ask for both"): a pipeline has the project's variables, so
    // either can carry them out. A project's, a group's and the instance's
    // variables; a pipeline made, run again or triggered, or a trigger's
    // token made; a job run again or played; a schedule made, changed,
    // played, or its variables set; a merge request's pipeline. GraphQL
    // asks each time already: GitLab offers no "freely", and no yes for
    // the task or "always" on its GraphQL path.
    "POST /api/v4/projects/{id}/variables",
    "PUT /api/v4/projects/{id}/variables/{key}",
    "POST /api/v4/groups/{id}/variables",
    "PUT /api/v4/groups/{id}/variables/{key}",
    "POST /api/v4/admin/ci/variables",
    "PUT /api/v4/admin/ci/variables/{key}",
    "POST /api/v4/projects/{id}/pipeline",
    "POST /api/v4/projects/{id}/pipelines/{pipeline}/retry",
    "POST /api/v4/projects/{id}/trigger/pipeline",
    "POST /api/v4/projects/{id}/triggers",
    "POST /api/v4/projects/{id}/jobs/{job}/retry",
    "POST /api/v4/projects/{id}/jobs/{job}/play",
    "POST /api/v4/projects/{id}/pipeline_schedules",
    "PUT /api/v4/projects/{id}/pipeline_schedules/{schedule}",
    "POST /api/v4/projects/{id}/pipeline_schedules/{schedule}/play",
    "POST /api/v4/projects/{id}/pipeline_schedules/{schedule}/variables",
    "PUT /api/v4/projects/{id}/pipeline_schedules/{schedule}/variables/{key}",
    "POST /api/v4/projects/{id}/merge_requests/{iid}/pipelines",
    // **And by other means** (j2's note 2 on #1425): a runner made,
    // registered or let into a project gets its jobs, variables and all,
    // as does a registration token made again; a job token let into
    // another project; and the pipeline's own file written through the API.
    "POST /api/v4/user/runners",
    "POST /api/v4/runners",
    "POST /api/v4/runners/reset_registration_token",
    "POST /api/v4/projects/{id}/runners",
    "POST /api/v4/projects/{id}/runners/reset_registration_token",
    "POST /api/v4/groups/{id}/runners/reset_registration_token",
    "POST /api/v4/projects/{id}/job_token_scope/**",
    "PATCH /api/v4/projects/{id}/job_token_scope",
    "POST /api/v4/projects/{id}/repository/files/.gitlab-ci.yml",
    "PUT /api/v4/projects/{id}/repository/files/.gitlab-ci.yml",
];

/// **GitLab's reads that hand over its CI variables' values** (j2's note 3
/// on #1425), masked ones among them: changes, so each asks under the
/// person's rule. An agent that read one could send it out where a yes
/// already covers it, a comment say. A project's, a group's and the
/// instance's variables, a schedule's, a pipeline's; and through GraphQL,
/// a query naming `ciVariables` or `variables` anywhere.
const GITLAB_VARIABLE_READS: &[&str] = &[
    "GET /api/v4/projects/{id}/variables/**",
    "GET /api/v4/groups/{id}/variables/**",
    "GET /api/v4/admin/ci/variables/**",
    "GET /api/v4/projects/{id}/pipeline_schedules/{schedule}",
    "GET /api/v4/projects/{id}/pipelines/{pipeline}/variables",
    "GRAPHQL ciVariables",
    "GRAPHQL variables",
];

/// **GitLab's reads that hand over a token that changes things** (Yuki's
/// answer on t3844): changes, so the read itself asks under the person's
/// rule, as Cloudflare Pages' upload token would. A pipeline trigger
/// token, shown whole to whoever made it, starts pipelines with the
/// project's secrets; listed, one at a time, and through GraphQL's
/// `pipelineTriggers`. A token used on gitlab.com itself is ruled there
/// anyway; this catches the read before it's spent anywhere.
const GITLAB_TOKEN_READS: &[&str] = &[
    "GET /api/v4/projects/{id}/triggers",
    "GET /api/v4/projects/{id}/triggers/{trigger}",
    "GRAPHQL pipelineTriggers",
];

/// **GitLab's others' writing**: issues, merge requests and their notes
/// and discussions, snippets, releases, to-dos and search -- in REST, and
/// by the GraphQL fields that return them.
const GITLAB_OTHERS_WRITING: &[&str] = &[
    "GET /api/v4/projects/{id}/issues/**",
    "GET /api/v4/projects/{id}/merge_requests/**",
    "GET /api/v4/projects/{id}/snippets/**",
    "GET /api/v4/projects/{id}/releases/**",
    "GET /api/v4/projects/{id}/repository/commits/{sha}/comments",
    "GET /api/v4/projects/{id}/repository/commits/{sha}/discussions",
    "GET /api/v4/projects/{id}/search",
    "GET /api/v4/groups/{id}/issues",
    "GET /api/v4/groups/{id}/merge_requests",
    "GET /api/v4/groups/{id}/search",
    "GET /api/v4/issues",
    "GET /api/v4/merge_requests",
    "GET /api/v4/snippets/**",
    "GET /api/v4/todos",
    "GET /api/v4/search",
    "GRAPHQL issue",
    "GRAPHQL issues",
    "GRAPHQL mergeRequest",
    "GRAPHQL mergeRequests",
    "GRAPHQL notes",
    "GRAPHQL discussions",
    "GRAPHQL snippets",
    "GRAPHQL workItem",
    "GRAPHQL workItems",
];

/// **GitLab** (Yuki, 2026-11-01): signed in to through vilago's own app by
/// a code, or a pasted personal access token. Never handed to an agent:
/// its API Terms forbid sharing a token with a third party (1.3.2).
fn gitlab() -> Entry {
    Entry {
        description: Description {
            id: id("gitlab"),
            name: "GitLab".into(),
            about: "Your projects, issues and merge requests, with git and GitLab's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("gitlab.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["GITLAB_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("gitlab.com")),
                path: "/api/v4/user".into(),
                query: None,
                name_at: Some("/username".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(GITLAB_ALWAYS_ASK),
            // **git's fetch is a read**, as GitHub's is: a project at the
            // top of a group, or one group down.
            reads: routes(&[
                "POST /{group}/{project}/git-upload-pack",
                "POST /{group}/{subgroup}/{project}/git-upload-pack",
            ]),
            changes: routes(&[GITLAB_VARIABLE_READS, GITLAB_TOKEN_READS].concat()),
            groups: false,
            revoke: Some(Revoke::Page(
                "https://gitlab.com/-/user_settings/personal_access_tokens".into(),
            )),
            // glab sends a token as `PRIVATE-TOKEN`, git as Basic's password
            // (`oauth2` the user, as GitLab's sign-in token wants).
            also: vec![
                Placement::Header {
                    name: "PRIVATE-TOKEN".into(),
                    template: "{}".into(),
                },
                Placement::Basic {
                    username: "oauth2".into(),
                    password: "{}".into(),
                },
            ],
            // **A query there is a read, and a mutation a change.** No
            // mutation is marked as always asking yet, so "read and change
            // freely" isn't offered.
            graphql: Some("/api/graphql".into()),
            terms: Terms::Checked(
                "Checked 2026-11-01: GitLab's API Terms (27 Aug 2026) let others use an \
                 integration (1.1.2) and forbid sharing a token with a third party (1.3.2). Its \
                 sign-in shares none; a pasted token is its person's choice (Yuki, 2026-11-01)."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://gitlab.com/-/user_settings/personal_access_tokens".into(),
        key_how: "Add a personal access token with the api scope, or read_api if agents only \
                  read, and an expiry. When it runs out, replace the key here."
            .into(),
        always: routes(&[
            "POST /api/v4/projects/{id}/issues",
            "PUT /api/v4/projects/{id}/issues/{iid}",
            "POST /api/v4/projects/{id}/issues/{iid}/notes",
            "POST /api/v4/projects/{id}/merge_requests",
            "PUT /api/v4/projects/{id}/merge_requests/{iid}",
            "POST /api/v4/projects/{id}/merge_requests/{iid}/notes",
            "POST /{group}/{project}/git-receive-pack",
        ]),
        asks_private_host: false,
        changes_freely: false,
        // **GitLab's device grant**, on the project's application (question
        // 6): non-confidential, no secret. Its Application ID is Yuki's to
        // register; until it's here, GitLab is a pasted token only, unless an
        // install's operator names an app of their own.
        code: None,
        device: Some(DeviceSignIn {
            device_endpoint: "https://gitlab.com/oauth/authorize_device".into(),
            token_endpoint: "https://gitlab.com/oauth/token".into(),
            client_id: None,
            scopes: vec![
                "api".into(),
                "read_user".into(),
                "read_repository".into(),
                "write_repository".into(),
            ],
            verify_hosts: vec![host("gitlab.com")],
            revoke: Revoke::Page("https://gitlab.com/-/user_settings/applications".into()),
            register: None,
        }),
        pastes: true,
        others_writing: routes(GITLAB_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **What always asks at Atlassian** (D4; Jira's and Confluence's OpenAPI
/// files, 2026-11-03): each at the person's own site and through
/// `api.atlassian.com/ex/{jira|confluence}/{cloud}`, where a scoped token
/// must go. Minting its tokens is the web's alone.
const ATLASSIAN_ALWAYS_ASK: &[&str] = &[
    // **Jira**: users and groups, roles and permission schemes, issue
    // security; webhooks; apps; filters and dashboards shared; a project
    // made, changed, archived or deleted; the site's settings.
    "POST /rest/api/3/user",
    "POST /ex/jira/{cloud}/rest/api/3/user",
    "DELETE /rest/api/3/user",
    "DELETE /ex/jira/{cloud}/rest/api/3/user",
    "POST /rest/api/3/group",
    "POST /ex/jira/{cloud}/rest/api/3/group",
    "DELETE /rest/api/3/group",
    "DELETE /ex/jira/{cloud}/rest/api/3/group",
    "POST /rest/api/3/group/user",
    "POST /ex/jira/{cloud}/rest/api/3/group/user",
    "DELETE /rest/api/3/group/user",
    "DELETE /ex/jira/{cloud}/rest/api/3/group/user",
    "POST /rest/api/3/role",
    "POST /ex/jira/{cloud}/rest/api/3/role",
    "PUT /rest/api/3/role/{id}",
    "PUT /ex/jira/{cloud}/rest/api/3/role/{id}",
    "DELETE /rest/api/3/role/{id}",
    "DELETE /ex/jira/{cloud}/rest/api/3/role/{id}",
    "POST /rest/api/3/role/{id}/actors",
    "POST /ex/jira/{cloud}/rest/api/3/role/{id}/actors",
    "DELETE /rest/api/3/role/{id}/actors",
    "DELETE /ex/jira/{cloud}/rest/api/3/role/{id}/actors",
    "POST /rest/api/3/project/{project}/role/{id}",
    "POST /ex/jira/{cloud}/rest/api/3/project/{project}/role/{id}",
    "PUT /rest/api/3/project/{project}/role/{id}",
    "PUT /ex/jira/{cloud}/rest/api/3/project/{project}/role/{id}",
    "DELETE /rest/api/3/project/{project}/role/{id}",
    "DELETE /ex/jira/{cloud}/rest/api/3/project/{project}/role/{id}",
    "POST /rest/api/3/permissionscheme",
    "POST /ex/jira/{cloud}/rest/api/3/permissionscheme",
    "PUT /rest/api/3/permissionscheme/{id}",
    "PUT /ex/jira/{cloud}/rest/api/3/permissionscheme/{id}",
    "DELETE /rest/api/3/permissionscheme/{id}",
    "DELETE /ex/jira/{cloud}/rest/api/3/permissionscheme/{id}",
    "POST /rest/api/3/permissionscheme/{id}/permission",
    "POST /ex/jira/{cloud}/rest/api/3/permissionscheme/{id}/permission",
    "DELETE /rest/api/3/permissionscheme/{id}/permission/{permission}",
    "DELETE /ex/jira/{cloud}/rest/api/3/permissionscheme/{id}/permission/{permission}",
    "PUT /rest/api/3/project/{project}/permissionscheme",
    "PUT /ex/jira/{cloud}/rest/api/3/project/{project}/permissionscheme",
    "POST /rest/api/3/issuesecurityschemes/**",
    "POST /ex/jira/{cloud}/rest/api/3/issuesecurityschemes/**",
    "PUT /rest/api/3/issuesecurityschemes/**",
    "PUT /ex/jira/{cloud}/rest/api/3/issuesecurityschemes/**",
    "DELETE /rest/api/3/issuesecurityschemes/**",
    "DELETE /ex/jira/{cloud}/rest/api/3/issuesecurityschemes/**",
    "POST /rest/api/3/webhook",
    "POST /ex/jira/{cloud}/rest/api/3/webhook",
    "PUT /rest/api/3/webhook/refresh",
    "PUT /ex/jira/{cloud}/rest/api/3/webhook/refresh",
    "DELETE /rest/api/3/webhook",
    "DELETE /ex/jira/{cloud}/rest/api/3/webhook",
    "POST /rest/webhooks/1.0/webhook",
    "POST /ex/jira/{cloud}/rest/webhooks/1.0/webhook",
    "PUT /rest/webhooks/1.0/webhook/{id}",
    "PUT /ex/jira/{cloud}/rest/webhooks/1.0/webhook/{id}",
    "DELETE /rest/webhooks/1.0/webhook/{id}",
    "DELETE /ex/jira/{cloud}/rest/webhooks/1.0/webhook/{id}",
    "POST /rest/atlassian-connect/1/app/module/dynamic",
    "POST /ex/jira/{cloud}/rest/atlassian-connect/1/app/module/dynamic",
    "DELETE /rest/atlassian-connect/1/app/module/dynamic",
    "DELETE /ex/jira/{cloud}/rest/atlassian-connect/1/app/module/dynamic",
    "PUT /rest/atlassian-connect/1/addons/{addon}/properties/{key}",
    "PUT /ex/jira/{cloud}/rest/atlassian-connect/1/addons/{addon}/properties/{key}",
    "PUT /rest/forge/1/app/properties/{key}",
    "PUT /ex/jira/{cloud}/rest/forge/1/app/properties/{key}",
    "POST /rest/api/3/filter/{id}/permission",
    "POST /ex/jira/{cloud}/rest/api/3/filter/{id}/permission",
    "PUT /rest/api/3/filter/defaultShareScope",
    "PUT /ex/jira/{cloud}/rest/api/3/filter/defaultShareScope",
    "PUT /rest/api/3/filter/{id}",
    "PUT /ex/jira/{cloud}/rest/api/3/filter/{id}",
    "PUT /rest/api/3/dashboard/{id}",
    "PUT /ex/jira/{cloud}/rest/api/3/dashboard/{id}",
    "PUT /rest/api/3/dashboard/bulk/edit",
    "PUT /ex/jira/{cloud}/rest/api/3/dashboard/bulk/edit",
    "POST /rest/api/3/project",
    "POST /ex/jira/{cloud}/rest/api/3/project",
    "PUT /rest/api/3/project/{project}",
    "PUT /ex/jira/{cloud}/rest/api/3/project/{project}",
    "PUT /rest/api/3/project/{project}/**",
    "PUT /ex/jira/{cloud}/rest/api/3/project/{project}/**",
    "DELETE /rest/api/3/project/{project}",
    "DELETE /ex/jira/{cloud}/rest/api/3/project/{project}",
    "POST /rest/api/3/project/{project}/delete",
    "POST /ex/jira/{cloud}/rest/api/3/project/{project}/delete",
    "POST /rest/api/3/project/{project}/archive",
    "POST /ex/jira/{cloud}/rest/api/3/project/{project}/archive",
    "PUT /rest/api/3/application-properties/{id}",
    "PUT /ex/jira/{cloud}/rest/api/3/application-properties/{id}",
    "PUT /rest/api/3/configuration/**",
    "PUT /ex/jira/{cloud}/rest/api/3/configuration/**",
    // **Confluence**: site admin turned on; people invited, groups;
    // spaces' roles and permissions; pages' and posts' restrictions; apps;
    // a space or a page tree deleted, a page redacted; spaces' and the site's
    // settings.
    "POST /wiki/api/v2/admin-key",
    "POST /ex/confluence/{cloud}/wiki/api/v2/admin-key",
    "DELETE /wiki/api/v2/admin-key",
    "DELETE /ex/confluence/{cloud}/wiki/api/v2/admin-key",
    "POST /wiki/api/v2/user/access/invite-by-email",
    "POST /ex/confluence/{cloud}/wiki/api/v2/user/access/invite-by-email",
    "POST /wiki/rest/api/group",
    "POST /ex/confluence/{cloud}/wiki/rest/api/group",
    "DELETE /wiki/rest/api/group/by-id",
    "DELETE /ex/confluence/{cloud}/wiki/rest/api/group/by-id",
    "POST /wiki/rest/api/group/userByGroupId",
    "POST /ex/confluence/{cloud}/wiki/rest/api/group/userByGroupId",
    "DELETE /wiki/rest/api/group/userByGroupId",
    "DELETE /ex/confluence/{cloud}/wiki/rest/api/group/userByGroupId",
    "POST /wiki/api/v2/spaces/{space}/role-assignments",
    "POST /ex/confluence/{cloud}/wiki/api/v2/spaces/{space}/role-assignments",
    "POST /wiki/api/v2/space-roles",
    "POST /ex/confluence/{cloud}/wiki/api/v2/space-roles",
    "PUT /wiki/api/v2/space-roles/{id}",
    "PUT /ex/confluence/{cloud}/wiki/api/v2/space-roles/{id}",
    "DELETE /wiki/api/v2/space-roles/{id}",
    "DELETE /ex/confluence/{cloud}/wiki/api/v2/space-roles/{id}",
    "POST /wiki/api/v2/space-permissions/transition/**",
    "POST /ex/confluence/{cloud}/wiki/api/v2/space-permissions/transition/**",
    "POST /wiki/rest/api/space/{space}/permission",
    "POST /ex/confluence/{cloud}/wiki/rest/api/space/{space}/permission",
    "POST /wiki/rest/api/space/{space}/permission/**",
    "POST /ex/confluence/{cloud}/wiki/rest/api/space/{space}/permission/**",
    "DELETE /wiki/rest/api/space/{space}/permission/{id}",
    "DELETE /ex/confluence/{cloud}/wiki/rest/api/space/{space}/permission/{id}",
    "POST /wiki/api/v2/pages/{id}/permissions",
    "POST /ex/confluence/{cloud}/wiki/api/v2/pages/{id}/permissions",
    "PUT /wiki/api/v2/pages/{id}/permissions",
    "PUT /ex/confluence/{cloud}/wiki/api/v2/pages/{id}/permissions",
    "DELETE /wiki/api/v2/pages/{id}/permissions",
    "DELETE /ex/confluence/{cloud}/wiki/api/v2/pages/{id}/permissions",
    "POST /wiki/api/v2/blogposts/{id}/permissions",
    "POST /ex/confluence/{cloud}/wiki/api/v2/blogposts/{id}/permissions",
    "PUT /wiki/api/v2/blogposts/{id}/permissions",
    "PUT /ex/confluence/{cloud}/wiki/api/v2/blogposts/{id}/permissions",
    "DELETE /wiki/api/v2/blogposts/{id}/permissions",
    "DELETE /ex/confluence/{cloud}/wiki/api/v2/blogposts/{id}/permissions",
    "PUT /wiki/api/v2/pages/{id}/restriction-state",
    "PUT /ex/confluence/{cloud}/wiki/api/v2/pages/{id}/restriction-state",
    "PUT /wiki/api/v2/blogposts/{id}/restriction-state",
    "PUT /ex/confluence/{cloud}/wiki/api/v2/blogposts/{id}/restriction-state",
    "POST /wiki/rest/api/content/{id}/restriction",
    "POST /ex/confluence/{cloud}/wiki/rest/api/content/{id}/restriction",
    "PUT /wiki/rest/api/content/{id}/restriction",
    "PUT /ex/confluence/{cloud}/wiki/rest/api/content/{id}/restriction",
    "DELETE /wiki/rest/api/content/{id}/restriction",
    "DELETE /ex/confluence/{cloud}/wiki/rest/api/content/{id}/restriction",
    "POST /wiki/rest/api/content/{id}/restriction/**",
    "POST /ex/confluence/{cloud}/wiki/rest/api/content/{id}/restriction/**",
    "PUT /wiki/rest/api/content/{id}/restriction/**",
    "PUT /ex/confluence/{cloud}/wiki/rest/api/content/{id}/restriction/**",
    "DELETE /wiki/rest/api/content/{id}/restriction/**",
    "DELETE /ex/confluence/{cloud}/wiki/rest/api/content/{id}/restriction/**",
    "POST /wiki/rest/atlassian-connect/1/app/module/dynamic",
    "POST /ex/confluence/{cloud}/wiki/rest/atlassian-connect/1/app/module/dynamic",
    "DELETE /wiki/rest/atlassian-connect/1/app/module/dynamic",
    "DELETE /ex/confluence/{cloud}/wiki/rest/atlassian-connect/1/app/module/dynamic",
    "DELETE /wiki/rest/api/space/{space}",
    "DELETE /ex/confluence/{cloud}/wiki/rest/api/space/{space}",
    "DELETE /wiki/rest/api/content/{id}/pageTree",
    "DELETE /ex/confluence/{cloud}/wiki/rest/api/content/{id}/pageTree",
    "POST /wiki/api/v2/pages/{id}/redact",
    "POST /ex/confluence/{cloud}/wiki/api/v2/pages/{id}/redact",
    "PUT /wiki/rest/api/space/{space}",
    "PUT /ex/confluence/{cloud}/wiki/rest/api/space/{space}",
    "PUT /wiki/rest/api/space/{space}/settings",
    "PUT /ex/confluence/{cloud}/wiki/rest/api/space/{space}/settings",
    "PUT /wiki/rest/api/space/{space}/theme",
    "PUT /ex/confluence/{cloud}/wiki/rest/api/space/{space}/theme",
    "DELETE /wiki/rest/api/space/{space}/theme",
    "DELETE /ex/confluence/{cloud}/wiki/rest/api/space/{space}/theme",
    "PUT /wiki/rest/api/settings/lookandfeel",
    "PUT /ex/confluence/{cloud}/wiki/rest/api/settings/lookandfeel",
    "PUT /wiki/rest/api/audit/retention",
    "PUT /ex/confluence/{cloud}/wiki/rest/api/audit/retention",
];

/// **Atlassian's reads that may hand over secrets**: what apps keep in their
/// properties.
const ATLASSIAN_SECRET_READS: &[&str] = &[
    "GET /rest/atlassian-connect/1/addons/{addon}/properties/{key}",
    "GET /ex/jira/{cloud}/rest/atlassian-connect/1/addons/{addon}/properties/{key}",
    "GET /rest/forge/1/app/properties/**",
    "GET /ex/jira/{cloud}/rest/forge/1/app/properties/**",
    "GET /wiki/api/v2/app/properties/**",
    "GET /ex/confluence/{cloud}/wiki/api/v2/app/properties/**",
];

/// **Atlassian's reads that POST**: Jira's bulk fetches and its JQL search.
const ATLASSIAN_POST_READS: &[&str] = &[
    "POST /rest/api/3/issue/bulkfetch",
    "POST /ex/jira/{cloud}/rest/api/3/issue/bulkfetch",
    "POST /rest/api/3/comment/list",
    "POST /ex/jira/{cloud}/rest/api/3/comment/list",
    "POST /rest/api/3/worklog/list",
    "POST /ex/jira/{cloud}/rest/api/3/worklog/list",
    "POST /rest/api/3/search/jql",
    "POST /ex/jira/{cloud}/rest/api/3/search/jql",
];

/// **Atlassian's others' writing**: Jira's issues, their comments, worklogs
/// and attachments, and its search; Confluence's pages, blog posts,
/// comments, attachments and search.
const ATLASSIAN_OTHERS_WRITING: &[&str] = &[
    "GET /rest/api/3/issue/{issue}",
    "GET /ex/jira/{cloud}/rest/api/3/issue/{issue}",
    "POST /rest/api/3/issue/bulkfetch",
    "POST /ex/jira/{cloud}/rest/api/3/issue/bulkfetch",
    "GET /rest/api/3/issue/{issue}/changelog",
    "GET /ex/jira/{cloud}/rest/api/3/issue/{issue}/changelog",
    "GET /rest/api/3/attachment/content/{id}",
    "GET /ex/jira/{cloud}/rest/api/3/attachment/content/{id}",
    "GET /rest/api/3/issue/{issue}/comment",
    "GET /ex/jira/{cloud}/rest/api/3/issue/{issue}/comment",
    "GET /rest/api/3/issue/{issue}/comment/{id}",
    "GET /ex/jira/{cloud}/rest/api/3/issue/{issue}/comment/{id}",
    "POST /rest/api/3/comment/list",
    "POST /ex/jira/{cloud}/rest/api/3/comment/list",
    "GET /rest/api/3/issue/{issue}/worklog",
    "GET /ex/jira/{cloud}/rest/api/3/issue/{issue}/worklog",
    "GET /rest/api/3/issue/{issue}/worklog/{id}",
    "GET /ex/jira/{cloud}/rest/api/3/issue/{issue}/worklog/{id}",
    "POST /rest/api/3/worklog/list",
    "POST /ex/jira/{cloud}/rest/api/3/worklog/list",
    "GET /rest/api/3/search/jql",
    "GET /ex/jira/{cloud}/rest/api/3/search/jql",
    "POST /rest/api/3/search/jql",
    "POST /ex/jira/{cloud}/rest/api/3/search/jql",
    "GET /rest/api/3/search",
    "GET /ex/jira/{cloud}/rest/api/3/search",
    "GET /wiki/api/v2/pages",
    "GET /ex/confluence/{cloud}/wiki/api/v2/pages",
    "GET /wiki/api/v2/pages/**",
    "GET /ex/confluence/{cloud}/wiki/api/v2/pages/**",
    "GET /wiki/api/v2/spaces/{space}/pages",
    "GET /ex/confluence/{cloud}/wiki/api/v2/spaces/{space}/pages",
    "GET /wiki/api/v2/blogposts",
    "GET /ex/confluence/{cloud}/wiki/api/v2/blogposts",
    "GET /wiki/api/v2/blogposts/**",
    "GET /ex/confluence/{cloud}/wiki/api/v2/blogposts/**",
    "GET /wiki/api/v2/spaces/{space}/blogposts",
    "GET /ex/confluence/{cloud}/wiki/api/v2/spaces/{space}/blogposts",
    "GET /wiki/api/v2/footer-comments",
    "GET /ex/confluence/{cloud}/wiki/api/v2/footer-comments",
    "GET /wiki/api/v2/footer-comments/**",
    "GET /ex/confluence/{cloud}/wiki/api/v2/footer-comments/**",
    "GET /wiki/api/v2/inline-comments",
    "GET /ex/confluence/{cloud}/wiki/api/v2/inline-comments",
    "GET /wiki/api/v2/inline-comments/**",
    "GET /ex/confluence/{cloud}/wiki/api/v2/inline-comments/**",
    "GET /wiki/rest/api/search",
    "GET /ex/confluence/{cloud}/wiki/rest/api/search",
    "GET /wiki/rest/api/content/search",
    "GET /ex/confluence/{cloud}/wiki/rest/api/content/search",
    "GET /wiki/rest/api/content/{id}/child/attachment/{attachment}/download",
    "GET /ex/confluence/{cloud}/wiki/rest/api/content/{id}/child/attachment/{attachment}/download",
];

/// **What a person may always allow at Atlassian**: an issue made, edited,
/// commented on or moved on; a page made or edited, or commented on.
const ATLASSIAN_ALWAYS: &[&str] = &[
    "POST /rest/api/3/issue",
    "POST /ex/jira/{cloud}/rest/api/3/issue",
    "PUT /rest/api/3/issue/{issue}",
    "PUT /ex/jira/{cloud}/rest/api/3/issue/{issue}",
    "POST /rest/api/3/issue/{issue}/comment",
    "POST /ex/jira/{cloud}/rest/api/3/issue/{issue}/comment",
    "POST /rest/api/3/issue/{issue}/transitions",
    "POST /ex/jira/{cloud}/rest/api/3/issue/{issue}/transitions",
    "POST /wiki/api/v2/pages",
    "POST /ex/confluence/{cloud}/wiki/api/v2/pages",
    "PUT /wiki/api/v2/pages/{id}",
    "PUT /ex/confluence/{cloud}/wiki/api/v2/pages/{id}",
    "POST /wiki/api/v2/footer-comments",
    "POST /ex/confluence/{cloud}/wiki/api/v2/footer-comments",
];

/// **Atlassian: Jira and Confluence** (the core list, 2026-11-03): an API
/// token as Basic's password, with its person's email as the user name and
/// their own site, `{site}.atlassian.net`, which they fill in
/// ([`Asks`]). A scoped token goes through `api.atlassian.com` instead,
/// which is a host too. Never handed to an agent: Atlassian's Developer
/// Terms forbid sharing access keys with a third party (§2.1).
fn atlassian() -> Entry {
    Entry {
        description: Description {
            id: id("atlassian"),
            name: "Atlassian".into(),
            about: "Your Jira issues and Confluence pages, at your own Atlassian site.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.atlassian.com")],
            private_host: None,
            placement: Placement::Basic {
                username: super::USERNAME.into(),
                password: "{}".into(),
            },
            placeholder: Placeholder {
                env: vec!["JIRA_API_TOKEN".into(), "ATLASSIAN_API_TOKEN".into()],
                shape: Shape::Plain,
            },
            // **At the person's own site**, which `hosts_now` puts first.
            test: Some(TestRequest {
                host: None,
                path: "/rest/api/3/myself".into(),
                query: None,
                name_at: Some("/displayName".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(ATLASSIAN_ALWAYS_ASK),
            reads: routes(ATLASSIAN_POST_READS),
            changes: routes(ATLASSIAN_SECRET_READS),
            groups: false,
            revoke: Some(Revoke::Page(
                "https://id.atlassian.com/manage-profile/security/api-tokens".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Atlassian's Developer Terms (1 Dec 2025, §2.1) forbid sharing \
                 access keys with a third party, and its Customer Agreement (1 Oct 2026, §3.2) \
                 keeps credentials confidential. Automation is fine at a person's pace. Never \
                 handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Asks {
                username: Some(Ask {
                    label: "The email you sign in to Atlassian with".into(),
                    template: None,
                    env: vec!["ATLASSIAN_EMAIL".into()],
                    value: None,
                    ..Default::default()
                }),
                site: Some(Ask {
                    label: "Your Atlassian site".into(),
                    template: Some("{site}.atlassian.net".into()),
                    env: vec!["ATLASSIAN_SITE".into()],
                    value: None,
                    ..Default::default()
                }),
                value: None,
                host: None,
                region: None,
            },
        },
        key_page: "https://id.atlassian.com/manage-profile/security/api-tokens".into(),
        key_how: "Create an API token (the plain kind, not one with scopes, so it works at your own \
                  site), with an expiry. It acts as you, in Jira and Confluence both. When it runs \
                  out, replace the key here."
            .into(),
        always: routes(ATLASSIAN_ALWAYS),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(ATLASSIAN_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **What always asks at Bitbucket** (D4; Atlassian's OpenAPI, 2026-11-03),
/// on `api.bitbucket.org`. Minting its tokens is the web's alone.
const BITBUCKET_ALWAYS_ASK: &[&str] = &[
    // Keys: the account's SSH and GPG keys, deploy keys, Pipelines' own key
    // and known hosts, and runners, which take a repository's jobs.
    "POST /2.0/users/{user}/ssh-keys",
    "PUT /2.0/users/{user}/ssh-keys/{key}",
    "POST /2.0/users/{user}/gpg-keys",
    "POST /2.0/repositories/{workspace}/{repo}/deploy-keys",
    "PUT /2.0/repositories/{workspace}/{repo}/deploy-keys/{key}",
    "POST /2.0/workspaces/{workspace}/projects/{project}/deploy-keys",
    "PUT /2.0/repositories/{workspace}/{repo}/pipelines_config/ssh/key_pair",
    "POST /2.0/repositories/{workspace}/{repo}/pipelines_config/ssh/known_hosts",
    "PUT /2.0/repositories/{workspace}/{repo}/pipelines_config/ssh/known_hosts/{host}",
    "POST /2.0/repositories/{workspace}/{repo}/pipelines-config/runners",
    "PUT /2.0/repositories/{workspace}/{repo}/pipelines-config/runners/{runner}",
    "POST /2.0/workspaces/{workspace}/pipelines-config/runners",
    "PUT /2.0/workspaces/{workspace}/pipelines-config/runners/{runner}",
    // Who may: a repository's and a project's permissions, branch
    // restrictions, default reviewers.
    "PUT /2.0/repositories/{workspace}/{repo}/permissions-config/users/{user}",
    "PUT /2.0/repositories/{workspace}/{repo}/permissions-config/groups/{group}",
    "PUT /2.0/workspaces/{workspace}/projects/{project}/permissions-config/users/{user}",
    "PUT /2.0/workspaces/{workspace}/projects/{project}/permissions-config/groups/{group}",
    "POST /2.0/repositories/{workspace}/{repo}/branch-restrictions",
    "PUT /2.0/repositories/{workspace}/{repo}/branch-restrictions/{id}",
    "DELETE /2.0/repositories/{workspace}/{repo}/branch-restrictions/{id}",
    "PUT /2.0/repositories/{workspace}/{repo}/default-reviewers/{user}",
    "DELETE /2.0/repositories/{workspace}/{repo}/default-reviewers/{user}",
    // Webhooks.
    "POST /2.0/repositories/{workspace}/{repo}/hooks",
    "PUT /2.0/repositories/{workspace}/{repo}/hooks/{uid}",
    "POST /2.0/workspaces/{workspace}/hooks",
    "PUT /2.0/workspaces/{workspace}/hooks/{uid}",
    // Settings, visibility among them, and what can't be taken back.
    "PUT /2.0/repositories/{workspace}/{repo}",
    "DELETE /2.0/repositories/{workspace}/{repo}",
    "PUT /2.0/workspaces/{workspace}/projects/{project}",
    "DELETE /2.0/workspaces/{workspace}/projects/{project}",
    "PUT /2.0/repositories/{workspace}/{repo}/override-settings",
    "PUT /2.0/repositories/{workspace}/{repo}/branching-model/settings",
    // **CI's variables set, and its runs started** (Yuki, 2026-11-02: "Always
    // ask for both"): a repository's, a deployment environment's and a
    // workspace's variables, and the old team and user ones; a pipeline run,
    // a schedule, Pipelines' settings, an environment; and a commit through
    // the API, whose files are named in its body, so it can write
    // bitbucket-pipelines.yml.
    "POST /2.0/repositories/{workspace}/{repo}/pipelines_config/variables",
    "PUT /2.0/repositories/{workspace}/{repo}/pipelines_config/variables/{variable}",
    "POST /2.0/repositories/{workspace}/{repo}/deployments_config/environments/{environment}/variables",
    "PUT /2.0/repositories/{workspace}/{repo}/deployments_config/environments/{environment}/variables/{variable}",
    "POST /2.0/workspaces/{workspace}/pipelines-config/variables",
    "PUT /2.0/workspaces/{workspace}/pipelines-config/variables/{variable}",
    "POST /2.0/teams/{team}/pipelines_config/variables",
    "PUT /2.0/teams/{team}/pipelines_config/variables/{variable}",
    "POST /2.0/users/{user}/pipelines_config/variables",
    "PUT /2.0/users/{user}/pipelines_config/variables/{variable}",
    "POST /2.0/repositories/{workspace}/{repo}/pipelines",
    "POST /2.0/repositories/{workspace}/{repo}/pipelines_config/schedules",
    "PUT /2.0/repositories/{workspace}/{repo}/pipelines_config/schedules/{schedule}",
    "PUT /2.0/repositories/{workspace}/{repo}/pipelines_config",
    "POST /2.0/repositories/{workspace}/{repo}/environments",
    "POST /2.0/repositories/{workspace}/{repo}/environments/{environment}/changes",
    "POST /2.0/repositories/{workspace}/{repo}/src",
];

/// **Bitbucket's reads that hand over its Pipelines variables' values**,
/// those not secured: changes, so each asks under the person's rule, as
/// GitLab's do.
const BITBUCKET_SECRET_READS: &[&str] = &[
    "GET /2.0/repositories/{workspace}/{repo}/pipelines_config/variables",
    "GET /2.0/repositories/{workspace}/{repo}/pipelines_config/variables/{variable}",
    "GET /2.0/repositories/{workspace}/{repo}/deployments_config/environments/{environment}/variables",
    "GET /2.0/workspaces/{workspace}/pipelines-config/variables",
    "GET /2.0/workspaces/{workspace}/pipelines-config/variables/{variable}",
    "GET /2.0/teams/{team}/pipelines_config/variables",
    "GET /2.0/teams/{team}/pipelines_config/variables/{variable}",
    "GET /2.0/users/{user}/pipelines_config/variables",
    "GET /2.0/users/{user}/pipelines_config/variables/{variable}",
];

/// **Bitbucket's others' writing**: pull requests and their comments, tasks
/// and activity, commits and their comments, snippets' comments. Its issues
/// were removed on 2026-08-20.
const BITBUCKET_OTHERS_WRITING: &[&str] = &[
    "GET /2.0/repositories/{workspace}/{repo}/pullrequests",
    "GET /2.0/repositories/{workspace}/{repo}/pullrequests/**",
    "GET /2.0/workspaces/{workspace}/pullrequests/{user}",
    "GET /2.0/repositories/{workspace}/{repo}/commits",
    "GET /2.0/repositories/{workspace}/{repo}/commit/{commit}",
    "GET /2.0/repositories/{workspace}/{repo}/commit/{commit}/comments",
    "GET /2.0/repositories/{workspace}/{repo}/commit/{commit}/comments/{comment}",
    "GET /2.0/snippets/{workspace}/{id}/comments",
    "GET /2.0/snippets/{workspace}/{id}/comments/{comment}",
];

/// **What always asks at Cloudflare** (D4; its API reference, 2026-11-03).
/// R2's keys are API tokens, so the tokens' routes cover them.
const CLOUDFLARE_ALWAYS_ASK: &[&str] = &[
    // Tokens, the user's and an account's: made, changed or rolled.
    "POST /client/v4/user/tokens",
    "PUT /client/v4/user/tokens/{token}",
    "PUT /client/v4/user/tokens/{token}/value",
    "POST /client/v4/accounts/{account}/tokens",
    "PUT /client/v4/accounts/{account}/tokens/{token}",
    "PUT /client/v4/accounts/{account}/tokens/{token}/value",
    // Members.
    "POST /client/v4/accounts/{account}/members",
    "PUT /client/v4/accounts/{account}/members/**",
    // Access: applications and their policies, policies, service tokens.
    "POST /client/v4/accounts/{account}/access/apps",
    "POST /client/v4/accounts/{account}/access/apps/**",
    "PUT /client/v4/accounts/{account}/access/apps/**",
    "POST /client/v4/zones/{zone}/access/apps",
    "POST /client/v4/zones/{zone}/access/apps/**",
    "PUT /client/v4/zones/{zone}/access/apps/**",
    "POST /client/v4/accounts/{account}/access/policies",
    "PUT /client/v4/accounts/{account}/access/policies/**",
    "POST /client/v4/accounts/{account}/access/service_tokens",
    "POST /client/v4/accounts/{account}/access/service_tokens/**",
    "PUT /client/v4/accounts/{account}/access/service_tokens/**",
    "POST /client/v4/zones/{zone}/access/service_tokens",
    "POST /client/v4/zones/{zone}/access/service_tokens/**",
    "PUT /client/v4/zones/{zone}/access/service_tokens/**",
    // Tunnels: made, changed, configured, or a management token made.
    "POST /client/v4/accounts/{account}/cfd_tunnel",
    "PATCH /client/v4/accounts/{account}/cfd_tunnel/**",
    "PUT /client/v4/accounts/{account}/cfd_tunnel/{tunnel}/configurations",
    "POST /client/v4/accounts/{account}/cfd_tunnel/{tunnel}/management",
    // What sends data elsewhere: notification webhooks and policies, Logpush
    // jobs, Email Routing's rules and addresses.
    "POST /client/v4/accounts/{account}/alerting/v3/destinations/webhooks",
    "PUT /client/v4/accounts/{account}/alerting/v3/destinations/webhooks/**",
    "POST /client/v4/accounts/{account}/alerting/v3/policies",
    "PUT /client/v4/accounts/{account}/alerting/v3/policies/**",
    "POST /client/v4/accounts/{account}/logpush/jobs",
    "PUT /client/v4/accounts/{account}/logpush/jobs/**",
    "POST /client/v4/zones/{zone}/logpush/jobs",
    "PUT /client/v4/zones/{zone}/logpush/jobs/**",
    "POST /client/v4/zones/{zone}/email/routing/rules",
    "PUT /client/v4/zones/{zone}/email/routing/rules/**",
    "POST /client/v4/accounts/{account}/email/routing/addresses",
    // **Workers' secrets, and their code deployed** (Yuki, 2026-11-02: "Always
    // ask for both"): a script uploaded, a version or a deployment made, its
    // settings, its routes and domains.
    "PUT /client/v4/accounts/{account}/workers/scripts/{script}/secrets",
    "PUT /client/v4/accounts/{account}/workers/scripts/{script}/secrets/**",
    "PUT /client/v4/accounts/{account}/workers/scripts/{script}",
    "PUT /client/v4/accounts/{account}/workers/scripts/{script}/content",
    "POST /client/v4/accounts/{account}/workers/scripts/{script}/versions",
    "POST /client/v4/accounts/{account}/workers/scripts/{script}/deployments",
    "PATCH /client/v4/accounts/{account}/workers/scripts/{script}/script-settings",
    "POST /client/v4/zones/{zone}/workers/routes",
    "PUT /client/v4/zones/{zone}/workers/routes/**",
    "PUT /client/v4/accounts/{account}/workers/domains",
    "PUT /client/v4/accounts/{account}/workers/domains/**",
    // **Pages' variables, and its builds**: a project's settings carry its
    // variables and secrets; a deployment made, retried or rolled back; its
    // domains.
    "PATCH /client/v4/accounts/{account}/pages/projects/{project}",
    "POST /client/v4/accounts/{account}/pages/projects/{project}/deployments",
    "POST /client/v4/accounts/{account}/pages/projects/{project}/deployments/**",
    "POST /client/v4/accounts/{account}/pages/projects/{project}/domains",
    "PATCH /client/v4/accounts/{account}/pages/projects/{project}/domains/**",
    // A zone moved: its DNS settings, nameservers, a domain's registration.
    "PATCH /client/v4/zones/{zone}/dns_settings",
    "PATCH /client/v4/accounts/{account}/dns_settings",
    "POST /client/v4/accounts/{account}/custom_ns",
    "POST /client/v4/accounts/{account}/dns_settings/nameserver_sets",
    "PUT /client/v4/accounts/{account}/registrar/domains/{domain}",
    // What can't be taken back.
    "DELETE /client/v4/zones/{zone}",
    "DELETE /client/v4/accounts/{account}/workers/scripts/{script}",
    "DELETE /client/v4/accounts/{account}/r2/buckets/{bucket}",
    "DELETE /client/v4/accounts/{account}/storage/kv/namespaces/{namespace}",
    "DELETE /client/v4/accounts/{account}/d1/database/{database}",
    "DELETE /client/v4/accounts/{account}/pages/projects/{project}",
    "DELETE /client/v4/accounts/{account}/cfd_tunnel/{tunnel}",
];

/// **Cloudflare's reads that hand over a token that changes things**: a
/// tunnel's or a WARP connector's token, Pages' upload token.
const CLOUDFLARE_SECRET_READS: &[&str] = &[
    "GET /client/v4/accounts/{account}/cfd_tunnel/{tunnel}/token",
    "GET /client/v4/accounts/{account}/warp_connector/{tunnel}/token",
    "GET /client/v4/accounts/{account}/pages/projects/{project}/upload-token",
];

/// **Cloudflare's others' writing**: mail Email Security investigates.
const CLOUDFLARE_OTHERS_WRITING: &[&str] = &[
    "GET /client/v4/accounts/{account}/email-security/investigate",
    "GET /client/v4/accounts/{account}/email-security/investigate/**",
];

/// **What always asks at Vercel** (D4; its REST API and OpenAPI file,
/// 2026-11-03).
const VERCEL_ALWAYS_ASK: &[&str] = &[
    // Tokens and keys made.
    "POST /v3/user/tokens",
    "POST /v1/projects/{project}/token",
    "POST /v1/global-config/{config}/token",
    "POST /api-keys",
    "POST /v1/connect/token/{connector}",
    // Members, invitations and roles; access groups.
    "POST /v2/teams/{team}/members",
    "PATCH /v1/teams/{team}/members/{user}",
    "POST /v1/teams/{team}/dsync-roles",
    "PATCH /v2/teams/{team}",
    "DELETE /v1/teams/{team}",
    "POST /v1/projects/{project}/members",
    "POST /v1/access-groups",
    "POST /v1/access-groups/**",
    "PATCH /v1/access-groups/**",
    // What sends data elsewhere: webhooks, drains, an integration's
    // connections.
    "POST /v1/webhooks",
    "POST /v1/drains",
    "POST /v1/drains/test",
    "PATCH /v1/drains/{drain}",
    "POST /v1/log-drains",
    "POST /v2/integrations/log-drains",
    "POST /v1/integrations/installations/{installation}/resources/{resource}/connections",
    // Projects: settings (their protection among them), bypasses, transfers;
    // and what can't be taken back.
    "PATCH /v9/projects/{project}",
    "PATCH /v1/projects/{project}/protection-bypass",
    "PATCH /aliases/{alias}/protection-bypass",
    "POST /v1/security/firewall/bypass",
    "POST /projects/{project}/transfer-request",
    "PUT /projects/transfer-request/{code}",
    "DELETE /v9/projects/{project}",
    "DELETE /v1/user",
    // Domains moved, transferred, bought, or their nameservers changed.
    "PATCH /v3/domains/{domain}",
    "DELETE /v6/domains/{domain}",
    "POST /v1/projects/{project}/domains/{domain}/move",
    "POST /v1/registrar/domains/{domain}/transfer",
    "POST /v1/registrar/domains/{domain}/buy",
    "POST /v1/registrar/domains/buy",
    "PATCH /v1/registrar/domains/{domain}/nameservers",
    // **CI's variables set, and its runs started** (Yuki, 2026-11-02: "Always
    // ask for both"): a project's and the shared variables; a deployment
    // made (a redeploy keeps the variables), promoted or rolled back, or run
    // by its deploy hook, whose address is its credential; a CI run retried;
    // a command in a sandbox.
    "POST /v10/projects/{project}/env",
    "PATCH /v9/projects/{project}/env/{env}",
    "POST /v1/env",
    "PATCH /v1/env/{env}",
    "PATCH /v1/env/{env}/unlink/{project}",
    "POST /v13/deployments",
    "POST /v10/projects/{project}/promote/{deployment}",
    "POST /v1/projects/{project}/rollback/{deployment}",
    "GET /v1/integrations/deploy/{project}/{hook}",
    "POST /v1/integrations/deploy/{project}/{hook}",
    "POST /v1/vercel-ci/invocations/{invocation}/attempts/{attempt}/retry",
    "PATCH /v1/vercel-ci/repository-settings",
    "POST /v2/sandboxes/sessions/{session}/cmd",
];

/// **Vercel's reads that hand over secrets**: variables decrypted, and a
/// project, which carries its variables, its deploy hooks' addresses and its
/// protection bypasses; drains' secrets, Edge Config's tokens, a domain's
/// transfer code. A path can't see `decrypt=true`, so each asks.
const VERCEL_SECRET_READS: &[&str] = &[
    "GET /v1/projects/{project}/env/{env}",
    "GET /v10/projects/{project}/env",
    "GET /v1/env/{env}",
    "GET /v1/env",
    "GET /v9/projects/{project}",
    "GET /v10/projects",
    "GET /v1/drains",
    "GET /v1/drains/{drain}",
    "GET /v1/global-config/{config}/tokens",
    "GET /v1/global-config/{config}/token/{token}",
    "GET /v1/registrar/domains/{domain}/auth-code",
];

/// **Vercel's others' writing**: deployments, with the commits' messages,
/// and what a deployment logged, which carries its visitors' requests.
const VERCEL_OTHERS_WRITING: &[&str] = &[
    "GET /v7/deployments",
    "GET /v13/deployments/{deployment}",
    "GET /v3/deployments/{deployment}/events",
    "GET /v1/projects/{project}/deployments/{deployment}/runtime-logs",
];

/// **What always asks at Fly.io** (D4; the Machines API's OpenAPI file, and
/// flyctl's GraphQL schema, 2026-11-03).
const FLY_ALWAYS_ASK: &[&str] = &[
    // An app deleted; a command run inside a machine; a machine made or
    // changed, which runs with the app's secrets ("Always ask for both").
    "DELETE /v1/apps/{app}",
    "POST /v1/apps/{app}/machines/{machine}/exec",
    "POST /v1/apps/{app}/machines",
    "POST /v1/apps/{app}/machines/{machine}",
    // Secrets and secret keys set, unset or used.
    "POST /v1/apps/{app}/secrets",
    "POST /v1/apps/{app}/secrets/{name}",
    "DELETE /v1/apps/{app}/secrets/{name}",
    "POST /v1/apps/{app}/secretkeys/{name}",
    "POST /v1/apps/{app}/secretkeys/{name}/**",
    // Certificates, addresses, volumes, tokens.
    "POST /v1/apps/{app}/certificates/acme",
    "POST /v1/apps/{app}/certificates/custom",
    "POST /v1/apps/{app}/ip_assignments",
    "DELETE /v1/apps/{app}/volumes/{volume}",
    "POST /v1/apps/{app}/deploy_token",
    "POST /v1/tokens/oidc",
    "POST /v1/tokens/kms",
    "POST /v1/postgres/{cluster}/users/{user}/rotate_password",
    // **And through GraphQL, as flyctl's schema names them**: tokens and
    // credentials, members, secrets, what can't be taken back.
    "GRAPHQL createLimitedAccessToken",
    "GRAPHQL createAccessToken",
    "GRAPHQL createDelegatedWireGuardToken",
    "GRAPHQL issueCertificate",
    "GRAPHQL addWireGuardPeer",
    "GRAPHQL establishSshKey",
    "GRAPHQL createOrganizationInvitation",
    "GRAPHQL updateOrganizationMembership",
    "GRAPHQL setSecrets",
    "GRAPHQL unsetSecrets",
    "GRAPHQL deleteApp",
    "GRAPHQL deleteOrganization",
    "GRAPHQL deleteVolume",
    "GRAPHQL moveApp",
    "GRAPHQL allocateIpAddress",
    "GRAPHQL addCertificate",
    "GRAPHQL importCertificate",
];

/// **Fly.io's reads that hand over secrets**: an app's secrets, which come
/// back with `show_secrets`; a Postgres user's credentials; and through
/// GraphQL, its tokens.
const FLY_SECRET_READS: &[&str] = &[
    "GET /v1/apps/{app}/secrets",
    "GET /v1/apps/{app}/secrets/{name}",
    "GET /v1/postgres/{cluster}/users/{user}/credentials",
    "GRAPHQL limitedAccessTokens",
    "GRAPHQL accessTokens",
];

/// **What always asks at DigitalOcean** (D4; its API reference, 2026-11-03).
const DIGITALOCEAN_ALWAYS_ASK: &[&str] = &[
    // Keys: the account's SSH keys, Spaces' access keys.
    "POST /v2/account/keys",
    "POST /v2/spaces/keys",
    "PUT /v2/spaces/keys/{key}",
    "PATCH /v2/spaces/keys/{key}",
    // Members invited.
    "POST /v2/organizations/team",
    // **App Platform's variables, and its runs** ("Always ask for both"): an
    // app's spec carries its variables; a deployment made or rolled back; its
    // alerts' destinations.
    "POST /v2/apps",
    "PUT /v2/apps/{app}",
    "POST /v2/apps/{app}/deployments",
    "POST /v2/apps/{app}/rollback",
    "DELETE /v2/apps/{app}",
    "POST /v2/apps/{app}/alerts/{alert}/destinations",
    // Databases: users, their passwords, pools, firewall, metrics' credentials,
    // log sinks.
    "POST /v2/databases/{database}/users",
    "PUT /v2/databases/{database}/users/{user}",
    "POST /v2/databases/{database}/users/{user}/reset_auth",
    "POST /v2/databases/{database}/pools",
    "PUT /v2/databases/{database}/pools/{pool}",
    "PUT /v2/databases/{database}/firewall",
    "PUT /v2/databases/metrics/credentials",
    "POST /v2/databases/{database}/logsink",
    // Firewalls changed, which can open a machine to anyone.
    "POST /v2/firewalls",
    "PUT /v2/firewalls/{firewall}",
    "POST /v2/firewalls/{firewall}/rules",
    "DELETE /v2/firewalls/{firewall}/rules",
    "DELETE /v2/firewalls/{firewall}/droplets",
    "DELETE /v2/firewalls/{firewall}/tags",
    "DELETE /v2/firewalls/{firewall}",
    // Addresses moved.
    "POST /v2/reserved_ips",
    "POST /v2/reserved_ips/{ip}/actions",
    "POST /v2/floating_ips",
    "POST /v2/floating_ips/{ip}/actions",
    "POST /v2/reserved_ipv6/{ip}/actions",
    // What sends data elsewhere: alerts, uptime alerts, monitoring sinks.
    "POST /v2/monitoring/alerts",
    "PUT /v2/monitoring/alerts/{alert}",
    "POST /v2/uptime/checks/{check}/alerts",
    "PUT /v2/uptime/checks/{check}/alerts/{alert}",
    "POST /v2/monitoring/sinks",
    "POST /v2/monitoring/sinks/destinations",
    "POST /v2/monitoring/sinks/destinations/{destination}",
    // What can't be taken back.
    "DELETE /v2/droplets",
    "DELETE /v2/droplets/{droplet}",
    "DELETE /v2/droplets/{droplet}/destroy_with_associated_resources/**",
    "DELETE /v2/volumes",
    "DELETE /v2/volumes/{volume}",
    "DELETE /v2/databases/{database}",
    "DELETE /v2/databases/{database}/dbs/{name}",
    "DELETE /v2/kubernetes/clusters/{cluster}",
    "DELETE /v2/kubernetes/clusters/{cluster}/destroy_with_associated_resources/**",
    "DELETE /v2/domains/{domain}",
    "DELETE /v2/snapshots/{snapshot}",
    "DELETE /v2/registries/{registry}",
    "DELETE /v2/projects/{project}",
];

/// **DigitalOcean's reads that hand over secrets**: the registry's
/// credentials, a cluster's kubeconfig, a database's passwords (with
/// `database:view_credentials`), an app's console.
const DIGITALOCEAN_SECRET_READS: &[&str] = &[
    "GET /v2/registries/{registry}/docker-credentials",
    "GET /v2/registry/docker-credentials",
    "GET /v2/kubernetes/clusters/{cluster}/kubeconfig",
    "GET /v2/kubernetes/clusters/{cluster}/credentials",
    "GET /v2/databases",
    "GET /v2/databases/{database}",
    "GET /v2/databases/{database}/replicas",
    "GET /v2/databases/{database}/replicas/{replica}",
    "GET /v2/databases/{database}/pools",
    "GET /v2/databases/{database}/pools/{pool}",
    "GET /v2/databases/{database}/users",
    "GET /v2/databases/{database}/users/{user}",
    "GET /v2/databases/metrics/credentials",
    "GET /v2/databases/{database}/logsink",
    "GET /v2/databases/{database}/logsink/{sink}",
    "GET /v2/apps/{app}/components/{component}/exec",
    "GET /v2/apps/{app}/deployments/{deployment}/components/{component}/exec",
];

/// **Bitbucket** (the core list, 2026-11-03): an API token with scopes, sent as
/// Bearer since 2026-08-18, and as Basic's password to git. Never handed to
/// an agent: Atlassian's Developer Terms (§2.1) forbid sharing access keys
/// with a third party.
fn bitbucket() -> Entry {
    Entry {
        description: Description {
            id: id("bitbucket"),
            name: "Bitbucket".into(),
            about: "Your Bitbucket repositories and pull requests, with git and Bitbucket's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.bitbucket.org"), host("bitbucket.org")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["BITBUCKET_ACCESS_TOKEN".into(), "BITBUCKET_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.bitbucket.org")),
                path: "/2.0/user".into(),
                query: None,
                name_at: Some("/display_name".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(BITBUCKET_ALWAYS_ASK),
            reads: routes(&["POST /{workspace}/{repo}/git-upload-pack"]),
            changes: routes(BITBUCKET_SECRET_READS),
            groups: false,
            revoke: Some(Revoke::Page("https://id.atlassian.com/manage-profile/security/api-tokens".into())),
            also: vec![Placement::Basic {
                username: "x-bitbucket-api-token-auth".into(),
                password: "{}".into(),
            }],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Atlassian's Developer Terms (1 Dec 2025, §2.1) forbid sharing \
                 access keys with a third party, and its Customer Agreement (1 Oct 2026, §3.2) \
                 keeps credentials confidential. Automation is fine at a person's pace. Never \
                 handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://id.atlassian.com/manage-profile/security/api-tokens".into(),
        key_how: "Create an API token with scopes, for Bitbucket, with an expiry: read:user, \
                  read:repository and read:pullrequest, and write:repository and write:pullrequest if \
                  agents push and open pull requests. Leave out admin, delete and webhook scopes. When \
                  it runs out, replace the key here."
            .into(),
        always: routes(&[
            "POST /2.0/repositories/{workspace}/{repo}/pullrequests",
            "PUT /2.0/repositories/{workspace}/{repo}/pullrequests/{id}",
            "POST /2.0/repositories/{workspace}/{repo}/pullrequests/{id}/comments",
            "POST /2.0/repositories/{workspace}/{repo}/pullrequests/{id}/tasks",
            "POST /2.0/repositories/{workspace}/{repo}/refs/branches",
            "POST /{workspace}/{repo}/git-receive-pack",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(BITBUCKET_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **Cloudflare** (the core list, 2026-11-03): an API token, as Bearer. Not the
/// Global API Key, which is the whole account and can't be limited.
fn cloudflare() -> Entry {
    Entry {
        description: Description {
            id: id("cloudflare"),
            name: "Cloudflare".into(),
            about: "Your Cloudflare zones, DNS, Workers and Pages, with wrangler and Cloudflare's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.cloudflare.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["CLOUDFLARE_API_TOKEN".into(), "CF_API_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.cloudflare.com")),
                path: "/client/v4/user/tokens/verify".into(),
                query: None,
                name_at: None,
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(CLOUDFLARE_ALWAYS_ASK),
            reads: vec![],
            changes: routes(CLOUDFLARE_SECRET_READS),
            groups: false,
            revoke: Some(Revoke::Page("https://dash.cloudflare.com/profile/api-tokens".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Cloudflare's Self-Serve Subscription Agreement (12 Sep 2025, \
                 §2.3) has you keep API tokens confidential and answer for their use; its bar on \
                 automated agents (§2.2.1(e)) is against mass accounts, queries and data mining."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://dash.cloudflare.com/profile/api-tokens".into(),
        key_how: "Create an API token from a template that covers what agents do (Edit zone DNS, say, \
                  or Read all resources for reads only), limited to the accounts and zones they need, \
                  with a TTL. Not the Global API Key. When it runs out, replace the key here."
            .into(),
        always: routes(&[
            "POST /client/v4/zones/{zone}/dns_records",
            "PATCH /client/v4/zones/{zone}/dns_records/{record}",
            "PUT /client/v4/zones/{zone}/dns_records/{record}",
            "POST /client/v4/zones/{zone}/purge_cache",
            "PATCH /client/v4/zones/{zone}/settings/{setting}",
            "POST /client/v4/accounts/{account}/pages/projects/{project}/purge_build_cache",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(CLOUDFLARE_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: true,
        money: routes(&[
            "POST /client/v4/zones/{zone}/subscription",
            "PUT /client/v4/zones/{zone}/subscription",
            "POST /client/v4/accounts/{account}/subscriptions",
            "PUT /client/v4/accounts/{account}/subscriptions/{subscription}",
            "POST /client/v4/accounts/{account}/registrar/**",
            "PUT /client/v4/accounts/{account}/registrar/**",
        ]),
        stores: vec![
            // **A Worker's secret** (Cloudflare's API: `PUT .../secrets` with
            // `name`, `text` and `type`).
            store(
                "PUT /client/v4/accounts/{account}/workers/scripts/{script}/secrets",
                &[("text", Some(("type", "secret_text")), Some("name"))],
            ),
            // **A Pages project's secret**: an environment variable of type
            // `secret_text`, named by its key in `env_vars`.
            store(
                "PATCH /client/v4/accounts/{account}/pages/projects/{project}",
                &[(
                    "deployment_configs.*.env_vars.*.value",
                    Some(("type", "secret_text")),
                    Some("^"),
                )],
            ),
        ],
        developer: true,
        row_of: None,
    }
}

/// **Vercel** (the core list, 2026-11-03): an access token, as Bearer, scoped to
/// a team or one project. Vercel has no read-only token. Never handed to an
/// agent: its API Terms make tokens non-transferable (§4.1). **Offered only on
/// an install that serves one person** (Yuki on t4188): they bar an app from
/// receiving its users' tokens (§4.2(9)), which an install serving several
/// people would be.
fn vercel() -> Entry {
    Entry {
        description: Description {
            id: id("vercel"),
            name: "Vercel".into(),
            about: "Your Vercel projects, deployments and domains, with the vercel CLI and Vercel's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.vercel.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["VERCEL_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.vercel.com")),
                path: "/v2/user".into(),
                query: None,
                name_at: Some("/user/username".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(VERCEL_ALWAYS_ASK),
            reads: vec![],
            changes: routes(VERCEL_SECRET_READS),
            groups: false,
            revoke: Some(Revoke::Page("https://vercel.com/account/tokens".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Vercel's API Terms (8 Jul 2025) keep tokens secret and \
                 non-transferable (§4.1), so it's never handed to an agent, and bar an app \
                 receiving its users' tokens (§4.2(9)), so by Yuki's call it's for an install \
                 serving one person. Its Terms of Service (§7) bind you to what agents do."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://vercel.com/account/tokens".into(),
        key_how: "Create a token scoped to the team agents work in, not Full Account, with an \
                  expiration. Vercel has no read-only token, so what agents change asks you first. \
                  When it runs out, replace the key here."
            .into(),
        always: routes(&[
            "POST /v2/deployments/{deployment}/aliases",
            "POST /v2/domains/{domain}/records",
            "PATCH /v1/domains/records/{record}",
            "POST /v10/projects/{project}/domains",
            "PATCH /v12/deployments/{deployment}/cancel",
            "POST /v1/edge-cache/invalidate-by-tags",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(VERCEL_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::Developer,
        hand_in: false,
        money: routes(&[
            "POST /v1/registrar/domains/buy",
            "POST /v1/registrar/domains/{domain}/buy",
            "POST /v1/registrar/domains/{domain}/transfer",
        ]),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **Fly.io** (the core list, 2026-11-03): a token from `fly tokens create`,
/// pasted whole, `FlyV1` and all, which its Machines API takes as Bearer, as
/// its own examples send it. flyctl also speaks GraphQL at `api.fly.io`,
/// whose mutations aren't all marked, so no "read and change freely".
fn fly() -> Entry {
    Entry {
        description: Description {
            id: id("fly"),
            name: "Fly.io".into(),
            about: "Your Fly.io apps and machines, with flyctl and Fly's Machines API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.machines.dev"), host("api.fly.io")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["FLY_API_TOKEN".into(), "FLY_ACCESS_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.machines.dev")),
                path: "/v1/tokens/current".into(),
                query: None,
                name_at: Some("/tokens/0/org_slug".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(FLY_ALWAYS_ASK),
            reads: vec![],
            changes: routes(FLY_SECRET_READS),
            groups: false,
            revoke: Some(Revoke::Page("https://fly.io/tokens".into())),
            also: vec![],
            graphql: Some("/graphql".into()),
            terms: Terms::Checked(
                "Checked 2026-11-03: Fly.io's Terms of Service (29 Apr 2026) have you keep access \
                 credentials secure; neither they nor its Acceptable Use Policy say anything of \
                 APIs, automation or AI."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://fly.io/tokens".into(),
        key_how: "Make a deploy token for the one app agents work on (fly tokens create deploy -a \
                  <app> -x 720h), or a read-only one for the organization, and paste the whole line it \
                  prints, FlyV1 and all. When it runs out, replace the key here."
            .into(),
        always: routes(&[
            "POST /v1/apps/{app}/machines/{machine}/start",
            "POST /v1/apps/{app}/machines/{machine}/stop",
            "POST /v1/apps/{app}/machines/{machine}/restart",
            "POST /v1/apps/{app}/machines/{machine}/suspend",
            "POST /v1/apps/{app}/machines/{machine}/cordon",
            "POST /v1/apps/{app}/machines/{machine}/uncordon",
        ]),
        asks_private_host: false,
        changes_freely: false,
        code: None,
        device: None,
        pastes: true,
        others_writing: vec![],
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: true,
        // **What bills while it exists** (#2027): a machine, and a volume,
        // in the Machines API.
        money: routes(&[
            "POST /v1/apps/{app}/machines",
            // **Updated, a machine can be made bigger** (#2039): only on
            // always-ask before.
            "POST /v1/apps/{app}/machines/{machine}",
            "POST /v1/apps/{app}/volumes",
            // **An address assigned, or allocated through GraphQL** (#2039):
            // a dedicated IPv4 bills while it exists. Only on always-ask
            // before.
            "POST /v1/apps/{app}/ip_assignments",
            "GRAPHQL allocateIpAddress",
            // **A volume made bigger, an add-on, and GraphQL's own volumes
            // and machines** (j2's 4 on #2054): each bills while it exists.
            "POST /v1/apps/{app}/volumes/{volume}/extend",
            "GRAPHQL createAddOn",
            "GRAPHQL createVolume",
            "GRAPHQL extendVolume",
            "GRAPHQL launchMachine",
        ]),
        // **Not listed** (#1947 PR 2; j2's review): Fly's docs don't list its
        // Machines secrets endpoints, and its own forum says they were KMS-only
        // or not yet general. `fly secrets set` uses GraphQL, which isn't read
        // here. Back in once measured against a real app: the endpoint, the body
        // field, and the key landing as a secret.
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **DigitalOcean** (the core list, 2026-11-03): a personal access token with
/// custom scopes, as Bearer. Spaces' own keys, a cluster's and the
/// registry's are other credentials, not this one.
fn digitalocean() -> Entry {
    Entry {
        description: Description {
            id: id("digitalocean"),
            name: "DigitalOcean".into(),
            about: "Your DigitalOcean droplets, apps, databases and domains, with doctl and DigitalOcean's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.digitalocean.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["DIGITALOCEAN_ACCESS_TOKEN".into(), "DIGITALOCEAN_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.digitalocean.com")),
                path: "/v2/account".into(),
                query: None,
                name_at: Some("/account/email".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(DIGITALOCEAN_ALWAYS_ASK),
            reads: vec![],
            changes: routes(DIGITALOCEAN_SECRET_READS),
            groups: false,
            revoke: Some(Revoke::Page("https://cloud.digitalocean.com/account/api/tokens".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: DigitalOcean's Terms of Service (22 Aug 2026, 5.2 and 5.9) \
                 make you answer for what anyone you give access does, agents included, and \
                 safeguard your logins."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://cloud.digitalocean.com/account/api/tokens".into(),
        key_how: "Generate a token with Custom Scopes for what agents do, and an expiration. Leave out \
                  database:view_credentials, kubernetes:access_cluster, spaces_key:create_credentials \
                  and droplet:admin unless they need them. When it runs out, replace the key here."
            .into(),
        always: routes(&[
            "POST /v2/volumes/{volume}/snapshots",
            "POST /v2/domains/{domain}/records",
            "PUT /v2/domains/{domain}/records/{record}",
            "PATCH /v2/domains/{domain}/records/{record}",
            "POST /v2/apps/{app}/restart",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: vec![],
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: true,
        // **What bills while it exists** (#2027; its API reference): a
        // droplet, a managed database and its read replica, a Kubernetes
        // cluster and a node pool added to one, a volume and a load
        // balancer.
        money: routes(&[
            "POST /v2/droplets",
            "POST /v2/databases",
            "POST /v2/databases/{database}/replicas",
            "POST /v2/kubernetes/clusters",
            "POST /v2/kubernetes/clusters/{cluster}/node_pools",
            "POST /v2/volumes",
            "POST /v2/load_balancers",
            // **A reserved IP bills while it's unassigned** (#2039): only
            // on always-ask before.
            "POST /v2/reserved_ips",
            // **What the sweep found** (j2's 4 on #2054): a floating IP (a
            // reserved IP's old name), an App Platform app and its spec
            // (sizes and counts), a database, node pool or load balancer
            // made bigger, a registry and its tier, a custom image or a
            // volume's snapshot (billed by the GB while kept). And a
            // droplet's or a volume's actions: resize, snapshot and backups
            // bill, and a route can't tell them from a reboot.
            "POST /v2/floating_ips",
            "POST /v2/apps",
            "PUT /v2/apps/{app}",
            "PUT /v2/databases/{database}/resize",
            "PUT /v2/kubernetes/clusters/{cluster}/node_pools/{pool}",
            "PUT /v2/load_balancers/{balancer}",
            "POST /v2/registry",
            "POST /v2/registry/subscription",
            "POST /v2/images",
            "POST /v2/volumes/{volume}/snapshots",
            "POST /v2/droplets/{droplet}/actions",
            "POST /v2/droplets/actions",
            "POST /v2/volumes/{volume}/actions",
            "POST /v2/volumes/actions",
        ]),
        stores: {
            // **An App Platform app's secret**: an environment variable of
            // type `SECRET` in its spec, at the app's own, a service's, a
            // worker's, a job's, a static site's or a function's.
            let owned: Vec<String> = [
                "", "services.*.", "workers.*.", "jobs.*.", "static_sites.*.", "functions.*.",
            ]
            .iter()
            .map(|c| format!("spec.{c}envs.*.value"))
            .collect();
            let refs: Vec<PathSpec<'_>> = owned
                .iter()
                .map(|p| (p.as_str(), Some(("type", "SECRET")), Some("key")))
                .collect();
            vec![
                store("POST /v2/apps", &refs),
                store("PUT /v2/apps/{app}", &refs),
            ]
        },
        developer: true,
        row_of: None,
    }
}

/// **What always asks at HCP Terraform** (D4; its API docs, 2026-11-03):
/// tokens and the account; members, teams and their access; VCS
/// connections; notifications and run tasks, which send its data elsewhere;
/// variables and variable sets; runs started and their actions, applies
/// among them; a workspace's settings, locks and SSH key, and its deletion;
/// state and configuration uploads; SSH keys, policies and their
/// overrides, agent pools; organizations and projects deleted.
const HCP_ALWAYS_ASK: &[&str] = &[
    "POST /api/v2/users/{user}/authentication-tokens",
    "POST /api/v2/teams/{team}/authentication-tokens",
    "POST /api/v2/teams/{team}/authentication-token",
    "DELETE /api/v2/teams/{team}/authentication-token",
    "DELETE /api/v2/authentication-tokens/{token}",
    "POST /api/v2/organizations/{org}/authentication-token",
    "DELETE /api/v2/organizations/{org}/authentication-token",
    "DELETE /api/v2/organizations/{org}/team-tokens",
    "POST /api/v2/agent-pools/{pool}/authentication-tokens",
    "PATCH /api/v2/account/update",
    "PATCH /api/v2/account/password",
    "POST /api/v2/organizations/{org}/organization-memberships",
    "DELETE /api/v2/organization-memberships/{membership}",
    "POST /api/v2/organizations/{org}/teams",
    "PATCH /api/v2/teams/{team}",
    "DELETE /api/v2/teams/{team}",
    "POST /api/v2/teams/{team}/relationships/**",
    "DELETE /api/v2/teams/{team}/relationships/**",
    "POST /api/v2/team-workspaces",
    "PATCH /api/v2/team-workspaces/{access}",
    "DELETE /api/v2/team-workspaces/{access}",
    "POST /api/v2/team-projects",
    "PATCH /api/v2/team-projects/{access}",
    "DELETE /api/v2/team-projects/{access}",
    "POST /api/v2/organizations/{org}/oauth-clients",
    "PATCH /api/v2/oauth-clients/{client}",
    "DELETE /api/v2/oauth-clients/{client}",
    "PATCH /api/v2/oauth-tokens/{token}",
    "DELETE /api/v2/oauth-tokens/{token}",
    "POST /api/v2/workspaces/{workspace}/notification-configurations",
    "PATCH /api/v2/notification-configurations/{config}",
    "DELETE /api/v2/notification-configurations/{config}",
    "POST /api/v2/notification-configurations/{config}/actions/verify",
    "POST /api/v2/organizations/{org}/tasks",
    "PATCH /api/v2/tasks/{task}",
    "DELETE /api/v2/tasks/{task}",
    "POST /api/v2/workspaces/{workspace}/tasks",
    "PATCH /api/v2/workspaces/{workspace}/tasks/{task}",
    "DELETE /api/v2/workspaces/{workspace}/tasks/{task}",
    "POST /api/v2/workspaces/{workspace}/vars",
    "PATCH /api/v2/workspaces/{workspace}/vars/{var}",
    "DELETE /api/v2/workspaces/{workspace}/vars/{var}",
    "POST /api/v2/vars",
    "PATCH /api/v2/vars/{var}",
    "DELETE /api/v2/vars/{var}",
    "POST /api/v2/organizations/{org}/varsets",
    "PUT /api/v2/varsets/{varset}",
    "PATCH /api/v2/varsets/{varset}",
    "DELETE /api/v2/varsets/{varset}",
    "POST /api/v2/varsets/{varset}/relationships/**",
    "PATCH /api/v2/varsets/{varset}/relationships/**",
    "DELETE /api/v2/varsets/{varset}/relationships/**",
    "POST /api/v2/runs",
    "POST /api/v2/runs/{run}/actions/**",
    "PATCH /api/v2/workspaces/{workspace}",
    "DELETE /api/v2/workspaces/{workspace}",
    "PATCH /api/v2/organizations/{org}/workspaces/{name}",
    "DELETE /api/v2/organizations/{org}/workspaces/{name}",
    "POST /api/v2/workspaces/{workspace}/actions/**",
    "PATCH /api/v2/workspaces/{workspace}/relationships/ssh-key",
    "POST /api/v2/workspaces/{workspace}/state-versions",
    "PATCH /api/v2/workspaces/{workspace}/state-versions",
    "POST /api/v2/workspaces/{workspace}/configuration-versions",
    "POST /api/v2/organizations/{org}/ssh-keys",
    "PATCH /api/v2/ssh-keys/{key}",
    "DELETE /api/v2/ssh-keys/{key}",
    "POST /api/v2/organizations/{org}/policies",
    "PATCH /api/v2/policies/{policy}",
    "DELETE /api/v2/policies/{policy}",
    "POST /api/v2/organizations/{org}/policy-sets",
    "PATCH /api/v2/policy-sets/{set}",
    "DELETE /api/v2/policy-sets/{set}",
    "POST /api/v2/policy-sets/{set}/relationships/**",
    "DELETE /api/v2/policy-sets/{set}/relationships/**",
    "POST /api/v2/policy-checks/{check}/actions/override",
    "POST /api/v2/organizations/{org}/agent-pools",
    "PATCH /api/v2/agent-pools/{pool}",
    "DELETE /api/v2/agent-pools/{pool}",
    "POST /api/v2/organizations",
    "PATCH /api/v2/organizations/{org}",
    "DELETE /api/v2/organizations/{org}",
    "DELETE /api/v2/projects/{project}",
];

/// **HCP Terraform's reads that hand over secrets** (j2's note 3 on #1425):
/// variables, which show every value not marked sensitive; state versions,
/// whose answers carry its download addresses, and their outputs; and a
/// plan's JSON, which holds its values.
const HCP_SECRET_READS: &[&str] = &[
    "GET /api/v2/workspaces/{workspace}/vars",
    "GET /api/v2/vars",
    "GET /api/v2/varsets/{varset}/relationships/vars",
    "GET /api/v2/state-versions",
    "GET /api/v2/state-versions/{version}",
    "GET /api/v2/state-versions/{version}/outputs",
    "GET /api/v2/workspaces/{workspace}/current-state-version",
    "GET /api/v2/workspaces/{workspace}/current-state-version-outputs",
    "GET /api/v2/state-version-outputs/{output}",
    "GET /api/v2/plans/{plan}/json-output",
    "GET /api/v2/runs/{run}/plan/json-output",
];

/// **HCP Terraform** (terms checked 2026-11-03; Yuki chose one person only):
/// a user or team token, as Bearer, at app.terraform.io, where Terraform's
/// CLI finds it in `TF_TOKEN_APP_TERRAFORM_IO` (the host part read as a
/// host name, whose case doesn't matter; a placeholder's variable is upper
/// case) and the provider in `TFE_TOKEN`. State and configuration move through archivist's signed
/// addresses, which need no token. Its user agreement makes the right to use
/// non-transferable, and its acceptable use bars controlling several
/// people's accounts: so it's offered only on an install that serves one
/// person, and never handed to an agent.
fn hcp_terraform() -> Entry {
    Entry {
        description: Description {
            id: id("hcp-terraform"),
            name: "HCP Terraform".into(),
            about: "Your HCP Terraform workspaces, runs and state, through its API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("app.terraform.io")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["TF_TOKEN_APP_TERRAFORM_IO".into(), "TFE_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: None,
                path: "/api/v2/account/details".into(),
                query: None,
                name_at: Some("/data/attributes/username".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(HCP_ALWAYS_ASK),
            reads: vec![],
            changes: routes(HCP_SECRET_READS),
            groups: false,
            revoke: Some(Revoke::Page(
                "https://app.terraform.io/app/settings/tokens".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: HCP Terraform's user agreement makes the right to use \
                 non-transferable, and its acceptable use bars controlling several people's \
                 accounts, so it's offered only on an install that serves one person, never \
                 handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://app.terraform.io/app/settings/tokens".into(),
        key_how: "Create an API token, or a team token for a team with only the workspaces your \
                  agents need."
            .into(),
        // **What a person may always allow**: a comment on a run, and a
        // workspace's tags.
        always: routes(&[
            "POST /api/v2/runs/{run}/comments",
            "POST /api/v2/workspaces/{workspace}/relationships/tags",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(&[
            "GET /api/v2/runs/{run}/comments",
            "GET /api/v2/workspaces/{workspace}/runs",
        ]),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::Developer,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **What always asks at Stripe** (D4; its API reference, 2026-11-03): money
/// moved -- payouts, transfers, refunds, charges and captures, top-ups,
/// credit notes, invoices paid, finalized or sent, customers' balances,
/// Issuing and Treasury; and what charges a customer when it's made or
/// changed (j2's B1 and B2 on #1453) -- a PaymentIntent made, which may
/// confirm itself, subscriptions, their items and schedules, a SetupIntent
/// confirmed, a payment method attached, a quote accepted, and invoices and
/// their items, which advance and charge on their own; webhooks; Connect's
/// accounts and their links; public links -- payment links, Checkout and
/// the billing portal, file links; ephemeral keys and Stripe Apps'
/// secrets; and every deletion.
const STRIPE_ALWAYS_ASK: &[&str] = &[
    "POST /v1/payouts",
    "POST /v1/payouts/**",
    "POST /v1/transfers",
    "POST /v1/transfers/**",
    "POST /v1/refunds",
    "POST /v1/refunds/**",
    "POST /v1/charges",
    "POST /v1/charges/{charge}/capture",
    "POST /v1/charges/{charge}/refund",
    "POST /v1/charges/{charge}/refunds",
    "POST /v1/payment_intents/{intent}/confirm",
    "POST /v1/payment_intents/{intent}/capture",
    "POST /v1/topups",
    "POST /v1/topups/**",
    "POST /v1/credit_notes",
    "POST /v1/invoices/{invoice}/pay",
    "POST /v1/invoices/{invoice}/send",
    "POST /v1/invoices/{invoice}/finalize",
    "POST /v1/invoices",
    "POST /v1/invoices/{invoice}",
    "POST /v1/invoiceitems",
    "POST /v1/invoiceitems/{item}",
    "POST /v1/payment_intents",
    "POST /v1/subscriptions",
    "POST /v1/subscriptions/{subscription}",
    "POST /v1/subscription_items",
    "POST /v1/subscription_items/{item}",
    "POST /v1/subscription_schedules",
    "POST /v1/subscription_schedules/**",
    "POST /v1/setup_intents/{intent}/confirm",
    "POST /v1/payment_methods/{method}/attach",
    "POST /v1/quotes/{quote}/accept",
    "POST /v1/customers/{customer}/balance_transactions",
    "POST /v1/application_fees/{fee}/refunds",
    "POST /v1/issuing/**",
    "POST /v1/treasury/**",
    "POST /v1/webhook_endpoints",
    "POST /v1/webhook_endpoints/{endpoint}",
    "POST /v1/accounts",
    "POST /v1/accounts/**",
    "POST /v1/account_links",
    "POST /v1/account_sessions",
    "POST /v1/payment_links",
    "POST /v1/payment_links/{link}",
    "POST /v1/checkout/sessions",
    "POST /v1/billing_portal/sessions",
    "POST /v1/billing_portal/configurations",
    "POST /v1/file_links",
    "POST /v1/file_links/{link}",
    "POST /v1/ephemeral_keys",
    "POST /v1/apps/secrets",
    "POST /v1/apps/secrets/delete",
    "DELETE /v1/**",
];

/// **Stripe** (terms checked 2026-11-03; on any install since 16 Nov): a
/// restricted key, `rk_`, as Bearer, at its API and its files' upload host.
/// Never a secret key, which can do anything: Stripe recommends restricted
/// keys for an agent. Its placeholder starts as a restricted key does, for
/// the tools that look. It's checked by reading its balance, which its
/// maker is asked to allow. It offers no "read and change freely". Stripe
/// would have a service that holds several people's keys use OAuth or
/// Connect instead. Yuki chose one person only on 3 Nov, and any install on
/// 16 Nov (#1708): each person connects their own restricted key, only their
/// own agents use it, and it's never handed to an agent.
fn stripe() -> Entry {
    Entry {
        description: Description {
            id: id("stripe"),
            name: "Stripe".into(),
            about: "Your Stripe customers, payments, invoices and products, through Stripe's API."
                .into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.stripe.com"), host("files.stripe.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["STRIPE_API_KEY".into(), "STRIPE_SECRET_KEY".into()],
                shape: Shape::Prefixed {
                    prefix: "rk_live_".into(),
                },
            },
            // **Checked with its balance**, which its key's maker is asked to
            // let it read: a restricted key reads only what it was given.
            test: Some(TestRequest {
                host: Some(host("api.stripe.com")),
                path: "/v1/balance".into(),
                query: None,
                name_at: None,
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(STRIPE_ALWAYS_ASK),
            reads: vec![],
            // **Reads that hand over secrets**: an Apps secret's value, and
            // an Issuing card, whose number and CVC it can expand.
            changes: routes(&["GET /v1/apps/secrets/find", "GET /v1/issuing/cards/{card}"]),
            groups: false,
            revoke: Some(Revoke::Page("https://dashboard.stripe.com/apikeys".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Stripe binds you to what an AI agent does (§1.7), and \
                 wants restricted keys for agents: so restricted keys only, never handed in. \
                 Yuki, 16 Nov: offered on any install; each person connects their own key, and \
                 only their own agents use it."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://dashboard.stripe.com/apikeys".into(),
        key_how: "Create a restricted key, which starts rk_, giving it Read on what your agents \
                  need, Balance among them so Setup can check it, and Write only where they should \
                  act. A secret key, sk_, isn't taken."
            .into(),
        // **What a person may always allow**: customers, products and
        // prices. Never invoices, which charge on their own (j2's B2).
        always: routes(&[
            "POST /v1/customers",
            "POST /v1/customers/{customer}",
            "POST /v1/products",
            "POST /v1/products/{product}",
            "POST /v1/prices",
        ]),
        asks_private_host: false,
        // **No "read and change freely"** (j2 on #1453): so much of Stripe's
        // API moves money that a change it doesn't list could too. Every
        // change asks under the person's rule.
        changes_freely: false,
        code: None,
        device: None,
        pastes: true,
        // **Others' writing**: what customers wrote, disputes' evidence,
        // Checkout's details and the events that carry them.
        others_writing: routes(&[
            "GET /v1/customers",
            "GET /v1/customers/**",
            "GET /v1/disputes",
            "GET /v1/disputes/{dispute}",
            "GET /v1/checkout/sessions/**",
            "GET /v1/events",
            "GET /v1/events/{event}",
        ]),
        key_starts: vec!["rk_live_".into(), "rk_test_".into()],
        // **On any install** (Yuki, 16 Nov, #1708): each person connects
        // their own key, and only their own agents use it.
        personal_only: false,
        shareable: false,
        category: Category::Money,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **Notion's MCP server** (step 11b; its Developer Terms read 2026-11-03,
/// offered by Yuki's call the same day): signed in to through the browser on
/// vilago's client document, never a pasted key. Its tools are listed and
/// pinned as any MCP server's are (step 9c), and each runs under the
/// person's rule and the `readOnlyHint` gate (#917): an MCP server's calls
/// aren't routes, so none is marked to always ask.
/// - **Never handed to an agent:** its Developer Terms make access to the
///   API non-transferable, and bar transferring it to a third party (§2.1,
///   §3.1(a)).
/// - **Never pasted:** they bar an Integration from soliciting or receiving
///   its End Users' tokens (§3.1(l)), so its token comes from Notion's own
///   sign-in.
/// - **Left with Yuki:** §4.2 asks vilago for terms of use with each person
///   and a privacy policy, which auth.vilago.dev doesn't publish yet.
fn notion() -> Entry {
    let mcp = "https://mcp.notion.com/mcp";
    let revoke = Revoke::Page("https://www.notion.com/help/notion-mcp".into());
    Entry {
        description: Description {
            id: id("notion"),
            name: "Notion".into(),
            about: "Your Notion pages and databases, through Notion's own MCP server.".into(),
            kind: Kind::RemoteMcp { url: mcp.into() },
            engine: Engine::CodeWithPkce,
            hosts: vec![host("mcp.notion.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec![],
                shape: Shape::Plain,
            },
            // **Its check is listing its tools**, as every MCP server's is.
            test: None,
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(revoke.clone()),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Notion's Developer Terms (2 Apr 2026) make API access \
                 non-transferable (§2.1, §3.1(a)), so it's never handed to an agent, and bar \
                 taking users' tokens (§3.1(l)), so it's OAuth only. Offered by Yuki's call; \
                 vilago's own terms and privacy policy (§4.2) are still his."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://www.notion.com/help/notion-mcp".into(),
        key_how: "Sign in to Notion on its own page and say yes to vilago, then paste back the \
                  address it ends on. A workspace that allows approved apps only needs its admin \
                  to approve vilago first."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: false,
        code: Some(CodeSignIn {
            operators_app: None,
            found_at: Discovery::Resource(mcp.into()),
            scopes: vec![],
            revoke,
        }),
        device: None,
        pastes: false,
        others_writing: vec![],
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **What always asks at a Nextcloud** (D4; its OCS and WebDAV docs,
/// 2026-11-03): shares and public links, made, changed, mailed or accepted;
/// app passwords minted, rotated or deleted; users and groups (an admin's); apps
/// turned on or off; and files deleted or moved.
const NEXTCLOUD_ALWAYS_ASK: &[&str] = &[
    "POST /ocs/v2.php/apps/files_sharing/api/v1/shares",
    "PUT /ocs/v2.php/apps/files_sharing/api/v1/shares/{share}",
    "DELETE /ocs/v2.php/apps/files_sharing/api/v1/shares/{share}",
    "POST /ocs/v2.php/apps/files_sharing/api/v1/shares/{share}/send-email",
    "POST /ocs/v2.php/apps/files_sharing/api/v1/remote_shares/pending/{share}",
    "POST /ocs/v1.php/apps/files_sharing/api/v1/shares",
    "PUT /ocs/v1.php/apps/files_sharing/api/v1/shares/{share}",
    "DELETE /ocs/v1.php/apps/files_sharing/api/v1/shares/{share}",
    "POST /ocs/v1.php/apps/files_sharing/api/v1/shares/{share}/send-email",
    "POST /ocs/v1.php/apps/files_sharing/api/v1/remote_shares/pending/{share}",
    "GET /ocs/v2.php/core/getapppassword",
    "GET /ocs/v1.php/core/getapppassword",
    // **A rotate hands back a new real app password** (j2's B1 on #1462),
    // and retires the one the harness keeps.
    "POST /ocs/v2.php/core/apppassword/rotate",
    "POST /ocs/v1.php/core/apppassword/rotate",
    "DELETE /ocs/v2.php/core/apppassword",
    "DELETE /ocs/v1.php/core/apppassword",
    "POST /ocs/v1.php/cloud/users",
    "POST /ocs/v2.php/cloud/users",
    "POST /ocs/v1.php/cloud/users/**",
    "POST /ocs/v2.php/cloud/users/**",
    "PUT /ocs/v1.php/cloud/users/**",
    "PUT /ocs/v2.php/cloud/users/**",
    "DELETE /ocs/v1.php/cloud/users/**",
    "DELETE /ocs/v2.php/cloud/users/**",
    "POST /ocs/v1.php/cloud/groups",
    "POST /ocs/v2.php/cloud/groups",
    "PUT /ocs/v1.php/cloud/groups/**",
    "PUT /ocs/v2.php/cloud/groups/**",
    "DELETE /ocs/v1.php/cloud/groups/**",
    "DELETE /ocs/v2.php/cloud/groups/**",
    "POST /ocs/v1.php/cloud/apps/{app}",
    "POST /ocs/v2.php/cloud/apps/{app}",
    "DELETE /ocs/v1.php/cloud/apps/{app}",
    "DELETE /ocs/v2.php/cloud/apps/{app}",
    "DELETE /remote.php/dav/**",
    "MOVE /remote.php/dav/**",
    "DELETE /remote.php/webdav/**",
    "MOVE /remote.php/webdav/**",
];

/// **Nextcloud** (terms checked 2026-11-03): the person's own server, at a
/// host they name ([`super::Asks::host`]); an app password, as Basic, with
/// their user name. Its check is OCS's own "who am I", with the header OCS
/// wants. WebDAV's PROPFIND and REPORT only read. Its terms are its
/// operator's: Nextcloud GmbH's own bind only the servers it runs.
fn nextcloud() -> Entry {
    Entry {
        description: Description {
            id: id("nextcloud"),
            name: "Nextcloud".into(),
            about: "Your files, shares and comments on your own Nextcloud, through its WebDAV and \
                    OCS APIs. Build each call on NEXTCLOUD_URL, which has its path in where it's \
                    under one. Its OCS calls need the header OCS-APIRequest: true, or it refuses \
                    them as a failed CSRF check."
                .into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![],
            private_host: None,
            placement: Placement::Basic {
                username: super::USERNAME.into(),
                password: "{}".into(),
            },
            placeholder: Placeholder {
                env: vec!["NEXTCLOUD_APP_PASSWORD".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: None,
                path: "/ocs/v2.php/cloud/user?format=json".into(),
                query: None,
                name_at: Some("/ocs/data/id".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(NEXTCLOUD_ALWAYS_ASK),
            // **WebDAV's reads**, which aren't GETs.
            reads: routes(&[
                "PROPFIND /remote.php/dav/**",
                "REPORT /remote.php/dav/**",
                "PROPFIND /remote.php/webdav/**",
            ]),
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://docs.nextcloud.com/server/latest/user_manual/en/session_management.html"
                    .into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: a Nextcloud is your own server or your provider's, so its \
                 terms are its operator's; Nextcloud GmbH's own terms bind only the servers it \
                 runs."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Asks {
                username: Some(Ask {
                    label: "Your Nextcloud user name".into(),
                    template: None,
                    env: vec!["NEXTCLOUD_USER".into()],
                    url_env: vec![],
                    path: false,
                    value: None,
                }),
                host: Some(Ask {
                    label: "Your Nextcloud server".into(),
                    template: None,
                    env: vec!["NEXTCLOUD_HOST".into()],
                    // **Its address, its path in** (N3 on #1462): what an
                    // agent builds its calls on.
                    url_env: vec!["NEXTCLOUD_URL".into()],
                    // **It may be under a path** (Yuki's call on t4407):
                    // `example.com/nextcloud`, as shared hosting and reverse
                    // proxies often serve it.
                    path: true,
                    value: None,
                }),
                ..Default::default()
            },
        },
        key_page: "https://docs.nextcloud.com/server/latest/user_manual/en/session_management.html"
            .into(),
        key_how: "On your Nextcloud, open Settings, then Security, and create an app password \
                  under Devices & sessions. Give your user name and your server's address beside \
                  it, with its path if it's under one, such as example.com/nextcloud."
            .into(),
        // **What a person may always allow**: files and folders made or
        // changed, and their properties.
        always: routes(&[
            "PUT /remote.php/dav/files/**",
            "MKCOL /remote.php/dav/files/**",
            "PROPPATCH /remote.php/dav/files/**",
        ]),
        // **Or only on their own network** (Yuki's call on t4407, N1 on #1462):
        // `http://nas.local:8080`, instead of a public name.
        asks_private_host: true,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        // **Every read of its DAV and of its apps** (j2's B2 on #1462): an
        // app password reaches every app, so files, comments, calendars and
        // contacts, where invitations arrive, and Talk, notifications and
        // activity all count.
        others_writing: routes(&[
            "GET /remote.php/dav/**",
            "REPORT /remote.php/dav/**",
            "PROPFIND /remote.php/dav/comments/**",
            "GET /remote.php/webdav/**",
            "REPORT /remote.php/webdav/**",
            "GET /ocs/v1.php/apps/**",
            "GET /ocs/v2.php/apps/**",
        ]),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::FilesData,
        hand_in: true,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **What always asks at a Mastodon server** (D4; its API docs,
/// 2026-11-03): apps and tokens; the account's profile and settings;
/// follows, blocks, mutes and endorsements, domain blocks, and follow
/// requests answered; push subscriptions, filters and lists' members;
/// reports; a post's interaction policy; admin; and every deletion.
const MASTODON_ALWAYS_ASK: &[&str] = &[
    "POST /api/v1/apps",
    "POST /oauth/token",
    "POST /oauth/revoke",
    "PATCH /api/v1/accounts/update_credentials",
    "POST /api/v1/accounts/{account}/follow",
    "POST /api/v1/accounts/{account}/unfollow",
    "POST /api/v1/accounts/{account}/remove_from_followers",
    "POST /api/v1/accounts/{account}/block",
    "POST /api/v1/accounts/{account}/unblock",
    "POST /api/v1/accounts/{account}/mute",
    "POST /api/v1/accounts/{account}/unmute",
    "POST /api/v1/accounts/{account}/endorse",
    "POST /api/v1/accounts/{account}/unendorse",
    "POST /api/v1/domain_blocks",
    "POST /api/v1/follow_requests/{account}/authorize",
    "POST /api/v1/follow_requests/{account}/reject",
    "POST /api/v1/push/subscription",
    "PUT /api/v1/push/subscription",
    "POST /api/v2/filters",
    "POST /api/v2/filters/**",
    "PUT /api/v2/filters/**",
    "POST /api/v1/lists/{list}/accounts",
    "POST /api/v1/reports",
    "PUT /api/v1/statuses/{status}/interaction_policy",
    "POST /api/v1/admin/**",
    "PUT /api/v1/admin/**",
    "PATCH /api/v1/admin/**",
    "POST /api/v2/admin/**",
    "PUT /api/v2/admin/**",
    "PATCH /api/v2/admin/**",
    "DELETE /api/**",
];

/// **Mastodon** (terms checked 2026-11-03): the person's own server, at a
/// host they name ([`super::Asks::host`]); an access token from its
/// Development settings, as Bearer. Posting is a change under their rule,
/// and the point of connecting it, so it may be allowed always. Its terms
/// are its server's own rules: Mastodon gGmbH's bind only the servers it
/// runs. Never handed to an agent: those rules vary from server to server,
/// and mastodon.social's, as most, keep your login to yourself.
fn mastodon() -> Entry {
    Entry {
        description: Description {
            id: id("mastodon"),
            name: "Mastodon".into(),
            about: "Your Mastodon account, timelines and posts, on your own server.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["MASTODON_ACCESS_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: None,
                path: "/api/v1/accounts/verify_credentials".into(),
                query: None,
                name_at: Some("/acct".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(MASTODON_ALWAYS_ASK),
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://docs.joinmastodon.org/client/token/".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: a Mastodon server's rules are its own operator's, on its \
                 about page; Mastodon gGmbH's terms bind only the servers it runs, such as \
                 mastodon.social. They vary, so its token is never handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Asks {
                host: Some(Ask {
                    label: "Your Mastodon server".into(),
                    template: None,
                    env: vec!["MASTODON_HOST".into()],
                    url_env: vec![],
                    path: false,
                    value: None,
                }),
                ..Default::default()
            },
        },
        key_page: "https://docs.joinmastodon.org/client/token/".into(),
        key_how: "On your server, open Preferences, then Development, and make a new \
                  application with only the scopes your agents need, and read:accounts (profile \
                  on Mastodon 4.3 and later), which Setup's check reads. Copy its access token, \
                  and give your server's address beside it."
            .into(),
        // **What a person may always allow**: posting, favourites, boosts,
        // bookmarks and media.
        always: routes(&[
            "POST /api/v1/statuses",
            "POST /api/v1/statuses/{status}/favourite",
            "POST /api/v1/statuses/{status}/reblog",
            "POST /api/v1/statuses/{status}/bookmark",
            "POST /api/v2/media",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        // **Every read** (j2's B2 on #1462): nearly every answer is
        // somebody else's posts, bios or names.
        others_writing: routes(&["GET /api/**"]),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::SocialMessages,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **What always asks at Trello** (D4; its REST API reference,
/// 2026-11-03): webhooks, its own token's among them, and tokens deleted;
/// board and organization members; a board's or organization's settings,
/// such as making a board public; Power-Ups; a board's email and calendar
/// keys; exports; enterprises; batches, which wrap anything; and every
/// deletion.
const TRELLO_ALWAYS_ASK: &[&str] = &[
    "POST /1/webhooks",
    "PUT /1/webhooks/{webhook}",
    "POST /1/tokens/{token}/webhooks",
    "PUT /1/tokens/{token}/webhooks/{webhook}",
    "PUT /1/boards/{board}/members",
    "PUT /1/boards/{board}/members/{member}",
    "PUT /1/boards/{board}/memberships/{membership}",
    "PUT /1/organizations/{org}/members",
    "PUT /1/organizations/{org}/members/{member}",
    "PUT /1/boards/{board}",
    "PUT /1/organizations/{org}",
    "POST /1/boards/{board}/boardPlugins",
    "POST /1/boards/{board}/emailKey/generate",
    "POST /1/boards/{board}/calendarKey/generate",
    "POST /1/organizations/{org}/exports",
    "POST /1/enterprises/**",
    "PUT /1/enterprises/**",
    "GET /1/batch",
    "DELETE /1/**",
];

/// **What Trello reads that's others' writing**: cards, their comments and
/// attachments, boards' actions, searches and notifications.
const TRELLO_OTHERS_WRITING: &[&str] = &[
    "GET /1/cards/{card}",
    "GET /1/cards/{card}/actions",
    "GET /1/cards/{card}/attachments",
    "GET /1/boards/{board}/cards",
    "GET /1/boards/{board}/actions",
    "GET /1/lists/{list}/cards",
    "GET /1/search",
    "GET /1/members/{member}/notifications",
];

/// **Trello** (terms checked 2026-11-03): the person's own API key, from a
/// Power-Up they make, beside their token. The key names the Power-Up and
/// isn't a secret, so its tools send it themselves ([`Asks::value`]); the
/// token goes in the `token` query parameter, as most of Trello's tools send
/// it. Never handed to an agent: Atlassian's Developer Terms, which cover
/// Trello's API, forbid sharing access keys with a third party (§2.1). Each
/// person brings their own key and token, so an install serving several
/// people isn't one app collecting their tokens: offered on every install.
fn trello() -> Entry {
    Entry {
        description: Description {
            id: id("trello"),
            name: "Trello".into(),
            about: "Your Trello boards, lists and cards, through Trello's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.trello.com")],
            private_host: None,
            placement: Placement::Query {
                name: "token".into(),
            },
            placeholder: Placeholder {
                env: vec!["TRELLO_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: None,
                path: "/1/members/me?key={value}".into(),
                query: None,
                name_at: Some("/fullName".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(TRELLO_ALWAYS_ASK),
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page("https://trello.com/my/account".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Atlassian's Developer Terms cover Trello's API and forbid \
                 sharing access keys with a third party (§2.1), so it's never handed to an agent. \
                 You bring your own API key and token."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Asks {
                value: Some(Ask {
                    label: "Your Power-Up's API key".into(),
                    template: None,
                    env: vec!["TRELLO_API_KEY".into()],
                    value: None,
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
        key_page: "https://trello.com/power-ups/admin".into(),
        key_how: "Make a Power-Up there for yourself, and copy its API key into the field here. \
                  Then follow the Token link beside it, say yes, and paste the token it shows."
            .into(),
        // **What a person may always allow**: cards made or changed,
        // comments, checklist items and labels.
        always: routes(&[
            "POST /1/cards",
            "PUT /1/cards/{card}",
            "POST /1/cards/{card}/actions/comments",
            "POST /1/checklists/{checklist}/checkItems",
            "POST /1/cards/{card}/idLabels",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(TRELLO_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **What always asks at S3-compatible storage** (step 18c; S3's API
/// reference, 2026-11-04), by the query S3 names a bucket's settings with:
/// what opens a bucket or its objects to others or sends them elsewhere --
/// its policy and ACLs, CORS, public access block and ownership, website,
/// replication, notifications and logging -- what expires or locks them --
/// its lifecycle, object lock, retention and legal hold -- its encryption
/// and versioning, and deleting a bucket: `DELETE /{bucket}` by its path,
/// `DELETE /` at its own host (an object at the top of a bucket's own host
/// asks too). **A canned ACL or a grant in a change's headers always asks
/// as well**, in the way out.
const S3_ALWAYS_ASK: &[&str] = &[
    "PUT /**?policy",
    "DELETE /**?policy",
    "PUT /**?acl",
    "PUT /**?cors",
    "DELETE /**?cors",
    "PUT /**?publicAccessBlock",
    "DELETE /**?publicAccessBlock",
    "PUT /**?ownershipControls",
    "DELETE /**?ownershipControls",
    "PUT /**?website",
    "DELETE /**?website",
    "PUT /**?replication",
    "DELETE /**?replication",
    "PUT /**?notification",
    "PUT /**?logging",
    "PUT /**?lifecycle",
    "DELETE /**?lifecycle",
    "PUT /**?object-lock",
    "PUT /**?retention",
    "PUT /**?legal-hold",
    "PUT /**?encryption",
    "DELETE /**?encryption",
    "PUT /**?versioning",
    "DELETE /",
    "DELETE /*",
];

/// **Cloudflare R2** (step 18c; Yuki, 2026-11-01): an R2 API token's access
/// key id and secret, signed with SigV4 by `aws`, `rclone` and the like. The
/// sandbox holds the key id as it is, and a placeholder in place of the
/// secret; the way out signs each request again. Its host is the person's
/// account's, `<account id>.r2.cloudflarestorage.com`, and its buckets' in
/// front of that. Every object it reads counts as others' writing: a
/// bucket can hold anything anyone put in it.
fn cloudflare_r2() -> Entry {
    Entry {
        description: Description {
            id: id("cloudflare-r2"),
            name: "Cloudflare R2".into(),
            about: "Your R2 buckets and their objects, through R2's S3 API, with aws, rclone or any \
                    tool that signs with AWS's keys (its region is auto)."
                .into(),
            kind: Kind::WebApi,
            engine: Engine::SigV4,
            hosts: vec![],
            private_host: None,
            placement: Placement::SigV4,
            placeholder: Placeholder {
                env: vec!["AWS_SECRET_ACCESS_KEY".into()],
                shape: Shape::Plain,
            },
            // **Checked by a bucket that isn't there** (#1935 section 3, step
            // 2; j2 on #2136), signed as `call_api` signs. R2 checks the
            // signature before the bucket, so the right key gets `404
            // NoSuchBucket`, a wrong secret `403 SignatureDoesNotMatch` and a
            // made-up key `401` (MEASURED on R2, 2 Dec 2026). Listing every
            // bucket can't tell them apart: a wrong secret gets
            // `AccessDenied` there, as a token for some buckets does.
            test: Some(TestRequest {
                host: None,
                path: "/vilago-setup-check".into(),
                query: None,
                name_at: None,
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(S3_ALWAYS_ASK),
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://dash.cloudflare.com/?to=/:account/r2/api-tokens".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-04: an R2 token is a Cloudflare API token, under the Self-Serve \
                 Subscription Agreement Cloudflare's entry was checked against (12 Sep 2025, §2.3: \
                 kept confidential, and you answer for its use). Never handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Asks {
                site: Some(Ask {
                    label: "Your Cloudflare account ID".into(),
                    template: Some("{site}.r2.cloudflarestorage.com".into()),
                    env: vec![],
                    url_env: vec!["AWS_ENDPOINT_URL_S3".into()],
                    path: false,
                    value: None,
                }),
                value: Some(Ask {
                    label: "The token's Access Key ID".into(),
                    template: None,
                    env: vec!["AWS_ACCESS_KEY_ID".into()],
                    value: None,
                    ..Default::default()
                }),
                // **R2's own region, never asked** (step 18c, profiles):
                // `auto`, which AWS's tools need to sign at all.
                region: Some(aws_region(Some("auto"))),
                username: None,
                host: None,
            },
        },
        key_page: "https://dash.cloudflare.com/?to=/:account/r2/api-tokens".into(),
        key_how: "Create an R2 API token with Object Read & Write (or Object Read only), for just the \
                  buckets your agents may use, with a TTL. Copy your account ID and its Access Key ID \
                  into the fields here, and paste its Secret Access Key."
            .into(),
        // **What a person may always allow**: objects put, uploaded in parts
        // and deleted.
        always: routes(&[
            "PUT /{bucket}/**",
            "POST /{bucket}/**",
            "DELETE /{bucket}/**",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(&["GET /**"]),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: true,
        row_of: Some(id("cloudflare")),
    }
}

/// **What reads at the AWS APIs that name their operations** (step 18c,
/// part 2; each service's API reference, 2026-11-05), service by service:
/// the verbs AWS names its reads with -- `Describe`, `List`, `Get`,
/// `BatchGet` -- where none of that service's so named changes anything or
/// mints a key, and the few reads named otherwise. **Only where the way
/// out reads an operation's name** (its `aws::NAMED`); its REST APIs, S3's
/// and Lambda's among them, read by method. A service with none here has
/// every operation ruled a change.
const AWS_READS: &[&str] = &[
    "OP ec2:Describe*",
    "OP ec2:Get*",
    "OP iam:Get*",
    "OP iam:List*",
    "OP iam:Simulate*",
    "OP sts:GetCallerIdentity",
    "OP sts:GetAccessKeyInfo",
    "OP sts:DecodeAuthorizationMessage",
    "OP sns:Get*",
    "OP sns:List*",
    "OP rds:Describe*",
    "OP rds:List*",
    "OP cloudformation:Describe*",
    "OP cloudformation:Get*",
    "OP cloudformation:List*",
    "OP cloudformation:ValidateTemplate",
    "OP autoscaling:Describe*",
    "OP elasticloadbalancing:Describe*",
    "OP elasticache:Describe*",
    "OP elasticache:List*",
    "OP redshift:Describe*",
    "OP monitoring:Describe*",
    "OP monitoring:Get*",
    "OP monitoring:List*",
    "OP sqs:GetQueueUrl",
    "OP sqs:GetQueueAttributes",
    "OP sqs:List*",
    "OP dynamodb:Describe*",
    "OP dynamodb:List*",
    "OP dynamodb:GetItem",
    "OP dynamodb:BatchGetItem",
    "OP dynamodb:Query",
    "OP dynamodb:Scan",
    "OP kms:Describe*",
    "OP kms:Get*",
    "OP kms:List*",
    "OP logs:Describe*",
    "OP logs:Get*",
    "OP logs:List*",
    "OP logs:FilterLogEvents",
    "OP logs:StartQuery",
    "OP logs:TestMetricFilter",
    "OP ssm:Describe*",
    "OP ssm:Get*",
    "OP ssm:List*",
    "OP secretsmanager:Describe*",
    "OP secretsmanager:Get*",
    "OP secretsmanager:List*",
    "OP ecs:Describe*",
    "OP ecs:List*",
    "OP ecr:Describe*",
    "OP ecr:Get*",
    "OP ecr:List*",
    "OP ecr:BatchGetImage",
    "OP ecr:BatchCheckLayerAvailability",
    "OP events:Describe*",
    "OP events:List*",
    "OP events:TestEventPattern",
    "OP states:Describe*",
    "OP states:Get*",
    "OP states:List*",
    "OP kinesis:Describe*",
    "OP kinesis:Get*",
    "OP kinesis:List*",
    "OP firehose:Describe*",
    "OP firehose:List*",
    "OP cloudtrail:Describe*",
    "OP cloudtrail:Get*",
    "OP cloudtrail:List*",
    "OP cloudtrail:LookupEvents",
    "OP organizations:Describe*",
    "OP organizations:List*",
    "OP athena:Get*",
    "OP athena:List*",
    "OP athena:BatchGet*",
    "OP glue:Get*",
    "OP glue:BatchGet*",
    "OP glue:SearchTables",
    "OP codebuild:BatchGet*",
    "OP codebuild:Describe*",
    "OP codebuild:List*",
    "OP acm:Describe*",
    "OP acm:Get*",
    "OP acm:List*",
];

/// **AWS's reads that hand over a secret or claim work** (step 18c, part
/// 2), changes though their verb reads: a secret's value, a parameter
/// that may be a SecureString decrypted, a Windows instance's password, a
/// Glue connection's, and a Step Functions activity's task, which the read
/// takes for itself. **And, from every read's output in botocore's models
/// (1.43.124, j2's B1 on #1468):** a VPN's pre-shared keys, in its
/// connections and its device's sample configuration; a Verified Access
/// trust provider's OIDC client secret; Firehose's Splunk token; a Glue
/// job's source-control token; and a CodeBuild project's webhook secret.
const AWS_SECRET_READS: &[&str] = &[
    "OP secretsmanager:GetSecretValue",
    "OP secretsmanager:BatchGetSecretValue",
    "OP ssm:GetParameter",
    "OP ssm:GetParameters",
    "OP ssm:GetParametersByPath",
    "OP ssm:GetParameterHistory",
    "OP ec2:GetPasswordData",
    "OP glue:GetConnection",
    "OP glue:GetConnections",
    "OP states:GetActivityTask",
    "OP ec2:DescribeVpnConnections",
    "OP ec2:GetVpnConnectionDeviceSampleConfiguration",
    "OP ec2:DescribeVerifiedAccessTrustProviders",
    "OP firehose:DescribeDeliveryStream",
    "OP glue:GetJob",
    "OP glue:GetJobs",
    "OP glue:BatchGetJobs",
    "OP codebuild:BatchGetProjects",
];

/// **What always asks at AWS** (step 18c, part 2; D4), beside S3's
/// ([`S3_ALWAYS_ASK`]):
/// - **who may do what**: every IAM, STS and Organizations operation but
///   their reads, and anywhere a policy, a permission, a grant or a
///   security group's ingress (`OP *:*Policy*`, `OP *:Authorize*`);
/// - **a key or a way in handed out**: ECR's login token, Redshift's
///   database credentials, ACM's private key and its ACME account's binding
///   key, SSM's just-in-time AWS credentials, an Athena or Glue session's
///   token, their dashboards' and a notebook's signed addresses, an EC2 key
///   pair, an instance profile, Instance Connect's keys, a shell on an
///   instance or a container, and commands run on instances;
/// - **shared with other accounts**: an EC2 or RDS snapshot's, and an
///   AMI's, attributes;
/// - **what can't be taken back**: a table, a database, a stack, a key, a
///   secret, a log group, a repository, a stream, a queue, a topic, an
///   instance, a volume or a snapshot deleted;
/// - **Lambda's, by route** (REST): a function's policy and its public
///   address, a layer's policy, and a function deleted.
///
/// A whole name always asks, whatever the reads say; a family (`*`) where
/// no read names it, so `OP kms:GetKeyPolicy` reads.
const AWS_ALWAYS_ASK: &[&str] = &[
    "OP iam:*",
    "OP sts:*",
    "OP organizations:*",
    "OP ec2-instance-connect:*",
    "OP *:*Policy*",
    "OP *:*Permission*",
    "OP *:*Grant*",
    "OP *:Authorize*",
    "OP ecr:GetAuthorizationToken",
    "OP redshift:GetClusterCredentials",
    "OP redshift:GetClusterCredentialsWithIAM",
    "OP acm:ExportCertificate",
    "OP acm:GetAcmeExternalAccountBindingCredentials",
    "OP ssm:GetAccessToken",
    "OP athena:GetSessionEndpoint",
    "OP athena:GetResourceDashboard",
    "OP athena:CreatePresignedNotebookUrl",
    "OP glue:GetSessionEndpoint",
    "OP glue:GetDashboardUrl",
    "OP ssm:SendCommand",
    "OP ec2:CreateKeyPair",
    "OP ec2:ImportKeyPair",
    "OP ec2:AssociateIamInstanceProfile",
    "OP ec2:ReplaceIamInstanceProfileAssociation",
    "OP ssm:StartSession",
    "OP ecs:ExecuteCommand",
    "OP ec2:ModifySnapshotAttribute",
    "OP ec2:ModifyImageAttribute",
    "OP rds:ModifyDBSnapshotAttribute",
    "OP rds:ModifyDBClusterSnapshotAttribute",
    "OP dynamodb:DeleteTable",
    "OP rds:DeleteDBInstance",
    "OP rds:DeleteDBCluster",
    "OP cloudformation:DeleteStack",
    "OP kms:ScheduleKeyDeletion",
    "OP secretsmanager:DeleteSecret",
    "OP logs:DeleteLogGroup",
    "OP ecr:DeleteRepository",
    "OP kinesis:DeleteStream",
    "OP sqs:DeleteQueue",
    "OP sns:DeleteTopic",
    "OP ec2:TerminateInstances",
    "OP ec2:DeleteVolume",
    "OP ec2:DeleteSnapshot",
    "POST /2015-03-31/functions/{function}/policy",
    "DELETE /2015-03-31/functions/{function}/policy/{statement}",
    "POST /2021-10-31/functions/{function}/url",
    "PUT /2021-10-31/functions/{function}/url",
    "POST /2018-10-31/layers/{layer}/versions/{version}/policy",
    "DELETE /2015-03-31/functions/{function}",
];

/// **What AWS reads that's others' writing** (step 18c, part 2): every
/// REST read, S3's objects among them, and the items, messages, records
/// and log lines its other APIs hand back.
const AWS_OTHERS_WRITING: &[&str] = &[
    "GET /**",
    "OP dynamodb:GetItem",
    "OP dynamodb:BatchGetItem",
    "OP dynamodb:Query",
    "OP dynamodb:Scan",
    "OP sqs:ReceiveMessage",
    "OP logs:GetLogEvents",
    "OP logs:FilterLogEvents",
    "OP logs:GetQueryResults",
    "OP kinesis:GetRecords",
    "OP athena:GetQueryResults",
];

/// **Amazon Web Services** (step 18c, part 2; Yuki, 2026-11-05: "keep
/// going"): an IAM access key's id and secret, signed with SigV4 by `aws`
/// and every AWS SDK. The sandbox holds the key id as it is and a
/// placeholder for the secret; the way out signs each request again. Its
/// host is AWS's own domain, which signs for AWS's API endpoints under it
/// and no other name there (the way out's `aws::endpoint`): S3's buckets,
/// virtual-hosted or by path, and any region. **Its query and JSON APIs
/// are ruled by the operation they name** (`OP service:Name`), its REST
/// APIs by method and route. One key that signs with AWS's at a time:
/// it and R2's set the same variables.
/// **The region an AWS-signing entry's tools sign for** (step 18c,
/// profiles), in AWS's own variables: `fixed`, the service's own and never
/// asked (R2's `auto`), or a person's default, asked.
fn aws_region(fixed: Option<&str>) -> Ask {
    Ask {
        label: "Your default region, such as us-east-1 (optional)".into(),
        template: None,
        env: vec!["AWS_REGION".into(), "AWS_DEFAULT_REGION".into()],
        value: fixed.map(str::to_string),
        ..Default::default()
    }
}

fn aws() -> Entry {
    let mut always_ask = routes(S3_ALWAYS_ASK);
    always_ask.extend(routes(AWS_ALWAYS_ASK));
    Entry {
        description: Description {
            id: id("aws"),
            name: "Amazon Web Services".into(),
            about:
                "Your AWS account through its APIs -- S3, EC2, Lambda, DynamoDB, IAM and the rest \
                    -- with aws or any tool that signs with AWS's keys, in the region you give \
                    here or the one they name."
                    .into(),
            kind: Kind::WebApi,
            engine: Engine::SigV4,
            hosts: vec![host("amazonaws.com")],
            private_host: None,
            placement: Placement::SigV4,
            placeholder: Placeholder {
                env: vec!["AWS_SECRET_ACCESS_KEY".into()],
                shape: Shape::Plain,
            },
            // **Checked by STS's `GetCallerIdentity`** (#1935 section 3, step
            // 2), which any key may call, signed as `call_api` signs: its
            // ARN, where STS answers in JSON, as it's asked to.
            test: Some(TestRequest {
                host: Some(host("sts.amazonaws.com")),
                path: "/?Action=GetCallerIdentity&Version=2011-06-15".into(),
                query: None,
                name_at: Some("/GetCallerIdentityResponse/GetCallerIdentityResult/Arn".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask,
            reads: routes(AWS_READS),
            changes: routes(AWS_SECRET_READS),
            groups: false,
            revoke: Some(Revoke::Page(
                "https://console.aws.amazon.com/iam/home#/users".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-05: the AWS Customer Agreement (updated 29 Oct 2026) keeps keys \
                 for your internal use, which may be disclosed to agents working for you (§2.4), \
                 and you answer for your account's use (§2.1). Never handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Asks {
                value: Some(Ask {
                    label: "The access key's ID".into(),
                    template: None,
                    env: vec!["AWS_ACCESS_KEY_ID".into()],
                    value: None,
                    ..Default::default()
                }),
                // **A default region, asked and optional** (step 18c,
                // profiles): left empty, agents name one each time.
                region: Some(aws_region(None)),
                ..Default::default()
            },
        },
        key_page: "https://console.aws.amazon.com/iam/home#/users".into(),
        key_how: "In IAM, create a user just for your agents, with only the permissions they need \
                  (ReadOnlyAccess is a good start), never your root user. Under its Security \
                  credentials, create an access key for an application running outside AWS. Copy \
                  its Access key ID into the field here, and paste its Secret access key."
            .into(),
        // **Nothing always**: a query or JSON API sends every operation to
        // one path, and S3's routes would cover other REST APIs' too.
        always: vec![],
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(AWS_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: false,
        // **What bills while it exists** (#2027): instances, spot requests
        // and fleets, EBS volumes, RDS instances and clusters made or
        // restored, a load balancer of either kind (one name, `elb` and
        // `elbv2`), and EKS's clusters and node groups, by their REST
        // routes, as EKS names no operation.
        money: routes(&[
            "OP ec2:RunInstances",
            "OP ec2:RequestSpotInstances",
            "OP ec2:RequestSpotFleet",
            "OP ec2:CreateFleet",
            "OP ec2:CreateVolume",
            "OP rds:CreateDBInstance",
            "OP rds:CreateDBInstanceReadReplica",
            "OP rds:CreateDBCluster",
            "OP rds:RestoreDBInstanceFromDBSnapshot",
            "OP rds:RestoreDBInstanceToPointInTime",
            "OP rds:RestoreDBClusterFromSnapshot",
            "OP rds:RestoreDBClusterToPointInTime",
            "OP elasticloadbalancing:CreateLoadBalancer",
            "POST /clusters",
            "POST /clusters/{cluster}/node-groups",
            "OP route53domains:RegisterDomain",
            "OP route53domains:TransferDomain",
            "OP route53domains:RenewDomain",
            "OP ec2:PurchaseReservedInstancesOffering",
            "OP ec2:PurchaseHostReservation",
            "OP ec2:PurchaseScheduledInstances",
            "OP ec2:PurchaseCapacityBlock",
            "OP savingsplans:CreateSavingsPlan",
            "OP rds:PurchaseReservedDBInstancesOffering",
            "OP elasticache:PurchaseReservedCacheNodesOffering",
            "OP redshift:PurchaseReservedNodeOffering",
            // **What bills by the hour while it exists** (j2's 4 on #2054):
            // an Elastic IP, a NAT or transit gateway, a VPN, a cache, a
            // warehouse, a search domain, a notebook or endpoint, a
            // Fargate service, a Lightsail instance or database.
            "OP ec2:AllocateAddress",
            "OP ec2:CreateNatGateway",
            "OP ec2:CreateTransitGateway",
            "OP ec2:CreateVpnConnection",
            "OP ec2:CreateClientVpnEndpoint",
            "OP elasticache:CreateCacheCluster",
            "OP elasticache:CreateReplicationGroup",
            "OP elasticache:CreateServerlessCache",
            "OP redshift:CreateCluster",
            "POST /2021-01-01/opensearch/domain",
            "POST /2015-01-01/es/domain",
            "OP sagemaker:CreateNotebookInstance",
            "OP sagemaker:CreateEndpoint",
            "OP ecs:CreateService",
            "OP lightsail:CreateInstances",
            "OP lightsail:CreateRelationalDatabase",
        ]),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **What always asks at Airtable** (D4; its Web API reference,
/// 2026-11-03): everything under `/v0/meta` that changes -- bases,
/// workspaces, tables and fields, views, collaborators, invites, shares and
/// enterprise users -- webhooks, which send its data elsewhere, and records
/// deleted or replaced whole.
const AIRTABLE_ALWAYS_ASK: &[&str] = &[
    "POST /v0/meta/**",
    "PATCH /v0/meta/**",
    "PUT /v0/meta/**",
    "DELETE /v0/meta/**",
    "POST /v0/bases/{base}/webhooks",
    "POST /v0/bases/{base}/webhooks/**",
    "DELETE /v0/bases/{base}/webhooks/{webhook}",
    "DELETE /v0/{base}/{table}",
    "DELETE /v0/{base}/{table}/{record}",
    "PUT /v0/{base}/{table}",
    "PUT /v0/{base}/{table}/{record}",
];

/// **What Airtable reads that's others' writing**: its records, a POST
/// that only lists them, their comments, and webhooks' payloads.
const AIRTABLE_OTHERS_WRITING: &[&str] = &[
    "GET /v0/{base}/{table}",
    "GET /v0/{base}/{table}/{record}",
    "POST /v0/{base}/{table}/listRecords",
    "GET /v0/{base}/{table}/{record}/comments",
    "GET /v0/bases/{base}/webhooks/{webhook}/payloads",
];

/// **Airtable** (terms checked 2026-11-03): a personal access token, as
/// Bearer, at its API and its attachments' upload host. Its Developer Terms
/// keep users' personal access tokens from integrations, and its licence is
/// non-transferable (ToS §4.1): so it's offered only on an install that
/// serves one person, and never handed to an agent.
fn airtable() -> Entry {
    Entry {
        description: Description {
            id: id("airtable"),
            name: "Airtable".into(),
            about: "Your Airtable bases, records and comments, through Airtable's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.airtable.com"), host("content.airtable.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["AIRTABLE_API_KEY".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.airtable.com")),
                path: "/v0/meta/whoami".into(),
                query: None,
                name_at: Some("/email".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(AIRTABLE_ALWAYS_ASK),
            // **A POST that only lists records.**
            reads: routes(&["POST /v0/{base}/{table}/listRecords"]),
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page("https://airtable.com/create/tokens".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Airtable's Developer Terms keep users' personal access \
                 tokens from integrations, and its API licence is non-transferable (ToS §4.1), so \
                 it's offered only on an install that serves one person, never handed to an \
                 agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://airtable.com/create/tokens".into(),
        key_how: "Create a personal access token with the scopes and bases your agents need: \
                  data.records:read and schema.bases:read alone keep it to reading. Add \
                  user.email:read so Setup can say whose it is."
            .into(),
        // **What a person may always allow**: records made or changed, and
        // comments.
        always: routes(&[
            "POST /v0/{base}/{table}",
            "PATCH /v0/{base}/{table}",
            "PATCH /v0/{base}/{table}/{record}",
            "POST /v0/{base}/{table}/{record}/comments",
            "PATCH /v0/{base}/{table}/{record}/comments/{comment}",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(AIRTABLE_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::FilesData,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **What always asks at Asana** (D4; its API reference, 2026-11-03):
/// webhooks; people added, removed or followed in, and memberships; a
/// project's, portfolio's, goal's or custom field's settings and deletion,
/// and a task's deletion; duplicates and templates; exports; attachments,
/// which take any address; rules run; batches, which wrap anything; and a
/// workspace's settings.
const ASANA_ALWAYS_ASK: &[&str] = &[
    "POST /api/1.0/webhooks",
    "PUT /api/1.0/webhooks/{webhook}",
    "DELETE /api/1.0/webhooks/{webhook}",
    "POST /api/1.0/workspaces/{workspace}/addUser",
    "POST /api/1.0/workspaces/{workspace}/removeUser",
    "PUT /api/1.0/workspaces/{workspace}",
    "POST /api/1.0/teams/{team}/addUser",
    "POST /api/1.0/teams/{team}/removeUser",
    "POST /api/1.0/projects/{project}/addMembers",
    "POST /api/1.0/projects/{project}/removeMembers",
    "POST /api/1.0/projects/{project}/addFollowers",
    "POST /api/1.0/projects/{project}/removeFollowers",
    "POST /api/1.0/portfolios/{portfolio}/addMembers",
    "POST /api/1.0/portfolios/{portfolio}/removeMembers",
    "POST /api/1.0/goals/{goal}/addFollowers",
    "POST /api/1.0/goals/{goal}/removeFollowers",
    "POST /api/1.0/tasks/{task}/addFollowers",
    "POST /api/1.0/memberships",
    "PUT /api/1.0/memberships/{membership}",
    "DELETE /api/1.0/memberships/{membership}",
    "POST /api/1.0/access_requests/{request}/approve",
    "PUT /api/1.0/projects/{project}",
    "DELETE /api/1.0/projects/{project}",
    "PUT /api/1.0/portfolios/{portfolio}",
    "DELETE /api/1.0/portfolios/{portfolio}",
    "PUT /api/1.0/goals/{goal}",
    "DELETE /api/1.0/goals/{goal}",
    "PUT /api/1.0/custom_fields/{field}",
    "DELETE /api/1.0/custom_fields/{field}",
    "DELETE /api/1.0/tasks/{task}",
    "POST /api/1.0/projects/{project}/duplicate",
    "POST /api/1.0/tasks/{task}/duplicate",
    "POST /api/1.0/projects/{project}/saveAsTemplate",
    "POST /api/1.0/organization_exports",
    "POST /api/1.0/exports/**",
    "POST /api/1.0/attachments",
    "POST /api/1.0/rule_triggers/{rule}/run",
    "POST /api/1.0/batch",
];

/// **What Asana reads that's others' writing**: tasks, their stories and
/// attachments, project briefs, status updates, searches, events and the
/// audit log.
const ASANA_OTHERS_WRITING: &[&str] = &[
    "GET /api/1.0/tasks",
    "GET /api/1.0/tasks/**",
    "GET /api/1.0/projects/{project}/tasks",
    "GET /api/1.0/sections/{section}/tasks",
    "GET /api/1.0/tags/{tag}/tasks",
    "GET /api/1.0/user_task_lists/{list}/tasks",
    "GET /api/1.0/stories/{story}",
    "GET /api/1.0/attachments",
    "GET /api/1.0/attachments/{attachment}",
    "GET /api/1.0/project_briefs/{brief}",
    "GET /api/1.0/status_updates",
    "GET /api/1.0/status_updates/{update}",
    "GET /api/1.0/workspaces/{workspace}/tasks/search",
    "GET /api/1.0/workspaces/{workspace}/typeahead",
    "GET /api/1.0/events",
    "GET /api/1.0/workspaces/{workspace}/audit_log_events",
];

/// **Asana** (terms checked 2026-11-03): a personal access token, as
/// Bearer. Its API Terms make tokens Confidential Information, kept from
/// third parties, and its API reference asks apps for several people to
/// use OAuth: so it's offered only on an install that serves one person,
/// and never handed to an agent.
fn asana() -> Entry {
    Entry {
        description: Description {
            id: id("asana"),
            name: "Asana".into(),
            about: "Your Asana tasks, projects and comments, through Asana's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("app.asana.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["ASANA_ACCESS_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: None,
                path: "/api/1.0/users/me".into(),
                query: None,
                name_at: Some("/data/name".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(ASANA_ALWAYS_ASK),
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page("https://app.asana.com/0/my-apps".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Asana's API Terms (14 Mar 2022) keep tokens from third \
                 parties, and its API asks apps for several people to use OAuth, so it's \
                 offered only on an install that serves one person, never handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://app.asana.com/0/my-apps".into(),
        key_how: "Create a personal access token. It reaches everything your account can, \
                  since Asana's tokens have no narrower kind."
            .into(),
        // **What a person may always allow**: tasks and subtasks made,
        // changed and commented on, and moved between sections.
        always: routes(&[
            "POST /api/1.0/tasks",
            "PUT /api/1.0/tasks/{task}",
            "POST /api/1.0/tasks/{task}/stories",
            "POST /api/1.0/tasks/{task}/subtasks",
            "POST /api/1.0/sections/{section}/addTask",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(ASANA_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: true,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **Fastmail's MCP server** (terms checked 2026-11-03; measured the same
/// day, `docs/2026-11-03-oauth-airtable-asana-fastmail.md`): signed in to
/// through the browser on vilago's client document, so nothing is
/// registered and no key is pasted. Its tools are listed and pinned, each
/// under the person's rule and its own `readOnlyHint` (#917), which spares
/// it JMAP's one POST for every call. `offline_access` asks for the
/// refresh token. Never handed to an agent: its terms keep login details to
/// their person, and its API's use is non-transferable.
fn fastmail() -> Entry {
    let mcp = "https://api.fastmail.com/mcp";
    let revoke = Revoke::Page("https://app.fastmail.com/settings/security/integrations".into());
    Entry {
        description: Description {
            id: id("fastmail"),
            name: "Fastmail".into(),
            about: "Your Fastmail mail, contacts and calendars, through Fastmail's own MCP server."
                .into(),
            kind: Kind::RemoteMcp { url: mcp.into() },
            engine: Engine::CodeWithPkce,
            hosts: vec![host("api.fastmail.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec![],
                shape: Shape::Plain,
            },
            test: None,
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(revoke.clone()),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Fastmail asks an app for others to sign in by OAuth, which \
                 this is; its terms keep login details to you (ToS §2) and its API's use \
                 non-transferable, so it's never handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://app.fastmail.com/settings/security/integrations".into(),
        key_how: "Sign in to Fastmail on its own page and say yes to vilago, then paste back the \
                  address it ends on."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: false,
        code: Some(CodeSignIn {
            operators_app: None,
            found_at: Discovery::Resource(mcp.into()),
            scopes: vec![
                "https://www.fastmail.com/dev/mcp".into(),
                "offline_access".into(),
            ],
            revoke,
        }),
        device: None,
        pastes: false,
        others_writing: vec![],
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::SocialMessages,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **Airtable's MCP server** (terms checked 2026-11-03; measured the same
/// day): signed in to through the browser on vilago's client document, at
/// its sign-in server on airtable.com. Its resource metadata names its
/// origin, `https://mcp.airtable.com`, as the resource, so that's where its
/// sign-in is found and what its refresh names. OAuth is what Airtable asks
/// of an integration, so unlike its pasted token it's offered on every
/// install. Never handed to an agent: its licence is non-transferable (ToS
/// §4.1).
fn airtable_mcp() -> Entry {
    let mcp = "https://mcp.airtable.com/mcp";
    let revoke = Revoke::Page("https://airtable.com/account".into());
    Entry {
        description: Description {
            id: id("airtable-mcp"),
            name: "Airtable MCP".into(),
            about: "Your Airtable bases and records, through Airtable's own MCP server.".into(),
            kind: Kind::RemoteMcp { url: mcp.into() },
            engine: Engine::CodeWithPkce,
            hosts: vec![host("mcp.airtable.com"), host("airtable.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec![],
                shape: Shape::Plain,
            },
            test: None,
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(revoke.clone()),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Airtable's Developer Terms send integrations to OAuth, which \
                 this is, rather than users' personal tokens; its licence is non-transferable (ToS \
                 §4.1), so it's never handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://airtable.com/account".into(),
        key_how: "Sign in to Airtable on its own page, pick the bases your agents may use, and \
                  say yes to vilago, then paste back the address it ends on."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: false,
        code: Some(CodeSignIn {
            operators_app: None,
            found_at: Discovery::Resource("https://mcp.airtable.com".into()),
            scopes: [
                "data.records:read",
                "data.records:write",
                "schema.bases:read",
                "schema.bases:write",
                "data.recordComments:read",
                "data.recordComments:write",
                "workspacesAndBases:read",
            ]
            .map(String::from)
            .to_vec(),
            revoke,
        }),
        device: None,
        pastes: false,
        others_writing: vec![],
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::FilesData,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: Some(id("airtable")),
    }
}

/// **Sentry's MCP server** (step 11b; terms checked 2026-11-03): signed in
/// to through the browser on vilago's client document, never a pasted key.
/// Its tools are listed and pinned as any MCP server's are (step 9c), and
/// each runs under the person's rule and the `readOnlyHint` gate (#917):
/// an MCP server's calls aren't routes, so none is marked to always ask.
/// Never handed to an agent: its terms keep each user's credentials to
/// themselves (§2.2).
fn sentry() -> Entry {
    let mcp = "https://mcp.sentry.dev/mcp";
    let revoke = Revoke::Page("https://sentry.io/settings/account/security/".into());
    Entry {
        description: Description {
            id: id("sentry"),
            name: "Sentry".into(),
            about: "Your Sentry issues, events and projects, through Sentry's own MCP server."
                .into(),
            kind: Kind::RemoteMcp { url: mcp.into() },
            engine: Engine::CodeWithPkce,
            hosts: vec![host("mcp.sentry.dev")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec![],
                shape: Shape::Plain,
            },
            test: None,
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(revoke.clone()),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Sentry's MCP server takes any MCP client over OAuth. Its \
                 Terms of Service (3.0.0) allow internal business use (§2.1) and keep each user's \
                 credentials to themselves (§2.2), so it's never handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://mcp.sentry.dev/".into(),
        key_how: "Sign in to Sentry on its own page and say yes to vilago, then paste back the \
                  address it ends on."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: false,
        code: Some(CodeSignIn {
            operators_app: None,
            found_at: Discovery::Resource(mcp.into()),
            scopes: vec![],
            revoke,
        }),
        device: None,
        pastes: false,
        others_writing: vec![],
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **Google's app for its Workspace MCP servers** (#1503): one Cloud
/// project's Web client, the install's operator's, serving Gmail, Drive and
/// Calendar. Google takes neither client documents nor registrations, and
/// only clients with a secret (`accounts.google.com`'s metadata, read
/// 2026-11-09). It gives a refresh token only to `access_type=offline`, and
/// on signing in again only with `prompt=consent` too ("Configure the Google
/// Workspace MCP servers").
fn google_workspace_app() -> OperatorsApp {
    OperatorsApp {
        name: "google-workspace".into(),
        register: Register {
            page: "https://console.cloud.google.com/".into(),
            steps: [
                "Sign in to Google Cloud with an account in your Google Workspace domain, and make \
                 a project in its organization.",
                "Join the Google Workspace Developer Preview Program for it: Google's MCP servers \
                 are in preview.",
                "Under APIs & Services, turn on the Gmail API and the Gmail MCP API, the Google \
                 Drive API and the Drive MCP API, and the Google Calendar API and the Calendar \
                 MCP API.",
                "Under Google Auth Platform, give it a name and a support email, and pick \
                 Internal as its audience: only your domain's people sign in, and nobody signs \
                 in again every week.",
                "Under Clients, make a new Web application client. Tick Use this client for an \
                 AI-powered agent, and add https://auth.vilago.dev/oauth/cb as its redirect.",
                "Copy its client ID into config.toml as google-workspace under \
                 [ponto.client_ids], and its client secret, alone, into the file \
                 secrets/ponto-google-workspace in the install's folder, readable only by the \
                 harness. Setup offers Sign in with Gmail, Google Drive and Google Calendar \
                 from then on.",
                "If your domain limits third-party apps (Admin console, Security, API \
                 controls), mark the client ID as trusted there.",
            ]
            .map(String::from)
            .to_vec(),
        },
        authorize_with: vec![
            ("access_type".into(), "offline".into()),
            ("prompt".into(), "consent".into()),
        ],
    }
}

/// **One of Google's own Workspace MCP servers** (#1503; Yuki, 2026-11-09):
/// Gmail, Drive or Calendar at `https://<server>/mcp/v1`, signed in to
/// through the browser on the install's operator's app
/// ([`google_workspace_app`]), with a scope that only reads to start. Its
/// resource metadata names `accounts.google.com`, whose token endpoint is on
/// `oauth2.googleapis.com`, so both are its hosts. Each tool runs under the
/// person's rule and the `readOnlyHint` gate (#917), as any MCP server's
/// does. Never handed to an agent.
fn google_mcp(
    id_: &str,
    name: &str,
    server: &str,
    about: &str,
    scope: &str,
    category: Category,
) -> Entry {
    let mcp = format!("https://{server}/mcp/v1");
    let revoke = Revoke::Page("https://myaccount.google.com/connections".into());
    Entry {
        description: Description {
            id: id(id_),
            name: name.into(),
            about: about.into(),
            kind: Kind::RemoteMcp { url: mcp.clone() },
            engine: Engine::CodeWithPkce,
            hosts: vec![
                host(server),
                host("accounts.google.com"),
                host("oauth2.googleapis.com"),
            ],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec![],
                shape: Shape::Plain,
            },
            test: None,
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(revoke.clone()),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-09: Google's Workspace MCP servers are in its Developer Preview, \
                 and take the client of a Cloud project its owner registers, under Google's APIs \
                 Terms of Service and API Services User Data Policy, which the install's operator \
                 accepts in registering it. Never handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://accounts.google.com/".into(),
        key_how: "Sign in with your Google Workspace account on Google's own page and say yes, \
                  then paste back the address it ends on."
            .into(),
        always: vec![],
        asks_private_host: false,
        changes_freely: false,
        code: Some(CodeSignIn {
            found_at: Discovery::Resource(mcp),
            scopes: vec![scope.into()],
            revoke,
            operators_app: Some(google_workspace_app()),
        }),
        device: None,
        pastes: false,
        others_writing: vec![],
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category,
        hand_in: false,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **Gmail, through Google's own MCP server** (#1503): reading only, to
/// start -- it can't send mail at all.
fn gmail() -> Entry {
    google_mcp(
        "gmail",
        "Gmail",
        "gmailmcp.googleapis.com",
        "Your Google Workspace mail, read only, through Google's own Gmail MCP server.",
        "https://www.googleapis.com/auth/gmail.readonly",
        Category::SocialMessages,
    )
}

/// **Google Drive, through Google's own MCP server** (#1503): reading only,
/// to start.
fn google_drive() -> Entry {
    google_mcp(
        "google-drive",
        "Google Drive",
        "drivemcp.googleapis.com",
        "Your Google Workspace files, read only, through Google's own Drive MCP server.",
        "https://www.googleapis.com/auth/drive.readonly",
        Category::FilesData,
    )
}

/// **Google Calendar, through Google's own MCP server** (#1503): reading
/// only, to start.
fn google_calendar() -> Entry {
    google_mcp(
        "google-calendar",
        "Google Calendar",
        "calendarmcp.googleapis.com",
        "Your Google Workspace calendars, read only, through Google's own Calendar MCP server.",
        "https://www.googleapis.com/auth/calendar.readonly",
        Category::MeetingsNotes,
    )
}

/// **What always asks at Hetzner Cloud** (D4; its API's OpenAPI file,
/// 2026-11-03). Its root passwords come back only from these POSTs.
const HETZNER_ALWAYS_ASK: &[&str] = &[
    // Keys, and a server made: it costs, and its user data runs code.
    "POST /v1/ssh_keys",
    "POST /v1/servers",
    // A server's root password reset or shown, its rescue system, console or
    // ISO, its rebuild; its backups turned off, its network or reverse DNS.
    "POST /v1/servers/{id}/actions/reset_password",
    "POST /v1/servers/{id}/actions/enable_rescue",
    "POST /v1/servers/{id}/actions/request_console",
    "POST /v1/servers/{id}/actions/attach_iso",
    "POST /v1/servers/{id}/actions/rebuild",
    "POST /v1/servers/{id}/actions/disable_backup",
    "POST /v1/servers/{id}/actions/attach_to_network",
    "POST /v1/servers/{id}/actions/change_dns_ptr",
    // Protection turned off, which lets anything be deleted.
    "POST /v1/{kind}/{id}/actions/change_protection",
    // Firewalls, addresses, load balancers, certificates and networks: what
    // can open a server or move its traffic.
    "POST /v1/firewalls",
    "PUT /v1/firewalls/{id}",
    "POST /v1/firewalls/{id}/actions/**",
    "POST /v1/primary_ips/{id}/actions/assign",
    "POST /v1/floating_ips/{id}/actions/assign",
    "POST /v1/load_balancers",
    "PUT /v1/load_balancers/{id}",
    "POST /v1/load_balancers/{id}/actions/**",
    "POST /v1/certificates",
    "POST /v1/certificates/{id}/actions/retry",
    "POST /v1/networks",
    "PUT /v1/networks/{id}",
    "POST /v1/networks/{id}/actions/**",
    // DNS, which can send a domain's web and mail elsewhere.
    "POST /v1/zones",
    "PUT /v1/zones/{zone}",
    "POST /v1/zones/{zone}/actions/**",
    "POST /v1/zones/{zone}/rrsets",
    "PUT /v1/zones/{zone}/rrsets/**",
    "POST /v1/zones/{zone}/rrsets/**",
    // What can't be taken back: every delete.
    "DELETE /v1/**",
];

/// **What always asks at Supabase** (D4; its Management API's OpenAPI
/// files, 2026-11-03).
const SUPABASE_ALWAYS_ASK: &[&str] = &[
    // API keys and signing keys.
    "POST /v1/projects/{ref}/api-keys",
    "PATCH /v1/projects/{ref}/api-keys/{id}",
    "DELETE /v1/projects/{ref}/api-keys/{id}",
    "PUT /v1/projects/{ref}/api-keys/legacy",
    "POST /v1/projects/{ref}/config/auth/signing-keys",
    "POST /v1/projects/{ref}/config/auth/signing-keys/**",
    "PATCH /v1/projects/{ref}/config/auth/signing-keys/**",
    "DELETE /v1/projects/{ref}/config/auth/signing-keys/**",
    // **Secrets set, and code deployed** ("Always ask for both"): Edge
    // Functions' secrets and the root key; a function deployed or changed.
    "POST /v1/projects/{ref}/secrets",
    "DELETE /v1/projects/{ref}/secrets",
    "PUT /v1/projects/{ref}/pgsodium",
    "POST /v1/projects/{ref}/functions/deploy",
    "POST /v1/projects/{ref}/functions",
    "PUT /v1/projects/{ref}/functions",
    "PATCH /v1/projects/{ref}/functions/{function}",
    "DELETE /v1/projects/{ref}/functions/{function}",
    "POST /v2/projects/{ref}/compute/{name}/deploy",
    "POST /v2/projects/{ref}/compute/{name}/uploads",
    "DELETE /v2/projects/{ref}/compute/{name}",
    // SQL, run as the database's owner, and migrations.
    "POST /v1/projects/{ref}/database/query",
    "POST /v1/projects/{ref}/database/migrations",
    "PUT /v1/projects/{ref}/database/migrations",
    "DELETE /v1/projects/{ref}/database/migrations",
    "PATCH /v1/projects/{ref}/database/migrations/{version}",
    "POST /v1/projects/{ref}/cli/login-role",
    "DELETE /v1/projects/{ref}/cli/login-role",
    // Who may sign in, and how: auth settings, SSO and third-party auth,
    // PostgREST's settings.
    "PATCH /v1/projects/{ref}/config/auth",
    "POST /v1/projects/{ref}/config/auth/sso/providers",
    "PUT /v1/projects/{ref}/config/auth/sso/providers/{provider}",
    "DELETE /v1/projects/{ref}/config/auth/sso/providers/{provider}",
    "POST /v1/projects/{ref}/config/auth/third-party-auth",
    "DELETE /v1/projects/{ref}/config/auth/third-party-auth/{id}",
    "PATCH /v1/projects/{ref}/postgrest",
    // Who may reach it: network restrictions, SSL, bans, just-in-time access,
    // private links.
    "PATCH /v1/projects/{ref}/network-restrictions",
    "POST /v1/projects/{ref}/network-restrictions/apply",
    "PUT /v1/projects/{ref}/ssl-enforcement",
    "DELETE /v1/projects/{ref}/network-bans",
    "PUT /v1/projects/{ref}/jit-access",
    "POST /v1/projects/{ref}/database/jit/**",
    "PUT /v1/projects/{ref}/database/jit/**",
    "DELETE /v1/projects/{ref}/database/jit/**",
    "POST /v2/projects/{ref}/private-link/associations/**",
    "DELETE /v2/projects/{ref}/private-link/associations/**",
    // A project made, deleted, paused, moved, restored, upgraded or claimed;
    // its backups downloaded; its add-ons, disk and replicas.
    "POST /v1/projects",
    "DELETE /v1/projects/{ref}",
    "POST /v1/projects/{ref}/pause",
    "POST /v2/projects/{ref}/transfers",
    "POST /v1/projects/{ref}/restore",
    "POST /v1/projects/{ref}/database/backups/{action}",
    "POST /v2/projects/{ref}/backups/download",
    "POST /v1/projects/{ref}/upgrade",
    "POST /v1/projects/{ref}/readonly/temporary-disable",
    "PATCH /v1/projects/{ref}/billing/addons/**",
    "DELETE /v1/projects/{ref}/billing/addons/**",
    "POST /v1/projects/{ref}/config/disk",
    "POST /v1/projects/{ref}/read-replicas/{action}",
    "POST /v1/projects/{ref}/claim-token",
    "DELETE /v1/projects/{ref}/claim-token",
    "POST /v1/organizations/{slug}/project-claim/{token}",
    // Members.
    "POST /v2/organizations/{slug}/members/invitations",
    "DELETE /v2/organizations/{slug}/members/invitations",
    "PATCH /v2/organizations/{slug}/members/{user}/roles",
    "DELETE /v2/organizations/{slug}/members/{user}",
    // Domains.
    "POST /v1/projects/{ref}/custom-hostname/initialize",
    "POST /v1/projects/{ref}/custom-hostname/activate",
    "DELETE /v1/projects/{ref}/custom-hostname",
    "POST /v1/projects/{ref}/vanity-subdomain/activate",
    "DELETE /v1/projects/{ref}/vanity-subdomain",
    // Branches: made, merged, pushed, reset, restored or deleted.
    "POST /v1/projects/{ref}/branches",
    "DELETE /v1/projects/{ref}/branches",
    "POST /v2/projects/{ref}/branches",
    "PATCH /v1/branches/{branch}",
    "DELETE /v1/branches/{branch}",
    "POST /v1/branches/{branch}/{action}",
    // The database's password and settings.
    "PATCH /v1/projects/{ref}/database/password",
    "PUT /v1/projects/{ref}/config/database/postgres",
    "PATCH /v1/projects/{ref}/config/database/pooler",
    // What sends data elsewhere: webhooks and log drains.
    "POST /v1/projects/{ref}/database/webhooks/enable",
    "POST /v2/projects/{ref}/webhooks/**",
    "PATCH /v2/projects/{ref}/webhooks/**",
    "DELETE /v2/projects/{ref}/webhooks/**",
    "POST /v2/organizations/{slug}/webhooks/**",
    "PATCH /v2/organizations/{slug}/webhooks/**",
    "DELETE /v2/organizations/{slug}/webhooks/**",
    "POST /v2/projects/{ref}/analytics/log-drains/**",
    "PUT /v2/projects/{ref}/analytics/log-drains/**",
    "DELETE /v2/projects/{ref}/analytics/log-drains/**",
];

/// **Supabase's reads that hand over secrets**: its read-only SQL (j2's note
/// on #1445), API keys (with `reveal`),
/// Edge Functions' secrets, the JWT secret, a branch's password, auth's
/// SMTP and providers' secrets, the root key, drains' and webhooks'
/// credentials, the pooler's connection string. A path can't see
/// `reveal=true`, so each asks.
const SUPABASE_SECRET_READS: &[&str] = &[
    // **Its read-only SQL reads every table, credentials among them**: it
    // runs as `supabase_read_only_user`, which Supabase's own Postgres image
    // creates `with login bypassrls` and grants `pg_read_all_data` (and
    // `pg_monitor`): supabase/postgres's
    // `migrations/db/init-scripts/00000000000000-initial-schema.sql` and
    // `20251001204436_predefined_role_grants.sql`, checked 2026-11-03. So
    // auth's sessions, refresh tokens, MFA secrets and identities' provider
    // tokens, and an app's own key tables, past row-level security. Each
    // query asks, though it changes nothing.
    "POST /v1/projects/{ref}/database/query/read-only",
    "GET /v1/projects/{ref}/api-keys",
    "GET /v1/projects/{ref}/api-keys/{id}",
    "GET /v1/projects/{ref}/secrets",
    "GET /v1/projects/{ref}/postgrest",
    "GET /v1/branches/{branch}",
    "GET /v1/projects/{ref}/config/auth",
    "GET /v1/projects/{ref}/pgsodium",
    "GET /v2/projects/{ref}/analytics/log-drains",
    "GET /v2/projects/{ref}/analytics/log-drains/**",
    "GET /v2/projects/{ref}/webhooks/endpoints/**",
    "GET /v2/organizations/{slug}/webhooks/endpoints/**",
    "GET /v1/projects/{ref}/config/database/pgbouncer",
    "GET /v1/projects/{ref}/config/database/pooler",
];

/// **Supabase's others' writing**: a database's rows, by its read-only
/// query; logs; teammates' snippets, notebooks and functions; webhook
/// deliveries.
const SUPABASE_OTHERS_WRITING: &[&str] = &[
    "POST /v1/projects/{ref}/database/query/read-only",
    "GET /v1/projects/{ref}/analytics/endpoints/logs",
    "GET /v1/projects/{ref}/analytics/endpoints/logs.all",
    "GET /v1/projects/{ref}/actions/{run}/logs",
    "GET /v1/snippets/{id}",
    "GET /v2/projects/{ref}/notebooks/{id}",
    "GET /v1/projects/{ref}/functions/{function}/body",
    "GET /v2/projects/{ref}/webhooks/deliveries/{id}",
];

/// **Hetzner Cloud** (the core list, 2026-11-03): a project's API token, as
/// Bearer. Its Storage Box API, on `api.hetzner.com`, isn't covered yet.
fn hetzner() -> Entry {
    Entry {
        description: Description {
            id: id("hetzner"),
            name: "Hetzner Cloud".into(),
            about: "Your Hetzner Cloud servers, volumes, networks and DNS, with hcloud and Hetzner's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.hetzner.cloud")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["HCLOUD_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.hetzner.cloud")),
                path: "/v1/servers".into(),
                query: None,
                name_at: None,
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(HETZNER_ALWAYS_ASK),
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page("https://console.hetzner.com/".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Hetzner's Terms and Conditions (2.0.0, 27 Oct 2021, §7) let \
                 you grant others use while you stay liable; its Cloud terms ban mining, scanning \
                 and spoofing; its docs call the token secret."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://console.hetzner.com/".into(),
        key_how: "In the project agents work in, open Security, then API tokens, and generate one: \
                  Read for reads only, or Read & Write. It's for that project alone, and doesn't \
                  expire, so revoke it there when you're done."
            .into(),
        always: routes(&[
            "POST /v1/servers/{id}/actions/poweron",
            "POST /v1/servers/{id}/actions/shutdown",
            "POST /v1/servers/{id}/actions/reboot",
            "POST /v1/servers/{id}/actions/create_image",
            "PUT /v1/servers/{id}",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: vec![],
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: true,
        // **What bills while it exists** (#2027): a server, a volume and a
        // load balancer.
        money: routes(&[
            "POST /v1/servers",
            "POST /v1/volumes",
            "POST /v1/load_balancers",
            // **What the sweep found** (j2's 4 on #2054): a primary or
            // floating IP, a server's or load balancer's type changed, its
            // backups on (a fifth of its price), a snapshot (by the GB), a
            // volume made bigger.
            "POST /v1/primary_ips",
            "POST /v1/floating_ips",
            "POST /v1/servers/{id}/actions/change_type",
            "POST /v1/servers/{id}/actions/enable_backup",
            "POST /v1/servers/{id}/actions/create_image",
            "POST /v1/volumes/{id}/actions/resize",
            "POST /v1/load_balancers/{id}/actions/change_type",
        ]),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

/// **Supabase** (the core list, 2026-11-03): a personal access token for its
/// Management API, as Bearer, scoped to what agents need. A project's own
/// keys, for `<ref>.supabase.co`, are other credentials. Never handed to an
/// agent: its terms make access non-transferable.
fn supabase() -> Entry {
    Entry {
        description: Description {
            id: id("supabase"),
            name: "Supabase".into(),
            about: "Your Supabase projects, database, functions and settings, with the supabase CLI and its Management API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![host("api.supabase.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["SUPABASE_ACCESS_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.supabase.com")),
                path: "/v1/profile".into(),
                query: None,
                name_at: Some("/username".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(SUPABASE_ALWAYS_ASK),
            reads: vec![],
            changes: routes(SUPABASE_SECRET_READS),
            groups: false,
            revoke: Some(Revoke::Page("https://supabase.com/dashboard/account/tokens".into())),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-11-03: Supabase's Terms of Service give non-transferable access to \
                 Authorized Users, agents among them (§2a), and make you answer for credentials \
                 (§3c); its docs keep every token secret. Never handed to an agent."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://supabase.com/dashboard/account/tokens".into(),
        key_how: "Generate a scoped token for the organizations and projects agents work in, Read or \
                  Read-write per resource, with a short expiry. Leave out API Key Secrets, Edge \
                  Function Secrets, Data API JWT Secret and Organization Settings unless they need \
                  them."
            .into(),
        always: routes(&[
            "POST /v1/projects/{ref}/restart",
            "PATCH /v1/projects/{ref}",
            "POST /v2/projects/{ref}/advisors/run",
            "POST /v1/projects/{ref}/custom-hostname/reverify",
        ]),
        asks_private_host: false,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: routes(SUPABASE_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::Developer,
        hand_in: false,
        money: routes(&[
            "POST /v1/projects/{ref}/upgrade",
            "PATCH /v1/projects/{ref}/billing/addons/**",
            // **What bills that was only always-ask** (#2039): a project
            // made or brought back, a read replica, a bigger disk, a branch
            // (billed by the hour), and a custom domain, an add-on.
            "POST /v1/projects",
            "POST /v1/projects/{ref}/restore",
            "POST /v1/projects/{ref}/read-replicas/{action}",
            "POST /v1/projects/{ref}/config/disk",
            "POST /v1/projects/{ref}/branches",
            "POST /v2/projects/{ref}/branches",
            "POST /v1/projects/{ref}/custom-hostname/initialize",
        ]),
        stores: Vec::new(),
        developer: true,
        row_of: None,
    }
}

fn todoist() -> Entry {
    Entry {
        description: Description {
            id: id("todoist"),
            name: "Todoist".into(),
            about: "Your Todoist tasks and projects, through Todoist's API.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            // **todoist.com is a host too, for its sign-in** (step 14): its
            // sign-in metadata and token endpoint are there, so the way out
            // has to open them. A key may go there as to its API; a key
            // pasted before it was added keeps its hosts until it's replaced
            // (`follow`).
            hosts: vec![host("api.todoist.com"), host("todoist.com")],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["TODOIST_API_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: Some(host("api.todoist.com")),
                path: "/api/v1/user".into(),
                query: None,
                name_at: Some("/full_name".into()),
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(TODOIST_ALWAYS_ASK),
            reads: vec![],
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://app.todoist.com/app/settings/integrations/developer".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-10-31: Todoist's terms (27 August 2026) are for your own use or \
                 your organisation's own work, which this is."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://app.todoist.com/app/settings/integrations/developer".into(),
        key_how: "Copy your API token. It reaches your whole account, since Todoist has no \
                  narrower kind. To revoke it later, issue a new one there, which also signs \
                  you out everywhere."
            .into(),
        always: routes(&[
            "POST /api/v1/tasks",
            "POST /api/v1/tasks/{id}",
            "POST /api/v1/tasks/{id}/close",
            "POST /api/v1/tasks/{id}/reopen",
            "POST /api/v1/comments",
        ]),
        asks_private_host: false,
        changes_freely: true,
        // **Signed in through the browser** (step 14), on vilago's client
        // document, which Todoist takes (checked live 2026-11-03: its
        // metadata says so, with S256 and public clients). One scope,
        // reading and writing tasks, projects, labels and filters, but not
        // deleting them: Todoist's docs separate scopes with commas in one
        // place and spaces in another, so one scope needs neither. Its RFC
        // 7009 revoke wants a client secret, so Disconnect sends the person
        // to the page where Todoist lists its apps.
        code: Some(CodeSignIn {
            operators_app: None,
            found_at: Discovery::Issuer("https://todoist.com".into()),
            scopes: vec!["data:read_write".into()],
            revoke: Revoke::Page("https://app.todoist.com/app/settings/integrations".into()),
        }),
        device: None,
        pastes: true,
        others_writing: routes(TODOIST_OTHERS_WRITING),
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::WorkDocs,
        hand_in: true,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

fn home_assistant() -> Entry {
    Entry {
        description: Description {
            id: id("home-assistant"),
            name: "Home Assistant".into(),
            about: "Your home's devices and automations, through your own Home Assistant.".into(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            // On the person's own network: its host is the one they name.
            hosts: vec![],
            private_host: None,
            placement: bearer(),
            placeholder: Placeholder {
                env: vec!["HASS_TOKEN".into()],
                shape: Shape::Plain,
            },
            // No REST call names who signed in: a working key is the answer.
            test: Some(TestRequest {
                host: None,
                path: "/api/".into(),
                query: None,
                name_at: None,
            }),
            rule: Rule::ReadAndChange,
            always_ask: routes(HOME_ASSISTANT_ALWAYS_ASK),
            // Renders a template from the states it reads, and changes nothing.
            reads: routes(&["POST /api/template"]),
            changes: vec![],
            groups: false,
            revoke: Some(Revoke::Page(
                "https://my.home-assistant.io/redirect/profile_security/".into(),
            )),
            also: vec![],
            graphql: None,
            terms: Terms::Checked(
                "Checked 2026-10-31: your Home Assistant is your own. Its terms cover its \
                 website and cloud, not your instance."
                    .into(),
            ),
            origin: Origin::Catalog,
            asks: Default::default(),
        },
        key_page: "https://my.home-assistant.io/redirect/profile_security/".into(),
        key_how: "On your Home Assistant, open your profile, then Security, and make a \
                  long-lived access token. Make it as a user who isn't an administrator, so \
                  agents can't change Home Assistant's own settings."
            .into(),
        always: routes(&["POST /api/services/{domain}/{service}"]),
        asks_private_host: true,
        changes_freely: true,
        code: None,
        device: None,
        pastes: true,
        others_writing: vec![],
        key_starts: vec![],
        personal_only: false,
        shareable: false,
        category: Category::HomeDevices,
        hand_in: true,
        money: Vec::new(),
        stores: Vec::new(),
        developer: false,
        row_of: None,
    }
}

/// **A local MCP server Setup lists** (Ponto step 10c4): one that runs on
/// this machine, by its package or its name in the MCP registry, with the
/// settings and hosts its registry doesn't give. Setup's program form looks
/// it up when it's opened, so what it installs is that package's newest
/// that's been out a week, as the harness reads it, and its person checks
/// it before it's connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    /// Its row's id, never a web entry's.
    pub id: &'static str,
    pub name: &'static str,
    /// What agents can do with it, in plain words.
    pub about: &'static str,
    /// **What Setup's lookup asks for**: `npm:<name>`, `pypi:<name>`, or a
    /// server's name in the MCP registry.
    pub package: &'static str,
    /// Its settings, each `NAME=value`.
    pub settings: &'static [&'static str],
    /// The hosts it reaches: none for one whose data stays here.
    pub hosts: &'static [&'static str],
    /// **Where its key goes**, for one that takes a key (step 10c4b): the
    /// header its server sends it in, and how, `{}` the key, as its code
    /// does. The way out swaps the key's stand-in there and nowhere else.
    /// Its key's stand-in is the one setting given as `{key}`.
    pub header: Option<(&'static str, &'static str)>,
    /// **What its server sends that reads, though its method says change**
    /// (Ponto 10d), measured from its code: put on its call's grant, today's,
    /// where [`local_reads`] says it's this server. A keyed one's alone.
    pub reads: &'static [LocalRead],
    /// **Whether the operator may connect it for everyone on the vilago**
    /// (#1830): its key is a plan or a quota, and what it answers is
    /// nobody's own. Only Brave Search's.
    pub shareable: bool,
    /// **Where Setup's Browse & search lists it** (#1829).
    pub category: Category,
}

/// **A request a listed local server sends that reads** (Ponto 10d), though
/// its method says change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalRead {
    /// A route, as a description's `reads` has one: `POST /v2/map`.
    pub route: &'static str,
    /// **The top-level keys its JSON body may have**, where only a body of
    /// those reads; none where any does. The way out checks them, and that
    /// it's sent as JSON alone.
    pub keys: Option<&'static [&'static str]>,
}

/// **Firecrawl's search keys** (Ponto 10d, j2's pick B on #1507): what
/// `firecrawl_search` sends in `firecrawl-mcp` 3.36.0 with no
/// `scrapeOptions` (its `searchToolBaseFields`, and `origin`, which its SDK
/// adds), read 2026-11-09. A search of these is a read: it fetches no page.
///
/// **What this trusts of Firecrawl** (j2's condition 2): that its hosted API
/// reads a search as its open code does (`apps/api/src/controllers/v2/
/// types.ts`, read 2026-11-09): a strict object, refusing keys it doesn't
/// know; each `sources` and `categories` option strict too, none of them
/// scraping; and an `alexandria` source, which the server adds itself,
/// only finding tools, never running one (`firecrawl_scrape` with
/// `alexandria` runs one). `scrapeOptions` isn't here: outside Firecrawl's
/// hosted safe mode, where a local server never runs, it takes browser
/// actions and a saved sign-in, which can change a page.
pub const FIRECRAWL_SEARCH_KEYS: &[&str] = &[
    "query",
    "limit",
    "tbs",
    "filter",
    "location",
    "includeDomains",
    "excludeDomains",
    "sources",
    "categories",
    "enterprise",
    "domainTools",
    "highlights",
    "toolDetail",
    "origin",
];

/// **The listed server `d` is, if its reads apply** (Ponto 10d): `None`
/// where its package isn't one listed with reads; `Err`, saying why, where
/// it is but they don't: it takes no key, its hosts aren't within the
/// listed ones, or its key doesn't go in the listed header. Any version,
/// since the routes are its service's, not its server's.
pub fn local_reads(d: &Description) -> Option<Result<&'static Local, String>> {
    listed_local(d, |l| !l.reads.is_empty())
}

/// **The listed server `d` is, among those `which` picks**: `None` where its
/// package isn't one of them; `Err`, saying why, where it is but `d` isn't
/// it as listed: it takes no key, its hosts aren't within the listed ones,
/// or its key doesn't go in the listed header. Any version.
fn listed_local(
    d: &Description,
    which: impl Fn(&Local) -> bool,
) -> Option<Result<&'static Local, String>> {
    let Kind::LocalMcp {
        binary: Some(b), ..
    } = &d.kind
    else {
        return None;
    };
    let l = local().iter().find(|l| l.package == b.tool && which(l))?;
    let (name, template) = l.header?;
    let hosts = d.hosts_now();
    let placed = matches!(&d.placement, Placement::Header { name: n, template: t }
        if n.eq_ignore_ascii_case(name) && t == template);
    Some(if d.keyless() {
        Err("it takes no key, so its requests are ruled by their method alone".to_string())
    } else if hosts.is_empty()
        || d.private_host.is_some()
        || !hosts.iter().all(|h| l.hosts.contains(&h.as_str()))
    {
        Err(format!("its hosts aren't only {}", l.hosts.join(", ")))
    } else if !placed || !d.also.is_empty() {
        Err(format!(
            "its key doesn't go only in its {name} header, as {template}"
        ))
    } else {
        Ok(l)
    })
}

/// **Whether `d` may be connected for everyone on the vilago** (#1830): a
/// catalog entry's that says so, linked from the catalog; or a listed local
/// server's that says so, as listed -- its package, its hosts and the header
/// its key goes in -- whatever its form says. Never anything else: a draft,
/// a form for another program, a key by hand.
pub fn shareable(d: &Description) -> bool {
    if d.origin == Origin::Catalog {
        return find(d.id.as_str()).is_some_and(|e| e.shareable);
    }
    matches!(listed_local(d, |l| l.shareable), Some(Ok(_)))
}

/// **Whether `d` is the listed local server `id`, as listed** (#1829): its
/// package, keyed, its hosts within the listed ones and its key in the
/// listed header. What finds the install's shared search connection.
pub fn listed_as(d: &Description, id: &str) -> bool {
    matches!(listed_local(d, |l| l.id == id), Some(Ok(_)))
}

/// **The local servers Setup lists** (Ponto step 10c4), in its order: the
/// MCP project's own reference servers, which take no key and reach
/// nothing; then, from their makers (10c4b), Context7, which takes no key
/// and reaches its own site, and two search servers that take one. The
/// memory server keeps its file in its own data folder, where it runs,
/// since it can't write beside its code (10b2). Each keyed one's header and
/// hosts are as its published code sends them, measured live on home, and
/// so are Firecrawl's reads (10d). Tavily isn't one yet: its server sends its key in each request's body
/// too, where the way out never swaps it, so only a real key can show it
/// works (j2's F1 on #1506).
pub const LOCAL: &[Local] = &[
    Local {
        id: "memory",
        name: "Memory",
        about: "A knowledge graph of what to remember, kept on this machine.",
        package: "npm:@modelcontextprotocol/server-memory",
        settings: &["MEMORY_FILE_PATH=~/memory.jsonl"],
        hosts: &[],
        header: None,
        shareable: false,
        category: Category::AiServices,
        reads: &[],
    },
    Local {
        id: "sequential-thinking",
        name: "Sequential Thinking",
        about: "A scratchpad for working a problem through in steps.",
        package: "npm:@modelcontextprotocol/server-sequential-thinking",
        settings: &["DISABLE_THOUGHT_LOGGING=true"],
        hosts: &[],
        header: None,
        shareable: false,
        category: Category::AiServices,
        reads: &[],
    },
    Local {
        id: "time",
        name: "Time",
        about: "The time now in any time zone, and converting between them.",
        package: "pypi:mcp-server-time",
        settings: &[],
        hosts: &[],
        header: None,
        shareable: false,
        category: Category::AiServices,
        reads: &[],
    },
    Local {
        id: "context7",
        name: "Context7",
        about: "Up-to-date documentation and code examples for libraries, looked up by name.",
        package: "npm:@upstash/context7-mcp",
        settings: &[],
        hosts: &["context7.com"],
        header: None,
        shareable: false,
        category: Category::Developer,
        reads: &[],
    },
    Local {
        id: "brave-search",
        name: "Brave Search",
        about: "Web, news, image and video search through Brave's Search API.",
        package: "npm:@brave/brave-search-mcp-server",
        settings: &["BRAVE_API_KEY={key}"],
        hosts: &["api.search.brave.com"],
        header: Some(("X-Subscription-Token", "{}")),
        shareable: true,
        category: Category::AiServices,
        reads: &[],
    },
    Local {
        id: "firecrawl",
        name: "Firecrawl",
        about: "Web pages scraped, crawled and searched into clean text, through Firecrawl's API.",
        package: "npm:firecrawl-mcp",
        settings: &["FIRECRAWL_API_KEY={key}"],
        hosts: &["api.firecrawl.dev"],
        header: Some(("Authorization", "Bearer {}")),
        shareable: false,
        category: Category::AiServices,
        // **Its map and its search read** (Ponto 10d), the search only with
        // its own keys: one that fetches pages may act on them.
        reads: &[
            LocalRead {
                route: "POST /v2/map",
                keys: None,
            },
            LocalRead {
                route: "POST /v2/search",
                keys: Some(FIRECRAWL_SEARCH_KEYS),
            },
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::super::{link, load, Secret};
    use super::*;

    /// **A listed server's reads are only its own** (Ponto 10d): Firecrawl's
    /// package at any version, keyed, its hosts within the listed ones, its
    /// key only in the listed header, a header's name in any case. Else they
    /// don't apply, saying why; and none for a package not listed with
    /// reads, or a web API.
    #[test]
    fn a_listed_servers_reads_are_only_its_own() {
        let firecrawl = |tool: &str, key: &str, hosts: &[&str], header: (&str, &str)| {
            let d: Description = serde_json::from_value(serde_json::json!({
                "id": "firecrawl", "name": "Firecrawl", "about": "",
                "kind": {"local_mcp": {
                    "command": ["bin/firecrawl-mcp"],
                    "env": {"FIRECRAWL_API_KEY": key},
                    "binary": {"tool": tool, "version": "3.40.1"},
                    "program": "firecrawl-mcp",
                }},
                "engine": "token", "hosts": hosts,
                "placement": {"header": {"name": header.0, "template": header.1}},
                "terms": "not_checked", "origin": "by_hand"}))
            .unwrap();
            d
        };
        let bearer = ("Authorization", "Bearer {}");
        let api = ["api.firecrawl.dev"];
        let l = local_reads(&firecrawl("npm:firecrawl-mcp", "{key}", &api, bearer));
        assert_eq!(l.map(|l| l.map(|l| l.id)), Some(Ok("firecrawl")));
        let lower = ("authorization", "Bearer {}");
        assert!(matches!(
            local_reads(&firecrawl("npm:firecrawl-mcp", "{key}", &api, lower)),
            Some(Ok(_))
        ));
        let why = |d: Description| match local_reads(&d) {
            Some(Err(why)) => why,
            other => panic!("{other:?}"),
        };
        assert!(
            why(firecrawl("npm:firecrawl-mcp", "unused", &api, bearer)).contains("takes no key")
        );
        assert!(why(firecrawl(
            "npm:firecrawl-mcp",
            "{key}",
            &["api.firecrawl.dev", "example.com"],
            bearer
        ))
        .contains("its hosts aren't only api.firecrawl.dev"));
        assert!(why(firecrawl("npm:firecrawl-mcp", "{key}", &[], bearer)).contains("its hosts"));
        for header in [("X-Api-Key", "{}"), ("Authorization", "Token {}")] {
            assert!(
                why(firecrawl("npm:firecrawl-mcp", "{key}", &api, header))
                    .contains("its key doesn't go only in its Authorization header"),
                "{header:?}"
            );
        }
        let mut also = firecrawl("npm:firecrawl-mcp", "{key}", &api, bearer);
        also.also = vec![Placement::Query { name: "key".into() }];
        assert!(why(also).contains("its key doesn't go only"));
        let mut private = firecrawl("npm:firecrawl-mcp", "{key}", &api, bearer);
        private.private_host = Some(PrivateHost::parse("http://ha.lan:8123").unwrap());
        assert!(why(private).contains("its hosts"));
        // **Not listed with reads, or not a program installed by name.**
        for tool in [
            "npm:firecrawl-mcp-fork",
            "npm:@brave/brave-search-mcp-server",
        ] {
            assert!(
                local_reads(&firecrawl(tool, "{key}", &api, bearer)).is_none(),
                "{tool}"
            );
        }
        let mut web = firecrawl("npm:firecrawl-mcp", "{key}", &api, bearer);
        web.kind = Kind::WebApi;
        assert!(local_reads(&web).is_none());
    }

    /// **Each local server Setup lists is one it can look up and install**
    /// (Ponto step 10c4): an id of its own, no web entry's; a name; a
    /// package its program form takes, or a registry name; settings as a
    /// draft's are, with no `{`; and hosts that parse.
    #[test]
    fn each_local_server_listed_is_one_setup_can_install() {
        let web: Vec<String> = entries()
            .iter()
            .map(|e| e.description.id.to_string())
            .collect();
        let mut ids = std::collections::BTreeSet::new();
        for l in LOCAL {
            assert!(
                super::super::Id::parse(l.id).is_ok() && ids.insert(l.id),
                "{}",
                l.id
            );
            assert!(!web.iter().any(|w| w == l.id), "{} is a web entry's", l.id);
            assert!(!l.name.is_empty() && !l.about.is_empty(), "{}", l.id);
            let package = l.package.starts_with("npm:") || l.package.starts_with("pypi:");
            if package {
                super::super::Binary {
                    tool: l.package.to_string(),
                    version: "1.0.0".into(),
                }
                .check()
                .unwrap();
            } else {
                assert!(l.package.contains('/'), "{}", l.package);
            }
            // **A key's stand-in is one setting's whole value, `{key}`, and
            // only for one that says where its key goes** (10c4b).
            let keyed: Vec<&&str> = l
                .settings
                .iter()
                .filter(|s| s.ends_with("={key}"))
                .collect();
            assert_eq!(keyed.len(), usize::from(l.header.is_some()), "{}", l.id);
            for s in l.settings {
                let (k, v) = s.split_once('=').unwrap();
                assert!(!k.is_empty() && !v.is_empty() && !v.contains(' '), "{s}");
                assert!(!v.contains('{') || v == "{key}", "{s}");
            }
            if let Some((name, template)) = l.header {
                assert!(!name.is_empty() && template.contains("{}"), "{}", l.id);
                assert!(!l.hosts.is_empty(), "{}: its key goes to its hosts", l.id);
            }
            for h in l.hosts {
                Host::parse(h).unwrap();
            }
            // **Its reads are routes that change, a keyed one's** (10d),
            // each named once, with keys that are names.
            assert!(l.reads.is_empty() || l.header.is_some(), "{}", l.id);
            let mut routes = std::collections::BTreeSet::new();
            for r in l.reads {
                super::super::route(r.route).unwrap();
                assert!(routes.insert(r.route), "{}", r.route);
                let (method, _) = r.route.split_once(' ').unwrap();
                assert!(
                    !["GET", "HEAD", "OPTIONS", "*"].contains(&method),
                    "{}",
                    r.route
                );
                for k in r.keys.into_iter().flatten() {
                    assert!(
                        !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                        "{k}"
                    );
                }
            }
        }
        // **Firecrawl's search keys, one list** (j2's condition 2 on #1507):
        // no page fetched by them.
        assert!(!FIRECRAWL_SEARCH_KEYS.contains(&"scrapeOptions"));
        assert!(!FIRECRAWL_SEARCH_KEYS.contains(&"asyncScraping"));
    }

    /// **A repository's routes are listed by its id too** (j2's note 1 on
    /// #1425): each `/repos/{owner}/{repo}` route, the repository itself
    /// among them, followed by its `/repositories/{id}` form. Anything else
    /// as it was, and nothing twice.
    #[test]
    fn a_repositorys_routes_are_listed_by_its_id_too() {
        assert_eq!(
            with_repository_ids(&[
                "POST /repos/{owner}/{repo}/keys",
                "PATCH /repos/{owner}/{repo}",
                "PUT /repos/{owner}/{repo}/branches/**",
                "POST /user/keys",
                "GET /repos/{owner}/{repo}s",
                "GRAPHQL issue",
                "POST /repositories/{id}/keys",
            ]),
            [
                "POST /repos/{owner}/{repo}/keys",
                "POST /repositories/{id}/keys",
                "PATCH /repos/{owner}/{repo}",
                "PATCH /repositories/{id}",
                "PUT /repos/{owner}/{repo}/branches/**",
                "PUT /repositories/{id}/branches/**",
                "POST /user/keys",
                "GET /repos/{owner}/{repo}s",
                "GRAPHQL issue",
            ]
        );
    }

    fn ha_at() -> Option<PrivateHost> {
        Some(PrivateHost::parse("http://homeassistant.local:8123").unwrap())
    }

    fn defaults(e: &Entry) -> Choices {
        // What an entry asks of its person, filled in (#1443).
        let asks = &e.description.asks;
        Choices {
            private_host: if e.asks_private_host && asks.host.is_none() {
                ha_at()
            } else {
                None
            },
            filled: Filled {
                username: asks.username.as_ref().map(|_| "yuki@example.com".into()),
                // One its service runs, where the catalog knows them.
                site: asks.site.as_ref().map(|_| {
                    site_choices(e.id().as_str())
                        .map_or("acme", |s| s[0])
                        .into()
                }),
                // Each its own: two keys that sign never share an id.
                value: asks
                    .value
                    .as_ref()
                    .map(|_| format!("{}-0123456789abcdef", e.id())),
                host: asks
                    .host
                    .as_ref()
                    .map(|_| format!("{}.example.org", e.id())),
                region: None,
            },
            ..Choices::default()
        }
    }

    /// **R2 signs with its key id and its account's host** (step 18c): its
    /// person fills in both; its agents get the key id as it is, the
    /// account's address for S3's tools, and a placeholder for the secret;
    /// its key goes to the account's host alone; what opens a bucket always
    /// asks.
    #[test]
    fn r2_signs_with_its_key_id_on_its_accounts_host() {
        let e = find("cloudflare-r2").expect("in the catalog");
        let account = "0123456789abcdef0123456789abcdef";
        let mut c = Choices::default();
        c.filled.site = Some(account.to_uppercase());
        c.filled.value = Some(" r2-key-id-0123 ".into());
        let d = e.with_choices(&c).unwrap();
        d.check_filled().unwrap();
        let host = format!("{account}.r2.cloudflarestorage.com");
        assert_eq!(d.hosts_now(), [Host::parse(&host).unwrap()]);
        assert_eq!(
            d.values_env(),
            [
                ("AWS_ENDPOINT_URL_S3".to_string(), format!("https://{host}")),
                (
                    "AWS_ACCESS_KEY_ID".to_string(),
                    "r2-key-id-0123".to_string()
                ),
                // **R2's own region** (step 18c, profiles).
                ("AWS_REGION".to_string(), "auto".to_string()),
                ("AWS_DEFAULT_REGION".to_string(), "auto".to_string()),
            ]
        );
        assert_eq!(d.placeholder.env, ["AWS_SECRET_ACCESS_KEY"]);
        assert_eq!(
            d.variables(),
            [
                "AWS_SECRET_ACCESS_KEY",
                "AWS_ENDPOINT_URL_S3",
                "AWS_ACCESS_KEY_ID",
                "AWS_REGION",
                "AWS_DEFAULT_REGION"
            ]
        );
        // Never another region.
        let mut other = c.clone();
        other.filled.region = Some("us-east-1".into());
        assert!(e.with_choices(&other).is_err());
        assert_eq!((d.engine, &d.placement), (Engine::SigV4, &Placement::SigV4));
        let j = serde_json::to_value(&d).unwrap();
        assert_eq!(j["placement"], "sigv4");
        assert_eq!(j["engine"], "sigv4");
        assert_eq!(serde_json::from_value::<Description>(j).unwrap(), d);
        // Each filled in, or it isn't kept.
        for (site, value) in [(None, Some("k")), (Some(account), None)] {
            let mut c = Choices::default();
            c.filled.site = site.map(str::to_string);
            c.filled.value = value.map(str::to_string);
            let d = e.with_choices(&c).unwrap();
            assert!(d.check_filled().is_err(), "{site:?} {value:?}");
        }
        for r in [
            "PUT /**?policy",
            "PUT /**?acl",
            "PUT /**?lifecycle",
            "DELETE /*",
        ] {
            assert!(e.description.always_ask.iter().any(|a| a == r), "{r}");
        }
        assert!(!e.hand_in && e.pastes && e.changes_freely);
    }

    /// **AWS signs with its key id on AWS's own domain** (step 18c, part 2):
    /// its variables, `sigv4` on the wire, its key id filled in or it isn't
    /// kept; its query and JSON APIs ruled by operation, IAM's and STS's
    /// changes and S3's settings always asking, a secret's value a change,
    /// and nothing always allowed. One key that signs at a time.
    #[test]
    fn aws_signs_with_its_key_id_on_aws_s_own_domain() {
        let e = find("aws").expect("in the catalog");
        let mut c = Choices::default();
        c.filled.value = Some(" AKIAIOSFODNN7EXAMPLE ".into());
        let d = e.with_choices(&c).unwrap();
        d.check_filled().unwrap();
        assert_eq!(d.hosts_now(), [Host::parse("amazonaws.com").unwrap()]);
        assert_eq!(
            d.values_env(),
            [(
                "AWS_ACCESS_KEY_ID".to_string(),
                "AKIAIOSFODNN7EXAMPLE".to_string()
            )]
        );
        assert_eq!(
            d.variables(),
            [
                "AWS_SECRET_ACCESS_KEY",
                "AWS_ACCESS_KEY_ID",
                "AWS_REGION",
                "AWS_DEFAULT_REGION"
            ]
        );
        // **Its default region, asked and optional** (step 18c, profiles).
        let mut west = c.clone();
        west.filled.region = Some("us-west-2".into());
        let d = e.with_choices(&west).unwrap();
        d.check_filled().unwrap();
        assert_eq!(d.asks.region_now(), Some("us-west-2"));
        assert!(d
            .values_env()
            .contains(&("AWS_REGION".to_string(), "us-west-2".to_string())));
        west.filled.region = Some("us west".into());
        assert!(e.with_choices(&west).is_err());
        assert_eq!((d.engine, &d.placement), (Engine::SigV4, &Placement::SigV4));
        let j = serde_json::to_value(&d).unwrap();
        assert_eq!(serde_json::from_value::<Description>(j).unwrap(), d);
        assert!(e
            .with_choices(&Choices::default())
            .unwrap()
            .check_filled()
            .is_err());
        let has = |l: &[String], r: &str| l.iter().any(|x| x == r);
        for r in [
            "OP iam:*",
            "OP sts:*",
            "OP *:*Policy*",
            "OP ecr:GetAuthorizationToken",
            "OP ec2:TerminateInstances",
            "PUT /**?policy",
            "DELETE /*",
            "POST /2015-03-31/functions/{function}/policy",
        ] {
            assert!(has(&d.always_ask, r), "always asks: {r}");
        }
        for r in [
            "OP ec2:Describe*",
            "OP sts:GetCallerIdentity",
            "OP dynamodb:Query",
        ] {
            assert!(has(&d.reads, r), "reads: {r}");
        }
        assert!(has(&d.changes, "OP secretsmanager:GetSecretValue"));
        assert!(has(&e.others_writing, "GET /**"));
        assert!(has(&e.others_writing, "OP sqs:ReceiveMessage"));
        // **No service reads by a bare `*`**: each lists its own.
        assert!(
            !d.reads.iter().any(|r| r.starts_with("OP *:")),
            "{:?}",
            d.reads
        );
        for r in d.always_ask.iter().chain(&d.reads).chain(&d.changes) {
            match super::super::aws_operation(r) {
                Some(op) => op.unwrap_or_else(|x| panic!("{r}: {x:#}")),
                None => super::super::route(r).unwrap_or_else(|x| panic!("{r}: {x:#}")),
            }
        }
        assert!(e.always.is_empty());
        assert!(!e.hand_in && e.pastes && e.changes_freely && e.developer);
        assert_eq!(e.row_of, None);
    }

    /// **A key that signs is checked** (#1935 section 3, step 2): R2's at its
    /// own host, AWS's at STS's endpoint, which only a key that signs on
    /// AWS's own domain may name beside its hosts; a test anywhere else is
    /// refused, as any entry's is.
    #[test]
    fn a_key_that_signs_is_checked_where_the_way_out_signs() {
        let r2 = find("cloudflare-r2").unwrap().description;
        let t = r2.test.as_ref().expect("checked");
        assert_eq!(
            (t.host.as_ref(), t.path.as_str()),
            (None, "/vilago-setup-check")
        );
        let aws = find("aws").unwrap().description;
        let t = aws.test.as_ref().expect("checked");
        assert_eq!(
            t.host.as_ref().map(|h| h.as_str()),
            Some("sts.amazonaws.com")
        );
        aws.check().unwrap();
        let mut elsewhere = aws.clone();
        elsewhere.test.as_mut().unwrap().host = Some(host("sts.example.org"));
        assert!(elsewhere.check().is_err());
        let mut github = find("github").unwrap().description;
        github.test.as_mut().unwrap().host = Some(host("sts.amazonaws.com"));
        assert!(
            github.check().is_err(),
            "only a key that signs, on AWS's domain"
        );
    }

    /// **Wrike takes only its four data centers' addresses** (j2 on #2144):
    /// each, in any case; a one-label site that isn't one of them is
    /// refused, saying which are; Atlassian's site is any label still.
    #[test]
    fn wrike_takes_only_its_four_addresses() {
        let wrike = find("wrike").unwrap();
        let with = |site: &str| {
            let mut c = defaults(&wrike);
            c.filled.site = Some(site.into());
            wrike.with_choices(&c)
        };
        for site in ["www", "app-us2", "app-eu", "APP-AP"] {
            let d = with(site).unwrap_or_else(|e| panic!("{site}: {e:#}"));
            assert_eq!(
                d.hosts_now()[0].as_str(),
                format!("{}.wrike.com", site.to_ascii_lowercase())
            );
        }
        for site in ["status", "app-us", "acme"] {
            let e = format!("{:#}", with(site).unwrap_err());
            assert!(e.contains("www, app-us2, app-eu or app-ap"), "{site}: {e}");
        }
        let atl = find("atlassian").unwrap();
        let mut c = defaults(&atl);
        c.filled.site = Some("status".into());
        atl.with_choices(&c).unwrap();
        assert_eq!(site_choices("atlassian"), None);
    }

    /// **Batch 3: Wrike and ElevenLabs** (t12761), whose reads that spend
    /// aren't held until #2142: Wrike at its data center's host, named by its
    /// person, its `?method=` writes changes; ElevenLabs' session tokens
    /// changes, its generations not money; both for one person, not stored
    /// elsewhere; each list in the grammar.
    #[test]
    fn batch_three_wrike_and_elevenlabs() {
        let wrike = find("wrike").unwrap();
        let d = &wrike.description;
        assert!(d.hosts.is_empty());
        let site = d.asks.site.as_ref().expect("its data center");
        assert_eq!(site.template.as_deref(), Some("{site}.wrike.com"));
        assert!(d.changes.iter().any(|r| r == "GET /api/v4/**?method"));
        assert!(wrike.money.iter().any(|r| r == "POST /api/v4/invitations"));
        let el = find("elevenlabs").unwrap();
        assert_eq!(
            el.description.placement,
            Placement::Header {
                name: "xi-api-key".into(),
                template: "{}".into()
            }
        );
        assert!(el
            .description
            .changes
            .iter()
            .any(|r| r == "GET /v1/convai/conversation/token"));
        assert!(
            !el.money.iter().any(|r| r.contains("text-to-speech")),
            "credits aren't money"
        );
        assert!(el
            .money
            .iter()
            .any(|r| r == "POST /v1/productions/orders/{id}/submit"));
        for e in [&wrike, &el] {
            assert!(e.personal_only && !e.hand_in && e.pastes, "{}", e.id());
            assert!(e.description.test.is_some(), "{}", e.id());
            let d = &e.description;
            for r in d
                .reads
                .iter()
                .chain(&d.changes)
                .chain(&e.money)
                .chain(&e.others_writing)
            {
                super::super::route(r).unwrap_or_else(|x| panic!("{}: {r}: {x:#}", e.id()));
            }
        }
    }

    /// **Batch 2 of what Dots, Duet and Grok Bot connect to** (t12761): each
    /// by a key its person makes, checked by Setup; Slack ruled by its
    /// methods' names, a write by `GET` a change; the one-person ones not
    /// storable; Tailscale's key `tskey-api-`; PagerDuty's as `Token token=`;
    /// each list routes the way out reads, within an entry's 200.
    #[test]
    fn batch_two_of_what_dots_duet_and_grok_bot_connect_to() {
        let slack = find("slack").unwrap();
        let d = &slack.description;
        assert!(d.reads.iter().any(|r| r == "* /api/conversations.history"));
        assert!(d.changes.iter().any(|r| r == "GET /api/chat.postMessage"));
        assert!(
            !d.changes.iter().any(|r| r == "GET /api/auth.test"),
            "its check reads"
        );
        assert!(!d.changes.iter().any(|r| r.contains("/api/admin.")));
        assert!(
            d.changes.iter().any(|r| r == "GET /api/admin"),
            "one route for admin.*"
        );
        assert_eq!(d.reads.len() + d.changes.len(), 200);
        assert_eq!(slack.key_starts, ["xox"]);
        assert!(slack.money.iter().any(|r| r == "* /api/admin.users.invite"));
        let pd = find("pagerduty").unwrap().description;
        assert_eq!(
            pd.placement,
            Placement::Header {
                name: "Authorization".into(),
                template: "Token token={}".into()
            }
        );
        assert_eq!(find("tailscale").unwrap().key_starts, ["tskey-api-"]);
        for id in [
            "slack",
            "calendly",
            "clickup",
            "smartsheet",
            "coda",
            "pagerduty",
            "tailscale",
        ] {
            let e = find(id).unwrap();
            assert!(e.description.test.is_some() && e.pastes, "{id}");
            assert_eq!(e.hand_in, !e.personal_only, "{id}");
            assert_eq!(e.personal_only, id != "tailscale", "{id}");
            for r in e
                .description
                .reads
                .iter()
                .chain(&e.description.changes)
                .chain(&e.money)
                .chain(&e.others_writing)
            {
                super::super::route(r).unwrap_or_else(|x| panic!("{id}: {r}: {x:#}"));
            }
        }
        for (id, m) in [
            (
                "clickup",
                "PATCH /api/v3/workspaces/{id}/{kind}/{object}/acls",
            ),
            ("smartsheet", "POST /2.0/users/{user}/plans/{plan}/upgrade"),
            ("smartsheet", "POST /2.0/{kind}/{id}/shares"),
            ("coda", "POST /apis/v1/docs"),
            ("pagerduty", "POST /users"),
            ("tailscale", "POST /api/v2/tailnet/{tailnet}/user-invites"),
        ] {
            assert!(find(id).unwrap().money.iter().any(|r| r == m), "{id}: {m}");
        }
        assert!(find("calendly").unwrap().money.is_empty());
    }

    /// **What Dots, Duet and Grok Bot connect to, that the catalog lacked**
    /// (t12761): Figma's token in its own header, for one person's agents;
    /// monday.com's bare, on its GraphQL path, its AI credits and seats
    /// money; HubSpot's as `Bearer`, its searches reads, its marketing
    /// contacts, seats and charges money. Every list is routes the way out
    /// reads.
    #[test]
    fn what_dots_duet_and_grok_bot_connect_to_is_in_the_catalog() {
        let figma = find("figma").unwrap();
        assert_eq!(
            figma.description.placement,
            Placement::Header {
                name: "X-Figma-Token".into(),
                template: "{}".into()
            }
        );
        assert!(figma.personal_only && figma.money.is_empty());
        let monday = find("monday").unwrap();
        assert_eq!(monday.description.graphql.as_deref(), Some("/v2"));
        for m in [
            "GRAPHQL run_prompt",
            "GRAPHQL invite_users",
            "GRAPHQL activate_users",
            "GRAPHQL update_users_role",
            "* /platform-ai-gateway/**",
            "POST /v2/file",
        ] {
            assert!(monday.money.iter().any(|r| r == m), "{m}");
        }
        assert!(!monday.personal_only);
        let hubspot = find("hubspot").unwrap();
        assert_eq!(hubspot.description.placement, bearer());
        assert!(hubspot
            .description
            .reads
            .iter()
            .any(|r| r == "POST /crm/v3/objects/{object}/search"));
        for m in [
            "POST /marketing/v4/email/single-send",
            "POST /settings/v3/users",
            "PATCH /crm/v3/objects/invoices/{id}",
        ] {
            assert!(hubspot.money.iter().any(|r| r == m), "{m}");
        }
        // **By type id too** (j2 on #2134): an invoice, a subscription and a
        // quote, however the path names them; a search of them stays a read.
        for m in [
            "POST /crm/v3/objects/0-53",
            "PATCH /crm/objects/{version}/0-69/{id}",
            "POST /crm/v3/objects/0-14/batch/create",
            "PATCH /crm/objects/{version}/quotes/{id}",
        ] {
            assert!(hubspot.money.iter().any(|r| r == m), "{m}");
        }
        assert!(!hubspot.money.iter().any(|r| r.ends_with("/search")));
        for e in [&figma, &monday, &hubspot] {
            let d = &e.description;
            assert!(d.test.is_some() && e.pastes && !e.developer, "{}", e.id());
            for r in d
                .reads
                .iter()
                .chain(&e.money)
                .chain(&e.others_writing)
                .filter(|r| !r.starts_with("GRAPHQL "))
            {
                super::super::route(r).unwrap_or_else(|x| panic!("{}: {r}: {x:#}", e.id()));
            }
        }
    }

    /// **Every entry is one `link` takes, and all of them together**: no two
    /// share a placeholder or a variable, but those that sign with AWS's
    /// keys, which share AWS's (step 18c, profiles).
    #[test]
    fn every_entry_links_beside_every_other() {
        let cfg = crate::test_support::scratch("ponto-catalog");
        let all = entries();
        assert!(!all.is_empty());
        let mut signing = 0;
        for e in &all {
            let d = e
                .with_choices(&defaults(e))
                .unwrap_or_else(|x| panic!("{}: {x:#}", e.id()));
            assert_eq!(d.origin, Origin::Catalog, "{}", e.id());
            assert!(matches!(d.terms, Terms::Checked(_)), "{}", e.id());
            // An MCP server's check is listing its tools (step 9c). **A
            // SigV4 key's too** (#1935 section 3, step 2): the harness signs
            // it as `call_api` does.
            assert!(
                d.test.is_some() || matches!(d.kind, Kind::RemoteMcp { .. }),
                "{}: Setup checks every key",
                e.id()
            );
            assert!(e.key_page.starts_with("https://"), "{}", e.id());
            assert!(!e.key_how.is_empty(), "{}", e.id());
            if d.engine == Engine::SigV4 {
                signing += 1;
            }
            link(&cfg, &d, &Secret::from("k-0123456789"), 1)
                .unwrap_or_else(|x| panic!("{}: {x:#}", e.id()));
        }
        let l = load(&cfg);
        assert_eq!(l.connections.len(), all.len(), "{:?}", l.skipped);
        assert_eq!(signing, 2, "R2's and AWS's, side by side");
        assert!(find("github").is_some());
        // **GitLab, on Yuki's answer** (2026-11-01): checked terms, a sign-in
        // and a pasted key both, and never handed in.
        let gl = find("gitlab").expect("gitlab is in");
        assert!(matches!(gl.description.terms, Terms::Checked(_)));
        assert!(gl.pastes && gl.device.is_some());
        assert!(!gl.hand_in);
        // **Nor Atlassian**: its Developer Terms forbid sharing access keys
        // with a third party (§2.1).
        assert!(!find("atlassian").unwrap().hand_in);
        // **Nor Bitbucket**: Atlassian's Developer Terms forbid sharing access
        // keys with a third party (§2.1). **Nor Sentry's MCP server**: its
        // terms keep a user's credentials to themselves (§2.2).
        assert!(!find("bitbucket").unwrap().hand_in);
        assert!(!find("sentry").unwrap().hand_in);
        // **Nor Notion's MCP server**: its Developer Terms make access
        // non-transferable (§2.1, §3.1(a)).
        assert!(!find("notion").unwrap().hand_in);
        // **Nor Vercel**: its API Terms make tokens non-transferable (§4.1).
        assert!(!find("vercel").unwrap().hand_in);
        // **Nor Supabase**: its terms give non-transferable access (§2a).
        assert!(!find("supabase").unwrap().hand_in);
        // **Nor Airtable or Asana**: their terms keep tokens from third
        // parties.
        assert!(!find("airtable").unwrap().hand_in);
        assert!(!find("asana").unwrap().hand_in);
        // **Nor Mastodon**: its servers' rules vary, and keep a login to
        // its person.
        assert!(!find("mastodon").unwrap().hand_in);
        // **Nor Figma** (j2 on #2134): its Developer Terms keep keys from
        // being shared.
        assert!(!find("figma").unwrap().hand_in);
        assert!(entries()
            .iter()
            .filter(|e| ![
                "figma",
                // **Batch 2's one-person entries** (t12761): their terms keep
                // keys from being shared.
                "slack",
                "calendly",
                "clickup",
                "smartsheet",
                "coda",
                "pagerduty",
                "wrike",
                "elevenlabs",
                "gitlab",
                "atlassian",
                "bitbucket",
                "notion",
                "sentry",
                "vercel",
                "supabase",
                "airtable",
                "asana",
                "hcp-terraform",
                "stripe",
                "trello",
                "cloudflare-r2",
                "fastmail",
                "airtable-mcp",
                "mastodon",
                // **Nor AWS yet** (step 18c, part 2): its terms let a key be
                // disclosed to agents (§2.4), but a key handed in signs for
                // itself, which the way out refuses as not its
                // placeholder's.
                "aws",
                // **Nor Google's MCP servers** (#1503): the operator's app's
                // grant, for the person who signed in.
                "gmail",
                "google-drive",
                "google-calendar"
            ]
            .contains(&e.id().as_str()))
            .all(|e| e.hand_in));
    }

    /// **The person chooses the rule, the groups switch and, for their own
    /// host, its address. Nothing else.**
    #[test]
    fn an_entry_takes_only_the_persons_choices() {
        let gh = find("github").unwrap();
        let d = gh
            .describe(&Choices {
                rule: Rule::ReadOnly,
                groups: true,
                private_host: None,
                filled: Default::default(),
            })
            .unwrap();
        assert_eq!((d.rule, d.groups), (Rule::ReadOnly, true));
        let mut back = d.clone();
        back.rule = gh.description.rule;
        back.groups = gh.description.groups;
        assert_eq!(back, gh.description, "the rest is the entry's");

        // An address only for an entry that asks for one, and always for it.
        let e = gh
            .describe(&Choices {
                private_host: ha_at(),
                ..Choices::default()
            })
            .unwrap_err();
        assert!(format!("{e}").contains("no address"), "{e}");
        let ha = find("home-assistant").unwrap();
        let e = ha.describe(&Choices::default()).unwrap_err();
        assert!(format!("{e}").contains("homeassistant.local"), "{e}");
        let d = ha.describe(&defaults(&ha)).unwrap();
        assert_eq!(d.private_host, ha_at());

        // **"Read and change freely" for every entry pasted** (#2039, D1).
        for e in entries().into_iter().filter(|e| e.pastes) {
            let mut c = defaults(&e);
            c.rule = Rule::ReadAndChange;
            assert!(e.describe(&c).is_ok(), "{}", e.id());
        }
        let free = Choices {
            rule: Rule::ReadAndChange,
            ..Choices::default()
        };
        // Linear marks nothing it could always ask (G1): freely all the same.
        let linear = find("linear").unwrap();
        assert_eq!(linear.describe(&free).unwrap().rule, Rule::ReadAndChange);
    }

    /// **A connection linked before a catalog fix gets it** (j8 on #1374):
    /// GitHub linked before git's fetch was a read reads it now, with the
    /// person's rule, groups switch and own always-ask kept; one by hand,
    /// or with an id the catalog no longer has, stays as stored.
    #[test]
    fn a_catalog_connection_follows_todays_entry_and_keeps_its_persons_choices() {
        let mut old = find("github").unwrap().description;
        old.reads = vec![];
        old.hosts.truncate(2);
        old.rule = Rule::ReadOnly;
        old.groups = true;
        old.always_ask.push("POST /user/emails".into());
        old.hosts.push(Host::parse("old.github.example").unwrap());
        let today = find("github").unwrap().description;
        let d = follow(&old).expect("the catalog's");
        assert_eq!(d.reads, ["POST /{owner}/{repo}/git-upload-pack"]);
        // **Hosts only narrow** (deploy's N1 on #1376): a dropped one goes,
        // an added one waits for Replace key's page.
        assert_eq!(d.hosts, today.hosts[..2]);
        assert_eq!(renew(&old).unwrap().hosts, today.hosts);
        assert_eq!((d.rule, d.groups), (Rule::ReadOnly, true));
        assert!(d.always_ask.iter().any(|r| r == "POST /user/emails"));
        assert!(today.always_ask.iter().all(|r| d.always_ask.contains(r)));
        let mut by_hand = old.clone();
        by_hand.origin = Origin::ByHand;
        assert_eq!(follow(&by_hand), None);
        let mut gone = old.clone();
        gone.id = Id::parse("gone-service").unwrap();
        assert_eq!(follow(&gone), None);
        // **A "freely" today's entry offers stays; one it doesn't drops to
        // asking** (N2): GitHub offers it, Linear doesn't.
        let mut free = old;
        free.rule = Rule::ReadAndChange;
        free.check().unwrap();
        assert_eq!(follow(&free).unwrap().rule, Rule::ReadAndChange);
        let mut linear = find("linear").unwrap().description;
        linear.always_ask = vec!["POST /api/keys".into()];
        linear.rule = Rule::ReadAndChange;
        linear.check().unwrap();
        assert_eq!(follow(&linear).unwrap().rule, Rule::ReadAndChange);
        assert_eq!(renew(&linear).unwrap().rule, Rule::ReadAndChange);
    }

    /// **What always asks, and what reads** (step 4): every entry's lists
    /// are routes the way out reads, GitHub's hold the install token's and
    /// branch protection, and GitHub's and Linear's GraphQL is a path a
    /// query reads at. Every entry but Linear offers "read and change
    /// freely".
    /// **What a person may always allow** (part C): routes in the way out's
    /// grammar, none a read, none on the GraphQL path, none that always
    /// asks; Linear, all GraphQL, has none.
    #[test]
    fn each_entry_lists_what_may_always_be_allowed() {
        for e in entries() {
            let d = &e.description;
            // Linear is all GraphQL; Microsoft offers no "read and change
            // freely", so nothing to always allow; nor do the MCP servers,
            // whose calls aren't routes.
            assert_eq!(
                e.always.is_empty(),
                [
                    "linear",
                    "microsoft",
                    "notion",
                    "sentry",
                    "fastmail",
                    // **AWS** (step 18c, part 2): one path for every query
                    // and JSON operation, and S3's routes would cover other
                    // REST APIs' too.
                    "aws",
                    "airtable-mcp",
                    // **Google's MCP servers** (#1503).
                    "gmail",
                    "google-drive",
                    "google-calendar",
                    // **Added since #2039** (t12761), when nothing is always
                    // allowed any more.
                    "figma",
                    "monday",
                    "hubspot",
                    "slack",
                    "calendly",
                    "clickup",
                    "smartsheet",
                    "coda",
                    "pagerduty",
                    "tailscale",
                    "wrike",
                    "elevenlabs",
                ]
                .contains(&e.id().as_str()),
                "{}",
                e.id()
            );
            for r in &e.always {
                super::super::route(r).unwrap();
                assert!(!r.starts_with("GET "), "{r}");
                assert!(!d.always_ask.contains(r), "{r}");
                if let Some(g) = &d.graphql {
                    assert!(!r.ends_with(&format!(" {g}")), "{r}");
                }
            }
        }
    }

    #[test]
    fn each_entry_marks_what_always_asks() {
        for e in entries() {
            // Linear changes only through GraphQL, and marks no mutation yet;
            // Microsoft asks before every change; GitLab marks none of its
            // GraphQL mutations yet either, and Fly.io not all of its.
            assert_eq!(
                e.changes_freely,
                ![
                    "linear",
                    "microsoft",
                    "gitlab",
                    "fly",
                    "notion",
                    "sentry",
                    "stripe",
                    "fastmail",
                    "airtable-mcp",
                    "gmail",
                    "google-drive",
                    "google-calendar"
                ]
                .contains(&e.id().as_str()),
                "{}",
                e.id()
            );
            let d = &e.description;
            // Linear is all GraphQL, and an MCP server's calls aren't routes:
            // its tools run under the `readOnlyHint` gate (#917).
            let no_routes = [
                "linear",
                "notion",
                "sentry",
                "fastmail",
                "airtable-mcp",
                "gmail",
                "google-drive",
                "google-calendar",
            ]
            .contains(&e.id().as_str());
            // **Added since #2039** (t12761): nothing always asks, so an
            // entry added after lists none; its money asks.
            let since_2039 = [
                "figma",
                "monday",
                "hubspot",
                "slack",
                "calendly",
                "clickup",
                "smartsheet",
                "coda",
                "pagerduty",
                "tailscale",
                "wrike",
                "elevenlabs",
            ]
            .contains(&e.id().as_str());
            assert_eq!(
                d.always_ask.is_empty(),
                no_routes || since_2039,
                "{}",
                e.id()
            );
            // **Reads that hand over secrets are changes**: GitLab's CI
            // variables (j2's note 3 on #1425), Atlassian's apps' properties,
            // and the core list's code hosts' and hosting's.
            assert_eq!(
                d.changes.is_empty(),
                ![
                    "gitlab",
                    "atlassian",
                    "bitbucket",
                    "cloudflare",
                    "vercel",
                    "fly",
                    "digitalocean",
                    "supabase",
                    "hcp-terraform",
                    "stripe",
                    // A secret's value, a parameter, a password (step 18c,
                    // part 2).
                    "aws",
                    // **Slack's writes by `GET`** (t12761), Wrike's
                    // `?method=` and ElevenLabs' session tokens.
                    "slack",
                    "wrike",
                    "elevenlabs",
                ]
                .contains(&e.id().as_str()),
                "{}",
                e.id()
            );
        }
        let gh = find("github").unwrap().description;
        for r in [
            "POST /repos/{owner}/{repo}/keys",
            "POST /repos/{owner}/{repo}/hooks",
            "PUT /repos/{owner}/{repo}/collaborators/{user}",
            "POST /gists",
            "DELETE /repos/{owner}/{repo}",
            "PUT /repos/{owner}/{repo}/branches/**",
            "POST /repos/{owner}/{repo}/rulesets/**",
            "DELETE /orgs/{org}/rulesets/**",
        ] {
            assert!(gh.always_ask.iter().any(|a| a == r), "{r}");
        }
        assert_eq!(gh.graphql.as_deref(), Some("/graphql"));
        // Its mutations too, so "freely" can't change them through GraphQL.
        for f in [
            "GRAPHQL updateRepository",
            "GRAPHQL deleteBranchProtectionRule",
        ] {
            assert!(gh.always_ask.iter().any(|a| a == f), "{f}");
        }
        // **git's fetch reads, and its push changes** (j9, 2026-10-31): the
        // one read is upload-pack's, which `vilago-proxy`'s
        // `gits_fetch_reads_and_its_push_changes` matches as a read.
        assert_eq!(gh.reads, ["POST /{owner}/{repo}/git-upload-pack"]);
        assert!(!gh.reads.iter().any(|r| r.contains("receive-pack")));
        assert_eq!(
            find("linear").unwrap().description.graphql.as_deref(),
            Some("/graphql")
        );
        let todoist = find("todoist").unwrap().description;
        assert!(todoist.always_ask.iter().any(|a| a == "POST /api/v1/sync"));
        let ha = find("home-assistant").unwrap().description;
        assert_eq!(ha.reads, ["POST /api/template"]);
        assert!(ha.always_ask.iter().any(|a| a == "POST /api/config/**"));
    }

    /// **GitHub's device sign-in fits its entry, and waits for its client
    /// id** (step 13b): its endpoints are on its hosts; none is offered
    /// while the project's client id isn't registered; once it is, the
    /// description is signed in by device, with the person's choices, and
    /// revoked where its authorized apps are. An endpoint off its hosts, or
    /// a query on one, a client id with a space, or nowhere to type the
    /// code is refused. No other entry has one yet.
    #[test]
    fn a_device_sign_in_fits_its_entry_and_waits_for_its_client_id() {
        let gh = find("github").unwrap();
        let s = gh.device.clone().expect("GitHub signs in by device");
        s.check(&gh.description).unwrap();
        assert!(
            gh.describe_signed_in(&Choices::default())
                .unwrap()
                .is_none(),
            "no client id yet"
        );
        let mut with = gh.clone();
        with.device.as_mut().unwrap().client_id = Some("Ov23liExample0123".into());
        let c = Choices {
            rule: Rule::ReadOnly,
            groups: true,
            private_host: None,
            filled: Default::default(),
        };
        let (d, s) = with.describe_signed_in(&c).unwrap().unwrap();
        assert_eq!(d.engine, Engine::DeviceGrant);
        assert_eq!((d.rule, d.groups), (Rule::ReadOnly, true));
        assert_eq!(
            d.revoke,
            Some(Revoke::Page(
                "https://github.com/settings/applications".into()
            ))
        );
        assert_eq!(s.client_id.as_deref(), Some("Ov23liExample0123"));
        for (device, bad) in [
            (true, "https://evil.example.com/login/device/code"),
            (false, "http://github.com/login/oauth/access_token"),
            (false, "https://github.com/login/oauth/access_token?x=1"),
        ] {
            let mut s = s.clone();
            if device {
                s.device_endpoint = bad.into();
            } else {
                s.token_endpoint = bad.into();
            }
            assert!(s.check(&d).is_err(), "{bad}");
        }
        let mut spaced = s.clone();
        spaced.client_id = Some("has space".into());
        assert!(spaced.check(&d).is_err());
        let mut nowhere = s.clone();
        nowhere.verify_hosts.clear();
        assert!(nowhere.check(&d).is_err());
        assert!(entries()
            .iter()
            .filter(|e| !["github", "gitlab", "microsoft"].contains(&e.id().as_str()))
            .all(|e| e.device.is_none()));
    }

    /// **Microsoft is signed in to, never pasted** (step 13b3): its paste is
    /// refused; its sign-in waits for the operator's client id, then is on
    /// `consumers` with `offline_access`, typed on Microsoft's own page,
    /// with the operator's checklist; its terms were checked, and what
    /// hands mail or files on always asks.
    /// **Each entry's others' writing is in the way out's grammar**, a
    /// `GRAPHQL` field only where it has a GraphQL path, and every entry
    /// whose service holds other people's words lists some.
    #[test]
    fn others_writing_is_routes_and_fields_the_way_out_reads() {
        for e in entries() {
            let d = &e.description;
            for r in &e.others_writing {
                // **An AWS operation** (step 18c, part 2): a SigV4 key's.
                if let Some(op) = super::super::aws_operation(r) {
                    op.unwrap_or_else(|x| panic!("{}: {x:#}", e.id()));
                    assert_eq!(d.engine, Engine::SigV4, "{}: {r}", e.id());
                    continue;
                }
                match r.strip_prefix("GRAPHQL ") {
                    Some(f) => {
                        assert!(d.graphql.is_some(), "{}: {r}", e.id());
                        assert!(
                            !f.is_empty()
                                && f.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                            "{}: {r}",
                            e.id()
                        );
                    }
                    None => {
                        super::super::route(r).unwrap_or_else(|x| panic!("{}: {r}: {x:#}", e.id()))
                    }
                }
            }
            // Home Assistant, Fly.io and DigitalOcean read nobody else's; an
            // MCP server's results are marked as its own (#917).
            let listed = !e.others_writing.is_empty();
            assert_eq!(
                listed,
                ![
                    "home-assistant",
                    "fly",
                    "digitalocean",
                    "notion",
                    "sentry",
                    "hetzner",
                    "fastmail",
                    "airtable-mcp",
                    "gmail",
                    "google-drive",
                    "google-calendar"
                ]
                .contains(&e.id().as_str()),
                "{}",
                e.id()
            );
        }
    }

    /// **The core list's code hosts and hosting mark what always asks**
    /// (2026-11-03): keys and tokens, webhooks and members, CI's variables
    /// set and its runs started (Yuki, 2026-11-02: "Always ask for both"),
    /// what sends data elsewhere, what can't be taken back; their reads that
    /// hand over secrets are changes; what they read of others' writing is
    /// listed; and each one's everyday changes may be always allowed.
    #[test]
    fn the_code_hosts_and_hosting_mark_what_always_asks() {
        let has = |list: &[String], r: &str| list.iter().any(|a| a == r);
        let r = "/2.0/repositories/{workspace}/{repo}";
        let bb = find("bitbucket").unwrap();
        let d = &bb.description;
        for a in [
            "POST /2.0/users/{user}/ssh-keys".to_string(),
            format!("POST {r}/deploy-keys"),
            format!("PUT {r}/permissions-config/users/{{user}}"),
            format!("POST {r}/hooks"),
            format!("DELETE {r}"),
            format!("POST {r}/pipelines_config/variables"),
            format!("POST {r}/deployments_config/environments/{{environment}}/variables"),
            "POST /2.0/workspaces/{workspace}/pipelines-config/variables".to_string(),
            format!("POST {r}/pipelines"),
            format!("POST {r}/src"),
        ] {
            assert!(has(&d.always_ask, &a), "bitbucket: {a}");
        }
        assert!(has(
            &d.changes,
            &format!("GET {r}/pipelines_config/variables")
        ));
        assert!(has(&bb.others_writing, &format!("GET {r}/pullrequests/**")));
        assert_eq!(d.reads, ["POST /{workspace}/{repo}/git-upload-pack"]);
        assert!(d.also.contains(&Placement::Basic {
            username: "x-bitbucket-api-token-auth".into(),
            password: "{}".into(),
        }));
        let a = "/client/v4/accounts/{account}";
        let cf = find("cloudflare").unwrap();
        for x in [
            "POST /client/v4/user/tokens".to_string(),
            format!("POST {a}/tokens"),
            format!("POST {a}/members"),
            format!("POST {a}/logpush/jobs"),
            format!("PUT {a}/workers/scripts/{{script}}/secrets"),
            format!("POST {a}/workers/scripts/{{script}}/deployments"),
            format!("PATCH {a}/pages/projects/{{project}}"),
            format!("POST {a}/pages/projects/{{project}}/deployments/**"),
            "DELETE /client/v4/zones/{zone}".to_string(),
        ] {
            assert!(has(&cf.description.always_ask, &x), "cloudflare: {x}");
        }
        for x in [
            format!("GET {a}/cfd_tunnel/{{tunnel}}/token"),
            format!("GET {a}/pages/projects/{{project}}/upload-token"),
        ] {
            assert!(has(&cf.description.changes, &x), "cloudflare: {x}");
        }
        let vc = find("vercel").unwrap();
        for x in [
            "POST /v3/user/tokens",
            "POST /v1/webhooks",
            "POST /v10/projects/{project}/env",
            "POST /v13/deployments",
            "GET /v1/integrations/deploy/{project}/{hook}",
            "PATCH /v9/projects/{project}",
        ] {
            assert!(has(&vc.description.always_ask, x), "vercel: {x}");
        }
        for x in [
            "GET /v1/projects/{project}/env/{env}",
            "GET /v9/projects/{project}",
        ] {
            assert!(has(&vc.description.changes, x), "vercel: {x}");
        }
        let fly = find("fly").unwrap();
        for x in [
            "POST /v1/apps/{app}/secrets",
            "POST /v1/apps/{app}/machines/{machine}/exec",
            "POST /v1/apps/{app}/machines",
            "GRAPHQL setSecrets",
            "GRAPHQL createLimitedAccessToken",
        ] {
            assert!(has(&fly.description.always_ask, x), "fly: {x}");
        }
        assert!(has(&fly.description.changes, "GET /v1/apps/{app}/secrets"));
        assert_eq!(fly.description.graphql.as_deref(), Some("/graphql"));
        let dgo = find("digitalocean").unwrap();
        for x in [
            "POST /v2/account/keys",
            "PUT /v2/apps/{app}",
            "POST /v2/apps/{app}/deployments",
            "PUT /v2/firewalls/{firewall}",
            "DELETE /v2/droplets/{droplet}",
        ] {
            assert!(has(&dgo.description.always_ask, x), "digitalocean: {x}");
        }
        for x in [
            "GET /v2/kubernetes/clusters/{cluster}/kubeconfig",
            "GET /v2/registries/{registry}/docker-credentials",
            "GET /v2/databases/{database}",
        ] {
            assert!(has(&dgo.description.changes, x), "digitalocean: {x}");
        }
        // Every route parses, and nothing always allowed always asks.
        for e in [&bb, &cf, &vc, &fly, &dgo] {
            let d = &e.description;
            for r in d.always_ask.iter().chain(&d.changes).chain(&d.reads) {
                if !r.starts_with("GRAPHQL ") {
                    super::super::route(r).unwrap_or_else(|x| panic!("{}: {r}: {x:#}", e.id()));
                }
            }
            assert!(!e.always.is_empty(), "{}", e.id());
        }
    }

    /// **Atlassian's key goes with its person's email and site** (#1443's
    /// asks): Basic with the email as its user name, at their own
    /// `{site}.atlassian.net` first, then `api.atlassian.com` for a scoped
    /// token. Every Jira and Confluence route is listed at the site and
    /// through the gateway alike. Never handed in.
    #[test]
    fn atlassians_key_goes_with_its_persons_email_and_site() {
        let e = find("atlassian").unwrap();
        let d = &e.description;
        assert_eq!(
            d.placement,
            Placement::Basic {
                username: super::super::USERNAME.into(),
                password: "{}".into(),
            }
        );
        let site = d.asks.site.as_ref().unwrap();
        assert_eq!(site.template.as_deref(), Some("{site}.atlassian.net"));
        assert!(d.asks.username.is_some());
        assert!(!e.hand_in && e.pastes && e.changes_freely);
        // **Filled in**, its site comes first, and its check goes there.
        let filled = e
            .describe(&Choices {
                filled: Filled {
                    username: Some("yuki@example.com".into()),
                    site: Some("Acme".into()),
                    value: None,
                    host: None,
                    region: None,
                },
                ..Choices::default()
            })
            .unwrap();
        assert_eq!(
            filled.hosts_now(),
            [host("acme.atlassian.net"), host("api.atlassian.com")]
        );
        assert!(filled.test.as_ref().unwrap().host.is_none(), "its site's");
        // Not filled in, it can't be linked.
        let cfg = crate::test_support::scratch("ponto-catalog-atlassian");
        let bare = e.describe(&Choices::default()).unwrap();
        assert!(link(&cfg, &bare, &Secret::from("ATATT3x-0123456789"), 1).is_err());
        link(&cfg, &filled, &Secret::from("ATATT3x-0123456789"), 1).unwrap();
        // **Each route at the site and through the gateway.**
        let has = |l: &[String], r: &str| l.iter().any(|a| a == r);
        for (r, gw) in [
            (
                "POST /rest/api/3/webhook",
                "POST /ex/jira/{cloud}/rest/api/3/webhook",
            ),
            (
                "PUT /rest/api/3/project/{project}/permissionscheme",
                "PUT /ex/jira/{cloud}/rest/api/3/project/{project}/permissionscheme",
            ),
            (
                "DELETE /rest/api/3/project/{project}",
                "DELETE /ex/jira/{cloud}/rest/api/3/project/{project}",
            ),
            (
                "POST /wiki/api/v2/user/access/invite-by-email",
                "POST /ex/confluence/{cloud}/wiki/api/v2/user/access/invite-by-email",
            ),
            (
                "PUT /wiki/api/v2/pages/{id}/permissions",
                "PUT /ex/confluence/{cloud}/wiki/api/v2/pages/{id}/permissions",
            ),
            (
                "POST /wiki/api/v2/admin-key",
                "POST /ex/confluence/{cloud}/wiki/api/v2/admin-key",
            ),
        ] {
            assert!(has(&d.always_ask, r) && has(&d.always_ask, gw), "{r}");
        }
        for r in [
            "GET /rest/api/3/issue/{issue}/comment",
            "GET /ex/confluence/{cloud}/wiki/api/v2/pages/**",
        ] {
            assert!(has(&e.others_writing, r), "{r}");
        }
        assert!(has(&d.reads, "POST /ex/jira/{cloud}/rest/api/3/search/jql"));
        for r in d
            .always_ask
            .iter()
            .chain(&d.reads)
            .chain(&d.changes)
            .chain(&e.always)
        {
            super::super::route(r).unwrap_or_else(|x| panic!("{r}: {x:#}"));
        }
    }

    /// **Notion's and Sentry's MCP servers are signed in to, never pasted**
    /// (step 11b): each is an MCP server on its own host, found by its
    /// resource metadata there, with no web test and no route rules; a paste
    /// is refused and a sign-in described. Neither is ever handed in.
    #[test]
    fn mcp_servers_are_signed_in_to_through_the_browser_never_pasted() {
        // **Fastmail's and Airtable's too** (2026-11-03). Airtable's is found
        // at its origin, which its resource metadata names, and its sign-in
        // server is on airtable.com, its second host.
        for (id, url, found) in [
            (
                "notion",
                "https://mcp.notion.com/mcp",
                "https://mcp.notion.com/mcp",
            ),
            (
                "sentry",
                "https://mcp.sentry.dev/mcp",
                "https://mcp.sentry.dev/mcp",
            ),
            (
                "fastmail",
                "https://api.fastmail.com/mcp",
                "https://api.fastmail.com/mcp",
            ),
            (
                "airtable-mcp",
                "https://mcp.airtable.com/mcp",
                "https://mcp.airtable.com",
            ),
        ] {
            let e = find(id).unwrap();
            let d = &e.description;
            assert_eq!(d.kind, Kind::RemoteMcp { url: url.into() }, "{id}");
            assert_eq!(d.hosts.len(), 1 + usize::from(id == "airtable-mcp"), "{id}");
            assert!(url.starts_with(&format!("https://{}/", d.hosts[0])), "{id}");
            assert!(!e.personal_only, "{id}: on every install");
            assert!(!e.pastes && d.test.is_none(), "{id}");
            assert!(
                e.describe(&Choices::default()).is_err(),
                "{id}: never pasted"
            );
            let (signed, s) = e
                .describe_code_signed_in(&Choices::default())
                .unwrap()
                .unwrap();
            assert_eq!(s.found_at, Discovery::Resource(found.into()), "{id}");
            assert_eq!(signed.engine, Engine::CodeWithPkce, "{id}");
            assert!(matches!(d.terms, Terms::Checked(_)), "{id}");
            assert!(!e.hand_in, "{id}");
        }
        // **Notion's terms line names what keeps it so** (§2.1, §3.1(l)).
        let Terms::Checked(line) = find("notion").unwrap().description.terms else {
            panic!("checked")
        };
        for k in [
            "§2.1",
            "§3.1(a)",
            "§3.1(l)",
            "never handed to an agent",
            "OAuth only",
            // **Yuki's call, and §4.2 still his** (j2's nit on #1450).
            "by Yuki's call",
            "privacy policy (§4.2) are still his",
        ] {
            assert!(line.contains(k), "{k}: {line}");
        }
    }

    /// **The calls that move money are listed apart from what always asks**
    /// (#1950; j2's fix 1), so "Always allow", which covers what always asks
    /// (Yuki, t9868), never covers them: domains bought, transferred in or
    /// renewed, plans and subscriptions, reservations, sponsorships. A service
    /// with none to list lists none.
    #[test]
    fn the_catalog_lists_the_calls_that_move_money_apart_from_what_always_asks() {
        let money = |id: &str| find(id).unwrap().money;
        let has = |id: &str, r: &str| money(id).iter().any(|m| m == r);
        assert!(has("vercel", "POST /v1/registrar/domains/buy"));
        assert!(has(
            "vercel",
            "POST /v1/registrar/domains/{domain}/transfer"
        ));
        assert!(has(
            "cloudflare",
            "POST /client/v4/zones/{zone}/subscription"
        ));
        assert!(has(
            "cloudflare",
            "POST /client/v4/accounts/{account}/subscriptions"
        ));
        for op in [
            "route53domains:RegisterDomain",
            "route53domains:TransferDomain",
            "ec2:PurchaseReservedInstancesOffering",
            "savingsplans:CreateSavingsPlan",
        ] {
            assert!(has("aws", &format!("OP {op}")), "{op}");
        }
        // **Servers that bill by the hour** (Yuki, t10007): creating one asks.
        assert!(has("digitalocean", "POST /v2/droplets"));
        assert!(has("hetzner", "POST /v1/servers"));
        assert!(has("aws", "OP ec2:RunInstances"));
        assert!(has("fly", "POST /v1/apps/{app}/machines"));
        assert!(has("github", "GRAPHQL createSponsorship"));
        assert!(has("supabase", "POST /v1/projects/{ref}/upgrade"));
        // **And the rest of what bills while it exists** (#2027).
        for (id, r) in [
            ("aws", "OP ec2:RequestSpotInstances"),
            ("aws", "OP ec2:RequestSpotFleet"),
            ("aws", "OP ec2:CreateFleet"),
            ("aws", "OP ec2:CreateVolume"),
            ("aws", "OP rds:CreateDBInstance"),
            ("aws", "OP rds:CreateDBCluster"),
            ("aws", "OP elasticloadbalancing:CreateLoadBalancer"),
            ("aws", "POST /clusters"),
            ("aws", "POST /clusters/{cluster}/node-groups"),
            ("digitalocean", "POST /v2/databases"),
            ("digitalocean", "POST /v2/kubernetes/clusters"),
            ("digitalocean", "POST /v2/volumes"),
            ("digitalocean", "POST /v2/load_balancers"),
            ("hetzner", "POST /v1/volumes"),
            ("hetzner", "POST /v1/load_balancers"),
            ("fly", "POST /v1/apps/{app}/volumes"),
        ] {
            assert!(has(id, r), "{id}: {r}");
        }
        assert!(money("linear").is_empty());
        // **A deployment or a delete is not money**: it is what always asks,
        // and "Always allow" covers it.
        assert!(!has(
            "cloudflare",
            "POST /client/v4/accounts/{account}/pages/projects/{project}/deployments"
        ));
        assert!(!money("cloudflare").iter().any(|r| r.starts_with("DELETE")));
    }

    /// **Where a key can be stored in another service** (#1947 PR 2): the
    /// catalog lists Cloudflare's Workers and Pages secrets, Fly's app
    /// secrets and DigitalOcean's App Platform variables of type SECRET, each
    /// with where its value is; **Hetzner Cloud lists none, as its API has no
    /// secret store**. Every store's route is one the entry always asks
    /// about, so it asks even where nothing else would hold it.
    #[test]
    fn the_catalog_lists_where_a_key_can_be_stored_and_each_asks_always() {
        let stores = |id: &str| find(id).unwrap().stores;
        let routes = |id: &str| stores(id).into_iter().map(|s| s.route).collect::<Vec<_>>();
        assert_eq!(
            routes("cloudflare"),
            [
                "PUT /client/v4/accounts/{account}/workers/scripts/{script}/secrets",
                "PATCH /client/v4/accounts/{account}/pages/projects/{project}",
            ]
        );
        assert!(stores("fly").is_empty(), "Fly's isn't measured yet");
        assert_eq!(
            routes("digitalocean"),
            ["POST /v2/apps", "PUT /v2/apps/{app}"]
        );
        let do_paths: Vec<String> = stores("digitalocean")[1]
            .paths
            .iter()
            .map(|p| p.path.clone())
            .collect();
        assert_eq!(
            do_paths.len(),
            6,
            "the app's, and five kinds of component's"
        );
        assert!(do_paths.contains(&"spec.services.*.envs.*.value".to_string()));
        assert!(
            stores("digitalocean")[1]
                .paths
                .iter()
                .all(|p| p.when == Some(("type".into(), "SECRET".into()))
                    && p.name.as_deref() == Some("key")),
            "only a SECRET's value, named by its key"
        );
        assert!(
            stores("hetzner").is_empty(),
            "Hetzner Cloud has no secret store"
        );
        for e in entries().iter().filter(|e| !e.stores.is_empty()) {
            for st in &e.stores {
                assert!(
                    e.description.always_ask.contains(&st.route),
                    "{}: {} isn't one it always asks about",
                    e.id(),
                    st.route
                );
                assert!(!st.paths.is_empty());
            }
            // A service that stores keys isn't itself money: nothing here
            // stores into one.
            assert_ne!(e.category, Category::Money, "{}", e.id());
        }
        // **A key that may be stored**: not Stripe's, nor GitLab's.
        assert!(!find("stripe").unwrap().hand_in && !find("gitlab").unwrap().hand_in);
    }

    /// **Hetzner Cloud and Supabase mark what always asks** (batch 2,
    /// 2026-11-03): Hetzner's root passwords, rescue and console, firewalls,
    /// DNS and every delete; Supabase's keys, secrets, SQL, functions, auth
    /// and network settings, members and drains, its secret reads as
    /// changes, its read-only SQL a change and others' writing.
    #[test]
    fn hetzner_and_supabase_mark_what_always_asks() {
        let has = |list: &[String], r: &str| list.iter().any(|a| a == r);
        let hz = find("hetzner").unwrap();
        for a in [
            "POST /v1/ssh_keys",
            "POST /v1/servers/{id}/actions/reset_password",
            "POST /v1/servers/{id}/actions/enable_rescue",
            "POST /v1/servers/{id}/actions/request_console",
            "PUT /v1/firewalls/{id}",
            "POST /v1/zones/{zone}/rrsets",
            "DELETE /v1/**",
        ] {
            assert!(has(&hz.description.always_ask, a), "hetzner: {a}");
        }
        assert!(hz.hand_in && hz.changes_freely);
        let sb = find("supabase").unwrap();
        let d = &sb.description;
        for a in [
            "POST /v1/projects/{ref}/api-keys",
            "POST /v1/projects/{ref}/secrets",
            "POST /v1/projects/{ref}/functions/deploy",
            "POST /v1/projects/{ref}/database/query",
            "PATCH /v1/projects/{ref}/config/auth",
            "PATCH /v1/projects/{ref}/network-restrictions",
            "POST /v2/organizations/{slug}/members/invitations",
            "DELETE /v1/projects/{ref}",
        ] {
            assert!(has(&d.always_ask, a), "supabase: {a}");
        }
        for c in [
            "GET /v1/projects/{ref}/api-keys",
            "GET /v1/projects/{ref}/secrets",
            "GET /v1/projects/{ref}/config/auth",
        ] {
            assert!(has(&d.changes, c), "supabase: {c}");
        }
        // **Its read-only SQL is a change** (j2's note on #1445): it reads
        // auth's tokens and secrets, as `pg_read_all_data` with `bypassrls`.
        let read_only = "POST /v1/projects/{ref}/database/query/read-only";
        assert!(d.reads.is_empty());
        assert!(has(&d.changes, read_only));
        assert!(has(&sb.others_writing, read_only));
        assert!(!sb.hand_in);
        for e in [&hz, &sb] {
            let d = &e.description;
            for r in d.always_ask.iter().chain(&d.changes).chain(&d.reads) {
                super::super::route(r).unwrap_or_else(|x| panic!("{}: {r}: {x:#}", e.id()));
            }
        }
    }

    /// **Airtable and Asana are offered only on an install that serves one
    /// person** (Yuki, 2026-11-03), and no other entry is; each marks what
    /// always asks, its others' writing and what may always be allowed, its
    /// terms line saying why.
    #[test]
    fn airtable_and_asana_are_for_one_person_and_mark_what_always_asks() {
        let personal: Vec<String> = entries()
            .iter()
            .filter(|e| e.personal_only)
            .map(|e| e.id().to_string())
            .collect();
        // **Figma** (t12761): its terms keep keys from being shared.
        assert_eq!(
            personal,
            [
                "vercel",
                "airtable",
                "asana",
                "hcp-terraform",
                "figma",
                "slack",
                "calendly",
                "clickup",
                "smartsheet",
                "coda",
                "pagerduty",
                "wrike",
                "elevenlabs",
            ]
        );
        // **None of them stored in another service** (j2 on #2134): the
        // same terms keep its key from being shared there.
        for e in entries().iter().filter(|e| e.personal_only) {
            assert!(!e.hand_in, "{}", e.id());
        }
        let has = |list: &[String], r: &str| list.iter().any(|a| a == r);
        let at = find("airtable").unwrap();
        for a in [
            "POST /v0/meta/**",
            "DELETE /v0/meta/**",
            "POST /v0/bases/{base}/webhooks",
            "DELETE /v0/{base}/{table}/{record}",
            "PUT /v0/{base}/{table}/{record}",
        ] {
            assert!(has(&at.description.always_ask, a), "airtable: {a}");
        }
        assert!(has(
            &at.description.reads,
            "POST /v0/{base}/{table}/listRecords"
        ));
        assert!(has(
            &at.others_writing,
            "POST /v0/{base}/{table}/listRecords"
        ));
        let asana = find("asana").unwrap();
        for a in [
            "POST /api/1.0/webhooks",
            "POST /api/1.0/workspaces/{workspace}/addUser",
            "POST /api/1.0/memberships",
            "DELETE /api/1.0/tasks/{task}",
            "POST /api/1.0/attachments",
            "POST /api/1.0/batch",
        ] {
            assert!(has(&asana.description.always_ask, a), "asana: {a}");
        }
        for e in [&at, &asana] {
            let d = &e.description;
            assert!(e.pastes && !e.hand_in && e.changes_freely, "{}", e.id());
            let Terms::Checked(line) = &d.terms else {
                panic!("{}: checked", e.id())
            };
            assert!(
                line.contains("only on an install that serves one person"),
                "{line}"
            );
            for r in d
                .always_ask
                .iter()
                .chain(&d.reads)
                .chain(&e.always)
                .chain(&e.others_writing)
            {
                super::super::route(r).unwrap_or_else(|x| panic!("{}: {r}: {x:#}", e.id()));
            }
        }
    }

    /// **HCP Terraform and Stripe** (Yuki, 2026-11-03): never handed in, HCP
    /// Terraform one person's only and Stripe on any install since 16 Nov
    /// (#1708); HCP's tokens, members, VCS, runs, variables and state
    /// uploads always ask, and its state, variables and plans read are
    /// changes; Stripe takes restricted keys alone, its placeholder shaped as
    /// one, and money out, webhooks, Connect, public links and deletes always
    /// ask. Only Stripe says what its key starts with.
    #[test]
    fn hcp_terraform_and_stripe_are_never_handed_in_and_mark_what_always_asks() {
        let has = |list: &[String], r: &str| list.iter().any(|a| a == r);
        let hcp = find("hcp-terraform").unwrap();
        for a in [
            "POST /api/v2/users/{user}/authentication-tokens",
            "POST /api/v2/organizations/{org}/organization-memberships",
            "POST /api/v2/organizations/{org}/oauth-clients",
            "POST /api/v2/runs",
            "POST /api/v2/runs/{run}/actions/**",
            "POST /api/v2/workspaces/{workspace}/vars",
            "POST /api/v2/workspaces/{workspace}/state-versions",
        ] {
            assert!(has(&hcp.description.always_ask, a), "hcp: {a}");
        }
        for c in [
            "GET /api/v2/workspaces/{workspace}/vars",
            "GET /api/v2/workspaces/{workspace}/current-state-version",
            "GET /api/v2/plans/{plan}/json-output",
        ] {
            assert!(has(&hcp.description.changes, c), "hcp: {c}");
        }
        let st = find("stripe").unwrap();
        for a in [
            "POST /v1/payouts",
            "POST /v1/refunds",
            "POST /v1/webhook_endpoints",
            "POST /v1/accounts",
            "POST /v1/payment_links",
            "POST /v1/checkout/sessions",
            "DELETE /v1/**",
        ] {
            assert!(has(&st.description.always_ask, a), "stripe: {a}");
        }
        // **What charges a customer always asks** (j2's B1 and B2 on #1453),
        // invoices among it, never allowed always; and nothing is changed
        // freely.
        for a in [
            "POST /v1/payment_intents",
            "POST /v1/subscriptions",
            "POST /v1/subscriptions/{subscription}",
            "POST /v1/subscription_items",
            "POST /v1/subscription_schedules/**",
            "POST /v1/setup_intents/{intent}/confirm",
            "POST /v1/payment_methods/{method}/attach",
            "POST /v1/quotes/{quote}/accept",
            "POST /v1/invoices",
            "POST /v1/invoices/{invoice}",
            "POST /v1/invoiceitems",
        ] {
            assert!(has(&st.description.always_ask, a), "stripe: {a}");
            assert!(!has(&st.always, a), "stripe allows always: {a}");
        }
        assert!(hcp.changes_freely && !st.changes_freely);
        assert_eq!(st.key_starts, ["rk_live_", "rk_test_"]);
        assert!(st.description.placeholder().starts_with("rk_live_"));
        assert!(entries().iter().all(|e| e.key_starts.is_empty()
            == !["stripe", "slack", "tailscale"].contains(&e.id().as_str())));
        assert!(hcp.personal_only && !st.personal_only);
        for e in [&hcp, &st] {
            let d = &e.description;
            assert!(e.pastes && !e.hand_in, "{}", e.id());
            for r in d
                .always_ask
                .iter()
                .chain(&d.changes)
                .chain(&e.always)
                .chain(&e.others_writing)
            {
                super::super::route(r).unwrap_or_else(|x| panic!("{}: {r}: {x:#}", e.id()));
            }
        }
    }

    /// **Trello's API key is a value its person fills in** (j2 on t4204),
    /// beside the token: read from `TRELLO_API_KEY`, never placed, and in
    /// its check's path, encoded; the token in `token`. Never handed in, and
    /// offered on every install. Without the key, `link` refuses it.
    #[test]
    fn trellos_api_key_is_a_value_beside_its_token() {
        let e = find("trello").unwrap();
        let d = &e.description;
        assert!(!e.hand_in && !e.personal_only && e.pastes && e.changes_freely);
        assert_eq!(
            d.placement,
            super::super::Placement::Query {
                name: "token".into()
            }
        );
        let v = d.asks.value.as_ref().unwrap();
        assert_eq!(v.env, ["TRELLO_API_KEY"]);
        assert!(d.asks.username.is_none() && d.asks.site.is_none());
        let filled = e
            .describe(&Choices {
                filled: Filled {
                    value: Some(" ab12/cd ".into()),
                    ..Filled::default()
                },
                ..Choices::default()
            })
            .unwrap();
        assert_eq!(
            filled.test_path_now().as_deref(),
            Some("/1/members/me?key=ab12%2Fcd")
        );
        assert!(filled
            .values_env()
            .contains(&("TRELLO_API_KEY".to_string(), "ab12/cd".to_string())));
        assert_eq!(
            filled.placement_now(),
            d.placement,
            "the value is never placed"
        );
        let cfg = crate::test_support::scratch("ponto-catalog-trello");
        let unfilled = e.describe(&Choices::default()).unwrap();
        let why = link(&cfg, &unfilled, &Secret::from("t-0123456789"), 1).unwrap_err();
        assert!(
            format!("{why:#}")
                .contains("needs what it asks beside the key: Your Power-Up's API key"),
            "{why:#}"
        );
        link(&cfg, &filled, &Secret::from("t-0123456789"), 1).unwrap();
        for bad in ["", "two words", &"x".repeat(129)] {
            let c = Choices {
                filled: Filled {
                    value: Some(bad.to_string()),
                    ..Filled::default()
                },
                ..Choices::default()
            };
            assert!(e.describe(&c).is_err(), "{bad:?}");
        }
        // **Only an entry that asks takes a value.**
        let gh = find("github").unwrap();
        assert!(gh
            .describe(&Choices {
                filled: Filled {
                    value: Some("ab12".into()),
                    ..Filled::default()
                },
                ..Choices::default()
            })
            .is_err());
        for r in d
            .always_ask
            .iter()
            .chain(&e.always)
            .chain(&e.others_writing)
        {
            super::super::route(r).unwrap_or_else(|x| panic!("trello: {r}: {x:#}"));
        }
    }

    /// **Google's Gmail, Drive and Calendar MCP servers sign in on the
    /// operator's app** (#1503): through the browser, never pasted nor
    /// handed to an agent, on Google's MCP server, sign-in and token hosts;
    /// one app for all three, asking Google for a refresh token, and a
    /// scope that only reads. An app that asks the page again for what OAuth
    /// itself asks, or has no plain name, isn't one.
    #[test]
    fn google_signs_in_on_the_operators_app() {
        for (id_, server, scope) in [
            ("gmail", "gmailmcp.googleapis.com", "gmail.readonly"),
            ("google-drive", "drivemcp.googleapis.com", "drive.readonly"),
            (
                "google-calendar",
                "calendarmcp.googleapis.com",
                "calendar.readonly",
            ),
        ] {
            let e = find(id_).unwrap();
            let (d, s) = e
                .describe_code_signed_in(&Choices::default())
                .unwrap()
                .unwrap();
            assert_eq!(
                d.kind,
                Kind::RemoteMcp {
                    url: format!("https://{server}/mcp/v1")
                }
            );
            assert_eq!(
                d.hosts,
                [
                    host(server),
                    host("accounts.google.com"),
                    host("oauth2.googleapis.com")
                ]
            );
            assert_eq!(
                s.scopes,
                [format!("https://www.googleapis.com/auth/{scope}")]
            );
            assert!(
                !e.pastes && !e.hand_in && e.device.is_none() && !e.developer,
                "{id_}"
            );
            let a = s.operators_app.unwrap();
            assert_eq!(a.name, "google-workspace");
            assert_eq!(
                a.authorize_with,
                [
                    ("access_type".to_string(), "offline".to_string()),
                    ("prompt".to_string(), "consent".to_string())
                ]
            );
            let steps = a.register.steps.join(" ");
            for want in [
                "AI-powered agent",
                "https://auth.vilago.dev/oauth/cb",
                "[ponto.client_ids]",
                "secrets/ponto-google-workspace",
                "Internal",
            ] {
                assert!(steps.contains(want), "{want}: {steps}");
            }
        }
        let e = find("gmail").unwrap();
        let d = &e.description;
        for (k, v) in [
            ("client_id", "x"),
            ("redirect_uri", "x"),
            ("scope", "x"),
            ("prompt", "consent select_account"),
            ("", "x"),
        ] {
            let mut bad = e.code.clone().unwrap();
            bad.operators_app.as_mut().unwrap().authorize_with = vec![(k.into(), v.into())];
            assert!(bad.check(d).is_err(), "{k}={v}");
        }
        let mut bad = e.code.clone().unwrap();
        bad.operators_app.as_mut().unwrap().name = "../oops".into();
        assert!(bad.check(d).is_err());
    }

    /// **Nextcloud and Mastodon are on a host their person names** (j2 on
    /// t4204): no host of the catalog's own, theirs first once named, and
    /// `link` refuses either unnamed. Nextcloud's app password goes with its
    /// user name; Mastodon's token as Bearer. Each marks what always asks.
    #[test]
    fn nextcloud_and_mastodon_are_on_a_host_their_person_names() {
        let has = |list: &[String], r: &str| list.iter().any(|a| a == r);
        for (id, ask) in [
            (
                "nextcloud",
                "POST /ocs/v2.php/apps/files_sharing/api/v1/shares",
            ),
            ("mastodon", "PATCH /api/v1/accounts/update_credentials"),
        ] {
            let e = find(id).unwrap();
            let d = &e.description;
            assert!(d.hosts.is_empty() && d.asks.host.is_some(), "{id}");
            assert!(has(&d.always_ask, ask), "{id}: {ask}");
            assert!(!e.personal_only && e.pastes, "{id}");
            let filled = e.describe(&defaults(&e)).unwrap();
            assert_eq!(filled.hosts_now()[0].as_str(), format!("{id}.example.org"));
            let cfg = crate::test_support::scratch(&format!("ponto-catalog-{id}"));
            let unnamed = Choices {
                filled: Filled {
                    host: None,
                    ..defaults(&e).filled
                },
                ..Choices::default()
            };
            let d2 = e.describe(&unnamed).unwrap();
            assert!(
                link(&cfg, &d2, &Secret::from("t-0123456789"), 1).is_err(),
                "{id}"
            );
            for r in d
                .always_ask
                .iter()
                .chain(&d.reads)
                .chain(&e.always)
                .chain(&e.others_writing)
            {
                super::super::route(r).unwrap_or_else(|x| panic!("{id}: {r}: {x:#}"));
            }
        }
        let nc = find("nextcloud").unwrap();
        assert!(nc.description.asks.username.is_some());
        assert!(has(&nc.description.reads, "PROPFIND /remote.php/dav/**"));
        assert!(has(
            &nc.description.always_ask,
            "GET /ocs/v2.php/core/getapppassword"
        ));
        assert!(has(&nc.description.always_ask, "DELETE /remote.php/dav/**"));
        let md = find("mastodon").unwrap();
        assert!(md.description.asks.username.is_none());
        assert!(has(&md.description.always_ask, "DELETE /api/**"));
        assert!(has(&md.always, "POST /api/v1/statuses"));
        // **A rotate always asks; every read counts** (j2's B1 and B2 on
        // #1462).
        for v in ["v1", "v2"] {
            let r = format!("POST /ocs/{v}.php/core/apppassword/rotate");
            assert!(has(&nc.description.always_ask, &r), "{r}");
        }
        assert_eq!(md.others_writing, ["GET /api/**"]);
        // **Only Nextcloud's is handed in**: a server of the person's own;
        // Mastodon servers' rules vary.
        assert!(nc.hand_in && !md.hand_in);
        // **Nextcloud may be under a path; Mastodon may not** (Yuki's call on
        // t4407, N3 on #1462). Its test and routes go under it, each still
        // a route, and `follow` keeps it.
        let under = |e: &Entry, h: &str| {
            e.describe(&Choices {
                filled: Filled {
                    host: Some(h.into()),
                    ..defaults(e).filled
                },
                ..Choices::default()
            })
        };
        let d = under(&nc, "Example.ORG/nextcloud/").unwrap();
        assert_eq!(d.hosts_now()[0].as_str(), "example.org");
        assert_eq!(
            d.test_path_now().as_deref(),
            Some("/nextcloud/ocs/v2.php/cloud/user?format=json")
        );
        assert!(d.values_env().contains(&(
            "NEXTCLOUD_URL".to_string(),
            "https://example.org/nextcloud".to_string()
        )));
        assert!(d
            .values_env()
            .contains(&("NEXTCLOUD_HOST".to_string(), "example.org".to_string())));
        for r in d
            .asking_now(&d.always_ask)
            .iter()
            .chain(&d.allowing_now(&d.reads))
            .chain(&d.allowing_now(&nc.always))
            .chain(&d.asking_now(&nc.others_writing))
        {
            super::super::route(r).unwrap_or_else(|x| panic!("under a path: {r}: {x:#}"));
        }
        assert!(has(
            &d.asking_now(&d.always_ask),
            "DELETE /nextcloud/remote.php/dav/**"
        ));
        assert_eq!(follow(&d).unwrap().asks.base_path(), Some("/nextcloud"));
        let e = under(&md, "example.org/mastodon").unwrap_err();
        assert!(format!("{e:#}").contains("with no port or path"), "{e:#}");
        // **Nextcloud may be on its person's own network instead; never
        // both** (Yuki's call on t4407, N1 on #1462). Mastodon may not.
        let at_home = |e: &Entry, host: Option<&str>| {
            e.describe(&Choices {
                private_host: Some(PrivateHost::parse("http://nas.local:8080").unwrap()),
                filled: Filled {
                    host: host.map(Into::into),
                    ..defaults(e).filled
                },
                ..Choices::default()
            })
        };
        let d = at_home(&nc, None).unwrap();
        assert!(d.hosts_now().is_empty());
        assert_eq!(
            d.private_host.as_ref().unwrap().to_string(),
            "http://nas.local:8080"
        );
        let env = d.values_env();
        assert!(env.contains(&("NEXTCLOUD_HOST".to_string(), "nas.local:8080".to_string())));
        assert!(env.contains(&(
            "NEXTCLOUD_URL".to_string(),
            "http://nas.local:8080".to_string()
        )));
        d.check_filled().unwrap();
        let cfg = crate::test_support::scratch("ponto-catalog-nextcloud-at-home");
        link(&cfg, &d, &Secret::from("t-0123456789"), 1).unwrap();
        assert_eq!(follow(&d).unwrap().private_host, d.private_host);
        let e = at_home(&nc, Some("cloud.example.org")).unwrap_err();
        assert!(format!("{e:#}").contains("not both"), "{e:#}");
        let mut both = d.clone();
        both.asks.host.as_mut().unwrap().value = Some("cloud.example.org".into());
        assert!(format!("{:#}", both.check().unwrap_err()).contains("not both"));
        let e = at_home(&md, None).unwrap_err();
        assert!(
            format!("{e:#}").contains("isn't on your own network"),
            "{e:#}"
        );
        // **Home Assistant still needs its address.**
        let ha = find("home-assistant").unwrap();
        let e = ha.describe(&Choices::default()).unwrap_err();
        assert!(format!("{e:#}").contains("needs its address"), "{e:#}");
    }

    #[test]
    fn microsoft_is_signed_in_to_on_the_operators_app_never_pasted() {
        let ms = find("microsoft").unwrap();
        assert!(!ms.pastes && ms.description.engine == Engine::DeviceGrant);
        let e = ms.describe(&Choices::default()).unwrap_err();
        assert!(
            format!("{e:#}").contains("signed in to, not given a key"),
            "{e:#}"
        );
        assert!(
            ms.describe_signed_in(&Choices::default())
                .unwrap()
                .is_none(),
            "no client id"
        );
        let mut with = ms.clone();
        with.device.as_mut().unwrap().client_id =
            Some("00000000-1111-2222-3333-444444444444".into());
        let (d, s) = with
            .describe_signed_in(&Choices::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            (d.engine, d.rule),
            (Engine::DeviceGrant, Rule::ReadAndChange)
        );
        assert!(
            s.device_endpoint.contains("/consumers/") && s.token_endpoint.contains("/consumers/")
        );
        assert!(s.scopes.iter().any(|x| x == "offline_access"));
        assert!(s.verify_hosts.contains(&host("microsoft.com")));
        assert!(
            !d.hosts.contains(&host("microsoft.com")),
            "the key never goes to the page"
        );
        assert!(matches!(d.terms, Terms::Checked(ref t) if t.contains("3.b.5")));
        let r = s.register.expect("the operator's checklist");
        assert!(
            r.page.starts_with("https://")
                && r.steps.iter().any(|x| x.contains("[ponto.client_ids]"))
        );
        for a in [
            "POST /{version}/me/sendMail",
            "POST /{version}/me/mailFolders/**",
            "POST /{version}/me/drive/**",
            "POST /{version}/users/{user}/sendMail",
            "POST /{version}/*",
        ] {
            assert!(d.always_ask.iter().any(|x| x == a), "{a}");
        }
        // A checklist with no https:// page, or no steps, isn't one.
        for broken in [
            |r: &mut Register| r.steps.clear(),
            |r: &mut Register| r.page = "http://entra.microsoft.com/".into(),
        ] {
            let mut bad = with.device.clone().unwrap();
            broken(bad.register.as_mut().unwrap());
            assert!(bad.check(&d).is_err());
        }
        assert!(
            find("github").unwrap().device.unwrap().register.is_none(),
            "the project's app"
        );
    }

    /// **A sign-in through the browser fits its entry** (step 14):
    /// Todoist's, the first, is found at its issuer on its own hosts, signed
    /// in with `CodeWithPkce` for one scope, revoked at its page; found
    /// elsewhere, or a scope that isn't one, refused. No other entry offers
    /// one yet.
    #[test]
    fn a_code_sign_in_fits_its_entry() {
        let e = find("todoist").unwrap();
        let s = e
            .code
            .clone()
            .expect("Todoist signs in through the browser");
        assert_eq!(s.found_at, Discovery::Issuer("https://todoist.com".into()));
        assert_eq!(s.scopes, ["data:read_write"]);
        assert!(e.description.hosts.contains(&host("todoist.com")));
        assert!(e.pastes, "a key may still be pasted");
        let (d, s) = e
            .describe_code_signed_in(&Choices::default())
            .unwrap()
            .unwrap();
        assert_eq!(d.engine, Engine::CodeWithPkce);
        assert_eq!(d.revoke, Some(s.revoke.clone()));
        for bad in [
            "https://evil.example.com",
            "http://api.todoist.com",
            "https://api.todoist.com/?x=1",
        ] {
            let mut x = e.clone();
            x.code.as_mut().unwrap().found_at = Discovery::Issuer(bad.into());
            assert!(
                x.describe_code_signed_in(&Choices::default()).is_err(),
                "{bad}"
            );
        }
        let mut x = e.clone();
        x.code.as_mut().unwrap().scopes = vec!["data read".into()];
        assert!(x.describe_code_signed_in(&Choices::default()).is_err());
        let by_code: Vec<String> = entries()
            .iter()
            .filter(|e| e.code.is_some())
            .map(|e| e.id().to_string())
            .collect();
        // Todoist, and Notion's and Sentry's MCP servers (step 11b).
        assert_eq!(
            by_code,
            [
                "todoist",
                "notion",
                "sentry",
                "fastmail",
                "airtable-mcp",
                "gmail",
                "google-drive",
                "google-calendar"
            ]
        );
    }

    /// **The developer tools are the ones Yuki chose** (2026-11-04, option 1
    /// on t4389's card), in the catalog's order; the rest are everyday
    /// services, Nextcloud and Mastodon among them.
    #[test]
    fn the_developer_tools_are_the_ones_yuki_chose() {
        let all = entries();
        let developer: Vec<&str> = all
            .iter()
            .filter(|e| e.developer)
            .map(|e| e.id().as_str())
            .collect();
        assert_eq!(
            developer,
            [
                "github",
                "gitlab",
                "linear",
                "bitbucket",
                "cloudflare",
                "vercel",
                "fly",
                "digitalocean",
                "hetzner",
                "supabase",
                "hcp-terraform",
                "stripe",
                "cloudflare-r2",
                "aws",
                // **Batch 2's** (t12761).
                "pagerduty",
                "tailscale",
                "sentry"
            ]
        );
        assert!(["nextcloud", "mastodon", "todoist", "notion", "airtable"]
            .iter()
            .all(|id| !find(id).unwrap().developer));
    }

    /// **A service's ways in share one row** (Yuki, 2026-11-04): each names
    /// an entry with a row of its own, not itself, listed in the same part
    /// of Setup's list.
    #[test]
    fn a_shared_row_is_an_entrys_with_a_row_of_its_own() {
        let all = entries();
        let mut shared = vec![];
        for e in &all {
            let Some(of) = &e.row_of else { continue };
            let head = all.iter().find(|h| h.id() == of).expect("in the catalog");
            assert_ne!(head.id(), e.id());
            assert_eq!(head.row_of, None, "{} shares a shared row", e.id().as_str());
            assert_eq!(head.developer, e.developer, "{}", e.id().as_str());
            shared.push((e.id().as_str(), of.as_str()));
        }
        assert_eq!(
            shared,
            [
                ("cloudflare-r2", "cloudflare"),
                ("airtable-mcp", "airtable")
            ]
        );
    }

    /// **Only what the catalog lists may be for everyone** (#1830): Brave
    /// Search's server, and no entry. A shareable one is never what's
    /// signed in to as a person, money or a developer tool (code hosts,
    /// clouds, payments), nor one kept for one person; and it takes a key,
    /// on its own hosts, in its own header.
    #[test]
    fn only_what_the_catalog_lists_is_shareable() {
        let listed: Vec<&str> = LOCAL.iter().filter(|l| l.shareable).map(|l| l.id).collect();
        assert_eq!(listed, ["brave-search"]);
        let shared_entries: Vec<String> = entries()
            .iter()
            .filter(|e| e.shareable)
            .map(|e| e.id().to_string())
            .collect();
        assert!(shared_entries.is_empty(), "{shared_entries:?}");
        for e in entries().iter().filter(|e| e.shareable) {
            let id = e.id().as_str();
            assert!(e.device.is_none() && e.code.is_none(), "{id}: signed in to");
            assert!(e.pastes && e.key_starts.is_empty(), "{id}: money's keys");
            assert!(!e.developer && !e.personal_only, "{id}");
        }
        for l in LOCAL.iter().filter(|l| l.shareable) {
            assert!(l.header.is_some() && !l.hosts.is_empty(), "{}", l.id);
        }
    }

    /// **A description is shareable only as listed** (#1830): Brave
    /// Search's server as Setup's form fills it, any version. Not with
    /// another host, another header, no key, or another program; not a web
    /// API by hand on its host; not a catalog entry that isn't.
    #[test]
    fn a_description_is_shareable_only_as_listed() {
        let brave = |tool: &str, hosts: &[&str], header: (&str, &str), key: &str| {
            let d: Description = serde_json::from_value(serde_json::json!({
                "id": "brave-search", "name": "Brave Search", "about": "",
                "kind": {"local_mcp": {
                    "command": ["bin/brave-search-mcp-server"],
                    "env": {"BRAVE_API_KEY": key},
                    "binary": {"tool": tool, "version": "2.0.58"},
                    "program": "brave-search-mcp-server",
                }},
                "engine": "token", "hosts": hosts,
                "placement": {"header": {"name": header.0, "template": header.1}},
                "terms": "not_checked", "origin": "by_hand"}))
            .unwrap();
            d
        };
        let (pkg, api, token) = (
            "npm:@brave/brave-search-mcp-server",
            ["api.search.brave.com"],
            ("X-Subscription-Token", "{}"),
        );
        assert!(shareable(&brave(pkg, &api, token, "{key}")));
        for (why, d) in [
            (
                "another host",
                brave(pkg, &["api.example.com"], token, "{key}"),
            ),
            (
                "another header",
                brave(pkg, &api, ("Authorization", "Bearer {}"), "{key}"),
            ),
            ("no key", brave(pkg, &api, token, "none")),
            (
                "another program",
                brave("npm:firecrawl-mcp", &api, token, "{key}"),
            ),
        ] {
            assert!(!shareable(&d), "{why}");
        }
        let by_hand: Description = serde_json::from_value(serde_json::json!({
            "id": "brave-search", "name": "Brave Search", "about": "", "kind": "web_api",
            "engine": "token", "hosts": api,
            "placement": {"header": {"name": token.0, "template": token.1}},
            "terms": "not_checked", "origin": "by_hand"}))
        .unwrap();
        assert!(!shareable(&by_hand), "a web API by hand on its host");
        for e in entries() {
            assert!(!shareable(&e.description), "{}", e.id().as_str());
        }
    }

    /// **A draft can't say a service is for everyone** (#1830; #1808's
    /// design rule): no description or draft has the word, and one that
    /// carries it isn't read.
    #[test]
    fn a_draft_cant_make_a_service_shareable() {
        let mut d = serde_json::to_value(&find("github").unwrap().description).unwrap();
        d["shareable"] = serde_json::json!(true);
        assert!(serde_json::from_value::<Description>(d).is_err());
        let draft = serde_json::json!({"name": "Brave Search", "shareable": true});
        assert!(serde_json::from_value::<super::super::draft::Draft>(draft).is_err());
    }

    /// **Every service is in a category, and every category has one**
    /// (#1829): Setup's tiles are never empty. A service with another way in
    /// on its row is in its row's category, and a developer tool is in
    /// Developer, or Money for payments. A category's id is serde's.
    #[test]
    fn every_category_has_a_service_and_shared_rows_agree() {
        let all = entries();
        for (c, name) in CATEGORIES {
            let n = all.iter().filter(|e| e.category == *c).count()
                + LOCAL.iter().filter(|l| l.category == *c).count();
            assert!(n > 0, "{name} is empty");
            assert_eq!(serde_json::to_value(c).unwrap(), c.id());
        }
        for e in &all {
            if let Some(of) = &e.row_of {
                let head = all.iter().find(|h| h.id() == of).unwrap();
                assert_eq!(e.category, head.category, "{}", e.id().as_str());
            }
            if e.developer {
                assert!(
                    matches!(e.category, Category::Developer | Category::Money),
                    "{}",
                    e.id().as_str()
                );
            }
        }
        assert_eq!(find("stripe").unwrap().category, Category::Money);
        assert_eq!(CATEGORIES.len(), 8);
    }
}
