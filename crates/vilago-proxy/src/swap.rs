//! **The one function that puts a real secret on a request** (design, "Three
//! ways in, one way out"). Pure, so every case the measurement checked is a
//! unit test.
//!
//! A placeholder is swapped only where its entry's [`Placement`]s say, and
//! only for entries the caller chose for this request's host. It is never
//! looked for in a body or a path. **A key handed in** (Ponto step 8d) is
//! looked for in the same places, as itself. **A JWT-shaped placeholder**
//! (step 13a2) is matched by its header and signature, whatever its payload.

use crate::protocol::{Entry, Placement};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use hyper::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION};
use hyper::http::uri::{PathAndQuery, Uri};

/// Swaps each entry's placeholder in `headers` and `uri`, and returns the
/// names of the connections whose secret went on the request.
///
/// **One whose real secret is already there went on too** (step 8d;
/// deploy's F1 on #1404): a key handed in to an agent arrives as itself, so
/// nothing is swapped, but its request is ruled, masked and logged as its
/// connection's all the same.
pub(crate) fn apply(headers: &mut HeaderMap, uri: &mut Uri, entries: &[&Entry]) -> Vec<String> {
    let mut used = Vec::new();
    for e in entries {
        let mut hit = false;
        for p in &e.placements {
            hit |= match p {
                Placement::Header(name) => in_header(headers, name, e),
                Placement::Basic => in_basic(headers, e),
                Placement::Query(param) => in_query(uri, param, e),
            };
        }
        hit = hit || carries(headers, uri, e);
        if hit && !used.contains(&e.connection) {
            used.push(e.connection.clone());
        }
    }
    used
}

fn in_header(headers: &mut HeaderMap, name: &str, e: &Entry) -> bool {
    let Ok(name) = HeaderName::from_bytes(name.as_bytes()) else {
        return false;
    };
    let values: Vec<HeaderValue> = headers.get_all(&name).iter().cloned().collect();
    let mut hit = false;
    let mut out = Vec::with_capacity(values.len());
    for v in values {
        let swapped = swapped(v.as_bytes(), e).and_then(|b| HeaderValue::from_bytes(&b).ok());
        match swapped {
            Some(mut nv) => {
                nv.set_sensitive(true);
                hit = true;
                out.push(nv);
            }
            None => out.push(v),
        }
    }
    if hit {
        headers.remove(&name);
        for v in out {
            headers.append(&name, v);
        }
    }
    hit
}

/// `Authorization: Basic`, decoded, swapped and encoded again. The
/// placeholder never appears literally in the base64, so a plain header
/// swap can't find it (measurement: git sends its token only this way).
fn in_basic(headers: &mut HeaderMap, e: &Entry) -> bool {
    let values: Vec<HeaderValue> = headers.get_all(AUTHORIZATION).iter().cloned().collect();
    let mut hit = false;
    let mut out = Vec::with_capacity(values.len());
    for v in values {
        match basic_swapped(&v, e) {
            Some(nv) => {
                hit = true;
                out.push(nv);
            }
            None => out.push(v),
        }
    }
    if hit {
        headers.remove(AUTHORIZATION);
        for v in out {
            headers.append(AUTHORIZATION, v);
        }
    }
    hit
}

/// A `Basic` header's `user:password`, decoded.
fn basic_raw(v: &HeaderValue) -> Option<Vec<u8>> {
    let s = v.to_str().ok()?;
    let (scheme, rest) = s.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    STANDARD.decode(rest.trim()).ok()
}

fn basic_swapped(v: &HeaderValue, e: &Entry) -> Option<HeaderValue> {
    let raw = basic_raw(v)?;
    let new = swapped(&raw, e)?;
    let mut nv = HeaderValue::from_str(&format!("Basic {}", STANDARD.encode(new))).ok()?;
    nv.set_sensitive(true);
    Some(nv)
}

/// The value of query parameter `param`, percent-decoded, swapped and
/// encoded again. Every other parameter is left byte for byte as it came.
fn in_query(uri: &mut Uri, param: &str, e: &Entry) -> bool {
    let Some(pq) = uri.path_and_query() else {
        return false;
    };
    let Some(query) = pq.query() else {
        return false;
    };
    let mut hit = false;
    let mut pieces = Vec::new();
    for piece in query.split('&') {
        let swapped = piece.split_once('=').and_then(|(k, v)| {
            if decode(k) != param.as_bytes() {
                return None;
            }
            let new = swapped(&decode(v), e)?;
            Some(format!("{k}={}", encode(&new)))
        });
        match swapped {
            Some(s) => {
                hit = true;
                pieces.push(s);
            }
            None => pieces.push(piece.to_string()),
        }
    }
    if !hit {
        return false;
    }
    let Ok(new) = PathAndQuery::try_from(format!("{}?{}", pq.path(), pieces.join("&"))) else {
        return false;
    };
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = Some(new);
    match Uri::from_parts(parts) {
        Ok(u) => {
            *uri = u;
            true
        }
        Err(_) => false,
    }
}

/// **Whether `e`'s real secret is on the request where `e` places one**,
/// as a whole token, as a placeholder is looked for: in a placed header,
/// in Basic decoded, or in a placed query parameter decoded.
fn carries(headers: &HeaderMap, uri: &Uri, e: &Entry) -> bool {
    let secret = e.secret.expose().as_bytes();
    e.placements.iter().any(|p| match p {
        Placement::Header(name) => HeaderName::from_bytes(name.as_bytes()).is_ok_and(|n| {
            headers
                .get_all(n)
                .iter()
                .any(|v| occurs(v.as_bytes(), secret))
        }),
        Placement::Basic => headers
            .get_all(AUTHORIZATION)
            .iter()
            .any(|v| basic_raw(v).is_some_and(|raw| occurs(&raw, secret))),
        Placement::Query(param) => uri.query().is_some_and(|q| {
            q.split('&').any(|piece| {
                piece.split_once('=').is_some_and(|(k, v)| {
                    decode(k) == param.as_bytes() && occurs(&decode(v), secret)
                })
            })
        }),
    })
}

/// **Whether `e`'s placeholder is on the request where `e` places one**
/// (#1966), as [`apply`] would find it, a JWT-shaped one by its ends. Read,
/// never swapped: for an entry swapped on its routes alone, whose
/// placeholder off them is refused.
pub(crate) fn placed(headers: &HeaderMap, uri: &Uri, e: &Entry) -> bool {
    e.placements.iter().any(|p| match p {
        Placement::Header(name) => HeaderName::from_bytes(name.as_bytes())
            .is_ok_and(|n| headers.get_all(n).iter().any(|v| holds(v.as_bytes(), e))),
        Placement::Basic => headers
            .get_all(AUTHORIZATION)
            .iter()
            .any(|v| basic_raw(v).is_some_and(|raw| holds(&raw, e))),
        Placement::Query(param) => uri.query().is_some_and(|q| {
            q.split('&').any(|piece| {
                piece
                    .split_once('=')
                    .is_some_and(|(k, v)| decode(k) == param.as_bytes() && holds(&decode(v), e))
            })
        }),
    })
}

/// Whether `hay` holds `e`'s placeholder, as [`swapped`] finds one.
fn holds(hay: &[u8], e: &Entry) -> bool {
    if !e.jwt {
        return occurs(hay, e.placeholder.as_bytes());
    }
    jwt_ends(&e.placeholder).is_some_and(|(head, sig)| !jwt_spans(hay, head, sig).is_empty())
}

/// **`hay` with `e`'s placeholder swapped for its secret**, or `None` if it
/// has none: as a whole token, or for a JWT-shaped one (step 13a2) any JWT
/// with its header and signature, whatever its payload says.
fn swapped(hay: &[u8], e: &Entry) -> Option<Vec<u8>> {
    let secret = e.secret.expose().as_bytes();
    if !e.jwt {
        return replace(hay, e.placeholder.as_bytes(), secret);
    }
    let (head, sig) = jwt_ends(&e.placeholder)?;
    let spans = jwt_spans(hay, head, sig);
    if spans.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(hay.len() + secret.len());
    let mut at = 0;
    for (start, end) in spans {
        out.extend_from_slice(&hay[at..start]);
        out.extend_from_slice(secret);
        at = end;
    }
    out.extend_from_slice(&hay[at..]);
    Some(out)
}

/// **A JWT-shaped placeholder's header and signature**, its first and last
/// of three parts; `None` if it isn't three.
pub(crate) fn jwt_ends(placeholder: &str) -> Option<(&[u8], &[u8])> {
    let mut parts = placeholder.split('.');
    let (head, _, sig) = (parts.next()?, parts.next()?, parts.next()?);
    parts
        .next()
        .is_none()
        .then_some((head.as_bytes(), sig.as_bytes()))
}

/// The longest JWT payload looked for: one says a few claims.
const JWT_PAYLOAD_MAX: usize = 4096;

/// **Each whole-token JWT in `hay` with header `head` and signature `sig`**,
/// as `(start, end)`: `head.<base64url>.sig`, with nothing that [`joins`] a
/// token on either side.
fn jwt_spans(hay: &[u8], head: &[u8], sig: &[u8]) -> Vec<(usize, usize)> {
    let b64 = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    let mut out = Vec::new();
    let mut i = 0;
    while i < hay.len() {
        let starts = (i == 0 || !joins(hay[i - 1]))
            && hay[i..].starts_with(head)
            && hay.get(i + head.len()) == Some(&b'.');
        if starts {
            let p = i + head.len() + 1;
            let q = p + hay[p..]
                .iter()
                .take(JWT_PAYLOAD_MAX + 1)
                .take_while(|&&b| b64(b))
                .count();
            let end = q + 1 + sig.len();
            if q > p
                && q - p <= JWT_PAYLOAD_MAX
                && hay.get(q) == Some(&b'.')
                && hay.get(q + 1..end) == Some(sig)
                && hay.get(end).is_none_or(|&b| !joins(b))
            {
                out.push((i, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Whether `b` can carry on a placeholder: an ASCII letter, digit, `_` or
/// `-`.
fn joins(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// **Whether `needle` is at `hay[i..]` as a whole token**: there, with no
/// byte that [`joins`] it on either side. Placeholders are unique but not
/// prefix-free (step 1: `vilago-secret:gh` begins `vilago-secret:gh-work`),
/// so one only counts where it ends.
fn whole_at(hay: &[u8], i: usize, needle: &[u8]) -> bool {
    hay[i..].starts_with(needle)
        && (i == 0 || !joins(hay[i - 1]))
        && hay.get(i + needle.len()).is_none_or(|&b| !joins(b))
}

/// Whether `needle` is in `hay` as a whole token.
pub(crate) fn occurs(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && (0..hay.len()).any(|i| whole_at(hay, i, needle))
}

/// Every whole-token occurrence of `needle` in `hay` replaced, or `None` if
/// there was none.
pub(crate) fn replace(hay: &[u8], needle: &[u8], with: &[u8]) -> Option<Vec<u8>> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let mut out = Vec::with_capacity(hay.len() + with.len());
    let mut i = 0;
    let mut hit = false;
    while i < hay.len() {
        if whole_at(hay, i, needle) {
            out.extend_from_slice(with);
            i += needle.len();
            hit = true;
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    hit.then_some(out)
}

/// Percent-decoding. `+` stays `+`: a placeholder never has a space, so
/// whether the client meant one doesn't matter here.
pub(crate) fn decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Everything but RFC 3986's unreserved characters, percent-encoded.
fn encode(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len());
    for &c in b {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Secret;

    fn entry(placements: Vec<Placement>) -> Entry {
        Entry {
            connection: "echo".into(),
            placeholder: "vilago-secret:echo".into(),
            secret: Secret::new("s3cr3t+/="),
            hosts: vec!["api.test".into()],
            placements,
            private_host: None,
            rule: crate::protocol::Rule::Free,
            reads: vec![],
            reads_with_keys: vec![],
            changes: vec![],
            graphql: None,
            nobody_to_ask: false,
            token_endpoint: None,
            jwt: false,
            others_writing: vec![],
            sigv4: None,
            money: Vec::new(),
            all_money: false,
            stores: Vec::new(),
            storable: false,
            swap_only: None,
            refuses: None,
        }
    }

    fn run(e: &Entry, h: &[(&str, &str)], uri: &str) -> (HeaderMap, Uri, Vec<String>) {
        let mut headers = HeaderMap::new();
        for (k, v) in h {
            headers.append(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        let mut uri: Uri = uri.parse().unwrap();
        let used = apply(&mut headers, &mut uri, &[e]);
        (headers, uri, used)
    }

    /// **A key handed in counts as its connection's** (step 8d): as itself,
    /// where its entry places one, as a whole token, and left as it came.
    #[test]
    fn a_real_secret_where_it_is_placed_counts_as_its_connections() {
        let e = entry(vec![
            Placement::Header("authorization".into()),
            Placement::Basic,
            Placement::Query("api_key".into()),
        ]);
        let basic = format!("Basic {}", STANDARD.encode("x:s3cr3t+/="));
        for (h, uri) in [
            (vec![("authorization", "Bearer s3cr3t+/=")], "/x"),
            (vec![("authorization", basic.as_str())], "/x"),
            (vec![], "/x?a=1&api_key=s3cr3t%2B%2F%3D"),
        ] {
            let (headers, u, used) = run(&e, &h, uri);
            assert_eq!(used, vec!["echo".to_string()], "{h:?} {uri}");
            assert_eq!(u.to_string(), uri, "left as it came");
            for (k, v) in &h {
                assert_eq!(headers[*k], *v, "left as it came");
            }
        }
        // Not where it isn't placed, nor inside another token.
        for (h, uri) in [
            (vec![("x-other", "s3cr3t+/=")], "/x"),
            (vec![("authorization", "Bearer s3cr3t+/=x")], "/x"),
            (vec![], "/x?other=s3cr3t%2B%2F%3D"),
        ] {
            let (_, _, used) = run(&e, &h, uri);
            assert!(used.is_empty(), "{h:?} {uri}");
        }
    }

    #[test]
    fn a_header_placeholder_is_swapped_whatever_the_scheme_word() {
        let e = entry(vec![Placement::Header("authorization".into())]);
        for (sent, want) in [
            ("Bearer vilago-secret:echo", "Bearer s3cr3t+/="),
            ("token vilago-secret:echo", "token s3cr3t+/="),
        ] {
            let (h, _, used) = run(&e, &[("authorization", sent)], "/x");
            assert_eq!(h["authorization"], want);
            assert_eq!(used, vec!["echo".to_string()]);
        }
    }

    #[test]
    fn a_header_not_placed_keeps_its_placeholder() {
        let e = entry(vec![Placement::Header("x-api-key".into())]);
        let (h, _, used) = run(
            &e,
            &[
                ("x-api-key", "vilago-secret:echo"),
                ("x-echo-me", "vilago-secret:echo"),
            ],
            "/x",
        );
        assert_eq!(h["x-api-key"], "s3cr3t+/=");
        assert_eq!(h["x-echo-me"], "vilago-secret:echo");
        assert_eq!(used.len(), 1);
    }

    #[test]
    fn basic_is_decoded_swapped_and_encoded() {
        let e = entry(vec![Placement::Basic]);
        let sent = format!("Basic {}", STANDARD.encode("x:vilago-secret:echo"));
        let (h, _, used) = run(&e, &[("authorization", &sent)], "/x");
        let got = h["authorization"].to_str().unwrap();
        let raw = STANDARD
            .decode(got.strip_prefix("Basic ").unwrap())
            .unwrap();
        assert_eq!(raw, b"x:s3cr3t+/=");
        assert_eq!(used.len(), 1);
    }

    #[test]
    fn basic_is_left_alone_without_a_basic_placement() {
        let e = entry(vec![Placement::Header("authorization".into())]);
        let sent = format!("Basic {}", STANDARD.encode("x:vilago-secret:echo"));
        let (h, _, used) = run(&e, &[("authorization", &sent)], "/x");
        assert_eq!(h["authorization"], sent.as_str());
        assert!(used.is_empty());
    }

    #[test]
    fn only_the_named_query_parameter_is_swapped_and_the_rest_is_untouched() {
        let e = entry(vec![Placement::Query("api_key".into())]);
        let (_, uri, used) = run(
            &e,
            &[],
            "/v1/x?a=%2F1&api_key=vilago-secret%3Aecho&other=vilago-secret:echo",
        );
        assert_eq!(
            uri.path_and_query().unwrap().as_str(),
            "/v1/x?a=%2F1&api_key=s3cr3t%2B%2F%3D&other=vilago-secret:echo"
        );
        assert_eq!(used.len(), 1);
    }

    #[test]
    fn nothing_without_a_placeholder() {
        let e = entry(vec![
            Placement::Header("authorization".into()),
            Placement::Basic,
            Placement::Query("api_key".into()),
        ]);
        let (h, uri, used) = run(&e, &[("authorization", "Bearer abc")], "/p?api_key=abc");
        assert_eq!(h["authorization"], "Bearer abc");
        assert_eq!(uri.path_and_query().unwrap().as_str(), "/p?api_key=abc");
        assert!(used.is_empty());
    }

    #[test]
    fn the_path_is_never_swapped() {
        let e = entry(vec![Placement::Query("k".into())]);
        let (_, uri, used) = run(&e, &[], "/vilago-secret:echo?k=1");
        assert_eq!(uri.path(), "/vilago-secret:echo");
        assert!(used.is_empty());
    }

    #[test]
    fn a_placeholder_counts_only_whole_so_one_that_begins_another_isnt_swapped_in_it() {
        let gh = Entry {
            connection: "gh".into(),
            placeholder: "vilago-secret:gh".into(),
            secret: Secret::new("REAL-gh"),
            hosts: vec!["api.test".into()],
            placements: vec![Placement::Header("authorization".into()), Placement::Basic],
            ..entry(vec![])
        };
        let mut work = gh.clone();
        work.connection = "gh-work".into();
        work.placeholder = "vilago-secret:gh-work".into();
        work.secret = Secret::new("REAL-work");
        let basic = format!("Basic {}", STANDARD.encode("x:vilago-secret:gh-work"));
        let mut headers = HeaderMap::new();
        headers.append(
            "authorization",
            HeaderValue::from_static("token vilago-secret:gh-work"),
        );
        headers.append("authorization", HeaderValue::from_str(&basic).unwrap());
        let mut uri: Uri = "/".parse().unwrap();
        let used = apply(&mut headers, &mut uri, &[&gh, &work]);
        let got: Vec<_> = headers.get_all("authorization").iter().collect();
        assert_eq!(got[0], "token REAL-work");
        let raw = STANDARD.decode(got[1].to_str().unwrap().strip_prefix("Basic ").unwrap());
        assert_eq!(raw.unwrap(), b"x:REAL-work");
        assert_eq!(used, vec!["gh-work".to_string()]);
        // Ended by a space, a quote, a `:` (Basic's user name), or the end.
        for ok in [
            "vilago-secret:gh",
            "x vilago-secret:gh",
            "\"vilago-secret:gh\"",
            "vilago-secret:gh:",
        ] {
            assert!(occurs(ok.as_bytes(), b"vilago-secret:gh"), "{ok}");
        }
        for not in [
            "vilago-secret:gh-work",
            "vilago-secret:gh_2",
            "vilago-secret:ghx",
            "avilago-secret:gh",
        ] {
            assert!(!occurs(not.as_bytes(), b"vilago-secret:gh"), "{not}");
        }
    }

    #[test]
    fn decode_and_replace_edges() {
        assert_eq!(decode("%41%4a%zz%4"), b"AJ%zz%4");
        assert_eq!(replace(b"a X,b X", b"X", b"YY").unwrap(), b"a YY,b YY");
        assert!(
            replace(b"aXbXc", b"X", b"YY").is_none(),
            "never inside a token"
        );
        assert!(replace(b"abc", b"X", b"Y").is_none());
        assert!(replace(b"", b"X", b"Y").is_none());
    }
}
