//! **AWS's request signing, Signature Version 4** (Ponto step 18c: part 1,
//! S3-compatible storage; part 2, AWS itself). A tool signs with its
//! connection's access key id and the placeholder in place of its secret
//! access key. The way out checks that the placeholder made that signature,
//! then signs the request again with the real secret, so the secret never
//! reaches the sandbox.
//!
//! **What is signed again:** the `Authorization` header, over the same
//! headers less any the way out took off, and an upload's chunk signatures
//! (`STREAMING-AWS4-HMAC-SHA256-PAYLOAD`), each chained from the new one. A
//! payload's own hash (`x-amz-content-sha256`), `UNSIGNED-PAYLOAD` and
//! `STREAMING-UNSIGNED-PAYLOAD-TRAILER` need nothing more. **A request with
//! no `x-amz-content-sha256`**, as every AWS API but S3's sends, is signed
//! over its body's hash: the way out reads the body first, up to
//! [`BODY_MAX`] (part 2). **Refused, saying why:** a presigned address, a
//! signed trailer, SigV4a, and a signature the placeholder didn't make.
//!
//! **A link** (#1935 section 3, step 4): a presigned address of one stored
//! file, sent with [`LINK_HEADER`], is answered with the same address
//! signed with the real key, lasting a day at most ([`link`]). Nothing
//! goes to the service.
//!
//! Pure but for [`Rechunked`], so AWS's own examples are its unit tests.

use crate::protocol::Entry;
use bytes::{Bytes, BytesMut};
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use hyper::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, HOST};
use hyper::http::uri::Uri;
use ring::{digest, hmac};
use std::pin::Pin;
use std::task::{Context, Poll};

const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// What a payload's hash says when its body is sent as signed chunks.
const STREAMING: &str = "STREAMING-AWS4-HMAC-SHA256-PAYLOAD";
/// The payload modes that need nothing but the header signed again.
const UNSIGNED: [&str; 2] = ["UNSIGNED-PAYLOAD", "STREAMING-UNSIGNED-PAYLOAD-TRAILER"];
/// SHA-256 of nothing, in a chunk's string to sign.
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
/// **The biggest chunk signed again**: its whole data is hashed before its
/// header goes on, so it's held. SDKs send 64 KiB to 8 MiB.
const CHUNK_MAX: usize = 16 * 1024 * 1024;
/// The longest chunk header line read: `<hex>;chunk-signature=<64 hex>`.
const CHUNK_LINE_MAX: usize = 256;
/// **The biggest body hashed to sign a request again** (part 2), where it
/// doesn't say its hash: AWS's query and JSON APIs send kilobytes, and
/// Lambda's code inline at most 50 MB, which S3 carries instead.
pub(crate) const BODY_MAX: usize = 16 * 1024 * 1024;

/// **What `Authorization: AWS4-HMAC-SHA256 …` says.**
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Auth {
    pub(crate) key_id: String,
    /// `yyyymmdd`, the credential's date.
    date: String,
    region: String,
    service: String,
    signed: Vec<String>,
    signature: String,
}

impl Auth {
    /// `date/region/service/aws4_request`.
    fn scope(&self) -> String {
        format!(
            "{}/{}/{}/aws4_request",
            self.date, self.region, self.service
        )
    }
}

/// **An `Authorization` value's parts**, or `None` if it isn't SigV4's.
pub(crate) fn parse(v: &str) -> Option<Auth> {
    let rest = v.trim().strip_prefix(ALGORITHM)?;
    if !rest.starts_with(' ') {
        return None;
    }
    let (mut credential, mut signed, mut signature) = (None, None, None);
    for part in rest.split(',') {
        let (k, val) = part.trim().split_once('=')?;
        let slot = match k {
            "Credential" => &mut credential,
            "SignedHeaders" => &mut signed,
            "Signature" => &mut signature,
            _ => return None,
        };
        if slot.replace(val.trim()).is_some() {
            return None;
        }
    }
    let mut c = credential?.split('/');
    let (key_id, date, region, service, end) =
        (c.next()?, c.next()?, c.next()?, c.next()?, c.next()?);
    let word = |s: &str| {
        !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let ok = c.next().is_none()
        && end == "aws4_request"
        && !key_id.is_empty()
        && key_id.len() <= 128
        && key_id.bytes().all(|b| b.is_ascii_graphic())
        && date.len() == 8
        && date.bytes().all(|b| b.is_ascii_digit())
        && word(region)
        && word(service);
    let signature = signature?;
    let signed: Vec<String> = signed?.split(';').map(str::to_string).collect();
    let header = |h: &String| {
        !h.is_empty()
            && h.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
    };
    (ok && signature.len() == 64
        && signature
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && signed.iter().all(header))
    .then(|| Auth {
        key_id: key_id.to_string(),
        date: date.to_string(),
        region: region.to_string(),
        service: service.to_string(),
        signed,
        signature: signature.to_string(),
    })
}

/// **Every byte but RFC 3986's unreserved ones, percent-encoded**, as
/// SigV4's canonical forms have it, upper-case hex.
fn encode(b: &[u8]) -> String {
    let mut out = String::with_capacity(b.len());
    for &c in b {
        if c.is_ascii_alphanumeric() || b"-._~".contains(&c) {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

/// **The canonical URI**, as S3's: each segment encoded once, as it means,
/// so `%2f`, `%2F` and an unescaped `+` all read as a client signed them.
/// Never normalized: `//` and `.` stay.
fn canonical_uri(path: &str) -> String {
    if path.is_empty() {
        return "/".into();
    }
    path.split('/')
        .map(|s| encode(&crate::swap::decode(s)))
        .collect::<Vec<_>>()
        .join("/")
}

/// **The canonical URI as every AWS API but S3's reads it** (part 2): the
/// path normalized -- `.` and `..` walked, `//` one -- and each segment, as
/// sent, encoded again, so an escape is escaped twice.
fn canonical_uri_aws(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for s in path.split('/') {
        match s {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let last = if path.ends_with('/') && !out.is_empty() {
        "/"
    } else {
        ""
    };
    let segs: Vec<String> = out.iter().map(|s| encode(s.as_bytes())).collect();
    format!("/{}{last}", segs.join("/"))
}

/// **The canonical query**: each name and value decoded and encoded again,
/// sorted, `=` after a name with no value.
fn canonical_query(query: Option<&str>) -> String {
    let mut pairs: Vec<(String, String)> = query
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (
                encode(&crate::swap::decode(k)),
                encode(&crate::swap::decode(v)),
            )
        })
        .collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// A header's values as signed: each trimmed, its runs of spaces one, and
/// joined with `,`. `None` when it isn't on the request.
fn header_value(headers: &HeaderMap, name: &str) -> Option<Vec<u8>> {
    let values: Vec<&HeaderValue> = headers.get_all(name).iter().collect();
    if values.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        let mut space = false;
        for &b in v.as_bytes().trim_ascii() {
            if b == b' ' || b == b'\t' {
                space = true;
                continue;
            }
            if space {
                out.push(b' ');
                space = false;
            }
            out.push(b);
        }
    }
    Some(out)
}

/// **The canonical request** for `signed` of `headers`, as `service` reads
/// it, or `None` if one of them isn't there.
fn canonical(
    service: &str,
    method: &str,
    uri: &Uri,
    headers: &HeaderMap,
    signed: &[String],
    payload: &str,
) -> Option<Vec<u8>> {
    let mut c = Vec::new();
    c.extend_from_slice(method.as_bytes());
    c.push(b'\n');
    let path = if service == "s3" {
        canonical_uri(uri.path())
    } else {
        canonical_uri_aws(uri.path())
    };
    c.extend_from_slice(path.as_bytes());
    c.push(b'\n');
    c.extend_from_slice(canonical_query(uri.query()).as_bytes());
    c.push(b'\n');
    for name in signed {
        c.extend_from_slice(name.as_bytes());
        c.push(b':');
        c.extend_from_slice(&header_value(headers, name)?);
        c.push(b'\n');
    }
    c.push(b'\n');
    c.extend_from_slice(signed.join(";").as_bytes());
    c.push(b'\n');
    c.extend_from_slice(payload.as_bytes());
    Some(c)
}

/// Not `vilago_core::hex::encode`: this crate doesn't depend on
/// vilago-core, which brings sqlite along (#1615).
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256_hex(b: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, b).as_ref())
}

/// **The signing key**: `AWS4<secret>`, then the date, region, service and
/// `aws4_request`, each an HMAC of the last.
fn signing_key(secret: &str, a: &Auth) -> hmac::Key {
    let mut k = format!("AWS4{secret}").into_bytes();
    for part in [&a.date, &a.region, &a.service, "aws4_request"] {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &k);
        k = hmac::sign(&key, part.as_bytes()).as_ref().to_vec();
    }
    hmac::Key::new(hmac::HMAC_SHA256, &k)
}

fn sign(key: &hmac::Key, string_to_sign: &str) -> String {
    hex(hmac::sign(key, string_to_sign.as_bytes()).as_ref())
}

/// **The signature `secret` makes** of `canonical`, at `amz_date`.
fn signature(secret: &str, a: &Auth, amz_date: &str, canonical: &[u8]) -> String {
    let sts = format!(
        "{ALGORITHM}\n{amz_date}\n{}\n{}",
        a.scope(),
        sha256_hex(canonical)
    );
    sign(&signing_key(secret, a), &sts)
}

/// **The `Authorization` a tool sends**: by `key_id` with `secret`, over
/// `signed` of `headers` and `payload` (the body's hash, or what
/// `x-amz-content-sha256` says), at `amz_date`, for `service` in `region`.
/// `None` if a signed header isn't there.
#[allow(clippy::too_many_arguments)]
fn authorization(
    secret: &str,
    key_id: &str,
    region: &str,
    service: &str,
    method: &str,
    uri: &Uri,
    headers: &HeaderMap,
    signed: &[String],
    amz_date: &str,
    payload: &str,
) -> Option<String> {
    let a = Auth {
        key_id: key_id.into(),
        date: amz_date.get(..8)?.into(),
        region: region.into(),
        service: service.into(),
        signed: signed.to_vec(),
        signature: String::new(),
    };
    let c = canonical(service, method, uri, headers, &a.signed, payload)?;
    let sig = signature(secret, &a, amz_date, &c);
    Some(format!(
        "{ALGORITHM} Credential={key_id}/{}, SignedHeaders={}, Signature={sig}",
        a.scope(),
        signed.join(";")
    ))
}

/// **A request of the harness's own, signed as a tool signs it** (#1935
/// section 3, step 1): `call_api` on a SigV4 connection, signed by its key
/// id with `secret`, the placeholder, so the way out finds the placeholder
/// made it and signs it again with the real key ([`resign`]), as it does
/// `aws`'s and `rclone`'s. It signs `host`, `content-type` and every
/// `x-amz-*` header `headers` has, over `body`'s hash. Returns the headers
/// to add: `x-amz-date`, S3's `x-amz-content-sha256`, and `Authorization`.
/// `None` for an address with no host, a header that isn't one, or a scope
/// the way out wouldn't take back as a tool's ([`parse`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn sign_as_harness(
    secret: &str,
    key_id: &str,
    region: &str,
    service: &str,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    amz_date: &str,
) -> Option<Vec<(String, String)>> {
    let uri: Uri = url.parse().ok()?;
    // As the client sends it: a port only where the address names one.
    let host = match uri.port_u16() {
        Some(p) => format!("{}:{p}", uri.host()?),
        None => uri.host()?.to_string(),
    };
    let mut h = HeaderMap::new();
    for (k, v) in headers {
        let name = HeaderName::from_bytes(k.to_ascii_lowercase().as_bytes()).ok()?;
        h.append(name, HeaderValue::from_str(v).ok()?);
    }
    h.insert(HOST, HeaderValue::from_str(&host).ok()?);
    let payload = sha256_hex(body);
    let mut added = vec![("x-amz-date".to_string(), amz_date.to_string())];
    // S3 wants the payload's hash said; AWS's other APIs hash the body.
    if service == "s3" {
        added.push(("x-amz-content-sha256".into(), payload.clone()));
    }
    for (k, v) in &added {
        h.insert(
            HeaderName::from_bytes(k.as_bytes()).ok()?,
            HeaderValue::from_str(v).ok()?,
        );
    }
    let mut signed: Vec<String> = h
        .keys()
        .map(|k| k.as_str().to_string())
        .filter(|k| k == "host" || k == "content-type" || k.starts_with("x-amz-"))
        .collect();
    signed.sort();
    let v = authorization(
        secret, key_id, region, service, method, &uri, &h, &signed, amz_date, &payload,
    )?;
    parse(&v)?;
    added.push(("authorization".into(), v));
    Some(added)
}

/// **The header that asks the way out for a link** (#1935 section 3, step
/// 4): sent with an address presigned with a connection's placeholder, as
/// `X-Vilago-Link: share`, it's answered with that address signed with the
/// real key ([`link`]), and nothing goes to the service.
pub(crate) const LINK_HEADER: &str = "x-vilago-link";
/// **The longest a link lasts**: a day (Yuki on t12868).
pub(crate) const LINK_MAX: u64 = 86_400;
/// The query parameters a presigned address is signed with.
const PRESIGNING: [&str; 6] = [
    "x-amz-algorithm",
    "x-amz-credential",
    "x-amz-date",
    "x-amz-expires",
    "x-amz-signedheaders",
    "x-amz-signature",
];
/// **What else a link may say**: S3's overrides of its answer's headers, an
/// object's version, and the operation's name SDKs add (`x-id=GetObject`).
/// Nothing that names another resource -- `acl`, `tagging`, an upload's
/// parts -- nor `x-amz-request-payer`, which bills the signer for someone
/// else's bucket.
const LINK_ALSO: [&str; 8] = [
    "response-cache-control",
    "response-content-disposition",
    "response-content-encoding",
    "response-content-language",
    "response-content-type",
    "response-expires",
    "versionid",
    "x-id",
];
/// **What a link is made for**: a download, its headers alone, an upload.
const LINK_METHODS: [&str; 3] = ["GET", "HEAD", "PUT"];

/// **A link the way out made** ([`link`]): not yet ruled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    pub(crate) connection: String,
    /// What its placeholder signed it for: `GET`, `HEAD` or `PUT`.
    pub(crate) method: String,
    /// How long it lasts, in seconds.
    pub(crate) expires: u64,
    /// **The address, signed with the real key**: a credential while it
    /// lasts, so never logged.
    pub(crate) url: String,
}

impl Link {
    /// **What it is, for Setup's list of calls** (the log line's
    /// operation): `s3:link to download for 1 hour`.
    pub(crate) fn said(&self) -> String {
        let what = if self.method == "PUT" {
            "upload"
        } else {
            "download"
        };
        let s = self.expires;
        let (n, unit) = if s.is_multiple_of(3600) {
            (s / 3600, "hour")
        } else if s.is_multiple_of(60) {
            (s / 60, "minute")
        } else {
            (s, "second")
        };
        let plural = if n == 1 { "" } else { "s" };
        format!("s3:link to {what} for {n} {unit}{plural}")
    }
}

/// **A query's pairs**, each name decoded and lower-cased, as it came.
fn query_pairs(query: Option<&str>) -> Vec<(String, &str)> {
    query
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (
                String::from_utf8_lossy(&crate::swap::decode(k)).to_ascii_lowercase(),
                v,
            )
        })
        .collect()
}

/// **The entry whose key presigned `uri`**, by its `X-Amz-Credential`'s key
/// id.
fn presigned_by<'e>(uri: &Uri, entries: &[&'e Entry]) -> Option<&'e Entry> {
    query_pairs(uri.query())
        .into_iter()
        .filter(|(k, _)| k == "x-amz-credential")
        .find_map(|(_, v)| {
            let c = String::from_utf8_lossy(&crate::swap::decode(v)).into_owned();
            let id = c.split('/').next()?.to_string();
            entries
                .iter()
                .copied()
                .find(|e| e.sigv4.as_ref().is_some_and(|s| s.key_id == id))
        })
}

/// **An address presigned by `key_id` with `secret`** for `method`, at
/// `amz_date`, lasting `expires` seconds, as AWS's tools presign one: the
/// address's own query kept, the signing parameters after it, `host` the
/// only header signed, the payload unsigned. `None` for an address with no
/// host, or one that already says how it's signed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn presign(
    secret: &str,
    key_id: &str,
    region: &str,
    service: &str,
    method: &str,
    url: &str,
    amz_date: &str,
    expires: u64,
) -> Option<String> {
    let uri: Uri = url.parse().ok()?;
    let scheme = uri.scheme_str()?;
    let host = match uri.port_u16() {
        Some(p) => format!("{}:{p}", uri.host()?),
        None => uri.host()?.to_string(),
    };
    if query_pairs(uri.query())
        .iter()
        .any(|(k, _)| PRESIGNING.contains(&k.as_str()))
    {
        return None;
    }
    let a = Auth {
        key_id: key_id.into(),
        date: amz_date.get(..8)?.into(),
        region: region.into(),
        service: service.into(),
        signed: vec!["host".into()],
        signature: String::new(),
    };
    let mut q: Vec<String> = uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    q.push(format!("X-Amz-Algorithm={ALGORITHM}"));
    q.push(format!(
        "X-Amz-Credential={}",
        encode(format!("{key_id}/{}", a.scope()).as_bytes())
    ));
    q.push(format!("X-Amz-Date={amz_date}"));
    q.push(format!("X-Amz-Expires={expires}"));
    q.push("X-Amz-SignedHeaders=host".into());
    let query = q.join("&");
    let path = uri.path();
    let at: Uri = format!("{path}?{query}").parse().ok()?;
    let mut h = HeaderMap::new();
    h.insert(HOST, HeaderValue::from_str(&host).ok()?);
    let c = canonical(service, method, &at, &h, &a.signed, "UNSIGNED-PAYLOAD")?;
    let sig = signature(secret, &a, amz_date, &c);
    Some(format!(
        "{scheme}://{host}{path}?{query}&X-Amz-Signature={sig}"
    ))
}

/// **Whether `host` is a bucket's own**, its name in front of the
/// connection's host (`photos.<account>.r2.cloudflarestorage.com`) or of
/// S3's at AWS (`photos.s3.us-east-1.amazonaws.com`), so a path names a key
/// alone there. **At AWS, by its name alone**, whatever the connection
/// lists.
fn bucket_host(hosts: &[String], host: &str) -> bool {
    if let Some(rest) = host.strip_suffix(".amazonaws.com") {
        let l: Vec<&str> = rest.split('.').collect();
        return match l.as_slice() {
            [b, "s3"] => crate::aws::bucket(b),
            [b, "s3", r] => crate::aws::bucket(b) && crate::aws::region(r),
            _ => false,
        };
    }
    host.split_once('.')
        .is_some_and(|(b, rest)| crate::aws::bucket(b) && hosts.iter().any(|h| h == rest))
}

/// **Whether `path` at `host` names one stored object**: `/bucket/key`, or
/// `/key` at a bucket's own host. Never a bucket or a listing, a key that
/// ends in `/`, nor a `.` or `..` that a browser would walk before it
/// asks. At AWS, only at S3's endpoints.
fn one_object(hosts: &[String], host: &str, path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    let walked = rest.split('/').any(|s| {
        let d = crate::swap::decode(s);
        d == b"." || d == b".."
    });
    if walked || rest.ends_with('/') {
        return false;
    }
    let at_aws = host.ends_with(".amazonaws.com");
    if at_aws && crate::aws::scope(host).is_none_or(|(s, _)| s != "s3") {
        return false;
    }
    if bucket_host(hosts, host) {
        return !rest.is_empty();
    }
    rest.split_once('/')
        .is_some_and(|(bucket, key)| !bucket.is_empty() && !key.is_empty())
}

/// **A link asked for** (#1935 section 3, step 4): a request saying
/// [`LINK_HEADER`] at `host`, whose address one of `entries`' keys
/// presigned with its placeholder. **What's made** is the same address
/// signed with the real key at `amz_date`, lasting as long as it says, so
/// someone outside vilago can use it: the way out answers with it and sends
/// nothing. `authority` is the host as signed, its port where it isn't
/// 443's.
///
/// `Ok(None)` for a request with no such header: a presigned address
/// without it is [`resign`]'s to refuse. `Err` with why, in words an agent
/// can act on, for one that can't be made: not its placeholder's
/// signature, more than one stored object, a query a link can't carry, or
/// longer than [`LINK_MAX`]. **Not ruled here**: the way out rules its
/// method and path as that request's own.
pub(crate) fn link(
    host: &str,
    authority: &str,
    uri: &Uri,
    sent: &HeaderMap,
    entries: &[&Entry],
    amz_date: &str,
) -> Result<Option<Link>, String> {
    let Some(asked) = sent.get(LINK_HEADER) else {
        return Ok(None);
    };
    if !asked.as_bytes().trim_ascii().eq_ignore_ascii_case(b"share") {
        return Err("X-Vilago-Link says share, and nothing else".into());
    }
    let Some(e) = presigned_by(uri, entries) else {
        return Err(
            "X-Vilago-Link: share goes with an address presigned with one of this turn's \
             connections' keys: have its tool presign it (aws s3 presign, with the placeholder \
             it's given), or ask call_api for it with this header, and send that"
                .into(),
        );
    };
    let c = &e.connection;
    let mut signing: Vec<(&str, &str)> = Vec::new();
    for (k, v) in query_pairs(uri.query()) {
        if let Some(name) = PRESIGNING.iter().copied().find(|p| *p == k.as_str()) {
            if signing.iter().any(|(n, _)| *n == name) {
                return Err(format!("{c}: its address says {k} twice"));
            }
            signing.push((name, v));
        } else if !LINK_ALSO.contains(&k.as_str()) {
            return Err(format!(
                "{c}: a link is to one stored file, and {k} isn't something it may say: only \
                 response-content-type and the other response-* overrides, versionId and x-id"
            ));
        }
    }
    let said = |name: &str| {
        signing
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| String::from_utf8_lossy(&crate::swap::decode(v)).into_owned())
    };
    let malformed = || format!("{c}: its address isn't presigned as AWS's tools presign one");
    let algorithm = said("x-amz-algorithm").ok_or_else(malformed)?;
    if algorithm != ALGORITHM {
        return Err(format!(
            "{c}: a link is signed with {ALGORITHM}, and this one says {algorithm}"
        ));
    }
    let a = parse(&format!(
        "{ALGORITHM} Credential={}, SignedHeaders={}, Signature={}",
        said("x-amz-credential").ok_or_else(malformed)?,
        said("x-amz-signedheaders").ok_or_else(malformed)?,
        said("x-amz-signature").ok_or_else(malformed)?,
    ))
    .ok_or_else(malformed)?;
    if a.service != "s3" {
        return Err(format!(
            "{c}: a link is to one stored file, through S3's API, and this address is signed for \
             {}",
            a.service
        ));
    }
    if a.signed != ["host"] {
        return Err(format!(
            "{c}: a link signs host alone, so whoever has it needs nothing else, and this one \
             signs {}",
            a.signed.join(", ")
        ));
    }
    let their_date = said("x-amz-date")
        .filter(|d| d.len() == 16 && d.starts_with(&a.date))
        .ok_or_else(malformed)?;
    let expires: u64 = said("x-amz-expires")
        .filter(|s| !s.is_empty() && s.len() <= 9 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .ok_or_else(malformed)?;
    if !(1..=LINK_MAX).contains(&expires) {
        return Err(format!(
            "{c}: a link lasts a day at most, {LINK_MAX} seconds, and this one asks for \
             {expires}: presign it again with --expires-in {LINK_MAX} or less"
        ));
    }
    if !one_object(&e.hosts, host, uri.path()) {
        return Err(format!(
            "{c}: a link is to one stored file, /bucket/key or /key at its bucket's host, and \
             {} isn't one",
            uri.path()
        ));
    }
    // **The rest of its query, as it came**, which the link keeps.
    let kept: Vec<&str> = uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .filter(|p| {
            let k = p.split_once('=').map_or(*p, |(k, _)| k);
            let k = String::from_utf8_lossy(&crate::swap::decode(k)).to_ascii_lowercase();
            !PRESIGNING.contains(&k.as_str())
        })
        .collect();
    let without_signature: Vec<&str> = uri
        .query()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .filter(|p| {
            let k = p.split_once('=').map_or(*p, |(k, _)| k);
            !crate::swap::decode(k).eq_ignore_ascii_case(b"x-amz-signature")
        })
        .collect();
    // **What its placeholder signed it for**, which the link is.
    let at: Uri = format!("{}?{}", uri.path(), without_signature.join("&"))
        .parse()
        .map_err(|_| malformed())?;
    let mut h = HeaderMap::new();
    h.insert(
        HOST,
        HeaderValue::from_str(authority).map_err(|_| malformed())?,
    );
    let method = LINK_METHODS
        .iter()
        .find(|m| {
            canonical("s3", m, &at, &h, &a.signed, "UNSIGNED-PAYLOAD")
                .is_some_and(|cr| signature(&e.placeholder, &a, &their_date, &cr) == a.signature)
        })
        .ok_or_else(|| {
            format!(
                "{c}: its signature isn't one its placeholder makes for GET, HEAD or PUT, so no \
                 link is made (does the tool presign with the placeholder in \
                 AWS_SECRET_ACCESS_KEY, for a download or an upload?)"
            )
        })?;
    let mut base = format!("https://{authority}{}", uri.path());
    if !kept.is_empty() {
        base.push('?');
        base.push_str(&kept.join("&"));
    }
    let url = presign(
        e.secret.expose(),
        &a.key_id,
        &a.region,
        &a.service,
        method,
        &base,
        amz_date,
        expires,
    )
    .ok_or_else(malformed)?;
    Ok(Some(Link {
        connection: c.clone(),
        method: method.to_string(),
        expires,
        url,
    }))
}

/// **Its chunks, signed again** (`STREAMING-AWS4-HMAC-SHA256-PAYLOAD`): the
/// real signing key, and the signature the next chunk's chains from.
pub(crate) struct Chunks {
    key: hmac::Key,
    amz_date: String,
    scope: String,
    prev: String,
}

/// **A request signed with a SigV4 connection's key**: whose, and its
/// chunks where they're signed too.
pub(crate) struct Signed {
    pub(crate) connection: String,
    pub(crate) chunks: Option<Chunks>,
}

/// **Whether `host` is `e`'s, or one of its buckets' on it**: S3's
/// virtual-hosted addresses put a bucket's name, one DNS label
/// ([`crate::aws::bucket`]), in front of a host
/// (`photos.s3.us-east-1.amazonaws.com`). **A SigV4 entry on AWS's own
/// domain** serves AWS's API endpoints under it (part 2,
/// [`crate::aws::endpoint`]), and no other name there.
pub(crate) fn serves(e: &Entry, host: &str) -> bool {
    if e.hosts.iter().any(|h| h == host) {
        return true;
    }
    e.sigv4.is_some() && signs_for(&e.hosts, host)
}

/// **Where a SigV4 entry on `hosts` signs beyond them** ([`serves`]): AWS's
/// API endpoints, where its host is AWS's own domain, and a bucket's name
/// in front of one of them. The harness's `call_api` asks the same.
pub(crate) fn signs_for(hosts: &[String], host: &str) -> bool {
    if hosts.iter().any(|h| h == host) {
        return true;
    }
    if hosts.iter().any(|h| h == crate::aws::DOMAIN) && crate::aws::endpoint(host).is_some() {
        return true;
    }
    host.split_once('.')
        .is_some_and(|(bucket, rest)| crate::aws::bucket(bucket) && hosts.iter().any(|h| h == rest))
}

/// **The service a request is signed for**, by whichever key: its
/// `Authorization`'s scope, or a presigned address's `X-Amz-Credential`
/// (part 2). `None` when it isn't signed, or names two.
pub(crate) fn service_of(headers: &HeaderMap, query: Option<&str>) -> Option<String> {
    let mut found: Vec<String> = headers
        .get_all(AUTHORIZATION)
        .iter()
        .filter_map(|v| parse(v.to_str().ok()?))
        .map(|a| a.service)
        .collect();
    for p in query.unwrap_or("").split('&') {
        if let Some((k, v)) = p.split_once('=') {
            if crate::swap::decode(k).eq_ignore_ascii_case(b"x-amz-credential") {
                let c = String::from_utf8_lossy(&crate::swap::decode(v)).into_owned();
                found.push(c.split('/').nth(3).unwrap_or("").to_string());
            }
        }
    }
    found.sort();
    found.dedup();
    match found.as_slice() {
        [s] if !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') =>
        {
            Some(s.clone())
        }
        _ => None,
    }
}

/// **Whether a request is signed with one of `entries`' keys and doesn't
/// say its payload's hash** (part 2): its body is read and hashed before
/// it's signed again ([`resign`]'s `body`).
pub(crate) fn hashes_body(sent: &HeaderMap, entries: &[&Entry]) -> bool {
    !sent.contains_key("x-amz-content-sha256")
        && sent
            .get_all(AUTHORIZATION)
            .iter()
            .filter_map(|v| parse(v.to_str().ok()?))
            .any(|a| {
                entries
                    .iter()
                    .any(|e| e.sigv4.as_ref().is_some_and(|s| s.key_id == a.key_id))
            })
}

/// **`out` signed again with the real secret** of the SigV4 entry whose
/// access key id signed it, checked against `sent`, the headers as the tool
/// sent them. `body` is the body, read where [`hashes_body`] says it's
/// signed over its hash. `Ok(None)` when no entry here signed it; `Err`
/// with why, in words an agent can act on, when one did but it can't be
/// signed again.
pub(crate) fn resign(
    method: &str,
    uri: &Uri,
    sent: &HeaderMap,
    out: &mut HeaderMap,
    entries: &[&Entry],
    body: Option<&[u8]>,
) -> Result<Option<Signed>, String> {
    let ours = |key_id: &str| {
        entries
            .iter()
            .copied()
            .find(|e| e.sigv4.as_ref().is_some_and(|s| s.key_id == key_id))
    };
    let auths: Vec<&HeaderValue> = sent.get_all(AUTHORIZATION).iter().collect();
    let parsed = auths
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|v| parse(v).filter(|a| ours(&a.key_id).is_some()));
    let Some(a) = parsed else {
        // **A presigned address of its key** says its signature in the
        // query: it's never sent from here, but made into a link when
        // asked (#1935 section 3, step 4; [`link`]).
        if presigned_by(uri, entries).is_some() {
            return Err(format!(
                "a presigned address of a connection's key isn't sent from here, since its \
                 signature is the placeholder's. To use it yourself, send the request itself, \
                 signed with its placeholder. To share one file with someone outside vilago, send \
                 its https:// address with the header X-Vilago-Link: share: the answer is the \
                 link, signed with the real key, for a day at most ({LINK_MAX} seconds)"
            ));
        }
        return Ok(None);
    };
    let e = ours(&a.key_id).expect("found");
    if auths.len() > 1 {
        return Err(format!(
            "{}: a request signs with one Authorization header",
            e.connection
        ));
    }
    // **Its payload's hash, as it says it or as its body is** (part 2).
    let said = sent.contains_key("x-amz-content-sha256");
    let payload = match (said, body) {
        (true, _) => sent
            .get("x-amz-content-sha256")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .ok_or_else(|| format!("{}: its x-amz-content-sha256 isn't text", e.connection))?,
        (false, Some(b)) => sha256_hex(b),
        (false, None) => {
            return Err(format!(
                "{}: a request without x-amz-content-sha256 is signed again over its body, \
                 and its body wasn't read",
                e.connection
            ))
        }
    };
    let streaming = payload == STREAMING;
    let hashed = payload.len() == 64 && payload.bytes().all(|b| b.is_ascii_hexdigit());
    if !(hashed || streaming || UNSIGNED.contains(&payload.as_str())) {
        return Err(format!(
            "{}: its payload, {payload}, isn't signed again yet: unsigned, hashed, or \
             {STREAMING} is",
            e.connection
        ));
    }
    let amz_date = sent
        .get("x-amz-date")
        .and_then(|v| v.to_str().ok())
        .filter(|d| d.len() == 16 && d.starts_with(&a.date))
        .map(str::to_string)
        .ok_or_else(|| {
            format!(
                "{}: its x-amz-date is missing or isn't its credential's day",
                e.connection
            )
        })?;
    // **The placeholder made it**, or it's sent as nothing of the key's.
    let as_sent = canonical(&a.service, method, uri, sent, &a.signed, &payload);
    let theirs = as_sent.map(|c| signature(&e.placeholder, &a, &amz_date, &c));
    if theirs.as_deref() != Some(a.signature.as_str()) {
        return Err(format!(
            "{}: its signature isn't one its placeholder makes, so it can't be signed again \
             (does the tool sign with the placeholder in AWS_SECRET_ACCESS_KEY, and send what \
             it signed?)",
            e.connection
        ));
    }
    // **The same headers, but any the way out took off**, which must leave
    // what AWS needs signed: the payload's hash where it's said.
    let signed: Vec<String> = a
        .signed
        .iter()
        .filter(|h| out.contains_key(h.as_str()))
        .cloned()
        .collect();
    let needs: &[&str] = if said {
        &["host", "x-amz-date", "x-amz-content-sha256"]
    } else {
        &["host", "x-amz-date"]
    };
    for need in needs {
        if !signed.iter().any(|h| h == need) {
            return Err(format!(
                "{}: its signature doesn't cover {need}",
                e.connection
            ));
        }
    }
    let c = canonical(&a.service, method, uri, out, &signed, &payload).expect("each one is there");
    let real = e.secret.expose();
    let fresh = signature(real, &a, &amz_date, &c);
    let mut v = HeaderValue::from_str(&format!(
        "{ALGORITHM} Credential={}/{}, SignedHeaders={}, Signature={fresh}",
        a.key_id,
        a.scope(),
        signed.join(";")
    ))
    .map_err(|_| format!("{}: its key id can't go in a header", e.connection))?;
    v.set_sensitive(true);
    out.insert(AUTHORIZATION, v);
    Ok(Some(Signed {
        connection: e.connection.clone(),
        chunks: streaming.then(|| Chunks {
            key: signing_key(real, &a),
            amz_date,
            scope: a.scope(),
            prev: fresh,
        }),
    }))
}

/// **An upload's body with each chunk signed again** as it passes: a chunk
/// is held until its data is all here, hashed, and sent with its new
/// signature in place of the old, one of the same length, so the body's is
/// unchanged. **One that can't be read ends the body there**, so the
/// request fails rather than send a chunk it didn't sign.
pub(crate) struct Rechunked<B> {
    inner: B,
    buf: BytesMut,
    chunks: Chunks,
    /// The last chunk, of no data, is sent: nothing may follow it.
    ended: bool,
    /// The body is cut off: what's left is never sent.
    cut: bool,
}

impl<B> Rechunked<B> {
    pub(crate) fn new(inner: B, chunks: Chunks) -> Self {
        Rechunked {
            inner,
            buf: BytesMut::new(),
            chunks,
            ended: false,
            cut: false,
        }
    }

    /// **The next whole chunk in `buf`, signed again**: `Ok(None)` until
    /// one is all here, `Err` for one that can't be read.
    fn next_chunk(&mut self) -> Result<Option<Bytes>, ()> {
        let line_end = match self.buf.windows(2).position(|w| w == b"\r\n") {
            Some(i) => i,
            None if self.buf.len() > CHUNK_LINE_MAX => return Err(()),
            None => return Ok(None),
        };
        let line = std::str::from_utf8(&self.buf[..line_end]).map_err(|_| ())?;
        let (size_hex, sig) = line.split_once(";chunk-signature=").ok_or(())?;
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| ())?;
        if size > CHUNK_MAX
            || size_hex.is_empty()
            || sig.len() != 64
            || !sig.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(());
        }
        let size_hex = size_hex.to_string();
        let whole = line_end + 2 + size + 2;
        if self.buf.len() < whole {
            return Ok(None);
        }
        if &self.buf[whole - 2..whole] != b"\r\n" {
            return Err(());
        }
        let chunk = self.buf.split_to(whole);
        let data = &chunk[line_end + 2..whole - 2];
        let c = &mut self.chunks;
        let sts = format!(
            "{ALGORITHM}-PAYLOAD\n{}\n{}\n{}\n{EMPTY_SHA256}\n{}",
            c.amz_date,
            c.scope,
            c.prev,
            sha256_hex(data)
        );
        c.prev = sign(&c.key, &sts);
        let mut out = BytesMut::with_capacity(chunk.len());
        out.extend_from_slice(format!("{size_hex};chunk-signature={}\r\n", c.prev).as_bytes());
        out.extend_from_slice(data);
        out.extend_from_slice(b"\r\n");
        if size == 0 {
            self.ended = true;
        }
        Ok(Some(out.freeze()))
    }
}

impl<B> HttpBody for Rechunked<B>
where
    B: HttpBody<Data = Bytes> + Unpin,
{
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, B::Error>>> {
        let this = &mut *self;
        loop {
            if this.cut {
                return Poll::Ready(None);
            }
            if this.ended {
                // **Nothing after the last chunk**: what follows is cut.
                if !this.buf.is_empty() {
                    this.cut = true;
                }
                return Poll::Ready(None);
            }
            match this.next_chunk() {
                Ok(Some(b)) => return Poll::Ready(Some(Ok(Frame::data(b)))),
                Ok(None) => {}
                Err(()) => {
                    this.cut = true;
                    return Poll::Ready(None);
                }
            }
            match Pin::new(&mut this.inner).poll_frame(cx) {
                Poll::Ready(Some(Ok(f))) => {
                    if let Ok(d) = f.into_data() {
                        this.buf.extend_from_slice(&d);
                    }
                }
                Poll::Ready(Some(Err(e))) => return Poll::Ready(Some(Err(e))),
                // **Ended mid-chunk**: never sent.
                Poll::Ready(None) => {
                    this.cut = true;
                    return Poll::Ready(None);
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.cut || (self.ended && self.buf.is_empty())
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// **A request signed as a tool signs it** (for the way out's own tests):
/// `headers` gets `Authorization` for `signed` of them, by `key_id` with
/// `secret`, at `amz_date`, in `region`'s S3.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn sign_as_tool(
    secret: &str,
    key_id: &str,
    region: &str,
    method: &str,
    uri: &Uri,
    headers: &mut HeaderMap,
    signed: &[&str],
    amz_date: &str,
) {
    sign_for(
        secret, key_id, region, "s3", method, uri, headers, signed, amz_date, b"",
    );
}

/// **A request signed as a tool signs it for `service`** (for the way
/// out's own tests): over its `x-amz-content-sha256`, or where it has none
/// over `body`'s hash, as every AWS API but S3's is (part 2).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn sign_for(
    secret: &str,
    key_id: &str,
    region: &str,
    service: &str,
    method: &str,
    uri: &Uri,
    headers: &mut HeaderMap,
    signed: &[&str],
    amz_date: &str,
    body: &[u8],
) {
    let payload = headers
        .get("x-amz-content-sha256")
        .map_or_else(|| sha256_hex(body), |v| v.to_str().unwrap().to_string());
    let signed: Vec<String> = signed.iter().map(|s| s.to_string()).collect();
    let v = authorization(
        secret, key_id, region, service, method, uri, headers, &signed, amz_date, &payload,
    )
    .unwrap();
    headers.insert(AUTHORIZATION, HeaderValue::from_str(&v).unwrap());
}

/// **Whether `secret` made the signature on what arrived** (for the way
/// out's own tests): its `Authorization` over the headers it names.
#[cfg(test)]
pub(crate) fn made_by(secret: &str, method: &str, uri: &Uri, headers: &HeaderMap) -> bool {
    made_over(secret, method, uri, headers, b"")
}

/// [`made_by`], over `body`'s hash where it says none (part 2).
#[cfg(test)]
pub(crate) fn made_over(
    secret: &str,
    method: &str,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> bool {
    let Some(a) = headers
        .get(AUTHORIZATION)
        .and_then(|v| parse(v.to_str().ok()?))
    else {
        return false;
    };
    let payload = headers
        .get("x-amz-content-sha256")
        .map_or_else(|| sha256_hex(body), |v| v.to_str().unwrap().to_string());
    let date = headers["x-amz-date"].to_str().unwrap();
    canonical(&a.service, method, uri, headers, &a.signed, &payload)
        .is_some_and(|c| signature(secret, &a, date, &c) == a.signature)
}

/// **`data` as signed chunks** chained from the signature on `headers`,
/// with `secret` (for the way out's own tests): what a tool sends, or
/// what should arrive.
#[cfg(test)]
pub(crate) fn chunked_as(secret: &str, headers: &HeaderMap, data: &[&[u8]]) -> Vec<u8> {
    let a = parse(headers[AUTHORIZATION].to_str().unwrap()).unwrap();
    let date = headers["x-amz-date"].to_str().unwrap();
    let key = signing_key(secret, &a);
    let mut prev = a.signature.clone();
    let mut out = Vec::new();
    for d in data {
        let sts = format!(
            "{ALGORITHM}-PAYLOAD\n{date}\n{}\n{prev}\n{EMPTY_SHA256}\n{}",
            a.scope(),
            sha256_hex(d)
        );
        prev = sign(&key, &sts);
        out.extend_from_slice(format!("{:x};chunk-signature={prev}\r\n", d.len()).as_bytes());
        out.extend_from_slice(d);
        out.extend_from_slice(b"\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Rule, Secret, SigV4};
    use http_body_util::{BodyExt as _, Full};

    /// AWS's example keys, from its SigV4 documentation.
    const KEY_ID: &str = "AKIAIOSFODNN7EXAMPLE";
    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
    const PLACEHOLDER: &str = "vilago-secret:s3";

    fn entry(secret: &str, placeholder: &str) -> Entry {
        Entry {
            connection: "s3".into(),
            placeholder: placeholder.into(),
            secret: Secret::new(secret),
            hosts: vec![
                "s3.amazonaws.com".into(),
                "examplebucket.s3.amazonaws.com".into(),
            ],
            placements: vec![],
            private_host: None,
            rule: Rule::Free,
            reads: vec![],
            reads_with_keys: vec![],
            changes: vec![],
            graphql: None,
            nobody_to_ask: false,
            token_endpoint: None,
            jwt: false,
            others_writing: vec![],
            sigv4: Some(SigV4 {
                key_id: KEY_ID.into(),
            }),
            money: Vec::new(),
            all_money: false,
            stores: Vec::new(),
            storable: false,
            swap_only: None,
            refuses: None,
        }
    }

    fn headers(h: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in h {
            m.append(
                hyper::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        m
    }

    fn auth_of(h: &HeaderMap) -> Auth {
        parse(h[AUTHORIZATION].to_str().unwrap()).unwrap()
    }

    /// **A request signed with `secret`** at AWS's example time, as a tool
    /// signs it.
    fn signed_with(
        secret: &str,
        method: &str,
        uri: &Uri,
        h: &[(&str, &str)],
        signed: &[&str],
        payload: &str,
    ) -> HeaderMap {
        let mut m = headers(h);
        let a = Auth {
            key_id: KEY_ID.into(),
            date: "20130524".into(),
            region: "us-east-1".into(),
            service: "s3".into(),
            signed: signed.iter().map(|s| s.to_string()).collect(),
            signature: String::new(),
        };
        let c = canonical("s3", method, uri, &m, &a.signed, payload).unwrap();
        let sig = signature(secret, &a, "20130524T000000Z", &c);
        m.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!(
                "{ALGORITHM} Credential={KEY_ID}/{}, SignedHeaders={}, Signature={sig}",
                a.scope(),
                signed.join(";")
            ))
            .unwrap(),
        );
        m
    }

    const GET_HEADERS: [(&str, &str); 4] = [
        ("host", "examplebucket.s3.amazonaws.com"),
        ("range", "bytes=0-9"),
        (
            "x-amz-content-sha256",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        ("x-amz-date", "20130524T000000Z"),
    ];
    const GET_SIGNED: [&str; 4] = ["host", "range", "x-amz-content-sha256", "x-amz-date"];

    /// **AWS's GET Object example** (S3's SigV4 documentation, "Example:
    /// GET Object"): this signs it as AWS does, with the signature AWS
    /// shows.
    #[test]
    fn aws_s_get_object_example_signs_as_aws_shows() {
        let uri: Uri = "/test.txt".parse().unwrap();
        let h = signed_with(
            SECRET,
            "GET",
            &uri,
            &GET_HEADERS,
            &GET_SIGNED,
            GET_HEADERS[2].1,
        );
        assert_eq!(
            auth_of(&h).signature,
            "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    /// **Signed with the placeholder, it leaves signed with the real key**:
    /// the signature AWS's example shows, the same key id and scope, and
    /// the same headers less one the way out took off.
    #[test]
    fn a_request_the_placeholder_signed_is_signed_again_with_the_real_key() {
        let uri: Uri = "/test.txt".parse().unwrap();
        let e = entry(SECRET, PLACEHOLDER);
        let sent = signed_with(
            PLACEHOLDER,
            "GET",
            &uri,
            &GET_HEADERS,
            &GET_SIGNED,
            GET_HEADERS[2].1,
        );
        let mut out = sent.clone();
        let s = resign("GET", &uri, &sent, &mut out, &[&e], None)
            .unwrap()
            .expect("ours");
        assert_eq!(s.connection, "s3");
        assert!(s.chunks.is_none());
        let a = auth_of(&out);
        assert_eq!(
            a.signature,
            "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
        assert_eq!(
            (a.key_id.as_str(), a.scope()),
            (KEY_ID, "20130524/us-east-1/s3/aws4_request".into())
        );
        assert!(out[AUTHORIZATION].is_sensitive());
        assert!(!out[AUTHORIZATION].to_str().unwrap().contains(SECRET));
        // **A header taken off is left out of what's signed**: `range`.
        let mut out = sent.clone();
        out.remove("range");
        resign("GET", &uri, &sent, &mut out, &[&e], None)
            .unwrap()
            .unwrap();
        let a = auth_of(&out);
        assert_eq!(a.signed, ["host", "x-amz-content-sha256", "x-amz-date"]);
        let c = canonical("s3", "GET", &uri, &out, &a.signed, GET_HEADERS[2].1).unwrap();
        assert_eq!(a.signature, signature(SECRET, &a, "20130524T000000Z", &c));
    }

    /// **What isn't its placeholder's is never signed with the real key**:
    /// another key id passes as it came; a signature the placeholder
    /// didn't make, a changed header after signing, and what it can't sign
    /// again are refused, saying why; so is a presigned address of its key.
    #[test]
    fn only_what_the_placeholder_signed_is_signed_again() {
        let uri: Uri = "/test.txt".parse().unwrap();
        let e = entry(SECRET, PLACEHOLDER);
        let refused = |sent: &HeaderMap, uri: &Uri| {
            let mut out = sent.clone();
            let why = resign("GET", uri, sent, &mut out, &[&e], None)
                .err()
                .expect("refused");
            assert_eq!(out, *sent, "left as it came");
            why
        };
        // Signed with the real key, or with another placeholder.
        for secret in [SECRET, "vilago-secret:other"] {
            let sent = signed_with(
                secret,
                "GET",
                &uri,
                &GET_HEADERS,
                &GET_SIGNED,
                GET_HEADERS[2].1,
            );
            assert!(refused(&sent, &uri).contains("isn't one its placeholder makes"));
        }
        // A header changed after it was signed.
        let mut sent = signed_with(
            PLACEHOLDER,
            "GET",
            &uri,
            &GET_HEADERS,
            &GET_SIGNED,
            GET_HEADERS[2].1,
        );
        sent.insert("range", HeaderValue::from_static("bytes=0-99"));
        assert!(refused(&sent, &uri).contains("isn't one its placeholder makes"));
        // Another key id: not this connection's, left alone.
        let mut other = signed_with(
            PLACEHOLDER,
            "GET",
            &uri,
            &GET_HEADERS,
            &GET_SIGNED,
            GET_HEADERS[2].1,
        );
        let v = other[AUTHORIZATION]
            .to_str()
            .unwrap()
            .replace(KEY_ID, "AKIAOTHER");
        other.insert(AUTHORIZATION, HeaderValue::from_str(&v).unwrap());
        let mut out = other.clone();
        assert!(resign("GET", &uri, &other, &mut out, &[&e], None)
            .unwrap()
            .is_none());
        assert_eq!(out, other);
        // No x-amz-content-sha256, a signed trailer, SigV4a's payload.
        let mut no_hash = GET_HEADERS.to_vec();
        no_hash.remove(2);
        let sent = signed_with(
            PLACEHOLDER,
            "GET",
            &uri,
            &no_hash,
            &["host", "range", "x-amz-date"],
            "UNSIGNED-PAYLOAD",
        );
        assert!(refused(&sent, &uri).contains("without x-amz-content-sha256"));
        for payload in [
            "STREAMING-AWS4-HMAC-SHA256-PAYLOAD-TRAILER",
            "STREAMING-AWS4-ECDSA-P256-SHA256-PAYLOAD",
        ] {
            let mut h = GET_HEADERS.to_vec();
            h[2].1 = payload;
            let sent = signed_with(PLACEHOLDER, "GET", &uri, &h, &GET_SIGNED, payload);
            assert!(
                refused(&sent, &uri).contains("isn't signed again yet"),
                "{payload}"
            );
        }
        // Its signature leaving out x-amz-date.
        let sent = signed_with(
            PLACEHOLDER,
            "GET",
            &uri,
            &GET_HEADERS,
            &["host", "range", "x-amz-content-sha256"],
            GET_HEADERS[2].1,
        );
        assert!(refused(&sent, &uri).contains("doesn't cover x-amz-date"));
        // Another day's x-amz-date.
        let mut h = GET_HEADERS.to_vec();
        h[3].1 = "20130525T000000Z";
        let sent = signed_with(PLACEHOLDER, "GET", &uri, &h, &GET_SIGNED, GET_HEADERS[2].1);
        assert!(refused(&sent, &uri).contains("x-amz-date"));
        // A presigned address of its key.
        let pre: Uri = format!(
            "/test.txt?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential={KEY_ID}%2F20130524%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Signature=00"
        )
        .parse()
        .unwrap();
        let sent = headers(&GET_HEADERS);
        let why = refused(&sent, &pre);
        assert!(
            why.contains("presigned") && why.contains("X-Vilago-Link: share"),
            "{why}"
        );
        // Another key's presigned address, and none at all: left alone.
        for q in ["/t?X-Amz-Credential=AKIAOTHER%2F20130524", "/t?a=1"] {
            let u: Uri = q.parse().unwrap();
            let mut out = sent.clone();
            assert!(
                resign("GET", &u, &sent, &mut out, &[&e], None)
                    .unwrap()
                    .is_none(),
                "{q}"
            );
        }
    }

    /// **The canonical forms, as S3 reads them**: a path's segments encoded
    /// once whatever the tool escaped, `//` kept; a query decoded, encoded
    /// and sorted, a name alone given `=`.
    #[test]
    fn the_canonical_forms_are_s3_s() {
        assert_eq!(
            canonical_uri("/b/a b+c%2Fd/%7e//x"),
            "/b/a%20b%2Bc%2Fd/~//x"
        );
        assert_eq!(canonical_uri(""), "/");
        assert_eq!(
            canonical_query(Some("uploads&prefix=a%2Fb&max-keys=2&acl")),
            "acl=&max-keys=2&prefix=a%2Fb&uploads="
        );
        assert_eq!(canonical_query(None), "");
        let h = headers(&[("x-a", "  one   two  "), ("x-a", "three")]);
        assert_eq!(header_value(&h, "x-a").unwrap(), b"one two,three");
        assert!(header_value(&h, "x-b").is_none());
    }

    /// **The canonical path as every AWS API but S3's reads it** (part 2):
    /// normalized, and each segment as sent escaped again.
    #[test]
    fn the_canonical_path_elsewhere_is_aws_s() {
        assert_eq!(canonical_uri_aws("/a/./b/../c//d%3Ae/"), "/a/c/d%253Ae/");
        assert_eq!(
            canonical_uri_aws("/2015-03-31/functions/arn%3Aaws%3Alambda/invocations"),
            "/2015-03-31/functions/arn%253Aaws%253Alambda/invocations"
        );
        for p in ["", "/", "//", "/x/..", "/./"] {
            assert_eq!(canonical_uri_aws(p), "/", "{p:?}");
        }
        assert_eq!(canonical_uri_aws("/a b"), "/a%20b");
    }

    /// AWS's example key for its IAM `ListUsers` example (the SigV4
    /// documentation's "Signature Version 4 signing process"): note `+bP`,
    /// where S3's examples have `/bP`.
    const IAM_KEY_ID: &str = "AKIDEXAMPLE";
    const IAM_SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

    /// **STS's `GetCallerIdentity`, posted as a form** with IAM's example
    /// key at 2026-11-05 03:18, as Python's `hmac` and `hashlib` sign it.
    const STS_SIGNATURE: &str = "ed148bb837eb5db37929685304990f834a7937dadfbf51fd1a23fc30f30b682e";

    /// **The harness signs as a tool does** (#1935 section 3, step 1):
    /// AWS's IAM `ListUsers` example, from its address and headers alone,
    /// gets AWS's own signature over `content-type`, `host` and
    /// `x-amz-date`. For S3 it says the payload's hash and signs it, with
    /// every `x-amz-*` header, and the way out's own check finds the
    /// placeholder made it. With no host or no key id, nothing is signed.
    #[test]
    fn the_harness_signs_aws_s_example_as_a_tool_does() {
        let added = sign_as_harness(
            IAM_SECRET,
            IAM_KEY_ID,
            "us-east-1",
            "iam",
            "GET",
            "https://iam.amazonaws.com/?Action=ListUsers&Version=2010-05-08",
            &[(
                "Content-Type".into(),
                "application/x-www-form-urlencoded; charset=utf-8".into(),
            )],
            b"",
            "20150830T123600Z",
        )
        .expect("signed");
        let names: Vec<&str> = added.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, ["x-amz-date", "authorization"]);
        let a = parse(&added[1].1).unwrap();
        assert_eq!(a.signed, ["content-type", "host", "x-amz-date"]);
        assert_eq!(
            a.signature, "5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7",
            "AWS's own"
        );
        let body = b"hello";
        let at = "20261104T150000Z";
        let added = sign_as_harness(
            PLACEHOLDER,
            IAM_KEY_ID,
            "auto",
            "s3",
            "PUT",
            "https://photos.r2.test/a%20b.txt",
            &[("x-amz-meta-from".into(), "j9".into())],
            body,
            at,
        )
        .expect("signed");
        let got = |n: &str| added.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
        assert_eq!(got("x-amz-content-sha256"), Some(sha256_hex(body)));
        let a = parse(&got("authorization").unwrap()).unwrap();
        assert_eq!(
            a.signed,
            [
                "host",
                "x-amz-content-sha256",
                "x-amz-date",
                "x-amz-meta-from"
            ]
        );
        assert_eq!(a.scope(), "20261104/auto/s3/aws4_request");
        let uri: Uri = "/a%20b.txt".parse().unwrap();
        let mut h = headers(&[("host", "photos.r2.test"), ("x-amz-meta-from", "j9")]);
        for (k, v) in &added {
            h.insert(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        assert!(made_over(PLACEHOLDER, "PUT", &uri, &h, body));
        assert!(!made_over("vilago-secret:else", "PUT", &uri, &h, body));
        for (key_id, url) in [(IAM_KEY_ID, "/no-host"), ("", "https://r2.test/")] {
            assert!(
                sign_as_harness(PLACEHOLDER, key_id, "auto", "s3", "GET", url, &[], b"", at)
                    .is_none(),
                "{key_id:?} {url}"
            );
        }
    }

    /// **An AWS entry**, on AWS's own domain, with IAM's example key.
    fn aws_entry(secret: &str) -> Entry {
        let mut e = entry(secret, PLACEHOLDER);
        e.connection = "aws".into();
        e.hosts = vec![crate::aws::DOMAIN.into()];
        e.sigv4 = Some(SigV4 {
            key_id: IAM_KEY_ID.into(),
        });
        e
    }

    /// **A request with no `x-amz-content-sha256` is signed again over its
    /// body** (part 2): AWS's IAM `ListUsers` example, signed with the
    /// placeholder, leaves with the signature AWS shows; without its body
    /// read it's refused.
    #[test]
    fn aws_s_iam_example_is_signed_again_over_its_body() {
        let uri: Uri = "/?Action=ListUsers&Version=2010-05-08".parse().unwrap();
        let mut sent = headers(&[
            (
                "content-type",
                "application/x-www-form-urlencoded; charset=utf-8",
            ),
            ("host", "iam.amazonaws.com"),
            ("x-amz-date", "20150830T123600Z"),
        ]);
        let signed = ["content-type", "host", "x-amz-date"];
        let e = aws_entry(IAM_SECRET);
        assert!(!hashes_body(&sent, &[&e]), "unsigned");
        sign_for(
            IAM_SECRET,
            IAM_KEY_ID,
            "us-east-1",
            "iam",
            "GET",
            &uri,
            &mut sent,
            &signed,
            "20150830T123600Z",
            b"",
        );
        assert_eq!(
            auth_of(&sent).signature,
            "5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7",
            "AWS's own"
        );
        sign_for(
            PLACEHOLDER,
            IAM_KEY_ID,
            "us-east-1",
            "iam",
            "GET",
            &uri,
            &mut sent,
            &signed,
            "20150830T123600Z",
            b"",
        );
        assert!(hashes_body(&sent, &[&e]));
        let mut out = sent.clone();
        let s = resign("GET", &uri, &sent, &mut out, &[&e], Some(b""))
            .unwrap()
            .expect("ours");
        assert_eq!(s.connection, "aws");
        assert_eq!(
            auth_of(&out).signature,
            "5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7"
        );
        let mut out = sent.clone();
        let why = resign("GET", &uri, &sent, &mut out, &[&e], None)
            .err()
            .expect("refused");
        assert!(why.contains("wasn't read"), "{why}");
        assert_eq!(out, sent);
        // **Another key's** isn't hashed, nor one that says its hash.
        let mut other = aws_entry(IAM_SECRET);
        other.sigv4 = Some(SigV4 {
            key_id: "AKIAOTHER".into(),
        });
        assert!(!hashes_body(&sent, &[&other]));
        let mut said = sent.clone();
        said.insert(
            "x-amz-content-sha256",
            HeaderValue::from_static(EMPTY_SHA256),
        );
        assert!(!hashes_body(&said, &[&e]));
    }

    /// **The body it's signed over is the body it was signed for**: a POST
    /// form's hash, checked against what the placeholder signed, and the
    /// signature leaves over the same; another body is refused.
    #[test]
    fn a_body_is_signed_again_only_as_its_placeholder_signed_it() {
        let uri: Uri = "/".parse().unwrap();
        let body = b"Action=GetCallerIdentity&Version=2011-06-15";
        let mut sent = headers(&[
            ("content-type", "application/x-www-form-urlencoded"),
            ("host", "sts.us-east-1.amazonaws.com"),
            ("x-amz-date", "20261105T031800Z"),
        ]);
        sign_for(
            PLACEHOLDER,
            IAM_KEY_ID,
            "us-east-1",
            "sts",
            "POST",
            &uri,
            &mut sent,
            &["content-type", "host", "x-amz-date"],
            "20261105T031800Z",
            body,
        );
        let e = aws_entry(IAM_SECRET);
        let mut out = sent.clone();
        resign("POST", &uri, &sent, &mut out, &[&e], Some(body))
            .unwrap()
            .unwrap();
        assert!(made_over(IAM_SECRET, "POST", &uri, &out, body));
        assert!(!made_over(PLACEHOLDER, "POST", &uri, &out, body));
        // Worked out apart from this code (Python's hmac and hashlib).
        assert_eq!(
            auth_of(&out).signature,
            STS_SIGNATURE,
            "the signature AWS's algorithm gives"
        );
        let mut out = sent.clone();
        let why = resign(
            "POST",
            &uri,
            &sent,
            &mut out,
            &[&e],
            Some(b"Action=AssumeRole&Version=2011-06-15"),
        )
        .err()
        .expect("refused");
        assert!(why.contains("isn't one its placeholder makes"), "{why}");
        // **A REST API's path in AWS's general form** (Lambda's, an ARN in
        // it): escaped twice, as Python's `quote` of the path as sent.
        let uri: Uri = "/2015-03-31/functions/arn%3Aaws%3Alambda%3Aus-east-1%3A123456789012%3Afunction%3Af/invocations"
            .parse()
            .unwrap();
        let mut sent = headers(&[
            ("host", "lambda.us-east-1.amazonaws.com"),
            ("x-amz-date", "20261105T031800Z"),
        ]);
        sign_for(
            PLACEHOLDER,
            IAM_KEY_ID,
            "us-east-1",
            "lambda",
            "POST",
            &uri,
            &mut sent,
            &["host", "x-amz-date"],
            "20261105T031800Z",
            b"{}",
        );
        let mut out = sent.clone();
        resign("POST", &uri, &sent, &mut out, &[&e], Some(b"{}"))
            .unwrap()
            .unwrap();
        assert_eq!(
            auth_of(&out).signature,
            "a4d08566d1460c1841f9c57c8e606f082d7a5ed1a9345b35167718bde297e44b"
        );
    }

    /// **The service a request is signed for**, by its scope or a presigned
    /// address's, and none where it names two or isn't signed.
    #[test]
    fn a_request_says_its_service_by_its_scope() {
        let auth = |service: &str| {
            format!(
                "AWS4-HMAC-SHA256 Credential=AKID/20261105/us-east-1/{service}/aws4_request, \
                 SignedHeaders=host;x-amz-date, Signature={}",
                "0".repeat(64)
            )
        };
        let one = headers(&[("authorization", &auth("ec2"))]);
        assert_eq!(service_of(&one, None).as_deref(), Some("ec2"));
        let q = "X-Amz-Credential=AKID%2F20261105%2Fus-east-1%2Fsts%2Faws4_request";
        assert_eq!(
            service_of(&HeaderMap::new(), Some(q)).as_deref(),
            Some("sts")
        );
        assert_eq!(service_of(&one, Some(q)), None, "two");
        let two = headers(&[
            ("authorization", &auth("ec2")),
            ("authorization", &auth("iam")),
        ]);
        assert_eq!(service_of(&two, None), None);
        assert_eq!(service_of(&HeaderMap::new(), Some("a=1")), None);
        assert_eq!(
            service_of(&HeaderMap::new(), Some("X-Amz-Credential=AKID%2F2026")),
            None
        );
    }

    /// **A SigV4 entry on AWS's own domain serves AWS's endpoints** (part
    /// 2): a service's in a region and global, a bucket's; never an
    /// instance's, nor any for an entry that isn't SigV4.
    #[test]
    fn an_aws_entry_serves_aws_s_endpoints() {
        let e = aws_entry(IAM_SECRET);
        for h in [
            "amazonaws.com",
            "ec2.us-east-1.amazonaws.com",
            "iam.amazonaws.com",
            "photos.s3.us-west-2.amazonaws.com",
            "api.ecr.eu-west-1.amazonaws.com",
        ] {
            assert!(serves(&e, h), "{h}");
        }
        for h in [
            "ec2-3-80-1-2.compute-1.amazonaws.com",
            "abc.execute-api.us-east-1.amazonaws.com",
            "ec2.us-east-1.amazonaws.com.evil.test",
        ] {
            assert!(!serves(&e, h), "{h}");
        }
        let mut token = e.clone();
        token.sigv4 = None;
        assert!(!serves(&token, "ec2.us-east-1.amazonaws.com"));
        // **An S3-compatible entry's host isn't AWS's**: its buckets only.
        let r2 = entry(SECRET, PLACEHOLDER);
        assert!(!serves(&r2, "ec2.us-east-1.amazonaws.com"));
    }

    #[test]
    fn an_authorization_header_is_read_only_whole() {
        let ok = "AWS4-HMAC-SHA256 Credential=AKID/20130524/auto/s3/aws4_request, SignedHeaders=host;x-amz-date, Signature=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let a = parse(ok).unwrap();
        assert_eq!((a.key_id.as_str(), a.region.as_str()), ("AKID", "auto"));
        for bad in [
            ok.replace("AWS4-HMAC-SHA256 ", "AWS4-HMAC-SHA256,"),
            ok.replace("aws4_request", "aws4_x"),
            ok.replace("20130524", "2013052"),
            ok.replace("Signature=0", "Signature=X"),
            ok.replace(", Signature", ", Signature=a, Signature"),
            ok.replace("host;", "Host;"),
            ok.replace("AKID/", "/"),
            ok.replace("Credential", "Cred"),
            ok.replace("AWS4-HMAC-SHA256", "AWS4-ECDSA-P256-SHA256"),
        ] {
            assert!(parse(&bad).is_none(), "{bad}");
        }
    }

    /// **A bucket's virtual-hosted name is its entry's**, one DNS label in
    /// front of one of its hosts, for a SigV4 entry only.
    #[test]
    fn a_buckets_host_is_its_entrys() {
        let e = entry(SECRET, PLACEHOLDER);
        for h in [
            "s3.amazonaws.com",
            "photos.s3.amazonaws.com",
            "a-1.s3.amazonaws.com",
        ] {
            assert!(serves(&e, h), "{h}");
        }
        for h in [
            "a.b.s3.amazonaws.com",
            "-a.s3.amazonaws.com",
            "Photos.s3.amazonaws.com",
            ".s3.amazonaws.com",
            "s3.amazonaws.com.evil",
            "amazonaws.com",
            "evil.com",
        ] {
            assert!(!serves(&e, h), "{h}");
        }
        let mut token = e.clone();
        token.sigv4 = None;
        assert!(!serves(&token, "photos.s3.amazonaws.com"));
        assert!(serves(&token, "s3.amazonaws.com"));
    }

    /// **A grant's SigV4 entry is checked** (step 18c): signed with, never
    /// placed, a key id that can go in a header, and not JWT-shaped; a
    /// token's still needs a placement.
    #[test]
    fn a_grants_sigv4_entry_is_checked() {
        let grant = |e: Entry| crate::protocol::Grant {
            turn: "j9-t1".into(),
            secret: Secret::new("turn-secret-0123456789"),
            entries: vec![e],
            allowed: vec![],
            call: None,
            pasted: Vec::new(),
        };
        crate::check_grant(&grant(entry(SECRET, PLACEHOLDER))).unwrap();
        let mut placed = entry(SECRET, PLACEHOLDER);
        placed.placements = vec![crate::protocol::Placement::Header("authorization".into())];
        let mut slash = entry(SECRET, PLACEHOLDER);
        slash.sigv4 = Some(SigV4 {
            key_id: "a/b".into(),
        });
        let mut empty = entry(SECRET, PLACEHOLDER);
        empty.sigv4 = Some(SigV4 {
            key_id: String::new(),
        });
        let mut jwt = entry(SECRET, PLACEHOLDER);
        jwt.jwt = true;
        let mut token = entry(SECRET, PLACEHOLDER);
        token.sigv4 = None;
        // **AWS's operations in its lists** (part 2): a SigV4 entry's, in
        // each list, written right.
        let mut ops = aws_entry(IAM_SECRET);
        ops.reads = vec!["OP *:Describe*".into()];
        ops.changes = vec!["OP ssm:GetParameter".into()];
        ops.money = vec!["OP iam:*".into(), "PUT /**?policy".into()];
        ops.others_writing = vec!["OP sqs:ReceiveMessage".into(), "GET /**".into()];
        crate::check_grant(&grant(ops.clone())).unwrap();
        let mut not_sigv4 = ops.clone();
        not_sigv4.sigv4 = None;
        not_sigv4.placements = vec![crate::protocol::Placement::Header("authorization".into())];
        let mut wrong = ops.clone();
        wrong.others_writing = vec!["OP iam:Create-User".into()];
        // **Two that sign, one grant** (step 18c, profiles): each by a key id
        // of its own.
        let mut other = aws_entry(IAM_SECRET);
        other.placeholder = "vilago-secret:aws".into();
        let two = crate::protocol::Grant {
            entries: vec![entry(SECRET, PLACEHOLDER), other.clone()],
            ..grant(entry(SECRET, PLACEHOLDER))
        };
        crate::check_grant(&two).unwrap();
        let mut same = other;
        same.sigv4 = Some(SigV4 {
            key_id: KEY_ID.into(),
        });
        let twice = crate::protocol::Grant {
            entries: vec![entry(SECRET, PLACEHOLDER), same],
            ..grant(entry(SECRET, PLACEHOLDER))
        };
        let why = format!("{:#}", crate::check_grant(&twice).unwrap_err());
        assert!(why.contains("the same access key id"), "{why}");
        let mut family = ops.clone();
        family.changes = vec!["OP ssm:GetParameter*".into()];
        let mut wrong_read = ops;
        wrong_read.reads = vec!["OP IAM:x".into()];
        for (e, says) in [
            (placed, "signed with, not placed"),
            (slash, "access key id"),
            (empty, "access key id"),
            (jwt, "isn't JWT-shaped"),
            (token, "no placement"),
            (not_sigv4, "doesn't sign with SigV4"),
            (wrong, "isn't an AWS operation"),
            (wrong_read, "isn't an AWS operation"),
            (family, "only a whole name does anything"),
        ] {
            let why = format!("{:#}", crate::check_grant(&grant(e)).unwrap_err());
            assert!(why.contains(says), "{says}: {why}");
        }
    }

    /// The headers of AWS's chunked upload example.
    const PUT_HEADERS: [(&str, &str); 7] = [
        ("content-encoding", "aws-chunked"),
        ("content-length", "66824"),
        ("host", "s3.amazonaws.com"),
        ("x-amz-content-sha256", STREAMING),
        ("x-amz-date", "20130524T000000Z"),
        ("x-amz-decoded-content-length", "66560"),
        ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
    ];

    /// `data`'s chunks, signed with `secret` from `seed`, as a tool sends
    /// them.
    fn chunked(secret: &str, seed: &str, data: &[&[u8]]) -> Vec<u8> {
        let a = Auth {
            key_id: KEY_ID.into(),
            date: "20130524".into(),
            region: "us-east-1".into(),
            service: "s3".into(),
            signed: vec![],
            signature: String::new(),
        };
        let key = signing_key(secret, &a);
        let mut prev = seed.to_string();
        let mut out = Vec::new();
        for d in data {
            let sts = format!(
                "{ALGORITHM}-PAYLOAD\n20130524T000000Z\n{}\n{prev}\n{EMPTY_SHA256}\n{}",
                a.scope(),
                sha256_hex(d)
            );
            prev = sign(&key, &sts);
            out.extend_from_slice(format!("{:x};chunk-signature={prev}\r\n", d.len()).as_bytes());
            out.extend_from_slice(d);
            out.extend_from_slice(b"\r\n");
        }
        out
    }

    fn sigs(body: &[u8]) -> Vec<String> {
        String::from_utf8_lossy(body)
            .split("chunk-signature=")
            .skip(1)
            .map(|s| s[..64].to_string())
            .collect()
    }

    /// **AWS's chunked upload example** (S3's "Signature Calculations for
    /// the Authorization Header: Transferring Payload in Multiple Chunks"):
    /// signed with the placeholder, its seed and every chunk leave with
    /// the signatures AWS shows, the body as long as it came, in pieces of
    /// any size.
    #[tokio::test]
    async fn aws_s_chunked_upload_leaves_signed_as_aws_shows() {
        let uri: Uri = "/examplebucket/chunkObject.txt".parse().unwrap();
        let e = entry(SECRET, PLACEHOLDER);
        let signed: Vec<&str> = PUT_HEADERS.iter().map(|(k, _)| *k).collect();
        let sent = signed_with(PLACEHOLDER, "PUT", &uri, &PUT_HEADERS, &signed, STREAMING);
        let mut out = sent.clone();
        let s = resign("PUT", &uri, &sent, &mut out, &[&e], None)
            .unwrap()
            .unwrap();
        assert_eq!(
            auth_of(&out).signature,
            "4f232c4386841ef735655705268965c44a0e4690baa4adea153f7db9fa80a0a9"
        );
        let (big, small) = (vec![b'a'; 65536], vec![b'a'; 1024]);
        let body = chunked(PLACEHOLDER, &auth_of(&sent).signature, &[&big, &small, b""]);
        assert_eq!(body.len(), 66824);
        for piece in [7, 4096, body.len()] {
            let frames = Pieces(body.chunks(piece).map(Bytes::copy_from_slice).collect());
            let chunks = clone_chunks(s.chunks.as_ref().unwrap());
            let got = Rechunked::new(frames, chunks)
                .collect()
                .await
                .unwrap()
                .to_bytes();
            assert_eq!(got.len(), body.len(), "{piece}");
            assert_eq!(
                sigs(&got),
                [
                    "ad80c730a21e5b8d04586a2213dd63b9a0e99e0e2307b0ade35a65485a288648",
                    "0055627c9e194cb4542bae2aa5492e3c1575bbb81b612b7d234b86a503ef5497",
                    "b6c6ea8a5354eaf15b3cb7646744f4275b71ea724fed81ceb9323e279d449df9"
                ],
                "{piece}"
            );
        }
    }

    /// **A chunk it can't read ends the body there**: never sent with the
    /// placeholder's signature, nor anything after the last chunk.
    #[tokio::test]
    async fn a_chunk_it_cant_read_ends_the_body() {
        let a = parse(&format!("{ALGORITHM} Credential={KEY_ID}/20130524/us-east-1/s3/aws4_request, SignedHeaders=host, Signature={}", "0".repeat(64))).unwrap();
        let chunks = || Chunks {
            key: signing_key(SECRET, &a),
            amz_date: "20130524T000000Z".into(),
            scope: a.scope(),
            prev: "0".repeat(64),
        };
        let good = chunked(PLACEHOLDER, &"0".repeat(64), &[b"hello", b""]);
        let first = good.windows(2).position(|w| w == b"\r\n").unwrap() + 2 + 5 + 2;
        for (bad, kept) in [
            // No signature on a chunk; a size past its data; a size that
            // isn't hex; a header line that never ends; data that runs on.
            (b"5\r\nhello\r\n".to_vec(), 0),
            (good[..first - 3].to_vec(), 0),
            (b"zz;chunk-signature=x\r\n".to_vec(), 0),
            (vec![b'1'; CHUNK_LINE_MAX + 1], 0),
            ([&good[..first - 2], b"XX"].concat(), 0),
            // After the last chunk, nothing goes.
            ([&good[..], b"more"].concat(), good.len()),
        ] {
            let stream = Full::new(Bytes::from(bad.clone()));
            let got = Rechunked::new(stream, chunks())
                .collect()
                .await
                .unwrap()
                .to_bytes();
            assert_eq!(got.len(), kept, "{:?}", String::from_utf8_lossy(&bad));
            // What went was signed again: none of the placeholder's.
            assert!(sigs(&got).iter().all(|s| !sigs(&bad).contains(s)));
            assert_eq!(sigs(&got).len(), if kept > 0 { 2 } else { 0 });
        }
    }

    /// **AWS's presigned example** (S3's SigV4 documentation, "Example:
    /// presigned URL"): presigned as AWS shows it, byte for byte. One
    /// already presigned isn't again.
    #[test]
    fn a_presigned_address_is_as_aws_s_example_shows() {
        let at = "20130524T000000Z";
        let url = presign(
            SECRET,
            KEY_ID,
            "us-east-1",
            "s3",
            "GET",
            "https://examplebucket.s3.amazonaws.com/test.txt",
            at,
            86400,
        )
        .unwrap();
        assert_eq!(
            url,
            "https://examplebucket.s3.amazonaws.com/test.txt?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host&X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
        );
        assert!(presign(SECRET, KEY_ID, "us-east-1", "s3", "GET", &url, at, 60).is_none());
    }

    const NOW: &str = "20261203T101500Z";

    /// **A link asked for at `url`'s host**, through [`entry`]'s key.
    fn link_of(url: &str, header: &'static str) -> Result<Option<Link>, String> {
        let e = entry(SECRET, PLACEHOLDER);
        let uri: Uri = url.parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert(LINK_HEADER, HeaderValue::from_static(header));
        let host = uri.host().unwrap().to_string();
        link(&host, &host, &uri, &h, &[&e], NOW)
    }

    /// **A link is the address its placeholder presigned, signed with the
    /// real key** (#1935 section 3, step 4): for the method the placeholder
    /// signed, its own query kept, at now's time, as long as it asked; at a
    /// bucket's host and by its path. AWS's example, asked for at AWS's
    /// time, has AWS's signature.
    #[test]
    fn a_link_is_its_placeholders_address_signed_with_the_real_key() {
        let at = "20130524T000000Z";
        for (method, url) in [
            ("GET", "https://examplebucket.s3.amazonaws.com/test.txt"),
            ("PUT", "https://s3.amazonaws.com/examplebucket/in/a%20b.csv"),
            (
                "HEAD",
                "https://examplebucket.s3.amazonaws.com/test.txt?response-content-type=text%2Fplain&versionId=3",
            ),
        ] {
            let theirs = presign(PLACEHOLDER, KEY_ID, "us-east-1", "s3", method, url, at, 600)
                .unwrap();
            let l = link_of(&theirs, "share").unwrap().expect("a link");
            assert_eq!(
                (l.connection.as_str(), l.method.as_str(), l.expires),
                ("s3", method, 600)
            );
            assert_eq!(
                l.url,
                presign(SECRET, KEY_ID, "us-east-1", "s3", method, url, NOW, 600).unwrap(),
                "{url}"
            );
        }
        let theirs = presign(
            PLACEHOLDER,
            KEY_ID,
            "us-east-1",
            "s3",
            "GET",
            "https://examplebucket.s3.amazonaws.com/test.txt",
            at,
            86400,
        )
        .unwrap();
        let e = entry(SECRET, PLACEHOLDER);
        let uri: Uri = theirs.parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert(LINK_HEADER, HeaderValue::from_static("Share"));
        let host = "examplebucket.s3.amazonaws.com";
        let l = link(host, host, &uri, &h, &[&e], at).unwrap().unwrap();
        assert!(l.url.ends_with(
            "&X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
        ));
        // **No header, no link**: a presigned address is resign's to refuse.
        let none = link(host, host, &uri, &HeaderMap::new(), &[&e], at);
        assert_eq!(none, Ok(None));
    }

    /// **What a link is never made for**, saying why: past a day or none at
    /// all; a signature the placeholder didn't make, or for a method a link
    /// isn't; a bucket, a listing, a folder, a walked path; a query naming
    /// another resource or billing the signer; another service; another
    /// header signed; SigV4a; a parameter twice; the header saying anything
    /// but share, or with no presigned address of a key here.
    #[test]
    fn a_link_is_to_one_stored_file_for_a_day_at_most() {
        let at = "20130524T000000Z";
        let pre = |secret: &str, service: &str, method: &str, url: &str, expires: u64| {
            presign(
                secret,
                KEY_ID,
                "us-east-1",
                service,
                method,
                url,
                at,
                expires,
            )
            .unwrap()
        };
        let f = "https://examplebucket.s3.amazonaws.com/test.txt";
        let ok = pre(PLACEHOLDER, "s3", "GET", f, 60);
        let b = "https://examplebucket.s3.amazonaws.com";
        for (url, header, why) in [
            (
                pre(PLACEHOLDER, "s3", "GET", f, LINK_MAX + 1),
                "share",
                "a day at most",
            ),
            (
                pre(PLACEHOLDER, "s3", "GET", f, 0),
                "share",
                "a day at most",
            ),
            (
                pre(SECRET, "s3", "GET", f, 60),
                "share",
                "isn't one its placeholder makes",
            ),
            (
                pre("vilago-secret:other", "s3", "GET", f, 60),
                "share",
                "isn't one its placeholder makes",
            ),
            (
                pre(PLACEHOLDER, "s3", "DELETE", f, 60),
                "share",
                "isn't one its placeholder makes",
            ),
            (
                pre(PLACEHOLDER, "s3", "GET", &format!("{b}/"), 60),
                "share",
                "one stored file",
            ),
            (
                pre(PLACEHOLDER, "s3", "GET", &format!("{b}/dir/"), 60),
                "share",
                "one stored file",
            ),
            (
                pre(
                    PLACEHOLDER,
                    "s3",
                    "GET",
                    "https://s3.amazonaws.com/examplebucket",
                    60,
                ),
                "share",
                "one stored file",
            ),
            (
                pre(
                    PLACEHOLDER,
                    "s3",
                    "GET",
                    "https://s3.amazonaws.com/examplebucket/",
                    60,
                ),
                "share",
                "one stored file",
            ),
            (
                pre(PLACEHOLDER, "s3", "GET", &format!("{b}/a/../b"), 60),
                "share",
                "one stored file",
            ),
            (
                pre(PLACEHOLDER, "s3", "GET", &format!("{f}?acl"), 60),
                "share",
                "acl isn't",
            ),
            (
                pre(PLACEHOLDER, "s3", "GET", &format!("{f}?list-type=2"), 60),
                "share",
                "list-type isn't",
            ),
            (
                pre(
                    PLACEHOLDER,
                    "s3",
                    "PUT",
                    &format!("{f}?partNumber=1&uploadId=u"),
                    60,
                ),
                "share",
                "partnumber isn't",
            ),
            (
                pre(
                    PLACEHOLDER,
                    "s3",
                    "GET",
                    &format!("{f}?x-amz-request-payer=requester"),
                    60,
                ),
                "share",
                "x-amz-request-payer isn't",
            ),
            (
                pre(PLACEHOLDER, "sts", "GET", f, 60),
                "share",
                "signed for sts",
            ),
            (
                ok.replace(
                    "X-Amz-SignedHeaders=host",
                    "X-Amz-SignedHeaders=host%3Brange",
                ),
                "share",
                "signs host alone",
            ),
            (
                ok.replace(ALGORITHM, "AWS4-ECDSA-P256-SHA256"),
                "share",
                "this one says AWS4-ECDSA-P256-SHA256",
            ),
            (
                format!("{ok}&X-Amz-Expires=60"),
                "share",
                "x-amz-expires twice",
            ),
            (ok.clone(), "please", "says share"),
            (f.to_string(), "share", "goes with an address presigned"),
            (
                ok.replace(KEY_ID, "AKIAOTHER"),
                "share",
                "goes with an address presigned",
            ),
        ] {
            let why_not = link_of(&url, header)
                .err()
                .unwrap_or_else(|| panic!("made: {url}"));
            assert!(why_not.contains(why), "{url}: {why_not}");
        }
        assert!(link_of(&ok, "share").unwrap().is_some());
    }

    /// **What a link says it is**, for Setup: what for, and how long in
    /// the largest whole unit.
    #[test]
    fn a_link_says_what_its_for_and_how_long() {
        let said = |method: &str, expires: u64| {
            Link {
                connection: "s3".into(),
                method: method.into(),
                expires,
                url: String::new(),
            }
            .said()
        };
        assert_eq!(said("GET", 3600), "s3:link to download for 1 hour");
        assert_eq!(said("HEAD", 86_400), "s3:link to download for 24 hours");
        assert_eq!(said("PUT", 600), "s3:link to upload for 10 minutes");
        assert_eq!(said("GET", 90), "s3:link to download for 90 seconds");
        assert_eq!(said("GET", 1), "s3:link to download for 1 second");
    }

    fn clone_chunks(c: &Chunks) -> Chunks {
        Chunks {
            key: c.key.clone(),
            amz_date: c.amz_date.clone(),
            scope: c.scope.clone(),
            prev: c.prev.clone(),
        }
    }

    /// A body that arrives in these pieces.
    struct Pieces(std::collections::VecDeque<Bytes>);

    impl HttpBody for Pieces {
        type Data = Bytes;
        type Error = std::convert::Infallible;
        fn poll_frame(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
            Poll::Ready(self.0.pop_front().map(|b| Ok(Frame::data(b))))
        }
    }
}
