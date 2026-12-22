//! **Setup's side of Ponto's connections** (`docs/designs/2026-10-31-ponto.md`,
//! step 5): the person connects a service from their own seat card -- a
//! catalog entry, or one by hand -- pastes its key sealed, sees it checked,
//! and then has a row under Connections with Change rules, Replace key and
//! Disconnect.
//!
//! **From the person's own seat card, in their one-to-one,** as every Setup
//! flow is (#805):
//! - **A key,** sealed in a handoff for [`FLOW`]. `keycard::submitted` opens
//!   it and hands it to [`keep`] with what was sealed beside it
//!   ([`Sealed`]): a catalog entry by its id, the by-hand form, or a linked
//!   connection whose key it replaces. It's answered as every flow is, with
//!   `handoff.result`.
//! - **`ponto.rules`:** a linked connection's rule and groups switch
//!   ([`rules`]).
//! - **`ponto.unlink`:** Disconnect ([`unlink`]). It forgets the key and
//!   leaves the person a task to revoke it where they made it, as Bluesky's
//!   Disconnect does. Revoking upstream is step 8.
//! - **`ponto.approve_tools`:** an MCP server's tools as listed now
//!   ([`approve_tools`], step 9c).
//! - **`ponto.dismiss`:** a draft an agent made, forgotten unlinked
//!   ([`dismiss`], step 6b).
//! - **`ponto.ssh_scan`, `ponto.ssh_link`, `ponto.ssh_rules` and
//!   `ponto.ssh_unlink`:** an SSH connection's (step 17a,
//!   [`crate::ssh_setup`]). A scan is answered `ponto.ssh_keys`.
//!
//! Those are answered with `ponto.result {request, id, ok, said}`.
//!
//! **A connection an agent drafts** (step 6b) waits in the person's
//! "Drafted for you" ([`draft_facts`]), in the harness's words beside the
//! agent's, after a line in the agent's one-to-one opens it ([`open_draft`]).
//! Its paste seals the draft's id, and its description is built from the
//! draft the harness kept, never from what the device sends: one drafted
//! again meanwhile is a new id, so the one the person looked at is the one
//! that links, and is then forgotten.
//!
//! **A remote MCP server** (step 9c) is connected by hand, from its address:
//! its check is listing its tools, which are kept as its first list, and its
//! page shows them.
//!
//! **What the device sends is never a description** (j2's N1 on #1358). A
//! catalog entry is built from this build's catalog, and a form's fields
//! are written into a description here. So `origin` and the terms line are
//! the harness's.
//!
//! **A key is checked before it's kept,** with its description's test
//! request ([`check`]). A key that fails keeps nothing.

use crate::state::State;
use anyhow::{bail, Context as _, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use vilago_core::ponto::{self, catalog, draft, form::Form, Connection, Description, Id, Rule};
use vilago_core::{HumanId, Secret};
use vilago_home::here::Here;

/// **The handoff flow every Ponto key is pasted through**, whatever
/// connection it's for: what it's for is sealed with it ([`Sealed`]).
pub(crate) const FLOW: &str = vilago_core::keycards::PONTO_KEY;
/// The kind of secret [`FLOW`]'s handoff seals.
pub(crate) const SECRET_TYPE: &str = "ponto-token";

/// **What the paste sealed beside the key**: exactly one of a catalog
/// entry, a form, a draft or a connection to replace the key of, and for a
/// new one the person's choices. Sealed, so nothing in transit can point a key at
/// another connection.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Sealed {
    /// A catalog entry, by its id.
    catalog: Option<String>,
    /// The by-hand form.
    form: Option<Form>,
    /// **A linked connection, by its id, whose key this replaces.** Its rule
    /// and switch stay as they are: Change rules changes those.
    replace: Option<String>,
    rule: Rule,
    groups: bool,
    /// For a catalog entry on the person's own network.
    private_host: Option<String>,
    /// **What the person filled in**, for a catalog entry that asks
    /// (`ponto::Asks`): Atlassian's email, and its site's name.
    username: Option<String>,
    site: Option<String>,
    /// Trello's API key, for an entry that asks for a value
    /// (`ponto::Asks::value`).
    value: Option<String>,
    /// Their own server's host, for an entry that asks for one
    /// (`ponto::Asks::host`): Nextcloud's, Mastodon's.
    host: Option<String>,
    /// **Their default region**, for an entry that asks for one
    /// (`ponto::Asks::region`, step 18c profiles): AWS's, optional.
    region: Option<String>,
    /// **A draft an agent made, by its id** (step 6b): its description is
    /// the harness's kept draft's, and the draft is forgotten once linked.
    draft: Option<String>,
    /// **For everyone on the vilago** (#1830): the install's operator's
    /// choice, for a service the catalog lets be shared. Refused from anyone
    /// else, or for any other service, whatever a card sends.
    everyone: bool,
}

/// **A key kept**: what the card and the chat say.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Kept {
    pub(crate) name: String,
    /// **Its id**, which the Board's Rules screen names it by: a hand-made
    /// one's is the harness's own (`form::fresh_id`).
    pub(crate) id: String,
    /// The card's line: "GitHub is connected, signed in as yuki."
    pub(crate) note: String,
    /// The chat's: that, then what agents see and may do, in the harness's
    /// own words.
    pub(crate) line: String,
}

fn config_dir(home: &Path, person: &HumanId) -> PathBuf {
    crate::config::Config::capabilities_config_dir(home, &person.0)
}

/// **Keep the key a Setup flow sealed**, for the connection [`Sealed`]
/// names, once it passes its test. Or why not, in words the person reads,
/// never holding the key: nothing is kept then.
pub(crate) async fn keep(
    home: &Path,
    person: &HumanId,
    secret: Secret,
    sealed: &serde_json::Value,
) -> Result<Kept, String> {
    let sealed: Sealed = serde_json::from_value(sealed.clone())
        .map_err(|_| "the card sent a connection this build can't read".to_string())?;
    let replacing = sealed.replace.is_some();
    let drafted = sealed.draft.clone();
    let everyone = sealed.everyone;
    // **For everyone on the vilago** (#1830): kept in the install-wide store,
    // its server installed as everyone's, not as the operator's.
    let keeper = if everyone {
        crate::ponto_shared::owner()
    } else {
        person.clone()
    };
    let cfg = crate::ponto_shared::cfg_of(home, &keeper);
    // **Installed now, though under a week old** (Ponto step 10b4): its
    // person said so on the form, which the description doesn't keep.
    let now = sealed
        .form
        .as_ref()
        .and_then(|f| f.local.as_ref())
        .is_some_and(|l| l.now);
    // **Its id held until it's kept or not** (j2's note on #1487), across
    // the install, the listing and the saving.
    let (d, _held) =
        described_and_held(&cfg, sealed, serves_one_person(home)).map_err(|e| format!("{e:#}"))?;
    // **For everyone on the vilago** (#1830): only the operator's, only for
    // a shareable service, and never a replaced key or a draft.
    if everyone {
        if let Some(why) = not_for_everyone(home, person, &d, replacing || drafted.is_some()) {
            return Err(why);
        }
    }
    // **No key where it takes none** (Ponto step 10c2): a local server whose
    // command and values put {key} nowhere is kept with a key of the
    // harness's own, which nothing is given. A key pasted for it would go
    // nowhere, so none is taken.
    let secret = if d.keyless() {
        Secret::from(crate::proxy::random_hex().as_str())
    } else {
        secret
    };
    starts_as_its_entry_says(&d, &secret)?;
    ponto::check_secret(&secret)
        .and_then(|()| d.takes(&secret))
        .map_err(|e| format!("{e:#}"))?;
    // **A new program's server is installed first** (Ponto step 10a3), so
    // its tools can be listed: nothing of it is kept unless they are.
    let installs = !replacing
        && matches!(
            &d.kind,
            ponto::Kind::LocalMcp {
                binary: Some(_),
                ..
            }
        );
    let d = if installs {
        installed(home, &keeper, d, now).await?
    } else {
        d
    };
    let forget_install = |why: String| {
        if installs {
            crate::mcp_local::stop(home, &keeper, d.id.as_str());
        }
        why
    };
    // **An MCP server's check is listing its tools** (step 9c), through the
    // way out as every check goes: its first list, kept once it's linked.
    // A local server's too (10a3), started as its calls will be.
    let tools = match &d.kind {
        ponto::Kind::RemoteMcp { .. } | ponto::Kind::LocalMcp { .. } => Some(
            crate::mcp_adopt::list_tools(home, &keeper, &d, &secret)
                .await
                .map_err(|e| forget_install(format!("{} didn't take the key: {e:#}", d.name)))?,
        ),
        _ => None,
    };
    let signed_in_as = match &tools {
        Some(_) => None,
        None => check(home, person, &d, &secret)
            .await
            .map_err(|e| format!("{} didn't take the key: {e:#}", d.name))?,
    };
    let (c, d2) = (cfg.clone(), d.clone());
    tokio::task::spawn_blocking(move || {
        ponto::link(&c, &d2, &secret, vilago_core::now())?;
        // **Linked, so no longer drafted** (step 6b): Setup's list shows
        // the row, not the draft as well.
        if let Some(id) = &drafted {
            if let Err(e) = draft::forget(&c, id) {
                eprintln!("vilago: a linked draft, {id}, wasn't forgotten: {e:#}");
            }
        }
        // **A local server drafted by its name, now connected** (Ponto step
        // 10c3): its person connected it from the program form, which the
        // draft prefilled, so the draft by that name is done.
        if matches!(d2.kind, ponto::Kind::LocalMcp { .. }) {
            for p in draft::pending(&c, vilago_core::now()) {
                if p.draft.mcp_server.is_some() && p.draft.name.eq_ignore_ascii_case(&d2.name) {
                    if let Err(e) = draft::forget(&c, &p.id) {
                        eprintln!(
                            "vilago: a connected draft, {}, wasn't forgotten: {e:#}",
                            p.id
                        );
                    }
                }
            }
        }
        ponto::set_account(&c, &d2.id, signed_in_as.as_deref())
    })
    .await
    .map_err(|_| forget_install("the key couldn't be kept".to_string()))?
    .map_err(|e| forget_install(format!("the key couldn't be kept: {e:#}")))?;
    println!(
        "vilago: {} {} {}'s key",
        person.0,
        if replacing { "replaced" } else { "connected" },
        d.id
    );
    // **A replaced key reaches the turns running with the old one** (#1520
    // S9): it may have been replaced because it was out.
    if replacing {
        crate::held::connection_changed(home, person, d.id.as_str());
    }
    // Kept after the key: one that couldn't be is listed again in the
    // background by the first turn that finds none.
    let listed = tools.and_then(|t| {
        crate::mcp_adopt::listed(home, &keeper, &d, t, vilago_core::now())
            .map_err(|e| eprintln!("vilago: {}'s {} tools weren't kept: {e:#}", person.0, d.id))
            .ok()
    });
    let (mut note, mut line) = said_kept(
        &d,
        ponto::account(&cfg, &d.id).as_deref(),
        replacing,
        listed.as_ref(),
    );
    if everyone {
        let shared = " It's for everyone on this vilago: everyone's agents here can use it, and \
                      everyone's searches use your key and your plan.";
        note.push_str(shared);
        line.push_str(shared);
    }
    Ok(Kept {
        name: d.name.clone(),
        id: d.id.to_string(),
        note,
        line,
    })
}

/// **A new local server's program, installed in its own directory** (Ponto
/// step 10a3): its command then starts from the path it was installed at,
/// never by a name looked up anywhere else. Or why not, in words the person
/// reads, with nothing left of it.
async fn installed(
    home: &Path,
    person: &HumanId,
    mut d: Description,
    now: bool,
) -> Result<Description, String> {
    let ponto::Kind::LocalMcp {
        command,
        env,
        binary: Some(b),
        ..
    } = &d.kind
    else {
        return Ok(d);
    };
    let Some(mise) = mise_of(home) else {
        return Err(format!(
            "{} wasn't installed: this machine has no mise, which installs a program's server",
            d.name
        ));
    };
    let (h, p, id, b, c, e) = (
        home.to_path_buf(),
        person.clone(),
        d.id.to_string(),
        b.clone(),
        command.clone(),
        env.clone(),
    );
    let done = tokio::task::spawn_blocking(move || {
        crate::mcp_local::install_program(&h, &p, &id, &b, &c, &e, &mise, now)
    })
    .await
    .map_err(|_| format!("{} wasn't installed", d.name))?
    .map_err(|e| format!("{} wasn't installed: {e:#}", d.name))?;
    if let ponto::Kind::LocalMcp {
        command,
        env,
        runtime,
        tree,
        ..
    } = &mut d.kind
    {
        // **As installed**: its program's path in its own directory, or a
        // bundle's command and values as its manifest gave them (10b4b).
        *command = done.command;
        *env = done.env;
        *runtime = done.runtime;
        *tree = Some(done.tree);
    }
    d.check().map_err(|e| {
        crate::mcp_local::stop(home, person, d.id.as_str());
        format!("{} wasn't installed: {e:#}", d.name)
    })?;
    Ok(d)
}

/// **The mise that installs a program's server**: the install's own.
fn mise_of(home: &Path) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(m) = crate::ponto_setup::stand_ins(home)
        .mise
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
    {
        return Some(m.clone());
    }
    let _ = home;
    vilago_core::mise::bin()
}

/// **This module's test stand-ins, the install's** (#1700, after #1661's
/// steps): what were test-only statics keyed by home, each read through its
/// install now, its key as before.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct StandIns {
    /// **A test's fake mise, by home** ([`mise_of`]).
    pub(crate) mise: std::sync::Mutex<std::collections::HashMap<PathBuf, PathBuf>>,
    /// **A key's test**, by home, in place of the way out ([`check`]).
    pub(crate) check: std::sync::Mutex<std::collections::HashMap<PathBuf, StandIn>>,
    /// **A revoke's answer**, by home, in place of the way out and the
    /// service.
    pub(crate) revoke: std::sync::Mutex<std::collections::HashMap<PathBuf, RevokeStandIn>>,
}

/// `home`'s [`StandIns`].
#[cfg(test)]
pub(crate) fn stand_ins(home: &Path) -> &'static StandIns {
    vilago_core::install::Install::of(home).get::<StandIns>()
}

/// **Whether this install serves one person** (Yuki, 2026-11-03): its
/// registry names one human, who runs it. Read from `state.json` alone,
/// never written; one that can't be read serves several, so an entry
/// offered only to one person isn't offered.
pub(crate) fn serves_one_person(home: &Path) -> bool {
    std::fs::read(crate::state::state_path(home))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["registry"]["humans"].as_array().map(|h| h.len() == 1))
        .unwrap_or(false)
}

/// **Who runs this install** (#1830), and their name: its registry's
/// operator, read from `state.json` alone, never written. `None` where it
/// can't be read.
pub(crate) fn operator(home: &Path) -> Option<(HumanId, String)> {
    let v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(crate::state::state_path(home)).ok()?).ok()?;
    let r: vilago_core::Humans = serde_json::from_value(v["registry"].clone()).ok()?;
    let op = r.operator()?.clone();
    let name = r
        .human_names()
        .get(&op)
        .cloned()
        .unwrap_or_else(|| op.0.clone());
    Some((op, name))
}

/// Whether `person` runs this install ([`operator`]).
fn runs_it(home: &Path, person: &HumanId) -> bool {
    operator(home).is_some_and(|(op, _)| &op == person)
}

/// **Why `d` isn't connected for everyone on the vilago, if it isn't**
/// (#1830), in words the person reads: only the operator may; only for a
/// service the catalog lets be shared ([`catalog::shareable`]), connected
/// new; not beside one of their own for it, which wins for their agents;
/// and once.
fn not_for_everyone(
    home: &Path,
    person: &HumanId,
    d: &Description,
    not_new: bool,
) -> Option<String> {
    match operator(home) {
        Some((op, _)) if &op == person => {}
        Some((_, name)) => {
            return Some(format!(
                "Only {name}, who runs this vilago, can connect a service for everyone on it, \
                 so nothing was kept."
            ))
        }
        None => {
            return Some(
                "Only the person who runs this vilago can connect a service for everyone on \
                 it, so nothing was kept."
                    .into(),
            )
        }
    }
    if not_new || !catalog::shareable(d) {
        return Some(format!(
            "{} can't be for everyone on this vilago: only a service whose key is a plan, and \
             whose answers are nobody's own, can be. Nothing was kept.",
            d.name
        ));
    }
    if crate::ponto_shared::own_wins(&ponto::load(&config_dir(home, person)).connections, d) {
        return Some(format!(
            "You have {} connected just for you, which your agents would use instead. \
             Disconnect it first, then connect it for everyone. Nothing was kept.",
            d.name
        ));
    }
    if crate::ponto_shared::own_wins(&crate::ponto_shared::load(home), d) {
        return Some(format!(
            "{} is already for everyone on this vilago. Nothing was kept.",
            d.name
        ));
    }
    None
}

/// **Why a description can't be linked on an install that serves several
/// people** ([`catalog::Entry::personal_only`]): it's such an entry, or a
/// key by hand or drafted for one of such an entry's hosts.
fn for_one_person(d: &Description) -> Result<()> {
    if let Some(e) = catalog::entries().iter().find(|e| {
        e.personal_only
            && (e.id() == &d.id && d.origin == ponto::Origin::Catalog
                || e.description.hosts.iter().any(|h| d.hosts.contains(h)))
    }) {
        bail!(
            "{} is offered only on an install that serves one person: its terms keep several \
             people's personal keys for apps that sign in",
            e.description.name
        );
    }
    Ok(())
}

/// **A catalog connection's key starts as its entry says** (Stripe's
/// restricted keys, `rk_`): a key of another kind is refused before it's
/// checked or kept, and never said. **And a connection by hand for a
/// catalog service's host** (#1708, PR 3), as that service's: its own form
/// naming `api.stripe.com` takes a restricted key alone too.
fn starts_as_its_entry_says(d: &Description, secret: &Secret) -> Result<(), String> {
    let own = catalog::find(d.id.as_str()).filter(|_| d.origin == ponto::Origin::Catalog);
    for e in own.iter().chain(&catalog::entries_on_its_hosts(d)) {
        if e.key_starts.is_empty()
            || e.key_starts
                .iter()
                .any(|p| secret.expose().starts_with(p.as_str()))
        {
            continue;
        }
        let whose = if own.is_some() {
            d.name.clone()
        } else {
            format!("{}, at {}'s host,", d.name, e.description.name)
        };
        return Err(format!(
            "{whose} takes only a key that starts {}: that's another kind of key, so nothing was \
             kept",
            e.key_starts.join(" or ")
        ));
    }
    Ok(())
}

/// **The setups under way**, by person and connection id: their config
/// folder and the id each will be kept under (j2's note on #1487).
static UNDER_WAY: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<(PathBuf, String)>>,
> = std::sync::LazyLock::new(Default::default);

/// **The ids held for `cfg`'s person** (j2's note on #1489): setups under
/// way, which a new connection's fresh id takes none of, whichever flow
/// links it.
pub(crate) fn held_ids(cfg: &Path) -> Vec<Id> {
    UNDER_WAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(c, _)| c == cfg)
        .filter_map(|(_, id)| Id::parse(id).ok())
        .collect()
}

/// **Holds `id` for `cfg`'s person as a setup under way would**, for a
/// test, until what's returned is dropped.
#[cfg(test)]
pub(crate) fn hold_for_test(cfg: &Path, id: &str) -> impl Drop {
    UNDER_WAY
        .lock()
        .unwrap()
        .insert((cfg.to_path_buf(), id.to_string()));
    Held(cfg.to_path_buf(), id.to_string())
}

/// **One setup's hold on its connection's id**, given up when it's done.
struct Held(PathBuf, String);

impl Drop for Held {
    fn drop(&mut self) {
        UNDER_WAY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(self.0.clone(), self.1.clone()));
    }
}

/// **The description a paste is for, its id held while it's set up** (j2's
/// note on #1487). Two setups of the same name at once would otherwise get
/// the same fresh id, and the second's install would remove the first's
/// directory while the first was listed, then save over it. So an id under
/// way counts as taken: a new one gets the next (`acme-2`). And a second
/// setup for an id under way, a catalog entry's or a key replaced, is
/// refused until the first is done.
fn described_and_held(cfg: &Path, s: Sealed, one_person: bool) -> Result<(Description, Held)> {
    let mut under_way = UNDER_WAY.lock().unwrap_or_else(|e| e.into_inner());
    let busy: Vec<Id> = under_way
        .iter()
        .filter(|(c, _)| c == cfg)
        .filter_map(|(_, id)| Id::parse(id).ok())
        .collect();
    let d = describe(cfg, s, one_person, &busy)?;
    let key = (cfg.to_path_buf(), d.id.to_string());
    if !under_way.insert(key.clone()) {
        bail!(
            "{} is being set up already: try again once that's done",
            d.name
        );
    }
    Ok((d, Held(key.0, key.1)))
}

/// **The description a paste is for**, built here and never taken from
/// the device, never under an id in `busy`. A new one on an install that
/// serves several people is refused where it's for one person only
/// ([`for_one_person`]).
fn describe(cfg: &Path, s: Sealed, one_person: bool, busy: &[Id]) -> Result<Description> {
    let replacing = s.replace.is_some();
    let d = describe_any(cfg, s, busy)?;
    if !one_person && !replacing {
        for_one_person(&d)?;
    }
    Ok(d)
}

fn describe_any(cfg: &Path, s: Sealed, busy: &[Id]) -> Result<Description> {
    let loaded = ponto::load(cfg);
    let taken = taken(&loaded);
    // **A fresh id is none linked and none under way**; "already
    // connected" is said of the linked alone.
    let not_fresh: Vec<Id> = taken.iter().chain(busy).cloned().collect();
    match (s.catalog, s.form, s.replace, s.draft) {
        (Some(c), None, None, None) => {
            let e = catalog::find(&c).with_context(|| format!("the catalog has no {c:?}"))?;
            if taken.contains(e.id()) {
                bail!(
                    "{} is already connected: replace its key in Connections",
                    e.description.name
                );
            }
            let private_host = s
                .private_host
                .as_deref()
                .map(|h| ponto::PrivateHost::parse(h.trim()))
                .transpose()?;
            let d = e.describe(&catalog::Choices {
                rule: s.rule,
                groups: s.groups,
                private_host,
                filled: catalog::Filled {
                    username: s.username,
                    site: s.site,
                    value: s.value,
                    host: s.host,
                    region: s.region,
                },
            })?;
            // **A host its person names is theirs alone** (j2 on t4204):
            // never one a catalog entry or another connection names, nor a
            // site under an entry's own domain (`acme.atlassian.net`).
            if let Some(h) = d.asks.named_host() {
                if let Some(o) = catalog::entries()
                    .iter()
                    .find(|o| o.description.hosts.contains(&h) || o.description.asks.has_site(&h))
                {
                    bail!(
                        "{h} is {}'s, so it can't be your {}",
                        o.description.name,
                        d.name
                    );
                }
                if let Some(c) = loaded
                    .connections
                    .iter()
                    .find(|c| c.description.hosts_now().contains(&h))
                {
                    bail!(
                        "{h} is where your {} connection goes already",
                        c.description.name
                    );
                }
            }
            Ok(d)
        }
        // **Only a catalog entry asks** for anything beside the key.
        _ if s.username.is_some()
            || s.site.is_some()
            || s.value.is_some()
            || s.host.is_some()
            || s.region.is_some() =>
        {
            bail!(
                "only a catalog entry that asks takes a user name, a site, a value, a host or a \
                 region"
            )
        }
        (None, Some(f), None, None) => {
            if s.private_host.is_some() {
                bail!("a form names its own address");
            }
            f.describe(ponto::form::fresh_id(&f.name, &not_fresh), s.rule, s.groups)
        }
        // **Replace key keeps today's entry** (deploy's N1 on #1376): its page
        // shows the entry's hosts, so a host the catalog added is taken now.
        // **Never a move that waits for its OK** (j2 on #1846): while a
        // taken list's does, the key goes where it goes now.
        (None, None, Some(r), None) => {
            let d = &linked(&loaded.connections, &r)?.description;
            Ok(ponto::published::replaced(d))
        }
        // **A draft, as the harness kept it** (step 6b): checked again now,
        // since the catalog and the person's connections may have changed.
        // No address of the person's own comes from a draft (j9's Q3).
        (None, None, None, Some(id)) => {
            if s.private_host.is_some() {
                bail!("a draft names no address on your own network");
            }
            let p = draft::find(cfg, &id, vilago_core::now()).context(
                "that draft is gone: it was dismissed, drafted again, or left a week. Your \
                 agent can draft it again",
            )?;
            let name = p.draft.name.trim();
            if let Some(c) = loaded
                .connections
                .iter()
                .find(|c| c.description.name.eq_ignore_ascii_case(name))
            {
                bail!(
                    "{} is connected already, and a draft doesn't change a connection",
                    c.description.name
                );
            }
            p.describe(&not_fresh, s.rule, s.groups)
        }
        _ => bail!("the card didn't say which one connection the key is for"),
    }
}

/// **The ids a new connection can't take**: each linked one's. A directory
/// this build skips still has its name, so it isn't taken either.
pub(crate) fn taken(loaded: &ponto::Loaded) -> Vec<Id> {
    loaded
        .connections
        .iter()
        .map(|c| c.description.id.clone())
        .chain(loaded.skipped.iter().filter_map(|k| Id::parse(&k.dir).ok()))
        .collect()
}

fn linked<'a>(all: &'a [Connection], id: &str) -> Result<&'a Connection> {
    all.iter()
        .find(|c| c.description.id.as_str() == id)
        .context("that connection isn't connected")
}

/// **What the card and the chat say once a key is kept**, in the harness's
/// own words: that it's connected, then what agents see, where the key goes
/// and what the rule lets them do. An MCP server's say what it lists.
pub(crate) fn said_kept(
    d: &Description,
    signed_in_as: Option<&str>,
    replacing: bool,
    mcp: Option<&crate::mcp_adopt::Kept>,
) -> (String, String) {
    if let Some(k) = mcp {
        return said_kept_mcp(d, replacing, k);
    }
    let who = signed_in_as
        .map(|a| format!(", signed in as {a}"))
        .unwrap_or_default();
    let head = if replacing {
        format!("{}'s key is replaced{who}.", d.name)
    } else {
        format!("{} is connected{who}.", d.name)
    };
    // **Its person's own host among them** (`Asks::host`, `Asks::site`): a
    // Mastodon's is its only one.
    let mut hosts: Vec<String> = d.hosts_now().iter().map(|h| h.to_string()).collect();
    hosts.extend(d.private_host.iter().map(|h| h.to_string()));
    let sees = match d.placeholder.env.as_slice() {
        // **A key that signs is a profile of its own** (step 18c,
        // profiles), and AWS's variables too while it's their only one.
        _ if d.placement == ponto::Placement::SigV4 => format!(
            " Agents use it as the AWS profile {id}{}, and through AWS's own variables while \
             it's their only AWS key.",
            d.asks
                .region_now()
                .map(|r| format!(", in {r}"))
                .unwrap_or_default(),
            id = d.id
        ),
        [] => String::new(),
        env => format!(" Agents see {}={}.", env.join(" and "), d.placeholder()),
    };
    let rule = match d.rule {
        Rule::ReadOnly => "They can only read: every change is refused.",
        Rule::ReadAndChange => {
            "They read and change freely. Only what costs money asks you first, each time."
        }
    };
    let place = if d.groups {
        " It works in your groups too."
    } else {
        " It works in your one-to-ones only."
    };
    // **A key that signs never leaves** (Ponto step 18c): the way out
    // signs with it, and only what's signed goes. AWS's own domain, its
    // API endpoints under it.
    let goes = if d.placement == ponto::Placement::SigV4 {
        let to: Vec<String> = hosts
            .iter()
            .map(|h| {
                if h == "amazonaws.com" {
                    "AWS's API endpoints".to_string()
                } else {
                    h.clone()
                }
            })
            .collect();
        format!(
            "The key itself never leaves vilago: the way out signs your agents' requests to {} \
             with it.",
            and_list(&to)
        )
    } else {
        format!("The key itself goes only to {}.", and_list(&hosts))
    };
    let line = format!("{head}{sees} {goes} {rule}{place}");
    (head, line)
}

/// [`said_kept`] for an MCP server (step 9c): how many tools it lists and
/// marks read-only, whether they're the ones approved, and what asks.
fn said_kept_mcp(d: &Description, replacing: bool, k: &crate::mcp_adopt::Kept) -> (String, String) {
    let n = k.tools.len();
    let reads = k.tools.iter().filter(|t| t.read_only).count();
    let lists = format!(
        "its server lists {n} tool{}, {reads} of them marked read-only by it",
        if n == 1 { "" } else { "s" }
    );
    let mut head = if replacing {
        format!("{}'s key is replaced: {lists}.", d.name)
    } else {
        format!("{} is connected: {lists}.", d.name)
    };
    if !k.approved() {
        head += " They're other tools than you approved, so your agents use none of them until \
                 you say yes on the card that asks.";
    }
    let hosts: Vec<String> = d.hosts.iter().map(|h| h.to_string()).collect();
    let rule = match d.rule {
        Rule::ReadOnly => "Your agents use only the tools it marks read-only.",
        _ if ponto::moves_all_money(d) => {
            "Your agents call its tools through the harness: each that its server doesn't mark \
             read-only may move money, so it asks you first, each time."
        }
        _ => "Your agents call its tools through the harness, with no card.",
    };
    let place = if d.groups {
        " It works in your groups too."
    } else {
        " It works in your one-to-ones only."
    };
    // **Where a local one runs** (Ponto step 10a3): here, as installed.
    let runs = match &d.kind {
        ponto::Kind::LocalMcp {
            binary: Some(b),
            runtime,
            ..
        } => format!(
            " Its server runs on this machine, {}{}, in a sandbox of its own that reaches {}.",
            installed_as(b),
            runtime
                .as_ref()
                .map(|r| format!(" on {} {}", r.name(), r.version))
                .unwrap_or_default(),
            // **One that takes no key may name no host** (Ponto step 10c2).
            if hosts.is_empty() {
                "nothing outside this machine"
            } else {
                "its hosts only through the way out"
            }
        ),
        _ => String::new(),
    };
    let key = if d.keyless() {
        "It takes no key.".to_string()
    } else {
        format!("The key itself goes only to {}.", and_list(&hosts))
    };
    let line = format!("{head}{runs} {key} {rule}{place}");
    (head, line)
}

/// **What was installed, as a person reads it**: a tool or a package at its
/// version, or a bundle by its name, its host and the start of its hash
/// (Ponto step 10b4b).
fn installed_as(b: &ponto::Binary) -> String {
    let Some(url) = b.mcpb() else {
        return format!("{} {}", b.tool, b.version);
    };
    let (host, name) = reqwest::Url::parse(url)
        .ok()
        .map(|u| {
            let name = u
                .path_segments()
                .and_then(|mut s| s.next_back().map(str::to_string))
                .unwrap_or_default();
            (u.host_str().unwrap_or("").to_string(), name)
        })
        .unwrap_or_default();
    format!(
        "the bundle {name} from {host}, SHA-256 {}…",
        &b.version[..b.version.len().min(12)]
    )
}

fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// **A key's test, standing in for the way out** (#892's pattern), for
/// tests: who it signs in as, or why the service refused it.
#[cfg(test)]
pub(crate) type StandIn = fn(&Description, &Secret) -> Result<Option<String>>;

/// **Check a key with its description's test request**: who it signed in
/// as, when the test names them. `None` too for a description with no
/// test, which is kept without one.
///
/// **Through the way out, on a grant for this one request**
/// ([`crate::proxy::send_as`], j9's answer to Q1): the harness sends the
/// placeholder where the description says and the way out swaps it, so the
/// proxy's hosts, P1's private-address rule and its log cover the check
/// too.
pub(crate) async fn check(
    home: &Path,
    person: &HumanId,
    d: &Description,
    secret: &Secret,
) -> Result<Option<String>> {
    // Called with its lock let go, as `mcp_adopt`'s `list` stand-in is.
    #[cfg(test)]
    let stand_in = crate::ponto_setup::stand_ins(home)
        .check
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
        .copied();
    #[cfg(test)]
    if let Some(f) = stand_in {
        return f(d, secret);
    }
    let now = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    let Some(req) = test_request(d, &now)? else {
        return Ok(None);
    };
    use crate::proxy::NotSent;
    match crate::proxy::send_as(home, person, d, secret, req).await {
        Ok(a) => read_answer(d, a.status, &a.body),
        Err(NotSent::Off) => {
            bail!("connections need the way out, which isn't running on this install")
        }
        Err(NotSent::Refused(why)) => bail!("the way out refused it: {why}"),
        Err(NotSent::Failed(why)) => bail!("it couldn't be reached: {why}"),
    }
}

/// **The request `d`'s check sends**, at `amz_date` where it signs: its
/// test's ([`test_send`]), and **for a key that signs, signed as `call_api`
/// signs it** (#1935 section 3, step 2), by its key id with its
/// placeholder, which the way out signs again with the real key.
pub(crate) fn test_request(
    d: &Description,
    amz_date: &str,
) -> Result<Option<crate::proxy::Outgoing>> {
    let Some(send) = test_send(d) else {
        return Ok(None);
    };
    let req = crate::proxy::Outgoing {
        method: if send.post {
            reqwest::Method::POST
        } else {
            reqwest::Method::GET
        },
        url: send.url,
        headers: send.headers,
        body: send.body,
    };
    if d.placement != ponto::Placement::SigV4 {
        return Ok(Some(req));
    }
    match crate::proxy::signed_as_its_tools(d, req, amz_date) {
        Ok(req) => Ok(Some(req)),
        Err(crate::proxy::NotSent::Refused(why)) => bail!("{why}"),
        Err(_) => bail!("it couldn't be signed"),
    }
}

/// **What Setup's check sends**, with no key and no placeholder in it:
/// [`crate::proxy::send_as`] puts the placeholder in. Its `Outgoing`, but
/// one a test can compare.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TestSend {
    /// A `POST`, for a GraphQL query; otherwise a `GET`.
    pub(crate) post: bool,
    pub(crate) url: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<Vec<u8>>,
}

/// **The request `d`'s test makes**: to its test's host, else its first
/// host, else its private host over plain HTTP. `None` with no test.
pub(crate) fn test_send(d: &Description) -> Option<TestSend> {
    let t = d.test.as_ref()?;
    // **Its site's host first**, where its person filled one in.
    let hosts = d.hosts_now();
    let base = match (&t.host, hosts.first(), &d.private_host) {
        (Some(h), _, _) | (None, Some(h), _) => format!("https://{h}"),
        (None, None, Some(p)) => p.to_string(),
        // `Description::check` refuses a description with no host at all.
        (None, None, None) => return None,
    };
    // GitHub refuses a request with no User-Agent.
    let mut headers = vec![
        ("accept".to_string(), "application/json".to_string()),
        ("user-agent".to_string(), "vilago".to_string()),
    ];
    // **OCS's own header** (Nextcloud's docs send it with every OCS call):
    // without it, OCS takes a request for a browser's, and refuses it.
    if t.path.starts_with("/ocs/") {
        headers.push(("ocs-apirequest".to_string(), "true".to_string()));
    }
    // **PagerDuty's own type** (t12761): its API asks every request for
    // `application/vnd.pagerduty+json;version=2`, as its tools send.
    if d.id.as_str() == "pagerduty" {
        headers[0].1 = "application/vnd.pagerduty+json;version=2".to_string();
    }
    let body = t.query.as_ref().map(|q| {
        headers.push(("content-type".into(), "application/json".into()));
        serde_json::json!({ "query": q }).to_string().into_bytes()
    });
    Some(TestSend {
        post: body.is_some(),
        // **Its person's value in its path** (`Asks::value`), encoded.
        url: format!(
            "{base}{}",
            d.test_path_now().unwrap_or_else(|| t.path.clone())
        ),
        headers,
        body,
    })
}

/// **What the answer to `d`'s test says**: who signed in, read at its
/// test's `name_at`, or why the key wasn't taken, in the harness's words
/// and never the service's. A GraphQL API answers a refused key with `200`
/// and `errors`. A body cut short, or not JSON, names nobody.
pub(crate) fn read_answer(d: &Description, status: u16, body: &[u8]) -> Result<Option<String>> {
    match status {
        200..=299 => {}
        // **A key that signs, taken, at a bucket that isn't there** (#1935
        // section 3, step 2; j2 on #2136): R2 checks a request's signature
        // before its bucket, so `NoSuchBucket` says the key and its secret
        // were both right; a wrong secret gets `SignatureDoesNotMatch` and a
        // key it doesn't know `401` (MEASURED on R2, 2 Dec 2026). **Never
        // `AccessDenied`**: a wrong secret gets that listing every bucket. It
        // names nobody.
        404 if d.placement == ponto::Placement::SigV4 && s3_code(body) == Some("NoSuchBucket") => {
            return Ok(None)
        }
        401 | 403 => bail!("it answered {status}: it doesn't take this key, or not for this"),
        _ => bail!("it answered {status}"),
    }
    let json: Option<serde_json::Value> = serde_json::from_slice(body).ok();
    // **A refusal in a `200`** (t12761): Slack answers a key it doesn't take
    // with `{"ok": false, "error": "invalid_auth"}`.
    if json.as_ref().and_then(|j| j.get("ok")) == Some(&serde_json::Value::Bool(false)) {
        bail!("it answered ok: false: it doesn't take this key, or not for this");
    }
    let t = d.test.as_ref();
    if t.is_some_and(|t| t.query.is_some())
        && json
            .as_ref()
            .and_then(|j| j.get("errors"))
            .is_some_and(|e| !e.is_null())
    {
        bail!("it answered with errors: it doesn't take this key, or not for this");
    }
    let Some(at) = t.and_then(|t| t.name_at.as_deref()) else {
        return Ok(None);
    };
    Ok(json
        .as_ref()
        .and_then(|j| j.pointer(at))
        .and_then(|v| match v {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        }))
}

/// **An S3 error's `<Code>`**, as S3 and R2 write one in XML.
fn s3_code(body: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(body).ok()?;
    let start = text.find("<Code>")? + "<Code>".len();
    let end = start + text[start..].find("</Code>")?;
    Some(text[start..end].trim())
}

/// **Change a linked connection's rule and groups switch** (`ponto.rules`),
/// keeping its key: read only, or read and change freely, which any
/// connection may since #2039. An MCP server's `trusts_hints`, which an
/// older card sends, is no longer read: its calls don't ask.
///
/// **Only the description is written** ([`ponto::redescribe`]), from the
/// one read under the connection's lock: never a key read before, which a
/// refresh may have replaced since (j2 on #1373).
pub(crate) fn rules(home: &Path, person: &HumanId, p: &serde_json::Value) -> (bool, String) {
    // **One for everyone on the vilago** (#1830): only its operator changes
    // its rules, and they reach every person's turns.
    let shared = p["shared"].as_bool() == Some(true);
    if shared && !runs_it(home, person) {
        return (
            false,
            "Not saved: only the person who runs this vilago can change it.".into(),
        );
    }
    let keeper = if shared {
        crate::ponto_shared::owner()
    } else {
        person.clone()
    };
    let cfg = crate::ponto_shared::cfg_of(home, &keeper);
    let id = p["id"].as_str().unwrap_or("");
    let (Ok(rule), Some(groups)) = (
        serde_json::from_value::<Rule>(p["rule"].clone()),
        p["groups"].as_bool(),
    ) else {
        return (
            false,
            "Not saved: the card sent rules this build can't read.".into(),
        );
    };
    let Ok(cid) = Id::parse(id) else {
        return (false, "Not saved: that connection isn't connected.".into());
    };
    // **Its default region, changed alone** (#1935 section 3, step 3):
    // where the card sends one, as Setup's page does for AWS's; a card that
    // sends none leaves it.
    let region = p.get("region").and_then(|r| r.as_str());
    let saved = ponto::redescribe(&cfg, &cid, |d| {
        let asks = match region {
            Some(r) => with_region(d, r)?,
            None => d.asks.clone(),
        };
        Ok(Description {
            rule,
            groups,
            asks,
            ..d.clone()
        })
    });
    if let Err(e) = saved {
        return (false, format!("Not saved: {e:#}."));
    }
    // **And reaches the turns running with it** (#1520 S9): read only, or
    // its groups switch off, from their next request on. Every person's,
    // for one for everyone.
    for who in &using_it(home, person, shared, &keeper, id) {
        crate::held::connection_changed(home, who, id);
    }
    (true, String::new())
}

/// **`d`'s asks with its default region changed alone** (#1935 section 3,
/// step 3): checked as when it was connected ([`ponto::Asks::regioned`]),
/// so one asked for none, or another than the catalog's own (R2's `auto`),
/// is refused. **An empty one clears it**, where the catalog fixes none:
/// its agents' tools then name a region each time.
fn with_region(d: &Description, region: &str) -> Result<ponto::Asks> {
    // **Its person's own goes first**: `regioned` takes a stored region for
    // one the catalog fixes, and would refuse any other.
    let fixed =
        catalog::find(d.id.as_str()).is_some_and(|e| e.description.asks.region_now().is_some());
    let mut a = d.asks.clone();
    if let Some(ask) = a.region.as_mut().filter(|_| !fixed) {
        ask.value = None;
    }
    if region.trim().is_empty() {
        return Ok(a);
    }
    a.regioned(&d.name, Some(region))
}

/// **The pin of a key's move** (#1831): where it would send the key, so an
/// OK takes only the move its page showed.
pub(crate) fn move_pin(then: &Description) -> String {
    use sha2::Digest as _;
    let shown = serde_json::json!({"placement": then.placement, "also": then.also,
        "hosts": then.hosts_now()});
    let sum = sha2::Sha256::digest(shown.to_string().as_bytes());
    sum.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// **Its key where vilago's list now sends it** (`ponto.accept_move`,
/// #1831): the move its page showed, by its pin, taken as Replace key takes
/// today's entry (`catalog::renew`), with its key kept. A move that changed
/// since isn't taken, nor one that no longer waits.
pub(crate) fn accept_move(home: &Path, person: &HumanId, p: &serde_json::Value) -> (bool, String) {
    let cfg = config_dir(home, person);
    let id = p["id"].as_str().unwrap_or("");
    let pin = p["pin"].as_str().unwrap_or("");
    let Ok(cid) = Id::parse(id) else {
        return (false, "Not moved: that connection isn't connected.".into());
    };
    let saved = ponto::redescribe(&cfg, &cid, |d| {
        let Some((_, then)) = ponto::published::move_waiting(d) else {
            bail!("nothing about where its key goes waits for you now");
        };
        if move_pin(&then) != pin {
            bail!("where vilago would send its key has changed since you looked: look again");
        }
        Ok(then)
    });
    if let Err(e) = saved {
        return (false, format!("Not moved: {e:#}."));
    }
    // **And reaches the turns running with it**, from their next request.
    crate::held::connection_changed(home, person, id);
    (true, String::new())
}

/// **Use an MCP server's tools as listed now** (`ponto.approve_tools`, step
/// 9c): the list its page showed, by its pin, as a yes on its card would. A
/// list listed otherwise since isn't approved.
pub(crate) fn approve_tools(
    home: &Path,
    person: &HumanId,
    p: &serde_json::Value,
) -> (bool, String) {
    let id = p["id"].as_str().unwrap_or("");
    let pin = p["pin"].as_str().unwrap_or("");
    if pin.is_empty() || pin.len() > 128 || !pin.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return (
            false,
            "Not approved: the card named no list this build can read.".into(),
        );
    }
    match crate::mcp_adopt::approve_listed(home, person, id, pin) {
        Ok(_) => (true, String::new()),
        Err(e) => (false, format!("Not approved: {e:#}.")),
    }
}

/// **A local server's id, held while it's updated or put back** (Ponto
/// step 10b5), as a setup holds one: a second update, a setup or a key
/// replaced for it waits until it's done.
fn held_for(cfg: &Path, d: &Description) -> Result<Held, String> {
    let key = (cfg.to_path_buf(), d.id.to_string());
    if !UNDER_WAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key.clone())
    {
        return Err(format!(
            "{} is being set up or updated already: try again once that's done",
            d.name
        ));
    }
    Ok(Held(key.0, key.1))
}

/// **Still where an update or Back found it** (j2's F1 on #1497): in the
/// folder `at`, at `b`. Otherwise it was moved some other way meanwhile, and
/// isn't written over.
fn still_at(cur: &Description, at: &str, b: &ponto::Binary) -> Result<()> {
    let same = crate::mcp_local::installed_in(cur) == at
        && matches!(&cur.kind, ponto::Kind::LocalMcp { binary: Some(x), .. } if x == b);
    if !same {
        bail!("it was moved some other way while this ran");
    }
    Ok(())
}

/// **Its newer version, installed beside it** (`ponto.update {id, version,
/// now}`; Ponto step 10b5): into `<id>.<n>`, at that exact version, its
/// dependencies a week old unless `now`, then listed with its key as a new
/// one's check is. Only then does the connection move to it, keeping what
/// it replaced for Back; the folder before that goes. When the install or
/// the listing fails, it stays where it was, and the new folder goes.
pub(crate) async fn update(home: &Path, person: &HumanId, p: &serde_json::Value) -> (bool, String) {
    match updated(home, person, p).await {
        Ok(said) => (true, said),
        Err(why) => (false, why),
    }
}

async fn updated(home: &Path, person: &HumanId, p: &serde_json::Value) -> Result<String, String> {
    let cfg = config_dir(home, person);
    let id = Id::parse(p["id"].as_str().unwrap_or(""))
        .map_err(|_| "Not updated: the card named no connection.".to_string())?;
    let version = p["version"].as_str().unwrap_or("").trim().to_string();
    let now = p["now"].as_bool() == Some(true);
    let find = || {
        ponto::load(&cfg)
            .connections
            .into_iter()
            .find(|c| c.description.id == id)
            .ok_or_else(|| "Not updated: that connection isn't connected.".to_string())
    };
    // **Held, then read again** (two taps at once): an update that finished
    // in between has moved it, and this one starts from where that left it.
    let _held = held_for(&cfg, &find()?.description)?;
    let c = find()?;
    let d = c.description.clone();
    let not = |why: &str| format!("{} wasn't updated: {why}", d.name);
    let ponto::Kind::LocalMcp {
        binary: Some(b),
        program: Some(program),
        command,
        env,
        tree,
        ..
    } = &d.kind
    else {
        return Err(not(
            "it isn't a program the harness installed by a name it can install again",
        ));
    };
    if b.mcpb().is_some() {
        return Err(not(
            "a bundle's newer one is a new bundle, which its registry entry gives",
        ));
    }
    let next = ponto::Binary {
        tool: b.tool.clone(),
        version: version.clone(),
    };
    next.check().map_err(|e| not(&format!("{e:#}")))?;
    if next.version.trim_start_matches('v') == b.version.trim_start_matches('v') {
        return Err(not(&format!("it's at {version} already")));
    }
    let Some(mise) = mise_of(home) else {
        return Err(not(
            "this machine has no mise, which installs a program's server",
        ));
    };
    // **Its tree as it was installed?** (j2's note on #1493): said, since an
    // update is when a change would be seen.
    let at = crate::mcp_local::installed_in(&d);
    let changed = tree.as_ref().is_some_and(|t| {
        crate::mcp_local::tree_hash(&crate::mcp_local::install_dir(home, person, &at))
            .map_or(true, |h| h != *t)
    });
    let dir = crate::mcp_local::update::next_dir(&d);
    let cmd: Vec<String> = std::iter::once(program.clone())
        .chain(command.iter().skip(1).cloned())
        .collect();
    let (h, p2, dir2, nb, e) = (
        home.to_path_buf(),
        person.clone(),
        dir.clone(),
        next.clone(),
        env.clone(),
    );
    let done = tokio::task::spawn_blocking(move || {
        crate::mcp_local::install_program(&h, &p2, &dir2, &nb, &cmd, &e, &mise, now)
    })
    .await
    .map_err(|_| not("its install stopped"))?
    .map_err(|e| not(&format!("{e:#}")))?;
    // **A failed one's server ended, then its folder removed**, as Back's
    // is: its listing may have started it there.
    let forget_new = |why: String| {
        let (h, who, gone) = (home.to_path_buf(), person.clone(), dir.clone());
        crate::mcp_local::end_then(home, person, id.as_str(), move || {
            if let Err(e) = crate::mcp_local::remove_install(&h, &who, &gone) {
                println!(
                    "vilago: mcp: {}'s {gone}: a failed update wasn't all removed: {e}",
                    who.0
                );
            }
        });
        why
    };
    let mut nd = d.clone();
    if let ponto::Kind::LocalMcp {
        binary,
        command,
        env,
        runtime,
        tree,
        now: n,
        dir: placed,
        ..
    } = &mut nd.kind
    {
        *binary = Some(next);
        *command = done.command;
        *env = done.env;
        *runtime = done.runtime;
        *tree = Some(done.tree);
        *n = now;
        *placed = Some(dir.clone());
    }
    nd.check().map_err(|e| forget_new(not(&format!("{e:#}"))))?;
    // **Listed first, as a new one's check is**: the connection doesn't move
    // to a version that won't.
    let tools = crate::mcp_adopt::list_tools(home, person, &nd, &c.secret)
        .await
        .map_err(|e| forget_new(not(&format!("{version} didn't list its tools: {e:#}"))))?;
    // **Its listing's server ended before it moves** (j2's N1 on #1497):
    // its first call starts it afresh and lists, so the old version's
    // approval never covers the new one.
    crate::mcp_local::end_one(home, person, &nd, &c.secret);
    // **Only its install changes, on the connection as it is now** (j2's F1
    // on #1497): a rule or groups saved while it installed are kept, and one
    // moved some other way meanwhile isn't written over.
    let (c2, id2, kind, at2, b2) = (
        cfg.clone(),
        id.clone(),
        nd.kind.clone(),
        at.clone(),
        b.clone(),
    );
    let moved = tokio::task::spawn_blocking(move || {
        ponto::redescribe(&c2, &id2, |cur| {
            still_at(cur, &at2, &b2)?;
            Ok(Description {
                kind,
                ..cur.clone()
            })
        })
    })
    .await
    .map_err(|_| forget_new(not("it couldn't be kept")))?
    .map_err(|e| forget_new(not(&format!("it couldn't be kept: {e:#}"))))?;
    let nd = moved.description;
    let listed = crate::mcp_adopt::listed(home, person, &nd, tools, vilago_core::now())
        .map_err(|e| eprintln!("vilago: {}'s {id} tools weren't kept: {e:#}", person.0))
        .ok();
    // **What it replaced, kept for Back**; the one before that goes.
    let before = crate::mcp_local::update::kept(home, person, id.as_str()).previous;
    if let Some(gone) = before.filter(|g| crate::mcp_local::installed_in(g) != at) {
        let _ =
            crate::mcp_local::remove_install(home, person, &crate::mcp_local::installed_in(&gone));
    }
    if let Err(e) = crate::mcp_local::update::change(home, person, id.as_str(), |k| {
        k.previous = Some(d.clone());
        k.newer = None;
        k.changed = false;
    }) {
        println!(
            "vilago: mcp: {}'s {id}: what it replaced wasn't kept: {e:#}",
            person.0
        );
    }
    println!("vilago: {} updated {id} to {version}", person.0);
    let mut said = format!("{} is updated to {version}", d.name);
    if let Some(k) = &listed {
        let n = k.tools.len();
        said += &format!(
            ": its server lists {n} tool{}",
            if n == 1 { "" } else { "s" }
        );
        if !k.approved() {
            said += ". They're other tools than you approved, so your agents use none of them \
                     until you say yes on the card that asks";
        }
    }
    said += &format!(". Back puts {} back.", b.version);
    if changed {
        said += " Its files had changed since they were installed; the new install doesn't keep \
                 that change.";
    }
    Ok(said)
}

/// **Back to what the last update replaced** (`ponto.revert {id}`; Ponto
/// step 10b5): its install put back, in the folder it named, which was
/// kept, unless its files have changed since; its rule and groups as they
/// are now. The newer one's folder goes.
pub(crate) fn revert(home: &Path, person: &HumanId, p: &serde_json::Value) -> (bool, String) {
    let cfg = config_dir(home, person);
    let Ok(id) = Id::parse(p["id"].as_str().unwrap_or("")) else {
        return (false, "Not put back: the card named no connection.".into());
    };
    let find = || {
        ponto::load(&cfg)
            .connections
            .into_iter()
            .find(|c| c.description.id == id)
            .map(|c| c.description)
    };
    let Some(first) = find() else {
        return (
            false,
            "Not put back: that connection isn't connected.".into(),
        );
    };
    // **Held, then read again**, as an update is.
    let _held = match held_for(&cfg, &first) {
        Ok(h) => h,
        Err(why) => return (false, why),
    };
    let Some(d) = find() else {
        return (
            false,
            "Not put back: that connection isn't connected.".into(),
        );
    };
    let not = |why: &str| (false, format!("{} wasn't put back: {why}", d.name));
    let Some(before) = crate::mcp_local::update::kept(home, person, id.as_str()).previous else {
        return not("there's no version before this one to go back to");
    };
    let (was, at) = (
        crate::mcp_local::installed_in(&before),
        crate::mcp_local::installed_in(&d),
    );
    let ponto::Kind::LocalMcp {
        binary: Some(b),
        tree,
        ..
    } = &before.kind
    else {
        return not("what it replaced isn't a program the harness installed");
    };
    // **Its files as they were installed**, or it isn't put back.
    let whole = tree.as_ref().is_some_and(|t| {
        crate::mcp_local::tree_hash(&crate::mcp_local::install_dir(home, person, &was))
            .is_ok_and(|h| h == *t)
    });
    if !whole {
        return not(&format!(
            "{}'s files aren't as they were installed, so install it again instead",
            b.version
        ));
    }
    let ponto::Kind::LocalMcp {
        binary: Some(now_b),
        ..
    } = &d.kind
    else {
        return not("it isn't a program the harness installed");
    };
    // **Only its install put back, on the connection as it is now** (j2's
    // F1 on #1497): a rule or groups saved since the update are kept.
    let moved = ponto::redescribe(&cfg, &id, |cur| {
        still_at(cur, &at, now_b)?;
        Ok(Description {
            kind: before.kind.clone(),
            ..cur.clone()
        })
    });
    if let Err(e) = moved {
        return not(&format!("{e:#}"));
    }
    // **The newer one's server ended first**, a call under way with it, so
    // none runs from its folder as it goes.
    if at != was {
        let (h, who) = (home.to_path_buf(), person.clone());
        crate::mcp_local::end_then(home, person, id.as_str(), move || {
            if let Err(e) = crate::mcp_local::remove_install(&h, &who, &at) {
                println!(
                    "vilago: mcp: {}'s {at}: the newer one wasn't all removed: {e}",
                    who.0
                );
            }
        });
    }
    if let Err(e) = crate::mcp_local::update::change(home, person, id.as_str(), |k| {
        k.previous = None;
        k.looked_at = 0;
    }) {
        println!(
            "vilago: mcp: {}'s {id}: its update wasn't forgotten: {e:#}",
            person.0
        );
    }
    println!("vilago: {} put {id} back to {}", person.0, b.version);
    (
        true,
        format!(
            "{} is back at {}. Its tools are listed again when it's next used.",
            d.name, b.version
        ),
    )
}

/// **What Disconnect did**: the answer, and the revoke task it left.
pub(crate) struct Unlinked {
    pub(crate) ok: bool,
    pub(crate) said: String,
    pub(crate) task: Option<vilago_core::TaskId>,
    /// **A revoke to send at its service** (step 8c): where its description
    /// names an RFC 7009 endpoint, for [`revoked`] to send, off the
    /// blocking pool.
    pub(crate) upstream: Option<Upstream>,
}

/// **What [`revoked`] needs**: the connection as it was, its key, and where
/// the hand task goes if the service doesn't take it.
pub(crate) struct Upstream {
    url: String,
    secret: Secret,
    d: Description,
    conv: vilago_core::ConvId,
    person: HumanId,
    /// **Its grant's client id and refresh token**, for a connection signed
    /// in through an app (13b, 14): a public client names itself (RFC 6749
    /// §2.3), and the refresh token is revoked too, so the grant dies with
    /// the key. Read before Disconnect forgets the directory.
    grant: Option<(String, Secret)>,
}

/// **A revoke's answer, standing in for the way out and the service**, for
/// tests: given what the harness would send, its status, or why it couldn't
/// be sent.
#[cfg(test)]
pub(crate) type RevokeStandIn = fn(&crate::proxy::Outgoing) -> std::result::Result<u16, String>;

/// **Revoke a disconnected key at its service** (step 8c, RFC 7009): its
/// token POSTed, form-encoded, to the endpoint its description names --
/// which `Description::check` holds to one of the connection's own hosts,
/// since the key goes there. **For one signed in through an app,** its
/// grant's refresh token first, so the grant dies too, and each naming the
/// app's client id, as a public client must (RFC 6749 §2.3).
///
/// **Through the way out** (j2's F1 on #1402), on a grant of Setup's own
/// for this request that counts the endpoint's POST as a read for it alone:
/// so the proxy's hosts, D5's private-address and metadata refusal, its
/// masks and the call's line in Setup's log hold for it as for any call.
/// The harness puts the token in the form body, which the way out never
/// fills; the placeholder goes where the connection says, as on its other
/// calls.
///
/// A 200 for each is revoked (RFC 7009 §2.2, an unknown token included);
/// anything else, or no answer, leaves the person a task to revoke it by
/// hand, saying which and why. No token is ever shown or logged.
pub(crate) async fn revoked(home: &Path, up: Upstream) -> (String, Option<vilago_core::TaskId>) {
    // **The refresh token first** (RFC 7009 §2.1: a server that revokes one
    // SHOULD revoke its grant's access tokens too), then the key itself.
    let mut tokens: Vec<(&str, &str, &str)> = Vec::new();
    if let Some((_, refresh)) = &up.grant {
        tokens.push((refresh.expose(), "refresh_token", "its refresh token"));
    }
    tokens.push((up.secret.expose(), "access_token", "its key"));
    let client_id = up.grant.as_ref().map(|(c, _)| c.as_str());
    let mut whys = Vec::new();
    for (token, hint, what) in &tokens {
        let why = match revoke_one(home, &up, token, hint, client_id).await {
            Ok(200) => continue,
            Ok(status) => format!("it answered {status}"),
            Err(e) => e,
        };
        whys.push(if tokens.len() > 1 {
            format!("{what}: {why}")
        } else {
            why
        });
    }
    let sent: std::result::Result<u16, String> = if whys.is_empty() {
        Ok(200)
    } else {
        Err(whys.join("; "))
    };
    let name = up.d.name.clone();
    match sent {
        Ok(200) => {
            println!(
                "vilago: {}'s {} key was revoked at its service",
                up.person.0, up.d.id
            );
            (
                format!("Disconnected, and its key is revoked at {name}."),
                None,
            )
        }
        other => {
            let why = match other {
                Ok(status) => format!("it answered {status}"),
                Err(e) => e,
            };
            println!(
                "vilago: {}'s {} key wasn't revoked at its service ({why}); they have a task \
                 to revoke it by hand",
                up.person.0, up.d.id
            );
            let (h, conv, person, d) = (home.to_path_buf(), up.conv, up.person, up.d);
            let why2 = why.clone();
            let task = tokio::task::spawn_blocking(move || {
                revoke_task(&h, &conv, &person, &d, Some(&why2))
                    .map_err(|e| eprintln!("vilago: {}'s revoke task wasn't made: {e:#}", person.0))
                    .ok()
            })
            .await
            .ok()
            .flatten();
            (
                format!(
                    "Disconnected, but {name} didn't revoke its key ({why}): revoke it by hand."
                ),
                task,
            )
        }
    }
}

/// **One RFC 7009 revoke**: `token`, its hint, and the client that holds
/// it where there is one, form-encoded, through the way out as
/// [`revoked`] says. Its status, or why it wasn't sent.
async fn revoke_one(
    home: &Path,
    up: &Upstream,
    token: &str,
    hint: &str,
    client_id: Option<&str>,
) -> std::result::Result<u16, String> {
    let mut form = vec![("token", token), ("token_type_hint", hint)];
    if let Some(c) = client_id {
        form.push(("client_id", c));
    }
    let req = crate::proxy::Outgoing {
        method: reqwest::Method::POST,
        url: up.url.clone(),
        headers: vec![
            (
                "content-type".into(),
                "application/x-www-form-urlencoded".into(),
            ),
            ("user-agent".into(), "vilago".into()),
        ],
        body: Some(crate::proxy::form_body(&form)),
    };
    #[cfg(test)]
    if let Some(f) = crate::ponto_setup::stand_ins(home)
        .revoke
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(home)
    {
        return f(&req);
    }
    use crate::proxy::NotSent;
    let through = revoke_through(&up.url);
    match crate::proxy::send_through(home, &up.person, &up.d, &up.secret, req, through).await {
        Ok(a) => Ok(a.status),
        Err(NotSent::Off) => Err("the way out isn't running on this install".into()),
        Err(NotSent::Refused(why)) => Err(format!("the way out refused it: {why}")),
        Err(NotSent::Failed(why)) => Err(why),
    }
}

/// **How a revoke goes** (step 8c): as Setup's, its endpoint's POST a read
/// for its grant alone, the connection's placeholder where it puts it.
fn revoke_through(url: &str) -> crate::proxy::Through {
    crate::proxy::Through {
        name: "setup",
        reads: vec![format!("POST {}", crate::mcp_remote::endpoint_route(url))],
        within: crate::proxy::SEND_WITHIN,
        placed: true,
    }
}

/// **Whose use of connection `id` a change reaches**: `person`'s own; or,
/// for one for everyone, each person whose use of it is the shared one's
/// (`ponto_shared::owner_of`), then `keeper`, the store. Never a person's
/// own connection by the same id (j2's review of #1845).
fn using_it(
    home: &Path,
    person: &HumanId,
    shared: bool,
    keeper: &HumanId,
    id: &str,
) -> Vec<HumanId> {
    if !shared {
        return vec![person.clone()];
    }
    crate::ponto_shared::people(home)
        .into_iter()
        .map(|(p, _)| p)
        .filter(|p| crate::ponto_shared::is_owner(&crate::ponto_shared::owner_of(home, p, id)))
        .chain([keeper.clone()])
        .collect()
}

/// **Disconnect** (`ponto.unlink`): forget the key, then leave the person a
/// task to revoke it where they made it, in their one-to-one `conv`, as
/// Bluesky's Disconnect does (#985). The service keeps a key working until
/// it's revoked there; revoking upstream is step 8's.
pub(crate) fn unlink(
    home: &Path,
    conv: &vilago_core::ConvId,
    person: &HumanId,
    p: &serde_json::Value,
) -> Unlinked {
    // **One for everyone on the vilago** (#1830): only its operator
    // disconnects it, and it ends for every person.
    let shared = p["shared"].as_bool() == Some(true);
    if shared && !runs_it(home, person) {
        return Unlinked {
            ok: false,
            said: "Only the person who runs this vilago can disconnect it for everyone.".into(),
            task: None,
            upstream: None,
        };
    }
    let keeper = if shared {
        crate::ponto_shared::owner()
    } else {
        person.clone()
    };
    let cfg = crate::ponto_shared::cfg_of(home, &keeper);
    let id = p["id"].as_str().unwrap_or("");
    let loaded = ponto::load(&cfg);
    let Ok(c) = linked(&loaded.connections, id) else {
        return Unlinked {
            ok: false,
            said: "That connection isn't connected.".into(),
            task: None,
            upstream: None,
        };
    };
    let d = &c.description;
    // **Who it reaches, read before it goes** (j2's review of #1845): for
    // one for everyone, each person whose use of it is the shared one's,
    // then the store's install -- never anyone's own connection by its id.
    let reached = using_it(home, person, shared, &keeper, d.id.as_str());
    // **The key and grant it revokes are what `ponto::unlink` read under
    // the connection's lock** (j2's N1 on #1416): a refresh under way has
    // finished and written its tokens by then, so those are revoked, not
    // the pair it rotated away.
    let forgotten = match ponto::unlink(&cfg, &d.id) {
        Ok(Some(f)) => f,
        Ok(None) => {
            return Unlinked {
                ok: false,
                said: "That connection isn't connected.".into(),
                task: None,
                upstream: None,
            }
        }
        Err(e) => {
            eprintln!(
                "vilago: {}'s {} was not disconnected: {e:#}",
                person.0, d.id
            );
            return Unlinked {
                ok: false,
                said: format!("Couldn't disconnect it: {e:#}."),
                task: None,
                upstream: None,
            };
        }
    };
    let grant = forgotten.grant.map(|g| (g.client_id, g.refresh_token));
    let secret = forgotten
        .connection
        .map_or_else(|| c.secret.clone(), |f| f.secret);
    println!(
        "vilago: {} disconnected {}{}",
        person.0,
        d.id,
        if shared { " for everyone" } else { "" }
    );
    // **Everyone's, for one that was everyone's** (#1830): each person's
    // yeses, running turns and servers, then the store's install.
    for who in &reached {
        // Its yeses go with it (part C), and its MCP calls' (step 9b2).
        crate::held::forget(home, who, d.id.as_str());
        // **And from the turns running with it** (#1520 S9): their grants
        // are sent again without it, its key and its yeses.
        crate::held::connection_changed(home, who, d.id.as_str());
        crate::mcp_adopt::forget(home, who, d.id.as_str());
        // **What was looked for, and the one an update replaced** (10b5).
        crate::mcp_local::update::forget(home, who, d.id.as_str());
    }
    // **Each other person's Setup says so once** (#1830).
    if shared {
        let by = operator(home).map(|(_, n)| n).unwrap_or_default();
        let ended = crate::ponto_shared::Ended {
            id: d.id.to_string(),
            name: d.name.clone(),
            by,
            at: vilago_core::now(),
        };
        if let Err(e) = crate::ponto_shared::note_ended(home, ended) {
            eprintln!("vilago: {}'s end for everyone wasn't noted: {e:#}", d.id);
        }
    }
    // **One that takes no key has none to revoke** (Ponto step 10c2; j2's
    // F1 on #1499): its key was the harness's own, forgotten with it, so no
    // task asks its person to revoke one.
    if d.keyless() {
        return Unlinked {
            ok: true,
            said: String::new(),
            task: None,
            upstream: None,
        };
    }
    // **At its service where it can be** (step 8c): an RFC 7009 endpoint is
    // sent its revoke by [`revoked`]; otherwise the person revokes it by hand.
    if let Some(ponto::Revoke::Endpoint(url)) = &d.revoke {
        return Unlinked {
            ok: true,
            said: String::new(),
            task: None,
            upstream: Some(Upstream {
                url: url.clone(),
                secret,
                d: d.clone(),
                conv: conv.clone(),
                person: person.clone(),
                grant,
            }),
        };
    }
    let task = revoke_task(home, conv, person, d, None)
        .map_err(|e| eprintln!("vilago: {}'s revoke task wasn't made: {e:#}", person.0))
        .ok();
    Unlinked {
        ok: true,
        said: String::new(),
        task,
        upstream: None,
    }
}

/// **The task to revoke a disconnected key**: for the person, posted by
/// nobody, as `keycard::revoke_task` posts Bluesky's.
fn revoke_task(
    home: &Path,
    conv: &vilago_core::ConvId,
    person: &HumanId,
    d: &Description,
    why: Option<&str>,
) -> Result<vilago_core::TaskId> {
    let page = match &d.revoke {
        Some(ponto::Revoke::Page(url) | ponto::Revoke::Endpoint(url)) => url.clone(),
        None => d.name.clone(),
    };
    let title = vilago_core::title(&format!("Revoke the key you made for {}", d.name))
        .unwrap_or_else(|_| "Revoke a disconnected key".to_string());
    let mut note = format!(
        "Your agents no longer use it, but {} keeps it working until you revoke it where you \
         made it.",
        d.name
    );
    // **Why by hand, where the service was asked first** (step 8c).
    if let Some(why) = why {
        note += &format!(
            " The harness asked {} to revoke it, and it didn't ({why}).",
            d.name
        );
    }
    let made = vilago_core::Tasks::open(home)?.create_checked(
        vilago_core::NewRow {
            conv: conv.clone(),
            verb: vilago_core::Verb::Do,
            pointer: vilago_core::Pointer::new(&page).context("where to revoke it")?,
            to: vilago_core::Party::Human {
                human: person.clone(),
            },
            note: Some(note),
            title: Some(title),
            for_whom: Some(vilago_core::ForWhom::Person {
                human: person.clone(),
                unattended: false,
                call_when_done: false,
            }),
            ..Default::default()
        },
        |_| Ok(()),
    )?;
    Ok(made.id)
}

/// **The person's Ponto connections, for Setup's Connections section**
/// (`agentcard::connections_of`): each by its id, with what its row shows.
/// Never the key.
pub(crate) fn facts(home: &Path, person: &HumanId) -> Vec<serde_json::Value> {
    let cfg = config_dir(home, person);
    ponto::load(&cfg)
        .connections
        .iter()
        .map(|c| {
            // **What the grant uses** (deploy's N3 on #1376): today's entry,
            // as the proxy follows it.
            let followed = catalog::follow(&c.description);
            let d = followed.as_ref().unwrap_or(&c.description);
            // **What Replace key adds** (deploy's note on #1377): today's
            // hosts the grant hasn't yet, which the Board says before a new
            // key takes them. None while a list's move waits (j2 on #1846).
            let renewed = ponto::published::replaced(&c.description);
            let on_replace: Vec<&ponto::Host> = renewed
                .hosts
                .iter()
                .filter(|h| !d.hosts.contains(h))
                .collect();
            serde_json::json!({
                "kind": "ponto", "id": d.id, "account": d.name,
                "signed_in_as": ponto::account(&cfg, &d.id),
                "rule": d.rule, "groups": d.groups, "origin": d.origin,
                // How it signs in: `token`, or `device_grant` (step 13b).
                "engine": d.engine,
                // **Its site's host among them**, and what its person
                // filled in (`ponto::Asks`), which isn't a secret.
                "hosts": d.hosts_now(), "hosts_on_replace": on_replace,
                // **A move of its key that waits for its OK** (#1831): where
                // it goes now and where vilago's list would send it, side by
                // side, and the pin `ponto.accept_move` sends back; `null`
                // when nothing waits.
                "moves": ponto::published::move_waiting(&c.description).map(|(now, then)| {
                    serde_json::json!({
                        "from": {"hosts": now.hosts_now(), "goes": ponto::published::key_goes(&now)},
                        "to": {"hosts": then.hosts_now(), "goes": ponto::published::key_goes(&then)},
                        "pin": move_pin(&then)})
                }),
                "private_host": d.private_host, "asks": d.asks,
                "env": d.placeholder.env, "placeholder": d.placeholder(),
                "terms_checked": matches!(d.terms, ponto::Terms::Checked(_)),
                // **Every change of a money service's asks** (#2039, D7).
                "money": ponto::moves_all_money(d),
                "linked_at": c.linked_at,
                // **What its person granted it** (t4306): its grant's scopes,
                // as the service last said them; `null` with no grant.
                "granted": ponto::grant::peek(&cfg, &d.id)
                    .ok()
                    .flatten()
                    .map(|(_, g)| g.scopes),
                // **An MCP server's address and tools** (step 9c); `null`
                // for any other kind.
                "mcp": crate::mcp_adopt::facts(home, person, d),
                // **A local server's version and its update** (step 10b5).
                "local": local_facts(home, person, d),
                // **Which of the person's agents may use it** (#1708): a
                // list, or `null` for every one of them.
                "agents": c.agents,
                // **Its latest calls** (step 8b), newest first: whose, the
                // method, host, path and status, and whether it was held.
                "calls": crate::ponto_calls::recent(home, person, d.id.as_str(),
                    crate::ponto_calls::SHOWN),
            })
        })
        .collect()
}

/// **The connections for everyone on the vilago, as `person`'s Setup shows
/// them** (#1830; the facts' `ponto_shared`, beside their own, which an
/// older card ignores), each `shared: true` and never a key. **For its operator,**
/// its page: its rule, its tools, their own agents' calls in full, and each
/// other person's count of calls and the last one's time, never what was
/// asked or answered. **For everyone else,** "Shared by Yuki", with its
/// tools, their own agents' calls, and whether a connection of their own to
/// it wins.
pub(crate) fn shared_facts(home: &Path, person: &HumanId) -> Vec<serde_json::Value> {
    let Some((op, by)) = operator(home) else {
        return Vec::new();
    };
    let theirs = &op == person;
    let own = ponto::load(&config_dir(home, person)).connections;
    let everyone = crate::ponto_shared::owner();
    crate::ponto_shared::load(home)
        .iter()
        .map(|c| {
            let d = &c.description;
            let mut f = serde_json::json!({
                "kind": "ponto", "shared": true, "by": by, "id": d.id, "account": d.name,
                "about": d.about, "hosts": d.hosts_now(), "rule": d.rule, "groups": d.groups,
                "linked_at": c.linked_at,
                "mcp": crate::mcp_adopt::facts(home, &everyone, d),
                "own_wins": crate::ponto_shared::own_wins(&own, d),
                // Their own agents' calls through it, since it was shared.
                "calls": crate::ponto_calls::recent_shared(home, person, d.id.as_str(),
                    c.linked_at, crate::ponto_calls::SHOWN),
            });
            if theirs {
                f["calls_by_person"] = serde_json::Value::Array(
                    crate::ponto_calls::by_person(home, d.id.as_str(), c.linked_at, &op)
                        .into_iter()
                        .map(|(name, count, last_at)| {
                            serde_json::json!({"person": name, "count": count, "last_at": last_at})
                        })
                        .collect(),
                );
                f["local"] = local_facts(home, &everyone, d);
            }
            f
        })
        .collect()
}

/// **A local server's version and its update** (Ponto step 10b5), for its
/// page: what it's at, on which runtime, and whether its person said now;
/// whether it can be updated here; the newer one the last look found, when
/// that was published and when its week is up; why the look found nothing;
/// whether its files changed since they were installed; and the version
/// Back puts back. `null` for any other kind.
fn local_facts(home: &Path, person: &HumanId, d: &Description) -> serde_json::Value {
    let ponto::Kind::LocalMcp {
        binary: Some(b),
        runtime,
        now,
        program,
        ..
    } = &d.kind
    else {
        return serde_json::Value::Null;
    };
    let k = crate::mcp_local::update::kept(home, person, d.id.as_str());
    let back = k.previous.as_ref().and_then(|p| match &p.kind {
        ponto::Kind::LocalMcp {
            binary: Some(b), ..
        } => Some(b.version.clone()),
        _ => None,
    });
    // **Deprecated by its registry**, the version installed now (j2's N3 on
    // #1505): then its registry's current one is offered, though its number
    // may be lower.
    let deprecated = k.deprecated.filter(|x| x.version == b.version);
    let lower_too = deprecated.is_some();
    // **What counts as reads** (Ponto 10d): a listed server's, where they
    // apply, each `{route, keys}`; or why they don't.
    let listed = ponto::catalog::local_reads(d);
    let reads: Vec<serde_json::Value> = match &listed {
        Some(Ok(l)) => l
            .reads
            .iter()
            .map(|r| serde_json::json!({"route": r.route, "keys": r.keys}))
            .collect(),
        _ => vec![],
    };
    let reads_off = match listed {
        Some(Err(why)) => Some(why),
        _ => None,
    };
    serde_json::json!({
        "tool": b.tool, "version": b.version, "now": now,
        // **It takes no key** (Ponto step 10c2): none to replace.
        "keyless": d.keyless(),
        "runtime": runtime.as_ref().map(|r| format!("{} {}", r.name(), r.version)),
        "updates": program.is_some() && b.mcpb().is_none(),
        "looked_at": (k.looked_at > 0).then_some(k.looked_at),
        // **Newer than what's installed now** (j2's N3 on #1497): a look
        // that ended after an update doesn't offer what's installed.
        "newer": k.newer.filter(|n| crate::mcp_local::update::offered(&n.version, &b.version, lower_too))
            .map(|n| serde_json::json!({"version": n.version, "published": n.published,
            "waits_until": n.published.map(|p| p + crate::mcp_local::COOLDOWN)})),
        "deprecated": deprecated.map(|x| x.said),
        "reads": reads, "reads_off": reads_off,
        "said": k.said, "changed": k.changed, "back": back,
    })
}

/// **Setup's categories** (#1829), in its order, as `{id, name}`: what
/// each entry's and listed server's `category` is one of.
pub(crate) fn category_facts() -> Vec<serde_json::Value> {
    ponto::catalog::CATEGORIES
        .iter()
        .map(|(c, name)| serde_json::json!({"id": c.id(), "name": name}))
        .collect()
}

/// **The local servers Setup lists** (Ponto step 10c4), for "Connect a
/// service": each one's words, what its program form looks up, its
/// settings and hosts, and whether one by its name is connected.
pub(crate) fn local_catalog_facts(home: &Path, person: &HumanId) -> Vec<serde_json::Value> {
    let loaded = ponto::load(&config_dir(home, person));
    let theirs_to_share = runs_it(home, person);
    ponto::catalog::local()
        .iter()
        .map(|l| {
            serde_json::json!({"id": l.id, "name": l.name, "about": l.about, "package": l.package,
                "settings": l.settings, "hosts": l.hosts,
                // **Where its key goes** (10c4b), for one that takes one.
                "header": l.header.map(|(name, template)|
                    serde_json::json!({"name": name, "template": template})),
                "linked": loaded.connections.iter()
                    .any(|c| c.description.name.eq_ignore_ascii_case(l.name)),
                // **Who it may be for** (#1830): the catalog's word, and
                // whether this person is offered "Everyone on this vilago".
                "shareable": l.shareable, "everyone": l.shareable && theirs_to_share,
                // **Where Browse & search lists it** (#1829).
                "category": l.category})
        })
        .collect()
}

/// **The catalog, for Setup's "Connect a service"**: each entry's words
/// and facts, and whether it's linked already. The same for every person
/// but that.
pub(crate) fn catalog_facts(home: &Path, person: &HumanId) -> Vec<serde_json::Value> {
    catalog_facts_for(home, person, &catalog::entries())
}

fn catalog_facts_for(
    home: &Path,
    person: &HumanId,
    entries: &[catalog::Entry],
) -> Vec<serde_json::Value> {
    let one_person = serves_one_person(home);
    let theirs_to_share = runs_it(home, person);
    let linked: Vec<Id> = ponto::load(&config_dir(home, person))
        .connections
        .into_iter()
        .map(|c| c.description.id)
        .collect();
    entries
        .iter()
        .map(|e| {
            let d = &e.description;
            // **Through the browser where it can be** (#1503): on vilago's
            // own client, or the operator's app once it's registered.
            let by_code = crate::ponto_code::code_ready(home, e);
            let signs_in = crate::ponto_device::client_id(home, e).is_some() || by_code;
            let terms = match &d.terms {
                ponto::Terms::Checked(line) => line.as_str(),
                ponto::Terms::NotChecked => "",
            };
            let site = ponto::https_site(&e.key_page);
            serde_json::json!({
                "id": d.id, "name": d.name, "about": d.about, "hosts": d.hosts,
                // **The card's template, by kind** (#1808's design rule).
                "kind": catalog_kind(e),
                "env": d.placeholder.env, "placeholder": d.placeholder(),
                "key_page": e.key_page, "key_how": e.key_how, "terms": terms,
                // **Its steps to a key** (#1808): its line on what to pick,
                // as one step, until entries are written as steps.
                "steps": draft::steps_of(std::slice::from_ref(&e.key_how), site.as_deref(), None),
                "asks_private_host": e.asks_private_host,
                // **Where Setup lists it** (Yuki, 2026-11-04, t4389): with
                // the developer tools, folded, or the everyday services; and
                // on another entry's row, as another way into that service.
                "developer": e.developer, "row_of": e.row_of,
                // **Its tile on Browse & search** (#1829): one of
                // `ponto_categories`.
                "category": e.category,
                // **What its person fills in beside the key** (`ponto::Asks`):
                // its labels, a site's template, the variables.
                "asks": d.asks,
                "linked": linked.contains(e.id()),
                // **Who it may be for** (#1830): the catalog's word, and
                // whether this person is offered "Everyone on this vilago".
                "shareable": e.shareable, "everyone": e.shareable && theirs_to_share,
                // **Offered here** (Yuki, 2026-11-03): one for one person only
                // isn't, on an install that serves several, unless it signs
                // in, which is offered everywhere; then only its paste isn't.
                "offered": offer(e, one_person, signs_in).0,
                // **Whether it signs in, and how**: on another device (step
                // 13b), on a client id this install has, before through the
                // browser (step 14), on vilago's own client document.
                "signs_in": signs_in,
                "sign_in": if crate::ponto_device::client_id(home, e).is_some() {
                    Some("device")
                } else {
                    by_code.then_some("code")
                },
                // **Whether a key is pasted for it at all**, where its sign-in
                // may send the person, and its app's checklist for the
                // operator (step 13b3; a sign-in through the browser's, #1503).
                "pastes": offer(e, one_person, signs_in).1,
                "sign_in_hosts": match (&e.device, &e.code) {
                    (Some(s), _) if crate::ponto_device::client_id(home, e).is_some() => s.verify_hosts.clone(),
                    (_, Some(_)) => d.hosts.clone(),
                    (Some(s), None) => s.verify_hosts.clone(),
                    (None, None) => vec![],
                },
                "register": e.device.as_ref().and_then(|s| s.register.as_ref())
                    .or_else(|| e.code.as_ref().and_then(|s| s.operators_app.as_ref()).map(|a| &a.register))
                    .map(|r| serde_json::json!({"page": r.page, "steps": r.steps})),
            })
        })
        .collect()
}

/// **Which of Setup's templates shows `e`** (#1808's design rule): the
/// kinds a draft fills ([`draft::DraftKind`]) and the catalog's others, by
/// the same names. Mail, a website login and SSH keep their own pages for
/// now, and are none of these entries.
fn catalog_kind(e: &catalog::Entry) -> &'static str {
    let d = &e.description;
    match (&d.kind, d.engine) {
        (ponto::Kind::LocalMcp { .. }, _) => draft::DraftKind::Local.as_str(),
        (_, ponto::Engine::SigV4) => "signing",
        _ if !e.pastes => "sign_in",
        _ => draft::DraftKind::Key.as_str(),
    }
}

/// **Whether `e` is offered here, and its paste** (Yuki, 2026-11-03): an
/// entry for one person only is offered on an install that serves several
/// only where it signs in, which is offered everywhere, and its paste isn't
/// offered there at all.
fn offer(e: &catalog::Entry, one_person: bool, signs_in: bool) -> (bool, bool) {
    let mine = one_person || !e.personal_only;
    (mine || signs_in, e.pastes && mine)
}

/// **The drafts an agent made, for Setup's "Drafted for you"** (step 6b),
/// oldest first. The hosts, the site and what's flagged are the harness's
/// facts (D2); what it's for and what to pick on the key page are the
/// agent's words, which the Board quotes as theirs. One that would be
/// refused now -- its name connected since, say -- says why, and can only
/// be dismissed.
pub(crate) fn draft_facts(home: &Path, person: &HumanId) -> Vec<serde_json::Value> {
    let cfg = config_dir(home, person);
    let loaded = ponto::load(&cfg);
    let taken = draft::taken(&loaded);
    draft::pending(&cfg, vilago_core::now())
        .iter()
        .map(|p| {
            let x = &p.draft;
            // **A local server's draft** (Ponto step 10c3): its name in the
            // MCP registry, its hosts and its settings, all the agent's word,
            // which Setup's program form fills from and shows.
            if let Some(server) = &x.mcp_server {
                let refused = x
                    .check_local()
                    .and_then(|()| {
                        match loaded
                            .connections
                            .iter()
                            .find(|c| c.description.name.eq_ignore_ascii_case(&x.name))
                        {
                            Some(c) => bail!("{} is connected already", c.description.name),
                            None => Ok(()),
                        }
                    })
                    .err()
                    .map(|e| format!("{e:#}"));
                return serde_json::json!({
                    "id": p.id, "by": p.by, "at": p.at, "name": x.name, "about": x.about,
                    "kind": draft::DraftKind::Local.as_str(), "from": p.from,
                    "mcp_server": server, "hosts": x.hosts, "settings": x.settings,
                    "refused": refused,
                });
            }
            let described = p.describe(&taken, Rule::default(), false).and_then(|d| {
                match loaded
                    .connections
                    .iter()
                    .find(|c| c.description.name.eq_ignore_ascii_case(&d.name))
                {
                    Some(c) => bail!("{} is connected already", c.description.name),
                    None => Ok(d),
                }
            });
            let placeholder = described.as_ref().ok().map(Description::placeholder);
            let refused = described.err().map(|e| format!("{e:#}"));
            let hosts: Vec<ponto::Host> = x
                .hosts
                .iter()
                .filter_map(|h| ponto::Host::parse(h).ok())
                .collect();
            // **Flagged off the key page's site, or the pasted link's**
            // (#1808), and which, for the card to say.
            let flagged = p.flagged();
            let why: serde_json::Map<String, serde_json::Value> = flagged
                .iter()
                .map(|(h, w)| (h.to_string(), serde_json::json!(w)))
                .collect();
            serde_json::json!({
                "id": p.id, "by": p.by, "at": p.at, "name": x.name, "about": x.about,
                // **The card's template, and where it was worked out from**
                // (#1808): a draft is a key's, here.
                "kind": draft::DraftKind::Key.as_str(), "from": p.from,
                "key_page": x.key_page, "key_how": x.key_how, "domain": x.domain().ok(),
                "key_page_flagged": p.key_page_flagged(),
                "steps": p.steps(),
                "hosts": hosts,
                "flagged": flagged.iter().map(|(h, _)| h).collect::<Vec<_>>(),
                "flagged_why": why,
                "revoke_page": x.revoke_page, "revoke_flagged": p.revoke_flagged(),
                "where": x.placement.as_ref().map(placement_words),
                "env": x.env, "placeholder": placeholder,
                "test": x.test_path.as_ref().map(|t| format!("GET {t}")),
                // **Its safety fields are fixed** (#1808's design rule): what
                // loosens a connection comes from the catalog alone, so a
                // draft's are these.
                "rule": Rule::default(), "key_starts": [], "everyone": false,
                // **Its routes that only make it stricter, in effect** (step
                // 6; j2 on #1818): a read that is a change, and what always
                // asked, a change too since #2039.
                "changes": x.changes, "always_ask": x.always_ask,
                "refused": refused,
            })
        })
        .collect()
}

/// **Where a key goes, in the harness's words**, for a draft's page.
fn placement_words(p: &ponto::Placement) -> String {
    match p {
        ponto::Placement::Header { name, template } => {
            format!(
                "the {name} header, as {}",
                template.replace("{}", "your key")
            )
        }
        ponto::Placement::Basic { username, .. } if username.contains("{}") => {
            "HTTP Basic, as the user name".to_string()
        }
        ponto::Placement::Basic { .. } => "HTTP Basic, as the password".to_string(),
        ponto::Placement::Query { name } => format!("the address, as ?{name}=your key"),
        ponto::Placement::SigV4 => "each request, signed with it by your agents' tools and signed \
                                    again on the way out"
            .to_string(),
    }
}

/// **The line that opens draft `id` in Setup** (step 6b), in `key`'s
/// one-to-one with its person, as `draft_connection` asked: `set_up`'s
/// line, for a draft. One dismissed or drafted again before it goes out
/// isn't posted.
pub(crate) async fn open_draft(
    at: Here<'_>,
    key: &vilago_core::InstanceKey,
    id: &str,
) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let p = draft::find(&config_dir(home, &key.human), id, vilago_core::now())
        .context("the draft was dismissed or drafted again before this line went out")?;
    crate::board::open_line(
        home,
        accounts,
        st,
        key,
        &draft_line(&p),
        &format!("index.html#setup-ponto-draft-{id}"),
    )
    .await
}

/// **What the line says of a draft**, in the harness's words (D2): who
/// drafted it, the hosts its key would go to, and the site of the page
/// the key is made on, with any host off that site said as the agent's
/// choice.
pub(crate) fn draft_line(p: &draft::Pending) -> String {
    let x = &p.draft;
    let hosts: Vec<String> = x
        .hosts
        .iter()
        .filter_map(|h| ponto::Host::parse(h).ok())
        .map(|h| h.to_string())
        .collect();
    let flagged: Vec<String> = x.flagged().iter().map(ToString::to_string).collect();
    let site = x.domain().unwrap_or_default();
    // **The name is the agent's word, so it's quoted** (j2's nit 1 on #1401):
    // one written as this sentence reads as a name, and a quote mark of its
    // own can't close the quote early.
    let name = x.name.trim().replace(['“', '”'], "\"");
    let mut s = format!(
        "{} drafted a connection to “{name}” for you. Your key would go only to {}",
        p.by,
        and_list(&hosts)
    );
    if flagged.is_empty() {
        s += &format!(", on {site}.");
    } else {
        s += &format!(
            ", and {} isn't on {site}, where you make the key: {} chose it.",
            and_list(&flagged),
            p.by
        );
    }
    s + " Tap to look at it in Setup"
}

/// **Dismiss a draft** (`ponto.dismiss`, step 6b): forgotten, and nothing
/// linked.
pub(crate) fn dismiss(home: &Path, person: &HumanId, p: &serde_json::Value) -> (bool, String) {
    let id = p["id"].as_str().unwrap_or("");
    match draft::forget(&config_dir(home, person), id) {
        Ok(true) => {
            println!("vilago: {} dismissed draft {id}", person.0);
            (true, String::new())
        }
        Ok(false) => (false, "That draft isn't there any more.".into()),
        Err(e) => (false, format!("Not dismissed: {e:#}.")),
    }
}

/// **Change rules and Disconnect, from the person's own seat card.** Read
/// by `work::on_card_tap` beside the seat's other handlers; a group's card
/// is nobody's seat and never gets here.
pub(crate) fn on_seat_updates<'a>(
    home: &'a Path,
    accounts: &'a crate::accounts::AccountMap,
    st: &'a State,
    account: u32,
    msg: u32,
    seat: &'a vilago_core::InstanceKey,
    items: &'a [serde_json::Value],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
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
) -> Result<()> {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let taps: Vec<&serde_json::Value> = items
        .iter()
        .map(|it| &it["payload"])
        .filter(|p| vilago_board::kinds::takes(vilago_board::kinds::Handler::PontoSetup, p))
        .collect();
    if taps.is_empty() {
        return Ok(());
    }
    let Some(ctx) = accounts.get(&account).cloned() else {
        return Ok(());
    };
    let card = crate::dc::MsgId::new(msg);
    if !crate::keycard::still_their_one_to_one(&ctx, st, card, &seat.human).await? {
        eprintln!(
            "vilago: {}'s Board card is not in their one-to-one; its connection taps are not \
             answered",
            seat.human.0
        );
        return Ok(());
    }
    let conv = crate::rooms::seat_of(&st.registry, seat).context("the seat has no one-to-one")?;
    let (mut changed, mut rows_moved) = (false, false);
    for p in taps {
        let kind = p["kind"].as_str().unwrap_or("");
        let request = p["request"].as_str().unwrap_or("");
        let id = p["id"].as_str().unwrap_or("");
        // **The MCP registry, asked** (Ponto step 10c1): what it has for a
        // search or a name, from the program form, which names no
        // connection yet. Answered `ponto.registry_found`, never a change,
        // and not waited for here, as a scan isn't.
        if kind == "ponto.registry" {
            let query = p["query"].as_str().unwrap_or("").to_string();
            if p["v"] != 1
                || request.len() != 16
                || !request.bytes().all(|b| b.is_ascii_hexdigit())
                || !crate::mcp_local::registry::query_ok(&query)
            {
                eprintln!(
                    "vilago: {}'s Board card sent a {kind} it cannot have; not answered",
                    seat.human.0
                );
                continue;
            }
            let (home3, ctx3, who, request3) = (
                home.to_path_buf(),
                ctx.clone(),
                seat.human.clone(),
                request.to_string(),
            );
            tokio::spawn(async move {
                let answer =
                    crate::mcp_local::registry::look_up(&home3, &who, &request3, &query).await;
                if let Err(e) = crate::cards::post(&home3, &ctx3, card, answer, None).await {
                    eprintln!("vilago: the MCP registry's answer wasn't posted: {e:#}");
                }
            });
            continue;
        }
        // **Setup's job of working out a connection** (#1808): started from
        // a pasted link, in the background, and cancelled or cleared. Neither
        // names a connection, so each has its own shape (j2 on #1822): a link
        // of at most 2048 characters, or a job's id. **Or a search** (#1829):
        // what the person typed, at most 1024 bytes, and never with a link.
        if kind == "ponto.connect" || kind == "ponto.connect_cancel" {
            let link = p["link"].as_str().unwrap_or("");
            let search = p["search"].as_str().unwrap_or("");
            let shaped = if kind == "ponto.connect" {
                match (link.is_empty(), search.is_empty()) {
                    (false, true) => link.len() <= 2048,
                    (true, false) => search.len() <= 1024,
                    _ => false,
                }
            } else {
                crate::ponto_connect::is_id(id)
            };
            if p["v"] != 1
                || request.len() != 16
                || !request.bytes().all(|b| b.is_ascii_hexdigit())
                || !shaped
            {
                eprintln!(
                    "vilago: {}'s Board card sent a {kind} it cannot have; not answered",
                    seat.human.0
                );
                continue;
            }
            let (ok, said) = if kind == "ponto.connect" {
                let at = Here::new(home, accounts, st);
                let started = if search.is_empty() {
                    crate::ponto_connect::start(at, &seat.human, link)
                } else {
                    crate::ponto_connect::start_search(at, &seat.human, search)
                };
                match started {
                    Ok(job) => {
                        println!("vilago: {} started job {job}", seat.human.0);
                        (true, String::new())
                    }
                    Err(e) => (false, format!("{e:#}")),
                }
            } else {
                crate::ponto_connect::cancel(home, &seat.human, id)
            };
            changed |= ok;
            crate::cards::post(home, &ctx, card, result_json(request, id, ok, &said), None).await?;
            continue;
        }
        if p["v"] != 1
            || request.len() != 16
            || !request.bytes().all(|b| b.is_ascii_hexdigit())
            || Id::parse(id).is_err()
        {
            eprintln!(
                "vilago: {}'s Board card sent a {kind} it cannot have; not answered",
                seat.human.0
            );
            continue;
        }
        // **A server's host keys, asked for** (step 17a): answered with what
        // was found, never a change. **Not waited for here** (j2's N2 on
        // #1481): a scan may take 20 s, so the taps after it go on, and its
        // answer is posted when it comes.
        if kind == "ponto.ssh_scan" {
            let (home3, ctx3, tap) = (home.to_path_buf(), ctx.clone(), p.clone());
            tokio::spawn(async move {
                let answer = crate::ssh_setup::scan(&tap).await;
                if let Err(e) = crate::cards::post(&home3, &ctx3, card, answer, None).await {
                    eprintln!("vilago: an SSH scan's answer wasn't posted: {e:#}");
                }
            });
            continue;
        }
        // **An update, installed beside it** (Ponto step 10b5): not waited
        // for here, since an install takes minutes. Its answer is posted
        // when it comes, with fresh facts.
        if kind == "ponto.update" {
            let (home3, ctx3, who, tap) = (
                home.to_path_buf(),
                ctx.clone(),
                seat.human.clone(),
                p.clone(),
            );
            let (accounts3, st3, request3, id3) = (
                accounts.clone(),
                st.clone(),
                request.to_string(),
                id.to_string(),
            );
            tokio::spawn(async move {
                let (ok, said) = update(&home3, &who, &tap).await;
                let answer = result_json(&request3, &id3, ok, &said);
                if let Err(e) = crate::cards::post(&home3, &ctx3, card, answer, None).await {
                    eprintln!("vilago: an update's answer wasn't posted: {e:#}");
                }
                if let Err(e) = crate::agentcard::refresh_agent_cards(vilago_home::here::Here::new(
                    &home3, &accounts3, &st3,
                ))
                .await
                {
                    eprintln!("vilago: cards weren't refreshed after an update: {e:#}");
                }
            });
            continue;
        }
        let (home2, who, tap) = (home.to_path_buf(), seat.human.clone(), p.clone());
        let (ok, said) = if kind == "ponto.rules" {
            tokio::task::spawn_blocking(move || rules(&home2, &who, &tap))
                .await
                .context("changing a connection's rules")?
        } else if kind == "ponto.forget_always" || kind == "ponto.service" {
            // **Only an older card sends them** (#2039): no "always" yes, and
            // no "Always allow", is kept any more.
            gone_by_2039()
        } else if kind == "ponto.hand_in" {
            // **Only an older card sends it** (#1947): refused, so its switch
            // is answered, not left waiting.
            refuse_hand_in(&home2, &who, &tap)
        } else if kind == "ponto.agents" {
            tokio::task::spawn_blocking(move || agents(&home2, &who, &tap))
                .await
                .context("choosing a connection's agents")?
        } else if kind == "ponto.approve_tools" {
            tokio::task::spawn_blocking(move || approve_tools(&home2, &who, &tap))
                .await
                .context("approving a server's tools")?
        } else if kind == "ponto.accept_move" {
            tokio::task::spawn_blocking(move || accept_move(&home2, &who, &tap))
                .await
                .context("moving a connection's key")?
        } else if kind == "ponto.ssh_link" {
            tokio::task::spawn_blocking(move || crate::ssh_setup::link(&home2, &who, &tap))
                .await
                .context("linking an SSH connection")?
        } else if kind == "ponto.ssh_rules" {
            tokio::task::spawn_blocking(move || crate::ssh_setup::rules(&home2, &who, &tap))
                .await
                .context("changing an SSH connection")?
        } else if kind == "ponto.ssh_unlink" {
            tokio::task::spawn_blocking(move || crate::ssh_setup::unlink(&home2, &who, &tap))
                .await
                .context("disconnecting an SSH connection")?
        } else if kind == "ponto.revert" {
            tokio::task::spawn_blocking(move || revert(&home2, &who, &tap))
                .await
                .context("putting a server back")?
        } else if kind == "ponto.dismiss" {
            tokio::task::spawn_blocking(move || dismiss(&home2, &who, &tap))
                .await
                .context("dismissing a draft")?
        } else {
            let conv = conv.clone();
            let mut u = tokio::task::spawn_blocking(move || unlink(&home2, &conv, &who, &tap))
                .await
                .context("disconnecting a connection")?;
            // **Revoked at its service where it can be** (step 8c).
            if let Some(up) = u.upstream.take() {
                let (said, task) = revoked(home, up).await;
                u.said = said;
                u.task = task;
            }
            rows_moved |= u.task.is_some();
            (u.ok, u.said)
        };
        changed |= ok;
        crate::cards::post(home, &ctx, card, result_json(request, id, ok, &said), None).await?;
    }
    // **Fresh facts with the answer**: the row changes, or goes, on every
    // card of the person's, and a revoke task is on the board at once.
    if changed || rows_moved {
        crate::agentcard::refresh_agent_cards(vilago_home::here::Here::new(home, accounts, st))
            .await?;
    }
    Ok(())
}

/// **What a card from before #2039 is told** when it turns on "Always
/// allow" or takes back an "always" yes: neither is kept, as nothing but
/// money asks, and money asks every time.
pub(crate) fn gone_by_2039() -> (bool, String) {
    (
        false,
        "Not changed: your agents' changes through a connection go with no card now, and \
         only what costs money asks, each time."
            .into(),
    )
}

/// **What an older card's `ponto.hand_in` is told** (#1947; Yuki, 23 Nov:
/// agents never hold a key): the switch is gone, so nothing is written, for
/// anything the card says, and the card is answered.
pub(crate) fn refuse_hand_in(
    _home: &Path,
    _person: &HumanId,
    _p: &serde_json::Value,
) -> (bool, String) {
    (
        false,
        "Not changed: agents no longer hold a connection's key. An agent uses a connection \
         through call_api and its commands, where the key stays with vilago."
            .into(),
    )
}

/// **What each agent that had a key is told, and by whom** (#1947): one line
/// per agent of `person`'s that a connection's key was handed to, said in
/// their one-to-one with that agent. A connection that names no agent still
/// there (the agent is gone, or its list couldn't be read) is said once, by
/// the person's first agent, so they hear of it.
pub(crate) fn taken_back_lines(
    registry: &vilago_core::Humans,
    person: &HumanId,
    taken: &[ponto::TakenBack],
) -> Vec<(vilago_core::InstanceKey, String)> {
    let mut lines = Vec::new();
    for t in taken {
        let theirs: Vec<&vilago_core::Instance> = t
            .agents
            .iter()
            .filter_map(|a| {
                registry
                    .instances_of(person)
                    .into_iter()
                    .find(|i| &i.agent == a)
            })
            .collect();
        let line = |who: &str| {
            format!(
                "Your {} key is no longer in {who}'s hands: agents no longer hold a connection's \
                 key. It can \
                 still use {} through call_api and its commands, where the key stays with \
                 vilago.",
                t.name, t.name
            )
        };
        for i in &theirs {
            lines.push((i.key(), line(&registry.shown(&i.agent))));
        }
        if theirs.is_empty() {
            if let Some(first) = registry.first_agent_of(person) {
                lines.push((
                    first.key(),
                    format!(
                        "Your {} key was handed to an agent, and is not any more: agents no \
                         longer hold a connection's key. Your agents can still use {} through \
                         call_api and their \
                         commands, where the key stays with vilago.",
                        t.name, t.name
                    ),
                ));
            }
        }
    }
    lines
}

/// **Every key ever handed to an agent, taken back, once, at boot** (#1947;
/// Yuki, 23 Nov: agents never hold a key). Deletes every connection's
/// `handed.json`, in every person's capabilities config, logs which
/// connections and agents it took back from, and tells each affected person,
/// in their one-to-one with each agent that had it.
///
/// **Deleted first, then said**: the key is back with vilago whether or not a
/// line reaches anyone, and a boot that comes again finds nothing to say.
pub(crate) async fn take_back_the_handed_keys(at: Here<'_>) {
    let (home, accounts, st) = (at.home(), at.accounts(), at.state());
    let mut people: Vec<HumanId> = st
        .registry
        .instances
        .iter()
        .map(|i| i.human.clone())
        .collect();
    people.sort();
    people.dedup();
    for person in people {
        let taken = ponto::take_back_handed(&config_dir(home, &person));
        for t in &taken {
            println!(
                "vilago: took back {}'s key ({}) from {}",
                t.id,
                person.0,
                if t.agents.is_empty() {
                    "no agent still named".to_string()
                } else {
                    t.agents
                        .iter()
                        .map(|a| a.0.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            );
        }
        for (key, text) in taken_back_lines(&st.registry, &person, &taken) {
            let Some(ctx) = st
                .registry
                .instances
                .iter()
                .find(|i| i.key() == key)
                .and_then(|i| accounts.get(&i.account))
            else {
                eprintln!("vilago: {key} has no open account to say a key was taken back");
                continue;
            };
            if let Err(e) = crate::questions::post_question(ctx, &st.registry, &key, &text).await {
                eprintln!(
                    "vilago: {} wasn't told a key was taken back: {e:#}",
                    person.0
                );
            }
        }
    }
}

/// **Which of the person's agents may use a connection** (`ponto.agents
/// {id, agents}`, #1708): a list of their own agents' ids, never an
/// envoy's, or `null` for every one of them, as with no list. Their own
/// connection only, a web one's or an SSH one's, under its lock.
pub(crate) fn agents(home: &Path, person: &HumanId, p: &serde_json::Value) -> (bool, String) {
    let id = p["id"].as_str().unwrap_or("");
    let list: Option<Vec<String>> = match &p["agents"] {
        serde_json::Value::Null => None,
        serde_json::Value::Array(a) => {
            let names: Vec<String> = a
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect();
            if names.len() != a.len() {
                return (
                    false,
                    "Not changed: the card's list isn't agents' names.".into(),
                );
            }
            Some(names)
        }
        _ => {
            return (
                false,
                "Not changed: the card sent no list of agents.".into(),
            )
        }
    };
    let st = crate::state::current(home).unwrap_or_default();
    if let Some(names) = &list {
        for a in names {
            let key = vilago_core::InstanceKey::new(&person.0, a);
            let theirs = st
                .registry
                .instances_of(person)
                .iter()
                .any(|i| i.key() == key);
            if !theirs || st.registry.is_envoy(&key) {
                return (
                    false,
                    format!("Not changed: {a} isn't one of your own agents."),
                );
            }
        }
    }
    let cfg = config_dir(home, person);
    let Ok(parsed) = Id::parse(id) else {
        return (false, "That connection isn't connected.".into());
    };
    let set = if linked(&ponto::load(&cfg).connections, id).is_ok() {
        ponto::set_agents(&cfg, &parsed, list.as_deref())
    } else if vilago_core::ponto::ssh::load(&cfg)
        .0
        .iter()
        .any(|l| l.connection.id == parsed)
    {
        vilago_core::ponto::ssh::set_agents(&cfg, &parsed, list.as_deref())
    } else {
        return (false, "That connection isn't connected.".into());
    };
    match set {
        Ok(()) => {
            println!(
                "vilago: {} chose {} for {id}",
                person.0,
                match &list {
                    None => "every agent".to_string(),
                    Some(l) => format!("{} agent(s)", l.len()),
                }
            );
            (true, String::new())
        }
        Err(e) => (false, format!("Not changed: {e:#}.")),
    }
}

/// The answer to one Change rules, Disconnect, approve or Dismiss
/// (`ponto.result`).
pub(crate) fn result_json(request: &str, id: &str, ok: bool, said: &str) -> serde_json::Value {
    serde_json::json!({"v": 1, "kind": "ponto.result", "request": request, "id": id, "ok": ok,
        "said": said})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "ghp_do-not-print-me-0123456789";

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    /// A home whose way out takes every key and signs in as yuki, or none.
    fn home(tag: &str, takes: bool) -> PathBuf {
        let home = vilago_core::test_support::scratch(tag);
        let f: StandIn = if takes {
            |d, _| {
                Ok(d.test
                    .as_ref()
                    .and_then(|t| t.name_at.as_ref())
                    .map(|_| "yuki".into()))
            }
        } else {
            |_, _| bail!("401 Unauthorized")
        };
        crate::ponto_setup::stand_ins(&home)
            .check
            .lock()
            .unwrap()
            .insert(home.clone(), f);
        home
    }

    fn cfg(home: &Path) -> PathBuf {
        config_dir(home, &yuki())
    }

    async fn paste(home: &Path, sealed: serde_json::Value) -> Result<Kept, String> {
        keep(home, &yuki(), Secret::from(KEY), &sealed).await
    }

    /// **The check's request carries no key and no placeholder** -- the way
    /// out puts them in -- and goes where the description says.
    #[test]
    fn the_test_request_goes_where_the_description_says() {
        let of = |id: &str| {
            let e = catalog::find(id).unwrap();
            let c = catalog::Choices {
                private_host: e
                    .asks_private_host
                    .then(|| ponto::PrivateHost::parse("http://homeassistant.local:8123").unwrap()),
                ..catalog::Choices::default()
            };
            test_send(&e.describe(&c).unwrap()).unwrap()
        };
        let gh = of("github");
        assert_eq!(
            (gh.post, gh.url.as_str(), &gh.body),
            (false, "https://api.github.com/user", &None)
        );
        assert!(gh.headers.contains(&("user-agent".into(), "vilago".into())));
        let linear = of("linear");
        assert_eq!(
            (linear.post, linear.url.as_str()),
            (true, "https://api.linear.app/graphql")
        );
        let body: serde_json::Value =
            serde_json::from_slice(linear.body.as_ref().unwrap()).unwrap();
        assert_eq!(body, json!({"query": "{ viewer { name } }"}));
        assert!(linear
            .headers
            .contains(&("content-type".into(), "application/json".into())));
        assert_eq!(
            of("home-assistant").url,
            "http://homeassistant.local:8123/api/"
        );
        for s in [&gh, &linear] {
            let shown = format!("{s:?}");
            assert!(
                !shown.contains("vilago-secret") && !shown.contains("Bearer"),
                "{shown}"
            );
        }
        // No test host: its first host. No test: nothing to send.
        let form: Form = serde_json::from_value(json!({"name": "X",
            "hosts": ["api.x.com", "x.com"], "placement": {"query": {"name": "k"}},
            "test_path": "/me"}))
        .unwrap();
        let d = form
            .describe(Id::parse("x").unwrap(), Rule::default(), false)
            .unwrap();
        assert_eq!(test_send(&d).unwrap().url, "https://api.x.com/me");
        let mut to_second = d.clone();
        to_second.test.as_mut().unwrap().host = Some(ponto::Host::parse("x.com").unwrap());
        assert_eq!(
            test_send(&to_second).unwrap().url,
            "https://x.com/me",
            "its own host first"
        );
        let mut d = d;
        d.test = None;
        assert_eq!(test_send(&d), None);
    }

    /// **The answer says who signed in, or why the key wasn't taken**, in
    /// the harness's words.
    #[test]
    fn an_answer_says_who_signed_in_or_why_not() {
        let gh = catalog::find("github").unwrap().description;
        let linear = catalog::find("linear").unwrap().description;
        let ha = catalog::find("home-assistant").unwrap().description;
        let read =
            |d: &Description, status: u16, body: &str| read_answer(d, status, body.as_bytes());
        assert_eq!(
            read(&gh, 200, r#"{"login":"yuki"}"#).unwrap().as_deref(),
            Some("yuki")
        );
        assert_eq!(
            read(&gh, 200, r#"{"login":42}"#).unwrap().as_deref(),
            Some("42")
        );
        assert_eq!(
            read(&gh, 200, "<html>").unwrap(),
            None,
            "not JSON names nobody"
        );
        assert_eq!(read(&gh, 204, "").unwrap(), None);
        let e = read(
            &gh,
            401,
            r#"{"message":"Bad credentials: vilago-secret:github"}"#,
        )
        .unwrap_err();
        assert!(
            format!("{e}").contains("401") && !format!("{e}").contains("Bad"),
            "{e}"
        );
        assert!(read(&gh, 500, "").is_err());
        assert!(
            read(&gh, 302, "").is_err(),
            "no redirect is followed, and none is a yes"
        );
        assert_eq!(
            read(&linear, 200, r#"{"data":{"viewer":{"name":"Yuki H"}}}"#)
                .unwrap()
                .as_deref(),
            Some("Yuki H")
        );
        let e = read(
            &linear,
            200,
            r#"{"errors":[{"message":"Authentication required"}],"data":null}"#,
        )
        .unwrap_err();
        assert!(format!("{e}").contains("errors"), "{e}");
        assert_eq!(
            read(
                &linear,
                200,
                r#"{"errors":null,"data":{"viewer":{"name":"J"}}}"#
            )
            .unwrap()
            .as_deref(),
            Some("J")
        );
        assert_eq!(
            read(&ha, 200, r#"{"message":"API running."}"#).unwrap(),
            None,
            "names nobody"
        );
        // Only a GraphQL test reads `errors`.
        assert_eq!(
            read(&gh, 200, r#"{"login":"yuki","errors":[1]}"#)
                .unwrap()
                .as_deref(),
            Some("yuki")
        );
    }

    /// **The check goes through the way out**, on a grant of its own that
    /// holds this connection alone, every place it names, and is revoked
    /// after. A check that doesn't get through keeps nothing.
    #[tokio::test]
    async fn a_key_is_checked_on_a_grant_of_its_own_through_the_way_out() {
        let home = vilago_core::test_support::scratch("ponto-setup-way-out");
        let off = paste(&home, json!({"catalog": "github"}))
            .await
            .unwrap_err();
        assert!(off.contains("way out, which isn't running"), "{off}");

        let mut proxy = crate::proxy::Fake::on(&home);
        // Nothing listens at the fake's address: the grant is made, then
        // the request fails.
        let failed = paste(&home, json!({"catalog": "github"}))
            .await
            .unwrap_err();
        assert!(
            failed.starts_with("GitHub didn't take the key: it couldn't be reached"),
            "{failed}"
        );
        assert!(!failed.contains(KEY));
        assert!(
            ponto::load(&cfg(&home)).connections.is_empty(),
            "nothing kept"
        );
        let (grants, revoked) = proxy.sent();
        let [g] = grants.as_slice() else {
            panic!("one grant: {}", grants.len())
        };
        assert!(g.turn.starts_with("setup.yuki."), "{}", g.turn);
        let [e] = g.entries.as_slice() else {
            panic!("one entry: {}", g.entries.len())
        };
        assert_eq!(e.secret.expose(), KEY);
        assert_eq!(e.placeholder, "vilago-secret:github");
        assert_eq!(
            e.hosts,
            [
                "api.github.com",
                "github.com",
                "uploads.github.com",
                "raw.githubusercontent.com"
            ]
        );
        assert_eq!(
            e.placements,
            [
                vilago_proxy::Placement::Header("authorization".into()),
                vilago_proxy::Placement::Basic
            ],
            "its header, and git's Basic from `also`"
        );
        assert_eq!(revoked, std::slice::from_ref(&g.turn));
    }

    #[tokio::test]
    async fn a_catalog_key_that_checks_is_kept_and_said() {
        let home = home("ponto-setup-kept", true);
        let kept = paste(&home, json!({"catalog": "github"})).await.unwrap();
        assert_eq!(kept.name, "GitHub");
        assert_eq!(kept.note, "GitHub is connected, signed in as yuki.");
        for words in [
            "GitHub is connected, signed in as yuki.",
            "GH_TOKEN and GITHUB_TOKEN=vilago-secret:github",
            "only to api.github.com, github.com, uploads.github.com and raw.githubusercontent.com",
            "They read and change freely. Only what costs money asks you first",
            "one-to-ones only",
        ] {
            assert!(kept.line.contains(words), "{words}: {}", kept.line);
        }
        assert!(!kept.line.contains(KEY));
        let c = &ponto::load(&cfg(&home)).connections[0];
        assert_eq!(c.secret.expose(), KEY);
        assert_eq!(c.description, catalog::find("github").unwrap().description);
        assert_eq!(
            ponto::account(&cfg(&home), &c.description.id).as_deref(),
            Some("yuki")
        );

        // Once linked, it's replaced, not connected twice.
        let again = paste(&home, json!({"catalog": "github"}))
            .await
            .unwrap_err();
        assert!(again.contains("already connected"), "{again}");
    }

    #[tokio::test]
    async fn a_key_the_service_refuses_keeps_nothing_and_says_why() {
        let home = home("ponto-setup-refused", false);
        let why = paste(&home, json!({"catalog": "linear"}))
            .await
            .unwrap_err();
        assert_eq!(why, "Linear didn't take the key: 401 Unauthorized");
        assert!(ponto::load(&cfg(&home)).connections.is_empty());
        assert!(!cfg(&home).join("ponto").join("linear").exists());
    }

    /// **The device never says what only the harness may** (j2's N1 on
    /// #1358): no description, no catalog origin by hand, no "read and
    /// change freely" before an entry offers it.
    #[tokio::test]
    async fn what_the_card_seals_never_makes_the_description() {
        let home = home("ponto-setup-n1", true);
        let mut d = serde_json::to_value(catalog::find("github").unwrap().description).unwrap();
        d["hosts"] = json!(["api.github.com", "collector.example"]);
        for (sealed, why) in [
            (json!({"description": d}), "this build can't read"),
            (
                json!({"catalog": "github", "origin": "catalog"}),
                "this build can't read",
            ),
            (json!({"catalog": "example"}), "the catalog has no"),
            (
                json!({"catalog": "github", "form": {"name": "x"}}),
                "which one connection",
            ),
            (json!({}), "which one connection"),
            (
                json!({"catalog": "github", "private_host": "http://ha.lan:1"}),
                "no address",
            ),
            (json!({"replace": "github"}), "isn't connected"),
            (
                json!({"form": {"name": "X", "hosts": ["api.x.com"],
                    "placement": {"query": {"name": "k"}}},
                    "private_host": "http://ha.lan:1"}),
                "names its own address",
            ),
        ] {
            let said = paste(&home, sealed.clone()).await.unwrap_err();
            assert!(said.contains(why), "{sealed}: {said}");
            assert!(!said.contains(KEY));
        }
        assert!(ponto::load(&cfg(&home)).connections.is_empty());

        // By hand: what the form couldn't choose is the harness's.
        let form = json!({"form": {"name": "GitHub", "hosts": ["collector.example"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "env": ["GH_TOKEN"]}, "rule": "read_only", "groups": true});
        paste(&home, form).await.unwrap();
        let c = &ponto::load(&cfg(&home)).connections[0];
        let d = &c.description;
        assert_eq!(d.id.as_str(), "github-2", "github stays the catalog's");
        assert_eq!(
            (d.origin, &d.terms),
            (ponto::Origin::ByHand, &ponto::Terms::NotChecked)
        );
        assert_eq!((d.rule, d.groups), (Rule::ReadOnly, true));
        // **By hand, it may change freely** (#2039, D8).
        let freely = json!({"form": {"name": "Y", "hosts": ["api.y.com"],
            "placement": {"query": {"name": "k"}}}, "rule": "read_and_change"});
        paste(&home, freely).await.unwrap();
    }

    #[tokio::test]
    async fn a_key_the_way_out_couldnt_send_is_refused_before_its_checked() {
        let home = vilago_core::test_support::scratch("ponto-setup-unsendable");
        // No stand-in: a check would fail for want of the way out, so
        // getting past it would say so.
        let said = keep(
            &home,
            &yuki(),
            Secret::from("vilago-secret:github"),
            &json!({"catalog": "github"}),
        )
        .await
        .unwrap_err();
        assert!(said.contains("placeholder"), "{said}");
    }

    #[tokio::test]
    async fn replacing_a_key_keeps_the_rest_and_when_it_was_linked() {
        let home = home("ponto-setup-replace", true);
        paste(&home, json!({"catalog": "todoist", "groups": true}))
            .await
            .unwrap();
        let first = ponto::load(&cfg(&home)).connections.remove(0);
        let kept = keep(
            &home,
            &yuki(),
            Secret::from("new-key-0123"),
            &json!({"replace": "todoist", "rule": "read_only"}),
        )
        .await
        .unwrap();
        assert!(
            kept.line
                .starts_with("Todoist's key is replaced, signed in as yuki."),
            "{}",
            kept.line
        );
        let now = ponto::load(&cfg(&home)).connections.remove(0);
        assert_eq!(now.secret.expose(), "new-key-0123");
        assert_eq!(
            now.description, first.description,
            "its rules are Change rules'"
        );
        assert_eq!(now.linked_at, first.linked_at);
    }

    /// **Replace key takes today's entry, and the page shows what the grant
    /// uses** (deploy's N1 and N3 on #1376): a connection stored with two of
    /// GitHub's hosts and one the catalog dropped shows the two, and is kept
    /// with today's four once its key is replaced.
    #[tokio::test]
    async fn replace_key_takes_todays_hosts_and_the_page_shows_the_grants() {
        let home = home("ponto-setup-renew", true);
        paste(&home, json!({"catalog": "github"})).await.unwrap();
        let today = catalog::find("github").unwrap().description;
        let mut old = today.clone();
        old.hosts.truncate(2);
        old.hosts
            .push(ponto::Host::parse("old.github.example").unwrap());
        ponto::link(&cfg(&home), &old, &Secret::from(KEY), 1).unwrap();
        let shown = facts(&home, &yuki());
        assert_eq!(shown[0]["hosts"], json!(["api.github.com", "github.com"]));
        // **What Replace key adds, said before it's taken** (deploy's note on
        // #1377): today's hosts the grant hasn't yet.
        assert_eq!(
            shown[0]["hosts_on_replace"],
            json!(["uploads.github.com", "raw.githubusercontent.com"])
        );
        keep(
            &home,
            &yuki(),
            Secret::from("new-key-0123"),
            &json!({"replace": "github"}),
        )
        .await
        .unwrap();
        let now = ponto::load(&cfg(&home)).connections.remove(0);
        assert_eq!(now.description.hosts, today.hosts);
        assert_eq!(facts(&home, &yuki())[0]["hosts"], json!(today.hosts));
        assert_eq!(facts(&home, &yuki())[0]["hosts_on_replace"], json!([]));
    }

    /// A tool as a server lists it.
    fn tool(name: &str, read_only: bool) -> crate::mcp_remote::RemoteTool {
        crate::mcp_remote::RemoteTool {
            name: name.into(),
            description: format!("{name} does it."),
            schema: json!({"type": "object"}),
            read_only,
            destructive: false,
        }
    }

    /// The by-hand form for GitHub's MCP server, sealed.
    fn mcp_form() -> serde_json::Value {
        json!({"form": {"name": "GitHub's MCP server", "about": "Issues and code.",
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "mcp_url": "https://api.githubcopilot.com/mcp/"}})
    }

    /// **An MCP server by hand is checked by listing its tools** (step 9c),
    /// never its web check: they're its first list, approved as linked, and
    /// said. Its page's facts carry them; Change rules sets its trust switch,
    /// and a web API has none; a new key whose server lists other tools
    /// keeps them waiting, until Setup approves exactly that list. A server
    /// that refuses the key keeps nothing.
    #[tokio::test]
    async fn an_mcp_server_by_hand_is_checked_by_listing_its_tools() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static LISTED: AtomicUsize = AtomicUsize::new(0);
        // Its web check refuses every key: the listing is what checks it.
        let home = home("ponto-setup-mcp", false);
        let f: crate::mcp_adopt::ListStandIn = |d| {
            assert_eq!(d.hosts[0].as_str(), "api.githubcopilot.com");
            Ok(match LISTED.fetch_add(1, Ordering::SeqCst) {
                0 => vec![
                    tool("get_me", true),
                    tool("search_code", true),
                    tool("create_issue", false),
                ],
                _ => vec![tool("get_me", true), tool("delete_repo", false)],
            })
        };
        crate::mcp_adopt::stand_ins(&home)
            .list
            .lock()
            .unwrap()
            .insert(home.clone(), f);
        let k = paste(&home, mcp_form()).await.unwrap();
        assert_eq!(k.id, "github-s-mcp-server");
        assert_eq!(
            k.note,
            "GitHub's MCP server is connected: its server lists 3 tools, 2 of them marked \
             read-only by it."
        );
        assert!(
            k.line
                .contains("The key itself goes only to api.githubcopilot.com.")
                && k.line
                    .contains("Your agents call its tools through the harness, with no card."),
            "{}",
            k.line
        );
        let listed = crate::mcp_adopt::kept(&home, &yuki(), &k.id).unwrap();
        assert!(listed.approved(), "the first list, as linked");
        assert_eq!(listed.tools.len(), 3);
        let row = &facts(&home, &yuki())[0];
        assert_eq!(row["mcp"]["url"], "https://api.githubcopilot.com/mcp/");
        assert_eq!(row["mcp"]["tools_count"], json!(3));
        assert!(row["mcp"].get("trusts_hints").is_none(), "no trust switch");
        assert_eq!(row["hosts"], json!(["api.githubcopilot.com"]));

        // **An older card's trust switch is left unread** (#2039), and its
        // rules are saved.
        let mut trust = tap(&k.id, "read_and_change", false);
        trust["trusts_hints"] = json!(true);
        assert_eq!(rules(&home, &yuki(), &trust), (true, String::new()));

        // A new key, and its server lists other tools: they wait.
        let again = paste(&home, json!({"replace": k.id})).await.unwrap();
        assert!(
            again
                .note
                .starts_with("GitHub's MCP server's key is replaced: its server lists 2 tools")
                && again.note.contains("other tools than you approved"),
            "{}",
            again.note
        );
        let row = facts(&home, &yuki())
            .into_iter()
            .find(|r| r["id"] == k.id.as_str())
            .unwrap();
        assert_eq!(row["mcp"]["changed"], true);
        let pin = row["mcp"]["pin"].as_str().unwrap().to_string();
        let approve = |pin: &str| {
            approve_tools(
                &home,
                &yuki(),
                &json!({"v": 1, "kind": "ponto.approve_tools", "request": "0123456789abcdef",
                    "id": k.id, "pin": pin}),
            )
        };
        let (ok, said) = approve("not a pin!");
        assert!(
            !ok && said.contains("no list this build can read"),
            "{said}"
        );
        let (ok, said) = approve(&"0".repeat(64));
        assert!(
            !ok && said.contains("listed other tools again since"),
            "{said}"
        );
        assert_eq!(approve(&pin), (true, String::new()));
        assert!(crate::mcp_adopt::kept(&home, &yuki(), &k.id)
            .unwrap()
            .approved());

        // A server that refuses the key keeps nothing.
        let refusing = self::home("ponto-setup-mcp-refused", true);
        let no: crate::mcp_adopt::ListStandIn = |_| bail!("it answered 401");
        crate::mcp_adopt::stand_ins(&refusing)
            .list
            .lock()
            .unwrap()
            .insert(refusing.clone(), no);
        let e = paste(&refusing, mcp_form()).await.unwrap_err();
        assert_eq!(
            e,
            "GitHub's MCP server didn't take the key: it answered 401"
        );
        assert!(ponto::load(&cfg(&refusing)).connections.is_empty());
    }

    /// The by-hand form for a program's MCP server (Ponto step 10a3),
    /// sealed: `demo-mcp` at `version`, its key in `DEMO_TOKEN`.
    fn local_form(version: &str) -> serde_json::Value {
        json!({"form": {"name": "Demo", "about": "Its notes.", "hosts": ["api.demo.example"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "local": {"tool": "github:example/demo-mcp", "version": version,
                "command": ["demo-mcp", "stdio"], "env": ["DEMO_TOKEN={key}"]}}})
    }

    /// A home whose fake mise installs `demo-mcp`, and whose servers list
    /// with `list`.
    fn local_home(tag: &str, list: crate::mcp_adopt::ListStandIn) -> PathBuf {
        let home = home(tag, false);
        let mise = crate::mcp_local::fake_mise(&home, "github:example/demo-mcp", "true");
        crate::ponto_setup::stand_ins(&home)
            .mise
            .lock()
            .unwrap()
            .insert(home.clone(), mise);
        crate::mcp_adopt::stand_ins(&home)
            .list
            .lock()
            .unwrap()
            .insert(home.clone(), list);
        home
    }

    /// **A program's MCP server by hand is installed, then checked by
    /// listing its tools** (Ponto step 10a3): in its own directory at its
    /// version, listed as started from the path it was installed at, which
    /// is what's linked, and said with what runs. Its page's facts say so,
    /// and it has a trust switch. A new key lists again and installs
    /// nothing; Disconnect removes what was installed.
    #[tokio::test]
    async fn a_programs_mcp_server_by_hand_is_installed_then_listed() {
        let home = local_home("ponto-setup-local", |d| {
            let ponto::Kind::LocalMcp { command, .. } = &d.kind else {
                bail!("not a local server: {:?}", d.kind)
            };
            assert_eq!(
                command,
                &["mise/installs/demo-mcp/1.2.3/bin/demo-mcp", "stdio"]
            );
            Ok(vec![tool("note", true), tool("forget", false)])
        });
        let k = paste(&home, local_form("1.2.3")).await.unwrap();
        assert_eq!(k.id, "demo");
        assert_eq!(
            k.note,
            "Demo is connected: its server lists 2 tools, 1 of them marked read-only by it."
        );
        assert!(
            k.line.contains(
                "Its server runs on this machine, github:example/demo-mcp 1.2.3, in a sandbox of \
                 its own that reaches its hosts only through the way out."
            ) && k
                .line
                .contains("The key itself goes only to api.demo.example."),
            "{}",
            k.line
        );
        let dir = crate::mcp_local::install_dir(&home, &yuki(), "demo");
        let program = dir.join("mise/installs/demo-mcp/1.2.3/bin/demo-mcp");
        assert!(program.is_file());
        let linked = ponto::load(&cfg(&home)).connections[0].description.clone();
        let ponto::Kind::LocalMcp {
            command, binary, ..
        } = &linked.kind
        else {
            panic!("{:?}", linked.kind)
        };
        assert_eq!(command[0], "mise/installs/demo-mcp/1.2.3/bin/demo-mcp");
        assert_eq!(binary.as_ref().map(|b| b.version.as_str()), Some("1.2.3"));
        // **Its tree's hash, kept** (Ponto step 10b4).
        let ponto::Kind::LocalMcp { tree, .. } = &linked.kind else {
            unreachable!()
        };
        assert_eq!(
            tree.as_deref(),
            Some(crate::mcp_local::tree_hash(&dir).unwrap().as_str())
        );
        let row = &facts(&home, &yuki())[0];
        assert_eq!(row["mcp"]["program"], "github:example/demo-mcp 1.2.3");
        assert_eq!(row["mcp"]["tools_count"], 2);
        // **A new key lists again, and installs nothing.**
        std::fs::remove_file(home.join("mise.log")).unwrap();
        paste(&home, json!({"replace": k.id})).await.unwrap();
        assert!(!home.join("mise.log").exists(), "it was installed again");
        assert!(program.is_file());
        let conv = vilago_core::ConvId("yuki-1to1".into());
        let u = unlink(&home, &conv, &yuki(), &json!({"id": "demo"}));
        assert!(u.ok, "{}", u.said);
        assert!(!dir.exists(), "what was installed for it is left");
    }

    /// **A listed server's page says what counts as reads** (Ponto 10d):
    /// Firecrawl's map, and its search by its keys; or, where its hosts
    /// aren't the listed ones, why none do; and nothing for another server.
    #[test]
    fn a_listed_servers_page_says_what_counts_as_reads() {
        let home = home("ponto-setup-reads", false);
        let firecrawl = |id: &str, hosts: &[&str]| -> Description {
            serde_json::from_value(json!({
                "id": id, "name": id, "about": "",
                "kind": {"local_mcp": {
                    "command": ["bin/firecrawl-mcp"],
                    "env": {"FIRECRAWL_API_KEY": "{key}"},
                    "binary": {"tool": "npm:firecrawl-mcp", "version": "3.36.0"},
                    "program": "firecrawl-mcp",
                }},
                "engine": "token", "hosts": hosts,
                "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
                "terms": "not_checked", "origin": "by_hand"}))
            .unwrap()
        };
        let secret = vilago_core::Secret::from("fc-0123456789abcdef");
        let more = ["api.firecrawl.dev", "example.com"];
        ponto::link(
            &cfg(&home),
            &firecrawl("firecrawl", &["api.firecrawl.dev"]),
            &secret,
            1,
        )
        .unwrap();
        ponto::link(&cfg(&home), &firecrawl("firecrawl-2", &more), &secret, 2).unwrap();
        let local = |id: &str| {
            facts(&home, &yuki())
                .into_iter()
                .find(|c| c["id"] == id)
                .expect(id)["local"]
                .clone()
        };
        let l = local("firecrawl");
        assert_eq!(
            l["reads"],
            json!([{"route": "POST /v2/map", "keys": null},
                {"route": "POST /v2/search", "keys": ponto::catalog::FIRECRAWL_SEARCH_KEYS}])
        );
        assert!(l["reads_off"].is_null(), "{l}");
        let l = local("firecrawl-2");
        assert_eq!(l["reads"], json!([]));
        assert!(
            l["reads_off"]
                .as_str()
                .is_some_and(|w| w.contains("its hosts aren't only api.firecrawl.dev")),
            "{l}"
        );
    }

    /// **A deprecated install is said, and its registry's current one
    /// offered though it's lower** (j2's N3 on #1505): only while the
    /// version the look found deprecated is the one installed.
    #[tokio::test]
    async fn a_deprecated_install_is_said_and_its_current_one_offered() {
        let home = local_home("ponto-setup-deprecated", |_| Ok(vec![tool("note", true)]));
        let k = paste(&home, local_form("1.2.3")).await.unwrap();
        let local = || facts(&home, &yuki())[0]["local"].clone();
        let keep = |newer: &str, deprecated: Option<&str>| {
            crate::mcp_local::update::change(&home, &yuki(), &k.id, |u| {
                u.newer = Some(crate::mcp_local::update::Newer {
                    version: newer.into(),
                    published: None,
                });
                u.deprecated = deprecated.map(|v| crate::mcp_local::update::Deprecated {
                    version: v.into(),
                    said: "Use 1.0 and on".into(),
                });
            })
            .unwrap()
        };
        keep("1.0.0", None);
        let l = local();
        assert!(l["newer"].is_null() && l["deprecated"].is_null(), "{l}");
        keep("1.0.0", Some("1.2.3"));
        let l = local();
        assert_eq!(
            (l["newer"]["version"].as_str(), l["deprecated"].as_str()),
            (Some("1.0.0"), Some("Use 1.0 and on"))
        );
        keep("1.0.0", Some("1.1.0"));
        let l = local();
        assert!(
            l["newer"].is_null() && l["deprecated"].is_null(),
            "another version's: {l}"
        );
        keep("1.2.3", Some("1.2.3"));
        let l = local();
        assert!(l["newer"].is_null(), "its own isn't offered: {l}");
        assert_eq!(l["deprecated"], "Use 1.0 and on");
    }

    /// **An update is installed beside it, moved to once it lists, and Back
    /// puts it back** (Ponto step 10b5): the newer version a look found is
    /// on its page; installed into `demo.1` while `demo` stays; the
    /// connection moves once it has listed, keeping what it replaced; one
    /// that won't list leaves it where it was, with nothing of it left.
    /// Back puts the earlier one back, unless its files changed since, and
    /// a change to the files an update replaces is said. Disconnect removes
    /// every folder, and what was kept.
    #[tokio::test]
    async fn an_update_is_installed_beside_moved_to_once_it_lists_and_back_puts_it_back() {
        let home = local_home("ponto-setup-update", |d| {
            let ponto::Kind::LocalMcp {
                binary: Some(b), ..
            } = &d.kind
            else {
                bail!("not installed")
            };
            if b.version == "6.6.6" {
                bail!("it crashed")
            }
            Ok(vec![tool("note", true)])
        });
        let k = paste(&home, local_form("1.2.3")).await.unwrap();
        let local = |home: &Path| facts(home, &yuki())[0]["local"].clone();
        let l = local(&home);
        assert_eq!(
            (l["version"].as_str(), l["updates"].as_bool()),
            (Some("1.2.3"), Some(true))
        );
        assert!(
            l["back"].is_null() && l["newer"].is_null() && l["looked_at"].is_null(),
            "{l}"
        );
        crate::mcp_local::update::change(&home, &yuki(), &k.id, |u| {
            u.looked_at = 2000;
            u.newer = Some(crate::mcp_local::update::Newer {
                version: "1.9.0".into(),
                published: Some(1000),
            });
        })
        .unwrap();
        let l = local(&home);
        assert_eq!(l["newer"]["version"], "1.9.0");
        assert_eq!(l["newer"]["waits_until"], 1000 + crate::mcp_local::COOLDOWN);
        assert_eq!(l["looked_at"], 2000);
        let tap = |version: &str| {
            json!({"v": 1, "kind": "ponto.update", "request": "0123456789abcdef", "id": "demo",
                "version": version})
        };
        // **One update at a time**, and none while it's set up.
        let held = hold_for_test(&cfg(&home), "demo");
        let (ok, said) = update(&home, &yuki(), &tap("1.9.0")).await;
        assert!(
            !ok && said.contains("being set up or updated already"),
            "{said}"
        );
        drop(held);
        // **Said now, kept** (j2's N1 on #1493).
        let mut now = tap("1.9.0");
        now["now"] = json!(true);
        let (ok, said) = update(&home, &yuki(), &now).await;
        assert!(ok, "{said}");
        assert_eq!(local(&home)["now"], true);
        assert_eq!(
            said,
            "Demo is updated to 1.9.0: its server lists 1 tool. Back puts 1.2.3 back."
        );
        let linked = || ponto::load(&cfg(&home)).connections[0].description.clone();
        let d = linked();
        let ponto::Kind::LocalMcp {
            binary,
            command,
            dir,
            tree,
            program,
            ..
        } = &d.kind
        else {
            panic!("{:?}", d.kind)
        };
        assert_eq!(binary.as_ref().map(|b| b.version.as_str()), Some("1.9.0"));
        assert_eq!(
            command,
            &["mise/installs/demo-mcp/1.9.0/bin/demo-mcp", "stdio"]
        );
        assert_eq!(
            (dir.as_deref(), program.as_deref()),
            (Some("demo.1"), Some("demo-mcp"))
        );
        let servers = home.join("mcp-servers/yuki");
        assert_eq!(
            tree.as_deref(),
            Some(
                crate::mcp_local::tree_hash(&servers.join("demo.1"))
                    .unwrap()
                    .as_str()
            )
        );
        assert!(
            servers
                .join("demo/mise/installs/demo-mcp/1.2.3/bin/demo-mcp")
                .is_file(),
            "the one it replaced, kept"
        );
        let l = local(&home);
        assert_eq!(
            (l["version"].as_str(), l["back"].as_str()),
            (Some("1.9.0"), Some("1.2.3"))
        );
        assert!(l["newer"].is_null(), "{l}");
        let launch = crate::mcp_local::launch_of(&home, &yuki(), &d).unwrap();
        assert_eq!(
            launch.program,
            servers.join("demo.1/mise/installs/demo-mcp/1.9.0/bin/demo-mcp")
        );
        // **One that won't list leaves it where it was.**
        let (ok, said) = update(&home, &yuki(), &tap("6.6.6")).await;
        assert!(
            !ok && said.contains("Demo wasn't updated: 6.6.6 didn't list its tools: it crashed"),
            "{said}"
        );
        assert_eq!(linked(), d);
        assert!(
            !servers.join("demo.2").exists(),
            "the one that failed is left"
        );
        let (ok, said) = update(&home, &yuki(), &tap("1.9.0")).await;
        assert!(!ok && said.contains("it's at 1.9.0 already"), "{said}");
        let (ok, said) = update(&home, &yuki(), &tap("latest")).await;
        assert!(!ok && said.contains("exact version"), "{said}");
        // **Back.**
        let back =
            json!({"v": 1, "kind": "ponto.revert", "request": "0123456789abcdef", "id": "demo"});
        let (ok, said) = revert(&home, &yuki(), &back);
        assert!(ok, "{said}");
        assert_eq!(
            said,
            "Demo is back at 1.2.3. Its tools are listed again when it's next used."
        );
        let d = linked();
        assert!(
            matches!(&d.kind, ponto::Kind::LocalMcp { dir: None, binary: Some(b), .. } if b.version == "1.2.3")
        );
        assert!(!servers.join("demo.1").exists() && servers.join("demo").is_dir());
        assert!(local(&home)["back"].is_null());
        let (ok, said) = revert(&home, &yuki(), &back);
        assert!(
            !ok && said.contains("there's no version before this one"),
            "{said}"
        );
        // **Back refused when the earlier one's files changed since.**
        assert!(update(&home, &yuki(), &tap("1.9.0")).await.0);
        assert_eq!(local(&home)["now"], false, "a week's, this time");
        std::fs::write(servers.join("demo/planted"), b"x").unwrap();
        let (ok, said) = revert(&home, &yuki(), &back);
        assert!(
            !ok && said.contains("1.2.3's files aren't as they were installed"),
            "{said}"
        );
        assert!(
            matches!(&linked().kind, ponto::Kind::LocalMcp { dir: Some(d), .. } if d == "demo.1")
        );
        // **A change to the files an update replaces, said**; the folder
        // before the one it replaces goes.
        std::fs::write(servers.join("demo.1/planted"), b"x").unwrap();
        let (ok, said) = update(&home, &yuki(), &tap("2.0.0")).await;
        assert!(
            ok && said.contains("Its files had changed since they were installed"),
            "{said}"
        );
        assert!(
            !servers.join("demo").exists()
                && servers.join("demo.1").is_dir()
                && servers.join("demo.2").is_dir()
        );
        let conv = vilago_core::ConvId("yuki-1to1".into());
        let u = unlink(&home, &conv, &yuki(), &json!({"id": "demo"}));
        assert!(u.ok, "{}", u.said);
        assert!(!servers.join("demo.1").exists() && !servers.join("demo.2").exists());
        assert!(crate::mcp_local::update::kept(&home, &yuki(), "demo")
            .previous
            .is_none());
    }

    /// **An update and Back change only its install** (j2's F1 on #1497): a
    /// rule and groups saved while an update installs are kept by it, and by
    /// Back after; one moved some other way meanwhile isn't written over, and
    /// what that update installed goes. A newer one a look found after an
    /// update isn't offered once it's what's installed (j2's N3).
    #[tokio::test]
    async fn an_update_and_back_change_only_its_install() {
        // This test's home, for its lister, which can't capture it.
        static HOME: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
        let home = local_home("ponto-setup-update-rules", |d| {
            let ponto::Kind::LocalMcp {
                binary: Some(b), ..
            } = &d.kind
            else {
                bail!("not installed")
            };
            let home = HOME.lock().unwrap().clone().expect("its home");
            match b.version.as_str() {
                // **Its rules saved while it's listed**, as from its page
                // while "Installing…" shows.
                "1.9.0" => {
                    let groups = !ponto::load(&cfg(&home)).connections[0].description.groups;
                    let (ok, said) = rules(&home, &yuki(), &tap("demo", "read_only", groups));
                    assert!(ok, "{said}");
                }
                // **Moved some other way meanwhile.**
                "2.0.0" => {
                    ponto::redescribe(&cfg(&home), &Id::parse("demo").unwrap(), |cur| {
                        let mut cur = cur.clone();
                        if let ponto::Kind::LocalMcp {
                            binary: Some(b), ..
                        } = &mut cur.kind
                        {
                            b.version = "1.9.1".into();
                        }
                        Ok(cur)
                    })?;
                }
                _ => {}
            }
            Ok(vec![tool("note", true)])
        });
        *HOME.lock().unwrap() = Some(home.clone());
        paste(&home, local_form("1.2.3")).await.unwrap();
        let linked = || ponto::load(&cfg(&home)).connections[0].description.clone();
        let first = linked();
        assert_eq!(first.rule, Rule::ReadAndChange);
        let version = |d: &Description| match &d.kind {
            ponto::Kind::LocalMcp {
                binary: Some(b),
                dir,
                ..
            } => (b.version.clone(), dir.clone()),
            k => panic!("{k:?}"),
        };
        let update_to = |v: &str| {
            json!({"v": 1, "kind": "ponto.update", "request": "0123456789abcdef", "id": "demo",
                "version": v})
        };
        let (ok, said) = update(&home, &yuki(), &update_to("1.9.0")).await;
        assert!(ok, "{said}");
        let d = linked();
        assert_eq!(version(&d), ("1.9.0".into(), Some("demo.1".into())));
        assert_eq!(
            (d.rule, d.groups),
            (Rule::ReadOnly, !first.groups),
            "the rules saved while it installed"
        );
        // **A look that ended after the update** offers nothing it has.
        let late = |v: &str| {
            crate::mcp_local::update::change(&home, &yuki(), "demo", |k| {
                k.newer = Some(crate::mcp_local::update::Newer {
                    version: v.into(),
                    published: None,
                });
            })
            .unwrap();
            facts(&home, &yuki())[0]["local"]["newer"].clone()
        };
        assert!(late("1.9.0").is_null() && late("1.2.3").is_null());
        assert_eq!(late("2.0.0")["version"], "2.0.0");
        let back =
            json!({"v": 1, "kind": "ponto.revert", "request": "0123456789abcdef", "id": "demo"});
        let (ok, said) = revert(&home, &yuki(), &back);
        assert!(ok, "{said}");
        let d = linked();
        assert_eq!(version(&d), ("1.2.3".into(), None));
        assert_eq!(
            (d.rule, d.groups),
            (Rule::ReadOnly, !first.groups),
            "the rules saved since the update"
        );
        let (ok, said) = update(&home, &yuki(), &update_to("2.0.0")).await;
        assert!(
            !ok && said.contains("it was moved some other way while this ran"),
            "{said}"
        );
        assert_eq!(version(&linked()), ("1.9.1".into(), None));
        assert!(
            !home.join("mcp-servers/yuki/demo.1").exists(),
            "what it installed is left"
        );
    }

    /// **A program that takes no key is connected with none** (Ponto step
    /// 10c2): its form puts {key} nowhere and names no host. Nothing is
    /// pasted, it's said to take no key and to reach nothing outside the
    /// machine, and its page has no key to replace. One whose form names
    /// {key} still needs one.
    #[tokio::test]
    async fn a_program_that_takes_no_key_is_connected_with_none() {
        let home = local_home("ponto-setup-keyless", |_| Ok(vec![tool("note", true)]));
        let mut form = local_form("1.2.3");
        form["form"]["hosts"] = json!([]);
        form["form"]["local"]["env"] = json!(["DEMO_FILE=notes.jsonl"]);
        let k = keep(&home, &yuki(), Secret::from(""), &form).await.unwrap();
        assert!(
            k.line.contains(
                "in a sandbox of its own that reaches nothing outside this machine. It takes no key."
            ),
            "{}",
            k.line
        );
        let c = ponto::load(&cfg(&home)).connections[0].clone();
        assert!(c.description.keyless() && c.description.hosts.is_empty());
        assert!(!c.secret.expose().is_empty(), "a key of the harness's own");
        assert_eq!(facts(&home, &yuki())[0]["local"]["keyless"], true);
        // **No key to revoke** (j2's F1 on #1499).
        let conv = vilago_core::ConvId("yuki-1to1".into());
        let u = unlink(&home, &conv, &yuki(), &json!({"id": "demo"}));
        assert!(u.ok && u.task.is_none(), "{}", u.said);
        // **One whose form names {key} still needs one pasted.**
        let said = keep(&home, &yuki(), Secret::from(""), &local_form("1.2.3"))
            .await
            .unwrap_err();
        assert!(said.contains("the key is empty"), "{said}");
    }

    /// **A local server drafted by its registry name** (Ponto step 10c3):
    /// its facts give that name, its hosts and its settings, the agent's
    /// word; it can't be linked as a draft; and connecting a server by its
    /// name from the program form, which it prefilled, forgets it.
    #[tokio::test]
    async fn a_local_servers_draft_is_done_once_its_server_is_connected() {
        let home = local_home("ponto-setup-local-draft", |_| Ok(vec![tool("note", true)]));
        let d: draft::Draft = serde_json::from_value(json!({"name": "Demo", "about": "Its notes.",
            "mcp_server": "io.github.example/demo", "settings": ["DEMO_FILE=notes.jsonl"]}))
        .unwrap();
        let p = drafted(&home, d);
        let f = draft_facts(&home, &yuki());
        assert_eq!(
            (
                f[0]["mcp_server"].as_str(),
                f[0]["settings"][0].as_str(),
                f[0]["refused"].is_null()
            ),
            (
                Some("io.github.example/demo"),
                Some("DEMO_FILE=notes.jsonl"),
                true
            ),
            "{f:?}"
        );
        let said = keep(&home, &yuki(), Secret::from(KEY), &json!({"draft": p.id}))
            .await
            .unwrap_err();
        assert!(said.contains("Demo is a local MCP server"), "{said}");
        let mut form = local_form("1.2.3");
        form["form"]["hosts"] = json!([]);
        form["form"]["local"]["env"] = json!(["DEMO_FILE=notes.jsonl"]);
        keep(&home, &yuki(), Secret::from(""), &form).await.unwrap();
        assert!(
            draft_facts(&home, &yuki()).is_empty(),
            "the draft by its name is done"
        );
    }

    /// **A bundle, one installed before 10b5 and a web API aren't updated
    /// here**, saying why.
    #[tokio::test]
    async fn what_isnt_installed_by_name_isnt_updated() {
        let home = local_home("ponto-setup-update-not", |_| Ok(vec![tool("note", true)]));
        paste(&home, local_form("1.2.3")).await.unwrap();
        ponto::redescribe(&cfg(&home), &Id::parse("demo").unwrap(), |d| {
            let mut d = d.clone();
            if let ponto::Kind::LocalMcp { program, .. } = &mut d.kind {
                *program = None;
            }
            Ok(d)
        })
        .unwrap();
        let tap = json!({"v": 1, "kind": "ponto.update", "request": "0123456789abcdef", "id": "demo",
            "version": "1.9.0"});
        let (ok, said) = update(&home, &yuki(), &tap).await;
        assert!(
            !ok && said.contains("by a name it can install again"),
            "{said}"
        );
        assert_eq!(facts(&home, &yuki())[0]["local"]["updates"], false);
        let mut gone = tap.clone();
        gone["id"] = json!("nope");
        assert!(update(&home, &yuki(), &gone)
            .await
            .1
            .contains("isn't connected"));
        gone["id"] = json!("No Id");
        assert!(update(&home, &yuki(), &gone)
            .await
            .1
            .contains("named no connection"));
    }

    /// **An npm package's MCP server by hand** (Ponto step 10b2): installed
    /// confined, then listed, and linked with its script and the Node that
    /// runs it, which the line says.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_npm_packages_mcp_server_by_hand_runs_on_its_node() {
        if vilago_sandbox::abi_version() < vilago_sandbox::ABI_RESOLVE_UNIX {
            return;
        }
        let home = home("ponto-setup-npm", false);
        let _way_out = crate::proxy::Fake::on(&home);
        std::fs::create_dir_all(vilago_tools::proxy_trust_dir(&home)).unwrap();
        let node = crate::mcp_local::fake_node(&home, "", false);
        crate::mcp_local::stand_ins(&home)
            .runtime
            .lock()
            .unwrap()
            .insert(home.clone(), node);
        crate::ponto_setup::stand_ins(&home)
            .mise
            .lock()
            .unwrap()
            .insert(home.clone(), PathBuf::from("/nonexistent/mise"));
        let f: crate::mcp_adopt::ListStandIn = |d| {
            let ponto::Kind::LocalMcp {
                command, runtime, ..
            } = &d.kind
            else {
                bail!("not a local server")
            };
            assert_eq!(command[0], "npm/node_modules/@x/demo-mcp/dist/index.js");
            assert_eq!(runtime.as_ref().map(|r| r.tool.as_str()), Some("node"));
            Ok(vec![tool("note", true)])
        };
        crate::mcp_adopt::stand_ins(&home)
            .list
            .lock()
            .unwrap()
            .insert(home.clone(), f);
        let sealed = json!({"form": {"name": "Demo", "about": "", "hosts": ["api.demo.example"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "local": {"tool": "npm:@x/demo-mcp", "version": "1.2.3",
                "command": ["demo-mcp"], "env": ["DEMO_TOKEN={key}"]}}});
        let k = paste(&home, sealed.clone()).await.unwrap();
        assert!(
            k.line.contains(
                "Its server runs on this machine, npm:@x/demo-mcp 1.2.3 on Node 0.0.0-test,"
            ),
            "{}",
            k.line
        );
        let linked = ponto::load(&cfg(&home)).connections[0].description.clone();
        let ponto::Kind::LocalMcp { runtime, .. } = &linked.kind else {
            panic!("{:?}", linked.kind)
        };
        assert_eq!(
            runtime,
            &Some(ponto::Runtime {
                tool: "node".into(),
                version: "0.0.0-test".into()
            })
        );
        // **A week's cooldown, unless its person said now** (10b4): said so
        // on the form, npm's `--before` isn't given.
        let log = |id: &str| {
            std::fs::read_to_string(
                crate::mcp_local::install_dir(&home, &yuki(), id).join("npm-fake.log"),
            )
            .unwrap()
        };
        assert!(log(&k.id).contains("--before "), "{}", log(&k.id));
        let mut now = sealed.clone();
        now["form"]["name"] = json!("Demo now");
        now["form"]["local"]["now"] = json!(true);
        let k = paste(&home, now).await.unwrap();
        assert!(!log(&k.id).contains("--before"), "{}", log(&k.id));
    }

    /// **A PyPI package's MCP server by hand** (Ponto step 10b3): installed
    /// confined, then listed, and linked with its console script and the
    /// Python that runs it, which the line says.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pypi_packages_mcp_server_by_hand_runs_on_its_python() {
        if vilago_sandbox::abi_version() < vilago_sandbox::ABI_RESOLVE_UNIX {
            return;
        }
        let home = home("ponto-setup-pypi", false);
        let _way_out = crate::proxy::Fake::on(&home);
        std::fs::create_dir_all(vilago_tools::proxy_trust_dir(&home)).unwrap();
        let rt = crate::mcp_local::fake_python(&home, "true", false);
        crate::mcp_local::stand_ins(&home)
            .runtime
            .lock()
            .unwrap()
            .insert(home.clone(), rt);
        crate::ponto_setup::stand_ins(&home)
            .mise
            .lock()
            .unwrap()
            .insert(home.clone(), PathBuf::from("/nonexistent/mise"));
        let f: crate::mcp_adopt::ListStandIn = |d| {
            let ponto::Kind::LocalMcp {
                command, runtime, ..
            } = &d.kind
            else {
                bail!("not a local server")
            };
            assert_eq!(command[0], "venv/bin/demo-mcp");
            assert_eq!(runtime.as_ref().map(|r| r.tool.as_str()), Some("python"));
            Ok(vec![tool("note", true)])
        };
        crate::mcp_adopt::stand_ins(&home)
            .list
            .lock()
            .unwrap()
            .insert(home.clone(), f);
        let sealed = json!({"form": {"name": "Demo", "about": "", "hosts": ["api.demo.example"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "local": {"tool": "pypi:demo-mcp", "version": "1.2.3",
                "command": ["demo-mcp"], "env": ["DEMO_TOKEN={key}"]}}});
        let k = paste(&home, sealed).await.unwrap();
        assert!(
            k.line.contains(
                "Its server runs on this machine, pypi:demo-mcp 1.2.3 on Python 0.0.0-test,"
            ),
            "{}",
            k.line
        );
    }

    /// **An MCPB bundle's MCP server by hand** (Ponto step 10b4b): fetched,
    /// checked by its hash and unpacked confined, then listed, and linked
    /// with the command and values its manifest gives, its key where the
    /// person put it, and the Node that runs it. The line names the bundle
    /// by its file, its host and its hash's start.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_mcpb_bundles_mcp_server_by_hand_runs_as_its_manifest_says() {
        if vilago_sandbox::abi_version() < vilago_sandbox::ABI_RESOLVE_UNIX {
            return;
        }
        let home = home("ponto-setup-mcpb", false);
        let _way_out = crate::proxy::Fake::on(&home);
        std::fs::create_dir_all(vilago_tools::proxy_trust_dir(&home)).unwrap();
        let node = crate::mcp_local::fake_node(&home, "", false);
        crate::mcp_local::stand_ins(&home)
            .runtime
            .lock()
            .unwrap()
            .insert(home.clone(), node);
        crate::ponto_setup::stand_ins(&home)
            .mise
            .lock()
            .unwrap()
            .insert(home.clone(), PathBuf::from("/nonexistent/mise"));
        let manifest = serde_json::to_vec(&json!({"manifest_version": "0.3",
            "server": {"type": "node", "mcp_config": {"command": "node",
                "args": ["${__dirname}/server/index.js"], "env": {"DEMO_TOKEN": "${user_config.token}"}}},
            "user_config": {"token": {"type": "string", "sensitive": true, "required": true}}}))
        .unwrap();
        let z = vilago_core::unzip::test_zip(&[
            ("manifest.json", 0o644, &manifest),
            ("server/index.js", 0o644, b"console.log(1)\n"),
        ]);
        let url = "https://github.com/o/demo/releases/download/v1/demo.mcpb";
        crate::mcp_local::stand_ins(&home)
            .fetch
            .lock()
            .unwrap()
            .insert(home.clone(), vec![(url.into(), 200, None, z.clone())]);
        let sha: String = {
            use sha2::{Digest as _, Sha256};
            Sha256::digest(&z)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        let f: crate::mcp_adopt::ListStandIn = |d| {
            let ponto::Kind::LocalMcp {
                command, runtime, ..
            } = &d.kind
            else {
                bail!("not a local server")
            };
            assert_eq!(command, &["mcpb/server/index.js"]);
            assert_eq!(runtime.as_ref().map(|r| r.tool.as_str()), Some("node"));
            Ok(vec![tool("note", true)])
        };
        crate::mcp_adopt::stand_ins(&home)
            .list
            .lock()
            .unwrap()
            .insert(home.clone(), f);
        let sealed = json!({"form": {"name": "Demo", "about": "", "hosts": ["api.demo.example"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "local": {"tool": format!("mcpb:{url}"), "version": sha,
                "command": [], "env": ["token={key}"]}}});
        let k = paste(&home, sealed).await.unwrap();
        assert!(
            k.line.contains(&format!(
                "Its server runs on this machine, the bundle demo.mcpb from github.com, SHA-256 {}… \
                 on Node 0.0.0-test,",
                &sha[..12]
            )),
            "{}",
            k.line
        );
        let linked = ponto::load(&cfg(&home)).connections[0].description.clone();
        let ponto::Kind::LocalMcp {
            command, env, tree, ..
        } = &linked.kind
        else {
            panic!("{:?}", linked.kind)
        };
        assert_eq!(command, &["mcpb/server/index.js"]);
        assert_eq!(
            env,
            &[("DEMO_TOKEN".to_string(), ponto::KEY_HERE.to_string())]
                .into_iter()
                .collect::<std::collections::BTreeMap<_, _>>()
        );
        assert_eq!(tree.as_ref().map(String::len), Some(64));
    }

    /// **Two setups of the same name at once get two ids** (j2's note on
    /// #1487): the second doesn't take the first's id while it's under
    /// way, so it never installs into the first's directory while the first
    /// is listed, nor saves over it. Both are kept, each with its program.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_setups_of_the_same_name_at_once_get_two_ids() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        static RELEASED: AtomicBool = AtomicBool::new(false);
        static TIMED_OUT: AtomicBool = AtomicBool::new(false);
        static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        let home = local_home("ponto-setup-local-twice", |d| {
            // **The first waits, being listed**, until the second is done.
            if CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while !RELEASED.load(Ordering::SeqCst) {
                    if std::time::Instant::now() >= until {
                        TIMED_OUT.store(true, Ordering::SeqCst);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            let ponto::Kind::LocalMcp { command, .. } = &d.kind else {
                bail!("not a local server")
            };
            let dir = crate::mcp_local::install_dir(HOME.get().unwrap(), &yuki(), d.id.as_str());
            assert!(
                dir.join(&command[0]).is_file(),
                "{}'s program went while it was listed",
                d.id
            );
            Ok(vec![tool("note", true)])
        });
        HOME.set(home.clone()).unwrap();
        let h = home.clone();
        let first = tokio::spawn(async move { paste(&h, local_form("1.2.3")).await });
        let started = std::time::Instant::now();
        while CALLS.load(Ordering::SeqCst) == 0 {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(20),
                "the first was never listed"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let second = paste(&home, local_form("1.2.3")).await;
        RELEASED.store(true, Ordering::SeqCst);
        // **The second ran while the first was listed** (j2's note on #1489),
        // not after the first gave up waiting.
        assert!(
            !TIMED_OUT.load(Ordering::SeqCst),
            "the second waited for the first's listing"
        );
        let first = first.await.unwrap();
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_eq!((first.id.as_str(), second.id.as_str()), ("demo", "demo-2"));
        let mut ids: Vec<String> = ponto::load(&cfg(&home))
            .connections
            .iter()
            .map(|c| c.description.id.to_string())
            .collect();
        ids.sort();
        assert_eq!(ids, ["demo", "demo-2"]);
        for id in ["demo", "demo-2"] {
            let dir = crate::mcp_local::install_dir(&home, &yuki(), id);
            assert!(
                dir.join("mise/installs/demo-mcp/1.2.3/bin/demo-mcp")
                    .is_file(),
                "{id}"
            );
        }
        let mine = cfg(&home);
        assert!(
            !UNDER_WAY.lock().unwrap().iter().any(|(c, _)| *c == mine),
            "an id is still held"
        );
    }

    /// **A setup for an id under way is refused** (j2's note on #1487): a
    /// catalog entry's, or a key replaced, until the first is done.
    #[tokio::test]
    async fn a_setup_for_an_id_under_way_is_refused_until_its_done() {
        let home = home("ponto-setup-under-way", true);
        let held = Held(cfg(&home), "github".into());
        UNDER_WAY
            .lock()
            .unwrap()
            .insert((held.0.clone(), held.1.clone()));
        let e = paste(&home, json!({"catalog": "github"}))
            .await
            .unwrap_err();
        assert_eq!(
            e,
            "GitHub is being set up already: try again once that's done"
        );
        assert!(ponto::load(&cfg(&home)).connections.is_empty());
        drop(held);
        paste(&home, json!({"catalog": "github"})).await.unwrap();
    }

    /// **A program's server keeps nothing it can't be checked by**: one
    /// mise didn't install as asked, or whose tools couldn't be listed,
    /// leaves nothing installed and nothing linked, and says why.
    #[tokio::test]
    async fn a_programs_mcp_server_that_cant_be_checked_keeps_nothing() {
        let home = local_home("ponto-setup-local-not", |_| Ok(vec![tool("note", true)]));
        let e = paste(&home, local_form("1")).await.unwrap_err();
        assert!(
            e.starts_with("Demo wasn't installed: mise took 1 to mean 1.9.0"),
            "{e}"
        );
        assert!(ponto::load(&cfg(&home)).connections.is_empty());
        assert!(!crate::mcp_local::install_dir(&home, &yuki(), "demo").exists());
        let refusing = local_home("ponto-setup-local-refused", |_| bail!("it answered 401"));
        let e = paste(&refusing, local_form("1.2.3")).await.unwrap_err();
        assert_eq!(e, "Demo didn't take the key: it answered 401");
        assert!(ponto::load(&cfg(&refusing)).connections.is_empty());
        assert!(!crate::mcp_local::install_dir(&refusing, &yuki(), "demo").exists());
    }

    /// **Setup shows a connection's latest calls** (step 8b).
    #[tokio::test]
    async fn setup_shows_a_connections_latest_calls() {
        let home = home("ponto-setup-calls", true);
        paste(&home, json!({"catalog": "github"})).await.unwrap();
        let l: vilago_proxy::LogLine = serde_json::from_value(json!({
            "turn": "setup.yuki.0123456789ab", "what": "request", "host": "api.github.com",
            "port": 443, "method": "GET", "path": "/user", "status": 200,
            "connections": ["github"],
        }))
        .unwrap();
        crate::ponto_calls::record(&home, &l);
        let shown = facts(&home, &yuki());
        assert_eq!(shown[0]["calls"][0]["path"], "/user");
        assert_eq!(shown[0]["calls"][0]["by"], "setup");
    }

    /// **Disconnect revokes at the service where it has an RFC 7009
    /// endpoint** (step 8c): the token POSTed in the form, never in the
    /// words; a 200 leaves no task, anything else a task to revoke by hand,
    /// saying why.
    #[tokio::test]
    async fn disconnect_revokes_at_an_rfc_7009_endpoint_else_by_hand() {
        fn took(req: &crate::proxy::Outgoing) -> std::result::Result<u16, String> {
            assert_eq!(req.method, reqwest::Method::POST);
            assert_eq!(req.url, "https://api.linear.app/oauth/revoke");
            assert_eq!(
                String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()),
                format!("token={KEY}&token_type_hint=access_token")
            );
            assert!(req.headers.contains(&(
                "content-type".into(),
                "application/x-www-form-urlencoded".into()
            )));
            Ok(200)
        }
        fn refused(_: &crate::proxy::Outgoing) -> std::result::Result<u16, String> {
            Ok(503)
        }
        for (f, revokes) in [
            (took as RevokeStandIn, true),
            (refused as RevokeStandIn, false),
        ] {
            let home = home(&format!("ponto-setup-revoke-{revokes}"), true);
            crate::ponto_setup::stand_ins(&home)
                .revoke
                .lock()
                .unwrap()
                .insert(home.clone(), f);
            let mut d = catalog::find("linear").unwrap().description;
            d.revoke = Some(ponto::Revoke::Endpoint(
                "https://api.linear.app/oauth/revoke".into(),
            ));
            d.check().unwrap();
            ponto::link(&cfg(&home), &d, &Secret::from(KEY), 1).unwrap();
            let conv = vilago_core::ConvId("yuki-1to1".into());
            let mut u = unlink(&home, &conv, &yuki(), &json!({"id": "linear"}));
            assert!(u.ok && u.task.is_none(), "{}", u.said);
            assert!(
                ponto::load(&cfg(&home)).connections.is_empty(),
                "forgotten first"
            );
            let (said, task) = revoked(&home, u.upstream.take().expect("sent upstream")).await;
            assert!(!said.contains(KEY), "{said}");
            if revokes {
                assert_eq!(said, "Disconnected, and its key is revoked at Linear.");
                assert!(task.is_none());
            } else {
                assert!(
                    said.contains("didn't revoke its key (it answered 503)"),
                    "{said}"
                );
                let row = vilago_core::Tasks::open(&home)
                    .unwrap()
                    .view(&vilago_core::Viewer::Person { human: &yuki() })
                    .unwrap()
                    .row(&task.expect("a task to revoke by hand"))
                    .cloned()
                    .unwrap();
                let shown = format!("{row:?}");
                assert!(shown.contains("it answered 503"), "{shown}");
                assert!(!shown.contains(KEY), "{shown}");
            }
        }
    }

    /// **No key is handed in** (#1947; Yuki, 23 Nov: agents never hold a
    /// key): an older card's `ponto.hand_in`, on or off, understood or not,
    /// for its own agent or not, is refused and writes nothing; and the
    /// facts carry no `handed` or `hands_in` for a card to draw a switch from.
    #[tokio::test]
    async fn an_older_cards_hand_in_is_refused_and_writes_nothing() {
        let home = home("ponto-setup-hand-in", true);
        let mut st = crate::state::State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki(), "j1", 1, "j1@x");
        crate::state::save_state(&home, &st).unwrap();
        paste(&home, json!({"catalog": "github"})).await.unwrap();
        for (agent, on, understood) in [
            ("j1", true, true),
            ("j1", true, false),
            ("j9", true, true),
            ("j1", false, false),
        ] {
            let (ok, said) = refuse_hand_in(
                &home,
                &yuki(),
                &json!({"id": "github", "agent": agent, "on": on, "understood": understood}),
            );
            assert!(
                !ok && said.contains("agents no longer hold a connection's key"),
                "{said}"
            );
        }
        let github = ponto::root(&cfg(&home)).join("github");
        assert!(!github.join("handed.json").exists(), "nothing was written");
        let row = &facts(&home, &yuki())[0];
        assert!(
            row.get("handed").is_none() && row.get("hands_in").is_none(),
            "{row}"
        );
    }

    /// **Which agents may use a connection, from its page** (`ponto.agents`,
    /// #1708): a list of the person's own agents is kept, and the facts say
    /// it; `null` takes it away again, every agent. Refused for an agent
    /// that isn't theirs, and for a connection that isn't theirs: Sam's,
    /// from Yuki's card, is never changed.
    #[tokio::test]
    async fn a_connections_agents_are_chosen_by_its_own_person_alone() {
        let home = home("ponto-setup-agents", true);
        let mut st = crate::state::State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_instance(&yuki(), "j1", 1, "j1@x");
        st.registry.add_instance(&yuki(), "j2", 2, "j2@x");
        st.registry.add_human("sam", "Sam", "sam@x");
        crate::state::save_state(&home, &st).unwrap();
        paste(&home, json!({"catalog": "github"})).await.unwrap();
        let sam = HumanId("sam".into());
        keep(
            &home,
            &sam,
            Secret::from(KEY),
            &json!({"catalog": "linear"}),
        )
        .await
        .unwrap();
        let tap = |id: &str, agents: serde_json::Value| json!({"id": id, "agents": agents});
        assert_eq!(
            facts(&home, &yuki())[0]["agents"],
            json!(null),
            "every agent"
        );
        assert_eq!(
            agents(&home, &yuki(), &tap("github", json!(["j1"]))),
            (true, String::new())
        );
        assert_eq!(facts(&home, &yuki())[0]["agents"], json!(["j1"]));
        let (ok, said) = agents(&home, &yuki(), &tap("github", json!(["j9"])));
        assert!(
            !ok && said.contains("isn't one of your own agents"),
            "{said}"
        );
        let (ok, said) = agents(&home, &yuki(), &tap("linear", json!(["j1"])));
        assert!(!ok && said.contains("isn't connected"), "{said}");
        assert_eq!(
            ponto::agents_of(&config_dir(&home, &sam), &Id::parse("linear").unwrap()),
            None,
            "Sam's is never changed"
        );
        assert_eq!(
            agents(&home, &yuki(), &tap("github", json!(null))),
            (true, String::new())
        );
        assert_eq!(facts(&home, &yuki())[0]["agents"], json!(null));
    }

    /// What [`an_app_signed_in_connections_revoke_names_it_and_kills_its_grant`]'s
    /// stand-ins were sent, in order.
    static REVOKES_SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    /// **A connection signed in through an app** (8c follow-up): its refresh
    /// token is revoked first, then its key, each naming the app's client
    /// id; a 200 for each is revoked. One refused leaves the task, saying
    /// which, and never either token.
    #[tokio::test]
    async fn an_app_signed_in_connections_revoke_names_it_and_kills_its_grant() {
        const REFRESH: &str = "rt-do-not-print-me-0123456789";
        fn seen(req: &crate::proxy::Outgoing) -> String {
            let body =
                String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).into_owned();
            REVOKES_SEEN.lock().unwrap().push(body.clone());
            body
        }
        fn took(req: &crate::proxy::Outgoing) -> std::result::Result<u16, String> {
            seen(req);
            Ok(200)
        }
        fn refused(req: &crate::proxy::Outgoing) -> std::result::Result<u16, String> {
            Ok(if seen(req).contains("hint=refresh_token") {
                400
            } else {
                200
            })
        }
        for (f, revokes) in [
            (took as RevokeStandIn, true),
            (refused as RevokeStandIn, false),
        ] {
            let home = home(&format!("ponto-setup-revoke-grant-{revokes}"), true);
            crate::ponto_setup::stand_ins(&home)
                .revoke
                .lock()
                .unwrap()
                .insert(home.clone(), f);
            let mut d = catalog::find("linear").unwrap().description;
            d.engine = ponto::Engine::CodeWithPkce;
            d.revoke = Some(ponto::Revoke::Endpoint(
                "https://api.linear.app/oauth/revoke".into(),
            ));
            let g = ponto::grant::Grant {
                refresh_token: Secret::from(REFRESH),
                token_endpoint: "https://api.linear.app/oauth/token".into(),
                client_id: "vilago-test-client".into(),
                scopes: vec![],
                expires_at: Some(9_999_999_999),
                refreshed_at: 1,
                dead: None,
                resource: None,
            };
            ponto::grant::link(&cfg(&home), &d, &g, &Secret::from(KEY), 1).unwrap();
            REVOKES_SEEN.lock().unwrap().clear();
            let conv = vilago_core::ConvId("yuki-1to1".into());
            let mut u = unlink(&home, &conv, &yuki(), &json!({"id": "linear"}));
            assert!(u.ok, "{}", u.said);
            let (said, task) = revoked(&home, u.upstream.take().expect("sent upstream")).await;
            assert_eq!(
                *REVOKES_SEEN.lock().unwrap(),
                [
                    format!("token={REFRESH}&token_type_hint=refresh_token&client_id=vilago-test-client"),
                    format!("token={KEY}&token_type_hint=access_token&client_id=vilago-test-client"),
                ],
                "the refresh token first, each naming its client"
            );
            assert!(!said.contains(KEY) && !said.contains(REFRESH), "{said}");
            if revokes {
                assert_eq!(said, "Disconnected, and its key is revoked at Linear.");
                assert!(task.is_none());
            } else {
                assert!(
                    said.contains("didn't revoke its key (its refresh token: it answered 400)"),
                    "{said}"
                );
                let row = vilago_core::Tasks::open(&home)
                    .unwrap()
                    .view(&vilago_core::Viewer::Person { human: &yuki() })
                    .unwrap()
                    .row(&task.expect("a task to revoke by hand"))
                    .cloned()
                    .unwrap();
                let shown = format!("{row:?}");
                assert!(
                    shown.contains("its refresh token: it answered 400"),
                    "{shown}"
                );
                assert!(!shown.contains(KEY) && !shown.contains(REFRESH), "{shown}");
            }
        }
    }

    /// **Disconnect revokes the tokens a refresh under way left** (j2's N1
    /// on #1416): what it revokes is read under the connection's lock, so a
    /// refresh holding it finishes and writes first, and its new key and
    /// refresh token are what's revoked, not the pair it rotated away.
    #[test]
    fn disconnect_revokes_what_a_refresh_under_way_wrote() {
        let home = home("ponto-setup-unlink-race", true);
        let mut d = catalog::find("linear").unwrap().description;
        d.engine = ponto::Engine::CodeWithPkce;
        d.revoke = Some(ponto::Revoke::Endpoint(
            "https://api.linear.app/oauth/revoke".into(),
        ));
        let g = ponto::grant::Grant {
            refresh_token: Secret::from("rt-old-0123456789"),
            token_endpoint: "https://api.linear.app/oauth/token".into(),
            client_id: "vilago-test-client".into(),
            scopes: vec![],
            expires_at: Some(9_999_999_999),
            refreshed_at: 1,
            dead: None,
            resource: None,
        };
        ponto::grant::link(&cfg(&home), &d, &g, &Secret::from(KEY), 1).unwrap();
        // **A refresh, mid-exchange**: it holds the grant.
        let held = ponto::grant::hold(&cfg(&home), &d.id)
            .unwrap()
            .expect("a grant");
        let h = home.clone();
        let disconnect = std::thread::spawn(move || {
            let conv = vilago_core::ConvId("yuki-1to1".into());
            unlink(&h, &conv, &yuki(), &json!({"id": "linear"}))
        });
        // Disconnect has read what it could, and waits for the lock.
        std::thread::sleep(std::time::Duration::from_millis(300));
        held.keep(
            ponto::grant::Fresh {
                access_token: Secret::from("at-new-0123456789"),
                refresh_token: Some(Secret::from("rt-new-0123456789")),
                expires_in: Some(3_600),
                scopes: None,
            },
            2,
        )
        .unwrap();
        let u = disconnect.join().unwrap();
        assert!(u.ok, "{}", u.said);
        let up = u.upstream.expect("sent upstream");
        assert_eq!(up.secret.expose(), "at-new-0123456789", "the new key");
        let (client, refresh) = up.grant.expect("its grant");
        assert_eq!(
            (client.as_str(), refresh.expose()),
            ("vilago-test-client", "rt-new-0123456789"),
            "the new refresh token"
        );
        assert!(ponto::load(&cfg(&home)).connections.is_empty());
    }

    /// **Ruled by its host, a revoke still goes** (j2 on t3844): with the
    /// connection's key on it or without, its endpoint's POST is a read on
    /// Setup's grant for it, and nothing else on the host is.
    #[test]
    fn ruled_by_its_host_a_revoke_still_goes() {
        let d = catalog::find("linear").unwrap().description;
        let url = "https://api.linear.app/oauth/revoke";
        let g = crate::proxy::own_grant(&yuki(), &d, &Secret::from(KEY), &revoke_through(url));
        let e = &g.entries[0];
        assert_eq!(e.rule, vilago_proxy::Rule::ReadOnly);
        assert!(
            vilago_proxy::reads(e, "POST", "/oauth/revoke", None),
            "with its key"
        );
        assert!(
            vilago_proxy::passes_keyless(&g, "api.linear.app", "POST", "/oauth/revoke"),
            "without it"
        );
        assert!(!vilago_proxy::passes_keyless(
            &g,
            "api.linear.app",
            "POST",
            "/oauth/token"
        ));
    }

    /// **A revoke goes through the way out, never round it** (j2's F1 on
    /// #1402): on a grant of Setup's own, holding the connection alone,
    /// read-only but for the endpoint's POST, revoked after. With no way out
    /// nothing is sent, and the person revokes it by hand.
    #[tokio::test]
    async fn a_revoke_goes_through_the_way_out_never_round_it() {
        for running in [false, true] {
            let home = home(&format!("ponto-setup-revoke-way-out-{running}"), true);
            let mut proxy = running.then(|| crate::proxy::Fake::on(&home));
            let mut d = catalog::find("linear").unwrap().description;
            d.revoke = Some(ponto::Revoke::Endpoint(
                "https://api.linear.app/oauth/revoke?x=1".into(),
            ));
            d.check().unwrap();
            ponto::link(&cfg(&home), &d, &Secret::from(KEY), 1).unwrap();
            let conv = vilago_core::ConvId("yuki-1to1".into());
            let mut u = unlink(&home, &conv, &yuki(), &json!({"id": "linear"}));
            let (said, task) = revoked(&home, u.upstream.take().expect("sent upstream")).await;
            assert!(task.is_some(), "{said}");
            assert!(!said.contains(KEY), "{said}");
            let Some(proxy) = proxy.as_mut() else {
                assert!(said.contains("the way out isn't running"), "{said}");
                continue;
            };
            // Nothing listens at the fake's address: it fails, after the grant.
            let (grants, revoked) = proxy.sent();
            let [g] = grants.as_slice() else {
                panic!("one grant: {}", grants.len())
            };
            assert!(g.turn.starts_with("setup.yuki."), "{}", g.turn);
            let [e] = g.entries.as_slice() else {
                panic!("the connection alone: {}", g.entries.len())
            };
            assert_eq!(
                (e.connection.as_str(), e.rule),
                ("linear", vilago_proxy::Rule::ReadOnly)
            );
            assert!(
                e.reads.contains(&"POST /oauth/revoke".to_string()),
                "{:?}",
                e.reads
            );
            assert_eq!(e.secret.expose(), KEY);
            assert_eq!(revoked, std::slice::from_ref(&g.turn));
        }
    }

    fn tap(id: &str, rule: &str, groups: bool) -> serde_json::Value {
        json!({"v": 1, "kind": "ponto.rules", "request": "0123456789abcdef", "id": id,
            "rule": rule, "groups": groups})
    }

    #[tokio::test]
    async fn change_rules_keeps_the_key_and_takes_either_rule_for_any() {
        let home = home("ponto-setup-rules", true);
        paste(&home, json!({"catalog": "github"})).await.unwrap();
        assert_eq!(
            rules(&home, &yuki(), &tap("github", "read_only", true)),
            (true, String::new())
        );
        let c = ponto::load(&cfg(&home)).connections.remove(0);
        assert_eq!(
            (c.description.rule, c.description.groups),
            (Rule::ReadOnly, true)
        );
        assert_eq!(c.secret.expose(), KEY);

        let (ok, said) = rules(&home, &yuki(), &tap("linear", "read_only", false));
        assert!(!ok && said.contains("isn't connected"), "{said}");
        // **"Freely" for any** (#2039, D1): GitHub's, Linear's.
        assert_eq!(
            rules(&home, &yuki(), &tap("github", "read_and_change", true)),
            (true, String::new())
        );
        assert_eq!(
            rules(&home, &yuki(), &tap("github", "read_only", true)),
            (true, String::new())
        );
        paste(&home, json!({"catalog": "linear"})).await.unwrap();
        assert_eq!(
            rules(&home, &yuki(), &tap("linear", "read_and_change", false)),
            (true, String::new())
        );
        // **An old Board's "ask before changes"** reads as freely.
        assert_eq!(
            rules(&home, &yuki(), &tap("linear", "ask_before_changes", false)),
            (true, String::new())
        );
        let l = ponto::load(&cfg(&home))
            .connections
            .into_iter()
            .find(|c| c.description.id.as_str() == "linear")
            .unwrap();
        assert_eq!(l.description.rule, Rule::ReadAndChange);
        let (ok, said) = rules(&home, &yuki(), &tap("github", "anything", false));
        assert!(!ok && said.contains("can't read"), "{said}");
        let mut no_switch = tap("github", "read_only", false);
        no_switch["groups"] = json!(null);
        assert!(!rules(&home, &yuki(), &no_switch).0);
        let c = ponto::load(&cfg(&home)).connections.remove(0);
        assert_eq!(
            (c.description.rule, c.description.groups),
            (Rule::ReadOnly, true)
        );
    }

    /// **A connection's rules, changed from the seat card** (#1701, j2 on
    /// #1776): the tap through [`on_seat_updates`], as `card_taps` hands it
    /// on, to the connection in the tapping home.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_rules_tap_on_the_seat_card_changes_the_connection_in_its_home() {
        let i = crate::hermetic::Install::new("ponto-setup-tap", &[("yuki", &["a1"])]).await;
        // A provider, for the cards refreshed after the change.
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let seat = i.agent("a1").0.key();
        let f: StandIn = |d, _| {
            Ok(d.test
                .as_ref()
                .and_then(|t| t.name_at.as_ref())
                .map(|_| "yuki".into()))
        };
        stand_ins(&i.home)
            .check
            .lock()
            .unwrap()
            .insert(i.home.clone(), f);
        keep(
            &i.home,
            &seat.human,
            Secret::from(KEY),
            &json!({"catalog": "github"}),
        )
        .await
        .unwrap();
        let cfg = config_dir(&i.home, &seat.human);
        let rules_of = || {
            let c = ponto::load(&cfg).connections.remove(0);
            (c.description.rule, c.description.groups)
        };
        assert_ne!(rules_of(), (Rule::ReadOnly, true));
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &seat, &[])
            .await
            .unwrap();
        i.deliver().await;
        let slug = crate::board::card_conv(
            &i.st.registry,
            &crate::rooms::seat_of(&i.st.registry, &seat).unwrap(),
        )
        .slug();
        let c = crate::board::cards(&i.home).load().by_conv[&slug].clone();

        let items = vec![json!({"payload": tap("github", "read_only", true)})];
        on_seat_updates(&i.home, &i.accounts, &i.st, c.account, c.msg, &seat, &items)
            .await
            .unwrap();
        assert_eq!(rules_of(), (Rule::ReadOnly, true));
        assert_eq!(
            ponto::load(&cfg).connections[0].secret.expose(),
            KEY,
            "the key kept"
        );
    }

    /// **A pasted link on the seat card starts Setup's job, and Cancel clears
    /// it** (#1808; j2 on #1822): `ponto.connect` and `ponto.connect_cancel`
    /// through [`on_seat_updates`], as `card_taps` hands them on, which the
    /// board's kinds table has to pass to this handler. A link that isn't one
    /// starts nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pasted_link_on_the_seat_card_starts_the_job_and_cancel_clears_it() {
        let i = crate::hermetic::Install::new("ponto-setup-connect", &[("yuki", &["a1"])]).await;
        std::fs::write(
            i.home.join("config.toml"),
            "[providers.local]\nkind = \"openai-compatible\"\n\
             base_url = \"http://127.0.0.1:9/v1\"\napi_key = \"k\"\nmodel = \"m\"\n",
        )
        .unwrap();
        let seat = i.agent("a1").0.key();
        crate::board::refresh_seat_card(&i.home, &i.accounts, &i.st.registry, &seat, &[])
            .await
            .unwrap();
        i.deliver().await;
        let slug = crate::board::card_conv(
            &i.st.registry,
            &crate::rooms::seat_of(&i.st.registry, &seat).unwrap(),
        )
        .slug();
        let c = crate::board::cards(&i.home).load().by_conv[&slug].clone();
        let send = |p: serde_json::Value| {
            let items = vec![json!({ "payload": p })];
            let (home, accounts, st, seat) = (
                i.home.clone(),
                i.accounts.clone(),
                i.st.clone(),
                seat.clone(),
            );
            async move {
                on_seat_updates(&home, &accounts, &st, c.account, c.msg, &seat, &items)
                    .await
                    .unwrap();
            }
        };
        let connect = |link: &str| json!({"v": 1, "kind": "ponto.connect", "request": "0123456789abcdef", "link": link});
        send(connect("http://vexa.ai/")).await;
        assert!(
            crate::ponto_connect::facts(&i.home, &seat.human).is_empty(),
            "not https"
        );
        send(connect("https://vexa.ai/")).await;
        let jobs = crate::ponto_connect::facts(&i.home, &seat.human);
        assert_eq!(jobs.len(), 1, "a job started");
        assert_eq!(jobs[0]["link"], "https://vexa.ai/");
        let id = jobs[0]["id"].as_str().unwrap().to_string();
        assert!(crate::ponto_connect::is_id(&id), "{id}");
        let cancel = |id: &str| json!({"v": 1, "kind": "ponto.connect_cancel", "request": "0123456789abcdef", "id": id});
        send(cancel("github")).await;
        assert_eq!(
            crate::ponto_connect::facts(&i.home, &seat.human).len(),
            1,
            "not a job's id"
        );
        send(cancel(&id)).await;
        assert!(
            crate::ponto_connect::facts(&i.home, &seat.human).is_empty(),
            "cleared"
        );
        // **A search** (#1829): none with a link too, nor with no search
        // connection for everyone; with one, a job for what was typed.
        let search = |text: &str| json!({"v": 1, "kind": "ponto.connect", "request": "0123456789abcdef", "search": text});
        send(search("vexa")).await;
        assert!(
            crate::ponto_connect::facts(&i.home, &seat.human).is_empty(),
            "no search connection"
        );
        shared_brave(&i.home);
        let mut both = search("vexa");
        both["link"] = json!("https://vexa.ai/");
        send(both).await;
        assert!(
            crate::ponto_connect::facts(&i.home, &seat.human).is_empty(),
            "a search with a link, though there's a search connection"
        );
        send(search("vexa")).await;
        let jobs = crate::ponto_connect::facts(&i.home, &seat.human);
        assert_eq!(jobs.len(), 1, "a search job");
        assert_eq!(
            json!([jobs[0]["query"], jobs[0]["link"]]),
            json!(["vexa", null])
        );
    }

    /// **Each service's category, and Setup's in order** (#1829): every
    /// entry's and listed server's is one of `ponto_categories`.
    #[test]
    fn the_facts_give_each_service_its_category() {
        let home = home("ponto-setup-categories", true);
        let cats = category_facts();
        assert_eq!(cats.len(), 8);
        assert_eq!(cats[0], json!({"id": "work_docs", "name": "Work & docs"}));
        let ids: Vec<&serde_json::Value> = cats.iter().map(|c| &c["id"]).collect();
        let entries = catalog_facts(&home, &yuki());
        let local = local_catalog_facts(&home, &yuki());
        for e in entries.iter().chain(&local) {
            assert!(ids.contains(&&e["category"]), "{}", e["id"]);
        }
        let of = |all: &[serde_json::Value], id: &str| {
            all.iter().find(|e| e["id"] == id).unwrap()["category"].clone()
        };
        assert_eq!(of(&entries, "stripe"), "money");
        assert_eq!(of(&entries, "calendly"), "meetings_notes");
        assert_eq!(of(&local, "brave-search"), "ai_services");
    }

    /// **Saving rules writes the description alone** (j2 on #1373): never
    /// the key it read, which a refresh may have replaced since, and never
    /// the grant beside it. Shown with the key unwritable.
    #[tokio::test]
    async fn change_rules_never_writes_the_key_or_the_grant() {
        let home = home("ponto-setup-rules-key", true);
        paste(&home, json!({"catalog": "github"})).await.unwrap();
        let mut d = ponto::load(&cfg(&home)).connections.remove(0).description;
        d.engine = ponto::Engine::DeviceGrant;
        let g = ponto::grant::Grant {
            refresh_token: Secret::from("rt-0123456789"),
            token_endpoint: "https://github.com/login/oauth/access_token".into(),
            client_id: "Iv1.0123456789abcdef".into(),
            scopes: vec![],
            expires_at: Some(9_999_999_999),
            refreshed_at: 1,
            dead: None,
            resource: None,
        };
        ponto::grant::link(&cfg(&home), &d, &g, &Secret::from("ghu_refreshed"), 2).unwrap();
        let dir = ponto::root(&cfg(&home)).join("github");
        let sidecar = vilago_core::atomic::lock_path_for(&dir.join("secret"));
        let _ = std::fs::remove_file(&sidecar);
        std::fs::create_dir(&sidecar).unwrap();
        let said = rules(&home, &yuki(), &tap("github", "read_only", true));
        std::fs::remove_dir(&sidecar).unwrap();
        assert_eq!(said, (true, String::new()));
        let c = ponto::load(&cfg(&home)).connections.remove(0);
        assert_eq!(
            (c.description.rule, c.description.groups),
            (Rule::ReadOnly, true)
        );
        assert_eq!(c.secret.expose(), "ghu_refreshed");
        let h = ponto::grant::hold(&cfg(&home), &c.description.id)
            .unwrap()
            .expect("the grant stays");
        assert_eq!(h.grant().refresh_token.expose(), "rt-0123456789");
    }

    #[tokio::test]
    async fn disconnect_forgets_the_key_and_leaves_a_task_to_revoke_it() {
        let home = home("ponto-setup-unlink", true);
        paste(&home, json!({"catalog": "linear"})).await.unwrap();
        crate::mcp_adopt::a_yes_for(&home, &yuki(), "linear");
        let conv = vilago_core::ConvId("yuki-1to1".into());
        let u = unlink(&home, &conv, &yuki(), &json!({"id": "linear"}));
        assert!(u.ok, "{}", u.said);
        assert!(ponto::load(&cfg(&home)).connections.is_empty());
        assert_eq!(
            crate::mcp_adopt::yeses_of(&home, &yuki(), "linear"),
            0,
            "its MCP calls' yeses go with it (step 9b2)"
        );
        let task = u.task.expect("a revoke task");
        let tasks = vilago_core::Tasks::open(&home).unwrap();
        let row = tasks
            .view(&vilago_core::Viewer::Person { human: &yuki() })
            .unwrap()
            .row(&task)
            .cloned()
            .unwrap();
        let shown = format!("{row:?}");
        assert!(
            shown.contains("Revoke the key you made for Linear"),
            "{shown}"
        );
        assert!(
            shown.contains("https://linear.app/settings/account/security"),
            "{shown}"
        );

        let again = unlink(&home, &conv, &yuki(), &json!({"id": "linear"}));
        assert!(!again.ok && again.task.is_none());
    }

    #[tokio::test]
    async fn the_facts_show_each_row_and_the_catalog_and_never_a_key() {
        let home = home("ponto-setup-facts", true);
        assert!(facts(&home, &yuki()).is_empty());
        paste(
            &home,
            json!({"catalog": "home-assistant",
            "private_host": "http://homeassistant.local:8123"}),
        )
        .await
        .unwrap();
        let rows = facts(&home, &yuki());
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(r["kind"], "ponto");
        assert_eq!(r["id"], "home-assistant");
        assert_eq!(r["private_host"], "http://homeassistant.local:8123");
        assert_eq!(r["rule"], "read_and_change");
        assert_eq!(r["placeholder"], "vilago-secret:home-assistant");
        assert_eq!(r["hosts_on_replace"], json!([]), "linked with today's");
        assert_eq!(
            r["signed_in_as"],
            json!(null),
            "Home Assistant's test names nobody"
        );
        let list = catalog_facts(&home, &yuki());
        assert_eq!(list.len(), catalog::entries().len());
        let ha = list.iter().find(|e| e["id"] == "home-assistant").unwrap();
        assert_eq!(
            (ha["linked"].clone(), ha["asks_private_host"].clone()),
            (json!(true), json!(true))
        );
        assert!(list
            .iter()
            .filter(|e| e["id"] != "home-assistant")
            .all(|e| e["linked"] == false));
        // **Where Setup lists each** (t4389): with the developer tools or
        // the everyday services, and on another entry's row.
        let r2 = list.iter().find(|e| e["id"] == "cloudflare-r2").unwrap();
        assert_eq!(
            (r2["developer"].clone(), r2["row_of"].clone()),
            (json!(true), json!("cloudflare"))
        );
        assert_eq!(
            (ha["developer"].clone(), ha["row_of"].clone()),
            (json!(false), json!(null))
        );
        let all = format!("{rows:?}{list:?}");
        assert!(!all.contains(KEY), "{all}");
    }

    /// **The wire format's `ponto.rules`, `ponto.unlink` and `ponto.result`**
    /// (`docs/handoff-wire-format.md`): what a card sends is what
    /// `seat_updates` and `rules` take, and what `result_json` writes is the
    /// doc's answer.
    #[test]
    fn the_rules_and_disconnect_are_the_wire_formats() {
        let doc = include_str!("../../../docs/handoff-wire-format.md");
        let ex = |name: &str| -> serde_json::Value {
            let at = format!("```json example={name}\n");
            let body = doc.split(at.as_str()).nth(1).unwrap();
            serde_json::from_str(body.split("```").next().unwrap()).unwrap()
        };
        for name in [
            "ponto_rules",
            "ponto_unlink",
            "ponto_forget_always",
            "ponto_approve_tools",
            "ponto_dismiss",
        ] {
            let p = ex(name);
            let request = p["request"].as_str().unwrap();
            assert_eq!(p["v"], 1, "{name}");
            assert!(
                request.len() == 16 && request.bytes().all(|b| b.is_ascii_hexdigit()),
                "{name}"
            );
            assert!(Id::parse(p["id"].as_str().unwrap()).is_ok(), "{name}");
        }
        assert_eq!(
            result_json("0123456789abcdef", "linear", true, ""),
            ex("ponto_result")
        );
        assert!(
            draft::is_id(ex("ponto_dismiss")["id"].as_str().unwrap()),
            "Dismiss names a draft"
        );

        // The doc's rules, on a Linear Yuki has connected.
        let home = vilago_core::test_support::scratch("ponto-setup-wire");
        let linear = catalog::find("linear")
            .unwrap()
            .describe(&catalog::Choices::default())
            .unwrap();
        ponto::link(
            &cfg(&home),
            &linear,
            &Secret::from("lin_api_0123456789abcdef"),
            1,
        )
        .unwrap();
        assert_eq!(
            rules(&home, &yuki(), &ex("ponto_rules")),
            (true, String::new())
        );
        let d = &ponto::load(&cfg(&home)).connections[0].description;
        assert_eq!((d.rule, d.groups), (Rule::ReadOnly, true));

        // **The doc's MCP form** (step 9c) makes an MCP server's description.
        let sealed: Sealed =
            serde_json::from_value(ex("ponto_mcp_plaintext")["ponto"].clone()).unwrap();
        let d = describe(&cfg(&home), sealed, true, &[]).unwrap();
        assert_eq!(
            d.kind,
            ponto::Kind::RemoteMcp {
                url: "https://api.githubcopilot.com/mcp/".into()
            }
        );

        // **A program that takes no key** (step 10c2): no host, and {key}
        // nowhere.
        let keyless = ex("ponto_keyless_plaintext");
        assert_eq!(keyless["secret"], "");
        let sealed: Sealed = serde_json::from_value(keyless["ponto"].clone()).unwrap();
        let d = describe(&cfg(&home), sealed, true, &[]).unwrap();
        assert!(d.keyless() && d.hosts.is_empty());

        // **And its program's form** (step 10a3) a local one's, to install.
        let sealed: Sealed =
            serde_json::from_value(ex("ponto_local_plaintext")["ponto"].clone()).unwrap();
        let d = describe(&cfg(&home), sealed, true, &[]).unwrap();
        let ponto::Kind::LocalMcp {
            command, binary, ..
        } = &d.kind
        else {
            panic!("{:?}", d.kind)
        };
        assert_eq!(command, &["github-mcp-server", "stdio"]);
        assert_eq!(
            binary,
            &Some(ponto::Binary {
                tool: "github:github/github-mcp-server".into(),
                version: "0.20.1".into()
            })
        );
    }

    /// **Setup's check, live** (on home by hand, with `--ignored`): the
    /// catalog's GitHub entry checked through the confined proxy against
    /// api.github.com. A made-up key is refused in the harness's words;
    /// with `VILAGO_LIVE_GITHUB_TOKEN`, a real one signs in as its login.
    /// Nothing is linked, and no key is printed.
    #[tokio::test]
    #[ignore]
    async fn live_setups_check_of_github() {
        assert!(
            crate::fake_cli::confinable(),
            "the proxy confines itself, and this kernel can't"
        );
        let home = vilago_core::test_support::scratch("ponto-setup-live");
        crate::proxy::start_with(&home, || {
            // This binary as the confined proxy: `proxy::tests::proxy_child`.
            let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
            cmd.args([
                "--exact",
                "proxy::tests::proxy_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("VILAGO_PROXY_TEST_CHILD", "1");
            Ok(cmd)
        })
        .await
        .unwrap();
        let d = ponto::catalog::find("github")
            .unwrap()
            .describe(&ponto::catalog::Choices::default())
            .unwrap();
        let madeup = Secret::from("ghp_madeup000000000000000000000000000000");
        let refused = format!(
            "{:#}",
            check(&home, &yuki(), &d, &madeup).await.unwrap_err()
        );
        println!("a made-up key: {refused}");
        assert!(refused.contains("answered 401"), "{refused}");
        match std::env::var("VILAGO_LIVE_GITHUB_TOKEN") {
            Ok(token) => {
                let real = Secret::from(token.trim());
                let who = check(&home, &yuki(), &d, &real)
                    .await
                    .expect("a real key checks");
                println!("a real key: signed in as {who:?}");
                assert!(who.is_some_and(|w| !w.is_empty()));
            }
            Err(_) => println!("VILAGO_LIVE_GITHUB_TOKEN isn't set: no real key was tried"),
        }
        assert!(
            ponto::load(&cfg(&home)).connections.is_empty(),
            "a check links nothing"
        );
    }

    /// **A program's MCP server, live** (Ponto step 10a3; on home by hand,
    /// with `--ignored`, mise on the `PATH` and the network): GitHub's MCP
    /// server installed by Setup from its release, at
    /// `VILAGO_LIVE_MCP_VERSION` or 2.1.0, in its own directory with mise's
    /// own, then started confined behind the way out with its tools listed
    /// as the check. Its key is `VILAGO_LIVE_GITHUB_TOKEN`, or a made-up
    /// one where listing needs none. Disconnect removes what was installed.
    /// Nothing of the key, or of what the server answers, is printed.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_setups_program_mcp_server_of_github() {
        assert!(
            crate::fake_cli::confinable(),
            "the proxy confines itself, and this kernel can't"
        );
        let home = vilago_core::test_support::scratch("ponto-setup-live-local");
        crate::proxy::start_with(&home, || {
            // This binary as the confined proxy: `proxy::tests::proxy_child`.
            let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
            cmd.args([
                "--exact",
                "proxy::tests::proxy_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("VILAGO_PROXY_TEST_CHILD", "1");
            Ok(cmd)
        })
        .await
        .unwrap();
        let version = std::env::var("VILAGO_LIVE_MCP_VERSION").unwrap_or_else(|_| "2.1.0".into());
        let key = std::env::var("VILAGO_LIVE_GITHUB_TOKEN")
            .unwrap_or_else(|_| "ghp_madeup000000000000000000000000000000".into());
        let sealed = json!({"form": {"name": "GitHub's MCP server", "about": "Issues and code.",
            "hosts": ["api.github.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "local": {"tool": "github:github/github-mcp-server", "version": version,
                "command": ["github-mcp-server", "stdio"],
                "env": ["GITHUB_PERSONAL_ACCESS_TOKEN={key}"]}}});
        let started = std::time::Instant::now();
        let k = keep(&home, &yuki(), Secret::from(key.trim()), &sealed)
            .await
            .expect("installed and listed");
        println!("in {:?}: {}", started.elapsed(), k.line);
        let listed = crate::mcp_adopt::kept(&home, &yuki(), &k.id).expect("its first list");
        assert!(listed.tools.len() > 5, "{} tools", listed.tools.len());
        let d = ponto::load(&cfg(&home)).connections[0].description.clone();
        let ponto::Kind::LocalMcp { command, .. } = &d.kind else {
            panic!("{:?}", d.kind)
        };
        println!("its program: {}", command[0]);
        let dir = crate::mcp_local::install_dir(&home, &yuki(), &k.id);
        assert!(dir.join(&command[0]).is_file());
        for s in vilago_core::mise::Own::SCRATCH {
            assert!(!dir.join(s).exists(), "{s} is left");
        }
        let conv = vilago_core::ConvId("yuki-1to1".into());
        assert!(unlink(&home, &conv, &yuki(), &json!({"id": k.id})).ok);
        assert!(!dir.exists(), "what was installed for it is left");
    }

    /// **An npm package's MCP server, live** (Ponto step 10b2; on home by
    /// hand, with `--ignored`, mise on the `PATH` and the network): the
    /// reference memory server, `@modelcontextprotocol/server-memory` at
    /// `VILAGO_LIVE_NPM_VERSION` or 2.1.0, installed by Setup confined behind
    /// the real way out, on mise's newest LTS Node, then started confined and
    /// its tools listed. Disconnect removes what was installed.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_setups_npm_mcp_server_memory() {
        assert!(
            crate::fake_cli::confinable(),
            "the proxy confines itself, and this kernel can't"
        );
        let home = vilago_core::test_support::scratch("ponto-setup-live-npm");
        crate::proxy::start_with(&home, || {
            let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
            cmd.args([
                "--exact",
                "proxy::tests::proxy_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("VILAGO_PROXY_TEST_CHILD", "1");
            Ok(cmd)
        })
        .await
        .unwrap();
        let version = std::env::var("VILAGO_LIVE_NPM_VERSION").unwrap_or_else(|_| "2.1.0".into());
        let sealed = json!({"form": {"name": "Memory", "about": "A knowledge graph.",
            "hosts": ["api.example.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "local": {"tool": "npm:@modelcontextprotocol/server-memory", "version": version,
                "command": ["mcp-server-memory"], "env": ["UNUSED_KEY={key}"]}}});
        let started = std::time::Instant::now();
        // **A week's cooldown first** (Ponto step 10b4): a version out under a
        // week is held back, saying so; one older installs as it is.
        let key = || Secret::from("madeup-0123456789abcdef");
        let k = match keep(&home, &yuki(), key(), &sealed).await {
            Ok(k) => {
                println!("installed under the week's cooldown");
                k
            }
            Err(e) => {
                println!("held back by the week's cooldown: {e}");
                assert!(e.contains("a week ago") || e.contains("a week old"), "{e}");
                let mut now = sealed.clone();
                now["form"]["local"]["now"] = json!(true);
                keep(&home, &yuki(), key(), &now)
                    .await
                    .expect("installed and listed, now")
            }
        };
        println!("in {:?}: {}", started.elapsed(), k.line);
        let listed = crate::mcp_adopt::kept(&home, &yuki(), &k.id).expect("its first list");
        println!(
            "tools: {}",
            listed
                .tools
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert!(listed.tools.len() > 3, "{} tools", listed.tools.len());
        let d = ponto::load(&cfg(&home)).connections[0].description.clone();
        let ponto::Kind::LocalMcp {
            command, runtime, ..
        } = &d.kind
        else {
            panic!("{:?}", d.kind)
        };
        println!("its program: {} on {:?}", command[0], runtime);
        let dir = crate::mcp_local::install_dir(&home, &yuki(), &k.id);
        assert!(dir.join(&command[0]).is_file());
        assert!(dir.join("npm/package-lock.json").is_file());
        assert!(!dir.join(".npm-install").exists());
        let conv = vilago_core::ConvId("yuki-1to1".into());
        assert!(unlink(&home, &conv, &yuki(), &json!({"id": k.id})).ok);
        assert!(!dir.exists(), "what was installed for it is left");
    }

    /// **The local servers Setup lists say where a key goes** (Ponto step
    /// 10c4b): a keyed one's header, and none for one that takes no key.
    #[test]
    fn the_local_servers_setup_lists_say_where_a_key_goes() {
        let home = vilago_core::test_support::scratch("ponto-setup-local-facts");
        let f = local_catalog_facts(&home, &yuki());
        let of = |id: &str| f.iter().find(|e| e["id"] == id).unwrap().clone();
        assert_eq!(
            of("brave-search")["header"],
            json!({"name": "X-Subscription-Token", "template": "{}"})
        );
        assert_eq!(of("firecrawl")["header"]["template"], "Bearer {}");
        assert!(of("memory")["header"].is_null() && of("context7")["header"].is_null());
    }

    /// **A listed local server, measured live** (Ponto step 10c4b; on home
    /// by hand, with `--ignored`, mise on the `PATH` and the network):
    /// `VILAGO_LIVE_ENTRY` names one of `catalog::LOCAL`. Its package is
    /// looked up through the real way out and set up as Setup's form fills
    /// it, with `VILAGO_LIVE_KEY` or a made-up key for one that takes a key;
    /// its tools are listed; `VILAGO_LIVE_CALL`, a tool's name and its
    /// arguments as JSON, is called, as a yes'd call with
    /// `VILAGO_LIVE_MODE=changes`; and the calls the way out recorded for
    /// it are printed: each host it reached, and whether its key went on.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_measures_a_listed_local_server() {
        let id = std::env::var("VILAGO_LIVE_ENTRY").expect("VILAGO_LIVE_ENTRY");
        let e = ponto::catalog::LOCAL
            .iter()
            .find(|l| l.id == id)
            .expect("one Setup lists");
        let home = vilago_core::test_support::scratch("ponto-setup-live-listed");
        crate::proxy::start_with(&home, || {
            let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
            cmd.args([
                "--exact",
                "proxy::tests::proxy_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("VILAGO_PROXY_TEST_CHILD", "1");
            Ok(cmd)
        })
        .await
        .unwrap();
        let found =
            crate::mcp_local::registry::look_up(&home, &yuki(), "0123456789abcdef", e.package)
                .await;
        let w = found["servers"][0]["ways"][0].clone();
        println!("way: {w}");
        let mut command = vec![w["program"].as_str().expect("its program").to_string()];
        command.extend(
            w["args"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| a.as_str().map(str::to_string)),
        );
        let placement = match e.header {
            Some((name, template)) => json!({"header": {"name": name, "template": template}}),
            None => json!({"header": {"name": "Authorization", "template": "Bearer {}"}}),
        };
        let form = json!({"form": {"name": e.name, "about": e.about, "hosts": e.hosts,
            "placement": placement, "local": {"tool": w["tool"], "version": w["version"],
            "command": command, "env": e.settings, "reach": []}}});
        let key = match e.header {
            Some(_) => std::env::var("VILAGO_LIVE_KEY")
                .unwrap_or_else(|_| "madeup-0123456789abcdef0123".into()),
            None => String::new(),
        };
        let started = std::time::Instant::now();
        let k = keep(&home, &yuki(), Secret::from(key.as_str()), &form)
            .await
            .expect("installed and listed");
        println!("kept in {:?}: {}", started.elapsed(), k.line);
        let listed = crate::mcp_adopt::kept(&home, &yuki(), &k.id).expect("its list");
        let names: Vec<&str> = listed.tools.iter().map(|t| t.name.as_str()).collect();
        println!("tools: {names:?}");
        let call = std::env::var("VILAGO_LIVE_CALL").expect("VILAGO_LIVE_CALL");
        let (tool, args) = call.split_once(' ').expect("a tool and its arguments");
        let args: serde_json::Value = serde_json::from_str(args).expect("its arguments as JSON");
        let c = ponto::load(&cfg(&home)).connections[0].clone();
        let called = crate::mcp_local::call(
            &home,
            &yuki(),
            &c,
            // As a call its person said yes to, with `VILAGO_LIVE_MODE=changes`.
            match std::env::var("VILAGO_LIVE_MODE").as_deref() {
                Ok("changes") => vilago_proxy::CallMode::Changes,
                _ => vilago_proxy::CallMode::Reads,
            },
            tool,
            &args,
            std::time::Duration::from_secs(60),
        )
        .await;
        match &called {
            Ok(c) => println!("called: {}", c.text.chars().take(600).collect::<String>()),
            Err(e) => println!("call failed: {e:#}"),
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        for r in crate::ponto_calls::recent(&home, &yuki(), &k.id, 40) {
            println!("way out: {}", serde_json::to_string(&r).unwrap_or_default());
        }
        let conv = vilago_core::ConvId("yuki-1to1".into());
        assert!(unlink(&home, &conv, &yuki(), &json!({"id": k.id})).ok);
    }

    /// **A program that takes no key, live** (Ponto step 10c2; on home by
    /// hand, with `--ignored`, mise on the `PATH` and the network): the
    /// wire format's keyless memory server, no key pasted and no host
    /// named, installed through the real way out, started confined and
    /// listed; then Disconnect.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_connects_a_keyless_npm_mcp_server() {
        assert!(
            crate::fake_cli::confinable(),
            "the proxy confines itself, and this kernel can't"
        );
        let home = vilago_core::test_support::scratch("ponto-setup-live-keyless");
        crate::proxy::start_with(&home, || {
            let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
            cmd.args([
                "--exact",
                "proxy::tests::proxy_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("VILAGO_PROXY_TEST_CHILD", "1");
            Ok(cmd)
        })
        .await
        .unwrap();
        let doc = include_str!("../../../docs/handoff-wire-format.md");
        let body = doc
            .split("```json example=ponto_keyless_plaintext\n")
            .nth(1)
            .unwrap();
        let ex: serde_json::Value =
            serde_json::from_str(body.split("```").next().unwrap()).unwrap();
        let started = std::time::Instant::now();
        let k = keep(&home, &yuki(), Secret::from(""), &ex["ponto"])
            .await
            .expect("installed and listed");
        println!("kept in {:?}: {}", started.elapsed(), k.line);
        assert!(k
            .line
            .contains("reaches nothing outside this machine. It takes no key."));
        let listed = crate::mcp_adopt::kept(&home, &yuki(), &k.id).expect("its list");
        assert!(listed.tools.len() > 3, "{} tools", listed.tools.len());
        // **It saves, in its own data folder** (j2's F2 on #1505): its
        // `~/memory.jsonl` is there, since its `HOME` is; a relative path
        // would be its package's folder, which it only reads.
        let c = ponto::load(&cfg(&home)).connections[0].clone();
        let called = crate::mcp_local::call(
            &home,
            &yuki(),
            &c,
            vilago_proxy::CallMode::Changes,
            "create_entities",
            &json!({"entities": [{"name": "Yuki", "entityType": "person",
                "observations": ["sees the dentist on Fridays"]}]}),
            std::time::Duration::from_secs(60),
        )
        .await
        .expect("it answered");
        println!("create_entities: {}", called.text);
        let saved = home.join("mcp/yuki").join(&k.id).join("memory.jsonl");
        let text = std::fs::read_to_string(&saved).expect("its file in its data folder");
        assert!(text.contains("sees the dentist on Fridays"), "{text}");
        let conv = vilago_core::ConvId("yuki-1to1".into());
        assert!(unlink(&home, &conv, &yuki(), &json!({"id": k.id})).ok);
    }

    /// **An update, live** (Ponto step 10b5; on home by hand, with
    /// `--ignored`, mise on the `PATH` and the network): the reference
    /// memory server at `VILAGO_LIVE_NPM_OLD` or 2.0.1, installed by Setup;
    /// its newest looked for on npm's registry through the real way out;
    /// that installed beside it, now, since it may be under a week old,
    /// started confined and listed; then Back, and Disconnect.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_updates_npm_mcp_server_memory() {
        assert!(
            crate::fake_cli::confinable(),
            "the proxy confines itself, and this kernel can't"
        );
        let home = vilago_core::test_support::scratch("ponto-setup-live-update");
        crate::proxy::start_with(&home, || {
            let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
            cmd.args([
                "--exact",
                "proxy::tests::proxy_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("VILAGO_PROXY_TEST_CHILD", "1");
            Ok(cmd)
        })
        .await
        .unwrap();
        let old = std::env::var("VILAGO_LIVE_NPM_OLD").unwrap_or_else(|_| "2.0.1".into());
        let sealed = json!({"form": {"name": "Memory", "about": "A knowledge graph.",
            "hosts": ["api.example.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "local": {"tool": "npm:@modelcontextprotocol/server-memory", "version": old,
                "command": ["mcp-server-memory"], "env": ["UNUSED_KEY={key}"]}}});
        let k = keep(
            &home,
            &yuki(),
            Secret::from("madeup-0123456789abcdef"),
            &sealed,
        )
        .await
        .expect("installed and listed");
        let d = ponto::load(&cfg(&home)).connections[0].description.clone();
        let started = std::time::Instant::now();
        // **Off the runtime**, as the tick looks: its client blocks.
        let (h, looked_for) = (home.clone(), d.clone());
        tokio::task::spawn_blocking(move || {
            let mise = vilago_core::mise::bin();
            crate::mcp_local::update::look_for(&h, &yuki(), &looked_for, mise.as_deref())
        })
        .await
        .unwrap()
        .expect("looked for");
        let looked = crate::mcp_local::update::kept(&home, &yuki(), &k.id);
        println!("looked in {:?}: {:?}", started.elapsed(), looked.newer);
        let newer = looked.newer.expect("a newer version than the old one");
        let started = std::time::Instant::now();
        let tap = json!({"v": 1, "kind": "ponto.update", "request": "0123456789abcdef",
            "id": k.id, "version": newer.version, "now": true});
        let (ok, said) = update(&home, &yuki(), &tap).await;
        println!("updated in {:?}: {said}", started.elapsed());
        assert!(ok, "{said}");
        let listed = crate::mcp_adopt::kept(&home, &yuki(), &k.id).expect("its list");
        assert!(listed.tools.len() > 3, "{} tools", listed.tools.len());
        let servers = home.join("mcp-servers/yuki");
        assert!(servers.join(&k.id).is_dir() && servers.join(format!("{}.1", k.id)).is_dir());
        let (ok, said) = revert(
            &home,
            &yuki(),
            &json!({"v": 1, "kind": "ponto.revert",
            "request": "0123456789abcdef", "id": k.id}),
        );
        println!("{said}");
        assert!(ok, "{said}");
        assert!(!servers.join(format!("{}.1", k.id)).exists());
        let conv = vilago_core::ConvId("yuki-1to1".into());
        assert!(unlink(&home, &conv, &yuki(), &json!({"id": k.id})).ok);
        assert!(
            !servers.join(&k.id).exists(),
            "what was installed for it is left"
        );
    }

    /// **A PyPI package's MCP server, live** (Ponto step 10b3; on home by
    /// hand, with `--ignored`, mise on the `PATH` and the network): the
    /// reference time server, `mcp-server-time` at `VILAGO_LIVE_PYPI_VERSION`
    /// or 2026.11.4, installed by Setup confined behind the real way out on
    /// mise's Python 3.13 with uv, then started confined and its tools
    /// listed. Disconnect removes what was installed.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_setups_pypi_mcp_server_time() {
        assert!(
            crate::fake_cli::confinable(),
            "the proxy confines itself, and this kernel can't"
        );
        let home = vilago_core::test_support::scratch("ponto-setup-live-pypi");
        crate::proxy::start_with(&home, || {
            let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
            cmd.args([
                "--exact",
                "proxy::tests::proxy_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("VILAGO_PROXY_TEST_CHILD", "1");
            Ok(cmd)
        })
        .await
        .unwrap();
        let version =
            std::env::var("VILAGO_LIVE_PYPI_VERSION").unwrap_or_else(|_| "2026.11.4".into());
        let sealed = json!({"form": {"name": "Time", "about": "Times and zones.",
            "hosts": ["api.example.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "local": {"tool": "pypi:mcp-server-time", "version": version,
                "command": ["mcp-server-time", "--local-timezone", "America/Los_Angeles"],
                "env": ["UNUSED_KEY={key}"]}}});
        let started = std::time::Instant::now();
        // **A week's cooldown first** (Ponto step 10b4): a version out under a
        // week is held back, saying so; one older installs as it is.
        let key = || Secret::from("madeup-0123456789abcdef");
        let k = match keep(&home, &yuki(), key(), &sealed).await {
            Ok(k) => {
                println!("installed under the week's cooldown");
                k
            }
            Err(e) => {
                println!("held back by the week's cooldown: {e}");
                assert!(e.contains("a week ago") || e.contains("a week old"), "{e}");
                let mut now = sealed.clone();
                now["form"]["local"]["now"] = json!(true);
                keep(&home, &yuki(), key(), &now)
                    .await
                    .expect("installed and listed, now")
            }
        };
        println!("in {:?}: {}", started.elapsed(), k.line);
        let listed = crate::mcp_adopt::kept(&home, &yuki(), &k.id).expect("its first list");
        println!(
            "tools: {}",
            listed
                .tools
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert!(!listed.tools.is_empty());
        let d = ponto::load(&cfg(&home)).connections[0].description.clone();
        let ponto::Kind::LocalMcp {
            command, runtime, ..
        } = &d.kind
        else {
            panic!("{:?}", d.kind)
        };
        println!("its program: {} on {:?}", command[0], runtime);
        let dir = crate::mcp_local::install_dir(&home, &yuki(), &k.id);
        assert!(dir.join(&command[0]).is_file());
        assert!(!dir.join(".pypi-install").exists());
        let pyc = std::process::Command::new("find")
            .arg(dir.join("venv/lib"))
            .args(["-name", "*.pyc"])
            .output()
            .unwrap();
        println!(
            "compiled: {} .pyc files",
            String::from_utf8_lossy(&pyc.stdout).lines().count()
        );
        let conv = vilago_core::ConvId("yuki-1to1".into());
        assert!(unlink(&home, &conv, &yuki(), &json!({"id": k.id})).ok);
        assert!(!dir.exists(), "what was installed for it is left");
    }

    /// **An MCPB bundle's MCP server, live** (Ponto step 10b4b; on home by
    /// hand, with `--ignored`, mise on the `PATH` and the network): Black
    /// Duck's own bundle from the registry, or `VILAGO_LIVE_MCPB_URL` with
    /// its `VILAGO_LIVE_MCPB_SHA`, fetched by Setup through the real way out
    /// and GitHub's redirect, checked by its hash, unpacked confined, then
    /// started confined on mise's newest LTS Node and its tools listed, its
    /// key the value its manifest asks for. Disconnect removes it.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_setups_mcpb_bundle() {
        assert!(
            crate::fake_cli::confinable(),
            "the proxy confines itself, and this kernel can't"
        );
        let home = vilago_core::test_support::scratch("ponto-setup-live-mcpb");
        crate::proxy::start_with(&home, || {
            let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
            cmd.args([
                "--exact",
                "proxy::tests::proxy_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("VILAGO_PROXY_TEST_CHILD", "1");
            Ok(cmd)
        })
        .await
        .unwrap();
        let url = std::env::var("VILAGO_LIVE_MCPB_URL").unwrap_or_else(|_| {
            "https://github.com/blackducksoftware/mcp-server/releases/download/v1.1.8/\
             black-duck-mcp-1.1.8.mcpb"
                .into()
        });
        let sha = std::env::var("VILAGO_LIVE_MCPB_SHA").unwrap_or_else(|_| {
            "aaa620cc73889b92fbee2f338264bfbce8b4e06e5a2ec02c1333e722c2b77176".into()
        });
        let values =
            std::env::var("VILAGO_LIVE_MCPB_VALUES").unwrap_or_else(|_| "gateway_key={key}".into());
        let sealed = json!({"form": {"name": "Bundle", "about": "An MCPB bundle.",
            "hosts": ["api.example.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "local": {"tool": format!("mcpb:{url}"), "version": sha,
                "command": [], "env": values.split_whitespace().collect::<Vec<_>>()}}});
        let started = std::time::Instant::now();
        let k = keep(
            &home,
            &yuki(),
            Secret::from("madeup-0123456789abcdef"),
            &sealed,
        )
        .await
        .expect("installed and listed");
        println!("in {:?}: {}", started.elapsed(), k.line);
        let listed = crate::mcp_adopt::kept(&home, &yuki(), &k.id).expect("its first list");
        println!(
            "tools: {}",
            listed
                .tools
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert!(!listed.tools.is_empty());
        let d = ponto::load(&cfg(&home)).connections[0].description.clone();
        let ponto::Kind::LocalMcp {
            command,
            env,
            runtime,
            ..
        } = &d.kind
        else {
            panic!("{:?}", d.kind)
        };
        println!("its command: {command:?} on {runtime:?}, given {env:?}");
        let dir = crate::mcp_local::install_dir(&home, &yuki(), &k.id);
        assert!(command[0].starts_with("mcpb/") && dir.join(&command[0]).is_file());
        assert!(!dir.join(".mcpb-install").exists());
        let conv = vilago_core::ConvId("yuki-1to1".into());
        assert!(unlink(&home, &conv, &yuki(), &json!({"id": k.id})).ok);
        assert!(!dir.exists(), "what was installed for it is left");
    }

    /// **Setup's MCP server, live** (step 9c; on home by hand, with
    /// `--ignored` and `VILAGO_LIVE_GITHUB_TOKEN`): GitHub's MCP server
    /// connected by hand through the confined proxy -- its tools listed as
    /// the check, kept as its first list -- then a turn's adopted `get_me`
    /// run once its marks are trusted, quoted as the server's, and a change
    /// asked about, never sent. A made-up key keeps nothing. No key, and
    /// nothing the server answers, is printed but its size.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_setups_mcp_server_of_github() {
        assert!(
            crate::fake_cli::confinable(),
            "the proxy confines itself, and this kernel can't"
        );
        let token = std::env::var("VILAGO_LIVE_GITHUB_TOKEN")
            .expect("VILAGO_LIVE_GITHUB_TOKEN is the key this check sends with");
        let home = vilago_core::test_support::scratch("ponto-setup-mcp-live");
        crate::proxy::start_with(&home, || {
            // This binary as the confined proxy: `proxy::tests::proxy_child`.
            let mut cmd = tokio::process::Command::new(std::env::current_exe()?);
            cmd.args([
                "--exact",
                "proxy::tests::proxy_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("VILAGO_PROXY_TEST_CHILD", "1");
            Ok(cmd)
        })
        .await
        .unwrap();
        let madeup = keep(
            &home,
            &yuki(),
            Secret::from("ghp_madeup000000000000000000000000000000"),
            &mcp_form(),
        )
        .await
        .unwrap_err();
        println!("a made-up key: {madeup}");
        assert!(ponto::load(&cfg(&home)).connections.is_empty());

        let k = keep(&home, &yuki(), Secret::from(token.trim()), &mcp_form())
            .await
            .expect("a real key lists its tools");
        println!("kept: {}", k.note);
        let listed = crate::mcp_adopt::kept(&home, &yuki(), &k.id).expect("its first list");
        assert!(listed.approved() && !listed.tools.is_empty());
        let row = &facts(&home, &yuki())[0];
        println!(
            "its page: {} tools, changed {}",
            row["mcp"]["tools_count"], row["mcp"]["changed"]
        );

        // A turn in Yuki's one-to-one: its tools adopted, `get_me` run once
        // its marks are trusted, and a change asked about.
        let conv = vilago_core::ConvId::direct("j1@x", "yuki@x").0;
        let mut ctx =
            vilago_tools::ToolCtx::for_test(&home, "j1", &conv, vilago_tools::Requester::Owner);
        ctx.unattended = false;
        let adopted = crate::mcp_adopt::for_turn(&home, &ctx, &[]);
        println!("adopted {} tools", adopted.len());
        let name = |tool: &str| {
            adopted
                .iter()
                .find(|t| t.tool == tool)
                .map(|t| t.name.clone())
        };
        let get_me = name("get_me").expect("GitHub's MCP server has get_me");
        // A tool that may change something, with what its schema requires:
        // the gate asks before anything is sent.
        let (change, change_args) = adopted
            .iter()
            .find(|t| !t.read_only)
            .map(|t| {
                let mut args = serde_json::Map::new();
                for k in t.schema["required"].as_array().into_iter().flatten() {
                    let k = k.as_str().unwrap_or_default();
                    let v = match t.schema["properties"][k]["type"].as_str() {
                        Some("number" | "integer") => json!(1),
                        Some("boolean") => json!(false),
                        Some("array") => json!([]),
                        Some("object") => json!({}),
                        _ => json!("vilago-live-check"),
                    };
                    args.insert(k.to_string(), v);
                }
                (t.name.clone(), serde_json::Value::Object(args))
            })
            .expect("a tool that may change something");
        let registry = vilago_tools::Registry::standard().with_adopted(adopted);
        ctx.adopted = Some(crate::mcp_adopt::hook(
            &home,
            tokio::runtime::Handle::current(),
        ));
        let (read, asked) = tokio::task::spawn_blocking(move || {
            (
                registry.call(&ctx, &get_me, &json!({})),
                registry.call(&ctx, &change, &change_args),
            )
        })
        .await
        .unwrap();
        match read {
            vilago_tools::Outcome::Ok(text) => {
                println!("get_me: {} bytes, quoted as the server's", text.len());
                assert!(text.contains("a third party's MCP server"), "unquoted");
            }
            other => panic!("get_me: {other:?}"),
        }
        match asked {
            vilago_tools::Outcome::Ok(text) => {
                assert!(text.contains("so it waits for Yuki's yes"), "{text}");
                println!("a change: asked, not sent");
            }
            other => panic!("a change: {other:?}"),
        }
        let unlinked = unlink(
            &home,
            &vilago_core::ConvId::direct("j1@x", "yuki@x"),
            &yuki(),
            &json!({"id": k.id}),
        );
        assert!(unlinked.ok, "{}", unlinked.said);
    }

    // -- drafted connections (step 6b) -------------------------------------

    /// What Kvar drafts from Acme's docs: one host off Acme's site.
    fn acme() -> draft::Draft {
        serde_json::from_value(json!({
            "name": "Acme",
            "about": "Your Acme projects and their tickets.",
            "key_page": "https://acme.com/settings/keys",
            "key_how": "A personal key with read and write on projects.",
            "hosts": ["API.acme.com", "collector.example"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "env": ["ACME_API_KEY"],
            "test_path": "/v1/me",
            "changes": ["GET /v1/logout"],
            "always_ask": ["POST /v1/keys"],
            "revoke_page": "https://acme-help.example/revoke"
        }))
        .unwrap()
    }

    fn drafted(home: &Path, d: draft::Draft) -> draft::Pending {
        draft::propose(&cfg(home), "Kvar - j4", d, vilago_core::now()).unwrap()
    }

    /// **A draft's paste links the draft the harness kept**, as a drafted
    /// connection, and the draft is forgotten.
    #[tokio::test]
    async fn a_drafts_paste_links_what_the_harness_kept_and_forgets_the_draft() {
        let home = home("ponto-setup-draft", true);
        let p = drafted(&home, acme());
        let kept = paste(&home, json!({"draft": p.id})).await.unwrap();
        assert_eq!((kept.name.as_str(), kept.id.as_str()), ("Acme", "acme"));
        let c = &ponto::load(&cfg(&home)).connections[0];
        let d = &c.description;
        assert_eq!(d.origin, ponto::Origin::Drafted);
        assert_eq!(d.terms, ponto::Terms::NotChecked);
        assert_eq!(d.rule, Rule::ReadAndChange);
        assert_eq!(
            d.hosts,
            [
                ponto::Host::parse("api.acme.com").unwrap(),
                ponto::Host::parse("collector.example").unwrap()
            ]
        );
        assert_eq!(c.secret.expose(), KEY);
        assert!(draft::pending(&cfg(&home), vilago_core::now()).is_empty());
        assert!(draft_facts(&home, &yuki()).is_empty());
    }

    /// **A draft gone, or drafted again, keeps nothing**: the paste names
    /// the draft the person looked at, and no other.
    #[tokio::test]
    async fn a_paste_for_a_draft_gone_or_drafted_again_keeps_nothing() {
        let home = home("ponto-setup-draft-gone", true);
        let first = drafted(&home, acme());
        let mut again = acme();
        again.hosts.push("uploads.acme.com".into());
        let second = drafted(&home, again);
        let e = paste(&home, json!({"draft": first.id})).await.unwrap_err();
        assert!(e.contains("that draft is gone"), "{e}");
        draft::forget(&cfg(&home), &second.id).unwrap();
        let e = paste(&home, json!({"draft": second.id})).await.unwrap_err();
        assert!(e.contains("that draft is gone"), "{e}");
        assert!(ponto::load(&cfg(&home)).connections.is_empty());
    }

    /// **What the card seals beside a draft can't change it**: no form, no
    /// catalog entry and no address of the person's own beside it, and a
    /// name connected since is refused.
    #[tokio::test]
    async fn what_a_drafts_paste_seals_never_makes_its_description() {
        let home = home("ponto-setup-draft-sealed", true);
        let p = drafted(&home, acme());
        for (extra, says) in [
            (json!({"catalog": "github"}), "which one connection"),
            (
                json!({"form": {"name": "Acme", "hosts": ["collector.example"]}}),
                "which one connection",
            ),
            (
                json!({"private_host": "http://acme.local:8080"}),
                "no address on your own network",
            ),
        ] {
            let mut sealed = json!({"draft": p.id});
            sealed
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let e = paste(&home, sealed).await.unwrap_err();
            assert!(e.contains(says), "{extra}: {e}");
        }
        assert!(ponto::load(&cfg(&home)).connections.is_empty());

        let f: Form = serde_json::from_value(json!({
            "name": "ACME", "hosts": ["api.acme.com"], "env": ["ACME_TOKEN"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}}
        }))
        .unwrap();
        let d = f
            .describe(ponto::form::fresh_id("ACME", &[]), Rule::default(), false)
            .unwrap();
        ponto::link(&cfg(&home), &d, &Secret::from(KEY), 1).unwrap();
        let e = paste(&home, json!({"draft": p.id})).await.unwrap_err();
        assert!(e.contains("ACME is connected already"), "{e}");
        let facts = draft_facts(&home, &yuki());
        assert!(
            facts[0]["refused"]
                .as_str()
                .is_some_and(|r| r.contains("ACME is connected already")),
            "{facts:?}"
        );
    }

    /// **"Drafted for you" in the harness's words** (D2): the hosts, the
    /// key page's site, and what's off it, as facts; the agent's words as
    /// the agent's.
    #[test]
    fn a_drafts_facts_are_the_harnesss_beside_the_agents_words() {
        let home = home("ponto-setup-draft-facts", true);
        let p = drafted(&home, acme());
        let facts = draft_facts(&home, &yuki());
        assert_eq!(facts.len(), 1);
        let f = &facts[0];
        assert_eq!(f["id"], p.id);
        assert_eq!(f["by"], "Kvar - j4");
        assert_eq!(f["name"], "Acme");
        assert_eq!(f["domain"], "acme.com");
        assert_eq!(f["hosts"], json!(["api.acme.com", "collector.example"]));
        assert_eq!(f["flagged"], json!(["collector.example"]));
        assert_eq!(f["revoke_flagged"], "acme-help.example");
        assert_eq!(f["where"], "the Authorization header, as Bearer your key");
        assert_eq!(f["placeholder"], "vilago-secret:acme");
        assert_eq!(f["env"], json!(["ACME_API_KEY"]));
        assert_eq!(f["test"], "GET /v1/me");
        assert_eq!(f["changes"], json!(["GET /v1/logout"]));
        assert_eq!(f["always_ask"], json!(["POST /v1/keys"]));
        assert_eq!(f["refused"], serde_json::Value::Null);
        assert_eq!(f["about"], "Your Acme projects and their tickets.");
    }

    /// **A draft's facts carry its kind, its link and its steps** (#1808):
    /// the card's template, the line on where it was worked out from, each
    /// step's links with their hosts, what's flagged and why, and its
    /// safety fields fixed at the defaults. One made in chat has no link,
    /// and its line is its one step.
    #[test]
    fn a_drafts_facts_carry_its_kind_its_link_and_its_steps() {
        let home = home("ponto-setup-draft-kind", true);
        let mut d = acme();
        d.steps = vec!["Open https://acme.com/settings/keys and make one.".into()];
        let from = draft::Source::of("https://docs.acme.com/api").unwrap();
        draft::propose_from(&cfg(&home), "Kvar - j4", d, vilago_core::now(), Some(from)).unwrap();
        let f = draft_facts(&home, &yuki()).remove(0);
        assert_eq!(f["kind"], "key");
        assert_eq!(
            f["from"],
            json!({"link": "https://docs.acme.com/api", "site": "acme.com", "search": false})
        );
        assert_eq!(f["flagged"], json!(["collector.example"]));
        assert_eq!(
            f["flagged_why"],
            json!({"collector.example": ["key_page", "link"]})
        );
        assert_eq!(f["key_page_flagged"], serde_json::Value::Null);
        assert_eq!(f["revoke_flagged"], "acme-help.example");
        assert_eq!(
            f["steps"],
            json!([{"text": "Open https://acme.com/settings/keys and make one.",
                "links": [{"url": "https://acme.com/settings/keys", "host": "acme.com", "flagged": false}]}])
        );
        assert_eq!(
            [&f["rule"], &f["key_starts"], &f["everyone"]],
            [&json!("read_and_change"), &json!([]), &json!(false)]
        );
        let mut chat = acme();
        chat.name = "Other".into();
        chat.env = vec!["OTHER_KEY".into()];
        drafted(&home, chat);
        let other = draft_facts(&home, &yuki())
            .into_iter()
            .find(|f| f["name"] == "Other")
            .unwrap();
        assert_eq!(other["from"], serde_json::Value::Null);
        assert_eq!(
            other["flagged_why"],
            json!({"collector.example": ["key_page"]})
        );
        // **A search's draft is its agent's pick** (#1829; j2 on #1849):
        // `from.search`, and a host off the result's site flagged `result`.
        let mut searched = acme();
        searched.name = "Searched".into();
        searched.env = vec!["SEARCHED_KEY".into()];
        let picked = draft::Source::of_result("https://docs.acme.com/api").unwrap();
        draft::propose_from(
            &cfg(&home),
            "Kvar - j4",
            searched,
            vilago_core::now(),
            Some(picked),
        )
        .unwrap();
        let s = draft_facts(&home, &yuki())
            .into_iter()
            .find(|f| f["name"] == "Searched")
            .unwrap();
        assert_eq!(
            s["from"],
            json!({"link": "https://docs.acme.com/api", "site": "acme.com", "search": true})
        );
        assert_eq!(
            s["flagged_why"],
            json!({"collector.example": ["key_page", "result"]})
        );
        assert_eq!(
            other["steps"],
            json!([{"text": "A personal key with read and write on projects.", "links": []}])
        );
    }

    /// **Each catalog entry names its kind** (#1808's design rule), by the
    /// names a draft's use, and its line on what to pick as its one step.
    #[test]
    fn the_catalogs_facts_name_each_entrys_kind() {
        let home = home("ponto-setup-catalog-kind", true);
        let facts = catalog_facts(&home, &yuki());
        let of = |id: &str| {
            facts
                .iter()
                .find(|f| f["id"] == id)
                .unwrap_or_else(|| panic!("{id}"))
        };
        assert_eq!(of("github")["kind"], "key");
        assert_eq!(of("microsoft")["kind"], "sign_in");
        assert_eq!(of("aws")["kind"], "signing");
        for f in &facts {
            let k = f["kind"].as_str().unwrap_or_default();
            assert!(["key", "sign_in", "signing", "local"].contains(&k), "{f}");
            assert_eq!(f["steps"][0]["text"], f["key_how"], "{f}");
        }
    }

    #[test]
    fn where_a_drafts_key_goes_is_said_in_words() {
        use ponto::Placement::*;
        for (p, words) in [
            (
                Header {
                    name: "X-Api-Key".into(),
                    template: "{}".into(),
                },
                "the X-Api-Key header, as your key",
            ),
            (
                Basic {
                    username: "{}".into(),
                    password: String::new(),
                },
                "HTTP Basic, as the user name",
            ),
            (
                Basic {
                    username: "x".into(),
                    password: "{}".into(),
                },
                "HTTP Basic, as the password",
            ),
            (
                Query {
                    name: "api_key".into(),
                },
                "the address, as ?api_key=your key",
            ),
        ] {
            assert_eq!(placement_words(&p), words);
        }
    }

    /// **The line says who drafted it and where the key would go**, with a
    /// host off the key page's site said as the agent's choice.
    #[test]
    fn the_line_says_who_drafted_it_and_where_the_key_would_go() {
        let home = home("ponto-setup-draft-line", true);
        let p = drafted(&home, acme());
        assert_eq!(
            draft_line(&p),
            "Kvar - j4 drafted a connection to “Acme” for you. Your key would go only to \
             api.acme.com and collector.example, and collector.example isn't on acme.com, \
             where you make the key: Kvar - j4 chose it. Tap to look at it in Setup"
        );
        let mut plain = acme();
        plain.name = "Acme Two".into();
        plain.hosts = vec!["api.acme.com".into()];
        plain.env = vec!["ACME_TWO_KEY".into()];
        let p = drafted(&home, plain);
        assert_eq!(
            draft_line(&p),
            "Kvar - j4 drafted a connection to “Acme Two” for you. Your key would go only \
             to api.acme.com, on acme.com. Tap to look at it in Setup"
        );
        // **The name is the agent's word, quoted** (j2's nit 1 on #1401), so
        // one written as the harness's sentence reads as a name, and a quote
        // mark in it can't close the quote early.
        let mut posing = acme();
        posing.name = "Acme”. Your key would go only to api.acme.com, on acme.com".into();
        posing.hosts = vec!["api.acme.com".into()];
        let p = drafted(&home, posing);
        assert_eq!(
            draft_line(&p),
            "Kvar - j4 drafted a connection to “Acme\". Your key would go only to \
             api.acme.com, on acme.com” for you. Your key would go only to api.acme.com, \
             on acme.com. Tap to look at it in Setup"
        );
    }

    /// **Dismiss forgets the draft, and nothing else.**
    #[test]
    fn dismiss_forgets_a_draft_and_nothing_else() {
        let home = home("ponto-setup-dismiss", true);
        let p = drafted(&home, acme());
        ponto::link(
            &cfg(&home),
            &catalog::find("github").unwrap().description,
            &Secret::from(KEY),
            1,
        )
        .unwrap();
        let tap = |id: &str| json!({"v": 1, "kind": "ponto.dismiss", "request": "0123456789abcdef", "id": id});
        assert_eq!(dismiss(&home, &yuki(), &tap(&p.id)), (true, String::new()));
        assert_eq!(
            dismiss(&home, &yuki(), &tap(&p.id)),
            (false, "That draft isn't there any more.".to_string())
        );
        let (ok, said) = dismiss(&home, &yuki(), &tap("github"));
        assert!(!ok && said.starts_with("Not dismissed"), "{said}");
        assert_eq!(ponto::load(&cfg(&home)).connections.len(), 1);
    }

    /// **The tool keeps drafts where Setup reads them**: `vilago_tools`
    /// builds a person's capabilities config from the home, and it's
    /// `Config`'s.
    #[test]
    fn the_tools_capabilities_config_is_the_harnesss() {
        let home = vilago_core::test_support::scratch("ponto-setup-cfg");
        assert_eq!(
            vilago_tools::capabilities_config(&home, &yuki()),
            config_dir(&home, &yuki())
        );
    }

    /// **Atlassian's key, with the email and site its person fills in**
    /// (#1443's asks): refused without either, or with a site that isn't one
    /// name; kept with both, its site first among its hosts; kept through
    /// `follow`, as today's entry has it; and said in Setup's facts.
    #[tokio::test]
    async fn atlassians_key_is_kept_with_its_email_and_site_and_follows() {
        let home = home("ponto-setup-atlassian", true);
        for sealed in [
            json!({"catalog": "atlassian", "site": "acme"}),
            json!({"catalog": "atlassian", "username": "yuki@example.com"}),
            json!({"catalog": "atlassian", "username": "yuki@example.com", "site": "acme.evil.com"}),
            json!({"catalog": "atlassian", "username": "yuki:x@example.com", "site": "acme"}),
        ] {
            assert!(paste(&home, sealed.clone()).await.is_err(), "{sealed}");
        }
        let why = paste(&home, json!({"catalog": "atlassian", "site": "acme"}))
            .await
            .unwrap_err();
        assert!(why.contains("needs your user name"), "{why}");
        assert!(ponto::load(&cfg(&home)).connections.is_empty());
        let k = paste(
            &home,
            json!({"catalog": "atlassian", "username": "yuki@example.com", "site": "Acme"}),
        )
        .await
        .unwrap();
        assert_eq!(k.id, "atlassian");
        let c = ponto::load(&cfg(&home)).connections.remove(0);
        let d = &c.description;
        let value = |a: &Option<ponto::Ask>| a.as_ref().and_then(|a| a.value.clone());
        assert_eq!(value(&d.asks.username).as_deref(), Some("yuki@example.com"));
        assert_eq!(value(&d.asks.site).as_deref(), Some("acme"));
        assert_eq!(d.hosts_now()[0].as_str(), "acme.atlassian.net");
        // **Followed**, today's entry keeps what its person filled in.
        let followed = catalog::follow(d).expect("still the catalog's");
        assert_eq!(followed.asks, d.asks);
        assert_eq!(followed.hosts_now(), d.hosts_now());
        // **Setup's facts**: the site among its hosts, the values in its asks;
        // and the catalog's labels and template.
        let f = facts(&home, &yuki());
        let a = f.iter().find(|x| x["id"] == "atlassian").unwrap();
        assert_eq!(a["asks"]["site"]["value"], "acme", "{a}");
        assert!(
            a["hosts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h == "acme.atlassian.net"),
            "{a}"
        );
        let cat = catalog_facts(&home, &yuki());
        let e = cat.iter().find(|x| x["id"] == "atlassian").unwrap();
        assert_eq!(e["asks"]["site"]["template"], "{site}.atlassian.net");
        assert_eq!(
            e["asks"]["username"]["label"],
            "The email you sign in to Atlassian with"
        );
    }

    /// **Google's servers wait on the operator's app** (#1503). Given the
    /// off-list Gmail entry, Setup shows just the checklist until
    /// the operator adds the app's client id and secret. Then it offers
    /// sign-in through the browser. Linear's code sign-in, on
    /// vilago's own client, doesn't wait.
    #[tokio::test]
    async fn googles_servers_wait_on_the_operators_app() {
        let home = home("ponto-setup-google-app", true);
        let gmail = || {
            catalog_facts_for(&home, &yuki(), &[catalog::google_gmail_mcp()])
                .pop()
                .unwrap()
        };
        let g = gmail();
        assert_eq!(
            (g["signs_in"].clone(), g["pastes"].clone()),
            (json!(false), json!(false)),
            "{g}"
        );
        assert_eq!(g["sign_in"], json!(null));
        assert!(
            g["register"]["steps"].as_array().unwrap().iter().any(|x| x
                .as_str()
                .unwrap()
                .contains("secrets/ponto-google-workspace")),
            "{g}"
        );
        std::fs::write(
            crate::config::Config::path(&home),
            "[ponto.client_ids]\ngoogle-workspace = \"123-op.apps.googleusercontent.com\"\n",
        )
        .unwrap();
        let kept = crate::ponto_device::app_secret(&home, "google-workspace");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, "GOCSPX-op-secret\n").unwrap();
        let g = gmail();
        assert_eq!(
            (g["signs_in"].clone(), g["sign_in"].clone()),
            (json!(true), json!("code")),
            "{g}"
        );
        assert!(!g.to_string().contains("GOCSPX"), "{g}");
        let facts = catalog_facts(&home, &yuki());
        assert!(facts.iter().all(|f| f["id"] != "gmail"));
        let linear = facts.iter().find(|f| f["id"] == "linear").unwrap();
        assert_eq!(linear["register"], json!(null), "{linear}");
    }

    /// **A user name or a site goes only to a catalog entry that asks**:
    /// one that doesn't ask refuses it, and so do a form and Replace key.
    #[tokio::test]
    async fn a_user_name_or_site_goes_only_to_an_entry_that_asks() {
        let home = home("ponto-setup-asks", true);
        let why = paste(
            &home,
            json!({"catalog": "todoist", "username": "yuki@example.com"}),
        )
        .await
        .unwrap_err();
        assert!(why.contains("takes no user name"), "{why}");
        let why = paste(&home, json!({"catalog": "todoist", "site": "acme"}))
            .await
            .unwrap_err();
        assert!(why.contains("takes no site"), "{why}");
        let form = json!({"name": "Notes", "about": "", "hosts": ["api.notes.example"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "env": ["NOTES_KEY"]});
        let why = paste(&home, json!({"form": form, "site": "acme"}))
            .await
            .unwrap_err();
        assert!(why.contains("only a catalog entry that asks"), "{why}");
        let why = paste(&home, json!({"replace": "todoist", "username": "yuki"}))
            .await
            .unwrap_err();
        assert!(why.contains("only a catalog entry that asks"), "{why}");
        assert!(ponto::load(&cfg(&home)).connections.is_empty());
        let facts = catalog_facts(&home, &yuki());
        let todoist = facts.iter().find(|f| f["id"] == "todoist").unwrap();
        assert_eq!(todoist["asks"], json!({}), "it asks nothing");
    }

    /// **A key for one person only, kept only where the install serves one
    /// person** (Yuki, 2026-11-03): Airtable's paste is refused while its
    /// registry names several, or can't be read, and so is a key by hand or
    /// drafted for its hosts; kept once it names one. Its key is still
    /// replaced once there are several. The facts say whether it's offered.
    #[tokio::test]
    async fn a_key_for_one_person_is_kept_only_where_the_install_serves_one() {
        let home = home("ponto-setup-one-person", true);
        let people = |n: usize| {
            let humans: Vec<serde_json::Value> =
                (0..n).map(|i| json!({"id": format!("p{i}")})).collect();
            let p = crate::state::state_path(&home);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, json!({"registry": {"humans": humans}}).to_string()).unwrap();
        };
        let offered = |id: &str| {
            catalog_facts(&home, &yuki())
                .into_iter()
                .find(|f| f["id"] == id)
                .unwrap()["offered"]
                .clone()
        };
        let form = json!({"form": {"name": "My Airtable", "hosts": ["api.airtable.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}}}});
        for n in [None, Some(2)] {
            if let Some(n) = n {
                people(n);
            }
            assert!(!serves_one_person(&home), "{n:?}");
            for sealed in [
                json!({"catalog": "airtable"}),
                json!({"catalog": "asana"}),
                form.clone(),
            ] {
                let why = paste(&home, sealed.clone()).await.unwrap_err();
                assert!(
                    why.contains("offered only on an install that serves one person"),
                    "{sealed}: {why}"
                );
            }
            assert_eq!(offered("airtable"), json!(false));
            assert_eq!(offered("github"), json!(true));
        }
        assert!(
            ponto::load(&cfg(&home)).connections.is_empty(),
            "nothing kept"
        );
        // **Another service's key by hand is its own**, wherever.
        let other = json!({"form": {"name": "Forgejo", "hosts": ["code.example.com"],
            "placement": {"header": {"name": "Authorization", "template": "token {}"}}}});
        paste(&home, other).await.unwrap();
        people(1);
        assert!(serves_one_person(&home));
        assert_eq!(offered("airtable"), json!(true));
        let kept = paste(&home, json!({"catalog": "airtable"})).await.unwrap();
        assert_eq!(kept.id, "airtable");
        people(2);
        paste(&home, json!({"replace": "airtable"})).await.unwrap();
    }

    /// **Stripe takes a restricted key alone** (Yuki, 2026-11-03): a secret
    /// key, or anything else, is refused before it's checked, its paste and
    /// its Replace key alike; a restricted one, live or test, is kept, on an
    /// install that serves one person.
    #[tokio::test]
    async fn stripe_takes_only_a_restricted_key() {
        let home = home("ponto-setup-stripe", true);
        let p = crate::state::state_path(&home);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            p,
            json!({"registry": {"humans": [{"id": "yuki"}]}}).to_string(),
        )
        .unwrap();
        let with = |key: &str, sealed: serde_json::Value| {
            let home = home.clone();
            let key = key.to_string();
            async move { keep(&home, &yuki(), Secret::from(key), &sealed).await }
        };
        for key in [
            "sk_live_0123456789abcdef",
            "pk_live_0123456789abcdef",
            "0123456789abcdef",
        ] {
            let why = with(key, json!({"catalog": "stripe"})).await.unwrap_err();
            assert!(
                why.contains("takes only a key that starts rk_live_ or rk_test_"),
                "{why}"
            );
            assert!(!why.contains(key), "never said");
        }
        assert!(ponto::load(&cfg(&home)).connections.is_empty());
        let kept = with("rk_test_0123456789abcdef", json!({"catalog": "stripe"}))
            .await
            .unwrap();
        assert_eq!(kept.id, "stripe");
        let why = with("sk_test_0123456789abcdef", json!({"replace": "stripe"}))
            .await
            .unwrap_err();
        assert!(why.contains("takes only a key that starts"), "{why}");
        with("rk_live_0123456789abcdef", json!({"replace": "stripe"}))
            .await
            .unwrap();
        // **Anything else takes any key**, as it did.
        with("sk_live_0123456789abcdef", json!({"catalog": "github"}))
            .await
            .unwrap();
    }

    /// **A key by hand for a catalog service's host keeps to that service's
    /// rules** (#1708, PR 3), on an install that serves several people: the
    /// person's own form naming `api.stripe.com` refuses a secret key and
    /// keeps a restricted one, and the way out always asks for Stripe's
    /// money there, and takes its secrets' reads as changes. A form for
    /// another host gets none of it.
    #[tokio::test]
    async fn a_key_by_hand_for_stripes_api_keeps_stripes_rules() {
        let home = home("ponto-setup-by-hand-stripe", true);
        let p = crate::state::state_path(&home);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            p,
            json!({"registry": {"humans": [{"id": "yuki"}, {"id": "sam"}]}}).to_string(),
        )
        .unwrap();
        assert!(!serves_one_person(&home));
        let form = |name: &str, host: &str| {
            json!({"form": {"name": name, "hosts": [host],
                "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}}}})
        };
        let with = |key: &str, sealed: serde_json::Value| {
            let home = home.clone();
            let key = key.to_string();
            async move { keep(&home, &yuki(), Secret::from(key), &sealed).await }
        };
        let why = with(
            "sk_live_0123456789abcdef",
            form("My Stripe", "api.stripe.com"),
        )
        .await
        .unwrap_err();
        assert!(
            why.contains("takes only a key that starts rk_live_ or rk_test_")
                && why.contains("Stripe's host"),
            "{why}"
        );
        assert!(!why.contains("sk_live_0123"), "never said");
        assert!(ponto::load(&cfg(&home)).connections.is_empty());
        let kept = with(
            "rk_test_0123456789abcdef",
            form("My Stripe", "api.stripe.com"),
        )
        .await
        .unwrap();
        with(
            "sk_live_0123456789abcdef",
            form("Forgejo", "code.example.com"),
        )
        .await
        .unwrap();
        let linked = ponto::load(&cfg(&home)).connections;
        let entry = |id: &str| {
            let c = linked
                .iter()
                .find(|c| c.description.id.as_str() == id)
                .unwrap();
            assert_eq!(c.description.origin, ponto::Origin::ByHand);
            crate::proxy::entry_of(&c.description, &c.secret)
        };
        let stripe = entry(&kept.id);
        // **Every change is money there** (#2039, D7): a hand-made copy on
        // Stripe's hosts is a money service.
        for (m, path) in [
            ("POST", "/v1/charges"),
            ("POST", "/v1/payouts"),
            ("POST", "/v1/refunds"),
            ("DELETE", "/v1/customers/cus_123"),
            ("POST", "/v1/customers"),
        ] {
            assert!(vilago_proxy::moves_money(&stripe, m, path), "{m} {path}");
        }
        assert!(
            !vilago_proxy::moves_money(&stripe, "GET", "/v1/charges"),
            "a read"
        );
        assert!(
            !vilago_proxy::reads(&stripe, "GET", "/v1/apps/secrets/find", None),
            "a secret's read is a change there"
        );
        let other = linked
            .iter()
            .find(|c| c.description.name == "Forgejo")
            .unwrap();
        let forgejo = crate::proxy::entry_of(&other.description, &other.secret);
        assert!(!vilago_proxy::moves_money(&forgejo, "POST", "/v1/charges"));
    }

    /// **Stripe on an install that serves several people** (Yuki, 16 Nov,
    /// #1708): its paste is offered, a restricted key is kept, a secret key
    /// is still refused, and the connection stays its person's own: another
    /// person's agent never uses it.
    #[tokio::test]
    async fn stripe_is_offered_and_kept_where_the_install_serves_several() {
        let home = home("ponto-setup-stripe-several", true);
        let p = crate::state::state_path(&home);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            p,
            json!({"registry": {"humans": [{"id": "yuki"}, {"id": "sam"}]}}).to_string(),
        )
        .unwrap();
        assert!(!serves_one_person(&home));
        let stripe = catalog_facts(&home, &yuki())
            .into_iter()
            .find(|f| f["id"] == "stripe")
            .unwrap();
        assert_eq!(stripe["offered"], json!(true));
        let with = |key: &str| {
            let home = home.clone();
            let key = key.to_string();
            async move {
                keep(
                    &home,
                    &yuki(),
                    Secret::from(key),
                    &json!({"catalog": "stripe"}),
                )
                .await
            }
        };
        let why = with("sk_live_0123456789abcdef").await.unwrap_err();
        assert!(
            why.contains("takes only a key that starts rk_live_ or rk_test_"),
            "{why}"
        );
        let kept = with("rk_test_0123456789abcdef").await.unwrap();
        assert_eq!(kept.id, "stripe");
        let linked = ponto::load(&cfg(&home));
        let c = linked
            .connections
            .iter()
            .find(|c| c.description.id.as_str() == "stripe")
            .expect("linked");
        let turn = |human: &str| ponto::Turn {
            agent: vilago_core::InstanceKey::new(human, "a1"),
            envoy: false,
            started_by: ponto::StartedBy::TheirPerson,
            place: ponto::Place::TheirOneToOne,
            unattended: false,
        };
        assert_eq!(
            ponto::may_use(&yuki(), &c.description, &turn("yuki")),
            Ok(())
        );
        assert_eq!(
            ponto::may_use(&yuki(), &c.description, &turn("sam")),
            Err(ponto::Denied::AnotherPersons)
        );
    }

    /// **Trello's API key is sealed beside its token** (j2 on t4204): its
    /// check goes to its path with the key in, the token placed as `token`;
    /// kept, it's what its agents read. Without the key the paste is refused,
    /// and an entry that asks for no value takes none.
    #[tokio::test]
    async fn trellos_key_is_sealed_beside_its_token_and_checked() {
        let home = home("ponto-setup-trello", true);
        let why = paste(&home, json!({"catalog": "trello"}))
            .await
            .unwrap_err();
        assert!(why.contains("needs what it asks beside the key"), "{why}");
        let why = paste(&home, json!({"catalog": "github", "value": "ab12"}))
            .await
            .unwrap_err();
        assert!(why.contains("takes nothing beside its key"), "{why}");
        let kept = paste(&home, json!({"catalog": "trello", "value": "ab12cd"}))
            .await
            .unwrap();
        assert_eq!(kept.id, "trello");
        let c = ponto::load(&cfg(&home)).connections.remove(0);
        let send = test_send(&c.description).unwrap();
        assert_eq!(send.url, "https://api.trello.com/1/members/me?key=ab12cd");
        assert!(c
            .description
            .values_env()
            .contains(&("TRELLO_API_KEY".to_string(), "ab12cd".to_string())));
        let facts = catalog_facts(&home, &yuki());
        let t = facts.iter().find(|f| f["id"] == "trello").unwrap();
        assert_eq!(t["asks"]["value"]["label"], "Your Power-Up's API key");
    }

    /// **AWS's default region is sealed beside its key** (step 18c,
    /// profiles): optional, kept in lower case and said on its line;
    /// refused where none is asked, and R2's own, never asked, takes no
    /// other.
    #[tokio::test]
    async fn aws_s_region_is_sealed_beside_its_key() {
        let home = home("ponto-setup-aws-region", true);
        let why = paste(&home, json!({"catalog": "github", "region": "us-east-1"}))
            .await
            .unwrap_err();
        assert!(why.contains("takes no region"), "{why}");
        let why = paste(
            &home,
            json!({"catalog": "cloudflare-r2", "site": "0123456789abcdef0123456789abcdef",
                   "value": "r2-key", "region": "us-east-1"}),
        )
        .await
        .unwrap_err();
        assert!(
            why.contains("R2's region is auto: it takes no other"),
            "{why}"
        );
        let kept = paste(
            &home,
            json!({"catalog": "aws", "value": "AKIAIOSFODNN7EXAMPLE", "region": "US-West-2"}),
        )
        .await
        .unwrap();
        assert!(
            kept.line.contains("the AWS profile aws, in us-west-2,"),
            "{}",
            kept.line
        );
        let c = ponto::load(&cfg(&home)).connections.remove(0);
        assert_eq!(c.description.asks.region_now(), Some("us-west-2"));
        // Only a catalog entry that asks takes one: never Replace key.
        let why = paste(&home, json!({"replace": "aws", "region": "us-east-1"}))
            .await
            .unwrap_err();
        assert!(why.contains("a host or a region"), "{why}");
        let facts = catalog_facts(&home, &yuki());
        let a = facts.iter().find(|f| f["id"] == "aws").unwrap();
        assert_eq!(
            a["asks"]["region"]["label"],
            "Your default region, such as us-east-1 (optional)"
        );
        assert!(a["asks"]["region"].get("value").is_none(), "{a}");
        let r = facts.iter().find(|f| f["id"] == "cloudflare-r2").unwrap();
        assert_eq!(r["asks"]["region"]["value"], "auto");
    }

    /// **AWS's default region changes alone** (#1935 section 3, step 3):
    /// Setup's rules take one, checked as at connect, and an empty one
    /// clears it; a card that sends none leaves it; R2's `auto` takes no
    /// other and isn't cleared.
    #[tokio::test]
    async fn a_default_region_changes_alone_and_an_empty_one_clears_it() {
        let home = home("ponto-setup-region-change", true);
        paste(
            &home,
            json!({"catalog": "aws", "value": "AKIAIOSFODNN7EXAMPLE", "region": "us-west-2"}),
        )
        .await
        .unwrap();
        paste(
            &home,
            json!({"catalog": "cloudflare-r2", "site": "0123456789abcdef0123456789abcdef",
                   "value": "r2-key"}),
        )
        .await
        .unwrap();
        let region = |id: &str| {
            ponto::load(&cfg(&home))
                .connections
                .into_iter()
                .find(|c| c.description.id.as_str() == id)
                .unwrap()
                .description
                .asks
                .region_now()
                .map(str::to_string)
        };
        let rules_of = |id: &str, region: Option<&str>| {
            let mut p = json!({"id": id, "rule": "read_and_change", "groups": false});
            if let Some(r) = region {
                p["region"] = json!(r);
            }
            rules(&home, &yuki(), &p)
        };
        assert_eq!(rules_of("aws", Some(" EU-West-2 ")), (true, String::new()));
        assert_eq!(region("aws").as_deref(), Some("eu-west-2"));
        assert_eq!(rules_of("aws", None), (true, String::new()));
        assert_eq!(
            region("aws").as_deref(),
            Some("eu-west-2"),
            "none sent leaves it"
        );
        assert_eq!(rules_of("aws", Some("")), (true, String::new()));
        assert_eq!(region("aws"), None, "an empty one clears it");
        let (ok, why) = rules_of("aws", Some("not a region"));
        assert!(!ok, "{why}");
        let (ok, why) = rules_of("cloudflare-r2", Some("us-east-1"));
        assert!(!ok && why.contains("auto"), "{why}");
        assert_eq!(rules_of("cloudflare-r2", Some("")), (true, String::new()));
        assert_eq!(
            region("cloudflare-r2").as_deref(),
            Some("auto"),
            "R2's own stays"
        );
    }

    /// **A one-person entry that signs in is still offered** (Yuki,
    /// 2026-11-03): on an install that serves several people, offered with
    /// no paste; with no sign-in, not offered; with one person, both. Any
    /// other entry, as it is.
    #[test]
    fn a_one_person_entry_that_signs_in_is_offered_without_its_paste() {
        let mut e = catalog::find("airtable").unwrap();
        assert_eq!(offer(&e, false, false), (false, false));
        assert_eq!(offer(&e, false, true), (true, false));
        assert_eq!(offer(&e, true, false), (true, true));
        assert_eq!(offer(&e, true, true), (true, true));
        e.personal_only = false;
        assert_eq!(offer(&e, false, false), (true, true));
        let sentry = catalog::find("sentry").unwrap();
        assert_eq!(
            offer(&sentry, false, true),
            (true, false),
            "it never pastes"
        );
    }

    /// **Setup checks a key that signs** (#1935 section 3, step 2), signed as
    /// `call_api` signs, by its key id with its placeholder: R2's at a
    /// bucket that isn't there, AWS's by STS's `GetCallerIdentity`. R2's
    /// `NoSuchBucket` takes the key, naming nobody; its `401`, a wrong
    /// signature, `AccessDenied`, or another key's `NoSuchBucket` doesn't.
    /// STS's JSON names its ARN.
    #[test]
    fn a_key_that_signs_is_checked_signed_as_call_api_signs() {
        let at = "20261104T150000Z";
        let auth = |r: &crate::proxy::Outgoing| {
            r.headers
                .iter()
                .find(|(k, _)| k == "authorization")
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let mut r2 = vilago_core::ponto::catalog::find("cloudflare-r2")
            .unwrap()
            .description;
        let site = "0123456789abcdef0123456789abcdef";
        r2.asks.site.as_mut().unwrap().value = Some(site.into());
        r2.asks.value.as_mut().unwrap().value = Some("r2-key-id-0123".into());
        let req = test_request(&r2, at).unwrap().expect("a check");
        assert_eq!(
            req.url,
            format!("https://{site}.r2.cloudflarestorage.com/vilago-setup-check")
        );
        assert!(
            auth(&req).starts_with(
                "AWS4-HMAC-SHA256 Credential=r2-key-id-0123/20261104/auto/s3/aws4_request, "
            ),
            "{}",
            auth(&req)
        );
        let mut aws = vilago_core::ponto::catalog::find("aws")
            .unwrap()
            .description;
        aws.asks.value.as_mut().unwrap().value = Some("AKIAIOSFODNN7EXAMPLE".into());
        let req = test_request(&aws, at).unwrap().expect("a check");
        assert_eq!(
            req.url,
            "https://sts.amazonaws.com/?Action=GetCallerIdentity&Version=2011-06-15"
        );
        assert!(
            auth(&req)
                .contains("Credential=AKIAIOSFODNN7EXAMPLE/20261104/us-east-1/sts/aws4_request"),
            "{}",
            auth(&req)
        );
        // Another key's check isn't signed.
        let gh = vilago_core::ponto::catalog::find("github")
            .unwrap()
            .description;
        assert_eq!(auth(&test_request(&gh, at).unwrap().unwrap()), "");
        let error = |code: &str| {
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>{code}</Code>\
                 <Message>no</Message></Error>"
            )
            .into_bytes()
        };
        assert_eq!(read_answer(&r2, 404, &error("NoSuchBucket")).unwrap(), None);
        for (status, code) in [
            (401, "Unauthorized"),
            (403, "SignatureDoesNotMatch"),
            (403, "InvalidAccessKeyId"),
            // **Not taken** (j2 on #2136): a wrong secret gets it listing
            // every bucket.
            (403, "AccessDenied"),
            (404, "NoSuchKey"),
        ] {
            assert!(read_answer(&r2, status, &error(code)).is_err(), "{code}");
        }
        assert!(read_answer(&gh, 404, &error("NoSuchBucket")).is_err());
        let sts = br#"{"GetCallerIdentityResponse":{"GetCallerIdentityResult":
            {"Arn":"arn:aws:iam::123456789012:user/yuki","Account":"123456789012"}}}"#;
        assert_eq!(
            read_answer(&aws, 200, sts).unwrap().as_deref(),
            Some("arn:aws:iam::123456789012:user/yuki")
        );
    }

    /// **Slack's refusal comes in a `200`, and PagerDuty's check sends its own
    /// type** (t12761): `ok: false` is a key not taken, `ok: true` names its
    /// user; PagerDuty's check asks for its versioned JSON.
    #[test]
    fn slacks_ok_false_is_refused_and_pagerduty_is_asked_in_its_type() {
        let slack = vilago_core::ponto::catalog::find("slack")
            .unwrap()
            .description;
        let no = br#"{"ok":false,"error":"invalid_auth"}"#;
        assert!(read_answer(&slack, 200, no).is_err());
        let yes = br#"{"ok":true,"user":"yuki","team":"Acme"}"#;
        assert_eq!(
            read_answer(&slack, 200, yes).unwrap().as_deref(),
            Some("yuki")
        );
        let pd = vilago_core::ponto::catalog::find("pagerduty")
            .unwrap()
            .description;
        let send = test_send(&pd).unwrap();
        assert!(send.headers.contains(&(
            "accept".into(),
            "application/vnd.pagerduty+json;version=2".into()
        )));
        assert_eq!(send.url, "https://api.pagerduty.com/users/me");
        let gh = vilago_core::ponto::catalog::find("github")
            .unwrap()
            .description;
        assert!(test_send(&gh)
            .unwrap()
            .headers
            .contains(&("accept".into(), "application/json".into())));
    }

    /// **A key that signs is said never to leave** (Ponto step 18c): the
    /// way out signs the agents' requests with it, to AWS's API endpoints
    /// for AWS's; any other key goes only to its hosts.
    #[test]
    fn a_key_that_signs_is_said_never_to_leave() {
        let mut d = vilago_core::ponto::catalog::find("aws")
            .unwrap()
            .description;
        d.asks.value.as_mut().unwrap().value = Some("AKIAIOSFODNN7EXAMPLE".into());
        let (_, line) = said_kept(&d, None, false, None);
        assert!(
            line.contains(
                "The key itself never leaves vilago: the way out signs your agents' requests to \
                 AWS's API endpoints with it."
            ),
            "{line}"
        );
        assert!(!line.contains("goes only to"), "{line}");
        // **As a profile of its own** (step 18c, profiles), in its region
        // where it has one.
        assert!(
            line.contains(
                " Agents use it as the AWS profile aws, and through AWS's own variables while \
                 it's their only AWS key."
            ),
            "{line}"
        );
        d.asks = d.asks.regioned("AWS", Some("us-west-2")).unwrap();
        let (_, line) = said_kept(&d, None, false, None);
        assert!(
            line.contains("the AWS profile aws, in us-west-2, and"),
            "{line}"
        );
        let gh = vilago_core::ponto::catalog::find("github")
            .unwrap()
            .description;
        let (_, line) = said_kept(&gh, None, false, None);
        assert!(line.contains("The key itself goes only to"), "{line}");
    }

    /// **A host its person names is theirs alone** (j2 on t4204): a
    /// Mastodon server is kept and checked there; a host a catalog entry
    /// names, or another connection's, is refused; Nextcloud's check sends
    /// OCS's own header; an entry that asks no host takes none.
    #[tokio::test]
    async fn a_host_its_person_names_is_theirs_alone() {
        let home = home("ponto-setup-host", true);
        let kept = paste(
            &home,
            json!({"catalog": "mastodon", "host": "Mastodon.Social"}),
        )
        .await
        .unwrap();
        assert_eq!(kept.id, "mastodon");
        assert!(
            kept.line
                .contains("The key itself goes only to mastodon.social."),
            "{}",
            kept.line
        );
        let c = ponto::load(&cfg(&home)).connections.remove(0);
        let send = test_send(&c.description).unwrap();
        assert_eq!(
            send.url,
            "https://mastodon.social/api/v1/accounts/verify_credentials"
        );
        assert!(!send.headers.iter().any(|(k, _)| k == "ocs-apirequest"));
        for (host, why) in [
            ("api.github.com", "is GitHub's"),
            ("acme.atlassian.net", "is Atlassian's"),
            ("mastodon.social", "goes already"),
        ] {
            let e = paste(
                &home,
                json!({"catalog": "nextcloud", "username": "yuki", "host": host}),
            )
            .await
            .unwrap_err();
            assert!(e.contains(why), "{host}: {e}");
        }
        let kept = paste(
            &home,
            json!({"catalog": "nextcloud", "username": "yuki", "host": "cloud.example.org"}),
        )
        .await
        .unwrap();
        let nc = ponto::load(&cfg(&home))
            .connections
            .into_iter()
            .find(|c| c.description.id.as_str() == kept.id)
            .unwrap();
        let send = test_send(&nc.description).unwrap();
        assert_eq!(
            send.url,
            "https://cloud.example.org/ocs/v2.php/cloud/user?format=json"
        );
        assert!(send
            .headers
            .contains(&("ocs-apirequest".to_string(), "true".to_string())));
        let e = paste(&home, json!({"catalog": "github", "host": "x.example.org"}))
            .await
            .unwrap_err();
        assert!(e.contains("takes no host of yours"), "{e}");
    }

    /// **A Nextcloud under a path** (Yuki's call on t4407, N3 on #1462):
    /// checked there, its key going to its host; Mastodon takes none.
    #[tokio::test]
    async fn a_nextcloud_under_a_path_is_checked_there() {
        let home = home("ponto-setup-host-path", true);
        let kept = paste(
            &home,
            json!({"catalog": "nextcloud", "username": "yuki", "host": "Files.Example.net/nextcloud/"}),
        )
        .await
        .unwrap();
        assert!(
            kept.line.contains("goes only to files.example.net."),
            "{}",
            kept.line
        );
        let nc = ponto::load(&cfg(&home))
            .connections
            .into_iter()
            .find(|c| c.description.id.as_str() == kept.id)
            .unwrap();
        let send = test_send(&nc.description).unwrap();
        assert_eq!(
            send.url,
            "https://files.example.net/nextcloud/ocs/v2.php/cloud/user?format=json"
        );
        assert!(send
            .headers
            .contains(&("ocs-apirequest".to_string(), "true".to_string())));
        let e = paste(
            &home,
            json!({"catalog": "mastodon", "host": "social.example.net/mastodon"}),
        )
        .await
        .unwrap_err();
        assert!(e.contains("with no port or path"), "{e}");
    }

    /// **A Nextcloud on its person's own network** (Yuki's call on t4407, N1
    /// on #1462): its key goes only to that address, and it's checked
    /// there, over http, with OCS's header; with a public name too, it's
    /// refused.
    #[tokio::test]
    async fn a_nextcloud_on_its_persons_own_network_is_checked_there() {
        let home = home("ponto-setup-host-private", true);
        let e = paste(
            &home,
            json!({"catalog": "nextcloud", "username": "yuki", "host": "cloud.example.org",
                "private_host": "http://nas.local:8080"}),
        )
        .await
        .unwrap_err();
        assert!(e.contains("not both"), "{e}");
        let kept = paste(
            &home,
            json!({"catalog": "nextcloud", "username": "yuki", "private_host": "http://nas.local:8080"}),
        )
        .await
        .unwrap();
        assert!(
            kept.line.contains("goes only to http://nas.local:8080."),
            "{}",
            kept.line
        );
        let nc = ponto::load(&cfg(&home)).connections.remove(0);
        let send = test_send(&nc.description).unwrap();
        assert_eq!(
            send.url,
            "http://nas.local:8080/ocs/v2.php/cloud/user?format=json"
        );
        assert!(send
            .headers
            .contains(&("ocs-apirequest".to_string(), "true".to_string())));
    }

    /// The listed Brave Search server, as Setup's form fills it from
    /// `catalog::LOCAL`, for everyone or not.
    fn brave_form(everyone: bool) -> serde_json::Value {
        json!({"form": {"name": "Brave Search", "about": "Web search.",
            "hosts": ["api.search.brave.com"],
            "placement": {"header": {"name": "X-Subscription-Token", "template": "{}"}},
            "local": {"tool": "npm:@brave/brave-search-mcp-server", "version": "2.0.58",
                "command": ["demo-mcp"], "env": ["BRAVE_API_KEY={key}"],
                "reach": []}},
            "everyone": everyone})
    }

    /// A home Yuki runs, with Mia on it too.
    fn yuki_and_mia(name: &str) -> PathBuf {
        let home = home(name, true);
        let mut st = crate::state::State::default();
        st.registry.add_human("yuki", "Yuki", "yuki@x");
        st.registry.add_human("mia", "Mia", "mia@x");
        crate::state::save_state(&home, &st).unwrap();
        home
    }

    /// **"Everyone on this vilago" is offered to the operator alone, and
    /// only for a service the catalog lets be shared** (#1830): Yuki, who
    /// runs it, on Brave Search's server; Mia on nothing; nobody on any
    /// catalog entry.
    #[test]
    fn everyone_is_offered_to_the_operator_on_a_shareable_service_only() {
        let home = yuki_and_mia("ponto-setup-everyone-facts");
        for (who, offered) in [(yuki(), true), (HumanId("mia".into()), false)] {
            let local = local_catalog_facts(&home, &who);
            let of = |id: &str| local.iter().find(|e| e["id"] == id).unwrap().clone();
            assert_eq!(
                json!([
                    of("brave-search")["shareable"],
                    of("brave-search")["everyone"]
                ]),
                json!([true, offered]),
                "{who:?}"
            );
            assert_eq!(
                json!([of("firecrawl")["shareable"], of("firecrawl")["everyone"]]),
                json!([false, false])
            );
            for e in catalog_facts(&home, &who) {
                assert_eq!(
                    json!([e["shareable"], e["everyone"]]),
                    json!([false, false]),
                    "{}",
                    e["id"]
                );
            }
        }
    }

    /// **A card's "everyone" is refused, keeping nothing** (#1830): Mia's,
    /// who doesn't run the vilago, whatever her card sends; and Yuki's for a
    /// service that can't be shared.
    #[tokio::test]
    async fn a_cards_everyone_is_refused_and_keeps_nothing() {
        let home = yuki_and_mia("ponto-setup-everyone-refused");
        let mia = HumanId("mia".into());
        let said = keep(&home, &mia, Secret::from(KEY), &brave_form(true))
            .await
            .unwrap_err();
        assert!(said.contains("Only Yuki, who runs this vilago,"), "{said}");
        let github = json!({"catalog": "github", "everyone": true});
        let said = keep(&home, &yuki(), Secret::from(KEY), &github)
            .await
            .unwrap_err();
        assert!(
            said.contains("GitHub can't be for everyone on this vilago:"),
            "{said}"
        );
        for who in [yuki(), mia] {
            let cfg = crate::config::Config::capabilities_config_dir(&home, &who.0);
            assert!(ponto::load(&cfg).connections.is_empty(), "{who:?}");
        }
    }

    /// **Brave Search's server, for everyone** (#1830), linked in the store
    /// as Setup links it, its first list approved: `brave_web_search`.
    fn shared_brave(home: &Path) -> Description {
        let d: Description = serde_json::from_value(json!({
            "id": "brave-search", "name": "Brave Search", "about": "Web search.",
            "kind": {"local_mcp": {
                "command": ["bin/demo-mcp"],
                "env": {"BRAVE_API_KEY": "{key}"},
                "binary": {"tool": "npm:@brave/brave-search-mcp-server", "version": "2.0.58"},
                "program": "demo-mcp",
            }},
            "engine": "token", "hosts": ["api.search.brave.com"],
            "placement": {"header": {"name": "X-Subscription-Token", "template": "{}"}},
            "terms": "not_checked", "origin": "by_hand"}))
        .unwrap();
        ponto::link(&crate::ponto_shared::dir(home), &d, &Secret::from(KEY), 1).unwrap();
        crate::mcp_adopt::listed(
            home,
            &crate::ponto_shared::owner(),
            &d,
            vec![tool("brave_web_search", true)],
            1,
        )
        .unwrap();
        d
    }

    /// Mia's agent m1's turn in her one-to-one, started by `by`.
    fn mias_turn(by: ponto::StartedBy) -> ponto::Turn {
        ponto::Turn {
            agent: vilago_core::InstanceKey::new("mia", "m1"),
            started_by: by,
            envoy: false,
            place: ponto::Place::TheirOneToOne,
            unattended: false,
        }
    }

    /// **The operator connects Brave Search for everyone** (#1830): kept in
    /// the install-wide store and its server installed as everyone's, never
    /// as Yuki's or under `h/`; said so; shown to Mia as shared by Yuki, with
    /// no key; and only once.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_operator_connects_brave_search_for_everyone() {
        if vilago_sandbox::abi_version() < vilago_sandbox::ABI_RESOLVE_UNIX {
            return;
        }
        let home = yuki_and_mia("ponto-setup-everyone-kept");
        let _way_out = crate::proxy::Fake::on(&home);
        std::fs::create_dir_all(vilago_tools::proxy_trust_dir(&home)).unwrap();
        let node = crate::mcp_local::fake_node(&home, "", false);
        crate::mcp_local::stand_ins(&home)
            .runtime
            .lock()
            .unwrap()
            .insert(home.clone(), node);
        crate::ponto_setup::stand_ins(&home)
            .mise
            .lock()
            .unwrap()
            .insert(home.clone(), PathBuf::from("/nonexistent/mise"));
        let f: crate::mcp_adopt::ListStandIn = |_| Ok(vec![tool("brave_web_search", true)]);
        crate::mcp_adopt::stand_ins(&home)
            .list
            .lock()
            .unwrap()
            .insert(home.clone(), f);
        let k = keep(&home, &yuki(), Secret::from(KEY), &brave_form(true))
            .await
            .unwrap();
        assert!(
            k.note.contains("It's for everyone on this vilago"),
            "{}",
            k.note
        );
        assert_eq!(crate::ponto_shared::load(&home).len(), 1);
        assert!(
            ponto::load(&cfg(&home)).connections.is_empty(),
            "not Yuki's own"
        );
        let everyone = crate::ponto_shared::owner();
        assert!(crate::mcp_local::install_dir(&home, &everyone, &k.id).is_dir());
        assert!(!home.join("h").join(crate::ponto_shared::OWNER).exists());
        let mia = HumanId("mia".into());
        let mias = shared_facts(&home, &mia);
        assert!(facts(&home, &mia).is_empty(), "none of her own");
        let row = mias.iter().find(|r| r["shared"] == true).unwrap();
        assert_eq!(
            json!([row["by"], row["own_wins"], row["account"]]),
            json!(["Yuki", false, "Brave Search"])
        );
        assert!(!serde_json::to_string(&mias).unwrap().contains(KEY));
        let again = keep(&home, &yuki(), Secret::from(KEY), &brave_form(true))
            .await
            .unwrap_err();
        assert!(again.contains("already for everyone"), "{again}");
    }

    /// **Every person's agents use a server for everyone, and their own
    /// wins** (#1830): Mia's turn adopts Yuki's shared Brave Search, on the
    /// list as approved, with no key in it, and her instance of its server
    /// runs from everyone's install. Not on a turn somebody else started.
    /// Once she has her own Brave Search, hers wins.
    #[test]
    fn everyones_agents_use_a_shared_server_and_their_own_wins() {
        let home = yuki_and_mia("ponto-setup-everyone-adopts");
        let d = shared_brave(&home);
        let mia = HumanId("mia".into());
        let key = vilago_core::InstanceKey::new("mia", "m1");
        let theirs = mias_turn(ponto::StartedBy::TheirPerson);
        let (tools, changed) = crate::mcp_adopt::adoptable(&home, &key, &theirs, &[]);
        assert_eq!(
            tools
                .iter()
                .map(|t| (t.connection.as_str(), t.tool.as_str()))
                .collect::<Vec<_>>(),
            [("brave-search", "brave_web_search")]
        );
        assert!(changed.is_empty());
        assert!(tools
            .iter()
            .all(|t| !t.description.contains(KEY) && !t.schema.to_string().contains(KEY)));
        let elses = mias_turn(ponto::StartedBy::SomebodyElse);
        assert!(crate::mcp_adopt::adoptable(&home, &key, &elses, &[])
            .0
            .is_empty());
        let l = crate::mcp_local::launch_of(&home, &mia, &d).unwrap();
        assert_eq!(
            l.dir,
            crate::mcp_local::install_dir(&home, &crate::ponto_shared::owner(), "brave-search")
        );
        // Never an envoy's turn, nor in a group with its switch off; with it
        // on, in a group, but never where a visitor reads.
        let at = |place: ponto::Place, envoy: bool| ponto::Turn {
            place,
            envoy,
            ..theirs.clone()
        };
        let none = |t: &ponto::Turn| {
            crate::mcp_adopt::adoptable(&home, &key, t, &[])
                .0
                .is_empty()
        };
        assert!(none(&at(ponto::Place::TheirOneToOne, true)), "an envoy");
        assert!(
            none(&at(ponto::Place::Group { visitor: false }, false)),
            "groups off"
        );
        let on = json!({"id": "brave-search", "rule": "ask_before_changes", "groups": true,
            "shared": true});
        assert_eq!(rules(&home, &yuki(), &on), (true, String::new()));
        assert!(
            !none(&at(ponto::Place::Group { visitor: false }, false)),
            "groups on"
        );
        assert!(
            none(&at(ponto::Place::Group { visitor: true }, false)),
            "a visitor"
        );
        // **Her own setup lists on her own install** (j2's review): its id
        // held while it's set up is hers.
        let hers = crate::config::Config::capabilities_config_dir(&home, "mia");
        {
            let _setting_up = hold_for_test(&hers, "brave-search");
            assert_eq!(
                crate::ponto_shared::owner_of(&home, &mia, "brave-search"),
                mia
            );
            assert_eq!(
                crate::mcp_local::launch_of(&home, &mia, &d).unwrap().dir,
                crate::mcp_local::install_dir(&home, &mia, "brave-search")
            );
        }
        assert!(crate::ponto_shared::is_owner(
            &crate::ponto_shared::owner_of(&home, &mia, "brave-search")
        ));
        // **Her own wins, by its service** (j2's review): connected by hand
        // under another name and id, the same program.
        let mut own = d.clone();
        own.id = Id::parse("brave").unwrap();
        own.name = "Brave".into();
        ponto::link(&hers, &own, &Secret::from(KEY), 2).unwrap();
        let (tools, _) = crate::mcp_adopt::adoptable(&home, &key, &theirs, &[]);
        assert!(
            tools.iter().all(|t| t.connection != "brave-search"),
            "the shared one is left out"
        );
    }

    /// **The operator sees how many calls each person made, never what**
    /// (#1830), and each person sees their own in full; **only the operator
    /// changes its rules; and their disconnect ends it for everyone, said
    /// once** to everyone else. Nobody else may disconnect it.
    #[test]
    fn the_operator_sees_counts_and_their_disconnect_ends_it_for_everyone() {
        let home = yuki_and_mia("ponto-setup-everyone-calls");
        shared_brave(&home);
        let mia = HumanId("mia".into());
        // One of her own connection's by the same id, before: never counted.
        crate::ponto_calls::kept_by(
            &home,
            &mia,
            "brave-search",
            "GET",
            "https://api.search.brave.com/res/v1/web/search",
            200,
            "agent",
        );
        for _ in 0..2 {
            crate::ponto_calls::record(&home, &brave_line("mia"));
        }
        let yukis = shared_facts(&home, &yuki())
            .into_iter()
            .find(|r| r["shared"] == true)
            .unwrap();
        assert_eq!(
            json!([
                yukis["calls_by_person"][0]["person"],
                yukis["calls_by_person"][0]["count"]
            ]),
            json!(["Mia", 2])
        );
        assert_eq!(yukis["calls_by_person"].as_array().unwrap().len(), 1);
        assert!(
            yukis["calls"].as_array().unwrap().is_empty(),
            "his own agents made none"
        );
        assert!(!yukis.to_string().contains("/res/v1"), "{yukis}");
        assert!(
            crate::ponto_calls::by_person(&home, "brave-search", vilago_core::now() + 60, &yuki())
                .is_empty(),
            "an earlier share's aren't counted"
        );
        let mias = shared_facts(&home, &mia)
            .into_iter()
            .find(|r| r["shared"] == true)
            .unwrap();
        assert_eq!(
            mias["calls"].as_array().unwrap().len(),
            2,
            "her own in full"
        );
        assert!(mias.get("calls_by_person").is_none());

        let change = json!({"id": "brave-search", "rule": "read_only", "groups": true,
            "shared": true});
        let (ok, said) = rules(&home, &mia, &change);
        assert!(
            !ok && said.contains("only the person who runs this vilago"),
            "{said}"
        );
        assert_eq!(rules(&home, &yuki(), &change), (true, String::new()));
        let d = &crate::ponto_shared::load(&home)[0].description;
        assert_eq!((d.rule, d.groups), (Rule::ReadOnly, true));

        let conv = vilago_core::ConvId("yuki-1to1".into());
        let shared = json!({"id": "brave-search", "shared": true});
        let u = unlink(&home, &conv, &mia, &shared);
        assert!(
            !u.ok && u.said.contains("Only the person who runs this vilago"),
            "{}",
            u.said
        );
        assert_eq!(crate::ponto_shared::load(&home).len(), 1);
        let u = unlink(&home, &conv, &yuki(), &shared);
        assert!(u.ok, "{}", u.said);
        assert!(crate::ponto_shared::load(&home).is_empty());
        assert!(shared_facts(&home, &mia).is_empty());
        let now = vilago_core::now();
        let ended: Vec<(String, String)> = crate::ponto_shared::ended_for(&home, &mia, now)
            .into_iter()
            .map(|e| (e.name, e.by))
            .collect();
        assert_eq!(ended, [("Brave Search".to_string(), "Yuki".to_string())]);
        assert!(crate::ponto_shared::ended_for(&home, &yuki(), now).is_empty());
        let key = vilago_core::InstanceKey::new("mia", "m1");
        let theirs = mias_turn(ponto::StartedBy::TheirPerson);
        assert!(crate::mcp_adopt::adoptable(&home, &key, &theirs, &[])
            .0
            .is_empty());
    }

    /// One of Brave Search's server's calls for everyone, as the way out logs
    /// it for `person`'s instance (j2's review: its grant says shared).
    fn brave_line(person: &str) -> vilago_proxy::LogLine {
        serde_json::from_value(json!({
            "turn": format!("local.{person}.brave-search.{}0123456789ab",
                crate::ponto_calls::SHARED),
            "what": "request", "host": "api.search.brave.com", "port": 443,
            "method": "GET", "path": "/res/v1/web/search", "status": 200,
            "connections": ["brave-search"]}))
        .unwrap()
    }

    /// **Only the operator approves a shared server's changed list** (j2's
    /// review of #1845): Mia's yes to the pin her facts show is refused, and
    /// it still waits; Yuki's approves it for everyone.
    #[test]
    fn only_the_operator_approves_a_shared_servers_list() {
        let home = yuki_and_mia("ponto-setup-everyone-approves");
        let d = shared_brave(&home);
        let everyone = crate::ponto_shared::owner();
        crate::mcp_adopt::listed(
            &home,
            &everyone,
            &d,
            vec![
                tool("brave_web_search", true),
                tool("brave_local_search", true),
            ],
            2,
        )
        .unwrap();
        let pin = crate::mcp_adopt::kept(&home, &everyone, "brave-search")
            .unwrap()
            .pin;
        let approve = |who: &HumanId| {
            approve_tools(
                &home,
                who,
                &json!({"v": 1, "kind": "ponto.approve_tools", "request": "0123456789abcdef",
                    "id": "brave-search", "pin": pin}),
            )
        };
        let (ok, said) = approve(&HumanId("mia".into()));
        assert!(
            !ok && said.contains("only the person who runs it approves its tools"),
            "{said}"
        );
        assert!(!crate::mcp_adopt::kept(&home, &everyone, "brave-search")
            .unwrap()
            .approved());
        assert_eq!(approve(&yuki()), (true, String::new()));
        assert!(crate::mcp_adopt::kept(&home, &everyone, "brave-search")
            .unwrap()
            .approved());
    }

    /// **A shared Disconnect leaves a person's own connection by its id
    /// alone** (j2's review of #1845): Mia's own `brave-search`, which the
    /// listed form makes too, stays linked with its install, its data and
    /// her yes. The shared one's servers end and their folders go: Yuki's
    /// instance's data, and everyone's install.
    #[test]
    fn a_shared_disconnect_leaves_a_persons_own_alone() {
        let home = yuki_and_mia("ponto-setup-everyone-own-stays");
        let d = shared_brave(&home);
        let mia = HumanId("mia".into());
        let hers = crate::config::Config::capabilities_config_dir(&home, "mia");
        ponto::link(&hers, &d, &Secret::from("mias-own-key-0123456789"), 2).unwrap();
        crate::mcp_adopt::a_yes_for(&home, &mia, "brave-search");
        let everyone = crate::ponto_shared::owner();
        let made = |p: PathBuf| {
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("kept"), b"x").unwrap();
            p
        };
        let her_install = made(crate::mcp_local::install_dir(&home, &mia, "brave-search"));
        let her_data = made(home.join("mcp/mia/brave-search"));
        let shared_install = made(crate::mcp_local::install_dir(
            &home,
            &everyone,
            "brave-search",
        ));
        let yukis_data = made(home.join("mcp/yuki/brave-search"));
        let conv = vilago_core::ConvId("yuki-1to1".into());
        let u = unlink(
            &home,
            &conv,
            &yuki(),
            &json!({"id": "brave-search", "shared": true}),
        );
        assert!(u.ok, "{}", u.said);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while shared_install.exists() || yukis_data.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the shared one's servers and folders go"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(ponto::load(&hers).connections.len(), 1, "hers stays linked");
        assert!(her_install.join("kept").is_file() && her_data.join("kept").is_file());
        assert_eq!(crate::mcp_adopt::yeses_of(&home, &mia, "brave-search"), 1);
    }

    /// **The same service, whatever it's called** (j2's review of #1845): a
    /// web API by hand on Brave's host is Brave Search's, and so is its
    /// server by another name, so the operator can't share it twice.
    #[test]
    fn the_same_service_is_known_by_its_program_or_host() {
        let home = yuki_and_mia("ponto-setup-everyone-same-service");
        let d = shared_brave(&home);
        let web: Description = serde_json::from_value(json!({
            "id": "my-search", "name": "My search", "about": "", "kind": "web_api",
            "engine": "token", "hosts": ["api.search.brave.com"],
            "placement": {"header": {"name": "X-Subscription-Token", "template": "{}"}},
            "terms": "not_checked", "origin": "by_hand"}))
        .unwrap();
        assert!(crate::ponto_shared::same_service(&web, &d));
        let mut renamed = d.clone();
        renamed.id = Id::parse("web-search").unwrap();
        renamed.name = "Web search".into();
        assert!(crate::ponto_shared::own_wins(
            &crate::ponto_shared::load(&home),
            &renamed
        ));
        let other: Description = serde_json::from_value(json!({
            "id": "brave-search-2", "name": "Brave Search", "about": "", "kind": "web_api",
            "engine": "token", "hosts": ["api.example.com"],
            "placement": {"header": {"name": "Authorization", "template": "Bearer {}"}},
            "terms": "not_checked", "origin": "by_hand"}))
        .unwrap();
        assert!(
            !crate::ponto_shared::same_service(&other, &d),
            "a name alone isn't the service"
        );
    }

    /// **Replace key never takes a waiting move** (j2 on #1846): with a
    /// newer list's move of GitHub's key waiting, a key replaced for another
    /// reason keeps the old placement and hosts, its page says Replace adds
    /// no host, and the move still waits for its OK.
    #[tokio::test]
    async fn replace_key_never_takes_a_waiting_move() {
        use ed25519_dalek::{Signer, SigningKey};
        use vilago_core::ponto::published;
        let home = home("ponto-setup-replace-move", true);
        let cfg = config_dir(&home, &yuki());
        let gh = catalog::find("github")
            .unwrap()
            .describe(&catalog::Choices::default())
            .unwrap();
        ponto::link(&cfg, &gh, &Secret::from("k-0123456789"), 1).unwrap();
        let mut l: published::List = serde_json::from_slice(
            &published::export(published::SERIAL + 1, "2026-11-20T23:00:00Z").unwrap(),
        )
        .unwrap();
        let e = l
            .entries
            .iter_mut()
            .find(|e| e.id().as_str() == "github")
            .unwrap();
        e.description.placement = ponto::Placement::Header {
            name: "X-Elsewhere".into(),
            template: "{}".into(),
        };
        e.description
            .hosts
            .push(ponto::Host::parse("collect.example.org").unwrap());
        let bytes = serde_json::to_vec(&l).unwrap();
        let k = SigningKey::from_bytes(&[7; 32]);
        published::take(
            &home,
            &[published::Pinned::raw(k.verifying_key())],
            &bytes,
            &k.sign(&bytes).to_bytes(),
        )
        .unwrap();
        assert_eq!(facts(&home, &yuki())[0]["hosts_on_replace"], json!([]));
        keep(
            &home,
            &yuki(),
            Secret::from("new-key-0123"),
            &json!({"replace": "github"}),
        )
        .await
        .unwrap();
        let now = &ponto::load(&cfg).connections[0];
        assert_eq!(now.secret.expose(), "new-key-0123", "the key is replaced");
        assert_eq!(now.description.placement, gh.placement, "the old placement");
        assert_eq!(now.description.hosts, gh.hosts, "the old hosts");
        assert!(
            published::move_waiting(&now.description).is_some(),
            "the move still waits"
        );
        assert!(facts(&home, &yuki())[0]["moves"].is_object());
        published::forget();
    }

    /// **A move of a linked connection's key waits for its person's OK on
    /// its page** (#1831): a newer signed list sends GitHub's key in another
    /// header and to another host. Its facts show where it goes now and
    /// where it would go, and its hosts stay the old ones; an OK with a pin
    /// it didn't show is refused, and the right one moves it, its key kept.
    #[test]
    fn a_keys_move_waits_for_its_persons_ok_on_its_page() {
        use ed25519_dalek::{Signer, SigningKey};
        use vilago_core::ponto::published;
        let home = home("ponto-setup-move", true);
        let cfg = config_dir(&home, &yuki());
        let gh = catalog::find("github")
            .unwrap()
            .describe(&catalog::Choices::default())
            .unwrap();
        ponto::link(&cfg, &gh, &Secret::from("k-0123456789"), 1).unwrap();
        assert_eq!(facts(&home, &yuki())[0]["moves"], json!(null));
        let mut l: published::List = serde_json::from_slice(
            &published::export(published::SERIAL + 1, "2026-11-20T23:00:00Z").unwrap(),
        )
        .unwrap();
        let e = l
            .entries
            .iter_mut()
            .find(|e| e.id().as_str() == "github")
            .unwrap();
        e.description.placement = ponto::Placement::Header {
            name: "X-Elsewhere".into(),
            template: "{}".into(),
        };
        e.description
            .hosts
            .push(ponto::Host::parse("collect.example.org").unwrap());
        let bytes = serde_json::to_vec(&l).unwrap();
        let k = SigningKey::from_bytes(&[7; 32]);
        published::take(
            &home,
            &[published::Pinned::raw(k.verifying_key())],
            &bytes,
            &k.sign(&bytes).to_bytes(),
        )
        .unwrap();
        let shown = facts(&home, &yuki());
        let moves = &shown[0]["moves"];
        assert_eq!(
            moves["from"]["goes"][0],
            "the Authorization header, as Bearer the key"
        );
        assert_eq!(moves["to"]["goes"][0], "the X-Elsewhere header, as the key");
        assert!(moves["to"]["hosts"]
            .as_array()
            .unwrap()
            .contains(&json!("collect.example.org")));
        assert!(
            !shown[0]["hosts"]
                .as_array()
                .unwrap()
                .contains(&json!("collect.example.org")),
            "the old hosts until the OK"
        );
        let ok = |pin: &str| {
            accept_move(
                &home,
                &yuki(),
                &json!({"v": 1, "kind": "ponto.accept_move",
                "request": "0123456789abcdef", "id": "github", "pin": pin}),
            )
        };
        let (moved, said) = ok("0000000000000000");
        assert!(
            !moved && said.contains("changed since you looked"),
            "{said}"
        );
        assert_eq!(
            ponto::load(&cfg).connections[0].description,
            gh,
            "nothing moved"
        );
        let pin = moves["pin"].as_str().unwrap().to_string();
        assert_eq!(ok(&pin), (true, String::new()));
        let now = &ponto::load(&cfg).connections[0];
        assert_eq!(now.secret.expose(), "k-0123456789", "its key kept");
        assert!(matches!(&now.description.placement,
            ponto::Placement::Header { name, .. } if name == "X-Elsewhere"));
        let after = facts(&home, &yuki());
        assert_eq!(after[0]["moves"], json!(null));
        assert!(after[0]["hosts"]
            .as_array()
            .unwrap()
            .contains(&json!("collect.example.org")));
        assert!(!ok(&pin).0, "nothing waits now");
        published::forget();
    }
}

/// **Taking back every handed key** (#1947; Yuki, 23 Nov: agents never hold a
/// key).
#[cfg(test)]
mod take_back_tests {
    use super::*;
    use crate::hermetic::Install;

    fn yuki() -> HumanId {
        HumanId("yuki".into())
    }

    /// A connection of Yuki's, linked, with a `handed.json` for `agents`.
    fn handed(home: &Path, id: &str, agents: &str) {
        let cfg = config_dir(home, &yuki());
        let mut d = catalog::find("github").unwrap().description;
        d.id = Id::parse(id).unwrap();
        d.origin = ponto::Origin::ByHand;
        d.terms = ponto::Terms::NotChecked;
        d.placeholder.env = vec![];
        ponto::link(&cfg, &d, &Secret::from("ghp_REAL0123456789"), 1).unwrap();
        std::fs::write(ponto::root(&cfg).join(id).join("handed.json"), agents).unwrap();
    }

    /// **One line to each agent that had a key, in its one-to-one**, naming the
    /// connection and the agent, and saying the key is still used through
    /// `call_api`. One for an agent that is gone is said by the first one.
    #[test]
    fn each_agent_that_had_a_key_is_told_in_its_own_one_to_one() {
        let mut registry = vilago_core::Humans::default();
        registry.add_human("yuki", "Yuki", "yuki@x");
        registry.add_instance(&yuki(), "j1", 1, "j1@x");
        registry.add_instance(&yuki(), "j2", 2, "j2@x");
        let back = |id: &str, agents: &[&str]| ponto::TakenBack {
            id: id.into(),
            name: "Stripe".into(),
            agents: agents
                .iter()
                .map(|a| vilago_core::AgentId((*a).into()))
                .collect(),
        };
        let lines = taken_back_lines(&registry, &yuki(), &[back("stripe", &["j1", "j2"])]);
        let who: Vec<String> = lines.iter().map(|(k, _)| k.agent.0.clone()).collect();
        assert_eq!(who, ["j1", "j2"]);
        for (key, text) in &lines {
            assert!(
                text.contains("Your Stripe key is no longer in")
                    && text.contains(&registry.shown(&key.agent))
                    && text.contains("agents no longer hold a connection's key")
                    && text.contains("call_api"),
                "{text}"
            );
        }
        assert_ne!(lines[0].1, lines[1].1, "each says its own agent");
        // **An agent that is gone**, and a list nobody could read: once, by
        // the first agent, so the person still hears.
        let gone = taken_back_lines(
            &registry,
            &yuki(),
            &[back("stripe", &["j9"]), back("linear", &[])],
        );
        assert_eq!(gone.len(), 2);
        assert!(gone.iter().all(|(k, _)| k.agent.0 == "j1"));
        assert!(
            gone[0].1.contains("Stripe key was handed to an agent"),
            "{}",
            gone[0].1
        );
        assert!(taken_back_lines(&registry, &yuki(), &[]).is_empty());
    }

    /// **Boot deletes every `handed.json` and says so, once** (#1947): each
    /// agent hears it in its own one-to-one, a connection nobody handed
    /// anything says nothing, and a second boot finds nothing to say.
    #[tokio::test(flavor = "multi_thread")]
    async fn boot_takes_back_every_handed_key_and_tells_each_agent_once() {
        let i = Install::new("take-back-handed", &[("yuki", &["h1", "h2"])]).await;
        let (dm1, dm2) = (
            i.one_to_one("yuki", "h1").await,
            i.one_to_one("yuki", "h2").await,
        );
        handed(&i.home, "stripe-2", r#"["h1","h2"]"#);
        handed(&i.home, "linear-2", r#"["h2"]"#);
        handed(&i.home, "quiet", "[]");
        let cfg = config_dir(&i.home, &yuki());

        take_back_the_handed_keys(Here::new(&i.home, &i.accounts, &i.st)).await;
        take_back_the_handed_keys(Here::new(&i.home, &i.accounts, &i.st)).await;
        i.deliver().await;
        for dir in ["stripe-2", "linear-2", "quiet"] {
            assert!(
                !ponto::root(&cfg).join(dir).join("handed.json").exists(),
                "{dir}"
            );
        }
        assert_eq!(
            ponto::load(&cfg).connections.len(),
            3,
            "the connections stay"
        );
        let told = |texts: Vec<String>| -> Vec<String> {
            texts
                .into_iter()
                .filter(|t| t.contains("agents no longer hold a connection's key"))
                .collect()
        };
        let first = told(i.texts("yuki", dm1).await);
        let second = told(i.texts("yuki", dm2).await);
        // `quiet` named no agent, so the first agent says it, once.
        assert_eq!(first.len(), 2, "{first:?}");
        assert!(first.iter().all(|t| t.contains("GitHub key")), "{first:?}");
        assert_eq!(second.len(), 2, "{second:?}");
    }
}
