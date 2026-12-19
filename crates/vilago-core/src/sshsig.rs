//! **OpenSSH signatures (SSHSIG), with Ed25519** (#2112 PR A; the plan's
//! decision 2; OpenSSH's `PROTOCOL.sshsig`, `ssh-keygen -Y sign` since 8.1):
//! the one form every signature a vilago-held key makes takes, so that **a
//! signature made for one purpose can never verify for another** (the
//! plan's rule 1).
//!
//! Ed25519 signs
//! `"SSHSIG" ‖ string(namespace) ‖ string("") ‖ string("sha512") ‖ string(SHA-512(message))`.
//! The namespace is the purpose ([`Purpose`], closed). Two purposes sign two
//! different messages for the same bytes, and a list's raw bytes start with
//! `{`, never `SSHSIG`, so no signature passes for another. The signature
//! file is that, armored, as `ssh-keygen` writes it, and anyone checks it
//! with `ssh-keygen -Y verify`.
//!
//! **Formats and checks only**: no private key is held here. The one place
//! a key signs is the harness's `signing` module, through [`signed_data`].

use anyhow::{anyhow, ensure, Context as _, Result};
use base64::Engine as _;
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::Digest as _;

const MAGIC: &[u8; 6] = b"SSHSIG";
const VERSION: u32 = 1;
const KEY_TYPE: &str = "ssh-ed25519";
const BEGIN: &str = "-----BEGIN SSH SIGNATURE-----";
const END: &str = "-----END SSH SIGNATURE-----";
/// **The most an armored signature may be**: an Ed25519 one is under 300
/// bytes.
pub const MAX: usize = 4096;

/// **What a signature is for** (the plan's rule 1): closed, each with its
/// namespace. Adding one is a change to this type, never a string an agent
/// gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// vilago's service list, signed by the install's key
    /// (`service-list@vilago.dev`).
    ServiceList,
    /// A file, as `ssh-keygen -Y sign -n file` signs one (PR C's `sign`).
    File,
}

impl Purpose {
    /// **Its namespace**, inside what's signed.
    pub fn namespace(self) -> &'static str {
        match self {
            Purpose::ServiceList => "service-list@vilago.dev",
            Purpose::File => "file",
        }
    }

    /// **The purpose a namespace names**, where it's one of these.
    pub fn of_namespace(namespace: &str) -> Option<Purpose> {
        [Purpose::ServiceList, Purpose::File]
            .into_iter()
            .find(|p| p.namespace() == namespace)
    }
}

/// **The hash a signature names: SHA-512 only** (j2's nit 4 on #2115), as
/// vilago and `ssh-keygen` make them. `PROTOCOL.sshsig` allows SHA-256 too,
/// but nothing here makes one, so none is read.
const HASH: &str = "sha512";

/// An SSH `string`: its length, four bytes big-endian, then it.
fn put(out: &mut Vec<u8>, s: &[u8]) {
    out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    out.extend_from_slice(s);
}

fn data(namespace: &str, message: &[u8]) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    put(&mut out, namespace.as_bytes());
    put(&mut out, b"");
    put(&mut out, HASH.as_bytes());
    put(&mut out, &sha2::Sha512::digest(message));
    out
}

/// **What Ed25519 signs for `message`, under `purpose`**: the only bytes a
/// vilago-held key ever signs.
pub fn signed_data(purpose: Purpose, message: &[u8]) -> Vec<u8> {
    data(purpose.namespace(), message)
}

/// `string("ssh-ed25519") ‖ string(what)`: a key's blob or a signature's.
fn ed25519_blob(what: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    put(&mut b, KEY_TYPE.as_bytes());
    put(&mut b, what);
    b
}

/// **The armored signature** of `signature`, made by `key` over
/// [`signed_data`] for `purpose`: byte for byte what `ssh-keygen -Y sign`
/// writes, 70 characters a line.
pub fn armor(key: &VerifyingKey, purpose: Purpose, signature: &Signature) -> String {
    let mut blob = MAGIC.to_vec();
    blob.extend_from_slice(&VERSION.to_be_bytes());
    put(&mut blob, &ed25519_blob(key.as_bytes()));
    put(&mut blob, purpose.namespace().as_bytes());
    put(&mut blob, b"");
    put(&mut blob, HASH.as_bytes());
    put(&mut blob, &ed25519_blob(&signature.to_bytes()));
    let b64 = base64::engine::general_purpose::STANDARD.encode(&blob);
    let mut out = format!("{BEGIN}\n");
    for line in b64.as_bytes().chunks(70) {
        out.push_str(std::str::from_utf8(line).unwrap_or_default());
        out.push('\n');
    }
    out.push_str(END);
    out.push('\n');
    out
}

/// **`key` as OpenSSH writes a public key** (#2112 PR B): `ssh-ed25519`
/// and its blob in base64, as a `.pub` file or an `allowed_signers` line
/// has it, with no comment.
pub fn public_line(key: &VerifyingKey) -> String {
    format!(
        "{KEY_TYPE} {}",
        base64::engine::general_purpose::STANDARD.encode(ed25519_blob(key.as_bytes()))
    )
}

/// **`key`'s fingerprint, as `ssh-keygen -l` prints it** (#2112 PR C):
/// `SHA256:` and its blob's SHA-256 in base64, with no padding. What names
/// a key nobody here knows.
pub fn fingerprint(key: &VerifyingKey) -> String {
    format!(
        "SHA256:{}",
        base64::engine::general_purpose::STANDARD_NO_PAD
            .encode(sha2::Sha256::digest(ed25519_blob(key.as_bytes())))
    )
}

/// **A line of an `allowed_signers` file** (ssh-keygen(1), "ALLOWED
/// SIGNERS"), as [`allowed_signers`] reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Allowed {
    /// Its principals, as written: who the line says the key is.
    pub principals: String,
    /// The namespaces it's allowed for, where its `namespaces` option says;
    /// `None` for any.
    pub namespaces: Option<Vec<String>>,
    pub key: VerifyingKey,
}

/// **The Ed25519 lines of an `allowed_signers` file** (#2112 PR C): the
/// principals, an optional `namespaces="…"`, then `ssh-ed25519` and its key.
/// Blank lines and `#` comments are skipped, and so is **a line with any
/// other option** (`cert-authority`, `valid-after`, `valid-before`), whose
/// key this doesn't read as the file means it: nothing is taken more widely
/// than it's written. Another key type is skipped too.
pub fn allowed_signers(text: &str) -> Vec<Allowed> {
    text.lines().filter_map(allowed_line).collect()
}

fn allowed_line(line: &str) -> Option<Allowed> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (principals, rest) = line.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    let (namespaces, rest) = if rest.starts_with("ssh-") {
        (None, rest)
    } else {
        // The options are one field, unless a quoted value has a space.
        let mut quoted = false;
        let end = rest
            .char_indices()
            .find(|&(_, c)| {
                if c == '"' {
                    quoted = !quoted;
                }
                c.is_whitespace() && !quoted
            })
            .map_or(rest.len(), |(i, _)| i);
        let (options, rest) = rest.split_at(end);
        let value = options.strip_prefix("namespaces=\"")?.strip_suffix('"')?;
        if value.contains('"') {
            return None;
        }
        let names = value.split(',').map(|n| n.trim().to_string()).collect();
        (Some(names), rest.trim_start())
    };
    let mut fields = rest.split_whitespace();
    if fields.next()? != KEY_TYPE {
        return None;
    }
    let blob = base64::engine::general_purpose::STANDARD
        .decode(fields.next()?)
        .ok()?;
    let mut f = Fields(&blob);
    if f.string().ok()? != KEY_TYPE.as_bytes() {
        return None;
    }
    let key: [u8; 32] = f.string().ok()?.try_into().ok()?;
    if !f.0.is_empty() {
        return None;
    }
    Some(Allowed {
        principals: principals.trim_matches('"').to_string(),
        namespaces,
        key: VerifyingKey::from_bytes(&key).ok()?,
    })
}

/// **Whether `bytes` is an armored SSH signature**, by its first line, past
/// ASCII whitespace only, as [`read`] trims it (j2's nit 6 on #2115).
pub fn is_armored(bytes: &[u8]) -> bool {
    bytes.trim_ascii_start().starts_with(BEGIN.as_bytes())
}

/// **An SSH signature, read**: the key inside it, its namespace, and the
/// signature. Nothing is checked against a message, or a key, yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    pub key: VerifyingKey,
    pub namespace: String,
    pub signature: Signature,
}

/// The fields of an SSH blob, one at a time.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(self.0.len() >= n, "it ends too soon");
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn string(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    /// An Ed25519 blob's 32 or 64 bytes, and nothing after them.
    fn ed25519(&mut self, len: usize) -> Result<&'a [u8]> {
        let mut inner = Fields(self.string()?);
        ensure!(
            inner.string()? == KEY_TYPE.as_bytes(),
            "it isn't an Ed25519 signature"
        );
        let what = inner.string()?;
        ensure!(
            what.len() == len && inner.0.is_empty(),
            "its Ed25519 part is malformed"
        );
        Ok(what)
    }
}

/// **`armored` read** as an SSH signature with an Ed25519 key, version 1,
/// an empty reserved field, SHA-512, and nothing after it; at most [`MAX`]
/// bytes. ASCII whitespace around it is passed over, and nothing else, as
/// [`is_armored`] does (j2's nit 6 on #2115).
pub fn read(armored: &[u8]) -> Result<Read> {
    ensure!(armored.len() <= MAX, "it's more than {MAX} bytes");
    let text = std::str::from_utf8(armored.trim_ascii()).context("it isn't text")?;
    let body = text
        .strip_prefix(BEGIN)
        .and_then(|t| t.strip_suffix(END))
        .ok_or_else(|| anyhow!("it isn't an armored SSH signature"))?;
    let b64: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let blob = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .context("its armor isn't base64")?;
    let mut f = Fields(&blob);
    ensure!(f.take(6)? == MAGIC, "it isn't an SSH signature");
    ensure!(
        f.u32()? == VERSION,
        "it isn't an SSH signature of version 1"
    );
    let key = VerifyingKey::from_bytes(
        f.ed25519(32)?
            .try_into()
            .map_err(|_| anyhow!("its key is malformed"))?,
    )
    .map_err(|_| anyhow!("its key isn't an Ed25519 public key"))?;
    let namespace = String::from_utf8(f.string()?.to_vec()).context("its namespace isn't text")?;
    ensure!(f.string()?.is_empty(), "its reserved field isn't empty");
    ensure!(f.string()? == HASH.as_bytes(), "its hash isn't sha512");
    let signature = Signature::from_bytes(
        f.ed25519(64)?
            .try_into()
            .map_err(|_| anyhow!("its signature is malformed"))?,
    );
    ensure!(f.0.is_empty(), "it has bytes after its signature");
    Ok(Read {
        key,
        namespace,
        signature,
    })
}

/// **Whether `armored` is one of `keys`' signatures on `message`, for
/// `purpose`**: which of them, by its place, or why not. **Only the keys
/// given are trusted** (j2's nit 3 on #2115): the key a signature carries
/// is anyone's, so one that isn't among them is refused before anything is
/// verified. **The namespace that's checked is `purpose`'s**: what's
/// verified is rebuilt with it, so a signature for another purpose fails
/// whatever its own field says. Verified strictly.
pub fn verify(
    armored: &[u8],
    purpose: Purpose,
    message: &[u8],
    keys: &[VerifyingKey],
) -> Result<usize> {
    let r = read(armored)?;
    ensure!(
        r.namespace == purpose.namespace(),
        "it's a signature for \"{}\", not \"{}\"",
        crate::text::one_line(&r.namespace, 60),
        purpose.namespace()
    );
    let by = keys
        .iter()
        .position(|k| *k == r.key)
        .ok_or_else(|| anyhow!("it's signed by a key that isn't one it's checked against"))?;
    r.key
        .verify_strict(&data(purpose.namespace(), message), &r.signature)
        .map_err(|_| anyhow!("it doesn't verify: these aren't the bytes that were signed"))?;
    Ok(by)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer as _, SigningKey};

    /// **A throwaway key `ssh-keygen` made** (OpenSSH 10.5, 1 Dec 2026),
    /// its seed, for the golden vectors: never anyone's.
    const SEED: &str = "b5686af5e169ec02e580491f67c4d638c51f581dce2e231b23e3c05ae07cd8eb";
    const PUBLIC: &str = "e91a6a5fb84176ae60334b04750b321705f19ee207d4e166ef75b33b89193ea3";
    const MESSAGE: &[u8] = b"vilago golden message\n";
    /// `ssh-keygen -Y sign -f k -n file msg`.
    const FILE_SIG: &str = "-----BEGIN SSH SIGNATURE-----
U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAg6RpqX7hBdq5gM0sEdQsyFwXxnu
IH1OFm73WzO4kZPqMAAAAEZmlsZQAAAAAAAAAGc2hhNTEyAAAAUwAAAAtzc2gtZWQyNTUx
OQAAAEDQh5+BssSn+cMXdNECbr5KRQCqoPZpGXtkMHZeanlLcgY/PxRsBxZqcFea5M3Bjs
k726eOztPxZKn2/vhdZ+0M
-----END SSH SIGNATURE-----
";
    /// `ssh-keygen -Y sign -f k -n service-list@vilago.dev msg`.
    const LIST_SIG: &str = "-----BEGIN SSH SIGNATURE-----
U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAg6RpqX7hBdq5gM0sEdQsyFwXxnu
IH1OFm73WzO4kZPqMAAAAXc2VydmljZS1saXN0QHZpbGFnby5kZXYAAAAAAAAABnNoYTUx
MgAAAFMAAAALc3NoLWVkMjU1MTkAAABAkcJiREB+hhjsOAS7zlKAAPGTnhoE9oFDAQ+PUp
X/9U5svDhyCbzkRim1NLhBN1214wdK+X9LrQqn7niUdKQKDw==
-----END SSH SIGNATURE-----
";

    fn hex32(s: &str) -> [u8; 32] {
        let mut b = [0u8; 32];
        for (i, pair) in s.as_bytes().chunks(2).enumerate() {
            b[i] = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
        }
        b
    }

    fn golden_key() -> SigningKey {
        SigningKey::from_bytes(&hex32(SEED))
    }

    /// As the harness's `signing` module signs: [`signed_data`], then
    /// [`armor`].
    fn sign(k: &SigningKey, purpose: Purpose, message: &[u8]) -> String {
        armor(
            &k.verifying_key(),
            purpose,
            &k.sign(&signed_data(purpose, message)),
        )
    }

    /// **Byte for byte what `ssh-keygen` writes** (the plan's PR A): the
    /// same key, message and namespace give the same armored signature,
    /// and each of `ssh-keygen`'s verifies here.
    #[test]
    fn our_signatures_are_ssh_keygens_golden_vectors() {
        let k = golden_key();
        assert_eq!(k.verifying_key().to_bytes(), hex32(PUBLIC));
        // Its `.pub` line, as `ssh-keygen` wrote it, comment aside.
        assert_eq!(
            public_line(&k.verifying_key()),
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOkaal+4QXauYDNLBHULMhcF8Z7iB9ThZu91szuJGT6j"
        );
        assert_eq!(sign(&k, Purpose::File, MESSAGE), FILE_SIG);
        assert_eq!(sign(&k, Purpose::ServiceList, MESSAGE), LIST_SIG);
        let mine = [k.verifying_key()];
        assert_eq!(
            verify(FILE_SIG.as_bytes(), Purpose::File, MESSAGE, &mine).unwrap(),
            0
        );
        assert_eq!(
            verify(LIST_SIG.as_bytes(), Purpose::ServiceList, MESSAGE, &mine).unwrap(),
            0
        );
        let r = read(LIST_SIG.as_bytes()).unwrap();
        assert_eq!(
            (r.namespace.as_str(), r.key),
            ("service-list@vilago.dev", k.verifying_key())
        );
    }

    /// **Domain separation, both ways** (the plan's rule 1): a `file`
    /// signature over a list's exact bytes doesn't verify as a list, a
    /// list's doesn't verify as a file, and editing the namespace field
    /// inside the armor doesn't help, since what's verified is rebuilt
    /// with the purpose asked for.
    #[test]
    fn a_signature_for_one_purpose_never_verifies_for_another() {
        let k = golden_key();
        let mine = [k.verifying_key()];
        let list = br#"{"schema":3,"serial":7}"#;
        let as_file = sign(&k, Purpose::File, list);
        let as_list = sign(&k, Purpose::ServiceList, list);
        assert!(verify(as_file.as_bytes(), Purpose::ServiceList, list, &mine).is_err());
        assert!(verify(as_list.as_bytes(), Purpose::File, list, &mine).is_err());
        assert!(verify(as_list.as_bytes(), Purpose::ServiceList, list, &mine).is_ok());
        // The file signature with its namespace field rewritten to the list's.
        let mut r = read(as_file.as_bytes()).unwrap();
        r.namespace = Purpose::ServiceList.namespace().into();
        let forged = armor(&r.key, Purpose::ServiceList, &r.signature);
        assert!(verify(forged.as_bytes(), Purpose::ServiceList, list, &mine).is_err());
        // And a raw Ed25519 signature over the list isn't an SSH signature.
        let raw = k.sign(list).to_bytes();
        assert!(!is_armored(&raw));
        assert!(verify(&raw, Purpose::ServiceList, list, &mine).is_err());
    }

    /// **An `allowed_signers` file, read** (#2112 PR C): a plain line, one
    /// with `namespaces`, a quoted principal list, comments and blanks. A
    /// line with another option, another key type or a key that doesn't
    /// read is skipped. The golden key's fingerprint is `ssh-keygen -l`'s.
    #[test]
    fn an_allowed_signers_file_is_read_as_written_and_no_wider() {
        let k = golden_key().verifying_key();
        let line = public_line(&k);
        let text = format!(
            "# who's who\n\nyuki@example.org {line} Yuki's key\n\
             mia@example.org namespaces=\"file,git\" {line}\n\
             \"ann@x,bob@y\" {line}\n\
             old@example.org valid-before=\"20200101\" {line}\n\
             ca@example.org cert-authority {line}\n\
             rsa@example.org ssh-rsa AAAAB3NzaC1yc2E\n\
             bad@example.org ssh-ed25519 AAAA\n"
        );
        let got = allowed_signers(&text);
        assert_eq!(
            got.iter()
                .map(|a| (a.principals.as_str(), a.namespaces.clone()))
                .collect::<Vec<_>>(),
            [
                ("yuki@example.org", None),
                (
                    "mia@example.org",
                    Some(vec!["file".to_string(), "git".to_string()])
                ),
                ("ann@x,bob@y", None),
            ]
        );
        assert!(got.iter().all(|a| a.key == k));
        assert_eq!(
            fingerprint(&k),
            "SHA256:RG+Jk6m8qHJQYQ+sSFyDcTjUtFUYxZ4yEeAADzPtMWc"
        );
        assert_eq!(Purpose::of_namespace("file"), Some(Purpose::File));
        assert_eq!(Purpose::of_namespace("git"), None);
    }

    /// **A changed message, a malformed signature, and the limits**: each
    /// refused, saying why.
    #[test]
    fn a_changed_message_or_a_malformed_signature_is_refused() {
        let mine = [golden_key().verifying_key()];
        assert!(verify(LIST_SIG.as_bytes(), Purpose::ServiceList, b"other\n", &mine).is_err());
        let blob = |f: &dyn Fn(&mut Vec<u8>)| {
            let body: String = LIST_SIG
                .lines()
                .filter(|l| !l.starts_with("-----"))
                .collect();
            let mut b = base64::engine::general_purpose::STANDARD
                .decode(body)
                .unwrap();
            f(&mut b);
            format!(
                "{BEGIN}\n{}\n{END}\n",
                base64::engine::general_purpose::STANDARD.encode(b)
            )
        };
        for (what, bad) in [
            ("trailing bytes", blob(&|b| b.push(0))),
            ("version 2", blob(&|b| b[9] = 2)),
            ("cut short", blob(&|b| b.truncate(b.len() - 3))),
            ("another magic", blob(&|b| b[0] = b'X')),
            ("not armored", "U1NIU0lH".to_string()),
            ("too long", format!("{BEGIN}\n{}\n{END}\n", "A".repeat(MAX))),
        ] {
            assert!(read(bad.as_bytes()).is_err(), "{what}");
        }
        // Wrapped otherwise, and with space around it, it still reads.
        let one_line: String = LIST_SIG
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .collect();
        let rewrapped = format!("\n  {BEGIN}\r\n{one_line}\r\n{END}\n\n");
        assert!(verify(rewrapped.as_bytes(), Purpose::ServiceList, MESSAGE, &mine).is_ok());
    }

    /// **Only a key it's given is trusted** (j2's nit 3 on #2115): a good
    /// signature by a key that isn't among them is refused, and one that is
    /// is told by its place.
    #[test]
    fn a_signature_by_a_key_not_given_is_refused() {
        let other = SigningKey::from_bytes(&[9; 32]).verifying_key();
        let e = verify(LIST_SIG.as_bytes(), Purpose::ServiceList, MESSAGE, &[other]).unwrap_err();
        assert!(
            format!("{e:#}").contains("isn't one it's checked against"),
            "{e:#}"
        );
        assert!(verify(LIST_SIG.as_bytes(), Purpose::ServiceList, MESSAGE, &[]).is_err());
        assert_eq!(
            verify(
                LIST_SIG.as_bytes(),
                Purpose::ServiceList,
                MESSAGE,
                &[other, golden_key().verifying_key()]
            )
            .unwrap(),
            1
        );
    }

    /// **SHA-512 only** (j2's nit 4 on #2115): a signature that names
    /// `sha256`, good as `PROTOCOL.sshsig` has it, isn't read.
    #[test]
    fn a_sha256_signature_is_refused() {
        let k = golden_key();
        let ns = Purpose::ServiceList.namespace();
        let mut signed = MAGIC.to_vec();
        put(&mut signed, ns.as_bytes());
        put(&mut signed, b"");
        put(&mut signed, b"sha256");
        put(&mut signed, &sha2::Sha256::digest(MESSAGE));
        let mut blob = MAGIC.to_vec();
        blob.extend_from_slice(&VERSION.to_be_bytes());
        put(&mut blob, &ed25519_blob(k.verifying_key().as_bytes()));
        put(&mut blob, ns.as_bytes());
        put(&mut blob, b"");
        put(&mut blob, b"sha256");
        put(&mut blob, &ed25519_blob(&k.sign(&signed).to_bytes()));
        let armored = format!(
            "{BEGIN}\n{}\n{END}\n",
            base64::engine::general_purpose::STANDARD.encode(blob)
        );
        let e = verify(
            armored.as_bytes(),
            Purpose::ServiceList,
            MESSAGE,
            &[k.verifying_key()],
        )
        .unwrap_err();
        assert!(format!("{e:#}").contains("sha512"), "{e:#}");
    }

    /// **The armor is found and read past the same space** (j2's nit 6 on
    /// #2115): ASCII whitespace before it, and nothing else, for both
    /// [`is_armored`] and [`read`]; after it, ASCII whitespace only too.
    #[test]
    fn armor_is_found_and_read_past_the_same_space() {
        for before in [
            "", "\n", " \t\r\n", "\u{00A0}", "\u{2028}", "\u{3000}", "\u{FEFF}",
        ] {
            let s = format!("{before}{LIST_SIG}");
            assert_eq!(
                is_armored(s.as_bytes()),
                read(s.as_bytes()).is_ok(),
                "{before:?}"
            );
            assert_eq!(is_armored(s.as_bytes()), before.is_ascii(), "{before:?}");
        }
        assert!(read(format!("{LIST_SIG}\r\n\t ").as_bytes()).is_ok());
        assert!(read(format!("{LIST_SIG}\u{00A0}").as_bytes()).is_err());
    }

    /// **`ssh-keygen -Y verify` takes what we make**, where it runs: a
    /// signature by a fresh key, for `file`, verified as `ssh-keygen` would
    /// for anyone; and refused for another namespace. Skipped, and said,
    /// where there's no `ssh-keygen`, or where it can't run: the build's
    /// image has one, but no user entry for the uid tests run as, and
    /// `ssh-keygen` stops at "No user exists". The golden vectors above hold
    /// either way.
    #[test]
    fn ssh_keygen_verifies_our_signature() {
        if std::process::Command::new("ssh-keygen")
            .arg("-?")
            .output()
            .is_err()
        {
            eprintln!("no ssh-keygen here: the live check is skipped");
            return;
        }
        let dir = crate::test_support::scratch("sshsig-live");
        let k = SigningKey::from_bytes(&[42; 32]);
        let msg = b"report, version 1\n";
        std::fs::write(dir.join("report.md"), msg).unwrap();
        std::fs::write(dir.join("report.md.sig"), sign(&k, Purpose::File, msg)).unwrap();
        let key_line = format!(
            "someone ssh-ed25519 {}\n",
            base64::engine::general_purpose::STANDARD
                .encode(ed25519_blob(k.verifying_key().as_bytes()))
        );
        std::fs::write(dir.join("allowed_signers"), key_line).unwrap();
        let check = |ns: &str| {
            std::process::Command::new("ssh-keygen")
                .args(["-Y", "verify", "-f"])
                .arg(dir.join("allowed_signers"))
                .args(["-I", "someone", "-n", ns, "-s"])
                .arg(dir.join("report.md.sig"))
                .stdin(std::fs::File::open(dir.join("report.md")).unwrap())
                .output()
                .unwrap()
        };
        let ok = check("file");
        if String::from_utf8_lossy(&ok.stderr).contains("No user exists") {
            eprintln!("ssh-keygen can't run as this uid here: the live check is skipped");
            return;
        }
        assert!(
            ok.status.success(),
            "{}{}",
            String::from_utf8_lossy(&ok.stdout),
            String::from_utf8_lossy(&ok.stderr)
        );
        assert!(!check("service-list@vilago.dev").status.success());
    }
}
