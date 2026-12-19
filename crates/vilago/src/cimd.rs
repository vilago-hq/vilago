//! **vilago's own OAuth client** (Ponto step 14): a Client ID Metadata
//! Document (CIMD) at [`CLIENT_ID`], on `auth.vilago.dev`. Yuki bought
//! `vilago.dev` for it on 2026-11-02, at Cloudflare. A service that takes
//! CIMD -- Linear, Todoist, Notion's MCP server, a remote MCP server --
//! knows vilago by that address, and sends a sign-in's code to
//! [`REDIRECT_URI`]: a static page that only shows it, for the person to
//! paste into Setup. The files are the repository's `site/auth.vilago.dev/`,
//! served by Cloudflare Pages.
//!
//! **The redirect is pinned here** (the design's "the project's domain is
//! part of the security"). Whoever controls the domain can change the
//! document, and a redirect added there would get consent screens branded
//! vilago that hand codes to someone else. So a sign-in starts only when the
//! document the harness reads through the way out passes [`check`]: that
//! use is step 14's ([`crate::ponto_code::check_document`]).

use anyhow::{ensure, Context as _, Result};
use serde_json::Value;

/// vilago's client id: the document's own address.
pub(crate) const CLIENT_ID: &str = "https://auth.vilago.dev/oauth/client.json";

/// Where a sign-in's code comes back: the relay page, and nowhere else.
pub(crate) const REDIRECT_URI: &str = "https://auth.vilago.dev/oauth/cb";

/// The most of a document read: the CIMD draft's own suggestion, 5 KB.
const DOCUMENT_MAX: usize = 5 * 1024;

/// The grants vilago signs in with: a code, and refreshing what it gets.
const GRANT_TYPES: [&str; 2] = ["authorization_code", "refresh_token"];

/// **Whether `body` is the document vilago publishes**, in everything a
/// sign-in depends on: its client id is [`CLIENT_ID`], its only redirect is
/// [`REDIRECT_URI`], it asks for a code and nothing else, and it's a public
/// client, with no secret and no keys another could sign with. What's wrong
/// is said.
///
/// **Only a code comes back** (j2's note 1 on #1429): a document that also
/// allowed `token`, the implicit grant, would get an access token put in the
/// redirect's fragment, and the relay page shows the whole address.
pub(crate) fn check(body: &[u8]) -> Result<()> {
    ensure!(
        body.len() <= DOCUMENT_MAX,
        "vilago's client document is {} bytes, more than {DOCUMENT_MAX}",
        body.len()
    );
    let v: Value = serde_json::from_slice(body).context("vilago's client document isn't JSON")?;
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    let strings = |k: &str| -> Option<Vec<&str>> {
        v.get(k)
            .and_then(Value::as_array)
            .and_then(|a| a.iter().map(Value::as_str).collect())
    };
    ensure!(
        s("client_id") == Some(CLIENT_ID),
        "vilago's client document names another client id: {:?}",
        s("client_id")
    );
    let redirects = strings("redirect_uris");
    ensure!(
        redirects.as_deref() == Some(&[REDIRECT_URI][..]),
        "vilago's client document sends codes somewhere other than {REDIRECT_URI}: {redirects:?}"
    );
    let responses = strings("response_types");
    ensure!(
        responses.as_deref() == Some(&["code"][..]),
        "vilago's client document asks for more than a code: {responses:?}"
    );
    let grants = strings("grant_types");
    ensure!(
        grants
            .as_ref()
            .is_some_and(|g| !g.is_empty() && g.iter().all(|t| GRANT_TYPES.contains(t))),
        "vilago's client document asks for grants other than {GRANT_TYPES:?}: {grants:?}"
    );
    ensure!(
        s("token_endpoint_auth_method") == Some("none"),
        "vilago's client document isn't a public client's: {:?}",
        s("token_endpoint_auth_method")
    );
    for k in ["jwks", "jwks_uri"] {
        ensure!(
            v.get(k).is_none(),
            "vilago's client document names keys ({k}), which vilago has none of"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use sha2::Digest as _;

    /// A file of the site, as the repository has it.
    fn site(path: &str) -> String {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../site/auth.vilago.dev")
            .join(path);
        std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    /// `_headers`, as Cloudflare Pages reads it: a path, then its headers,
    /// indented. Each path's headers, by name.
    fn headers() -> Vec<(String, Vec<(String, String)>)> {
        let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
        for line in site("_headers").lines() {
            if line.trim().is_empty() {
                continue;
            }
            if line.starts_with(char::is_whitespace) {
                let (k, v) = line.trim().split_once(':').expect("a header");
                out.last_mut()
                    .expect("a path first")
                    .1
                    .push((k.trim().to_string(), v.trim().to_string()));
            } else {
                out.push((line.trim().to_string(), Vec::new()));
            }
        }
        out
    }

    fn header(path: &str, name: &str) -> Option<String> {
        headers()
            .into_iter()
            .find(|(p, _)| p == path)?
            .1
            .into_iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    /// `'sha256-…'` of `s`, as a content policy names an inline script.
    fn csp_hash(s: &str) -> String {
        let d = sha2::Sha256::digest(s.as_bytes());
        format!(
            "'sha256-{}'",
            base64::engine::general_purpose::STANDARD.encode(d)
        )
    }

    /// What's between `<tag>` and `</tag>` in `html`, the first time.
    fn inline(html: &str, tag: &str) -> String {
        let open = format!("<{tag}>");
        let start = html.find(&open).expect(tag) + open.len();
        let end = start + html[start..].find(&format!("</{tag}>")).expect(tag);
        html[start..end].to_string()
    }

    /// **The document the site publishes is the one pinned**: its client id
    /// is its own address, and its only redirect the relay page, which the
    /// site has.
    #[test]
    fn the_published_document_is_the_pinned_one() {
        check(site("oauth/client.json").as_bytes()).unwrap();
        assert!(CLIENT_ID.ends_with("/oauth/client.json"));
        let page = REDIRECT_URI
            .strip_prefix("https://auth.vilago.dev/")
            .expect("on the same host");
        site(&format!("{page}.html"));
    }

    /// **A changed document is refused**, each way it could hand codes or
    /// sign-ins to someone else.
    #[test]
    fn a_changed_document_is_refused() {
        let good: Value = serde_json::from_str(&site("oauth/client.json")).unwrap();
        let with = |k: &str, v: Value| {
            let mut d = good.clone();
            d[k] = v;
            serde_json::to_vec(&d).unwrap()
        };
        let without = |k: &str| {
            let mut d = good.clone();
            d.as_object_mut().unwrap().remove(k);
            serde_json::to_vec(&d).unwrap()
        };
        for (what, body) in [
            (
                "a second redirect",
                with(
                    "redirect_uris",
                    serde_json::json!([REDIRECT_URI, "https://evil.example/cb"]),
                ),
            ),
            (
                "another redirect",
                with(
                    "redirect_uris",
                    serde_json::json!(["https://evil.example/cb"]),
                ),
            ),
            (
                "the redirect over http",
                with(
                    "redirect_uris",
                    serde_json::json!(["http://auth.vilago.dev/oauth/cb"]),
                ),
            ),
            ("no redirect", without("redirect_uris")),
            (
                "another client id",
                with(
                    "client_id",
                    serde_json::json!("https://evil.example/client.json"),
                ),
            ),
            (
                "a client with a secret",
                with(
                    "token_endpoint_auth_method",
                    serde_json::json!("client_secret_basic"),
                ),
            ),
            (
                "keys to sign with",
                with("jwks_uri", serde_json::json!("https://evil.example/jwks")),
            ),
            ("not JSON", b"<html>".to_vec()),
            (
                "too big",
                with("client_name", serde_json::json!("x".repeat(DOCUMENT_MAX))),
            ),
            (
                "a token as well as a code",
                with("response_types", serde_json::json!(["code", "token"])),
            ),
            (
                "a token instead",
                with("response_types", serde_json::json!(["token"])),
            ),
            (
                "a code with an id token",
                with("response_types", serde_json::json!(["code id_token"])),
            ),
            ("no response types", without("response_types")),
            (
                "the implicit grant as well",
                with(
                    "grant_types",
                    serde_json::json!(["authorization_code", "implicit"]),
                ),
            ),
            (
                "client credentials",
                with("grant_types", serde_json::json!(["client_credentials"])),
            ),
            ("no grants", with("grant_types", serde_json::json!([]))),
            ("no grant types", without("grant_types")),
        ] {
            assert!(check(&body).is_err(), "{what} passed");
        }
        // Grants within the two pass: a document may drop refreshing.
        check(&with(
            "grant_types",
            serde_json::json!(["authorization_code"]),
        ))
        .unwrap();
    }

    /// **The relay page runs only its own script and style**: the content
    /// policy names each by its hash, so an edit to either that isn't
    /// written into `_headers` stops it running. It loads nothing from
    /// anywhere, and the other page only its style.
    #[test]
    fn the_relay_page_runs_only_its_own_script_and_style() {
        let cb = site("oauth/cb.html");
        let policy = header("/oauth/cb", "Content-Security-Policy").expect("its policy");
        assert!(policy.starts_with("default-src 'none'"), "{policy}");
        assert!(
            policy.contains(&format!("script-src {}", csp_hash(&inline(&cb, "script")))),
            "the script's hash isn't in its policy: {policy}"
        );
        assert!(
            policy.contains(&format!("style-src {}", csp_hash(&inline(&cb, "style")))),
            "the style's hash isn't in its policy: {policy}"
        );
        let index = site("index.html");
        let front = header("/", "Content-Security-Policy").expect("the front page's policy");
        assert!(front.starts_with("default-src 'none'"), "{front}");
        assert!(!front.contains("script-src"), "{front}");
        assert!(
            front.contains(&csp_hash(&inline(&index, "style"))),
            "{front}"
        );
        for (name, html) in [("cb", &cb), ("index", &index)] {
            for outside in ["src=", "<link", "@import", "url(", "http://", "https://"] {
                assert!(!html.contains(outside), "{name} has {outside}");
            }
        }
        // Never a second policy from `/*`, which Pages would join to each
        // page's, refusing the script.
        assert_eq!(header("/*", "Content-Security-Policy"), None);
    }

    /// **The code is never cached, nor sent on as a referrer**, and the
    /// site is never framed or reached over plain HTTP.
    #[test]
    fn the_relay_page_keeps_nothing_and_tells_no_one() {
        assert_eq!(
            header("/oauth/cb", "Cache-Control").as_deref(),
            Some("no-store")
        );
        assert_eq!(
            header("/*", "Referrer-Policy").as_deref(),
            Some("no-referrer")
        );
        assert_eq!(header("/*", "X-Frame-Options").as_deref(), Some("DENY"));
        assert!(header("/*", "Strict-Transport-Security").is_some());
        let cb = site("oauth/cb.html");
        assert!(
            cb.contains("history.replaceState"),
            "the code stays in the address bar"
        );
        assert!(
            cb.contains(".textContent ="),
            "the service's words go in as text"
        );
        assert!(
            !cb.contains("innerHTML"),
            "nothing a service sends is read as HTML"
        );
        // j2's note 2 on #1429: every install shares this page, so someone
        // could be talked into handing over a code meant for their own.
        assert!(
            cb.contains("only into your own vilago's Setup")
                && cb.contains("Never send it to anyone."),
            "the page says the code is for your own Setup, and no one else"
        );
    }
}
