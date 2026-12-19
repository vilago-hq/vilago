//! **Which of a person's own accounts are linked, and which is main** (#985,
//! `docs/designs/2026-10-11-several-accounts.md` §3-4): Google accounts for
//! Gmail & Calendar, iCloud Mail & Calendar (#1017,
//! `docs/designs/2026-10-12-icloud-lld.md` §1-2) and Bluesky accounts, any
//! number of each.
//!
//! **One main across mail accounts** (#1017 §2): each mail kind keeps its own
//! `main`, and `mail-main`, beside the services' folders, names the kind
//! whose main is the person's. [`mail_linked`], [`mail_main`] and
//! [`resolve_mail`] answer for every mail account of both kinds.
//!
//! **One directory per account**, under the person's capabilities config,
//! which only the harness reads (#455):
//! `google/<dir>/{account, app-password, linked-at}` and
//! `bluesky/<dir>/{account, app-password, session, linked-at}`. An account is
//! linked while its `app-password` is there; a directory without one is
//! leftovers. What the calendar sync and the mail reader keep of an account
//! lives in its directory too, so it goes with it.
//!
//! **Main** is the account `<service>/main` names, while it is linked, else
//! the oldest. Only the person sets it, in Setup.
//!
//! **The old pair is a copy of main** (§4). Before #985 a person had one
//! account of each, in `google-account` and `google-app-password` (and
//! Bluesky's two). Those files stay, rewritten as main after every change, so
//! an older build rolled back to works with the main account as a person
//! with one. [`reconcile`] takes back what an older build changed there.
//!
//! **Nothing else reads these paths.** The rest of the harness asks here:
//! [`linked`], [`main_of`], [`find`], [`resolve`].

use anyhow::{bail, Context as _, Result};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use vilago_core::{HumanId, Secret};

/// A service a person links accounts of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Service {
    /// Gmail & Calendar: one Google account, one app password.
    Google,
    /// **iCloud Mail & Calendar** (#1017): an address on icloud.com, me.com
    /// or mac.com, and one Apple app-specific password.
    Icloud,
    Bluesky,
}

impl Service {
    /// Its folder under the capabilities config.
    fn folder(self) -> &'static str {
        match self {
            Service::Google => "google",
            Service::Icloud => "icloud",
            Service::Bluesky => "bluesky",
        }
    }

    /// Its Setup kind, as the cards and the tools name it.
    pub fn kind(self) -> &'static str {
        match self {
            Service::Google => "gmail",
            Service::Icloud => "icloud",
            Service::Bluesky => "bluesky",
        }
    }

    /// The service a Setup kind names.
    pub fn of_kind(kind: &str) -> Option<Service> {
        match kind {
            "gmail" => Some(Service::Google),
            "icloud" => Some(Service::Icloud),
            "bluesky" => Some(Service::Bluesky),
            _ => None,
        }
    }

    /// Who makes its app passwords.
    pub fn provider(self) -> &'static str {
        match self {
            Service::Google => "Google",
            Service::Icloud => "Apple",
            Service::Bluesky => "Bluesky",
        }
    }

    /// Where the person revokes an app password they made.
    pub fn app_passwords(self) -> &'static str {
        match self {
            Service::Google => GOOGLE_APP_PASSWORDS,
            Service::Icloud => ICLOUD_APP_PASSWORDS,
            Service::Bluesky => BLUESKY_APP_PASSWORDS,
        }
    }

    /// The old pair (§4): the account file and the password file. `None` for
    /// iCloud (#1017): no build before it knew iCloud, so there is nothing to
    /// mirror for one, or to take back.
    fn old_pair(self) -> Option<(&'static str, &'static str)> {
        match self {
            Service::Google => Some((GOOGLE_ACCOUNT_FILE, GOOGLE_APP_PASSWORD_FILE)),
            Service::Icloud => None,
            Service::Bluesky => Some((BLUESKY_ACCOUNT_FILE, BLUESKY_APP_PASSWORD_FILE)),
        }
    }

    /// **Whether its accounts are mail accounts** (#1017): Google's and
    /// iCloud's, which share one main across both ([`mail_main`]).
    pub fn is_mail(self) -> bool {
        matches!(self, Service::Google | Service::Icloud)
    }
}

/// **The old pair** (§4): the single account of each service a person had
/// before #985, in the capabilities config. Kept as a copy of main for an
/// older build; read only by [`reconcile`] and written only by the mirror
/// (`general_tests::only_the_accounts_store_touches_the_old_account_files`).
///
/// The file the Gmail address is kept in.
pub const GOOGLE_ACCOUNT_FILE: &str = "google-account";
/// The file the Google app password is kept in, 0600, beside it.
pub const GOOGLE_APP_PASSWORD_FILE: &str = "google-app-password";
/// **Bluesky's account** (#892): its handle, DID, PDS and whether DMs are
/// allowed, as JSON, 0600.
pub const BLUESKY_ACCOUNT_FILE: &str = "bluesky-account";
/// Bluesky's app password, 0600.
pub const BLUESKY_APP_PASSWORD_FILE: &str = "bluesky-app-password";
/// Bluesky's session's refresh token, 0600, which an older build kept.
pub const BLUESKY_SESSION_FILE: &str = "bluesky-session";

/// Google's page for a person's app passwords.
pub const GOOGLE_APP_PASSWORDS: &str = "https://myaccount.google.com/apppasswords";
/// Bluesky's.
pub const BLUESKY_APP_PASSWORDS: &str = "https://bsky.app/settings/app-passwords";
/// Apple's page for a person's app-specific passwords (Sign-In and Security
/// → App-Specific Passwords).
pub const ICLOUD_APP_PASSWORDS: &str = "https://account.apple.com/account/manage";

/// In an account's directory: the address, or Bluesky's `Account` as JSON.
pub const ACCOUNT: &str = "account";
/// In an account's directory: its app password, 0600. Linked while it is
/// there.
pub const APP_PASSWORD: &str = "app-password";
/// In a Bluesky account's directory: its session's refresh token, 0600.
pub const SESSION: &str = "session";
/// In an account's directory: when it was first linked, Unix seconds.
const LINKED_AT: &str = "linked-at";
/// Beside the accounts: the main one's id.
const MAIN: &str = "main";
/// Beside the accounts: the id last copied into the old pair.
const MIRRORED: &str = "mirrored";
/// **Beside the services' folders: which mail kind holds the main mail
/// account** (#1017 §2), `gmail` or `icloud`. Only [`mail_kind`],
/// [`write_mail_kind`] and [`drop_mail_kind`] touch it.
const MAIL_MAIN: &str = "mail-main";

/// **One linked account.**
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linked {
    pub service: Service,
    /// Google: its address, lower case. Bluesky: its DID.
    pub id: String,
    /// As a person reads it: the address, or `@handle`.
    pub shown: String,
    /// Its directory.
    pub dir: PathBuf,
    pub linked_at: u64,
    pub main: bool,
}

/// What a tool's account is for: reading may cover every Google account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    Read,
    Write,
}

/// The accounts a tool acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chosen {
    One(Linked),
    All(Vec<Linked>),
}

/// What [`reconcile`] did, for the boot log, and what an older build
/// disconnected, for the caller to forget whole.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reconciled {
    pub said: Vec<String>,
    pub google_gone: Vec<String>,
    pub bluesky_gone: Vec<String>,
}

fn config_dir(home: &Path, person: &HumanId) -> PathBuf {
    vilago_core::home::capabilities_config_dir(home, &person.0)
}

fn service_dir(home: &Path, person: &HumanId, service: Service) -> PathBuf {
    config_dir(home, person).join(service.folder())
}

/// **One lock per person and service**: linking, forgetting, choosing main
/// and the mirror, one at a time. By home too, so test homes do not share
/// one.
pub(crate) fn lock(home: &Path, person: &HumanId, service: Service) -> Arc<Mutex<()>> {
    named_lock(home, person, service.folder())
}

/// **One mail lock per person** (#1017 §2): taken before the service's own
/// by everything that writes `mail-main` -- linking, unlinking and choosing
/// main, Google's and iCloud's, and reconcile for Google. Always this one
/// first, then the service's.
fn mail_lock(home: &Path, person: &HumanId) -> Arc<Mutex<()>> {
    named_lock(home, person, "mail")
}

/// **What connections keep per install** (#1661, step 8 in #1673): the
/// locks [`named_lock`] hands out, by home, person and name, in the install's
/// registry where they were a static, by the same key.
#[derive(Default)]
struct Connections {
    locks: Mutex<NamedLocks>,
}

type NamedLocks = std::collections::HashMap<(PathBuf, String, &'static str), Arc<Mutex<()>>>;

fn named_lock(home: &Path, person: &HumanId, name: &'static str) -> Arc<Mutex<()>> {
    vilago_core::install::Install::of(home)
        .get::<Connections>()
        .locks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry((home.to_path_buf(), person.0.clone(), name))
        .or_default()
        .clone()
}

/// **An account's directory name**: its id when that is plainly safe and
/// readable -- agents read `calendar/<dir>/` -- else `x` and the id's bytes
/// in hex. Google and iCloud: a lower-case address of `a-z 0-9 . _ + -`, not starting
/// with `.`. Bluesky: a DID of letters, digits and `: . _ % -` (a `did:web`
/// percent-encodes in upper case).
pub fn dir_name(service: Service, id: &str) -> String {
    let plain = match service {
        Service::Google | Service::Icloud => id.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && !local.starts_with('.')
                && local
                    .chars()
                    .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '.' | '_' | '+' | '-'))
                && !domain.is_empty()
                && domain
                    .chars()
                    .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '.' | '-'))
        }),
        Service::Bluesky => {
            !id.is_empty()
                && id != "."
                && id != ".."
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '_' | '%' | '-'))
        }
    };
    if plain {
        return id.to_string();
    }
    let mut s = String::from("x");
    for b in id.as_bytes() {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn read_trimmed(p: &Path) -> Option<String> {
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
}

/// The account a directory holds, if it is linked. Not yet main.
fn read_linked(service: Service, dir: &Path) -> Option<Linked> {
    if !dir.join(APP_PASSWORD).is_file() {
        return None;
    }
    let kept = read_trimmed(&dir.join(ACCOUNT))?;
    let (id, shown) = match service {
        Service::Google | Service::Icloud => {
            let a = kept.to_lowercase();
            (a.clone(), a)
        }
        Service::Bluesky => {
            let a: vilago_core::bluesky::Account = serde_json::from_str(&kept).ok()?;
            (a.did, format!("@{}", a.handle))
        }
    };
    if id.is_empty() {
        return None;
    }
    Some(Linked {
        service,
        id,
        shown,
        dir: dir.to_path_buf(),
        linked_at: read_trimmed(&dir.join(LINKED_AT))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        main: false,
    })
}

/// **Every linked account of `service`**: main first, then by when each was
/// linked, then by id.
pub fn linked(home: &Path, person: &HumanId, service: Service) -> Vec<Linked> {
    let base = service_dir(home, person, service);
    let mut all: Vec<Linked> = std::fs::read_dir(&base)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| read_linked(service, &e.path()))
        .collect();
    all.sort_by(|a, b| (a.linked_at, &a.id).cmp(&(b.linked_at, &b.id)));
    let named = read_trimmed(&base.join(MAIN));
    let main = named
        .and_then(|n| all.iter().position(|l| l.id == n))
        .or(if all.is_empty() { None } else { Some(0) });
    if let Some(i) = main {
        let mut m = all.remove(i);
        m.main = true;
        all.insert(0, m);
    }
    all
}

/// The main account of `service`, if any is linked.
pub fn main_of(home: &Path, person: &HumanId, service: Service) -> Option<Linked> {
    linked(home, person, service).into_iter().next()
}

/// The linked account whose id is `id`, exactly.
pub fn find(home: &Path, person: &HumanId, service: Service, id: &str) -> Option<Linked> {
    linked(home, person, service)
        .into_iter()
        .find(|l| l.id == id)
}

/// **The kind `mail-main` names**, if it names a mail kind.
fn mail_kind(home: &Path, person: &HumanId) -> Option<Service> {
    read_trimmed(&config_dir(home, person).join(MAIL_MAIN))
        .and_then(|k| Service::of_kind(&k))
        .filter(|s| s.is_mail())
}

fn write_mail_kind(home: &Path, person: &HumanId, service: Service) -> Result<()> {
    vilago_core::atomic::replace(
        &config_dir(home, person).join(MAIL_MAIN),
        service.kind().as_bytes(),
        Some(0o600),
    )
}

fn drop_mail_kind(home: &Path, person: &HumanId) -> Result<()> {
    remove_if_there(&config_dir(home, person).join(MAIL_MAIN))
}

/// **`mail-main` after a mail account goes** (#1017 §2): it names a kind
/// with accounts left -- the other kind, when its own has none -- or goes
/// when nothing is linked.
fn settle_mail_kind(home: &Path, person: &HumanId) -> Result<()> {
    let has = |s| !linked(home, person, s).is_empty();
    match (
        mail_kind(home, person),
        has(Service::Google),
        has(Service::Icloud),
    ) {
        (_, false, false) => drop_mail_kind(home, person),
        // No file -- every install before #1017 -- has Gmail's main while
        // Gmail has an account: with none left, iCloud's is written down, so
        // a Gmail account linked after does not take it (the final review).
        (Some(Service::Google) | None, false, true) => {
            write_mail_kind(home, person, Service::Icloud)
        }
        (Some(Service::Icloud), true, false) => write_mail_kind(home, person, Service::Google),
        _ => Ok(()),
    }
}

/// **The person's main mail account** (#1017 §2): the main of the kind
/// `mail-main` names, while that kind has an account linked; otherwise
/// Gmail's main, or iCloud's when no Google account is linked. An install
/// without `mail-main` -- every install before #1017 -- has Gmail's.
pub fn mail_main(home: &Path, person: &HumanId) -> Option<Linked> {
    let google = main_of(home, person, Service::Google);
    let icloud = main_of(home, person, Service::Icloud);
    match mail_kind(home, person) {
        Some(Service::Icloud) if icloud.is_some() => icloud,
        Some(Service::Google) if google.is_some() => google,
        _ => google.or(icloud),
    }
}

/// **Every mail account, Google's and iCloud's** (#1017 §1): main across both
/// first, the only one with `main`, then by when each was linked, then by
/// id.
pub fn mail_linked(home: &Path, person: &HumanId) -> Vec<Linked> {
    let mut all: Vec<Linked> = [Service::Google, Service::Icloud]
        .into_iter()
        .flat_map(|s| linked(home, person, s))
        .map(|mut l| {
            l.main = false;
            l
        })
        .collect();
    all.sort_by(|a, b| (a.linked_at, &a.id).cmp(&(b.linked_at, &b.id)));
    if let Some(m) = mail_main(home, person) {
        if let Some(i) = all
            .iter()
            .position(|l| l.service == m.service && l.id == m.id)
        {
            let mut main = all.remove(i);
            main.main = true;
            all.insert(0, main);
        }
    }
    all
}

/// **A mail account as agents are told of it** (#1017): its address, with
/// `(main)`, `(iCloud)` or `(iCloud, main)`.
pub fn marked(l: &Linked) -> String {
    match (l.service, l.main) {
        (Service::Icloud, true) => format!("{} (iCloud, main)", l.shown),
        (Service::Icloud, false) => format!("{} (iCloud)", l.shown),
        (_, true) => format!("{} (main)", l.shown),
        (_, false) => l.shown.clone(),
    }
}

/// **The mail accounts a tool acts on, from the name an agent gave**
/// (#1017 §1): [`resolve`] over every Google and iCloud account. None: all
/// of them for a read, else main across both. `all`: all of them, for a read
/// only. An address: that account, in any case -- never main instead. `Err`
/// is what the agent is told.
pub fn resolve_mail(
    home: &Path,
    person: &HumanId,
    named: Option<&str>,
    use_: Use,
) -> std::result::Result<Chosen, String> {
    let all = mail_linked(home, person);
    if all.is_empty() {
        return Err(
            "Mail is not set up for your person: offer to set it up (set_up, kind gmail or \
             icloud)."
                .to_string(),
        );
    }
    let named = named.map(str::trim).filter(|n| !n.is_empty());
    let Some(n) = named else {
        return Ok(match use_ {
            Use::Read => Chosen::All(all),
            Use::Write => Chosen::One(all[0].clone()),
        });
    };
    if n.eq_ignore_ascii_case("all") {
        return match use_ {
            Use::Read => Ok(Chosen::All(all)),
            Use::Write => {
                Err("`all` is only for reading mail and calendar; name one account".to_string())
            }
        };
    }
    let bare = n.to_lowercase();
    let hits: Vec<&Linked> = all.iter().filter(|l| l.id == bare).collect();
    match hits[..] {
        [one] => Ok(Chosen::One(one.clone())),
        // **One address, both kinds** (#1017; deploy, on #1028): only after a
        // rollback, when an older build linked an iCloud address as Gmail.
        // Neither is taken for the other.
        [_, _, ..] => Err(format!(
            "{bare} is linked as both a Google and an iCloud account; your person should \
             disconnect one of them in Setup"
        )),
        [] => Err(format!(
            "{n} isn't one of your person's linked mail accounts; those are: {}",
            all.iter().map(marked).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// **The accounts a tool acts on, from the name an agent gave** (spec §2-3).
/// None: every Google account for a read, else main. `all`: every Google
/// account, for a read only. A name: that account, matched by address,
/// handle (with or without `@`) or DID, case ignored -- never main instead.
/// `Err` is what the agent is told.
pub fn resolve(
    home: &Path,
    person: &HumanId,
    service: Service,
    named: Option<&str>,
    use_: Use,
) -> std::result::Result<Chosen, String> {
    let all = linked(home, person, service);
    if all.is_empty() {
        return Err(format!(
            "{} isn't set up for your person: offer to set it up (set_up, kind {}).",
            match service {
                Service::Google => "Gmail & Calendar",
                Service::Icloud => "iCloud Mail & Calendar",
                Service::Bluesky => "Bluesky",
            },
            service.kind()
        ));
    }
    let reads_all = service.is_mail() && use_ == Use::Read;
    let named = named.map(str::trim).filter(|n| !n.is_empty());
    let Some(n) = named else {
        return Ok(if reads_all {
            Chosen::All(all)
        } else {
            Chosen::One(all[0].clone())
        });
    };
    if n.eq_ignore_ascii_case("all") {
        return if reads_all {
            Ok(Chosen::All(all))
        } else {
            Err("`all` is only for reading mail and calendar; name one account".to_string())
        };
    }
    let bare = n.trim_start_matches('@').to_lowercase();
    let hit = all.iter().find(|l| match service {
        Service::Google | Service::Icloud => l.id == bare,
        Service::Bluesky => {
            l.id.eq_ignore_ascii_case(n) || l.shown.trim_start_matches('@').to_lowercase() == bare
        }
    });
    match hit {
        Some(l) => Ok(Chosen::One(l.clone())),
        None => Err(format!(
            "{n} isn't one of your person's linked {} accounts; those are: {}",
            service.provider(),
            all.iter()
                .map(|l| if l.main {
                    format!("{} (main)", l.shown)
                } else {
                    l.shown.clone()
                })
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// **A mail account's address and app password** (#985; Google's or
/// iCloud's, #1017).
pub fn mail_credentials(l: &Linked) -> Result<(String, Secret)> {
    let p = l.dir.join(APP_PASSWORD);
    let password =
        std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
    Ok((l.id.clone(), Secret::from(password.trim())))
}

/// **A Bluesky account as kept**: handle, DID, PDS and DMs.
pub fn bluesky_account(l: &Linked) -> Option<vilago_core::bluesky::Account> {
    serde_json::from_str(&read_trimmed(&l.dir.join(ACCOUNT))?).ok()
}

/// Write `linked-at` unless the account has one: linking it again keeps its
/// place.
fn first_linked(dir: &Path, at: u64) -> Result<()> {
    if dir.join(LINKED_AT).is_file() {
        return Ok(());
    }
    vilago_core::atomic::replace(&dir.join(LINKED_AT), at.to_string().as_bytes(), Some(0o600))
}

/// **Where the account `id` is kept**, linked or not: for a lock or a
/// session keyed by the account before it is known to be linked.
pub fn dir_of(home: &Path, person: &HumanId, service: Service, id: &str) -> PathBuf {
    service_dir(home, person, service).join(dir_name(service, id))
}

fn account_dir(home: &Path, person: &HumanId, service: Service, id: &str) -> Result<PathBuf> {
    let dir = dir_of(home, person, service, id);
    std::fs::create_dir_all(&dir).with_context(|| format!("making {}", dir.display()))?;
    vilago_core::atomic::set_mode(&dir, 0o700)?;
    Ok(dir)
}

/// **Link a Google account, or give a linked one its new app password**:
/// the same address in any case is the same account. The password is
/// written last: until it is there, the account is not linked.
pub fn link_google(home: &Path, person: &HumanId, address: &str, password: &str) -> Result<Linked> {
    link_mail(home, person, Service::Google, address, password)
}

/// **Link an iCloud account, or give a linked one its new app-specific
/// password** (#1017 §1): as [`link_google`], with no old pair. Its password
/// is checked with Apple by the caller, before this.
pub fn link_icloud(home: &Path, person: &HumanId, address: &str, password: &str) -> Result<Linked> {
    link_mail(home, person, Service::Icloud, address, password)
}

/// **Link a mail account** (#985, #1017): the same address in any case is
/// the same account, and one linked as the other kind is refused -- an
/// address names one account, for agents' `account`, for an ask waiting for
/// a yes, and across a rollback. The first mail account of either kind makes
/// its kind main. The password is written last: until it is there, the
/// account is not linked.
fn link_mail(
    home: &Path,
    person: &HumanId,
    service: Service,
    address: &str,
    password: &str,
) -> Result<Linked> {
    let id = address.trim().to_lowercase();
    if id.is_empty() {
        bail!("no address to link");
    }
    let mail = mail_lock(home, person);
    let _mail = mail.lock().unwrap_or_else(|e| e.into_inner());
    let lock = lock(home, person, service);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let (other, as_other) = match service {
        Service::Icloud => (Service::Google, "a Google"),
        _ => (Service::Icloud, "an iCloud"),
    };
    if find(home, person, other, &id).is_some() {
        bail!("{id} is linked as {as_other} account already");
    }
    let first = mail_linked(home, person).is_empty();
    let dir = account_dir(home, person, service, &id)?;
    vilago_core::atomic::write_private(&dir.join(ACCOUNT), &id)?;
    first_linked(&dir, vilago_core::now())?;
    vilago_core::atomic::write_private(&dir.join(APP_PASSWORD), password)?;
    if first {
        write_mail_kind(home, person, service)?;
    }
    mirror_locked(home, person, service)?;
    find(home, person, service, &id).context("the account was not kept")
}

/// **Link a Bluesky account, or log a linked one in again**: the DID decides
/// which, so a handle renamed since finds its account, kept with the handle,
/// PDS and DMs it has now, its new app password and its session.
pub fn link_bluesky(
    home: &Path,
    person: &HumanId,
    a: &vilago_core::bluesky::Account,
    password: &Secret,
    refresh: &Secret,
) -> Result<Linked> {
    if !is_did(&a.did) {
        bail!("{:?} is not a DID, so it is not linked", a.did);
    }
    let lock = lock(home, person, Service::Bluesky);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let dir = account_dir(home, person, Service::Bluesky, &a.did)?;
    vilago_core::atomic::write_private(&dir.join(ACCOUNT), &serde_json::to_string(a)?)?;
    first_linked(&dir, vilago_core::now())?;
    vilago_core::atomic::write_private(&dir.join(SESSION), refresh.expose())?;
    vilago_core::atomic::write_private(&dir.join(APP_PASSWORD), password.expose())?;
    mirror_locked(home, person, Service::Bluesky)?;
    find(home, person, Service::Bluesky, &a.did).context("the account was not kept")
}

/// **Whether `id` is a DID** (#985 review A-M9): `did:` and a method. An
/// account's folder is named for its DID, and one named `main` or `mirrored`
/// would be in place of the store's own pointer files.
fn is_did(id: &str) -> bool {
    id.strip_prefix("did:")
        .is_some_and(|rest| !rest.trim().is_empty())
}

/// **Whose account folder `dir` is**, when it is one of this store's (#985
/// review A-M4): checked by building that person's folder for the service
/// back, not taken from the path alone.
fn owner_of(home: &Path, service: Service, dir: &Path) -> Option<HumanId> {
    let in_service = dir.parent()?;
    let person_dir = in_service.parent()?.parent()?.parent()?;
    let person = HumanId(person_dir.file_name()?.to_str()?.to_string());
    (in_service == service_dir(home, &person, service)).then_some(person)
}

/// **A Bluesky account's file rewritten, when its PDS moved** (#985 review
/// A-M4): under the store's lock, as every other writer of it holds, and the
/// old pair mirrored after, so an older build is told where main is now.
pub fn rewrite_bluesky_account(home: &Path, dir: &Path, account_json: &str) -> Result<()> {
    let Some(person) = owner_of(home, Service::Bluesky, dir) else {
        return vilago_core::atomic::write_private(&dir.join(ACCOUNT), account_json);
    };
    let lock = lock(home, &person, Service::Bluesky);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    vilago_core::atomic::write_private(&dir.join(ACCOUNT), account_json)?;
    mirror_locked(home, &person, Service::Bluesky)
}

/// The older build's Bluesky session, moved into `dir`: written there, then
/// removed here (a file is replaced only by `atomic::replace`, #356).
fn take_old_session(cfg: &Path, dir: &Path) -> Result<()> {
    let old = cfg.join(BLUESKY_SESSION_FILE);
    if let Some(session) = read_trimmed(&old).filter(|t| !t.is_empty()) {
        vilago_core::atomic::write_private(&dir.join(SESSION), &session)?;
        remove_if_there(&old)?;
    }
    Ok(())
}

/// **Make `id` main** (the person, in Setup). `Err` when it is not linked.
pub fn set_main(home: &Path, person: &HumanId, service: Service, id: &str) -> Result<()> {
    let mail = service.is_mail().then(|| mail_lock(home, person));
    let _mail = mail
        .as_ref()
        .map(|m| m.lock().unwrap_or_else(|e| e.into_inner()));
    let lock = lock(home, person, service);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let Some(l) = find(home, person, service, id) else {
        bail!("{id} isn't linked");
    };
    write_main(home, person, service, &l.id)?;
    if service.is_mail() {
        write_mail_kind(home, person, service)?;
    }
    mirror_locked(home, person, service)
}

fn write_main(home: &Path, person: &HumanId, service: Service, id: &str) -> Result<()> {
    vilago_core::atomic::replace(
        &service_dir(home, person, service).join(MAIN),
        id.as_bytes(),
        Some(0o600),
    )
}

/// **Unlink `id`: its directory goes, with all that was kept in it.**
/// Whether it was linked. Its secrets go first, then the rest; a directory
/// that will not go after that is logged, as it holds nothing secret. If it
/// was main, `main` names the oldest left (or goes). Then the mirror.
///
/// Only what is in its directory goes: the caller forgets the rest -- the
/// synced calendars, the mail reader's account (`keycard::forget_mail`).
pub fn unlink(home: &Path, person: &HumanId, service: Service, id: &str) -> Result<bool> {
    let mail = service.is_mail().then(|| mail_lock(home, person));
    let _mail = mail
        .as_ref()
        .map(|m| m.lock().unwrap_or_else(|e| e.into_inner()));
    let lock = lock(home, person, service);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let was = find(home, person, service, id);
    let dir = service_dir(home, person, service).join(dir_name(service, id));
    for f in [APP_PASSWORD, SESSION] {
        match std::fs::remove_file(dir.join(f)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("deleting {id}'s {f}")),
        }
    }
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!(
            "vilago: unlinking {}'s {id}: could not delete {}: {e}",
            person.0,
            dir.display()
        ),
    }
    if was.as_ref().is_some_and(|l| l.main) {
        match main_of(home, person, service) {
            Some(next) => write_main(home, person, service, &next.id)?,
            None => match std::fs::remove_file(service_dir(home, person, service).join(MAIN)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).context("deleting main"),
            },
        }
    }
    mirror_locked(home, person, service)?;
    if service.is_mail() {
        settle_mail_kind(home, person)?;
    }
    Ok(was.is_some())
}

fn remove_if_there(p: &Path) -> Result<()> {
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("deleting {}", p.display())),
    }
}

/// The old pair, as main's address (Google) or `Account` JSON (Bluesky) and
/// its app password; both gone, with `mirrored`, when nothing is linked.
/// Bluesky's old session is never copied: an older build without one logs
/// in with the app password, as it does when Bluesky refuses a token.
fn mirror_locked(home: &Path, person: &HumanId, service: Service) -> Result<()> {
    let cfg = config_dir(home, person);
    let Some((account_file, password_file)) = service.old_pair() else {
        return Ok(());
    };
    let mirrored = service_dir(home, person, service).join(MIRRORED);
    match main_of(home, person, service) {
        Some(m) => {
            let password = std::fs::read_to_string(m.dir.join(APP_PASSWORD))
                .with_context(|| format!("reading {}'s app password", m.id))?;
            let account = match service {
                Service::Google | Service::Icloud => m.id.clone(),
                Service::Bluesky => read_trimmed(&m.dir.join(ACCOUNT))
                    .with_context(|| format!("reading {}'s account", m.id))?,
            };
            vilago_core::atomic::write_private(&cfg.join(account_file), &account)?;
            vilago_core::atomic::write_private(&cfg.join(password_file), password.trim())?;
            vilago_core::atomic::replace(&mirrored, m.id.as_bytes(), Some(0o600))?;
        }
        None => {
            remove_if_there(&cfg.join(account_file))?;
            remove_if_there(&cfg.join(password_file))?;
            remove_if_there(&mirrored)?;
        }
    }
    if service == Service::Bluesky {
        remove_if_there(&cfg.join(BLUESKY_SESSION_FILE))?;
    }
    Ok(())
}

/// **Take back what an older build changed in the old pair, then mirror**
/// (§4), for both services:
/// 1. The old pair names an account not kept here -- this build's first
///    boot, or an older build linked another: kept, from when its password
///    file was written, with Bluesky's old session moved into it, as main.
/// 2. It names a kept account with another password -- an older build set it
///    up again: that password, and Bluesky's old session, as main.
///
///    In 1, the account the older build's one slot held before stays linked
///    beside it (#985 minors' review): its app password still works, and the
///    person disconnects it in Setup, which asks them to revoke it.
/// 3. There is none, but `mirrored` names a linked account -- an older build
///    disconnected it: reported in `*_gone`, for the caller to forget whole
///    (credentials and what was synced), and not mirrored back.
/// 4. Else, and after 1 and 2, the old pair is rewritten as main.
pub fn reconcile(home: &Path, person: &HumanId) -> Result<Reconciled> {
    let mut r = Reconciled::default();
    for service in [Service::Google, Service::Bluesky] {
        let mail = service.is_mail().then(|| mail_lock(home, person));
        let _mail = mail
            .as_ref()
            .map(|m| m.lock().unwrap_or_else(|e| e.into_inner()));
        let lock = lock(home, person, service);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(gone) = reconcile_locked(home, person, service, &mut r.said)? {
            match service {
                Service::Google => r.google_gone.push(gone),
                Service::Icloud => {} // never: iCloud has no old pair
                Service::Bluesky => r.bluesky_gone.push(gone),
            }
            continue;
        }
        if service_dir(home, person, service).is_dir() {
            mirror_locked(home, person, service)?;
        }
    }
    Ok(r)
}

fn reconcile_locked(
    home: &Path,
    person: &HumanId,
    service: Service,
    said: &mut Vec<String>,
) -> Result<Option<String>> {
    let cfg = config_dir(home, person);
    let Some((account_file, password_file)) = service.old_pair() else {
        return Ok(None);
    };
    let old_password = read_trimmed(&cfg.join(password_file)).filter(|p| !p.is_empty());
    let old_account = read_trimmed(&cfg.join(account_file)).filter(|a| !a.is_empty());
    let (Some(password), Some(kept)) = (old_password, old_account) else {
        let mirrored = read_trimmed(&service_dir(home, person, service).join(MIRRORED));
        return Ok(mirrored.filter(|m| find(home, person, service, m).is_some()));
    };
    let (id, account_json) = match service {
        Service::Google | Service::Icloud => (kept.to_lowercase(), kept.to_lowercase()),
        Service::Bluesky => match serde_json::from_str::<vilago_core::bluesky::Account>(&kept) {
            Ok(a) if !is_did(&a.did) => {
                eprintln!(
                    "vilago: {}'s old Bluesky account file names {:?}, not a DID; left as it is",
                    person.0, a.did
                );
                return Ok(None);
            }
            Ok(a) => (a.did.clone(), kept.clone()),
            Err(e) => {
                eprintln!(
                    "vilago: {}'s old Bluesky account file is not one: {e}; left as it is",
                    person.0
                );
                return Ok(None);
            }
        },
    };
    // **An address linked as iCloud here** (#1017; deploy, on #1028): an
    // older build rolled back to took it as Gmail. It stays iCloud's -- an
    // address is one kind only.
    if service == Service::Google && find(home, person, Service::Icloud, &id).is_some() {
        said.push(format!(
            "{}'s Google {id} from an older build was not carried over: it is linked as iCloud here",
            person.0
        ));
        return Ok(None);
    }
    match find(home, person, service, &id) {
        None => {
            let dir = account_dir(home, person, service, &id)?;
            vilago_core::atomic::write_private(&dir.join(ACCOUNT), &account_json)?;
            let at = std::fs::metadata(cfg.join(password_file))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or_else(vilago_core::now, |d| d.as_secs());
            first_linked(&dir, at)?;
            if service == Service::Bluesky {
                take_old_session(&cfg, &dir)?;
            }
            vilago_core::atomic::write_private(&dir.join(APP_PASSWORD), &password)?;
            write_main(home, person, service, &id)?;
            if service.is_mail() {
                write_mail_kind(home, person, service)?;
            }
            said.push(format!(
                "{}'s {} {} carried over, as main",
                person.0,
                service.provider(),
                id
            ));
        }
        Some(l) => {
            let ours = read_trimmed(&l.dir.join(APP_PASSWORD)).unwrap_or_default();
            if ours != password {
                if service == Service::Bluesky {
                    vilago_core::atomic::write_private(&l.dir.join(ACCOUNT), &account_json)?;
                    // Its session is the login with that password (#985
                    // review A-M6), and the mirror would delete it.
                    take_old_session(&cfg, &l.dir)?;
                }
                vilago_core::atomic::write_private(&l.dir.join(APP_PASSWORD), &password)?;
                write_main(home, person, service, &id)?;
                if service.is_mail() {
                    write_mail_kind(home, person, service)?;
                }
                said.push(format!(
                    "{}'s {} {} has the password an older build kept, as main",
                    person.0,
                    service.provider(),
                    id
                ));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use vilago_core::HumanId;

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn cfg(home: &Path) -> PathBuf {
        vilago_core::home::capabilities_config_dir(home, "yuki")
    }

    fn read(p: PathBuf) -> String {
        std::fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
            .trim()
            .to_string()
    }

    /// Link `a` as Google, `linked_at` pinned so the order is known.
    fn google(home: &Path, a: &str, pw: &str, at: u64) -> Linked {
        let l = link_google(home, &yuki(), a, pw).unwrap();
        vilago_core::atomic::replace(
            &l.dir.join(LINKED_AT),
            at.to_string().as_bytes(),
            Some(0o600),
        )
        .unwrap();
        find(home, &yuki(), Service::Google, &l.id).unwrap()
    }

    /// Link `a` as iCloud, `linked_at` pinned so the order is known.
    fn icloud(home: &Path, a: &str, at: u64) -> Linked {
        let l = link_icloud(home, &yuki(), a, "abcd-efgh-ijkl-mnop").unwrap();
        vilago_core::atomic::replace(
            &l.dir.join(LINKED_AT),
            at.to_string().as_bytes(),
            Some(0o600),
        )
        .unwrap();
        find(home, &yuki(), Service::Icloud, &l.id).unwrap()
    }

    fn mail_ids(home: &Path) -> Vec<(String, bool)> {
        mail_linked(home, &yuki())
            .into_iter()
            .map(|l| (l.id, l.main))
            .collect()
    }

    /// **An iCloud account is kept in `icloud/` beside Google's** (#1017 §1),
    /// by its address in lower case, and Google's own files -- the old pair
    /// an older build reads -- do not move.
    #[test]
    fn an_icloud_account_is_kept_in_its_own_folder_beside_google() {
        let home = vilago_core::test_support::scratch("conn-icloud-folder");
        google(&home, "yuki@gmail.com", "aaaabbbbccccdddd", 100);
        let l = icloud(&home, "JExample@Mac.com", 200);
        assert_eq!(l.id, "jexample@mac.com");
        assert_eq!(l.dir, cfg(&home).join("icloud").join("jexample@mac.com"));
        assert_eq!(read(l.dir.join(APP_PASSWORD)), "abcd-efgh-ijkl-mnop");
        assert_eq!(
            dir_name(Service::Icloud, "jexample@mac.com"),
            "jexample@mac.com"
        );
        assert_eq!(read(cfg(&home).join(GOOGLE_ACCOUNT_FILE)), "yuki@gmail.com");
        let mut top: Vec<String> = std::fs::read_dir(cfg(&home))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            // Not the atomic writer's `.<file>.vilago-lock`s.
            .filter(|n| !n.starts_with('.'))
            .collect();
        top.sort();
        assert_eq!(
            top,
            [
                "google",
                GOOGLE_ACCOUNT_FILE,
                GOOGLE_APP_PASSWORD_FILE,
                "icloud",
                MAIL_MAIN
            ],
            "iCloud has no old pair"
        );
        let (address, pw) = mail_credentials(&l).unwrap();
        assert_eq!(
            (address.as_str(), pw.expose()),
            ("jexample@mac.com", "abcd-efgh-ijkl-mnop")
        );
    }

    /// **An address is linked as one kind only** (#1017 §1): an iCloud
    /// address already linked as Google is refused, and the reverse.
    #[test]
    fn an_address_is_linked_as_one_kind_only() {
        let home = vilago_core::test_support::scratch("conn-one-kind");
        link_google(&home, &yuki(), "yuki@me.com", "aaaabbbbccccdddd").unwrap();
        let e = format!(
            "{:#}",
            link_icloud(&home, &yuki(), "Yuki@Me.com", "abcd-efgh-ijkl-mnop").unwrap_err()
        );
        assert!(
            e.contains("yuki@me.com is linked as a Google account already"),
            "{e}"
        );
        link_icloud(&home, &yuki(), "jexample@mac.com", "abcd-efgh-ijkl-mnop").unwrap();
        let e = format!(
            "{:#}",
            link_google(&home, &yuki(), "jexample@mac.com", "aaaabbbbccccdddd").unwrap_err()
        );
        assert!(
            e.contains("jexample@mac.com is linked as an iCloud account already"),
            "{e}"
        );
        assert!(find(&home, &yuki(), Service::Google, "jexample@mac.com").is_none());
    }

    /// **The first mail account linked is main across both kinds** (#1017
    /// §2): linking Gmail after iCloud does not take it away, and Gmail's
    /// own main -- what the old pair mirrors -- is still Gmail's.
    #[test]
    fn the_first_mail_account_linked_is_main_across_both() {
        let home = vilago_core::test_support::scratch("conn-first-mail");
        icloud(&home, "jexample@mac.com", 100);
        google(&home, "yuki@gmail.com", "aaaabbbbccccdddd", 200);
        assert_eq!(
            mail_ids(&home),
            [
                ("jexample@mac.com".into(), true),
                ("yuki@gmail.com".into(), false)
            ]
        );
        assert_eq!(read(cfg(&home).join(MAIL_MAIN)), "icloud");
        assert_eq!(
            main_of(&home, &yuki(), Service::Google).unwrap().id,
            "yuki@gmail.com"
        );
        assert_eq!(read(cfg(&home).join(GOOGLE_ACCOUNT_FILE)), "yuki@gmail.com");
    }

    /// **An install with no `mail-main` -- every install today -- keeps
    /// Gmail's main** (#1017 §2; Review Focus 1), linking iCloud writes none,
    /// and a `mail-main` naming a kind with nothing linked falls back to
    /// Gmail's.
    #[test]
    fn an_install_without_mail_main_keeps_gmails_main() {
        let home = vilago_core::test_support::scratch("conn-no-mail-main");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        std::fs::remove_file(cfg(&home).join(MAIL_MAIN)).unwrap();
        icloud(&home, "jexample@mac.com", 200);
        assert!(
            !cfg(&home).join(MAIL_MAIN).exists(),
            "written by a second account"
        );
        assert_eq!(mail_main(&home, &yuki()).unwrap().id, "a@x.com");
        assert_eq!(mail_ids(&home)[0], ("a@x.com".into(), true));
        unlink(&home, &yuki(), Service::Icloud, "jexample@mac.com").unwrap();
        vilago_core::atomic::replace(&cfg(&home).join(MAIL_MAIN), b"icloud", None).unwrap();
        assert_eq!(mail_main(&home, &yuki()).unwrap().id, "a@x.com");
    }

    /// **An install with no `mail-main` whose last Gmail account goes keeps
    /// main on iCloud** (#1017 §2; the final review): `mail-main` names
    /// iCloud then, so a Gmail account linked after does not take main away.
    #[test]
    fn an_install_without_mail_main_keeps_icloud_main_when_gmail_goes_and_comes_back() {
        let home = vilago_core::test_support::scratch("conn-no-mail-main-swap");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        std::fs::remove_file(cfg(&home).join(MAIL_MAIN)).unwrap();
        icloud(&home, "jexample@mac.com", 200);
        unlink(&home, &yuki(), Service::Google, "a@x.com").unwrap();
        assert_eq!(mail_main(&home, &yuki()).unwrap().id, "jexample@mac.com");
        google(&home, "b@x.com", "eeeeffffgggghhhh", 300);
        assert_eq!(mail_main(&home, &yuki()).unwrap().id, "jexample@mac.com");
        assert_eq!(read(cfg(&home).join(MAIL_MAIN)), "icloud");
    }

    /// **An address linked as both kinds is neither, to an agent** (#1017;
    /// deploy, on #1028): only a rollback makes one, and which is meant
    /// can't be told.
    #[test]
    fn an_address_linked_as_both_kinds_is_refused() {
        let home = vilago_core::test_support::scratch("conn-both-kinds");
        icloud(&home, "yuki@me.com", 100);
        // As an older build's link, carried over before this build refused it.
        let dir = cfg(&home).join("google").join("yuki@me.com");
        std::fs::create_dir_all(&dir).unwrap();
        vilago_core::atomic::write_private(&dir.join(ACCOUNT), "yuki@me.com").unwrap();
        vilago_core::atomic::write_private(&dir.join(APP_PASSWORD), "zzzzyyyyxxxxwwww").unwrap();
        assert!(find(&home, &yuki(), Service::Google, "yuki@me.com").is_some());
        let e = resolve_mail(&home, &yuki(), Some("Yuki@Me.com"), Use::Write).unwrap_err();
        assert!(
            e.contains("yuki@me.com is linked as both a Google and an iCloud account"),
            "{e}"
        );
    }

    /// **An older build's Gmail link of an iCloud address is not carried
    /// over** (#1017; deploy, on #1028): an address is one kind only, and it
    /// stays iCloud's.
    #[test]
    fn an_older_builds_gmail_link_of_an_icloud_address_is_not_carried_over() {
        let home = vilago_core::test_support::scratch("conn-reconcile-icloud");
        icloud(&home, "yuki@me.com", 100);
        vilago_core::atomic::write_private(&cfg(&home).join(GOOGLE_ACCOUNT_FILE), "yuki@me.com")
            .unwrap();
        vilago_core::atomic::write_private(
            &cfg(&home).join(GOOGLE_APP_PASSWORD_FILE),
            "zzzzyyyyxxxxwwww",
        )
        .unwrap();
        let r = reconcile(&home, &yuki()).unwrap();
        assert!(find(&home, &yuki(), Service::Google, "yuki@me.com").is_none());
        assert!(
            r.said
                .iter()
                .any(|s| s.contains("yuki@me.com from an older build was not carried over")),
            "{:?}",
            r.said
        );
        assert_eq!(mail_main(&home, &yuki()).unwrap().service, Service::Icloud);
    }

    /// **Choosing main writes its kind** (#1017 §2): iCloud's main, then
    /// `mail-main`; Gmail's own main and the old pair stay as they were.
    #[test]
    fn choosing_main_writes_its_kind() {
        let home = vilago_core::test_support::scratch("conn-mail-choose");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        icloud(&home, "jexample@mac.com", 200);
        set_main(&home, &yuki(), Service::Icloud, "jexample@mac.com").unwrap();
        assert_eq!(mail_main(&home, &yuki()).unwrap().id, "jexample@mac.com");
        assert_eq!(read(cfg(&home).join(MAIL_MAIN)), "icloud");
        assert_eq!(read(cfg(&home).join(GOOGLE_ACCOUNT_FILE)), "a@x.com");
        set_main(&home, &yuki(), Service::Google, "a@x.com").unwrap();
        assert_eq!(read(cfg(&home).join(MAIL_MAIN)), "gmail");
        assert_eq!(mail_main(&home, &yuki()).unwrap().id, "a@x.com");
    }

    /// **Disconnecting main** (#1017 §2): with another of its kind left, the
    /// oldest of them is main and `mail-main` stays; with none of its kind
    /// left, main is the other kind's; with nothing linked, `mail-main` goes.
    #[test]
    fn disconnecting_main_moves_it_within_its_kind_then_across() {
        let home = vilago_core::test_support::scratch("conn-mail-unlink");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        google(&home, "b@x.com", "eeeeffffgggghhhh", 200);
        icloud(&home, "jexample@mac.com", 300);
        set_main(&home, &yuki(), Service::Google, "b@x.com").unwrap();
        unlink(&home, &yuki(), Service::Google, "b@x.com").unwrap();
        assert_eq!(mail_main(&home, &yuki()).unwrap().id, "a@x.com");
        assert_eq!(read(cfg(&home).join(MAIL_MAIN)), "gmail");
        unlink(&home, &yuki(), Service::Google, "a@x.com").unwrap();
        assert_eq!(mail_main(&home, &yuki()).unwrap().id, "jexample@mac.com");
        assert_eq!(read(cfg(&home).join(MAIL_MAIN)), "icloud");
        unlink(&home, &yuki(), Service::Icloud, "jexample@mac.com").unwrap();
        assert!(mail_linked(&home, &yuki()).is_empty());
        assert!(!cfg(&home).join(MAIL_MAIN).exists());
    }

    /// **`resolve_mail`: reads cover every mail account, a write goes from
    /// main across both, and a name is that account in any case** (#1017 §1).
    #[test]
    fn resolve_mail_reads_all_writes_main_and_names_any_case() {
        let home = vilago_core::test_support::scratch("conn-resolve-mail");
        let e = resolve_mail(&home, &yuki(), None, Use::Read).unwrap_err();
        assert!(e.contains("set_up, kind gmail or icloud"), "{e}");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        icloud(&home, "jexample@mac.com", 200);
        set_main(&home, &yuki(), Service::Icloud, "jexample@mac.com").unwrap();
        let r = |n: Option<&str>, u| resolve_mail(&home, &yuki(), n, u);
        let one = |c: Result<Chosen, String>| match c {
            Ok(Chosen::One(l)) => (l.service, l.id),
            other => panic!("not one: {other:?}"),
        };
        match r(None, Use::Read) {
            Ok(Chosen::All(v)) => assert_eq!(
                v.into_iter().map(|l| l.id).collect::<Vec<_>>(),
                ["jexample@mac.com", "a@x.com"]
            ),
            other => panic!("not all: {other:?}"),
        }
        assert_eq!(
            one(r(None, Use::Write)),
            (Service::Icloud, "jexample@mac.com".into())
        );
        assert_eq!(
            one(r(Some(" A@X.com "), Use::Write)),
            (Service::Google, "a@x.com".into())
        );
        let e = r(Some("all"), Use::Write).unwrap_err();
        assert!(e.contains("only for reading mail and calendar"), "{e}");
        let e = r(Some("nobody@x.com"), Use::Read).unwrap_err();
        assert!(
            e.contains("jexample@mac.com (iCloud, main), a@x.com"),
            "{e}"
        );
    }

    /// **An older build's Gmail relink makes it main across both** (#1017
    /// §2, decision 4): reconcile's case 2 sets `mail-main` to gmail.
    #[test]
    fn an_older_builds_gmail_relink_is_main_across_both() {
        let home = vilago_core::test_support::scratch("conn-mail-reconcile");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        icloud(&home, "jexample@mac.com", 200);
        set_main(&home, &yuki(), Service::Icloud, "jexample@mac.com").unwrap();
        vilago_core::atomic::write_private(
            &cfg(&home).join(GOOGLE_APP_PASSWORD_FILE),
            "zzzzyyyyxxxxwwww",
        )
        .unwrap();
        reconcile(&home, &yuki()).unwrap();
        assert_eq!(read(cfg(&home).join(MAIL_MAIN)), "gmail");
        assert_eq!(mail_main(&home, &yuki()).unwrap().id, "a@x.com");
    }

    fn account(handle: &str, did: &str) -> vilago_core::bluesky::Account {
        vilago_core::bluesky::Account {
            handle: handle.into(),
            did: did.into(),
            pds: "https://pds.example".into(),
            dms: true,
        }
    }

    fn bluesky(home: &Path, handle: &str, did: &str, at: u64) -> Linked {
        let l = link_bluesky(
            home,
            &yuki(),
            &account(handle, did),
            &vilago_core::Secret::from("abcd-efgh-ijkl-mnop"),
            &vilago_core::Secret::from("refresh-1"),
        )
        .unwrap();
        vilago_core::atomic::replace(
            &l.dir.join(LINKED_AT),
            at.to_string().as_bytes(),
            Some(0o600),
        )
        .unwrap();
        find(home, &yuki(), Service::Bluesky, &l.id).unwrap()
    }

    fn ids(home: &Path, s: Service) -> Vec<(String, bool)> {
        linked(home, &yuki(), s)
            .into_iter()
            .map(|l| (l.id, l.main))
            .collect()
    }

    /// **The first one linked is main, and the oldest left takes over**
    /// (spec §3): disconnecting main rewrites `main` as the fallback picks.
    #[test]
    fn the_first_linked_is_main_and_the_oldest_left_takes_over() {
        let home = vilago_core::test_support::scratch("conn-first-main");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        google(&home, "b@x.com", "eeeeffffgggghhhh", 200);
        google(&home, "c@x.com", "iiiijjjjkkkkllll", 300);
        assert_eq!(
            ids(&home, Service::Google),
            [
                ("a@x.com".into(), true),
                ("b@x.com".into(), false),
                ("c@x.com".into(), false)
            ]
        );
        set_main(&home, &yuki(), Service::Google, "c@x.com").unwrap();
        assert!(unlink(&home, &yuki(), Service::Google, "c@x.com").unwrap());
        assert_eq!(
            ids(&home, Service::Google),
            [("a@x.com".into(), true), ("b@x.com".into(), false)]
        );
        assert_eq!(read(cfg(&home).join("google").join(MAIN)), "a@x.com");
        assert!(
            !unlink(&home, &yuki(), Service::Google, "c@x.com").unwrap(),
            "gone already"
        );
    }

    /// **`main` naming an account that is gone falls back to the oldest**.
    #[test]
    fn main_names_a_gone_account_and_the_oldest_answers() {
        let home = vilago_core::test_support::scratch("conn-main-gone");
        google(&home, "b@x.com", "eeeeffffgggghhhh", 200);
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        vilago_core::atomic::replace(&cfg(&home).join("google").join(MAIN), b"gone@x.com", None)
            .unwrap();
        assert_eq!(
            main_of(&home, &yuki(), Service::Google).unwrap().id,
            "a@x.com"
        );
    }

    /// **The same address in another case is the same account** (Review
    /// Focus 4): its password is replaced, its place kept.
    #[test]
    fn linking_the_same_address_in_another_case_replaces_its_password() {
        let home = vilago_core::test_support::scratch("conn-same-case");
        let first = google(&home, "Yuki@Gmail.com", "aaaabbbbccccdddd", 100);
        assert_eq!(first.id, "yuki@gmail.com");
        link_google(&home, &yuki(), "yuki@gmail.com", "eeeeffffgggghhhh").unwrap();
        let all = linked(&home, &yuki(), Service::Google);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].linked_at, 100, "its place is kept");
        let (address, pw) = mail_credentials(&all[0]).unwrap();
        assert_eq!(address, "yuki@gmail.com");
        assert_eq!(pw.expose(), "eeeeffffgggghhhh");
    }

    /// **A Bluesky account is its DID**: the same DID under a new handle is
    /// the same account, with the handle refreshed (Review Focus 4).
    #[test]
    fn a_renamed_handle_is_the_same_bluesky_account() {
        let home = vilago_core::test_support::scratch("conn-bsky-rename");
        bluesky(&home, "yuki.bsky.social", "did:plc:yuki1", 100);
        bluesky(&home, "yuki-new.bsky.social", "did:plc:yuki1", 100);
        let all = linked(&home, &yuki(), Service::Bluesky);
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0].shown, "@yuki-new.bsky.social");
        assert_eq!(
            bluesky_account(&all[0]).unwrap().handle,
            "yuki-new.bsky.social"
        );
        assert_eq!(read(all[0].dir.join(SESSION)), "refresh-1");
    }

    #[test]
    fn set_main_takes_only_a_linked_account() {
        let home = vilago_core::test_support::scratch("conn-set-main");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        google(&home, "b@x.com", "eeeeffffgggghhhh", 200);
        assert!(set_main(&home, &yuki(), Service::Google, "gone@x.com").is_err());
        assert_eq!(
            main_of(&home, &yuki(), Service::Google).unwrap().id,
            "a@x.com"
        );
        set_main(&home, &yuki(), Service::Google, "b@x.com").unwrap();
        assert_eq!(
            main_of(&home, &yuki(), Service::Google).unwrap().id,
            "b@x.com"
        );
    }

    /// **Reads look everywhere, writing uses main, a name means only that
    /// one** (spec §2-3).
    #[test]
    fn resolve_reads_all_google_and_writes_main() {
        let home = vilago_core::test_support::scratch("conn-resolve");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        google(&home, "b@x.com", "eeeeffffgggghhhh", 200);
        bluesky(&home, "yuki.bsky.social", "did:plc:yuki1", 100);
        bluesky(&home, "studio.bsky.social", "did:plc:yuki2", 200);
        let r = |s, n: Option<&str>, u| resolve(&home, &yuki(), s, n, u);
        let one = |c: Result<Chosen, String>| match c {
            Ok(Chosen::One(l)) => l.id,
            other => panic!("not one: {other:?}"),
        };
        let all = |c: Result<Chosen, String>| match c {
            Ok(Chosen::All(v)) => v.into_iter().map(|l| l.id).collect::<Vec<_>>(),
            other => panic!("not all: {other:?}"),
        };
        assert_eq!(
            all(r(Service::Google, None, Use::Read)),
            ["a@x.com", "b@x.com"]
        );
        assert_eq!(
            all(r(Service::Google, Some(" ALL "), Use::Read)),
            ["a@x.com", "b@x.com"]
        );
        assert_eq!(one(r(Service::Google, None, Use::Write)), "a@x.com");
        assert_eq!(
            one(r(Service::Google, Some("B@X.com"), Use::Write)),
            "b@x.com"
        );
        assert_eq!(
            one(r(Service::Google, Some("b@x.com"), Use::Read)),
            "b@x.com"
        );
        assert_eq!(one(r(Service::Bluesky, None, Use::Read)), "did:plc:yuki1");
        assert_eq!(
            one(r(Service::Bluesky, Some("@Studio.bsky.social"), Use::Write)),
            "did:plc:yuki2"
        );
        assert_eq!(
            one(r(Service::Bluesky, Some("studio.bsky.social"), Use::Read)),
            "did:plc:yuki2"
        );
        assert_eq!(
            one(r(Service::Bluesky, Some("did:plc:yuki2"), Use::Write)),
            "did:plc:yuki2"
        );
        for (s, u) in [
            (Service::Google, Use::Write),
            (Service::Bluesky, Use::Read),
            (Service::Bluesky, Use::Write),
        ] {
            let e = r(s, Some("all"), u).unwrap_err();
            assert!(e.contains("only for reading mail and calendar"), "{e}");
        }
        let e = r(Service::Google, Some("nobody@x.com"), Use::Write).unwrap_err();
        assert!(e.contains("nobody@x.com"), "{e}");
        assert!(e.contains("a@x.com (main), b@x.com"), "{e}");
        let e = r(Service::Bluesky, Some("@nobody.bsky.social"), Use::Read).unwrap_err();
        assert!(
            e.contains("@yuki.bsky.social (main), @studio.bsky.social"),
            "{e}"
        );
    }

    #[test]
    fn resolve_with_nothing_linked_says_set_it_up() {
        let home = vilago_core::test_support::scratch("conn-resolve-none");
        let e = resolve(&home, &yuki(), Service::Google, None, Use::Read).unwrap_err();
        assert!(e.contains("set_up, kind gmail"), "{e}");
        let e = resolve(&home, &yuki(), Service::Bluesky, Some("x"), Use::Write).unwrap_err();
        assert!(e.contains("set_up, kind bluesky"), "{e}");
    }

    /// **A directory name is the address when that is safe, else hex**.
    #[test]
    fn dir_names_are_readable_for_real_addresses_and_safe_for_odd_ones() {
        assert_eq!(
            dir_name(Service::Google, "yuki@gmail.com"),
            "yuki@gmail.com"
        );
        assert_eq!(
            dir_name(Service::Google, "j.o+e_1-2@mail.example.org"),
            "j.o+e_1-2@mail.example.org"
        );
        for odd in [
            "a/b@x.com",
            ".a@x.com",
            "..@x.com",
            "a b@x.com",
            "a@x/com",
            "é@x.com",
        ] {
            let d = dir_name(Service::Google, odd);
            assert!(d.starts_with('x'), "{odd} -> {d}");
            assert!(
                d.chars().all(|c| c.is_ascii_hexdigit() || c == 'x'),
                "{odd} -> {d}"
            );
        }
        assert_ne!(
            dir_name(Service::Google, "a/b@x.com"),
            dir_name(Service::Google, "a/c@x.com")
        );
        assert_eq!(
            dir_name(Service::Bluesky, "did:plc:abc234"),
            "did:plc:abc234"
        );
        assert_eq!(
            dir_name(Service::Bluesky, "did:web:example.com%3A8080"),
            "did:web:example.com%3A8080"
        );
        for odd in ["..", ".", "did:web:a/b", "did:plc:é"] {
            assert!(dir_name(Service::Bluesky, odd).starts_with('x'), "{odd}");
        }
    }

    /// **The old pair is a copy of main, for an older build** (spec §4).
    #[test]
    fn the_mirror_is_main_and_goes_with_the_last_account() {
        let home = vilago_core::test_support::scratch("conn-mirror");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        google(&home, "b@x.com", "eeeeffffgggghhhh", 200);
        assert_eq!(read(cfg(&home).join(GOOGLE_ACCOUNT_FILE)), "a@x.com");
        set_main(&home, &yuki(), Service::Google, "b@x.com").unwrap();
        assert_eq!(read(cfg(&home).join(GOOGLE_ACCOUNT_FILE)), "b@x.com");
        assert_eq!(
            read(cfg(&home).join(GOOGLE_APP_PASSWORD_FILE)),
            "eeeeffffgggghhhh"
        );
        assert_eq!(read(cfg(&home).join("google").join(MIRRORED)), "b@x.com");
        unlink(&home, &yuki(), Service::Google, "b@x.com").unwrap();
        assert_eq!(read(cfg(&home).join(GOOGLE_ACCOUNT_FILE)), "a@x.com");
        unlink(&home, &yuki(), Service::Google, "a@x.com").unwrap();
        for f in [GOOGLE_ACCOUNT_FILE, GOOGLE_APP_PASSWORD_FILE] {
            assert!(!cfg(&home).join(f).exists(), "{f}");
        }
        assert!(!cfg(&home).join("google").join(MIRRORED).exists());

        bluesky(&home, "yuki.bsky.social", "did:plc:yuki1", 100);
        let kept: vilago_core::bluesky::Account =
            serde_json::from_str(&read(cfg(&home).join(BLUESKY_ACCOUNT_FILE))).unwrap();
        assert_eq!(kept.did, "did:plc:yuki1");
        assert_eq!(
            read(cfg(&home).join(BLUESKY_APP_PASSWORD_FILE)),
            "abcd-efgh-ijkl-mnop"
        );
        assert!(
            !cfg(&home).join(BLUESKY_SESSION_FILE).exists(),
            "the session is not copied: an older build logs in again"
        );
    }

    /// Today's single-account files, as an older build wrote them.
    fn old_pairs(home: &Path, with_session: bool) {
        let c = cfg(home);
        std::fs::create_dir_all(&c).unwrap();
        vilago_core::atomic::write_private(&c.join(GOOGLE_ACCOUNT_FILE), "Yuki@Gmail.com").unwrap();
        vilago_core::atomic::write_private(&c.join(GOOGLE_APP_PASSWORD_FILE), "aaaabbbbccccdddd")
            .unwrap();
        vilago_core::atomic::write_private(
            &c.join(BLUESKY_ACCOUNT_FILE),
            &serde_json::to_string(&account("yuki.bsky.social", "did:plc:yuki1")).unwrap(),
        )
        .unwrap();
        vilago_core::atomic::write_private(
            &c.join(BLUESKY_APP_PASSWORD_FILE),
            "abcd-efgh-ijkl-mnop",
        )
        .unwrap();
        if with_session {
            vilago_core::atomic::write_private(&c.join(BLUESKY_SESSION_FILE), "refresh-old")
                .unwrap();
        }
    }

    /// **A person on today's single account boots into one linked main
    /// account of each** (spec §4 case 1, Review Focus 1), and the old pair
    /// still says the same to an older build.
    #[test]
    fn reconcile_carries_a_single_account_person_over() {
        let home = vilago_core::test_support::scratch("conn-carry");
        old_pairs(&home, true);
        let r = reconcile(&home, &yuki()).unwrap();
        assert!(
            r.google_gone.is_empty() && r.bluesky_gone.is_empty(),
            "{r:?}"
        );
        assert_eq!(r.said.len(), 2, "{r:?}");
        assert_eq!(
            ids(&home, Service::Google),
            [("yuki@gmail.com".into(), true)]
        );
        assert_eq!(
            ids(&home, Service::Bluesky),
            [("did:plc:yuki1".into(), true)]
        );
        let g = main_of(&home, &yuki(), Service::Google).unwrap();
        assert!(g.linked_at > 0, "from the old file's time");
        assert_eq!(mail_credentials(&g).unwrap().1.expose(), "aaaabbbbccccdddd");
        let b = main_of(&home, &yuki(), Service::Bluesky).unwrap();
        assert_eq!(read(b.dir.join(SESSION)), "refresh-old");
        assert!(
            !cfg(&home).join(BLUESKY_SESSION_FILE).exists(),
            "moved, not copied"
        );
        assert_eq!(read(cfg(&home).join(GOOGLE_ACCOUNT_FILE)), "yuki@gmail.com");
        assert_eq!(
            read(cfg(&home).join(GOOGLE_APP_PASSWORD_FILE)),
            "aaaabbbbccccdddd"
        );
        assert_eq!(
            read(cfg(&home).join(BLUESKY_APP_PASSWORD_FILE)),
            "abcd-efgh-ijkl-mnop"
        );
        // Again: nothing more to do.
        let again = reconcile(&home, &yuki()).unwrap();
        assert!(again.said.is_empty(), "{again:?}");
        assert_eq!(ids(&home, Service::Google).len(), 1);
    }

    /// **What an older build linked, a rolled-forward one takes as main**
    /// (spec §4 cases 1 and 2).
    #[test]
    fn reconcile_takes_an_older_builds_relink() {
        let home = vilago_core::test_support::scratch("conn-relink");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        google(&home, "b@x.com", "eeeeffffgggghhhh", 200);
        // An older build sets up c over its one slot.
        let c = cfg(&home);
        vilago_core::atomic::write_private(&c.join(GOOGLE_ACCOUNT_FILE), "c@x.com").unwrap();
        vilago_core::atomic::write_private(&c.join(GOOGLE_APP_PASSWORD_FILE), "iiiijjjjkkkkllll")
            .unwrap();
        reconcile(&home, &yuki()).unwrap();
        assert_eq!(
            main_of(&home, &yuki(), Service::Google).unwrap().id,
            "c@x.com"
        );
        assert_eq!(linked(&home, &yuki(), Service::Google).len(), 3);
        // And then sets b up again, with a new password.
        vilago_core::atomic::write_private(&c.join(GOOGLE_ACCOUNT_FILE), "b@x.com").unwrap();
        vilago_core::atomic::write_private(&c.join(GOOGLE_APP_PASSWORD_FILE), "mmmmnnnnoooopppp")
            .unwrap();
        reconcile(&home, &yuki()).unwrap();
        let b = main_of(&home, &yuki(), Service::Google).unwrap();
        assert_eq!(b.id, "b@x.com");
        assert_eq!(mail_credentials(&b).unwrap().1.expose(), "mmmmnnnnoooopppp");
        assert_eq!(b.linked_at, 200, "its place is kept");
    }

    /// **An older build's Bluesky session comes with its password** (#985
    /// review A-M6): set up again there, the account's new login is the
    /// older build's, and its session is taken, not lost to the mirror.
    #[test]
    fn reconcile_takes_an_older_builds_session_with_its_password() {
        let home = vilago_core::test_support::scratch("conn-old-session");
        let b = bluesky(&home, "yuki.bsky.social", "did:plc:yuki1", 100);
        let c = cfg(&home);
        vilago_core::atomic::write_private(
            &c.join(BLUESKY_APP_PASSWORD_FILE),
            "qrst-uvwx-yzab-cdef",
        )
        .unwrap();
        vilago_core::atomic::write_private(&c.join(BLUESKY_SESSION_FILE), "refresh-old").unwrap();
        reconcile(&home, &yuki()).unwrap();
        assert_eq!(read(b.dir.join(SESSION)), "refresh-old");
        assert!(!c.join(BLUESKY_SESSION_FILE).exists(), "moved, not copied");
    }

    /// **Only a DID is linked as a Bluesky account** (#985 review A-M9): an
    /// id of `main` or `mirrored` would be a folder in place of the store's
    /// own pointer files. Neither Setup nor an older build's file links one.
    #[test]
    fn a_did_that_is_not_one_is_not_linked() {
        let home = vilago_core::test_support::scratch("conn-not-a-did");
        for did in ["main", "mirrored", "x"] {
            assert!(
                link_bluesky(
                    &home,
                    &yuki(),
                    &account("yuki.bsky.social", did),
                    &vilago_core::Secret::from("abcd-efgh-ijkl-mnop"),
                    &vilago_core::Secret::from("refresh-1"),
                )
                .is_err(),
                "{did}"
            );
        }
        let c = cfg(&home);
        std::fs::create_dir_all(&c).unwrap();
        vilago_core::atomic::write_private(
            &c.join(BLUESKY_ACCOUNT_FILE),
            &serde_json::to_string(&account("yuki.bsky.social", "mirrored")).unwrap(),
        )
        .unwrap();
        vilago_core::atomic::write_private(
            &c.join(BLUESKY_APP_PASSWORD_FILE),
            "abcd-efgh-ijkl-mnop",
        )
        .unwrap();
        reconcile(&home, &yuki()).unwrap();
        assert!(linked(&home, &yuki(), Service::Bluesky).is_empty());
    }

    /// **What an older build disconnected is reported, not kept quiet**
    /// (spec §4 case 3): the caller forgets it whole.
    #[test]
    fn reconcile_reports_what_an_older_build_disconnected() {
        let home = vilago_core::test_support::scratch("conn-old-disconnect");
        google(&home, "a@x.com", "aaaabbbbccccdddd", 100);
        google(&home, "b@x.com", "eeeeffffgggghhhh", 200);
        let c = cfg(&home);
        std::fs::remove_file(c.join(GOOGLE_ACCOUNT_FILE)).unwrap();
        std::fs::remove_file(c.join(GOOGLE_APP_PASSWORD_FILE)).unwrap();
        let r = reconcile(&home, &yuki()).unwrap();
        assert_eq!(r.google_gone, ["a@x.com"]);
        assert!(
            find(&home, &yuki(), Service::Google, "a@x.com").is_some(),
            "the caller forgets it"
        );
        assert!(!c.join(GOOGLE_ACCOUNT_FILE).exists(), "not rewritten for a");
    }

    #[test]
    fn reconcile_leaves_a_person_with_nothing_alone() {
        let home = vilago_core::test_support::scratch("conn-nothing");
        let r = reconcile(&home, &yuki()).unwrap();
        assert!(r.said.is_empty() && r.google_gone.is_empty() && r.bluesky_gone.is_empty());
        assert!(!cfg(&home).join("google").exists());
        assert!(!cfg(&home).join("bluesky").exists());
    }
}
