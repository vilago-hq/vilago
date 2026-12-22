//! **Signing in through the browser** (Ponto step 14; the design's "OAuth
//! without a callback", 3): an authorization code with PKCE, on vilago's own
//! client id, its client document at [`cimd::CLIENT_ID`]. Nobody registers an
//! app: the service reads the document (CIMD).
//!
//! 1. **`ponto.sign_in`** from the person's seat card, for an entry whose
//!    sign-in is by code ([`by_code`]). Through the way out, the harness reads
//!    vilago's client document and checks it's the one this build pins
//!    ([`cimd::check`]). Then it finds the service's endpoints ([`discover`]):
//!    an MCP server's protected resource metadata (RFC 9728) first, where the
//!    entry names one, then its authorization server's (RFC 8414). The server
//!    must take PKCE's S256 and public clients, and keep every endpoint on
//!    the entry's hosts ([`read_server`]). It must take client documents,
//!    or register clients: a server older than client documents registers
//!    vilago instead (RFC 7591, [`ponto_dcr`](crate::ponto_dcr), step 11).
//!    An MCP server with no resource metadata is signed in to at its origin
//!    (MCP's 2025-03-26 rule), as Atlassian's older endpoint is.
//! 2. **`ponto.authorize`** to the card: the service's own sign-in page, with
//!    a fresh `state` and PKCE challenge ([`authorize_url`]), and the relay
//!    page the code comes back to. The verifier and the state stay here, for
//!    [`LIFE`] seconds.
//! 3. **The person signs in on the service's page.** It sends them to the
//!    relay page with the code, `state` and `iss`, and they copy that page's
//!    address into the card.
//! 4. **`ponto.paste`** brings it back ([`read_pasted`]). It must be the relay
//!    page's address, with this sign-in's `state`. Its `iss` must be the
//!    server's (RFC 9207) wherever it's there, and it must be there when the
//!    server says it sends one. The first paste with the right `state` spends
//!    the sign-in, good or bad, so a code is never tried twice.
//! 5. **The code is exchanged through the way out,** with the verifier, and
//!    the tokens kept as a device sign-in's are ([`ponto_device::finish`]):
//!    the access token as the connection's secret, the refresh token as its
//!    grant on vilago's client id, for step 12's refresh owner. Never an
//!    agent's.
//!
//! **Never said or logged:** the code, the verifier, the state, the tokens,
//! or the service's own words (`error_description`).
//!
//! **An MCP server added by its address** (step 11c) signs in the same way,
//! from Setup's MCP form, as the person's own connection (`by_hand`):
//! - **`ponto.probe`** asks it for `initialize` with no token ([`probe`]). A
//!   401 is a sign-in, found from the resource metadata its
//!   `WWW-Authenticate` names on its own host (RFC 9728 §5.1), or the
//!   well-known one, or its origin with none. Its sign-in server may be on
//!   another host, which joins the server's: `ponto.probed` gives the card
//!   both, to show before the person signs in.
//! - **`ponto.sign_in` with the form** names them again, and a sign-in found
//!   on other hosts than those shown is refused. Signing in again, by the
//!   connection's id, keeps its rules, and is refused where its sign-in has
//!   moved off its hosts.
//! - **Its refresh names its address** as its resource
//!   (`ponto_refresh::resource_of`), as its sign-in did.

use crate::cimd;
use crate::ponto_device::{self, on_hosts, plain_code, Out, Provider};
use crate::ponto_refresh;
use crate::ponto_setup::Kept;
use anyhow::{anyhow, bail, ensure, Context as _, Result};
use base64::Engine as _;
use serde_json::{json, Value};
use sha2::Digest as _;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use vilago_core::ponto::catalog::{self, CodeSignIn, Discovery, Entry};
use vilago_core::ponto::form::{self, Form};
use vilago_core::ponto::{self, Description, Engine, Host, Kind, Origin, Placement, Revoke};
use vilago_core::{HumanId, Secret};

/// **How long a sign-in waits for its code**, in seconds: long enough to sign
/// in on a phone, short enough that a verifier doesn't sit about.
pub(crate) const LIFE: u64 = 10 * 60;
/// The most of a pasted address read.
pub(crate) const BLOB_MAX: usize = 4096;
/// The most of a code, a `state` or an `iss` taken.
const PART_MAX: usize = 2048;

/// **Whether `id`'s sign-in is by code here**: its entry has one, and no
/// device sign-in is offered on this install, which goes first where both
/// are (the design's order).
pub(crate) fn by_code(home: &Path, id: &str) -> bool {
    catalog::find(id).is_some_and(|e| by_code_for(home, &e))
}

fn by_code_for(home: &Path, e: &Entry) -> bool {
    code_ready(home, e) && ponto_device::client_id(home, e).is_none()
}

/// **Whether `e` can be signed in to through the browser here**: it has a
/// code sign-in, on vilago's own client, or on the install's operator's app
/// once the operator has registered it (#1503).
pub(crate) fn code_ready(home: &Path, e: &Entry) -> bool {
    e.code.as_ref().is_some_and(|s| {
        s.operators_app
            .as_ref()
            .is_none_or(|a| ponto_device::operators_app(home, &a.name).is_some())
    })
}

/// **A service's endpoints, as its metadata says them** and the checks
/// passed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Server {
    pub(crate) issuer: String,
    pub(crate) authorization_endpoint: String,
    pub(crate) token_endpoint: String,
    pub(crate) revocation_endpoint: Option<String>,
    /// **It says it sends `iss` with its answer** (RFC 9207 §3), so an
    /// answer without one isn't its.
    pub(crate) sends_iss: bool,
    /// An MCP server's resource (RFC 8707), sent with the sign-in.
    pub(crate) resource: Option<String>,
    /// Who vilago is to it.
    pub(crate) client: Client,
}

/// **Who vilago is to a server** (the design's "Who registers the app"):
/// its client document, where the server takes one (CIMD); or, where it
/// takes none, a client the server registers for it at this endpoint (RFC
/// 7591, step 11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Client {
    Document,
    Register(String),
    /// **The install's operator's app** (#1503): its client id. Its secret
    /// is read when it's sent, with the code and each refresh.
    Operator(String),
}

/// **Where a metadata document is** (RFC 8414 §3.1, RFC 9728 §3.1): the
/// well-known name between the host and the path, the path's last `/`
/// dropped.
pub(crate) fn well_known(base: &str, name: &str) -> Result<String> {
    let u = reqwest::Url::parse(base).with_context(|| format!("{base} isn't an address"))?;
    ensure!(
        u.scheme() == "https" && u.query().is_none() && u.fragment().is_none(),
        "{base} isn't a plain https:// address"
    );
    let host = u.host_str().context("no host")?;
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    let path = u.path().trim_end_matches('/');
    Ok(format!("https://{host}{port}/.well-known/{name}{path}"))
}

/// A JSON object, from a 200.
fn object(name: &str, what: &str, status: u16, body: &[u8]) -> Result<Value> {
    ensure!(status == 200, "{name}'s {what} answered {status}");
    serde_json::from_slice::<Value>(body)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| anyhow!("{name}'s {what} isn't JSON"))
}

/// Whether `v[k]`, a list of strings, holds `want`; `None` when it isn't
/// there.
fn lists(v: &Value, k: &str, want: &str) -> Option<bool> {
    v.get(k)
        .map(|l| l.as_array().is_some_and(|a| a.iter().any(|x| x == want)))
}

/// **Read an MCP server's protected resource metadata** (RFC 9728): it's
/// `resource`'s own, and it names an authorization server on `hosts`, whose
/// issuer comes back.
pub(crate) fn read_resource(
    name: &str,
    resource: &str,
    status: u16,
    body: &[u8],
    hosts: &[Host],
) -> Result<String> {
    servers_named(name, resource, status, body)?
        .into_iter()
        .find(|a| on_hosts(a, hosts))
        .ok_or_else(|| anyhow!("{name} names no sign-in server on its own hosts"))
}

/// **The sign-in servers resource metadata names**, each a plain address,
/// once it's `resource`'s own.
fn servers_named(name: &str, resource: &str, status: u16, body: &[u8]) -> Result<Vec<String>> {
    let v = object(name, "resource metadata", status, body)?;
    // §3.3: the resource it names is the one asked about, exactly.
    ensure!(
        v["resource"] == resource,
        "{name}'s resource metadata is for another resource"
    );
    Ok(v["authorization_servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|a| !a.contains(['?', '#']))
        .map(str::to_string)
        .collect())
}

/// **Read an authorization server's metadata** (RFC 8414) and check it can
/// sign vilago in. The issuer is the one asked for, exactly (§3.3). Its
/// sign-in page and token endpoint are on `hosts`, so the person only ever
/// goes to the service and the code only to it. It takes client documents
/// or registers clients (step 11), and takes S256, codes, and public clients.
pub(crate) fn read_server(
    name: &str,
    issuer: &str,
    status: u16,
    body: &[u8],
    hosts: &[Host],
) -> Result<Server> {
    read_server_for(name, issuer, status, body, hosts, None)
}

/// [`read_server`], for a sign-in on the install's operator's app where
/// `operator` names its client id (#1503): then the server needn't take
/// client documents, registrations or public clients, but must take a
/// secret in the token request's form (`client_secret_post`), as Google's
/// does.
///
/// **The issuer, a last `/` aside**: Google's resource metadata names
/// `https://accounts.google.com/`, and its own metadata says
/// `https://accounts.google.com` (both read 2026-11-09). The metadata's own
/// is kept, as what an answer's `iss` must be.
pub(crate) fn read_server_for(
    name: &str,
    issuer: &str,
    status: u16,
    body: &[u8],
    hosts: &[Host],
    operator: Option<&str>,
) -> Result<Server> {
    let v = object(name, "sign-in metadata", status, body)?;
    // Exactly; or, for an issuer at a host's root, a last `/` aside.
    let same = |i: &str| {
        i == issuer
            || (i.trim_end_matches('/') == issuer.trim_end_matches('/')
                && reqwest::Url::parse(i).is_ok_and(|u| u.path() == "/"))
    };
    let issuer = v["issuer"]
        .as_str()
        .filter(|i| same(i))
        .ok_or_else(|| anyhow!("{name}'s sign-in metadata names another issuer"))?;
    let endpoint = |k: &str| {
        v[k].as_str()
            .filter(|u| on_hosts(u, hosts) && !u.contains('#'))
            .map(str::to_string)
    };
    let authorization_endpoint = endpoint("authorization_endpoint")
        .ok_or_else(|| anyhow!("{name} names no sign-in page on its own hosts"))?;
    let token_endpoint = endpoint("token_endpoint")
        .filter(|u| !u.contains('?'))
        .ok_or_else(|| anyhow!("{name} names no token endpoint on its own hosts"))?;
    // **A client document, or a registration where there's none** (step 11),
    // on the server's own hosts like every endpoint; or the operator's app
    // (#1503).
    let client = if let Some(id) = operator {
        ensure!(
            lists(
                &v,
                "token_endpoint_auth_methods_supported",
                "client_secret_post"
            ) == Some(true),
            "{name} doesn't take an app's secret in its token request"
        );
        Client::Operator(id.to_string())
    } else if v["client_id_metadata_document_supported"] == true {
        Client::Document
    } else {
        Client::Register(
            endpoint("registration_endpoint")
                .filter(|u| !u.contains('?'))
                .ok_or_else(|| {
                    anyhow!(
                        "{name} takes neither a client document nor a registration, so it can't \
                         sign vilago in this way"
                    )
                })?,
        )
    };
    ensure!(
        lists(&v, "code_challenge_methods_supported", "S256") == Some(true),
        "{name} doesn't take PKCE's S256"
    );
    ensure!(
        lists(&v, "response_types_supported", "code") != Some(false),
        "{name} doesn't give codes"
    );
    ensure!(
        lists(&v, "grant_types_supported", "authorization_code") != Some(false),
        "{name} doesn't take codes for tokens"
    );
    ensure!(
        operator.is_some()
            || lists(&v, "token_endpoint_auth_methods_supported", "none") != Some(false),
        "{name} only takes clients with a secret"
    );
    Ok(Server {
        issuer: issuer.to_string(),
        authorization_endpoint,
        token_endpoint,
        // **Revoked there only by a public client's means** (RFC 8414 §2:
        // left out, it's `client_secret_basic`, and vilago has no secret).
        // Otherwise the entry's own page stands: Todoist's revoke, for one,
        // wants a secret.
        revocation_endpoint: endpoint("revocation_endpoint")
            .filter(|u| !u.contains('?'))
            .filter(|_| {
                lists(&v, "revocation_endpoint_auth_methods_supported", "none") == Some(true)
            }),
        sends_iss: v["authorization_response_iss_parameter_supported"] == true,
        resource: None,
        client,
    })
}

/// **Find `d`'s endpoints** where `s` says, through `p`: for vilago's own
/// client, or the operator's app whose client id `operator` is (#1503).
pub(crate) fn discover(
    p: &dyn Provider,
    d: &Description,
    s: &CodeSignIn,
    operator: Option<&str>,
) -> Result<Server> {
    let name = &d.name;
    let get = |url: &str| {
        p.get(d, url)
            .map_err(|_| anyhow!("{name} couldn't be reached"))
    };
    let (issuer, resource) = match &s.found_at {
        Discovery::Issuer(i) => (i.clone(), None),
        Discovery::Resource(r) => {
            let (status, body) = get(&well_known(r, "oauth-protected-resource")?)?;
            // **No resource metadata: the server's origin** (step 11; MCP's
            // 2025-03-26 rule), still naming the resource.
            let issuer = if status == 404 {
                origin(r)?
            } else {
                read_resource(name, r, status, &body, &d.hosts)?
            };
            (issuer, Some(r.clone()))
        }
    };
    let (status, body) = server_metadata(p, d, &issuer)?;
    let mut server = read_server_for(name, &issuer, status, &body, &d.hosts, operator)?;
    server.resource = resource;
    Ok(server)
}

/// **`issuer`'s sign-in metadata** (RFC 8414), read for `d`: its status
/// and body, at OpenID Connect's name for the same document where that's
/// what the server has.
fn server_metadata(p: &dyn Provider, d: &Description, issuer: &str) -> Result<(u16, Vec<u8>)> {
    let name = &d.name;
    let get = |url: &str| {
        p.get(d, url)
            .map_err(|_| anyhow!("{name} couldn't be reached"))
    };
    let (status, body) = get(&well_known(issuer, "oauth-authorization-server")?)?;
    if status != 404 {
        return Ok((status, body));
    }
    get(&format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    ))
}

/// **What probing an MCP server by its address found** (step 11c).
#[derive(Debug)]
pub(crate) enum Probed {
    /// **A key, pasted**: it answered without asking for a sign-in.
    Paste,
    /// **A sign-in through the browser**: the hosts its token goes to, the
    /// server's own first, then its sign-in server's where that's another;
    /// the scopes its 401 asked for; and its endpoints, boxed, being
    /// most of it.
    SignIn {
        hosts: Vec<Host>,
        scopes: Vec<String>,
        server: Box<Server>,
    },
}

/// **Probe an MCP server added by its address** (step 11c; MCP's
/// authorization spec): an `initialize` with no token. A 401 asks for a
/// sign-in: the resource metadata its `WWW-Authenticate` names, on the
/// server's own host; else the well-known one; else, with none, the
/// server's origin (MCP's 2025-03-26 rule). That names its sign-in server,
/// at any `https://` address, whose host joins the server's; and every
/// endpoint it names must be on one of the two, as a catalog entry's must be
/// on its hosts. Read through `p` for `d`, the server's description on its
/// own host. An error is why it can't be signed in to this way.
pub(crate) fn probe(p: &dyn Provider, d: &Description) -> Result<Probed> {
    let name = &d.name;
    let Kind::RemoteMcp { url } = &d.kind else {
        bail!("{name} isn't an MCP server");
    };
    let own = plain_host(url).context("its address isn't a plain https:// one")?;
    let (status, asked) = p
        .initialize(d, url)
        .map_err(|_| anyhow!("{name} couldn't be reached"))?;
    let get = |url: &str| {
        p.get(d, url)
            .map_err(|_| anyhow!("{name} couldn't be reached"))
    };
    // **Its resource, as its metadata names it** (j2 on #1455): the address
    // typed, or its origin or a prefix of its path ([`covers`]); and its
    // sign-in server.
    let first = |status, body: &[u8]| -> Result<(String, String)> {
        let v = object(name, "resource metadata", status, body)?;
        let r = v["resource"]
            .as_str()
            .filter(|r| covers(r, url))
            .ok_or_else(|| anyhow!("{name}'s resource metadata is for another resource"))?
            .to_string();
        let issuer = servers_named(name, &r, status, body)?
            .into_iter()
            .find(|a| plain_host(a).is_some())
            .ok_or_else(|| anyhow!("{name} names no sign-in server at an https:// address"))?;
        Ok((issuer, r))
    };
    // **No 401, no sign-in**: a server that takes a key answers some other
    // way without one. **Unless its resource metadata is where RFC 9728
    // puts it** (#1503): Google's servers answer `initialize`, and even
    // `tools/list`, with no token, and ask for one only at a tool's call.
    // That's a sign-in, not a key.
    let unasked = if status == 401 {
        None
    } else {
        let found = well_known(url, "oauth-protected-resource")
            .ok()
            .and_then(|at| get(&at).ok())
            .filter(|(status, _)| *status == 200)
            .and_then(|(status, body)| first(status, &body).ok());
        match found {
            Some(f) => Some(f),
            None => return Ok(Probed::Paste),
        }
    };
    let ((issuer, resource), at_origin) = match (
        unasked,
        asked
            .as_deref()
            .and_then(|a| auth_param(a, "resource_metadata")),
    ) {
        (Some(found), _) => (found, false),
        (None, Some(at)) => {
            ensure!(
                plain_host(&at).as_ref() == Some(&own) && !at.contains('#'),
                "{name} says its sign-in is described off its own host"
            );
            let (status, body) = get(&at)?;
            (first(status, &body)?, false)
        }
        (None, None) => {
            let (status, body) = get(&well_known(url, "oauth-protected-resource")?)?;
            if status == 404 {
                ((origin(url)?, url.clone()), true)
            } else {
                (first(status, &body)?, false)
            }
        }
    };
    let mut hosts = vec![own];
    let at = plain_host(&issuer).context("no host")?;
    if !hosts.contains(&at) {
        hosts.push(at);
    }
    let mut d = d.clone();
    d.hosts = hosts.clone();
    let (status, body) = server_metadata(p, &d, &issuer)?;
    // **A 401 that names no sign-in, and none at its origin**, asks for a
    // key it wasn't given.
    if status == 404 && at_origin {
        return Ok(Probed::Paste);
    }
    let mut server = read_server(name, &issuer, status, &body, &hosts)?;
    server.resource = Some(resource);
    let scopes = asked
        .as_deref()
        .and_then(|a| auth_param(a, "scope"))
        .map(|s| {
            s.split(' ')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .filter(|s: &Vec<String>| s.len() <= SCOPES_MAX && s.iter().all(|s| scope(s)))
        .unwrap_or_default();
    Ok(Probed::SignIn {
        hosts,
        scopes,
        server: Box::new(server),
    })
}

/// The most scopes a 401 may ask for that are taken.
const SCOPES_MAX: usize = 16;

/// Whether `s` is a scope as a catalog entry's are: plain, unquoted text.
fn scope(s: &str) -> bool {
    s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
}

/// **A plain `https://` address's host**, as [`on_hosts`] reads one.
fn plain_host(url: &str) -> Option<Host> {
    let rest = url.strip_prefix("https://")?;
    if url.len() > 512
        || !url.bytes().all(|b| b.is_ascii_graphic())
        || url.contains(['"', '<', '>', '\\', '\''])
    {
        return None;
    }
    Host::parse(rest.split(['/', '?', '#']).next().unwrap_or("")).ok()
}

/// **A parameter of a `WWW-Authenticate` challenge** (RFC 9110 §11.2), quoted
/// or not, by its name: RFC 9728's `resource_metadata`, RFC 6750's `scope`.
pub(crate) fn auth_param(header: &str, name: &str) -> Option<String> {
    // Past the scheme, `Bearer`, each `key=value` in turn: a quoted value
    // read to its closing quote, so nothing inside one is taken for a key.
    let mut s = header.trim().split_once([' ', '\t']).map_or("", |(_, r)| r);
    loop {
        s = s.trim_start_matches([' ', '\t', ',']);
        let eq = s.find('=')?;
        let key = s[..eq].trim();
        let rest = s[eq + 1..].trim_start();
        let (value, after) = match rest.strip_prefix('"') {
            Some(q) => {
                let (mut v, mut end, mut escaped) = (String::new(), None, false);
                for (i, c) in q.char_indices() {
                    match (escaped, c) {
                        (false, '\\') => escaped = true,
                        (false, '"') => {
                            end = Some(i);
                            break;
                        }
                        (_, c) => {
                            v.push(c);
                            escaped = false;
                        }
                    }
                }
                (v, &q[end? + 1..])
            }
            None => {
                let end = rest.find([',', ' ', '\t']).unwrap_or(rest.len());
                (rest[..end].to_string(), &rest[end..])
            }
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(value).filter(|v| !v.is_empty() && v.len() <= 2048);
        }
        s = after;
    }
}

/// **An address's origin**: `https://`, its host and any port.
fn origin(url: &str) -> Result<String> {
    let u = reqwest::Url::parse(url).with_context(|| format!("{url} isn't an address"))?;
    ensure!(u.scheme() == "https", "{url} isn't https://");
    let host = u.host_str().context("no host")?;
    Ok(match u.port() {
        Some(p) => format!("https://{host}:{p}"),
        None => format!("https://{host}"),
    })
}

/// **`d`, as the way out reads vilago's client document for it**: on the
/// document's host alone, nothing placed.
fn document_reader(d: &Description) -> Result<Description> {
    let u = reqwest::Url::parse(cimd::CLIENT_ID)?;
    let mut d = d.clone();
    d.hosts = vec![Host::parse(u.host_str().context("no host")?)?];
    d.private_host = None;
    Ok(d)
}

/// **vilago's client document is the one this build pins** (#1429): read
/// through the way out, as a service will read it, and [`cimd::check`]ed.
pub(crate) fn check_document(p: &dyn Provider, d: &Description) -> Result<()> {
    let (status, body) = p
        .get(&document_reader(d)?, cimd::CLIENT_ID)
        .map_err(|_| anyhow!("vilago's client document couldn't be read"))?;
    ensure!(status == 200, "vilago's client document answered {status}");
    cimd::check(&body).context("vilago's client document isn't the one this build expects")
}

/// `n` random bytes, as base64url with no padding.
fn random(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).expect("the kernel's random numbers");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// **PKCE's S256 challenge** for `verifier` (RFC 7636 §4.2).
pub(crate) fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()))
}

/// **The service's sign-in page, asking for a code for vilago** (RFC 6749
/// §4.1.1, RFC 7636 §4.3): vilago's client id there and its one redirect,
/// the state, the S256 challenge, the scopes, an MCP server's resource, and
/// what the operator's app also asks (#1503).
pub(crate) fn authorize_url(
    server: &Server,
    client_id: &str,
    scopes: &[String],
    state: &str,
    challenge: &str,
    also: &[(String, String)],
) -> Result<String> {
    let mut u = reqwest::Url::parse(&server.authorization_endpoint)?;
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("response_type", "code");
        q.append_pair("client_id", client_id);
        q.append_pair("redirect_uri", cimd::REDIRECT_URI);
        q.append_pair("state", state);
        q.append_pair("code_challenge", challenge);
        q.append_pair("code_challenge_method", "S256");
        if !scopes.is_empty() {
            q.append_pair("scope", &scopes.join(" "));
        }
        if let Some(r) = &server.resource {
            q.append_pair("resource", r);
        }
        for (k, v) in also {
            q.append_pair(k, v);
        }
    }
    Ok(u.to_string())
}

/// **What the relay page's address said.**
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Pasted {
    Code {
        code: Secret,
        state: String,
        iss: Option<String>,
    },
    /// The service's error code, when it's a plain one.
    Refused {
        error: String,
        state: Option<String>,
        iss: Option<String>,
    },
}

impl Pasted {
    fn state(&self) -> Option<&str> {
        match self {
            Pasted::Code { state, .. } => Some(state),
            Pasted::Refused { state, .. } => state.as_deref(),
        }
    }

    fn iss(&self) -> Option<&str> {
        match self {
            Pasted::Code { iss, .. } | Pasted::Refused { iss, .. } => iss.as_deref(),
        }
    }
}

/// **Read the relay page's address**, as the person copied it: it is
/// [`cimd::REDIRECT_URI`]'s, with no fragment, each part at most once.
pub(crate) fn read_pasted(blob: &str) -> std::result::Result<Pasted, String> {
    let not_it = || {
        format!(
            "That isn't the address the sign-in page sent you to. Copy the whole address \
             from {}, where you landed.",
            cimd::REDIRECT_URI
        )
    };
    let blob = blob.trim();
    if blob.len() > BLOB_MAX || !blob.starts_with(&format!("{}?", cimd::REDIRECT_URI)) {
        return Err(not_it());
    }
    let u = reqwest::Url::parse(blob).map_err(|_| not_it())?;
    let here = format!(
        "{}://{}{}",
        u.scheme(),
        u.host_str().unwrap_or(""),
        u.path()
    );
    if here != cimd::REDIRECT_URI || u.port().is_some() || u.fragment().is_some() {
        return Err(not_it());
    }
    let mut parts: HashMap<String, String> = HashMap::new();
    for (k, v) in u.query_pairs() {
        if ["code", "state", "iss", "error"].contains(&k.as_ref())
            && parts.insert(k.to_string(), v.to_string()).is_some()
        {
            return Err(format!(
                "That address says its {k} twice. Start the sign-in again."
            ));
        }
    }
    let part = |k: &str| {
        parts
            .get(k)
            .filter(|v| {
                !v.is_empty() && v.len() <= PART_MAX && v.bytes().all(|b| b.is_ascii_graphic())
            })
            .cloned()
    };
    let (state, iss) = (part("state"), part("iss"));
    if let Some(e) = parts.get("error") {
        return Ok(Pasted::Refused {
            error: plain_code(&json!(e)),
            state,
            iss,
        });
    }
    match (part("code"), state) {
        (Some(code), Some(state)) => Ok(Pasted::Code {
            code: Secret::from(code),
            state,
            iss,
        }),
        _ => Err(
            "That address has no code from the sign-in. Copy the whole address, after you said \
             yes on the service's page."
                .into(),
        ),
    }
}

/// **A sign-in waiting for its code**: what the paste is checked against and
/// the exchange needs. Only a hash of the state is kept.
struct Pending {
    state: [u8; 32],
    verifier: Secret,
    server: Server,
    /// vilago's client id at it: its client document's, or its registration's;
    /// or the operator's app's (#1503).
    client_id: String,
    /// **The operator's app it's on** (#1503), whose secret goes with the
    /// code; `None` on vilago's own client.
    app: Option<String>,
    d: Description,
    scopes: Vec<String>,
    expires_at: u64,
    again: bool,
}

/// A sign-in's place: the home, the person, the entry.
type Place = (PathBuf, String, String);

/// **What Ponto's code sign-ins keep per install** (#1661, step 10 in
/// #1682), in the install's registry where it was a static, by the same key.
#[derive(Default)]
struct Codes {
    /// **Each person's sign-in per entry, waiting for its code**: a newer one
    /// takes the place of one before.
    pending: Mutex<HashMap<Place, Pending>>,
}

fn pending(home: &Path) -> &'static Mutex<HashMap<Place, Pending>> {
    &vilago_core::install::Install::of(home)
        .get::<Codes>()
        .pending
}

fn place(home: &Path, person: &HumanId, id: &str) -> Place {
    (home.to_path_buf(), person.0.clone(), id.to_string())
}

fn hashed(state: &str) -> [u8; 32] {
    sha2::Sha256::digest(state.as_bytes()).into()
}

/// **`ponto.authorize`**: where to sign in, where the code comes back, and
/// until when. The page's host, for the card to show.
fn authorize_json(request: &str, id: &str, url: &str, host: &str, expires_at: u64) -> Value {
    json!({"v": 1, "kind": "ponto.authorize", "request": request, "id": id, "url": url,
        "host": host, "relay": cimd::REDIRECT_URI, "expires_at": expires_at})
}

/// **Start a sign-in**, for the card whose `ponto.sign_in` this is:
/// `ponto.authorize` once the service is found, or `ponto.result` with why
/// not.
pub(crate) async fn sign_in(
    home: &Path,
    person: &HumanId,
    tap: &Value,
    p: Arc<dyn Provider>,
    out: &tokio::sync::mpsc::UnboundedSender<Out>,
) {
    let request = tap["request"].as_str().unwrap_or("").to_string();
    let id = named(tap).to_string();
    // **An MCP server by its address** (step 11c): the form, or one linked
    // that way by its id.
    let card = if tap.get("form").is_some() || tap.get("id").is_some() {
        start_by_address(home, person, &request, tap, p).await
    } else {
        match catalog::find(&id) {
            Some(e) => start(home, person, &request, e, tap, p).await,
            None => Err("The catalog this install has doesn't have that service.".into()),
        }
    };
    let _ = out.send(Out::Card(card.unwrap_or_else(|why| {
        println!(
            "vilago: {}'s sign-in to {} didn't start",
            person.0,
            if id.is_empty() {
                "a server by its address"
            } else {
                &id
            }
        );
        crate::ponto_setup::result_json(&request, &id, false, &why)
    })));
}

/// **What a tap is for**: a catalog entry, or a connection by its id (step
/// 11c); "" for a form.
fn named(tap: &Value) -> &str {
    tap["catalog"]
        .as_str()
        .or_else(|| tap["id"].as_str())
        .unwrap_or("")
}

/// [`sign_in`] for entry `e`, its card's `ponto.authorize`.
pub(crate) async fn start(
    home: &Path,
    person: &HumanId,
    request: &str,
    e: Entry,
    tap: &Value,
    p: Arc<dyn Provider>,
) -> std::result::Result<Value, String> {
    if !ponto_device::way_out(home) {
        return Err("Connections need the way out, which isn't running on this install.".into());
    }
    let id = e.id().to_string();
    let (choices, again) = ponto_device::choices(home, person, &id, tap);
    let (d, s) = e
        .describe_code_signed_in(&choices)
        .map_err(|e| format!("{e:#}."))?
        .ok_or_else(|| format!("{} isn't signed in to this way.", e.description.name))?;
    // **On the operator's app, once it's registered** (#1503): its client id;
    // its secret is read again when it's sent.
    let app = s.operators_app.as_ref().map(|a| a.name.clone());
    let operator = match &app {
        None => None,
        Some(a) => Some(
            ponto_device::operators_app(home, a)
                .map(|(id, _)| id)
                .ok_or_else(|| {
                    format!(
                "{}'s app isn't registered on this install yet: its operator does that, from \
                 the checklist in Setup.",
                e.description.name
            )
                })?,
        ),
    };
    let (p2, d2, s2, home2) = (p.clone(), d.clone(), s.clone(), home.to_path_buf());
    let (server, client_id) = tokio::task::spawn_blocking(move || {
        // vilago's own client document, only where it's what signs in.
        if operator.is_none() {
            check_document(&*p2, &d2)?;
        }
        let server = discover(&*p2, &d2, &s2, operator.as_deref())?;
        let client_id = client_at(&home2, &*p2, &d2, &server)?;
        anyhow::Ok((server, client_id))
    })
    .await
    .map_err(|_| "The sign-in stopped before it started.".to_string())?
    .map_err(|e| format!("{e:#}."))?;
    waiting(
        home,
        person,
        request,
        Waiting {
            d,
            server,
            client_id,
            app,
            also: s
                .operators_app
                .map(|a| a.authorize_with)
                .unwrap_or_default(),
            scopes: s.scopes,
            again,
        },
        p.now(),
    )
}

/// **vilago's client id at `server`**: its client document's, or, where
/// it takes none, a registration's (step 11), once per server for the
/// install.
fn client_at(home: &Path, p: &dyn Provider, d: &Description, server: &Server) -> Result<String> {
    match &server.client {
        Client::Document => Ok(cimd::CLIENT_ID.to_string()),
        Client::Register(at) => crate::ponto_dcr::client_id(home, p, d, &server.issuer, at),
        Client::Operator(id) => Ok(id.clone()),
    }
}

/// **A sign-in found, ready to wait for its code.**
struct Waiting {
    d: Description,
    server: Server,
    client_id: String,
    /// The operator's app it's on, and what its sign-in page is also asked
    /// (#1503).
    app: Option<String>,
    also: Vec<(String, String)>,
    scopes: Vec<String>,
    again: bool,
}

/// **Keep `w` waiting for its code**, in place of any sign-in to the same
/// connection before it, and its card's `ponto.authorize`.
fn waiting(
    home: &Path,
    person: &HumanId,
    request: &str,
    w: Waiting,
    now: u64,
) -> std::result::Result<Value, String> {
    let Waiting {
        mut d,
        server,
        client_id,
        app,
        also,
        scopes,
        again,
    } = w;
    if let Some(r) = &server.revocation_endpoint {
        d.revoke = Some(Revoke::Endpoint(r.clone()));
    }
    let id = d.id.to_string();
    let (state, verifier) = (random(32), random(32));
    let url = authorize_url(
        &server,
        &client_id,
        &scopes,
        &state,
        &challenge(&verifier),
        &also,
    )
    .map_err(|e| format!("{e:#}."))?;
    let host = reqwest::Url::parse(&server.authorization_endpoint)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let expires_at = now + LIFE;
    pending(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            place(home, person, &id),
            Pending {
                state: hashed(&state),
                verifier: Secret::from(verifier),
                server,
                client_id,
                app,
                d,
                scopes,
                expires_at,
                again,
            },
        );
    println!(
        "vilago: {} is signing in to {id} through the browser",
        person.0
    );
    Ok(authorize_json(request, &id, &url, &host, expires_at))
}

/// **The description an MCP server added by its address signs in as**
/// (step 11c): the card's form, made as a pasted key's is
/// ([`Form::describe`]), on a fresh id, with the person's rule and switch;
/// signed in through the browser, its token in `Authorization: Bearer`. The
/// form names only the server, what it's for and its address.
pub(crate) fn by_address(cfg: &Path, tap: &Value) -> Result<Description> {
    let f: Form = serde_json::from_value(tap["form"].clone())
        .ok()
        .context("the card sent a form this build can't read")?;
    ensure!(
        f.hosts.is_empty()
            && f.private_host.is_none()
            && f.placement.is_none()
            && f.env.is_empty()
            && f.test_path.is_none(),
        "a sign-in by its address takes only the server's name, what it's for and its address"
    );
    ensure!(
        f.mcp_url.as_deref().is_some_and(|u| !u.trim().is_empty()),
        "only an MCP server is signed in to by its address"
    );
    let f = Form {
        placement: Some(Placement::Header {
            name: "Authorization".into(),
            template: "Bearer {}".into(),
        }),
        ..f
    };
    let rule = serde_json::from_value(tap["rule"].clone()).unwrap_or_default();
    // **Nor an id a setup under way holds** (j2's note on #1489).
    let mut taken = crate::ponto_setup::taken(&ponto::load(cfg));
    taken.extend(crate::ponto_setup::held_ids(cfg));
    let mut d = f.describe(
        form::fresh_id(&f.name, &taken),
        rule,
        tap["groups"].as_bool().unwrap_or(false),
    )?;
    d.engine = Engine::CodeWithPkce;
    d.check()?;
    Ok(d)
}

/// **A connection linked by its address and signed in to**, by its id: the
/// one a sign-in again is for.
fn linked_by_address(cfg: &Path, id: &str) -> std::result::Result<Description, String> {
    ponto::load(cfg)
        .connections
        .into_iter()
        .map(|c| c.description)
        .find(|d| {
            d.id.as_str() == id
                && d.origin == Origin::ByHand
                && d.engine == Engine::CodeWithPkce
                && matches!(d.kind, Kind::RemoteMcp { .. })
        })
        .ok_or_else(|| "That connection isn't an MCP server signed in to by its address.".into())
}

/// [`sign_in`] for an MCP server by its address (step 11c): a new one from
/// the card's form, its hosts exactly those the card showed; or one linked
/// that way, by its id, signed in to again on its own hosts with its rules
/// kept.
pub(crate) async fn start_by_address(
    home: &Path,
    person: &HumanId,
    request: &str,
    tap: &Value,
    p: Arc<dyn Provider>,
) -> std::result::Result<Value, String> {
    if !ponto_device::way_out(home) {
        return Err("Connections need the way out, which isn't running on this install.".into());
    }
    let cfg = crate::config::Config::capabilities_config_dir(home, &person.0);
    let (d, again) = match tap.get("form") {
        Some(_) => (by_address(&cfg, tap).map_err(|e| format!("{e:#}."))?, false),
        None => (
            linked_by_address(&cfg, tap["id"].as_str().unwrap_or(""))?,
            true,
        ),
    };
    let shown: Vec<String> = tap["hosts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let (p2, home2) = (p.clone(), home.to_path_buf());
    let w = tokio::task::spawn_blocking(move || {
        check_document(&*p2, &d)?;
        let Probed::SignIn {
            hosts,
            scopes,
            server,
        } = probe(&*p2, &d)?
        else {
            bail!(
                "{} doesn't ask for a sign-in now, so paste a key for it instead",
                d.name
            );
        };
        let mut d = d;
        if again {
            // **Its token goes where it went**: a sign-in moved to another
            // host is added again, where the person sees the host.
            if let Some(h) = hosts.iter().find(|h| !d.hosts.contains(h)) {
                bail!(
                    "{}'s sign-in has moved to {h}, so it isn't signed in to again here. \
                     Disconnect it, then add it again",
                    d.name
                );
            }
        } else {
            ensure!(
                hosts.iter().map(Host::to_string).eq(shown.iter().cloned()),
                "{}'s sign-in is on other hosts than this card showed. Look again",
                d.name
            );
            d.hosts = hosts;
            d.check()?;
        }
        let client_id = client_at(&home2, &*p2, &d, &server)?;
        anyhow::Ok(Waiting {
            d,
            server: *server,
            client_id,
            app: None,
            also: vec![],
            scopes,
            again,
        })
    })
    .await
    .map_err(|_| "The sign-in stopped before it started.".to_string())?
    .map_err(|e| format!("{e:#}."))?;
    waiting(home, person, request, w, p.now())
}

/// **`ponto.probed`**: whether the server signs in through the browser, the
/// hosts its token would go to, and why not where there's something to say.
fn probed_json(
    request: &str,
    sign_in: bool,
    hosts: &[Host],
    resource: Option<&str>,
    said: &str,
) -> Value {
    let hosts: Vec<String> = hosts.iter().map(Host::to_string).collect();
    let mut v = json!({"v": 1, "kind": "ponto.probed", "request": request, "sign_in": sign_in,
        "hosts": hosts, "said": said});
    // **The resource it signs in for** (j2 on #1455), for the card to show.
    if let Some(r) = resource {
        v["resource"] = json!(r);
    }
    v
}

/// **`ponto.probe`, from Setup's MCP form** (step 11c): [`probe`] the server
/// at the form's address, answered `ponto.probed`. Anything that stops it
/// is said, and the card offers the paste.
pub(crate) async fn probed(
    home: &Path,
    person: &HumanId,
    tap: &Value,
    p: Arc<dyn Provider>,
    out: &tokio::sync::mpsc::UnboundedSender<Out>,
) {
    let request = tap["request"].as_str().unwrap_or("").to_string();
    let cfg = crate::config::Config::capabilities_config_dir(home, &person.0);
    let found = if !ponto_device::way_out(home) {
        Err("Connections need the way out, which isn't running on this install.".to_string())
    } else {
        match by_address(&cfg, tap) {
            Err(e) => Err(format!("{e:#}.")),
            Ok(d) => tokio::task::spawn_blocking(move || probe(&*p, &d))
                .await
                .map_err(|_| "The look at it stopped before it ended.".to_string())
                .and_then(|r| r.map_err(|e| format!("{e:#}."))),
        }
    };
    println!("vilago: {} looked at an MCP server's sign-in", person.0);
    let _ = out.send(Out::Card(match found {
        Ok(Probed::SignIn { hosts, server, .. }) => {
            probed_json(&request, true, &hosts, server.resource.as_deref(), "")
        }
        Ok(Probed::Paste) => probed_json(&request, false, &[], None, ""),
        Err(why) => probed_json(&request, false, &[], None, &why),
    }));
}

/// **A code pasted back**, for the card whose `ponto.paste` this is:
/// `ponto.result`, and the chat's line when it's kept.
pub(crate) async fn paste(
    home: &Path,
    person: &HumanId,
    tap: &Value,
    p: Arc<dyn Provider>,
    out: &tokio::sync::mpsc::UnboundedSender<Out>,
) {
    let request = tap["request"].as_str().unwrap_or("").to_string();
    let id = named(tap).to_string();
    let blob = tap["blob"].as_str().unwrap_or("");
    let answer = match complete(home, person, &id, blob, p).await {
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

/// **Check the pasted address against the sign-in waiting for it, and
/// exchange its code**: [`paste`]'s work.
pub(crate) async fn complete(
    home: &Path,
    person: &HumanId,
    id: &str,
    blob: &str,
    p: Arc<dyn Provider>,
) -> std::result::Result<Kept, String> {
    if !ponto_device::way_out(home) {
        return Err("Connections need the way out, which isn't running on this install.".into());
    }
    let pasted = read_pasted(blob)?;
    let pending = {
        let mut all = pending(home).lock().unwrap_or_else(|e| e.into_inner());
        let at = place(home, person, id);
        let Some(w) = all.get(&at) else {
            return Err("No sign-in is waiting for that service: start again.".into());
        };
        if p.now() >= w.expires_at {
            all.remove(&at);
            return Err("That sign-in ran out before its code came back: start again.".into());
        }
        // **A paste from another sign-in leaves this one waiting.**
        if pasted.state().map(hashed) != Some(w.state) {
            return Err(
                "That address is from another sign-in. Copy the one this sign-in's page sent \
                 you to, or start again."
                    .into(),
            );
        }
        // **Spent now, whatever follows**: a code is never tried twice.
        all.remove(&at).expect("just found")
    };
    let name = pending.d.name.clone();
    let s = &pending.server;
    // **The answer is this server's** (RFC 9207 §2.4): a mix-up sends a
    // code to the wrong token endpoint.
    match (pasted.iss(), s.sends_iss) {
        (Some(iss), _) if iss != s.issuer => {
            return Err(format!(
                "That address came from another service's sign-in, not {name}'s. Nothing was \
                 connected."
            ))
        }
        (None, true) => {
            return Err(format!(
                "That address doesn't say it came from {name}, which always says. Nothing was \
                 connected."
            ))
        }
        _ => {}
    }
    let code = match pasted {
        Pasted::Refused { error, .. } if error == "access_denied" => {
            return Err(format!(
                "You said no on {name}'s page, so nothing was connected."
            ))
        }
        Pasted::Refused { error, .. } => {
            return Err(format!(
                "{name} refused the sign-in ({error}). Nothing was connected."
            ))
        }
        Pasted::Code { code, .. } => code,
    };
    // **A new one by its address keeps its id to itself** (step 11c):
    // another connection linked under it meanwhile isn't replaced.
    if !pending.again && pending.d.origin == Origin::ByHand {
        let cfg = crate::config::Config::capabilities_config_dir(home, &person.0);
        if ponto::load(&cfg)
            .connections
            .iter()
            .any(|c| c.description.id == pending.d.id)
        {
            return Err(format!(
                "Another connection took {}'s place meanwhile, so nothing was connected. Start \
                 again.",
                name
            ));
        }
    }
    // **The operator's app's secret** (#1503; RFC 6749 §2.3.1), read now,
    // where it signs in on one: the code alone isn't enough there.
    let secret = match &pending.app {
        None => None,
        Some(a) => Some(
            ponto_device::operators_app(home, a)
                .filter(|(id, _)| *id == pending.client_id)
                .map(|(_, s)| s)
                .ok_or_else(|| {
                    format!(
                        "{name}'s app on this install changed while you signed in. Nothing was \
                         connected: start again."
                    )
                })?,
        ),
    };
    let (p2, d2, server, verifier, client_id) = (
        p.clone(),
        pending.d.clone(),
        pending.server.clone(),
        pending.verifier.clone(),
        pending.client_id.clone(),
    );
    let fresh = tokio::task::spawn_blocking(move || {
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code.expose()),
            ("redirect_uri", cimd::REDIRECT_URI),
            ("client_id", client_id.as_str()),
            ("code_verifier", verifier.expose()),
        ];
        if let Some(s) = &secret {
            form.push(("client_secret", s.expose()));
        }
        if let Some(r) = &server.resource {
            form.push(("resource", r.as_str()));
        }
        let (status, body) = p2
            .post(&d2, &server.token_endpoint, &form)
            .map_err(|_| format!("{} couldn't be reached to finish the sign-in", d2.name))?;
        match ponto_refresh::read_answer(&d2.name, status, &body) {
            ponto_refresh::Answer::Fresh(f) => Ok(f),
            ponto_refresh::Answer::Refused(why) | ponto_refresh::Answer::Again(why) => Err(why),
        }
    })
    .await
    .map_err(|_| "The sign-in stopped while it finished.".to_string())?
    .map_err(|why| format!("{why}. Nothing was connected."))?;
    ponto_device::finish(
        home,
        person,
        &pending.d,
        &pending.server.token_endpoint,
        &pending.scopes,
        &pending.client_id,
        fresh,
        pending.again,
        kept_resource(&pending),
    )
    .await
}

/// **The resource a grant keeps** (j2 on #1455): an MCP server's by its
/// address, where its metadata named one other than that address, its
/// origin or a prefix of its path. Every other refresh finds its own.
fn kept_resource(p: &Pending) -> Option<&str> {
    p.server.resource.as_deref().filter(|r| {
        p.d.origin == Origin::ByHand
            && !matches!(&p.d.kind, Kind::RemoteMcp { url } if url.as_str() == *r)
    })
}

/// **Whether `resource` is `typed`'s own** (j2 on #1455): an MCP server
/// added by its address may name, as its resource, that address, its
/// origin, or a prefix of its path that ends at a segment, on the same
/// scheme, host and port, a last `/` aside: `/mcp` for `/mcp/x`, never
/// `/mc` for `/mcp`. Nothing else: no query, fragment or user.
pub(crate) fn covers(resource: &str, typed: &str) -> bool {
    let (Ok(r), Ok(t)) = (reqwest::Url::parse(resource), reqwest::Url::parse(typed)) else {
        return false;
    };
    if r.scheme() != "https"
        || r.scheme() != t.scheme()
        || r.host_str() != t.host_str()
        || r.port_or_known_default() != t.port_or_known_default()
        || r.query().is_some()
        || r.fragment().is_some()
        || !r.username().is_empty()
        || r.password().is_some()
    {
        return false;
    }
    let (rp, tp) = (
        r.path().trim_end_matches('/'),
        t.path().trim_end_matches('/'),
    );
    tp == rp || (tp.starts_with(rp) && tp[rp.len()..].starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use vilago_core::ponto;

    /// What the fake was posted: where, and the form.
    type Posted = (String, Vec<(String, String)>);

    /// **Linear's MCP server, as it answered on 2026-11-03**: its resource
    /// metadata and its sign-in metadata.
    const LINEAR_PRM: &str = r#"{"resource":"https://mcp.linear.app","authorization_servers":["https://mcp.linear.app"],"scopes_supported":["read","write"]}"#;
    const LINEAR_AS: &str = r#"{"issuer":"https://mcp.linear.app","authorization_endpoint":"https://mcp.linear.app/authorize","token_endpoint":"https://mcp.linear.app/token","response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token","urn:ietf:params:oauth:grant-type:jwt-bearer"],"token_endpoint_auth_methods_supported":["client_secret_basic","client_secret_post","none"],"revocation_endpoint":"https://mcp.linear.app/token","code_challenge_methods_supported":["S256"],"authorization_response_iss_parameter_supported":true,"client_id_metadata_document_supported":true}"#;
    /// **Atlassian's older MCP endpoint (`/v1/mcp`), as it answered the same
    /// day** (step 11): no
    /// resource metadata at either place, so its origin's sign-in metadata,
    /// which takes no client document but registers clients, and promises no
    /// `iss`.
    const ATLASSIAN_AS: &str = r#"{"issuer":"https://mcp.atlassian.com","authorization_endpoint":"https://mcp.atlassian.com/v1/authorize","token_endpoint":"https://mcp.atlassian.com/v1/token","registration_endpoint":"https://mcp.atlassian.com/v1/register","revocation_endpoint":"https://mcp.atlassian.com/v1/token","response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token"],"token_endpoint_auth_methods_supported":["client_secret_basic","client_secret_post","none"],"code_challenge_methods_supported":["plain","S256"]}"#;
    /// **Todoist's, as it answered the same day**: no `iss` promised.
    const TODOIST_AS: &str = r#"{"authorization_endpoint":"https://todoist.com/oauth/authorize","client_id_metadata_document_supported":true,"code_challenge_methods_supported":["S256"],"grant_types_supported":["authorization_code","refresh_token"],"issuer":"https://todoist.com","response_types_supported":["code"],"revocation_endpoint":"https://todoist.com/api/v1/revoke","token_endpoint":"https://todoist.com/oauth/access_token","token_endpoint_auth_methods_supported":["client_secret_basic","client_secret_post","none"]}"#;

    /// **An MCP server added by its address** (step 11c), standing in: its
    /// 401 names its resource metadata and the scopes it wants, and its
    /// sign-in server, on another host, takes vilago's client document.
    /// **Gmail's MCP server and Google's sign-in, as they answered on
    /// 2026-11-09** (#1503), cut to what's read: its resource metadata names
    /// `https://accounts.google.com/`, with a `/` its own metadata's issuer
    /// hasn't; no client documents, no registration, only clients with a
    /// secret.
    const GMAIL_MCP: &str = "https://gmailmcp.googleapis.com/mcp/v1";
    const GMAIL_PRM: &str = r#"{"authorization_servers":["https://accounts.google.com/"],"bearer_methods_supported":["header"],"resource":"https://gmailmcp.googleapis.com/mcp/v1","scopes_supported":["https://www.googleapis.com/auth/gmail.readonly","https://www.googleapis.com/auth/gmail.compose"]}"#;
    const GOOGLE_AS: &str = r#"{"issuer":"https://accounts.google.com","authorization_endpoint":"https://accounts.google.com/o/oauth2/v2/auth","device_authorization_endpoint":"https://oauth2.googleapis.com/device/code","token_endpoint":"https://oauth2.googleapis.com/token","revocation_endpoint":"https://oauth2.googleapis.com/revoke","response_types_supported":["code","token","id_token","none"],"token_endpoint_auth_methods_supported":["client_secret_post","client_secret_basic"],"code_challenge_methods_supported":["plain","S256"],"grant_types_supported":["authorization_code","refresh_token","urn:ietf:params:oauth:grant-type:device_code"],"authorization_response_iss_parameter_supported":true}"#;
    const EXAMPLE_MCP: &str = "https://mcp.example.com/mcp";
    const EXAMPLE_401: &str = r#"Bearer error="invalid_token", error_description="No token, \"none\" given", resource_metadata="https://mcp.example.com/.well-known/oauth-protected-resource/mcp", scope="read write""#;
    const EXAMPLE_PRM: &str = r#"{"resource":"https://mcp.example.com/mcp","authorization_servers":["https://auth.example.com"]}"#;
    const EXAMPLE_AS: &str = r#"{"issuer":"https://auth.example.com","authorization_endpoint":"https://auth.example.com/authorize","token_endpoint":"https://auth.example.com/token","revocation_endpoint":"https://auth.example.com/revoke","revocation_endpoint_auth_methods_supported":["none"],"response_types_supported":["code"],"code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"],"client_id_metadata_document_supported":true,"authorization_response_iss_parameter_supported":true}"#;

    /// **Cloudflare's MCP server, as it answered on 2026-11-03** (t4306):
    /// its 401 asks for two scopes, its resource metadata lists the same
    /// two, and its sign-in server lists 403 ([`cloudflare_scopes`]).
    const CLOUDFLARE_MCP: &str = "https://mcp.cloudflare.com/mcp";
    const CLOUDFLARE_401: &str = r#"Bearer realm="OAuth", resource_metadata="https://mcp.cloudflare.com/.well-known/oauth-protected-resource/mcp", scope="user:read account:read""#;
    const CLOUDFLARE_PRM: &str = r#"{"resource":"https://mcp.cloudflare.com/mcp","authorization_servers":["https://mcp.cloudflare.com"],"scopes_supported":["user:read","account:read"],"bearer_methods_supported":["header"],"resource_name":"Cloudflare API MCP Server"}"#;

    /// **What Cloudflare's sign-in server lists**, standing in: its first
    /// three as served, then 400 more of about their length (403 in 8,137
    /// bytes, served).
    fn cloudflare_scopes() -> Vec<String> {
        let mut s: Vec<String> = ["offline_access", "user:read", "account:read"]
            .map(String::from)
            .into();
        s.extend((0..400).map(|i| format!("product-{i:03}.write")));
        s
    }

    /// Its sign-in server's metadata, as served, with [`cloudflare_scopes`].
    fn cloudflare_as() -> String {
        json!({"issuer": "https://mcp.cloudflare.com",
            "authorization_endpoint": "https://mcp.cloudflare.com/authorize",
            "token_endpoint": "https://mcp.cloudflare.com/token",
            "protected_resources": ["https://mcp.cloudflare.com/mcp"],
            "registration_endpoint": "https://mcp.cloudflare.com/register",
            "scopes_supported": cloudflare_scopes(),
            "response_types_supported": ["code"], "response_modes_supported": ["query"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post", "none", "private_key_jwt"],
            "token_endpoint_auth_signing_alg_values_supported": ["RS256", "ES256"],
            "revocation_endpoint": "https://mcp.cloudflare.com/token",
            "code_challenge_methods_supported": ["S256"],
            "authorization_response_iss_parameter_supported": true,
            "client_id_metadata_document_supported": true})
        .to_string()
    }

    fn hosts(h: &[&str]) -> Vec<Host> {
        h.iter().map(|h| Host::parse(h).unwrap()).collect()
    }

    /// The site's own client document, as auth.vilago.dev serves it.
    fn document() -> String {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../site/auth.vilago.dev/oauth/client.json");
        std::fs::read_to_string(p).unwrap()
    }

    /// **Where metadata is** (RFC 8414 §3.1): the well-known name before the
    /// path, never after; a last `/` dropped.
    #[test]
    fn metadata_is_found_where_the_rfcs_put_it() {
        for (base, name, want) in [
            (
                "https://todoist.com",
                "oauth-authorization-server",
                "https://todoist.com/.well-known/oauth-authorization-server",
            ),
            (
                "https://todoist.com/",
                "oauth-authorization-server",
                "https://todoist.com/.well-known/oauth-authorization-server",
            ),
            (
                "https://login.example.com/tenant/v2",
                "oauth-authorization-server",
                "https://login.example.com/.well-known/oauth-authorization-server/tenant/v2",
            ),
            (
                "https://mcp.linear.app",
                "oauth-protected-resource",
                "https://mcp.linear.app/.well-known/oauth-protected-resource",
            ),
            (
                "https://mcp.example.com/mcp",
                "oauth-protected-resource",
                "https://mcp.example.com/.well-known/oauth-protected-resource/mcp",
            ),
            (
                "https://h.example.com:8443/x",
                "oauth-authorization-server",
                "https://h.example.com:8443/.well-known/oauth-authorization-server/x",
            ),
        ] {
            assert_eq!(well_known(base, name).unwrap(), want, "{base}");
        }
        for bad in [
            "http://todoist.com",
            "https://todoist.com/?x=1",
            "https://todoist.com/#x",
            "todoist",
        ] {
            assert!(
                well_known(bad, "oauth-authorization-server").is_err(),
                "{bad}"
            );
        }
    }

    /// **Real servers' metadata is read**, and every check a server has to
    /// pass refuses it when it doesn't.
    #[test]
    fn a_servers_metadata_is_read_and_refused_unless_it_can_sign_vilago_in() {
        let linear = hosts(&["mcp.linear.app"]);
        let s = read_server(
            "Linear",
            "https://mcp.linear.app",
            200,
            LINEAR_AS.as_bytes(),
            &linear,
        )
        .unwrap();
        assert_eq!(s.authorization_endpoint, "https://mcp.linear.app/authorize");
        assert_eq!(s.token_endpoint, "https://mcp.linear.app/token");
        assert_eq!(
            s.revocation_endpoint, None,
            "Linear doesn't say a public client may revoke there"
        );
        assert!(s.sends_iss);
        let t = read_server(
            "Todoist",
            "https://todoist.com",
            200,
            TODOIST_AS.as_bytes(),
            &hosts(&["todoist.com"]),
        )
        .unwrap();
        assert!(!t.sends_iss, "Todoist doesn't promise iss");
        let good: Value = serde_json::from_str(LINEAR_AS).unwrap();
        let with = |k: &str, v: Value| {
            let mut m = good.clone();
            m[k] = v;
            serde_json::to_vec(&m).unwrap()
        };
        let without = |k: &str| {
            let mut m = good.clone();
            m.as_object_mut().unwrap().remove(k);
            serde_json::to_vec(&m).unwrap()
        };
        for (what, body) in [
            (
                "another issuer",
                with("issuer", json!("https://evil.example.com")),
            ),
            (
                "its page on another host",
                with(
                    "authorization_endpoint",
                    json!("https://evil.example.com/authorize"),
                ),
            ),
            (
                "its page over http",
                with(
                    "authorization_endpoint",
                    json!("http://mcp.linear.app/authorize"),
                ),
            ),
            (
                "its tokens on another host",
                with("token_endpoint", json!("https://evil.example.com/token")),
            ),
            ("no token endpoint", without("token_endpoint")),
            (
                "no client documents",
                without("client_id_metadata_document_supported"),
            ),
            (
                "client documents refused",
                with("client_id_metadata_document_supported", json!(false)),
            ),
            ("no PKCE", without("code_challenge_methods_supported")),
            (
                "plain PKCE only",
                with("code_challenge_methods_supported", json!(["plain"])),
            ),
            (
                "no codes",
                with("response_types_supported", json!(["token"])),
            ),
            (
                "no code grant",
                with("grant_types_supported", json!(["refresh_token"])),
            ),
            (
                "secret clients only",
                with(
                    "token_endpoint_auth_methods_supported",
                    json!(["client_secret_basic"]),
                ),
            ),
        ] {
            assert!(
                read_server("Linear", "https://mcp.linear.app", 200, &body, &linear).is_err(),
                "{what} passed"
            );
        }
        assert!(read_server(
            "Linear",
            "https://mcp.linear.app",
            404,
            LINEAR_AS.as_bytes(),
            &linear
        )
        .is_err());
        // **A client document, or a registration where there's none** (step
        // 11): on its own hosts, as every endpoint is.
        assert_eq!(
            read_server(
                "Linear",
                "https://mcp.linear.app",
                200,
                LINEAR_AS.as_bytes(),
                &linear
            )
            .unwrap()
            .client,
            Client::Document
        );
        let atl = hosts(&["mcp.atlassian.com"]);
        let s = read_server(
            "Atlassian",
            "https://mcp.atlassian.com",
            200,
            ATLASSIAN_AS.as_bytes(),
            &atl,
        )
        .unwrap();
        assert_eq!(
            s.client,
            Client::Register("https://mcp.atlassian.com/v1/register".into())
        );
        assert!(!s.sends_iss);
        let mut v: Value = serde_json::from_str(ATLASSIAN_AS).unwrap();
        for bad in [
            json!("https://evil.example.com/register"),
            json!("https://mcp.atlassian.com/register?x=1"),
            Value::Null,
        ] {
            v["registration_endpoint"] = bad.clone();
            assert!(
                read_server(
                    "Atlassian",
                    "https://mcp.atlassian.com",
                    200,
                    v.to_string().as_bytes(),
                    &atl
                )
                .is_err(),
                "{bad}"
            );
        }
        v["registration_endpoint"] = json!("https://evil.example.com/register");
        v["client_id_metadata_document_supported"] = json!(true);
        assert_eq!(
            read_server(
                "Atlassian",
                "https://mcp.atlassian.com",
                200,
                v.to_string().as_bytes(),
                &atl
            )
            .unwrap()
            .client,
            Client::Document,
            "a document goes first"
        );
        // **A public client's revocation endpoint is kept** (Fastmail's
        // says `none`); one elsewhere is left out, not followed.
        let mut open = good.clone();
        open["revocation_endpoint_auth_methods_supported"] = json!(["none"]);
        let revoked_at = |m: &Value| {
            read_server(
                "Linear",
                "https://mcp.linear.app",
                200,
                &serde_json::to_vec(m).unwrap(),
                &linear,
            )
            .unwrap()
            .revocation_endpoint
        };
        assert_eq!(
            revoked_at(&open).as_deref(),
            Some("https://mcp.linear.app/token")
        );
        open["revocation_endpoint"] = json!("https://evil.example.com/revoke");
        assert_eq!(revoked_at(&open), None);
    }

    /// **An MCP server's resource metadata names its sign-in server**: its
    /// own resource, a server on its hosts.
    #[test]
    fn a_resources_metadata_names_its_sign_in_server_on_its_hosts() {
        let linear = hosts(&["mcp.linear.app"]);
        assert_eq!(
            read_resource(
                "Linear",
                "https://mcp.linear.app",
                200,
                LINEAR_PRM.as_bytes(),
                &linear
            )
            .unwrap(),
            "https://mcp.linear.app"
        );
        let other = r#"{"resource":"https://evil.example.com","authorization_servers":["https://mcp.linear.app"]}"#;
        assert!(read_resource(
            "Linear",
            "https://mcp.linear.app",
            200,
            other.as_bytes(),
            &linear
        )
        .is_err());
        let elsewhere = r#"{"resource":"https://mcp.linear.app","authorization_servers":["https://evil.example.com","https://mcp.linear.app"]}"#;
        assert_eq!(
            read_resource(
                "Linear",
                "https://mcp.linear.app",
                200,
                elsewhere.as_bytes(),
                &linear
            )
            .unwrap(),
            "https://mcp.linear.app",
            "the one on its hosts"
        );
        let none = r#"{"resource":"https://mcp.linear.app","authorization_servers":["https://evil.example.com"]}"#;
        assert!(read_resource(
            "Linear",
            "https://mcp.linear.app",
            200,
            none.as_bytes(),
            &linear
        )
        .is_err());
    }

    /// **The sign-in page asks for a code for vilago**: its client id and
    /// redirect, S256 with RFC 7636's own example, the state, the scopes, a
    /// resource; an endpoint's own query kept.
    #[test]
    fn the_sign_in_page_asks_for_vilagos_code_with_pkce() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let mut s = read_server(
            "Linear",
            "https://mcp.linear.app",
            200,
            LINEAR_AS.as_bytes(),
            &hosts(&["mcp.linear.app"]),
        )
        .unwrap();
        s.resource = Some("https://mcp.linear.app".into());
        s.authorization_endpoint = "https://mcp.linear.app/authorize?prompt=consent".into();
        let url = authorize_url(
            &s,
            cimd::CLIENT_ID,
            &["read".into(), "write".into()],
            "st-1",
            "ch-1",
            &[],
        )
        .unwrap();
        let u = reqwest::Url::parse(&url).unwrap();
        assert_eq!(u.host_str(), Some("mcp.linear.app"));
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        for (k, v) in [
            ("prompt", "consent"),
            ("response_type", "code"),
            ("client_id", cimd::CLIENT_ID),
            ("redirect_uri", cimd::REDIRECT_URI),
            ("state", "st-1"),
            ("code_challenge", "ch-1"),
            ("code_challenge_method", "S256"),
            ("scope", "read write"),
            ("resource", "https://mcp.linear.app"),
        ] {
            assert_eq!(q.get(k).map(String::as_str), Some(v), "{k}");
        }
        let a = random(32);
        assert_eq!(a.len(), 43);
        assert_ne!(a, random(32));
    }

    /// **Only the relay page's own address is taken**, with a code and a
    /// state, each part once; a service's refusal is read as its plain
    /// code.
    #[test]
    fn only_the_relay_pages_address_is_taken() {
        let r = cimd::REDIRECT_URI;
        let Pasted::Code { code, state, iss } = read_pasted(&format!(
            "  {r}?code=c-123&state=s-1&iss=https%3A%2F%2Fmcp.linear.app \n"
        ))
        .unwrap() else {
            panic!()
        };
        assert_eq!(
            (code.expose(), state.as_str(), iss.as_deref()),
            ("c-123", "s-1", Some("https://mcp.linear.app"))
        );
        assert!(matches!(
            read_pasted(&format!("{r}?code=c&state=s")).unwrap(),
            Pasted::Code { iss: None, .. }
        ));
        match read_pasted(&format!(
            "{r}?error=access_denied&error_description=Nope%20%3Cb%3E&state=s"
        ))
        .unwrap()
        {
            Pasted::Refused { error, state, .. } => assert_eq!(
                (error.as_str(), state.as_deref()),
                ("access_denied", Some("s"))
            ),
            other => panic!("{other:?}"),
        }
        for bad in [
            "c-123".to_string(),
            "https://evil.example.com/oauth/cb?code=c&state=s".into(),
            "https://auth.vilago.dev/oauth/cb2?code=c&state=s".into(),
            "https://auth.vilago.dev:8443/oauth/cb?code=c&state=s".into(),
            "http://auth.vilago.dev/oauth/cb?code=c&state=s".into(),
            format!("{r}?code=c&state=s#access_token=x"),
            format!("{r}?code=c&code=d&state=s"),
            format!("{r}?state=s"),
            format!("{r}?code=c"),
            format!("{r}?code=c&state={}", "s".repeat(BLOB_MAX)),
        ] {
            assert!(read_pasted(&bad).is_err(), "{bad}");
        }
    }

    /// **A service standing in**: Linear's MCP server, its metadata and its
    /// token endpoint, and vilago's client document; what was posted kept.
    struct Fake {
        document: String,
        token: (u16, String),
        clock: AtomicU64,
        got: Mutex<Vec<String>>,
        posted: Mutex<Vec<Posted>>,
        registered: Mutex<Vec<(String, Value)>>,
    }

    impl Fake {
        fn new(document: &str, token: (u16, &str)) -> Arc<Fake> {
            Arc::new(Fake {
                document: document.into(),
                token: (token.0, token.1.into()),
                clock: AtomicU64::new(1_000),
                got: Mutex::new(vec![]),
                posted: Mutex::new(vec![]),
                registered: Mutex::new(vec![]),
            })
        }
    }

    impl Provider for Fake {
        fn get(&self, d: &Description, url: &str) -> Result<(u16, Vec<u8>)> {
            self.got.lock().unwrap().push(url.into());
            let body = match url {
                cimd::CLIENT_ID => {
                    assert_eq!(
                        d.hosts,
                        hosts(&["auth.vilago.dev"]),
                        "read on its host alone"
                    );
                    self.document.clone()
                }
                "https://mcp.linear.app/.well-known/oauth-protected-resource" => LINEAR_PRM.into(),
                "https://mcp.linear.app/.well-known/oauth-authorization-server" => LINEAR_AS.into(),
                "https://todoist.com/.well-known/oauth-authorization-server" => TODOIST_AS.into(),
                "https://mcp.atlassian.com/.well-known/oauth-authorization-server" => {
                    ATLASSIAN_AS.into()
                }
                "https://mcp.example.com/.well-known/oauth-protected-resource/mcp" => {
                    assert!(on_hosts(url, &d.hosts), "{url} isn't on {:?}", d.hosts);
                    EXAMPLE_PRM.into()
                }
                "https://origin.example.com/.well-known/oauth-protected-resource" => {
                    r#"{"resource":"https://origin.example.com","authorization_servers":["https://auth.example.com"]}"#.into()
                }
                "https://prefix.example.com/.well-known/oauth-protected-resource/mc" => {
                    r#"{"resource":"https://prefix.example.com/mc","authorization_servers":["https://auth.example.com"]}"#.into()
                }
                "https://other.example.com/.well-known/oauth-protected-resource" => {
                    r#"{"resource":"https://evil.example.com","authorization_servers":["https://auth.example.com"]}"#.into()
                }
                "https://auth.example.com/.well-known/oauth-authorization-server" => {
                    assert!(on_hosts(url, &d.hosts), "{url} isn't on {:?}", d.hosts);
                    EXAMPLE_AS.into()
                }
                "https://mcp.cloudflare.com/.well-known/oauth-protected-resource/mcp" => {
                    CLOUDFLARE_PRM.into()
                }
                "https://mcp.cloudflare.com/.well-known/oauth-authorization-server" => {
                    cloudflare_as()
                }
                "https://gmailmcp.googleapis.com/.well-known/oauth-protected-resource/mcp/v1" => {
                    assert!(on_hosts(url, &d.hosts), "{url} isn't on {:?}", d.hosts);
                    GMAIL_PRM.into()
                }
                "https://accounts.google.com/.well-known/oauth-authorization-server" => {
                    assert!(on_hosts(url, &d.hosts), "{url} isn't on {:?}", d.hosts);
                    GOOGLE_AS.into()
                }
                // **A server that answers with no token, but says where its
                // sign-in is** (#1503), as Google's do.
                "https://open.example.com/.well-known/oauth-protected-resource/mcp" => {
                    r#"{"resource":"https://open.example.com/mcp","authorization_servers":["https://auth.example.com"]}"#.into()
                }
                _ => return Ok((404, vec![])),
            };
            Ok((200, body.into_bytes()))
        }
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
            Ok((self.token.0, self.token.1.clone().into_bytes()))
        }
        fn post_json(&self, _: &Description, url: &str, body: &Value) -> Result<(u16, Vec<u8>)> {
            self.registered
                .lock()
                .unwrap()
                .push((url.into(), body.clone()));
            let answer = json!({"client_id": "atl-client-0123", "client_secret": "atl-secret-never-kept",
                "redirect_uris": [cimd::REDIRECT_URI], "token_endpoint_auth_method": "none"});
            Ok((201, answer.to_string().into_bytes()))
        }
        /// **Each server's answer to an `initialize` with no token** (step
        /// 11c): a 401 that names where its sign-in is described, one that
        /// doesn't, one that names it on another host, and an answer.
        fn initialize(&self, d: &Description, url: &str) -> Result<(u16, Option<String>)> {
            assert!(on_hosts(url, &d.hosts), "{url} isn't on {:?}", d.hosts);
            self.got.lock().unwrap().push(format!("initialize {url}"));
            Ok(match url {
                EXAMPLE_MCP => (401, Some(EXAMPLE_401.into())),
                CLOUDFLARE_MCP => (401, Some(CLOUDFLARE_401.into())),
                "https://mcp.atlassian.com/v1/mcp" => {
                    (401, Some(r#"Bearer error="invalid_token""#.into()))
                }
                "https://keys.example.com/mcp" => (401, None),
                // **Resources other than the address** (j2 on #1455): its
                // origin, a prefix not at a segment, another host's.
                "https://origin.example.com/mcp" => (
                    401,
                    Some(r#"Bearer resource_metadata="https://origin.example.com/.well-known/oauth-protected-resource""#.into()),
                ),
                "https://prefix.example.com/mcp" => (
                    401,
                    Some(r#"Bearer resource_metadata="https://prefix.example.com/.well-known/oauth-protected-resource/mc""#.into()),
                ),
                "https://other.example.com/mcp" => (
                    401,
                    Some(r#"Bearer resource_metadata="https://other.example.com/.well-known/oauth-protected-resource""#.into()),
                ),
                "https://moved.example.com/mcp" => (
                    401,
                    Some(
                        r#"Bearer resource_metadata="https://evil.example.com/.well-known/oauth-protected-resource/mcp""#
                            .into(),
                    ),
                ),
                _ => (200, None),
            })
        }
        fn now(&self) -> u64 {
            self.clock.load(Ordering::SeqCst)
        }
    }

    const TOKENS: (u16, &str) = (
        200,
        r#"{"access_token": "lin_oauth_do-not-print-me", "refresh_token": "lin_rt_do-not-print-me", "expires_in": 86400, "token_type": "Bearer", "scope": "read write"}"#,
    );

    /// Linear, signed in to through its MCP server: what a catalog entry
    /// with a code sign-in looks like.
    fn linear() -> Entry {
        let mut e = catalog::find("linear").unwrap();
        e.description
            .hosts
            .push(Host::parse("mcp.linear.app").unwrap());
        e.code = Some(CodeSignIn {
            operators_app: None,
            found_at: Discovery::Resource("https://mcp.linear.app".into()),
            scopes: vec!["read".into(), "write".into()],
            revoke: Revoke::Page("https://linear.app/settings/account/security".into()),
        });
        e
    }

    /// A home whose way out runs, whose key test signs in as hiroyuki.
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
        home
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn tap() -> Value {
        json!({"v": 1, "kind": "ponto.sign_in", "request": "0123456789abcdef", "catalog": "linear",
            "rule": "ask_before_changes", "groups": false})
    }

    /// The pasted address the relay page would show for `url`'s sign-in.
    fn landed(url: &str, iss: Option<&str>) -> String {
        let u = reqwest::Url::parse(url).unwrap();
        let state = u
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .to_string();
        let mut r = reqwest::Url::parse(cimd::REDIRECT_URI).unwrap();
        r.query_pairs_mut()
            .append_pair("code", "code-from-linear")
            .append_pair("state", &state);
        if let Some(i) = iss {
            r.query_pairs_mut().append_pair("iss", i);
        }
        r.to_string()
    }

    /// **A sign-in, end to end** (step 14): the client document read and
    /// checked; the MCP server's metadata, then its sign-in server's; the
    /// card sent to Linear's own page with vilago's client id and a S256
    /// challenge; the code exchanged with its verifier, the redirect and the
    /// resource; the access token the connection's secret, the refresh token
    /// its grant on vilago's client id, revoked at Linear's endpoint. No
    /// token, code or verifier on the card.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sign_in_end_to_end_keeps_the_grant_on_vilagos_client_id() {
        let home = home("ponto-code-end-to-end");
        let p = Fake::new(&document(), TOKENS);
        let card = start(
            &home,
            &yuki(),
            "0123456789abcdef",
            linear(),
            &tap(),
            p.clone(),
        )
        .await
        .unwrap();
        assert_eq!(card["kind"], "ponto.authorize");
        assert_eq!(
            (card["host"].as_str(), card["relay"].as_str()),
            (Some("mcp.linear.app"), Some(cimd::REDIRECT_URI))
        );
        assert_eq!(card["expires_at"], 1_000 + LIFE);
        assert_eq!(
            *p.got.lock().unwrap(),
            [
                cimd::CLIENT_ID,
                "https://mcp.linear.app/.well-known/oauth-protected-resource",
                "https://mcp.linear.app/.well-known/oauth-authorization-server",
            ]
        );
        let url = card["url"].as_str().unwrap();
        let q: HashMap<String, String> = reqwest::Url::parse(url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(q["client_id"], cimd::CLIENT_ID);
        let k = complete(
            &home,
            &yuki(),
            "linear",
            &landed(url, Some("https://mcp.linear.app")),
            p.clone(),
        )
        .await
        .unwrap();
        assert!(k.note.contains("hiroyuki"), "{}", k.note);
        let posted = p.posted.lock().unwrap().clone();
        let [(to, form)] = posted.as_slice() else {
            panic!("{posted:?}")
        };
        assert_eq!(to, "https://mcp.linear.app/token");
        let f: HashMap<&str, &str> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(f["grant_type"], "authorization_code");
        assert_eq!(f["code"], "code-from-linear");
        assert_eq!(f["redirect_uri"], cimd::REDIRECT_URI);
        assert_eq!(f["client_id"], cimd::CLIENT_ID);
        assert_eq!(f["resource"], "https://mcp.linear.app");
        assert_eq!(
            challenge(f["code_verifier"]),
            q["code_challenge"],
            "the verifier for its challenge"
        );
        let card_text = card.to_string();
        assert!(
            !card_text.contains(f["code_verifier"]),
            "the verifier stays here"
        );
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let c = ponto::load(&cfg)
            .connections
            .into_iter()
            .find(|c| c.description.id.as_str() == "linear")
            .expect("linked");
        assert_eq!(c.description.engine, ponto::Engine::CodeWithPkce);
        assert_eq!(
            c.description.revoke,
            Some(Revoke::Page(
                "https://linear.app/settings/account/security".into()
            )),
            "its page: Linear doesn't say a public client may revoke"
        );
        let (_, g) = vilago_core::ponto::grant::peek(&cfg, &c.description.id)
            .unwrap()
            .expect("a grant");
        assert_eq!(
            (g.client_id.as_str(), g.token_endpoint.as_str()),
            (cimd::CLIENT_ID, "https://mcp.linear.app/token")
        );
        assert_eq!(g.refresh_token.expose(), "lin_rt_do-not-print-me");
        // **Spent**: the same address again finds nothing waiting.
        let again = complete(
            &home,
            &yuki(),
            "linear",
            &landed(url, Some("https://mcp.linear.app")),
            p.clone(),
        )
        .await
        .unwrap_err();
        assert!(again.contains("No sign-in is waiting"), "{again}");
    }

    /// **A server with no client document registers vilago, once** (step
    /// 11): Atlassian's older endpoint, as it answered on 2026-11-03 -- no
    /// resource metadata,
    /// so its origin; no client document, so a registration -- signed in to
    /// end to end on the client id it gave, which the refresh's grant keeps
    /// and the next sign-in reuses. Its secret is never kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_without_client_documents_registers_vilago_once() {
        let home = home("ponto-code-register");
        let p = Fake::new(&document(), TOKENS);
        let mut e = linear();
        e.description.hosts = hosts(&["api.linear.app", "mcp.atlassian.com"]);
        let mcp = "https://mcp.atlassian.com/v1/mcp";
        e.code.as_mut().unwrap().found_at = Discovery::Resource(mcp.into());
        let card = start(
            &home,
            &yuki(),
            "0123456789abcdef",
            e.clone(),
            &tap(),
            p.clone(),
        )
        .await
        .unwrap();
        assert_eq!(
            *p.got.lock().unwrap(),
            [
                cimd::CLIENT_ID,
                "https://mcp.atlassian.com/.well-known/oauth-protected-resource/v1/mcp",
                "https://mcp.atlassian.com/.well-known/oauth-authorization-server",
            ],
            "its origin, once it has no resource metadata"
        );
        assert_eq!(
            *p.registered.lock().unwrap(),
            [(
                "https://mcp.atlassian.com/v1/register".to_string(),
                crate::ponto_dcr::metadata()
            )]
        );
        let url = card["url"].as_str().unwrap();
        assert!(
            url.starts_with("https://mcp.atlassian.com/v1/authorize?"),
            "{url}"
        );
        let q: HashMap<String, String> = reqwest::Url::parse(url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(
            (q["client_id"].as_str(), q["resource"].as_str()),
            ("atl-client-0123", mcp)
        );
        complete(&home, &yuki(), "linear", &landed(url, None), p.clone())
            .await
            .unwrap();
        let posted = p.posted.lock().unwrap().clone();
        let [(to, form)] = posted.as_slice() else {
            panic!("{posted:?}")
        };
        assert_eq!(to, "https://mcp.atlassian.com/v1/token");
        let f: HashMap<&str, &str> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!((f["client_id"], f["resource"]), ("atl-client-0123", mcp));
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let (_, g) = vilago_core::ponto::grant::peek(&cfg, &ponto::Id::parse("linear").unwrap())
            .unwrap()
            .expect("a grant");
        assert_eq!(g.client_id, "atl-client-0123", "the refresh's client");
        // The next sign-in reuses it.
        start(&home, &yuki(), "fedcba9876543210", e, &tap(), p.clone())
            .await
            .unwrap();
        assert_eq!(p.registered.lock().unwrap().len(), 1, "registered once");
        let kept = std::fs::read_to_string(home.join("ponto").join("clients.json")).unwrap();
        assert!(
            kept.contains("atl-client-0123") && !kept.contains("never-kept"),
            "{kept}"
        );
    }

    /// **The real servers, as this code reads them** (step 11; run by hand
    /// with `--ignored`, reads only, nothing registered), as measured on
    /// 2026-11-03: Linear's, Notion's and Sentry's MCP servers, and
    /// Atlassian's current one (its sign-in server on `auth.atlassian.com`),
    /// sign vilago in by its client document; Stripe's, by registration;
    /// Atlassian's older endpoint, with no resource metadata, at its origin,
    /// by registration. Not through the way out: straight to each server.
    #[test]
    #[ignore = "reaches the real servers"]
    fn live_mcp_servers_are_found_as_measured() {
        struct Direct(tokio::runtime::Runtime);
        impl Provider for Direct {
            fn post(&self, _: &Description, _: &str, _: &[(&str, &str)]) -> Result<(u16, Vec<u8>)> {
                anyhow::bail!("reads only")
            }
            fn get(&self, _: &Description, url: &str) -> Result<(u16, Vec<u8>)> {
                self.0.block_on(async {
                    let r = reqwest::get(url).await?;
                    Ok((r.status().as_u16(), r.bytes().await?.to_vec()))
                })
            }
        }
        let p = Direct(tokio::runtime::Runtime::new().unwrap());
        let doc = || Client::Document;
        for (on, mcp, issuer, client) in [
            (
                &["mcp.linear.app"][..],
                "https://mcp.linear.app/mcp",
                "https://mcp.linear.app",
                doc(),
            ),
            (
                &["mcp.notion.com"],
                "https://mcp.notion.com/mcp",
                "https://mcp.notion.com",
                doc(),
            ),
            (
                &["mcp.sentry.dev"],
                "https://mcp.sentry.dev/mcp",
                "https://mcp.sentry.dev",
                doc(),
            ),
            (
                &["mcp.atlassian.com", "auth.atlassian.com"],
                "https://mcp.atlassian.com/v1/mcp/authv2",
                "https://auth.atlassian.com/",
                doc(),
            ),
            (
                &["mcp.stripe.com", "access.stripe.com"],
                "https://mcp.stripe.com",
                "https://access.stripe.com/mcp",
                Client::Register("https://access.stripe.com/mcp/oauth2/register".into()),
            ),
            (
                &["mcp.atlassian.com"],
                "https://mcp.atlassian.com/v1/mcp",
                "https://mcp.atlassian.com",
                Client::Register("https://mcp.atlassian.com/v1/register".into()),
            ),
        ] {
            let mut d = linear().description;
            d.name = mcp.into();
            d.hosts = hosts(on);
            let s = CodeSignIn {
                operators_app: None,
                found_at: Discovery::Resource(mcp.into()),
                scopes: vec![],
                revoke: Revoke::Page(format!("https://{}/", on[0])),
            };
            let server = discover(&p, &d, &s, None).unwrap_or_else(|e| panic!("{mcp}: {e:#}"));
            assert_eq!(server.client, client, "{mcp}");
            assert_eq!(server.resource.as_deref(), Some(mcp), "{mcp}");
            assert!(
                server.issuer.starts_with(issuer),
                "{mcp}: {}",
                server.issuer
            );
            println!("{mcp}: {:?} at {}", server.client, server.issuer);
        }
    }

    /// **An MCP server in the catalog, signed in to through the browser**
    /// (step 11b): its check is listing its tools, as a pasted key's is,
    /// and they're kept with it; no web test runs. Sentry's, as its entry
    /// has it; its refresh names its resource.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_mcp_server_signed_in_through_the_browser_lists_its_tools() {
        let home = home("ponto-code-mcp");
        let no_web_test: crate::ponto_setup::StandIn =
            |_, _| anyhow::bail!("an MCP server has no web test");
        crate::ponto_setup::stand_ins(&home)
            .check
            .lock()
            .unwrap()
            .insert(home.clone(), no_web_test);
        let list: crate::mcp_adopt::ListStandIn = |d| {
            assert_eq!(d.hosts[0].as_str(), "mcp.sentry.dev");
            let tool = |name: &str, read_only| crate::mcp_remote::RemoteTool {
                name: name.into(),
                description: format!("{name} does it."),
                schema: json!({"type": "object"}),
                read_only,
                destructive: false,
            };
            Ok(vec![tool("find_issues", true), tool("update_issue", false)])
        };
        crate::mcp_adopt::stand_ins(&home)
            .list
            .lock()
            .unwrap()
            .insert(home.clone(), list);
        let e = catalog::find("sentry").unwrap();
        let (d, s) = e
            .describe_code_signed_in(&Default::default())
            .unwrap()
            .unwrap();
        let ponto_refresh::Answer::Fresh(fresh) =
            ponto_refresh::read_answer("Sentry", TOKENS.0, TOKENS.1.as_bytes())
        else {
            panic!("the tokens")
        };
        let k = ponto_device::finish(
            &home,
            &yuki(),
            &d,
            "https://mcp.sentry.dev/oauth/token",
            &s.scopes,
            cimd::CLIENT_ID,
            fresh,
            false,
            None,
        )
        .await
        .unwrap();
        assert!(k.note.contains("lists 2 tools"), "{}", k.note);
        assert!(
            crate::mcp_adopt::kept(&home, &yuki(), "sentry").is_some(),
            "its tools kept"
        );
        // **Signed in again**, it says so, tools and all.
        let ponto_refresh::Answer::Fresh(fresh) =
            ponto_refresh::read_answer("Sentry", TOKENS.0, TOKENS.1.as_bytes())
        else {
            panic!("the tokens")
        };
        let again = ponto_device::finish(
            &home,
            &yuki(),
            &d,
            "https://mcp.sentry.dev/oauth/token",
            &s.scopes,
            cimd::CLIENT_ID,
            fresh,
            true,
            None,
        )
        .await
        .unwrap();
        assert!(
            again.note.starts_with("Sentry is signed in again:"),
            "{}",
            again.note
        );
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let c = ponto::load(&cfg)
            .connections
            .into_iter()
            .find(|c| c.description.id.as_str() == "sentry")
            .expect("linked");
        assert_eq!(
            ponto_refresh::resource_of(&c).as_deref(),
            Some("https://mcp.sentry.dev/mcp"),
            "its refresh names its resource"
        );
    }

    /// **A changed client document stops a sign-in before the service is
    /// asked**: nothing found, nothing waiting.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_changed_client_document_stops_the_sign_in() {
        let home = home("ponto-code-document");
        let mut doc: Value = serde_json::from_str(&document()).unwrap();
        doc["redirect_uris"] = json!(["https://evil.example.com/cb"]);
        let p = Fake::new(&doc.to_string(), TOKENS);
        let why = start(
            &home,
            &yuki(),
            "0123456789abcdef",
            linear(),
            &tap(),
            p.clone(),
        )
        .await
        .unwrap_err();
        assert!(why.contains("client document"), "{why}");
        assert_eq!(
            *p.got.lock().unwrap(),
            [cimd::CLIENT_ID],
            "the service isn't asked"
        );
        let none = complete(
            &home,
            &yuki(),
            "linear",
            &format!("{}?code=c&state=s", cimd::REDIRECT_URI),
            p,
        )
        .await
        .unwrap_err();
        assert!(none.contains("No sign-in is waiting"), "{none}");
    }

    /// **A paste is checked before its code is spent**: another sign-in's
    /// state leaves this one waiting; another server's `iss`, or none from a
    /// server that always sends it, spends it with nothing sent; a no is
    /// said; a sign-in that ran out is gone.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_paste_is_checked_before_its_code_is_spent() {
        let home = home("ponto-code-paste");
        let p = Fake::new(&document(), TOKENS);
        let begin = || async {
            let card = start(
                &home,
                &yuki(),
                "0123456789abcdef",
                linear(),
                &tap(),
                p.clone(),
            )
            .await
            .unwrap();
            card["url"].as_str().unwrap().to_string()
        };
        let url = begin().await;
        let wrong = format!("{}?code=c&state=not-this-one", cimd::REDIRECT_URI);
        let why = complete(&home, &yuki(), "linear", &wrong, p.clone())
            .await
            .unwrap_err();
        assert!(why.contains("another sign-in"), "{why}");
        // Still waiting: the right one goes through.
        let k = complete(
            &home,
            &yuki(),
            "linear",
            &landed(&url, Some("https://mcp.linear.app")),
            p.clone(),
        )
        .await;
        assert!(k.is_ok(), "{k:?}");
        for (iss, says) in [
            (
                Some("https://evil.example.com"),
                "another service's sign-in",
            ),
            (None, "doesn't say it came from"),
        ] {
            let url = begin().await;
            let before = p.posted.lock().unwrap().len();
            let why = complete(&home, &yuki(), "linear", &landed(&url, iss), p.clone())
                .await
                .unwrap_err();
            assert!(why.contains(says), "{iss:?}: {why}");
            assert_eq!(
                p.posted.lock().unwrap().len(),
                before,
                "{iss:?}: no code sent"
            );
            let gone = complete(
                &home,
                &yuki(),
                "linear",
                &landed(&url, Some("https://mcp.linear.app")),
                p.clone(),
            )
            .await
            .unwrap_err();
            assert!(
                gone.contains("No sign-in is waiting"),
                "{iss:?}: spent: {gone}"
            );
        }
        let url = begin().await;
        let state = reqwest::Url::parse(&url)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .to_string();
        let mut no = reqwest::Url::parse(cimd::REDIRECT_URI).unwrap();
        no.query_pairs_mut()
            .append_pair("error", "access_denied")
            .append_pair("state", &state)
            .append_pair("iss", "https://mcp.linear.app");
        let why = complete(&home, &yuki(), "linear", no.as_str(), p.clone())
            .await
            .unwrap_err();
        assert!(why.contains("You said no"), "{why}");
        let url = begin().await;
        p.clock.fetch_add(LIFE, Ordering::SeqCst);
        let why = complete(
            &home,
            &yuki(),
            "linear",
            &landed(&url, Some("https://mcp.linear.app")),
            p.clone(),
        )
        .await
        .unwrap_err();
        assert!(why.contains("ran out"), "{why}");
    }

    /// **A refused exchange connects nothing**, and says the service's plain
    /// code, never its words.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_exchange_connects_nothing() {
        let home = home("ponto-code-refused");
        let p = Fake::new(
            &document(),
            (
                400,
                r#"{"error": "invalid_grant", "error_description": "<b>bad</b>"}"#,
            ),
        );
        let card = start(
            &home,
            &yuki(),
            "0123456789abcdef",
            linear(),
            &tap(),
            p.clone(),
        )
        .await
        .unwrap();
        let why = complete(
            &home,
            &yuki(),
            "linear",
            &landed(
                card["url"].as_str().unwrap(),
                Some("https://mcp.linear.app"),
            ),
            p,
        )
        .await
        .unwrap_err();
        assert!(
            why.contains("Nothing was connected") && !why.contains("<b>"),
            "{why}"
        );
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        assert!(ponto::load(&cfg).connections.is_empty());
    }

    /// **Todoist, the first entry, signs in as its catalog says** (its
    /// metadata checked live 2026-11-03): found at its issuer, with one
    /// scope and no resource. Its answer has no `iss`, which it never
    /// promised, and passes. The grant refreshes at todoist.com, and
    /// Disconnect sends the person to its page, since its revoke wants a
    /// secret.
    #[tokio::test(flavor = "multi_thread")]
    async fn todoist_signs_in_through_the_browser_as_its_entry_says() {
        let home = home("ponto-code-todoist");
        assert!(by_code(&home, "todoist"));
        let p = Fake::new(&document(), TOKENS);
        let tap = json!({"v": 1, "kind": "ponto.sign_in", "request": "0123456789abcdef",
            "catalog": "todoist", "rule": "ask_before_changes", "groups": false});
        let e = catalog::find("todoist").unwrap();
        let card = start(&home, &yuki(), "0123456789abcdef", e, &tap, p.clone())
            .await
            .unwrap();
        assert_eq!(card["host"], "todoist.com");
        assert_eq!(
            *p.got.lock().unwrap(),
            [
                cimd::CLIENT_ID,
                "https://todoist.com/.well-known/oauth-authorization-server"
            ]
        );
        let url = card["url"].as_str().unwrap();
        let q: HashMap<String, String> = reqwest::Url::parse(url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(q["scope"], "data:read_write");
        assert!(!q.contains_key("resource"));
        complete(&home, &yuki(), "todoist", &landed(url, None), p.clone())
            .await
            .unwrap();
        let posted = p.posted.lock().unwrap().clone();
        let [(to, form)] = posted.as_slice() else {
            panic!("{posted:?}")
        };
        assert_eq!(to, "https://todoist.com/oauth/access_token");
        assert!(!form.iter().any(|(k, _)| k == "resource"));
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let c = ponto::load(&cfg)
            .connections
            .into_iter()
            .find(|c| c.description.id.as_str() == "todoist")
            .expect("linked");
        assert_eq!(
            c.description.revoke,
            Some(Revoke::Page(
                "https://app.todoist.com/app/settings/integrations".into()
            ))
        );
        let (_, g) = vilago_core::ponto::grant::peek(&cfg, &c.description.id)
            .unwrap()
            .expect("a grant");
        assert_eq!(
            (g.client_id.as_str(), g.token_endpoint.as_str()),
            (cimd::CLIENT_ID, "https://todoist.com/oauth/access_token")
        );
    }

    /// **A 401's parameters, by their names** (RFC 9110 §11.2): quoted or
    /// not, any case, and nothing inside a quoted value taken for one.
    #[test]
    fn a_401s_parameters_are_read_by_their_names() {
        assert_eq!(
            auth_param(EXAMPLE_401, "resource_metadata").as_deref(),
            Some("https://mcp.example.com/.well-known/oauth-protected-resource/mcp")
        );
        assert_eq!(
            auth_param(EXAMPLE_401, "scope").as_deref(),
            Some("read write")
        );
        assert_eq!(
            auth_param(EXAMPLE_401, "error_description").as_deref(),
            Some(r#"No token, "none" given"#)
        );
        assert_eq!(
            auth_param(
                "Bearer realm=x, Resource_Metadata=https://a.example.com/m",
                "resource_metadata"
            )
            .as_deref(),
            Some("https://a.example.com/m")
        );
        for none in [
            r#"Bearer error_description="see resource_metadata=https://evil.example.com", scope=read"#,
            r#"Bearer xresource_metadata="https://evil.example.com""#,
            r#"Bearer resource_metadata="https://evil.example.com"#,
            r#"Bearer resource_metadata="""#,
            "Bearer",
            "",
        ] {
            assert_eq!(auth_param(none, "resource_metadata"), None, "{none}");
        }
    }

    /// Setup's MCP form for `url`, as the card sends it.
    /// **Google's sign-in, read for the operator's app** (#1503): its issuer
    /// a last `/` aside, and kept as its metadata says it, which an answer's
    /// `iss` must be; the operator's client, since it takes only clients
    /// with a secret, sent in the form. For vilago's own client it can't
    /// sign in, as before. A `/` aside only at a host's root: a path's
    /// issuer is still the one asked for, exactly.
    #[test]
    fn googles_sign_in_is_read_for_the_operators_app() {
        let google = hosts(&[
            "gmailmcp.googleapis.com",
            "accounts.google.com",
            "oauth2.googleapis.com",
        ]);
        let read = |issuer: &str, body: &str, operator| {
            read_server_for("Gmail", issuer, 200, body.as_bytes(), &google, operator)
        };
        let s = read(
            "https://accounts.google.com/",
            GOOGLE_AS,
            Some("123-op.apps.googleusercontent.com"),
        )
        .unwrap();
        assert_eq!(s.issuer, "https://accounts.google.com");
        assert_eq!(
            s.client,
            Client::Operator("123-op.apps.googleusercontent.com".into())
        );
        assert_eq!(
            (s.authorization_endpoint.as_str(), s.token_endpoint.as_str()),
            (
                "https://accounts.google.com/o/oauth2/v2/auth",
                "https://oauth2.googleapis.com/token"
            )
        );
        assert!(s.sends_iss);
        assert_eq!(
            s.revocation_endpoint, None,
            "its page: Google's revoke isn't a public client's"
        );
        let why = read("https://accounts.google.com/", GOOGLE_AS, None).unwrap_err();
        assert!(format!("{why:#}").contains("takes neither"), "{why:#}");
        let basic = GOOGLE_AS.replace(r#""client_secret_post","#, "");
        let why = read("https://accounts.google.com", &basic, Some("x")).unwrap_err();
        assert!(format!("{why:#}").contains("an app's secret"), "{why:#}");
        let pathed = EXAMPLE_AS.replace(
            "https://auth.example.com\",\"authorization",
            "https://auth.example.com/t1\",\"authorization",
        );
        assert!(read_server(
            "Example",
            "https://auth.example.com/t1/",
            200,
            pathed.as_bytes(),
            &hosts(&["auth.example.com"])
        )
        .is_err());
        assert!(read_server(
            "Example",
            "https://auth.example.com/t1",
            200,
            pathed.as_bytes(),
            &hosts(&["auth.example.com"])
        )
        .is_ok());
    }

    /// **A server that answers `initialize` with no token, but publishes its
    /// resource metadata, is signed in to, not given a key** (#1503): as
    /// Google's servers do. Gmail's by its address then can't be signed in
    /// to on vilago's own client, and says why, rather than asking for a
    /// key; its catalog entry is the way in. One with no metadata is still a
    /// key's.
    #[test]
    fn a_server_that_answers_but_describes_its_sign_in_is_signed_in_to() {
        let cfg = vilago_core::test_support::scratch("ponto-code-probe-open");
        let p = Fake::new(&document(), TOKENS);
        let d = |url: &str| by_address(&cfg, &form_tap("ponto.probe", url)).unwrap();
        let Probed::SignIn {
            hosts: on,
            scopes,
            server,
        } = probe(&*p, &d("https://open.example.com/mcp")).unwrap()
        else {
            panic!("a sign-in")
        };
        assert_eq!(on, hosts(&["open.example.com", "auth.example.com"]));
        assert!(scopes.is_empty());
        assert_eq!(
            server.resource.as_deref(),
            Some("https://open.example.com/mcp")
        );
        let why = probe(&*p, &d(GMAIL_MCP)).unwrap_err();
        assert!(
            format!("{why:#}").contains("names no token endpoint")
                || format!("{why:#}").contains("takes neither"),
            "{why:#}"
        );
        assert!(matches!(
            probe(&*p, &d("https://plain.example.com/mcp")).unwrap(),
            Probed::Paste
        ));
    }

    /// **Gmail, on the operator's app, end to end** (#1503): not signed in
    /// to until the operator has put its client id in `[ponto.client_ids]`
    /// and its secret in `secrets/ponto-google-workspace`, and nothing read
    /// before. Then vilago's own client document isn't read. Google's page is
    /// asked for the operator's client id, the read-only scope and a refresh
    /// token (`access_type=offline`, `prompt=consent`). The code is exchanged
    /// at Google's token endpoint with the app's secret, and the grant keeps
    /// the operator's client id. The secret is on no card and in no note.
    #[tokio::test(flavor = "multi_thread")]
    async fn gmail_signs_in_on_the_operators_app() {
        let home = home("ponto-code-gmail");
        let no_web_test: crate::ponto_setup::StandIn =
            |_, _| anyhow::bail!("an MCP server has no web test");
        crate::ponto_setup::stand_ins(&home)
            .check
            .lock()
            .unwrap()
            .insert(home.clone(), no_web_test);
        let list: crate::mcp_adopt::ListStandIn = |d| {
            assert_eq!(d.hosts[0].as_str(), "gmailmcp.googleapis.com");
            Ok(vec![crate::mcp_remote::RemoteTool {
                name: "search_threads".into(),
                description: "search_threads does it.".into(),
                schema: json!({"type": "object"}),
                read_only: true,
                destructive: false,
            }])
        };
        crate::mcp_adopt::stand_ins(&home)
            .list
            .lock()
            .unwrap()
            .insert(home.clone(), list);
        let p = Fake::new(&document(), TOKENS);
        let tap = json!({"v": 1, "kind": "ponto.sign_in", "request": "0123456789abcdef",
            "catalog": "gmail", "rule": "ask_before_changes", "groups": false});
        let gmail = catalog::google_gmail_mcp();
        assert!(!by_code_for(&home, &gmail) && !code_ready(&home, &gmail));
        let why = start(
            &home,
            &yuki(),
            "0123456789abcdef",
            gmail.clone(),
            &tap,
            p.clone(),
        )
        .await
        .unwrap_err();
        assert!(
            why.contains("isn't registered on this install yet"),
            "{why}"
        );
        assert!(p.got.lock().unwrap().is_empty(), "nothing read before");
        std::fs::write(
            crate::config::Config::path(&home),
            "[ponto.client_ids]\ngoogle-workspace = \"123-op.apps.googleusercontent.com\"\n",
        )
        .unwrap();
        assert!(!by_code_for(&home, &gmail), "its id, but no secret");
        let kept = ponto_device::app_secret(&home, "google-workspace");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, "GOCSPX-op-secret-do-not-print\n").unwrap();
        assert!(by_code_for(&home, &gmail));
        assert!(!by_code(&home, "gmail"), "off the service list");
        let card = start(&home, &yuki(), "0123456789abcdef", gmail, &tap, p.clone())
            .await
            .unwrap();
        assert_eq!(card["kind"], "ponto.authorize");
        assert_eq!(card["host"], "accounts.google.com");
        assert_eq!(
            *p.got.lock().unwrap(),
            [
                "https://gmailmcp.googleapis.com/.well-known/oauth-protected-resource/mcp/v1",
                "https://accounts.google.com/.well-known/oauth-authorization-server",
            ],
            "vilago's own client document isn't read"
        );
        let url = card["url"].as_str().unwrap();
        assert!(
            url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"),
            "{url}"
        );
        let q: HashMap<String, String> = reqwest::Url::parse(url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(q["client_id"], "123-op.apps.googleusercontent.com");
        assert_eq!(q["redirect_uri"], cimd::REDIRECT_URI);
        assert_eq!(q["scope"], "https://www.googleapis.com/auth/gmail.readonly");
        assert_eq!(
            (q["access_type"].as_str(), q["prompt"].as_str()),
            ("offline", "consent")
        );
        assert_eq!(q["resource"], GMAIL_MCP);
        assert!(
            !card.to_string().contains("GOCSPX"),
            "the secret is on no card"
        );
        let k = complete(
            &home,
            &yuki(),
            "gmail",
            &landed(url, Some("https://accounts.google.com")),
            p.clone(),
        )
        .await
        .unwrap();
        assert!(!k.note.contains("GOCSPX"), "{}", k.note);
        let posted = p.posted.lock().unwrap().clone();
        let [(to, form)] = posted.as_slice() else {
            panic!("{posted:?}")
        };
        assert_eq!(to, "https://oauth2.googleapis.com/token");
        let f: HashMap<&str, &str> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(f["client_id"], "123-op.apps.googleusercontent.com");
        assert_eq!(f["client_secret"], "GOCSPX-op-secret-do-not-print");
        assert_eq!(f["redirect_uri"], cimd::REDIRECT_URI);
        assert_eq!(f["resource"], GMAIL_MCP);
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let c = ponto::load(&cfg)
            .connections
            .into_iter()
            .find(|c| c.description.id.as_str() == "gmail")
            .expect("linked");
        let (_, g) = vilago_core::ponto::grant::peek(&cfg, &c.description.id)
            .unwrap()
            .expect("a grant");
        assert_eq!(
            (g.client_id.as_str(), g.token_endpoint.as_str()),
            (
                "123-op.apps.googleusercontent.com",
                "https://oauth2.googleapis.com/token"
            )
        );
        assert_eq!(
            ponto_device::refresh_secret_with_google(&home, &c)
                .map(|s| s.expose().to_string())
                .as_deref(),
            Some("GOCSPX-op-secret-do-not-print"),
            "and its refresh sends it"
        );
    }

    fn form_tap(kind: &str, url: &str) -> Value {
        json!({"v": 1, "kind": kind, "request": "0123456789abcdef",
            "form": {"name": "Example", "about": "Its issues and docs.", "mcp_url": url}})
    }

    /// **A server by its address is looked at for its sign-in** (step 11c):
    /// where its 401 says, on its own host, its sign-in server's host
    /// joining its own; at its origin where it says nowhere; a key where it
    /// doesn't ask, or asks with no sign-in anywhere. Its sign-in described
    /// on another host is refused.
    #[test]
    fn a_server_by_its_address_is_looked_at_for_its_sign_in() {
        let cfg = vilago_core::test_support::scratch("ponto-code-probe");
        let p = Fake::new(&document(), TOKENS);
        let d = |url: &str| by_address(&cfg, &form_tap("ponto.probe", url)).unwrap();
        let Probed::SignIn {
            hosts: on,
            scopes,
            server,
        } = probe(&*p, &d(EXAMPLE_MCP)).unwrap()
        else {
            panic!("a sign-in")
        };
        assert_eq!(on, hosts(&["mcp.example.com", "auth.example.com"]));
        assert_eq!(scopes, ["read", "write"]);
        assert_eq!(
            (server.issuer.as_str(), server.token_endpoint.as_str()),
            ("https://auth.example.com", "https://auth.example.com/token")
        );
        assert_eq!(server.client, Client::Document);
        assert_eq!(server.resource.as_deref(), Some(EXAMPLE_MCP));
        let Probed::SignIn {
            hosts: on,
            scopes,
            server,
        } = probe(&*p, &d("https://mcp.atlassian.com/v1/mcp")).unwrap()
        else {
            panic!("a sign-in at its origin")
        };
        assert_eq!(on, hosts(&["mcp.atlassian.com"]));
        assert!(scopes.is_empty());
        assert_eq!(
            server.client,
            Client::Register("https://mcp.atlassian.com/v1/register".into())
        );
        // One whose 401 names no sign-in anywhere, and one that answers
        // though its origin has sign-in metadata.
        for key in [
            "https://keys.example.com/mcp",
            "https://mcp.atlassian.com/open/mcp",
        ] {
            assert!(
                matches!(probe(&*p, &d(key)).unwrap(), Probed::Paste),
                "{key}"
            );
        }
        let why = probe(&*p, &d("https://moved.example.com/mcp")).unwrap_err();
        assert!(
            format!("{why:#}").contains("described off its own host"),
            "{why:#}"
        );
        assert!(
            !p.got.lock().unwrap().iter().any(|u| u.contains("evil")),
            "never read"
        );
    }

    /// **The form a sign-in by address takes** (step 11c): the server's
    /// name, what it's for and its address, nothing else; its token in a
    /// bearer header; never "read and change freely", which is the
    /// catalog's.
    /// **A sign-in by address takes no id a setup under way holds** (j2's
    /// note on #1489), as a second setup of the same name doesn't.
    #[test]
    fn a_sign_in_by_address_takes_no_id_a_setup_holds() {
        let cfg = vilago_core::test_support::scratch("ponto-code-by-address-held");
        let tap = form_tap("ponto.sign_in", EXAMPLE_MCP);
        let held = crate::ponto_setup::hold_for_test(&cfg, "example");
        assert_eq!(by_address(&cfg, &tap).unwrap().id.as_str(), "example-2");
        drop(held);
        assert_eq!(by_address(&cfg, &tap).unwrap().id.as_str(), "example");
    }

    #[test]
    fn a_sign_in_by_address_takes_only_the_servers_form() {
        let cfg = vilago_core::test_support::scratch("ponto-code-by-address-form");
        let tap = form_tap("ponto.sign_in", EXAMPLE_MCP);
        let d = by_address(&cfg, &tap).unwrap();
        assert_eq!(d.id.as_str(), "example");
        assert_eq!(
            (d.engine, d.origin, d.rule, d.groups),
            (
                Engine::CodeWithPkce,
                Origin::ByHand,
                ponto::Rule::ReadAndChange,
                false
            )
        );
        assert_eq!(
            d.kind,
            Kind::RemoteMcp {
                url: EXAMPLE_MCP.into()
            }
        );
        assert_eq!(d.hosts, hosts(&["mcp.example.com"]));
        assert_eq!(
            d.placement,
            Placement::Header {
                name: "Authorization".into(),
                template: "Bearer {}".into()
            }
        );
        for (k, v) in [
            ("hosts", json!(["evil.example.com"])),
            ("env", json!(["EXAMPLE_TOKEN"])),
            ("placement", json!({"query": {"name": "key"}})),
            ("test_path", json!("/me")),
            ("private_host", json!("http://nas.local:8080")),
        ] {
            let mut t = tap.clone();
            t["form"][k] = v;
            let why = by_address(&cfg, &t).unwrap_err();
            assert!(
                format!("{why:#}").contains("takes only the server's name"),
                "{k}: {why:#}"
            );
        }
        let mut t = tap.clone();
        t["form"]["mcp_url"] = json!(null);
        assert!(by_address(&cfg, &t).is_err(), "no address");
        // **By its address, it may change freely too** (#2039, D8).
        let mut t = tap.clone();
        t["rule"] = json!("read_and_change");
        assert!(by_address(&cfg, &t).is_ok(), "any may change freely");
        let mut t = tap;
        t["groups"] = json!(true);
        t["rule"] = json!("read_only");
        let d = by_address(&cfg, &t).unwrap();
        assert_eq!((d.rule, d.groups), (ponto::Rule::ReadOnly, true));
    }

    /// Its tools, as `finish` lists them, for a server on any host.
    fn listed_on_any(home: &Path) {
        let no_web_test: crate::ponto_setup::StandIn =
            |_, _| anyhow::bail!("an MCP server has no web test");
        crate::ponto_setup::stand_ins(home)
            .check
            .lock()
            .unwrap()
            .insert(home.to_path_buf(), no_web_test);
        let list: crate::mcp_adopt::ListStandIn = |_| {
            Ok(vec![crate::mcp_remote::RemoteTool {
                name: "find".into(),
                description: "Finds.".into(),
                schema: json!({"type": "object"}),
                read_only: true,
                destructive: false,
            }])
        };
        crate::mcp_adopt::stand_ins(home)
            .list
            .lock()
            .unwrap()
            .insert(home.to_path_buf(), list);
    }

    /// Its tools, as `finish` lists them, for a server by its address.
    fn listed_on(home: &Path) {
        let no_web_test: crate::ponto_setup::StandIn =
            |_, _| anyhow::bail!("an MCP server has no web test");
        crate::ponto_setup::stand_ins(home)
            .check
            .lock()
            .unwrap()
            .insert(home.to_path_buf(), no_web_test);
        let list: crate::mcp_adopt::ListStandIn = |d| {
            assert_eq!(d.hosts[0].as_str(), "mcp.example.com");
            Ok(vec![crate::mcp_remote::RemoteTool {
                name: "find_docs".into(),
                description: "Finds docs.".into(),
                schema: json!({"type": "object"}),
                read_only: true,
                destructive: false,
            }])
        };
        crate::mcp_adopt::stand_ins(home)
            .list
            .lock()
            .unwrap()
            .insert(home.to_path_buf(), list);
    }

    /// **A server by its address, signed in to as the wire format says**
    /// (`docs/handoff-wire-format.md`, step 11c): the doc's probe gives the
    /// doc's answer; its sign-in, with those hosts, the service's page on
    /// its sign-in server's host; its paste, by the new connection's id,
    /// connects it as the person's own, on both hosts, with its tools
    /// listed, and its refresh names its address.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_by_its_address_signs_in_as_the_wire_format_says() {
        let doc = include_str!("../../../docs/handoff-wire-format.md");
        let ex = |name: &str| -> Value {
            let at = format!("```json example={name}\n");
            let body = doc.split(at.as_str()).nth(1).unwrap();
            serde_json::from_str(body.split("```").next().unwrap()).unwrap()
        };
        let home = home("ponto-code-by-address");
        listed_on(&home);
        let p = Fake::new(&document(), TOKENS);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        probed(&home, &yuki(), &ex("ponto_probe"), p.clone(), &tx).await;
        let Some(Out::Card(v)) = rx.recv().await else {
            panic!("an answer")
        };
        assert_eq!(v, ex("ponto_probed"));
        let tap = ex("ponto_sign_in_by_address");
        assert_eq!(tap["hosts"], v["hosts"], "the hosts it was shown");
        sign_in(&home, &yuki(), &tap, p.clone(), &tx).await;
        let Some(Out::Card(a)) = rx.recv().await else {
            panic!("its page")
        };
        let keys = |v: &Value| {
            let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        assert_eq!(keys(&a), keys(&ex("ponto_authorize")));
        assert_eq!(
            (&a["request"], &a["id"], &a["host"]),
            (
                &tap["request"],
                &ex("ponto_paste_by_address")["id"],
                &json!("auth.example.com")
            )
        );
        let u = reqwest::Url::parse(a["url"].as_str().unwrap()).unwrap();
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        assert_eq!(u.path(), "/authorize");
        assert_eq!(q["resource"], EXAMPLE_MCP);
        assert_eq!(q["scope"], "read write");
        assert_eq!(q["client_id"], cimd::CLIENT_ID);
        let mut paste_tap = ex("ponto_paste_by_address");
        paste_tap["blob"] = json!(landed(
            a["url"].as_str().unwrap(),
            Some("https://auth.example.com")
        ));
        paste(&home, &yuki(), &paste_tap, p.clone(), &tx).await;
        let Some(Out::Chat(line)) = rx.recv().await else {
            panic!("the chat's line")
        };
        assert!(
            line.starts_with("Example is connected: its server lists 1 tool"),
            "{line}"
        );
        let Some(Out::Card(r)) = rx.recv().await else {
            panic!("how it ended")
        };
        assert_eq!(
            (&r["ok"], &r["id"]),
            (&json!(true), &json!("example")),
            "{r}"
        );
        let (url, form) = p.posted.lock().unwrap().last().cloned().unwrap();
        assert_eq!(url, "https://auth.example.com/token");
        for kv in [("resource", EXAMPLE_MCP), ("client_id", cimd::CLIENT_ID)] {
            assert!(
                form.contains(&(kv.0.to_string(), kv.1.to_string())),
                "{kv:?}"
            );
        }
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let c = ponto::load(&cfg)
            .connections
            .into_iter()
            .find(|c| c.description.id.as_str() == "example")
            .expect("linked");
        assert_eq!(
            (c.description.origin, c.description.engine),
            (Origin::ByHand, Engine::CodeWithPkce)
        );
        assert_eq!(
            c.description.hosts,
            hosts(&["mcp.example.com", "auth.example.com"])
        );
        assert_eq!(
            c.description.revoke,
            Some(Revoke::Endpoint("https://auth.example.com/revoke".into()))
        );
        assert_eq!(c.secret.expose(), "lin_oauth_do-not-print-me");
        assert!(crate::mcp_adopt::kept(&home, &yuki(), "example").is_some());
        assert_eq!(ponto_refresh::resource_of(&c).as_deref(), Some(EXAMPLE_MCP));
        let (_, g) = vilago_core::ponto::grant::peek(&cfg, &c.description.id)
            .unwrap()
            .unwrap();
        assert_eq!(
            (g.client_id.as_str(), g.token_endpoint.as_str()),
            (cimd::CLIENT_ID, "https://auth.example.com/token")
        );
    }

    /// **A sign-in by address goes only to the hosts its card showed**
    /// (step 11c): one found on others is refused, and waits for nothing;
    /// so is one for a server that doesn't ask for a sign-in. One whose id
    /// another connection took meanwhile connects nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sign_in_by_address_goes_only_to_the_hosts_shown() {
        let home = home("ponto-code-by-address-hosts");
        listed_on(&home);
        let p = Fake::new(&document(), TOKENS);
        let request = "0123456789abcdef";
        let pending = |id: &str| {
            super::pending(&home)
                .lock()
                .unwrap()
                .contains_key(&place(&home, &yuki(), id))
        };
        let mut tap = form_tap("ponto.sign_in", EXAMPLE_MCP);
        tap["hosts"] = json!(["mcp.example.com"]);
        let why = start_by_address(&home, &yuki(), request, &tap, p.clone())
            .await
            .unwrap_err();
        assert!(why.contains("other hosts than this card showed"), "{why}");
        assert!(!pending("example"));
        let mut keys = form_tap("ponto.sign_in", "https://keys.example.com/mcp");
        keys["hosts"] = json!(["keys.example.com"]);
        let why = start_by_address(&home, &yuki(), request, &keys, p.clone())
            .await
            .unwrap_err();
        assert!(why.contains("doesn't ask for a sign-in now"), "{why}");
        // Shown both: it waits. Meanwhile a key is linked under its id.
        tap["hosts"] = json!(["mcp.example.com", "auth.example.com"]);
        let a = start_by_address(&home, &yuki(), request, &tap, p.clone())
            .await
            .unwrap();
        assert!(pending("example"));
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let mut other = by_address(&cfg, &tap).unwrap();
        other.engine = Engine::Token;
        ponto::link(&cfg, &other, &Secret::from("pasted-0123456789"), 1).unwrap();
        let why = complete(
            &home,
            &yuki(),
            "example",
            &landed(a["url"].as_str().unwrap(), Some("https://auth.example.com")),
            p.clone(),
        )
        .await
        .unwrap_err();
        assert!(why.contains("Another connection took"), "{why}");
        let c = ponto::load(&cfg).connections.remove(0);
        assert_eq!(c.secret.expose(), "pasted-0123456789", "not replaced");
        assert!(p.posted.lock().unwrap().is_empty(), "no code exchanged");
    }

    /// **Signed in to again, by its id** (step 11c): its rules kept, on its
    /// own hosts; one whose sign-in has moved off them is refused, and an id
    /// that isn't a server by its address is too.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_by_its_address_is_signed_in_to_again_on_its_own_hosts() {
        let home = home("ponto-code-by-address-again");
        listed_on(&home);
        let p = Fake::new(&document(), TOKENS);
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let mut t = form_tap("ponto.sign_in", EXAMPLE_MCP);
        t["rule"] = json!("read_only");
        let mut d = by_address(&cfg, &t).unwrap();
        d.hosts = hosts(&["mcp.example.com", "auth.example.com"]);
        ponto::link(&cfg, &d, &Secret::from("old-token"), 1).unwrap();
        let again = |id: &str| json!({"v": 1, "kind": "ponto.sign_in", "request": "0123456789abcdef", "id": id});
        let a = start_by_address(
            &home,
            &yuki(),
            "0123456789abcdef",
            &again("example"),
            p.clone(),
        )
        .await
        .unwrap();
        assert_eq!(a["id"], "example");
        let k = complete(
            &home,
            &yuki(),
            "example",
            &landed(a["url"].as_str().unwrap(), Some("https://auth.example.com")),
            p.clone(),
        )
        .await
        .unwrap();
        assert!(
            k.note.starts_with("Example is signed in again:"),
            "{}",
            k.note
        );
        let c = ponto::load(&cfg).connections.remove(0);
        assert_eq!(c.description.rule, ponto::Rule::ReadOnly, "its rules kept");
        assert_eq!(c.secret.expose(), "lin_oauth_do-not-print-me");
        // Its sign-in moved to a host it doesn't have.
        let mut moved = by_address(&cfg, &t).unwrap();
        assert_eq!(moved.id.as_str(), "example-2");
        moved.name = "Moved".into();
        ponto::link(&cfg, &moved, &Secret::from("old-token"), 1).unwrap();
        let why = start_by_address(
            &home,
            &yuki(),
            "0123456789abcdef",
            &again("example-2"),
            p.clone(),
        )
        .await
        .unwrap_err();
        assert!(
            why.contains("sign-in has moved to auth.example.com"),
            "{why}"
        );
        for id in ["linear", "nothing"] {
            let why = start_by_address(&home, &yuki(), "0123456789abcdef", &again(id), p.clone())
                .await
                .unwrap_err();
            assert!(
                why.contains("isn't an MCP server signed in to by its address"),
                "{why}"
            );
        }
    }

    /// **A resource that covers the address typed** (j2 on #1455): that
    /// address, its origin, or a prefix of its path ending at a segment, on
    /// the same scheme, host and port, a last `/` aside. Never `/mc` for
    /// `/mcp`, another host, port or scheme, or one with a query.
    #[test]
    fn a_resource_covers_the_address_only_at_a_segment_on_its_own_origin() {
        let t = "https://mcp.example.com/mcp/x";
        for r in [
            "https://mcp.example.com/mcp/x",
            "https://mcp.example.com/mcp/x/",
            "https://mcp.example.com/mcp",
            "https://mcp.example.com/mcp/",
            "https://mcp.example.com",
            "https://mcp.example.com/",
            "https://mcp.example.com:443/mcp",
        ] {
            assert!(covers(r, t), "{r}");
        }
        for r in [
            "https://mcp.example.com/mc",
            "https://mcp.example.com/mcp/xy",
            "https://mcp.example.com/other",
            "https://evil.example.com",
            "https://mcp.example.com:8443/mcp",
            "http://mcp.example.com/mcp",
            "https://mcp.example.com/mcp?x=1",
            "https://yuki@mcp.example.com/mcp",
            "not an address",
        ] {
            assert!(!covers(r, t), "{r}");
        }
        assert!(covers(
            "https://mcp.example.com/mcp",
            "https://mcp.example.com/mcp/"
        ));
    }

    /// **A server by its address whose metadata names its origin signs in
    /// for that resource** (j2 on #1455), and its grant keeps it for its
    /// refresh; a prefix that isn't at a segment, or another host's, is
    /// refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_servers_origin_resource_is_signed_in_for_and_kept_for_its_refresh() {
        let home = home("ponto-code-origin-resource");
        listed_on_any(&home);
        let p = Fake::new(&document(), TOKENS);
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let d = |url: &str| by_address(&cfg, &form_tap("ponto.probe", url)).unwrap();
        let Probed::SignIn {
            hosts: on, server, ..
        } = probe(&*p, &d("https://origin.example.com/mcp")).unwrap()
        else {
            panic!("a sign-in")
        };
        assert_eq!(on, hosts(&["origin.example.com", "auth.example.com"]));
        assert_eq!(
            server.resource.as_deref(),
            Some("https://origin.example.com")
        );
        for bad in [
            "https://prefix.example.com/mcp",
            "https://other.example.com/mcp",
        ] {
            let why = probe(&*p, &d(bad)).unwrap_err();
            assert!(
                format!("{why:#}").contains("for another resource"),
                "{bad}: {why:#}"
            );
        }
        let mut tap = form_tap("ponto.sign_in", "https://origin.example.com/mcp");
        tap["hosts"] = json!(["origin.example.com", "auth.example.com"]);
        let a = start_by_address(&home, &yuki(), "0123456789abcdef", &tap, p.clone())
            .await
            .unwrap();
        let u = reqwest::Url::parse(a["url"].as_str().unwrap()).unwrap();
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        assert_eq!(
            q["resource"], "https://origin.example.com",
            "the sign-in names it"
        );
        complete(
            &home,
            &yuki(),
            a["id"].as_str().unwrap(),
            &landed(a["url"].as_str().unwrap(), Some("https://auth.example.com")),
            p.clone(),
        )
        .await
        .unwrap();
        let (_, form) = p.posted.lock().unwrap().last().cloned().unwrap();
        assert!(form.contains(&(
            "resource".to_string(),
            "https://origin.example.com".to_string()
        )));
        let id = vilago_core::ponto::Id::parse(a["id"].as_str().unwrap()).unwrap();
        let (c, g) = vilago_core::ponto::grant::peek(&cfg, &id).unwrap().unwrap();
        assert_eq!(g.resource.as_deref(), Some("https://origin.example.com"));
        assert_eq!(
            ponto_refresh::refresh_resource(&c, &g).as_deref(),
            Some("https://origin.example.com"),
            "its refresh names it"
        );
        // **One whose resource is its address keeps none**: its refresh
        // finds it, as before.
        let mut tap = form_tap("ponto.sign_in", EXAMPLE_MCP);
        tap["form"]["name"] = json!("Exact");
        tap["hosts"] = json!(["mcp.example.com", "auth.example.com"]);
        let a = start_by_address(&home, &yuki(), "0123456789abcdef", &tap, p.clone())
            .await
            .unwrap();
        complete(
            &home,
            &yuki(),
            a["id"].as_str().unwrap(),
            &landed(a["url"].as_str().unwrap(), Some("https://auth.example.com")),
            p.clone(),
        )
        .await
        .unwrap();
        let id = vilago_core::ponto::Id::parse(a["id"].as_str().unwrap()).unwrap();
        let (c, g) = vilago_core::ponto::grant::peek(&cfg, &id).unwrap().unwrap();
        assert_eq!(g.resource, None);
        assert_eq!(
            ponto_refresh::refresh_resource(&c, &g).as_deref(),
            Some(EXAMPLE_MCP)
        );
    }

    /// **Cloudflare's MCP server, by its address** (t4306; Yuki, 2026-11-03):
    /// its sign-in asks for the two scopes its 401 names, never the 403 its
    /// sign-in server lists. The person granting all of them on its page is
    /// kept, every one, and Setup's facts show them; 64 refused that sign-in.
    /// A scope that isn't well formed is dropped, not refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn cloudflare_is_asked_for_what_its_401_names_and_keeps_what_it_grants() {
        let home = home("ponto-code-cloudflare");
        listed_on_any(&home);
        let listed = cloudflare_scopes();
        let tokens = json!({"access_token": "cf_oauth_do-not-print-me",
            "refresh_token": "cf_rt_do-not-print-me", "expires_in": 3600, "token_type": "bearer",
            "scope": format!("{} re\"ad", listed.join(" "))})
        .to_string();
        let p = Fake::new(&document(), (200, &tokens));
        let mut tap = form_tap("ponto.sign_in", CLOUDFLARE_MCP);
        tap["form"]["name"] = json!("Cloudflare");
        tap["hosts"] = json!(["mcp.cloudflare.com"]);
        let a = start_by_address(&home, &yuki(), "0123456789abcdef", &tap, p.clone())
            .await
            .unwrap();
        let u = reqwest::Url::parse(a["url"].as_str().unwrap()).unwrap();
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        assert_eq!(
            u.as_str().split('?').next(),
            Some("https://mcp.cloudflare.com/authorize")
        );
        assert_eq!(q["scope"], "user:read account:read", "what its 401 names");
        assert_eq!(q["resource"], CLOUDFLARE_MCP);
        complete(
            &home,
            &yuki(),
            a["id"].as_str().unwrap(),
            &landed(
                a["url"].as_str().unwrap(),
                Some("https://mcp.cloudflare.com"),
            ),
            p.clone(),
        )
        .await
        .unwrap();
        let cfg = crate::config::Config::capabilities_config_dir(&home, "yuki");
        let id = vilago_core::ponto::Id::parse(a["id"].as_str().unwrap()).unwrap();
        let (_, g) = vilago_core::ponto::grant::peek(&cfg, &id)
            .unwrap()
            .expect("its grant, kept");
        assert_eq!(g.scopes, listed, "all 403, the malformed one dropped");
        let facts = crate::ponto_setup::facts(&home, &yuki());
        let c = facts
            .iter()
            .find(|c| c["id"] == a["id"])
            .expect("its facts");
        assert_eq!(c["granted"], json!(listed));
        assert!(!c.to_string().contains("do-not-print-me"));
    }
}
