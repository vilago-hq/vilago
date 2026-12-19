//! **vilago, registered where a server takes no client document** (Ponto
//! step 11; RFC 7591, dynamic client registration). MCP's spec keeps it for
//! servers that take no client document, as Stripe's MCP server and
//! Atlassian's older endpoint (measured 2026-11-03). vilago asks to be registered as exactly what its client
//! document says: its name and address, the relay page as its one redirect,
//! codes and refreshes, and no secret. It keeps the client id the server
//! gives, one per server for the whole install, as the document is one for
//! every install.
//!
//! **A server that would give a secret, or another redirect, is refused.**
//! There's nowhere to keep a secret, and a code must only ever come back to
//! the relay page. A secret sent anyway is never kept.
//!
//! **What's kept, and how** (j2's notes on #1440): each server's client id,
//! and where the server gives them, RFC 7592's address and token for reading,
//! changing or deleting that client. That token is a secret of the
//! install's, so `<home>/ponto/clients.json` is the harness's alone, mode
//! 0600, as a connection's key is. One sign-in at a time reads, registers and
//! writes it, under its lock: two at once, at different servers, would each
//! write back what it read, and lose the other's.
//!
//! **A registration is an outward act** at someone else's service, which
//! can't be taken back without that token. So a live one, outside a
//! person's own sign-in, is run only with Yuki's yes (j2's note 2 on #1440).

use crate::cimd;
use crate::ponto_device::Provider;
use anyhow::{anyhow, ensure, Context as _, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use vilago_core::ponto::Description;
use vilago_core::Secret;

/// The most of a client id kept.
const CLIENT_ID_MAX: usize = 512;

/// **What vilago asks to be registered as**: its client document's own
/// fields, all but the id, which the server gives.
pub(crate) fn metadata() -> Value {
    json!({
        "client_name": "vilago",
        "client_uri": "https://auth.vilago.dev/",
        "redirect_uris": [cimd::REDIRECT_URI],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    })
}

/// **A registration, as kept**: its client id, and where the server gives
/// them, the address and token that read, change or delete it (RFC 7592).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Registered {
    pub(crate) client_id: String,
    pub(crate) manage: Option<(String, Secret)>,
}

/// **Read a registration's answer** (RFC 7591 §3.2.1): a client id, for a
/// public client whose one redirect is the relay page; and its management
/// address, `https://`, with its token, where both are given.
pub(crate) fn read_registered(name: &str, status: u16, body: &[u8]) -> Result<Registered> {
    ensure!(
        status == 201 || status == 200,
        "{name} didn't register vilago: it answered {status}"
    );
    let v = serde_json::from_slice::<Value>(body)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| anyhow!("{name}'s registration answer isn't JSON"))?;
    let id = v["client_id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= CLIENT_ID_MAX)
        .filter(|s| s.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or_else(|| anyhow!("{name} registered vilago without a client id it can use"))?;
    ensure!(
        matches!(
            v["token_endpoint_auth_method"].as_str(),
            None | Some("none")
        ),
        "{name} registered vilago as a client with a secret, which vilago doesn't keep"
    );
    if let Some(r) = v.get("redirect_uris").filter(|r| !r.is_null()) {
        ensure!(
            *r == json!([cimd::REDIRECT_URI]),
            "{name} registered vilago with another redirect than its sign-in page"
        );
    }
    let manage = v["registration_client_uri"]
        .as_str()
        .filter(|u| u.starts_with("https://") && u.len() <= 2048 && !u.contains(['#', ' ']))
        .zip(
            v["registration_access_token"]
                .as_str()
                .filter(|t| !t.is_empty() && t.len() <= 4096)
                .filter(|t| t.bytes().all(|b| b.is_ascii_graphic())),
        )
        .map(|(u, t)| (u.to_string(), Secret::from(t)));
    Ok(Registered {
        client_id: id.to_string(),
        manage,
    })
}

/// **Where each server's client id is kept**, for the whole install.
fn store(home: &Path) -> PathBuf {
    home.join("ponto").join("clients.json")
}

/// **vilago's client id at the server whose issuer is `issuer`**: the one
/// kept, where it was registered at `endpoint`; or else a new registration
/// there, through `p` for a sign-in to `d`, then kept with its management
/// token. All under the store's lock, so a registration at one server never
/// loses another's, and two sign-ins at one server register once. A sign-in
/// waits behind another's registration, at most the way out's timeout.
pub(crate) fn client_id(
    home: &Path,
    p: &dyn Provider,
    d: &Description,
    issuer: &str,
    endpoint: &str,
) -> Result<String> {
    let path = store(home);
    std::fs::create_dir_all(path.parent().expect("in a folder"))?;
    let locked = vilago_core::atomic::Locked::take(&path)?;
    let mut all = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if let Some(id) = all
        .get(issuer)
        .filter(|k| k["registration_endpoint"] == endpoint)
        .and_then(|k| k["client_id"].as_str())
    {
        return Ok(id.to_string());
    }
    let (status, body) = p
        .post_json(d, endpoint, &metadata())
        .map_err(|_| anyhow!("{} couldn't be reached to register vilago", d.name))?;
    let r = read_registered(&d.name, status, &body)?;
    let mut kept = json!({"client_id": r.client_id, "registration_endpoint": endpoint,
        "at": p.now()});
    if let Some((uri, token)) = &r.manage {
        kept["registration_client_uri"] = json!(uri);
        // `expose` here and nowhere else: this is where it's kept.
        kept["registration_access_token"] = json!(token.expose());
    }
    all.insert(issuer.to_string(), kept);
    locked
        .replace(
            &serde_json::to_vec_pretty(&Value::Object(all))?,
            Some(0o600),
        )
        .with_context(|| format!("keep vilago's client id at {}", d.name))?;
    println!("vilago: registered at {issuer}, for its sign-ins");
    Ok(r.client_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// **The registration asks for what the client document says** (step
    /// 11): the site's own document, all but its id, so a server that
    /// registers vilago knows it as one that reads the document does.
    #[test]
    fn a_registration_asks_for_what_the_client_document_says() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../site/auth.vilago.dev/oauth/client.json");
        let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        doc.as_object_mut().unwrap().remove("client_id");
        assert_eq!(metadata(), doc);
    }

    /// **A registration is taken only for a public client sent back to the
    /// relay page**: a client id, no secret method, no other redirect.
    #[test]
    fn a_registration_is_taken_only_for_a_public_client_on_the_relay_page() {
        let ok = |v: Value| read_registered("Atlassian", 201, v.to_string().as_bytes());
        assert_eq!(
            ok(
                json!({"client_id": "atl-0123", "redirect_uris": [cimd::REDIRECT_URI],
                "token_endpoint_auth_method": "none", "client_secret": "never-kept"})
            )
            .unwrap()
            .client_id,
            "atl-0123"
        );
        let plain = ok(json!({"client_id": "atl-0123"})).unwrap();
        assert_eq!((plain.client_id.as_str(), plain.manage), ("atl-0123", None));
        // **Its management address and token** (RFC 7592), where both are
        // given and fit: kept, so the client can be deleted.
        let uri = "https://mcp.atlassian.com/v1/register/atl-0123";
        let managed = ok(
            json!({"client_id": "atl-0123", "registration_client_uri": uri,
            "registration_access_token": "reg-0123456789"}),
        )
        .unwrap();
        assert_eq!(
            managed.manage,
            Some((uri.to_string(), Secret::from("reg-0123456789")))
        );
        for (what, extra) in [
            (
                "over http",
                json!({"registration_client_uri": "http://mcp.atlassian.com/r",
                "registration_access_token": "reg-0123"}),
            ),
            (
                "no address",
                json!({"registration_access_token": "reg-0123"}),
            ),
            ("no token", json!({"registration_client_uri": uri})),
            (
                "a token with a space",
                json!({"registration_client_uri": uri,
                "registration_access_token": "reg 0123"}),
            ),
        ] {
            let mut v = json!({"client_id": "atl-0123"});
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert_eq!(ok(v).unwrap().manage, None, "{what}");
        }
        assert!(read_registered("Atlassian", 200, br#"{"client_id":"atl-0123"}"#).is_ok());
        for (what, v) in [
            ("no id", json!({"redirect_uris": [cimd::REDIRECT_URI]})),
            ("an empty id", json!({"client_id": ""})),
            ("an id with a space", json!({"client_id": "atl 0123"})),
            (
                "a long id",
                json!({"client_id": "a".repeat(CLIENT_ID_MAX + 1)}),
            ),
            (
                "a secret",
                json!({"client_id": "atl-0123", "token_endpoint_auth_method": "client_secret_basic"}),
            ),
            (
                "another redirect",
                json!({"client_id": "atl-0123", "redirect_uris": ["https://evil.example.com/cb"]}),
            ),
            (
                "one more redirect",
                json!({"client_id": "atl-0123",
                "redirect_uris": [cimd::REDIRECT_URI, "https://evil.example.com/cb"]}),
            ),
        ] {
            assert!(ok(v).is_err(), "{what} passed");
        }
        for (status, body) in [
            (400, &br#"{"client_id":"atl-0123"}"#[..]),
            (201, b"<html>"),
            (201, b"[]"),
        ] {
            assert!(
                read_registered("Atlassian", status, body).is_err(),
                "{status}"
            );
        }
    }

    /// A server that registers clients, counting each registration.
    struct Registrar {
        answer: (u16, String),
        asked: Mutex<Vec<(String, Value)>>,
    }

    impl Provider for Registrar {
        fn post(&self, _: &Description, _: &str, _: &[(&str, &str)]) -> Result<(u16, Vec<u8>)> {
            anyhow::bail!("a form isn't a registration")
        }
        fn post_json(&self, _: &Description, url: &str, body: &Value) -> Result<(u16, Vec<u8>)> {
            self.asked.lock().unwrap().push((url.into(), body.clone()));
            Ok((self.answer.0, self.answer.1.clone().into_bytes()))
        }
        fn now(&self) -> u64 {
            1_000
        }
    }

    fn atlassian() -> Description {
        vilago_core::ponto::catalog::find("linear")
            .unwrap()
            .description
    }

    /// **Registered once per server, for the whole install** (step 11): the
    /// first sign-in registers, the next reuses it; a server registering
    /// elsewhere now is asked again; one that won't register keeps nothing;
    /// a secret sent back is never written down, and the management token is,
    /// in a file only the harness reads (j2's note 2 on #1440).
    #[test]
    fn a_server_registers_vilago_once_for_the_install() {
        let home = vilago_core::test_support::scratch("ponto-dcr-once");
        let at = "https://mcp.atlassian.com/v1/register";
        let p = Registrar {
            answer: (
                201,
                json!({"client_id": "atl-0123", "client_secret": "never-kept-0123",
                    "registration_client_uri": "https://mcp.atlassian.com/v1/register/atl-0123",
                    "registration_access_token": "reg-kept-0123"})
                .to_string(),
            ),
            asked: Mutex::new(vec![]),
        };
        let d = atlassian();
        assert_eq!(
            client_id(&home, &p, &d, "https://mcp.atlassian.com", at).unwrap(),
            "atl-0123"
        );
        assert_eq!(
            client_id(&home, &p, &d, "https://mcp.atlassian.com", at).unwrap(),
            "atl-0123"
        );
        assert_eq!(
            *p.asked.lock().unwrap(),
            [(at.to_string(), metadata())],
            "registered once"
        );
        let kept = std::fs::read_to_string(store(&home)).unwrap();
        assert!(
            kept.contains("atl-0123") && !kept.contains("never-kept"),
            "{kept}"
        );
        assert!(
            kept.contains("reg-kept-0123") && kept.contains("/v1/register/atl-0123"),
            "{kept}"
        );
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(store(&home))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the harness's alone");
        // Another endpoint for the same server registers again.
        let moved = "https://mcp.atlassian.com/v2/register";
        client_id(&home, &p, &d, "https://mcp.atlassian.com", moved).unwrap();
        assert_eq!(p.asked.lock().unwrap().len(), 2);
        // One that won't register: refused, and nothing kept for it.
        let no = Registrar {
            answer: (403, "{}".into()),
            asked: Mutex::new(vec![]),
        };
        let e = client_id(&home, &no, &d, "https://other.example.com", at).unwrap_err();
        assert!(format!("{e:#}").contains("didn't register vilago"), "{e:#}");
        assert!(!std::fs::read_to_string(store(&home))
            .unwrap()
            .contains("other.example.com"));
    }

    /// **Registrations at once neither lose one another nor repeat** (j2's
    /// note 1 on #1440): two sign-ins registering at two servers both stay
    /// kept; two at one server register there once. Each reads, registers
    /// and writes under the store's lock.
    #[test]
    fn registrations_at_once_neither_lose_one_another_nor_repeat() {
        struct Slow(Mutex<u32>);
        impl Provider for Slow {
            fn post(&self, _: &Description, _: &str, _: &[(&str, &str)]) -> Result<(u16, Vec<u8>)> {
                anyhow::bail!("a form isn't a registration")
            }
            fn post_json(&self, _: &Description, url: &str, _: &Value) -> Result<(u16, Vec<u8>)> {
                *self.0.lock().unwrap() += 1;
                std::thread::sleep(std::time::Duration::from_millis(200));
                let id = format!("id-{}", url.len());
                Ok((201, json!({"client_id": id}).to_string().into_bytes()))
            }
        }
        let home = vilago_core::test_support::scratch("ponto-dcr-at-once");
        let (p, d) = (Slow(Mutex::new(0)), atlassian());
        let at = |issuer: &str| format!("{issuer}/register");
        std::thread::scope(|t| {
            for issuer in ["https://a.example.com", "https://bb.example.com"] {
                let (home, p, d, at) = (&home, &p, &d, at(issuer));
                t.spawn(move || client_id(home, p, d, issuer, &at).unwrap());
            }
        });
        let kept = std::fs::read_to_string(store(&home)).unwrap();
        assert!(
            kept.contains("https://a.example.com") && kept.contains("https://bb.example.com"),
            "{kept}"
        );
        std::thread::scope(|t| {
            for _ in 0..2 {
                let (home, p, d) = (&home, &p, &d);
                t.spawn(move || {
                    client_id(
                        home,
                        p,
                        d,
                        "https://c.example.com",
                        "https://c.example.com/register",
                    )
                    .unwrap()
                });
            }
        });
        assert_eq!(*p.0.lock().unwrap(), 3, "c.example.com registered once");
    }
}
