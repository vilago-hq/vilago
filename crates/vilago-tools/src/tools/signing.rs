//! **`sign` and `verify_signature`** (#2112 PR C;
//! `docs/designs/2026-12-01-general-signing.md`, decisions 3, 4 and 7).
//!
//! - **`sign`**: a file in the agent's own folder, signed with its person's
//!   own key on their yes, on a card each time. Only their own agent, in its
//!   one-to-one with them, on a turn they're at; never an envoy, never a job.
//!   The tool reads the file, through the same resolver as `send_for_review`
//!   and with no link on the way, and hands its bytes to the harness
//!   ([`crate::SignFileRun`]), which keeps them, asks, and signs.
//! - **`verify_signature`**: an OpenSSH signature checked against the public
//!   keys of the people on this install, now and before ([`crate::KnownKey`]),
//!   and an `allowed_signers` file if one is given. It reads no private key.

use crate::{refused, Authority, FileToSign, Tool, ToolCtx};
use anyhow::{Context as _, Result};
use serde_json::{json, Value};
use vilago_core::sshsig;

/// **The most a file to sign may be** (the plan's decision 3).
pub const SIGN_MAX: u64 = 10 * 1024 * 1024;

pub(crate) fn sign_tool() -> Tool {
    Tool {
        name: "sign",
        description: "Sign a file with your person's own signing key, after they say yes on a \
             card: only in your one-to-one with them, and only for them. Give the file, in \
             your workspace, or with `shared` this room's folder, or with `share` their \
             share folder; at most 10 MB. To sign a text, write it to a file first. Your \
             person sees the file's name, size and SHA-256 and its text (or a note to open it \
             in the reviewer) and says yes or no, each time. On a yes the harness writes an \
             OpenSSH signature (`ssh-keygen -Y sign`'s, namespace `file`) beside it as \
             `<file>.sig`, and you're told, with the signature to paste where they want it. \
             Anyone checks it with `ssh-keygen -Y verify` and the `allowed_signers` line \
             Setup shows them. You never see the key. A service list is signed with \
             `sign_service_list`, not this.",
        authority: Authority::OwnerInPerson,
        read_only: false,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "The file to sign, relative to the same root you wrote it to."},
                "shared": {"type": "boolean", "description": "True if the file is in THIS ROOM'S folder, false or omitted if it is in your own workspace."},
                "share": {"type": "boolean", "description": "True if the file is in your person's share folder."}
            },
            "required": ["path"]
        }),
        handler: sign,
    }
}

/// **The file, read once**, with no link on the way and at most `max` bytes:
/// its folder, its path beneath that, its name and its bytes.
fn read_file(
    ctx: &ToolCtx,
    args: &Value,
    rel: &str,
    max: u64,
    what: &str,
) -> Result<(std::path::PathBuf, std::path::PathBuf, String, Vec<u8>)> {
    let (root, at) = crate::root_rel(ctx, args, rel)?;
    let mut file = vilago_core::atomic::open_regular_beneath(&root, &at).map_err(|e| {
        refused(format!(
            "There is no {rel} ({e}). Check `shared` and `share` name the place it is in."
        ))
    })?;
    if file.metadata()?.len() > max {
        return Err(refused(format!(
            "{rel} is more than {what} may be ({max} bytes)."
        )));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(&mut file, max + 1), &mut bytes)
        .with_context(|| format!("reading {rel}"))?;
    if bytes.len() as u64 > max {
        return Err(refused(format!(
            "{rel} is more than {what} may be ({max} bytes)."
        )));
    }
    let name = at
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel.to_string());
    Ok((root, at, name, bytes))
}

fn sign(ctx: &ToolCtx, args: &Value) -> Result<String> {
    let person = ctx.person_name(&ctx.instance.human);
    let nothing = "Nothing was signed.";
    // **Only here** (the plan's decision 7): its person's own one-to-one
    // with this agent, which `OwnerInPerson` alone doesn't say, so never a
    // group or where a visitor is; never an envoy's, nor a ring note's.
    if ctx.envoy() {
        return Err(refused(format!(
            "An envoy doesn't sign: its turns answer people who aren't its person's. {nothing}"
        )));
    }
    if ctx.reduced() {
        return Err(refused(format!(
            "A turn a ring note started doesn't sign: ask in your one-to-one with {person}. \
             {nothing}"
        )));
    }
    if !ctx.humans.is_own_one_to_one(&ctx.conv, &ctx.instance) {
        return Err(refused(format!(
            "A file is signed with {person}'s key in my one-to-one with them, where they say \
             yes: ask me there. {nothing}"
        )));
    }
    // **Their own message started this turn** (j2's review of #2120, 6): the
    // card says it was asked on their turn, so a row, a job's run or work
    // handed on doesn't ask, though `OwnerInPerson` lets a row through.
    if !ctx.their_message_here() {
        return Err(refused(format!(
            "A file is signed only when {person} asks for it in a message to me, here: this \
             turn wasn't started by one. Tell them it's ready, and they can ask. {nothing}"
        )));
    }
    let rel = args
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if rel.is_empty() {
        return Err(refused(format!("Give `path`: the file to sign. {nothing}")));
    }
    let (root, at, name, bytes) = read_file(ctx, args, rel, SIGN_MAX, "a file to sign")
        .map_err(|e| refused(format!("{e:#} {nothing}")))?;
    let flag = |k: &str| args.get(k).and_then(Value::as_bool).unwrap_or(false);
    let place = if flag("shared") {
        "this room's folder".to_string()
    } else if flag("share") {
        "your share folder".to_string()
    } else {
        format!("{}'s workspace", ctx.humans.shown(&ctx.instance.agent))
    };
    let Some(run) = ctx.sign_file.clone() else {
        return Ok("The file can't be signed from here: there is no harness to ask.".to_string());
    };
    run(
        ctx,
        &FileToSign {
            root,
            rel: at,
            name,
            place,
            bytes,
        },
    )
}

pub(crate) fn verify_signature_tool() -> Tool {
    Tool {
        name: "verify_signature",
        description: "Check a signature on a file: says whose key made it and what it's over, \
             or why it doesn't check out. It reads public keys only. An OpenSSH signature (a \
             `.sig`, as `sign` or `ssh-keygen -Y sign` writes it) is checked against the keys \
             of the people on this install, now and before, and an `allowed_signers` file you \
             give, and its namespace is said. An OpenPGP one -- a Delta Chat key's, as `gpg \
             --detach-sign` or `sq sign` writes it (`.asc` or `.sig`), or a signed message \
             (`-----BEGIN PGP MESSAGE-----`, given alone as `path`) -- is checked against the \
             keys your chats know, and against a public key file you give as `key`, which \
             only shows whose key it says it is: a name inside a key is anyone's to write. \
             Give the files in your workspace, or with `shared` this room's folder, or with \
             `share` your person's share folder.",
        authority: Authority::Anyone,
        read_only: true,
        destructive: false,
        schema: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "The file that was signed."},
                "signature": {"type": "string", "description": "Its signature file. Optional: `<path>.sig`, then `<path>.asc`; none for a signed message given as `path`."},
                "key": {"type": "string", "description": "An OpenPGP public key file to check against as well. Optional, and a convenience, not trust."},
                "allowed_signers": {"type": "string", "description": "An allowed_signers file to check against as well. Optional."},
                "shared": {"type": "boolean", "description": "True if these files are in THIS ROOM'S folder."},
                "share": {"type": "boolean", "description": "True if these files are in your person's share folder."}
            },
            "required": ["path"]
        }),
        handler: verify_signature,
    }
}

/// **Who an `allowed_signers` line says a key is**, in words (j2's review of
/// #2120, 5): the file's claim, never a person here's, since none of their
/// keys is it -- with what in the name isn't plain ASCII named (U+2800
/// looks like a space), and a warning where it's what someone here is
/// called.
fn claimed(ctx: &ToolCtx, file: &str, principals: &str) -> String {
    let said = vilago_core::text::one_line(principals, 80);
    let mut odd: Vec<String> = Vec::new();
    for c in principals.chars().filter(|c| !matches!(c, '!'..='~')) {
        let n = format!("U+{:04X}", c as u32);
        if !odd.contains(&n) && odd.len() < 5 {
            odd.push(n);
        }
    }
    let named = if odd.is_empty() {
        String::new()
    } else {
        format!(
            ", with characters that aren't plain ASCII in it ({})",
            odd.join(", ")
        )
    };
    let names: Vec<&str> = principals
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let like = ctx.humans.humans.iter().find(|h| {
        names.iter().any(|p| {
            p.eq_ignore_ascii_case(h.display.trim())
                || h.addresses.iter().any(|a| p.eq_ignore_ascii_case(a.trim()))
        })
    });
    let warning = like.map_or_else(String::new, |h| {
        format!(
            ". Careful: that's what {} is called here, and this key isn't theirs",
            vilago_core::text::one_line(&h.display, 60)
        )
    });
    format!(
        "whoever {file} names \"{said}\"{named} (that's {file}'s claim: it isn't the key of \
         anyone on this install{warning})"
    )
}

/// **The most an OpenPGP signature or signed message may be** here: a
/// message carries its file.
const OPENPGP_MAX: u64 = SIGN_MAX + 64 * 1024;

/// **Whether `b` is an armored OpenPGP signed message.**
fn openpgp_message(b: &[u8]) -> bool {
    b.trim_ascii_start()
        .starts_with(b"-----BEGIN PGP MESSAGE-----")
}

/// **Whether `b` is an OpenPGP signature or message**: armored as one, or a
/// binary packet (its first byte's high bit set), as `gpg --detach-sign`
/// writes one.
fn openpgp(b: &[u8]) -> bool {
    let t = b.trim_ascii_start();
    t.starts_with(b"-----BEGIN PGP SIGNATURE-----")
        || openpgp_message(t)
        || b.first().is_some_and(|c| c & 0x80 != 0)
}

/// **An OpenPGP signature, checked by the harness** against the keys its
/// agents know from their chats, and a `key` file if one is given.
fn check_openpgp(
    ctx: &ToolCtx,
    args: &Value,
    name: String,
    bytes: Vec<u8>,
    signature: Option<(String, Vec<u8>)>,
) -> Result<String> {
    let Some(check) = &ctx.check_openpgp else {
        return Ok(
            "An OpenPGP signature can't be checked from here: there is no harness to read \
             the keys the chats know."
                .to_string(),
        );
    };
    let key = match args
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(k) => {
            let (_, _, n, b) = read_file(ctx, args, k, 1024 * 1024, "a key file")?;
            Some((n, b))
        }
        None => None,
    };
    Ok(check(&crate::OpenPgpAsk {
        name,
        bytes,
        signature,
        key,
    }))
}

/// **Who a key is**, in words, for a verify's answer.
struct Whose {
    who: String,
    /// The line's namespaces, for a key from an `allowed_signers` file.
    namespaces: Option<Vec<String>>,
}

fn verify_signature(ctx: &ToolCtx, args: &Value) -> Result<String> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if path.is_empty() {
        return Err(refused("Give `path`: the file that was signed."));
    }
    let given = args
        .get("signature")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // **A signed message is its own signature** (#2112 PR D): given alone,
    // and as big as the file it carries.
    let (_, _, name, message) = read_file(ctx, args, path, OPENPGP_MAX, "a file to check")?;
    if given.is_none() && openpgp_message(&message) {
        return check_openpgp(ctx, args, name, message, None);
    }
    if message.len() as u64 > SIGN_MAX {
        return Err(refused(format!(
            "{path} is more than a file to check may be ({SIGN_MAX} bytes)."
        )));
    }
    // **The signature: the one named, else `<path>.sig`, then `<path>.asc`**,
    // as `ssh-keygen` and `gpg --armor` name theirs.
    let (sig_name, armored) = match given {
        Some(s) => {
            let (_, _, n, b) = read_file(ctx, args, s, OPENPGP_MAX, "a signature")?;
            (n, b)
        }
        None => match read_file(
            ctx,
            args,
            &format!("{path}.sig"),
            OPENPGP_MAX,
            "a signature",
        ) {
            Ok((_, _, n, b)) => (n, b),
            Err(first) => match read_file(
                ctx,
                args,
                &format!("{path}.asc"),
                OPENPGP_MAX,
                "a signature",
            ) {
                Ok((_, _, n, b)) => (n, b),
                Err(_) => return Err(first),
            },
        },
    };
    // **An OpenPGP signature: a Delta Chat key's** (#2112 PR D, decision 10).
    if !sshsig::is_armored(&armored) && openpgp(&armored) {
        return check_openpgp(ctx, args, name, message, Some((sig_name, armored)));
    }
    if armored.len() > sshsig::MAX {
        return Err(refused(format!(
            "{sig_name} is more than an OpenSSH signature may be ({} bytes).",
            sshsig::MAX
        )));
    }
    let read = sshsig::read(&armored).map_err(|e| {
        refused(format!(
            "{sig_name} isn't an OpenSSH signature this reads ({e:#}): only `ssh-keygen -Y sign`'s, \
             with an Ed25519 key."
        ))
    })?;
    let ns = vilago_core::text::one_line(&read.namespace, 60);
    // **Every key it could be**: the install's people's, now and before, then
    // the file's lines.
    let mut keys: Vec<([u8; 32], Whose)> = Vec::new();
    if let Some(known) = &ctx.known_keys {
        for k in known() {
            keys.push((
                k.key,
                Whose {
                    who: k.who,
                    namespaces: None,
                },
            ));
        }
    }
    if let Some(file) = args
        .get("allowed_signers")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (_, _, _, text) = read_file(ctx, args, file, 1024 * 1024, "an allowed_signers file")?;
        let file = vilago_core::text::one_line(file, 80);
        for a in sshsig::allowed_signers(&String::from_utf8_lossy(&text)) {
            keys.push((
                a.key.to_bytes(),
                Whose {
                    who: claimed(ctx, &file, &a.principals),
                    namespaces: a.namespaces,
                },
            ));
        }
    }
    let theirs: Vec<&([u8; 32], Whose)> = keys
        .iter()
        .filter(|(k, _)| *k == read.key.to_bytes())
        .collect();
    if theirs.is_empty() {
        return Ok(format!(
            "{sig_name} is signed by a key nobody here knows ({}), so it doesn't say who signed \
             {name}. It names namespace \"{ns}\".",
            sshsig::fingerprint(&read.key)
        ));
    }
    // **A key named only where it checks out** (j2's review of #2120, 4):
    // anyone can put anyone's public key in a signature.
    let Some(purpose) = sshsig::Purpose::of_namespace(&read.namespace) else {
        return Ok(format!(
            "{sig_name} is for namespace \"{ns}\", which this doesn't check: it checks \
             \"file\" and \"service-list@vilago.dev\". It claims to be by {}, which proves \
             nothing, since it isn't checked.",
            theirs[0].1.who
        ));
    };
    match sshsig::verify(&armored, purpose, &message, &[read.key]) {
        Err(_) => Ok(format!(
            "{sig_name} doesn't check out for {name}: {name} isn't what was signed, or the \
             signature is damaged. It claims to be by {}, which proves nothing, because it \
             doesn't check out.",
            theirs[0].1.who
        )),
        Ok(_) => {
            let allowed: Vec<&&([u8; 32], Whose)> = theirs
                .iter()
                .filter(|(_, w)| {
                    w.namespaces
                        .as_ref()
                        .is_none_or(|n| n.iter().any(|x| x == &read.namespace))
                })
                .collect();
            let what = match purpose {
                sshsig::Purpose::File => "a file".to_string(),
                sshsig::Purpose::ServiceList => "vilago's service list, not a file".to_string(),
            };
            match allowed.first() {
                Some((_, w)) => Ok(format!(
                    "{name} is signed by {}, and it checks out: the signature is for {what} \
                     (namespace \"{ns}\").",
                    w.who
                )),
                // **What the line says, not what ssh-keygen would do**
                // (j2's review of #2120): its namespaces are a pattern list
                // there, and `*` is matched here as written.
                None => Ok(format!(
                    "{sig_name} checks out for {name}, by {}, but that line doesn't list \
                     namespace \"{ns}\"{}, so it isn't taken as allowing it.",
                    theirs[0].1.who,
                    if theirs[0]
                        .1
                        .namespaces
                        .as_ref()
                        .is_some_and(|n| n.iter().any(|x| x.contains(['*', '?'])))
                    {
                        " (it has a pattern, which this doesn't match)"
                    } else {
                        ""
                    }
                )),
            }
        }
    }
}

#[cfg(test)]
mod openpgp {
    use crate::{OpenPgpAsk, Registry, Requester, ToolCtx};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// **What `verify_signature` hands the harness**, and the harness's
    /// answer, through a stand-in that records each ask.
    fn with_hook(files: &[(&str, &[u8])]) -> (ToolCtx, Arc<Mutex<Vec<OpenPgpAsk>>>) {
        let root = vilago_core::test_support::scratch("vilagopgp");
        let mut ctx = ToolCtx::for_test(&root, "j1", "dm", Requester::Owner);
        let asks = Arc::new(Mutex::new(Vec::new()));
        let seen = asks.clone();
        ctx.check_openpgp = Some(Arc::new(move |a: &OpenPgpAsk| {
            seen.lock().unwrap().push(a.clone());
            "checked by the harness".to_string()
        }));
        std::fs::create_dir_all(&ctx.workspace).unwrap();
        for (name, bytes) in files {
            std::fs::write(ctx.workspace.join(name), bytes).unwrap();
        }
        (ctx, asks)
    }

    fn verify(ctx: &ToolCtx, args: serde_json::Value) -> String {
        Registry::standard()
            .call(ctx, "verify_signature", &args)
            .text()
            .to_string()
    }

    const ASC: &[u8] =
        b"-----BEGIN PGP SIGNATURE-----\n\nwnUEABYKAB0WIQ\n-----END PGP SIGNATURE-----\n";
    const MESSAGE: &[u8] = b"-----BEGIN PGP MESSAGE-----\n\nxA0DAAoW\n-----END PGP MESSAGE-----\n";

    /// **An OpenPGP signature goes to the harness** (#2112 PR D): found as
    /// `<file>.asc` when there's no `.sig`, or a binary one named; a signed
    /// message given alone, as itself; a key file given beside, read; and
    /// an OpenSSH signature stays here.
    #[test]
    fn an_openpgp_signature_is_checked_by_the_harness() {
        let (ctx, asks) = with_hook(&[
            ("report.md", b"Q3"),
            ("report.md.asc", ASC),
            ("bin.sig", &[0x88, 0x75, 0x04, 0x00]),
            ("msg.asc", MESSAGE),
            ("yuki.asc", b"a key"),
        ]);
        assert_eq!(
            verify(&ctx, json!({"path": "report.md"})),
            "checked by the harness"
        );
        verify(
            &ctx,
            json!({"path": "report.md", "signature": "bin.sig", "key": "yuki.asc"}),
        );
        verify(&ctx, json!({"path": "msg.asc"}));
        let asks = asks.lock().unwrap();
        let said: Vec<_> = asks
            .iter()
            .map(|a| {
                (
                    a.name.as_str(),
                    a.bytes.as_slice(),
                    a.signature.as_ref().map(|(n, _)| n.as_str()),
                    a.key.as_ref().map(|(n, b)| (n.as_str(), b.as_slice())),
                )
            })
            .collect();
        assert_eq!(
            said,
            vec![
                ("report.md", &b"Q3"[..], Some("report.md.asc"), None),
                (
                    "report.md",
                    &b"Q3"[..],
                    Some("bin.sig"),
                    Some(("yuki.asc", &b"a key"[..]))
                ),
                ("msg.asc", MESSAGE, None, None),
            ]
        );
    }

    /// **Without the harness, an OpenPGP signature is said not to be
    /// checkable here**, never read as an OpenSSH one; a key file that
    /// isn't there is refused, not left out; and a file to check that's
    /// over the limit is refused even with its signature beside it.
    #[test]
    fn without_the_harness_or_its_key_file_nothing_is_said_to_verify() {
        let (mut ctx, asks) = with_hook(&[("report.md", b"Q3"), ("report.md.asc", ASC)]);
        let o = Registry::standard().call(
            &ctx,
            "verify_signature",
            &json!({"path": "report.md", "key": "nobody.asc"}),
        );
        assert!(o.text().contains("There is no nobody.asc"), "{}", o.text());
        assert!(asks.lock().unwrap().is_empty());
        ctx.check_openpgp = None;
        assert!(verify(&ctx, json!({"path": "report.md"}))
            .starts_with("An OpenPGP signature can't be checked from here"),);
        let big = vec![b'x'; super::SIGN_MAX as usize + 1];
        std::fs::write(ctx.workspace.join("big.bin"), &big).unwrap();
        std::fs::write(ctx.workspace.join("big.bin.asc"), ASC).unwrap();
        let s = verify(&ctx, json!({"path": "big.bin"}));
        assert!(s.contains("is more than a file to check may be"), "{s}");
    }
}
