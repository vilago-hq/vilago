//! **A connection's secret masked on the way back** (Ponto step 8; the
//! design's requirement 3): a server that echoes a request -- a header, a
//! `Location` with `?api_key=`, a body -- would show the agent the key the
//! proxy put on. So where a request carried a secret, its answer's headers
//! and body have each form of it replaced by the connection's placeholder:
//! as it is, URL-encoded, in base64, and the Basic token it went out in.
//! The body is masked as it streams, a match split across two chunks
//! included. Masking keeps a secret out of transcripts. It isn't a wall:
//! an agent that wants the key can ask for it in a form not listed here.

use crate::protocol::Entry;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};
use hyper::header::{HeaderMap, AUTHORIZATION};
use std::pin::Pin;
use std::task::{Context, Poll};

/// A secret shorter than this isn't masked: it would match too much.
pub(crate) const SHORTEST: usize = 8;

/// **What to replace, and with what**, longest first.
#[derive(Clone, Debug)]
pub(crate) struct Masker {
    pairs: Vec<(Vec<u8>, Vec<u8>)>,
    longest: usize,
    tail: Vec<u8>,
    /// **The bytes a form can start with** (deploy's note on #1398): a big
    /// pack is mostly bytes no form starts with, passed over at once.
    starts: [bool; 256],
}

/// **Each form a secret goes out or comes back in**: as it is,
/// URL-encoded (both cases of hex), and in base64 (standard and URL-safe,
/// padded or not).
pub(crate) fn forms(secret: &str) -> Vec<Vec<u8>> {
    let raw = secret.as_bytes();
    let mut out = vec![raw.to_vec()];
    let encoded = |upper: bool| {
        raw.iter()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"-._~".contains(b) {
                    (*b as char).to_string()
                } else if upper {
                    format!("%{b:02X}")
                } else {
                    format!("%{b:02x}")
                }
            })
            .collect::<String>()
            .into_bytes()
    };
    out.push(encoded(true));
    out.push(encoded(false));
    for e in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
        out.push(e.encode(raw).into_bytes());
    }
    // **As JSON may write it** (#1947 PR 2; j2's review): a `/` escaped, which
    // an answer that echoes a stored key back in a JSON string can carry.
    if secret.contains('/') {
        out.push(secret.replace('/', "\\/").into_bytes());
    }
    out.sort();
    out.dedup();
    out
}

impl Masker {
    /// From `(form, replacement)` pairs; `None` when nothing is long enough
    /// to mask.
    pub(crate) fn new(pairs: Vec<(Vec<u8>, Vec<u8>)>) -> Option<Masker> {
        let mut pairs: Vec<_> = pairs
            .into_iter()
            .filter(|(f, _)| f.len() >= SHORTEST)
            .collect();
        pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
        pairs.dedup_by(|a, b| a.0 == b.0);
        let longest = pairs.first()?.0.len();
        let mut starts = [false; 256];
        for (f, _) in &pairs {
            starts[f[0] as usize] = true;
        }
        Some(Masker {
            pairs,
            longest,
            tail: Vec::new(),
            starts,
        })
    }

    /// **`m`, and a key a person pasted too** (#1981): in each of its
    /// [`forms`], shown as its stand-in.
    pub(crate) fn also(m: Option<Masker>, secret: &str, shown: &str) -> Option<Masker> {
        let mut pairs = m.map(|m| m.pairs).unwrap_or_default();
        for f in forms(secret) {
            pairs.push((f, shown.as_bytes().to_vec()));
        }
        Masker::new(pairs)
    }

    /// **For a request the proxy put secrets on**: each used connection's
    /// secret, in each of its [`forms`], and the Basic token it went out in,
    /// replaced by its placeholder.
    pub(crate) fn for_request(
        entries: &[&Entry],
        used: &[String],
        sent: &HeaderMap,
    ) -> Option<Masker> {
        let mut pairs = Vec::new();
        for e in entries.iter().filter(|e| used.contains(&e.connection)) {
            let secret = e.secret.expose();
            if secret.len() < SHORTEST {
                continue;
            }
            let shown = e.placeholder.as_bytes().to_vec();
            for f in forms(secret) {
                pairs.push((f, shown.clone()));
            }
            // **The Basic token it went out in**: `user:secret`, encoded.
            for v in sent.get_all(AUTHORIZATION) {
                let token = v.to_str().ok().and_then(|v| v.strip_prefix("Basic "));
                let carries = token
                    .and_then(|t| STANDARD.decode(t.trim()).ok())
                    .is_some_and(|d| d.windows(secret.len()).any(|w| w == secret.as_bytes()));
                if let (Some(t), true) = (token, carries) {
                    pairs.push((t.trim().as_bytes().to_vec(), shown.clone()));
                }
            }
        }
        Masker::new(pairs)
    }

    /// **The whole of `b`, masked**: a header's value, or an answer read
    /// whole.
    pub(crate) fn whole(&self, b: &[u8]) -> Vec<u8> {
        self.scan(b, true).0
    }

    /// The next chunk: what's safe to send now. A form that might go on
    /// into the next chunk is kept back.
    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut buf = std::mem::take(&mut self.tail);
        buf.extend_from_slice(chunk);
        let (out, kept) = self.scan(&buf, false);
        self.tail = buf[kept..].to_vec();
        out
    }

    /// What was kept back, at the end.
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        let tail = std::mem::take(&mut self.tail);
        self.scan(&tail, true).0
    }

    /// `buf` masked, and where it stopped: short of the end only where what
    /// is left could be the start of a form, and more is to come.
    fn scan(&self, buf: &[u8], last: bool) -> (Vec<u8>, usize) {
        let mut out = Vec::with_capacity(buf.len());
        let mut i = 0;
        'at: while i < buf.len() {
            if !self.starts[buf[i] as usize] {
                out.push(buf[i]);
                i += 1;
                continue;
            }
            for (f, r) in &self.pairs {
                if buf[i..].starts_with(f) {
                    out.extend_from_slice(r);
                    i += f.len();
                    continue 'at;
                }
            }
            let rest = &buf[i..];
            if !last
                && rest.len() < self.longest
                && self.pairs.iter().any(|(f, _)| f.starts_with(rest))
            {
                break;
            }
            out.push(buf[i]);
            i += 1;
        }
        (out, i)
    }
}

/// **`s` with `secret`'s forms replaced by `placeholder`** (the harness's
/// own answers, such as `call_api`'s).
pub fn mask(s: &[u8], secret: &str, placeholder: &str) -> Vec<u8> {
    let pairs = forms(secret)
        .into_iter()
        .map(|f| (f, placeholder.as_bytes().to_vec()))
        .collect();
    match Masker::new(pairs) {
        Some(m) => m.whole(s),
        None => s.to_vec(),
    }
}

/// **A body masked as it streams.**
pub(crate) struct Masked<B> {
    inner: B,
    m: Masker,
    /// A frame that isn't data (trailers), waiting for the kept-back bytes.
    after: Option<Frame<Bytes>>,
    done: bool,
}

impl<B> Masked<B> {
    pub(crate) fn new(inner: B, m: Masker) -> Self {
        Masked {
            inner,
            m,
            after: None,
            done: false,
        }
    }
}

impl<B> Body for Masked<B>
where
    B: Body<Data = Bytes> + Unpin,
{
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        loop {
            if let Some(f) = self.after.take() {
                return Poll::Ready(Some(Ok(f)));
            }
            if self.done {
                return Poll::Ready(None);
            }
            match Pin::new(&mut self.inner).poll_frame(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Err(e))) => return Poll::Ready(Some(Err(e))),
                Poll::Ready(Some(Ok(f))) => match f.into_data() {
                    Ok(d) => {
                        let out = self.m.feed(&d);
                        if !out.is_empty() {
                            return Poll::Ready(Some(Ok(Frame::data(Bytes::from(out)))));
                        }
                    }
                    Err(other) => {
                        let rest = self.m.finish();
                        if rest.is_empty() {
                            return Poll::Ready(Some(Ok(other)));
                        }
                        self.after = Some(other);
                        return Poll::Ready(Some(Ok(Frame::data(Bytes::from(rest)))));
                    }
                },
                Poll::Ready(None) => {
                    self.done = true;
                    let rest = self.m.finish();
                    if !rest.is_empty() {
                        return Poll::Ready(Some(Ok(Frame::data(Bytes::from(rest)))));
                    }
                }
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.done && self.after.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masker(secret: &str) -> Masker {
        Masker::new(
            forms(secret)
                .into_iter()
                .map(|f| (f, b"vilago-secret:x".to_vec()))
                .collect(),
        )
        .unwrap()
    }

    /// **Each form is masked**: as it is, URL-encoded, in base64.
    #[test]
    fn each_form_of_the_secret_is_masked() {
        let secret = "s3cr3t/k+y=ab";
        let m = masker(secret);
        for f in forms(secret) {
            let mut text = b"before ".to_vec();
            text.extend_from_slice(&f);
            text.extend_from_slice(b" after");
            assert_eq!(
                m.whole(&text),
                b"before vilago-secret:x after",
                "{}",
                String::from_utf8_lossy(&f)
            );
        }
        assert!(forms(secret).iter().any(|f| f == b"s3cr3t%2Fk%2By%3Dab"));
        assert!(forms(secret).contains(&STANDARD.encode(secret).into_bytes()));
        assert_eq!(m.whole(b"nothing here"), b"nothing here");
    }

    /// **A form split across chunks is still masked**, wherever it's split,
    /// and nothing is lost or held back at the end.
    #[test]
    fn a_form_split_across_chunks_is_masked() {
        let secret = "REAL-echo-0001-abcdef";
        let text = format!("x{{\"auth\":\"Bearer {secret}\"}} and REAL-ech at the end");
        let want = "x{\"auth\":\"Bearer vilago-secret:x\"} and REAL-ech at the end".to_string();
        for cut in 0..=text.len() {
            for cut2 in cut..=text.len() {
                let mut m = masker(secret);
                let mut out = m.feed(&text.as_bytes()[..cut]);
                out.extend(m.feed(&text.as_bytes()[cut..cut2]));
                out.extend(m.feed(&text.as_bytes()[cut2..]));
                out.extend(m.finish());
                assert_eq!(String::from_utf8(out).unwrap(), want, "{cut} {cut2}");
            }
        }
    }

    /// **A Basic token it went out in is masked too**, and a short secret
    /// isn't masked at all.
    #[test]
    fn the_basic_token_and_short_secrets() {
        use crate::protocol::{Placement, Rule};
        let e = Entry {
            connection: "git".into(),
            placeholder: "vilago-secret:git".into(),
            secret: crate::protocol::Secret::new("ghp_0123456789abcdef"),
            hosts: vec!["github.com".into()],
            placements: vec![Placement::Basic],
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
            sigv4: None,
            money: Vec::new(),
            all_money: false,
            stores: Vec::new(),
            storable: false,
            swap_only: None,
            refuses: None,
        };
        let token = STANDARD.encode("x:ghp_0123456789abcdef");
        let mut sent = HeaderMap::new();
        sent.insert(AUTHORIZATION, format!("Basic {token}").parse().unwrap());
        let m = Masker::for_request(&[&e], &["git".into()], &sent).unwrap();
        assert_eq!(
            m.whole(format!("got {token}").as_bytes()),
            b"got vilago-secret:git"
        );
        assert!(Masker::for_request(&[&e], &[], &sent).is_none(), "not used");
        assert_eq!(mask(b"key short1", "short1", "x"), b"key short1");
    }

    /// **A key as JSON may write it** (#1947 PR 2): a `/` escaped, which an
    /// answer that echoes a stored key in a JSON string carries.
    #[test]
    fn a_key_with_a_slash_is_masked_as_json_writes_it() {
        let m = Masker::new(
            forms("sk-ab/cd+ef")
                .into_iter()
                .map(|f| (f, b"vilago-secret:x".to_vec()))
                .collect(),
        )
        .unwrap();
        let out = m.whole(br#"{"echo":"sk-ab\/cd+ef","plain":"sk-ab/cd+ef"}"#);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            r#"{"echo":"vilago-secret:x","plain":"vilago-secret:x"}"#
        );
    }
}
