//! One POST of a JSON body to an OpenAI-compatible endpoint, for the calls
//! that send one request and read one answer.

use crate::Secret;
use anyhow::{bail, Context, Result};
use std::time::Duration;

/// POST `body`, which is JSON, to `url` with `key` as the bearer token, and
/// return the response body when the status is a success.
///
/// One copy for the reader's two transports and image generation (#358). A
/// failure status is an error carrying the status and the first 400
/// characters of the body, because the body is where the reason is: a refused
/// model and an expired key both come back as prose. `timeout` bounds the
/// whole request.
///
/// **Blocking.** Call it from `spawn_blocking` or a thread of its own:
/// reqwest documents that its blocking client panics when used inside an
/// async runtime.
///
/// **To OpenRouter, the body says to use only providers that do not collect
/// data** ([`deny_data_collection`], #632), whoever the caller is.
pub fn post_json(url: &str, key: &Secret, body: Vec<u8>, timeout: Duration) -> Result<String> {
    post_json_as(url, key, body, timeout, is_openrouter(url))
}

/// [`post_json`], but **the answer whatever its status**: the status and the
/// body, for a caller that reads a refusal's reason out of the body itself.
/// OpenAI's Images API says a picture it won't draw (`moderation_blocked`) in
/// a 400, and a key it won't draw for in a 403 (#2219). An error is only a
/// request that got no answer.
pub fn post_json_answer(
    url: &str,
    key: &Secret,
    body: Vec<u8>,
    timeout: Duration,
) -> Result<(u16, String)> {
    let (status, text) = send_json(url, key, body, timeout, is_openrouter(url))?;
    Ok((status.as_u16(), text))
}

/// [`post_json`], with whether to add `data_collection: "deny"` given rather
/// than read from the host, so a stand-in server can be told to.
fn post_json_as(
    url: &str,
    key: &Secret,
    body: Vec<u8>,
    timeout: Duration,
    deny: bool,
) -> Result<String> {
    let (status, text) = send_json(url, key, body, timeout, deny)?;
    if !status.is_success() {
        bail!("{status}: {}", text.chars().take(400).collect::<String>());
    }
    Ok(text)
}

/// The one POST both of those make: the status and the body as text.
fn send_json(
    url: &str,
    key: &Secret,
    body: Vec<u8>,
    timeout: Duration,
    deny: bool,
) -> Result<(reqwest::StatusCode, String)> {
    // A body that is not JSON is sent as it is: there is nothing to add to.
    let body = match deny.then(|| serde_json::from_slice::<serde_json::Value>(&body)) {
        Some(Ok(v)) => serde_json::to_vec(&deny_data_collection(v))?,
        _ => body,
    };
    let resp = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .build()
        .context("building the HTTP client")?
        .post(url)
        // `expose` here and nowhere else on these paths: this is where the key
        // has to be sent.
        .bearer_auth(key.expose())
        .header("content-type", "application/json")
        .body(body)
        .send()
        .with_context(|| format!("POST {url}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .with_context(|| format!("reading the answer from {url}"))?;
    Ok((status, text))
}

/// **Whether `url` is OpenRouter's**, by its host: not a substring of the
/// address, so a proxy whose name mentions OpenRouter is not it (#591).
pub fn is_openrouter(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| h.eq_ignore_ascii_case("openrouter.ai"))
        })
        .unwrap_or(false)
}

/// **`body` with OpenRouter told to use only providers that do not collect
/// data** (#632). Yuki, 2026-09-30: "send the data_collection 'deny' all the
/// time to openrouter". OpenRouter's docs: `"deny"` uses "only providers
/// which do not collect user data", where `"allow"`, the default, includes
/// ones that "store user data non-transiently and may train on it".
///
/// Into the body's `provider` object, keeping anything else already there; a
/// body that is not an object is returned as it is.
pub fn deny_data_collection(mut body: serde_json::Value) -> serde_json::Value {
    if let Some(o) = body.as_object_mut() {
        let p = o.entry("provider").or_insert_with(|| serde_json::json!({}));
        if !p.is_object() {
            *p = serde_json::json!({});
        }
        p["data_collection"] = serde_json::json!("deny");
    }
    body
}

/// GET `url` with `key` as the bearer token, and return the response body
/// when the status is a success -- [`post_json`]'s rules, for a request with
/// no body: a failure status is an error carrying the status and the first
/// 400 characters of the body. Blocking, like it.
pub fn get_json(url: &str, key: &Secret, timeout: Duration) -> Result<String> {
    let resp = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .build()
        .context("building the HTTP client")?
        .get(url)
        .bearer_auth(key.expose())
        .send()
        .with_context(|| format!("GET {url}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .with_context(|| format!("reading the answer from {url}"))?;
    if !status.is_success() {
        bail!("{status}: {}", text.chars().take(400).collect::<String>());
    }
    Ok(text)
}

/// The most [`get_json_without_key`] reads of an answer: 256 KiB. Ollama's
/// list of models is a few hundred bytes a model.
pub const OPEN_GET_LIMIT: u64 = 256 * 1024;

/// GET `url` with no key at all, for a server that takes none: an Ollama the
/// person runs (#437). No `Authorization` header is sent, rather than an
/// empty one. [`get_json`]'s rules for the status. Blocking.
///
/// **No redirect is followed, at most [`OPEN_GET_LIMIT`] bytes are read,
/// and the answer is read for no more than about twice `timeout`** (deploy,
/// reviewing #439). The address is one a person typed, so the server there
/// is anyone's: a redirect would send the harness on to any address its
/// machine can reach. A redirect is an error with its status, as any other
/// status that is not a success is.
///
/// **The deadline is kept here because the client's `timeout` does not end
/// a body that keeps arriving.** MEASURED on base, 2026-09-27: with the size
/// limit taken out, a read of an answer streaming at 8 MB/s ran for 16
/// minutes and held 6.5 GB with `timeout` at 3 s, until it was killed. So
/// the body is read a chunk at a time, and the deadline is checked between
/// chunks. One read can still wait up to `timeout` for its chunk, which is
/// why the bound is about twice `timeout` and not `timeout`.
pub fn get_json_without_key(url: &str, timeout: Duration) -> Result<String> {
    let deadline = std::time::Instant::now() + timeout;
    let mut resp = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building the HTTP client")?
        .get(url)
        .send()
        .with_context(|| format!("GET {url}"))?;
    let status = resp.status();
    let text = read_bounded(&mut resp, url, deadline, timeout, OPEN_GET_LIMIT)?;
    if !status.is_success() {
        bail!("{status}: {}", text.chars().take(400).collect::<String>());
    }
    Ok(text)
}

/// The most [`get_bounded`] reads of a provider's model list: 4 MiB.
/// MEASURED 2026-09-29: OpenRouter's `/models` answered 755,148 bytes for 460
/// models, the longest list any provider here serves, so this leaves about
/// five times that.
pub const MODEL_LIST_LIMIT: u64 = 4 * 1024 * 1024;

/// **GET `url`, with `key` as the bearer token when there is one**, under
/// [`get_json_without_key`]'s bounds: no redirect is followed, at most
/// `limit` bytes are read, and for no more than about twice `timeout`. For a
/// provider's `/models` (#496), whose address may be one a person typed and
/// whose server may want the key.
///
/// **The status and the body are returned whatever the status**, because the
/// caller tells a missing endpoint (404, 405) apart from a refusal. A redirect
/// comes back as its 3xx status, not followed. Blocking.
pub fn get_bounded(
    url: &str,
    key: Option<&Secret>,
    limit: u64,
    timeout: Duration,
) -> Result<(u16, String)> {
    let deadline = std::time::Instant::now() + timeout;
    let mut req = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building the HTTP client")?
        .get(url);
    if let Some(k) = key {
        req = req.bearer_auth(k.expose());
    }
    let mut resp = req.send().with_context(|| format!("GET {url}"))?;
    let status = resp.status().as_u16();
    let text = read_bounded(&mut resp, url, deadline, timeout, limit)?;
    Ok((status, text))
}

/// **An answer past its limit** (#892 PR 2): its own error, so a caller can
/// say so, rather than that nothing answered.
#[derive(Debug)]
pub(crate) struct TooLong(String);

impl std::fmt::Display for TooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TooLong {}

/// **Read an answer a chunk at a time**, refusing one past `limit` bytes and
/// one still arriving after `deadline`: the client's `timeout` does not end a
/// body that keeps arriving (see [`get_json_without_key`]).
pub(crate) fn read_bounded(
    resp: &mut reqwest::blocking::Response,
    url: &str,
    deadline: std::time::Instant,
    timeout: Duration,
    limit: u64,
) -> Result<String> {
    use std::io::Read as _;
    let mut body = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if std::time::Instant::now() > deadline {
            bail!("the answer from {url} took longer than {timeout:?}");
        }
        let n = resp
            .read(&mut chunk)
            .with_context(|| format!("reading the answer from {url}"))?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
        if body.len() as u64 > limit {
            return Err(anyhow::Error::new(TooLong(format!(
                "the answer from {url} is longer than {limit} bytes"
            ))));
        }
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// **A WebDAV `PROPFIND` with a name and password** (#448): Google's CalDAV
/// takes an app password by Basic Authentication at its older address.
/// Returns the multistatus body when the answer is `207`; anything else is
/// an error with its status. [`get_json_without_key`]'s bounds: no redirect
/// is followed -- one could carry the password elsewhere -- and the answer
/// is read to at most [`OPEN_GET_LIMIT`] bytes and about twice `timeout`.
/// Blocking.
pub fn propfind_with_password(
    url: &str,
    user: &str,
    password: &Secret,
    depth: &str,
    body: &str,
    timeout: Duration,
) -> Result<String> {
    let deadline = std::time::Instant::now() + timeout;
    let method = reqwest::Method::from_bytes(b"PROPFIND").context("the PROPFIND method")?;
    let mut resp = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building the HTTP client")?
        .request(method, url)
        // `expose` here: this is where the password has to be sent.
        .basic_auth(user, Some(password.expose()))
        .header("Depth", depth)
        .header("content-type", "application/xml; charset=utf-8")
        .body(body.to_string())
        .send()
        .with_context(|| format!("PROPFIND {url}"))?;
    let status = resp.status();
    let text = read_bounded(&mut resp, url, deadline, timeout, OPEN_GET_LIMIT)?;
    if status.as_u16() != 207 {
        bail!("{status}: {}", text.chars().take(400).collect::<String>());
    }
    Ok(text)
}

/// **A WebDAV request with a name and password** (#447): the three a calendar
/// write takes -- `REPORT` to find an event, `PUT` to write one, `DELETE` to
/// remove one -- with `headers` (`Depth`, `If-Match`, `If-None-Match`) and an
/// optional `(content-type, body)`. [`propfind_with_password`]'s bounds: no
/// redirect is followed -- one could carry the password elsewhere -- and the
/// answer is read to at most [`OPEN_GET_LIMIT`] bytes and about twice
/// `timeout`.
///
/// **The status is returned whatever it is**, with the body: a `412` on a
/// conditional `PUT` is an answer the caller reads, not a transport failure.
/// Only a request that could not be made or read is an `Err`. Blocking.
pub fn dav_with_password(
    method: &str,
    url: &str,
    user: &str,
    password: &Secret,
    headers: &[(&str, &str)],
    body: Option<(&str, &str)>,
    timeout: Duration,
) -> Result<(u16, String)> {
    let deadline = std::time::Instant::now() + timeout;
    let m = reqwest::Method::from_bytes(method.as_bytes())
        .with_context(|| format!("the {method} method"))?;
    let mut req = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building the HTTP client")?
        .request(m, url)
        // `expose` here: this is where the password has to be sent.
        .basic_auth(user, Some(password.expose()));
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    if let Some((content_type, b)) = body {
        req = req.header("content-type", content_type).body(b.to_string());
    }
    let mut resp = req.send().with_context(|| format!("{method} {url}"))?;
    let status = resp.status().as_u16();
    let text = read_bounded(&mut resp, url, deadline, timeout, OPEN_GET_LIMIT)?;
    Ok((status, text))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// A server on a free local port that answers ONE request with `status`
    /// and `body`, and hands back the request it received.
    pub(crate) fn answer_once(
        status: &'static str,
        body: &'static str,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            // Headers, then as much body as Content-Length says.
            loop {
                let n = s.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length: ")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if req.len() >= end + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            write!(
                s,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            String::from_utf8_lossy(&req).to_string()
        });
        (base, seen)
    }

    #[test]
    fn the_key_and_the_body_are_sent_and_the_answer_returned() {
        let (base, seen) = answer_once("200 OK", "{\"ok\":true}");
        let got = post_json(
            &format!("{base}/chat/completions"),
            &Secret::from("sk-test"),
            b"{\"model\":\"m\"}".to_vec(),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(got, "{\"ok\":true}");
        let req = seen.join().unwrap();
        let lower = req.to_ascii_lowercase();
        assert!(req.starts_with("POST /chat/completions "), "{req}");
        assert!(lower.contains("authorization: bearer sk-test"), "{req}");
        assert!(lower.contains("content-type: application/json"), "{req}");
        assert!(req.ends_with("{\"model\":\"m\"}"), "{req}");
    }

    /// **A refusal is an answer here** (#2219): its status and its body, as
    /// the server sent them, for the caller to read the reason out of.
    #[test]
    fn an_answer_is_returned_whatever_its_status() {
        let said = r#"{"error":{"code":"moderation_blocked","message":"no"}}"#;
        let (base, seen) = answer_once("400 Bad Request", said);
        let (status, body) = post_json_answer(
            &format!("{base}/images/generations"),
            &Secret::from("sk-test"),
            b"{\"model\":\"m\"}".to_vec(),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!((status, body.as_str()), (400, said));
        let req = seen.join().unwrap();
        assert!(req.starts_with("POST /images/generations "), "{req}");
        assert!(
            req.to_ascii_lowercase()
                .contains("authorization: bearer sk-test"),
            "{req}"
        );
    }

    /// **To OpenRouter, the body asks for providers that collect no data**
    /// (#632), and anything else it said is kept; a body for anywhere else is
    /// sent as it was written.
    #[test]
    fn openrouters_requests_deny_data_collection() {
        let (base, seen) = answer_once("200 OK", "{}");
        post_json_as(
            &format!("{base}/chat/completions"),
            &Secret::from("sk-test"),
            br#"{"model":"m","provider":{"sort":"price"}}"#.to_vec(),
            Duration::from_secs(10),
            true,
        )
        .unwrap();
        let req = seen.join().unwrap();
        let sent: serde_json::Value =
            serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({"model": "m", "provider": {"sort": "price", "data_collection": "deny"}})
        );
        for yes in [
            "https://openrouter.ai/api/v1/chat/completions",
            "https://OpenRouter.ai:443/api/v1",
        ] {
            assert!(is_openrouter(yes), "{yes}");
        }
        for no in [
            "http://127.0.0.1:9/openrouter/api/v1",
            "https://openrouter.ai.example/api/v1",
            "https://api.openai.com/v1",
            "openrouter.ai",
        ] {
            assert!(!is_openrouter(no), "{no}");
        }
        assert_eq!(
            deny_data_collection(serde_json::json!([1])),
            serde_json::json!([1])
        );
        assert_eq!(
            deny_data_collection(serde_json::json!({"provider": "x"})),
            serde_json::json!({"provider": {"data_collection": "deny"}})
        );
    }

    /// **A GET carries the key and no body**, and a refusal keeps its status
    /// -- how an OpenAI key is checked before it is kept (#416).
    #[test]
    fn a_get_sends_the_key_and_a_refusal_is_an_error() {
        let (base, seen) = answer_once("200 OK", "{\"data\":[]}");
        let got = get_json(
            &format!("{base}/models"),
            &Secret::from("sk-test"),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(got, "{\"data\":[]}");
        let req = seen.join().unwrap();
        assert!(req.starts_with("GET /models "), "{req}");
        assert!(
            req.to_ascii_lowercase()
                .contains("authorization: bearer sk-test"),
            "{req}"
        );
        let (base, _) = answer_once("401 Unauthorized", "Incorrect API key provided");
        let err = get_json(
            &format!("{base}/models"),
            &Secret::from("sk-bad"),
            Duration::from_secs(10),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("401") && err.contains("Incorrect API key provided"),
            "{err}"
        );
    }

    /// **A GET without a key sends no `Authorization` at all** (#437), and a
    /// refusal is still an error with its status.
    #[test]
    fn a_get_without_a_key_sends_no_authorization() {
        let (base, seen) = answer_once("200 OK", "{\"models\":[]}");
        let got =
            get_json_without_key(&format!("{base}/api/tags"), Duration::from_secs(10)).unwrap();
        assert_eq!(got, "{\"models\":[]}");
        let req = seen.join().unwrap();
        assert!(req.starts_with("GET /api/tags "), "{req}");
        assert!(!req.to_ascii_lowercase().contains("authorization"), "{req}");
        let (base, _) = answer_once("404 Not Found", "page not found");
        let err = get_json_without_key(&format!("{base}/api/tags"), Duration::from_secs(10))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("404") && err.contains("page not found"),
            "{err}"
        );
    }

    /// **A PROPFIND carries the name and password, its depth and its body**,
    /// and only a 207 is an answer (#448).
    #[test]
    fn a_propfind_sends_basic_auth_and_takes_only_a_207() {
        let (base, seen) = answer_once("207 Multi-Status", "<multistatus/>");
        let got = propfind_with_password(
            &format!("{base}/calendar/dav/yuki%40gmail.com/"),
            "yuki@gmail.com",
            &Secret::from("abcdefghijklmnop"),
            "1",
            "<propfind/>",
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(got, "<multistatus/>");
        let req = seen.join().unwrap();
        assert!(
            req.starts_with("PROPFIND /calendar/dav/yuki%40gmail.com/ "),
            "{req}"
        );
        let lower = req.to_ascii_lowercase();
        // "yuki@gmail.com:abcdefghijklmnop", base64.
        assert!(
            req.contains("Basic eXVraUBnbWFpbC5jb206YWJjZGVmZ2hpamtsbW5vcA=="),
            "{req}"
        );
        assert!(lower.contains("depth: 1"), "{req}");
        assert!(req.ends_with("<propfind/>"), "{req}");
        for status in ["200 OK", "401 Unauthorized", "302 Found"] {
            let (base, _) = answer_once(status, "no");
            let e = propfind_with_password(
                &base,
                "yuki@gmail.com",
                &Secret::from("abcdefghijklmnop"),
                "1",
                "<propfind/>",
                Duration::from_secs(10),
            )
            .unwrap_err()
            .to_string();
            assert!(
                e.contains(status.split(' ').next().unwrap()),
                "{status}: {e}"
            );
        }
    }

    /// **A calendar write's request carries its method, the name and password,
    /// its conditions and its body** (#447), and **every status comes back to
    /// the caller**: a 412 is the event having changed, which the caller says
    /// in words, and a redirect is returned, never followed -- following one
    /// would carry the password to wherever it points.
    #[test]
    fn a_dav_write_sends_its_conditions_and_returns_every_status() {
        let (base, seen) = answer_once("201 Created", "");
        let got = dav_with_password(
            "PUT",
            &format!("{base}/calendar/dav/yuki%40gmail.com/events/abc%40vilago.ics"),
            "yuki@gmail.com",
            &Secret::from("abcdefghijklmnop"),
            &[("If-None-Match", "*")],
            Some(("text/calendar; charset=utf-8", "BEGIN:VCALENDAR\r\n")),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(got, (201, String::new()));
        let req = seen.join().unwrap();
        assert!(
            req.starts_with("PUT /calendar/dav/yuki%40gmail.com/events/abc%40vilago.ics "),
            "{req}"
        );
        let lower = req.to_ascii_lowercase();
        assert!(lower.contains("if-none-match: *"), "{req}");
        assert!(lower.contains("content-type: text/calendar"), "{req}");
        assert!(
            req.contains("Basic eXVraUBnbWFpbC5jb206YWJjZGVmZ2hpamtsbW5vcA=="),
            "{req}"
        );
        assert!(req.ends_with("BEGIN:VCALENDAR\r\n"), "{req}");

        for (status, code) in [("412 Precondition Failed", 412), ("302 Found", 302)] {
            let (base, _) = answer_once(status, "no");
            let (got, body) = dav_with_password(
                "DELETE",
                &base,
                "yuki@gmail.com",
                &Secret::from("abcdefghijklmnop"),
                &[("If-Match", "\"63\"")],
                None,
                Duration::from_secs(10),
            )
            .unwrap();
            assert_eq!((got, body.as_str()), (code, "no"), "{status}");
        }
    }

    /// **The reason is kept.** A refusal's body is what says why.
    #[test]
    fn a_failure_status_is_an_error_carrying_the_body() {
        let (base, seen) = answer_once("401 Unauthorized", "your key has expired");
        let err = post_json(
            &base,
            &Secret::from("k"),
            b"{}".to_vec(),
            Duration::from_secs(10),
        )
        .unwrap_err()
        .to_string();
        seen.join().unwrap();
        assert!(err.contains("401"), "{err}");
        assert!(err.contains("your key has expired"), "{err}");
    }
}
