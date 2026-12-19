//! **OpenPGP signatures, checked against the keys the asking person's
//! agents know from their chats** (#2112 PR D; decision 10 of
//! `docs/designs/2026-12-01-general-signing.md`): a Delta Chat key's, made
//! on its person's own device. **Agents only check**: no secret half is read
//! here, and none is ever on the server (`inbound::secret_key_in` deletes
//! one that's sent).
//!
//! - **The keys:** every key in the asking person's agents' accounts
//!   (dc-core's contacts), named by the registry where it's a person's --
//!   their current key, the last they're known by, or an earlier one -- and
//!   otherwise said as a contact's, whose name and address are its own
//!   claim, and said plainly not to be a person's whose name or address it
//!   carries. A key file given with the check is a convenience: it names
//!   nobody, and the name inside it is said as its own claim.
//! - **What was signed:** only a document signature counts, binary or text,
//!   made with a hash that's still trusted. A detached one is over a file's
//!   bytes (or its text), and says so with its purpose, where its notation
//!   states one; over a mail message with no purpose, it's said as the chat
//!   message it most likely is. A signed message is described as a message
//!   -- From, To, Date, Subject, its words and its files -- never as a bare
//!   file signature.

use crate::accounts::AccountMap;
use pgp::composed::{Deserializable as _, DetachedSignature, Message, SignedPublicKey};
use pgp::packet::{PublicKey, PublicSubkey, Signature, SignatureType};
use pgp::types::{KeyDetails as _, Timestamp, VerifyingKey};
use std::io::Cursor;

/// **The most a signed message's contents may be, once expanded** (j2's
/// review of #2122, 6): a message carrying a file at the limit, base64 and
/// all, so a small compressed message can't fill memory.
const CONTENTS_MAX: u64 = 10 * 1024 * 1024 / 3 * 4 + 64 * 1024;

/// **Whose a key is**, as this install can say it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Who {
    /// A person here: `current` where it's the last key they're known by.
    Person { name: String, current: bool },
    /// A contact in the chats who isn't a person here: what it calls itself
    /// (its name and address, the sender's own words), and the person here
    /// whose name or address that is, whose key it isn't.
    Contact {
        claims: String,
        not_of: Option<String>,
    },
    /// The key file given with the check: nobody, until its fingerprint is
    /// confirmed some way that's trusted.
    File { name: String },
}

/// **A key, and whose it is.**
pub(crate) struct Known {
    pub(crate) key: SignedPublicKey,
    pub(crate) who: Who,
}

/// **The hook `verify_signature` reads OpenPGP by** (`ToolCtx::check_openpgp`),
/// on the runtime the turn began on, with the keys of `human`'s own agents'
/// accounts only (j2's review of #2122): another person's agents' contacts
/// are theirs. `None` outside a runtime.
pub(crate) fn hook(
    accounts: &AccountMap,
    registry: &vilago_core::Humans,
    human: &vilago_core::HumanId,
) -> Option<vilago_tools::OpenPgpCheckFn> {
    let handle = tokio::runtime::Handle::try_current().ok()?;
    let theirs: AccountMap = accounts
        .iter()
        .filter(|(id, _)| {
            registry
                .instances
                .iter()
                .any(|i| i.account == **id && &i.human == human)
        })
        .map(|(id, ctx)| (*id, ctx.clone()))
        .collect();
    let registry = registry.clone();
    Some(std::sync::Arc::new(
        move |ask: &vilago_tools::OpenPgpAsk| {
            let known = handle.block_on(known(&theirs, &registry));
            check(&known, ask)
        },
    ))
}

/// **Every key `accounts` know from their chats**, each once, named: each
/// contact's key, as dc-core keeps it. A person who re-keyed is two
/// contacts, one a key, so their earlier keys are here too.
pub(crate) async fn known(accounts: &AccountMap, registry: &vilago_core::Humans) -> Vec<Known> {
    let mut out: Vec<(String, Known)> = Vec::new();
    for ctx in accounts.values() {
        let ids = crate::dc::Contact::get_all(ctx, 0, None)
            .await
            .unwrap_or_default();
        for id in ids {
            let Ok(c) = crate::dc::Contact::get_by_id(ctx, id).await else {
                continue;
            };
            let Some(fpr) = c.fingerprint().map(|f| f.hex()) else {
                continue;
            };
            if out.iter().any(|(f, _)| f.eq_ignore_ascii_case(&fpr)) {
                continue;
            }
            let Ok(Some(key)) = c.public_key(ctx).await else {
                continue;
            };
            let who = match registry.human_by_fingerprint(&fpr) {
                Some(h) => Who::Person {
                    name: h.display.clone(),
                    current: h
                        .fingerprints
                        .last()
                        .is_some_and(|l| l.eq_ignore_ascii_case(&fpr)),
                },
                None => Who::Contact {
                    claims: match c.get_display_name() {
                        "" => c.get_addr().to_string(),
                        n => format!("{n} <{}>", c.get_addr()),
                    },
                    not_of: named_after(registry, c.get_display_name(), c.get_addr()),
                },
            };
            out.push((fpr, Known { key, who }));
        }
    }
    out.into_iter().map(|(_, k)| k).collect()
}

/// **The person here a contact's name or address says it is** (j2's review
/// of #2122, 3), asked only of a key that isn't theirs: their address, or
/// their name as this install has it.
pub(crate) fn named_after(
    registry: &vilago_core::Humans,
    name: &str,
    addr: &str,
) -> Option<String> {
    let name = name.trim();
    registry
        .person_by_recorded_address(addr)
        .or_else(|| {
            registry.humans.iter().find(|h| {
                !name.is_empty()
                    && (h.display.trim().eq_ignore_ascii_case(name)
                        || h.id.0.eq_ignore_ascii_case(name))
            })
        })
        .map(|h| h.display.clone())
}

/// **A fingerprint as people read it**: upper-case hex in groups of four.
fn grouped(hex: &str) -> String {
    hex.as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

fn fingerprint_said(key: &SignedPublicKey) -> String {
    grouped(&format!("{:X}", key.fingerprint()))
}

/// **The first user ID a key carries**, said as its own claim.
fn calls_itself(key: &SignedPublicKey) -> String {
    match key.details.users.first() {
        Some(u) => format!(
            " It calls itself \"{}\", which anyone can write.",
            shown(&String::from_utf8_lossy(u.id.id()))
        ),
        None => String::new(),
    }
}

/// **When a signature says it was made**, as the signer wrote it.
fn dated(s: &Signature) -> String {
    s.created()
        .and_then(|t| chrono::DateTime::from_timestamp(i64::from(t.as_secs()), 0))
        .map_or_else(
            || "undated".to_string(),
            |t| format!("dated {}", t.format("%-d %b %Y at %H:%M UTC")),
        )
}

/// **Who signed, and when it says**, in words (the plan's decision 10); and
/// a date before the key that made it was made is said to be wrong.
fn signed_with(k: &Known, s: &Signature, key_made: Timestamp) -> String {
    let fpr = fingerprint_said(&k.key);
    let date = dated(s);
    let who = match &k.who {
        Who::Person {
            name,
            current: true,
        } => format!(
            "Signed with {name}'s Delta Chat key, the one their chats use now ({fpr}), {date}."
        ),
        Who::Person { name, .. } => format!(
            "Signed, {date}, with a key {name}'s chats used before ({fpr}); they use another \
             one now. The date is the signature's own, so it isn't proof of when."
        ),
        Who::Contact { claims, not_of } => format!(
            "Signed with a Delta Chat key a contact in the chats here uses ({fpr}), {date}. \
             That contact calls itself \"{}\", which anyone can write.{}",
            shown(claims),
            not_of
                .as_ref()
                .map(|p| format!(" It is not {p}'s key: {p}'s chats use another one."))
                .unwrap_or_default()
        ),
        Who::File { name } => format!(
            "Signed with the key in {name} ({fpr}), {date}, which none of the chats here know, \
             so I can't say whose it is.{} Whoever it's from should confirm that fingerprint \
             with you some way you trust, such as a verified Delta Chat contact or in person.",
            calls_itself(&k.key)
        ),
    };
    let early = s
        .created()
        .is_some_and(|t| t.as_secs() < key_made.as_secs());
    if early {
        format!("{who} It's dated before its key was made, so that date is wrong.")
    } else {
        who
    }
}

/// **What kind of signature a key's chats would call it**: a Delta Chat
/// key's where the chats know the key, and otherwise only OpenPGP.
fn kind(who: &Who) -> &'static str {
    match who {
        Who::File { .. } => "an OpenPGP signature",
        _ => "a Delta Chat key's OpenPGP signature",
    }
}

/// **The purpose a signature's hashed notation states**, if any.
fn purpose(s: &Signature) -> Option<String> {
    s.notations()
        .into_iter()
        .find(|n| &n.name[..] == b"purpose@vilago.dev")
        .map(|n| String::from_utf8_lossy(&n.value).into_owned())
}

/// **What a detached signature says it's over, and for what.**
fn what_it_covers(who: &Who, s: &Signature, name: &str) -> String {
    let kind = kind(who);
    let over = match s.typ() {
        Some(SignatureType::Text) => format!("the text of {name}"),
        _ => format!("the bytes of {name}"),
    };
    match purpose(s).as_deref() {
        Some("file") => format!(
            "It's {kind} over {over}, and it says it's for a file (purpose@vilago.dev=file)."
        ),
        Some(p) => format!(
            "It's {kind} over {over}, and it says its purpose is \"{}\".",
            shown(&vilago_core::text::one_line(p, 60))
        ),
        None => format!("It's {kind} over {over}, its purpose not stated."),
    }
}

/// **Why a signature isn't one over a document**, if it isn't (j2's review
/// of #2122, 4): only binary (0x00) and text (0x01) signatures are. A key's
/// own certification, a binding or a revocation verifies over bytes that
/// are a key's, never a file's.
fn not_a_document(s: &Signature) -> Option<String> {
    match s.typ() {
        Some(SignatureType::Binary | SignatureType::Text) => None,
        t => {
            let named = format!("{t:?}");
            Some(
                if named.contains("Cert") && !named.contains("Revocation") {
                    "a certification of a name on a key"
                } else if named.contains("Revocation") {
                    "a revocation"
                } else if named.contains("Binding") {
                    "a binding of one key to another"
                } else if named.contains("Key") {
                    "a signature on a key"
                } else {
                    "a signature of another kind"
                }
                .to_string(),
            )
        }
    }
}

/// **A hash too weak to trust a signature by** (j2's review of #2122).
fn too_weak(s: &Signature) -> Option<&'static str> {
    use pgp::crypto::hash::HashAlgorithm as H;
    match s.hash_alg() {
        Some(H::Md5) => Some("MD5"),
        Some(H::Sha1) => Some("SHA-1"),
        Some(H::Ripemd160) => Some("RIPEMD-160"),
        _ => None,
    }
}

/// **A part of a key that may have made a signature.**
enum Part<'a> {
    Primary(&'a PublicKey),
    Sub(&'a PublicSubkey),
}

/// **The part of `key` that made `s`, and when that part was made** (j2's
/// review of #2122): the primary key, or a subkey bound for signing; and
/// where the signature names its issuer's fingerprint, that one.
fn made_by(
    key: &SignedPublicKey,
    s: &Signature,
    verifies: impl Fn(Part<'_>) -> bool,
) -> Option<Timestamp> {
    let issuers = s.issuer_fingerprint();
    let named =
        |fp: pgp::types::Fingerprint| issuers.is_empty() || issuers.iter().any(|f| **f == fp);
    if named(key.primary_key.fingerprint()) && verifies(Part::Primary(&key.primary_key)) {
        return Some(key.primary_key.created_at());
    }
    key.public_subkeys
        .iter()
        .filter(|sk| sk.signatures.iter().any(|b| b.key_flags().sign()))
        .find(|sk| named(sk.key.fingerprint()) && verifies(Part::Sub(&sk.key)))
        .map(|sk| sk.key.created_at())
}

/// **The key file given, read**, armored or binary.
fn key_file(ask: &vilago_tools::OpenPgpAsk) -> Option<Known> {
    let (name, bytes) = ask.key.as_ref()?;
    let key = SignedPublicKey::from_armor_single(Cursor::new(bytes))
        .map(|(k, _)| k)
        .or_else(|_| SignedPublicKey::from_bytes(Cursor::new(bytes)))
        .ok()?;
    Some(Known {
        key,
        who: Who::File { name: shown(name) },
    })
}

/// **What an OpenPGP signature says** (the plan's decision 10): who signed,
/// when it says, and what it's over -- or why it doesn't check out.
pub(crate) fn check(known: &[Known], ask: &vilago_tools::OpenPgpAsk) -> String {
    let given = key_file(ask);
    // A key the chats know is named as theirs, the file's copy of it aside.
    let file_key = given.filter(|g| {
        !known
            .iter()
            .any(|k| k.key.fingerprint() == g.key.fingerprint())
    });
    let mut keys: Vec<&Known> = known.iter().collect();
    keys.extend(file_key.as_ref());
    let name = shown(&ask.name);
    match &ask.signature {
        None => message(&keys, &ask.bytes, &name, None),
        Some((sig_name, sig))
            if sig
                .trim_ascii_start()
                .starts_with(b"-----BEGIN PGP MESSAGE-----") =>
        {
            message(&keys, sig, &shown(sig_name), Some((&name, &ask.bytes)))
        }
        Some((sig_name, sig)) => detached(&keys, &ask.bytes, &name, &shown(sig_name), sig),
    }
}

/// **Why a signature can't count, before any key is tried**: not over a
/// document, or made with a hash too weak to trust.
fn refused(s: &Signature, sig_name: &str, name: &str) -> Option<String> {
    if let Some(kind) = not_a_document(s) {
        return Some(format!(
            "{sig_name} isn't a signature over a document: it's {kind}, which says nothing about \
             {name}."
        ));
    }
    too_weak(s).map(|h| {
        format!("{sig_name} is made with {h}, which is too weak to trust, so it doesn't count.")
    })
}

fn detached(keys: &[&Known], content: &[u8], name: &str, sig_name: &str, sig: &[u8]) -> String {
    let parsed = if sig
        .trim_ascii_start()
        .starts_with(b"-----BEGIN PGP SIGNATURE-----")
    {
        DetachedSignature::from_armor_single(Cursor::new(sig)).map(|(s, _)| s)
    } else {
        DetachedSignature::from_bytes(Cursor::new(sig))
    };
    let Ok(sig) = parsed else {
        return format!("{sig_name} isn't an OpenPGP signature this reads.");
    };
    if let Some(why) = refused(&sig.signature, sig_name, name) {
        return why;
    }
    let found = keys.iter().find_map(|k| {
        made_by(&k.key, &sig.signature, |p| match p {
            Part::Primary(v) => sig.verify(v, content).is_ok(),
            Part::Sub(v) => sig.verify(v, content).is_ok(),
        })
        .map(|made| (k, made))
    });
    let Some((k, made)) = found else {
        return unverified(keys, &sig.signature, name, sig_name);
    };
    // **A chat message's signature isn't a file's** (j2's review of #2122,
    // 4): Delta Chat signs each message the same way, with no purpose, so
    // one taken from a chat and shown as a file's is said as what it is.
    let covers = if purpose(&sig.signature).is_none() && looks_like_mail(content) {
        format!(
            "It's {} over a mail message, not a file, and it states no purpose, so it's most \
             likely one of their chat messages: {}",
            kind(&k.who),
            describe(content, None)
        )
    } else {
        what_it_covers(&k.who, &sig.signature, name)
    };
    format!("{} {covers}", signed_with(k, &sig.signature, made))
}

/// **Whether bytes are a mail message**: a header block from the first byte
/// on, with a header a message carries.
fn looks_like_mail(b: &[u8]) -> bool {
    let Ok((headers, at)) = mailparse::parse_headers(b) else {
        return false;
    };
    at > 0
        && b.first().is_some_and(u8::is_ascii_alphabetic)
        && headers.iter().any(|h| {
            matches!(
                h.get_key().to_ascii_lowercase().as_str(),
                "content-type" | "mime-version" | "from" | "chat-version" | "message-id"
            )
        })
}

/// **Why a signature no known key verifies doesn't check out**: its key is
/// known, so the content isn't what was signed; or nobody's here.
fn unverified(keys: &[&Known], s: &Signature, name: &str, sig_name: &str) -> String {
    let issuers: Vec<String> = s
        .issuer_fingerprint()
        .iter()
        .map(|f| format!("{f:X}"))
        .collect();
    let theirs = keys
        .iter()
        .find(|k| issuers.contains(&format!("{:X}", k.key.fingerprint())));
    match theirs {
        Some(k) => format!(
            "Doesn't verify: {name} isn't what was signed, or the signature is damaged. It names \
             {}.",
            match &k.who {
                Who::Person { name, .. } => format!("a key of {name}'s"),
                Who::Contact { claims, .. } =>
                    format!("a contact's key, which calls itself \"{}\"", shown(claims)),
                Who::File { name } => format!("the key in {name}"),
            }
        ),
        None => format!(
            "{sig_name} is signed with a key none of the chats here know ({}), so I can't say \
             whose it is.",
            issuers
                .first()
                .map(|f| grouped(f))
                .unwrap_or_else(|| "it names no fingerprint".into())
        ),
    }
}

/// **A signed message, checked and described as a message** (the plan's
/// decision 10, (a)): who signed it, then From, To, Date and Subject, its
/// words and its files with their SHA-256 -- and, where a file was given
/// beside it, whether that's one of them. Read up to [`CONTENTS_MAX`].
fn message(keys: &[&Known], armored: &[u8], name: &str, file: Option<(&str, &[u8])>) -> String {
    let parsed = Message::from_armor(std::io::BufReader::new(Cursor::new(armored.to_vec())));
    let Ok((msg, _)) = parsed else {
        return format!("{name} isn't an OpenPGP message this reads.");
    };
    let msg = if msg.is_compressed() {
        match msg.decompress() {
            Ok(m) => m,
            Err(_) => return format!("{name} is a compressed message this can't read."),
        }
    } else {
        msg
    };
    if !msg.is_signed() {
        return format!("{name} is an OpenPGP message, but it isn't signed.");
    }
    let mut msg = msg;
    let mut data = Vec::new();
    let read = std::io::Read::read_to_end(
        &mut std::io::Read::take(&mut msg, CONTENTS_MAX + 1),
        &mut data,
    );
    if read.is_err() {
        return format!("{name} is a signed message whose contents can't be read.");
    }
    if data.len() as u64 > CONTENTS_MAX {
        return format!(
            "{name} holds more than a signed message may here ({CONTENTS_MAX} bytes), so it isn't \
             read."
        );
    }
    let Some(s) = (match &msg {
        Message::Signed { reader, .. } => reader.signature(0).cloned(),
        _ => None,
    }) else {
        return format!("{name} is a signed message with no signature this reads.");
    };
    if let Some(why) = refused(&s, name, name) {
        return why;
    }
    let found = keys.iter().find_map(|k| {
        made_by(&k.key, &s, |p| match p {
            Part::Primary(v) => msg.verify(v as &dyn VerifyingKey).is_ok(),
            Part::Sub(v) => msg.verify(v as &dyn VerifyingKey).is_ok(),
        })
        .map(|made| (k, made))
    });
    match found {
        Some((k, made)) => format!(
            "{} It's a signed message, checked as a message and not as a file signature: {}",
            signed_with(k, &s, made),
            describe(&data, file)
        ),
        None => unverified(keys, &s, name, name),
    }
}

/// **A signed message's inside, in words**: its headers, its words, its files.
fn describe(data: &[u8], file: Option<(&str, &[u8])>) -> String {
    let Ok(mail) = mailparse::parse_mail(data) else {
        return "its inside isn't a mail this reads.".to_string();
    };
    let header = |k: &str| {
        mail.headers
            .iter()
            .find(|h| h.get_key().eq_ignore_ascii_case(k))
            .map(|h| shown(&h.get_value()))
            .unwrap_or_else(|| "(none)".into())
    };
    let mut words = String::new();
    let mut files: Vec<(String, String)> = Vec::new();
    let mut parts = vec![&mail];
    while let Some(p) = parts.pop() {
        parts.extend(p.subparts.iter().rev());
        if !p.subparts.is_empty() {
            continue;
        }
        let d = p.get_content_disposition();
        match d.params.get("filename") {
            Some(f) => {
                let body = p.get_body_raw().unwrap_or_default();
                files.push((shown(f), sha256_of(&body)));
            }
            None if words.is_empty() && p.ctype.mimetype.starts_with("text/") => {
                words = shown(p.get_body().unwrap_or_default().trim());
            }
            None => {}
        }
    }
    let listed = if files.is_empty() {
        "no file".to_string()
    } else {
        files
            .iter()
            .map(|(n, h)| format!("{n} (SHA-256 {}…)", h.get(..16).unwrap_or("")))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let matched = match file {
        None => String::new(),
        Some((name, bytes)) => {
            let h = sha256_of(bytes);
            match files.iter().find(|(_, x)| *x == h) {
                Some((n, _)) => format!(" {name} is the file {n} in it, byte for byte."),
                None => format!(" {name} isn't any file in it."),
            }
        }
    };
    format!(
        "From {}, To {}, Date {}, Subject \"{}\", saying \"{words}\", with {listed}.{matched}",
        header("From"),
        header("To"),
        header("Date"),
        header("Subject"),
    )
}

/// `b`'s SHA-256, in hex.
fn sha256_of(b: &[u8]) -> String {
    use sha2::Digest as _;
    vilago_core::hex::encode(&sha2::Sha256::digest(b))
}

/// One line of a message's own text, its characters that aren't plain ASCII
/// named.
fn shown(s: &str) -> String {
    format!(
        "{}{}",
        vilago_core::text::one_line(s, 120),
        vilago_core::ponto::published::chars_named(s)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    /// **Three throwaway keys gpg made** (2.4.9, 10 Dec 2026), each called
    /// "Yuki <yuki@example.org>": A is Yuki's now, B his before, C nobody's
    /// here. Public halves only; the secret halves were never kept.
    const PUB_A: &str = "mDMEar5LQBYJKwYBBAHaRw8BAQdAc5g8AkihjRD8j2kF8AOmsTqXqespjCI6h8iayAJAJva0F1l1a2kgPHl1a2lAZXhhbXBsZS5vcmc+iI8EExYKADgWIQQbfIb55aaxtGarbu30ui2dnePuTwUCar5LQAIbAwULCQgHAgYVCgkICwIEFgIDAQIeAQIXgAAKCRD0ui2dnePuT2adAP9vLlpJk/AWrQro3N/9FXdxNOt/liT4tjvHUUa7KlCuRgD2ORJtPfYD+INjqD/HRadi7/CrVTvkTgr16otUQEUqCrg4BGq+S0ASCisGAQQBl1UBBQEBB0CkpCe8mKeTHAxFxdKEoyMcWRHJx3V0wGgkKmDXwxw8EAMBCAeIeAQYFgoAIBYhBBt8hvnlprG0Zqtu7fS6LZ2d4+5PBQJqvktAAhsMAAoJEPS6LZ2d4+5PGjgBAJWxgAdFLHBYCkAb/6EDjLWRnE0d8QDi6xbOanUUcg4QAQCgQS7dV/HxG5LMR7GOSem4Ry12UUHq5r6Xl3NlpFtDCg==";
    const PUB_B: &str = "mDMEar5LQBYJKwYBBAHaRw8BAQdAHsdi+DW2rrqyIMsf+VJ3hv0K7KLCOvEDMbUdoGQGeGq0F1l1a2kgPHl1a2lAZXhhbXBsZS5vcmc+iJAEExYKADgWIQQ3Klvd90+0pJtKMbAOD2xcqj6szQUCar5LQAIbAwULCQgHAgYVCgkICwIEFgIDAQIeAQIXgAAKCRAOD2xcqj6szasJAQDTb69Tc0UdjiVPPm20Qx2HRxOcvPsczE/5PU+WAq16BAEAhdKCb8ui2qkVySwss5s3PeFkDetv6B30azdC+okF7Qe4OARqvktAEgorBgEEAZdVAQUBAQdA0+laDH9gnWy6+TJqsIMfiCZ9mF3ERGzVRPakarAW3TADAQgHiHgEGBYKACAWIQQ3Klvd90+0pJtKMbAOD2xcqj6szQUCar5LQAIbDAAKCRAOD2xcqj6szWXKAQC4dp68D8DYjVh1HQi5GiAzNlC2Z5jzlHRjDfV3x3SoHwD/cWPcH1vyvRye2WdpRaM2IF/WgvaqFH9fGWKI60hBvQQ=";
    const PUB_C: &str = "mDMEar5LQBYJKwYBBAHaRw8BAQdADC3yDW3Xbe6KJMZia8FH6GPsk4tcZYsn8yqDiGg69960F1l1a2kgPHl1a2lAZXhhbXBsZS5vcmc+iJAEExYKADgWIQReDLYnD36tr+cru0SSZcm9pxTwagUCar5LQAIbAwULCQgHAgYVCgkICwIEFgIDAQIeAQIXgAAKCRCSZcm9pxTwauETAQCjbw5ryZ5D7zphvlt2l9doGtu9ZL8wb96cdvPcXx14hQEA/yrO9SoS9mroXijx2UotXUT4c10J2DiyYEz1vHv8eQe4OARqvktAEgorBgEEAZdVAQUBAQdAvVxXsVjjhsGtgJDLgu5+0H0KGVCh2bEJMjVTpeuWYkoDAQgHiHgEGBYKACAWIQReDLYnD36tr+cru0SSZcm9pxTwagUCar5LQAIbDAAKCRCSZcm9pxTwam8hAP0c2qwG5WlOVXN2brfTLHDsz6ZgULrpmaXlic2kWzWGywEAzLLLdnDtgePpwJLGNUdTeQRAdnZVgCVuK9q/LW3uVw4=";
    const FPR_A: &str = "1B7C86F9E5A6B1B466AB6EEDF4BA2D9D9DE3EE4F";
    const FPR_C: &str = "5E0CB6270F7EADAFE72BBB449265C9BDA714F06A";
    const REPORT: &[u8] = b"Q3 report\nRevenue up, costs down.\n";
    /// `gpg -u A --sig-notation purpose@vilago.dev=file --armor --detach-sign`,
    /// dated 30 Nov 2026 17:20 UTC.
    const SIG_A: &str = "-----BEGIN PGP SIGNATURE-----

iJUEABYKAD0WIQQbfIb55aaxtGarbu30ui2dnePuTwUCaw2wQB8UgAAAAAASAARw
dXJwb3NlQHZpbGFnby5kZXZmaWxlAAoJEPS6LZ2d4+5PDcoBAOCiYSC5TuFLV+1c
k9S9EkvIrVmyt1ZqwnSJ+hiicjEcAQC2e+/j2rJjd0n/r0gI2VyhkNjYXGofobcW
SEqec11oCA==
=kdLp
-----END PGP SIGNATURE-----";
    /// `gpg -u B --detach-sign`, binary, dated 12 Oct 2026 09:00 UTC.
    const SIG_B: &str = "iHUEABYKAB0WIQQ3Klvd90+0pJtKMbAOD2xcqj6szQUCasyhkAAKCRAOD2xcqj6szWNNAPwO396KHRO4jszH9GBVvPUFH3yKdNXuBFsvhxOTTaef5AD+Lggb2ZWZUsOrtC6ebrndp71Wgnl5U02VH96aLt4LbAg=";
    /// `gpg -u C --armor --detach-sign`.
    const SIG_C: &str = "-----BEGIN PGP SIGNATURE-----

iHUEABYKAB0WIQReDLYnD36tr+cru0SSZcm9pxTwagUCaw2wQAAKCRCSZcm9pxTw
aljwAQCmmvIiUmNgNFPb4sfiOhRlBZzi4gR5yvGxrQ7jEpC7HwEA60zJeH06s0iW
tl0XWW35a1GlFIDqlRvGg3N78U56sgo=
=TauZ
-----END PGP SIGNATURE-----";
    /// `gpg -u A --compress-algo none --armor --sign` of a mail From Yuki To
    /// Ok - j8, saying "Sign this", with report.md attached.
    const MAIL: &str = "-----BEGIN PGP MESSAGE-----

kA0DAAoW9LotnZ3j7k8BrQHnYghtYWlsLmVtbGsNsEBGcm9tOiBZdWtpIDx5dWtp
QGV4YW1wbGUub3JnPg0KVG86IE9rIC0gajggPGo4QGV4YW1wbGUub3JnPg0KRGF0
ZTogTW9uLCAzMCBOb3YgMjAyNiAxNzoyMDowMCAtMDgwMA0KU3ViamVjdDogU2ln
biB0aGlzDQpDaGF0LVZlcnNpb246IDEuMA0KTUlNRS1WZXJzaW9uOiAxLjANCkNv
bnRlbnQtVHlwZTogbXVsdGlwYXJ0L21peGVkOyBib3VuZGFyeT0iWFlaIg0KDQot
LVhZWg0KQ29udGVudC1UeXBlOiB0ZXh0L3BsYWluOyBjaGFyc2V0PXV0Zi04DQoN
ClNpZ24gdGhpcw0KLS1YWVoNCkNvbnRlbnQtVHlwZTogdGV4dC9tYXJrZG93bjsg
bmFtZT0icmVwb3J0Lm1kIg0KQ29udGVudC1EaXNwb3NpdGlvbjogYXR0YWNobWVu
dDsgZmlsZW5hbWU9InJlcG9ydC5tZCINCkNvbnRlbnQtVHJhbnNmZXItRW5jb2Rp
bmc6IGJhc2U2NA0KDQpVVE1nY21Wd2IzSjBDbEpsZG1WdWRXVWdkWEFzSUdOdmMz
UnpJR1J2ZDI0dUNnPT0NCi0tWFlaLS0NCoh1BAAWCgAdFiEEG3yG+eWmsbRmq27t
9LotnZ3j7k8FAmsNsEAACgkQ9LotnZ3j7k/QgwEAkBe5o3FPodc5U/fQyEf0vWLs
sPv9LNpPssKMNROjyQQA/iXvgbNMEuFl3AtNLIygSWhpAyTOsGs9PUebuoPx2SUG
=5vC+
-----END PGP MESSAGE-----";

    fn key(b64: &str) -> SignedPublicKey {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        SignedPublicKey::from_bytes(Cursor::new(bytes)).unwrap()
    }

    fn yukis() -> Vec<Known> {
        vec![
            Known {
                key: key(PUB_A),
                who: Who::Person {
                    name: "Yuki".into(),
                    current: true,
                },
            },
            Known {
                key: key(PUB_B),
                who: Who::Person {
                    name: "Yuki".into(),
                    current: false,
                },
            },
        ]
    }

    fn ask(bytes: &[u8], sig: Option<&[u8]>, key: Option<&str>) -> vilago_tools::OpenPgpAsk {
        vilago_tools::OpenPgpAsk {
            name: "report.md".into(),
            bytes: bytes.to_vec(),
            signature: sig.map(|s| ("report.md.asc".to_string(), s.to_vec())),
            key: key.map(|k| {
                (
                    "yuki.pub.gpg".to_string(),
                    base64::engine::general_purpose::STANDARD.decode(k).unwrap(),
                )
            }),
        }
    }

    /// **A Delta Chat key's signature names whose it is, and what it's
    /// over** (the plan's decision 10): Yuki's current key, dated, over the
    /// bytes, for a file; his earlier key, binary, said as earlier and
    /// "dated", its purpose not stated.
    #[test]
    fn a_known_key_is_named_with_when_it_says_and_what_it_covers() {
        let s = check(&yukis(), &ask(REPORT, Some(SIG_A.as_bytes()), None));
        let fpr: String = FPR_A
            .as_bytes()
            .chunks(4)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            s.starts_with(&format!(
                "Signed with Yuki's Delta Chat key, the one their chats use now ({fpr}), dated \
                 30 Nov 2026 at 17:20 UTC."
            )),
            "{s}"
        );
        assert!(
            s.contains("over the bytes of report.md, and it says it's for a file"),
            "{s}"
        );
        let sig_b = base64::engine::general_purpose::STANDARD
            .decode(SIG_B)
            .unwrap();
        let s = check(&yukis(), &ask(REPORT, Some(&sig_b), None));
        assert!(
            s.starts_with(
                "Signed, dated 12 Oct 2026 at 09:00 UTC, with a key Yuki's chats used before"
            ),
            "{s}"
        );
        assert!(s.contains("its purpose not stated"), "{s}");
    }

    /// **A changed file doesn't verify, and an unknown key names nobody**:
    /// C calls itself Yuki, but no chat knows it, so its name isn't taken;
    /// given as a key file, it's the file's key, its name said as its own
    /// claim, with the fingerprint to confirm.
    #[test]
    fn a_changed_file_fails_and_an_unknown_key_names_nobody() {
        let s = check(&yukis(), &ask(b"edited\n", Some(SIG_A.as_bytes()), None));
        assert!(
            s.starts_with("Doesn't verify: report.md isn't what was signed"),
            "{s}"
        );
        let s = check(&yukis(), &ask(REPORT, Some(SIG_C.as_bytes()), None));
        assert!(
            s.contains("is signed with a key none of the chats here know") && !s.contains("Yuki"),
            "{s}"
        );
        assert!(s.contains(&FPR_C[..4]), "{s}");
        let s = check(&yukis(), &ask(REPORT, Some(SIG_C.as_bytes()), Some(PUB_C)));
        assert!(
            s.starts_with("Signed with the key in yuki.pub.gpg (")
                && s.contains("which none of the chats here know, so I can't say whose it is.")
                && s.contains(
                    "It calls itself \"Yuki <yuki@example.org>\", which anyone can write."
                )
                && s.contains("confirm that fingerprint"),
            "{s}"
        );
        assert!(!s.contains("Yuki's Delta Chat key"), "{s}");
        assert!(
            s.contains("It's an OpenPGP signature over the bytes of report.md"),
            "{s}"
        );
        // A file holding a key the chats know is named as theirs.
        let s = check(&yukis(), &ask(REPORT, Some(SIG_A.as_bytes()), Some(PUB_A)));
        assert!(s.starts_with("Signed with Yuki's Delta Chat key"), "{s}");
    }

    /// **A signed message is checked and described as a message** (decision
    /// 10, (a)): who signed it, then From, To, Date, Subject, its words and
    /// its file with its SHA-256 -- never as a bare file signature. Given
    /// beside it, report.md is named as the file in it; another isn't.
    #[test]
    fn a_signed_message_is_described_as_a_message() {
        let s = check(
            &yukis(),
            &vilago_tools::OpenPgpAsk {
                name: "report.md.signed-message.asc".into(),
                bytes: MAIL.as_bytes().to_vec(),
                signature: None,
                key: None,
            },
        );
        for part in [
            "Signed with Yuki's Delta Chat key, the one their chats use now",
            "It's a signed message, checked as a message and not as a file signature:",
            "From Yuki <yuki@example.org>, To Ok - j8 <j8@example.org>, Date Mon, 30 Nov 2026 \
             17:20:00 -0800, Subject \"Sign this\", saying \"Sign this\", with report.md \
             (SHA-256 ",
        ] {
            assert!(s.contains(part), "{part:?} not in:\n{s}");
        }
        let beside = |file: &[u8]| {
            check(
                &yukis(),
                &vilago_tools::OpenPgpAsk {
                    name: "report.md".into(),
                    bytes: file.to_vec(),
                    signature: Some(("m.asc".into(), MAIL.as_bytes().to_vec())),
                    key: None,
                },
            )
        };
        assert!(beside(REPORT).ends_with("report.md is the file report.md in it, byte for byte."));
        assert!(beside(b"other").ends_with("report.md isn't any file in it."));
        // Nobody here: the message's own key named by its fingerprint.
        let s = check(
            &[],
            &vilago_tools::OpenPgpAsk {
                name: "m.asc".into(),
                bytes: MAIL.as_bytes().to_vec(),
                signature: None,
                key: None,
            },
        );
        assert!(s.contains("a key none of the chats here know"), "{s}");
    }

    /// A throwaway key from dc-core's own generator, as a device makes one.
    fn dummy() -> pgp::composed::SignedSecretKey {
        deltachat::internals_for_benches::create_dummy_keypair("yuki@example.org").unwrap()
    }

    fn as_yukis(sk: &pgp::composed::SignedSecretKey) -> Vec<Known> {
        vec![Known {
            key: sk.to_public_key(),
            who: Who::Person {
                name: "Yuki".into(),
                current: true,
            },
        }]
    }

    /// `bytes` signed by `sk` as `gpg --detach-sign --armor` does, with
    /// `hash`, and dated `at` (seconds) where given.
    fn signed(
        sk: &pgp::composed::SignedSecretKey,
        bytes: &[u8],
        hash: pgp::crypto::hash::HashAlgorithm,
        at: Option<u32>,
    ) -> Vec<u8> {
        use pgp::packet::{Subpacket, SubpacketData};
        let pw = pgp::types::Password::empty();
        let rng = crypto_box::aead::OsRng;
        match at {
            None => DetachedSignature::sign_binary_data(rng, &sk.primary_key, &pw, hash, bytes),
            Some(t) => DetachedSignature::sign_binary_data_with_subpackets(
                rng,
                &sk.primary_key,
                &pw,
                hash,
                bytes,
                pgp::composed::SubpacketConfig::UserDefined {
                    hashed: vec![
                        Subpacket::regular(SubpacketData::IssuerFingerprint(
                            sk.primary_key.fingerprint(),
                        ))
                        .unwrap(),
                        Subpacket::regular(SubpacketData::SignatureCreationTime(
                            Timestamp::from_secs(t),
                        ))
                        .unwrap(),
                    ],
                    unhashed: vec![],
                },
            ),
        }
        .unwrap()
        .to_armored_bytes(None.into())
        .unwrap()
    }

    /// **Only a document's signature counts** (j2's review of #2122, 4).
    /// Yuki's self-certification, taken from his public key, is refused as
    /// what it is. And a standalone signature of his, which rPGP checks
    /// against a file's first byte alone, "verifies" over report.md there
    /// and is refused here.
    #[test]
    fn only_a_documents_signature_counts() {
        use pgp::crypto::hash::HashAlgorithm as H;
        use pgp::packet::{Subpacket, SubpacketData};
        let yuki = key(PUB_A);
        let cert = yuki.details.users[0].signatures[0].clone();
        assert_eq!(cert.typ(), Some(SignatureType::CertPositive));
        let armored = DetachedSignature::new(cert)
            .to_armored_bytes(None.into())
            .unwrap();
        assert_eq!(
            check(&yukis(), &ask(REPORT, Some(&armored), None)),
            "report.md.asc isn't a signature over a document: it's a certification of a name on \
             a key, which says nothing about report.md."
        );
        let sk = dummy();
        let mut config = pgp::packet::SignatureConfig::v4(
            SignatureType::Standalone,
            sk.primary_key.algorithm(),
            H::Sha256,
        );
        config.hashed_subpackets = vec![
            Subpacket::regular(SubpacketData::IssuerFingerprint(
                sk.primary_key.fingerprint(),
            ))
            .unwrap(),
            Subpacket::regular(SubpacketData::SignatureCreationTime(Timestamp::now())).unwrap(),
        ];
        // rPGP signs only documents, so the standalone signature is put
        // together from its own parts as rPGP checks one: a first byte, its
        // config, its trailer, then the key's signature over that hash.
        let mut hasher = H::Sha256.new_hasher().unwrap();
        hasher.update(b"Q");
        let len = config.hash_signature_data(&mut hasher).unwrap();
        hasher.update(&config.trailer(len).unwrap());
        let hash = hasher.finalize();
        let made = pgp::types::SigningKey::sign(
            &sk.primary_key,
            &pgp::types::Password::empty(),
            H::Sha256,
            &hash,
        )
        .unwrap();
        let standalone = DetachedSignature::new(
            pgp::packet::Signature::from_config(config, [hash[0], hash[1]], made).unwrap(),
        );
        let yukis = sk.to_public_key();
        assert!(
            standalone.verify(&yukis.primary_key, REPORT).is_ok(),
            "rPGP takes it over report.md"
        );
        let armored = standalone.to_armored_bytes(None.into()).unwrap();
        assert_eq!(
            check(&as_yukis(&sk), &ask(REPORT, Some(&armored), None)),
            "report.md.asc isn't a signature over a document: it's a signature of another kind, \
             which says nothing about report.md."
        );
    }

    /// **A chat message's signature is said as a message's** (j2's review
    /// of #2122, 4): Delta Chat signs a message's inner MIME the same way a
    /// file is signed, with no purpose, so one shown as a file's is said as
    /// the message it is. A file that isn't mail stays a file.
    #[test]
    fn a_chat_messages_signature_is_said_as_a_message() {
        use pgp::crypto::hash::HashAlgorithm as H;
        let sk = dummy();
        let mime: &[u8] = b"Content-Type: text/plain; charset=utf-8\r\n\
            From: Yuki <yuki@example.org>\r\nTo: <j8@example.org>\r\n\
            Date: Mon, 30 Nov 2026 17:20:00 -0800\r\nChat-Version: 1.0\r\n\
            Subject: Message from Yuki\r\n\r\nSee you at 5\r\n";
        let s = check(
            &as_yukis(&sk),
            &ask(mime, Some(&signed(&sk, mime, H::Sha256, None)), None),
        );
        assert!(
            s.contains(
                "It's a Delta Chat key's OpenPGP signature over a mail message, not a file, and \
                 it states no purpose, so it's most likely one of their chat messages: From Yuki \
                 <yuki@example.org>, To <j8@example.org>, Date Mon, 30 Nov 2026 17:20:00 -0800, \
                 Subject \"Message from Yuki\", saying \"See you at 5\", with no file."
            ),
            "{s}"
        );
        assert!(!s.contains("bytes of"), "{s}");
        let s = check(
            &as_yukis(&sk),
            &ask(REPORT, Some(&signed(&sk, REPORT, H::Sha256, None)), None),
        );
        assert!(
            s.ends_with("over the bytes of report.md, its purpose not stated."),
            "{s}"
        );
    }

    /// **A hash too weak doesn't count, and a date before the key is said
    /// to be wrong** (j2's review of #2122, nits).
    #[test]
    fn a_weak_hash_doesnt_count_and_a_date_before_its_key_is_wrong() {
        use pgp::crypto::hash::HashAlgorithm as H;
        let sk = dummy();
        // rPGP won't make an Ed25519 signature with SHA-1, so one is named
        // so: its hash byte, which is refused before any key is tried.
        let mut sha1 = {
            use pgp::ser::Serialize as _;
            DetachedSignature::sign_binary_data(
                crypto_box::aead::OsRng,
                &sk.primary_key,
                &pgp::types::Password::empty(),
                H::Sha256,
                REPORT,
            )
            .unwrap()
            .to_bytes()
            .unwrap()
        };
        assert_eq!(
            (sha1[0], sha1[2], sha1[5]),
            (0xC2, 4, 8),
            "{:02X?}",
            &sha1[..6]
        );
        sha1[5] = 2;
        let s = check(&as_yukis(&sk), &ask(REPORT, Some(&sha1), None));
        assert_eq!(
            s,
            "report.md.asc is made with SHA-1, which is too weak to trust, so it doesn't count."
        );
        let early = signed(&sk, REPORT, H::Sha256, Some(1_000_000_000));
        let s = check(&as_yukis(&sk), &ask(REPORT, Some(&early), None));
        assert!(
            s.contains(
                "dated 9 Sep 2001 at 01:46 UTC. It's dated before its key was made, so that date \
                 is wrong."
            ),
            "{s}"
        );
    }

    /// **A contact's name is its own claim, and one carrying a person's
    /// name or address is said not to be theirs** (j2's review of #2122,
    /// 3): "Yuki <yuki@…>" on another key is never read as Yuki's.
    #[test]
    fn a_contact_named_as_a_person_is_said_not_to_be_theirs() {
        let mut reg = vilago_core::Humans::default();
        reg.add_human("yuki", "Yuki", "yuki@example.org");
        assert_eq!(
            named_after(&reg, "", "YUKI@example.org"),
            Some("Yuki".into())
        );
        assert_eq!(
            named_after(&reg, " yuki ", "mallory@example.org"),
            Some("Yuki".into())
        );
        assert_eq!(named_after(&reg, "Mallory", "mallory@example.org"), None);
        let sk = dummy();
        let known = vec![Known {
            key: sk.to_public_key(),
            who: Who::Contact {
                claims: "Yuki <yuki@example.org>".into(),
                not_of: Some("Yuki".into()),
            },
        }];
        let sig = signed(&sk, REPORT, pgp::crypto::hash::HashAlgorithm::Sha256, None);
        let s = check(&known, &ask(REPORT, Some(&sig), None));
        assert!(
            s.starts_with("Signed with a Delta Chat key a contact in the chats here uses ("),
            "{s}"
        );
        assert!(
            s.contains(
                "That contact calls itself \"Yuki <yuki@example.org>\", which anyone can write. It \
                 is not Yuki's key: Yuki's chats use another one."
            ),
            "{s}"
        );
        assert!(!s.contains("Yuki's Delta Chat key"), "{s}");
    }

    /// **A compressed message is expanded only up to the limit** (j2's
    /// review of #2122, 6): a few kilobytes that would grow past it aren't
    /// read whole.
    #[test]
    fn a_compressed_message_is_expanded_only_up_to_the_limit() {
        let sk = dummy();
        let mut b =
            pgp::composed::MessageBuilder::from_bytes("", vec![b'a'; CONTENTS_MAX as usize + 1]);
        b.compression(pgp::types::CompressionAlgorithm::ZLIB);
        b.sign(
            &sk.primary_key,
            pgp::types::Password::empty(),
            pgp::crypto::hash::HashAlgorithm::Sha256,
        );
        let armored = b
            .to_armored_string(crypto_box::aead::OsRng, None.into())
            .unwrap();
        assert!(armored.len() < 200_000, "{}", armored.len());
        let s = check(
            &as_yukis(&sk),
            &vilago_tools::OpenPgpAsk {
                name: "m.asc".into(),
                bytes: armored.into_bytes(),
                signature: None,
                key: None,
            },
        );
        assert_eq!(
            s,
            format!(
                "m.asc holds more than a signed message may here ({CONTENTS_MAX} bytes), so it \
                 isn't read."
            )
        );
    }

    /// **`person`'s Delta Chat key, as their device exports it**, read here
    /// only to sign with, the export kept outside the home and removed.
    async fn device_key(
        i: &crate::hermetic::Install,
        person: &str,
    ) -> pgp::composed::SignedSecretKey {
        let device = i.home.with_extension(format!("{person}-device"));
        std::fs::create_dir_all(&device).unwrap();
        deltachat::imex::imex(
            i.person(person),
            deltachat::imex::ImexMode::ExportSelfKeys,
            &device,
            None,
        )
        .await
        .unwrap();
        let export = std::fs::read_dir(&device)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("private-key-")
            })
            .expect("the export");
        let (key, _) = pgp::composed::SignedSecretKey::from_armor_single(
            std::fs::File::open(&export).unwrap(),
        )
        .unwrap();
        std::fs::remove_dir_all(&device).unwrap();
        key
    }

    /// **`verify_signature` on `report.md` and `sig`, as `agent`'s turns
    /// are wired**: the room read, then `tool_wiring`.
    async fn verify_as(i: &crate::hermetic::Install, agent: &str, sig: &[u8]) -> String {
        let (inst, _) = i.agent(agent);
        let conv = vilago_core::ConvId("pgp".into());
        let room = crate::rooms::InRoom::from_view(
            &i.home,
            &i.accounts,
            &i.st.registry,
            &inst,
            &conv,
            None,
        )
        .await;
        let (make, _) = crate::turn_spawned::tool_wiring(crate::turn_spawned::Wiring {
            routed: false,
            follows: &[],
            home: &i.home,
            cfg: None,
            key: &inst.key(),
            conv: &conv,
            conv_name: "Yuki",
            turn: &vilago_core::TurnId::generated("test"),
            requester: &vilago_tools::Requester::Owner,
            unattended: false,
            audience: &room.audience,
            asked_by: None,
            humans: &room.humans,
            member_of: &room.member_of,
            seat_rows: room.seat_rows.clone(),
            check_openpgp: room.check_openpgp.clone(),
            envoys_kept_out: &room.envoys_kept_out,
            others: &[],
            here: None,
            task: None,
            seated: false,
            soul: &vilago_core::soul::Soul::Default,
            activity: std::sync::Arc::new(std::sync::Mutex::new(
                vilago_core::activity::State::armed(std::time::Instant::now(), 1),
            )),
        });
        let ctx = make();
        std::fs::create_dir_all(&ctx.workspace).unwrap();
        std::fs::write(ctx.workspace.join("report.md"), REPORT).unwrap();
        std::fs::write(ctx.workspace.join("report.md.asc"), sig).unwrap();
        tokio::task::block_in_place(|| {
            vilago_tools::Registry::standard()
                .call(
                    &ctx,
                    "verify_signature",
                    &serde_json::json!({"path": "report.md"}),
                )
                .text()
                .to_string()
        })
    }

    fn sign(sk: &pgp::composed::SignedSecretKey) -> Vec<u8> {
        signed(sk, REPORT, pgp::crypto::hash::HashAlgorithm::Sha256, None)
    }

    /// **A person's own device signs; the check names them from the
    /// chats** (#2112 PR D, end to end): Yuki exports his Delta Chat key and
    /// signs report.md with it, as `gpg --detach-sign --armor` does, and
    /// `verify_signature`, wired as j1's turns are, says it's his. A key
    /// that calls itself by his address, which no chat knows, names nobody.
    #[tokio::test(flavor = "multi_thread")]
    async fn verify_signature_names_a_person_by_the_key_their_chats_use() {
        let i = crate::hermetic::Install::new("pgp-known", &[("yuki", &["j1"])]).await;
        let dm = i.one_to_one("yuki", "j1").await;
        i.says("yuki", dm, "hello").await;
        i.deliver().await;
        let addr = i
            .person("yuki")
            .get_config(crate::dc::Config::ConfiguredAddr)
            .await
            .unwrap()
            .unwrap();
        let his = device_key(&i, "yuki").await;
        let stranger = deltachat::internals_for_benches::create_dummy_keypair(&addr).unwrap();
        let s = verify_as(&i, "j1", &sign(&his)).await;
        assert!(
            s.starts_with("Signed with Yuki's Delta Chat key, the one their chats use now ("),
            "{s}"
        );
        let s = verify_as(&i, "j1", &sign(&stranger)).await;
        assert!(s.contains("a key none of the chats here know"), "{s}");
        assert!(!s.contains("Yuki"), "{s}");
    }

    /// **Another key writing from Yuki's address is said not to be his**
    /// (j2's review of #2122, 3), as j1's chats know it: a contact, whose
    /// address is its own claim.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_key_with_a_persons_address_is_said_not_to_be_theirs() {
        let mut i = crate::hermetic::Install::new("pgp-other", &[("yuki", &["j1"])]).await;
        i.add_other_key_for("yuki").await;
        let other = device_key(&i, "yuki-other").await;
        let s = verify_as(&i, "j1", &sign(&other)).await;
        assert!(
            s.starts_with("Signed with a Delta Chat key a contact in the chats here uses ("),
            "{s}"
        );
        assert!(
            s.contains("It is not Yuki's key: Yuki's chats use another one."),
            "{s}"
        );
    }

    /// **Only the asking person's agents' chats are read** (j2's review of
    /// #2122): Ann, a contact only Sam's agent has, is a contact for s1's
    /// turns and nobody j1's chats know.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_the_asking_persons_agents_chats_are_read() {
        use base64::Engine as _;
        use pgp::ser::Serialize as _;
        let i = crate::hermetic::Install::new("pgp-whose", &[("yuki", &["j1"]), ("sam", &["s1"])])
            .await;
        let ann =
            deltachat::internals_for_benches::create_dummy_keypair("ann@example.org").unwrap();
        let card = format!(
            "BEGIN:VCARD\r\nVERSION:4.0\r\nEMAIL:ann@example.org\r\nFN:Ann\r\nKEY:data:\
             application/pgp-keys;base64,{}\r\nEND:VCARD\r\n",
            base64::engine::general_purpose::STANDARD
                .encode(ann.to_public_key().to_bytes().unwrap())
        );
        deltachat::contact::import_vcard(&i.agent("s1").1, &card)
            .await
            .unwrap();
        let s = verify_as(&i, "s1", &sign(&ann)).await;
        assert!(
            s.contains("That contact calls itself \"Ann <ann@example.org>\""),
            "{s}"
        );
        let s = verify_as(&i, "j1", &sign(&ann)).await;
        assert!(
            s.contains("a key none of the chats here know") && !s.contains("Ann"),
            "{s}"
        );
    }
}
