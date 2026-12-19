//! **A connection's OAuth grant** (`docs/designs/2026-10-31-ponto.md`, step
//! 12): what keeps a signed-in connection's access token alive -- its
//! refresh token, where to spend it, and when the access token runs out.
//!
//! **On disk,** beside the connection's description and secret:
//! `ponto/<id>/grant.json`, 0600. **The access token is the connection's
//! `secret`,** where a pasted key goes, so the way out gives every new turn
//! the current one; a turn already running is sent it again after a
//! refresh (step 13a). Disconnect
//! ([`super::unlink`]) forgets the grant with the rest of the directory, and
//! a key pasted by hand ([`super::link`]) drops it, so no refresh writes
//! over that key.
//!
//! **One writer per grant** (the design's "What the OAuth refresh must get
//! right"). Refresh tokens rotate, and replaying a spent one revokes the
//! whole grant at Todoist, Fastmail, Notion's MCP server, Strava, Box and
//! Calendly. So every write goes through a [`Holding`], which holds the
//! connection's lock from the read, through the exchange, to the write:
//! never two refreshes at once, and never one spending a token another has
//! already spent. Every other writer of the connection takes the same lock
//! ([`super::link`], [`super::redescribe`], [`super::unlink`]), so none is
//! between a refresh's read and its write either.
//!
//! **The refresh token first, then the access token, then when it runs
//! out,** each written whole (`atomic::replace`). The first write keeps the
//! old expiry, so a crash after it leaves the old access token beside the
//! new refresh token in a grant that is still due: the next round spends
//! the new one at once (j2's N1 on #1373). The other order could lose the
//! only refresh token that still works.
//!
//! **No engine makes one yet.** Step 13b's device grant and step 14's code
//! with PKCE will, through [`link`]. The refresh itself is the harness's
//! (`crates/vilago/src/ponto_refresh.rs`).

use super::{Connection, Description, Engine, Id};
use crate::atomic::Locked;
use crate::Secret;
use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// In a connection's directory: its [`Grant`], as JSON, 0600.
pub const GRANT: &str = "grant.json";
/// **The most of a grant read from disk**: room for a refresh token of
/// [`super::SECRET_MAX`], and scopes at both bounds below, written as JSON.
const GRANT_MAX: u64 = 64 * 1024;
/// **The most scopes one grant keeps** (t4306): real servers grant far more
/// than 64. Cloudflare's MCP server lists 403 (2026-11-03), and a person
/// may grant every one on its page, which 64 refused as a sign-in.
pub const SCOPES_MAX: usize = 1024;
/// **The most bytes a grant's scopes take**, joined as a token endpoint
/// says them, a space between each: Cloudflare's 403 take 8,137.
pub const SCOPES_BYTES_MAX: usize = 16 * 1024;
/// The longest client id, scope or reason kept.
const WORD_MAX: usize = 256;

/// **Whether connections signed in with `engine` have a grant**: the two
/// OAuth engines. A pasted key, a session or a signature has none.
pub fn has_grant(engine: Engine) -> bool {
    matches!(engine, Engine::DeviceGrant | Engine::CodeWithPkce)
}

/// **A connection's grant.** `{:?}` shows the refresh token as
/// `Secret(redacted)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// **Spent once used** where the provider rotates them.
    pub refresh_token: Secret,
    /// The provider's token endpoint: `https://`, on one of the
    /// connection's hosts, since the refresh token is sent there.
    pub token_endpoint: String,
    /// The app the person signed in to: the project's, the operator's, or a
    /// CIMD document's URL (the design's "Who registers the app").
    pub client_id: String,
    /// What the person agreed to, as the provider last said it.
    pub scopes: Vec<String>,
    /// **When the access token in `secret` stops working,** Unix seconds.
    /// `None` when the provider didn't say.
    pub expires_at: Option<u64>,
    /// When the access token was last made, Unix seconds: the keep-alive
    /// counts from here.
    pub refreshed_at: u64,
    /// **The provider refused the refresh token**, so the person signs in
    /// again. Nothing refreshes a dead grant.
    pub dead: Option<Dead>,
    /// **The resource its refresh names** (RFC 8707), where its sign-in
    /// found one other than the connection's own address: an MCP server
    /// added by its address whose metadata names its origin, or a prefix of
    /// its path (j2 on #1455). `None` everywhere else, and so not written:
    /// a grant without it reads as before, in any build.
    pub resource: Option<String>,
}

/// **Why a grant died**, in the harness's words, never the provider's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dead {
    /// Unix seconds.
    pub at: u64,
    pub why: String,
}

/// **`grant.json` as it is written.** Plain strings, since a [`Secret`] has
/// no `Serialize`: this is the one place the refresh token is written, and
/// nothing else holds it as a `String`.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    refresh_token: String,
    token_endpoint: String,
    client_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires_at: Option<u64>,
    refreshed_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dead: Option<Dead>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource: Option<String>,
}

impl Grant {
    /// **Whether this is a grant the harness will keep for `d`**: `d` signs
    /// in with OAuth, and the refresh token goes only to one of its hosts.
    /// What is wrong is said, never the token.
    pub fn check(&self, d: &Description) -> Result<()> {
        if !has_grant(d.engine) {
            bail!("{} doesn't sign in with OAuth, so it has no grant", d.name);
        }
        let t = self.refresh_token.expose();
        if t.is_empty() {
            bail!("the refresh token is empty");
        }
        if t.len() > super::SECRET_MAX {
            bail!(
                "the refresh token is longer than {} bytes",
                super::SECRET_MAX
            );
        }
        if !t.bytes().all(|b| b.is_ascii_graphic()) {
            bail!("the refresh token has a space, a line break or a character that isn't plain ASCII in it");
        }
        let h = super::https_host(&self.token_endpoint).context("its token endpoint")?;
        if !d.hosts.contains(&h) {
            bail!(
                "its token endpoint is at {h}, which isn't one of {}'s hosts",
                d.name
            );
        }
        if self.token_endpoint.contains('#') {
            bail!("its token endpoint has a # in it");
        }
        word("its client id", &self.client_id)?;
        // **Its resource, where it names one**: a plain https:// address on
        // one of the connection's hosts.
        if let Some(r) = &self.resource {
            let h = super::https_host(r).context("its resource")?;
            if !d.hosts.contains(&h) || r.contains(['#', '?']) || r.len() > 512 {
                bail!(
                    "its resource isn't a plain address on one of {}'s hosts",
                    d.name
                );
            }
        }
        if self.scopes.len() > SCOPES_MAX {
            bail!("it names more than {SCOPES_MAX} scopes");
        }
        if joined_len(&self.scopes) > SCOPES_BYTES_MAX {
            bail!("its scopes take more than {SCOPES_BYTES_MAX} bytes together");
        }
        for s in &self.scopes {
            word("a scope", s)?;
        }
        if let Some(dead) = &self.dead {
            if dead.why.is_empty()
                || dead.why.chars().count() > WORD_MAX
                || dead.why.contains(char::is_control)
            {
                bail!("why it died isn't one line of at most {WORD_MAX} characters");
            }
        }
        Ok(())
    }

    /// **When an access token made at `now` runs out**: `expires_in` from
    /// now, or the last token's life when the provider didn't say or said
    /// 0 (j2's N3 on #1373). Waiting a week for a token that likely lasts
    /// an hour would give turns an expired one, and 0 would make the grant
    /// due every minute. `None` when no token has said.
    fn runs_out(&self, expires_in: Option<u64>, now: u64) -> Option<u64> {
        let life = match expires_in {
            Some(s) if s > 0 => Some(s),
            _ => self
                .expires_at
                .map(|at| at.saturating_sub(self.refreshed_at))
                .filter(|l| *l > 0),
        };
        life.map(|l| now.saturating_add(l))
    }

    fn to_json(&self) -> Result<Vec<u8>> {
        serde_json::to_vec_pretty(&Wire {
            refresh_token: self.refresh_token.expose().to_string(),
            token_endpoint: self.token_endpoint.clone(),
            client_id: self.client_id.clone(),
            scopes: self.scopes.clone(),
            expires_at: self.expires_at,
            refreshed_at: self.refreshed_at,
            dead: self.dead.clone(),
            resource: self.resource.clone(),
        })
        .context("writing a grant")
    }

    fn from_json(text: &str) -> Result<Grant> {
        // Never `{e}` of serde's error: it can quote what it read.
        let w: Wire = serde_json::from_str(text).map_err(|_| {
            anyhow::anyhow!("a grant this build doesn't read: an older or newer build's")
        })?;
        Ok(Grant {
            refresh_token: Secret::from(w.refresh_token),
            token_endpoint: w.token_endpoint,
            client_id: w.client_id,
            scopes: w.scopes,
            expires_at: w.expires_at,
            refreshed_at: w.refreshed_at,
            dead: w.dead,
            resource: w.resource,
        })
    }
}

/// **The scopes a provider said, as kept**: each well formed, and the
/// first that fit [`SCOPES_MAX`] and [`SCOPES_BYTES_MAX`]. They are only
/// for the person to read, so one that isn't is dropped rather than
/// refusing the refresh it came with (j2's N2 on #1373), or the sign-in
/// (t4306): either way the provider has issued its refresh token.
pub fn kept_scopes(said: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    let mut len = 0;
    for s in said.into_iter().filter(|s| word("a scope", s).is_ok()) {
        let more = s.len() + usize::from(!kept.is_empty());
        if kept.len() == SCOPES_MAX || len + more > SCOPES_BYTES_MAX {
            break;
        }
        len += more;
        kept.push(s);
    }
    kept
}

/// The length of `scopes` joined with a space between each.
fn joined_len(scopes: &[String]) -> usize {
    scopes.iter().map(String::len).sum::<usize>() + scopes.len().saturating_sub(1)
}

/// A client id or a scope: 1 to [`WORD_MAX`] printable ASCII characters,
/// with no space, `"` or `\` (RFC 6749's `scope-token`).
fn word(what: &str, s: &str) -> Result<()> {
    if s.is_empty()
        || s.len() > WORD_MAX
        || !s
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
    {
        bail!("{what} isn't 1 to {WORD_MAX} printable characters with no space, \" or \\");
    }
    Ok(())
}

/// **What a refresh gave back**: a new access token, and what came with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fresh {
    pub access_token: Secret,
    /// A new refresh token, when the provider rotates them. `None` keeps
    /// the one spent (RFC 6749 §6).
    pub refresh_token: Option<Secret>,
    /// Seconds from now.
    pub expires_in: Option<u64>,
    /// The scopes, when the provider says them.
    pub scopes: Option<Vec<String>>,
}

/// **A connection's grant, held**: its lock is held until this is dropped,
/// so whoever holds one is the grant's only writer. Got only from [`hold`].
pub struct Holding {
    _lock: Locked,
    dir: PathBuf,
    connection: Connection,
    grant: Grant,
}

/// **Hold connection `id`'s grant**, waiting for whoever holds it now.
/// `None` when it has none: not linked, or not signed in with OAuth.
/// An error when it has one this build can't use.
pub fn hold(capabilities_config: &Path, id: &Id) -> Result<Option<Holding>> {
    let dir = super::root(capabilities_config).join(id.as_str());
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Ok(None);
    }
    let lock = super::lock(capabilities_config, id)?;
    let Some(grant) = read(&dir)? else {
        return Ok(None);
    };
    let connection = super::read_one(&dir, id.as_str())?;
    grant.check(&connection.description)?;
    Ok(Some(Holding {
        _lock: lock,
        dir,
        connection,
        grant,
    }))
}

/// **Connection `id` and its grant as they are on disk now**, without
/// holding it: for what only reads them -- a turn's grant (step 13a) -- and
/// mustn't wait out a refresh. Each file is written whole, so neither is
/// half-written, though a refresh may be between its writes. `None` when
/// it has no grant.
pub fn peek(capabilities_config: &Path, id: &Id) -> Result<Option<(Connection, Grant)>> {
    let dir = super::root(capabilities_config).join(id.as_str());
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Ok(None);
    }
    let Some(grant) = read(&dir)? else {
        return Ok(None);
    };
    let connection = super::read_one(&dir, id.as_str())?;
    grant.check(&connection.description)?;
    Ok(Some((connection, grant)))
}

/// The grant in `dir`, if it has one.
fn read(dir: &Path) -> Result<Option<Grant>> {
    let path = dir.join(GRANT);
    if std::fs::symlink_metadata(&path).is_err() {
        return Ok(None);
    }
    let text = super::read_bounded(&path, GRANT_MAX)?;
    Grant::from_json(&text).map(Some)
}

impl Holding {
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn grant(&self) -> &Grant {
        &self.grant
    }

    /// **Keep what a refresh gave back**, in three writes:
    /// 1. **the new refresh token,** beside the old expiry, so the grant is
    ///    still due. A crash after this, or an access token that can't be
    ///    sent, leaves a grant the next round refreshes with the one
    ///    refresh token that still works (j2's N1 on #1373);
    /// 2. **the new access token,** as the connection's secret;
    /// 3. **when it runs out, and the scopes.**
    ///
    /// **The provider has spent the old refresh token by now,** so nothing
    /// else it said refuses the new one: scopes that aren't well formed are
    /// dropped (N2), and an access token the connection can't send is an
    /// error only once the new refresh token is kept. Refused before any
    /// write: a connection that changed while it was held (below), or a new
    /// refresh token this build can't keep.
    pub fn keep(self, fresh: Fresh, now: u64) -> Result<Connection> {
        let d = &self.connection.description;
        self.still_mine()?;
        let path = self.dir.join(GRANT);
        let mut g = self.grant.clone();
        if let Some(r) = fresh.refresh_token {
            g.refresh_token = r;
        }
        g.dead = None;
        g.check(d)?;
        crate::atomic::replace(&path, &g.to_json()?, Some(0o600))?;
        super::check_secret(&fresh.access_token)
            .context("the new access token isn't one the harness can send")?;
        d.takes(&fresh.access_token)
            .context("the new access token can't go where its description says")?;
        crate::atomic::replace(
            &self.dir.join(super::SECRET),
            fresh.access_token.expose().as_bytes(),
            Some(0o600),
        )?;
        if let Some(s) = fresh.scopes {
            g.scopes = kept_scopes(s);
        }
        g.expires_at = self.grant.runs_out(fresh.expires_in, now);
        g.refreshed_at = now;
        crate::atomic::replace(&path, &g.to_json()?, Some(0o600))?;
        Ok(Connection {
            secret: fresh.access_token,
            ..self.connection
        })
    }

    /// **Mark the grant dead,** saying why, so nothing refreshes it again
    /// until the person signs in again. Its access token stays: the
    /// provider refuses it soon enough, and Disconnect forgets it.
    pub fn kill(self, why: &str, now: u64) -> Result<Grant> {
        let mut g = self.grant.clone();
        g.dead = Some(Dead {
            at: now,
            why: why
                .chars()
                .filter(|c| !c.is_control())
                .take(WORD_MAX)
                .collect(),
        });
        g.check(&self.connection.description)?;
        self.still_mine()?;
        crate::atomic::replace(&self.dir.join(GRANT), &g.to_json()?, Some(0o600))?;
        Ok(g)
    }

    /// **Whether the grant on disk is still the one held.** Every writer of
    /// the connection holds this lock, Disconnect and a pasted key among them
    /// ([`super::unlink`], [`super::link`]), so they wait for the hold. This
    /// is the check behind that, for a directory changed by something that
    /// doesn't take it: a refresh token that is gone or another means what
    /// came back is the old grant's, and writing it would put it over
    /// whatever is there now.
    fn still_mine(&self) -> Result<()> {
        // Both tokens are the harness's own: this isn't a check of one
        // somebody presented, which `Secret`'s `PartialEq` is not for.
        match read(&self.dir) {
            Ok(Some(g)) if g.refresh_token == self.grant.refresh_token => Ok(()),
            _ => bail!(
                "{} was disconnected or connected again meanwhile, so nothing was kept",
                self.connection.description.name
            ),
        }
    }
}

/// **Link a connection signed in with OAuth**: its grant first, then its
/// description and access token as [`super::link`] keeps any connection's.
/// Under the connection's lock, so no refresh is between the two, and
/// taken once: [`super::link_holding`] doesn't take it again. A link that
/// fails puts back the grant that was there, or none.
pub fn link(
    capabilities_config: &Path,
    d: &Description,
    grant: &Grant,
    access_token: &Secret,
    now: u64,
) -> Result<Connection> {
    // What `super::link` refuses before it writes, refused before the
    // grant is: only a clash or the disk is left to fail after it.
    d.check()?;
    d.check_filled()?;
    super::check_secret(access_token)?;
    d.takes(access_token)?;
    grant.check(d)?;
    if grant.dead.is_some() {
        bail!("a dead grant can't be linked");
    }
    let root = super::root(capabilities_config);
    super::private_dir(&root)?;
    let _one_writer = super::lock(capabilities_config, &d.id)?;
    let dir = root.join(d.id.as_str());
    super::private_dir(&dir)?;
    let path = dir.join(GRANT);
    let before = match std::fs::symlink_metadata(&path) {
        Ok(_) => Some(super::read_bounded(&path, GRANT_MAX)?),
        Err(_) => None,
    };
    crate::atomic::replace(&path, &grant.to_json()?, Some(0o600))?;
    let e = match super::link_holding(
        capabilities_config,
        d,
        access_token,
        now,
        super::Key::Granted,
    ) {
        Ok(c) => return Ok(c),
        Err(e) => e,
    };
    let put_back = match &before {
        Some(text) => crate::atomic::replace(&path, text.as_bytes(), Some(0o600)),
        None => std::fs::remove_file(&path)
            .and_then(|()| std::fs::remove_file(crate::atomic::lock_path_for(&path)))
            .map_err(Into::into),
    };
    if let Err(p) = put_back {
        return Err(e.context(format!("and its grant wasn't put back: {p:#}")));
    }
    if before.is_none() {
        // Made for this link, and empty unless something else is in it.
        let _ = std::fs::remove_dir(&dir);
    }
    Err(e)
}

#[cfg(test)]
mod tests {
    use super::super::{
        load, root, unlink, Host, Kind, Origin, Placeholder, Placement, Rule, Shape, Terms,
        SECRET_MAX,
    };
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const REFRESH: &str = "rt-do-not-print-me-0123456789";
    const ACCESS: &str = "at-do-not-print-me-0123456789";

    fn config() -> PathBuf {
        crate::test_support::scratch("ponto-grant")
    }

    fn host(s: &str) -> Host {
        Host::parse(s).unwrap()
    }

    /// Linear, signed in with OAuth's code (step 14's first services).
    fn linear() -> Description {
        Description {
            id: Id::parse("linear").unwrap(),
            name: "Linear".into(),
            about: String::new(),
            kind: Kind::WebApi,
            engine: Engine::CodeWithPkce,
            hosts: vec![host("api.linear.app")],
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

    fn grant() -> Grant {
        Grant {
            refresh_token: Secret::from(REFRESH),
            token_endpoint: "https://api.linear.app/oauth/token".into(),
            client_id: "https://vilago.example/oauth/client.json".into(),
            scopes: vec!["read".into(), "write".into()],
            expires_at: Some(1_000 + 3_600),
            refreshed_at: 1_000,
            dead: None,
            resource: None,
        }
    }

    fn linked(cfg: &Path) -> Connection {
        link(cfg, &linear(), &grant(), &Secret::from(ACCESS), 1_000).expect("linked")
    }

    fn dir(cfg: &Path) -> PathBuf {
        root(cfg).join("linear")
    }

    fn on_disk(cfg: &Path, name: &str) -> String {
        std::fs::read_to_string(dir(cfg).join(name)).unwrap()
    }

    fn fresh(access: &str, refresh: Option<&str>) -> Fresh {
        Fresh {
            access_token: Secret::from(access),
            refresh_token: refresh.map(Secret::from),
            expires_in: Some(7_200),
            scopes: None,
        }
    }

    // -- the grant itself ---------------------------------------------------

    #[test]
    fn only_the_oauth_engines_have_a_grant() {
        assert!(has_grant(Engine::DeviceGrant));
        assert!(has_grant(Engine::CodeWithPkce));
        for e in [Engine::Token, Engine::SigV4] {
            assert!(!has_grant(e), "{e:?}");
        }
        let mut d = linear();
        d.engine = Engine::Token;
        let e = grant().check(&d).unwrap_err().to_string();
        assert!(e.contains("doesn't sign in with OAuth"), "{e}");
    }

    /// **The refresh token goes only to the connection's own hosts,** over
    /// `https://`: the token endpoint is where it is sent.
    #[test]
    fn the_token_endpoint_is_https_on_one_of_its_hosts() {
        let d = linear();
        grant().check(&d).expect("api.linear.app is Linear's");
        for (endpoint, says) in [
            (
                "https://collector.example/token",
                "isn't one of Linear's hosts",
            ),
            (
                "http://api.linear.app/oauth/token",
                "isn't an https:// address",
            ),
            ("https://api.linear.app:8443/oauth/token", "has a port"),
            ("https://yuki@api.linear.app/oauth/token", "user name"),
            ("https://api.linear.app/oauth/token#x", "has a # in it"),
        ] {
            let mut g = grant();
            g.token_endpoint = endpoint.into();
            let e = format!("{:#}", g.check(&d).unwrap_err());
            assert!(e.contains(says), "{endpoint}: {e}");
        }
    }

    #[test]
    fn a_grant_is_refused_for_what_is_wrong_and_never_says_the_token() {
        let d = linear();
        type Spoil = Box<dyn Fn(&mut Grant)>;
        let cases: Vec<(Spoil, &str)> = vec![
            (Box::new(|g| g.refresh_token = Secret::from("")), "is empty"),
            (
                Box::new(|g| g.refresh_token = Secret::from(format!("{REFRESH} x"))),
                "has a space",
            ),
            (
                Box::new(|g| g.refresh_token = Secret::from("x".repeat(SECRET_MAX + 1))),
                "longer than",
            ),
            (Box::new(|g| g.client_id = String::new()), "client id"),
            (Box::new(|g| g.client_id = "a b".into()), "client id"),
            (Box::new(|g| g.scopes = vec!["re\"ad".into()]), "a scope"),
            (
                Box::new(|g| g.scopes = vec!["read".into(); SCOPES_MAX + 1]),
                "more than 1024 scopes",
            ),
            (
                Box::new(|g| g.scopes = vec!["s".repeat(WORD_MAX); 64]),
                "more than 16384 bytes together",
            ),
            (
                Box::new(|g| {
                    g.dead = Some(Dead {
                        at: 1,
                        why: String::new(),
                    })
                }),
                "why it died",
            ),
        ];
        for (spoil, says) in cases {
            let mut g = grant();
            spoil(&mut g);
            let e = format!("{:#}", g.check(&d).unwrap_err());
            assert!(e.contains(says), "{says}: {e}");
            assert!(!e.contains(REFRESH), "{e}");
        }
        let mut g = grant();
        g.scopes = vec!["read".into(); SCOPES_MAX];
        g.check(&d).expect("1024 scopes are fine");
        g.scopes = at_both_bounds();
        g.check(&d).expect("1024 scopes in 16384 bytes are fine");
    }

    /// **1024 scopes, 16,384 bytes joined**: 1023 of 15 bytes and one of 16.
    fn at_both_bounds() -> Vec<String> {
        let mut s: Vec<String> = (0..SCOPES_MAX - 1).map(|i| format!("{i:015}")).collect();
        s.push("x".repeat(16));
        assert_eq!(joined_len(&s), SCOPES_BYTES_MAX);
        s
    }

    /// **A grant at every bound is written and read back** (t4306): the
    /// longest refresh token, and scopes at both bounds, fit
    /// [`GRANT_MAX`] as JSON.
    #[test]
    fn a_grant_at_its_bounds_is_kept_and_read_back() {
        let cfg = config();
        let mut g = grant();
        g.refresh_token = Secret::from("r".repeat(SECRET_MAX));
        g.scopes = at_both_bounds();
        link(&cfg, &linear(), &g, &Secret::from(ACCESS), 1_000).expect("linked");
        let (_, back) = peek(&cfg, &linear().id).unwrap().expect("its grant");
        assert_eq!(back, g);
    }

    #[test]
    fn its_debug_never_shows_the_refresh_token() {
        let shown = format!("{:?}", grant());
        assert!(!shown.contains(REFRESH), "{shown}");
        assert!(shown.contains("Secret(redacted)"), "{shown}");
    }

    // -- on disk --------------------------------------------------------------

    /// **Linked with its grant beside it**, 0600, and the access token where
    /// a pasted key goes, so the way out finds it as it finds any key.
    #[test]
    fn a_grant_is_linked_beside_its_connection() {
        let cfg = config();
        let c = linked(&cfg);
        assert_eq!(c.secret.expose(), ACCESS);
        assert_eq!(on_disk(&cfg, "secret"), ACCESS);
        let mode = std::fs::metadata(dir(&cfg).join(GRANT))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let loaded = load(&cfg);
        assert_eq!(loaded.connections.len(), 1, "{:?}", loaded.skipped);
        assert_eq!(loaded.connections[0].secret.expose(), ACCESS);
        let h = hold(&cfg, &linear().id).unwrap().expect("a grant");
        assert_eq!(h.grant(), &grant());
        assert_eq!(h.connection().secret.expose(), ACCESS);
    }

    #[test]
    fn a_connection_with_no_grant_is_none() {
        let cfg = config();
        assert!(
            hold(&cfg, &linear().id).unwrap().is_none(),
            "nothing linked"
        );
        let mut d = linear();
        d.engine = Engine::Token;
        super::super::link(&cfg, &d, &Secret::from(ACCESS), 1).unwrap();
        assert!(hold(&cfg, &d.id).unwrap().is_none(), "a pasted key");
    }

    #[test]
    fn a_grant_this_build_cant_read_is_an_error_that_never_says_the_token() {
        let cfg = config();
        linked(&cfg);
        let text =
            on_disk(&cfg, GRANT).replace("\"refreshed_at\"", "\"later\": 1, \"refreshed_at\"");
        std::fs::write(dir(&cfg).join(GRANT), text).unwrap();
        let e = format!("{:#}", hold(&cfg, &linear().id).err().expect("refused"));
        assert!(e.contains("doesn't read"), "{e}");
        assert!(!e.contains(REFRESH), "{e}");
    }

    /// **A refresh keeps the new refresh token, then the new access token**,
    /// and a later hold reads both.
    #[test]
    fn a_refresh_keeps_the_new_refresh_token_and_then_the_access_token() {
        let cfg = config();
        linked(&cfg);
        let h = hold(&cfg, &linear().id).unwrap().unwrap();
        let mut f = fresh("at-2", Some("rt-2"));
        f.scopes = Some(vec!["read".into()]);
        let c = h.keep(f, 5_000).expect("kept");
        assert_eq!(c.secret.expose(), "at-2");
        assert_eq!(on_disk(&cfg, "secret"), "at-2");
        let g = hold(&cfg, &linear().id).unwrap().unwrap().grant().clone();
        assert_eq!(g.refresh_token.expose(), "rt-2");
        assert_eq!(g.expires_at, Some(5_000 + 7_200));
        assert_eq!(g.refreshed_at, 5_000);
        assert_eq!(g.scopes, ["read"]);
        assert_eq!(
            load(&cfg).connections[0].linked_at,
            1_000,
            "linked-at stays"
        );
    }

    /// **A provider that doesn't rotate keeps the one spent** (RFC 6749 §6),
    /// and one that doesn't say when it runs out keeps the last token's life
    /// (j2's N3 on #1373).
    #[test]
    fn no_new_refresh_token_keeps_the_old_one() {
        let cfg = config();
        linked(&cfg);
        let h = hold(&cfg, &linear().id).unwrap().unwrap();
        let mut f = fresh("at-2", None);
        f.expires_in = None;
        h.keep(f, 5_000).unwrap();
        let g = hold(&cfg, &linear().id).unwrap().unwrap().grant().clone();
        assert_eq!(g.refresh_token.expose(), REFRESH);
        assert_eq!(g.expires_at, Some(5_000 + 3_600), "the last life");
        assert_eq!(
            g.scopes,
            ["read", "write"],
            "scopes stay when it doesn't say"
        );
    }

    /// **The order of writes**: a crash after the grant and before the
    /// access token leaves the new refresh token beside the old access
    /// token, which is safe. Shown by making the secret unwritable.
    #[test]
    fn the_new_refresh_token_is_written_first_and_leaves_the_grant_due() {
        let cfg = config();
        linked(&cfg);
        let h = hold(&cfg, &linear().id).unwrap().unwrap();
        // The secret's own lock is where `atomic::replace` stops: a
        // directory there can't be opened as its sidecar.
        let sidecar = crate::atomic::lock_path_for(&dir(&cfg).join("secret"));
        let _ = std::fs::remove_file(&sidecar);
        std::fs::create_dir(&sidecar).unwrap();
        h.keep(fresh("at-2", Some("rt-2")), 5_000)
            .expect_err("the access token couldn't be written");
        std::fs::remove_dir(&sidecar).unwrap();
        assert_eq!(on_disk(&cfg, "secret"), ACCESS, "the old access token");
        let g = hold(&cfg, &linear().id).unwrap().unwrap().grant().clone();
        assert_eq!(g.refresh_token.expose(), "rt-2", "the new refresh token");
        assert_eq!(
            (g.expires_at, g.refreshed_at),
            (grant().expires_at, 1_000),
            "beside the old expiry, so it's still due (j2's N1 on #1373)"
        );
    }

    /// **The provider has spent the old refresh token**, so an access token
    /// the connection can't send isn't kept, but the new refresh token is,
    /// in a grant still due.
    #[test]
    fn an_access_token_the_connection_cant_send_keeps_only_the_new_refresh_token() {
        let cfg = config();
        linked(&cfg);
        let only_the_refresh_token = Grant {
            refresh_token: Secret::from("rt-2"),
            ..grant()
        };
        for bad in ["", "at-2\n", "vilago-secret:linear"] {
            let h = hold(&cfg, &linear().id).unwrap().unwrap();
            let e = format!("{:#}", h.keep(fresh(bad, Some("rt-2")), 5_000).unwrap_err());
            assert!(e.contains("new access token"), "{bad:?}: {e}");
            assert_eq!(on_disk(&cfg, "secret"), ACCESS);
            let g = hold(&cfg, &linear().id).unwrap().unwrap().grant().clone();
            assert_eq!(g, only_the_refresh_token, "{bad:?}");
        }

        // One the harness could send, but not in every place it names:
        // Basic's user name can't hold a `:`.
        let cfg = config();
        let mut d = linear();
        d.also = vec![Placement::Basic {
            username: "{}".into(),
            password: String::new(),
        }];
        link(&cfg, &d, &grant(), &Secret::from(ACCESS), 1_000).unwrap();
        let h = hold(&cfg, &d.id).unwrap().unwrap();
        let e = format!(
            "{:#}",
            h.keep(fresh("at:2", Some("rt-2")), 5_000).unwrap_err()
        );
        assert!(e.contains("can't go where its description says"), "{e}");
        assert_eq!(on_disk(&cfg, "secret"), ACCESS);
        let g = hold(&cfg, &d.id).unwrap().unwrap().grant().clone();
        assert_eq!(g, only_the_refresh_token);
    }

    /// **Scopes are only to read,** so ones that aren't well formed are
    /// dropped and the rest capped, never refusing the refresh they came
    /// with: its refresh token is already spent (j2's N2 on #1373).
    #[test]
    fn scopes_that_arent_well_formed_are_dropped_not_refused() {
        let cfg = config();
        linked(&cfg);
        let h = hold(&cfg, &linear().id).unwrap().unwrap();
        let mut said: Vec<String> = vec!["read".into(), "re\"ad".into(), String::new()];
        said.extend((0..SCOPES_MAX + 10).map(|i| format!("s{i}")));
        let mut f = fresh("at-2", Some("rt-2"));
        f.scopes = Some(said);
        h.keep(f, 5_000).expect("kept");
        assert_eq!(on_disk(&cfg, "secret"), "at-2");
        let g = hold(&cfg, &linear().id).unwrap().unwrap().grant().clone();
        assert_eq!(g.refresh_token.expose(), "rt-2");
        assert_eq!(g.scopes.len(), SCOPES_MAX);
        assert_eq!(&g.scopes[..2], ["read", "s0"]);
        assert_eq!(g.scopes.last().unwrap(), "s1022");
        // **Cut by their bytes, too**: 250-byte scopes, 65 of them fit.
        let long: Vec<String> = (0..70).map(|i| format!("{i:0250}")).collect();
        let kept = kept_scopes(long.clone());
        assert_eq!(kept, long[..65]);
        assert!(joined_len(&kept) <= SCOPES_BYTES_MAX);
        assert!(joined_len(&long[..66]) > SCOPES_BYTES_MAX);
    }

    /// **No `expires_in`, or 0, keeps the last token's life** (j2's N3 on
    /// #1373), rather than a week's wait or a refresh every minute. With no
    /// life to go on, there is no expiry.
    #[test]
    fn with_no_expiry_said_or_0_the_last_life_is_kept() {
        let cfg = config();
        linked(&cfg);
        for (said, now) in [(None, 5_000), (Some(0), 9_000)] {
            let h = hold(&cfg, &linear().id).unwrap().unwrap();
            let mut f = fresh("at-2", Some("rt-2"));
            f.expires_in = said;
            h.keep(f, now).unwrap();
            let g = hold(&cfg, &linear().id).unwrap().unwrap().grant().clone();
            assert_eq!(g.expires_at, Some(now + 3_600), "{said:?}");
        }

        let cfg = config();
        let mut g = grant();
        g.expires_at = None;
        link(&cfg, &linear(), &g, &Secret::from(ACCESS), 1_000).unwrap();
        let h = hold(&cfg, &linear().id).unwrap().unwrap();
        let mut f = fresh("at-2", Some("rt-2"));
        f.expires_in = Some(0);
        h.keep(f, 5_000).unwrap();
        let g = hold(&cfg, &linear().id).unwrap().unwrap().grant().clone();
        assert_eq!(g.expires_at, None);
    }

    /// **A grant changed under the hold** by something that doesn't take the
    /// connection's lock: what came back is the old grant's, and is dropped
    /// rather than written over what is there now. (Everything here that
    /// writes a connection takes it: `every_writer_waits_for_a_refresh_under_way`.)
    #[test]
    fn a_grant_that_changed_under_the_hold_keeps_nothing() {
        let cfg = config();
        linked(&cfg);
        let h = hold(&cfg, &linear().id).unwrap().unwrap();
        let mut other = grant();
        other.refresh_token = Secret::from("rt-other");
        std::fs::write(dir(&cfg).join(GRANT), other.to_json().unwrap()).unwrap();
        std::fs::write(dir(&cfg).join("secret"), "at-other").unwrap();
        let e = h
            .keep(fresh("at-2", Some("rt-2")), 9_001)
            .unwrap_err()
            .to_string();
        assert!(e.contains("connected again meanwhile"), "{e}");
        assert_eq!(on_disk(&cfg, "secret"), "at-other");

        let cfg = config();
        linked(&cfg);
        let h = hold(&cfg, &linear().id).unwrap().unwrap();
        std::fs::remove_dir_all(dir(&cfg)).unwrap();
        h.keep(fresh("at-2", Some("rt-2")), 9_001)
            .expect_err("gone");
        assert!(!dir(&cfg).exists(), "nothing written back");
    }

    /// **A pasted key, rules saved and Disconnect each wait for a refresh
    /// under way** (j2 on #1373), then find what it kept: the paste and
    /// Disconnect go over it, and the rules keep its access token.
    #[test]
    fn every_writer_waits_for_a_refresh_under_way() {
        type Step = fn(&Path);
        let writers: Vec<(&str, Step, Step)> = vec![
            (
                "a pasted key",
                |cfg| {
                    super::super::link(cfg, &linear(), &Secret::from("lin_api_pasted"), 9_000)
                        .unwrap();
                },
                |cfg| {
                    assert_eq!(on_disk(cfg, "secret"), "lin_api_pasted");
                    assert!(hold(cfg, &linear().id).unwrap().is_none(), "no grant");
                },
            ),
            (
                "rules saved",
                |cfg| {
                    super::super::redescribe(cfg, &linear().id, |d| {
                        Ok(Description {
                            rule: Rule::ReadOnly,
                            ..d.clone()
                        })
                    })
                    .unwrap();
                },
                |cfg| {
                    assert_eq!(on_disk(cfg, "secret"), "at-2", "the refreshed token");
                    let h = hold(cfg, &linear().id).unwrap().unwrap();
                    assert_eq!(h.grant().refresh_token.expose(), "rt-2");
                    assert_eq!(h.connection().description.rule, Rule::ReadOnly);
                },
            ),
            (
                "Disconnect",
                |cfg| assert!(unlink(cfg, &linear().id).unwrap().is_some()),
                |cfg| assert!(!dir(cfg).exists()),
            ),
        ];
        for (what, write, then) in writers {
            let cfg = config();
            linked(&cfg);
            let h = hold(&cfg, &linear().id).unwrap().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let c2 = cfg.clone();
            let writer = std::thread::spawn(move || {
                write(&c2);
                tx.send(()).unwrap();
            });
            assert!(
                rx.recv_timeout(std::time::Duration::from_millis(300))
                    .is_err(),
                "{what} waits while a refresh holds the grant"
            );
            h.keep(fresh("at-2", Some("rt-2")), 5_000)
                .unwrap_or_else(|e| panic!("{what}: the refresh kept nothing: {e:#}"));
            rx.recv_timeout(std::time::Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("{what} goes on once the refresh is done"));
            writer.join().unwrap();
            then(&cfg);
        }
    }

    /// **Replace key on a row signed in with OAuth** keeps its entry, engine
    /// and all (j2 on #1373): the pasted key drops the grant, so no refresh
    /// later writes an access token over it.
    #[test]
    fn a_pasted_key_drops_the_grant_so_no_refresh_writes_over_it() {
        let cfg = config();
        linked(&cfg);
        super::super::link(&cfg, &linear(), &Secret::from("lin_api_pasted"), 9_000).unwrap();
        assert!(!dir(&cfg).join(GRANT).exists());
        assert!(
            hold(&cfg, &linear().id).unwrap().is_none(),
            "nothing to refresh"
        );
        let c = &load(&cfg).connections[0];
        assert_eq!(c.secret.expose(), "lin_api_pasted");
        assert_eq!(c.description.engine, Engine::CodeWithPkce);
        assert_eq!(c.linked_at, 1_000, "linked-at stays");
    }

    /// **Saving rules keeps the grant and the token a refresh wrote**, and
    /// never writes the key it read (j2 on #1373). Shown with the secret
    /// unwritable.
    #[test]
    fn rules_saved_keep_the_grant_and_the_refreshed_token() {
        let cfg = config();
        linked(&cfg);
        hold(&cfg, &linear().id)
            .unwrap()
            .unwrap()
            .keep(fresh("at-2", Some("rt-2")), 5_000)
            .unwrap();
        let sidecar = crate::atomic::lock_path_for(&dir(&cfg).join("secret"));
        let _ = std::fs::remove_file(&sidecar);
        std::fs::create_dir(&sidecar).unwrap();
        let c = super::super::redescribe(&cfg, &linear().id, |d| {
            Ok(Description {
                rule: Rule::ReadOnly,
                groups: true,
                ..d.clone()
            })
        })
        .expect("saved without writing the key");
        std::fs::remove_dir(&sidecar).unwrap();
        assert_eq!(c.secret.expose(), "at-2");
        assert_eq!(on_disk(&cfg, "secret"), "at-2");
        let h = hold(&cfg, &linear().id).unwrap().unwrap();
        assert_eq!(h.grant().refresh_token.expose(), "rt-2");
        assert_eq!(h.grant().refreshed_at, 5_000);
        assert_eq!(h.connection().description.rule, Rule::ReadOnly);
        assert!(h.connection().description.groups);
    }

    /// **One writer per grant**: a second hold waits for the first, and then
    /// reads what the first kept, never the token the first spent.
    #[test]
    fn a_second_hold_waits_and_reads_what_the_first_kept() {
        let cfg = config();
        linked(&cfg);
        let first = hold(&cfg, &linear().id).unwrap().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let c2 = cfg.clone();
        let second = std::thread::spawn(move || {
            let h = hold(&c2, &linear().id).unwrap().unwrap();
            tx.send(h.grant().refresh_token.expose().to_string())
                .unwrap();
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "the second waits while the first holds it"
        );
        first.keep(fresh("at-2", Some("rt-2")), 5_000).unwrap();
        let read = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the second holds it once the first is done");
        assert_eq!(read, "rt-2");
        second.join().unwrap();
    }

    #[test]
    fn a_dead_grant_says_why_and_keeps_its_access_token() {
        let cfg = config();
        linked(&cfg);
        let h = hold(&cfg, &linear().id).unwrap().unwrap();
        let g = h.kill("Linear refused its refresh token\n", 7_000).unwrap();
        let read = hold(&cfg, &linear().id).unwrap().unwrap().grant().clone();
        assert_eq!(read, g);
        assert_eq!(
            g.dead,
            Some(Dead {
                at: 7_000,
                why: "Linear refused its refresh token".into()
            })
        );
        assert_eq!(on_disk(&cfg, "secret"), ACCESS);
        // A later refresh, by a sign-in again (13b), brings it back.
        let h = hold(&cfg, &linear().id).unwrap().unwrap();
        h.keep(fresh("at-2", Some("rt-2")), 8_000).unwrap();
        assert_eq!(
            hold(&cfg, &linear().id).unwrap().unwrap().grant().dead,
            None
        );
    }

    /// **A link that fails puts back what was there**: no grant left behind
    /// for a connection that isn't linked, and an older grant kept.
    #[test]
    fn a_failed_link_leaves_no_grant_behind() {
        let cfg = config();
        let mut other = linear();
        other.id = Id::parse("linear-work").unwrap();
        super::super::link(&cfg, &other, &Secret::from("lin_api_x"), 1).unwrap();
        // Linear's placeholder variable is linear-work's already: a clash.
        let e = link(&cfg, &linear(), &grant(), &Secret::from(ACCESS), 2).unwrap_err();
        assert!(format!("{e:#}").contains("LINEAR_API_KEY"), "{e:#}");
        assert!(
            !dir(&cfg).exists(),
            "nothing left: {:?}",
            std::fs::read_dir(dir(&cfg)).ok()
        );

        let cfg = config();
        linked(&cfg);
        let mut other = linear();
        other.id = Id::parse("linear-work").unwrap();
        other.engine = Engine::Token;
        other.placeholder.env = vec!["LINEAR_WORK_KEY".into()];
        super::super::link(&cfg, &other, &Secret::from("lin_api_x"), 1).unwrap();
        // Signing in again, now under linear-work's variable: a clash.
        let mut again = linear();
        again.placeholder.env = vec!["LINEAR_WORK_KEY".into()];
        let mut g = grant();
        g.refresh_token = Secret::from("rt-new");
        link(&cfg, &again, &g, &Secret::from("at-2"), 3).expect_err("a clash");
        let kept = hold(&cfg, &linear().id).unwrap().unwrap().grant().clone();
        assert_eq!(
            kept.refresh_token.expose(),
            REFRESH,
            "the older grant, put back"
        );
        assert_eq!(on_disk(&cfg, "secret"), ACCESS);

        // And what link refuses up front writes nothing at all.
        let cfg = config();
        link(&cfg, &linear(), &grant(), &Secret::from(""), 3).expect_err("no access token");
        assert!(!dir(&cfg).exists());
    }

    #[test]
    fn a_dead_grant_isnt_linked() {
        let cfg = config();
        let mut g = grant();
        g.dead = Some(Dead {
            at: 1,
            why: "x".into(),
        });
        link(&cfg, &linear(), &g, &Secret::from(ACCESS), 1).expect_err("dead");
        assert!(!dir(&cfg).exists());
    }

    /// **A grant's resource** (j2 on #1455): kept and read back where it has
    /// one, on one of its connection's hosts; written not at all where it
    /// has none; refused off them, or with a query.
    #[test]
    fn a_grants_resource_is_kept_on_its_own_hosts() {
        let cfg = config();
        let mut g = grant();
        assert!(!String::from_utf8(g.to_json().unwrap())
            .unwrap()
            .contains("resource"));
        g.resource = Some("https://api.linear.app".into());
        g.check(&linear()).unwrap();
        let back = Grant::from_json(&String::from_utf8(g.to_json().unwrap()).unwrap()).unwrap();
        assert_eq!(back, g);
        link(&cfg, &linear(), &g, &Secret::from(ACCESS), 1_000).unwrap();
        for bad in [
            "https://evil.example.com",
            "https://api.linear.app/?x=1",
            "http://api.linear.app",
        ] {
            g.resource = Some(bad.into());
            assert!(g.check(&linear()).is_err(), "{bad}");
        }
    }
}
