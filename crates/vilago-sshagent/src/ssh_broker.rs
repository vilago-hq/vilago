//! **The SSH broker** (Ponto step 17a; the design's "Step 17: the SSH
//! broker", `docs/designs/2026-10-31-ponto.md#step-17-ssh-broker`): an
//! ssh-agent for one grant, which signs with keys the harness holds, and
//! only to sign in to a server a connection pins, as a user it names.
//!
//! **What it checks before it signs** (j2's list on #1470):
//! - **One bind on each agent connection** (`session-bind@openssh.com`,
//!   which OpenSSH sends from 8.9), not for forwarding: the server's host
//!   key, pinned by one of the grant's connections, its signature over the
//!   session's id verified, an id of 32 to 64 bytes, and no `ssh-rsa`
//!   (SHA-1) signature. A second bind spoils the connection: nothing more is
//!   signed on it.
//! - **The data is a userauth request and nothing more:** that session's id,
//!   byte 50, a user the server lists, `ssh-connection`, `publickey` or
//!   `publickey-hostbound-v00@openssh.com` (whose host key must be the bound
//!   one), `TRUE`, `ssh-ed25519`, the connection's own key, and no byte
//!   after.
//!
//! **Everything else gets `SSH_AGENT_FAILURE`:** an unbound session, a host
//! key not pinned, a user not listed, a bind for forwarding, adding,
//! removing or locking keys, and any other data, `SSHSIG` among it, so
//! `ssh-keygen -Y sign` makes nothing that could be used elsewhere.
//!
//! **Where it runs:** `vilago ssh-agent`, a process of its own for each
//! grant (step 17a's second part starts it), confined with no files and no
//! network before it reads its keys from stdin. It serves the listening
//! socket the harness hands it as fd 3, and says each sign-in it signed or
//! refused, one JSON line each, on stdout. It never connects anywhere, so
//! where a signature goes is decided by the server's host key, not by an
//! address.

use anyhow::{bail, Context as _, Result};
use ed25519_dalek::Signer as _;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use zeroize::Zeroize as _;

// The agent protocol's numbers (draft-ietf-sshm-ssh-agent, and OpenSSH's
// PROTOCOL.agent for the extension).
const FAILURE: u8 = 5;
const SUCCESS: u8 = 6;
const REQUEST_IDENTITIES: u8 = 11;
const IDENTITIES_ANSWER: u8 = 12;
const SIGN_REQUEST: u8 = 13;
const SIGN_RESPONSE: u8 = 14;
const EXTENSION: u8 = 27;
const SESSION_BIND: &[u8] = b"session-bind@openssh.com";
/// `SSH_MSG_USERAUTH_REQUEST`.
const USERAUTH_REQUEST: u8 = 50;
const ED25519: &[u8] = b"ssh-ed25519";

/// **The longest message read**, as OpenSSH's own agent caps it
/// (`AGENT_MAX_LEN`). A longer one closes the connection.
pub(crate) const MESSAGE_MAX: usize = 256 * 1024;
/// **The most agent connections served at once.** One more is closed at
/// once: each `ssh` holds one while it signs in.
pub(crate) const CONNECTIONS_MAX: usize = 64;
/// A session's id is its key exchange's hash: SHA-256's 32 bytes at least,
/// SHA-512's 64 at most.
const SESSION_ID_MIN: usize = 32;
/// **The most of what a caller sent that a refusal quotes** (j2's P2 on
/// #1478): a user's name, an extension's. The rest is cut, so a turn can't
/// fill the harness's log through the broker.
pub(crate) const QUOTED_MAX: usize = 40;
/// **The most it reads on stdin**: its keys and their servers.
const STDIN_MAX: usize = 1 << 20;
const SESSION_ID_MAX: usize = 64;

// ---------------------------------------------------------------------------
// What it's given
// ---------------------------------------------------------------------------

/// **What the harness hands `vilago ssh-agent`** on stdin, as JSON: the
/// grant's SSH connections.
#[derive(Debug, Deserialize, Serialize)]
pub struct Given {
    pub connections: Vec<GivenConnection>,
}

/// One SSH connection: its id, its key's 32-byte seed in hex, and its
/// servers.
#[derive(Debug, Deserialize, Serialize)]
pub struct GivenConnection {
    pub id: String,
    pub seed: String,
    pub servers: Vec<GivenServer>,
}

/// A server: the name agents use, the users it may sign in as, and its
/// pinned host keys, each as `known_hosts` gives it: the key's type, a
/// space, then its blob in base64.
#[derive(Debug, Deserialize, Serialize)]
pub struct GivenServer {
    pub name: String,
    pub users: Vec<String>,
    pub host_keys: Vec<String>,
}

/// **A connection's key and what it may sign for.**
pub(crate) struct Identity {
    pub(crate) connection: String,
    key: ed25519_dalek::SigningKey,
    /// Its public half as the protocol carries it.
    blob: Vec<u8>,
    servers: Vec<Server>,
}

struct Server {
    name: String,
    users: Vec<String>,
    host_keys: Vec<Vec<u8>>,
}

/// **The broker: a grant's identities.**
pub struct Broker {
    ids: Vec<Identity>,
}

impl Broker {
    /// The broker for what the harness gave, or why it can't serve it.
    pub fn new(given: &Given) -> Result<Self> {
        let mut ids = Vec::new();
        for c in &given.connections {
            let mut bytes = hex(&c.seed).unwrap_or_default();
            let seed: Option<[u8; 32]> = bytes.as_slice().try_into().ok();
            bytes.zeroize();
            let mut seed = seed.with_context(|| format!("{}'s key isn't a 32-byte seed", c.id))?;
            let key = ed25519_dalek::SigningKey::from_bytes(&seed);
            seed.zeroize();
            let blob = ed25519_blob(key.verifying_key().as_bytes());
            let mut servers = Vec::new();
            for s in &c.servers {
                let mut host_keys = Vec::new();
                for line in &s.host_keys {
                    host_keys.push(
                        host_key_blob(line)
                            .with_context(|| format!("{}'s host key {line:?}", s.name))?,
                    );
                }
                if s.users.is_empty() || host_keys.is_empty() {
                    bail!("{} names no user or pins no host key", s.name);
                }
                servers.push(Server {
                    name: s.name.clone(),
                    users: s.users.clone(),
                    host_keys,
                });
            }
            if ids.iter().any(|i: &Identity| i.blob == blob) {
                bail!("{}'s key is another connection's", c.id);
            }
            ids.push(Identity {
                connection: c.id.clone(),
                key,
                blob,
                servers,
            });
        }
        Ok(Broker { ids })
    }

    /// Whether any of its connections pins this host key.
    fn pinned(&self, host_key: &[u8]) -> bool {
        self.ids
            .iter()
            .flat_map(|i| &i.servers)
            .any(|s| s.host_keys.iter().any(|k| k == host_key))
    }
}

/// `ssh-ed25519`'s blob for a public key: its name, then the key.
pub fn ed25519_blob(public: &[u8; 32]) -> Vec<u8> {
    let mut b = Vec::new();
    put_string(&mut b, ED25519);
    put_string(&mut b, public);
    b
}

/// **A `known_hosts` key, `<type> <base64>`, as its blob**: one whose blob
/// names the same type, and of a type the broker can verify.
pub fn host_key_blob(line: &str) -> Result<Vec<u8>> {
    use base64::Engine as _;
    let mut parts = line.split_whitespace();
    let (Some(kind), Some(b64)) = (parts.next(), parts.next()) else {
        bail!("not `<type> <base64>`");
    };
    let blob = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .context("its blob isn't base64")?;
    let named = Reader::new(&blob)
        .string()
        .context("its blob names no type")?;
    if named != kind.as_bytes() {
        bail!("its blob is a {}", String::from_utf8_lossy(named));
    }
    HostKey::parse(&blob).map_err(|e| anyhow::anyhow!(e))?;
    Ok(blob)
}

// ---------------------------------------------------------------------------
// What it says
// ---------------------------------------------------------------------------

/// **What the broker did**, one line each on stdout for the harness's log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    /// A sign-in it signed: the connection, the server's name and the user.
    Signed {
        connection: String,
        server: String,
        user: String,
    },
    /// A request it refused, and why, in a few words.
    Refused { why: String },
}

// ---------------------------------------------------------------------------
// One agent connection
// ---------------------------------------------------------------------------

/// What one agent connection is bound to.
#[derive(Debug, PartialEq)]
enum Bound {
    Not,
    To {
        host_key: Vec<u8>,
        session_id: Vec<u8>,
    },
    /// Bound twice, or for forwarding: nothing more is signed on it.
    Spoiled,
}

/// **One agent connection's state**, which lives as long as the socket.
pub(crate) struct Conn<'a> {
    broker: &'a Broker,
    bound: Bound,
}

impl<'a> Conn<'a> {
    pub(crate) fn new(broker: &'a Broker) -> Self {
        Conn {
            broker,
            bound: Bound::Not,
        }
    }

    /// **The answer to one message** (its type and contents, without the
    /// length), and what to log.
    pub(crate) fn answer(&mut self, msg: &[u8]) -> (Vec<u8>, Option<Said>) {
        let refused = |why: String| (vec![FAILURE], Some(Said::Refused { why }));
        match msg.first().copied() {
            Some(REQUEST_IDENTITIES) if msg.len() == 1 => (self.identities(), None),
            Some(SIGN_REQUEST) => match self.sign(&msg[1..]) {
                Ok((sig, said)) => {
                    let mut out = vec![SIGN_RESPONSE];
                    put_string(&mut out, &sig);
                    (out, Some(said))
                }
                Err(why) => refused(why),
            },
            Some(EXTENSION) => match self.extension(&msg[1..]) {
                Ok(()) => (vec![SUCCESS], None),
                Err(why) => refused(why),
            },
            // Adding, removing and locking keys, smartcards, and anything
            // a later protocol adds: refused, as is a message out of shape.
            Some(t) => refused(format!("message {t} isn't one the broker answers")),
            None => refused("an empty message".into()),
        }
    }

    /// Its keys, each with `vilago:<connection>` as its comment.
    fn identities(&self) -> Vec<u8> {
        let mut out = vec![IDENTITIES_ANSWER];
        put_u32(&mut out, self.broker.ids.len() as u32);
        for i in &self.broker.ids {
            put_string(&mut out, &i.blob);
            put_string(&mut out, format!("vilago:{}", i.connection).as_bytes());
        }
        out
    }

    /// **`session-bind@openssh.com`**, the one extension it takes.
    fn extension(&mut self, body: &[u8]) -> Result<(), String> {
        let mut r = Reader::new(body);
        let name = r.string().ok_or("an extension with no name")?;
        if name != SESSION_BIND {
            return Err(format!(
                "the extension {} isn't one the broker answers",
                quoted(name)
            ));
        }
        let host_key = r.string().ok_or("a bind with no host key")?;
        let session_id = r.string().ok_or("a bind with no session id")?;
        let sig = r.string().ok_or("a bind with no signature")?;
        let forwarding = r
            .boolean()
            .ok_or("a bind that doesn't say if it's forwarded")?;
        if !r.done() {
            return Err("a bind with bytes after it".into());
        }
        if self.bound != Bound::Not {
            self.bound = Bound::Spoiled;
            return Err("a second bind on one connection; nothing more is signed on it".into());
        }
        if forwarding {
            self.bound = Bound::Spoiled;
            return Err("a bind for a forwarded agent; forwarding is refused".into());
        }
        if !(SESSION_ID_MIN..=SESSION_ID_MAX).contains(&session_id.len()) {
            return Err(format!("a session id of {} bytes", session_id.len()));
        }
        if !self.broker.pinned(host_key) {
            return Err("a server whose host key no connection pins".into());
        }
        HostKey::parse(host_key)?.verify(session_id, sig)?;
        self.bound = Bound::To {
            host_key: host_key.to_vec(),
            session_id: session_id.to_vec(),
        };
        Ok(())
    }

    /// **A sign request**: the signature, or why not.
    fn sign(&self, body: &[u8]) -> Result<(Vec<u8>, Said), String> {
        let mut r = Reader::new(body);
        let key = r.string().ok_or("a sign request with no key")?;
        let data = r.string().ok_or("a sign request with no data")?;
        let _flags = r.u32().ok_or("a sign request with no flags")?;
        if !r.done() {
            return Err("a sign request with bytes after it".into());
        }
        let id = self
            .broker
            .ids
            .iter()
            .find(|i| i.blob == key)
            .ok_or("a key that isn't one of the broker's")?;
        let Bound::To {
            host_key,
            session_id,
        } = &self.bound
        else {
            return Err(match self.bound {
                Bound::Spoiled => "a connection bound twice or for forwarding",
                _ => "a session not bound to a server",
            }
            .into());
        };
        let user = userauth(data, session_id, host_key, &id.blob)?;
        // **Every server of its connection that pins this key** (j2's P5 on
        // #1478): one host can be two servers, each with its own users.
        let pinning: Vec<&Server> = id
            .servers
            .iter()
            .filter(|s| s.host_keys.iter().any(|k| k == host_key))
            .collect();
        let first = pinning
            .first()
            .ok_or_else(|| format!("a server {} doesn't pin", id.connection))?;
        let server = pinning
            .iter()
            .find(|s| s.users.iter().any(|u| u.as_bytes() == user))
            .ok_or_else(|| {
                format!(
                    "{} isn't a user {} may sign in to {} as",
                    quoted(user),
                    id.connection,
                    first.name
                )
            })?;
        let mut sig = Vec::new();
        put_string(&mut sig, ED25519);
        put_string(&mut sig, &id.key.sign(data).to_bytes());
        Ok((
            sig,
            Said::Signed {
                connection: id.connection.clone(),
                server: server.name.clone(),
                user: String::from_utf8_lossy(user).into_owned(),
            },
        ))
    }
}

/// **The data, if it's a userauth request for this session and key** (j2's
/// N5 on #1470): its user, or why not.
fn userauth<'d>(
    data: &'d [u8],
    session_id: &[u8],
    host_key: &[u8],
    key: &[u8],
) -> Result<&'d [u8], String> {
    let mut r = Reader::new(data);
    let not = |what: &str| format!("data that isn't a userauth request: {what}");
    if r.string() != Some(session_id) {
        return Err(not("another session's id"));
    }
    if r.u8() != Some(USERAUTH_REQUEST) {
        return Err(not("not message 50"));
    }
    let user = r.string().ok_or_else(|| not("no user"))?;
    if r.string() != Some(b"ssh-connection".as_slice()) {
        return Err(not("not for ssh-connection"));
    }
    let hostbound = match r.string() {
        Some(b"publickey") => false,
        Some(b"publickey-hostbound-v00@openssh.com") => true,
        _ => return Err(not("not by public key")),
    };
    if r.boolean() != Some(true) {
        return Err(not("no signature asked for"));
    }
    if r.string() != Some(ED25519) {
        return Err(not("another algorithm than ssh-ed25519"));
    }
    if r.string() != Some(key) {
        return Err(not("another key than the one asked to sign"));
    }
    if hostbound && r.string() != Some(host_key) {
        return Err(not("another server than the bound one"));
    }
    if !r.done() {
        return Err(not("bytes after it"));
    }
    Ok(user)
}

// ---------------------------------------------------------------------------
// Host keys
// ---------------------------------------------------------------------------

/// **A server's host key**, of a type the broker can verify.
enum HostKey<'k> {
    Ed25519(&'k [u8]),
    Ecdsa {
        name: &'k [u8],
        point: &'k [u8],
        size: usize,
        alg: &'static dyn ::ring::signature::VerificationAlgorithm,
    },
    Rsa {
        e: &'k [u8],
        n: &'k [u8],
    },
}

impl<'k> HostKey<'k> {
    fn parse(blob: &'k [u8]) -> Result<Self, String> {
        let mut r = Reader::new(blob);
        let kind = r.string().ok_or("a host key with no type")?;
        let key = match kind {
            b"ssh-ed25519" => {
                let pk = r
                    .string()
                    .filter(|p| p.len() == 32)
                    .ok_or("a short ed25519 key")?;
                HostKey::Ed25519(pk)
            }
            b"ecdsa-sha2-nistp256" | b"ecdsa-sha2-nistp384" => {
                let (curve, size, alg): (
                    &[u8],
                    _,
                    &'static dyn ::ring::signature::VerificationAlgorithm,
                ) = if kind == b"ecdsa-sha2-nistp256" {
                    (b"nistp256", 32, &::ring::signature::ECDSA_P256_SHA256_FIXED)
                } else {
                    (b"nistp384", 48, &::ring::signature::ECDSA_P384_SHA384_FIXED)
                };
                if r.string() != Some(curve) {
                    return Err("an ECDSA key whose curve isn't its type's".into());
                }
                let point = r.string().ok_or("an ECDSA key with no point")?;
                HostKey::Ecdsa {
                    name: kind,
                    point,
                    size,
                    alg,
                }
            }
            b"ssh-rsa" => {
                let e = mpint(r.string().ok_or("an RSA key with no exponent")?)?;
                let n = mpint(r.string().ok_or("an RSA key with no modulus")?)?;
                HostKey::Rsa { e, n }
            }
            other => {
                return Err(format!(
                    "a host key of type {:?}, which the broker doesn't verify",
                    String::from_utf8_lossy(other)
                ))
            }
        };
        if !r.done() {
            return Err("a host key with bytes after it".into());
        }
        Ok(key)
    }

    /// **Its signature over a session's id**, checked.
    fn verify(&self, session_id: &[u8], sig: &[u8]) -> Result<(), String> {
        let mut r = Reader::new(sig);
        let alg = r.string().ok_or("a signature with no algorithm")?;
        let raw = r.string().ok_or("a signature with nothing in it")?;
        if !r.done() {
            return Err("a signature with bytes after it".into());
        }
        let bad = || "a host key signature that doesn't verify".to_string();
        match self {
            HostKey::Ed25519(pk) => {
                if alg != ED25519 {
                    return Err(bad());
                }
                let pk: [u8; 32] = (*pk).try_into().map_err(|_| bad())?;
                let sig: [u8; 64] = raw.try_into().map_err(|_| bad())?;
                ed25519_dalek::VerifyingKey::from_bytes(&pk)
                    .map_err(|_| bad())?
                    .verify_strict(session_id, &ed25519_dalek::Signature::from_bytes(&sig))
                    .map_err(|_| bad())
            }
            HostKey::Ecdsa {
                name,
                point,
                size,
                alg: verify,
            } => {
                if alg != *name {
                    return Err(bad());
                }
                let mut rs = Reader::new(raw);
                let (Some(r_), Some(s_)) = (rs.string(), rs.string()) else {
                    return Err(bad());
                };
                if !rs.done() {
                    return Err(bad());
                }
                let mut fixed = fixed_width(r_, *size).ok_or_else(bad)?;
                fixed.extend(fixed_width(s_, *size).ok_or_else(bad)?);
                ::ring::signature::UnparsedPublicKey::new(*verify, point)
                    .verify(session_id, &fixed)
                    .map_err(|_| bad())
            }
            HostKey::Rsa { e, n } => {
                let params = match alg {
                    b"rsa-sha2-256" => &::ring::signature::RSA_PKCS1_2048_8192_SHA256,
                    b"rsa-sha2-512" => &::ring::signature::RSA_PKCS1_2048_8192_SHA512,
                    b"ssh-rsa" => return Err("an ssh-rsa (SHA-1) host key signature".into()),
                    _ => return Err(bad()),
                };
                ::ring::signature::RsaPublicKeyComponents { n: *n, e: *e }
                    .verify(params, session_id, raw)
                    .map_err(|_| bad())
            }
        }
    }
}

/// **An mpint's magnitude**, without its leading zeros: a negative one is
/// refused, since no key or signature number is.
fn mpint(b: &[u8]) -> Result<&[u8], String> {
    if b.first().is_some_and(|&x| x & 0x80 != 0) {
        return Err("a negative number in a key".into());
    }
    let start = b.iter().position(|&x| x != 0).unwrap_or(b.len());
    Ok(&b[start..])
}

/// An ECDSA signature's `r` or `s`, an mpint, as `size` big-endian bytes.
fn fixed_width(b: &[u8], size: usize) -> Option<Vec<u8>> {
    let m = mpint(b).ok()?;
    if m.is_empty() || m.len() > size {
        return None;
    }
    let mut out = vec![0; size - m.len()];
    out.extend_from_slice(m);
    Some(out)
}

// ---------------------------------------------------------------------------
// The wire
// ---------------------------------------------------------------------------

/// Reads the protocol's types off a buffer.
struct Reader<'b> {
    b: &'b [u8],
}

impl<'b> Reader<'b> {
    fn new(b: &'b [u8]) -> Self {
        Reader { b }
    }

    fn take(&mut self, n: usize) -> Option<&'b [u8]> {
        if self.b.len() < n {
            return None;
        }
        let (head, rest) = self.b.split_at(n);
        self.b = rest;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn string(&mut self) -> Option<&'b [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    /// The protocol's boolean: 0 or 1, and nothing else.
    fn boolean(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn done(&self) -> bool {
        self.b.is_empty()
    }
}

fn put_u32(out: &mut Vec<u8>, n: u32) {
    out.extend_from_slice(&n.to_be_bytes());
}

fn put_string(out: &mut Vec<u8>, s: &[u8]) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s);
}

/// **What a caller sent, as a refusal quotes it**: at most [`QUOTED_MAX`]
/// characters, in quotes.
fn quoted(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    let mut cut: String = s.chars().take(QUOTED_MAX).collect();
    if s.chars().count() > QUOTED_MAX {
        cut.push('…');
    }
    format!("{cut:?}")
}

/// **An `accept` that's worth trying again** (j2's P4 on #1478): a
/// connection that went before it was taken, or for want of a file, a
/// buffer or memory, which a moment may free.
pub(crate) fn transient(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::Interrupted
        || matches!(
            e.raw_os_error(),
            Some(
                libc::ECONNABORTED
                    | libc::EMFILE
                    | libc::ENFILE
                    | libc::ENOBUFS
                    | libc::ENOMEM
                    | libc::EAGAIN
            )
        )
}

fn hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// **One message off a stream**: `None` at its end, or for a length that is
/// zero or past [`MESSAGE_MAX`], which ends the connection too.
fn read_message(s: &mut impl Read) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len).ok()?;
    let n = u32::from_be_bytes(len) as usize;
    if n == 0 || n > MESSAGE_MAX {
        return None;
    }
    let mut msg = vec![0u8; n];
    s.read_exact(&mut msg).ok()?;
    Some(msg)
}

fn write_message(s: &mut impl Write, msg: &[u8]) -> std::io::Result<()> {
    let mut out = Vec::with_capacity(4 + msg.len());
    put_string(&mut out, msg);
    s.write_all(&out)
}

/// **One agent connection, to its end.**
pub(crate) fn serve_one(broker: &Broker, mut s: UnixStream, said: &(dyn Fn(Said) + Sync)) {
    let mut conn = Conn::new(broker);
    while let Some(msg) = read_message(&mut s) {
        let (answer, what) = conn.answer(&msg);
        if let Some(w) = what {
            said(w);
        }
        if write_message(&mut s, &answer).is_err() {
            return;
        }
    }
}

/// **Every agent connection on `listener`**, each on a thread of its own, at
/// most [`CONNECTIONS_MAX`] at once. Returns only if accepting fails.
pub(crate) fn serve(
    broker: Arc<Broker>,
    listener: UnixListener,
    said: Arc<dyn Fn(Said) + Send + Sync>,
) -> std::io::Error {
    let open = Arc::new(AtomicUsize::new(0));
    loop {
        let s = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if transient(&e) => {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            }
            Err(e) => return e,
        };
        if open.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS_MAX {
            open.fetch_sub(1, Ordering::SeqCst);
            said(Said::Refused {
                why: format!("more than {CONNECTIONS_MAX} connections at once"),
            });
            continue;
        }
        let (b, o, w) = (broker.clone(), open.clone(), said.clone());
        let spawned = std::thread::Builder::new()
            .name("ssh-agent".into())
            .spawn(move || {
                serve_one(&b, s, &*w);
                o.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            open.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

// ---------------------------------------------------------------------------
// The process
// ---------------------------------------------------------------------------

/// **`vilago ssh-agent` confines itself before it reads a line:** no file
/// and no network. It needs neither: its keys come on stdin, its socket is
/// the one it was handed, and it signs with what it holds.
///
/// **And not dumpable, first** (j2's P1 on #1478), as the proxy: nothing
/// else running as this user may attach to it, read its memory or get a
/// core file. Its memory is where the grant's SSH keys are.
pub fn confine_self() -> Result<()> {
    // SAFETY: prctl with these arguments only changes this process's flag.
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
        return Err(std::io::Error::last_os_error()).context("not dumpable");
    }
    vilago_sandbox::Sandbox::new().build()?.apply_to_self()
}

/// **`vilago ssh-agent`**, once confined: read what it's given, then serve
/// fd 3 until it's stopped. The status is why it ended.
pub fn process_main() -> i32 {
    // **Read whole, into one buffer that never moves** (j2's note on
    // #1480): fd 0 unbuffered, so no stdin buffer keeps a copy, into room
    // reserved up front for the most it reads, so no growth leaves one in
    // freed memory.
    use std::os::fd::FromRawFd as _;
    let stdin = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(0) });
    let mut text: Vec<u8> = Vec::with_capacity(STDIN_MAX + 1);
    if let Err(e) = (&*stdin).take(STDIN_MAX as u64 + 1).read_to_end(&mut text) {
        text.zeroize();
        eprintln!("vilago ssh-agent: reading stdin: {e}");
        return 1;
    }
    if text.len() > STDIN_MAX {
        text.zeroize();
        eprintln!("vilago ssh-agent: more than {STDIN_MAX} bytes on stdin");
        return 1;
    }
    // **What it's given holds every key of the grant** (j2's P1): nothing
    // of it is left in memory once the broker is made.
    let parsed = serde_json::from_slice::<Given>(&text);
    text.zeroize();
    let broker = match parsed
        .context("what it was given isn't its JSON")
        .and_then(|mut g| {
            let b = Broker::new(&g);
            for c in &mut g.connections {
                c.seed.zeroize();
            }
            b
        }) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("vilago ssh-agent: {e:#}");
            return 1;
        }
    };
    // **fd 3 is the listening socket the harness made** in the grant's own
    // directory: this process could neither make nor reach it. Blocking, so
    // `accept` waits (j2's P4).
    let listener = unsafe { UnixListener::from_raw_fd(3) };
    if let Err(e) = listener.set_nonblocking(false) {
        eprintln!("vilago ssh-agent: fd 3: {e}");
        return 1;
    }
    let out = Mutex::new(std::io::stdout());
    let said: Arc<dyn Fn(Said) + Send + Sync> = Arc::new(move |s: Said| {
        if let Ok(line) = serde_json::to_string(&s) {
            let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
            let _ = writeln!(o, "{line}");
            let _ = o.flush();
        }
    });
    let e = serve(Arc::new(broker), listener, said);
    eprintln!("vilago ssh-agent: accepting: {e}");
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::ring::rand::SystemRandom;
    use ::ring::signature::{EcdsaKeyPair, KeyPair as _, RsaKeyPair};
    use base64::Engine as _;
    use vilago_core::hex::encode as to_hex;

    /// A test-only RSA key, PKCS#8: no server anywhere holds it.
    const RSA_TEST_KEY: &[u8] = include_bytes!("ssh_broker_test_rsa.der");

    fn b64(b: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(b)
    }

    /// A server's host key, which signs session ids.
    enum Host {
        Ed(ed25519_dalek::SigningKey),
        Ec(EcdsaKeyPair, &'static str, &'static str),
        Rsa(RsaKeyPair),
    }

    impl Host {
        fn ed(n: u8) -> Self {
            Host::Ed(ed25519_dalek::SigningKey::from_bytes(&[n; 32]))
        }

        fn ec(p384: bool) -> Self {
            let rng = SystemRandom::new();
            let (alg, name, curve) = if p384 {
                (
                    &::ring::signature::ECDSA_P384_SHA384_FIXED_SIGNING,
                    "ecdsa-sha2-nistp384",
                    "nistp384",
                )
            } else {
                (
                    &::ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
                    "ecdsa-sha2-nistp256",
                    "nistp256",
                )
            };
            let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
            Host::Ec(
                EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref(), &rng).unwrap(),
                name,
                curve,
            )
        }

        fn rsa() -> Self {
            Host::Rsa(RsaKeyPair::from_pkcs8(RSA_TEST_KEY).unwrap())
        }

        fn blob(&self) -> Vec<u8> {
            let mut b = Vec::new();
            match self {
                Host::Ed(k) => {
                    put_string(&mut b, b"ssh-ed25519");
                    put_string(&mut b, k.verifying_key().as_bytes());
                }
                Host::Ec(k, name, curve) => {
                    put_string(&mut b, name.as_bytes());
                    put_string(&mut b, curve.as_bytes());
                    put_string(&mut b, k.public_key().as_ref());
                }
                Host::Rsa(k) => {
                    let c = ::ring::signature::RsaPublicKeyComponents::<Vec<u8>>::from(k.public());
                    put_string(&mut b, b"ssh-rsa");
                    put_string(&mut b, &as_mpint(&c.e));
                    put_string(&mut b, &as_mpint(&c.n));
                }
            }
            b
        }

        fn line(&self) -> String {
            let blob = self.blob();
            let kind = Reader::new(&blob).string().unwrap().to_vec();
            format!("{} {}", String::from_utf8(kind).unwrap(), b64(&blob))
        }

        /// Its signature over `id`, as `session-bind` carries it.
        fn sign(&self, id: &[u8], rsa_alg: &str) -> Vec<u8> {
            let rng = SystemRandom::new();
            let mut out = Vec::new();
            match self {
                Host::Ed(k) => {
                    put_string(&mut out, b"ssh-ed25519");
                    put_string(&mut out, &k.sign(id).to_bytes());
                }
                Host::Ec(k, name, _) => {
                    let fixed = k.sign(&rng, id).unwrap();
                    let (r, s) = fixed.as_ref().split_at(fixed.as_ref().len() / 2);
                    let mut inner = Vec::new();
                    put_string(&mut inner, &as_mpint(r));
                    put_string(&mut inner, &as_mpint(s));
                    put_string(&mut out, name.as_bytes());
                    put_string(&mut out, &inner);
                }
                Host::Rsa(k) => {
                    let params: &'static dyn ::ring::signature::RsaEncoding = match rsa_alg {
                        "rsa-sha2-512" => &::ring::signature::RSA_PKCS1_SHA512,
                        _ => &::ring::signature::RSA_PKCS1_SHA256,
                    };
                    let mut sig = vec![0; k.public().modulus_len()];
                    k.sign(params, &rng, id, &mut sig).unwrap();
                    put_string(&mut out, rsa_alg.as_bytes());
                    put_string(&mut out, &sig);
                }
            }
            out
        }
    }

    /// An unsigned big-endian number as an mpint.
    fn as_mpint(b: &[u8]) -> Vec<u8> {
        let start = b.iter().position(|&x| x != 0).unwrap_or(b.len());
        let mut v = b[start..].to_vec();
        if v.first().is_some_and(|&x| x & 0x80 != 0) {
            v.insert(0, 0);
        }
        v
    }

    const SEED: [u8; 32] = [7; 32];
    const OTHER_SEED: [u8; 32] = [9; 32];

    fn our_blob(seed: [u8; 32]) -> Vec<u8> {
        ed25519_blob(
            ed25519_dalek::SigningKey::from_bytes(&seed)
                .verifying_key()
                .as_bytes(),
        )
    }

    /// A broker whose connection `home` pins `host` for `jexample`, and
    /// whose connection `lab` pins `lab` for `pi`.
    fn broker(host: &Host, lab: &Host) -> Broker {
        Broker::new(&Given {
            connections: vec![
                GivenConnection {
                    id: "home".into(),
                    seed: to_hex(&SEED),
                    servers: vec![GivenServer {
                        name: "home".into(),
                        users: vec!["jexample".into()],
                        host_keys: vec![host.line()],
                    }],
                },
                GivenConnection {
                    id: "lab".into(),
                    seed: to_hex(&OTHER_SEED),
                    servers: vec![GivenServer {
                        name: "lab".into(),
                        users: vec!["pi".into()],
                        host_keys: vec![lab.line()],
                    }],
                },
            ],
        })
        .unwrap()
    }

    fn bind_msg(host_key: &[u8], id: &[u8], sig: &[u8], forwarding: bool) -> Vec<u8> {
        let mut m = vec![EXTENSION];
        put_string(&mut m, SESSION_BIND);
        put_string(&mut m, host_key);
        put_string(&mut m, id);
        put_string(&mut m, sig);
        m.push(u8::from(forwarding));
        m
    }

    fn bind(host: &Host, id: &[u8]) -> Vec<u8> {
        bind_msg(&host.blob(), id, &host.sign(id, "rsa-sha2-256"), false)
    }

    /// What OpenSSH signs to sign in: a userauth request.
    struct Auth {
        id: Vec<u8>,
        msg: u8,
        user: String,
        service: String,
        method: String,
        has_sig: u8,
        alg: String,
        key: Vec<u8>,
        host_key: Option<Vec<u8>>,
        after: Vec<u8>,
    }

    fn auth(id: &[u8], user: &str) -> Auth {
        Auth {
            id: id.to_vec(),
            msg: 50,
            user: user.into(),
            service: "ssh-connection".into(),
            method: "publickey".into(),
            has_sig: 1,
            alg: "ssh-ed25519".into(),
            key: our_blob(SEED),
            host_key: None,
            after: Vec::new(),
        }
    }

    /// `jexample`'s userauth request on [`ID`], with one thing changed.
    fn changed(f: impl FnOnce(&mut Auth)) -> Auth {
        let mut a = auth(&ID, "jexample");
        f(&mut a);
        a
    }

    impl Auth {
        fn data(&self) -> Vec<u8> {
            let mut d = Vec::new();
            put_string(&mut d, &self.id);
            d.push(self.msg);
            put_string(&mut d, self.user.as_bytes());
            put_string(&mut d, self.service.as_bytes());
            put_string(&mut d, self.method.as_bytes());
            d.push(self.has_sig);
            put_string(&mut d, self.alg.as_bytes());
            put_string(&mut d, &self.key);
            if let Some(h) = &self.host_key {
                put_string(&mut d, h);
            }
            d.extend_from_slice(&self.after);
            d
        }
    }

    fn sign_msg(key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut m = vec![SIGN_REQUEST];
        put_string(&mut m, key);
        put_string(&mut m, data);
        put_u32(&mut m, 0);
        m
    }

    const ID: [u8; 32] = [0x5a; 32];

    fn refused(out: &(Vec<u8>, Option<Said>), why: &str) {
        assert_eq!(out.0, [FAILURE], "{:?}", out.1);
        match &out.1 {
            Some(Said::Refused { why: w }) => assert!(w.contains(why), "{w:?} for {why:?}"),
            other => panic!("{other:?} for {why:?}"),
        }
    }

    /// The signature in a sign response, checked against our key.
    fn signed_by(out: &(Vec<u8>, Option<Said>), seed: [u8; 32], data: &[u8]) {
        assert_eq!(out.0[0], SIGN_RESPONSE, "{:?}", out.1);
        let mut r = Reader::new(&out.0[1..]);
        let blob = r.string().unwrap();
        assert!(r.done());
        let mut b = Reader::new(blob);
        assert_eq!(b.string(), Some(ED25519));
        let sig: [u8; 64] = b.string().unwrap().try_into().unwrap();
        assert!(b.done());
        ed25519_dalek::SigningKey::from_bytes(&seed)
            .verifying_key()
            .verify_strict(data, &ed25519_dalek::Signature::from_bytes(&sig))
            .expect("it verifies");
    }

    /// **A bound session to a pinned server signs its userauth request**,
    /// plain and host-bound, and the log names the connection, server and
    /// user.
    #[test]
    fn a_bound_sign_in_to_a_pinned_server_is_signed() {
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let b = broker(&host, &lab);
        let mut c = Conn::new(&b);
        assert_eq!(c.answer(&bind(&host, &ID)).0, [SUCCESS]);
        let data = auth(&ID, "jexample").data();
        let out = c.answer(&sign_msg(&our_blob(SEED), &data));
        signed_by(&out, SEED, &data);
        assert_eq!(
            out.1,
            Some(Said::Signed {
                connection: "home".into(),
                server: "home".into(),
                user: "jexample".into()
            })
        );
        let data = changed(|a| {
            a.method = "publickey-hostbound-v00@openssh.com".into();
            a.host_key = Some(host.blob());
        })
        .data();
        signed_by(&c.answer(&sign_msg(&our_blob(SEED), &data)), SEED, &data);
    }

    /// **Each host key type it takes verifies**: ECDSA on P-256 and P-384,
    /// and RSA with SHA-256 and SHA-512. RSA with SHA-1 is refused.
    #[test]
    fn ecdsa_and_rsa_host_keys_verify_and_sha1_is_refused() {
        let lab = Host::ed(2);
        for host in [Host::ec(false), Host::ec(true), Host::rsa()] {
            let b = broker(&host, &lab);
            let mut c = Conn::new(&b);
            assert_eq!(c.answer(&bind(&host, &ID)).0, [SUCCESS], "{}", host.line());
            let data = auth(&ID, "jexample").data();
            signed_by(&c.answer(&sign_msg(&our_blob(SEED), &data)), SEED, &data);
        }
        let host = Host::rsa();
        let b = broker(&host, &lab);
        let m = bind_msg(&host.blob(), &ID, &host.sign(&ID, "rsa-sha2-512"), false);
        assert_eq!(Conn::new(&b).answer(&m).0, [SUCCESS]);
        let m = bind_msg(&host.blob(), &ID, &host.sign(&ID, "ssh-rsa"), false);
        refused(&Conn::new(&b).answer(&m), "SHA-1");
    }

    /// **A bind is refused** for a host key no connection pins, a signature
    /// that doesn't verify (another key's, or over another id), a session id
    /// too short or too long, and forwarding.
    #[test]
    fn a_bind_is_refused_unless_pinned_verified_and_not_forwarded() {
        let (host, lab, stranger) = (Host::ed(1), Host::ed(2), Host::ed(3));
        let b = broker(&host, &lab);
        refused(
            &Conn::new(&b).answer(&bind(&stranger, &ID)),
            "no connection pins",
        );
        let forged = bind_msg(&host.blob(), &ID, &stranger.sign(&ID, ""), false);
        refused(&Conn::new(&b).answer(&forged), "doesn't verify");
        let other_id = bind_msg(&host.blob(), &ID, &host.sign(&[1; 32], ""), false);
        refused(&Conn::new(&b).answer(&other_id), "doesn't verify");
        refused(&Conn::new(&b).answer(&bind(&host, &[5; 31])), "31 bytes");
        refused(&Conn::new(&b).answer(&bind(&host, &[5; 65])), "65 bytes");
        assert_eq!(Conn::new(&b).answer(&bind(&host, &[5; 64])).0, [SUCCESS]);
        let fwd = bind_msg(&host.blob(), &ID, &host.sign(&ID, ""), true);
        let mut c = Conn::new(&b);
        refused(&c.answer(&fwd), "forwarding");
        refused(
            &c.answer(&sign_msg(&our_blob(SEED), &auth(&ID, "jexample").data())),
            "bound twice or for forwarding",
        );
    }

    /// **A second bind spoils the connection**, even a good one: nothing is
    /// signed on it after.
    #[test]
    fn a_second_bind_spoils_the_connection() {
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let b = broker(&host, &lab);
        let mut c = Conn::new(&b);
        assert_eq!(c.answer(&bind(&host, &ID)).0, [SUCCESS]);
        refused(&c.answer(&bind(&host, &ID)), "second bind");
        refused(
            &c.answer(&sign_msg(&our_blob(SEED), &auth(&ID, "jexample").data())),
            "bound twice",
        );
    }

    /// **Nothing is signed without a bind**: not a userauth request, and not
    /// `SSHSIG`, which `ssh-keygen -Y sign` asks for.
    #[test]
    fn nothing_is_signed_on_an_unbound_connection() {
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let b = broker(&host, &lab);
        let mut c = Conn::new(&b);
        refused(
            &c.answer(&sign_msg(&our_blob(SEED), &auth(&ID, "jexample").data())),
            "not bound",
        );
        let mut sshsig = b"SSHSIG".to_vec();
        put_string(&mut sshsig, b"git");
        refused(&c.answer(&sign_msg(&our_blob(SEED), &sshsig)), "not bound");
        assert_eq!(c.answer(&bind(&host, &ID)).0, [SUCCESS]);
        refused(
            &c.answer(&sign_msg(&our_blob(SEED), &sshsig)),
            "isn't a userauth request",
        );
    }

    /// **Every part of the userauth request is checked** (j2's list and
    /// N5): each one changed alone is refused.
    #[test]
    fn each_part_of_the_userauth_request_is_checked() {
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let b = broker(&host, &lab);
        let mut c = Conn::new(&b);
        assert_eq!(c.answer(&bind(&host, &ID)).0, [SUCCESS]);
        let hostbound = "publickey-hostbound-v00@openssh.com";
        let cases = [
            ("another session's id", changed(|a| a.id = vec![0x11; 32])),
            ("not message 50", changed(|a| a.msg = 51)),
            (
                "not for ssh-connection",
                changed(|a| a.service = "ssh-userauth".into()),
            ),
            (
                "not by public key",
                changed(|a| a.method = "hostbased".into()),
            ),
            (
                "not by public key",
                changed(|a| a.method = "password".into()),
            ),
            ("no signature asked for", changed(|a| a.has_sig = 0)),
            ("no signature asked for", changed(|a| a.has_sig = 2)),
            (
                "another algorithm",
                changed(|a| a.alg = "rsa-sha2-256".into()),
            ),
            ("another key", changed(|a| a.key = our_blob(OTHER_SEED))),
            ("bytes after it", changed(|a| a.after = vec![0])),
            (
                "bytes after it",
                changed(|a| a.host_key = Some(Host::ed(1).blob())),
            ),
            (
                "another server",
                changed(|a| {
                    a.method = hostbound.into();
                    a.host_key = Some(Host::ed(2).blob());
                }),
            ),
            ("another server", changed(|a| a.method = hostbound.into())),
            (
                "isn't a user home may sign in",
                changed(|a| a.user = "root".into()),
            ),
        ];
        for (why, a) in cases {
            refused(&c.answer(&sign_msg(&our_blob(SEED), &a.data())), why);
        }
        // And still signs the right one after all of that.
        let data = auth(&ID, "jexample").data();
        signed_by(&c.answer(&sign_msg(&our_blob(SEED), &data)), SEED, &data);
    }

    /// **A connection signs only for its own servers**: bound to `lab`,
    /// `home`'s key signs nothing, `lab`'s signs only as `pi`, and a key
    /// that isn't the broker's is refused.
    #[test]
    fn a_key_signs_only_for_its_own_connections_servers() {
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let b = broker(&host, &lab);
        let mut c = Conn::new(&b);
        assert_eq!(c.answer(&bind(&lab, &ID)).0, [SUCCESS]);
        refused(
            &c.answer(&sign_msg(&our_blob(SEED), &auth(&ID, "jexample").data())),
            "a server home doesn't pin",
        );
        let a = changed(|a| a.key = our_blob(OTHER_SEED));
        refused(
            &c.answer(&sign_msg(&our_blob(OTHER_SEED), &a.data())),
            "isn't a user lab may sign in to lab as",
        );
        let mut a = auth(&ID, "pi");
        a.key = our_blob(OTHER_SEED);
        let data = a.data();
        let out = c.answer(&sign_msg(&our_blob(OTHER_SEED), &data));
        signed_by(&out, OTHER_SEED, &data);
        let stranger = our_blob([3; 32]);
        let mut a = auth(&ID, "pi");
        a.key = stranger.clone();
        refused(
            &c.answer(&sign_msg(&stranger, &a.data())),
            "isn't one of the broker's",
        );
    }

    /// **Its identities are listed** with `vilago:<connection>`, in the
    /// protocol's shape.
    #[test]
    fn its_identities_are_listed_with_their_connections() {
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let b = broker(&host, &lab);
        let out = Conn::new(&b).answer(&[REQUEST_IDENTITIES]);
        assert_eq!(out.1, None);
        let mut want = vec![IDENTITIES_ANSWER];
        put_u32(&mut want, 2);
        put_string(&mut want, &our_blob(SEED));
        put_string(&mut want, b"vilago:home");
        put_string(&mut want, &our_blob(OTHER_SEED));
        put_string(&mut want, b"vilago:lab");
        assert_eq!(out.0, want);
    }

    /// **Adding, removing and locking keys, other extensions, and messages
    /// out of shape are refused.**
    #[test]
    fn everything_else_is_refused() {
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let b = broker(&host, &lab);
        let mut c = Conn::new(&b);
        for t in [17u8, 18, 19, 20, 21, 22, 23, 25, 26, 9, 0, 255] {
            refused(&c.answer(&[t, 0, 0, 0, 0]), &format!("message {t} "));
        }
        refused(&c.answer(&[REQUEST_IDENTITIES, 0]), "message 11 ");
        let mut q = vec![EXTENSION];
        put_string(&mut q, b"query");
        refused(&c.answer(&q), "\"query\"");
        let mut m = bind(&host, &ID);
        m.push(0);
        refused(&c.answer(&m), "bytes after it");
        let mut m = bind(&host, &ID);
        *m.last_mut().unwrap() = 2;
        refused(&c.answer(&m), "doesn't say if it's forwarded");
        let mut s = sign_msg(&our_blob(SEED), &auth(&ID, "jexample").data());
        s.push(0);
        refused(&c.answer(&s), "bytes after it");
        refused(&c.answer(&[]), "an empty message");
        // None of that bound it: a good bind still goes.
        assert_eq!(c.answer(&bind(&host, &ID)).0, [SUCCESS]);
    }

    /// **What it's given is checked**: a seed that isn't 32 bytes, a host
    /// key whose type isn't its blob's, one it can't verify, a server with
    /// no user, and one key for two connections.
    #[test]
    fn what_it_is_given_is_checked() {
        let host = Host::ed(1);
        let given = |seed: &str, line: String, users: Vec<String>, twice: bool| {
            let one = |id: &str| GivenConnection {
                id: id.into(),
                seed: seed.into(),
                servers: vec![GivenServer {
                    name: "home".into(),
                    users: users.clone(),
                    host_keys: vec![line.clone()],
                }],
            };
            let mut connections = vec![one("home")];
            if twice {
                connections.push(one("again"));
            }
            Broker::new(&Given { connections })
        };
        let users = || vec!["jexample".to_string()];
        assert!(given(&to_hex(&SEED), host.line(), users(), false).is_ok());
        let e = |r: Result<Broker>| format!("{:#}", r.err().expect("refused"));
        assert!(e(given("00", host.line(), users(), false)).contains("32-byte seed"));
        assert!(e(given(&to_hex(&SEED), host.line(), vec![], false)).contains("no user"));
        let swapped = format!("ssh-rsa {}", b64(&host.blob()));
        assert!(e(given(&to_hex(&SEED), swapped, users(), false)).contains("blob is a ssh-ed25519"));
        let mut dsa = Vec::new();
        put_string(&mut dsa, b"ssh-dss");
        let dsa = format!("ssh-dss {}", b64(&dsa));
        assert!(e(given(&to_hex(&SEED), dsa, users(), false)).contains("doesn't verify"));
        assert!(
            e(given(&to_hex(&SEED), host.line(), users(), true)).contains("another connection's")
        );
    }

    /// **Over a socket**: framing both ways, several connections at once,
    /// each bound alone, and a length past the cap ends only its own
    /// connection.
    #[test]
    fn it_serves_a_socket() {
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let dir = vilago_core::test_support::scratch("ssh-broker-socket");
        let path = dir.join("agent");
        let listener = UnixListener::bind(&path).unwrap();
        let said = Arc::new(Mutex::new(Vec::new()));
        let s2 = said.clone();
        let b = Arc::new(broker(&host, &lab));
        std::thread::spawn(move || {
            serve(
                b,
                listener,
                Arc::new(move |s: Said| s2.lock().unwrap().push(s)),
            )
        });
        let ask = |s: &mut UnixStream, m: &[u8]| {
            write_message(s, m).unwrap();
            read_message(s).unwrap()
        };
        let mut one = connect(&path);
        let mut two = connect(&path);
        assert_eq!(ask(&mut one, &bind(&host, &ID)), [SUCCESS]);
        let data = auth(&ID, "jexample").data();
        assert_eq!(ask(&mut two, &sign_msg(&our_blob(SEED), &data)), [FAILURE]);
        assert_eq!(
            ask(&mut one, &sign_msg(&our_blob(SEED), &data))[0],
            SIGN_RESPONSE
        );
        // Answered by its end at once, not by a read that waits for the
        // rest: with no cap the server would wait, and this read time out.
        let mut big = connect(&path);
        big.write_all(&((MESSAGE_MAX as u32) + 1).to_be_bytes())
            .unwrap();
        let mut rest = Vec::new();
        big.read_to_end(&mut rest)
            .expect("closed at once, not waited on");
        assert!(rest.is_empty(), "closed without an answer");
        assert_eq!(ask(&mut one, &[REQUEST_IDENTITIES])[0], IDENTITIES_ANSWER);
        let said = said.lock().unwrap();
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(matches!(&said[0], Said::Refused { why } if why.contains("not bound")));
        assert!(matches!(&said[1], Said::Signed { user, .. } if user == "jexample"));
    }

    /// A connection to the broker at `path`, whose reads give up after ten
    /// seconds, so no test here waits on it for ever.
    fn connect(path: &std::path::Path) -> UnixStream {
        let s = UnixStream::connect(path).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        s
    }

    /// **At most [`CONNECTIONS_MAX`] at once**: one more is closed at once,
    /// and said, and a connection that ends frees its place.
    #[test]
    fn it_serves_at_most_so_many_connections_at_once() {
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let dir = vilago_core::test_support::scratch("ssh-broker-many");
        let path = dir.join("agent");
        let listener = UnixListener::bind(&path).unwrap();
        let said = Arc::new(Mutex::new(Vec::new()));
        let s2 = said.clone();
        let b = Arc::new(broker(&host, &lab));
        std::thread::spawn(move || {
            serve(
                b,
                listener,
                Arc::new(move |s: Said| s2.lock().unwrap().push(s)),
            )
        });
        let ask = |s: &mut UnixStream| {
            write_message(s, &[REQUEST_IDENTITIES]).ok()?;
            read_message(s)
        };
        let mut open: Vec<UnixStream> = (0..CONNECTIONS_MAX)
            .map(|_| {
                let mut s = connect(&path);
                assert!(ask(&mut s).is_some(), "one of the first {CONNECTIONS_MAX}");
                s
            })
            .collect();
        assert_eq!(ask(&mut connect(&path)), None, "one more is closed at once");
        let too_many = format!("more than {CONNECTIONS_MAX}");
        assert!(said
            .lock()
            .unwrap()
            .iter()
            .any(|s| matches!(s, Said::Refused { why } if why.contains(&too_many))));
        drop(open.pop());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while ask(&mut connect(&path)).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "an ended connection never freed its place"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// **What a caller sent is quoted, cut** (j2's P2 on #1478): a user's
    /// name or an extension's of 300 characters is quoted at most
    /// [`QUOTED_MAX`] of them.
    #[test]
    fn a_refusal_quotes_what_the_caller_sent_cut() {
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let b = broker(&host, &lab);
        let mut c = Conn::new(&b);
        let long = "x".repeat(300);
        let mut ext = vec![EXTENSION];
        put_string(&mut ext, long.as_bytes());
        let (_, said) = c.answer(&ext);
        let Some(Said::Refused { why }) = said else {
            panic!("{said:?}")
        };
        assert!(why.len() < QUOTED_MAX + 80, "{why}");
        assert!(
            why.contains(&format!("{}…", "x".repeat(QUOTED_MAX))),
            "{why}"
        );
        assert_eq!(c.answer(&bind(&host, &ID)).0, [SUCCESS]);
        let a = changed(|a| a.user = long.clone());
        let (_, said) = c.answer(&sign_msg(&our_blob(SEED), &a.data()));
        let Some(Said::Refused { why }) = said else {
            panic!("{said:?}")
        };
        assert!(why.len() < QUOTED_MAX + 80, "{why}");
    }

    /// **An `accept` worth trying again** (j2's P4): a connection gone
    /// before it was taken, or no file, buffer or memory for now; not one
    /// that says the socket itself is wrong.
    #[test]
    fn transient_accept_errors_are_tried_again() {
        for e in [
            libc::ECONNABORTED,
            libc::EMFILE,
            libc::ENFILE,
            libc::ENOBUFS,
            libc::ENOMEM,
            libc::EINTR,
        ] {
            assert!(transient(&std::io::Error::from_raw_os_error(e)), "{e}");
        }
        for e in [libc::EBADF, libc::EINVAL, libc::ENOTSOCK] {
            assert!(!transient(&std::io::Error::from_raw_os_error(e)), "{e}");
        }
    }

    /// **One host, two servers** (j2's P5): where two of a connection's
    /// servers pin one host key, each one's users sign in, and the log
    /// names the server that lists the user.
    #[test]
    fn one_host_key_pinned_by_two_servers_takes_both_users() {
        let host = Host::ed(1);
        let b = Broker::new(&Given {
            connections: vec![GivenConnection {
                id: "home".into(),
                seed: to_hex(&SEED),
                servers: vec![
                    GivenServer {
                        name: "home".into(),
                        users: vec!["jexample".into()],
                        host_keys: vec![host.line()],
                    },
                    GivenServer {
                        name: "home-git".into(),
                        users: vec!["git".into()],
                        host_keys: vec![host.line()],
                    },
                ],
            }],
        })
        .unwrap();
        let mut c = Conn::new(&b);
        assert_eq!(c.answer(&bind(&host, &ID)).0, [SUCCESS]);
        for (user, server) in [("jexample", "home"), ("git", "home-git")] {
            let data = auth(&ID, user).data();
            let out = c.answer(&sign_msg(&our_blob(SEED), &data));
            signed_by(&out, SEED, &data);
            assert!(
                matches!(&out.1, Some(Said::Signed { server: s, .. }) if s == server),
                "{:?}",
                out.1
            );
        }
        refused(
            &c.answer(&sign_msg(&our_blob(SEED), &auth(&ID, "root").data())),
            "isn't a user home may sign in to home as",
        );
    }

    const CHILD: &str = "VILAGO_SSH_AGENT_TEST_CHILD";
    const PROBE: &str = "VILAGO_SSH_AGENT_TEST_PROBE";

    /// `vilago ssh-agent`, confined as it confines itself, when a test here
    /// starts this binary as it: serving, or trying what its confinement
    /// should refuse. Otherwise nothing.
    #[test]
    fn ssh_agent_child() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        // libtest's `test ... ` has no newline yet.
        let _ = std::io::stdout().write_all(b"\n");
        let _ = std::io::stdout().flush();
        if let Err(e) = confine_self() {
            eprintln!("vilago ssh-agent: cannot confine itself: {e:#}");
            std::process::exit(1);
        }
        if let Some(dir) = std::env::var_os(PROBE) {
            let dir = std::path::PathBuf::from(dir);
            let tried = [
                ("read a file", std::fs::read(dir.join("secret")).is_ok()),
                ("listed /", std::fs::read_dir("/").is_ok()),
                (
                    "wrote a file",
                    std::fs::write(dir.join("made"), "x").is_ok(),
                ),
                (
                    "opened TCP",
                    std::net::TcpStream::connect("127.0.0.1:9").is_ok(),
                ),
                // Below ABI 10, only the socket filter stops UDP (j2's P6).
                (
                    "opened UDP",
                    std::net::UdpSocket::bind("127.0.0.1:0").is_ok(),
                ),
                (
                    "dumpable",
                    unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) } != 0,
                ),
                (
                    "dialled a socket",
                    UnixStream::connect(dir.join("other")).is_ok(),
                ),
            ];
            for (what, done) in tried {
                println!("{what}: {done}");
            }
            std::process::exit(0);
        }
        std::process::exit(process_main());
    }

    fn child(env: &[(&str, &std::path::Path)]) -> std::process::Command {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "ssh_broker::tests::ssh_agent_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env(CHILD, "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd
    }

    /// **The process, confined:** it serves the socket it was handed as fd
    /// 3, signs a bound sign-in, and says so on stdout.
    #[test]
    fn the_confined_process_serves_its_socket() {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::process::CommandExt as _;
        let (host, lab) = (Host::ed(1), Host::ed(2));
        let dir = vilago_core::test_support::scratch("ssh-broker-child");
        let path = dir.join("agent");
        let listener = UnixListener::bind(&path).unwrap();
        let fd = listener.as_raw_fd();
        let given = serde_json::to_string(&Given {
            connections: vec![GivenConnection {
                id: "home".into(),
                seed: to_hex(&SEED),
                servers: vec![GivenServer {
                    name: "home".into(),
                    users: vec!["jexample".into()],
                    host_keys: vec![host.line(), lab.line()],
                }],
            }],
        })
        .unwrap();
        let mut cmd = child(&[]);
        unsafe {
            cmd.pre_exec(move || {
                // `dup2` onto itself would keep close-on-exec.
                let r = if fd == 3 {
                    libc::fcntl(3, libc::F_SETFD, 0)
                } else {
                    libc::dup2(fd, 3)
                };
                if r < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(given.as_bytes())
            .unwrap();
        drop(listener);
        let mut s = UnixStream::connect(&path).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        write_message(&mut s, &bind(&host, &ID)).unwrap();
        assert_eq!(read_message(&mut s).unwrap(), [SUCCESS]);
        let data = auth(&ID, "jexample").data();
        write_message(&mut s, &sign_msg(&our_blob(SEED), &data)).unwrap();
        signed_by(&(read_message(&mut s).unwrap(), None), SEED, &data);
        let _ = child.kill();
        let out = child.wait_with_output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let line = stdout
            .lines()
            .find(|l| l.starts_with('{'))
            .unwrap_or_else(|| {
                panic!(
                    "nothing said: {stdout} {}",
                    String::from_utf8_lossy(&out.stderr)
                )
            });
        assert_eq!(
            serde_json::from_str::<Said>(line).unwrap(),
            Said::Signed {
                connection: "home".into(),
                server: "home".into(),
                user: "jexample".into()
            }
        );
    }

    /// **Confined, it reaches no file and no network**: it can't read,
    /// list or write, open TCP, or dial a socket beside its own.
    #[test]
    fn the_confined_process_reaches_no_file_and_no_network() {
        let dir = vilago_core::test_support::scratch("ssh-broker-probe");
        std::fs::write(dir.join("secret"), "x").unwrap();
        let _other = UnixListener::bind(dir.join("other")).unwrap();
        let out = child(&[(PROBE, dir.as_path())]).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = stdout.lines().filter(|l| l.contains(": ")).collect();
        let mut want = vec![
            "read a file: false",
            "listed /: false",
            "wrote a file: false",
            "opened TCP: false",
            "opened UDP: false",
            "dumpable: false",
        ];
        // Below ABI 9, Landlock doesn't mediate a unix socket's path; the
        // harness starts no broker there (the design's step 17).
        if vilago_sandbox::abi_version() >= vilago_sandbox::ABI_RESOLVE_UNIX {
            want.push("dialled a socket: false");
        } else {
            want.push("dialled a socket: true");
        }
        assert_eq!(lines, want, "{}", String::from_utf8_lossy(&out.stderr));
        assert!(!dir.join("made").exists());
    }
}
