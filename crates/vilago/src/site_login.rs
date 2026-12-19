//! **`site_login`, as the harness answers it** (#1110; agent-driven logins,
//! LLD 2026-10-24, Yuki's redesign). The agent logs in itself, in its own
//! browser, reading each page as a person does; the harness keeps the
//! password and the session, and never drives a page. Its actions:
//! - `open`: the kept session into this turn's browsers, if there is one,
//!   and the username, the login page, and how to log in;
//! - `password`: the password typed into the one focused password box, on
//!   the login's own site ([`vilago_browser::fill`]), never shown;
//! - `code`: the site's sign-in code, inside the turn: looked for in the
//!   person's mail every 30 seconds, and asked of them on their own Board
//!   (#1232's typed code) only if it doesn't come (Yuki, 2026-11-24);
//! - `keep`: the site's own cookies, kept for later turns;
//! - `failed`: the person told in their own one-to-one, and Setup shows it;
//!   nothing is held.
//!
//! Before each: the login for the site; where logins work (the container,
//! Landlock ABI 9); only-you agents (Yuki, 2026-10-21). The browser's own
//! rules -- only-turn, a browser open, gate 2 -- are the host's.
//!
//! Each action is a line in the login's use log. None holds a password, a
//! code or a cookie.

use crate::sites::{self, Failure};
use crate::typed_codes;
use std::path::Path;
use vilago_browser::cookies::{self, Cookie};
use vilago_browser::fill::{NotFilled, Site};
use vilago_browser::storage::{Origin, Put};
use vilago_core::{now, AgentId, HumanId, InstanceKey};
use vilago_tools::SiteAction;

/// **`instance` runs a turn that can run a program for someone other than
/// its person** (Yuki, 2026-10-21, only-you agents). The mark is the host's,
/// kept under the lock its only-turn rule takes, so `load_session` reads it
/// in order with the turns (the final review of 2b-3, I1).
pub(crate) fn worked_for_another(home: &Path, instance: &str) {
    vilago_browser::host::worked_for_another(home, instance)
}

/// Whether `instance` has worked for its person alone since the harness
/// started.
pub(crate) fn only_theirs(home: &Path, instance: &str) -> bool {
    vilago_browser::host::only_theirs(home, instance)
}

/// **What a routed agent with no harness browser is told** (Yuki,
/// 2026-10-23): its commands run in `run`'s sandbox, and a browser it opens
/// there is its own. One with the harness's shims (#1205) has the harness's.
const ROUTED: &str = "Refused: a website login goes only into a browser the harness starts, and this turn on a routed provider has none. An agent on Claude Code or Codex can use it. Don't ask again in this turn.";

const WORKED_FOR_ANOTHER: &str = "Refused: this agent has worked for someone else since the harness last started, so it can't use website logins. An agent only its person talks to can.";

/// **How to log in**, as `open` tells every agent, whatever its runtime;
/// [`NEXT`] ends it.
const HOW: &str = "To log in: type the username yourself. When the site sends a sign-in code, call site_login with action \"code\": the harness looks for it in your person's mail every 30 seconds, and asks them only if it doesn't come. Do it in this same turn, never in chat: this turn's browser closes when the turn ends, and the half-done login with it. They're asked in their chat with you, and reply there with it. A code from an earlier turn is spent: each login sends a new one. For the password, click into the password box, then call site_login with action \"password\": the harness types it, and you never see it. Then submit, and look at the page.";

/// **What ends a login**, as `open`, `password` and a typed `code` each end,
/// so the agent reads it where it's next needed (#t71: an agent that only
/// closed its task row after the password left Setup unshown, and a refused
/// password free to be typed again by the next turn).
const NEXT: &str = "Logged in: call action \"keep\", so later turns start logged in. The site refused the username or password: call action \"failed\" with kind \"refused\" and the site's words, and don't try again. Something else stopped you: action \"failed\" with kind \"other\". Call \"failed\" even if you also say so on a task row: Setup shows only what it reports, and a refused password is typed again until it's reported.";

/// **How long a code is waited for**, inside the turn: the person sees the
/// ask on their Board, gets the code, and types it.
pub(crate) const CODE_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// **How often the person's mail is looked in for a code** while one is
/// waited for (Yuki, 2026-11-24: "every 30 seconds").
pub(crate) const MAIL_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// **How long the mail is looked in before the person is asked**, in
/// seconds from a turn's first `code` for the site (Yuki, 2026-11-24: ask only
/// if the code doesn't arrive): about two calls' worth. Sites' codes mostly
/// last 5 to 10 minutes.
pub(crate) const MAIL_ALONE: u64 = 240;

/// **How long before a turn's first `code` its mail may have come**, in
/// seconds: the site sent it when the agent asked for it, before the call.
const SENT_BEFORE: u64 = 600;

/// How long a turn's looks for a site's code are kept, in seconds.
const LOOKS_KEPT: u64 = 3600;

/// **The longest a call's first look in the mail is waited for** (j2's
/// review of #1991, B1): a reader that hangs mustn't take the person's
/// time to answer. Each later look ends at the next tick.
pub(crate) const FIRST_LOOK: std::time::Duration = std::time::Duration::from_secs(15);

/// **The longest one ask can take** (deploy's review of #1212, 6): a code's
/// wait, and the time to post its ask. Every runtime waits at least this for
/// a tool call: Claude Code before it moves one to the background, codex
/// before it gives up, and a routed turn's phase.
pub(crate) const LONGEST_ASK: std::time::Duration =
    std::time::Duration::from_secs(CODE_WAIT.as_secs() + 30);

/// The most of the site's words a failure keeps, in characters.
pub(crate) const SAID_MAX: usize = 200;

/// Whether a turn's browsers could take a login now, without taking one
/// (`host::can_take_session`).
pub(crate) type Ready<'a> = &'a dyn Fn(&Path, &str, &str) -> anyhow::Result<()>;

/// Puts a login's cookies into a turn's browsers (`host::load_session`).
pub(crate) type LoadSession<'a> = &'a dyn Fn(&Path, &str, &str, &[Cookie]) -> anyhow::Result<usize>;

/// Types a password into a turn's focused password box on a site
/// (`host::fill_password`).
pub(crate) type Fill<'a> =
    &'a dyn Fn(&Path, &str, &str, &Site<'_>, &str) -> anyhow::Result<Result<String, NotFilled>>;

/// Reads a site's own cookies from a turn's browsers (`host::site_cookies`).
pub(crate) type SiteCookies<'a> =
    &'a dyn Fn(&Path, &str, &str, &Site<'_>) -> anyhow::Result<Vec<Cookie>>;

/// Reads a site's own local storage from a turn's browsers
/// (`host::site_storage`).
pub(crate) type SiteStorage<'a> =
    &'a dyn Fn(&Path, &str, &str, &Site<'_>) -> anyhow::Result<Vec<Origin>>;

/// Puts a login's kept local storage into a turn's browsers, and answers
/// what went in, and what a browser didn't take (`host::load_storage`).
pub(crate) type LoadStorage<'a> =
    &'a dyn Fn(&Path, &str, &str, &Site<'_>, &[Origin]) -> anyhow::Result<Put>;

/// **The most local storage a login keeps** (t71), keys and values, in
/// bytes. GameChanger's web.gc.com holds about 0.6 MB.
pub(crate) const STORAGE_MAX: usize = 4 << 20;

/// **What of `got` fits under [`STORAGE_MAX`]**, each origin whole, in
/// order, and the origins left out.
fn within_cap(got: Vec<Origin>) -> (Vec<Origin>, Vec<String>) {
    let (mut kept, mut left, mut total) = (Vec::new(), Vec::new(), 0);
    for o in got {
        if total + o.size() > STORAGE_MAX {
            left.push(o.origin);
        } else {
            total += o.size();
            kept.push(o);
        }
    }
    (kept, left)
}

/// **A picture of where the login got to**, from a turn's browsers, base64
/// as Chrome gives it (`host::site_screenshot`): for the person alone.
pub(crate) type Picture<'a> =
    &'a dyn Fn(&Path, &str, &str, &Site<'_>) -> anyhow::Result<Option<String>>;

/// The largest picture of a login sent, in bytes: a page's JPEG is a few
/// hundred KB.
const PICTURE_MAX: usize = 8 << 20;

/// **A wait for a code the person gives** ([`typed_codes::Wait`]), as
/// [`code`] reads it between looks in their mail.
pub(crate) trait Waiting {
    /// What came by `by`, leaving it open when nothing did.
    fn came_by(&self, by: std::time::Instant) -> Option<typed_codes::Came>;
    /// What came by `by`, closing it to anything later.
    fn first(&self, by: std::time::Instant) -> Option<typed_codes::Came>;
    /// The code came by mail: closed, and the person told if they were
    /// asked.
    fn came_by_mail(&self) {}
}

impl Waiting for typed_codes::Wait {
    fn came_by(&self, by: std::time::Instant) -> Option<typed_codes::Came> {
        typed_codes::Wait::came_by(self, by)
    }
    fn first(&self, by: std::time::Instant) -> Option<typed_codes::Came> {
        typed_codes::Wait::first(self, by)
    }
    fn came_by_mail(&self) {
        typed_codes::Wait::came_by_mail(self)
    }
}

/// Opens a wait for the person's sign-in code, for so long, held or asked
/// ([`ask_code`]).
pub(crate) type AskCode<'a> = &'a dyn Fn(
    &Path,
    &HumanId,
    &InstanceKey,
    &str,
    bool,
    std::time::Duration,
) -> Box<dyn Waiting + 'a>;

/// What a look in the person's mail found: `None` when none of theirs is
/// linked.
pub(crate) type Mailed = anyhow::Result<Option<Vec<vilago_integrations::mail_read::NewMail>>>;

/// Looks in a person's mail for a site's code: the site, since when, and
/// the mail already given the agent ([`mail_read::code_mail`]). A `fn`, so a
/// look runs on a thread of its own and a slow one is left behind.
///
/// [`mail_read::code_mail`]: vilago_integrations::mail_read::code_mail
pub(crate) type LookMail = fn(&Path, &HumanId, &str, u64, &[String]) -> Mailed;

/// **Why a code's mail may not have come** (#2012): a line for each of the
/// person's mail accounts the reader is copying again, when mail since a
/// given time may be missing ([`mail_read::copying_lines`]).
///
/// [`mail_read::copying_lines`]: vilago_integrations::mail_read::copying_lines
pub(crate) type MailMissing = fn(&Path, &HumanId) -> Vec<String>;

/// What a turn asks, and of whom.
pub(crate) struct Asked<'a> {
    pub(crate) home: &'a Path,
    pub(crate) person: &'a HumanId,
    pub(crate) instance: &'a str,
    pub(crate) agent: &'a str,
    /// The key its browsers are kept under (`host::turn_key`).
    pub(crate) key: &'a str,
    pub(crate) row: Option<&'a str>,
    pub(crate) from: &'a str,
    /// The room the turn is in, where an ask to add a login goes (#1201).
    pub(crate) conv: &'a vilago_core::ConvId,
    pub(crate) site: &'a str,
    pub(crate) action: &'a SiteAction,
    /// **The turn's browser isn't one the harness starts**: a routed turn
    /// without the harness's shims (Yuki, 2026-10-23).
    pub(crate) routed: bool,
}

/// What the answer depends on. The harness's own are [`answer_here`]'s; a
/// test gives its own.
pub(crate) struct Deps<'a> {
    pub(crate) abi: i64,
    /// The harness runs Chrome here: only in its container.
    pub(crate) here: bool,
    pub(crate) ready: Ready<'a>,
    pub(crate) load: LoadSession<'a>,
    pub(crate) fill: Fill<'a>,
    pub(crate) cookies: SiteCookies<'a>,
    pub(crate) storage: SiteStorage<'a>,
    pub(crate) load_storage: LoadStorage<'a>,
    pub(crate) code: AskCode<'a>,
    pub(crate) mail: LookMail,
    pub(crate) missing: MailMissing,
    /// [`MAIL_EVERY`], [`CODE_WAIT`], [`FIRST_LOOK`] and [`MAIL_ALONE`]: a
    /// test's are short.
    pub(crate) every: std::time::Duration,
    pub(crate) wait: std::time::Duration,
    pub(crate) first_look: std::time::Duration,
    pub(crate) alone: u64,
    pub(crate) shot: Picture<'a>,
    pub(crate) now: u64,
}

/// What an action came to: the agent's words, and the use log's line,
/// which never holds a code.
struct Done {
    said: String,
    logged: String,
}

/// **The answer to `site_login`**, in words for the agent.
///
/// **Refused or failed, it says so** (#1217): each refusal is made where it
/// is decided, so its code is its reason, and the turn's guard counts an
/// agent asking again and again.
pub(crate) fn answer(a: &Asked<'_>, d: &Deps<'_>) -> anyhow::Result<String> {
    // **No login for the site** (#1201): the person is asked to add one, on
    // their Tasks card, once every rule an action keeps passes, so no row is
    // raised for a turn that couldn't use it.
    let Some(login) = sites::find(a.home, a.person, a.site) else {
        if rules(a, d).is_err() {
            return Err(vilago_tools::refused(format!(
                "There's no website login for {}. One can be added in Setup.",
                a.site.trim()
            )));
        }
        return crate::site_asks::ask(a.home, a.person, a.agent, a.conv, a.row, a.site);
    };
    let done = act(a, d, &login);
    let _ = sites::log_use(
        a.home,
        a.person,
        &login.id,
        &sites::Use {
            at: d.now,
            agent: a.agent.to_string(),
            row: a.row.map(str::to_string),
            from: a.from.to_string(),
            outcome: match &done {
                Ok(d) => d.logged.clone(),
                Err(e) => format!("{e:#}"),
            },
        },
    );
    done.map(|d| d.said)
}

/// **The rules every action keeps**: a browser the harness starts, a place
/// where logins work, and an agent only its person talks to.
fn rules(a: &Asked<'_>, d: &Deps<'_>) -> anyhow::Result<()> {
    if a.routed {
        return Err(vilago_tools::refused(ROUTED));
    }
    where_logins_work(d.here, d.abi).map_err(|e| vilago_tools::refused(e.as_str()))?;
    if !only_theirs(a.home, a.instance) {
        return Err(vilago_tools::refused(WORKED_FOR_ANOTHER));
    }
    Ok(())
}

/// One action, after the rules every action keeps.
fn act(a: &Asked<'_>, d: &Deps<'_>, login: &sites::Login) -> anyhow::Result<Done> {
    rules(a, d)?;
    match a.action {
        SiteAction::Open => open(a, d, login),
        SiteAction::Password => password(a, d, login),
        SiteAction::Code => code(a, d, login),
        SiteAction::Keep => keep(a, d, login),
        SiteAction::Failed { refused, said } => failed(
            a,
            d,
            login,
            if *refused {
                Failure::Refused
            } else {
                Failure::Other
            },
            said,
        ),
    }
}

/// **Where website logins work at all**: in the harness's container, where
/// the turns' browsers are the harness's, and at Landlock ABI 9 or later
/// (gate 1, #1120).
fn where_logins_work(here: bool, abi: i64) -> Result<(), String> {
    if !here {
        return Err("Refused: website logins work only where the harness runs its browsers, in its container.".into());
    }
    if abi < vilago_sandbox::ABI_RESOLVE_UNIX {
        return Err(format!(
            "Refused: website logins need Landlock ABI {} on this machine, and it has {}. They come with #1120.",
            vilago_sandbox::ABI_RESOLVE_UNIX,
            abi
        ));
    }
    Ok(())
}

/// The login's site's host, as the agent is told it.
fn host(login: &sites::Login) -> String {
    cookies::host_of(&login.url)
}

/// **The hosts a login's password may go to**: its login page's, and those
/// it's known to land on (I3). [`Site::holds`] takes the rest of the site by
/// its registrable domain, as Chrome reckons it.
fn site_hosts(login: &sites::Login) -> Vec<String> {
    let mut hosts = vec![host(login)];
    for o in &login.own {
        let h = cookies::host_of(o);
        if !h.is_empty() && !hosts.contains(&h) {
            hosts.push(h);
        }
    }
    hosts
}

/// **`open`**: the kept session into this turn's browsers, if one is kept,
/// and how to log in. The harness never logs in.
fn open(a: &Asked<'_>, d: &Deps<'_>, login: &sites::Login) -> anyhow::Result<Done> {
    // The only-turn rule, a browser open and gate 2, before anything goes in.
    (d.ready)(a.home, a.instance, a.key)
        .map_err(|e| vilago_tools::refused(format!("Refused: {e:#}.")))?;
    let kept = sites::session(a.home, a.person, &login.id);
    let put = if cookies::all_expired(&kept, d.now as f64) {
        0
    } else {
        // Only while the login is still kept, under the store's lock (#1172's
        // review, R2): a Remove meanwhile deletes it under the same lock,
        // then ends the person's session-holding browsers.
        sites::while_kept(a.home, a.person, &login.id, || {
            (d.load)(a.home, a.instance, a.key, &kept)
        })
        .unwrap_or_else(|| Err(anyhow::anyhow!("the login was removed")))
        .map_err(|e| vilago_tools::refused(format!("Refused: {e:#}.")))?
    };
    // **Its kept local storage** (t71), into a page on each kept origin, under
    // the same lock. One no page is on is named, so the agent opens it and
    // calls again (deploy's review, 2).
    let stored = sites::storage(a.home, a.person, &login.id);
    let hosts = site_hosts(login);
    // **What didn't go back, and why** (deploy's review of #1264, N1, N2): no
    // page on it, or the browser didn't take it. A browser that fails
    // altogether leaves what went in, and the rest of the answer, said.
    let (restored, not_taken, why) = if stored.is_empty() {
        (Vec::new(), Vec::new(), String::new())
    } else {
        match sites::while_kept(a.home, a.person, &login.id, || {
            (d.load_storage)(a.home, a.instance, a.key, &Site { hosts: &hosts }, &stored)
        }) {
            None => return Err(vilago_tools::refused("Refused: the login was removed.")),
            Some(Ok(p)) => (p.put, p.refused, "the browser didn't take it".to_string()),
            Some(Err(e)) => (
                Vec::new(),
                stored.iter().map(|o| o.origin.clone()).collect(),
                format!("{e:#}"),
            ),
        }
    };
    let missing: Vec<&str> = stored
        .iter()
        .map(|o| o.origin.as_str())
        .filter(|o| !restored.iter().any(|r| r == o) && !not_taken.iter().any(|r| r == o))
        .collect();
    let went_in = put > 0 || !restored.is_empty();
    let session = if went_in {
        "Its kept session is in this turn's browser: reload the site's page. If it still asks you to log in, the session has ended: log in as below."
    } else if !missing.is_empty() || !not_taken.is_empty() {
        "Its kept session isn't in this turn's browser yet."
    } else {
        "No session is kept for it: log in as below."
    };
    let mut missing_line = String::new();
    if !missing.is_empty() {
        missing_line += &format!(
            "\nIts kept storage for {} wasn't put back: no page of this turn is on it. Open it, call site_login again, then reload.",
            missing.join(", ")
        );
    }
    if !not_taken.is_empty() {
        missing_line += &format!(
            "\nIts kept storage for {} couldn't be put back: {why}. Call site_login again, then reload; if it still can't, log in as below.",
            not_taken.join(", ")
        );
    }
    // **Tokens a site refreshes** (deploy's review, 4): kept only when the
    // agent keeps again, never at the turn's end, when its browser closes.
    let again = if went_in {
        "\nIf you use the site, call action \"keep\" again before you finish: it may have refreshed its sign-in."
    } else {
        ""
    };
    let s = sites::state(a.home, a.person, &login.id);
    let refused = if sites::password_refused(&s) {
        format!(
            "\nThe site refused this login's username or password last time{}{}; your person was told. The password won't be typed again until they change it in Setup.",
            if s.at > 0 { format!(" ({})", ago(d.now, s.at)) } else { String::new() },
            if s.why.is_empty() { String::new() } else { format!(": \"{}\"", s.why) }
        )
    } else {
        String::new()
    };
    // The username's words are [`USERNAME_IS`] and [`USERNAME_END`], which
    // [`username_hidden`] finds for the log.
    Ok(Done {
        said: format!(
            "Your person's login for {}: the username is {}, and the login page is {}. {session}{missing_line}\n{HOW} {NEXT}{again}{refused}",
            host(login),
            login.account,
            login.url
        ),
        logged: if went_in {
            "its kept session went into this turn's browser".into()
        } else if !missing.is_empty() || !not_taken.is_empty() {
            "its kept storage didn't go in".into()
        } else {
            "told how to log in".into()
        },
    })
}

/// How long ago `at` was, from `now`, in words.
fn ago(now: u64, at: u64) -> String {
    let m = now.saturating_sub(at) / 60;
    match m {
        0 => "just now".into(),
        1..=59 => format!("{m} minutes ago"),
        60..=1439 => format!("{} hours ago", m / 60),
        _ => format!("{} days ago", m / 1440),
    }
}

/// **`password`**: the login's password into the one focused password box
/// of this turn's browsers, on its own site, under the fill's guard. Not
/// once the site refused it, until the person changes it (the lockout, Yuki
/// 2026-10-25). The answer never holds it, nor its length.
fn password(a: &Asked<'_>, d: &Deps<'_>, login: &sites::Login) -> anyhow::Result<Done> {
    if sites::password_refused(&sites::state(a.home, a.person, &login.id)) {
        return Err(vilago_tools::refused(
            "Refused: the site refused this login's username or password last time, and it isn't typed again until your person changes it in Setup, since sites lock an account after a few. They were told.",
        ));
    }
    let pw = sites::password(a.home, a.person, &login.id)
        .map_err(|_| vilago_tools::refused("Refused: this login's password can't be read."))?;
    let hosts = site_hosts(login);
    let filled = (d.fill)(a.home, a.instance, a.key, &Site { hosts: &hosts }, &pw)
        .map_err(|e| vilago_tools::refused(format!("Refused: {e:#}.")))?;
    match filled {
        Ok(origin) => {
            let typed = format!(
                "Typed the password into the password box on {}.",
                cookies::host_of(&origin)
            );
            Ok(Done {
                said: format!("{typed} Submit the form, then look at the page. {NEXT}"),
                logged: typed,
            })
        }
        Err(why) => Err(vilago_tools::refused(format!("Not typed: {why}."))),
    }
}

/// **A turn's looks in its person's mail for a site's code** (Yuki,
/// 2026-11-24), by the turn's browser key and the site: when its first
/// `code` was, and the mail already given the agent. In memory, as a code's
/// wait is, and dropped after [`LOOKS_KEPT`].
#[derive(Default)]
struct Looks(std::sync::Mutex<std::collections::HashMap<(String, String), Look>>);

#[derive(Clone)]
struct Look {
    first: u64,
    seen: Vec<String>,
}

fn looks(
    home: &Path,
) -> std::sync::MutexGuard<'static, std::collections::HashMap<(String, String), Look>> {
    vilago_core::install::Install::of(home)
        .get::<Looks>()
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// **The turn's look for `site`**, begun now if it wasn't.
fn look_of(home: &Path, turn: &str, site: &str, now: u64) -> Look {
    let mut all = looks(home);
    all.retain(|_, l| l.first + LOOKS_KEPT > now);
    all.entry((turn.to_string(), site.to_string()))
        .or_insert(Look {
            first: now,
            seen: Vec::new(),
        })
        .clone()
}

/// **One look in the person's mail**, by `by`: on a thread of its own, left
/// to finish when it's late, so a slow reader can't hold the call past its
/// deadline. `None` when late.
fn look_by(
    d: &Deps<'_>,
    a: &Asked<'_>,
    site: &str,
    since: u64,
    seen: &[String],
    by: std::time::Instant,
) -> Option<Mailed> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (look, home, person, site, seen) = (
        d.mail,
        a.home.to_path_buf(),
        a.person.clone(),
        site.to_string(),
        seen.to_vec(),
    );
    std::thread::spawn(move || {
        let _ = tx.send(look(&home, &person, &site, since, &seen));
    });
    rx.recv_timeout(by.saturating_duration_since(std::time::Instant::now()))
        .ok()
}

/// **`code`**: the site's sign-in code, inside the turn (Yuki, 2026-11-24:
/// "check mail every 30 seconds until the code comes, type the code in
/// itself, and ask Yuki only if none arrives"). The person's mail is looked in
/// at once and every [`MAIL_EVERY`]; a mail that may hold it is given the
/// agent by its id, to read and type in. Before [`MAIL_ALONE`] has passed
/// since the turn's first `code` for the site, nothing is asked and the
/// wait is held, though a code the person gives unasked is taken; the agent
/// is told to call again, since one call lasts at most [`CODE_WAIT`]. After
/// it, or with no mail linked or readable, the person is asked on their own
/// one-to-one with this agent, and the mail is still looked in. Codes
/// needn't be hidden (Yuki), so the agent is given one; the use log isn't.
/// None in time, or the person can't get it now, is a failure of the other
/// kind, told to them (deploy's review of the LLD, b).
fn code(a: &Asked<'_>, d: &Deps<'_>, login: &sites::Login) -> anyhow::Result<Done> {
    use std::time::{Duration, Instant};
    let key = InstanceKey {
        human: a.person.clone(),
        agent: AgentId(a.agent.to_string()),
    };
    let site = host(login);
    let look = look_of(a.home, a.key, &site, d.now);
    let since = look.first.saturating_sub(SENT_BEFORE);
    let start = Instant::now();
    let mut end = start + d.wait;
    // A first look that's late is one that didn't read: the person is asked.
    let first = look_by(
        d,
        a,
        &site,
        since,
        &look.seen,
        (start + d.first_look).min(end),
    );
    if let Some(Ok(Some(m))) = &first {
        if !m.is_empty() {
            return Ok(mailed(a, &site, m));
        }
    }
    // **Linked, and read**: the person isn't asked yet. Linked and not read
    // now: they are, and the mail is still looked in.
    let linked = !matches!(first, Some(Ok(None)));
    let read = matches!(first, Some(Ok(Some(_))));
    let ask_at = look.first + d.alone;
    let held = read && d.now < ask_at;
    if held {
        end = end.min(start + Duration::from_secs(ask_at - d.now));
    }
    let wait = (d.code)(
        a.home,
        a.person,
        &key,
        &site,
        held,
        end.saturating_duration_since(Instant::now()),
    );
    let mut looked = 1;
    loop {
        let next = (Instant::now() + d.every).min(end);
        if let Some(c) = wait.came_by(next) {
            return given(c);
        }
        // A wait that answers early, as a test's may, waits out the tick.
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        if Instant::now() >= end {
            break;
        }
        if !linked {
            continue;
        }
        looked += 1;
        let seen = looks(a.home)
            .get(&(a.key.to_string(), site.clone()))
            .map_or_else(Vec::new, |l| l.seen.clone());
        let tick = (Instant::now() + d.every).min(end);
        match look_by(d, a, &site, since, &seen, tick) {
            Some(Ok(Some(m))) if !m.is_empty() => {
                wait.came_by_mail();
                return Ok(mailed(a, &site, &m));
            }
            Some(Err(e)) => eprintln!(
                "vilago: {}'s login to {site}: their mail wasn't looked in for its code: {e:#}",
                a.person.0
            ),
            _ => {}
        }
    }
    // **Why it may not have come** (#2012): the reader copying a mailbox
    // again, so new mail isn't there yet.
    let missing = || {
        (d.missing)(a.home, a.person)
            .iter()
            .map(|l| format!(" {l}"))
            .collect::<String>()
    };
    match wait.first(Instant::now()) {
        Some(c) => given(c),
        None if held => Ok(Done {
            said: format!(
                "No mail with the code has come yet: your person's mail was looked in {looked} times, every {} seconds. Call site_login with action \"code\" again now, to keep looking. Don't ask your person yourself: if it doesn't come within about {} minutes, they're asked.{}",
                d.every.as_secs(),
                d.alone.div_ceil(60),
                missing(),
            ),
            logged: "a code was looked for in the mail, and none has come yet".into(),
        }),
        None => {
            told(
                a,
                d,
                login,
                Failure::Other,
                "no sign-in code was given in time",
            );
            Err(vilago_tools::refused(format!(
                "No code came in time. Your person has been told the login didn't go through.{}",
                missing()
            )))
        }
    }
}

/// **Mail that may hold the code, for the agent to read**: its sender's
/// address, its account and its id, never a stranger's words. Each is
/// given once a turn.
fn mailed(a: &Asked<'_>, site: &str, m: &[vilago_integrations::mail_read::NewMail]) -> Done {
    let shown: Vec<&vilago_integrations::mail_read::NewMail> = m.iter().take(3).collect();
    if let Some(l) = looks(a.home).get_mut(&(a.key.to_string(), site.to_string())) {
        l.seen.extend(shown.iter().map(|m| m.message_id.clone()));
    }
    let list: Vec<String> = shown
        .iter()
        .map(|m| {
            format!(
                "from {} in {}, message id {}",
                m.from, m.account, m.message_id
            )
        })
        .collect();
    Done {
        said: format!(
            "Mail that may hold the code came to your person: {}. Read it with read_mail, type its code into the site's code box, submit, and look at the page. If it holds no code for this login, call action \"code\" again. {NEXT}",
            list.join("; ")
        ),
        logged: "a code was looked for in the mail, and a mail found".into(),
    }
}

/// **What the person gave**, as the agent is told it.
fn given(c: typed_codes::Came) -> anyhow::Result<Done> {
    let typed_codes::Came::Typed(c) = c;
    Ok(Done {
        said: format!(
            "Your person typed the code: {}. Type it into the site's code box, submit, and look at the page. {NEXT}",
            c.as_str()
        ),
        logged: "a code was asked for, and given".into(),
    })
}

/// **`keep`**: the site's own cookies from this turn's browsers, kept as the
/// login's session, so later turns start logged in, and its state logged in.
/// No value is ever said. **Not while its password stands refused**
/// (deploy's review of #1239, 1): any cookie of the site's keeps -- an
/// analytics or CSRF one set before any login among them -- so keep can't
/// tell a real login, and an agent looping refused, keep, password would
/// lock the account. Then the session is kept, and the refusal stays till
/// the person changes the login.
fn keep(a: &Asked<'_>, d: &Deps<'_>, login: &sites::Login) -> anyhow::Result<Done> {
    let hosts = site_hosts(login);
    let site = Site { hosts: &hosts };
    let got = (d.cookies)(a.home, a.instance, a.key, &site)
        .map_err(|e| vilago_tools::refused(format!("Refused: {e:#}.")))?;
    // **And its own local storage** (t71): each origin a page of this turn is
    // on, as read, an empty one too. **One kept before that no page is on now
    // wasn't read, so what was kept of it stays** (deploy's review of #1264,
    // H1): a keep from another page of the site mustn't sign the next turn
    // out. All of it under the cap, each origin whole, what was read first.
    let read = (d.storage)(a.home, a.instance, a.key, &site)
        .map_err(|e| vilago_tools::refused(format!("Refused: {e:#}.")))?;
    let unread: Vec<Origin> = sites::storage(a.home, a.person, &login.id)
        .into_iter()
        .filter(|o| !read.iter().any(|r| r.origin == o.origin))
        .collect();
    let fresh: Vec<Origin> = read.into_iter().filter(|o| !o.items.is_empty()).collect();
    let fresh_origins: Vec<String> = fresh.iter().map(|o| o.origin.clone()).collect();
    let (stored, left_out) = within_cap(fresh.into_iter().chain(unread.iter().cloned()).collect());
    let left = if left_out.is_empty() {
        String::new()
    } else {
        format!(
            " The storage of {} wasn't kept: a login keeps at most {} MB of it.",
            left_out.join(", "),
            STORAGE_MAX >> 20
        )
    };
    // Nothing read of this turn's: nothing is written, the cookies included.
    if got.is_empty() && !stored.iter().any(|s| fresh_origins.contains(&s.origin)) {
        return Err(vilago_tools::refused(format!(
            "Nothing kept: this turn's browser has no cookies or storage of {}'s own. Log in first, on its own site.{left}",
            host(login)
        )));
    }
    // Not under `sites::while_kept`, whose lock `keep_session` takes itself:
    // a login removed meanwhile has no folder left to keep it in, and refuses.
    sites::keep_session(a.home, a.person, &login.id, &got)
        .and_then(|()| sites::keep_storage(a.home, a.person, &login.id, &stored))
        .map_err(|_| vilago_tools::refused("Refused: the login was removed."))?;
    let refused = sites::password_refused(&sites::state(a.home, a.person, &login.id));
    if !refused {
        let _ = sites::note_state(
            a.home,
            a.person,
            &login.id,
            "logged-in",
            "",
            "",
            d.now,
            false,
        );
    }
    let plural = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let mut what = Vec::new();
    if !got.is_empty() {
        what.push(plural(got.len(), "cookie"));
    }
    if !stored.is_empty() {
        what.push(format!("the storage of {}", plural(stored.len(), "origin")));
    }
    let carried: Vec<&str> = unread
        .iter()
        .map(|o| o.origin.as_str())
        .filter(|o| stored.iter().any(|s| s.origin == *o))
        .collect();
    let carried = if carried.is_empty() {
        String::new()
    } else {
        format!(
            " The storage of {} wasn't read (no page of this turn is on it); what was kept stays.",
            carried.join(", ")
        )
    };
    let kept = format!(
        "Kept the session for {} ({}); later turns start logged in.{carried}{left}{}",
        host(login),
        what.join(" and "),
        if refused {
            " Its password stays refused until your person changes it in Setup."
        } else {
            ""
        }
    );
    let sent = if pictured(a, d, login, None) {
        "A picture of the page went to your person"
    } else {
        "A note saying so went to your person"
    };
    Ok(Done {
        said: format!(
            "{kept} {sent}, in their own chat with you. If you're in a group, say there only that you're logged in."
        ),
        logged: kept,
    })
}

/// **A picture of where the login got to, owed to the person** in their own
/// one-to-one with the agent (Yuki, 2026-11-24; [`crate::site_shots`]): the
/// page it reached, or with `why`, where it stopped. Words alone when the
/// browser gives no picture, or one too large. Whether a picture went (j2's
/// nit on #1996), for the agent's answer.
fn pictured(a: &Asked<'_>, d: &Deps<'_>, login: &sites::Login, why: Option<&str>) -> bool {
    use base64::Engine as _;
    let hosts = site_hosts(login);
    let picture = match (d.shot)(a.home, a.instance, a.key, &Site { hosts: &hosts }) {
        Ok(Some(b64)) => base64::engine::general_purpose::STANDARD
            .decode(b64.as_bytes())
            .ok()
            .filter(|p| !p.is_empty() && p.len() <= PICTURE_MAX),
        Ok(None) => None,
        Err(e) => {
            eprintln!(
                "vilago: {}'s login to {}: no picture of it: {e:#}",
                a.person.0,
                host(login)
            );
            None
        }
    };
    let key = InstanceKey {
        human: a.person.clone(),
        agent: AgentId(a.agent.to_string()),
    };
    let had = picture.is_some();
    let words = crate::site_shots::words(&host(login), why, had);
    crate::site_shots::owe(a.home, &key, picture, words);
    had
}

/// **`failed`**: what the agent found, noted for Setup and told to the
/// person in their own one-to-one. Nothing is held: the next try isn't
/// blocked, but for a refused password, which isn't typed again until the
/// person changes it.
fn failed(
    a: &Asked<'_>,
    d: &Deps<'_>,
    login: &sites::Login,
    f: Failure,
    said: &str,
) -> anyhow::Result<Done> {
    let said = cleaned(said);
    let pictured = told(a, d, login, f, &said);
    Ok(Done {
        said: format!(
            "Noted. Your person has been told privately, in their own chat with you{}. If you're in a group, say there only that the login didn't go through and they've been told.",
            if pictured { ", with a picture of where it stopped" } else { "" }
        ),
        logged: format!("didn't log in ({}): {said}", f.code()),
    })
}

/// **The site's words, as a failure keeps them**: one line, with no control
/// character, at most [`SAID_MAX`] characters.
fn cleaned(said: &str) -> String {
    let one: String = said
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut s: String = one.chars().take(SAID_MAX).collect();
    if one.chars().count() > SAID_MAX {
        s.push('…');
    }
    s
}

/// **A failure noted, and the person told** in their own one-to-one with the
/// agent: a refused username or password with a tap to change it, anything
/// else as what happened. Whether a picture of where it stopped went too.
fn told(a: &Asked<'_>, d: &Deps<'_>, login: &sites::Login, f: Failure, said: &str) -> bool {
    let _ = sites::note_failure(
        a.home, a.person, &login.id, f, said, d.now, a.agent, a.row, &a.conv.0, a.key,
    );
    let key = InstanceKey {
        human: a.person.clone(),
        agent: AgentId(a.agent.to_string()),
    };
    let site = host(login);
    let (info, href) = match f {
        Failure::Refused => (
            format!(
                "Couldn't log in to {site}: the site refused the username or password ({said}). Tap to update them."
            ),
            format!("#setup-site-{}-password", login.id),
        ),
        Failure::Other => (
            format!("Couldn't log in to {site}: {said}."),
            format!("#setup-site-{}", login.id),
        ),
    };
    let payload = serde_json::json!({"v": 1, "kind": "site.failed", "login": login.id,
        "site": site, "failure": f.code(), "why": said});
    typed_codes::notify(a.home, &key, payload, info, href);
    let why = match f {
        Failure::Refused => format!("the site refused the username or password ({said})"),
        Failure::Other => said.to_string(),
    };
    pictured(a, d, login, Some(&why))
}

/// **What a stored login whose address has a username or a password in it is
/// refused with** (#1176's review, its follow-ups). Setup keeps none; this is
/// in case one ever is. Not the address: it may hold the password.
const STORED_USERINFO: &str = "Refused: this login's address has a username or a password in it. \
    Remove the login, and add it again with the page's address alone.";

/// **Add a login** (Setup's add; agent-driven logins): saved as given, with
/// no check (Yuki, 2026-10-24: "skip the validation ... tell them only if we
/// got failure after trying it for real"). What can't be kept is still
/// refused: an address that isn't https or carries a username or password,
/// a second login for a site, and logins where they don't work.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add_with(
    home: &Path,
    person: &HumanId,
    url: &str,
    account: &str,
    password: &str,
    now: u64,
    here: bool,
    abi: i64,
) -> Result<String, String> {
    if !cookies::origin_of(url).starts_with("https://") {
        return Err("Refused: a login's address must be https.".into());
    }
    // Its origin drops them, so it would be kept, and shown, with them
    // (#1176's review, m1). Not repeated: it may hold the password.
    if cookies::has_userinfo(url) {
        return Err(
            "Refused: a login's address mustn't have a username or a password in it. Give the \
             page's address alone, and the username on its own."
                .into(),
        );
    }
    where_logins_work(here, abi)?;
    let origin = cookies::origin_of(url);
    if let Some(host) = sites::covered(home, person, std::slice::from_ref(&origin)) {
        return Err(format!("Refused: {}.", sites::already_kept(&host)));
    }
    sites::add(
        home,
        person,
        account,
        url,
        std::slice::from_ref(&origin),
        std::slice::from_ref(&origin),
        password,
        &[],
        now,
    )
    .map_err(|e| format!("{e:#}"))
}

/// What comes before an `open` answer's username, and after it.
const USERNAME_IS: &str = "the username is ";
const USERNAME_END: &str = ", and the login page is ";

/// **An answer with the person's username hidden, for the harness's log**
/// (#2058's side finding): the live log printed `open`'s first line, which
/// names it. The turn is still told it; the log says it was hidden. A
/// username with [`USERNAME_END`] in it hides to the end of the line.
pub(crate) fn username_hidden(said: &str) -> String {
    let Some(at) = said.find(USERNAME_IS).map(|i| i + USERNAME_IS.len()) else {
        return said.to_string();
    };
    let rest = &said[at..];
    let end = rest
        .find(USERNAME_END)
        .or_else(|| rest.find('\n'))
        .unwrap_or(rest.len());
    format!("{}(hidden){}", &said[..at], &rest[end..])
}

/// **One of the person's logins, by id**: never a path joined as given.
fn mine(home: &Path, person: &HumanId, id: &str) -> Result<sites::Login, String> {
    sites::list(home, person)
        .into_iter()
        .find(|l| l.id == id)
        .ok_or_else(|| "There's no such login.".to_string())
}

/// **Change one of the person's logins** (Setup's Change): its username and
/// password, saved as given, with no check, which ends a refused password's
/// lockout and "needs fixing". No username keeps the login's own: a Board
/// from before Change edited it sends none. Then the agent that found it
/// refused, if it was on a task row still open, is told on that row and
/// handed it again ([`after_change`]); on none, it gets a row of its own in
/// the chat it found it in, to log in again and carry on (#2058).
pub(crate) fn change(
    home: &Path,
    person: &HumanId,
    id: &str,
    account: &str,
    password: &str,
) -> Result<String, String> {
    let login = mine(home, person, id)?;
    if cookies::has_userinfo(&login.url) {
        return Err(STORED_USERINFO.into());
    }
    let account = if account.is_empty() {
        login.account.as_str()
    } else {
        account
    };
    let found = sites::failed_by(home, person, id);
    let chat = sites::failed_in(home, person, id);
    sites::replace(home, person, id, account, password).map_err(|e| format!("{e:#}"))?;
    match found {
        Some((agent, Some(row))) => after_change(home, person, &host(&login), &agent, &row),
        Some((agent, None)) => {
            if let Some(conv) = chat {
                carry_on_after_change(home, person, &host(&login), &agent, &conv);
            }
        }
        None => {}
    }
    Ok(host(&login))
}

/// **The task row an agent couldn't log in on, told the login changed**
/// (deploy's walk of the LLD, 3): a note on it, as the person, and the row
/// handed to its agent again, in the main loop. Only a row still open: a
/// note never reopens one, and one finished or cancelled meanwhile is left
/// as it is (deploy's review of v3, a).
fn after_change(home: &Path, person: &HumanId, site: &str, agent: &str, row: &str) {
    let note = || -> anyhow::Result<bool> {
        let tasks = vilago_core::Tasks::open(home)?;
        let id = vilago_core::TaskId(row.to_string());
        let Some(r) = tasks
            .sweep(vilago_core::Sweep::Tick)?
            .rows
            .into_iter()
            .find(|r| r.id == id)
        else {
            return Ok(false);
        };
        let by = Some(vilago_core::Party::Human {
            human: person.clone(),
        });
        let text = format!("Updated the login for {site}: try logging in again.");
        Ok(tasks
            .append_if(
                &id,
                &r.origin,
                by,
                vilago_core::TaskAct::Noted { text },
                |r| !r.state.is_terminal(),
            )?
            .is_some())
    };
    match note() {
        Ok(true) => typed_codes::wake(home, vilago_core::TaskId(row.to_string())),
        Ok(false) => {}
        Err(e) => eprintln!(
            "vilago: {}'s login for {site} changed, but {agent}'s row {row} couldn't be told: {e:#}",
            person.0
        ),
    }
}

/// **The agent that found a login failing on no row, given one** (#2058):
/// its own, in the chat it was in, to log in again and carry on, handed it
/// from the main loop as [`after_change`]'s is.
fn carry_on_after_change(home: &Path, person: &HumanId, site: &str, agent: &str, conv: &str) {
    let key = InstanceKey {
        human: person.clone(),
        agent: AgentId(agent.to_string()),
    };
    let raise = || -> anyhow::Result<Option<vilago_core::TaskId>> {
        crate::work::parked::carry_on(
            &vilago_core::Tasks::open(home)?,
            &vilago_core::ConvId(conv.to_string()),
            &key,
            &format!("Log in to {site} again and carry on: the login is updated"),
            &format!(
                "Your person updated their login for {site} after it didn't work for you in this \
                 chat, in a turn that wasn't on a task: call site_login again, and carry on with \
                 what they asked you here."
            ),
            &format!("https://{site}/"),
        )
    };
    match raise() {
        Ok(Some(id)) => typed_codes::wake(home, id),
        Ok(None) => {}
        Err(e) => eprintln!(
            "vilago: {}'s login for {site} changed, but {agent} couldn't be given a row to carry \
             on: {e:#}",
            person.0
        ),
    }
}

/// **Remove one of the person's logins** (2c): its folder goes, and then
/// every running Chrome of the person's agents holding a website login ends
/// at once, so the removed login's cookies don't outlive it in a browser.
/// The folder first: an agent asking meanwhile finds no login to load.
pub(crate) fn remove(home: &Path, person: &HumanId, id: &str) -> Result<(), String> {
    sites::remove(home, person, id).map_err(|e| format!("{e:#}"))?;
    vilago_browser::host::end_sessions_of(home, &person.0);
    Ok(())
}

/// **Whether the harness runs its browsers here** (in its container), and
/// this machine's Landlock ABI. A test home in its `here` stand-in is one
/// where logins work.
fn here(home: &Path) -> (bool, i64) {
    #[cfg(test)]
    if crate::site_login::stand_ins(home)
        .here
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(home)
    {
        return (true, vilago_sandbox::ABI_RESOLVE_UNIX);
    }
    // Only a test home reads it.
    let _ = home;
    (
        std::env::var(vilago_browser::IN_CONTAINER).as_deref() == Ok("1"),
        vilago_sandbox::abi_version(),
    )
}

/// **A login added in Setup**: [`add_with`] with the harness's own. The
/// site's host, which the card shows.
pub(crate) fn add_here(
    home: &Path,
    person: &HumanId,
    url: &str,
    account: &str,
    password: &str,
) -> Result<String, String> {
    let (here, abi) = here(home);
    add_with(home, person, url, account, password, now(), here, abi)?;
    Ok(cookies::host_of(url))
}

/// **A wait for a sign-in code of `person`'s, on their own one-to-one with
/// the agent `key`**, open `for_` (#1232's typed code): asked on their
/// Board, or held, so nothing is asked while their mail is looked in, and a
/// code they give is still taken.
pub(crate) fn ask_code<'a>(
    home: &Path,
    person: &HumanId,
    key: &InstanceKey,
    site: &str,
    held: bool,
    for_: std::time::Duration,
) -> Box<dyn Waiting + 'a> {
    let until = now() + for_.as_secs().max(1);
    let asker = typed_codes::Asker::Seat(key.clone());
    Box::new(if held {
        typed_codes::open_held(home, person, site, until, asker)
    } else {
        typed_codes::open(home, person, site, until, asker)
    })
}

/// **A look in `person`'s mail for `site`'s code** ([`LookMail`]).
pub(crate) fn look_mail(
    home: &Path,
    person: &HumanId,
    site: &str,
    since: u64,
    seen: &[String],
) -> Mailed {
    vilago_integrations::mail_read::code_mail(home, person, site, since, seen)
}

/// **[`answer`] with the harness's own**: this machine's Landlock ABI, and
/// the host's browsers.
pub(crate) fn answer_here(
    home: &Path,
    person: &HumanId,
    instance: &str,
    agent: &str,
    ask: &vilago_tools::SiteAsk,
    routed: bool,
) -> anyhow::Result<String> {
    let (here, abi) = here(home);
    let asked = Asked {
        home,
        person,
        instance,
        agent,
        key: &ask.key,
        row: ask.row.as_deref(),
        from: &ask.from,
        conv: &ask.conv,
        site: &ask.site,
        action: &ask.action,
        routed,
    };
    #[cfg(test)]
    if crate::site_login::stand_ins(home)
        .browsers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(home)
    {
        return answer(&asked, &tests::taking_anything(abi, here, &ask_code));
    }
    answer(
        &asked,
        &Deps {
            abi,
            here,
            ready: &vilago_browser::host::can_take_session,
            load: &vilago_browser::host::load_session,
            fill: &vilago_browser::host::fill_password,
            cookies: &vilago_browser::host::site_cookies,
            storage: &vilago_browser::host::site_storage,
            load_storage: &vilago_browser::host::load_storage,
            code: &ask_code,
            mail: look_mail,
            missing: vilago_integrations::mail_read::copying_lines,
            every: MAIL_EVERY,
            wait: CODE_WAIT,
            first_look: FIRST_LOOK,
            alone: MAIL_ALONE,
            shot: &vilago_browser::host::site_screenshot,
            now: now(),
        },
    )
}

/// **This module's test stand-ins, the install's** (#1700, after #1661's
/// steps): what were test-only statics keyed by home, each read through its
/// install now, its key as before.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct StandIns {
    /// **Test homes where logins work**, as in the harness's container.
    pub(crate) here: std::sync::Mutex<std::collections::HashSet<std::path::PathBuf>>,
    /// **Test homes whose turns' browsers take anything** ([`answer_here`]):
    /// a browser open, a session put in, the password typed on the login's
    /// origin, and one cookie of the site's own to keep.
    pub(crate) browsers: std::sync::Mutex<std::collections::HashSet<std::path::PathBuf>>,
}

/// `home`'s [`StandIns`].
#[cfg(test)]
pub(crate) fn stand_ins(home: &Path) -> &'static StandIns {
    vilago_core::install::Install::of(home).get::<StandIns>()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;

    pub(crate) const PASSWORD: &str = "PASSWORD-do-not-print-0123";
    pub(crate) const COOKIE: &str = "COOKIE-VALUE-do-not-print";
    pub(crate) const LOGIN: &str = "https://login.example.com/login";
    pub(crate) const ORIGIN: &str = "https://login.example.com";
    /// A code the person types.
    pub(crate) const CODE: &str = "482913";

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn any_ready(_: &Path, _: &str, _: &str) -> anyhow::Result<()> {
        Ok(())
    }

    fn any_load(_: &Path, _: &str, _: &str, c: &[Cookie]) -> anyhow::Result<usize> {
        Ok(c.len().max(1))
    }

    fn any_fill(
        _: &Path,
        _: &str,
        _: &str,
        _: &Site<'_>,
        _: &str,
    ) -> anyhow::Result<Result<String, NotFilled>> {
        Ok(Ok(ORIGIN.to_string()))
    }

    fn any_cookies(_: &Path, _: &str, _: &str, _: &Site<'_>) -> anyhow::Result<Vec<Cookie>> {
        Ok(vec![cookie("sid")])
    }

    fn any_storage(_: &Path, _: &str, _: &str, _: &Site<'_>) -> anyhow::Result<Vec<Origin>> {
        Ok(Vec::new())
    }

    fn any_load_storage(
        _: &Path,
        _: &str,
        _: &str,
        _: &Site<'_>,
        kept: &[Origin],
    ) -> anyhow::Result<Put> {
        Ok(Put {
            put: kept.iter().map(|o| o.origin.clone()).collect(),
            refused: Vec::new(),
        })
    }

    fn any_shot(_: &Path, _: &str, _: &str, _: &Site<'_>) -> anyhow::Result<Option<String>> {
        Ok(Some("/9j/4AAQ".to_string()))
    }

    /// **[`Deps`] whose browsers take anything** (the `browsers` stand-in).
    pub(crate) fn taking_anything<'a>(abi: i64, here: bool, code: AskCode<'a>) -> Deps<'a> {
        Deps {
            abi,
            here,
            ready: &any_ready,
            load: &any_load,
            fill: &any_fill,
            cookies: &any_cookies,
            storage: &any_storage,
            load_storage: &any_load_storage,
            code,
            mail: look_mail,
            missing: |_, _| Vec::new(),
            every: MAIL_EVERY,
            wait: CODE_WAIT,
            first_look: FIRST_LOOK,
            alone: MAIL_ALONE,
            shot: &any_shot,
            now: now(),
        }
    }

    /// A test home where logins work, with Yuki's login to [`LOGIN`].
    fn with_login(tag: &str) -> (PathBuf, String) {
        let home = vilago_core::test_support::scratch(&format!("site-login-{tag}"));
        crate::site_login::stand_ins(&home)
            .here
            .lock()
            .unwrap()
            .insert(home.clone());
        let id = add_here(&home, &yuki(), LOGIN, "yuki@example.com", PASSWORD)
            .map(|_| sites::list(&home, &yuki())[0].id.clone())
            .unwrap();
        (home, id)
    }

    pub(crate) fn cookie(name: &str) -> Cookie {
        Cookie {
            name: name.into(),
            value: COOKIE.into(),
            domain: ".example.com".into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            same_site: None,
            expires: None,
        }
    }

    /// **A turn's made-up browsers**: what they were given, and what they
    /// answer.
    #[derive(Default)]
    struct Browsers {
        loaded: RefCell<Vec<Cookie>>,
        typed: RefCell<Vec<(String, Vec<String>)>>,
        fill_says: RefCell<Option<NotFilled>>,
        cookies: RefCell<Vec<Cookie>>,
        code: RefCell<Option<&'static str>>,
        /// Each wait opened: its site, and whether it was held.
        asked: RefCell<Vec<(String, bool)>>,
        /// The call's clock, in Unix seconds; 0 is 1,000,000.
        now: RefCell<u64>,
        /// How long a call waits, in ms; 0 is 60. And how long each wait
        /// opened was for.
        wait_ms: RefCell<u64>,
        asked_for: RefCell<Vec<std::time::Duration>>,
        /// The picture of the page, base64, or why there's none.
        shot: RefCell<Option<Result<&'static str, &'static str>>>,
        /// The site's own local storage its pages hold, for `keep`.
        storage: RefCell<Vec<Origin>>,
        /// The origins its pages are on, and what `open` put back.
        on: RefCell<Vec<String>>,
        restored: RefCell<Vec<Origin>>,
        /// The origins a page is on that it doesn't take, and whether
        /// putting storage back fails altogether.
        refuse: RefCell<Vec<String>>,
        storage_fails: RefCell<bool>,
    }

    /// `action` asked of Yuki's agent j1, on row `row`, with `b` as its
    /// browsers.
    fn ask(
        home: &Path,
        action: SiteAction,
        row: Option<&str>,
        b: &Browsers,
    ) -> anyhow::Result<String> {
        let ready = |_: &Path, _: &str, _: &str| -> anyhow::Result<()> { Ok(()) };
        let load = |_: &Path, _: &str, _: &str, c: &[Cookie]| -> anyhow::Result<usize> {
            b.loaded.borrow_mut().extend(c.iter().cloned());
            Ok(1)
        };
        let fill = |_: &Path,
                    _: &str,
                    _: &str,
                    s: &Site<'_>,
                    pw: &str|
         -> anyhow::Result<Result<String, NotFilled>> {
            b.typed
                .borrow_mut()
                .push((pw.to_string(), s.hosts.to_vec()));
            Ok(match b.fill_says.borrow_mut().take() {
                Some(why) => Err(why),
                None => Ok(ORIGIN.to_string()),
            })
        };
        let cookies = |_: &Path, _: &str, _: &str, _: &Site<'_>| -> anyhow::Result<Vec<Cookie>> {
            Ok(b.cookies.borrow().clone())
        };
        let storage = |_: &Path, _: &str, _: &str, _: &Site<'_>| -> anyhow::Result<Vec<Origin>> {
            Ok(b.storage.borrow().clone())
        };
        let load_storage =
            |_: &Path, _: &str, _: &str, _: &Site<'_>, kept: &[Origin]| -> anyhow::Result<Put> {
                if *b.storage_fails.borrow() {
                    anyhow::bail!("the browser didn't list its pages");
                }
                let on: Vec<&Origin> = kept
                    .iter()
                    .filter(|o| b.on.borrow().contains(&o.origin))
                    .collect();
                let (refused, put): (Vec<&Origin>, Vec<&Origin>) = on
                    .into_iter()
                    .partition(|o| b.refuse.borrow().contains(&o.origin));
                b.restored
                    .borrow_mut()
                    .extend(put.iter().map(|o| (*o).clone()));
                Ok(Put {
                    put: put.into_iter().map(|o| o.origin.clone()).collect(),
                    refused: refused.into_iter().map(|o| o.origin.clone()).collect(),
                })
            };
        let shot = |_: &Path, _: &str, _: &str, _: &Site<'_>| -> anyhow::Result<Option<String>> {
            match *b.shot.borrow() {
                Some(Ok(p)) => Ok(Some(p.to_string())),
                Some(Err(why)) => Err(anyhow::anyhow!(why)),
                None => Ok(None),
            }
        };
        let code = |_: &Path,
                    _: &HumanId,
                    _: &InstanceKey,
                    site: &str,
                    held: bool,
                    for_: std::time::Duration|
         -> Box<dyn Waiting> {
            b.asked.borrow_mut().push((site.to_string(), held));
            b.asked_for.borrow_mut().push(for_);
            Box::new(Gives(*b.code.borrow()))
        };
        answer(
            &Asked {
                home,
                person: &yuki(),
                instance: "yuki/j1",
                agent: "j1",
                key: "yuki/j1/t1",
                row,
                from: "Yuki",
                conv: &vilago_core::ConvId("room-1".into()),
                site: "login.example.com",
                action: &action,
                routed: false,
            },
            &Deps {
                abi: vilago_sandbox::ABI_RESOLVE_UNIX,
                here: true,
                ready: &ready,
                load: &load,
                fill: &fill,
                cookies: &cookies,
                storage: &storage,
                load_storage: &load_storage,
                code: &code,
                mail: made_up_mail,
                missing: made_up_missing,
                every: std::time::Duration::from_millis(10),
                wait: std::time::Duration::from_millis(match *b.wait_ms.borrow() {
                    0 => 60,
                    n => n,
                }),
                first_look: std::time::Duration::from_millis(20),
                alone: MAIL_ALONE,
                shot: &shot,
                now: match *b.now.borrow() {
                    0 => 1_000_000,
                    n => n,
                },
            },
        )
    }

    /// **A made-up wait**: what the person gives, at once, or nothing by its
    /// end.
    struct Gives(Option<&'static str>);

    impl Gives {
        fn came(&self, by: std::time::Instant) -> Option<typed_codes::Came> {
            match self.0 {
                Some(c) => Some(typed_codes::Came::Typed(zeroize::Zeroizing::new(
                    c.to_string(),
                ))),
                None => {
                    std::thread::sleep(by.saturating_duration_since(std::time::Instant::now()));
                    None
                }
            }
        }
    }

    impl Waiting for Gives {
        fn came_by(&self, by: std::time::Instant) -> Option<typed_codes::Came> {
            self.came(by)
        }
        fn first(&self, by: std::time::Instant) -> Option<typed_codes::Came> {
            self.came(by)
        }
    }

    /// What a made-up look in the mail answers.
    enum Says {
        Nothing,
        Found(Vec<&'static str>),
        Fails,
        /// Nothing, this late.
        Slow(std::time::Duration),
    }

    /// **Made-up mail, by test home**: what each look answers, in turn, and
    /// what each was asked (since when, and the mail already given). With
    /// none left, nothing new; a home not here has no mail linked.
    #[allow(clippy::type_complexity)]
    static MAIL: std::sync::Mutex<
        Vec<(
            PathBuf,
            std::collections::VecDeque<Says>,
            Vec<(u64, Vec<String>)>,
        )>,
    > = std::sync::Mutex::new(Vec::new());

    fn mail_for(home: &Path, looks: Vec<Says>) {
        let mut m = MAIL.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|(h, _, _)| h != home);
        m.push((home.to_path_buf(), looks.into(), Vec::new()));
    }

    fn looked(home: &Path) -> Vec<(u64, Vec<String>)> {
        let m = MAIL.lock().unwrap_or_else(|e| e.into_inner());
        m.iter()
            .find(|(h, _, _)| h == home)
            .map_or_else(Vec::new, |(_, _, l)| l.clone())
    }

    /// **The lines a test says its reader gives** (#2012), by home.
    static MISSING: std::sync::Mutex<Vec<(PathBuf, String)>> = std::sync::Mutex::new(Vec::new());

    fn made_up_missing(home: &Path, _: &HumanId) -> Vec<String> {
        MISSING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(h, _)| h == home)
            .map(|(_, l)| l.clone())
            .collect()
    }

    fn made_up_mail(home: &Path, _: &HumanId, _: &str, since: u64, seen: &[String]) -> Mailed {
        let mut m = MAIL.lock().unwrap_or_else(|e| e.into_inner());
        let Some((_, next, asked)) = m.iter_mut().find(|(h, _, _)| h == home) else {
            return Ok(None);
        };
        asked.push((since, seen.to_vec()));
        match next.pop_front() {
            None | Some(Says::Nothing) => Ok(Some(Vec::new())),
            Some(Says::Found(ids)) => Ok(Some(
                ids.into_iter()
                    .map(|id| vilago_integrations::mail_read::NewMail {
                        account: "yuki@example.com".into(),
                        message_id: id.into(),
                        from: "noreply@example.com".into(),
                        subject: format!("Your code is {CODE}"),
                        date: Some(1_000_000),
                    })
                    .collect(),
            )),
            Some(Says::Fails) => Err(anyhow::anyhow!("the reader is down")),
            Some(Says::Slow(late)) => {
                drop(m);
                std::thread::sleep(late);
                Ok(Some(Vec::new()))
            }
        }
    }

    /// Everything a login leaves where an agent or a log could read it: the
    /// answers given, the use log, and the notices owed.
    fn never_holds(home: &Path, id: &str, said: &[String], secret: &str) {
        for s in said {
            assert!(!s.contains(secret), "an answer: {s}");
        }
        for u in sites::uses(home, &yuki(), id) {
            assert!(!u.outcome.contains(secret), "the use log: {}", u.outcome);
        }
        for o in typed_codes::owed(home) {
            let all = format!("{} {:?}", o.payload, o.line);
            assert!(!all.contains(secret), "a notice: {all}");
        }
    }

    /// **`open` tells the username, the login page and how to log in**, and
    /// never logs in itself; with no session kept, none goes in.
    #[test]
    fn open_tells_how_to_log_in() {
        let (home, id) = with_login("open");
        let b = Browsers::default();
        let said = ask(&home, SiteAction::Open, None, &b).unwrap();
        for want in [
            "the username is yuki@example.com",
            LOGIN,
            "No session is kept",
            "action \"password\"",
            "action \"code\"",
            "never in chat",
            "action \"keep\"",
            "kind \"refused\"",
        ] {
            assert!(said.contains(want), "{want}: {said}");
        }
        assert!(b.loaded.borrow().is_empty());
        assert!(b.typed.borrow().is_empty(), "never typed unasked");
        never_holds(&home, &id, &[said], PASSWORD);
    }

    /// **A kept session goes in on `open`**, as before.
    #[test]
    fn open_puts_a_kept_session_in() {
        let (home, id) = with_login("open-kept");
        sites::keep_session(&home, &yuki(), &id, &[cookie("sid")]).unwrap();
        let b = Browsers::default();
        let said = ask(&home, SiteAction::Open, None, &b).unwrap();
        assert!(
            said.contains("Its kept session is in this turn's browser"),
            "{said}"
        );
        assert_eq!(b.loaded.borrow().len(), 1);
        never_holds(&home, &id, &[said], COOKIE);
    }

    /// **`password` types the login's password through the fill, on its
    /// own site's hosts, and never says it**, nor its length.
    #[test]
    fn the_password_is_typed_and_never_said() {
        let (home, id) = with_login("password");
        let b = Browsers::default();
        let said = ask(&home, SiteAction::Password, None, &b).unwrap();
        assert!(
            said.starts_with("Typed the password into the password box on login.example.com"),
            "{said}"
        );
        assert_eq!(
            *b.typed.borrow(),
            vec![(PASSWORD.to_string(), vec!["login.example.com".to_string()])]
        );
        assert!(
            !said.contains(&PASSWORD.len().to_string()),
            "no length: {said}"
        );
        *b.fill_says.borrow_mut() = Some(NotFilled::NoBox);
        let e = format!(
            "{:#}",
            ask(&home, SiteAction::Password, None, &b).unwrap_err()
        );
        assert!(e.contains("Not typed: no password box has focus"), "{e}");
        never_holds(&home, &id, &[said, e], PASSWORD);
    }

    /// **A refused password isn't typed again until the person changes it**
    /// (the lockout, Yuki 2026-10-25); Change ends it, and a `keep` doesn't
    /// (deploy's review of #1239, 1): any cookie of the site keeps, so a
    /// loop of refused, keep, password would lock the account.
    #[test]
    fn a_refused_password_waits_for_a_change() {
        let (home, id) = with_login("lockout");
        let b = Browsers::default();
        let refused = SiteAction::Failed {
            refused: true,
            said: "Incorrect password".into(),
        };
        ask(&home, refused.clone(), None, &b).unwrap();
        let e = format!(
            "{:#}",
            ask(&home, SiteAction::Password, None, &b).unwrap_err()
        );
        assert!(
            e.contains("isn't typed again until your person changes it"),
            "{e}"
        );
        assert!(b.typed.borrow().is_empty());
        let open = ask(&home, SiteAction::Open, None, &b).unwrap();
        assert!(
            open.contains("won't be typed again until they change it"),
            "{open}"
        );
        assert!(open.contains("Incorrect password"), "{open}");
        change(&home, &yuki(), &id, "yuki@example.com", "a-new-one").unwrap();
        ask(&home, SiteAction::Password, None, &b).unwrap();
        assert_eq!(b.typed.borrow()[0].0, "a-new-one");
        ask(&home, refused, None, &b).unwrap();
        *b.cookies.borrow_mut() = vec![cookie("sid")];
        let kept = ask(&home, SiteAction::Keep, None, &b).unwrap();
        assert!(kept.contains("stays refused"), "{kept}");
        assert!(sites::password_refused(&sites::state(&home, &yuki(), &id)));
        let e = format!(
            "{:#}",
            ask(&home, SiteAction::Password, None, &b).unwrap_err()
        );
        assert!(e.contains("isn't typed again"), "{e}");
        change(&home, &yuki(), &id, "yuki@example.com", "a-third-one").unwrap();
        ask(&home, SiteAction::Password, None, &b).unwrap();
        // Another kind of failure holds nothing.
        ask(
            &home,
            SiteAction::Failed {
                refused: false,
                said: "a robot check".into(),
            },
            None,
            &b,
        )
        .unwrap();
        ask(&home, SiteAction::Password, None, &b).unwrap();
    }

    /// **A failure is told to the person in their own one-to-one with the
    /// agent**: a refused one with a tap to change the login, another kind
    /// as what happened, with none; the site's words on one line, cut to
    /// [`SAID_MAX`]. Setup shows it.
    #[test]
    fn a_failure_is_told_privately() {
        let (home, id) = with_login("told");
        let b = Browsers::default();
        let said = ask(
            &home,
            SiteAction::Failed {
                refused: true,
                said: "Incorrect\npassword".into(),
            },
            None,
            &b,
        )
        .unwrap();
        assert!(
            said.contains("told privately") && said.contains("If you're in a group"),
            "{said}"
        );
        let owed = typed_codes::owed(&home);
        let notice = owed
            .iter()
            .find(|o| o.payload["kind"] == "site.failed")
            .unwrap();
        assert_eq!(
            notice.asker,
            typed_codes::Asker::Seat(InstanceKey::new("yuki", "j1"))
        );
        let (info, href) = notice.line.clone().unwrap();
        assert!(
            info.contains("the site refused the username or password (Incorrect password)"),
            "{info}"
        );
        assert_eq!(href, format!("#setup-site-{id}-password"));
        let s = sites::state(&home, &yuki(), &id);
        assert_eq!(
            (s.state.as_str(), s.code.as_str()),
            ("cant-log-in", "refused")
        );
        assert_eq!(
            sites::failed_by(&home, &yuki(), &id),
            Some(("j1".to_string(), None))
        );
        let long = "x".repeat(SAID_MAX + 50);
        ask(
            &home,
            SiteAction::Failed {
                refused: false,
                said: long,
            },
            Some("row-7"),
            &b,
        )
        .unwrap();
        let other = typed_codes::owed(&home)
            .into_iter()
            .filter(|o| o.payload["kind"] == "site.failed")
            .find(|o| o.payload["failure"] == "other")
            .unwrap();
        let (info, href) = other.line.unwrap();
        assert_eq!(href, format!("#setup-site-{id}"), "no link to change it");
        assert!(
            info.contains(&format!("{}…", "x".repeat(SAID_MAX))),
            "{info}"
        );
        assert_eq!(
            sites::failed_by(&home, &yuki(), &id),
            Some(("j1".to_string(), Some("row-7".to_string())))
        );
    }

    /// **`code` asks the person, inside the turn, and gives the agent what
    /// they typed** -- never into the use log. None in time is a failure of
    /// the other kind, told to them (deploy's review of v3, b).
    #[test]
    fn a_code_is_asked_of_the_person() {
        let (home, id) = with_login("code");
        let b = Browsers::default();
        *b.code.borrow_mut() = Some(CODE);
        let said = ask(&home, SiteAction::Code, None, &b).unwrap();
        assert!(said.contains(CODE), "{said}");
        assert_eq!(
            *b.asked.borrow(),
            vec![("login.example.com".to_string(), false)],
            "no mail linked: asked at once"
        );
        never_holds(&home, &id, &[], CODE);
        *b.code.borrow_mut() = None;
        let e = format!("{:#}", ask(&home, SiteAction::Code, None, &b).unwrap_err());
        assert!(
            e.contains("has been told") || e.contains("They've been told"),
            "{e}"
        );
        let s = sites::state(&home, &yuki(), &id);
        assert_eq!(s.code, "other");
        assert!(
            s.why.contains("no sign-in code was given in time"),
            "{}",
            s.why
        );
        assert!(!sites::password_refused(&s), "holds nothing");
    }

    /// **A code's mail is given the agent, and nobody's asked** (Yuki,
    /// 2026-11-24): the mail is looked in at once and on each tick, from 10
    /// minutes before the turn's first `code`; the mail found is said by its
    /// id, never its subject, and isn't given again.
    #[test]
    fn a_codes_mail_is_given_and_nobody_asked() {
        let (home, id) = with_login("code-mail");
        let b = Browsers::default();
        mail_for(&home, vec![Says::Nothing, Says::Found(vec!["m-1"])]);
        let said = ask(&home, SiteAction::Code, None, &b).unwrap();
        for want in [
            "message id m-1",
            "in yuki@example.com",
            "read_mail",
            "action \"keep\"",
        ] {
            assert!(said.contains(want), "{want}: {said}");
        }
        assert!(!said.contains(CODE), "a stranger's subject: {said}");
        assert_eq!(
            *b.asked.borrow(),
            vec![("login.example.com".to_string(), true)]
        );
        assert_eq!(
            looked(&home),
            vec![(1_000_000 - 600, vec![]), (1_000_000 - 600, vec![])]
        );
        // Called again, it looks past what it gave, from the same start.
        mail_for(&home, vec![Says::Found(vec!["m-2"])]);
        *b.now.borrow_mut() = 1_000_100;
        let said = ask(&home, SiteAction::Code, None, &b).unwrap();
        assert!(said.contains("message id m-2"), "{said}");
        assert_eq!(
            looked(&home),
            vec![(1_000_000 - 600, vec!["m-1".to_string()])]
        );
        assert_eq!(b.asked.borrow().len(), 1, "found at once: no wait opened");
        let uses: Vec<String> = sites::uses(&home, &yuki(), &id)
            .into_iter()
            .map(|u| u.outcome)
            .collect();
        assert!(uses.iter().all(|u| u.contains("a mail found")), "{uses:?}");
        never_holds(&home, &id, &[], CODE);
    }

    /// **Before [`MAIL_ALONE`], nobody's asked, and the agent calls again**;
    /// after it, the person is asked, and the mail is still looked in. A
    /// code the person gives while held is taken.
    #[test]
    fn the_person_is_asked_only_once_the_mail_has_had_its_time() {
        let (home, id) = with_login("code-alone");
        let b = Browsers::default();
        mail_for(&home, vec![]);
        let said = ask(&home, SiteAction::Code, None, &b).unwrap();
        assert!(said.contains("action \"code\" again now"), "{said}");
        assert!(said.contains("Don't ask your person yourself"), "{said}");
        assert!(looked(&home).len() >= 2, "{:?}", looked(&home));
        assert_eq!(sites::state(&home, &yuki(), &id).code, "", "not a failure");
        *b.now.borrow_mut() = 1_000_000 + MAIL_ALONE - 1;
        ask(&home, SiteAction::Code, None, &b).unwrap();
        *b.code.borrow_mut() = Some(CODE);
        let said = ask(&home, SiteAction::Code, None, &b).unwrap();
        assert!(said.contains(CODE), "given while held: {said}");
        *b.code.borrow_mut() = None;
        *b.now.borrow_mut() = 1_000_000 + MAIL_ALONE;
        mail_for(&home, vec![]);
        let e = format!("{:#}", ask(&home, SiteAction::Code, None, &b).unwrap_err());
        assert!(e.contains("No code came in time"), "{e}");
        assert!(
            looked(&home).len() >= 2,
            "still looked in: {:?}",
            looked(&home)
        );
        let held: Vec<bool> = b.asked.borrow().iter().map(|(_, h)| *h).collect();
        assert_eq!(held, [true, true, true, false]);
        assert_eq!(sites::state(&home, &yuki(), &id).code, "other");
    }

    /// **A code's wait still looks in the mail every 30 s** (#2022), each
    /// look syncing first (`code_mail`), though the reader's own sync is
    /// every 15 minutes now.
    #[test]
    fn a_code_wait_still_looks_every_30_seconds_whatever_the_readers_sync() {
        assert_eq!(MAIL_EVERY, std::time::Duration::from_secs(30));
        assert_eq!(vilago_core::MAIL_SYNC_EVERY_SECS, 15 * 60);
    }

    /// **A wait whose mail is being copied again says so** (#2012): the
    /// reader's line, why the code's mail may not have come, after "keep
    /// looking" and after "no code came". None without it.
    #[test]
    fn a_wait_says_when_its_mail_may_be_missing() {
        let (home, _) = with_login("code-missing");
        let b = Browsers::default();
        mail_for(&home, vec![]);
        let said = ask(&home, SiteAction::Code, None, &b).unwrap();
        assert!(!said.contains("may be missing"), "{said}");
        let line = "Mail to yuki@example.com since 2026-11-24 23:42 UTC may be missing: the mail \
                    reader is copying the mailbox again from the start, 35% through, and new \
                    mail comes in once it's through.";
        MISSING
            .lock()
            .unwrap()
            .push((home.clone(), line.to_string()));
        mail_for(&home, vec![]);
        let said = ask(&home, SiteAction::Code, None, &b).unwrap();
        assert!(said.contains("action \"code\" again now"), "{said}");
        assert!(said.ends_with(&format!(" {line}")), "{said}");
        *b.now.borrow_mut() = 1_000_000 + MAIL_ALONE;
        mail_for(&home, vec![]);
        let e = format!("{:#}", ask(&home, SiteAction::Code, None, &b).unwrap_err());
        assert!(
            e.contains("No code came in time") && e.contains(line),
            "{e}"
        );
    }

    /// **A first look slower than its bound asks the person at once, for the
    /// rest of the wait** (j2's review of #1991, B1): not held, and not with
    /// the wait used up by the look.
    #[test]
    fn a_slow_first_look_asks_the_person_for_the_rest_of_the_wait() {
        let (home, _) = with_login("code-slow");
        let b = Browsers::default();
        *b.wait_ms.borrow_mut() = 600;
        mail_for(
            &home,
            vec![Says::Slow(std::time::Duration::from_millis(500))],
        );
        let e = format!("{:#}", ask(&home, SiteAction::Code, None, &b).unwrap_err());
        assert!(e.contains("No code came in time"), "{e}");
        assert_eq!(
            *b.asked.borrow(),
            vec![("login.example.com".to_string(), false)]
        );
        let for_ = b.asked_for.borrow()[0];
        assert!(
            for_ >= std::time::Duration::from_millis(400),
            "asked for {for_:?}"
        );
    }

    /// **Mail that can't be read asks the person at once**, and is still
    /// looked in; a mail found then ends the ask.
    #[test]
    fn unreadable_mail_asks_at_once() {
        let (home, _) = with_login("code-down");
        let b = Browsers::default();
        mail_for(&home, vec![Says::Fails, Says::Found(vec!["m-9"])]);
        let said = ask(&home, SiteAction::Code, None, &b).unwrap();
        assert!(said.contains("message id m-9"), "{said}");
        assert_eq!(
            *b.asked.borrow(),
            vec![("login.example.com".to_string(), false)]
        );
    }

    /// **A login that works sends the person a picture of the page it
    /// reached; one that fails, where it stopped and why** (Yuki,
    /// 2026-11-24): owed to their own one-to-one with the agent, never said
    /// to the agent, and words alone when the browser gives no picture.
    #[test]
    fn a_login_sends_its_person_a_picture_of_where_it_got_to() {
        let (home, id) = with_login("shot");
        let b = Browsers::default();
        *b.cookies.borrow_mut() = vec![cookie("sid")];
        // "/9j/4AAQ" is a JPEG's first six bytes, in base64.
        *b.shot.borrow_mut() = Some(Ok("/9j/4AAQ"));
        let said = ask(&home, SiteAction::Keep, None, &b).unwrap();
        assert!(
            said.contains("A picture of the page went to your person"),
            "{said}"
        );
        assert!(
            said.contains("say there only that you're logged in"),
            "{said}"
        );
        assert!(!said.contains("/9j/"), "{said}");
        let j1 = InstanceKey::new("yuki", "j1");
        let owed = crate::site_shots::owed(&home);
        assert_eq!(
            owed,
            vec![(
                j1.clone(),
                "Logged in to login.example.com. This is the page it reached.".to_string(),
                Some(6)
            )]
        );
        let uses = sites::uses(&home, &yuki(), &id);
        assert!(
            !uses.iter().any(|u| u.outcome.contains("picture")),
            "the use log"
        );
        *b.shot.borrow_mut() = Some(Err("the browser closed"));
        let said = ask(
            &home,
            SiteAction::Failed {
                refused: false,
                said: "the page asked for a code that never came".into(),
            },
            None,
            &b,
        )
        .unwrap();
        assert!(!said.contains("picture"), "no picture went: {said}");
        let owed = crate::site_shots::owed(&home);
        assert_eq!(
            owed[1],
            (
                j1,
                "The login to login.example.com didn't go through: the page asked for a code that never came."
                    .to_string(),
                None
            ),
            "no picture, words alone"
        );
        *b.shot.borrow_mut() = Some(Ok("/9j/4AAQ"));
        ask(
            &home,
            SiteAction::Failed {
                refused: true,
                said: "Wrong password".into(),
            },
            None,
            &b,
        )
        .unwrap();
        let owed = crate::site_shots::owed(&home);
        assert!(
            owed[2]
                .1
                .contains("refused the username or password (Wrong password)")
                && owed[2].1.ends_with("This is where it stopped.")
                && owed[2].2 == Some(6),
            "{owed:?}"
        );
        // With no picture, the agent is told a note went, not a picture
        // (j2's nit on #1996).
        *b.shot.borrow_mut() = None;
        let said = ask(&home, SiteAction::Keep, None, &b).unwrap();
        assert!(
            said.contains("A note saying so went to your person"),
            "{said}"
        );
        assert!(!said.contains("picture"), "{said}");
    }

    /// **Each step before the end names what ends a login** (#t71: an agent
    /// that closed its task row after the password, instead of calling
    /// `failed`, left Setup unshown and a refused password free to be typed
    /// again): `open`, `password` and a typed `code` each end with keep,
    /// failed refused and failed other, and that a task row isn't enough.
    /// The use log, which Setup shows, keeps what happened, not that.
    #[test]
    fn each_step_names_what_ends_a_login() {
        let (home, id) = with_login("next");
        let b = Browsers::default();
        *b.code.borrow_mut() = Some(CODE);
        for action in [SiteAction::Open, SiteAction::Password, SiteAction::Code] {
            let said = ask(&home, action.clone(), None, &b).unwrap();
            for want in [
                "action \"keep\"",
                "kind \"refused\"",
                "kind \"other\"",
                "on a task row",
            ] {
                assert!(said.contains(want), "{action:?}, {want}: {said}");
            }
        }
        let uses = sites::uses(&home, &yuki(), &id);
        assert_eq!(uses.len(), 3);
        for u in uses {
            assert!(!u.outcome.contains("on a task row"), "{}", u.outcome);
        }
    }

    /// A kept token: no answer, use log line or notice may hold it.
    const TOKEN: &str = "eden-token-do-not-print";

    /// An origin of the login's site, with its sign-in in local storage.
    fn kept_storage(origin: &str) -> Origin {
        Origin {
            origin: origin.into(),
            items: vec![
                ("eden-auth-tokens".into(), TOKEN.into()),
                ("persist:root".into(), "{}".into()),
            ],
        }
    }

    /// **`keep` keeps the site's own local storage with its cookies** (t71:
    /// GameChanger's sign-in is in local storage), and never says a value.
    /// "Nothing kept" only when there are neither.
    #[test]
    fn keep_keeps_the_sites_storage_with_its_cookies() {
        let (home, id) = with_login("keep-storage");
        let b = Browsers::default();
        let e = format!("{:#}", ask(&home, SiteAction::Keep, None, &b).unwrap_err());
        assert!(
            e.contains("Nothing kept") && e.contains("no cookies or storage"),
            "{e}"
        );
        *b.storage.borrow_mut() = vec![kept_storage(ORIGIN)];
        let said = ask(&home, SiteAction::Keep, None, &b).unwrap();
        assert!(
            said.contains("Kept the session for login.example.com (the storage of 1 origin)"),
            "{said}"
        );
        assert_eq!(sites::storage(&home, &yuki(), &id), *b.storage.borrow());
        assert_eq!(sites::state(&home, &yuki(), &id).state, "logged-in");
        never_holds(&home, &id, &[said, e], TOKEN);
    }

    /// **Over the cap, an origin's storage isn't kept**, whole or not at all,
    /// and the answer says so; the cookies, and an origin that fits, are.
    #[test]
    fn storage_over_the_cap_isnt_kept() {
        let (home, id) = with_login("keep-cap");
        let b = Browsers::default();
        *b.cookies.borrow_mut() = vec![cookie("sid")];
        let mut big = kept_storage(ORIGIN);
        big.items.push(("cache".into(), "x".repeat(STORAGE_MAX)));
        *b.storage.borrow_mut() = vec![big, kept_storage("https://app.example.com")];
        let said = ask(&home, SiteAction::Keep, None, &b).unwrap();
        assert!(
            said.contains("(1 cookie and the storage of 1 origin)"),
            "{said}"
        );
        assert!(
            said.contains("The storage of https://login.example.com wasn't kept"),
            "{said}"
        );
        let kept = sites::storage(&home, &yuki(), &id);
        assert_eq!(kept, vec![kept_storage("https://app.example.com")]);
        assert_eq!(sites::session(&home, &yuki(), &id).len(), 1);
    }

    /// **A keep with no page on a kept origin keeps what was kept there**
    /// (deploy's review of #1264, H1): it wasn't read, so it's carried over,
    /// counted in the cap, and named; an origin a page is on, though empty,
    /// is as read. With no page on the site, nothing is read, and nothing,
    /// cookies included, is written.
    #[test]
    fn a_keep_with_no_page_on_a_kept_origin_keeps_its_storage() {
        let (home, id) = with_login("keep-carry");
        let before = vec![
            kept_storage(ORIGIN),
            kept_storage("https://app.example.com"),
        ];
        sites::keep_storage(&home, &yuki(), &id, &before).unwrap();
        let b = Browsers::default();
        *b.cookies.borrow_mut() = vec![cookie("sid")];
        *b.storage.borrow_mut() = vec![Origin {
            origin: "https://app.example.com".into(),
            items: Vec::new(),
        }];
        let said = ask(&home, SiteAction::Keep, None, &b).unwrap();
        assert!(
            said.contains(
                "The storage of https://login.example.com wasn't read (no page of this turn is on it); what was kept stays."
            ),
            "{said}"
        );
        assert!(
            said.contains("(1 cookie and the storage of 1 origin)"),
            "{said}"
        );
        assert_eq!(
            sites::storage(&home, &yuki(), &id),
            vec![kept_storage(ORIGIN)],
            "carried over, and the empty one as read"
        );
        *b.cookies.borrow_mut() = Vec::new();
        *b.storage.borrow_mut() = Vec::new();
        let e = format!("{:#}", ask(&home, SiteAction::Keep, None, &b).unwrap_err());
        assert!(e.contains("Nothing kept"), "{e}");
        assert_eq!(
            sites::storage(&home, &yuki(), &id),
            vec![kept_storage(ORIGIN)]
        );
        assert_eq!(
            sites::session(&home, &yuki(), &id).len(),
            1,
            "nor the cookies"
        );
        never_holds(&home, &id, &[said, e], TOKEN);
    }

    /// **`open` puts the kept storage back into a page on its origin**, and
    /// names an origin no page is on: the agent opens it and calls again,
    /// which puts it back too, and sets the cookies again, harmlessly
    /// (deploy's review, 2). It asks for a keep again before the turn ends.
    #[test]
    fn open_puts_kept_storage_back_and_names_an_origin_no_page_is_on() {
        let (home, id) = with_login("open-storage");
        let both = vec![
            kept_storage(ORIGIN),
            kept_storage("https://app.example.com"),
        ];
        sites::keep_storage(&home, &yuki(), &id, &both).unwrap();
        let b = Browsers::default();
        b.on.borrow_mut().push(ORIGIN.into());
        let first = ask(&home, SiteAction::Open, None, &b).unwrap();
        for want in [
            "Its kept session is in this turn's browser: reload",
            "Its kept storage for https://app.example.com wasn't put back: no page of this turn is on it",
            "call action \"keep\" again before you finish",
        ] {
            assert!(first.contains(want), "{want}: {first}");
        }
        assert_eq!(*b.restored.borrow(), vec![both[0].clone()]);
        b.on.borrow_mut().push("https://app.example.com".into());
        let second = ask(&home, SiteAction::Open, None, &b).unwrap();
        assert!(!second.contains("wasn't put back"), "{second}");
        assert_eq!(b.restored.borrow().len(), 3, "both, the first again");
        never_holds(&home, &id, &[first, second], TOKEN);
    }

    /// **What the browser didn't take is said so, not as no page** (deploy's
    /// review of #1264, N1), and **a browser that fails altogether leaves the
    /// cookies in and the rest of the answer said** (N2), never a refusal.
    #[test]
    fn open_says_what_the_browser_didnt_take_and_never_refuses_for_it() {
        let (home, id) = with_login("open-not-taken");
        sites::keep_session(&home, &yuki(), &id, &[cookie("sid")]).unwrap();
        sites::keep_storage(&home, &yuki(), &id, &[kept_storage(ORIGIN)]).unwrap();
        let b = Browsers::default();
        b.on.borrow_mut().push(ORIGIN.into());
        b.refuse.borrow_mut().push(ORIGIN.into());
        let said = ask(&home, SiteAction::Open, None, &b).unwrap();
        assert!(
            said.contains(
                "Its kept storage for https://login.example.com couldn't be put back: the browser didn't take it."
            ),
            "{said}"
        );
        assert!(!said.contains("no page of this turn is on it"), "{said}");
        *b.storage_fails.borrow_mut() = true;
        let said2 = ask(&home, SiteAction::Open, None, &b).unwrap();
        assert!(
            said2.contains("couldn't be put back: the browser didn't list its pages."),
            "{said2}"
        );
        assert!(
            said2.contains("Its kept session is in this turn's browser"),
            "the cookies went in: {said2}"
        );
        assert!(said2.contains("To log in:"), "and how to log in: {said2}");
        never_holds(&home, &id, &[said, said2], TOKEN);
    }

    /// **`keep` keeps the site's own cookies, and never says one.** None
    /// found is said so.
    #[test]
    fn keep_keeps_the_session_unsaid() {
        let (home, id) = with_login("keep");
        let b = Browsers::default();
        let e = format!("{:#}", ask(&home, SiteAction::Keep, None, &b).unwrap_err());
        assert!(e.contains("Nothing kept"), "{e}");
        *b.cookies.borrow_mut() = vec![cookie("sid"), cookie("csrf")];
        let said = ask(&home, SiteAction::Keep, None, &b).unwrap();
        assert!(
            said.contains("Kept the session for login.example.com (2 cookies)"),
            "{said}"
        );
        assert_eq!(sites::session(&home, &yuki(), &id).len(), 2);
        assert_eq!(sites::state(&home, &yuki(), &id).state, "logged-in");
        never_holds(&home, &id, &[said], COOKIE);
    }

    /// **Setup's add saves with no check**, refusing only what can't be
    /// kept: not https, a username in the address, a second login for the
    /// site, and a machine where logins don't work.
    #[test]
    fn an_add_saves_with_no_check() {
        let (home, id) = with_login("add");
        let l = &sites::list(&home, &yuki())[0];
        assert_eq!(
            (l.id.as_str(), l.account.as_str()),
            (id.as_str(), "yuki@example.com")
        );
        assert_eq!(sites::state(&home, &yuki(), &id).state, "not-yet");
        for (url, why) in [
            ("http://login.example.com/", "must be https"),
            (
                "https://yuki:pw@login.example.com/",
                "mustn't have a username",
            ),
            ("https://login.example.com/again", "already kept"),
        ] {
            let e = add_with(
                &home,
                &yuki(),
                url,
                "yuki",
                "pw",
                1,
                true,
                vilago_sandbox::ABI_RESOLVE_UNIX,
            )
            .unwrap_err();
            assert!(e.contains(why), "{url}: {e}");
        }
        let e = add_with(
            &home,
            &yuki(),
            "https://other.example/",
            "yuki",
            "pw",
            1,
            false,
            99,
        )
        .unwrap_err();
        assert!(e.contains("in its container"), "{e}");
    }

    /// **Change edits the username too**; a new one drops the old account's
    /// session.
    #[test]
    fn change_edits_the_username() {
        let (home, id) = with_login("change");
        sites::keep_session(&home, &yuki(), &id, &[cookie("sid")]).unwrap();
        change(&home, &yuki(), &id, "yuki@example.com", "new-password").unwrap();
        assert_eq!(
            sites::session(&home, &yuki(), &id).len(),
            1,
            "same account, same session"
        );
        assert_eq!(
            *sites::password(&home, &yuki(), &id).unwrap(),
            "new-password"
        );
        change(&home, &yuki(), &id, "other@example.com", "new-password").unwrap();
        assert_eq!(sites::list(&home, &yuki())[0].account, "other@example.com");
        assert!(sites::session(&home, &yuki(), &id).is_empty());
        assert!(change(&home, &yuki(), "nope", "a", "b").is_err());
    }

    /// **After a Change, the row the refusal was found on is told, and
    /// handed again** -- only while it's open: a finished row gets nothing
    /// (deploy's review of v3, a).
    #[test]
    fn a_change_wakes_the_open_row_only() {
        use vilago_core::{Party, Pointer, Verb};
        let (home, id) = with_login("wake");
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let j1 = Party::Agent {
            instance: InstanceKey::new("yuki", "j1"),
        };
        let room = vilago_core::ConvId("room1".into());
        let row = tasks
            .create(vilago_core::NewRow {
                conv: room.clone(),
                by: Some(j1.clone()),
                verb: Verb::Do,
                pointer: Pointer::new("docs/a.md").unwrap(),
                to: j1,
                ..Default::default()
            })
            .unwrap()
            .id;
        let b = Browsers::default();
        let failed = SiteAction::Failed {
            refused: true,
            said: "Incorrect password".into(),
        };
        ask(&home, failed.clone(), Some(&row.0), &b).unwrap();
        change(&home, &yuki(), &id, "yuki@example.com", "new").unwrap();
        let notes = |tasks: &vilago_core::Tasks| {
            tasks
                .sweep(vilago_core::Sweep::Tick)
                .unwrap()
                .rows
                .into_iter()
                .find(|r| r.id == row)
                .unwrap()
                .notes
                .iter()
                .filter(|n| n.text.contains("Updated the login for login.example.com"))
                .count()
        };
        assert_eq!(notes(&tasks), 1);
        assert_eq!(typed_codes::wakes_owed(&home), vec![row.clone()]);
        assert!(typed_codes::wakes_owed(&home).is_empty(), "handed once");
        tasks
            .append(&row, &room, None, vilago_core::TaskAct::cancelled(None))
            .unwrap();
        ask(&home, failed, Some(&row.0), &b).unwrap();
        change(&home, &yuki(), &id, "yuki@example.com", "newer").unwrap();
        assert_eq!(notes(&tasks), 1, "a finished row isn't told");
        assert!(typed_codes::wakes_owed(&home).is_empty());
    }

    /// **A change after a failure found on no row gives its agent one**
    /// (#2058): its own, in the chat its turn was in, to log in again and
    /// carry on, owed a hand-out; once, though the person changes it again.
    #[test]
    fn a_change_after_a_failure_on_no_row_gives_its_agent_one() {
        let (home, id) = with_login("wake-no-row");
        let b = Browsers::default();
        let failed = SiteAction::Failed {
            refused: true,
            said: "Incorrect password".into(),
        };
        ask(&home, failed.clone(), None, &b).unwrap();
        assert_eq!(
            sites::failed_in(&home, &yuki(), &id).as_deref(),
            Some("room-1")
        );
        change(&home, &yuki(), &id, "yuki@example.com", "new").unwrap();
        let rows = vilago_core::Tasks::open(&home)
            .unwrap()
            .sweep(vilago_core::Sweep::Tick)
            .unwrap()
            .rows;
        assert_eq!(rows.len(), 1, "{rows:?}");
        let r = &rows[0];
        let j1 = vilago_core::Party::Agent {
            instance: InstanceKey::new("yuki", "j1"),
        };
        assert_eq!(
            r.title.as_deref(),
            Some("Log in to login.example.com again and carry on: the login is updated")
        );
        assert_eq!((&r.addressee, r.poster.as_ref()), (&j1, Some(&j1)));
        assert_eq!(r.origin, vilago_core::ConvId("room-1".into()));
        assert!(
            r.ask_note
                .as_deref()
                .is_some_and(|n| n.contains("call site_login again, and carry on")),
            "{:?}",
            r.ask_note
        );
        assert_eq!(typed_codes::wakes_owed(&home), vec![r.id.clone()]);
        // Changed again before it ran: the same row, not a second.
        ask(&home, failed, None, &b).unwrap();
        change(&home, &yuki(), &id, "yuki@example.com", "newer").unwrap();
        let again = vilago_core::Tasks::open(&home)
            .unwrap()
            .sweep(vilago_core::Sweep::Tick)
            .unwrap()
            .rows;
        assert_eq!(again.len(), 1, "once");
        assert!(typed_codes::wakes_owed(&home).is_empty(), "handed once");
    }

    /// **The log never names the person's username** (#2058's side
    /// finding): `open`'s first line is what the live log prints; the turn
    /// is still told it.
    #[test]
    fn the_log_line_hides_the_username() {
        let (home, _) = with_login("log-username");
        let b = Browsers::default();
        let said = ask(&home, SiteAction::Open, None, &b).unwrap();
        assert!(said.contains("the username is yuki@example.com"), "{said}");
        let logged = crate::turn_tools::for_the_log(
            "site_login",
            &vilago_tools::Outcome::Ok(said.clone()),
            &said,
        );
        assert!(!logged.contains("yuki@example.com"), "{logged}");
        assert!(
            logged.contains("the username is (hidden), and the login page is"),
            "{logged}"
        );
        assert_eq!(username_hidden("no username here"), "no username here");
        assert_eq!(
            username_hidden("the username is a, and b\nnext"),
            "the username is (hidden)\nnext"
        );
    }

    /// **The rules every action keeps**: a routed turn without the harness's
    /// browser, a machine where logins don't work, and an agent that has
    /// worked for someone else are refused, and nothing is typed.
    #[test]
    fn every_action_keeps_the_rules() {
        let (home, _) = with_login("rules");
        let b = Browsers::default();
        worked_for_another(&home, "yuki/j1");
        let e = format!(
            "{:#}",
            ask(&home, SiteAction::Password, None, &b).unwrap_err()
        );
        assert!(e.contains("worked for someone else"), "{e}");
        assert!(b.typed.borrow().is_empty());
        let e = format!("{:#}", ask(&home, SiteAction::Open, None, &b).unwrap_err());
        assert!(e.contains("worked for someone else"), "{e}");
        // **No login, and a rule fails: refused, and no ask is raised**
        // (#1201; deploy's review): the rules come before any row.
        let none = vilago_core::test_support::scratch("site-login-none");
        worked_for_another(&none, "yuki/j1");
        let e = format!("{:#}", ask(&none, SiteAction::Open, None, &b).unwrap_err());
        assert!(e.contains("There's no website login"), "{e}");
        assert!(
            vilago_core::Tasks::open(&none)
                .unwrap()
                .sweep(vilago_core::Sweep::Tick)
                .unwrap()
                .rows
                .is_empty(),
            "no row is raised"
        );
    }
}
