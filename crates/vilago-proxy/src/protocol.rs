//! **What the harness and the proxy say to each other** over the proxy's
//! stdin and stdout: one JSON object per line.
//!
//! The harness writes [`ToProxy`]: [`Init`] first and once, then a [`Grant`]
//! when a turn starts (or its connections change) and a revoke when it ends.
//! **A revoke ends what the grant carries** (Ponto step 10a; j2's R1 on
//! #1477): its open requests are cut and its connections closed.
//! The proxy writes [`FromProxy`]: `ready` with its address, then one `log`
//! line per request or tunnel, and `failed` for a message it refused.
//!
//! **This is the turn's grant, the seam step 3 fills** (the Ponto plan): the
//! harness turns a connection's description into an [`Entry`] here, and only
//! for connections the turn may use. The proxy never reads a connection, a
//! config file or a secrets directory; what it holds is what it was handed.

use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// A value that must never be logged: a connection's secret, a turn's
/// secret, the CA's private key.
///
/// **No `Debug` or `Display` shows it**, so a `{:?}` of a grant in an error
/// or a log line prints `[secret]`. It is wiped when dropped.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    /// The value itself, for the one place that puts it on a request.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[secret]")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

/// The first message, and only once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Init {
    /// The install's CA, which agents' sandboxes trust (design, "Building
    /// it"). The harness makes it and keeps it; [`crate::Ca::generate`].
    pub ca_cert_pem: String,
    pub ca_key_pem: Secret,
    /// Where to listen. Loopback only; `None` is `127.0.0.1` on a port the
    /// kernel picks, which `ready` reports.
    #[serde(default)]
    pub listen: Option<SocketAddr>,
    /// **The proxy's own folder, for a held change's body too big to keep
    /// in memory** (#1970; j2's review of #1977). The harness makes it,
    /// 0700 and emptied at each start, and the confined proxy may write
    /// there and nowhere else. `None` is the system's temporary folder, for
    /// a proxy run unconfined, as this crate's tests run it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spill_dir: Option<std::path::PathBuf>,
    /// Covered HTTPS hosts, including those with no remaining stores.
    /// The active grant must also list the route. Never infer coverage
    /// from the agent's connection name or a service on a different host.
    pub paste_sites: std::collections::BTreeMap<String, Vec<Store>>,
}

/// **What one turn may use**, replacing whatever that turn had before.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Grant {
    /// The proxy user name in the turn's `HTTPS_PROXY`. Not a secret; it
    /// names the turn in the log. No `:`, since Basic splits on the first.
    pub turn: String,
    /// The proxy password in the turn's `HTTPS_PROXY`.
    pub secret: Secret,
    pub entries: Vec<Entry>,
    /// **The yeses the person gave** for held requests (step 4b), each for
    /// exactly one request, once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<Allowed>,
    /// **A local MCP server's grant, for the call it runs now** (Ponto step
    /// 10a). `None` for a turn's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<Call>,
    /// **Keys the person pasted for a held store** (#1981): each for the
    /// yes in [`Allowed`] it was pasted for, opened by the harness at this
    /// grant and held nowhere else. Put in that one request, once, and
    /// forgotten with the yes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pasted: Vec<Pasted>,
}

/// **A key the person pasted** (#1981), for the yes it was pasted with.
/// Its `Debug` never shows it ([`Secret`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pasted {
    /// The [`Allowed::id`] it was pasted for.
    pub yes: String,
    pub value: Secret,
}

/// **What a local MCP server may do during one call** (Ponto step 10a; the
/// design's "The server's grant"). The harness grants it when a call
/// starts and takes it back when the call ends, so between calls the
/// server's credentials are refused, and taking it back ends whatever it
/// still had open.
///
/// **Nothing passes blind**: every host it reaches is decrypted, so each
/// request is checked against the call as it is, and nothing is ever held
/// for a yes, since that would hold up the call. Its card was the yes, or
/// there was none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    pub mode: CallMode,
    /// **Where else it may go**: the hosts and ports its description lists,
    /// beside its connections' own. Anywhere else is refused, over `CONNECT`
    /// or plain `http://` alike.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reach: Vec<HostPort>,
    /// **Any public host**, for a server meant to reach anywhere, such as a
    /// fetcher, whose card says so. Still decrypted, so its call's mode
    /// still holds.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub any_host: bool,
}

/// **What a call may send** (Ponto step 10a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallMode {
    /// **A call that ran without asking, and every listing**: reads only. A
    /// change, or one that always asks, is refused, to any host.
    Reads,
    /// **A call the person said yes to**: changes go while it runs, except
    /// the routes that always ask, which its card didn't name. A read-only
    /// connection's changes are still refused.
    Changes,
    /// **A call the person said yes to because it may move money** (j2's 7
    /// on #2054): a money service's tool, or one on a service with money
    /// routes, its server doesn't mark read-only. That's what its card
    /// named, so money goes while it runs, and changes. A read-only
    /// connection's are still refused.
    Money,
}

/// A host and port a server's call may reach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPort {
    /// A lowercase host name, never an address.
    pub host: String,
    pub port: u16,
}

/// **A yes for one held request** (Ponto step 4b): it lets through a request
/// through `connection` with this method, host, port, path, query and body,
/// and that one only, once. The proxy says [`FromProxy::Used`] when it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allowed {
    /// The harness's name for the yes.
    pub id: String,
    pub connection: String,
    pub method: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    /// The query as the agent sent it, before any swap.
    #[serde(default)]
    pub query: Option<String>,
    /// Its `Content-Type`, as [`HeldRequest::content_type`] gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// Request digest in hex, as [`HeldRequest::body_sha256`] gave it.
    pub body_sha256: String,
    /// **A yes for a change that carried no connection's key** (Yuki's
    /// answer on t3844), as [`HeldRequest::keyless`] gave it: it lets only
    /// such a change through, and a yes for one with the key never does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keyless: bool,
    /// **The AWS operation it was for**, as [`HeldRequest::operation`]
    /// gave it (step 18c, part 2): it lets through only a request naming
    /// the same, a yes for the rest of a task too, since every operation of
    /// a query or JSON API goes to the same path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// **The connection whose key the request stores** (#1947 PR 2), as
    /// [`HeldRequest::store`] named it: a yes for a store lets through only a
    /// request that stores that one, and carries its real key in the value
    /// field. A yes with none never swaps one in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_from: Option<String>,
    /// **The paste stand-in's NAME it was for** (#1981), as
    /// [`HeldRequest::paste`] named it: a yes for a paste lets through only a
    /// request with that NAME's stand-in, in the same places -- its body's
    /// hash says so -- and only with the key pasted for it in
    /// [`Grant::pasted`]. A yes with none never lets a stand-in through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paste: Option<String>,
}

/// **What a held request was** (Ponto step 4b), for the card that asks about
/// it: its query and the start of its body as the agent sent them -- before
/// any swap, so never a secret -- and its body's hash, which a yes for it
/// names. Kept off the harness's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldRequest {
    #[serde(default)]
    pub query: Option<String>,
    /// Its `Content-Type`, which a yes names too (deploy's note on #1366):
    /// the same bytes can be another request as another type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// A paste binds the body, headers, field policy and offer together.
    /// Otherwise SHA-256 of the body, or for a `git push` of its ref updates: what a
    /// yes names.
    pub body_sha256: String,
    /// At most 300 characters of it, or a `git push`'s ref updates.
    pub body_start: String,
    /// **How long the body is, when `body_start` is only its start** (j2's
    /// N1 on #1388): a yes allows all of it, so the card says so. None when
    /// the start is all of it, and for a `git push`, whose card shows its
    /// ref updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_len: Option<u64>,
    /// **How many files it carries** (#1970): the items of a JSON array,
    /// as Cloudflare Pages' `assets/upload` sends, or the parts of a
    /// `multipart/` body. None for any other body: one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
    /// **It stores another connection's key** (#1947 PR 2): a placeholder
    /// where the service keeps a secret, and nowhere else on the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<StoreOffer>,
    /// **It carried no connection's key** (Yuki's answer on t3844): a
    /// credential that isn't its key, or none, sent to a host the
    /// connection serves, so the connection's rule held it. The card says
    /// so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keyless: bool,
    /// **The AWS operation it names, where AWS reads one** (step 18c, part
    /// 2): `ec2:RunInstances`, or each name it gives where it gives two.
    /// What the card shows beside its body, since a JSON API names it in a
    /// header, and what a yes for it names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// **It asks the person to paste a key** (#1981): a paste stand-in,
    /// `vilago-paste:<NAME>`, as whole JSON string values in its body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paste: Option<PasteOffer>,
}

/// **A held request that asks its person to paste a key** (#1981), for the
/// card: what the agent calls it, where in the body it goes, and whether
/// that's a store the service's description lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasteOffer {
    /// The stand-in's NAME: only `A-Za-z0-9_.-`, at most 100. **The
    /// agent's word**, unless `listed`.
    pub name: String,
    /// **Each place in the body it goes**, as the card shows it:
    /// `env.0.value`.
    pub places: Vec<String>,
    /// **Every place is a listed store's value place** (#1956's list): the
    /// service keeps it as a secret there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub listed: bool,
    /// **The names a listed store keeps it under**, as the request says
    /// ([`StoreOffer::names`]). Empty elsewhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// **Where a listed store keeps it** ([`StoreOffer::target`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// **It moves money too** (j2's nit on #2154): its connection would
    /// have held it for that, so the card says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub money: bool,
}

/// **A route that reads only by its body** (Ponto 10d): Firecrawl's
/// `POST /v2/search` with its search's keys, which fetches no page. A key
/// not named, such as `scrapeOptions`, makes it what its method says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyedRead {
    /// A route as [`Entry::reads`] has one: `POST /v2/search`.
    pub route: String,
    /// The top-level keys its JSON body may have, each as sent.
    pub keys: Vec<String>,
}

/// One connection, as one turn may use it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    /// The connection's name, for the log: whose secret went on a request.
    pub connection: String,
    /// What the agent holds instead of the secret, such as
    /// `vilago-secret:github`.
    pub placeholder: String,
    pub secret: Secret,
    /// **The hosts the secret may go to**, on port 443. Lowercase names,
    /// never an address. This list is the wall (design, "What a connection
    /// is"); a request to any other host keeps the placeholder.
    pub hosts: Vec<String>,
    /// Where on a request the placeholder is looked for. Anywhere else it is
    /// left as it is.
    pub placements: Vec<Placement>,
    /// A host on the person's own network that they named (D5), such as Home
    /// Assistant on `http://homeassistant.local:8123`. The only private
    /// address the proxy will reach, and the only place it swaps over plain
    /// HTTP. **Reached only at private addresses**: a name that resolves to
    /// a public one is refused (deploy's P1 on #1358).
    #[serde(default)]
    pub private_host: Option<PrivateHost>,
    /// **What its changes do** (Ponto step 4): read only, or free, which an
    /// entry that doesn't say gets (#2039).
    #[serde(default)]
    pub rule: Rule,
    /// Routes that read, though their method says change: `POST /search`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
    /// **Routes that read only by their body** (Ponto 10d): a request on
    /// one is a read where its body is a JSON object, sent as JSON, whose
    /// every top-level key is listed, and it has no query
    /// ([`KeyedRead`]). Anything else is what its method says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads_with_keys: Vec<KeyedRead>,
    /// Routes that change, though their method says read: `GET /logout`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    /// The path of its GraphQL endpoint, where a `mutation` is a change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphql: Option<String>,
    /// **Nobody this turn answers to can say yes on it** (deploy's note on
    /// #1368): the install's own token, on another person's agent. What its
    /// rule or list would hold is refused instead, never held.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nobody_to_ask: bool,
    /// **Its OAuth token endpoint, which the proxy answers itself** (Ponto
    /// step 13a), for a connection signed in with OAuth. Only a turn's grant
    /// has one: the harness's own requests never go there through it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint: Option<TokenEndpoint>,
    /// **Its placeholder is shaped like a JWT** (Ponto step 13a2): swapped
    /// wherever a JWT has its header and signature, whatever its payload --
    /// a tool that refreshed holds one with a later `exp`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub jwt: bool,
    /// **The routes that answer with what other people wrote** -- issues,
    /// comments, mail -- and `GRAPHQL <field>`s that do (Yuki, 2026-11-01:
    /// "count listed reads of others' writing"). A turn that reads one is
    /// marked as having read untrusted content, as reading mail does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others_writing: Vec<String>,
    /// **It signs with AWS's Signature Version 4** (Ponto step 18c): its
    /// `secret` is the secret access key, its `placeholder` what its tools
    /// sign with instead, and it has no [`Placement`]s. The way out checks
    /// a request its key id signed and signs it again with the real secret
    /// ([`crate::sigv4`]). Its hosts serve its buckets' names too, one
    /// label in front, as S3's virtual-hosted addresses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sigv4: Option<SigV4>,
    /// **What moves money, the only change that asks** (#1950; #2039): such
    /// as `POST /v2/droplets` -- `{name}` and `*` are one segment, a last
    /// `**` the rest, and `*` as the method is any -- an AWS operation as
    /// `OP service:Name`, a GraphQL field as `GRAPHQL <field>`: buying or
    /// renewing a domain, a plan, a reservation, a sponsorship, something
    /// that bills while it exists. Held under every rule, once at a time.
    /// Where it lists any, or [`Entry::all_money`], a request the way out
    /// can't read is held too, so money can't hide.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub money: Vec<String>,
    /// **Every change through it moves money** (#2039, D7): a money
    /// service's, such as Stripe's, or one made by hand on its hosts. What
    /// reads still reads; anything else is held, once at a time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_money: bool,
    /// **The calls that store a secret in this service** (#1947 PR 2): a
    /// route, and where its body's value goes. A request on one whose value
    /// is another connection's placeholder carries that connection's real
    /// key in that field and nowhere else ([`crate::store`]); since #2039
    /// with no card, as any change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stores: Vec<Store>,
    /// **Its key may be stored in another service** (#1947 PR 2): its
    /// catalog entry allows it (not Stripe's, nor GitLab's), the harness says.
    /// Only such a connection's placeholder is ever looked for in a store.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub storable: bool,
    /// **Swapped on one host's listed routes alone** (#1966: an AI login,
    /// whose access token is its person's whole account). A request on
    /// `host` matching none of its routes and carrying the placeholder is
    /// refused, never sent, and one on any other of the entry's hosts is
    /// refused whatever it carries: those are the proxy's own, its token
    /// endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_only: Option<SwapOnly>,
    /// **Writes a turn doesn't make through it, and where they go instead**
    /// (#2078 PR 2): issues and comments on the install's own issue repo,
    /// which `report_bug` files once its person has read the text. Only a
    /// turn's grant has it: the harness's own post goes on a grant of its
    /// own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refuses: Option<Refuses>,
}

/// **Where an entry's secret goes, and nowhere else** ([`Entry::swap_only`]):
/// the routes its own tool uses on one host, in [`Entry::money`]'s
/// words, such as `POST /backend-api/codex/*`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapOnly {
    pub host: String,
    pub routes: Vec<String>,
    /// **Whose sign-in it is, for the refusal's words**: `Codex`, in "`/x`
    /// isn't one Codex uses, so its sign-in isn't put on it".
    pub who: String,
}

/// **Writes refused through an entry, and where they go instead**
/// ([`Entry::refuses`], #2078 PR 2). Not a wall: a write it doesn't list
/// goes as the entry's rule says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refuses {
    /// Routes in [`Entry::money`]'s words, such as `POST
    /// /repos/vilago-hq/vilago/issues`: a change on one, on any view of
    /// its path and by any method it may be taken for, is refused.
    pub routes: Vec<String>,
    /// **`GRAPHQL <field>`s refused where the request names one of `ids`**,
    /// on the entry's GraphQL path: GitHub's `createIssue`, with the repo's
    /// node id. A mutation whose fields can't be read is refused where it
    /// names one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub graphql: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
    /// What the agent is told: what the routes are, and the way to write
    /// there instead.
    pub why: String,
}

/// **A call that stores a secret in a service** (#1947 PR 2): `route` as
/// [`Entry::money`] writes one, such as `PUT
/// /client/v4/accounts/{account}/workers/scripts/{script}/secrets`, and the
/// places in its JSON body that hold the secret's value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Store {
    pub route: String,
    pub paths: Vec<StorePath>,
}

/// **Where a stored secret's value is in a store call's body** (#1947 PR 2):
/// `path` is its keys from the top, `.` between, and `*` for any one key or
/// array index (`spec.services.*.envs.*.value`); only where a sibling of the
/// value says it is a secret (`when`, `type` is `SECRET`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorePath {
    pub path: String,
    /// A sibling key of the value, and what it must be.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<(String, String)>,
    /// **What names the secret there**, for the card: a sibling key (`name`,
    /// `key`), `^` for the key its object is under, or `{name}` for a
    /// segment of the route's path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// **A held request that stores another connection's key** (#1947 PR 2),
/// for the card: whose key, and what it's stored as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreOffer {
    /// The connection whose key it is.
    pub source: String,
    /// **Every name the service will keep it under**, where the request
    /// says (a name has only `A-Za-z0-9_.-`): more than one where the request
    /// stores it twice -- two components of an app, Pages' production and
    /// preview.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    /// **Where it goes**, from the route's own parts: the account and script,
    /// the app, the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// **A SigV4 connection's access key id**: not a secret, so its tools hold
/// it as it is, and it says whose key signed a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SigV4 {
    pub key_id: String,
}

/// **A connection's token endpoint, answered by the proxy** (Ponto step
/// 13a). A turn's tool that refreshes its own token gets placeholders back,
/// and the real exchange is the harness's (step 12's refresh owner). Nothing
/// a turn sends here goes on to the provider, so neither the real refresh
/// token nor a real access token ever reaches it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenEndpoint {
    /// One of the entry's hosts.
    pub host: String,
    /// Its path, such as `/login/oauth/access_token`.
    pub path: String,
    /// **What the answer gives as the refresh token**: never the real one,
    /// which only the harness holds.
    pub refresh_placeholder: String,
    /// **When the access token the proxy puts on runs out**, Unix seconds,
    /// for the answer's `expires_in`. `None` when the provider didn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// **Its revocation endpoint's path, on the same host, answered here
    /// too** (#1966): a turn's sign-out gets `200` and nothing goes on, so it
    /// can't sign its person out. Only the harness revokes the real login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke: Option<String>,
}

/// **What a connection's changes do** (Ponto step 4; the person picks it in
/// Setup). **Nothing asks but money** (#2039; the person, 25 Nov: "Stop
/// asking for all of them").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// Reads only: every change is refused.
    ReadOnly,
    /// Changes go through, but what moves money ([`Entry::money`]).
    #[default]
    Free,
}

/// Where on a request a placeholder is swapped (design, "A request, start
/// to finish", 3). Never in a body or a path.
///
/// **Only as a whole token**: the bytes on either side of it aren't ASCII
/// letters, digits, `_` or `-`. Placeholders are unique but not prefix-free
/// (`vilago-secret:gh` begins `vilago-secret:gh-work`), so one counts only
/// where it ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// Anywhere in this header's value, as a whole token: `Authorization:
    /// Bearer <placeholder>` or `token <placeholder>`, `X-Api-Key:
    /// <placeholder>`. A lowercase name. Step 1's template is for adding the
    /// secret (`call_api`, step 7); a swap needs only the header, so gh's
    /// `token` and curl's `Bearer` both work.
    Header(String),
    /// The user or password of `Authorization: Basic`, decoded first: git
    /// sends its token there.
    Basic,
    /// The value of this query parameter.
    Query(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    Http,
    Https,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateHost {
    pub scheme: Scheme,
    /// A name or an address, lowercase.
    pub host: String,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToProxy {
    Init(Init),
    Grant(Grant),
    Revoke { turn: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FromProxy {
    Ready {
        addr: SocketAddr,
    },
    Log(LogLine),
    /// **A yes was spent** (step 4b): the request it was for went through.
    Used {
        turn: String,
        id: String,
    },
    /// A message the proxy refused, such as a grant that doesn't pass
    /// [`crate::check_grant`]. Never holds a secret.
    Failed {
        error: String,
    },
}

/// **One line per request or tunnel** (design, step 5 of a request): the
/// host, method, path, status and connection. **Never the query string**,
/// which after a swap can hold the real key (D6), and never a header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// `None` when the caller gave no turn the proxy knows.
    pub turn: Option<String>,
    pub what: What,
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// The path alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// **The AWS operation it named, where AWS reads one** (#1935 section 3,
    /// step 3): `sqs:SendMessage`, which Setup shows in place of `POST /`.
    /// Letters and digits and the service's name, never a value. **On a
    /// `linked` line, what the link is for** (step 4): `s3:link to download
    /// for 1 hour`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Whose secret went on this request. Empty when none did, but on a
    /// `held` or `refused` line for a request with no key on it, the
    /// connection whose rule stopped it ([`HeldRequest::keyless`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<String>,
    /// **It answered with what other people wrote**: a 2xx or a 304 to one
    /// of its host's [`Entry::others_writing`]. The harness marks its turn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_others: bool,
    /// Why it was refused, in words an agent can act on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What a held request was (step 4b): on a `held` line only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Boxed: most lines have none, and every line is one of these.
    pub held: Option<Box<HeldRequest>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// A request the proxy decrypted, or a plain-HTTP one it forwarded.
    Request,
    /// A tunnel to a host that isn't a connection's: bytes passed through
    /// untouched, and only the host is known.
    Tunnel,
    Refused,
    /// A change held for the person's yes, and not sent (Ponto step 4).
    Held,
    /// **Answered by the proxy itself, and not sent** (Ponto step 13a): a
    /// turn's refresh at a connection's token endpoint.
    Answered,
    /// **A link made with a connection's real key, and not sent** (#1935
    /// section 3, step 4): an address of one stored file, presigned for
    /// someone outside vilago. Its `operation` says what it's for and how
    /// long; the link itself is never on the line.
    Linked,
}
