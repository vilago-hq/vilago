//! **Bluesky, on the person's own account** (#892,
//! `docs/designs/2026-10-08-bluesky.md`): a small XRPC client the harness
//! alone uses. The app password and the session's tokens never reach an
//! agent; they are [`Secret`]s here, and sent only where they have to be.
//!
//! **Logging in** finds the account's own server (its PDS) the way Bluesky
//! does: the handle resolves to a DID, the DID's document names the PDS,
//! and the login is made there -- so an account on a server of its own works
//! as one on bsky.social does.
//!
//! **Blocking**, as [`crate::http`] is: call it from `spawn_blocking`.

use crate::Secret;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Where a handle is resolved: Bluesky's own entryway.
pub const ENTRYWAY: &str = "https://bsky.social";
/// Where a `did:plc` is looked up.
pub const PLC: &str = "https://plc.directory";
/// **Bluesky's chat service**, which a PDS forwards a chat call to when
/// asked with this in the `atproto-proxy` header.
pub const CHAT_PROXY: &str = "did:web:api.bsky.chat#bsky_chat";
/// **How long one call may wait** (spec §2): Setup says it could not reach
/// Bluesky rather than wait. An answer still arriving is cut off at about
/// twice this, as [`crate::http`]'s are: the client's own timeout does not
/// end a body that keeps arriving.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// **The most of an answer the harness reads** (#892 review): Bluesky's
/// answers here are a few KiB, and the server a handle names is anyone's,
/// so one longer than this is refused rather than read into memory.
pub const ANSWER_LIMIT: usize = 256 * 1024;
/// **The most of a read the harness takes** (#892 PR 2 review): a busy
/// thread, a full timeline or a long list of conversations is far past a
/// login's answer. Still bounded -- the PDS was vetted at Setup, but its
/// answers are anyone's to fill.
pub const READ_LIMIT: usize = 4 * 1024 * 1024;

/// A client for Bluesky's services, or a stand-in's in tests.
#[derive(Clone, Debug)]
pub struct Client {
    entryway: String,
    plc: String,
    timeout: Duration,
    /// A PDS at a plain-http local address, which only a stand-in is.
    plain_http: bool,
}

/// **A login that worked**: the account, its PDS, and the session.
#[derive(Debug)]
pub struct LoggedIn {
    pub did: String,
    pub handle: String,
    /// `https://…`, no trailing slash.
    pub pds: String,
    pub access: Secret,
    pub refresh: Secret,
}

/// **Why a login did not work**, in the words Setup shows.
#[derive(Debug, PartialEq)]
pub enum LoginError {
    WrongPassword,
    UnknownHandle,
    /// Bluesky answered something else, or named a server the harness won't
    /// send a password to: why, in words for the person.
    Unavailable(String),
    /// **Bluesky could not be reached, or did not answer in time**: what
    /// went wrong, for the log only -- it names addresses, and the person is
    /// told to try again.
    Unreachable(String),
}

impl LoginError {
    /// What Setup tells the person.
    pub fn said(&self) -> String {
        match self {
            LoginError::WrongPassword => "Bluesky didn't accept that handle and app password \
                 together. Check the handle, and make the app password again if need be."
                .to_string(),
            LoginError::UnknownHandle => "Bluesky doesn't know that handle.".to_string(),
            LoginError::Unavailable(why) => format!("Bluesky couldn't log you in: {why}."),
            LoginError::Unreachable(_) => {
                "Bluesky didn't answer just now. Try again in a few minutes.".to_string()
            }
        }
    }
}

/// **A session's tokens** (#892 PR 2): the access token every read bears,
/// and the refresh token that renews it -- spent once used, so the new one
/// is kept.
#[derive(Debug)]
pub struct Tokens {
    pub access: Secret,
    pub refresh: Secret,
}

/// **Why a read or a renewal did not answer** (#892 PR 2).
#[derive(Debug, PartialEq)]
pub enum CallError {
    /// The token was refused (`ExpiredToken`, `InvalidToken`, 401): renew the
    /// session, or log in again, and ask once more.
    Expired,
    /// Rate-limited (429): minutes until `ratelimit-reset`, at least one;
    /// five when Bluesky did not say.
    Busy { minutes: u64 },
    /// It answered something else: why, in words for the person.
    Refused(String),
    /// Not reached, or not in time: the detail, for the log only.
    Unreachable(String),
    /// The record asked for is not there (`RecordNotFound`): the one refusal
    /// that means a key is free to write.
    NotFound,
    /// The answer was past [`READ_LIMIT`]: asking for fewer may help,
    /// asking again will not.
    TooLong,
    /// Bluesky had a problem of its own (5xx).
    Down(u16),
}

impl CallError {
    /// What the person -- through their agent -- is told.
    pub fn said(&self) -> String {
        match self {
            CallError::Expired => "Bluesky refused the session.".to_string(),
            CallError::Busy { minutes } => format!(
                "Bluesky is busy; try again in {minutes} minute{}.",
                if *minutes == 1 { "" } else { "s" }
            ),
            CallError::Refused(why) => format!("Bluesky refused that: {why}."),
            CallError::Unreachable(_) => {
                "Bluesky didn't answer just now. Try again in a few minutes.".to_string()
            }
            CallError::NotFound => "that isn't there".to_string(),
            CallError::TooLong => {
                "That was more than Bluesky sends at once; ask for fewer.".to_string()
            }
            CallError::Down(_) => {
                "Bluesky had a problem answering just now; try again in a few minutes.".to_string()
            }
        }
    }
}

/// **The account as the harness keeps it** (`bluesky-account`), beside the
/// app password and the session's refresh token.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub handle: String,
    pub did: String,
    pub pds: String,
    /// Whether the app password lets the harness read and send DMs.
    pub dms: bool,
}

impl Client {
    /// Bluesky itself.
    pub fn bluesky() -> Client {
        Client::new(ENTRYWAY, PLC, TIMEOUT)
    }

    /// **A stand-in at `url`**, for tests: its entryway, its directory at
    /// `{url}/plc`, and a PDS it names at its own plain-http local address.
    #[cfg(any(test, feature = "test-support"))]
    pub fn stand_in(url: &str, timeout: Duration) -> Client {
        Client {
            plain_http: true,
            ..Client::new(url, &format!("{}/plc", url.trim_end_matches('/')), timeout)
        }
    }

    pub fn new(entryway: &str, plc: &str, timeout: Duration) -> Client {
        Client {
            entryway: entryway.trim_end_matches('/').to_string(),
            plc: plc.trim_end_matches('/').to_string(),
            timeout,
            plain_http: false,
        }
    }

    /// **Log in with an app password**
    /// (`com.atproto.server.createSession`), at the account's own PDS:
    /// the handle resolved to its DID, and the DID's document read for the
    /// PDS. `handle` is one [`handle`] took.
    pub fn log_in(&self, handle: &str, password: &Secret) -> Result<LoggedIn, LoginError> {
        let down = |e: anyhow::Error| LoginError::Unreachable(format!("{e:#}"));
        let url = format!(
            "{}/xrpc/com.atproto.identity.resolveHandle?handle={handle}",
            self.entryway
        );
        let (status, body) = self
            .send(reqwest::Method::GET, &url, None, false, None)
            .map_err(down)?;
        let did = match status {
            200 => field(&body, "did").ok_or_else(|| answered(status, &body))?,
            400 => return Err(LoginError::UnknownHandle),
            _ => return Err(answered(status, &body)),
        };
        let doc = did_document(&self.plc, &did).ok_or_else(|| {
            LoginError::Unavailable(format!("{did} is not a kind of account it knows"))
        })?;
        let (status, body) = self
            .send(reqwest::Method::GET, &doc, None, false, None)
            .map_err(down)?;
        if status != 200 {
            return Err(answered(status, &body));
        }
        let pds = pds_of(&body)
            .ok_or_else(|| LoginError::Unavailable("its account names no server".into()))?;
        let pds = pds_endpoint(&pds, self.plain_http).ok_or_else(|| {
            LoginError::Unavailable(
                "its account's server isn't one the harness sends a password to".into(),
            )
        })?;
        let login =
            serde_json::json!({"identifier": did, "password": password.expose()}).to_string();
        let (status, body) = self
            .send(
                reqwest::Method::POST,
                &format!("{pds}/xrpc/com.atproto.server.createSession"),
                None,
                false,
                Some(login),
            )
            .map_err(down)?;
        match status {
            200 => {
                let v: serde_json::Value = serde_json::from_str(&body)
                    .map_err(|e| LoginError::Unavailable(format!("its answer: {e}")))?;
                let s = |k: &str| v[k].as_str().map(str::to_string);
                match (s("did"), s("handle"), s("accessJwt"), s("refreshJwt")) {
                    // The session is for the account the handle resolved to,
                    // under a handle of a handle's shape: it goes into the
                    // log, the facts and chat (#892 review).
                    (Some(theirs), Some(h), Some(access), Some(refresh)) => {
                        match crate::bluesky::handle(&h) {
                            Some(h) if theirs == did => Ok(LoggedIn {
                                did,
                                handle: h,
                                pds,
                                access: Secret::from(access),
                                refresh: Secret::from(refresh),
                            }),
                            _ => Err(LoginError::Unavailable(
                                "its server answered for another account".into(),
                            )),
                        }
                    }
                    _ => Err(LoginError::Unavailable("its answer had no session".into())),
                }
            }
            401 => Err(LoginError::WrongPassword),
            429 => Err(LoginError::Unavailable(
                "too many logins to this account just now; try again in a few minutes".into(),
            )),
            _ => Err(answered(status, &body)),
        }
    }

    /// **Whether the app password reaches the person's DMs**: Bluesky's chat,
    /// through the PDS, answers a listing, or refuses the password's scope.
    pub fn dms_allowed(&self, pds: &str, access: &Secret) -> Result<bool> {
        let (status, body) = self.send(
            reqwest::Method::GET,
            &format!("{pds}/xrpc/chat.bsky.convo.listConvos?limit=1"),
            Some(access),
            true,
            None,
        )?;
        match status {
            200 => Ok(true),
            400 | 401 | 403 => Ok(false),
            _ => anyhow::bail!("Bluesky's chat answered {status}: {}", message_of(&body)),
        }
    }

    /// **Renew a session** (`com.atproto.server.refreshSession`, #892 PR 2)
    /// with its refresh token as the bearer. Bluesky rotates it: the old one
    /// is spent.
    pub fn refresh(&self, pds: &str, refresh: &Secret) -> Result<Tokens, CallError> {
        let a = self
            .exchange(
                reqwest::Method::POST,
                &format!("{pds}/xrpc/com.atproto.server.refreshSession"),
                Some(refresh),
                false,
                None,
                ANSWER_LIMIT,
            )
            .map_err(unanswered)?;
        let v = judged(a)?;
        match (v["accessJwt"].as_str(), v["refreshJwt"].as_str()) {
            (Some(access), Some(refresh)) => Ok(Tokens {
                access: Secret::from(access),
                refresh: Secret::from(refresh),
            }),
            _ => Err(CallError::Refused("its answer had no session".into())),
        }
    }

    /// **One read** (#892 PR 2): a GET of `nsid` at the PDS, bearing the
    /// access token, its query encoded -- a search's words are anyone's --
    /// and through Bluesky's chat when `chat`.
    pub fn get(
        &self,
        pds: &str,
        access: &Secret,
        nsid: &str,
        query: &[(&str, &str)],
        chat: bool,
    ) -> Result<serde_json::Value, CallError> {
        let mut url = reqwest::Url::parse(&format!("{pds}/xrpc/{nsid}"))
            .map_err(|e| CallError::Refused(format!("no such address: {e}")))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        let a = self
            .exchange(
                reqwest::Method::GET,
                url.as_str(),
                Some(access),
                chat,
                None,
                READ_LIMIT,
            )
            .map_err(unanswered)?;
        judged(a)
    }

    /// **One write** (#892 PR 3a): a procedure -- a POST of `body` as JSON to
    /// `nsid` at the PDS, bearing the access token, through Bluesky's chat
    /// when `chat` -- judged as a read is.
    pub fn post(
        &self,
        pds: &str,
        access: &Secret,
        nsid: &str,
        body: &serde_json::Value,
        chat: bool,
    ) -> Result<serde_json::Value, CallError> {
        let a = self
            .exchange(
                reqwest::Method::POST,
                &format!("{pds}/xrpc/{nsid}"),
                Some(access),
                chat,
                Some((body.to_string().into_bytes(), "application/json")),
                READ_LIMIT,
            )
            .map_err(unanswered)?;
        judged(a)
    }

    /// **Upload a blob** (#892 PR 3b): `bytes` as they are, with their
    /// media type, to `com.atproto.repo.uploadBlob` -- the answer names the
    /// blob a record embeds.
    pub fn upload(
        &self,
        pds: &str,
        access: &Secret,
        bytes: &[u8],
        mime: &str,
    ) -> Result<serde_json::Value, CallError> {
        let a = self
            .exchange(
                reqwest::Method::POST,
                &format!("{pds}/xrpc/com.atproto.repo.uploadBlob"),
                Some(access),
                false,
                Some((bytes.to_vec(), mime)),
                READ_LIMIT,
            )
            .map_err(unanswered)?;
        judged(a)
    }

    /// One call: its status and body. No redirects, so a token is never
    /// carried to another host.
    fn send(
        &self,
        method: reqwest::Method,
        url: &str,
        bearer: Option<&Secret>,
        chat: bool,
        body: Option<String>,
    ) -> Result<(u16, String)> {
        let body = body.map(|b| (b.into_bytes(), "application/json"));
        self.exchange(method, url, bearer, chat, body, ANSWER_LIMIT)
            .map(|a| (a.status, a.body))
    }

    /// [`Self::send`], with when a rate limit resets (#892 PR 2).
    fn exchange(
        &self,
        method: reqwest::Method,
        url: &str,
        bearer: Option<&Secret>,
        chat: bool,
        body: Option<(Vec<u8>, &str)>,
        limit: usize,
    ) -> Result<Answered> {
        let client = reqwest::blocking::Client::builder()
            .timeout(self.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building the HTTP client")?;
        let mut req = client.request(method, url);
        if let Some(b) = bearer {
            // `expose` here and nowhere else: this is where it has to be sent.
            req = req.bearer_auth(b.expose());
        }
        if chat {
            req = req.header("atproto-proxy", CHAT_PROXY);
        }
        if let Some((bytes, kind)) = body {
            req = req.header("content-type", kind).body(bytes);
        }
        let mut resp = req
            .send()
            .with_context(|| format!("asking {}", host_of(url)))?;
        let status = resp.status().as_u16();
        let reset = resp
            .headers()
            .get("ratelimit-reset")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        // Read a chunk at a time, to a limit and a deadline (#892 review).
        let deadline = std::time::Instant::now() + self.timeout;
        let text = crate::http::read_bounded(
            &mut resp,
            host_of(url),
            deadline,
            self.timeout,
            limit as u64,
        )?;
        Ok(Answered {
            status,
            body: text,
            reset,
        })
    }
}

pub use crate::atproto::handle;

/// **An app password as Bluesky shows it**: four groups of four letters or
/// digits joined by hyphens, lower-cased. `None` for anything else.
pub fn app_password(s: &str) -> Option<String> {
    let t = s.trim().to_ascii_lowercase();
    let groups: Vec<&str> = t.split('-').collect();
    let ok = groups.len() == 4
        && groups
            .iter()
            .all(|g| g.len() == 4 && g.chars().all(|c| c.is_ascii_alphanumeric()));
    ok.then_some(t)
}

/// **Where `did`'s document is**: a `did:plc` -- lower-case letters and
/// digits -- at the directory, a `did:web` at its own host, a domain name.
/// `None` for any other kind or shape: the DID is whatever the handle's
/// owner says, and nothing of a path, user, address or query may ride in it
/// (#892 review).
fn did_document(plc: &str, did: &str) -> Option<String> {
    if let Some(id) = did.strip_prefix("did:plc:") {
        let ok = !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        ok.then(|| format!("{plc}/{did}"))
    } else {
        did.strip_prefix("did:web:")
            .filter(|host| {
                handle(host).as_deref() == Some(*host) && host.parse::<std::net::IpAddr>().is_err()
            })
            .map(|host| format!("https://{host}/.well-known/did.json"))
    }
}

/// **The PDS a password may be sent to**, as `https://host[:port]` (#892
/// review). A DID document is whatever the handle's owner says, so its
/// endpoint must be https -- never the password in the clear -- at a domain
/// name, with no user, path, query or fragment, any of which could aim the
/// login at an address of the harness's own network. `plain_http` lets a
/// stand-in's `http://127.0.0.1:…` through, for tests.
fn pds_endpoint(endpoint: &str, plain_http: bool) -> Option<String> {
    let u = reqwest::Url::parse(endpoint).ok()?;
    let host = u.host_str()?;
    let a_name =
        host.contains('.') && !host.starts_with('[') && host.parse::<std::net::IpAddr>().is_err();
    let scheme = match u.scheme() {
        "https" => a_name,
        "http" => plain_http,
        _ => false,
    };
    let bare = u.username().is_empty()
        && u.password().is_none()
        && u.path() == "/"
        && u.query().is_none()
        && u.fragment().is_none();
    (scheme && bare).then(|| u.origin().ascii_serialization())
}

/// The PDS a DID document names: its `#atproto_pds` service's endpoint,
/// as written -- [`pds_endpoint`] says whether a password may go there.
fn pds_of(doc: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(doc).ok()?;
    v["service"].as_array()?.iter().find(|s| {
        s["id"]
            .as_str()
            .is_some_and(|id| id.ends_with("#atproto_pds"))
    })?["serviceEndpoint"]
        .as_str()
        .map(str::to_string)
}

fn field(body: &str, name: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(body).ok()?[name]
        .as_str()
        .map(str::to_string)
}

/// Bluesky's own words for a refusal: its `message`, or the start of what
/// it sent.
fn message_of(body: &str) -> String {
    field(body, "message").unwrap_or_else(|| body.chars().take(200).collect())
}

fn answered(status: u16, body: &str) -> LoginError {
    LoginError::Unavailable(format!("it answered {status}: {}", message_of(body)))
}

/// **What one call got back**: its status, its body, and -- rate-limited --
/// when the limit resets, in seconds since the epoch.
struct Answered {
    status: u16,
    body: String,
    reset: Option<u64>,
}

/// **Why a call got no answer to judge**: past its limit, or not reached.
fn unanswered(e: anyhow::Error) -> CallError {
    if e.chain().any(|c| c.is::<crate::http::TooLong>()) {
        CallError::TooLong
    } else {
        CallError::Unreachable(format!("{e:#}"))
    }
}

/// An answer as a read sees it (#892 PR 2): its JSON, or why not.
fn judged(a: Answered) -> Result<serde_json::Value, CallError> {
    match a.status {
        // A write may answer with no body: nothing to read, not a refusal.
        200 if a.body.trim().is_empty() => Ok(serde_json::Value::Null),
        200 => serde_json::from_str(&a.body)
            .map_err(|e| CallError::Refused(format!("its answer: {e}"))),
        401 => Err(CallError::Expired),
        400 if matches!(
            field(&a.body, "error").as_deref(),
            Some("ExpiredToken" | "InvalidToken")
        ) =>
        {
            Err(CallError::Expired)
        }
        400 if field(&a.body, "error").as_deref() == Some("RecordNotFound") => {
            Err(CallError::NotFound)
        }
        429 => {
            let now = crate::now();
            let minutes = a
                .reset
                .map_or(5, |r| r.saturating_sub(now).div_ceil(60).max(1));
            Err(CallError::Busy { minutes })
        }
        s @ 500..=599 => Err(CallError::Down(s)),
        s => Err(CallError::Refused(format!(
            "it answered {s}: {}",
            message_of(&a.body)
        ))),
    }
}

/// The host of `url`, for an error: never its query.
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

/// **A stand-in Bluesky** (#892) on a local port, for tests here and in the
/// harness: it answers each request as `answer` says for its method, path
/// and body, and keeps what it was sent. Never a real network.
#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// One request the stand-in was sent.
    #[derive(Clone, Debug)]
    pub struct Seen {
        pub method: String,
        pub path: String,
        /// Lower-cased names.
        pub headers: Vec<(String, String)>,
        pub body: String,
        /// The body as it came, for one that is not text (#892 PR 3b).
        pub bytes: Vec<u8>,
    }

    pub struct Fake {
        /// `http://127.0.0.1:<port>`.
        pub url: String,
        pub seen: Arc<Mutex<Vec<Seen>>>,
        listener: Option<TcpListener>,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Fake {
        /// Bound, and not answering yet: its `url` is known first, so the
        /// answers can name it.
        pub fn new() -> Fake {
            let l = TcpListener::bind("127.0.0.1:0").expect("a local port");
            let url = format!("http://{}", l.local_addr().expect("its address"));
            Fake {
                url,
                seen: Arc::default(),
                listener: Some(l),
            }
        }

        /// Answer each request with `answer(method, path, body)`'s status and
        /// JSON body.
        pub fn start(
            self,
            answer: impl Fn(&str, &str, &str) -> (u16, String) + Send + 'static,
        ) -> Fake {
            self.start_with_headers(move |m, p, b| {
                let (status, out) = answer(m, p, b);
                (status, Vec::new(), out)
            })
        }

        /// [`Self::start`], with headers of the answer's own -- a rate limit's
        /// `ratelimit-reset` (#892 PR 2).
        pub fn start_with_headers(
            mut self,
            answer: impl Fn(&str, &str, &str) -> (u16, Vec<(String, String)>, String) + Send + 'static,
        ) -> Fake {
            let l = self.listener.take().expect("started once");
            let seen = self.seen.clone();
            std::thread::spawn(move || {
                for s in l.incoming() {
                    let Ok(mut s) = s else { break };
                    let Ok(c) = s.try_clone() else { continue };
                    let mut r = BufReader::new(c);
                    let mut first = String::new();
                    if r.read_line(&mut first).unwrap_or(0) == 0 {
                        continue;
                    }
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("").to_string();
                    let path = parts.next().unwrap_or("").to_string();
                    let mut headers = Vec::new();
                    let mut len = 0usize;
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            break;
                        }
                        let t = line.trim_end();
                        if t.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = t.split_once(':') {
                            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
                            if k == "content-length" {
                                len = v.parse().unwrap_or(0);
                            }
                            headers.push((k, v));
                        }
                    }
                    let mut body = vec![0u8; len];
                    let _ = r.read_exact(&mut body);
                    let bytes = body.clone();
                    let body = String::from_utf8_lossy(&body).into_owned();
                    let (status, extra, out) = answer(&method, &path, &body);
                    let extra: String =
                        extra.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                    seen.lock().unwrap_or_else(|e| e.into_inner()).push(Seen {
                        method,
                        path,
                        headers,
                        body,
                        bytes,
                    });
                    let _ = write!(
                        s,
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{out}",
                        out.len()
                    );
                }
            });
            self
        }

        /// A stand-in that takes each connection and never answers.
        pub fn silent() -> Fake {
            let mut f = Fake::new();
            let l = f.listener.take().expect("a listener");
            std::thread::spawn(move || {
                let mut held = Vec::new();
                for s in l.incoming() {
                    match s {
                        Ok(s) => held.push(s),
                        Err(_) => break,
                    }
                }
            });
            f
        }

        /// What it was sent, so far.
        pub fn seen(&self) -> Vec<Seen> {
            self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }
    }
}

#[cfg(test)]
mod logging_in {
    use super::fake::Fake;
    use super::*;

    const DID: &str = "did:plc:abc123";
    const PASSWORD: &str = "abcd-efgh-ijkl-mn12";

    /// A stand-in Bluesky where yuki.bsky.social logs in with [`PASSWORD`],
    /// its PDS the stand-in itself, and listing conversations answers `dms`.
    fn bluesky(dms: u16) -> Fake {
        bluesky_as(dms, DID, "yuki.bsky.social", 0)
    }

    /// [`bluesky`], whose login answers for `did` and `handle`, and whose
    /// answer to resolving yuki's handle is padded with `pad` bytes.
    fn bluesky_as(dms: u16, did: &'static str, handle: &'static str, pad: usize) -> Fake {
        let f = Fake::new();
        let url = f.url.clone();
        f.start(move |method, path, body| {
            if path == "/xrpc/com.atproto.identity.resolveHandle?handle=yuki.bsky.social" {
                (
                    200,
                    serde_json::json!({"did": DID, "pad": "x".repeat(pad)}).to_string(),
                )
            } else if path.starts_with("/xrpc/com.atproto.identity.resolveHandle") {
                (
                    400,
                    r#"{"error":"InvalidRequest","message":"Unable to resolve handle"}"#.into(),
                )
            } else if path == format!("/plc/{DID}") {
                (
                    200,
                    format!(
                        r##"{{"id":"{DID}","service":[{{"id":"#atproto_pds","type":"AtprotoPersonalDataServer","serviceEndpoint":"{url}"}}]}}"##
                    ),
                )
            } else if method == "POST" && path == "/xrpc/com.atproto.server.createSession" {
                if body.contains(PASSWORD) && body.contains(DID) {
                    (
                        200,
                        serde_json::json!({"did": did, "handle": handle,
                            "accessJwt": "ACCESS-TOKEN", "refreshJwt": "REFRESH-TOKEN"})
                        .to_string(),
                    )
                } else {
                    (
                        401,
                        r#"{"error":"AuthenticationRequired","message":"Invalid identifier or password"}"#
                            .into(),
                    )
                }
            } else if path == "/xrpc/chat.bsky.convo.listConvos?limit=1" {
                if dms == 200 {
                    (200, r#"{"convos":[]}"#.into())
                } else {
                    (dms, r#"{"error":"InvalidToken","message":"Bad token scope"}"#.into())
                }
            } else {
                (404, r#"{"error":"NotFound"}"#.into())
            }
        })
    }

    fn client(f: &Fake) -> Client {
        Client::stand_in(&f.url, Duration::from_secs(5))
    }

    /// **The PDS is the one its DID document names**, and the password goes
    /// in the login's body and nowhere else.
    #[test]
    fn a_login_finds_the_pds_and_sends_the_password_only_in_its_body() {
        let f = bluesky(200);
        let l = client(&f)
            .log_in("yuki.bsky.social", &Secret::from(PASSWORD))
            .expect("logged in");
        assert_eq!(l.did, DID);
        assert_eq!(l.handle, "yuki.bsky.social");
        assert_eq!(l.pds, f.url);
        assert_eq!(l.access.expose(), "ACCESS-TOKEN");
        assert_eq!(l.refresh.expose(), "REFRESH-TOKEN");
        let seen = f.seen();
        let with_it: Vec<&str> = seen
            .iter()
            .filter(|s| {
                s.path.contains(PASSWORD)
                    || s.headers.iter().any(|(_, v)| v.contains(PASSWORD))
                    || s.body.contains(PASSWORD)
            })
            .map(|s| s.path.as_str())
            .collect();
        assert_eq!(with_it, ["/xrpc/com.atproto.server.createSession"]);
        assert!(
            seen.iter()
                .all(|s| !s.headers.iter().any(|(_, v)| v.contains(PASSWORD))),
            "in a header"
        );
    }

    #[test]
    fn a_wrong_password_is_a_wrong_password() {
        let f = bluesky(200);
        let e = client(&f)
            .log_in("yuki.bsky.social", &Secret::from("zzzz-zzzz-zzzz-zzz9"))
            .unwrap_err();
        assert_eq!(e, LoginError::WrongPassword);
    }

    #[test]
    fn an_unknown_handle_is_an_unknown_handle() {
        let f = bluesky(200);
        let e = client(&f)
            .log_in("nobody.bsky.social", &Secret::from(PASSWORD))
            .unwrap_err();
        assert_eq!(e, LoginError::UnknownHandle);
    }

    /// **Bluesky not answering is said, in time, in plain words**: not a
    /// Setup that waits for ever, and not an address or an error's chain on
    /// the card -- those are for the log (#892 review).
    #[test]
    fn bluesky_not_answering_is_unreachable_within_the_timeout() {
        let f = Fake::silent();
        let started = std::time::Instant::now();
        let e = Client::stand_in(&f.url, Duration::from_secs(1))
            .log_in("yuki.bsky.social", &Secret::from(PASSWORD))
            .unwrap_err();
        assert!(matches!(e, LoginError::Unreachable(_)), "{e:?}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            e.said(),
            "Bluesky didn't answer just now. Try again in a few minutes."
        );
    }

    /// **An answer longer than any of Bluesky's is refused** (#892 review),
    /// not read whole into the harness's memory: the server a handle names
    /// is anyone's.
    #[test]
    fn an_answer_too_long_is_refused() {
        let f = bluesky_as(200, DID, "yuki.bsky.social", 2 * ANSWER_LIMIT);
        let e = client(&f)
            .log_in("yuki.bsky.social", &Secret::from(PASSWORD))
            .unwrap_err();
        assert!(matches!(e, LoginError::Unreachable(_)), "{e:?}");
        assert!(
            !f.seen().iter().any(|s| s.path.contains("createSession")),
            "logged in on it"
        );
    }

    /// **The password goes only to a PDS at an https address** (#892
    /// review): a DID document naming `http://…` is refused before the login
    /// is sent, so the password never crosses a network in the clear.
    #[test]
    fn a_pds_that_is_not_https_is_never_sent_the_password() {
        let f = bluesky(200);
        let e = Client::new(&f.url, &format!("{}/plc", f.url), Duration::from_secs(5))
            .log_in("yuki.bsky.social", &Secret::from(PASSWORD))
            .unwrap_err();
        assert!(matches!(e, LoginError::Unavailable(_)), "{e:?}");
        assert!(
            f.seen().iter().all(|s| !s.body.contains(PASSWORD)),
            "the password was sent"
        );
    }

    /// **Where a password may be sent** (#892 review): `https://` at a
    /// domain name, with no user, path, query or fragment -- anything else a
    /// DID document names could aim the login at the harness's own network.
    /// Plain http, to a local address, only for a stand-in.
    #[test]
    fn the_pds_endpoints_a_password_may_be_sent_to() {
        for (e, is) in [
            (
                "https://morel.us-east.host.bsky.network",
                "https://morel.us-east.host.bsky.network",
            ),
            (
                "https://pds.example.com:8443/",
                "https://pds.example.com:8443",
            ),
            ("https://PDS.Example.com", "https://pds.example.com"),
        ] {
            assert_eq!(pds_endpoint(e, false).as_deref(), Some(is), "{e}");
        }
        for e in [
            "http://pds.example.com",
            "https://yuki:pw@pds.example.com",
            "https://pds.example.com/admin",
            "https://pds.example.com?x=1",
            "https://pds.example.com/#x",
            "https://127.0.0.1",
            "https://[::1]:8443",
            "https://localhost",
            "ftp://pds.example.com",
            "pds.example.com",
            "",
        ] {
            assert_eq!(pds_endpoint(e, false), None, "{e}");
        }
        assert_eq!(
            pds_endpoint("http://127.0.0.1:9", true).as_deref(),
            Some("http://127.0.0.1:9")
        );
        assert_eq!(pds_endpoint("http://127.0.0.1:9/pds", true), None);
    }

    /// **The DIDs a handle may resolve to** (#892 review): a `did:plc` of
    /// letters and digits, or a `did:web` at a domain name -- never a path,
    /// a user, an address or a query smuggled into where its document is
    /// looked up.
    #[test]
    fn the_dids_a_handle_may_resolve_to() {
        assert_eq!(
            did_document(PLC, "did:plc:abc123").as_deref(),
            Some("https://plc.directory/did:plc:abc123")
        );
        assert_eq!(
            did_document(PLC, "did:web:pds.example.com").as_deref(),
            Some("https://pds.example.com/.well-known/did.json")
        );
        for did in [
            "did:plc:",
            "did:plc:../x",
            "did:plc:ab/c",
            "did:plc:ABC",
            "did:web:yuki@pds.example.com",
            "did:web:pds.example.com?x",
            "did:web:10.0.0.1",
            "did:web:localhost",
            "did:web:pds.example.com%3A8080",
            "did:key:z6Mk",
        ] {
            assert_eq!(did_document(PLC, did), None, "{did}");
        }
    }

    /// **A session for another account is refused** (#892 review): the
    /// login must answer for the DID the handle resolved to, under a handle
    /// of a handle's shape -- it goes into the log, the facts and chat.
    #[test]
    fn a_session_for_another_account_is_refused() {
        for (did, handle) in [
            ("did:plc:someoneelse", "yuki.bsky.social"),
            (DID, "yuki.bsky.social\nvilago: forged"),
        ] {
            let f = bluesky_as(200, did, handle, 0);
            let e = client(&f)
                .log_in("yuki.bsky.social", &Secret::from(PASSWORD))
                .unwrap_err();
            assert!(matches!(e, LoginError::Unavailable(_)), "{handle:?}: {e:?}");
        }
    }

    /// **Direct messages: allowed when the chat answers, not when it refuses
    /// the app password's scope**, asked through the chat proxy with the
    /// session's token.
    #[test]
    fn dms_are_allowed_when_the_chat_answers_and_not_on_a_scope_refusal() {
        for (dms, allowed) in [(200, true), (401, false), (400, false)] {
            let f = bluesky(dms);
            let c = client(&f);
            let l = c
                .log_in("yuki.bsky.social", &Secret::from(PASSWORD))
                .expect("logged in");
            assert_eq!(c.dms_allowed(&l.pds, &l.access).unwrap(), allowed, "{dms}");
            let asked = f
                .seen()
                .into_iter()
                .find(|s| s.path.contains("listConvos"))
                .expect("asked");
            let header = |name: &str| {
                asked
                    .headers
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.clone())
            };
            assert_eq!(header("atproto-proxy").as_deref(), Some(CHAT_PROXY));
            assert_eq!(
                header("authorization").as_deref(),
                Some("Bearer ACCESS-TOKEN")
            );
        }
    }

    /// **A session is renewed with its refresh token** (#892 PR 2), sent as
    /// the bearer of `refreshSession` and nowhere else; the new pair comes
    /// back.
    #[test]
    fn a_session_is_renewed_with_its_refresh_token() {
        let f = Fake::new().start(|method, path, _| {
            if method == "POST" && path == "/xrpc/com.atproto.server.refreshSession" {
                (
                    200,
                    r#"{"did":"did:plc:abc123","handle":"yuki.bsky.social","accessJwt":"ACCESS-2","refreshJwt":"REFRESH-2"}"#.into(),
                )
            } else {
                (404, r#"{"error":"NotFound"}"#.into())
            }
        });
        let t = client(&f)
            .refresh(&f.url, &Secret::from("REFRESH-1"))
            .expect("renewed");
        assert_eq!(t.access.expose(), "ACCESS-2");
        assert_eq!(t.refresh.expose(), "REFRESH-2");
        let seen = f.seen();
        assert_eq!(seen.len(), 1);
        assert!(seen[0]
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer REFRESH-1"));
    }

    /// **A refresh token Bluesky no longer takes is `Expired`**, so the
    /// harness logs in again; so is an access token that ran out.
    #[test]
    fn a_refused_token_is_expired() {
        let f = Fake::new().start(|_, _, _| {
            (
                400,
                r#"{"error":"ExpiredToken","message":"Token has expired"}"#.into(),
            )
        });
        let c = client(&f);
        assert_eq!(
            c.refresh(&f.url, &Secret::from("R")).unwrap_err(),
            CallError::Expired
        );
        assert_eq!(
            c.get(
                &f.url,
                &Secret::from("A"),
                "app.bsky.feed.getTimeline",
                &[],
                false
            )
            .unwrap_err(),
            CallError::Expired
        );
        let f = Fake::new().start(|_, _, _| (401, r#"{"error":"AuthenticationRequired"}"#.into()));
        assert_eq!(
            client(&f)
                .get(
                    &f.url,
                    &Secret::from("A"),
                    "app.bsky.feed.getTimeline",
                    &[],
                    false
                )
                .unwrap_err(),
            CallError::Expired
        );
    }

    /// **A read is a GET at the PDS with the access token** and its query
    /// encoded -- a search's words are anyone's -- through the chat proxy
    /// only when asked.
    #[test]
    fn a_read_is_a_get_with_its_query_encoded() {
        let f = Fake::new().start(|_, _, _| (200, r#"{"posts":[]}"#.into()));
        let v = client(&f)
            .get(
                &f.url,
                &Secret::from("ACCESS"),
                "app.bsky.feed.searchPosts",
                &[("q", "cats & dogs?"), ("limit", "5")],
                false,
            )
            .expect("read");
        assert_eq!(v["posts"], serde_json::json!([]));
        let s = &f.seen()[0];
        assert_eq!(s.method, "GET");
        assert_eq!(
            s.path,
            "/xrpc/app.bsky.feed.searchPosts?q=cats+%26+dogs%3F&limit=5"
        );
        assert!(s
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer ACCESS"));
        assert!(!s.headers.iter().any(|(k, _)| k == "atproto-proxy"));
        client(&f)
            .get(
                &f.url,
                &Secret::from("ACCESS"),
                "chat.bsky.convo.listConvos",
                &[],
                true,
            )
            .unwrap();
        assert!(f.seen()[1]
            .headers
            .iter()
            .any(|(k, v)| k == "atproto-proxy" && v == CHAT_PROXY));
    }

    /// **A busy Bluesky says when to try again** (spec "Errors"): the
    /// minutes until `ratelimit-reset`, at least one; five when it did not
    /// say.
    #[test]
    fn a_busy_bluesky_says_when_to_try_again() {
        let reset = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 150;
        let f = Fake::new().start_with_headers(move |_, _, _| {
            (
                429,
                vec![("ratelimit-reset".into(), reset.to_string())],
                r#"{"error":"RateLimitExceeded"}"#.into(),
            )
        });
        let e = client(&f)
            .get(
                &f.url,
                &Secret::from("A"),
                "app.bsky.feed.getTimeline",
                &[],
                false,
            )
            .unwrap_err();
        assert_eq!(e, CallError::Busy { minutes: 3 });
        assert_eq!(e.said(), "Bluesky is busy; try again in 3 minutes.");
        let f = Fake::new().start(|_, _, _| (429, "{}".into()));
        let e = client(&f)
            .get(
                &f.url,
                &Secret::from("A"),
                "app.bsky.feed.getTimeline",
                &[],
                false,
            )
            .unwrap_err();
        assert_eq!(e, CallError::Busy { minutes: 5 }, "no header: five minutes");
    }

    /// **Bluesky not answering a read is said plainly**, in time.
    #[test]
    fn a_read_bluesky_does_not_answer_is_unreachable() {
        let f = Fake::silent();
        let e = Client::stand_in(&f.url, Duration::from_secs(1))
            .get(
                &f.url,
                &Secret::from("A"),
                "app.bsky.feed.getTimeline",
                &[],
                false,
            )
            .unwrap_err();
        assert!(matches!(e, CallError::Unreachable(_)), "{e:?}");
        assert_eq!(
            e.said(),
            "Bluesky didn't answer just now. Try again in a few minutes."
        );
    }

    /// **A read is allowed more than a login** (#892 PR 2 review): a busy
    /// thread or a full timeline is far past a login's answer, and is read.
    #[test]
    fn a_read_longer_than_a_login_is_still_read() {
        let body = serde_json::json!({"feed": [], "pad": "x".repeat(2 * ANSWER_LIMIT)}).to_string();
        let f = Fake::new().start(move |_, _, _| (200, body.clone()));
        let v = client(&f)
            .get(
                &f.url,
                &Secret::from("A"),
                "app.bsky.feed.getTimeline",
                &[],
                false,
            )
            .expect("read");
        assert_eq!(v["feed"], serde_json::json!([]));
    }

    /// **A read past even that says to ask for fewer**, not that Bluesky did
    /// not answer -- trying again would never help.
    #[test]
    fn a_read_too_long_says_to_ask_for_fewer() {
        let body = serde_json::json!({"pad": "x".repeat(READ_LIMIT + 1)}).to_string();
        let f = Fake::new().start(move |_, _, _| (200, body.clone()));
        let e = client(&f)
            .get(
                &f.url,
                &Secret::from("A"),
                "app.bsky.feed.getTimeline",
                &[],
                false,
            )
            .unwrap_err();
        assert_eq!(e, CallError::TooLong);
        assert_eq!(
            e.said(),
            "That was more than Bluesky sends at once; ask for fewer."
        );
    }

    /// **Bluesky having trouble is said plainly** (#892 PR 2 review): a 5xx
    /// is not a refusal, and its error page is never said.
    #[test]
    fn bluesky_having_trouble_is_said_plainly() {
        let f = Fake::new().start(|_, _, _| (502, "<html><body>Bad Gateway</body></html>".into()));
        let e = client(&f)
            .get(
                &f.url,
                &Secret::from("A"),
                "app.bsky.feed.getTimeline",
                &[],
                false,
            )
            .unwrap_err();
        assert_eq!(e, CallError::Down(502));
        assert_eq!(
            e.said(),
            "Bluesky had a problem answering just now; try again in a few minutes."
        );
    }

    /// **A write is a POST of its body as JSON, with the access token**
    /// (#892 PR 3a), at the PDS; through Bluesky's chat only when asked; an
    /// answer with no body is no answer to read, not a refusal.
    #[test]
    fn a_write_posts_its_body_with_the_access_token() {
        let f = Fake::new().start(|_, _, _| (200, r#"{"commit":{}}"#.into()));
        let body = serde_json::json!({"repo": "did:plc:yuki1", "writes": []});
        let v = client(&f)
            .post(
                &f.url,
                &Secret::from("ACCESS"),
                "com.atproto.repo.applyWrites",
                &body,
                false,
            )
            .expect("written");
        assert_eq!(v["commit"], serde_json::json!({}));
        let s = &f.seen()[0];
        assert_eq!(s.method, "POST");
        assert_eq!(s.path, "/xrpc/com.atproto.repo.applyWrites");
        assert!(s
            .headers
            .iter()
            .any(|(k, v)| k == "content-type" && v == "application/json"));
        assert!(s
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer ACCESS"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&s.body).unwrap(),
            body
        );
        assert!(!s.headers.iter().any(|(k, _)| k == "atproto-proxy"));
        let f = Fake::new().start(|_, _, _| (200, String::new()));
        let v = client(&f)
            .post(
                &f.url,
                &Secret::from("A"),
                "chat.bsky.convo.sendMessage",
                &body,
                true,
            )
            .expect("sent");
        assert_eq!(v, serde_json::Value::Null);
        assert!(f.seen()[0]
            .headers
            .iter()
            .any(|(k, v)| k == "atproto-proxy" && v == CHAT_PROXY));
    }

    /// **A record that is not there is its own error** (#892 PR 3a review),
    /// apart from any other refusal: only it means a write may go ahead.
    #[test]
    fn a_record_not_found_is_its_own_error() {
        let f = Fake::new().start(|_, _, _| {
            (
                400,
                r#"{"error":"RecordNotFound","message":"Could not locate record"}"#.into(),
            )
        });
        let e = client(&f)
            .get(
                &f.url,
                &Secret::from("A"),
                "com.atproto.repo.getRecord",
                &[],
                false,
            )
            .unwrap_err();
        assert_eq!(e, CallError::NotFound);
        let f = Fake::new()
            .start(|_, _, _| (400, r#"{"error":"InvalidRequest","message":"bad"}"#.into()));
        let e = client(&f)
            .get(
                &f.url,
                &Secret::from("A"),
                "com.atproto.repo.getRecord",
                &[],
                false,
            )
            .unwrap_err();
        assert!(matches!(e, CallError::Refused(_)), "{e:?}");
    }

    /// **A blob is uploaded as its bytes** (#892 PR 3b), with its media type
    /// and the access token; the answer names the blob.
    #[test]
    fn a_blob_is_posted_as_its_bytes() {
        let f = Fake::new().start(|_, _, _| {
            (
                200,
                r#"{"blob":{"$type":"blob","ref":{"$link":"bafkblob"},"mimeType":"image/jpeg","size":4}}"#
                    .into(),
            )
        });
        let bytes = [0xFFu8, 0xD8, 0x00, 0xD9];
        let v = client(&f)
            .upload(&f.url, &Secret::from("ACCESS"), &bytes, "image/jpeg")
            .expect("uploaded");
        assert_eq!(v["blob"]["ref"]["$link"], "bafkblob");
        let s = &f.seen()[0];
        assert_eq!(s.method, "POST");
        assert_eq!(s.path, "/xrpc/com.atproto.repo.uploadBlob");
        assert!(s
            .headers
            .iter()
            .any(|(k, v)| k == "content-type" && v == "image/jpeg"));
        assert!(s
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v == "Bearer ACCESS"));
        assert_eq!(s.bytes, bytes);
    }

    #[test]
    fn a_login_printed_shows_no_token() {
        let f = bluesky(200);
        let l = client(&f)
            .log_in("yuki.bsky.social", &Secret::from(PASSWORD))
            .expect("logged in");
        let printed = format!("{l:?}");
        assert!(
            !printed.contains("ACCESS-TOKEN") && !printed.contains("REFRESH-TOKEN"),
            "{printed}"
        );
    }

    #[test]
    fn the_shapes_of_a_handle_and_an_app_password() {
        assert_eq!(
            handle("@Yuki.BSKY.social").as_deref(),
            Some("yuki.bsky.social")
        );
        assert_eq!(
            handle(" yuki.example.com ").as_deref(),
            Some("yuki.example.com")
        );
        for not in [
            "yuki",
            "yuki..bsky.social",
            "yuki bsky.social",
            ".yuki.social",
            "yuki.social.",
            "",
            "@",
        ] {
            assert_eq!(handle(not), None, "{not:?}");
        }
        assert_eq!(
            app_password(" ABCD-efgh-1234-ijkl ").as_deref(),
            Some("abcd-efgh-1234-ijkl")
        );
        for not in [
            "abcd-efgh-1234",
            "abcd-efgh-1234-ijk!",
            "abcdefgh1234ijkl",
            "abcd-efgh-1234-ijklm",
        ] {
            assert_eq!(app_password(not), None, "{not:?}");
        }
    }

    /// A did:web names its own document's place; a did:plc, the directory's.
    #[test]
    fn where_a_did_document_is() {
        assert_eq!(
            did_document("https://plc.directory", "did:plc:abc").as_deref(),
            Some("https://plc.directory/did:plc:abc")
        );
        assert_eq!(
            did_document("https://plc.directory", "did:web:example.com").as_deref(),
            Some("https://example.com/.well-known/did.json")
        );
        assert_eq!(did_document("https://plc.directory", "did:key:z6M"), None);
    }
}
