//! **Website logins, kept** (#1110 LLD §4.10). A folder per login under the
//! person's capability config: `h/<person>/capabilities/config/site/<id>/`,
//! 0700, with its files 0600. No turn is granted that folder
//! (`turn_spawned::person_capability_dirs`). `<id>` is random, so a listing
//! names no site.

use anyhow::{Context as _, Result};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use vilago_browser::cookies::{self, Cookie};
use vilago_browser::storage::Origin;
use vilago_core::HumanId;

const ACCOUNT: &str = "account";
const LOGIN_URL: &str = "login-url";
const ORIGINS: &str = "origins";
/// Its own site's origins (Yuki, 2026-10-22, I3): the login page's and where
/// it landed when added. Only these are found, kept and loaded.
const OWN: &str = "own";
const PASSWORD: &str = "password";
const SESSION: &str = "session";
/// A login's kept local storage (t71), beside its session.
const STORAGE: &str = "storage";
const LINKED_AT: &str = "linked-at";
const STATE: &str = "state";
const USES: &str = "uses.jsonl";
const TRIED_AT: &str = "tried-at";

/// A kept login, without its password or session.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Login {
    pub(crate) id: String,
    pub(crate) account: String,
    pub(crate) url: String,
    pub(crate) origins: Vec<String>,
    pub(crate) own: Vec<String>,
}

/// **One line of a login's use log** (LLD §4.5 step 4). Never a secret.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Use {
    pub(crate) at: u64,
    pub(crate) agent: String,
    pub(crate) row: Option<String>,
    pub(crate) from: String,
    pub(crate) outcome: String,
}

fn root(home: &Path, person: &HumanId) -> PathBuf {
    crate::config::Config::capabilities_config_dir(home, &person.0).join("site")
}

fn dir(home: &Path, person: &HumanId, id: &str) -> PathBuf {
    root(home, person).join(id)
}

/// **What site logins keep per install** (#1661, step 10 in #1682): the
/// locks [`lock`] hands out, in the install's registry where they were a
/// static, by the same key.
#[derive(Default)]
struct Sites {
    locks: Mutex<Locks>,
}

type Locks = std::collections::HashMap<(PathBuf, String), Arc<Mutex<()>>>;

/// **One lock per person's logins**, by home too, so test homes don't share
/// one.
fn lock(home: &Path, person: &HumanId) -> Arc<Mutex<()>> {
    vilago_core::install::Install::of(home)
        .get::<Sites>()
        .locks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry((home.to_path_buf(), person.0.clone()))
        .or_default()
        .clone()
}

fn private(path: &Path, bytes: &[u8]) -> Result<()> {
    vilago_core::atomic::replace(path, bytes, Some(0o600))
}

/// **Add a login**, as Setup does (`site_login::add_with`): saved as given,
/// with no check (Yuki, 2026-10-24). Its folder is new, under a random id.
/// The password goes last, since a login without one isn't there.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add(
    home: &Path,
    person: &HumanId,
    account: &str,
    url: &str,
    origins: &[String],
    own: &[String],
    password: &str,
    session: &[Cookie],
    at: u64,
) -> Result<String> {
    let l = lock(home, person);
    let _held = l.lock().unwrap_or_else(|e| e.into_inner());
    // Under the lock, so two adds at once can't both keep one.
    if let Some(host) = covered(home, person, own) {
        anyhow::bail!("{}", already_kept(&host));
    }
    let r = root(home, person);
    std::fs::create_dir_all(&r).with_context(|| format!("making {}", r.display()))?;
    crate::config::set_mode(&r, 0o700)?;
    let id = vilago_browser::random_hex(8)?;
    let d = r.join(&id);
    std::fs::create_dir(&d).with_context(|| format!("making {}", d.display()))?;
    crate::config::set_mode(&d, 0o700)?;
    private(&d.join(ACCOUNT), account.as_bytes())?;
    private(&d.join(LOGIN_URL), url.as_bytes())?;
    private(&d.join(ORIGINS), origins.join("\n").as_bytes())?;
    private(&d.join(OWN), own.join("\n").as_bytes())?;
    private(&d.join(LINKED_AT), at.to_string().as_bytes())?;
    private(&d.join(SESSION), &serde_json::to_vec(session)?)?;
    // Last, and as given: a password may begin or end with a space, so not
    // `config::write_private`, which trims.
    private(&d.join(PASSWORD), password.as_bytes())?;
    Ok(id)
}

fn read(d: &Path) -> Option<Login> {
    if !d.join(PASSWORD).is_file() {
        return None;
    }
    let s = |n: &str| std::fs::read_to_string(d.join(n)).ok();
    let lines = |t: String| -> Vec<String> {
        t.lines()
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    };
    Some(Login {
        id: d.file_name()?.to_str()?.to_string(),
        account: s(ACCOUNT)?,
        url: s(LOGIN_URL)?,
        origins: lines(s(ORIGINS)?),
        own: lines(s(OWN).unwrap_or_default()),
    })
}

/// **A host of `own` that one of the person's logins already covers**, if
/// any (2c): a person keeps one login per site.
pub(crate) fn covered(home: &Path, person: &HumanId, own: &[String]) -> Option<String> {
    covered_but(home, person, own, None)
}

/// [`covered`], by a login other than `except`.
fn covered_but(
    home: &Path,
    person: &HumanId,
    own: &[String],
    except: Option<&str>,
) -> Option<String> {
    let hosts: Vec<String> = own.iter().map(|o| cookies::host_of(o)).collect();
    list(home, person)
        .into_iter()
        .filter(|l| Some(l.id.as_str()) != except)
        .find_map(|l| {
            std::iter::once(&l.url)
                .chain(&l.own)
                .map(|o| cookies::host_of(o))
                .find(|h| !h.is_empty() && hosts.contains(h))
        })
}

/// What a second login for `host` is told.
pub(crate) fn already_kept(host: &str) -> String {
    format!("a login for {host} is already kept: change its password, or remove it, in Setup")
}

/// A person's logins, by id.
pub(crate) fn list(home: &Path, person: &HumanId) -> Vec<Login> {
    let mut v: Vec<Login> = std::fs::read_dir(root(home, person))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| read(&e.path()))
        .collect();
    v.sort_by(|a, b| a.id.cmp(&b.id));
    v
}

/// **The login for `site`**: a domain or an address whose host is one of
/// the login's own site (Yuki, 2026-10-22, I3): the login page's, or where it
/// landed. A host it only passed through on its way finds nothing.
pub(crate) fn find(home: &Path, person: &HumanId, site: &str) -> Option<Login> {
    let want = cookies::host_of(site.trim());
    if want.is_empty() {
        return None;
    }
    list(home, person).into_iter().find(|l| {
        std::iter::once(&l.url)
            .chain(&l.own)
            .any(|o| cookies::host_of(o) == want)
    })
}

/// A login's password, zeroed when dropped.
pub(crate) fn password(
    home: &Path,
    person: &HumanId,
    id: &str,
) -> Result<zeroize::Zeroizing<String>> {
    let b = zeroize::Zeroizing::new(
        std::fs::read(dir(home, person, id).join(PASSWORD)).context("the login's password")?,
    );
    let s = std::str::from_utf8(&b).context("the login's password isn't text")?;
    Ok(zeroize::Zeroizing::new(s.to_string()))
}

/// A login's kept session: empty when it has none.
pub(crate) fn session(home: &Path, person: &HumanId, id: &str) -> Vec<Cookie> {
    std::fs::read(dir(home, person, id).join(SESSION))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub(crate) fn keep_session(home: &Path, person: &HumanId, id: &str, c: &[Cookie]) -> Result<()> {
    let l = lock(home, person);
    let _held = l.lock().unwrap_or_else(|e| e.into_inner());
    private(
        &dir(home, person, id).join(SESSION),
        &serde_json::to_vec(c)?,
    )
}

/// **A login's kept local storage** (t71): every origin and item `keep`
/// took, empty when there's none.
pub(crate) fn storage(home: &Path, person: &HumanId, id: &str) -> Vec<Origin> {
    std::fs::read(dir(home, person, id).join(STORAGE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// **A login's local storage, kept** beside its session, 0600, in place of
/// what was. A login removed meanwhile has no folder left, and refuses.
pub(crate) fn keep_storage(home: &Path, person: &HumanId, id: &str, s: &[Origin]) -> Result<()> {
    let l = lock(home, person);
    let _held = l.lock().unwrap_or_else(|e| e.into_inner());
    private(
        &dir(home, person, id).join(STORAGE),
        &serde_json::to_vec(s)?,
    )
}

/// **A login's last outcome** (LLD §4.9's `state`): `logged-in`, or
/// `cant-log-in` with its reason. `held` is no longer set (agent-driven
/// logins hold nothing); one written before is read by [`password_refused`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn note_state(
    home: &Path,
    person: &HumanId,
    id: &str,
    state: &str,
    code: &str,
    why: &str,
    at: u64,
    held: bool,
) -> Result<()> {
    let l = lock(home, person);
    let _held = l.lock().unwrap_or_else(|e| e.into_inner());
    let v = serde_json::json!({"state": state, "code": code, "why": why, "at": at, "held": held});
    private(&dir(home, person, id).join(STATE), v.to_string().as_bytes())
}

/// **What an agent found when a login didn't work** (agent-driven logins,
/// LLD 2026-10-24): the site refused the username or password, or something
/// else stopped it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Refused,
    Other,
}

impl Failure {
    /// Its short stable name, which Setup and the lockout read.
    pub(crate) fn code(self) -> &'static str {
        match self {
            Failure::Refused => "refused",
            Failure::Other => "other",
        }
    }
}

/// **A host of another login on the same site as `host`** (#2058): one of
/// a login's own hosts whose registrable domain, by the public suffix list,
/// is `host`'s, as the password's guard reckons a site
/// (`vilago_browser::fill::Site::holds`). So `creators.spotify.com`'s login
/// is `accounts.spotify.com`'s site, and `you.github.io`'s isn't
/// `evil.github.io`'s. None for a host with no registrable domain (an
/// address, `localhost`, a public suffix), and for the very host, which
/// [`find`] answers.
pub(crate) fn on_the_same_site(home: &Path, person: &HumanId, host: &str) -> Option<String> {
    let site = |h: &str| vilago_core::ponto::https_site(&format!("https://{h}/"));
    let want = site(host)?;
    list(home, person).into_iter().find_map(|l| {
        std::iter::once(&l.url)
            .chain(&l.own)
            .map(|o| cookies::host_of(o))
            .find(|h| !h.is_empty() && h != host && site(h).as_deref() == Some(want.as_str()))
    })
}

/// **A login didn't work, as an agent found it**: `cant-log-in`, its kind,
/// what the site said, and who found it -- the agent, the task row it was
/// on, or the chat its turn was in when it was on none (#2058), for the wake
/// when the person changes the login, and the turn (`host::turn_key`), for a
/// log to be followed back to it. Nothing is held.
#[allow(clippy::too_many_arguments)]
pub(crate) fn note_failure(
    home: &Path,
    person: &HumanId,
    id: &str,
    failure: Failure,
    why: &str,
    at: u64,
    agent: &str,
    row: Option<&str>,
    conv: &str,
    turn: &str,
) -> Result<()> {
    let l = lock(home, person);
    let _held = l.lock().unwrap_or_else(|e| e.into_inner());
    let v = serde_json::json!({"state": "cant-log-in", "code": failure.code(), "why": why,
        "at": at, "held": false, "agent": agent, "row": row, "conv": conv, "turn": turn});
    private(&dir(home, person, id).join(STATE), v.to_string().as_bytes())
}

/// **Who found a login's last failure**: the agent, and the row it was on.
pub(crate) fn failed_by(
    home: &Path,
    person: &HumanId,
    id: &str,
) -> Option<(String, Option<String>)> {
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir(home, person, id).join(STATE)).ok()?).ok()?;
    let agent = v.get("agent")?.as_str()?.to_string();
    let row = v
        .get("row")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    Some((agent, row))
}

/// **The chat a login's last failure was found in** (#2058): where its
/// agent carries on, when it was on no row, once the person changes it.
/// None for one noted before chats were.
pub(crate) fn failed_in(home: &Path, person: &HumanId, id: &str) -> Option<String> {
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir(home, person, id).join(STATE)).ok()?).ok()?;
    v.get("conv")?
        .as_str()
        .filter(|c| !c.is_empty())
        .map(str::to_string)
}

/// **Whether a login's password was refused, and so isn't typed again until
/// the person changes it** (Yuki, 2026-10-25: the lockout): an agent found
/// the site refused it, or the login step's hold before agent-driven logins
/// did -- one held without a code, written before codes were kept, counts.
pub(crate) fn password_refused(s: &State) -> bool {
    s.state == "cant-log-in" && s.code == Failure::Refused.code() || s.held && s.code.is_empty()
}

/// How many lines a login's use log keeps (LLD §4.9: a login's page shows
/// the last 50).
pub(crate) const USES_KEPT: usize = 50;

/// **One line on a login's use log**, which keeps its last [`USES_KEPT`]
/// (2c): rewritten whole, atomically, 0600.
pub(crate) fn log_use(home: &Path, person: &HumanId, id: &str, u: &Use) -> Result<()> {
    let l = lock(home, person);
    let _held = l.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir(home, person, id).join(USES);
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let new = serde_json::to_string(u)?;
    let mut lines: Vec<&str> = old.lines().filter(|l| !l.is_empty()).collect();
    lines.push(&new);
    let mut text = lines[lines.len().saturating_sub(USES_KEPT)..].join("\n");
    text.push('\n');
    private(&path, text.as_bytes()).context("the login's use log")
}

/// A login's use log, oldest first.
pub(crate) fn uses(home: &Path, person: &HumanId, id: &str) -> Vec<Use> {
    std::fs::read_to_string(dir(home, person, id).join(USES))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// **A login's last outcome, for Setup** (LLD §4.9): `not-yet` until it has
/// one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct State {
    pub(crate) state: String,
    /// Why, as a short stable name (`Why::code`), which a check reads rather
    /// than the words (#1172's review, M2).
    pub(crate) code: String,
    pub(crate) why: String,
    pub(crate) at: u64,
    pub(crate) held: bool,
}

/// A login's state (2c: the seat card and the login's page).
pub(crate) fn state(home: &Path, person: &HumanId, id: &str) -> State {
    let v: Option<serde_json::Value> = std::fs::read(dir(home, person, id).join(STATE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let at = |k: &str| v.as_ref().and_then(|v| v.get(k).cloned());
    State {
        state: at("state")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "not-yet".into()),
        code: at("code")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
        why: at("why")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
        at: at("at").and_then(|v| v.as_u64()).unwrap_or(0),
        held: at("held").and_then(|v| v.as_bool()).unwrap_or(false),
    }
}

/// The newest line of a login's use log (2c: the seat card's last use).
pub(crate) fn last_use(home: &Path, person: &HumanId, id: &str) -> Option<Use> {
    uses(home, person, id).pop()
}

/// When a login was added (2c: a login's page says so).
pub(crate) fn linked_at(home: &Path, person: &HumanId, id: &str) -> Option<u64> {
    std::fs::read_to_string(dir(home, person, id).join(LINKED_AT))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// A file gone, or never there.
fn gone(p: &Path) -> Result<()> {
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("removing {}", p.display())),
    }
}

/// **A login's username and password, changed in place** (Setup's Change;
/// agent-driven logins): the same login, saved as given with no check. A new
/// username drops the kept session and storage, which were the old account's. Then its
/// state is cleared, so a refused password is typed again (the lockout), and
/// "needs fixing" goes; cleared last, so a change cut short leaves it.
/// Only an id the person has.
pub(crate) fn replace(
    home: &Path,
    person: &HumanId,
    id: &str,
    account: &str,
    password: &str,
) -> Result<()> {
    let l = lock(home, person);
    let _held = l.lock().unwrap_or_else(|e| e.into_inner());
    let Some(was) = list(home, person).into_iter().find(|l| l.id == id) else {
        anyhow::bail!("there's no such login");
    };
    let d = dir(home, person, id);
    if was.account != account {
        private(&d.join(SESSION), b"[]")?;
        private(&d.join(STORAGE), b"[]")?;
        private(&d.join(ACCOUNT), account.as_bytes())?;
    }
    private(&d.join(PASSWORD), password.as_bytes())?;
    gone(&d.join(STATE))?;
    gone(&d.join(TRIED_AT))
}

/// **`f`, under the store's lock, if the login is still kept** (#1172's
/// review, R2): a session goes into a browser only while its login is there.
/// [`remove`] deletes under the same lock.
pub(crate) fn while_kept<T>(
    home: &Path,
    person: &HumanId,
    id: &str,
    f: impl FnOnce() -> T,
) -> Option<T> {
    let l = lock(home, person);
    let _held = l.lock().unwrap_or_else(|e| e.into_inner());
    dir(home, person, id).join(PASSWORD).is_file().then(f)
}

/// **Remove a login** (2c: Remove in Setup): its folder, the password first,
/// so that a login half removed isn't there. Only an id the person has,
/// never a path joined as given.
pub(crate) fn remove(home: &Path, person: &HumanId, id: &str) -> Result<()> {
    let l = lock(home, person);
    let _held = l.lock().unwrap_or_else(|e| e.into_inner());
    anyhow::ensure!(
        list(home, person).iter().any(|l| l.id == id),
        "there's no such login"
    );
    let d = dir(home, person, id);
    gone(&d.join(PASSWORD))?;
    std::fs::remove_dir_all(&d).with_context(|| format!("removing {}", d.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn sid() -> Cookie {
        Cookie {
            name: "sid".into(),
            value: "COOKIE-VALUE-0123".into(),
            domain: "login.example.com".into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            same_site: None,
            expires: None,
        }
    }

    fn added(home: &Path) -> String {
        add(
            home,
            &yuki(),
            "yuki@example.com",
            "https://login.example.com/login",
            &[
                "https://login.example.com".into(),
                "https://sso.example.com".into(),
                "https://app.example.com".into(),
            ],
            &[
                "https://login.example.com".into(),
                "https://app.example.com".into(),
            ],
            "  pass word ",
            &[sid()],
            1_000,
        )
        .unwrap()
    }

    #[test]
    fn a_login_is_kept_private_under_a_random_id() {
        let home = vilago_core::test_support::scratch("sites-private");
        let id = added(&home);
        assert_eq!(id.len(), 16);
        let d = root(&home, &yuki()).join(&id);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&root(&home, &yuki())), 0o700);
        assert_eq!(mode(&d), 0o700);
        for f in std::fs::read_dir(&d).unwrap().flatten() {
            let name = f.file_name().into_string().unwrap();
            // `atomic::replace`'s own lock files, beside what it writes: empty.
            if name.ends_with(".vilago-lock") {
                assert_eq!(f.metadata().unwrap().len(), 0, "{name}");
                continue;
            }
            assert_eq!(mode(&f.path()), 0o600, "{name}");
        }
        assert_eq!(
            *password(&home, &yuki(), &id).unwrap(),
            "  pass word ",
            "not trimmed"
        );
        assert_eq!(session(&home, &yuki(), &id), vec![sid()]);
    }

    /// **A login is found only by its own site** (Yuki, 2026-10-22, I3): the
    /// login page's host or where it landed, never a host it passed through
    /// on its way, such as an identity provider's.
    #[test]
    fn a_login_is_found_only_by_its_own_site() {
        let home = vilago_core::test_support::scratch("sites-find");
        let id = added(&home);
        for site in [
            "login.example.com",
            "https://app.example.com/home",
            "LOGIN.example.com",
        ] {
            assert_eq!(
                find(&home, &yuki(), site).map(|l| l.id),
                Some(id.clone()),
                "{site}"
            );
        }
        assert_eq!(find(&home, &yuki(), "https://sso.example.com/x"), None);
        assert_eq!(find(&home, &yuki(), "example.com"), None);
        assert_eq!(find(&home, &yuki(), ""), None);
        assert_eq!(
            find(&home, &HumanId("ann".into()), "login.example.com"),
            None
        );
    }

    #[test]
    fn a_login_without_its_password_isnt_there() {
        let home = vilago_core::test_support::scratch("sites-half");
        let id = added(&home);
        std::fs::remove_file(root(&home, &yuki()).join(&id).join(PASSWORD)).unwrap();
        assert!(list(&home, &yuki()).is_empty());
    }

    /// **The use log and the state hold no secret** (LLD §6).
    #[test]
    fn the_use_log_and_the_state_hold_no_secret() {
        let home = vilago_core::test_support::scratch("sites-log");
        let id = added(&home);
        let u = Use {
            at: 2_000,
            agent: "j1".into(),
            row: Some("t7".into()),
            from: "Yuki".into(),
            outcome: "Logged in to login.example.com".into(),
        };
        log_use(&home, &yuki(), &id, &u).unwrap();
        log_use(&home, &yuki(), &id, &u).unwrap();
        note_state(&home, &yuki(), &id, "logged-in", "", "", 2_000, false).unwrap();
        assert_eq!(uses(&home, &yuki(), &id), vec![u.clone(), u]);
        for f in [USES, STATE] {
            let t = std::fs::read_to_string(root(&home, &yuki()).join(&id).join(f)).unwrap();
            assert!(
                !t.contains("pass word") && !t.contains("COOKIE-VALUE"),
                "{f}: {t}"
            );
        }
    }

    /// **One login per site** (2c): the store refuses a second for a host one
    /// already covers, its landing host included, under its lock, so two adds
    /// at once can't both keep one.
    #[test]
    fn a_second_login_for_a_site_is_refused() {
        let home = vilago_core::test_support::scratch("sites-second");
        added(&home);
        let again = add(
            &home,
            &yuki(),
            "ann@example.com",
            "https://app.example.com/login",
            &["https://app.example.com".into()],
            &["https://app.example.com".into()],
            "pw",
            &[],
            2_000,
        );
        let said = format!("{:#}", again.unwrap_err());
        assert!(said.contains("already kept"), "{said}");
        assert_eq!(list(&home, &yuki()).len(), 1);
    }

    /// **Another host of a login's site is on the same site** (#2058), by the
    /// public suffix list: `sso.example.com`'s login is `accounts.example.com`'s
    /// site; `you.github.io`'s isn't `evil.github.io`'s; and the very host,
    /// or one with no registrable domain, finds none here.
    #[test]
    fn another_host_of_a_logins_site_is_on_the_same_site() {
        let home = vilago_core::test_support::scratch("sites-same-site");
        added(&home);
        assert_eq!(
            on_the_same_site(&home, &yuki(), "accounts.example.com").as_deref(),
            Some("login.example.com")
        );
        assert_eq!(on_the_same_site(&home, &yuki(), "example.org"), None);
        assert_eq!(on_the_same_site(&home, &yuki(), "localhost"), None);
        add(
            &home,
            &yuki(),
            "yuki",
            "https://you.github.io/",
            &["https://you.github.io".into()],
            &["https://you.github.io".into()],
            "pw",
            &[],
            2_000,
        )
        .unwrap();
        assert_eq!(on_the_same_site(&home, &yuki(), "evil.github.io"), None);
        assert_eq!(on_the_same_site(&home, &yuki(), "you.github.io"), None);
    }

    /// **A login's use log keeps its last 50 lines** (2c), the newest, still
    /// 0600.
    #[test]
    fn the_use_log_keeps_its_last_50() {
        let home = vilago_core::test_support::scratch("sites-use-cap");
        let id = added(&home);
        for at in 0..60 {
            let u = Use {
                at,
                agent: "j1".into(),
                row: None,
                from: "Yuki".into(),
                outcome: "Logged in".into(),
            };
            log_use(&home, &yuki(), &id, &u).unwrap();
        }
        let u = uses(&home, &yuki(), &id);
        assert_eq!(u.len(), 50);
        assert_eq!((u[0].at, u[49].at), (10, 59), "the newest");
        let f = root(&home, &yuki()).join(&id).join(USES);
        assert_eq!(
            std::fs::metadata(f).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// **A login's state, for Setup** (LLD §4.9): `not-yet` until it has an
    /// outcome, then the last one with its reason.
    #[test]
    fn a_logins_state_is_not_yet_until_it_has_an_outcome() {
        let home = vilago_core::test_support::scratch("sites-state");
        let id = added(&home);
        assert_eq!(state(&home, &yuki(), &id).state, "not-yet");
        note_state(
            &home,
            &yuki(),
            &id,
            "cant-log-in",
            "refused",
            "the site refused the password",
            2_000,
            true,
        )
        .unwrap();
        assert_eq!(
            state(&home, &yuki(), &id),
            State {
                state: "cant-log-in".into(),
                code: "refused".into(),
                why: "the site refused the password".into(),
                at: 2_000,
                held: true,
            }
        );
    }

    #[test]
    fn the_last_use_is_the_newest() {
        let home = vilago_core::test_support::scratch("sites-last-use");
        let id = added(&home);
        assert_eq!(last_use(&home, &yuki(), &id), None);
        for at in [1, 2, 3] {
            let u = Use {
                at,
                agent: "j1".into(),
                row: None,
                from: "Yuki".into(),
                outcome: "Logged in".into(),
            };
            log_use(&home, &yuki(), &id, &u).unwrap();
        }
        assert_eq!(last_use(&home, &yuki(), &id).map(|u| u.at), Some(3));
    }

    /// **A Change replaces a login's username and password in place**
    /// (agent-driven logins): the same id, saved as given; a refused
    /// password's lockout and "needs fixing" cleared; the same account keeps
    /// its session, a new one drops it.
    #[test]
    fn a_change_replaces_the_login_in_place_and_ends_its_lockout() {
        let home = vilago_core::test_support::scratch("sites-replace");
        let id = added(&home);
        keep_session(&home, &yuki(), &id, &[sid()]).unwrap();
        note_failure(
            &home,
            &yuki(),
            &id,
            Failure::Refused,
            "Incorrect password",
            2_000,
            "j1",
            Some("r1"),
            "room-yuki-j1",
            "yuki/j1 t1",
        )
        .unwrap();
        assert!(password_refused(&state(&home, &yuki(), &id)));
        assert_eq!(
            failed_by(&home, &yuki(), &id),
            Some(("j1".into(), Some("r1".into())))
        );
        let account = list(&home, &yuki())[0].account.clone();
        replace(&home, &yuki(), &id, &account, " new pass ").unwrap();
        let ids: Vec<String> = list(&home, &yuki()).into_iter().map(|l| l.id).collect();
        assert_eq!(ids, std::slice::from_ref(&id));
        assert_eq!(*password(&home, &yuki(), &id).unwrap(), " new pass ");
        assert_eq!(state(&home, &yuki(), &id).state, "not-yet");
        assert!(!password_refused(&state(&home, &yuki(), &id)));
        assert_eq!(failed_by(&home, &yuki(), &id), None);
        assert_eq!(
            session(&home, &yuki(), &id).len(),
            1,
            "the same account's session stays"
        );
        replace(&home, &yuki(), &id, "someone-else", "pw").unwrap();
        assert_eq!(list(&home, &yuki())[0].account, "someone-else");
        assert!(
            session(&home, &yuki(), &id).is_empty(),
            "a new account's isn't the old one's"
        );
        assert!(replace(&home, &yuki(), "nope", "a", "b").is_err());
    }

    /// **A login held before agent-driven logins** for its password is a
    /// refused one: it isn't typed again until the person changes it.
    #[test]
    fn an_old_hold_on_a_password_is_a_refused_one() {
        let home = vilago_core::test_support::scratch("sites-old-hold");
        let id = added(&home);
        note_state(
            &home,
            &yuki(),
            &id,
            "cant-log-in",
            "",
            "the site refused the password",
            2_000,
            true,
        )
        .unwrap();
        assert!(password_refused(&state(&home, &yuki(), &id)));
        note_failure(
            &home,
            &yuki(),
            &id,
            Failure::Other,
            "a robot check",
            2_000,
            "j1",
            None,
            "room-yuki-j1",
            "yuki/j1 t2",
        )
        .unwrap();
        assert!(
            !password_refused(&state(&home, &yuki(), &id)),
            "another kind holds nothing"
        );
    }

    /// **Remove leaves nothing of the login** (2c), and takes only an id the
    /// person has.
    /// **A login's local storage is kept 0600 beside its session** (t71),
    /// read back whole. It goes as the session goes: a new username drops
    /// both, a new password alone keeps both, and Remove leaves nothing, so
    /// a removed login keeps nothing more.
    #[test]
    fn a_logins_storage_is_kept_private_and_goes_as_its_session_does() {
        let home = vilago_core::test_support::scratch("sites-storage");
        let id = added(&home);
        let s = vec![Origin {
            origin: "https://login.example.com".into(),
            items: vec![("eden-auth-tokens".into(), "T0KEN-do-not-print".into())],
        }];
        keep_storage(&home, &yuki(), &id, &s).unwrap();
        assert_eq!(storage(&home, &yuki(), &id), s);
        let f = dir(&home, &yuki(), &id).join(STORAGE);
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
        replace(&home, &yuki(), &id, "yuki@example.com", "a new password").unwrap();
        assert_eq!(
            storage(&home, &yuki(), &id),
            s,
            "a new password alone keeps it"
        );
        assert_eq!(session(&home, &yuki(), &id).len(), 1, "and the session");
        replace(&home, &yuki(), &id, "someone@example.com", "pw").unwrap();
        assert!(
            storage(&home, &yuki(), &id).is_empty(),
            "a new username drops it"
        );
        assert!(
            session(&home, &yuki(), &id).is_empty(),
            "as it drops the session"
        );
        keep_storage(&home, &yuki(), &id, &s).unwrap();
        remove(&home, &yuki(), &id).unwrap();
        assert!(!dir(&home, &yuki(), &id).exists());
        assert!(
            keep_storage(&home, &yuki(), &id, &s).is_err(),
            "a removed login keeps nothing"
        );
    }

    #[test]
    fn remove_leaves_nothing_of_the_login() {
        let home = vilago_core::test_support::scratch("sites-remove");
        let id = added(&home);
        assert!(remove(&home, &yuki(), "../site").is_err());
        assert!(remove(&home, &HumanId("ann".into()), &id).is_err());
        assert_eq!(list(&home, &yuki()).len(), 1, "neither touched it");
        remove(&home, &yuki(), &id).unwrap();
        assert!(list(&home, &yuki()).is_empty());
        assert!(!root(&home, &yuki()).join(&id).exists());
    }
}
