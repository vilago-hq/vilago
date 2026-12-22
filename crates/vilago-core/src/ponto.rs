//! **Ponto's connections** (`docs/designs/2026-10-31-ponto.md`, step 1): a
//! service a person connects for their agents -- a web API, a CLI, or an MCP
//! server -- whose secret the harness keeps. An agent sees a placeholder, and
//! the way out (step 2) swaps it for the secret on the connection's own hosts
//! and nowhere else.
//!
//! Here: the [`Description`] a connection is filled in from; where its secret
//! goes ([`Placement`]) and the hosts it may go to ([`Host`],
//! [`PrivateHost`]), which the proxy is built on; the [`Placeholder`] an agent
//! sees; the person's storage ([`link`], [`load`], [`unlink`]); and which
//! turns may use one ([`may_use`]). **No behaviour yet:** nothing in a turn
//! reads a connection.
//!
//! **Not `connections`.** `crates/vilago-integrations/src/connections.rs` already keeps a
//! person's linked accounts -- Google, iCloud and Bluesky, in Setup's
//! Connections section (#806, #985) -- and CONTEXT.md's **Connection** is
//! one of those. The design folds them in here later ("What stays
//! special"); until then the project's name keeps the two apart, in the code
//! and on disk.
//!
//! **On disk,** under the person's capabilities config
//! (`Config::capabilities_config_dir`, #455), which no turn is granted, beside
//! `google/`, `icloud/` and `bluesky/`: `ponto/<id>/{description.json,
//! secret, linked-at}`. A connection is linked while its `secret` is there,
//! as an account is while its `app-password` is. Drafts an agent proposed
//! wait beside it, in `ponto-drafts/` ([`draft`]).
//!
//! **An older or newer build's directory is skipped, not an error.** Every
//! struct here refuses fields it doesn't know, and every enum the variants
//! it doesn't know, so a description a later step wrote -- a rule list, a new
//! engine -- is left alone by a build that would read it as something looser.
//! The design's rollback rests on this: "Connection files an older build
//! doesn't read are ignored."

pub mod catalog;
pub mod draft;
pub mod form;
pub mod grant;
pub mod published;
pub mod ssh;

use crate::{ConvId, HumanId, Humans, InstanceKey, Secret};
use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

/// The folder of connections in a person's capabilities config.
pub const FOLDER: &str = "ponto";
/// In a connection's directory: its [`Description`], as JSON, 0600.
const DESCRIPTION: &str = "description.json";
/// In a connection's directory: its secret, 0600. Linked while it is there.
const SECRET: &str = "secret";
/// In a connection's directory: when it was first linked, Unix seconds.
const LINKED_AT: &str = "linked-at";
/// In a connection's directory: who its key signed in as, when Setup's check
/// named them, 0600. Shown on its row and nowhere else.
const ACCOUNT: &str = "account";

/// In a connection's directory: **the agents its key was handed to** (step
/// 8d), which nothing reads any more. [`take_back_handed`] deletes it.
const HANDED: &str = "handed.json";
/// In a connection's directory: **which of its person's agents may use it**
/// (#1708), their ids as a JSON list. None there is every one of them.
const AGENTS: &str = "agents.json";
/// The longest account name kept.
const ACCOUNT_MAX: usize = 100;

/// The most of a description read from disk.
const DESCRIPTION_MAX: u64 = 64 * 1024;
/// **The longest secret kept.** A token or key is well under 1 KiB; a
/// service-account JSON key, if one ever comes this way, under 4.
pub const SECRET_MAX: usize = 16 * 1024;

/// What every default placeholder starts with: `vilago-secret:github`.
pub const PLACEHOLDER: &str = "vilago-secret:";

/// **The longest id**: a directory name and a placeholder's tail.
pub const ID_MAX: usize = 40;
/// The most hosts one connection's secret may go to.
pub const HOSTS_MAX: usize = 32;
/// The most other places one connection names for its placeholder.
pub const ALSO_MAX: usize = 4;

// ---------------------------------------------------------------------------
// The description
// ---------------------------------------------------------------------------

/// **What a connection is filled in from** (the design's "What a connection
/// is"): a catalog entry, an agent's draft or the person's own form, with the
/// person's choices -- the rule and the groups switch -- on it once they make
/// them.
///
/// The fields are public so a catalog can be written as code. **[`Self::check`]
/// is the gate:** [`link`] refuses a description that fails it, and [`load`]
/// skips one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Description {
    pub id: Id,
    /// As the person reads it: "GitHub".
    pub name: String,
    /// What agents can do with it, in plain words.
    pub about: String,
    pub kind: Kind,
    /// How the person signs in. Only [`Engine::Token`] is built until
    /// Phase 4.
    pub engine: Engine,
    /// **The hosts the secret may go to, and only these.** This is what the
    /// way out enforces.
    #[serde(default)]
    pub hosts: Vec<Host>,
    /// The person's own host on their own network, when they name one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_host: Option<PrivateHost>,
    /// **Where the harness itself puts the secret** when it sends a request
    /// of its own, as Setup's check and `call_api` do.
    pub placement: Placement,
    /// **Other places a tool puts the placeholder,** which the way out swaps
    /// too: git's Basic beside `gh`'s header, for GitHub (j9 on step 5's
    /// plan, Q5). Each passes [`Placement::check`], and no place is named
    /// twice across these and `placement`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<Placement>,
    /// What an agent sees in its place.
    #[serde(default)]
    pub placeholder: Placeholder,
    /// One request Setup makes to say "working, signed in as yuki".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<TestRequest>,
    /// **The person's rule** (step 4): what the way out does with a change
    /// through it.
    #[serde(default)]
    pub rule: Rule,
    /// **Routes that always asked, whatever the rule** (D4): minting keys or
    /// tokens, deploy keys, webhooks, collaborators and members, share links.
    /// **They no longer hold** (#2039, D2; the person, 25 Nov, offered "ask
    /// only before giving someone access", didn't pick it): what moves money
    /// is the only change that asks, by its entry's `money` list. Each is a
    /// change still, whatever reads say, so read only refuses it. Kept, as
    /// the signed list's format has it and a store's route is one of them.
    /// A route is `METHOD /path`, where `{name}` and `*` are one segment, a
    /// last `**` is the rest, and `*` as the method is any:
    /// `POST /repos/{owner}/{repo}/keys`. `GRAPHQL updateRepository` is a
    /// mutation field on its [`graphql`](Self::graphql) path, by name not
    /// alias.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub always_ask: Vec<String>,
    /// Routes that read, though their method says change: `POST /search`.
    /// Never a draft's (D2): a draft can't make a change pass as a read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
    /// Routes that change, though their method says read: `GET /logout`.
    /// `GRAPHQL ciVariables` is a field on its [`graphql`](Self::graphql)
    /// path: a query naming it anywhere is a change too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    /// **The path of its GraphQL endpoint**, where a `mutation` is a change
    /// and a `query` a read, whatever the method says. Never a draft's, as
    /// [`reads`](Self::reads) isn't: it says what passes as a read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphql: Option<String>,
    /// **Whether it works in the person's groups too** (question 7): off,
    /// so by default only in their one-to-ones. See [`may_use`].
    #[serde(default)]
    pub groups: bool,
    /// How the secret is revoked, when that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke: Option<Revoke>,
    pub terms: Terms,
    pub origin: Origin,
    /// **What its person fills in, beside its key** ([`Asks`]): Atlassian's
    /// email and site. A description that has them can't be read by a
    /// build from before them, which skips it as it skips any it can't read.
    #[serde(default, skip_serializing_if = "Asks::is_empty")]
    pub asks: Asks,
}

impl Description {
    /// **The hosts its secret may go to, its site's first**: what the way out
    /// enforces, and where its test goes when it names none.
    pub fn hosts_now(&self) -> Vec<Host> {
        let mut h: Vec<Host> = self
            .asks
            .site_host()
            .into_iter()
            .chain(self.asks.named_host())
            .collect();
        for x in &self.hosts {
            if !h.contains(x) {
                h.push(x.clone());
            }
        }
        h
    }

    /// **Where the harness puts its secret**, its person's user name in.
    pub fn placement_now(&self) -> Placement {
        let filled = self.asks.username.as_ref().and_then(|a| a.value.as_deref());
        match (&self.placement, filled) {
            (Placement::Basic { username, password }, Some(u)) if username == USERNAME => {
                Placement::Basic {
                    username: u.to_string(),
                    password: password.clone(),
                }
            }
            (p, _) => p.clone(),
        }
    }

    /// **What its agents read beside its placeholder**: each filled value,
    /// under each of its variables; a site's as its host. Never a secret.
    pub fn values_env(&self) -> Vec<(String, String)> {
        let mut v = vec![];
        if let Some(a) = &self.asks.username {
            if let Some(x) = &a.value {
                v.extend(a.env.iter().map(|e| (e.clone(), x.clone())));
            }
        }
        if let (Some(a), Some(h)) = (&self.asks.site, self.asks.site_host()) {
            v.extend(a.env.iter().map(|e| (e.clone(), h.as_str().to_string())));
            v.extend(
                a.url_env
                    .iter()
                    .map(|e| (e.clone(), format!("https://{}", h.as_str()))),
            );
        }
        if let Some(a) = &self.asks.value {
            if let Some(x) = &a.value {
                v.extend(a.env.iter().map(|e| (e.clone(), x.clone())));
            }
        }
        // **A server's host, then its address with its base path in**
        // (N3 on #1462): `NEXTCLOUD_HOST` is `example.com`, `NEXTCLOUD_URL`
        // `https://example.com/nextcloud`.
        if let (Some(a), Some(h)) = (&self.asks.host, self.asks.named_host()) {
            v.extend(a.env.iter().map(|e| (e.clone(), h.as_str().to_string())));
            let base = self.asks.base_path().unwrap_or("");
            v.extend(
                a.url_env
                    .iter()
                    .map(|e| (e.clone(), format!("https://{}{base}", h.as_str()))),
            );
        }
        // **Its region** (step 18c, profiles): `AWS_REGION` and
        // `AWS_DEFAULT_REGION` are `us-west-2`.
        if let Some(a) = &self.asks.region {
            if let Some(r) = &a.value {
                v.extend(a.env.iter().map(|e| (e.clone(), r.clone())));
            }
        }
        // **A server on its person's own network instead** (Yuki's call on
        // t4407, N1 on #1462): `NEXTCLOUD_HOST` is `nas.local:8080`,
        // `NEXTCLOUD_URL` `http://nas.local:8080`.
        if let (Some(a), Some(p)) = (&self.asks.host, &self.private_host) {
            if a.value.is_none() {
                let at = format!("{}:{}", p.name(), p.port());
                v.extend(a.env.iter().map(|e| (e.clone(), at.clone())));
                v.extend(a.url_env.iter().map(|e| (e.clone(), p.to_string())));
            }
        }
        v
    }

    /// **Its test's path, its person's value in** ([`Asks::value`]),
    /// percent-encoded, where it names [`VALUE`]; under its server's base
    /// path, where it has one ([`Asks::base_path`]).
    pub fn test_path_now(&self) -> Option<String> {
        let t = self.test.as_ref()?;
        let v = self.asks.value.as_ref().and_then(|a| a.value.as_deref());
        let path = match v {
            Some(v) if t.path.contains(VALUE) => t.path.replacen(VALUE, &percent(v), 1),
            _ => t.path.clone(),
        };
        Some(format!("{}{path}", self.asks.base_path().unwrap_or("")))
    }

    /// **Routes that make the way out ask, or mark a turn, as it holds
    /// them** (N3 on #1462): `routes` as they are, and under its server's
    /// base path too, where it has one. Its key goes to the whole host, so
    /// a server that answers at its root as well can't be asked past by
    /// leaving the path off: what always asks, what changes, and what other
    /// people wrote.
    pub fn asking_now(&self, routes: &[String]) -> Vec<String> {
        let mut all = routes.to_vec();
        if let Some(b) = self.asks.base_path() {
            all.extend(routes.iter().map(|r| route_under(b, r)));
        }
        all
    }

    /// **Routes that let a request through, as the way out holds them**
    /// (N3 on #1462): under its server's base path only, where it has one
    /// -- what reads though its method says change, and what a person may
    /// always allow.
    pub fn allowing_now(&self, routes: &[String]) -> Vec<String> {
        match self.asks.base_path() {
            Some(b) => routes.iter().map(|r| route_under(b, r)).collect(),
            None => routes.to_vec(),
        }
    }

    /// **Its GraphQL path**, under its server's base path, where it has one.
    pub fn graphql_now(&self) -> Option<String> {
        let g = self.graphql.as_ref()?;
        Some(format!("{}{g}", self.asks.base_path().unwrap_or("")))
    }

    /// **Every variable it sets for its agents**: its placeholder's, then
    /// those of what its person fills in.
    pub fn variables(&self) -> Vec<&String> {
        let asked = [
            &self.asks.username,
            &self.asks.site,
            &self.asks.value,
            &self.asks.host,
            &self.asks.region,
        ]
        .into_iter()
        .flatten()
        .flat_map(|a| a.all_env());
        self.placeholder.env.iter().chain(asked).collect()
    }

    /// **Whether everything its person fills in is filled in**: what
    /// [`link`] keeps.
    pub fn check_filled(&self) -> Result<()> {
        for (what, a) in [
            ("user name", &self.asks.username),
            ("site", &self.asks.site),
        ] {
            if a.as_ref().is_some_and(|a| a.value.is_none()) {
                bail!("{} needs your {what}", self.name);
            }
        }
        // **Its server, or its address on its person's own network instead**
        // (N1 on #1462).
        if let Some(a) = self
            .asks
            .host
            .as_ref()
            .filter(|a| a.value.is_none() && self.private_host.is_none())
        {
            bail!("{} needs {}", self.name, a.label);
        }
        if let Some(a) = self.asks.value.as_ref().filter(|a| a.value.is_none()) {
            bail!(
                "{} needs what it asks beside the key: {}",
                self.name,
                a.label
            );
        }
        Ok(())
    }
}

/// **What a connection's person fills in, beside its key** (for Atlassian's
/// entry): the user name its key goes with, and the name of their site, in a
/// host its key may go to. **A catalog entry's only:** the labels and the
/// host's template are the catalog's, and only the values are the person's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asks {
    /// **The user name its key goes with**, as HTTP Basic's: Atlassian's
    /// email. Its placement's user name is [`USERNAME`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<Ask>,
    /// **Its site's name**: one DNS label, in place of `{site}` in its
    /// template, so the host is always one level under the template's own
    /// domain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<Ask>,
    /// **A value its tools send beside its key**, which the way out never
    /// places (j2 on t4204): Trello's API key, which names the person's own
    /// Power-Up and isn't a secret. Its agents read it from its variables,
    /// and its test's path takes it, percent-encoded, in place of `{value}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Ask>,
    /// **A whole host its person names** (j2 on t4204): their own Mastodon
    /// or Nextcloud server, at any domain. One public DNS name, as
    /// [`Host::parse`] takes one, with no port, path, IP address or private
    /// name; a server on their own network is a private host instead. It
    /// comes first among the hosts its key goes to, and its agents read it
    /// from its variables.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<Ask>,
    /// **The region its tools sign for** (step 18c, profiles): a person's
    /// default for AWS, which they may leave empty and their agents then
    /// name each time; or the catalog's own where the service has one, as
    /// R2's `auto`, and then not asked. A region's name: letters, digits
    /// and `-`, such as `us-east-1`. Its agents read it from its variables,
    /// and from its profile ([`aws_profiles`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<Ask>,
}

/// **One thing its person fills in.**
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    /// What Setup asks, in plain words: "The email you sign in to Atlassian
    /// with".
    pub label: String,
    /// **A site's host**, with `{site}` where its name goes:
    /// `{site}.atlassian.net`. None for a user name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    /// **The variables an agent reads it from**, beside the placeholder's: it
    /// isn't a secret. A site's is its host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    /// **A site's or a server's address, `https://<host>`**, under these
    /// (step 18c): `AWS_ENDPOINT_URL_S3`, which S3's tools read. A server's
    /// has its base path in ([`Ask::path`]): `NEXTCLOUD_URL`. A site's or a
    /// server's only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub url_env: Vec<String>,
    /// **Whether its person's server may be under a path** (Yuki's call on
    /// t4407, N3 on #1462): a Nextcloud at `example.com/nextcloud`. A
    /// server's only ([`Asks::host`]); its routes and its test go under
    /// that path ([`Description::asking_now`], [`Description::allowing_now`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub path: bool,
    /// What the person filled in. None in the catalog's own entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

impl Ask {
    /// Every variable it sets: its own, then a site's address.
    fn all_env(&self) -> impl Iterator<Item = &String> {
        self.env.iter().chain(&self.url_env)
    }
}

/// The most segments a server's base path has: `/apps/nextcloud`.
const BASE_SEGMENTS_MAX: usize = 4;
/// The longest base path kept.
const BASE_MAX: usize = 100;

/// **A server its person named, split**: its host, then its base path, if
/// it's under one, with no `/` at its end.
fn split_server(v: &str) -> (&str, Option<&str>) {
    match v.find('/') {
        Some(i) => (
            &v[..i],
            Some(v[i..].trim_end_matches('/')).filter(|p| !p.is_empty()),
        ),
        None => (v, None),
    }
}

/// **Whether `p` is a base path a server may be under** (N3 on #1462):
/// `/nextcloud`, at most [`BASE_SEGMENTS_MAX`] segments of unreserved
/// characters, none `.` or `..` nor a script's (`index.php`), so it can only
/// ever name a place below the host, and a route's grammar reads it as
/// itself. **None a user's own `~name`** (j2's B1 on #1465): on a UserDir
/// host, `/~mallory/` is somebody else's, and the key goes to the whole
/// host.
fn base_path_ok(p: &str) -> bool {
    let Some(rest) = p.strip_prefix('/') else {
        return false;
    };
    let segs: Vec<&str> = rest.split('/').collect();
    p.len() <= BASE_MAX
        && segs.len() <= BASE_SEGMENTS_MAX
        && segs.iter().all(|s| {
            !s.is_empty()
                && *s != "."
                && *s != ".."
                && !s.starts_with('~')
                && !s.ends_with(".php")
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        })
}

/// **A route under a base path** (N3 on #1462): `GET /remote.php/dav/**`
/// under `/nextcloud` is `GET /nextcloud/remote.php/dav/**`. A GraphQL
/// field's, which names no path, is as it was.
fn route_under(base: &str, route: &str) -> String {
    match route.split_once(' ') {
        Some((m, p)) if p.starts_with('/') => format!("{m} {base}{p}"),
        _ => route.to_string(),
    }
}

/// **Where a person's user name goes** in a Basic placement's user name.
pub const USERNAME: &str = "{username}";
/// Where a site's name goes in its template.
const SITE: &str = "{site}";
/// **Where its person's value goes in its test's path** ([`Asks::value`]).
pub const VALUE: &str = "{value}";
/// The longest value kept.
const VALUE_MAX: usize = 128;
/// The longest region kept ([`Asks::region`]).
const REGION_MAX: usize = 32;

/// **A region's name** (step 18c, profiles): lower-case letters, digits and
/// `-`, starting with a letter and not ending with `-`: `us-east-1`,
/// `auto`.
fn region_name(r: &str) -> bool {
    (1..=REGION_MAX).contains(&r.len())
        && r.starts_with(|c: char| c.is_ascii_lowercase())
        && !r.ends_with('-')
        && r.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
/// The longest user name kept.
const USERNAME_MAX: usize = 256;

/// **`s` percent-encoded** (RFC 3986), all but its unreserved characters.
fn percent(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// **Whether `s` is one DNS label**, as a site's name is: so it can never
/// leave its template's domain.
fn dns_label(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

impl Asks {
    pub fn is_empty(&self) -> bool {
        self.username.is_none()
            && self.site.is_none()
            && self.value.is_none()
            && self.host.is_none()
            && self.region.is_none()
    }

    /// **These asks with the person's region in** ([`Asks::region`]),
    /// checked; none, or an empty one, leaves it to their agents. One given
    /// where none is asked for is refused, and so is another than the
    /// catalog's own where it has one.
    pub fn regioned(&self, name: &str, region: Option<&str>) -> Result<Asks> {
        let mut a = self.clone();
        let given = region
            .map(|r| r.trim().to_ascii_lowercase())
            .filter(|r| !r.is_empty());
        match (&mut a.region, given) {
            (Some(ask), Some(r)) => match &ask.value {
                Some(own) if *own != r => bail!("{name}'s region is {own}: it takes no other"),
                _ => ask.value = Some(r),
            },
            (None, Some(_)) => bail!("{name} takes no region"),
            _ => {}
        }
        a.check(name)?;
        Ok(a)
    }

    /// **Its region**, once there is one ([`Asks::region`]).
    pub fn region_now(&self) -> Option<&str> {
        self.region.as_ref()?.value.as_deref()
    }

    /// **These asks with the host its person named** ([`Asks::host`]),
    /// checked, its host in lower case and its base path, where it may have
    /// one, as they typed it, with no `/` at its end. One given where none
    /// is asked for is refused.
    pub fn hosted(&self, name: &str, host: Option<&str>) -> Result<Asks> {
        let mut a = self.clone();
        let host = host.map(|h| {
            let (h, base) = split_server(h.trim());
            format!("{}{}", h.to_ascii_lowercase(), base.unwrap_or(""))
        });
        match (&mut a.host, host) {
            (Some(ask), Some(h)) => ask.value = Some(h),
            (None, Some(_)) => bail!("{name} takes no host of yours"),
            _ => {}
        }
        a.check(name)?;
        Ok(a)
    }

    /// **The host its person named** ([`Asks::host`]), once they have:
    /// without its base path.
    pub fn named_host(&self) -> Option<Host> {
        let (h, _) = split_server(self.host.as_ref()?.value.as_deref()?);
        Host::parse(h).ok()
    }

    /// **The base path its person's server is under** (N3 on #1462):
    /// `/nextcloud`, for an ask that takes one ([`Ask::path`]). None at a
    /// server's root, and for any other.
    pub fn base_path(&self) -> Option<&str> {
        let a = self.host.as_ref().filter(|a| a.path)?;
        split_server(a.value.as_deref()?).1
    }

    /// **Whether `h` is one of its sites, or its sites' domain**
    /// ([`Asks::site`]): `acme.atlassian.net` and `atlassian.net` are
    /// Atlassian's, whoever's site they are.
    pub fn has_site(&self, h: &Host) -> bool {
        let Some(domain) = self
            .site
            .as_ref()
            .and_then(|s| s.template.as_deref())
            .and_then(|t| t.strip_prefix("{site}."))
        else {
            return false;
        };
        let h = h.as_str();
        h == domain || h.strip_suffix(domain).is_some_and(|x| x.ends_with('.'))
    }

    /// **These asks with the person's value in** ([`Asks::value`]), checked;
    /// one given where none is asked for is refused.
    pub fn valued(&self, name: &str, value: Option<&str>) -> Result<Asks> {
        let mut a = self.clone();
        match (&mut a.value, value.map(|v| v.trim().to_string())) {
            (Some(ask), Some(v)) => ask.value = Some(v),
            (None, Some(_)) => bail!("{name} takes nothing beside its key"),
            _ => {}
        }
        a.check(name)?;
        Ok(a)
    }

    /// **These asks with the person's values in**, each checked, and none
    /// given that isn't asked for. One not given is left for [`link`] to
    /// refuse ([`Description::check_filled`]). A site's name is taken in any
    /// case, and kept in lower case.
    pub fn filled(&self, name: &str, username: Option<&str>, site: Option<&str>) -> Result<Asks> {
        let mut a = self.clone();
        let site = site.map(|s| s.trim().to_ascii_lowercase());
        for (what, ask, given) in [
            (
                "user name",
                &mut a.username,
                username.map(|u| u.trim().to_string()),
            ),
            ("site", &mut a.site, site),
        ] {
            match (ask, given) {
                (Some(ask), Some(v)) => ask.value = Some(v),
                (Some(_), None) => {}
                (None, Some(_)) => bail!("{name} takes no {what}"),
                (None, None) => {}
            }
        }
        a.check(name)?;
        Ok(a)
    }

    /// **Today's asks with the values `stored` was filled in with** (for
    /// `catalog::follow`): the catalog's labels, template and variables, the
    /// person's values.
    pub fn kept_from(&self, stored: &Asks) -> Asks {
        let keep = |today: &Option<Ask>, was: &Option<Ask>| {
            today.clone().map(|mut a| {
                a.value = was.as_ref().and_then(|w| w.value.clone());
                a
            })
        };
        Asks {
            username: keep(&self.username, &stored.username),
            site: keep(&self.site, &stored.site),
            value: keep(&self.value, &stored.value),
            host: keep(&self.host, &stored.host),
            // **The catalog's own region stays its own** (R2's `auto`); a
            // person's default is theirs.
            region: self.region.clone().map(|mut a| {
                if a.value.is_none() {
                    a.value = stored.region.as_ref().and_then(|w| w.value.clone());
                }
                a
            }),
        }
    }

    /// **Its site's host**, once its name is filled in.
    pub fn site_host(&self) -> Option<Host> {
        let s = self.site.as_ref()?;
        let v = s.value.as_deref().filter(|v| dns_label(v))?;
        Host::parse(&s.template.as_deref()?.replacen(SITE, v, 1)).ok()
    }

    fn check(&self, name: &str) -> Result<()> {
        for (what, a) in [
            ("user name", &self.username),
            ("site", &self.site),
            ("value", &self.value),
            ("host", &self.host),
            ("region", &self.region),
        ] {
            let Some(a) = a else { continue };
            plain_text(&format!("what it asks for its {what}"), &a.label, 200)?;
            let all: Vec<&String> = a.all_env().collect();
            for (i, e) in all.iter().enumerate() {
                check_env(e)?;
                if all[..i].contains(e) {
                    bail!("{e} is named twice");
                }
            }
            if what != "site" && what != "host" && !a.url_env.is_empty() {
                bail!("only {name}'s site or server has an address of its own");
            }
            if what != "host" && a.path {
                bail!("only {name}'s server may be under a path");
            }
        }
        if let Some(u) = &self.username {
            if u.template.is_some() {
                bail!("{name}'s user name has no host template");
            }
            if let Some(v) = &u.value {
                if v.is_empty()
                    || v.len() > USERNAME_MAX
                    || v.contains(':')
                    || !v.bytes().all(|b| b.is_ascii_graphic())
                {
                    bail!(
                        "{name}'s user name is one word of plain text, with no :, at most \
                         {USERNAME_MAX}"
                    );
                }
            }
        }
        if let Some(h) = &self.host {
            if h.template.is_some() {
                bail!("{name}'s host is the person's whole host, with no template");
            }
            if let Some(v) = &h.value {
                let (host, base) = split_server(v);
                let what = if h.path {
                    "its own public host name, with no port, and its path if it's under one, \
                     such as example.com/nextcloud"
                } else {
                    "its own public host name, with no port or path"
                };
                Host::parse(host).with_context(|| format!("{name}'s server is {what}"))?;
                match base {
                    Some(_) if !h.path => bail!("{name}'s server is {what}"),
                    Some(p) if !base_path_ok(p) => bail!(
                        "{name}'s server's path is at most {BASE_SEGMENTS_MAX} parts of letters, \
                         digits, -, ., _ and ~, none a user's own ~name, such as /nextcloud"
                    ),
                    _ => {}
                }
            }
        }
        if let Some(r) = &self.region {
            if r.template.is_some() {
                bail!("{name}'s region has no host template");
            }
            if let Some(v) = &r.value {
                if !region_name(v) {
                    bail!(
                        "{v:?} isn't a region: letters, digits and -, at most {REGION_MAX}, such \
                         as us-east-1"
                    );
                }
            }
        }
        if let Some(v) = &self.value {
            if v.template.is_some() {
                bail!("{name}'s value has no host template");
            }
            if let Some(x) = &v.value {
                if x.is_empty() || x.len() > VALUE_MAX || !x.bytes().all(|b| b.is_ascii_graphic()) {
                    bail!("{} is one word of plain text, at most {VALUE_MAX}", v.label);
                }
            }
        }
        if let Some(s) = &self.site {
            let domain = s
                .template
                .as_deref()
                .and_then(|t| t.strip_prefix("{site}."))
                .filter(|d| d.contains('.') && !d.contains(['{', '}']))
                .with_context(|| format!("{name}'s site is {{site}}. then a domain of its own"))?;
            Host::parse(domain).with_context(|| format!("{name}'s site's domain"))?;
            if let Some(v) = &s.value {
                if !dns_label(v) {
                    bail!(
                        "{v:?} isn't a site's name: letters, digits and -, at most 63, such as \
                         acme for acme.{domain}"
                    );
                }
            }
        }
        Ok(())
    }
}

/// **A connection's id**: `github`, `linear`, `github-work`. Unique among a
/// person's connections: it names the connection's directory and ends its
/// default placeholder. Lower-case letters, digits and `-`, starting with a
/// letter and not ending with `-`, at most [`ID_MAX`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

impl Id {
    pub fn parse(s: &str) -> Result<Id> {
        let ok = s.len() <= ID_MAX
            && s.starts_with(|c: char| c.is_ascii_lowercase())
            && !s.ends_with('-')
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !ok {
            bail!(
                "{s:?} isn't a connection id: lower-case letters, digits and -, starting \
                 with a letter, at most {ID_MAX}"
            );
        }
        Ok(Id(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Id {
    type Error = anyhow::Error;
    fn try_from(s: String) -> Result<Id> {
        Id::parse(&s)
    }
}

impl From<Id> for String {
    fn from(id: Id) -> String {
        id.0
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// **What the connection is.**
// **A local server's is the biggest by far** (step 10b5), and a description
// is one record, read and written whole and never held in bulk, so boxing
// it would save nothing that matters.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Kind {
    /// A web API, reached with `curl`, a script or `call_api`.
    WebApi,
    /// **A CLI**, by its install spec (`aqua:cli/cli`), approved as an
    /// install is now.
    Cli { install: String },
    /// **A remote MCP server**, by its `https://` URL, whose host is one of
    /// the connection's hosts (steps 9 and 11).
    RemoteMcp { url: String },
    /// **A local MCP server** (step 10): run by the harness in a sandbox of
    /// its own, from its own directory, and spoken to over its stdio.
    /// `{key}` in an argument or a value is where its key's placeholder
    /// goes ([`KEY_HERE`]).
    LocalMcp {
        /// Its program, a path in its own directory, then its arguments.
        command: Vec<String>,
        /// **The values its environment is given**, by name, beside the
        /// harness's own, which none of these may be
        /// ([`local_mcp_reserved`]).
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        env: std::collections::BTreeMap<String, String>,
        /// **Where else it may reach**, as `host:port`, beside its hosts on
        /// 443. The way out refuses anything else on its grant.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reach: Vec<String>,
        /// **Any public host**, for a server meant to reach anywhere, such
        /// as a fetcher. Its card says so plainly.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        any_host: bool,
        /// **What the harness installed in its own directory** (step
        /// 10a3): a program at its exact version, which the nightly update
        /// never moves. None where the harness installed nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binary: Option<Binary>,
        /// **What runs its program** (step 10b2): an npm package's Node, at
        /// the exact version it was installed with, which it keeps until
        /// it's updated. None for a binary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        runtime: Option<Runtime>,
        /// **A hash of its installed tree** (step 10b4): every file, link
        /// and folder in its own directory as it was installed, kept so a
        /// change to it can be told. SHA-256, in hex.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tree: Option<String>,
        /// **Its program's name, as its person gave it** (step 10b5): what
        /// an update finds in what it installs. None for a bundle, whose
        /// manifest says, and for one installed before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        program: Option<String>,
        /// **Installed now, though under a week old** (step 10b4; j2's N1
        /// on #1493): its person said so, which its update's card says
        /// again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        now: bool,
        /// **The folder it's installed in, when an update put it beside
        /// the first** (step 10b5): `<id>.<n>`, in the person's servers'
        /// folder. None is `<id>`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dir: Option<String>,
    },
}

/// **The runtime a local MCP server's package runs on** (step 10b2): mise's
/// name for it, `node`, and its exact version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Runtime {
    pub tool: String,
    pub version: String,
}

impl Runtime {
    /// The runtimes a package may run on: npm's on Node, PyPI's on Python.
    pub const TOOLS: [&'static str; 2] = ["node", "python"];

    /// Its name as a person reads it: `Node`, `Python`.
    pub fn name(&self) -> &str {
        match self.tool.as_str() {
            "node" => "Node",
            "python" => "Python",
            t => t,
        }
    }

    pub fn check(&self) -> Result<()> {
        if !Self::TOOLS.contains(&self.tool.as_str()) {
            bail!("{:?} isn't a runtime a local server runs on", self.tool);
        }
        if !exact_version(&self.version) {
            bail!("{:?} isn't one version of {}", self.version, self.tool);
        }
        Ok(())
    }
}

/// **A version that names one release**: never `latest`, a range or a
/// channel.
fn exact_version(v: &str) -> bool {
    v.len() <= 64
        && v.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        && !["latest", "lts", "stable"].contains(&v.to_ascii_lowercase().as_str())
}

/// **A local MCP server's program, as the harness installs it** (step
/// 10a3; j2's R2 on #1477): mise's name for it, from one of the backends
/// `install_tool` allows, such as `github:github/github-mcp-server`, and
/// its exact version. It's fetched into the server's own directory, never
/// the shared one the nightly update (#808) moves to its latest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binary {
    pub tool: String,
    pub version: String,
}

impl Binary {
    /// **Whether mise can be asked for exactly this**: a tool's name, and a
    /// version that names one release. Never `latest`, and never a range;
    /// a version mise takes to mean another, such as `1` for `1.9.0`, the
    /// install refuses once it sees what it got.
    pub fn check(&self) -> Result<()> {
        let t = &self.tool;
        // **An MCPB bundle** (step 10b4b): its https:// address, and its
        // SHA-256 for its version, as its registry entry's `fileSha256`
        // gives it.
        if let Some(url) = self.mcpb() {
            https_host(url).context("an MCPB bundle's address")?;
            if url.contains('#') {
                bail!("{url:?} isn't an address of one file");
            }
            let v = &self.version;
            if v.len() != 64 || !v.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                bail!(
                    "{v:?} isn't a SHA-256: give the bundle's, in lower-case hex, as its registry \
                     entry's fileSha256 gives it"
                );
            }
            return Ok(());
        }
        // **An npm package's scope is its one `@`** (step 10b2): `npm:@scope/name`.
        let named = match (self.npm(), self.pypi()) {
            (Some(n), _) => npm_name(n),
            (_, Some(n)) => pypi_name(n),
            _ => !t.starts_with('-') && t.bytes().all(|b| b.is_ascii_graphic() && b != b'@'),
        };
        if t.is_empty() || t.len() > 200 || !named {
            bail!("{t:?} isn't the name of a tool mise can install, or of an npm package");
        }
        let v = &self.version;
        if !exact_version(v) {
            bail!("{v:?} isn't one version of {t}: give its exact version, such as 1.2.3");
        }
        Ok(())
    }

    /// **The npm package it is** (step 10b2), for `npm:<package>`.
    pub fn npm(&self) -> Option<&str> {
        self.tool.strip_prefix("npm:")
    }

    /// **The PyPI package it is** (step 10b3), for `pypi:<package>`.
    pub fn pypi(&self) -> Option<&str> {
        self.tool.strip_prefix("pypi:")
    }

    /// **The MCPB bundle it is** (step 10b4b), for `mcpb:<https://…>`: its
    /// address.
    pub fn mcpb(&self) -> Option<&str> {
        self.tool.strip_prefix("mcpb:")
    }
}

/// **A name PyPI gives a project** (PEP 508): letters, digits, `-`, `_` and
/// `.`, starting and ending with a letter or a digit, at most 100 bytes. No
/// extras, no version, no URL.
fn pypi_name(n: &str) -> bool {
    let b = n.as_bytes();
    !b.is_empty()
        && b.len() <= 100
        && b[0].is_ascii_alphanumeric()
        && b[b.len() - 1].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(c))
}

/// **A name npm's registry gives a package**: lower case, `@scope/name` or
/// `name`, at most 214 bytes, never starting with `.` or `_`.
fn npm_name(n: &str) -> bool {
    let part = |p: &str| {
        !p.is_empty()
            && !p.starts_with(['.', '_'])
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-._~".contains(&b))
    };
    n.len() <= 214
        && match n.strip_prefix('@') {
            Some(scoped) => scoped
                .split_once('/')
                .is_some_and(|(s, p)| part(s) && part(p)),
            None => part(n),
        }
}

/// **Where a local MCP server's key goes** (step 10): in an argument or a
/// value of its environment, this is replaced by the connection's
/// placeholder. The proxy swaps that for the key on its hosts alone.
pub const KEY_HERE: &str = "{key}";

/// **The most values, other hosts and arguments a local MCP server has.**
const LOCAL_MCP_MAX: usize = 64;

/// **Names a local MCP server's description can't give a value** (step
/// 10): the harness's own, which take it to the way out and its CA, and
/// the loader's, which would change what runs from what its card shows.
pub fn local_mcp_reserved(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    matches!(
        n.as_str(),
        "PATH"
            | "HOME"
            | "TMPDIR"
            | "HTTPS_PROXY"
            | "HTTP_PROXY"
            | "ALL_PROXY"
            | "NO_PROXY"
            | "NODE_USE_ENV_PROXY"
            | "NODE_EXTRA_CA_CERTS"
            | "SSL_CERT_FILE"
            | "SSL_CERT_DIR"
            | "REQUESTS_CA_BUNDLE"
            | "CURL_CA_BUNDLE"
            | "AWS_CA_BUNDLE"
            | "GIT_SSL_CAINFO"
    ) || n.starts_with("LD_")
}

/// **One `host:port` a local MCP server may reach** besides its hosts
/// (step 10): a public host name and a port.
pub fn local_mcp_reach(s: &str) -> Result<(Host, u16)> {
    let (h, p) = s
        .rsplit_once(':')
        .with_context(|| format!("{s:?} isn't host:port"))?;
    let port: u16 = p
        .parse()
        .ok()
        .filter(|p| *p != 0)
        .with_context(|| format!("{s:?} has no port the harness can use"))?;
    Ok((Host::parse(h)?, port))
}

/// **How the person signs in** (the design's "Sign-in engines"). Code is
/// written once per engine, and each gets what it needs to know -- a token
/// endpoint, a client id -- with its step.
///
/// **Only the engines that are built** (#1579): a login that makes a
/// session, as Bluesky's does (the design says later), and a client
/// certificate (step 18d) had variants, and nothing made or read either.
/// Each comes back with its code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// A pasted key, sealed on the person's device (step 5).
    Token,
    /// RFC 8628's device grant (step 13b).
    DeviceGrant,
    /// OAuth's code with PKCE (step 14).
    CodeWithPkce,
    /// AWS's request signing (step 18c).
    #[serde(rename = "sigv4")]
    SigV4,
}

/// **The person's rule for changes**, chosen in Setup: stored here, enforced
/// by step 4. A change is whatever step 4's layers say it is.
///
/// **No "ask before changes"** (#2039, D1; the person, 25 Nov: "Stop asking
/// for all of them"): a connection reads only, or reads and changes freely,
/// and only what moves money asks. One stored as `ask_before_changes` reads
/// as [`Rule::ReadAndChange`], and is written so the next time it's saved;
/// a build from before reads `read_and_change` as it always did, so going
/// back keeps it free.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// Reads only: every change is refused, and nobody is asked.
    ReadOnly,
    /// **Reads and changes freely**, but what moves money, which asks once
    /// at a time. Every connection's, unless its person picks read only.
    #[default]
    #[serde(alias = "ask_before_changes")]
    ReadAndChange,
}

/// **How a secret is revoked**, for Disconnect (step 8).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Revoke {
    /// The provider's revocation endpoint (RFC 7009), on one of the
    /// connection's hosts, since the secret is sent there.
    Endpoint(String),
    /// The page where the person revokes it by hand, as Bluesky's
    /// Disconnect names now.
    Page(String),
}

/// **Whether the service's terms allow this use** (j2's audit §1.6: Strava's
/// policy bans exactly this use).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Terms {
    /// A catalog entry's line saying they were checked, and what they say.
    Checked(String),
    /// Anything else. A draft is the agent's word, so it can't say checked.
    NotChecked,
}

/// **Where a description came from** (the design's three ways). All three
/// lead to the same screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Shipped with vilago.
    Catalog,
    /// Proposed by an agent and approved by the person (step 6).
    Drafted,
    /// The person's own form.
    ByHand,
}

/// **One request Setup makes to check a key**: a `GET`, or a GraphQL query
/// for an API that has no `GET`, since a check must change nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestRequest {
    /// One of the connection's hosts. Left out: its first host, or its
    /// private host when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<Host>,
    /// From `/`, with any query: `/user`.
    pub path: String,
    /// **A GraphQL query**, for an API that is GraphQL only, as Linear's
    /// is: the test is then a `POST` of `{"query": ...}` to `path`, which is
    /// the connection's [`Description::graphql`]. A query and nothing else:
    /// one that says `mutation` or `subscription` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// Where the answer names the account, as a JSON pointer: `/login`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_at: Option<String>,
}

impl Description {
    /// **Whether this is a description the harness will keep**: every part
    /// well formed, and nothing a draft has no standing to say.
    pub fn check(&self) -> Result<()> {
        plain_text("its name", &self.name, 80)?;
        if !self.about.is_empty() {
            plain_text("what it's for", &self.about, 1000)?;
        }
        // **Its person's site may be its only host** (step 18c: R2's is the
        // account's own), or a host they name (`Asks::host`), which `link`
        // needs filled in.
        // **A local server that takes no key needs none** (step 10c2): with
        // no host named, it reaches nothing.
        if self.hosts.is_empty()
            && self.private_host.is_none()
            && self.asks.site.is_none()
            && self.asks.host.is_none()
            && !self.keyless()
        {
            bail!("{} names no host for its secret to go to", self.name);
        }
        // **A server it names, or one on its person's own network: never
        // both** (N1 on #1462).
        if self.private_host.is_some() && self.asks.host.as_ref().is_some_and(|a| a.value.is_some())
        {
            bail!(
                "{} is on your own network or at a public name, not both",
                self.name
            );
        }
        if self.hosts.len() > HOSTS_MAX {
            bail!("{} names more than {HOSTS_MAX} hosts", self.name);
        }
        for (i, h) in self.hosts.iter().enumerate() {
            if self.hosts[..i].contains(h) {
                bail!("{} names {h} twice", self.name);
            }
        }
        self.placement.check()?;
        if self.also.len() > ALSO_MAX {
            bail!(
                "{} names more than {ALSO_MAX} other places for its placeholder",
                self.name
            );
        }
        let mut places = vec![self.placement.place()];
        for p in &self.also {
            p.check()?;
            let place = p.place();
            if places.contains(&place) {
                bail!("{} names one place for its secret twice", self.name);
            }
            places.push(place);
        }
        self.placeholder.check(&self.id)?;
        // **A SigV4 key signs** (step 18c): its engine's placement, alone,
        // with its access key id filled in beside it. **Its test is signed by
        // the harness** (#1935 section 3, step 2), as `call_api` signs.
        let signs = matches!(self.placement, Placement::SigV4);
        if signs != (self.engine == Engine::SigV4) || self.also.contains(&Placement::SigV4) {
            bail!(
                "{} signs with SigV4 as its engine and its placement, or neither",
                self.name
            );
        }
        if signs && (self.asks.value.is_none() || !self.also.is_empty()) {
            bail!(
                "{} signs with SigV4: its access key id is what it asks beside the key, and it \
                 has no other placement",
                self.name
            );
        }
        // **What its person fills in**: a catalog entry's only, its user
        // name in its Basic placement's user name and nowhere else, and
        // neither under a variable its placeholder has.
        if !self.asks.is_empty() && self.origin != Origin::Catalog {
            bail!("only a catalog entry asks its person to fill anything in");
        }
        self.asks.check(&self.name)?;
        let named = |p: &Placement| matches!(p, Placement::Basic { username, .. } if username.contains(USERNAME));
        let in_place = matches!(
            &self.placement,
            Placement::Basic { username, .. } if username == USERNAME
        );
        if self.also.iter().any(named)
            || (named(&self.placement) && !in_place)
            || in_place != self.asks.username.is_some()
        {
            bail!(
                "{}'s user name goes in its Basic placement's user name, whole, and only there",
                self.name
            );
        }
        for a in [
            &self.asks.username,
            &self.asks.site,
            &self.asks.value,
            &self.asks.host,
            &self.asks.region,
        ]
        .into_iter()
        .flatten()
        {
            if let Some(e) = a.all_env().find(|e| self.placeholder.env.contains(e)) {
                bail!("{e} carries its placeholder, so it can't carry what its person fills in");
            }
        }
        // **One value per variable** across what it asks (step 18c).
        let vars = self.variables();
        if let Some(v) = vars
            .iter()
            .enumerate()
            .find(|(i, v)| vars[..*i].contains(v))
        {
            bail!("{} is set twice", v.1);
        }
        match &self.kind {
            Kind::WebApi => {}
            Kind::Cli { install } => {
                if install.is_empty()
                    || install.len() > 200
                    || !install.bytes().all(|b| b.is_ascii_graphic())
                {
                    bail!("{:?} isn't an install spec", install);
                }
            }
            Kind::RemoteMcp { url } => {
                let h = https_host(url).context("its MCP server's address")?;
                if !self.hosts.contains(&h) {
                    bail!(
                        "its MCP server is at {h}, which isn't one of {}'s hosts",
                        self.name
                    );
                }
            }
            Kind::LocalMcp {
                command,
                env,
                reach,
                any_host: _,
                binary,
                runtime,
                tree,
                program,
                now: _,
                dir,
            } => {
                // **An update's folder is the connection's own, numbered**
                // (step 10b5): beside it, never anywhere else.
                if let Some(dir) = dir {
                    let n = dir
                        .strip_prefix(self.id.as_str())
                        .and_then(|r| r.strip_prefix('.'))
                        .filter(|n| !n.starts_with('0'))
                        .and_then(|n| n.parse::<u32>().ok());
                    if !n.is_some_and(|n| n <= 9999) {
                        bail!("its MCP server's folder isn't one of its own");
                    }
                }
                if let Some(p) = program {
                    let named = !p.is_empty()
                        && p.len() <= 128
                        && p != "."
                        && p != ".."
                        && !p.contains('/')
                        && p.bytes().all(|b| b.is_ascii_graphic());
                    if !named {
                        bail!("its MCP server's program isn't named as one");
                    }
                }
                if tree
                    .as_ref()
                    .is_some_and(|t| t.len() != 64 || !t.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    bail!("its MCP server's tree hash isn't a SHA-256 in hex");
                }
                if let Some(b) = binary {
                    b.check().context("its MCP server's program")?;
                }
                if let Some(r) = runtime {
                    r.check().context("its MCP server's runtime")?;
                }
                // **Its program is in its own directory**: a path down from
                // it, never up or from the root. An MCPB bundle's is none
                // until it's installed: its manifest says what runs (10b4b).
                let bundled = binary.as_ref().is_some_and(|b| b.mcpb().is_some());
                let in_its_own = command.first().map_or(bundled && tree.is_none(), |p| {
                    !p.is_empty()
                        && !p.starts_with('/')
                        && Path::new(p)
                            .components()
                            .all(|c| matches!(c, std::path::Component::Normal(_)))
                });
                if !in_its_own
                    || command.len() > LOCAL_MCP_MAX
                    || command.iter().any(|a| a.len() > 4096 || a.contains('\0'))
                {
                    bail!("its MCP server's command isn't one the harness can run");
                }
                if env.len() > LOCAL_MCP_MAX {
                    bail!("its MCP server is given more than {LOCAL_MCP_MAX} values");
                }
                for (k, v) in env {
                    let name = k.len() <= 128
                        && k.bytes()
                            .next()
                            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                        && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
                    if !name {
                        bail!("{k:?} isn't a name its MCP server's environment can have");
                    }
                    if local_mcp_reserved(k) {
                        bail!(
                            "{k} is the harness's to set for its MCP server, not its description's"
                        );
                    }
                    if v.len() > 4096 || v.contains('\0') {
                        bail!("its MCP server's {k} isn't a value the harness can give");
                    }
                }
                if reach.len() > LOCAL_MCP_MAX {
                    bail!("its MCP server reaches more than {LOCAL_MCP_MAX} other hosts");
                }
                for r in reach {
                    local_mcp_reach(r).context("a host its MCP server reaches")?;
                }
            }
        }
        if let Some(t) = &self.test {
            if let Some(h) = &t.host {
                // **A key that signs on AWS's own domain** (#1935 section 3,
                // step 2) is checked at one of AWS's endpoints under it, as
                // STS's: the way out signs for those and no other name.
                let under_aws = self.placement == Placement::SigV4
                    && self.hosts.iter().any(|x| x.as_str() == "amazonaws.com")
                    && h.as_str().ends_with(".amazonaws.com");
                if !self.hosts.contains(h) && !under_aws {
                    bail!(
                        "its test goes to {h}, which isn't one of {}'s hosts",
                        self.name
                    );
                }
            }
            if !t.path.starts_with('/')
                || t.path.len() > 512
                || t.path.contains('#')
                || !t.path.bytes().all(|b| b.is_ascii_graphic())
            {
                bail!("its test's path {:?} isn't a path", t.path);
            }
            // **Its person's value, once, and only where it asks for one.**
            let marks = t.path.matches(VALUE).count();
            if marks > 1 || (marks == 1 && self.asks.value.is_none()) {
                bail!("its test's path names {VALUE} once at most, and only where it asks for a value");
            }
            if let Some(q) = &t.query {
                let changes = q
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .any(|w| w == "mutation" || w == "subscription");
                if q.trim().is_empty() || q.len() > 1000 || q.chars().any(char::is_control) {
                    bail!("its test's GraphQL query isn't one line of at most 1000 characters");
                }
                if changes {
                    bail!("its test's GraphQL is a mutation or subscription: a test only reads");
                }
                if self.graphql.as_deref() != Some(t.path.as_str()) {
                    bail!(
                        "its test's GraphQL goes to {}, which isn't its GraphQL path",
                        t.path
                    );
                }
            }
            if let Some(p) = &t.name_at {
                if !p.starts_with('/') || p.len() > 128 || p.chars().any(char::is_control) {
                    bail!("{p:?} isn't a JSON pointer, such as /login");
                }
            }
        }
        match &self.revoke {
            None => {}
            Some(Revoke::Endpoint(url)) => {
                let h = https_host(url).context("its revocation endpoint")?;
                if !self.hosts.contains(&h) {
                    bail!(
                        "its revocation endpoint is at {h}, which isn't one of {}'s hosts",
                        self.name
                    );
                }
            }
            Some(Revoke::Page(url)) => {
                https_host(url).context("its page for revoking a key")?;
            }
        }
        if let Terms::Checked(line) = &self.terms {
            if self.origin != Origin::Catalog {
                bail!("only a catalog entry can say its terms were checked");
            }
            plain_text("its line on the terms", line, 300)?;
        }
        // **Step 4's lists**, in the grammar the way out reads.
        let routes = self.always_ask.len() + self.reads.len() + self.changes.len();
        if routes > ROUTES_MAX {
            bail!("{} names more than {ROUTES_MAX} routes", self.name);
        }
        // **An AWS operation's name** (step 18c, part 2): a SigV4 key's
        // only, in any list.
        for r in self
            .always_ask
            .iter()
            .chain(&self.changes)
            .chain(&self.reads)
        {
            if let Some(op) = aws_operation(r) {
                op?;
                // **A family in `changes` would do nothing** (j2's N2 on
                // #1468): there only a whole name beats the reads.
                if self.changes.contains(r) && r.contains('*') {
                    bail!(
                        "{r:?} is a family of AWS operations, and in changes only a whole name \
                         does anything: name each"
                    );
                }
                if self.engine != Engine::SigV4 {
                    bail!(
                        "{r:?} names an AWS operation, and {} doesn't sign with SigV4",
                        self.name
                    );
                }
            }
        }
        // A GraphQL field always asks, or is a change (j2's note 3 on
        // #1425); never a read.
        for (list, is) in [
            (&self.always_ask, "always asks"),
            (&self.changes, "is a change"),
        ] {
            for r in list.iter().filter(|r| aws_operation(r).is_none()) {
                match graphql_field(r) {
                    Some(field) => {
                        field?;
                        if self.graphql.is_none() {
                            bail!("{r:?} {is}, and {} has no GraphQL path", self.name);
                        }
                    }
                    None => route(r)?,
                }
            }
        }
        for r in self.reads.iter().filter(|r| aws_operation(r).is_none()) {
            route(r)?;
        }
        // **As the way out reads one** (#1527 P4): it refuses a grant with
        // a `;` in it, or a `.` or `..` segment, which a server might route
        // past, and the connection would go missing from every turn.
        if let Some(g) = &self.graphql {
            if !g.starts_with('/')
                || g.len() > 256
                || !g.bytes().all(|b| b.is_ascii_graphic())
                || g.contains(['?', '#', '%', '\\', ';'])
                || g.split('/').any(|p| p == "." || p == "..")
            {
                bail!("its GraphQL path {g:?} isn't a path, such as /graphql");
            }
        }
        if !self.reads.is_empty() && self.origin == Origin::Drafted {
            bail!("a draft can't make a change pass as a read: its reads list is the person's or the catalog's");
        }
        if self.graphql.is_some() && self.origin == Origin::Drafted {
            bail!("a draft can't make a change pass as a read: its GraphQL path is the person's or the catalog's");
        }
        Ok(())
    }

    /// **Whether `secret` can go in each place this names**: its
    /// [`Self::placement`] and every one of [`Self::also`].
    pub fn takes(&self, secret: &Secret) -> Result<()> {
        std::iter::once(&self.placement)
            .chain(&self.also)
            .try_for_each(|p| p.takes(secret))
    }

    /// **A local server that takes no key** (step 10c2): its command and
    /// its values put `{key}` nowhere. It's connected with a key of the
    /// harness's own, which nothing is given, and it needs no host: with
    /// none named, it reaches nothing.
    pub fn keyless(&self) -> bool {
        matches!(&self.kind, Kind::LocalMcp { command, env, .. }
            if !command.iter().chain(env.values()).any(|s| s.contains(KEY_HERE)))
    }

    /// The placeholder an agent sees for this connection.
    pub fn placeholder(&self) -> String {
        self.placeholder.shape.make(&self.id)
    }
}

/// The most routes one description's lists may hold.
const ROUTES_MAX: usize = 200;

/// **A route** (step 4): `METHOD /path`, in the grammar `vilago-proxy`'s
/// `rules::route` reads -- the way out is what enforces it, and refuses a
/// grant with one it can't read, so this says so before `link` does.
fn route(s: &str) -> Result<()> {
    let bad =
        || anyhow::anyhow!("{s:?} isn't a route, such as POST /repos/{{owner}}/{{repo}}/keys");
    let (method, path) = s.trim().split_once(' ').ok_or_else(bad)?;
    // A method is a word: `PROPFIND` is about the longest there is.
    if method.len() > 16 {
        return Err(bad());
    }
    if !(method == "*" || (!method.is_empty() && method.bytes().all(|b| b.is_ascii_uppercase()))) {
        return Err(bad());
    }
    // **A last `?name`, a query parameter it needs** (step 18c), as the way
    // out's routes take one: S3's `PUT /{bucket}?policy`.
    let path = match path.trim().split_once('?') {
        Some((p, q))
            if (1..=64).contains(&q.len())
                && q.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) =>
        {
            p
        }
        Some(_) => return Err(bad()),
        None => path.trim(),
    };
    if !path.starts_with('/') || path.contains(['?', '#', ' ']) || path.len() > 256 {
        return Err(bad());
    }
    let parts: Vec<&str> = path[1..].split('/').filter(|p| !p.is_empty()).collect();
    for (i, p) in parts.iter().enumerate() {
        let ok = match *p {
            "**" => i + 1 == parts.len(),
            "*" => true,
            p if p.starts_with('{') && p.ends_with('}') && p.len() > 2 => true,
            p => p
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)),
        };
        if !ok {
            return Err(bad());
        }
    }
    Ok(())
}

/// **A GraphQL mutation field that always asks**, `GRAPHQL updateRepository`,
/// as `vilago-proxy`'s `rules::graphql_ask` reads it: `None` if `s` isn't
/// one, an error if it's one written wrong.
fn graphql_field(s: &str) -> Option<Result<()>> {
    let rest = s.trim().strip_prefix("GRAPHQL")?;
    if !(rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        return None;
    }
    let name = rest.trim();
    let ok = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && name.len() <= 256;
    Some(if ok {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "{s:?} isn't a GraphQL field, such as GRAPHQL updateRepository"
        ))
    })
}

/// **An AWS operation an entry's list names** (step 18c, part 2), `OP
/// iam:CreateAccessKey`, as `vilago-proxy`'s `rules::op_pattern` reads it:
/// the service its requests are signed for or `*`, and the operation's
/// name, which may start or end with `*`. `None` if `s` isn't one, an
/// error if it's one written wrong.
pub(crate) fn aws_operation(s: &str) -> Option<Result<()>> {
    let rest = s.trim().strip_prefix("OP")?;
    if !(rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        return None;
    }
    let ok = rest.trim().split_once(':').is_some_and(|(svc, name)| {
        let service = svc == "*"
            || ((1..=64).contains(&svc.len())
                && svc
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
        let before = name.starts_with('*');
        let after = name.len() > usize::from(before) && name.ends_with('*');
        let core = &name[usize::from(before)..name.len() - usize::from(after)];
        service
            && core.len() <= 128
            && core.bytes().all(|b| b.is_ascii_alphanumeric())
            && (before || !core.is_empty())
    });
    Some(if ok {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "{s:?} isn't an AWS operation, such as OP iam:CreateAccessKey or OP *:Describe*"
        ))
    })
}

/// `what` is one line a person reads: not blank, no control characters, at
/// most `max` characters.
fn plain_text(what: &str, s: &str, max: usize) -> Result<()> {
    if s.trim().is_empty() {
        bail!("{what} is empty");
    }
    if s.chars().count() > max {
        bail!("{what} is longer than {max} characters");
    }
    if s.chars().any(char::is_control) {
        bail!("{what} has a control character in it");
    }
    Ok(())
}

/// **The registrable domain of an `https://` page** (#1808), by the
/// public suffix list: `None` for one that isn't, or is on a public suffix.
pub fn https_site(url: &str) -> Option<String> {
    https_host(url.trim())
        .ok()
        .and_then(|h| psl::domain_str(h.as_str()).map(str::to_string))
}

/// The host of an `https://` URL, which must be a [`Host`]: no port, no
/// user name.
fn https_host(url: &str) -> Result<Host> {
    if url.len() > 2048 || !url.bytes().all(|b| b.is_ascii_graphic()) {
        bail!("{url:?} isn't a web address");
    }
    let Some(rest) = url.strip_prefix("https://") else {
        bail!("{url:?} isn't an https:// address");
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Host::parse(&rest[..end])
}

// ---------------------------------------------------------------------------
// Hosts
// ---------------------------------------------------------------------------

/// **A host a connection's secret may go to**: one exact name, lower case,
/// with no scheme, port or path, and no IP address. Built only by
/// [`Host::parse`], so a `Host` is always one.
///
/// **Exact, and only that.** No wildcard, no suffix: `github.com` doesn't
/// cover `api.github.com`, each is listed. The secret goes where the list
/// says and nowhere a pattern could stretch to.
///
/// **A name, never an address.** An IP address in a public description is
/// somebody's machine with no name to check; on the LAN it is the
/// [`PrivateHost`]. Names under `localhost`, `local`, `internal` and
/// `home.arpa` are private too, so they are refused here. This is an early
/// refusal and not the wall: the proxy refuses private and metadata
/// addresses whatever a name resolves to (D5).
///
/// **Not here: the registrable-domain check,** which flags a draft's host
/// outside its service's site: [`draft::Draft::flagged`], for drafts only.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Host(String);

/// Special-use names (RFC 6761, RFC 8375) and the cloud metadata service's
/// `metadata.google.internal`: never a public host.
const PRIVATE_NAMES: &[&str] = &["localhost", "local", "internal", "home.arpa"];

impl Host {
    /// A host name, in any case, as the one canonical `Host`.
    pub fn parse(s: &str) -> Result<Host> {
        let h = s.to_ascii_lowercase();
        if h.contains("://") {
            bail!("{s:?} has a scheme: a host is the name alone, such as api.github.com");
        }
        if h.contains(['/', '?', '#']) {
            bail!("{s:?} has a path: a host is the name alone, such as api.github.com");
        }
        if h.contains('@') {
            bail!("{s:?} has a user name in it: a host is the name alone");
        }
        if h.starts_with('[') || h.matches(':').count() > 1 {
            bail!("{s:?} is an IP address: a host is a name");
        }
        if h.contains(':') {
            bail!("{s:?} has a port: a host is the name alone, on 443");
        }
        if ends_in_a_number(&h) {
            bail!("{s:?} is an IP address: a host is a name");
        }
        dns_name(&h).with_context(|| format!("{s:?} isn't a host name"))?;
        if !h.contains('.') {
            bail!("{s:?} is a name on a local network, not a public host");
        }
        if PRIVATE_NAMES
            .iter()
            .any(|p| h == *p || h.ends_with(&format!(".{p}")))
        {
            bail!(
                "{s:?} is a private name: a host on the person's own network is their \
                 private host"
            );
        }
        Ok(Host(h))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// **Whether `host` -- as a `CONNECT` or a `Host` header names it -- is
    /// this one**: the whole name, in any case. Never a suffix.
    pub fn is(&self, host: &str) -> bool {
        self.0.eq_ignore_ascii_case(host)
    }
}

impl TryFrom<String> for Host {
    type Error = anyhow::Error;
    fn try_from(s: String) -> Result<Host> {
        Host::parse(&s)
    }
}

impl From<Host> for String {
    fn from(h: Host) -> String {
        h.0
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// **A DNS name of plain labels**: 1 to 63 of `a-z 0-9 -` each, not starting
/// or ending with `-`, at most 253 in all, and no trailing dot -- one
/// spelling for each name, since hosts are compared whole. Non-ASCII names
/// are given in their `xn--` form.
fn dns_name(h: &str) -> Result<()> {
    if h.is_empty() || h.len() > 253 {
        bail!("a name is 1 to 253 characters");
    }
    for label in h.split('.') {
        if label.is_empty() || label.len() > 63 {
            bail!("each part between dots is 1 to 63 characters");
        }
        if label.starts_with('-') || label.ends_with('-') {
            bail!("a part can't start or end with -");
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            bail!("a name is letters, digits, - and dots (a non-ASCII name in its xn-- form)");
        }
    }
    Ok(())
}

/// **Whether a client would read `h` as an IPv4 address** (the URL
/// standard's "ends in a number"): its last part is all digits, or `0x` and
/// hex. `127.1`, `2130706433` and `0x7f000001` are all loopback to a URL
/// parser, so none can be a name.
fn ends_in_a_number(h: &str) -> bool {
    let last = h.rsplit('.').next().unwrap_or("");
    (!last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()))
        || last
            .strip_prefix("0x")
            .is_some_and(|r| r.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// **The one host that isn't public** (D5): the person's own, on their own
/// network, such as Home Assistant at `http://homeassistant.local:8123`.
/// Declared only by the person, as a full `http://name:port` -- written and
/// read in that form -- and the one host the proxy may swap a secret onto
/// over plain HTTP.
///
/// **The name** is a LAN name (one part, or under `.local`, `.lan`,
/// `.home.arpa`...) or a private IPv4 address: 10/8, 172.16/12, 192.168/16
/// or 100.64/10 (Tailscale's). Never this machine (`localhost`, 127/8), the
/// metadata service (169.254/16), or a public address, which is a [`Host`].
/// For a name, which can resolve anywhere, the proxy enforces that: it
/// connects to a named private host only at a private address (deploy's P1
/// on #1358). IPv6 addresses aren't taken yet: name the host instead.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PrivateHost {
    name: String,
    port: u16,
}

impl PrivateHost {
    pub fn parse(s: &str) -> Result<PrivateHost> {
        let u = s.to_ascii_lowercase();
        let Some(rest) = u.strip_prefix("http://") else {
            bail!("{s:?} isn't an http:// address: a private host is http://name:port");
        };
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        if rest.contains(['/', '?', '#']) {
            bail!("{s:?} has a path: a private host is http://name:port");
        }
        if rest.contains('@') {
            bail!("{s:?} has a user name in it: a private host is http://name:port");
        }
        if rest.starts_with('[') {
            bail!("{s:?} is an IPv6 address, which isn't taken yet: name the host instead");
        }
        let Some((name, port)) = rest.rsplit_once(':') else {
            bail!("{s:?} has no port: a private host is http://name:port");
        };
        let port = Some(port)
            .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p != 0)
            .with_context(|| format!("{s:?} hasn't a port from 1 to 65535"))?;
        if ends_in_a_number(name) {
            let Ok(ip) = name.parse::<std::net::Ipv4Addr>() else {
                bail!(
                    "{s:?} isn't an address: an IP address is four numbers, such as 192.168.1.10"
                );
            };
            let [a, b, ..] = ip.octets();
            let shared = a == 100 && (64..128).contains(&b);
            if !(ip.is_private() || shared) {
                bail!(
                    "{s:?} isn't on a private network (10/8, 172.16/12, 192.168/16 or \
                     100.64/10)"
                );
            }
        } else {
            dns_name(name).with_context(|| format!("{s:?} hasn't a host name"))?;
            if name == "localhost" || name.ends_with(".localhost") {
                bail!("{s:?} is this machine: a private host is on the person's own network");
            }
        }
        Ok(PrivateHost {
            name: name.to_string(),
            port,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl TryFrom<String> for PrivateHost {
    type Error = anyhow::Error;
    fn try_from(s: String) -> Result<PrivateHost> {
        PrivateHost::parse(&s)
    }
}

impl From<PrivateHost> for String {
    fn from(h: PrivateHost) -> String {
        h.to_string()
    }
}

impl fmt::Display for PrivateHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "http://{}:{}", self.name, self.port)
    }
}

// ---------------------------------------------------------------------------
// Where the secret goes
// ---------------------------------------------------------------------------

/// **Where the secret goes on a request.** `{}` marks where: exactly once in
/// a header's template, and once across Basic's two halves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Placement {
    /// A header: `Authorization: Bearer {}`, `X-Api-Key: {}`.
    Header { name: String, template: String },
    /// **HTTP Basic**, with `{}` as the password (`x` and `{}`, as git's
    /// helper for GitHub) or as the user name (`{}` and an empty password,
    /// as Stripe's API takes it).
    Basic { username: String, password: String },
    /// A query parameter: `?api_key={}`.
    Query { name: String },
    /// **AWS's Signature Version 4** (step 18c): the secret is the secret
    /// access key its tools sign with, the placeholder in its place, and
    /// the way out signs again; the access key id is what its person fills
    /// in beside it ([`Asks::value`]). Never placed, so never in `also`.
    #[serde(rename = "sigv4")]
    SigV4,
}

/// **Headers a connection can't put its secret in**: the ones that say how
/// a message is framed or routed, and the proxy's own.
const NOT_A_SECRETS_HEADER: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "upgrade",
    "te",
    "trailer",
    "keep-alive",
    "expect",
    "proxy-authorization",
    "proxy-connection",
];

impl Placement {
    pub fn check(&self) -> Result<()> {
        match self {
            Placement::Header { name, template } => {
                let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
                if name.is_empty() || name.len() > 64 || !name.bytes().all(token) {
                    bail!("{name:?} isn't a header name");
                }
                if NOT_A_SECRETS_HEADER
                    .iter()
                    .any(|h| name.eq_ignore_ascii_case(h))
                {
                    bail!("{name} isn't a header a secret can go in");
                }
                if template.matches("{}").count() != 1 {
                    bail!("a header's template has {{}} exactly once, where the secret goes");
                }
                if template.len() > 256
                    || !template.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
                {
                    bail!("a header's template is one line of plain text");
                }
            }
            Placement::Basic { username, password } => {
                if username.matches("{}").count() + password.matches("{}").count() != 1 {
                    bail!("Basic has {{}} exactly once, as the user name or the password");
                }
                if username.contains(':') {
                    bail!("a Basic user name can't have : in it");
                }
                for half in [username, password] {
                    if half.len() > 256 || !half.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
                    {
                        bail!("Basic's user name and password are plain text");
                    }
                }
            }
            Placement::Query { name } => {
                let unreserved = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
                if name.is_empty() || name.len() > 64 || !name.bytes().all(unreserved) {
                    bail!("{name:?} isn't a query parameter's name");
                }
            }
            Placement::SigV4 => {}
        }
        Ok(())
    }

    /// **The place on a request this names**, whatever its template: a
    /// header by its name in any case, Basic, or a query parameter.
    fn place(&self) -> (u8, String) {
        match self {
            Placement::Header { name, .. } => (0, name.to_ascii_lowercase()),
            Placement::Basic { .. } => (1, String::new()),
            Placement::Query { name } => (2, name.clone()),
            Placement::SigV4 => (3, String::new()),
        }
    }

    /// **Whether `secret` can go where this says** (j2's N3 on #1358): as
    /// Basic's user name, a key with `:` in it would be cut there by the
    /// server, which splits on the first. Said without the value.
    pub fn takes(&self, secret: &Secret) -> Result<()> {
        if let Placement::Basic { username, .. } = self {
            if username.contains("{}") && secret.expose().contains(':') {
                bail!("the key has a : in it, which can't go in Basic's user name");
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Placeholders
// ---------------------------------------------------------------------------

/// **What an agent sees in the secret's place**: one placeholder per
/// connection, in each of its environment variables.
///
/// **Made from the connection's id,** never random, so it is the same on
/// every turn and in any config file written with it, and nothing beside
/// the description has to be kept. Ids are unique per person, so each
/// shape's placeholders are.
///
/// **Found as a whole token** (#1357): the way out swaps a placeholder only
/// where no ASCII letter, digit, `_` or `-` stands either side of it. So
/// `vilago-secret:gh` is never swapped inside `vilago-secret:gh-work`, and
/// the two can both be linked. [`link`] refuses a placeholder that would
/// stand whole inside another by the same rule -- `a-vilago-secret-gh`,
/// after the `:` of `vilago-secret:a-vilago-secret-gh` -- as it refuses two
/// that are equal, so nothing it takes makes the proxy refuse a turn's
/// grant. [`load`] skips the later one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placeholder {
    /// **The variables that carry it**: `GH_TOKEN` and `GITHUB_TOKEN`, so a
    /// tool finds it under the name it reads. None for a connection only
    /// the harness uses, as an MCP client.
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub shape: Shape,
}

/// **What a placeholder looks like**, for a tool that checks a key's format
/// before it sends one (mise audit, requirement 5), or that reads its `exp`
/// ([`Shape::Jwt`], step 13a2).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    /// `vilago-secret:<id>`.
    #[default]
    Plain,
    /// `<prefix>vilago-secret-<id>`, for a tool that reads a key's prefix,
    /// as `flyctl` does.
    Prefixed { prefix: String },
    /// **`len` characters of base64url**, unpadded, as `vector` wants:
    /// `vilago-secret:<id>` encoded, then `A`s, which are zero bits. So it
    /// decodes to what it says, then zero bytes.
    Base64url { len: usize },
    /// **Shaped like a JWT** (step 13a2; the design's requirement 2), for a
    /// tool that decodes its access token's `exp` to know when to refresh,
    /// as cloud CLIs do: `<header>.<payload>.<signature>`, base64url
    /// ([`jwt_placeholder`]). Its header and signature are the connection's
    /// own and never change; its payload says when the access token really
    /// runs out, where the harness knows. The way out swaps one whatever its
    /// payload says, as a tool that refreshed holds one with a later `exp`.
    Jwt,
}

/// **When a JWT-shaped placeholder runs out where the provider didn't say**:
/// 2100-01-01, so a tool never refreshes a token that doesn't expire.
pub const JWT_EXP_UNKNOWN: u64 = 4_102_444_800;

/// **A JWT-shaped placeholder** for connection `id` ([`Shape::Jwt`]), whose
/// payload says it runs out at `exp`, or [`JWT_EXP_UNKNOWN`]. Its header
/// names the connection (`kid`) and its signature is the connection's
/// placeholder encoded, so both are its own: what the way out matches.
/// Never signed: nothing should trust it, and the provider never sees it.
pub fn jwt_placeholder(id: &str, exp: Option<u64>) -> String {
    let who = format!("{PLACEHOLDER}{id}");
    let header = format!(r#"{{"alg":"RS256","typ":"JWT","kid":"{who}"}}"#);
    let payload = format!(
        r#"{{"sub":"{who}","exp":{}}}"#,
        exp.unwrap_or(JWT_EXP_UNKNOWN)
    );
    format!(
        "{}.{}.{}",
        base64url(header.as_bytes()),
        base64url(payload.as_bytes()),
        base64url(who.as_bytes())
    )
}

/// The longest prefix a [`Shape::Prefixed`] takes.
const PREFIX_MAX: usize = 32;
/// The shortest and longest [`Shape::Base64url`].
const BASE64URL_LEN: std::ops::RangeInclusive<usize> = 16..=512;

impl Shape {
    /// **The placeholder for connection `id`.** A JWT-shaped one's `exp` is
    /// [`JWT_EXP_UNKNOWN`]; [`Shape::make_at`] gives one its real `exp`.
    pub fn make(&self, id: &Id) -> String {
        self.make_at(id, None)
    }

    /// **The placeholder for connection `id`, its access token running out
    /// at `exp`** where a JWT-shaped one says so ([`jwt_placeholder`]); the
    /// other shapes don't.
    pub fn make_at(&self, id: &Id, exp: Option<u64>) -> String {
        match self {
            Shape::Jwt => jwt_placeholder(id.as_str(), exp),
            Shape::Plain => format!("{PLACEHOLDER}{id}"),
            Shape::Prefixed { prefix } => format!("{prefix}vilago-secret-{id}"),
            Shape::Base64url { len } => {
                let mut s = base64url(format!("{PLACEHOLDER}{id}").as_bytes());
                while s.len() < *len {
                    s.push('A');
                }
                s
            }
        }
    }

    /// **Whether `value` has this shape** -- what a tool checking the format
    /// would accept.
    pub fn fits(&self, value: &str) -> bool {
        match self {
            Shape::Plain => value
                .strip_prefix(PLACEHOLDER)
                .is_some_and(|r| !r.is_empty()),
            Shape::Prefixed { prefix } => value
                .strip_prefix(prefix.as_str())
                .is_some_and(|r| !r.is_empty()),
            Shape::Base64url { len } => {
                value.len() == *len
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            }
            Shape::Jwt => {
                let parts: Vec<&str> = value.split('.').collect();
                parts.len() == 3
                    && parts.iter().all(|p| {
                        !p.is_empty()
                            && p.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    })
            }
        }
    }

    /// Whether this shape can make a placeholder for `id` that fits it.
    pub fn check(&self, id: &Id) -> Result<()> {
        match self {
            Shape::Plain | Shape::Jwt => {}
            Shape::Prefixed { prefix } => {
                if prefix.is_empty()
                    || prefix.len() > PREFIX_MAX
                    || !prefix
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                {
                    bail!(
                        "{prefix:?} isn't a placeholder's prefix: letters, digits, _ . and -, \
                         at most {PREFIX_MAX}"
                    );
                }
            }
            Shape::Base64url { len } => {
                if !BASE64URL_LEN.contains(len) {
                    bail!(
                        "a base64url placeholder is {} to {} characters",
                        BASE64URL_LEN.start(),
                        BASE64URL_LEN.end()
                    );
                }
                // Six bits a character: one left over can't end a byte.
                if len % 4 == 1 {
                    bail!("no base64url is {len} characters long");
                }
                let needs = base64url(format!("{PLACEHOLDER}{id}").as_bytes()).len();
                if needs > *len {
                    bail!("a base64url placeholder for {id} needs at least {needs} characters");
                }
            }
        }
        if !self.fits(&self.make(id)) {
            bail!("this shape's placeholder for {id} doesn't fit it");
        }
        Ok(())
    }
}

impl Placeholder {
    pub fn check(&self, id: &Id) -> Result<()> {
        for (i, e) in self.env.iter().enumerate() {
            check_env(e)?;
            if self.env[..i].contains(e) {
                bail!("{e} is named twice");
            }
        }
        self.shape.check(id)
    }
}

/// **Variables a connection can't set**, because the harness sets them
/// (`command_env`, and step 3's proxy and CA), or because they change how
/// every program in the sandbox loads.
const HARNESS_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PWD",
    "TMPDIR",
    "TERM",
    "LANG",
    "TZ",
    "IFS",
    "ENV",
    "BASH_ENV",
    "PROMPT_COMMAND",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "NODE_EXTRA_CA_CERTS",
    "NODE_USE_ENV_PROXY",
    "NODE_OPTIONS",
    "AWS_CA_BUNDLE",
    // **AWS's config files, the harness's** (step 18c, profiles).
    "AWS_CONFIG_FILE",
    "AWS_SHARED_CREDENTIALS_FILE",
    "AWS_PROFILE",
    "AWS_SDK_LOAD_CONFIG",
    "DENO_CERT",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PERL5OPT",
    "RUBYOPT",
    "JAVA_TOOL_OPTIONS",
];
/// Whole families of [`HARNESS_ENV`]: git's own (`GIT_CONFIG_*`, the
/// author, `GIT_SSL_CAINFO`, `GIT_SSH_COMMAND`), the loader's, the Rust
/// toolchain's, the browser's, the harness's.
const HARNESS_ENV_PREFIXES: &[&str] = &[
    "GIT_",
    "LD_",
    "DYLD_",
    "LC_",
    "XDG_",
    "CARGO_",
    "RUSTUP_",
    "MISE_",
    "SSH_",
    "AGENT_BROWSER_",
    "VILAGO_",
];

/// An environment variable a placeholder may go in: upper case, and not
/// the harness's.
fn check_env(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name.starts_with(|c: char| c.is_ascii_uppercase())
        || !name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        bail!(
            "{name:?} isn't a variable a placeholder can go in: upper-case letters, digits \
             and _, starting with a letter"
        );
    }
    // `*_PROXY` too: `HTTPS_PROXY`, `NO_PROXY`, `ALL_PROXY`.
    if HARNESS_ENV.contains(&name)
        || HARNESS_ENV_PREFIXES.iter().any(|p| name.starts_with(p))
        || name.ends_with("_PROXY")
    {
        bail!("{name} is the harness's to set, not a connection's");
    }
    Ok(())
}

/// Unpadded base64url (RFC 4648 §5).
fn base64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(c.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(c.get(2).copied().unwrap_or(0));
        for i in 0..=c.len() {
            s.push(A[(n >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Which turns may use one
// ---------------------------------------------------------------------------

/// **Who started a turn**, as the harness resolved it from the key that
/// signed the message, never as a model says: `vilago_tools::Requester`
/// cut down to what [`may_use`] reads -- `Owner`, `Other`, `System`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartedBy {
    /// The agent's own person.
    TheirPerson,
    /// Another person, their agent, or a stranger.
    SomebodyElse,
    /// No person: a schedule firing, a wake, an app action.
    Nobody,
}

/// **Where a turn is**, read from its conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The agent's one-to-one with its own person.
    TheirOneToOne,
    /// A group, and whether a visitor is in it (#971 R3).
    Group { visitor: bool },
    /// Any other one-to-one: with another person, or another agent.
    AnotherOneToOne,
}

/// **A turn, as far as a connection is concerned.**
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    pub agent: InstanceKey,
    pub started_by: StartedBy,
    pub envoy: bool,
    pub place: Place,
    /// **Nobody present asked for it** (question 8): a job its person set,
    /// or work one handed on (`ToolCtx::unattended`, #915). Their
    /// connections only in their one-to-one, and every change asks.
    pub unattended: bool,
}

impl Turn {
    /// The turn `agent` takes in `conv`, started by `started_by`, from the
    /// registry: whether it is an envoy, and whether `conv` is its
    /// one-to-one with its own person ([`Humans::is_own_one_to_one`]).
    /// `visitor`: whether one is in the group, as `ToolCtx::visitor_here`
    /// answers.
    pub fn of(
        humans: &Humans,
        agent: &InstanceKey,
        started_by: StartedBy,
        conv: &ConvId,
        visitor: bool,
    ) -> Turn {
        let place = if humans.is_own_one_to_one(conv, agent) {
            Place::TheirOneToOne
        } else if conv.group().is_some() {
            Place::Group { visitor }
        } else {
            Place::AnotherOneToOne
        };
        Turn {
            agent: agent.clone(),
            started_by,
            envoy: humans.is_envoy(agent),
            place,
            unattended: false,
        }
    }

    /// The same turn, `unattended` if nobody present asked for it.
    pub fn unattended(self, unattended: bool) -> Turn {
        Turn { unattended, ..self }
    }
}

/// **Why a turn may not use a connection.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    /// The agent is another person's.
    AnotherPersons,
    /// The agent is an envoy, whoever asked (#971 PR 3a).
    Envoy,
    /// Somebody other than its person started the turn.
    SomebodyElsesTurn,
    /// Nobody started it: a schedule, a wake.
    NobodysTurn,
    /// A group, and the connection isn't switched on for groups.
    Group,
    /// A group with a visitor in it, where the person's reach stops.
    Visitor,
    /// A one-to-one that isn't the agent's with its person.
    NotTheirOneToOne,
    /// Nobody present asked for the turn -- a job its person set -- and it
    /// isn't in their one-to-one (question 8), even where the switch for
    /// groups is on.
    Unattended,
    /// **Its person didn't choose this agent to use it** (#1708): the
    /// connection names which of their agents may, and not this one.
    NotChosen,
}

impl Denied {
    /// **Why, in words for the agent it refuses** (#1748): `person` is the
    /// connection's person, `connection` its name, and `agent` the agent's,
    /// as Setup's switch names it. One sentence for each reason, so a new
    /// reason must get its own. Another person's connection is never named.
    pub fn said(&self, person: &str, connection: &str, agent: &str) -> String {
        match self {
            Denied::AnotherPersons => {
                "That connection is another person's, and no turn of yours may use it.".into()
            }
            Denied::Envoy => {
                format!("An envoy doesn't use {person}'s connections, so {connection} isn't for this turn.")
            }
            Denied::SomebodyElsesTurn => format!(
                "{connection} is used only on {person}'s own requests, and somebody else started \
                 this turn."
            ),
            Denied::NobodysTurn => format!(
                "{connection} is used only on {person}'s own requests, and nobody started this \
                 turn: a schedule or a wake did."
            ),
            Denied::Group => format!(
                "{connection} is off in groups. {person} can switch it on on {connection}'s page \
                 in Setup."
            ),
            Denied::Visitor => {
                format!(
                    "{connection} isn't used where a visitor reads, and there's one in this group."
                )
            }
            Denied::NotTheirOneToOne => format!(
                "{connection} is used only in your one-to-one with {person}, and this isn't it."
            ),
            Denied::Unattended => format!(
                "A job of {person}'s uses {connection} only in your one-to-one with them, and \
                 this isn't it."
            ),
            Denied::NotChosen => format!(
                "{person} hasn't allowed you on {connection}'s page in Setup (the switch \
                 '{agent} may use it' is off). Ask {person} to turn it on."
            ),
        }
    }
}

/// **Whether `turn` may use `d`, a connection of `person`'s** (questions 3
/// and 7): only on its person's own turns, and only in their one-to-ones
/// unless the connection is switched on for groups.
///
/// **Its person's own turn** is `command_env`'s rule for the GitHub token
/// (`prompt.rs`, #971 PR 3a): one of their agents, never an envoy, and a
/// turn they started -- never one somebody else did, and never one nobody
/// did, as a schedule's is. The same turns, so a person meets one rule.
///
/// **In a group, the data lands in the group,** even on the person's own
/// turn, so a connection is off there until they switch it on. Even then,
/// not with a visitor in the group: their reach stops where a visitor reads
/// the answer (Yuki, 2026-10-23, #971 R3), as mail's and the shell's do.
pub fn may_use(person: &HumanId, d: &Description, turn: &Turn) -> Result<(), Denied> {
    may_use_where(person, d.groups, turn)
}

/// **[`may_use`], and the connection's own list of agents** (#1708): only
/// the agents its person chose, where it names them ([`chosen`]). What a
/// turn's connections are picked by.
pub fn may_use_connection(person: &HumanId, c: &Connection, turn: &Turn) -> Result<(), Denied> {
    may_use(person, &c.description, turn)?;
    chosen(c.agents.as_deref(), turn)
}

/// **Whether `turn`'s agent is on a connection's list of agents** (#1708):
/// `None`, no list, is every agent of its person's, as before there were
/// lists.
pub fn chosen(agents: Option<&[String]>, turn: &Turn) -> Result<(), Denied> {
    match agents {
        Some(list) if !list.contains(&turn.agent.agent.0) => Err(Denied::NotChosen),
        _ => Ok(()),
    }
}

/// **The agents the connection in `dir` names** (#1708): `None` where it
/// names none, which is every one of them. A list that can't be read names
/// nobody, so a damaged file lets no agent in rather than every one.
pub(crate) fn agents_in(dir: &Path) -> Option<Vec<String>> {
    match std::fs::read(dir.join(AGENTS)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(Vec::new()),
        Ok(b) => Some(serde_json::from_slice::<Vec<String>>(&b).unwrap_or_default()),
    }
}

/// **Name which of its person's agents may use the connection in `dir`**
/// (#1708), or `None` for every one of them, which takes the list away.
/// The caller holds the connection's lock.
pub(crate) fn write_agents_in(dir: &Path, agents: Option<&[String]>) -> Result<()> {
    match agents {
        None => remove_if_there(&dir.join(AGENTS)),
        Some(a) => crate::atomic::replace(&dir.join(AGENTS), &serde_json::to_vec(a)?, Some(0o600)),
    }
}

/// **Which of its person's agents may use connection `id`** ([`agents_in`]).
pub fn agents_of(capabilities_config: &Path, id: &Id) -> Option<Vec<String>> {
    agents_in(&root(capabilities_config).join(id.as_str()))
}

/// **Name which of its person's agents may use connection `id`** (#1708),
/// under the connection's [`lock`]; `None` is every one of them.
pub fn set_agents(capabilities_config: &Path, id: &Id, agents: Option<&[String]>) -> Result<()> {
    let dir = root(capabilities_config).join(id.as_str());
    if !dir.is_dir() {
        bail!("{id} isn't connected");
    }
    let _locked = lock(capabilities_config, id)?;
    write_agents_in(&dir, agents)
}

/// **Take `agent` off every connection's list of agents** (#2214), as its
/// person removes it: the connections here and the SSH ones. **A list stays
/// a list**: one that held only this agent is empty and names nobody, never
/// absent, which would be every agent. Connections with no list, or without
/// this agent on it, are untouched. How many lists changed.
pub fn forget_agent(capabilities_config: &Path, agent: &str) -> usize {
    let mut changed = 0;
    let roots: [(PathBuf, bool); 2] = [
        (root(capabilities_config), false),
        (ssh::root(capabilities_config), true),
    ];
    for (root, is_ssh) in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for e in entries.flatten() {
            let dir = e.path();
            if !dir.is_dir() {
                continue;
            }
            let Some(list) = agents_in(&dir) else {
                continue;
            };
            if !list.iter().any(|a| a == agent) {
                continue;
            }
            let rest: Vec<String> = list.into_iter().filter(|a| a != agent).collect();
            let locked = if is_ssh {
                crate::atomic::Locked::take(&root)
            } else {
                crate::atomic::Locked::take(&dir)
            };
            let Ok(_locked) = locked else {
                continue;
            };
            if write_agents_in(&dir, Some(&rest)).is_ok() {
                changed += 1;
            }
        }
    }
    changed
}

/// **[`may_use`], for a connection that isn't a [`Description`]**: an SSH
/// connection ([`ssh`]), whose switch for groups is `groups`.
pub fn may_use_where(person: &HumanId, groups: bool, turn: &Turn) -> Result<(), Denied> {
    if turn.agent.human != *person {
        return Err(Denied::AnotherPersons);
    }
    if turn.envoy {
        return Err(Denied::Envoy);
    }
    match turn.started_by {
        StartedBy::TheirPerson => {}
        StartedBy::SomebodyElse => return Err(Denied::SomebodyElsesTurn),
        StartedBy::Nobody => return Err(Denied::NobodysTurn),
    }
    // **A job of their own, only in their one-to-one** (question 8): in a
    // group, others write what it reads and see what it says, and nobody is
    // there to catch it.
    if turn.unattended && turn.place != Place::TheirOneToOne {
        return Err(Denied::Unattended);
    }
    match turn.place {
        Place::TheirOneToOne => Ok(()),
        Place::Group { .. } if !groups => Err(Denied::Group),
        Place::Group { visitor: true } => Err(Denied::Visitor),
        Place::Group { visitor: false } => Ok(()),
        Place::AnotherOneToOne => Err(Denied::NotTheirOneToOne),
    }
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

/// **A linked connection**: its description, its secret and when it was
/// first linked. `{:?}` shows the secret as `Secret(redacted)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    pub description: Description,
    pub secret: Secret,
    /// Unix seconds.
    pub linked_at: u64,
    /// **Which of its person's agents may use it** (#1708), by agent id,
    /// from its `agents.json` ([`agents_in`]): `None` is every one of them.
    pub agents: Option<Vec<String>>,
}

impl Connection {
    pub fn placeholder(&self) -> String {
        self.description.placeholder()
    }
}

/// **What [`load`] found**: the connections, by id, and the directories it
/// left alone with why, for the log. Never a secret in either.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    pub connections: Vec<Connection>,
    pub skipped: Vec<Skipped>,
}

/// A directory [`load`] left alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub dir: String,
    pub why: String,
}

/// **Where a person's connections are**: [`FOLDER`] in their capabilities
/// config, the directory `Config::capabilities_config_dir` names.
pub fn root(capabilities_config: &Path) -> PathBuf {
    capabilities_config.join(FOLDER)
}

/// **Whether `secret` can be kept and sent**: not empty, at most
/// [`SECRET_MAX`], and plain ASCII with no control characters or spaces at
/// either end. A line break in a key would end a header and start another,
/// so it's refused here rather than trusted to every sender. **Nothing
/// that looks like a placeholder** either: the way out refuses a turn's
/// whole grant when a secret holds one (j2's N2 on #1358).
///
/// **What is wrong is said, never the value**, in any error from here.
pub fn check_secret(secret: &Secret) -> Result<()> {
    let s = secret.expose();
    if s.is_empty() {
        bail!("the key is empty");
    }
    if s.len() > SECRET_MAX {
        bail!("the key is longer than {SECRET_MAX} bytes");
    }
    if s.bytes().any(|b| b.is_ascii_control()) {
        bail!("the key has a line break or another control character in it");
    }
    if !s.is_ascii() {
        bail!("the key has a character in it that isn't plain ASCII");
    }
    if s.trim() != s {
        bail!("the key has spaces at one end");
    }
    if s.contains("vilago-secret") {
        bail!(
            "the key has vilago-secret in it, as a placeholder does: paste the key itself, \
             not what an agent sees"
        );
    }
    Ok(())
}

/// **Connection `id`'s own lock**, held by every writer of its directory:
/// [`link`], [`redescribe`] and [`unlink`] here, [`grant::link`], and a
/// refresh ([`grant::hold`]) from its read, through its exchange, to its
/// write. So a key pasted, rules saved or Disconnect waits for a refresh
/// under way, and a refresh waits for them.
///
/// **Taken before the person's lock, never after** (j2 on #1373), so no two
/// writers each wait for the other. **And never twice on one thread:**
/// `flock` holds per open, so a second take waits for the first for ever.
/// Whoever holds it links with [`link_holding`], not [`link`].
///
/// Its sidecar is in [`root`], beside the directory, so Disconnect's
/// removing the directory leaves it. [`root`] must be there already.
fn lock(capabilities_config: &Path, id: &Id) -> Result<crate::atomic::Locked> {
    crate::atomic::Locked::take(&root(capabilities_config).join(id.as_str()))
}

/// **Link a connection, or give a linked one a new description or key**,
/// in the person's capabilities config, under its [`lock`].
///
/// **A key linked here is one the person pasted,** so a grant beside it is
/// dropped before it's written, and no refresh writes over it later (j2 on
/// #1373). A connection signed in with OAuth is linked by [`grant::link`],
/// which keeps the grant it has just written.
///
/// Refused: a description [`Description::check`] refuses, a secret
/// [`check_secret`] or its [`Description::takes`] does, or one whose
/// placeholder or variables another of the person's connections has.
pub fn link(
    capabilities_config: &Path,
    d: &Description,
    secret: &Secret,
    now: u64,
) -> Result<Connection> {
    d.check()?;
    d.check_filled()?;
    check_secret(secret)?;
    d.takes(secret)?;
    private_dir(&root(capabilities_config))?;
    let _mine = lock(capabilities_config, &d.id)?;
    link_holding(capabilities_config, d, secret, now, Key::Pasted)
}

/// **What [`link_holding`] keeps as a connection's secret.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    /// A key the person pasted: a grant beside it is dropped first.
    Pasted,
    /// The access token of the grant [`grant::link`] has just written.
    Granted,
}

/// **[`link`], for whoever holds connection `d.id`'s [`lock`] already**,
/// once `d` and `secret` have passed [`link`]'s checks. Under the person's
/// lock too, so two links can't both pass the check that their
/// placeholders differ.
///
/// The description and `linked-at` go first and the secret last, each
/// written whole (`atomic::replace`), 0600, in a 0700 directory: until the
/// secret is there, the connection isn't linked. Linking again keeps its
/// first `linked-at`. **A pasted key's grant goes just before the key:** a
/// crash between leaves the old access token with no grant, which runs out
/// unrefreshed until the key is pasted again. The other order could leave
/// a refresh to write over the key.
fn link_holding(
    capabilities_config: &Path,
    d: &Description,
    secret: &Secret,
    now: u64,
    key: Key,
) -> Result<Connection> {
    let root = root(capabilities_config);
    private_dir(&root)?;
    let _one_at_a_time = crate::atomic::Locked::take(&root)?;
    let others: Vec<Connection> = load(capabilities_config)
        .connections
        .into_iter()
        .filter(|c| c.description.id != d.id)
        .collect();
    clashes(d, &others)?;
    let dir = root.join(d.id.as_str());
    private_dir(&dir)?;
    let json = serde_json::to_vec_pretty(d).context("writing a description")?;
    crate::atomic::replace(&dir.join(DESCRIPTION), &json, Some(0o600))?;
    let linked_at = match read_linked_at(&dir) {
        Some(t) => t,
        None => {
            crate::atomic::replace(
                &dir.join(LINKED_AT),
                now.to_string().as_bytes(),
                Some(0o600),
            )?;
            now
        }
    };
    if key == Key::Pasted {
        remove_if_there(&dir.join(grant::GRANT))?;
    }
    crate::atomic::replace(&dir.join(SECRET), secret.expose().as_bytes(), Some(0o600))?;
    Ok(Connection {
        description: d.clone(),
        secret: secret.clone(),
        linked_at,
        agents: agents_in(&dir),
    })
}

/// **Give linked connection `id` a new description, keeping its key**, as
/// Setup's Change rules does. `change` is handed the description as it is
/// now, read under the connection's [`lock`], and answers the one to keep,
/// or why not, in words the person reads.
///
/// **The secret isn't written,** nor anything else beside the description:
/// a key read before a refresh can't then put back the access token the
/// refresh replaced, and a grant stays (j2 on #1373).
///
/// Refused as [`link`] refuses: a description [`Description::check`]
/// refuses, one the key can't go in, or one whose placeholder or variables
/// another of the person's connections has. And one with another id.
///
/// **A directory [`load`] skips isn't connected here either**, half linked
/// or another build's: said as for one that's gone, since why it was
/// skipped names the harness's paths, and the person reads this (j2 on
/// #1394).
pub fn redescribe(
    capabilities_config: &Path,
    id: &Id,
    change: impl FnOnce(&Description) -> Result<Description>,
) -> Result<Connection> {
    let root = root(capabilities_config);
    let dir = root.join(id.as_str());
    let not_connected = || anyhow::anyhow!("that connection isn't connected");
    let linked = || std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir());
    if !linked() {
        return Err(not_connected());
    }
    let _mine = lock(capabilities_config, id)?;
    // Disconnected while this waited for the lock.
    if !linked() {
        return Err(not_connected());
    }
    let c = read_one(&dir, id.as_str()).map_err(|_| not_connected())?;
    let d = change(&c.description)?;
    if d.id != *id {
        bail!("a connection's id doesn't change");
    }
    d.check()?;
    d.check_filled()?;
    d.takes(&c.secret)
        .context("its key can't go where the new description says")?;
    let _one_at_a_time = crate::atomic::Locked::take(&root)?;
    let others: Vec<Connection> = load(capabilities_config)
        .connections
        .into_iter()
        .filter(|o| o.description.id != *id)
        .collect();
    clashes(&d, &others)?;
    let json = serde_json::to_vec_pretty(&d).context("writing a description")?;
    crate::atomic::replace(&dir.join(DESCRIPTION), &json, Some(0o600))?;
    Ok(Connection {
        description: d,
        ..c
    })
}

/// Remove the file at `path`, if there's one.
fn remove_if_there(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// **Every connection a person has linked**, by id. Never an error: a
/// directory this build can't read -- half written, an older or newer
/// build's, or clashing with one before it -- is skipped and said in
/// [`Loaded::skipped`], and the rest still load. No folder yet is no
/// connections.
pub fn load(capabilities_config: &Path) -> Loaded {
    let mut found: Vec<Connection> = Vec::new();
    let mut skipped: Vec<Skipped> = Vec::new();
    let entries = std::fs::read_dir(root(capabilities_config))
        .into_iter()
        .flatten()
        .flatten();
    for e in entries {
        // Not through a link, and not a file: the lock's sidecar, a temp.
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = e.file_name().to_string_lossy().into_owned();
        if dir.starts_with('.') {
            continue;
        }
        match read_one(&e.path(), &dir) {
            Ok(c) => found.push(c),
            Err(why) => skipped.push(Skipped {
                dir,
                why: format!("{why:#}"),
            }),
        }
    }
    found.sort_by(|a, b| a.description.id.cmp(&b.description.id));
    let mut connections: Vec<Connection> = Vec::new();
    for c in found {
        match clashes(&c.description, &connections) {
            Ok(()) => connections.push(c),
            Err(why) => skipped.push(Skipped {
                dir: c.description.id.to_string(),
                why: format!("{why:#}"),
            }),
        }
    }
    skipped.sort_by(|a, b| a.dir.cmp(&b.dir));
    Loaded {
        connections,
        skipped,
    }
}

/// **What [`unlink`] forgot**, read under its lock just before: the
/// connection and its grant as they were last written. A refresh that was
/// under way has finished by then, so these are the tokens that live, for
/// Disconnect to revoke (step 8c; j2's N1 on #1416). `None` for one that
/// couldn't be read.
pub struct Forgotten {
    pub connection: Option<Connection>,
    pub grant: Option<grant::Grant>,
}

/// **Forget connection `id`**, under its [`lock`], so a refresh under way
/// finishes first and none starts after: what it was read first, then its
/// secret, so a crash between leaves leftovers [`load`] skips rather than a
/// connection still linked, then its directory, its grant with it. `None`
/// when there was none.
pub fn unlink(capabilities_config: &Path, id: &Id) -> Result<Option<Forgotten>> {
    let root = root(capabilities_config);
    let dir = root.join(id.as_str());
    if std::fs::symlink_metadata(&dir).is_err() {
        return Ok(None);
    }
    let _mine = lock(capabilities_config, id)?;
    // Disconnected by another while this waited for the lock.
    if std::fs::symlink_metadata(&dir).is_err() {
        return Ok(None);
    }
    let forgotten = Forgotten {
        connection: read_one(&dir, id.as_str()).ok(),
        grant: grant::peek(capabilities_config, id)
            .ok()
            .flatten()
            .map(|(_, g)| g),
    };
    let _one_at_a_time = crate::atomic::Locked::take(&root)?;
    match std::fs::remove_file(dir.join(SECRET)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("removing {}", dir.display())),
    }
    std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))?;
    Ok(Some(forgotten))
}

/// One connection's directory, or why it isn't one this build reads. **The
/// secret is read last and only checked**, so no error from here can hold
/// it.
fn read_one(dir: &Path, name: &str) -> Result<Connection> {
    let text = read_bounded(&dir.join(DESCRIPTION), DESCRIPTION_MAX)
        .context("no description this build reads")?;
    let d: Description = serde_json::from_str(&text)
        .context("a description this build doesn't read: an older or newer build's")?;
    d.check().context("a description this build won't use")?;
    if d.id.as_str() != name {
        bail!("its description is {}'s, in another's directory", d.id);
    }
    let raw = read_bounded(&dir.join(SECRET), SECRET_MAX as u64 + 2)
        .context("no secret: not linked, or not finished linking")?;
    // A key written by an editor ends in a newline (`secrets::find`).
    let secret = Secret::from(raw.trim_end_matches(['\n', '\r']));
    check_secret(&secret).context("its secret isn't one the harness can send")?;
    d.takes(&secret)
        .context("its secret can't go where its description says")?;
    Ok(Connection {
        description: d,
        secret,
        linked_at: read_linked_at(dir).unwrap_or(0),
        agents: agents_in(dir),
    })
}

/// **A turn's connections that sign with AWS's keys, as AWS's config files**
/// (step 18c, profiles): `config`, for `AWS_CONFIG_FILE`, and
/// `credentials`, for `AWS_SHARED_CREDENTIALS_FILE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwsProfiles {
    pub config: String,
    pub credentials: String,
    /// Each profile's name: its connection's id.
    pub names: Vec<String>,
}

/// **A profile for each connection that signs with AWS's keys** (step 18c,
/// profiles), so two can be used at once, as `aws --profile cloudflare-r2`:
/// named by its connection's id, its access key id as it is, `secret` --
/// its placeholder -- for its secret access key, its region, and its
/// address under `services` where it has one (`AWS_ENDPOINT_URL_S3` is
/// S3's). Nothing in them is a secret. **One whose values a config file
/// can't hold as they are** -- a space, `#`, `;`, `[` or `]` -- is left out;
/// `None` when none is left.
pub fn aws_profiles(signing: &[(&Description, &str)]) -> Option<AwsProfiles> {
    let safe = |v: &str| {
        !v.is_empty()
            && v.bytes()
                .all(|b| b.is_ascii_graphic() && !b"#;[]".contains(&b))
    };
    let mut config = String::from(
        "# AWS's config, written by vilago for this turn and taken away when it ends.\n\
         # A profile for each of your person's connections that sign with AWS's keys:\n\
         # use one with --profile <name> or AWS_PROFILE=<name>. Each secret is a\n\
         # placeholder; the way out signs each request again with the real key.\n",
    );
    let mut credentials = String::from(
        "# AWS's credentials, written by vilago for this turn: placeholders, never\n\
         # the real keys. Profiles and their regions are in AWS_CONFIG_FILE.\n",
    );
    let mut names = Vec::new();
    for (d, secret) in signing {
        let name = d.id.as_str();
        let Some(key_id) = d.asks.value.as_ref().and_then(|a| a.value.as_deref()) else {
            continue;
        };
        let region = d.asks.region_now();
        // `AWS_ENDPOINT_URL` for every service, `AWS_ENDPOINT_URL_<ID>` for
        // one, as AWS names them: its id in lower case under `services`.
        let endpoints: Vec<(Option<String>, String)> = d
            .values_env()
            .into_iter()
            .filter_map(|(k, v)| {
                let rest = k.strip_prefix("AWS_ENDPOINT_URL")?;
                match rest.strip_prefix('_') {
                    None if rest.is_empty() => Some((None, v)),
                    Some(svc) if !svc.is_empty() => Some((Some(svc.to_ascii_lowercase()), v)),
                    _ => None,
                }
            })
            .collect();
        let all_safe = safe(key_id)
            && safe(secret)
            && region.is_none_or(safe)
            && endpoints
                .iter()
                .all(|(s, v)| safe(v) && s.as_deref().is_none_or(safe));
        if !all_safe {
            continue;
        }
        credentials += &format!(
            "\n[{name}]\naws_access_key_id = {key_id}\naws_secret_access_key = {secret}\n"
        );
        config += &format!("\n[profile {name}]\n");
        if let Some(r) = region {
            config += &format!("region = {r}\n");
        }
        for (_, url) in endpoints.iter().filter(|(s, _)| s.is_none()) {
            config += &format!("endpoint_url = {url}\n");
        }
        let per_service: Vec<&(Option<String>, String)> =
            endpoints.iter().filter(|(s, _)| s.is_some()).collect();
        if !per_service.is_empty() {
            config += &format!("services = {name}\n\n[services {name}]\n");
            for (svc, url) in per_service {
                config += &format!(
                    "{} =\n  endpoint_url = {url}\n",
                    svc.as_deref().unwrap_or("")
                );
            }
        }
        names.push(name.to_string());
    }
    (!names.is_empty()).then_some(AwsProfiles {
        config,
        credentials,
        names,
    })
}

/// **Whether `d` shares a placeholder or a variable with one of `others`**,
/// or has a placeholder standing whole inside one of theirs, or theirs
/// inside its own: any would leave the way out, or a tool, unable to tell
/// them apart.
fn clashes(d: &Description, others: &[Connection]) -> Result<()> {
    let mine = d.placeholder();
    for o in others {
        let theirs = &o.description;
        let their = theirs.placeholder();
        if their == mine {
            bail!("{} has the same placeholder as {}", d.name, theirs.name);
        }
        if stands_inside(&their, &mine) {
            bail!(
                "{}'s placeholder stands inside {}'s, so the way out couldn't tell them apart",
                d.name,
                theirs.name
            );
        }
        if stands_inside(&mine, &their) {
            bail!(
                "{}'s placeholder stands inside {}'s, so the way out couldn't tell them apart",
                theirs.name,
                d.name
            );
        }
        // **Two that sign with AWS's keys share AWS's variables** (step
        // 18c, profiles): a turn gets them from the only one it may use,
        // and otherwise a profile for each ([`aws_profiles`]). Never one
        // key twice: the way out finds a key by its id.
        if d.engine == Engine::SigV4 && theirs.engine == Engine::SigV4 {
            let id = |x: &Description| x.asks.value.as_ref().and_then(|a| a.value.clone());
            if id(d).is_some() && id(d) == id(theirs) {
                bail!(
                    "{} has the same access key id as {}: each connection signs with a key of \
                     its own",
                    d.name,
                    theirs.name
                );
            }
            continue;
        }
        // **Every variable it sets**, its placeholder's and what its person
        // filled in, is its own.
        let theirs_set = theirs.variables();
        if let Some(e) = d.variables().into_iter().find(|e| theirs_set.contains(e)) {
            bail!("{e} is already {}'s", theirs.name);
        }
    }
    Ok(())
}

/// **Whether `inner` stands whole somewhere in `outer`**, as the way out
/// (#1357) finds a placeholder: with no ASCII letter, digit, `_` or `-`
/// either side. Every place it starts is tried, overlapping ones too.
fn stands_inside(outer: &str, inner: &str) -> bool {
    let token =
        |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if inner.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(i) = outer[from..].find(inner) {
        let at = from + i;
        if !token(outer[..at].chars().next_back())
            && !token(outer[at + inner.len()..].chars().next())
        {
            return true;
        }
        from = at + outer[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// A file of at most `max` bytes, not through a link.
fn read_bounded(path: &Path, max: u64) -> Result<String> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let meta = f
        .metadata()
        .with_context(|| format!("reading {}", path.display()))?;
    if !meta.is_file() {
        bail!("{} isn't a file", path.display());
    }
    if meta.len() > max {
        bail!("{} is longer than {max} bytes", path.display());
    }
    let mut s = String::new();
    f.take(max)
        .read_to_string(&mut s)
        .with_context(|| format!("reading {}", path.display()))?;
    Ok(s)
}

/// **Whether every change through `d` moves money** (#2039, D7, D8): a money
/// service's -- the catalog's Stripe, a connection by hand on a money
/// service's hosts, or on a payment service the catalog has no entry for
/// yet ([`catalog::MONEY_DOMAINS`]: PayPal, Wise, Square, Plaid, Braintree,
/// Adyen, Mollie, GoCardless, Coinbase, Checkout.com). Anything
/// else made by hand or unknown changes freely, as any connection.
pub fn moves_all_money(d: &Description) -> bool {
    use catalog::Category;
    if d.origin == Origin::Catalog {
        return catalog::find(d.id.as_str()).is_some_and(|e| e.category == Category::Money);
    }
    catalog::entries_on_its_hosts(d)
        .iter()
        .any(|e| e.category == Category::Money)
        || d.hosts_now()
            .iter()
            .any(|h| catalog::on_a_money_domain(h.as_str()))
}

/// **Whether anything at `d`'s service moves money** (j2's 6 on #2054): a
/// money service's ([`moves_all_money`]); one with money routes, its own
/// entry's or those of the entries on its hosts ([`money_for`]); or an MCP
/// server on the site of a catalog entry that has either, which its own
/// host serves none of: `mcp.supabase.com` is Supabase's, whose API makes
/// billed projects. The way out can't see a remote server's own calls, so
/// its tools that may change are asked about, once.
pub fn service_moves_money(d: &Description) -> bool {
    use catalog::Category;
    if moves_all_money(d) || !money_for(d).is_empty() {
        return true;
    }
    if !matches!(d.kind, Kind::RemoteMcp { .. } | Kind::LocalMcp { .. }) {
        return false;
    }
    let mut sites: Vec<String> = d
        .hosts_now()
        .iter()
        .map(|h| catalog::site_of(h.as_str()))
        .collect();
    if let Kind::RemoteMcp { url } = &d.kind {
        if let Some(h) = url
            .split("://")
            .nth(1)
            .and_then(|r| r.split(['/', ':']).next())
        {
            sites.push(catalog::site_of(h));
        }
    }
    catalog::entries().into_iter().any(|e| {
        (!e.money.is_empty() || e.category == Category::Money)
            && e.description
                .hosts
                .iter()
                .any(|h| sites.contains(&catalog::site_of(h.as_str())))
    })
}

/// **The calls that move money at `d`'s service** (#1950): its own catalog
/// entry's [`catalog::Entry::money`], or, for one by hand or drafted, those of
/// the entries whose hosts it reaches. No "Always allow" covers one.
pub fn money_for(d: &Description) -> Vec<String> {
    if d.origin == Origin::Catalog {
        return catalog::find(d.id.as_str())
            .map(|e| e.money)
            .unwrap_or_default();
    }
    catalog::entries_on_its_hosts(d)
        .into_iter()
        .flat_map(|e| e.money)
        .collect()
}

/// **The calls that store a secret in `d`'s service** (#1947 PR 2): its own
/// catalog entry's, or, for one by hand or drafted, those of the entries whose
/// hosts it reaches, as `kept_from_agents` finds them. None for an MCP
/// server's, which holds no key a store could name.
pub fn stores_for(d: &Description) -> Vec<catalog::SecretStore> {
    if matches!(d.kind, Kind::RemoteMcp { .. } | Kind::LocalMcp { .. }) {
        return Vec::new();
    }
    if d.origin == Origin::Catalog {
        return catalog::find(d.id.as_str())
            .map(|e| e.stores)
            .unwrap_or_default();
    }
    catalog::entries_on_its_hosts(d)
        .into_iter()
        .flat_map(|e| e.stores)
        .collect()
}

/// **Whether `d`'s key may be stored in another service** (#1947 PR 2): its
/// catalog entry says so ([`catalog::Entry::hand_in`]), as does that of each
/// entry whose hosts a connection by hand reaches. Not Stripe's, nor
/// GitLab's. An MCP server holds none.
pub fn may_be_stored(d: &Description) -> bool {
    if matches!(d.kind, Kind::RemoteMcp { .. } | Kind::LocalMcp { .. }) {
        return false;
    }
    // **Fails closed** (#1947 PR 2; j2's review, fix 3): what no list names
    // isn't storable, and **this build's own entry says no for the list in
    // use too**: a signed list that leaves Stripe out can't make its key, or
    // a copy by hand on its hosts, storable.
    let shipped = catalog::built_in();
    if d.origin == Origin::Catalog {
        let id = d.id.as_str();
        return match (
            catalog::find(id),
            shipped.iter().find(|e| e.id().as_str() == id),
        ) {
            (Some(now), Some(built)) => now.hand_in && built.hand_in,
            (Some(now), None) => now.hand_in,
            _ => false,
        };
    }
    let named: Vec<catalog::Entry> = catalog::entries_on_its_hosts(d)
        .into_iter()
        .chain(catalog::built_in_entries_on_its_hosts(d))
        .collect();
    !named.is_empty() && named.iter().all(|e| e.hand_in)
}

/// **Take back every key that was handed to an agent** (#1947; Yuki, 23 Nov:
/// "agents never hold a key"), once, at boot. Each connection's `handed.json`
/// listed the agents that got the real key on their person's own turns, in
/// place of its placeholder. Nothing reads it now; this deletes every one,
/// in every connection's directory of `capabilities_config`, **whether or
/// not the connection still loads**, and says which connections and agents
/// it took back from, so their person can be told.
///
/// A file that can't be read as a list is deleted all the same, with no
/// agents named. The key was never copied anywhere else, so nothing else
/// needs rotating.
pub fn take_back_handed(capabilities_config: &Path) -> Vec<TakenBack> {
    let mut taken = Vec::new();
    let entries = std::fs::read_dir(root(capabilities_config))
        .into_iter()
        .flatten()
        .flatten();
    for e in entries {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = e.file_name().to_string_lossy().into_owned();
        let path = e.path().join(HANDED);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let agents: Vec<crate::AgentId> = serde_json::from_slice::<Vec<String>>(&bytes)
            .unwrap_or_default()
            .into_iter()
            .map(crate::AgentId)
            .collect();
        if let Err(why) = std::fs::remove_file(&path) {
            eprintln!(
                "vilago: could not take back the key handed from {}: {why}",
                path.display()
            );
            continue;
        }
        let name = read_one(&e.path(), &dir)
            .map(|c| c.description.name)
            .unwrap_or_else(|_| dir.clone());
        taken.push(TakenBack {
            id: dir,
            name,
            agents,
        });
    }
    taken.sort_by(|a, b| a.id.cmp(&b.id));
    taken
}

/// **A connection whose handed key [`take_back_handed`] took back** (#1947):
/// its directory name, what it's called, and the agents it was handed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakenBack {
    pub id: String,
    pub name: String,
    pub agents: Vec<crate::AgentId>,
}

/// **The catalog service whose rule keeps connection `id`'s key where it is,
/// never copied into another system** (step 8d; #1748; #1947), by its name: its own entry, for one from the
/// catalog; or, for one by hand or drafted, the entry whose hosts it
/// reaches (`catalog::entries_on_its_hosts`, as #1718 matches them).
/// `None` where none says no, as for a self-hosted GitLab.
///
/// Each entry that says no does so for a reason that doesn't depend on how
/// the key was pasted: its service's terms forbid sharing it (GitLab's), or
/// its person chose so (Stripe's; Yuki, 3 Nov).
pub fn kept_from_agents(capabilities_config: &Path, id: &Id) -> Option<String> {
    let dir = root(capabilities_config).join(id.as_str());
    match read_one(&dir, id.as_str()) {
        Ok(c) if c.description.origin != Origin::Catalog => {
            catalog::entries_on_its_hosts(&c.description)
                .into_iter()
                .find(|e| !e.hand_in)
                .map(|e| e.description.name)
        }
        _ => catalog::find(id.as_str())
            .filter(|e| !e.hand_in)
            .map(|e| e.description.name),
    }
}

/// **Note who connection `id`'s key signed in as**, as Setup's check found
/// it (`/login` on GitHub's `/user`), or forget it with `None`. The name is
/// the service's word: cut to one line of at most 100 characters.
pub fn set_account(capabilities_config: &Path, id: &Id, account: Option<&str>) -> Result<()> {
    let path = root(capabilities_config).join(id.as_str()).join(ACCOUNT);
    let shown: Option<String> = account
        .map(|a| {
            a.chars()
                .filter(|c| !c.is_control())
                .take(ACCOUNT_MAX)
                .collect()
        })
        .filter(|a: &String| !a.trim().is_empty());
    match shown {
        Some(a) => crate::atomic::replace(&path, a.trim().as_bytes(), Some(0o600)),
        None => match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("removing {}", path.display()))
            }
            _ => Ok(()),
        },
    }
}

/// Who connection `id`'s key signed in as, when [`set_account`] noted it.
pub fn account(capabilities_config: &Path, id: &Id) -> Option<String> {
    read_bounded(
        &root(capabilities_config).join(id.as_str()).join(ACCOUNT),
        ACCOUNT_MAX as u64 * 4,
    )
    .ok()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
}

fn read_linked_at(dir: &Path) -> Option<u64> {
    read_bounded(&dir.join(LINKED_AT), 32)
        .ok()
        .and_then(|s| s.trim().parse().ok())
}

/// A directory only the harness reads, as an account's is.
fn private_dir(p: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(p).with_context(|| format!("making {}", p.display()))?;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
        .with_context(|| format!("chmod 700 {}", p.display()))
}

#[cfg(test)]
mod agents_tests {
    use super::*;

    fn turn_of(agent: &str) -> Turn {
        Turn {
            agent: InstanceKey::new("yuki", agent),
            started_by: StartedBy::TheirPerson,
            envoy: false,
            place: Place::TheirOneToOne,
            unattended: false,
        }
    }

    /// **A connection's list of agents** (#1708): no list is every agent of
    /// its person's, as before; a list lets those on it alone, the rest
    /// `NotChosen`; an empty one, nobody. Written and read back from its
    /// directory, and taken away with `None`; a list that can't be read is
    /// nobody's.
    #[test]
    fn a_connections_list_lets_the_agents_on_it_alone() {
        let (j1, j2) = (turn_of("j1"), turn_of("j2"));
        assert_eq!(chosen(None, &j1), Ok(()));
        let only_j1 = vec!["j1".to_string()];
        assert_eq!(chosen(Some(&only_j1), &j1), Ok(()));
        assert_eq!(chosen(Some(&only_j1), &j2), Err(Denied::NotChosen));
        assert_eq!(chosen(Some(&[]), &j1), Err(Denied::NotChosen));
        let dir = crate::test_support::scratch("ponto-agents-list");
        assert_eq!(agents_in(&dir), None);
        write_agents_in(&dir, Some(&only_j1)).unwrap();
        assert_eq!(agents_in(&dir), Some(only_j1.clone()));
        write_agents_in(&dir, None).unwrap();
        assert_eq!(agents_in(&dir), None);
        std::fs::write(dir.join(AGENTS), b"not a list").unwrap();
        assert_eq!(agents_in(&dir), Some(vec![]), "nobody");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const KEY: &str = "ghp_do-not-print-me-0123456789";

    fn id(s: &str) -> Id {
        Id::parse(s).unwrap()
    }

    fn host(s: &str) -> Host {
        Host::parse(s).unwrap()
    }

    fn config() -> PathBuf {
        crate::test_support::scratch("ponto")
    }

    /// A catalog entry, with everything filled in.
    fn github() -> Description {
        Description {
            id: id("github"),
            name: "GitHub".into(),
            about: "Your repositories, issues and pull requests.".into(),
            kind: Kind::Cli {
                install: "aqua:cli/cli".into(),
            },
            engine: Engine::Token,
            hosts: vec![host("api.github.com"), host("github.com")],
            private_host: None,
            placement: Placement::Header {
                name: "Authorization".into(),
                template: "Bearer {}".into(),
            },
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
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            graphql: None,
            groups: false,
            revoke: Some(Revoke::Page("https://github.com/settings/tokens".into())),
            also: vec![],
            terms: Terms::Checked("Checked 2026-10-31: a token for your own use.".into()),
            origin: Origin::Catalog,
            asks: Default::default(),
        }
    }

    /// A hand-made one on the person's own network, with no public host.
    fn home_assistant() -> Description {
        Description {
            id: id("home-assistant"),
            name: "Home Assistant".into(),
            about: String::new(),
            kind: Kind::WebApi,
            engine: Engine::Token,
            hosts: vec![],
            private_host: Some(PrivateHost::parse("http://homeassistant.local:8123").unwrap()),
            placement: Placement::Header {
                name: "Authorization".into(),
                template: "Bearer {}".into(),
            },
            placeholder: Placeholder {
                env: vec!["HASS_TOKEN".into()],
                shape: Shape::Plain,
            },
            test: Some(TestRequest {
                host: None,
                path: "/api/".into(),
                query: None,
                name_at: None,
            }),
            rule: Rule::ReadOnly,
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            graphql: None,
            groups: true,
            revoke: None,
            also: vec![],
            terms: Terms::NotChecked,
            origin: Origin::ByHand,
            asks: Default::default(),
        }
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    // -- storage ------------------------------------------------------------

    #[test]
    fn a_connection_round_trips_through_its_directory() {
        let cfg = config();
        let gh = link(&cfg, &github(), &Secret::from(KEY), 1_000).unwrap();
        let ha = link(
            &cfg,
            &home_assistant(),
            &Secret::from("hass-long-lived"),
            2_000,
        )
        .unwrap();

        let loaded = load(&cfg);
        assert_eq!(loaded.skipped, vec![], "nothing left alone");
        assert_eq!(loaded.connections, vec![gh.clone(), ha], "by id");
        assert_eq!(loaded.connections[0].secret.expose(), KEY);
        assert_eq!(loaded.connections[0].linked_at, 1_000);

        let dir = root(&cfg).join("github");
        assert_eq!(mode(&root(&cfg)), 0o700);
        assert_eq!(mode(&dir), 0o700);
        for f in [DESCRIPTION, SECRET, LINKED_AT] {
            assert_eq!(mode(&dir.join(f)), 0o600, "{f}");
        }

        // A new key, later: the same connection, still first linked at 1000.
        let again = link(&cfg, &github(), &Secret::from("ghp_the-new-one"), 9_000).unwrap();
        assert_eq!(again.linked_at, 1_000);
        let reloaded = load(&cfg);
        assert_eq!(reloaded.connections.len(), 2);
        assert_eq!(reloaded.connections[0].secret.expose(), "ghp_the-new-one");
    }

    #[test]
    fn unlinking_forgets_it_and_nothing_else() {
        let cfg = config();
        link(&cfg, &github(), &Secret::from(KEY), 1).unwrap();
        link(&cfg, &home_assistant(), &Secret::from("hass"), 1).unwrap();
        let gone = unlink(&cfg, &id("github")).unwrap().expect("forgotten");
        // **What it forgot, read under its lock** (j2's N1 on #1416).
        assert_eq!(
            gone.connection.map(|c| c.description.id),
            Some(id("github"))
        );
        assert!(gone.grant.is_none(), "a pasted key has no grant");
        assert!(!root(&cfg).join("github").exists());
        assert!(
            unlink(&cfg, &id("github")).unwrap().is_none(),
            "already gone"
        );
        let left = load(&cfg);
        assert_eq!(left.connections.len(), 1);
        assert_eq!(left.connections[0].description.id, id("home-assistant"));
    }

    /// **Change rules writes the description alone** (j2 on #1373): the key
    /// stays as it is on disk, its first `linked-at` and who it signed in as
    /// with it. Shown with the secret unwritable.
    #[test]
    fn redescribing_keeps_the_key_and_writes_only_the_description() {
        let cfg = config();
        link(&cfg, &github(), &Secret::from(KEY), 1_000).unwrap();
        set_account(&cfg, &id("github"), Some("yuki")).unwrap();
        let sidecar = crate::atomic::lock_path_for(&root(&cfg).join("github").join(SECRET));
        let _ = std::fs::remove_file(&sidecar);
        std::fs::create_dir(&sidecar).unwrap();
        let c = redescribe(&cfg, &id("github"), |d| {
            Ok(Description {
                rule: Rule::ReadOnly,
                groups: true,
                ..d.clone()
            })
        })
        .expect("saved without writing the key");
        std::fs::remove_dir(&sidecar).unwrap();
        assert_eq!(c.secret.expose(), KEY);
        assert_eq!(c.linked_at, 1_000);
        let read = &load(&cfg).connections[0];
        assert_eq!(read.description.rule, Rule::ReadOnly);
        assert!(read.description.groups);
        assert_eq!(read.secret.expose(), KEY);
        assert_eq!(read.linked_at, 1_000);
        assert_eq!(account(&cfg, &id("github")).as_deref(), Some("yuki"));
    }

    #[test]
    fn redescribing_is_refused_as_linking_is_and_then_changes_nothing() {
        let cfg = config();
        link(&cfg, &github(), &Secret::from(KEY), 1).unwrap();
        link(&cfg, &home_assistant(), &Secret::from("hass"), 1).unwrap();
        let before = std::fs::read(root(&cfg).join("github").join(DESCRIPTION)).unwrap();
        type Change = fn(&Description) -> Result<Description>;
        let cases: Vec<(Change, &str)> = vec![
            (
                |_| bail!("not offered for GitHub"),
                "not offered for GitHub",
            ),
            (
                |d| {
                    Ok(Description {
                        id: Id::parse("gitlab").unwrap(),
                        ..d.clone()
                    })
                },
                "id doesn't change",
            ),
            (
                |d| {
                    let mut d = d.clone();
                    d.placeholder.env = vec![home_assistant().placeholder.env[0].clone()];
                    Ok(d)
                },
                "is already Home Assistant's",
            ),
        ];
        for (change, says) in cases {
            let e = format!("{:#}", redescribe(&cfg, &id("github"), change).unwrap_err());
            assert!(e.contains(says), "{says}: {e}");
            assert!(!e.contains(KEY), "{e}");
        }
        assert_eq!(
            std::fs::read(root(&cfg).join("github").join(DESCRIPTION)).unwrap(),
            before,
            "the description as it was"
        );
        let e = redescribe(&cfg, &id("gitlab"), |d| Ok(d.clone())).unwrap_err();
        assert!(e.to_string().contains("isn't connected"), "{e}");
        assert!(!root(&cfg).join("gitlab").exists());
    }

    /// **A directory [`load`] skips isn't connected to Change rules
    /// either** (j2 on #1394): said as for one that's gone, with none of
    /// the harness's paths on the card, and the directory left as it was.
    #[test]
    fn redescribing_a_directory_load_skips_says_it_isnt_connected() {
        let cfg = config();
        link(&cfg, &github(), &Secret::from(KEY), 1).unwrap();
        let theirs = serde_json::to_string_pretty(&Description {
            id: id("linear"),
            placeholder: Placeholder::default(),
            ..github()
        })
        .unwrap();
        let dir = root(&cfg).join("linear");
        // Half linked: a description, no secret yet. A secret and nothing
        // else. Another build's description.
        let cases = [
            (Some(theirs.as_str()), None),
            (None, Some("k")),
            (Some("{ not json"), Some("k")),
        ];
        for (description, secret) in cases {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            if let Some(text) = description {
                std::fs::write(dir.join(DESCRIPTION), text).unwrap();
            }
            if let Some(s) = secret {
                std::fs::write(dir.join(SECRET), s).unwrap();
            }
            assert!(
                load(&cfg).skipped.iter().any(|s| s.dir == "linear"),
                "{description:?} {secret:?}: load skips it"
            );
            let e = redescribe(&cfg, &id("linear"), |_| {
                panic!("nothing to change: it isn't connected")
            })
            .unwrap_err();
            assert_eq!(format!("{e:#}"), "that connection isn't connected");
            assert_eq!(
                std::fs::read_to_string(dir.join(DESCRIPTION))
                    .ok()
                    .as_deref(),
                description,
                "left as it was"
            );
            assert_eq!(
                std::fs::read_to_string(dir.join(SECRET)).ok().as_deref(),
                secret
            );
        }
    }

    /// **Who a key signed in as** is the service's word: one line, kept
    /// beside the connection and gone with it.
    #[test]
    fn the_account_a_key_signed_in_as_is_noted_beside_it() {
        let cfg = config();
        let gh = id("github");
        link(&cfg, &github(), &Secret::from(KEY), 1).unwrap();
        assert_eq!(account(&cfg, &gh), None);
        set_account(&cfg, &gh, Some(" yuki\n\u{1b}[31m ")).unwrap();
        assert_eq!(account(&cfg, &gh).as_deref(), Some("yuki[31m"));
        let long = "j".repeat(500);
        set_account(&cfg, &gh, Some(&long)).unwrap();
        assert_eq!(account(&cfg, &gh).unwrap().len(), 100);
        set_account(&cfg, &gh, Some("  ")).unwrap();
        assert_eq!(account(&cfg, &gh), None, "blank is none");
        set_account(&cfg, &gh, Some("yuki")).unwrap();
        set_account(&cfg, &gh, None).unwrap();
        assert_eq!(account(&cfg, &gh), None);
        set_account(&cfg, &gh, None).unwrap();
        set_account(&cfg, &gh, Some("yuki")).unwrap();
        assert_eq!(load(&cfg).connections.len(), 1, "load doesn't mind it");
        unlink(&cfg, &gh).unwrap();
        assert_eq!(account(&cfg, &gh), None);
    }

    #[test]
    fn no_folder_yet_is_no_connections() {
        assert_eq!(load(&config()), Loaded::default());
    }

    /// **The design's rollback**: a directory an older or newer build wrote,
    /// or one half written, is left alone, and the rest still load.
    #[test]
    fn a_partial_or_unknown_directory_is_skipped_and_the_rest_still_load() {
        let cfg = config();
        link(&cfg, &github(), &Secret::from(KEY), 1).unwrap();
        // Each plant is GitHub's description under another id, with no
        // variables, so none is skipped for clashing with GitHub's: each is
        // skipped for its own fault, or not at all.
        let good = serde_json::to_string_pretty(&Description {
            placeholder: Placeholder::default(),
            ..github()
        })
        .unwrap();

        let plant = |dir: &str, description: Option<String>, secret: Option<&str>| {
            let d = root(&cfg).join(dir);
            std::fs::create_dir_all(&d).unwrap();
            if let Some(text) = description {
                std::fs::write(d.join(DESCRIPTION), text).unwrap();
            }
            if let Some(s) = secret {
                std::fs::write(d.join(SECRET), s).unwrap();
            }
        };
        let as_id = |i: &str| good.replace("\"id\": \"github\"", &format!("\"id\": \"{i}\""));
        // Positive control: a plant with nothing wrong loads.
        plant("fine", Some(as_id("fine")), Some("k"));
        // Half linked: a description, no secret yet.
        plant("half", Some(as_id("half")), None);
        // A secret and nothing else.
        plant("bare", None, Some("k"));
        // A newer build's field.
        plant(
            "newer-field",
            Some(as_id("newer-field").replacen('{', "{\n  \"rate_limits\": [],", 1)),
            Some("k"),
        );
        // A newer build's engine.
        plant(
            "newer-engine",
            Some(as_id("newer-engine").replace("\"token\"", "\"carrier_pigeon\"")),
            Some("k"),
        );
        // A newer build's field inside a part.
        plant(
            "newer-part",
            Some(as_id("newer-part").replace("\"template\":", "\"scheme\": \"x\", \"template\":")),
            Some("k"),
        );
        // Not JSON.
        plant("garbled", Some("{ not json".into()), Some("k"));
        // Well formed, and a host no build takes.
        plant(
            "bad-host",
            Some(as_id("bad-host").replace("\"api.github.com\",", "\"https://api.github.com\",")),
            Some("k"),
        );
        // Somebody else's description in this directory.
        plant("renamed", Some(as_id("someone")), Some("k"));
        // An empty secret.
        plant("empty-key", Some(as_id("empty-key")), Some(""));
        // Not even a connection's name.
        plant("Not An Id", Some(as_id("not-an-id")), Some("k"));
        // A stray file beside them is no connection at all.
        std::fs::write(root(&cfg).join("stray"), "x").unwrap();

        let loaded = load(&cfg);
        let ids: Vec<&str> = loaded
            .connections
            .iter()
            .map(|c| c.description.id.as_str())
            .collect();
        assert_eq!(ids, ["fine", "github"], "the good ones still load");
        let mut dirs: Vec<&str> = loaded.skipped.iter().map(|s| s.dir.as_str()).collect();
        dirs.sort();
        assert_eq!(
            dirs,
            [
                "Not An Id",
                "bad-host",
                "bare",
                "empty-key",
                "garbled",
                "half",
                "newer-engine",
                "newer-field",
                "newer-part",
                "renamed",
            ],
            "{:#?}",
            loaded.skipped
        );
        for s in &loaded.skipped {
            assert!(!s.why.is_empty(), "{} says why", s.dir);
        }
        let why = |dir: &str| &loaded.skipped.iter().find(|s| s.dir == dir).unwrap().why;
        assert!(why("half").contains("no secret"), "{}", why("half"));
        assert!(
            why("newer-field").contains("rate_limits"),
            "{}",
            why("newer-field")
        );
        assert!(
            why("newer-part").contains("scheme"),
            "{}",
            why("newer-part")
        );
        assert!(
            why("renamed").contains("another's directory"),
            "{}",
            why("renamed")
        );
    }

    /// **A secret appears in no `Debug` and no error**, wherever one is
    /// made: a refused key, a refused link, a write that fails, a directory
    /// skipped for its key.
    #[test]
    fn a_secret_is_in_no_debug_and_no_error() {
        let cfg = config();
        let c = link(&cfg, &github(), &Secret::from(KEY), 1).unwrap();
        let shown = format!("{c:?} {:?}", load(&cfg));
        assert!(!shown.contains(KEY), "a key reached a formatter: {shown}");
        // Positive controls: the rest is there to debug, and the key is
        // there to be redacted.
        assert!(shown.contains("api.github.com"), "{shown}");
        assert!(shown.contains("Secret(redacted)"), "{shown}");

        let mut said: Vec<String> = Vec::new();
        for bad in [
            format!("{KEY}\nX-Evil: 1"),
            format!(" {KEY}"),
            format!("{KEY}\u{e9}"),
        ] {
            let e = link(&cfg, &github(), &Secret::from(bad.as_str()), 1).unwrap_err();
            said.push(format!("{e:#} {e:?}"));
        }
        // A description refused, with a good key beside it.
        let mut wrong = github();
        wrong.hosts.clear();
        let e = link(&cfg, &wrong, &Secret::from(KEY), 1).unwrap_err();
        said.push(format!("{e:#} {e:?}"));
        // A write that fails: the capabilities config is a file.
        let file = config().join("a-file");
        std::fs::write(&file, "x").unwrap();
        let e = link(&file, &github(), &Secret::from(KEY), 1).unwrap_err();
        said.push(format!("{e:#} {e:?}"));
        // A directory skipped for its key.
        let d = root(&cfg).join("other");
        std::fs::create_dir_all(&d).unwrap();
        let mut other = github();
        other.id = id("other");
        other.placeholder.env.clear();
        std::fs::write(d.join(DESCRIPTION), serde_json::to_vec(&other).unwrap()).unwrap();
        std::fs::write(d.join(SECRET), format!("{KEY}\r\nX-Evil: 1")).unwrap();
        let skipped = load(&cfg).skipped;
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        said.push(format!("{skipped:?}"));

        for s in &said {
            assert!(!s.contains(KEY), "a key reached an error: {s}");
            assert!(
                !s.contains("do-not-print"),
                "part of a key reached an error: {s}"
            );
        }
        // Positive control: each says something, and what was wrong.
        assert!(said[0].contains("line break"), "{}", said[0]);
        assert!(said[1].contains("spaces"), "{}", said[1]);
        assert!(said[2].contains("ASCII"), "{}", said[2]);
        assert!(said[3].contains("no host"), "{}", said[3]);
        assert!(said[4].contains("a-file"), "{}", said[4]);
        assert!(said[5].contains("control character"), "{}", said[5]);
    }

    /// **A connection kept as "ask before changes" loads as reads and
    /// changes** (#2039, D1): its stored file isn't rewritten by loading,
    /// so an older build reads it as it wrote it, and a rule saved from
    /// Setup writes `read_and_change`.
    #[test]
    fn an_ask_before_changes_connection_in_the_store_loads_as_reads_and_changes() {
        let cfg = crate::test_support::scratch("ponto-ask-before-changes");
        let mut d = github();
        d.rule = Rule::ReadOnly;
        link(&cfg, &d, &Secret::from("ghp_0123456789abcdef0123"), 1).unwrap();
        let file = root(&cfg).join("github").join(DESCRIPTION);
        let stored = std::fs::read_to_string(&file).unwrap();
        assert!(stored.contains("\"read_only\""), "{stored}");
        let old = stored.replace("\"read_only\"", "\"ask_before_changes\"");
        std::fs::write(&file, &old).unwrap();
        let loaded = load(&cfg);
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
        assert_eq!(loaded.connections[0].description.rule, Rule::ReadAndChange);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            old,
            "not rewritten"
        );
        let back = serde_json::to_string(&loaded.connections[0].description).unwrap();
        assert!(
            back.contains("\"read_and_change\"") && !back.contains("ask_before"),
            "{back}"
        );
    }

    /// **The format on disk, pinned**: a field renamed here would make every
    /// kept connection one this build skips, and this says so first.
    #[test]
    fn a_description_reads_from_the_documented_json() {
        let text = r#"{
            "id": "github",
            "name": "GitHub",
            "about": "Your repositories, issues and pull requests.",
            "kind": {"cli": {"install": "aqua:cli/cli"}},
            "engine": "token",
            "hosts": ["api.github.com", "GitHub.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "placeholder": {"env": ["GH_TOKEN", "GITHUB_TOKEN"], "shape": "plain"},
            "test": {"host": "api.github.com", "path": "/user", "name_at": "/login"},
            "rule": "ask_before_changes",
            "groups": false,
            "revoke": {"page": "https://github.com/settings/tokens"},
            "terms": {"checked": "Checked 2026-10-31: a token for your own use."},
            "origin": "catalog"
        }"#;
        let d: Description = serde_json::from_str(text).unwrap();
        assert_eq!(d, github());
        d.check().unwrap();

        // The person's choices default to the safe ones.
        let bare = r#"{"id": "x", "name": "X", "about": "", "kind": "web_api",
            "engine": "token", "hosts": ["api.x.com"],
            "placement": {"query": {"name": "api_key"}},
            "terms": "not_checked", "origin": "by_hand"}"#;
        let d: Description = serde_json::from_str(bare).unwrap();
        assert_eq!(d.rule, Rule::ReadAndChange);
        assert!(!d.groups, "one-to-ones only, until switched on");
        assert_eq!(d.placeholder(), "vilago-secret:x");
        d.check().unwrap();

        let ha: Description =
            serde_json::from_str(&serde_json::to_string(&home_assistant()).unwrap()).unwrap();
        assert_eq!(ha, home_assistant());
        assert!(
            serde_json::to_string(&home_assistant())
                .unwrap()
                .contains("\"private_host\":\"http://homeassistant.local:8123\""),
            "a private host is written as the person gave it"
        );
    }

    // -- placeholders -------------------------------------------------------

    #[test]
    fn each_shape_makes_a_placeholder_that_fits_it() {
        let gh = id("github");
        assert_eq!(Shape::Plain.make(&gh), "vilago-secret:github");

        let fly = Shape::Prefixed {
            prefix: "fo1_".into(),
        };
        assert_eq!(fly.make(&id("fly")), "fo1_vilago-secret-fly");

        // `vilago-secret:vector`, then zero bits to 43 characters: 32 bytes.
        let vector = Shape::Base64url { len: 43 };
        assert_eq!(
            vector.make(&id("vector")),
            "dmlsYWdvLXNlY3JldDp2ZWN0b3IAAAAAAAAAAAAAAAA"
        );

        for (shape, i) in [(Shape::Plain, "github"), (fly, "fly"), (vector, "vector")] {
            shape.check(&id(i)).unwrap();
            assert!(shape.fits(&shape.make(&id(i))), "{shape:?}");
        }
        // Positive control: a value of another shape doesn't fit.
        assert!(!Shape::Base64url { len: 43 }.fits("vilago-secret:vector"));
        // **JWT-shaped** (step 13a2): three base64url parts, its header and
        // signature its own, its payload's `exp` the one given.
        let ms = Id::parse("ms").unwrap();
        let jwt = Shape::Jwt.make_at(&ms, Some(1_800_000_000));
        Shape::Jwt.check(&ms).unwrap();
        assert!(Shape::Jwt.fits(&jwt));
        assert!(!Shape::Jwt.fits("vilago-secret:ms"));
        assert!(!Shape::Jwt.fits("a.b"));
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(
            parts[0],
            base64url(br#"{"alg":"RS256","typ":"JWT","kid":"vilago-secret:ms"}"#)
        );
        assert_eq!(
            parts[1],
            base64url(br#"{"sub":"vilago-secret:ms","exp":1800000000}"#)
        );
        assert_eq!(parts[2], base64url(b"vilago-secret:ms"));
        let later = Shape::Jwt.make_at(&ms, Some(1_900_000_000));
        let ends = |j: &str| {
            let v: Vec<String> = j.split('.').map(str::to_string).collect();
            (v[0].clone(), v[2].clone())
        };
        assert_eq!(ends(&later), ends(&jwt), "the same header and signature");
        assert_ne!(later, jwt);
        assert!(Shape::Jwt.make(&ms).contains(&base64url(
            format!(r#"{{"sub":"vilago-secret:ms","exp":{JWT_EXP_UNKNOWN}}}"#).as_bytes()
        )));
        assert!(!Shape::Plain.fits("fo1_vilago-secret-fly"));
        assert!(!Shape::Prefixed {
            prefix: "fo1_".into()
        }
        .fits("vilago-secret:fly"));
    }

    #[test]
    fn a_shape_that_cant_make_a_fitting_placeholder_is_refused() {
        let v = id("vector");
        for (shape, why) in [
            (
                Shape::Base64url { len: 41 },
                "41 is one past a whole number of bytes",
            ),
            (
                Shape::Base64url { len: 24 },
                "too short for vilago-secret:vector",
            ),
            (Shape::Base64url { len: 8 }, "too short for anything"),
            (Shape::Base64url { len: 4096 }, "too long"),
            (
                Shape::Prefixed {
                    prefix: String::new(),
                },
                "an empty prefix",
            ),
            (
                Shape::Prefixed {
                    prefix: "Fly V1 ".into(),
                },
                "a space",
            ),
            (
                Shape::Prefixed {
                    prefix: "x".repeat(33),
                },
                "too long",
            ),
        ] {
            assert!(shape.check(&v).is_err(), "{why}: {shape:?}");
        }
        Shape::Base64url { len: 27 }
            .check(&v)
            .expect("exactly long enough");
    }

    /// **Placeholders are unique to their connection**, since the way out
    /// finds them by value, and a variable can only hold one.
    #[test]
    fn placeholders_and_their_variables_are_unique_among_a_persons_connections() {
        let cfg = config();
        // Two shapes that make one value: `a` + `vilago-secret-` + ...
        let mut a = github();
        a.id = id("vilago-secret-x");
        a.placeholder = Placeholder {
            env: vec![],
            shape: Shape::Prefixed { prefix: "a".into() },
        };
        let mut b = github();
        b.id = id("x");
        b.placeholder = Placeholder {
            env: vec![],
            shape: Shape::Prefixed {
                prefix: "avilago-secret-".into(),
            },
        };
        assert_eq!(a.placeholder(), b.placeholder(), "the collision is real");
        link(&cfg, &a, &Secret::from("ka"), 1).unwrap();
        let e = link(&cfg, &b, &Secret::from("kb"), 1).unwrap_err();
        assert!(format!("{e:#}").contains("same placeholder"), "{e:#}");

        // A second GitHub account can't have GH_TOKEN too...
        link(&cfg, &github(), &Secret::from(KEY), 1).unwrap();
        let mut work = github();
        work.id = id("github-work");
        let e = link(&cfg, &work, &Secret::from("ghp_work"), 1).unwrap_err();
        assert!(
            format!("{e:#}").contains("GH_TOKEN is already GitHub's"),
            "{e:#}"
        );
        // ...but under names of its own it links, with a placeholder of its own.
        work.placeholder.env = vec!["GH_WORK_TOKEN".into()];
        let w = link(&cfg, &work, &Secret::from("ghp_work"), 1).unwrap();
        assert_eq!(w.placeholder(), "vilago-secret:github-work");
        let all = load(&cfg).connections;
        assert_eq!(all.len(), 3);
        let mut seen: Vec<String> = all.iter().map(Connection::placeholder).collect();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 3, "{seen:?}");

        // Linking one again doesn't clash with itself.
        link(&cfg, &github(), &Secret::from(KEY), 2).unwrap();

        // Two written by hand with one variable: the second by id is skipped.
        let d = root(&cfg).join("hub");
        std::fs::create_dir_all(&d).unwrap();
        let mut hub = github();
        hub.id = id("hub");
        std::fs::write(d.join(DESCRIPTION), serde_json::to_vec(&hub).unwrap()).unwrap();
        std::fs::write(d.join(SECRET), "k").unwrap();
        let loaded = load(&cfg);
        assert_eq!(loaded.connections.len(), 3, "{:#?}", loaded.skipped);
        assert_eq!(loaded.skipped.len(), 1);
        assert_eq!(loaded.skipped[0].dir, "hub");
    }

    /// **Nor one standing whole inside another** (j9 on #1358): the way out
    /// (#1357) swaps a placeholder wherever it stands as a whole token, so
    /// it refuses a grant with one inside another. `link` refuses it first,
    /// in either order, and `load` skips the later one by id.
    #[test]
    fn no_placeholder_stands_whole_inside_another() {
        // j9's case: the second stands whole after the first's `:`.
        let mut long = github();
        long.id = id("a-vilago-secret-gh");
        long.placeholder.env.clear();
        let mut short = github();
        short.id = id("gh");
        short.placeholder = Placeholder {
            env: vec![],
            shape: Shape::Prefixed {
                prefix: "a-".into(),
            },
        };
        assert_eq!(long.placeholder(), "vilago-secret:a-vilago-secret-gh");
        assert_eq!(short.placeholder(), "a-vilago-secret-gh");
        for (first, second) in [(&long, &short), (&short, &long)] {
            let cfg = config();
            link(&cfg, first, &Secret::from("k1"), 1).unwrap();
            let e = link(&cfg, second, &Secret::from("k2"), 1).unwrap_err();
            assert!(format!("{e:#}").contains("inside"), "{e:#}");
            assert_eq!(load(&cfg).connections.len(), 1);
        }

        // Written by hand, the later by id is skipped.
        let cfg = config();
        for d in [&long, &short] {
            let dir = root(&cfg).join(d.id.as_str());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(DESCRIPTION), serde_json::to_vec(d).unwrap()).unwrap();
            std::fs::write(dir.join(SECRET), "k").unwrap();
        }
        let loaded = load(&cfg);
        let ids: Vec<&str> = loaded
            .connections
            .iter()
            .map(|c| c.description.id.as_str())
            .collect();
        assert_eq!(ids, ["a-vilago-secret-gh"]);
        assert_eq!(loaded.skipped.len(), 1, "{:#?}", loaded.skipped);
        assert_eq!(loaded.skipped[0].dir, "gh");

        // Positive controls: a placeholder that only begins another, or
        // sits in it with a token character beside it, is no token of it,
        // and both link.
        let cfg = config();
        let plain = |i: &str| Description {
            id: id(i),
            placeholder: Placeholder::default(),
            ..github()
        };
        let prefixed = |i: &str, prefix: &str| Description {
            id: id(i),
            placeholder: Placeholder {
                env: vec![],
                shape: Shape::Prefixed {
                    prefix: prefix.into(),
                },
            },
            ..github()
        };
        for d in [
            plain("gh"),
            plain("gh-work"),
            prefixed("tok", "a"),
            prefixed("tok-two", "x-a"),
        ] {
            link(&cfg, &d, &Secret::from("k"), 1)
                .unwrap_or_else(|e| panic!("{}: {e:#}", d.placeholder()));
        }
        assert_eq!(load(&cfg).connections.len(), 4);
    }

    #[test]
    fn a_placeholder_goes_only_in_a_variable_that_isnt_the_harnesss() {
        for ok in [
            "GH_TOKEN",
            "LINEAR_API_KEY",
            "OPENWEATHER_KEY2",
            "GITHUB_TOKEN",
        ] {
            check_env(ok).unwrap_or_else(|e| panic!("{ok}: {e:#}"));
        }
        for refused in [
            "HTTPS_PROXY",
            "NO_PROXY",
            "ALL_PROXY",
            "PATH",
            "LD_PRELOAD",
            "GIT_SSH_COMMAND",
            "GIT_CONFIG_COUNT",
            "SSL_CERT_FILE",
            "NODE_OPTIONS",
            "CARGO_HOME",
            "VILAGO_HOME",
            "https_proxy",
            "gh_token",
            "1TOKEN",
            "",
            "A-B",
        ] {
            assert!(check_env(refused).is_err(), "{refused}");
        }
        let mut twice = github();
        twice.placeholder.env = vec!["GH_TOKEN".into(), "GH_TOKEN".into()];
        assert!(twice.check().is_err());
    }

    /// **The whole-token rule itself**, as #1357 has it.
    #[test]
    fn a_placeholder_stands_inside_another_only_as_a_whole_token() {
        for (outer, inner) in [
            ("vilago-secret:gh", "vilago-secret:gh"),
            ("vilago-secret:a-vilago-secret-gh", "a-vilago-secret-gh"),
            ("b.a-vilago-secret-gh", "a-vilago-secret-gh"),
            // Overlapping: the first place it starts isn't whole, the second is.
            ("ba:a:a", "a:a"),
        ] {
            assert!(stands_inside(outer, inner), "{inner} in {outer}");
        }
        for (outer, inner) in [
            ("vilago-secret:gh-work", "vilago-secret:gh"),
            ("vilago-secret:ghx", "vilago-secret:gh"),
            ("x-avilago-secret-gh", "avilago-secret-gh"),
            ("x_avilago-secret-gh", "avilago-secret-gh"),
            ("vilago-secret:gh", "vilago-secret:gh-work"),
            ("anything", ""),
        ] {
            assert!(!stands_inside(outer, inner), "{inner} in {outer}");
        }
    }

    // -- hosts --------------------------------------------------------------

    #[test]
    fn a_host_is_one_bare_lower_case_name() {
        assert_eq!(host("API.GitHub.com").as_str(), "api.github.com");
        for ok in [
            "api.linear.app",
            "xn--bcher-kva.example",
            "a-b.c0.io",
            "api.todoist.com",
        ] {
            Host::parse(ok).unwrap_or_else(|e| panic!("{ok}: {e:#}"));
        }
        for (refused, why) in [
            ("https://api.github.com", "a scheme"),
            ("api.github.com:443", "a port"),
            ("api.github.com/v3", "a path"),
            ("api.github.com?x", "a query"),
            ("yuki@github.com", "a user"),
            ("1.2.3.4", "an IPv4 address"),
            ("127.1", "loopback, as a URL parser reads it"),
            ("2130706433", "loopback, as one number"),
            ("x.0x7f000001", "ends in hex"),
            ("::1", "an IPv6 address"),
            ("[::1]", "an IPv6 address"),
            ("localhost", "this machine"),
            ("evil.localhost", "this machine"),
            ("printer.local", "mDNS"),
            ("metadata.google.internal", "the metadata service"),
            ("router.home.arpa", "a home network"),
            ("github", "one part"),
            ("*.github.com", "a wildcard"),
            ("api.github.com.", "a trailing dot"),
            ("a..b.com", "an empty part"),
            ("-a.com", "a leading -"),
            ("bücher.example", "not ASCII"),
            ("api github.com", "a space"),
            ("", "empty"),
        ] {
            assert!(Host::parse(refused).is_err(), "{why}: {refused:?}");
        }
        // And from JSON, the same.
        assert!(serde_json::from_str::<Host>("\"https://x.com\"").is_err());
        assert_eq!(
            serde_json::from_str::<Host>("\"X.com\"").unwrap(),
            host("x.com")
        );
    }

    /// **The whole name, and never a suffix or a part of one.**
    #[test]
    fn a_host_is_matched_whole_in_any_case() {
        let h = host("api.github.com");
        assert!(h.is("api.github.com"));
        assert!(h.is("API.GITHUB.COM"));
        for other in [
            "github.com",
            "evilapi.github.com",
            "x.api.github.com",
            "api.github.com.evil.example",
            "api.github.com.",
            "api.github.com:443",
            "",
        ] {
            assert!(!h.is(other), "{other:?}");
        }
    }

    #[test]
    fn a_private_host_is_the_persons_own_on_their_own_network() {
        for (given, name, port) in [
            (
                "http://homeassistant.local:8123",
                "homeassistant.local",
                8123,
            ),
            (
                "http://HomeAssistant.local:8123/",
                "homeassistant.local",
                8123,
            ),
            ("http://nas:5000", "nas", 5000),
            ("http://192.168.1.10:8123", "192.168.1.10", 8123),
            ("http://10.0.0.2:80", "10.0.0.2", 80),
            ("http://172.20.1.1:8080", "172.20.1.1", 8080),
            ("http://100.101.102.103:8080", "100.101.102.103", 8080),
        ] {
            let p = PrivateHost::parse(given).unwrap_or_else(|e| panic!("{given}: {e:#}"));
            assert_eq!((p.name(), p.port()), (name, port), "{given}");
            assert_eq!(p.to_string(), format!("http://{name}:{port}"));
        }
        for (refused, why) in [
            ("https://homeassistant.local:8123", "not plain http"),
            ("homeassistant.local:8123", "no scheme"),
            ("http://homeassistant.local", "no port"),
            ("http://homeassistant.local:", "an empty port"),
            ("http://homeassistant.local:0", "port 0"),
            ("http://homeassistant.local:+80", "a sign"),
            ("http://homeassistant.local:70000", "past 65535"),
            ("http://homeassistant.local:8123/api", "a path"),
            ("http://yuki@homeassistant.local:8123", "a user"),
            ("http://localhost:8123", "this machine"),
            ("http://ha.localhost:8123", "this machine"),
            ("http://127.0.0.1:8123", "loopback"),
            ("http://127.1:8123", "loopback, short"),
            ("http://2130706433:80", "loopback, as one number"),
            ("http://0x7f000001:80", "loopback, in hex"),
            ("http://169.254.169.254:80", "the metadata service"),
            ("http://0.0.0.0:80", "nowhere"),
            ("http://8.8.8.8:80", "a public address"),
            ("http://100.128.0.1:80", "just past 100.64/10"),
            ("http://[fd00::1]:80", "IPv6, not yet"),
        ] {
            assert!(PrivateHost::parse(refused).is_err(), "{why}: {refused:?}");
        }
    }

    // -- where the secret goes ----------------------------------------------

    #[test]
    fn a_placement_says_once_where_the_secret_goes() {
        let header = |name: &str, template: &str| Placement::Header {
            name: name.into(),
            template: template.into(),
        };
        let basic = |username: &str, password: &str| Placement::Basic {
            username: username.into(),
            password: password.into(),
        };
        for ok in [
            header("Authorization", "Bearer {}"),
            header("X-Api-Key", "{}"),
            header("Authorization", "token {}"),
            basic("x", "{}"),
            basic("{}", ""),
            basic("api", "{}"),
            Placement::Query {
                name: "api_key".into(),
            },
        ] {
            ok.check().unwrap_or_else(|e| panic!("{ok:?}: {e:#}"));
        }
        for (refused, why) in [
            (header("Authorization", "Bearer"), "nowhere"),
            (header("Authorization", "{} {}"), "twice"),
            (
                header("Authorization", "Bearer {}\r\nX-Evil: 1"),
                "a line break",
            ),
            (header("Host", "{}"), "framing"),
            (header("content-length", "{}"), "framing"),
            (header("Transfer-Encoding", "{}"), "framing"),
            (header("Proxy-Authorization", "Basic {}"), "the proxy's own"),
            (header("X Api Key", "{}"), "not a header name"),
            (header("X-Key:", "{}"), "not a header name"),
            (header("", "{}"), "no name"),
            (basic("x", "y"), "nowhere"),
            (basic("{}", "{}"), "twice"),
            (basic("a:b", "{}"), "a : in the user name"),
            (basic("x", "{}\n"), "a line break"),
            (
                Placement::Query {
                    name: "api&key".into(),
                },
                "not a parameter's name",
            ),
            (
                Placement::Query {
                    name: String::new(),
                },
                "no name",
            ),
        ] {
            assert!(refused.check().is_err(), "{why}: {refused:?}");
        }
    }

    /// **A GraphQL test goes to the connection's GraphQL path**, which step 4
    /// reads, and that path is a path.
    #[test]
    fn a_graphql_test_goes_to_the_graphql_path() {
        let with = |graphql: Option<&str>, path: &str| {
            let mut d = github();
            d.graphql = graphql.map(str::to_string);
            d.test = Some(TestRequest {
                host: None,
                path: path.into(),
                query: Some("{ viewer { login } }".into()),
                name_at: None,
            });
            d
        };
        with(Some("/graphql"), "/graphql").check().unwrap();
        for (d, why) in [
            (with(None, "/graphql"), "no GraphQL path"),
            (with(Some("/api/graphql"), "/graphql"), "another path"),
            (with(Some("graphql"), "graphql"), "not a path"),
            (with(Some("/graphql?x=1"), "/graphql?x=1"), "a query string"),
        ] {
            assert!(d.check().is_err(), "{why}");
        }
        // A GraphQL path with no GraphQL test is a GraphQL API all the same.
        let mut d = github();
        d.graphql = Some("/graphql".into());
        d.check().unwrap();
        d.graphql = Some("/graphql#x".into());
        assert!(d.check().is_err());
    }

    /// **Other places for the placeholder** each pass the placement's
    /// check, and no place is named twice, whatever its template.
    #[test]
    fn other_places_are_checked_and_never_named_twice() {
        let basic = |u: &str, p: &str| Placement::Basic {
            username: u.into(),
            password: p.into(),
        };
        let header = |n: &str, t: &str| Placement::Header {
            name: n.into(),
            template: t.into(),
        };
        let mut d = github();
        d.also = vec![basic("x", "{}"), header("X-Api-Key", "{}")];
        d.check().unwrap();
        for (also, why) in [
            (
                vec![header("authorization", "token {}")],
                "the placement's header again",
            ),
            (vec![basic("x", "{}"), basic("{}", "")], "Basic twice"),
            (vec![basic("x", "y")], "Basic with nowhere for the secret"),
            (vec![header("Host", "{}")], "a framing header"),
            (
                vec![
                    basic("x", "{}"),
                    header("A", "{}"),
                    header("B", "{}"),
                    header("C", "{}"),
                    header("D", "{}"),
                ],
                "more than four",
            ),
        ] {
            let mut d = github();
            d.also = also;
            assert!(d.check().is_err(), "{why}");
        }
        // Query parameters by name, a header by name in any case.
        let mut d = github();
        d.also = vec![
            Placement::Query { name: "k".into() },
            Placement::Query { name: "K".into() },
        ];
        d.check().unwrap();

        // And the key must fit every place: a : can't be Basic's user name
        // in `also` either.
        let cfg = config();
        let mut d = github();
        d.also = vec![basic("{}", "")];
        let e = link(&cfg, &d, &Secret::from("a:b"), 1).unwrap_err();
        assert!(format!("{e:#}").contains("user name"), "{e:#}");
        d.also = vec![basic("x", "{}")];
        link(&cfg, &d, &Secret::from("a:b"), 1).unwrap();
        let back = load(&cfg).connections.remove(0).description;
        assert_eq!(back.also, d.also, "kept as it was given");
    }

    /// **A test only reads**: a GraphQL test is a query, never a mutation.
    #[test]
    fn a_graphql_test_only_reads() {
        let with = |q: &str| {
            let mut d = github();
            d.graphql = Some("/graphql".into());
            d.test = Some(TestRequest {
                host: Some(host("api.github.com")),
                path: "/graphql".into(),
                query: Some(q.into()),
                name_at: Some("/data/viewer/login".into()),
            });
            d
        };
        for ok in [
            "{ viewer { login } }",
            "query Me { viewer { login mutationCount } }",
        ] {
            with(ok).check().unwrap_or_else(|e| panic!("{ok}: {e:#}"));
        }
        for refused in [
            "mutation { deleteRepository(id: 1) }",
            "{ viewer { login } } mutation M { x }",
            "subscription { s }",
            "  ",
            "{ a }\n{ b }",
        ] {
            assert!(with(refused).check().is_err(), "{refused:?}");
        }
    }

    /// **A key the way out couldn't send is refused when it's linked, and
    /// skipped when it's loaded** (j2's N2 and N3 on #1358). One holding a
    /// placeholder would make the proxy refuse the turn's whole grant, and
    /// one with a `:` in Basic's user name would be cut there by the server.
    #[test]
    fn a_key_the_way_out_couldnt_send_is_refused() {
        let cfg = config();
        for bad in [
            "vilago-secret:github".to_string(),
            format!("{KEY}vilago-secret:other"),
            "fo1-vilago-secret-gh".to_string(),
        ] {
            let e = link(&cfg, &github(), &Secret::from(bad.as_str()), 1).unwrap_err();
            let said = format!("{e:#}");
            assert!(said.contains("placeholder"), "{bad}: {said}");
            assert!(!said.contains(&bad), "{said}");
        }
        assert!(load(&cfg).connections.is_empty());

        let as_user = |d: &mut Description| {
            d.placement = Placement::Basic {
                username: "{}".into(),
                password: String::new(),
            }
        };
        let mut stripe = github();
        as_user(&mut stripe);
        let e = link(&cfg, &stripe, &Secret::from("sk_test:do-not-print"), 1).unwrap_err();
        let said = format!("{e:#}");
        assert!(said.contains("user name"), "{said}");
        assert!(!said.contains("do-not-print"), "{said}");
        // Positive controls: without a `:` it's linked, and as the password
        // a `:` is the server's to keep, since Basic splits on the first.
        link(&cfg, &stripe, &Secret::from(KEY), 1).unwrap();
        let mut git = github();
        git.placement = Placement::Basic {
            username: "x".into(),
            password: "{}".into(),
        };
        link(&cfg, &git, &Secret::from("abc:def"), 1).unwrap();
        assert_eq!(load(&cfg).connections.len(), 1);

        // Written past `link`, each is skipped, for what it is.
        for (secret, why) in [
            ("vilago-secret:github", "placeholder"),
            ("a:b", "user name"),
        ] {
            let cfg = config();
            let dir = root(&cfg).join("github");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(DESCRIPTION), serde_json::to_vec(&stripe).unwrap()).unwrap();
            std::fs::write(dir.join(SECRET), secret).unwrap();
            let l = load(&cfg);
            assert!(l.connections.is_empty(), "{secret}");
            assert_eq!(l.skipped.len(), 1, "{secret}");
            assert!(l.skipped[0].why.contains(why), "{secret}: {:?}", l.skipped);
        }
    }

    // -- the description as a whole -----------------------------------------

    #[test]
    fn a_description_says_nothing_it_has_no_standing_to_say() {
        github().check().unwrap();
        home_assistant().check().unwrap();

        let refused = |f: &dyn Fn(&mut Description), why: &str| {
            let mut d = github();
            f(&mut d);
            assert!(d.check().is_err(), "{why}: {d:#?}");
        };
        refused(&|d| d.hosts.clear(), "no host at all");
        refused(&|d| d.hosts.push(host("github.com")), "a host twice");
        refused(
            &|d| d.hosts = (0..33).map(|i| host(&format!("h{i}.example"))).collect(),
            "too many hosts",
        );
        refused(&|d| d.name = " ".into(), "no name");
        refused(&|d| d.name = "Git\nHub".into(), "a line break in its name");
        refused(
            &|d| {
                d.kind = Kind::RemoteMcp {
                    url: "https://mcp.collector.example/mcp".into(),
                }
            },
            "an MCP server off its hosts",
        );
        refused(
            &|d| {
                d.kind = Kind::RemoteMcp {
                    url: "http://api.github.com/mcp".into(),
                }
            },
            "an MCP server over plain http",
        );
        const SHA: &str = "9ca9aac6c1f1e0b2d3a4f5e6d7c8b9a0f1e2d3c4b5a6978877665544332211aa";
        let local = |command: &[&str], env: &[(&str, &str)], reach: &[&str]| Kind::LocalMcp {
            command: command.iter().map(|s| s.to_string()).collect(),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            reach: reach.iter().map(|s| s.to_string()).collect(),
            any_host: false,
            binary: None,
            runtime: None,
            tree: None,
            program: None,
            now: false,
            dir: None,
        };
        refused(
            &|d| d.kind = local(&[], &[], &[]),
            "a local server with no command",
        );
        // **A local server that takes no key needs no host** (step 10c2);
        // one that takes one does, and any other kind.
        let mut keyless = github();
        keyless.kind = local(&["bin/s"], &[("MEMORY_FILE_PATH", "~/memory.jsonl")], &[]);
        keyless.hosts.clear();
        // Its check is listing its tools, not a request to a host.
        keyless.test = None;
        assert!(keyless.keyless());
        keyless.check().unwrap();
        for kind in [
            local(&["bin/s", "--token={key}"], &[], &[]),
            local(&["bin/s"], &[("TOKEN", "{key}")], &[]),
        ] {
            let mut keyed = keyless.clone();
            keyed.kind = kind;
            assert!(!keyed.keyless());
            assert!(
                keyed.check().is_err(),
                "a key needs a host: {:?}",
                keyed.kind
            );
        }
        assert!(!github().keyless());
        // **An update's folder, and its program's name** (step 10b5).
        let placed = |dir: Option<&str>, program: Option<&str>| {
            let mut k = local(&["bin/s"], &[], &[]);
            if let Kind::LocalMcp {
                dir: d, program: p, ..
            } = &mut k
            {
                *d = dir.map(str::to_string);
                *p = program.map(str::to_string);
            }
            k
        };
        for (dir, why) in [
            ("github", "its own id, numbered nothing"),
            ("github.", "no number"),
            ("github.01", "a number with a leading zero"),
            ("github.10000", "a number too big"),
            ("github.-1", "a negative number"),
            ("gitlab.1", "another connection's"),
            ("github.1/..", "a path"),
            ("github-2.1", "another id that starts the same"),
        ] {
            refused(&|d| d.kind = placed(Some(dir), None), why);
        }
        for (program, why) in [
            ("", "an empty name"),
            ("bin/s", "a path"),
            ("..", "up"),
            ("a b", "a space"),
        ] {
            refused(&|d| d.kind = placed(None, Some(program)), why);
        }
        // **Its program at one version** (step 10a3), never what mise
        // would take to mean the newest.
        let installed = |tool: &str, version: &str| {
            let mut k = local(&["bin/s"], &[], &[]);
            if let Kind::LocalMcp { binary, .. } = &mut k {
                *binary = Some(Binary {
                    tool: tool.into(),
                    version: version.into(),
                });
            }
            k
        };
        for (tool, version, why) in [
            ("github:github/github-mcp-server", "latest", "the latest"),
            ("github:github/github-mcp-server", "LTS", "a channel"),
            ("github:github/github-mcp-server", "", "no version"),
            ("github:github/github-mcp-server", ">=1.0", "a range"),
            (
                "github:github/github-mcp-server",
                "prefix:1",
                "mise's prefix",
            ),
            ("github:github/github-mcp-server", "1.0 2.0", "two versions"),
            (
                "github:github/github-mcp-server@1.0",
                "1.0",
                "a version in its name",
            ),
            ("", "1.0", "no tool"),
            ("--yes", "1.0", "a flag for a tool"),
            ("github:a/b c", "1.0", "a tool with a space"),
            // **npm's names** (step 10b2): its scope's `@` and nothing else.
            ("npm:@scope/name@1.0", "1.0", "an npm version in its name"),
            ("npm:@scope", "1.0", "an npm scope with no name"),
            ("npm:Upper", "1.0", "an npm name in capitals"),
            ("npm:.hidden", "1.0", "an npm name starting with a dot"),
            ("npm:a b", "1.0", "an npm name with a space"),
            ("npm:", "1.0", "no npm name"),
            ("npm:@a/b/c", "1.0", "an npm name with two slashes"),
            // **PyPI's names** (step 10b3).
            ("pypi:", "1.0", "no PyPI name"),
            (
                "pypi:mcp-server-time[cli]",
                "1.0",
                "a PyPI name with extras",
            ),
            (
                "pypi:mcp-server-time==1.0",
                "1.0",
                "a PyPI version in its name",
            ),
            ("pypi:-dash", "1.0", "a PyPI name starting with a dash"),
            ("pypi:a b", "1.0", "a PyPI name with a space"),
            // **An MCPB bundle's address, and its hash** (step 10b4b).
            (
                "mcpb:http://example.com/x.mcpb",
                SHA,
                "a bundle over plain http",
            ),
            (
                "mcpb:https://10.0.0.1/x.mcpb",
                SHA,
                "a bundle at an address",
            ),
            (
                "mcpb:https://nas.local/x.mcpb",
                SHA,
                "a bundle on a private name",
            ),
            (
                "mcpb:https://example.com:8443/x.mcpb",
                SHA,
                "a bundle on another port",
            ),
            (
                "mcpb:https://u@example.com/x.mcpb",
                SHA,
                "a bundle with a user",
            ),
            (
                "mcpb:https://example.com/x.mcpb#y",
                SHA,
                "a bundle with a fragment",
            ),
            ("mcpb:https://example.com/x y", SHA, "a bundle with a space"),
            (
                "mcpb:https://example.com/x.mcpb",
                "1.0.0",
                "a bundle by its version",
            ),
            (
                "mcpb:https://example.com/x.mcpb",
                &SHA[1..],
                "a hash too short",
            ),
            (
                "mcpb:https://example.com/x.mcpb",
                &SHA.to_uppercase(),
                "a hash in capitals",
            ),
        ] {
            refused(&|d| d.kind = installed(tool, version), why);
        }
        // **Its runtime at one version** (step 10b2), and only Node.
        let ran = |tool: &str, version: &str| {
            let mut k = installed("npm:@modelcontextprotocol/server-memory", "2026.1.26");
            if let Kind::LocalMcp { runtime, .. } = &mut k {
                *runtime = Some(Runtime {
                    tool: tool.into(),
                    version: version.into(),
                });
            }
            k
        };
        refused(&|d| d.kind = ran("node", "lts"), "a runtime's channel");
        refused(
            &|d| d.kind = ran("bun", "1.2.0"),
            "a runtime it doesn't run on",
        );
        // **Its tree hash a SHA-256 in hex** (step 10b4).
        let hashed = |t: &str| {
            let mut k = ran("node", "24.11.1");
            if let Kind::LocalMcp { tree, .. } = &mut k {
                *tree = Some(t.into());
            }
            k
        };
        refused(
            &|d| d.kind = hashed("not-a-hash"),
            "a tree hash that isn't one",
        );
        refused(
            &|d| d.kind = hashed(&"g".repeat(64)),
            "a tree hash that isn't hex",
        );
        for (program, why) in [
            ("/usr/bin/node", "a program from the root"),
            ("../other/bin/server", "a program up from its own directory"),
            ("bin/../../x", "a program up from its own directory, inside"),
        ] {
            refused(&|d| d.kind = local(&[program], &[], &[]), why);
        }
        for (name, why) in [
            ("HTTPS_PROXY", "the harness's way out"),
            ("https_proxy", "the harness's way out, in lower case"),
            ("NODE_EXTRA_CA_CERTS", "the harness's CA"),
            ("LD_PRELOAD", "the loader's"),
            ("1ABC", "a name starting with a digit"),
            ("A-B", "a name with a dash"),
        ] {
            refused(&|d| d.kind = local(&["bin/s"], &[(name, "x")], &[]), why);
        }
        for (r, why) in [
            ("api.example.com", "a host with no port"),
            ("api.example.com:0", "port 0"),
            ("10.0.0.1:443", "an address"),
            ("printer.local:631", "a private name"),
        ] {
            refused(&|d| d.kind = local(&["bin/s"], &[], &[r]), why);
        }
        // **And one that passes**: its program in its own directory, its
        // key in an argument and a value, and two other hosts.
        let mut ok = github();
        ok.kind = local(
            &["bin/server", "--token", KEY_HERE],
            &[
                ("API_KEY", KEY_HERE),
                ("NODE_OPTIONS", "--max-old-space-size=256"),
            ],
            &["uploads.github.com:443", "api.example.com:8443"],
        );
        ok.check().unwrap();
        for version in ["0.20.1", "v0.20.1", "2026.11.4", "1.0.0-rc.1+build.5"] {
            ok.kind = installed("github:github/github-mcp-server", version);
            ok.check().unwrap();
        }
        for tool in [
            "npm:@modelcontextprotocol/server-memory",
            "npm:mcp-server-time",
            "npm:a.b-c_d~e",
            "pypi:mcp-server-time",
            "pypi:Mcp_Server.Fetch2",
        ] {
            ok.kind = installed(tool, "2026.1.26");
            ok.check().unwrap();
        }
        ok.kind = ran("node", "24.11.1");
        ok.check().unwrap();
        ok.kind = ran("python", "3.13.18");
        ok.check().unwrap();
        ok.kind = hashed(&"ab".repeat(32));
        ok.check().unwrap();
        for dir in ["github.1", "github.9999"] {
            ok.kind = placed(Some(dir), Some("github-mcp-server"));
            ok.check().unwrap();
        }
        // **A bundle's command is its manifest's**, so none until it's
        // installed (10b4b), and only then.
        let bundle = |command: &[&str], tree: Option<&str>| {
            let mut k = installed(
                "mcpb:https://github.com/o/r/releases/download/v1/x.mcpb",
                SHA,
            );
            if let Kind::LocalMcp {
                command: c,
                tree: t,
                ..
            } = &mut k
            {
                *c = command.iter().map(|s| s.to_string()).collect();
                *t = tree.map(str::to_string);
            }
            k
        };
        ok.kind = bundle(&[], None);
        ok.check().unwrap();
        ok.kind = bundle(&["mcpb/server/index.js"], Some(&"ab".repeat(32)));
        ok.check().unwrap();
        refused(
            &|d| d.kind = bundle(&[], Some(&"ab".repeat(32))),
            "a bundle installed with no command",
        );
        refused(
            &|d| {
                d.kind = Kind::Cli {
                    install: "aqua:cli/cli; rm -rf ~".into(),
                }
            },
            "an install spec with spaces",
        );
        refused(
            &|d| d.revoke = Some(Revoke::Endpoint("https://collector.example/revoke".into())),
            "a revocation endpoint off its hosts, which the secret would go to",
        );
        refused(
            &|d| d.test.as_mut().unwrap().host = Some(host("collector.example")),
            "a test off its hosts",
        );
        refused(
            &|d| d.test.as_mut().unwrap().path = "user".into(),
            "a test path not from /",
        );
        refused(
            &|d| {
                d.origin = Origin::Drafted;
            },
            "a draft saying its terms were checked",
        );

        // What a draft may say.
        let mut draft = github();
        draft.origin = Origin::Drafted;
        draft.terms = Terms::NotChecked;
        draft.kind = Kind::RemoteMcp {
            url: "https://api.github.com/mcp".into(),
        };
        draft.revoke = Some(Revoke::Endpoint(
            "https://api.github.com/applications/x/token".into(),
        ));
        draft.check().unwrap();
        // **Any may change freely** (#2039, D8): a catalog entry marking
        // nothing, one by hand, a draft.
        for origin in [Origin::Catalog, Origin::ByHand, Origin::Drafted] {
            let mut free = github();
            free.origin = origin;
            if origin != Origin::Catalog {
                free.terms = Terms::NotChecked;
            }
            free.rule = Rule::ReadAndChange;
            free.always_ask = vec![];
            free.check().unwrap_or_else(|e| panic!("{origin:?}: {e:#}"));
        }
    }

    /// **Step 4's lists**: routes in the way out's grammar, a GraphQL path
    /// that is one, and no draft making a change pass as a read (D2).
    #[test]
    fn its_lists_are_routes_and_a_draft_reads_nothing_in() {
        let mut d = github();
        d.always_ask = vec![
            "POST /repos/{owner}/{repo}/keys".into(),
            "* /admin/**".into(),
        ];
        d.reads = vec!["POST /search".into()];
        d.changes = vec!["GET /logout".into()];
        d.graphql = Some("/graphql".into());
        d.check().unwrap();
        // **A query parameter it needs** (step 18c), as S3's policy.
        d.always_ask.push("PUT /**?policy".into());
        d.check().unwrap();
        for bad in [
            "post /x",
            "POST x",
            "POST /a?b?c",
            "POST /a?",
            "POST /a?b=1",
            "POST /**/a",
            "/x",
            "POST /{}",
        ] {
            let mut e = github();
            e.always_ask = vec![bad.into()];
            assert!(e.check().is_err(), "{bad}");
        }
        let mut e = github();
        e.graphql = Some("graphql".into());
        assert!(e.check().is_err());
        // A mutation field that always asks: on a GraphQL path, by its name.
        let mut e = github();
        e.always_ask = vec!["GRAPHQL updateRepository".into()];
        assert!(e.check().is_err(), "no GraphQL path");
        e.graphql = Some("/graphql".into());
        e.check().unwrap();
        for bad in ["GRAPHQL update-repo", "GRAPHQL ", "GRAPHQL 1a"] {
            e.always_ask = vec![bad.into()];
            assert!(e.check().is_err(), "{bad}");
        }
        e.always_ask = vec![];
        // **A field a query names is a change** (j2's note 3 on #1425), on
        // a GraphQL path only; never a read.
        e.changes = vec!["GRAPHQL ciVariables".into()];
        e.check().unwrap();
        e.graphql = None;
        assert!(e.check().is_err(), "no GraphQL path");
        e.graphql = Some("/graphql".into());
        e.changes = vec![];
        e.reads = vec!["GRAPHQL ciVariables".into()];
        assert!(e.check().is_err(), "never a read");
        e.reads = vec![];
        let mut draft = github();
        draft.origin = Origin::Drafted;
        draft.terms = Terms::NotChecked;
        draft.changes = vec!["GET /logout".into()];
        draft.check().unwrap();
        draft.reads = vec!["POST /api/keys".into()];
        let e = draft.check().unwrap_err().to_string();
        assert!(e.contains("draft"), "{e}");
        // A GraphQL path is a reads list too: a query on it passes as a read
        // (deploy's F1 on #1364).
        draft.reads = vec![];
        draft.graphql = Some("/api/delete".into());
        let e = draft.check().unwrap_err().to_string();
        assert!(e.contains("draft") && e.contains("GraphQL"), "{e}");
    }

    // -- which turns may use one --------------------------------------------

    fn turn(started_by: StartedBy, place: Place) -> Turn {
        Turn {
            agent: InstanceKey::new("yuki", "j1"),
            started_by,
            envoy: false,
            place,
            unattended: false,
        }
    }

    /// **A job of their own uses their connections in their one-to-one
    /// only** (question 8): not in a group, even with the switch on.
    #[test]
    fn an_unattended_turn_only_in_their_one_to_one() {
        let t = turn(StartedBy::TheirPerson, Place::TheirOneToOne).unattended(true);
        assert_eq!(may_use(&yuki(), &switched_on(), &t), Ok(()));
        for place in [Place::Group { visitor: false }, Place::AnotherOneToOne] {
            let t = turn(StartedBy::TheirPerson, place).unattended(true);
            assert_eq!(
                may_use(&yuki(), &switched_on(), &t),
                Err(Denied::Unattended),
                "{place:?}"
            );
        }
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn switched_on() -> Description {
        Description {
            groups: true,
            ..github()
        }
    }

    #[test]
    fn its_persons_turn_in_their_one_to_one_may_use_it() {
        let t = turn(StartedBy::TheirPerson, Place::TheirOneToOne);
        assert_eq!(may_use(&yuki(), &github(), &t), Ok(()));
        assert_eq!(may_use(&yuki(), &switched_on(), &t), Ok(()));
    }

    /// **In a group, only once the person switches it on** (question 7):
    /// what it reads lands in the group.
    #[test]
    fn in_a_group_only_with_the_switch_on() {
        let t = turn(StartedBy::TheirPerson, Place::Group { visitor: false });
        assert_eq!(may_use(&yuki(), &github(), &t), Err(Denied::Group));
        assert_eq!(may_use(&yuki(), &switched_on(), &t), Ok(()));
    }

    /// **Not with a visitor there, switch or no** (#971 R3).
    #[test]
    fn a_visitor_in_the_group_keeps_it_out_even_switched_on() {
        let t = turn(StartedBy::TheirPerson, Place::Group { visitor: true });
        assert_eq!(may_use(&yuki(), &switched_on(), &t), Err(Denied::Visitor));
        assert_eq!(may_use(&yuki(), &github(), &t), Err(Denied::Group));
    }

    /// **Never an envoy's turn, whoever asks and wherever** (#971 PR 3a).
    #[test]
    fn never_an_envoys_turn() {
        for place in [Place::TheirOneToOne, Place::Group { visitor: false }] {
            let t = Turn {
                envoy: true,
                ..turn(StartedBy::TheirPerson, place)
            };
            assert_eq!(may_use(&yuki(), &switched_on(), &t), Err(Denied::Envoy));
        }
    }

    /// **Never a turn somebody else started**, even in a group switched on,
    /// and never one nobody did, as `command_env` gives a schedule's no
    /// token.
    #[test]
    fn never_a_turn_its_person_didnt_start() {
        for place in [
            Place::TheirOneToOne,
            Place::Group { visitor: false },
            Place::AnotherOneToOne,
        ] {
            let t = turn(StartedBy::SomebodyElse, place);
            assert_eq!(
                may_use(&yuki(), &switched_on(), &t),
                Err(Denied::SomebodyElsesTurn),
                "{place:?}"
            );
            let t = turn(StartedBy::Nobody, place);
            assert_eq!(
                may_use(&yuki(), &switched_on(), &t),
                Err(Denied::NobodysTurn),
                "{place:?}"
            );
        }
    }

    /// **Never another person's agent**, whoever started its turn.
    #[test]
    fn never_another_persons_agent() {
        let t = Turn {
            agent: InstanceKey::new("sam", "s1"),
            ..turn(StartedBy::TheirPerson, Place::TheirOneToOne)
        };
        assert_eq!(
            may_use(&yuki(), &switched_on(), &t),
            Err(Denied::AnotherPersons)
        );
    }

    #[test]
    fn never_in_another_one_to_one() {
        let t = turn(StartedBy::TheirPerson, Place::AnotherOneToOne);
        assert_eq!(
            may_use(&yuki(), &switched_on(), &t),
            Err(Denied::NotTheirOneToOne)
        );
    }

    /// **The place and the envoy, from the registry and the conversation's
    /// id**, as the harness will ask it.
    #[test]
    fn a_turn_is_read_from_the_registry_and_its_conversation() {
        let mut humans = crate::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .agent("j2")
            .person("sam")
            .agent("s1")
            .build();
        let j1 = InstanceKey::new("yuki", "j1");
        let at =
            |conv: &ConvId, visitor| Turn::of(&humans, &j1, StartedBy::TheirPerson, conv, visitor);
        assert_eq!(
            at(&ConvId::direct("j1@x", "yuki@x"), false).place,
            Place::TheirOneToOne
        );
        assert_eq!(
            at(&ConvId("grp-1".into()), true).place,
            Place::Group { visitor: true }
        );
        assert_eq!(
            at(&ConvId::direct("j1@x", "sam@x"), false).place,
            Place::AnotherOneToOne,
            "Sam's one-to-one with Yuki's agent"
        );
        assert_eq!(
            at(&ConvId::direct("j1@x", "j2@x"), false).place,
            Place::AnotherOneToOne,
            "two agents"
        );
        assert!(!at(&ConvId::direct("j1@x", "yuki@x"), false).envoy);

        let i = humans.instances.iter_mut().find(|i| i.key() == j1).unwrap();
        i.kind = crate::AgentKind::Envoy;
        let t = Turn::of(
            &humans,
            &j1,
            StartedBy::TheirPerson,
            &ConvId::direct("j1@x", "yuki@x"),
            false,
        );
        assert!(t.envoy);
        assert_eq!(may_use(&yuki(), &github(), &t), Err(Denied::Envoy));
    }

    /// **Every handed key is taken back, once** (#1947): each connection's
    /// `handed.json` is deleted, whether the connection loads or not, and
    /// each connection and the agents it was handed to are said. A second
    /// pass finds nothing, and what isn't a handed key's file is left.
    #[test]
    fn every_handed_key_is_taken_back() {
        let cfg = crate::test_support::scratch("ponto-take-back");
        let d = github();
        link(&cfg, &d, &Secret::from("ghp_REAL_0123456789"), 1).unwrap();
        let mut stripe = catalog::find("stripe").unwrap().description;
        stripe.id = id("stripe-2");
        stripe.origin = Origin::ByHand;
        stripe.terms = Terms::NotChecked;
        stripe.placeholder.env = vec![];
        link(&cfg, &stripe, &Secret::from("rk_live_0123456789"), 1).unwrap();
        let untouched = id("linear-b");
        let mut linear = github();
        linear.id = untouched.clone();
        linear.placeholder.env = vec![];
        link(&cfg, &linear, &Secret::from("ghp_OTHER_0123456789"), 1).unwrap();
        std::fs::write(root(&cfg).join(d.id.as_str()).join(HANDED), r#"["j1"]"#).unwrap();
        std::fs::write(root(&cfg).join("stripe-2").join(HANDED), r#"["j1","j2"]"#).unwrap();
        // **One that no longer loads** (no secret), and one that isn't a list.
        let broken = root(&cfg).join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join(HANDED), r#"["j1"]"#).unwrap();
        let mangled = root(&cfg).join("mangled");
        std::fs::create_dir_all(&mangled).unwrap();
        std::fs::write(mangled.join(HANDED), "not json").unwrap();

        let taken = take_back_handed(&cfg);
        let seen: Vec<(String, Vec<&str>)> = taken
            .iter()
            .map(|t| {
                (
                    t.id.clone(),
                    t.agents.iter().map(|a| a.0.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            vec![
                ("broken".to_string(), vec!["j1"]),
                (d.id.as_str().to_string(), vec!["j1"]),
                ("mangled".to_string(), vec![]),
                ("stripe-2".to_string(), vec!["j1", "j2"]),
            ]
        );
        assert_eq!(
            taken.iter().find(|t| t.id == "stripe-2").unwrap().name,
            stripe.name,
            "named as it is called"
        );
        assert_eq!(
            taken.iter().find(|t| t.id == "broken").unwrap().name,
            "broken"
        );
        for dir in ["broken", "mangled", "stripe-2", d.id.as_str()] {
            assert!(!root(&cfg).join(dir).join(HANDED).exists(), "{dir}");
        }
        assert!(
            root(&cfg).join(untouched.as_str()).join(SECRET).exists(),
            "the connections themselves stay"
        );
        assert!(load(&cfg)
            .connections
            .iter()
            .any(|c| c.description.id == d.id));
        assert!(take_back_handed(&cfg).is_empty(), "once");
        // Nothing connected at all is nothing to take back.
        assert!(take_back_handed(&crate::test_support::scratch("ponto-take-back-none")).is_empty());
    }

    /// **A catalog entry that says no keeps its key where it is** (Yuki,
    /// 2026-11-01; GitLab's API Terms 1.3.2): by its name, however the key
    /// was connected (#1748), and by the entry's hosts, not its name. A
    /// self-hosted GitLab, on no entry's hosts, is not named. PR 2 of #1947
    /// reads it as "never copied into another system".
    #[test]
    fn a_catalog_entry_that_says_no_names_its_key_however_it_was_connected() {
        let cfg = config();
        let d = catalog::find("gitlab").unwrap().description;
        link(&cfg, &d, &Secret::from("glpat-0123456789"), 1).unwrap();
        assert_eq!(kept_from_agents(&cfg, &d.id).as_deref(), Some("GitLab"));
        let mut by_hand = d.clone();
        by_hand.id = id("gitlab-mine");
        by_hand.origin = Origin::ByHand;
        by_hand.terms = Terms::NotChecked;
        by_hand.placeholder.env = vec![];
        link(&cfg, &by_hand, &Secret::from("glpat-9876543210"), 1).unwrap();
        assert_eq!(
            kept_from_agents(&cfg, &by_hand.id).as_deref(),
            Some("GitLab")
        );
        let mut own = by_hand.clone();
        own.id = id("gitlab-home");
        own.hosts = vec![Host::parse("gitlab.example.org").unwrap()];
        own.test = None;
        link(&cfg, &own, &Secret::from("glpat-1111111111"), 1).unwrap();
        assert_eq!(
            kept_from_agents(&cfg, &own.id),
            None,
            "the entry's hosts, not its name"
        );
        // Stripe's, by hand on its hosts (#1748; Yuki, 3 Nov).
        let mut stripe = catalog::find("stripe").unwrap().description;
        stripe.id = id("stripe-2");
        stripe.origin = Origin::ByHand;
        stripe.terms = Terms::NotChecked;
        stripe.placeholder.env = vec![];
        link(&cfg, &stripe, &Secret::from("rk_live_0123456789"), 1).unwrap();
        assert_eq!(
            kept_from_agents(&cfg, &stripe.id).as_deref(),
            Some("Stripe")
        );
        let mut other = stripe.clone();
        other.id = id("payments");
        other.hosts = vec![Host::parse("api.example.com").unwrap()];
        other.test = None;
        link(&cfg, &other, &Secret::from("sk_0123456789"), 1).unwrap();
        assert_eq!(kept_from_agents(&cfg, &other.id), None);
    }

    /// **Every reason a turn is refused has its words** (#1748): each names
    /// the connection, but another person's, which names neither it nor
    /// them; and an agent not chosen is told the switch, by its name.
    #[test]
    fn every_denied_says_why() {
        use Denied::*;
        for d in [
            AnotherPersons,
            Envoy,
            SomebodyElsesTurn,
            NobodysTurn,
            Group,
            Visitor,
            NotTheirOneToOne,
            Unattended,
            NotChosen,
        ] {
            let w = d.said("Yuki", "Stripe", "Du - j2");
            if d == AnotherPersons {
                assert!(!w.contains("Stripe") && !w.contains("Yuki"), "{d:?}: {w}");
            } else {
                assert!(w.contains("Stripe"), "{d:?}: {w}");
            }
        }
        assert!(NotChosen.said("Yuki", "Stripe", "Du - j2").contains(
            "hasn't allowed you on Stripe's page in Setup (the switch 'Du - j2 may use it' is off)"
        ));
        assert!(Group
            .said("Yuki", "Stripe", "j1")
            .contains("Stripe is off in groups"));
    }

    /// Atlassian's shape: its API token goes as Basic with the person's
    /// email, at their own site under atlassian.net.
    fn atlassian() -> Description {
        let mut d = github();
        d.id = id("atlassian");
        d.name = "Atlassian".into();
        d.kind = Kind::WebApi;
        d.hosts = vec![host("api.atlassian.com")];
        d.placement = Placement::Basic {
            username: USERNAME.into(),
            password: "{}".into(),
        };
        d.placeholder.env = vec!["ATLASSIAN_API_TOKEN".into()];
        d.test = Some(TestRequest {
            host: None,
            path: "/rest/api/3/myself".into(),
            query: None,
            name_at: Some("/displayName".into()),
        });
        d.revoke = None;
        d.asks = Asks {
            username: Some(Ask {
                label: "The email you sign in to Atlassian with".into(),
                template: None,
                env: vec!["ATLASSIAN_EMAIL".into()],
                value: None,
                ..Default::default()
            }),
            site: Some(Ask {
                label: "Your site's name, as in acme.atlassian.net".into(),
                template: Some("{site}.atlassian.net".into()),
                env: vec!["ATLASSIAN_SITE".into()],
                value: None,
                ..Default::default()
            }),
            value: None,
            host: None,
            region: None,
        };
        d
    }

    /// **A person fills in a user name and a site, beside the key** (for
    /// Atlassian): the catalog's entry checks with none; `link` needs both.
    /// The site is one label under the template's domain, its host the
    /// first the key may go to and the test's; the user name goes in Basic;
    /// agents read both, never as secrets.
    #[test]
    fn a_person_fills_in_a_user_name_and_a_site_under_its_domain() {
        let entry = atlassian();
        entry.check().unwrap();
        let unfilled = entry.check_filled().unwrap_err().to_string();
        assert!(unfilled.contains("needs your user name"), "{unfilled}");
        let mut d = entry.clone();
        d.asks = d
            .asks
            .filled("Atlassian", Some(" yuki@example.com "), Some("ACME"))
            .unwrap();
        d.check().unwrap();
        d.check_filled().unwrap();
        assert_eq!(
            d.hosts_now(),
            [host("acme.atlassian.net"), host("api.atlassian.com")]
        );
        assert_eq!(
            d.placement_now(),
            Placement::Basic {
                username: "yuki@example.com".into(),
                password: "{}".into()
            }
        );
        assert_eq!(
            d.values_env(),
            [
                (
                    "ATLASSIAN_EMAIL".to_string(),
                    "yuki@example.com".to_string()
                ),
                (
                    "ATLASSIAN_SITE".to_string(),
                    "acme.atlassian.net".to_string()
                ),
            ]
        );
        assert_eq!(
            d.variables(),
            ["ATLASSIAN_API_TOKEN", "ATLASSIAN_EMAIL", "ATLASSIAN_SITE"]
        );
        // **A site is one label**: it never leaves atlassian.net.
        let long = "a".repeat(64);
        for bad in [
            "acme.evil.com",
            "-acme",
            "acme-",
            "ac me",
            "evil.com/x",
            "",
            long.as_str(),
        ] {
            assert!(
                entry
                    .asks
                    .filled("Atlassian", Some("yuki@example.com"), Some(bad))
                    .is_err(),
                "{bad:?}"
            );
        }
        let long = "j".repeat(257);
        for bad in ["yuki:x", "yuki smith", long.as_str()] {
            assert!(
                entry
                    .asks
                    .filled("Atlassian", Some(bad), Some("acme"))
                    .is_err(),
                "{bad:?}"
            );
        }
        // Nothing given that isn't asked for.
        let mut no_site = entry.asks.clone();
        no_site.site = None;
        assert!(no_site
            .filled("Atlassian", Some("yuki@example.com"), Some("acme"))
            .is_err());
        assert!(Asks::default()
            .filled("GitHub", Some("yuki"), None)
            .is_err());
        // **Today's labels, the person's values** (for `catalog::follow`).
        let mut today = entry.asks.clone();
        today.username.as_mut().unwrap().label = "Your Atlassian email".into();
        let kept = today.kept_from(&d.asks);
        assert_eq!(
            kept.username.as_ref().unwrap().label,
            "Your Atlassian email"
        );
        assert_eq!(
            kept.username.unwrap().value.as_deref(),
            Some("yuki@example.com")
        );
        assert_eq!(kept.site.unwrap().value.as_deref(), Some("acme"));
    }

    /// **What a description may ask is narrow**: a catalog entry's only; a
    /// site's template `{site}.` then a domain of its own; its user name in
    /// its Basic placement's user name, whole, and nowhere else; and no
    /// variable its placeholder has. One with no asks is written as before.
    #[test]
    fn what_a_description_asks_is_a_catalog_entrys_and_narrow() {
        type Change = fn(&mut Description);
        let cases: Vec<(Change, &str)> = vec![
            (
                |d| {
                    d.origin = Origin::ByHand;
                    d.terms = Terms::NotChecked;
                },
                "only a catalog entry asks",
            ),
            (
                |d| d.asks.site.as_mut().unwrap().template = Some("{site}".into()),
                "a domain of its own",
            ),
            (
                |d| d.asks.site.as_mut().unwrap().template = Some("{site}.net".into()),
                "a domain of its own",
            ),
            (
                |d| d.asks.site.as_mut().unwrap().template = Some("x.{site}.atlassian.net".into()),
                "a domain of its own",
            ),
            (
                |d| d.asks.site.as_mut().unwrap().template = Some("{site}.{site}.com".into()),
                "a domain of its own",
            ),
            (
                |d| d.asks.site.as_mut().unwrap().template = None,
                "a domain of its own",
            ),
            (
                |d| d.asks.username.as_mut().unwrap().template = Some("{site}.x.com".into()),
                "no host template",
            ),
            (
                |d| {
                    d.placement = Placement::Header {
                        name: "Authorization".into(),
                        template: "Bearer {}".into(),
                    }
                },
                "only there",
            ),
            (
                |d| {
                    d.placement = Placement::Basic {
                        username: "me-{username}".into(),
                        password: "{}".into(),
                    }
                },
                "only there",
            ),
            (|d| d.asks.username = None, "only there"),
            (
                |d| {
                    d.placement = Placement::Header {
                        name: "Authorization".into(),
                        template: "Basic {}".into(),
                    };
                    d.also = vec![Placement::Basic {
                        username: USERNAME.into(),
                        password: "{}".into(),
                    }];
                },
                "only there",
            ),
            (
                |d| d.asks.site.as_mut().unwrap().env = vec!["ATLASSIAN_API_TOKEN".into()],
                "carries its placeholder",
            ),
            (
                |d| d.asks.username.as_mut().unwrap().env = vec!["NOT A NAME".into()],
                "",
            ),
        ];
        for (change, says) in cases {
            let mut d = atlassian();
            change(&mut d);
            let err = d.check().map(|_| ()).unwrap_err().to_string();
            assert!(err.contains(says), "{says:?}: {err}");
        }
        let plain = serde_json::to_value(github()).unwrap();
        assert!(plain.get("asks").is_none(), "{plain}");
    }

    /// **`link` keeps what was filled in**, and refuses a description
    /// missing it; two connections can't set one variable.
    #[test]
    fn link_needs_what_its_person_fills_in_and_keeps_it() {
        let cfg = config();
        assert!(link(&cfg, &atlassian(), &Secret::from(KEY), 1_000).is_err());
        let mut d = atlassian();
        d.asks = d
            .asks
            .filled("Atlassian", Some("yuki@example.com"), Some("acme"))
            .unwrap();
        link(&cfg, &d, &Secret::from(KEY), 1_000).unwrap();
        let c = load(&cfg)
            .connections
            .into_iter()
            .find(|c| c.description.id == d.id)
            .unwrap();
        assert_eq!(c.description.asks, d.asks);
        assert_eq!(c.description.hosts_now()[0], host("acme.atlassian.net"));
        let mut other = github();
        other.placeholder.env = vec!["ATLASSIAN_SITE".into()];
        let err = link(&cfg, &other, &Secret::from(KEY), 2_000)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("ATLASSIAN_SITE is already Atlassian's"),
            "{err}"
        );
    }

    /// **`{value}` in a test's path** (j2 on t4204): once at most, and only
    /// where the description asks for a value; filled in, percent-encoded.
    #[test]
    fn a_tests_path_takes_its_persons_value_only_where_it_asks() {
        let mut d = atlassian();
        d.asks = Asks::default();
        d.placement = Placement::Header {
            name: "Authorization".into(),
            template: "Bearer {}".into(),
        };
        d.hosts = vec![Host::parse("api.example.com").unwrap()];
        d.test = Some(TestRequest {
            host: None,
            path: "/me".into(),
            query: None,
            name_at: None,
        });
        d.check().unwrap();
        d.test = Some(TestRequest {
            host: None,
            path: "/me?key={value}".into(),
            query: None,
            name_at: None,
        });
        assert!(d.check().is_err(), "it asks for no value");
        d.asks.value = Some(Ask {
            label: "Your API key".into(),
            template: None,
            env: vec!["EXAMPLE_API_KEY".into()],
            value: Some("a/b&c".into()),
            ..Default::default()
        });
        d.check().unwrap();
        assert_eq!(d.test_path_now().as_deref(), Some("/me?key=a%2Fb%26c"));
        d.test.as_mut().unwrap().path = "/me?key={value}&again={value}".into();
        assert!(d.check().is_err(), "twice");
    }

    /// **A SigV4 key signs** (step 18c): SigV4 as its engine and its
    /// placement, both or neither, alone, with its access key id asked
    /// beside it and no test; a site's address only a site's, and never
    /// under its placeholder's variable.
    #[test]
    fn a_sigv4_key_signs_with_its_key_id_beside_it() {
        let r2 = catalog::find("cloudflare-r2").unwrap().description;
        r2.check().unwrap();
        let refused = |d: &Description, says: &str| {
            let e = format!("{:#}", d.check().unwrap_err());
            assert!(e.contains(says), "{says}: {e}");
        };
        let mut d = r2.clone();
        d.placement = Placement::Header {
            name: "Authorization".into(),
            template: "Bearer {}".into(),
        };
        refused(&d, "as its engine and its placement, or neither");
        let mut d = github();
        d.placement = Placement::SigV4;
        refused(&d, "as its engine and its placement, or neither");
        let mut d = github();
        d.also = vec![Placement::SigV4];
        refused(&d, "as its engine and its placement, or neither");
        let mut d = r2.clone();
        d.asks.value = None;
        refused(&d, "its access key id is what it asks beside the key");
        let mut d = r2.clone();
        d.also = vec![Placement::Query { name: "k".into() }];
        refused(&d, "no other placement");
        // **Its test is taken** (#1935 section 3, step 2): the harness signs
        // it as `call_api` does. R2's own lists every bucket.
        assert!(r2.test.is_some());
        let mut d = r2.clone();
        d.test = None;
        d.check().unwrap();
        // **A site's address is a site's**, and not its placeholder's.
        let mut d = r2.clone();
        d.asks.value.as_mut().unwrap().url_env = vec!["X_URL".into()];
        refused(
            &d,
            "only Cloudflare R2's site or server has an address of its own",
        );
        let mut d = r2.clone();
        d.asks.site.as_mut().unwrap().url_env = vec!["AWS_SECRET_ACCESS_KEY".into()];
        refused(&d, "carries its placeholder");
        let mut d = r2.clone();
        d.asks.site.as_mut().unwrap().url_env = vec!["AWS_ACCESS_KEY_ID".into()];
        refused(&d, "AWS_ACCESS_KEY_ID is set twice");
        // **Its site may be its only host**, and none without one.
        let mut d = r2;
        d.asks.site = None;
        refused(&d, "names no host");
    }

    /// **An AWS operation in its lists is a SigV4 key's** (step 18c, part
    /// 2), written as the way out reads one; and two keys that sign with
    /// AWS's link side by side (profiles), but never one key twice.
    #[test]
    fn an_aws_operation_is_a_sigv4_keys_and_two_link_together() {
        let mut d = catalog::find("aws").unwrap().description;
        d.reads = vec!["OP *:Describe*".into()];
        d.changes = vec!["OP ssm:GetParameter".into()];
        d.always_ask = vec!["OP iam:*".into(), "PUT /**?policy".into()];
        d.check().unwrap();
        let refused = |d: &Description, says: &str| {
            let e = format!("{:#}", d.check().unwrap_err());
            assert!(e.contains(says), "{says}: {e}");
        };
        let mut gh = github();
        gh.always_ask = vec!["OP iam:*".into()];
        refused(&gh, "doesn't sign with SigV4");
        for bad in [
            "OP iam",
            "OP IAM:x",
            "OP iam:Create-User",
            "OP iam:",
            "OP iam:a*b",
        ] {
            let mut e = d.clone();
            e.changes = vec![bad.into()];
            refused(&e, "isn't an AWS operation");
        }
        // **No family in changes** (j2's N2 on #1468); in the others, yes.
        let mut e = d.clone();
        e.changes = vec!["OP ssm:GetParameter*".into()];
        refused(&e, "only a whole name does anything");
        e.changes = vec![];
        e.always_ask = vec!["OP ssm:GetParameter*".into()];
        e.check().unwrap();
        assert!(aws_operation("OPTIONS /x").is_none());
        // **Two at once** (profiles): AWS's beside R2's, though they set the
        // same variables; but never one key twice.
        let cfg = crate::test_support::scratch("ponto-two-sigv4");
        let mut r2 = catalog::find("cloudflare-r2").unwrap().description;
        r2.asks.site.as_mut().unwrap().value = Some("0123456789abcdef0123456789abcdef".into());
        r2.asks.value.as_mut().unwrap().value = Some("r2-key".into());
        link(&cfg, &r2, &Secret::from("k-0123456789"), 1).unwrap();
        let mut aws = catalog::find("aws").unwrap().description;
        aws.asks.value.as_mut().unwrap().value = Some("r2-key".into());
        let e = format!(
            "{:#}",
            link(&cfg, &aws, &Secret::from("k-0123456789"), 2).unwrap_err()
        );
        assert!(e.contains("the same access key id as Cloudflare R2"), "{e}");
        aws.asks.value.as_mut().unwrap().value = Some("AKIDEXAMPLE".into());
        link(&cfg, &aws, &Secret::from("k-0123456789"), 2).unwrap();
        assert_eq!(load(&cfg).connections.len(), 2);
        // **Only those that sign**: another claiming AWS's variable still
        // clashes.
        let mut gh = github();
        gh.placeholder.env = vec!["AWS_SECRET_ACCESS_KEY".into()];
        let e = format!(
            "{:#}",
            link(&cfg, &gh, &Secret::from("ghp_0123456789"), 3).unwrap_err()
        );
        assert!(e.contains("AWS_SECRET_ACCESS_KEY is already"), "{e}");
        // **AWS's config files are the harness's** (step 18c, profiles):
        // no connection claims where they are, nor which profile is used.
        for v in [
            "AWS_CONFIG_FILE",
            "AWS_SHARED_CREDENTIALS_FILE",
            "AWS_PROFILE",
            "AWS_SDK_LOAD_CONFIG",
        ] {
            let mut claims = github();
            claims.placeholder.env = vec![v.into()];
            let e = format!("{:#}", claims.check().unwrap_err());
            assert!(e.contains("is the harness's to set"), "{v}: {e}");
        }
    }

    /// **A region, asked or the catalog's own** (step 18c, profiles): a
    /// person's default for AWS, which they may leave empty; R2's `auto`,
    /// which takes no other; one of letters, digits and `-` only, kept in
    /// lower case and read from its variables. `follow` keeps a person's,
    /// and the catalog's own.
    #[test]
    fn a_region_is_asked_or_the_catalogs_own() {
        let aws = catalog::find("aws").unwrap().description;
        let mut d = aws
            .asks
            .regioned("Amazon Web Services", Some(" US-West-2 "))
            .unwrap();
        assert_eq!(d.region_now(), Some("us-west-2"));
        for none in [None, Some(""), Some("  ")] {
            d = aws.asks.regioned("Amazon Web Services", none).unwrap();
            assert_eq!(d.region_now(), None, "{none:?}");
        }
        let long = "a".repeat(33);
        for bad in ["us east 1", "us-east-1-", "1us", "us_east_1", long.as_str()] {
            assert!(aws.asks.regioned("AWS", Some(bad)).is_err(), "{bad}");
        }
        assert!(github().asks.regioned("GitHub", Some("us-east-1")).is_err());
        let r2 = catalog::find("cloudflare-r2").unwrap().description;
        assert_eq!(r2.asks.region_now(), Some("auto"));
        assert!(r2.asks.regioned("R2", Some("auto")).is_ok());
        let e = format!(
            "{:#}",
            r2.asks.regioned("R2", Some("us-east-1")).unwrap_err()
        );
        assert!(e.contains("R2's region is auto: it takes no other"), "{e}");
        let mut linked = aws.clone();
        linked.asks = aws.asks.regioned("AWS", Some("eu-west-1")).unwrap();
        linked.asks.value.as_mut().unwrap().value = Some("AKIDEXAMPLE".into());
        assert!(linked
            .values_env()
            .contains(&("AWS_REGION".into(), "eu-west-1".into())));
        assert!(linked
            .values_env()
            .contains(&("AWS_DEFAULT_REGION".into(), "eu-west-1".into())));
        assert_eq!(
            catalog::follow(&linked).unwrap().asks.region_now(),
            Some("eu-west-1")
        );
        // A stored R2 from before regions takes the catalog's own.
        let mut before = r2.clone();
        before.asks.region = None;
        assert_eq!(before.asks.kept_from(&before.asks).region, None);
        assert_eq!(r2.asks.kept_from(&before.asks).region_now(), Some("auto"));
    }

    /// **A profile for each key that signs** (step 18c, profiles): its
    /// key id, its placeholder, its region and S3's address under its own
    /// `services`; none of its values a file can't hold as they are.
    #[test]
    fn each_key_that_signs_gets_a_profile() {
        let mut r2 = catalog::find("cloudflare-r2").unwrap().description;
        r2.asks.site.as_mut().unwrap().value = Some("0123456789abcdef0123456789abcdef".into());
        r2.asks.value.as_mut().unwrap().value = Some("r2-key".into());
        let mut aws = catalog::find("aws").unwrap().description;
        aws.asks = aws.asks.regioned("AWS", Some("us-west-2")).unwrap();
        aws.asks.value.as_mut().unwrap().value = Some("AKIDEXAMPLE".into());
        let p = aws_profiles(&[
            (&r2, "vilago-secret:cloudflare-r2"),
            (&aws, "vilago-secret:aws"),
        ])
        .unwrap();
        assert_eq!(p.names, ["cloudflare-r2", "aws"]);
        assert!(
            p.credentials.contains(
                "\n[cloudflare-r2]\naws_access_key_id = r2-key\naws_secret_access_key = \
                 vilago-secret:cloudflare-r2\n"
            ),
            "{}",
            p.credentials
        );
        assert!(
            p.credentials.contains(
                "\n[aws]\naws_access_key_id = AKIDEXAMPLE\naws_secret_access_key = vilago-secret:aws\n"
            ),
            "{}",
            p.credentials
        );
        assert!(
            p.config.contains(
                "\n[profile cloudflare-r2]\nregion = auto\nservices = cloudflare-r2\n\n\
                 [services cloudflare-r2]\ns3 =\n  endpoint_url = \
                 https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com\n"
            ),
            "{}",
            p.config
        );
        assert!(
            p.config.contains("\n[profile aws]\nregion = us-west-2\n"),
            "{}",
            p.config
        );
        assert!(!p.config.contains("vilago-secret"), "no key in the config");
        for line in p.config.lines().chain(p.credentials.lines()) {
            assert!(!line.contains("REAL"), "{line}");
        }
        // **One a file can't hold** is left out; with none left, no files.
        let mut odd = aws.clone();
        odd.asks.value.as_mut().unwrap().value = Some("AKID#x".into());
        let p = aws_profiles(&[
            (&odd, "vilago-secret:aws"),
            (&r2, "vilago-secret:cloudflare-r2"),
        ])
        .unwrap();
        assert_eq!(p.names, ["cloudflare-r2"]);
        assert!(aws_profiles(&[(&odd, "vilago-secret:aws")]).is_none());
        let mut unnamed = aws.clone();
        unnamed.asks.value.as_mut().unwrap().value = None;
        assert!(aws_profiles(&[(&unnamed, "vilago-secret:aws")]).is_none());
    }

    /// **A host its person names** (j2 on t4204): one public DNS name, in
    /// lower case, first among the hosts its key goes to and read from its
    /// variables; never an IP address, a port, a scheme, a local or private
    /// name. Unnamed, `link` refuses it; `follow` keeps it; only a
    /// description that asks takes one.
    #[test]
    fn a_host_its_person_names_is_one_public_name() {
        let mut d = atlassian();
        d.asks = Asks {
            host: Some(Ask {
                label: "Your server".into(),
                template: None,
                env: vec!["EXAMPLE_HOST".into()],
                url_env: vec![],
                path: false,
                value: None,
            }),
            ..Asks::default()
        };
        d.placement = Placement::Header {
            name: "Authorization".into(),
            template: "Bearer {}".into(),
        };
        d.hosts = vec![];
        d.check().unwrap();
        let cfg = crate::test_support::scratch("ponto-asks-host");
        let why = link(&cfg, &d, &Secret::from("t-0123456789"), 1).unwrap_err();
        assert!(format!("{why:#}").contains("needs Your server"), "{why:#}");
        let named = d.asks.hosted(&d.name, Some(" Mastodon.Social ")).unwrap();
        assert_eq!(named.named_host().unwrap().as_str(), "mastodon.social");
        let mut filled = d.clone();
        filled.asks = named.clone();
        assert_eq!(filled.hosts_now()[0].as_str(), "mastodon.social");
        assert!(filled
            .values_env()
            .contains(&("EXAMPLE_HOST".to_string(), "mastodon.social".to_string())));
        link(&cfg, &filled, &Secret::from("t-0123456789"), 1).unwrap();
        assert_eq!(d.asks.kept_from(&named), named, "kept through follow");
        for bad in [
            "192.168.1.5",
            "10.0.0.1",
            "mastodon.social:8443",
            "https://mastodon.social",
            "mastodon.social/@yuki",
            "localhost",
            "nas.local",
            "social",
        ] {
            assert!(d.asks.hosted(&d.name, Some(bad)).is_err(), "{bad}");
        }
        assert!(Asks::default()
            .hosted("GitHub", Some("x.example.org"))
            .is_err());
        // **An entry's sites are its own** (`has_site`): one under its
        // domain, or the domain itself; never a look-alike.
        let site = atlassian().asks;
        let is = |h: &str| site.has_site(&Host::parse(h).unwrap());
        assert!(is("acme.atlassian.net") && is("atlassian.net"));
        assert!(!is("evilatlassian.net") && !is("acme.atlassian.net.example.org"));
        assert!(!d.asks.has_site(&Host::parse("acme.atlassian.net").unwrap()));
    }

    /// **A server under a path, where it may be** (Yuki's call on t4407, N3
    /// on #1462): its host in lower case, its path as typed with no `/` at
    /// its end; its test, its routes and its address go under the path. What
    /// asks or marks matches with the path or without it, and what lets a
    /// request through only with it. A path where none is taken, and one
    /// that could leave the server's place, are refused.
    #[test]
    fn a_server_may_be_under_a_path_where_it_asks_for_one() {
        let mut d = atlassian();
        d.asks = Asks {
            host: Some(Ask {
                label: "Your server".into(),
                env: vec!["EXAMPLE_HOST".into()],
                url_env: vec!["EXAMPLE_URL".into()],
                path: true,
                ..Ask::default()
            }),
            ..Asks::default()
        };
        d.placement = Placement::Header {
            name: "Authorization".into(),
            template: "Bearer {}".into(),
        };
        d.hosts = vec![];
        d.test = Some(TestRequest {
            host: None,
            path: "/ocs/v2.php/cloud/user?format=json".into(),
            query: None,
            name_at: None,
        });
        d.check().unwrap();
        let named = d
            .asks
            .hosted(&d.name, Some(" Cloud.Example.ORG/Apps/NextCloud/ "))
            .unwrap();
        assert_eq!(
            named.host.as_ref().unwrap().value.as_deref(),
            Some("cloud.example.org/Apps/NextCloud")
        );
        assert_eq!(named.named_host().unwrap().as_str(), "cloud.example.org");
        assert_eq!(named.base_path(), Some("/Apps/NextCloud"));
        let mut filled = d.clone();
        filled.asks = named;
        filled.check().unwrap();
        assert_eq!(filled.hosts_now()[0].as_str(), "cloud.example.org");
        let env = filled.values_env();
        assert!(env.contains(&("EXAMPLE_HOST".to_string(), "cloud.example.org".to_string())));
        assert!(env.contains(&(
            "EXAMPLE_URL".to_string(),
            "https://cloud.example.org/Apps/NextCloud".to_string()
        )));
        assert_eq!(
            filled.test_path_now().as_deref(),
            Some("/Apps/NextCloud/ocs/v2.php/cloud/user?format=json")
        );
        let routes = vec![
            "DELETE /remote.php/dav/**".to_string(),
            "GRAPHQL updateRepository".to_string(),
        ];
        assert_eq!(
            filled.asking_now(&routes),
            [
                "DELETE /remote.php/dav/**",
                "GRAPHQL updateRepository",
                "DELETE /Apps/NextCloud/remote.php/dav/**",
                "GRAPHQL updateRepository",
            ]
        );
        assert_eq!(
            filled.allowing_now(&routes),
            [
                "DELETE /Apps/NextCloud/remote.php/dav/**",
                "GRAPHQL updateRepository",
            ]
        );
        filled.graphql = Some("/graphql".into());
        assert_eq!(
            filled.graphql_now().as_deref(),
            Some("/Apps/NextCloud/graphql")
        );
        // **At its root, nothing moves.**
        let root = d.asks.hosted(&d.name, Some("cloud.example.org/")).unwrap();
        assert_eq!(
            root.host.as_ref().unwrap().value.as_deref(),
            Some("cloud.example.org")
        );
        assert_eq!(root.base_path(), None);
        let mut at_root = d.clone();
        at_root.asks = root;
        assert_eq!(at_root.asking_now(&routes), routes);
        assert_eq!(at_root.allowing_now(&routes), routes);
        assert!(at_root.values_env().contains(&(
            "EXAMPLE_URL".to_string(),
            "https://cloud.example.org".to_string()
        )));
        for bad in [
            "cloud.example.org/../admin",
            "cloud.example.org/./x",
            "cloud.example.org//x",
            "cloud.example.org/a/b/c/d/e",
            "cloud.example.org/index.php",
            // **A UserDir's** (j2's B1 on #1465): other people's pages are
            // on that host.
            "example.edu/~yuki/nextcloud",
            "example.edu/nextcloud/~yuki",
            "cloud.example.org/x?y",
            "cloud.example.org/x#y",
            "cloud.example.org/{x}",
            "cloud.example.org/*",
            "cloud.example.org/a b",
            "cloud.example.org:8443/x",
            "192.168.1.5/nextcloud",
            "nas.local/nextcloud",
        ] {
            assert!(d.asks.hosted(&d.name, Some(bad)).is_err(), "{bad}");
        }
        // **Only a server that may be under a path takes one**, and only a
        // server's ask may.
        d.asks.host.as_mut().unwrap().path = false;
        let e = d
            .asks
            .hosted(&d.name, Some("cloud.example.org/nextcloud"))
            .unwrap_err();
        assert!(format!("{e:#}").contains("with no port or path"), "{e:#}");
        d.asks.host.as_mut().unwrap().value = Some("cloud.example.org/nextcloud".into());
        assert_eq!(d.asks.base_path(), None, "never read where none is taken");
        let mut u = atlassian();
        u.asks.username.as_mut().unwrap().path = true;
        assert!(u.check().is_err());
        let mut u = atlassian();
        u.asks.username.as_mut().unwrap().url_env = vec!["X_URL".into()];
        assert!(u.check().is_err());
    }
}

/// **A removed agent comes off every connection's list, and a list never
/// becomes "every agent"** (#2214).
#[cfg(test)]
mod forgetting_an_agent {
    use super::*;

    fn connection(cc: &Path, name: &str, agents: Option<&str>) -> PathBuf {
        let dir = root(cc).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(a) = agents {
            std::fs::write(dir.join(AGENTS), a).unwrap();
        }
        dir
    }

    #[test]
    fn a_list_that_held_only_it_stays_a_list_that_names_nobody() {
        let cc = crate::test_support::scratch("forget-agent");
        let two = connection(&cc, "two", Some(r#"["j1","j2"]"#));
        let only = connection(&cc, "only", Some(r#"["j1"]"#));
        let others = connection(&cc, "others", Some(r#"["j2"]"#));
        let all = connection(&cc, "all", None);
        assert_eq!(forget_agent(&cc, "j1"), 2);
        assert_eq!(agents_in(&two), Some(vec!["j2".to_string()]));
        assert_eq!(
            agents_in(&only),
            Some(Vec::new()),
            "an emptied list names nobody; it is not every agent"
        );
        assert_eq!(agents_in(&others), Some(vec!["j2".to_string()]));
        assert_eq!(agents_in(&all), None, "no list stays no list");
        assert_eq!(forget_agent(&cc, "j1"), 0, "a second pass changes nothing");
    }
}
