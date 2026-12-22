//! **Signing in on another device** (RFC 8628's device grant; Ponto step
//! 13b, the design's "OAuth without a callback", 1): a catalog entry with a
//! `DeviceSignIn` is connected by the person saying yes on the provider's
//! own page, instead of pasting a key.
//!
//! 1. **`ponto.sign_in`** from the person's own seat card, in their
//!    one-to-one ([`on_seat_updates`]): the entry, and their rule and groups
//!    switch. The harness asks the entry's device endpoint for codes, on the
//!    project's client id or the install's operator's ([`client_id`]).
//! 2. **`ponto.code`** to the card: the code to type and where, the
//!    provider's own page ([`read_codes`]). Never the device code, which
//!    stays here.
//! 3. **The harness polls** the token endpoint at the interval the provider
//!    gave, five seconds slower at each `slow_down`, until the person says
//!    yes or no or the codes run out ([`wait`], [`read_poll`]).
//! 4. **The tokens go to the connection, never to an agent** ([`finish`]):
//!    the access token is its secret, as a pasted key is, and a refresh
//!    token, when the provider gives one, its grant (`ponto::grant::link`),
//!    which step 12's refresh owner keeps alive. The entry's own test says
//!    who signed in, through the way out. The card is answered
//!    `ponto.result`, and the chat is told what agents see and may do, as
//!    for a pasted key.
//!
//! **Through the way out** ([`WayOut`]; j9 on #1413, as the refresh owner's
//! exchange goes): each request on a grant of its own, so the way out's
//! hosts, its private-address and metadata refusals, and Setup's list of
//! calls hold for the device and token endpoints too. The device code and
//! the tokens are in the bodies, which the way out never fills, and nothing
//! is placed, so its answers come back as they were. No redirects, 15
//! seconds, and only to the endpoints the entry names, which
//! `DeviceSignIn::check` keeps on its hosts. Never a token, the device code
//! or the provider's own words in a log or on the card.
//!
//! **One sign-in per person and entry** at a time: starting again ends the
//! one before at its next poll ([`turn`]).
//!
//! **Signing in again** -- a pasted key swapped for a sign-in, or one whose
//! grant died -- keeps the connection's rule and groups switch, as Replace
//! key does.

use crate::ponto_refresh;
use crate::ponto_setup::Kept;
use crate::proxy::NotSent;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vilago_core::ponto::catalog::{self, Choices, DeviceSignIn, Entry};
use vilago_core::ponto::grant::{self, Fresh, Grant};
use vilago_core::ponto::{self, Description, Host, Id};
use vilago_core::{HumanId, Secret};
use vilago_home::here::Here;

/// **How much slower each `slow_down` makes the polling** (RFC 8628 §3.5).
const SLOWER: u64 = 5;
/// The interval when the provider gives none (§3.2).
const INTERVAL: u64 = 5;
/// The longest interval kept, whatever the provider asks.
const INTERVAL_MAX: u64 = 60;
/// **The longest a sign-in waits**, whatever the provider says: GitHub's
/// codes and Microsoft's last 15 minutes.
const LIFE_MAX: u64 = 30 * 60;
/// The longest code to type that's shown.
const USER_CODE_MAX: usize = 32;
/// RFC 8628 §3.4's grant type.
const DEVICE_CODE: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// The longest one request takes.
const TIMEOUT: Duration = Duration::from_secs(15);
/// The most of an answer read.
const ANSWER_MAX: usize = 64 * 1024;
/// **What the grant takes in place of a key not made yet**: nothing is placed,
/// so it goes nowhere.
const NO_KEY_YET: &str = "vilago-sign-in-has-no-key-yet";

/// **The provider, as a sign-in talks to it**: its endpoints, and the clock,
/// so a test stands in for both.
pub(crate) trait Provider: Send + Sync {
    /// POST `form` to `url`, for a sign-in to `d`: the answer's status and
    /// body.
    fn post(&self, d: &Description, url: &str, form: &[(&str, &str)]) -> Result<(u16, Vec<u8>)>;
    /// **GET `url`**, for a sign-in to `d` (step 14): a server's metadata,
    /// vilago's client document.
    fn get(&self, d: &Description, url: &str) -> Result<(u16, Vec<u8>)> {
        let _ = (d, url);
        bail!("this provider only takes a form")
    }
    /// **POST `body` as JSON to `url`**, for a sign-in to `d` (step 11): a
    /// client's registration (RFC 7591).
    fn post_json(
        &self,
        d: &Description,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<(u16, Vec<u8>)> {
        let _ = (d, url, body);
        bail!("this provider only takes a form")
    }
    /// **POST an MCP `initialize` to `url` with no token**, for a probe of
    /// `d` (step 11c): the status, and a `WWW-Authenticate` header.
    fn initialize(&self, d: &Description, url: &str) -> Result<(u16, Option<String>)> {
        let _ = (d, url);
        bail!("this provider only takes a form")
    }
    fn now(&self) -> u64 {
        vilago_core::now()
    }
    fn sleep(&self, d: Duration) {
        std::thread::sleep(d)
    }
}

/// **The provider, through the way out** (j9 on #1413, as the refresh owner's
/// exchange goes): the harness's own request, asking for JSON, on a grant of
/// its own -- `setup.<person>.<nonce>`, the connection to be alone, its
/// endpoint's POST a read for it alone, revoked after. The form goes in the
/// body and nothing is placed (`Through::placed`), so the codes and the
/// tokens come back as they were. Blocking, on a sign-in's own blocking
/// thread, on the runtime's handle.
pub(crate) struct WayOut {
    pub(crate) home: PathBuf,
    pub(crate) person: HumanId,
    pub(crate) rt: tokio::runtime::Handle,
}

impl Provider for WayOut {
    fn post(&self, d: &Description, url: &str, form: &[(&str, &str)]) -> Result<(u16, Vec<u8>)> {
        self.send(d, url, outgoing(url, form), through(url))
    }

    /// **A GET, through the way out** (step 14), as its POSTs go: a read
    /// anyway, with nothing placed.
    fn get(&self, d: &Description, url: &str) -> Result<(u16, Vec<u8>)> {
        let req = crate::proxy::Outgoing {
            method: reqwest::Method::GET,
            url: url.to_string(),
            headers: vec![
                ("accept".into(), "application/json".into()),
                ("user-agent".into(), "vilago".into()),
            ],
            body: None,
        };
        let t = crate::proxy::Through {
            name: "setup",
            reads: vec![],
            within: TIMEOUT,
            placed: false,
        };
        self.send(d, url, req, t)
    }

    /// **A JSON POST, through the way out** (step 11), as its forms go.
    fn post_json(
        &self,
        d: &Description,
        url: &str,
        body: &serde_json::Value,
    ) -> Result<(u16, Vec<u8>)> {
        let mut req = outgoing(url, &[]);
        for h in req.headers.iter_mut().filter(|(k, _)| k == "content-type") {
            h.1 = "application/json".into();
        }
        req.body = Some(serde_json::to_vec(body)?);
        self.send(d, url, req, through(url))
    }

    /// **An `initialize`, through the way out** (step 11c), as an MCP
    /// server's first call goes, with nothing placed: the server's endpoint
    /// a read, as for its tools. Not kept in Setup's calls: the server
    /// isn't connected yet.
    fn initialize(&self, d: &Description, url: &str) -> Result<(u16, Option<String>)> {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": crate::mcp_remote::PROTOCOL, "capabilities": {},
            "clientInfo": {"name": "vilago", "version": env!("CARGO_PKG_VERSION")}}});
        let req = crate::proxy::Outgoing {
            method: reqwest::Method::POST,
            url: url.to_string(),
            headers: vec![
                ("content-type".into(), "application/json".into()),
                (
                    "accept".into(),
                    "application/json, text/event-stream".into(),
                ),
                ("user-agent".into(), "vilago".into()),
            ],
            body: Some(body.to_string().into_bytes()),
        };
        let a = self.answered(d, req, through(url))?;
        let asked = a
            .headers
            .iter()
            .find(|(k, _)| k == "www-authenticate")
            .map(|(_, v)| v.clone());
        Ok((a.status, asked))
    }
}

impl WayOut {
    /// `req`, sent as `t` says for `d`, with nothing of a key's placed.
    fn answered(
        &self,
        d: &Description,
        req: crate::proxy::Outgoing,
        t: crate::proxy::Through,
    ) -> Result<crate::proxy::Answered> {
        let sent = self.rt.block_on(crate::proxy::send_through(
            &self.home,
            &self.person,
            d,
            &Secret::from(NO_KEY_YET),
            req,
            t,
        ));
        match sent {
            Ok(a) => Ok(a),
            Err(NotSent::Off) => bail!("the way out isn't running"),
            Err(NotSent::Refused(why)) => bail!("the way out refused it: {why}"),
            Err(NotSent::Failed(why)) => bail!("it couldn't be reached: {why}"),
        }
    }

    fn send(
        &self,
        d: &Description,
        url: &str,
        req: crate::proxy::Outgoing,
        t: crate::proxy::Through,
    ) -> Result<(u16, Vec<u8>)> {
        let method = req.method.clone();
        let a = self.answered(d, req, t)?;
        if kept_for_setup(&a.body) {
            crate::ponto_calls::kept_by(
                &self.home,
                &self.person,
                d.id.as_str(),
                method.as_str(),
                url,
                a.status,
                "setup",
            );
        }
        if a.cut || a.body.len() > ANSWER_MAX {
            bail!("its answer is longer than {ANSWER_MAX} bytes");
        }
        Ok((a.status, a.body))
    }
}

/// **The request [`WayOut`] sends**: `form`, POSTed to `url`.
fn outgoing(url: &str, form: &[(&str, &str)]) -> crate::proxy::Outgoing {
    crate::proxy::Outgoing {
        method: reqwest::Method::POST,
        url: url.to_string(),
        headers: vec![
            ("accept".into(), "application/json".into()),
            (
                "content-type".into(),
                "application/x-www-form-urlencoded".into(),
            ),
            ("user-agent".into(), "vilago".into()),
        ],
        body: Some(crate::proxy::form_body(form)),
    }
}

/// **How [`WayOut`] goes**: as Setup's, its endpoint's POST a read, within
/// [`TIMEOUT`], nothing placed.
fn through(url: &str) -> crate::proxy::Through {
    crate::proxy::Through {
        name: "setup",
        reads: vec![format!("POST {}", crate::mcp_remote::endpoint_route(url))],
        within: TIMEOUT,
        placed: false,
    }
}

/// **Whether Setup's calls keep an answer**: the code's request and the poll
/// that ends a sign-in, never one the person hasn't answered yet, which would
/// bury the list every few seconds.
fn kept_for_setup(body: &[u8]) -> bool {
    let code = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").map(plain_code));
    !matches!(code.as_deref(), Some("authorization_pending" | "slow_down"))
}

/// **Whose app a sign-in signs in to**: the install's operator's, when
/// `config.toml`'s `[ponto.client_ids]` names one for the entry, else the
/// project's in this build. `None`, and no sign-in offered, with neither.
pub(crate) fn client_id(home: &Path, e: &Entry) -> Option<String> {
    let s = e.device.as_ref()?;
    operators(home)
        .remove(e.id().as_str())
        .or_else(|| s.client_id.clone())
}

/// **`[ponto.client_ids]`, alone**: read without the rest of `config.toml`,
/// which `Config::load` validates for turns, so a sign-in doesn't depend on
/// the providers being right. Empty with none.
fn operators(home: &Path) -> std::collections::BTreeMap<String, String> {
    #[derive(serde::Deserialize)]
    struct OnlyPonto {
        #[serde(default)]
        ponto: Option<crate::config::PontoSection>,
    }
    std::fs::read_to_string(crate::config::Config::path(home))
        .ok()
        .and_then(|t| toml::from_str::<OnlyPonto>(&t).ok())
        .and_then(|c| c.ponto)
        .map(|p| p.client_ids)
        .unwrap_or_default()
}

/// **The install's operator's app `name`, for a sign-in through the
/// browser** (#1503): its client id, from `[ponto.client_ids]`, and its
/// secret, from the install's own `secrets/ponto-<name>` ([`app_secret`]).
/// `None` until both are there and the id is a plain one, and then the
/// entries it serves aren't signed in to.
pub(crate) fn operators_app(home: &Path, name: &str) -> Option<(String, Secret)> {
    let id = operators(home).remove(name)?;
    let plain = !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    let secret = std::fs::read_to_string(app_secret(home, name)).ok()?;
    let secret = secret.trim();
    (plain && !secret.is_empty() && !secret.contains(char::is_whitespace))
        .then(|| (id, Secret::from(secret.to_string())))
}

/// **Where the operator's app `name` keeps its secret**: the install's own
/// `secrets/`, which no agent reaches, as `ponto-<name>`.
pub(crate) fn app_secret(home: &Path, name: &str) -> PathBuf {
    vilago_core::secrets::shared_dir(home).join(format!("ponto-{name}"))
}

/// **The secret a refresh of connection `c` sends** (#1503): its catalog
/// entry's operator's app's, where it's signed in through the browser on
/// one; `None` for every other.
pub(crate) fn refresh_secret(home: &Path, c: &ponto::Connection) -> Option<Secret> {
    refresh_secret_in(home, c, catalog::find)
}

// Exercise the operator's app without adding Gmail to the service list.
#[cfg(test)]
pub(crate) fn refresh_secret_with_google(home: &Path, c: &ponto::Connection) -> Option<Secret> {
    refresh_secret_in(home, c, |id| match id {
        "gmail" => Some(catalog::google_gmail_mcp()),
        _ => catalog::find(id),
    })
}

fn refresh_secret_in(
    home: &Path,
    c: &ponto::Connection,
    find: impl FnOnce(&str) -> Option<Entry>,
) -> Option<Secret> {
    if c.description.origin != ponto::Origin::Catalog
        || c.description.engine != ponto::Engine::CodeWithPkce
    {
        return None;
    }
    let app = find(c.description.id.as_str())?.code?.operators_app?;
    operators_app(home, &app.name).map(|(_, s)| s)
}

/// Whether the way out runs: Setup's check, which says who signed in, goes
/// through it.
pub(crate) fn way_out(home: &Path) -> bool {
    #[cfg(test)]
    if crate::ponto_device::stand_ins(home)
        .way_out
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(home)
    {
        return true;
    }
    crate::proxy::is_running(home)
}

/// **This module's test stand-ins, the install's** (#1700, after #1661's
/// steps): what were test-only statics keyed by home, each read through its
/// install now, its key as before.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct StandIns {
    /// **Homes whose way out runs, standing in for it** ([`way_out`]).
    pub(crate) way_out: Mutex<std::collections::HashSet<PathBuf>>,
    /// **What a home's card taps sign in through, in place of [`WayOut`]**
    /// (#1701, j2 on #1774): a test's provider, so a tap through
    /// [`on_seat_updates`] reaches no network.
    pub(crate) provider: Mutex<HashMap<PathBuf, Arc<dyn Provider>>>,
}

/// `home`'s [`StandIns`].
#[cfg(test)]
pub(crate) fn stand_ins(home: &Path) -> &'static StandIns {
    vilago_core::install::Install::of(home).get::<StandIns>()
}

/// **The entry as a sign-in uses it**: with the client id it signs in on.
fn with_client(home: &Path, mut e: Entry) -> Entry {
    let id = client_id(home, &e);
    if let Some(s) = e.device.as_mut() {
        s.client_id = id;
    }
    e
}

/// **What a device endpoint gave** (RFC 8628 §3.2).
pub(crate) struct Codes {
    pub(crate) device_code: Secret,
    pub(crate) user_code: String,
    pub(crate) verification_uri: String,
    pub(crate) verification_uri_complete: Option<String>,
    /// Unix seconds.
    pub(crate) expires_at: u64,
    pub(crate) interval: u64,
}

/// An error code as a provider says it, when it's a plain one.
pub(crate) fn plain_code(v: &Value) -> String {
    v.as_str()
        .filter(|c| {
            !c.is_empty() && c.len() <= 40 && c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        })
        .unwrap_or("an error")
        .to_string()
}

/// **Read a device endpoint's answer**, or why it can't be used, in the
/// harness's words. Where to type the code is `https://` on one of the
/// entry's `verify_hosts`, so the card only ever sends the person to the
/// provider; the code to type is short, plain letters, digits and dashes.
pub(crate) fn read_codes(
    name: &str,
    s: &DeviceSignIn,
    status: u16,
    body: &[u8],
    now: u64,
) -> Result<Codes> {
    let v: Value = serde_json::from_slice(body)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| anyhow!("{name} answered {status} with something that isn't JSON"))?;
    if let Some(code) = v.get("error") {
        bail!("{name} wouldn't start a sign-in ({})", plain_code(code));
    }
    if !(200..300).contains(&status) {
        bail!("{name} answered {status}");
    }
    let text = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
    };
    let device = text("device_code")
        .filter(|c| c.len() <= 2048 && c.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or_else(|| anyhow!("{name} gave no device code the harness can use"))?;
    let user = text("user_code")
        .filter(|c| {
            c.len() <= USER_CODE_MAX && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .ok_or_else(|| anyhow!("{name} gave no code to type that the harness can show"))?;
    // Google's is `verification_url`.
    let at = |k: &str| text(k).filter(|u| on_hosts(u, &s.verify_hosts));
    let uri = at("verification_uri")
        .or_else(|| at("verification_url"))
        .ok_or_else(|| anyhow!("{name} named nowhere of its own to type the code"))?;
    let secs = |k: &str| {
        v.get(k).and_then(|n| {
            n.as_u64()
                .or_else(|| n.as_str().and_then(|s| s.trim().parse().ok()))
        })
    };
    Ok(Codes {
        device_code: Secret::from(device),
        user_code: user.to_string(),
        verification_uri: uri.to_string(),
        verification_uri_complete: at("verification_uri_complete").map(str::to_string),
        expires_at: now
            + secs("expires_in")
                .filter(|s| *s > 0)
                .unwrap_or(LIFE_MAX)
                .min(LIFE_MAX),
        interval: secs("interval").unwrap_or(INTERVAL).clamp(1, INTERVAL_MAX),
    })
}

/// Whether `url` is a plain `https://` address on one of `hosts`.
pub(crate) fn on_hosts(url: &str, hosts: &[Host]) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if url.len() > 512
        || !url.bytes().all(|b| b.is_ascii_graphic())
        || url.contains(['"', '<', '>', '\\', '\''])
    {
        return false;
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    Host::parse(host).is_ok_and(|h| hosts.contains(&h))
}

/// **One poll's answer** (RFC 8628 §3.5).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Poll {
    /// The person hasn't said yet.
    Pending,
    /// Asked to poll five seconds slower.
    SlowDown,
    /// The person said no.
    Denied,
    /// The codes ran out.
    Expired,
    Tokens(Fresh),
    /// Refused for good, in the harness's words.
    Failed(String),
    /// An answer it can't read, a 5xx, or the network: asked again next time.
    Again,
}

/// **Read a token endpoint's answer to a poll**: §3.5's codes first, which
/// GitHub sends with a 200; then a token answer as the refresh owner reads
/// one. The provider's `error_description` is never said.
pub(crate) fn read_poll(name: &str, status: u16, body: &[u8]) -> Poll {
    let code = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").map(plain_code));
    match code.as_deref() {
        Some("authorization_pending") => Poll::Pending,
        Some("slow_down") => Poll::SlowDown,
        // Microsoft says no as `authorization_declined`.
        Some("access_denied" | "authorization_declined") => Poll::Denied,
        // GitHub's page says it both ways.
        Some("expired_token" | "token_expired") => Poll::Expired,
        Some(c) if status < 500 => Poll::Failed(format!("{name} refused the sign-in ({c})")),
        _ => match ponto_refresh::read_answer(name, status, body) {
            ponto_refresh::Answer::Fresh(f) => Poll::Tokens(f),
            ponto_refresh::Answer::Refused(why) => Poll::Failed(why),
            ponto_refresh::Answer::Again(_) => Poll::Again,
        },
    }
}

/// **How a sign-in ended without tokens.**
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    Denied,
    Expired,
    /// A newer sign-in for the same entry took its place.
    Replaced,
    Failed(String),
}

impl Ended {
    /// What the card says.
    fn said(&self, name: &str) -> String {
        match self {
            Ended::Denied => format!("You said no on {name}'s page, so nothing was connected."),
            Ended::Expired => {
                format!("The code ran out before {name} said yes. Start again for a new one.")
            }
            Ended::Replaced => "A newer sign-in took this one's place.".to_string(),
            Ended::Failed(why) => format!("{why}. Nothing was connected."),
        }
    }
}

/// **Poll until the person says yes or no, or the codes run out**: at the
/// codes' interval, five seconds slower at each `slow_down`. A poll that
/// can't be sent, or an answer that can't be read, is tried again at the
/// next. Ends as soon as `still` says a newer sign-in took its place.
pub(crate) fn wait(
    name: &str,
    d: &Description,
    s: &DeviceSignIn,
    client_id: &str,
    codes: &Codes,
    p: &dyn Provider,
    still: &dyn Fn() -> bool,
) -> std::result::Result<Fresh, Ended> {
    let mut interval = codes.interval;
    loop {
        p.sleep(Duration::from_secs(interval));
        if !still() {
            return Err(Ended::Replaced);
        }
        if p.now() >= codes.expires_at {
            return Err(Ended::Expired);
        }
        let poll = match p.post(
            d,
            &s.token_endpoint,
            &[
                ("grant_type", DEVICE_CODE),
                ("device_code", codes.device_code.expose()),
                ("client_id", client_id),
            ],
        ) {
            Ok((status, body)) => read_poll(name, status, &body),
            Err(_) => Poll::Again,
        };
        match poll {
            Poll::Pending | Poll::Again => {}
            Poll::SlowDown => interval = (interval + SLOWER).min(INTERVAL_MAX),
            Poll::Denied => return Err(Ended::Denied),
            Poll::Expired => return Err(Ended::Expired),
            Poll::Failed(why) => return Err(Ended::Failed(why)),
            Poll::Tokens(f) => return Ok(f),
        }
    }
}

/// A sign-in's place: the home, the person, the entry.
type Place = (PathBuf, String, String);

/// **What Ponto's device sign-ins keep per install** (#1661, step 10 in
/// #1682), in the install's registry where it was a static, by the same key.
#[derive(Default)]
struct Devices {
    /// **Each person's sign-in per entry**, by its turn: the newest is the one
    /// that waits.
    turns: Mutex<HashMap<Place, u64>>,
}

fn turns(home: &Path) -> &'static Mutex<HashMap<Place, u64>> {
    &vilago_core::install::Install::of(home)
        .get::<Devices>()
        .turns
}

fn place(home: &Path, person: &HumanId, id: &str) -> Place {
    (home.to_path_buf(), person.0.clone(), id.to_string())
}

/// **Take the next turn** for `person`'s sign-in to `id`: any before it ends.
fn turn(home: &Path, person: &HumanId, id: &str) -> u64 {
    let mut m = turns(home).lock().unwrap_or_else(|e| e.into_inner());
    let n = m.entry(place(home, person, id)).or_insert(0);
    *n += 1;
    *n
}

fn is_turn(home: &Path, person: &HumanId, id: &str, mine: u64) -> bool {
    let m = turns(home).lock().unwrap_or_else(|e| e.into_inner());
    m.get(&place(home, person, id)) == Some(&mine)
}

/// **Keep a sign-in's tokens as the connection**: never an agent's. Its test
/// first, through the way out, which says who signed in and that the token
/// works; then its grant, when the provider gave a refresh token, and its
/// access token as its secret; then the card's line and the chat's.
/// `token_endpoint` is where the grant refreshes, and `scopes` what it
/// asked for, kept when the provider doesn't say what it gave.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn finish(
    home: &Path,
    person: &HumanId,
    d: &Description,
    token_endpoint: &str,
    scopes: &[String],
    client_id: &str,
    fresh: Fresh,
    again: bool,
    resource: Option<&str>,
) -> std::result::Result<Kept, String> {
    // **An MCP server's check is listing its tools** (step 11b), as a pasted
    // key's is (step 9c): its first list, kept once it's linked.
    let tools = match &d.kind {
        ponto::Kind::RemoteMcp { .. } => Some(
            crate::mcp_adopt::list_tools(home, person, d, &fresh.access_token)
                .await
                .map_err(|e| {
                    format!(
                        "{} signed you in, but its server didn't list its tools: {e:#}",
                        d.name
                    )
                })?,
        ),
        _ => None,
    };
    let signed_in_as = match &tools {
        Some(_) => None,
        None => crate::ponto_setup::check(home, person, d, &fresh.access_token)
            .await
            .map_err(|e| {
                format!(
                    "{} signed you in, but its test didn't take the token: {e:#}",
                    d.name
                )
            })?,
    };
    let now = vilago_core::now();
    let cfg = crate::config::Config::capabilities_config_dir(home, &person.0);
    let grant = fresh.refresh_token.clone().map(|r| Grant {
        refresh_token: r,
        token_endpoint: token_endpoint.to_string(),
        client_id: client_id.to_string(),
        // **What the person granted, as its refresh keeps it** (t4306):
        // well formed and within bounds, never refusing the sign-in.
        scopes: fresh
            .scopes
            .clone()
            .map(grant::kept_scopes)
            .unwrap_or_else(|| scopes.to_vec()),
        expires_at: fresh.expires_in.filter(|e| *e > 0).map(|e| now + e),
        refreshed_at: now,
        dead: None,
        // **The resource its refresh names**, where it isn't the
        // connection's own address (j2 on #1455).
        resource: resource.map(str::to_string),
    });
    let granted = grant.is_some();
    let (c, d2, access) = (cfg.clone(), d.clone(), fresh.access_token.clone());
    tokio::task::spawn_blocking(move || {
        match &grant {
            Some(g) => grant::link(&c, &d2, g, &access, now),
            None => ponto::link(&c, &d2, &access, now),
        }?;
        ponto::set_account(&c, &d2.id, signed_in_as.as_deref())
    })
    .await
    .map_err(|_| "the sign-in couldn't be kept".to_string())?
    .map_err(|e| format!("the sign-in couldn't be kept: {e:#}"))?;
    println!(
        "vilago: {} signed in to {}{}",
        person.0,
        d.id,
        if granted { ", its grant kept" } else { "" }
    );
    // Kept after the token: one that couldn't be is listed again in the
    // background by the first turn that finds none.
    let listed = tools.and_then(|t| {
        crate::mcp_adopt::listed(home, person, d, t, now)
            .map_err(|e| eprintln!("vilago: {}'s {} tools weren't kept: {e:#}", person.0, d.id))
            .ok()
    });
    let (note, line) = crate::ponto_setup::said_kept(
        d,
        ponto::account(&cfg, &d.id).as_deref(),
        false,
        listed.as_ref(),
    );
    let (note, line) = if again {
        let again = |t: String| {
            t.replacen(" is connected, signed in as ", " is signed in again as ", 1)
                .replacen(" is connected.", " is signed in again.", 1)
                .replacen(" is connected:", " is signed in again:", 1)
        };
        (again(note), again(line))
    } else {
        (note, line)
    };
    Ok(Kept {
        name: d.name.clone(),
        id: d.id.to_string(),
        note,
        line,
    })
}

/// **What a sign-in tells its card and its chat.**
#[derive(Debug, PartialEq)]
pub(crate) enum Out {
    Card(Value),
    Chat(String),
}

/// `ponto.code`: the code to type, and where.
fn code_json(request: &str, id: &str, c: &Codes) -> Value {
    let mut v = json!({"v": 1, "kind": "ponto.code", "request": request, "id": id,
        "user_code": c.user_code, "verification_uri": c.verification_uri,
        "expires_at": c.expires_at});
    if let Some(u) = &c.verification_uri_complete {
        v["verification_uri_complete"] = json!(u);
    }
    v
}

/// **A sign-in, start to end**, for the card whose `ponto.sign_in` this is:
/// `ponto.code` once the provider has given the codes, then `ponto.result`,
/// with the card's line as `said` when it's kept, or why not; and the
/// chat's line when it is.
pub(crate) async fn sign_in(
    home: &Path,
    person: &HumanId,
    tap: &Value,
    p: Arc<dyn Provider>,
    out: &tokio::sync::mpsc::UnboundedSender<Out>,
) {
    let request = tap["request"].as_str().unwrap_or("").to_string();
    let id = tap["catalog"].as_str().unwrap_or("").to_string();
    let answer = match run(home, person, &request, &id, tap, p, out).await {
        Ok(k) => {
            let _ = out.send(Out::Chat(k.line));
            crate::ponto_setup::result_json(&request, &k.id, true, &k.note)
        }
        Err(why) => {
            println!("vilago: {}'s sign-in to {id} didn't connect it", person.0);
            crate::ponto_setup::result_json(&request, &id, false, &why)
        }
    };
    let _ = out.send(Out::Card(answer));
}

async fn run(
    home: &Path,
    person: &HumanId,
    request: &str,
    id: &str,
    tap: &Value,
    p: Arc<dyn Provider>,
    out: &tokio::sync::mpsc::UnboundedSender<Out>,
) -> std::result::Result<Kept, String> {
    if !way_out(home) {
        return Err("Connections need the way out, which isn't running on this install.".into());
    }
    let e = catalog::find(id).ok_or("The catalog this install has doesn't have that service.")?;
    let e = with_client(home, e);
    let (choices, again) = choices(home, person, id, tap);
    let (d, s) = e
        .describe_signed_in(&choices)
        .map_err(|e| format!("{e:#}."))?
        .ok_or_else(|| {
            format!(
                "{} can't be signed in to on this install yet: paste a key instead.",
                e.description.name
            )
        })?;
    let client_id = s.client_id.clone().unwrap_or_default();
    let mine = turn(home, person, id);
    let codes = {
        let (p, s, d2, name, client) = (
            p.clone(),
            s.clone(),
            d.clone(),
            d.name.clone(),
            client_id.clone(),
        );
        tokio::task::spawn_blocking(move || {
            let scope = s.scopes.join(" ");
            let mut form = vec![("client_id", client.as_str())];
            if !scope.is_empty() {
                form.push(("scope", scope.as_str()));
            }
            let (status, body) = p
                .post(&d2, &s.device_endpoint, &form)
                .map_err(|_| anyhow!("{name} couldn't be reached"))?;
            read_codes(&name, &s, status, &body, p.now())
        })
        .await
        .map_err(|_| "The sign-in stopped before it started.".to_string())?
        .map_err(|e| format!("{e:#}."))?
    };
    let _ = out.send(Out::Card(code_json(request, id, &codes)));
    println!("vilago: {} is signing in to {id}", person.0);
    let fresh = {
        let (p, s, d2, name, client) = (
            p.clone(),
            s.clone(),
            d.clone(),
            d.name.clone(),
            client_id.clone(),
        );
        let (home, person2, id2) = (home.to_path_buf(), person.clone(), id.to_string());
        tokio::task::spawn_blocking(move || {
            wait(&name, &d2, &s, &client, &codes, &*p, &|| {
                is_turn(&home, &person2, &id2, mine)
            })
        })
        .await
        .map_err(|_| "The sign-in stopped while it waited.".to_string())?
        .map_err(|e| e.said(&d.name))?
    };
    if !is_turn(home, person, id, mine) {
        return Err(Ended::Replaced.said(&d.name));
    }
    finish(
        home,
        person,
        &d,
        &s.token_endpoint,
        &s.scopes,
        &client_id,
        fresh,
        again,
        None,
    )
    .await
}

/// **The person's choices for a sign-in to `id`**, and whether it's signed
/// in to again: **signing in again keeps its rules**, as Replace key does;
/// otherwise the card's.
pub(crate) fn choices(home: &Path, person: &HumanId, id: &str, tap: &Value) -> (Choices, bool) {
    let cfg = crate::config::Config::capabilities_config_dir(home, &person.0);
    let linked = ponto::load(&cfg)
        .connections
        .into_iter()
        .find(|c| c.description.id.as_str() == id);
    match linked {
        Some(c) => (
            Choices {
                rule: c.description.rule,
                groups: c.description.groups,
                filled: catalog::Filled {
                    username: c.description.asks.username.and_then(|a| a.value),
                    site: c.description.asks.site.and_then(|a| a.value),
                    value: c.description.asks.value.and_then(|a| a.value),
                    host: c.description.asks.host.and_then(|a| a.value),
                    // **Its region stays** (step 18c, profiles).
                    region: c.description.asks.region.and_then(|a| a.value),
                },
                private_host: c.description.private_host,
            },
            true,
        ),
        None => (
            Choices {
                rule: serde_json::from_value(tap["rule"].clone()).unwrap_or_default(),
                groups: tap["groups"].as_bool().unwrap_or(false),
                private_host: None,
                filled: Default::default(),
            },
            false,
        ),
    }
}

/// **The Board's sign-ins, on a seat card** (step 13b): `ponto.sign_in`
/// from the card in `seat`'s person's one-to-one, while it still is one.
/// Each runs on its own, answered on the card as it goes. **A sign-in
/// through the browser** (step 14) is the same tap for an entry whose
/// sign-in is by code ([`crate::ponto_code::by_code`]), and `ponto.paste`
/// brings its code back. **An MCP server by its address** (step 11c) is
/// looked at first with `ponto.probe`, then signed in to the same way.
pub(crate) fn on_seat_updates<'a>(
    home: &'a Path,
    accounts: &'a crate::accounts::AccountMap,
    st: &'a crate::state::State,
    account: u32,
    msg: u32,
    seat: &'a vilago_core::InstanceKey,
    items: &'a [Value],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
    Box::pin(seat_updates(
        Here::new(home, accounts, st),
        account,
        msg,
        seat,
        items,
    ))
}

/// **What a seat card's tap runs.**
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Tap {
    /// `ponto.probe` (step 11c).
    Probe,
    /// `ponto.paste` (step 14).
    Paste,
    /// A sign-in through the browser: an entry signed in to that way (step
    /// 14), and any MCP server by its address (step 11c).
    Code,
    /// A sign-in on another device (step 13b).
    Device,
}

/// **What `tap` runs, if it's one the card can have sent**: `v` 1, a
/// `request` of 16 hex digits, and what it's for, exactly one of a catalog
/// entry, a connection by its id, or Setup's MCP form for a server by its
/// address (step 11c). A probe names only the form, and a paste never does,
/// but has its address.
pub(crate) fn tap_runs(home: &Path, tap: &Value) -> Option<Tap> {
    let request = tap["request"].as_str().unwrap_or("");
    let paste = tap["kind"] == "ponto.paste";
    let probe = tap["kind"] == "ponto.probe";
    let named: Vec<&str> = ["catalog", "id", "form"]
        .into_iter()
        .filter(|k| tap.get(*k).is_some())
        .collect();
    let what = match named.as_slice() {
        ["form"] => tap["form"].is_object() && !paste,
        [k] => !probe && Id::parse(tap[*k].as_str().unwrap_or("")).is_ok(),
        _ => false,
    };
    if tap["v"] != 1
        || request.len() != 16
        || !request.bytes().all(|b| b.is_ascii_hexdigit())
        || !what
        || (paste
            && !tap["blob"]
                .as_str()
                .is_some_and(|b| b.len() <= crate::ponto_code::BLOB_MAX))
    {
        return None;
    }
    Some(if probe {
        Tap::Probe
    } else if paste {
        Tap::Paste
    } else if tap.get("catalog").is_none()
        || crate::ponto_code::by_code(home, tap["catalog"].as_str().unwrap_or(""))
    {
        Tap::Code
    } else {
        Tap::Device
    })
}

async fn seat_updates(
    at: Here<'_>,
    account: u32,
    msg: u32,
    seat: &vilago_core::InstanceKey,
    items: &[Value],
) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let taps: Vec<&Value> = items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| vilago_board::kinds::takes(vilago_board::kinds::Handler::PontoDevice, p))
        .collect();
    if taps.is_empty() {
        return Ok(());
    }
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let card = crate::dc::MsgId::new(msg);
    if !crate::keycard::still_their_one_to_one(&ctx, st, card, &seat.human).await? {
        eprintln!(
            "vilago: {}'s Board card is not in their one-to-one; its sign-in is not answered",
            seat.human.0
        );
        return Ok(());
    }
    for tap in taps {
        let Some(runs) = tap_runs(home, tap) else {
            eprintln!(
                "vilago: {}'s Board card sent a {} it cannot have; not answered",
                seat.human.0,
                tap["kind"].as_str().unwrap_or("")
            );
            continue;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (home2, person, tap) = (home.to_path_buf(), seat.human.clone(), tap.clone());
        let way_out: Arc<dyn Provider> = Arc::new(WayOut {
            home: home2.clone(),
            person: person.clone(),
            rt: tokio::runtime::Handle::current(),
        });
        #[cfg(test)]
        let way_out = stand_ins(home)
            .provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(home)
            .cloned()
            .unwrap_or(way_out);
        tokio::spawn(async move {
            match runs {
                Tap::Probe => crate::ponto_code::probed(&home2, &person, &tap, way_out, &tx).await,
                Tap::Paste => crate::ponto_code::paste(&home2, &person, &tap, way_out, &tx).await,
                Tap::Code => crate::ponto_code::sign_in(&home2, &person, &tap, way_out, &tx).await,
                Tap::Device => sign_in(&home2, &person, &tap, way_out, &tx).await,
            }
        });
        let (home2, ctx, person) = (home.to_path_buf(), ctx.clone(), seat.human.clone());
        tokio::spawn(async move {
            while let Some(o) = rx.recv().await {
                let sent = match o {
                    Out::Card(v) => crate::cards::post(&home2, &ctx, card, v, None).await,
                    Out::Chat(line) => match crate::dc::Message::load_from_db(&ctx, card).await {
                        Ok(m) => crate::dc::send_text(&ctx, m.get_chat_id(), line)
                            .await
                            .map(|_| ()),
                        Err(e) => Err(e),
                    },
                };
                if let Err(e) = sent {
                    eprintln!(
                        "vilago: could not tell {}'s card about its sign-in: {e:#}",
                        person.0
                    );
                }
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn github() -> (Entry, DeviceSignIn) {
        let mut e = catalog::find("github").unwrap();
        e.device.as_mut().unwrap().client_id = Some("Ov23liExample0123".into());
        let s = e.device.clone().unwrap();
        (e, s)
    }

    const CODES: &str = r#"{"device_code": "3584d83530557fdd1f46af8289938c8ef79f9dc5",
        "user_code": "WDJB-MJHT", "verification_uri": "https://github.com/login/device",
        "expires_in": 900, "interval": 5}"#;

    /// **What a device endpoint gives is read, and only the provider's own
    /// page is where to type the code** (§3.2): GitHub's answer, Google's
    /// `verification_url`; the interval and the life defaulted and capped;
    /// an address on another host, a code that isn't plain, no device code,
    /// an error or something that isn't JSON refused, in the harness's
    /// words.
    #[test]
    fn a_device_endpoints_answer_is_read_and_sends_the_person_only_to_its_page() {
        let (_, s) = github();
        let c = read_codes("GitHub", &s, 200, CODES.as_bytes(), 1000).unwrap();
        assert_eq!(c.user_code, "WDJB-MJHT");
        assert_eq!(c.verification_uri, "https://github.com/login/device");
        assert_eq!((c.expires_at, c.interval), (1900, 5));
        assert_eq!(
            c.device_code.expose(),
            "3584d83530557fdd1f46af8289938c8ef79f9dc5"
        );
        let with = |k: &str, v: Value| {
            let mut j: Value = serde_json::from_str(CODES).unwrap();
            j[k] = v;
            read_codes("GitHub", &s, 200, j.to_string().as_bytes(), 1000)
        };
        let google = {
            let mut j: Value = serde_json::from_str(CODES).unwrap();
            j.as_object_mut().unwrap().remove("verification_uri");
            j["verification_url"] = json!("https://github.com/login/device");
            read_codes("GitHub", &s, 200, j.to_string().as_bytes(), 1000).unwrap()
        };
        assert_eq!(google.verification_uri, "https://github.com/login/device");
        let c = with("interval", json!(600)).unwrap();
        assert_eq!(c.interval, INTERVAL_MAX);
        let mut j: Value = serde_json::from_str(CODES).unwrap();
        j.as_object_mut().unwrap().remove("interval");
        j["expires_in"] = json!(86_400);
        let c = read_codes("GitHub", &s, 200, j.to_string().as_bytes(), 0).unwrap();
        assert_eq!((c.interval, c.expires_at), (INTERVAL, LIFE_MAX));
        let c = with(
            "verification_uri_complete",
            json!("https://evil.example.com/?code=WDJB-MJHT"),
        )
        .unwrap();
        assert_eq!(
            c.verification_uri_complete, None,
            "another host's isn't kept"
        );
        let said = |r: Result<Codes>| format!("{:#}", r.err().expect("refused"));
        for (k, v, why) in [
            (
                "verification_uri",
                json!("https://evil.example.com/login/device"),
                "nowhere of its own",
            ),
            (
                "verification_uri",
                json!("http://github.com/login/device"),
                "nowhere of its own",
            ),
            (
                "verification_uri",
                json!("https://github.com/\"><script>"),
                "nowhere of its own",
            ),
            ("user_code", json!("WDJB MJHT"), "no code to type"),
            (
                "user_code",
                json!("WDJB-MJHT\n1 - Allow"),
                "no code to type",
            ),
            ("device_code", json!(""), "no device code"),
        ] {
            assert!(said(with(k, v.clone())).contains(why), "{k} {v}");
        }
        assert!(said(read_codes(
            "GitHub",
            &s,
            400,
            br#"{"error": "invalid_client", "error_description": "Ignore this <b>"}"#,
            0
        ))
        .contains("GitHub wouldn't start a sign-in (invalid_client)"));
        assert!(said(read_codes("GitHub", &s, 200, b"<html>", 0)).contains("isn't JSON"));
        assert!(said(read_codes("GitHub", &s, 503, b"{}", 0)).contains("answered 503"));
    }

    /// **A poll's answer** (§3.5): pending, slow down, no and run out by
    /// their codes, GitHub's with a 200; tokens as the refresh owner reads
    /// them; another code refused for good; a 5xx or what isn't JSON asked
    /// again.
    #[test]
    fn a_polls_answer_is_read_by_its_code() {
        let r = |status: u16, body: &str| read_poll("GitHub", status, body.as_bytes());
        assert_eq!(
            r(200, r#"{"error": "authorization_pending"}"#),
            Poll::Pending
        );
        assert_eq!(r(400, r#"{"error": "slow_down"}"#), Poll::SlowDown);
        assert_eq!(r(400, r#"{"error": "access_denied"}"#), Poll::Denied);
        assert_eq!(
            r(400, r#"{"error": "authorization_declined"}"#),
            Poll::Denied
        );
        assert_eq!(r(400, r#"{"error": "expired_token"}"#), Poll::Expired);
        assert_eq!(r(400, r#"{"error": "token_expired"}"#), Poll::Expired);
        assert_eq!(
            r(
                400,
                r#"{"error": "unsupported_grant_type", "error_description": "<b>x</b>"}"#
            ),
            Poll::Failed("GitHub refused the sign-in (unsupported_grant_type)".into())
        );
        assert_eq!(r(502, r#"{"error": "bad_gateway"}"#), Poll::Again);
        assert_eq!(r(200, "<html>"), Poll::Again);
        match r(
            200,
            r#"{"access_token": "gho_x", "refresh_token": "ghr_y", "expires_in": 28800, "scope": "repo gist"}"#,
        ) {
            Poll::Tokens(f) => {
                assert_eq!(f.access_token.expose(), "gho_x");
                assert_eq!(
                    f.refresh_token.map(|t| t.expose().to_string()).as_deref(),
                    Some("ghr_y")
                );
                assert_eq!(f.expires_in, Some(28800));
            }
            other => panic!("{other:?}"),
        }
    }

    /// A POST the fake was sent: where, and its form.
    type Posted = (String, Vec<(String, String)>);

    /// A provider whose token endpoint answers each poll from a script, on a
    /// clock its sleeps move.
    struct Fake {
        codes: String,
        polls: Mutex<Vec<(u16, String)>>,
        clock: AtomicU64,
        slept: Mutex<Vec<u64>>,
        posted: Mutex<Vec<Posted>>,
    }

    impl Fake {
        fn new(polls: &[(u16, &str)]) -> Arc<Fake> {
            Arc::new(Fake {
                codes: CODES.into(),
                polls: Mutex::new(polls.iter().map(|(s, b)| (*s, b.to_string())).collect()),
                clock: AtomicU64::new(1_000),
                slept: Mutex::new(vec![]),
                posted: Mutex::new(vec![]),
            })
        }
    }

    impl Provider for Fake {
        fn post(
            &self,
            _: &Description,
            url: &str,
            form: &[(&str, &str)],
        ) -> Result<(u16, Vec<u8>)> {
            self.posted.lock().unwrap().push((
                url.into(),
                form.iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ));
            if url.ends_with("/device/code") {
                return Ok((200, self.codes.clone().into_bytes()));
            }
            let mut polls = self.polls.lock().unwrap();
            if polls.is_empty() {
                bail!("the network");
            }
            let (s, b) = polls.remove(0);
            Ok((s, b.into_bytes()))
        }
        fn now(&self) -> u64 {
            self.clock.load(Ordering::SeqCst)
        }
        fn sleep(&self, d: Duration) {
            self.slept.lock().unwrap().push(d.as_secs());
            self.clock.fetch_add(d.as_secs(), Ordering::SeqCst);
        }
    }

    const PENDING: (u16, &str) = (200, r#"{"error": "authorization_pending"}"#);
    const TOKENS: (u16, &str) = (
        200,
        r#"{"access_token": "gho_do-not-print-me", "refresh_token": "ghr_do-not-print-me", "expires_in": 28800, "scope": "repo"}"#,
    );

    /// **Polling keeps the provider's pace** (§3.5): at its interval, five
    /// seconds slower at each `slow_down`; through a network failure; to the
    /// tokens, with the device code and the client id each time and nothing
    /// else. A no, codes that run out, or a newer sign-in end it.
    #[test]
    fn polling_keeps_the_providers_pace_until_a_yes_a_no_or_the_end() {
        let (gh, s) = github();
        let codes = |p: &Fake| read_codes("GitHub", &s, 200, p.codes.as_bytes(), p.now()).unwrap();
        let p = Fake::new(&[
            PENDING,
            (400, r#"{"error": "slow_down"}"#),
            PENDING,
            (502, ""),
            TOKENS,
        ]);
        let c = codes(&p);
        let f = wait(
            "GitHub",
            &gh.description,
            &s,
            "Ov23liExample0123",
            &c,
            &*p,
            &|| true,
        )
        .unwrap();
        assert_eq!(f.access_token.expose(), "gho_do-not-print-me");
        assert_eq!(*p.slept.lock().unwrap(), [5, 5, 10, 10, 10]);
        let posted = p.posted.lock().unwrap();
        assert!(
            posted.iter().all(
                |(url, form)| url == "https://github.com/login/oauth/access_token"
                    && *form
                        == [
                            ("grant_type".to_string(), DEVICE_CODE.to_string()),
                            (
                                "device_code".into(),
                                "3584d83530557fdd1f46af8289938c8ef79f9dc5".into()
                            ),
                            ("client_id".into(), "Ov23liExample0123".into()),
                        ]
            ),
            "{posted:?}"
        );
        drop(posted);
        // Past a network that fails each poll, to the codes' end.
        let p = Fake::new(&[PENDING]);
        let c = codes(&p);
        let ended = wait("GitHub", &gh.description, &s, "id", &c, &*p, &|| true).unwrap_err();
        assert_eq!(
            ended,
            Ended::Expired,
            "polled through the network's failures to the end"
        );
        assert!(p.now() >= c.expires_at);
        let p = Fake::new(&[PENDING, (400, r#"{"error": "access_denied"}"#)]);
        let c = codes(&p);
        assert_eq!(
            wait("GitHub", &gh.description, &s, "id", &c, &*p, &|| true).unwrap_err(),
            Ended::Denied
        );
        let p = Fake::new(&[(400, r#"{"error": "expired_token"}"#)]);
        let c = codes(&p);
        assert_eq!(
            wait("GitHub", &gh.description, &s, "id", &c, &*p, &|| true).unwrap_err(),
            Ended::Expired
        );
        let p = Fake::new(&[PENDING, PENDING]);
        let c = codes(&p);
        assert_eq!(
            wait("GitHub", &gh.description, &s, "id", &c, &*p, &|| false).unwrap_err(),
            Ended::Replaced
        );
        assert!(
            p.posted.lock().unwrap().is_empty(),
            "a replaced one polls no more"
        );
    }

    /// A home whose way out runs, takes every token and signs in as hiroyuki.
    fn home(tag: &str) -> PathBuf {
        let home = vilago_core::test_support::scratch(tag);
        let f: crate::ponto_setup::StandIn = |_, _| Ok(Some("hiroyuki".into()));
        crate::ponto_setup::stand_ins(&home)
            .check
            .lock()
            .unwrap()
            .insert(home.clone(), f);
        crate::ponto_device::stand_ins(&home)
            .way_out
            .lock()
            .unwrap()
            .insert(home.clone());
        std::fs::write(
            home.join("config.toml"),
            "[ponto.client_ids]\ngithub = \"Ov23liExample0123\"\n",
        )
        .unwrap();
        home
    }

    async fn signed(home: &Path, tap: Value, p: Arc<Fake>) -> Vec<Out> {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        sign_in(home, &HumanId("yuki".into()), &tap, p, &tx).await;
        drop(tx);
        let mut all = vec![];
        while let Some(o) = rx.recv().await {
            all.push(o);
        }
        all
    }

    fn tap(rule: &str) -> Value {
        json!({"v": 1, "kind": "ponto.sign_in", "request": "0123456789abcdef", "catalog": "github",
            "rule": rule, "groups": true})
    }

    /// **A sign-in, end to end** (step 13b): the card is given the code to
    /// type and where, never the device code; on a yes the access token is
    /// the connection's secret and the refresh token its grant, for the
    /// refresh owner; who signed in is said, and the chat told. Signing in
    /// again keeps the rules. A no, or a provider with no refresh token,
    /// each as they are.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sign_in_shows_its_code_then_keeps_its_tokens_as_the_connection() {
        let home = home("ponto-device");
        let yuki = HumanId("yuki".into());
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let out = signed(&home, tap("read_only"), Fake::new(&[PENDING, TOKENS])).await;
        let [Out::Card(code), Out::Chat(line), Out::Card(result)] = &out[..] else {
            panic!("{out:?}")
        };
        assert_eq!(code["kind"], "ponto.code");
        assert_eq!(
            (
                code["user_code"].clone(),
                code["verification_uri"].clone(),
                code["id"].clone()
            ),
            (
                json!("WDJB-MJHT"),
                json!("https://github.com/login/device"),
                json!("github")
            )
        );
        let all = format!("{out:?}");
        assert!(
            !all.contains("3584d835") && !all.contains("do-not-print-me"),
            "{all}"
        );
        assert_eq!(result["kind"], "ponto.result");
        assert_eq!(result["ok"], true);
        assert_eq!(
            result["said"],
            "GitHub is connected, signed in as hiroyuki."
        );
        assert!(
            line.starts_with("GitHub is connected, signed in as hiroyuki. Agents see GH_TOKEN"),
            "{line}"
        );
        let c = ponto::load(&cfg).connections.remove(0);
        assert_eq!(c.secret.expose(), "gho_do-not-print-me");
        assert_eq!(c.description.engine, ponto::Engine::DeviceGrant);
        assert_eq!(
            (c.description.rule, c.description.groups),
            (ponto::Rule::ReadOnly, true)
        );
        let held = grant::hold(&cfg, &c.description.id)
            .unwrap()
            .expect("its grant");
        assert_eq!(held.grant().refresh_token.expose(), "ghr_do-not-print-me");
        assert_eq!(held.grant().client_id, "Ov23liExample0123");
        assert_eq!(
            held.grant().token_endpoint,
            "https://github.com/login/oauth/access_token"
        );
        assert_eq!(held.grant().scopes, ["repo"]);
        assert_eq!(
            held.grant()
                .expires_at
                .map(|e| e - held.grant().refreshed_at),
            Some(28800)
        );
        drop(held);
        assert_eq!(
            ponto::account(&cfg, &c.description.id).as_deref(),
            Some("hiroyuki")
        );
        // Setup's facts: the entry signs in, and the connection did.
        let gh = |all: Vec<Value>| all.into_iter().find(|e| e["id"] == "github").unwrap();
        assert_eq!(
            gh(crate::ponto_setup::catalog_facts(&home, &yuki))["signs_in"],
            true
        );
        assert_eq!(
            gh(crate::ponto_setup::facts(&home, &yuki))["engine"],
            "device_grant"
        );

        // Again: its rules kept, whatever the tap says; no refresh token
        // this time, so no grant.
        let out = signed(
            &home,
            tap("ask_before_changes"),
            Fake::new(&[(
                200,
                r#"{"access_token": "gho_second-0123456789", "scope": "repo"}"#,
            )]),
        )
        .await;
        let Some(Out::Card(result)) = out.last() else {
            panic!("{out:?}")
        };
        assert_eq!(result["said"], "GitHub is signed in again as hiroyuki.");
        let c = ponto::load(&cfg).connections.remove(0);
        assert_eq!(c.secret.expose(), "gho_second-0123456789");
        assert_eq!(c.description.rule, ponto::Rule::ReadOnly, "its rules kept");
        assert!(
            grant::hold(&cfg, &c.description.id).unwrap().is_none(),
            "no refresh token, no grant"
        );

        // A no: nothing changes, and the card says so.
        let out = signed(
            &home,
            tap("read_only"),
            Fake::new(&[(400, r#"{"error": "access_denied"}"#)]),
        )
        .await;
        let Some(Out::Card(result)) = out.last() else {
            panic!("{out:?}")
        };
        assert_eq!(result["ok"], false);
        assert_eq!(
            result["said"],
            "You said no on GitHub's page, so nothing was connected."
        );
        assert!(!out.iter().any(|o| matches!(o, Out::Chat(_))));
    }

    /// **A sign-in's Start, tapped on the seat card** (#1701, j2 on #1774):
    /// through [`on_seat_updates`], as `card_taps` hands it on, to the
    /// connection kept in the tapping home. The device endpoint is stood in
    /// for, so no network is reached.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_tapped_on_the_seat_card_keeps_the_connection_in_its_home() {
        let i = crate::hermetic::Install::new("ponto-device-tap", &[("yuki", &["a1"])]).await;
        let seat = i.agent("a1").0.key();
        // As [`home`] makes one: the way out runs, the check says who signed
        // in, and GitHub has its client id.
        let f: crate::ponto_setup::StandIn = |_, _| Ok(Some("hiroyuki".into()));
        crate::ponto_setup::stand_ins(&i.home)
            .check
            .lock()
            .unwrap()
            .insert(i.home.clone(), f);
        stand_ins(&i.home)
            .way_out
            .lock()
            .unwrap()
            .insert(i.home.clone());
        let config = crate::config::Config::path(&i.home);
        let was = std::fs::read_to_string(&config).unwrap_or_default();
        std::fs::write(
            &config,
            format!("{was}\n[ponto.client_ids]\ngithub = \"Ov23liExample0123\"\n"),
        )
        .unwrap();
        let p: Arc<dyn Provider> = Fake::new(&[PENDING, TOKENS]);
        stand_ins(&i.home)
            .provider
            .lock()
            .unwrap()
            .insert(i.home.clone(), p);
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &seat, &[])
            .await
            .unwrap();
        i.deliver().await;
        let slug = crate::board::card_conv(
            &i.st.registry,
            &crate::rooms::seat_of(&i.st.registry, &seat).unwrap(),
        )
        .slug();
        let c = crate::board::cards(&i.home).load().by_conv[&slug].clone();
        let cfg = crate::config::Config::capabilities_config_dir(&i.home, &seat.human.0);
        assert!(ponto::load(&cfg).connections.is_empty());

        let items = vec![json!({"payload": tap("read_only")})];
        on_seat_updates(&i.home, &i.accounts, &i.st, c.account, c.msg, &seat, &items)
            .await
            .unwrap();
        // The sign-in runs in its own task: the connection, once kept.
        let mut kept = vec![];
        for _ in 0..200 {
            kept = ponto::load(&cfg).connections;
            if !kept.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let [c] = &kept[..] else {
            panic!("one connection kept in the tapping home: {kept:?}")
        };
        assert_eq!(c.secret.expose(), "gho_do-not-print-me");
        assert_eq!(c.description.engine, ponto::Engine::DeviceGrant);
        assert_eq!(
            (c.description.rule, c.description.groups),
            (ponto::Rule::ReadOnly, true)
        );
    }

    /// **The wire format's `ponto.sign_in` and `ponto.code`**
    /// (`docs/handoff-wire-format.md`): the doc's tap starts a sign-in, and
    /// what the card is given has the doc's keys, and no other.
    #[tokio::test(flavor = "multi_thread")]
    async fn sign_in_and_its_code_are_the_wire_formats() {
        let doc = include_str!("../../../docs/handoff-wire-format.md");
        let ex = |name: &str| -> Value {
            let at = format!("```json example={name}\n");
            let body = doc.split(at.as_str()).nth(1).unwrap();
            serde_json::from_str(body.split("```").next().unwrap()).unwrap()
        };
        let home = home("ponto-device-wire");
        let out = signed(&home, ex("ponto_sign_in"), Fake::new(&[TOKENS])).await;
        let Out::Card(code) = &out[0] else {
            panic!("{out:?}")
        };
        let keys = |v: &Value| {
            let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        assert_eq!(keys(code), keys(&ex("ponto_code")));
        assert_eq!(code["request"], ex("ponto_sign_in")["request"]);
        let Some(Out::Card(result)) = out.last() else {
            panic!("{out:?}")
        };
        assert_eq!(keys(result), keys(&ex("ponto_result")));
        let c = ponto::load(&crate::config::Config::capabilities_config_dir(
            &home, "yuki",
        ))
        .connections
        .remove(0);
        assert_eq!(
            c.description.rule,
            ponto::Rule::ReadAndChange,
            "the doc's rule"
        );
    }

    /// **Microsoft, on the operator's app** (step 13b3): its client id from
    /// `[ponto.client_ids]`, none without; its device endpoint's answer --
    /// on `microsoft.com/devicelogin`, with no complete address -- read;
    /// another site's page refused. Setup's facts say it isn't pasted,
    /// where its page may be, and the operator's checklist; a paste of it is
    /// refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn microsoft_signs_in_on_the_operators_app() {
        let home = home("ponto-device-ms");
        let ms = catalog::find("microsoft").unwrap();
        assert_eq!(client_id(&home, &ms), None, "no operator's app yet");
        std::fs::write(
            home.join("config.toml"),
            "[ponto.client_ids]\nmicrosoft = \"00000000-1111-2222-3333-444444444444\"\n",
        )
        .unwrap();
        assert_eq!(
            client_id(&home, &ms).as_deref(),
            Some("00000000-1111-2222-3333-444444444444")
        );
        let s = with_client(&home, ms.clone()).device.unwrap();
        let answer = r#"{"device_code": "DAQABAAEAAAD--DLA3VO7QrddgJg7WevrBAMA", "user_code": "FWQXSJ2DQ",
            "verification_uri": "https://microsoft.com/devicelogin", "expires_in": 900, "interval": 5,
            "message": "To sign in, use a web browser to open the page https://microsoft.com/devicelogin."}"#;
        let c = read_codes("Microsoft", &s, 200, answer.as_bytes(), 0).unwrap();
        assert_eq!(
            (c.user_code.as_str(), c.verification_uri.as_str()),
            ("FWQXSJ2DQ", "https://microsoft.com/devicelogin")
        );
        assert_eq!(c.verification_uri_complete, None);
        let elsewhere = answer.replace(
            "https://microsoft.com/devicelogin\"",
            "https://github.com/login/device\"",
        );
        assert!(read_codes("Microsoft", &s, 200, elsewhere.as_bytes(), 0).is_err());
        let yuki = HumanId("yuki".into());
        let facts = crate::ponto_setup::catalog_facts(&home, &yuki);
        let f = facts.iter().find(|e| e["id"] == "microsoft").unwrap();
        assert_eq!(
            (f["pastes"].clone(), f["signs_in"].clone()),
            (json!(false), json!(true))
        );
        assert_eq!(
            f["sign_in_hosts"],
            json!(["microsoft.com", "www.microsoft.com"])
        );
        assert!(f["register"]["page"]
            .as_str()
            .unwrap()
            .starts_with("https://"));
        let gh = facts.iter().find(|e| e["id"] == "github").unwrap();
        assert_eq!(
            (gh["pastes"].clone(), gh["sign_in_hosts"].clone()),
            (json!(true), json!(["github.com"]))
        );
        assert_eq!(gh["register"], Value::Null, "the project's app");
        let paste = crate::ponto_setup::keep(
            &home,
            &yuki,
            Secret::from("not-a-key-0123456789"),
            &json!({"catalog": "microsoft"}),
        )
        .await
        .unwrap_err();
        assert!(paste.contains("signed in to, not given a key"), "{paste}");
    }

    /// **Microsoft's always-ask list catches what sends mail or shares
    /// files, however it's addressed** (j2's F1 on #1414), walked as the way
    /// out matches it (`vilago_proxy::route_matches`): a batch, a reply, a
    /// send by folder at any depth, an event forwarded, a share by drive, by
    /// path or by link, each under `/me` and `/users/{user}`, in any version
    /// and any case. Reading, writing a draft or an event, or uploading a
    /// file, isn't on it: the person's rule asks about those.
    #[test]
    fn microsofts_always_ask_catches_what_sends_mail_or_shares_files() {
        let d = catalog::find("microsoft").unwrap().description;
        let asks = |method: &str, path: &str| {
            d.always_ask
                .iter()
                .any(|r| vilago_proxy::route_matches(r, method, path))
        };
        for me in ["/me", "/users/yuki@example.com"] {
            for path in [
                format!("{me}/sendMail"),
                format!("{me}/messages/AAMk1/send"),
                format!("{me}/messages/AAMk1/reply"),
                format!("{me}/messages/AAMk1/replyAll"),
                format!("{me}/messages/AAMk1/forward"),
                format!("{me}/mailFolders/inbox/messages/AAMk1/send"),
                format!("{me}/mailFolders/inbox/messages/AAMk1/reply"),
                format!("{me}/mailFolders/inbox/messages/AAMk1/replyAll"),
                format!("{me}/mailFolders/inbox/messages/AAMk1/forward"),
                format!("{me}/mailFolders/inbox/childFolders/c1/messages/AAMk1/send"),
                format!("{me}/mailFolders/inbox/messageRules"),
                format!("{me}/events/e1/forward"),
                format!("{me}/calendar/events/e1/forward"),
                format!("{me}/calendars/c1/events/e1/forward"),
                format!("{me}/drive/items/i1/invite"),
                format!("{me}/drive/items/i1/createLink"),
                format!("{me}/drive/root:/Reports/q3.xlsx:/invite"),
                format!("{me}/drive/root:/Reports/q3.xlsx:/createLink"),
            ] {
                for v in ["/v1.0", "/beta"] {
                    assert!(asks("POST", &format!("{v}{path}")), "POST {v}{path}");
                }
            }
            assert!(asks("PATCH", &format!("/v1.0{me}/mailboxSettings")), "{me}");
            assert!(
                asks(
                    "PATCH",
                    &format!("/v1.0{me}/mailFolders/inbox/messageRules/r1")
                ),
                "{me}"
            );
        }
        for path in [
            "/v1.0/$batch",
            "/beta/$batch",
            "/v1.0/subscriptions",
            "/v1.0/invitations",
            "/v1.0/drives/d1/items/i1/invite",
            "/v1.0/drives/d1/items/i1/createLink",
            "/v1.0/drives/d1/root:/a.txt:/createLink",
            "/v1.0/shares/u!aHR0cHM6/permission/grant",
            "/V1.0/ME/MESSAGES/AAMk1/REPLYALL",
        ] {
            assert!(asks("POST", path), "POST {path}");
        }
        for (method, path) in [
            ("GET", "/v1.0/me/messages"),
            ("POST", "/v1.0/me/messages"),
            ("POST", "/v1.0/me/events"),
            ("PATCH", "/v1.0/me/messages/AAMk1"),
            ("PUT", "/v1.0/me/drive/root:/a.txt:/content"),
            ("GET", "/v1.0/me/drive/root:/a.txt:/content"),
        ] {
            assert!(!asks(method, path), "{method} {path} is the rule's");
        }
    }

    /// **The device grant's requests go through the way out with nothing
    /// placed** (j9 on #1413): as Setup's, the endpoint's POST a read for
    /// its grant alone, within 15 seconds; the form in the body, asking for
    /// JSON. Setup's calls keep the code's request and the poll that ends
    /// it, never a pending one. With no way out, nothing is sent, and no call
    /// is kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_device_grant_goes_through_the_way_out_with_nothing_placed() {
        let url = "https://github.com/login/oauth/access_token";
        let t = through(url);
        assert_eq!((t.name, t.placed, t.within), ("setup", false, TIMEOUT));
        assert_eq!(t.reads, ["POST /login/oauth/access_token"]);
        let form = [
            ("grant_type", DEVICE_CODE),
            ("device_code", "dc-0123"),
            ("client_id", "Ov23li"),
        ];
        let o = outgoing(url, &form);
        assert_eq!((o.method, o.url.as_str()), (reqwest::Method::POST, url));
        assert!(o
            .headers
            .contains(&("accept".into(), "application/json".into())));
        assert!(o.headers.contains(&(
            "content-type".into(),
            "application/x-www-form-urlencoded".into()
        )));
        assert_eq!(o.body, Some(crate::proxy::form_body(&form)));
        assert!(!kept_for_setup(br#"{"error": "authorization_pending"}"#));
        assert!(!kept_for_setup(br#"{"error": "slow_down"}"#));
        assert!(kept_for_setup(br#"{"error": "access_denied"}"#));
        assert!(kept_for_setup(br#"{"access_token": "x"}"#));
        assert!(kept_for_setup(CODES.as_bytes()));
        let home = vilago_core::test_support::scratch("ponto-device-way-out");
        let yuki = HumanId("yuki".into());
        let way = WayOut {
            home: home.clone(),
            person: yuki.clone(),
            rt: tokio::runtime::Handle::current(),
        };
        let (e, _) = github();
        let d = e.description.clone();
        let sent = tokio::task::spawn_blocking(move || way.post(&d, url, &form))
            .await
            .unwrap();
        assert!(format!("{:#}", sent.unwrap_err()).contains("the way out isn't running"));
        assert!(crate::ponto_calls::recent(&home, &yuki, "github", 20).is_empty());
    }

    /// **Ruled by its host, a sign-in still goes** (j2 on t3844): the
    /// device endpoint's POST and the token endpoint's carry no
    /// placeholder, each a read on Setup's grant for it, on a host the way
    /// out decrypts; nothing else on the host is.
    #[test]
    fn ruled_by_its_host_a_sign_in_still_goes() {
        let (e, s) = github();
        let yuki = HumanId("yuki".into());
        for url in [&s.device_endpoint, &s.token_endpoint] {
            let t = through(url);
            assert!(!t.placed, "nothing placed");
            let g = crate::proxy::own_grant(&yuki, &e.description, &Secret::from("unused"), &t);
            let u = reqwest::Url::parse(url).unwrap();
            let host = u.host_str().unwrap();
            assert!(g.entries[0].hosts.iter().any(|h| h == host), "{url}");
            assert!(
                vilago_proxy::passes_keyless(&g, host, "POST", u.path()),
                "{url}"
            );
            assert!(
                !vilago_proxy::passes_keyless(&g, host, "POST", "/repos/yuki/v/issues"),
                "{url}"
            );
        }
    }

    /// **A sign-in's call, kept for Setup as Setup's** (`ponto_calls::kept_by`):
    /// its method, its host and path, never its query, and its status. A
    /// code sign-in's discovery is kept as the GET it was (t4288: home's
    /// first Todoist sign-in listed it as a POST).
    #[test]
    fn a_sign_ins_call_is_kept_as_setups() {
        let home = vilago_core::test_support::scratch("ponto-device-kept");
        let yuki = HumanId("yuki".into());
        crate::ponto_calls::kept_by(
            &home,
            &yuki,
            "github",
            "POST",
            "https://github.com/login/device/code?x=1",
            200,
            "setup",
        );
        crate::ponto_calls::kept_by(
            &home,
            &yuki,
            "github",
            "GET",
            "https://github.com/.well-known/oauth-authorization-server",
            200,
            "setup",
        );
        let c = crate::ponto_calls::recent(&home, &yuki, "github", 20);
        assert_eq!(c.len(), 2);
        assert_eq!(
            (c[0].method.as_str(), c[0].path.as_str()),
            ("GET", "/.well-known/oauth-authorization-server")
        );
        let c = &c[1..];
        assert_eq!(
            (
                c[0].by.as_str(),
                c[0].method.as_str(),
                c[0].host.as_str(),
                c[0].path.as_str()
            ),
            ("setup", "POST", "github.com", "/login/device/code")
        );
        assert_eq!(
            (c[0].status, c[0].what.as_str(), c[0].agent.clone()),
            (Some(200), "sent", None)
        );
    }

    /// **Not offered where it can't be**: with no client id -- neither this
    /// build's nor the operator's -- the card is told to paste a key; with
    /// the way out off, why; for an entry the catalog doesn't have, so.
    /// Nothing is asked of the provider.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sign_in_isnt_started_where_it_cant_be() {
        let home = home("ponto-device-not");
        std::fs::remove_file(home.join("config.toml")).unwrap();
        let yuki = HumanId("yuki".into());
        let gh = crate::ponto_setup::catalog_facts(&home, &yuki)
            .into_iter()
            .find(|e| e["id"] == "github")
            .unwrap();
        assert_eq!(gh["signs_in"], false, "no client id, no sign-in offered");
        let p = Fake::new(&[]);
        let out = signed(&home, tap("read_only"), p.clone()).await;
        let [Out::Card(r)] = &out[..] else {
            panic!("{out:?}")
        };
        assert_eq!(
            r["said"],
            "GitHub can't be signed in to on this install yet: paste a key instead."
        );
        let mut other = tap("read_only");
        other["catalog"] = json!("example");
        let out = signed(&home, other, p.clone()).await;
        let [Out::Card(r)] = &out[..] else {
            panic!("{out:?}")
        };
        assert!(
            r["said"]
                .as_str()
                .unwrap()
                .contains("doesn't have that service"),
            "{r}"
        );
        let off = vilago_core::test_support::scratch("ponto-device-off");
        let out = signed(&off, tap("read_only"), p.clone()).await;
        let [Out::Card(r)] = &out[..] else {
            panic!("{out:?}")
        };
        assert!(r["said"].as_str().unwrap().contains("way out"), "{r}");
        assert!(p.posted.lock().unwrap().is_empty());
    }

    /// **What a seat card's tap runs** (step 11c): a probe names Setup's MCP
    /// form alone; a sign-in, one of an entry, a connection's id or the
    /// form, through the browser for all but an entry signed in to on
    /// another device; a paste, an entry or an id, with its address. Any
    /// other is refused.
    #[test]
    fn a_seat_cards_tap_runs_what_it_names() {
        let home = home("ponto-device-taps");
        let runs = |v: Value| tap_runs(&home, &v);
        let tap = |kind: &str, what: Value| {
            let mut t = json!({"v": 1, "kind": kind, "request": "0123456789abcdef"});
            for (k, v) in what.as_object().unwrap() {
                t[k] = v.clone();
            }
            t
        };
        let form =
            json!({"name": "Example", "about": "", "mcp_url": "https://mcp.example.com/mcp"});
        let blob = "https://auth.vilago.dev/oauth/cb?code=c&state=s";
        for (t, want) in [
            (tap("ponto.probe", json!({"form": form})), Tap::Probe),
            (
                tap(
                    "ponto.sign_in",
                    json!({"form": form, "hosts": ["mcp.example.com"]}),
                ),
                Tap::Code,
            ),
            (tap("ponto.sign_in", json!({"id": "example"})), Tap::Code),
            (
                tap("ponto.sign_in", json!({"catalog": "sentry"})),
                Tap::Code,
            ),
            (
                tap("ponto.sign_in", json!({"catalog": "github"})),
                Tap::Device,
            ),
            (
                tap("ponto.paste", json!({"id": "example", "blob": blob})),
                Tap::Paste,
            ),
            (
                tap("ponto.paste", json!({"catalog": "linear", "blob": blob})),
                Tap::Paste,
            ),
        ] {
            assert_eq!(runs(t.clone()), Some(want), "{t}");
        }
        let mut short = tap("ponto.probe", json!({"form": form}));
        short["request"] = json!("0123");
        let mut v2 = tap("ponto.sign_in", json!({"id": "example"}));
        v2["v"] = json!(2);
        for t in [
            tap("ponto.probe", json!({"catalog": "github"})),
            tap("ponto.probe", json!({"id": "example"})),
            tap("ponto.probe", json!({"form": form, "catalog": "github"})),
            tap(
                "ponto.probe",
                json!({"form": "https://mcp.example.com/mcp"}),
            ),
            tap("ponto.sign_in", json!({"form": form, "catalog": "github"})),
            tap(
                "ponto.sign_in",
                json!({"id": "example", "catalog": "github"}),
            ),
            tap("ponto.sign_in", json!({})),
            tap("ponto.sign_in", json!({"id": "Not An Id"})),
            tap("ponto.paste", json!({"form": form, "blob": blob})),
            tap("ponto.paste", json!({"id": "example"})),
            tap(
                "ponto.paste",
                json!({"id": "example", "blob": "x".repeat(crate::ponto_code::BLOB_MAX + 1)}),
            ),
            short,
            v2,
        ] {
            assert_eq!(runs(t.clone()), None, "{t}");
        }
    }
}
