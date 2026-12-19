//! **The encrypted handoff** (#337): how a secret gets from a person's device
//! to the harness without a readable copy of it staying anywhere.
//!
//! The person's device encrypts the secret with NaCl box to a handoff key the
//! harness made for this one request. The ciphertext then sits in dc-core's
//! status-update log for ever -- dc-core never prunes it -- so what makes it
//! safe is that the handoff key's private half is deleted as soon as it is
//! used, or once it expires unused. After that nobody can open the
//! ciphertext, the harness included.
//!
//! - **The identity key** (Ed25519), `handoffs/identity`, is made once and
//!   only signs. It signs each handoff key with its id and its expiry, over
//!   the fixed byte layout of [`signed_payload`], so a bundle vouches for one
//!   key, for one handoff, until one moment.
//! - **A handoff key** (X25519), `handoffs/keys/<id>`, is made per request by
//!   [`Handoffs::new_handoff`] and deleted by [`Handoffs::complete`] or
//!   [`Handoffs::sweep`].
//! - **The spent record**, `handoffs/spent/<id>`, outlives the key. Claiming
//!   it is the first thing a completion does, and it is created with
//!   `O_EXCL`, so of two submissions racing for one id exactly one decrypts.
//!   It is also what tells "already used" (harmless) from "never issued"
//!   (hostile) once the key is gone.
//!
//! All of it is in the harness home, which no agent sandbox is granted.
//!
//! The wire format -- the bundle, the submission, the results, and the
//! golden vectors both implementations are pinned to -- is
//! `docs/handoff-wire-format.md`. The card that encrypts (#338) and the tool
//! that asks for one (#340) come later in the series.

use anyhow::{bail, Context as _, Result};
use base64::Engine as _;
use crypto_box::aead::Aead as _;
use ed25519_dalek::Signer as _;
use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use zeroize::Zeroize as _;

/// The wire format's version: the first byte of the signed payload, and `v`
/// in every message. A change to the layout is a new version, never an edit
/// -- an app already sent is a file on somebody's phone.
pub(crate) const VERSION: u8 = 1;

/// How long a handoff key lives unused. The person has to open the card, go
/// to the provider for a key and paste it, and may not see the card for a
/// while; a day covers that, and is not so long that a forgotten key lingers.
pub(crate) const HANDOFF_TTL_SECS: u64 = 24 * 3600;

/// How long a spent record is kept after its handoff's expiry. It must
/// outlive the key by longer than anybody takes to open a card they were
/// sent: a record swept too early turns a harmless late submission into the
/// hostile screen.
pub(crate) const SPENT_KEPT_SECS: u64 = 30 * 24 * 3600;

/// How old a claim is when its completion is taken to have died: a
/// completion reads, decrypts and deletes in well under a second.
const CLAIM_DIED_SECS: u64 = 3600;

/// The largest ciphertext accepted. A provider key and its JSON are a few
/// hundred bytes; a submission far past that was not made by the card, and
/// since the sender chooses its size, it takes the hostile answer.
pub(crate) const MAX_CT: usize = 2048;

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// **What the identity key signs**: the version byte, the handoff public
/// key, the expiry as a big-endian `u64`, and the id's bytes, with nothing
/// between them and no terminator.
pub(crate) fn signed_payload(handoff_pk: &[u8; 32], expires_at: u64, id: &str) -> Vec<u8> {
    let mut p = Vec::with_capacity(1 + 32 + 8 + id.len());
    p.push(VERSION);
    p.extend_from_slice(handoff_pk);
    p.extend_from_slice(&expires_at.to_be_bytes());
    p.extend_from_slice(id.as_bytes());
    p
}

/// What the card is baked with. Binary fields are standard base64 with
/// padding.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bundle {
    pub(crate) v: u8,
    pub(crate) handoff: String,
    pub(crate) identity_pk: String,
    pub(crate) handoff_pk: String,
    pub(crate) expires_at: u64,
    pub(crate) handoff_sig: String,
}

impl Bundle {
    /// Whether the signature covers this bundle's key, id and expiry under
    /// its identity key -- the check the card makes before it encrypts, made
    /// here by the tests of what the harness signs.
    #[cfg(test)]
    pub(crate) fn verifies(&self) -> bool {
        let (Some(id_pk), Some(h_pk), Some(sig)) = (
            decode::<32>(&self.identity_pk),
            decode::<32>(&self.handoff_pk),
            decode::<64>(&self.handoff_sig),
        ) else {
            return false;
        };
        let Ok(key) = ed25519_dalek::VerifyingKey::from_bytes(&id_pk) else {
            return false;
        };
        self.v == VERSION
            && key
                .verify_strict(
                    &signed_payload(&h_pk, self.expires_at, &self.handoff),
                    &ed25519_dalek::Signature::from_bytes(&sig),
                )
                .is_ok()
    }
}

/// What the card sends back. Unknown fields are ignored, so an app that adds
/// one does not break.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Submission {
    pub(crate) v: u8,
    pub(crate) kind: String,
    pub(crate) handoff: String,
    pub(crate) epk: String,
    pub(crate) nonce: String,
    pub(crate) ct: String,
}

/// How a completion ended.
#[derive(Debug)]
pub(crate) enum Completed {
    Opened(Opened),
    Refused(Refused),
}

/// **An opened submission, and whom its handoff was issued to.** The person
/// and purpose come from the key file, never from the submission: what a
/// provider key is recorded against is who the harness made the handoff
/// for, which nothing in the card can change.
#[derive(Debug)]
pub(crate) struct Opened {
    /// The plaintext the card encrypted: JSON, see the wire format.
    pub(crate) secret: vilago_core::Secret,
    pub(crate) person: vilago_core::HumanId,
    pub(crate) purpose: String,
}

/// **Why a submission was not opened**, drawn so that an ambiguous case
/// takes the hostile reading: telling a person "safe to retry" after an
/// attack hands the secret over twice, while "cancel it and ask for a fresh
/// link" after mere corruption costs them two minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Issued, and its deadline passed before it was used. Harmless.
    Expired,
    /// Issued, and already used. Harmless, and provable: the spent record is
    /// the proof.
    Spent,
    /// Anything else: an id never issued, or a live one whose ciphertext
    /// will not open. Corruption and an attacker who swapped the keys look
    /// the same from here, so this is the hostile answer.
    Unopenable,
    /// The harness could not try -- a file it needed could not be read or
    /// written. Our failure, and never the hostile answer. The claim is let
    /// go, so the same submission can be tried again once it is fixed.
    Unavailable,
}

impl Refused {
    /// The `reason` word in `handoff.result`.
    pub(crate) fn word(self) -> &'static str {
        match self {
            Refused::Expired => "expired",
            Refused::Spent => "spent",
            Refused::Unopenable => "unopenable",
            Refused::Unavailable => "unavailable",
        }
    }
}

/// A handoff key on disk: its private half, and what it was made for.
#[derive(Serialize, Deserialize)]
struct KeyFile {
    sk: String,
    expires_at: u64,
    person: String,
    purpose: String,
}

impl Drop for KeyFile {
    fn drop(&mut self) {
        self.sk.zeroize();
    }
}

/// A spent record. `outcome` is `claimed` while a completion runs, then
/// `opened`, `unopenable` or `expired`.
#[derive(Serialize, Deserialize)]
struct Spent {
    outcome: String,
    expires_at: Option<u64>,
    at: u64,
}

/// The handoff keys of one harness home.
pub(crate) struct Handoffs {
    dir: PathBuf,
}

impl Handoffs {
    /// `<home>/handoffs`, with its three places, each `0700`.
    pub(crate) fn open(home: &Path) -> Result<Handoffs> {
        let dir = home.join("handoffs");
        for d in [dir.clone(), dir.join("keys"), dir.join("spent")] {
            std::fs::create_dir_all(&d).with_context(|| format!("create {}", d.display()))?;
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("set the mode of {}", d.display()))?;
        }
        Ok(Handoffs { dir })
    }

    /// The identity key, made the first time it is asked for.
    fn identity(&self) -> Result<ed25519_dalek::SigningKey> {
        let path = self.dir.join("identity");
        if !path.exists() {
            // **Written whole, then linked into place**, so the identity is
            // never seen half-written: a crash between creating the file and
            // writing it would leave an empty identity that every later
            // handoff fails on. `hard_link` refuses a name that exists, so the
            // first creator still wins.
            // **Per call, not per process** (deploy, on #395): two threads
            // making the very first identity at once would otherwise share
            // one temp, and the loser could read the winner's half-written
            // file.
            static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let tmp = self
                .dir
                .join(format!("identity.new-{}-{n}", std::process::id()));
            let _ = std::fs::remove_file(&tmp);
            let mut seed = [0u8; 32];
            getrandom::getrandom(&mut seed).context("randomness for the identity key")?;
            let mut text = b64().encode(seed);
            seed.zeroize();
            let written = create_private(&tmp, text.as_bytes());
            text.zeroize();
            written.with_context(|| format!("create {}", tmp.display()))?;
            let linked = std::fs::hard_link(&tmp, &path);
            let _ = std::fs::remove_file(&tmp);
            match linked {
                Ok(()) => {}
                // Made by somebody else in between: theirs is the one.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e).with_context(|| format!("create {}", path.display())),
            }
        }
        let mut text =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let decoded = decode::<32>(text.trim());
        text.zeroize();
        let Some(mut seed) = decoded else {
            bail!("{} is not an identity key", path.display());
        };
        let key = ed25519_dalek::SigningKey::from_bytes(&seed);
        seed.zeroize();
        Ok(key)
    }

    /// **A fresh handoff key for `person`**, stored until `now` plus
    /// [`HANDOFF_TTL_SECS`], and the signed bundle to bake into their card.
    pub(crate) fn new_handoff(
        &self,
        person: &vilago_core::HumanId,
        purpose: &str,
        now: u64,
    ) -> Result<Bundle> {
        let identity = self.identity()?;
        let mut raw = [0u8; 16];
        getrandom::getrandom(&mut raw).context("randomness for a handoff id")?;
        let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let mut sk = [0u8; 32];
        getrandom::getrandom(&mut sk).context("randomness for a handoff key")?;
        let secret = crypto_box::SecretKey::from(sk);
        let expires_at = now + HANDOFF_TTL_SECS;
        let key = KeyFile {
            sk: b64().encode(sk),
            expires_at,
            person: person.0.clone(),
            purpose: purpose.to_string(),
        };
        sk.zeroize();
        let path = self.dir.join("keys").join(&id);
        let mut json = serde_json::to_vec(&key)?;
        let written = create_private(&path, &json);
        json.zeroize();
        written.with_context(|| format!("create {}", path.display()))?;
        let handoff_pk = *secret.public_key().as_bytes();
        let sig = identity.sign(&signed_payload(&handoff_pk, expires_at, &id));
        Ok(Bundle {
            v: VERSION,
            handoff: id,
            identity_pk: b64().encode(identity.verifying_key().as_bytes()),
            handoff_pk: b64().encode(handoff_pk),
            expires_at,
            handoff_sig: b64().encode(sig.to_bytes()),
        })
    }

    /// **`message` signed by the identity key**, as base64 (#1065): every
    /// update the harness posts to a card ([`crate::cards::post`]), which the
    /// card checks against the key it was built with.
    pub(crate) fn sign_update(&self, message: &[u8]) -> Result<String> {
        Ok(b64().encode(self.identity()?.sign(message).to_bytes()))
    }

    /// **The identity key's public half**, as base64: what the Tasks app is
    /// built with, and checks every bundle against (#805).
    pub(crate) fn identity_pk(&self) -> Result<String> {
        Ok(b64().encode(self.identity()?.verifying_key().as_bytes()))
    }

    /// **Handoff `id`'s bundle again**, while its key is on disk, unspent and
    /// unexpired at `now`; `None` otherwise (#805). Signed again: Ed25519
    /// signs deterministically, so it is the bundle [`new_handoff`] made.
    ///
    /// [`new_handoff`]: Self::new_handoff
    pub(crate) fn live_bundle(&self, id: &str, now: u64) -> Result<Option<Bundle>> {
        if !is_an_id(id) || self.dir.join("spent").join(id).exists() {
            return Ok(None);
        }
        let path = self.dir.join("keys").join(id);
        let mut bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let parsed = serde_json::from_slice::<KeyFile>(&bytes);
        bytes.zeroize();
        let Ok(key) = parsed else {
            return Ok(None);
        };
        if now >= key.expires_at {
            return Ok(None);
        }
        let Some(mut sk) = decode::<32>(&key.sk) else {
            return Ok(None);
        };
        let secret = crypto_box::SecretKey::from(sk);
        sk.zeroize();
        let handoff_pk = *secret.public_key().as_bytes();
        let identity = self.identity()?;
        let sig = identity.sign(&signed_payload(&handoff_pk, key.expires_at, id));
        Ok(Some(Bundle {
            v: VERSION,
            handoff: id.to_string(),
            identity_pk: b64().encode(identity.verifying_key().as_bytes()),
            handoff_pk: b64().encode(handoff_pk),
            expires_at: key.expires_at,
            handoff_sig: b64().encode(sig.to_bytes()),
        }))
    }

    /// **Open a submission, once.** The spent record is claimed first; then
    /// the key is read, checked against its expiry, used and deleted, and the
    /// record says how it ended.
    pub(crate) fn complete(&self, sub: &Submission, now: u64) -> Completed {
        // Not shaped like anything this harness asked for: whatever sent it,
        // it was not the card. The id is checked before it names a file.
        if sub.v != VERSION || sub.kind != "handoff.submit" || !is_an_id(&sub.handoff) {
            return Completed::Refused(Refused::Unopenable);
        }
        let (Some(epk), Some(nonce), Some(ct)) = (
            decode::<32>(&sub.epk),
            decode::<24>(&sub.nonce),
            b64().decode(&sub.ct).ok().filter(|c| c.len() <= MAX_CT),
        ) else {
            return Completed::Refused(Refused::Unopenable);
        };
        let spent = self.dir.join("spent").join(&sub.handoff);
        match claim(&spent, now) {
            Ok(true) => {}
            Ok(false) => {
                // Already claimed. A record that says the key expired gets
                // the expired answer, and one the harness refused (`abandon`)
                // the hostile one; every other, including a completion still
                // running, is spent.
                //
                // **A record still being written is read as spent even when
                // its id was never issued** -- two made-up submissions racing
                // for one id, the second meeting the first's claim before it
                // is let go. Left, because only a card the harness never sent
                // carries a made-up id, and whoever sent that card chooses
                // what it shows anyway. A card the harness sent carries a real
                // id, and a racing loser there meets that key's own record.
                let outcome = std::fs::read(&spent)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Spent>(&b).ok())
                    .map(|s| s.outcome);
                return Completed::Refused(match outcome.as_deref() {
                    Some("expired") => Refused::Expired,
                    Some("refused") => Refused::Unopenable,
                    _ => Refused::Spent,
                });
            }
            Err(e) => {
                eprintln!("vilago: could not claim handoff {}: {e:#}", sub.handoff);
                return Completed::Refused(Refused::Unavailable);
            }
        }
        let path = self.dir.join("keys").join(&sub.handoff);
        let key: KeyFile = match std::fs::read(&path) {
            Ok(mut b) => {
                let parsed = serde_json::from_slice(&b);
                b.zeroize();
                match parsed {
                    Ok(k) => k,
                    Err(_) => {
                        let _ = std::fs::remove_file(&path);
                        finish(&spent, "unopenable", None, now);
                        return Completed::Refused(Refused::Unopenable);
                    }
                }
            }
            // Never issued, or its record was swept long ago. Unopenable, and
            // no record is left: a made-up id must not become "spent" by being
            // sent twice.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let _ = std::fs::remove_file(&spent);
                return Completed::Refused(Refused::Unopenable);
            }
            Err(e) => {
                eprintln!("vilago: could not read handoff key {}: {e}", sub.handoff);
                let _ = std::fs::remove_file(&spent);
                return Completed::Refused(Refused::Unavailable);
            }
        };
        if now >= key.expires_at {
            destroy(&path);
            finish(&spent, "expired", Some(key.expires_at), now);
            return Completed::Refused(Refused::Expired);
        }
        let opened = open_box(&key.sk, &epk, &nonce, &ct);
        destroy(&path);
        let text = opened.and_then(|p| {
            String::from_utf8(p)
                .map_err(|e| e.into_bytes().zeroize())
                .ok()
        });
        match text {
            Some(text) => {
                finish(&spent, "opened", Some(key.expires_at), now);
                Completed::Opened(Opened {
                    secret: vilago_core::Secret::from(text),
                    person: vilago_core::HumanId(key.person.clone()),
                    purpose: key.purpose.clone(),
                })
            }
            None => {
                finish(&spent, "unopenable", Some(key.expires_at), now);
                Completed::Refused(Refused::Unopenable)
            }
        }
    }

    /// **Destroy a handoff without opening it** -- its key, and a record
    /// saying the harness refused it, so a later submission is unopenable.
    /// For a submission the harness will not act on even if it opens: one
    /// from a card that is no longer in its person's one-to-one (#340).
    pub(crate) fn abandon(&self, id: &str, now: u64) -> Result<()> {
        if !is_an_id(id) {
            bail!("{id:?} is not a handoff id");
        }
        let spent = self.dir.join("spent").join(id);
        if claim(&spent, now)? {
            finish(&spent, "refused", None, now);
        }
        destroy(&self.dir.join("keys").join(id));
        Ok(())
    }

    /// **Delete what has expired**: the key of every handoff past its expiry
    /// that nobody used, with a record saying it expired, and every spent
    /// record kept [`SPENT_KEPT_SECS`] past its handoff's expiry.
    pub(crate) fn sweep(&self, now: u64) -> Result<()> {
        for e in std::fs::read_dir(self.dir.join("keys"))?.flatten() {
            let Some(id) = e
                .file_name()
                .to_str()
                .filter(|n| is_an_id(n))
                .map(String::from)
            else {
                continue;
            };
            let expires_at = std::fs::read(e.path())
                .ok()
                .and_then(|b| serde_json::from_slice::<KeyFile>(&b).ok())
                .map(|k| k.expires_at);
            if expires_at.is_none_or(|t| now >= t) {
                let spent = self.dir.join("spent").join(&id);
                match claim(&spent, now) {
                    Ok(true) => {
                        finish(&spent, "expired", expires_at, now);
                        destroy(&e.path());
                    }
                    // Claimed already. A completion still running reads the
                    // key, finds it expired and deletes it itself; deleting it
                    // here first would make it read as never issued, the
                    // hostile answer, for a harmless late submission. So only
                    // a finished record, or a claim whose completion died.
                    Ok(false) => {
                        let record = std::fs::read(&spent)
                            .ok()
                            .and_then(|b| serde_json::from_slice::<Spent>(&b).ok());
                        if record
                            .is_none_or(|r| r.outcome != "claimed" || now >= r.at + CLAIM_DIED_SECS)
                        {
                            destroy(&e.path());
                        }
                    }
                    Err(e) => eprintln!("vilago: could not sweep handoff {id}: {e:#}"),
                }
            }
        }
        // An identity written but never linked, or linked and then not
        // removed: either way a stray copy of a seed, and nothing reads it.
        for e in std::fs::read_dir(&self.dir)?.flatten() {
            if e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("identity.new-"))
            {
                let _ = std::fs::remove_file(e.path());
            }
        }
        for e in std::fs::read_dir(self.dir.join("spent"))?.flatten() {
            let kept_from = std::fs::read(e.path())
                .ok()
                .and_then(|b| serde_json::from_slice::<Spent>(&b).ok())
                .map(|s| s.expires_at.unwrap_or(s.at));
            if kept_from.is_some_and(|t| now >= t + SPENT_KEPT_SECS) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        Ok(())
    }
}

/// Whether `s` is shaped like an id [`Handoffs::new_handoff`] makes: 32
/// lowercase hex digits. Checked before an id names a file.
/// **What a card sends**, for tests elsewhere (#1981): `plaintext` boxed to
/// handoff `id`'s public key from a fresh ephemeral key.
#[cfg(test)]
pub(crate) fn submit_for_test(handoff_pk: &str, id: &str, plaintext: &[u8]) -> Submission {
    let mut esk = [0u8; 32];
    let mut nonce = [0u8; 24];
    getrandom::getrandom(&mut esk).unwrap();
    getrandom::getrandom(&mut nonce).unwrap();
    let esk = crypto_box::SecretKey::from(esk);
    let hpk = crypto_box::PublicKey::from(decode::<32>(handoff_pk).unwrap());
    let ct = crypto_box::SalsaBox::new(&hpk, &esk)
        .encrypt(crypto_box::Nonce::from_slice(&nonce), plaintext)
        .unwrap();
    Submission {
        v: VERSION,
        kind: "handoff.submit".into(),
        handoff: id.to_string(),
        epk: b64().encode(esk.public_key().as_bytes()),
        nonce: b64().encode(nonce),
        ct: b64().encode(ct),
    }
}

fn is_an_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn decode<const N: usize>(s: &str) -> Option<[u8; N]> {
    b64().decode(s).ok()?.try_into().ok()
}

/// NaCl box open: `ct` from the holder of `epk`'s private half, to the
/// handoff key `sk_b64`.
fn open_box(sk_b64: &str, epk: &[u8; 32], nonce: &[u8; 24], ct: &[u8]) -> Option<Vec<u8>> {
    let mut sk = decode::<32>(sk_b64)?;
    let secret = crypto_box::SecretKey::from(sk);
    sk.zeroize();
    crypto_box::SalsaBox::new(&crypto_box::PublicKey::from(*epk), &secret)
        .decrypt(crypto_box::Nonce::from_slice(nonce), ct)
        .ok()
}

/// Create `path` with `bytes`, readable by its owner only, failing if it
/// exists.
pub(crate) fn create_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Claim `path` as a spent record: `Ok(true)` if this call made it.
fn claim(path: &Path, now: u64) -> Result<bool> {
    let record = serde_json::to_vec(&Spent {
        outcome: "claimed".into(),
        expires_at: None,
        at: now,
    })?;
    match create_private(path, &record) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e).with_context(|| format!("create {}", path.display())),
    }
}

/// Write how a claimed handoff ended into its record. Only the claimant
/// writes it, so it is written in place.
fn finish(path: &Path, outcome: &str, expires_at: Option<u64>, now: u64) {
    let record = Spent {
        outcome: outcome.into(),
        expires_at,
        at: now,
    };
    let wrote = serde_json::to_vec(&record)
        .map_err(anyhow::Error::from)
        .and_then(|b| std::fs::write(path, b).map_err(anyhow::Error::from));
    if let Err(e) = wrote {
        eprintln!(
            "vilago: could not record how {} ended: {e:#}",
            path.display()
        );
    }
}

/// Delete a handoff key, and say so if it could not be: a key left behind
/// is one that can still open what it was used for.
fn destroy(path: &Path) {
    if let Err(e) = std::fs::remove_file(path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!(
                "vilago: could not delete the used handoff key {}: {e}",
                path.display()
            );
        }
    }
}

/// **The golden vectors**, from TweetNaCl.js v1.0.3 -- the library the card
/// vendors (sha256 `973cc573…ddbbc`) -- and pinned here literally, never
/// rebuilt through the code under test: a vector made by the code it checks
/// cannot fail. `docs/handoff-wire-format.md` holds the same values, and the
/// card's own tests are pinned to them too.
#[cfg(test)]
mod golden {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn seq<const N: usize>(start: u8) -> [u8; N] {
        std::array::from_fn(|i| start.wrapping_add(i as u8))
    }

    /// The wire format's layout vector, verbatim. It catches an expiry
    /// written little-endian and a stray length prefix, which a test that
    /// encodes and decodes through the same code does not.
    const PAYLOAD: &str = "01\
        000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f\
        000000006a96f680\
        30313233343536373839616263646566";

    const IDENTITY_PK: &str = "2543b92ff1095511476adc8369db6ddc933665a11978dda1404ee1066ca9559d";
    const HANDOFF_SIG: &str = "7901d7063e7b63db999f329258a4edbbe46b4d80d0df9a6d92beaa251c656d96\
        061dbd7b0a12e1e77a853f9d86d882fdbe94559a314ef307fe970dcb5aeaf00e";

    const EPK_B64: &str = "ST6C/HRGSlkmiBdiPSBTxeuOLMSpiLT+4XnsawENUx0=";
    const NONCE_B64: &str = "oKGio6SlpqeoqaqrrK2ur7CxsrO0tba3";
    const CT_B64: &str = "dhlckirZLfzYiq6kQmWHUymlAPdTvWR31HZC6SCs7D1H4kHcJFExXdskBcdzcj8M\
        /bnavkdr0EIg/aGhq9XwzFPZPKx8P81dkdI9KKIwTU9EuQCzsBPUnl0ntNjtI+KC\
        hwBsCUu0wggOimpxQfilOQKI3jxfnsU=";
    const PLAINTEXT: &str = r#"{"secret_type":"provider-key","provider":"openrouter","secret":"sk-or-v1-golden-vector-not-a-real-key"}"#;

    #[test]
    fn the_signed_payload_is_the_layout_vector() {
        assert_eq!(
            signed_payload(&seq::<32>(0x00), 1_788_278_400, "0123456789abcdef"),
            hex(PAYLOAD)
        );
    }

    /// Ed25519 is deterministic, so the same seed over the same payload must
    /// give TweetNaCl's key and signature byte for byte -- and a bundle
    /// carrying them verifies.
    #[test]
    fn the_identity_key_signs_as_tweetnacl_does() {
        let key = ed25519_dalek::SigningKey::from_bytes(&seq::<32>(0x40));
        assert_eq!(key.verifying_key().as_bytes().to_vec(), hex(IDENTITY_PK));
        assert_eq!(
            key.sign(&hex(PAYLOAD)).to_bytes().to_vec(),
            hex(HANDOFF_SIG)
        );
        let bundle = Bundle {
            v: 1,
            handoff: "0123456789abcdef".into(),
            identity_pk: b64().encode(hex(IDENTITY_PK)),
            handoff_pk: b64().encode(seq::<32>(0x00)),
            expires_at: 1_788_278_400,
            handoff_sig: b64().encode(hex(HANDOFF_SIG)),
        };
        assert!(bundle.verifies());
    }

    /// **TweetNaCl's box opens here, through `complete`.** The handoff key
    /// is the vector's (secret 0x60..0x7f), installed under an id as
    /// `new_handoff` would; the submission is the vector's ciphertext.
    #[test]
    fn tweetnacls_box_opens_through_complete() {
        let home = vilago_core::test_support::scratch("handoff-golden");
        let h = Handoffs::open(&home).unwrap();
        let id = "00112233445566778899aabbccddeeff";
        create_private(
            &h.dir.join("keys").join(id),
            &serde_json::to_vec(&KeyFile {
                sk: b64().encode(seq::<32>(0x60)),
                expires_at: 2_000_000_000,
                person: "yuki".into(),
                purpose: "the golden vector".into(),
            })
            .unwrap(),
        )
        .unwrap();
        let sub = Submission {
            v: 1,
            kind: "handoff.submit".into(),
            handoff: id.into(),
            epk: EPK_B64.into(),
            nonce: NONCE_B64.into(),
            ct: CT_B64.into(),
        };
        match h.complete(&sub, 1_788_278_400) {
            Completed::Opened(o) => assert_eq!(o.secret.expose(), PLAINTEXT),
            other => panic!("the vector did not open: {other:?}"),
        }
        assert!(
            !h.dir.join("keys").join(id).exists(),
            "the key outlived its use"
        );
    }
}

#[cfg(test)]
mod completing {
    use super::*;

    const NOW: u64 = 1_788_278_400;

    fn handoffs(tag: &str) -> Handoffs {
        Handoffs::open(&vilago_core::test_support::scratch(&format!(
            "handoff-{tag}"
        )))
        .unwrap()
    }

    fn yuki() -> vilago_core::HumanId {
        vilago_core::HumanId("yuki".into())
    }

    /// What the card sends: `plaintext` boxed to the bundle's key from a
    /// fresh ephemeral key.
    fn submit(bundle: &Bundle, plaintext: &[u8]) -> Submission {
        let mut esk = [0u8; 32];
        let mut nonce = [0u8; 24];
        getrandom::getrandom(&mut esk).unwrap();
        getrandom::getrandom(&mut nonce).unwrap();
        let esk = crypto_box::SecretKey::from(esk);
        let hpk = crypto_box::PublicKey::from(decode::<32>(&bundle.handoff_pk).unwrap());
        let ct = crypto_box::SalsaBox::new(&hpk, &esk)
            .encrypt(crypto_box::Nonce::from_slice(&nonce), plaintext)
            .unwrap();
        Submission {
            v: 1,
            kind: "handoff.submit".into(),
            handoff: bundle.handoff.clone(),
            epk: b64().encode(esk.public_key().as_bytes()),
            nonce: b64().encode(nonce),
            ct: b64().encode(ct),
        }
    }

    fn refused(c: Completed) -> Refused {
        match c {
            Completed::Refused(r) => r,
            Completed::Opened(_) => panic!("it opened"),
        }
    }

    fn key_of(h: &Handoffs, b: &Bundle) -> PathBuf {
        h.dir.join("keys").join(&b.handoff)
    }

    /// **Issued, opened once, and the key gone.** The bundle verifies, the
    /// submission opens, `handoffs/keys/<id>` is deleted, and the same
    /// submission again is spent.
    #[test]
    fn a_handoff_opens_once_and_leaves_no_key() {
        let h = handoffs("once");
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        assert!(b.verifies(), "{b:?}");
        assert_eq!(b.expires_at, NOW + HANDOFF_TTL_SECS);
        assert!(key_of(&h, &b).exists());
        let sub = submit(&b, br#"{"secret_type":"provider-key","secret":"sk-or-x"}"#);
        match h.complete(&sub, NOW + 60) {
            Completed::Opened(o) => {
                assert!(o.secret.expose().contains("sk-or-x"));
                assert_eq!(o.person, yuki(), "the person it was issued to");
                assert_eq!(o.purpose, "openrouter");
            }
            other => panic!("{other:?}"),
        }
        assert!(!key_of(&h, &b).exists(), "the key outlived its use");
        assert_eq!(refused(h.complete(&sub, NOW + 61)), Refused::Spent);
    }

    /// **A tampered bundle does not verify, and a tampered submission is
    /// unopenable** -- and uses its handoff up: the hostile answer tells the
    /// person to ask for a fresh link.
    #[test]
    fn tampering_is_caught() {
        let h = handoffs("tamper");
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        let other = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        for bad in [
            Bundle {
                expires_at: b.expires_at + 1,
                ..b.clone()
            },
            Bundle {
                handoff_pk: other.handoff_pk.clone(),
                ..b.clone()
            },
            Bundle {
                handoff: other.handoff.clone(),
                ..b.clone()
            },
            Bundle {
                handoff_sig: other.handoff_sig.clone(),
                ..b.clone()
            },
        ] {
            assert!(!bad.verifies(), "{bad:?}");
        }

        let flip = |s: &str| {
            let mut v = b64().decode(s).unwrap();
            v[0] ^= 1;
            b64().encode(v)
        };
        for what in ["ciphertext", "ephemeral key", "nonce"] {
            let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
            let sub = submit(&b, b"x");
            let sub = match what {
                "ciphertext" => Submission {
                    ct: flip(&sub.ct),
                    ..sub
                },
                "ephemeral key" => Submission {
                    epk: flip(&sub.epk),
                    ..sub
                },
                _ => Submission {
                    nonce: flip(&sub.nonce),
                    ..sub
                },
            };
            assert_eq!(
                refused(h.complete(&sub, NOW)),
                Refused::Unopenable,
                "{what}"
            );
            assert!(!key_of(&h, &b).exists(), "{what}: the key outlived its use");
        }
    }

    /// **An id never issued is unopenable, and stays so.** A made-up id
    /// sent twice must not turn into "spent", the harmless answer.
    #[test]
    fn an_id_never_issued_is_unopenable_every_time() {
        let h = handoffs("never");
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        let sub = Submission {
            handoff: "ffffffffffffffffffffffffffffffff".into(),
            ..submit(&b, b"x")
        };
        for _ in 0..2 {
            assert_eq!(refused(h.complete(&sub, NOW)), Refused::Unopenable);
        }
        assert!(!h.dir.join("spent").join(&sub.handoff).exists());
        for bad in ["../identity", "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF", "abc"] {
            let sub = Submission {
                handoff: bad.into(),
                ..sub.clone()
            };
            assert_eq!(refused(h.complete(&sub, NOW)), Refused::Unopenable, "{bad}");
        }
    }

    #[test]
    fn a_ciphertext_past_the_limit_is_unopenable() {
        let h = handoffs("oversize");
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        let sub = submit(&b, &vec![b'x'; MAX_CT]);
        assert_eq!(refused(h.complete(&sub, NOW)), Refused::Unopenable);
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        let sub = submit(&b, &vec![b'x'; MAX_CT - 16]);
        assert!(
            matches!(h.complete(&sub, NOW), Completed::Opened(_)),
            "at the limit"
        );
    }

    /// **Expired: harmless, and the key is gone**, whether the submission
    /// or the sweep finds it first; a later submission is still expired.
    #[test]
    fn an_expired_handoff_is_expired_and_its_key_is_gone() {
        let h = handoffs("expired");
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        let sub = submit(&b, b"x");
        let late = NOW + HANDOFF_TTL_SECS;
        assert_eq!(refused(h.complete(&sub, late)), Refused::Expired);
        assert!(!key_of(&h, &b).exists());
        assert_eq!(refused(h.complete(&sub, late + 1)), Refused::Expired);

        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        h.sweep(late - 1).unwrap();
        assert!(key_of(&h, &b).exists(), "swept before it expired");
        h.sweep(late).unwrap();
        assert!(!key_of(&h, &b).exists(), "the sweep left an expired key");
        assert_eq!(
            refused(h.complete(&submit(&b, b"x"), late)),
            Refused::Expired
        );

        let spent = h.dir.join("spent").join(&b.handoff);
        h.sweep(b.expires_at + SPENT_KEPT_SECS - 1).unwrap();
        assert!(
            spent.exists(),
            "the record went before it was kept long enough"
        );
        h.sweep(b.expires_at + SPENT_KEPT_SECS).unwrap();
        assert!(!spent.exists(), "the record was kept for ever");
    }

    /// **The sweep leaves a key a running completion holds**; deleting it
    /// would make the completion read it as never issued. A claim an hour
    /// old is a completion that died, and its key goes.
    #[test]
    fn the_sweep_leaves_a_key_a_running_completion_holds() {
        let h = handoffs("claimed");
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        let late = NOW + HANDOFF_TTL_SECS;
        assert!(claim(&h.dir.join("spent").join(&b.handoff), late).unwrap());
        h.sweep(late).unwrap();
        assert!(
            key_of(&h, &b).exists(),
            "swept from under a running completion"
        );
        h.sweep(late + CLAIM_DIED_SECS).unwrap();
        assert!(!key_of(&h, &b).exists(), "a dead completion's key was kept");
    }

    /// **Two submissions racing for one id: exactly one decrypts.** Each
    /// round starts eight at once.
    #[test]
    fn racing_submissions_open_once() {
        let h = handoffs("race");
        for round in 0..25 {
            let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
            let sub = submit(&b, b"x");
            let start = std::sync::Barrier::new(8);
            let outcomes: Vec<Option<Refused>> = std::thread::scope(|s| {
                let runs: Vec<_> = (0..8)
                    .map(|_| {
                        s.spawn(|| {
                            start.wait();
                            match h.complete(&sub, NOW) {
                                Completed::Opened(_) => None,
                                Completed::Refused(r) => Some(r),
                            }
                        })
                    })
                    .collect();
                runs.into_iter().map(|r| r.join().unwrap()).collect()
            });
            let opened = outcomes.iter().filter(|o| o.is_none()).count();
            assert_eq!(opened, 1, "round {round}: {outcomes:?}");
            assert!(
                outcomes.iter().flatten().all(|r| *r == Refused::Spent),
                "round {round}: {outcomes:?}"
            );
        }
    }

    /// **Our failure is unavailable, never unopenable**, and lets the claim
    /// go: once the key can be read, the same submission opens.
    #[test]
    fn a_key_that_cannot_be_read_is_unavailable_and_can_be_tried_again() {
        use std::os::unix::fs::PermissionsExt;
        let h = handoffs("unavailable");
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        let sub = submit(&b, b"x");
        let key = key_of(&h, &b);
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&key).is_ok() {
            eprintln!("skipping: this user reads a mode-000 file");
            return;
        }
        assert_eq!(refused(h.complete(&sub, NOW)), Refused::Unavailable);
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(h.complete(&sub, NOW), Completed::Opened(_)));
    }

    #[test]
    fn the_keys_are_readable_by_their_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let h = handoffs("private");
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&h.dir.join("identity")), 0o600);
        assert_eq!(mode(&key_of(&h, &b)), 0o600);
        for d in [h.dir.clone(), h.dir.join("keys"), h.dir.join("spent")] {
            assert_eq!(mode(&d), 0o700, "{}", d.display());
        }
    }

    /// **The reason words are the wire format's.** A card already on a phone
    /// maps every word it does not know to the hostile screen, so changing
    /// one is a compatibility change, app first -- never a rename here.
    #[test]
    fn the_reason_words_are_the_wire_formats() {
        let words: Vec<&str> = [
            Refused::Expired,
            Refused::Spent,
            Refused::Unopenable,
            Refused::Unavailable,
        ]
        .into_iter()
        .map(Refused::word)
        .collect();
        assert_eq!(words, ["expired", "spent", "unopenable", "unavailable"]);
    }

    /// **The identity is never read half-written.** Temps left by runs that
    /// died before linking them do not stop the identity being made, and the
    /// sweep removes any that remain.
    #[test]
    fn a_leftover_identity_temp_is_harmless_and_swept() {
        let h = handoffs("identity-temp");
        let mine = h.dir.join(format!("identity.new-{}-0", std::process::id()));
        let theirs = h.dir.join("identity.new-4194305-0");
        std::fs::write(&mine, "").unwrap();
        std::fs::write(&theirs, "").unwrap();
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        assert!(b.verifies());
        h.sweep(NOW).unwrap();
        assert!(
            !mine.exists() && !theirs.exists(),
            "the sweep left a stray temp"
        );
        assert!(h.dir.join("identity").exists());
        let leftovers: Vec<_> = std::fs::read_dir(&h.dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("identity.new-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    /// **Two threads making the first identity at once** agree on it: each
    /// writes its own temp, and the one linked first is the identity.
    #[test]
    fn two_first_identities_at_once_agree() {
        let h = handoffs("identity-race");
        let start = std::sync::Barrier::new(8);
        let pks: Vec<String> = std::thread::scope(|s| {
            let runs: Vec<_> = (0..8)
                .map(|_| {
                    s.spawn(|| {
                        start.wait();
                        h.new_handoff(&yuki(), "openrouter", NOW)
                            .expect("a handoff")
                            .identity_pk
                    })
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        assert!(pks.windows(2).all(|w| w[0] == w[1]), "{pks:?}");
    }

    /// **Abandoned: its key is gone, and a submission is unopenable.**
    #[test]
    fn an_abandoned_handoff_is_unopenable() {
        let h = handoffs("abandon");
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        h.abandon(&b.handoff, NOW).unwrap();
        assert!(!key_of(&h, &b).exists());
        assert_eq!(
            refused(h.complete(&submit(&b, b"x"), NOW)),
            Refused::Unopenable
        );
        assert!(h.abandon("../identity", NOW).is_err());
    }

    /// The identity key is made once: every bundle carries the same one.
    #[test]
    fn every_bundle_carries_one_identity() {
        let h = handoffs("identity");
        let a = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        let b = h.new_handoff(&yuki(), "openrouter", NOW).unwrap();
        assert_eq!(a.identity_pk, b.identity_pk);
        assert_ne!(a.handoff, b.handoff);
        assert_ne!(a.handoff_pk, b.handoff_pk);
    }
}
