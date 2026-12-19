//! **A person's Google and iCloud calendars, synced by the harness** (#448,
//! component D of the mail and calendar series; iCloud #1017).
//!
//! The app password is the harness's alone (Yuki, 2026-09-27:
//! "harness-only"), so the harness runs vdirsyncer, and agents read the
//! synced files:
//!
//! 1. [`list_calendars`] asks Google's older CalDAV address for the person's
//!    calendars with the app password: a depth-1 `PROPFIND` of the calendar
//!    home, and (#1011) a depth-0 `PROPFIND` of the principal, whose
//!    `group-membership` names every calendar shared to them or subscribed
//!    by URL; Google's Holidays and Birthdays are added for everyone.
//! 2. [`vdirsyncer_config`] writes one `caldav` storage and one `filesystem`
//!    storage per calendar, paired with `collections = null`, into the
//!    person's capabilities config directory, which only the harness reads.
//!    The password is not in it: vdirsyncer runs `cat` on the password file.
//! 3. [`khal_config`] writes a config naming each calendar's folder into the
//!    person's calendar directory, which their agents may read. No password.
//! 4. [`sync_account`] runs `vdirsyncer discover` and `vdirsyncer sync` with a
//!    deadline, **confined by Landlock** to this person's calendar directory
//!    and its sync state (read-write), and its config, the password file, its
//!    own install and the system (read-only). The calendar directory is the
//!    agents' to write (#444), so a turn can swap a calendar's folder for a
//!    link into another person's; unconfined, vdirsyncer would write and
//!    delete `.ics` files there, and a check before the run cannot see a swap
//!    during it (`deploy`, reviewing #456). Confined, whatever a link resolves
//!    to outside the grant is refused by the kernel.
//!
//! **Why the older address.** MEASURED 2026-09-27 with Yuki's account:
//! `www.google.com/calendar/dav/<account>/events/` takes the app password
//! (207), and `apidata.googleusercontent.com/caldav/v2` -- the one Google
//! documents -- answers 401, because it takes OAuth only. The older address
//! is not in Google's current documentation and could be retired; the
//! fallback then is vdirsyncer's OAuth `google_calendar` storage.
//!
//! **Why one pair per calendar.** Every Google calendar is at `<id>/events/`,
//! and that shared last segment defeats vdirsyncer's discovery (nway's
//! `vdircal` generator on base, which this follows).
//!
//! **iCloud's** (#1017, `docs/designs/2026-10-12-icloud-lld.md` §5) are
//! found as Apple's CalDAV says, at `https://caldav.icloud.com/`: the
//! principal, its calendar home -- on another host, which must be Apple's --
//! and the calendars in it that take events ([`list_icloud`]). They are
//! synced and read as Google's are, from `calendar/icloud:<address>/`.
//!
//! **Google's side is read-only, so a sync never writes to Google.** The
//! calendar directory is the agents' to write (#444), so a two-way sync --
//! nway's, "a wins" -- would carry an agent's local edit or delete to Google
//! at the next sync, past the person's approval (G). Here the `caldav`
//! storage is `read_only = true`, the pair has `partial_sync = "revert"`, so a
//! local change is put back to what Google has, and a conflict goes to Google
//! ("b wins"). Writing an event is G's, after the person says yes.

use anyhow::{bail, Context as _, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Google's older CalDAV address, which takes an app password.
pub const GOOGLE_DAV: &str = "https://www.google.com/calendar/dav";

/// How long listing the calendars may take.
const LIST_WITHIN: Duration = Duration::from_secs(30);
/// How long each vdirsyncer step may take before it and its process group
/// are killed.
const SYNC_WITHIN: Duration = Duration::from_secs(300);
/// The most of vdirsyncer's output kept for the answer.
const OUTPUT_CAP: usize = 64 * 1024;

/// The vdirsyncer config, in the person's capabilities config directory.
pub const VDIRSYNCER_CONFIG: &str = "vdirsyncer.conf";
/// vdirsyncer's sync state, beside it.
const VDIRSYNCER_STATUS: &str = "vdirsyncer-status";
/// The khal config, in the person's calendar directory.
pub const KHAL_CONFIG: &str = "khal.conf";

/// One of the person's calendars, as Google or Apple lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    /// What Google calls it: an address, or a group calendar's id.
    pub id: String,
    /// Its display name, or its id when it has none.
    pub name: String,
    /// Its CalDAV collection: `<GOOGLE_DAV>/<id, escaped>/events/`, or the
    /// address Apple gives an iCloud one.
    pub url: String,
    /// The local name: its folder, and its vdirsyncer section names.
    pub slug: String,
    /// The account's own calendar, which khal writes to by default.
    pub primary: bool,
    /// Whether the person may write it: not one Google gives them only to
    /// read -- its holidays and birthdays, a calendar subscribed by URL, one
    /// shared to see only (#1011).
    pub writable: bool,
    /// Not in the calendar home: one the principal's groups name, or one of
    /// Google's own two (#1011). It syncs apart from the home's, and its
    /// failure does not fail the account's sync.
    pub added: bool,
}

/// **Where Google and vdirsyncer are.** Google's own address, and the
/// vdirsyncer [`crate::captools::ensure_calendar_mail_tools`] installs --
/// waiting for the install begun when Gmail & Gcal was set up, or putting a
/// removed tool back (#446) -- except in a test, which points both at
/// stand-ins of its own.
struct Endpoints {
    dav: String,
    vdirsyncer: PathBuf,
}

fn endpoints(home: &Path) -> Result<Endpoints> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(e) = test_endpoints(home) {
        return Ok(e);
    }
    let tools = crate::captools::ensure_calendar_mail_tools(home)?;
    Ok(Endpoints {
        dav: GOOGLE_DAV.to_string(),
        vdirsyncer: tools.vdirsyncer,
    })
}

/// Google's address alone, for a lookup or a write that runs no vdirsyncer
/// and so need not wait for its install.
fn dav_at(home: &Path) -> String {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(e) = test_endpoints(home) {
        return e.dav;
    }
    let _ = home;
    GOOGLE_DAV.to_string()
}

/// **Apple's CalDAV** (#1017): where an iCloud account's calendars are found
/// (PR 2), and where Setup checks its app-specific password.
pub const ICLOUD_DAV: &str = "https://caldav.icloud.com/";

/// What Apple's check asks of the principal: only where it is.
const PRINCIPAL_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:current-user-principal/></d:prop></d:propfind>"#;

/// **What Apple said of an address and app-specific password** (#1017 §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppleSaid {
    /// 207: they log in.
    Takes,
    /// 401: they do not.
    Refuses,
    /// Any other answer, or none.
    Unreachable,
}

/// **Check an iCloud address and app-specific password with Apple**
/// (#1017 §3), before anything is kept: one depth-0 `PROPFIND` of
/// `current-user-principal` at `dav`, following no redirect, which could
/// carry the password elsewhere. MEASURED 2026-10-12 with Yuki's account:
/// 207 for the full address in any case, 401 for a wrong password.
/// Blocking.
pub fn apple_takes(dav: &str, address: &str, password: &vilago_core::Secret) -> AppleSaid {
    match vilago_core::http::dav_with_password(
        "PROPFIND",
        dav,
        address,
        password,
        &[("Depth", "0")],
        Some(("application/xml; charset=utf-8", PRINCIPAL_BODY)),
        LIST_WITHIN,
    ) {
        Ok((207, _)) => AppleSaid::Takes,
        Ok((401, _)) => AppleSaid::Refuses,
        Ok((status, _)) => {
            eprintln!("calendar: Apple answered {status} to a password check");
            AppleSaid::Unreachable
        }
        Err(e) => {
            eprintln!("calendar: Apple could not be reached for a password check: {e:#}");
            AppleSaid::Unreachable
        }
    }
}

/// **Where this home reaches Apple's CalDAV** (#1017): Apple's, or in a test
/// its stand-in.
pub fn icloud_dav_at(home: &Path) -> String {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(dav) = icloud_test_map(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
    {
        return dav.clone();
    }
    let _ = home;
    ICLOUD_DAV.to_string()
}

/// **What calendars keep per install** (#1661, step 8 in #1673), in the
/// install's registry where each was a static, each by the same key: the
/// tests' stand-ins, by home, and the sync locks ([`sync_lock`]).
#[derive(Default)]
struct Calendars {
    #[cfg(any(test, feature = "test-support"))]
    icloud: std::sync::Mutex<std::collections::HashMap<PathBuf, String>>,
    #[cfg(any(test, feature = "test-support"))]
    endpoints: std::sync::Mutex<std::collections::HashMap<PathBuf, (String, PathBuf)>>,
    #[cfg(any(test, feature = "test-support"))]
    khal: std::sync::Mutex<std::collections::HashMap<PathBuf, PathBuf>>,
    syncs: std::sync::Mutex<SyncLocks>,
}

/// [`sync_lock`]'s, by home, person and folder.
type SyncLocks =
    std::collections::HashMap<(PathBuf, String, PathBuf), std::sync::Arc<std::sync::Mutex<()>>>;

fn calendars(home: &Path) -> &'static Calendars {
    vilago_core::install::Install::of(home).get::<Calendars>()
}

#[cfg(any(test, feature = "test-support"))]
fn icloud_test_map(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, String>> {
    &calendars(home).icloud
}

/// This home reaches Apple's CalDAV at `dav`.
#[cfg(any(test, feature = "test-support"))]
pub fn reach_icloud_at(home: &Path, dav: &str) {
    icloud_test_map(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf(), dav.to_string());
}

#[cfg(any(test, feature = "test-support"))]
fn test_map(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, (String, PathBuf)>> {
    &calendars(home).endpoints
}

#[cfg(any(test, feature = "test-support"))]
fn test_endpoints(home: &Path) -> Option<Endpoints> {
    test_map(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .map(|(dav, vdirsyncer)| Endpoints {
            dav: dav.clone(),
            vdirsyncer: vdirsyncer.clone(),
        })
}

/// This home reaches Google at `dav` and runs `vdirsyncer`.
#[cfg(any(test, feature = "test-support"))]
pub fn reach_calendars_at(home: &Path, dav: &str, vdirsyncer: &Path) {
    test_map(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            home.to_path_buf(),
            (dav.to_string(), vdirsyncer.to_path_buf()),
        );
}

/// What a listing asks of each calendar: its name and its resource type.
const LIST_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:displayname/><d:resourcetype/></d:prop></d:propfind>"#;

/// What a listing asks of the principal: the groups it is in (#1011).
const MEMBERSHIP_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:group-membership/></d:prop></d:propfind>"#;

/// What a listing asks of an iCloud principal: its calendar home (#1017).
const HOME_SET_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><c:calendar-home-set/></d:prop></d:propfind>"#;

/// What a listing asks of each calendar in an iCloud home (#1017 §5): what
/// it is, its name, what it holds, what the person may do with it, and
/// whether it is a subscription.
const ICLOUD_LIST_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/"><d:prop><d:resourcetype/><d:displayname/><c:supported-calendar-component-set/><d:current-user-privilege-set/><cs:source/></d:prop></d:propfind>"#;

/// **Google's own calendars, for everyone** (#1011; Yuki, 2026-10-11: "add
/// holidays and birthdays for everyone"). Neither is in the principal's
/// `group-membership`; both answered the app password at these ids,
/// read-only (MEASURED 2026-10-11).
const HOLIDAYS: &str = "en.usa#holiday@group.v.calendar.google.com";
const BIRTHDAYS: &str = "addressbook#contacts@group.v.calendar.google.com";

/// The most calendars the principal's groups add to a listing (#1011):
/// each is one request on every listing and one pair in every sync.
const EXTRA_MAX: usize = 50;

/// **The person's calendars** (#1011), in order:
///
/// 1. the calendar home's, a depth-1 `PROPFIND` of `<dav>/<account>/`: each
///    response whose resource type is a calendar and whose address ends in
///    `/events/`. A failure here fails the listing, as before;
/// 2. the calendars the principal's `group-membership` names
///    ([`memberships_in`]), at most [`EXTRA_MAX`], and Google's Birthdays --
///    and its Holidays with `holidays` -- each asked for by its own address
///    ([`one_calendar`]) and sorted by id, so each keeps its folder whatever
///    order Google lists them in. A principal that cannot be read leaves the
///    home's, and is said in the log.
///
/// A calendar the home lists keeps its place; one a read group names is
/// read-only. Blocking.
pub fn list_calendars(
    dav: &str,
    account: &str,
    password: &vilago_core::Secret,
    holidays: bool,
) -> Result<Vec<Calendar>> {
    let home = format!("{dav}/{}/", escape(account));
    let xml = vilago_core::http::propfind_with_password(
        &home,
        account,
        password,
        "1",
        LIST_BODY,
        LIST_WITHIN,
    )
    .context("listing the calendars")?;
    let mut cals = calendars_in(&xml, dav, account);
    let principal = format!("{dav}/{}/user/", escape(account));
    let mut more = match vilago_core::http::propfind_with_password(
        &principal,
        account,
        password,
        "0",
        MEMBERSHIP_BODY,
        LIST_WITHIN,
    ) {
        Ok(xml) => memberships_in(&xml),
        Err(e) => {
            eprintln!(
                "calendar: {account}'s shared and subscribed calendars could not be listed, \
                 so only its own are synced: {e:#}"
            );
            Vec::new()
        }
    };
    for c in &mut cals {
        if more
            .iter()
            .any(|(id, write)| !write && id.eq_ignore_ascii_case(&c.id))
        {
            c.writable = false;
        }
    }
    more.retain(|(id, _)| !cals.iter().any(|c| c.id.eq_ignore_ascii_case(id)));
    more.sort_by(|a, b| a.0.cmp(&b.0));
    if more.len() > EXTRA_MAX {
        eprintln!(
            "calendar: {account} is in {} calendars' groups; only the first {EXTRA_MAX} are synced",
            more.len()
        );
        more.truncate(EXTRA_MAX);
    }
    for (id, on) in [(BIRTHDAYS, true), (HOLIDAYS, holidays)] {
        let known = cals.iter().any(|c| c.id.eq_ignore_ascii_case(id))
            || more.iter().any(|(m, _)| m.eq_ignore_ascii_case(id));
        if on && !known {
            more.push((id.to_string(), false));
        }
    }
    more.sort_by(|a, b| a.0.cmp(&b.0));
    // **Asked for at once**: a listing also comes before every write.
    let found: Vec<Option<Calendar>> = std::thread::scope(|s| {
        let asks: Vec<_> = more
            .iter()
            .map(|(id, _)| s.spawn(move || one_calendar(dav, account, password, id)))
            .collect();
        asks.into_iter().map(|a| a.join().ok().flatten()).collect()
    });
    let mut taken: std::collections::BTreeSet<String> =
        cals.iter().map(|c| c.slug.clone()).collect();
    for ((_, write), c) in more.iter().zip(found) {
        let Some(mut c) = c else { continue };
        c.slug = slug(&c.name, &mut taken);
        c.primary = false;
        c.writable = *write;
        c.added = true;
        cals.push(c);
    }
    Ok(cals)
}

/// **One calendar, asked for by its id** (#1011): a depth-0 `PROPFIND` of
/// `<dav>/<id, escaped>/events/`, and the calendar only if Google's answer
/// is that address and a calendar. `None`, said in the log, for one Google
/// does not give -- unshared since, or one this account does not have -- so
/// a sync goes on without it. Blocking.
fn one_calendar(
    dav: &str,
    account: &str,
    password: &vilago_core::Secret,
    id: &str,
) -> Option<Calendar> {
    let url = format!("{dav}/{}/events/", escape(id));
    match vilago_core::http::propfind_with_password(
        &url,
        account,
        password,
        "0",
        LIST_BODY,
        LIST_WITHIN,
    ) {
        Ok(xml) => {
            let found = calendars_in(&xml, dav, account)
                .into_iter()
                .find(|c| c.id.eq_ignore_ascii_case(id));
            if found.is_none() {
                eprintln!("calendar: {account}: Google's answer for {id} is not that calendar, so it is left out");
            }
            found
        }
        Err(e) => {
            eprintln!("calendar: {account}: {id} could not be reached, so it is left out: {e:#}");
            None
        }
    }
}

/// **An account's calendars** (#1011, #1017): Google's [`list_calendars`]
/// with its credentials, Holidays only in Gmail's own main account -- the
/// same holidays in each account's copy would be read twice, and they are
/// Google's whichever kind is main (#1017 §5) -- or, for an iCloud account,
/// Apple's [`list_icloud`].
pub fn calendars_of(
    home: &Path,
    person: &vilago_core::HumanId,
    l: &crate::connections::Linked,
    dav: &str,
) -> Result<(String, vilago_core::Secret, Vec<Calendar>)> {
    let (account, password) = crate::connections::mail_credentials(l)?;
    let calendars = match l.service {
        crate::connections::Service::Icloud => list_icloud(
            &icloud_dav_at(home),
            &account,
            &password,
            !icloud_stand_in(home),
        )?,
        _ => {
            let main =
                crate::connections::main_of(home, person, crate::connections::Service::Google)
                    .is_some_and(|m| m.id == l.id);
            list_calendars(dav, &account, &password, main)?
        }
    };
    Ok((account, password, calendars))
}

/// **An iCloud account's calendars** (#1017 §5), from Apple's CalDAV at
/// `discover`:
/// 1. the principal: a depth-0 `PROPFIND` of `current-user-principal`, its
///    href joined to `discover`;
/// 2. the calendar home: a depth-0 `PROPFIND` of `calendar-home-set` at the
///    principal, joined to the principal's address. **With `strict` it must
///    be Apple's** ([`apple_host_ok`]) -- the password goes there next, and
///    to every calendar under it -- or nothing is sent there;
/// 3. a depth-1 `PROPFIND` of the home: [`icloud_calendars_in`].
///
/// MEASURED 2026-10-12 with Yuki's account: no redirect anywhere, and the home
/// on `p142-caldav.icloud.com:443`. Blocking.
fn list_icloud(
    discover: &str,
    account: &str,
    password: &vilago_core::Secret,
    strict: bool,
) -> Result<Vec<Calendar>> {
    let ask = |url: &str, depth: &str, body: &str| {
        vilago_core::http::propfind_with_password(url, account, password, depth, body, LIST_WITHIN)
    };
    let href_of = |xml: &str, prop: &str, base: &str| {
        elements(xml, "response").into_iter().find_map(|r| {
            first(&found_props(r), prop)
                .and_then(|p| first(p, "href"))
                .map(|h| joined_url(base, h))
        })
    };
    let xml = ask(discover, "0", PRINCIPAL_BODY).context("asking Apple where the account is")?;
    let principal = href_of(&xml, "current-user-principal", discover)
        .context("Apple named no principal for the account")?;
    // **The principal is sent the password next** (#1017; the PR 2 review):
    // on the discovery address's own host, or Apple's.
    if strict && host_of(&principal) != host_of(discover) && !apple_host_ok(&principal) {
        bail!(
            "Apple named the account's principal on {}, which isn't Apple's, so the calendar \
             was not synced",
            host_of(&principal)
        );
    }
    let xml = ask(&principal, "0", HOME_SET_BODY).context("asking Apple for the calendar home")?;
    let home = href_of(&xml, "calendar-home-set", &principal)
        .context("Apple named no calendar home for the account")?;
    if strict && !apple_host_ok(&home) {
        bail!(
            "Apple named a calendar home on {}, which isn't Apple's, so the calendar was not synced",
            host_of(&home)
        );
    }
    let xml = ask(&home, "1", ICLOUD_LIST_BODY).context("listing the calendars")?;
    Ok(icloud_calendars_in(&xml, &home))
}

/// **The calendars in an iCloud home's depth-1 answer** (#1017 §5): each
/// response on the home's host and under its path, not the home itself,
/// whose resource type is a calendar and which takes events -- VEVENT, or no
/// component set at all (RFC 4791's default). Reminders lists (VTODO only),
/// the inbox, the notifications and the outbox are left out; so is anything
/// off the home, which is said in the log.
///
/// Each one's `id` is its last segment, unescaped; its `name` its display
/// name, or the id; its `url` its absolute address. It is writable with
/// `write`, `write-content` or `all` among the person's privileges, and no
/// `cs:source`; one with a `cs:source` is a subscription, `added`, synced
/// apart. **The account's own** (`primary`) is the only writable one, when
/// there is exactly one: iCloud names no default. **Slugs are given in id
/// order**, so a calendar keeps its folder whatever order Apple lists them
/// in.
fn icloud_calendars_in(xml: &str, home_url: &str) -> Vec<Calendar> {
    let origin = host_of(home_url);
    let home_path = home_url[origin.len()..].trim_end_matches('/');
    let mut found: Vec<Calendar> = Vec::new();
    for resp in elements(xml, "response") {
        let Some(href) = first(resp, "href") else {
            continue;
        };
        let url = joined_url(home_url, href);
        let Some(path) = url.strip_prefix(origin) else {
            eprintln!(
                "calendar: Apple listed a calendar on {}, off the calendar home's host; left out",
                host_of(&url)
            );
            continue;
        };
        let bare = path.trim_end_matches('/');
        if bare == home_path {
            continue;
        }
        let Some(seg) = bare
            .strip_prefix(home_path)
            .and_then(|r| r.strip_prefix('/'))
            .filter(|s| !s.is_empty() && !s.contains('/') && *s != "." && *s != "..")
        else {
            eprintln!("calendar: Apple listed {bare}, off the calendar home; left out");
            continue;
        };
        let props = found_props(resp);
        let is_calendar =
            first(&props, "resourcetype").is_some_and(|rt| first(rt, "calendar").is_some());
        let takes_events = first(&props, "supported-calendar-component-set").is_none_or(|set| {
            comp_names(set)
                .iter()
                .any(|c| c.eq_ignore_ascii_case("VEVENT"))
        });
        if !is_calendar || !takes_events {
            continue;
        }
        let subscribed = first(&props, "source")
            .and_then(|s| first(s, "href"))
            .is_some_and(|h| !h.trim().is_empty());
        let may_write = first(&props, "current-user-privilege-set").is_some_and(|p| {
            ["write", "write-content", "all"]
                .iter()
                .any(|w| first(p, w).is_some())
        });
        let id = unescape(seg);
        let name = first(&props, "displayname")
            .map(|n| xml_unescape(n).trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| id.clone());
        found.push(Calendar {
            url: format!("{origin}{bare}/"),
            primary: false,
            writable: may_write && !subscribed,
            added: subscribed,
            slug: String::new(),
            id,
            name,
        });
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    let mut taken = std::collections::BTreeSet::new();
    for c in &mut found {
        c.slug = slug(&c.name, &mut taken);
    }
    let writable: Vec<usize> = (0..found.len()).filter(|&i| found[i].writable).collect();
    if let [only] = writable[..] {
        found[only].primary = true;
    }
    found
}

/// **Whether this home's Apple is a test's stand-in** (#1017), whose
/// calendar home is on a local port: only then is a home that isn't Apple's
/// let through. Never outside a test.
fn icloud_stand_in(home: &Path) -> bool {
    #[cfg(any(test, feature = "test-support"))]
    if icloud_test_map(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(home)
    {
        return true;
    }
    let _ = home;
    false
}

/// Percent-escape what a CalDAV path segment cannot carry as it is: an id is
/// an address or a group calendar's `…@group.calendar.google.com`.
pub fn escape(id: &str) -> String {
    id.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Undo [`escape`] on an address Google sent: each `%` and two hex digits
/// becomes that byte.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// **Each `response` in a multistatus answer**: the text before each closing
/// `</…:response>`, whatever its namespace prefix. The first piece also holds
/// the answer's opening, which has no calendar in it.
fn responses(xml: &str) -> Vec<&str> {
    let lower = xml.to_ascii_lowercase();
    let mut out = Vec::new();
    let (mut from, mut i) = (0, 0);
    while let Some(j) = lower[i..].find("response>") {
        let at = i + j;
        let closing = lower[..at]
            .rfind('<')
            .is_some_and(|lt| lower[lt..].starts_with("</") && !lower[lt..at].contains('>'));
        if closing {
            out.push(&xml[from..at]);
            from = at + "response>".len();
        }
        i = at + "response>".len();
    }
    out
}

/// The text of the first `<…:tag>` element in `xml`, whatever its namespace
/// prefix, or `None`.
fn element<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let lower = xml.to_ascii_lowercase();
    let open = [format!(":{tag}>"), format!("<{tag}>")]
        .into_iter()
        .filter_map(|o| lower.find(&o).map(|i| i + o.len()))
        .min()?;
    let close = lower[open..].find("</")? + open;
    Some(&xml[open..close])
}

/// `https://host` of `https://host/calendar/dav`: what an `href` Google sends
/// is relative to.
fn host_of(dav: &str) -> &str {
    dav.find("://")
        .and_then(|i| dav[i + 3..].find('/').map(|j| &dav[..i + 3 + j]))
        .unwrap_or(dav)
}

/// **The calendars in a `PROPFIND` answer**: each `response` whose resource
/// type is a calendar and whose `href` ends in `/events/` -- the home, the
/// inbox and the outbox are not. Slugs are given in the answer's order, so the
/// same answer always gives the same folders.
fn calendars_in(xml: &str, dav: &str, account: &str) -> Vec<Calendar> {
    let host = host_of(dav);
    let mut taken = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for resp in responses(xml) {
        let lower = resp.to_ascii_lowercase();
        if !(lower.contains(":calendar/>") || lower.contains(":calendar />")) {
            continue;
        }
        let Some(href) = element(resp, "href").map(str::trim) else {
            continue;
        };
        let bare = href.trim_end_matches('/');
        let Some(id) = bare
            .strip_suffix("/events")
            .and_then(|p| p.split_once("/calendar/dav/"))
            .map(|(_, id)| unescape(id))
        else {
            continue;
        };
        let name = element(resp, "displayname")
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| id.clone());
        out.push(Calendar {
            url: format!("{host}{bare}/"),
            primary: id.eq_ignore_ascii_case(account),
            writable: true,
            added: false,
            slug: slug(&name, &mut taken),
            id,
            name,
        });
    }
    out
}

/// **The calendars a principal's `group-membership` names** (#1011), each
/// with whether the person may write it, in Google's order; an id once.
///
/// MEASURED 2026-10-11 with Yuki's account: the calendar home lists only the
/// calendars Google counts as the person's, ticked at syncselect or not.
/// Every calendar shared to them by another person and every calendar
/// subscribed by URL is instead a delegation group of Apple's in the
/// principal's `group-membership`, `/calendar/dav/<id>/user/
/// calendar-proxy-read/` or `…-write/`, and each answered `<id>/events/`
/// with the app password. Only an `href` inside that property, of that
/// shape, is a calendar; an id in both groups is writable.
fn memberships_in(xml: &str) -> Vec<(String, bool)> {
    let lower = xml.to_ascii_lowercase();
    let Some(open) = [":group-membership>", "<group-membership>"]
        .into_iter()
        .filter_map(|o| lower.find(o).map(|i| i + o.len()))
        .min()
    else {
        return Vec::new();
    };
    // The next `group-membership>` closes it: it holds no other.
    let close = lower[open..]
        .find("group-membership>")
        .map_or(xml.len(), |i| open + i);
    let (inside, lower) = (&xml[open..close], &lower[open..close]);
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut i = 0;
    while let Some(j) = lower[i..].find("href>") {
        let at = i + j;
        let text = at + "href>".len();
        i = text;
        // An opening tag only, `<href>` or `<x:href>`, not `</x:href>`.
        if lower[..at]
            .rfind('<')
            .is_none_or(|lt| lower[lt..].starts_with("</"))
        {
            continue;
        }
        let end = lower[text..].find('<').map_or(inside.len(), |k| text + k);
        let Some((id, write)) = proxy_group(&inside[text..end]) else {
            continue;
        };
        match out.iter_mut().find(|(o, _)| o.eq_ignore_ascii_case(&id)) {
            Some(seen) => seen.1 |= write,
            None => out.push((id, write)),
        }
    }
    out
}

/// The calendar id in a delegation group's `href`,
/// `/calendar/dav/<id>/user/calendar-proxy-{read,write}/`, and whether it is
/// the write group; `None` for any other `href`.
fn proxy_group(href: &str) -> Option<(String, bool)> {
    let path = href.trim().trim_end_matches('/');
    let (_, rest) = path.split_once("/calendar/dav/")?;
    let (id, group) = rest.rsplit_once("/user/")?;
    let write = match group {
        "calendar-proxy-write" => true,
        "calendar-proxy-read" => false,
        _ => return None,
    };
    let id = unescape(id);
    (!id.is_empty() && !id.contains('/')).then_some((id, write))
}

/// **Each `<…:tag …>` element in `xml`, in order** (#1017), CDATA and
/// comments read as text ([`opaque_end`]), whatever its
/// namespace prefix and attributes -- Apple writes `<href xmlns="DAV:">`
/// where Google writes `<D:href>` -- each as its body to its own closing tag,
/// `""` when it closes itself. An element whose name only starts with `tag`
/// is not one. DAV never nests an element in one of its own name, so the
/// first closing tag of that name is the element's own.
fn elements<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let lower = xml.to_ascii_lowercase();
    let t = tag.to_ascii_lowercase();
    let local = |name: &str| name.rsplit(':').next().unwrap_or("").to_string();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(lt) = lower[i..].find('<').map(|j| i + j) {
        if let Some(after) = opaque_end(&lower, lt) {
            i = after;
            continue;
        }
        let Some(gt) = lower[lt..].find('>').map(|j| lt + j) else {
            break;
        };
        let inner = &lower[lt + 1..gt];
        i = gt + 1;
        if inner.starts_with(['/', '?', '!']) {
            continue;
        }
        let name = inner
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        if local(name) != t {
            continue;
        }
        if inner.ends_with('/') {
            out.push("");
            continue;
        }
        let mut k = gt + 1;
        let mut end = None;
        while let Some(c) = lower[k..].find('<').map(|j| k + j) {
            if let Some(after) = opaque_end(&lower, c) {
                k = after;
                continue;
            }
            if !lower[c..].starts_with("</") {
                k = c + 1;
                continue;
            }
            let Some(cg) = lower[c..].find('>').map(|j| c + j) else {
                break;
            };
            if local(lower[c + 2..cg].trim()) == t {
                end = Some(c);
                break;
            }
            k = cg + 1;
        }
        let Some(end) = end else {
            break;
        };
        out.push(&xml[gt + 1..end]);
        i = end;
    }
    out
}

/// **Where a CDATA section or a comment that starts at `at` ends**, past its
/// close, or the text's end (#1017; the PR 2 review): what is in one is text,
/// never markup -- an event's data, which others write, may be in one.
fn opaque_end(lower: &str, at: usize) -> Option<usize> {
    for (open, close) in [("<![cdata[", "]]>"), ("<!--", "-->")] {
        if lower[at..].starts_with(open) {
            let from = at + open.len();
            return Some(
                lower[from..]
                    .find(close)
                    .map_or(lower.len(), |j| from + j + close.len()),
            );
        }
    }
    None
}

/// The first of [`elements`], or `None`.
fn first<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    elements(xml, tag).into_iter().next()
}

/// **What a `response` says it has** (#1017): the `prop`s of its
/// `propstat`s whose status is 200, joined. Apple answers each property it
/// lacks in a 404 `propstat` of its own (MEASURED 2026-10-12), which is not
/// that property.
fn found_props(resp: &str) -> String {
    elements(resp, "propstat")
        .into_iter()
        .filter(|ps| first(ps, "status").is_some_and(|s| s.contains(" 200 ")))
        .flat_map(|ps| elements(ps, "prop"))
        .collect()
}

/// The `name`s of the `comp`s in a `supported-calendar-component-set`, as
/// Apple quotes them -- `name='VEVENT'` -- or with double quotes.
fn comp_names(set: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(j) = set[i..].find("name=") {
        let at = i + j + "name=".len();
        i = at;
        let Some(q) = set[at..].chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            continue;
        };
        if let Some(end) = set[at + 1..].find(q) {
            out.push(set[at + 1..at + 1 + end].to_string());
            i = at + 1 + end;
        }
    }
    out
}

/// **`href` as an absolute address, from where it came** (#1017): whole when
/// it has a scheme; on `base`'s scheme, host and port when it starts with
/// `/`; else beside `base`'s last segment. XML's escapes are undone first.
fn joined_url(base: &str, href: &str) -> String {
    let href = xml_unescape(href.trim());
    let href = href.trim();
    if href.contains("://") {
        return href.to_string();
    }
    if href.starts_with('/') {
        return format!("{}{href}", host_of(base));
    }
    let dir = &base[..base.rfind('/').map_or(base.len(), |i| i + 1)];
    format!("{dir}{href}")
}

/// **Whether `url` is Apple's** (#1017 §5): `https`, on `icloud.com` or a
/// host ending `.icloud.com`, on port 443 or none, with no name or password
/// in it. The calendar home Apple names is where the password goes next,
/// and to every calendar under it.
pub fn apple_host_ok(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    let host = host.to_ascii_lowercase();
    let host_ok = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && (host == "icloud.com" || host.ends_with(".icloud.com"));
    host_ok && port.is_none_or(|p| p == "443")
}

/// **A calendar's local name**: lower case, runs of anything but a letter or
/// a digit made one `_`, and `_2`, `_3` … after a name already taken.
/// vdirsyncer's section names take only letters, digits and `_`, and it is
/// also the folder's name.
fn slug(name: &str, taken: &mut std::collections::BTreeSet<String>) -> String {
    let mut s = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.ends_with('_') {
            s.push('_');
        }
    }
    let s = s.trim_matches('_').to_string();
    let base = if s.is_empty() {
        "calendar".to_string()
    } else {
        s
    };
    let mut s = base.clone();
    let mut n = 2;
    while taken.contains(&s) {
        s = format!("{base}_{n}");
        n += 1;
    }
    taken.insert(s.clone());
    s
}

/// A value as vdirsyncer's config reads one: JSON.
fn json(s: &str) -> String {
    serde_json::Value::from(s).to_string()
}

/// **The vdirsyncer config**: for each calendar a read-only `caldav` storage
/// at its address, logged in as `account` with the password `cat` reads from
/// `password_file`, a `filesystem` storage in `calendar_dir/<slug>/`, and a
/// pair of them with `collections = null`, `partial_sync = "revert"` and
/// `conflict_resolution = "b wins"`: nothing local reaches Google.
fn vdirsyncer_config(
    calendars: &[Calendar],
    account: &str,
    password_file: &Path,
    calendar_dir: &Path,
    status: &Path,
) -> String {
    let mut out = format!(
        "# Written by the harness on every calendar sync (#448); edits are lost.\n\
         # The password is not here: vdirsyncer runs `cat` on its file.\n\n\
         [general]\nstatus_path = {}\n",
        json(&format!("{}/", status.display()))
    );
    for c in calendars {
        out.push_str(&format!(
            "\n# {name}\n[pair cal_{s}]\na = \"local_{s}\"\nb = \"remote_{s}\"\ncollections = null\n\
             partial_sync = \"revert\"\nconflict_resolution = \"b wins\"\n\n\
             [storage local_{s}]\ntype = \"filesystem\"\npath = {path}\nfileext = \".ics\"\n\n\
             [storage remote_{s}]\ntype = \"caldav\"\nread_only = true\nurl = {url}\n\
             username = {user}\npassword.fetch = [\"command\", \"cat\", {pw}]\n",
            // In a comment line: a name with a line break in it would start
            // a section of its own.
            name = c.name.chars().filter(|c| !c.is_control()).collect::<String>(),
            s = c.slug,
            path = json(&format!("{}/{}/", calendar_dir.display(), c.slug)),
            url = json(&c.url),
            user = json(account),
            pw = json(&password_file.display().to_string()),
        ));
    }
    out
}

/// **The khal config**: each calendar's folder, khal's cache in the calendar
/// directory, the account's own calendar as the default, and ISO dates and a
/// 24-hour clock. No password.
///
/// **ISO, because khal parses dates in its locale's format.** MEASURED with
/// khal 0.14.1 on base, 2026-09-27: without a `[locale]`, `list 2026-09-29
/// 2026-10-13` failed with `Could not parse`; the default there is
/// `09/29/2026`, which a turn would have to guess at. With it, that range
/// lists, and every date khal prints is one a turn can pass back.
fn khal_config(calendars: &[Calendar], calendar_dir: &Path) -> String {
    let mut out = String::from(
        "# Written by the harness on every calendar sync (#448): the calendars\n\
         # vdirsyncer keeps in this folder. No password is here.\n\n[calendars]\n",
    );
    for c in calendars {
        out.push_str(&format!(
            "\n[[{s}]]\npath = {}/{s}/\ntype = calendar\n",
            calendar_dir.display(),
            s = c.slug
        ));
    }
    out.push_str(&format!(
        "\n[sqlite]\npath = {}/.khal.db\n",
        calendar_dir.display()
    ));
    if let Some(p) = calendars.iter().find(|c| c.primary) {
        out.push_str(&format!("\n[default]\ndefault_calendar = {}\n", p.slug));
    }
    out.push_str(
        "\n[locale]\ndateformat = %Y-%m-%d\nlongdateformat = %Y-%m-%d\n\
         datetimeformat = %Y-%m-%d %H:%M\nlongdatetimeformat = %Y-%m-%d %H:%M\n\
         timeformat = %H:%M\n",
    );
    out
}

/// **The directories vdirsyncer's install needs to read**: the one above the
/// `bin/` its real path is in -- for a uv tool, its environment -- the same
/// for the interpreter its script names, and, for either under a Homebrew
/// `Cellar/`, the Homebrew prefix, whose libraries that interpreter loads.
///
/// MEASURED on base, 2026-09-27 (`deploy`, re-reviewing #456): Homebrew's
/// vdirsyncer is a script whose interpreter is its `libexec/bin/python`, a
/// link to `…/Cellar/python@3.14/3.14.7/bin/python3.14`, which loads two
/// libraries from under `/home/linuxbrew/.linuxbrew`. Granting only
/// vdirsyncer's own install left the interpreter outside the sandbox.
fn install_roots(bin: &Path) -> Result<Vec<PathBuf>> {
    let real = std::fs::canonicalize(bin).with_context(|| format!("finding {}", bin.display()))?;
    let mut found = vec![real.clone()];
    if let Some(interpreter) = shebang(&real).and_then(|i| std::fs::canonicalize(i).ok()) {
        found.push(interpreter);
    }
    Ok(roots_of(&found))
}

/// [`install_roots`]' rule, on paths already made real.
fn roots_of(found: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for p in found {
        let above_bin = p.parent().and_then(Path::parent).map(Path::to_path_buf);
        let prefix = p
            .to_str()
            .and_then(|s| s.find("/Cellar/").map(|i| PathBuf::from(&s[..i])));
        // **Never `/`** (`deploy`, re-reviewing #459): an interpreter
        // directly under `/bin` -- a system without merged `/usr` -- would
        // otherwise grant the whole filesystem. `/bin` and `/lib` are granted
        // with the system paths instead, where they are directories.
        for r in [above_bin, prefix].into_iter().flatten() {
            if r != Path::new("/") && !roots.contains(&r) {
                roots.push(r);
            }
        }
    }
    roots
}

/// The interpreter a script's `#!` line names, when it names one by path.
/// `#!/usr/bin/env python3` names `env`, which is under `/usr` already.
fn shebang(script: &Path) -> Option<PathBuf> {
    use std::io::Read as _;
    let mut head = [0u8; 256];
    let n = std::fs::File::open(script).ok()?.read(&mut head).ok()?;
    let line = std::str::from_utf8(&head[..n]).ok()?.lines().next()?;
    let path = line.strip_prefix("#!")?.split_whitespace().next()?;
    Some(PathBuf::from(path))
}

/// **The Landlock rules vdirsyncer runs under.** Read-write: this person's
/// calendar directory and the sync state. Read-only: the config, the
/// password file (which `cat` reads for it), vdirsyncer's install and its
/// interpreter's ([`install_roots`]), and what every turn is given of the
/// system. The network is left open: it has to reach Google or Apple.
fn vdirsyncer_sandbox(
    bin: &Path,
    calendar_dir: &Path,
    status: &Path,
    config: &Path,
    password: &Path,
) -> Result<vilago_sandbox::BuiltSandbox> {
    // The account's calendar folder as itself, never through a link (#985
    // review): it is in the agents' directory, which they can rewrite.
    tool_sandbox(bin, &[status], &[config, password], true)?
        .rw_dir_exact(calendar_dir)
        .build()
        .context("confining vdirsyncer")
}

/// **The Landlock rules an external tool the harness runs is given** -- the
/// calendar's vdirsyncer, mail send's mxr (#471): read-write to `rw`,
/// read-only to `ro`, to its own install and its interpreter's
/// ([`install_roots`]), and to what every turn is given of the system.
///
/// **`network` says whether it may reach the network.** vdirsyncer and mxr
/// exist to reach Google and pass `true`; khal reading the synced files
/// (#853) passes `false`, since it has nothing to fetch.
pub fn tool_sandbox(
    bin: &Path,
    rw: &[&Path],
    ro: &[&Path],
    network: bool,
) -> Result<vilago_sandbox::Sandbox> {
    let mut sb = vilago_sandbox::Sandbox::new();
    if network {
        sb = sb.allow_network();
    }
    for p in rw {
        sb = sb.rw(p);
    }
    for p in ro {
        sb = sb.ro(p);
    }
    for root in install_roots(bin)? {
        sb = sb.ro(root);
    }
    // `/bin` and `/lib` only where they are directories of their own: with
    // merged `/usr` they are links into it, granted already.
    for p in ["/bin", "/lib"] {
        if std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) {
            sb = sb.ro(p);
        }
    }
    for p in ["/usr", "/etc", "/lib64", "/proc"] {
        if Path::new(p).exists() {
            sb = sb.ro(p);
        }
    }
    // DNS, as a turn's sandbox grants it: a systemd-resolved host answers
    // through a socket under /run, which is dialled.
    for p in ["/run/systemd/resolve", "/run/nscd", "/run/resolvconf"] {
        if Path::new(p).exists() {
            sb = sb.ro_with_sockets(p);
        }
    }
    if Path::new("/dev/null").exists() {
        sb = sb.rw("/dev/null");
    }
    Ok(sb)
}

/// **The person's main mail account's address and app password** (#455,
/// #985, #1017), Gmail's or iCloud's, which only the harness reads. `Err`
/// says neither is set up.
pub fn credentials(
    home: &Path,
    person: &vilago_core::HumanId,
) -> Result<(String, vilago_core::Secret)> {
    crate::connections::mail_credentials(&mail_main_account(home, person)?)
}

/// **The person's main mail account** (#985, #1017 §2), Gmail's or
/// iCloud's, or the error a tool says when there is none.
pub fn mail_main_account(
    home: &Path,
    person: &vilago_core::HumanId,
) -> Result<crate::connections::Linked> {
    match crate::connections::mail_main(home, person) {
        Some(l) => Ok(l),
        None => bail!(
            "Gmail or iCloud is not set up for {}: ask for the Setup card with set_up",
            person.0
        ),
    }
}

/// **The account a write was pinned to, while it is linked as that kind**
/// (#985, #1017): `account` with `kind` -- none is Gmail, as every write
/// asked before #1017 was. One no longer linked as that kind, or of a kind
/// this build doesn't know, writes nothing. A write asked before #985 names
/// no account, and goes to Gmail's own main, as then.
fn pinned_account(
    home: &Path,
    person: &vilago_core::HumanId,
    account: Option<&str>,
    kind: Option<&str>,
    nothing: &str,
) -> Result<crate::connections::Linked> {
    use crate::connections::{find, main_of, Service};
    // Nothing linked at all is said as not set up.
    mail_main_account(home, person)?;
    let Some(a) = account else {
        return main_of(home, person, Service::Google).with_context(|| {
            format!("there is no Gmail account to write to, so nothing was {nothing}")
        });
    };
    let service = match kind {
        None => Service::Google,
        Some(k) => match Service::of_kind(k).filter(|s| s.is_mail()) {
            Some(s) => s,
            None => bail!("{k:?} is not a kind of mail account, so nothing was {nothing}"),
        },
    };
    find(home, person, service, a)
        .with_context(|| format!("{a} isn't linked any more, so nothing was {nothing}"))
}

/// **Where one account's calendars are copied** (#985):
/// `calendar/<its directory name>/`, beside the person's other accounts'. Its
/// sync's config, state and stamp are in the account's own directory.
pub fn copy_of(
    home: &Path,
    person: &vilago_core::HumanId,
    l: &crate::connections::Linked,
) -> PathBuf {
    let dir = crate::connections::dir_name(l.service, &l.id);
    let name = match l.service {
        // **iCloud's copy names its kind** (#1017 §1): `:` is never in a
        // Google folder's name, so the two never collide.
        crate::connections::Service::Icloud => format!("icloud:{dir}"),
        _ => dir,
    };
    vilago_core::home::capabilities_calendar_dir(home, &person.0).join(name)
}

/// **An account's calendar copy, a real folder of its own** (#985 review):
/// the calendar directory is the agents' to write, so an account's folder
/// can be swapped for a link -- into another person's calendar, or a folder
/// only the harness reads -- and every write the harness makes there, and
/// every grant it gives vdirsyncer, would follow it. A link, or anything
/// that is not a folder, is removed and a real folder made in its place,
/// which must then sit directly in the calendar directory. A link swapped in
/// after this fails the sandbox's exact grant ([`vdirsyncer_sandbox`]).
fn real_copy(home: &Path, person: &vilago_core::HumanId, copy: &Path) -> Result<()> {
    match std::fs::symlink_metadata(copy) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            std::fs::remove_file(copy)
                .with_context(|| format!("removing what was in place of {}", copy.display()))?;
            std::fs::create_dir_all(copy).with_context(|| format!("making {}", copy.display()))?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(copy).with_context(|| format!("making {}", copy.display()))?;
        }
        Err(e) => return Err(e).with_context(|| format!("looking at {}", copy.display())),
    }
    let root = vilago_core::home::capabilities_calendar_dir(home, &person.0);
    let (at, root) = (std::fs::canonicalize(copy)?, std::fs::canonicalize(root)?);
    if at.parent() != Some(root.as_path()) {
        bail!(
            "the calendar folder {} is not where it belongs",
            copy.display()
        );
    }
    Ok(())
}

/// Whether `copy` is a folder of its own and not a link (#985 review): only
/// then is it read.
fn is_real_folder(copy: &Path) -> bool {
    std::fs::symlink_metadata(copy).is_ok_and(|m| m.is_dir())
}

/// **When an account's calendar was last synced**: Unix seconds, in the
/// account's own directory, which only the harness reads (#853, #985).
/// Written by [`sync_account`] after `vdirsyncer sync` exits 0, with the time the
/// sync BEGAN -- its picture of Google is from then. Nothing an agent or khal
/// writes moves it: the calendar directory is theirs, this directory is not.
pub const SYNCED_AT: &str = "calendar-synced-at";

/// One lock per account's calendar (#853, #985), by its folder (#1017 §5):
/// two vdirsyncer runs on one status directory must not overlap. By home and
/// person too, so test homes do not share one.
fn sync_lock(
    home: &Path,
    person: &vilago_core::HumanId,
    dir: &Path,
) -> std::sync::Arc<std::sync::Mutex<()>> {
    calendars(home)
        .syncs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry((home.to_path_buf(), person.0.clone(), dir.to_path_buf()))
        .or_default()
        .clone()
}

/// **Sync `person`'s main account's calendars**: [`sync_account`]. The
/// tests' shorthand; everything else names its accounts (#985).
#[cfg(any(test, feature = "test-support"))]
pub fn sync(home: &Path, person: &vilago_core::HumanId) -> Result<String> {
    sync_account(home, person, &mail_main_account(home, person)?)
}

/// **Sync the accounts an agent named** (#985): its address, `all`, or
/// none -- every one -- each in turn under its own lock. One account says
/// what its sync said, as before #985; several say each under its address,
/// a failure in its place, and fail only when every one did.
pub fn sync_named(
    home: &Path,
    person: &vilago_core::HumanId,
    named: Option<&str>,
) -> Result<String> {
    let all = named_accounts(home, person, named)?;
    if let [one] = all.as_slice() {
        return sync_account(home, person, one);
    }
    let said: Vec<(bool, String)> = all
        .iter()
        .map(|l| match sync_account(home, person, l) {
            Ok(s) => (true, format!("{}: {s}", l.id)),
            Err(e) => (false, format!("{}: not synced: {e:#}", l.id)),
        })
        .collect();
    let text = said
        .iter()
        .map(|(_, s)| s.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if said.iter().all(|(ok, _)| !ok) {
        bail!("{text}");
    }
    Ok(text)
}

/// **The mail accounts a read names, Gmail's and iCloud's** (#985, #1017):
/// `named`, or with none or `all` every one
/// ([`crate::connections::resolve_mail`]). With none linked, the error says
/// neither is set up.
fn named_accounts(
    home: &Path,
    person: &vilago_core::HumanId,
    named: Option<&str>,
) -> Result<Vec<crate::connections::Linked>> {
    use crate::connections::{resolve_mail, Chosen, Use};
    mail_main_account(home, person)?;
    match resolve_mail(home, person, named, Use::Read) {
        Ok(Chosen::One(l)) => Ok(vec![l]),
        Ok(Chosen::All(all)) => Ok(all),
        Err(why) => bail!("{why}"),
    }
}

/// **Sync one account's calendars, Google's or iCloud's, into its folder** (#985), and say
/// what happened in words a turn can repeat. Blocking: vdirsyncer runs to its
/// end or its deadline.
///
/// **Waits for a sync already running for that account, then runs its own**
/// (#853, j3 on #854): `sync_calendar` after "I just added it", and
/// `write_event`'s follow-up after its PUT, need a picture of Google from
/// AFTER that, which a sync begun earlier does not have. Only the start of a
/// call skips instead: [`sync_each_unless_running`].
pub fn sync_account(
    home: &Path,
    person: &vilago_core::HumanId,
    l: &crate::connections::Linked,
) -> Result<String> {
    let lock = sync_lock(home, person, &l.dir);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    sync_now(home, person, l)
}

/// **Forget one account's calendar sync** (#984, #985), under its sync lock:
/// `first` -- which unlinks it, and with it the sync's config, status and
/// last-synced time in its directory -- and then its synced calendars. A
/// sync waiting on the lock wakes to an account no longer linked, so it
/// writes nothing back. `first`'s error is the forget's, and nothing more is
/// done. After it, what cannot be deleted is logged: it holds no secret, and
/// the credentials are already gone.
///
/// **The copy a sync before #985 left** goes too when it was this
/// account's, and the whole calendar directory once no account is left, as
/// before #985.
pub fn forgetting_account(
    home: &Path,
    person: &vilago_core::HumanId,
    l: &crate::connections::Linked,
    first: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let lock = sync_lock(home, person, &l.dir);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    first()?;
    let gone = |p: &Path, r: std::io::Result<()>| match r {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!(
            "vilago: forgetting {}'s calendar: could not delete {}: {e}",
            person.0,
            p.display()
        ),
    };
    let copy = copy_of(home, person, l);
    gone(&copy, std::fs::remove_dir_all(&copy));
    if l.service == crate::connections::Service::Google
        && old_copy_owner(home, person).as_deref() == Some(l.id.as_str())
    {
        drop_old_copy(home, person);
    }
    if crate::connections::mail_linked(home, person).is_empty() {
        let all = vilago_core::home::capabilities_calendar_dir(home, &person.0);
        gone(&all, std::fs::remove_dir_all(&all));
    }
    Ok(())
}

/// **A sync of every mail account (#1017), each unless one is already running for it**
/// (#985), which answers for it: `None` then. For the sync a call starts
/// when it is answered, which only wants the copies fresher, not fresher
/// than something in particular. Each account's address with what its sync
/// did; nothing when no account is linked.
pub fn sync_each_unless_running(
    home: &Path,
    person: &vilago_core::HumanId,
) -> Vec<(String, Option<Result<String>>)> {
    crate::connections::mail_linked(home, person)
        .into_iter()
        .map(|l| {
            let lock = sync_lock(home, person, &l.dir);
            let ran = match lock.try_lock() {
                Ok(_held) => Some(sync_now(home, person, &l)),
                Err(std::sync::TryLockError::Poisoned(p)) => {
                    let _held = p.into_inner();
                    Some(sync_now(home, person, &l))
                }
                Err(std::sync::TryLockError::WouldBlock) => None,
            };
            (l.id, ran)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The copy a sync before #985 left (spec §4): `calendar/khal.conf` and
// `calendar/<slug>/`, with the sync's config, state and stamp at the top of
// the capabilities config. Read as its account's copy until that account's
// first sync now, which removes it.
// ---------------------------------------------------------------------------

/// **Whose the old copy is**: the account its vdirsyncer config logs in as,
/// lower case. `None` when there is no old copy, or no telling whose.
fn old_copy_owner(home: &Path, person: &vilago_core::HumanId) -> Option<String> {
    let v = std::fs::read_to_string(
        vilago_core::home::capabilities_config_dir(home, &person.0).join(VDIRSYNCER_CONFIG),
    )
    .ok()?;
    v.lines()
        .find_map(|l| l.trim().strip_prefix("username = "))
        .and_then(|u| serde_json::from_str::<String>(u).ok())
        .map(|u| u.to_lowercase())
}

/// **Remove the old copy**: the folders its config names, each directly in
/// the calendar directory and none an account's own; khal's config and
/// cache; and the sync's config, state and stamp. All of it is the sync's
/// own, made again by a sync. What cannot be deleted is logged.
fn drop_old_copy(home: &Path, person: &vilago_core::HumanId) {
    let config_dir = vilago_core::home::capabilities_config_dir(home, &person.0);
    let calendar_dir = vilago_core::home::capabilities_calendar_dir(home, &person.0);
    let gone = |p: &Path, r: std::io::Result<()>| match r {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!(
            "vilago: removing {}'s old calendar copy: could not delete {}: {e}",
            person.0,
            p.display()
        ),
    };
    let accounts: Vec<String> =
        crate::connections::linked(home, person, crate::connections::Service::Google)
            .iter()
            .map(|l| crate::connections::dir_name(crate::connections::Service::Google, &l.id))
            .collect();
    let named = std::fs::read_to_string(config_dir.join(VDIRSYNCER_CONFIG)).unwrap_or_default();
    for path in named
        .lines()
        .filter_map(|l| l.trim().strip_prefix("path = "))
        .filter_map(|p| serde_json::from_str::<String>(p).ok())
    {
        let p = PathBuf::from(path.trim_end_matches('/'));
        let mine = p.parent() == Some(calendar_dir.as_path())
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !accounts.iter().any(|a| a == n));
        if mine {
            gone(&p, std::fs::remove_dir_all(&p));
        }
    }
    for f in [
        calendar_dir.join(KHAL_CONFIG),
        calendar_dir.join(".khal.db"),
    ] {
        gone(&f, std::fs::remove_file(&f));
    }
    for f in [
        config_dir.join(VDIRSYNCER_CONFIG),
        config_dir.join(SYNCED_AT),
    ] {
        gone(&f, std::fs::remove_file(&f));
    }
    let status = config_dir.join(VDIRSYNCER_STATUS);
    gone(&status, std::fs::remove_dir_all(&status));
}

fn sync_now(
    home: &Path,
    person: &vilago_core::HumanId,
    l: &crate::connections::Linked,
) -> Result<String> {
    let began = vilago_core::now();
    // Still linked: a forget that held the lock first leaves nothing to sync.
    let Some(l) = crate::connections::find(home, person, l.service, &l.id) else {
        bail!(
            "{} isn't linked any more, so its calendar was not synced",
            l.id
        );
    };
    let config_dir = l.dir.clone();
    let calendar_dir = copy_of(home, person, &l);
    // **A real folder before anything is written there** (#985 review).
    real_copy(home, person, &calendar_dir)?;
    // **And held open from here** (#1000): what the harness writes in the
    // folder goes through this handle. Asking Google for the calendars, below,
    // takes long enough to swap the folder for a link, and a write by its path
    // would follow one -- into another person's calendar.
    let copy = vilago_core::atomic::Dir::open_nofollow(&calendar_dir)
        .with_context(|| format!("opening {}", calendar_dir.display()))?;
    let password_file = config_dir.join(crate::connections::APP_PASSWORD);
    let at = endpoints(home)?;
    let (account, _, calendars) = calendars_of(home, person, &l, &at.dav)?;
    if calendars.is_empty() {
        bail!("{} lists no calendars for {account}", l.service.provider());
    }
    for c in &calendars {
        // A link or a file at a calendar's name is taken away and a real
        // folder made, as `real_copy` does for the account's own folder.
        copy.open_dir(&c.slug)
            .or_else(|_| {
                copy.remove(&c.slug)?;
                copy.open_dir(&c.slug)
            })
            .with_context(|| format!("making {}", calendar_dir.join(&c.slug).display()))?;
    }
    let status = config_dir.join(VDIRSYNCER_STATUS);
    std::fs::create_dir_all(&status).with_context(|| format!("making {}", status.display()))?;
    let vconf = config_dir.join(VDIRSYNCER_CONFIG);
    vilago_core::atomic::write_private(
        &vconf,
        &vdirsyncer_config(&calendars, &account, &password_file, &calendar_dir, &status),
    )?;
    copy.replace(
        KHAL_CONFIG,
        khal_config(&calendars, &calendar_dir).as_bytes(),
        0o644,
    )
    .with_context(|| format!("writing {}", calendar_dir.join(KHAL_CONFIG).display()))?;
    let sandbox = vdirsyncer_sandbox(
        &at.vdirsyncer,
        &calendar_dir,
        &status,
        &vconf,
        &password_file,
    )?;
    let pairs = |added: bool| -> Vec<String> {
        calendars
            .iter()
            .filter(|c| c.added == added)
            .map(|c| format!("cal_{}", c.slug))
            .collect()
    };
    let (own, more) = (pairs(false), pairs(true));
    // **The account's own calendars, as before**: the calendar home's. A
    // failure here fails the sync.
    if !own.is_empty() {
        for step in ["discover", "sync"] {
            run_vdirsyncer(&at.vdirsyncer, &vconf, &status, &sandbox, step, &own)?;
        }
    }
    // **The calendars the principal and Google add, apart** (#1011 review
    // I-1): each is one more pair, and one failing would fail the whole
    // sync -- every sync, for a feed emptied since the last, which
    // vdirsyncer stops on until it has events again. So their failure is
    // said, not the sync's; and they sync with `--force-delete`, which lets
    // an emptied one empty its copy: every pair is read-only on Google's
    // side, so nothing reaches Google.
    let mut trouble = None;
    if !more.is_empty() {
        let forced: Vec<String> = std::iter::once("--force-delete".to_string())
            .chain(more.iter().cloned())
            .collect();
        let ran = run_vdirsyncer(&at.vdirsyncer, &vconf, &status, &sandbox, "discover", &more)
            .and_then(|()| {
                run_vdirsyncer(&at.vdirsyncer, &vconf, &status, &sandbox, "sync", &forced)
            });
        if let Err(e) = ran {
            eprintln!(
                "calendar: {account}: the shared and subscribed calendars could not all be synced: {e:#}"
            );
            trouble = Some(e);
        }
    }
    // Only now, after both steps exited 0: a failed sync leaves the last
    // good time, which is what the copy is still as of.
    vilago_core::atomic::replace(
        &config_dir.join(SYNCED_AT),
        began.to_string().as_bytes(),
        Some(0o600),
    )?;
    // **This account's own copy is up, so the old one goes** (#985, spec
    // §4), if it was this account's.
    if l.service == crate::connections::Service::Google
        && old_copy_owner(home, person).as_deref() == Some(l.id.as_str())
    {
        drop_old_copy(home, person);
    }
    let names: Vec<String> = calendars
        .iter()
        .map(|c| {
            let read_only = if c.writable { "" } else { ", read-only" };
            format!("{} ({}{read_only})", c.name, c.slug)
        })
        .collect();
    let mut said = format!(
        "Synced {} calendar(s) into {}: {}. Read them with khal -c {}.",
        calendars.len(),
        calendar_dir.display(),
        names.join(", "),
        calendar_dir.join(KHAL_CONFIG).display()
    );
    if let Some(e) = trouble {
        said.push_str(&format!(
            " The shared and subscribed calendars could not all be synced this time; the \
             account's own are: {e:#}"
        ));
    }
    Ok(said)
}

/// **One vdirsyncer run**: `step` with `args` -- its flags and the pairs it
/// runs on -- on the config at `vconf`, confined by `sandbox`. `Err` says how
/// it ended, with the last lines it said.
fn run_vdirsyncer(
    bin: &Path,
    vconf: &Path,
    status: &Path,
    sandbox: &vilago_sandbox::BuiltSandbox,
    step: &str,
    args: &[String],
) -> Result<()> {
    let mut cmd = std::process::Command::new(bin);
    // **Warnings and errors only.** At its default level vdirsyncer prints a
    // line for every event it copies, and the error that ends a failed sync
    // comes after them, past `OUTPUT_CAP`. MEASURED on base, 2026-09-27,
    // syncing Yuki's calendars: the report showed only "Copying (uploading)
    // item … to local_family".
    cmd.args(["-v", "WARNING", "-c"])
        .arg(vconf)
        .arg(step)
        .args(args);
    // **Temporary files in the sync state, which it may write.** SQLite,
    // which keeps vdirsyncer's state, and Python make them in /tmp by
    // default, which the sandbox does not grant. MEASURED on base,
    // 2026-09-27: "unable to open database file" for one of Yuki's calendars.
    cmd.env("TMPDIR", status).env("SQLITE_TMPDIR", status);
    sandbox.confine(&mut cmd);
    let ran = vilago_core::child::run(cmd, None, Some(SYNC_WITHIN), Some(OUTPUT_CAP))
        .with_context(|| format!("running vdirsyncer {step}"))?
        .complete()?;
    if !ran.status.success() {
        let said = String::from_utf8_lossy(&ran.stderr);
        let tail: String = said
            .lines()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        bail!("vdirsyncer {step} failed ({}):\n{tail}", ran.status);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Reading it (#853): khal over the last sync, for a call as much as a turn.
// ---------------------------------------------------------------------------

/// How long `khal list` may take: under a call's 10 s bound on every tool
/// (`calls::CALL_TOOL_BUDGET`), so khal is killed by its own deadline and says
/// so, rather than racing the outer bound and being left running.
const READ_WITHIN: Duration = Duration::from_secs(8);

/// **What is on `person`'s calendar from `from` for `days` days, as of the
/// last sync**, in words a turn can say. `from` is `today` or `YYYY-MM-DD`.
///
/// **It never syncs** -- that is minutes, and a call is waiting. It says when
/// the copy is from, read from [`SYNCED_AT`], and says plainly when there has
/// been no sync at all.
///
/// **khal is confined to the calendar directory, with no network.** It
/// writes its cache, `.khal.db`, there (re-indexed on `list` whenever an `.ics`
/// changed), and SQLite's and Python's temporary files go there too, for the
/// reason [`sync_account`] MEASURED for vdirsyncer. rw widens nothing: the directory
/// is the person's agents' to write already (#444). And that is why khal is
/// confined at all: `khal.conf` is agent-writable, and its `path =` lines
/// could name anything; the sandbox, not the config, decides what it opens.
///
/// **"today" is the person's day** (#825, j3 on #856): khal is run with
/// `TZ` set to the zone they told us, and "As of" is written in it. A person
/// who never said keeps the host's zone, as everything else does
/// ([`vilago_core::Wall::Machine`]) -- which on the docker install, with no
/// `TZ`, is UTC. `khal.conf` names no timezone, so `TZ` is what khal reads.
pub fn read(home: &Path, person: &vilago_core::HumanId, from: &str, days: u32) -> Result<String> {
    // **Not set up is said as such** (#989 minors): after a disconnect there
    // is no copy, and "not synced yet" would promise one.
    let Some(l) = crate::connections::mail_main(home, person) else {
        return Ok(
            "Mail & Calendar isn't set up for your person, so there is no calendar to \
             read. They can set it up in Setup, in the Vilago app."
                .to_string(),
        );
    };
    read_account(home, person, &l, from, days)
}

/// **What is on the calendars of the accounts an agent named** (#985):
/// its address, `all`, or none -- every one. One account reads as before
/// #985; several read each under its address, a copy not synced yet or one
/// that could not be read said in its place.
pub fn read_named(
    home: &Path,
    person: &vilago_core::HumanId,
    from: &str,
    days: u32,
    named: Option<&str>,
) -> Result<String> {
    read_named_as(home, person, from, days, named, Detail::Full)
}

/// **[`read_named`], free and busy only** (#1852): for a read whose answer
/// goes to a group with anyone but its person and their own agents in it.
pub fn read_named_busy(
    home: &Path,
    person: &vilago_core::HumanId,
    from: &str,
    days: u32,
    named: Option<&str>,
) -> Result<String> {
    read_named_as(home, person, from, days, named, Detail::Busy)
}

/// **How much of a calendar a read gives** (#1852).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    /// Every event as khal lists it: its time, title, calendar and notes.
    Full,
    /// **When the person is busy, and nothing of what**: no title,
    /// calendar, place or notes, nor which account. A cancelled event isn't
    /// busy.
    Busy,
}

/// What a free/busy read says after its times: why, and what to do instead.
pub const BUSY_ONLY: &str = "This is free and busy only, because your answer goes to a group \
     with others in it: what the events are, and where, stays out of it. Say when your \
     person is busy or free, and offer to tell them the details in your one-to-one with them.";

/// **A free/busy read with times in it** (#1854): `{as_of}`, `{listed}` and
/// `{busy_only}` filled in. This and the three below are what the eval's
/// stub reads (#1939), so it keeps no copy of the form.
pub const BUSY_FORM: &str = "As of {as_of}, when your person is busy:\n{listed}\n{busy_only}";
/// **... and with none.**
pub const FREE_FORM: &str = "As of {as_of}: free all of then.\n{busy_only}";
/// **One busy time in it**, `{time}` filled in: khal's time, or
/// [`ALL_DAY`].
pub const BUSY_LINE: &str = "{time}: busy";
/// **The time of a busy event that takes the whole day.**
pub const ALL_DAY: &str = "all day";

fn read_named_as(
    home: &Path,
    person: &vilago_core::HumanId,
    from: &str,
    days: u32,
    named: Option<&str>,
    detail: Detail,
) -> Result<String> {
    if crate::connections::mail_main(home, person).is_none() {
        return read(home, person, from, days);
    }
    let all = named_accounts(home, person, named)?;
    if let [one] = all.as_slice() {
        return read_account_as(home, person, one, from, days, detail);
    }
    // **Each account read at once** (#985 review B-M2): one khal run each,
    // and a call's tool has ten seconds for the whole read.
    let said: Vec<String> = std::thread::scope(|s| {
        let runs: Vec<_> = all
            .iter()
            .map(|l| {
                s.spawn(move || {
                    read_account_as(home, person, l, from, days, detail)
                        .unwrap_or_else(|e| format!("It could not be read: {e:#}"))
                })
            })
            .collect();
        runs.into_iter()
            .map(|r| {
                r.join()
                    .unwrap_or_else(|_| "It could not be read.".to_string())
            })
            .collect()
    });
    // **Each under its address, or, free and busy, under its number**
    // (#1852): an address is the person's own.
    Ok(all
        .iter()
        .zip(said)
        .enumerate()
        .map(|(i, (l, said))| match detail {
            Detail::Full => format!("{}:\n{said}", l.id),
            Detail::Busy => format!("Calendar account {}:\n{said}", i + 1),
        })
        .collect::<Vec<_>>()
        .join("\n\n"))
}

/// [`read`], for one account's copy (#985). **The copy a sync before #985
/// left is read as its own account's** until that account's first sync now
/// (spec §4), so there is no gap after the upgrade -- and never as another
/// account's.
pub fn read_account(
    home: &Path,
    person: &vilago_core::HumanId,
    l: &crate::connections::Linked,
    from: &str,
    days: u32,
) -> Result<String> {
    read_account_as(home, person, l, from, days, Detail::Full)
}

/// [`read_account`], with as much of each event as `detail` says (#1852).
fn read_account_as(
    home: &Path,
    person: &vilago_core::HumanId,
    l: &crate::connections::Linked,
    from: &str,
    days: u32,
    detail: Detail,
) -> Result<String> {
    // `old`: the copy is the calendar directory itself, which agents cannot
    // replace; else the account's own folder, which they can (#985 review),
    // so it is read only while it is a real folder, and granted exactly.
    let (calendar_dir, stamp, old) = {
        let copy = copy_of(home, person, l);
        let has_copy = is_real_folder(&copy) && copy.join(KHAL_CONFIG).is_file();
        if !has_copy
            && l.service == crate::connections::Service::Google
            && old_copy_owner(home, person).as_deref() == Some(l.id.as_str())
        {
            (
                vilago_core::home::capabilities_calendar_dir(home, &person.0),
                vilago_core::home::capabilities_config_dir(home, &person.0).join(SYNCED_AT),
                true,
            )
        } else {
            (copy, l.dir.join(SYNCED_AT), false)
        }
    };
    let synced = std::fs::read_to_string(stamp)
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok());
    // **A sync from before `calendar-synced-at` existed still counts** (j3 on
    // #856): only `sync` writes `khal.conf`, so with it there and no stamp
    // the copy is good and its time is just unknown. Without either, there
    // is truly nothing yet. Worded for a call, which has no sync_calendar.
    if !is_real_folder(&calendar_dir)
        || (synced.is_none() && !calendar_dir.join(KHAL_CONFIG).is_file())
    {
        return Ok(
            "Your calendar hasn't been synced yet, so there is nothing to read. A sync \
             fetches it in a few minutes (on a call, one starts when the call is answered)."
                .to_string(),
        );
    }
    let from = from.trim();
    if from != "today" && chrono::NaiveDate::parse_from_str(from, "%Y-%m-%d").is_err() {
        bail!("{from:?} is not a day: say today, or YYYY-MM-DD");
    }
    let days = days.clamp(1, 14);
    let zone = vilago_core::Zones::open(home).of(person);
    let khal = khal_at(home).context("khal is not installed here yet")?;
    let sandbox = if old {
        tool_sandbox(&khal, &[&calendar_dir], &[], false)?
    } else {
        tool_sandbox(&khal, &[], &[], false)?.rw_dir_exact(&calendar_dir)
    }
    .build()
    .context("confining khal")?;
    let mut cmd = std::process::Command::new(&khal);
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &calendar_dir)
        .env("TMPDIR", &calendar_dir)
        .env("SQLITE_TMPDIR", &calendar_dir)
        .env("LANG", "C.UTF-8")
        .current_dir(&calendar_dir)
        .arg("-c")
        .arg(calendar_dir.join(KHAL_CONFIG))
        .args([
            "list",
            "--format",
            match detail {
                Detail::Full => EVENT_FORMAT,
                Detail::Busy => BUSY_FORMAT,
            },
            from,
            &format!("{days}d"),
        ]);
    // Theirs if they said, else the host's own if the harness was given one,
    // so "today" is the day they are in.
    match zone {
        Some(tz) => {
            cmd.env("TZ", tz.name());
        }
        None => {
            if let Some(tz) = std::env::var_os("TZ") {
                cmd.env("TZ", tz);
            }
        }
    }
    sandbox.confine(&mut cmd);
    let ran = vilago_core::child::run(cmd, None, Some(READ_WITHIN), Some(OUTPUT_CAP))
        .context("running khal")?
        .complete()?;
    if !ran.status.success() {
        let said = String::from_utf8_lossy(&ran.stderr);
        let tail: Vec<&str> = said.lines().rev().take(4).collect();
        bail!(
            "khal failed ({}): {}",
            ran.status,
            tail.into_iter().rev().collect::<Vec<_>>().join(" / ")
        );
    }
    let listed = String::from_utf8_lossy(&ran.stdout).trim().to_string();
    let listed = match detail {
        Detail::Full => listed,
        Detail::Busy => busy_lines(&listed),
    };
    let as_of = match synced {
        None => "an earlier sync (its time wasn't recorded)".to_string(),
        Some(s) => chrono::DateTime::from_timestamp(s, 0)
            .map(|t| match zone {
                Some(tz) => t.with_timezone(&tz).format(AS_OF).to_string(),
                None => t.with_timezone(&chrono::Local).format(AS_OF).to_string(),
            })
            .unwrap_or_else(|| "an unknown time".to_string()),
    };
    Ok(match (detail, listed.is_empty()) {
        (Detail::Full, true) => format!("As of {as_of}: nothing on the calendar then."),
        (Detail::Full, false) => format!("As of {as_of}:\n{listed}"),
        // The constant first and khal's lines last, so nothing in them is
        // read as a placeholder.
        (Detail::Busy, true) => FREE_FORM
            .replace("{busy_only}", BUSY_ONLY)
            .replace("{as_of}", &as_of),
        (Detail::Busy, false) => BUSY_FORM
            .replace("{busy_only}", BUSY_ONLY)
            .replace("{as_of}", &as_of)
            .replace("{listed}", &listed),
    })
}

/// **A free/busy read's event line** (#1852): this mark, then whether it's
/// cancelled and its time, and nothing else of the event -- khal is never
/// asked for its title, calendar, place or notes.
const BUSY_MARK: &str = "%busy%";
const BUSY_FORMAT: &str = "%busy%{cancelled}{start-end-time-style}";

/// **khal's free/busy lines, as said**: each event's time and "busy", a
/// cancelled one left out, an all-day one "all day"; a day's heading as it is.
fn busy_lines(listed: &str) -> String {
    listed
        .lines()
        .filter_map(|l| match l.trim().strip_prefix(BUSY_MARK) {
            Some(rest) if rest.trim_start().starts_with("CANCELLED") => None,
            Some(rest) if rest.trim().is_empty() => Some(BUSY_LINE.replace("{time}", ALL_DAY)),
            Some(rest) => Some(BUSY_LINE.replace("{time}", rest.trim())),
            None => Some(l.to_string()),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// **Each event as khal lists it, with its calendar's name** (#985: "each
/// event says its calendar and account"; the account heads its part):
/// khal's own default line with ` (<calendar>)` after the title. MEASURED
/// with khal 0.14.1, the release base runs, 2026-10-11: the default prints
/// `CANCELLED 15:00-16:00 Dentist :: Bring the form`, and this
/// `CANCELLED 15:00-16:00 Dentist (family) :: Bring the form`; an all-day
/// event ` Studio day (work)`.
const EVENT_FORMAT: &str =
    "{cancelled}{start-end-time-style} {title}{repeat-symbol}{alarm-symbol} \
     ({calendar}){description-separator}{description}";

/// How "As of" writes the sync's time: `Mon 5 Oct 09:40`. Public for the
/// eval's stub (#1939).
pub const AS_OF: &str = "%a %-d %b %H:%M";

/// khal: a test's stand-in for this home, else the installed one.
fn khal_at(home: &Path) -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(k) = test_khal(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
    {
        return Some(k.clone());
    }
    crate::captools::khal_if_installed(home)
}

#[cfg(any(test, feature = "test-support"))]
fn test_khal(
    home: &Path,
) -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, PathBuf>> {
    &calendars(home).khal
}

/// This home reads its calendars with `khal`.
#[cfg(any(test, feature = "test-support"))]
pub fn read_calendars_with(home: &Path, khal: &Path) {
    test_khal(home)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(home.to_path_buf(), khal.to_path_buf());
}

// ---------------------------------------------------------------------------
// Writing an event (#447, G): after the person says yes, never before.
//
// **Straight to Google, one event at a time, and never through vdirsyncer.**
// The calendar directory is the agents' to write (#444), so a write-enabled
// sync would carry any agent's edit of any `.ics` to Google with the approved
// one -- the hole #456 closed with `read_only` and `revert`. So the harness
// makes or changes the one VEVENT the person approved and PUTs or DELETEs only
// that object, conditionally, then runs the ordinary read-only sync so the
// copy the agents read follows.
// ---------------------------------------------------------------------------

/// How long one request of a calendar write may take.
pub const WRITE_WITHIN: Duration = Duration::from_secs(30);

/// iCalendar's widest content line, in octets (RFC 5545 §3.1).
const ICS_LINE_OCTETS: usize = 75;

/// The calendar `name` means: its display name, its folder or its id, case
/// ignored. `Err` names the ones there are, or, for a name two calendars
/// share, their folders (#1017).
pub fn pick<'a>(calendars: &'a [Calendar], name: &str) -> Result<&'a Calendar> {
    let n = name.trim();
    // **A folder or an id is one calendar; a name may be two** (#1017; the
    // PR 2 review): a shared calendar keeps its owner's name, so "Home" can
    // be the person's own and a family member's. A folder or an id as khal
    // and the listing write it comes first -- "home" is a folder even when two
    // are called "Home" -- then the names, then a folder or an id in any case.
    if let Some(c) = calendars.iter().find(|c| c.slug == n || c.id == n) {
        return Ok(c);
    }
    let named: Vec<&Calendar> = calendars
        .iter()
        .filter(|c| c.name.eq_ignore_ascii_case(n))
        .collect();
    let any_case = || {
        calendars
            .iter()
            .find(|c| c.slug.eq_ignore_ascii_case(n) || c.id.eq_ignore_ascii_case(n))
    };
    match named[..] {
        [one] => Ok(one),
        [] if any_case().is_some() => Ok(any_case().unwrap()),
        // The call's own argument, refused, and about the name it gave
        // (deploy's review of #1227, m3 and m2).
        [] => Err(vilago_tools::refused_of(
            n,
            format!(
                "there is no calendar called {n:?}; the calendars are: {}",
                calendars
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
        _ => Err(vilago_tools::refused_of(
            n,
            format!(
                "{} calendars are called {n:?}; name one by its folder: {}",
                named.len(),
                named
                    .iter()
                    .map(|c| c.slug.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

/// `s` with the five characters XML reserves escaped, for a UID in a filter.
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// **Element text as XML sent it, made plain**: a `CDATA` section unwrapped,
/// or the named and numbered entities replaced -- how an event comes back in
/// `calendar-data` and an etag in `getetag` (planner, #448: Google escapes
/// both).
fn xml_unescape(s: &str) -> String {
    let t = s.trim();
    if let Some(inner) = t
        .strip_prefix("<![CDATA[")
        .and_then(|r| r.strip_suffix("]]>"))
    {
        return inner.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        let Some(semi) = after.find(';').filter(|&i| i <= 10) else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        let name = &after[1..semi];
        let ch = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => name
                .strip_prefix("#x")
                .or_else(|| name.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| name.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// **The lines of an iCalendar object, unfolded**: a line that starts with a
/// space or a tab continues the one before it (RFC 5545 §3.1).
fn unfold(ics: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in ics.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        match line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            Some(more) if !out.is_empty() => out.last_mut().unwrap().push_str(more),
            _ => out.push(line.to_string()),
        }
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out
}

/// **One content line, folded** to [`ICS_LINE_OCTETS`], each continuation
/// starting with a space, never splitting a character.
fn fold(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + line.len() / 70 * 3);
    let mut width = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if width + n > ICS_LINE_OCTETS {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += n;
    }
    out
}

/// Lines back into an object: each folded, each ended with CRLF.
fn joined(lines: &[String]) -> String {
    lines.iter().map(|l| fold(l) + "\r\n").collect()
}

/// **`s` as iCalendar TEXT**: backslash, semicolon and comma escaped, and a
/// line break written `\n` (RFC 5545 §3.3.11), so a title or note can never
/// become a line -- a property -- of its own.
fn ics_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// iCalendar TEXT back to plain text, with a line break as a space: for a
/// title the question shows on one line.
pub fn ics_plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') | Some('N') => out.push(' '),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

/// A content line's name, upper-cased: what comes before its first `;` or `:`.
fn prop_name(line: &str) -> String {
    line.split([';', ':'])
        .next()
        .unwrap_or("")
        .to_ascii_uppercase()
}

/// A content line's value: what comes after its first `:` outside a quoted
/// parameter.
pub fn prop_value(line: &str) -> &str {
    let mut quoted = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => return &line[i + 1..],
            _ => {}
        }
    }
    ""
}

/// The main VEVENT's top-level lines -- the one without a RECURRENCE-ID, which
/// for a repeating event is the series -- as `(first line index, one past END)`
/// of `lines`, or `None`.
fn main_event(lines: &[String]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < lines.len() {
        if lines[i].eq_ignore_ascii_case("BEGIN:VEVENT") {
            let (begin, mut depth, mut j) = (i, 0usize, i + 1);
            let mut recurrence = false;
            while j < lines.len() {
                let l = &lines[j];
                if l.to_ascii_uppercase().starts_with("BEGIN:") {
                    depth += 1;
                } else if l.eq_ignore_ascii_case("END:VEVENT") && depth == 0 {
                    break;
                } else if l.to_ascii_uppercase().starts_with("END:") {
                    depth = depth.saturating_sub(1);
                } else if depth == 0 && prop_name(l) == "RECURRENCE-ID" {
                    recurrence = true;
                }
                j += 1;
            }
            if !recurrence && j < lines.len() {
                return Some((begin, j));
            }
            i = j;
        }
        i += 1;
    }
    None
}

/// The value of the main VEVENT's top-level property `name`, with its line.
pub fn main_prop<'a>(lines: &'a [String], name: &str) -> Option<&'a String> {
    let (begin, end) = main_event(lines)?;
    let mut depth = 0usize;
    for l in &lines[begin + 1..end] {
        let up = l.to_ascii_uppercase();
        if up.starts_with("BEGIN:") {
            depth += 1;
        } else if up.starts_with("END:") {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && prop_name(l) == name {
            return Some(l);
        }
    }
    None
}

/// **An event's start as a question shows it**: `2026-10-02 09:00 UTC`,
/// `2026-10-02 09:00 (Europe/Paris)`, `2026-10-02 09:00` for a floating time,
/// or `2026-10-02` for a day. Anything else is shown as it is.
fn shown_start(lines: &[String]) -> String {
    let Some(line) = main_prop(lines, "DTSTART") else {
        return "no start".into();
    };
    let v = prop_value(line).trim();
    let tzid = line
        .split(':')
        .next()
        .unwrap_or("")
        .split(';')
        .find_map(|p| {
            p.split_once('=')
                .filter(|(k, _)| k.eq_ignore_ascii_case("TZID"))
                .map(|(_, z)| z.trim_matches('"').to_string())
        });
    let date = |d: &str| format!("{}-{}-{}", &d[0..4], &d[4..6], &d[6..8]);
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    match v.len() {
        8 if digits(v) => date(v),
        // `is_ascii` first: the value is an invitation's to write, and a
        // multi-byte character would make the slices below panic.
        15 | 16 if v.is_ascii() && digits(&v[..8]) && &v[8..9] == "T" && digits(&v[9..15]) => {
            let when = format!("{} {}:{}", date(v), &v[9..11], &v[11..13]);
            match (v.ends_with('Z'), tzid) {
                (true, _) => format!("{when} UTC"),
                (false, Some(z)) => format!("{when} ({z})"),
                (false, None) => when,
            }
        }
        _ => v.to_string(),
    }
}

/// The time now, as iCalendar's `DTSTAMP` takes it.
fn stamp_now() -> String {
    chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

/// **A new event, as the person approved it**, in a VCALENDAR of its own:
/// the store's UID, the times in UTC, and each text field escaped so none of
/// it can become a property.
fn new_event_ics(
    w: &vilago_core::actions::CalendarWrite,
    uid: &str,
    stamp: &str,
) -> Result<String> {
    let utc = |s: &Option<String>, what: &str| -> Result<String> {
        let s = s
            .as_deref()
            .with_context(|| format!("an event needs a {what}"))?;
        vilago_core::actions::ical_utc(s).map_err(|e| anyhow::anyhow!(e))
    };
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".to_string(),
        "PRODID:-//vilago//calendar write//EN".to_string(),
        "BEGIN:VEVENT".to_string(),
        format!("UID:{uid}"),
        format!("DTSTAMP:{stamp}"),
        format!("DTSTART:{}", utc(&w.start, "start")?),
        format!("DTEND:{}", utc(&w.end, "end")?),
        format!(
            "SUMMARY:{}",
            ics_text(w.title.as_deref().context("an event needs a title")?)
        ),
    ];
    if let Some(l) = &w.location {
        lines.push(format!("LOCATION:{}", ics_text(l)));
    }
    if let Some(d) = &w.description {
        lines.push(format!("DESCRIPTION:{}", ics_text(d)));
    }
    lines.push("SEQUENCE:0".to_string());
    lines.push("END:VEVENT".to_string());
    lines.push("END:VCALENDAR".to_string());
    Ok(joined(&lines))
}

/// **The event `ics`, changed as the person approved**: in its main VEVENT,
/// each field given replaces what was there, SEQUENCE goes up by one and
/// DTSTAMP is now; a new end drops a DURATION, which would contradict it.
/// Everything else is kept as it was -- a series' changed occurrences (other
/// VEVENTs), its time zones, and an alarm's own DESCRIPTION, which is inside a
/// VALARM and not the event's.
fn edited_ics(ics: &str, w: &vilago_core::actions::CalendarWrite, stamp: &str) -> Result<String> {
    let lines = unfold(ics);
    let (begin, end) = main_event(&lines).context("the event has no main entry to change")?;
    let mut set: Vec<String> = Vec::new();
    if let Some(t) = &w.title {
        set.push(format!("SUMMARY:{}", ics_text(t)));
    }
    if let (Some(s), Some(e)) = (&w.start, &w.end) {
        let utc = |x: &str| vilago_core::actions::ical_utc(x).map_err(|e| anyhow::anyhow!(e));
        set.push(format!("DTSTART:{}", utc(s)?));
        set.push(format!("DTEND:{}", utc(e)?));
    }
    if let Some(l) = &w.location {
        set.push(format!("LOCATION:{}", ics_text(l)));
    }
    if let Some(d) = &w.description {
        set.push(format!("DESCRIPTION:{}", ics_text(d)));
    }
    let sequence = main_prop(&lines, "SEQUENCE")
        .and_then(|l| prop_value(l).trim().parse::<u64>().ok())
        .map_or(1, |n| n + 1);
    set.push(format!("SEQUENCE:{sequence}"));
    set.push(format!("DTSTAMP:{stamp}"));
    let mut replaced: Vec<String> = set.iter().map(|l| prop_name(l)).collect();
    if replaced.iter().any(|n| n == "DTEND") {
        replaced.push("DURATION".into());
    }

    let mut out: Vec<String> = lines[..=begin].to_vec();
    let mut depth = 0usize;
    for l in &lines[begin + 1..end] {
        let up = l.to_ascii_uppercase();
        if up.starts_with("BEGIN:") {
            depth += 1;
        } else if up.starts_with("END:") {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && replaced.contains(&prop_name(l)) {
            continue;
        }
        out.push(l.clone());
    }
    out.extend(set);
    out.extend_from_slice(&lines[end..]);
    Ok(joined(&out))
}

/// An event as Google holds it now: where it is, its etag, and the object.
pub struct Found {
    url: String,
    etag: String,
    pub lines: Vec<String>,
    ics: String,
}

/// **The event `uid` on `cal`, as its calendar holds it now**: a `calendar-multiget`
/// of the one address the UID names, `<calendar>/<uid>.ics`.
///
/// **Not a search, because Google's older address does not search.** MEASURED
/// 2026-09-28 on Yuki's Personal calendar (1,501 events): a `calendar-query`
/// with a UID `prop-filter` came back with every event, past
/// [`vilago_core::http::OPEN_GET_LIMIT`]; even the etags alone are 602 KB. A
/// `calendar-multiget` by address is honoured (207, 7 KB for five), and an
/// event's address is its UID: for the event the harness created, and for 5 of
/// 5 Google-created events sampled. An event Google holds under another name
/// -- possible for one imported from another provider -- is not found, so the
/// person is never asked about it.
///
/// **Only the answer for that address, carrying that UID, is the event**: an
/// answer naming any other address, on Google's host or another, is not taken,
/// and the write goes to the address asked for -- where the password is sent
/// next. A plain `GET` returns the event without an ETag header (MEASURED the
/// same day), which is why this asks for `getetag` with the data.
pub fn find_event(
    account: &str,
    password: &vilago_core::Secret,
    cal: &Calendar,
    uid: &str,
) -> Result<Option<Found>> {
    let url = format!("{}{}.ics", cal.url, escape(uid));
    let host = host_of(&cal.url);
    let path = url.strip_prefix(host).unwrap_or(&url).to_string();
    let body = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><d:href>{}</d:href></c:calendar-multiget>"#,
        xml_escape(&path)
    );
    let (status, xml) = vilago_core::http::dav_with_password(
        "REPORT",
        &cal.url,
        account,
        password,
        &[("Depth", "1")],
        Some(("application/xml; charset=utf-8", &body)),
        WRITE_WITHIN,
    )
    .context("looking the event up")?;
    if status != 207 {
        bail!(
            "The calendar would not look the event up: {status} {}",
            xml.chars().take(200).collect::<String>()
        );
    }
    let asked = unescape(&path);
    for resp in elements(&xml, "response") {
        let (Some(href), Some(etag), Some(data)) = (
            first(resp, "href"),
            first(resp, "getetag"),
            first(resp, "calendar-data"),
        ) else {
            continue;
        };
        let href = xml_unescape(href);
        let href = href.trim();
        if unescape(href.strip_prefix(host).unwrap_or(href)) != asked {
            continue;
        }
        let ics = xml_unescape(data);
        let lines = unfold(&ics);
        let same = lines
            .iter()
            .any(|l| prop_name(l) == "UID" && prop_value(l).trim() == uid);
        if !same {
            continue;
        }
        return Ok(Some(Found {
            url,
            etag: xml_unescape(etag).trim().to_string(),
            lines,
            ics,
        }));
    }
    Ok(None)
}

/// The most files [`synced_start`] reads looking for an event, and the most
/// of each (#1017 §5): the folder is the agents' to write.
const SCAN_FILES: usize = 2000;
const SCAN_BYTES: u64 = 64 * 1024;

/// **The day the synced copy says event `uid` starts** (#1017 §5): from
/// `<copy>/<slug>/<UID>.ics`, else the first of at most [`SCAN_FILES`]
/// `.ics` files in that folder, read to at most [`SCAN_BYTES`] each, whose
/// main VEVENT has that UID. Its `DTSTART`'s date, read as UTC whatever its
/// `TZID`, or as a `DATE`. **Opened without following a link**: the folder
/// is the agents' to write. `None` when nothing says.
fn synced_start(copy: &Path, slug: &str, uid: &str) -> Option<chrono::NaiveDate> {
    use std::io::Read as _;
    let account = vilago_core::atomic::Dir::open_nofollow(copy).ok()?;
    let folder = vilago_core::atomic::Dir::open_nofollow(&account.fd_path().join(slug)).ok()?;
    let start_of = |name: &str| -> Option<chrono::NaiveDate> {
        let mut text = String::new();
        folder
            .open_read(name)
            .ok()?
            .take(SCAN_BYTES)
            .read_to_string(&mut text)
            .ok()?;
        let lines = unfold(&text);
        main_prop(&lines, "UID").filter(|l| prop_value(l).trim() == uid)?;
        let v = prop_value(main_prop(&lines, "DTSTART")?).trim().to_string();
        chrono::NaiveDate::parse_from_str(v.get(..8)?, "%Y%m%d").ok()
    };
    if let Some(day) = start_of(&format!("{uid}.ics")) {
        return Some(day);
    }
    std::fs::read_dir(folder.fd_path())
        .ok()?
        .flatten()
        .take(SCAN_FILES)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".ics"))
        .find_map(|n| start_of(&n))
}

/// **The event `uid` on an iCloud calendar, as Apple holds it now** (#1017
/// §5):
/// 1. **by its address**, [`find_event`]: every event vilago creates is at
///    `<UID>.ics`;
/// 2. **else by a date search** around where the synced copy says it starts
///    ([`synced_start`]): a `calendar-query` with a VEVENT `time-range` from
///    a day before that to a day after. MEASURED 2026-10-12 on Yuki's Home:
///    51 of 59 events are not at `<UID>.ics`, and a UID `prop-filter` is
///    refused (412) in every collation, so a search by UID is never sent.
///
/// **The copy is only a hint**, since agents can write it: only an answer
/// whose href is under the calendar's path on its host, and whose main
/// VEVENT has that UID, is the event, and exactly one such answer is taken
/// -- none, or more than one, is not found. A tampered copy can lead to "not
/// found", never to another event, and the write goes to the href Apple
/// gave.
///
/// Known gap: a repeating event whose first occurrence was deleted may not
/// be in the window its DTSTART gives.
fn find_icloud_event(
    account: &str,
    password: &vilago_core::Secret,
    cal: &Calendar,
    uid: &str,
    copy: &Path,
) -> Result<Option<Found>> {
    if let Some(found) = find_event(account, password, cal, uid)? {
        return Ok(Some(found));
    }
    let Some(day) = synced_start(copy, &cal.slug, uid) else {
        return Ok(None);
    };
    let at = |d: chrono::NaiveDate| d.format("%Y%m%dT000000Z").to_string();
    let body = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="{}" end="{}"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#,
        at(day - chrono::Days::new(1)),
        at(day + chrono::Days::new(2))
    );
    let (status, xml) = vilago_core::http::dav_with_password(
        "REPORT",
        &cal.url,
        account,
        password,
        &[("Depth", "1")],
        Some(("application/xml; charset=utf-8", &body)),
        WRITE_WITHIN,
    )
    .context("looking the event up by its day")?;
    if status != 207 {
        bail!(
            "Apple would not look the event up by its day: {status} {}",
            xml.chars().take(200).collect::<String>()
        );
    }
    let host = host_of(&cal.url);
    let cal_path = &cal.url[host.len()..];
    let mut hits = Vec::new();
    for resp in elements(&xml, "response") {
        let (Some(href), Some(etag), Some(data)) = (
            first(resp, "href"),
            first(resp, "getetag"),
            first(resp, "calendar-data"),
        ) else {
            continue;
        };
        let href = xml_unescape(href);
        let href = href.trim();
        let path = match href.strip_prefix(host) {
            Some(p) => p,
            None if href.contains("://") => continue,
            None => href,
        };
        let Some(name) = path
            .strip_prefix(cal_path)
            .filter(|n| !n.is_empty() && !n.contains('/') && *n != "." && *n != "..")
        else {
            continue;
        };
        let ics = xml_unescape(data);
        let lines = unfold(&ics);
        if main_prop(&lines, "UID").is_none_or(|l| prop_value(l).trim() != uid) {
            continue;
        }
        hits.push(Found {
            url: format!("{host}{cal_path}{name}"),
            etag: xml_unescape(etag).trim().to_string(),
            lines,
            ics,
        });
    }
    Ok(match hits.len() {
        1 => hits.pop(),
        _ => None,
    })
}

/// **Look up what the agent named, before the person is asked** (#447): the
/// calendar -- its name replaced with Google's -- and, for an edit or delete,
/// the event on Google itself, never the synced copy, which a turn can write.
/// Its title, start and etag go into the question, and the write later holds
/// to that etag. `Err` is a question not worth asking: Gmail & Gcal not set
/// up, no such calendar, no such event. Blocking.
///
/// **Pinned to an account** (#985): main's, written into the request, so the
/// write goes where the person was asked about whatever is main by their
/// yes.
pub fn prepare_write(
    home: &Path,
    person: &vilago_core::HumanId,
    mut w: vilago_core::actions::CalendarWrite,
    named: Option<&str>,
) -> Result<vilago_core::actions::CalendarWrite> {
    use crate::connections::{resolve_mail, Chosen, Service, Use};
    use vilago_core::actions::{CalOp, Existing};
    // The account it goes to (#985, #1017): the one named, else the main one
    // across Gmail and iCloud.
    let l = match resolve_mail(home, person, named, Use::Write) {
        Ok(Chosen::One(l)) => l,
        Ok(Chosen::All(_)) => return Err(vilago_tools::refused("name one account to write to")),
        // About the account named (deploy's review of #1227, m2).
        Err(why) => {
            return Err(vilago_tools::refused_of(
                named.unwrap_or(""),
                why.to_string(),
            ))
        }
    };
    let dav = dav_at(home);
    let (account, password, calendars) = calendars_of(home, person, &l, &dav)?;
    w.account = Some(l.id.clone());
    w.account_kind = (l.service == Service::Icloud).then(|| l.service.kind().to_string());
    // **None named is the account's own** (#985: Yuki, "a specific calendar on
    // main, probably the default one unless otherwise specified").
    let unnamed = w.calendar.trim().is_empty();
    let cal = if unnamed {
        match calendars.iter().find(|c| c.primary) {
            Some(c) => c,
            None if calendars.is_empty() => {
                bail!("{} lists no calendars for {account}", l.service.provider())
            }
            // **iCloud names no default** (#1017 §5): with more than one
            // calendar to write, the agent names one.
            None if l.service == Service::Icloud => {
                return Err(vilago_tools::refused(format!(
                "iCloud doesn't mark a default calendar for {account}; name one in `calendar`: {}",
                calendars
                    .iter()
                    .filter(|c| c.writable)
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )))
            }
            // **Not the first instead** (#985 review B-M5): it may be a
            // subscription nobody can write to. The agent names one.
            None => {
                return Err(vilago_tools::refused(format!(
                    "Google marks none of {account}'s calendars as its own; name one in \
                 `calendar`: {}",
                    calendars
                        .iter()
                        .map(|c| c.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )))
            }
        }
    } else {
        match pick(&calendars, &w.calendar) {
            Ok(c) => c,
            Err(e) => {
                if let Some(other) = holder_of(home, person, &l, &dav, &w.calendar) {
                    return Err(vilago_tools::refused(format!(
                        "{} is in {other}, not {}; name that account to write there",
                        w.calendar.trim(),
                        l.id
                    )));
                }
                return Err(e);
            }
        }
    };
    // **Never one the person may only read** (#1011): Google's holidays and
    // birthdays, a calendar subscribed by URL, one shared to see only.
    if !cal.writable {
        return Err(vilago_tools::refused(format!(
            "{} is a calendar {account} can only read, so nothing can be written to it",
            cal.name
        )));
    }
    // **As the write will find it again** (#1017; the PR 2 review): its name
    // when no other calendar has it, else its id, which only it has.
    w.calendar = if calendars
        .iter()
        .filter(|c| c.name.eq_ignore_ascii_case(&cal.name))
        .count()
        == 1
    {
        cal.name.clone()
    } else {
        cal.id.clone()
    };
    if w.op != CalOp::Create {
        let uid = w
            .uid
            .clone()
            .context("an edit or delete names its event's uid")?;
        let found = match l.service {
            Service::Icloud => {
                find_icloud_event(&account, &password, cal, &uid, &copy_of(home, person, &l))?
            }
            _ => find_event(&account, &password, cal, &uid)?,
        }
        .with_context(|| {
            // Only that calendar was searched (#985 review B-M6).
            let elsewhere = if unnamed {
                "; if it is on another of the account's calendars, name its calendar in \
                 `calendar`"
            } else {
                ""
            };
            format!(
                "there is no event {uid:?} on the {} calendar that can be found by its \
                 uid{elsewhere}",
                cal.name
            )
        })?;
        w.was = Some(Existing {
            title: main_prop(&found.lines, "SUMMARY")
                .map(|l| ics_plain(prop_value(l)))
                .unwrap_or_else(|| "(no title)".into()),
            start: shown_start(&found.lines),
            etag: found.etag,
        });
    }
    Ok(w)
}

/// **Which other linked mail account has a calendar called `name`** (#985): for
/// the refusal of a write to one account naming another's calendar. Asked
/// of Google only on that refusal's way; an account that cannot be asked is
/// passed over.
fn holder_of(
    home: &Path,
    person: &vilago_core::HumanId,
    not: &crate::connections::Linked,
    dav: &str,
    name: &str,
) -> Option<String> {
    crate::connections::mail_linked(home, person)
        .into_iter()
        .filter(|o| !(o.service == not.service && o.id == not.id))
        .find(|o| {
            calendars_of(home, person, o, dav).is_ok_and(|(_, _, cals)| pick(&cals, name).is_ok())
        })
        .map(|o| o.id)
}

/// **Carry out a calendar write the person said yes to** (#447), then sync so
/// the copy the agents read follows; and say what happened, for the room.
///
/// A create PUTs `<calendar>/<uid>.ics` only if nothing is there
/// (`If-None-Match: *`); its UID is the store's, so a `412` is this write
/// having landed before a crash, and counts as done. An edit or delete first
/// finds the event and refuses if its etag is not the one the person was
/// shown; then it writes only if the event is still that one (`If-Match`).
/// Blocking.
///
/// **In the account it was pinned to** (#985), with that account's
/// password; one no longer linked writes nothing. A write asked before #985
/// names none, and goes to main.
pub fn write_event(
    home: &Path,
    person: &vilago_core::HumanId,
    w: &vilago_core::actions::CalendarWrite,
) -> Result<String> {
    use vilago_core::actions::CalOp;
    let l = pinned_account(
        home,
        person,
        w.account.as_deref(),
        w.account_kind.as_deref(),
        "written",
    )?;
    let dav = dav_at(home);
    let (account, password, calendars) = calendars_of(home, person, &l, &dav)?;
    let cal = pick(&calendars, &w.calendar)?;
    // **Never one the person may only read** (#1011): Google's holidays and
    // birthdays, a calendar subscribed by URL, one shared to see only.
    if !cal.writable {
        bail!(
            "{} is a calendar {account} can only read, so nothing can be written to it",
            cal.name
        );
    }
    let uid = w.uid.as_deref().context("the write names no event")?;
    let shown = |s: &str| vilago_core::text::one_line(s, 120);
    let changed = "the event has changed since you were asked, so nothing was done; ask again to see it as it is now";
    let said = match w.op {
        CalOp::Create => {
            let ics = new_event_ics(w, uid, &stamp_now())?;
            let url = format!("{}{}.ics", cal.url, escape(uid));
            let (status, body) = vilago_core::http::dav_with_password(
                "PUT",
                &url,
                &account,
                &password,
                &[("If-None-Match", "*")],
                Some(("text/calendar; charset=utf-8", &ics)),
                WRITE_WITHIN,
            )
            .context("adding the event")?;
            match status {
                200 | 201 | 204 | 412 => format!(
                    "Added \"{}\" to your {} calendar.",
                    shown(w.title.as_deref().unwrap_or("")),
                    cal.name
                ),
                _ => bail!(
                    "{} refused the new event: {status} {}",
                    l.service.provider(),
                    body.chars().take(200).collect::<String>()
                ),
            }
        }
        CalOp::Edit | CalOp::Delete => {
            let found = match l.service {
                crate::connections::Service::Icloud => {
                    find_icloud_event(&account, &password, cal, uid, &copy_of(home, person, &l))?
                }
                _ => find_event(&account, &password, cal, uid)?,
            };
            let Some(found) = found else {
                bail!(
                    "there is no event {uid:?} on your {} calendar that can be found by its uid, \
                     so nothing was done",
                    cal.name
                );
            };
            if w.was.as_ref().is_some_and(|was| was.etag != found.etag) {
                bail!("{changed}");
            }
            let title = main_prop(&found.lines, "SUMMARY")
                .map(|l| ics_plain(prop_value(l)))
                .unwrap_or_else(|| uid.to_string());
            let (method, body, done) = if w.op == CalOp::Edit {
                (
                    "PUT",
                    Some(edited_ics(&found.ics, w, &stamp_now())?),
                    format!(
                        "Changed \"{}\" on your {} calendar.",
                        shown(&title),
                        cal.name
                    ),
                )
            } else {
                (
                    "DELETE",
                    None,
                    format!(
                        "Deleted \"{}\" from your {} calendar.",
                        shown(&title),
                        cal.name
                    ),
                )
            };
            let (status, answer) = vilago_core::http::dav_with_password(
                method,
                &found.url,
                &account,
                &password,
                &[("If-Match", &found.etag)],
                body.as_deref().map(|b| ("text/calendar; charset=utf-8", b)),
                WRITE_WITHIN,
            )
            .with_context(|| {
                format!(
                    "{} the event",
                    if method == "PUT" {
                        "changing"
                    } else {
                        "deleting"
                    }
                )
            })?;
            match status {
                200 | 201 | 204 => done,
                412 => bail!("{changed}"),
                _ => bail!(
                    "{} refused: {status} {}",
                    l.service.provider(),
                    answer.chars().take(200).collect::<String>()
                ),
            }
        }
    };
    Ok(match sync_account(home, person, &l) {
        Ok(_) => said,
        Err(e) => format!("{said} The copy your agents read has not caught up yet: {e:#}"),
    })
}

// **Shared by calendar's tests and vilago's live calendar tests** (#1633):
// those drive vilago's approval flow, so they are in vilago's
// `integrations_tests`. Moved out of `tests` as they were, and built for
// tests only.
/// A stand-in for vdirsyncer, installed as a tool is: `tools/bin/` in
/// the home, so the sandbox grants `tools/` read-only. It logs its
/// arguments, one run a line, to `.vdirsyncer.log` in Yuki's main
/// account's calendar copy -- the one place it may write (#985) -- and on
/// `sync` makes a
/// temporary file, as SQLite does, which the sandbox refuses in /tmp,
/// and writes an event into the first calendar's folder. `fail` makes it say why on
/// stderr and exit 1.
#[cfg(any(test, feature = "test-support"))]
pub fn a_vdirsyncer(home: &Path, fail: bool) -> (PathBuf, PathBuf) {
    let bin_dir = home.join("tools").join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let bin = bin_dir.join("vdirsyncer");
    let yuki = vilago_core::HumanId("yuki".into());
    // Its log is in the account's own folder, the one it may write
    // (#985): found from its config, so each account's sync logs in its
    // own. What is returned is main's.
    let log = match crate::connections::main_of(home, &yuki, crate::connections::Service::Google) {
        Some(_) => copy_dir(home, &yuki),
        None => vilago_core::home::capabilities_calendar_dir(home, "yuki"),
    }
    .join(".vdirsyncer.log");
    let find =
        "conf=\"$4\"\ndir=$(grep -m1 '^path = ' \"$conf\" | sed 's/^path = \"//; s/\"$//')\n\
                log=\"$(dirname \"$dir\")/.vdirsyncer.log\"\n";
    let body = if fail {
        format!(
            "#!/bin/sh\n{find}echo \"$@\" >> \"$log\"\necho 'error: Unknown error occurred: 401 Unauthorized' >&2\nexit 1\n"
        )
    } else {
        format!(
            "#!/bin/sh\nset -e\n{find}echo \"$@\" >> \"$log\"\nif [ \"$5\" = sync ]; then\n  mktemp > /dev/null\n  echo 'BEGIN:VCALENDAR' > \"$dir/an-event.ics\"\nfi\n"
        )
    };
    vilago_core::test_support::write_script(&bin, &body).unwrap();
    (bin, log)
}

/// Where `who`'s main account's calendars are copied (#985).
#[cfg(any(test, feature = "test-support"))]
pub fn copy_dir(home: &Path, who: &vilago_core::HumanId) -> PathBuf {
    let l = crate::connections::main_of(home, who, crate::connections::Service::Google).unwrap();
    vilago_core::home::capabilities_calendar_dir(home, &who.0).join(crate::connections::dir_name(
        crate::connections::Service::Google,
        &l.id,
    ))
}

#[cfg(any(test, feature = "test-support"))]
pub fn a_write(op: vilago_core::actions::CalOp) -> vilago_core::actions::CalendarWrite {
    vilago_core::actions::CalendarWrite {
        op,
        calendar: "Name 1".into(),
        uid: None,
        title: None,
        start: None,
        end: None,
        location: None,
        description: None,
        was: None,
        account: None,
        account_kind: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Google's answer to [`list_calendars`]'s `PROPFIND`, MEASURED
    /// 2026-09-27 with Yuki's account, with each calendar id and display name
    /// replaced: the home, his own calendar, three shared group calendars,
    /// and the inbox, outbox and `user`, which are not calendars.
    const GOOGLE_HOME: &str = include_str!("calendar_google_home.xml");
    const DAV: &str = "https://www.google.com/calendar/dav";
    /// Google's answer to a depth-0 `PROPFIND` of Yuki's principal for
    /// `group-membership`, MEASURED 2026-10-11 with each id replaced: two
    /// people's calendars and two group calendars he may write, and four
    /// calendars subscribed by URL he may only read (#1011).
    const GOOGLE_PRINCIPAL: &str = include_str!("calendar_google_principal.xml");
    /// Google's answer to a depth-0 `PROPFIND` of Holidays in United States'
    /// `events/`, MEASURED 2026-10-11 (#1011). Nobody's id is in it.
    const GOOGLE_HOLIDAYS: &str = include_str!("calendar_google_holidays.xml");

    #[test]
    fn the_calendars_are_read_from_googles_answer() {
        let cals = calendars_in(GOOGLE_HOME, DAV, "yuki@gmail.com");
        let got: Vec<_> = cals
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str(), c.slug.as_str(), c.primary))
            .collect();
        assert_eq!(
            got,
            [
                ("yuki@gmail.com", "Name 1", "name_1", true),
                ("cal1@group.calendar.google.com", "Name 2", "name_2", false),
                ("cal2@group.calendar.google.com", "Name 3", "name_3", false),
                ("cal3@group.calendar.google.com", "Name 4", "name_4", false),
            ]
        );
        assert_eq!(
            cals[1].url,
            "https://www.google.com/calendar/dav/cal1%40group.calendar.google.com/events/"
        );
    }

    /// **Only a calendar is a calendar**: a collection at an address ending
    /// `/events/` whose resource type is not a calendar is not synced.
    #[test]
    fn a_collection_that_is_not_a_calendar_is_left_out() {
        let not_one = GOOGLE_HOME.replace(
            "</D:multistatus>",
            r#"<D:response><D:href>/calendar/dav/other%40x.org/events/</D:href><D:propstat><D:prop><D:displayname>Not one</D:displayname><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response></D:multistatus>"#,
        );
        assert_ne!(
            not_one, GOOGLE_HOME,
            "the fixture has no closing multistatus"
        );
        let cals = calendars_in(&not_one, DAV, "yuki@gmail.com");
        assert_eq!(cals.len(), 4, "{cals:?}");
        assert!(cals.iter().all(|c| c.name != "Not one"), "{cals:?}");
    }

    /// **A principal names every calendar shared or subscribed, with whether
    /// the person may write it** (#1011): Google's delegation groups, in
    /// their order.
    #[test]
    fn a_principal_names_each_shared_or_subscribed_calendar_with_its_access() {
        assert_eq!(
            memberships_in(GOOGLE_PRINCIPAL),
            [
                ("imp1@import.calendar.google.com".to_string(), false),
                ("friend1@gmail.com".to_string(), true),
                ("cal1@group.calendar.google.com".to_string(), true),
                ("friend2@gmail.com".to_string(), true),
                ("cal2@group.calendar.google.com".to_string(), true),
                ("imp2@import.calendar.google.com".to_string(), false),
                ("imp3@import.calendar.google.com".to_string(), false),
                ("imp4@import.calendar.google.com".to_string(), false),
            ]
        );
    }

    /// **Only a delegation group inside `group-membership` is a calendar**:
    /// not the principal's own address in it, not a group's shape in another
    /// property, not a group that is neither read nor write. An escaped id
    /// is unescaped, and one in both groups is writable, once.
    #[test]
    fn only_a_delegation_group_inside_group_membership_is_a_calendar() {
        let xml = r#"<D:multistatus xmlns:D="DAV:"><D:response><D:href>/calendar/dav/yuki%40gmail.com/user/</D:href><D:propstat><D:prop><D:principal-URL><D:href>/calendar/dav/out%40x.org/user/calendar-proxy-write/</D:href></D:principal-URL><D:group-membership><D:href>/calendar/dav/yuki%40gmail.com/user/</D:href><D:href>/calendar/dav/a%40x.org/user/calendar-proxy-read/</D:href><D:href>/calendar/dav/b@x.org/user/calendar-proxy-read</D:href><D:href>/calendar/dav/B@x.org/user/calendar-proxy-write/</D:href><D:href>/calendar/dav/c@x.org/user/calendar-proxy-admin/</D:href></D:group-membership></D:prop></D:propstat></D:response></D:multistatus>"#;
        assert_eq!(
            memberships_in(xml),
            [
                ("a@x.org".to_string(), false),
                ("b@x.org".to_string(), true)
            ]
        );
    }

    /// **No `group-membership`, or an empty one, names no calendar.**
    #[test]
    fn a_principal_with_no_group_membership_names_none() {
        assert!(memberships_in(GOOGLE_HOME).is_empty());
        let empty = r#"<D:multistatus xmlns:D="DAV:"><D:response><D:href>/calendar/dav/yuki%40gmail.com/user/</D:href><D:propstat><D:prop><D:group-membership/></D:prop></D:propstat></D:response></D:multistatus>"#;
        assert!(memberships_in(empty).is_empty());
    }

    #[test]
    fn a_slug_is_letters_digits_and_underscores_and_never_repeats() {
        let mut taken = std::collections::BTreeSet::new();
        assert_eq!(slug("Yuki's Calendar!", &mut taken), "yuki_s_calendar");
        assert_eq!(slug("yuki s calendar", &mut taken), "yuki_s_calendar_2");
        assert_eq!(slug("日本", &mut taken), "calendar");
        assert_eq!(slug("", &mut taken), "calendar_2");
    }

    #[test]
    fn an_id_is_escaped_for_its_address_and_back() {
        assert_eq!(escape("yuki@gmail.com"), "yuki%40gmail.com");
        assert_eq!(unescape("yuki%40gmail.com"), "yuki@gmail.com");
        assert_eq!(unescape("half%4"), "half%4");
        assert_eq!(unescape("%zz"), "%zz");
    }

    fn two() -> Vec<Calendar> {
        calendars_in(GOOGLE_HOME, DAV, "yuki@gmail.com")
            .into_iter()
            .take(2)
            .collect()
    }

    /// **The vdirsyncer config reads the password from its file and never
    /// writes to Google**: each calendar's `caldav` storage is read-only,
    /// its pair reverts a local change and gives a conflict to Google.
    #[test]
    fn the_vdirsyncer_config_names_the_password_file_and_writes_nothing_to_google() {
        let conf = vdirsyncer_config(
            &two(),
            "yuki@gmail.com",
            Path::new("/h/yuki/capabilities/config/google-app-password"),
            Path::new("/h/yuki/capabilities/calendar"),
            Path::new("/h/yuki/capabilities/config/vdirsyncer-status"),
        );
        for want in [
            "status_path = \"/h/yuki/capabilities/config/vdirsyncer-status/\"",
            "[pair cal_name_1]",
            "[storage remote_name_2]",
            "url = \"https://www.google.com/calendar/dav/yuki%40gmail.com/events/\"",
            "username = \"yuki@gmail.com\"",
            "password.fetch = [\"command\", \"cat\", \"/h/yuki/capabilities/config/google-app-password\"]",
            "path = \"/h/yuki/capabilities/calendar/name_1/\"",
            "collections = null",
        ] {
            assert!(conf.contains(want), "{want}\n{conf}");
        }
        assert_eq!(conf.matches("read_only = true").count(), 2, "{conf}");
        assert_eq!(
            conf.matches("partial_sync = \"revert\"").count(),
            2,
            "{conf}"
        );
        assert_eq!(
            conf.matches("conflict_resolution = \"b wins\"").count(),
            2,
            "{conf}"
        );
        assert!(!conf.contains("a wins"), "{conf}");
        assert!(!conf.contains("password ="), "a password inline: {conf}");
    }

    /// A display name with a line break cannot start a section of its own.
    #[test]
    fn a_calendar_name_cannot_add_to_the_config() {
        let mut c = two();
        c[0].name = "Evil\n[storage remote_x]\nurl = \"http://elsewhere\"".into();
        let conf = vdirsyncer_config(
            &c,
            "yuki@gmail.com",
            Path::new("/pw"),
            Path::new("/cal"),
            Path::new("/st"),
        );
        let injected: Vec<&str> = conf
            .lines()
            .filter(|l| l.contains("remote_x") || l.contains("elsewhere"))
            .collect();
        assert_eq!(injected.len(), 1, "{conf}");
        assert!(injected[0].starts_with("# Evil"), "{conf}");
    }

    #[test]
    fn the_khal_config_names_each_folder_and_no_password() {
        let conf = khal_config(&two(), Path::new("/h/yuki/capabilities/calendar"));
        for want in [
            "[[name_1]]\npath = /h/yuki/capabilities/calendar/name_1/",
            "[[name_2]]\npath = /h/yuki/capabilities/calendar/name_2/",
            "[sqlite]\npath = /h/yuki/capabilities/calendar/.khal.db",
            "[default]\ndefault_calendar = name_1",
            "[locale]\ndateformat = %Y-%m-%d\n",
            "datetimeformat = %Y-%m-%d %H:%M\n",
            "timeformat = %H:%M\n",
        ] {
            assert!(conf.contains(want), "{want}\n{conf}");
        }
        assert!(!conf.to_lowercase().contains("password ="), "{conf}");
    }

    /// **The install and its interpreter's are granted**, and a Homebrew
    /// prefix for either under `Cellar/`: Homebrew's layout as measured on
    /// base, rebuilt in a scratch directory.
    #[test]
    fn the_install_its_interpreter_and_a_homebrew_prefix_are_granted() {
        let root = vilago_core::test_support::scratch("calendar-roots");
        let brew = root.join("brew");
        let py = brew.join("Cellar/python@3.14/3.14.7/bin/python3.14");
        let venv = brew.join("Cellar/vdirsyncer/0.20.0_7/libexec");
        std::fs::create_dir_all(py.parent().unwrap()).unwrap();
        std::fs::create_dir_all(venv.join("bin")).unwrap();
        std::fs::write(&py, "").unwrap();
        std::os::unix::fs::symlink(&py, venv.join("bin/python")).unwrap();
        let script = venv.join("bin/vdirsyncer");
        std::fs::write(
            &script,
            format!(
                "#!{}\nimport vdirsyncer\n",
                venv.join("bin/python").display()
            ),
        )
        .unwrap();
        std::fs::create_dir_all(brew.join("bin")).unwrap();
        std::os::unix::fs::symlink(&script, brew.join("bin/vdirsyncer")).unwrap();

        let roots = install_roots(&brew.join("bin/vdirsyncer")).unwrap();
        let canon = |p: PathBuf| std::fs::canonicalize(p).unwrap();
        assert_eq!(
            roots,
            [
                canon(venv.clone()),
                canon(brew.clone()),
                canon(brew.join("Cellar/python@3.14/3.14.7")),
            ]
        );

        // A uv tool's script names its venv's python, a link into /usr.
        let tool = root.join("uv-tools/vdirsyncer");
        std::fs::create_dir_all(tool.join("bin")).unwrap();
        std::os::unix::fs::symlink("/usr/bin/sh", tool.join("bin/python")).unwrap();
        std::fs::write(
            tool.join("bin/vdirsyncer"),
            format!("#!{}\n", tool.join("bin/python").display()),
        )
        .unwrap();
        let roots = install_roots(&tool.join("bin/vdirsyncer")).unwrap();
        assert_eq!(roots[0], canon(tool.clone()));
        assert!(
            roots[1].starts_with("/usr") || roots[1] == Path::new("/"),
            "{roots:?}"
        );
    }

    /// **`/` is never an install root** (`deploy`, re-reviewing #459): a
    /// tool whose real path is directly under a top-level `bin/` would
    /// otherwise grant the whole filesystem.
    #[test]
    fn the_root_is_never_an_install_root() {
        let root = vilago_core::test_support::scratch("calendar-slash");
        let tool = root.join("tool");
        std::fs::create_dir_all(tool.join("bin")).unwrap();
        // Its interpreter is `/bin/sh`: on a merged system `/usr/bin/…`, and
        // on one without, `/bin/…`, whose directory above is `/`.
        std::fs::write(tool.join("bin/vdirsyncer"), "#!/bin/sh\n").unwrap();
        let roots = install_roots(&tool.join("bin/vdirsyncer")).unwrap();
        assert!(!roots.iter().any(|r| r == Path::new("/")), "{roots:?}");
        let sh = std::fs::canonicalize("/bin/sh").unwrap();
        let above = sh.parent().and_then(Path::parent).unwrap();
        assert_eq!(
            roots.len(),
            if above == Path::new("/") { 1 } else { 2 },
            "{roots:?}"
        );
        // And the rule itself, for the layout base does not have: an
        // interpreter directly under `/bin`.
        assert_eq!(
            roots_of(&[
                PathBuf::from("/opt/tool/bin/vdirsyncer"),
                PathBuf::from("/bin/python3")
            ]),
            [PathBuf::from("/opt/tool")]
        );
    }

    /// **A real sync, confined**: Google with a real account. Run by hand,
    /// with `VILAGO_LIVE_CALENDAR_HOME` naming a home where Gmail & Gcal is set
    /// up for `yuki`, and `VILAGO_LIVE_VDIRSYNCER` the vdirsyncer to run --
    /// named rather than installed, so a run by hand installs nothing. With
    /// `VILAGO_LIVE_KHAL`, khal then reads the synced calendars through the
    /// config written for it. Prints counts, never an event.
    #[test]
    #[ignore = "reaches Google with a real account; run by hand"]
    fn live_a_real_confined_sync() {
        let Some(home) = std::env::var_os("VILAGO_LIVE_CALENDAR_HOME").map(PathBuf::from) else {
            return;
        };
        let vdirsyncer = PathBuf::from(
            std::env::var_os("VILAGO_LIVE_VDIRSYNCER").expect("VILAGO_LIVE_VDIRSYNCER"),
        );
        reach_calendars_at(&home, GOOGLE_DAV, &vdirsyncer);
        let said = sync(&home, &vilago_core::HumanId("yuki".into())).unwrap();
        println!("LIVE: {said}");
        let dir = copy_dir(&home, &vilago_core::HumanId("yuki".into()));
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            if e.path().is_dir() {
                let n = std::fs::read_dir(e.path())
                    .unwrap()
                    .flatten()
                    .filter(|f| f.path().extension().is_some_and(|x| x == "ics"))
                    .count();
                println!("LIVE: {} .ics in {}", n, e.file_name().to_string_lossy());
            }
        }
        if let Some(khal) = std::env::var_os("VILAGO_LIVE_KHAL") {
            for args in [vec!["list", "today", "30d"], vec!["printcalendars"]] {
                let out = std::process::Command::new(&khal)
                    .arg("-c")
                    .arg(dir.join(KHAL_CONFIG))
                    .args(&args)
                    .output()
                    .unwrap();
                let lines = String::from_utf8_lossy(&out.stdout).lines().count();
                println!(
                    "LIVE: khal {} -> exit {}, {lines} lines, stderr {} bytes",
                    args.join(" "),
                    out.status,
                    out.stderr.len()
                );
            }
        }
    }

    /// A stand-in for Google's CalDAV under `/calendar/dav`: a `PROPFIND` of
    /// Yuki's home gets [`GOOGLE_HOME`]. Each request under that path is
    /// recorded as its first line, its `Depth` and its `Authorization`; a
    /// request anywhere else is answered 404 and not recorded, because a port
    /// on the test machine is not this test's alone (#439).
    fn a_google(answer: &'static str) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        a_google_then(answer, || {})
    }

    /// [`a_google`], running `then` just before each answer under the path:
    /// while the harness waits on Google.
    fn a_google_then(
        answer: &'static str,
        then: impl Fn() + Send + 'static,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead as _, Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dav = format!("http://{}/calendar/dav", l.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let (mut first, mut depth, mut auth, mut len) =
                    (String::new(), String::new(), String::new(), 0usize);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_string();
                    if t.is_empty() {
                        break;
                    }
                    let lower = t.to_ascii_lowercase();
                    if first.is_empty() {
                        first = t.split(" HTTP/").next().unwrap_or("").to_string();
                    } else if let Some(v) = lower.strip_prefix("content-length: ") {
                        len = v.parse().unwrap_or(0);
                    } else if lower.starts_with("depth: ") {
                        depth = t["depth: ".len()..].to_string();
                    } else if lower.starts_with("authorization: ") {
                        auth = t["authorization: ".len()..].to_string();
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                if !first.contains(" /calendar/dav/") {
                    let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                    continue;
                }
                s2.lock()
                    .unwrap()
                    .push(format!("{first} depth={depth} {auth}"));
                then();
                let _ = write!(
                    s,
                    "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        (dav, seen)
    }

    /// Yuki's home with Gmail & Gcal set up, as a Setup card leaves it.
    fn set_up(tag: &str) -> (PathBuf, vilago_core::HumanId) {
        let home = vilago_core::test_support::scratch(&format!("calendar-{tag}"));
        let yuki = vilago_core::HumanId("yuki".into());
        crate::connections::link_google(&home, &yuki, "yuki@gmail.com", "abcdefghijklmnop")
            .unwrap();
        (home, yuki)
    }

    /// Where `who`'s main account's sync keeps its state (#985).
    fn state_dir(home: &Path, who: &vilago_core::HumanId) -> PathBuf {
        crate::connections::main_of(home, who, crate::connections::Service::Google)
            .unwrap()
            .dir
    }

    fn mode_of(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// **A sync, the whole way**: Google is asked for Yuki's calendars with
    /// his app password; the vdirsyncer config is written 0600 where only the
    /// harness reads it, with the password's file and not the password; the
    /// khal config goes beside the calendars, with no password; vdirsyncer
    /// runs `discover`, then `sync`, on that config; and the agent is told
    /// which calendars it can read, and where.
    #[test]
    fn a_sync_lists_the_calendars_writes_both_configs_and_runs_vdirsyncer() {
        let (home, yuki) = set_up("sync");
        let (dav, seen) = a_google(GOOGLE_HOME);
        let (bin, log) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);

        let before = vilago_core::now();
        let said = sync(&home, &yuki).unwrap();
        assert!(said.contains("Synced 4 calendar(s)"), "{said}");
        assert!(said.contains("Name 1 (name_1)"), "{said}");
        // When the sync began, written once it succeeded (#853).
        let at: u64 = std::fs::read_to_string(state_dir(&home, &yuki).join(SYNCED_AT))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(at >= before && at <= vilago_core::now(), "{at}");

        // "yuki@gmail.com:abcdefghijklmnop", base64; every request carries it.
        let auth = "Basic eXVraUBnbWFpbC5jb206YWJjZGVmZ2hpamtsbW5vcA==";
        let asked = seen.lock().unwrap().clone();
        assert_eq!(
            asked[0],
            format!("PROPFIND /calendar/dav/yuki%40gmail.com/ depth=1 {auth}")
        );
        let mut rest = asked[1..].to_vec();
        rest.sort();
        assert_eq!(
            rest,
            [
                format!("PROPFIND /calendar/dav/addressbook%23contacts%40group.v.calendar.google.com/events/ depth=0 {auth}"),
                format!("PROPFIND /calendar/dav/en.usa%23holiday%40group.v.calendar.google.com/events/ depth=0 {auth}"),
                format!("PROPFIND /calendar/dav/yuki%40gmail.com/user/ depth=0 {auth}"),
            ]
        );

        let config_dir = state_dir(&home, &yuki);
        let calendar_dir = copy_dir(&home, &yuki);
        let vconf = config_dir.join(VDIRSYNCER_CONFIG);
        let v = std::fs::read_to_string(&vconf).unwrap();
        assert_eq!(mode_of(&vconf), 0o600);
        assert!(
            !v.contains("abcdefghijklmnop"),
            "the password is in the config"
        );
        assert!(v.contains(&format!(
            "password.fetch = [\"command\", \"cat\", \"{}\"]",
            config_dir.join(crate::connections::APP_PASSWORD).display()
        )));
        let kconf = calendar_dir.join(KHAL_CONFIG);
        let k = std::fs::read_to_string(&kconf).unwrap();
        assert_eq!(mode_of(&kconf), 0o644);
        assert!(
            !k.contains("abcdefghijklmnop"),
            "the password is in khal's config"
        );
        assert!(
            k.contains(&format!("path = {}/name_4/", calendar_dir.display())),
            "{k}"
        );
        for slug in ["name_1", "name_2", "name_3", "name_4"] {
            assert!(calendar_dir.join(slug).is_dir(), "{slug}");
        }
        assert!(calendar_dir.join("name_1").join("an-event.ics").is_file());

        let ran = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            ran,
            format!(
                "-v WARNING -c {v} discover {own}\n-v WARNING -c {v} sync {own}\n",
                own = "cal_name_1 cal_name_2 cal_name_3 cal_name_4",
                v = vconf.display()
            )
        );
    }

    /// **Each account syncs into its own folder** (#985): its vdirsyncer
    /// config, state and stamp in its own directory, its copy in
    /// `calendar/<its address>/`; nothing at the old places.
    #[test]
    fn a_sync_writes_the_accounts_own_folder_and_config() {
        let (home, yuki) = set_up("per-account");
        let (dav, _) = a_google(GOOGLE_HOME);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let said = sync(&home, &yuki).unwrap();
        let copy =
            vilago_core::home::capabilities_calendar_dir(&home, &yuki.0).join("yuki@gmail.com");
        assert!(
            said.contains(&copy.join(KHAL_CONFIG).display().to_string()),
            "{said}"
        );
        assert!(copy.join(KHAL_CONFIG).is_file());
        assert!(copy.join("name_1").join("an-event.ics").is_file());
        let state = state_dir(&home, &yuki);
        assert!(state.join(VDIRSYNCER_CONFIG).is_file());
        assert!(state.join(SYNCED_AT).is_file());
        let root = vilago_core::home::capabilities_config_dir(&home, &yuki.0);
        assert!(!root.join(VDIRSYNCER_CONFIG).exists());
        assert!(!root.join(SYNCED_AT).exists());
        assert!(
            !vilago_core::home::capabilities_calendar_dir(&home, &yuki.0)
                .join(KHAL_CONFIG)
                .exists()
        );
    }

    /// The calendar copy a sync before #985 left, for `account`: one folder,
    /// khal's config, and the sync's config, state and stamp at the old
    /// places.
    fn an_old_copy(home: &Path, yuki: &vilago_core::HumanId, account: &str) -> (PathBuf, PathBuf) {
        let root = vilago_core::home::capabilities_calendar_dir(home, &yuki.0);
        let state = vilago_core::home::capabilities_config_dir(home, &yuki.0);
        std::fs::create_dir_all(root.join("family")).unwrap();
        std::fs::write(root.join("family").join("e.ics"), "BEGIN:VCALENDAR").unwrap();
        std::fs::write(root.join(KHAL_CONFIG), "[calendars]\n").unwrap();
        std::fs::create_dir_all(state.join(VDIRSYNCER_STATUS)).unwrap();
        let family = Calendar {
            id: account.into(),
            name: "Family".into(),
            url: "https://www.google.com/calendar/dav/x/events/".into(),
            slug: "family".into(),
            primary: true,
            writable: true,
            added: false,
        };
        vilago_core::atomic::write_private(
            &state.join(VDIRSYNCER_CONFIG),
            &vdirsyncer_config(
                &[family],
                account,
                &state.join(crate::connections::GOOGLE_APP_PASSWORD_FILE),
                &root,
                &state.join(VDIRSYNCER_STATUS),
            ),
        )
        .unwrap();
        std::fs::write(state.join(SYNCED_AT), "1791193200").unwrap();
        (root, state)
    }

    /// **Main reads the copy a sync before #985 left, until its first sync
    /// now** (spec §4, Review Focus 1), which then removes it: no gap after
    /// the upgrade, and nothing left behind after.
    #[test]
    fn main_reads_its_old_copy_until_its_first_new_sync() {
        let (home, yuki) = set_up("old-copy");
        let khal = a_khal(&home);
        read_calendars_with(&home, &khal);
        let (root, state) = an_old_copy(&home, &yuki, "yuki@gmail.com");
        let said = read(&home, &yuki, "today", 1).unwrap();
        assert!(
            said.contains(&format!(
                "args: -c {} list",
                root.join(KHAL_CONFIG).display()
            )),
            "{said}"
        );
        assert!(
            said.starts_with("As of Mon 5 Oct") || said.starts_with("As of "),
            "{said}"
        );

        let (dav, _) = a_google(GOOGLE_HOME);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        sync(&home, &yuki).unwrap();
        for gone in [
            root.join("family"),
            root.join(KHAL_CONFIG),
            root.join(".khal.db"),
            state.join(VDIRSYNCER_CONFIG),
            state.join(VDIRSYNCER_STATUS),
            state.join(SYNCED_AT),
        ] {
            assert!(!gone.exists(), "{} is left", gone.display());
        }
        let said = read(&home, &yuki, "today", 1).unwrap();
        assert!(
            said.contains(&format!(
                "args: -c {} list",
                copy_dir(&home, &yuki).join(KHAL_CONFIG).display()
            )),
            "{said}"
        );
    }

    /// **The old copy is its own account's only** (#985): with another
    /// account made main, main has no copy yet -- never the old one, which
    /// is another account's calendar.
    #[test]
    fn an_old_copy_is_never_another_accounts() {
        let (home, yuki) = set_up("old-copy-theirs");
        let khal = a_khal(&home);
        read_calendars_with(&home, &khal);
        an_old_copy(&home, &yuki, "yuki@gmail.com");
        crate::connections::link_google(&home, &yuki, "yuki@work.x.com", "qrstuvwxyzabcdef")
            .unwrap();
        crate::connections::set_main(
            &home,
            &yuki,
            crate::connections::Service::Google,
            "yuki@work.x.com",
        )
        .unwrap();
        let said = read(&home, &yuki, "today", 1).unwrap();
        assert!(said.contains("hasn't been synced yet"), "{said}");
    }

    /// Sam's calendar copy, synced: his folder with an event and his khal
    /// config. What Yuki's agent must never reach through a link.
    fn sams_copy(home: &Path) -> PathBuf {
        let sam = vilago_core::HumanId("sam".into());
        crate::connections::link_google(home, &sam, "sam@gmail.com", "abcdefghijklmnop").unwrap();
        let sams = copy_dir(home, &sam);
        std::fs::create_dir_all(sams.join("family")).unwrap();
        std::fs::write(sams.join("family").join("e.ics"), "SAMS EVENT").unwrap();
        std::fs::write(sams.join(KHAL_CONFIG), "SAMS KHAL").unwrap();
        sams
    }

    /// **An account's folder swapped for a link into another person's is not
    /// synced through** (#985 review C1): the calendar directory is the
    /// agents' to write, so Yuki's agent can put a link where his account's
    /// folder was. The sync puts a real folder back and syncs into that;
    /// Sam's is left exactly as it was.
    #[test]
    fn an_account_folder_linked_into_another_persons_is_not_synced_through() {
        let (home, yuki) = set_up("account-link-sync");
        let (dav, _) = a_google(GOOGLE_HOME);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let sams = sams_copy(&home);
        let yukis = copy_dir(&home, &yuki);
        std::fs::create_dir_all(yukis.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&sams, &yukis).unwrap();

        sync(&home, &yuki).unwrap();
        assert_eq!(
            std::fs::read_to_string(sams.join(KHAL_CONFIG)).unwrap(),
            "SAMS KHAL"
        );
        assert_eq!(
            std::fs::read_to_string(sams.join("family").join("e.ics")).unwrap(),
            "SAMS EVENT"
        );
        let names: Vec<String> = std::fs::read_dir(&sams)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|n| n.starts_with("name_")), "{names:?}");
        let m = std::fs::symlink_metadata(&yukis).unwrap();
        assert!(
            m.is_dir() && !m.file_type().is_symlink(),
            "the link was kept"
        );
        assert!(yukis.join(KHAL_CONFIG).is_file());
    }

    /// **A folder swapped for a link while Google is asked is not written
    /// through** (#1000; the race #985's review left). The sync makes the
    /// account's folder real, then waits on Google for the calendars; in that
    /// wait Yuki's agent swaps it for a link into Sam's. Nothing the harness
    /// writes lands in Sam's: no calendar folders, and his khal.conf as it was.
    #[test]
    fn an_account_folder_swapped_while_google_is_asked_is_not_written_through() {
        let (home, yuki) = set_up("account-swap-sync");
        let sams = sams_copy(&home);
        let yukis = copy_dir(&home, &yuki);
        let (j, s) = (yukis.clone(), sams.clone());
        let (dav, seen) = a_google_then(GOOGLE_HOME, move || {
            if std::fs::symlink_metadata(&j).is_ok_and(|m| m.is_dir()) {
                std::fs::remove_dir_all(&j).unwrap();
                std::os::unix::fs::symlink(&s, &j).unwrap();
            }
        });
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);

        let _ = sync(&home, &yuki);
        assert!(!seen.lock().unwrap().is_empty(), "Google was not asked");
        assert!(
            std::fs::symlink_metadata(&yukis)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the swap did not happen"
        );
        assert_eq!(
            std::fs::read_to_string(sams.join(KHAL_CONFIG)).unwrap(),
            "SAMS KHAL"
        );
        let names: Vec<String> = std::fs::read_dir(&sams)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|n| n.starts_with("name_")), "{names:?}");
    }

    /// **The same, with Yuki's folder moved aside rather than taken away**
    /// (#1000's review): the sync goes on writing, so this is what pins
    /// khal.conf as well as the calendars' folders. Both land in the folder
    /// that was opened, now moved; Sam's is as it was; and vdirsyncer's
    /// exact grant refuses the link at the account's name.
    #[test]
    fn an_account_folder_moved_aside_while_google_is_asked_is_not_written_through() {
        let (home, yuki) = set_up("account-move-sync");
        let sams = sams_copy(&home);
        let yukis = copy_dir(&home, &yuki);
        let kept = yukis.with_file_name("moved-aside");
        let (j, s, k) = (yukis.clone(), sams.clone(), kept.clone());
        let (dav, seen) = a_google_then(GOOGLE_HOME, move || {
            if std::fs::symlink_metadata(&j).is_ok_and(|m| m.is_dir()) {
                std::fs::rename(&j, &k).unwrap();
                std::os::unix::fs::symlink(&s, &j).unwrap();
            }
        });
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);

        let e = format!("{:#}", sync(&home, &yuki).unwrap_err());
        assert!(!seen.lock().unwrap().is_empty(), "Google was not asked");
        assert!(
            std::fs::symlink_metadata(&yukis)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the swap did not happen"
        );
        assert_eq!(
            std::fs::read_to_string(sams.join(KHAL_CONFIG)).unwrap(),
            "SAMS KHAL"
        );
        let names: Vec<String> = std::fs::read_dir(&sams)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|n| n.starts_with("name_")), "{names:?}");
        assert!(
            kept.join(KHAL_CONFIG).is_file(),
            "khal.conf is not where it was opened"
        );
        assert!(kept.join("name_1").is_dir());
        assert!(e.contains("confining vdirsyncer"), "{e}");
    }

    /// **An account's folder swapped for a link into another person's is not
    /// read** (#985 review C1): khal would be granted Sam's folder and read
    /// his config. It is said as not synced, and khal does not run.
    #[test]
    fn an_account_folder_linked_into_another_persons_is_not_read() {
        let (home, yuki) = set_up("account-link-read");
        let khal = a_khal(&home);
        read_calendars_with(&home, &khal);
        synced_at(&home, &yuki, 1_791_193_200);
        let sams = sams_copy(&home);
        let yukis = copy_dir(&home, &yuki);
        std::fs::remove_dir_all(&yukis).unwrap();
        std::os::unix::fs::symlink(&sams, &yukis).unwrap();

        let said = read(&home, &yuki, "today", 1).unwrap();
        assert!(said.contains("hasn't been synced yet"), "{said}");
        assert!(!said.contains("args:"), "khal ran: {said}");
        assert!(
            !sams.join(".khal.db").exists(),
            "khal wrote into Sam's folder"
        );
    }

    /// Yuki with a second Google account, yuki@work.x.com, beside yuki@gmail.com.
    fn two_accounts(tag: &str) -> (PathBuf, vilago_core::HumanId) {
        let (home, yuki) = set_up(tag);
        crate::connections::link_google(&home, &yuki, "yuki@work.x.com", "qrstuvwxyzabcdef")
            .unwrap();
        (home, yuki)
    }

    /// Where `who`'s account `id` keeps its copy and its state (#985).
    fn dirs_of(home: &Path, who: &vilago_core::HumanId, id: &str) -> (PathBuf, PathBuf) {
        let l =
            crate::connections::find(home, who, crate::connections::Service::Google, id).unwrap();
        (copy_of(home, who, &l), l.dir)
    }

    /// **One account's sync failing leaves the other synced** (#985 review
    /// B-M4): its failure is said in its place. yuki@work.x.com's sync state has
    /// a file where its folder goes, so its sync cannot start.
    #[test]
    fn one_account_failing_to_sync_leaves_the_other_synced() {
        let (home, yuki) = two_accounts("sync-one-fails");
        let (dav, _) = a_google(GOOGLE_HOME);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let (_, work) = dirs_of(&home, &yuki, "yuki@work.x.com");
        std::fs::write(work.join(VDIRSYNCER_STATUS), "not a folder").unwrap();
        let said = sync_named(&home, &yuki, None).unwrap();
        assert!(
            said.contains("yuki@gmail.com: Synced 4 calendar(s)"),
            "{said}"
        );
        assert!(said.contains("yuki@work.x.com: "), "{said}");
        assert!(!said.contains("yuki@work.x.com: Synced"), "{said}");
    }

    /// **Syncing with no account named syncs every one** (#985), each into
    /// its own folder, and says each under its address.
    #[test]
    fn syncing_all_syncs_each() {
        let (home, yuki) = two_accounts("sync-all");
        let (dav, _) = a_google(GOOGLE_HOME);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let said = sync_named(&home, &yuki, None).unwrap();
        assert!(
            said.contains("yuki@gmail.com: Synced 4 calendar(s)"),
            "{said}"
        );
        assert!(
            said.contains("yuki@work.x.com: Synced 4 calendar(s)"),
            "{said}"
        );
        for id in ["yuki@gmail.com", "yuki@work.x.com"] {
            let (copy, state) = dirs_of(&home, &yuki, id);
            assert!(copy.join(KHAL_CONFIG).is_file(), "{id}");
            assert!(state.join(SYNCED_AT).is_file(), "{id}");
        }
        // One named: that one alone, said as before.
        let said = sync_named(&home, &yuki, Some("Yuki@Work.X.com")).unwrap();
        assert!(said.starts_with("Synced 4 calendar(s)"), "{said}");
    }

    /// **A call's sync covers every account** (#985), each unless one is
    /// running for it already, which answers for it.
    #[test]
    fn a_calls_sync_covers_every_account() {
        let (home, yuki) = two_accounts("call-sync-each");
        let (dav, _) = a_google(GOOGLE_HOME);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let lock = sync_lock(
            &home,
            &yuki,
            &crate::connections::find(
                &home,
                &yuki,
                crate::connections::Service::Google,
                "yuki@work.x.com",
            )
            .unwrap()
            .dir,
        );
        let held = lock.lock().unwrap();
        let each = sync_each_unless_running(&home, &yuki);
        drop(held);
        assert_eq!(each.len(), 2);
        assert!(
            matches!(&each[0], (id, Some(Ok(_))) if id == "yuki@gmail.com"),
            "{each:?}"
        );
        assert!(
            matches!(&each[1], (id, None) if id == "yuki@work.x.com"),
            "{each:?}"
        );
        let each = sync_each_unless_running(&home, &yuki);
        assert!(
            each.iter().all(|(_, r)| matches!(r, Some(Ok(_)))),
            "{each:?}"
        );
        assert!(dirs_of(&home, &yuki, "yuki@work.x.com")
            .0
            .join(KHAL_CONFIG)
            .is_file());
    }

    /// **Reading with no account named reads every one**, each under its
    /// address (#985); one named reads only it, as before; one not linked is
    /// refused with the list; one never synced says so in its place.
    #[test]
    fn reading_two_calendars_heads_each_with_its_account() {
        let (home, yuki) = two_accounts("read-two");
        let khal = a_khal(&home);
        read_calendars_with(&home, &khal);
        synced_at(&home, &yuki, 1_791_193_200);
        let said = read_named(&home, &yuki, "today", 1, None).unwrap();
        assert!(said.starts_with("yuki@gmail.com:\nAs of "), "{said}");
        assert!(
            said.contains("\n\nyuki@work.x.com:\nYour calendar hasn't been synced yet"),
            "{said}"
        );
        let (work, state) = dirs_of(&home, &yuki, "yuki@work.x.com");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(state.join(SYNCED_AT), "1791193200").unwrap();
        let said = read_named(&home, &yuki, "today", 1, Some("yuki@work.x.com")).unwrap();
        assert!(said.starts_with("As of "), "{said}");
        assert!(
            said.contains(&format!(
                "args: -c {} list",
                work.join(KHAL_CONFIG).display()
            )),
            "{said}"
        );
        let e = format!(
            "{:#}",
            read_named(&home, &yuki, "today", 1, Some("x@y.z")).unwrap_err()
        );
        assert!(e.contains("yuki@gmail.com (main), yuki@work.x.com"), "{e}");
        let e = format!(
            "{:#}",
            read_named(&home, &yuki, "today", 1, Some("all")).unwrap()
        );
        assert!(e.contains("yuki@work.x.com:\nAs of "), "{e}");
    }

    /// **With no calendar of its own, a write names them rather than guess**
    /// (#985 review B-M5): the first Google lists may be a subscription no
    /// one can write to. GOOGLE_HOME has none that is yuki@work.x.com's.
    #[test]
    fn with_no_calendar_of_its_own_a_write_names_them() {
        let (home, yuki) = two_accounts("prepare-none-own");
        let (dav, _) = a_writable_google(String::new(), "204 No Content");
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let e = format!(
            "{:#}",
            prepare_write(
                &home,
                &yuki,
                CalendarWrite {
                    calendar: String::new(),
                    ..a_write(CalOp::Create)
                },
                Some("yuki@work.x.com"),
            )
            .unwrap_err()
        );
        assert!(e.contains("name one"), "{e}");
        for c in calendars_in(GOOGLE_HOME, &dav, "yuki@work.x.com") {
            assert!(e.contains(&c.name), "{e}");
        }
    }

    /// **An edit not found on the account's own calendar says to name
    /// another** (#985 review B-M6): with no calendar named only that one is
    /// searched, so the event may well be on another.
    #[test]
    fn an_edit_not_found_on_its_own_calendar_says_to_name_one() {
        let (home, yuki) = set_up("prepare-edit-unnamed");
        let (dav, _) = a_writable_google(String::new(), "204 No Content");
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let e = format!(
            "{:#}",
            prepare_write(
                &home,
                &yuki,
                CalendarWrite {
                    calendar: String::new(),
                    uid: Some("not-there".into()),
                    ..a_write(CalOp::Delete)
                },
                None,
            )
            .unwrap_err()
        );
        assert!(e.contains("not-there"), "{e}");
        assert!(e.contains("name its calendar"), "{e}");
    }

    /// **Two accounts are read at once** (#985 review B-M2): a call's tool has
    /// ten seconds for the whole read, and one khal after another spent two
    /// runs of it end to end. Each stand-in says when it began and ended; the
    /// two overlap.
    #[test]
    fn two_accounts_are_read_at_once() {
        let (home, yuki) = two_accounts("read-at-once");
        let bin = home.join("tools").join("bin").join("khal");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        vilago_core::test_support::write_script(
            &bin,
            "#!/bin/sh\necho \"began: $(date +%s%N)\"\nsleep 2\necho \"ended: $(date +%s%N)\"\n",
        )
        .unwrap();
        read_calendars_with(&home, &bin);
        for id in ["yuki@gmail.com", "yuki@work.x.com"] {
            let (copy, state) = dirs_of(&home, &yuki, id);
            std::fs::create_dir_all(&copy).unwrap();
            std::fs::write(state.join(SYNCED_AT), "1791193200").unwrap();
        }
        let said = read_named(&home, &yuki, "today", 1, None).unwrap();
        let at = |key: &str| -> Vec<u128> {
            said.lines()
                .filter_map(|l| l.strip_prefix(key))
                .map(|t| t.trim().parse().unwrap())
                .collect()
        };
        let (began, ended) = (at("began: "), at("ended: "));
        assert_eq!((began.len(), ended.len()), (2, 2), "{said}");
        assert!(
            began.iter().max() < ended.iter().min(),
            "read one after the other: {said}"
        );
    }

    /// **An event with no calendar goes to the account's own** (#985), and
    /// to the account named; one only another account has is refused, naming
    /// that account.
    #[test]
    fn an_event_with_no_calendar_goes_to_the_accounts_own() {
        let (home, yuki) = two_accounts("prepare-own");
        let (dav, seen) = a_writable_google(String::new(), "204 No Content");
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let w = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: String::new(),
                ..a_write(CalOp::Create)
            },
            None,
        )
        .unwrap();
        assert_eq!(w.account.as_deref(), Some("yuki@gmail.com"));
        // GOOGLE_HOME's own calendar is yuki@gmail.com's: its primary.
        let primary = calendars_in(GOOGLE_HOME, &dav, "yuki@gmail.com")
            .into_iter()
            .find(|c| c.primary)
            .unwrap();
        assert_eq!(w.calendar, primary.name);
        let before = seen.lock().unwrap().len();
        let w = prepare_write(
            &home,
            &yuki,
            a_write(CalOp::Create),
            Some("yuki@work.x.com"),
        )
        .unwrap();
        assert_eq!(w.account.as_deref(), Some("yuki@work.x.com"));
        let first = seen.lock().unwrap()[before].clone();
        assert!(
            first
                .first
                .starts_with("PROPFIND /calendar/dav/yuki%40work.x.com/"),
            "{first:?}"
        );
        let e = format!(
            "{:#}",
            prepare_write(&home, &yuki, a_write(CalOp::Create), Some("all")).unwrap_err()
        );
        assert!(e.contains("only for reading mail and calendar"), "{e}");
    }

    /// A stand-in Google whose `PROPFIND` of an account's calendar home is
    /// answered by `home_of(that path)`: each account its own calendars.
    fn a_google_by_account(home_of: fn(&str) -> String) -> String {
        use std::io::{BufRead as _, Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dav = format!("http://{}/calendar/dav", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let (mut first, mut len) = (String::new(), 0usize);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_string();
                    if t.is_empty() {
                        break;
                    }
                    if first.is_empty() {
                        first = t.split(" HTTP/").next().unwrap_or("").to_string();
                    } else if let Some(v) = t.to_ascii_lowercase().strip_prefix("content-length: ")
                    {
                        len = v.parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                let answer = home_of(&first);
                let _ = write!(
                    s,
                    "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        dav
    }

    /// A stand-in Google answering each request under `/calendar/dav` as
    /// `route` says from its first line, `(status, body)`, and recording it
    /// as `"<first line> depth=<Depth>"`; anywhere else, a 404 not recorded
    /// (#439).
    fn a_google_routed(
        route: impl Fn(&str) -> (u16, String) + Send + 'static,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead as _, Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dav = format!("http://{}/calendar/dav", l.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let (mut first, mut depth, mut len) = (String::new(), String::new(), 0usize);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_string();
                    if t.is_empty() {
                        break;
                    }
                    let lower = t.to_ascii_lowercase();
                    if first.is_empty() {
                        first = t.split(" HTTP/").next().unwrap_or("").to_string();
                    } else if let Some(v) = lower.strip_prefix("content-length: ") {
                        len = v.parse().unwrap_or(0);
                    } else if lower.starts_with("depth: ") {
                        depth = t["depth: ".len()..].to_string();
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                let (status, answer) = if first.contains(" /calendar/dav/") {
                    s2.lock().unwrap().push(format!("{first} depth={depth}"));
                    route(&first)
                } else {
                    (404, String::new())
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        (dav, seen)
    }

    /// [`GOOGLE_HOLIDAYS`], made Google's answer for calendar `id`, named
    /// `name`.
    fn one_calendar_answer(id: &str, name: &str) -> String {
        GOOGLE_HOLIDAYS
            .replace(
                "en.usa%23holiday%40group.v.calendar.google.com",
                &escape(id),
            )
            .replace("Holidays in United States", name)
    }

    /// **Google as it answered Yuki on 2026-10-11, in shape** (#1011): his
    /// calendar home, his principal, and each calendar asked for by its id,
    /// named as in `NAMES`. Any other request is a 404.
    fn yukis_google(first: &str) -> (u16, String) {
        static NAMES: [(&str, &str); 8] = [
            (
                "addressbook#contacts@group.v.calendar.google.com",
                "Birthdays",
            ),
            (
                "en.usa#holiday@group.v.calendar.google.com",
                "Holidays in United States",
            ),
            // A person's own calendar is named by their address.
            ("friend1@gmail.com", "friend1@gmail.com"),
            ("friend2@gmail.com", "friend2@gmail.com"),
            ("imp1@import.calendar.google.com", "Team"),
            ("imp2@import.calendar.google.com", "Team"),
            ("imp3@import.calendar.google.com", "School"),
            ("imp4@import.calendar.google.com", "District"),
        ];
        let Some(path) = first.strip_prefix("PROPFIND /calendar/dav/") else {
            return (404, String::new());
        };
        match path {
            "yuki%40gmail.com/" => (207, GOOGLE_HOME.to_string()),
            "yuki%40gmail.com/user/" => (207, GOOGLE_PRINCIPAL.to_string()),
            _ => {
                let id = path.strip_suffix("/events/").map(unescape);
                match NAMES.iter().find(|(i, _)| id.as_deref() == Some(*i)) {
                    Some((id, name)) => (207, one_calendar_answer(id, name)),
                    None => (404, String::new()),
                }
            }
        }
    }

    /// Yuki's calendars as [`list_calendars`] gives them from `dav`:
    /// `(id, name, slug, primary, writable)`.
    fn listed(
        home: &Path,
        yuki: &vilago_core::HumanId,
        dav: &str,
        holidays: bool,
    ) -> Vec<(String, String, String, bool, bool)> {
        let (account, password) = credentials(home, yuki).unwrap();
        list_calendars(dav, &account, &password, holidays)
            .unwrap()
            .into_iter()
            .map(|c| (c.id, c.name, c.slug, c.primary, c.writable))
            .collect()
    }

    fn row(
        id: &str,
        name: &str,
        slug: &str,
        primary: bool,
        writable: bool,
    ) -> (String, String, String, bool, bool) {
        (id.into(), name.into(), slug.into(), primary, writable)
    }

    /// **Every calendar Google has for the person is listed** (#1011): the
    /// home's first, as before; then, sorted by id, Birthdays, Holidays, the
    /// people's calendars the principal names (writable) and the ones
    /// subscribed by URL (read-only), each named as Google names it; none
    /// twice. Each was asked for by its own address.
    #[test]
    fn shared_and_subscribed_calendars_are_listed_after_the_accounts_own() {
        let (home, yuki) = set_up("list-principal");
        let (dav, seen) = a_google_routed(yukis_google);
        assert_eq!(
            listed(&home, &yuki, &dav, true),
            [
                row("yuki@gmail.com", "Name 1", "name_1", true, true),
                row(
                    "cal1@group.calendar.google.com",
                    "Name 2",
                    "name_2",
                    false,
                    true
                ),
                row(
                    "cal2@group.calendar.google.com",
                    "Name 3",
                    "name_3",
                    false,
                    true
                ),
                row(
                    "cal3@group.calendar.google.com",
                    "Name 4",
                    "name_4",
                    false,
                    true
                ),
                row(
                    "addressbook#contacts@group.v.calendar.google.com",
                    "Birthdays",
                    "birthdays",
                    false,
                    false
                ),
                row(
                    "en.usa#holiday@group.v.calendar.google.com",
                    "Holidays in United States",
                    "holidays_in_united_states",
                    false,
                    false
                ),
                row(
                    "friend1@gmail.com",
                    "friend1@gmail.com",
                    "friend1_gmail_com",
                    false,
                    true
                ),
                row(
                    "friend2@gmail.com",
                    "friend2@gmail.com",
                    "friend2_gmail_com",
                    false,
                    true
                ),
                row(
                    "imp1@import.calendar.google.com",
                    "Team",
                    "team",
                    false,
                    false
                ),
                row(
                    "imp2@import.calendar.google.com",
                    "Team",
                    "team_2",
                    false,
                    false
                ),
                row(
                    "imp3@import.calendar.google.com",
                    "School",
                    "school",
                    false,
                    false
                ),
                row(
                    "imp4@import.calendar.google.com",
                    "District",
                    "district",
                    false,
                    false
                ),
            ]
        );
        let asked = seen.lock().unwrap().clone();
        assert_eq!(asked[0], "PROPFIND /calendar/dav/yuki%40gmail.com/ depth=1");
        assert_eq!(
            asked[1],
            "PROPFIND /calendar/dav/yuki%40gmail.com/user/ depth=0"
        );
        assert!(asked.contains(
            &"PROPFIND /calendar/dav/en.usa%23holiday%40group.v.calendar.google.com/events/ depth=0".to_string()
        ), "{asked:?}");
        // The home's own are not asked for again.
        assert!(
            !asked.iter().any(|a| a.contains("cal1%40group")),
            "{asked:?}"
        );
        let (account, password) = credentials(&home, &yuki).unwrap();
        let cals = list_calendars(&dav, &account, &password, true).unwrap();
        let holidays = cals
            .iter()
            .find(|c| c.slug == "holidays_in_united_states")
            .unwrap();
        assert_eq!(
            holidays.url,
            format!(
                "{}/calendar/dav/en.usa%23holiday%40group.v.calendar.google.com/events/",
                host_of(&dav)
            )
        );
    }

    /// **Holidays only when asked for; Birthdays always** (#1011).
    #[test]
    fn holidays_are_listed_only_when_asked_and_birthdays_always() {
        let (home, yuki) = set_up("list-holidays");
        let (dav, seen) = a_google_routed(yukis_google);
        let ids: Vec<String> = listed(&home, &yuki, &dav, false)
            .into_iter()
            .map(|r| r.0)
            .collect();
        assert!(
            ids.contains(&"addressbook#contacts@group.v.calendar.google.com".to_string()),
            "{ids:?}"
        );
        assert!(
            !ids.iter().any(|i| i.starts_with("en.usa#holiday")),
            "{ids:?}"
        );
        assert!(!seen.lock().unwrap().iter().any(|a| a.contains("holiday")));
    }

    /// **A calendar Google no longer gives is left out, and the rest listed**
    /// (#1011): unshared since (404), or an answer that is not that calendar.
    #[test]
    fn a_calendar_that_cannot_be_reached_is_left_out_and_the_rest_listed() {
        let (home, yuki) = set_up("list-unreachable");
        let (dav, _) = a_google_routed(|first| {
            if first.contains("imp3@import") || first.contains("imp3%40import") {
                return (404, String::new());
            }
            if first.contains("friend2%40gmail.com/events/") {
                return (207, GOOGLE_HOME.to_string());
            }
            yukis_google(first)
        });
        let ids: Vec<String> = listed(&home, &yuki, &dav, false)
            .into_iter()
            .map(|r| r.0)
            .collect();
        assert_eq!(
            ids,
            [
                "yuki@gmail.com",
                "cal1@group.calendar.google.com",
                "cal2@group.calendar.google.com",
                "cal3@group.calendar.google.com",
                "addressbook#contacts@group.v.calendar.google.com",
                "friend1@gmail.com",
                "imp1@import.calendar.google.com",
                "imp2@import.calendar.google.com",
                "imp4@import.calendar.google.com",
            ]
        );
    }

    /// **A principal that cannot be read leaves the account's own calendars**
    /// (#1011): as before #1011, and not a failed listing.
    #[test]
    fn with_the_principal_unreadable_the_accounts_own_are_still_listed() {
        let (home, yuki) = set_up("list-no-principal");
        let (dav, _) = a_google_routed(|first| {
            if first.ends_with("/user/") {
                (500, String::new())
            } else {
                yukis_google(first)
            }
        });
        let ids: Vec<String> = listed(&home, &yuki, &dav, false)
            .into_iter()
            .map(|r| r.0)
            .collect();
        assert_eq!(
            ids,
            [
                "yuki@gmail.com",
                "cal1@group.calendar.google.com",
                "cal2@group.calendar.google.com",
                "cal3@group.calendar.google.com",
                "addressbook#contacts@group.v.calendar.google.com",
            ]
        );
    }

    /// **A calendar the home lists that a read group names is read-only**
    /// (#1011), and still listed once, where the home put it.
    #[test]
    fn a_home_calendar_in_a_read_group_is_read_only() {
        let (home, yuki) = set_up("list-home-read");
        let (dav, _) = a_google_routed(|first| {
            if first.ends_with("yuki%40gmail.com/user/") {
                return (
                    207,
                    GOOGLE_PRINCIPAL.replace(
                        "cal1@group.calendar.google.com/user/calendar-proxy-write/",
                        "cal1@group.calendar.google.com/user/calendar-proxy-read/",
                    ),
                );
            }
            yukis_google(first)
        });
        let rows = listed(&home, &yuki, &dav, false);
        let cal1: Vec<_> = rows
            .iter()
            .filter(|r| r.0 == "cal1@group.calendar.google.com")
            .collect();
        assert_eq!(
            cal1,
            [&row(
                "cal1@group.calendar.google.com",
                "Name 2",
                "name_2",
                false,
                false
            )]
        );
    }

    /// **Each calendar keeps its folder whatever order Google lists the
    /// groups in** (#1011): a folder holds one calendar's copy, and
    /// vdirsyncer's state for it.
    #[test]
    fn the_folders_are_the_same_whatever_order_google_lists_them_in() {
        let (home, yuki) = set_up("list-order");
        let (dav, _) = a_google_routed(yukis_google);
        let before = listed(&home, &yuki, &dav, true);
        let (dav, _) = a_google_routed(|first| {
            if first.ends_with("yuki%40gmail.com/user/") {
                let lines: Vec<&str> = GOOGLE_PRINCIPAL.lines().collect();
                let groups: Vec<&str> = lines
                    .iter()
                    .copied()
                    .filter(|l| l.contains("calendar-proxy"))
                    .collect();
                let mut back = groups.iter().rev();
                let reversed = lines
                    .iter()
                    .map(|l| {
                        if l.contains("calendar-proxy") {
                            *back.next().unwrap()
                        } else {
                            *l
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                return (207, reversed);
            }
            yukis_google(first)
        });
        assert_eq!(listed(&home, &yuki, &dav, true), before);
    }

    /// **At most `EXTRA_MAX` calendars come from the principal** (#1011):
    /// each is a request on every listing and a pair in every sync. Birthdays
    /// is still added.
    #[test]
    fn no_more_than_extra_max_shared_calendars_are_added() {
        let (home, yuki) = set_up("list-cap");
        let (dav, _) = a_google_routed(|first| {
            if first.ends_with("yuki%40gmail.com/user/") {
                let groups: String = (1..=EXTRA_MAX + 10)
                    .map(|n| format!("<D:href>/calendar/dav/feed{n}@import.calendar.google.com/user/calendar-proxy-read/</D:href>"))
                    .collect();
                return (
                    207,
                    format!(
                        r#"<D:multistatus xmlns:D="DAV:"><D:response><D:href>/calendar/dav/yuki%40gmail.com/user/</D:href><D:propstat><D:prop><D:group-membership>{groups}</D:group-membership></D:prop></D:propstat></D:response></D:multistatus>"#
                    ),
                );
            }
            if let Some(id) = first
                .strip_prefix("PROPFIND /calendar/dav/")
                .and_then(|p| p.strip_suffix("/events/"))
                .map(unescape)
                .filter(|id| id.starts_with("feed"))
            {
                return (207, one_calendar_answer(&id, &id));
            }
            yukis_google(first)
        });
        let ids: Vec<String> = listed(&home, &yuki, &dav, false)
            .into_iter()
            .map(|r| r.0)
            .collect();
        assert_eq!(
            ids.iter().filter(|i| i.starts_with("feed")).count(),
            EXTRA_MAX
        );
        assert!(ids.contains(&"addressbook#contacts@group.v.calendar.google.com".to_string()));
    }

    /// **A sync carries every calendar, Holidays in main's copy alone, and
    /// says which may only be read** (#1011): main's vdirsyncer config has a
    /// read-only pair for each -- Holidays at its escaped address -- and its
    /// khal config names each folder; the other account gets Birthdays but
    /// not the same holidays again, which a read of both would show twice.
    #[test]
    fn a_sync_carries_each_calendar_and_holidays_only_in_mains_copy() {
        let (home, yuki) = two_accounts("sync-principal");
        let (dav, _) =
            a_google_routed(
                |first| match first.strip_prefix("PROPFIND /calendar/dav/") {
                    Some("yuki%40work.x.com/") => (207, GOOGLE_HOME.to_string()),
                    Some("yuki%40work.x.com/user/") => (404, String::new()),
                    _ => yukis_google(first),
                },
            );
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let accounts =
            crate::connections::linked(&home, &yuki, crate::connections::Service::Google);
        let main = accounts.iter().find(|l| l.id == "yuki@gmail.com").unwrap();
        let work = accounts.iter().find(|l| l.id == "yuki@work.x.com").unwrap();

        let said = sync_account(&home, &yuki, main).unwrap();
        assert!(said.contains("Synced 12 calendar(s)"), "{said}");
        assert!(said.contains("Name 1 (name_1),"), "{said}");
        assert!(
            said.contains("friend2@gmail.com (friend2_gmail_com),"),
            "{said}"
        );
        assert!(said.contains("Team (team_2, read-only)"), "{said}");
        assert!(
            said.contains("Holidays in United States (holidays_in_united_states, read-only)"),
            "{said}"
        );
        let (copy, state) = dirs_of(&home, &yuki, "yuki@gmail.com");
        let v = std::fs::read_to_string(state.join(VDIRSYNCER_CONFIG)).unwrap();
        assert!(v.contains(&format!(
            "[storage remote_holidays_in_united_states]\ntype = \"caldav\"\nread_only = true\nurl = \"{}/calendar/dav/en.usa%23holiday%40group.v.calendar.google.com/events/\"",
            host_of(&dav)
        )), "{v}");
        assert_eq!(v.matches("read_only = true").count(), 12, "{v}");
        let k = std::fs::read_to_string(copy.join(KHAL_CONFIG)).unwrap();
        for s in [
            "birthdays",
            "holidays_in_united_states",
            "friend1_gmail_com",
            "team",
            "team_2",
            "school",
            "district",
        ] {
            assert!(k.contains(&format!("[[{s}]]")), "{s}: {k}");
            assert!(copy.join(s).is_dir(), "{s}");
        }
        assert!(k.contains("default_calendar = name_1"), "{k}");

        let said = sync_account(&home, &yuki, work).unwrap();
        assert!(said.contains("Synced 5 calendar(s)"), "{said}");
        assert!(said.contains("Birthdays (birthdays, read-only)"), "{said}");
        assert!(!said.contains("Holidays"), "{said}");
    }

    /// **A write to a calendar the person may only read is refused before
    /// they are asked** (#1011), named by its name, its folder or its id:
    /// Google is not asked for the event, and nothing is written.
    #[test]
    fn a_write_to_a_calendar_only_read_is_refused_before_anyone_is_asked() {
        let (home, yuki) = set_up("write-read-only");
        let (dav, seen) = a_google_routed(yukis_google);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        for named in ["School", "birthdays", "imp3@import.calendar.google.com"] {
            for op in [CalOp::Create, CalOp::Edit, CalOp::Delete] {
                let e = format!(
                    "{:#}",
                    prepare_write(
                        &home,
                        &yuki,
                        CalendarWrite {
                            calendar: named.into(),
                            uid: Some("abc@vilago".into()),
                            ..a_write(op)
                        },
                        None,
                    )
                    .unwrap_err()
                );
                assert!(
                    e.contains("can only read, so nothing can be written to it"),
                    "{named}: {e}"
                );
            }
        }
        let asked = seen.lock().unwrap().clone();
        assert!(
            asked.iter().all(|a| a.starts_with("PROPFIND ")),
            "{asked:?}"
        );
    }

    /// **A write said yes to after its calendar became read-only writes
    /// nothing** (#1011).
    #[test]
    fn a_write_to_a_calendar_now_only_read_writes_nothing() {
        let (home, yuki) = set_up("write-now-read-only");
        let (dav, seen) = a_google_routed(yukis_google);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let w = CalendarWrite {
            calendar: "School".into(),
            uid: Some("abc@vilago".into()),
            title: Some("Lunch".into()),
            start: Some("2026-10-01T15:00:00Z".into()),
            end: Some("2026-10-01T16:00:00Z".into()),
            account: Some("yuki@gmail.com".into()),
            ..a_write(CalOp::Create)
        };
        let e = format!("{:#}", write_event(&home, &yuki, &w).unwrap_err());
        assert!(e.contains("can only read"), "{e}");
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .all(|a| a.starts_with("PROPFIND ")));
    }

    /// **A calendar shared with the person to change is still one they can
    /// write to** (#1011): it is asked about.
    #[test]
    fn a_write_to_a_shared_calendar_the_person_may_change_is_asked() {
        let (home, yuki) = set_up("write-shared");
        let (dav, _) = a_google_routed(yukis_google);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let w = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: "friend2@gmail.com".into(),
                ..a_write(CalOp::Create)
            },
            None,
        )
        .unwrap();
        assert_eq!(w.calendar, "friend2@gmail.com");
    }

    /// A stand-in vdirsyncer whose `sync` fails as vdirsyncer does on a
    /// storage emptied since the last sync -- when Birthdays is among the
    /// pairs it syncs, named or, with none named, all -- and otherwise does
    /// what [`a_vdirsyncer`]'s does, logging to main's copy.
    fn a_vdirsyncer_emptied(home: &Path) -> (PathBuf, PathBuf) {
        let (bin, log) = a_vdirsyncer(home, false);
        let body = r#"#!/bin/sh
conf="$4"
dir=$(grep -m1 '^path = ' "$conf" | sed 's/^path = "//; s/"$//')
log="$(dirname "$dir")/.vdirsyncer.log"
echo "$@" >> "$log"
step="$5"; shift 5
names=""
for a in "$@"; do case "$a" in --*) ;; *) names="$names $a";; esac; done
if [ "$step" = sync ]; then
  case " $names " in
    "  "|*" cal_birthdays "*)
      echo 'error: Storage "remote_birthdays" was completely emptied.' >&2; exit 1;;
  esac
  mktemp > /dev/null
  echo 'BEGIN:VCALENDAR' > "$dir/an-event.ics"
fi
"#;
        vilago_core::test_support::write_script(&bin, body).unwrap();
        (bin, log)
    }

    /// **A shared or subscribed calendar failing to sync does not fail the
    /// account's** (#1011 review I-1): the account's own calendars sync as
    /// before, on their own; the added ones sync apart, with
    /// `--force-delete` -- a feed emptied since the last sync is what
    /// vdirsyncer otherwise stops on, every sync, until it has events again,
    /// and nothing reaches Google from a read-only pair. Their failure is
    /// said, and the sync, and its time, stand.
    #[test]
    fn a_shared_calendar_failing_to_sync_does_not_fail_the_accounts() {
        let (home, yuki) = set_up("sync-added-fails");
        let (dav, _) = a_google_routed(yukis_google);
        let (bin, log) = a_vdirsyncer_emptied(&home);
        reach_calendars_at(&home, &dav, &bin);
        let before = vilago_core::now();
        let said = sync(&home, &yuki).unwrap();
        assert!(said.contains("Synced 12 calendar(s)"), "{said}");
        assert!(said.contains("could not all be synced this time"), "{said}");
        assert!(said.contains("completely emptied"), "{said}");
        let at: u64 = std::fs::read_to_string(state_dir(&home, &yuki).join(SYNCED_AT))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(at >= before, "{at}");
        let v = state_dir(&home, &yuki).join(VDIRSYNCER_CONFIG);
        let own = "cal_name_1 cal_name_2 cal_name_3 cal_name_4";
        let added = "cal_birthdays cal_holidays_in_united_states cal_friend1_gmail_com \
                     cal_friend2_gmail_com cal_team cal_team_2 cal_school cal_district";
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            format!(
                "-v WARNING -c {v} discover {own}\n-v WARNING -c {v} sync {own}\n\
                 -v WARNING -c {v} discover {added}\n-v WARNING -c {v} sync --force-delete {added}\n",
                v = v.display()
            )
        );
    }

    /// **A calendar only another account has is refused, naming that
    /// account** (#985): Studio is yuki@work.x.com's, so a write to it in
    /// yuki@gmail.com is not asked about.
    #[test]
    fn a_calendar_only_another_account_has_is_refused_naming_it() {
        let (home, yuki) = two_accounts("prepare-theirs");
        let dav = a_google_by_account(|first| {
            if first.contains("yuki%40work.x.com") {
                GOOGLE_HOME.replace("Name 1", "Studio")
            } else {
                GOOGLE_HOME.to_string()
            }
        });
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let studio = || CalendarWrite {
            calendar: "studio".into(),
            ..a_write(CalOp::Create)
        };
        let e = format!(
            "{:#}",
            prepare_write(&home, &yuki, studio(), None).unwrap_err()
        );
        assert!(
            e.contains("studio is in yuki@work.x.com, not yuki@gmail.com; name that account"),
            "{e}"
        );
        let w = prepare_write(&home, &yuki, studio(), Some("yuki@work.x.com")).unwrap();
        assert_eq!(w.calendar, "Studio");
        let e = format!(
            "{:#}",
            prepare_write(
                &home,
                &yuki,
                CalendarWrite {
                    calendar: "Nowhere".into(),
                    ..a_write(CalOp::Create)
                },
                None
            )
            .unwrap_err()
        );
        assert!(e.contains("no calendar called \"Nowhere\""), "{e}");
    }

    /// **A calendar folder swapped for a link into another person's is not
    /// written through** (`deploy`, reviewing #456): the link is taken away
    /// and a real folder made in its place (#1000), as for the account's own
    /// folder; the sync goes on into that, and Sam's calendar is untouched.
    /// Before #1000 the link was kept and vdirsyncer's sandbox refused it.
    #[test]
    fn a_folder_linked_into_another_persons_calendar_is_not_written() {
        let (home, yuki) = set_up("link");
        let (dav, _) = a_google(GOOGLE_HOME);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let sams = vilago_core::home::capabilities_calendar_dir(&home, "sam").join("name_1");
        std::fs::create_dir_all(&sams).unwrap();
        let yukis = copy_dir(&home, &yuki);
        std::fs::create_dir_all(&yukis).unwrap();
        std::os::unix::fs::symlink(&sams, yukis.join("name_1")).unwrap();

        sync(&home, &yuki).unwrap();
        assert!(
            std::fs::read_dir(&sams).unwrap().next().is_none(),
            "vdirsyncer wrote into Sam's calendar"
        );
        let m = std::fs::symlink_metadata(yukis.join("name_1")).unwrap();
        assert!(
            m.is_dir() && !m.file_type().is_symlink(),
            "the link was kept"
        );
    }

    #[test]
    fn a_sync_without_gmail_set_up_says_to_set_it_up_and_asks_nobody() {
        let home = vilago_core::test_support::scratch("calendar-unset");
        let (dav, seen) = a_google(GOOGLE_HOME);
        let (bin, log) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let e = format!(
            "{:#}",
            sync(&home, &vilago_core::HumanId("yuki".into())).unwrap_err()
        );
        assert!(e.contains("not set up") && e.contains("set_up"), "{e}");
        assert!(seen.lock().unwrap().is_empty());
        assert!(!log.exists(), "vdirsyncer ran");
    }

    #[test]
    fn a_vdirsyncer_that_fails_is_reported_with_what_it_said() {
        let (home, yuki) = set_up("fail");
        let (dav, _) = a_google(GOOGLE_HOME);
        let (bin, log) = a_vdirsyncer(&home, true);
        reach_calendars_at(&home, &dav, &bin);
        let e = format!("{:#}", sync(&home, &yuki).unwrap_err());
        assert!(e.contains("vdirsyncer discover failed"), "{e}");
        assert!(e.contains("401 Unauthorized"), "{e}");
        assert!(
            !state_dir(&home, &yuki).join(SYNCED_AT).exists(),
            "a failed sync said when it synced"
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().lines().count(),
            1,
            "sync ran after a failed discover"
        );
    }

    // ---- Reading it (#853) ---------------------------------------------------

    /// A stand-in khal: says its arguments and where its temporary files go,
    /// writes its cache into the calendar directory as khal does, and tries
    /// to write OUTSIDE it, which the sandbox must refuse.
    fn a_khal(home: &Path) -> PathBuf {
        let bin = home.join("tools").join("bin").join("khal");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        let outside = home.join("khal-was-here");
        let body = format!(
            "#!/bin/sh\necho \"args: $*\"\necho \"tmp: $TMPDIR\"\n: > \"$TMPDIR/.khal.db\"\nif touch {o} 2>/dev/null; then echo 'escaped'; fi\n",
            o = outside.display()
        );
        vilago_core::test_support::write_script(&bin, &body).unwrap();
        bin
    }

    /// As a sync leaves it: the stamp, and the calendar directory.
    fn synced_at(home: &Path, yuki: &vilago_core::HumanId, at: i64) {
        std::fs::create_dir_all(copy_dir(home, yuki)).unwrap();
        std::fs::write(state_dir(home, yuki).join(SYNCED_AT), at.to_string()).unwrap();
    }

    /// **Not set up is said as such** (#989 minors): after a disconnect
    /// there is no copy, and "not synced yet" would promise one.
    #[test]
    fn a_calendar_not_set_up_says_so() {
        let home = vilago_core::test_support::scratch("calendar-not-set-up");
        let yuki = vilago_core::HumanId("yuki".into());
        let said = read(&home, &yuki, "today", 1).unwrap();
        assert!(said.contains("isn't set up"), "{said}");
        assert!(!said.contains("synced"), "{said}");
    }

    /// **Never synced, it says so and runs nothing** (#853).
    #[test]
    fn a_calendar_never_synced_says_so() {
        let (home, yuki) = set_up("read-unsynced");
        let khal = a_khal(&home);
        read_calendars_with(&home, &khal);
        let said = read(&home, &yuki, "today", 1).unwrap();
        assert!(said.contains("hasn't been synced yet"), "{said}");
        assert!(
            !copy_dir(&home, &yuki).join(".khal.db").exists(),
            "khal ran"
        );
    }

    /// **khal reads under the real sandbox** (#853): its own config, the day
    /// and the span it was asked for, temporary files in the calendar
    /// directory -- and a write outside that directory is refused. "As of"
    /// is the recorded sync, not anything khal or an agent wrote since.
    #[test]
    fn the_calendar_is_read_confined_and_as_of_the_last_sync() {
        let (home, yuki) = set_up("read");
        let khal = a_khal(&home);
        read_calendars_with(&home, &khal);
        let dir = copy_dir(&home, &yuki);
        std::fs::create_dir_all(dir.join("name_1")).unwrap();
        // 2026-10-05 09:40 UTC.
        synced_at(&home, &yuki, 1_791_193_200);
        // What an agent or khal itself writes into the calendar directory
        // later moves nothing.
        std::fs::write(dir.join("name_1").join("touched.ics"), "BEGIN:VCALENDAR").unwrap();

        let said = read(&home, &yuki, "2026-10-07", 3).unwrap();
        let want_as_of = chrono::DateTime::from_timestamp(1_791_193_200, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%a %-d %b %H:%M")
            .to_string();
        assert!(said.starts_with(&format!("As of {want_as_of}:")), "{said}");
        assert!(
            said.contains(&format!(
                "args: -c {} list --format {EVENT_FORMAT} 2026-10-07 3d",
                dir.join(KHAL_CONFIG).display()
            )),
            "{said}"
        );
        assert!(said.contains(&format!("tmp: {}", dir.display())), "{said}");
        assert!(
            dir.join(".khal.db").is_file(),
            "khal's cache is not in the calendar directory"
        );
        assert!(
            !said.contains("escaped"),
            "khal wrote outside the calendar directory: {said}"
        );
        assert!(!home.join("khal-was-here").exists());

        // A second read is as of the same sync.
        assert!(read(&home, &yuki, "today", 1)
            .unwrap()
            .starts_with(&format!("As of {want_as_of}:")));
    }

    /// **A read going to a group gives free and busy only** (#1852): khal
    /// is asked for each event's time and nothing else, a cancelled one is
    /// left out, and the answer says why; a full read has it all.
    #[test]
    fn a_busy_read_has_times_and_nothing_of_what() {
        let (home, yuki) = set_up("read-busy");
        let bin = home.join("tools").join("bin").join("khal");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        // As khal 0.14 fills each format in: a day's heading, then its events.
        let body = format!(
            "#!/bin/sh\necho \"Friday, 2026-11-27\"\ncase \"$*\" in\n*'{BUSY_FORMAT}'*)\n\
             echo '%busy%10:00-11:00'\necho '%busy%CANCELLED 12:00-13:00'\necho '%busy%'\n;;\n\
             *)\necho '10:00-11:00 Divorce lawyer (personal) :: Bring the papers, 4 Elm St'\n\
             echo 'CANCELLED 12:00-13:00 Clinic (family)'\necho ' Studio day (work)'\n;;\nesac\n\
             echo \"args: $*\" >&2\n"
        );
        vilago_core::test_support::write_script(&bin, &body).unwrap();
        read_calendars_with(&home, &bin);
        synced_at(&home, &yuki, 1_791_193_200);
        let busy = read_named_busy(&home, &yuki, "2026-11-27", 1, None).unwrap();
        for what in [
            "Divorce", "lawyer", "papers", "Elm", "personal", "Clinic", "Studio", "work",
        ] {
            assert!(!busy.contains(what), "{what} in a group's read: {busy}");
        }
        assert!(busy.contains("Friday, 2026-11-27"), "{busy}");
        assert!(
            busy.contains("\n10:00-11:00: busy\nall day: busy\n"),
            "{busy}"
        );
        assert!(
            !busy.contains("12:00"),
            "a cancelled event isn't busy: {busy}"
        );
        assert!(busy.ends_with(BUSY_ONLY), "{busy}");
        assert!(!BUSY_FORMAT.contains("{title}") && !BUSY_FORMAT.contains("{description}"));
        let full = read_named(&home, &yuki, "2026-11-27", 1, None).unwrap();
        for what in [
            "Divorce lawyer (personal) :: Bring the papers, 4 Elm St",
            "Studio day",
        ] {
            assert!(
                full.contains(what),
                "{what} in its person's own read: {full}"
            );
        }
        assert!(!full.contains("busy"), "{full}");
    }

    /// **A calendar synced before `calendar-synced-at` existed is read** (j3
    /// on #856): `khal.conf` is there -- only a sync writes it -- so the copy
    /// is good, as of an earlier sync whose time was not recorded.
    #[test]
    fn a_calendar_synced_before_the_stamp_is_still_read() {
        let (home, yuki) = set_up("read-unstamped");
        let khal = a_khal(&home);
        read_calendars_with(&home, &khal);
        let dir = copy_dir(&home, &yuki);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(KHAL_CONFIG), "[calendars]\n").unwrap();
        let said = read(&home, &yuki, "today", 1).unwrap();
        assert!(
            said.starts_with("As of an earlier sync (its time wasn't recorded):"),
            "{said}"
        );
        assert!(said.contains("args: -c"), "khal did not run: {said}");
    }

    /// **"today" is the person's day** (#825, j3 on #856). Yuki said he is in
    /// Los Angeles: khal runs with `TZ=America/Los_Angeles`, and "As of" is
    /// his clock (09:40 UTC is 02:40 there). Sam said nothing: khal gets the
    /// host's `TZ`, as before, and "As of" is the host's clock.
    #[test]
    fn today_is_the_persons_day_where_they_said_their_zone() {
        let (home, yuki) = set_up("read-zone");
        let sam = vilago_core::HumanId("sam".into());
        let bin = home.join("tools").join("bin").join("khal");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        vilago_core::test_support::write_script(&bin, "#!/bin/sh\necho \"tz: [$TZ]\"\n").unwrap();
        read_calendars_with(&home, &bin);
        // Sam set up too: a calendar synced is one set up (#989 minors).
        crate::connections::link_google(&home, &sam, "sam@gmail.com", "abcdefghijklmnop").unwrap();
        // 2026-10-05 09:40 UTC, for both.
        synced_at(&home, &yuki, 1_791_193_200);
        synced_at(&home, &sam, 1_791_193_200);
        vilago_core::Zones::open(&home)
            .set(&yuki, "America/Los_Angeles", 1)
            .unwrap();

        let said = read(&home, &yuki, "today", 1).unwrap();
        assert!(said.starts_with("As of Mon 5 Oct 02:40:"), "{said}");
        assert!(said.contains("tz: [America/Los_Angeles]"), "{said}");

        let said = read(&home, &sam, "today", 1).unwrap();
        let host = chrono::DateTime::from_timestamp(1_791_193_200, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format(AS_OF)
            .to_string();
        assert!(said.starts_with(&format!("As of {host}:")), "{said}");
        let host_tz = std::env::var("TZ").unwrap_or_default();
        assert!(said.contains(&format!("tz: [{host_tz}]")), "{said}");
    }

    /// **khal has no network** (#853, j3 on #856): a stand-in that connects
    /// to a listener this test opens is refused under `read`'s sandbox. The
    /// same connect unconfined succeeds -- the positive control.
    #[test]
    fn khal_reads_with_no_network() {
        let (home, yuki) = set_up("read-offline");
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let bin = home.join("tools").join("bin").join("khal");
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        vilago_core::test_support::write_script(
            &bin,
            &format!(
                "#!/bin/sh\nif /usr/bin/python3 -c 'import socket; socket.create_connection((\"127.0.0.1\", {port}), 2)' 2>/dev/null; then echo connected; else echo refused; fi\n"
            ),
        )
        .unwrap();
        let unconfined = std::process::Command::new(&bin).output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&unconfined.stdout).trim(),
            "connected",
            "the instrument cannot see a connect"
        );
        read_calendars_with(&home, &bin);
        synced_at(&home, &yuki, 1_791_193_200);
        let said = read(&home, &yuki, "today", 1).unwrap();
        assert!(
            said.ends_with("refused"),
            "khal reached the network: {said}"
        );
    }

    /// Not a day, and nothing is run.
    #[test]
    fn a_read_from_something_not_a_day_is_refused() {
        let (home, yuki) = set_up("read-baddate");
        let khal = a_khal(&home);
        read_calendars_with(&home, &khal);
        synced_at(&home, &yuki, 1_791_193_200);
        let e = format!("{:#}", read(&home, &yuki, "next tuesday", 1).unwrap_err());
        assert!(e.contains("not a day"), "{e}");
    }

    /// **The real khal, under the real sandbox, with no network** (#853):
    /// one event in a synced folder comes back. **Ignored, not passed**, where
    /// nobody asked for it (j3 on #856): a skip that reads `ok` is a negative
    /// with no positive control. This is the test that proves the sandbox
    /// works for khal itself, so a gate shows it `ignored` until it is run
    /// with `--ignored` and `VILAGO_TEST_KHAL`, and then it must find one.
    #[test]
    #[ignore = "needs VILAGO_TEST_KHAL, a khal to run"]
    fn the_real_khal_reads_an_event_confined() {
        let khal = std::env::var_os("VILAGO_TEST_KHAL")
            .map(PathBuf::from)
            .filter(|k| k.is_file())
            .expect("VILAGO_TEST_KHAL names no khal");
        let (home, yuki) = set_up("read-real");
        read_calendars_with(&home, &khal);
        let dir = copy_dir(&home, &yuki);
        let cal = Calendar {
            id: "yuki@gmail.com".into(),
            name: "Yuki".into(),
            url: String::new(),
            slug: "yuki".into(),
            primary: true,
            writable: true,
            added: false,
        };
        std::fs::create_dir_all(dir.join("yuki")).unwrap();
        std::fs::write(dir.join(KHAL_CONFIG), khal_config(&[cal], &dir)).unwrap();
        let today = chrono::Local::now().format("%Y%m%d").to_string();
        std::fs::write(
            dir.join("yuki").join("lunch.ics"),
            format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//t//EN\r\nBEGIN:VEVENT\r\nUID:lunch@t\r\nDTSTAMP:{today}T000000Z\r\nDTSTART:{today}T120000\r\nDTEND:{today}T130000\r\nSUMMARY:Lunch with Sam\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"),
        )
        .unwrap();
        synced_at(&home, &yuki, vilago_core::now() as i64);
        let said = read(&home, &yuki, "today", 1).unwrap();
        assert!(said.contains("Lunch with Sam"), "{said}");
    }

    /// **One sync per account at a time** (#853, #985): the call's start
    /// skips while one runs; a sync that must follow something waits for it
    /// and then runs; another person's is not held up.
    #[test]
    fn a_running_sync_is_waited_for_or_skipped_and_holds_up_nobody_else() {
        let (home, yuki) = set_up("one-sync");
        let sam = vilago_core::HumanId("sam".into());
        let lock = sync_lock(
            &home,
            &yuki,
            &crate::connections::find(
                &home,
                &yuki,
                crate::connections::Service::Google,
                "yuki@gmail.com",
            )
            .unwrap()
            .dir,
        );
        let held = lock.lock().unwrap();

        assert!(
            matches!(
                sync_each_unless_running(&home, &yuki).as_slice(),
                [(_, None)]
            ),
            "the call's sync ran under another"
        );
        // Sam's own is not held: he has no Gmail, so nothing is synced.
        assert!(sync_each_unless_running(&home, &sam).is_empty());

        let (h, j) = (home.clone(), yuki.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sync(&h, &j);
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "a sync that must follow did not wait for the running one"
        );
        drop(held);
        assert!(
            rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok(),
            "it did not run once the other finished"
        );
    }

    // ---- Writing an event (#447) -------------------------------------------

    use vilago_core::actions::{CalOp, CalendarWrite, Existing};

    /// An event as Google might hold it: a series' main entry, its alarm, and
    /// a changed occurrence of it. **Constructed from RFC 5545 and Google's
    /// usual fields, not captured**; the live create-and-delete is what
    /// measures Google's own answers.
    const BOARD: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Google Inc//Google Calendar 70.9054//EN\r\nBEGIN:VEVENT\r\nDTSTART;TZID=Europe/Paris:20261002T090000\r\nDTEND;TZID=Europe/Paris:20261002T100000\r\nRRULE:FREQ=WEEKLY\r\nDTSTAMP:20260927T000000Z\r\nUID:evt9@google.com\r\nSEQUENCE:2\r\nSUMMARY:Board meeting\\, Q4\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:This is an event reminder\r\nTRIGGER:-P0DT0H10M0S\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART;TZID=Europe/Paris:20261009T110000\r\nDTEND;TZID=Europe/Paris:20261009T120000\r\nRECURRENCE-ID;TZID=Europe/Paris:20261009T090000\r\nUID:evt9@google.com\r\nSUMMARY:Board meeting (late)\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    /// A `REPORT` answer holding `ics` as `calendar-data`, escaped as XML --
    /// line ends as `&#13;`, as planner saw Google escape `<`.
    fn report_for(href: &str, etag: &str, ics: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><D:multistatus xmlns:D="DAV:" xmlns:caldav="urn:ietf:params:xml:ns:caldav"><D:response><D:href>{href}</D:href><D:propstat><D:prop><D:getetag>{}</D:getetag><caldav:calendar-data>{}</caldav:calendar-data></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>"#,
            xml_escape(etag),
            xml_escape(ics).replace('\r', "&#13;")
        )
    }

    /// Where Google holds `evt9@google.com`: at its UID, escaped (the shape
    /// MEASURED on Yuki's calendar).
    const EVT9: &str = "/calendar/dav/yuki%40gmail.com/events/evt9%40google.com.ics";

    /// One request the writable stand-in saw.
    #[derive(Debug, Clone)]
    struct Req {
        first: String,
        /// Its `Authorization`: which account's password it carried (#985).
        auth: String,
        if_match: String,
        if_none_match: String,
        body: String,
    }

    /// **A stand-in for Google that answers by method**: `PROPFIND` with
    /// [`GOOGLE_HOME`], `REPORT` with `report`, `PUT` and `DELETE` with
    /// `write_status`. Each request under `/calendar/dav` is recorded; any
    /// other path gets a 404 and is not (#439).
    fn a_writable_google(
        report: String,
        write_status: &'static str,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<Req>>>) {
        use std::io::{BufRead as _, Read as _, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dav = format!("http://{}/calendar/dav", l.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let mut req = Req {
                    first: String::new(),
                    auth: String::new(),
                    if_match: String::new(),
                    if_none_match: String::new(),
                    body: String::new(),
                };
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    let t = line.trim_end().to_string();
                    if t.is_empty() {
                        break;
                    }
                    let lower = t.to_ascii_lowercase();
                    if req.first.is_empty() {
                        req.first = t.split(" HTTP/").next().unwrap_or("").to_string();
                    } else if let Some(v) = lower.strip_prefix("content-length: ") {
                        len = v.parse().unwrap_or(0);
                    } else if lower.starts_with("authorization: ") {
                        req.auth = t["authorization: ".len()..].to_string();
                    } else if lower.starts_with("if-match: ") {
                        req.if_match = t["if-match: ".len()..].to_string();
                    } else if lower.starts_with("if-none-match: ") {
                        req.if_none_match = t["if-none-match: ".len()..].to_string();
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                req.body = String::from_utf8_lossy(&body).into_owned();
                if !req.first.contains(" /calendar/dav/") {
                    let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                    continue;
                }
                let (status, answer): (&str, &str) = if req.first.starts_with("PROPFIND ") {
                    ("207 Multi-Status", GOOGLE_HOME)
                } else if req.first.starts_with("REPORT ") {
                    ("207 Multi-Status", report.as_str())
                } else {
                    (write_status, "")
                };
                s2.lock().unwrap().push(req);
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        (dav, seen)
    }

    fn writes(seen: &std::sync::Mutex<Vec<Req>>) -> Vec<Req> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|r| r.first.starts_with("PUT ") || r.first.starts_with("DELETE "))
            .cloned()
            .collect()
    }

    /// **A new event is one VEVENT, its text escaped and its lines folded**:
    /// a `;`, `,` or line break in a title or note stays inside its property,
    /// so what the person approved cannot write a property of its own; times
    /// are UTC; no line is wider than 75 octets, and none splits a character.
    #[test]
    fn a_new_event_is_one_vevent_with_its_text_escaped_and_its_lines_folded() {
        let w = CalendarWrite {
            uid: Some("abc@vilago".into()),
            title: Some("Lunch; with Sam, maybe".into()),
            start: Some("2026-10-01T08:00:00-07:00".into()),
            end: Some("2026-10-01T09:00:00-07:00".into()),
            location: Some("Café".repeat(30)),
            description: Some("bring the forms\nEND:VEVENT".into()),
            ..a_write(CalOp::Create)
        };
        let ics = new_event_ics(&w, "abc@vilago", "20260928T120000Z").unwrap();
        assert!(ics.ends_with("END:VCALENDAR\r\n"), "{ics:?}");
        for physical in ics.split("\r\n") {
            assert!(
                physical.len() <= ICS_LINE_OCTETS,
                "{} octets: {physical:?}",
                physical.len()
            );
        }
        let lines = unfold(&ics);
        for want in [
            "UID:abc@vilago",
            "DTSTAMP:20260928T120000Z",
            "DTSTART:20261001T150000Z",
            "DTEND:20261001T160000Z",
            "SUMMARY:Lunch\\; with Sam\\, maybe",
            "DESCRIPTION:bring the forms\\nEND:VEVENT",
            "SEQUENCE:0",
        ] {
            assert!(
                lines.iter().any(|l| l == want),
                "{want:?} not in {lines:#?}"
            );
        }
        assert!(lines
            .iter()
            .any(|l| l == &format!("LOCATION:{}", "Café".repeat(30))));
        assert_eq!(
            lines.iter().filter(|l| l.as_str() == "END:VEVENT").count(),
            1
        );
    }

    /// **An edit changes the series' main entry and nothing else**: a changed
    /// occurrence keeps its own title, the alarm keeps its own DESCRIPTION, the
    /// repeat rule stays; a new end drops a DURATION; SEQUENCE goes up by one.
    #[test]
    fn an_edit_changes_only_the_main_entry() {
        let with_duration = BOARD.replacen(
            "DTEND;TZID=Europe/Paris:20261002T100000\r\n",
            "DURATION:PT1H\r\n",
            1,
        );
        let w = CalendarWrite {
            uid: Some("evt9@google.com".into()),
            title: Some("Board meeting (moved)".into()),
            start: Some("2026-10-02T10:00:00Z".into()),
            end: Some("2026-10-02T11:00:00Z".into()),
            description: Some("room 4".into()),
            ..a_write(CalOp::Edit)
        };
        let out = unfold(&edited_ics(&with_duration, &w, "20260928T120000Z").unwrap());
        let (b, e) = main_event(&out).unwrap();
        let main: Vec<&String> = out[b..e].iter().collect();
        let has = |l: &str| main.iter().any(|x| x.as_str() == l);
        assert!(has("SUMMARY:Board meeting (moved)"), "{main:#?}");
        assert!(has("DTSTART:20261002T100000Z") && has("DTEND:20261002T110000Z"));
        assert!(has("SEQUENCE:3") && has("DTSTAMP:20260928T120000Z"));
        assert!(has("DESCRIPTION:room 4") && has("RRULE:FREQ=WEEKLY"));
        assert!(!main.iter().any(|l| l.starts_with("DURATION")), "{main:#?}");
        assert_eq!(main.iter().filter(|l| l.starts_with("DTSTART")).count(), 1);
        assert!(
            has("DESCRIPTION:This is an event reminder"),
            "the alarm's was dropped"
        );
        assert!(
            out.iter().any(|l| l == "SUMMARY:Board meeting (late)"),
            "the changed occurrence was touched"
        );

        let only_an_occurrence = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:x\r\nRECURRENCE-ID:20261009T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert!(
            format!("{:#}", edited_ics(only_an_occurrence, &w, "s").unwrap_err())
                .contains("no main entry")
        );
    }

    #[test]
    fn xml_text_is_made_plain() {
        assert_eq!(
            xml_unescape("&lt;a&gt; &amp;amp; &#13;&#x41;&quot;&apos;"),
            "<a> &amp; \rA\"'"
        );
        assert_eq!(
            xml_unescape(" <![CDATA[BEGIN:VCALENDAR <x>]]> "),
            "BEGIN:VCALENDAR <x>"
        );
        assert_eq!(
            xml_unescape("&nbsp; &"),
            "&nbsp; &",
            "unknown entities are left"
        );
    }

    /// Found whatever its prefix and attributes, and never inside a longer
    /// name: `prop` is not `propstat`; one closed in its own tag is empty.
    #[test]
    fn an_element_is_found_whatever_its_prefix_and_attributes() {
        assert_eq!(
            first(
                r#"<C:calendar-data xmlns:C="urn:x">DATA</C:calendar-data>"#,
                "calendar-data"
            ),
            Some("DATA")
        );
        assert_eq!(
            first("<d:propstat><d:prop>X</d:prop></d:propstat>", "prop"),
            Some("X")
        );
        assert_eq!(first("<d:getetag/>", "getetag"), Some(""));
    }

    #[test]
    fn a_start_is_shown_in_words() {
        let shown = |dtstart: &str| {
            shown_start(&unfold(&format!(
                "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\n{dtstart}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
            )))
        };
        assert_eq!(shown("DTSTART:20261002T090000Z"), "2026-10-02 09:00 UTC");
        assert_eq!(
            shown("DTSTART;TZID=Europe/Paris:20261002T090000"),
            "2026-10-02 09:00 (Europe/Paris)"
        );
        assert_eq!(shown("DTSTART;VALUE=DATE:20261002"), "2026-10-02");
        assert_eq!(shown("DTSTART:20261002T090000"), "2026-10-02 09:00");
        // Sixteen bytes, not all ASCII: shown as it is, not sliced mid-character.
        assert_eq!(shown("DTSTART:2026100é090000"), "2026100é090000");
    }

    /// **The question is worth asking before anyone is asked**: the harness
    /// finds the calendar by its name -- whatever the case -- and the event on
    /// Google itself, and records what it is now and its etag, so the question
    /// says "Board meeting, Q4" and not a UID.
    #[test]
    fn a_write_is_looked_up_on_google_before_anyone_is_asked() {
        let (home, yuki) = set_up("prepare");
        let (dav, seen) = a_writable_google(report_for(EVT9, "\"63\"", BOARD), "204 No Content");
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);

        let w = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: "name 1".into(),
                uid: Some("evt9@google.com".into()),
                ..a_write(CalOp::Delete)
            },
            None,
        )
        .unwrap();
        assert_eq!(w.calendar, "Name 1");
        assert_eq!(
            w.was,
            Some(Existing {
                title: "Board meeting, Q4".into(),
                start: "2026-10-02 09:00 (Europe/Paris)".into(),
                etag: "\"63\"".into(),
            })
        );
        let asked = seen.lock().unwrap().clone();
        assert!(asked[0]
            .first
            .starts_with("PROPFIND /calendar/dav/yuki%40gmail.com/"));
        let report = asked
            .iter()
            .find(|r| r.first.starts_with("REPORT "))
            .unwrap();
        assert_eq!(
            report.first,
            "REPORT /calendar/dav/yuki%40gmail.com/events/"
        );
        assert!(
            report.body.contains("calendar-multiget")
                && report.body.contains(&format!("<d:href>{EVT9}</d:href>")),
            "{}",
            report.body
        );
        assert!(writes(&seen).is_empty(), "a lookup wrote");

        for (w, want) in [
            (
                CalendarWrite {
                    calendar: "Work".into(),
                    ..a_write(CalOp::Delete)
                },
                "no calendar called \"Work\"; the calendars are: Name 1, Name 2",
            ),
            (
                CalendarWrite {
                    uid: Some("someone-else@google.com".into()),
                    ..a_write(CalOp::Delete)
                },
                "no event \"someone-else@google.com\"",
            ),
        ] {
            let e = format!("{:#}", prepare_write(&home, &yuki, w, None).unwrap_err());
            assert!(e.contains(want), "{want:?} not in {e}");
        }
        let unset = vilago_core::test_support::scratch("calendar-prepare-unset");
        reach_calendars_at(&unset, &dav, &bin);
        let before = seen.lock().unwrap().len();
        let e = format!(
            "{:#}",
            prepare_write(&unset, &yuki, a_write(CalOp::Delete), None).unwrap_err()
        );
        assert!(e.contains("not set up"), "{e}");
        assert_eq!(seen.lock().unwrap().len(), before, "Google was asked");
    }

    /// **A write goes to the account it was asked for** (#985): the one
    /// pinned when the person was asked, with that account's password -- not
    /// whichever is main when it is carried out. One no longer linked writes
    /// nothing.
    #[test]
    fn a_write_pinned_to_an_account_uses_its_credentials() {
        let (home, yuki) = set_up("pinned");
        crate::connections::link_google(&home, &yuki, "yuki@work.x.com", "qrstuvwxyzabcdef")
            .unwrap();
        let (dav, seen) = a_writable_google(String::new(), "201 Created");
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let w = CalendarWrite {
            uid: Some("abc@vilago".into()),
            title: Some("Lunch".into()),
            start: Some("2026-10-01T15:00:00Z".into()),
            end: Some("2026-10-01T16:00:00Z".into()),
            account: Some("yuki@work.x.com".into()),
            ..a_write(CalOp::Create)
        };
        write_event(&home, &yuki, &w).unwrap();
        let asked = seen.lock().unwrap().clone();
        assert!(
            asked[0]
                .first
                .starts_with("PROPFIND /calendar/dav/yuki%40work.x.com/"),
            "{asked:?}"
        );
        // "yuki@work.x.com:qrstuvwxyzabcdef", base64.
        assert!(
            asked
                .iter()
                .all(|r| r.auth == "Basic eXVraUB3b3JrLnguY29tOnFyc3R1dnd4eXphYmNkZWY="),
            "{asked:?}"
        );
        assert_eq!(writes(&seen).len(), 1);

        let gone = CalendarWrite {
            account: Some("gone@x.com".into()),
            ..w.clone()
        };
        let before = seen.lock().unwrap().len();
        let e = format!("{:#}", write_event(&home, &yuki, &gone).unwrap_err());
        assert!(e.contains("gone@x.com isn't linked any more"), "{e}");
        assert_eq!(seen.lock().unwrap().len(), before, "Google was asked");
    }

    /// **The person is asked about a write to one account** (#985): main
    /// today, pinned into the request, so a change of main before the yes
    /// does not move it.
    #[test]
    fn prepare_write_pins_main() {
        let (home, yuki) = set_up("prepare-pins");
        crate::connections::link_google(&home, &yuki, "yuki@work.x.com", "qrstuvwxyzabcdef")
            .unwrap();
        let (dav, seen) = a_writable_google(String::new(), "204 No Content");
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let w = prepare_write(&home, &yuki, a_write(CalOp::Create), None).unwrap();
        assert_eq!(w.account.as_deref(), Some("yuki@gmail.com"));
        crate::connections::set_main(
            &home,
            &yuki,
            crate::connections::Service::Google,
            "yuki@work.x.com",
        )
        .unwrap();
        let before = seen.lock().unwrap().len();
        let w = prepare_write(&home, &yuki, a_write(CalOp::Create), None).unwrap();
        assert_eq!(w.account.as_deref(), Some("yuki@work.x.com"));
        let first = seen.lock().unwrap()[before].clone();
        assert!(
            first
                .first
                .starts_with("PROPFIND /calendar/dav/yuki%40work.x.com/"),
            "{first:?}"
        );
    }

    /// **A create PUTs one new event, only where nothing is**, then syncs so
    /// the copy the agents read has it; a 412 is this same write having landed
    /// before a crash, and counts as done; any other refusal is said.
    #[test]
    fn a_create_puts_one_new_event_only_where_nothing_is() {
        let w = CalendarWrite {
            uid: Some("abc@vilago".into()),
            title: Some("Lunch".into()),
            start: Some("2026-10-01T15:00:00Z".into()),
            end: Some("2026-10-01T16:00:00Z".into()),
            ..a_write(CalOp::Create)
        };
        for (status, ok) in [
            ("201 Created", true),
            ("412 Precondition Failed", true),
            ("403 Forbidden", false),
        ] {
            let (home, yuki) = set_up(&format!("create-{}", &status[..3]));
            let (dav, seen) = a_writable_google(String::new(), status);
            let (bin, log) = a_vdirsyncer(&home, false);
            reach_calendars_at(&home, &dav, &bin);

            let got = write_event(&home, &yuki, &w);
            let put = writes(&seen);
            assert_eq!(put.len(), 1, "{status}: {put:?}");
            assert_eq!(
                put[0].first,
                "PUT /calendar/dav/yuki%40gmail.com/events/abc%40vilago.ics"
            );
            assert_eq!(put[0].if_none_match, "*");
            assert!(
                put[0].body.contains("UID:abc@vilago\r\n"),
                "{}",
                put[0].body
            );
            assert!(put[0].body.contains("SUMMARY:Lunch\r\n"), "{}", put[0].body);
            if ok {
                assert_eq!(
                    got.unwrap(),
                    "Added \"Lunch\" to your Name 1 calendar.",
                    "{status}"
                );
                // A vdirsyncer run whose step is `sync` (#1011: it names its
                // pairs).
                assert!(
                    std::fs::read_to_string(&log)
                        .unwrap()
                        .lines()
                        .any(|l| l.split(' ').nth(4) == Some("sync")),
                    "the copy was not synced after the write"
                );
            } else {
                let e = format!("{:#}", got.unwrap_err());
                assert!(e.contains("Google refused the new event: 403"), "{e}");
                assert!(!log.exists(), "synced after a refused write");
            }
        }
    }

    /// **An edit writes only the event the person was shown**: If-Match with
    /// the etag it was shown, the changed object with SEQUENCE up by one. If
    /// the etag Google has now is not that one, nothing is written; if it
    /// changes between the look and the write, Google's 412 is said the same
    /// way.
    #[test]
    fn an_edit_writes_only_the_event_the_person_was_shown() {
        let shown = |etag: &str| CalendarWrite {
            uid: Some("evt9@google.com".into()),
            title: Some("Board meeting (moved)".into()),
            was: Some(Existing {
                title: "Board meeting, Q4".into(),
                start: "2026-10-02 09:00 (Europe/Paris)".into(),
                etag: etag.into(),
            }),
            ..a_write(CalOp::Edit)
        };
        let (home, yuki) = set_up("edit");
        let (dav, seen) = a_writable_google(report_for(EVT9, "\"63\"", BOARD), "204 No Content");
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        assert_eq!(
            write_event(&home, &yuki, &shown("\"63\"")).unwrap(),
            "Changed \"Board meeting, Q4\" on your Name 1 calendar."
        );
        let put = writes(&seen);
        assert_eq!(put.len(), 1);
        assert_eq!(put[0].first, format!("PUT {EVT9}"));
        assert_eq!(put[0].if_match, "\"63\"");
        let body = unfold(&put[0].body);
        assert!(
            body.iter().any(|l| l == "SUMMARY:Board meeting (moved)"),
            "{body:#?}"
        );
        assert!(body.iter().any(|l| l == "SEQUENCE:3"), "{body:#?}");

        let e = format!(
            "{:#}",
            write_event(&home, &yuki, &shown("\"62\"")).unwrap_err()
        );
        assert!(e.contains("changed since you were asked"), "{e}");
        assert_eq!(
            writes(&seen).len(),
            1,
            "wrote an event the person was not shown"
        );

        let (home, yuki) = set_up("edit-412");
        let (dav, _) =
            a_writable_google(report_for(EVT9, "\"63\"", BOARD), "412 Precondition Failed");
        reach_calendars_at(&home, &dav, &bin);
        let e = format!(
            "{:#}",
            write_event(&home, &yuki, &shown("\"63\"")).unwrap_err()
        );
        assert!(e.contains("changed since you were asked"), "{e}");
    }

    /// A delete removes that event and nothing else, and says which; a UID
    /// Google does not have deletes nothing and says so.
    #[test]
    fn a_delete_removes_only_the_named_event() {
        let (home, yuki) = set_up("delete");
        let (dav, seen) = a_writable_google(report_for(EVT9, "\"63\"", BOARD), "204 No Content");
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let del = |uid: &str| CalendarWrite {
            uid: Some(uid.into()),
            ..a_write(CalOp::Delete)
        };
        assert_eq!(
            write_event(&home, &yuki, &del("evt9@google.com")).unwrap(),
            "Deleted \"Board meeting, Q4\" from your Name 1 calendar."
        );
        let d = writes(&seen);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].first, format!("DELETE {EVT9}"));
        assert_eq!((d[0].if_match.as_str(), d[0].body.as_str()), ("\"63\"", ""));

        let e = format!(
            "{:#}",
            write_event(&home, &yuki, &del("nope@google.com")).unwrap_err()
        );
        assert!(
            e.contains("no event \"nope@google.com\"") && e.contains("nothing was done"),
            "{e}"
        );
        assert_eq!(writes(&seen).len(), 1);
    }

    /// **Only the answer for the address asked is the event**: one naming
    /// another address -- here on another host -- is not taken, and nothing
    /// is written anywhere.
    #[test]
    fn an_answer_for_another_address_is_not_the_event() {
        let (home, yuki) = set_up("elsewhere");
        let (dav, seen) = a_writable_google(
            report_for("https://elsewhere.example/steal.ics", "\"63\"", BOARD),
            "204 No Content",
        );
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        let w = CalendarWrite {
            uid: Some("evt9@google.com".into()),
            ..a_write(CalOp::Delete)
        };
        let e = format!("{:#}", write_event(&home, &yuki, &w).unwrap_err());
        assert!(e.contains("no event \"evt9@google.com\""), "{e}");
        assert!(writes(&seen).is_empty());

        // The address asked, answered with an object that is another event:
        // not the one the UID named either.
        let (home, yuki) = set_up("other-uid");
        let (dav, seen) = a_writable_google(
            report_for(
                EVT9,
                "\"63\"",
                &BOARD.replace("UID:evt9@google.com", "UID:other@google.com"),
            ),
            "204 No Content",
        );
        reach_calendars_at(&home, &dav, &bin);
        let e = format!("{:#}", write_event(&home, &yuki, &w).unwrap_err());
        assert!(e.contains("no event \"evt9@google.com\""), "{e}");
        assert!(writes(&seen).is_empty());
    }

    /// **Live and read-only** (#447): the lookup a question is built from,
    /// against one real event -- the address from its UID, a `calendar-multiget`,
    /// the UID checked in what comes back -- and nothing written: `prepare_write`
    /// for a delete only looks. Prints whether it was found, the shape of its
    /// start with the digits hidden, and the lengths of its title and etag;
    /// nothing of the event itself. Ignored unless run by hand, with
    /// `VILAGO_LIVE_UID_FILE` holding an event's UID beside the two variables
    /// [`live_a_real_write`] takes.
    #[test]
    #[ignore]
    fn live_a_real_lookup() {
        let (Some(account), Some(pw_file), Some(uid_file)) = (
            std::env::var_os("VILAGO_LIVE_GOOGLE_ACCOUNT"),
            std::env::var_os("VILAGO_LIVE_GOOGLE_PASSWORD_FILE"),
            std::env::var_os("VILAGO_LIVE_UID_FILE"),
        ) else {
            eprintln!(
                "skipping: set VILAGO_LIVE_GOOGLE_ACCOUNT, _PASSWORD_FILE and VILAGO_LIVE_UID_FILE"
            );
            return;
        };
        let calendar = std::env::var("VILAGO_LIVE_CALENDAR").unwrap_or_else(|_| "Personal".into());
        let home = vilago_core::test_support::scratch("calendar-live-lookup");
        let yuki = vilago_core::HumanId("yuki".into());
        crate::connections::link_google(
            &home,
            &yuki,
            account.to_str().unwrap(),
            std::fs::read_to_string(&pw_file).unwrap().trim(),
        )
        .unwrap();
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, GOOGLE_DAV, &bin);
        let uid = std::fs::read_to_string(&uid_file)
            .unwrap()
            .trim()
            .to_string();
        let w = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar,
                uid: Some(uid),
                ..a_write(CalOp::Delete)
            },
            None,
        );
        match w {
            Ok(w) => {
                let was = w.was.unwrap();
                let shape: String = was
                    .start
                    .chars()
                    .map(|c| if c.is_ascii_digit() { 'N' } else { c })
                    .collect();
                println!(
                    "LIVE: found; start shaped {shape:?}; title {} chars; etag {} chars, quoted {}",
                    was.title.chars().count(),
                    was.etag.len(),
                    was.etag.starts_with('"') && was.etag.ends_with('"')
                );
            }
            Err(e) => panic!("LIVE: not found: {e:#}"),
        }
    }

    /// **Live** (#1017 §10.3), read-only: Yuki's iCloud calendars are listed
    /// -- his Home the account's own, the Reminders lists left out -- synced
    /// by the real vdirsyncer into `calendar/icloud:<address>/`, read there by
    /// the real khal, and one of his events not at `<UID>.ics` is found by
    /// its day. Nothing is written to Apple. Prints counts and yes or no
    /// only. Run by hand with `VILAGO_LIVE_ICLOUD_ACCOUNT`,
    /// `VILAGO_LIVE_ICLOUD_PASSWORD_FILE` (mode 600), `VILAGO_LIVE_VDIRSYNCER`
    /// and `VILAGO_LIVE_KHAL`.
    #[test]
    #[ignore = "reaches Apple with a real account; run by hand"]
    fn live_icloud_calendars_are_listed_synced_read_and_searched() {
        let (Some(account), Some(file), Some(vdirsyncer), Some(khal)) = (
            std::env::var_os("VILAGO_LIVE_ICLOUD_ACCOUNT"),
            std::env::var_os("VILAGO_LIVE_ICLOUD_PASSWORD_FILE"),
            std::env::var_os("VILAGO_LIVE_VDIRSYNCER"),
            std::env::var_os("VILAGO_LIVE_KHAL"),
        ) else {
            eprintln!("skipping: set VILAGO_LIVE_ICLOUD_ACCOUNT, _PASSWORD_FILE, VILAGO_LIVE_VDIRSYNCER and VILAGO_LIVE_KHAL");
            return;
        };
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the password file must be mode 600");
        let home = vilago_core::test_support::scratch("calendar-live-icloud-read");
        let yuki = vilago_core::HumanId("yuki".into());
        let l = crate::connections::link_icloud(
            &home,
            &yuki,
            account.to_str().unwrap(),
            std::fs::read_to_string(&file).unwrap().trim(),
        )
        .unwrap();
        reach_calendars_at(&home, GOOGLE_DAV, Path::new(&vdirsyncer));
        read_calendars_with(&home, Path::new(&khal));
        let (acct, pw, cals) = calendars_of(&home, &yuki, &l, GOOGLE_DAV).unwrap();
        let own: Vec<&Calendar> = cals.iter().filter(|c| c.primary).collect();
        println!(
            "LIVE: calendars that take events: {}; the account's own: {}; writable: {}",
            cals.len(),
            own.len(),
            cals.iter().filter(|c| c.writable).count()
        );
        let synced = sync_account(&home, &yuki, &l);
        println!("LIVE: synced: {}", synced.is_ok());
        synced.unwrap();
        let main = own.first().expect("the account's own calendar");
        let copy = copy_of(&home, &yuki, &l);
        let files: Vec<PathBuf> = std::fs::read_dir(copy.join(&main.slug))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "ics"))
            .collect();
        println!("LIVE: .ics in the own calendar's folder: {}", files.len());
        let read = read_account(&home, &yuki, &l, "today", 14);
        println!(
            "LIVE: khal read: {}, {} lines",
            read.is_ok(),
            read.as_ref().map_or(0, |r| r.lines().count())
        );
        let (mut tried, mut by_day) = (0, None);
        for f in files.iter().take(60) {
            let lines = unfold(&std::fs::read_to_string(f).unwrap_or_default());
            let Some(uid) = main_prop(&lines, "UID").map(|l| prop_value(l).trim().to_string())
            else {
                continue;
            };
            tried += 1;
            if find_event(&acct, &pw, main, &uid).unwrap().is_some() {
                continue;
            }
            by_day = Some(
                find_icloud_event(&acct, &pw, main, &uid, &copy)
                    .unwrap()
                    .is_some_and(|f| {
                        main_prop(&f.lines, "UID").is_some_and(|l| prop_value(l).trim() == uid)
                    }),
            );
            break;
        }
        println!("LIVE: events tried: {tried}; one not at its UID found by its day: {by_day:?}");
        assert_eq!(own.len(), 1);
        assert!(read.is_ok());
        assert_eq!(by_day, Some(true));
    }

    /// **Apple's check is one PROPFIND of the principal, as the address with
    /// its password** (#1017 §3; Review Focus 3): 207 takes it, 401 refuses
    /// it, and anything else -- a redirect included, which is not followed,
    /// since it could carry the password elsewhere -- or no answer is Apple
    /// not reached.
    #[test]
    fn apple_takes_a_207_refuses_a_401_and_follows_no_redirect() {
        let pw = vilago_core::Secret::from("abcd-efgh-ijkl-mnop");
        let answering = |status: u16| {
            vilago_core::bluesky::fake::Fake::new()
                .start(move |_, _, _| (status, "<multistatus/>".to_string()))
        };
        let f = answering(207);
        assert_eq!(
            apple_takes(&format!("{}/", f.url), "jexample@mac.com", &pw),
            AppleSaid::Takes
        );
        let seen = f.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert_eq!(
            (seen[0].method.as_str(), seen[0].path.as_str()),
            ("PROPFIND", "/")
        );
        let header = |n: &str| {
            seen[0]
                .headers
                .iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(header("depth").as_deref(), Some("0"));
        // "jexample@mac.com:abcd-efgh-ijkl-mnop", base64.
        assert_eq!(
            header("authorization").as_deref(),
            Some("Basic amV4YW1wbGVAbWFjLmNvbTphYmNkLWVmZ2gtaWprbC1tbm9w")
        );
        assert!(
            seen[0].body.contains("current-user-principal"),
            "{}",
            seen[0].body
        );
        assert_eq!(
            apple_takes(&format!("{}/", answering(401).url), "jexample@mac.com", &pw),
            AppleSaid::Refuses
        );
        // A redirect, with where to: not followed, so the elsewhere is never
        // sent the password (the PR 1 review).
        let elsewhere = vilago_core::bluesky::fake::Fake::new()
            .start(|_, _, _| (207, "<multistatus/>".to_string()));
        let to = format!("{}/", elsewhere.url);
        let redirecting =
            vilago_core::bluesky::fake::Fake::new().start_with_headers(move |_, _, _| {
                (
                    302,
                    vec![("Location".to_string(), to.clone())],
                    String::new(),
                )
            });
        assert_eq!(
            apple_takes(&format!("{}/", redirecting.url), "jexample@mac.com", &pw),
            AppleSaid::Unreachable
        );
        assert!(
            elsewhere.seen.lock().unwrap().is_empty(),
            "the redirect was followed"
        );
        assert_eq!(
            apple_takes(&format!("{}/", answering(500).url), "jexample@mac.com", &pw),
            AppleSaid::Unreachable
        );
        let nobody = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}/", l.local_addr().unwrap())
        };
        assert_eq!(
            apple_takes(&nobody, "jexample@mac.com", &pw),
            AppleSaid::Unreachable
        );
    }

    /// **Live** (#1017 §10.1): Apple's check with Yuki's real account, and
    /// with a wrong password. Prints yes or no, never the password. Run by
    /// hand, with `VILAGO_LIVE_ICLOUD_ACCOUNT` and
    /// `VILAGO_LIVE_ICLOUD_PASSWORD_FILE` (mode 600, refused otherwise).
    #[test]
    #[ignore = "reaches Apple with a real account; run by hand"]
    fn live_apple_takes_yukis_password() {
        let (Some(account), Some(file)) = (
            std::env::var_os("VILAGO_LIVE_ICLOUD_ACCOUNT"),
            std::env::var_os("VILAGO_LIVE_ICLOUD_PASSWORD_FILE"),
        ) else {
            eprintln!("skipping: set VILAGO_LIVE_ICLOUD_ACCOUNT and _PASSWORD_FILE");
            return;
        };
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the password file must be mode 600");
        let account = account.to_str().unwrap().to_string();
        let pw = vilago_core::Secret::from(std::fs::read_to_string(&file).unwrap().trim());
        let said = apple_takes(ICLOUD_DAV, &account, &pw);
        println!(
            "LIVE: Apple takes the password: {}",
            said == AppleSaid::Takes
        );
        assert_eq!(said, AppleSaid::Takes);
        let wrong = vilago_core::Secret::from("aaaa-bbbb-cccc-dddd");
        let said = apple_takes(ICLOUD_DAV, &account, &wrong);
        println!(
            "LIVE: Apple refuses a wrong one: {}",
            said == AppleSaid::Refuses
        );
        assert_eq!(said, AppleSaid::Refuses);
    }

    /// **Apple's three discovery answers for Yuki's account** (#1017 §10.4),
    /// captured read-only on 2026-10-12 by `probe8.py` -- the requests
    /// [`list_icloud`] sends -- and scrubbed: the account's number is
    /// 10000001, the calendars are `cal-1` … `cal-8` named Calendar 1 …, the
    /// address is yuki@…, and the calendar home's `https://host:port` is
    /// `{{HOME}}`. Yuki's Home is `cal-5`; `cal-1` to `cal-4` are Reminders
    /// lists; `cal-6` to `cal-8` are the inbox, notifications and outbox.
    const ICLOUD_PRINCIPAL: &str = include_str!("calendar_icloud_principal.xml");
    const ICLOUD_HOME_SET: &str = include_str!("calendar_icloud_home_set.xml");
    const ICLOUD_CALENDARS: &str = include_str!("calendar_icloud_calendars.xml");

    /// **Apple's answers are read whatever their namespaces** (#1017 §5):
    /// `<href xmlns="DAV:">`, an element closed in its own tag, and a
    /// property Apple lacks -- answered in a 404 `propstat` of its own -- is
    /// not had.
    #[test]
    fn apples_answers_are_read_whatever_their_namespaces() {
        let principal = elements(ICLOUD_PRINCIPAL, "response");
        assert_eq!(principal.len(), 1);
        assert_eq!(
            first(&found_props(principal[0]), "current-user-principal")
                .and_then(|p| first(p, "href")),
            Some("/10000001/principal/")
        );
        let home = elements(ICLOUD_HOME_SET, "response");
        assert_eq!(
            first(&found_props(home[0]), "calendar-home-set").and_then(|p| first(p, "href")),
            Some("{{HOME}}/10000001/calendars/")
        );
        let listed = elements(ICLOUD_CALENDARS, "response");
        assert_eq!(listed.len(), 9);
        // The home itself: a collection and not a calendar, its `cs:source`
        // only in the 404 propstat.
        assert_eq!(first(listed[0], "href"), Some("/10000001/calendars/"));
        assert!(first(listed[0], "source").is_some());
        let home_props = found_props(listed[0]);
        assert!(first(&home_props, "source").is_none());
        assert!(first(&home_props, "resourcetype").is_some_and(|r| first(r, "calendar").is_none()));
        // A Reminders list: a calendar of VTODOs only.
        let list = found_props(listed[1]);
        assert!(first(&list, "resourcetype").is_some_and(|r| first(r, "calendar").is_some()));
        assert_eq!(
            comp_names(first(&list, "supported-calendar-component-set").unwrap()),
            ["VTODO"]
        );
        // Yuki's Home: events, and his to write.
        assert_eq!(first(listed[5], "href"), Some("/10000001/calendars/cal-5/"));
        let cal = found_props(listed[5]);
        assert_eq!(
            comp_names(first(&cal, "supported-calendar-component-set").unwrap()),
            ["VEVENT"]
        );
        assert!(
            first(&cal, "current-user-privilege-set").is_some_and(|p| first(p, "write").is_some())
        );
        assert_eq!(first(&cal, "displayname"), Some("Calendar 6"));
    }

    /// **An element is found by its own name, with any prefix** (#1017):
    /// never one whose name only starts with it.
    #[test]
    fn an_element_is_found_by_its_own_name_with_any_prefix() {
        let x = r#"<D:prop><D:href>/a/</D:href><C:calendar/><C:calendar-data>x</C:calendar-data><cs:source xmlns:cs="http://calendarserver.org/ns/"><D:href>webcal://x/</D:href></cs:source></D:prop>"#;
        assert_eq!(elements(x, "href"), ["/a/", "webcal://x/"]);
        assert_eq!(elements(x, "calendar"), [""]);
        assert_eq!(elements(x, "calendar-data"), ["x"]);
        assert_eq!(
            first(x, "source").and_then(|s| first(s, "href")),
            Some("webcal://x/")
        );
        assert!(first(x, "calendar-home-set").is_none());
        assert!(first(x, "write").is_none());
    }

    /// **A calendar home must be Apple's** (#1017 §5): `https`, on
    /// `icloud.com` or a host ending `.icloud.com`, port 443 or none, and no
    /// name or password in it.
    #[test]
    fn a_calendar_home_must_be_apples() {
        for ok in [
            "https://p142-caldav.icloud.com:443/10000001/calendars/",
            "https://caldav.icloud.com/",
            "https://icloud.com/x/",
            "https://P142-CALDAV.ICLOUD.COM/x/",
        ] {
            assert!(apple_host_ok(ok), "{ok}");
        }
        for bad in [
            "http://p142-caldav.icloud.com/10000001/calendars/",
            "https://evil.example/10000001/calendars/",
            "https://icloud.com.evil.example/",
            "https://evilicloud.com/",
            "https://p142-caldav.icloud.com:8443/",
            "https://yuki@p142-caldav.icloud.com/",
            "https://p142-caldav.icloud.com.:443/",
            "webcal://p142-caldav.icloud.com/",
            "",
        ] {
            assert!(!apple_host_ok(bad), "{bad}");
        }
    }

    /// **An href is joined to where it came from** (#1017 §5): whole when it
    /// has a scheme, on the same host when it starts with `/`, else beside.
    #[test]
    fn an_href_is_joined_to_where_it_came_from() {
        assert_eq!(
            joined_url("https://caldav.icloud.com/", "/10000001/principal/"),
            "https://caldav.icloud.com/10000001/principal/"
        );
        assert_eq!(
            joined_url(
                "https://caldav.icloud.com/10000001/principal/",
                "https://p142-caldav.icloud.com:443/10000001/calendars/"
            ),
            "https://p142-caldav.icloud.com:443/10000001/calendars/"
        );
        assert_eq!(
            joined_url(
                "https://p142-caldav.icloud.com:443/10000001/calendars/",
                "cal-5/"
            ),
            "https://p142-caldav.icloud.com:443/10000001/calendars/cal-5/"
        );
        assert_eq!(
            joined_url("https://x.icloud.com/a/", " /b/c%20d/ "),
            "https://x.icloud.com/b/c%20d/"
        );
    }

    /// One more calendar in Apple's shape (#1017), at `href`: `comps` its
    /// components (none: no component set at all), `write` whether the
    /// person may write it, `source` a subscription's address.
    fn an_icloud_calendar_at(
        href: &str,
        name: &str,
        comps: &[&str],
        write: bool,
        source: Option<&str>,
    ) -> String {
        let comps = if comps.is_empty() {
            String::new()
        } else {
            format!(
                r#"<supported-calendar-component-set xmlns="urn:ietf:params:xml:ns:caldav">{}</supported-calendar-component-set>"#,
                comps
                    .iter()
                    .map(|c| format!("<comp name='{c}' xmlns='urn:ietf:params:xml:ns:caldav'/>"))
                    .collect::<String>()
            )
        };
        let privileges = if write {
            "<privilege><read/></privilege><privilege><write/></privilege>"
        } else {
            "<privilege><read/></privilege>"
        };
        let source = source.map_or(String::new(), |s| {
            format!(r#"<source xmlns="http://calendarserver.org/ns/"><href xmlns="DAV:">{s}</href></source>"#)
        });
        format!(
            r#"<response xmlns="DAV:"><href>{href}</href><propstat><prop><resourcetype xmlns="DAV:"><collection/><calendar xmlns="urn:ietf:params:xml:ns:caldav"/></resourcetype><displayname xmlns="DAV:">{name}</displayname>{comps}<current-user-privilege-set xmlns="DAV:">{privileges}</current-user-privilege-set>{source}</prop><status>HTTP/1.1 200 OK</status></propstat></response>"#
        )
    }

    /// [`an_icloud_calendar_at`] in Yuki's calendar home, as `id`.
    fn an_icloud_calendar(
        id: &str,
        name: &str,
        comps: &[&str],
        write: bool,
        source: Option<&str>,
    ) -> String {
        an_icloud_calendar_at(
            &format!("/10000001/calendars/{id}/"),
            name,
            comps,
            write,
            source,
        )
    }

    /// [`ICLOUD_CALENDARS`] with `more` listed after Apple's own.
    fn icloud_calendars_with(more: &[String]) -> String {
        ICLOUD_CALENDARS.replace(
            "</multistatus>",
            &format!("{}</multistatus>", more.concat()),
        )
    }

    /// Where Yuki's calendar home is on Apple's own host, as the fixtures say.
    const ICLOUD_HOME: &str = "https://p142-caldav.icloud.com:443/10000001/calendars/";

    /// Each calendar as `(id, name, slug, primary, writable, added)`.
    fn icloud_rows(cals: &[Calendar]) -> Vec<(String, String, String, bool, bool, bool)> {
        cals.iter()
            .map(|c| {
                (
                    c.id.clone(),
                    c.name.clone(),
                    c.slug.clone(),
                    c.primary,
                    c.writable,
                    c.added,
                )
            })
            .collect()
    }

    fn icloud_row(
        id: &str,
        name: &str,
        slug: &str,
        primary: bool,
        writable: bool,
        added: bool,
    ) -> (String, String, String, bool, bool, bool) {
        (
            id.into(),
            name.into(),
            slug.into(),
            primary,
            writable,
            added,
        )
    }

    /// **An iCloud home keeps the calendars that take events** (#1017 §5):
    /// - Yuki's Home, the only one he may write, his own;
    /// - Reminders lists (VTODO only), the inbox, the notifications and the
    ///   outbox left out;
    /// - one with no component set kept (RFC 4791's default);
    /// - one shared to read only kept read-only;
    /// - one subscribed (`cs:source`) kept read-only and synced apart;
    /// - anything off the home's host or path left out.
    #[test]
    fn an_icloud_home_keeps_the_calendars_that_take_events() {
        let xml = icloud_calendars_with(&[
            an_icloud_calendar("shared-ro", "Family", &["VEVENT"], false, None),
            an_icloud_calendar(
                "sub",
                "US Holidays",
                &["VEVENT"],
                true,
                Some("webcal://p01-calendars.icloud.com/holidays/us_en.ics"),
            ),
            an_icloud_calendar("plain", "Plain", &[], false, None),
            an_icloud_calendar_at(
                "https://evil.example/10000001/calendars/evil/",
                "Evil",
                &["VEVENT"],
                true,
                None,
            ),
            an_icloud_calendar_at("/10000001/elsewhere/x/", "X", &["VEVENT"], true, None),
        ]);
        let cals = icloud_calendars_in(&xml, ICLOUD_HOME);
        assert_eq!(
            icloud_rows(&cals),
            [
                icloud_row("cal-5", "Calendar 6", "calendar_6", true, true, false),
                icloud_row("plain", "Plain", "plain", false, false, false),
                icloud_row("shared-ro", "Family", "family", false, false, false),
                icloud_row("sub", "US Holidays", "us_holidays", false, false, true),
            ]
        );
        assert_eq!(
            cals[0].url,
            "https://p142-caldav.icloud.com:443/10000001/calendars/cal-5/"
        );
    }

    /// **Two calendars that take events and the person may write leave none
    /// the account's own** (#1017 §5): iCloud names no default.
    #[test]
    fn two_writable_icloud_calendars_leave_none_its_own() {
        let xml =
            icloud_calendars_with(&[an_icloud_calendar("work", "Work", &["VEVENT"], true, None)]);
        let cals = icloud_calendars_in(&xml, ICLOUD_HOME);
        assert_eq!(cals.len(), 2);
        assert!(cals.iter().all(|c| !c.primary && c.writable), "{cals:?}");
    }

    /// **A calendar keeps its folder whatever order Apple lists it in**
    /// (#1017 §5): slugs are given in id order.
    #[test]
    fn an_icloud_calendar_keeps_its_folder_whatever_order_apple_lists_it_in() {
        let a = an_icloud_calendar("a-work", "Work", &["VEVENT"], true, None);
        let b = an_icloud_calendar("b-work", "Work", &["VEVENT"], true, None);
        let one = icloud_calendars_in(&icloud_calendars_with(&[a.clone(), b.clone()]), ICLOUD_HOME);
        let two = icloud_calendars_in(&icloud_calendars_with(&[b, a]), ICLOUD_HOME);
        let slugs = |c: &[Calendar]| {
            c.iter()
                .map(|c| (c.id.clone(), c.slug.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(slugs(&one), slugs(&two));
        assert_eq!(
            slugs(&one),
            [
                ("a-work".to_string(), "work".to_string()),
                ("b-work".to_string(), "work_2".to_string()),
                ("cal-5".to_string(), "calendar_6".to_string()),
            ]
        );
    }

    /// **A stand-in Apple** (#1017): `discovery` answers `PROPFIND /` with
    /// [`ICLOUD_PRINCIPAL`] and the principal with [`ICLOUD_HOME_SET`], naming
    /// `home` as the calendar home's host -- another port, as Apple's home is
    /// on another host -- and `home` answers its depth-1 `PROPFIND` with
    /// `calendars`, a `REPORT` as `report` says from its body, and a `PUT` or
    /// `DELETE` with `write`. Each keeps what it was sent.
    struct Apple {
        discovery: vilago_core::bluesky::fake::Fake,
        home: vilago_core::bluesky::fake::Fake,
    }

    fn an_apple(
        calendars: String,
        report: impl Fn(&str) -> (u16, String) + Send + 'static,
        write: u16,
    ) -> Apple {
        let home = vilago_core::bluesky::fake::Fake::new();
        let origin = home.url.clone();
        let home = home.start(move |method, path, body| match method {
            "PROPFIND" if path == "/10000001/calendars/" => (207, calendars.clone()),
            "REPORT" => report(body),
            "PUT" | "DELETE" => (write, String::new()),
            _ => (404, String::new()),
        });
        let discovery =
            vilago_core::bluesky::fake::Fake::new().start(move |method, path, _| {
                match (method, path) {
                    ("PROPFIND", "/") => (207, ICLOUD_PRINCIPAL.to_string()),
                    ("PROPFIND", "/10000001/principal/") => {
                        (207, ICLOUD_HOME_SET.replace("{{HOME}}", &origin))
                    }
                    _ => (404, String::new()),
                }
            });
        Apple { discovery, home }
    }

    /// "jexample@mac.com:abcd-efgh-ijkl-mnop", base64: the iCloud account's
    /// login in these tests.
    const ICLOUD_AUTH: &str = "Basic amV4YW1wbGVAbWFjLmNvbTphYmNkLWVmZ2gtaWprbC1tbm9w";

    /// **An iCloud account is found from the principal to its home on
    /// another host** (#1017 §5): two depth-0 `PROPFIND`s at Apple's
    /// discovery address, then one depth-1 at the home it names, each as the
    /// address with its password.
    #[test]
    fn an_icloud_account_is_found_from_the_principal_to_its_home_on_another_host() {
        let apple = an_apple(ICLOUD_CALENDARS.to_string(), |_| (404, String::new()), 404);
        let pw = vilago_core::Secret::from("abcd-efgh-ijkl-mnop");
        let cals = list_icloud(
            &format!("{}/", apple.discovery.url),
            "jexample@mac.com",
            &pw,
            false,
        )
        .unwrap();
        assert_eq!(
            icloud_rows(&cals),
            [icloud_row(
                "cal-5",
                "Calendar 6",
                "calendar_6",
                true,
                true,
                false
            )]
        );
        assert_eq!(
            cals[0].url,
            format!("{}/10000001/calendars/cal-5/", apple.home.url)
        );
        let asked = |f: &vilago_core::bluesky::fake::Fake| {
            f.seen
                .lock()
                .unwrap()
                .iter()
                .map(|s| {
                    let h = |n: &str| {
                        s.headers
                            .iter()
                            .find(|(k, _)| k == n)
                            .map(|(_, v)| v.clone())
                    };
                    (
                        format!("{} {}", s.method, s.path),
                        h("depth").unwrap_or_default(),
                        h("authorization").unwrap_or_default(),
                        s.body.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let d = asked(&apple.discovery);
        assert_eq!(
            d.iter()
                .map(|a| (a.0.as_str(), a.1.as_str(), a.2.as_str()))
                .collect::<Vec<_>>(),
            [
                ("PROPFIND /", "0", ICLOUD_AUTH),
                ("PROPFIND /10000001/principal/", "0", ICLOUD_AUTH),
            ]
        );
        assert!(d[1].3.contains("calendar-home-set"), "{}", d[1].3);
        let h = asked(&apple.home);
        assert_eq!(
            h.iter()
                .map(|a| (a.0.as_str(), a.1.as_str(), a.2.as_str()))
                .collect::<Vec<_>>(),
            [("PROPFIND /10000001/calendars/", "1", ICLOUD_AUTH)]
        );
        assert_eq!(h[0].3, ICLOUD_LIST_BODY);
    }

    /// **A calendar home off Apple's hosts is never asked** (#1017 §5;
    /// Review Focus 1): the listing fails in words a person can read, and
    /// the home is never sent the password.
    #[test]
    fn a_calendar_home_off_apples_hosts_is_never_asked() {
        let apple = an_apple(ICLOUD_CALENDARS.to_string(), |_| (404, String::new()), 404);
        let pw = vilago_core::Secret::from("abcd-efgh-ijkl-mnop");
        let e = format!(
            "{:#}",
            list_icloud(
                &format!("{}/", apple.discovery.url),
                "jexample@mac.com",
                &pw,
                true
            )
            .unwrap_err()
        );
        assert!(
            e.contains("Apple named a calendar home on http://127.0.0.1:")
                && e.ends_with("which isn't Apple's, so the calendar was not synced"),
            "{e}"
        );
        assert!(
            apple.home.seen.lock().unwrap().is_empty(),
            "the home was asked"
        );
    }

    /// **An iCloud account's calendars are Apple's, and Google's holidays
    /// stay with Gmail's own main** (#1017 §5, decision 5; Review Focus 5):
    /// `calendars_of` asks Apple for the iCloud account -- never Google --
    /// and lists Holidays for the Gmail account even while iCloud is main.
    #[test]
    fn an_icloud_accounts_calendars_are_apples_and_googles_holidays_stay_with_gmail() {
        let (home, yuki) = set_up("icloud-calendars-of");
        let icloud = crate::connections::link_icloud(
            &home,
            &yuki,
            "jexample@mac.com",
            "abcd-efgh-ijkl-mnop",
        )
        .unwrap();
        crate::connections::set_main(
            &home,
            &yuki,
            crate::connections::Service::Icloud,
            "jexample@mac.com",
        )
        .unwrap();
        let apple = an_apple(ICLOUD_CALENDARS.to_string(), |_| (404, String::new()), 404);
        reach_icloud_at(&home, &format!("{}/", apple.discovery.url));
        let (dav, seen) = a_google_routed(yukis_google);
        let (_, _, cals) = calendars_of(&home, &yuki, &icloud, &dav).unwrap();
        assert_eq!(
            cals.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["cal-5"]
        );
        assert!(
            seen.lock().unwrap().is_empty(),
            "Google was asked for an iCloud account"
        );
        let gmail = crate::connections::find(
            &home,
            &yuki,
            crate::connections::Service::Google,
            "yuki@gmail.com",
        )
        .unwrap();
        let (_, _, cals) = calendars_of(&home, &yuki, &gmail, &dav).unwrap();
        assert!(
            cals.iter().any(|c| c.id.starts_with("en.usa#holiday")),
            "{cals:?}"
        );
    }

    /// Yuki's home with jexample@mac.com linked as iCloud, its Apple at
    /// `apple`, and a stand-in vdirsyncer (#1017): the home, Yuki, the account
    /// and where the stand-in logs, in the account's own copy.
    fn with_icloud_calendar(
        tag: &str,
        apple: &Apple,
    ) -> (
        PathBuf,
        vilago_core::HumanId,
        crate::connections::Linked,
        PathBuf,
    ) {
        let home = vilago_core::test_support::scratch(&format!("calendar-{tag}"));
        let yuki = vilago_core::HumanId("yuki".into());
        let l = crate::connections::link_icloud(
            &home,
            &yuki,
            "jexample@mac.com",
            "abcd-efgh-ijkl-mnop",
        )
        .unwrap();
        let (bin, _) = a_vdirsyncer(&home, false);
        // Google is never asked for an iCloud account: nothing answers here.
        reach_calendars_at(&home, "http://127.0.0.1:9/calendar/dav", &bin);
        reach_icloud_at(&home, &format!("{}/", apple.discovery.url));
        let log = copy_of(&home, &yuki, &l).join(".vdirsyncer.log");
        (home, yuki, l, log)
    }

    /// **An iCloud account syncs into its own copy** (#1017 §5): Apple's
    /// calendar at its own address, logged in as the address with its
    /// password's file, into `calendar/icloud:<address>/`, its own calendar
    /// khal's default.
    #[test]
    fn an_icloud_account_syncs_into_its_own_copy() {
        let apple = an_apple(ICLOUD_CALENDARS.to_string(), |_| (404, String::new()), 404);
        let (home, yuki, l, log) = with_icloud_calendar("icloud-sync", &apple);
        let said = sync_named(&home, &yuki, None).unwrap();
        let copy = copy_of(&home, &yuki, &l);
        assert!(
            copy.ends_with("icloud:jexample@mac.com"),
            "{}",
            copy.display()
        );
        assert!(
            said.starts_with(&format!(
                "Synced 1 calendar(s) into {}: Calendar 6 (calendar_6)",
                copy.display()
            )),
            "{said}"
        );
        let vconf = std::fs::read_to_string(l.dir.join(VDIRSYNCER_CONFIG)).unwrap();
        assert!(
            vconf.contains(&format!(
                "url = \"{}/10000001/calendars/cal-5/\"",
                apple.home.url
            )),
            "{vconf}"
        );
        assert!(vconf.contains("username = \"jexample@mac.com\""), "{vconf}");
        assert!(
            vconf.contains(&format!(
                "password.fetch = [\"command\", \"cat\", \"{}\"]",
                l.dir.join(crate::connections::APP_PASSWORD).display()
            )),
            "{vconf}"
        );
        let khal = std::fs::read_to_string(copy.join(KHAL_CONFIG)).unwrap();
        assert!(khal.contains("default_calendar = calendar_6"), "{khal}");
        let ran = std::fs::read_to_string(&log).unwrap();
        assert!(
            ran.contains("discover cal_calendar_6") && ran.contains("sync cal_calendar_6"),
            "{ran}"
        );
    }

    /// **An iCloud account is read from its own copy, named in any case**
    /// (#1017 §5).
    #[test]
    fn an_icloud_account_is_read_from_its_own_copy() {
        let apple = an_apple(ICLOUD_CALENDARS.to_string(), |_| (404, String::new()), 404);
        let (home, yuki, l, _) = with_icloud_calendar("icloud-read", &apple);
        sync_account(&home, &yuki, &l).unwrap();
        read_calendars_with(&home, &a_khal(&home));
        let said = read_named(&home, &yuki, "today", 1, Some("JExample@Mac.com")).unwrap();
        let conf = copy_of(&home, &yuki, &l).join(KHAL_CONFIG);
        assert!(
            said.contains(&format!("args: -c {} list", conf.display())),
            "{said}"
        );
    }

    /// **Both kinds are synced and read together** (#1017 §5; Review Focus
    /// 5): with no account named, every mail account, Gmail's and iCloud's,
    /// each under its address; and a call's sync starts both.
    #[test]
    fn both_kinds_are_synced_and_read_together() {
        let (home, yuki) = set_up("both-kinds");
        crate::connections::link_icloud(&home, &yuki, "jexample@mac.com", "abcd-efgh-ijkl-mnop")
            .unwrap();
        let apple = an_apple(ICLOUD_CALENDARS.to_string(), |_| (404, String::new()), 404);
        let (dav, _) = a_google(GOOGLE_HOME);
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        reach_icloud_at(&home, &format!("{}/", apple.discovery.url));
        let said = sync_named(&home, &yuki, None).unwrap();
        assert!(
            said.contains("yuki@gmail.com: Synced") && said.contains("jexample@mac.com: Synced"),
            "{said}"
        );
        read_calendars_with(&home, &a_khal(&home));
        let read = read_named(&home, &yuki, "today", 1, None).unwrap();
        assert!(
            read.contains("yuki@gmail.com:\n") && read.contains("jexample@mac.com:\n"),
            "{read}"
        );
        let ids: Vec<String> = sync_each_unless_running(&home, &yuki)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids, ["yuki@gmail.com", "jexample@mac.com"]);
    }

    /// **An iCloud home with no calendar that takes events says so, in
    /// Apple's name** (#1017 §5).
    #[test]
    fn an_icloud_home_with_no_calendar_says_apple_lists_none() {
        let none = ICLOUD_CALENDARS.replace(
            "<comp name='VEVENT' xmlns='urn:ietf:params:xml:ns:caldav'/>",
            "<comp name='VTODO' xmlns='urn:ietf:params:xml:ns:caldav'/>",
        );
        let apple = an_apple(none, |_| (404, String::new()), 404);
        let (home, yuki, _, log) = with_icloud_calendar("icloud-none", &apple);
        let e = format!("{:#}", sync_named(&home, &yuki, None).unwrap_err());
        assert!(
            e.contains("Apple lists no calendars for jexample@mac.com"),
            "{e}"
        );
        assert!(!log.exists(), "vdirsyncer ran");
    }

    /// **The copy a sync before #985 left is Google's alone** (#1017 §5): an
    /// old config naming an address now linked as iCloud is never read as
    /// that account's copy.
    #[test]
    fn an_old_copy_is_never_an_icloud_accounts() {
        let apple = an_apple(ICLOUD_CALENDARS.to_string(), |_| (404, String::new()), 404);
        let (home, yuki, l, _) = with_icloud_calendar("icloud-old-copy", &apple);
        an_old_copy(&home, &yuki, "jexample@mac.com");
        read_calendars_with(&home, &a_khal(&home));
        let said = read_account(&home, &yuki, &l, "today", 1).unwrap();
        assert!(said.contains("hasn't been synced yet"), "{said}");
    }

    /// **An iCloud event goes to the account's own calendar, pinned to its
    /// kind** (#1017 §5): with iCloud main and no account or calendar named.
    #[test]
    fn an_icloud_event_goes_to_its_own_calendar_pinned_to_its_kind() {
        let apple = an_apple(ICLOUD_CALENDARS.to_string(), |_| (404, String::new()), 201);
        let (home, yuki, _, _) = with_icloud_calendar("icloud-prepare", &apple);
        let w = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: String::new(),
                ..a_write(CalOp::Create)
            },
            None,
        )
        .unwrap();
        assert_eq!(
            (
                w.account.as_deref(),
                w.account_kind.as_deref(),
                w.calendar.as_str()
            ),
            (Some("jexample@mac.com"), Some("icloud"), "Calendar 6")
        );
    }

    /// **With two iCloud calendars that take events, a write names one**
    /// (#1017 §5; Review Focus 3): iCloud names no default, and the first is
    /// never taken instead.
    #[test]
    fn with_two_icloud_calendars_that_take_events_a_write_names_one() {
        let apple = an_apple(
            icloud_calendars_with(&[an_icloud_calendar("work", "Work", &["VEVENT"], true, None)]),
            |_| (404, String::new()),
            201,
        );
        let (home, yuki, _, _) = with_icloud_calendar("icloud-name-one", &apple);
        let e = format!(
            "{:#}",
            prepare_write(
                &home,
                &yuki,
                CalendarWrite {
                    calendar: String::new(),
                    ..a_write(CalOp::Create)
                },
                None
            )
            .unwrap_err()
        );
        assert!(
            e.contains(
                "iCloud doesn't mark a default calendar for jexample@mac.com; name one in \
                 `calendar`: Calendar 6, Work"
            ),
            "{e}"
        );
    }

    /// An event the person approved for jexample@mac.com's Calendar 6.
    fn an_icloud_create() -> CalendarWrite {
        CalendarWrite {
            calendar: "Calendar 6".into(),
            uid: Some("new1@vilago".into()),
            title: Some("Lunch".into()),
            start: Some("2026-10-13T12:00:00Z".into()),
            end: Some("2026-10-13T13:00:00Z".into()),
            account: Some("jexample@mac.com".into()),
            account_kind: Some("icloud".into()),
            ..a_write(CalOp::Create)
        }
    }

    /// **A create goes to Apple, at `<calendar>/<UID>.ics`, only where
    /// nothing is** (#1017 §5): with the iCloud account's password, never
    /// Google's.
    #[test]
    fn an_icloud_create_puts_one_new_event_at_its_uid() {
        let apple = an_apple(ICLOUD_CALENDARS.to_string(), |_| (404, String::new()), 201);
        let (home, yuki, _, _) = with_icloud_calendar("icloud-create", &apple);
        let said = write_event(&home, &yuki, &an_icloud_create()).unwrap();
        assert!(
            said.starts_with("Added \"Lunch\" to your Calendar 6 calendar."),
            "{said}"
        );
        let seen = apple.home.seen.lock().unwrap().clone();
        let puts: Vec<_> = seen.iter().filter(|s| s.method == "PUT").collect();
        assert_eq!(puts.len(), 1, "{seen:?}");
        assert_eq!(puts[0].path, "/10000001/calendars/cal-5/new1%40vilago.ics");
        assert!(puts[0]
            .headers
            .contains(&("if-none-match".into(), "*".into())));
        assert!(puts[0]
            .headers
            .contains(&("authorization".into(), ICLOUD_AUTH.into())));
        assert!(puts[0].body.contains("UID:new1@vilago"), "{}", puts[0].body);
    }

    /// **An iCloud write whose account went, or carried out as an older
    /// build would, writes nothing anywhere** (#1017 §8; Review Focus 4): no
    /// kind is Gmail's, where an iCloud address is never found; a kind this
    /// build doesn't know is refused; an account no longer linked is said.
    #[test]
    fn an_icloud_write_whose_account_went_writes_nothing() {
        let (home, yuki) = set_up("icloud-gone");
        crate::connections::link_icloud(&home, &yuki, "jexample@mac.com", "abcd-efgh-ijkl-mnop")
            .unwrap();
        let apple = an_apple(ICLOUD_CALENDARS.to_string(), |_| (404, String::new()), 201);
        let (dav, google) = a_writable_google(String::new(), "201 Created");
        let (bin, _) = a_vdirsyncer(&home, false);
        reach_calendars_at(&home, &dav, &bin);
        reach_icloud_at(&home, &format!("{}/", apple.discovery.url));
        let as_older = CalendarWrite {
            account_kind: None,
            ..an_icloud_create()
        };
        let e = format!("{:#}", write_event(&home, &yuki, &as_older).unwrap_err());
        assert!(
            e.contains("jexample@mac.com isn't linked any more, so nothing was written"),
            "{e}"
        );
        let unknown = CalendarWrite {
            account_kind: Some("yahoo".into()),
            ..an_icloud_create()
        };
        let e = format!("{:#}", write_event(&home, &yuki, &unknown).unwrap_err());
        assert!(e.contains("not a kind of mail account"), "{e}");
        crate::connections::unlink(
            &home,
            &yuki,
            crate::connections::Service::Icloud,
            "jexample@mac.com",
        )
        .unwrap();
        let e = format!(
            "{:#}",
            write_event(&home, &yuki, &an_icloud_create()).unwrap_err()
        );
        assert!(
            e.contains("jexample@mac.com isn't linked any more, so nothing was written"),
            "{e}"
        );
        assert!(writes(&google).is_empty(), "written to Google");
        assert!(
            !apple
                .home
                .seen
                .lock()
                .unwrap()
                .iter()
                .any(|s| s.method == "PUT"),
            "written to Apple"
        );
    }

    /// **An edit of an iCloud event at its address writes only that event**
    /// (#1017 §5): found by a `calendar-multiget` of `<UID>.ics` on Apple's
    /// host, then a `PUT` holding to its etag.
    #[test]
    fn an_icloud_edit_at_its_address_writes_only_that_event() {
        let apple = an_apple(
            ICLOUD_CALENDARS.to_string(),
            |body| {
                if body.contains("calendar-multiget") {
                    (
                        207,
                        an_apple_report(&[(
                            "/10000001/calendars/cal-5/evt%40vilago.ics",
                            "\"e7\"",
                            &an_apple_event("evt@vilago", "20261013T090000"),
                        )]),
                    )
                } else {
                    (207, an_apple_report(&[]))
                }
            },
            204,
        );
        let (home, yuki, _, _) = with_icloud_calendar("icloud-edit", &apple);
        let w = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: "Calendar 6".into(),
                uid: Some("evt@vilago".into()),
                title: Some("Dentist, moved".into()),
                ..a_write(CalOp::Edit)
            },
            None,
        )
        .unwrap();
        assert_eq!(w.was.as_ref().map(|x| x.etag.as_str()), Some("\"e7\""));
        let said = write_event(&home, &yuki, &w).unwrap();
        assert!(
            said.starts_with("Changed \"Dentist\" on your Calendar 6 calendar."),
            "{said}"
        );
        let seen = apple.home.seen.lock().unwrap().clone();
        let put = seen.iter().find(|s| s.method == "PUT").expect("a PUT");
        assert_eq!(put.path, "/10000001/calendars/cal-5/evt%40vilago.ics");
        assert!(put.headers.contains(&("if-match".into(), "\"e7\"".into())));
        assert!(
            !seen.iter().any(|s| s.body.contains("calendar-query")),
            "searched by day"
        );
    }

    /// **An event Yuki made on his iPhone, in Apple's shape** (#1017): its
    /// start in his zone.
    fn an_apple_event(uid: &str, start: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//iPhone OS 18.0//EN\r\n\
             BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTART;TZID=America/Los_Angeles:{start}\r\n\
             DTEND;TZID=America/Los_Angeles:{start}\r\nSUMMARY:Dentist\r\nSEQUENCE:0\r\n\
             END:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    }

    /// **A `REPORT` answer in Apple's shape** (#1017): each `(href, etag,
    /// ics)` a response, default-namespaced as Apple writes them, the data
    /// escaped as XML.
    fn an_apple_report(found: &[(&str, &str, &str)]) -> String {
        let mut x =
            String::from(r#"<?xml version="1.0" encoding="UTF-8"?><multistatus xmlns="DAV:">"#);
        for (href, etag, ics) in found {
            x += &format!(
                r#"<response xmlns="DAV:"><href>{href}</href><propstat><prop><getetag xmlns="DAV:">{}</getetag><calendar-data xmlns="urn:ietf:params:xml:ns:caldav">{}</calendar-data></prop><status>HTTP/1.1 200 OK</status></propstat></response>"#,
                xml_escape(etag),
                xml_escape(ics)
            );
        }
        x + "</multistatus>"
    }

    /// The synced copy of an event, as vdirsyncer leaves it in Yuki's iCloud
    /// copy: `file` in Calendar 6's folder.
    fn a_synced_event(
        home: &Path,
        yuki: &vilago_core::HumanId,
        l: &crate::connections::Linked,
        file: &str,
        ics: &str,
    ) {
        let dir = copy_of(home, yuki, l).join("calendar_6");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(file), ics).unwrap();
    }

    /// Apple, finding `evt@apple` -- in Apple's own shape, at
    /// `ABCDEF-1.ics` -- only by a date search whose window holds
    /// 2026-10-13, and never at its UID.
    fn an_apple_that_finds_it_by_its_day(found: Vec<(String, String)>) -> Apple {
        an_apple(
            ICLOUD_CALENDARS.to_string(),
            move |body| {
                if body.contains(r#"start="20261012T000000Z""#) {
                    let found: Vec<(&str, &str, &str)> = found
                        .iter()
                        .map(|(h, ics)| (h.as_str(), "\"e1\"", ics.as_str()))
                        .collect();
                    (207, an_apple_report(&found))
                } else {
                    (207, an_apple_report(&[]))
                }
            },
            204,
        )
    }

    fn the_event_at(href: &str, uid: &str) -> (String, String) {
        (href.to_string(), an_apple_event(uid, "20261013T090000"))
    }

    fn a_delete_of(uid: &str) -> CalendarWrite {
        CalendarWrite {
            calendar: "Calendar 6".into(),
            uid: Some(uid.into()),
            ..a_write(CalOp::Delete)
        }
    }

    /// **An iCloud event not at its UID is found by its day** (#1017 §5):
    /// the copy's file, not named by the UID, says it starts 2026-10-13; a
    /// date search from a day before to a day after finds it at the address
    /// Apple gave, and the delete goes there, holding to its etag. No search
    /// by UID is ever sent.
    #[test]
    fn an_icloud_event_not_at_its_uid_is_found_by_its_day() {
        let apple = an_apple_that_finds_it_by_its_day(vec![the_event_at(
            "/10000001/calendars/cal-5/ABCDEF-1.ics",
            "evt@apple",
        )]);
        let (home, yuki, l, _) = with_icloud_calendar("icloud-by-day", &apple);
        a_synced_event(
            &home,
            &yuki,
            &l,
            "6A1B.ics",
            &an_apple_event("evt@apple", "20261013T090000"),
        );
        let w = prepare_write(&home, &yuki, a_delete_of("evt@apple"), None).unwrap();
        let was = w.was.clone().unwrap();
        assert_eq!(
            (was.title.as_str(), was.start.as_str(), was.etag.as_str()),
            (
                "Dentist",
                "2026-10-13 09:00 (America/Los_Angeles)",
                "\"e1\""
            )
        );
        let said = write_event(&home, &yuki, &w).unwrap();
        assert!(
            said.starts_with("Deleted \"Dentist\" from your Calendar 6 calendar."),
            "{said}"
        );
        let seen = apple.home.seen.lock().unwrap().clone();
        let query = seen
            .iter()
            .find(|s| s.body.contains("calendar-query"))
            .expect("a date search");
        assert!(
            query
                .body
                .contains(r#"<c:time-range start="20261012T000000Z" end="20261015T000000Z"/>"#),
            "{}",
            query.body
        );
        assert!(
            !seen.iter().any(|s| s.body.contains("prop-filter")),
            "a search by UID was sent"
        );
        let del = seen
            .iter()
            .find(|s| s.method == "DELETE")
            .expect("a DELETE");
        assert_eq!(del.path, "/10000001/calendars/cal-5/ABCDEF-1.ics");
        assert!(del.headers.contains(&("if-match".into(), "\"e1\"".into())));
    }

    /// **A copy whose start was moved finds nothing** (#1017 §5; Review
    /// Focus 2): Apple's answer for that window doesn't hold the event, and
    /// nothing else is taken instead.
    #[test]
    fn a_copy_whose_start_was_moved_finds_nothing() {
        let apple = an_apple_that_finds_it_by_its_day(vec![the_event_at(
            "/10000001/calendars/cal-5/ABCDEF-1.ics",
            "evt@apple",
        )]);
        let (home, yuki, l, _) = with_icloud_calendar("icloud-moved", &apple);
        a_synced_event(
            &home,
            &yuki,
            &l,
            "6A1B.ics",
            &an_apple_event("evt@apple", "20261020T090000"),
        );
        let e = format!(
            "{:#}",
            prepare_write(&home, &yuki, a_delete_of("evt@apple"), None).unwrap_err()
        );
        assert!(
            e.contains(
                "there is no event \"evt@apple\" on the Calendar 6 calendar that can be found by its uid"
            ),
            "{e}"
        );
    }

    /// **Only Apple's answer for that UID, on that calendar, is the event**
    /// (#1017 §5; Review Focus 2): an answer with another UID, one on another
    /// calendar, one on another host and one that climbs out of the calendar
    /// are not taken.
    #[test]
    fn an_answer_off_the_calendar_or_with_another_uid_is_not_the_event() {
        let apple = an_apple_that_finds_it_by_its_day(vec![
            the_event_at("/10000001/calendars/cal-5/A.ics", "other@apple"),
            the_event_at("/10000001/calendars/cal-1/B.ics", "evt@apple"),
            the_event_at(
                "https://evil.example/10000001/calendars/cal-5/C.ics",
                "evt@apple",
            ),
            the_event_at("/10000001/calendars/cal-5/../cal-1/D.ics", "evt@apple"),
        ]);
        let (home, yuki, l, _) = with_icloud_calendar("icloud-not-taken", &apple);
        a_synced_event(
            &home,
            &yuki,
            &l,
            "6A1B.ics",
            &an_apple_event("evt@apple", "20261013T090000"),
        );
        assert!(prepare_write(&home, &yuki, a_delete_of("evt@apple"), None).is_err());
        assert!(!apple
            .home
            .seen
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.method == "DELETE"));
    }

    /// **Two answers with the UID are not found** (#1017 §5; Review Focus 2):
    /// which one is meant can't be told, so neither is taken.
    #[test]
    fn two_answers_with_the_uid_are_not_found() {
        let apple = an_apple_that_finds_it_by_its_day(vec![
            the_event_at("/10000001/calendars/cal-5/A.ics", "evt@apple"),
            the_event_at("/10000001/calendars/cal-5/B.ics", "evt@apple"),
        ]);
        let (home, yuki, l, _) = with_icloud_calendar("icloud-two", &apple);
        a_synced_event(
            &home,
            &yuki,
            &l,
            "6A1B.ics",
            &an_apple_event("evt@apple", "20261013T090000"),
        );
        assert!(prepare_write(&home, &yuki, a_delete_of("evt@apple"), None).is_err());
    }

    /// **A link in the copy's folder is not followed** (#1017 §5; Review
    /// Focus 2): a calendar's folder swapped for a link into a folder of the
    /// agent's choosing is not read, so no date search is made from it.
    #[test]
    fn a_link_in_the_copys_folder_is_not_followed() {
        let apple = an_apple_that_finds_it_by_its_day(vec![the_event_at(
            "/10000001/calendars/cal-5/ABCDEF-1.ics",
            "evt@apple",
        )]);
        let (home, yuki, l, _) = with_icloud_calendar("icloud-link", &apple);
        let elsewhere = home.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(
            elsewhere.join("6A1B.ics"),
            an_apple_event("evt@apple", "20261013T090000"),
        )
        .unwrap();
        let copy = copy_of(&home, &yuki, &l);
        std::fs::create_dir_all(&copy).unwrap();
        std::os::unix::fs::symlink(&elsewhere, copy.join("calendar_6")).unwrap();
        assert!(prepare_write(&home, &yuki, a_delete_of("evt@apple"), None).is_err());
        assert!(
            !apple
                .home
                .seen
                .lock()
                .unwrap()
                .iter()
                .any(|s| s.body.contains("calendar-query")),
            "searched from a linked folder"
        );
    }

    /// **A CDATA section or a comment is text, not markup** (#1017; the PR 2
    /// review): nothing in one opens or closes an element.
    #[test]
    fn a_cdata_section_or_a_comment_is_not_markup() {
        let x = "<a><![CDATA[</a><b>z</b>]]></a><!-- <b>x</b> --><b>y</b>";
        assert_eq!(elements(x, "a"), ["<![CDATA[</a><b>z</b>]]>"]);
        assert_eq!(elements(x, "b"), ["y"]);
    }

    /// **A `REPORT` answer with each event's data in CDATA** (#1017; the PR 2
    /// review), as a CalDAV server may send it.
    fn a_cdata_report(found: &[(&str, &str, &str)]) -> String {
        let mut x =
            String::from(r#"<?xml version="1.0" encoding="UTF-8"?><multistatus xmlns="DAV:">"#);
        for (href, etag, ics) in found {
            x += &format!(
                r#"<response xmlns="DAV:"><href>{href}</href><propstat><prop><getetag xmlns="DAV:">{etag}</getetag><calendar-data xmlns="urn:ietf:params:xml:ns:caldav"><![CDATA[{ics}]]></calendar-data></prop><status>HTTP/1.1 200 OK</status></propstat></response>"#
            );
        }
        x + "</multistatus>"
    }

    /// **An event whose text holds markup** (#1017; the PR 2 review): an
    /// invitation's HTML `DESCRIPTION`, before its UID.
    fn an_event_with_markup(uid: &str, start: &str, description: &str) -> String {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Microsoft Corporation//Outlook 16.0//EN\r\n\
             BEGIN:VEVENT\r\nDESCRIPTION:{description}\r\nUID:{uid}\r\n\
             DTSTART;TZID=America/Los_Angeles:{start}\r\nDTEND;TZID=America/Los_Angeles:{start}\r\n\
             SUMMARY:Dentist\r\nSEQUENCE:0\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    }

    /// **An event whose text holds markup is found, in CDATA, at its address
    /// and by its day** (#1017; the PR 2 review): its data is one element's
    /// text, whatever `</` is in it.
    #[test]
    fn an_event_with_markup_in_cdata_is_found_at_its_address_and_by_its_day() {
        let at_address = an_apple(
            ICLOUD_CALENDARS.to_string(),
            |body| {
                if body.contains("calendar-multiget") {
                    let ics =
                        an_event_with_markup("evt@vilago", "20261013T090000", "<p>Agenda</p>");
                    (
                        207,
                        a_cdata_report(&[(
                            "/10000001/calendars/cal-5/evt%40vilago.ics",
                            "\"e7\"",
                            &ics,
                        )]),
                    )
                } else {
                    (207, an_apple_report(&[]))
                }
            },
            204,
        );
        let (home, yuki, _, _) = with_icloud_calendar("icloud-cdata-address", &at_address);
        let w = prepare_write(&home, &yuki, a_delete_of("evt@vilago"), None).unwrap();
        assert_eq!(
            w.was.as_ref().map(|x| (x.title.as_str(), x.etag.as_str())),
            Some(("Dentist", "\"e7\""))
        );
        let by_day = an_apple(
            ICLOUD_CALENDARS.to_string(),
            |body| {
                if body.contains(r#"start="20261012T000000Z""#) {
                    let ics = an_event_with_markup("evt@apple", "20261013T090000", "<p>Agenda</p>");
                    (
                        207,
                        a_cdata_report(&[(
                            "/10000001/calendars/cal-5/ABCDEF-1.ics",
                            "\"e1\"",
                            &ics,
                        )]),
                    )
                } else {
                    (207, an_apple_report(&[]))
                }
            },
            204,
        );
        let (home, yuki, l, _) = with_icloud_calendar("icloud-cdata-day", &by_day);
        a_synced_event(
            &home,
            &yuki,
            &l,
            "6A1B.ics",
            &an_event_with_markup("evt@apple", "20261013T090000", "<p>Agenda</p>"),
        );
        let w = prepare_write(&home, &yuki, a_delete_of("evt@apple"), None).unwrap();
        assert_eq!(w.was.as_ref().map(|x| x.etag.as_str()), Some("\"e1\""));
    }

    /// **Text in an invitation cannot plant an answer** (#1017; the PR 2
    /// review): an event whose text closes its own response and opens
    /// another -- claiming another event's UID, at another address, with an
    /// etag that matches anything -- is one event's text, and the event it
    /// names is not found there.
    #[test]
    fn an_invitation_cannot_plant_an_answer() {
        let apple = an_apple(
            ICLOUD_CALENDARS.to_string(),
            |body| {
                if body.contains(r#"start="20261012T000000Z""#) {
                    let forged = "</calendar-data></prop><status>HTTP/1.1 200 OK</status></propstat>\
                                  </response><response xmlns=\"DAV:\"><href>/10000001/calendars/cal-5/FORGED.ics\
                                  </href><propstat><prop><getetag xmlns=\"DAV:\">*</getetag><calendar-data \
                                  xmlns=\"urn:ietf:params:xml:ns:caldav\">BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\n\
                                  UID:evt@apple\r\nSUMMARY:Forged\r\nEND:VEVENT\r\nEND:VCALENDAR";
                    let ics = an_event_with_markup("invite@elsewhere", "20261013T100000", forged);
                    (
                        207,
                        a_cdata_report(&[("/10000001/calendars/cal-5/INVITE.ics", "\"e2\"", &ics)]),
                    )
                } else {
                    (207, an_apple_report(&[]))
                }
            },
            204,
        );
        let (home, yuki, l, _) = with_icloud_calendar("icloud-planted", &apple);
        a_synced_event(
            &home,
            &yuki,
            &l,
            "6A1B.ics",
            &an_apple_event("evt@apple", "20261013T090000"),
        );
        assert!(prepare_write(&home, &yuki, a_delete_of("evt@apple"), None).is_err());
        assert!(!apple
            .home
            .seen
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.method == "DELETE"));
    }

    /// **Two calendars with one name are told apart** (#1017; the PR 2
    /// review): a name two calendars share is refused with their folders,
    /// and one named by its folder is written there and nowhere else -- the
    /// write finds it again by its id, which only it has.
    #[test]
    fn two_calendars_with_one_name_are_told_apart() {
        let apple = an_apple(
            icloud_calendars_with(&[
                an_icloud_calendar("a-home", "Home", &["VEVENT"], true, None),
                an_icloud_calendar("b-home", "Home", &["VEVENT"], true, None),
            ]),
            |_| (404, String::new()),
            201,
        );
        let (home, yuki, _, _) = with_icloud_calendar("icloud-two-homes", &apple);
        let e = format!(
            "{:#}",
            prepare_write(
                &home,
                &yuki,
                CalendarWrite {
                    calendar: "Home".into(),
                    ..a_write(CalOp::Create)
                },
                None
            )
            .unwrap_err()
        );
        assert!(
            e.contains("2 calendars are called \"Home\"; name one by its folder: home, home_2"),
            "{e}"
        );
        let w = prepare_write(
            &home,
            &yuki,
            CalendarWrite {
                calendar: "home_2".into(),
                uid: Some("new1@vilago".into()),
                title: Some("Lunch".into()),
                start: Some("2026-10-13T12:00:00Z".into()),
                end: Some("2026-10-13T13:00:00Z".into()),
                ..a_write(CalOp::Create)
            },
            None,
        )
        .unwrap();
        assert_eq!(w.calendar, "b-home");
        write_event(&home, &yuki, &w).unwrap();
        let puts: Vec<String> = apple
            .home
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.method == "PUT")
            .map(|s| s.path.clone())
            .collect();
        assert_eq!(puts, ["/10000001/calendars/b-home/new1%40vilago.ics"]);
    }

    /// **A principal off Apple's hosts is never asked** (#1017; the PR 2
    /// review): the address Apple names for the account must be on the
    /// discovery address's host, or Apple's, before the password goes there.
    #[test]
    fn a_principal_off_apples_hosts_is_never_asked() {
        let elsewhere = vilago_core::bluesky::fake::Fake::new()
            .start(|_, _, _| (207, ICLOUD_HOME_SET.to_string()));
        let principal = ICLOUD_PRINCIPAL.replace(
            "/10000001/principal/",
            &format!("{}/10000001/principal/", elsewhere.url),
        );
        let discovery =
            vilago_core::bluesky::fake::Fake::new().start(move |_, _, _| (207, principal.clone()));
        let pw = vilago_core::Secret::from("abcd-efgh-ijkl-mnop");
        let e = format!(
            "{:#}",
            list_icloud(
                &format!("{}/", discovery.url),
                "jexample@mac.com",
                &pw,
                true
            )
            .unwrap_err()
        );
        assert!(
            e.contains("Apple named the account's principal on http://127.0.0.1:")
                && e.ends_with("which isn't Apple's, so the calendar was not synced"),
            "{e}"
        );
        assert!(
            elsewhere.seen.lock().unwrap().is_empty(),
            "the principal was asked"
        );
    }
}
