//! **Asking the person to add a website login** (#1201; Yuki, 2026-10-23 and
//! 2026-10-25). An agent that calls `site_login` for a site its person has
//! no login for used to be told only that one could be added in Setup; it
//! then raised a task of its own for the person, who had to find the form.
//! Now the harness raises the ask itself: a row on the person's Tasks card,
//! "Add your login for <host>", whose button opens Setup's site form with
//! the address filled in. The person types the username and password there;
//! nothing of them reaches the agent.
//! - **By the agent that asked** (deploy's review, 3), with its task named in
//!   the row's note, so the person sees who wants what, and where.
//! - **One open ask per host, and at most [`OPEN_MAX`] per person** (Yuki,
//!   2026-10-25): an agent a page or a mail steers can't fill the card with
//!   password asks. Checked under the task store's lock.
//! - **The agent's row waits, and comes back** ([`settle`], on the
//!   housekeeping tick): when a login covers the host, however it was added,
//!   or when the ask ends without one. The rows waiting are kept in
//!   `site-asks.json`, which a restart keeps; the stranded sweep passes them
//!   over ([`not_waiting_on_a_login_ask`]). One whose row ended meanwhile is
//!   dropped from it, and the ask is left to the person (#2058).
//! - **A turn with no row gets one** (#2058): a reply's ask keeps its agent
//!   and chat, and when the login is added, the agent gets a row of its own
//!   there to carry on (`work::parked::carry_on`), handed it at once. An ask
//!   closed without a login raises nothing: the person said no on their card.
//! - **A login for another host on the same site counts** (#2058): one saved
//!   under `creators.spotify.com` settles an ask for `accounts.spotify.com`,
//!   by the public suffix list, as the password's guard reckons a site, and
//!   the words say which host it's under. An ask for a host whose site has a
//!   login already isn't raised: the agent is pointed at that one.
//! - **An address is only a suggestion**: the add form's own checks still
//!   decide (https, no username or password in it, the machine's Landlock).

use crate::sites;
use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use vilago_browser::cookies;
use vilago_core::{
    AgentId, ForWhom, HumanId, InstanceKey, Party, Pointer, Row, TaskAct, TaskId, Verb,
};

/// The store of asks with rows waiting on them, under the home.
const FILE: &str = "site-asks.json";

/// **The flow an ask's button opens**: Setup's site form.
pub(crate) const FLOW: &str = "setup-site";

/// **The most asks to add a login open for one person** (Yuki, 2026-10-25).
pub(crate) const OPEN_MAX: usize = 5;

/// **An ask, and the agents' rows waiting on it.**
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Ask {
    /// The ask's own row.
    pub(crate) row: String,
    pub(crate) person: String,
    pub(crate) host: String,
    /// Each `(agent, row)` waiting on it.
    #[serde(default)]
    pub(crate) waiting: Vec<(String, String)>,
    /// **Each `(agent, chat)` that asked from a turn with no row** (#2058):
    /// it gets a row there when the login is added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) chats: Vec<(String, String)>,
}

/// The store's lock: held only to read or write it, never across the sites
/// store or the task store (deploy's review, 4).
fn lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

fn read(home: &Path) -> Vec<Ask> {
    std::fs::read(home.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write(home: &Path, asks: &[Ask]) -> Result<()> {
    vilago_core::atomic::replace(&home.join(FILE), &serde_json::to_vec(asks)?, Some(0o600))
        .context("the asks to add a login")
}

/// **The address an ask suggests**, from what the agent gave: an https
/// address keeps its own; a bare host is its https home page; an http one
/// is made https. None for one with a username or a password in it, or that
/// isn't an address.
pub(crate) fn suggestion(site: &str) -> Option<String> {
    let s = site.trim();
    let s = match s.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None if s.contains("://") => s.to_string(),
        None => format!("https://{s}/"),
    };
    if !s.starts_with("https://") || cookies::has_userinfo(&s) {
        return None;
    }
    // **A host is a host** (#1275's review, N3): letters, digits, dots and
    // hyphens, then a port, if any; so a junk address never becomes a row.
    let at = &s["https://".len()..];
    let host = at.split(['/', '?', '#']).next().unwrap_or_default();
    let (name, port) = host.rsplit_once(':').unwrap_or((host, ""));
    let named = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    let ported = host.rsplit_once(':').is_none()
        || (!port.is_empty() && port.len() <= 5 && port.chars().all(|c| c.is_ascii_digit()));
    (named && ported && !cookies::host_of(&s).is_empty()).then_some(s)
}

/// **Ask `person` to add their login for `site`, for `agent`'s turn**, as the
/// agent's words: a row raised, or the open one for its host joined. `row`
/// is the agent's own, which waits.
pub(crate) fn ask(
    home: &Path,
    person: &HumanId,
    agent: &str,
    conv: &vilago_core::ConvId,
    row: Option<&str>,
    site: &str,
) -> Result<String> {
    let Some(address) = suggestion(site) else {
        return Err(vilago_tools::refused(format!(
            "There's no website login for {}, and that isn't an https address without a username or a \
             password in it, so your person can't be asked to add one. Give the site's address.",
            site.trim()
        )));
    };
    let host = cookies::host_of(&address);
    if let Some(kept) = sites::covered(home, person, &[cookies::origin_of(&address)]) {
        return Err(vilago_tools::refused(format!(
            "Refused: {}.",
            sites::already_kept(&kept)
        )));
    }
    // **The site's login, under another of its hosts** (#2058): asked for
    // `accounts.spotify.com` with one kept for `creators.spotify.com`.
    if let Some(under) = sites::on_the_same_site(home, person, &host) {
        return Err(vilago_tools::refused(format!(
            "There's no login saved for {host}, but there is one for {under}, on the same site, so \
             your person wasn't asked to add one: call site_login with {under}. If {host} needs a \
             different login, tell them in chat."
        )));
    }
    let tasks = vilago_core::Tasks::open(home)?;
    let whose = Party::Human {
        human: person.clone(),
    };
    // **Who asked, and from which task** (deploy's review, 3), as its person
    // sees that task.
    let from = row
        .map(|r| {
            let title = tasks
                .view(&vilago_core::Viewer::Person { human: person })
                .ok()
                .and_then(|v| v.row(&TaskId(r.to_string())).cloned())
                .map(|x| x.title.unwrap_or(x.pointer.0));
            match title {
                Some(t) => format!(" from task {r} (\"{t}\")"),
                None => format!(" from task {r}"),
            }
        })
        .unwrap_or_default();
    let note = format!(
        "{agent} asked for this{from}. Check the address before you type a password: your agents \
         use this login only on {host}."
    );
    // **One open per host, at most [`OPEN_MAX`] a person**, on the board as
    // it is under the store's lock, so two asks can't both pass.
    let (mut open, mut full) = (None::<TaskId>, false);
    let made = tasks.create_checked(
        vilago_core::NewRow {
            conv: conv.clone(),
            by: Some(Party::Agent {
                instance: InstanceKey {
                    human: person.clone(),
                    agent: AgentId(agent.to_string()),
                },
            }),
            verb: Verb::Do,
            pointer: Pointer::new(address.clone()).context("an address")?,
            to: whose.clone(),
            note: Some(note),
            title: Some(format!("Add your login for {host}")),
            for_whom: Some(ForWhom::Person {
                human: person.clone(),
                unattended: false,
                call_when_done: false,
            }),
            opens: Some(FLOW.to_string()),
            ..Default::default()
        },
        |rows| {
            let asks: Vec<&Row> = rows
                .iter()
                .filter(|r| {
                    r.opens.as_deref() == Some(FLOW)
                        && r.addressee == whose
                        && !r.state.is_terminal()
                })
                .collect();
            if let Some(r) = asks.iter().find(|r| cookies::host_of(&r.pointer.0) == host) {
                open = Some(r.id.clone());
                anyhow::bail!("an ask for {host} is open");
            }
            if asks.len() >= OPEN_MAX {
                full = true;
                anyhow::bail!("{OPEN_MAX} asks are open");
            }
            Ok(())
        },
    );
    let ask_row = match (made, open) {
        (Ok(t), _) => t.id,
        (Err(_), Some(o)) => o,
        (Err(_), None) if full => {
            return Err(vilago_tools::refused(format!(
                "Refused: {OPEN_MAX} asks to add a login are already waiting on your person, so no \
                 other is raised. Tell them in chat which site you need, and ask again once they've \
                 dealt with one."
            )))
        }
        (Err(e), None) => return Err(e),
    };
    // Kept for the tick, a row waiting or not: it closes the ask when a login
    // is added through Setup itself, too (deploy's review, 6).
    {
        let _l = lock();
        let mut asks = read(home);
        let i = match asks.iter().position(|a| a.row == ask_row.0) {
            Some(i) => i,
            None => {
                asks.push(Ask {
                    row: ask_row.0.clone(),
                    person: person.0.clone(),
                    host: host.clone(),
                    waiting: Vec::new(),
                    chats: Vec::new(),
                });
                asks.len() - 1
            }
        };
        match row {
            Some(r) => {
                let w = (agent.to_string(), r.to_string());
                if !asks[i].waiting.contains(&w) {
                    asks[i].waiting.push(w);
                }
            }
            // **No row: the chat it asked from** (#2058).
            None => {
                let w = (agent.to_string(), conv.0.clone());
                if !asks[i].chats.contains(&w) {
                    asks[i].chats.push(w);
                }
            }
        }
        write(home, &asks)?;
    }
    let mut said = format!(
        "There's no website login for {host} yet. Your person was asked to add one: \"Add your login \
         for {host}\" is on their Board (row {}), and it opens Setup with the address filled in. \
         Don't raise a task for it, and don't ask for the username or password in chat: they type \
         them in Setup, and you never see them.",
        ask_row.0
    );
    match row {
        Some(r) => said.push_str(&format!(
            " Stop here, without calling task_act: {r} stays yours and comes back to you when \
             they've added it, or closed the ask."
        )),
        None => said.push_str(
            " Tell them in a line that you asked, and stop there: when they've added it, a task \
             comes back to you in this chat to log in and carry on, so don't wait for it or ask \
             again.",
        ),
    }
    Ok(said)
}

/// **The rows of `ids` not waiting on an ask to add a login** (deploy's
/// review, 1): what the stranded sweep and boot may report or hand out.
pub(crate) fn not_waiting_on_a_login_ask(home: &Path, ids: Vec<TaskId>) -> Vec<TaskId> {
    let asks = {
        let _l = lock();
        read(home)
    };
    let waiting: Vec<String> = asks
        .into_iter()
        .flat_map(|a| a.waiting.into_iter().map(|(_, r)| r))
        .collect();
    ids.into_iter()
        .filter(|id| !waiting.contains(&id.0))
        .collect()
}

/// **On the housekeeping tick: hand back the rows whose ask has settled.**
pub(crate) fn settle(at: vilago_home::here::Here<'_>) {
    if let Err(e) = settle_asks(at) {
        eprintln!("vilago: could not settle the asks to add a login: {e:#}");
    }
}

/// [`settle`]: the asks read, and the lock let go, before the sites store
/// and the task store are; taken again only to drop what was dealt with
/// (deploy's review, 4). A row that moved between is left as it is.
fn settle_asks(at: vilago_home::here::Here<'_>) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let asks = {
        let _l = lock();
        read(home)
    };
    if asks.is_empty() {
        return Ok(());
    }
    let tasks = vilago_core::Tasks::open(home)?;
    let rows = tasks.sweep(vilago_core::Sweep::Tick)?.rows;
    let (mut added, mut closed): (Vec<TaskId>, Vec<TaskId>) = (Vec::new(), Vec::new());
    let mut dealt: Vec<Dealt> = Vec::new();
    for a in &asks {
        let person = HumanId(a.person.clone());
        // **Where the login is kept**: the very host, or another of its site's
        // (#2058).
        let kept = match sites::find(home, &person, &a.host) {
            Some(_) => Some(a.host.clone()),
            None => sites::on_the_same_site(home, &person, &a.host),
        };
        let row = rows.iter().find(|r| r.id.0 == a.row);
        let open = row.is_some_and(|r| !r.state.is_terminal());
        if open && kept.is_none() {
            // **A waiter whose row ended is dropped** (#2058): it waits on
            // nothing now. The ask is its person's to close.
            let ended: Vec<(String, String)> = a
                .waiting
                .iter()
                .filter(|(_, w)| {
                    rows.iter()
                        .find(|r| r.id.0 == *w)
                        .is_none_or(|r| r.state.is_terminal())
                })
                .cloned()
                .collect();
            if !ended.is_empty() {
                dealt.push(Dealt {
                    row: a.row.clone(),
                    waiting: ended,
                    chats: Vec::new(),
                    whole: false,
                });
            }
            continue;
        }
        let under = |h: &str| match h == a.host {
            true => String::new(),
            false => format!(", saved under {h}"),
        };
        // **A login however added closes the ask** (deploy's review, 6):
        // as the harness, when it's still open.
        if let Some(r) = row.filter(|_| open) {
            let h = kept.as_deref().unwrap_or(&a.host);
            tasks.apply_as_harness(
                &r.id,
                &r.origin,
                None,
                Some(vilago_core::Action::Close),
                TaskAct::Closed {
                    note: Some(format!("Added the login for {}{}.", a.host, under(h))),
                    files: Vec::new(),
                    decided: false,
                    links: Vec::new(),
                },
                |r| !r.state.is_terminal(),
            )?;
        }
        for (_, w) in &a.waiting {
            // **One its person ended meanwhile is left as it is** (deploy's
            // review, 5).
            let Some(wr) = rows.iter().find(|r| r.id.0 == *w) else {
                continue;
            };
            if wr.state.is_terminal() {
                continue;
            }
            let text = match &kept {
                Some(h) if *h == a.host => format!(
                    "Your person added their login for {}: call site_login again.",
                    a.host
                ),
                Some(h) => format!(
                    "Your person added their login for {}'s site, saved under {h}: call \
                     site_login again with {h}.",
                    a.host
                ),
                None => format!(
                    "Your person closed the ask to add a login for {} without adding one.",
                    a.host
                ),
            };
            // The harness's words, by the harness (#1275's review, N2).
            let noted =
                tasks.append_if(&wr.id, &wr.origin, None, TaskAct::Noted { text }, |r| {
                    !r.state.is_terminal()
                })?;
            if noted.is_some() {
                if kept.is_some() {
                    added.push(wr.id.clone());
                } else {
                    closed.push(wr.id.clone());
                }
            }
        }
        // **A turn that had no row gets one, to carry on** (#2058), in the
        // chat it asked from; with no login, nothing: the card said it.
        if let Some(h) = &kept {
            for (agent, conv) in &a.chats {
                let key = InstanceKey {
                    human: person.clone(),
                    agent: AgentId(agent.clone()),
                };
                let note = format!(
                    "Your person added their login for {}{}. You asked for it in this chat, in \
                     a turn that wasn't on a task: call site_login with {h}, and carry on with \
                     what they asked you here.",
                    a.host,
                    under(h)
                );
                if let Some(id) = crate::work::parked::carry_on(
                    &tasks,
                    &vilago_core::ConvId(conv.clone()),
                    &key,
                    &format!("Log in to {h} and carry on: the login is added"),
                    &note,
                    &format!("https://{h}/"),
                )? {
                    added.push(id);
                }
            }
        }
        dealt.push(Dealt {
            row: a.row.clone(),
            waiting: a.waiting.clone(),
            chats: a.chats.clone(),
            whole: true,
        });
    }
    if !dealt.is_empty() {
        let _l = lock();
        let mut now = read(home);
        // A row that joined meanwhile stays, and is dealt with next tick.
        for d in &dealt {
            if let Some(a) = now.iter_mut().find(|a| a.row == d.row) {
                a.waiting.retain(|w| !d.waiting.contains(w));
                a.chats.retain(|w| !d.chats.contains(w));
            }
        }
        now.retain(|a| {
            !(a.waiting.is_empty()
                && a.chats.is_empty()
                && dealt.iter().any(|d| d.whole && d.row == a.row))
        });
        write(home, &now)?;
    }
    if added.is_empty() && closed.is_empty() {
        return Ok(());
    }
    let fresh = tasks.sweep(vilago_core::Sweep::Tick)?.rows;
    if !added.is_empty() {
        crate::work::hand_out(
            home,
            accounts,
            st,
            &fresh,
            &added,
            crate::work::Why {
                said: "was waiting on a website login its person has now added",
                because: "its person added the website login it asked for",
            },
        )?;
    }
    if !closed.is_empty() {
        crate::work::hand_out(
            home,
            accounts,
            st,
            &fresh,
            &closed,
            crate::work::Why {
                said: "was waiting on an ask to add a website login, which its person closed",
                because: "its person closed the ask to add a website login",
            },
        )?;
    }
    Ok(())
}

/// What a settle dealt with, of one ask: its waiters to drop, and whether
/// the ask itself is done with once none is left.
struct Dealt {
    row: String,
    waiting: Vec<(String, String)>,
    chats: Vec<(String, String)>,
    whole: bool,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use vilago_core::{State, Sweep, TaskAct, Tasks, Verb};

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    fn conv() -> vilago_core::ConvId {
        vilago_core::ConvId("room-yuki-j1".into())
    }

    /// A home where logins work, with an agent's row `j1` is on.
    fn home_with_a_row(tag: &str) -> (std::path::PathBuf, String) {
        let home = vilago_core::test_support::scratch(&format!("site-asks-{tag}"));
        crate::site_login::stand_ins(&home)
            .here
            .lock()
            .unwrap()
            .insert(home.clone());
        let tasks = Tasks::open(&home).unwrap();
        let made = tasks
            .create(vilago_core::NewRow {
                conv: conv(),
                by: Some(Party::Human { human: yuki() }),
                verb: Verb::Do,
                pointer: vilago_core::Pointer::new("Oswald's grades").unwrap(),
                to: Party::Agent {
                    instance: vilago_core::InstanceKey::new("yuki", "j1"),
                },
                ..Default::default()
            })
            .unwrap();
        (home, made.id.0)
    }

    fn rows(home: &Path) -> Vec<vilago_core::Row> {
        Tasks::open(home).unwrap().sweep(Sweep::Tick).unwrap().rows
    }

    fn asks_for(home: &Path) -> Vec<vilago_core::Row> {
        rows(home)
            .into_iter()
            .filter(|r| r.opens.as_deref() == Some(FLOW))
            .collect()
    }

    /// **No login raises one row, by the agent that asked**, opening Setup's
    /// site form with the address filled in, its task named; the agent is
    /// told to stop, and its row waits.
    #[test]
    fn no_login_raises_one_ask_by_the_agent_and_its_row_waits() {
        let (home, mine) = home_with_a_row("raise");
        let said = ask(&home, &yuki(), "j1", &conv(), Some(&mine), "web.gc.com").unwrap();
        let asks = asks_for(&home);
        assert_eq!(asks.len(), 1);
        let a = &asks[0];
        assert_eq!(a.title.as_deref(), Some("Add your login for web.gc.com"));
        assert_eq!(a.pointer.0, "https://web.gc.com/");
        assert_eq!(a.addressee, Party::Human { human: yuki() });
        assert_eq!(
            a.poster,
            Some(Party::Agent {
                instance: vilago_core::InstanceKey::new("yuki", "j1")
            })
        );
        let note = a.ask_note.clone().unwrap_or_default();
        assert!(
            note.contains(&mine) && note.contains("Oswald's grades"),
            "{note}"
        );
        let (row_word, stays) = (format!("row {}", a.id.0), format!("{mine} stays yours"));
        for want in [
            row_word.as_str(),
            "Don't raise a task for it",
            "Stop here, without calling task_act",
            stays.as_str(),
        ] {
            assert!(said.contains(want), "{want}: {said}");
        }
        assert_eq!(
            not_waiting_on_a_login_ask(&home, vec![TaskId(mine.clone())]),
            Vec::<TaskId>::new(),
            "its row is waiting, not stranded"
        );
    }

    /// **One open ask per host**: a second agent's ask joins it; and **at most
    /// [`OPEN_MAX`] open for a person**, beyond which none is raised.
    #[test]
    fn one_ask_per_host_and_at_most_five_a_person() {
        let (home, mine) = home_with_a_row("cap");
        ask(&home, &yuki(), "j1", &conv(), Some(&mine), "web.gc.com").unwrap();
        let again = ask(
            &home,
            &yuki(),
            "j2",
            &conv(),
            Some("t99"),
            "https://web.gc.com/login",
        )
        .unwrap();
        let asks = asks_for(&home);
        assert_eq!(asks.len(), 1, "joined, not raised");
        assert!(again.contains(&format!("row {}", asks[0].id.0)), "{again}");
        let kept = read(&home);
        assert_eq!(
            kept[0].waiting,
            [
                ("j1".to_string(), mine.clone()),
                ("j2".to_string(), "t99".to_string())
            ]
        );
        for h in ["a.example", "b.example", "c.example", "d.example"] {
            ask(&home, &yuki(), "j1", &conv(), None, h).unwrap();
        }
        let e = format!(
            "{:#}",
            ask(&home, &yuki(), "j1", &conv(), None, "f.example").unwrap_err()
        );
        assert!(
            e.contains("5 asks to add a login are already waiting on your person"),
            "{e}"
        );
        assert_eq!(asks_for(&home).len(), OPEN_MAX);
    }

    /// **The suggestion is only an address**: a bare host is its https home
    /// page, http becomes https, and one with a username, or none, is refused.
    #[test]
    fn a_suggestion_is_an_https_address_without_userinfo() {
        assert_eq!(
            suggestion("web.gc.com").as_deref(),
            Some("https://web.gc.com/")
        );
        assert_eq!(
            suggestion("http://web.gc.com/login").as_deref(),
            Some("https://web.gc.com/login")
        );
        assert_eq!(suggestion("https://yuki:pw@web.gc.com/"), None);
        assert_eq!(suggestion("not an address at all"), None);
        // **A host is a host** (#1275's review, N3): letters, digits, dots and
        // hyphens, and a port; anything else raises no row.
        assert_eq!(suggestion("javascript:alert(1)"), None);
        assert_eq!(suggestion("https://evil.com\\@web.gc.com/"), None);
        assert_eq!(suggestion("https://ex ample.com/"), None);
        assert_eq!(
            suggestion("web.gc.com:8443").as_deref(),
            Some("https://web.gc.com:8443/")
        );
    }

    /// **A login added, however it was** -- here through Setup itself, not
    /// the row -- closes the ask as the harness and gives the agent's row
    /// back, noted; and its row is an ordinary one again (deploy's review, 1,
    /// 6). The store is read from the file each tick, as after a restart (7).
    #[tokio::test]
    async fn a_login_added_closes_the_ask_and_gives_the_row_back() {
        let (home, mine) = home_with_a_row("added");
        ask(&home, &yuki(), "j1", &conv(), Some(&mine), "web.gc.com").unwrap();
        settle(vilago_home::here::Here::new(
            &home,
            &crate::accounts::AccountMap::new(),
            &crate::state::State::default(),
        ));
        assert!(!asks_for(&home)[0].state.is_terminal(), "nothing yet");
        crate::site_login::add_here(
            &home,
            &yuki(),
            "https://web.gc.com/",
            "yuki@example.com",
            "pw",
        )
        .unwrap();
        settle(vilago_home::here::Here::new(
            &home,
            &crate::accounts::AccountMap::new(),
            &crate::state::State::default(),
        ));
        let all = rows(&home);
        let a = all
            .iter()
            .find(|r| r.opens.as_deref() == Some(FLOW))
            .unwrap();
        assert_eq!(a.state, State::Closed);
        let r = all.iter().find(|r| r.id.0 == mine).unwrap();
        assert!(
            r.notes.iter().any(|n| n
                .text
                .contains("added their login for web.gc.com: call site_login again")),
            "{:?}",
            r.notes
        );
        let note = r
            .notes
            .iter()
            .find(|n| n.text.contains("added their login for web.gc.com"))
            .unwrap();
        assert_eq!(note.by, None, "the harness's words, by the harness (N2)");
        assert!(read(&home).is_empty(), "nothing waits now");
        assert_eq!(
            not_waiting_on_a_login_ask(&home, vec![TaskId(mine.clone())]),
            vec![TaskId(mine)],
            "an ordinary row again"
        );
    }

    fn settle_now(home: &Path) {
        settle(vilago_home::here::Here::new(
            home,
            &crate::accounts::AccountMap::new(),
            &crate::state::State::default(),
        ));
    }

    /// What the room's record says was handed out again, and how often.
    fn handed(home: &Path, id: &TaskId) -> usize {
        vilago_core::Timeline::open(home, &conv())
            .unwrap()
            .read_all()
            .unwrap()
            .iter()
            .filter(|e| {
                matches!(&e.kind, vilago_core::EventKind::Decision { what, .. }
                    if *what == format!("{} is being worked again", id.0))
            })
            .count()
    }

    /// **A reply's ask, with no row, gets one when the login is added**
    /// (#2058): j1's own, in the chat it asked from, to log in and carry on,
    /// handed it at once; and only once, after a restart, or a settle a
    /// restart cut short before the store was written.
    #[tokio::test]
    async fn a_reply_turns_ask_gets_a_row_to_carry_on_once_the_login_is_added() {
        let (home, mine) = home_with_a_row("no-row");
        let said = ask(&home, &yuki(), "j1", &conv(), None, "web.gc.com").unwrap();
        assert!(
            said.contains("a task comes back to you in this chat to log in and carry on"),
            "{said}"
        );
        assert_eq!(
            read(&home)[0].chats,
            [("j1".to_string(), conv().0)],
            "its chat is kept"
        );
        settle_now(&home);
        assert_eq!(rows(&home).len(), 2, "nothing yet: its row and the ask");
        let before = std::fs::read(home.join(FILE)).unwrap();
        crate::site_login::add_here(
            &home,
            &yuki(),
            "https://web.gc.com/",
            "yuki@example.com",
            "pw",
        )
        .unwrap();
        settle_now(&home);
        let j1 = Party::Agent {
            instance: vilago_core::InstanceKey::new("yuki", "j1"),
        };
        let carry: Vec<_> = rows(&home)
            .into_iter()
            .filter(|r| r.id.0 != mine && r.addressee == j1)
            .collect();
        assert_eq!(carry.len(), 1, "{carry:?}");
        let r = &carry[0];
        assert_eq!(
            r.title.as_deref(),
            Some("Log in to web.gc.com and carry on: the login is added")
        );
        assert_eq!((r.poster.as_ref(), &r.origin), (Some(&j1), &conv()));
        let note = r.ask_note.clone().unwrap_or_default();
        assert!(
            note.contains("call site_login with web.gc.com, and carry on"),
            "{note}"
        );
        assert_eq!(handed(&home, &r.id), 1, "handed to it at once");
        assert!(read(&home).is_empty(), "nothing waits now");
        // A restart's next tick, and then one whose last settle was cut short
        // before it wrote the store: the same row, not handed again.
        settle_now(&home);
        std::fs::write(home.join(FILE), &before).unwrap();
        settle_now(&home);
        let again: Vec<_> = rows(&home)
            .into_iter()
            .filter(|r| r.id.0 != mine && r.addressee == j1)
            .collect();
        assert_eq!(again.len(), 1, "once");
        assert_eq!(handed(&home, &r.id), 1, "handed once");
        assert!(read(&home).is_empty());
    }

    /// **An ask with no row its person closed raises nothing** (#2058), as a
    /// no to a held request doesn't: the card said it.
    #[tokio::test]
    async fn a_reply_turns_ask_closed_without_a_login_raises_nothing() {
        let (home, _) = home_with_a_row("no-row-closed");
        ask(&home, &yuki(), "j1", &conv(), None, "web.gc.com").unwrap();
        let a = asks_for(&home).remove(0);
        Tasks::open(&home)
            .unwrap()
            .append(
                &a.id,
                &a.origin,
                Some(Party::Human { human: yuki() }),
                TaskAct::Closed {
                    note: None,
                    files: Vec::new(),
                    decided: false,
                    links: Vec::new(),
                },
            )
            .unwrap();
        settle_now(&home);
        assert_eq!(rows(&home).len(), 2, "its row and the ask, no other");
        assert!(read(&home).is_empty(), "dealt with");
    }

    /// **A login under another host of the site settles the ask** (#2058):
    /// saved for `creators.spotify.com`, asked for `accounts.spotify.com`;
    /// the words say where it's saved. And an ask for a host whose site has a
    /// login already isn't raised: the agent is pointed at it.
    #[tokio::test]
    async fn a_login_under_another_host_of_the_site_settles_the_ask() {
        let (home, mine) = home_with_a_row("same-site");
        ask(
            &home,
            &yuki(),
            "j1",
            &conv(),
            Some(&mine),
            "accounts.spotify.com",
        )
        .unwrap();
        crate::site_login::add_here(
            &home,
            &yuki(),
            "https://creators.spotify.com/",
            "yuki@example.com",
            "pw",
        )
        .unwrap();
        settle_now(&home);
        let all = rows(&home);
        let a = all
            .iter()
            .find(|r| r.opens.as_deref() == Some(FLOW))
            .unwrap();
        assert_eq!(a.state, State::Closed);
        assert_eq!(
            a.outcome_note.as_deref(),
            Some("Added the login for accounts.spotify.com, saved under creators.spotify.com.")
        );
        let r = all.iter().find(|r| r.id.0 == mine).unwrap();
        assert!(
            r.notes.iter().any(|n| n.text.contains(
                "saved under creators.spotify.com: call site_login again with creators.spotify.com"
            )),
            "{:?}",
            r.notes
        );
        assert!(read(&home).is_empty());
        let e = format!(
            "{:#}",
            ask(&home, &yuki(), "j1", &conv(), None, "open.spotify.com").unwrap_err()
        );
        assert!(
            e.contains("there is one for creators.spotify.com, on the same site")
                && e.contains("call site_login with creators.spotify.com"),
            "{e}"
        );
        assert_eq!(asks_for(&home).len(), 1, "none raised");
    }

    /// **A waiter whose row ended is dropped** (#2058): `t3894` held
    /// `(j3, t3892)` for weeks after t3892 failed. The ask stays its
    /// person's, open.
    #[test]
    fn a_waiter_whose_row_ended_is_dropped() {
        let (home, mine) = home_with_a_row("stale");
        ask(&home, &yuki(), "j1", &conv(), Some(&mine), "web.gc.com").unwrap();
        ask(&home, &yuki(), "j2", &conv(), Some("t404"), "web.gc.com").unwrap();
        ask(&home, &yuki(), "j3", &conv(), None, "web.gc.com").unwrap();
        Tasks::open(&home)
            .unwrap()
            .append(
                &TaskId(mine.clone()),
                &conv(),
                Some(Party::Agent {
                    instance: vilago_core::InstanceKey::new("yuki", "j1"),
                }),
                TaskAct::Failed {
                    note: None,
                    files: Vec::new(),
                },
            )
            .unwrap();
        settle_now(&home);
        let kept = read(&home);
        assert_eq!(kept.len(), 1, "the ask is kept");
        assert!(kept[0].waiting.is_empty(), "{:?}", kept[0].waiting);
        assert_eq!(kept[0].chats.len(), 1, "a chat waits on the login itself");
        assert!(
            !asks_for(&home)[0].state.is_terminal(),
            "left to its person"
        );
    }

    /// **An ask its person closed without adding a login gives the row back
    /// saying so**; and **a waiting row its person ended meanwhile is left as
    /// it is** (deploy's review, 5).
    #[tokio::test]
    async fn an_ask_closed_without_a_login_says_so_and_an_ended_row_is_left() {
        let (home, mine) = home_with_a_row("closed");
        ask(&home, &yuki(), "j1", &conv(), Some(&mine), "web.gc.com").unwrap();
        ask(&home, &yuki(), "j2", &conv(), Some("t404"), "web.gc.com").unwrap();
        let tasks = Tasks::open(&home).unwrap();
        let a = asks_for(&home).remove(0);
        tasks
            .append(
                &a.id,
                &a.origin,
                Some(Party::Human { human: yuki() }),
                TaskAct::Closed {
                    note: None,
                    files: Vec::new(),
                    decided: false,
                    links: Vec::new(),
                },
            )
            .unwrap();
        settle(vilago_home::here::Here::new(
            &home,
            &crate::accounts::AccountMap::new(),
            &crate::state::State::default(),
        ));
        let r = rows(&home).into_iter().find(|r| r.id.0 == mine).unwrap();
        assert!(
            r.notes.iter().any(|n| n
                .text
                .contains("closed the ask to add a login for web.gc.com without adding one")),
            "{:?}",
            r.notes
        );
        assert!(read(&home).is_empty(), "t404 isn't there, so it is dropped");
    }
}
