//! **Each person's signing key, held by the harness** (#2074; #2112 PR B;
//! `docs/designs/2026-12-01-general-signing.md`, decisions 1, 5 and 6): an
//! Ed25519 pair each person makes in Setup, whose private half no agent ever
//! sees. **The operator's is the install's**, the one `published::KEYS`
//! pins, and signing vilago's service list is one use of it (PR 3 of #2074).
//!
//! - **Where:** `$VILAGO_HOME/signing/people/<human>/`, 0700, beside
//!   `handoffs/` and `catalog/` at the home's top, which no turn is granted.
//!   `<human>` is the person's id ([`HumanId`]), checked to be a plain path
//!   segment ([`key_folder`]), never a display name. The `key` is its 32-byte
//!   seed in base64, 0600, written whole and hard-linked into place as
//!   `handoffs/identity` is, so it's never seen half-written and the first
//!   maker wins. `public` (its public half, 64 hex digits), `made.json` and
//!   `retired.jsonl` (each public half forgotten, and when) sit beside it.
//! - **The service list's own state** stays in `signing/service-list/`
//!   ([`folder`]): its ledger `signed.jsonl`, `last/`, `always.json` and
//!   `asked/`. **The operator's key was kept there until PR B**, and
//!   [`move_the_operators_key`] moves it, once, at start, by hard link,
//!   never reading the seed.
//! - **Not encrypted at rest**, as connection keys and the handoff identity
//!   aren't: the harness signs with nobody there to unlock it.
//! - **Never `handoffs/identity`**, which signs every update the harness
//!   posts to a card (#1065). A key here signs only OpenSSH signatures for a
//!   closed purpose ([`sign_as`]; #2112 PR A).
//! - **Setup's messages** (`signing.make` and `signing.forget`, from each
//!   person's own seat card, for their own key; `signing.ask_again`, the
//!   operator's; answered `signing.result`; [`on_seat_updates`]) and the
//!   `signing` seat fact ([`facts`]), on each person's seat cards, their own
//!   key only. Neither ever carries the private half: only the public one.

use crate::state::State;
use anyhow::{Context as _, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use vilago_core::{AgentId, HumanId};
use vilago_home::here::Here;
use zeroize::Zeroizing;

/// `$VILAGO_HOME/signing/`, the harness's signing keys.
const FOLDER: &str = "signing";
/// Within it, the service list's own state: its ledger, `last/`,
/// `always.json` and `asked/`.
const SERVICE_LIST: &str = "service-list";
/// Within it, each person's key, in a folder of their id (#2112 PR B).
const PEOPLE: &str = "people";
/// The private half: its seed, in base64.
const KEY: &str = "key";
/// **What a new key is written as before it's linked into place**:
/// `key.new-<hex>`. Swept by [`make`] and [`forget`], so none outlives them.
const TEMP: &str = "key.new-";
/// **The public half**, 64 hex digits and a newline: what [`facts`] show,
/// so a card's refresh never decodes the seed (j2's review of #2089, 4).
const PUBLIC: &str = "public";
/// Who made it, and when ([`Made`]).
const MADE: &str = "made.json";
/// **Each public half forgotten, and when** (#2112, decision 1): signatures
/// a forgotten key made stay valid wherever its public half is trusted.
const RETIRED: &str = "retired.jsonl";
/// **Each signing, a line**: the service list's in its folder (PR 3 of
/// #2074), a person's own in theirs (PR C of #2112).
const SIGNED: &str = "signed.jsonl";
/// **The agents with Always allow** (PR 3 adds them), as a JSON list of ids.
/// **Read and written only under its file lock** ([`always_locked`]; j2's
/// review of #2089, 3): [`ask_again`] and [`forget`] here, and **PR 3's
/// adder, which must take the same lock**, since it may run in another
/// process than the one that takes an agent off.
const ALWAYS: &str = "always.json";

/// **The service list's folder**, `$VILAGO_HOME/signing/service-list/`: its
/// ledger, `last/`, `always.json` and `asked/`. No key since PR B.
pub(crate) fn folder(home: &Path) -> PathBuf {
    home.join(FOLDER).join(SERVICE_LIST)
}

/// **Whether `id` may name a folder** (#2112, decision 6): 1 to 64
/// characters, letters, digits, `-` and `_`, starting with a letter or a
/// digit. So never `.`, `..`, a `/` or a NUL, whatever the registry holds.
fn path_safe(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(char::is_alphanumeric)
        && id.chars().count() <= 64
        && chars.all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

/// **A person's key folder**, `$VILAGO_HOME/signing/people/<human>/`, where
/// their id is [`path_safe`].
pub(crate) fn key_folder(home: &Path, human: &HumanId) -> Result<PathBuf> {
    anyhow::ensure!(
        path_safe(&human.0),
        "{:?} isn't an id a key's folder can be named by",
        vilago_core::text::one_line(&human.0, 40)
    );
    Ok(home.join(FOLDER).join(PEOPLE).join(&human.0))
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// **The private half, held here and nowhere else.** No `Display`, and a
/// `Debug` that names it and nothing more, so no log line or error can carry
/// it by accident. `ed25519_dalek` zeroizes it when it's dropped.
struct Private(ed25519_dalek::SigningKey);

impl std::fmt::Debug for Private {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[a person's signing key]")
    }
}

impl Private {
    /// Its public half, as 64 lowercase hex digits.
    fn public(&self) -> String {
        vilago_core::hex::encode(self.0.verifying_key().as_bytes())
    }
}

/// What `made.json` says.
#[derive(Debug, Serialize, Deserialize)]
struct Made {
    by: String,
    at: u64,
}

/// **A line of `signed.jsonl`**, as far as the facts read it: PR 3 writes
/// it with the rest (its sha256, the agent, by card or Always allow).
#[derive(Debug, Deserialize)]
struct Signed {
    serial: u64,
    at: u64,
}

/// **This module's state, the install's** (`Install::of`): one make, forget,
/// ask-again or move at a time, so a forget can't remove a key a make is
/// writing.
#[derive(Default)]
struct SigningState {
    one: std::sync::Mutex<()>,
}

fn one_at_a_time(home: &Path) -> std::sync::MutexGuard<'static, ()> {
    vilago_core::install::Install::of(home)
        .get::<SigningState>()
        .one
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **Not through a link** (j2's review of #2089): no turn can write here,
/// so this is defence in depth, as the key itself is opened with
/// `O_NOFOLLOW`.
fn not_a_link(p: &Path) -> Result<()> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.file_type().is_symlink() => anyhow::bail!(
            "{} is a link, and a signing key isn't kept through one",
            p.display()
        ),
        _ => Ok(()),
    }
}

/// **Each of `dirs`, 0700**, made where it isn't, and none a link.
fn private(dirs: &[PathBuf]) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    for d in dirs {
        not_a_link(d)?;
        std::fs::create_dir_all(d).with_context(|| format!("create {}", d.display()))?;
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("set the mode of {}", d.display()))?;
    }
    Ok(())
}

/// **`signing/` and `signing/service-list/`, each 0700**, made where they
/// aren't, and neither a link.
fn private_dirs(home: &Path) -> Result<PathBuf> {
    let dir = folder(home);
    private(&[home.join(FOLDER), dir.clone()])?;
    Ok(dir)
}

/// **`signing/`, `signing/people/` and the person's folder, each 0700**,
/// made where they aren't, and none a link.
fn person_dirs(home: &Path, human: &HumanId) -> Result<PathBuf> {
    let dir = key_folder(home, human)?;
    private(&[
        home.join(FOLDER),
        home.join(FOLDER).join(PEOPLE),
        dir.clone(),
    ])?;
    Ok(dir)
}

/// **The service list's folder, where neither it nor `signing/` is a link.**
fn checked_dir(home: &Path) -> Result<PathBuf> {
    not_a_link(&home.join(FOLDER))?;
    let dir = folder(home);
    not_a_link(&dir)?;
    Ok(dir)
}

/// **A person's key folder, where none on its way is a link.**
fn checked_key_dir(home: &Path, human: &HumanId) -> Result<PathBuf> {
    let dir = key_folder(home, human)?;
    for d in [
        home.join(FOLDER),
        home.join(FOLDER).join(PEOPLE),
        dir.clone(),
    ] {
        not_a_link(&d)?;
    }
    Ok(dir)
}

/// **Whether there's a key**, by its file, decoding nothing.
fn has_key(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir.join(KEY)).is_ok()
}

/// **The private half, read**, with no link followed: `None` where there's
/// none, an error where it won't decode. Only [`make`], [`forget`] and
/// [`sign`] read it.
fn read_private(dir: &Path) -> Result<Option<Private>> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = dir.join(KEY);
    let mut f = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let mut text = Zeroizing::new(String::new());
    f.read_to_string(&mut text)
        .with_context(|| format!("read {}", path.display()))?;
    let decoded = Zeroizing::new(b64().decode(text.trim()).unwrap_or_default());
    let Some(seed) = <[u8; 32]>::try_from(decoded.as_slice())
        .ok()
        .map(Zeroizing::new)
    else {
        anyhow::bail!("{} isn't a signing key", path.display());
    };
    Ok(Some(Private(ed25519_dalek::SigningKey::from_bytes(&seed))))
}

/// **What `public` says**, where it's 64 hex digits.
fn public_file(dir: &Path) -> Option<String> {
    let s = std::fs::read_to_string(dir.join(PUBLIC)).ok()?;
    let s = s.trim().to_ascii_lowercase();
    (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).then_some(s)
}

/// **The public half of `human`'s key**, as `public` has it, never by
/// decoding the seed: `None` where there's no key, or no `public` to say it.
/// The signer reads the operator's, to tell whether the build pins it.
pub(crate) fn public(home: &Path, human: &HumanId) -> Option<String> {
    let dir = key_folder(home, human).ok()?;
    if has_key(&dir) {
        public_file(&dir)
    } else {
        None
    }
}

/// **Whether the build running pins `public`** (`published::KEYS`), as an
/// OpenSSH signer (#2112 PR A): until it does, no harness takes what this
/// key signs, and the tool refuses to sign.
pub(crate) fn pinned(public: &str) -> bool {
    vilago_core::ponto::published::is_pinned(public, vilago_core::ponto::published::Form::SshSig)
}

fn remove_if_there(p: &Path) -> Result<()> {
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("remove {}", p.display())),
    }
}

/// **Every `key.new-*` beside the key, removed** (j2's review of #2089, 1):
/// one a crash left between writing it and linking it, half a seed, or
/// between linking it and removing it -- a second link to a key that Forget
/// would otherwise leave behind.
fn sweep_temps(dir: &Path) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with(TEMP) {
            remove_if_there(&e.path())?;
        }
    }
    Ok(())
}

/// **`always.json`'s file lock**, held across a read and its write.
fn always_locked(dir: &Path) -> Result<vilago_core::atomic::Locked> {
    vilago_core::atomic::Locked::take(&dir.join(ALWAYS))
}

/// **Nobody on Always allow**: `always.json` removed, under its lock.
fn clear_always(dir: &Path) -> Result<()> {
    let _held = always_locked(dir)?;
    remove_if_there(&dir.join(ALWAYS))
}

/// `public`, written as the key's.
fn write_public(dir: &Path, public: &str) -> Result<()> {
    vilago_core::atomic::replace(
        &dir.join(PUBLIC),
        format!("{public}\n").as_bytes(),
        Some(0o600),
    )
}

/// **What Make did.**
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Make {
    /// Made now, with this public half.
    Made(String),
    /// There was one already, with this public half.
    There(String),
}

/// **Make `by`'s pair, if they have none** (`signing.make`, from their own
/// seat card): the seed from the kernel, written whole to a file of its own
/// and hard-linked into place, so the first maker wins and nobody reads half
/// a key. Then its public half and who made it beside it.
///
/// - **No temp outlives it**: a stray one goes first, and this one goes
///   whether its write or its link worked or not.
/// - **The operator's new key starts with nobody on the service list's
///   Always allow** (j2's review of #2089, 2): a list that a Forget which
///   crashed left beside no key goes before the new key is linked.
/// - **A key already there** is answered with its public half, and its
///   `public` is written again where a crash left it missing.
/// - **Made is Made** (j2's nit): once the key is linked, a `public` or
///   `made.json` that couldn't be written is logged, not said as a failure.
pub(crate) fn make(home: &Path, by: &HumanId, operator: bool, now: u64) -> Result<Make> {
    let _one = one_at_a_time(home);
    let dir = person_dirs(home, by)?;
    sweep_temps(&dir)?;
    if has_key(&dir) {
        let k = read_private(&dir)?
            .context("there's a signing key that can't be read: forget it first")?;
        let public = k.public();
        if public_file(&dir).as_deref() != Some(public.as_str()) {
            write_public(&dir, &public)?;
        }
        return Ok(Make::There(public));
    }
    if operator {
        clear_always(&private_dirs(home)?)?;
    }
    let path = dir.join(KEY);
    let tmp = dir.join(format!("{TEMP}{}", vilago_core::hex::random(8)?));
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut seed[..]).context("randomness for the signing key")?;
    let key = Private(ed25519_dalek::SigningKey::from_bytes(&seed));
    let text = Zeroizing::new(b64().encode(&seed[..]));
    drop(seed);
    if let Err(e) = crate::handoff::create_private(&tmp, text.as_bytes()) {
        // **Half a seed is never left** (j2's review of #2089, 1).
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("create {}", tmp.display()));
    }
    drop(text);
    let linked = std::fs::hard_link(&tmp, &path);
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => {}
        // Made by somebody else in between: theirs is the one.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let there = read_private(&dir)?.context("a signing key that can't be read")?;
            return Ok(Make::There(there.public()));
        }
        Err(e) => return Err(e).with_context(|| format!("create {}", path.display())),
    }
    let public = key.public();
    if let Err(e) = write_public(&dir, &public) {
        eprintln!("vilago: a signing key was made, but its public half wasn't written: {e:#}");
    }
    let made = Made {
        by: by.0.clone(),
        at: now,
    };
    if let Err(e) = serde_json::to_vec(&made)
        .map_err(anyhow::Error::from)
        .and_then(|b| vilago_core::atomic::replace(&dir.join(MADE), &b, Some(0o600)))
    {
        eprintln!("vilago: a signing key was made, but not who made it: {e:#}");
    }
    Ok(Make::Made(public))
}

/// **What Forget did.**
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Forgot {
    /// The private half is gone, and its Always allows with it.
    Gone,
    /// **The key wouldn't decode**, and it's gone all the same (j2's review
    /// of #2089, 5): a corrupt key can't sign, and mustn't block Make.
    GoneUnreadable,
    /// The key there isn't the one named: a stale page's.
    NotThisKey,
    /// There's no key.
    NoKey,
}

/// **Forget `human`'s key** (`signing.forget`, from their own seat card).
/// `public` names the key the page showed: its 64 hex digits, or `None`
/// where the facts showed none (a key whose `public` is missing or
/// unreadable), so a stale page can't forget a newer key. A key that won't
/// decode is told by its `public` file, and forgotten all the same.
///
/// **For the operator, the service list's Always allows first** (j2's review
/// of #2089, 2), under their lock, so a crash can't leave a list for a new
/// key to inherit. **Its public half goes into `retired.jsonl`** (#2112,
/// decision 1), with when, before the key goes. Then the temps, so no second
/// link to the key outlives it, then the key, then its public half and who
/// made it. **The service list's ledger and last list stay**, so a key made
/// after can't sign a serial this one already signed.
pub(crate) fn forget(
    home: &Path,
    human: &HumanId,
    operator: bool,
    public: Option<&str>,
) -> Result<Forgot> {
    let _one = one_at_a_time(home);
    let dir = checked_key_dir(home, human)?;
    if !has_key(&dir) {
        sweep_temps(&dir)?;
        return Ok(Forgot::NoKey);
    }
    let named = public.map(|p| p.trim().to_ascii_lowercase());
    let shown = public_file(&dir);
    if named != shown {
        return Ok(Forgot::NotThisKey);
    }
    let unreadable = match read_private(&dir) {
        // **The key's own word over its `public` file's**: one that decodes
        // is forgotten only by its own public half.
        Ok(Some(k)) => {
            if named.as_ref().is_some_and(|n| *n != k.public()) {
                return Ok(Forgot::NotThisKey);
            }
            false
        }
        Ok(None) => false,
        Err(_) => true,
    };
    if operator {
        clear_always(&private_dirs(home)?)?;
    }
    if let Some(p) = &shown {
        retire(&dir, p, vilago_core::now())?;
    }
    sweep_temps(&dir)?;
    remove_if_there(&dir.join(KEY))?;
    for f in [PUBLIC, MADE] {
        remove_if_there(&dir.join(f))?;
    }
    Ok(if unreadable {
        Forgot::GoneUnreadable
    } else {
        Forgot::Gone
    })
}

/// **A forgotten public half, recorded** in `retired.jsonl`, appended.
fn retire(dir: &Path, public: &str, at: u64) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let line = serde_json::json!({"public": public, "at": at});
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(RETIRED))
        .context("the record of keys forgotten")?;
    writeln!(f, "{line}")?;
    Ok(())
}

/// **The agents with Always allow**, as `always.json` lists them; none where
/// it's missing. One that can't be read lists none, so it allows nobody.
fn always(dir: &Path) -> Vec<String> {
    match std::fs::read(dir.join(ALWAYS)) {
        Ok(b) => serde_json::from_slice(&b).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// **Take back one agent's Always allow** (`signing.ask_again`): `true`
/// where it had one. Read and written under `always.json`'s file lock.
pub(crate) fn ask_again(home: &Path, agent: &AgentId) -> Result<bool> {
    let _one = one_at_a_time(home);
    let dir = checked_dir(home)?;
    if !dir.is_dir() {
        return Ok(false);
    }
    let held = always_locked(&dir)?;
    let mut list = always(&dir);
    let before = list.len();
    list.retain(|a| *a != agent.0);
    if list.len() == before {
        return Ok(false);
    }
    held.replace(&serde_json::to_vec(&list)?, Some(0o600))?;
    Ok(true)
}

/// **The last list this install signed**: the last line of `signed.jsonl`
/// that reads, as `(serial, at)`.
fn last(dir: &Path) -> Option<(u64, u64)> {
    let text = std::fs::read_to_string(dir.join(SIGNED)).ok()?;
    text.lines()
        .rev()
        .find_map(|l| serde_json::from_str::<Signed>(l).ok())
        .map(|s| (s.serial, s.at))
}

/// **How many signings `signed.jsonl` in `dir` records**: its lines that
/// read as a record.
fn signed_count(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join(SIGNED))
        .map(|t| {
            t.lines()
                .filter(|l| {
                    serde_json::from_str::<serde_json::Value>(l).is_ok_and(|v| v.is_object())
                })
                .count()
        })
        .unwrap_or(0)
}

/// **The principal an `allowed_signers` line names**: the person's own
/// address as vilago knows it, where it's one word, else their id.
fn principal(st: &State, human: &HumanId) -> String {
    st.registry
        .humans
        .iter()
        .find(|h| &h.id == human)
        .and_then(|h| h.addresses.first())
        .filter(|a| {
            !a.is_empty()
                && a.chars()
                    .all(|c| c.is_ascii_graphic() && !"\",*?!".contains(c))
        })
        .cloned()
        .unwrap_or_else(|| human.0.clone())
}

/// **The `signing` seat fact** (#2112 PR B, decision 5), on each person's
/// seat cards, their own key only: `null` while they have none, else its
/// public half as `public` says it (`null` where that's missing or
/// unreadable); the two lines Setup offers to copy, `ssh` and
/// `allowed_signers`; when it was made; how many things it has signed; and,
/// **on the operator's alone**, the service list's part, as #2074 has it:
/// `pinned`, whether this build pins the key, `last`, the last serial it
/// signed, and `always`, the agents with Always allow. **Never
/// the private half, and the seed isn't decoded for it** (j2's review of
/// #2089, 4).
pub(crate) fn facts(home: &Path, st: &State, human: &HumanId) -> serde_json::Value {
    let name = st
        .registry
        .humans
        .iter()
        .find(|h| &h.id == human)
        .map_or_else(|| human.0.clone(), |h| h.display.clone());
    key_facts(
        home,
        human,
        st.registry.is_operator(human),
        &name,
        &principal(st, human),
    )
}

/// **The comment on the `ssh` line** (j2's item on #2117, from #2118):
/// "<name>'s vilago key", the display name made one line, without a control
/// or bidi character or any other that draws as nothing. Setup's page
/// refuses a line with one, since it's pasted into somebody's own files,
/// where a line break would make a second entry. "vilago key" where the
/// name is nothing else.
fn key_comment(name: &str) -> String {
    let seen: String = name
        .chars()
        .filter(|c| !vilago_core::bug_reports::invisible(*c))
        .collect();
    match vilago_core::text::one_line(&seen, 64) {
        n if n.is_empty() => "vilago key".into(),
        n => format!("{n}'s vilago key"),
    }
}

/// [`facts`], for `human` called `name`, whose `allowed_signers` line names
/// `principal`.
pub(crate) fn key_facts(
    home: &Path,
    human: &HumanId,
    operator: bool,
    name: &str,
    principal: &str,
) -> serde_json::Value {
    let Ok(dir) = key_folder(home, human) else {
        return serde_json::Value::Null;
    };
    if !has_key(&dir) {
        return serde_json::Value::Null;
    }
    let public = public_file(&dir);
    let line = public
        .as_deref()
        .and_then(|p| vilago_core::ponto::published::key_from_hex(p).ok())
        .map(|k| vilago_core::sshsig::public_line(&k));
    let made_at = std::fs::read(dir.join(MADE))
        .ok()
        .and_then(|b| serde_json::from_slice::<Made>(&b).ok())
        .map(|m| m.at);
    let list = folder(home);
    let mut f = serde_json::json!({
        "public": public,
        "ssh": line.as_ref().map(|l| format!("{l} {}", key_comment(name))),
        "allowed_signers": line
            .as_ref()
            .map(|l| format!("{principal} namespaces=\"file\" {l}")),
        "made_at": made_at,
        "signed": signed_count(&dir) + if operator { signed_count(&list) } else { 0 },
    });
    // **The service list's part, as #2074 has it**: flat, so Setup's page
    // reads it as it does today until j5's page for everyone lands.
    if operator {
        f["pinned"] = serde_json::json!(public.as_deref().is_some_and(pinned));
        f["last"] = serde_json::json!(
            last(&list).map(|(serial, at)| serde_json::json!({"serial": serial, "at": at}))
        );
        f["always"] = serde_json::json!(always(&list));
    }
    f
}

/// **What moving the operator's key did** (#2112 PR B, decision 6).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Move {
    /// There was nothing in `service-list/` to move.
    Nothing,
    /// Moved: the same file, now in the operator's folder alone.
    Moved,
    /// **Two keys that aren't the same file**: one in `service-list/`, another
    /// in the operator's folder. Nothing was changed.
    Differ,
}

/// **The operator's key, moved from `service-list/` to their own folder**
/// (#2112 PR B, decision 6), once, at start, under the signing lock. `key`,
/// `public` and `made.json` are hard-linked into `people/<operator>/` (a link
/// fails where one is there, so the first wins), checked to be **the same
/// file** by device and inode, and only then removed from `service-list/`.
/// **The seed is never opened, read or rewritten on the way.** A move that
/// stopped halfway finishes here, the next time. Where the operator's folder
/// holds another key, nothing changes, and it's said ([`Move::Differ`]).
pub(crate) fn move_the_operators_key(home: &Path, operator: &HumanId) -> Result<Move> {
    use std::os::unix::fs::MetadataExt as _;
    let _one = one_at_a_time(home);
    let old = checked_dir(home)?;
    let same_file = |a: &Path, b: &Path| -> Result<bool> {
        let (ma, mb) = (std::fs::symlink_metadata(a)?, std::fs::symlink_metadata(b)?);
        Ok(ma.file_type().is_file() && ma.dev() == mb.dev() && ma.ino() == mb.ino())
    };
    if !has_key(&old) {
        return Ok(Move::Nothing);
    }
    not_a_link(&old.join(KEY))?;
    let new = person_dirs(home, operator)?;
    match std::fs::hard_link(old.join(KEY), new.join(KEY)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e).context("link the operator's signing key into their folder"),
    }
    if !same_file(&old.join(KEY), &new.join(KEY))? {
        return Ok(Move::Differ);
    }
    // **What's beside the key follows it**: linked where the new folder has
    // none, and the old copy dropped either way, since the key decides.
    for f in [PUBLIC, MADE] {
        if std::fs::symlink_metadata(old.join(f)).is_err() {
            continue;
        }
        match std::fs::hard_link(old.join(f), new.join(f)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("link {f} beside the moved key")),
        }
        remove_if_there(&old.join(f))?;
    }
    sweep_temps(&old)?;
    remove_if_there(&old.join(KEY))?;
    Ok(Move::Moved)
}

/// **The operator's key moved, at boot** ([`move_the_operators_key`]): a
/// line in the log, and where two keys differ, a line in the operator's
/// one-to-one with their first agent, once a boot, with nothing changed.
pub(crate) async fn move_at_boot(at: Here<'_>) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let Some(operator) = st.registry.operator().cloned() else {
        return;
    };
    match move_the_operators_key(home, &operator) {
        Ok(Move::Nothing) => {}
        Ok(Move::Moved) => println!(
            "vilago: moved the install's signing key into {}'s folder; its public half is the same",
            operator.0
        ),
        Ok(Move::Differ) => {
            eprintln!(
                "vilago: two signing keys for {}: one in signing/service-list, another in their \
                 folder; neither was moved",
                operator.0
            );
            let Some(first) = st.registry.first_agent_of(&operator) else {
                return;
            };
            let Some(ctx) = accounts.get(&first.account) else {
                return;
            };
            let text = "There are two signing keys on this install: the one the service list \
                        was signed with, in its old place, and another in your own. I left both \
                        as they are, so nothing was signed or lost. Tell whoever builds vilago, \
                        so they can say which to keep.";
            if let Err(e) =
                crate::questions::post_question(ctx, &st.registry, &first.key(), text).await
            {
                eprintln!("vilago: the operator wasn't told about the two signing keys: {e:#}");
            }
        }
        Err(e) => eprintln!("vilago: the install's signing key wasn't moved: {e:#}"),
    }
}

// ---------------------------------------------------------------------------
// Signing a list (PR 3)
// ---------------------------------------------------------------------------

/// **Where a list asked for waits until it's settled**: its bytes, under
/// their SHA-256, so a yes signs exactly what the card showed.
const ASKED: &str = "asked";
/// **The last list this key signed**, and its signature: a floor for the
/// next serial and a list the next is held to, before it's published.
const LAST: &str = "last";
/// How long a list asked for and never answered is kept.
const ASKED_KEPT: u64 = 7 * 24 * 3600;
/// How long the live list's fetch may take, from a tool call.
const LIVE_WITHIN: std::time::Duration = std::time::Duration::from_secs(70);

/// **A test's own pinned keys and live list**, per home.
#[cfg(test)]
#[derive(Default)]
struct ForTests {
    pins: std::sync::Mutex<Vec<ed25519_dalek::VerifyingKey>>,
    /// **A pause after a carry-out's checks**, so two can be made to meet.
    after_checks: std::sync::Mutex<Option<std::time::Duration>>,
    #[allow(clippy::type_complexity)]
    live: std::sync::Mutex<
        Option<std::sync::Arc<dyn Fn() -> std::result::Result<Live, String> + Send + Sync>>,
    >,
}

#[cfg(test)]
fn for_tests(home: &Path) -> &'static ForTests {
    vilago_core::install::Install::of(home).get::<ForTests>()
}

/// **Pin `key` for `home`'s tests**, beside the build's own.
#[cfg(test)]
pub(crate) fn pin_for_test(home: &Path, key: ed25519_dalek::VerifyingKey) {
    for_tests(home).pins.lock().unwrap().push(key);
}

/// **What vilago.dev's list is, for `home`'s tests.**
#[cfg(test)]
pub(crate) fn live_for_test(
    home: &Path,
    f: impl Fn() -> std::result::Result<Live, String> + Send + Sync + 'static,
) {
    *for_tests(home).live.lock().unwrap() = Some(std::sync::Arc::new(f));
}

use crate::service_list::Live;
use vilago_core::ponto::published;

/// **The keys a list must verify with**: the build's pinned ones, each in
/// its form.
fn pinned_keys(home: &Path) -> Vec<published::Pinned> {
    #[allow(unused_mut)]
    let mut keys = published::pinned();
    #[cfg(test)]
    keys.extend(
        for_tests(home)
            .pins
            .lock()
            .unwrap()
            .iter()
            .map(|k| published::Pinned::sshsig(*k)),
    );
    let _ = home;
    keys
}

/// **Whether the build pins `human`'s key**, as an OpenSSH signer (#2112
/// PR A), so that what it signs is taken: the operator's, the install's.
fn this_key_pinned(home: &Path, human: &HumanId) -> bool {
    public(home, human)
        .and_then(|p| published::key_from_hex(&p).ok())
        .is_some_and(|k| pinned_keys(home).contains(&published::Pinned::sshsig(k)))
}

/// **vilago.dev's list now**, through the pinned fetch.
async fn live(home: &Path) -> std::result::Result<Live, String> {
    #[cfg(test)]
    {
        let f = for_tests(home).live.lock().unwrap().clone();
        if let Some(f) = f {
            return f();
        }
    }
    crate::service_list::live_now(&pinned_keys(home)).await
}

fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest as _;
    vilago_core::hex::encode(&sha2::Sha256::digest(b))
}

/// **Whether any string in the list draws as nothing** (#2092's lesson):
/// tag characters, zero-width ones, bidi controls and the rest
/// (`vilago_core::bug_reports::invisible`), escaped or not -- but
/// [`emoji_selector`]s.
fn has_invisible(bytes: &[u8]) -> bool {
    fn hides(s: &str) -> bool {
        let mut before = None;
        let mut it = s.chars().peekable();
        while let Some(c) = it.next() {
            if vilago_core::bug_reports::invisible(c) && !emoji_selector(before, c, it.peek()) {
                return true;
            }
            before = Some(c);
        }
        false
    }
    fn walk(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::String(s) => hides(s),
            serde_json::Value::Array(a) => a.iter().any(walk),
            serde_json::Value::Object(o) => o.iter().any(|(k, v)| hides(k) || walk(v)),
            _ => false,
        }
    }
    serde_json::from_slice::<serde_json::Value>(bytes).map_or(true, |v| walk(&v))
}

/// **One U+FE0F right after an emoji** (j2's nit 2 on #2110): it asks for
/// the emoji's colour picture, as in `✔️` and `❤️`, and carries nothing a
/// card doesn't show. A keycap's (`1️⃣`) is after `0`-`9`, `#` or `*`, with
/// U+20E3 next. A second one, one after anything else, and every other
/// variation selector still draw as nothing.
fn emoji_selector(before: Option<char>, c: char, next: Option<&char>) -> bool {
    let Some(b) = before else { return false };
    let emoji = matches!(b as u32,
        0xA9 | 0xAE | 0x203C | 0x2049 | 0x2122 | 0x2139 | 0x2194..=0x2199 | 0x21A9..=0x21AA
        | 0x2300..=0x23FF | 0x24C2 | 0x25AA..=0x25AB | 0x25B6 | 0x25C0 | 0x25FB..=0x25FE
        | 0x2600..=0x27BF | 0x2934..=0x2935 | 0x2B00..=0x2BFF | 0x3030 | 0x303D | 0x3297
        | 0x3299 | 0x1F000..=0x1FAFF);
    let keycap = matches!(b, '0'..='9' | '#' | '*') && next == Some(&'\u{20E3}');
    c == '\u{FE0F}' && (emoji || keycap)
}

/// **The last list this key signed**, where it reads.
fn last_list(dir: &Path) -> Option<published::List> {
    published::read(&std::fs::read(dir.join(LAST).join(published::LIST)).ok()?).ok()
}

/// **A service list the harness may sign.** Only [`Checked::of`] makes one,
/// so the key can't be used to sign other bytes.
pub(crate) struct Checked {
    bytes: Vec<u8>,
    serial: u64,
    sha256: String,
    /// What it's held against, in words.
    against: String,
    changes: published::Changes,
}

impl Checked {
    /// **The plan's four checks, on the bytes as read, once** (#2074 PR 3;
    /// section 2), each refusal in plain words: a list this build reads, with
    /// nothing in it that draws as nothing, issued within a day; this
    /// install's key pinned; exactly the next serial; and no looser than any
    /// list it knows. Then what it changes against the newest of them this
    /// build reads.
    pub(crate) fn of(
        home: &Path,
        human: &HumanId,
        bytes: &[u8],
        live: &Live,
    ) -> std::result::Result<Checked, String> {
        if bytes.len() > published::LIST_MAX {
            return Err(format!(
                "it's {} bytes, more than a list may be ({})",
                bytes.len(),
                published::LIST_MAX
            ));
        }
        let list = published::read(bytes)
            .map_err(|e| format!("it isn't a service list this build reads: {e:#}"))?;
        if has_invisible(bytes) {
            return Err(
                "it has characters that show as nothing, so its card couldn't show all of it"
                    .into(),
            );
        }
        // **No address that draws as another site's, or goes elsewhere**
        // (j2's 3 on #2095, 2 and 3 on #2103): a key page or a link whose
        // host isn't plain ASCII, is in punycode, or has an `@` or `\`
        // before its path.
        if let Some((name, raw, why)) = published::refused_addresses(&list).into_iter().next() {
            // Each character that isn't plain ASCII named (j2's 2 on #2109).
            return Err(format!(
                "{}'s address {}{} {why}",
                vilago_core::text::one_line(&name, 80),
                vilago_core::text::one_line(&raw, 120),
                published::chars_named(&raw)
            ));
        }
        let now = vilago_core::now() as i64;
        let issued = chrono::DateTime::parse_from_rfc3339(&list.issued_at)
            .map(|t| t.timestamp())
            .unwrap_or(0);
        if (issued - now).abs() > 24 * 3600 {
            return Err(format!(
                "it says it was issued at {}, more than a day from now",
                list.issued_at
            ));
        }
        if !this_key_pinned(home, human) {
            return Err(
                "this install's key isn't pinned in the build it runs, so no harness would take \
                 what it signs: a release has to pin it first"
                    .into(),
            );
        }
        let dir = folder(home);
        let keys = pinned_keys(home);
        let cached = published::cached_list(home, &keys);
        let last_signed = last_list(&dir);
        let live_serial = match live {
            Live::None => None,
            Live::Serial(s) => Some(*s),
            Live::List(l) => Some(l.serial),
        };
        let highest = [
            live_serial,
            cached.as_ref().map(|c| c.serial),
            last(&dir).map(|(s, _)| s),
            last_signed.as_ref().map(|l| l.serial),
        ]
        .into_iter()
        .flatten()
        .max();
        let next = match highest {
            None => published::SERIAL,
            Some(h) => h
                .checked_add(1)
                .ok_or("the serial can't go any higher")?
                .max(published::SERIAL),
        };
        if list.serial != next {
            return Err(format!(
                "its serial is {}, and only {next} is next: one more than the highest of the \
                 live list's, the cached one's and the last this key signed, and at least this \
                 build's own",
                list.serial
            ));
        }
        published::no_looser_than_built_in(&list)
            .map_err(|e| format!("it's looser than a list here: {e:#}"))?;
        let live_list = match live {
            Live::List(l) => Some(l),
            _ => None,
        };
        // **Only lists at this build's serial or after** (j2's 6 on #2095):
        // one before it may be looser than a release made it, as `take`
        // ignores it. Its serial still counts in the floor above.
        for (what, other) in [
            ("the cached list", cached.as_ref()),
            ("the live list", live_list),
            ("the last list this key signed", last_signed.as_ref()),
        ] {
            if let Some(o) = other.filter(|o| o.serial >= published::SERIAL) {
                published::no_looser(&list, &o.entries, &o.local)
                    .map_err(|e| format!("it's looser than {what}: {e:#}"))?;
            }
        }
        // **Judged against every list it knows** (j2's 4 on #2103): the live
        // one, the cached one, the last this key signed, and this build's
        // own. After a release the live list is usually older, and what's
        // new in the release would be an "Adds" against it alone. Said
        // against the newest, the first of them at the highest serial; what
        // moves people against another above the last signed is said too,
        // first, with which.
        let own = published::export(published::SERIAL, &list.issued_at)
            .and_then(|b| published::read(&b))
            .map_err(|e| format!("this build's own list can't be read: {e:#}"))?;
        let mut refs: Vec<(String, &published::List)> = Vec::new();
        if let Some(l) = live_list {
            refs.push((
                format!(
                    "the live list (serial {}, issued {})",
                    l.serial,
                    l.issued_at.get(..10).unwrap_or(&l.issued_at)
                ),
                l,
            ));
        }
        if let Some(c) = &cached {
            refs.push((format!("the list kept here (serial {})", c.serial), c));
        }
        if let Some(l) = &last_signed {
            refs.push((
                format!("the last list this key signed (serial {})", l.serial),
                l,
            ));
        }
        refs.push(("this build's own list".to_string(), &own));
        let newest = (0..refs.len()).fold(0, |best, i| {
            if refs[i].1.serial > refs[best].1.serial {
                i
            } else {
                best
            }
        });
        let mut changes = published::changes(&list, refs[newest].1);
        let mut seen: Vec<String> = changes.lines[..changes.moving].to_vec();
        let mut also: Vec<String> = Vec::new();
        // **Not again what the last signing was judged against** (j2's 5 on
        // #2105): a list at or below the last this key signed was a
        // reference for that signing, and what moved against it was asked
        // then. Else a move Yuki said yes to would come back on every card
        // until a release carried it.
        let judged = last_signed.as_ref().map(|l| l.serial);
        for (i, (what, other)) in refs.iter().enumerate() {
            if i == newest || judged.is_some_and(|s| other.serial <= s) {
                continue;
            }
            let c = published::changes(&list, other);
            for line in &c.lines[..c.moving] {
                if !seen.contains(line) {
                    seen.push(line.clone());
                    also.push(format!("Against {what}: {line}"));
                }
            }
        }
        if !also.is_empty() {
            changes.moves_people = true;
            changes.moving += also.len();
            changes.lines = also.into_iter().chain(changes.lines).collect();
        }
        let against = refs[newest].0.clone();
        Ok(Checked {
            bytes: bytes.to_vec(),
            serial: list.serial,
            sha256: sha256_hex(bytes),
            against,
            changes,
        })
    }
}

#[cfg(test)]
impl Checked {
    /// **For a test of [`sign`] alone**, with no checks.
    pub(crate) fn unchecked_for_a_test(bytes: &[u8]) -> Checked {
        Checked {
            bytes: bytes.to_vec(),
            serial: 0,
            sha256: sha256_hex(bytes),
            against: String::new(),
            changes: Default::default(),
        }
    }
}

/// **The one place this key signs** (#2112 PR A; the general signing
/// plan's rule 1): what it signs is [`sshsig::signed_data`] for a
/// [`Purpose`], a closed type, and **no path signs raw bytes**. What comes
/// back is the armored OpenSSH signature, which holds the public half only.
/// `signature_comes_from_one_place` checks that this is the only `sign(`.
///
/// [`sshsig::signed_data`]: vilago_core::sshsig::signed_data
/// [`Purpose`]: vilago_core::sshsig::Purpose
fn sign_as(k: &Private, purpose: vilago_core::sshsig::Purpose, message: &[u8]) -> String {
    use ed25519_dalek::Signer as _;
    let data = vilago_core::sshsig::signed_data(purpose, message);
    let signature = k.0.sign(&data);
    vilago_core::sshsig::armor(&k.0.verifying_key(), purpose, &signature)
}

/// **`list` signed**, as an OpenSSH signature in the namespace
/// `service-list@vilago.dev` (#2112 PR A), which `published::verify_list`
/// takes from the install's key and `ssh-keygen -Y verify` checks.
pub(crate) fn sign(home: &Path, human: &HumanId, list: &Checked) -> Result<String> {
    let k = read_private(&key_folder(home, human)?)?
        .context("there's no signing key on this install")?;
    Ok(sign_as(
        &k,
        vilago_core::sshsig::Purpose::ServiceList,
        &list.bytes,
    ))
}

/// **The list asked for, kept under its SHA-256** until it's settled; a
/// week's old ones swept.
fn keep_asked(home: &Path, c: &Checked) -> Result<()> {
    keep_in(&private_dirs(home)?.join(ASKED), &c.sha256, &c.bytes)
}

/// **`bytes`, kept under their SHA-256 in `dir`**, 0700, made where it
/// isn't; a week's old ones there swept.
fn keep_in(dir: &Path, sha256: &str, bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = dir.to_path_buf();
    not_a_link(&dir)?;
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age.as_secs() > ASKED_KEPT);
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    // **Named by its own hash, so it needs no lock**: a write cut short is a
    // file whose hash isn't its name, which `kept` refuses.
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(sha256))
        .context("keep what was asked for")?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

/// **The kept list**, checked against its SHA-256.
fn kept(home: &Path, sha256: &str) -> Result<Vec<u8>> {
    let bytes = std::fs::read(checked_dir(home)?.join(ASKED).join(sha256))
        .context("the list asked for isn't kept any more: ask again")?;
    if sha256_hex(&bytes) != sha256 {
        anyhow::bail!("the list kept isn't the one asked for: ask again");
    }
    Ok(bytes)
}

/// **The kept list, dropped once nothing else waits on it** (j2's nit on
/// #2095): another card, or another approved signing, asking for the same
/// bytes keeps it. `this` is the request being settled.
fn drop_kept(home: &Path, store: &vilago_core::OwnerActions, sha256: &str, this: u64) {
    use vilago_core::actions::Action;
    let same = |a: &Action| matches!(a, Action::ServiceListSign(x) if x.sha256 == sha256);
    let waiting = store
        .live()
        .map(|ps| ps.iter().any(|p| same(&p.what)))
        .unwrap_or(true);
    let approved = store
        .pending()
        .map(|ps| ps.iter().any(|p| p.request != this && same(&p.action)))
        .unwrap_or(true);
    if !waiting && !approved {
        let _ = std::fs::remove_file(folder(home).join(ASKED).join(sha256));
    }
}

/// **One signing, recorded**: a line of the ledger, and the list with its
/// signature as the last this key signed. Its caller holds
/// [`one_at_a_time`] across the checks, the signing and this.
fn record(home: &Path, c: &Checked, sig: &[u8], agent: &AgentId, by: &str) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let dir = checked_dir(home)?;
    let line = serde_json::json!({
        "serial": c.serial, "sha256": c.sha256, "at": vilago_core::now(),
        "agent": agent.0, "by": by,
    });
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(SIGNED))
        .context("the record of what was signed")?;
    writeln!(f, "{line}")?;
    let last = dir.join(LAST);
    not_a_link(&last)?;
    std::fs::create_dir_all(&last)?;
    vilago_core::atomic::replace(&last.join(published::LIST), &c.bytes, Some(0o600))?;
    vilago_core::atomic::replace(&last.join(published::SSHSIG), sig, Some(0o600))
}

/// **Always allow, for `agent`** (the card's third answer): added to
/// `always.json` under its file lock, as PR 1 says.
pub(crate) fn allow_always(home: &Path, agent: &AgentId) -> Result<()> {
    let _one = one_at_a_time(home);
    let dir = checked_dir(home)?;
    let held = always_locked(&dir)?;
    let mut list = always(&dir);
    if !list.contains(&agent.0) {
        list.push(agent.0.clone());
        held.replace(&serde_json::to_vec(&list)?, Some(0o600))?;
    }
    Ok(())
}

/// Whether `agent` has Always allow.
fn always_allows(home: &Path, agent: &AgentId) -> bool {
    always(&folder(home)).contains(&agent.0)
}

/// **The harness's hook for `sign_service_list`** (`ToolCtx::sign_list`),
/// run on the runtime the turn began on.
pub(crate) fn hook(home: &Path, handle: tokio::runtime::Handle) -> vilago_tools::SignListRun {
    let home = home.to_path_buf();
    std::sync::Arc::new(
        move |ctx: &vilago_tools::ToolCtx, l: &vilago_tools::ListToSign| {
            ask(&home, &handle, ctx, l)
        },
    )
}

/// **A list asked to be signed** (the plan's sections 2 and 3): the live
/// list fetched, the checks, then the card -- or, with Always allow for a
/// list that only adds, tightens or rewords (`published::Changes`), from a
/// turn that read nothing other people wrote, signed with no card, and its
/// line said in the chat as news.
fn ask(
    home: &Path,
    handle: &tokio::runtime::Handle,
    ctx: &vilago_tools::ToolCtx,
    l: &vilago_tools::ListToSign,
) -> Result<String> {
    use vilago_core::actions::{Action, ServiceListSign};
    use vilago_tools::refused;
    let person = ctx.person_name(&ctx.instance.human);
    let nothing = "Nothing was signed.";
    if !key_folder(home, &ctx.instance.human).is_ok_and(|d| has_key(&d)) {
        return Err(refused(format!(
            "There's no signing key on this install: {person} makes one in Setup. {nothing}"
        )));
    }
    let (human, agent) = (&ctx.instance.human, &ctx.instance.agent);
    let waiting = ctx.questions.actions.live()?.into_iter().any(|p| {
        &p.asked_by == agent && &p.human == human && matches!(p.what, Action::ServiceListSign(_))
    });
    if waiting {
        return Err(refused(format!(
            "A list of yours already waits for {person}'s answer: one at a time. {nothing}"
        )));
    }
    // **Not while a signing is approved and not yet settled** (j2's 4 on
    // #2095): its serial isn't in the ledger yet, so this one would be
    // checked against the one before.
    let settling = ctx
        .questions
        .actions
        .pending()?
        .into_iter()
        .any(|p| matches!(p.action, Action::ServiceListSign(_)));
    if settling {
        return Err(refused(format!(
            "A list is being signed now: ask again once it's done, against its serial. {nothing}"
        )));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let h2 = home.to_path_buf();
    handle.spawn(async move {
        let _ = tx.send(live(&h2).await);
    });
    let live = rx
        .recv_timeout(LIVE_WITHIN)
        .map_err(|_| refused(format!("vilago.dev's list didn't come in time. {nothing}")))?
        .map_err(|why| refused(format!("It can't be checked: {why}. {nothing}")))?;
    let c = Checked::of(home, &ctx.instance.human, &l.bytes, &live)
        .map_err(|why| refused(format!("It can't be signed: {why}. {nothing}")))?;
    keep_asked(home, &c)?;
    let always = always_allows(home, agent);
    // **A turn that read what others wrote gets a card** (j2's 9 on #2095):
    // a page, a mail or a group's words may have asked for this list, and
    // what it signs, every install takes.
    let read_others = crate::held::has_read_untrusted(&ctx.turn);
    let a = ServiceListSign {
        by: ctx.instance.clone(),
        by_name: ctx.humans.shown(agent),
        file: l.name.clone(),
        root: l.root.display().to_string(),
        rel: l.rel.display().to_string(),
        sha256: c.sha256.clone(),
        size: c.bytes.len() as u64,
        serial: c.serial,
        against: c.against.clone(),
        changes: c.changes.lines.clone(),
        moves_people: c.changes.moves_people,
        asked_though_always: always && (c.changes.moves_people || read_others),
        read_others: always && read_others && !c.changes.moves_people,
        always: always && !c.changes.moves_people && !read_others,
    };
    if a.always {
        ctx.questions.actions.propose_allowed(
            human,
            agent,
            &ctx.conv,
            &ctx.turn,
            Action::ServiceListSign(a),
            false,
            None,
        )?;
        crate::approvals::nudge();
        return Ok(format!(
            "Signing it now, with no card: {person} said Always allow, and it only adds, \
             tightens or rewords. The harness says here when it's done, with where its \
             signature is."
        ));
    }
    let though = if a.read_others {
        ", though they said Always allow: this turn read what other people wrote"
    } else if a.asked_though_always {
        ", though they said Always allow: it changes where people go for their key or how a \
         service works"
    } else {
        ""
    };
    ctx.questions.actions.propose_as(
        human,
        agent,
        &ctx.conv,
        &ctx.turn,
        Action::ServiceListSign(a),
        ctx.asked_by_its_person(),
    )?;
    Ok(format!(
        "{person} is asked on a card, with what it changes{though}. It's signed only on their \
         yes, and you're told here how it went. Say in a line that it's waiting for them."
    ))
}

/// **A list, signed on its operator's yes** (`questions::run_action`), or
/// under Always allow, **one at a time** (j2's 4 on #2095). Under the
/// module's lock: the checks again, since the live list may have moved;
/// the kept bytes signed, and the signature verified with the pinned keys;
/// **the ledger first**, then `<file>.sshsig` beside the file. The file read
/// back: where its bytes aren't the ones signed, the `.sshsig` is removed and
/// that's said, and its serial stays used. **Under Always allow, a list
/// that moves people against the live list now** isn't signed: it's put on
/// a card (j2's 8).
pub(crate) fn carry_out(
    home: &Path,
    req: &vilago_core::actions::Pending,
    l: &vilago_core::actions::ServiceListSign,
    store: &vilago_core::OwnerActions,
) -> Result<String> {
    use vilago_core::actions::Action;
    let bytes = kept(home, &l.sha256)?;
    let live = tokio::runtime::Handle::current()
        .block_on(async { tokio::time::timeout(LIVE_WITHIN, live(home)).await })
        .map_err(|_| anyhow::anyhow!("vilago.dev's list didn't come in time"))?
        .map_err(|why| anyhow::anyhow!("it can't be checked now: {why}"))?;
    let _one = one_at_a_time(home);
    let c = match Checked::of(home, &req.human, &bytes, &live) {
        Ok(c) => c,
        Err(why) => {
            drop_kept(home, store, &l.sha256, req.request);
            anyhow::bail!("it can't be signed now: {why}");
        }
    };
    #[cfg(test)]
    if let Some(d) = *for_tests(home).after_checks.lock().unwrap() {
        std::thread::sleep(d);
    }
    if l.always && c.changes.moves_people {
        let a = vilago_core::actions::ServiceListSign {
            against: c.against.clone(),
            changes: c.changes.lines.clone(),
            moves_people: true,
            asked_though_always: true,
            read_others: false,
            always: false,
            ..l.clone()
        };
        store.propose_as(
            &req.human,
            &req.asked_by,
            &req.conv,
            &vilago_core::TurnId(format!("signing.{}", req.request)),
            Action::ServiceListSign(a),
            false,
        )?;
        return Ok(format!(
            "Not signed yet: against {} now, {} changes where people go for their key or how a \
             service works, so it's on a card for you first, though you said Always allow.",
            c.against, l.file
        ));
    }
    let sig = sign(home, &req.human, &c)?;
    let sig = sig.as_bytes();
    // **Verified with the pinned keys before it's kept** (j2's 7): the key
    // signed with is the one this build pins, as an OpenSSH signer.
    published::verify_list(&pinned_keys(home), &c.bytes, sig).map_err(|_| {
        anyhow::anyhow!(
            "the key it was signed with isn't the one this build pins, so nothing was kept: \
             ask again"
        )
    })?;
    record(
        home,
        &c,
        sig,
        &l.by.agent,
        if l.always { "always" } else { "card" },
    )?;
    let (root, rel) = (Path::new(&l.root), PathBuf::from(&l.rel));
    let sig_rel = PathBuf::from(format!("{}.sshsig", l.rel));
    vilago_core::atomic::write_beneath(root, &sig_rel, sig).with_context(|| {
        format!(
            "signed at serial {}, and recorded, but {}.sshsig couldn't be written: ask again for \
             the next serial",
            c.serial, l.file
        )
    })?;
    // **What's beside it is what was signed**, or nothing.
    if vilago_core::atomic::read_beneath(root, &rel)
        .ok()
        .as_deref()
        != Some(&bytes[..])
    {
        // **Said as it went** (j2's nit on #2103): where the `.sshsig` couldn't
        // be removed, that's said, with what to do.
        let left = match vilago_core::atomic::remove_beneath(root, &sig_rel) {
            Ok(()) => "no signature was left beside it".to_string(),
            Err(e) => format!(
                "its signature, {}.sshsig, couldn't be removed ({e}): delete it before anything \
                 publishes it",
                l.file
            ),
        };
        drop_kept(home, store, &l.sha256, req.request);
        anyhow::bail!(
            "{} changed after it was asked for, so {left}. Serial {} is used: ask again with the \
             next, and the file as it is now",
            l.file,
            c.serial
        );
    }
    drop_kept(home, store, &l.sha256, req.request);
    println!(
        "vilago: signed the service list at serial {}, sha256 {}, for {}",
        c.serial, c.sha256, l.by.agent.0
    );
    Ok(if l.always {
        format!(
            "Signed the service list {} at serial {} for {}, without asking, as you said. \
             Against {}:\n{}\nIts signature is beside it, {}.sshsig. To be asked again, tap Ask me \
             each time in Setup.",
            l.file,
            c.serial,
            l.by_name,
            l.against,
            l.changes_said(),
            l.file
        )
    } else {
        format!(
            "Signed the service list {} at serial {}: its signature is beside it, {}.sshsig. Next, \
             it's checked with vilago catalog verify and published.",
            l.file, c.serial, l.file
        )
    })
}

// ---------------------------------------------------------------------------
// Signing a file (#2112 PR C)
// ---------------------------------------------------------------------------

/// **The harness's hook for `sign`** (`ToolCtx::sign_file`).
pub(crate) fn file_hook(home: &Path) -> vilago_tools::SignFileRun {
    let home = home.to_path_buf();
    std::sync::Arc::new(
        move |ctx: &vilago_tools::ToolCtx, f: &vilago_tools::FileToSign| ask_file(&home, ctx, f),
    )
}

/// **The harness's hook for `verify_signature`** (`ToolCtx::known_keys`):
/// the public halves of `people`, each with their name.
pub(crate) fn known_keys_hook(
    home: &Path,
    people: Vec<(HumanId, String)>,
) -> vilago_tools::KnownKeysFn {
    let home = home.to_path_buf();
    std::sync::Arc::new(move || known_keys(&home, &people))
}

/// **Every public key the people here have, now and before** (#2112 PR C,
/// decisions 1 and 4): each one's current key, then each it forgot, with
/// when. Public halves only, read from `public` and `retired.jsonl`; no
/// seed is opened.
pub(crate) fn known_keys(home: &Path, people: &[(HumanId, String)]) -> Vec<vilago_tools::KnownKey> {
    let key = |hex: &str| -> Option<[u8; 32]> {
        vilago_core::ponto::published::key_from_hex(hex)
            .ok()
            .map(|k| k.to_bytes())
    };
    let mut out = Vec::new();
    for (human, name) in people {
        if let Some(k) = public(home, human).as_deref().and_then(key) {
            out.push(vilago_tools::KnownKey {
                key: k,
                who: format!("{name}'s signing key, the one they have now"),
            });
        }
        for (hex, at) in retired(home, human) {
            if let Some(k) = key(&hex) {
                let on = chrono::DateTime::from_timestamp(at as i64, 0).map_or_else(
                    || "a day not known".into(),
                    |t| t.format("%-d %b %Y").to_string(),
                );
                out.push(vilago_tools::KnownKey {
                    key: k,
                    who: format!("an earlier signing key of {name}'s, forgotten on {on}"),
                });
            }
        }
    }
    out
}

/// **The public halves `human` forgot**, with when, oldest first, as
/// [`forget`] retired them.
fn retired(home: &Path, human: &HumanId) -> Vec<(String, u64)> {
    #[derive(Deserialize)]
    struct Retired {
        public: String,
        at: u64,
    }
    let Ok(dir) = key_folder(home, human) else {
        return Vec::new();
    };
    std::fs::read_to_string(dir.join(RETIRED))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Retired>(l).ok())
        .map(|r| (r.public, r.at))
        .collect()
}

/// **A file asked to be signed** (the plan's decisions 3 and 7, "The
/// card"): its person has a key; no other file of this agent's waits; it
/// isn't a service list. Its bytes are kept under their SHA-256 in the
/// person's folder, and the card asks, with two answers.
fn ask_file(
    home: &Path,
    ctx: &vilago_tools::ToolCtx,
    f: &vilago_tools::FileToSign,
) -> Result<String> {
    use vilago_core::actions::{Action, FilePreview, FileSign};
    use vilago_tools::refused;
    let person = ctx.person_name(&ctx.instance.human);
    let nothing = "Nothing was signed.";
    let (human, agent) = (&ctx.instance.human, &ctx.instance.agent);
    let Some(dir) = key_folder(home, human).ok().filter(|d| has_key(d)) else {
        return Err(refused(format!(
            "{person} has no signing key: they make one in Setup's Signing key section. {nothing}"
        )));
    };
    let waiting = ctx.questions.actions.live()?.into_iter().any(|p| {
        &p.asked_by == agent && &p.human == human && matches!(p.what, Action::FileSign(_))
    });
    if waiting {
        return Err(refused(format!(
            "A file of yours already waits for {person}'s answer: one at a time. {nothing}"
        )));
    }
    // **A list this build reads** (j2's review of #2120): any other JSON
    // with a schema and a serial is a file like any other.
    if published::read(&f.bytes).is_ok() {
        return Err(refused(format!(
            "{} is a service list: it's signed with sign_service_list, by the operator's agent, \
             not as a file. {nothing}",
            vilago_core::text::one_line(&f.name, 80)
        )));
    }
    let sha256 = sha256_hex(&f.bytes);
    let preview = vilago_core::actions::file_preview(&f.bytes);
    // **Text the card doesn't quote is read in the reviewer, or isn't signed**
    // (j2's review of #2120, 1): nobody says yes to text they can't read.
    let review = match &preview {
        FilePreview::Reviewer { why } => match for_review(&f.bytes) {
            Ok(text) => Some(text),
            Err(cant) => {
                return Err(refused(format!(
                    "{} can't be shown to {person}: {} And the reviewer can't show it either: \
                     {cant} Nothing they can't read is signed. {nothing}",
                    vilago_core::text::one_line(&f.name, 80),
                    vilago_core::text::one_line(why, 300)
                )))
            }
        },
        _ => None,
    };
    keep_in(&dir.join(ASKED), &sha256, &f.bytes)?;
    // **The kept bytes go to the reviewer, as plain text** (j2's review of
    // #2120, 1 and 2): the copy this card names, in the harness's own folder,
    // not the agent's file, which it could rewrite before the turn ends; and
    // never rendered, which would hide raw HTML and where links go. The
    // delivery hashes it again.
    if review.is_some() {
        ctx.outbox.ask_review(
            agent,
            &ctx.conv,
            &dir.join(ASKED).join(&sha256).display().to_string(),
            "",
            vilago_core::outbox::ReviewAsk {
                title: format!(
                    "{} as asked to be signed, SHA-256 {}…",
                    vilago_core::text::one_line(&f.rel.display().to_string(), 80),
                    &sha256[..16]
                ),
                language: "plaintext".into(),
                sha256: Some(sha256.clone()),
                rel: String::new(),
            },
        )?;
    }
    let a = FileSign {
        by: ctx.instance.clone(),
        by_name: ctx.humans.shown(agent),
        file: f.name.clone(),
        place: f.place.clone(),
        root: f.root.display().to_string(),
        rel: f.rel.display().to_string(),
        sha256,
        size: f.bytes.len() as u64,
        preview,
    };
    ctx.questions.actions.propose_as(
        human,
        agent,
        &ctx.conv,
        &ctx.turn,
        Action::FileSign(a),
        ctx.asked_by_its_person(),
    )?;
    Ok(format!(
        "{person} is asked on a card, with the file's name, size, SHA-256 and what it says. It's \
         signed only on their yes, and you're told here how it went. Say in a line that it's \
         waiting for them."
    ))
}

/// **Whether the reviewer can show `bytes`**, as `send_for_review` and its
/// delivery check them, as plain text: why not, if it can't.
fn for_review(bytes: &[u8]) -> std::result::Result<String, String> {
    if bytes.len() > vilago_reviewer::MAX_FILE_BYTES {
        return Err(format!(
            "it's {} bytes, more than the reviewer carries ({}).",
            bytes.len(),
            vilago_reviewer::MAX_FILE_BYTES
        ));
    }
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| "it isn't text.".to_string())?;
    if text.trim().is_empty() {
        return Err("it's only spaces, which the reviewer shows as nothing.".into());
    }
    if let Some(n) = vilago_reviewer::too_long_line("a file to sign", "plaintext", &text) {
        return Err(format!("its line {n} is longer than the reviewer carries."));
    }
    Ok(text)
}

/// **The kept bytes of a file asked to be signed, dropped once nothing
/// waits on them** (j2's review of #2120): after a yes is carried out, and
/// on a No. Another card, or another approved signing, of the same bytes
/// keeps them. `this` is the request being settled.
pub(crate) fn drop_kept_file(
    home: &Path,
    f: &vilago_core::actions::FileSign,
    store: &vilago_core::OwnerActions,
    this: u64,
) {
    use vilago_core::actions::Action;
    let same = |a: &Action| matches!(a, Action::FileSign(x) if x.sha256 == f.sha256 && x.by.human == f.by.human);
    let waiting = store
        .live()
        .map(|ps| ps.iter().any(|p| p.seq != this && same(&p.what)))
        .unwrap_or(true);
    let approved = store
        .pending()
        .map(|ps| ps.iter().any(|p| p.request != this && same(&p.action)))
        .unwrap_or(true);
    if !waiting && !approved {
        if let Ok(dir) = key_folder(home, &f.by.human) {
            let _ = std::fs::remove_file(dir.join(ASKED).join(&f.sha256));
        }
    }
}

/// **A file, signed on its person's yes** (`questions::run_action`), once,
/// under the module's lock: the bytes the card showed, as kept, signed with
/// their own key for the purpose `file`; **the ledger first**, then
/// `<file>.sig` beside the file. A `.sig` there already is replaced only if
/// it's a signature. **The bytes the card showed are what's signed**, even
/// if the file changed since: then that's said.
pub(crate) fn carry_out_file(
    home: &Path,
    req: &vilago_core::actions::Pending,
    f: &vilago_core::actions::FileSign,
    store: &vilago_core::OwnerActions,
) -> Result<String> {
    let _one = one_at_a_time(home);
    // **Its own person's key, for its own person's agent** (j2's review of
    // #2120): the store answers only them; this holds it again.
    if f.by.human != req.human {
        anyhow::bail!("this was asked by another person's agent, so nothing was signed");
    }
    let file = vilago_core::text::one_line(&f.rel, 120);
    let dir = checked_key_dir(home, &req.human)?;
    let bytes = std::fs::read(dir.join(ASKED).join(&f.sha256))
        .context("the file asked for isn't kept any more: ask again")?;
    if sha256_hex(&bytes) != f.sha256 {
        anyhow::bail!("the file kept isn't the one asked for: ask again");
    }
    let (root, rel) = (Path::new(&f.root), PathBuf::from(&f.rel));
    let sig_rel = PathBuf::from(format!("{}.sig", f.rel));
    if let Ok(there) = vilago_core::atomic::read_beneath(root, &sig_rel) {
        if !vilago_core::sshsig::is_armored(&there) {
            anyhow::bail!(
                "not signed: there's a {file}.sig beside it that isn't a signature, and it isn't \
                 replaced. Rename or remove it, and ask again"
            );
        }
    }
    let k =
        read_private(&dir)?.context("you have no signing key any more, so nothing was signed")?;
    let sig = sign_as(&k, vilago_core::sshsig::Purpose::File, &bytes);
    vilago_core::sshsig::verify(
        sig.as_bytes(),
        vilago_core::sshsig::Purpose::File,
        &bytes,
        &[k.0.verifying_key()],
    )
    .context("the signature made doesn't verify, so nothing was kept")?;
    record_file(&dir, f, &f.by.agent)?;
    vilago_core::atomic::write_beneath(root, &sig_rel, sig.as_bytes()).with_context(|| {
        format!(
            "signed, and recorded, but {file}.sig couldn't be written beside it; the signature is \
             what follows. Paste it where it's needed:\n\n{sig}"
        )
    })?;
    drop_kept_file(home, f, store, req.request);
    let changed = vilago_core::atomic::read_beneath(root, &rel)
        .ok()
        .as_deref()
        != Some(&bytes[..]);
    // **One line each** (j2's review of #2120): a name with a line break in
    // it makes no line of its own here or in the log.
    println!(
        "vilago: signed {file} for {}, sha256 {}, asked by {}",
        req.human.0, f.sha256, f.by.agent.0
    );
    Ok(format!(
        "Signed {file} with your signing key. Its signature is beside it, {file}.sig: anyone \
         checks it with `ssh-keygen -Y verify` and the allowed_signers line Setup shows you.{}\n\n\
         {sig}",
        if changed {
            format!(
                "\n\n{file} changed after you were asked: the signature is for the version you \
                 were shown (SHA-256 {}…), not the file as it is now.",
                f.sha256.get(..16).unwrap_or("")
            )
        } else {
            String::new()
        }
    ))
}

/// **A file's signing, recorded** in its person's `signed.jsonl`.
fn record_file(dir: &Path, f: &vilago_core::actions::FileSign, agent: &AgentId) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let line = serde_json::json!({
        "purpose": "file", "file": f.file, "sha256": f.sha256, "at": vilago_core::now(),
        "agent": agent.0,
    });
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(SIGNED))
        .context("the record of what was signed")?;
    writeln!(out, "{line}")?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Setup's messages
// ---------------------------------------------------------------------------

/// **The answer to one tap** (`signing.result`).
pub(crate) fn result_json(request: &str, ok: bool, said: &str) -> serde_json::Value {
    serde_json::json!({"v": 1, "kind": "signing.result", "request": request, "ok": ok, "said": said})
}

/// **Why a tap is refused before anything is done**, or `None`. Make and
/// Forget are each person's, for their own key (#2112 PR B); Ask me each
/// time is the service list's, so only its operator's.
fn refusal(st: &State, person: &HumanId, kind: &str) -> Option<String> {
    if kind != "signing.ask_again" || st.registry.is_operator(person) {
        return None;
    }
    let operator = st
        .registry
        .operator()
        .and_then(|o| st.registry.humans.iter().find(|h| &h.id == o))
        .map(|h| h.display.clone())
        .unwrap_or_else(|| "the person who runs this install".into());
    Some(format!(
        "Only {operator} can do this: Always allow is for signing the service list, which is \
         theirs."
    ))
}

/// **Whether `s` is an agent's id**, as `vilago_core::serial` mints them:
/// letters, then a number.
fn is_agent_id(s: &str) -> bool {
    let digits = s.trim_start_matches(|c: char| c.is_ascii_lowercase());
    s.len() <= 16
        && digits.len() < s.len()
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
}

/// **One tap, done**: what it says, and whether it changed anything.
fn answer(home: &Path, st: &State, person: &HumanId, p: &serde_json::Value) -> (bool, String) {
    let kind = p["kind"].as_str().unwrap_or("");
    let operator = st.registry.is_operator(person);
    match kind {
        "signing.make" => match make(home, person, operator, vilago_core::now()) {
            Ok(Make::Made(public)) => {
                println!("vilago: {} made a signing key, {public}", person.0);
                (
                    true,
                    if operator {
                        "Made. Copy its public half for the pin: no service list it signs is \
                         taken until a release pins it."
                    } else {
                        "Made. Copy its public key for whoever checks what it signs: your \
                         agents ask you on a card each time."
                    }
                    .into(),
                )
            }
            Ok(Make::There(_)) => (
                false,
                "There's a signing key already. Forget it first to make another.".into(),
            ),
            Err(e) => (false, format!("It wasn't made: {e:#}.")),
        },
        "signing.forget" => {
            // **The half the page showed, or `null` where it showed none**: a
            // key whose `public` is missing or unreadable.
            let public = match &p["public"] {
                serde_json::Value::Null => None,
                v => match v.as_str() {
                    Some(h) if h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) => Some(h),
                    _ => {
                        return (
                            false,
                            "That isn't a key's public half, so nothing was forgotten.".into(),
                        )
                    }
                },
            };
            let named = public.map_or("(none shown)".to_string(), str::to_ascii_lowercase);
            match forget(home, person, operator, public) {
                Ok(Forgot::Gone) => {
                    println!("vilago: {} forgot their signing key, {named}", person.0);
                    (
                        true,
                        if operator {
                            "Forgotten. Its private half is gone from this install. What it \
                             signed still checks out wherever it's pinned or trusted, and your \
                             offline key still signs the service list."
                        } else {
                            "Forgotten. Its private half is gone from this install. What it \
                             signed still checks out for whoever trusts its public key."
                        }
                        .into(),
                    )
                }
                Ok(Forgot::GoneUnreadable) => {
                    println!(
                        "vilago: {} forgot their signing key, {named}, which couldn't be read",
                        person.0
                    );
                    (
                        true,
                        "Forgotten. The key couldn't be read any more, so it couldn't sign \
                         anything; it's gone from this install, and you can make a new one."
                            .into(),
                    )
                }
                Ok(Forgot::NotThisKey) => (
                    false,
                    "That isn't your key any more, so nothing was forgotten.".into(),
                ),
                Ok(Forgot::NoKey) => (false, "There's no signing key to forget.".into()),
                Err(e) => (false, format!("It wasn't forgotten: {e:#}.")),
            }
        }
        "signing.ask_again" => {
            let agent = p["agent"].as_str().unwrap_or("");
            if !is_agent_id(agent) {
                return (false, "That isn't an agent's id.".into());
            }
            let agent = AgentId(agent.to_string());
            let name = st.registry.shown(&agent);
            match ask_again(home, &agent) {
                Ok(true) => (true, format!("{name} will ask you each time.")),
                Ok(false) => (false, format!("{name} asks you each time already.")),
                Err(e) => (false, format!("That wasn't changed: {e:#}.")),
            }
        }
        _ => (false, "That isn't something I know how to do.".into()),
    }
}

/// **Setup's Signing key section, from each person's own seat card**
/// (#2074; #2112 PR B: each their own key). Read by `work::on_card_tap`
/// beside the seat's other handlers; a group's card is nobody's seat and
/// never gets here.
pub(crate) fn on_seat_updates<'a>(
    home: &'a Path,
    accounts: &'a crate::accounts::AccountMap,
    st: &'a State,
    account: u32,
    msg: u32,
    seat: &'a vilago_core::InstanceKey,
    items: &'a [serde_json::Value],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>> {
    Box::pin(seat_updates(
        Here::new(home, accounts, st),
        account,
        msg,
        seat,
        items,
    ))
}

async fn seat_updates(
    at: Here<'_>,
    account: u32,
    msg: u32,
    seat: &vilago_core::InstanceKey,
    items: &[serde_json::Value],
) -> anyhow::Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let taps: Vec<&serde_json::Value> = items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| vilago_board::kinds::takes(vilago_board::kinds::Handler::Signing, p))
        .collect();
    if taps.is_empty() {
        return Ok(());
    }
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let card = crate::dc::MsgId::new(msg);
    // **Their own one-to-one, still** (#807's check): a card forwarded into a
    // group is the same message id with other people reading it.
    if !crate::keycard::still_their_one_to_one(&ctx, st, card, &seat.human).await? {
        eprintln!(
            "vilago: {}'s Board card is not in their one-to-one; its signing taps are not answered",
            seat.human.0
        );
        return Ok(());
    }
    let mut changed = false;
    for p in taps {
        let kind = p["kind"].as_str().unwrap_or("");
        let request = p["request"].as_str().unwrap_or("");
        if p["v"] != 1 || request.len() != 16 || !request.bytes().all(|b| b.is_ascii_hexdigit()) {
            eprintln!(
                "vilago: {}'s Board card sent a {kind} it cannot have; not answered",
                seat.human.0
            );
            continue;
        }
        let (ok, said) = match refusal(st, &seat.human, kind) {
            Some(why) => (false, why),
            None => answer(home, st, &seat.human, p),
        };
        changed |= ok;
        // **One answer that can't be posted doesn't cost the rest theirs**
        // (j2's nit on #2089): said in the log, and the next tap is answered.
        if let Err(e) =
            crate::cards::post(home, &ctx, card, result_json(request, ok, &said), None).await
        {
            eprintln!(
                "vilago: {}'s {kind} was done ({ok}), but its answer wasn't posted: {e:#}",
                seat.human.0
            );
        }
    }
    // **Fresh facts with the answer**, on every seat card of theirs.
    if changed {
        crate::agentcard::refresh_agent_cards(Here::new(home, accounts, st)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(tag: &str) -> PathBuf {
        vilago_core::test_support::scratch(tag)
    }

    /// **One U+FE0F right after an emoji draws** (j2's nit 2 on #2110):
    /// `✔️`, `❤️`, `©️` and a keycap's `1️⃣` only ask for the emoji's
    /// picture, so they don't refuse a list. A second one, one after
    /// anything else, U+FE0E, the other selectors and a joiner still do.
    #[test]
    fn one_emoji_selector_after_an_emoji_isnt_hidden() {
        let hidden = |s: &str| {
            has_invisible(&serde_json::to_vec(&serde_json::json!({ "about": s })).unwrap())
        };
        for s in [
            "Done \u{2714}\u{FE0F}",
            "We \u{2764}\u{FE0F} it",
            "\u{00A9}\u{FE0F} 2026",
            "Step 1\u{FE0F}\u{20E3} then 2\u{FE0F}\u{20E3}",
            "\u{1F389}\u{FE0F}",
            "Plain \u{2714} and \u{1F389}",
        ] {
            assert!(!hidden(s), "{s:?} is refused");
        }
        for s in [
            "Done \u{2714}\u{FE0F}\u{FE0F}",
            "a\u{FE0F}",
            "\u{FE0F}",
            "1\u{FE0F}",
            "Done \u{2714}\u{FE0E}",
            "Done \u{2714}\u{FE00}",
            "\u{1F468}\u{200D}\u{1F469}",
            "Done \u{2714}\u{E0101}",
        ] {
            assert!(hidden(s), "{s:?} isn't refused");
        }
        // A key is read the same way.
        assert!(has_invisible(br#"{"a\ufe0f": 1}"#));
        assert!(!has_invisible("{\"\u{2714}\u{FE0F}\": 1}".as_bytes()));
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    /// **The `ssh` line is one plain line, whatever the person's name**
    /// (j2's item on #2117, from #2118): a line break, a tab, a bidi
    /// override, a byte-order mark or a zero-width space in the display name
    /// would break the line Setup's page offers -- a second entry in
    /// somebody's `authorized_keys` -- and the page refuses it. The name is
    /// made one line without them; one that's nothing else names no one.
    #[test]
    fn the_ssh_line_is_one_plain_line_whatever_the_name() {
        let h = home("signing-ssh-comment");
        let Make::Made(_) = make(&h, &mia(), false, 1).unwrap() else {
            panic!("made");
        };
        // What Setup's page refuses in the line (`SIGN_BAD`).
        let refused = |c: char| {
            matches!(c as u32,
                0..=0x1F | 0x7F..=0x9F | 0x2028 | 0x2029 | 0x202A..=0x202E | 0x2066..=0x2069 | 0xFEFF)
        };
        for (name, comment) in [
            ("Mia", "Mia's vilago key"),
            ("Mia\nevil", "Mia evil's vilago key"),
            ("Mia\r\n\tRossi\u{2028}", "Mia Rossi's vilago key"),
            ("\u{202E}aiM\u{2066}", "aiM's vilago key"),
            ("\u{FEFF}Mia\u{200B}", "Mia's vilago key"),
            ("Mia\u{0085}\u{009B}x", "Mia x's vilago key"),
            ("\u{202E}\u{FEFF}\n", "vilago key"),
        ] {
            let f = key_facts(&h, &mia(), false, name, "mia@example.org");
            let ssh = f["ssh"].as_str().unwrap().to_string();
            assert!(!ssh.chars().any(refused), "{name:?}: {ssh:?}");
            assert!(ssh.starts_with("ssh-ed25519 "), "{ssh:?}");
            assert!(ssh.ends_with(&format!(" {comment}")), "{name:?}: {ssh:?}");
        }
    }

    fn mia() -> HumanId {
        HumanId("mia".into())
    }

    /// Yuki's key folder, `signing/people/yuki/`.
    fn kd(h: &Path) -> PathBuf {
        key_folder(h, &yuki()).unwrap()
    }

    /// Yuki's facts, as the operator's seat card has them.
    fn facts(h: &Path) -> serde_json::Value {
        key_facts(h, &yuki(), true, "Yuki", "yuki@example.org")
    }

    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// The seed, in each form it could leak as: base64 as the file has it,
    /// hex, and its bytes as text.
    fn seed_forms(home: &Path) -> Vec<String> {
        let text = std::fs::read_to_string(kd(home).join(KEY)).unwrap();
        let seed = b64().decode(text.trim()).unwrap();
        vec![
            text.trim().to_string(),
            vilago_core::hex::encode(&seed),
            format!("{seed:?}"),
        ]
    }

    /// **Make writes a key once, private, with its public half beside it**:
    /// the folders 0700, the key 0600 and 32 bytes, `public` its 64 hex
    /// digits, and a second make finds it there and changes nothing.
    #[test]
    fn make_writes_one_private_key_and_its_public_half() {
        let h = home("signing-make");
        let Make::Made(public) = make(&h, &yuki(), true, 1_795_800_000).unwrap() else {
            panic!("made");
        };
        assert_eq!(public.len(), 64, "{public}");
        assert!(public.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(mode(&h.join(FOLDER)), 0o700);
        assert_eq!(mode(&h.join(FOLDER).join(PEOPLE)), 0o700);
        assert_eq!(mode(&kd(&h)), 0o700);
        assert_eq!(kd(&h), h.join("signing/people/yuki"));
        for f in [KEY, PUBLIC, MADE] {
            assert_eq!(mode(&kd(&h).join(f)), 0o600, "{f}");
        }
        let text = std::fs::read_to_string(kd(&h).join(KEY)).unwrap();
        assert_eq!(b64().decode(text.trim()).unwrap().len(), 32);
        assert_eq!(
            std::fs::read_to_string(kd(&h).join(PUBLIC)).unwrap(),
            format!("{public}\n")
        );
        assert_eq!(super::public(&h, &yuki()), Some(public.clone()));
        // No temporary file is left beside it.
        let names: Vec<String> = std::fs::read_dir(kd(&h))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.contains(".new-")), "{names:?}");
        // Again: the same key, untouched.
        assert_eq!(
            make(&h, &yuki(), true, 1_795_900_000).unwrap(),
            Make::There(public)
        );
        assert_eq!(std::fs::read_to_string(kd(&h).join(KEY)).unwrap(), text);
    }

    /// **The facts carry the public half and never the private one**: `null`
    /// with no key; then the public half, its `ssh` and `allowed_signers`
    /// lines (#2112 PR B), when it was made and how many things it signed;
    /// and on the operator's, the service list's part: not pinned (it isn't
    /// in `published::KEYS`), the last serial signed and Always allow. None of
    /// the seed's forms anywhere in them, nor in the key's `Debug`.
    #[test]
    fn the_facts_carry_the_public_half_and_never_the_private_one() {
        let h = home("signing-facts");
        assert_eq!(facts(&h), serde_json::Value::Null);
        let Make::Made(public) = make(&h, &yuki(), true, 1_795_800_000).unwrap() else {
            panic!("made");
        };
        let line = vilago_core::sshsig::public_line(
            &vilago_core::ponto::published::key_from_hex(&public).unwrap(),
        );
        let f = facts(&h);
        assert_eq!(
            f,
            serde_json::json!({"public": public, "ssh": format!("{line} Yuki's vilago key"),
                               "allowed_signers": format!("yuki@example.org namespaces=\"file\" {line}"),
                               "made_at": 1_795_800_000u64, "signed": 0,
                               "pinned": false, "last": null, "always": []})
        );
        // What PR 3 writes, read as it will be.
        std::fs::write(
            folder(&h).join(SIGNED),
            "{\"serial\":7,\"at\":1795899999,\"sha256\":\"ab\",\"agent\":\"j8\",\"by\":\"card\"}\n\
             not a line\n",
        )
        .unwrap();
        std::fs::write(folder(&h).join(ALWAYS), "[\"j8\"]").unwrap();
        let f = facts(&h);
        assert_eq!(
            f["last"],
            serde_json::json!({"serial": 7, "at": 1_795_899_999u64})
        );
        assert_eq!(f["always"], serde_json::json!(["j8"]));
        assert_eq!(f["signed"], 1, "the list's ledger's records count");
        let shown = f.to_string();
        for form in seed_forms(&h) {
            assert!(!shown.contains(&form), "the facts carry the seed");
        }
        let k = read_private(&kd(&h)).unwrap().unwrap();
        assert_eq!(format!("{k:?}"), "[a person's signing key]");
        // Positive control: the facts do carry the public half.
        assert!(shown.contains(&public));
    }

    /// **The pinned key is told from another** (#2112 PR A): the install's,
    /// `published::KEYS`' second, is pinned as an OpenSSH signer, in either
    /// case; Yuki's offline key, pinned raw, isn't one; a new key isn't.
    #[test]
    fn only_the_pinned_key_is_pinned() {
        let keys = vilago_core::ponto::published::KEYS;
        let installs = keys[1].0;
        assert_eq!(&installs[..8], "37c21816");
        assert!(pinned(installs));
        assert!(pinned(&installs.to_ascii_uppercase()));
        assert!(!pinned(keys[0].0), "Yuki's offline key signs raw");
        assert!(!pinned(&"0".repeat(64)));
    }

    /// **Where `src` signs other than as `sign_as` does** (#2112 PR A; j2's
    /// nit 5 on #2117), as the lines that do. Every way `ed25519_dalek`
    /// signs -- `.sign(`, `::sign(`, `try_sign`, `sign_prehashed`,
    /// `raw_sign` and its `hazmat` -- is looked for in the whole file but its
    /// test modules, each from a `#[cfg(test)]` `mod` line to the `}` that
    /// closes it at the start of a line. Only `sign_as` may sign, once, and
    /// only `sshsig::signed_data(purpose, message)`.
    fn signs_elsewhere(src: &str) -> Vec<String> {
        let mut code: Vec<&str> = Vec::new();
        let mut lines = src.lines().peekable();
        while let Some(line) = lines.next() {
            if line == "#[cfg(test)]" && lines.peek().is_some_and(|l| l.starts_with("mod ")) {
                for l in lines.by_ref() {
                    if l == "}" {
                        break;
                    }
                }
            } else {
                code.push(line);
            }
        }
        let ways = [
            ".sign(",
            "::sign(",
            "try_sign",
            "sign_prehashed",
            "raw_sign",
            "hazmat",
        ];
        let signs = |l: &str| ways.iter().any(|w| l.contains(w));
        let start = code.iter().position(|l| l.starts_with("fn sign_as("));
        let end = start.and_then(|s| code[s..].iter().position(|l| *l == "}").map(|e| s + e));
        let (Some(start), Some(end)) = (start, end) else {
            return vec!["there's no sign_as".into()];
        };
        let mut out: Vec<String> = code
            .iter()
            .enumerate()
            .filter(|(i, l)| (*i <= start || *i > end) && signs(l))
            .map(|(_, l)| l.trim().to_string())
            .collect();
        let body = &code[start + 1..end];
        let ways_in: usize = body
            .iter()
            .map(|l| ways.iter().map(|w| l.matches(w).count()).sum::<usize>())
            .sum();
        let data = body.iter().position(|l| {
            l.trim() == "let data = vilago_core::sshsig::signed_data(purpose, message);"
        });
        let call = body.iter().position(|l| l.contains(".sign(&data)"));
        if ways_in != 1 || !matches!((data, call), (Some(d), Some(c)) if d < c) {
            out.push("sign_as signs other than sshsig::signed_data(purpose, message)".into());
        }
        out
    }

    /// **This module signs in one place** (#2112 PR A; the plan's rule 1;
    /// j2's nit 5 on #2117): `sign_as`, and only `sshsig::signed_data` for a
    /// `Purpose`, wherever in the file, by any of `ed25519_dalek`'s ways. No
    /// path signs raw bytes. The check itself is held to the ways it must
    /// catch.
    #[test]
    fn signature_comes_from_one_place() {
        assert_eq!(
            signs_elsewhere(include_str!("signing.rs")),
            Vec::<String>::new()
        );
        let sign_as = "fn sign_as(k: &Private, purpose: Purpose, message: &[u8]) -> String {\n    \
                       let data = vilago_core::sshsig::signed_data(purpose, message);\n    \
                       let signature = k.0.sign(&data);\n}\n";
        let tests = "#[cfg(test)]\nmod tests {\n    fn t() {\n        k.sign(b\"x\");\n    }\n}\n";
        assert_eq!(
            signs_elsewhere(&format!("{sign_as}{tests}")),
            Vec::<String>::new()
        );
        for (what, bad) in [
            (
                "a second .sign(",
                "fn other(k: &Private) {\n    k.0.sign(b\"raw\");\n}\n",
            ),
            (
                "try_sign",
                "fn other(k: &Private) {\n    k.0.try_sign(b\"raw\");\n}\n",
            ),
            (
                "Signer::sign",
                "fn other(k: &Private) {\n    Signer::sign(&k.0, b\"raw\");\n}\n",
            ),
            (
                "sign_prehashed",
                "fn other(k: &Private) {\n    k.0.sign_prehashed(d, None);\n}\n",
            ),
            (
                "raw_sign",
                "fn other(k: &Private) {\n    raw_sign::<Sha512>(&e, m, &v);\n}\n",
            ),
            ("hazmat", "use ed25519_dalek::hazmat::ExpandedSecretKey;\n"),
        ] {
            for at in [format!("{bad}{sign_as}"), format!("{sign_as}{tests}{bad}")] {
                assert!(
                    !signs_elsewhere(&at).is_empty(),
                    "{what} isn't caught:\n{at}"
                );
            }
        }
        // Inside `sign_as`, other bytes aren't signed either.
        let raw = sign_as.replace("k.0.sign(&data)", "k.0.sign(message)");
        assert!(!signs_elsewhere(&raw).is_empty());
        let twice = sign_as.replace("k.0.sign(&data)", "k.0.sign(&data); k.0.try_sign(message)");
        assert!(!signs_elsewhere(&twice).is_empty());
    }

    /// **Forget takes the key named, and only it**: a stale page's public
    /// half forgets nothing, the right one removes the key, its public half,
    /// who made it and Always allow, and keeps the ledger; then there's no
    /// key to forget, and Make makes a new one.
    #[test]
    fn forget_removes_only_the_key_the_page_named_and_keeps_the_ledger() {
        let h = home("signing-forget");
        assert_eq!(
            forget(&h, &yuki(), true, Some(&"a".repeat(64))).unwrap(),
            Forgot::NoKey
        );
        let Make::Made(public) = make(&h, &yuki(), true, 1).unwrap() else {
            panic!("made");
        };
        std::fs::write(folder(&h).join(SIGNED), "{\"serial\":7,\"at\":2}\n").unwrap();
        std::fs::write(folder(&h).join(ALWAYS), "[\"j8\"]").unwrap();
        assert_eq!(
            forget(&h, &yuki(), true, Some(&"a".repeat(64))).unwrap(),
            Forgot::NotThisKey
        );
        assert!(kd(&h).join(KEY).exists(), "a stale page forgot it");
        assert_eq!(
            forget(&h, &yuki(), true, Some(&public.to_ascii_uppercase())).unwrap(),
            Forgot::Gone
        );
        for f in [KEY, PUBLIC, MADE] {
            assert!(!kd(&h).join(f).exists(), "{f} is left");
        }
        assert!(!folder(&h).join(ALWAYS).exists(), "Always allow is left");
        assert!(folder(&h).join(SIGNED).exists(), "the ledger went");
        // **Its public half is retired, with when** (#2112, decision 1): what
        // PR C's `verify_signature` names as an earlier key.
        let retired = std::fs::read_to_string(kd(&h).join(RETIRED)).unwrap();
        let lines: Vec<serde_json::Value> = retired
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1, "{retired}");
        assert_eq!(lines[0]["public"], public.as_str());
        assert!(
            lines[0]["at"].as_u64().is_some_and(|at| at > 0),
            "{retired}"
        );
        assert_eq!(mode(&kd(&h).join(RETIRED)), 0o600);
        assert_eq!(facts(&h), serde_json::Value::Null);
        assert_eq!(
            forget(&h, &yuki(), true, Some(&public)).unwrap(),
            Forgot::NoKey
        );
        let Make::Made(again) = make(&h, &yuki(), true, 3).unwrap() else {
            panic!("made again");
        };
        assert_ne!(again, public, "a new key");
    }

    /// **Ask me each time takes back one agent's Always allow**, and says
    /// whether it had one.
    #[test]
    fn ask_again_takes_back_one_agents_always_allow() {
        let h = home("signing-ask-again");
        make(&h, &yuki(), true, 1).unwrap();
        std::fs::write(folder(&h).join(ALWAYS), "[\"j8\",\"j2\"]").unwrap();
        assert!(ask_again(&h, &AgentId("j8".into())).unwrap());
        assert_eq!(facts(&h)["always"], serde_json::json!(["j2"]));
        assert!(!ask_again(&h, &AgentId("j8".into())).unwrap());
        assert_eq!(mode(&folder(&h).join(ALWAYS)), 0o600);
    }

    /// **No temp outlives Make or Forget** (j2's review of #2089, 1): a
    /// `key.new-*` a crash left -- half a seed, or a second link to the key --
    /// is gone after the next Make, and after Forget, which would otherwise
    /// leave the private half behind it.
    #[test]
    fn a_stray_temp_is_gone_after_make_and_after_forget() {
        let h = home("signing-temps");
        std::fs::create_dir_all(kd(&h)).unwrap();
        std::fs::write(kd(&h).join("key.new-half"), "AAAA").unwrap();
        let Make::Made(public) = make(&h, &yuki(), true, 1).unwrap() else {
            panic!("made");
        };
        assert!(!kd(&h).join("key.new-half").exists(), "half a seed is left");
        // A crash between the link and its removal: a second link to the key.
        std::fs::hard_link(kd(&h).join(KEY), kd(&h).join("key.new-link")).unwrap();
        assert_eq!(
            forget(&h, &yuki(), true, Some(&public)).unwrap(),
            Forgot::Gone
        );
        assert!(!kd(&h).join(KEY).exists());
        assert!(
            !kd(&h).join("key.new-link").exists(),
            "the private half outlived Forget"
        );
    }

    /// **A new key starts with nobody on Always allow** (j2's review of
    /// #2089, 2): an `always.json` that a Forget which crashed left beside no
    /// key is gone after Make.
    #[test]
    fn a_new_key_starts_with_nobody_on_always_allow() {
        let h = home("signing-fresh-always");
        std::fs::create_dir_all(folder(&h)).unwrap();
        std::fs::write(folder(&h).join(ALWAYS), "[\"j8\"]").unwrap();
        make(&h, &yuki(), true, 1).unwrap();
        assert!(
            !folder(&h).join(ALWAYS).exists(),
            "the old key's list was kept"
        );
        assert_eq!(facts(&h)["always"], serde_json::json!([]));
    }

    /// **Ask me each time reads and writes `always.json` under its file
    /// lock** (j2's review of #2089, 3), the one PR 3's adder takes: an agent
    /// added while it waits for the lock, in another thread here as it could
    /// be another process, is still there afterwards, and only the one taken
    /// back is gone. Read before the lock, the add would be written over.
    #[test]
    fn ask_again_holds_always_jsons_file_lock_across_its_read() {
        let h = home("signing-always-lock");
        make(&h, &yuki(), true, 1).unwrap();
        std::fs::write(folder(&h).join(ALWAYS), "[\"j8\"]").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let dir = folder(&h);
        let adder = std::thread::spawn(move || {
            let held = vilago_core::atomic::Locked::take(&dir.join(ALWAYS)).unwrap();
            tx.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            held.replace(b"[\"j8\",\"j9\"]", Some(0o600)).unwrap();
        });
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(ask_again(&h, &AgentId("j8".into())).unwrap());
        adder.join().unwrap();
        assert_eq!(
            facts(&h)["always"],
            serde_json::json!(["j9"]),
            "j9's add was lost"
        );
    }

    /// **The facts read `public`, never the seed** (j2's review of #2089, 4):
    /// with the key's file garbled they still show its public half; with
    /// `public` gone they show `null` for it, and the key is still there.
    #[test]
    fn the_facts_read_the_public_file_not_the_seed() {
        let h = home("signing-facts-public");
        let Make::Made(public) = make(&h, &yuki(), true, 1).unwrap() else {
            panic!("made");
        };
        std::fs::write(kd(&h).join(KEY), "not a seed\n").unwrap();
        // Positive control: the seed doesn't decode now.
        assert!(read_private(&kd(&h)).is_err());
        assert_eq!(facts(&h)["public"], public.as_str());
        std::fs::remove_file(kd(&h).join(PUBLIC)).unwrap();
        let f = facts(&h);
        assert_eq!(f["public"], serde_json::Value::Null, "{f}");
        assert_eq!(f["ssh"], serde_json::Value::Null, "{f}");
        assert_eq!(f["pinned"], false);
    }

    /// **A key that won't decode can be forgotten** (j2's review of #2089,
    /// 5): by the public half its `public` file says, and not by another;
    /// and with no `public`, by the page that showed none. Then Make makes a
    /// new one.
    #[test]
    fn a_key_that_wont_decode_is_forgotten_by_its_public_half() {
        let h = home("signing-corrupt");
        let Make::Made(public) = make(&h, &yuki(), true, 1).unwrap() else {
            panic!("made");
        };
        std::fs::write(kd(&h).join(KEY), "garbled\n").unwrap();
        assert!(
            make(&h, &yuki(), true, 2).is_err(),
            "made over a garbled key"
        );
        assert_eq!(
            forget(&h, &yuki(), true, Some(&"b".repeat(64))).unwrap(),
            Forgot::NotThisKey
        );
        assert_eq!(forget(&h, &yuki(), true, None).unwrap(), Forgot::NotThisKey);
        assert_eq!(
            forget(&h, &yuki(), true, Some(&public)).unwrap(),
            Forgot::GoneUnreadable
        );
        assert!(!kd(&h).join(KEY).exists());
        // Garbled, with no `public`: the page showed none, and that forgets it.
        make(&h, &yuki(), true, 3).unwrap();
        std::fs::write(kd(&h).join(KEY), "garbled\n").unwrap();
        std::fs::remove_file(kd(&h).join(PUBLIC)).unwrap();
        assert_eq!(
            forget(&h, &yuki(), true, None).unwrap(),
            Forgot::GoneUnreadable
        );
        assert!(matches!(make(&h, &yuki(), true, 4).unwrap(), Make::Made(_)));
    }

    /// **The key isn't kept through a link** (j2's nit on #2089): `signing/`
    /// as a link refuses Make, and makes nothing where it points.
    #[test]
    fn a_link_at_signing_is_refused() {
        let h = home("signing-link");
        let elsewhere = h.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, h.join(FOLDER)).unwrap();
        let e = make(&h, &yuki(), true, 1).unwrap_err();
        assert!(format!("{e:#}").contains("is a link"), "{e:#}");
        assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none());
    }

    /// **A key whose `public` was lost is told again by Make** (a crash after
    /// the link): Make finds it there, and writes `public` again.
    #[test]
    fn make_writes_a_lost_public_again() {
        let h = home("signing-public-again");
        let Make::Made(public) = make(&h, &yuki(), true, 1).unwrap() else {
            panic!("made");
        };
        std::fs::remove_file(kd(&h).join(PUBLIC)).unwrap();
        assert_eq!(
            make(&h, &yuki(), true, 2).unwrap(),
            Make::There(public.clone())
        );
        assert_eq!(super::public(&h, &yuki()), Some(public));
    }

    /// **A list's signature is an OpenSSH one, `service-list@vilago.dev`**
    /// (#2112 PR A): `published::verify_list` takes it with the install's
    /// public half pinned as an OpenSSH signer, and not over other bytes,
    /// nor as a file's, nor from a key pinned raw. With no key, nothing is
    /// signed.
    #[test]
    fn a_checked_list_is_signed_as_published_verifies() {
        use vilago_core::ponto::published::{verify_list, Pinned};
        use vilago_core::sshsig::{self, Purpose};
        let h = home("signing-sign");
        let list = b"{\"schema\":3}\n";
        assert!(sign(&h, &yuki(), &Checked::unchecked_for_a_test(list)).is_err());
        let Make::Made(public) = make(&h, &yuki(), true, 1).unwrap() else {
            panic!("made");
        };
        let sig = sign(&h, &yuki(), &Checked::unchecked_for_a_test(list)).unwrap();
        assert!(sig.starts_with("-----BEGIN SSH SIGNATURE-----\n"), "{sig}");
        let key = vilago_core::ponto::published::key_from_hex(&public).unwrap();
        assert_eq!(
            verify_list(&[Pinned::sshsig(key)], list, sig.as_bytes()).unwrap(),
            0
        );
        assert!(verify_list(&[Pinned::sshsig(key)], b"other", sig.as_bytes()).is_err());
        assert!(verify_list(&[Pinned::raw(key)], list, sig.as_bytes()).is_err());
        assert!(sshsig::verify(sig.as_bytes(), Purpose::File, list, &[key]).is_err());
        assert_eq!(
            sshsig::verify(sig.as_bytes(), Purpose::ServiceList, list, &[key]).unwrap(),
            0
        );
    }

    /// **Each person has a key of their own** (#2112 PR B): Mia's is made in
    /// her folder, apart from Yuki's, and her facts have no service list part.
    /// Hers never touches the service list's Always allow, and it isn't the
    /// key the build pins, so it can't sign the list. Forgetting hers leaves
    /// Yuki's.
    #[test]
    fn each_person_has_a_key_of_their_own() {
        let h = home("signing-each");
        let Make::Made(yukis) = make(&h, &yuki(), true, 1).unwrap() else {
            panic!("Yuki's");
        };
        std::fs::write(folder(&h).join(ALWAYS), "[\"j8\"]").unwrap();
        let Make::Made(mias) = make(&h, &mia(), false, 2).unwrap() else {
            panic!("Mia's");
        };
        assert_ne!(yukis, mias);
        assert!(h.join("signing/people/mia/key").exists());
        assert_eq!(super::public(&h, &mia()), Some(mias.clone()));
        assert_eq!(super::public(&h, &yuki()), Some(yukis.clone()));
        let f = key_facts(&h, &mia(), false, "Mia", "mia@example.org");
        assert_eq!(f["public"], mias.as_str());
        for k in ["pinned", "last", "always"] {
            assert!(f.get(k).is_none(), "{k}: {f}");
        }
        assert!(
            f["allowed_signers"]
                .as_str()
                .unwrap()
                .starts_with("mia@example.org namespaces=\"file\" ssh-ed25519 "),
            "{f}"
        );
        assert!(folder(&h).join(ALWAYS).exists(), "Mia's make cleared it");
        // Only the pinned key signs the list: Yuki's, pinned here as a test's.
        pin_for_test(
            &h,
            vilago_core::ponto::published::key_from_hex(&yukis).unwrap(),
        );
        assert!(this_key_pinned(&h, &yuki()));
        assert!(
            !this_key_pinned(&h, &mia()),
            "Mia's key would sign the list"
        );
        assert_eq!(
            forget(&h, &mia(), false, Some(&yukis)).unwrap(),
            Forgot::NotThisKey,
            "Yuki's half forgets nothing of Mia's"
        );
        assert_eq!(
            forget(&h, &mia(), false, Some(&mias)).unwrap(),
            Forgot::Gone
        );
        assert!(folder(&h).join(ALWAYS).exists(), "Mia's forget cleared it");
        assert_eq!(super::public(&h, &yuki()), Some(yukis));
        assert_eq!(super::public(&h, &mia()), None);
    }

    /// **A folder is named only by a plain id** (#2112, decision 6): never
    /// `.`, `..`, a `/`, a space or more than 64 characters, so a registry's
    /// odd id makes no key anywhere else.
    #[test]
    fn a_key_folder_is_named_only_by_a_plain_id() {
        for ok in ["yuki", "ali", "a-b_c", "9z", "ж"] {
            assert!(path_safe(ok), "{ok}");
        }
        for bad in [
            "",
            ".",
            "..",
            "../yuki",
            "a/b",
            "-yuki",
            "_yuki",
            "jo e",
            "yuki\0",
            &"a".repeat(65),
        ] {
            assert!(!path_safe(bad), "{bad:?}");
        }
        let h = home("signing-odd-id");
        assert!(make(&h, &HumanId("../yuki".into()), false, 1).is_err());
        assert!(!h.join("signing/yuki").exists());
        assert_eq!(
            key_facts(&h, &HumanId("..".into()), false, "x", "x"),
            serde_json::Value::Null
        );
    }

    /// Yuki's key as #2074 kept it: in `signing/service-list/`, made and then
    /// moved there, its inode returned.
    fn in_the_old_place(h: &Path) -> (String, u64) {
        use std::os::unix::fs::MetadataExt as _;
        let Make::Made(public) = make(h, &yuki(), true, 1).unwrap() else {
            panic!("made");
        };
        std::fs::create_dir_all(folder(h)).unwrap();
        for f in [KEY, PUBLIC, MADE] {
            std::fs::rename(kd(h).join(f), folder(h).join(f)).unwrap();
        }
        (
            public,
            std::fs::metadata(folder(h).join(KEY)).unwrap().ino(),
        )
    }

    /// **The operator's key is moved, not remade** (#2112 PR B, decision 6;
    /// rule 5): hard-linked into `people/yuki/`, the same file by inode, and
    /// gone from `service-list/`, with its public half and who made it. **The
    /// seed is never read**: with the old key unreadable, the move still
    /// works. A list signed after it verifies with the key as pinned. A
    /// second move finds nothing to do.
    #[test]
    fn the_operators_key_is_moved_by_link_and_keeps_its_public_half() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let h = home("signing-move");
        let (public, ino) = in_the_old_place(&h);
        assert_eq!(super::public(&h, &yuki()), None, "not moved yet");
        std::fs::set_permissions(folder(&h).join(KEY), std::fs::Permissions::from_mode(0o000))
            .unwrap();
        assert_eq!(move_the_operators_key(&h, &yuki()).unwrap(), Move::Moved);
        assert_eq!(std::fs::metadata(kd(&h).join(KEY)).unwrap().ino(), ino);
        for f in [KEY, PUBLIC, MADE] {
            assert!(!folder(&h).join(f).exists(), "{f} left in service-list/");
            assert!(kd(&h).join(f).exists(), "{f} not moved");
        }
        std::fs::set_permissions(kd(&h).join(KEY), std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(super::public(&h, &yuki()), Some(public.clone()));
        let list = b"{\"schema\":3}\n";
        let sig = sign(&h, &yuki(), &Checked::unchecked_for_a_test(list)).unwrap();
        let pin = vilago_core::ponto::published::Pinned::sshsig(
            vilago_core::ponto::published::key_from_hex(&public).unwrap(),
        );
        assert_eq!(
            vilago_core::ponto::published::verify_list(&[pin], list, sig.as_bytes()).unwrap(),
            0
        );
        assert_eq!(move_the_operators_key(&h, &yuki()).unwrap(), Move::Nothing);
    }

    /// **A move stopped halfway finishes** (decision 6): the key linked into
    /// `people/yuki/` and `public` already gone from `service-list/`, the next
    /// start finds the same file in both places and removes the old.
    #[test]
    fn a_move_stopped_halfway_finishes_at_the_next_start() {
        let h = home("signing-move-half");
        let (public, _) = in_the_old_place(&h);
        std::fs::hard_link(folder(&h).join(KEY), kd(&h).join(KEY)).unwrap();
        std::fs::rename(folder(&h).join(PUBLIC), kd(&h).join(PUBLIC)).unwrap();
        assert_eq!(move_the_operators_key(&h, &yuki()).unwrap(), Move::Moved);
        assert!(!folder(&h).join(KEY).exists());
        assert!(!folder(&h).join(MADE).exists());
        assert!(kd(&h).join(MADE).exists());
        assert_eq!(super::public(&h, &yuki()), Some(public));
    }

    /// **Two keys that differ change nothing** (decision 6): one in
    /// `service-list/` and another in `people/yuki/`, each left as it was,
    /// and said as [`Move::Differ`], every time.
    #[test]
    fn two_keys_that_differ_change_nothing() {
        let h = home("signing-move-differ");
        let (old, _) = in_the_old_place(&h);
        let Make::Made(new) = make(&h, &yuki(), true, 2).unwrap() else {
            panic!("another");
        };
        assert_ne!(old, new);
        let before = (
            std::fs::read(folder(&h).join(KEY)).unwrap(),
            std::fs::read(kd(&h).join(KEY)).unwrap(),
        );
        for _ in 0..2 {
            assert_eq!(move_the_operators_key(&h, &yuki()).unwrap(), Move::Differ);
        }
        assert_eq!(
            (
                std::fs::read(folder(&h).join(KEY)).unwrap(),
                std::fs::read(kd(&h).join(KEY)).unwrap()
            ),
            before
        );
        assert_eq!(public_file(&folder(&h)), Some(old));
        assert_eq!(super::public(&h, &yuki()), Some(new));
    }

    /// **An agent's id, as Ask me each time sends it**: letters, then a
    /// number.
    #[test]
    fn an_agent_id_is_letters_then_a_number() {
        for ok in ["j8", "cm3", "s12"] {
            assert!(is_agent_id(ok), "{ok}");
        }
        for bad in [
            "",
            "j",
            "8",
            "j8x",
            "J8",
            "../j8",
            "j-8",
            "jjjjjjjjjjjjjjj88",
        ] {
            assert!(!is_agent_id(bad), "{bad}");
        }
    }
}

/// **Setup's Signing key messages, end to end** (#2074 PR 1): real taps on
/// a seat card through `work::on_card_tap`.
#[cfg(test)]
mod end_to_end {
    use crate::approvals::deciding::answers_of_kind;
    use crate::hermetic::Install;
    use crate::keycard::end_to_end::{a_nonce, on_seat, seat_card};
    use base64::Engine as _;

    async fn install(tag: &str) -> Install {
        let i = Install::new(tag, &[("yuki", &["j1"]), ("mia", &["m3"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        for agent in ["j1", "m3"] {
            let (inst, _) = i.agent(agent);
            crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &inst.key(), &[])
                .await
                .unwrap();
        }
        i.deliver().await;
        i
    }

    async fn facts_of(i: &Install, agent: &str) -> serde_json::Value {
        let (inst, ctx) = i.agent(agent);
        let cfg = crate::providers::load_config(&i.home).unwrap();
        crate::agentcard::seat_facts(&i.home, &cfg, &i.st, &inst.key(), &ctx)
            .await
            .unwrap()
    }

    /// **A turn's environment never holds the key** (#2074): after it's made,
    /// the environment a turn's commands and its CLI's shell get, for the
    /// person's own turn and for somebody else's, has none of the seed's
    /// forms. Positive control: a credential the harness does give the
    /// person's own turn, the install's GitHub token, is there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turns_environment_never_holds_the_key() {
        let i = install("signing-env").await;
        let yuki = vilago_core::HumanId("yuki".into());
        super::make(&i.home, &yuki, true, 1).unwrap();
        let text = std::fs::read_to_string(super::key_folder(&i.home, &yuki).unwrap().join("key"))
            .unwrap();
        let seed = super::b64().decode(text.trim()).unwrap();
        let forms = [text.trim().to_string(), vilago_core::hex::encode(&seed)];
        let secrets = vilago_core::secrets::shared_dir(&i.home);
        std::fs::create_dir_all(&secrets).unwrap();
        std::fs::write(secrets.join("github"), "ghp_ENVMARKER\n").unwrap();
        let (inst, _) = i.agent("j1");
        let owner = vilago_tools::Requester::Owner;
        let other = vilago_tools::Requester::Other {
            address: "mia@example.org".into(),
            party: None,
        };
        for who in [&owner, &other] {
            for env in [
                crate::prompt::command_env(&i.home, &inst.key(), &i.st.registry, who),
                crate::prompt::cli_env(&i.home, &inst.key(), &i.st.registry, who),
            ] {
                for (name, value) in &env {
                    for form in &forms {
                        assert!(
                            !value.contains(form.as_str()),
                            "{who:?}: {name} holds the key"
                        );
                    }
                }
                if *who == owner {
                    assert!(
                        env.iter().any(|(_, v)| v.contains("ghp_ENVMARKER")),
                        "the instrument sees no credential at all"
                    );
                }
            }
        }
    }

    /// **Each person makes and forgets their own key, from their own seat
    /// card** (#2112 PR B): Mia's tap makes hers, and her facts carry its
    /// public half with no service list part (no `pinned`); Yuki's has none
    /// yet. Yuki's makes
    /// his, with the service list part; a second Make is refused. Mia's
    /// Forget naming Yuki's half forgets nothing; her Ask me each time is
    /// refused, since Always allow is the service list's, Yuki's. Yuki's Forget
    /// with the half his page shows forgets his, and Mia's stays.
    #[tokio::test(flavor = "multi_thread")]
    async fn each_persons_seat_card_makes_and_forgets_their_own_key() {
        let i = install("signing-e2e").await;
        let (yuki, mia) = (
            vilago_core::HumanId("yuki".into()),
            vilago_core::HumanId("mia".into()),
        );
        assert_eq!(facts_of(&i, "j1").await["signing"], serde_json::Value::Null);
        assert_eq!(facts_of(&i, "m3").await["signing"], serde_json::Value::Null);

        let make = || serde_json::json!({"v": 1, "kind": "signing.make", "request": a_nonce()});
        let (macc, mmsg) = seat_card(&i, "mia");
        on_seat(&i, macc, mmsg, make()).await;
        let said = answers_of_kind(&i, macc, mmsg, "signing.result").await;
        let last = said.last().expect("an answer to Mia");
        assert_eq!(last["ok"], true, "{last}");
        let mias = super::public(&i.home, &mia).expect("Mia's key");
        let f = facts_of(&i, "m3").await;
        assert_eq!(f["signing"]["public"], mias.as_str());
        assert!(f["signing"].get("pinned").is_none(), "{f}");
        assert_eq!(
            facts_of(&i, "j1").await["signing"],
            serde_json::Value::Null,
            "Mia's key on Yuki's card"
        );

        let (acc, msg) = seat_card(&i, "yuki");
        on_seat(&i, acc, msg, make()).await;
        let said = answers_of_kind(&i, acc, msg, "signing.result").await;
        let last = said.last().expect("an answer to Yuki");
        assert_eq!(last["ok"], true, "{last}");
        let public = super::public(&i.home, &yuki).expect("a key");
        assert_ne!(public, mias);
        let f = facts_of(&i, "j1").await;
        assert_eq!(f["signing"]["public"], public.as_str());
        assert_eq!(f["signing"]["pinned"], false);
        assert_eq!(facts_of(&i, "m3").await["signing"]["public"], mias.as_str());

        on_seat(&i, acc, msg, make()).await;
        let said = answers_of_kind(&i, acc, msg, "signing.result").await;
        assert_eq!(said.last().unwrap()["ok"], false, "made twice");
        assert_eq!(super::public(&i.home, &yuki), Some(public.clone()));

        let forget = |public: &str| serde_json::json!({"v": 1, "kind": "signing.forget", "request": a_nonce(), "public": public});
        on_seat(&i, macc, mmsg, forget(&public)).await;
        let said = answers_of_kind(&i, macc, mmsg, "signing.result").await;
        assert_eq!(
            said.last().unwrap()["said"],
            "That isn't your key any more, so nothing was forgotten."
        );
        assert_eq!(
            super::public(&i.home, &yuki),
            Some(public.clone()),
            "Mia forgot Yuki's"
        );
        let again = serde_json::json!({"v": 1, "kind": "signing.ask_again", "request": a_nonce(), "agent": "j1"});
        on_seat(&i, macc, mmsg, again).await;
        let said = answers_of_kind(&i, macc, mmsg, "signing.result").await;
        assert_eq!(said.last().unwrap()["ok"], false);
        assert!(
            said.last().unwrap()["said"]
                .as_str()
                .unwrap()
                .starts_with("Only Yuki can do this"),
            "{:?}",
            said.last()
        );
        on_seat(&i, acc, msg, forget(&"0".repeat(64))).await;
        let said = answers_of_kind(&i, acc, msg, "signing.result").await;
        assert_eq!(
            said.last().unwrap()["said"],
            "That isn't your key any more, so nothing was forgotten."
        );
        on_seat(&i, acc, msg, forget(&public)).await;
        let said = answers_of_kind(&i, acc, msg, "signing.result").await;
        assert_eq!(said.last().unwrap()["ok"], true, "{:?}", said.last());
        assert_eq!(facts_of(&i, "j1").await["signing"], serde_json::Value::Null);
        assert_eq!(
            super::public(&i.home, &mia),
            Some(mias),
            "Yuki forgot Mia's"
        );
    }

    /// **Two keys that differ are said in the operator's chat** (#2112 PR B,
    /// decision 6), with nothing moved: the key in `service-list/` and
    /// another in Yuki's folder both stay, and Yuki hears it from his first
    /// agent.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_keys_at_boot_are_said_in_the_operators_chat() {
        let i = install("signing-boot-differ").await;
        let yuki = vilago_core::HumanId("yuki".into());
        let dm = i.one_to_one("yuki", "j1").await;
        super::make(&i.home, &yuki, true, 1).unwrap();
        let mine = super::key_folder(&i.home, &yuki).unwrap();
        let old = super::folder(&i.home);
        std::fs::create_dir_all(&old).unwrap();
        for f in ["key", "public", "made.json"] {
            std::fs::rename(mine.join(f), old.join(f)).unwrap();
        }
        super::make(&i.home, &yuki, true, 2).unwrap();
        super::move_at_boot(vilago_home::here::Here::new(&i.home, &i.accounts, &i.st)).await;
        i.deliver().await;
        assert!(old.join("key").exists() && mine.join("key").exists());
        let told: Vec<String> = i
            .texts("yuki", dm)
            .await
            .into_iter()
            .filter(|t| t.contains("two signing keys"))
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
    }
}

/// **`sign_service_list`, end to end** (#2074 PR 3): the tool as a turn
/// calls it, its card, the yes and Always allow, with a test's own pinned
/// key and live list.
#[cfg(test)]
mod signing_a_list {
    use crate::hermetic::Install;
    use crate::service_list::Live;
    use serde_json::json;
    use vilago_core::actions::{Action, ServiceListSign};
    use vilago_core::ponto::published::{self, List, SERIAL};
    use vilago_core::{ConvId, HumanId};
    use vilago_tools::{Outcome, Registry, Requester};

    async fn install(tag: &str) -> Install {
        install_with(tag, &[("yuki", &["j1"]), ("mia", &["m3"])]).await
    }

    async fn install_with(tag: &str, people: &[(&str, &[&str])]) -> Install {
        let i = Install::new(tag, people).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        super::make(&i.home, &HumanId("yuki".into()), true, 1).unwrap();
        let public = super::public(&i.home, &HumanId("yuki".into())).unwrap();
        super::pin_for_test(&i.home, published::key_from_hex(&public).unwrap());
        super::live_for_test(&i.home, || Ok(Live::None));
        i
    }

    fn yukis_chat(i: &Install, agent: &str) -> ConvId {
        let (a, _) = i.agent(agent);
        crate::rooms::seat_of(&i.st.registry, &a.key()).unwrap()
    }

    fn now() -> String {
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }

    /// This build's own list at `serial`, changed by `f`.
    fn list(serial: u64, f: impl FnOnce(&mut List)) -> Vec<u8> {
        let mut l: List = published::read(&published::export(serial, &now()).unwrap()).unwrap();
        f(&mut l);
        serde_json::to_vec_pretty(&l).unwrap()
    }

    /// `bytes` as `agent`'s `v1.json`, then `sign_service_list` called on it,
    /// in `conv`, for `requester`.
    fn sign(
        i: &Install,
        agent: &str,
        conv: &ConvId,
        requester: Requester,
        bytes: &[u8],
    ) -> Outcome {
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let ctx = i.tool_ctx(agent, requester, conv, Some(&cfg));
        std::fs::create_dir_all(&ctx.workspace).unwrap();
        std::fs::write(ctx.workspace.join("v1.json"), bytes).unwrap();
        Registry::standard().call(&ctx, "sign_service_list", &json!({"path": "v1.json"}))
    }

    fn workspace(i: &Install, agent: &str) -> std::path::PathBuf {
        let cfg = crate::providers::load_config(&i.home).unwrap();
        i.tool_ctx(agent, Requester::Owner, &yukis_chat(i, agent), Some(&cfg))
            .workspace
    }

    fn said(o: &Outcome) -> &str {
        match o {
            Outcome::Ok(s) => s,
            Outcome::Refused { reason } | Outcome::Failed { reason } => reason,
        }
    }

    fn waiting(i: &Install) -> Vec<vilago_core::proposals::Proposal<Action>> {
        vilago_core::OwnerActions::open(&i.home)
            .unwrap()
            .live()
            .unwrap()
            .into_iter()
            .filter(|p| matches!(p.what, Action::ServiceListSign(_)))
            .collect()
    }

    /// Carry out every approved action, as the loop does, off the runtime.
    async fn carry_out(i: &Install) -> Vec<Result<String, String>> {
        let home = i.home.clone();
        tokio::task::spawn_blocking(move || {
            let store = vilago_core::OwnerActions::open(&home).unwrap();
            for p in store.pending().unwrap() {
                crate::questions::run_action(&home, &p).unwrap();
            }
            store
                .unannounced()
                .unwrap()
                .into_iter()
                .map(|d| {
                    store.announced(d.request).unwrap();
                    d.result
                })
                .collect()
        })
        .await
        .unwrap()
    }

    /// **A list is asked about on a card, and signed on its operator's yes**
    /// (the plan's sections 2 and 3): the card says the serial, what it
    /// changes against what, its size and hash, and offers Always allow. The
    /// yes writes `v1.json.sshsig` beside the file, which `published::verify_list`
    /// takes with the install's key, records the signing, and keeps the list
    /// as the last signed. The kept bytes go.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_list_is_signed_on_its_operators_yes_and_its_signature_verifies() {
        let i = install("sl-yes").await;
        let bytes = list(SERIAL, |_| {});
        let o = sign(&i, "j1", &yukis_chat(&i, "j1"), Requester::Owner, &bytes);
        assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
        let w = waiting(&i);
        assert_eq!(w.len(), 1);
        let q = vilago_core::Questions::open(&i.home)
            .unwrap()
            .find_ref(&format!("actions:{}", w[0].seq))
            .unwrap()
            .unwrap()
            .0;
        let card = crate::questions::asking(&i.home, &i.st, &q);
        assert!(
            card.body.contains(&format!(
                "sign the service list v1.json, at serial {SERIAL}"
            )),
            "{}",
            card.body
        );
        assert!(
            card.body.contains("Against this build's own list:"),
            "{}",
            card.body
        );
        assert!(card
            .body
            .contains("- No change but the serial and the date."));
        assert_eq!(card.yes, "Sign it");
        assert!(
            card.always
                .as_deref()
                .is_some_and(|a| a.contains("without asking me")),
            "{:?}",
            card.always
        );
        let store = vilago_core::OwnerActions::open(&i.home).unwrap();
        store.asked(w[0].seq, 1).unwrap();
        store
            .answer(w[0].seq, &HumanId("yuki".into()), true)
            .unwrap();
        let done = carry_out(&i).await;
        assert!(
            done[0]
                .as_ref()
                .is_ok_and(|s| s.contains(&format!("at serial {SERIAL}"))),
            "{done:?}"
        );
        let sig = std::fs::read(workspace(&i, "j1").join("v1.json.sshsig")).unwrap();
        let key =
            published::key_from_hex(&super::public(&i.home, &HumanId("yuki".into())).unwrap())
                .unwrap();
        published::verify_list(&[published::Pinned::sshsig(key)], &bytes, &sig).unwrap();
        let dir = super::folder(&i.home);
        assert_eq!(super::last(&dir).map(|(s, _)| s), Some(SERIAL));
        assert_eq!(std::fs::read(dir.join("last/v1.json")).unwrap(), bytes);
        assert!(
            std::fs::read_dir(dir.join("asked"))
                .unwrap()
                .next()
                .is_none(),
            "the kept list stays"
        );
    }

    /// **What isn't the next list, or isn't a list, is refused before any
    /// card** (section 2's checks), each saying why: not a list, a serial
    /// that isn't the next one -- below it, above it, or below the live
    /// list's -- a looser list, a character that shows as nothing, a list
    /// issued two days ago, and a live list that can't be seen.
    #[tokio::test(flavor = "multi_thread")]
    async fn whats_not_the_next_list_is_refused_before_any_card() {
        let i = install("sl-refused").await;
        let chat = yukis_chat(&i, "j1");
        let cases: Vec<(Vec<u8>, &str)> = vec![
            (b"not a list".to_vec(), "isn't a service list"),
            (list(SERIAL - 1, |_| {}), "only"),
            (list(SERIAL + 1, |_| {}), "only"),
            (
                list(SERIAL, |l| {
                    let g = l
                        .entries
                        .iter_mut()
                        .find(|e| e.id().as_str() == "github")
                        .unwrap();
                    g.description.always_ask.clear();
                }),
                "looser",
            ),
            (
                list(SERIAL, |l| l.entries[0].description.about.push('\u{200B}')),
                "show as nothing",
            ),
            (
                list(SERIAL, |l| l.issued_at = "2026-01-01T00:00:00Z".into()),
                "more than a day",
            ),
        ];
        for (bytes, why) in cases {
            let o = sign(&i, "j1", &chat, Requester::Owner, &bytes);
            assert!(matches!(o, Outcome::Refused { .. }), "{why}: {o:?}");
            assert!(said(&o).contains(why), "{why}: {}", said(&o));
        }
        // The live list's serial is a floor, read from a list this build
        // doesn't read too.
        super::live_for_test(&i.home, || Ok(Live::Serial(SERIAL + 5)));
        let o = sign(&i, "j1", &chat, Requester::Owner, &list(SERIAL, |_| {}));
        assert!(
            said(&o).contains(&format!("only {} is next", SERIAL + 6)),
            "{}",
            said(&o)
        );
        super::live_for_test(&i.home, || Err("vilago.dev didn't answer".into()));
        let o = sign(&i, "j1", &chat, Requester::Owner, &list(SERIAL, |_| {}));
        assert!(
            said(&o).contains("vilago.dev didn't answer"),
            "{}",
            said(&o)
        );
        assert!(waiting(&i).is_empty(), "a card was put up");
        // Positive control: the next list, checked against nothing live,
        // gets its card.
        super::live_for_test(&i.home, || Ok(Live::None));
        let o = sign(&i, "j1", &chat, Requester::Owner, &list(SERIAL, |_| {}));
        assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
    }

    /// **Not pinned, nothing signed** (check 2): an install whose key isn't
    /// in the build's pins is refused, saying a release has to pin it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_the_build_doesnt_pin_signs_nothing() {
        let i = Install::new("sl-unpinned", &[("yuki", &["j1"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        super::make(&i.home, &HumanId("yuki".into()), true, 1).unwrap();
        super::live_for_test(&i.home, || Ok(Live::None));
        let o = sign(
            &i,
            "j1",
            &yukis_chat(&i, "j1"),
            Requester::Owner,
            &list(SERIAL, |_| {}),
        );
        assert!(said(&o).contains("isn't pinned"), "{o:?}");
        assert!(waiting(&i).is_empty());
    }

    /// **Only the operator's own agent, in their one-to-one, on their own
    /// turn** (section 2): refused in a group, in a turn somebody else asked
    /// for, and for another person's agent.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_the_operators_own_turn_in_their_one_to_one_may_ask() {
        let i = install("sl-who").await;
        let bytes = list(SERIAL, |_| {});
        let o = sign(
            &i,
            "j1",
            &ConvId("crew-group".into()),
            Requester::Owner,
            &bytes,
        );
        assert!(said(&o).contains("one-to-one"), "{o:?}");
        let o = sign(
            &i,
            "j1",
            &yukis_chat(&i, "j1"),
            Requester::Other {
                address: "mia@example.org".into(),
                party: None,
            },
            &bytes,
        );
        assert!(matches!(o, Outcome::Refused { .. }), "{o:?}");
        let o = sign(&i, "m3", &yukis_chat(&i, "m3"), Requester::Owner, &bytes);
        assert!(matches!(o, Outcome::Refused { .. }), "{o:?}");
        assert!(waiting(&i).is_empty());
    }

    /// **A file changed after the card leaves no signature** (section 3):
    /// what's signed is what was shown, and a `.sig` beside other bytes is
    /// removed, saying so.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_changed_after_the_card_leaves_no_signature() {
        let i = install("sl-changed").await;
        let o = sign(
            &i,
            "j1",
            &yukis_chat(&i, "j1"),
            Requester::Owner,
            &list(SERIAL, |_| {}),
        );
        assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
        std::fs::write(workspace(&i, "j1").join("v1.json"), b"something else").unwrap();
        let w = waiting(&i);
        let store = vilago_core::OwnerActions::open(&i.home).unwrap();
        store.asked(w[0].seq, 1).unwrap();
        store
            .answer(w[0].seq, &HumanId("yuki".into()), true)
            .unwrap();
        let done = carry_out(&i).await;
        assert!(
            done[0]
                .as_ref()
                .is_err_and(|e| e.contains("changed after it was asked for")),
            "{done:?}"
        );
        assert!(!workspace(&i, "j1").join("v1.json.sshsig").exists());
        // **Its serial is used** (j2's 4 on #2095): the ledger came first.
        assert!(
            done[0]
                .as_ref()
                .is_err_and(|e| e.contains(&format!("Serial {SERIAL} is used"))),
            "{done:?}"
        );
        assert_eq!(
            super::last(&super::folder(&i.home)).map(|(s, _)| s),
            Some(SERIAL),
            "not in the ledger"
        );
    }

    /// **Always allow** (section 3): the card's third answer keeps it for
    /// that agent. Then a list that only adds an entry is signed with no card,
    /// and its line says what it changed; a looser one is still refused; and
    /// one that changes a key page still gets a card, saying why.
    #[tokio::test(flavor = "multi_thread")]
    async fn always_allow_signs_with_no_card_but_never_what_moves_people() {
        let i = install("sl-always").await;
        let chat = yukis_chat(&i, "j1");
        let o = sign(&i, "j1", &chat, Requester::Owner, &list(SERIAL, |_| {}));
        assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
        let w = waiting(&i);
        let store = vilago_core::OwnerActions::open(&i.home).unwrap();
        store.asked(w[0].seq, 1).unwrap();
        let (outcome, said_back) = crate::approvals::decide_from_card(
            &i.home,
            &i.st,
            &HumanId("yuki".into()),
            &format!("actions:{}", w[0].seq),
            true,
            true,
        );
        assert_eq!(outcome, crate::approvals::ALLOWED, "{said_back}");
        assert!(
            said_back.contains("signs lists like this without asking you"),
            "{said_back}"
        );
        carry_out(&i).await;
        assert!(super::always_allows(
            &i.home,
            &vilago_core::AgentId("j1".into())
        ));

        // A new entry: signed with no card, and said.
        let added = list(SERIAL + 1, |l| {
            let mut e = l
                .entries
                .iter()
                .find(|e| e.id().as_str() == "todoist")
                .unwrap()
                .clone();
            e.description.id = vilago_core::ponto::Id::parse("todo-two").unwrap();
            e.description.name = "Todo Two".into();
            e.description.placeholder.env = vec!["TODO_TWO_TOKEN".into()];
            l.entries.push(e);
        });
        let o = sign(&i, "j1", &chat, Requester::Owner, &added);
        assert!(said(&o).contains("with no card"), "{o:?}");
        assert!(waiting(&i).is_empty(), "a card was put up");
        let done = carry_out(&i).await;
        let line = done[0].as_ref().unwrap();
        assert!(line.contains("without asking, as you said"), "{line}");
        assert!(line.contains("Adds Todo Two"), "{line}");
        assert!(line.contains("Ask me each time"), "{line}");

        // Looser: refused, Always allow or not.
        let looser = list(SERIAL + 2, |l| {
            let g = l
                .entries
                .iter_mut()
                .find(|e| e.id().as_str() == "github")
                .unwrap();
            g.description.always_ask.clear();
        });
        let o = sign(&i, "j1", &chat, Requester::Owner, &looser);
        assert!(said(&o).contains("looser"), "{o:?}");

        // A key page: a card, saying why it asks.
        let page = list(SERIAL + 2, |l| {
            let g = l
                .entries
                .iter_mut()
                .find(|e| e.id().as_str() == "github")
                .unwrap();
            g.key_page = "https://github.example.org/settings/tokens".into();
        });
        let o = sign(&i, "j1", &chat, Requester::Owner, &page);
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let w = waiting(&i);
        let Action::ServiceListSign(ServiceListSign {
            asked_though_always,
            ..
        }) = &w[0].what
        else {
            unreachable!()
        };
        assert!(asked_though_always);
        let q = vilago_core::Questions::open(&i.home)
            .unwrap()
            .find_ref(&format!("actions:{}", w[0].seq))
            .unwrap()
            .unwrap()
            .0;
        let card = crate::questions::asking(&i.home, &i.st, &q);
        assert!(
            card.body
                .starts_with("This one changes where people go for their key"),
            "{}",
            card.body
        );
        assert!(
            card.body.contains("Changes GitHub's key page"),
            "{}",
            card.body
        );
    }

    /// Yuki's yes to every card waiting.
    fn yes_to_all(i: &Install) {
        let store = vilago_core::OwnerActions::open(&i.home).unwrap();
        for w in waiting(i) {
            store.asked(w.seq, 1).unwrap();
            store.answer(w.seq, &HumanId("yuki".into()), true).unwrap();
        }
    }

    /// **Two signings at once sign one** (j2's 4 on #2095): two cards for
    /// the same serial, both said yes to, carried out side by side with a
    /// pause after the checks. One signs; the other, checked once the first
    /// is in the ledger, isn't the next serial.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_signings_at_once_sign_one_and_the_other_isnt_next() {
        let i = install_with("sl-two", &[("yuki", &["j1", "j2"]), ("mia", &["m3"])]).await;
        for a in ["j1", "j2"] {
            let o = sign(
                &i,
                a,
                &yukis_chat(&i, a),
                Requester::Owner,
                &list(SERIAL, |_| {}),
            );
            assert!(said(&o).contains("is asked on a card"), "{a}: {o:?}");
        }
        yes_to_all(&i);
        *super::for_tests(&i.home).after_checks.lock().unwrap() =
            Some(std::time::Duration::from_millis(600));
        let store = vilago_core::OwnerActions::open(&i.home).unwrap();
        let pending = store.pending().unwrap();
        assert_eq!(pending.len(), 2);
        let runs: Vec<_> = pending
            .into_iter()
            .map(|p| {
                let home = i.home.clone();
                tokio::task::spawn_blocking(move || {
                    crate::questions::run_action(&home, &p).unwrap();
                })
            })
            .collect();
        for r in runs {
            r.await.unwrap();
        }
        let results: Vec<Result<String, String>> = store
            .unannounced()
            .unwrap()
            .into_iter()
            .map(|d| d.result)
            .collect();
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            1,
            "{results:?}"
        );
        assert!(
            results.iter().any(|r| r
                .as_ref()
                .is_err_and(|e| e.contains(&format!("only {} is next", SERIAL + 1)))),
            "{results:?}"
        );
        let ledger = std::fs::read_to_string(super::folder(&i.home).join(super::SIGNED)).unwrap();
        assert_eq!(ledger.lines().count(), 1, "{ledger}");
    }

    /// **The ledger before the signature** (j2's 4 on #2095): where the
    /// `.sig` can't be written, the signing is in the ledger already, its
    /// serial used, and that's said.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_ledger_comes_before_the_signature() {
        let i = install("sl-ledger").await;
        let o = sign(
            &i,
            "j1",
            &yukis_chat(&i, "j1"),
            Requester::Owner,
            &list(SERIAL, |_| {}),
        );
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        std::fs::create_dir_all(workspace(&i, "j1").join("v1.json.sshsig")).unwrap();
        yes_to_all(&i);
        let done = carry_out(&i).await;
        assert!(
            done[0].as_ref().is_err_and(|e| e.contains(&format!(
                "signed at serial {SERIAL}, and recorded, but v1.json.sshsig couldn't be written"
            ))),
            "{done:?}"
        );
        assert_eq!(
            super::last(&super::folder(&i.home)).map(|(s, _)| s),
            Some(SERIAL)
        );
    }

    /// **No new ask while a signing is approved and not settled** (j2's 4 on
    /// #2095): its serial isn't in the ledger yet.
    #[tokio::test(flavor = "multi_thread")]
    async fn no_ask_while_a_signing_is_approved_and_not_settled() {
        let i = install("sl-settling").await;
        let chat = yukis_chat(&i, "j1");
        let o = sign(&i, "j1", &chat, Requester::Owner, &list(SERIAL, |_| {}));
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        yes_to_all(&i);
        let o = sign(&i, "j1", &chat, Requester::Owner, &list(SERIAL, |_| {}));
        assert!(said(&o).contains("A list is being signed now"), "{o:?}");
        assert!(waiting(&i).is_empty());
    }

    /// **Under Always allow, judged again at the carry-out** (j2's 8 on
    /// #2095): the live list moved between the ask and the signing, so the
    /// same bytes now remove an entry it has. It isn't signed: it's put on a
    /// card, saying why.
    #[tokio::test(flavor = "multi_thread")]
    async fn under_always_allow_a_list_that_now_moves_people_goes_on_a_card() {
        let i = install("sl-rejudge").await;
        super::allow_always(&i.home, &vilago_core::AgentId("j1".into())).unwrap();
        let chat = yukis_chat(&i, "j1");
        let o = sign(&i, "j1", &chat, Requester::Owner, &list(SERIAL, |_| {}));
        assert!(said(&o).contains("with no card"), "{o:?}");
        let with_three = list(SERIAL - 1, |l| {
            let mut e = l
                .entries
                .iter()
                .find(|e| e.id().as_str() == "todoist")
                .unwrap()
                .clone();
            e.description.id = vilago_core::ponto::Id::parse("todo-three").unwrap();
            e.description.name = "Todo Three".into();
            e.description.placeholder.env = vec!["TODO_THREE_TOKEN".into()];
            l.entries.push(e);
        });
        let live = published::read(&with_three).unwrap();
        super::live_for_test(&i.home, move || Ok(Live::List(live.clone())));
        let done = carry_out(&i).await;
        assert!(
            done[0]
                .as_ref()
                .is_ok_and(|s| s.starts_with("Not signed yet") && s.contains("on a card")),
            "{done:?}"
        );
        assert_eq!(super::last(&super::folder(&i.home)), None, "signed");
        let w = waiting(&i);
        let Action::ServiceListSign(a) = &w[0].what else {
            unreachable!()
        };
        assert!(a.asked_though_always && !a.always, "{a:?}");
        assert!(
            a.changes
                .iter()
                .any(|c| c.starts_with("Against the live list (serial ")
                    && c.contains("): Removes Todo Three")),
            "{:?}",
            a.changes
        );
    }

    /// **A turn that read what others wrote gets a card under Always allow**
    /// (j2's 9 on #2095), saying so.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_that_read_others_writing_is_asked_on_a_card() {
        let i = install("sl-others").await;
        super::allow_always(&i.home, &vilago_core::AgentId("j1".into())).unwrap();
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let ctx = i.tool_ctx("j1", Requester::Owner, &yukis_chat(&i, "j1"), Some(&cfg));
        crate::held::read_untrusted(&ctx.turn);
        std::fs::create_dir_all(&ctx.workspace).unwrap();
        std::fs::write(ctx.workspace.join("v1.json"), list(SERIAL, |_| {})).unwrap();
        let o = Registry::standard().call(&ctx, "sign_service_list", &json!({"path": "v1.json"}));
        assert!(
            said(&o).contains("this turn read what other people wrote"),
            "{o:?}"
        );
        let w = waiting(&i);
        let q = vilago_core::Questions::open(&i.home)
            .unwrap()
            .find_ref(&format!("actions:{}", w[0].seq))
            .unwrap()
            .unwrap()
            .0;
        let card = crate::questions::asking(&i.home, &i.st, &q);
        assert!(
            card.body
                .starts_with("The turn that asked read what other people wrote"),
            "{}",
            card.body
        );
    }

    /// **A key page whose host isn't plain ASCII is refused, named** (j2's 3
    /// on #2095): `gіthub.com`, its `і` Cyrillic, named as such (j2's 2 on
    /// #2109).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_page_whose_host_isnt_ascii_is_refused() {
        let i = install("sl-ascii").await;
        let bytes = list(SERIAL, |l| {
            let g = l
                .entries
                .iter_mut()
                .find(|e| e.id().as_str() == "github")
                .unwrap();
            g.key_page = "https://gіthub.com/settings/tokens".into();
        });
        let o = sign(&i, "j1", &yukis_chat(&i, "j1"), Requester::Owner, &bytes);
        assert!(
            said(&o).contains(
                "GitHub's address https://gіthub.com/settings/tokens (і is U+0456, Cyrillic) has \
                 letters that aren't plain ASCII"
            ),
            "{o:?}"
        );
        assert!(waiting(&i).is_empty());
    }

    /// **A list before this build's serial doesn't hold a new one back**
    /// (j2's 6 on #2095): the last this key signed, at the serial before,
    /// always asked at a route this build's own list doesn't; a list at
    /// this build's serial without it is still asked about. A later one's
    /// serial still sets the floor.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_list_before_this_builds_serial_doesnt_hold_a_new_one_back() {
        let i = install("sl-older").await;
        let older = list(SERIAL - 1, |l| {
            let g = l
                .entries
                .iter_mut()
                .find(|e| e.id().as_str() == "github")
                .unwrap();
            g.description.always_ask.push("DELETE /user/repos/x".into());
        });
        let last = super::folder(&i.home).join(super::LAST);
        std::fs::create_dir_all(&last).unwrap();
        std::fs::write(last.join(published::LIST), &older).unwrap();
        let o = sign(
            &i,
            "j1",
            &yukis_chat(&i, "j1"),
            Requester::Owner,
            &list(SERIAL, |_| {}),
        );
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let i2 = install("sl-older-floor").await;
        let last2 = super::folder(&i2.home).join(super::LAST);
        std::fs::create_dir_all(&last2).unwrap();
        std::fs::write(last2.join(published::LIST), list(SERIAL + 3, |_| {})).unwrap();
        let o2 = sign(
            &i2,
            "j1",
            &yukis_chat(&i2, "j1"),
            Requester::Owner,
            &list(SERIAL, |_| {}),
        );
        assert!(
            said(&o2).contains(&format!("only {} is next", SERIAL + 4)),
            "the floor: {o2:?}"
        );
    }

    /// **Verified with the pinned keys before anything is kept** (j2's 7 on
    /// #2095): a key file that isn't the pinned one's, as a Make racing a
    /// yes could leave, signs nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_signature_the_pinned_keys_dont_verify_is_never_kept() {
        let i = install("sl-verify").await;
        let o = sign(
            &i,
            "j1",
            &yukis_chat(&i, "j1"),
            Requester::Owner,
            &list(SERIAL, |_| {}),
        );
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let other = vilago_core::test_support::scratch("sl-verify-other");
        super::make(&other, &HumanId("yuki".into()), true, 1).unwrap();
        std::fs::copy(
            super::key_folder(&other, &HumanId("yuki".into()))
                .unwrap()
                .join(super::KEY),
            super::key_folder(&i.home, &HumanId("yuki".into()))
                .unwrap()
                .join(super::KEY),
        )
        .unwrap();
        yes_to_all(&i);
        let done = carry_out(&i).await;
        assert!(
            done[0]
                .as_ref()
                .is_err_and(|e| e.contains("isn't the one this build pins")),
            "{done:?}"
        );
        assert!(!workspace(&i, "j1").join("v1.json.sshsig").exists());
        assert_eq!(super::last(&super::folder(&i.home)), None);
    }

    /// **A kept list stays while a card asks for the same bytes** (j2's nit
    /// on #2095), and goes once none does.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_kept_list_stays_while_a_card_asks_for_it() {
        let i = install("sl-kept").await;
        let o = sign(
            &i,
            "j1",
            &yukis_chat(&i, "j1"),
            Requester::Owner,
            &list(SERIAL, |_| {}),
        );
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let w = waiting(&i);
        let Action::ServiceListSign(a) = &w[0].what else {
            unreachable!()
        };
        let kept = super::folder(&i.home).join(super::ASKED).join(&a.sha256);
        let store = vilago_core::OwnerActions::open(&i.home).unwrap();
        super::drop_kept(&i.home, &store, &a.sha256, 0);
        assert!(kept.exists(), "dropped while a card asks for it");
        store.asked(w[0].seq, 1).unwrap();
        store
            .answer(w[0].seq, &HumanId("yuki".into()), false)
            .unwrap();
        super::drop_kept(&i.home, &store, &a.sha256, 0);
        assert!(!kept.exists());
    }

    /// **A card shows at most forty changes, the rest counted** (j2's nit
    /// on #2095); what moves people comes first, as `published::changes`
    /// puts it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cards_changes_are_capped_and_counted() {
        let i = install("sl-cap").await;
        let o = sign(
            &i,
            "j1",
            &yukis_chat(&i, "j1"),
            Requester::Owner,
            &list(SERIAL, |_| {}),
        );
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let Action::ServiceListSign(a) = &waiting(&i)[0].what else {
            unreachable!()
        };
        let many = ServiceListSign {
            changes: (0..50).map(|n| format!("Change {n}.")).collect(),
            ..a.clone()
        };
        let shown = many.changes_said();
        assert_eq!(
            shown.lines().count(),
            vilago_core::actions::CHANGES_SHOWN + 1
        );
        assert!(shown.starts_with("- Change 0."), "{shown}");
        assert!(
            shown.ends_with("- And 10 more changes, not shown here: the list's diff has them all."),
            "{shown}"
        );
    }

    /// **Judged against this build's own list too** (j2's 4 on #2103):
    /// after a release, the live list is older, and lacks Todoist. A list
    /// that changes Todoist's key page is a clean "Adds" against it, but
    /// moves people against this build's own, so it's asked on a card under
    /// Always allow, said against the newest.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_list_is_judged_against_this_builds_own_list_too() {
        let i = install("sl-own").await;
        super::allow_always(&i.home, &vilago_core::AgentId("j1".into())).unwrap();
        let older = published::read(&list(SERIAL - 1, |l| {
            l.entries.retain(|e| e.id().as_str() != "todoist")
        }))
        .unwrap();
        super::live_for_test(&i.home, move || Ok(Live::List(older.clone())));
        let page = list(SERIAL, |l| {
            let t = l
                .entries
                .iter_mut()
                .find(|e| e.id().as_str() == "todoist")
                .unwrap();
            t.key_page = "https://todoist.example.org/keys".into();
        });
        let o = sign(&i, "j1", &yukis_chat(&i, "j1"), Requester::Owner, &page);
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let w = waiting(&i);
        let Action::ServiceListSign(a) = &w[0].what else {
            unreachable!()
        };
        assert!(a.asked_though_always && !a.always, "{a:?}");
        assert_eq!(a.against, "this build's own list");
        assert!(
            a.changes
                .iter()
                .any(|c| c.starts_with("Changes Todoist's key page")),
            "{:?}",
            a.changes
        );
    }

    /// `github`'s entry in `l`.
    fn github(l: &mut List) -> &mut vilago_core::ponto::catalog::Entry {
        l.entries
            .iter_mut()
            .find(|e| e.id().as_str() == "github")
            .unwrap()
    }

    /// **A move Yuki said yes to isn't asked again** (j2's 5 on #2105): a
    /// list that changed GitHub's key page was signed on his yes. The next,
    /// which only changes its words, goes under Always allow with no card:
    /// this build's own list, at or below the last signed, was judged then.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_move_yuki_said_yes_to_isnt_asked_again() {
        let i = install("sl-again").await;
        super::allow_always(&i.home, &vilago_core::AgentId("j1".into())).unwrap();
        let chat = yukis_chat(&i, "j1");
        let page = "https://github.example.org/settings/tokens";
        let moved = list(SERIAL, |l| github(l).key_page = page.into());
        let o = sign(&i, "j1", &chat, Requester::Owner, &moved);
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        yes_to_all(&i);
        let done = carry_out(&i).await;
        assert!(done[0].is_ok(), "{done:?}");
        assert_eq!(
            super::last(&super::folder(&i.home)).map(|(s, _)| s),
            Some(SERIAL)
        );
        let words = list(SERIAL + 1, |l| {
            let g = github(l);
            g.key_page = page.into();
            g.description.about = "Your code, and its issues.".into();
        });
        let o = sign(&i, "j1", &chat, Requester::Owner, &words);
        assert!(said(&o).contains("with no card"), "{o:?}");
        assert!(waiting(&i).is_empty(), "a card was put up");
    }

    /// **Prose with curly quotes signs, and only plain words go without a
    /// card** (j2's 1 and 3 on #2105): `Click “Generate token.”` signs under
    /// Always allow with no card; `Like Cal.com’s keys.` signs too, on a
    /// card that names the link (split at the `’` since #2109).
    #[tokio::test(flavor = "multi_thread")]
    async fn curly_prose_signs_and_only_plain_words_go_without_a_card() {
        let i = install("sl-prose").await;
        super::allow_always(&i.home, &vilago_core::AgentId("j1".into())).unwrap();
        let chat = yukis_chat(&i, "j1");
        let click = " Click “Generate token.”";
        let curly = list(SERIAL, |l| github(l).key_how += click);
        let o = sign(&i, "j1", &chat, Requester::Owner, &curly);
        assert!(said(&o).contains("with no card"), "{o:?}");
        let done = carry_out(&i).await;
        assert!(
            done[0]
                .as_ref()
                .is_ok_and(|s| s.contains("without asking, as you said")),
            "{done:?}"
        );
        let cal = list(SERIAL + 1, |l| {
            github(l).key_how += &format!("{click} Like Cal.com’s keys.")
        });
        let o = sign(&i, "j1", &chat, Requester::Owner, &cal);
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let w = waiting(&i);
        let Action::ServiceListSign(a) = &w[0].what else {
            unreachable!()
        };
        assert!(
            a.changes
                .iter()
                .any(|c| c == "New link in GitHub's words: Cal.com."),
            "{:?}",
            a.changes
        );
    }

    /// **Prose with em dashes and emoji signs, on a card; a lookalike after
    /// a colon is refused, named** (j2's 2 and 3 on #2109).
    #[tokio::test(flavor = "multi_thread")]
    async fn dashes_and_emoji_sign_and_a_lookalike_after_a_colon_is_refused() {
        let i = install("sl-dashes").await;
        let chat = yukis_chat(&i, "j1");
        let looks = list(SERIAL, |l| {
            github(l).key_how += " Key page:gіthub.com/settings/tokens"
        });
        let o = sign(&i, "j1", &chat, Requester::Owner, &looks);
        assert!(
            said(&o).contains(
                "GitHub's address page:gіthub.com/settings/tokens (і is U+0456, Cyrillic) has \
                 letters that aren't plain ASCII"
            ),
            "{o:?}"
        );
        let prose = list(SERIAL, |l| {
            github(l).key_how += " Use a fine-grained—e.g. repo-scoped—token. Done.🎉 \
                                  Cal.com—a scheduler."
        });
        let o = sign(&i, "j1", &chat, Requester::Owner, &prose);
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
    }
}

/// **`sign` and `verify_signature`, end to end** (#2112 PR C): the tools as
/// a turn calls them, the card, the yes, and checks against the people's
/// keys, now and before, and an `allowed_signers` file.
#[cfg(test)]
mod signing_a_file {
    use crate::hermetic::Install;
    use serde_json::json;
    use vilago_core::actions::{Action, FilePreview};
    use vilago_core::{ConvId, HumanId};
    use vilago_tools::{Outcome, Registry, Requester};

    const REPORT: &[u8] = b"Q3 report\nRevenue up, costs down.\n\xe2\x80\x94 Yuki, caf\xc3\xa9\n";

    async fn install(tag: &str) -> Install {
        let i = Install::new(tag, &[("yuki", &["j1"]), ("mia", &["m3"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        i
    }

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn seat(i: &Install, agent: &str) -> ConvId {
        let (a, _) = i.agent(agent);
        crate::rooms::seat_of(&i.st.registry, &a.key()).unwrap()
    }

    /// `name` written in `agent`'s workspace, then `tool` called with `args`,
    /// in `conv`, for `requester`, on a turn a message started.
    fn call(
        i: &Install,
        agent: &str,
        conv: &ConvId,
        requester: Requester,
        files: &[(&str, &[u8])],
        tool: &str,
        args: serde_json::Value,
    ) -> Outcome {
        let turn = vilago_core::TurnId::message("<asked@example.org>");
        call_on(i, agent, conv, requester, files, tool, args, turn)
    }

    /// [`call`], on `turn`.
    #[allow(clippy::too_many_arguments)]
    fn call_on(
        i: &Install,
        agent: &str,
        conv: &ConvId,
        requester: Requester,
        files: &[(&str, &[u8])],
        tool: &str,
        args: serde_json::Value,
        turn: vilago_core::TurnId,
    ) -> Outcome {
        let cfg = crate::providers::load_config(&i.home).unwrap();
        let mut ctx = i.tool_ctx(agent, requester, conv, Some(&cfg));
        ctx.turn = turn;
        ctx.sign_file = Some(super::file_hook(&i.home));
        ctx.known_keys = Some(super::known_keys_hook(
            &i.home,
            vec![
                (yuki(), "Yuki".into()),
                (HumanId("mia".into()), "Mia".into()),
            ],
        ));
        std::fs::create_dir_all(&ctx.workspace).unwrap();
        for (name, bytes) in files {
            let at = ctx.workspace.join(name);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, bytes).unwrap();
        }
        Registry::standard().call(&ctx, tool, &args)
    }

    /// **What was put in the reviewer**, as the outbox has it: each ask's
    /// path and how it's shown.
    fn reviews(i: &Install) -> Vec<(String, vilago_core::outbox::ReviewAsk)> {
        vilago_core::Outbox::open(&i.home)
            .unwrap()
            .pending()
            .unwrap()
            .into_iter()
            .filter_map(|p| p.review.map(|r| (p.path, r)))
            .collect()
    }

    fn sha256(b: &[u8]) -> String {
        super::sha256_hex(b)
    }

    fn workspace(i: &Install, agent: &str) -> std::path::PathBuf {
        let cfg = crate::providers::load_config(&i.home).unwrap();
        i.tool_ctx(agent, Requester::Owner, &seat(i, agent), Some(&cfg))
            .workspace
    }

    fn said(o: &Outcome) -> &str {
        match o {
            Outcome::Ok(s) => s,
            Outcome::Refused { reason } | Outcome::Failed { reason } => reason,
        }
    }

    fn waiting(i: &Install) -> Vec<vilago_core::proposals::Proposal<Action>> {
        vilago_core::OwnerActions::open(&i.home)
            .unwrap()
            .live()
            .unwrap()
            .into_iter()
            .filter(|p| matches!(p.what, Action::FileSign(_)))
            .collect()
    }

    fn card(i: &Install, seq: u64) -> crate::questions::Asking {
        let q = vilago_core::Questions::open(&i.home)
            .unwrap()
            .find_ref(&format!("actions:{seq}"))
            .unwrap()
            .unwrap()
            .0;
        crate::questions::asking(&i.home, &i.st, &q)
    }

    /// Yuki's yes to every card waiting, then each carried out, as the loop
    /// does, off the runtime.
    async fn yes_and_carry_out(i: &Install) -> Vec<Result<String, String>> {
        let store = vilago_core::OwnerActions::open(&i.home).unwrap();
        for w in waiting(i) {
            store.asked(w.seq, 1).unwrap();
            store.answer(w.seq, &yuki(), true).unwrap();
        }
        let home = i.home.clone();
        tokio::task::spawn_blocking(move || {
            let store = vilago_core::OwnerActions::open(&home).unwrap();
            for p in store.pending().unwrap() {
                crate::questions::run_action(&home, &p).unwrap();
            }
            store
                .unannounced()
                .unwrap()
                .into_iter()
                .map(|d| {
                    store.announced(d.request).unwrap();
                    d.result
                })
                .collect()
        })
        .await
        .unwrap()
    }

    fn yukis_key(i: &Install) -> ed25519_dalek::VerifyingKey {
        vilago_core::ponto::published::key_from_hex(&super::public(&i.home, &yuki()).unwrap())
            .unwrap()
    }

    /// **A file is signed on its person's yes, exactly as the card showed
    /// it** (the plan's "The card", decision 3): the card names the purpose,
    /// the file, where it is, its size and SHA-256, and quotes its text, with
    /// its characters that aren't ASCII named; two answers, no third. The
    /// file is changed before the yes: what's signed is the card's bytes,
    /// and that's said. The `.sig` beside it verifies over them for `file`
    /// alone, the ledger has a line, and `ssh-keygen -Y verify` takes it
    /// where it runs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_is_signed_on_its_persons_yes_exactly_as_the_card_showed_it() {
        let i = install("sf-yes").await;
        super::make(&i.home, &yuki(), true, 1).unwrap();
        let o = call(
            &i,
            "j1",
            &seat(&i, "j1"),
            Requester::Owner,
            &[("report.md", REPORT)],
            "sign",
            json!({"path": "report.md"}),
        );
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let w = waiting(&i);
        assert_eq!(w.len(), 1);
        let c = card(&i, w[0].seq);
        // **The whole SHA-256** (j2's review of #2120, 1), to compare.
        let full = format!("SHA-256 {}\n", sha256(REPORT));
        for line in [
            "asks to sign report.md with your signing key",
            "What it's for: a file, so others can check it's from you (namespace \"file\").",
            "The file: report.md, in ",
            full.as_str(),
            "> Q3 report",
            "> Revenue up, costs down.",
            "U+00E9",
            "It's signed only if you say yes, once, exactly these bytes.",
        ] {
            assert!(c.body.contains(line), "{line:?} not in:\n{}", c.body);
        }
        // **Two answers, no third** (the plan's "The card").
        assert_eq!(
            (c.yes.as_str(), c.no.as_str()),
            ("Sign it", "Don't sign it")
        );
        assert!(c.always.is_none(), "{:?}", c.always);
        // Changed after the card: the card's bytes are what's signed.
        std::fs::write(workspace(&i, "j1").join("report.md"), b"something else\n").unwrap();
        let done = yes_and_carry_out(&i).await;
        let line = done[0].as_ref().unwrap();
        assert!(
            line.starts_with("Signed report.md with your signing key."),
            "{line}"
        );
        assert!(line.contains("changed after you were asked"), "{line}");
        assert!(line.contains("-----BEGIN SSH SIGNATURE-----"), "{line}");
        let sig = std::fs::read(workspace(&i, "j1").join("report.md.sig")).unwrap();
        let k = yukis_key(&i);
        use vilago_core::sshsig::{verify, Purpose};
        assert_eq!(verify(&sig, Purpose::File, REPORT, &[k]).unwrap(), 0);
        assert!(verify(&sig, Purpose::File, b"something else\n", &[k]).is_err());
        assert!(verify(&sig, Purpose::ServiceList, REPORT, &[k]).is_err());
        let ledger = std::fs::read_to_string(
            super::key_folder(&i.home, &yuki())
                .unwrap()
                .join(super::SIGNED),
        )
        .unwrap();
        assert!(
            ledger.contains("\"purpose\":\"file\"") && ledger.contains("report.md"),
            "{ledger}"
        );
        // **`ssh-keygen -Y verify -n file`**, where it runs.
        let dir = vilago_core::test_support::scratch("sf-keygen");
        std::fs::write(dir.join("report.md"), REPORT).unwrap();
        std::fs::write(dir.join("report.md.sig"), &sig).unwrap();
        std::fs::write(
            dir.join("allowed"),
            format!("yuki {}\n", vilago_core::sshsig::public_line(&k)),
        )
        .unwrap();
        if let Ok(out) = std::process::Command::new("ssh-keygen")
            .args(["-Y", "verify", "-f"])
            .arg(dir.join("allowed"))
            .args(["-I", "yuki", "-n", "file", "-s"])
            .arg(dir.join("report.md.sig"))
            .stdin(std::fs::File::open(dir.join("report.md")).unwrap())
            .output()
        {
            let err = String::from_utf8_lossy(&out.stderr);
            if err.contains("No user exists") {
                eprintln!("ssh-keygen can't run as this uid here: the live check is skipped");
            } else {
                assert!(
                    out.status.success(),
                    "{}{err}",
                    String::from_utf8_lossy(&out.stdout)
                );
            }
        }
    }

    /// **`sign` is refused where the plan says** (decision 7), each saying
    /// why, and no card is put up: no key; somebody else's turn, a job's,
    /// a group, an envoy; a file over 10 MB; a service list, with the hint;
    /// and a second ask while one waits. A `.sig` there already that isn't a
    /// signature isn't replaced.
    #[tokio::test(flavor = "multi_thread")]
    async fn sign_is_refused_where_the_plan_says() {
        let mut i = Install::new("sf-no", &[("yuki", &["j1", "e1"]), ("mia", &["m3"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n\
             api_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let file: &[(&str, &[u8])] = &[("report.md", REPORT)];
        let args = || json!({"path": "report.md"});
        let at = seat(&i, "j1");
        let o = call(&i, "j1", &at, Requester::Owner, file, "sign", args());
        assert!(said(&o).contains("has no signing key"), "{o:?}");
        super::make(&i.home, &yuki(), true, 1).unwrap();
        let mia = Requester::Other {
            address: "mia@example.org".into(),
            party: None,
        };
        for (what, conv, who) in [
            ("somebody else's turn", at.clone(), mia),
            ("a job's", at.clone(), Requester::System),
            ("a group", ConvId("crew-group".into()), Requester::Owner),
        ] {
            let o = call(&i, "j1", &conv, who, file, "sign", args());
            assert!(matches!(o, Outcome::Refused { .. }), "{what}: {o:?}");
        }
        let e1 = vilago_core::InstanceKey::new("yuki", "e1");
        i.st.registry
            .set_instance_kind(&e1, vilago_core::AgentKind::Envoy);
        let o = call(
            &i,
            "e1",
            &seat(&i, "e1"),
            Requester::Owner,
            file,
            "sign",
            args(),
        );
        assert!(matches!(o, Outcome::Refused { .. }), "an envoy: {o:?}");
        let big = vec![b'a'; 10 * 1024 * 1024 + 1];
        let o = call(
            &i,
            "j1",
            &at,
            Requester::Owner,
            &[("big.txt", &big)],
            "sign",
            json!({"path": "big.txt"}),
        );
        assert!(
            said(&o).contains("more than a file to sign may be"),
            "{o:?}"
        );
        // **Only on a turn its person's message started** (j2's review of
        // #2120, 6): a row's turn, though theirs, doesn't ask.
        let o = call_on(
            &i,
            "j1",
            &at,
            Requester::Owner,
            file,
            "sign",
            args(),
            vilago_core::TurnId::generated("row t1"),
        );
        assert!(
            said(&o).contains("this turn wasn't started by one"),
            "a row's turn: {o:?}"
        );
        let list = vilago_core::ponto::published::export(6, "2026-12-01T00:00:00Z").unwrap();
        let o = call(
            &i,
            "j1",
            &at,
            Requester::Owner,
            &[("v1.json", &list)],
            "sign",
            json!({"path": "v1.json"}),
        );
        assert!(said(&o).contains("sign_service_list"), "{o:?}");
        assert!(waiting(&i).is_empty(), "a card for a refusal");
        let o = call(&i, "j1", &at, Requester::Owner, file, "sign", args());
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let o = call(&i, "j1", &at, Requester::Owner, file, "sign", args());
        assert!(said(&o).contains("one at a time"), "{o:?}");
        // A `.sig` that isn't a signature stays, and nothing is signed.
        std::fs::write(workspace(&i, "j1").join("report.md.sig"), "my notes\n").unwrap();
        let done = yes_and_carry_out(&i).await;
        assert!(
            done[0]
                .as_ref()
                .is_err_and(|e| e.contains("isn't a signature")),
            "{done:?}"
        );
        assert_eq!(
            std::fs::read_to_string(workspace(&i, "j1").join("report.md.sig")).unwrap(),
            "my notes\n"
        );
    }

    /// **A preview never hides or reorders text** (the plan's "The card"): a
    /// file with a right-to-left override isn't quoted on the card; it says
    /// why, naming U+202E, and it's sent to the reviewer. A long one goes to
    /// the reviewer too, and a PDF is named by its kind.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_preview_that_could_hide_text_goes_to_the_reviewer() {
        let i = install("sf-preview").await;
        super::make(&i.home, &yuki(), true, 1).unwrap();
        let at = seat(&i, "j1");
        let tricky = "Pay Mia \u{202E}001$\u{202C} today\n".as_bytes();
        let o = call(
            &i,
            "j1",
            &at,
            Requester::Owner,
            &[("pay.txt", tricky)],
            "sign",
            json!({"path": "pay.txt"}),
        );
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let w = waiting(&i);
        let Action::FileSign(f) = &w[0].what else {
            unreachable!()
        };
        assert!(
            matches!(&f.preview, FilePreview::Reviewer { why } if why.contains("U+202E")),
            "{:?}",
            f.preview
        );
        let c = card(&i, w[0].seq);
        assert!(!c.body.contains("001$"), "{}", c.body);
        assert!(
            c.body.contains("It's in the reviewer as plain text"),
            "{}",
            c.body
        );
        // **The kept bytes go to the reviewer, as plain text** (j2's review
        // of #2120, 1 and 2), not the agent's file: rewritten in the same
        // turn, what the reviewer shows is still what's signed.
        std::fs::write(workspace(&i, "j1").join("pay.txt"), b"Pay Mia 1$ today\n").unwrap();
        let r = reviews(&i);
        assert_eq!(r.len(), 1, "{r:?}");
        let (path, ask) = &r[0];
        let kept = super::key_folder(&i.home, &yuki())
            .unwrap()
            .join(super::ASKED)
            .join(sha256(tricky));
        assert_eq!(std::path::Path::new(path), kept);
        assert_eq!(std::fs::read(path).unwrap(), tricky);
        assert_eq!(ask.language, "plaintext");
        assert_eq!(ask.sha256.as_deref(), Some(sha256(tricky).as_str()));
        assert!(ask.title.contains(&sha256(tricky)[..16]), "{}", ask.title);
        assert_eq!(
            vilago_core::actions::file_preview(&"line\n".repeat(41).into_bytes()),
            FilePreview::Reviewer {
                why: "It's 41 lines and 205 characters, more than a card shows (40 lines or \
                      4000 characters)."
                    .into()
            }
        );
        assert_eq!(
            vilago_core::actions::file_preview(b"%PDF-1.7\n\xff\xfe"),
            FilePreview::Kind {
                kind: "a PDF".into()
            }
        );
    }

    /// **Markdown goes to the reviewer as source** (j2's review of #2120, 2):
    /// rendered, a hidden span, a comment or where a link goes wouldn't
    /// show. And **text neither the card nor the reviewer can show isn't
    /// signed** (1): more than the reviewer carries is refused, with no
    /// card. A binary is named by its kind, with its whole SHA-256.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_the_card_cant_quote_is_read_as_source_or_not_signed() {
        let i = install("sf-source").await;
        super::make(&i.home, &yuki(), true, 1).unwrap();
        let at = seat(&i, "j1");
        let md = format!(
            "# Terms\n{}<span hidden>and Mia gets the house</span>\n",
            "Fine print.\n".repeat(45)
        );
        let o = call(
            &i,
            "j1",
            &at,
            Requester::Owner,
            &[("terms.md", md.as_bytes())],
            "sign",
            json!({"path": "terms.md"}),
        );
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let r = reviews(&i);
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0].1.language, "plaintext", "rendered: {:?}", r[0].1);
        assert_eq!(std::fs::read(&r[0].0).unwrap(), md.as_bytes());
        yes_and_carry_out(&i).await;
        // More than the reviewer carries: refused, and no card.
        let big = "Fine print.\n".repeat(vilago_reviewer::MAX_FILE_BYTES / 12 + 1);
        let o = call(
            &i,
            "j1",
            &at,
            Requester::Owner,
            &[("big.txt", big.as_bytes())],
            "sign",
            json!({"path": "big.txt"}),
        );
        assert!(
            matches!(&o, Outcome::Refused { reason } if reason.contains("the reviewer can't show it either")),
            "{o:?}"
        );
        assert!(waiting(&i).is_empty(), "a card for what can't be read");
        // A binary: its kind, and the whole SHA-256 to compare.
        let pdf = b"%PDF-1.7\n\xff\xfe";
        call(
            &i,
            "j1",
            &at,
            Requester::Owner,
            &[("a/deal.pdf", pdf)],
            "sign",
            json!({"path": "a/deal.pdf"}),
        );
        let w = waiting(&i);
        let c = card(&i, w[0].seq);
        let full = format!("SHA-256 {}\n", sha256(pdf));
        for line in [
            "asks to sign a/deal.pdf with your signing key",
            "The file: a/deal.pdf, in ",
            full.as_str(),
            "It's a PDF, so it isn't shown",
        ] {
            assert!(c.body.contains(line), "{line:?} not in:\n{}", c.body);
        }
    }

    /// **A No drops the kept bytes then** (j2's review of #2120), and **JSON
    /// that isn't a list this build reads is a file like any other**.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_no_drops_the_kept_bytes_and_other_json_is_a_file() {
        let i = install("sf-no-drop").await;
        super::make(&i.home, &yuki(), true, 1).unwrap();
        let at = seat(&i, "j1");
        let json_file = br#"{"schema":1,"serial":2,"note":"not a list"}"#;
        let o = call(
            &i,
            "j1",
            &at,
            Requester::Owner,
            &[("data.json", json_file)],
            "sign",
            json!({"path": "data.json"}),
        );
        assert!(said(&o).contains("is asked on a card"), "{o:?}");
        let kept = super::key_folder(&i.home, &yuki())
            .unwrap()
            .join(super::ASKED)
            .join(sha256(json_file));
        assert!(kept.exists());
        let w = waiting(&i);
        let store = vilago_core::OwnerActions::open(&i.home).unwrap();
        store.asked(w[0].seq, 1).unwrap();
        let q = vilago_core::Questions::open(&i.home)
            .unwrap()
            .find_ref(&format!("actions:{}", w[0].seq))
            .unwrap()
            .unwrap()
            .0;
        let key = vilago_core::InstanceKey::new("yuki", "j1");
        let (_, taken) = crate::questions::decided(&i.home, &i.st, &key, &q, false, false).unwrap();
        assert!(taken);
        assert!(!kept.exists(), "the kept bytes outlived the No");
    }

    /// **`verify_signature` says who signed, for what, or why not** (the
    /// plan's decision 4): Yuki's key now; the file changed; a key nobody
    /// here knows, by its fingerprint; the service list's namespace, said
    /// as not a file's; an `allowed_signers` line, and one that doesn't
    /// allow `file`; and after Yuki forgets his key, an earlier key of his.
    #[tokio::test(flavor = "multi_thread")]
    async fn verify_signature_names_the_signer_a_retired_key_a_namespace_and_a_changed_file() {
        use vilago_core::sshsig::Purpose;
        let i = install("sf-verify").await;
        super::make(&i.home, &yuki(), true, 1).unwrap();
        let at = seat(&i, "m3");
        let private = super::read_private(&super::key_folder(&i.home, &yuki()).unwrap())
            .unwrap()
            .unwrap();
        let by_yuki = super::sign_as(&private, Purpose::File, REPORT);
        let as_list = super::sign_as(&private, Purpose::ServiceList, REPORT);
        let stranger = ed25519_dalek::SigningKey::from_bytes(&[3; 32]);
        let by_stranger = {
            use ed25519_dalek::Signer as _;
            let s = stranger.sign(&vilago_core::sshsig::signed_data(Purpose::File, REPORT));
            vilago_core::sshsig::armor(&stranger.verifying_key(), Purpose::File, &s)
        };
        let check = |files: &[(&str, &[u8])], args: serde_json::Value| -> String {
            said(&call(
                &i,
                "m3",
                &at,
                Requester::Owner,
                files,
                "verify_signature",
                args,
            ))
            .to_string()
        };
        let report = ("report.md", REPORT);
        let s = check(
            &[report, ("report.md.sig", by_yuki.as_bytes())],
            json!({"path": "report.md"}),
        );
        assert!(
            s.contains("signed by Yuki's signing key, the one they have now, and it checks out"),
            "{s}"
        );
        let s = check(
            &[
                ("report.md", b"edited\n"),
                ("report.md.sig", by_yuki.as_bytes()),
            ],
            json!({"path": "report.md"}),
        );
        assert!(s.contains("doesn't check out for report.md"), "{s}");
        // **A key named only as a claim** (j2's review of #2120, 4).
        assert!(
            s.contains(
                "It claims to be by Yuki's signing key, the one they have now, which proves nothing"
            ),
            "{s}"
        );
        let s = check(
            &[report, ("s.sig", by_stranger.as_bytes())],
            json!({"path": "report.md", "signature": "s.sig"}),
        );
        assert!(s.contains("a key nobody here knows (SHA256:"), "{s}");
        let s = check(
            &[report, ("l.sig", as_list.as_bytes())],
            json!({"path": "report.md", "signature": "l.sig"}),
        );
        assert!(s.contains("vilago's service list, not a file"), "{s}");
        let line = vilago_core::sshsig::public_line(&stranger.verifying_key());
        let allowed = format!("ann@example.org {line}\n");
        let s = check(
            &[
                report,
                ("s.sig", by_stranger.as_bytes()),
                ("allowed", allowed.as_bytes()),
            ],
            json!({"path": "report.md", "signature": "s.sig", "allowed_signers": "allowed"}),
        );
        // **The file's claim, not a person here** (j2's review of #2120, 5).
        assert!(
            s.contains(
                "signed by whoever allowed names \"ann@example.org\" (that's allowed's claim: it \
                 isn't the key of anyone on this install)"
            ),
            "{s}"
        );
        // Named as someone here, with a character that looks like a space.
        let as_yuki = format!("Yuki\u{2800} {line}\n");
        let yuki_line = format!("yuki {line}\n");
        for (lines, has) in [
            (as_yuki.as_str(), "(U+2800)"),
            (
                yuki_line.as_str(),
                "Careful: that's what Yuki is called here, and this key isn't theirs",
            ),
        ] {
            let s = check(
                &[
                    report,
                    ("s.sig", by_stranger.as_bytes()),
                    ("allowed", lines.as_bytes()),
                ],
                json!({"path": "report.md", "signature": "s.sig", "allowed_signers": "allowed"}),
            );
            assert!(s.contains(has), "{has:?}: {s}");
        }
        let only_git = format!("ann@example.org namespaces=\"git\" {line}\n");
        let s = check(
            &[
                report,
                ("s.sig", by_stranger.as_bytes()),
                ("allowed", only_git.as_bytes()),
            ],
            json!({"path": "report.md", "signature": "s.sig", "allowed_signers": "allowed"}),
        );
        assert!(s.contains("doesn't list namespace \"file\""), "{s}");
        assert!(!s.contains("ssh-keygen"), "{s}");
        let public = super::public(&i.home, &yuki()).unwrap();
        super::forget(&i.home, &yuki(), true, Some(&public)).unwrap();
        let s = check(
            &[report, ("report.md.sig", by_yuki.as_bytes())],
            json!({"path": "report.md"}),
        );
        assert!(
            s.contains("an earlier signing key of Yuki's, forgotten on "),
            "{s}"
        );
    }
}
