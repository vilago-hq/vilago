use crate::dc::Accounts;
use crate::dc::Config;
use anyhow::bail;
use anyhow::Context as _;
use anyhow::Result;
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;
use std::path::PathBuf;
use vilago_core::display_for;
use vilago_core::InstanceKey;

// **Moved to `vilago_core::home`** (#1615), and re-exported for the callers
// that import them from here.
pub use vilago_core::home::{instance_dir, state_path};

/// What one agent runs on.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Assignment {
    pub provider: String,
    /// Overrides the provider's own model, so "a developer agent on GLM 5.3
    /// from OpenRouter" is one endpoint and one model rather than a second
    /// provider block with the key and URL copied into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Who runs on what, remembered by the harness.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ProviderState {
    /// `"human/agent"` -> what it runs on.
    #[serde(default)]
    pub agents: std::collections::BTreeMap<String, Assignment>,
    /// Per human: the last provider they chose.
    ///
    /// **This is what a new agent gets when nobody said.** Not a configured
    /// default: it is the answer to "the same as the last one I asked for",
    /// which is what a person means when they do not say. Set both by creating
    /// an agent on a provider and by switching one, and only when it differs
    /// from what was already remembered.
    #[serde(default)]
    pub last: std::collections::BTreeMap<String, Assignment>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Room {
    pub name: String,
    pub grpid: String,
}

/// **The dev rig's own facts, in `devrig.json`** (#678): the simulated
/// people's accounts and the rooms the rig opened. A production install has
/// none: nothing it runs reads them, and room names come from dc-core
/// (`rooms::conv_name_on`). Kept in `state.json` until #678, which
/// `load_state` moves them out of once.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct DevRig {
    /// The simulated human's account, in its own accounts directory.
    #[serde(default)]
    pub dev_human_account: u32,
    /// **Every simulated human's account**, by human id — `dev_human_account`
    /// is the first of these and stays for the commands that only ever meant
    /// "the person".
    ///
    /// There is more than one the moment a rig has to exercise a rule that is
    /// vacuous with one person: an agent refused a room its own person is not
    /// in (#123), or a ring offering to both people's agents (#117). Neither
    /// can be driven by a test that has only one human to speak as.
    ///
    /// **All in the one `devhuman` directory**, not a directory each. dc-core
    /// allows one process per accounts directory, and a second directory would
    /// mean a second `Accounts` open at once — which is the thing that stops
    /// `vilago say` running while `vilago run` holds the first.
    #[serde(default)]
    pub dev_human_accounts: std::collections::BTreeMap<String, u32>,
    /// Rooms the human has opened, newest last. A grpid rather than a chat id:
    /// chat ids are per-account, so a bare number would be the n-way bug this
    /// repo newtypes against.
    #[serde(default)]
    pub rooms: Vec<Room>,
    /// Fields this build does not know, kept and written back (#676).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    rest: serde_json::Map<String, serde_json::Value>,
}

/// The store [`DevRig`] is kept in.
pub fn devrig(home: &Path) -> vilago_core::json::Store<DevRig> {
    vilago_core::json::Store::new(home.join("devrig.json"))
}

/// **Onboarding progress, in `onboarding.json`** (#678): the accounts minted
/// for somebody who has not scanned yet. Kept in `state.json` until #678,
/// which `load_state` moves it out of once.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Onboarding {
    /// Accounts minted and configured but not yet owned: the invite has been
    /// printed and nobody has scanned it.
    ///
    /// **Read through [`waiting`], never directly**: an account here that is
    /// also a registered agent is not pending. `setup` mints and hands off;
    /// registering the owner happens on the completed securejoin, wherever it
    /// arrives — the same process or a boot days later.
    #[serde(default)]
    pub pending_accounts: Vec<u32>,
    /// Of the pending accounts, the ones minted for a **named** person the
    /// operator admitted — `account -> the display name they were admitted
    /// under` (#120).
    ///
    /// **Absence is the first run.** Pending accounts with no entry here are
    /// the install's own: whoever scans one is the operator arriving, and they
    /// take every pending account at once, which is what `pitch` and `setup`
    /// mint two of them for. An entry means the opposite — one account, one
    /// named person, and the rest of the pending list is not theirs.
    ///
    /// A separate map rather than a richer `pending_accounts`, so state written
    /// before this field still reads: an old install has pending accounts and
    /// no entries, which is exactly "they are all the first run's".
    #[serde(default)]
    pub admitted_for: std::collections::BTreeMap<u32, String>,
    /// Fields this build does not know, kept and written back (#676).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    rest: serde_json::Map<String, serde_json::Value>,
}

/// The store [`Onboarding`] is kept in. Private: what is pending is read
/// through [`waiting`], which applies the rule there, and written through the
/// three functions below it.
fn onboarding(home: &Path) -> vilago_core::json::Store<Onboarding> {
    vilago_core::json::Store::new(home.join("onboarding.json"))
}

/// `onboarding.json` as it is on disk, for a test that checks a write
/// rather than what [`waiting`] makes of it.
#[cfg(any(test, feature = "test-support"))]
pub fn onboarding_on_disk(home: &Path) -> Onboarding {
    onboarding(home).load()
}

/// **The accounts still waiting for their person**, and the names they were
/// admitted under: what `onboarding.json` lists, less every account that is
/// already a registered agent.
///
/// Registering somebody is two writes (#678): `state.json` gains their agents,
/// then `onboarding.json` loses the accounts. A process that stops between
/// the two leaves an account in both, and read as pending it would be offered
/// again -- announced at boot, or taken by the next scan as the owner
/// arriving. Leaving out what the registry has makes that state harmless, so
/// the second write may fail without anybody being registered twice.
pub fn waiting(home: &Path, registry: &vilago_core::Humans) -> Onboarding {
    let mut o = onboarding(home).load();
    o.pending_accounts
        .retain(|a| registry.instance_for_account(*a).is_none());
    let pending = o.pending_accounts.clone();
    o.admitted_for.retain(|a, _| pending.contains(a));
    o
}

/// **`account` waits for its person**, admitted under `name` if a named
/// person was admitted for it (see [`Onboarding::admitted_for`]).
pub fn waiting_for(home: &Path, account: u32, name: Option<&str>) -> Result<()> {
    onboarding(home).update(|o| {
        if !o.pending_accounts.contains(&account) {
            o.pending_accounts.push(account);
        }
        if let Some(n) = name {
            o.admitted_for.insert(account, n.to_string());
        }
    })
}

/// **Only `accounts` wait**: the first run's list, which replaces whatever an
/// earlier run left, as `setup` writing a fresh `State` always has.
pub fn waiting_only(home: &Path, accounts: &[u32]) -> Result<()> {
    onboarding(home).update(|o| {
        o.pending_accounts = accounts.to_vec();
        o.admitted_for.clear();
    })
}

/// **These accounts have their person**: off the pending list, and their
/// admitted names with them. The second of registration's two writes -- see
/// [`waiting`] -- so a failure is the caller's to log, not to undo.
pub fn no_longer_waiting(home: &Path, accounts: &[u32]) -> Result<()> {
    onboarding(home).update(|o| {
        o.pending_accounts.retain(|a| !accounts.contains(a));
        o.admitted_for.retain(|a, _| !accounts.contains(a));
    })
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct State {
    /// Who the people are and which agents belong to them. The harness's own
    /// fact — dc-core has no opinion on it.
    #[serde(default)]
    pub registry: vilago_core::Humans,
    /// Which provider each agent runs on, and the last one chosen.
    ///
    /// **Harness-owned, not configuration.** An agent is put on a provider by
    /// being asked for on one, or by being switched to one — both of which
    /// happen in a chat, not in a file. `config.toml` only declares what
    /// providers exist.
    #[serde(default)]
    pub providers: ProviderState,
    /// **Fields this build does not know, kept and written back** (#676).
    /// An older build reading a file a newer one wrote dropped them at its
    /// next write -- a rollback across #655 would have erased every recorded
    /// key. Never read here. A field removed or renamed in this struct is
    /// carried in here for ever, unless `load_state` refuses it, as it does
    /// the single-agent and single-room fields (#678).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

/// Make the home the private directory everything the harness owns lives in.
///
/// **Mode 700, because of what is inside it.** dc-core's account databases
/// hold private OpenPGP keys, and `config.toml` may name key files beside them.
/// The mode is set on every command rather than at creation, because a home
/// made by an older build, by `mkdir`, or under a permissive umask would
/// otherwise keep it — MEASURED 2026-09-19: a plain `vilago setup` on `base`
/// and here left `$VILAGO_HOME` 775/755 because the caller's umask was 022.
#[cfg(unix)]
pub fn lock_down_home(home: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))
        .with_context(|| format!("chmod 700 {}", home.display()))?;
    Ok(())
}

#[cfg(not(unix))]
pub fn lock_down_home(_home: &Path) -> Result<()> {
    Ok(())
}

pub fn dirs_home() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

/// **The relay when the install names none**: `VILAGO_CHATMAIL`, else
/// [`crate::config::DEFAULT_CHATMAIL`]. What `vilago setup` writes into a new
/// install's `config.toml` when it is given no `--chatmail`.
///
/// Empty counts as unset: `deploy/compose.yaml` passes the variable through
/// empty when it is not set.
pub fn chatmail_default() -> Result<String> {
    relay_from(std::env::var("VILAGO_CHATMAIL").ok().as_deref())
}

/// [`chatmail_default`] for the value `VILAGO_CHATMAIL` has, if any.
fn relay_from(env: Option<&str>) -> Result<String> {
    match env {
        Some(d) if !d.trim().is_empty() => {
            crate::config::check_chatmail(d).context("VILAGO_CHATMAIL")?;
            Ok(d.to_string())
        }
        _ => Ok(crate::config::DEFAULT_CHATMAIL.to_string()),
    }
}

/// **`state.json`'s bytes, read leniently where one record must not stop
/// the rest** (deploy's review of #1173, 1): a visitor record this build
/// can't read -- an older shape, a newer one, anything -- is moved to
/// `registry.visitors_unread`, which `rest` keeps and writes back (#676). It
/// identifies nobody, and the harness boots.
pub fn parse(bytes: &[u8]) -> Result<State> {
    let mut v: serde_json::Value = serde_json::from_slice(bytes)?;
    if let Some(reg) = v.get_mut("registry").and_then(|r| r.as_object_mut()) {
        // A `visitors` that isn't a list is kept whole, among the unread
        // (deploy's review of #1175, 1).
        let unread: Vec<serde_json::Value> = match reg.get_mut("visitors") {
            None => Vec::new(),
            Some(serde_json::Value::Array(all)) => {
                let (read, unread): (Vec<_>, Vec<_>) =
                    std::mem::take(all).into_iter().partition(|x| {
                        serde_json::from_value::<vilago_core::Visitor>(x.clone()).is_ok()
                    });
                *all = read;
                unread
            }
            Some(_) => vec![reg.remove("visitors").unwrap_or_default()],
        };
        if !unread.is_empty() {
            // And kept however `visitors_unread` was found.
            let kept = match reg.remove("visitors_unread") {
                None => Vec::new(),
                Some(serde_json::Value::Array(k)) => k,
                Some(other) => vec![other],
            };
            reg.insert(
                "visitors_unread".into(),
                serde_json::Value::Array(kept.into_iter().chain(unread).collect()),
            );
        }
    }
    Ok(serde_json::from_value(v)?)
}

pub fn load_state(home: &Path) -> Result<State> {
    let p = state_path(home);
    if !p.exists() {
        bail!("no state at {} — run `vilago pitch` first", p.display());
    }
    let mut st: State = parse(&std::fs::read(&p)?)?;
    // **The single-agent and single-room shapes are no longer read** (#678).
    // `load_state` migrated them into `registry` and `rooms` until this build,
    // and every boot since writes `state.json` without them, so a file still
    // holding one was last written before that and has not booted since.
    // Refused rather than read: kept in `rest`, the owner's address and agent
    // would be written back for ever and never become a person.
    if let Some(k) = ["owner_addr", "agent_account", "human_account", "room_grpid"]
        .into_iter()
        .find(|k| match st.rest.get(*k) {
            Some(serde_json::Value::String(s)) => !s.is_empty(),
            Some(serde_json::Value::Number(n)) => n.as_u64() != Some(0),
            _ => false,
        })
    {
        bail!(
            "{} holds `{k}`, from before the registry: boot a build from before #678 once \
             to migrate it",
            p.display()
        );
    }
    // **Record who runs it, once.** `Registry::operator()` falls back to the
    // first human and is right, but a field left None is a field that reads as
    // "nobody has decided" to anything that looks at it directly. Written here
    // rather than at admission: this is the only place every install passes
    // through, whether it was pitched before the field existed or after.
    if st.registry.operator.is_none() {
        st.registry.operator = st.registry.humans.first().map(|h| h.id.clone());
    }
    // **Onboarding progress moved to `onboarding.json`** (#678). A file
    // written before has it here, where `rest` now holds it: merged into the
    // store, so an account already listed there is not doubled, and
    // `state.json` written at once without it, so it is moved once. If that
    // write fails, so does this load, and nothing runs to change the store
    // before the next load merges the same list into it again.
    let old_pending = st.rest.remove("pending_accounts");
    let old_admitted = st.rest.remove("admitted_for");
    let moved_onboarding = old_pending.is_some() || old_admitted.is_some();
    if moved_onboarding {
        let accounts: Vec<u32> = old_pending
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let admitted: std::collections::BTreeMap<u32, String> = old_admitted
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        onboarding(home).update(|o| {
            for a in accounts {
                if !o.pending_accounts.contains(&a) {
                    o.pending_accounts.push(a);
                }
            }
            for (a, name) in admitted {
                o.admitted_for.entry(a).or_insert(name);
            }
        })?;
    }
    // **The dev rig's facts moved to `devrig.json`** (#678), the same way:
    // merged into the store -- a room by its grpid, a simulated person by
    // their id -- and gone from what this `State` writes back.
    let rig: Vec<(&str, serde_json::Value)> = ["dev_human_account", "dev_human_accounts", "rooms"]
        .into_iter()
        .filter_map(|k| st.rest.remove(k).map(|v| (k, v)))
        .collect();
    let moved_rig = !rig.is_empty();
    if moved_rig {
        let mut old = serde_json::Map::new();
        for (k, v) in rig {
            old.insert(k.to_string(), v);
        }
        let old: DevRig = serde_json::from_value(serde_json::Value::Object(old))?;
        // The first person's stand-in predates `dev_human_accounts`, so it is
        // put in the map under the operator: every loop over "each simulated
        // human" reads the map, and a first person missing from it is one
        // that `admit --dev` never makes a key-contact of the new one.
        let operator = st.registry.operator().map(|h| h.0.clone());
        devrig(home).update(|r| {
            if r.dev_human_account == 0 {
                r.dev_human_account = old.dev_human_account;
            }
            for (who, a) in old.dev_human_accounts {
                r.dev_human_accounts.entry(who).or_insert(a);
            }
            if let (Some(op), true) = (operator, old.dev_human_account != 0) {
                r.dev_human_accounts
                    .entry(op)
                    .or_insert(old.dev_human_account);
            }
            for room in old.rooms {
                if !r.rooms.iter().any(|x| x.grpid == room.grpid) {
                    r.rooms.push(room);
                }
            }
        })?;
    }
    // **No serial in an agent's name** (#1299): a name given before
    // `rename` took it out, such as `j3 - Bob`, shows as `Bob - j3` once
    // it is gone. Nor another agent's (#1301): `Bob - j2` on j3 showed as
    // `Bob - j2 - j3`, which reads as j2. Taken out here, where every
    // install passes through, and saved once; an older build reads the name
    // it is left with.
    let unserialled = st.registry.without_serials();
    // **No old name once its notice is told** (#2299): an install whose people
    // were told of the rename drops theirs here, at its first start, and the
    // file is saved once.
    let forgot = st.registry.forget_told_old_names();
    if moved_onboarding || moved_rig || unserialled || forgot {
        write_state(home, &st)?;
    }
    Ok(st)
}

/// Written by rename (#356): `fs::write` truncates and then writes, so a
/// kill between the two left a `state.json` that `load_state` refuses to parse,
/// and the harness would not boot. `atomic::replace` writes a synced temp and
/// renames it over, so a reader sees the old file or the new one.
///
/// **Published at once where a loop is** (#1697): while `vilago run` is up,
/// every save is of the loop's own copy (the audit on #1697), so a reader
/// has it as soon as it is saved, in the handler that saved it too. Where no
/// loop has published -- a CLI command, a test -- nothing is, and a reader
/// reads the file.
pub fn save_state(home: &Path, s: &State) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(s)?;
    write_bytes(home, &bytes)?;
    let handle = StateHandle::of(home);
    handle
        .saves
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let looped = handle
        .published
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    if looped {
        handle.publish_bytes(s, &bytes);
    }
    Ok(())
}

/// `s` written to `state.json`, and nothing published: what [`load_state`]
/// writes back of a file it migrated, the same registry it returns.
fn write_state(home: &Path, s: &State) -> Result<()> {
    write_bytes(home, &serde_json::to_vec_pretty(s)?)
}

fn write_bytes(home: &Path, bytes: &[u8]) -> Result<()> {
    vilago_core::atomic::replace(&state_path(home), bytes, None)
}

/// **The people registry as the serving loop has it** (#1697; the
/// architecture review's W4): one per install, kept in it (#1665). Where the
/// loop runs, each save publishes the loop's copy as it writes it
/// ([`save_state`]); the loop publishes at boot, and
/// [`StateHandle::publish_saved`] before each next event is the backstop.
/// Every reader asks [`current`].
///
/// A lock and a count rather than a watch: nothing waits on a change yet,
/// and this crate takes no runtime.
///
/// **And the visitor records, in the same publish** (#1697): what
/// `vilago-tools` reads of them (`vilago_core::visits::LiveVisitors`), from
/// the bytes of the same save, so it never has visitors of one version and a
/// registry of another, and a record this build can't read still counts.
#[derive(Default)]
pub struct StateHandle {
    published: std::sync::RwLock<Option<std::sync::Arc<State>>>,
    /// The install's live visitors, set with the handle.
    visitors: std::sync::OnceLock<&'static vilago_core::visits::LiveVisitors>,
    /// The saves of the install's `state.json` this process has made
    /// ([`save_state`]), and how many there had been when the loop last
    /// published.
    saves: std::sync::atomic::AtomicU64,
    published_at: std::sync::atomic::AtomicU64,
}

impl StateHandle {
    /// `home`'s handle.
    pub fn of(home: &Path) -> &'static StateHandle {
        let handle = vilago_core::install::Install::of(home).get::<StateHandle>();
        handle
            .visitors
            .get_or_init(|| vilago_core::visits::LiveVisitors::of(home));
        handle
    }

    /// **The loop's registry, published**: what every reader in this process
    /// has from now on, until the next.
    pub fn publish(&self, st: &State) {
        // The bytes a save of it writes: the visitors are read from them.
        let bytes = serde_json::to_vec(st).unwrap_or_default();
        self.publish_bytes(st, &bytes);
    }

    /// [`publish`](Self::publish), **with the bytes of the save**: the
    /// visitor records read from them ([`vilago_core::visits::visitors_in_state`]),
    /// published first, then the registry. Bytes that can't be read count as
    /// a record this build can't read: fail closed.
    fn publish_bytes(&self, st: &State, bytes: &[u8]) {
        use std::sync::atomic::Ordering::SeqCst;
        let visitors = vilago_core::visits::visitors_in_state(bytes)
            .unwrap_or_else(|_| (Default::default(), true));
        if let Some(live) = self.visitors.get() {
            live.publish(visitors);
        }
        self.published_at.store(self.saves.load(SeqCst), SeqCst);
        *self.published.write().unwrap_or_else(|e| e.into_inner()) =
            Some(std::sync::Arc::new(st.clone()));
    }

    /// **Published again when `state.json` was saved since**: the loop's
    /// call before it waits for its next event, so a reader has a save as
    /// soon as the handler that made it has returned. Nothing saved, nothing
    /// published: the loop's state copied once a save, not once a pass.
    pub fn publish_saved(&self, st: &State) {
        use std::sync::atomic::Ordering::SeqCst;
        if self.saves.load(SeqCst) != self.published_at.load(SeqCst) {
            self.publish(st);
        }
    }
}

/// **The people registry now** (#1697): the loop's, as it last published
/// it; or, in a process with no loop -- a CLI command, a test --
/// `state.json` as it is, read for this call.
pub fn current(home: &Path) -> Result<std::sync::Arc<State>> {
    let published = StateHandle::of(home)
        .published
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match published {
        Some(st) => Ok(st),
        None => Ok(std::sync::Arc::new(load_state(home)?)),
    }
}

/// **An agent's tool grant** (#589): its definition's `tools`, or, for an
/// envoy, `ENVOY_ALLOWS` whatever its definition says (#971 PR 3c; deploy's
/// review of #1128, M2). A definition written before 3c names 3c's notes
/// tools nowhere, and an envoy's tools are its kind's: its definition's
/// `tools` is what an older build reads.
pub fn grant_of(home: &Path, key: &InstanceKey, envoy: bool) -> vilago_core::Grant {
    let written = vilago_core::Definition::load_with_grant(&instance_dir(home, key)).1;
    if !envoy {
        return written;
    }
    // Narrowed by its definition if an operator narrowed it, and with its
    // notes tools whatever that says: a definition written before 3c, or for
    // a rollback, leaves them out (deploy's review of #1134, M7). One that
    // can't be read grants nothing, as for any agent.
    match written {
        vilago_core::Grant::Everything => vilago_core::Grant::Only(
            vilago_tools::ENVOY_ALLOWS
                .iter()
                .map(|t| t.to_string())
                .collect(),
        ),
        vilago_core::Grant::Only(names) => vilago_core::Grant::Only(
            vilago_tools::ENVOY_ALLOWS
                .iter()
                .filter(|t| {
                    names.iter().any(|n| n == *t) || vilago_tools::ENVOY_NOTES_TOOLS.contains(t)
                })
                .map(|t| t.to_string())
                .collect(),
        ),
        unreadable => unreadable,
    }
}

/// Names the agents minted at pitch, **from the person they belong to**.
///
/// A serial is its owner's initial and a number (`j1` for Yuki, `a1` for Alice,
/// `ak1` where a bare initial collides), so the names cannot be chosen before
/// the owner is known. `vilago pitch` learns that at pairing, from the vCard
/// dc-core builds when the invite is scanned -- which is why the accounts are
/// minted unnamed and named here.
///
/// This used to be `const FIRST: &str = "j1"` beside `const HUMAN: &str = "yuki"`,
/// so every install on earth provisioned Yuki's agents whoever ran it.
///
/// **Takes a prefix, not a name**, because allocating one is the REGISTRY's job:
/// `add_human` assigns it against every prefix already taken, which is what
/// makes Alice `a` and Andrej `ak`. Deriving one here as well would be a second
/// implementation of that rule -- agreeing today, because pitch has exactly one
/// human and the taken list is empty, and drifting the moment it does not.
///
/// The display name on each chatmail account is set here too: it is what a
/// person sees in the room, and an account carrying the wrong one is the same
/// mismatch as a prompt that does.
pub async fn name_agents(
    accounts: &Accounts,
    minted: &[u32],
    prefix: &str,
) -> Result<Vec<(u32, String)>> {
    let mut out = Vec::with_capacity(minted.len());
    for (i, id) in minted.iter().enumerate() {
        let name = vilago_core::serial(prefix, i as u32 + 1);
        let ctx = accounts.get_account(*id).context("agent account")?;
        // **A new person's agents take the list's names in order** (#2222),
        // as `add_agent` stores them a moment later; past the list's end,
        // the number word.
        let shown = match vilago_core::naming::LIST.get(i) {
            Some(listed) => vilago_core::naming::compose(&name, listed),
            None => display_for(&name),
        };
        ctx.set_config(Config::Displayname, Some(&shown)).await?;
        out.push((*id, name));
    }
    Ok(out)
}

/// **An agent's name, as every chat shows it**: `Unu - j1`, or `Reviewer - j3`
/// when its person named it -- through `Humans::shown`, so the account, its
/// own prompt and every colleague's say one name.
///
/// **No person in it** (Yuki, 2026-10-10). It carried "· Yuki's" (#124's
/// interim) so a two-person room could tell whose an agent is; the serial
/// says that (`j` is Yuki's, `s` is Sam's, allocated once), and the profile
/// note says it in words ([`profile_note`]).
pub fn account_name(registry: &vilago_core::Humans, inst: &vilago_core::Instance) -> String {
    registry.shown(&inst.agent)
}

/// **Whose an agent is, in its Delta Chat profile note**: "Yuki's agent".
/// dc-core sends the note as a footer, which the receiving Delta Chat
/// strips from the message and shows on the contact's profile.
pub fn profile_note(registry: &vilago_core::Humans, inst: &vilago_core::Instance) -> String {
    // "Yuki's envoy" for an envoy (#971 PR 3a).
    let what = if inst.kind.restricted() {
        "envoy"
    } else {
        "agent"
    };
    // And that its Job is public (#971 transparency, Yuki 2026-10-20).
    let public = if inst.kind.restricted() {
        " · its Job is public"
    } else {
        ""
    };
    format!("{}'s {what}{public}", registry.owner_of(&inst.human))
}

/// A QR a terminal can show. `qrcodegen` is pinned to the version dc-core
/// already resolves, so adding it does not move the dependency graph — which
/// matters, because this build only works with dc-core's own Cargo.lock.
pub fn render_qr(data: &str) -> String {
    use qrcodegen::{QrCode, QrCodeEcc};
    let Ok(code) = QrCode::encode_text(data, QrCodeEcc::Low) else {
        return String::new();
    };
    let n = code.size();
    let mut out = String::new();
    // Two rows per line via half-blocks: a QR drawn one module per character
    // row is twice as tall as it is wide and will not fit a terminal.
    for y in (-2..n + 2).step_by(2) {
        for x in -2..n + 2 {
            let top = code.get_module(x, y);
            let bottom = code.get_module(x, y + 1);
            out.push(match (top, bottom) {
                (false, false) => '█',
                (false, true) => '▀',
                (true, false) => '▄',
                (true, true) => ' ',
            });
        }
        out.push('\n');
    }
    out
}

/// **State is replaced by rename, never rewritten in place** (#356).
/// **Which relay a new account is made on.**
#[cfg(test)]
mod the_chatmail_relay {
    use super::*;

    /// **`VILAGO_CHATMAIL`, when it names a relay**: empty is unset, as
    /// `deploy/compose.yaml` passes it when it is not set, and a URL is
    /// refused rather than turned into one that goes somewhere else.
    #[test]
    fn the_default_is_vilago_chatmail_when_it_names_a_relay() {
        let default = crate::config::DEFAULT_CHATMAIL;
        assert_eq!(relay_from(None).unwrap(), default);
        assert_eq!(relay_from(Some("")).unwrap(), default);
        assert_eq!(relay_from(Some("  ")).unwrap(), default);
        assert_eq!(
            relay_from(Some("relay.example.org")).unwrap(),
            "relay.example.org"
        );
        let e = relay_from(Some("https://relay.example.org")).unwrap_err();
        assert!(format!("{e:#}").contains("VILAGO_CHATMAIL"), "{e:#}");
    }
}

#[cfg(test)]
mod saving_state {
    use super::*;

    /// **A load and a save keep what this build does not know** (#676), at
    /// the top of `state.json` and inside the registry: a newer build's
    /// fields survive this build's next write of the file.
    #[test]
    fn a_load_and_a_save_keep_fields_this_build_does_not_know() {
        let h = vilago_core::test_support::scratch("state-later-fields");
        std::fs::write(
            state_path(&h),
            serde_json::to_vec(&serde_json::json!({
                "registry": {
                    "humans": [{"id": "yuki", "display": "Yuki", "prefix": "j",
                                "addresses": ["yuki@x"], "fingerprints": ["A0"],
                                "from_later": true}],
                    "instances": [{"human": "yuki", "agent": "j1", "account": 1,
                                   "address": "j1@x", "also_later": 7}]
                },
                "state_later": {"x": "y"}
            }))
            .unwrap(),
        )
        .unwrap();
        let st = load_state(&h).unwrap();
        save_state(&h, &st).unwrap();
        let back: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state_path(&h)).unwrap()).unwrap();
        assert_eq!(back["state_later"]["x"], "y");
        assert_eq!(back["registry"]["humans"][0]["from_later"], true);
        assert_eq!(back["registry"]["instances"][0]["also_later"], 7);
    }

    /// **#1299's migration**: a name saved with its serial in it loads
    /// without it, and the file is written so, once.
    #[test]
    fn a_name_saved_with_its_serial_loads_and_saves_without_it() {
        let h = vilago_core::test_support::scratch("state-name-serial");
        std::fs::write(
            state_path(&h),
            serde_json::to_vec(&serde_json::json!({
                "registry": {
                    "humans": [{"id": "yuki", "display": "Yuki", "prefix": "j",
                                "addresses": ["yuki@x"], "fingerprints": ["A0"]}],
                    "instances": [{"human": "yuki", "agent": "j3", "account": 3,
                                   "address": "j3@x", "name": "j3 - Bob"}]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let st = load_state(&h).unwrap();
        let j3 = vilago_core::AgentId("j3".into());
        assert_eq!(st.registry.shown(&j3), "Bob - j3");
        let back: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state_path(&h)).unwrap()).unwrap();
        assert_eq!(back["registry"]["instances"][0]["name"], "Bob", "saved so");
    }

    /// **A registry's `former_name` loads away once its person has been
    /// told** (#2299), and the file is written so, once; one whose notice is
    /// still owed keeps it until it is sent.
    #[test]
    fn an_old_name_loads_away_where_the_notice_is_told_and_stays_where_owed() {
        use std::os::unix::fs::MetadataExt;
        let h = vilago_core::test_support::scratch("state-old-names");
        std::fs::write(
            state_path(&h),
            serde_json::to_vec(&serde_json::json!({
                "registry": {
                    "humans": [{"id": "yuki", "display": "Yuki", "prefix": "j",
                                "addresses": ["yuki@x"], "fingerprints": ["A0"]}],
                    "instances": [
                        {"human": "yuki", "agent": "j1", "account": 1,
                         "address": "j1@x", "name": "Ariel", "former_name": "Unu"},
                        {"human": "yuki", "agent": "j2", "account": 2,
                         "address": "j2@x", "name": "Nisse", "former_name": "Du",
                         "notice_due": true}
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let st = load_state(&h).unwrap();
        let found = |w: &str| {
            st.registry
                .agent_written(w, &st.registry.instances)
                .map(|i| i.agent.0.clone())
        };
        assert_eq!(st.registry.instances[0].former_name, None, "told: gone");
        assert_eq!(
            st.registry.instances[1].former_name.as_deref(),
            Some("Du"),
            "owed: kept until it is sent"
        );
        assert_eq!(found("Unu"), None);
        assert_eq!(found("Ariel").as_deref(), Some("j1"));
        let back: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state_path(&h)).unwrap()).unwrap();
        assert!(
            back["registry"]["instances"][0]
                .get("former_name")
                .is_none(),
            "saved so: {back}"
        );
        assert_eq!(back["registry"]["instances"][1]["former_name"], "Du");
        // Once: a second load finds nothing to change and writes nothing.
        let ino = std::fs::metadata(state_path(&h)).unwrap().ino();
        let again = load_state(&h).unwrap();
        assert_eq!(again.registry.instances[0].former_name, None);
        assert_eq!(std::fs::metadata(state_path(&h)).unwrap().ino(), ino);
    }

    /// A rename gives the path a new inode; `fs::write` on an existing file
    /// keeps the old one. So a second save landing on a new inode is the
    /// observable difference between the two, without racing a kill.
    #[test]
    fn a_save_replaces_the_file_rather_than_rewriting_it() {
        use std::os::unix::fs::MetadataExt;
        let h = vilago_core::test_support::scratch_root()
            .join(format!("vilago-save-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&h);
        std::fs::create_dir_all(&h).unwrap();
        let st = State::default();
        save_state(&h, &st).unwrap();
        let before = std::fs::metadata(state_path(&h)).unwrap().ino();
        save_state(&h, &st).unwrap();
        let after = std::fs::metadata(state_path(&h)).unwrap().ino();
        assert_ne!(before, after, "the second save rewrote the file in place");
        let back: State = serde_json::from_slice(&std::fs::read(state_path(&h)).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            serde_json::to_value(&st).unwrap(),
            "and what is there is what was saved"
        );
        let _ = std::fs::remove_dir_all(&h);
    }
}

#[cfg(test)]
mod an_agents_name {
    use super::*;

    /// **An agent's name is its own, and whose it is is its profile note**
    /// (Yuki, 2026-10-10): "j1 - Unu", never "j1 - Unu · Yuki's"; the serial
    /// says whose, and the note says it in words. The name first since
    /// #1299: "Unu - j1".
    #[test]
    fn an_agents_name_carries_no_person_and_its_note_says_whose() {
        let mut reg = vilago_core::test_support::HumansBuilder::new()
            .person("yuki")
            .agent("j1")
            .agent("j3")
            .build();
        reg.rename(&vilago_core::AgentId("j3".into()), Some("Reviewer".into()));
        let j1 = reg.instances[0].clone();
        let j3 = reg.instances[1].clone();
        assert_eq!(account_name(&reg, &j1), "Unu - j1");
        assert_eq!(account_name(&reg, &j3), "Reviewer - j3");
        let yuki = reg.owner_of(&j1.human);
        assert_eq!(profile_note(&reg, &j1), format!("{yuki}'s agent"));
        assert!(
            !account_name(&reg, &j1).contains(&yuki),
            "no person in the name"
        );
    }
}

/// **One way to read the people registry** (#1697).
#[cfg(test)]
mod the_state_handle {
    use super::*;

    fn names(st: &State) -> Vec<String> {
        st.registry.humans.iter().map(|h| h.id.0.clone()).collect()
    }

    /// **A reader in a process with no loop reads the file**: nothing
    /// published, [`current`] is `state.json` as it is now, a later save's
    /// too.
    #[test]
    fn with_no_loop_a_reader_reads_the_file() {
        let home = vilago_core::test_support::scratch("state-handle-no-loop");
        let mut st = State::default();
        save_state(&home, &st).unwrap();
        assert!(names(&current(&home).unwrap()).is_empty());
        let _ = st.registry.add_human("mia", "Mia", "mia@x");
        save_state(&home, &st).unwrap();
        assert_eq!(names(&current(&home).unwrap()), ["mia"]);
    }

    /// **The handle sees a save at once where the loop is**: once the loop
    /// has published, a reader has a save as soon as it is made -- in the
    /// handler that made it too -- and the loop's registry, not the file's;
    /// nothing is published without a save.
    #[test]
    fn a_save_where_the_loop_is_is_read_at_once() {
        let home = vilago_core::test_support::scratch("state-handle-publish");
        let mut st = State::default();
        save_state(&home, &st).unwrap();
        let h = StateHandle::of(&home);
        h.publish(&st);
        let _ = st.registry.add_human("mia", "Mia", "mia@x");
        save_state(&home, &st).unwrap();
        assert_eq!(names(&current(&home).unwrap()), ["mia"], "at once");
        h.publish_saved(&st);
        assert_eq!(
            names(&current(&home).unwrap()),
            ["mia"],
            "and after the pass"
        );
        // The loop's, not the file's: a write behind its back isn't read.
        let mut behind = st.clone();
        let _ = behind.registry.add_human("sam", "Sam", "sam@x");
        std::fs::write(
            state_path(&home),
            serde_json::to_vec_pretty(&behind).unwrap(),
        )
        .unwrap();
        assert_eq!(names(&current(&home).unwrap()), ["mia"], "the file's");
        // Nothing saved since, so nothing published.
        let _ = st.registry.add_human("ann", "Ann", "ann@x");
        h.publish_saved(&st);
        assert_eq!(
            names(&current(&home).unwrap()),
            ["mia"],
            "published unsaved"
        );
    }

    /// The group a visitor of the tests is in, as a chat.
    fn room1() -> vilago_core::ConvId {
        vilago_core::ConvId("room1".into())
    }

    /// A state with `visitors` as its registry's, read as the harness reads
    /// `state.json` ([`parse`]).
    fn with_visitors(visitors: serde_json::Value) -> State {
        let mut v = serde_json::to_value(State::default()).unwrap();
        v["registry"]["visitors"] = visitors;
        parse(&serde_json::to_vec(&v).unwrap()).unwrap()
    }

    /// **A record this build can't read still holds the tools where the loop
    /// is** (#1697): published from the bytes of the save, it counts for its
    /// group, and as a record unread where who is here is unknown.
    #[test]
    fn an_unreadable_visitor_still_holds_the_tools_where_the_loop_is() {
        let none = vilago_core::Humans::default();
        let nobody = vilago_core::crossing::people_at(&none, &[]);
        let published = |tag: &str, visitors: serde_json::Value| {
            let home = vilago_core::test_support::scratch(tag);
            let st = with_visitors(visitors);
            assert!(
                st.registry.visitors.is_empty(),
                "the premise: it can't be read"
            );
            save_state(&home, &st).unwrap();
            StateHandle::of(&home).publish(&st);
            home
        };
        // One that names its group counts for it, with who is here known.
        let home = published(
            "state-handle-unread-visitor",
            serde_json::json!([{"group": "room1", "shape": "newer"}]),
        );
        assert!(
            vilago_tools::visitor_here_checked(&room1(), Some(&nobody), &none, &home).unwrap(),
            "for its group"
        );
        // One that names none still counts where who is here is unknown.
        let home = published(
            "state-handle-unread-no-group",
            serde_json::json!([{"shape": "newer"}]),
        );
        assert!(
            vilago_tools::visitor_here_checked(&room1(), None, &none, &home).unwrap(),
            "unread, with who is here unknown"
        );
    }

    /// **A visitor added by a save is seen by the tools at once** (#1697):
    /// the turn's own registry is older, and the loop's save publishes it.
    #[test]
    fn a_visitor_a_save_adds_is_seen_by_the_tools_at_once() {
        let home = vilago_core::test_support::scratch("state-handle-new-visitor");
        let st = State::default();
        save_state(&home, &st).unwrap();
        StateHandle::of(&home).publish(&st);
        let none = vilago_core::Humans::default();
        let nobody = vilago_core::crossing::people_at(&none, &[]);
        assert!(
            !vilago_tools::visitor_here_checked(&room1(), Some(&nobody), &none, &home).unwrap()
        );
        let with = with_visitors(serde_json::json!([{
            "key": "AAAA", "address": "sam@x", "name": "Sam", "group": "room1",
            "group_name": "Trip", "made_by": "yuki", "made_at": 1
        }]));
        assert_eq!(with.registry.visitors.len(), 1, "the premise: one it reads");
        save_state(&home, &with).unwrap();
        assert!(
            vilago_tools::visitor_here_checked(&room1(), Some(&nobody), &none, &home).unwrap(),
            "at once"
        );
    }

    /// **With nothing published, the tools read the file** (#1697): a
    /// command, or a test, has no loop.
    #[test]
    fn with_no_loop_the_tools_read_the_file() {
        let home = vilago_core::test_support::scratch("state-handle-tools-no-loop");
        let none = vilago_core::Humans::default();
        let nobody = vilago_core::crossing::people_at(&none, &[]);
        std::fs::write(
            state_path(&home),
            br#"{"registry":{"visitors":[{"group":"room1","key":"AAAA"}]}}"#,
        )
        .unwrap();
        assert!(vilago_tools::visitor_here_checked(&room1(), Some(&nobody), &none, &home).unwrap());
    }
}
