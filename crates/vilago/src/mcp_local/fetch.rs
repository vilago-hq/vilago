//! **What the harness fetches for a local server, through the way out**
//! (Ponto steps 10b4b, 10b5 and 10c1): an MCPB bundle, what a registry
//! says of a package's newest version, and what the MCP registry has. Each hop goes on a grant of its own that
//! reaches that one host on 443, reading, with no key, taken back at the
//! next hop or the end; only to an `https://` address on a public host.
//! A test answers in its place (`StandIns::fetch`, on its install).

use anyhow::{bail, Context as _, Result};
use std::io::{Read as _, Write as _};
use std::path::Path;
use vilago_core::ponto::Host;
use vilago_core::HumanId;
use vilago_proxy::{Call, CallMode, Grant, HostPort, Secret};

/// The most redirects an address may take.
pub(super) const HOPS: usize = 5;

/// **One answer to a GET**: its status, where a redirect points, and its
/// body.
pub(super) struct Got {
    pub(super) status: u16,
    pub(super) location: Option<String>,
    pub(super) body: Box<dyn std::io::Read>,
}

/// **What fetches a bundle**: the way out, or a test's stand-in.
pub(super) trait Get {
    fn get(&mut self, url: &str, host: &Host) -> Result<Got>;
}

/// **The way out, a grant for each host**: reaching it alone, on 443,
/// reading, with no key, held until the next hop or the end, and named
/// `<what>.<person>.<connection>.<nonce>`.
struct WayOut<'a> {
    what: &'static str,
    home: &'a Path,
    person: &'a HumanId,
    id: &'a str,
    lease: Option<crate::proxy::CallLease>,
}

impl Get for WayOut<'_> {
    fn get(&mut self, url: &str, host: &Host) -> Result<Got> {
        // The last hop's grant taken back first.
        self.lease = None;
        let (addr, trust) = crate::proxy::way_out(self.home)
            .context("it's fetched through the way out, which isn't running")?;
        let turn = format!(
            "{}.{}.{}.{}",
            self.what,
            self.person.0,
            self.id,
            &crate::proxy::random_hex()[..12]
        );
        let secret = Secret::new(crate::proxy::random_hex());
        self.lease = Some(crate::proxy::grant_call(
            self.home,
            Grant {
                turn: turn.clone(),
                secret: secret.clone(),
                entries: vec![],
                allowed: vec![],
                pasted: Vec::new(),
                call: Some(Call {
                    mode: CallMode::Reads,
                    reach: vec![HostPort {
                        host: host.to_string(),
                        port: 443,
                    }],
                    any_host: false,
                }),
            },
        )?);
        let ca = std::fs::read(crate::proxy::ca_file(&trust)).context("the way out's CA")?;
        let client = reqwest::blocking::Client::builder()
            .proxy(
                reqwest::Proxy::all(format!("http://{addr}"))
                    .context("the way out")?
                    .basic_auth(&turn, secret.expose()),
            )
            .tls_built_in_root_certs(false)
            .add_root_certificate(reqwest::Certificate::from_pem(&ca).context("the way out's CA")?)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(super::confined::STEP_WITHIN)
            .build()
            .context("a client")?;
        let resp = client
            .get(url)
            .header("user-agent", "vilago")
            .send()
            .map_err(|e| anyhow::Error::from(e).context(format!("fetching it from {host}")))?;
        if resp
            .headers()
            .get("x-vilago-proxy")
            .is_some_and(|v| v == "refused")
        {
            let words = resp.text().unwrap_or_default();
            bail!(
                "the way out refused it: {}",
                words.trim().trim_start_matches("vilago proxy: ")
            );
        }
        Ok(Got {
            status: resp.status().as_u16(),
            location: resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string),
            body: Box::new(resp),
        })
    }
}

/// **What fetches for `home`**: the way out, its grants named for `what`,
/// `install` or `look`; or a test's stand-in.
pub(super) fn getter<'a>(
    what: &'static str,
    home: &'a Path,
    person: &'a HumanId,
    id: &'a str,
) -> Box<dyn Get + 'a> {
    #[cfg(test)]
    if let Some(answers) = crate::mcp_local::stand_ins(home)
        .fetch
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .cloned()
    {
        return Box::new(StandIn(answers));
    }
    Box::new(WayOut {
        what,
        home,
        person,
        id,
        lease: None,
    })
}

/// **A test's answers, by home**: each address's status, redirect and
/// body.
#[cfg(test)]
pub(crate) type Answers = Vec<(String, u16, Option<String>, Vec<u8>)>;

#[cfg(test)]
pub(super) struct StandIn(pub(super) Answers);

#[cfg(test)]
impl Get for StandIn {
    fn get(&mut self, url: &str, _: &Host) -> Result<Got> {
        let (_, status, location, body) = self
            .0
            .iter()
            .find(|(u, ..)| u == url)
            .cloned()
            .with_context(|| format!("the stand-in wasn't asked for {url}"))?;
        Ok(Got {
            status,
            location,
            body: Box::new(std::io::Cursor::new(body)),
        })
    }
}

/// **The host an address it's fetched from is on**: https, on 443, a name
/// a public host has, and no user.
pub(super) fn host_of(url: &reqwest::Url) -> Result<Host> {
    let host = url.host_str().unwrap_or("");
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("{url} isn't an https:// address on a public host");
    }
    Host::parse(host).with_context(|| format!("{url} isn't an https:// address on a public host"))
}

/// **The file at `url`, written to `to`**, following at most [`HOPS`]
/// redirects, at most `max` bytes (`mcpb::BUNDLE_MAX` for a bundle), and
/// only if its SHA-256 is `sha`. Nothing reads it before that.
pub(super) fn fetched(get: &mut dyn Get, url: &str, sha: &str, to: &Path, max: u64) -> Result<()> {
    use sha2::{Digest as _, Sha256};
    let mut at = reqwest::Url::parse(url).with_context(|| format!("{url} isn't an address"))?;
    for _ in 0..=HOPS {
        let host = host_of(&at)?;
        let got = get.get(at.as_str(), &host)?;
        match got.status {
            200 => {
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(to)
                    .with_context(|| format!("writing {}", to.display()))?;
                let (mut h, mut n, mut buf) = (Sha256::new(), 0u64, vec![0u8; 1 << 16]);
                let mut body = got.body.take(max + 1);
                loop {
                    let k = body
                        .read(&mut buf)
                        .with_context(|| format!("reading its bundle from {host}"))?;
                    if k == 0 {
                        break;
                    }
                    n += k as u64;
                    if n > max {
                        bail!("its bundle is bigger than the {max} bytes one may be");
                    }
                    h.update(&buf[..k]);
                    f.write_all(&buf[..k])?;
                }
                let got: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
                if got != sha {
                    bail!(
                        "its bundle's SHA-256 is {got}, not {sha}, the one given for it: it isn't \
                         the bundle that was published"
                    );
                }
                return Ok(());
            }
            301 | 302 | 303 | 307 | 308 => {
                let to = got
                    .location
                    .with_context(|| format!("{host} redirected it to nowhere"))?;
                at = at
                    .join(&to)
                    .with_context(|| format!("{host} redirected it to {to:?}"))?;
            }
            s => bail!("{host} answered {s} for its bundle"),
        }
    }
    bail!("its bundle's address redirected it more than {HOPS} times")
}

/// **What a registry says, as JSON** (10b5): `url`'s answer, a 200 of at
/// most `max` bytes, following no redirect.
pub(super) fn json(get: &mut dyn Get, url: &str, max: u64) -> Result<serde_json::Value> {
    let at = reqwest::Url::parse(url).with_context(|| format!("{url} isn't an address"))?;
    let host = host_of(&at)?;
    let got = get.get(at.as_str(), &host)?;
    if got.status != 200 {
        bail!("{host} answered {}", got.status);
    }
    let mut body = Vec::new();
    got.body
        .take(max + 1)
        .read_to_end(&mut body)
        .with_context(|| format!("reading {host}'s answer"))?;
    if body.len() as u64 > max {
        bail!("{host}'s answer is bigger than the {max} bytes it may be");
    }
    serde_json::from_slice(&body).with_context(|| format!("{host}'s answer isn't JSON"))
}

#[cfg(test)]
mod tests;
