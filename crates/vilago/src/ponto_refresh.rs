//! **The refresh owner** (`docs/designs/2026-10-31-ponto.md`, step 12):
//! keeps every person's OAuth grants alive, so the access token the way out
//! gives a new turn is one that works.
//!
//! - **A thread of its own, once a minute** ([`start`]): each person's
//!   connections signed in with OAuth, each refreshed when its access token
//!   is about to run out ([`due`]). One that says no expiry, or a long one,
//!   is refreshed every [`KEEP_ALIVE`] anyway: grants die when idle --
//!   Bluesky's after two weeks, Slack's and Notion's MCP after 30 days,
//!   Microsoft's after 90.
//! - **One writer per grant:** each refresh holds its grant
//!   (`ponto::grant::hold`) from the read, through the exchange, to the
//!   write, and keeps the new refresh token before the new access token.
//! - **The exchange goes through the way out** ([`WayOut`]; step 13a3,
//!   j2's N2 on #1407), as Disconnect's revoke does: on a grant of its own,
//!   so the way out's hosts, D5's private-address and metadata refusal and
//!   Setup's list of calls hold for it. The refresh token goes in the body,
//!   which the way out never fills, and nothing is placed, so its answer --
//!   the new tokens -- comes back as it was. No redirects, 15 seconds, and
//!   only to the token endpoint the grant names, which `Grant::check` keeps
//!   on one of the connection's hosts.
//! - **A dead grant is said at most once, privately** ([`said_dead`]): the
//!   provider refused the refresh token, so the grant is marked dead on
//!   disk, and its person is told in their first agent's one-to-one how to
//!   sign in again, as a Codex sign-in that wasn't kept is (#1246). Marked
//!   on disk, so a restart doesn't say it again, and nothing refreshes it
//!   until they do.
//!
//!   **At most, not exactly** (j2's N4 on #1373): `tell_person_later`
//!   keeps the line in memory until the next housekeeping tick. A restart
//!   before then -- the 03:00 and 15:00 windows restart every day -- or a
//!   post that fails loses it, and the mark on disk means it isn't said
//!   again. 13b's Connections row, which shows a dead grant, is what always
//!   says it.
//! - **Anything else** -- the network, a 5xx, an answer it can't read -- is
//!   tried again later, twice as late each time up to an hour ([`Tries`]),
//!   and logged in the harness's words: never a token, and never the
//!   provider's.
//!
//! - **The turns running with it get the new access token** (step 13a):
//!   each live grant that holds it is sent again with it
//!   (`held::refreshed`), as a new turn's gets it from its secret. A tool
//!   that refreshes for itself is answered by the way out, with
//!   placeholders.
//!
//! **Not here:** making a grant (13b's device grant and 14's code with
//! PKCE). Until those, no grant exists on a real install, and each round
//! finds none.

use crate::config::Config;
use anyhow::{bail, Result};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use vilago_core::ponto::grant::{self, Fresh, Grant};
use vilago_core::ponto::{self, Id};
use vilago_core::{HumanId, Secret};

/// How often each person's grants are looked at.
const TICK: Duration = Duration::from_secs(60);
/// **How long before its access token runs out a grant is refreshed**, or
/// half its life when that's shorter: a turn that starts then still gets a
/// token with time on it.
pub(crate) const AHEAD: u64 = 5 * 60;
/// **The longest a grant goes unrefreshed**: half the shortest idle death
/// known, Bluesky's two weeks, so a week of failures still leaves time.
pub(crate) const KEEP_ALIVE: u64 = 7 * 24 * 60 * 60;
/// The longest one exchange takes.
const TIMEOUT: Duration = Duration::from_secs(15);
/// The most of a token endpoint's answer read.
const ANSWER_MAX: usize = 64 * 1024;
/// The longest wait before trying a failed refresh again.
const BACKOFF_MAX: u64 = 60 * 60;

/// **Start the refresh owner**, on a thread of its own: a round each
/// [`TICK`], the first a tick after boot. Called on the runtime, whose
/// handle its exchanges block on.
pub(crate) fn start(home: &Path) {
    let rt = match tokio::runtime::Handle::try_current() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("vilago: the refresh owner didn't start, so no grant is refreshed: {e}");
            return;
        }
    };
    let home = home.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("ponto-refresh".into())
        .spawn(move || {
            let mut tries = Tries::default();
            let way_out = WayOut {
                home: home.clone(),
                rt,
            };
            loop {
                std::thread::sleep(TICK);
                round(&home, &way_out, &mut tries, vilago_core::now());
            }
        });
    if let Err(e) = spawned {
        eprintln!("vilago: the refresh owner didn't start, so no grant is refreshed: {e:#}");
    }
}

/// **Whether `g` is due a refresh at `now`**: its access token runs out
/// within [`AHEAD`], or within half its life when that is shorter, or it
/// hasn't been refreshed for [`KEEP_ALIVE`].
pub(crate) fn due(g: &Grant, now: u64) -> bool {
    if let Some(at) = g.expires_at {
        let life = at.saturating_sub(g.refreshed_at);
        if now.saturating_add(AHEAD.min(life / 2)) >= at {
            return true;
        }
    }
    now >= g.refreshed_at.saturating_add(KEEP_ALIVE)
}

/// **What happened to one grant** in a round.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Signed in with OAuth, but no grant: a link not finished, or a key
    /// pasted since, which drops the grant (`ponto::link`).
    NoGrant,
    NotDue,
    /// Dead already: nothing refreshes it until the person signs in again.
    Dead,
    Refreshed,
    /// **Refused just now**, so marked dead and its person's line queued.
    Died(String),
    /// Tried again later.
    Failed(String),
}

/// **One round**: every person's grants, each refreshed if it's due and
/// not waiting after a failure. What happened to each, for the tests.
pub(crate) fn round(
    home: &Path,
    endpoint: &dyn Endpoint,
    tries: &mut Tries,
    now: u64,
) -> Vec<(HumanId, Id, Outcome)> {
    let mut done = Vec::new();
    for person in people(home) {
        let cfg = Config::capabilities_config_dir(home, &person.0);
        let ids: Vec<(Id, String)> = ponto::load(&cfg)
            .connections
            .into_iter()
            .filter(|c| grant::has_grant(c.description.engine))
            .map(|c| (c.description.id, c.description.name))
            .collect();
        for (id, name) in ids {
            let key = (person.clone(), id.clone());
            if tries.waiting(&key, now) {
                continue;
            }
            let outcome = refresh(&cfg, &person, &id, endpoint, now);
            match &outcome {
                Outcome::Refreshed => {
                    tries.worked(&key);
                    println!("vilago: {}'s {id} refreshed", person.0);
                    match grant::peek(&cfg, &id) {
                        Ok(Some((c, g))) => crate::held::refreshed(
                            home,
                            &person,
                            id.as_str(),
                            &c.secret,
                            g.expires_at,
                        ),
                        Ok(None) => {}
                        Err(e) => eprintln!(
                            "vilago: {}'s {id} running turns keep the old token: {e:#}",
                            person.0
                        ),
                    }
                }
                Outcome::Died(why) => {
                    tries.worked(&key);
                    eprintln!("vilago: {}'s {id} grant is dead: {why}", person.0);
                    crate::questions::tell_person_later(&person, said_dead(&name));
                }
                Outcome::Failed(why) => {
                    let wait = tries.failed(&key, now);
                    eprintln!(
                        "vilago: {}'s {id} wasn't refreshed, and is tried again in {wait} s: {why}",
                        person.0
                    );
                }
                Outcome::NoGrant | Outcome::NotDue | Outcome::Dead => {}
            }
            done.push((person.clone(), id, outcome));
        }
    }
    done
}

/// **Refresh connection `id`'s grant if it's due**, holding it throughout.
pub(crate) fn refresh(
    cfg: &Path,
    person: &HumanId,
    id: &Id,
    endpoint: &dyn Endpoint,
    now: u64,
) -> Outcome {
    let held = match grant::hold(cfg, id) {
        Ok(Some(h)) => h,
        Ok(None) => return Outcome::NoGrant,
        Err(e) => return Outcome::Failed(format!("{e:#}")),
    };
    let g = held.grant();
    if g.dead.is_some() {
        return Outcome::Dead;
    }
    if !due(g, now) {
        return Outcome::NotDue;
    }
    let name = held.connection().description.name.clone();
    let answer = match endpoint.post(person, held.connection(), g) {
        Ok((status, body)) => read_answer(&name, status, &body),
        Err(e) => return Outcome::Failed(format!("{e:#}")),
    };
    match answer {
        Answer::Fresh(fresh) => match held.keep(fresh, now) {
            Ok(_) => Outcome::Refreshed,
            Err(e) => Outcome::Failed(format!("{e:#}")),
        },
        Answer::Refused(why) => match held.kill(&why, now) {
            Ok(_) => Outcome::Died(why),
            Err(e) => Outcome::Failed(format!("{e:#}")),
        },
        Answer::Again(why) => Outcome::Failed(why),
    }
}

/// **What a person is told when a grant dies**, at most once (see the
/// module's doc).
pub(crate) fn said_dead(name: &str) -> String {
    format!(
        "Your agents can't use {name} any more: {name} ended your sign-in. To use it again, \
         sign in to {name} again from Setup in the Vilago app, under Connections."
    )
}

/// **Everybody with a folder on this install**, as `keycard` finds them.
fn people(home: &Path) -> Vec<HumanId> {
    let mut found: Vec<HumanId> = std::fs::read_dir(home.join("h"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().to_str().map(|n| HumanId(n.to_string())))
        .collect();
    found.sort();
    found
}

// ---------------------------------------------------------------------------
// The exchange
// ---------------------------------------------------------------------------

/// **Where a refresh is sent**: [`WayOut`], or in tests a stand-in.
pub(crate) trait Endpoint {
    /// POST `person`'s connection `c`'s refresh, `g`, to its token endpoint,
    /// and the answer's status and body.
    fn post(&self, person: &HumanId, c: &ponto::Connection, g: &Grant) -> Result<(u16, Vec<u8>)>;
}

/// **RFC 6749 §6's refresh**: the refresh token and the client id, as a
/// form, with an MCP server's resource (RFC 8707), which MCP asks for on
/// every token request (step 11), and the operator's app's secret where it
/// signed in on one (#1503; RFC 6749 §2.3.1).
fn refresh_form(g: &Grant, resource: Option<&str>, secret: Option<&Secret>) -> Vec<u8> {
    // `expose` here and nowhere else: this is where it has to be sent.
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", g.refresh_token.expose()),
        ("client_id", g.client_id.as_str()),
    ];
    if let Some(s) = secret {
        form.push(("client_secret", s.expose()));
    }
    if let Some(r) = resource {
        form.push(("resource", r));
    }
    crate::proxy::form_body(&form)
}

/// **The resource connection `c`'s refresh names** (step 11): the MCP
/// server its catalog entry signs in by, found by that server's resource
/// metadata; or an MCP server added by its address, that address (step
/// 11c). Never kept in the grant, which a build before it couldn't read.
pub(crate) fn resource_of(c: &ponto::Connection) -> Option<String> {
    resource_for(c, ponto::catalog::find(c.description.id.as_str()))
}

/// **What a refresh of `c` names as its resource**: what its grant kept,
/// where its sign-in found one other than its address (j2 on #1455), else
/// [`resource_of`].
pub(crate) fn refresh_resource(c: &ponto::Connection, g: &Grant) -> Option<String> {
    g.resource.clone().or_else(|| resource_of(c))
}

/// [`resource_of`], with its entry: only for one signed in through the
/// browser.
fn resource_for(c: &ponto::Connection, e: Option<ponto::catalog::Entry>) -> Option<String> {
    if c.description.engine != ponto::Engine::CodeWithPkce {
        return None;
    }
    match (&c.description.origin, &c.description.kind) {
        (ponto::Origin::Catalog, _) => match e?.code?.found_at {
            ponto::catalog::Discovery::Resource(r) => Some(r),
            ponto::catalog::Discovery::Issuer(_) => None,
        },
        (ponto::Origin::ByHand, ponto::Kind::RemoteMcp { url }) => Some(url.clone()),
        _ => None,
    }
}

/// **The token endpoint, through the way out** (step 13a3; j2's N2 on
/// #1407): the harness's own request, asking for JSON, on a grant of its
/// own -- `refresh.<person>.<nonce>`, the connection alone, its endpoint's
/// POST a read for it alone, revoked after. The refresh token goes in the
/// body and nothing is placed ([`Through::placed`](crate::proxy::Through)).
/// No redirect is followed, and it gives up after [`TIMEOUT`]. Blocking, on
/// the refresh owner's own thread, on the runtime's handle.
pub(crate) struct WayOut {
    pub(crate) home: std::path::PathBuf,
    pub(crate) rt: tokio::runtime::Handle,
}

impl Endpoint for WayOut {
    fn post(&self, person: &HumanId, c: &ponto::Connection, g: &Grant) -> Result<(u16, Vec<u8>)> {
        let url = &g.token_endpoint;
        let sent = self.rt.block_on(crate::proxy::send_through(
            &self.home,
            person,
            &c.description,
            &c.secret,
            exchange(
                g,
                refresh_resource(c, g).as_deref(),
                crate::ponto_device::refresh_secret(&self.home, c).as_ref(),
            ),
            through(url),
        ));
        answered(&self.home, person, c.description.id.as_str(), url, sent)
    }
}

/// **The request [`WayOut`] sends**: `g`'s refresh, to its token endpoint.
fn exchange(g: &Grant, resource: Option<&str>, secret: Option<&Secret>) -> crate::proxy::Outgoing {
    crate::proxy::Outgoing {
        method: reqwest::Method::POST,
        url: g.token_endpoint.clone(),
        headers: vec![
            ("accept".into(), "application/json".into()),
            (
                "content-type".into(),
                "application/x-www-form-urlencoded".into(),
            ),
            ("user-agent".into(), "vilago".into()),
        ],
        body: Some(refresh_form(g, resource, secret)),
    }
}

/// **How [`WayOut`] goes**: as `refresh`, its endpoint's POST a read,
/// within [`TIMEOUT`], nothing placed.
fn through(url: &str) -> crate::proxy::Through {
    crate::proxy::Through {
        name: "refresh",
        reads: vec![format!("POST {}", crate::mcp_remote::endpoint_route(url))],
        within: TIMEOUT,
        placed: false,
    }
}

/// **What the way out's answer means here**: its status and body, the
/// exchange kept for Setup; or why there was none, in the harness's words,
/// never a token -- and with no way out, nothing was sent, so it's tried
/// again.
fn answered(
    home: &Path,
    person: &HumanId,
    connection: &str,
    url: &str,
    sent: std::result::Result<crate::proxy::Answered, crate::proxy::NotSent>,
) -> Result<(u16, Vec<u8>)> {
    use crate::proxy::NotSent;
    let a = match sent {
        Ok(a) => a,
        Err(NotSent::Off) => bail!("the way out isn't running, so it waits for it"),
        Err(NotSent::Refused(why)) => bail!("the way out refused it: {why}"),
        Err(NotSent::Failed(why)) => bail!("asking its token endpoint: {why}"),
    };
    crate::ponto_calls::refreshed(home, person, connection, url, a.status);
    if a.cut || a.body.len() > ANSWER_MAX {
        bail!("its token endpoint's answer is longer than {ANSWER_MAX} bytes");
    }
    Ok((a.status, a.body))
}

/// **What a token endpoint said**, in the harness's words.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Fresh(Fresh),
    /// **The refresh token is refused**: the grant is dead.
    Refused(String),
    /// Anything else: try again later.
    Again(String),
}

/// **Read a token endpoint's answer** (RFC 6749 §5). Its error code is said
/// when it's one of the plain ones; its `error_description` never is.
pub(crate) fn read_answer(name: &str, status: u16, body: &[u8]) -> Answer {
    let v: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v @ serde_json::Value::Object(_)) => v,
        _ => {
            return Answer::Again(format!(
                "its token endpoint answered {status} with something that isn't JSON"
            ))
        }
    };
    if let Some(code) = v.get("error") {
        let code = code
            .as_str()
            .filter(|c| {
                !c.is_empty()
                    && c.len() <= 40
                    && c.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
            })
            .unwrap_or("an error");
        // RFC 6749 §5.2: invalid, expired or revoked, or another client's.
        // GitHub says it as `bad_refresh_token`, with a 200.
        if code == "invalid_grant" || code == "bad_refresh_token" {
            return Answer::Refused(format!("{name} refused its refresh token ({code})"));
        }
        return Answer::Again(format!("its token endpoint answered {status}: {code}"));
    }
    if !(200..300).contains(&status) {
        return Answer::Again(format!("its token endpoint answered {status}"));
    }
    let text = |k: &str| {
        v.get(k)
            .and_then(|s| s.as_str())
            .filter(|s| !s.trim().is_empty())
    };
    let Some(access) = text("access_token") else {
        return Answer::Again("its token endpoint answered with no access token".into());
    };
    let expires_in = v.get("expires_in").and_then(|n| {
        n.as_u64()
            .or_else(|| n.as_str().and_then(|s| s.trim().parse().ok()))
    });
    Answer::Fresh(Fresh {
        access_token: Secret::from(access),
        refresh_token: text("refresh_token").map(Secret::from),
        expires_in,
        scopes: text("scope").map(|s| s.split_whitespace().map(str::to_string).collect()),
    })
}

// ---------------------------------------------------------------------------
// Trying again
// ---------------------------------------------------------------------------

/// **Grants whose refresh failed, and when each is tried again**: a tick
/// later after the first failure, twice that after each next one, up to
/// [`BACKOFF_MAX`]. In memory: a restart tries each at once.
#[derive(Default)]
pub(crate) struct Tries(HashMap<(HumanId, Id), (u32, u64)>);

impl Tries {
    fn waiting(&self, key: &(HumanId, Id), now: u64) -> bool {
        self.0.get(key).is_some_and(|(_, at)| now < *at)
    }

    /// One more failure: how long until it's tried again, in seconds.
    fn failed(&mut self, key: &(HumanId, Id), now: u64) -> u64 {
        let (n, at) = self.0.entry(key.clone()).or_insert((0, now));
        let wait = TICK
            .as_secs()
            .saturating_mul(1 << (*n).min(16))
            .min(BACKOFF_MAX);
        *n += 1;
        *at = now.saturating_add(wait);
        wait
    }

    fn worked(&mut self, key: &(HumanId, Id)) {
        self.0.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use vilago_core::bluesky::fake::Fake;
    use vilago_core::ponto::{
        Description, Engine, Host, Kind, Origin, Placeholder, Placement, Rule, Shape, Terms,
    };

    const REFRESH: &str = "rt-do-not-print-me-0123456789";
    const ACCESS: &str = "at-do-not-print-me-0123456789";
    const T0: u64 = 1_800_000_000;

    /// **A stand-in token endpoint**: the grant's path, on a local port, over
    /// plain HTTP -- the refresh's own form in every other way.
    struct StandIn(String);

    impl Endpoint for StandIn {
        fn post(&self, _: &HumanId, _: &ponto::Connection, g: &Grant) -> Result<(u16, Vec<u8>)> {
            let rest = g
                .token_endpoint
                .strip_prefix("https://")
                .expect("an https:// endpoint");
            let path = &rest[rest.find('/').unwrap_or(rest.len())..];
            send(&format!("{}{path}", self.0), g)
        }
    }

    use anyhow::Context as _;

    /// **A form POSTed round the way out**, for the stand-in's local
    /// endpoint: asking for JSON, following no redirect, within `TIMEOUT`.
    fn post_form(url: &str, form: &[(&str, &str)], https_only: bool) -> Result<(u16, Vec<u8>)> {
        use std::io::Read as _;
        let client = reqwest::blocking::Client::builder()
            .https_only(https_only)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .context("building the HTTP client")?;
        let resp = client
            .post(url)
            .header("accept", "application/json")
            .header("user-agent", "vilago")
            .form(form)
            .send()
            .context("asking its token endpoint")?;
        let status = resp.status().as_u16();
        let mut body = Vec::new();
        resp.take(ANSWER_MAX as u64 + 1)
            .read_to_end(&mut body)
            .context("reading its token endpoint's answer")?;
        if body.len() > ANSWER_MAX {
            bail!("its token endpoint's answer is longer than {ANSWER_MAX} bytes");
        }
        Ok((status, body))
    }

    /// `g`'s refresh POSTed to `url` round the way out, as the stand-in's.
    fn send(url: &str, g: &Grant) -> Result<(u16, Vec<u8>)> {
        let body = String::from_utf8(refresh_form(g, None, None)).unwrap();
        let form: Vec<(String, String)> = reqwest::Url::parse(&format!("https://x/?{body}"))
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        post_form(url, &pairs, false)
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    /// Yuki's Linear, as linked at `T0`.
    fn connection() -> ponto::Connection {
        ponto::Connection {
            description: linear(),
            secret: Secret::from(ACCESS),
            linked_at: T0,
            agents: None,
        }
    }

    fn home(tag: &str) -> PathBuf {
        let h = vilago_core::test_support::scratch(tag);
        std::fs::create_dir_all(h.join("h")).unwrap();
        h
    }

    fn cfg(home: &Path, person: &str) -> PathBuf {
        Config::capabilities_config_dir(home, person)
    }

    fn linear() -> Description {
        Description {
            id: Id::parse("linear").unwrap(),
            name: "Linear".into(),
            about: String::new(),
            kind: Kind::WebApi,
            engine: Engine::CodeWithPkce,
            hosts: vec![Host::parse("api.linear.app").unwrap()],
            private_host: None,
            placement: Placement::Header {
                name: "Authorization".into(),
                template: "Bearer {}".into(),
            },
            also: vec![],
            placeholder: Placeholder {
                env: vec!["LINEAR_API_KEY".into()],
                shape: Shape::Plain,
            },
            test: None,
            rule: Rule::ReadAndChange,
            always_ask: vec![],
            reads: vec![],
            changes: vec![],
            graphql: None,
            groups: false,
            revoke: None,
            terms: Terms::NotChecked,
            origin: Origin::ByHand,
            asks: Default::default(),
        }
    }

    /// A grant made at `T0` whose access token lives an hour.
    fn grant() -> Grant {
        Grant {
            refresh_token: Secret::from(REFRESH),
            token_endpoint: "https://api.linear.app/oauth/token".into(),
            client_id: "vilago-test-client".into(),
            scopes: vec!["read".into()],
            expires_at: Some(T0 + 3_600),
            refreshed_at: T0,
            dead: None,
            resource: None,
        }
    }

    /// `person`'s Linear, signed in with OAuth at `T0`.
    fn signed_in(home: &Path, person: &str) {
        grant::link(
            &cfg(home, person),
            &linear(),
            &grant(),
            &Secret::from(ACCESS),
            T0,
        )
        .expect("linked");
    }

    fn held(home: &Path, person: &str) -> Grant {
        grant::hold(&cfg(home, person), &linear().id)
            .unwrap()
            .expect("a grant")
            .grant()
            .clone()
    }

    fn secret(home: &Path, person: &str) -> String {
        ponto::load(&cfg(home, person)).connections[0]
            .secret
            .expose()
            .to_string()
    }

    /// Rotates: `rt-<n>` is answered with `at-<n+1>` and `rt-<n+1>`, the
    /// first refresh token with `at-2` and `rt-2`, and a spent one refused,
    /// as Todoist's is. Each answer after `delay`.
    fn rotating(delay: Duration) -> impl Fn(&str, &str, &str) -> (u16, String) + Send + 'static {
        let spent = std::sync::Mutex::new(Vec::<String>::new());
        move |_, _, body| {
            std::thread::sleep(delay);
            let form: HashMap<String, String> = url_form(body);
            let rt = form.get("refresh_token").cloned().unwrap_or_default();
            let mut spent = spent.lock().unwrap();
            if spent.contains(&rt) {
                return (400, r#"{"error":"invalid_grant"}"#.into());
            }
            spent.push(rt.clone());
            let n: u32 = rt
                .strip_prefix("rt-")
                .and_then(|n| n.parse().ok())
                .unwrap_or(1);
            (
                200,
                serde_json::json!({
                    "access_token": format!("at-{}", n + 1),
                    "token_type": "Bearer",
                    "expires_in": 3600,
                    "refresh_token": format!("rt-{}", n + 1),
                    "scope": "read write",
                })
                .to_string(),
            )
        }
    }

    fn url_form(body: &str) -> HashMap<String, String> {
        body.split('&')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.to_string(), v.replace("%3A", ":").replace("%2F", "/")))
            .collect()
    }

    fn outcomes(done: &[(HumanId, Id, Outcome)]) -> Vec<&Outcome> {
        done.iter().map(|(_, _, o)| o).collect()
    }

    // -- when -----------------------------------------------------------------

    #[test]
    fn a_grant_is_due_five_minutes_before_its_access_token_runs_out() {
        let g = grant();
        assert!(!due(&g, T0 + 3_600 - AHEAD - 1));
        assert!(due(&g, T0 + 3_600 - AHEAD));
        assert!(due(&g, T0 + 3_600 + 10), "and after");
    }

    /// **A short-lived token is refreshed at half its life**, not five
    /// minutes before an end that is two minutes away.
    #[test]
    fn a_short_lived_token_is_due_at_half_its_life() {
        let mut g = grant();
        g.expires_at = Some(T0 + 120);
        assert!(!due(&g, T0 + 59));
        assert!(due(&g, T0 + 60));
    }

    /// **Kept alive**: one with no expiry, or a long one, is still refreshed
    /// a week after the last, since grants die when idle.
    #[test]
    fn a_grant_with_no_expiry_or_a_long_one_is_due_after_a_week() {
        let mut g = grant();
        g.expires_at = None;
        assert!(!due(&g, T0 + KEEP_ALIVE - 1));
        assert!(due(&g, T0 + KEEP_ALIVE));
        g.expires_at = Some(T0 + 90 * 24 * 3_600);
        assert!(!due(&g, T0 + KEEP_ALIVE - 1));
        assert!(due(&g, T0 + KEEP_ALIVE));
    }

    // -- what the endpoint said -----------------------------------------------

    #[test]
    fn a_fresh_answer_is_read_with_what_came_with_it() {
        let a = read_answer(
            "Linear",
            200,
            br#"{"access_token":"at-2","refresh_token":"rt-2","expires_in":"7200","scope":"read  write","token_type":"bearer"}"#,
        );
        assert_eq!(
            a,
            Answer::Fresh(Fresh {
                access_token: Secret::from("at-2"),
                refresh_token: Some(Secret::from("rt-2")),
                expires_in: Some(7_200),
                scopes: Some(vec!["read".into(), "write".into()]),
            })
        );
        let a = read_answer(
            "Linear",
            200,
            br#"{"access_token":"at-2","refresh_token":"","scope":" "}"#,
        );
        assert_eq!(
            a,
            Answer::Fresh(Fresh {
                access_token: Secret::from("at-2"),
                refresh_token: None,
                expires_in: None,
                scopes: None,
            }),
            "no new refresh token keeps the old one; no scope keeps the old ones"
        );
    }

    /// **Only a refused refresh token kills a grant**: RFC 6749's
    /// `invalid_grant`, and GitHub's `bad_refresh_token`, which comes with a
    /// 200. The provider's own words never reach the log or the person.
    #[test]
    fn only_a_refused_refresh_token_kills_a_grant() {
        let said = |status, body: &str| read_answer("Linear", status, body.as_bytes());
        assert_eq!(
            said(
                400,
                r#"{"error":"invalid_grant","error_description":"rt-do-not-print-me was revoked"}"#
            ),
            Answer::Refused("Linear refused its refresh token (invalid_grant)".into())
        );
        assert_eq!(
            said(
                200,
                r#"{"error":"bad_refresh_token","error_description":"x"}"#
            ),
            Answer::Refused("Linear refused its refresh token (bad_refresh_token)".into())
        );
        for (status, body, words) in [
            (
                401,
                r#"{"error":"invalid_client"}"#,
                "answered 401: invalid_client",
            ),
            (
                400,
                r#"{"error":"Bad Token, rt-do-not-print-me"}"#,
                "answered 400: an error",
            ),
            (
                503,
                "<html>down</html>",
                "answered 503 with something that isn't JSON",
            ),
            (500, r#"{"access_token":"at-2"}"#, "answered 500"),
            (302, "", "answered 302 with something that isn't JSON"),
            (200, r#"{"token_type":"bearer"}"#, "no access token"),
            (200, r#"["at-2"]"#, "isn't JSON"),
        ] {
            match said(status, body) {
                Answer::Again(w) => {
                    assert!(w.contains(words), "{body}: {w}");
                    assert!(!w.contains("do-not-print"), "{w}");
                }
                other => panic!("{body}: {other:?}"),
            }
        }
    }

    // -- a round --------------------------------------------------------------

    /// **A due grant is refreshed through its token endpoint**: a form with
    /// the refresh token and the client id, asking for JSON, and the new
    /// refresh token and access token kept.
    #[test]
    fn a_due_grant_is_refreshed_and_both_tokens_kept() {
        let home = home("refresh-due");
        signed_in(&home, "yuki");
        let f = Fake::new();
        let endpoint = StandIn(f.url.clone());
        let f = f.start(rotating(Duration::ZERO));
        let mut tries = Tries::default();
        let now = T0 + 3_600 - AHEAD;
        let done = round(&home, &endpoint, &mut tries, now);
        assert_eq!(outcomes(&done), [&Outcome::Refreshed]);
        let seen = f.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            (seen[0].method.as_str(), seen[0].path.as_str()),
            ("POST", "/oauth/token")
        );
        assert_eq!(
            url_form(&seen[0].body),
            HashMap::from([
                ("grant_type".to_string(), "refresh_token".to_string()),
                ("refresh_token".to_string(), REFRESH.to_string()),
                ("client_id".to_string(), "vilago-test-client".to_string()),
            ])
        );
        let header = |k: &str| {
            seen[0]
                .headers
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(header("accept").as_deref(), Some("application/json"));
        assert_eq!(
            header("content-type").as_deref(),
            Some("application/x-www-form-urlencoded")
        );
        let g = held(&home, "yuki");
        assert_eq!(g.refresh_token.expose(), "rt-2");
        assert_eq!(g.expires_at, Some(now + 3_600));
        assert_eq!(g.scopes, ["read", "write"]);
        assert_eq!(
            secret(&home, "yuki"),
            "at-2",
            "the way out's next turn gets it"
        );
    }

    #[test]
    fn a_grant_not_due_sends_nothing() {
        let home = home("refresh-not-due");
        signed_in(&home, "yuki");
        let f = Fake::new();
        let endpoint = StandIn(f.url.clone());
        let f = f.start(rotating(Duration::ZERO));
        let done = round(&home, &endpoint, &mut Tries::default(), T0 + 60);
        assert_eq!(outcomes(&done), [&Outcome::NotDue]);
        assert!(f.seen().is_empty());
        assert_eq!(secret(&home, "yuki"), ACCESS);
    }

    /// **A pasted key has no grant**, and is never sent anywhere.
    #[test]
    fn a_pasted_key_is_left_alone() {
        let home = home("refresh-pasted");
        let mut d = linear();
        d.engine = Engine::Token;
        ponto::link(&cfg(&home, "yuki"), &d, &Secret::from("lin_api_x"), T0).unwrap();
        let f = Fake::new();
        let endpoint = StandIn(f.url.clone());
        let f = f.start(rotating(Duration::ZERO));
        let done = round(&home, &endpoint, &mut Tries::default(), T0 + KEEP_ALIVE);
        assert!(done.is_empty(), "{done:?}");
        assert!(f.seen().is_empty());
    }

    /// **A refused refresh token kills the grant, and its person is told
    /// once**: the next rounds send nothing and say nothing more.
    #[test]
    fn a_dead_grant_is_said_once_and_never_refreshed_again() {
        let home = home("refresh-dead");
        signed_in(&home, "dead-yuki");
        let f = Fake::new();
        let endpoint = StandIn(f.url.clone());
        let f = f.start(|_, _, _| {
            (
                400,
                r#"{"error":"invalid_grant","error_description":"revoked"}"#.into(),
            )
        });
        let mut tries = Tries::default();
        let now = T0 + 3_600;
        let done = round(&home, &endpoint, &mut tries, now);
        assert_eq!(
            outcomes(&done),
            [&Outcome::Died(
                "Linear refused its refresh token (invalid_grant)".into()
            )]
        );
        let told = crate::questions::waiting_for(&HumanId("dead-yuki".into()));
        assert_eq!(told, [said_dead("Linear")]);
        assert_eq!(held(&home, "dead-yuki").dead.map(|d| d.at), Some(now));
        for later in [now + 60, now + KEEP_ALIVE * 2] {
            let done = round(&home, &endpoint, &mut tries, later);
            assert_eq!(outcomes(&done), [&Outcome::Dead]);
        }
        let mut fresh_tries = Tries::default();
        round(&home, &endpoint, &mut fresh_tries, now + 120);
        assert_eq!(f.seen().len(), 1, "a restart doesn't try it again");
        assert_eq!(
            crate::questions::waiting_for(&HumanId("dead-yuki".into())).len(),
            1,
            "nor say it again"
        );
    }

    /// **Anything else is tried again later**, a tick after the first
    /// failure and twice as long after each next, and the grant stays
    /// alive.
    #[test]
    fn a_failure_is_tried_again_later_and_later() {
        let home = home("refresh-failing");
        signed_in(&home, "yuki");
        let f = Fake::new();
        let endpoint = StandIn(f.url.clone());
        let f = f.start(|_, _, _| (503, "down".into()));
        let mut tries = Tries::default();
        let t = T0 + 3_600;
        let tried_at = |at: u64, tries: &mut Tries| {
            let before = f.seen().len();
            round(&home, &endpoint, tries, at);
            f.seen().len() > before
        };
        assert!(tried_at(t, &mut tries));
        assert!(!tried_at(t + 59, &mut tries));
        assert!(tried_at(t + 60, &mut tries), "a tick after the first");
        assert!(!tried_at(t + 60 + 119, &mut tries));
        assert!(
            tried_at(t + 60 + 120, &mut tries),
            "two ticks after the second"
        );
        assert_eq!(held(&home, "yuki").dead, None);
        assert_eq!(secret(&home, "yuki"), ACCESS);
    }

    #[test]
    fn the_wait_doubles_up_to_an_hour_and_ends_when_it_works() {
        let key = (HumanId("yuki".into()), linear().id);
        let mut tries = Tries::default();
        let waits: Vec<u64> = (0..8).map(|_| tries.failed(&key, T0)).collect();
        assert_eq!(waits, [60, 120, 240, 480, 960, 1_920, 3_600, 3_600]);
        assert!(tries.waiting(&key, T0 + 3_599));
        assert!(!tries.waiting(&key, T0 + 3_600));
        tries.worked(&key);
        assert!(!tries.waiting(&key, T0));
        assert_eq!(tries.failed(&key, T0), 60, "from the start again");
    }

    /// **A failed person's grant doesn't hold up another's.**
    #[test]
    fn each_person_is_refreshed_on_their_own() {
        let home = home("refresh-two");
        signed_in(&home, "ann");
        signed_in(&home, "yuki");
        let f = Fake::new();
        let endpoint = StandIn(f.url.clone());
        let _f = f.start(rotating(Duration::ZERO));
        // Ann's grant is one this build can't read.
        let ann = cfg(&home, "ann").join("ponto/linear/grant.json");
        std::fs::write(&ann, "{").unwrap();
        let done = round(&home, &endpoint, &mut Tries::default(), T0 + 3_600);
        assert!(
            matches!(done[0], (ref p, _, Outcome::Failed(_)) if p.0 == "ann"),
            "{done:?}"
        );
        assert_eq!(
            done[1],
            (HumanId("yuki".into()), linear().id, Outcome::Refreshed)
        );
    }

    /// **Never two refreshes at once**: two at the same moment against a
    /// provider that refuses a spent refresh token, as Todoist does. The
    /// second waits for the first, then finds the grant refreshed, so the
    /// token is spent once and the grant lives.
    #[test]
    fn two_refreshes_at_once_spend_the_refresh_token_once() {
        let home = home("refresh-race");
        signed_in(&home, "yuki");
        let f = Fake::new();
        let url = f.url.clone();
        let f = f.start(rotating(Duration::from_millis(300)));
        let now = T0 + 3_600;
        let racers: Vec<_> = (0..2)
            .map(|_| {
                let (cfg, url) = (cfg(&home, "yuki"), url.clone());
                std::thread::spawn(move || refresh(&cfg, &yuki(), &linear().id, &StandIn(url), now))
            })
            .collect();
        let mut got: Vec<Outcome> = racers.into_iter().map(|r| r.join().unwrap()).collect();
        got.sort_by_key(|o| format!("{o:?}"));
        assert_eq!(got, [Outcome::NotDue, Outcome::Refreshed]);
        assert_eq!(f.seen().len(), 1, "one exchange");
        let g = held(&home, "yuki");
        assert_eq!((g.refresh_token.expose(), g.dead), ("rt-2", None));
    }

    /// **No redirects**: a 3xx is an answer, not a place the refresh token
    /// goes next.
    #[test]
    fn the_exchange_follows_no_redirect() {
        let f = Fake::new();
        let url = f.url.clone();
        let f = f.start_with_headers(move |_, path, _| {
            if path == "/oauth/token" {
                (
                    302,
                    vec![("location".into(), format!("{url}/elsewhere"))],
                    String::new(),
                )
            } else {
                (200, vec![], r#"{"access_token":"at-x"}"#.into())
            }
        });
        let (status, _) = send(&format!("{}/oauth/token", f.url), &grant()).unwrap();
        assert_eq!(status, 302);
        assert_eq!(f.seen().len(), 1, "not followed");
        let home = home("refresh-redirect");
        signed_in(&home, "yuki");
        let done = round(
            &home,
            &StandIn(f.url.clone()),
            &mut Tries::default(),
            T0 + 3_600,
        );
        assert!(
            matches!(done[0].2, Outcome::Failed(ref w) if w.contains("302")),
            "{done:?}"
        );
        assert_eq!(f.seen().len(), 2);
        assert_eq!(secret(&home, "yuki"), ACCESS);
    }

    #[test]
    fn an_answer_too_long_is_refused() {
        let f = Fake::new();
        let endpoint = StandIn(f.url.clone());
        let _f = f.start(|_, _, _| {
            (
                200,
                format!(r#"{{"access_token":"{}"}}"#, "a".repeat(ANSWER_MAX)),
            )
        });
        let e = endpoint.post(&yuki(), &connection(), &grant()).unwrap_err();
        assert!(format!("{e:#}").contains("longer than"), "{e:#}");
    }

    /// **A token endpoint that answers every refresh the same**: a new
    /// access token for an hour, and a new refresh token.
    struct Fixed;

    impl Endpoint for Fixed {
        fn post(&self, _: &HumanId, _: &ponto::Connection, _: &Grant) -> Result<(u16, Vec<u8>)> {
            let j = serde_json::json!({
                "access_token": "at-new-do-not-print-0123456789",
                "refresh_token": "rt-new-do-not-print-0123456789",
                "token_type": "Bearer",
                "expires_in": 3_600,
            });
            Ok((200, j.to_string().into_bytes()))
        }
    }

    /// **The turns running with a connection get its new access token**
    /// (step 13a): a turn's grant has its token endpoint for the way out
    /// to answer, and a refresh sends that grant again under its name with
    /// the new token and when it runs out. A turn that ended isn't, nor
    /// another person's, whose own Linear is theirs.
    #[test]
    fn a_refresh_reaches_the_turns_running_with_it() {
        let home = home("ponto-refresh-live-turns");
        signed_in(&home, "yuki");
        signed_in(&home, "ann");
        let mut proxy = crate::proxy::Fake::on(&home);
        let turn = |agent: vilago_core::InstanceKey| ponto::Turn {
            agent,
            started_by: ponto::StartedBy::TheirPerson,
            envoy: false,
            place: ponto::Place::TheirOneToOne,
            unattended: false,
        };
        let asker = |n: u32| crate::held::Asker {
            conv: vilago_core::ConvId("yuki-1to1".into()),
            turn: vilago_core::TurnId(format!("turn-live-{n}")),
            task: None,
            operator: None,
        };
        let j1 = vilago_core::InstanceKey::new("yuki", "j1");
        let ann = vilago_core::InstanceKey::new("ann", "a1");
        let lease =
            crate::proxy::apply(&home, &j1, &mut Vec::new(), &turn(j1.clone()), asker(1)).unwrap();
        let _anns = crate::proxy::apply(&home, &ann, &mut Vec::new(), &turn(ann.clone()), asker(2));
        let (first, _) = proxy.sent();
        let g = first
            .iter()
            .find(|g| g.turn.starts_with("yuki.j1."))
            .expect("yuki's turn");
        let e = &g.entries[0];
        assert_eq!(e.secret.expose(), ACCESS);
        assert_eq!(
            e.token_endpoint,
            Some(vilago_proxy::TokenEndpoint {
                host: "api.linear.app".into(),
                path: "/oauth/token".into(),
                refresh_placeholder: "vilago-refresh:linear".into(),
                revoke: None,
                expires_at: Some(T0 + 3_600),
            })
        );
        let now = T0 + 3_500;
        let done = round(&home, &Fixed, &mut Tries::default(), now);
        assert!(
            done.len() == 2 && done.iter().all(|(.., o)| *o == Outcome::Refreshed),
            "{done:?}"
        );
        // **Each turn once, by its own person's refresh.**
        let (again, _) = proxy.sent();
        assert_eq!(
            again.len(),
            2,
            "{:?}",
            again.iter().map(|g| &g.turn).collect::<Vec<_>>()
        );
        let g2 = again
            .iter()
            .find(|x| x.turn == g.turn)
            .expect("yuki's turn, under its own name");
        assert!(again.iter().any(|x| x.turn.starts_with("ann.a1.")));
        assert_eq!(
            g2.entries[0].secret.expose(),
            "at-new-do-not-print-0123456789"
        );
        assert_eq!(
            g2.entries[0].token_endpoint.as_ref().unwrap().expires_at,
            Some(now + 3_600)
        );
        drop(lease);
        proxy.sent();
        let done = round(&home, &Fixed, &mut Tries::default(), now + 3_600);
        assert!(
            done.iter().all(|(.., o)| *o == Outcome::Refreshed),
            "{done:?}"
        );
        let (after, _) = proxy.sent();
        assert!(
            after.iter().all(|x| !x.turn.starts_with("yuki.")),
            "a turn that ended isn't sent it"
        );
    }

    /// **The exchange goes through the way out, never round it** (step
    /// 13a3; j2's N2 on #1407): on a grant of its own, `refresh.yuki.*`,
    /// holding Linear alone, read-only but for its token endpoint's POST,
    /// with no token endpoint for the way out to answer, revoked after. With
    /// no way out nothing is sent, and it's tried again; the key stays.
    #[test]
    fn the_exchange_goes_through_the_way_out_never_round_it() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        for running in [false, true] {
            let home = home(&format!("refresh-way-out-{running}"));
            signed_in(&home, "yuki");
            let mut proxy = running.then(|| crate::proxy::Fake::on(&home));
            let way_out = WayOut {
                home: home.clone(),
                rt: rt.handle().clone(),
            };
            let done = round(&home, &way_out, &mut Tries::default(), T0 + 3_600);
            let [(_, _, Outcome::Failed(why))] = done.as_slice() else {
                panic!("{done:?}")
            };
            assert!(!why.contains(REFRESH) && !why.contains(ACCESS), "{why}");
            assert_eq!(secret(&home, "yuki"), ACCESS, "kept as it was");
            assert_eq!(held(&home, "yuki").refresh_token.expose(), REFRESH);
            let Some(proxy) = proxy.as_mut() else {
                assert!(why.contains("the way out isn't running"), "{why}");
                continue;
            };
            // Nothing listens at the fake's address: it fails, after the grant.
            let (grants, revoked) = proxy.sent();
            let [g] = grants.as_slice() else {
                panic!("one grant: {}", grants.len())
            };
            assert!(g.turn.starts_with("refresh.yuki."), "{}", g.turn);
            let [e] = g.entries.as_slice() else {
                panic!("the connection alone: {}", g.entries.len())
            };
            assert_eq!(
                (e.connection.as_str(), e.rule),
                ("linear", vilago_proxy::Rule::ReadOnly)
            );
            assert!(
                e.reads.contains(&"POST /oauth/token".to_string()),
                "{:?}",
                e.reads
            );
            assert!(e.token_endpoint.is_none(), "not one the way out answers");
            assert_eq!(revoked, std::slice::from_ref(&g.turn));
        }
    }

    /// **Ruled by its host, the exchange still goes** (j2 on t3844): it
    /// carries no placeholder, so the way out rules it by the strictest
    /// entry on its host -- its grant's only one, read only, where its
    /// token endpoint's POST is a read. Nothing else on the host is.
    #[test]
    fn ruled_by_its_host_the_exchange_still_goes() {
        let g = grant();
        let t = through(&g.token_endpoint);
        assert!(!t.placed, "nothing placed");
        let own = crate::proxy::own_grant(&yuki(), &linear(), &Secret::from(ACCESS), &t);
        assert!(vilago_proxy::passes_keyless(
            &own,
            "api.linear.app",
            "POST",
            "/oauth/token"
        ));
        assert!(!vilago_proxy::passes_keyless(
            &own,
            "api.linear.app",
            "POST",
            "/oauth/revoke"
        ));
    }

    /// **An MCP server's refresh names its resource** (step 11; RFC 8707):
    /// one signed in through the browser from a catalog entry found by that
    /// server's resource metadata, and no other.
    #[test]
    fn an_mcp_servers_refresh_names_its_resource() {
        let mcp = "https://mcp.notion.com/mcp";
        let entry = |found_at| {
            let mut e = ponto::catalog::find("linear").unwrap();
            e.code = Some(ponto::catalog::CodeSignIn {
                found_at,
                scopes: vec![],
                revoke: ponto::Revoke::Page("https://www.notion.so/my-integrations".into()),
                operators_app: None,
            });
            Some(e)
        };
        let mut c = connection();
        c.description.origin = Origin::Catalog;
        let resource = ponto::catalog::Discovery::Resource(mcp.into());
        assert_eq!(
            resource_for(&c, entry(resource.clone())).as_deref(),
            Some(mcp)
        );
        let issuer = ponto::catalog::Discovery::Issuer("https://mcp.notion.com".into());
        assert_eq!(resource_for(&c, entry(issuer)), None, "found by its issuer");
        assert_eq!(resource_for(&c, None), None, "no entry");
        assert_eq!(
            resource_for(&c, Some(ponto::catalog::find("linear").unwrap())),
            None,
            "no sign-in"
        );
        let mut by_device = c.clone();
        by_device.description.engine = Engine::DeviceGrant;
        assert_eq!(
            resource_for(&by_device, entry(resource.clone())),
            None,
            "a device's"
        );
        let mut by_hand = c.clone();
        by_hand.description.origin = Origin::ByHand;
        assert_eq!(
            resource_for(&by_hand, entry(resource)),
            None,
            "not the catalog's"
        );
        // **An MCP server added by its address** (step 11c): its address,
        // with no entry; a pasted key's names none.
        let mut by_address = by_hand.clone();
        by_address.description.kind = ponto::Kind::RemoteMcp {
            url: "https://mcp.example.com/mcp".into(),
        };
        assert_eq!(
            resource_for(&by_address, None).as_deref(),
            Some("https://mcp.example.com/mcp")
        );
        by_address.description.engine = Engine::Token;
        assert_eq!(resource_for(&by_address, None), None, "a pasted key's");
        let body = String::from_utf8(exchange(&grant(), Some(mcp), None).body.unwrap()).unwrap();
        assert_eq!(
            body,
            format!(
                "grant_type=refresh_token&refresh_token={REFRESH}&client_id=vilago-test-client\
                 &resource=https%3A%2F%2Fmcp.notion.com%2Fmcp"
            )
        );
        // No catalog entry signs in by an MCP server's resource yet.
        assert_eq!(resource_of(&c), None);
    }

    /// **A refresh on the operator's app sends its secret** (#1503; RFC 6749
    /// §2.3.1): Google's takes only clients with one. It's Gmail's,
    /// signed in through the browser from the catalog, once the operator's
    /// app is there; never another connection's, nor one pasted.
    #[test]
    fn a_refresh_on_the_operators_app_sends_its_secret() {
        let s = Secret::from("op-secret-do-not-print");
        let mcp = "https://gmailmcp.googleapis.com/mcp/v1";
        let body =
            String::from_utf8(exchange(&grant(), Some(mcp), Some(&s)).body.unwrap()).unwrap();
        assert_eq!(
            body,
            format!(
                "grant_type=refresh_token&refresh_token={REFRESH}&client_id=vilago-test-client\
                 &client_secret=op-secret-do-not-print\
                 &resource=https%3A%2F%2Fgmailmcp.googleapis.com%2Fmcp%2Fv1"
            )
        );
        let home = home("ponto-refresh-operators-secret");
        let mut c = connection();
        c.description = ponto::catalog::google_gmail_mcp()
            .describe_code_signed_in(&Default::default())
            .unwrap()
            .unwrap()
            .0;
        let whose = |c: &ponto::Connection| {
            crate::ponto_device::refresh_secret_with_google(&home, c)
                .map(|s| s.expose().to_string())
        };
        assert_eq!(whose(&c), None, "no app on this install yet");
        std::fs::write(
            Config::path(&home),
            "[ponto.client_ids]\ngoogle-workspace = \"123-abc.apps.googleusercontent.com\"\n",
        )
        .unwrap();
        assert_eq!(whose(&c), None, "its id, but no secret");
        let kept = crate::ponto_device::app_secret(&home, "google-workspace");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, "op-secret-do-not-print\n").unwrap();
        assert!(
            crate::ponto_device::refresh_secret(&home, &c).is_none(),
            "off the service list"
        );
        assert_eq!(whose(&c).as_deref(), Some("op-secret-do-not-print"));
        let mut pasted = c.clone();
        pasted.description.engine = Engine::Token;
        assert_eq!(whose(&pasted), None, "a pasted key's");
        let mut by_hand = c.clone();
        by_hand.description.origin = Origin::ByHand;
        assert_eq!(whose(&by_hand), None, "not the catalog's");
        let mut linear = connection();
        linear.description.origin = Origin::Catalog;
        assert_eq!(whose(&linear), None, "on vilago's own client");
    }

    /// **What it sends**: the refresh's form, asking for JSON, with nothing
    /// placed -- so no old access token goes beside it, and its answer, the
    /// new tokens, isn't masked.
    #[test]
    fn the_exchange_is_its_form_with_nothing_placed() {
        let req = exchange(&grant(), None, None);
        assert_eq!(req.method, reqwest::Method::POST);
        assert_eq!(req.url, "https://api.linear.app/oauth/token");
        assert_eq!(
            String::from_utf8(req.body.unwrap()).unwrap(),
            format!(
                "grant_type=refresh_token&refresh_token={REFRESH}&client_id=vilago-test-client"
            )
        );
        assert!(req
            .headers
            .contains(&("accept".into(), "application/json".into())));
        assert!(!req
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("authorization")));
        let t = through(&req.url);
        assert_eq!((t.name, t.placed), ("refresh", false));
        assert_eq!(t.reads, ["POST /oauth/token"]);
        assert_eq!(t.within, TIMEOUT);
    }

    /// **What the way out's answer means**: its status and body, kept for
    /// Setup as the refresh owner's; one cut short, refused; none, said in
    /// the harness's words.
    #[test]
    fn the_way_outs_answer_is_kept_for_setup_and_said() {
        use crate::proxy::{Answered, NotSent};
        let home = home("refresh-answered");
        let url = "https://api.linear.app/oauth/token";
        let a = |status: u16, body: &str, cut: bool| {
            Ok(Answered {
                status,
                content_type: Some("application/json".into()),
                body: body.as_bytes().to_vec(),
                cut,
                headers: vec![],
            })
        };
        let got = answered(&home, &yuki(), "linear", url, a(200, "{}", false)).unwrap();
        assert_eq!(got, (200, b"{}".to_vec()));
        let calls = crate::ponto_calls::recent(&home, &yuki(), "linear", 5);
        let [c] = calls.as_slice() else {
            panic!("{calls:?}")
        };
        assert_eq!(
            (
                c.by.as_str(),
                c.method.as_str(),
                c.host.as_str(),
                c.path.as_str()
            ),
            ("refresh", "POST", "api.linear.app", "/oauth/token")
        );
        assert_eq!(
            (c.status, c.what.as_str(), c.agent.as_deref()),
            (Some(200), "sent", None)
        );
        let e = answered(&home, &yuki(), "linear", url, a(200, "{", true)).unwrap_err();
        assert!(format!("{e:#}").contains("longer than"), "{e:#}");
        for (sent, said) in [
            (Err(NotSent::Off), "the way out isn't running"),
            (
                Err(NotSent::Refused("the address is private".into())),
                "the way out refused it: the address is private",
            ),
            (Err(NotSent::Failed("timed out".into())), "timed out"),
        ] {
            let e = answered(&home, &yuki(), "linear", url, sent).unwrap_err();
            assert!(format!("{e:#}").contains(said), "{e:#}");
        }
    }

    /// **A JWT-shaped placeholder says when its token really runs out**
    /// (step 13a2): a turn's grant has one with its grant's `exp`, in the
    /// variable its tools read too, and a refresh sends one with the new
    /// `exp`, which the token endpoint's answer gives a tool that refreshes.
    #[test]
    fn a_jwt_shaped_placeholder_carries_its_grants_exp() {
        let home = home("ponto-refresh-jwt");
        let mut d = linear();
        d.placeholder.shape = Shape::Jwt;
        grant::link(&cfg(&home, "kim"), &d, &grant(), &Secret::from(ACCESS), T0).unwrap();
        let mut proxy = crate::proxy::Fake::on(&home);
        let kim = vilago_core::InstanceKey::new("kim", "k1");
        let turn = ponto::Turn {
            agent: kim.clone(),
            started_by: ponto::StartedBy::TheirPerson,
            envoy: false,
            place: ponto::Place::TheirOneToOne,
            unattended: false,
        };
        let asker = crate::held::Asker {
            conv: vilago_core::ConvId("kim-1to1".into()),
            turn: vilago_core::TurnId(format!("turn-jwt-{}", line!())),
            task: None,
            operator: None,
        };
        let mut env = Vec::new();
        let _lease = crate::proxy::apply(&home, &kim, &mut env, &turn, asker).unwrap();
        let (first, _) = proxy.sent();
        let g = first
            .iter()
            .find(|g| g.turn.starts_with("kim.k1."))
            .expect("kim's turn");
        let e = &g.entries[0];
        let at = ponto::jwt_placeholder("linear", Some(T0 + 3_600));
        assert!(e.jwt);
        assert_eq!(e.placeholder, at);
        assert_eq!(
            env.iter()
                .find(|(k, _)| k == "LINEAR_API_KEY")
                .map(|(_, v)| v.as_str()),
            Some(at.as_str()),
            "its variable"
        );
        let now = T0 + 3_500;
        let done = round(&home, &Fixed, &mut Tries::default(), now);
        assert!(
            matches!(done.as_slice(), [(_, _, Outcome::Refreshed)]),
            "{done:?}"
        );
        let (again, _) = proxy.sent();
        let g2 = again.iter().find(|x| x.turn == g.turn).expect("sent again");
        assert_eq!(
            g2.entries[0].placeholder,
            ponto::jwt_placeholder("linear", Some(now + 3_600))
        );
    }
}
